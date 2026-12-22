//! Files of a dataset read whole, many at once: those of a remote dataset by
//! the I/O scheduler, together; those of a local one, one at a time on the
//! calling thread (IO-5), each opened when its turn comes, so that a query of
//! many tiles does not hold as many files open.

use std::iter::Enumerate;
use std::vec::IntoIter;

use crate::batch::{Batch, BatchRead, ReadKind};
use crate::error::Error;
use crate::location::Location;
use crate::source::ByteSources;

/// Reads whole files; gives each by its index in the order asked, as they
/// arrive.
#[derive(Debug)]
pub(super) enum Reads<'s> {
    Local {
        sources: &'s ByteSources,
        left: Enumerate<IntoIter<Location>>,
        kind: ReadKind,
        most: u64,
    },
    Remote(Batch),
}

impl<'s> Reads<'s> {
    /// Starts to read files that are all local or all remote, as those of
    /// one dataset are. One longer than `most` bytes is an error.
    pub(super) fn new(
        sources: &'s ByteSources,
        locations: Vec<Location>,
        kind: ReadKind,
        most: u64,
    ) -> Result<Self, Error> {
        if !locations.first().is_some_and(Location::is_remote) {
            let left = locations.into_iter().enumerate();
            return Ok(Self::Local {
                sources,
                left,
                kind,
                most,
            });
        }
        let reads = locations
            .iter()
            .map(|location| Ok(BatchRead::whole(sources.open_whole(location, most)?, kind)))
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Self::Remote(Batch::new(reads)))
    }
}

impl Iterator for Reads<'_> {
    type Item = (usize, Result<Vec<u8>, Error>);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Remote(batch) => batch.next(),
            Self::Local {
                sources,
                left,
                kind,
                most,
            } => {
                let (index, location) = left.next()?;
                let read = sources
                    .open_whole(&location, *most)
                    .and_then(|source| match kind {
                        ReadKind::Metadata => source.read_metadata(None),
                        ReadKind::Points => source.read_all(),
                    });
                Some((index, read))
            }
        }
    }
}
