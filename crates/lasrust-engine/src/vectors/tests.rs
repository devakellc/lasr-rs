//! Pieces that wait in the spill file come back whole, and take their numbers then; the
//! first warnings alone are told.

use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use lasrust_core::vector::{Geometry, GeometryType, Position};

use super::*;
use crate::output::{Claims, OutputName};
use crate::platform::Signal;
use crate::runner::{Pool, Runner};
use crate::trees::Owners;

const CHUNKS: usize = 6;
/// Room for some pieces, of about 600 bytes each with their place, and not for all.
const MEMORY: u64 = 4 << 10;

/// What a feature is of the tests: its number, whether it repeats a tree, and its place.
type Expected = (u64, bool, [f64; 2]);

/// The trees of a piece of a chunk: a new one, and one that is there already, but for the
/// first.
fn trees_of(chunk: usize, piece: usize) -> [usize; 2] {
    let tree = 3 * chunk + piece;
    [tree, tree.saturating_sub(4)]
}

/// The features of the chunks, in their order.
fn expected(can_repeat: bool) -> Vec<Vec<Expected>> {
    let mut known = Vec::new();
    let mut next = 0;
    let mut of_chunk = |chunk: usize| {
        let mut found = Vec::new();
        for (piece, tree) in (0..3).flat_map(|i| trees_of(chunk, i).map(|tree| (i, tree))) {
            let before = known.iter().position(|&k| k == tree).filter(|_| can_repeat);
            let number = before.map_or(next, |at| at as u64);
            if before.is_none() {
                known.push(tree);
                next += 1;
            }
            found.push((number, before.is_some(), [chunk as f64, piece as f64]));
        }
        found
    };
    (0..CHUNKS).map(&mut of_chunk).collect()
}

/// Runs chunks of six features each, whose pieces go to `sink`.
fn push_all(sink: &Sink, files: &[Option<Arc<OfChunk>>], plan: &Plan, can_repeat: bool) {
    let pool = Pool::separate(NonZeroUsize::new(2).unwrap()).unwrap();
    let outcome = Runner::new(&pool, 1 << 20).run(&[1; CHUNKS], &[sink], |chunk| {
        // The first gives its features once those of another wait.
        let start = Instant::now();
        while chunk.place() == 0 && !sink.spilled() {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "nothing in the file"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let file = &files[chunk.place()];
        let plan = file.as_ref().map_or(plan, |file| &file.plan);
        for i in 0..3 {
            let feature = Feature {
                id: None,
                geometry: Geometry::Point(Position::new(chunk.place() as f64, i as f64)),
                values: Vec::new(),
            };
            let features = plan.encode(&[feature.clone(), feature])?;
            let keys = trees_of(chunk.place(), i).map(|tree| TreeKey::of_point(tree as f64, -1.0));
            let keys = keys.into_iter().filter(|_| can_repeat).collect();
            let piece = Encoded {
                features,
                keys,
                file: file.clone(),
            };
            chunk.push(sink, piece)?;
        }
        Ok(())
    });
    assert!(outcome.error.is_none(), "{:?}", outcome.error);
}

/// The features of a file.
fn check<'a>(path: &std::path::Path, wanted: impl Iterator<Item = &'a Expected>) {
    let text = std::fs::read_to_string(path).unwrap();
    let file: serde_json::Value = serde_json::from_str(&text).unwrap();
    let found = file["features"].as_array().unwrap().iter().map(|feature| {
        let at = &feature["geometry"]["coordinates"];
        (
            feature["id"].as_u64().unwrap(),
            [0, 1].map(|k| at[k].as_f64().unwrap()),
        )
    });
    let wanted = wanted.map(|&(number, _, at)| (number, at));
    assert_eq!(found.collect::<Vec<_>>(), wanted.collect::<Vec<_>>());
}

/// Also those of trees that are there already (D408), whose keys wait in the file too.
#[test]
fn pieces_that_wait_in_the_spill_file_are_numbered_in_their_turn() {
    for (can_repeat, owners) in [(false, Owners::One), (true, Owners::Queries)] {
        let dir = format!("lasrust-vectors-{}-{can_repeat}", std::process::id());
        let dir = std::env::temp_dir().join(dir);
        std::fs::create_dir(&dir).unwrap();
        let layer = Layer::new("layer", GeometryType::Point, false, Vec::new(), None).unwrap();
        let mut claims = Claims::new([]).unwrap();
        let mut file = |name: &str| {
            let name = OutputName::of_vectors("stage", dir.join(name).to_str().unwrap()).unwrap();
            let path = claims.claim(&name, None).unwrap();
            let plan = Plan::new(path.name(), &layer, true).unwrap();
            OfChunk { path, plan }
        };
        let files = OutputFiles::new(false, None).unwrap();
        let expected = expected(can_repeat);
        let grown = Arc::new(AtomicU64::new(0));
        let trees = || OfTrees {
            numbers: trees::Features::with(owners),
            grown: Arc::clone(&grown),
        };

        let all = file("a.geojson");
        let merged = Merged::create(&all.plan, &all.path, &files, Some(trees())).unwrap();
        let sink = ordered(Box::new(merged.clone()), MEMORY, &files, &all.path).unwrap();
        push_all(&sink, &[const { None }; CHUNKS], &all.plan, can_repeat);
        // With the spill file, without which Windows does not remove the directory.
        drop(sink);
        let of_run = merged.file().take().unwrap();
        let once = || {
            expected
                .iter()
                .flatten()
                .filter(|(_, is_repeat, _)| !is_repeat)
        };
        assert_eq!(of_run.features, 6 * CHUNKS as u64);
        assert_eq!(of_run.features - of_run.repeats, once().count() as u64);
        assert_eq!(of_run.repeats > 0, can_repeat);
        assert_eq!(grown.load(Ordering::Relaxed) > 0, can_repeat);
        let count = once().count() as u64;
        let ready = ReadyFile::of(of_run.writer, count, true, || Ok(())).unwrap();
        ready.commit().unwrap();
        check(&dir.join("a.geojson"), once());

        let each: Vec<_> = (0..CHUNKS)
            .map(|place| Some(Arc::new(file(&format!("{place}.geojson")))))
            .collect();
        let turns = InTurn::new(files.in_turn(), trees());
        let sink = ordered(Box::new(turns.clone()), MEMORY, &files, &all.path).unwrap();
        push_all(&sink, &each, &all.plan, can_repeat);
        drop(sink);
        let (named, features) = turns.take();
        // Their end is not that of the run.
        drop(turns);
        files.scratch(&all.path).unwrap();
        assert_eq!((named.len(), features), (CHUNKS, 6 * CHUNKS as u64));
        for (place, named) in named.iter().enumerate() {
            assert!(named.name.ends_with(&format!("{place}.geojson")));
            check(named.name.as_ref(), expected[place].iter());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// What waits counts against the memory with its keys, and comes back from the file as it
/// was.
#[test]
fn a_piece_holds_its_keys() {
    use crate::runner::Piece as _;
    let layer = Layer::new("layer", GeometryType::Point, false, Vec::new(), None).unwrap();
    let name = OutputName::of_vectors("stage", "a.geojson").unwrap();
    let path = Claims::new([]).unwrap().claim(&name, None).unwrap();
    let plan = Plan::new(path.name(), &layer, false).unwrap();
    let of = |keys: Vec<TreeKey>| Encoded {
        features: plan.encode(&[]).unwrap(),
        keys,
        file: None,
    };
    let keys: Vec<_> = (0..1000)
        .map(|i| TreeKey::of_point(f64::from(i), 0.5))
        .collect();
    let mut piece = of(keys.clone());
    let more = keys.len() * size_of::<TreeKey>();
    assert!(piece.held() >= of(Vec::new()).held() + more);
    let bytes = piece.take_bytes();
    assert!(piece.keys.is_empty());
    piece.put_bytes(bytes);
    assert!(piece.keys == keys);
}

#[test]
fn the_first_warnings_are_told() {
    let mut sum = VectorSum::default();
    let told = (0..100).filter(|_| sum.is_told()).count();
    assert_eq!((told, sum.warned), (MAX_WARNINGS_PER_KIND, 100));
}

/// EN-45: the file of a chunk whose turn it is asks while it is ended, and a signal is not
/// the error of a file.
#[test]
fn a_signal_stops_a_file_in_its_turn() {
    let dir = std::env::temp_dir().join(format!("lasrust-vectors-{}-signal", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let layer = Layer::new("layer", GeometryType::Point, false, Vec::new(), None).unwrap();
    let name = OutputName::of_vectors("stage", dir.join("a.fgb").to_str().unwrap()).unwrap();
    let path = Claims::new([]).unwrap().claim(&name, None).unwrap();
    let plan = Plan::new(path.name(), &layer, true).unwrap();
    let features = (0..1_000).map(|i| Feature {
        id: None,
        geometry: Geometry::Point(Position::new(f64::from(i), 0.0)),
        values: Vec::new(),
    });
    let features = plan.encode(&features.collect::<Vec<_>>()).unwrap();
    let files = OutputFiles::new(false, None).unwrap();
    let trees = OfTrees {
        numbers: trees::Features::with(Owners::One),
        grown: Arc::default(),
    };
    let mut turns = InTurn::new(files.in_turn(), trees);
    let piece = Encoded {
        features,
        keys: Vec::new(),
        file: Some(Arc::new(OfChunk { path, plan })),
    };
    turns.piece(0, piece).unwrap();
    let asked = std::cell::Cell::new(0);
    let check = || {
        asked.set(asked.get() + 1);
        match asked.get() {
            500 => Err(Error::Interrupted(Signal::Terminate)),
            _ => Ok(()),
        }
    };
    let error = turns.end_chunk_asking(0, true, &check).unwrap_err();
    assert!(matches!(error, Error::Interrupted(Signal::Terminate)));
    assert_eq!(asked.get(), 500);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    std::fs::remove_dir(&dir).unwrap();
}
