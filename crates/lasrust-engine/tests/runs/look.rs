//! What a job looks at first, X and Y of a piece of a file whose box is not known,
//! changes nothing but the time (IO-49, EN-43).

use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use lasrust_engine::reads::{OpenSource, Reader, WindowLimits};
use lasrust_engine::run::{RunSettings, run};
use lasrust_engine::runner::Runner;
use serde_json::{Value, json};

use super::engine::{Input, Keep, Row, keep, pipeline, pool, rows};
use super::made::{Kind, directory, extended, las, laz_in_chunks};
use super::random::{Rng, cut, files, las_of, stages};

/// Damages pieces of a file here and there, not more than half of them. Some then
/// give an error, some for a part of their attributes, and some other points.
fn damage(r: &mut Rng, path: &str) {
    let mut bytes = std::fs::read(path).unwrap();
    // A file without a table is read in one pass, and nothing is looked at first.
    let file = las(bytes.clone());
    let Some(units) = file.units().unwrap() else {
        return;
    };
    let record = usize::from(u16::from_le_bytes([bytes[105], bytes[106]]));
    for unit in units {
        if r.below(3) != 0 {
            continue;
        }
        let at = |v: u64| usize::try_from(v).unwrap();
        let all = at(unit.bytes().start)..at(unit.bytes().end);
        // Behind the first record; the lengths of the layers come next, if any.
        let from = all.start + record + 4;
        let is_layered = bytes[104] & 0x3F >= 6;
        if is_layered && r.below(2) == 0 {
            // A layer is as good as empty, and the next one has the bytes of both.
            let of = from + 4 * r.below(8) as usize;
            let four = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            let both = four(of) + four(of + 4);
            let own = both.min(4);
            bytes[of..of + 4].copy_from_slice(&own.to_le_bytes());
            bytes[of + 4..of + 8].copy_from_slice(&(both - own).to_le_bytes());
        } else if from < all.end {
            let of = from + r.below((all.end - from) as u64) as usize;
            bytes[of] ^= 1 << r.below(8);
        }
    }
    std::fs::write(path, bytes).unwrap();
}

/// What a run gives: the points of each chunk, those that fail and by what, and the
/// points outside the boxes.
type Told = (Vec<Option<Vec<Row>>>, Vec<(usize, String)>, String);

fn told(input: &Input, threads: usize, most: usize, settings: RunSettings) -> (Told, u64) {
    let pool = pool(threads);
    // With the least room for points there is little for chunks too: they wait.
    let memory = if settings.shared_bytes == 0 {
        6 << 20
    } else {
        1 << 34
    };
    let mut runner = Runner::new(&pool, memory);
    runner.keep_going = true;
    runner.most = NonZeroUsize::new(most).unwrap();
    // Boxes are learned anew.
    let run = run(&input.plan(), &runner, settings, &[], &Keep);
    let failed = run.outcome.failed.iter();
    let failed = failed.map(|(chunk, error)| (*chunk, error.to_string()));
    let results = run.outcome.results.into_iter();
    let points = results.map(|chunk| {
        let chunk = chunk?;
        Some(chunk.iter().flat_map(|(_, cloud)| rows(cloud)).collect())
    });
    let told = (
        points.collect(),
        failed.collect(),
        format!("{:?}", run.strays),
    );
    (told, run.decoded.looked)
}

/// The runs of a seed: how many chunks failed, and how many pieces were looked at.
fn check(seed: u64) -> (usize, u64) {
    let mut r = Rng::of(seed);
    let (paths, _directory) = files(&mut r, Kind::Laz);
    if r.below(4) != 0 {
        paths.iter().for_each(|path| damage(&mut r, path));
    }
    let (catalog, reader) = cut(&mut r);
    let input = Input::of(pipeline(
        &paths,
        &catalog,
        &reader,
        &stages(r.below(2) == 0, false),
    ));
    let window = WindowLimits {
        chunks: 1 + r.below(30) as usize,
        ..WindowLimits::default()
    };
    let of = |shared_bytes, look_below| RunSettings {
        shared_bytes,
        look_below,
        window,
        ..RunSettings::default()
    };
    // Without a look, but where a piece cannot be decoded.
    let (expected, _) = told(&input, 1, 1, of(1 << 20, 0.0));
    let mut looks = 0;
    for (threads, most) in [(1, 1), (1, 3), (8, 16)] {
        for shared in [0, 3000, 1 << 20] {
            for look_below in [0.0, 0.4, 100.0] {
                let (found, looked) = told(&input, threads, most, of(shared, look_below));
                looks += looked;
                let name = Path::new(&paths[0]).display();
                let what = format!(
                    "{seed} {name} {catalog} {reader} {threads} {most} {shared} {look_below}"
                );
                assert_eq!(found.1, expected.1, "{what}");
                assert!(found.0 == expected.0, "{what}: other points");
                assert_eq!(found.2, expected.2, "{what}");
            }
        }
    }
    (expected.1.len(), looks)
}

#[test]
fn a_look_changes_nothing() {
    // Seeds of which chunks fail, and of which pieces are looked at, or both.
    let all = [136, 163, 1094].map(check).into_iter();
    let (failed, looks) = all.fold((0, 0), |(f, l), (failed, looks)| (f + failed, l + looks));
    assert!(
        failed > 0 && looks > 0,
        "{failed} failed, {looks} looked at"
    );
}

/// A file in layers, a LAZ chunk for each piece, all of as many points, and the box
/// that it declares.
fn layered(pieces: &[Vec<[f64; 2]>], [west, south, east, north]: [f64; 4]) -> Vec<u8> {
    let size = pieces[0].len();
    assert!(pieces.iter().all(|piece| piece.len() == size));
    let declared = [west, south, east, north];
    let data = las_of(&pieces.concat(), [0.001; 2], [1000.0, 2000.0], declared);
    let mut laz = laz_in_chunks(&extended(data), size as u32);
    for (at, edge) in [(179, east), (187, west), (195, north), (203, south)] {
        laz[at..at + 8].copy_from_slice(&edge.to_le_bytes());
    }
    laz
}

/// Queries from west to east over all of Y, each from and to an X.
fn strips(all: &[(f64, f64)]) -> Value {
    let [xmin, xmax]: [Vec<f64>; 2] = [
        all.iter().map(|strip| strip.0).collect(),
        all.iter().map(|strip| strip.1).collect(),
    ];
    let of = |y: f64| vec![y; all.len()];
    json!({"xmin": xmin, "xmax": xmax, "ymin": of(2000.0), "ymax": of(2010.0)})
}

/// Of how many pieces of a file the box is known.
fn known(source: &OpenSource) -> usize {
    match source.reader() {
        Reader::Plain(plain) => plain.boxes().known(),
        _ => panic!("no plain file"),
    }
}

/// The points outside the box of a file are counted in a piece too that a look
/// spared the only chunk that asked for it.
#[test]
fn strays_of_a_piece_that_is_passed_over_are_counted() {
    let directory = directory();
    let row = |from: f64, step: f64| -> Vec<_> {
        let x = |i: u32| from + f64::from(i) * step;
        (0..100).map(|i| [x(i), 2000.5]).collect()
    };
    // The first piece lies in the query; the last 10 points of the second lie east of
    // the box.
    let pieces = [row(1000.0, 0.01), row(1080.0, 0.101)];
    let path = directory.0.join("strays.laz");
    let declared = [1000.0, 2000.0, 1089.0, 2010.0];
    std::fs::write(&path, layered(&pieces, declared)).unwrap();
    let files = [path.to_str().unwrap().to_owned()];
    let query = strips(&[(1000.0, 1010.0)]);
    let input = Input::of(pipeline(&files, &json!({}), &query, &stages(true, false)));
    for (look_below, decoded) in [(0.0, (2, 0)), (0.4, (1, 2))] {
        for threads in [1, 4] {
            let settings = RunSettings {
                look_below,
                ..RunSettings::default()
            };
            let plan = input.plan();
            // Held, so that the boxes stay.
            let source = plan.source(0).unwrap();
            let run = keep(&plan, &pool(threads), settings);
            assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
            assert_eq!((run.decoded.units, run.decoded.looked), decoded);
            let outside: Vec<_> = run.strays.iter().map(|(s, n)| (*s, n.outside)).collect();
            assert_eq!(outside, [(0, 10)], "{look_below} {threads}");
            assert_eq!(known(&source), 2);
        }
    }
}

/// How many pieces are decoded, and of how many X and Y are first: a look that gives
/// nothing costs time.
#[test]
fn looks_stop_where_they_spare_nothing() {
    let directory = directory();
    let mut r = Rng::of(7);
    let mut within = |west: f64, east: f64| -> Vec<[f64; 2]> {
        let mut at = || [west + r.unit() * (east - west), 2000.0 + r.unit() * 10.0];
        (0..50).map(|_| at()).collect()
    };
    // Of each case 20 pieces, on 100 m along X.
    let everywhere: Vec<_> = (0..20).map(|_| within(1000.0, 1100.0)).collect();
    let mut east: Vec<_> = (0..20).map(|_| within(1065.0, 1100.0)).collect();
    let all_east = east.clone();
    east[0] = everywhere[0].clone();
    let [west, needs_all] = [(1000.0, 1015.0), (1070.0, 1090.0)];
    let look = RunSettings::default().look_below;
    let room = 1 << 20;
    for (what, pieces, queries, look_below, shared_bytes, decoded) in [
        // The first four, and then every eighth.
        ("all needed", &everywhere, &[west][..], look, room, (20, 6)),
        // The second chunk needs what the first does not, and would keep it.
        (
            "others need all",
            &all_east,
            &[west, needs_all],
            look,
            room,
            (20, 6),
        ),
        // It keeps nothing, which the first piece shows. All others are spared, and
        // the second chunk, which knows their boxes, looks at none again.
        ("no room", &east, &[west, needs_all], look, 0, (21, 20)),
        ("no region", &everywhere, &[], 100.0, room, (20, 0)),
        ("never", &all_east, &[west], 0.0, room, (20, 0)),
    ] {
        let path = directory.0.join(format!("{what}.laz"));
        let declared = [1000.0, 2000.0, 1100.0, 2010.0];
        std::fs::write(&path, layered(pieces, declared)).unwrap();
        let files = [path.to_str().unwrap().to_owned()];
        let reader = if queries.is_empty() {
            json!({})
        } else {
            strips(queries)
        };
        let input = Input::of(pipeline(&files, &json!({}), &reader, &stages(true, false)));
        let plan = input.plan();
        // One chunk after the other, and one piece after the other.
        let pool = pool(1);
        let mut runner = Runner::new(&pool, 1 << 30);
        runner.most = NonZeroUsize::MIN;
        let settings = RunSettings {
            look_below,
            shared_bytes,
            ..RunSettings::default()
        };
        // Held, so that the boxes stay.
        let source = plan.source(0).unwrap();
        let run = run(&plan, &runner, settings, &[], &Keep);
        assert!(
            run.outcome.error.is_none(),
            "{what}: {:?}",
            run.outcome.error
        );
        assert_eq!((run.decoded.units, run.decoded.looked), decoded, "{what}");
        assert_eq!(known(&source), 20, "{what}");
    }
}

/// More of them, for the nightly job; from a seed on when `LASRUST_SEED` gives it.
#[test]
#[ignore = "takes minutes"]
fn large_fixtures_many_looks_change_nothing() {
    let first = std::env::var("LASRUST_SEED").ok();
    let first = first.map_or(100, |text| text.parse().unwrap());
    let next = AtomicU64::new(first);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                loop {
                    let seed = next.fetch_add(1, Relaxed);
                    if seed >= first + 200 {
                        break;
                    }
                    let (failed, looks) = check(seed);
                    println!("seed {seed}: {failed} chunks failed, {looks} looked at");
                }
            });
        }
    });
}
