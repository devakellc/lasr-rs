//! The same pipelines on the engine of the product, with every kind of source, chunk
//! and thread that a case asks for. In the place of a stage that it does not run yet is
//! one of the tests: those that change attributes (P2a-6b), and `write_las` (P2a-7b),
//! which keeps the points here.

use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lasr_core::PointCloud;
use lasr_engine::engine::{Engine, Execute, Own, Points, Settings, StageChunk, StageRun};
use lasr_engine::output::OutputFiles;
use lasr_engine::pipeline::{self, Operation};
use lasr_engine::plan;
use lasr_engine::reads::{ReadPlan, ReadSettings};
use lasr_engine::result::{StageResult, to_json};
use lasr_engine::runner::{Error, Pool};
use lasr_io::{ByteSources, Catalog, Environment, HttpSettings};
use serde_json::{Value, json};

use super::golden;
use super::pipeline::{Run, apply, corpus, joined, writes};

/// Keeps the points that a `write_las` gets, by chunk.
struct Keep<'t>(&'t Mutex<Vec<PointCloud>>);

impl Execute for Keep<'_> {
    type State = Vec<PointCloud>;
    type Part = Arc<PointCloud>;
    type Output = Vec<PointCloud>;
    type Sum = ();

    fn begin(&self, _: &StageChunk<'_>) -> Result<Vec<PointCloud>, Error> {
        Ok(Vec::new())
    }

    fn points(
        &self,
        _: &StageChunk<'_>,
        points: &mut Arc<PointCloud>,
    ) -> Result<Arc<PointCloud>, Error> {
        Ok(Arc::clone(points))
    }

    fn take(
        &self,
        _: &StageChunk<'_>,
        state: &mut Vec<PointCloud>,
        part: Arc<PointCloud>,
    ) -> Result<(), Error> {
        state.push(Arc::unwrap_or_clone(part));
        Ok(())
    }

    fn end(&self, _: &StageChunk<'_>, state: Vec<PointCloud>) -> Result<Vec<PointCloud>, Error> {
        Ok(state)
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        (): &mut (),
        _: &plan::Chunk,
        output: Option<Vec<PointCloud>>,
    ) -> Result<(), Error> {
        self.0.lock().unwrap().extend(joined(output.unwrap()));
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, (): ()) -> Result<Option<StageResult>, Error> {
        Ok(Some(StageResult::WriteLas(Vec::new())))
    }
}

/// Runs a case with this many threads.
pub fn try_run(id: &str, threads: usize) -> Result<Run, String> {
    let quoted = |path: PathBuf| {
        // Without what Windows puts before a canonical path, which then takes no
        // `/`, and the documents have one after the placeholder.
        let path = path.to_str().unwrap();
        let text = json!(path.strip_prefix(r"\\?\").unwrap_or(path)).to_string();
        text[1..text.len() - 1].to_owned()
    };
    let mut text = std::fs::read_to_string(corpus(id)).unwrap();
    text = text.replace("@TESTDATA@", &quoted(golden::path("tests/data")));
    // Nothing is written there: a directory that is there, so that none is made.
    text = text.replace("@OUT@", &quoted(std::env::temp_dir()));
    if text.contains("@DATA@") {
        let data = std::env::var_os("LASR_RS_DATA").expect("LASR_RS_DATA");
        text = text.replace("@DATA@", &quoted(data.into()));
    }
    let pipeline = pipeline::read(text.as_bytes()).map_err(|e| e.to_string())?;
    let pipeline = pipeline.pipeline;
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    let catalog = Catalog::build(&pipeline.catalog().files, &sources).map_err(|e| e.to_string())?;
    let settings = ReadSettings::default();
    let plan = ReadPlan::new(&pipeline, &catalog, &sources, settings, &[]);
    let plan = plan.map_err(|e| e.to_string())?;
    let written = Mutex::default();
    let engine = Engine::with(&plan, |setup| {
        let stage = setup.stage();
        match stage.operation() {
            Operation::Nothing { .. } => Some(Own::new(Points(
                |_: &StageChunk<'_>, _: &mut PointCloud| Ok(()),
            ))),
            Operation::EditAttribute { .. }
            | Operation::AddAttribute(_)
            | Operation::RemoveAttributes(_)
            | Operation::KeepAttributes(_)
            | Operation::AddRgb
            | Operation::RemoveRgb => Some(Own::new(Points(
                move |_: &StageChunk<'_>, points: &mut PointCloud| {
                    apply(stage, points);
                    Ok(())
                },
            ))),
            _ if writes(stage) => Some(Own::new(Keep(&written))),
            _ => None,
        }
    });
    let engine = engine.map_err(|e| e.to_string())?;
    let pool = Pool::separate(NonZeroUsize::new(threads).unwrap()).unwrap();
    let files = OutputFiles::new(false, None).unwrap();
    let ended = engine.run(Settings::new(&pool, 1 << 32, &files));
    if let Some(message) = ended.message {
        return Err(message);
    }
    let of = |result: StageResult| match result {
        StageResult::WriteLas(_) => Value::Null,
        StageResult::Matrix(rows) => json!(rows),
        result => {
            let result: Value = serde_json::from_str(&to_json(&[result])).unwrap();
            result[0]["summary"].clone()
        }
    };
    Ok(Run {
        results: ended.results.into_iter().map(of).collect(),
        written: written.into_inner().unwrap(),
    })
}
