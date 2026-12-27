//! The least of an engine that the cases here need: it reads the files of a
//! pipeline of the corpus, whole or by circle or by a grid over one file, and
//! hands their points to what the product has of the point stages (ST-1 and
//! ST-3 to ST-7), in one thread.
//!
//! Each pipeline runs twice when its stages can stream: loaded, with every
//! attribute, and in batches, with the attributes alone that the descriptions
//! of its stages say it needs (6.5, EN-11). The results must be equal.
//!
//! Simplifications, which no case here sees: a by-file chunk reads its own
//! file only, so buffer points of other files, which no result counts, are not
//! read; and a point on an edge between two files is not given to one of them.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;

use lasrust_algo::attributes::{self, reads_as_0};
use lasrust_algo::removal::{compact, delete_points, mark_removed};
use lasrust_algo::{
    AttributeError, Change, Counts, Descriptors, Mask, ReaderFilter, Sample, UnreadOnce,
};
use lasrust_core::flags::BUFFERED;
use lasrust_core::{BoundingBox, Column, Crs, Grid, PointCloud, Schema, Values};
use lasrust_engine::describe::describe;
use lasrust_engine::pipeline::{self, Operation, PipelineError, Query, Stage};
use lasrust_engine::reads::Decoded;
use lasrust_engine::result::{StageResult, to_json};
use lasrust_engine::summarise::{ChunkSummary, Summarise};
use lasrust_io::las::{LasFile, Selected, Selection};
use lasrust_io::{LocalFile, Location, WarningKind};
use serde_json::Value;

use super::golden;

/// The points of a batch. Not a divisor of anything: blocks, words, chunks
/// of LAZ files.
const BATCH: u64 = 10_007;

/// A corpus case, from its JSON.
pub struct Pipeline {
    id: String,
    pipeline: pipeline::Pipeline,
    /// The attributes that read as 0, as a run warns of them (DM-6).
    pub warned: Vec<String>,
    /// While it is some, the points of buffers get other values, and the
    /// columns that did are counted.
    scrambled: Cell<Option<usize>>,
}

/// What a run gives.
pub struct Run {
    /// The element of each stage that has one in the result, `null` for a
    /// `write_las`, which writes nothing here.
    pub results: Vec<Value>,
    /// The points that reach the `write_las` of the pipeline, by chunk.
    pub written: Vec<PointCloud>,
}

/// The JSON of a case, written by lasR or by hand.
pub fn corpus(id: &str) -> PathBuf {
    let dir = if id.starts_with("hw_") {
        "tests/corpus/handwritten"
    } else {
        "tests/corpus"
    };
    golden::path(&format!("{dir}/{id}.json"))
}

/// The stages of the pipeline of a case.
pub fn stages(id: &str) -> Vec<Value> {
    golden::json(&corpus(id))["pipeline"]
        .as_array()
        .unwrap()
        .clone()
}

/// The filter of a stage of a corpus pipeline.
pub fn filter(stage: &Value) -> Vec<String> {
    match &stage["filter"] {
        Value::String(text) => vec![text.clone()],
        Value::Array(list) => list
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect(),
        _ => Vec::new(),
    }
}

/// The path of a file of a case, under `tests/data` or the data directory.
fn input(location: &Location) -> PathBuf {
    let Location::Local(name) = location else {
        panic!("{location}")
    };
    if let Ok(relative) = name.given().strip_prefix("@TESTDATA@") {
        return golden::path("tests/data").join(relative);
    }
    let relative = name.given().strip_prefix("@DATA@").unwrap();
    let data = std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA");
    PathBuf::from(data).join(relative)
}

/// What a stage does to the attributes of points of this schema, found before
/// anything is read.
pub fn plan(
    stage: &Stage,
    schema: &Schema,
    descriptors: Descriptors,
) -> Result<Change, AttributeError> {
    match stage.operation() {
        Operation::EditAttribute { attribute, .. } => {
            attributes::plan_edit(schema, attribute, stage.filter().is_empty(), descriptors)
        }
        Operation::AddAttribute(attribute) => attributes::plan_add(schema, attribute, descriptors),
        Operation::RemoveAttributes(names) => attributes::plan_remove(schema, names, descriptors),
        Operation::KeepAttributes(names) => attributes::plan_keep(schema, names, descriptors),
        Operation::AddRgb => Ok(attributes::plan_add_rgb(schema)),
        Operation::RemoveRgb => Ok(attributes::plan_remove_rgb(schema)),
        Operation::ClassifyWithIvf { .. }
        | Operation::ClassifyWithSor { .. }
        | Operation::ClassifyWithIpf { .. }
        | Operation::ClassifyWithCsf { .. }
        | Operation::ClassifyWithPtd { .. } => {
            attributes::plan_edit(schema, "Classification", false, descriptors)
        }
        Operation::Svd { features, .. } => {
            let every_point = stage.filter().is_empty();
            attributes::plan_give(schema, &features.attributes(), every_point, descriptors)
        }
        _ => Ok(Change::default()),
    }
}

/// Does a stage to the points of a chunk or a batch. A `summarise` is done by
/// the caller.
pub fn apply(stage: &Stage, cloud: &mut PointCloud) {
    let filter = stage.filter().of_stage();
    match stage.operation() {
        Operation::DeletePoints => {
            delete_points(cloud, filter.unwrap());
            compact(cloud).unwrap();
        }
        Operation::EditAttribute { attribute, value } => {
            let filter = filter.filter(|filter| !filter.is_empty());
            let mask = filter.map(|filter| filter.evaluate(cloud));
            attributes::edit_attribute(cloud, attribute, *value, mask.as_ref()).unwrap();
        }
        _ => {
            let change = plan(stage, cloud.schema(), Descriptors::AllRead).unwrap();
            change.apply(cloud).unwrap();
        }
    }
}

impl Pipeline {
    /// A pipeline that is none of the corpus; it names itself.
    pub fn of_text(text: &str) -> Result<Self, PipelineError> {
        Ok(Self {
            id: text.to_owned(),
            pipeline: pipeline::read(text.as_bytes())?.pipeline,
            warned: Vec::new(),
            scrambled: Cell::new(None),
        })
    }

    pub fn load(id: &str) -> Result<Self, PipelineError> {
        let text = std::fs::read(corpus(id)).unwrap();
        Ok(Self {
            id: id.to_owned(),
            pipeline: pipeline::read(&text)?.pipeline,
            warned: Vec::new(),
            scrambled: Cell::new(None),
        })
    }

    /// The stages after the reader and before it, without it.
    fn stages(&self) -> impl Iterator<Item = &Stage> + Clone {
        let stages = self.pipeline.stages().iter();
        stages.filter(|s| !matches!(s.operation(), Operation::Reader(_)))
    }

    /// The filter of the reader, and its queries.
    pub fn reader(&self) -> (&ReaderFilter, &[Query]) {
        let mut stages = self.pipeline.stages().iter();
        let found = stages.find_map(|stage| match stage.operation() {
            Operation::Reader(queries) => Some((stage.filter().of_reader()?, &queries[..])),
            _ => None,
        });
        found.unwrap()
    }

    /// The files of the case.
    fn open(&self) -> Result<Vec<LasFile>, String> {
        let files = self.pipeline.catalog().files.iter();
        files
            .map(|location| {
                let file = LocalFile::open(input(location)).unwrap();
                LasFile::open(Arc::new(file)).map_err(|e| e.to_string())
            })
            .collect()
    }

    /// The summaries, in order.
    pub fn run(&mut self) -> Vec<Value> {
        let run = self
            .try_run()
            .unwrap_or_else(|e| panic!("{}: {e}", self.id));
        run.results.into_iter().filter(|r| !r.is_null()).collect()
    }

    /// Runs the pipeline in every mode it has.
    pub fn try_run(&mut self) -> Result<Run, String> {
        let files = self.open()?;
        let crs = self.check(&files)?;
        let all = |_: &LasFile| Selection::all();
        let loaded = self.run_on(&files, &all, &crs, false)?;
        if describe(&self.pipeline).iter().all(|d| d.streams()) {
            let needed = |_: &LasFile| self.needed();
            let streamed = self.run_on(&files, &needed, &crs, true)?;
            assert_eq!(streamed.results, loaded.results, "{}: streamed", self.id);
            same_points(&streamed.written, &loaded.written, &self.id);
        } else {
            let needed = |_: &LasFile| self.needed();
            let pruned = self.run_on(&files, &needed, &crs, false)?;
            assert_eq!(pruned.results, loaded.results, "{}: pruned", self.id);
            same_points(&pruned.written, &loaded.written, &self.id);
        }
        Ok(loaded)
    }

    /// What is checked before reading, for the schema of each file: what each
    /// stage does to the attributes, and the CRS. Gives the CRS that each stage
    /// sees, and the attributes to warn of.
    fn check(&mut self, files: &[LasFile]) -> Result<Vec<Option<Crs>>, String> {
        let told = UnreadOnce::default();
        let mut warned = Vec::new();
        for file in files {
            let is_left =
                |w: &lasrust_io::Warning| matches!(w.kind, WarningKind::ExtraBytesNotRead { .. });
            let descriptors = if file.warnings().iter().any(is_left) {
                Descriptors::SomeLeft
            } else {
                Descriptors::AllRead
            };
            let mut schema = file.schema().clone();
            let mut unread = self.reader().0.unread(&schema);
            for stage in self.stages() {
                unread.extend(match (Summarise::of(stage), stage.filter().of_stage()) {
                    (Some(summarise), _) => summarise.unread(&schema),
                    (None, Some(filter)) => filter.unread(&schema),
                    (None, None) => Vec::new(),
                });
                let change = plan(stage, &schema, descriptors).map_err(|e| e.to_string())?;
                change.apply_to_schema(&mut schema).unwrap();
            }
            let unread = reads_as_0(unread, descriptors).map_err(|e| e.to_string())?;
            let new = unread.into_iter().filter(|u| told.first(u));
            warned.extend(new.map(|u| u.attribute));
        }
        // That of the first source (DM-39).
        let mut crs = files[0].crs().map_err(|e| e.to_string())?;
        let mut seen = Vec::new();
        for stage in self.stages() {
            if let Operation::SetCrs { epsg, wkt } = stage.operation() {
                let given = Crs::given(*epsg, wkt.as_deref()).map_err(|e| e.to_string())?;
                crs = given.map(|given| given.crs);
            }
            seen.push(crs.clone());
        }
        self.warned = warned;
        Ok(seen)
    }

    /// The attributes that a run of it decodes (EN-11).
    fn needed(&self) -> Selection {
        Decoded::of(&self.pipeline, &describe(&self.pipeline)).all
    }

    /// Runs the pipeline, loaded, with other values for the points of the
    /// buffers in what no stage uses of them ([`Decoded::in_buffer`]): the
    /// results are the same, and so are the core points that are written. How
    /// many columns got others.
    pub fn check_buffer(&mut self) -> Result<usize, String> {
        let files = self.open()?;
        let crs = self.check(&files)?;
        let all = |_: &LasFile| Selection::all();
        let plain = self.run_on(&files, &all, &crs, false)?;
        self.scrambled.set(Some(0));
        let other = self.run_on(&files, &all, &crs, false);
        let scrambled = self.scrambled.take().unwrap();
        let other = other?;
        assert_eq!(plain.results, other.results, "{}: scrambled", self.id);
        let core = |mut cloud: PointCloud| {
            let gone = Mask::from_fn(cloud.len(), |i| cloud.flags()[i] & BUFFERED != 0);
            mark_removed(&mut cloud, &gone);
            compact(&mut cloud).unwrap();
            cloud
        };
        assert_eq!(plain.written.len(), other.written.len());
        for (a, b) in plain.written.into_iter().zip(other.written) {
            assert!(core(a) == core(b), "{}: scrambled points", self.id);
        }
        Ok(scrambled)
    }

    /// Gives the points beside the core other values in what is not used of
    /// them.
    fn scramble(&self, cloud: &mut PointCloud, core: &Mask) {
        let used = Decoded::of(&self.pipeline, &describe(&self.pipeline)).in_buffer;
        let names = cloud.schema().attributes().iter();
        let mut names: Vec<String> = names.map(|a| a.name().to_owned()).collect();
        names.retain(|name| !["X", "Y", "Z"].contains(&name.as_str()));
        let flags = ["Synthetic", "Keypoint", "Withheld", "Overlap"];
        let bits = ["EdgeOfFlightline", "ScanDirectionFlag"];
        names.extend(flags.iter().chain(&bits).map(ToString::to_string));
        let buffer = Mask::from_fn(cloud.len(), |i| !core.contains(i));
        for name in names.iter().filter(|name| !used.contains(name)) {
            let planned = attributes::plan_edit(cloud.schema(), name, false, Descriptors::AllRead);
            if planned.is_ok() {
                attributes::edit_attribute(cloud, name, 1.0, Some(&buffer)).unwrap();
                self.scrambled.update(|n| n.map(|n| n + 1));
            }
        }
    }

    fn run_on(
        &self,
        files: &[LasFile],
        select: &dyn Fn(&LasFile) -> Selection,
        crs: &[Option<Crs>],
        streams: bool,
    ) -> Result<Run, String> {
        let selected: Vec<Selected> = files.iter().map(|f| f.select(&select(f))).collect();
        let summaries: Vec<Option<Summarise>> = self.stages().map(Summarise::of).collect();
        let mut parts: Vec<Vec<ChunkSummary>> = vec![Vec::new(); summaries.len()];
        let mut written = Vec::new();
        for chunk in self.chunks(files) {
            let mut counts = vec![Counts::default(); summaries.len()];
            let mut batches = Vec::new();
            let mut to_write = Vec::new();
            self.batches(&chunk, files, &selected, &mut |mut batch| {
                if !streams {
                    batches.push(batch);
                    return;
                }
                for (s, stage) in self.stages().enumerate() {
                    match &summaries[s] {
                        Some(summarise) => counts[s].add(&summarise.batch(&batch)),
                        None if writes(stage) => to_write.push(batch.clone()),
                        None => apply(stage, &mut batch),
                    }
                }
            })?;
            if streams {
                written.extend(joined(to_write));
                for (s, counts) in counts.into_iter().enumerate() {
                    if let Some(summarise) = &summaries[s] {
                        parts[s].push(summarise.counted(counts, chunk.area));
                    }
                }
                continue;
            }
            let Some(mut cloud) = joined(batches) else {
                for (s, summarise) in summaries.iter().enumerate() {
                    let none = |s: &Summarise| s.counted(Counts::default(), chunk.area);
                    parts[s].extend(summarise.as_ref().map(none));
                }
                continue;
            };
            let mut sample = Sample::new();
            for (s, stage) in self.stages().enumerate() {
                match &summaries[s] {
                    Some(summarise) => {
                        parts[s].push(summarise.chunk(&cloud, chunk.area, &mut sample));
                    }
                    None if writes(stage) => written.push(cloud.clone()),
                    None => apply(stage, &mut cloud),
                }
            }
        }
        let mut results = Vec::new();
        for (((stage, summarise), parts), crs) in self.stages().zip(&summaries).zip(parts).zip(crs)
        {
            if let Some(summarise) = summarise {
                let summary = summarise.finish(parts, crs.as_ref());
                let text = to_json(&[StageResult::Summary(summary)]);
                let result: Value = serde_json::from_str(&text).unwrap();
                results.push(result[0]["summary"].clone());
            } else if writes(stage) {
                results.push(Value::Null);
            }
        }
        Ok(Run { results, written })
    }

    /// The points of a chunk that the reader keeps, by batches: those of the
    /// buffer are marked.
    fn batches(
        &self,
        chunk: &Chunk,
        files: &[LasFile],
        selected: &[Selected],
        take: &mut dyn FnMut(PointCloud),
    ) -> Result<(), String> {
        let (reader, _) = self.reader();
        let mut head = reader.start_head();
        for &file in &chunk.files {
            let count = files[file].point_count();
            let mut first = 0;
            while first < count && !head.is_done() {
                let last = count.min(first + BATCH);
                let batch = files[file].read(first..last, &selected[file]);
                let mut batch = batch.map_err(|e| e.to_string())?;
                let (core, read) = chunk.region.masks(&batch);
                if self.scrambled.get().is_some() {
                    self.scramble(&mut batch, &core);
                }
                let mut kept = reader.evaluate(&batch, first);
                kept.and(&read);
                head.take(&mut kept);
                let gone = Mask::from_fn(batch.len(), |i| !kept.contains(i));
                for (i, flags) in batch.flags_mut().iter_mut().enumerate() {
                    *flags |= if core.contains(i) { 0 } else { BUFFERED };
                }
                mark_removed(&mut batch, &gone);
                compact(&mut batch).unwrap();
                take(batch);
                first = last;
            }
        }
        Ok(())
    }

    fn chunks(&self, files: &[LasFile]) -> Vec<Chunk> {
        let all: Vec<usize> = (0..files.len()).collect();
        let (_, queries) = self.reader();
        let catalog = self.pipeline.catalog();
        if !queries.is_empty() {
            let of = |query: &Query| {
                let &Query::Circle { x, y, radius } = query else {
                    panic!("{}: rectangles", self.id)
                };
                Chunk {
                    files: all.clone(),
                    region: Region::Circle([x, y, radius], catalog.buffer),
                    area: std::f64::consts::PI * radius * radius,
                }
            };
            // A query that meets no source gives no chunk.
            let meets = |query: &&Query| {
                let &&Query::Circle { x, y, radius } = query else {
                    return true;
                };
                files.iter().any(|file| {
                    let [xmin, xmax, ymin, ymax] = bounds(file);
                    let nearest = [x.clamp(xmin, xmax) - x, y.clamp(ymin, ymax) - y];
                    nearest[0].hypot(nearest[1]) <= radius + catalog.buffer
                })
            };
            return queries.iter().filter(meets).map(of).collect();
        }
        if catalog.chunk == 0.0 {
            let by_file = |i: usize| {
                let [xmin, xmax, ymin, ymax] = bounds(&files[i]);
                Chunk {
                    files: vec![i],
                    region: Region::File,
                    area: (xmax - xmin) * (ymax - ymin),
                }
            };
            return all.into_iter().map(by_file).collect();
        }
        // By grid (DM-18), for one file: every square holds some of it.
        let [file] = files else {
            panic!("a grid of several files")
        };
        let [xmin, xmax, ymin, ymax] = bounds(file);
        let bounds = BoundingBox::new(xmin, ymin, xmax, ymax).unwrap();
        let grid = Grid::aligned(&bounds, catalog.chunk).unwrap();
        (0..grid.nrows() * grid.ncols())
            .map(|cell| {
                let west = grid.xmin() + f64::from(cell % grid.ncols()) * catalog.chunk;
                let north = grid.ymax() - f64::from(cell / grid.ncols()) * catalog.chunk;
                // Clipped to the box of the catalog.
                let width = (west + catalog.chunk).min(xmax) - west.max(xmin);
                let height = north.min(ymax) - (north - catalog.chunk).max(ymin);
                Chunk {
                    files: all.clone(),
                    region: Region::Cell(grid, cell),
                    area: width * height,
                }
            })
            .collect()
    }
}

/// Whether a stage is a `write_las`, of which no pipeline here has two.
pub fn writes(stage: &Stage) -> bool {
    matches!(stage.operation(), Operation::WriteLas { .. })
}

pub fn same_points(found: &[PointCloud], expected: &[PointCloud], id: &str) {
    assert_eq!(found.len(), expected.len(), "{id}: chunks");
    for (found, expected) in found.iter().zip(expected) {
        assert!(found == expected, "{id}: other points");
    }
}

/// The points of several clouds as one; `None` without cloud.
pub fn joined(clouds: Vec<PointCloud>) -> Option<PointCloud> {
    let mut clouds = clouds.into_iter();
    let mut first = clouds.next()?;
    let rest: Vec<PointCloud> = clouds.collect();
    assert!(rest.iter().all(|cloud| cloud.schema() == first.schema()));
    let mut flags = first.flags().to_vec();
    rest.iter().for_each(|c| flags.extend(c.flags()));
    let mut place = 0;
    let join = |column: Column| -> Column {
        let others = rest.iter().map(|cloud| cloud.columns()[place].values());
        macro_rules! join {
            ($($variant:ident),*) => {
                match column.values() {
                    $(Values::$variant(v) => {
                        let mut all = v.to_vec();
                        for other in others {
                            let Values::$variant(other) = other else {
                                unreachable!()
                            };
                            all.extend_from_slice(other);
                        }
                        Column::from(all)
                    })*
                    Values::Bytes { width, data } => {
                        let mut all = data.to_vec();
                        for other in others {
                            let Values::Bytes { data, .. } = other else {
                                unreachable!()
                            };
                            all.extend_from_slice(data);
                        }
                        Column::from_bytes(width, all).unwrap()
                    }
                }
            };
        }
        let column = join!(U8, I8, U16, I16, U32, I32, U64, I64, F32, F64);
        place += 1;
        column
    };
    first.replace_columns(flags, join).unwrap();
    Some(first)
}

/// The box of the points of a file, from its header.
fn bounds(file: &LasFile) -> [f64; 4] {
    let [xmin, ymin, _, xmax, ymax, _] = file.header().bounds();
    [xmin, xmax, ymin, ymax]
}

struct Chunk {
    /// The sources it reads, in reading order (FX-16).
    files: Vec<usize>,
    region: Region,
    /// Of its core region.
    area: f64,
}

enum Region {
    /// The whole of its file.
    File,
    /// A disc, and the width of its buffer.
    Circle([f64; 3], f64),
    /// A cell of a grid, by its index row by row.
    Cell(Grid, u32),
}

impl Region {
    /// The core points of the chunk among those of a cloud, and those it
    /// reads.
    fn masks(&self, cloud: &PointCloud) -> (Mask, Mask) {
        let [sx, sy, _] = cloud.schema().coordinates();
        let at = |i: usize| (sx.coordinate(cloud.x()[i]), sy.coordinate(cloud.y()[i]));
        let of = |keep: &dyn Fn(f64, f64) -> bool| {
            Mask::from_fn(cloud.len(), |i| {
                let (x, y) = at(i);
                keep(x, y)
            })
        };
        match self {
            Self::File => (Mask::all(cloud.len()), Mask::all(cloud.len())),
            Self::Circle([cx, cy, r], buffer) => {
                let within =
                    |r: f64| of(&|x, y| (x - cx) * (x - cx) + (y - cy) * (y - cy) <= r * r);
                (within(*r), within(r + buffer))
            }
            Self::Cell(grid, cell) => {
                let core = of(&|x, y| {
                    let c = grid.cell(x, y).unwrap();
                    c.row * grid.ncols() + c.col == *cell
                });
                (core.clone(), core)
            }
        }
    }
}
