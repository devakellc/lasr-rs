//! Products and connections (EN-32, ST-10): a stage that makes one and a stage that
//! takes it, in the places of `rasterize` and `load_matrix` and of `transform_with`.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lasr_core::PointCloud;
use lasr_engine::engine::{Connectable, Ended, Engine, Execute, Own, StageChunk, StageRun};
use lasr_engine::output::OutputFiles;
use lasr_engine::pipeline::ProductKind;
use lasr_engine::plan;
use lasr_engine::reads::Mode;
use lasr_engine::result::StageResult;
use lasr_engine::runner::Error;
use serde_json::{Value, json};

use super::made::{Input, no_files, pool, run, tiles};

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
}

/// Another type.
struct Other;

impl Connectable for Other {
    fn kind(&self) -> ProductKind {
        ProductKind::Raster
    }

    fn held(&self) -> usize {
        0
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
    let plan = input.plan();
    let mut made = made;
    let engine = Engine::with(&plan, |setup| {
        let connection = setup.connection();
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
    run(engine.unwrap(), &pool, &files, |s| s.budget = budget)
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
        let made: &Made = chunk.connected()?;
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

/// The run streams, and the product is there with the batches.
#[test]
fn a_product_of_the_run_is_there_in_every_call() {
    let input = Input::new(&tiles(), &json!({}), &of_run());
    assert_eq!(input.plan().mode(), Mode::Streaming);
    let (alive, calls) = (Alive::default(), AtomicUsize::new(0));
    let made = Made::new("run", ProductKind::Matrix, 1, &alive);
    let taker = |_: &'static str, chunk: &StageChunk<'_>| {
        let made: &Made = chunk.connected()?;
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
                "'rasterize': internal error, a defect of lasr-rs to be reported: a stage does not give its product",
            ),
        ),
        (
            Wrong::Twice,
            Some(
                "'rasterize': internal error, a defect of lasr-rs to be reported: a stage gives a second product",
            ),
        ),
        (
            Wrong::WithPoints,
            Some(
                "'rasterize': internal error, a defect of lasr-rs to be reported: a product is given with the points",
            ),
        ),
        (
            Wrong::Kind,
            Some(
                "'rasterize': internal error, a defect of lasr-rs to be reported: a stage gives a product that it does not make",
            ),
        ),
        (
            Wrong::Type,
            Some(
                "'transform_with': internal error, a defect of lasr-rs to be reported: a stage takes a product as another type",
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
            ("end", Wrong::Type) => chunk.give(Other),
            ("end", Wrong::Twice) => {
                chunk.give(raster())?;
                chunk.give(raster())
            }
            ("end", _) => chunk.give(raster()),
            _ => Ok(()),
        };
        let taker = |_: &'static str, chunk: &StageChunk<'_>| {
            let _: &Made = chunk.connected()?;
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
            told.contains("'load_matrix': internal error, a defect of lasr-rs to be reported: a stage does not make its product"),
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

/// A chunk whose product holds the whole budget: the last chunks do not begin while it
/// is there.
#[test]
fn a_product_beyond_the_estimate_holds_the_next_chunks_back() {
    for held in [1, 1 << 30] {
        let input = Input::new(&tiles(), &json!({"chunk": 10}), &of_chunk());
        let count = input.plan().chunks().len();
        assert!(count > 16);
        let (alive, begun) = (Alive::default(), AtomicUsize::new(0));
        let has_begun = |all: usize| begun.load(SeqCst) == all;
        let maker = |call: &'static str, chunk: &StageChunk<'_>| {
            match call {
                "begin" => drop(begun.fetch_add(1, SeqCst)),
                "end" => {
                    let held = if chunk.plan().place() == 0 { held } else { 1 };
                    chunk.give(Made::new("", ProductKind::Raster, held, &alive))?;
                }
                _ => {}
            }
            Ok(())
        };
        let taker = |call: &'static str, chunk: &StageChunk<'_>| {
            if call == "begin" && chunk.plan().place() == 0 {
                // The others end meanwhile: all of them, when nothing holds them back.
                let most = if held == 1 { 10_000 } else { 200 };
                let start = Instant::now();
                while !has_begun(count) && start.elapsed() < Duration::from_millis(most) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert_eq!(has_begun(count), held == 1, "a product of {held} bytes");
            }
            Ok(())
        };
        let ended = ran(&input, 4, None, &maker, &taker, 1 << 30);
        assert!(ended.error.is_none(), "{:?}", ended.message);
        assert!(has_begun(count));
    }
}
