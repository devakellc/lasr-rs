//! What the headers of sources say (CL-4), and how a source is named.

use std::ffi::OsStr;
use std::fmt;
use std::path::Path;

use super::InputError;
use crate::info;
use lasr_io::{ByteSources, Environment, HttpSettings};

/// Where a source is: a local path, or a URL of `http`, `https` or `s3`. Its text is
/// without what can be secret, a query string or a password.
#[derive(Clone, PartialEq, Eq)]
pub struct Location(lasr_io::Location);

impl Location {
    /// Reads a name. One that is not Unicode can only be a local path.
    ///
    /// # Errors
    ///
    /// A URL that is wrong or of another scheme, and an empty name.
    pub fn parse(name: impl AsRef<OsStr>) -> Result<Self, InputError> {
        let name = name.as_ref();
        match name.to_str() {
            Some(text) => lasr_io::Location::parse(text)
                .map(Self)
                .map_err(|error| InputError::new(error.to_string())),
            None => Ok(Self(lasr_io::Location::Local(name.into()))),
        }
    }

    /// The path of a local one.
    pub fn as_path(&self) -> Option<&Path> {
        match &self.0 {
            lasr_io::Location::Local(path) => Some(path),
            _ => None,
        }
    }
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// As the text, which has no secrets.
impl fmt::Debug for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Location({self})")
    }
}

/// What the headers of sources say, and their catalog: `lasr info`. Its text is that for
/// a person.
#[derive(Clone, Debug)]
pub struct Info(info::Info);

impl Info {
    /// Reads the headers of the sources, files or directories, on the calling thread. It
    /// may wait for servers. A source that cannot be read does not hide the others.
    ///
    /// # Errors
    ///
    /// What concerns no single source, as one message.
    pub fn read(sources: &[Location]) -> Result<Self, String> {
        let bytes = ByteSources::new(HttpSettings::default(), Environment::from_process());
        let sources: Vec<_> = sources.iter().map(|source| source.0.clone()).collect();
        let read = info::Info::read(&sources, &bytes);
        read.map(Self).map_err(|error| error.to_string())
    }

    /// The sources that could not be read, a message for each.
    pub fn unreadable(&self) -> impl ExactSizeIterator<Item = String> {
        self.0.unreadable()
    }

    /// What was tolerated in the sources.
    pub fn warnings(&self) -> impl ExactSizeIterator<Item = String> {
        self.0.warnings().iter().map(ToString::to_string)
    }

    /// All of it as a JSON object, without a line end after it.
    pub fn to_json(&self) -> String {
        self.0.to_json()
    }
}

impl fmt::Display for Info {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
