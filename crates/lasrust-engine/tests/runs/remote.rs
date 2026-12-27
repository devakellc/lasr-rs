//! Runs over sources on a server.

use std::path::Path;
use std::time::Duration;

use lasrust_core::PointCloud;
use lasrust_core::flags::BUFFERED;
use lasrust_engine::platform::Signal;
use lasrust_engine::run::{RunSettings, RunningChunk, Stages, run};
use lasrust_engine::runner::{Error, OrderedSink, Runner};
use lasrust_io::ept::MissingUnits;
use lasrust_io::{ByteSources, Catalog, CatalogOptions, Environment, HttpSettings};
use serde_json::json;

use super::behave::{strips, strips_file};
use super::engine::{Input, Keep, Push, Written, keep, pipeline, pool, rows, within};
use super::made::{KINDS, Kind, byte_sources, directory, write_in_chunks};
use super::random::{CUBE, Rng, cut, files, las_of, stages, without_table};
use super::server::Server;

/// Puts every file under a directory on the server.
fn put(server: &Server, directory: &Path, under: &str) {
    for entry in std::fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        let name = format!("{under}/{}", entry.file_name().to_str().unwrap());
        if entry.file_type().unwrap().is_dir() {
            put(server, &entry.path(), &name);
        } else {
            server.put(&name, std::fs::read(entry.path()).unwrap());
        }
    }
}

/// The location on the server of a file under a directory.
fn url(server: &Server, directory: &Path, file: &str, under: &str) -> String {
    let relative = Path::new(file).strip_prefix(directory).unwrap();
    let parts = relative.iter().map(|part| part.to_str().unwrap());
    server.url(&format!("{under}/{}", parts.collect::<Vec<_>>().join("/")))
}

/// The points of remote sources are those of local ones; also in the order of an
/// output with hardly any room, on a pool of one thread, where each waits for the
/// others: the network, the output, and the chunk that decodes a shared piece.
#[test]
fn remote_sources_give_the_points_of_local_ones() {
    check(1..2, 1);
}

/// More of them, for the nightly job.
#[test]
#[ignore = "takes minutes"]
fn large_fixtures_many_remote_sources_give_the_points_of_local_ones() {
    check(1..21, 4);
}

fn check(seeds: std::ops::Range<u64>, cuts: usize) {
    let server = Server::start();
    let pools = [1, 8].map(pool);
    let mut points = 0;
    for seed in seeds {
        let mut r = Rng::of(seed);
        // An index is not looked for beside a remote file.
        for kind in KINDS.into_iter().filter(|k| *k != Kind::LazWithLax) {
            let (files, directory) = files(&mut r, kind);
            let under = format!("/{seed}-{kind:?}");
            put(&server, &directory.0, &under);
            let urls = files.iter().map(|f| url(&server, &directory.0, f, &under));
            let urls: Vec<String> = urls.collect();
            for _ in 0..cuts {
                let (catalog, reader) = cut(&mut r);
                let what = format!("{seed} {kind:?} {catalog} {reader}");
                let streams = r.below(3) > 0;
                let stages = stages(streams, false);
                let local = Input::of(pipeline(&files, &catalog, &reader, &stages));
                let local = keep(&local.plan(), &pools[1], RunSettings::default());
                assert!(local.outcome.error.is_none());
                let clouds = local.outcome.results.into_iter().flatten().flatten();
                let expected: Vec<_> = clouds.flat_map(|(_, cloud)| rows(&cloud)).collect();
                points += expected.len();
                let input = Input::of(pipeline(&urls, &catalog, &reader, &stages));
                for pool in &pools {
                    let settings = RunSettings {
                        cursor_points: r.one(&[30, 1 << 18]),
                        shared_bytes: r.one(&[0, 5000, 1 << 20]),
                        ..RunSettings::default()
                    };
                    let mut written = Written::default();
                    let sink = OrderedSink::new(&mut written, 1000, None);
                    let plan = input.plan();
                    let run = within(&plan, pool, settings, &[&sink], &Push(&sink));
                    drop(sink);
                    let failed = run.outcome.failed;
                    assert!(failed.is_empty(), "{what} {failed:?}");
                    let expected = expected.iter().flatten().flat_map(|v| v.to_le_bytes());
                    assert!(written.0.into_iter().eq(expected), "{what}");
                }
            }
        }
    }
    assert!(points > 500, "{points}");
}

/// Each unit is asked for once, for all of the chunks that need it (IO-12).
#[test]
fn a_remote_unit_is_fetched_once() {
    let server = Server::start();
    for kind in [Kind::Las, Kind::Copc, Kind::Ept] {
        let mut r = Rng::of(3);
        let (files, directory) = files(&mut r, kind);
        let under = format!("/{kind:?}");
        put(&server, &directory.0, &under);
        let urls = [url(&server, &directory.0, &files[0], &under)];
        let catalog = json!({"chunk": 3.0, "buffer": 2.0});
        let input = Input::of(pipeline(&urls, &catalog, &json!({}), &stages(true, false)));
        let plan = input.plan();
        assert!(plan.chunks().len() > 9);
        let run = keep(&plan, &pool(4), RunSettings::default());
        assert!(run.outcome.error.is_none());
        let units: std::collections::BTreeSet<_> = plan
            .chunks()
            .iter()
            .flat_map(|c| plan.units(&c).unwrap().sources)
            .flat_map(|s| s.units)
            .map(|u| format!("{:?}", u.unit.id()))
            .collect();
        // And decoded once.
        assert_eq!(run.decoded.units, units.len() as u64, "{kind:?}");
        let asked = server.asked();
        if kind == Kind::Ept {
            let tiles = asked.iter().filter(|path| path.contains("ept-data"));
            let mut tiles: Vec<_> = tiles.collect();
            let all = tiles.len();
            tiles.sort();
            tiles.dedup();
            // The probe tile was opened with the catalog.
            assert_eq!(all, tiles.len(), "{tiles:?}");
        }
    }
}

/// The bytes of a unit are kept for each chunk that needs it, whatever its source,
/// so that they are not asked for again when there is no room for the points
/// (IO-12). When there is none for the bytes either they are, and that is counted
/// (IO-13); they are not when the points wait.
#[test]
fn units_are_not_fetched_again_for_want_of_room_for_points() {
    let server = Server::start();
    let directory = directory();
    let data = strips_file(1200);
    // Every strip crosses all of the file.
    let y: Vec<f64> = (0..8).map(|i| 1990.0 + 3.75 * f64::from(i)).collect();
    let reader = json!({"xmin": vec![990.0; 8], "xmax": vec![1020.0; 8],
        "ymin": y, "ymax": y.iter().map(|y| y + 3.7).collect::<Vec<_>>()});
    for (kind, has_table, threads) in [
        (Kind::Las, true, 1),
        (Kind::Laz, true, 8),
        (Kind::Laz, false, 1),
        (Kind::Copc, true, 8),
    ] {
        let name = format!("{kind:?}{has_table}");
        let file = write_in_chunks(&directory, &name, &data, kind, CUBE, Some(300));
        let mut bytes = std::fs::read(&file).unwrap();
        if !has_table {
            bytes = without_table(bytes);
        }
        let path = format!("/{}", file.file_name().unwrap().to_str().unwrap());
        server.put(&path, bytes);
        let streams = threads == 1;
        let run = |points: u64, bytes: u64, threads: usize| {
            let mut settings = HttpSettings::default();
            settings.scheduler.max_shared_bytes = bytes;
            let sources = ByteSources::new(settings, Environment::default());
            let stages = stages(streams, false);
            let of = pipeline(&[server.url(&path)], &json!({}), &reader, &stages);
            let input = Input::with(of, sources);
            let settings = RunSettings {
                shared_bytes: points,
                ..RunSettings::default()
            };
            let plan = input.plan();
            let of = || {
                let total = input.sources.counts().total;
                (total.points, total.metadata.requests)
            };
            let before = of();
            server.asked();
            let run = keep(&plan, &pool(threads), settings);
            assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
            let clouds = run.outcome.results.iter().flatten().flatten();
            let found: usize = clouds.map(|(_, cloud)| cloud.len()).sum();
            assert_eq!(found, 1200, "{name}");
            let counts = of();
            let requests = counts.0.requests - before.0.requests;
            // The pages of a hierarchy are not among the points.
            let pages = counts.1 - before.1;
            assert_eq!(server.asked().len() as u64, requests + pages, "{name}");
            let bytes = counts.0.bytes - before.0.bytes;
            (requests, bytes, counts.0.refetched, run.decoded.units)
        };
        let all = 1 << 20;
        let first = run(all, all, threads);
        assert_eq!(first.2, 0, "{name}");
        let what = format!("{name} {streams} {threads}");
        // The points wait: no bytes are needed again, also when none are kept.
        assert_eq!(run(all, 0, threads), first, "{what}");
        let without = run(0, all, threads);
        assert!(without.3 > first.3, "{what} {without:?}");
        if has_table {
            assert_eq!((without.0, without.1, without.2), (first.0, first.1, 0));
        } else {
            // One pass through the file, which nothing keeps, for each.
            assert_eq!(without.2, 7, "{what}");
        }
        // On one thread, where no two decode a unit at the same time.
        let nothing = run(0, 0, 1);
        assert!(nothing.0 > first.0 && nothing.1 > first.1, "{what}");
        assert!(nothing.2 > 0, "{what}");
    }
}

/// The bytes of the units that a chunk passes over, since another decoded them for it,
/// make room for others.
#[test]
fn a_unit_passed_over_makes_room() {
    let server = Server::start();
    let directory = directory();
    // Five pieces, one after the other along X, the last in a file of its own.
    let points = strips(15_000);
    let files = [
        (&points[..12_000], [990, 1014]),
        (&points[12_000..], [1014, 1020]),
    ];
    let urls = files.map(|(points, [west, east])| {
        let declared = [f64::from(west), 1990.0, f64::from(east), 2020.0];
        let data = las_of(points, [0.001; 2], [1000.0, 2000.0], declared);
        let name = format!("s{west}");
        let file = write_in_chunks(&directory, &name, &data, Kind::Laz, CUBE, Some(3000));
        let path = format!("/{name}.laz");
        server.put(&path, std::fs::read(file).unwrap());
        server.url(&path)
    });
    // The first chunk takes the first file, the second a strip along X of both, and
    // the third the second file.
    let reader = json!({"xmin": [990.0, 990.0, 1014.001], "xmax": [1013.9, 1020.0, 1020.0],
        "ymin": [1990.0, 1990.0, 1990.0], "ymax": [2020.0, 1991.0, 2020.0]});
    let run = |bytes_of: fn(&[u64]) -> u64| {
        let of = pipeline(&urls, &json!({}), &reader, &stages(true, false));
        let mut settings = HttpSettings::default();
        // The pieces are about as long as each other.
        let lengths = {
            let input = Input::of(of.clone());
            let plan = input.plan();
            let units = plan.units(&plan.chunks().get(1).unwrap()).unwrap();
            let units = units.sources.iter().flat_map(|s| &s.units);
            units.map(|unit| unit.bytes).collect::<Vec<_>>()
        };
        assert_eq!(lengths.len(), 5);
        settings.scheduler.max_shared_bytes = bytes_of(&lengths);
        let input = Input::with(of, ByteSources::new(settings, Environment::default()));
        let plan = input.plan();
        // The strip waits, and the points of the third chunk find no room.
        let settings = RunSettings {
            shared_bytes: 60_000,
            ..RunSettings::default()
        };
        let pool = pool(1);
        let mut runner = Runner::new(&pool, 1 << 30);
        runner.most = 1.try_into().unwrap();
        let run = run(&plan, &runner, settings, &[], &Keep);
        assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
        // The last piece is decoded for the second chunk, and again for the third.
        assert_eq!(run.decoded.units, 6);
        input.sources.counts().total.points.refetched
    };
    assert_eq!(run(|of| of[..4].iter().sum::<u64>() + of[4] / 2), 0);
    // There is no room for the last piece in any case.
    assert_eq!(run(|of| of[4] / 2), 1);
}

/// A tile that is not there fails the run, with the chunk that needs it, or is left
/// out with `--allow-missing`, and counted once (IO-17).
#[test]
fn a_missing_tile() {
    let server = Server::start();
    let mut r = Rng::of(3);
    let (files, directory) = files(&mut r, Kind::Ept);
    let ept = Path::new(&files[0]).parent().unwrap().to_owned();
    let mut tiles: Vec<_> = std::fs::read_dir(ept.join("ept-data")).unwrap().collect();
    tiles.sort_by_key(|tile| tile.as_ref().unwrap().path());
    assert!(tiles.len() > 1);
    let gone = tiles.last().unwrap().as_ref().unwrap().path();
    std::fs::remove_file(gone).unwrap();
    put(&server, &directory.0, "/m");
    let remote = url(&server, &directory.0, &files[0], "/m");
    for file in [files[0].clone(), remote] {
        let catalog = json!({"chunk": 5.0, "buffer": 1.0});
        let of = |streams| {
            let stages = stages(streams, false);
            pipeline(std::slice::from_ref(&file), &catalog, &json!({}), &stages)
        };
        for streams in [true, false] {
            for threads in [1, 8] {
                let input = Input::of(of(streams));
                let run = keep(&input.plan(), &pool(threads), RunSettings::default());
                let failure = run.outcome.error.expect("a missing tile");
                assert!(failure.chunk.is_some());

                let sources = byte_sources();
                let pipeline = of(streams);
                let files = &pipeline.catalog().files;
                let catalog = Catalog::build_with(
                    files,
                    &sources,
                    CatalogOptions {
                        missing: MissingUnits::Skip,
                        ..CatalogOptions::default()
                    },
                );
                let input = Input::made(pipeline, catalog.unwrap(), sources);
                let run = keep(&input.plan(), &pool(threads), RunSettings::default());
                assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
                let skipped = input.catalog.sources()[0].ept().unwrap().skipped();
                assert_eq!(skipped.count(), 1);
            }
        }
    }
}

/// A page of the hierarchy that is damaged, or not there, is the error of every
/// chunk that needs it, and asked for once.
#[test]
fn a_page_that_cannot_be_read_is_asked_for_once() {
    let server = Server::start();
    let directory = directory();
    let data = strips_file(2000);
    let file = write_in_chunks(&directory, "s", &data, Kind::Ept, CUBE, None);
    let file = file.to_str().unwrap();
    let hierarchy = Path::new(file).with_file_name("ept-hierarchy");
    let root = std::fs::read(hierarchy.join("0-0-0-0.json")).unwrap();
    let mut root: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&root).unwrap();
    // A page of its own for each node but the root and one with points, which is
    // looked for when the dataset is opened.
    let nodes: Vec<String> = root
        .keys()
        .filter(|k| k.starts_with("1-"))
        .cloned()
        .collect();
    let nodes = &nodes[1..];
    assert!(nodes.len() > 1);
    for node in nodes {
        root.insert(node.clone(), json!(-1));
    }
    let root = serde_json::Value::Object(root).to_string();
    for (under, is_there) in [("/damaged", true), ("/gone", false)] {
        put(&server, &directory.0, under);
        let remote = url(&server, &directory.0, file, under);
        let pages = remote.replace("ept.json", "ept-hierarchy/");
        let pages = &pages[server.url("").len()..];
        server.put(&format!("{pages}0-0-0-0.json"), root.clone());
        for node in nodes.iter().filter(|_| is_there) {
            // It names a node, and says nothing of its own.
            server.put(&format!("{pages}{node}.json"), "{\"3-0-0-0\": 1}");
        }
        let catalog = json!({"chunk": 1.0});
        let of = pipeline(&[remote], &catalog, &json!({}), &stages(true, false));
        let input = Input::of(of);
        let plan = input.plan();
        server.asked();
        let pool = pool(4);
        let mut runner = Runner::new(&pool, 1 << 30);
        runner.keep_going = true;
        let run = run(&plan, &runner, RunSettings::default(), &[], &Keep);
        assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
        let failed = run.outcome.failed.len();
        assert!(failed > 50, "{failed}");
        let asked = server.asked();
        let asked = asked
            .iter()
            .filter(|p| p.contains("ept-hierarchy/"))
            .count();
        // The others that were asked for with one that fails may be again.
        assert!((1..=16).contains(&asked), "{asked} for {failed} chunks");
    }
}

/// The remote benchmark query (plan 2.3) cut into chunks with buffers of 20 m, from
/// its recording: each tile is asked for once and decoded once (QR-4, IO-12), and
/// the points are those of the query in one piece. With 16 MiB for the tiles that
/// chunks share and nothing for their points, chunks that run one after the other
/// ask for some again, which are counted. It prints what `docs/benchmarks.md`
/// records.
#[test]
#[ignore = "needs the recording: tools/data/fetch.py --group replay, LASRUST_DATA"]
fn replay_of_the_remote_benchmark_query() {
    const SMALL: u64 = 16 << 20;
    let data = std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA");
    let recording = Path::new(&data).join("replay/AZ_BrawleyRillito_TL_2018");
    let server = Server::start();
    put(&server, &recording, "/r");
    let ept = [server.url("/r/ept.json")];
    let [xmin, ymin, xmax, ymax] = [-12_416_511.5, 3_755_441.5, -12_410_150.5, 3_761_802.5];
    let tiles = |asked: Vec<String>| {
        let tiles = asked.into_iter().filter(|path| path.contains("/ept-data/"));
        let mut tiles: Vec<_> = tiles.collect();
        let all = tiles.len();
        tiles.sort();
        tiles.dedup();
        (all, tiles.len())
    };
    let mut whole = None;
    let sizes = |streams, is_small| [2, 4, 8].map(|cuts| (cuts, streams, is_small));
    let cases = [
        [(1, true, false)].as_slice(),
        &sizes(true, false),
        &sizes(false, false),
    ];
    let small = [sizes(true, true), sizes(false, true)];
    let cases = cases
        .into_iter()
        .chain(small.iter().map(<[_; 3]>::as_slice));
    for &(cuts, streams, is_small) in cases.flatten() {
        let of = |i: u32| f64::from(i) / f64::from(cuts);
        let mut sides: [Vec<f64>; 4] = Default::default();
        for (row, column) in (0..cuts).flat_map(|r| (0..cuts).map(move |c| (r, c))) {
            sides[0].push(xmin + (xmax - xmin) * of(column));
            sides[1].push(ymin + (ymax - ymin) * of(row));
            sides[2].push(xmin + (xmax - xmin) * of(column + 1));
            sides[3].push(ymin + (ymax - ymin) * of(row + 1));
        }
        let [west, south, east, north] = sides;
        let reader = json!({"xmin": west, "ymin": south, "xmax": east, "ymax": north});
        let catalog = json!({"buffer": 20.0});
        let of = pipeline(&ept, &catalog, &reader, &stages(streams, false));
        server.asked();
        let mut http = HttpSettings::default();
        let mut settings = RunSettings::default();
        if is_small {
            http.scheduler.max_shared_bytes = SMALL;
            settings.shared_bytes = 0;
        }
        let input = Input::with(of, ByteSources::new(http, Environment::default()));
        let plan = input.plan();
        let pool = pool(8);
        let mut runner = Runner::new(&pool, 4 << 30);
        if is_small {
            // Chunks that run together take a tile before it is dropped.
            runner.most = std::num::NonZeroUsize::MIN;
        }
        let start = std::time::Instant::now();
        let run = run(&plan, &runner, settings, &[], &Core);
        let taken = start.elapsed();
        assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
        let points: u64 = run.outcome.results.iter().flatten().sum();
        let (all, once) = tiles(server.asked());
        let counts = input.sources.counts().total.points;
        println!(
            "{} chunks, {:?}{}: {points} points; {once} tiles, {all} requests, {} decoded, {} \
             bytes; {} again; peak {:?} MiB; {:.1} s",
            plan.chunks().len(),
            plan.mode(),
            if is_small { ", 16 MiB" } else { "" },
            run.decoded.units,
            counts.bytes,
            counts.refetched,
            run.outcome.peak_memory.map(|p| p >> 20),
            taken.as_secs_f64(),
        );
        // None again that is not counted, and at the default limits none at all.
        assert_eq!(all as u64 - counts.refetched, once as u64);
        if !is_small {
            assert_eq!((all, run.decoded.units), (once, once as u64));
        } else if cuts == 8 {
            assert!(counts.refetched > 0, "nothing was dropped");
        }
        // Queries hold their edges, and a point on a line between two is of both.
        let whole = *whole.get_or_insert(points);
        assert!(
            (whole..whole + whole / 1000).contains(&points),
            "{points} of {whole}"
        );
    }
}

/// Counts the core points.
struct Core;

impl Stages for Core {
    type State = u64;
    type Part = u64;
    type Output = u64;

    fn begin(&self, _: &RunningChunk<'_>) -> Result<u64, Error> {
        Ok(0)
    }

    fn points(&self, _: &RunningChunk<'_>, _: u64, points: PointCloud) -> Result<u64, Error> {
        Ok(points.flags().iter().filter(|&f| f & BUFFERED == 0).count() as u64)
    }

    fn take(&self, _: &RunningChunk<'_>, state: &mut u64, part: u64) -> Result<(), Error> {
        *state += part;
        Ok(())
    }

    fn end(&self, _: &RunningChunk<'_>, state: u64) -> Result<u64, Error> {
        Ok(state)
    }
}

/// A run that waits for a server ends when it is told to, long before the answers.
#[test]
fn a_run_that_waits_for_a_server_is_cancelled() {
    let server = Server::start();
    let mut r = Rng::of(5);
    // Loaded, with room for no chunk beside one whose first units are not here.
    let kinds = [Kind::Las, Kind::Copc, Kind::Ept].map(|kind| (kind, files(&mut r, kind)));
    let cases = kinds.iter().flat_map(|of| [(of, true), (of, false)]);
    for ((kind, (files, directory)), streams) in cases {
        let under = format!("/{kind:?}{streams}");
        put(&server, &directory.0, &under);
        let urls = files.iter().map(|f| url(&server, &directory.0, f, &under));
        let urls: Vec<String> = urls.collect();
        let input = Input::of(pipeline(
            &urls,
            &json!({}),
            &json!({}),
            &stages(streams, false),
        ));
        let plan = input.plan();
        // The hierarchy is there, the points are not.
        while plan
            .window(0, Default::default())
            .unwrap()
            .places
            .is_empty()
        {}
        server.delay(Duration::from_secs(120));
        server.asked();
        let is_asked = || (!server.asked().is_empty()).then_some(Signal::Interrupt);
        let pool = pool(1);
        let memory = if streams { 1 << 30 } else { 1 };
        let mut runner = Runner::new(&pool, memory);
        runner.interrupted = &is_asked;
        let start = std::time::Instant::now();
        let run = run(&plan, &runner, RunSettings::default(), &[], &Keep);
        // A request ends by itself after 30 s.
        assert!(
            start.elapsed() < Duration::from_secs(25),
            "{:?}",
            start.elapsed()
        );
        assert!(matches!(
            run.outcome.error.unwrap().error,
            Error::Interrupted(_)
        ));
        server.delay(Duration::ZERO);
    }
}
