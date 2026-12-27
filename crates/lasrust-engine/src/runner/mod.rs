//! Runs the chunks of a plan: which run at once, on which threads, in which
//! memory, and how they end (sections 6.4 and 6.9 of the specification).
//!
//! What is done with a chunk is a closure of the caller, so that this module
//! knows nothing of reading or of stages. [`Runner::run`] starts the chunks in
//! their order, as far as their estimates fit the memory (EN-24), and
//! [`Runner::run_asking`] asks for the estimate of a chunk when its turn comes.
//! Each has a thread of its own, its coordinator, outside the [`Pool`] of
//! threads that compute (EN-19). The closure runs there: it may wait for a
//! source or for its turn in an output, and gives what is to be computed to the
//! pool through its [`Chunk`]:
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
//! use lasrust_engine::runner::{Commit, Error, OrderedSink, Pool, Runner};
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
pub(crate) mod tests;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread::{self, ScopedJoinHandle};
use std::time::Duration;

pub use self::error::Error;
pub(crate) use self::error::note_places;
pub use self::memory::{
    Given, SmallerChunks, UNKNOWN_BUDGET, Warning, chunk_memory, default_budget,
};
pub use self::pool::{BLOCK, Pool, reduce_blocks, seed, sum, threads, try_map};
pub(crate) use self::sink::chunks_written;
pub use self::sink::{Commit, Ordered, OrderedSink, Piece, SPILL_BYTES, WAITING_MEMORY};
pub use self::spill::Spill;
pub(crate) use self::spill::{Extent, Space as Free};

use crate::platform::Signal;

use self::memory::LOOK;
pub(crate) use self::memory::{Bytes, Peak};
pub(crate) use self::pool::caught;
use self::pool::on_pool;
use self::stop::{Place, Stop};

/// Waits until threads are gone. The end of a scope waits for what they do, and not until
/// the system has none of them, which a program that calls `fork` after a run needs
/// (BN-5). A panic goes on here, as at the end of the scope.
pub(crate) fn join<'s>(threads: impl IntoIterator<Item = ScopedJoinHandle<'s, ()>>) {
    for thread in threads {
        if let Err(panic) = thread.join() {
            std::panic::resume_unwind(panic);
        }
    }
}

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
    /// exceed it together, but for one that exceeds it alone (EN-25), and for what
    /// chunks turn out to need while they run ([`Chunk::needs`]).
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
    /// What would make smaller chunks, which [`Warning::ChunkTooLarge`] then suggests.
    pub smaller: SmallerChunks,
    /// The signal that asks the run to stop, once there is one (EN-45), asked
    /// again and again: [`Interrupt::signal`](crate::platform::Interrupt::signal)
    /// in a program.
    pub interrupted: &'a (dyn Fn() -> Option<Signal> + Sync),
    /// Called once when a run ends early, as soon as no chunk that still counts
    /// runs: it frees the chunks that wait for remote data, and the question for
    /// an estimate that does ([`run_asking`](Self::run_asking)), for which it calls
    /// [`ByteSources::cancel`](lasrust_io::ByteSources::cancel) (EN-43).
    pub release: &'a (dyn Fn() + Sync),
    /// Told of what the user should know while the run goes on, each once: the
    /// first chunk that is too large (EN-25), and that the system refused a
    /// thread (EN-24). It is called on the thread of the chunk concerned, before
    /// its work, and may take its time: other chunks go on. What it is told is
    /// not in [`Outcome::warnings`].
    pub warn: &'a (dyn Fn(Warning) + Sync),
    /// Asked just before a chunk starts, with its place and the estimate that is
    /// known: what it is to count with by then, since the chunks before it may
    /// have shown that the estimate is wrong (EN-24). It is called on the thread
    /// that starts chunks, again whenever a chunk that waits for memory may fit,
    /// and must not wait. When it panics, the estimate stays.
    pub revise: &'a (dyn Fn(usize, u64) -> u64 + Sync),
    /// Asked together with [`revise`](Self::revise), with the place of the chunk that
    /// is about to start and of each that runs: the most memory that it may come to
    /// take while its estimate is not certain, at least that estimate or 0. A chunk
    /// starts beside others when all of them fit with it. One that is alone starts in
    /// any case, and no warning speaks of it (EN-24). [`Chunk::learned`] has it asked
    /// again. When it panics, the estimate counts.
    pub at_most: &'a (dyn Fn(usize) -> u64 + Sync),
    /// Asked whenever a chunk may start beside others: the bytes that the run holds for
    /// itself by then and that no reservation knew of, since they grow with it. They are
    /// taken off [`memory`](Self::memory) (EN-23). It must not wait.
    pub beside: &'a (dyn Fn() -> u64 + Sync),
    /// Told of each chunk that ended, by its place, while the run goes on: that its
    /// work was done, or its error in a run that [keeps going](Self::keep_going). It
    /// is called on the thread of the chunk, and not for a chunk that was stopped,
    /// nor for the one whose error ends the run.
    pub ended: &'a (dyn Fn(usize, Result<(), &Error>) + Sync),
    /// How often the thread that started a run looks for a signal, and at the
    /// memory, when nothing else happens.
    look: Duration,
}

/// The most chunks that run at once on a pool with so many threads: two for each (D214).
pub(crate) fn at_once(threads: NonZeroUsize) -> NonZeroUsize {
    threads.saturating_mul(NonZeroUsize::MIN.saturating_add(1))
}

impl<'a> Runner<'a> {
    /// A runner on `pool` with `memory` bytes for the chunks, which stops at
    /// the first error and which nobody interrupts.
    pub fn new(pool: &'a Pool, memory: u64) -> Self {
        Self {
            pool,
            memory,
            most: at_once(pool.threads()),
            keep_going: false,
            seed: 0,
            smaller: SmallerChunks::None,
            interrupted: &|| None,
            release: &|| {},
            warn: &|_| {},
            revise: &|_, known| known,
            at_most: &|_| 0,
            beside: &|| 0,
            ended: &|_, _| {},
            look: LOOK,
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
        self.go(estimates.len(), Source::Known(estimates), sinks, work)
    }

    /// Runs `work` for each of `count` chunks, as [`run`](Self::run) does, whose
    /// estimates are not known before: `estimate` gives that of one chunk.
    ///
    /// It is called once for each chunk, in their order, on a thread of its own:
    /// for a chunk when the one before it was started, so for one ahead at most.
    /// Meanwhile that one and others run and end. It may wait, as for the
    /// hierarchy of a remote dataset (EN-14).
    ///
    /// Its error, or panic, is one of the chunk, at its beginning (EN-43): the
    /// chunks before it run to their ends, and in a run that
    /// [keeps going](Self::keep_going) the chunk has failed and the next is asked
    /// for, unless the error [concerns the run](Error::concerns_run).
    ///
    /// A run that ends early waits for it. So whatever it waits for must end when
    /// [`release`](Self::release) was called, as every read of a remote source
    /// does, and what takes long otherwise asks [`Asked::check`] now and then.
    /// It must not wait for a later chunk, nor for its own.
    pub fn run_asking<T: Send>(
        &self,
        count: usize,
        mut estimate: impl FnMut(&Asked<'_>) -> Result<u64, Error> + Send,
        sinks: &[&dyn Ordered],
        work: impl Fn(&Chunk<'_>) -> Result<T, Error> + Sync,
    ) -> Outcome<T> {
        self.go(count, Source::Asked(&mut estimate), sinks, work)
    }

    fn go<T: Send>(
        &self,
        count: usize,
        source: Source<'_>,
        sinks: &[&dyn Ordered],
        work: impl Fn(&Chunk<'_>) -> Result<T, Error> + Sync,
    ) -> Outcome<T> {
        static RUNS: AtomicU64 = AtomicU64::new(1);
        let _places = error::note_places();
        let mut peak = Peak::start();
        let shared = Shared {
            id: RUNS.fetch_add(1, Ordering::Relaxed),
            pool: self.pool,
            sinks,
            seed: self.seed,
            keep_going: self.keep_going,
            stop: Stop::new(),
            memory: self.memory,
            running: Mutex::new(BTreeMap::new()),
            changed: Condvar::new(),
            untold: Mutex::new(BTreeMap::new()),
        };
        let results = Mutex::new((0..count).map(|_| None).collect::<Vec<Option<T>>>());
        let failed = Mutex::new(Vec::new());
        // The errors of estimates, each until its chunk is started, to end with it.
        let unknown = Mutex::new(BTreeMap::new());
        let mut large = Vec::new();
        let mut most_estimated = 0;

        // Every one is marked, so that one given twice is noticed.
        let fresh = sinks.iter().filter(|s| s.use_once(shared.id)).count() == sinks.len();
        if on_pool() {
            shared.misused("a run was started on a thread of the pool");
        } else if !fresh {
            shared.misused("an ordered output was given to a run twice");
        } else {
            let answer = Mutex::new(None);
            thread::scope(|scope| {
                let threads = RefCell::new(Vec::new());
                let mut estimate: Box<dyn FnMut(usize) -> Option<u64>> = match source {
                    Source::Known(estimates) => Box::new(|index| Some(estimates[index])),
                    Source::Asked(estimate) => {
                        let (ask, asked) = mpsc::channel();
                        let (shared, unknown, answer) = (&shared, &unknown, &answer);
                        let started = thread::Builder::new()
                            .name("estimates".into())
                            .spawn_scoped(scope, move || {
                                // Until the run asks for no other.
                                for index in asked {
                                    let bytes = shared.estimate(index, estimate, unknown);
                                    *lock(answer) = Some((index, bytes));
                                    shared.notify();
                                }
                            });
                        match started {
                            Ok(thread) => threads.borrow_mut().push(thread),
                            Err(error) => shared
                                .stop
                                .fail(Place { chunk: 0, step: 0 }, Error::Threads(error)),
                        }
                        let mut last = None;
                        Box::new(move |index| {
                            if last.replace(index) != Some(index) {
                                // It fails only when there is no thread, and then
                                // the run ends.
                                let _ = ask.send(index);
                            }
                            (*lock(answer))
                                .filter(|&(of, _)| of == index)
                                .map(|(_, bytes)| bytes)
                        })
                    }
                };
                let start = Start {
                    count,
                    estimate: &mut *estimate,
                    large: &mut large,
                    peak: &mut peak,
                    most_estimated: &mut most_estimated,
                };
                self.start(&shared, start, |index| {
                    let (shared, results, failed, work) = (&shared, &results, &failed, &work);
                    let unknown = &unknown;
                    thread::Builder::new()
                        .name(format!("chunk-{index}"))
                        .spawn_scoped(scope, move || {
                            let _ended = Ended { shared, index };
                            let error = lock(unknown).remove(&index);
                            let work = |chunk: &Chunk<'_>| {
                                let told = lock(&shared.untold).remove(&index);
                                told.into_iter().flatten().for_each(self.warn);
                                match error {
                                    Some(error) => Err(error),
                                    None => work(chunk),
                                }
                            };
                            let result = shared.coordinate(index, work);
                            if let Some(result) = &result {
                                let told =
                                    caught(|| (self.ended)(index, result.as_ref().map(drop)));
                                if let Err(error) = told {
                                    let step = u64::MAX;
                                    shared.fail(Place { chunk: index, step }, error);
                                }
                            }
                            match result {
                                Some(Ok(result)) => lock(results)[index] = Some(result),
                                Some(Err(error)) => lock(failed).push((index, error)),
                                None => {}
                            }
                        })
                        .map(|thread| {
                            let mut threads = threads.borrow_mut();
                            join(threads.extract_if(.., |t| t.is_finished()));
                            threads.push(thread);
                        })
                });
                // It lets go of the thread that estimates.
                drop(estimate);
                join(threads.into_inner());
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
            large.retain(|&(index, _)| index <= chunk);
        }
        failed.sort_by_key(|&(index, _)| index);
        // Of a chunk that was never started, only that its thread was refused is
        // worth telling.
        let untold = (shared.untold.into_inner()).unwrap_or_else(PoisonError::into_inner);
        let mut warnings: Vec<Warning> = untold.into_values().flatten().collect();
        warnings.retain(|warning| matches!(warning, Warning::ThreadsRefused { .. }));
        warnings.extend(memory::too_large(&large, self.memory));
        Outcome {
            results: results.into_inner().unwrap_or_else(PoisonError::into_inner),
            failed,
            error,
            warnings,
            peak_memory: peak.end(),
            peak_estimate: most_estimated.min(u128::from(u64::MAX)) as u64,
        }
    }

    /// Starts the chunks in their order, each when it fits (EN-24), until all
    /// ended or the run stops.
    fn start(
        &self,
        shared: &Shared<'_>,
        start: Start<'_>,
        spawn: impl Fn(usize) -> std::io::Result<()>,
    ) {
        let Start {
            count,
            estimate,
            large,
            peak,
            most_estimated,
        } = start;
        let mut next = 0;
        // The estimate of `next`, once it is known.
        let mut known = None;
        // The chunks that ran when the system refused a thread: it is asked again
        // once one of them ended.
        let mut refused = None;
        // How often it was refused with nothing running since it last gave one.
        let mut tries = 0;
        let mut warned = false;
        let mut released = false;
        let mut release = || {
            if !std::mem::replace(&mut released, true) {
                (self.release)();
            }
        };
        loop {
            let ended = lock(&shared.running).is_empty();
            if ended && (next == count || shared.stop.is_set()) {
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
            while next < count && !shared.stop.is_set() {
                if known.is_none() {
                    known = estimate(next);
                }
                // The chunks that run go on while it is not known.
                let Some(bytes) = known else { break };
                if running.len() >= most {
                    break;
                }
                let bytes = caught(|| (self.revise)(next, bytes)).unwrap_or(bytes);
                let sum = running
                    .values()
                    .map(|&bytes| u128::from(bytes))
                    .sum::<u128>();
                let at_most = |place, own: u64| {
                    let most = caught(|| (self.at_most)(place)).unwrap_or(0);
                    u128::from(own.max(most))
                };
                let fits = running.is_empty() || {
                    let own = at_most(next, bytes);
                    let all = running.iter().map(|(&place, &own)| at_most(place, own));
                    let beside = caught(self.beside).unwrap_or(0);
                    own + all.sum::<u128>() + u128::from(beside) <= u128::from(self.memory)
                };
                if !fits {
                    break;
                }
                // Once, also when its thread is refused and asked for again.
                if bytes > self.memory && large.last().is_none_or(|&(last, _)| last != next) {
                    if large.is_empty() {
                        let warning = Warning::ChunkTooLarge {
                            chunk: next,
                            estimate: bytes,
                            memory: self.memory,
                            smaller: self.smaller,
                        };
                        shared.tell_with(next, warning);
                    }
                    large.push((next, bytes));
                }
                running.insert(next, bytes);
                match spawn(next) {
                    Ok(()) => {
                        (next, known, tries) = (next + 1, None, 0);
                        *most_estimated = (*most_estimated).max(sum + u128::from(bytes));
                    }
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
                            if !std::mem::replace(&mut warned, true) {
                                shared.tell_with(next, Warning::ThreadsRefused { running });
                            }
                            break;
                        }
                    }
                }
            }
            let asks = next < count && known.is_none() && !shared.stop.is_set();
            if !running.is_empty() || asks {
                drop(shared.changed.wait_timeout(running, self.look));
            } else if tries > 0 {
                drop(running);
                thread::sleep(PAUSE);
            }
        }
        if shared.stop.is_set() {
            release();
        }
    }
}

/// Where the estimates of a run come from.
enum Source<'r> {
    Known(&'r [u64]),
    Asked(&'r mut (dyn FnMut(&Asked<'_>) -> Result<u64, Error> + Send)),
}

/// What [`Runner::start`] goes by.
struct Start<'r> {
    /// How many chunks there are.
    count: usize,
    /// The estimate of a chunk, `None` while it is not known: it is asked for
    /// again then, once something changed. It never waits.
    estimate: &'r mut dyn FnMut(usize) -> Option<u64>,
    /// Takes the chunks that are too large, with their estimates.
    large: &'r mut Vec<(usize, u64)>,
    peak: &'r mut Peak,
    /// The highest sum of the estimates of the chunks that ran at once.
    most_estimated: &'r mut u128,
}

/// A chunk whose estimate is asked for ([`Runner::run_asking`]).
pub struct Asked<'r> {
    place: usize,
    shared: &'r Shared<'r>,
}

impl Asked<'_> {
    /// Its place in the order of the run ([`Chunk::place`]).
    pub fn place(&self) -> usize {
        self.place
    }

    /// Whether nobody needs the estimate any more, since the run ends before the
    /// chunk.
    pub fn is_stopped(&self) -> bool {
        self.shared.stop.stops(self.place)
    }

    /// Asks whether to stop.
    ///
    /// # Errors
    ///
    /// [`Error::Stopped`], which is to be given back.
    pub fn check(&self) -> Result<(), Error> {
        if self.is_stopped() {
            return Err(Error::Stopped);
        }
        Ok(())
    }
}

impl fmt::Debug for Asked<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Asked")
            .field("place", &self.place)
            .finish_non_exhaustive()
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
            .field("smaller", &self.smaller)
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
    /// What the user is to be told of the run, beside what was known before it
    /// and what [`Runner::warn`] was told. When more than one chunk was too large
    /// (EN-25), their number and the largest: those of the whole run, when one
    /// failed and ended it, those up to that one, and when a signal did, those
    /// that it had come to.
    pub warnings: Vec<Warning>,
    /// The highest resident memory of the process during the run (EN-28),
    /// `None` when the system does not tell.
    pub peak_memory: Option<u64>,
    /// The highest sum of the estimates of the chunks that ran at once, as each was
    /// let in with (EN-24): what stands beside `peak_memory`.
    pub peak_estimate: u64,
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
    /// The memory for chunks.
    memory: u64,
    /// The chunks that run, with their estimates.
    running: Mutex<BTreeMap<usize, u64>>,
    /// A chunk ended, an estimate is known, or the run stops.
    changed: Condvar,
    /// What each of these chunks is to tell the user when it starts.
    untold: Mutex<BTreeMap<usize, Vec<Warning>>>,
}

impl Shared<'_> {
    /// Asks for the estimate of a chunk. An error is kept for the chunk, which
    /// needs no memory to end with it.
    fn estimate(
        &self,
        index: usize,
        estimate: &mut (dyn FnMut(&Asked<'_>) -> Result<u64, Error> + Send),
        unknown: &Mutex<BTreeMap<usize, Error>>,
    ) -> u64 {
        let asked = Asked {
            place: index,
            shared: self,
        };
        let result = asked.check();
        let result = result.and_then(|()| caught(|| estimate(&asked)).flatten());
        result.unwrap_or_else(|error| {
            lock(unknown).insert(index, error);
            0
        })
    }

    /// Runs one chunk, on its thread. Gives its result or, in a run that keeps
    /// going, its error, and `None` when it says nothing: the chunk was stopped,
    /// or its error ends the run.
    fn coordinate<T>(
        &self,
        index: usize,
        work: impl FnOnce(&Chunk<'_>) -> Result<T, Error>,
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
        self.notify();
    }

    fn tell_with(&self, index: usize, warning: Warning) {
        lock(&self.untold).entry(index).or_default().push(warning);
    }

    /// Has the thread that starts chunks look again at what there is to do.
    fn notify(&self) {
        // The lock, so that it is not between its look and its wait.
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

    /// The seed of the run, for what all chunks draw alike (D271).
    pub fn seed_of_run(&self) -> u64 {
        self.shared.seed
    }

    /// It turned out to need more memory than its estimate: it counts with so many
    /// bytes from now on, never with fewer than before, and the chunks after it
    /// start when there is room beside that (EN-24). It does not wait itself.
    pub fn needs(&self, bytes: u64) {
        if let Some(own) = lock(&self.shared.running).get_mut(&self.place) {
            *own = bytes.max(*own);
        }
    }

    /// It found something that [`Runner::at_most`] goes by: the chunks that wait for
    /// room are looked at again. It does not wait for them.
    pub fn learned(&self) {
        self.shared.notify();
    }

    /// The bytes with which it counts now, among those that run.
    pub fn counted(&self) -> u64 {
        let running = lock(&self.shared.running);
        running.get(&self.place).copied().unwrap_or_default()
    }

    /// The memory for all chunks that run at once (EN-23).
    pub(crate) fn memory(&self) -> u64 {
        self.shared.memory
    }

    /// The threads of the pool for each chunk that runs just now, one at least: for a
    /// job whose threads wait for each other, which is slower when several such jobs
    /// share all of them (D322). What the job gives must not depend on it.
    pub fn threads(&self) -> NonZeroUsize {
        let running = lock(&self.shared.running).len().max(1);
        let each = self.shared.pool.threads().get() / running;
        NonZeroUsize::new(each).unwrap_or(NonZeroUsize::MIN)
    }

    /// It took so many bytes that no estimate knew of, beside all others.
    pub(crate) fn needs_more(&self, bytes: u64) {
        if let Some(own) = lock(&self.shared.running).get_mut(&self.place) {
            *own = own.saturating_add(bytes);
        }
    }

    /// Whether it is to stop. A long job asks this from time to time, on any
    /// thread, and gives [`Error::Stopped`].
    pub fn is_stopped(&self) -> bool {
        #[cfg(test)]
        tests::hear(self);
        self.shared.stop.stops(self.place)
    }

    /// Asks whether it is to stop. The other calls do so first; work asks
    /// between two things that take long, and before it commits a file.
    ///
    /// # Errors
    ///
    /// [`Error::Stopped`], which the work gives back.
    pub fn check(&self) -> Result<(), Error> {
        #[cfg(test)]
        tests::count(self);
        if self.is_stopped() {
            return Err(Error::Stopped);
        }
        Ok(())
    }

    /// Stops the run for a signal that the chunk heard of before the runner asked.
    pub(crate) fn interrupt(&self, signal: Signal) {
        self.shared.stop.interrupt(signal);
        self.shared.wake();
    }

    /// The pool of the run.
    pub(crate) fn pool(&self) -> &Pool {
        self.shared.pool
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
        next: impl FnMut() -> Result<Option<B>, Error>,
        job: impl Fn(usize, B) -> Result<T, Error> + Sync,
        take: impl FnMut(usize, T) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.in_order_within(self.batches(), next, job, take)
    }

    /// As [`in_order`](Self::in_order), with at most `most` batches at once, one at
    /// least, and no more than [`batches`](Self::batches): for batches that together
    /// would need more memory than there is.
    ///
    /// # Errors
    ///
    /// Those of [`in_order`](Self::in_order).
    pub fn in_order_within<B: Send, T: Send>(
        &self,
        most: usize,
        mut next: impl FnMut() -> Result<Option<B>, Error>,
        job: impl Fn(usize, B) -> Result<T, Error> + Sync,
        mut take: impl FnMut(usize, T) -> Result<(), Error>,
    ) -> Result<(), Error> {
        Self::may_wait()?;
        let most = most.clamp(1, self.batches());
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
