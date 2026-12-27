//! From the coordinates of one horizontal CRS to those of another.

use std::fmt;

use super::definition::{Horizontal, Plane, ToWgs84, horizontal};
use super::projection::Ellipsoid;
use super::{Crs, CrsSource, epsg};

/// How the datum changes on the way.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// It is the same, or both have the same coordinates.
    None,
    /// The two are taken for the same, as PROJ does, though they lie up to some metres
    /// apart: NAD83 and WGS 84, for one.
    Ignored {
        /// The name of the one the coordinates are in.
        from: String,
        /// The name of the other.
        to: String,
    },
    /// By the three or seven parameters of each to WGS 84, which are right to some metres.
    Parameters {
        /// The name of the one the coordinates are in.
        from: String,
        /// The name of the other.
        to: String,
    },
}

/// Why there is no way from one CRS to another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoTransform {
    /// Nothing can be computed with the CRS of the points.
    From(String),
    /// Nothing can be computed with the other.
    To(String),
    /// No way between these two datums is known.
    Datums(String, String),
}

impl fmt::Display for NoTransform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::From(why) => write!(f, "the CRS of the points cannot be used: {why}"),
            Self::To(why) => write!(f, "the target CRS cannot be used: {why}"),
            Self::Datums(from, to) => write!(
                f,
                "no way is known from the datum `{from}` to `{to}`: it needs a grid, and \
                 lasrust has none"
            ),
        }
    }
}

impl std::error::Error for NoTransform {}

/// The way from the coordinates of one CRS to those of another, always with the longitude
/// or the easting first, whatever the CRS says of the order. It computes and keeps nothing,
/// so that all threads can use one.
#[derive(Clone, Debug, PartialEq)]
pub struct Transform {
    from: Horizontal,
    to: Horizontal,
    /// The parameters of both datums, when the way goes by WGS 84.
    by_wgs84: Option<[ToWgs84; 2]>,
    change: Change,
    /// Whether both have the same coordinates.
    is_same: bool,
}

/// The horizontal part of a CRS. One known by two codes has no WKT of both, but the table has
/// that of the horizontal one.
fn definition(crs: &Crs) -> Result<Horizontal, String> {
    let of_table = || crs.info().horizontal.and_then(epsg::wkt_of);
    match crs.wkt().or_else(|| of_table().map(str::as_bytes)) {
        Some(wkt) => horizontal(wkt),
        None => Err(match crs.source() {
            CrsSource::GeoKeys(_) => "its GeoTIFF keys have no EPSG code of the table".into(),
            _ => "its EPSG code is not in the table of lasrust".into(),
        }),
    }
}

impl Transform {
    /// The way from one CRS to another, of which only the horizontal parts count.
    ///
    /// # Errors
    ///
    /// A CRS without a WKT, one whose projection is not supported, and two datums between
    /// which no way is known.
    pub fn new(from: &Crs, to: &Crs) -> Result<Self, NoTransform> {
        let from = definition(from).map_err(NoTransform::From)?;
        let to = definition(to).map_err(NoTransform::To)?;
        let names = || (from.datum_name.clone(), to.datum_name.clone());
        let near = |a: f64, b: f64| (a - b).abs() <= 1e-9 * a.abs().max(b.abs());
        let same_ellipsoid = near(from.ellipsoid.a, to.ellipsoid.a)
            && (from.ellipsoid.e2 - to.ellipsoid.e2).abs() < 1e-9;
        let (by_wgs84, change) = if from.datum == to.datum && same_ellipsoid {
            (None, Change::None)
        } else {
            let (Some(first), Some(second)) = (from.to_wgs84, to.to_wgs84) else {
                let (from, to) = names();
                return Err(NoTransform::Datums(from, to));
            };
            let (from, to) = names();
            // Ellipsoids that differ by a tenth of a millimetre, such as GRS 80 and WGS 84,
            // keep their latitudes, as with PROJ.
            match same_ellipsoid && first == [0.0; 7] && second == [0.0; 7] {
                true => (None, Change::Ignored { from, to }),
                false => (Some([first, second]), Change::Parameters { from, to }),
            }
        };
        Ok(Self {
            is_same: by_wgs84.is_none()
                && from.plane == to.plane
                && from.meridian == to.meridian
                && same_ellipsoid,
            from,
            to,
            by_wgs84,
            change,
        })
    }

    /// How the datum changes.
    pub fn change(&self) -> &Change {
        &self.change
    }

    /// Whether every place keeps its coordinates.
    pub fn is_identity(&self) -> bool {
        self.is_same
    }

    /// Whether the coordinates on the other side are angles.
    pub fn is_to_angles(&self) -> bool {
        matches!(self.to.plane, Plane::Angles(_))
    }

    /// Whether the coordinates on this side are angles.
    pub fn is_from_angles(&self) -> bool {
        matches!(self.from.plane, Plane::Angles(_))
    }

    /// The way back.
    #[must_use]
    pub fn reversed(&self) -> Self {
        Self {
            from: self.to.clone(),
            to: self.from.clone(),
            by_wgs84: self.by_wgs84.map(|[first, second]| [second, first]),
            change: match self.change.clone() {
                Change::None => Change::None,
                Change::Ignored { from, to } => Change::Ignored { from: to, to: from },
                Change::Parameters { from, to } => Change::Parameters { from: to, to: from },
            },
            is_same: self.is_same,
        }
    }

    /// The coordinates of a place in the other CRS, `None` for a place that has none there.
    pub fn at(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        if self.is_same {
            return (x.is_finite() && y.is_finite()).then_some((x, y));
        }
        let (longitude, latitude) = self.from.plane.angles(x, y)?;
        let mut place = (longitude + self.from.meridian, latitude);
        if let Some([first, second]) = &self.by_wgs84 {
            let here = geocentric(&self.from.ellipsoid, place);
            let there = without(second, with(first, here));
            place = geodetic(&self.to.ellipsoid, there)?;
        }
        let longitude = place.0 - self.to.meridian;
        self.to.plane.coordinates(longitude, place.1)
    }
}

impl Plane {
    /// The longitude and the latitude of a place, in radians.
    fn angles(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        match self {
            Self::Angles(unit) => {
                let (longitude, latitude) = (x * unit, y * unit);
                // Twice around is no longitude any more.
                let is_place = longitude.abs() <= 4.0 * std::f64::consts::PI
                    && latitude.abs() <= std::f64::consts::FRAC_PI_2 + 1e-12;
                is_place.then_some((longitude, latitude))
            }
            Self::Projected(projection, unit) => projection.inverse(x * unit, y * unit),
        }
    }

    fn coordinates(&self, longitude: f64, latitude: f64) -> Option<(f64, f64)> {
        match self {
            Self::Angles(unit) => {
                let longitude = super::projection::turned(longitude);
                Some((longitude / unit, latitude / unit))
            }
            Self::Projected(projection, unit) => {
                let (x, y) = projection.forward(longitude, latitude)?;
                Some((x / unit, y / unit))
            }
        }
    }
}

/// The geocentric coordinates of a place on an ellipsoid, at height 0: the heights stay as
/// they are, and what they change here is far below a millimetre for each kilometre.
fn geocentric(on: &Ellipsoid, (longitude, latitude): (f64, f64)) -> [f64; 3] {
    let (sine, cosine) = latitude.sin_cos();
    let radius = on.a / (1.0 - on.e2 * sine * sine).sqrt();
    [
        radius * cosine * longitude.cos(),
        radius * cosine * longitude.sin(),
        radius * (1.0 - on.e2) * sine,
    ]
}

/// The longitude and the latitude of a place near an ellipsoid.
fn geodetic(on: &Ellipsoid, [x, y, z]: [f64; 3]) -> Option<(f64, f64)> {
    let across = x.hypot(y);
    let mut latitude = z.atan2(across * (1.0 - on.e2));
    for _ in 0..10 {
        let sine = latitude.sin();
        let radius = on.a / (1.0 - on.e2 * sine * sine).sqrt();
        let next = (z + on.e2 * radius * sine).atan2(across);
        let is_there = (next - latitude).abs() < 1e-15;
        latitude = next;
        if is_there {
            break;
        }
    }
    latitude.is_finite().then(|| (y.atan2(x), latitude))
}

/// The turn of a small rotation of position vectors.
fn turn([rx, ry, rz]: [f64; 3], [x, y, z]: [f64; 3]) -> [f64; 3] {
    [
        x - rz * y + ry * z,
        rz * x + y - rx * z,
        -ry * x + rx * y + z,
    ]
}

/// Coordinates of a datum in WGS 84.
fn with([dx, dy, dz, rx, ry, rz, scale]: &ToWgs84, place: [f64; 3]) -> [f64; 3] {
    let [x, y, z] = turn([*rx, *ry, *rz], place).map(|v| v * (1.0 + scale));
    [x + dx, y + dy, z + dz]
}

/// Coordinates of WGS 84 in a datum, by the matrix turned over, as PROJ does.
fn without([dx, dy, dz, rx, ry, rz, scale]: &ToWgs84, [x, y, z]: [f64; 3]) -> [f64; 3] {
    let place = [x - dx, y - dy, z - dz].map(|v| v / (1.0 + scale));
    turn([-rx, -ry, -rz], place)
}
