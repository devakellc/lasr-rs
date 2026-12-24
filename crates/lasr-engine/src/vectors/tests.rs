//! Pieces that wait in the spill file come back whole, and take their numbers then; the
//! first warnings alone are told.

use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use lasr_core::vector::{Geometry, GeometryType, Position};

use super::*;
use crate::output::{Claims, OutputName};
use crate::runner::{Pool, Runner};

const CHUNKS: usize = 6;
/// Room for some pieces, of about 600 bytes each with their place, and not for all.
const MEMORY: u64 = 4 << 10;

/// Runs chunks of six features each, whose pieces go to `sink`.
fn push_all(sink: &Sink, files: &[Option<Arc<OfChunk>>], plan: &GeoJsonPlan) {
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
                geometry: Geometry::Point(Position::new(chunk.place() as f64, f64::from(i))),
                values: Vec::new(),
            };
            let features = plan.encode(&[feature.clone(), feature])?;
            let file = file.clone();
            chunk.push(sink, Encoded { features, file })?;
        }
        Ok(())
    });
    assert!(outcome.error.is_none(), "{:?}", outcome.error);
}

/// The features of a file: their numbers begin with `first`.
fn check(path: &std::path::Path, first: usize, count: usize) {
    let text = std::fs::read_to_string(path).unwrap();
    let file: serde_json::Value = serde_json::from_str(&text).unwrap();
    let found = file["features"].as_array().unwrap();
    assert_eq!(found.len(), count);
    for (id, feature) in (first..).zip(found) {
        assert_eq!(feature["id"], id);
        let at = &feature["geometry"]["coordinates"];
        assert_eq!(at[0], (id / 6) as f64);
        assert_eq!(at[1], (id % 6 / 2) as f64);
    }
}

#[test]
fn pieces_that_wait_in_the_spill_file_are_numbered_in_their_turn() {
    let dir = std::env::temp_dir().join(format!("lasr-vectors-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let layer = Layer::new("layer", GeometryType::Point, false, Vec::new(), None).unwrap();
    let mut claims = Claims::new([]).unwrap();
    let mut file = |name: &str| {
        let name = OutputName::of_vectors("stage", dir.join(name).to_str().unwrap()).unwrap();
        let path = claims.claim(&name, None).unwrap();
        let plan = plan_of(&path, &layer);
        OfChunk { path, plan }
    };
    let files = OutputFiles::new(false, None).unwrap();

    let all = file("a.geojson");
    let merged = Merged::create(&all.plan, &all.path, &files, Numbers::OfRun).unwrap();
    let sink = ordered(Box::new(merged.clone()), MEMORY, &files, &all.path).unwrap();
    push_all(&sink, &[const { None }; CHUNKS], &all.plan);
    // With the spill file, without which Windows does not remove the directory.
    drop(sink);
    let of_run = merged.file().take().unwrap();
    let ready = ReadyFile::of(of_run.writer, 6 * CHUNKS as u64).unwrap();
    ready.commit().unwrap();
    check(&dir.join("a.geojson"), 0, 6 * CHUNKS);

    let each: Vec<_> = (0..CHUNKS)
        .map(|place| Some(Arc::new(file(&format!("{place}.geojson")))))
        .collect();
    let turns = InTurn::new(files.shared());
    let sink = ordered(Box::new(turns.clone()), MEMORY, &files, &all.path).unwrap();
    push_all(&sink, &each, &all.plan);
    drop(sink);
    let (named, features) = turns.take();
    // Their end is not that of the run.
    drop(turns);
    files.scratch(&all.path).unwrap();
    assert_eq!((named.len(), features), (CHUNKS, 6 * CHUNKS as u64));
    for (place, named) in named.iter().enumerate() {
        assert!(named.name.ends_with(&format!("{place}.geojson")));
        check(named.name.as_ref(), 6 * place, 6);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_first_warnings_are_told() {
    let mut sum = VectorSum::default();
    let told = (0..100).filter(|_| sum.is_told()).count();
    assert_eq!((told, sum.warned), (MAX_WARNINGS_PER_KIND, 100));
}
