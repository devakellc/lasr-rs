//! Files written under a temporary name and renamed when they are complete
//! (EN-36, EN-37, EN-39).

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{OutputError, OutputPath};
use crate::printable;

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
#[derive(Debug)]
pub struct OutputFiles(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    keep: bool,
    scratch: Option<PathBuf>,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    ended: bool,
    next: u64,
    /// The files under their temporary names.
    open: BTreeMap<u64, PathBuf>,
    /// The directories made for the outputs, each after the one it is in.
    made: Vec<PathBuf>,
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
    /// put each beside its output.
    pub fn new(keep: bool, scratch: Option<PathBuf>) -> Self {
        Self(Arc::new(Shared {
            keep,
            scratch,
            state: Mutex::default(),
        }))
    }

    /// Creates an output under a temporary name beside its final one, with the
    /// directories that are missing.
    ///
    /// # Errors
    ///
    /// What the system refuses; a run that has ended.
    pub fn create(&self, output: &OutputPath) -> Result<OutputFile, OutputError> {
        // Held while the file is created: `end` removes it or prevents it.
        let mut state = self.0.lock();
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
        let (file, path) = create_new(output.target(), false, &mut state.made).map_err(failed)?;
        let id = state.next;
        state.next += 1;
        state.open.insert(id, path.clone());
        drop(state);
        Ok(OutputFile {
            run: Arc::clone(&self.0),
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
        let mut state = self.0.lock();
        if state.ended {
            return Err(OutputError::Ended {
                name: output.shown(),
            });
        }
        let beside = match (&self.0.scratch, output.target().file_name()) {
            (Some(dir), Some(name)) => dir.join(name),
            _ => output.target().to_owned(),
        };
        let dir = beside.parent().unwrap_or(Path::new(""));
        let dir = printable(&dir.to_string_lossy()).into_owned();
        let created = create_new(&beside, true, &mut state.made);
        match created {
            Ok((file, _)) => Ok(ScratchFile { file, dir }),
            Err(error) => Err(OutputError::File {
                doing: "create a scratch file in",
                name: dir,
                error,
            }),
        }
    }

    /// Ends the run, well or not: every file that is not committed is removed,
    /// or kept when the user asked for it, and every directory that was made for
    /// one and holds nothing. Called again, it tries again what failed.
    pub fn end(&self) -> Leftovers {
        let mut state = self.0.lock();
        state.ended = true;
        let mut left = Leftovers::default();
        if self.0.keep {
            left.kept = state.open.values().cloned().collect();
        } else {
            state.open.retain(|_, part| match remove(part) {
                Ok(()) => false,
                Err(error) => {
                    left.not_removed.push(OutputError::File {
                        doing: "remove the temporary file",
                        name: printable(&part.to_string_lossy()).into_owned(),
                        error,
                    });
                    true
                }
            });
        }
        // The system removes none that holds something.
        while let Some(dir) = state.made.pop() {
            let _ = fs::remove_dir(dir);
        }
        left
    }
}

impl Drop for OutputFiles {
    fn drop(&mut self) {
        self.end();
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
/// Dropped, it is removed: only [`commit`](Self::commit) gives it its name.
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
    file: Option<File>,
}

impl OutputFile {
    /// Which output it is.
    pub fn output(&self) -> &OutputPath {
        &self.output
    }

    /// Ends the file: what was written goes to the disk, and the file takes its
    /// name, in the place of a file that has it already, whose permissions it
    /// takes. Waits for the disk: not for a thread of the pool (EN-19).
    ///
    /// # Errors
    ///
    /// What the system refuses, such as bytes that do not reach a full disk;
    /// a run that has ended. The file that was there is then still there.
    pub fn commit(mut self) -> Result<(), OutputError> {
        let name = printable(self.output.name()).into_owned();
        let failed = |doing, error| OutputError::File {
            doing,
            name: name.clone(),
            error,
        };
        if let Some(file) = self.file.take() {
            // A network disk says only here that it is full, and without it a
            // power cut could leave an empty file under the name (OQ-167).
            synced(&file).map_err(|e| failed("write", e))?;
        }
        #[cfg(unix)]
        if let Ok(replaced) = fs::metadata(self.output.target()) {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::Permissions::from_mode(replaced.permissions().mode() & 0o777);
            // A share may have none: the file is whole all the same.
            let _ = fs::set_permissions(&self.path, mode);
        }
        let mut wait = std::time::Duration::from_millis(10);
        loop {
            // Held while the file is renamed, so that nothing appears after
            // the end of the run; not while waiting.
            let mut state = self.run.lock();
            if state.ended {
                return Err(OutputError::Ended { name });
            }
            match fs::rename(&self.path, self.output.target()) {
                Ok(()) => {
                    state.open.remove(&self.id);
                    return Ok(());
                }
                // A program that looks at every new file, as those against
                // viruses, holds it for a moment.
                Err(error)
                    if cfg!(windows)
                        && error.kind() == ErrorKind::PermissionDenied
                        && wait.as_millis() < 1000 =>
                {
                    drop(state);
                    std::thread::sleep(wait);
                    wait *= 2;
                }
                Err(error) => return Err(failed("give its name to", error)),
            }
        }
    }

    fn file(&mut self) -> io::Result<&mut File> {
        (self.file.as_mut()).ok_or_else(|| io::Error::other("the file is closed"))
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

impl Write for OutputFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.file()?.write(bytes)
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
/// name that is there, on every machine that shares the disk, and the digits
/// make that rare.
///
/// One that is `gone_when_closed` loses its name at once, or, on Windows, when
/// it is closed.
fn create_new(
    target: &Path,
    gone_when_closed: bool,
    made: &mut Vec<PathBuf>,
) -> io::Result<(File, PathBuf)> {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    // Room for the digits in the 255 bytes that a name may have.
    let name = &name[..name.floor_char_boundary(200)];
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(windows)]
    if gone_when_closed {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_DELETE_ON_CLOSE.
        options.custom_flags(0x0400_0000);
    }
    let mut error = io::Error::from(ErrorKind::AlreadyExists);
    for _ in 0..100 {
        // Keys of the system's random numbers, new for each.
        let digits = RandomState::new().hash_one(std::process::id());
        let path = target.with_file_name(format!("{name}.{digits:016x}.part"));
        match options.open(&path) {
            Ok(file) => {
                #[cfg(not(windows))]
                if gone_when_closed {
                    fs::remove_file(&path)?;
                }
                return Ok((file, path));
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => error = e,
            // Also when another run removed the directory it had made.
            Err(e) if e.kind() == ErrorKind::NotFound => {
                error = e;
                make_dir(target.parent().unwrap_or(Path::new("")), made)?;
            }
            Err(e) => return Err(e),
        }
    }
    Err(error)
}

/// Creates a directory and those above it that are missing, and lists those it
/// created.
fn make_dir(dir: &Path, made: &mut Vec<PathBuf>) -> io::Result<()> {
    match fs::create_dir(dir) {
        Ok(()) => {
            made.push(dir.to_owned());
            Ok(())
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let above = dir.parent().ok_or(e)?;
            make_dir(above, made)?;
            fs::create_dir(dir)?;
            made.push(dir.to_owned());
            Ok(())
        }
        // Another thread or run was faster.
        Err(_) if dir.is_dir() => Ok(()),
        Err(e) => Err(e),
    }
}

/// Sends a file to the disk, where the disk has a way to do so.
fn synced(file: &File) -> io::Result<()> {
    match file.sync_all() {
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::Unsupported | ErrorKind::InvalidInput
            ) || (cfg!(target_os = "macos")
                && matches!(error.raw_os_error(), Some(25 | 45))) =>
        {
            Ok(())
        }
        done => done,
    }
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
        let mut file = OpenOptions::new()
            .write(true)
            .open(output.target())
            .map_err(failed)?;
        return file.write_all(text.as_bytes()).map_err(failed);
    }
    let files = OutputFiles::new(false, None);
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
        let mut options = OpenOptions::new();
        options.write(true);
        if !output.in_place() {
            let dir = output.target().parent().unwrap_or(Path::new(""));
            make_dir_all(dir).map_err(failed)?;
            options.create(true).truncate(true);
        }
        let file = options.open(output.target()).map_err(failed)?;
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

fn make_dir_all(dir: &Path) -> io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    make_dir(dir, &mut Vec::new())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// A full disk, as `/dev/full` plays one.
    #[test]
    fn a_full_disk_is_an_error_and_leaves_what_was_there() {
        use crate::output::{Claims, OutputName};
        let dir = std::env::temp_dir().join(format!("lasr-full-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let target = dir.join("a.las");
        fs::write(&target, "before").unwrap();
        let mut claims = Claims::new([]).unwrap();
        let name = OutputName::new("w", target.to_str().unwrap()).unwrap();
        let output = claims.claim(&name, None).unwrap();

        let files = OutputFiles::new(false, None);
        let mut file = files.create(&output).unwrap();
        file.file = Some(OpenOptions::new().write(true).open("/dev/full").unwrap());
        let error = file.write_all(b"after").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::StorageFull);
        drop(file);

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
