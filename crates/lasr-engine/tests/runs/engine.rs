//! A pipeline with what a run of it needs, and stages that keep what they get.

use std::num::NonZeroUsize;

use lasr_core::{PointCloud, Values};
use lasr_engine::pipeline::{self, Pipeline};
use lasr_engine::plan::Split;
use lasr_engine::reads::{ReadPlan, ReadSettings};
use lasr_engine::run::{RunOutcome, RunSettings, RunningChunk, Stages, run};
use lasr_engine::runner::{Error, Pool, Runner};
use lasr_io::{ByteSources, Catalog};
use serde_json::{Value, json};

use super::made::byte_sources;

/// A pipeline over files: the arguments of the catalog and of the reader, and
/// the stages after it.
pub fn pipeline(files: &[String], catalog: &Value, reader: &Value, stages: &Value) -> Pipeline {
    let mut all = vec![
        json!({"algoname": "build_catalog", "files": files}),
        json!({"algoname": "reader"}),
    ];
    for (stage, arguments) in all.iter_mut().zip([catalog, reader]) {
        let arguments = arguments.as_object().unwrap().clone();
        stage.as_object_mut().unwrap().extend(arguments);
    }
    all.extend(stages.as_array().unwrap().iter().cloned());
    let text = json!({"pipeline": all}).to_string();
    let read = pipeline::read(text.as_bytes());
    read.unwrap_or_else(|e| panic!("{e}: {text}")).pipeline
}

/// What a plan is made of.
pub struct Input {
    pub pipeline: Pipeline,
    pub catalog: Catalog,
    pub sources: ByteSources,
    pub settings: ReadSettings,
}

impl Input {
    pub fn of(pipeline: Pipeline) -> Self {
        Self::with(pipeline, byte_sources())
    }

    pub fn with(pipeline: Pipeline, sources: ByteSources) -> Self {
        let catalog = Catalog::build(&pipeline.catalog().files, &sources);
        Self::made(pipeline, catalog.unwrap_or_else(|e| panic!("{e}")), sources)
    }

    pub fn made(pipeline: Pipeline, catalog: Catalog, sources: ByteSources) -> Self {
        Self {
            catalog,
            pipeline,
            sources,
            settings: ReadSettings::default(),
        }
    }

    pub fn split_at(mut self, target: u64) -> Self {
        self.settings.split = Split {
            target,
            max_depth: 8,
        };
        self
    }

    /// The n of `head n`.
    pub fn pipeline_head(&self) -> Option<u64> {
        let mut stages = self.pipeline.stages().iter();
        let head = stages.find_map(|s| s.filter().of_reader()?.head());
        head.map(Into::into)
    }

    pub fn plan(&self) -> ReadPlan<'_> {
        let (catalog, sources) = (&self.catalog, &self.sources);
        let plan = ReadPlan::new(&self.pipeline, catalog, sources, self.settings, &[]);
        plan.unwrap_or_else(|e| panic!("{e}"))
    }
}

pub fn pool(threads: usize) -> Pool {
    Pool::separate(NonZeroUsize::new(threads).unwrap()).unwrap()
}

/// Stages that keep the points of each chunk, by batch.
pub struct Keep;

impl Stages for Keep {
    type State = Vec<(u64, PointCloud)>;
    type Part = (u64, PointCloud);
    type Output = Vec<(u64, PointCloud)>;

    fn begin(&self, _: &RunningChunk<'_>) -> Result<Self::State, Error> {
        Ok(Vec::new())
    }

    fn points(
        &self,
        chunk: &RunningChunk<'_>,
        batch: u64,
        points: PointCloud,
    ) -> Result<Self::Part, Error> {
        assert!(!points.is_empty(), "a batch without points");
        assert_eq!(points.schema(), &**chunk.schema().unwrap());
        Ok((batch, points))
    }

    fn take(
        &self,
        _: &RunningChunk<'_>,
        state: &mut Self::State,
        part: Self::Part,
    ) -> Result<(), Error> {
        state.push(part);
        Ok(())
    }

    fn end(&self, _: &RunningChunk<'_>, state: Self::State) -> Result<Self::Output, Error> {
        Ok(state)
    }
}

/// Runs a plan with much memory.
pub fn keep(
    plan: &ReadPlan<'_>,
    pool: &Pool,
    settings: RunSettings,
) -> RunOutcome<Vec<(u64, PointCloud)>> {
    run(plan, &Runner::new(pool, 1 << 34), settings, &[], &Keep)
}

/// A point: the bits of each attribute, then its flags.
pub type Row = Vec<u64>;

/// The points of a cloud.
pub fn rows(cloud: &PointCloud) -> Vec<Row> {
    let mut rows: Vec<Row> = vec![Vec::new(); cloud.len()];
    for column in cloud.columns() {
        macro_rules! bits {
            ($($variant:ident $of:expr),*) => {
                match column.values() {
                    $(Values::$variant(v) => {
                        for (row, v) in rows.iter_mut().zip(v) {
                            row.push($of(*v));
                        }
                    })*
                    Values::Bytes { width, data } => {
                        let parts = data.chunks(width.get().into());
                        for (row, v) in rows.iter_mut().zip(parts) {
                            row.extend(v.iter().map(|b| u64::from(*b)));
                        }
                    }
                }
            };
        }
        bits!(
            U8 u64::from, I8 |v| v as u64, U16 u64::from, I16 |v| v as u64, U32 u64::from,
            I32 |v| v as u64, U64 u64::from, I64 |v| v as u64,
            F32 |v: f32| u64::from(v.to_bits()), F64 f64::to_bits
        );
    }
    for (row, flags) in rows.iter_mut().zip(cloud.flags()) {
        row.push(u64::from(*flags));
    }
    rows
}
