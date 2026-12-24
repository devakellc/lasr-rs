//! Runs the chunks of a plan: which run at once, on which threads, in which
//! memory, and how they end (sections 6.4 and 6.9 of the specification).
//!
//! What is done with a chunk is a closure of the caller, so that this module
//! knows nothing of reading or of stages. [`Runner::run`] starts the chunks in
//! their order, as far as their estimates fit the memory (EN-24). Each has a
//! thread of its own, its coordinator, outside the [`Pool`] of threads that
//! compute (EN-19). The closure runs there: it may wait for a source or for its
//! turn in an output, and gives what is to be computed to the pool through its
//! [`Chunk`]:
//!
//! - [`Chunk::compute`] runs one job, in which loops of rayon, [`try_map`],
//!   [`reduce_blocks`] and [`sum`] use the whole pool;
//! - [`Chunk::in_order`] runs one job for each batch of a stream, several at
//!   once, and takes their results in the order of the batches;
//! - [`Chunk::push`] gives a piece to an [`OrderedSink`], which writes the
//!   pieces of all chunks in their order (EN-30).
//!
//! No result depends on the threads: the results of the chunks come back in
//! their order, sums are made in a fixed order (EN-21), and the error of a run that
//! fails is the one that a single thread would meet first (EN-43). For that the
//! chunks before one that failed run to their ends, since one of them may fail
//! too; those after it stop.
//!
//! ```
//! use lasr_engine::runner::{Commit, Error, OrderedSink, Pool, Runner};
//!
//! /// An output in memory.
//! struct Text(String);
//! impl Commit<Vec<u8>> for Text {
//!     fn piece(&mut self, _chunk: usize, piece: Vec<u8>) -> Result<(), Error> {
//!         self.0 += &String::from_utf8(piece).map_err(|e| Error::Stage(e.into()))?;
//!         Ok(())
//!     }
//!     fn end_chunk(&mut self, _chunk: usize, _complete: bool) -> Result<(), Error> {
//!         Ok(())
//!     }
//! }
//!
//! let (pool, _warning) = Pool::global(2.try_into()?)?;
//! let mut text = Text(String::new());
//! let sink = OrderedSink::new(&mut text, 1 << 20, None);
//! let estimates = [600, 300, 100];
//! let outcome = Runner::new(&pool, 1000).run(&estimates, &[&sink], |chunk| {
//!     let line = chunk.compute(|| format!("chunk {}\n", chunk.place()))?;
//!     let length = line.len();
//!     chunk.push(&sink, line.into_bytes())?;
//!     Ok(length)
//! });
//! assert!(outcome.error.is_none());
//! assert_eq!(outcome.results, [Some(8), Some(8), Some(8)]);
//! drop(sink);
//! assert_eq!(text.0, "chunk 0\nchunk 1\nchunk 2\n");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod error;
mod memory;
mod pool;
mod sink;
mod spill;
mod stop;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

pub use self::error::Error;
pub use self::memory::{UNKNOWN_BUDGET, Warning, chunk_memory, default_budget, too_large};
pub use self::pool::{BLOCK, Pool, reduce_blocks, seed, sum, threads, try_map};
pub use self::sink::{Commit, Ordered, OrderedSink, Piece, SPILL_BYTES, WAITING_MEMORY};
pub use self::spill::Spill;

use crate::platform::Signal;

use self::memory::Peak;
use self::pool::{caught, on_pool};
use self::stop::{Place, Stop};

/// How often the thread that started a run looks for a signal, and at the
/// memory, when nothing else happens.
const LOOK: Duration = Duration::from_millis(50);

/// How often a thread is asked for again when the system refuses one and no
/// chunk runs, though one ran before, and the pause before each: the thread of
/// a chunk leaves the system a moment after the chunk ended.
const TRIES: u32 = 100;
const PAUSE: Duration = Duration::from_millis(5);

/// How chunks are run. [`Runner::new`] gives what most callers want, and the
/// fields can be changed.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub struct Runner<'a> {
    /// The threads that compute.
    pub pool: &'a Pool,
    /// The memory for chunks: the budget less what is reserved (EN-23, see
    /// [`chunk_memory`]). The estimates of the chunks that run at once never
    /// exceed it together, but for one that exceeds it alone (EN-25).
    pub memory: u64,
    /// The most chunks that run at once, whatever memory there is: two for
    /// each thread of the pool, so that some wait for their data while others
    /// compute.
    pub most: NonZeroUsize,
    /// Whether the run goes on after a chunk that failed (EN-44), unless its
    /// error [concerns the run](Error::concerns_run).
    pub keep_going: bool,
    /// The seed of the run (EN-41).
    pub seed: u64,
    /// The signal that asks the run to stop, once there is one (EN-45), asked
    /// again and again: [`Interrupt::signal`](crate::platform::Interrupt::signal)
    /// in a program.
    pub interrupted: &'a (dyn Fn() -> Option<Signal> + Sync),
    /// Called once when a run ends early, as soon as no chunk that still counts
    /// runs: it frees the chunks that wait for remote data, for which it calls
    /// [`ByteSources::cancel`](lasr_io::ByteSources::cancel) (EN-43).
    pub release: &'a (dyn Fn() + Sync),
}

impl<'a> Runner<'a> {
    /// A runner on `pool` with `memory` bytes for the chunks, which stops at
    /// the first error and which nobody interrupts.
    pub fn new(pool: &'a Pool, memory: u64) -> Self {
        Self {
            pool,
            memory,
            most: pool
                .threads()
                .saturating_mul(NonZeroUsize::MIN.saturating_add(1)),
            keep_going: false,
            seed: 0,
            interrupted: &|| None,
            release: &|| {},
        }
    }

    /// Runs `work` for each chunk, of which there are as many as `estimates`,
    /// the bytes that each needs, and waits for all of them. `sinks` are the
    /// ordered outputs that the chunks give pieces to: each is told when a
    /// chunk ended, also one that gave it nothing.
    ///
    /// The calling thread, which must be none of the pool, starts the chunks
    /// and looks for a signal.
    pub fn run<T: Send>(
        &self,
        estimates: &[u64],
        sinks: &[&dyn Ordered],
        work: impl Fn(&Chunk<'_>) -> Result<T, Error> + Sync,
    ) -> Outcome<T> {
        static RUNS: AtomicU64 = AtomicU64::new(1);
        let _places = error::note_places();
        let mut peak = Peak::start();
        let count = estimates.len();
        let shared = Shared {
            id: RUNS.fetch_add(1, Ordering::Relaxed),
            pool: self.pool,
            sinks,
            seed: self.seed,
            keep_going: self.keep_going,
            stop: Stop::new(),
            running: Mutex::new(BTreeMap::new()),
            changed: Condvar::new(),
        };
        let results = Mutex::new((0..count).map(|_| None).collect::<Vec<Option<T>>>());
        let failed = Mutex::new(Vec::new());

        // Every one is marked, so that one given twice is noticed.
        let fresh = sinks.iter().filter(|s| s.use_once(shared.id)).count() == sinks.len();
        let mut warnings = Vec::new();
        if on_pool() {
            shared.misused("a run was started on a thread of the pool");
        } else if !fresh {
            shared.misused("an ordered output was given to a run twice");
        } else {
            thread::scope(|scope| {
                let warning = self.start(&shared, estimates, &mut peak, |index| {
                    let (shared, results, failed, work) = (&shared, &results, &failed, &work);
                    thread::Builder::new()
                        .name(format!("chunk-{index}"))
                        .spawn_scoped(scope, move || {
                            let _ended = Ended { shared, index };
                            match shared.coordinate(index, work) {
                                Some(Ok(result)) => lock(results)[index] = Some(result),
                                Some(Err(error)) => lock(failed).push((index, error)),
                                None => {}
                            }
                        })
                        .map(drop)
                });
                warnings.extend(warning);
            });
        }

        let unended = sinks.iter().any(|sink| !sink.has_ended(count));
        if !shared.stop.is_set() && unended {
            shared.misused("an ordered output lacks pieces");
        }
        let mut failed = failed.into_inner().unwrap_or_else(PoisonError::into_inner);
        let signal = shared.stop.signal();
        let mut error = shared.stop.into_first().map(|(place, error)| Failure {
            chunk: Some(place.chunk).filter(|&chunk| chunk < count),
            error,
        });
        if let Some(signal) = signal {
            // The error may not be the one that would have been the first.
            failed.extend(error.take().and_then(|e| Some((e.chunk?, e.error))));
            error = Some(Failure {
                chunk: None,
                error: Error::Interrupted(signal),
            });
        } else if let Some(chunk) = error.as_ref().and_then(|e| e.chunk) {
            // Which of the later chunks ran depends on the threads.
            failed.retain(|&(index, _)| index < chunk);
        }
        failed.sort_by_key(|&(index, _)| index);
        Outcome {
            results: results.into_inner().unwrap_or_else(PoisonError::into_inner),
            failed,
            error,
            warnings,
            peak_memory: peak.end(),
        }
    }

    /// Starts the chunks in their order, each when it fits (EN-24), until all
    /// ended or the run stops. Gives a warning when the system refused a thread.
    fn start(
        &self,
        shared: &Shared<'_>,
        estimates: &[u64],
        peak: &mut Peak,
        spawn: impl Fn(usize) -> std::io::Result<()>,
    ) -> Option<Warning> {
        let mut next = 0;
        // The chunks that ran when the system refused a thread: it is asked again
        // once one of them ended.
        let mut refused = None;
        // How often it was refused with nothing running since it last gave one.
        let mut tries = 0;
        let mut warning = None;
        let mut released = false;
        let mut release = || {
            if !std::mem::replace(&mut released, true) {
                (self.release)();
            }
        };
        loop {
            let ended = lock(&shared.running).is_empty();
            if ended && (next == estimates.len() || shared.stop.is_set()) {
                break;
            }
            if !shared.stop.is_interrupted()
                && let Some(signal) = (self.interrupted)()
            {
                shared.stop.interrupt(signal);
                shared.wake();
            }
            peak.look();
            if shared.stop.is_set() {
                let running = lock(&shared.running);
                let waits = running.keys().any(|&chunk| !shared.stop.stops(chunk));
                drop(running);
                if !waits {
                    release();
                }
            }
            let mut running = lock(&shared.running);
            if refused.is_some_and(|count| running.len() < count) {
                refused = None;
            }
            let most = refused.unwrap_or(self.most.get());
            while next < estimates.len() && running.len() < most && !shared.stop.is_set() {
                let sum = running
                    .values()
                    .map(|&bytes| u128::from(bytes))
                    .sum::<u128>();
                let fits = sum + u128::from(estimates[next]) <= u128::from(self.memory);
                if !fits && !running.is_empty() {
                    break;
                }
                running.insert(next, estimates[next]);
                match spawn(next) {
                    Ok(()) => (next, tries) = (next + 1, 0),
                    Err(error) => {
                        running.remove(&next);
                        if running.is_empty() && next > 0 && tries < TRIES {
                            tries += 1;
                            break;
                        } else if running.is_empty() {
                            let place = Place {
                                chunk: next,
                                step: 0,
                            };
                            shared.stop.fail(place, Error::Threads(error));
                        } else {
                            let running = running.len();
                            refused = Some(running);
                            warning.get_or_insert(Warning::ThreadsRefused { running });
                            break;
                        }
                    }
                }
            }
            if !running.is_empty() {
                drop(shared.changed.wait_timeout(running, LOOK));
            } else if tries > 0 {
                drop(running);
                thread::sleep(PAUSE);
            }
        }
        if shared.stop.is_set() {
            release();
        }
        warning
    }
}

impl fmt::Debug for Runner<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Runner")
            .field("pool", &self.pool)
            .field("memory", &self.memory)
            .field("most", &self.most)
            .field("keep_going", &self.keep_going)
            .field("seed", &self.seed)
            .finish_non_exhaustive()
    }
}

/// How a run ended.
#[derive(Debug)]
pub struct Outcome<T> {
    /// What the work gave for each chunk, by its place: `None` for a chunk that
    /// failed, or that did not run to its end. A reducer combines them in this
    /// order (EN-31).
    pub results: Vec<Option<T>>,
    /// The chunks that failed in a run that keeps going, by their places (EN-44). When
    /// the run ended with the error of a chunk, those before it; when it was
    /// interrupted, all that failed until then.
    pub failed: Vec<(usize, Error)>,
    /// What ended the run before all chunks had run.
    pub error: Option<Failure>,
    /// What the user is to be told of the run, beside what was known before it.
    pub warnings: Vec<Warning>,
    /// The highest resident memory of the process during the run (EN-28),
    /// `None` when the system does not tell.
    pub peak_memory: Option<u64>,
}

/// The error that ended a run.
#[derive(Debug)]
pub struct Failure {
    /// The chunk that it is of, `None` for an interrupt.
    pub chunk: Option<usize>,
    /// The error.
    pub error: Error,
}

/// What the threads of a run share.
struct Shared<'r> {
    id: u64,
    pool: &'r Pool,
    sinks: &'r [&'r dyn Ordered],
    seed: u64,
    keep_going: bool,
    stop: Stop,
    /// The chunks that run, with their estimates.
    running: Mutex<BTreeMap<usize, u64>>,
    /// A chunk ended, or the run stops.
    changed: Condvar,
}

impl Shared<'_> {
    /// Runs one chunk, on its thread. Gives its result or, in a run that keeps
    /// going, its error, and `None` when it says nothing: the chunk was stopped,
    /// or its error ends the run.
    fn coordinate<T>(
        &self,
        index: usize,
        work: impl Fn(&Chunk<'_>) -> Result<T, Error>,
    ) -> Option<Result<T, Error>> {
        let chunk = Chunk {
            place: index,
            shared: self,
            steps: AtomicU64::new(0),
        };
        let result = caught(|| work(&chunk)).flatten();
        if self.stop.stops(index) {
            return None;
        }
        // After every piece that it gave.
        let mut place = chunk.step();
        let result = match result {
            Err(Error::Stopped) => Err(Error::Misused("a chunk stopped that was not told to")),
            result => result,
        };
        if let Err(error) = &result
            && (!self.keep_going || error.concerns_run())
        {
            self.fail(place, result.err()?);
            return None;
        }
        for sink in self.sinks {
            place.step += 1;
            // Each of them, also after one that failed: it may have an error
            // that comes before.
            if let Err((place, error)) = sink.end_chunk(&self.stop, place, result.is_ok()) {
                self.fail(place, error);
            }
        }
        Some(result)
    }

    fn fail(&self, place: Place, error: Error) {
        self.stop.fail(place, error);
        self.wake();
    }

    /// Lets every thread that waits see that the run stops.
    fn wake(&self) {
        for sink in self.sinks {
            sink.wake();
        }
        drop(lock(&self.running));
        self.changed.notify_all();
    }

    fn misused(&self, how: &'static str) {
        let nowhere = Place {
            chunk: usize::MAX - 1,
            step: 0,
        };
        self.stop.fail(nowhere, Error::Misused(how));
    }
}

/// Says that a chunk ended when its thread does, whatever happened.
struct Ended<'r> {
    shared: &'r Shared<'r>,
    index: usize,
}

impl Drop for Ended<'_> {
    fn drop(&mut self) {
        lock(&self.shared.running).remove(&self.index);
        self.shared.changed.notify_all();
    }
}

/// What no code of a caller runs under is never left half changed.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A chunk that runs: what its work asks of the runner.
pub struct Chunk<'r> {
    place: usize,
    shared: &'r Shared<'r>,
    /// The pieces that it gave so far, to any output.
    steps: AtomicU64,
}

impl Chunk<'_> {
    /// Its place in the order of the run and of the outputs, from 0, that of its
    /// estimate: [`Chunk::place`](crate::plan::Chunk::place) of the plan, and
    /// not the index of the chunk there.
    pub fn place(&self) -> usize {
        self.place
    }

    /// The seed of what is drawn at random (EN-41): [`seed`](fn@seed) of the
    /// seed of the run and of these. The index and the piece are those that the
    /// plan gives the chunk, not its [`place`](Self::place).
    pub fn seed(&self, index: u64, piece: u64, batch: u64) -> u64 {
        seed(self.shared.seed, index, piece, batch)
    }

    /// Whether it is to stop. A long job asks this from time to time, on any
    /// thread, and gives [`Error::Stopped`].
    pub fn is_stopped(&self) -> bool {
        self.shared.stop.stops(self.place)
    }

    /// Asks whether it is to stop. The other calls do so first; work asks
    /// between two things that take long, and before it commits a file.
    ///
    /// # Errors
    ///
    /// [`Error::Stopped`], which the work gives back.
    pub fn check(&self) -> Result<(), Error> {
        if self.is_stopped() {
            return Err(Error::Stopped);
        }
        Ok(())
    }

    /// Runs `job` on the pool, and waits for it. Loops of rayon in it use the
    /// whole pool. It must not wait (EN-19), for a source or for an output.
    ///
    /// # Errors
    ///
    /// [`Error::Stopped`], and a panic of the job.
    pub fn compute<T: Send>(&self, job: impl FnOnce() -> T + Send) -> Result<T, Error> {
        self.check()?;
        self.shared.pool.compute(job)
    }

    /// The most batches that [`in_order`](Self::in_order) holds at once, those
    /// whose results wait for one before them included: one more than the pool
    /// has threads.
    pub fn batches(&self) -> usize {
        self.shared.pool.threads().get().saturating_add(1)
    }

    /// Computes the batches of a stream in parallel and takes the results in
    /// their order, up to the first error in that order.
    ///
    /// `next` gives the batches one after the other, until `None`, and `take`
    /// gets the result of each. Both run on the calling thread and may wait: for
    /// a source, or for an output that `take` gives a piece to. `job` runs on
    /// the pool and must not (EN-19). It gets the number of the batch, from 0.
    ///
    /// # Errors
    ///
    /// The first of `next`, `job` and `take`, in the order in which one thread
    /// alone would call them; a panic of any; [`Error::Stopped`]; a call from a
    /// thread of the pool, which would wait.
    pub fn in_order<B: Send, T: Send>(
        &self,
        mut next: impl FnMut() -> Result<Option<B>, Error>,
        job: impl Fn(usize, B) -> Result<T, Error> + Sync,
        mut take: impl FnMut(usize, T) -> Result<(), Error>,
    ) -> Result<(), Error> {
        Self::may_wait()?;
        let most = self.batches();
        let over = AtomicBool::new(false);
        let (over, job) = (&over, &job);
        let (sender, receiver) = mpsc::channel();
        // `next` and `take` are dropped when no batch is taken any more, before
        // the wait for the jobs that were given.
        self.shared.pool.scope(move |scope| {
            let result = caught(|| {
                let (mut given, mut taken) = (0, 0);
                let mut end = None;
                let mut done = BTreeMap::new();
                loop {
                    done.extend(receiver.try_iter());
                    while let Some(result) = done.remove(&taken) {
                        self.check()?;
                        take(taken, result?)?;
                        taken += 1;
                    }
                    if end.is_none() && given - taken < most {
                        self.check()?;
                        match caught(&mut next).flatten() {
                            Ok(Some(batch)) => {
                                let (sender, number) = (sender.clone(), given);
                                scope.spawn(move |_| {
                                    let result =
                                        if over.load(Ordering::Relaxed) || self.is_stopped() {
                                            Err(Error::Stopped)
                                        } else {
                                            caught(|| job(number, batch)).flatten()
                                        };
                                    // Nobody takes it after an error.
                                    let _ = sender.send((number, result));
                                });
                                given += 1;
                            }
                            Ok(None) => end = Some(Ok(())),
                            // After the batches before it, which may fail too.
                            Err(error) => end = Some(Err(error)),
                        }
                    } else if given == taken {
                        return end.unwrap_or(Ok(()));
                    } else {
                        // Every job sends its result, and one that is given and
                        // not taken is still to come.
                        done.extend(receiver.recv().ok());
                    }
                }
            })
            .flatten();
            over.store(true, Ordering::Relaxed);
            result
        })
    }

    /// Gives the next piece of the chunk to an ordered output, one of those
    /// that the run was given (EN-30), and waits while there is no room for it.
    /// Pieces are written in the order of these calls, which one thread makes.
    ///
    /// # Errors
    ///
    /// [`Error::Stopped`], also when the output failed, whose error the runner
    /// has; a call from a thread of the pool, which would wait.
    pub fn push<P: Piece>(&self, sink: &OrderedSink<'_, P>, piece: P) -> Result<(), Error> {
        Self::may_wait()?;
        if !sink.is_of(self.shared.id) {
            return Err(Error::Misused("the output is none of the run"));
        }
        self.check()?;
        if let Err((place, error)) = sink.push(&self.shared.stop, self.step(), piece) {
            self.shared.fail(place, error);
        }
        self.check()
    }

    fn may_wait() -> Result<(), Error> {
        if on_pool() {
            return Err(Error::Misused("a thread of the pool would wait"));
        }
        Ok(())
    }

    fn step(&self) -> Place {
        Place {
            chunk: self.place,
            step: self.steps.fetch_add(1, Ordering::SeqCst),
        }
    }
}

impl fmt::Debug for Chunk<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Chunk")
            .field("place", &self.place)
            .finish_non_exhaustive()
    }
}
