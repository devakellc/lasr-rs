//! A byte source over bytes held in memory: an EPT tile or a COPC node
//! fetched whole (IO-40), and the inputs of fuzz targets and tests, read
//! through the same readers as files and remote objects (IO-1).

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use crate::error::Error;
use crate::location::Location;
use crate::source::{ByteSource, check_length};
use crate::units::UnitBytes;

/// Bytes in memory, read as a byte source. The location says where they
/// came from, for messages: the URL of a tile fetched whole, or any name a
/// test gives. Clones share the bytes; those of a remote unit count as held
/// until the last of them is dropped (IO-14).
#[derive(Clone)]
pub struct MemorySource {
    location: Location,
    bytes: Arc<UnitBytes>,
}

impl MemorySource {
    /// A source over `bytes`, which came from `location`. A `Vec` is kept as
    /// it is, not copied.
    pub fn new(location: Location, bytes: impl Into<Vec<u8>>) -> Self {
        Self::of_unit(location, UnitBytes::from(bytes.into()))
    }

    /// A source over the bytes of a read unit, which came from `location`.
    pub fn of_unit(location: Location, bytes: UnitBytes) -> Self {
        Self {
            location,
            bytes: Arc::new(bytes),
        }
    }
}

impl ByteSource for MemorySource {
    fn location(&self) -> &Location {
        &self.location
    }

    fn length(&self) -> Option<u64> {
        // A slice never holds more than isize::MAX bytes.
        Some(self.bytes.len() as u64)
    }

    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        let length = self.bytes.len() as u64;
        let start = range.start.min(length);
        let end = range.end.clamp(start, length);
        // Both are at most the length of the slice, so they fit in usize.
        Ok(self.bytes[start as usize..end as usize].to_vec())
    }

    fn read_all(&self, most: u64) -> Result<Vec<u8>, Error> {
        let name = self.location.to_string();
        check_length(name.as_ref(), self.bytes.len() as u64, most)?;
        Ok(self.bytes.to_vec())
    }
}

impl fmt::Debug for MemorySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemorySource")
            .field("location", &self.location)
            .field("length", &self.bytes.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn reads_are_clamped_to_the_bytes() {
        let bytes: Vec<u8> = (0..100).collect();
        let source = MemorySource::new(Location::Local(PathBuf::from("tile.laz")), bytes.clone());
        assert_eq!(source.length(), Some(100));
        assert_eq!(source.location().to_string(), "tile.laz");
        assert_eq!(source.read(10..20).unwrap(), &bytes[10..20]);
        assert_eq!(source.read(90..u64::MAX).unwrap(), &bytes[90..]);
        assert!(source.read(100..200).unwrap().is_empty());
        assert!(source.read(u64::MAX - 1..u64::MAX).unwrap().is_empty());
        #[allow(clippy::reversed_empty_ranges)]
        let reversed = 50..10;
        assert!(source.read(reversed).unwrap().is_empty());
        assert_eq!(source.read_all(100).unwrap(), bytes);
        assert!(source.read_all(99).is_err());
        let empty = MemorySource::new(Location::Local(PathBuf::from("empty")), Vec::new());
        assert_eq!(empty.length(), Some(0));
        assert!(empty.read(0..1).unwrap().is_empty());
    }
}
