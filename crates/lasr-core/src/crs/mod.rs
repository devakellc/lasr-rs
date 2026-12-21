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
use crate::record::{Record, trim_nuls};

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
    /// `BOUNDCRS`); from GeoTIFF keys, key 3072, else key 2048; for codes,
    /// the horizontal code given.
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
    /// A WKT string: the payload of a LAS WKT record without its trailing
    /// NULs, the `srs.wkt` of an EPT dataset, the WKT a VPC declares, a WKT
    /// given by `set_crs`. Bytes, so that a string that is not UTF-8 is kept
    /// as it was.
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

    /// A CRS read from the GeoTIFF key records of a LAS file. DM-36: the
    /// codes of keys 3072, 2048 and 4096; ST-3: the code is key 3072, else
    /// key 2048, a value of 32767 (user-defined) counting as absent. The
    /// kind follows from which key gives the code, else from key 1024; the
    /// linear unit is that of the EPSG table's WKT for the code, else that
    /// of key 3076 (metre, foot, US survey foot). Records without a key
    /// directory, or with one that cannot be read, give nothing.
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
    /// (DM-35): the WKT record (`LASF_Projection` 2112) without its trailing
    /// NULs when it holds more than NULs and whitespace, else the GeoTIFF key
    /// records when there is a key directory, else none. Other records,
    /// such as the `liblas` copy of the WKT record, are not read.
    pub fn from_las_records(records: &[Record]) -> Option<Self> {
        if let Some(record) = records.iter().find(|r| r.is(LASF_PROJECTION, WKT_RECORD)) {
            let wkt = trim_nuls(&record.payload);
            if !wkt.iter().all(|b| b.is_ascii_whitespace() || *b == 0) {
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

/// DM-36 and ST-3 for a GeoTIFF key directory.
fn geokeys_info(directory: &GeoKeyDirectory) -> CrsInfo {
    let (horizontal, horizontal_kind) = match (
        directory.code(PROJECTED_CS_TYPE),
        directory.code(GEOGRAPHIC_TYPE),
    ) {
        (Some(code), _) => (Some(code), Some(CrsKind::Projected)),
        (None, Some(code)) => (Some(code), Some(CrsKind::Geographic)),
        (None, None) => (
            None,
            match directory.short(MODEL_TYPE) {
                Some(1) => Some(CrsKind::Projected),
                Some(2) => Some(CrsKind::Geographic),
                Some(3) => Some(CrsKind::Geocentric),
                _ => None,
            },
        ),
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
