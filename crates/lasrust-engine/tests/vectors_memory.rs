//! What ending the FlatGeobuf file of a chunk makes the process hold: several chunks end
//! at once, so that each has less than the file of a run (IO-70, `VectorOutput::needs`). One
//! test in its own process, that reads the most memory it had resident (`VmHWM`).

#![cfg(all(target_os = "linux", not(miri)))]

#[path = "../../lasrust-io/tests/golden/mod.rs"]
mod golden;
#[allow(dead_code)]
#[path = "engine/made.rs"]
mod made;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use lasrust_core::PointCloud;
use lasrust_core::vector::{Feature, Geometry, GeometryType, Layer, Position};
use lasrust_engine::engine::{Engine, Execute, Needs, Own, StageChunk, StageRun};
use lasrust_engine::pipeline::Operation;
use lasrust_engine::plan;
use lasrust_engine::result::StageResult;
use lasrust_engine::runner::Error;
use lasrust_engine::vectors::{ChunkVectors, Numbers, VectorOutput, VectorSum, VectorsOfChunk};
use serde_json::json;

use made::{Dir, Input, data, no_files, pool, run};

/// The most that the process held at the end of the run, in MiB (EN-28).
static AT_THE_END: AtomicU64 = AtomicU64::new(u64::MAX);

/// What the process held more at the end of the file, in MiB.
static GROWN: AtomicU64 = AtomicU64::new(u64::MAX);

/// Whether the process held more before the run than it will during it.
static IS_LATER: AtomicBool = AtomicBool::new(false);

fn peak() -> u64 {
    now("VmHWM:")
}

/// A line of what the system says of the process, in MiB.
fn now(line: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with(line)).unwrap();
    let kib: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    kib >> 10
}

/// Gives points of its own when its chunk ends.
struct Points(VectorOutput);

impl Execute for Points {
    type State = ();
    type Part = ();
    type Output = VectorsOfChunk;
    type Sum = VectorSum;

    fn needs(&self, threads: usize) -> Needs {
        self.0.needs(threads, 1)
    }

    fn begin(&self, _: &StageChunk<'_>) -> Result<(), Error> {
        Ok(())
    }

    fn points(&self, _: &StageChunk<'_>, _: &mut Arc<PointCloud>) -> Result<(), Error> {
        Ok(())
    }

    fn take(&self, _: &StageChunk<'_>, _: &mut (), _: ()) -> Result<(), Error> {
        Ok(())
    }

    fn end(&self, chunk: &StageChunk<'_>, _: ()) -> Result<VectorsOfChunk, Error> {
        let mut state = ChunkVectors::default();
        for piece in 0..400_u32 {
            let feature = |i: u32| {
                let place = (piece * 1_000 + i).wrapping_mul(2_654_435_761);
                let [x, y] = [place >> 16, place & 0xFFFF].map(f64::from);
                Feature {
                    id: None,
                    geometry: Geometry::Point(Position::new(x, y)),
                    values: Vec::new(),
                }
            };
            self.0
                .add(chunk, &mut state, (0..1_000).map(feature).collect())?;
        }
        let before = peak();
        let ended = self.0.end(chunk, state)?;
        GROWN.store(peak() - before, Ordering::SeqCst);
        Ok(ended)
    }

    fn commit(&self, _: &StageChunk<'_>, output: &mut VectorsOfChunk) -> Result<(), Error> {
        self.0.commit(output)
    }

    fn join(
        &self,
        run: &StageRun<'_>,
        sum: &mut VectorSum,
        _: &plan::Chunk,
        output: Option<VectorsOfChunk>,
    ) -> Result<(), Error> {
        self.0.join(run, sum, output)
    }

    /// Takes more than all before in the first run, and for a moment in a later one.
    fn finish(&self, _: &StageRun<'_>, _: &mut VectorSum) -> Result<(), Error> {
        let before = peak();
        let taken = std::hint::black_box(vec![1_u8; 128 << 20]);
        if IS_LATER.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(500));
            AT_THE_END.store(now("VmRSS:"), Ordering::SeqCst);
            assert_eq!(peak(), before, "{}", taken.len());
            return Ok(());
        }
        AT_THE_END.store(peak(), Ordering::SeqCst);
        assert!(peak() > before + 64, "{} MiB more", taken.len() >> 20);
        Ok(())
    }

    fn result(&self, run: &StageRun<'_>, sum: VectorSum) -> Result<Option<StageResult>, Error> {
        let files = self.0.result(run, sum)?;
        Ok(Some(StageResult::Vectors {
            key: "points",
            files,
        }))
    }
}

#[test]
fn the_file_of_a_chunk_ends_within_its_share() {
    let dir = Dir::new();
    let stages = json!([{"algoname": "rasterize", "res": 1, "method": ["max"], "output": dir.text("*.fgb")}]);
    let input = Input::new(&[data("lasr/las14_pdrf6.laz")], &json!({}), &stages);
    let plan = input.plan();
    let engine = || {
        let engine = Engine::with(&plan, |setup| {
            let is_writer = matches!(setup.stage().operation(), Operation::Rasterize { .. });
            is_writer.then(|| {
                let layer =
                    Layer::new("layer", GeometryType::Point, false, Vec::new(), None).unwrap();
                let made = VectorOutput::new(setup.plan(), setup.index(), layer, Numbers::None);
                Own::new(Points(made.unwrap().unwrap()))
            })
        });
        engine.unwrap()
    };
    let ended = run(engine(), &pool(1), &no_files(), |_| ());
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let names = dir.names();
    let bytes = std::fs::metadata(dir.text(&names[0])).unwrap().len();
    assert!(names.len() == 1 && bytes > 50 << 20, "{names:?}: {bytes}");
    // The boxes alone take 18 MiB, and the file of a run may take 64.
    let grown = GROWN.load(Ordering::SeqCst);
    assert!(grown < 14, "{grown} MiB for {bytes} bytes");
    let reported = ended.report.peak_memory.unwrap() >> 20;
    let at_the_end = AT_THE_END.load(Ordering::SeqCst);
    // The system counts pages by threads, and tells the sum a little late.
    assert!(reported + 16 > at_the_end, "{reported} of {at_the_end} MiB");

    // The process holds more between two runs, which the system remembers, and tells
    // nothing of the second any more: it is watched to its end (EN-28).
    drop(std::hint::black_box(vec![1_u8; 1 << 30]));
    IS_LATER.store(true, Ordering::SeqCst);
    let ended = run(engine(), &pool(1), &no_files(), |_| ());
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let reported = ended.report.peak_memory.unwrap() >> 20;
    let at_the_end = AT_THE_END.load(Ordering::SeqCst);
    assert!(at_the_end > 128 && at_the_end < 1024, "{at_the_end}");
    assert!(reported + 16 > at_the_end, "{reported} of {at_the_end} MiB");
}
