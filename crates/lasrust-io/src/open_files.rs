//! The descriptors of the local files (IO-5): any number of files may be in
//! use at once, and at most [`MAX_OPEN_FILES`] of them are open. The one read
//! longest ago is closed when another is needed, and opened again when it is
//! read, if it is still the file that it was.
//!
//! A read of a file that is open takes no lock that reads of other files take.
//! It holds the lock of its own file for reading, so that the file is not
//! closed under it, and looks at a counter that is written only when more files
//! are being read at once than may be open. Then alone reads wait, in the order
//! in which they came, for a descriptor. Whoever holds one, to open, read or
//! close a file, holds no other and waits for none, and nobody holds a lock
//! that others need while the system works: one file that hangs keeps its
//! descriptor, and stops nobody else.

use std::collections::VecDeque;
use std::fs::{File, Metadata};
use std::io;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering, fence};
use std::sync::{
    Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard,
    TryLockError,
};
use std::time::SystemTime;

use crate::error::is_of_the_file;
use crate::location::LocalPath;

/// The most local files that the process holds open for reading at once,
/// whatever the number of [`LocalFile`](crate::LocalFile)s, and so the most that
/// are read at the same moment. A process may open 256 files on macOS and 1,024
/// on Linux unless it is told otherwise: of the 256 this leaves 160, 64 of them
/// for the connections of IO-6 and the others for the outputs, the spill files
/// and the libraries.
///
/// It is less once the system refused a descriptor: as many as it gave until
/// then, whatever becomes free later, until no [`LocalFile`](crate::LocalFile)
/// is held any more. To ask again now and then would take from the outputs what
/// they are left.
pub const MAX_OPEN_FILES: usize = 96;

/// The open files of the process.
pub(crate) static OPEN_FILES: OpenFiles = OpenFiles::new(MAX_OPEN_FILES);

/// How many local files are open for reading together at most, when the system gave
/// no more than that: fewer than [`MAX_OPEN_FILES`], so that a run which reads more
/// opens them again and again. `None` when it refused none since no
/// [`LocalFile`](crate::LocalFile) was held.
pub fn open_files_lowered() -> Option<usize> {
    lock(&OPEN_FILES.state).lowered
}

/// Files that share a number of descriptors.
pub(crate) struct OpenFiles {
    /// `State::most` as long as the system refuses nothing.
    most: usize,
    /// The clock by which a file knows when it was read last. Only the opening
    /// of a file moves it, by two: the file takes the time between, after the
    /// reads before it and before those that follow. So reads of open files
    /// do not write to what they share, and only those between two openings
    /// are not told apart.
    clock: AtomicU64,
    /// The length of `State::waiting`, for the reads that do not lock that.
    queued: AtomicUsize,
    state: Mutex<State>,
}

struct State {
    /// The most `places`: fewer than at first once the system refused one.
    most: usize,
    /// `most` after the last refusal, until files are held anew: to be told once the
    /// files that met it are closed.
    lowered: Option<usize>,
    /// The files that are held, whether they are open or not, and those that
    /// are being opened for the first time.
    held: usize,
    /// The files that are open. Each of them has a place.
    open: Vec<Arc<Slot>>,
    /// The descriptors that are held, or about to be: those of `open`, of files
    /// being opened and of files being closed.
    places: usize,
    /// The threads that wait, in the order in which they came. While there is
    /// one, no other thread begins to open or to read a file before it had its
    /// turn. The first is told when a place is given back, a read ends or the
    /// one before it leaves; the others are not.
    waiting: VecDeque<Arc<Condvar>>,
}

/// Where the descriptor of one file is while it is open.
struct Slot {
    /// Locked for reading by each read, for as long as it takes.
    file: RwLock<Option<File>>,
    /// The time of its last read.
    used: AtomicU64,
    /// Held by the thread that opens the file again, so that one does.
    opening: Mutex<()>,
}

/// A descriptor that may be held. Given back when dropped, unless the file that
/// is opened with it keeps it.
struct Place<'p> {
    files: &'p OpenFiles,
    /// The `State::places` when it was given, itself included.
    among: usize,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the system has no descriptor left, for this process or for all.
fn none_left(error: &io::Error) -> bool {
    /// `ERROR_TOO_MANY_OPEN_FILES`; `ENFILE` and `EMFILE`.
    const NONE_LEFT: &[i32] = if cfg!(windows) { &[4] } else { &[23, 24] };
    error
        .raw_os_error()
        .is_some_and(|code| NONE_LEFT.contains(&code))
}

impl OpenFiles {
    pub(crate) const fn new(most: usize) -> Self {
        Self {
            most,
            clock: AtomicU64::new(0),
            queued: AtomicUsize::new(0),
            state: Mutex::new(State {
                most,
                lowered: None,
                held: 0,
                open: Vec::new(),
                places: 0,
                waiting: VecDeque::new(),
            }),
        }
    }

    /// Queues, and waits until `ready` gives something and everybody who came
    /// before has left.
    fn queue<'s, T>(
        &self,
        mut state: MutexGuard<'s, State>,
        mut ready: impl FnMut(&mut State) -> Option<T>,
    ) -> (MutexGuard<'s, State>, T) {
        let own = Arc::new(Condvar::new());
        state.waiting.push_back(Arc::clone(&own));
        self.queued.fetch_add(1, Ordering::SeqCst);
        // Against the one in `Reading::drop`: either the read that ends sees
        // that somebody is queued, or whoever is queued sees that it ended.
        fence(Ordering::SeqCst);
        loop {
            if (state.waiting.front()).is_some_and(|first| Arc::ptr_eq(first, &own))
                && let Some(got) = ready(&mut state)
            {
                state.waiting.pop_front();
                self.queued.fetch_sub(1, Ordering::SeqCst);
                // There may be enough for the next one too.
                state.tell();
                return (state, got);
            }
            state = own.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Lets those that wait go first.
    fn after_the_others(&self) {
        let state = lock(&self.state);
        if !state.waiting.is_empty() {
            drop(self.queue(state, |_| Some(())));
        }
    }

    /// A free descriptor, or that of the file read longest ago, which the caller
    /// closes once it has let go of `state`. `None` when all are in use.
    fn take(&self, state: &mut State) -> Option<(Place<'_>, Option<File>)> {
        if state.places < state.most {
            state.places += 1;
            return Some((self.given(state), None));
        }
        let idle = state.idle()?;
        Some((self.given(state), Some(idle)))
    }

    /// One of the places that `state` counts.
    fn given(&self, state: &State) -> Place<'_> {
        Place {
            files: self,
            among: state.places,
        }
    }

    /// Opens a file with `open` into its slot, which is empty, and keeps it
    /// open for a read. The caller holds `Slot::opening`.
    fn open_into<'s>(
        &'s self,
        slot: &'s Arc<Slot>,
        open: impl Fn() -> io::Result<File>,
    ) -> io::Result<Reading<'s>> {
        loop {
            let place = self.place();
            match open() {
                Err(error) if none_left(&error) => {
                    if !place.refused() {
                        return Err(error);
                    }
                }
                opened => return Ok(place.keep(slot, opened?)),
            }
        }
    }

    /// A descriptor, waited for when all are in use.
    fn place(&self) -> Place<'_> {
        let mut state = lock(&self.state);
        // Who waits comes first.
        let taken = if state.waiting.is_empty() {
            self.take(&mut state)
        } else {
            None
        };
        let (state, (place, idle)) = match taken {
            Some(taken) => (state, taken),
            None => self.queue(state, |state| self.take(state)),
        };
        drop(state);
        drop(idle);
        place
    }
}

impl State {
    /// Tells the first of those that wait that something changed.
    fn tell(&self) {
        if let Some(first) = self.waiting.front() {
            first.notify_one();
        }
    }

    /// Takes the file read longest ago, among those that nobody reads now, out
    /// of its slot. Its place is the caller's.
    fn idle(&mut self) -> Option<File> {
        let mut oldest: Option<(usize, u64, RwLockWriteGuard<'_, Option<File>>)> = None;
        for (index, slot) in self.open.iter().enumerate() {
            let used = slot.used.load(Ordering::Relaxed);
            if oldest.as_ref().is_some_and(|(_, least, _)| *least <= used) {
                continue;
            }
            match slot.file.try_write() {
                Ok(file) => oldest = Some((index, used, file)),
                Err(TryLockError::Poisoned(file)) => {
                    oldest = Some((index, used, file.into_inner()));
                }
                Err(TryLockError::WouldBlock) => {}
            }
        }
        let (index, _, mut file) = oldest?;
        let taken = file.take();
        drop(file);
        self.open.swap_remove(index);
        taken
    }
}

impl<'p> Place<'p> {
    /// The place of an opened file from now on.
    fn keep<'s>(self, slot: &'s Arc<Slot>, file: File) -> Reading<'s>
    where
        'p: 's,
    {
        let files = self.files;
        let mut empty = slot.file.write().unwrap_or_else(PoisonError::into_inner);
        *empty = Some(file);
        let now = files.clock.fetch_add(2, Ordering::Relaxed) + 1;
        slot.used.store(now, Ordering::Relaxed);
        // Without a moment in which it could be closed again.
        let file = RwLockWriteGuard::downgrade(empty);
        lock(&files.state).open.push(Arc::clone(slot));
        std::mem::forget(self);
        Reading {
            files,
            file: Some(file),
        }
    }

    /// Gives back a place for which the system had no descriptor: it gives no
    /// more than the other places have, and no more are asked for from now on.
    /// The next place is then that of an idle file, which is closed for it. The
    /// others are counted as they were before the system was asked or as they
    /// are now, whichever is more: some may have been given back since, and a
    /// bound that is too high is lowered by the next refusal.
    /// `false` when no other is held: the descriptors are used up by others than
    /// these files.
    fn refused(self) -> bool {
        let mut state = lock(&self.files.state);
        state.places -= 1;
        let others = state.places.max(self.among - 1);
        state.most = state.most.min(others).max(1);
        state.lowered = Some(state.most);
        state.tell();
        std::mem::forget(self);
        state.places > 0
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.files.state);
        state.places -= 1;
        state.tell();
    }
}

/// An open file that is being read: it is not closed before this is dropped. A
/// thread that has one asks for no other.
pub(crate) struct Reading<'s> {
    files: &'s OpenFiles,
    /// Holds a file, until this is dropped.
    file: Option<RwLockReadGuard<'s, Option<File>>>,
}

impl Deref for Reading<'_> {
    type Target = File;

    fn deref(&self) -> &File {
        let file = self.file.as_ref().and_then(|file| file.as_ref());
        file.expect("made of a slot that holds a file")
    }
}

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        self.file = None;
        fence(Ordering::SeqCst);
        if self.files.queued.load(Ordering::Relaxed) != 0 {
            // Under the lock: whoever looked before the read ended waits now.
            lock(&self.files.state).tell();
        }
    }
}

/// One of `State::held`. With the last one a bound that was lowered ends: what
/// kept the descriptors may be over, and the next run begins as the first did.
struct Held(&'static OpenFiles);

impl Held {
    fn new(files: &'static OpenFiles) -> Self {
        let mut state = lock(&files.state);
        if state.held == 0 {
            state.lowered = None;
        }
        state.held += 1;
        drop(state);
        Self(files)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        state.held -= 1;
        if state.held == 0 {
            state.most = self.0.most;
        }
    }
}

/// A file that is read for as long as this lives, whether it is open or not.
pub(crate) struct SharedFile {
    files: &'static OpenFiles,
    /// Absolute: the process may change its directory while the file is closed.
    path: PathBuf,
    /// The path as it was given, when it is relative. It leads to the file where
    /// the absolute one does not: below a directory that may not be searched, or
    /// that was renamed.
    given: Option<PathBuf>,
    seen: Seen,
    slot: Arc<Slot>,
    /// Dropped after the file is closed.
    _held: Held,
}

impl SharedFile {
    /// Opens a file, which the caller knows to be a regular one.
    pub(crate) fn open(files: &'static OpenFiles, path: &LocalPath) -> io::Result<Self> {
        // Also for an opening that fails, which may have lowered the bound.
        let held = Held::new(files);
        let slot = Arc::new(Slot {
            file: RwLock::new(None),
            used: AtomicU64::new(0),
            opening: Mutex::new(()),
        });
        let reading = files.open_into(&slot, || File::open(path.on_disk()))?;
        let metadata = reading.metadata();
        drop(reading);
        // Made before the error is given, so that the file is closed.
        let mut file = Self {
            files,
            path: std::path::absolute(path.on_disk()).unwrap_or_else(|_| path.on_disk().into()),
            given: (path.given().is_relative()).then(|| path.given().to_owned()),
            seen: Seen::default(),
            slot,
            _held: held,
        };
        file.seen = Seen::of(&metadata?);
        Ok(file)
    }

    /// The length of the file when it was opened first.
    pub(crate) fn length(&self) -> u64 {
        self.seen.length
    }

    /// The file, open for one read.
    ///
    /// # Errors
    ///
    /// When it was closed: it cannot be opened again, or is not the file that
    /// it was.
    pub(crate) fn reading(&self) -> io::Result<Reading<'_>> {
        if self.files.queued.load(Ordering::Relaxed) != 0 {
            // Behind those that wait, else they might wait for ever.
            self.files.after_the_others();
        }
        if let Some(reading) = self.if_open() {
            return Ok(reading);
        }
        let _opening = lock(&self.slot.opening);
        if let Some(reading) = self.if_open() {
            return Ok(reading);
        }
        self.files.open_into(&self.slot, || self.open_again())
    }

    fn if_open(&self) -> Option<Reading<'_>> {
        let file = (self.slot.file.read()).unwrap_or_else(PoisonError::into_inner);
        file.as_ref()?;
        let now = self.files.clock.load(Ordering::Relaxed);
        if self.slot.used.load(Ordering::Relaxed) != now {
            self.slot.used.store(now, Ordering::Relaxed);
        }
        Some(Reading {
            files: self.files,
            file: Some(file),
        })
    }

    /// That an open file is as it was when it was opened first, asked after its
    /// bytes were read.
    pub(crate) fn check(&self, file: &File) -> io::Result<()> {
        self.seen.unchanged(&Seen::of(&file.metadata()?))
    }

    /// Opens the file that was closed.
    fn open_again(&self) -> io::Result<File> {
        self.open_with(|path| self.open_at(path, || ()))
    }

    /// Opens with `open` the file that was closed, by its absolute path or else
    /// as it was given. A refusal of the system is passed on at once, from either
    /// path: it says nothing of the path.
    fn open_with(&self, open: impl Fn(&Path) -> io::Result<File>) -> io::Result<File> {
        let opened = open(&self.path);
        match (&opened, &self.given) {
            (Err(error), Some(given)) if !none_left(error) => {
                // The first error tells more, unless only the second may pass.
                let again = open(given);
                if again.as_ref().err().is_none_or(none_left) {
                    again
                } else {
                    opened
                }
            }
            _ => opened,
        }
    }

    /// Opens the file at `path`, if it is there. It is looked at before too: a
    /// named pipe in its place would wait for ever. `between` is for the tests.
    fn open_at(&self, path: &Path, between: impl FnOnce()) -> io::Result<File> {
        self.seen.check(&std::fs::metadata(path).map_err(gone)?)?;
        between();
        let file = File::open(path).map_err(gone)?;
        self.seen.check(&file.metadata()?)?;
        Ok(file)
    }
}

impl Drop for SharedFile {
    fn drop(&mut self) {
        let mut state = lock(&self.files.state);
        let open = &mut state.open;
        let Some(index) = open.iter().position(|slot| Arc::ptr_eq(slot, &self.slot)) else {
            return;
        };
        open.swap_remove(index);
        let place = self.files.given(&state);
        drop(state);
        let mut slot = (self.slot.file.write()).unwrap_or_else(PoisonError::into_inner);
        drop(slot.take());
        drop(place);
    }
}

/// What tells whether a file is the one that was opened, unchanged.
#[derive(Default)]
struct Seen {
    length: u64,
    /// `None` where the system does not give it.
    modified: Option<SystemTime>,
    /// The device and the number of the file on it.
    #[cfg(unix)]
    node: (u64, u64),
    /// The standard library gives no number of a file on other systems.
    #[cfg(not(unix))]
    created: Option<SystemTime>,
}

impl Seen {
    fn of(metadata: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            length: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(unix)]
            node: (metadata.dev(), metadata.ino()),
            #[cfg(not(unix))]
            created: metadata.created().ok(),
        }
    }

    fn check(&self, metadata: &Metadata) -> io::Result<()> {
        let now = Self::of(metadata);
        #[cfg(unix)]
        let same = self.node == now.node;
        #[cfg(not(unix))]
        let same = self.created == now.created;
        if !same || !metadata.is_file() {
            return Err(changed("another file is in its place"));
        }
        self.unchanged(&now)
    }

    /// That what may change of an open file did not.
    fn unchanged(&self, now: &Self) -> io::Result<()> {
        if self.length != now.length {
            return Err(changed(&format!(
                "it was {} bytes long and is now {}",
                self.length, now.length
            )));
        }
        if self.modified != now.modified {
            return Err(changed("it was written to after it was opened"));
        }
        Ok(())
    }
}

/// The error of a file that cannot be found again. Not that of a share or a drive
/// of Windows that is away, which its error calls not found too.
fn gone(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::NotFound && is_of_the_file(&error, true) {
        changed("it is no longer there")
    } else {
        error
    }
}

/// The error of a file that is not the one that was opened. It is of no kind
/// that says that there is no file: there was one, and it was read (IO-17).
fn changed(how: &str) -> io::Error {
    io::Error::other(format!("the file changed while it was read: {how}"))
}

#[cfg(test)]
mod tests;
