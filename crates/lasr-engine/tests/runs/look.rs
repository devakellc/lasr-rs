//! What a job looks at first, X and Y of a piece of a file whose box is not known,
//! changes nothing but the time (IO-49, EN-43).

use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use lasr_engine::reads::WindowLimits;
use lasr_engine::run::{RunSettings, run};
use lasr_engine::runner::Runner;

use super::engine::{Input, Keep, Row, pipeline, pool, rows};
use super::made::{Kind, las};
use super::random::{Rng, cut, files, stages};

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

/// More of them; from a seed on when `LASR_RS_SEED` gives it.
#[test]
#[ignore = "takes minutes"]
fn many_looks_change_nothing() {
    let first = std::env::var("LASR_RS_SEED").ok();
    let first = first.map_or(100, |text| text.parse().unwrap());
    let next = AtomicU64::new(first);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                loop {
                    let seed = next.fetch_add(1, Relaxed);
                    if seed >= first + 1000 {
                        break;
                    }
                    let (failed, looks) = check(seed);
                    println!("seed {seed}: {failed} chunks failed, {looks} looked at");
                }
            });
        }
    });
}
