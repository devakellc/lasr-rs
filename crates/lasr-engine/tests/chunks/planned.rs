//! Points read by a read plan: the units that it chooses for a chunk hold every
//! point that the chunk keeps, and each is decoded no more often than it says.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use lasr_core::PointCloud;
use lasr_engine::pipeline::{self, Pipeline};
use lasr_engine::plan::{Chunk, Place, Split};
use lasr_engine::reads::{
    ReadError, ReadPlan, ReadSettings, ReadUnit, Reader, StoredBox, UnitId, Whole, WindowLimits,
};
use lasr_io::las::{Selection, UnitCursor};
use lasr_io::{ByteSources, Catalog};
use serde_json::{Value, json};

use super::bytes;
use super::corpus::{document, golden_counts};
use super::made::{Cube, KINDS, Kind, byte_sources, directory, write};

/// A pipeline over files: the arguments of the catalog and of the reader, and
/// the stages after it.
pub fn pipeline(files: &[PathBuf], catalog: Value, reader: Value, stages: Value) -> Pipeline {
    let files: Vec<&str> = files.iter().map(|f| f.to_str().unwrap()).collect();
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
    pipeline::read(text.as_bytes()).unwrap().pipeline
}

/// What a plan is made of.
pub struct Run {
    pub pipeline: Pipeline,
    pub catalog: Catalog,
    pub sources: ByteSources,
    pub settings: ReadSettings,
}

impl Run {
    pub fn of(pipeline: Pipeline) -> Self {
        Self::try_of(pipeline).unwrap_or_else(|e| panic!("{e}"))
    }

    pub fn try_of(pipeline: Pipeline) -> Result<Self, lasr_io::Error> {
        let sources = byte_sources();
        let catalog = Catalog::build(&pipeline.catalog().files, &sources)?;
        Ok(Self {
            pipeline,
            catalog,
            sources,
            settings: ReadSettings::default(),
        })
    }

    pub fn split_at(mut self, target: u64) -> Self {
        self.settings.split = Split {
            target,
            max_depth: 8,
        };
        self
    }

    pub fn try_plan(&self) -> Result<ReadPlan<'_>, ReadError> {
        ReadPlan::new(
            &self.pipeline,
            &self.catalog,
            &self.sources,
            self.settings,
            &[],
        )
    }

    pub fn plan(&self) -> ReadPlan<'_> {
        self.try_plan().unwrap_or_else(|e| panic!("{e}"))
    }
}

/// Reads units, as an engine would: each once, and kept.
pub struct Units<'p, 'c> {
    plan: &'p ReadPlan<'c>,
    sources: &'c ByteSources,
    kept: HashMap<(usize, UnitId, usize), Rc<PointCloud>>,
    /// Whether the boxes of the pieces are learned.
    learns: bool,
    /// How many units were decoded.
    pub decoded: usize,
}

impl<'p, 'c> Units<'p, 'c> {
    pub fn new(run: &'c Run, plan: &'p ReadPlan<'c>, learns: bool) -> Self {
        Self {
            plan,
            sources: &run.sources,
            kept: HashMap::new(),
            learns,
            decoded: 0,
        }
    }

    /// The points of the units of a chunk, by its sources, each with whether the
    /// plan says that it may hold core points.
    pub fn read(&mut self, chunk: &Chunk) -> Vec<Vec<(bool, Rc<PointCloud>)>> {
        let all = Selection::all();
        let reads = self.plan.units(chunk).unwrap_or_else(|e| panic!("{e}"));
        let mut found = Vec::new();
        for (source, units) in chunk.sources().iter().zip(&reads.sources) {
            let open = self.plan.source(source.index).unwrap();
            let mut clouds = Vec::new();
            let mut estimated = 0;
            for unit in &units.units {
                estimated += unit.unit.points();
                // The candidates of each chunk are others.
                let of_chunk = match &unit.unit {
                    ReadUnit::Candidates { .. } => chunk.place() + 1,
                    _ => 0,
                };
                let key = (source.index, unit.unit.id(), of_chunk);
                if let Some(cloud) = self.kept.get(&key) {
                    clouds.push((unit.core, Rc::clone(cloud)));
                    continue;
                }
                let cloud = match (open.reader(), &unit.unit) {
                    (Reader::Plain(plain), ReadUnit::Piece(piece)) => {
                        let file = plain.file();
                        let selected = file.select(&all);
                        let cloud = match piece.units(file).unwrap() {
                            [] => file.read(piece.records(), &selected).unwrap(),
                            of if piece.is_sequential() => {
                                let mut cursor = UnitCursor::new(
                                    Arc::clone(file),
                                    &of[0],
                                    selected.into(),
                                    1 << 20,
                                )
                                .unwrap();
                                let cloud = cursor.next_batch().unwrap().unwrap().points;
                                assert!(cursor.next_batch().unwrap().is_none());
                                cloud
                            }
                            of => {
                                let bytes = file.source().read(piece.bytes()).unwrap();
                                file.decode_units(of, &bytes, &selected).unwrap()
                            }
                        };
                        // Pieces that an index chose hold what it says.
                        if let Some(candidates) = &units.candidates {
                            let records = [piece.records()];
                            file.check_candidates(&records, &cloud, candidates).unwrap();
                        }
                        if self.learns {
                            let found = StoredBox::of(&cloud);
                            plain.boxes().learn(&piece.records(), found);
                        }
                        cloud
                    }
                    (Reader::Plain(plain), ReadUnit::Candidates { read, .. }) => {
                        let file = plain.file();
                        let candidates = units.candidates.as_ref().unwrap();
                        let selected = file.select(&all);
                        file.read_candidates(read, candidates, &selected).unwrap()
                    }
                    (Reader::Copc(file), ReadUnit::Node(node)) => {
                        file.read(node, &file.las().select(&all)).unwrap()
                    }
                    (Reader::Ept(dataset), ReadUnit::Tile(node)) => {
                        let mut tiles = dataset.tiles(self.sources, &[*node]).unwrap();
                        let tile = tiles.next().unwrap().unwrap().open().unwrap().unwrap();
                        tile.read_whole(&all).unwrap().unwrap()
                    }
                    (_, unit) => panic!("{unit:?} of another reader"),
                };
                self.decoded += 1;
                let cloud = Rc::new(cloud);
                self.kept.insert(key, Rc::clone(&cloud));
                clouds.push((unit.core, cloud));
            }
            assert_eq!(units.estimate.decoded, estimated);
            found.push(clouds);
        }
        found
    }
}

/// The numbers of core and buffer points of each chunk, by its sources, with
/// the points of the units of the plan.
pub fn counts(units: &mut Units<'_, '_>) -> Vec<Vec<[usize; 2]>> {
    let plan = units.plan;
    let mut places = Vec::new();
    let of_chunk = |chunk: Chunk| {
        let read = units.read(&chunk);
        let sources = chunk.sources().iter().zip(read);
        let of_source = sources.map(|(source, clouds)| {
            let open = plan.source(source.index).unwrap();
            let [x, y, _] = open.schema().coordinates();
            let test = chunk.test(source.index, [x, y]);
            let mut count = [0; 2];
            for (may_be_core, cloud) in clouds {
                test.places(cloud.x(), cloud.y(), &mut places);
                let of = |place| places.iter().filter(|p| **p == place).count();
                let core = of(Place::Core);
                assert!(
                    may_be_core || core == 0,
                    "a unit of the buffer has {core} core points"
                );
                count[0] += core;
                count[1] += of(Place::Buffer);
            }
            count
        });
        of_source.collect()
    };
    plan.chunks().iter().map(of_chunk).collect()
}

/// The core points of the chunks of a case.
fn core_of(id: &str) -> Vec<usize> {
    let run = Run::of(document(id));
    let plan = run.plan();
    let of_chunk = |sources: Vec<[usize; 2]>| sources.iter().map(|c| c[0]).sum();
    let counts = counts(&mut Units::new(&run, &plan, true));
    counts.into_iter().map(of_chunk).collect()
}

/// The cases of the row P2a-3, whose units the plan chooses. What the numbers
/// are is explained in `corpus`.
#[test]
fn the_cases_of_the_small_fixtures() {
    for (id, expected) in [
        ("summarise_copc_chunks", None),
        ("summarise_copc_buffer", None),
        ("summarise_scales_chunks", Some(vec![13, 30, 12])),
        ("summarise_scales_y_chunks", Some(vec![11, 30, 14])),
        ("summarise_l_shape_chunks", Some(vec![64, 65, 1, 66])),
        ("summarise_stale_bounds_chunks", Some(vec![33, 27, 21, 19])),
        ("summarise_strays_chunks", Some(vec![16, 18])),
        ("summarise_edges_tiles", Some(vec![113, 112])),
        ("summarise_edges_vpc", Some(vec![113, 112])),
        ("summarise_overlapping_files", Some(vec![100; 11])),
    ] {
        let expected = expected.unwrap_or_else(|| golden_counts(id));
        assert_eq!(core_of(id), expected, "{id}");
    }
    for id in ["summarise_ept_chunks", "summarise_ept_buffer"] {
        assert_eq!(core_of(id).iter().sum::<usize>(), 73_403, "{id}");
    }
}

#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_the_cases() {
    for id in [
        "reader_circles",
        "reader_circles_covering",
        "query_circle_two_tiles",
        "query_rectangle_two_tiles",
        "processing_noprocess",
    ] {
        // Those that write points are counted by the chunk level (`corpus`).
        let summary = counts_of_lasr(id);
        assert_eq!(core_of(id), summary, "{id}");
    }
    let id = "hw_reader_circles_and_rectangles";
    assert_eq!(core_of(id), [1108, 67, 317, 654], "{id}");
    let grid = core_of("summarise_grid_chunks");
    let of_lasr = golden_counts("summarise_grid_chunks");
    // 102 points on chunk lines, which lasR counts twice (V1).
    assert_eq!(
        grid.iter().sum::<usize>() + 102,
        of_lasr.iter().sum::<usize>()
    );
}

/// The chunks that `stop_if` lets through are those that lasR counted (EN-47).
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_stopped_chunks() {
    for id in ["stop_if_chunk_id_below", "stop_if_outside"] {
        let run = Run::of(document(id));
        let plan = run.plan();
        let read: Vec<bool> = plan.chunks().iter().map(|c| plan.reads(&c)).collect();
        let counts = counts_of_lasr(id);
        assert!(counts.len() < read.len(), "{id}");
        assert_eq!(read.iter().filter(|r| **r).count(), counts.len(), "{id}");
        let counted = plan.chunks().iter().filter(|c| plan.reads(c));
        let mut units = Units::new(&run, &plan, true);
        let read: Vec<usize> = counted
            .map(|chunk| {
                units
                    .read(&chunk)
                    .iter()
                    .flatten()
                    .map(|(_, c)| c.len())
                    .sum()
            })
            .collect();
        assert_eq!(read, counts, "{id}");
    }
}

/// The counts of the first summary of a case.
fn counts_of_lasr(id: &str) -> Vec<usize> {
    let result = super::golden::Manifest::load().case(id).result();
    let mut summaries = result.as_array().unwrap().iter();
    let summary = summaries.find_map(|r| r.get("summary")).unwrap();
    let row = summary["metrics"]["count"].as_array().unwrap();
    row.iter().map(|v| v.as_f64().unwrap() as usize).collect()
}

/// What each chunk keeps of the units that the plan chose, against what it keeps
/// of all points of its sources: for every kind of source, cut in every way,
/// with the boxes that chunks learn and without, and read in both orders.
#[test]
fn the_units_of_a_plan_hold_what_its_chunks_keep() {
    let data = |name: &str| bytes(&format!("tests/data/synthetic/edges/scales/{name}.las"));
    let count = json!([{"algoname": "summarise", "metrics": ["count"]}]);
    let cube: Cube = ([1010.0, 2010.0, 0.0], 32.0);
    let cuts = [
        (json!({"chunk": 10.0}), json!({})),
        (json!({"chunk": 7.0, "buffer": 2.0}), json!({})),
        (json!({"buffer": 3.0}), json!({})),
        (
            json!({"buffer": 1.5}),
            json!({"xmin": [1000.0, 1010.0], "ymin": [2000.0, 2000.0],
                "xmax": [1010.0, 1020.0], "ymax": [2010.0, 2010.0]}),
        ),
        (
            json!({}),
            json!({"xcenter": [1010.0, 1022.0], "ycenter": [2005.0, 2006.0], "radius": [5.0, 3.0]}),
        ),
    ];
    let mut left_out = 0;
    for kind in KINDS {
        let directory = directory();
        // An EPT dataset is the only source of its run.
        let names = if kind == Kind::Ept {
            &["fine"][..]
        } else {
            &["fine", "coarse"]
        };
        let made = names
            .iter()
            .map(|name| write(&directory, name, &data(name), kind, cube));
        let files: Vec<PathBuf> = made.collect();
        for (catalog, reader) in &cuts {
            let what = format!("{kind:?} {catalog} {reader}");
            let run = Run::of(pipeline(
                &files,
                catalog.clone(),
                reader.clone(),
                count.clone(),
            ));
            let plan = run.plan();
            let whole = whole(&run, &plan);
            assert!(whole.iter().flatten().any(|c| c[0] > 0), "{what}");
            assert_eq!(counts(&mut Units::new(&run, &plan, false)), whole, "{what}");
            // The second time every box is known.
            for _ in 0..2 {
                assert_eq!(counts(&mut Units::new(&run, &plan, true)), whole, "{what}");
            }
            for chunk in plan.chunks().iter() {
                let units = plan.units(&chunk).unwrap();
                left_out += units.sources.iter().filter(|s| s.units.is_empty()).count();
            }
        }
    }
    assert!(left_out > 0);
}

/// What each chunk keeps of all points of its sources.
pub fn whole(run: &Run, plan: &ReadPlan<'_>) -> Vec<Vec<[usize; 2]>> {
    let sources = run.catalog.sources().iter();
    let made: Vec<_> = sources.map(super::made::Made::open).collect();
    let mut found = Vec::new();
    let of_chunk = |chunk: Chunk| {
        let of_source = chunk.sources().iter().map(|source| {
            let made = &made[source.index];
            let test = chunk.test(source.index, made.scaling());
            let mut count = [0; 2];
            for cloud in made.read(None) {
                test.places(cloud.x(), cloud.y(), &mut found);
                count[0] += found.iter().filter(|p| **p == Place::Core).count();
                count[1] += found.iter().filter(|p| **p == Place::Buffer).count();
            }
            count
        });
        of_source.collect()
    };
    plan.chunks().iter().map(of_chunk).collect()
}

/// The core points of a run.
fn owned_by<'c>(run: &'c Run, plan: &ReadPlan<'c>) -> usize {
    let counts = counts(&mut Units::new(run, plan, false));
    counts.iter().flatten().map(|c| c[0]).sum()
}

/// The pieces of a chunk that the plan split, together, own its points.
#[test]
fn a_split_chunk_owns_what_it_did() {
    let data = bytes("tests/data/synthetic/edges/scales/fine.las");
    // It cannot stream, and writes one file for the run.
    let raster = json!([{"algoname": "rasterize", "res": 1, "window": 1, "method": ["z_p50"],
        "output": "/nowhere/out.tif"}]);
    let cube: Cube = ([1010.0, 2010.0, 0.0], 32.0);
    let area = json!({"xmin": [1003.5], "ymin": [2002.0], "xmax": [1025.5], "ymax": [2050.0]});
    for kind in [Kind::Copc, Kind::Ept] {
        let directory = directory();
        let file = write(&directory, "fine", &data, kind, cube);
        for reader in [json!({}), area.clone()] {
            for buffer in [0.0, 2.0] {
                let catalog = json!({"buffer": buffer});
                let made = || {
                    pipeline(
                        std::slice::from_ref(&file),
                        catalog.clone(),
                        reader.clone(),
                        raster.clone(),
                    )
                };
                let (whole, cut) = (Run::of(made()), Run::of(made()).split_at(2));
                let (plan, pieces) = (whole.plan(), cut.plan());
                assert_eq!(plan.chunks().len(), 1);
                let first = plan.chunks().get(0).unwrap();
                assert_eq!(plan.whole(&first), Some(Whole::Fits));
                assert!(pieces.chunks().len() > 3, "{}", pieces.chunks().len());
                let first = pieces.chunks().get(0).unwrap();
                assert_eq!(pieces.whole(&first), None);
                let owned = owned_by(&whole, &plan);
                assert!(owned > 20);
                assert_eq!(owned_by(&cut, &pieces), owned, "{kind:?} {buffer}");
            }
        }
    }
}

/// A LAS file of points in strips along X, `per_strip` of each, 10 m wide.
pub fn strips(count: u32, per_strip: u32) -> Vec<u8> {
    let data = bytes("tests/data/synthetic/edges/scales/fine.las");
    let start = u32::from_le_bytes(data[96..100].try_into().unwrap()) as usize;
    let length = usize::from(u16::from_le_bytes([data[105], data[106]]));
    let scale = f64::from_le_bytes(data[131..139].try_into().unwrap());
    let offset = |axis: usize| f64::from_le_bytes(data[155 + 8 * axis..][..8].try_into().unwrap());
    let mut out = data[..start].to_vec();
    let stored = |v: f64, axis: usize| ((v - offset(axis)) / scale).round() as i32;
    for i in 0..count {
        let x = 1000.0 + f64::from(i / per_strip) * 10.0 + 1.0 + f64::from(i % 80) * 0.1;
        let y = 2000.0 + f64::from(i % 977) * 0.1;
        let mut record = data[start..start + length].to_vec();
        record[..4].copy_from_slice(&stored(x, 0).to_le_bytes());
        record[4..8].copy_from_slice(&stored(y, 1).to_le_bytes());
        out.extend(record);
    }
    out[107..111].copy_from_slice(&count.to_le_bytes());
    out[111..115].copy_from_slice(&count.to_le_bytes());
    let strips = f64::from(count.div_ceil(per_strip));
    for (at, value) in [
        (179, 1000.0 + strips * 10.0),
        (187, 1000.0),
        (195, 2100.0),
        (203, 2000.0),
    ] {
        out[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
    out
}

/// A LAZ file of three chunks, each in a strip of its own (IO-49): the first
/// chunk of the run decodes all of it, and the later ones what holds points of
/// theirs.
#[test]
fn later_chunks_leave_out_the_pieces_beside_them() {
    let directory = directory();
    let mut data = strips(110_000, 50_000);
    // The box of the points, 27.9 m by 97.6 m.
    for (at, value) in [
        (179, 1028.9_f64),
        (187, 1001.0),
        (195, 2097.6),
        (203, 2000.0),
    ] {
        data[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
    let file = write(&directory, "strips", &data, Kind::Laz, ([0.0; 3], 1.0));
    let count = json!([{"algoname": "summarise", "metrics": ["count"]}]);
    let run = Run::of(pipeline(&[file], json!({"chunk": 10.0}), json!({}), count));
    let plan = run.plan();
    let mut units = Units::new(&run, &plan, true);
    let chunks: Vec<Chunk> = plan.chunks().iter().collect();
    assert_eq!(plan.units(&chunks[0]).unwrap().sources[0].units.len(), 3);
    // Before anything is decoded the area says how much is kept (EN-13): that of
    // the first square, in the corner of the box, and half as much again.
    let estimate = plan.units(&chunks[0]).unwrap().estimate;
    assert_eq!(estimate.reads.decoded, 110_000);
    let share = (9.0 / 27.9) * (7.6 / 97.6);
    let kept = estimate.reads.kept;
    assert!((kept - 110_000.0 * share * 1.5).abs() < 1.0, "{estimate:?}");
    let window = plan.window(0, WindowLimits::default()).unwrap();
    assert_eq!(window.units.len(), 3);
    assert!(plan.may_hold(&window.units[2], 0).unwrap());
    units.read(&chunks[0]);
    assert_eq!(units.decoded, 3);
    assert!(!plan.may_hold(&window.units[2], 0).unwrap());
    let mut held = [0; 2];
    for chunk in &chunks {
        let reads = plan.units(chunk).unwrap();
        for unit in &reads.sources[0].units {
            held[usize::from(unit.unit.points() == 10_000)] += 1;
        }
        assert!(reads.sources[0].units.len() <= 1);
        let points: usize = units.read(chunk)[0].iter().map(|(_, c)| c.len()).sum();
        assert_eq!(points as u64, reads.estimate.reads.decoded);
    }
    assert_eq!(held, [20, 10]);
}

/// A hundred queries on one plain tile, which is decoded once (IO-50), whatever
/// the limits of a window leave together.
#[test]
fn a_hundred_queries_decode_a_tile_once() {
    let data = strips(20_000, 1000);
    for kind in [Kind::Las, Kind::Laz] {
        let directory = directory();
        let file = write(&directory, "tile", &data, kind, ([0.0; 3], 1.0));
        let x: Vec<f64> = (0..100).map(|i| 1001.0 + f64::from(i) * 1.9).collect();
        let reader = json!({"xcenter": x, "ycenter": vec![2050.0; 100], "radius": vec![5.0; 100]});
        let count = json!([{"algoname": "summarise", "metrics": ["count"]}]);
        let run = Run::of(pipeline(&[file], json!({}), reader, count));
        let plan = run.plan();
        assert_eq!(plan.chunks().len(), 100);
        let window = plan.window(0, WindowLimits::default()).unwrap();
        assert_eq!(window.places, 0..100);
        assert_eq!(window.units.len(), 1);
        assert_eq!((window.units[0].chunks, window.units[0].last), (100, 99));
        let routed = plan.routed(&window);
        assert_eq!(routed.len(), 1);
        assert_eq!(routed[0].places, (0..100).collect::<Vec<_>>());
        let mut units = Units::new(&run, &plan, true);
        let counts = counts(&mut units);
        assert!(counts.iter().all(|c| c[0][0] > 0));
        assert_eq!(units.decoded, 1);

        let limits = WindowLimits {
            chunks: 30,
            ..WindowLimits::default()
        };
        let mut from = 0;
        let mut windows = Vec::new();
        while let Some(window) = plan.window(from, limits) {
            from = window.places.end;
            windows.push(window.places.len());
        }
        assert_eq!(windows, [30, 30, 30, 10]);
    }
}

/// The count of a unit in a window is that of the chunks that list it, and the
/// units come in the order in which chunks need them.
#[test]
fn a_window_counts_the_chunks_of_each_unit() {
    let run = Run::of(document("summarise_ept_buffer"));
    let plan = run.plan();
    for chunks in [1, 3, 16] {
        let limits = WindowLimits {
            chunks,
            ..WindowLimits::default()
        };
        let window = plan.window(2, limits).unwrap();
        assert_eq!(window.places, 2..(2 + chunks).min(plan.chunks().len()));
        let mut count = vec![(0, 0); window.units.len()];
        let mut next = 0;
        for (place, units) in window.places.clone().zip(&window.chunks) {
            let (units, _) = units.as_ref().unwrap();
            for &unit in units {
                assert!(unit <= next);
                next = next.max(unit + 1);
                count[unit].0 += 1;
                count[unit].1 = place;
            }
        }
        assert_eq!(next, window.units.len());
        let said: Vec<_> = window.units.iter().map(|u| (u.chunks, u.last)).collect();
        assert_eq!(said, count);
        assert!(plan.routed(&window).is_empty());
    }
    let one = WindowLimits {
        units: 0,
        sources: 0,
        chunks: 0,
    };
    assert_eq!(plan.window(5, one).unwrap().places, 5..6);
    assert!(plan.window(plan.chunks().len(), one).is_none());
}
