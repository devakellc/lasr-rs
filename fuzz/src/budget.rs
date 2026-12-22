//! The bound on the memory a piece of work may hold for an input of a given
//! size: "an allocation out of proportion to the input" (QR-8), made a
//! check that fails.
//!
//! A module of bodies wraps each call of the product in a [`Budget`]. What
//! counts the allocations is a [`Meter`], which its caller gives: the fuzz
//! targets, and the tests of this package on stable, give the counting
//! allocator of `meter.rs`; the tests of the crate that is fuzzed give
//! [`unmetered`], so that no allocator is put under the tests of a crate of
//! the product. Like the modules of bodies, this file is compiled
//! into those tests and uses nothing of this package.

/// Runs a piece of work and returns the most bytes that were allocated at
/// once during it, beyond those allocated when it started; `None` when
/// nothing counts them.
pub type Meter = fn(&mut dyn FnMut()) -> Option<usize>;

/// The meter that counts nothing.
pub fn unmetered(work: &mut dyn FnMut()) -> Option<usize> {
    work();
    None
}

/// The most bytes a piece of work may hold at once, for an input of some
/// size.
#[derive(Clone, Copy, Debug)]
pub struct Budget {
    /// Bytes per byte of input.
    pub per_byte: usize,
    /// Bytes whatever the input: what a file of a few hundred bytes costs.
    pub fixed: usize,
}

impl Budget {
    /// The bytes allowed for an input of `len` bytes.
    pub fn bytes(self, len: usize) -> usize {
        self.per_byte * len + self.fixed
    }

    /// Fails when `held` bytes, held by `what`, are more than this budget
    /// allows for an input of `len` bytes.
    pub fn check(self, what: &str, held: usize, len: usize) {
        let allowed = self.bytes(len);
        assert!(
            held <= allowed,
            "allocation out of proportion to the input: {what} held {held} bytes at once for an \
             input of {len} bytes, and {allowed} are allowed"
        );
    }

    /// Does `work`, named `what`, on an input of `len` bytes, and fails when
    /// `meter` counts more than this budget allows.
    pub fn run<T>(self, meter: Meter, what: &str, len: usize, work: impl FnOnce() -> T) -> T {
        let mut work = Some(work);
        let mut out = None;
        let peak = meter(&mut || out = work.take().map(|work| work()));
        if let Some(peak) = peak {
            self.check(what, peak, len);
        }
        out.expect("a meter runs the work it is given")
    }
}
