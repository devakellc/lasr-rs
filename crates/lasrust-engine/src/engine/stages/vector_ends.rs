//! Tests of the end of a vector file of a chunk, which asks the runner now and then whether
//! to stop.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lasrust_core::PointCloud;
use lasrust_core::vector::{Feature, Geometry, GeometryType, Layer, Position};

use super::rasterize::tests::{Directory, planned};
use crate::engine::{Engine, Execute, Needs, Own, Settings, StageChunk, StageRun};
use crate::output::OutputFiles;
use crate::plan;
use crate::platform::Signal;
use crate::result::StageResult;
use crate::runner::tests::{asked, interrupt_at};
use crate::runner::{Error, Pool};
use crate::vectors::{ChunkVectors, Numbers, VectorOutput, VectorSum, VectorsOfChunk};

const FEATURES: usize = 1_000;
/// In the middle of the end, which asks for each feature at least.
const QUESTION: u64 = 500;

/// Gives the first chunk its features, and ends its file with a signal at a question.
struct Ends(VectorOutput);

impl Execute for Ends {
    type State = ChunkVectors;
    type Part = ();
    type Output = VectorsOfChunk;
    type Sum = VectorSum;

    fn needs(&self, threads: usize) -> Needs {
        self.0.needs(threads, 1)
    }

    fn prepare(&mut self, files: &OutputFiles) -> Result<(), Error> {
        self.0.prepare(files)
    }

    fn begin(&self, _: &StageChunk<'_>) -> Result<ChunkVectors, Error> {
        Ok(ChunkVectors::default())
    }

    fn points(&self, _: &StageChunk<'_>, _: &mut Arc<PointCloud>) -> Result<(), Error> {
        Ok(())
    }

    fn take(&self, _: &StageChunk<'_>, _: &mut ChunkVectors, (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn end(
        &self,
        chunk: &StageChunk<'_>,
        mut state: ChunkVectors,
    ) -> Result<VectorsOfChunk, Error> {
        // The other chunk ends no file, whenever it comes here.
        let since = Instant::now();
        while chunk.plan().place() > 0 {
            chunk.runner().check()?;
            assert!(since.elapsed() < Duration::from_secs(60), "no signal came");
            std::thread::sleep(Duration::from_millis(1));
        }
        let feature = |i| Feature {
            id: None,
            geometry: Geometry::Point(Position::new(i as f64, 0.0)),
            values: Vec::new(),
        };
        let features = (0..FEATURES).map(feature).collect();
        self.0.add(chunk, &mut state, features)?;
        interrupt_at(QUESTION);
        let ended = self.0.end(chunk, state);
        assert!(
            matches!(ended, Err(Error::Stopped)),
            "the file is whole after {} questions",
            asked()
        );
        // Nothing went on after the signal.
        assert_eq!(asked(), QUESTION);
        ended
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

    fn result(&self, _: &StageRun<'_>, _: VectorSum) -> Result<Option<StageResult>, Error> {
        Ok(None)
    }
}

/// EN-45. The file of the run, and one that is written in its turn, have their tests in
/// `tests/vectors` and in [`crate::vectors`].
#[test]
#[cfg_attr(miri, ignore = "it needs the file system")]
fn a_signal_stops_the_end_of_the_file_of_a_chunk() {
    let directory = Directory::new("vector-ends");
    let stages = serde_json::json!([{"algoname": "rasterize", "res": 1, "method": ["max"],
        "output": directory.0.join("*_t.fgb")}]);
    planned(&stages, |plan| {
        let engine = Engine::with(plan, |setup| {
            let layer = Layer::new("layer", GeometryType::Point, false, Vec::new(), None).unwrap();
            let output = VectorOutput::new(setup.plan(), setup.index(), layer, Numbers::None);
            // The reader has none.
            Some(Own::new(Ends(output.unwrap()?)))
        });
        let pool = Pool::separate(NonZeroUsize::new(2).unwrap()).unwrap();
        let files = OutputFiles::new(false, None).unwrap();
        let ended = engine.unwrap().run(Settings::new(&pool, 1 << 30, &files));
        let error = ended.error.unwrap().error;
        assert!(
            matches!(error, Error::Interrupted(Signal::Terminate)),
            "{error:?}"
        );
    });
    assert_eq!(std::fs::read_dir(&directory.0).unwrap().count(), 0);
}
