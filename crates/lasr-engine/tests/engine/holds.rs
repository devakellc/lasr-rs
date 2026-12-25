//! What holds the chunks of a run back or sets them apart: the memory that is set aside,
//! a signal, an ordered output, and the seed of each batch.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lasr_core::PointCloud;
use lasr_engine::engine::{Engine, Execute, Message, Needs, Own, StageChunk, StageRun};
use lasr_engine::plan;
use lasr_engine::platform::Signal;
use lasr_engine::reads::ReadPlan;
use lasr_engine::result::StageResult;
use lasr_engine::runner::{Commit, Error, Ordered, OrderedSink};
use serde_json::{Value, json};

use super::made::{Input, data, hooked, no_files, pool, run, tiles};

/// One stage of the test, and one after it that has the run loaded or not.
fn stages(loaded: bool) -> Value {
    let metrics = if loaded { json!(["z_max"]) } else { json!([]) };
    json!([{"algoname": "filter"}, {"algoname": "summarise", "metrics": metrics}])
}

/// The seeds of all calls with points.
fn seeds(input: &Input, seed: u64, threads: usize) -> BTreeSet<(usize, u64)> {
    let plan = input.plan();
    let seeds = Mutex::new(Vec::new());
    let call = |call: &str, chunk: Option<&StageChunk<'_>>| {
        if let Some(chunk) = chunk.filter(|_| call == "points") {
            seeds
                .lock()
                .unwrap()
                .push((chunk.plan().place(), chunk.seed()));
        }
        Ok(())
    };
    let engine = hooked(&plan, Needs::default(), &call);
    let ended = run(engine, &pool(threads), &no_files(), |s| s.seed = seed);
    assert!(ended.error.is_none());
    let seeds = seeds.into_inner().unwrap();
    let of_all: BTreeSet<u64> = seeds.iter().map(|(_, seed)| *seed).collect();
    assert_eq!(of_all.len(), seeds.len(), "two batches have one seed");
    seeds.into_iter().collect()
}

/// EN-41: every batch has a seed of its own, which goes by that of the run and not by
/// the threads.
#[test]
fn each_batch_has_its_seed() {
    let files = [data("synthetic/pdrf6/ept/ept.json")];
    let input = Input::new(&files, &json!({"chunk": 10}), &stages(false));
    let first = seeds(&input, 7, 1);
    let chunks: BTreeSet<usize> = first.iter().map(|(chunk, _)| *chunk).collect();
    assert!(first.len() > chunks.len(), "no chunk has two batches");
    assert_eq!(seeds(&input, 7, 8), first);
    assert!(seeds(&input, 8, 1).is_disjoint(&first));
}

/// EN-45: no file of a chunk gets its name after a signal.
#[test]
fn a_signal_at_the_end_of_a_chunk_comes_before_its_commit() {
    for loaded in [false, true] {
        let input = Input::new(&tiles(), &json!({}), &stages(loaded));
        let plan = input.plan();
        let (signal, committed) = (AtomicBool::new(false), AtomicBool::new(false));
        let call = |call: &str, chunk: Option<&StageChunk<'_>>| {
            match (call, chunk) {
                ("end", Some(chunk)) => {
                    signal.store(true, SeqCst);
                    // The run looks for a signal now and then: until it has seen it.
                    let start = Instant::now();
                    while chunk.runner().check().is_ok() {
                        assert!(start.elapsed() < Duration::from_secs(30), "no signal");
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                ("commit", _) => committed.store(true, SeqCst),
                _ => {}
            }
            Ok(())
        };
        let interrupted = || signal.load(SeqCst).then_some(Signal::Interrupt);
        let (pool, files) = (pool(1), no_files());
        let engine = hooked(&plan, Needs::default(), &call);
        let ended = run(engine, &pool, &files, |s| s.interrupted = &interrupted);
        assert!(matches!(
            ended.error.unwrap().error,
            Error::Interrupted(Signal::Interrupt)
        ));
        assert!(!committed.load(SeqCst));
    }
}

/// EN-45: a signal while the stages finish ends the run before any file of the run has
/// its name; once the first has, all get theirs.
#[test]
fn a_signal_after_the_last_chunk_leaves_all_files_of_the_run_or_none() {
    // The call that the signal comes with, and how often `finish` and `result` are
    // called.
    for (at, calls) in [
        (("finish", 1), [1, 0]),
        (("finish", 2), [2, 0]),
        (("result", 1), [2, 2]),
    ] {
        let two = json!([
            {"algoname": "filter"}, {"algoname": "summarise"}, {"algoname": "filter"},
        ]);
        let input = Input::new(&tiles(), &json!({}), &two);
        let plan = input.plan();
        let signal = AtomicBool::new(false);
        let called = [AtomicUsize::new(0), AtomicUsize::new(0)];
        let call = |call: &str, _: Option<&StageChunk<'_>>| {
            let of = ["finish", "result"].iter().position(|of| *of == call);
            if let Some(of) = of
                && (call, called[of].fetch_add(1, SeqCst) + 1) == at
            {
                signal.store(true, SeqCst);
            }
            Ok(())
        };
        let interrupted = || signal.load(SeqCst).then_some(Signal::Interrupt);
        let (pool, files) = (pool(2), no_files());
        let engine = hooked(&plan, Needs::default(), &call);
        let ended = run(engine, &pool, &files, |s| s.interrupted = &interrupted);
        assert_eq!(called.map(AtomicUsize::into_inner), calls, "{at:?}");
        assert_eq!(ended.error.is_none(), calls[1] > 0, "{at:?}");
        assert_eq!(ended.results.len(), calls[1] / 2, "{at:?}");
    }
}

/// The most chunks that ran at once with these needs. With `meet` the first waits for
/// another, a minute at most.
fn at_once(input: &Input, needs: Needs, meet: bool) -> usize {
    let plan = input.plan();
    assert!(plan.chunks().len() > 4);
    let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let call = |call: &str, chunk: Option<&StageChunk<'_>>| {
        match call {
            "begin" => {
                most.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
                let start = Instant::now();
                let is_first = chunk.is_some_and(|chunk| chunk.plan().place() == 0);
                while meet
                    && is_first
                    && most.load(SeqCst) < 2
                    && start.elapsed() < Duration::from_secs(60)
                {
                    std::thread::sleep(Duration::from_millis(1));
                }
                if !meet {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            "commit" => {
                now.fetch_sub(1, SeqCst);
            }
            _ => {}
        }
        Ok(())
    };
    let engine = hooked(&plan, needs, &call);
    let ended = run(engine, &pool(4), &no_files(), |s| s.budget = 64 << 20);
    assert!(ended.error.is_none(), "{:?}", ended.message);
    most.load(SeqCst)
}

/// EN-23, EN-24: what a stage needs for the run is taken off the budget, and what it
/// needs for a chunk added to each: with none left they run one by one.
#[test]
fn what_a_stage_needs_holds_chunks_back() {
    let files = [data("synthetic/edges/tiles")];
    let input = Input::new(&files, &json!({"chunk": 25}), &stages(false));
    assert!(at_once(&input, Needs::default(), true) > 1);
    let (run, chunk, none) = (64 << 20, 64 << 20, Needs::default());
    assert_eq!(at_once(&input, Needs { run, ..none }, false), 1);
    assert_eq!(at_once(&input, Needs { chunk, ..none }, false), 1);
    // For the points: with many bytes for each it is the most that counts, and of few
    // points it is not.
    let of = |point| Needs {
        point,
        at_most: chunk,
        ..none
    };
    assert_eq!(at_once(&input, of(chunk), false), 1);
    assert!(at_once(&input, of(1), true) > 1);
}

/// What a stage needs for a chunk is taken off before it is said how many units of the
/// chunk are in work at once: else the chunk would not fit for work that can wait.
#[test]
fn what_a_stage_needs_leaves_less_work_at_once() {
    let files = [data("synthetic/pdrf6/ept/ept.json")];
    let input = Input::new(&files, &json!({}), &stages(false));
    let plan = input.plan();
    let told = Mutex::new(Vec::new());
    let tell = |message: Message<'_>| {
        // What the process holds is that of all tests that run in it (EN-28).
        if let Message::Warning(text) = message
            && !text.contains(" of memory, more than the budget of ")
        {
            told.lock().unwrap().push(text.to_owned());
        }
    };
    let warnings = |chunk| {
        let needs = Needs {
            chunk,
            ..Needs::default()
        };
        let engine = hooked(&plan, needs, &|_, _| Ok(()));
        let ended = run(engine, &pool(4), &no_files(), |s| {
            s.budget = 64 << 20;
            s.tell = &tell;
        });
        assert!(ended.error.is_none());
        std::mem::take(&mut *told.lock().unwrap()).len()
    };
    // There are 60 MiB for chunks, and a unit in work takes 2.5 MiB and more.
    assert_eq!(warnings(54 << 20), 0);
    assert_eq!(warnings(59 << 20), 1);
}

/// What reading remote sources takes is taken off the budget too.
#[test]
#[cfg(feature = "remote")]
fn what_remote_reads_take_holds_chunks_back() {
    let server = super::server::Server::start();
    let bytes = std::fs::read(data("synthetic/edges/tiles/west.las")).unwrap();
    server.put("/a.las", bytes);
    let files = [server.url("/a.las")];
    let input = Input::new(&files, &json!({"chunk": 25}), &stages(false));
    // The settings of the tests take 1 GiB for it.
    assert_eq!(at_once(&input, Needs::default(), false), 1);
}

/// EN-43: a panic before the first chunk is an error of the run, with a report.
#[test]
fn a_panic_before_the_chunks_is_an_error() {
    for at in ["needs", "sink"] {
        let input = Input::new(&tiles(), &json!({}), &stages(false));
        let plan = input.plan();
        let call = |call: &str, _: Option<&StageChunk<'_>>| {
            assert_ne!(
                call, at,
                "a panic of the test of what comes before the chunks"
            );
            Ok(())
        };
        let engine = hooked(&plan, Needs::default(), &call);
        let ended = run(engine, &pool(2), &no_files(), |_| {});
        assert!(ended.error.is_some(), "{at}");
        let report: Value = serde_json::from_str(&ended.report.to_json()).unwrap();
        assert_eq!(report["outcome"], "failed", "{at}");
    }
}

/// Lists the chunks whose pieces it gets.
struct Lists(Arc<Mutex<Vec<usize>>>);

impl Commit<Vec<u8>> for Lists {
    fn piece(&mut self, chunk: usize, piece: Vec<u8>) -> Result<(), Error> {
        assert_eq!(piece, chunk.to_string().into_bytes());
        self.0.lock().unwrap().push(chunk);
        Ok(())
    }

    fn end_chunk(&mut self, _: usize, _: bool) -> Result<(), Error> {
        Ok(())
    }
}

const BUDGET: u64 = 64 << 20;

/// A stage that writes its chunks through an ordered output of its own.
struct Through {
    chunks: Arc<Mutex<Vec<usize>>>,
    sink: Option<OrderedSink<'static, Vec<u8>>>,
}

impl Execute for Through {
    type State = ();
    type Part = ();
    type Output = ();
    type Sum = ();

    fn prepare(&mut self, _: &lasr_engine::output::OutputFiles) -> Result<(), Error> {
        let lists = Box::new(Lists(Arc::clone(&self.chunks)));
        self.sink = Some(OrderedSink::owning(lists, 1 << 20, None));
        Ok(())
    }

    fn sink(&self) -> Option<&dyn Ordered> {
        Some(self.sink.as_ref()?)
    }

    fn begin(&self, _: &StageChunk<'_>) -> Result<(), Error> {
        Ok(())
    }

    fn points(&self, _: &StageChunk<'_>, _: &mut Arc<PointCloud>) -> Result<(), Error> {
        Ok(())
    }

    fn take(&self, _: &StageChunk<'_>, (): &mut (), (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn end(&self, chunk: &StageChunk<'_>, (): ()) -> Result<(), Error> {
        let piece = chunk.plan().place().to_string().into_bytes();
        chunk.runner().push(self.sink.as_ref().unwrap(), piece)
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

    /// EN-23: the end of the run has what the chunks had, the budget of [`BUDGET`] less
    /// what was set aside.
    fn finish(&self, run: &StageRun<'_>, (): &mut ()) -> Result<(), Error> {
        assert!(
            (BUDGET / 2..=BUDGET).contains(&run.spare()),
            "{}",
            run.spare()
        );
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, (): ()) -> Result<Option<StageResult>, Error> {
        Ok(None)
    }
}

/// EN-30: the output of a stage gets the pieces of all chunks, in their order.
#[test]
fn the_output_of_a_stage_is_in_the_order_of_the_chunks() {
    let files = [data("synthetic/edges/tiles")];
    let input = Input::new(&files, &json!({"chunk": 25}), &stages(false));
    let plan: ReadPlan<'_> = input.plan();
    for threads in [1, 8] {
        let chunks = Arc::default();
        let own = || {
            Own::new(Through {
                chunks: Arc::clone(&chunks),
                sink: None,
            })
        };
        let engine = Engine::with(&plan, |setup| (setup.index() == 1).then(own)).unwrap();
        let ended = run(engine, &pool(threads), &no_files(), |s| s.budget = BUDGET);
        assert!(ended.error.is_none(), "{:?}", ended.message);
        let all: Vec<usize> = (0..plan.chunks().len()).collect();
        assert_eq!(*chunks.lock().unwrap(), all);
    }
}

/// EN-24, EN-26: a stage of a loaded chunk may use what the chunk was let in with for its
/// units, which is a part of the estimate: with one unit at a time that of one, 2.5 MiB
/// for the decoder and what the unit takes. A chunk that streams still decodes, and so
/// does one whose first stages get its batches.
#[test]
fn a_loaded_chunk_has_memory_to_spare() {
    let needs_chunk = |is_so: bool| json!({"algoname": "nothing", "stream": !is_so, "loop": is_so});
    for (before, after) in [(true, false), (false, true), (false, false)] {
        let stages = json!([needs_chunk(before), {"algoname": "filter"}, needs_chunk(after)]);
        let input = Input::new(&tiles(), &json!({}), &stages);
        let plan = input.plan();
        let of = |place: usize| {
            let chunk = plan.chunks().get(place).unwrap();
            plan.units(&chunk).unwrap().estimate
        };
        let call = |call: &str, chunk: Option<&StageChunk<'_>>| {
            if let Some(chunk) = chunk.filter(|_| call == "points") {
                let estimate = of(chunk.plan().place());
                let least = estimate.decoding + (5 << 19);
                match before {
                    true => assert!((least..2 * least).contains(&chunk.spare())),
                    false => assert_eq!(chunk.spare(), 0),
                }
            }
            Ok(())
        };
        let ended = run(
            hooked(&plan, Needs::default(), &call),
            &pool(1),
            &no_files(),
            |_| {},
        );
        assert!(
            ended.error.is_none(),
            "{before} {after}: {:?}",
            ended.message
        );
    }
}
