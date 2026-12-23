//! What a pipeline of `build_catalog`, `reader` and `summarise` gives, for
//! the tests: chunks, the filter of the reader, and the counts, histograms
//! and metrics of each `summarise` (ST-3).
//!
//! Simplifications, which no case here sees: a by-file chunk reads its own
//! file only, so buffer points of other files, which `summarise` does not
//! count, are not read; and a file is read whole.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use lasr_algo::{Mask, MetricSet, ReaderFilter, Sample, StageFilter, UnreadOnce};
use lasr_core::{BoundingBox, Grid, PointCloud};
use lasr_io::LocalFile;
use lasr_io::las::{LasFile, Selection};
use serde_json::{Value, json};

use super::golden;

/// The points of a batch. Not a divisor of anything: blocks, words, chunks
/// of LAZ files.
const BATCH: u64 = 10_007;

/// A corpus case, from its JSON.
pub struct Pipeline {
    /// As the corpus names them, with placeholders: a case is refused, or its
    /// filters looked at, without the data directory.
    files: Vec<String>,
    pub reader: ReaderFilter,
    /// The attributes that read as 0, as a run warns of them (DM-6).
    pub warned: Vec<String>,
    stages: Vec<Stage>,
    buffer: f64,
    chunk: f64,
    /// Centre and radius.
    circles: Vec<[f64; 3]>,
}

struct Stage {
    filter: StageFilter,
    metrics: MetricSet,
    /// The metrics as the pipeline names them.
    names: Vec<String>,
    zwbin: f64,
    iwbin: f64,
}

fn strings(value: &Value) -> Vec<String> {
    let list = value.as_array().map(Vec::as_slice).unwrap_or_default();
    list.iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

/// The stages of the pipeline of a case.
pub fn stages(id: &str) -> Vec<Value> {
    let corpus = golden::json(&golden::path(&format!("tests/corpus/{id}.json")));
    corpus["pipeline"].as_array().unwrap().clone()
}

/// The path of a file of a case, under `tests/data` or the data directory.
fn input(name: &str) -> PathBuf {
    if let Some(relative) = name.strip_prefix("@TESTDATA@/") {
        return golden::path(&format!("tests/data/{relative}"));
    }
    let relative = name.strip_prefix("@DATA@/").unwrap();
    let data = std::env::var_os("LASR_RS_DATA").expect("LASR_RS_DATA");
    relative
        .split('/')
        .fold(data.into(), |p: PathBuf, part| p.join(part))
}

/// The filter of a stage of a corpus pipeline.
pub fn filter(stage: &Value) -> Vec<String> {
    strings(&stage["filter"])
}

impl Pipeline {
    pub fn load(id: &str) -> Result<Self, lasr_algo::Error> {
        let mut pipeline = Self {
            files: Vec::new(),
            reader: ReaderFilter::default(),
            warned: Vec::new(),
            stages: Vec::new(),
            buffer: 0.0,
            chunk: 0.0,
            circles: Vec::new(),
        };
        for stage in stages(id) {
            let numbers = |key: &str| -> Vec<f64> {
                let list = stage[key].as_array().map(Vec::as_slice).unwrap_or_default();
                list.iter().map(|v| v.as_f64().unwrap()).collect()
            };
            match stage["algoname"].as_str().unwrap() {
                "build_catalog" => {
                    pipeline.files = strings(&stage["files"]);
                    pipeline.buffer = stage["buffer"].as_f64().unwrap();
                    pipeline.chunk = stage["chunk"].as_f64().unwrap();
                }
                "reader" => {
                    pipeline.reader = ReaderFilter::parse(&filter(&stage))?;
                    let (x, y, r) = (numbers("xcenter"), numbers("ycenter"), numbers("radius"));
                    pipeline.circles = (0..r.len()).map(|i| [x[i], y[i], r[i]]).collect();
                    assert!(stage["xmin"].is_null(), "{id}: rectangles");
                }
                "summarise" => {
                    let names = strings(&stage["metrics"]);
                    pipeline.stages.push(Stage {
                        filter: StageFilter::parse(&filter(&stage))?,
                        metrics: MetricSet::parse(&names)?,
                        names,
                        zwbin: stage["zwbin"].as_f64().unwrap(),
                        iwbin: stage["iwbin"].as_f64().unwrap(),
                    });
                }
                other => panic!("{id}: {other}"),
            }
        }
        Ok(pipeline)
    }

    /// One result per `summarise`: the fields of ST-3 that do not need the
    /// bounds of chunks or a CRS.
    pub fn run(&mut self) -> Vec<Value> {
        let files: Vec<LasFile> = self
            .files
            .iter()
            .map(|name| LasFile::open(Arc::new(LocalFile::open(input(name)).unwrap())).unwrap())
            .collect();
        self.run_on(&files)
    }

    /// As [`run`](Self::run), on these files.
    pub fn run_on(&mut self, files: &[LasFile]) -> Vec<Value> {
        let mut results: Vec<Summary> = self.stages.iter().map(|_| Summary::default()).collect();
        let told = UnreadOnce::default();
        let mut warned = Vec::new();
        for chunk in self.chunks(files) {
            let mut head = self.reader.start_head();
            let mut samples: Vec<Vec<Sample>> = self
                .stages
                .iter()
                .map(|s| vec![Sample::new(); s.names.len()])
                .collect();
            // The metrics of a chunk of one batch, computed together.
            let mut whole: Vec<Vec<Vec<Option<f32>>>> = vec![Vec::new(); self.stages.len()];
            for &file in &chunk.files {
                let selected = files[file].select(&Selection::all());
                let count = files[file].point_count();
                let unread = self.reader.unread(selected.schema()).into_iter();
                let of_stages = self.stages.iter().flat_map(|s| {
                    let metrics = s.metrics.unread(selected.schema());
                    s.filter
                        .unread(selected.schema())
                        .into_iter()
                        .chain(metrics)
                });
                warned.extend(
                    unread
                        .chain(of_stages)
                        .filter(|u| told.first(u))
                        .map(|u| u.attribute),
                );
                let mut first = 0;
                while first < count && !head.is_done() {
                    let last = count.min(first + BATCH);
                    let batch = files[file].read(first..last, &selected).unwrap();
                    let mut kept = self.reader.evaluate(&batch, first);
                    // The attributes that a filter names are all it reads.
                    if count <= BATCH {
                        let read = |names: Vec<String>| {
                            let named = files[file].select(&Selection::of(names));
                            files[file].read(first..last, &named).unwrap()
                        };
                        let narrow = read(self.reader.attributes());
                        assert_eq!(self.reader.evaluate(&narrow, first), kept);
                        for stage in &self.stages {
                            let narrow = read(stage.filter.attributes());
                            let whole = stage.filter.evaluate(&batch);
                            assert_eq!(stage.filter.evaluate(&narrow), whole);
                        }
                    }
                    let (core, read) = chunk.region.masks(&batch);
                    kept.and(&read);
                    head.take(&mut kept);
                    kept.and(&core);
                    for (s, stage) in self.stages.iter().enumerate() {
                        let mut mask = stage.filter.evaluate(&batch);
                        mask.and(&kept);
                        results[s].add(&batch, &mask, stage);
                        for (metric, sample) in stage.metrics.metrics().iter().zip(&mut samples[s])
                        {
                            sample.extend(&batch, metric.operand(), &mask);
                        }
                        if count <= BATCH {
                            let lent = &mut Sample::new();
                            whole[s].push(stage.metrics.evaluate(&batch, &mask, lent));
                        }
                    }
                    first = last;
                }
            }
            for (s, stage) in self.stages.iter().enumerate() {
                let metrics = stage.metrics.metrics().iter().zip(&mut samples[s]);
                let row: Vec<Option<f32>> =
                    metrics.map(|(m, v)| v.evaluate(m.function())).collect();
                if let [together] = &whole[s][..] {
                    assert_eq!(&row, together, "metrics one by one and together");
                }
                results[s].rows.push(row);
            }
        }
        self.warned = warned;
        let named = results.iter().zip(&self.stages);
        named.map(|(summary, stage)| summary.json(stage)).collect()
    }

    fn chunks(&self, files: &[LasFile]) -> Vec<Chunk> {
        let all: Vec<usize> = (0..files.len()).collect();
        if !self.circles.is_empty() {
            let circle = |&circle: &[f64; 3]| Chunk {
                files: all.clone(),
                region: Region::Circle(circle, self.buffer),
            };
            return self.circles.iter().map(circle).collect();
        }
        if self.chunk == 0.0 {
            let by_file = |i| Chunk {
                files: vec![i],
                region: Region::File,
            };
            return all.into_iter().map(by_file).collect();
        }
        // By grid (DM-18), for one file: every square holds some of it.
        let [file] = files else {
            panic!("a grid of several files")
        };
        let [xmin, xmax, ymin, ymax] = bounds(file);
        let bounds = BoundingBox::new(xmin, ymin, xmax, ymax).unwrap();
        let grid = Grid::aligned(&bounds, self.chunk).unwrap();
        (0..grid.nrows() * grid.ncols())
            .map(|cell| Chunk {
                files: all.clone(),
                region: Region::Cell(grid, cell),
            })
            .collect()
    }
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

/// What a `summarise` counts.
#[derive(Default)]
struct Summary {
    npoints: u64,
    nsingle: u64,
    nwithheld: u64,
    nsynthetic: u64,
    per_return: BTreeMap<i64, u64>,
    per_class: BTreeMap<i64, u64>,
    z: BTreeMap<i64, u64>,
    intensity: BTreeMap<i64, u64>,
    /// The metrics of each chunk.
    rows: Vec<Vec<Option<f32>>>,
}

impl Summary {
    fn add(&mut self, cloud: &PointCloud, mask: &Mask, stage: &Stage) {
        let values = |name: &str| -> Vec<f64> {
            let mut all = vec![0.0; cloud.len()];
            if let Some(id) = cloud.schema().find(name) {
                cloud.read_f64(id, 0, &mut all).unwrap();
            }
            mask.iter().map(|i| all[i]).collect()
        };
        let ones = |name: &str| values(name).iter().filter(|&&v| v == 1.0).count() as u64;
        let bins = |map: &mut BTreeMap<i64, u64>, values: Vec<f64>, width: f64| {
            for v in values {
                *map.entry((v / width).floor() as i64).or_default() += 1;
            }
        };
        self.npoints += mask.count() as u64;
        self.nsingle += ones("NumberOfReturns");
        self.nwithheld += ones("Withheld");
        self.nsynthetic += ones("Synthetic");
        bins(&mut self.per_return, values("ReturnNumber"), 1.0);
        bins(&mut self.per_class, values("Classification"), 1.0);
        bins(&mut self.z, values("Z"), stage.zwbin);
        bins(&mut self.intensity, values("Intensity"), stage.iwbin);
    }

    /// As ST-3 and FX-12 write it.
    fn json(&self, stage: &Stage) -> Value {
        let pairs = |map: &BTreeMap<i64, u64>| -> Value {
            map.iter().map(|(key, count)| json!([key, count])).collect()
        };
        let histogram = |map: &BTreeMap<i64, u64>| -> Value {
            map.iter()
                .map(|(bin, count)| json!({"bin": bin, "count": count}))
                .collect()
        };
        let mut summary = json!({
            "npoints": self.npoints,
            "nsingle": self.nsingle,
            "nwithheld": self.nwithheld,
            "nsynthetic": self.nsynthetic,
            "npoints_per_return": pairs(&self.per_return),
            "npoints_per_class": pairs(&self.per_class),
            "z_histogram": histogram(&self.z),
            "i_histogram": histogram(&self.intensity),
        });
        if !stage.names.is_empty() {
            let column = |i: usize| -> Value {
                let values = self.rows.iter().map(|row| row[i]);
                values.map(|v| json!(v.map(f64::from))).collect()
            };
            let names = stage.names.iter().enumerate();
            let metrics: serde_json::Map<_, _> =
                names.map(|(i, name)| (name.clone(), column(i))).collect();
            summary["metrics"] = metrics.into();
        }
        summary
    }
}
