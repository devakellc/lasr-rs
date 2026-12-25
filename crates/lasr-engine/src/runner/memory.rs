//! The memory of a run (EN-22 to EN-25, EN-28), and what the user is told
//! of it.

use std::fmt;
use std::num::NonZeroUsize;

use crate::platform::{self, ProcessMemory};

/// The budget when the system does not say what memory there is.
pub const UNKNOWN_BUDGET: u64 = 1 << 30;

/// The budget of a run when the user gives none, from what
/// [`available_memory`](platform::available_memory) says: 60 % of it (EN-22),
/// or [`UNKNOWN_BUDGET`], with a warning.
pub fn default_budget(available: Option<u64>) -> (u64, Option<Warning>) {
    match available {
        // At most 60 % of a u64.
        Some(available) => ((u128::from(available) * 3 / 5) as u64, None),
        None => (UNKNOWN_BUDGET, Some(Warning::MemoryUnknown)),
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
        /// Whether the option `chunk` makes smaller ones.
        cut: bool,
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
                cut,
            } => {
                write!(
                    f,
                    "chunk {chunk} needs {} of memory, and there are {} for chunks: it runs alone \
                     and may exceed the budget",
                    Bytes(*estimate),
                    Bytes(*memory)
                )?;
                if *cut {
                    f.write_str("; the `chunk` option makes smaller chunks")?;
                }
                Ok(())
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
            Self::BeyondBudget { peak, budget } => write!(
                f,
                "the process held up to {} of memory, more than the budget of {}: a run with \
                 fewer threads (`--threads`) holds less",
                Bytes(*peak),
                Bytes(*budget)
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
        assert_eq!(default_budget(Some(10 << 30)), (6 << 30, None));
        assert_eq!(default_budget(Some(0)), (0, None));
        assert_eq!(default_budget(Some(u64::MAX)).0, u64::MAX / 5 * 3);
        let unknown = (UNKNOWN_BUDGET, Some(Warning::MemoryUnknown));
        assert_eq!(default_budget(None), unknown);
        assert_eq!(chunk_memory(100, &[]), 100);
        assert_eq!(chunk_memory(100, &[30, 20]), 50);
        assert_eq!(chunk_memory(100, &[30, u64::MAX, 20]), 0);
    }

    #[test]
    fn chunks_above_the_budget_are_told_once() {
        assert_eq!(too_large(&[], 0), None);
        assert_eq!(too_large(&[(1, 11)], 10), None);
        let one = |cut| Warning::ChunkTooLarge {
            chunk: 1,
            estimate: 11 << 20,
            memory: 10 << 20,
            cut,
        };
        let text = "chunk 1 needs 11.0 MiB of memory, and there are 10.0 MiB for chunks: it runs \
                    alone and may exceed the budget";
        assert_eq!(one(false).to_string(), text);
        let advice = "; the `chunk` option makes smaller chunks";
        assert_eq!(one(true).to_string(), format!("{text}{advice}"));
        assert_eq!(
            too_large(&[(1, 11), (2, 3 << 30)], 10).unwrap().to_string(),
            "2 chunks, the first of them chunk 1, needed up to 3.0 GiB of memory, and there were \
             10 bytes for chunks: each ran alone and may have exceeded the budget"
        );
    }

    #[test]
    fn a_peak_above_the_budget_is_told() {
        let warning = Warning::BeyondBudget {
            peak: 843 << 20,
            budget: 600 << 20,
        };
        assert_eq!(
            warning.to_string(),
            "the process held up to 843.0 MiB of memory, more than the budget of 600.0 MiB: a run \
             with fewer threads (`--threads`) holds less"
        );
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
