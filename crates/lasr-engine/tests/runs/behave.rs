//! What a run does beside the points: units decoded once, errors and panics in
//! their places, cancels, chunks that read nothing, estimates that are wrong.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use lasr_core::PointCloud;
use lasr_core::flags::BUFFERED;
use lasr_engine::platform::Signal;
use lasr_engine::reads::{Mode, Reader};
use lasr_engine::run::{RunOutcome, RunSettings, RunningChunk, Stages, run};
use lasr_engine::runner::{Error, Runner};
use serde_json::{Value, json};

use super::engine::{Input, Keep, keep, pipeline, pool, rows};
use super::made::{Kind, directory, extended, index, las, laz_in_chunks, write_in_chunks};
use super::random::{CUBE, Rng, las_of, stages, without_table};
use super::whole;

/// Points along X, 30 m of it from (990, 1990) on, in columns of 20 points over
/// 30 m of Y.
fn strips(points: u32) -> Vec<[f64; 2]> {
    let step = 30.0 / f64::from(points.div_ceil(20));
    let of = |i: u32| {
        let column = f64::from(i / 20) + 0.5;
        [990.0 + column * step, 1990.75 + f64::from(i % 20) * 1.5]
    };
    (0..points).map(of).collect()
}

pub fn strips_file(points: u32) -> Vec<u8> {
    let bounds = [990.0, 1990.0, 1020.0, 2020.0];
    las_of(&strips(points), [0.001; 2], [1000.0, 2000.0], bounds)
}

/// Counts, and does something where it is told to.
struct Do<F> {
    /// Told the step, the chunk and the batch.
    act: F,
}

impl<F: Fn(&str, usize, u64) -> Result<(), Error> + Sync> Stages for Do<F> {
    type State = u64;
    type Part = u64;
    type Output = u64;

    fn begin(&self, chunk: &RunningChunk<'_>) -> Result<u64, Error> {
        (self.act)("begin", chunk.plan().place(), 0)?;
        Ok(0)
    }

    fn points(
        &self,
        chunk: &RunningChunk<'_>,
        batch: u64,
        points: PointCloud,
    ) -> Result<u64, Error> {
        (self.act)("points", chunk.plan().place(), batch)?;
        Ok(points.len() as u64)
    }

    fn take(&self, chunk: &RunningChunk<'_>, state: &mut u64, part: u64) -> Result<(), Error> {
        (self.act)("take", chunk.plan().place(), 0)?;
        *state += part;
        Ok(())
    }

    fn end(&self, chunk: &RunningChunk<'_>, state: u64) -> Result<u64, Error> {
        (self.act)("end", chunk.plan().place(), 0)?;
        Ok(state)
    }
}

fn text<T>(run: &RunOutcome<T>) -> (Option<usize>, String) {
    let failure = run.outcome.error.as_ref().expect("an error");
    (failure.chunk, failure.error.to_string())
}

/// Hundreds of small chunks over one tile, and queries that overlap: each piece is
/// decoded once for all of them as long as the points that wait have room, and
/// otherwise again.
#[test]
fn a_piece_that_many_chunks_need_is_decoded_once() {
    let directory = directory();
    let data = strips_file(600);
    for kind in [Kind::Las, Kind::Laz, Kind::LazWithLax] {
        let path = write_in_chunks(&directory, "strips", &data, kind, CUBE, Some(200));
        let files = [path.to_str().unwrap().to_owned()];
        let mut queries: [Vec<f64>; 3] = Default::default();
        for i in 0..200 {
            queries[0].push(992.0 + f64::from(i % 20));
            queries[1].push(1993.0 + f64::from(i / 20) * 2.0);
            queries[2].push(3.0);
        }
        let circles = json!({"xcenter": queries[0], "ycenter": queries[1], "radius": queries[2]});
        for (catalog, reader) in [
            (json!({"chunk": 2.0, "buffer": 1.0}), json!({})),
            (json!({"buffer": 1.0}), circles),
        ] {
            let input = Input::of(pipeline(&files, &catalog, &reader, &stages(true, false)));
            let plan = input.plan();
            assert!(plan.chunks().len() >= 200);
            let pieces = match plan.source(0).unwrap().reader() {
                Reader::Plain(plain) => plain.pieces().len() as u64,
                _ => panic!("no octree"),
            };
            for threads in [1, 8] {
                let run = keep(&input.plan(), &pool(threads), RunSettings::default());
                assert!(run.outcome.error.is_none());
                assert_eq!(run.decoded.units, pieces, "{kind:?} {catalog}");
                assert_eq!(run.decoded.points, 600);
                if kind != Kind::Las {
                    continue;
                }
                let none = RunSettings {
                    shared_bytes: 0,
                    ..RunSettings::default()
                };
                let again = keep(&input.plan(), &pool(threads), none);
                assert!(again.decoded.units > 50, "{}", again.decoded.units);
                let points = |run: RunOutcome<Vec<(u64, PointCloud)>>| -> Vec<_> {
                    let all = run.outcome.results.into_iter().map(Option::unwrap);
                    all.map(|c| c.iter().map(|(_, c)| rows(c)).collect::<Vec<_>>())
                        .collect()
                };
                assert!(points(run) == points(again));
            }
        }
    }
}

/// A file without a chunk table is read in one pass, in batches, or in another by a
/// chunk that a later one is ahead of. With an ordered output, for which chunks wait
/// too, `shares` reads it.
#[test]
fn a_file_without_a_chunk_table_is_read_in_passes() {
    let directory = directory();
    let path = directory.0.join("cut.laz");
    std::fs::write(&path, without_table(laz_in_chunks(&strips_file(3000), 500))).unwrap();
    let files = [path.to_str().unwrap().to_owned()];
    for (catalog, chunks) in [(json!({}), 1), (json!({"chunk": 10.0, "buffer": 1.0}), 9)] {
        let input = Input::of(pipeline(&files, &catalog, &json!({}), &stages(true, false)));
        let plan = input.plan();
        assert_eq!(plan.chunks().len(), chunks);
        let is_sequential = match plan.source(0).unwrap().reader() {
            Reader::Plain(plain) => plain.pieces().iter().all(|p| p.is_sequential()),
            _ => false,
        };
        assert!(is_sequential);
        let expected = whole::points(&input, &plan);
        for threads in [1, 8] {
            let settings = RunSettings {
                cursor_points: 100,
                ..RunSettings::default()
            };
            let run = keep(&input.plan(), &pool(threads), settings);
            assert!(run.outcome.error.is_none());
            // Chunks that read by themselves, since a later one is ahead, take a
            // pass of their own.
            assert!(run.decoded.units >= 30, "{}", run.decoded.units);
            assert_eq!(run.decoded.units % 30, 0);
            let results = run.outcome.results.into_iter().map(Option::unwrap);
            for (chunk, expected) in results.zip(&expected) {
                assert!(chunks > 1 || chunk.len() == 30);
                let found: Vec<_> = chunk.iter().flat_map(|(_, c)| rows(c)).collect();
                assert!(found == *expected);
            }
        }
    }
}

/// The first error is the one that one thread would meet, whatever the threads do:
/// here that of the third node of eight, the sixth being damaged too. A `head n`
/// that the first two fill never comes to it.
#[test]
fn errors_stand_in_the_order_of_the_batches() {
    let directory = directory();
    let data = strips_file(4000);
    let path = write_in_chunks(&directory, "s", &data, Kind::Copc, CUBE, None);
    let files = [path.to_str().unwrap().to_owned()];
    let input = |reader: &Value, streams| {
        let stages = stages(streams, false);
        Input::of(pipeline(&files, &json!({}), reader, &stages))
    };
    let whole = input(&json!({}), true);
    let plan = whole.plan();
    let reads = plan.units(&plan.chunks().get(0).unwrap()).unwrap();
    let first_two: u64 = reads.sources[0].units[..2]
        .iter()
        .map(|u| u.unit.points())
        .sum();
    let nodes = reads.sources[0]
        .units
        .iter()
        .map(|u| u.unit.range().unwrap());
    let nodes: Vec<_> = nodes.collect();
    assert!(nodes.len() >= 4, "{}", nodes.len());
    let mut bytes = std::fs::read(&path).unwrap();
    for node in [2, 3] {
        let of = nodes[node].start as usize + 60..nodes[node].end as usize;
        bytes[of].fill(0xFF);
    }
    std::fs::write(&path, &bytes).unwrap();
    for streams in [true, false] {
        let mut told = BTreeSet::new();
        for threads in [1, 2, 8] {
            for _ in 0..5 {
                let input = input(&json!({}), streams);
                let run = keep(&input.plan(), &pool(threads), RunSettings::default());
                told.insert(text(&run));
            }
            let first = json!({"filter": [format!("head {first_two}")]});
            let run = keep(
                &input(&first, streams).plan(),
                &pool(threads),
                RunSettings::default(),
            );
            assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
            assert_eq!(run.decoded.units, 2);
        }
        assert_eq!(told.len(), 1, "{told:?}");
        let (chunk, text) = told.first().unwrap();
        assert_eq!(*chunk, Some(0));
        let at = text
            .split("at byte ")
            .nth(1)
            .and_then(|t| t.split(',').next());
        let at: u64 = at.unwrap_or_else(|| panic!("{text}")).parse().unwrap();
        assert!(nodes[2].contains(&at), "{text} {nodes:?}");
    }
}

/// A file of several pieces and one beside it on the east that needs little of it,
/// each piece decoded as seldom as can be. A chunk by file with a buffer learns the
/// boxes of the pieces of its neighbour, which the neighbour, or the other way round,
/// passes over then (IO-49), and nothing is decoded twice when the points can wait
/// (IO-50).
#[test]
fn the_boxes_of_pieces_are_learned() {
    let directory = directory();
    let beside = las_of(
        &[[1020.5, 2000.0], [1025.0, 2010.0]],
        [0.001; 2],
        [1000.0, 2000.0],
        [1020.5, 2000.0, 1025.0, 2010.0],
    );
    // One of the attributes of each: chunks of others share nothing.
    let others = [("t.las", beside.clone()), ("v.las", extended(beside))].map(|(name, data)| {
        let path = directory.0.join(name);
        std::fs::write(&path, data).unwrap();
        path
    });
    let buffer = json!({"buffer": 1.0});
    let grid = json!({"chunk": 10.0, "buffer": 0.5});
    let room = 256 << 20;
    // The file is of point format 1, or stored in layers; it comes first, or last.
    for (layered, is_first, catalog, shared, (units, looked)) in [
        (false, true, &buffer, room, (3, 0)),
        (false, true, &grid, room, (3, 0)),
        // Two pieces and the small file, one piece again, and the small file again.
        (false, true, &buffer, 0, (5, 0)),
        // The small one, both pieces for one of them, the small one, both pieces.
        (false, false, &buffer, 0, (6, 0)),
        // Both pieces are looked at, and the second alone decoded for the small one.
        (true, false, &buffer, 0, (5, 2)),
        (true, false, &buffer, room, (3, 0)),
        (true, true, &grid, room, (3, 0)),
    ] {
        let mut data = strips_file(100_000);
        if layered {
            data = extended(data);
        }
        let name = format!("{}{layered}", if is_first { "s" } else { "u" });
        let path = write_in_chunks(&directory, &name, &data, Kind::Laz, CUBE, Some(50_000));
        let mut files =
            [&path, &others[usize::from(layered)]].map(|p| p.to_str().unwrap().to_owned());
        if !is_first {
            files.reverse();
        }
        let what = format!("{layered} {is_first} {catalog} {shared}");
        let input = Input::of(pipeline(&files, catalog, &json!({}), &stages(true, false)));
        let plan = input.plan();
        // One chunk after the other, so that what the first learns is known, and one
        // piece after the other.
        let pool = pool(1);
        let mut runner = Runner::new(&pool, 1 << 30);
        runner.most = std::num::NonZeroUsize::MIN;
        let settings = RunSettings {
            shared_bytes: shared,
            ..RunSettings::default()
        };
        let run = run(&plan, &runner, settings, &[], &Keep);
        assert!(run.outcome.error.is_none());
        let decoded = (run.decoded.units, run.decoded.looked);
        assert_eq!(decoded, (units, looked), "{what}");
        let core = |c: &PointCloud| c.flags().iter().filter(|&f| f & BUFFERED == 0).count();
        let chunks = run.outcome.results.iter().flatten().flatten();
        let points = chunks.map(|(_, c)| core(c)).sum::<usize>();
        assert_eq!(points, 100_002, "{what}");
    }
}

/// A damaged piece is the error of the first chunk that needs it, whatever the
/// threads do: whether another looked at X and Y first, or decoded all of it for
/// others, or has its box.
#[test]
fn a_damaged_piece_is_an_error_of_who_needs_it() {
    let directory = directory();
    // Four pieces, one after the other along X.
    let data = extended(strips_file(200_000));
    let path = write_in_chunks(&directory, "s", &data, Kind::Laz, CUBE, Some(50_000));
    let mut bytes = std::fs::read(&path).unwrap();
    let last = {
        let file = las(bytes.clone());
        let units = file.units().unwrap().unwrap();
        assert_eq!(units.len(), 4);
        units[3].bytes().start as usize
    };
    // A chunk starts with a record, its count, and the lengths of its nine layers.
    // The last, that of the GPS times, gives all but four bytes to the one before.
    let length = usize::from(u16::from_le_bytes([bytes[105], bytes[106]]));
    let of = last + length + 4 + 7 * 4;
    let [before, own] = [of, of + 4].map(|at| {
        let four = bytes[at..at + 4].try_into().unwrap();
        u32::from_le_bytes(four)
    });
    bytes[of..of + 4].copy_from_slice(&(before + own - 4).to_le_bytes());
    bytes[of + 4..of + 8].copy_from_slice(&4u32.to_le_bytes());
    std::fs::write(&path, &bytes).unwrap();
    let files = [path.to_str().unwrap().to_owned()];
    let catalog = json!({"chunk": 10.0, "buffer": 1.0});
    let mut told = BTreeSet::new();
    for (threads, shared_bytes) in [(1, 0), (1, 256 << 20), (8, 0), (8, 1 << 20)] {
        let of = pipeline(&files, &catalog, &json!({}), &stages(true, false));
        let settings = RunSettings {
            shared_bytes,
            ..RunSettings::default()
        };
        let run = keep(&Input::of(of).plan(), &pool(threads), settings);
        told.insert(text(&run));
    }
    assert_eq!(told.len(), 1, "{told:?}");
    // The third of the first row, from X = 1010 on.
    let (chunk, text) = told.first().unwrap();
    assert_eq!(*chunk, Some(2), "{text}");
}

/// The runs over a LAZ file with this index beside it: of a query, whose chunk
/// decodes by itself, of a grid, whose chunks share the pieces, and of a file read
/// in one pass. With a point to a LAZ chunk, which takes long, the first alone.
fn indexed(data: &[u8], chunk: u32, index_of: &[u8], are_right: bool) {
    let directory = directory();
    let index = index(&las(index_of.to_vec()), ([1000.0, 2000.0, 0.0], 32.0));
    // The first point too: of a piece of many LAZ chunks the index then names the
    // first and others.
    let query = json!({"xmin": [989.0], "ymin": [1989.0], "xmax": [993.0], "ymax": [2005.0]});
    let laz = laz_in_chunks(data, chunk);
    for (name, bytes) in [("table", laz.clone()), ("none", without_table(laz))] {
        let path = directory.0.join(format!("{name}.laz"));
        std::fs::write(&path, bytes).unwrap();
        std::fs::write(path.with_extension("lax"), &index).unwrap();
        let files = [path.to_str().unwrap().to_owned()];
        for (catalog, reader) in [
            (json!({}), query.clone()),
            (json!({"chunk": 10.0, "buffer": 1.0}), json!({})),
        ] {
            if chunk == 1 && (name == "none" || catalog != json!({})) {
                continue;
            }
            let input = Input::of(pipeline(&files, &catalog, &reader, &stages(true, false)));
            let plan = input.plan();
            let what = format!("{name} {catalog}");
            for threads in [1, 8].into_iter().skip(usize::from(chunk == 1)) {
                let run = keep(&plan, &pool(threads), RunSettings::default());
                if are_right {
                    assert!(
                        run.outcome.error.is_none(),
                        "{what}: {:?}",
                        run.outcome.error
                    );
                    let results = run.outcome.results.into_iter().map(Option::unwrap);
                    for (chunk, expected) in results.zip(whole::points(&input, &plan)) {
                        let found: Vec<_> = chunk.iter().flat_map(|(_, c)| rows(c)).collect();
                        assert!(found == expected && !found.is_empty(), "{what}");
                    }
                } else {
                    let failure = run
                        .outcome
                        .error
                        .unwrap_or_else(|| panic!("{what}: no error"));
                    let is_told = matches!(
                        failure.error,
                        Error::Io(lasr_io::Error::IndexMismatch { .. })
                    );
                    assert!(is_told, "{what}: {failure:?}");
                }
            }
        }
    }
}

/// The points of a file, and the same in the opposite order.
fn and_reversed(points: u32) -> [Vec<u8>; 2] {
    let mut reversed = strips(points);
    reversed.reverse();
    let bounds = [990.0, 1990.0, 1020.0, 2020.0];
    let reversed = las_of(&reversed, [0.001; 2], [1000.0, 2000.0], bounds);
    [strips_file(points), reversed]
}

/// An index of other points would lose some without a word (IO-48).
#[test]
fn an_index_of_other_points_is_found_out() {
    let [data, reversed] = and_reversed(2000);
    indexed(&data, 300, &data, true);
    indexed(&data, 300, &reversed, false);
}

/// An index that is wrong only where the later chunks look: the chunk that decodes
/// the points for all finds nothing wrong with its own, and each other has to look
/// at its candidates among the points that it is given. Which chunk is told does not
/// depend on who decodes.
#[test]
fn each_chunk_holds_an_index_against_the_points_it_is_given() {
    let directory = directory();
    let mut points = strips(3000);
    let data = strips_file(3000);
    // The last 10 m, from X = 1010 on.
    points[2000..].reverse();
    let bounds = [990.0, 1990.0, 1020.0, 2020.0];
    let wrong = las_of(&points, [0.001; 2], [1000.0, 2000.0], bounds);
    let index = index(&las(wrong), ([1000.0, 2000.0, 0.0], 32.0));
    // One piece for all chunks.
    let laz = laz_in_chunks(&data, 5000);
    for (name, bytes) in [("table", laz.clone()), ("none", without_table(laz))] {
        let path = directory.0.join(format!("{name}.laz"));
        std::fs::write(&path, bytes).unwrap();
        std::fs::write(path.with_extension("lax"), &index).unwrap();
        let files = [path.to_str().unwrap().to_owned()];
        let queries = json!({"xmin": [991.0, 1000.0, 1011.0], "ymin": vec![1991.0; 3],
            "xmax": [996.0, 1006.0, 1016.0], "ymax": vec![2010.0; 3]});
        for streams in [true, false] {
            for (threads, shared_bytes) in [(1, 1 << 20), (8, 1 << 20), (8, 0)] {
                let of = pipeline(&files, &json!({}), &queries, &stages(streams, false));
                let input = Input::of(of);
                let settings = RunSettings {
                    shared_bytes,
                    ..RunSettings::default()
                };
                let run = keep(&input.plan(), &pool(threads), settings);
                let what = format!("{name} {streams} {threads} {shared_bytes}");
                let failure = run
                    .outcome
                    .error
                    .unwrap_or_else(|| panic!("{what}: no error"));
                let is_told = matches!(
                    failure.error,
                    Error::Io(lasr_io::Error::IndexMismatch { .. })
                );
                assert!(is_told && failure.chunk == Some(2), "{what}: {failure:?}");
            }
        }
    }
}

/// The same where pieces of many LAZ chunks are decoded whole. It needs no fixture:
/// the name puts it among the long tests that the nightly job runs.
#[test]
#[ignore = "takes a minute without optimizations"]
fn large_fixtures_an_index_beside_joined_pieces() {
    let [data, reversed] = and_reversed(17_000);
    indexed(&data, 1, &data, true);
    indexed(&data, 1, &reversed, false);
}

/// Where a chunk is, for another to wait for.
#[derive(Default)]
struct Reached(Mutex<BTreeSet<(usize, &'static str)>>, Condvar);

impl Reached {
    fn tell(&self, chunk: usize, step: &'static str) {
        self.0.lock().unwrap().insert((chunk, step));
        self.1.notify_all();
    }

    fn wait(&self, chunk: usize, step: &'static str) {
        let steps = self.0.lock().unwrap();
        let limit = Duration::from_secs(60);
        let is_there = |steps: &mut BTreeSet<_>| !steps.contains(&(chunk, step));
        let (_steps, waited) = self.1.wait_timeout_while(steps, limit, is_there).unwrap();
        assert!(!waited.timed_out(), "chunk {chunk} never came to {step}");
    }
}

/// Which chunks of a run fail, when the first is done before the second begins, or
/// begins once the second decodes for all and is over before that goes on.
fn failed(input: &Input, is_late: bool, threads: usize) -> (Vec<usize>, Option<u64>) {
    let reached = Reached::default();
    let act = |step: &str, chunk: usize, _: u64| {
        match (step, chunk) {
            ("begin", 0) if is_late => reached.wait(1, "take"),
            ("take", 1) if is_late => {
                reached.tell(1, "take");
                // Two run at once: the third begins when the first is over.
                reached.wait(2, "begin");
            }
            ("begin", 2) => reached.tell(2, "begin"),
            _ => {}
        }
        Ok(())
    };
    let settings = RunSettings {
        cursor_points: 100,
        ..RunSettings::default()
    };
    let pool = pool(threads);
    let mut runner = Runner::new(&pool, 1 << 30);
    runner.keep_going = true;
    runner.most = std::num::NonZeroUsize::new(1 + usize::from(is_late)).unwrap();
    let run = run(&input.plan(), &runner, settings, &[], &Do { act });
    assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
    let failed = run.outcome.failed.iter().map(|(chunk, _)| *chunk);
    (failed.collect(), run.outcome.results[0])
}

/// A chunk decodes three pieces, and what it saw of them serves another before the
/// first is taken and their boxes are learned: with no room for points, that one
/// needs none of them and decodes none.
#[test]
fn what_was_seen_of_a_piece_serves_who_comes_next() {
    let directory = directory();
    let row = |i: u32| [1000.0 + f64::from(i % 100) * 0.05, 2005.0];
    let points: Vec<_> = (0..300).map(row).collect();
    let bounds = [1000.0, 2000.0, 1100.0, 2010.0];
    let data = extended(las_of(&points, [0.001; 2], [1000.0, 2000.0], bounds));
    let mut laz = laz_in_chunks(&data, 100);
    laz[179..187].copy_from_slice(&1100.0f64.to_le_bytes());
    let path = directory.0.join("seen.laz");
    std::fs::write(&path, laz).unwrap();
    let queries = json!({"xmin": [1000.0, 1050.0], "ymin": vec![2000.0; 2],
        "xmax": [1010.0, 1060.0], "ymax": vec![2010.0; 2]});
    let files = [path.to_str().unwrap().to_owned()];
    let input = Input::of(pipeline(&files, &json!({}), &queries, &stages(true, false)));
    for (look_below, looked) in [(0.0, 0), (0.4, 3)] {
        let reached = Reached::default();
        let act = |step: &str, chunk: usize, batch: u64| {
            match (step, chunk, batch) {
                // The first piece holds the others back, which are done.
                ("points", 0, 0) => reached.wait(1, "end"),
                ("points", 0, 200) => reached.tell(0, "last"),
                ("begin", 1, _) => reached.wait(0, "last"),
                ("end", 1, _) => reached.tell(1, "end"),
                _ => {}
            }
            Ok(())
        };
        let settings = RunSettings {
            look_below,
            shared_bytes: 0,
            ..RunSettings::default()
        };
        let pool = pool(4);
        let runner = Runner::new(&pool, 1 << 30);
        let run = run(&input.plan(), &runner, settings, &[], &Do { act });
        assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
        assert_eq!(run.outcome.results, [Some(300), Some(0)]);
        assert_eq!((run.decoded.units, run.decoded.looked), (3, looked));
    }
}

/// A file with an index is damaged somewhere behind the first points. Whether the
/// first chunk decodes for the others, or reads by itself beside one that does, it
/// fails only when it needs a batch that cannot be read (EN-43).
#[test]
fn what_fails_does_not_depend_on_who_decodes() {
    let directory = directory();
    let data = strips_file(6000);
    let index = index(&las(data.clone()), ([1000.0, 2000.0, 0.0], 32.0));
    // The first 600 points; some on both sides of X = 1000; some at the end.
    let queries = json!({"xmin": [990.0, 991.0, 1015.0], "ymin": vec![1990.0; 3],
        "xmax": [993.0, 1018.0, 1019.0], "ymax": vec![2020.0; 3]});
    let laz = laz_in_chunks(&data, 10_000);
    let start = u32::from_le_bytes(laz[96..100].try_into().unwrap()) as usize;
    let table = i64::from_le_bytes(laz[start..start + 8].try_into().unwrap()) as usize;
    let at = |percent: usize| start + (table - start) * percent / 100;
    let write = |name: String, bytes: &[u8]| {
        let path = directory.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        std::fs::write(path.with_extension("lax"), &index).unwrap();
        let files = [path.to_str().unwrap().to_owned()];
        let stages = stages(true, false);
        Input::of(pipeline(&files, &json!({}), &queries, &stages))
    };
    // Read in one pass, and at an end somewhere: other bytes could give points
    // before they give an error, and those would speak against the index. The cells
    // that the first chunk needs end at about a quarter, and a batch is less than
    // two hundredths.
    let mut sound = BTreeSet::new();
    for percent in (23..29).chain([60]) {
        let cut = &without_table(laz.clone())[..at(percent)];
        let input = write(format!("{percent}.laz"), cut);
        let first = failed(&input, false, 1);
        let is_sound = !first.0.contains(&0);
        assert_eq!(first.1, is_sound.then_some(600), "{percent}");
        assert_eq!(first.0[usize::from(!is_sound)..], [1, 2], "{percent}");
        for (is_late, threads) in [(false, 4), (true, 1), (true, 4)] {
            let other = failed(&input, is_late, threads);
            assert_eq!(first, other, "{percent} {is_late} {threads}");
        }
        sound.insert(is_sound);
    }
    assert_eq!(sound.len(), 2, "every end lies on one side of the edge");
    // In one job: the whole piece cannot be decoded, and what the index names for
    // the first chunk can.
    let mut damaged = laz.clone();
    damaged[at(60)..table].fill(0xFF);
    let input = write("table.laz".into(), &damaged);
    for threads in [1, 4] {
        assert_eq!(failed(&input, false, threads), (vec![1, 2], Some(600)));
    }
}

/// The points outside the box of a file with an index are counted once, though its
/// own chunk reads all of it and its neighbours what the index names (DM-24).
#[test]
fn strays_of_a_file_with_an_index_are_counted_once() {
    let directory = directory();
    let mut paths = Vec::new();
    // Beside each other, and the first says that it ends 2 m before it does.
    let at = |x: f64| (0..200).map(move |i| [x + f64::from(i) * 0.05, 1995.0 + f64::from(i % 7)]);
    let declared = [
        [990.0, 1995.0, 997.99, 2001.0],
        [1000.0, 1995.0, 1009.95, 2001.0],
    ];
    for (kind, has_table) in [
        (Kind::Las, true),
        (Kind::LazWithLax, true),
        (Kind::LazWithLax, false),
    ] {
        paths.clear();
        for (x, declared) in [990.0, 1000.0].into_iter().zip(declared) {
            let points: Vec<_> = at(x).collect();
            let data = las_of(&points, [0.01; 2], [1000.0, 2000.0], declared);
            let name = format!("{kind:?}{has_table}{x}");
            let path = write_in_chunks(&directory, &name, &data, kind, CUBE, Some(50));
            std::fs::write(path.with_extension("lax"), index(&las(data), CUBE)).unwrap();
            if !has_table {
                std::fs::write(&path, without_table(std::fs::read(&path).unwrap())).unwrap();
            }
            paths.push(path.to_str().unwrap().to_owned());
        }
        for streams in [true, false] {
            let catalog = json!({"buffer": 5.0});
            let of = pipeline(&paths, &catalog, &json!({}), &stages(streams, false));
            let input = Input::of(of);
            for threads in [1, 8] {
                let run = keep(&input.plan(), &pool(threads), RunSettings::default());
                assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
                let outside: Vec<_> = run.strays.iter().map(|(s, n)| (*s, n.outside)).collect();
                assert_eq!(
                    outside,
                    [(0, 40)],
                    "{kind:?} {has_table} {streams} {threads}"
                );
            }
        }
    }
}

/// Each step of the stages may fail or panic, and the chunk before is complete.
#[test]
fn stages_that_fail_and_panic() {
    let directory = directory();
    let data = strips_file(2000);
    let path = write_in_chunks(&directory, "s", &data, Kind::Laz, CUBE, Some(300));
    let files = [path.to_str().unwrap().to_owned()];
    let catalog = json!({"chunk": 10.0, "buffer": 1.0});
    for streams in [true, false] {
        let input = Input::of(pipeline(
            &files,
            &catalog,
            &json!({}),
            &stages(streams, false),
        ));
        for step in ["begin", "points", "take", "end"] {
            for panics in [false, true] {
                for threads in [1, 8] {
                    let act = |at: &str, chunk: usize, _: u64| {
                        if at != step || chunk < 2 {
                            return Ok(());
                        }
                        assert!(!panics, "no {step}");
                        Err(Error::Stage(format!("no {step} of {chunk}").into()))
                    };
                    let (plan, pool) = (input.plan(), pool(threads));
                    let runner = Runner::new(&pool, 1 << 30);
                    let run = run(&plan, &runner, RunSettings::default(), &[], &Do { act });
                    let (chunk, text) = text(&run);
                    assert_eq!(chunk, Some(2));
                    let says = if panics { "a panic at" } else { "no " };
                    assert!(text.contains(says), "{text}");
                    assert!(run.outcome.results[..2].iter().all(Option::is_some));
                    // Nothing holds the source.
                    drop(plan);
                }
            }
        }
        // A run that keeps going goes on with the others.
        let act = |at: &str, chunk: usize, _: u64| {
            if at == "points" && chunk % 3 == 1 {
                return Err(Error::Stage("no points".into()));
            }
            Ok(())
        };
        let (plan, pool) = (input.plan(), pool(4));
        let mut runner = Runner::new(&pool, 1 << 30);
        runner.keep_going = true;
        let run = run(&plan, &runner, RunSettings::default(), &[], &Do { act });
        assert!(run.outcome.error.is_none());
        let failed: Vec<usize> = run.outcome.failed.iter().map(|(chunk, _)| *chunk).collect();
        let chunks = run.outcome.results.len();
        assert_eq!(failed, (1..chunks).step_by(3).collect::<Vec<_>>());
        let sound = run.outcome.results.iter().flatten().count();
        assert_eq!(sound, chunks - failed.len());
    }
}

/// A run that is interrupted at any moment ends soon, and one after it is as if it
/// had not been.
#[test]
fn a_run_is_cancelled_at_any_moment() {
    let directory = directory();
    let data = strips_file(800);
    let mut r = Rng::of(7);
    for kind in [Kind::Laz, Kind::Copc, Kind::Ept] {
        let path = write_in_chunks(&directory, "s", &data, kind, CUBE, Some(300));
        let files = [path.to_str().unwrap().to_owned()];
        let catalog = json!({"chunk": 5.0, "buffer": 1.0});
        for streams in [true, false] {
            let input = Input::of(pipeline(
                &files,
                &catalog,
                &json!({}),
                &stages(streams, false),
            ));
            let steps = AtomicU64::new(0);
            let count = |_: &str, _: usize, _: u64| {
                steps.fetch_add(1, SeqCst);
                Ok(())
            };
            let pool = pool(3);
            let whole = run(
                &input.plan(),
                &Runner::new(&pool, 1 << 30),
                RunSettings::default(),
                &[],
                &Do { act: count },
            );
            assert!(whole.outcome.error.is_none());
            let all = steps.swap(0, SeqCst);
            for _ in 0..3 {
                let at = r.below(all);
                steps.store(0, SeqCst);
                let input = Input::of(pipeline(
                    &files,
                    &catalog,
                    &json!({}),
                    &stages(streams, false),
                ));
                let plan = input.plan();
                let is_time = || (steps.load(SeqCst) > at).then_some(Signal::Interrupt);
                let mut runner = Runner::new(&pool, 1 << 30);
                runner.interrupted = &is_time;
                let ended = run(
                    &plan,
                    &runner,
                    RunSettings::default(),
                    &[],
                    &Do { act: count },
                );
                // It can be over before the signal is seen.
                if let Some(failure) = ended.outcome.error {
                    assert!(
                        matches!(failure.error, Error::Interrupted(_)),
                        "{failure:?}"
                    );
                }
            }
            let again = run(
                &input.plan(),
                &Runner::new(&pool, 1 << 30),
                RunSettings::default(),
                &[],
                &Do { act: count },
            );
            assert_eq!(again.outcome.results, whole.outcome.results);
        }
    }
}

/// `head n` spares what comes after, and what is wrong with it.
#[test]
fn head_reads_no_further() {
    let directory = directory();
    let data = strips_file(2000);
    let path = write_in_chunks(&directory, "s", &data, Kind::Las, CUBE, None);
    let files = [path.to_str().unwrap().to_owned()];
    let reader = json!({"filter": ["head 1250"]});
    for streams in [true, false] {
        let input = Input::of(pipeline(
            &files,
            &json!({}),
            &reader,
            &stages(streams, false),
        ));
        for threads in [1, 8] {
            let settings = RunSettings {
                // Batches of 500 points.
                record_bytes: 14_000,
                ..RunSettings::default()
            };
            let run = keep(&input.plan(), &pool(threads), settings);
            assert!(run.outcome.error.is_none());
            assert_eq!(run.decoded.units, 3);
            let points = run.outcome.results[0].as_ref().unwrap();
            assert_eq!(points.iter().map(|(_, c)| c.len()).sum::<usize>(), 1250);
        }
    }
}

/// A box that is far too wide gives estimates that are far too low: they are made
/// again once the first chunk shows it, and the runner lets no more chunks in than
/// there is room for.
#[test]
fn a_wrong_box_corrects_the_estimates() {
    let directory = directory();
    let n = 250_000;
    let points: Vec<[f64; 2]> = (0..n)
        .map(|i: u32| [f64::from(i % 1000) * 0.1, f64::from(i / 1000) * 0.1])
        .collect();
    let data = las_of(
        &points,
        [0.01; 2],
        [0.0; 2],
        [-5000.0, -5000.0, 5000.0, 5000.0],
    );
    let path = directory.0.join("wide.las");
    std::fs::write(&path, data).unwrap();
    let files = [path.to_str().unwrap().to_owned()];
    // Each has all of the points.
    let ones = vec![50.0; 6];
    let reader = json!({"xcenter": ones, "ycenter": ones, "radius": vec![300.0; 6]});
    let input = Input::of(pipeline(&files, &json!({}), &reader, &stages(false, false)));
    let plan = input.plan();
    assert_eq!((plan.mode(), plan.chunks().len()), (Mode::Loaded, 6));
    let estimate = plan.units(&plan.chunks().get(0).unwrap()).unwrap().estimate;
    assert!(estimate.reads.kept < 10_000.0, "{estimate:?}");
    let per_chunk = f64::from(n) * estimate.per_point;
    let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let told = Mutex::new(Vec::new());
    let act = |step: &str, chunk: usize, _: u64| {
        match step {
            "points" => {
                let now = running.fetch_add(1, SeqCst) + 1;
                // Those that ran before anything was known.
                if chunk > 2 {
                    most.fetch_max(now, SeqCst);
                }
                std::thread::sleep(Duration::from_millis(5));
                told.lock().unwrap().push(chunk);
            }
            "end" => {
                running.fetch_sub(1, SeqCst);
            }
            _ => {}
        }
        Ok(())
    };
    let pool = pool(1);
    // Room for one, and for the units of others.
    let runner = Runner::new(&pool, ((estimate.memory as f64 + per_chunk) * 1.7) as u64);
    let run = run(&plan, &runner, RunSettings::default(), &[], &Do { act });
    assert!(run.outcome.error.is_none());
    assert!(run.outcome.results.iter().all(|r| *r == Some(u64::from(n))));
    assert_eq!(most.load(SeqCst), 1);
    // Those let in with the real size find room one by one, none too large.
    assert_eq!(run.outcome.warnings, []);
}

/// A chunk that `stop_if` stops first of all reads nothing; it begins and ends.
#[test]
fn chunks_that_read_nothing_begin_and_end() {
    let directory = directory();
    let path = directory.0.join("s.las");
    std::fs::write(&path, strips_file(2000)).unwrap();
    let files = [path.to_str().unwrap().to_owned()];
    let nothing = json!([{"algoname": "nothing", "read": false, "stream": false, "loop": false}]);
    let catalog = json!({"chunk": 10.0});
    let input = Input::of(pipeline(&files, &catalog, &json!({}), &nothing));
    let plan = input.plan();
    assert_eq!(plan.mode(), Mode::NoPoints);
    let chunks = plan.chunks().len();
    let steps = Mutex::new(Vec::new());
    let act = |step: &str, chunk: usize, _: u64| {
        steps.lock().unwrap().push((chunk, step.to_owned()));
        Ok(())
    };
    let start = Instant::now();
    let pool = pool(2);
    let run = run(
        &plan,
        &Runner::new(&pool, 1),
        RunSettings::default(),
        &[],
        &Do { act },
    );
    assert!(start.elapsed() < Duration::from_secs(60));
    assert_eq!(run.outcome.results, vec![Some(0); chunks]);
    assert_eq!(run.decoded.units, 0);
    let mut steps = steps.into_inner().unwrap();
    steps.sort();
    let of = |chunk| ["begin", "end"].map(|step| (chunk, step.to_owned()));
    assert_eq!(steps, (0..chunks).flat_map(of).collect::<Vec<_>>());
}
