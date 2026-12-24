//! The memory of a run (EN-22 to EN-25, EN-28), and what the user is told
//! before it starts.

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

/// The warning of EN-25, one for the run: the chunks whose estimates exceed
/// `memory`, what is left for chunks, run alone. `cut` says whether the `chunk`
/// option would make smaller ones, which the warning then suggests.
pub fn too_large(estimates: &[u64], memory: u64, cut: bool) -> Option<Warning> {
    let above = |&(_, &estimate): &(usize, &u64)| estimate > memory;
    let mut large = estimates.iter().enumerate().filter(above);
    let (first, _) = large.next()?;
    Some(Warning::ChunksTooLarge {
        count: 1 + large.count(),
        first,
        largest: *estimates.iter().max()?,
        memory,
        cut,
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
    /// Chunks are estimated above the memory that there is for them, and run
    /// alone (EN-25).
    ChunksTooLarge {
        /// How many.
        count: usize,
        /// The place of the first in the order of the run.
        first: usize,
        /// The largest estimate.
        largest: u64,
        /// The memory for chunks.
        memory: u64,
        /// Whether the option `chunk` makes smaller ones.
        cut: bool,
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
            Self::ChunksTooLarge {
                count,
                first,
                largest,
                memory,
                cut,
            } => {
                let (chunks, each) = if *count == 1 {
                    (format!("chunk {first} needs"), "it")
                } else {
                    let first = format!("{count} chunks, the first of them chunk {first}, need");
                    (first + " up to", "each")
                };
                write!(
                    f,
                    "{chunks} {} of memory, and there are {} for chunks: {each} runs alone and may \
                     exceed the budget",
                    Bytes(*largest),
                    Bytes(*memory)
                )?;
                if *cut {
                    f.write_str("; the `chunk` option makes smaller chunks")?;
                }
                Ok(())
            }
        }
    }
}

/// A number of bytes in the unit that suits it.
struct Bytes(u64);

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
pub(super) struct Peak {
    before: Option<ProcessMemory>,
    seen: Option<u64>,
}

impl Peak {
    pub(super) fn start() -> Self {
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

    pub(super) fn end(mut self) -> Option<u64> {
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
        assert_eq!(too_large(&[], 0, true), None);
        assert_eq!(too_large(&[5, 10], 10, true), None);
        let one = too_large(&[5 << 20, 11 << 20], 10 << 20, false).unwrap();
        assert_eq!(
            one.to_string(),
            "chunk 1 needs 11.0 MiB of memory, and there are 10.0 MiB for chunks: it runs alone \
             and may exceed the budget"
        );
        let two = too_large(&[5, 11, 3 << 30, 1], 10, true).unwrap();
        assert_eq!(
            two.to_string(),
            "2 chunks, the first of them chunk 1, need up to 3.0 GiB of memory, and there are 10 \
             bytes for chunks: each runs alone and may exceed the budget; the `chunk` option makes \
             smaller chunks"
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
