//! The allocator of this package, which counts: the [`Meter`] that the fuzz
//! targets give their bodies. Every allocation of Rust code goes through it
//! to the system's, which under the nightly job is that of the address
//! sanitizer, so that `-malloc_limit_mb` and `-rss_limit_mb` still see them.
//!
//! It is the crate `peak_alloc`, since an allocator is `unsafe` code, which
//! no module here may hold (QR-15). It adds up the sizes asked for, and counts
//! a block that is resized as if it always moved, the old one and the new
//! held together, so that the count does not depend on the system.
//!
//! [`Meter`]: crate::budget::Meter

use peak_alloc::PeakAlloc;

#[global_allocator]
static ALLOCATOR: PeakAlloc = PeakAlloc;

/// Runs `work` and returns the most bytes that were allocated at once during
/// it, beyond those allocated when it started, by every thread: one piece of
/// work is metered at a time.
pub fn peak(work: &mut dyn FnMut()) -> Option<usize> {
    let before = ALLOCATOR.current_usage();
    ALLOCATOR.reset_peak_usage();
    work();
    Some(ALLOCATOR.peak_usage().saturating_sub(before))
}
