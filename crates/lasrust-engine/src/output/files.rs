//! Files written under a temporary name and renamed when they are complete
//! (EN-36, EN-37, EN-39).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use lasrust_io::LocalPath;

use super::name::System;
use super::{OutputError, OutputName, OutputPath, shown};
use crate::printable;
use crate::report::MAX_LISTED;
use crate::runner::Error;

/// The output files of one run: it creates them, and removes whatever is not
/// committed when the run ends.
///
/// The end is [`end`](Self::end), or the drop of this value, so that a panic
/// that unwinds cleans up too. After it nothing is created nor committed, by
/// any thread, so that a file of a cancelled run cannot appear late.
///
/// A process that is killed (`kill -9`, a power cut) cleans up nothing: it
/// leaves its files `<name>.<16 digits>.part` beside the outputs, the
/// directories it made, the files committed before, whole, and under every
/// other name what was there before the run. No later run removes a `.part`
/// file, since another run may be writing it.
///
/// First the contents of all files go to the disk, then the run is asked whether it
/// stops, then the files get their names (EN-45). The engine sees to it for every output
/// (`sync`), so that a stage only commits.
#[derive(Debug)]
pub struct OutputFiles {
    run: Arc<Shared>,
    /// The chunk whose files this creates, by its place; `None` for those of the run.
    of: Option<usize>,
}

/// What sends a file to the disk, given its final name.
type Sync = dyn Fn(&File, &Path) -> io::Result<()> + Send + std::marker::Sync;

struct Shared {
    sync: Box<Sync>,
    keep: bool,
    scratch: Option<LocalPath>,
    /// Every output of the run is on the disk: none is created or written any more.
    is_complete: AtomicBool,
    /// The nanoseconds that the engine waited for the disk ([`OutputFiles::sync`]).
    waited: AtomicU64,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    ended: bool,
    next: u64,
    /// The files under their temporary names.
    open: BTreeMap<u64, Part>,
    /// The final names of the files that were created, and neither committed nor
    /// discarded, be they open or dropped, each with the number of such files.
    unnamed: HashMap<PathBuf, usize>,
    /// The names of those that were committed, but for the ones of chunks that ended
    /// well.
    named: HashSet<PathBuf>,
    /// How many those of chunks that ended well were.
    of_chunks: usize,
    /// The place of the chunk and the stage of the first of those, as many as a report
    /// lists: a run may have a million.
    first_of_chunks: BTreeSet<(usize, usize)>,
    /// The directories made for the outputs, each after the one it is in.
    made: Vec<PathBuf>,
    /// Those in which files or directories got names that may not be on the disk yet.
    renamed: BTreeSet<PathBuf>,
}

/// A file under its temporary name.
#[derive(Debug)]
struct Part {
    path: PathBuf,
    /// Nobody wants it, also when incomplete files are kept.
    is_discarded: bool,
    /// The chunk that it is of.
    of: Option<usize>,
    /// The file while somebody has it open, and what it is to be.
    file: Weak<Open>,
    output: Option<OutputPath>,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared")
            .field("keep", &self.keep)
            .field("scratch", &self.scratch.as_ref().map(LocalPath::on_disk))
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// An output while it is open.
#[derive(Debug)]
struct Open {
    file: File,
    /// Whether the disk has all that was written.
    is_synced: AtomicBool,
}

impl State {
    /// A file for this output was committed or discarded.
    fn settled(&mut self, target: &Path) {
        if let Some(count) = self.unnamed.get_mut(target) {
            *count -= 1;
            if *count == 0 {
                self.unnamed.remove(target);
            }
        }
    }
}

/// What a run left that is no output.
#[derive(Debug, Default)]
pub struct Leftovers {
    /// The incomplete outputs that the user asked to keep, by their temporary
    /// names.
    pub kept: Vec<PathBuf>,
    /// The temporary files that could not be removed.
    pub not_removed: Vec<OutputError>,
}

impl Shared {
    /// A panic of another thread leaves the state whole: nothing in it is
    /// changed in two steps.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl OutputFiles {
    /// The files of a run. `keep` leaves incomplete outputs under their
    /// temporary names (`--keep-partial`); `scratch` is the directory of the
    /// scratch files (`--temp-dir`), created when it is needed, or `None` to
    /// put each beside its output. Nothing is created yet: this is called before
    /// anything is read.
    ///
    /// # Errors
    ///
    /// A `scratch` that is a URL, a name for GDAL, one that Windows does not have
    /// there, or that of a file.
    pub fn new(keep: bool, scratch: Option<PathBuf>) -> Result<Self, OutputError> {
        if let Some(dir) = &scratch {
            OutputName::check_dir("--temp-dir", dir, System::HERE)?;
        }
        Ok(Self::with(keep, scratch, Box::new(|file, _| synced(file))))
    }

    /// As [`new`](Self::new), but for tests of what a disk does that fails or is slow.
    /// `sync` sends a file to it, whose final name it is given.
    #[doc(hidden)]
    pub fn syncing(
        sync: impl Fn(&File, &Path) -> io::Result<()> + Send + std::marker::Sync + 'static,
    ) -> Self {
        Self::with(false, None, Box::new(sync))
    }

    fn with(keep: bool, scratch: Option<PathBuf>, sync: Box<Sync>) -> Self {
        let run = Shared {
            sync,
            keep,
            scratch: scratch.map(LocalPath::from),
            is_complete: AtomicBool::new(false),
            waited: AtomicU64::new(0),
            state: Mutex::default(),
        };
        Self {
            run: Arc::new(run),
            of: None,
        }
    }

    /// A relative directory of scratch files starts in this one, not in the current one.
    #[must_use]
    pub(crate) fn starting_in(mut self, directory: &Arc<Path>) -> Self {
        if let Some(run) = Arc::get_mut(&mut self.run) {
            run.scratch = run.scratch.take().map(|dir| dir.starting_in(directory));
        }
        self
    }

    /// The same files, of which it creates those of a chunk.
    pub(crate) fn of_chunk(&self, place: usize) -> Self {
        Self {
            run: Arc::clone(&self.run),
            of: Some(place),
        }
    }

    /// The same files, of which an ordered output creates those of chunks as it comes to
    /// them: they are none of what a chunk itself sends to the disk.
    pub(crate) fn in_turn(&self) -> Self {
        self.of_chunk(usize::MAX)
    }

    /// Sends the files that are still open to the disk, those of the chunk or, for the
    /// run, all, after which no output is created or written. `check` is asked before
    /// each and after the last. When it gives nothing, the names can follow. Waits for
    /// the disk: not for a thread of the pool (EN-19). `named` adds to the error of an
    /// output whose it is.
    pub(crate) fn sync(
        &self,
        check: &dyn Fn() -> Result<(), Error>,
        named: &dyn Fn(Error, &OutputPath) -> Error,
    ) -> Result<(), Error> {
        if self.of.is_none() {
            self.run.is_complete.store(true, Ordering::Relaxed);
        }
        let state = self.run.lock();
        let parts = state.open.values();
        let parts =
            parts.filter(|part| !part.is_discarded && (self.of.is_none() || part.of == self.of));
        let parts = parts.filter_map(|part| Some((part.file.upgrade()?, part.output.clone()?)));
        let parts: Vec<_> = parts.collect();
        // Others go on with their files.
        drop(state);
        for (open, output) in parts {
            check()?;
            let start = Instant::now();
            let sent = open.sync(&self.run, &output);
            self.waited(start);
            sent.map_err(|error| named(Error::Run(Box::new(error)), &output))?;
        }
        check()
    }

    /// Creates an output under a temporary name beside its final one, with the
    /// directories that are missing.
    ///
    /// # Errors
    ///
    /// What the system refuses; a run that has ended.
    pub fn create(&self, output: &OutputPath) -> Result<OutputFile, OutputError> {
        // Held while the file is created: `end` removes it or prevents it.
        let mut state = self.run.lock();
        if state.ended {
            return Err(OutputError::Ended {
                name: output.shown(),
            });
        }
        let failed = |error| OutputError::File {
            doing: "create",
            name: output.shown(),
            error,
        };
        if self.run.is_complete.load(Ordering::Relaxed) {
            return Err(failed(too_late()));
        }
        #[allow(unused_mut, reason = "only Unix changes it")]
        let mut options = OpenOptions::new();
        // What replaces a file that others may not read is not theirs to read
        // while it is written, nor when the process is killed: `commit` gives it
        // the permissions of the old one.
        #[cfg(unix)]
        if let Ok(replaced) = fs::metadata(output.target()) {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            options.mode(replaced.permissions().mode() & 0o700);
        }
        let created = create_new(output.target(), &options, &mut state.made, random);
        let (file, path) = created.map_err(failed)?;
        let id = state.next;
        state.next += 1;
        let file = Arc::new(Open {
            file,
            is_synced: AtomicBool::new(false),
        });
        let part = Part {
            path: path.clone(),
            is_discarded: false,
            of: self.of,
            file: Arc::downgrade(&file),
            output: Some(output.clone()),
        };
        state.open.insert(id, part);
        *state.unnamed.entry(output.target().to_owned()).or_default() += 1;
        drop(state);
        Ok(OutputFile {
            run: Arc::clone(&self.run),
            id,
            output: output.clone(),
            path,
            file: Some(file),
        })
    }

    /// Creates a scratch file for an output, such as the spill of its waiting
    /// pieces, in the directory given by the user or beside the output. It loses
    /// its name at once, or, on Windows, when it is closed: it is gone with its
    /// last use, also when the process is killed.
    ///
    /// # Errors
    ///
    /// What the system refuses; a run that has ended.
    pub fn scratch(&self, output: &OutputPath) -> Result<ScratchFile, OutputError> {
        match (&self.run.scratch, output.target().file_name()) {
            (Some(dir), Some(name)) => {
                self.nameless(output, &dir.on_disk().join(name), dir.given())
            }
            _ => self.beside(output),
        }
    }

    fn waited(&self, since: Instant) {
        let nanoseconds = u64::try_from(since.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.run.waited.fetch_add(nanoseconds, Ordering::Relaxed);
    }

    /// How long the engine waited for the disk, for each file and directory added up.
    pub(crate) fn time_of_syncs(&self) -> Duration {
        Duration::from_nanos(self.run.waited.load(Ordering::Relaxed))
    }

    /// Sends the directories in which files got their names since the last call to the
    /// disk, and that of `also`, which another wrote: after a power cut a name could be
    /// missing else (D404). Gives those that could not be; Windows has no way to do it.
    pub(crate) fn sync_names(&self, also: Option<&OutputPath>) -> Vec<OutputError> {
        let mut all = std::mem::take(&mut self.run.lock().renamed);
        all.extend(
            also.filter(|file| !file.in_place())
                .map(|file| dir_of(file.target())),
        );
        if cfg!(not(unix)) {
            return Vec::new();
        }
        let start = Instant::now();
        let failed = all.into_iter().filter_map(|dir| {
            let sent = File::open(&dir).and_then(|open| (self.run.sync)(&open, &dir));
            let error = sent.err()?;
            Some(OutputError::File {
                doing: "make sure that the new names are on the disk in",
                name: shown(&dir),
                error,
            })
        });
        let failed = failed.collect();
        self.waited(start);
        failed
    }

    /// Makes sure that files can be created in the directory of an output, and
    /// creates it: a scratch file is made there, and gone. Before anything is read,
    /// once for each directory (EN-10).
    ///
    /// # Errors
    ///
    /// Those of [`scratch`](Self::scratch).
    pub fn probe(&self, output: &OutputPath) -> Result<(), OutputError> {
        self.beside(output).map(drop)
    }

    /// A scratch file beside an output.
    fn beside(&self, output: &OutputPath) -> Result<ScratchFile, OutputError> {
        let beside = output.target();
        self.nameless(output, beside, beside.parent().unwrap_or(Path::new("")))
    }

    /// `dir` is the directory of `beside`, as messages show it.
    fn nameless(
        &self,
        output: &OutputPath,
        beside: &Path,
        dir: &Path,
    ) -> Result<ScratchFile, OutputError> {
        let mut state = self.run.lock();
        if state.ended {
            return Err(OutputError::Ended {
                name: output.shown(),
            });
        }
        let dir = shown(dir);
        let mut options = OpenOptions::new();
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_FLAG_DELETE_ON_CLOSE and FILE_ATTRIBUTE_TEMPORARY, which
            // keeps it from the disk while memory lasts. Nobody else opens it,
            // as the mode has it on Unix. It has its name until it is closed: who
            // lists the directory finds it beside the output.
            options
                .custom_flags(0x0400_0000 | 0x0000_0100)
                .share_mode(0);
        }
        let created = create_new(beside, &options, &mut state.made, random);
        #[cfg(not(windows))]
        let created = created.and_then(|(file, path)| {
            fs::remove_file(&path)?;
            Ok((file, path))
        });
        match created {
            Ok((file, _)) => Ok(ScratchFile { file, dir }),
            Err(error) => Err(OutputError::File {
                doing: "create a scratch file in",
                name: dir,
                error,
            }),
        }
    }

    /// Takes the file that has the name of an output away, to a temporary name beside
    /// it, until it is [put back](SetAside::put_back) or removed: an index that must not
    /// be read while what it lists is replaced. `None` when no regular file is there.
    ///
    /// # Errors
    ///
    /// What the system refuses; a run that has ended. The file is then still there.
    pub(crate) fn set_aside(&self, output: &OutputPath) -> Result<Option<SetAside>, OutputError> {
        let target = output.target();
        if !target.symlink_metadata().is_ok_and(|of| of.is_file()) {
            return Ok(None);
        }
        let failed = |error| OutputError::File {
            doing: "replace",
            name: output.shown(),
            error,
        };
        let mut state = self.run.lock();
        if state.ended {
            return Err(OutputError::Ended {
                name: output.shown(),
            });
        }
        // The name is taken by a file, which the other then replaces.
        let created = create_new(target, &OpenOptions::new(), &mut state.made, random);
        let path = created.map_err(failed)?.1;
        let id = state.next;
        state.next += 1;
        let part = Part {
            path: path.clone(),
            is_discarded: true,
            of: None,
            file: Weak::new(),
            output: None,
        };
        state.open.insert(id, part);
        drop(state);
        if let Err(error) = rename(&self.run, target, &path, |_| {}) {
            let mut state = self.run.lock();
            if remove(&path).is_ok() {
                state.open.remove(&id);
            }
            return Err(error.map_or_else(
                || OutputError::Ended {
                    name: output.shown(),
                },
                failed,
            ));
        }
        Ok(Some(SetAside {
            run: Arc::clone(&self.run),
            id,
            target: target.to_owned(),
            path,
            is_stale: false,
        }))
    }

    /// Whether a file was created for an output, and neither committed nor discarded:
    /// a defect of who wrote it, when all went well.
    pub(crate) fn is_unnamed(&self, output: &OutputPath) -> bool {
        self.run.lock().unnamed.contains_key(output.target())
    }

    /// Whether an output was committed.
    pub(crate) fn is_named(&self, output: &OutputPath) -> bool {
        self.run.lock().named.contains(output.target())
    }

    /// The chunk at `place`, whose `stage` has this output, ended well, and nothing can
    /// fail for it any more: the output is counted from here on, and only the first ones
    /// are known.
    pub(crate) fn settle(&self, output: &OutputPath, place: usize, stage: usize) {
        let mut state = self.run.lock();
        if state.named.remove(output.target()) {
            state.of_chunks += 1;
            state.first_of_chunks.insert((place, stage));
            if state.first_of_chunks.len() > MAX_LISTED {
                state.first_of_chunks.pop_last();
            }
        }
    }

    /// How many files of chunks that ended well were committed by then.
    pub(crate) fn of_chunks(&self) -> usize {
        self.run.lock().of_chunks
    }

    /// The first of these in the order of the chunks and then of the stages, whatever
    /// chunk ended first: the place of the chunk and the stage of each.
    pub(crate) fn first_of_chunks(&self) -> BTreeSet<(usize, usize)> {
        self.run.lock().first_of_chunks.clone()
    }

    /// Ends the run, well or not: every file that is not committed is removed,
    /// or kept when the user asked for it and nobody discarded it, and every
    /// directory that was made for one and holds nothing. Called again, it tries again what failed.
    pub fn end(&self) -> Leftovers {
        let mut state = self.run.lock();
        state.ended = true;
        let mut left = Leftovers::default();
        state.open.retain(
            |_,
             Part {
                 path, is_discarded, ..
             }| {
                if self.run.keep && !*is_discarded {
                    left.kept.push(path.clone());
                    return true;
                }
                let Err(error) = remove(path) else {
                    return false;
                };
                left.not_removed.push(OutputError::File {
                    doing: "remove the temporary file",
                    name: printable(&path.to_string_lossy()).into_owned(),
                    error,
                });
                true
            },
        );
        // The system removes none that holds something. Those of files that could
        // not be removed are for the next call.
        let mut stay = Vec::new();
        while let Some(dir) = state.made.pop() {
            if fs::remove_dir(&dir).is_err() {
                state.renamed.insert(dir_of(&dir));
                if !state.open.is_empty() {
                    stay.push(dir);
                }
            }
        }
        stay.reverse();
        state.made = stay;
        left
    }
}

impl Drop for OutputFiles {
    fn drop(&mut self) {
        // The run goes on after a chunk.
        if self.of.is_none() {
            self.end();
        }
    }
}

/// Removes a file; one that is gone is removed.
fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// An output that is being written, empty at first, for reading and writing.
/// Only [`commit`](Self::commit) gives it its name. Dropped, it is removed, which is
/// for a chunk that fails and a run that ends early; one that is not wanted though all
/// went well is [discarded](Self::discard).
///
/// It has no buffer. The errors of `Write` and `Seek` are those of the system,
/// which do not name the file: a writer of a format does.
#[derive(Debug)]
pub struct OutputFile {
    run: Arc<Shared>,
    id: u64,
    output: OutputPath,
    path: PathBuf,
    /// `None` once it is closed.
    file: Option<Arc<Open>>,
}

impl Open {
    /// Sends what was written to the disk, unless it is there.
    fn sync(&self, run: &Shared, output: &OutputPath) -> Result<(), OutputError> {
        if self.is_synced.swap(true, Ordering::Relaxed) {
            return Ok(());
        }
        // A network disk says only here that it is full, and without it a
        // power cut could leave an empty file under the name (D205).
        (run.sync)(&self.file, output.target()).map_err(|error| {
            self.is_synced.store(false, Ordering::Relaxed);
            OutputError::File {
                doing: "write",
                name: printable(output.name()).into_owned(),
                error,
            }
        })
    }
}

/// The error of a stage that writes when the outputs are to get their names: a defect.
fn too_late() -> io::Error {
    io::Error::other("every output of the run is complete")
}

impl OutputFile {
    /// Where it is until it has its name.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Which output it is.
    pub fn output(&self) -> &OutputPath {
        &self.output
    }

    /// Cuts the file to its first `bytes` bytes.
    pub(crate) fn cut(&mut self, bytes: u64) -> io::Result<()> {
        self.written()?.set_len(bytes)
    }

    /// Sends what was written to the disk and closes the file, which waits for its name:
    /// a run may have more of them than a process may have open. Waits for the disk, as
    /// [`commit`](Self::commit) then does not.
    ///
    /// # Errors
    ///
    /// What the system refuses, such as bytes that do not reach a full disk.
    pub fn close(&mut self) -> Result<(), OutputError> {
        let Some(file) = self.file.take() else {
            return Ok(());
        };
        file.sync(&self.run, &self.output)
    }

    /// Ends the file: what was written goes to the disk, and the file takes its
    /// name, in the place of a file that has it already, whose mode it takes on
    /// Unix, though not its owner nor its access lists. Waits for the disk: not for a thread of the pool (EN-19).
    ///
    /// # Errors
    ///
    /// What the system refuses, such as bytes that do not reach a full disk;
    /// a run that has ended. The file that was there is then still there.
    pub fn commit(self) -> Result<(), OutputError> {
        self.commit_if(|| true).map(|_| ())
    }

    /// As [`commit`](Self::commit), when `may` still says so: it is asked directly before
    /// the file takes its name, after all else that takes time. `false` when it did not,
    /// and the file is gone.
    ///
    /// # Errors
    ///
    /// Those of [`commit`](Self::commit).
    pub(crate) fn commit_if(mut self, may: impl Fn() -> bool) -> Result<bool, OutputError> {
        self.close()?;
        let name = printable(self.output.name()).into_owned();
        let failed = |doing, error| OutputError::File {
            doing,
            name: name.clone(),
            error,
        };
        #[cfg(unix)]
        if let Ok(replaced) = fs::metadata(self.output.target()) {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::Permissions::from_mode(replaced.permissions().mode() & 0o777);
            // A share may have none: the file is whole all the same.
            let _ = fs::set_permissions(&self.path, mode);
        }
        let renamed = rename_if(&self.run, &self.path, self.output.target(), may, |state| {
            state.open.remove(&self.id);
            state.settled(self.output.target());
            state.named.insert(self.output.target().to_owned());
            state.renamed.insert(dir_of(self.output.target()));
        });
        renamed.map_err(|error| match error {
            Some(error) => failed("give its name to", error),
            None => OutputError::Ended { name: name.clone() },
        })
    }

    /// Removes the file, which is not to be there after all, also when incomplete
    /// files are kept. One that cannot be removed now is tried again at the end of the
    /// run, and told then ([`OutputFiles::end`]).
    pub fn discard(mut self) {
        // Closed first: some systems remove no open file.
        self.file = None;
        let mut state = self.run.lock();
        state.settled(self.output.target());
        if let Some(part) = state.open.get_mut(&self.id) {
            part.is_discarded = true;
            if remove(&self.path).is_ok() {
                state.open.remove(&self.id);
            }
        }
    }

    fn file(&self) -> io::Result<&File> {
        let open = self.file.as_ref();
        let open = open.ok_or_else(|| io::Error::other("the file is closed"))?;
        Ok(&open.file)
    }

    /// The file, to change it.
    fn written(&self) -> io::Result<&File> {
        let file = self.file()?;
        if self.run.is_complete.load(Ordering::Relaxed) {
            return Err(too_late());
        }
        if let Some(open) = &self.file {
            open.is_synced.store(false, Ordering::Relaxed);
        }
        Ok(file)
    }
}

impl Drop for OutputFile {
    fn drop(&mut self) {
        // Closed first: some systems remove no open file.
        self.file = None;
        if self.run.keep {
            return;
        }
        let mut state = self.run.lock();
        // What cannot be removed now stays listed, for `end`.
        if state.open.contains_key(&self.id) && remove(&self.path).is_ok() {
            state.open.remove(&self.id);
        }
    }
}

#[cfg(test)]
thread_local! {
    /// How often this thread has written to a file of an output, scratch files aside.
    pub(crate) static WRITES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

impl Write for OutputFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        #[cfg(test)]
        WRITES.set(WRITES.get() + 1);
        self.written()?.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file()?.flush()
    }
}

impl Read for OutputFile {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.file()?.read(bytes)
    }
}

impl Seek for OutputFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.file()?.seek(to)
    }
}

/// Gives a file another name while the run goes on, and calls `then`. The error is
/// `None` when the run has ended.
fn rename(
    run: &Shared,
    from: &Path,
    to: &Path,
    then: impl FnOnce(&mut State),
) -> Result<(), Option<io::Error>> {
    rename_if(run, from, to, || true, then).map(|_| ())
}

/// As [`rename`], when `may` says so directly before; `false` when it does not.
fn rename_if(
    run: &Shared,
    from: &Path,
    to: &Path,
    may: impl Fn() -> bool,
    then: impl FnOnce(&mut State),
) -> Result<bool, Option<io::Error>> {
    let mut wait = FIRST_WAIT;
    loop {
        // Held while the file is renamed, so that nothing appears after
        // the end of the run; not while waiting.
        let mut state = run.lock();
        if state.ended {
            return Err(None);
        }
        if !may() {
            return Ok(false);
        }
        match fs::rename(from, to) {
            Ok(()) => {
                then(&mut state);
                return Ok(true);
            }
            Err(error) if may_pass(&error, wait) => {
                drop(state);
                std::thread::sleep(wait);
                wait *= 2;
            }
            Err(error) => return Err(Some(error)),
        }
    }
}

/// A file of before the run that lost its name for a while
/// ([`OutputFiles::set_aside`]). Dropped, it is removed when it is
/// [stale](Self::is_stale), and else put back.
#[derive(Debug)]
pub(crate) struct SetAside {
    run: Arc<Shared>,
    id: u64,
    target: PathBuf,
    path: PathBuf,
    /// What it lists was replaced: nobody may read it again.
    pub(crate) is_stale: bool,
}

impl SetAside {
    /// Gives the file its name back, unless another run has written one meanwhile.
    ///
    /// # Errors
    ///
    /// What the system refuses: the error says where the file is, and it stays there.
    pub(crate) fn put_back(mut self) -> Result<(), OutputError> {
        self.is_stale = true;
        if is_there(&self.target) {
            return Ok(());
        }
        let renamed = rename(&self.run, &self.path, &self.target, |state| {
            state.open.remove(&self.id);
        });
        renamed.map_err(|error| {
            self.run.lock().open.remove(&self.id);
            OutputError::File {
                doing: "give its name back to",
                name: shown(&self.path),
                error: error.unwrap_or_else(|| io::Error::other("the run has ended")),
            }
        })
    }
}

impl Drop for SetAside {
    fn drop(&mut self) {
        if !self.is_stale && !is_there(&self.target) {
            let _ = rename(&self.run, &self.path, &self.target, |state| {
                state.open.remove(&self.id);
            });
            return;
        }
        // Else put back, or left where the error says.
        let mut state = self.run.lock();
        if state.open.contains_key(&self.id) && remove(&self.path).is_ok() {
            state.open.remove(&self.id);
        }
    }
}

/// A file without a name, for reading and writing, that is gone when it is
/// dropped ([`OutputFiles::scratch`]). Its errors name its directory, which is
/// the one that is full.
#[derive(Debug)]
pub struct ScratchFile {
    file: File,
    dir: String,
}

impl ScratchFile {
    fn named<T>(&self, result: io::Result<T>) -> io::Result<T> {
        result.map_err(|error| {
            let text = format!("a scratch file in '{}': {error}", self.dir);
            io::Error::new(error.kind(), text)
        })
    }

    /// Writes all bytes at a place of the file, for several threads at once. On
    /// Windows this moves the place where [`Write`] and [`Read`] go on, on Unix
    /// not: a file is used in one of the two ways.
    pub(crate) fn write_all_at(&self, bytes: &[u8], at: u64) -> io::Result<()> {
        self.named(write_all_at(&self.file, bytes, at))
    }

    /// Fills `bytes` from a place of the file, as [`Self::write_all_at`] writes.
    pub(crate) fn read_exact_at(&self, bytes: &mut [u8], at: u64) -> io::Result<()> {
        self.named(read_exact_at(&self.file, bytes, at))
    }

    /// One that every write fails to, as on a full disk.
    #[cfg(test)]
    pub(crate) fn unwritable(path: &Path) -> Self {
        fs::write(path, "").unwrap();
        Self {
            file: File::open(path).unwrap(),
            dir: "full".into(),
        }
    }
}

#[cfg(unix)]
fn write_all_at(file: &File, bytes: &[u8], at: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, bytes, at)
}

#[cfg(unix)]
fn read_exact_at(file: &File, bytes: &mut [u8], at: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, bytes, at)
}

#[cfg(windows)]
fn write_all_at(file: &File, mut bytes: &[u8], mut at: u64) -> io::Result<()> {
    while !bytes.is_empty() {
        match std::os::windows::fs::FileExt::seek_write(file, bytes, at) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => (bytes, at) = (&bytes[n..], at + n as u64),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(windows)]
fn read_exact_at(file: &File, mut bytes: &mut [u8], mut at: u64) -> io::Result<()> {
    while !bytes.is_empty() {
        match std::os::windows::fs::FileExt::seek_read(file, bytes, at) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => (bytes, at) = (&mut bytes[n..], at + n as u64),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

impl Write for ScratchFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.file.write(bytes);
        self.named(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        let flushed = self.file.flush();
        self.named(flushed)
    }
}

impl Read for ScratchFile {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let read = self.file.read(bytes);
        self.named(read)
    }
}

impl Seek for ScratchFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let place = self.file.seek(to);
        self.named(place)
    }
}

/// Creates a file beside `target` that no other has: `create_new` fails on a
/// name that is there, on every machine that shares the disk, and the `digits`,
/// new for each try, make that rare.
fn create_new(
    target: &Path,
    options: &OpenOptions,
    made: &mut Vec<PathBuf>,
    mut digits: impl FnMut() -> u64,
) -> io::Result<(File, PathBuf)> {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    // Room for the digits in the 255 bytes that a name may have.
    let name = &name[..name.floor_char_boundary(200)];
    let mut options = options.clone();
    options.read(true).write(true).create_new(true);
    let mut error = io::Error::from(ErrorKind::AlreadyExists);
    for _ in 0..TRIES {
        let path = target.with_file_name(format!("{name}.{:016x}.part", digits()));
        match open_in_dir(&path, &options, made) {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => error = e,
            Err(e) => return Err(e),
        }
    }
    Err(error)
}

/// Digits for a temporary name, from the random numbers of the system.
fn random() -> u64 {
    RandomState::new().hash_one(std::process::id())
}

/// How often what another run undid is done again: far more than it takes.
const TRIES: u32 = 100;

/// Opens a file, and creates its directory when that is missing: again when
/// another run, which had made it, removes it before the file is there.
fn open_in_dir(path: &Path, options: &OpenOptions, made: &mut Vec<PathBuf>) -> io::Result<File> {
    let mut opened = options.open(path);
    let mut wait = FIRST_WAIT;
    for _ in 0..TRIES {
        match &opened {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                make_dir(path.parent().unwrap_or(Path::new("")), made)?;
            }
            // Of a directory that is being removed.
            Err(e) if may_pass(e, wait) => {
                std::thread::sleep(wait);
                wait *= 2;
            }
            _ => break,
        }
        opened = options.open(path);
    }
    opened
}

/// Creates a directory and those above it that are missing, and lists those it
/// created. One that another thread or run creates meanwhile is there, and one
/// that it removes is created again.
fn make_dir(dir: &Path, made: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut error = io::Error::from(ErrorKind::NotFound);
    let mut wait = FIRST_WAIT;
    for _ in 0..TRIES {
        match fs::create_dir(dir) {
            Ok(()) => {
                made.push(dir.to_owned());
                return Ok(());
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let Some(above) = dir.parent() else {
                    return Err(e);
                };
                make_dir(above, made)?;
                error = e;
            }
            Err(_) if dir.is_dir() => return Ok(()),
            Err(e) if e.kind() == ErrorKind::AlreadyExists && !is_there(dir) => error = e,
            // Of one that is being removed.
            Err(e) if may_pass(&e, wait) => {
                std::thread::sleep(wait);
                wait *= 2;
                error = e;
            }
            Err(e) => return Err(e),
        }
    }
    Err(error)
}

/// The directory that a file is in.
fn dir_of(path: &Path) -> PathBuf {
    match path.parent() {
        Some(dir) if dir != Path::new("") => dir.to_owned(),
        _ => PathBuf::from("."),
    }
}

/// Whether something has this name, be it a link that leads nowhere.
fn is_there(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// Sends a file to the disk, where the disk has a way to do so.
fn synced(file: &File) -> io::Result<()> {
    let has_none = |error: &io::Error| {
        matches!(
            error.kind(),
            ErrorKind::Unsupported | ErrorKind::InvalidInput
        ) || (cfg!(target_os = "macos") && matches!(error.raw_os_error(), Some(25 | 45)))
    };
    let done = file.sync_all();
    // There the standard library asks for `F_FULLFSYNC` alone, which shares may
    // refuse while they have the weaker `fsync`.
    #[cfg(target_os = "macos")]
    let done = match done {
        Err(error) if has_none(&error) => crate::platform::fsync(file),
        done => done,
    };
    match done {
        Err(error) if has_none(&error) => Ok(()),
        done => done,
    }
}

/// The first wait for an error that may pass; each next one is twice as long.
const FIRST_WAIT: Duration = Duration::from_millis(10);

/// Whether to try again after this wait, the last below a second: on Windows,
/// where a file that is held for a moment and a directory that is being removed
/// refuse what is asked of them, and on macOS, where a file cannot be made in
/// such a directory for another reason (`EINVAL`) than in one that is gone.
fn may_pass(error: &io::Error, wait: Duration) -> bool {
    let passes = (cfg!(windows) && is_held(error))
        || (cfg!(target_os = "macos") && error.kind() == ErrorKind::InvalidInput);
    passes && wait < Duration::from_secs(1)
}

/// Whether Windows refuses a file since another program holds it for a moment,
/// as those against viruses do with every new file: access denied, a sharing
/// violation (32) or a lock (33), which have no kind of their own.
fn is_held(error: &io::Error) -> bool {
    error.kind() == ErrorKind::PermissionDenied || matches!(error.raw_os_error(), Some(32 | 33))
}

/// Opens a terminal, a pipe or a device to add to it. Standard output and error
/// may lead to a file, in which the process writes too: they are taken as they
/// are open, so that both write behind each other. Any other is opened anew, to
/// write at the end of what it leads to.
fn open_in_place(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        let open = match path.to_str() {
            Some("/dev/stdout" | "/dev/fd/1" | "/proc/self/fd/1") => {
                Some(io::stdout().as_fd().try_clone_to_owned()?)
            }
            Some("/dev/stderr" | "/dev/fd/2" | "/proc/self/fd/2") => {
                Some(io::stderr().as_fd().try_clone_to_owned()?)
            }
            _ => None,
        };
        if let Some(open) = open {
            return Ok(open.into());
        }
    }
    // On Windows it is never a file, and a pipe may refuse a client that asks
    // only to append.
    let file = OpenOptions::new()
        .write(true)
        .append(cfg!(unix))
        .open(path)?;
    #[cfg(target_os = "macos")]
    crate::platform::no_pipe_signal(&file);
    Ok(file)
}

/// Opens an output that is a pipe or a device ([`OutputPath::in_place`]), to be held
/// while others open and write it. A pipe with a name waits for its reader here.
///
/// # Errors
///
/// What the system refuses.
pub fn held_open(output: &OutputPath) -> Result<File, OutputError> {
    open_in_place(output.target()).map_err(|error| OutputError::File {
        doing: "write",
        name: output.shown(),
        error,
    })
}

/// Creates a text that lines are added to and read again, which must not be there, and the
/// directories that are missing.
pub(crate) fn create_text(output: &OutputPath) -> Result<File, OutputError> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    open_in_dir(output.target(), &options, &mut Vec::new()).map_err(|error| OutputError::File {
        doing: "create",
        name: output.shown(),
        error,
    })
}

/// Writes a whole text, such as the report or the result of a run, that is there
/// complete or not at all; a terminal, a pipe or a device is written to.
///
/// # Errors
///
/// What the system refuses.
pub fn write_text(output: &OutputPath, text: &str) -> Result<(), OutputError> {
    let failed = |error| OutputError::File {
        doing: "write",
        name: output.shown(),
        error,
    };
    if output.in_place() {
        let mut file = open_in_place(output.target()).map_err(failed)?;
        return file.write_all(text.as_bytes()).map_err(failed);
    }
    let files = OutputFiles::new(false, None)?;
    let mut file = files.create(output)?;
    file.write_all(text.as_bytes()).map_err(failed)?;
    file.commit()
}

/// A text that is read while the run goes on, and so is written under its own
/// name: the log, the timings and the progress. The first error is given, and
/// nothing is written after it: a run does not end for its log.
#[derive(Debug)]
pub(crate) struct LineFile {
    output: OutputPath,
    file: Mutex<Option<File>>,
}

impl LineFile {
    /// Creates the file, or empties it, and the directories that are missing.
    pub fn create(output: &OutputPath) -> Result<Self, OutputError> {
        let failed = |error| OutputError::File {
            doing: "create",
            name: output.shown(),
            error,
        };
        let file = if output.in_place() {
            open_in_place(output.target())
        } else {
            let mut options = OpenOptions::new();
            options.write(true).create(true).truncate(true);
            open_in_dir(output.target(), &options, &mut Vec::new())
        };
        let file = file.map_err(failed)?;
        Ok(Self {
            output: output.clone(),
            file: Mutex::new(Some(file)),
        })
    }

    /// Adds a text in one write, so that it is there if the process is killed.
    pub fn add(&self, text: &str) -> Result<(), OutputError> {
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(open) = file.as_mut() else {
            return Ok(());
        };
        open.write_all(text.as_bytes()).map_err(|error| {
            *file = None;
            OutputError::File {
                doing: "write",
                name: printable(self.output.name()).into_owned(),
                error,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A temporary name that another run has is not taken.
    /// D404: a file system that cannot send a directory to the disk is no error.
    #[test]
    #[cfg(target_os = "linux")]
    #[cfg_attr(miri, ignore = "it needs the file system")]
    fn a_directory_without_a_disk_is_no_error() {
        let dir = File::open("/proc/self").unwrap();
        assert!(dir.sync_all().is_err());
        assert!(synced(&dir).is_ok());
    }

    #[test]
    fn a_file_of_another_run_is_not_opened() {
        let dir = std::env::temp_dir().join(format!("lasrust-part-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let other = dir.join("a.las.0000000000000001.part");
        fs::write(&other, "of another").unwrap();
        let mut digits = [1, 1, 2].into_iter();
        let created = create_new(
            &dir.join("a.las"),
            &OpenOptions::new(),
            &mut Vec::new(),
            || digits.next().unwrap(),
        );
        let (mut file, path) = created.unwrap();
        file.write_all(b"mine").unwrap();
        assert_eq!(path, dir.join("a.las.0000000000000002.part"));
        assert_eq!(fs::read_to_string(&other).unwrap(), "of another");
        drop(file);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_that_windows_holds_for_a_moment_is_known() {
        for (code, held) in [(32, true), (33, true), (112, false)] {
            assert_eq!(is_held(&io::Error::from_raw_os_error(code)), held);
        }
        assert!(is_held(&ErrorKind::PermissionDenied.into()));
    }

    /// The last look is after the mode is set and while no other file gets its name, and a
    /// file that may not get its own is gone.
    #[cfg(unix)]
    #[test]
    fn the_last_look_is_directly_before_the_name() {
        use std::os::unix::fs::PermissionsExt;

        use crate::output::{Claims, OutputName};
        let dir = std::env::temp_dir().join(format!("lasrust-look-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let target = dir.join("a.las");
        fs::write(&target, "before").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o604)).unwrap();
        let mut claims = Claims::new([]).unwrap();
        let name = OutputName::new("w", target.to_str().unwrap()).unwrap();
        let output = claims.claim(&name, None).unwrap();
        let files = OutputFiles::new(false, None).unwrap();
        for may in [false, true] {
            let mut file = files.create(&output).unwrap();
            file.write_all(b"after").unwrap();
            let (run, path) = (Arc::clone(&file.run), file.path.clone());
            let done = file.commit_if(|| {
                assert!(run.state.try_lock().is_err());
                let mode = fs::metadata(&path).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o604);
                may
            });
            assert_eq!(done.unwrap(), may);
            let left = if may { "after" } else { "before" };
            assert_eq!(fs::read_to_string(&target).unwrap(), left);
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// A full disk, as `/dev/full` plays one.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_full_disk_is_an_error_and_leaves_what_was_there() {
        use crate::output::{Claims, OutputName};
        let dir = std::env::temp_dir().join(format!("lasrust-full-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let target = dir.join("a.las");
        fs::write(&target, "before").unwrap();
        let mut claims = Claims::new([]).unwrap();
        let name = OutputName::new("w", target.to_str().unwrap()).unwrap();
        let output = claims.claim(&name, None).unwrap();

        let files = OutputFiles::new(false, None).unwrap();
        let mut file = files.create(&output).unwrap();
        file.file = Some(Arc::new(Open {
            file: OpenOptions::new().write(true).open("/dev/full").unwrap(),
            is_synced: AtomicBool::new(false),
        }));
        let error = file.write_all(b"after").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::StorageFull);
        drop(file);

        let files = OutputFiles::new(false, Some("tmp".into())).unwrap();
        let home: Arc<Path> = dir.as_path().into();
        let files = files.starting_in(&home);
        let made = files.scratch(&output).unwrap();
        assert_eq!(made.dir, "tmp");
        assert!(dir.join("tmp").is_dir());
        // Nothing was written, and so the directory goes too.
        drop(files);

        let mut scratch = ScratchFile {
            file: OpenOptions::new().write(true).open("/dev/full").unwrap(),
            dir: "tmp".into(),
        };
        let error = scratch.write_all(b"after").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::StorageFull);
        assert!(
            error.to_string().contains("scratch file in 'tmp'"),
            "{error}"
        );

        assert_eq!(fs::read_to_string(&target).unwrap(), "before");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
