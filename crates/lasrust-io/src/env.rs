//! The environment variables that remote access reads: proxies and trusted
//! certificates (IO-16), later the AWS variables of S3 (IO-19 to IO-21).
//!
//! Nothing in lasrust-io reads the process environment but
//! [`Environment::from_process`], called once at the edge of the program.
//! Everything else takes an [`Environment`], so that tests give each case its
//! own variables without touching the environment of the test process.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// A set of environment variables, by name.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Environment {
    vars: BTreeMap<String, String>,
    /// Where the relative names of files among the values start; `None` for wherever
    /// the process is when they are read.
    directory: Option<PathBuf>,
}

impl Environment {
    /// The variables of the process. Variables whose name or value is not
    /// valid Unicode are left out. On Windows, where names are case
    /// insensitive and a variable cannot exist in two cases, names are put in
    /// upper case.
    pub fn from_process() -> Self {
        let vars = Self::from_pairs(std::env::vars_os().filter_map(|(name, value)| {
            let name = name.into_string().ok()?;
            let name = if cfg!(windows) {
                name.to_ascii_uppercase()
            } else {
                name
            };
            Some((name, value.into_string().ok()?))
        }));
        Self {
            directory: std::env::current_dir().ok(),
            ..vars
        }
    }

    /// Where the file is that a value names: a relative one starts in the directory in
    /// which the variables were read.
    #[cfg_attr(not(feature = "remote"), allow(dead_code))]
    pub(crate) fn file(&self, path: impl AsRef<Path>) -> PathBuf {
        match &self.directory {
            Some(directory) => directory.join(path),
            None => path.as_ref().to_owned(),
        }
    }

    /// The variables given, by name and value. A name given twice keeps its
    /// last value.
    pub fn from_pairs<I, K, V>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        Self {
            vars: pairs
                .into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
            directory: None,
        }
    }

    /// The value of a variable, by its exact name.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.vars.get(name).map(String::as_str)
    }

    /// The value of the first of `names` that is set and not empty, with the
    /// name that gave it. An empty value counts as unset, as for curl.
    #[cfg_attr(not(feature = "remote"), allow(dead_code))]
    pub(crate) fn first_set<'a>(&self, names: &[&'a str]) -> Option<(&'a str, &str)> {
        names.iter().find_map(|name| {
            self.get(name)
                .filter(|value| !value.is_empty())
                .map(|value| (*name, value))
        })
    }
}

/// Prints the names only: values may hold credentials (IO-4).
impl fmt::Debug for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.vars.keys()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_shows_names_not_values() {
        let env = Environment::from_pairs([("HTTPS_PROXY", "http://user:secret@proxy:3128")]);
        let shown = format!("{env:?}");
        assert!(shown.contains("HTTPS_PROXY"), "{shown}");
        assert!(!shown.contains("secret"), "{shown}");
    }

    #[test]
    fn first_set_skips_unset_and_empty_variables() {
        let env = Environment::from_pairs([("A", ""), ("b", "2"), ("C", "3")]);
        assert_eq!(env.first_set(&["A", "b", "C"]), Some(("b", "2")));
        assert_eq!(env.first_set(&["A", "B"]), None);
        assert_eq!(env.get("A"), Some(""));
    }

    #[test]
    fn files_start_where_the_environment_was_read() {
        let env = Environment::default();
        assert_eq!(env.file("a.pem"), Path::new("a.pem"));
        let here = std::env::current_dir().unwrap();
        let env = Environment::from_process();
        assert_eq!(env.file("a.pem"), here.join("a.pem"));
        assert_eq!(env.file(&here), here);
    }

    #[test]
    fn the_process_environment_can_be_read() {
        // The test process always has some variable, PATH at least; this only
        // checks that reading does not fail.
        let env = Environment::from_process();
        assert!(!format!("{env:?}").is_empty());
    }
}
