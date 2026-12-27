//! Output files (EN-34 to EN-39), and what a run says while it goes on and at
//! its end (EN-48, EN-49).

mod claims;
mod files;
mod names;
mod said;
#[path = "../schema/mod.rs"]
mod schema;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use lasrust_engine::Location;
use lasrust_engine::output::{Claims, OutputName, OutputPath};

/// A directory of one test, removed at its end with what the test made in it.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("lasrust-output-{}-{number}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// The path as a pipeline holds it.
    fn text(&self, name: &str) -> String {
        self.path(name).to_str().unwrap().to_owned()
    }

    fn name(&self, name: &str) -> OutputName {
        OutputName::new("stage 3, 'write_las'", &self.text(name)).unwrap()
    }

    /// The one output of a run without input.
    fn output(&self, name: &str) -> OutputPath {
        let mut claims = Claims::new([]).unwrap();
        claims.claim(&self.name(name), None).unwrap()
    }

    fn write(&self, name: &str, text: &str) -> Location {
        std::fs::write(self.path(name), text).unwrap();
        Location::local(self.path(name))
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path(name)).unwrap()
    }

    /// Everything below it, directories with a `/` at their end.
    fn list(&self) -> Vec<String> {
        fn walk(dir: &Path, above: &str, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let name = format!("{above}{}", entry.file_name().to_string_lossy());
                if entry.file_type().unwrap().is_dir() {
                    found.push(format!("{name}/"));
                    walk(&entry.path(), &format!("{name}/"), found);
                } else {
                    found.push(name);
                }
            }
        }
        let mut found = Vec::new();
        walk(&self.0, "", &mut found);
        found.sort();
        found
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let removed = std::fs::remove_dir_all(&self.0);
        if !std::thread::panicking() {
            removed.unwrap();
        }
    }
}
