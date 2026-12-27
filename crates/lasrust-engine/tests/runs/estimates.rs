//! Which chunks run beside others: by the box that a source declares, by what its
//! first units say of that box (D240), and by what chunks turn out to keep (EN-24).

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use lasrust_core::{PointCloud, SourcePlaces};
use lasrust_engine::reads::{Mode, ReadPlan};
use lasrust_engine::run::{RunSettings, RunningChunk, Stages, run};
use lasrust_engine::runner::{Error, Runner, Warning};
use serde_json::json;

use super::behave::Do;
use super::engine::{Input, Keep, LIMIT, Watch, keep_in, pipeline, pool};
use super::made::{Directory, directory, extended, laz_in_chunks};
use super::random::{las_of, stages};

/// What a chunk with one unit in work takes beside its points and its bytes.
const DECODER: u64 = 5 << 19;

/// The chunks that have begun, for those that wait for one.
#[derive(Default)]
struct Begun {
    chunks: Mutex<BTreeSet<usize>>,
    changed: Condvar,
}

impl Begun {
    fn begins(&self, chunk: usize) {
        self.chunks.lock().unwrap().insert(chunk);
        self.changed.notify_all();
    }

    /// Whether a chunk begins within a time.
    fn has(&self, chunk: usize, within: Duration) -> bool {
        let begun = self.chunks.lock().unwrap();
        let wait = &self.changed;
        let waited = wait.wait_timeout_while(begun, within, |begun| !begun.contains(&chunk));
        waited.unwrap().0.contains(&chunk)
    }
}

/// Stages of which the first, when it is told to, leads and deletes every point.
struct Deletes<F> {
    does: bool,
    then: Do<F>,
}

impl<F: Fn(&str, usize, u64) -> Result<(), Error> + Sync> Stages for Deletes<F> {
    type State = u64;
    type Part = u64;
    type Output = u64;

    fn begin(&self, chunk: &RunningChunk<'_>) -> Result<u64, Error> {
        self.then.begin(chunk)
    }

    fn points(&self, chunk: &RunningChunk<'_>, n: u64, points: PointCloud) -> Result<u64, Error> {
        self.then.points(chunk, n, points)
    }

    fn lead(
        &self,
        chunk: &RunningChunk<'_>,
        batch: u64,
        points: PointCloud,
    ) -> Result<(PointCloud, Option<u64>), Error> {
        if !self.does {
            return Ok((points, None));
        }
        (self.then.act)("lead", chunk.plan().place(), batch)?;
        Ok((PointCloud::new(points.schema().clone(), 0), Some(0)))
    }

    fn take(&self, _: &RunningChunk<'_>, state: &mut u64, part: u64) -> Result<(), Error> {
        *state += part;
        Ok(())
    }

    fn end(&self, chunk: &RunningChunk<'_>, state: u64) -> Result<u64, Error> {
        self.then.end(chunk, state)
    }
}

/// `rows` rows of points, 100 for each metre of X, 0.1 m apart: 100 m by as many
/// decimetres.
fn grid(rows: u32) -> Vec<[f64; 2]> {
    let of = |i: u32| [f64::from(i % 1000) * 0.1, f64::from(i / 1000) * 0.1];
    (0..rows * 1000).map(of).collect()
}

/// A file with these points and a box, uncompressed or in LAZ chunks of 1,000 points.
fn file(directory: &Directory, points: &[[f64; 2]], declared: [f64; 4], is_laz: bool) -> String {
    let mut data = las_of(points, [0.01; 2], [0.0; 2], declared);
    if is_laz {
        data = laz_in_chunks(&extended(data), 1000);
    }
    let path = directory.0.join(if is_laz { "f.laz" } else { "f.las" });
    std::fs::write(&path, data).unwrap();
    path.to_str().unwrap().to_owned()
}

/// Chunks that are rectangles: west, south, east and north of each.
fn rectangles(file: &str, all: &[[f64; 4]]) -> Input {
    let of = |edge: usize| all.iter().map(|r| r[edge]).collect::<Vec<_>>();
    let reader = json!({"xmin": of(0), "ymin": of(1), "xmax": of(2), "ymax": of(3)});
    let files = [file.to_owned()];
    Input::of(pipeline(&files, &json!({}), &reader, &stages(false, false)))
}

/// The memory of the first chunk and its bytes for a point, as the plan has them.
fn estimate(plan: &ReadPlan<'_>) -> (u64, f64) {
    let first = plan.chunks().get(0).unwrap();
    let estimate = plan.units(&first).unwrap().estimate;
    // The records that a decoder makes are as long as the columns, or shorter.
    let records = estimate.decoding - estimate.reads.largest_bytes;
    (estimate.memory + records + DECODER, estimate.per_point)
}

/// A box that is far too wide gives estimates that are far too low, for every chunk:
/// none starts beside another for which there is no room, not even while nothing is
/// known of the file.
#[test]
fn chunks_wait_until_a_wrong_box_is_known() {
    let directory = directory();
    let n = 250_000;
    let path = file(
        &directory,
        &grid(n / 1000),
        [-5000.0, -5000.0, 5000.0, 5000.0],
        false,
    );
    // Each has all of the points.
    let input = rectangles(&path, &[[-300.0, -300.0, 300.0, 300.0]; 6]);
    let plan = input.plan();
    assert_eq!((plan.mode(), plan.chunks().len()), (Mode::Loaded, 6));
    let (memory, per_point) = estimate(&plan);
    let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let act = |step: &str, _: usize, _: u64| {
        match step {
            "begin" => {
                most.fetch_max(running.fetch_add(1, SeqCst) + 1, SeqCst);
            }
            "points" => std::thread::sleep(Duration::from_millis(5)),
            "end" => {
                running.fetch_sub(1, SeqCst);
            }
            _ => {}
        }
        Ok(())
    };
    let pool = pool(1);
    // Room for one, and for the units of others.
    let memory = (memory as f64 + f64::from(n) * per_point) * 1.7;
    let runner = Runner::new(&pool, memory as u64);
    let run = run(&plan, &runner, RunSettings::default(), &[], &Do { act });
    assert!(run.outcome.error.is_none());
    assert!(run.outcome.results.iter().all(|r| *r == Some(u64::from(n))));
    assert_eq!(most.load(SeqCst), 1);
    // Those let in with the real size find room one by one, none too large.
    assert_eq!(run.outcome.warnings, []);
}

/// With a right box the first units of a file are enough for others to start, long
/// before the chunk that decoded them is done.
#[test]
fn chunks_start_once_the_first_units_agree_with_the_box() {
    let directory = directory();
    let n = 100_000;
    let path = file(&directory, &grid(n / 1000), [0.0, 0.0, 99.9, 9.9], true);
    let of = |i: u32| [0.0, 2.5 * f64::from(i), 99.9, 2.5 * f64::from(i) + 2.45];
    let few = [40.0, 1.0, 40.2, 1.2];
    let (least, per_point) = estimate(&rectangles(&path, &[few]).plan());
    // The second first chunk keeps the last five pieces alone.
    let last = [0.0, 9.45, 99.9, 9.95];
    for (first, expected) in [(of(0), n), (last, n / 100 * 75 + 5000)] {
        let input = rectangles(&path, &[first, of(1), of(2), of(3)]);
        let plan = input.plan();
        let begun = Begun::default();
        let act = |step: &str, chunk: usize, _: u64| {
            match (step, chunk) {
                ("begin", _) => begun.begins(chunk),
                // All of its units were decoded, and it holds its points.
                ("points", 0) => assert!(begun.has(1, LIMIT), "chunk 1 waits for its end"),
                _ => {}
            }
            Ok(())
        };
        let pool = pool(1);
        // Two of two units at once, with a quarter of the points each, times 1.5, and
        // not one that may have all of them beside one of these.
        let points = f64::from(n) * per_point;
        let runner = Runner::new(&pool, points as u64 + 2 * (least + DECODER));
        let settings = RunSettings {
            look_below: 100.0,
            ..RunSettings::default()
        };
        let run = run(&plan, &runner, settings, &[], &Do { act });
        assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
        let found: u64 = run.outcome.results.iter().flatten().sum();
        assert_eq!(found, u64::from(expected));
    }
}

/// The same where each file is of one chunk, whose units no other needs: also when it
/// only looks at them.
#[test]
fn the_first_units_of_a_chunk_alone_agree_with_the_box() {
    let directories = [directory(), directory()];
    let n = 200_000;
    let large = file(
        &directories[0],
        &grid(n / 1000),
        [0.0, 0.0, 99.9, 19.9],
        true,
    );
    let far = file(&directories[1], &[[500.0, 500.0]], [500.0; 4], true);
    let (least, per_point) = estimate(&rectangles(&far, &[[499.0, 499.0, 501.0, 501.0]]).plan());
    let files = [large, far];
    // A quarter from pieces that it decodes, and the last five of those that it looks at.
    for (south, north, look_below, expected) in
        [(0.0, 4.95, 0.0, n / 4), (19.45, 19.95, 100.0, 5000)]
    {
        let reader = json!({"xmin": [0.0, 499.0], "ymin": [south, 499.0],
            "xmax": [99.9, 501.0], "ymax": [north, 501.0]});
        let input = Input::of(pipeline(&files, &json!({}), &reader, &stages(false, false)));
        let plan = input.plan();
        let begun = Begun::default();
        let act = |step: &str, chunk: usize, _: u64| {
            match (step, chunk) {
                ("begin", _) => begun.begins(chunk),
                ("points", 0) => assert!(begun.has(1, LIMIT), "chunk 1 waits for its end"),
                _ => {}
            }
            Ok(())
        };
        let pool = pool(1);
        // The first with a quarter of the points, times 1.5, and not with all of them.
        let points = f64::from(n) * per_point * 0.7;
        let runner = Runner::new(&pool, points as u64 + 2 * (least + DECODER));
        let settings = RunSettings {
            look_below,
            ..RunSettings::default()
        };
        let run = run(&plan, &runner, settings, &[], &Do { act });
        assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
        assert_eq!(run.outcome.results, [Some(u64::from(expected)), Some(1)]);
    }
}

/// Points as many as told in 1 m² at (10, 10), and four at the corners of the box that
/// the file declares: it is right, and says nothing of where the points are.
fn cluster(directory: &Directory, n: u32) -> String {
    let of = |i: u32| {
        let [column, row] = [i % 100, i / 100 % 100].map(|v| f64::from(v) * 0.01);
        [10.0 + column, 10.0 + row]
    };
    let mut points = vec![[0.0, 0.0], [100.0, 0.0], [0.0, 100.0], [100.0, 100.0]];
    points.extend((0..n).map(of));
    file(directory, &points, [0.0, 0.0, 100.0, 100.0], false)
}
const AROUND_CLUSTER: [f64; 4] = [8.0, 8.0, 13.0, 13.0];

/// A chunk that keeps more than it was let in with counts with that while it runs, but
/// not when a stage that leads left nothing of it.
#[test]
fn a_chunk_counts_with_what_it_keeps() {
    counts_with_what_it_keeps(false);
    counts_with_what_it_keeps(true);
}

fn counts_with_what_it_keeps(deletes: bool) {
    let directory = directory();
    // Too few to say how wrong the estimates of the file are.
    let n = 90_000;
    let path = cluster(&directory, n);
    let nothing = [40.0, 40.0, 41.0, 41.0];
    let input = rectangles(&path, &[nothing, AROUND_CLUSTER, nothing]);
    let plan = input.plan();
    let (memory, per_point) = estimate(&plan);
    let begun = Begun::default();
    let (has_all, all) = (Mutex::new(false), Condvar::new());
    let act = |step: &str, chunk: usize, _: u64| {
        match (step, chunk) {
            ("begin", _) => begun.begins(chunk),
            // The first ends once the second has its points: only then the third
            // can start.
            ("end", 0) => {
                let wait = all.wait_timeout_while(has_all.lock().unwrap(), LIMIT, |has| !*has);
                assert!(*wait.unwrap().0, "chunk 1 did not run beside chunk 0");
            }
            // All were taken, and only now the first ends: the third would wait if this
            // one counted with what was read.
            ("end", 1) if deletes => {
                *has_all.lock().unwrap() = true;
                all.notify_all();
                assert!(begun.has(2, LIMIT), "chunk 2 waits for chunk 1");
            }
            ("points", 1) => {
                *has_all.lock().unwrap() = true;
                all.notify_all();
                let beside = begun.has(2, Duration::from_millis(200));
                assert!(!beside, "chunk 2 started beside chunk 1");
            }
            _ => {}
        }
        Ok(())
    };
    let pool = pool(1);
    // Two as they are estimated, and half of the points.
    let points = f64::from(n) * per_point;
    let mut runner = Runner::new(&pool, 2 * memory + points as u64 / 2);
    runner.most = 2.try_into().unwrap();
    let does = deletes;
    let stages = Deletes {
        does,
        then: Do { act },
    };
    let run = run(&plan, &runner, RunSettings::default(), &[], &stages);
    assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
    let kept = if deletes { 0 } else { u64::from(n) };
    assert_eq!(run.outcome.results, [Some(0), Some(kept), Some(0)]);
}

/// EN-41: a stage that leads gets each batch with its number, that of a streaming run.
#[test]
fn a_batch_has_its_number_where_stages_lead() {
    let directory = directory();
    let path = file(&directory, &grid(10), [0.0, 0.0, 100.0, 1.0], true);
    let numbers = |streams: bool, step: &str| {
        let files = [path.clone()];
        let stages = stages(streams, false);
        let input = Input::of(pipeline(&files, &json!({}), &json!({}), &stages));
        let plan = input.plan();
        assert_eq!(plan.mode() == Mode::Streaming, streams);
        let all = Mutex::new(Vec::new());
        let act = |at: &str, _: usize, batch: u64| {
            if at == step {
                all.lock().unwrap().push(batch);
            }
            Ok(())
        };
        let stages = Deletes {
            does: !streams,
            then: Do { act },
        };
        let pool = pool(2);
        let runner = Runner::new(&pool, 1 << 30);
        let run = run(&plan, &runner, RunSettings::default(), &[], &stages);
        assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
        let mut all = all.into_inner().unwrap();
        all.sort_unstable();
        all
    };
    let of_batches = numbers(true, "points");
    assert!(of_batches.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(of_batches.len() > 1, "{of_batches:?}");
    assert_eq!(numbers(false, "lead"), of_batches);
}

/// A chunk that runs counts with what it was let in with, corrected by the chunks
/// before it, and with what those find that end while it runs.
#[test]
fn a_chunk_counts_with_what_others_kept_since_it_began() {
    let directory = directory();
    let n = 400_000;
    let path = cluster(&directory, n);
    let everywhere = [-300.0, -300.0, 300.0, 300.0];
    let nothing = [40.0, 40.0, 41.0, 41.0];
    // As large as the box around the cluster, and one four times as large.
    let elsewhere = [60.0, 60.0, 65.0, 65.0];
    let wide = [5.0, 5.0, 15.0, 15.0];
    let input = rectangles(
        &path,
        &[
            everywhere,
            nothing,
            wide,
            elsewhere,
            AROUND_CLUSTER,
            nothing,
        ],
    );
    let plan = input.plan();
    let ended = Begun::default();
    let begun = Begun::default();
    let act = |step: &str, chunk: usize, _: u64| {
        match (step, chunk) {
            ("begin", 3) => {
                begun.begins(3);
                // It is a quarter too large by what `wide` kept, and four times that
                // by the one beside it.
                assert!(ended.has(4, LIMIT), "chunk 4 did not run beside chunk 3");
                let beside = begun.has(5, Duration::from_millis(300));
                assert!(!beside, "chunk 5 started beside chunk 3");
            }
            ("begin", _) => begun.begins(chunk),
            // So that chunk 3 cannot start before `wide` has told what it kept.
            ("end", 1) => assert!(ended.has(2, LIMIT), "chunk 2 did not run beside chunk 1"),
            ("end", _) => ended.begins(chunk),
            _ => {}
        }
        Ok(())
    };
    let pool = pool(1);
    let (memory, per_point) = estimate(&rectangles(&path, &[nothing]).plan());
    let points = f64::from(n) * per_point;
    let mut runner = Runner::new(&pool, 2 * memory + (0.9 * points) as u64);
    runner.most = 2.try_into().unwrap();
    let run = run(&plan, &runner, RunSettings::default(), &[], &Do { act });
    assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
}

/// A chunk that streams holds batches, whatever it keeps: others start beside it.
#[test]
fn chunks_that_stream_do_not_wait_for_the_first_units() {
    let directory = directory();
    let path = file(&directory, &grid(100), [-5e3, -5e3, 5e3, 5e3], true);
    let files = [path];
    let reader = json!({"xmin": [0.0, 0.0], "ymin": [0.0, 0.0], "xmax": [100.0, 100.0],
        "ymax": [100.0, 100.0]});
    let input = Input::of(pipeline(&files, &json!({}), &reader, &stages(true, false)));
    let plan = input.plan();
    assert_eq!((plan.mode(), plan.chunks().len()), (Mode::Streaming, 2));
    let (memory, _) = estimate(&plan);
    let begun = Begun::default();
    let act = |step: &str, chunk: usize, _: u64| {
        if step == "begin" {
            begun.begins(chunk);
            assert!(begun.has(1, LIMIT), "chunk 1 waits for chunk 0");
        }
        Ok(())
    };
    let pool = pool(1);
    let runner = Runner::new(&pool, 4 * memory);
    let run = run(&plan, &runner, RunSettings::default(), &[], &Do { act });
    assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
}

/// The first chunk of which the run says that it is too large, of chunks that run one
/// after the other, when `beyond` more points than estimated fit.
/// `deletes`: a stage that leads deletes every point.
fn too_large(input: &Input, beyond: f64, deletes: bool) -> Option<usize> {
    let plan = input.plan();
    let (memory, per_point) = estimate(&plan);
    let told = Mutex::new(None);
    let warn = |warning| {
        if let Warning::ChunkTooLarge { chunk, .. } = warning {
            told.lock().unwrap().get_or_insert(chunk);
        }
    };
    let pool = pool(1);
    let mut runner = Runner::new(&pool, memory + (beyond * per_point) as u64);
    runner.most = 1.try_into().unwrap();
    runner.warn = &warn;
    let act = |_: &str, _: usize, _: u64| Ok(());
    let stages = Deletes {
        does: deletes,
        then: Do { act },
    };
    let run = run(&plan, &runner, RunSettings::default(), &[], &stages);
    assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
    told.into_inner().unwrap()
}

/// The estimates of later chunks follow the boxes of the pieces, once those are known.
#[test]
fn estimates_follow_the_boxes_of_the_pieces() {
    let directory = directory();
    let everywhere = [[-300.0, -300.0, 300.0, 300.0]; 3];
    for (width, expected) in [(100.0, None), (5000.0, Some(1))] {
        let declared = [-width, -width, width, width];
        let path = file(&directory, &grid(40), declared, false);
        let found = too_large(&rectangles(&path, &everywhere), 20_000.0, false);
        assert_eq!(found, expected, "{width}");
    }
}

/// They follow what other chunks kept, when no box tells of it: the first was
/// estimated by the box of the file, and the third as the second, by that of its piece.
#[test]
fn estimates_follow_what_others_kept() {
    let directory = directory();
    for (n, expected) in [(90_000, None), (120_000, Some(2))] {
        let path = cluster(&directory, n);
        // The points that were read tell of the source, whatever a stage left of them:
        // how many it deletes of the next chunk is not known.
        for deletes in [false, true] {
            let input = rectangles(&path, &[AROUND_CLUSTER; 3]);
            let found = too_large(&input, 50_000.0, deletes);
            assert_eq!(found, expected, "{n}, {deletes}");
        }
    }
}

/// EN-26, D376: the stages lead as far as the last that can delete points, before the
/// first that adds an attribute.
#[test]
fn stages_lead_where_points_can_be_deleted() {
    let directory = directory();
    let path = file(&directory, &grid(1), [0.0, 0.0, 99.9, 0.0], false);
    let delete = json!({"algoname": "filter", "filter": ["Z > 1"]});
    let add = json!({"algoname": "add_attribute", "name": "more", "description": "x",
        "data_type": "double"});
    let remove = json!({"algoname": "remove_attributes", "names": ["Intensity"]});
    let rgb = json!({"algoname": "add_rgb"});
    let info = json!({"algoname": "info"});
    let whole = json!({"algoname": "nothing", "read": true});
    for (stages, expected) in [
        (json!([whole]), 0),
        (json!([remove, info, whole]), 0),
        (json!([add, delete, whole]), 0),
        (json!([rgb, delete, whole]), 0),
        (json!([whole, delete]), 0),
        (json!([delete, whole, delete]), 1),
        (json!([delete, remove, info, whole]), 1),
        (json!([remove, delete, info, delete, info, whole]), 4),
        (json!([delete, rgb, delete, whole]), 1),
    ] {
        let files = [path.clone()];
        let input = Input::of(pipeline(&files, &json!({}), &json!({}), &stages));
        let plan = input.plan();
        assert_eq!(plan.mode(), Mode::Loaded);
        assert_eq!(plan.in_batches().len(), expected, "{stages}");
    }
}

/// What the plan and the run take a chunk for when stages lead (EN-24, EN-26): all points
/// that it keeps, as wide as these stages leave them, whatever they delete; and what
/// the stages take themselves for the units in work alone.
#[test]
fn estimates_of_a_run_with_leading_stages() {
    let directory = directory();
    let path = file(&directory, &grid(40), [0.0, 0.0, 99.9, 3.9], false);
    let of = |stages: serde_json::Value| {
        let files = [path.clone()];
        let input = Input::of(pipeline(&files, &json!({}), &json!({}), &stages));
        let plan = input.plan();
        assert_eq!(plan.mode(), Mode::Loaded);
        let first = plan.chunks().get(0).unwrap();
        plan.units(&first).unwrap().estimate
    };
    let whole = json!({"algoname": "nothing", "read": true});
    let delete = json!({"algoname": "filter", "filter": ["Z > 1"]});
    let add = |n: u32| {
        json!({"algoname": "add_attribute", "name": format!("more{n}"), "description": "x",
               "data_type": "double"})
    };
    let plain = of(json!([whole]));
    let deleted = of(json!([delete, whole]));
    assert_eq!(deleted.reads.kept, plain.reads.kept);
    assert_eq!(deleted.per_point, plain.per_point);
    // Of a unit: a bit for the filter, the flags twice and the widest column.
    let [units, of_plain] = [&deleted, &plain].map(|e| e.decoding - e.reads.largest_bytes);
    assert!(units > of_plain, "{units} {of_plain}");
    assert_eq!(deleted.memory - plain.memory, units - of_plain);
    // What adds an attribute leads no more, with what comes after it (D376): the units are
    // as without it.
    let added = of(json!([delete, add(1), delete, whole]));
    let chunk = of(json!([whole, add(1), delete]));
    assert_eq!(added.decoding, deleted.decoding);
    assert_eq!(added.per_point, chunk.per_point);
    // Behind a stage that needs the chunk, each stage has all of its points.
    assert_eq!(chunk.decoding, plain.decoding);
    assert!(chunk.per_point > plain.per_point);
    // What was removed before does not come into the chunk.
    let remove = json!({"algoname": "remove_attributes", "names": ["Intensity"]});
    let reads = json!({"algoname": "filter", "filter": ["Intensity > 1"]});
    let removed = of(json!([reads, remove, delete, whole]));
    let kept = of(json!([reads, delete, whole]));
    assert_eq!(removed.per_point, kept.per_point - 2.0);
    assert_eq!(removed.decoding, kept.decoding);
}

/// The places that sources with scales of their own give stay with the points until the
/// chunk ends, and are there of the units in work too (DM-29).
#[test]
fn the_places_of_the_sources_are_in_the_estimate() {
    let of = |files: &[&str], last: serde_json::Value| {
        let of = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/synthetic/edges/scales"
        );
        let files = files.iter().map(|name| format!("{of}/{name}.las"));
        let files: Vec<String> = files.collect();
        let stages = json!([{"algoname": "filter", "filter": ["Z > 1"]}, last]);
        let input = Input::of(pipeline(
            &files,
            &json!({"chunk": 1000}),
            &json!({}),
            &stages,
        ));
        let plan = input.plan();
        assert_eq!((plan.mode(), plan.chunks().len()), (Mode::Loaded, 1));
        plan.units(&plan.chunks().get(0).unwrap()).unwrap().estimate
    };
    let mean = json!({"algoname": "rasterize", "res": 5, "method": "z_mean", "output": "*.tif"});
    let (one, both) = (of(&["fine"], mean.clone()), of(&["fine", "coarse"], mean));
    let places = SourcePlaces::BYTES as f64;
    assert_eq!(both.per_point, one.per_point + places);
    let without = of(
        &["fine", "coarse"],
        json!({"algoname": "nothing", "read": true}),
    );
    let of_units = both.decoding - without.decoding;
    assert_eq!(of_units as f64, both.reads.largest_points as f64 * places);
}

/// Who owns a point, a byte, is found as its unit is decoded, before the stages that lead,
/// and stays with it until the chunk ends (D407).
#[test]
fn the_owners_of_the_points_are_in_the_estimate() {
    let directory = directory();
    let path = file(&directory, &grid(40), [0.0, 0.0, 99.9, 3.9], false);
    let hulls = directory.0.join("hulls.geojson");
    let of = |more: Option<serde_json::Value>| {
        let mut stages = vec![
            json!({"algoname": "filter", "filter": ["Z > 1"]}),
            json!({"algoname": "triangulate", "uid": "t", "max_edge": 0, "use_attribute": "Z"}),
        ];
        stages.extend(more);
        let files = [path.clone()];
        let reader = json!({});
        let input = Input::of(pipeline(
            &files,
            &json!({"chunk": 50}),
            &reader,
            &stages.into(),
        ));
        let plan = input.plan();
        assert_eq!((plan.mode(), plan.in_batches().len()), (Mode::Loaded, 1));
        plan.units(&plan.chunks().get(0).unwrap()).unwrap().estimate
    };
    let without = of(None);
    let with = of(Some(
        json!({"algoname": "hulls", "connect": "t", "output": hulls}),
    ));
    assert_eq!(with.reads, without.reads);
    assert_eq!(with.decoding - without.decoding, with.reads.largest_points);
    assert!(with.per_point >= without.per_point + 1.0);
}

/// Runs a plan after `then`, with as many chunks that fail: the first file of the
/// catalog is closed at the end.
fn is_closed_after(input: &Input, then: impl FnOnce(), fails: usize) {
    let plan = input.plan();
    let open = Arc::downgrade(&plan.source(0).unwrap());
    assert!(open.strong_count() > 0, "the plan keeps it for its chunks");
    then();
    let pool = pool(2);
    let mut runner = Runner::new(&pool, 1 << 30);
    runner.keep_going = true;
    let run = run(&plan, &runner, RunSettings::default(), &[], &Keep);
    assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
    assert_eq!(run.outcome.failed.len(), fails);
    assert_eq!(open.strong_count(), 0, "it is open after the run");
}

/// A run closes the files that its chunks are done with, also those of a chunk that
/// did not begin since another of its files cannot be read.
#[test]
fn files_are_closed_when_their_last_chunk_ended() {
    let directory = directory();
    let sound = file(&directory, &grid(3), [0.0, 0.0, 99.9, 0.2], true);
    let halves = [[0.0, 0.0, 50.0, 1.0], [50.0, 0.0, 100.0, 1.0]];
    is_closed_after(&rectangles(&sound, &halves), || (), 0);
    // One chunk of both, the second of which is cut off once the run is planned.
    let cut = directory.0.join("cut.laz");
    std::fs::copy(&sound, &cut).unwrap();
    let files = [sound, cut.to_str().unwrap().to_owned()];
    let reader = json!({"xmin": 0.0, "ymin": 0.0, "xmax": 100.0, "ymax": 1.0});
    let input = Input::of(pipeline(&files, &json!({}), &reader, &stages(false, false)));
    let then = || std::fs::write(&cut, [0; 100]).unwrap();
    is_closed_after(&input, then, 1);
}

/// When the first units cannot be decoded, the chunks that wait for them go on once
/// the one that tried has ended, and each says so itself.
#[test]
fn first_units_that_fail_hold_nobody_back() {
    let directory = directory();
    let n = 20_000u32;
    let path = file(
        &directory,
        &grid(n / 1000),
        [-900.0, -900.0, 900.0, 900.0],
        true,
    );
    let mut data = std::fs::read(&path).unwrap();
    let start = u32::from_le_bytes(data[96..100].try_into().unwrap()) as usize;
    // Into the first point of each of the first ten pieces, all but the first of
    // which would otherwise be sound.
    let table = i64::from_le_bytes(data[start..start + 8].try_into().unwrap()) as usize;
    let length = (table - start - 8) / 20;
    for piece in 0..10 {
        let at = start + 8 + piece * length + length / 3;
        data[at..at + 60].fill(0xff);
    }
    std::fs::write(&path, data).unwrap();
    for threads in [1, 4] {
        let whole = [-10.0, -10.0, 110.0, 110.0];
        let input = rectangles(&path, &[whole; 5]);
        let plan = input.plan();
        let watch = Watch::new();
        let (is_late, ended) = (
            || watch.is_late(),
            |_: usize, _: Result<(), &Error>| watch.ended(),
        );
        let pool = pool(threads);
        // For one chunk alone.
        let mut runner = Runner::new(&pool, 1);
        runner.keep_going = true;
        runner.interrupted = &is_late;
        runner.ended = &ended;
        let run = run(&plan, &runner, RunSettings::default(), &[], &Keep);
        watch.tell(run.outcome.results.len(), "damaged pieces");
        assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
        let failed: Vec<usize> = run.outcome.failed.iter().map(|(chunk, _)| *chunk).collect();
        assert_eq!(failed, [0, 1, 2, 3, 4], "{threads} threads");
        // And without `keep_going` the first ends the run.
        let input = rectangles(&path, &[whole; 5]);
        let run = keep_in(1, &input.plan(), &pool, RunSettings::default());
        assert_eq!(run.outcome.error.unwrap().chunk, Some(0));
    }
}
