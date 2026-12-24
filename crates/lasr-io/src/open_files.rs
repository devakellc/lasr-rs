//! The descriptors of the local files (IO-5): any number of files may be in
//! use at once, and at most [`MAX_OPEN_FILES`] of them are open. The one read
//! longest ago is closed when another is needed, and opened again when it is
//! read, if it is still the file that it was.
//!
//! A read of a file that is open takes no lock that reads of other files take.
//! It holds the lock of its own file for reading, so that the file is not
//! closed under it, and looks at a counter that is written only when more files
//! are being read at once than may be open. Then alone reads wait, in the order
//! in which they came, for one of the reads in progress to end; each of these
//! holds one descriptor and waits for no other, so that the wait has an end.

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

/// The most local files that the process holds open for reading at once,
/// whatever the number of [`LocalFile`](crate::LocalFile)s, and so the most that
/// are read at the same moment. A process may open 256 files on macOS and 1,024
/// on Linux unless it is told otherwise: of the 256 this leaves 160, 64 of them
/// for the connections of IO-6 and the others for the outputs, the spill files
/// and the libraries.
pub const MAX_OPEN_FILES: usize = 96;

/// The open files of the process.
pub(crate) static OPEN_FILES: OpenFiles = OpenFiles::new(MAX_OPEN_FILES);

/// Files that share a number of descriptors.
pub(crate) struct OpenFiles {
    most: usize,
    /// The clock by which a file knows when it was read last. Only the opening
    /// of a file moves it, by two: the file takes the time between, after the
    /// reads before it and before those that follow. So reads of open files
    /// do not write to what they share, and only those between two openings
    /// are not told apart.
    clock: AtomicU64,
    /// How many threads wait for their turn or have it. It follows `State`, for
    /// the reads that do not lock that.
    queued: AtomicUsize,
    state: Mutex<State>,
    /// Told when a turn ends, a place is given back or, while somebody is
    /// queued, a read ends.
    changed: Condvar,
}

struct State {
    /// The files that are open. Each of them has a place.
    open: Vec<Arc<Slot>>,
    /// The descriptors that are held, or about to be: those of `open`, of files
    /// being opened and of files being closed.
    places: usize,
    /// The ticket of the next thread that queues, and of the one whose turn it
    /// is.
    next: u64,
    serving: u64,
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
struct Place<'p>(&'p OpenFiles);

/// The turn of a thread that found no descriptor. While somebody is queued, no
/// other thread begins a read before it had its turn.
struct Turn<'p>(&'p OpenFiles);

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
                open: Vec::new(),
                places: 0,
                next: 0,
                serving: 0,
            }),
            changed: Condvar::new(),
        }
    }

    fn wait<'s>(&self, state: MutexGuard<'s, State>) -> MutexGuard<'s, State> {
        self.changed
            .wait(state)
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells those that are queued that something changed.
    fn tell(&self, state: &State) {
        if state.next != state.serving {
            self.changed.notify_all();
        }
    }

    /// Queues, and waits until everybody who queued before had their turn.
    fn turn(&self) -> Turn<'_> {
        let mut state = lock(&self.state);
        let ticket = state.next;
        state.next += 1;
        self.queued.fetch_add(1, Ordering::SeqCst);
        // Against the one in `Reading::drop`: either the read that ends sees
        // that somebody is queued, or whoever is queued sees that it ended.
        fence(Ordering::SeqCst);
        while state.serving != ticket {
            state = self.wait(state);
        }
        Turn(self)
    }

    /// A free descriptor, or that of the file read longest ago, which the caller
    /// closes once it has let go of `state`. `None` when all are in use.
    fn take(&self, state: &mut State) -> Option<(Place<'_>, Option<File>)> {
        if state.places < self.most {
            state.places += 1;
            return Some((Place(self), None));
        }
        let idle = state.idle()?;
        Some((Place(self), Some(idle)))
    }

    /// Opens a file with `open` into its slot, which is empty, and keeps it
    /// open for a read. The caller holds `Slot::opening`.
    fn open_into<'s>(
        &'s self,
        slot: &'s Arc<Slot>,
        open: impl Fn() -> io::Result<File>,
    ) -> io::Result<Reading<'s>> {
        let mut state = lock(&self.state);
        // Who is queued comes first.
        let taken = if state.next == state.serving {
            self.take(&mut state)
        } else {
            None
        };
        drop(state);
        if let Some((place, idle)) = taken {
            drop(idle);
            match open() {
                Err(error) if none_left(&error) => {}
                opened => return Ok(place.keep(slot, opened?)),
            }
        }
        // All are in use, or the system has fewer than this counts on.
        let turn = self.turn();
        loop {
            let place = turn.place();
            match open() {
                Err(error) if none_left(&error) => {
                    drop(place);
                    if !turn.close_one() {
                        return Err(error);
                    }
                }
                opened => return Ok(place.keep(slot, opened?)),
            }
        }
    }
}

impl State {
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
        let files = self.0;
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
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        state.places -= 1;
        self.0.tell(&state);
    }
}

impl<'p> Turn<'p> {
    /// Waits until a descriptor can be had.
    fn place(&self) -> Place<'p> {
        let mut state = lock(&self.0.state);
        loop {
            if let Some((place, idle)) = self.0.take(&mut state) {
                drop(state);
                drop(idle);
                return place;
            }
            state = self.0.wait(state);
        }
    }

    /// Closes one file, once one is idle. `false` when none is held: the
    /// descriptors are used up by others than these files.
    fn close_one(&self) -> bool {
        let mut state = lock(&self.0.state);
        loop {
            if let Some(idle) = state.idle() {
                drop(state);
                drop(idle);
                drop(Place(self.0));
                return true;
            }
            if state.places == 0 {
                return false;
            }
            state = self.0.wait(state);
        }
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        state.serving += 1;
        self.0.queued.fetch_sub(1, Ordering::SeqCst);
        self.0.changed.notify_all();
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
            self.files.tell(&lock(&self.files.state));
        }
    }
}

/// A file that is read for as long as this lives, whether it is open or not.
pub(crate) struct SharedFile {
    files: &'static OpenFiles,
    /// Absolute: the process may change its directory while the file is closed.
    path: PathBuf,
    seen: Seen,
    slot: Arc<Slot>,
}

impl SharedFile {
    /// Opens a file, which the caller knows to be a regular one.
    pub(crate) fn open(files: &'static OpenFiles, path: &Path) -> io::Result<Self> {
        let slot = Arc::new(Slot {
            file: RwLock::new(None),
            used: AtomicU64::new(0),
            opening: Mutex::new(()),
        });
        let reading = files.open_into(&slot, || File::open(path))?;
        let metadata = reading.metadata();
        drop(reading);
        // Made before the error is given, so that the file is closed.
        let mut file = Self {
            files,
            path: std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()),
            seen: Seen::default(),
            slot,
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
            drop(self.files.turn());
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

    /// Opens the file that was closed. It is looked at before too: a named pipe
    /// in its place would wait for ever.
    fn open_again(&self) -> io::Result<File> {
        let gone = |error: io::Error| match error.kind() {
            io::ErrorKind::NotFound => changed("it is no longer there"),
            _ => error,
        };
        self.seen
            .check(&std::fs::metadata(&self.path).map_err(gone)?)?;
        let file = File::open(&self.path).map_err(gone)?;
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
        drop(state);
        let mut slot = (self.slot.file.write()).unwrap_or_else(PoisonError::into_inner);
        drop(slot.take());
        drop(Place(self.files));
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

/// The error of a file that is not the one that was opened. It is of no kind
/// that says that there is no file: there was one, and it was read (IO-17).
fn changed(how: &str) -> io::Error {
    io::Error::other(format!("the file changed while it was read: {how}"))
}

#[cfg(test)]
mod tests;
