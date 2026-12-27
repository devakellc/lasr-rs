//! Directories of their own for the tests of lasrust-io. It belongs to no crate:
//! test targets include this file with `#[path]`.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// An empty directory in `parent` that nobody had before: the system gives the
/// id of a process again, and a run that was killed leaves its directories.
pub fn fresh_dir(parent: impl AsRef<Path>, name: &str) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("lasrust-{name}-{}-{n}", std::process::id());
        let path = parent.as_ref().join(name);
        match std::fs::create_dir(&path) {
            Ok(()) => return path,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => panic!("{}: {error}", path.display()),
        }
    }
}
