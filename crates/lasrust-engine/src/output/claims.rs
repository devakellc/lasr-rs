//! Which files a run writes, known before it reads (EN-35).

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use lasrust_io::Location;

use super::name::System;
use super::{ChunkTags, OutputError, OutputName, shown};
use crate::platform::{FileId, file_id};
use crate::printable;

/// A file that a run writes, given by [`Claims`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputPath {
    name: String,
    place: PathBuf,
    target: PathBuf,
    in_place: bool,
}

impl OutputPath {
    /// The path that the name stands for, with its links: absolute, once it is known
    /// where the relative names of a run start.
    pub(crate) fn place(&self) -> &Path {
        &self.place
    }

    /// The name as the pipeline gives it, expanded: what the result of the run
    /// lists (EN-9).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Where the file is: an absolute path without `..` nor links. An output
    /// whose name is a link is written where the link leads.
    pub fn target(&self) -> &Path {
        &self.target
    }

    /// Whether it is no regular file but a terminal, a pipe or a device, which
    /// is written to and never replaced. Only a text can be one.
    pub fn in_place(&self) -> bool {
        self.in_place
    }

    /// The name for a message about a file that may not be there.
    pub(crate) fn shown(&self) -> String {
        shown(Path::new(&self.name))
    }
}

/// An output that is asked for, for the errors about it.
#[derive(Clone, Copy)]
struct Asked<'a> {
    owner: &'a str,
    path: &'a Path,
}

impl Asked<'_> {
    fn refused(self, reason: String) -> OutputError {
        OutputError::Name {
            owner: self.owner.to_owned(),
            name: shown(self.path),
            reason,
        }
    }

    fn collides(self, holder: String) -> OutputError {
        OutputError::Collision {
            owner: self.owner.to_owned(),
            name: shown(self.path),
            holder,
        }
    }
}

/// What has a file.
#[derive(Clone, Copy, Debug)]
enum Holder {
    Input,
    Output {
        /// Its place in [`Claims::owners`].
        owner: usize,
        chunk: Option<usize>,
    },
}

/// A directory that holds outputs.
#[derive(Debug)]
struct Folder {
    path: PathBuf,
    /// Whether it lies in the tiles or the hierarchy of an input.
    of_input: bool,
}

/// The files that a run reads and those that it will write (EN-35). Two of them
/// are one file when their paths without links are the same, or when both are
/// there and the disk says so (`platform::file_id`): two hard links, two mounts of one
/// directory, two names on a disk that ignores the case of letters.
///
/// Of files that are not there yet only the paths are compared. On macOS and
/// Windows two names that differ only in the case of their letters are taken for
/// one file, whatever the disk does. What is not found: elsewhere, two new
/// outputs whose names differ in case, on a disk that takes them for one, such
/// as a USB stick or a share; two new outputs in one directory that is mounted
/// twice; a disk that gives its files no identity; and a share that is mounted
/// twice under different device numbers.
#[derive(Debug)]
pub struct Claims {
    system: System,
    owners: Vec<String>,
    /// Every file, by its path with the case folded where the system folds it.
    files: HashMap<PathBuf, Holder>,
    /// The files among them that are there.
    ids: HashMap<FileId, Holder>,
    /// Every directory above an output, and the first output below it.
    above: HashMap<PathBuf, Holder>,
    /// The directories of the tiles and of the hierarchy of the EPT datasets of
    /// the input, by their paths with the case folded.
    datasets: HashMap<PathBuf, PathBuf>,
    dataset_ids: HashSet<FileId>,
    /// The files in them, read when the first output that is there asks.
    tiles: Option<HashSet<FileId>>,
    /// The directories of the outputs, by the name they were given with.
    folders: HashMap<PathBuf, Folder>,
    /// Where relative names start, `None` for the current directory.
    directory: Option<Arc<Path>>,
    /// The directories of [`named`](Self::named), without links.
    named_dirs: HashMap<PathBuf, PathBuf>,
}

impl Claims {
    /// The inputs of the run: those that the user gave and the sources of the
    /// catalog, so that a VPC and the files it lists are all there. Remote ones
    /// are passed over: no output is remote.
    ///
    /// # Errors
    ///
    /// The path of an input that cannot be looked at.
    pub fn new<'a>(inputs: impl IntoIterator<Item = &'a Location>) -> Result<Self, OutputError> {
        Self::on(System::HERE, inputs)
    }

    fn on<'a>(
        system: System,
        inputs: impl IntoIterator<Item = &'a Location>,
    ) -> Result<Self, OutputError> {
        let mut claims = Self {
            system,
            owners: Vec::new(),
            files: HashMap::new(),
            ids: HashMap::new(),
            above: HashMap::new(),
            datasets: HashMap::new(),
            dataset_ids: HashSet::new(),
            tiles: None,
            folders: HashMap::new(),
            directory: None,
            named_dirs: HashMap::new(),
        };
        for input in inputs {
            let Location::Local(path) = input else {
                continue;
            };
            let resolved = |place: &Path| {
                resolve(place).map_err(|error| OutputError::File {
                    doing: "look at the input",
                    name: shown(path.given()),
                    error,
                })
            };
            let place = path.on_disk();
            let target = resolved(&place)?;
            // An EPT dataset is a directory, named by one of its files. Its
            // tiles are read beside the name that was given; those beside the
            // file that a link leads to are its tiles as well.
            for info in [&*place, &target] {
                if info.file_name() != Some(OsStr::new("ept.json")) {
                    continue;
                }
                for part in ["ept-data", "ept-hierarchy"] {
                    let part = resolved(&info.with_file_name(part))?;
                    claims.dataset_ids.extend(file_id(&part));
                    claims.datasets.insert(claims.key(&part), part);
                }
            }
            if let Some(id) = file_id(&target) {
                claims.ids.insert(id, Holder::Input);
            }
            claims.files.insert(claims.key(&target), Holder::Input);
        }
        Ok(claims)
    }

    /// The relative names of outputs start in this directory, not in the current one.
    #[must_use]
    pub(crate) fn starting_in(self, directory: Option<Arc<Path>>) -> Self {
        Self { directory, ..self }
    }

    fn place(&self, path: &Path) -> PathBuf {
        match &self.directory {
            Some(directory) => directory.join(path),
            None => path.to_owned(),
        }
    }

    /// Claims the file of an output: that of a chunk when the name has a tag
    /// ([`OutputName::is_per_chunk`]), the merged one otherwise. Nothing is
    /// created.
    ///
    /// # Errors
    ///
    /// A chunk whose name cannot be part of a file name; a file that is an
    /// input, another output, or above another output; one that is there and is
    /// no regular file, or that the user may not write to.
    pub fn claim(
        &mut self,
        name: &OutputName,
        chunk: Option<&ChunkTags<'_>>,
    ) -> Result<OutputPath, OutputError> {
        let expanded = name.expand(chunk, self.system)?;
        let chunk = chunk.filter(|_| name.is_per_chunk()).map(|c| c.index);
        self.add(name.owner(), Path::new(&expanded), chunk)
    }

    /// Claims the file of a text that `owner`, an option such as `log_file`,
    /// names: the log, the progress, the timings, the report, the result. It
    /// may be a terminal, a pipe or a device, which several of them may share.
    ///
    /// # Errors
    ///
    /// Those of [`claim`](Self::claim) and of [`OutputName::new`].
    pub fn claim_text(&mut self, owner: &str, path: &Path) -> Result<OutputPath, OutputError> {
        if is_device(path, self.system) {
            self.check_open(Asked { owner, path })?;
            return Ok(OutputPath {
                name: path.to_string_lossy().into_owned(),
                place: path.to_owned(),
                target: path.to_owned(),
                in_place: true,
            });
        }
        OutputName::check_text(owner, path, self.system)?;
        self.add(owner, path, None)
    }

    /// Claims a file that goes with an output, whose name is that of the output with
    /// `end` after it.
    ///
    /// # Errors
    ///
    /// Those of [`claim`](Self::claim).
    pub fn claim_beside(
        &mut self,
        owner: &str,
        output: &OutputPath,
        end: &str,
    ) -> Result<OutputPath, OutputError> {
        self.add(owner, Path::new(&format!("{}{end}", output.name)), None)
    }

    /// Claims the file at `path`, which goes with an input of the run.
    ///
    /// # Errors
    ///
    /// Those of [`claim`](Self::claim).
    pub(crate) fn claim_file(
        &mut self,
        owner: &str,
        path: &Path,
    ) -> Result<OutputPath, OutputError> {
        self.add(owner, path, None)
    }

    /// Claims an input of the run, which `owner` replaces before anything is read.
    ///
    /// # Errors
    ///
    /// Those of [`claim`](Self::claim), but for being an input.
    pub(crate) fn claim_input(
        &mut self,
        owner: &str,
        path: &Path,
    ) -> Result<OutputPath, OutputError> {
        let target = resolve(&self.place(path)).map_err(|error| OutputError::File {
            doing: "look at the input",
            name: shown(path),
            error,
        })?;
        let key = self.key(&target);
        if matches!(self.files.get(&key), Some(Holder::Input)) {
            self.files.remove(&key);
            if let Some(id) = file_id(&target)
                && matches!(self.ids.get(&id), Some(Holder::Input))
            {
                self.ids.remove(&id);
            }
        }
        self.add(owner, path, None)
    }

    /// Whether a file is one that the run reads or writes, be it under another name.
    /// One that cannot be looked at counts as one.
    pub fn holds(&mut self, path: &Path) -> bool {
        let Ok(target) = resolve(&self.place(path)) else {
            return true;
        };
        if self.files.contains_key(&self.key(&target)) {
            return true;
        }
        let Some(id) = file_id(&target) else {
            return false;
        };
        let asked = Asked { owner: "", path };
        self.check_id(asked, id, Holder::Input).is_err()
    }

    /// What tells the file at `path` from another by its name alone, be it there or not:
    /// its directory without links, and the case folded where the system folds it. A link
    /// that the file itself is counts as a file.
    pub(crate) fn named(&mut self, path: &Path) -> Option<PathBuf> {
        let (dir, name) = (path.parent()?, path.file_name()?);
        if !self.named_dirs.contains_key(dir) {
            let resolved = resolve(&self.place(dir)).ok()?;
            self.named_dirs.insert(dir.to_owned(), resolved);
        }
        Some(self.key(&self.named_dirs[dir].join(name)))
    }

    fn add(
        &mut self,
        owner: &str,
        path: &Path,
        chunk: Option<usize>,
    ) -> Result<OutputPath, OutputError> {
        let asked = Asked { owner, path };
        let refused = |reason: String| asked.refused(reason);
        let Some(file_name) = path.file_name() else {
            return Err(refused("it is the name of a directory".into()));
        };
        let number = match self.owners.last() {
            Some(last) if last == owner => self.owners.len() - 1,
            _ => {
                self.owners.push(owner.to_owned());
                self.owners.len() - 1
            }
        };
        let holder = Holder::Output {
            owner: number,
            chunk,
        };
        let given = path.parent().unwrap_or(Path::new(""));
        let mut target = self.folder(asked, given, holder)?.join(file_name);
        // The parent has no link left: only the file itself can be one, and
        // leads to another directory.
        if target.symlink_metadata().is_ok() {
            target = resolve(&target).map_err(|e| refused(e.to_string()))?;
            self.folder(asked, target.parent().unwrap_or(Path::new("")), holder)?;
        }
        match target.metadata() {
            Ok(found) if found.is_dir() => return Err(refused("it is a directory".into())),
            Ok(found) if !found.is_file() => {
                return Err(refused("it is there and is no regular file".into()));
            }
            Ok(_) => {
                // As lasR would open it: a rename would replace a file that the
                // user protected.
                let opened = std::fs::OpenOptions::new().write(true).open(&target);
                opened.map_err(|e| refused(format!("it is there and cannot be replaced: {e}")))?;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(refused(error.to_string())),
        }
        let key = self.key(&target);
        if let Some(&held) = self.files.get(&key) {
            return Err(asked.collides(self.describe(held, holder)));
        }
        if let Some(&held) = self.above.get(&key) {
            let what = self.describe(held, holder);
            return Err(asked.collides(format!("the directory of {what}")));
        }
        if let Some(id) = file_id(&target) {
            self.check_id(asked, id, holder)?;
            self.ids.insert(id, holder);
        }
        self.files.insert(key, holder);
        Ok(OutputPath {
            name: path.to_string_lossy().into_owned(),
            place: self.place(path),
            target,
            in_place: false,
        })
    }

    /// Checks what a text is added to: that an open file of a process is there,
    /// before the run and not when its report is written; and, where the shell
    /// sends it to a file, that this is no other of the run.
    fn check_open(&mut self, asked: Asked<'_>) -> Result<(), OutputError> {
        // To look at a pipe of Windows is to connect to it.
        if self.system.windows {
            return Ok(());
        }
        let found = match asked.path.metadata() {
            Ok(found) => found,
            // Those are always open, also where there is no `/proc`.
            Err(_) if matches!(asked.path.to_str(), Some("/dev/stdout" | "/dev/stderr")) => {
                return Ok(());
            }
            Err(error) => return Err(asked.refused(format!("it is no open file: {error}"))),
        };
        if found.is_dir() {
            return Err(asked.refused("it is a directory".into()));
        }
        match file_id(asked.path) {
            Some(id) if found.is_file() => self.check_id(asked, id, Holder::Input),
            _ => Ok(()),
        }
    }

    /// Checks that a file that is there is no other of the run under another
    /// name.
    fn check_id(
        &mut self,
        asked: Asked<'_>,
        id: FileId,
        holder: Holder,
    ) -> Result<(), OutputError> {
        if let Some(&held) = self.ids.get(&id) {
            let what = self.describe(held, holder);
            return Err(asked.collides(format!("{what}, under another name")));
        }
        if self.tiles.is_none() {
            self.tiles = Some(files_in(self.datasets.values())?);
        }
        if self.tiles.as_ref().is_some_and(|tiles| tiles.contains(&id)) {
            let what = "a file of an EPT dataset that the run reads, under another name";
            return Err(asked.collides(what.into()));
        }
        Ok(())
    }

    /// The directory of an output, without links, once it is known that the
    /// output may be in it.
    fn folder(
        &mut self,
        asked: Asked<'_>,
        given: &Path,
        holder: Holder,
    ) -> Result<PathBuf, OutputError> {
        if !self.folders.contains_key(given) {
            let resolved = resolve(&self.place(given)).map_err(|e| asked.refused(e.to_string()))?;
            if resolved.metadata().is_ok_and(|m| !m.is_dir()) {
                return Err(asked.refused("its directory is a file".into()));
            }
            let mut of_input = false;
            for folder in resolved.ancestors() {
                let key = self.key(folder);
                if let Some(held @ Holder::Output { .. }) = self.files.get(&key) {
                    let what = self.describe(*held, holder);
                    return Err(asked.collides(format!("in a directory of the name of {what}")));
                }
                of_input |= self.datasets.contains_key(&key)
                    || (!self.dataset_ids.is_empty()
                        && file_id(folder).is_some_and(|id| self.dataset_ids.contains(&id)));
                self.above.entry(key).or_insert(holder);
            }
            let folder = Folder {
                path: resolved,
                of_input,
            };
            self.folders.insert(given.to_owned(), folder);
        }
        let folder = &self.folders[given];
        if folder.of_input {
            let of = "among the files of an EPT dataset that the run reads";
            return Err(asked.collides(of.into()));
        }
        Ok(folder.path.clone())
    }

    /// What has a file, for the message about another output.
    fn describe(&self, held: Holder, other: Holder) -> String {
        let Holder::Output { owner, chunk } = held else {
            return "an input of the run".into();
        };
        let owner_name = printable(&self.owners[owner]);
        match (chunk, other) {
            (
                Some(chunk),
                Holder::Output {
                    owner: by,
                    chunk: Some(to),
                },
            ) if by == owner => format!(
                "the file of chunk {chunk} too, and is asked for by chunk {to}: chunks of one name \
                 or one position need another tag"
            ),
            (Some(chunk), _) => format!("the file of chunk {chunk} of {owner_name}"),
            (None, _) => format!("the output of {owner_name}"),
        }
    }

    /// What tells a file from another.
    fn key(&self, path: &Path) -> PathBuf {
        if !self.system.folds_case {
            return path.to_owned();
        }
        folded(&path.to_string_lossy()).into()
    }
}

/// What the disk calls the files in some directories, links followed: a tile may
/// be a link, and have other names. One look for each file: 100,000 take
/// 0.22 s in a release build on a local disk (ext4) whose directory is in the
/// memory of the system; a network disk takes longer.
fn files_in<'a>(dirs: impl Iterator<Item = &'a PathBuf>) -> Result<HashSet<FileId>, OutputError> {
    let mut files = HashSet::new();
    for dir in dirs {
        let failed = |error| OutputError::File {
            doing: "look at the files of the input in",
            name: shown(dir),
            error,
        };
        let entries = match dir.read_dir() {
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            entries => entries.map_err(failed)?,
        };
        for entry in entries {
            files.extend(file_id(&entry.map_err(failed)?.path()));
        }
    }
    Ok(files)
}

/// The text without the case of its letters. Windows compares capitals, one
/// character for one: `ς` and `σ` are one letter, `ß` and `SS` two names.
fn folded(text: &str) -> String {
    fn one(c: char, mut changed: impl Iterator<Item = char>) -> char {
        match (changed.next(), changed.next()) {
            (Some(only), None) => only,
            _ => c,
        }
    }
    let upper = text.chars().map(|c| one(c, c.to_uppercase()));
    upper.map(|c| one(c, c.to_lowercase())).collect()
}

/// Whether a text goes to what is no file: a terminal, a pipe, a device. The
/// open files of a process count, by their numbers, since those lead to a pipe
/// as to a file, and never may be renamed over.
fn is_device(path: &Path, system: System) -> bool {
    if system.windows {
        return path.to_str().is_some_and(is_device_of_windows);
    }
    is_open_file(path) || path.metadata().is_ok_and(|m| !m.is_file() && !m.is_dir())
}

/// The names of an open file: `/dev/stdout`, `/dev/fd/3`, `/proc/self/fd/3`. No
/// other name of `/proc` is one: `/proc/self/cwd/a.las` is a file like any.
fn is_open_file(path: &Path) -> bool {
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let parts: Option<Vec<&str>> = path.to_str().map(|p| p.split('/').collect());
    match parts.as_deref() {
        Some(["", "dev", "stdout" | "stderr"]) => true,
        Some(["", "dev", "fd", number]) => is_number(number),
        Some(["", "proc", process, "fd", number]) => {
            (matches!(*process, "self" | "thread-self") || is_number(process)) && is_number(number)
        }
        _ => false,
    }
}

/// `NUL` and the pipes of Windows. `\\.\` alone says nothing: `\\.\C:\a.las` is a
/// file.
fn is_device_of_windows(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let pipe = name.strip_prefix(r"\\.\pipe\");
    matches!(name.as_str(), "nul" | r"\\.\nul")
        || pipe.is_some_and(|p| !matches!(p, "" | "." | "..") && !p.contains(['\\', '/']))
}

/// The path without links, `.` and `..`, also when its last parts are not there
/// yet: those are kept as they are, and a `..` among them takes back the one
/// before it, as when they will have been created.
fn resolve(path: &Path) -> io::Result<PathBuf> {
    let empty = path.as_os_str().is_empty();
    let path = std::path::absolute(if empty { Path::new(".") } else { path })?;
    // As many links as Linux follows: one that leads to itself through a
    // directory that is not there is refused by no system call.
    resolve_absolute(&path, &mut 40)
}

fn resolve_absolute(path: &Path, steps: &mut u32) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        found => return found,
    }
    if *steps == 0 {
        return Err(io::Error::other("it leads through too many links"));
    }
    let not_found = || io::Error::from(ErrorKind::NotFound);
    let parent = path.parent().ok_or_else(not_found)?;
    // A link to what is not there: the file is created where it leads.
    if path.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
        *steps -= 1;
        return resolve_absolute(&parent.join(path.read_link()?), steps);
    }
    let mut found = resolve_absolute(parent, steps)?;
    if found.metadata().is_ok_and(|m| !m.is_dir()) {
        return Err(ErrorKind::NotADirectory.into());
    }
    match path.components().next_back() {
        Some(Component::Normal(name)) => found.push(name),
        Some(Component::ParentDir) => {
            found.pop();
        }
        _ => return Err(not_found()),
    }
    if found == path {
        return Ok(found);
    }
    // Without its links and its `..` the path can be that of a file.
    *steps -= 1;
    resolve_absolute(&found, steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_is_folded_one_character_for_one() {
        assert_eq!(folded("/A/É/Σς.LAS"), folded("/a/é/σσ.las"));
        assert_ne!(folded("STRASSE"), folded("straße"));
        assert_ne!(folded("a"), folded("b"));
        // Characters whose other case is several.
        assert_eq!(folded("ŉİ"), folded("ŉİ"));
    }

    #[test]
    fn only_what_is_no_file_is_a_device() {
        for (name, device) in [
            ("/dev/stdout", true),
            ("/dev/fd/12", true),
            ("/proc/self/fd/3", true),
            ("/proc/12/fd/3", true),
            ("/proc/self/cwd/in.las", false),
            ("/proc/self/root/in.las", false),
            ("/dev/fd/../in.las", false),
            ("/dev/fd/3/in.las", false),
            ("/dev/stdout/..", false),
            ("/proc/self/fd/", false),
        ] {
            assert_eq!(is_open_file(Path::new(name)), device, "{name}");
        }
        for (name, device) in [
            ("nul", true),
            (r"\\.\NUL", true),
            (r"\\.\pipe\log", true),
            (r"\\.\C:\in.las", false),
            (r"\\.\pipe\..\C:\in.las", false),
            (r"\\.\pipe\..", false),
            ("NUL.txt", false),
        ] {
            assert_eq!(is_device_of_windows(name), device, "{name}");
        }
    }

    /// The names of texts have the rules of Windows there too.
    #[test]
    fn a_text_has_a_name_that_windows_has() {
        let windows = System {
            folds_case: true,
            windows: true,
        };
        let mut claims = Claims::on(windows, []).unwrap();
        for name in ["log.txt:x", "a.", "NUL.txt", r"\\.\C:\in.las", "d/con/a"] {
            assert!(
                claims.claim_text("log_file", Path::new(name)).is_err(),
                "{name}"
            );
        }
        claims
            .claim_text("log_file", Path::new("lasrust-never.txt"))
            .unwrap();
    }

    /// The rule of macOS and Windows, on every system.
    #[test]
    fn letters_of_another_case_are_one_file_where_the_system_says_so() {
        let dir = std::env::temp_dir().join("lasrust-engine-never-created");
        let plain = |name: &str| OutputName::new("w", dir.join(name).to_str().unwrap()).unwrap();
        let (lower, upper) = (plain("New/a.las"), plain("new/A.LAS"));
        for folds_case in [true, false] {
            let system = System {
                folds_case,
                ..System::HERE
            };
            let mut claims = Claims::on(system, []).unwrap();
            claims.claim(&lower, None).unwrap();
            assert_eq!(claims.claim(&upper, None).is_err(), folds_case);
        }
        assert!(!dir.exists());
    }
}
