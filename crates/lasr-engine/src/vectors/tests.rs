//! Pieces that wait in the spill file come back whole, and take their numbers then.

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use lasr_core::vector::{Geometry, GeometryType, Position};

use super::*;
use crate::output::{Claims, OutputName};
use crate::runner::{Pool, Runner};

#[test]
fn pieces_that_wait_in_the_spill_file_are_numbered_in_their_turn() {
    const CHUNKS: usize = 6;
    let dir = std::env::temp_dir().join(format!("lasr-vectors-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let name = dir.join("a.geojson");
    let name = OutputName::of_vectors("stage", name.to_str().unwrap()).unwrap();
    let path = Claims::new([]).unwrap().claim(&name, None).unwrap();
    let files = OutputFiles::new(false, None).unwrap();
    let layer = Layer::new("layer", GeometryType::Point, false, Vec::new(), None).unwrap();
    let plan = Plan::new(path.name(), &layer, true).unwrap();
    let merged = Merged::create(&plan, &path, &files, Numbers::OfRun).unwrap();
    // No memory: all but the piece whose turn it is wait in the file.
    let spill = Spill::new(files.scratch(&path).unwrap(), 1 << 20);
    let sink = OrderedSink::owning(Box::new(merged.clone()), 0, Some(spill));
    let pool = Pool::separate(NonZeroUsize::new(2).unwrap()).unwrap();
    let given = AtomicUsize::new(0);
    let outcome = Runner::new(&pool, 1 << 20).run(&[1; CHUNKS], &[&sink], |chunk| {
        // The first gives its features after some others, when they come in time.
        for _ in 0..100 {
            if chunk.place() > 0 || given.load(Ordering::SeqCst) > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        for i in 0..3 {
            let feature = Feature {
                id: None,
                geometry: Geometry::Point(Position::new(chunk.place() as f64, f64::from(i))),
                values: Vec::new(),
            };
            let features = plan.encode(&[feature.clone(), feature])?;
            chunk.push(&sink, Encoded(features))?;
            given.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    });
    assert!(outcome.error.is_none(), "{:?}", outcome.error);
    // With the spill file, without which Windows does not remove the directory.
    drop(sink);
    let of_run = merged.file().take().unwrap();
    let all = 6 * CHUNKS as u64;
    let named = ReadyFile::of(&of_run.path, of_run.writer, all, true, || Ok(())).unwrap();
    named.commit().unwrap();
    let text = std::fs::read_to_string(dir.join("a.geojson")).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let file: serde_json::Value = serde_json::from_str(&text).unwrap();
    let found = file["features"].as_array().unwrap();
    assert_eq!(found.len(), 6 * CHUNKS);
    for (id, feature) in found.iter().enumerate() {
        assert_eq!(feature["id"], id);
        let at = &feature["geometry"]["coordinates"];
        assert_eq!(at[0], (id / 6) as f64);
        assert_eq!(at[1], (id % 6 / 2) as f64);
    }
}
