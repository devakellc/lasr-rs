//! Pipelines that write point clouds, on the engine: [`Engine`] with every stage of
//! the product, and those of the tests for what it does not run yet (P2a-6b).

use std::num::NonZeroUsize;

use lasr_core::PointCloud;
use lasr_engine::engine::{Ended, Engine, Message, Own, Points, Settings, StageChunk};
use lasr_engine::output::OutputFiles;
use lasr_engine::pipeline::{self, Operation};
use lasr_engine::platform::Signal;
use lasr_engine::reads::{Mode, ReadPlan, ReadSettings};
use lasr_engine::result::to_json;
use lasr_engine::runner::{Error, Pool};
use lasr_io::{ByteSources, Catalog, Environment, HttpSettings};
use serde_json::{Value, json};

use super::run::apply;

/// What a `nothing` of the pipeline does with the points of a chunk.
pub type Hook<'a> = &'a (dyn Fn(&StageChunk<'_>, &mut PointCloud) -> Result<(), Error> + Sync);

/// How a pipeline runs.
#[derive(Clone, Copy)]
pub struct On<'a> {
    pub threads: usize,
    pub budget: u64,
    pub keep_going: bool,
    /// Whether incomplete files stay.
    pub keep_partial: bool,
    /// Whether the chunks are loaded, by a stage at the end that asks for it.
    pub loaded: bool,
    /// Whether the mode of the plan is not looked at.
    pub any_mode: bool,
    pub hook: Hook<'a>,
    /// Called when every stage is made, before the run.
    pub made: &'a dyn Fn(),
    pub interrupted: &'a (dyn Fn() -> Option<Signal> + Sync),
}

impl Default for On<'_> {
    fn default() -> Self {
        Self {
            threads: 2,
            budget: 1 << 32,
            keep_going: false,
            keep_partial: false,
            loaded: false,
            any_mode: false,
            hook: &|_, _| Ok(()),
            made: &|| (),
            interrupted: &|| None,
        }
    }
}

/// What a run gave.
#[derive(Debug)]
pub struct Gave {
    /// The files that each `write_las` lists.
    pub files: Vec<Vec<String>>,
    /// What was told before and while it ran.
    pub warnings: Vec<String>,
    pub ended: Ended,
}

/// Runs a pipeline.
///
/// # Errors
///
/// What was refused before a point was read.
pub fn on_engine(document: &Value, on: On<'_>) -> Result<Gave, String> {
    let mut document = document.clone();
    if on.loaded {
        let all = document["pipeline"].as_array_mut().unwrap();
        // A metric that asks for all points of a chunk at once.
        all.push(json!({"algoname": "summarise", "metrics": ["z_median"]}));
    }
    let text = document.to_string();
    let pipeline = pipeline::read(text.as_bytes()).map_err(|e| e.to_string())?;
    let pipeline = pipeline.pipeline;
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    let catalog = Catalog::build(&pipeline.catalog().files, &sources).map_err(|e| e.to_string())?;
    let settings = ReadSettings::default();
    let plan = ReadPlan::new(&pipeline, &catalog, &sources, settings, &[]);
    let plan = plan.map_err(|e| e.to_string())?;
    let expected = if on.loaded {
        Mode::Loaded
    } else {
        Mode::Streaming
    };
    assert!(on.any_mode || plan.mode() == expected, "{:?}", plan.mode());
    let engine = Engine::with(&plan, |setup| {
        let stage = setup.stage();
        match stage.operation() {
            Operation::Nothing { .. } => Some(Own::new(Points(on.hook))),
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
            _ => None,
        }
    });
    let engine = engine.map_err(|e| e.to_string())?;
    (on.made)();
    let told = std::sync::Mutex::new(engine.warnings().to_vec());
    let pool = Pool::separate(NonZeroUsize::new(on.threads).unwrap()).unwrap();
    let files = OutputFiles::new(on.keep_partial, None).unwrap();
    let tell = |message: Message<'_>| {
        if let Message::Warning(warning) = message {
            told.lock().unwrap().push(warning.to_owned());
        }
    };
    let mut settings = Settings::new(&pool, on.budget, &files);
    settings.keep_going = on.keep_going;
    settings.interrupted = on.interrupted;
    settings.tell = &tell;
    let ended = engine.run(settings);
    let results: Value = serde_json::from_str(&to_json(&ended.results)).unwrap();
    let of = |result: &Value| {
        let files = result.get("write_las")?.as_array()?.iter();
        Some(files.map(|f| f.as_str().unwrap().to_owned()).collect())
    };
    let files = results.as_array().unwrap().iter().filter_map(of).collect();
    Ok(Gave {
        files,
        warnings: told.into_inner().unwrap(),
        ended,
    })
}
