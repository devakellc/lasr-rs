//! What the headers of sources say (CL-4), and how a source is named.

use std::ffi::OsStr;
use std::fmt;
use std::path::Path;

use std::sync::Arc;

use super::InputError;
use crate::info;
use crate::prepare::directory;

/// Where a source is: a local path, or a URL of `http`, `https` or `s3`. Its text is
/// without what can be secret, a query string or a password.
#[derive(Clone, PartialEq, Eq)]
pub struct Location(lasrust_io::Location);

impl Location {
    /// Reads a name. One that is not Unicode can only be a local path.
    ///
    /// # Errors
    ///
    /// A URL that is wrong or of another scheme, and an empty name.
    pub fn parse(name: impl AsRef<OsStr>) -> Result<Self, InputError> {
        let name = name.as_ref();
        match name.to_str() {
            Some(text) => lasrust_io::Location::parse(text)
                .map(Self)
                .map_err(|error| InputError::new(error.to_string())),
            None => Ok(Self(lasrust_io::Location::local(name))),
        }
    }

    /// These locations for the engine: a relative path starts in the directory that is
    /// current now.
    pub(super) fn bound(locations: &[Self]) -> Vec<lasrust_io::Location> {
        let directory = directory();
        let bind = |Self(location): &Self| match &directory {
            Some(directory) => location.clone().starting_in(directory),
            None => location.clone(),
        };
        locations.iter().map(bind).collect()
    }

    /// The path of a local one.
    pub fn as_path(&self) -> Option<&Path> {
        match &self.0 {
            lasrust_io::Location::Local(path) => Some(path.given()),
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

/// What the headers of sources say, and their catalog: `lasrust info`. Its text is that for
/// a person. [`Run::info`](super::Run::info) makes it.
#[derive(Clone, Debug)]
pub struct Info(pub(super) Arc<info::Info>);

impl Info {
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
