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

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use lasr_core::crs::{Crs, CrsInfo, CrsSource, MAX_PARSED_WKT};
use lasr_core::grid::BoundingBox;

use super::json::Json;
use crate::location::Location;
use crate::warning::{Collector, Warning, WarningKind};

/// The longest `href` read, in bytes: twice the longest path of Linux, and
/// what web servers take of a URL. A message that names the file shows it.
pub const MAX_HREF: usize = 8192;

/// What a `.vpc` file holds.
#[derive(Debug)]
pub struct Vpc {
    /// Its features, in their order (IO-43).
    pub items: Vec<VpcItem>,
    warnings: Collector,
}

impl Vpc {
    /// What was tolerated in the file, which is at `location`: at most
    /// [`MAX_WARNINGS_PER_KIND`](crate::MAX_WARNINGS_PER_KIND) of each kind,
    /// and a count of the others.
    pub fn warnings(&self, location: &Location) -> Vec<Warning> {
        self.warnings.clone().finish(location)
    }
}

/// One feature of a `.vpc` file: a point cloud file and what is declared of
/// it. A field is `None` when the feature does not supply it, `null`
/// included.
#[derive(Clone, Debug)]
pub struct VpcItem {
    /// Where the file is, as written: a location, or a reference to resolve
    /// against that of the `.vpc` file (IO-41).
    pub href: String,
    /// The horizontal bounds, from `proj:bbox`; `None` too for a feature that
    /// counts no point, whose box means nothing.
    pub bounds: Option<BoundingBox>,
    /// The lowest and highest Z, as declared, when `proj:bbox` has three
    /// dimensions.
    pub z: Option<[f64; 2]>,
    /// The number of points, `pc:count`.
    pub point_count: Option<u64>,
    /// The CRS, from `proj:wkt2`, else `proj:epsg`, else `proj:code`. Features that declare the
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
        // The box of nothing means nothing, as in the header of an empty
        // file (IO-44).
        Some(_) if point_count == Some(0) => (None, None),
        Some(bbox) => {
            let (bounds, z) = bounds(bbox)?;
            (Some(bounds), z)
        }
        None => (None, None),
    };
    let epsg = epsg.map(epsg_code).transpose()?.flatten();
    let read = code.and_then(authority_code);
    let crs = crs(wkt, epsg, read, number, known, warnings)?;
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
/// an overview or a thumbnail. Of assets of one name the last counts, as for
/// every member ([`Json::members`]).
fn href(assets: Json<'_>) -> Result<String, &'static str> {
    let mut named = None;
    // Those with the role alone, so that what is held is bounded by the text.
    let mut with_role: BTreeMap<String, Json<'_>> = BTreeMap::new();
    let mut only: Option<(Json<'_>, Json<'_>)> = None;
    let mut several = false;
    for (key, asset) in assets
        .all_members()
        .ok_or("its 'assets' is not an object")?
    {
        several |= only.is_some_and(|(first, _)| first != key && first.text() != key.text());
        only = Some((key, asset));
        if key.is_text("data") {
            named = Some(asset);
            continue;
        }
        let is_data = asset
            .members(["roles"])
            .and_then(|[roles]| roles?.elements())
            .is_some_and(|mut roles| roles.any(|r| r.is_text("data")));
        if is_data {
            with_role.insert(key.text().unwrap_or_default(), asset);
        } else if !with_role.is_empty() {
            with_role.remove(&key.text().unwrap_or_default());
        }
    }
    let asset = named
        .or(with_role.pop_first().map(|(_, asset)| asset))
        .or(only.filter(|_| !several).map(|(_, asset)| asset))
        .ok_or("none of its 'assets' is named 'data' or has the role 'data'")?;
    let href = asset
        .members(["href"])
        .and_then(|[href]| href?.text())
        .ok_or("its data asset has no 'href'")?;
    let href = href.trim();
    if href.is_empty() {
        return Err("its data asset has no 'href'");
    }
    if href.len() > MAX_HREF {
        return Err("its 'href' is longer than 8192 bytes");
    }
    // They would act on the terminal that shows a message.
    if href.contains(|c: char| c.is_control() || is_bidi_control(c)) {
        return Err("its 'href' holds a control character");
    }
    Ok(href.to_owned())
}

/// Whether a character changes the direction in which those around it are
/// shown (Unicode, `Bidi_Control`): a name can pass for another with it.
fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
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
/// before its first NUL (as DM-35 reads a WKT record), whatever the codes
/// say, as in lasR; else its `proj:epsg`; else its `proj:code` when that is
/// an EPSG code (D70); else none. A WKT that is not or cannot be parsed gives
/// a warning, and so does a code that says otherwise than what is used.
fn crs<'a>(
    wkt: Option<Json<'a>>,
    epsg: Option<u32>,
    code: Option<u32>,
    feature: u64,
    known: &mut Known<'a>,
    warnings: &mut Collector,
) -> Result<Option<Arc<Crs>>, String> {
    let used = epsg.or(code);
    if wkt.is_none() && used.is_none() {
        return Ok(None);
    }
    let made = known.get(&(wkt, used)).map(Arc::clone);
    let crs = match (made, wkt) {
        (Some(crs), _) => crs,
        (None, wkt) => {
            let text = wkt
                .map(|w| w.text().ok_or("its 'proj:wkt2' is not a string"))
                .transpose()?
                .unwrap_or_default();
            let text = text.split('\0').next().unwrap_or_default();
            let crs = if text.trim_ascii().is_empty() {
                if used.is_none() {
                    return Ok(None);
                }
                Crs::from_codes(used, None)
            } else if text.len() > MAX_PARSED_WKT {
                Crs::from_unparsed_wkt(text)
            } else {
                Crs::from_wkt(text)
            };
            let crs = Arc::new(crs);
            known.insert((wkt, used), Arc::clone(&crs));
            crs
        }
    };
    let form = match crs.source() {
        CrsSource::Wkt(text) if text.len() > MAX_PARSED_WKT => {
            let length = text.len() as u64;
            warnings.push(WarningKind::VpcWktNotParsed { feature, length });
            return Ok(Some(crs));
        }
        CrsSource::Wkt(_) if crs.info().kind.is_none() => {
            warnings.push(WarningKind::VpcWktInvalid { feature });
            return Ok(Some(crs));
        }
        CrsSource::Wkt(_) => "proj:wkt2",
        _ => "proj:epsg",
    };
    let given = [("proj:epsg", epsg), ("proj:code", code)];
    let other = given
        .into_iter()
        .find_map(|(other, code)| Some((other, code.filter(|&c| !agrees(crs.info(), c))?)));
    if let Some((other, code)) = other {
        warnings.push(WarningKind::VpcCrsConflict {
            feature,
            used: form,
            other,
            code,
        });
    }
    Ok(Some(crs))
}

/// The code of a `proj:epsg`; none for 0 and 32767, which name no CRS (V41).
fn epsg_code(value: Json<'_>) -> Result<Option<u32>, &'static str> {
    let code = value.whole().and_then(|code| u32::try_from(code).ok());
    let code = code.ok_or("its 'proj:epsg' is not an EPSG code")?;
    Ok(Some(code).filter(|&code| code != 0 && code != 32767))
}

/// The code of a `proj:code`, `EPSG:3005`, by the rules of [`epsg_code`].
/// Whatever else is there is not read, and is no fault of the file: a code of
/// another authority, which is no code to lasr-rs (D27), or a text that is
/// none, such as the `EPSG:26917+5703` in which PROJ writes two.
fn authority_code(value: Json<'_>) -> Option<u32> {
    let text = value.text()?;
    let (authority, code) = text.split_once(':')?;
    let code = code.trim().parse().ok()?;
    let epsg = authority.trim().eq_ignore_ascii_case("EPSG");
    (epsg && code != 0 && code != 32767).then_some(code)
}

/// Whether a code can be the code of the CRS that `info` describes: the code
/// of the CRS or of its horizontal part, or a compound code of that part.
/// When the CRS has no code, whether both have a horizontal part of one kind,
/// so that a projected CRS never passes for a geographic one.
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
