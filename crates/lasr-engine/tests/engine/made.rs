//! What the tests run: a pipeline over files of the repository, and its plan.

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use lasr_engine::engine::{Ended, Engine, Settings};
use lasr_engine::output::OutputFiles;
use lasr_engine::pipeline::{self, Pipeline};
use lasr_engine::reads::{ReadPlan, ReadSettings};
use lasr_engine::runner::Pool;
use lasr_io::{ByteSources, Catalog, Environment, HttpSettings};
use serde_json::{Value, json};

use super::golden;

/// The path of a fixture, as a pipeline holds it.
pub fn data(name: &str) -> String {
    let path = golden::path(&format!("tests/data/{name}"));
    let path = path.to_str().unwrap();
    path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
}

/// The tiles that share an edge.
pub fn tiles() -> Vec<String> {
    let tiles = ["west", "east"];
    tiles
        .map(|t| data(&format!("synthetic/edges/tiles/{t}.las")))
        .into()
}

pub fn pool(threads: usize) -> Pool {
    Pool::separate(NonZeroUsize::new(threads).unwrap()).unwrap()
}

/// A pipeline with what its plan is made of.
pub struct Input {
    pub pipeline: Pipeline,
    pub catalog: Catalog,
    pub sources: ByteSources,
}

impl Input {
    /// Over these files, with these arguments of the catalog and these stages after
    /// the reader.
    pub fn new(files: &[String], catalog: &Value, stages: &Value) -> Self {
        let mut first = json!({"algoname": "build_catalog", "files": files});
        let arguments = catalog.as_object().unwrap().clone();
        first.as_object_mut().unwrap().extend(arguments);
        let mut all = vec![first, json!({"algoname": "reader"})];
        all.extend(stages.as_array().unwrap().iter().cloned());
        Self::of(json!({ "pipeline": all }).to_string().as_bytes())
    }

    pub fn of(text: &[u8]) -> Self {
        let pipeline = pipeline::read(text)
            .unwrap_or_else(|e| panic!("{e}"))
            .pipeline;
        let sources = ByteSources::new(HttpSettings::default(), Environment::default());
        let catalog = Catalog::build(&pipeline.catalog().files, &sources).unwrap();
        Self {
            pipeline,
            catalog,
            sources,
        }
    }

    pub fn plan(&self) -> ReadPlan<'_> {
        let settings = ReadSettings::default();
        ReadPlan::new(&self.pipeline, &self.catalog, &self.sources, settings, &[]).unwrap()
    }
}

/// Runs an engine, with these changes of the settings.
pub fn run<'a>(
    engine: Engine<'a, '_>,
    pool: &'a Pool,
    files: &'a OutputFiles,
    change: impl FnOnce(&mut Settings<'a>),
) -> Ended {
    let mut settings = Settings::new(pool, 1 << 32, files);
    change(&mut settings);
    engine.run(settings)
}

/// The files of a run that writes none.
pub fn no_files() -> OutputFiles {
    OutputFiles::new(false, None).unwrap()
}

/// A directory of a test, gone with it.
pub struct Dir(pub PathBuf);

impl Dir {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("lasr-engine-{}-{number}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    pub fn text(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }

    pub fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap()
    }

    /// The names of everything below it, sorted.
    pub fn names(&self) -> Vec<String> {
        fn walk(dir: &Path, before: &str, names: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let name = format!("{before}{}", entry.file_name().to_str().unwrap());
                if entry.file_type().unwrap().is_dir() {
                    walk(&entry.path(), &format!("{name}/"), names);
                }
                names.push(name);
            }
        }
        let mut names = Vec::new();
        walk(&self.0, "", &mut names);
        names.sort();
        names
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
