//! The GeoTIFF key directory of a LAS file (record 34735 of
//! `LASF_Projection`), read for the codes of DM-36.

use super::{GEO_ASCII_PARAMS, GEO_DOUBLE_PARAMS, GEOKEY_DIRECTORY, LASF_PROJECTION};
use crate::Error;
use crate::record::Record;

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
/// `VerticalUnitsGeoKey`: the EPSG code of the unit of the heights.
pub(super) const VERTICAL_UNITS: u16 = 4099;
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

/// The first key directory of `records` and the first after it that says
/// something else, when there is one, as
/// [`Crs::geokeys_disagreement`](super::Crs::geokeys_disagreement) tells them
/// apart. Two directories are held at a time, whatever their number.
pub(super) fn disagreement<'a>(
    records: impl Iterator<Item = &'a Record> + Clone,
) -> Option<[GeoKeyDirectory; 2]> {
    let of = |id: u16| {
        records
            .clone()
            .filter(move |r| r.is(LASF_PROJECTION, id))
            .map(|r| r.payload.bytes())
    };
    // Values that do not overlap take no more to compare than the records
    // hold, when each directory has parameters of its own or repeats the one
    // before; a file made to need far more is not worth the time.
    let held = |id: u16| of(id).flatten().map(|b| b.len() as u64).sum::<u64>();
    let kinds = [GEOKEY_DIRECTORY, GEO_DOUBLE_PARAMS, GEO_ASCII_PARAMS];
    let mut left = 4 * kinds.map(held).iter().sum::<u64>();
    let (mut doubles, mut ascii) = (of(GEO_DOUBLE_PARAMS), of(GEO_ASCII_PARAMS));
    // The parameters of a directory have its number among their kind, or are
    // the last of their kind when there are fewer.
    let (mut its_doubles, mut its_ascii) = (Some(&[][..]), Some(&[][..]));
    let mut before = None;
    let mut definitions = of(GEOKEY_DIRECTORY).map(|directory| {
        let (own_doubles, own_ascii) = (doubles.next(), ascii.next());
        its_doubles = own_doubles.unwrap_or(its_doubles);
        its_ascii = own_ascii.unwrap_or(its_ascii);
        // The one before again, with the same parameters: it says the same,
        // and is not compared again.
        let again = own_doubles.is_none() && own_ascii.is_none() && directory == before;
        before = directory;
        directory
            .filter(|_| !again)
            .map(|bytes| Definition::new(bytes, its_doubles, its_ascii))
    });
    // A first directory that was not read is not known to differ.
    let first = definitions.next()??;
    let other = definitions
        .flatten()
        // One without a key says nothing.
        .find(|d| !d.directory.keys.is_empty() && !first.says_the_same(d, &mut left))?;
    Some([first.directory, other.directory])
}

/// A key directory with the parameters that it refers to, `None` when they
/// were not read.
struct Definition<'a> {
    /// Its keys, by their numbers, each once: its first entry, the one that is
    /// read. Without any when it cannot be parsed.
    directory: GeoKeyDirectory,
    /// The record itself, which can hold values after its entries.
    shorts: &'a [u8],
    doubles: Option<&'a [u8]>,
    ascii: Option<&'a [u8]>,
}

impl<'a> Definition<'a> {
    fn new(shorts: &'a [u8], doubles: Option<&'a [u8]>, ascii: Option<&'a [u8]>) -> Self {
        let mut directory = GeoKeyDirectory::parse(shorts).unwrap_or(GeoKeyDirectory {
            declared: 0,
            keys: Vec::new(),
        });
        directory.keys.sort_by_key(|k| k.id);
        directory.keys.dedup_by_key(|k| k.id);
        Self {
            directory,
            shorts,
            doubles,
            ascii,
        }
    }

    /// Whether the keys are the same and have the same values, `left` being
    /// the bytes of parameters that may still be compared: beyond them the
    /// answer is no.
    fn says_the_same(&self, other: &Self, left: &mut u64) -> bool {
        let (a, b) = (&self.directory.keys, &other.directory.keys);
        a.len() == b.len()
            && a.iter().zip(b).all(|(a, b)| {
                if a.id != b.id || a.location != b.location {
                    return false;
                }
                match a.location {
                    0 => a.value == b.value,
                    GEOKEY_DIRECTORY => same(
                        Some(values(self.shorts, a, 2)),
                        Some(values(other.shorts, b, 2)),
                        left,
                    ),
                    GEO_DOUBLE_PARAMS => same(
                        self.doubles.map(|d| values(d, a, 8)),
                        other.doubles.map(|d| values(d, b, 8)),
                        left,
                    ),
                    GEO_ASCII_PARAMS => same(
                        self.ascii.map(|t| values(t, a, 1)),
                        other.ascii.map(|t| values(t, b, 1)),
                        left,
                    ),
                    // In a record that LAS does not define: what it holds is
                    // not looked at.
                    _ => a == b,
                }
            })
    }
}

/// The values of a key among parameters of `size` bytes each, those that are
/// there.
fn values<'a>(parameters: &'a [u8], key: &GeoKey, size: usize) -> &'a [u8] {
    let at = |index: usize| (index * size).min(parameters.len());
    let start = usize::from(key.value);
    &parameters[at(start)..at(start + usize::from(key.count))]
}

/// Whether two values are the same, or one was not read, so that nobody knows.
fn same(a: Option<&[u8]>, b: Option<&[u8]>, left: &mut u64) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return true;
    };
    if std::ptr::eq(a, b) {
        return true;
    }
    if a.len() != b.len() {
        return false;
    }
    match left.checked_sub(a.len() as u64) {
        Some(rest) => *left = rest,
        None => return false,
    }
    a == b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::Payload;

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

    /// The records of a definition: a directory of these entries, then the
    /// doubles and the text when there are some.
    fn records(keys: &[[u16; 4]], doubles: &[f64], ascii: &str) -> Vec<Record> {
        let record = |id, payload| Record::new(LASF_PROJECTION, id, false, payload);
        let mut records = vec![record(GEOKEY_DIRECTORY, payload(keys.len() as u16, keys))];
        if !doubles.is_empty() {
            let bytes = doubles.iter().flat_map(|d| d.to_le_bytes()).collect();
            records.push(record(GEO_DOUBLE_PARAMS, bytes));
        }
        if !ascii.is_empty() {
            records.push(record(GEO_ASCII_PARAMS, ascii.into()));
        }
        records
    }

    fn differ(parts: &[&[Record]]) -> Option<[Option<u32>; 2]> {
        let records = parts.concat();
        disagreement(records.iter()).map(|found| found.map(|d| d.code(PROJECTED_CS_TYPE)))
    }

    #[test]
    fn directories_disagree_by_what_they_say() {
        let code = |code| records(&[[MODEL_TYPE, 0, 1, 1], [3072, 0, 1, code]], &[], "");
        let (a, b) = (code(26917), code(32617));
        assert_eq!(differ(&[]), None);
        assert_eq!(differ(&[&a]), None);
        assert_eq!(differ(&[&a, &a, &a]), None);
        assert_eq!(differ(&[&a, &a, &b]), Some([Some(26917), Some(32617)]));
        assert_eq!(differ(&[&b, &a]), Some([Some(32617), Some(26917)]));
        // The order of the keys, an entry repeated later and the revision say
        // nothing; a key more does.
        let twice = [[3072, 0, 1, 26917], [MODEL_TYPE, 0, 1, 1], [3072, 0, 1, 9]];
        let mut other = records(&twice, &[], "");
        if let Payload::Bytes(bytes) = &mut other[0].payload {
            bytes[4] = 1;
        }
        assert_eq!(differ(&[&a, &other]), None);
        let more = [
            [MODEL_TYPE, 0, 1, 1],
            [3072, 0, 1, 26917],
            [VERTICAL_CS_TYPE, 0, 1, 5703],
        ];
        let more = records(&more, &[], "");
        assert!(differ(&[&a, &more]).is_some() && differ(&[&more, &a]).is_some());
        // Without a key a later one says nothing, and the first says less than
        // a later one that has some.
        let short = [Record::new(
            LASF_PROJECTION,
            GEOKEY_DIRECTORY,
            false,
            vec![1],
        )];
        for none in [&records(&[], &[], "")[..], &short] {
            assert_eq!(differ(&[&a, none]), None);
            assert_eq!(differ(&[none, &a]), Some([None, Some(26917)]));
            assert_eq!(differ(&[none, none]), None);
        }
    }

    #[test]
    fn directories_disagree_by_the_parameters_they_refer_to() {
        let keys = |at: u16, text: u16| {
            [
                [1026, GEO_ASCII_PARAMS, 2, text],
                [3080, GEO_DOUBLE_PARAMS, 1, at],
            ]
        };
        let a = records(&keys(0, 0), &[-81.0], "ab");
        assert_eq!(differ(&[&a, &a]), None);
        // The same values at another place.
        assert_eq!(
            differ(&[&a, &records(&keys(1, 1), &[0.0, -81.0], "xab")]),
            None
        );
        assert!(differ(&[&a, &records(&keys(0, 0), &[-75.0], "ab")]).is_some());
        assert!(differ(&[&a, &records(&keys(0, 0), &[-81.0], "ac")]).is_some());
        // Values that are not there, and a location that is no record.
        assert!(differ(&[&a, &records(&keys(1, 0), &[-81.0], "ab")]).is_some());
        let far = records(&keys(u16::MAX, u16::MAX), &[], "");
        assert_eq!(differ(&[&far, &far]), None);
        let odd = |value| records(&[[1026, 7, 1, value]], &[], "");
        assert_eq!(differ(&[&odd(1), &odd(1)]), None);
        assert!(differ(&[&odd(1), &odd(2)]).is_some());
        // The same numbers, in the entry and as a place in the text.
        let short = records(&[[1026, 0, 1, 0]], &[], "ab");
        let text = records(&[[1026, GEO_ASCII_PARAMS, 1, 0]], &[], "ab");
        assert!(differ(&[&short, &text]).is_some());
        // Values in the directory itself, after its entries: words 8 and 9.
        let within = |values: [u16; 2]| {
            let mut found = records(&[[1026, GEOKEY_DIRECTORY, 2, 8]], &[], "");
            if let Payload::Bytes(bytes) = &mut found[0].payload {
                bytes.extend(values.iter().flat_map(|v| v.to_le_bytes()));
            }
            found
        };
        assert_eq!(differ(&[&within([1, 2]), &within([1, 2])]), None);
        assert!(differ(&[&within([1, 2]), &within([1, 3])]).is_some());
        // A directory without parameters of its own refers to the last ones,
        // and the order of the kinds does not matter.
        assert_eq!(differ(&[&a, &a[..1]]), None);
        let c = records(&keys(0, 0), &[-75.0], "ab");
        let kinds = [&a[1..], &c[1..], &a[..1], &c[..1]];
        assert!(differ(&kinds).is_some());
        assert_eq!(differ(&[&a[1..], &a[1..], &a[..1], &a[..1]]), None);
        // What was not read is not known to differ.
        for at in 0..3 {
            let mut unread = c.clone();
            unread[at].payload = Payload::Unread {
                offset: 0,
                length: 8,
            };
            let differs = differ(&[&a, &unread]).is_some();
            assert_eq!(differs, at == 2, "the doubles differ, {at} is not read");
            assert_eq!(differ(&[&unread, &c]), None);
        }
    }

    /// Values that overlap could take 8,190 times 64 KiB to compare for each
    /// directory: such a file is given up, and told as one that disagrees.
    #[test]
    fn values_that_overlap_are_not_compared_for_ever() {
        let keys: Vec<_> = (0..8_190)
            .map(|id| [id, GEO_ASCII_PARAMS, u16::MAX, 0])
            .collect();
        let a = records(&keys, &[], &"a".repeat(65_535));
        assert!(differ(&[&a, &a]).is_some());
        assert_eq!(differ(&[&a, &a[..1]]), None);
        // Up to 4 times what the records hold: 8 times one of two texts.
        let of = |n: usize| records(&keys[..n], &[], &"a".repeat(65_535));
        assert_eq!(differ(&[&of(8), &of(8)]), None);
        assert!(differ(&[&of(9), &of(9)]).is_some());
        // The same directory again and again, with the last of two texts,
        // which are the same or differ where no key refers to.
        let keys = [[1026, GEO_ASCII_PARAMS, 2_000, 0]];
        for end in ["a", "b"] {
            let text = |end: &str| "a".repeat(2_000) + end;
            let first = records(&keys, &[], &text("a"));
            let mut many = records(&keys, &[], &text(end));
            many.extend(vec![first[0].clone(); 40]);
            assert_eq!(differ(&[&first, &many]), None);
            many.extend(records(&[[1026, 0, 1, 7]], &[], ""));
            assert!(differ(&[&first, &many]).is_some());
        }
        let one = of(1);
        assert_eq!(differ(&[&one; 40].map(|r| &r[..])), None);
    }
}
