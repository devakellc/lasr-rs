//! Products and connections (EN-32, ST-10): a stage that makes one and a stage that
//! takes it, in the places of `rasterize` and `load_matrix` and of `transform_with`.

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lasrust_core::{Cell, PointCloud, RasterView};
use lasrust_engine::engine::{
    Connectable, Ended, Engine, Execute, Needs, Own, StageChunk, StageRun,
};
use lasrust_engine::output::OutputFiles;
use lasrust_engine::pipeline::{ConnectKey, ProductKind};
use lasrust_engine::plan;
use lasrust_engine::platform::Signal;
use lasrust_engine::reads::{Mode, ReadPlan, ReadSettings};
use lasrust_engine::result::StageResult;
use lasrust_engine::runner::Error;
use serde_json::{Value, json};

use super::made::{Hooked, Input, data, no_files, pool, run, tiles};

/// How many products there are.
type Alive = Arc<AtomicUsize>;

struct Made {
    of: String,
    kind: ProductKind,
    held: usize,
    alive: Alive,
}

impl Made {
    fn new(of: &str, kind: ProductKind, held: usize, alive: &Alive) -> Self {
        alive.fetch_add(1, SeqCst);
        Self {
            of: of.to_owned(),
            kind,
            held,
            alive: Arc::clone(alive),
        }
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        self.alive.fetch_sub(1, SeqCst);
    }
}

impl Connectable for Made {
    fn kind(&self) -> ProductKind {
        self.kind
    }

    fn held(&self) -> usize {
        self.held
    }

    fn raster(&self) -> Option<&dyn RasterView> {
        (self.kind == ProductKind::Raster).then_some(&Other(1))
    }
}

/// Another type, with so many bands, and none for what is no raster at all.
struct Other(usize);

impl Connectable for Other {
    fn kind(&self) -> ProductKind {
        ProductKind::Raster
    }

    fn held(&self) -> usize {
        0
    }

    fn raster(&self) -> Option<&dyn RasterView> {
        (self.0 > 0).then_some(self)
    }
}

/// One cell, with 7 in it.
impl RasterView for Other {
    fn bands(&self) -> usize {
        self.0
    }

    fn cell(&self, _: f64, _: f64) -> Option<Cell> {
        Some(Cell { row: 0, col: 0 })
    }

    fn value(&self, band: usize, cell: Cell) -> Option<f32> {
        assert!(band < self.0);
        (cell == Cell { row: 0, col: 0 }).then_some(7.0)
    }

    fn centre(&self, _: Cell) -> [f64; 2] {
        [0.0; 2]
    }

    fn raster_size(&self) -> [u32; 2] {
        [1; 2]
    }

    fn rows(&self) -> Range<u32> {
        0..1
    }

    fn cols(&self) -> Range<u32> {
        0..1
    }

    fn complete(&self) -> [Range<u32>; 2] {
        [0..1, 0..1]
    }
}

/// What the makers do wrong.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Wrong {
    Nothing,
    Forgets,
    Twice,
    WithPoints,
    Kind,
    Type,
}

type Call<'t> = &'t (dyn Fn(&'static str, &StageChunk<'_>) -> Result<(), Error> + Sync);

/// Both stages: the maker of a chunk, the maker of a run, or the taker.
struct Stage<'t> {
    call: Call<'t>,
    /// The product of the run.
    product: Option<Made>,
}

impl Execute for Stage<'_> {
    type State = ();
    type Part = ();
    type Output = ();
    type Sum = ();

    fn prepare(&mut self, _: &OutputFiles) -> Result<(), Error> {
        Ok(())
    }

    fn product(&self) -> Option<&dyn Connectable> {
        Some(self.product.as_ref()?)
    }

    fn begin(&self, chunk: &StageChunk<'_>) -> Result<(), Error> {
        (self.call)("begin", chunk)
    }

    fn points(&self, chunk: &StageChunk<'_>, _: &mut Arc<PointCloud>) -> Result<(), Error> {
        (self.call)("points", chunk)
    }

    fn take(&self, chunk: &StageChunk<'_>, (): &mut (), (): ()) -> Result<(), Error> {
        (self.call)("take", chunk)
    }

    fn end(&self, chunk: &StageChunk<'_>, (): ()) -> Result<(), Error> {
        (self.call)("end", chunk)
    }

    fn commit(&self, chunk: &StageChunk<'_>, (): &mut ()) -> Result<(), Error> {
        (self.call)("commit", chunk)
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        (): &mut (),
        _: &plan::Chunk,
        _: Option<()>,
    ) -> Result<(), Error> {
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, (): ()) -> Result<Option<StageResult>, Error> {
        Ok(None)
    }
}

fn of_chunk() -> Value {
    json!([
        {"algoname": "rasterize", "res": 10, "method": "max", "uid": "r"},
        {"algoname": "transform_with", "connect": "r"},
    ])
}

fn of_run() -> Value {
    let identity = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
    json!([
        {"algoname": "load_matrix", "matrix": identity, "uid": "m"},
        {"algoname": "transform_with", "connect": "m"},
    ])
}

/// Runs a pipeline whose maker is at 1 and whose taker at 2.
fn ran(
    input: &Input,
    threads: usize,
    made: Option<Made>,
    maker: Call<'_>,
    taker: Call<'_>,
    budget: u64,
) -> Ended {
    ran_with(&input.plan(), threads, made, maker, taker, budget, &|| None)
}

/// As [`ran`], by a plan, until a signal comes.
fn ran_with<'t>(
    plan: &ReadPlan<'_>,
    threads: usize,
    mut made: Option<Made>,
    maker: Call<'t>,
    taker: Call<'t>,
    budget: u64,
    interrupted: &'t (dyn Fn() -> Option<Signal> + Sync),
) -> Ended {
    let engine = Engine::with(plan, |setup| {
        let connection = setup.connection(ConnectKey::Connect);
        match setup.index() {
            1 => {
                assert!(setup.is_taken() && connection.is_none());
                let product = made.take();
                Some(Own::new(Stage {
                    call: maker,
                    product,
                }))
            }
            2 => {
                assert!(!setup.is_taken());
                assert_eq!(connection.unwrap().stage, 1);
                Some(Own::new(Stage {
                    call: taker,
                    product: None,
                }))
            }
            _ => None,
        }
    });
    let (pool, files) = (pool(threads), no_files());
    run(engine.unwrap(), &pool, &files, |settings| {
        settings.budget = budget;
        settings.interrupted = interrupted;
    })
}

const PLENTY: u64 = 1 << 32;

/// It is there from the first call of the taker to its last, that of its own chunk,
/// and gone before the chunk after it begins.
#[test]
fn a_product_lives_as_long_as_its_chunk() {
    let input = Input::new(&tiles(), &json!({}), &of_chunk());
    // `rasterize` alone would stream.
    assert_eq!(input.plan().mode(), Mode::Loaded);
    let (alive, calls) = (Alive::default(), Mutex::new(Vec::new()));
    let maker = |call: &'static str, chunk: &StageChunk<'_>| {
        if call == "begin" {
            assert_eq!(alive.load(SeqCst), 0);
        }
        if call == "end" {
            let name = chunk.plan().name();
            chunk.give(Made::new(name, ProductKind::Raster, 1, &alive))?;
        }
        Ok(())
    };
    let taker = |call: &'static str, chunk: &StageChunk<'_>| {
        let made: &Made = chunk.connected(ConnectKey::Connect)?;
        assert_eq!(made.of, chunk.plan().name());
        calls.lock().unwrap().push((chunk.plan().place(), call));
        Ok(())
    };
    // Each chunk is larger than the memory of the run, so that one runs at a time.
    let ended = ran(&input, 1, None, &maker, &taker, 1);
    assert!(ended.error.is_none(), "{:?}", ended.message);
    assert_eq!(alive.load(SeqCst), 0);
    let calls: BTreeSet<_> = calls.into_inner().unwrap().into_iter().collect();
    let names = ["begin", "points", "take", "end", "commit"];
    let expected = [0, 1].map(|place| names.map(|name| (place, name)));
    assert_eq!(calls, expected.into_iter().flatten().collect());
}

/// It is gone before the chunk merges what it made and gives its output, which can wait
/// long for the chunks before it.
#[test]
fn a_product_does_not_wait_with_the_output() {
    let input = Input::new(&tiles(), &json!({}), &of_chunk());
    let plan = input.plan();
    let alive = Alive::default();
    let maker = |call: &'static str, chunk: Option<&StageChunk<'_>>| match call {
        "end" => chunk
            .unwrap()
            .give(Made::new("", ProductKind::Raster, 1, &alive)),
        _ => Ok(()),
    };
    let merged = Mutex::new(Vec::new());
    let taker = |call: &'static str, _: Option<&StageChunk<'_>>| {
        match call {
            "commit" => assert_eq!(alive.load(SeqCst), 1),
            "merge" => merged.lock().unwrap().push(alive.load(SeqCst)),
            _ => {}
        }
        Ok(())
    };
    let needs = Needs::default();
    let engine = Engine::with(&plan, |setup| match setup.index() {
        1 => Some(Own::new(Hooked {
            needs,
            call: &maker,
        })),
        2 => Some(Own::new(Hooked {
            needs,
            call: &taker,
        })),
        _ => None,
    });
    let ended = run(engine.unwrap(), &pool(1), &no_files(), |s| s.budget = 1);
    assert!(ended.error.is_none(), "{:?}", ended.message);
    assert_eq!(merged.into_inner().unwrap(), [0, 0]);
}

/// The run streams, and the product is there with the batches.
#[test]
fn a_product_of_the_run_is_there_in_every_call() {
    let input = Input::new(&tiles(), &json!({}), &of_run());
    assert_eq!(input.plan().mode(), Mode::Streaming);
    let (alive, calls) = (Alive::default(), AtomicUsize::new(0));
    let made = Made::new("run", ProductKind::Matrix, 1, &alive);
    let taker = |_: &'static str, chunk: &StageChunk<'_>| {
        let made: &Made = chunk.connected(ConnectKey::Connect)?;
        assert_eq!(made.of, "run");
        calls.fetch_add(1, SeqCst);
        Ok(())
    };
    let ended = ran(&input, 2, Some(made), &|_, _| Ok(()), &taker, PLENTY);
    assert!(ended.error.is_none(), "{:?}", ended.message);
    assert!(calls.into_inner() >= 10);
    assert_eq!(alive.load(SeqCst), 0);
}

/// Defects of a stage end the run, and name it.
#[test]
fn a_maker_that_does_wrong_is_told() {
    for (wrong, message) in [
        (Wrong::Nothing, None),
        (
            Wrong::Forgets,
            Some(
                "'rasterize': internal error, a defect of lasrust to be reported: a stage does not give its product",
            ),
        ),
        (
            Wrong::Twice,
            Some(
                "'rasterize': internal error, a defect of lasrust to be reported: a stage gives a second product",
            ),
        ),
        (
            Wrong::WithPoints,
            Some(
                "'rasterize': internal error, a defect of lasrust to be reported: a product is given with the points",
            ),
        ),
        (
            Wrong::Kind,
            Some(
                "'rasterize': internal error, a defect of lasrust to be reported: a stage gives a product that it does not make",
            ),
        ),
        (
            Wrong::Type,
            Some(
                "'transform_with': internal error, a defect of lasrust to be reported: a stage takes a product as another type",
            ),
        ),
    ] {
        let input = Input::new(&tiles(), &json!({}), &of_chunk());
        let alive = Alive::default();
        let raster = || Made::new("", ProductKind::Raster, 0, &alive);
        let maker = |call: &'static str, chunk: &StageChunk<'_>| match (call, wrong) {
            ("points", Wrong::WithPoints) => chunk.give(raster()),
            ("end", Wrong::Forgets) => Ok(()),
            ("end", Wrong::Kind) => {
                chunk.give(Made::new("", ProductKind::Triangulation, 0, &alive))
            }
            ("end", Wrong::Type) => chunk.give(Other(1)),
            ("end", Wrong::Twice) => {
                chunk.give(raster())?;
                chunk.give(raster())
            }
            ("end", _) => chunk.give(raster()),
            _ => Ok(()),
        };
        let taker = |_: &'static str, chunk: &StageChunk<'_>| {
            let _: &Made = chunk.connected(ConnectKey::Connect)?;
            Ok(())
        };
        let ended = ran(&input, 2, None, &maker, &taker, PLENTY);
        let told = ended.message.unwrap_or_default();
        match message {
            Some(message) => assert!(told.contains(message), "{wrong:?}: {told}"),
            None => assert!(ended.error.is_none(), "{told}"),
        }
        assert_eq!(alive.load(SeqCst), 0, "{wrong:?}");
    }
    // That of the run: none, and one of another kind.
    let alive = Alive::default();
    let raster = Made::new("", ProductKind::Raster, 0, &alive);
    for made in [None, Some(raster)] {
        let input = Input::new(&tiles(), &json!({}), &of_run());
        let ended = ran(&input, 2, made, &|_, _| Ok(()), &|_, _| Ok(()), PLENTY);
        let told = ended.message.unwrap();
        assert!(
            told.contains("'load_matrix': internal error, a defect of lasrust to be reported: a stage does not make its product"),
            "{told}"
        );
    }
}

/// The most takers that ran at once when each chunk has a product of so many bytes, or
/// the run one, in a budget of 1 GiB. The first waits for another, ten seconds at most,
/// when one is to come.
fn at_once(of_chunks: usize, for_run: usize) -> usize {
    let stages = if for_run > 0 { of_run() } else { of_chunk() };
    let input = Input::new(&tiles(), &json!({"chunk": 10}), &stages);
    assert!(input.plan().chunks().len() > 8);
    let alive = Alive::default();
    let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let is_large = of_chunks.max(for_run) > 1 << 20;
    let maker = |call: &'static str, chunk: &StageChunk<'_>| {
        if call == "end" && for_run == 0 {
            chunk.give(Made::new("", ProductKind::Raster, of_chunks, &alive))?;
        }
        Ok(())
    };
    let taker = |call: &'static str, chunk: &StageChunk<'_>| {
        if call == "begin" {
            // Those let in before the first one said what it holds are over.
            if chunk.plan().place() >= 4 || !is_large {
                most.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
            }
            let start = Instant::now();
            let is_waiting = || !is_large && most.load(SeqCst) < 2;
            while is_waiting() && start.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(1));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        if call == "commit" && (chunk.plan().place() >= 4 || !is_large) {
            now.fetch_sub(1, SeqCst);
        }
        Ok(())
    };
    let made = (for_run > 0).then(|| Made::new("", ProductKind::Matrix, for_run, &alive));
    let ended = ran(&input, 4, made, &maker, &taker, 1 << 30);
    assert!(ended.error.is_none(), "{:?}", ended.message);
    most.load(SeqCst)
}

/// EN-23, EN-24: what a product holds counts, also when no estimate knew of it.
#[test]
fn what_a_product_holds_leaves_room_for_fewer_chunks() {
    assert!(at_once(1, 0) > 1);
    assert!(at_once(0, 1) > 1);
    assert_eq!(at_once(0, 1 << 30), 1);
}

/// EN-24: a chunk counts with what its product holds beyond the estimate of its stage,
/// from the moment on that it is given. That the next chunks wait for it is tested with
/// the runner.
#[test]
fn a_product_beyond_the_estimate_counts_in_the_need_of_its_chunk() {
    let input = Input::new(&tiles(), &json!({}), &of_chunk());
    // Cells of 10 m of 4 bytes, over 100 by 100.01 m and the buffer.
    let buffer = input.plan().chunks().buffer().width();
    assert_eq!(buffer, 20.0);
    let known = 784;
    for (held, more) in [(0, 0), (known, 0), (known + 1, 1), (known + 5000, 5000)] {
        let alive = Alive::default();
        let maker = |call: &'static str, chunk: &StageChunk<'_>| {
            if call == "end" {
                assert_eq!(chunk.plan().core().area() as u64, 10_001);
                let before = chunk.runner().counted();
                assert!(before > known as u64);
                chunk.give(Made::new("", ProductKind::Raster, held, &alive))?;
                assert_eq!(chunk.runner().counted(), before + more, "{held}");
            }
            Ok(())
        };
        let ended = ran(&input, 2, None, &maker, &|_, _| Ok(()), PLENTY);
        assert!(ended.error.is_none(), "{:?}", ended.message);
    }
}

/// EN-24, EN-26: what a stage may hold for each point goes by those that the stages which
/// lead left, and not by those that were read.
#[test]
fn a_product_of_deleted_points_is_beyond_the_estimate() {
    let maker = json!({"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z", "uid": "t"});
    let taker = json!({"algoname": "transform_with", "connect": "t"});
    let delete = json!({"algoname": "filter", "filter": ["Intensity > 200"]});
    let whole = json!({"algoname": "nothing", "loop": true});
    // The bytes for the 141 points of each chunk, of which some or none are deleted: 70.5
    // for each.
    const ALL: u64 = 141 * 141 / 2;
    for (before, leading) in [(whole, 0), (delete, 1)] {
        let stages = json!([before, maker, taker]);
        let input = Input::new(&tiles(), &json!({}), &stages);
        let plan = input.plan();
        assert_eq!(plan.in_batches().len(), leading);
        let (alive, ends) = (Alive::default(), AtomicUsize::new(0));
        let give = |call: &'static str, chunk: &StageChunk<'_>| {
            if call == "end" {
                let before = chunk.runner().counted();
                chunk.give(Made::new(
                    "",
                    ProductKind::Triangulation,
                    ALL as usize,
                    &alive,
                ))?;
                let more = chunk.runner().counted() - before;
                let some = more > 0 && more < ALL && (ALL - more) * 2 % 141 < 2;
                assert!(if leading == 0 { more == 0 } else { some }, "{more}");
                ends.fetch_add(1, SeqCst);
            }
            Ok(())
        };
        let engine = Engine::with(&plan, |setup| {
            let call: Call<'_> = match setup.index() {
                2 => &give,
                3 => &|_, _| Ok(()),
                _ => return None,
            };
            let product = None;
            Some(Own::new(Stage { call, product }))
        });
        let (pool, files) = (pool(2), no_files());
        let ended = run(engine.unwrap(), &pool, &files, |_| {});
        assert!(ended.error.is_none(), "{:?}", ended.message);
        assert_eq!(ends.load(SeqCst), 2);
    }
}

/// A raster is asked for by what every raster can do, whatever the type of its maker. The
/// maker is told when it gives none, or other bands than the plan says; and so is a stage
/// that makes a product for the run and gives one of a chunk.
#[test]
fn a_raster_is_taken_whoever_made_it() {
    let input = Input::new(&tiles(), &json!({}), &of_chunk());
    assert_eq!(input.pipeline.bands(1).len(), 1);
    let alive = Alive::default();
    let taker = |_: &'static str, chunk: &StageChunk<'_>| {
        let raster = chunk.connected_raster(ConnectKey::Connect)?;
        assert_eq!(raster.value(0, Cell { row: 0, col: 0 }), Some(7.0));
        Ok(())
    };
    for (bands, expected) in [
        (1, ""),
        (0, "a stage gives a raster that cannot be read as one"),
        (
            2,
            "a stage gives a raster with another number of bands than it makes",
        ),
    ] {
        let maker = |call: &'static str, chunk: &StageChunk<'_>| match call {
            "end" => chunk.give(Other(bands)),
            _ => Ok(()),
        };
        let told = ran(&input, 2, None, &maker, &taker, PLENTY).message;
        let told = told.unwrap_or_default();
        assert!(
            told.ends_with(expected) && told.is_empty() == (bands == 1),
            "{told}"
        );
        assert!(bands == 1 || told.contains("'rasterize'"), "{told}");
    }

    let input = Input::new(&tiles(), &json!({}), &of_run());
    let made = Made::new("", ProductKind::Matrix, 0, &alive);
    let maker = |call: &'static str, chunk: &StageChunk<'_>| match call {
        "end" => chunk.give(Made::new("", ProductKind::Matrix, 0, &alive)),
        _ => Ok(()),
    };
    let ended = ran(&input, 2, Some(made), &maker, &|_, _| Ok(()), PLENTY);
    let told = ended.message.unwrap();
    assert!(
        told.contains("a stage gives a product that it does not make"),
        "{told}"
    );
    assert_eq!(alive.load(SeqCst), 0);
}

/// EN-45: a signal while products are there ends the run, and none stays, of a chunk or
/// of the run.
#[test]
fn a_signal_leaves_no_product() {
    for (stages, kind) in [
        (of_chunk(), ProductKind::Raster),
        (of_run(), ProductKind::Matrix),
    ] {
        let input = Input::new(&tiles(), &json!({"chunk": 10}), &stages);
        let is_of_run = kind == ProductKind::Matrix;
        let (alive, signal) = (Alive::default(), AtomicBool::new(false));
        let made = is_of_run.then(|| Made::new("", kind, 1, &alive));
        let maker = |call: &'static str, chunk: &StageChunk<'_>| match call {
            "end" if !is_of_run => chunk.give(Made::new("", kind, 1, &alive)),
            _ => Ok(()),
        };
        let taker = |call: &'static str, chunk: &StageChunk<'_>| {
            if call == "begin" {
                assert!(alive.load(SeqCst) > 0);
                signal.store(true, SeqCst);
                let start = Instant::now();
                while chunk.runner().check().is_ok() {
                    assert!(start.elapsed() < Duration::from_secs(30), "no signal");
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            assert_ne!(call, "commit");
            Ok(())
        };
        let interrupted = || signal.load(SeqCst).then_some(Signal::Interrupt);
        let plan = input.plan();
        let ended = ran_with(&plan, 3, made, &maker, &taker, PLENTY, &interrupted);
        assert!(matches!(
            ended.error.unwrap().error,
            Error::Interrupted(Signal::Interrupt)
        ));
        assert_eq!(alive.load(SeqCst), 0, "{kind}");
    }
}

/// EN-12: the pieces of a chunk that is split have a product each.
#[test]
fn each_piece_of_a_chunk_has_its_product() {
    let files = [data("synthetic/pdrf6/dataset.copc.laz")];
    let input = Input::new(&files, &json!({}), &of_chunk());
    let mut settings = ReadSettings::default();
    settings.split.target = 20;
    let (pipeline, catalog) = (&input.pipeline, &input.catalog);
    let plan = ReadPlan::new(pipeline, catalog, &input.sources, settings, &[]).unwrap();
    let pieces = plan.chunks().iter().filter(|chunk| chunk.piece().is_some());
    let pieces: BTreeSet<usize> = pieces.map(|chunk| chunk.place()).collect();
    assert!(pieces.len() > 1 && pieces.len() == plan.chunks().len());
    let (alive, taken) = (Alive::default(), Mutex::new(BTreeSet::new()));
    let maker = |call: &'static str, chunk: &StageChunk<'_>| match call {
        "end" => {
            let place = chunk.plan().place().to_string();
            chunk.give(Made::new(&place, ProductKind::Raster, 1, &alive))
        }
        _ => Ok(()),
    };
    let taker = |_: &'static str, chunk: &StageChunk<'_>| {
        let made: &Made = chunk.connected(ConnectKey::Connect)?;
        let place = chunk.plan().place();
        assert_eq!(made.of, place.to_string());
        taken.lock().unwrap().insert(place);
        Ok(())
    };
    let ended = ran_with(&plan, 4, None, &maker, &taker, PLENTY, &|| None);
    assert!(ended.error.is_none(), "{:?}", ended.message);
    assert_eq!(taken.into_inner().unwrap(), pieces);
    assert_eq!(alive.load(SeqCst), 0);
}
