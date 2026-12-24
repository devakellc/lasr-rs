//! Which chunk fails by a damaged piece (EN-43): one that needs, itself, what cannot
//! be read, whichever chunk decodes it. The rule is here alone.
//!
//! A chunk that decodes a piece for others too (IO-50) decodes more of it than it
//! needs, when an index names what that is (IO-48). An error of the rest is none of
//! its own. It is not handed on either: the claim is given up, the others come to
//! the piece themselves, and each fails or not by the same rule. So neither the
//! order of the claims nor the number of threads decides what fails. Sound files
//! pay nothing for that; a damaged piece is decoded again by each chunk that needs
//! it.

use crate::runner::Error;

/// What was made of a batch that the chunk needs, or that is decoded for others
/// alone: of such a one an error gives `None`, and the claim must not be fulfilled.
pub(super) fn of_batch<T>(is_for_others: bool, made: Result<T, Error>) -> Result<Option<T>, Error> {
    match made {
        Err(Error::Stopped) => Err(Error::Stopped),
        Err(_) if is_for_others => Ok(None),
        made => made.map(Some),
    }
}

/// What was made of a piece that is one batch: all of it, for others too, or, when
/// that fails, what the chunk needs, which does not fulfil the claim.
pub(super) fn of_piece<T>(
    all: impl FnOnce() -> Result<T, Error>,
    own: impl FnOnce() -> Result<T, Error>,
) -> Result<T, Error> {
    all().or_else(|_| own())
}
