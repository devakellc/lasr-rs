//! The same pipelines on the engine of the product, with every kind of source, chunk
//! and thread that a case asks for. In the place of a `write_las` is a stage that keeps
//! the points here; `tests/write_las` has the files.

use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lasrust_core::{AttributeId, Cell, PointCloud, ValuesMut};
use lasrust_engine::engine::{Engine, Execute, Own, Points, Settings, StageChunk, StageRun};
use lasrust_engine::output::OutputFiles;
use lasrust_engine::pipeline::{self, ConnectKey, Operation, ProductKind};
use lasrust_engine::plan;
use lasrust_engine::reads::{ReadPlan, ReadSettings};
use lasrust_engine::result::{StageResult, to_json};
use lasrust_engine::runner::{Error, Pool};
use lasrust_io::{ByteSources, Catalog, Environment, HttpSettings};
use serde_json::{Value, json};

use super::golden;
use super::pipeline::{Run, corpus, joined, writes};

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

/// Puts the value of the cell that holds a point into an attribute, or that of the
/// nearest cell with a value (D250, D287). What is asked for between the centres of cells
/// is left out.
fn cell_of_each_point(name: String, bilinear: bool) -> impl Execute {
    Points(move |chunk: &StageChunk<'_>, cloud: &mut PointCloud| {
        let window = chunk.connected_raster(ConnectKey::Connect)?;
        if bilinear {
            return Ok(());
        }
        let cells = window
            .rows()
            .flat_map(|row| window.cols().map(move |col| Cell { row, col }));
        let cells: Vec<_> = cells
            .filter_map(|cell| Some((window.centre(cell), window.value(0, cell)?)))
            .collect();
        let nearest = |x: f64, y: f64| {
            let far = |[a, b]: [f64; 2]| ((a - x).powi(2) + (b - y).powi(2), a, b);
            let nearest = cells
                .iter()
                .min_by(|a, b| far(a.0).partial_cmp(&far(b.0)).unwrap());
            nearest.unwrap().1
        };
        let of = |name: &str| {
            let mut values = vec![0.0; cloud.len()];
            let id = cloud.schema().find(name).unwrap();
            cloud.read_f64(id, 0, &mut values).unwrap();
            values
        };
        let (x, y, mut values) = (of("X"), of("Y"), of(&name));
        for ((x, y), value) in x.into_iter().zip(y).zip(&mut values) {
            let own = window.cell(x, y).and_then(|cell| window.value(0, cell));
            *value = f64::from(own.unwrap_or_else(|| nearest(x, y)));
        }
        let Some(AttributeId::Column(index)) = cloud.schema().find(&name) else {
            panic!("no column {name}");
        };
        let ValuesMut::F64(column) = cloud.values_mut(index) else {
            panic!("{name} is a double");
        };
        column.copy_from_slice(&values);
        Ok(())
    })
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
        let data = std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA");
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
        match setup.stage().operation() {
            // Until P3b-5 builds the stage: the cell of each point, for `=`.
            Operation::TransformWith {
                bilinear,
                store_in: Some(name),
                ..
            } if setup
                .connection(ConnectKey::Connect)
                .is_some_and(|c| c.kind == ProductKind::Raster) =>
            {
                Some(Own::new(cell_of_each_point(name.clone(), *bilinear)))
            }
            _ => writes(setup.stage()).then(|| Own::new(Keep(&written))),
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
