//! CRS metadata (4.7). Version 1 carries the CRS and never transforms
//! coordinates (D4).
//!
//! A [`Crs`] keeps what was read unchanged (DM-35), in one of three forms
//! ([`CrsSource`]): a WKT string, the GeoTIFF key records of a LAS file, or
//! EPSG codes. When it is made, it extracts from that form, without a CRS
//! database, what DM-36 lists ([`CrsInfo`]): the code of the CRS, its kind,
//! the codes of its horizontal and vertical parts and the linear unit of the
//! horizontal part. A CRS known by codes takes its WKT and its kind from the
//! EPSG table ([`epsg`], DM-40).

use std::fmt;

use crate::Error;
use crate::record::{Record, until_nul};

pub mod epsg;
mod geokeys;
mod wkt;

pub use geokeys::{
    GEOGRAPHIC_TYPE, GeoKey, GeoKeyDirectory, MODEL_TYPE, PROJ_LINEAR_UNITS, PROJECTED_CS_TYPE,
    USER_DEFINED, VERTICAL_CS_TYPE,
};

/// The user ID of the records of a LAS file that hold its CRS.
pub const LASF_PROJECTION: &str = "LASF_Projection";
/// Record ID of the OGC WKT record of a LAS file.
pub const WKT_RECORD: u16 = 2112;
/// Record ID of the GeoTIFF key directory (`GeoKeyDirectoryTag`).
pub const GEOKEY_DIRECTORY: u16 = 34735;
/// Record ID of the GeoTIFF double parameters (`GeoDoubleParamsTag`).
pub const GEO_DOUBLE_PARAMS: u16 = 34736;
/// Record ID of the GeoTIFF ASCII parameters (`GeoAsciiParamsTag`).
pub const GEO_ASCII_PARAMS: u16 = 34737;

/// The kind of a CRS or of one of its parts (DM-36, DM-40). The spec's
/// "other" is [`Geocentric`](Self::Geocentric), [`Vertical`](Self::Vertical)
/// or [`Other`](Self::Other).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CrsKind {
    /// `PROJCS`, `PROJCRS`; GeoTIFF key 3072.
    Projected,
    /// `GEOGCS`, `GEOGCRS`, a WKT 2 `GEODCRS` with an ellipsoidal
    /// coordinate system; GeoTIFF key 2048.
    Geographic,
    /// `GEOCCS`, a WKT 2 `GEODCRS` with a Cartesian coordinate system.
    Geocentric,
    /// `VERT_CS`, `VERTCRS`; GeoTIFF key 4096.
    Vertical,
    /// `COMPD_CS`, `COMPOUNDCRS`, or a horizontal and a vertical code.
    Compound,
    /// Engineering, parametric, temporal and other CRS.
    Other,
}

/// A linear unit as a CRS names it, with its factor to metres.
#[derive(Clone, Debug, PartialEq)]
pub struct LinearUnit {
    /// The name, as written (`metre`, `US survey foot`...).
    pub name: String,
    /// Metres per unit.
    pub factor: f64,
}

/// What DM-36 extracts from a CRS. A field is `None` when the CRS does not
/// say.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CrsInfo {
    /// The EPSG code of the CRS, which ST-3 reports as `epsg` (0 when
    /// `None`): of the root object of a WKT (of the source CRS of a
    /// `BOUNDCRS`); from GeoTIFF keys, the horizontal code of
    /// [`Crs::from_geokeys`]; for codes, the horizontal code given.
    pub code: Option<u32>,
    /// The kind of the CRS; `None` when it is not known (a WKT that does not
    /// parse, a code that the EPSG table lacks).
    pub kind: Option<CrsKind>,
    /// The code of the horizontal part: of the first part of a compound CRS
    /// that is not vertical, else of the CRS itself unless it is vertical.
    pub horizontal: Option<u32>,
    /// The kind of the horizontal part.
    pub horizontal_kind: Option<CrsKind>,
    /// The code of the vertical part, or of the CRS when it is vertical.
    pub vertical: Option<u32>,
    /// The linear unit of the horizontal part (CL-4); none for a geographic
    /// CRS, whose unit is an angle.
    pub linear_unit: Option<LinearUnit>,
}

/// The form in which a CRS was read, kept unchanged (DM-35).
#[derive(Clone, PartialEq)]
pub enum CrsSource {
    /// A WKT string: the payload of a LAS WKT record up to its first NUL,
    /// the `srs.wkt` of an EPT dataset, the WKT a VPC declares, a WKT given
    /// by `set_crs`. Bytes, so that a string that is not UTF-8 is kept as it
    /// was.
    Wkt(Vec<u8>),
    /// The GeoTIFF key records of a LAS file, as read: the key directory
    /// (34735) and, when present, the double (34736) and ASCII (34737)
    /// parameters.
    GeoKeys(Vec<Record>),
    /// EPSG codes only: the codes of the `srs` of an EPT dataset, a code
    /// given by `set_crs`.
    Codes {
        /// The horizontal code (or compound code).
        horizontal: Option<u32>,
        /// The vertical code.
        vertical: Option<u32>,
    },
}

impl fmt::Debug for CrsSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wkt(wkt) => f
                .debug_tuple("Wkt")
                .field(&String::from_utf8_lossy(wkt))
                .finish(),
            Self::GeoKeys(records) => f.debug_tuple("GeoKeys").field(records).finish(),
            Self::Codes {
                horizontal,
                vertical,
            } => f
                .debug_struct("Codes")
                .field("horizontal", horizontal)
                .field("vertical", vertical)
                .finish(),
        }
    }
}

/// The CRS of a source or of a point cloud: what was read (DM-35) and what
/// DM-36 extracts from it.
#[derive(Clone, Debug)]
pub struct Crs {
    source: CrsSource,
    info: CrsInfo,
}

/// Two CRS are equal when they were read in the same form with the same
/// content.
impl PartialEq for Crs {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
    }
}

/// What DM-36 extracts from a WKT string, WKT 1 or WKT 2, or why the string
/// cannot be read. [`Crs::from_wkt`] keeps a WKT whatever this says.
pub fn parse_wkt(wkt: &[u8]) -> Result<CrsInfo, Error> {
    wkt::info(wkt)
}

impl Crs {
    /// A CRS read as a WKT string. A string that cannot be parsed is kept,
    /// with nothing extracted from it; [`parse_wkt`] says why.
    pub fn from_wkt(wkt: impl Into<Vec<u8>>) -> Self {
        let wkt = wkt.into();
        let info = wkt::info(&wkt).unwrap_or_default();
        Self {
            source: CrsSource::Wkt(wkt),
            info,
        }
    }

    /// A CRS read from the GeoTIFF key records of a LAS file (DM-36). The
    /// code and the kind of the horizontal part come from keys 3072, 2048
    /// and 1024 by the rule below; the vertical code from key 4096. A
    /// projected CRS made of user-defined keys has no code, also when key
    /// 2048 names the EPSG code of its geographic base. The code is, in
    /// order:
    ///
    /// 1. key 3072 when it holds a code (1 to 32766): projected;
    /// 2. none when key 3072 holds 32767 (user-defined) or key 1024 is 1:
    ///    projected;
    /// 3. key 2048 when it holds a code: geographic;
    /// 4. none, the kind that key 1024 gives when it is 2 or 3.
    ///
    /// The linear unit is that of the EPSG table's WKT for the code, else,
    /// for a projected CRS, that of key 3076 (metre, foot, US survey foot).
    /// Records without a key directory, or with one that cannot be read,
    /// give nothing.
    pub fn from_geokeys(records: Vec<Record>) -> Self {
        let directory = records
            .iter()
            .find(|r| r.is(LASF_PROJECTION, GEOKEY_DIRECTORY))
            .and_then(|r| GeoKeyDirectory::parse(&r.payload).ok());
        let info = directory.as_ref().map(geokeys_info).unwrap_or_default();
        Self {
            source: CrsSource::GeoKeys(records),
            info,
        }
    }

    /// A CRS known by EPSG codes only. A horizontal code of the EPSG table
    /// takes its kind and linear unit from the table's WKT, and keeps its
    /// own code even when that WKT carries another (ST-3); a compound code
    /// takes the codes of its parts from that WKT. With a vertical code
    /// too, the CRS is compound and has no WKT (DM-38, DM-40).
    pub fn from_codes(horizontal: Option<u32>, vertical: Option<u32>) -> Self {
        let table = horizontal
            .and_then(epsg::wkt_of)
            .and_then(|w| wkt::info(w.as_bytes()).ok());
        let info = match (horizontal, vertical, table) {
            (Some(h), None, Some(t)) => CrsInfo {
                code: Some(h),
                horizontal: if t.kind == Some(CrsKind::Compound) {
                    t.horizontal
                } else {
                    Some(h)
                },
                ..t
            },
            (Some(h), None, None) => CrsInfo {
                code: Some(h),
                horizontal: Some(h),
                ..CrsInfo::default()
            },
            (Some(h), Some(v), t) => CrsInfo {
                code: Some(h),
                kind: Some(CrsKind::Compound),
                horizontal: Some(h),
                horizontal_kind: t.as_ref().and_then(|t| t.kind),
                vertical: Some(v),
                linear_unit: t.and_then(|t| t.linear_unit),
            },
            (None, Some(v), _) => CrsInfo {
                kind: Some(CrsKind::Vertical),
                vertical: Some(v),
                ..CrsInfo::default()
            },
            (None, None, _) => CrsInfo::default(),
        };
        Self {
            source: CrsSource::Codes {
                horizontal,
                vertical,
            },
            info,
        }
    }

    /// The CRS of a LAS file from its records, VLRs and EVLRs alike
    /// (DM-35): the WKT record (`LASF_Projection` 2112), up to its first NUL
    /// as lasR takes it (`strnlen` in `LASio.cpp`), when that holds more than
    /// whitespace; else the GeoTIFF key records when there is a key
    /// directory; else none. A WKT record empty before its first NUL thus
    /// gives way to the key records, where lasR takes it for a CRS without
    /// code or WKT (proposed, OQ-29, `crs/wkt_empty_and_geotiff.las`). Other
    /// records, such as the `liblas` copy of the WKT record, are not read.
    pub fn from_las_records(records: &[Record]) -> Option<Self> {
        if let Some(record) = records.iter().find(|r| r.is(LASF_PROJECTION, WKT_RECORD)) {
            let wkt = until_nul(&record.payload);
            if !wkt.iter().all(u8::is_ascii_whitespace) {
                return Some(Self::from_wkt(wkt));
            }
        }
        let keys: Vec<Record> = records
            .iter()
            .filter(|r| {
                r.user() == LASF_PROJECTION.as_bytes()
                    && matches!(
                        r.record_id,
                        GEOKEY_DIRECTORY | GEO_DOUBLE_PARAMS | GEO_ASCII_PARAMS
                    )
            })
            .cloned()
            .collect();
        keys.iter()
            .any(|r| r.record_id == GEOKEY_DIRECTORY)
            .then(|| Self::from_geokeys(keys))
    }

    /// The CRS of an EPT source (DM-35), as in lasR: `srs.wkt` when not
    /// empty; else the codes of `srs` when the EPSG table gives them a WKT
    /// (one horizontal code of the table, no vertical code); else the CRS of
    /// the probe tile (IO-38); else the codes of `srs`. A missing or empty
    /// `srs` gives the probe tile's CRS.
    pub fn for_ept(
        wkt: Option<&str>,
        horizontal: Option<u32>,
        vertical: Option<u32>,
        probe_tile: Option<Self>,
    ) -> Option<Self> {
        if let Some(wkt) = wkt.filter(|w| !w.trim().is_empty()) {
            return Some(Self::from_wkt(wkt));
        }
        let codes = (horizontal.is_some() || vertical.is_some())
            .then(|| Self::from_codes(horizontal, vertical));
        if codes.as_ref().is_some_and(|c| c.wkt().is_some()) {
            return codes;
        }
        probe_tile.or(codes)
    }

    /// The form the CRS was read in, unchanged.
    pub fn source(&self) -> &CrsSource {
        &self.source
    }

    /// What DM-36 extracts from the CRS.
    pub fn info(&self) -> &CrsInfo {
        &self.info
    }

    /// The WKT of the CRS (ST-3): the WKT read; for a CRS known by one code
    /// (GeoTIFF keys, EPSG codes) without a vertical code, the WKT the EPSG
    /// table gives that code; else none: a code the table lacks, a
    /// horizontal and a vertical code, user-defined keys (DM-38).
    pub fn wkt(&self) -> Option<&[u8]> {
        let code = match &self.source {
            CrsSource::Wkt(wkt) => return Some(wkt),
            CrsSource::Codes {
                horizontal: Some(h),
                vertical: None,
            } => Some(*h),
            CrsSource::GeoKeys(_) if self.info.vertical.is_none() => self.info.code,
            _ => None,
        };
        code.and_then(epsg::wkt_of).map(str::as_bytes)
    }
}

/// DM-36 and ST-3 for a GeoTIFF key directory. The horizontal part, by the
/// first of these rows that applies:
///
/// 1. key 3072 holds a code (1 to 32766): a projected CRS of that code,
///    whatever key 1024 says;
/// 2. key 3072 holds 32767 (user-defined), or key 1024 is 1: a projected CRS
///    without a code, even when key 2048 holds one, which is then only the
///    base of a user-defined projection;
/// 3. key 2048 holds a code: a geographic CRS of that code;
/// 4. no code, and the kind of key 1024 when it is 2 (geographic) or 3
///    (geocentric).
///
/// Key 4096 gives the vertical part.
fn geokeys_info(directory: &GeoKeyDirectory) -> CrsInfo {
    let model = directory.short(MODEL_TYPE);
    let (horizontal, horizontal_kind) = if let Some(code) = directory.code(PROJECTED_CS_TYPE) {
        (Some(code), Some(CrsKind::Projected))
    } else if directory.short(PROJECTED_CS_TYPE) == Some(USER_DEFINED) || model == Some(1) {
        (None, Some(CrsKind::Projected))
    } else if let Some(code) = directory.code(GEOGRAPHIC_TYPE) {
        (Some(code), Some(CrsKind::Geographic))
    } else {
        let kind = match model {
            Some(2) => Some(CrsKind::Geographic),
            Some(3) => Some(CrsKind::Geocentric),
            _ => None,
        };
        (None, kind)
    };
    let vertical = directory.code(VERTICAL_CS_TYPE);
    let kind = match (horizontal_kind, vertical) {
        (Some(_), Some(_)) => Some(CrsKind::Compound),
        (Some(k), None) => Some(k),
        (None, Some(_)) => Some(CrsKind::Vertical),
        (None, None) => None,
    };
    let table = horizontal
        .and_then(epsg::wkt_of)
        .and_then(|w| wkt::info(w.as_bytes()).ok());
    let linear_unit = match table {
        Some(t) => t.linear_unit,
        None if horizontal_kind == Some(CrsKind::Projected) => directory
            .code(PROJ_LINEAR_UNITS)
            .and_then(linear_unit_of_code),
        None => None,
    };
    CrsInfo {
        code: horizontal,
        kind,
        horizontal,
        horizontal_kind,
        vertical,
        linear_unit,
    }
}

/// The linear units of EPSG that GeoTIFF keys name in LAS files.
fn linear_unit_of_code(code: u32) -> Option<LinearUnit> {
    let (name, factor) = match code {
        9001 => ("metre", 1.0),
        9002 => ("foot", 0.3048),
        9003 => ("US survey foot", 1200.0 / 3937.0),
        _ => return None,
    };
    Some(LinearUnit {
        name: name.to_owned(),
        factor,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The key records of a directory made of these `(key, value)` pairs,
    /// all short values held in the directory.
    fn keys(pairs: &[(u16, u16)]) -> Vec<Record> {
        let mut words = vec![1u16, 1, 0, pairs.len() as u16];
        for &(key, value) in pairs {
            words.extend([key, 0, 1, value]);
        }
        let payload = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        vec![Record::new(
            LASF_PROJECTION,
            GEOKEY_DIRECTORY,
            false,
            payload,
        )]
    }

    /// Code, kind, horizontal code and kind, vertical code, unit, and
    /// whether the CRS has a WKT.
    type Facts = (
        Option<u32>,
        Option<CrsKind>,
        Option<u32>,
        Option<CrsKind>,
        Option<u32>,
        Option<(String, f64)>,
        bool,
    );

    fn facts(pairs: &[(u16, u16)]) -> Facts {
        let crs = Crs::from_geokeys(keys(pairs));
        let i = crs.info().clone();
        let unit = i.linear_unit.map(|u| (u.name, u.factor));
        let wkt = crs.wkt().is_some();
        (
            i.code,
            i.kind,
            i.horizontal,
            i.horizontal_kind,
            i.vertical,
            unit,
            wkt,
        )
    }

    const P: Option<CrsKind> = Some(CrsKind::Projected);
    const G: Option<CrsKind> = Some(CrsKind::Geographic);
    const MODEL: u16 = MODEL_TYPE;
    const PROJ: u16 = PROJECTED_CS_TYPE;
    const GEOG: u16 = GEOGRAPHIC_TYPE;
    const UNITS: u16 = PROJ_LINEAR_UNITS;
    const VERT: u16 = VERTICAL_CS_TYPE;

    fn metre() -> Option<(String, f64)> {
        Some(("metre".into(), 1.0))
    }

    #[test]
    fn geokeys_row_1_a_code_in_3072_is_a_projected_crs_whatever_else() {
        let projected = (Some(26917), P, Some(26917), P, None, metre(), true);
        assert_eq!(
            facts(&[(MODEL, 1), (PROJ, 26917), (UNITS, 9001)]),
            projected
        );
        assert_eq!(facts(&[(PROJ, 26917)]), projected);
        // Real codes in both 3072 and 2048: 3072.
        assert_eq!(facts(&[(MODEL, 1), (GEOG, 4269), (PROJ, 26917)]), projected);
        // Key 1024 says geographic: 3072 still wins.
        assert_eq!(facts(&[(MODEL, 2), (PROJ, 26917)]), projected);
        // A code that the EPSG table lacks: no WKT, the unit of key 3076.
        assert_eq!(
            facts(&[(MODEL, 1), (PROJ, 20000), (UNITS, 9002)]),
            (
                Some(20000),
                P,
                Some(20000),
                P,
                None,
                Some(("foot".into(), 0.3048)),
                false
            )
        );
    }

    #[test]
    fn geokeys_row_2_a_user_defined_projection_has_no_code() {
        let custom = (None, P, None, P, None, metre(), false);
        // The ordinary encoding of a custom projection on NAD83: not the
        // geographic CRS 4269.
        assert_eq!(
            facts(&[
                (MODEL, 1),
                (GEOG, 4269),
                (PROJ, USER_DEFINED),
                (UNITS, 9001)
            ]),
            custom
        );
        // 3072 user-defined without key 1024.
        assert_eq!(
            facts(&[(GEOG, 4269), (PROJ, USER_DEFINED), (UNITS, 9001)]),
            custom
        );
        // Key 1024 is 1 with key 2048 alone.
        assert_eq!(facts(&[(MODEL, 1), (GEOG, 4269), (UNITS, 9001)]), custom);
        // No unit key: no unit.
        assert_eq!(
            facts(&[(MODEL, 1), (GEOG, 4269)]),
            (None, P, None, P, None, None, false)
        );
        // With a vertical code: compound, horizontal projected without code.
        assert_eq!(
            facts(&[(MODEL, 1), (GEOG, 4269), (PROJ, USER_DEFINED), (VERT, 5703)]),
            (
                None,
                Some(CrsKind::Compound),
                None,
                P,
                Some(5703),
                None,
                false
            )
        );
    }

    #[test]
    fn geokeys_row_3_a_code_in_2048_is_a_geographic_crs() {
        let geographic = (Some(4269), G, Some(4269), G, None, None, true);
        assert_eq!(facts(&[(GEOG, 4269)]), geographic);
        assert_eq!(facts(&[(MODEL, 2), (GEOG, 4269)]), geographic);
        // A private value in 3072 is no code and not user-defined.
        assert_eq!(
            facts(&[(MODEL, 2), (GEOG, 4269), (PROJ, 40000)]),
            geographic
        );
        assert_eq!(
            facts(&[(GEOG, 4269), (VERT, 5703)]),
            (
                Some(4269),
                Some(CrsKind::Compound),
                Some(4269),
                G,
                Some(5703),
                None,
                false
            )
        );
    }

    #[test]
    fn geokeys_row_4_no_code_and_the_kind_of_key_1024() {
        assert_eq!(facts(&[(MODEL, 2)]), (None, G, None, G, None, None, false));
        assert_eq!(
            facts(&[(MODEL, 2), (GEOG, USER_DEFINED)]),
            (None, G, None, G, None, None, false)
        );
        let geocentric = Some(CrsKind::Geocentric);
        assert_eq!(
            facts(&[(MODEL, 3)]),
            (None, geocentric, None, geocentric, None, None, false)
        );
        assert_eq!(facts(&[]), (None, None, None, None, None, None, false));
        assert_eq!(
            facts(&[(VERT, 5703)]),
            (
                None,
                Some(CrsKind::Vertical),
                None,
                None,
                Some(5703),
                None,
                false
            )
        );
    }

    #[test]
    fn the_units_of_key_3076_to_the_last_digit() {
        let unit = |code| {
            let found = linear_unit_of_code(code).unwrap();
            (found.name, found.factor.to_bits())
        };
        assert_eq!(unit(9001), ("metre".into(), 1.0f64.to_bits()));
        assert_eq!(unit(9002), ("foot".into(), 0.3048f64.to_bits()));
        // 1200 / 3937 m, as the EPSG table's WKT of 2263 writes it.
        assert_eq!(
            unit(9003),
            (
                "US survey foot".into(),
                0.304_800_609_601_219_2f64.to_bits()
            )
        );
        assert_eq!(linear_unit_of_code(9004), None);
        assert_eq!(
            facts(&[(MODEL, 1), (PROJ, USER_DEFINED), (UNITS, 9003)]).5,
            Some(("US survey foot".into(), 0.304_800_609_601_219_2))
        );
    }

    #[test]
    fn a_wkt_record_is_read_up_to_its_first_nul() {
        let record =
            |payload: &[u8]| Record::new(LASF_PROJECTION, WKT_RECORD, false, payload.to_vec());
        let wkt = b"PROJCS[\"x\",UNIT[\"metre\",1],AUTHORITY[\"EPSG\",\"26917\"]]";
        let mut payload = wkt.to_vec();
        payload.extend(b"\0GEOGCS[\"stale\"]\0\0");
        let crs = Crs::from_las_records(&[record(&payload)]).unwrap();
        assert_eq!(crs.source(), &CrsSource::Wkt(wkt.to_vec()));
        assert_eq!(crs.info().code, Some(26917));
        assert_eq!(crs.wkt(), Some(&wkt[..]));
        // Without a NUL, the whole payload.
        let crs = Crs::from_las_records(&[record(wkt)]).unwrap();
        assert_eq!(crs.source(), &CrsSource::Wkt(wkt.to_vec()));
        // A record that holds nothing before its first NUL, or only
        // whitespace, gives way to the key records.
        let mut records = keys(&[(PROJ, 26917)]);
        for empty in [&b""[..], b"\0", b"\0PROJCS[\"x\"]", b" \n\0"] {
            records.insert(0, record(empty));
            let crs = Crs::from_las_records(&records).unwrap();
            assert!(matches!(crs.source(), CrsSource::GeoKeys(_)), "{empty:?}");
            records.remove(0);
        }
        assert_eq!(Crs::from_las_records(&[record(b"\0")]), None);
    }
}
