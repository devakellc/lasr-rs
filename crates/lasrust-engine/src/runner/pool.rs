//! The pool of threads that computes (EN-18), and what is computed on it in an
//! order that no thread decides (EN-21, EN-40).

use std::fmt;
use std::io;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use rayon::prelude::*;

use super::error::{Error, panics_so_far};
use super::memory::Warning;
use crate::pipeline::Options;

/// The threads of a run (EN-6): what the pipeline asks for, up to those that
/// can run at once, which
/// [`available_parallelism`](std::thread::available_parallelism) says. When
/// that cannot be told, a number that was asked for is kept, and all of them is
/// one, with a warning.
pub fn threads(
    options: &Options,
    available: io::Result<NonZeroUsize>,
) -> (NonZeroUsize, Option<Warning>) {
    match (available, options.ncores) {
        (Ok(available), _) => (options.threads(available), None),
        (Err(_), Some(asked)) => (asked, None),
        (Err(_), None) => (NonZeroUsize::MIN, Some(Warning::ThreadsUnknown)),
    }
}

/// The threads that compute. They never wait (EN-19): what waits runs on the
/// thread of a chunk.
pub struct Pool {
    /// The pool, `None` for the global one.
    own: Option<rayon::ThreadPool>,
    threads: NonZeroUsize,
    /// Those of a pool of its own.
    started: Vec<JoinHandle<()>>,
}

/// A pool of its own waits until its threads are gone. Rayon tells them to end and no more,
/// and a run in another program leaves none behind (BN-5).
impl Drop for Pool {
    fn drop(&mut self) {
        let Some(own) = self.own.take() else {
            return;
        };
        // A thread that waits for itself would wait for ever.
        let is_of_it = own.current_thread_index().is_some();
        drop(own);
        if !is_of_it {
            join(&mut self.started);
        }
    }
}

fn join(threads: &mut Vec<JoinHandle<()>>) {
    for thread in threads.drain(..) {
        // Rayon catches the panics of jobs.
        let _ = thread.join();
    }
}

impl Pool {
    /// Whether it is that of one run, and not the global one.
    pub(crate) fn is_own(&self) -> bool {
        self.own.is_some()
    }

    /// The global pool of the process, which is made here (EN-18). It can be
    /// made once: a process that made it before keeps it as it is, and a
    /// warning says so when the number of its threads is another.
    ///
    /// # Errors
    ///
    /// The system gives no threads. The pool cannot be made again then, and every
    /// later call gives the error too.
    pub fn global(threads: NonZeroUsize) -> Result<(Self, Option<Warning>), Error> {
        // Rayon tries once in a process, and panics in what asks for the pool
        // after that failed.
        static FAILED: Mutex<Option<String>> = Mutex::new(None);
        let mut failed = FAILED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(error) = &*failed {
            return Err(Error::Threads(io::Error::other(error.clone())));
        }
        let built = builder(threads).build_global();
        if let Err(error) = &built
            && std::error::Error::source(error).is_some()
        {
            let error = failed.insert(error.to_string()).clone();
            return Err(Error::Threads(io::Error::other(error)));
        }
        drop(failed);
        let held = NonZeroUsize::new(rayon::current_num_threads()).unwrap_or(NonZeroUsize::MIN);
        let warning = (held != threads).then_some(Warning::PoolKept {
            asked: threads,
            held,
        });
        let pool = Self {
            own: None,
            threads: held,
            started: Vec::new(),
        };
        Ok((pool, warning))
    }

    /// A pool of its own, which a test needs that compares numbers of threads.
    /// A program has the global one.
    ///
    /// # Errors
    ///
    /// The system gives no threads.
    pub fn separate(threads: NonZeroUsize) -> Result<Self, Error> {
        let mut started = Vec::new();
        let own = builder(threads)
            .spawn_handler(|of_pool| {
                let name = of_pool.name().unwrap_or("compute").to_owned();
                let thread = thread::Builder::new().name(name);
                started.push(thread.spawn(|| of_pool.run())?);
                Ok(())
            })
            .build()
            .map_err(|error| {
                // Those that the system gave are told to end.
                join(&mut started);
                Error::Threads(io::Error::other(error.to_string()))
            })?;
        Ok(Self {
            threads: NonZeroUsize::new(own.current_num_threads()).unwrap_or(NonZeroUsize::MIN),
            own: Some(own),
            started,
        })
    }

    /// The number of its threads.
    pub fn threads(&self) -> NonZeroUsize {
        self.threads
    }

    /// The pool for who takes one of rayon; `None` for the global one.
    pub(crate) fn own(&self) -> Option<&rayon::ThreadPool> {
        self.own.as_ref()
    }

    /// Runs `job` on the pool while the calling thread waits, or at once on a
    /// thread of the pool itself. A panic of the job, or of what it started on
    /// other threads of the pool, is an error (EN-20).
    pub(super) fn compute<T: Send>(&self, job: impl FnOnce() -> T + Send) -> Result<T, Error> {
        // Caught on the thread of the job, which knows the place of its panic.
        let job = || caught(job);
        match &self.own {
            Some(own) => own.install(job),
            None => rayon::scope(|_| job()),
        }
    }

    /// Runs `body` on the calling thread, which gives jobs to the pool through
    /// the scope and waits for all of them at the end.
    pub(super) fn scope<'scope, T>(&self, body: impl FnOnce(&rayon::Scope<'scope>) -> T) -> T {
        match &self.own {
            Some(own) => own.in_place_scope(body),
            None => rayon::in_place_scope(body),
        }
    }
}

impl fmt::Debug for Pool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pool")
            .field("global", &self.own.is_none())
            .field("threads", &self.threads)
            .finish()
    }
}

fn builder(threads: NonZeroUsize) -> rayon::ThreadPoolBuilder {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads.get())
        .thread_name(|index| format!("compute-{index}"))
}

/// Whether the calling thread is one of a pool, which may not wait (EN-19).
pub(super) fn on_pool() -> bool {
    rayon::current_thread_index().is_some()
}

/// Calls `job`, whose panic is an error (EN-20).
pub(crate) fn caught<T>(job: impl FnOnce() -> T) -> Result<T, Error> {
    let since = panics_so_far();
    panic::catch_unwind(AssertUnwindSafe(job)).map_err(|payload| Error::panicked(&*payload, since))
}

/// What `job` gives for each number below `count`, in their order, computed in
/// parallel. The error is that of the lowest number that has one, whatever the
/// threads do: collecting into a `Result` with rayon gives any of them. Numbers
/// above one that failed may be left out.
///
/// # Errors
///
/// The first one of `job`; a panic of `job` is one.
pub fn try_map<T: Send>(
    count: usize,
    job: impl Fn(usize) -> Result<T, Error> + Sync,
) -> Result<Vec<T>, Error> {
    let failed = AtomicUsize::new(usize::MAX);
    let done: Vec<Option<Result<T, Error>>> = (0..count)
        .into_par_iter()
        .map(|index| {
            if index > failed.load(Ordering::Relaxed) {
                return None;
            }
            let result = caught(|| job(index)).flatten();
            if result.is_err() {
                failed.fetch_min(index, Ordering::Relaxed);
            }
            Some(result)
        })
        .collect();
    // Up to the first error every number has its result.
    done.into_iter().flatten().collect()
}

/// The values of a block of [`reduce_blocks`]. It is a part of the result, not
/// a setting: another number gives other last bits.
pub const BLOCK: usize = 65_536;

/// Reduces `length` values over blocks of [`BLOCK`], each of which `block`
/// reduces from its first to its last, in parallel, and combines the blocks in
/// their order (EN-21): the result has the same bits for any number of
/// threads. `None` for no value.
pub fn reduce_blocks<T: Send>(
    length: usize,
    block: impl Fn(Range<usize>) -> T + Sync,
    combine: impl FnMut(T, T) -> T,
) -> Option<T> {
    let blocks: Vec<T> = (0..length.div_ceil(BLOCK))
        .into_par_iter()
        .map(|index| {
            let start = index * BLOCK;
            block(start..length.min(start.saturating_add(BLOCK)))
        })
        .collect();
    blocks.into_iter().reduce(combine)
}

/// The sum of values in their order, over blocks ([`reduce_blocks`]); 0 for
/// none.
pub fn sum(values: &[f64]) -> f64 {
    reduce_blocks(
        values.len(),
        |range| values[range].iter().fold(0.0, |sum, value| sum + value),
        |a, b| a + b,
    )
    .unwrap_or(0.0)
}

/// The seed of what a stage draws at random (EN-41), from four numbers alone:
/// the seed of the run; the index of the chunk, before an automatic split; the
/// number of the piece when a split cut the chunk (EN-12), 0 when none did; and
/// the batch, 0 for a chunk that is not cut into batches. The place of a chunk
/// in the order of the run is not among them, since it moves when an earlier
/// chunk is cut. The function is a part of the result of a run, and does not
/// change.
pub fn seed(run: u64, index: u64, piece: u64, batch: u64) -> u64 {
    // SplitMix64 (Steele, Lea and Flood 2014), a permutation of the 64-bit
    // numbers, over each number in turn: seeds that differ in one number
    // alone are never the same.
    let mix = |state: u64, number: u64| {
        let mut z = (state ^ number).wrapping_add(0x9e37_79b9_7f4a_7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    mix(mix(mix(mix(0, run), index), piece), batch)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool(threads: usize) -> Pool {
        Pool::separate(NonZeroUsize::new(threads).unwrap()).unwrap()
    }

    #[test]
    fn threads_that_cannot_be_counted_are_one_or_those_asked_for() {
        let asked = |ncores| Options {
            ncores,
            ..Options::default()
        };
        let [four, sixteen] = [4, 16].map(NonZeroUsize::new);
        let unknown = || Err(io::Error::other("no"));
        let cases = [
            (sixteen, Ok(four.unwrap()), four, false),
            (four, Ok(sixteen.unwrap()), four, false),
            (None, Ok(four.unwrap()), four, false),
            (sixteen, unknown(), sixteen, false),
            (None, unknown(), Some(NonZeroUsize::MIN), true),
        ];
        for (ncores, available, expected, warned) in cases {
            let (threads, warning) = threads(&asked(ncores), available);
            assert_eq!(Some(threads), expected);
            assert_eq!(warning, warned.then_some(Warning::ThreadsUnknown));
        }
    }

    #[test]
    fn sums_have_the_same_bits_on_any_number_of_threads() {
        // Values of very different sizes, whose sum depends on the order.
        let values: Vec<f64> = (0..5 * BLOCK + 17)
            .map(|i| f64::from_bits(seed(7, 0, 0, i as u64) >> 2 | 1 << 61).rem_euclid(1e12) - 3e11)
            .collect();
        let mut expected = 0.0;
        for (index, block) in values.chunks(BLOCK).enumerate() {
            let block = block.iter().fold(0.0, |a, b| a + b);
            expected = if index == 0 { block } else { expected + block };
        }
        assert_ne!(expected, values.iter().rev().sum::<f64>());
        for threads in [1, 2, 8] {
            let sum = pool(threads).compute(|| sum(&values)).unwrap();
            assert_eq!(sum.to_bits(), expected.to_bits(), "{threads} threads");
        }
        assert_eq!(sum(&[]), 0.0);
        assert_eq!(reduce_blocks(0, |r| r.len(), |a, b| a + b), None);
        let ranges = |n| reduce_blocks(n, |r| vec![r], |a, b| [a, b].concat()).unwrap();
        assert_eq!(ranges(BLOCK), vec![0..BLOCK; 1]);
        assert_eq!(ranges(BLOCK + 1), [0..BLOCK, BLOCK..BLOCK + 1]);
    }

    #[test]
    fn the_error_is_that_of_the_lowest_number() {
        for threads in [1, 8] {
            for _ in 0..50 {
                let result = pool(threads).compute(|| {
                    try_map(500, |i| match i {
                        300 => panic!("a panic later"),
                        i if i % 100 == 37 => Err(Error::Stage(i.to_string().into())),
                        i => Ok(i),
                    })
                });
                assert_eq!(result.unwrap().unwrap_err().to_string(), "37");
            }
            let all = pool(threads).compute(|| try_map(500, Ok)).unwrap();
            assert_eq!(all.unwrap(), (0..500).collect::<Vec<_>>());
        }
    }

    #[test]
    fn seeds_differ_and_never_change() {
        assert_eq!(seed(0, 0, 0, 0), SEEDS[0]);
        assert_eq!(seed(1, 2, 3, 4), SEEDS[1]);
        let mut seen: Vec<u64> = (0..30 * 30 * 30)
            .map(|i| seed(42, i / 900, i / 30 % 30, i % 30))
            .collect();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), 30 * 30 * 30);
    }

    // Computed apart, in Python.
    const SEEDS: [u64; 2] = [0x2130_748a_aac8_0268, 0xd55c_cd4a_eb3c_cafb];
}
