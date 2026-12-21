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
    /// The data that follows the record header.
    pub payload: Vec<u8>,
}

impl Record {
    /// A record with a reserved field of 0 and an empty description. The
    /// user ID is cut to 16 bytes.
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
            payload,
        }
    }

    /// The user ID without its trailing NULs.
    pub fn user(&self) -> &[u8] {
        trim_nuls(&self.user_id)
    }

    /// Whether the record has this user ID and record ID.
    pub fn is(&self, user_id: &str, record_id: u16) -> bool {
        self.record_id == record_id && self.user() == user_id.as_bytes()
    }

    /// The description without its trailing NULs.
    pub fn description(&self) -> &[u8] {
        trim_nuls(&self.description)
    }
}

/// `bytes` without its trailing NULs.
pub(crate) fn trim_nuls(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    &bytes[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_id_and_description_without_their_padding() {
        let mut r = Record::new("LASF_Projection", 2112, true, b"WKT\0".to_vec());
        assert!(r.is("LASF_Projection", 2112));
        assert!(!r.is("LASF_Projection", 34735));
        assert!(!r.is("LASF_Projectio", 2112));
        assert!(!r.is("liblas", 2112));
        assert_eq!(r.user(), b"LASF_Projection");
        assert_eq!(r.description(), b"");
        r.description[..3].copy_from_slice(b"abc");
        assert_eq!(r.description(), b"abc");
        assert!(r.extended);
        // A user ID of 16 characters has no NUL; a longer one is cut.
        let full = Record::new("0123456789abcdefXYZ", 1, false, vec![]);
        assert_eq!(full.user(), b"0123456789abcdef");
        assert_eq!(trim_nuls(b"\0\0"), b"");
        assert_eq!(trim_nuls(b"a\0b\0\0"), b"a\0b");
    }
}
