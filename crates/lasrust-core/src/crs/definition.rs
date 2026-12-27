//! What a WKT says of a horizontal CRS, as far as its coordinates can be computed: the
//! ellipsoid, the prime meridian, the datum, the units and the projection.

use super::projection::{Axes, Ellipsoid, Method, Parameters, Projection};
use super::wkt::{Node, crs_parts, kind, parse};
use super::{CrsKind, MAX_PARSED_WKT, epsg};

/// Seven parameters that bring geocentric coordinates to WGS 84, as position vectors:
/// metres, radians and a scale beside 1.
pub(super) type ToWgs84 = [f64; 7];

/// A horizontal CRS, ready to compute.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Horizontal {
    pub ellipsoid: Ellipsoid,
    /// The longitude of the prime meridian, in radians.
    pub meridian: f64,
    /// The name of the datum, in small letters and without what programs write otherwise.
    pub datum: String,
    /// The name as it is written.
    pub datum_name: String,
    /// What is known of the way to WGS 84.
    pub to_wgs84: Option<ToWgs84>,
    pub plane: Plane,
}

/// The coordinates of a horizontal CRS.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Plane {
    /// Longitude and latitude, in units of so many radians.
    Angles(f64),
    /// Those of a projection, in units of so many metres.
    Projected(Box<Projection>, f64),
}

const DEGREE: f64 = std::f64::consts::PI / 180.0;

/// The horizontal part of a WKT, or why it cannot be computed.
pub(super) fn horizontal(wkt: &[u8]) -> Result<Horizontal, String> {
    if wkt.len() > MAX_PARSED_WKT {
        return Err("its WKT is too long".into());
    }
    let root = parse(wkt).map_err(|error| error.to_string())?;
    of_node(&root, None)
}

fn of_node(node: &Node<'_>, to_wgs84: Option<ToWgs84>) -> Result<Horizontal, String> {
    if node.is(&["BOUNDCRS"]) {
        let source = node.child_node(&["SOURCECRS"]);
        let source = source.and_then(|source| source.nodes().next());
        let source = source.ok_or("its WKT has no source CRS")?;
        return of_node(source, to_wgs84.or_else(|| of_bound(node)));
    }
    match kind(node) {
        Some(CrsKind::Compound) => {
            let part = crs_parts(node).find(|part| kind(part) != Some(CrsKind::Vertical));
            of_node(part.ok_or("it has no horizontal part")?, to_wgs84)
        }
        Some(CrsKind::Geographic) => {
            let unit = angular_unit(node).unwrap_or(DEGREE);
            geodetic(node, to_wgs84, Plane::Angles(unit))
        }
        Some(CrsKind::Projected) => projected(node, to_wgs84),
        Some(CrsKind::Vertical) => Err("it is a vertical CRS".into()),
        Some(CrsKind::Geocentric) => Err("it is a geocentric CRS".into()),
        _ => Err("it is no CRS on the Earth".into()),
    }
}

fn number(node: &Node<'_>, index: usize) -> Option<f64> {
    let text = std::str::from_utf8(node.scalar(index)?).ok()?;
    text.trim().parse().ok().filter(|v: &f64| v.is_finite())
}

/// The angular unit of a node, in radians: its own, or that of its first axis.
fn angular_unit(node: &Node<'_>) -> Option<f64> {
    const UNITS: &[&str] = &["UNIT", "ANGLEUNIT"];
    let of_axes = || {
        let mut axes = node.nodes().filter(|n| n.is(&["AXIS"]));
        axes.find_map(|axis| axis.child_node(UNITS))
    };
    let unit = node.child_node(UNITS).or_else(of_axes)?;
    number(unit, 1).filter(|&unit| unit > 0.0)
}

/// Letters and digits of a name, in small letters.
fn plain(name: &[u8]) -> String {
    let name = name.iter().filter(|b| b.is_ascii_alphanumeric());
    name.map(|b| char::from(b.to_ascii_lowercase())).collect()
}

/// The part of a name that tells datums apart: ESRI writes `D_` before it, and WKT 2 of
/// PROJ names ensembles.
fn datum_key(name: &[u8]) -> String {
    let name = match name {
        [b'D' | b'd', b'_', rest @ ..] => rest,
        name => name,
    };
    let key = plain(name);
    let key = key.strip_suffix("ensemble").unwrap_or(&key);
    match key {
        "worldgeodeticsystem1984" | "wgs84" => "wgs1984",
        "europeanterrestrialreferencesystem1989" | "etrs1989" | "etrs89" => "etrs89",
        "northamericandatum1983" | "nad83" => "northamerican1983",
        "northamericandatum1927" | "nad27" => "northamerican1927",
        "nad83nationalspatialreferencesystem2011" => "nad832011",
        "nad83nationalspatialreferencesystem2007" => "nad83nsrs2007",
        "nad83highaccuracyreferencenetwork" | "nad83higharccuracyreferencenetwork" => {
            "northamerican1983harn"
        }
        other => other,
    }
    .to_owned()
}

/// The datums that are taken for WGS 84 when a WKT says nothing of the way there: PROJ
/// takes the way from them for none too.
const LIKE_WGS84: [&str; 7] = [
    "wgs1984",
    "etrs89",
    "northamerican1983",
    "northamerican1983harn",
    "nad832011",
    "nad83nsrs2007",
    "nad83canadianspatialreferencesystem",
];

/// The CRS of a node with an ellipsoid and a datum, a geographic one or the base of one
/// that is projected.
fn geodetic(node: &Node<'_>, bound: Option<ToWgs84>, plane: Plane) -> Result<Horizontal, String> {
    const DATUMS: &[&str] = &[
        "DATUM",
        "GEODETICDATUM",
        "TRF",
        "GEODETICREFERENCEFRAME",
        "ENSEMBLE",
    ];
    let datum = node.child_node(DATUMS).ok_or("its WKT has no datum")?;
    let written = datum
        .scalar(0)
        .ok_or("its WKT has a datum without a name")?;
    let ellipsoid = datum
        .child_node(&["SPHEROID", "ELLIPSOID"])
        .and_then(|ellipsoid| {
            let unit = ellipsoid.child_node(&["LENGTHUNIT", "UNIT"]);
            let unit = unit.and_then(|unit| number(unit, 1)).unwrap_or(1.0);
            Ellipsoid::new(number(ellipsoid, 1)? * unit, number(ellipsoid, 2)?)
        })
        .ok_or("its WKT has no ellipsoid that makes sense")?;
    let meridian = match node.child_node(&["PRIMEM", "PRIMEMERIDIAN"]) {
        None => 0.0,
        Some(meridian) => {
            // WKT 1 is written with degrees here, whatever the unit of the CRS.
            let own = meridian.child_node(&["ANGLEUNIT", "UNIT"]);
            let unit = own.and_then(|unit| number(unit, 1)).unwrap_or(DEGREE);
            number(meridian, 1).ok_or("its WKT has a prime meridian without a longitude")? * unit
        }
    };
    let key = datum_key(written);
    let to_wgs84 = bound
        .or_else(|| of_towgs84(datum))
        .or_else(|| of_table(node))
        .or_else(|| LIKE_WGS84.contains(&&*key).then_some([0.0; 7]));
    Ok(Horizontal {
        ellipsoid,
        meridian,
        datum: key,
        datum_name: String::from_utf8_lossy(written).into_owned(),
        to_wgs84,
        plane,
    })
}

/// Seven numbers in metres, seconds and millionths.
fn seven(numbers: [f64; 7]) -> ToWgs84 {
    let [x, y, z, rx, ry, rz, scale] = numbers;
    let second = DEGREE / 3600.0;
    [x, y, z, rx * second, ry * second, rz * second, scale * 1e-6]
}

/// The `TOWGS84` of a datum of WKT 1, of three or of seven numbers.
fn of_towgs84(datum: &Node<'_>) -> Option<ToWgs84> {
    let node = datum.child_node(&["TOWGS84"])?;
    let mut numbers = [0.0; 7];
    for (index, to) in numbers.iter_mut().enumerate() {
        match number(node, index) {
            Some(value) => *to = value,
            None if index == 3 => break,
            None => return None,
        }
    }
    Some(seven(numbers))
}

/// The way to WGS 84 of the EPSG table for the code of a geographic CRS.
fn of_table(node: &Node<'_>) -> Option<ToWgs84> {
    let root = parse(epsg::wkt_of(node.epsg()?)?.as_bytes()).ok()?;
    if root.is(&["BOUNDCRS"]) {
        return of_bound(&root);
    }
    of_towgs84(root.child_node(&["DATUM"])?)
}

/// The transformation of a `BOUNDCRS` to WGS 84.
fn of_bound(node: &Node<'_>) -> Option<ToWgs84> {
    let target = node.child_node(&["TARGETCRS"])?.nodes().next()?;
    let datum = target.child_node(&["DATUM", "ENSEMBLE"])?;
    if datum_key(datum.scalar(0)?) != "wgs1984" {
        return None;
    }
    let way = node.child_node(&["ABRIDGEDTRANSFORMATION"])?;
    let method = plain(way.child_node(&["METHOD"])?.scalar(0)?);
    let frame = method.starts_with("coordinateframe");
    if !frame && !method.starts_with("positionvector") && !method.starts_with("geocentrictrans") {
        return None;
    }
    let mut numbers = [0.0; 7];
    for parameter in way.nodes().filter(|n| n.is(&["PARAMETER"])) {
        let value = number(parameter, 1)?;
        let unit = |to: f64| {
            let unit = parameter.nodes().find_map(|unit| number(unit, 1));
            // What a WKT writes with the unit of its own is brought to seconds or
            // millionths; the scale of an abridged one stands as a factor.
            unit.map_or(value, |unit| value * unit / to)
        };
        let second = DEGREE / 3600.0;
        let (at, value) = match &*plain(parameter.scalar(0)?) {
            "xaxistranslation" => (0, unit(1.0)),
            "yaxistranslation" => (1, unit(1.0)),
            "zaxistranslation" => (2, unit(1.0)),
            "xaxisrotation" => (3, unit(second)),
            "yaxisrotation" => (4, unit(second)),
            "zaxisrotation" => (5, unit(second)),
            "scaledifference" if (0.5..1.5).contains(&value) => (6, (value - 1.0) * 1e6),
            "scaledifference" => (6, unit(1e-6)),
            _ => return None,
        };
        numbers[at] = match (3..6).contains(&at) && frame {
            true => -value,
            false => value,
        };
    }
    Some(seven(numbers))
}

fn projected(node: &Node<'_>, bound: Option<ToWgs84>) -> Result<Horizontal, String> {
    const BASES: &[&str] = &["GEOGCS", "BASEGEOGCRS", "BASEGEODCRS", "GEOGCRS"];
    let base = node.child_node(BASES).ok_or("its WKT has no base CRS")?;
    let linear = node.linear_unit().map_or(1.0, |unit| unit.factor);
    let angular = angular_unit(base).unwrap_or(DEGREE);
    // WKT 1 has the method and its parameters in the CRS, WKT 2 in a conversion.
    let conversion = node.child_node(&["CONVERSION"]).unwrap_or(node);
    let method = conversion
        .child_node(&["PROJECTION", "METHOD"])
        .and_then(|method| method.scalar(0))
        .ok_or("its WKT has no projection")?;
    // Of the many axes that WKTs name only these count: PROJ gives the others from west to
    // east and from south to north.
    let mut axes = node.nodes().filter(|n| n.is(&["AXIS"]));
    let mut direction = || axes.next().and_then(|axis| axis.scalar(1)).map(plain);
    let axes = match (direction().as_deref(), direction().as_deref()) {
        (Some("south"), Some("west")) => Axes::SouthWest,
        (Some("west"), Some("south")) => Axes::WestSouth,
        _ => Axes::EastNorth,
    };
    let refused = || {
        let name = String::from_utf8_lossy(method).into_owned();
        format!("its projection, `{name}`, is not supported")
    };
    let named = match &*plain(method) {
        "transversemercator" | "gausskruger" | "transversemercatorsouthorientated" => {
            Method::TransverseMercator
        }
        "lambertconformalconic"
        | "lambertconformalconic1sp"
        | "lambertconformalconic2sp"
        | "lambertconicconformal1sp"
        | "lambertconicconformal2sp" => Method::LambertConformal,
        "lambertconformalconic2spbelgium" | "lambertconicconformal2spbelgium" => {
            Method::LambertConformalBelgium
        }
        "albers" | "albersconicequalarea" | "albersequalarea" => Method::Albers,
        "polarstereographic"
        | "polarstereographicvarianta"
        | "polarstereographicvariantb"
        | "stereographicnorthpole"
        | "stereographicsouthpole" => Method::PolarStereographic,
        "mercator" | "mercator1sp" | "mercator2sp" | "mercatorvarianta" | "mercatorvariantb" => {
            Method::Mercator
        }
        "popularvisualisationpseudomercator" | "mercatorauxiliarysphere" => Method::WebMercator,
        "obliquestereographic" | "doublestereographic" => Method::ObliqueStereographic,
        "lambertazimuthalequalarea" => Method::LambertAzimuthal,
        "hotineobliquemercator"
        | "hotineobliquemercatorvarianta"
        | "hotineobliquemercatorazimuthnaturalorigin" => Method::HotineNaturalOrigin,
        "hotineobliquemercatorazimuthcenter" | "hotineobliquemercatorvariantb" => {
            Method::HotineCenter
        }
        "cassinisoldner" | "cassini" => Method::Cassini,
        "krovak" | "krovaknorthorientated" => Method::Krovak,
        "cylindricalequalarea" | "lambertcylindricalequalarea" => Method::CylindricalEqualArea,
        _ => return Err(refused()),
    };
    // GDAL writes web maps as a Mercator with the PROJ string of a sphere.
    let is_web = node.nodes().filter(|n| n.is(&["EXTENSION"])).any(|n| {
        n.scalar(1)
            .is_some_and(|text| text.starts_with(b"+proj=merc +a=6378137 +b=6378137 "))
    });
    let named = match named {
        Method::Mercator if is_web => Method::WebMercator,
        other => other,
    };
    let mut p = Parameters {
        latitude: 0.0,
        longitude: 0.0,
        parallels: [None; 2],
        scale: 1.0,
        azimuth: 0.0,
        rectified: None,
        false_easting: 0.0,
        false_northing: 0.0,
        axes: match &*plain(method) {
            "transversemercatorsouthorientated" => Axes::WestSouth,
            _ => axes,
        },
    };
    for parameter in conversion.nodes().filter(|n| n.is(&["PARAMETER"])) {
        let name = parameter.scalar(0).unwrap_or_default();
        let unknown = || {
            let name = String::from_utf8_lossy(name);
            format!("the parameter `{name}` of its projection is not known or has no value")
        };
        let value = number(parameter, 1).ok_or_else(unknown)?;
        let own = parameter.child_node(&["ANGLEUNIT", "LENGTHUNIT", "SCALEUNIT", "UNIT"]);
        let own = own.and_then(|unit| number(unit, 1));
        let angle = value * own.unwrap_or(angular);
        let length = value * own.unwrap_or(linear);
        match &*plain(name) {
            "latitudeoforigin"
            | "latitudeofcenter"
            | "latitudeofnaturalorigin"
            | "latitudeoffalseorigin"
            | "latitudeofprojectioncentre" => p.latitude = angle,
            "centralmeridian"
            | "longitudeofcenter"
            | "longitudeoforigin"
            | "longitudeofnaturalorigin"
            | "longitudeoffalseorigin"
            | "longitudeofprojectioncentre" => p.longitude = angle,
            "standardparallel1"
            | "pseudostandardparallel1"
            | "latitudeof1ststandardparallel"
            | "latitudeofstandardparallel"
            | "latitudeofpseudostandardparallel" => p.parallels[0] = Some(angle),
            "standardparallel2" | "latitudeof2ndstandardparallel" => p.parallels[1] = Some(angle),
            "scalefactor"
            | "scalefactoratnaturalorigin"
            | "scalefactoratprojectioncentre"
            | "scalefactoroninitialline"
            | "scalefactoronpseudostandardparallel" => p.scale = value * own.unwrap_or(1.0),
            "azimuth"
            | "azimuthofinitialline"
            | "azimuthatprojectioncentre"
            | "colatitudeofconeaxis" => p.azimuth = angle,
            "rectifiedgridangle" | "anglefromrectifiedtoskewgrid" => p.rectified = Some(angle),
            "falseeasting" | "eastingatfalseorigin" | "eastingatprojectioncentre" => {
                p.false_easting = length
            }
            "falsenorthing" | "northingatfalseorigin" | "northingatprojectioncentre" => {
                p.false_northing = length
            }
            // ESRI's name for which sphere a web map has: that of the major axis.
            "auxiliaryspheretype" if value == 0.0 => {}
            _ => return Err(unknown()),
        }
    }
    let mut crs = geodetic(base, bound, Plane::Angles(angular))?;
    let on = match named {
        // On the sphere of its major axis, with the latitudes of the ellipsoid.
        Method::WebMercator => Ellipsoid::new(crs.ellipsoid.a, 0.0).unwrap_or(crs.ellipsoid),
        _ => crs.ellipsoid,
    };
    let projection = Projection::new(named, on, &p)
        .ok_or_else(|| "its projection has parameters that make no sense".to_owned())?;
    crs.plane = Plane::Projected(Box::new(projection), linear);
    Ok(crs)
}
