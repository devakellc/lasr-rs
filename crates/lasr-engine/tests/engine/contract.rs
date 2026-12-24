//! The contract of a stage (`lasr_engine::engine::Execute`): which calls it gets, in
//! which order and where.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use lasr_core::PointCloud;
use lasr_engine::engine::{Engine, Execute, Own, StageChunk, StageRun};
use lasr_engine::plan;
use lasr_engine::reads::{Mode, ReadPlan};
use lasr_engine::result::StageResult;
use lasr_engine::runner::Error;
use serde_json::{Value, json};

use super::made::{Input, no_files, pool, run, tiles};

/// A stage that notes its calls, each with the place of its chunk.
struct Noted<'t> {
    name: &'static str,
    calls: &'t Mutex<Vec<(usize, String)>>,
    /// The stage whose product it reads, and where.
    reads: Option<(usize, &'static str)>,
    /// Whether it removes every point.
    empties: bool,
    /// The chunk that fails, and the call.
    fails: Option<(usize, &'static str)>,
}

impl Noted<'_> {
    fn note(&self, chunk: usize, call: &'static str) -> Result<(), Error> {
        let text = format!("{} {call}", self.name);
        self.calls.lock().unwrap().push((chunk, text));
        match self.fails {
            Some(fails) if fails == (chunk, call) => Err(Error::Stage("it fails".into())),
            _ => Ok(()),
        }
    }

    fn call(&self, chunk: &StageChunk<'_>, call: &'static str) -> Result<(), Error> {
        self.note(chunk.plan().place(), call)?;
        if let Some((stage, at)) = self.reads
            && at == call
        {
            let product: &String = chunk.product(stage)?;
            assert_eq!(product, chunk.plan().name());
        }
        Ok(())
    }
}

impl Execute for Noted<'_> {
    /// The points taken.
    type State = usize;
    type Part = Arc<PointCloud>;
    type Output = usize;
    type Sum = Vec<Option<usize>>;

    fn begin(&self, chunk: &StageChunk<'_>) -> Result<usize, Error> {
        self.call(chunk, "begin")?;
        Ok(0)
    }

    fn points(
        &self,
        chunk: &StageChunk<'_>,
        points: &mut Arc<PointCloud>,
    ) -> Result<Arc<PointCloud>, Error> {
        assert!(!points.is_empty());
        self.call(chunk, "points")?;
        let given = Arc::clone(points);
        if self.empties {
            let points = Arc::make_mut(points);
            let all = lasr_algo::Mask::all(points.len());
            lasr_algo::removal::mark_removed(points, &all);
            lasr_algo::removal::compact(points).unwrap();
        }
        Ok(given)
    }

    fn take(
        &self,
        chunk: &StageChunk<'_>,
        taken: &mut usize,
        part: Arc<PointCloud>,
    ) -> Result<(), Error> {
        self.call(chunk, "take")?;
        *taken += part.len();
        Ok(())
    }

    fn end(&self, chunk: &StageChunk<'_>, taken: usize) -> Result<usize, Error> {
        self.call(chunk, "end")?;
        chunk.give(chunk.plan().name().to_owned())?;
        assert!(chunk.give(()).is_err());
        Ok(taken)
    }

    fn commit(&self, chunk: &StageChunk<'_>, _: &mut usize) -> Result<(), Error> {
        self.call(chunk, "commit")
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        sum: &mut Vec<Option<usize>>,
        chunk: &plan::Chunk,
        output: Option<usize>,
    ) -> Result<(), Error> {
        self.note(chunk.place(), "join")?;
        sum.push(output);
        Ok(())
    }

    fn finish(&self, _: &StageRun<'_>, _: &mut Vec<Option<usize>>) -> Result<(), Error> {
        self.note(usize::MAX, "finish")
    }

    fn result(
        &self,
        _: &StageRun<'_>,
        sum: Vec<Option<usize>>,
    ) -> Result<Option<StageResult>, Error> {
        self.note(usize::MAX, "result")?;
        let texts = sum.iter().map(|n| format!("{n:?}"));
        Ok(Some(StageResult::WriteLas(texts.collect())))
    }
}

/// An engine with these stages in these places of the pipeline.
fn engine_with<'p, 'c>(plan: &'p ReadPlan<'c>, stages: [(usize, Noted<'p>); 2]) -> Engine<'p, 'c> {
    let mut stages = BTreeMap::from(stages);
    Engine::with(plan, |setup| stages.remove(&setup.index()).map(Own::new)).unwrap()
}

/// How the stages of a test get their points.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    Streaming,
    /// In a loaded run, before the first stage that needs the whole chunk.
    Leading,
    /// In a loaded run, after it.
    Loaded,
}
const WAYS: [Way; 3] = [Way::Streaming, Way::Leading, Way::Loaded];

/// Two stages `a` and `b`, in the places 2 and 3 of a pipeline over two chunks. Gives
/// the calls of each chunk, those of the run, and what the stages took of each chunk.
fn calls(
    way: Way,
    catalog: &Value,
    change: impl FnOnce(&mut [Noted<'_>; 2]),
    keep_going: bool,
) -> (Vec<String>, Vec<String>, Vec<String>, Vec<Vec<String>>) {
    let needs_chunk = |is_so: bool| json!({"algoname": "nothing", "stream": !is_so, "loop": is_so});
    let stages = json!([
        needs_chunk(way == Way::Loaded), {"algoname": "filter"}, {"algoname": "filter"},
        needs_chunk(way == Way::Leading),
    ]);
    let input = Input::new(&tiles(), catalog, &stages);
    let plan = input.plan();
    assert_eq!(plan.mode() == Mode::Streaming, way == Way::Streaming);
    let noted = Mutex::default();
    let new = |name| Noted {
        name,
        calls: &noted,
        reads: None,
        empties: false,
        fails: None,
    };
    let mut stages = [new("a"), new("b")];
    change(&mut stages);
    let [a, b] = stages;
    let engine = engine_with(&plan, [(2, a), (3, b)]);
    let (pool, files) = (pool(2), no_files());
    let ended = run(engine, &pool, &files, |s| s.keep_going = keep_going);
    if keep_going {
        assert!(ended.error.is_none());
        assert_eq!(ended.failed.len(), 1);
        assert!(ended.failed[0].to_string().contains("filter"));
    } else if let Some(error) = &ended.error {
        panic!("{error:?}");
    }
    let results = ended.results.iter().filter_map(|result| match result {
        StageResult::WriteLas(taken) => Some(taken.clone()),
        _ => None,
    });
    let results = results.collect();
    let noted = noted.into_inner().unwrap();
    let of = |place| {
        let calls = noted.iter().filter(|(chunk, _)| *chunk == place);
        calls.map(|(_, call)| call.clone()).collect()
    };
    (of(0), of(1), of(usize::MAX), results)
}

const OF_RUN: [&str; 4] = ["a finish", "b finish", "a result", "b result"];

#[test]
fn a_loaded_stage_ends_before_the_next_begins() {
    let (first, second, run, taken) = calls(
        Way::Loaded,
        &json!({}),
        |[_, b]| b.reads = Some((2, "points")),
        false,
    );
    let expected = [
        "a begin", "a points", "a take", "a end", "b begin", "b points", "b take", "b end",
        "a commit", "b commit", "a join", "b join",
    ];
    assert_eq!(first, expected);
    assert_eq!(second, expected);
    assert_eq!(run, OF_RUN);
    assert_eq!(taken[0], taken[1]);
    assert!(taken[0].iter().all(|n| n != "Some(0)"));
}

#[test]
fn a_streaming_stage_begins_and_ends_with_the_others() {
    // Those that lead in a loaded run too (EN-26).
    for way in [Way::Streaming, Way::Leading] {
        let reads = |[_, b]: &mut [Noted<'_>; 2]| b.reads = Some((2, "end"));
        let (first, _, run, _) = calls(way, &json!({}), reads, false);
        // One batch: each file is one unit.
        let expected = [
            "a begin", "b begin", "a points", "b points", "a take", "b take", "a end", "b end",
            "a commit", "b commit", "a join", "b join",
        ];
        assert_eq!(first, expected, "{way:?}");
        assert_eq!(run, OF_RUN);
    }
}

/// The stages that lead have ended before the first that gets the whole chunk begins,
/// with their products.
#[test]
fn what_leads_ends_before_the_chunk_is_there() {
    let stages = json!([
        {"algoname": "filter"}, {"algoname": "nothing", "loop": true}, {"algoname": "filter"},
    ]);
    let input = Input::new(&tiles(), &json!({}), &stages);
    let plan = input.plan();
    assert_eq!(plan.in_batches(), 1..2);
    let noted = Mutex::default();
    let new = |name, reads| Noted {
        name,
        calls: &noted,
        reads,
        empties: false,
        fails: None,
    };
    let (a, b) = (new("a", None), new("b", Some((1, "points"))));
    let ended = run(
        engine_with(&plan, [(1, a), (3, b)]),
        &pool(2),
        &no_files(),
        |_| {},
    );
    assert!(ended.error.is_none(), "{:?}", ended.error);
    let noted = noted.into_inner().unwrap();
    let of_first = noted.iter().filter(|(chunk, _)| *chunk == 0);
    let of_first: Vec<&String> = of_first.map(|(_, call)| call).collect();
    let expected = [
        "a begin", "a points", "a take", "a end", "b begin", "b points", "b take", "b end",
        "a commit", "b commit", "a join", "b join",
    ];
    assert_eq!(of_first, expected);
}

/// EN-46, whichever way.
#[test]
fn a_stage_behind_one_that_leaves_no_point_begins_and_ends() {
    for way in WAYS {
        let (first, _, _, taken) = calls(way, &json!({}), |[a, _]| a.empties = true, false);
        let of_b: Vec<&String> = first.iter().filter(|call| call.starts_with('b')).collect();
        assert_eq!(of_b, ["b begin", "b end", "b commit", "b join"]);
        assert_eq!(taken[1], ["Some(0)", "Some(0)"]);
        assert_ne!(taken[0], taken[1]);
    }
}

/// EN-44: nothing is committed, and the stages are told.
#[test]
fn a_chunk_that_fails_is_joined_without_output() {
    for way in WAYS {
        for call in ["begin", "points", "take", "end"] {
            let fails = |[_, b]: &mut [Noted<'_>; 2]| b.fails = Some((0, call));
            let (first, second, run, taken) = calls(way, &json!({}), fails, true);
            assert!(first.ends_with(&["a join".into(), "b join".into()]));
            assert!(!first.iter().any(|call| call.ends_with("commit")));
            assert!(second.contains(&"b commit".into()));
            assert_eq!(run, OF_RUN);
            for taken in taken {
                assert_eq!((taken.len(), &*taken[0]), (2, "None"), "{call}");
            }
        }
    }
}

/// EN-47: a chunk that is stopped does not come to the stages after, nor to their
/// sums.
#[test]
fn a_stopped_chunk_does_not_exist_for_the_stages_behind() {
    for metrics in [json!([]), json!(["count"])] {
        let stages = json!([
            {"algoname": "filter"}, {"algoname": "stop_if", "condition": "chunk_id_below",
             "index": 2}, {"algoname": "filter"}, {"algoname": "summarise", "metrics": metrics},
        ]);
        let input = Input::new(&tiles(), &json!({}), &stages);
        let plan = input.plan();
        let noted = Mutex::default();
        let new = |name| Noted {
            name,
            calls: &noted,
            reads: None,
            empties: false,
            fails: None,
        };
        let engine = engine_with(&plan, [(1, new("a")), (3, new("b"))]);
        let ended = run(engine, &pool(2), &no_files(), |_| {});
        assert!(ended.error.is_none());
        let [
            StageResult::WriteLas(a),
            StageResult::WriteLas(b),
            StageResult::Summary(summary),
        ] = &ended.results[..]
        else {
            panic!("{:?}", ended.results)
        };
        assert_eq!((a.len(), b.len()), (2, 1));
        assert_eq!(b[0], format!("Some({})", summary.npoints));
        assert_eq!(summary.area, plan.chunks().get(1).unwrap().core().area());
        let calls = noted.into_inner().unwrap();
        assert!(!calls.contains(&(0, "b begin".into())));
        assert!(!calls.contains(&(0, "b join".into())));
    }
}
