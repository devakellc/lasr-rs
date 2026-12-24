//! The same stages on the engine: the runs of [`lasr_engine::run`], with every
//! kind of source, chunk and thread that a case asks for.

use std::num::NonZeroUsize;
use std::path::PathBuf;

use lasr_algo::{Counts, Sample};
use lasr_core::{Crs, PointCloud};
use lasr_engine::pipeline::{self, Operation, Stage};
use lasr_engine::reads::{Mode, ReadPlan, ReadSettings};
use lasr_engine::result::{StageResult, to_json};
use lasr_engine::run::{RunSettings, RunningChunk, Stages, run};
use lasr_engine::runner::{Error, Pool, Runner};
use lasr_engine::summarise::{ChunkSummary, Summarise};
use lasr_io::{ByteSources, Catalog, Environment, HttpSettings};
use serde_json::{Value, json};

use super::golden;
use super::pipeline::{Run, apply, corpus, joined, writes};

/// The stages of a pipeline after the reader and before it, without it.
struct Points<'p> {
    stages: Vec<(&'p Stage, Option<Summarise<'p>>)>,
    streams: bool,
}

/// What the stages leave of a chunk or a batch: a part for each `summarise`, and
/// the points at a `write_las`.
struct Part {
    counts: Vec<Counts>,
    /// Of a loaded chunk.
    summaries: Vec<ChunkSummary>,
    written: Option<PointCloud>,
}

impl Stages for Points<'_> {
    type State = Vec<Part>;
    type Part = Part;
    type Output = (Vec<ChunkSummary>, Option<PointCloud>);

    fn begin(&self, _: &RunningChunk<'_>) -> Result<Self::State, Error> {
        Ok(Vec::new())
    }

    fn points(
        &self,
        chunk: &RunningChunk<'_>,
        _: u64,
        mut points: PointCloud,
    ) -> Result<Part, Error> {
        let mut part = Part {
            counts: Vec::new(),
            summaries: Vec::new(),
            written: None,
        };
        let (area, mut sample) = (chunk.plan().core().area(), Sample::new());
        for (stage, summarise) in &self.stages {
            match summarise {
                Some(s) if self.streams => part.counts.push(s.batch(&points)),
                Some(s) => part.summaries.push(s.chunk(&points, area, &mut sample)),
                None if writes(stage) => part.written = Some(points.clone()),
                None => apply(stage, &mut points),
            }
        }
        Ok(part)
    }

    fn take(&self, _: &RunningChunk<'_>, state: &mut Vec<Part>, part: Part) -> Result<(), Error> {
        state.push(part);
        Ok(())
    }

    fn end(&self, chunk: &RunningChunk<'_>, state: Vec<Part>) -> Result<Self::Output, Error> {
        let area = chunk.plan().core().area();
        let summarises = self.stages.iter().filter_map(|(_, s)| s.as_ref());
        let mut counts = vec![Counts::default(); summarises.clone().count()];
        let (mut summaries, mut written) = (Vec::new(), Vec::new());
        for part in state {
            for (all, of) in counts.iter_mut().zip(&part.counts) {
                all.add(of);
            }
            summaries.extend(part.summaries);
            written.extend(part.written);
        }
        if summaries.is_empty() {
            summaries = summarises
                .zip(counts)
                .map(|(s, c)| s.counted(c, area))
                .collect();
        }
        Ok((summaries, joined(written)))
    }
}

/// Runs a case.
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
    let stages = pipeline.stages().iter();
    let stages = stages.filter(|s| !matches!(s.operation(), Operation::Reader(_)));
    let points = Points {
        stages: stages.map(|s| (s, Summarise::of(s))).collect(),
        streams: plan.mode() == Mode::Streaming,
    };
    let pool = Pool::separate(NonZeroUsize::new(threads).unwrap()).unwrap();
    let done = run(
        &plan,
        &Runner::new(&pool, 1 << 32),
        RunSettings::default(),
        &[],
        &points,
    );
    if let Some(failure) = done.outcome.error {
        return Err(failure.error.to_string());
    }
    let mut parts: Vec<Vec<ChunkSummary>> = Vec::new();
    let mut written = Vec::new();
    for (summaries, cloud) in done.outcome.results.into_iter().flatten() {
        parts.resize(summaries.len(), Vec::new());
        for (parts, summary) in parts.iter_mut().zip(summaries) {
            parts.push(summary);
        }
        written.extend(cloud);
    }
    // That of the first source, until a stage sets another (DM-39).
    let mut crs = catalog.crs().cloned();
    let mut parts = parts.into_iter();
    let mut results = Vec::new();
    for (stage, summarise) in &points.stages {
        if let Operation::SetCrs { epsg, wkt } = stage.operation() {
            let given = Crs::given(*epsg, wkt.as_deref()).map_err(|e| e.to_string())?;
            crs = given.map(|given| given.crs);
        }
        if let Some(summarise) = summarise {
            let summary = summarise.finish(parts.next().unwrap_or_default(), crs.as_ref());
            let text = to_json(&[StageResult::Summary(summary)]);
            let result: Value = serde_json::from_str(&text).unwrap();
            results.push(result[0]["summary"].clone());
        } else if writes(stage) {
            results.push(Value::Null);
        }
    }
    Ok(Run { results, written })
}
