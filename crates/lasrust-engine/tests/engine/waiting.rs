//! The outputs of chunks that ended, which wait for the first that has not (EN-31):
//! what they hold is bounded (EN-23).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

use lasrust_core::PointCloud;
use lasrust_engine::engine::{Engine, Execute, Needs, Own, StageChunk, StageRun};
use lasrust_engine::plan;
use lasrust_engine::result::StageResult;
use lasrust_engine::runner::Error;
use serde_json::json;

use super::made::{Input, data, no_files, pool, run};

const SIZE: usize = 64 << 10;
const BUDGET: usize = 64 << 20;

/// The outputs that are there.
#[derive(Default)]
struct Outputs {
    made: AtomicUsize,
    live: AtomicUsize,
    most: AtomicUsize,
    joined: AtomicUsize,
}

struct Output(Arc<Outputs>, Vec<u8>);

impl Output {
    fn new(outputs: &Arc<Outputs>) -> Self {
        outputs.made.fetch_add(1, SeqCst);
        let live = outputs.live.fetch_add(1, SeqCst) + 1;
        outputs.most.fetch_max(live, SeqCst);
        Self(Arc::clone(outputs), vec![1; SIZE])
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.0.live.fetch_sub(1, SeqCst);
    }
}

/// A stage with a large output, whose first chunk ends when the others have come to
/// rest.
struct Large(Arc<Outputs>);

impl Execute for Large {
    type State = ();
    type Part = ();
    type Output = Output;
    type Sum = ();

    fn needs(&self, _: usize) -> Needs {
        Needs {
            chunk: SIZE as u64,
            ..Needs::default()
        }
    }

    fn begin(&self, _: &StageChunk<'_>) -> Result<(), Error> {
        Ok(())
    }

    fn points(&self, _: &StageChunk<'_>, _: &mut Arc<PointCloud>) -> Result<(), Error> {
        Ok(())
    }

    fn take(&self, _: &StageChunk<'_>, (): &mut (), (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn end(&self, chunk: &StageChunk<'_>, (): ()) -> Result<Output, Error> {
        if chunk.plan().place() == 0 {
            // Until no other chunk ended for a while. On a slow machine it may go on
            // too soon, and then fewer wait than could.
            let mut before = usize::MAX;
            for _ in 0..40 {
                let made = self.0.made.load(SeqCst);
                if made == before && made > 0 {
                    break;
                }
                before = made;
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        Ok(Output::new(&self.0))
    }

    fn held(&self, output: &Output) -> usize {
        output.1.capacity()
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        (): &mut (),
        chunk: &plan::Chunk,
        output: Option<Output>,
    ) -> Result<(), Error> {
        assert!(output.is_some());
        assert_eq!(self.0.joined.fetch_add(1, SeqCst), chunk.place());
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, (): ()) -> Result<Option<StageResult>, Error> {
        Ok(None)
    }
}

#[test]
fn large_outputs_wait_within_a_bound() {
    const THREADS: usize = 4;
    let files = [data("synthetic/edges/tiles")];
    let stages = json!([{"algoname": "summarise"}]);
    let input = Input::new(&files, &json!({"chunk": 5}), &stages);
    let plan = input.plan();
    let outputs = Arc::new(Outputs::default());
    let own = || Own::new(Large(Arc::clone(&outputs)));
    let engine = Engine::with(&plan, |setup| (setup.index() == 1).then(own)).unwrap();
    let ended = run(engine, &pool(THREADS), &no_files(), |settings| {
        settings.budget = BUDGET as u64;
    });
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let chunks = plan.chunks().len();
    assert_eq!(outputs.joined.load(SeqCst), chunks);
    // What waits has a sixteenth of the budget, and each chunk that runs its own, two
    // for each thread.
    let bound = BUDGET / 16 / SIZE + 2 * THREADS;
    assert!(chunks > 4 * bound);
    let most = outputs.most.load(SeqCst);
    assert!(most <= bound, "{most} outputs at once, {bound} at most");
}
