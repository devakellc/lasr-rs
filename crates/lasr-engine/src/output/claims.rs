//! Which files a run writes, known before it reads (EN-35).

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

use lasr_io::Location;

use super::name::System;
use super::{ChunkTags, OutputError, OutputName, shown};
use crate::printable;

/// A file that a run writes, given by [`Claims`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputPath {
    name: String,
    target: PathBuf,
    in_place: bool,
}

impl OutputPath {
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
    pub(super) fn in_place(&self) -> bool {
        self.in_place
    }

    /// The name for a message about a file that may not be there.
    pub(super) fn shown(&self) -> String {
        shown(Path::new(&self.name))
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

/// The files that a run reads and those that it will write, each a path
/// without links, so that two spellings of one file are found (EN-35).
///
/// On macOS and Windows two names that differ only in the case of their letters
/// are taken for one file, whatever the disk does. Elsewhere they are two, also
/// on a disk that takes them for one, such as a USB stick or a share, which
/// nothing here finds out. Two hard links are two files: replacing one leaves
/// the other.
#[derive(Debug)]
pub struct Claims {
    system: System,
    owners: Vec<String>,
    /// Every file, by its path with the case folded where the system folds it.
    files: HashMap<PathBuf, Holder>,
    /// Every directory above an output, and the first output below it.
    above: HashMap<PathBuf, Holder>,
    /// The tiles and the hierarchy of the EPT datasets of the input.
    datasets: HashSet<PathBuf>,
    /// The directories of the outputs, by the name they were given with.
    folders: HashMap<PathBuf, Folder>,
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
            above: HashMap::new(),
            datasets: HashSet::new(),
            folders: HashMap::new(),
        };
        for input in inputs {
            let Location::Local(path) = input else {
                continue;
            };
            let target = resolve(path).map_err(|error| OutputError::File {
                doing: "look at the input",
                name: shown(path),
                error,
            })?;
            // An EPT dataset is a directory, named by one of its files.
            if target.file_name() == Some(OsStr::new("ept.json")) {
                for part in ["ept-data", "ept-hierarchy"] {
                    let part = target.with_file_name(part);
                    claims.datasets.insert(claims.key(&part));
                }
            }
            claims.files.insert(claims.key(&target), Holder::Input);
        }
        Ok(claims)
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
        if is_device(path) {
            return Ok(OutputPath {
                name: path.to_string_lossy().into_owned(),
                target: path.to_owned(),
                in_place: true,
            });
        }
        if let Some(text) = path.to_str() {
            // Its tags are no tags here, but its other rules hold.
            OutputName::new(owner, text)?;
        }
        self.add(owner, path, None)
    }

    fn add(
        &mut self,
        owner: &str,
        path: &Path,
        chunk: Option<usize>,
    ) -> Result<OutputPath, OutputError> {
        let refused = |reason: String| OutputError::Name {
            owner: owner.to_owned(),
            name: shown(path),
            reason,
        };
        let collides = |holder: String| OutputError::Collision {
            owner: owner.to_owned(),
            name: shown(path),
            holder,
        };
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
        if !self.folders.contains_key(given) {
            let resolved = resolve(given).map_err(|e| refused(e.to_string()))?;
            if resolved.metadata().is_ok_and(|m| !m.is_dir()) {
                return Err(refused("its directory is a file".into()));
            }
            let mut of_input = false;
            for folder in resolved.ancestors() {
                let key = self.key(folder);
                if let Some(held @ Holder::Output { .. }) = self.files.get(&key) {
                    let what = self.describe(*held, holder);
                    return Err(collides(format!("in a directory of the name of {what}")));
                }
                of_input |= self.datasets.contains(&key);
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
            return Err(collides(
                "among the files of an EPT dataset that the run reads".into(),
            ));
        }

        let mut target = folder.path.join(file_name);
        // The parent has no link left: only the file itself can be one.
        if target.symlink_metadata().is_ok() {
            target = resolve(&target).map_err(|e| refused(e.to_string()))?;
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
            return Err(collides(self.describe(held, holder)));
        }
        if let Some(&held) = self.above.get(&key) {
            let what = self.describe(held, holder);
            return Err(collides(format!("the directory of {what}")));
        }
        self.files.insert(key, holder);
        Ok(OutputPath {
            name: path.to_string_lossy().into_owned(),
            target,
            in_place: false,
        })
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
/// names of the open files of the process count, since those lead to a pipe as
/// to a file, and never may be renamed over.
fn is_device(path: &Path) -> bool {
    if cfg!(windows) {
        let nul = path.to_str().is_some_and(|p| p.eq_ignore_ascii_case("nul"));
        return nul || path.starts_with(r"\\.\");
    }
    let of_the_process = ["/dev/stdout", "/dev/stderr", "/dev/fd", "/proc"];
    of_the_process.iter().any(|start| path.starts_with(start))
        || path.metadata().is_ok_and(|m| !m.is_file() && !m.is_dir())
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

    /// The rule of macOS and Windows, on every system.
    #[test]
    fn letters_of_another_case_are_one_file_where_the_system_says_so() {
        let dir = std::env::temp_dir().join("lasr-engine-never-created");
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
