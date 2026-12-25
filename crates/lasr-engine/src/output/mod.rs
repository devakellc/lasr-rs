//! Output files (EN-34 to EN-39): their names, what may not have the same
//! name, and how they are written.
//!
//! 1. An [`OutputName`] is the text of a pipeline, with its tags, and expands
//!    to one name for each chunk (EN-34).
//! 2. [`Claims`] takes the name of every file that the run will write, before
//!    anything is read, and refuses two that are one file or one that is an
//!    input (EN-35). It gives an [`OutputPath`] for each.
//! 3. [`OutputFiles`] writes them under temporary names, renames those that are
//!    complete and removes the others when the run ends (EN-36, EN-37, EN-39).
//!
//! The names are those of `StageWriter` (`src/LASRcore/Stage.cpp`) and
//! `LASRlaswriter` (`src/LASRstages/writelas.cpp`) in lasR at `c16f7aa9`
//! (GPL-3.0, THIRD_PARTY.md).

mod claims;
mod files;
mod name;

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use lasr_io::Location;

use crate::printable;

pub use claims::{Claims, OutputPath};
pub(crate) use files::LineFile;
#[cfg(test)]
pub(crate) use files::WRITES;
pub use files::{Leftovers, OutputFile, OutputFiles, ScratchFile, held_open, write_text};
pub(crate) use name::has_tag;
pub use name::{ChunkTags, OutputName};

/// Why an output cannot be written. A message is one line and names the file.
#[derive(Debug)]
#[non_exhaustive]
pub enum OutputError {
    /// A name that no output can have, found before anything is read.
    Name {
        /// What writes it: a stage, or an option such as `log_file`.
        owner: String,
        /// The name, as a message may show it (IO-4).
        name: String,
        /// What is wrong.
        reason: String,
    },
    /// Two outputs that would be one file, or an output that is an input of the
    /// run (EN-35), found before anything is read.
    Collision {
        /// What writes the second.
        owner: String,
        /// Its name, as a message may show it.
        name: String,
        /// What has the name already.
        holder: String,
    },
    /// The system refuses what an output needs.
    File {
        /// What was being done, such as `create`.
        doing: &'static str,
        /// The file, as a message may show it.
        name: String,
        /// The cause.
        error: io::Error,
    },
    /// The run has ended: nothing more is created or committed.
    Ended {
        /// The file.
        name: String,
    },
}

impl OutputError {
    /// The message without what writes the file, for one that begins with it.
    pub(crate) fn of_owner(&self) -> String {
        match self {
            Self::Name { name, reason, .. } => format!("cannot write '{name}': {reason}"),
            Self::Collision { name, holder, .. } => {
                format!("cannot write '{name}': it is {holder}")
            }
            Self::File { .. } | Self::Ended { .. } => self.to_string(),
        }
    }
}

impl fmt::Display for OutputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name {
                owner,
                name,
                reason,
            } => write!(f, "{owner}: cannot write '{name}': {reason}"),
            Self::Collision {
                owner,
                name,
                holder,
            } => write!(f, "{owner}: cannot write '{name}': it is {holder}"),
            Self::File { doing, name, error } => write!(f, "cannot {doing} '{name}': {error}"),
            Self::Ended { name } => write!(f, "'{name}' is not written: the run has ended"),
        }
    }
}

impl std::error::Error for OutputError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::File { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// A full path as people write it, without the start that Windows gives it.
fn usual(path: &str) -> String {
    match path.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(path).to_owned(),
    }
}

/// The name of a file that may not be there, for a message: it may be a URL
/// that lost its scheme, whose signature is not shown (IO-4).
pub(crate) fn shown(path: &Path) -> String {
    let whole = usual(&path.to_string_lossy());
    let shown = Location::Local(PathBuf::from(&whole)).shown_if_absent();
    let shown = if shown == whole {
        shown
    } else {
        format!("{shown}... (a part that could be a signature or a password is left out)")
    };
    printable(&shown).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_path_of_windows_is_shown_as_people_write_it() {
        for (path, text) in [
            (r"\\?\C:\out\a.las", r"C:\out\a.las"),
            (r"\\?\UNC\nas\out\a.las", r"\\nas\out\a.las"),
            ("out/a.las", "out/a.las"),
        ] {
            assert_eq!(shown(Path::new(path)), text);
        }
        let hidden = shown(Path::new(r"\\?\C:\a.las?X-Amz-Signature=SECRET"));
        assert!(hidden.starts_with(r"C:\a.las... (a part"), "{hidden}");
        assert!(!hidden.contains("SECRET"));
    }
}
