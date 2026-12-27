//! The CRS of a raster (IO-56).

use lasrust_core::crs::{
    Crs, CrsInfo, CrsKind, CrsSource, GEO_ASCII_PARAMS, GEO_DOUBLE_PARAMS, GEOGRAPHIC_TYPE,
    GEOKEY_DIRECTORY, GeoKey, GeoKeyDirectory, LASF_PROJECTION, MAX_PARSED_WKT, MODEL_TYPE,
    PROJECTED_CS_TYPE, USER_DEFINED, VERTICAL_CS_TYPE, epsg, parse_wkt, vertical,
};
use lasrust_core::record::Record;

use super::{aux_xml_path, xml};
use crate::location::Location;

/// `GTRasterTypeGeoKey`: 1 when the tie point is a corner of a cell, 2 when it
/// is the middle of one.
const RASTER_TYPE: u16 = 1025;
const PIXEL_IS_AREA: u16 = 1;

/// The values of the three GeoTIFF tags, as bytes; empty for one left out.
#[derive(Clone, Debug, Default)]
pub(super) struct Keys {
    pub(super) directory: Vec<u8>,
    pub(super) doubles: Vec<u8>,
    pub(super) ascii: Vec<u8>,
}

/// Whether GDAL shows the vertical CRS of this key 4096 by itself when the
/// revision of the keys is 1.1. Not the codes of GeoTIFF 1.0, among them 5103
/// for NAVD88, which are no EPSG codes of a vertical CRS: with revision 1.0
/// GDAL replaces them (5703) when it is asked for the vertical part, with 1.1
/// it finds nothing.
fn is_vertical_code(code: u16) -> bool {
    (1..USER_DEFINED).contains(&code) && vertical::of_geotiff_1_0(code).is_none()
}

/// Whether EPSG gives this code to a CRS that is not vertical: in key 4096 it
/// costs the whole CRS in GDAL, which reads one that EPSG does not know as an
/// unknown vertical CRS. Some codes of GeoTIFF 1.0 are such CRS in EPSG, and
/// GDAL reads them there as the vertical ones.
fn is_another_crs(code: u32) -> bool {
    let old = u16::try_from(code).is_ok_and(|c| vertical::of_geotiff_1_0(c).is_some());
    !old && epsg::lookup(code).is_some_and(|entry| entry.kind != CrsKind::Vertical)
}

/// Whether GDAL finds the code of the horizontal part in keys with this
/// `GTModelTypeGeoKey` (1024), `None` when there is none, when the part is
/// `projected`, or else geographic.
fn is_model_of(model: Option<u16>, projected: bool) -> bool {
    match model {
        Some(1) | Some(USER_DEFINED) | None => projected,
        Some(2) => !projected,
        _ => false,
    }
}

/// How a file holds its CRS.
#[derive(Debug, Default)]
pub(super) struct Projection {
    pub(super) keys: Option<Keys>,
    /// The content of the file beside it.
    pub(super) aux_xml: Option<String>,
    /// What is lost of the CRS, or kept elsewhere.
    pub(super) warning: Option<String>,
}

/// The first form of IO-56 that applies. A CRS that declares nothing is none.
pub(super) fn projection(location: &Location, crs: Option<&Crs>) -> Projection {
    let Some(crs) = crs else {
        return Projection::default();
    };
    let info = crs.info();
    if let CrsSource::GeoKeys(records) = crs.source()
        && let Some(keys) = copied(records, info)
    {
        return Projection {
            keys: Some(keys),
            ..Projection::default()
        };
    }
    if let Some((keys, warning)) = coded(info) {
        return Projection {
            keys: Some(keys),
            aux_xml: None,
            warning,
        };
    }
    let wkt = match wkt(crs) {
        Ok(wkt) => wkt,
        Err(reason) => {
            return Projection {
                warning: Some(reason),
                ..Projection::default()
            };
        }
    };
    if let Some(wkt) = wkt {
        let name = match location {
            Location::Local(path) => aux_xml_path(path.given())
                .file_name()
                .map(|n| n.to_string_lossy().into_owned()),
            _ => None,
        };
        let warning = format!(
            "its CRS has no EPSG code that a GeoTIFF key can hold: its WKT is in {} beside it, \
             where GDAL looks for it and other programs may not",
            name.as_deref().unwrap_or("a file .aux.xml")
        );
        let mut text = String::from("<PAMDataset>\n  <SRS>");
        xml::push(&mut text, &xml::text(wkt));
        text += "</SRS>\n</PAMDataset>\n";
        return Projection {
            keys: None,
            aux_xml: Some(text),
            warning: Some(warning),
        };
    }
    let reason = match (crs.source(), info.horizontal, info.vertical) {
        (CrsSource::Wkt(_), ..) | (CrsSource::Codes { .. }, None, None) => {
            return Projection::default();
        }
        (_, Some(code), _) => format!(
            "the EPSG table of lasrust does not say of what kind EPSG:{code} is, and has no WKT \
             for it"
        ),
        (_, None, Some(code)) => {
            format!("EPSG:{code} is a vertical CRS alone, and no WKT is known for it")
        }
        _ => "it is known by GeoTIFF keys alone, which are damaged or were not read".into(),
    };
    Projection {
        warning: Some(format!("its CRS is not written: {reason}")),
        ..Projection::default()
    }
}

/// Whether the keys of a raster hold the EPSG codes of this CRS.
pub(super) fn has_codes(crs: &Crs) -> bool {
    coded(crs.info()).is_some()
}

/// The WKT of a CRS up to its first NUL, when it says something. One that GDAL
/// refuses for its length, or that is no WKT that can be read, is an error,
/// with the reason: GDAL then does not open the raster, or does not give its
/// CRS, for a program that asks for exceptions; and it would take a path, an
/// address or a code for the place or the name of a CRS.
pub(crate) fn wkt(crs: &Crs) -> Result<Option<&[u8]>, String> {
    let wkt = crs.wkt().unwrap_or_default();
    let end = wkt.iter().position(|&b| b == 0).unwrap_or(wkt.len());
    let wkt = wkt[..end].trim_ascii();
    if wkt.len() > MAX_PARSED_WKT {
        return Err(format!(
            "its CRS is not written: it is a WKT of {} bytes, and GDAL reads none of more than \
             {MAX_PARSED_WKT}",
            wkt.len()
        ));
    }
    if wkt.is_empty() {
        return Ok(None);
    }
    parse_wkt(wkt).map_err(|e| format!("its CRS is not written: {e}"))?;
    Ok(Some(wkt))
}

/// The key records of a LAS file as the tags of a raster, but for
/// `GTRasterTypeGeoKey`: whatever a point cloud says there, the tie point of
/// this raster is the corner of a cell; and but for the revision, 1.1 at least
/// when there is a vertical code (see [`is_vertical_code`]). `None` when they are not whole, for
/// then GDAL reads no CRS, or part of one: a directory with fewer keys than it
/// declares or with none, a value in the directory that is not one, values that
/// lie beyond their record, beyond the NUL that ends a text or in another
/// record, or a record that was not read. Nor when the codes of the CRS are
/// known (`info`) and GDAL would not find them: for the key of the model, for a
/// vertical code that is none, or for a key that is there twice with two values,
/// of which it takes the last and DM-36 the first.
fn copied(records: &[Record], info: &CrsInfo) -> Option<Keys> {
    let payload = |id| {
        records
            .iter()
            .find(|r| r.is(LASF_PROJECTION, id))
            .map(|r| r.payload.bytes())
    };
    let bytes = payload(GEOKEY_DIRECTORY)??;
    let parsed = GeoKeyDirectory::parse(bytes).ok()?;
    let mut directory = bytes[..bytes.len() / 2 * 2].to_vec();
    // The version of a directory is 1 and nothing else.
    if directory[..2] != [1, 0]
        || parsed.keys().is_empty()
        || parsed.keys().len() != usize::from(parsed.declared())
    {
        return None;
    }
    let twice = |(i, key): (usize, &GeoKey)| {
        let mut before = parsed.keys()[..i].iter();
        before.any(|other| other.id == key.id && other != key)
    };
    if coded(info).is_some()
        && (!is_model_of(
            parsed.short(MODEL_TYPE),
            info.horizontal_kind == Some(CrsKind::Projected),
        ) || info.vertical.is_some_and(is_another_crs)
            || parsed.keys().iter().enumerate().any(twice))
    {
        return None;
    }
    let mut doubles = payload(GEO_DOUBLE_PARAMS).unwrap_or(Some(&[]))?.to_vec();
    doubles.truncate(doubles.len() / 8 * 8);
    let mut ascii = payload(GEO_ASCII_PARAMS).unwrap_or(Some(&[]))?.to_vec();
    let text = ascii.iter().position(|&b| b == 0).unwrap_or(ascii.len());
    for key in parsed.keys() {
        let held = match key.location {
            0 if key.count == 1 => continue,
            GEOKEY_DIRECTORY => directory.len() / 2,
            GEO_DOUBLE_PARAMS => doubles.len() / 8,
            GEO_ASCII_PARAMS => ascii.len(),
            _ => return None,
        };
        if usize::from(key.value) + usize::from(key.count) > held {
            return None;
        }
        // What GDAL holds of the texts ends at the first NUL. A key that starts
        // on it has no text.
        let start = usize::from(key.value);
        if key.location == GEO_ASCII_PARAMS && start >= text && (start > text || key.count > 1) {
            return None;
        }
    }
    if ascii.last().is_some_and(|&b| b != 0) {
        ascii.push(0);
    }
    for entry in directory[8..][..8 * parsed.keys().len()]
        .as_chunks_mut::<8>()
        .0
    {
        if entry[..2] == RASTER_TYPE.to_le_bytes() {
            *entry = words(&[RASTER_TYPE, 0, 1, PIXEL_IS_AREA])
                .try_into()
                .expect("four words");
        }
    }
    let vertical = parsed
        .code(VERTICAL_CS_TYPE)
        .and_then(|c| u16::try_from(c).ok())
        .is_some_and(is_vertical_code);
    if vertical && [2, 4].map(|at| u16::from_le_bytes([directory[at], directory[at + 1]])) < [1, 1]
    {
        directory[2..6].copy_from_slice(&words(&[1, 1]));
    }
    Some(Keys {
        directory,
        doubles,
        ascii,
    })
}

fn words(words: &[u16]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// The keys of the EPSG codes of a CRS, when the one of its horizontal part
/// and the kind of that part are known, with a warning when the vertical part
/// has none.
fn coded(info: &CrsInfo) -> Option<(Keys, Option<String>)> {
    let key = |code: Option<u32>| {
        code.and_then(|c| u16::try_from(c).ok())
            .filter(|c| (1..USER_DEFINED).contains(c))
    };
    let (model, id) = match info.horizontal_kind? {
        CrsKind::Projected => (1, PROJECTED_CS_TYPE),
        CrsKind::Geographic => (2, GEOGRAPHIC_TYPE),
        _ => return None,
    };
    let horizontal = key(info.horizontal)?;
    let another = info.vertical.filter(|&v| is_another_crs(v));
    let vertical = key(info.vertical).filter(|_| another.is_none());
    let warning = (vertical.is_none() && info.kind == Some(CrsKind::Compound)).then(|| {
        let reason = match another {
            Some(code) => format!("EPSG:{code} is no vertical CRS"),
            None => "it has no EPSG code that a GeoTIFF key can hold".into(),
        };
        format!(
            "the vertical part of its CRS is not written: {reason}; its horizontal part is, as \
             EPSG:{horizontal}"
        )
    });
    let mut keys = vec![
        [MODEL_TYPE, 0, 1, model],
        [RASTER_TYPE, 0, 1, PIXEL_IS_AREA],
        [id, 0, 1, horizontal],
    ];
    keys.extend(vertical.map(|v| [VERTICAL_CS_TYPE, 0, 1, v]));
    // Revision 1.1.1 is that of GeoTIFF 1.1, which defines key 4096 for the
    // codes of today; GDAL takes it as the word that a vertical CRS is meant.
    let minor = u16::from(vertical.is_some_and(is_vertical_code));
    let header = [1, 1, minor, keys.len() as u16];
    let directory = words(&[&header[..], keys.as_flattened()].concat());
    let keys = Keys {
        directory,
        ..Keys::default()
    };
    Some((keys, warning))
}
