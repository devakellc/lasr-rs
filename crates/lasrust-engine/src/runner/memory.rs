//! The memory of a run (EN-22 to EN-25, EN-28), and what the user is told
//! of it.

use std::fmt;
use std::num::NonZeroUsize;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use crate::platform::{self, ProcessMemory};

/// The budget when the system does not say what memory there is.
pub const UNKNOWN_BUDGET: u64 = 1 << 30;

/// The budget of a run when the user gives none, from what
/// [`available_memory`](platform::available_memory) says: 60 % of it (EN-22),
/// or [`UNKNOWN_BUDGET`], with a warning.
///
/// Of runs at once in one process each gets so much of what no other was given (D432):
/// 60 %, then 24 %, then 10 %. `given` is what the others have. What they use of it is
/// missing from `available` too, but nobody knows which part of the memory of the process
/// is theirs: so all of it is taken off, which is only too careful. `least` is always
/// there.
pub fn default_budget(available: Option<u64>, given: u64, least: u64) -> (u64, Option<Warning>) {
    // At most 60 % of a u64.
    let share = |bytes: u64| (u128::from(bytes) * 3 / 5) as u64;
    let (whole, warning) = match available {
        Some(available) => (share(available), None),
        None => (UNKNOWN_BUDGET, Some(Warning::MemoryUnknown)),
    };
    if given == 0 {
        return (whole, warning);
    }
    (whole.saturating_sub(share(given)).max(least), warning)
}

/// What the runs under way in this process were given. A sum of budgets, each of which can
/// be the largest that there is.
static GIVEN: Mutex<u128> = Mutex::new(0);

/// The budget of a run under way, given back when it is dropped.
#[derive(Debug)]
pub struct Given(u64);

impl Given {
    /// Takes the budget that `choose` finds, from what the others have now, with what
    /// else it makes. No other run chooses meanwhile.
    pub fn take<T>(choose: impl FnOnce(u64) -> (u64, T)) -> (Self, T) {
        let mut given = GIVEN.lock().unwrap_or_else(PoisonError::into_inner);
        let (budget, made) = choose(u64::try_from(*given).unwrap_or(u64::MAX));
        *given += u128::from(budget);
        (Self(budget), made)
    }
}

impl Drop for Given {
    fn drop(&mut self) {
        let mut given = GIVEN.lock().unwrap_or_else(PoisonError::into_inner);
        *given -= u128::from(self.0);
    }
}

/// What a budget leaves for the chunks after the reservations, those of the
/// caches and of every open sink (EN-23).
pub fn chunk_memory(budget: u64, reserved: &[u64]) -> u64 {
    reserved
        .iter()
        .fold(budget, |left, &bytes| left.saturating_sub(bytes))
}

/// The totals of EN-25, of the chunks whose estimates exceed `memory`, what is
/// left for chunks: their places, in order, and estimates. `None` when there is
/// one at most, which was told before it started.
pub(super) fn too_large(large: &[(usize, u64)], memory: u64) -> Option<Warning> {
    let [(first, _), _, ..] = *large else {
        return None;
    };
    Some(Warning::ChunksTooLarge {
        count: large.len(),
        first,
        largest: large.iter().map(|&(_, estimate)| estimate).max()?,
        memory,
    })
}

/// What makes smaller chunks of a run, as the advice after a warning.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SmallerChunks {
    /// No option.
    #[default]
    None,
    /// The option `chunk`.
    ByChunk,
    /// The same, which files that are run alone exclude (`independent_files`).
    ByChunkNotAlone,
}

impl SmallerChunks {
    /// That of a run of files alone or not, and of queries, whose chunks are as they were
    /// asked for.
    pub fn of(independent_files: bool, has_queries: bool) -> Self {
        match (has_queries, independent_files) {
            (true, _) => Self::None,
            (false, true) => Self::ByChunkNotAlone,
            (false, false) => Self::ByChunk,
        }
    }
}

impl fmt::Display for SmallerChunks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::None => "",
            Self::ByChunk => "; the `chunk` option makes smaller chunks",
            Self::ByChunkNotAlone => {
                "; without `independent_files`, the `chunk` option makes smaller chunks"
            }
        })
    }
}

/// What the user is told of how a run is set up and goes.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Warning {
    /// Every thread there is was asked for, and their number cannot be told
    /// (EN-6).
    ThreadsUnknown,
    /// The process has made its pool before.
    PoolKept {
        /// The threads asked for.
        asked: NonZeroUsize,
        /// Those there are.
        held: NonZeroUsize,
    },
    /// The system refused a thread for a chunk while others ran: fewer chunks
    /// ran at once than might have.
    ThreadsRefused {
        /// How many ran when it refused the first.
        running: usize,
    },
    /// The memory of the system cannot be told.
    MemoryUnknown,
    /// The first chunk that is estimated above the memory that there is for
    /// chunks is about to start, alone (EN-25).
    ChunkTooLarge {
        /// Its place in the order of the run.
        chunk: usize,
        /// Its estimate.
        estimate: u64,
        /// The memory for chunks.
        memory: u64,
        /// What makes smaller ones.
        smaller: SmallerChunks,
    },
    /// Several chunks were (EN-25), told at the end of the run.
    ChunksTooLarge {
        /// How many.
        count: usize,
        /// The place of the first in the order of the run.
        first: usize,
        /// The largest estimate.
        largest: u64,
        /// The memory for chunks.
        memory: u64,
    },
    /// The process held more than the budget at some time of the run (EN-28), told at
    /// the end, whatever the estimates said.
    BeyondBudget {
        /// The most that it held.
        peak: u64,
        /// The budget.
        budget: u64,
        /// Those of the run: with fewer it holds less.
        threads: NonZeroUsize,
    },
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ThreadsUnknown => f.write_str(
                "the number of threads that can run at once cannot be told: the run has one; \
                 give the number with `ncores` or `--threads`",
            ),
            Self::PoolKept { asked, held } => write!(
                f,
                "the process has a pool of {held} threads already: it is used, and not {asked}"
            ),
            Self::ThreadsRefused { running } => write!(
                f,
                "the system gave no thread for another chunk while {running} ran: the run is slower \
                 than it might be"
            ),
            Self::MemoryUnknown => write!(
                f,
                "the available memory cannot be told: the budget is {}; give another with \
                 `--memory`",
                Bytes(UNKNOWN_BUDGET)
            ),
            Self::ChunkTooLarge {
                chunk,
                estimate,
                memory,
                smaller,
            } => {
                write!(
                    f,
                    "chunk {chunk} needs {} of memory, and there are {} for chunks: it runs alone \
                     and may exceed the budget",
                    Bytes(*estimate),
                    Bytes(*memory)
                )?;
                smaller.fmt(f)
            }
            Self::ChunksTooLarge {
                count,
                first,
                largest,
                memory,
            } => write!(
                f,
                "{count} chunks, the first of them chunk {first}, needed up to {} of memory, and \
                 there were {} for chunks: each ran alone and may have exceeded the budget",
                Bytes(*largest),
                Bytes(*memory)
            ),
            Self::BeyondBudget {
                peak,
                budget,
                threads,
            } => write!(
                f,
                "the process held up to {} of memory, more than the budget of {}: {}",
                Bytes(*peak),
                Bytes(*budget),
                match threads.get() {
                    1 => "give a larger one (`--memory`)",
                    _ => "a run with fewer threads (`--threads`) holds less",
                }
            ),
        }
    }
}

/// A number of bytes in the unit that suits it.
pub(crate) struct Bytes(pub(crate) u64);

impl fmt::Display for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (unit, name) in [(1u64 << 30, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB")] {
            if self.0 >= unit {
                return write!(f, "{:.1} {name}", self.0 as f64 / unit as f64);
            }
        }
        write!(f, "{} bytes", self.0)
    }
}

/// How often the memory of the process is looked at.
pub(super) const LOOK: Duration = Duration::from_millis(50);

/// The highest resident memory of the process during a run (EN-28).
pub(crate) struct Peak {
    before: Option<ProcessMemory>,
    seen: Option<u64>,
}

impl Peak {
    pub(crate) fn start() -> Self {
        Self::from(platform::process_memory())
    }

    fn from(before: Option<ProcessMemory>) -> Self {
        Self {
            before,
            seen: before.map(|memory| memory.resident),
        }
    }

    pub(super) fn look(&mut self) {
        self.see(platform::process_memory());
    }

    /// What the system notes at each moment is the peak when it rose since the
    /// start of the run. Otherwise the process held more before the run, and
    /// the highest of what was seen now and then is the best there is.
    fn see(&mut self, now: Option<ProcessMemory>) {
        let Some(now) = now else { return };
        let rose = self.before.is_none_or(|before| now.peak > before.peak);
        let peak = if rose { now.peak } else { now.resident };
        self.seen = self.seen.max(Some(peak));
    }

    /// Does the work on this thread, and looks meanwhile from another when the system does
    /// not tell the peak: the process held more before the run. What the process holds is
    /// asked every 50 ms, as while chunks run.
    pub(crate) fn during<T>(&mut self, work: impl FnOnce() -> T) -> T {
        let now = platform::process_memory();
        self.see(now);
        let is_told = |now: ProcessMemory| self.before.is_none_or(|before| now.peak > before.peak);
        if now.is_none_or(is_told) {
            return work();
        }
        let (ended, end) = mpsc::channel::<()>();
        thread::scope(|scope| {
            let looks = move || {
                while let Err(RecvTimeoutError::Timeout) = end.recv_timeout(LOOK) {
                    self.look();
                }
            };
            // Without a thread it is looked at once more, at the end.
            let watcher = thread::Builder::new().spawn_scoped(scope, looks);
            let done = work();
            // Dropped too when the work panics.
            drop(ended);
            // The scope waits for the closure alone, and the thread is to be gone (BN-5).
            if let Ok(watcher) = watcher {
                let _ = watcher.join();
            }
            done
        })
    }

    pub(crate) fn end(&mut self) -> Option<u64> {
        self.look();
        self.seen
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_is_60_percent_less_what_is_reserved() {
        let alone = |available| default_budget(available, 0, 1);
        assert_eq!(alone(Some(10 << 30)), (6 << 30, None));
        assert_eq!(alone(Some(0)), (0, None));
        assert_eq!(alone(Some(u64::MAX)).0, u64::MAX / 5 * 3);
        let unknown = (UNKNOWN_BUDGET, Some(Warning::MemoryUnknown));
        assert_eq!(alone(None), unknown);
        // Beside other runs: 60, 24 and 9.6 % when nobody uses any yet.
        let beside = |given| default_budget(Some(1000 << 20), given, 1 << 20).0;
        assert_eq!(
            (beside(600 << 20), beside(840 << 20)),
            (240 << 20, 96 << 20)
        );
        for given in [1000 << 20, u64::MAX] {
            assert_eq!(beside(given), 1 << 20);
        }
        let (left, warning) = default_budget(None, 1 << 30, 1);
        assert!(left > 400 << 20 && left < 420 << 20 && warning.is_some());
        assert_eq!(chunk_memory(100, &[]), 100);
        assert_eq!(chunk_memory(100, &[30, 20]), 50);
        assert_eq!(chunk_memory(100, &[30, u64::MAX, 20]), 0);
    }

    #[test]
    fn chunks_above_the_budget_are_told_once() {
        assert_eq!(too_large(&[], 0), None);
        assert_eq!(too_large(&[(1, 11)], 10), None);
        let one = |smaller| Warning::ChunkTooLarge {
            chunk: 1,
            estimate: 11 << 20,
            memory: 10 << 20,
            smaller,
        };
        let text = "chunk 1 needs 11.0 MiB of memory, and there are 10.0 MiB for chunks: it runs \
                    alone and may exceed the budget";
        for (smaller, advice) in [
            (SmallerChunks::None, ""),
            (
                SmallerChunks::ByChunk,
                "; the `chunk` option makes smaller chunks",
            ),
            (
                SmallerChunks::ByChunkNotAlone,
                "; without `independent_files`, the `chunk` option makes smaller chunks",
            ),
        ] {
            assert_eq!(one(smaller).to_string(), format!("{text}{advice}"));
        }
        assert_eq!(
            too_large(&[(1, 11), (2, 3 << 30)], 10).unwrap().to_string(),
            "2 chunks, the first of them chunk 1, needed up to 3.0 GiB of memory, and there were \
             10 bytes for chunks: each ran alone and may have exceeded the budget"
        );
    }

    #[test]
    fn a_peak_above_the_budget_is_told() {
        for (threads, advice) in [
            (2, "a run with fewer threads (`--threads`) holds less"),
            // There are no fewer.
            (1, "give a larger one (`--memory`)"),
        ] {
            let warning = Warning::BeyondBudget {
                peak: 843 << 20,
                budget: 600 << 20,
                threads: NonZeroUsize::new(threads).unwrap(),
            };
            let text = "the process held up to 843.0 MiB of memory, more than the budget of \
                        600.0 MiB: ";
            assert_eq!(warning.to_string(), format!("{text}{advice}"));
        }
    }

    #[test]
    fn the_peak_is_that_of_the_run() {
        let memory = |resident, peak| Some(ProcessMemory { resident, peak });
        // It rose during the run, between two looks.
        let mut peak = Peak::from(memory(10, 20));
        peak.see(memory(15, 20));
        peak.see(memory(12, 50));
        assert_eq!(peak.seen, Some(50));
        // The process held more before the run.
        let mut peak = Peak::from(memory(10, 100));
        for resident in [30, 40, 20] {
            peak.see(memory(resident, 100));
        }
        assert_eq!(peak.seen, Some(40));
        let mut peak = Peak::from(None);
        peak.see(None);
        assert_eq!(peak.seen, None);
    }
}
