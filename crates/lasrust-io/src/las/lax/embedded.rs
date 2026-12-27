//! The index that is a record of a LAZ file itself (IO-71): where it is, and a
//! copy of a file with one.
//!
//! Ported from the opening of a file in `lasreader_las.cpp` and from
//! `LASindex::append` in `lasindex.cpp`, both as lasR vendors them at the
//! reference commit `c16f7aa9` (see the module above). The LASzip record of a file
//! names the number and the place of "special" extended records, which the header
//! does not count; the one of `LAStools` with the number 30 holds the bytes of a
//! `.lax` file.

use std::io::Write;
use std::ops::Range;

use super::super::laz::{LASZIP_RECORD, LASZIP_USER};
use crate::error::Error;
use crate::las::LasFile;
use crate::location::Location;

/// The bytes of the header of a variable-length record, and of an extended one.
const RECORD: u64 = 54;
const EXTENDED: u64 = 60;

/// Where the LASzip record names the special records: the number and the place,
/// 8 bytes each.
const NAMED: usize = 16;

const USER: &[u8; 16] = b"LAStools\0\0\0\0\0\0\0\0";
const NUMBER: u16 = 30;
const DESCRIPTION: &[u8; 32] = b"LAX spatial indexing (LASindex)\0";

/// The most special records that are looked at. No program writes another than the
/// index.
const MOST: u64 = 16;

/// The bytes that are copied at once.
const BLOCK: u64 = 8 << 20;

/// The special records of a file.
struct Special {
    count: u64,
    /// The first one that holds an index: the whole record.
    index: Option<Range<u64>>,
}

/// Where an index goes into a file ([`LasFile::lax_place`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaxPlace {
    /// The bytes of the file that stay: all, but for an index at its end.
    keeps: u64,
    /// Where the LASzip record names the special records.
    named: u64,
}

fn number<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..)?.first_chunk().copied()
}

fn named_by(user: &[u8; 16], expected: &str) -> bool {
    let end = user.iter().position(|&b| b == 0).unwrap_or(user.len());
    &user[..end] == expected.as_bytes()
}

impl LasFile {
    /// The number and the place of the special records, when the LASzip record names
    /// some that lie behind the start of the points, as LASlib asks.
    fn special_named(&self) -> Option<(u64, u64)> {
        let mut records = self.records().iter();
        let own = records.find(|r| {
            r.record_id == LASZIP_RECORD && named_by(&r.user_id, LASZIP_USER) && !r.extended
        })?;
        let payload = own.payload.bytes()?;
        let count = i64::from_le_bytes(number(payload, NAMED)?);
        let at = u64::try_from(i64::from_le_bytes(number(payload, NAMED + 8)?)).ok()?;
        let count = u64::try_from(count).ok().filter(|&count| count > 0)?;
        (at >= u64::from(self.header().offset_to_point_data())).then_some((count, at))
    }

    /// Looks at the special records, up to the index.
    fn special(&self) -> Result<Option<Special>, Error> {
        let Some((count, mut at)) = self.special_named().filter(|_| self.is_compressed()) else {
            return Ok(None);
        };
        let mut index = None;
        for _ in 0..count.min(MOST) {
            let Some(end) = at.checked_add(EXTENDED) else {
                break;
            };
            let head = self.source().read(at..end)?;
            let (Some(user), Some(id), Some(length)) =
                (number(&head, 2), number(&head, 18), number(&head, 20))
            else {
                // The file ends before it.
                break;
            };
            let Some(end) = end.checked_add(u64::from_le_bytes(length)) else {
                break;
            };
            if named_by(&user, "LAStools") && u16::from_le_bytes(id) == NUMBER {
                index = Some(at..end);
                break;
            }
            at = end;
        }
        Ok(Some(Special { count, index }))
    }

    /// Where the bytes of the index inside this file are, when it holds one; `None` for
    /// a remote file, which is not asked (IO-48).
    ///
    /// # Errors
    ///
    /// Those of the source.
    pub fn embedded_lax(&self) -> Result<Option<Range<u64>>, Error> {
        if !matches!(self.location(), Location::Local(_)) {
            return Ok(None);
        }
        let index = self.special()?.and_then(|special| special.index);
        Ok(index.map(|record| record.start + EXTENDED..record.end))
    }

    /// Where an index can go into this LAZ file. An index that is the end of the file is
    /// replaced; one that is not stays as bytes that nothing names.
    ///
    /// # Errors
    ///
    /// [`Error::IndexNotEmbedded`] for a file that cannot hold one: an uncompressed one;
    /// one that ends with the place of its chunk table, which no reader finds once
    /// something follows; one with special records of another kind. Those of the source.
    pub fn lax_place(&self) -> Result<LaxPlace, Error> {
        let refused = |reason: &str| Error::IndexNotEmbedded {
            location: self.location().to_string(),
            reason: reason.into(),
        };
        if !self.is_compressed() {
            return Err(refused("it is not compressed"));
        }
        let length = self.source().length();
        let length = length.ok_or_else(|| refused("its length is not known"))?;
        let points = u64::from(self.header().offset_to_point_data());
        if self.source().read(points..points + 8)? == [0xff; 8] {
            return Err(refused(
                "the place of its chunk table is in its last 8 bytes, which have to stay the last",
            ));
        }
        let mut at = u64::from(self.header().header_size());
        for record in self.records().iter().filter(|r| !r.extended) {
            if record.record_id == LASZIP_RECORD && named_by(&record.user_id, LASZIP_USER) {
                break;
            }
            at += RECORD + record.payload.len();
        }
        let head = self.source().read(at..at + RECORD)?;
        let is_own = number(&head, 2).is_some_and(|user| named_by(&user, LASZIP_USER))
            && number(&head, 18).map(u16::from_le_bytes) == Some(LASZIP_RECORD);
        if !is_own {
            return Err(refused("its LASzip record is not where its records say"));
        }
        let keeps = match self.special()? {
            None => length,
            Some(Special {
                count: 1,
                index: Some(own),
            }) => {
                if own.end == length {
                    own.start
                } else {
                    length
                }
            }
            Some(_) => {
                return Err(refused(
                    "its LASzip record names other records than an index, which would be lost",
                ));
            }
        };
        Ok(LaxPlace {
            keeps,
            named: at + RECORD + NAMED as u64,
        })
    }

    /// Writes this file with `index`, the bytes of a `.lax` file, at `place`, which it
    /// gave. Nothing else of it changes. `check` is asked between two parts whether to
    /// go on.
    ///
    /// # Errors
    ///
    /// Those of the source, of `check` and of `out`.
    pub fn write_with_lax<E: From<Error>>(
        &self,
        place: &LaxPlace,
        index: &[u8],
        out: &mut dyn Write,
        mut check: impl FnMut() -> Result<(), E>,
        written: impl Fn(std::io::Error) -> E,
    ) -> Result<(), E> {
        let mut names = 1u64.to_le_bytes().to_vec();
        names.extend(place.keeps.to_le_bytes());
        let mut at = 0;
        while at < place.keeps {
            check()?;
            let end = place.keeps.min(at + BLOCK);
            let mut bytes = self.source().read(at..end)?;
            if bytes.len() as u64 != end - at {
                return Err(self.invalid(Some(at), "the file ends early".into()).into());
            }
            for (i, &byte) in names.iter().enumerate() {
                let to = place.named + i as u64;
                if (at..end).contains(&to) {
                    bytes[(to - at) as usize] = byte;
                }
            }
            out.write_all(&bytes).map_err(&written)?;
            at = end;
        }
        let mut record = vec![0, 0];
        record.extend(USER);
        record.extend(NUMBER.to_le_bytes());
        record.extend((index.len() as u64).to_le_bytes());
        record.extend(DESCRIPTION);
        record.extend(index);
        out.write_all(&record).map_err(&written)
    }
}
