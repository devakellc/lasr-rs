//! Virtual point clouds (IO-46): a `.vpc` file is a STAC item collection,
//! GeoJSON whose features each describe one point cloud file.
//!
//! [`parse`] is a function of the bytes of the file and of nothing else: it
//! opens no file and resolves no location, so that a fuzz target calls it as
//! it is. What it keeps of a feature is what the catalog needs. What it does
//! not read, among them `datetime`, the geometry in WGS 84, the schemas and
//! the versions of the STAC extensions, it never looks at, whatever is
//! written there: version 1.0.0 and 2.0.0 of the pointcloud extension write
//! `pc:count` alike.
//!
//! What lasR does is read in `FileCollection::read_vpc`
//! (`src/LASRcore/FileCollection.cpp` at `c16f7aa9`).

use std::collections::HashMap;
use std::sync::Arc;

use lasr_core::crs::{Crs, CrsInfo};
use lasr_core::grid::BoundingBox;

use super::json::Json;
use crate::warning::{Collector, WarningKind};

/// The longest `proj:wkt2` read, in bytes: what a variable-length record of
/// a LAS file can hold. Real ones take a few kilobytes. Extracting the codes
/// of a WKT takes memory in proportion to its length, some 60 times it, so
/// that a WKT as long as the file would cost 60 times the file (EN-42).
pub const MAX_WKT: usize = u16::MAX as usize;

/// What a `.vpc` file holds.
#[derive(Debug)]
pub struct Vpc {
    /// Its features, in their order (IO-43).
    pub items: Vec<VpcItem>,
    /// What was tolerated, bounded in number.
    pub(super) warnings: Collector,
}

/// One feature of a `.vpc` file: a point cloud file and what is declared of
/// it. A field is `None` when the feature does not supply it, `null`
/// included.
#[derive(Clone, Debug)]
pub struct VpcItem {
    /// Where the file is, as written: a location, or a reference to resolve
    /// against that of the `.vpc` file (IO-41).
    pub href: String,
    /// The horizontal bounds, from `proj:bbox`.
    pub bounds: Option<BoundingBox>,
    /// The lowest and highest Z, as declared, when `proj:bbox` has three
    /// dimensions.
    pub z: Option<[f64; 2]>,
    /// The number of points, `pc:count`.
    pub point_count: Option<u64>,
    /// The CRS, from `proj:wkt2`, else `proj:epsg`. Features that declare the
    /// same CRS share it.
    pub crs: Option<Arc<Crs>>,
    /// Whether the file has a spatial index, `index:indexed`.
    pub indexed: Option<bool>,
}

/// Why a `.vpc` file cannot be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VpcFault {
    /// The feature at fault, counted from 1, when it is one.
    pub feature: Option<u64>,
    /// What is wrong. It quotes nothing of the file, whose hrefs may hold
    /// signatures (IO-4).
    pub reason: String,
}

/// The CRS made so far, by the text of the WKT and the code they came from.
type Known<'a> = HashMap<(Option<Json<'a>>, Option<u32>), Arc<Crs>>;

/// Reads a `.vpc` file.
///
/// # Errors
///
/// Bytes that are not JSON or not a `FeatureCollection`; a feature that is
/// not a `Feature` of STAC 1.x with properties and a data asset, or whose
/// `pc:count`, `proj:bbox`, `proj:wkt2`, `proj:epsg` or `index:indexed` is
/// there with a value that has no meaning.
pub fn parse(bytes: &[u8]) -> Result<Vpc, VpcFault> {
    let whole = |reason: String| VpcFault {
        feature: None,
        reason,
    };
    let root = Json::parse(bytes).map_err(whole)?;
    let not_a_vpc = || whole("it is not a virtual point cloud: a GeoJSON FeatureCollection".into());
    let [kind, features] = root.members(["type", "features"]).ok_or_else(not_a_vpc)?;
    if !kind.is_some_and(|k| k.is_text("FeatureCollection")) {
        return Err(not_a_vpc());
    }
    let features = features
        .and_then(Json::elements)
        .ok_or_else(|| whole("it has no array 'features'".into()))?;
    let mut items = Vec::new();
    let mut warnings = Collector::default();
    let mut known = Known::new();
    for (number, feature) in (1u64..).zip(features) {
        let item = item(feature, number, &mut known, &mut warnings).map_err(|reason| VpcFault {
            feature: Some(number),
            reason,
        })?;
        items.push(item);
    }
    Ok(Vpc { items, warnings })
}

fn item<'a>(
    feature: Json<'a>,
    number: u64,
    known: &mut Known<'a>,
    warnings: &mut Collector,
) -> Result<VpcItem, String> {
    let [kind, version, assets, properties] = feature
        .members(["type", "stac_version", "assets", "properties"])
        .ok_or("it is not an object")?;
    if !kind.is_some_and(|k| k.is_text("Feature")) {
        return Err("its 'type' is not 'Feature'".into());
    }
    let version = version
        .and_then(Json::text)
        .ok_or("it has no 'stac_version'")?;
    if !is_stac_1(&version) {
        return Err("its 'stac_version' is not a version 1.x of STAC".into());
    }
    let href = href(assets.ok_or("it has no 'assets'")?)?;
    let [count, bbox, wkt, epsg, projjson, code, indexed] = properties
        .and_then(|p| {
            p.members([
                "pc:count",
                "proj:bbox",
                "proj:wkt2",
                "proj:epsg",
                "proj:projjson",
                "proj:code",
                "index:indexed",
            ])
        })
        .ok_or("it has no 'properties'")?;
    let point_count = count
        .map(|c| c.whole().ok_or("its 'pc:count' is not a whole number"))
        .transpose()?;
    let indexed = indexed
        .map(|i| i.boolean().ok_or("its 'index:indexed' is not a boolean"))
        .transpose()?;
    let (bounds, z) = match bbox {
        Some(bbox) => {
            let (bounds, z) = bounds(bbox)?;
            (Some(bounds), z)
        }
        None => (None, None),
    };
    let crs = crs(wkt, epsg, number, known, warnings)?;
    if crs.is_none() {
        // The CRS is then that of the file, once it is opened (IO-47).
        for (form, value) in [("proj:projjson", projjson), ("proj:code", code)] {
            if value.is_some() {
                warnings.push(WarningKind::VpcCrsNotRead {
                    feature: number,
                    form,
                });
            }
        }
    }
    Ok(VpcItem {
        href,
        bounds,
        z,
        point_count,
        crs,
        indexed,
    })
}

/// Whether this is a version 1.x of STAC: `1.0.0`, `1.1.0`, `1.0.0-rc.1`.
fn is_stac_1(version: &str) -> bool {
    let number = version.split('-').next().unwrap_or_default();
    let mut parts = number.split('.');
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    parts.next() == Some("1") && parts.clone().count() >= 1 && parts.all(digits)
}

/// The href of the point cloud file among the assets of a feature: that of
/// the asset named `data`; else of the first, by name, whose roles hold
/// `data`; else of the only asset. lasR takes the first by name, which may be
/// an overview or a thumbnail.
fn href(assets: Json<'_>) -> Result<String, &'static str> {
    let mut named = None;
    let mut with_role: Option<(String, Json<'_>)> = None;
    let mut only = None;
    let mut count = 0u64;
    for (key, asset) in assets
        .all_members()
        .ok_or("its 'assets' is not an object")?
    {
        count += 1;
        only = Some(asset);
        if key.is_text("data") {
            named = Some(asset);
            continue;
        }
        let is_data = asset
            .members(["roles"])
            .and_then(|[roles]| roles?.elements())
            .is_some_and(|mut roles| roles.any(|r| r.is_text("data")));
        if is_data {
            let key = key.text().unwrap_or_default();
            if with_role.as_ref().is_none_or(|(first, _)| key < *first) {
                with_role = Some((key, asset));
            }
        }
    }
    let asset = named
        .or(with_role.map(|(_, asset)| asset))
        .or(only.filter(|_| count == 1))
        .ok_or("none of its 'assets' is named 'data' or has the role 'data'")?;
    asset
        .members(["href"])
        .and_then(|[href]| href?.text())
        .filter(|href| !href.trim().is_empty())
        .ok_or("its data asset has no 'href'")
}

/// The horizontal and the vertical bounds of a `proj:bbox` of 4 or 6 numbers.
fn bounds(bbox: Json<'_>) -> Result<(BoundingBox, Option<[f64; 2]>), &'static str> {
    const NOT_NUMBERS: &str = "its 'proj:bbox' is not an array of 4 or 6 numbers";
    let mut values = [0.0; 6];
    let mut n = 0;
    for value in bbox.elements().ok_or(NOT_NUMBERS)? {
        *values.get_mut(n).ok_or(NOT_NUMBERS)? = value.number().ok_or(NOT_NUMBERS)?;
        n += 1;
    }
    let (edges, z) = match (n, values) {
        (4, [xmin, ymin, xmax, ymax, ..]) => ([xmin, ymin, xmax, ymax], None),
        (6, [xmin, ymin, zmin, xmax, ymax, zmax]) => ([xmin, ymin, xmax, ymax], Some([zmin, zmax])),
        _ => return Err(NOT_NUMBERS),
    };
    let [xmin, ymin, xmax, ymax] = edges;
    let bounds = BoundingBox::new(xmin, ymin, xmax, ymax)
        .map_err(|_| "its 'proj:bbox' has a minimum above its maximum")?;
    Ok((bounds, z))
}

/// The CRS of a feature: its `proj:wkt2` when it holds more than whitespace
/// before its first NUL (as DM-35 reads a WKT record), whatever `proj:epsg`
/// says, as in lasR; else its `proj:epsg`, when it is neither 0 nor 32767,
/// which names no CRS (V41); else none. A `proj:epsg` that says otherwise
/// than the WKT is given in a warning.
fn crs<'a>(
    wkt: Option<Json<'a>>,
    epsg: Option<Json<'a>>,
    number: u64,
    known: &mut Known<'a>,
    warnings: &mut Collector,
) -> Result<Option<Arc<Crs>>, String> {
    let code = epsg
        .map(|e| {
            e.whole()
                .and_then(|code| u32::try_from(code).ok())
                .ok_or("its 'proj:epsg' is not an EPSG code")
        })
        .transpose()?
        .filter(|&code| code != 0 && code != 32767);
    if wkt.is_none() && code.is_none() {
        return Ok(None);
    }
    let made = known.get(&(wkt, code)).map(Arc::clone);
    let crs = match (made, wkt) {
        (Some(crs), _) => crs,
        (None, wkt) => {
            let text = wkt
                .map(|w| w.text().ok_or("its 'proj:wkt2' is not a string"))
                .transpose()?
                .unwrap_or_default();
            let text = text.split('\0').next().unwrap_or_default();
            if text.len() > MAX_WKT {
                return Err(format!(
                    "its 'proj:wkt2' is {} bytes long, more than {MAX_WKT}",
                    text.len()
                ));
            }
            let crs = if !text.trim_ascii().is_empty() {
                Crs::from_wkt(text)
            } else if code.is_some() {
                Crs::from_codes(code, None)
            } else {
                return Ok(None);
            };
            let crs = Arc::new(crs);
            known.insert((wkt, code), Arc::clone(&crs));
            crs
        }
    };
    if let Some(code) = code
        && !agrees(crs.info(), code)
    {
        warnings.push(WarningKind::VpcCrsConflict {
            feature: number,
            code,
        });
    }
    Ok(Some(crs))
}

/// Whether a code can be the code of the CRS that `info` describes: the code
/// of the CRS or of its horizontal part, or a compound code of that part.
/// When the CRS has no code, whether both have a horizontal part of one kind,
/// so that a projected CRS never passes for a geographic one; a WKT that
/// cannot be read agrees with no code.
fn agrees(info: &CrsInfo, code: u32) -> bool {
    if info.code == Some(code) || info.horizontal == Some(code) {
        return true;
    }
    let given = Crs::from_codes(Some(code), None);
    let given = given.info();
    match (info.horizontal, info.code) {
        (Some(horizontal), _) => given.horizontal == Some(horizontal),
        (None, Some(_)) => false,
        (None, None) => match (info.horizontal_kind, given.horizontal_kind) {
            (None, _) => false,
            // A code that the EPSG table lacks: nothing says it differs.
            (Some(_), None) => true,
            (Some(a), Some(b)) => a == b,
        },
    }
}
