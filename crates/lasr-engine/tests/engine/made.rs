//! What the tests run: a pipeline over files of the repository, and its plan.

use std::num::NonZeroUsize;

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
    engine: Engine<'_, '_>,
    pool: &'a Pool,
    files: &'a OutputFiles,
    change: impl FnOnce(&mut Settings<'a>),
) -> Ended {
    let mut settings = Settings {
        pool,
        budget: 1 << 32,
        files,
        keep_going: false,
        seed: 0,
        interrupted: &|| None,
        tell: &|_| {},
    };
    change(&mut settings);
    engine.run(&settings)
}

/// The files of a run that writes none.
pub fn no_files() -> OutputFiles {
    OutputFiles::new(false, None).unwrap()
}
