//! CRS metadata (4.7), and the way of coordinates from one CRS to another
//! ([`Transform`], D482), which `transform_crs` alone takes.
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

mod definition;
pub mod epsg;
mod geokeys;
mod given;
mod heights;
mod projection;
mod transform;
pub mod vertical;
mod wkt;

use geokeys::VERTICAL_UNITS;
pub use geokeys::{
    GEOGRAPHIC_TYPE, GeoKey, GeoKeyDirectory, MODEL_TYPE, PROJ_LINEAR_UNITS, PROJECTED_CS_TYPE,
    USER_DEFINED, VERTICAL_CS_TYPE,
};

pub use given::{CodeDisagreement, Given};
pub use heights::NoHeights;
pub use transform::{Change, NoTransform, Transform};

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

/// The longest WKT that is parsed, in bytes: GDAL's limit, and so lasR's
/// (`OGRSpatialReference::importFromWkt`), so that the codes are the same at
/// every length (D75). Real ones take a few kilobytes. Parsing takes memory in
/// proportion to the text, up to some 60 times it, and nothing else bounds the
/// length of a WKT in an extended record, an EPT dataset or a VPC. A longer
/// one is kept as text, with nothing extracted from it, as one that cannot be
/// parsed is ([`Crs::from_wkt`]).
pub const MAX_PARSED_WKT: usize = 100_000;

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
    /// The unit of the heights, where the CRS says it: that of the vertical part, by its
    /// WKT, by the key 4099 of a GeoTIFF directory or by its code (D342).
    pub vertical_unit: Option<LinearUnit>,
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
    /// For a CRS known by codes, the code whose WKT in the EPSG table is the
    /// WKT of the CRS: its one code, when no vertical code stands beside it.
    table_code: Option<u32>,
}

/// Two CRS are equal when they were read in the same form with the same
/// content, and have the same code: `set_crs` may give a WKT another.
impl PartialEq for Crs {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source && self.info.code == other.info.code
    }
}

/// The WKT of a LAS file from its records (DM-35, D30, D32): that of the first
/// WKT record, ordinary records before extended ones, that holds more than
/// whitespace before its first NUL, up to that NUL. `records` are gone
/// through twice.
pub fn las_wkt<'a>(records: impl Iterator<Item = &'a Record> + Clone) -> Option<&'a [u8]> {
    let of = |extended: bool| {
        records
            .clone()
            .filter(move |r| r.extended == extended && r.is(LASF_PROJECTION, WKT_RECORD))
    };
    of(false)
        .chain(of(true))
        .filter_map(|r| r.payload.bytes().map(until_nul))
        .find(|wkt| !wkt.iter().all(u8::is_ascii_whitespace))
}

/// What DM-36 extracts from a WKT string, WKT 1 or WKT 2, or why the string
/// cannot be read: malformed, or longer than [`MAX_PARSED_WKT`].
/// [`Crs::from_wkt`] keeps a WKT whatever this says.
pub fn parse_wkt(wkt: &[u8]) -> Result<CrsInfo, Error> {
    wkt::info(wkt)
}

impl Crs {
    /// A CRS read as a WKT string. A string that cannot be parsed, or that
    /// is longer than [`MAX_PARSED_WKT`], is kept, with nothing extracted
    /// from it; [`parse_wkt`] says why. Who reads a WKT from a source warns
    /// about one that is too long ([`unparsed_wkt`](Self::unparsed_wkt)).
    pub fn from_wkt(wkt: impl Into<Vec<u8>>) -> Self {
        let wkt = wkt.into();
        let info = wkt::info(&wkt).unwrap_or_default();
        Self {
            source: CrsSource::Wkt(wkt),
            info,
            table_code: None,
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
    /// Records without a key directory, or with one that cannot be read or
    /// whose payload was not read, give nothing.
    pub fn from_geokeys(records: Vec<Record>) -> Self {
        let directory = records
            .iter()
            .find(|r| r.is(LASF_PROJECTION, GEOKEY_DIRECTORY))
            .and_then(|r| GeoKeyDirectory::parse(r.payload.bytes()?).ok());
        let info = directory.as_ref().map(geokeys_info).unwrap_or_default();
        let vertical_key = directory.and_then(|d| d.code(VERTICAL_CS_TYPE));
        Self {
            source: CrsSource::GeoKeys(records),
            table_code: info.code.filter(|_| vertical_key.is_none()),
            info,
        }
    }

    /// A CRS known by EPSG codes only. A horizontal code of the EPSG table
    /// takes its kind and linear unit from the table's WKT, and keeps its
    /// own code even when that WKT carries another (ST-3); a compound code
    /// takes the codes of its parts from that WKT. With a vertical code
    /// too, the CRS is compound and has no WKT (DM-38, DM-40).
    pub fn from_codes(horizontal: Option<u32>, vertical: Option<u32>) -> Self {
        let info = match (horizontal, vertical) {
            (Some(h), v) => code_info(h, v, None),
            (None, Some(v)) => CrsInfo {
                kind: Some(CrsKind::Vertical),
                vertical: Some(v),
                vertical_unit: vertical::unit(v),
                ..CrsInfo::default()
            },
            (None, None) => CrsInfo::default(),
        };
        Self {
            source: CrsSource::Codes {
                horizontal,
                vertical,
            },
            info,
            table_code: horizontal.filter(|_| vertical.is_none()),
        }
    }

    /// The CRS of a LAS file from its records, VLRs and EVLRs alike, each
    /// kind in file order (DM-35, D30, D32):
    ///
    /// - the first WKT record (`LASF_Projection` 2112), ordinary records
    ///   before extended ones, that holds more than whitespace before its
    ///   first NUL, taken up to that NUL as lasR takes it (`strnlen` in
    ///   `LASio.cpp`), and kept even when it cannot be parsed;
    /// - else the GeoTIFF key records, when there is a key directory, the
    ///   first of each kind: a file that repeats them has one CRS (D155),
    ///   and [`geokeys_disagreement`](Self::geokeys_disagreement) says whether
    ///   the others are of another;
    /// - else none.
    ///
    /// A WKT record empty before its first NUL thus gives way to the next
    /// one, then to the key records, where lasR takes it for a CRS without
    /// code or WKT (V64); and a WKT in an extended record comes before the
    /// keys, where lasR reads it only when the keys and the ordinary records
    /// give no valid CRS (V66). Other records, such as the `liblas` copy of
    /// the WKT record, are not read.
    ///
    /// The payloads of the `LASF_Projection` records must have been read: a
    /// record whose payload was left in its source ([`Payload::Unread`]) is
    /// passed over. The LAS reader of lasrust-io reads them all.
    ///
    /// [`Payload::Unread`]: crate::record::Payload::Unread
    pub fn from_las_records<'a, R>(records: R) -> Option<Self>
    where
        R: IntoIterator<Item = &'a Record>,
        R::IntoIter: Clone,
    {
        let records = records.into_iter();
        if let Some(wkt) = las_wkt(records.clone()) {
            return Some(Self::from_wkt(wkt));
        }
        let mut keys: Vec<Record> = Vec::new();
        for r in records {
            let is_keys = r.user() == LASF_PROJECTION.as_bytes()
                && matches!(
                    r.record_id,
                    GEOKEY_DIRECTORY | GEO_DOUBLE_PARAMS | GEO_ASCII_PARAMS
                );
            if is_keys && !keys.iter().any(|k| k.record_id == r.record_id) {
                keys.push(r.clone());
            }
        }
        keys.iter()
            .any(|r| r.record_id == GEOKEY_DIRECTORY)
            .then(|| Self::from_geokeys(keys))
    }

    /// What the first GeoTIFF key directory of a LAS file gives, whose keys
    /// are its CRS when no WKT record is, and what the first directory after
    /// it gives that says something else; `None` when there is none (D155).
    /// Who reads the records of a source warns of it.
    ///
    /// Two directories say the same when they have the same keys with the same
    /// values, those in the double and ASCII parameters included, wherever
    /// they stand in them; of a key that a directory repeats the first entry
    /// counts, and its revision does not. The parameters of the second
    /// directory are the second record of their kind, and so on, or the last
    /// when there are fewer. A later directory without a key, or that cannot
    /// be read, says nothing. What was left in the source is not known to
    /// differ.
    ///
    /// The records are gone through several times and not copied.
    pub fn geokeys_disagreement<'a, R>(records: R) -> Option<[CrsInfo; 2]>
    where
        R: IntoIterator<Item = &'a Record>,
        R::IntoIter: Clone,
    {
        let found = geokeys::disagreement(records.into_iter())?;
        Some(found.map(|directory| geokeys_info(&directory)))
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

    /// The length of the WKT the CRS was read as, when it is longer than
    /// [`MAX_PARSED_WKT`] and was therefore not parsed (D75).
    pub fn unparsed_wkt(&self) -> Option<usize> {
        match &self.source {
            CrsSource::Wkt(wkt) => Some(wkt.len()).filter(|&n| n > MAX_PARSED_WKT),
            _ => None,
        }
    }

    /// What DM-36 extracts from the CRS.
    pub fn info(&self) -> &CrsInfo {
        &self.info
    }

    /// The name that the [`wkt`](Self::wkt) of the CRS gives it (ST-2): that of the
    /// source CRS of a `BOUNDCRS`, and those of its two parts for ESRI's form of a
    /// compound CRS, which has none itself, as GDAL gives them. Bytes that are not
    /// UTF-8 are replaced. `None` without a WKT, and for one that cannot be parsed or
    /// is longer than [`MAX_PARSED_WKT`]. The WKT is parsed anew by each call.
    pub fn name(&self) -> Option<String> {
        wkt::name(self.wkt()?)
    }

    /// The WKT of the CRS (ST-3): the WKT read; for a CRS known by one code
    /// (GeoTIFF keys, EPSG codes) without a vertical code, the WKT the EPSG
    /// table gives that code; else none: a code the table lacks, a
    /// horizontal and a vertical code, user-defined keys (DM-38).
    pub fn wkt(&self) -> Option<&[u8]> {
        match &self.source {
            CrsSource::Wkt(wkt) => Some(wkt),
            _ => self.table_code.and_then(epsg::wkt_of).map(str::as_bytes),
        }
    }
}

/// DM-36 and ST-3 for a GeoTIFF key directory. The horizontal part, by the
/// first of these rows that applies, a code being a value from 1 to 32766:
///
/// 1. key 3072 holds a code: a CRS of that code, whatever key 1024 says;
/// 2. key 3072 holds another value than 0 (32767, user-defined, or a private
///    value from 32768), or key 1024 is 1: a projected CRS without a code,
///    even when key 2048 holds one, which is then only the base of a
///    user-defined projection;
/// 3. key 2048 holds a code: a CRS of that code;
/// 4. no code, and the kind of key 1024 when it is 2 (geographic) or 3
///    (geocentric).
///
/// The kind, the parts and the linear unit of a code that the EPSG table has
/// are the table's ([`code_info`]), so that the kind agrees with the WKT the
/// CRS gives. When the table lacks the code, it is projected in row 1, and
/// in row 3 geocentric when key 1024 is 3, else geographic. Key 4096 gives
/// the vertical part, whose unit is that of key 4099, else that of its code; the linear unit of a projected CRS that the table does
/// not describe is that of key 3076.
fn geokeys_info(directory: &GeoKeyDirectory) -> CrsInfo {
    let model = directory.short(MODEL_TYPE);
    let projected = directory.short(PROJECTED_CS_TYPE);
    let (code, kind) = if let Some(code) = directory.code(PROJECTED_CS_TYPE) {
        (Some(code), Some(CrsKind::Projected))
    } else if projected.is_some_and(|v| v != 0) || model == Some(1) {
        (None, Some(CrsKind::Projected))
    } else if let Some(code) = directory.code(GEOGRAPHIC_TYPE) {
        let kind = if model == Some(3) {
            CrsKind::Geocentric
        } else {
            CrsKind::Geographic
        };
        (Some(code), Some(kind))
    } else {
        let kind = match model {
            Some(2) => Some(CrsKind::Geographic),
            Some(3) => Some(CrsKind::Geocentric),
            _ => None,
        };
        (None, kind)
    };
    let vertical = directory.code(VERTICAL_CS_TYPE);
    let mut info = match code {
        Some(code) => code_info(code, vertical, kind),
        None => CrsInfo {
            kind: match (kind, vertical) {
                (Some(_), Some(_)) => Some(CrsKind::Compound),
                (Some(k), None) => Some(k),
                (None, Some(_)) => Some(CrsKind::Vertical),
                (None, None) => None,
            },
            horizontal_kind: kind,
            vertical,
            vertical_unit: vertical.and_then(vertical::unit),
            ..CrsInfo::default()
        },
    };
    let described = code.and_then(epsg::wkt_of).is_some();
    if !described && info.horizontal_kind == Some(CrsKind::Projected) {
        info.linear_unit = directory
            .code(PROJ_LINEAR_UNITS)
            .and_then(linear_unit_of_code);
    }
    let unit = directory.code(VERTICAL_UNITS).and_then(linear_unit_of_code);
    info.vertical_unit = unit.or(info.vertical_unit);
    info
}

/// DM-36 for a CRS known by a horizontal code, and a vertical code beside
/// it: the kind, the parts and the linear unit of the code's entry in the
/// EPSG table, or, when the table lacks it, the kind given. A compound code
/// gives the codes of its parts; a vertical code makes the CRS compound.
/// The code of the CRS is the code given, whatever the table's WKT carries
/// (ST-3).
fn code_info(code: u32, vertical: Option<u32>, kind: Option<CrsKind>) -> CrsInfo {
    let table = epsg::wkt_of(code).and_then(|w| wkt::info(w.as_bytes()).ok());
    let mut info = match table {
        Some(t) if t.kind == Some(CrsKind::Compound) => CrsInfo {
            code: Some(code),
            ..t
        },
        Some(t) => CrsInfo {
            code: Some(code),
            kind: t.kind,
            horizontal: Some(code),
            horizontal_kind: t.kind,
            vertical: None,
            linear_unit: t.linear_unit,
            vertical_unit: t.vertical_unit,
        },
        None => CrsInfo {
            code: Some(code),
            kind,
            horizontal: Some(code),
            horizontal_kind: kind,
            ..CrsInfo::default()
        },
    };
    if let Some(code) = vertical {
        info.vertical = vertical;
        info.vertical_unit = vertical::unit(code);
        info.kind = Some(CrsKind::Compound);
    }
    info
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

    /// D342: the unit of the heights by the key 4099, by the code of the vertical CRS and
    /// by a WKT; none where nothing says it.
    #[test]
    fn the_unit_of_the_heights() {
        let of = |crs: Option<Crs>| crs.unwrap().info().vertical_unit.as_ref().map(|u| u.factor);
        let us_foot = Some(1200.0 / 3937.0);
        for (pairs, unit) in [
            (&[(3072, 2229)][..], None),
            (&[(3072, 2229), (4096, 5703)], Some(1.0)),
            (&[(3072, 2229), (4096, 5703), (4099, 9003)], us_foot),
            (&[(3072, 26917), (4096, 6360)], us_foot),
            (&[(3072, 26917), (4099, 9001)], Some(1.0)),
        ] {
            assert_eq!(of(Some(Crs::from_geokeys(keys(pairs)))), unit, "{pairs:?}");
        }
        let across = r#"PROJCS["a",GEOGCS["b"],UNIT["US survey foot",0.3048006096012192]]"#;
        for (up, unit) in [
            (r#"VERT_CS["c",UNIT["metre",1]]"#, Some(1.0)),
            (r#"VERT_CS["c",AUTHORITY["EPSG","6360"]]"#, us_foot),
            (r#"VERT_CS["c"]"#, None),
        ] {
            let wkt = format!(r#"COMPD_CS["d",{across},{up}]"#);
            let found = of(Crs::given(None, Some(&wkt)).unwrap().map(|given| given.crs));
            let near = found.zip(unit).is_none_or(|(a, b)| (a - b).abs() < 1e-12);
            assert!(near && found.is_some() == unit.is_some(), "{up} {found:?}");
        }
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
        // A value of 0 in 3072 is undefined, not user-defined.
        assert_eq!(facts(&[(MODEL, 2), (GEOG, 4269), (PROJ, 0)]), geographic);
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
    fn geokeys_a_private_value_in_3072_is_a_projection_without_code() {
        // GeoTIFF reserves 32768 to 65535 for private projected CRS: row 2,
        // not the geographic CRS of key 2048 (R3a of the second review).
        for value in [32768, 40000, 65535] {
            assert_eq!(
                facts(&[(MODEL, 2), (GEOG, 4269), (PROJ, value)]),
                (None, P, None, P, None, None, false),
                "{value}"
            );
        }
    }

    #[test]
    fn geokeys_the_kind_of_a_code_of_the_table_is_the_table_s() {
        let gc = Some(CrsKind::Geocentric);
        // Key 1024 = 3 with 4978 in key 2048: geocentric, as its GEOCCS.
        assert_eq!(
            facts(&[(MODEL, 3), (GEOG, 4978)]),
            (Some(4978), gc, Some(4978), gc, None, metre(), true)
        );
        // The table's kind wins over the key that holds the code.
        assert_eq!(
            facts(&[(MODEL, 2), (GEOG, 4978)]),
            (Some(4978), gc, Some(4978), gc, None, metre(), true)
        );
        assert_eq!(
            facts(&[(PROJ, 4326)]),
            (Some(4326), G, Some(4326), G, None, None, true)
        );
        assert_eq!(
            facts(&[(GEOG, 26917)]),
            (Some(26917), P, Some(26917), P, None, metre(), true)
        );
        // A compound code: the table's parts, and its WKT.
        let c = Some(CrsKind::Compound);
        assert_eq!(
            facts(&[(PROJ, 7415)]),
            (Some(7415), c, Some(28992), P, Some(5709), metre(), true)
        );
        // A vertical key beside it: compound, the key's vertical code, no WKT.
        assert_eq!(
            facts(&[(PROJ, 7415), (VERT, 5703)]),
            (Some(7415), c, Some(28992), P, Some(5703), metre(), false)
        );
        // A code the table lacks: row 1 projected; row 3 geocentric when key
        // 1024 is 3, else geographic.
        assert_eq!(
            facts(&[(GEOG, 20000), (MODEL, 3)]),
            (Some(20000), gc, Some(20000), gc, None, None, false)
        );
        assert_eq!(
            facts(&[(GEOG, 20000), (MODEL, 1), (PROJ, 20000)]),
            (Some(20000), P, Some(20000), P, None, None, false)
        );
        assert_eq!(
            facts(&[(GEOG, 20000)]),
            (Some(20000), G, Some(20000), G, None, None, false)
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "slow under Miri")]
    fn geokeys_every_combination_gives_a_kind_that_agrees_with_its_wkt() {
        // Keys 1024, 2048, 3072 and 4096, each absent, 0, codes of every
        // kind of the table and one it lacks, 32767 and a private value.
        let model = [None, Some(0), Some(1), Some(2), Some(3), Some(32767)];
        let codes = [26917, 4269, 4326, 4978, 7415, 20000];
        let values: Vec<Option<u16>> = [None, Some(0), Some(32767), Some(40000)]
            .into_iter()
            .chain(codes.iter().map(|&c| Some(c)))
            .collect();
        let vertical = [None, Some(0), Some(5703), Some(32767), Some(40000)];
        let mut checked = 0;
        for m in model {
            for g in &values {
                for p in &values {
                    for v in vertical {
                        let pairs: Vec<(u16, u16)> =
                            [(MODEL, m), (GEOG, *g), (PROJ, *p), (VERT, v)]
                                .into_iter()
                                .filter_map(|(key, value)| value.map(|value| (key, value)))
                                .collect();
                        let crs = Crs::from_geokeys(keys(&pairs));
                        let i = crs.info();
                        let what = format!("{pairs:?}: {i:?}");
                        // The WKT the CRS gives is of its kind.
                        if let Some(wkt) = crs.wkt() {
                            assert_eq!(parse_wkt(wkt).unwrap().kind, i.kind, "{what}");
                            checked += 1;
                        }
                        // A code of the table has the table's kind; the
                        // horizontal part is of the kind DM-36 gives.
                        if let Some(entry) = i.code.and_then(epsg::lookup) {
                            let expected =
                                if i.vertical.is_some() && entry.kind != CrsKind::Compound {
                                    CrsKind::Compound
                                } else {
                                    entry.kind
                                };
                            assert_eq!(i.kind, Some(expected), "{what}");
                        }
                        // No code without a horizontal kind of row 2 or 4.
                        if i.code.is_none() && i.horizontal.is_some() {
                            panic!("{what}");
                        }
                    }
                }
            }
        }
        assert!(checked > 500, "{checked}");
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
        // whitespace, gives way to the key records (D30).
        let mut records = keys(&[(PROJ, 26917)]);
        for empty in [&b""[..], b"\0", b"\0PROJCS[\"x\"]", b" \n\0"] {
            records.insert(0, record(empty));
            let crs = Crs::from_las_records(&records).unwrap();
            assert!(matches!(crs.source(), CrsSource::GeoKeys(_)), "{empty:?}");
            records.remove(0);
        }
        assert_eq!(Crs::from_las_records(&[record(b"\0")]), None);
    }

    #[test]
    fn the_first_wkt_record_that_holds_something_ordinary_before_extended() {
        let wkt = |code: u32, extended: bool| {
            let text = format!("PROJCS[\"x\",AUTHORITY[\"EPSG\",\"{code}\"]]\0");
            Record::new(LASF_PROJECTION, WKT_RECORD, extended, text.into_bytes())
        };
        let empty = |extended: bool| Record::new(LASF_PROJECTION, WKT_RECORD, extended, vec![0; 8]);
        let code = |records: &[Record]| Crs::from_las_records(records).and_then(|c| c.info().code);
        let keys_32617 = keys(&[(PROJ, 32617)]);
        // An extended WKT record comes before the key records (D32).
        let mut records = keys_32617.clone();
        records.push(wkt(26917, true));
        assert_eq!(code(&records), Some(26917));
        // An ordinary record before an extended one, whatever their order in
        // the slice; each kind in its order.
        assert_eq!(code(&[wkt(26917, true), wkt(32617, false)]), Some(32617));
        assert_eq!(code(&[wkt(32617, false), wkt(26917, false)]), Some(32617));
        // An empty record gives way to the next one, ordinary or extended.
        assert_eq!(code(&[empty(false), wkt(26917, true)]), Some(26917));
        assert_eq!(
            code(&[empty(false), empty(true), wkt(26917, true)]),
            Some(26917)
        );
        // A record that holds something is kept even when it cannot be
        // parsed: no code, where lasR would take the extended record.
        let garbage = Record::new(LASF_PROJECTION, WKT_RECORD, false, b"not a WKT\0".to_vec());
        let crs = Crs::from_las_records(&[garbage, wkt(26917, true)]).unwrap();
        assert_eq!(crs.source(), &CrsSource::Wkt(b"not a WKT".to_vec()));
        assert_eq!(crs.info().code, None);
    }

    /// A file that repeats its key records has the CRS of the first of each
    /// kind, and the CRS keeps no other: a header has room for 4 MiB of them.
    #[test]
    fn repeated_key_records_are_kept_once() {
        let mut records = keys(&[(PROJ, 32617)]);
        let kept = records.clone();
        for _ in 0..3 {
            records.extend(keys(&[(PROJ, 26917)]));
            records.push(Record::new(
                LASF_PROJECTION,
                GEO_ASCII_PARAMS,
                false,
                vec![65],
            ));
        }
        let crs = Crs::from_las_records(&records).unwrap();
        assert_eq!(crs.info().code, Some(32617));
        let CrsSource::GeoKeys(found) = crs.source() else {
            panic!("{crs:?}");
        };
        assert_eq!(found[..kept.len()], kept);
        let ascii = found.iter().filter(|r| r.record_id == GEO_ASCII_PARAMS);
        assert_eq!((found.len(), ascii.count()), (kept.len() + 1, 1));
    }

    #[test]
    fn records_whose_payload_was_not_read_are_passed_over() {
        use crate::record::Payload;
        let unread = |record_id: u16| {
            let mut r = Record::new(LASF_PROJECTION, record_id, true, vec![]);
            r.payload = Payload::Unread {
                offset: 1_000,
                length: 500,
            };
            r
        };
        let mut records = keys(&[(PROJ, 32617)]);
        records.push(unread(WKT_RECORD));
        let crs = Crs::from_las_records(&records).unwrap();
        assert_eq!(crs.info().code, Some(32617));
        assert_eq!(Crs::from_las_records(&[unread(WKT_RECORD)]), None);
        let crs = Crs::from_las_records(&[unread(GEOKEY_DIRECTORY)]).unwrap();
        assert_eq!(crs.info(), &CrsInfo::default());
    }
}
