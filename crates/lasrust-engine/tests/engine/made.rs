//! What the tests run: a pipeline over files of the repository, and its plan.

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use lasrust_core::PointCloud;
use lasrust_engine::engine::{Ended, Engine, Execute, Needs, Own, Settings, StageChunk, StageRun};
use lasrust_engine::output::OutputFiles;
use lasrust_engine::pipeline::{self, Operation, Pipeline};
use lasrust_engine::plan;
use lasrust_engine::reads::{ReadError, ReadPlan, ReadSettings};
use lasrust_engine::result::StageResult;
use lasrust_engine::runner::{Error, Ordered, Pool};
use lasrust_io::ept::MissingUnits;
use lasrust_io::{ByteSources, Catalog, CatalogOptions, Environment, HttpSettings};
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

/// The document of a pipeline over these files, with these arguments of the catalog and
/// these stages after the reader.
pub fn text(files: &[String], catalog: &Value, stages: &Value) -> Vec<u8> {
    let mut first = json!({"algoname": "build_catalog", "files": files});
    let arguments = catalog.as_object().unwrap().clone();
    first.as_object_mut().unwrap().extend(arguments);
    let mut all = vec![first, json!({"algoname": "reader"})];
    all.extend(stages.as_array().unwrap().iter().cloned());
    json!({ "pipeline": all }).to_string().into_bytes()
}

/// A pipeline with what its plan is made of.
pub struct Input {
    pub pipeline: Pipeline,
    pub catalog: Catalog,
    pub sources: ByteSources,
    missing: bool,
}

impl Input {
    /// That of [`text`].
    pub fn new(files: &[String], catalog: &Value, stages: &Value) -> Self {
        Self::of(&text(files, catalog, stages))
    }

    pub fn of(text: &[u8]) -> Self {
        Self::allowing(text, false)
    }

    /// With `--allow-missing` or without.
    pub fn allowing(text: &[u8], missing: bool) -> Self {
        let document = pipeline::read(text).unwrap_or_else(|e| panic!("{e}"));
        let pipeline = document.pipeline;
        let mut settings = HttpSettings::default();
        settings.scheduler.backoff = Duration::from_millis(1);
        settings.scheduler.retries = 1;
        let sources = ByteSources::new(settings, Environment::default());
        let options = CatalogOptions {
            missing: if missing {
                MissingUnits::Skip
            } else {
                MissingUnits::Fail
            },
            ..CatalogOptions::default()
        };
        let files = &pipeline.catalog().files;
        let catalog = Catalog::build_with(files, &sources, options).unwrap();
        Self {
            pipeline,
            catalog,
            sources,
            missing,
        }
    }

    pub fn plan(&self) -> ReadPlan<'_> {
        self.try_plan().unwrap()
    }

    pub fn try_plan(&self) -> Result<ReadPlan<'_>, ReadError> {
        let settings = ReadSettings {
            allow_missing: self.missing,
            ..ReadSettings::default()
        };
        ReadPlan::new(&self.pipeline, &self.catalog, &self.sources, settings, &[])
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
        let name = format!("lasrust-engine-{}-{number}", std::process::id());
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

/// A stage that calls the test at each of its calls, by their names in
/// [`Execute`], and does nothing else. The chunk is there where the call has one.
pub struct Hooked<'t> {
    pub needs: Needs,
    pub call: Call<'t>,
}

impl Execute for Hooked<'_> {
    type State = ();
    type Part = ();
    type Output = ();
    type Sum = ();

    fn needs(&self, _: usize) -> Needs {
        (self.call)("needs", None).unwrap();
        self.needs
    }

    fn sink(&self) -> Option<&dyn Ordered> {
        (self.call)("sink", None).unwrap();
        None
    }

    fn begin(&self, chunk: &StageChunk<'_>) -> Result<(), Error> {
        (self.call)("begin", Some(chunk))
    }

    fn points(&self, chunk: &StageChunk<'_>, _: &mut Arc<PointCloud>) -> Result<(), Error> {
        (self.call)("points", Some(chunk))
    }

    fn take(&self, chunk: &StageChunk<'_>, (): &mut (), (): ()) -> Result<(), Error> {
        (self.call)("take", Some(chunk))
    }

    fn end(&self, chunk: &StageChunk<'_>, (): ()) -> Result<(), Error> {
        (self.call)("end", Some(chunk))
    }

    fn commit(&self, chunk: &StageChunk<'_>, (): &mut ()) -> Result<(), Error> {
        (self.call)("commit", Some(chunk))
    }

    fn merge(&self, chunk: &StageChunk<'_>, (): &mut ()) -> Result<(), Error> {
        (self.call)("merge", Some(chunk))
    }

    fn held(&self, (): &()) -> usize {
        (self.call)("held", None).unwrap();
        0
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        (): &mut (),
        _: &plan::Chunk,
        _: Option<()>,
    ) -> Result<(), Error> {
        (self.call)("join", None)
    }

    fn finish(&self, _: &StageRun<'_>, (): &mut ()) -> Result<(), Error> {
        (self.call)("finish", None)
    }

    fn result(&self, _: &StageRun<'_>, (): ()) -> Result<Option<StageResult>, Error> {
        (self.call)("result", None)?;
        Ok(None)
    }
}

/// What a test does at the calls of its stage.
pub type Call<'t> = &'t (dyn Fn(&'static str, Option<&StageChunk<'_>>) -> Result<(), Error> + Sync);

/// An engine with a [`Hooked`] in the place of each `filter` of the pipeline.
pub fn hooked<'p, 'c>(plan: &'p ReadPlan<'c>, needs: Needs, call: Call<'p>) -> Engine<'p, 'c> {
    Engine::with(plan, |setup| {
        let is_filter = matches!(setup.stage().operation(), Operation::DeletePoints);
        is_filter.then(|| Own::new(Hooked { needs, call }))
    })
    .unwrap()
}
