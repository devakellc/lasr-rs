//! The GeoTIFF key directory of a LAS file (record 34735 of
//! `LASF_Projection`), read for the codes of DM-36.

use crate::Error;

/// `GTModelTypeGeoKey`: 1 projected, 2 geographic, 3 geocentric.
pub const MODEL_TYPE: u16 = 1024;
/// `GeographicTypeGeoKey`: the EPSG code of a geographic CRS.
pub const GEOGRAPHIC_TYPE: u16 = 2048;
/// `ProjectedCSTypeGeoKey`: the EPSG code of a projected CRS.
pub const PROJECTED_CS_TYPE: u16 = 3072;
/// `ProjLinearUnitsGeoKey`: the EPSG code of the linear unit of a projected
/// CRS.
pub const PROJ_LINEAR_UNITS: u16 = 3076;
/// `VerticalCSTypeGeoKey`: the EPSG code of a vertical CRS.
pub const VERTICAL_CS_TYPE: u16 = 4096;
/// The value of a key that holds a user-defined CRS, datum or unit.
pub const USER_DEFINED: u16 = 32767;

/// One entry of a key directory: `KeyID`, `TIFFTagLocation`, `Count`,
/// `Value_Offset`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GeoKey {
    /// The key.
    pub id: u16,
    /// 0 when the value is in [`value`](Self::value); else the record that
    /// holds it (34736 for doubles, 34737 for ASCII).
    pub location: u16,
    /// The number of values.
    pub count: u16,
    /// The value, or its index in the record named by `location`.
    pub value: u16,
}

/// A GeoTIFF key directory: its header and the keys it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeoKeyDirectory {
    declared: u16,
    keys: Vec<GeoKey>,
}

impl GeoKeyDirectory {
    /// Reads the payload of record 34735: four `u16` of header
    /// (`KeyDirectoryVersion`, `KeyRevision`, `MinorRevision`,
    /// `NumberOfKeys`), then four `u16` per key, little-endian. A directory
    /// that declares more keys than it holds gives the keys it holds
    /// (IO-24); compare [`declared`](Self::declared) with the length of
    /// [`keys`](Self::keys) to warn. Shorter than its header, it is an error.
    pub fn parse(payload: &[u8]) -> Result<Self, Error> {
        let word = |i: usize| u16::from_le_bytes([payload[2 * i], payload[2 * i + 1]]);
        if payload.len() < 8 {
            return Err(Error::GeoKeys {
                reason: "shorter than its header of 8 bytes",
            });
        }
        let declared = word(3);
        let held = (payload.len() - 8) / 8;
        let keys = (0..usize::from(declared).min(held))
            .map(|k| {
                let i = 4 + 4 * k;
                GeoKey {
                    id: word(i),
                    location: word(i + 1),
                    count: word(i + 2),
                    value: word(i + 3),
                }
            })
            .collect();
        Ok(Self { declared, keys })
    }

    /// The number of keys the header declares.
    pub const fn declared(&self) -> u16 {
        self.declared
    }

    /// The keys the payload holds, at most [`declared`](Self::declared).
    pub fn keys(&self) -> &[GeoKey] {
        &self.keys
    }

    /// The value of a key held in the directory itself (location 0), from
    /// its first entry.
    pub fn short(&self, id: u16) -> Option<u16> {
        self.keys
            .iter()
            .find(|k| k.id == id)
            .filter(|k| k.location == 0)
            .map(|k| k.value)
    }

    /// The EPSG code a key holds: its short value when it is from 1 to
    /// 32766. 0 (undefined), 32767 (user-defined) and the private values
    /// above are no code (ST-3, V41).
    pub fn code(&self, id: u16) -> Option<u32> {
        self.short(id)
            .filter(|&v| (1..USER_DEFINED).contains(&v))
            .map(u32::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(declared: u16, keys: &[[u16; 4]]) -> Vec<u8> {
        let mut words = vec![1, 1, 0, declared];
        words.extend(keys.iter().flatten());
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    #[test]
    fn keys_and_codes() {
        let d = GeoKeyDirectory::parse(&payload(
            5,
            &[
                [MODEL_TYPE, 0, 1, 1],
                [GEOGRAPHIC_TYPE, 0, 1, USER_DEFINED],
                [PROJECTED_CS_TYPE, 0, 1, 26917],
                [PROJ_LINEAR_UNITS, 0, 1, 9001],
                [VERTICAL_CS_TYPE, 34737, 7, 24],
            ],
        ))
        .unwrap();
        assert_eq!(d.declared(), 5);
        assert_eq!(d.keys().len(), 5);
        assert_eq!(d.code(PROJECTED_CS_TYPE), Some(26917));
        assert_eq!(d.short(GEOGRAPHIC_TYPE), Some(USER_DEFINED));
        assert_eq!(d.code(GEOGRAPHIC_TYPE), None);
        assert_eq!(d.short(VERTICAL_CS_TYPE), None); // not a short value
        assert_eq!(d.code(PROJ_LINEAR_UNITS), Some(9001));
        assert_eq!(d.code(1026), None);
    }

    #[test]
    fn undefined_and_private_values_are_no_code() {
        for (value, code) in [
            (0, None),
            (1, Some(1)),
            (32766, Some(32766)),
            (32767, None),
            (40000, None),
        ] {
            let d =
                GeoKeyDirectory::parse(&payload(1, &[[PROJECTED_CS_TYPE, 0, 1, value]])).unwrap();
            assert_eq!(d.code(PROJECTED_CS_TYPE), code, "{value}");
        }
    }

    #[test]
    fn a_directory_that_declares_more_keys_than_it_holds_gives_those_it_holds() {
        // The defect of `geokeys_count_too_large.las`: 8 keys declared, 4 held.
        let keys = [
            [MODEL_TYPE, 0, 1, 1],
            [1025, 0, 1, 1],
            [PROJECTED_CS_TYPE, 0, 1, 26917],
            [PROJ_LINEAR_UNITS, 0, 1, 9001],
        ];
        let mut bytes = payload(8, &keys);
        bytes.push(0xAB); // a stray byte, less than an entry
        let d = GeoKeyDirectory::parse(&bytes).unwrap();
        assert_eq!(d.declared(), 8);
        assert_eq!(d.keys().len(), 4);
        assert_eq!(d.code(PROJECTED_CS_TYPE), Some(26917));
        // Fewer declared than held: the declared ones only.
        let d = GeoKeyDirectory::parse(&payload(2, &keys)).unwrap();
        assert_eq!(d.keys().len(), 2);
        assert_eq!(d.code(PROJECTED_CS_TYPE), None);
    }

    #[test]
    fn a_payload_shorter_than_the_header_is_an_error() {
        for len in 0..8 {
            assert!(GeoKeyDirectory::parse(&vec![0; len]).is_err());
        }
        assert_eq!(GeoKeyDirectory::parse(&payload(0, &[])).unwrap().keys(), []);
    }
}
