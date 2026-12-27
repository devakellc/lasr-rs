//! Variable-length and extended variable-length records of a LAS file, as
//! read: the records a point cloud passes through to its outputs (DM-8,
//! IO-23) and those that hold a CRS (DM-35).

/// A variable-length record (VLR) or an extended one (EVLR) of a LAS file,
/// with every field as the file holds it, so that it can be written back
/// unchanged (IO-23).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Record {
    /// The reserved field of the record header.
    pub reserved: u16,
    /// The user ID, NUL-padded.
    pub user_id: [u8; 16],
    /// The record ID.
    pub record_id: u16,
    /// The description, NUL-padded.
    pub description: [u8; 32],
    /// Whether the record is an extended one, after the points.
    pub extended: bool,
    /// The data that follows the record header, or where it is when it was
    /// not read.
    pub payload: Payload,
}

/// The data of a record: read, or left in the source.
///
/// IO-23 reads the payload of an extended record only when a writer needs
/// it: a reader that lists the extended records of a file reads their
/// headers and leaves most payloads where they are, so that a record of
/// gigabytes (waveform data, a COPC hierarchy) costs nothing until it is
/// written. The payloads of the records that hold a CRS are always read
/// ([`Crs::from_las_records`](crate::Crs::from_las_records) needs them).
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Payload {
    /// The bytes, read.
    Bytes(Vec<u8>),
    /// Not read: the payload is the `length` bytes at `offset` of the
    /// source the record was read from.
    Unread {
        /// Byte offset of the payload in its source.
        offset: u64,
        /// Length of the payload in bytes.
        length: u64,
    },
}

impl Payload {
    /// The bytes, when they were read.
    pub fn bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(bytes) => Some(bytes),
            Self::Unread { .. } => None,
        }
    }

    /// The length of the payload in bytes, read or not.
    pub fn len(&self) -> u64 {
        match self {
            // A Vec never holds more than isize::MAX bytes.
            Self::Bytes(bytes) => bytes.len() as u64,
            Self::Unread { length, .. } => *length,
        }
    }

    /// Whether the payload has no byte.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The bytes of a payload are not printed: they can be large, and the
/// fields of a record say what it is.
impl std::fmt::Debug for Payload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bytes(bytes) => write!(f, "Bytes({} bytes)", bytes.len()),
            Self::Unread { offset, length } => {
                write!(f, "Unread {{ offset: {offset}, length: {length} }}")
            }
        }
    }
}

impl Record {
    /// A record with a reserved field of 0, an empty description and a
    /// payload that was read. The user ID is cut to 16 bytes.
    pub fn new(user_id: &str, record_id: u16, extended: bool, payload: Vec<u8>) -> Self {
        let mut id = [0; 16];
        let bytes = user_id.as_bytes();
        let n = bytes.len().min(16);
        id[..n].copy_from_slice(&bytes[..n]);
        Self {
            reserved: 0,
            user_id: id,
            record_id,
            description: [0; 32],
            extended,
            payload: Payload::Bytes(payload),
        }
    }

    /// The user ID up to its first NUL, as LASlib and lasR compare it
    /// (`strcmp`): the bytes after a NUL do not count. All 16 bytes when
    /// there is no NUL.
    pub fn user(&self) -> &[u8] {
        until_nul(&self.user_id)
    }

    /// Whether the record has this user ID, compared as [`user`](Self::user)
    /// gives it, and this record ID.
    pub fn is(&self, user_id: &str, record_id: u16) -> bool {
        self.record_id == record_id && self.user() == user_id.as_bytes()
    }

    /// The description up to its first NUL.
    pub fn description(&self) -> &[u8] {
        until_nul(&self.description)
    }
}

/// The bytes before the first NUL, all of them when there is none: a C
/// string in a fixed field or a payload.
pub(crate) fn until_nul(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    &bytes[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_id_and_description_up_to_their_first_nul() {
        let mut r = Record::new("LASF_Projection", 2112, true, b"WKT\0".to_vec());
        assert!(r.is("LASF_Projection", 2112));
        assert!(!r.is("LASF_Projection", 34735));
        assert!(!r.is("LASF_Projectio", 2112));
        assert!(!r.is("liblas", 2112));
        assert_eq!(r.user(), b"LASF_Projection");
        assert_eq!(r.description(), b"");
        r.description[..3].copy_from_slice(b"abc");
        assert_eq!(r.description(), b"abc");
        r.description[4..7].copy_from_slice(b"xyz");
        assert_eq!(r.description(), b"abc");
        assert!(r.extended);
        // Bytes after the first NUL of a user ID do not count, as with
        // strcmp: LASlib finds this record by "LASF_Spec".
        let mut eb = Record::new("LASF_Spec", 4, false, vec![]);
        eb.user_id[10..13].copy_from_slice(b"XYZ");
        assert_eq!(eb.user(), b"LASF_Spec");
        assert!(eb.is("LASF_Spec", 4));
        // A user ID of 16 characters has no NUL; a longer one is cut.
        let full = Record::new("0123456789abcdefXYZ", 1, false, vec![]);
        assert_eq!(full.user(), b"0123456789abcdef");
        assert_eq!(until_nul(b"\0\0"), b"");
        assert_eq!(until_nul(b"a\0b\0\0"), b"a");
        assert_eq!(until_nul(b"ab"), b"ab");
    }

    #[test]
    fn a_payload_read_or_left_in_its_source() {
        let read = Payload::Bytes(vec![1, 2, 3]);
        assert_eq!(read.bytes(), Some(&[1u8, 2, 3][..]));
        assert_eq!(read.len(), 3);
        assert!(!read.is_empty());
        let unread = Payload::Unread {
            offset: 1 << 40,
            length: 5_000_000_000,
        };
        assert_eq!(unread.bytes(), None);
        assert_eq!(unread.len(), 5_000_000_000);
        assert!(
            Payload::Unread {
                offset: 7,
                length: 0
            }
            .is_empty()
        );
        assert_eq!(format!("{read:?}"), "Bytes(3 bytes)");
        assert_eq!(
            format!("{unread:?}"),
            "Unread { offset: 1099511627776, length: 5000000000 }"
        );
        let record = Record::new("LASF_Spec", 4, false, vec![9; 192]);
        assert_eq!(record.payload.len(), 192);
    }
}
