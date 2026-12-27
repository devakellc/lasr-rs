//! Map projections: from longitude and latitude on an ellipsoid to a plane, and back.
//!
//! The formulas are those of the IOGP Guidance Note 7-2, written with the isometric
//! latitude, for which the forms are shorter and exact near the poles. The transverse
//! Mercator is the series of Krüger to the sixth order, and the conversion of the conformal
//! latitude the iteration of Newton, both after C. F. F. Karney, "Transverse Mercator with
//! an accuracy of a few nanometers", Journal of Geodesy 85 (2011).

use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};

/// An ellipsoid, or a sphere.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Ellipsoid {
    /// The semi-major axis, in metres.
    pub a: f64,
    /// The square of the eccentricity, 0 for a sphere.
    pub e2: f64,
}

impl Ellipsoid {
    /// That with this inverse flattening, 0 for a sphere.
    pub fn new(a: f64, inverse_flattening: f64) -> Option<Self> {
        let f = match inverse_flattening {
            0.0 => 0.0,
            inverse => 1.0 / inverse,
        };
        let is_one = a.is_finite() && a > 0.0 && (0.0..0.1).contains(&f);
        is_one.then_some(Self {
            a,
            e2: f * (2.0 - f),
        })
    }

    fn e(&self) -> f64 {
        self.e2.sqrt()
    }

    /// e · atanh(e · x), which is 0 on a sphere.
    fn e_atanh(&self, x: f64) -> f64 {
        self.e() * (self.e() * x).atanh()
    }

    /// The isometric latitude.
    fn isometric(&self, latitude: f64) -> f64 {
        latitude.tan().asinh() - self.e_atanh(latitude.sin())
    }

    /// The latitude of the tangent of a conformal latitude.
    fn of_conformal_tangent(&self, conformal: f64) -> f64 {
        let left = 1.0 - self.e2;
        if !conformal.is_finite() || conformal.abs() > 1e12 {
            return FRAC_PI_2.copysign(conformal);
        }
        let mut tangent = conformal / left;
        for _ in 0..8 {
            let length = 1f64.hypot(tangent);
            let sigma = self.e_atanh(tangent / length).sinh();
            let reached = tangent * 1f64.hypot(sigma) - sigma * length;
            let step = (conformal - reached) / 1f64.hypot(reached)
                * (1.0 + left * tangent * tangent)
                / (left * length);
            tangent += step;
            if step.abs() <= 1e-15 * tangent.abs().max(1.0) {
                break;
            }
        }
        tangent.atan()
    }

    fn of_isometric(&self, isometric: f64) -> f64 {
        self.of_conformal_tangent(isometric.sinh())
    }

    /// The radius of the parallel over the semi-major axis.
    fn parallel(&self, latitude: f64) -> f64 {
        latitude.cos() / (1.0 - self.e2 * latitude.sin().powi(2)).sqrt()
    }

    /// Twice the area between the equator and a latitude, per radian, over a².
    fn authalic(&self, latitude: f64) -> f64 {
        let sine = latitude.sin();
        let of_e = match self.e2 {
            0.0 => sine,
            e2 => self.e_atanh(sine) / e2,
        };
        (1.0 - self.e2) * (sine / (1.0 - self.e2 * sine * sine) + of_e)
    }

    fn of_authalic(&self, authalic: f64) -> Option<f64> {
        let all = self.authalic(FRAC_PI_2);
        let sine = authalic / all;
        // What rounding makes of the pole.
        if sine.abs() > 1.0 + 1e-9 || sine.is_nan() {
            return None;
        }
        if sine.abs() >= 1.0 {
            return Some(FRAC_PI_2.copysign(sine));
        }
        let mut latitude = sine.asin();
        for _ in 0..30 {
            let of = 1.0 - self.e2 * latitude.sin().powi(2);
            let step = (authalic - self.authalic(latitude)) * of * of
                / (2.0 * (1.0 - self.e2) * latitude.cos());
            if !step.is_finite() {
                break;
            }
            latitude = (latitude + step).clamp(-FRAC_PI_2, FRAC_PI_2);
            if step.abs() < 1e-14 {
                break;
            }
        }
        Some(latitude)
    }

    /// The length of the meridian from the equator, over a.
    fn meridian(&self, latitude: f64) -> f64 {
        let [e2, e4, e6] = [self.e2, self.e2.powi(2), self.e2.powi(3)];
        let e8 = e4 * e4;
        (1.0 - e2 / 4.0 - 3.0 * e4 / 64.0 - 5.0 * e6 / 256.0 - 175.0 * e8 / 16384.0) * latitude
            - (3.0 * e2 / 8.0 + 3.0 * e4 / 32.0 + 45.0 * e6 / 1024.0 + 105.0 * e8 / 4096.0)
                * (2.0 * latitude).sin()
            + (15.0 * e4 / 256.0 + 45.0 * e6 / 1024.0 + 525.0 * e8 / 16384.0)
                * (4.0 * latitude).sin()
            - (35.0 * e6 / 3072.0 + 175.0 * e8 / 12288.0) * (6.0 * latitude).sin()
            + 315.0 * e8 / 131_072.0 * (8.0 * latitude).sin()
    }
}

/// What a projection is told, in radians and, for lengths, in metres. What a method does not
/// have is 0, and the scale 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Parameters {
    pub latitude: f64,
    pub longitude: f64,
    /// The standard parallels.
    pub parallels: [Option<f64>; 2],
    pub scale: f64,
    /// Of the line of an oblique projection, or the angle between the axes of a Krovak.
    pub azimuth: f64,
    /// From the skew to the rectified grid.
    pub rectified: Option<f64>,
    pub false_easting: f64,
    pub false_northing: f64,
    pub axes: Axes,
}

/// The methods that are known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Method {
    TransverseMercator,
    LambertConformal,
    /// That of Belgium, turned by 29.2985 seconds.
    LambertConformalBelgium,
    Albers,
    PolarStereographic,
    Mercator,
    /// That of web maps: the latitudes of the ellipsoid on a sphere.
    WebMercator,
    ObliqueStereographic,
    LambertAzimuthal,
    /// Whose false origin is where the line meets the equator.
    HotineNaturalOrigin,
    /// Whose false origin is the centre.
    HotineCenter,
    Cassini,
    Krovak,
    CylindricalEqualArea,
}

/// A projection, ready to compute.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Projection {
    ellipsoid: Ellipsoid,
    longitude: f64,
    false_easting: f64,
    false_northing: f64,
    axes: Axes,
    form: Form,
}

/// Where the first and the second axis go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Axes {
    EastNorth,
    WestSouth,
    SouthWest,
}

#[derive(Clone, Debug, PartialEq)]
enum Form {
    Transverse {
        /// The radius of the rectifying sphere times the scale.
        radius: f64,
        /// The northing of the origin.
        origin: f64,
        to: [f64; 6],
        from: [f64; 6],
    },
    Cone {
        n: f64,
        /// ρ is `size · exp(−n · ψ)`.
        size: f64,
        origin: f64,
        turn: f64,
    },
    AlbersCone {
        n: f64,
        c: f64,
        origin: f64,
    },
    Polar {
        /// 1 at the north pole, −1 at the south pole.
        side: f64,
        size: f64,
    },
    Mercator {
        size: f64,
        /// On a sphere.
        web: bool,
    },
    Stereographic {
        n: f64,
        /// Half the logarithm of c.
        shift: f64,
        /// The conformal latitude of the origin.
        origin: f64,
        /// Twice the radius of the sphere times the scale.
        size: f64,
    },
    Azimuthal {
        /// The authalic latitude of the origin.
        origin: f64,
        radius: f64,
        d: f64,
    },
    AzimuthalPolar {
        side: f64,
    },
    Oblique(Oblique),
    Cassini {
        origin: f64,
    },
    Krovak(Krovak),
    EqualArea {
        scale: f64,
    },
}

#[derive(Clone, Debug, PartialEq)]
struct Oblique {
    a: f64,
    b: f64,
    /// The logarithm of H.
    h: f64,
    /// From the central longitude to that where the line meets the equator.
    start: f64,
    skew: f64,
    rectified: f64,
    center: f64,
}

/// 30° 17' 17.30311", the angle of the only Krovak in use.
const AXIS_OF_KROVAK: f64 = 0.5286277629901536;

#[derive(Clone, Debug, PartialEq)]
struct Krovak {
    b: f64,
    shift: f64,
    /// The colatitude of the axis of the cone.
    axis: f64,
    n: f64,
    /// r is `size · tan(45° + T/2)^−n`.
    size: f64,
}

/// Whether a latitude is that of a pole.
fn is_pole(latitude: f64) -> bool {
    (latitude.abs() - FRAC_PI_2).abs() < 1e-9
}

/// An angle between −π and π.
pub(super) fn turned(angle: f64) -> f64 {
    match angle.abs() <= PI {
        true => angle,
        false => angle - (2.0 * PI) * (angle / (2.0 * PI)).round(),
    }
}

impl Projection {
    /// `None` when these parameters are none of the method.
    pub fn new(method: Method, on: Ellipsoid, p: &Parameters) -> Option<Self> {
        let sizes = [p.scale, p.false_easting, p.false_northing, p.longitude];
        let angles = [p.latitude, p.azimuth, p.rectified.unwrap_or(0.0)];
        let latitudes = [Some(p.latitude), p.parallels[0], p.parallels[1]];
        let of_earth = |latitude: f64| latitude.abs() <= FRAC_PI_2 + 1e-9;
        if !sizes.iter().chain(&angles).all(|v| v.is_finite())
            || !latitudes.into_iter().flatten().all(of_earth)
            || p.scale <= 0.0
        {
            return None;
        }
        // A pole in degrees can come out a bit beyond it.
        let on_earth = |latitude: f64| latitude.clamp(-FRAC_PI_2, FRAC_PI_2);
        let p = &Parameters {
            latitude: on_earth(p.latitude),
            parallels: p.parallels.map(|parallel| parallel.map(on_earth)),
            ..*p
        };
        let first = p.parallels[0];
        let form = match method {
            Method::TransverseMercator => Form::transverse(on, p),
            Method::LambertConformal => Form::cone(on, p, 0.0)?,
            // 29.2985 seconds.
            Method::LambertConformalBelgium => {
                Form::cone(on, p, (29.2985f64 / 3600.0).to_radians())?
            }
            Method::Albers => Form::albers(on, p)?,
            Method::PolarStereographic => Form::polar(on, p)?,
            Method::Mercator => {
                if p.latitude != 0.0 {
                    return None;
                }
                let of_parallel = first.map_or(1.0, |parallel| on.parallel(parallel));
                Form::Mercator {
                    size: on.a * p.scale * of_parallel,
                    web: false,
                }
            }
            Method::WebMercator => Form::Mercator {
                size: on.a * p.scale,
                web: true,
            },
            Method::ObliqueStereographic => Form::stereographic(on, p)?,
            Method::LambertAzimuthal => match is_pole(p.latitude) {
                true => Form::AzimuthalPolar {
                    side: p.latitude.signum(),
                },
                false => {
                    let all = on.authalic(FRAC_PI_2);
                    let origin = (on.authalic(p.latitude) / all).asin();
                    let radius = on.a * (all / 2.0).sqrt();
                    let d = on.a * on.parallel(p.latitude) / (radius * origin.cos());
                    Form::Azimuthal { origin, radius, d }
                }
            },
            Method::HotineNaturalOrigin => Form::Oblique(Oblique::new(on, p, false)?),
            Method::HotineCenter => Form::Oblique(Oblique::new(on, p, true)?),
            Method::Cassini => Form::Cassini {
                origin: on.meridian(p.latitude),
            },
            Method::Krovak => Form::Krovak(Krovak::new(on, p)?),
            Method::CylindricalEqualArea => {
                let scale = first.map_or(p.scale, |parallel| on.parallel(parallel));
                if scale < 1e-9 {
                    return None;
                }
                Form::EqualArea { scale }
            }
        };
        Some(Self {
            ellipsoid: on,
            longitude: p.longitude,
            false_easting: p.false_easting,
            false_northing: p.false_northing,
            axes: p.axes,
            form,
        })
    }

    /// The place on the plane of a longitude and a latitude in radians, in metres. `None`
    /// for one that the projection does not reach.
    pub fn forward(&self, longitude: f64, latitude: f64) -> Option<(f64, f64)> {
        let on = &self.ellipsoid;
        // NaN is no latitude either.
        if !(0.0..=FRAC_PI_2 + 1e-12).contains(&latitude.abs()) || !longitude.is_finite() {
            return None;
        }
        let latitude = latitude.clamp(-FRAC_PI_2, FRAC_PI_2);
        let from = turned(longitude - self.longitude);
        let (x, y) = match &self.form {
            Form::Transverse {
                radius, origin, to, ..
            } => {
                let conformal = on.isometric(latitude).sinh();
                let xi = conformal.atan2(from.cos());
                let eta = (from.sin() / conformal.hypot(from.cos())).asinh();
                // Where the series no longer holds.
                if !(0.0..=2.623_395_162_778).contains(&eta.abs()) {
                    return None;
                }
                let (more_xi, more_eta) = series(to, xi, eta);
                (radius * (eta + more_eta), radius * (xi + more_xi) - origin)
            }
            Form::Cone {
                n,
                size,
                origin,
                turn,
            } => {
                let radius = size * (-n * on.isometric(latitude)).exp();
                let angle = n * from - turn;
                (radius * angle.sin(), origin - radius * angle.cos())
            }
            Form::AlbersCone { n, c, origin } => {
                let of = c - n * on.authalic(latitude);
                let radius = on.a * of.max(0.0).sqrt() / n;
                let angle = n * from;
                (radius * angle.sin(), origin - radius * angle.cos())
            }
            Form::Polar { side, size } => {
                let radius = size * (-on.isometric(side * latitude)).exp();
                (radius * from.sin(), -side * radius * from.cos())
            }
            Form::Mercator { size, web } => {
                let y = match web {
                    true => latitude.tan().asinh(),
                    false => on.isometric(latitude),
                };
                // The poles are at no place.
                if is_pole(latitude) {
                    return None;
                }
                (size * from, size * y)
            }
            Form::Stereographic {
                n,
                shift,
                origin,
                size,
            } => {
                let sine = (n * on.isometric(latitude) + shift).tanh();
                let cosine = (1.0 - sine * sine).max(0.0).sqrt();
                let angle = n * from;
                let of = 1.0 + sine * origin.sin() + cosine * origin.cos() * angle.cos();
                if of < 1e-9 {
                    return None;
                }
                let north = sine * origin.cos() - cosine * origin.sin() * angle.cos();
                (size * cosine * angle.sin() / of, size * north / of)
            }
            Form::Azimuthal { origin, radius, d } => {
                let all = on.authalic(FRAC_PI_2);
                let beta = (on.authalic(latitude) / all).clamp(-1.0, 1.0).asin();
                let of = 1.0 + origin.sin() * beta.sin() + origin.cos() * beta.cos() * from.cos();
                if of < 1e-9 {
                    return None;
                }
                let b = radius * (2.0 / of).sqrt();
                let north = origin.cos() * beta.sin() - origin.sin() * beta.cos() * from.cos();
                (b * d * beta.cos() * from.sin(), b / d * north)
            }
            Form::AzimuthalPolar { side } => {
                let left = on.authalic(FRAC_PI_2) - side * on.authalic(latitude);
                let radius = on.a * left.max(0.0).sqrt();
                (radius * from.sin(), -side * radius * from.cos())
            }
            Form::Oblique(oblique) => oblique.forward(on, from, latitude)?,
            Form::Cassini { origin } => cassini(on, from, latitude, *origin)?,
            Form::Krovak(krovak) => krovak.forward(on, from, latitude)?,
            Form::EqualArea { scale } => (
                on.a * scale * from,
                on.a * on.authalic(latitude) / (2.0 * scale),
            ),
        };
        let (x, y) = match self.axes {
            Axes::EastNorth => (self.false_easting + x, self.false_northing + y),
            Axes::WestSouth => (self.false_easting - x, self.false_northing - y),
            Axes::SouthWest => (self.false_northing - y, self.false_easting - x),
        };
        (x.is_finite() && y.is_finite()).then_some((x, y))
    }

    /// The longitude and the latitude, in radians, of a place on the plane in metres.
    pub fn inverse(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let on = &self.ellipsoid;
        let (x, y) = match self.axes {
            Axes::EastNorth => (x - self.false_easting, y - self.false_northing),
            Axes::WestSouth => (self.false_easting - x, self.false_northing - y),
            Axes::SouthWest => (self.false_easting - y, self.false_northing - x),
        };
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let (from, latitude) = match &self.form {
            Form::Transverse {
                radius,
                origin,
                from,
                ..
            } => {
                let (xi, eta) = ((y + origin) / radius, x / radius);
                if eta.abs() > 2.623_395_162_778 {
                    return None;
                }
                let (more_xi, more_eta) = series(from, xi, eta);
                let (xi, eta) = (xi - more_xi, eta - more_eta);
                let conformal = xi.sin() / eta.sinh().hypot(xi.cos());
                let from = eta.sinh().atan2(xi.cos());
                (from, on.of_conformal_tangent(conformal))
            }
            Form::Cone {
                n,
                size,
                origin,
                turn,
            } => {
                let up = origin - y;
                let radius = x.hypot(up).copysign(*n);
                if radius == 0.0 {
                    (0.0, FRAC_PI_2.copysign(*n))
                } else {
                    let angle = (x * n.signum()).atan2(up * n.signum());
                    let isometric = -(radius / size).ln() / n;
                    ((angle + turn) / n, on.of_isometric(isometric))
                }
            }
            Form::AlbersCone { n, c, origin } => {
                let up = origin - y;
                let radius = x.hypot(up) * n / on.a;
                let angle = (x * n.signum()).atan2(up * n.signum());
                (angle / n, on.of_authalic((c - radius * radius) / n)?)
            }
            Form::Polar { side, size } => {
                let radius = x.hypot(y);
                match radius == 0.0 {
                    true => (0.0, side * FRAC_PI_2),
                    false => {
                        let latitude = side * on.of_isometric(-(radius / size).ln());
                        (x.atan2(-side * y), latitude)
                    }
                }
            }
            Form::Mercator { size, web } => {
                let y = y / size;
                let latitude = match web {
                    true => y.sinh().atan(),
                    false => on.of_isometric(y),
                };
                (x / size, latitude)
            }
            Form::Stereographic {
                n,
                shift,
                origin,
                size,
            } => {
                let radius = x.hypot(y);
                if radius == 0.0 {
                    let isometric = (origin.sin().atanh() - shift) / n;
                    (0.0, on.of_isometric(isometric))
                } else {
                    let c = 2.0 * (radius / size).atan();
                    let sine = c.cos() * origin.sin() + y * c.sin() * origin.cos() / radius;
                    let up = radius * origin.cos() * c.cos() - y * origin.sin() * c.sin();
                    let angle = (x * c.sin()).atan2(up);
                    let isometric = (sine.clamp(-1.0, 1.0).atanh() - shift) / n;
                    (angle / n, on.of_isometric(isometric))
                }
            }
            Form::Azimuthal { origin, radius, d } => {
                let (x, y) = (x / d, y * d);
                let rho = x.hypot(y);
                if rho == 0.0 {
                    let all = on.authalic(FRAC_PI_2);
                    (0.0, on.of_authalic(origin.sin() * all)?)
                } else {
                    let half = rho / (2.0 * radius);
                    if half > 1.0 {
                        return None;
                    }
                    let c = 2.0 * half.asin();
                    let sine = c.cos() * origin.sin() + y * c.sin() * origin.cos() / rho;
                    let up = rho * origin.cos() * c.cos() - y * origin.sin() * c.sin();
                    let latitude = on.of_authalic(sine * on.authalic(FRAC_PI_2))?;
                    ((x * c.sin()).atan2(up), latitude)
                }
            }
            Form::AzimuthalPolar { side } => {
                let radius = x.hypot(y) / on.a;
                let left = on.authalic(FRAC_PI_2) - radius * radius;
                (x.atan2(-side * y), side * on.of_authalic(left)?)
            }
            Form::Oblique(oblique) => oblique.inverse(on, x, y)?,
            Form::Cassini { origin } => of_cassini(on, x, y, *origin)?,
            Form::Krovak(krovak) => krovak.inverse(on, x, y)?,
            Form::EqualArea { scale } => {
                (x / (on.a * scale), on.of_authalic(2.0 * scale * y / on.a)?)
            }
        };
        // More than once around is a place that no longitude has.
        let is_place = from.abs() <= PI + 1e-9 && latitude.is_finite();
        is_place.then(|| (turned(from + self.longitude), latitude))
    }
}

/// The terms of Krüger, for both directions.
fn series(terms: &[f64; 6], xi: f64, eta: f64) -> (f64, f64) {
    let mut sum = (0.0, 0.0);
    for (term, j) in terms.iter().zip([2.0, 4.0, 6.0, 8.0, 10.0, 12.0]) {
        sum.0 += term * (j * xi).sin() * (j * eta).cosh();
        sum.1 += term * (j * xi).cos() * (j * eta).sinh();
    }
    sum
}

impl Form {
    fn transverse(on: Ellipsoid, p: &Parameters) -> Self {
        let root = (1.0 - on.e2).sqrt();
        let n = (1.0 - root) / (1.0 + root);
        let power = |k: i32| n.powi(k);
        let radius = on.a / (1.0 + n) * (1.0 + power(2) / 4.0 + power(4) / 64.0 + power(6) / 256.0);
        let sum = |terms: &[f64], first: i32| {
            let powers = terms.iter().zip(first..);
            powers.map(|(term, k)| term * power(k)).sum::<f64>()
        };
        let to = [
            sum(
                &[
                    1.0 / 2.0,
                    -2.0 / 3.0,
                    5.0 / 16.0,
                    41.0 / 180.0,
                    -127.0 / 288.0,
                    7891.0 / 37800.0,
                ],
                1,
            ),
            sum(
                &[
                    13.0 / 48.0,
                    -3.0 / 5.0,
                    557.0 / 1440.0,
                    281.0 / 630.0,
                    -1_983_433.0 / 1_935_360.0,
                ],
                2,
            ),
            sum(
                &[
                    61.0 / 240.0,
                    -103.0 / 140.0,
                    15061.0 / 26880.0,
                    167_603.0 / 181_440.0,
                ],
                3,
            ),
            sum(
                &[
                    49561.0 / 161_280.0,
                    -179.0 / 168.0,
                    6_601_661.0 / 7_257_600.0,
                ],
                4,
            ),
            sum(&[34729.0 / 80640.0, -3_418_889.0 / 1_995_840.0], 5),
            sum(&[212_378_941.0 / 319_334_400.0], 6),
        ];
        let from = [
            sum(
                &[
                    1.0 / 2.0,
                    -2.0 / 3.0,
                    37.0 / 96.0,
                    -1.0 / 360.0,
                    -81.0 / 512.0,
                    96199.0 / 604_800.0,
                ],
                1,
            ),
            sum(
                &[
                    1.0 / 48.0,
                    1.0 / 15.0,
                    -437.0 / 1440.0,
                    46.0 / 105.0,
                    -1_118_711.0 / 3_870_720.0,
                ],
                2,
            ),
            sum(
                &[
                    17.0 / 480.0,
                    -37.0 / 840.0,
                    -209.0 / 4480.0,
                    5569.0 / 90720.0,
                ],
                3,
            ),
            sum(
                &[4397.0 / 161_280.0, -11.0 / 504.0, -830_251.0 / 7_257_600.0],
                4,
            ),
            sum(&[4583.0 / 161_280.0, -108_847.0 / 3_991_680.0], 5),
            sum(&[20_648_693.0 / 638_668_800.0], 6),
        ];
        let conformal = on.isometric(p.latitude).sinh().atan();
        let radius = radius * p.scale;
        Self::Transverse {
            radius,
            origin: radius * (conformal + series(&to, conformal, 0.0).0),
            to,
            from,
        }
    }

    fn cone(on: Ellipsoid, p: &Parameters, turn: f64) -> Option<Self> {
        let first = p.parallels[0].unwrap_or(p.latitude);
        let second = p.parallels[1].unwrap_or(first);
        if is_pole(first) || is_pole(second) {
            return None;
        }
        let [t1, t2] = [first, second].map(|latitude| on.isometric(latitude));
        let n = match (first - second).abs() < 1e-10 {
            true => first.sin(),
            false => (on.parallel(first) / on.parallel(second)).ln() / (t2 - t1),
        };
        // Parallels at both sides of the equator make a cylinder.
        if n.abs() < 1e-9 {
            return None;
        }
        let size = on.a * p.scale * on.parallel(first) / n * (n * t1).exp();
        let origin = match is_pole(p.latitude) {
            true if p.latitude * n > 0.0 => 0.0,
            true => return None,
            false => size * (-n * on.isometric(p.latitude)).exp(),
        };
        Some(Self::Cone {
            n,
            size,
            origin,
            turn,
        })
    }

    fn albers(on: Ellipsoid, p: &Parameters) -> Option<Self> {
        let first = p.parallels[0]?;
        let second = p.parallels[1].unwrap_or(first);
        let [m1, m2] = [first, second].map(|latitude| on.parallel(latitude).powi(2));
        let [q1, q2] = [first, second].map(|latitude| on.authalic(latitude));
        let n = match (first - second).abs() < 1e-10 {
            true => first.sin(),
            false => (m1 - m2) / (q2 - q1),
        };
        if n.abs() < 1e-9 {
            return None;
        }
        let c = m1 + n * q1;
        let of = (c - n * on.authalic(p.latitude)).max(0.0);
        Some(Self::AlbersCone {
            n,
            c,
            origin: on.a * of.sqrt() / n,
        })
    }

    fn polar(on: Ellipsoid, p: &Parameters) -> Option<Self> {
        // The parallel that is true to scale, or the pole and its scale.
        let of = p.parallels[0].unwrap_or(p.latitude);
        let side = match p.latitude == 0.0 {
            true => of.signum(),
            false => p.latitude.signum(),
        };
        if of == 0.0 || of * side < 0.0 {
            return None;
        }
        let size = match is_pole(of) {
            true => {
                let e = on.e();
                let both = ((1.0 + e).powf(1.0 + e) * (1.0 - e).powf(1.0 - e)).sqrt();
                2.0 * on.a * p.scale / both
            }
            false => on.a * p.scale * on.parallel(of) * on.isometric(of.abs()).exp(),
        };
        Some(Self::Polar { side, size })
    }

    fn stereographic(on: Ellipsoid, p: &Parameters) -> Option<Self> {
        if is_pole(p.latitude) {
            return None;
        }
        let sine = p.latitude.sin();
        let of = 1.0 - on.e2 * sine * sine;
        let radius = on.a * (1.0 - on.e2).sqrt() / of;
        let n = (1.0 + on.e2 * p.latitude.cos().powi(4) / (1.0 - on.e2)).sqrt();
        let isometric = n * on.isometric(p.latitude);
        let first = isometric.tanh();
        let c = (n + sine) * (1.0 - first) / ((n - sine) * (1.0 + first));
        let shift = c.ln() / 2.0;
        Some(Self::Stereographic {
            n,
            shift,
            origin: (isometric + shift).tanh().asin(),
            size: 2.0 * radius * p.scale,
        })
    }
}

impl Oblique {
    fn new(on: Ellipsoid, p: &Parameters, at_center: bool) -> Option<Self> {
        let latitude = p.latitude;
        if is_pole(latitude) || latitude == 0.0 || p.azimuth.cos() < -1e-12 {
            return None;
        }
        let side = latitude.signum();
        let b = (1.0 + on.e2 * latitude.cos().powi(4) / (1.0 - on.e2)).sqrt();
        let of = 1.0 - on.e2 * latitude.sin().powi(2);
        let a = on.a * b * p.scale * (1.0 - on.e2).sqrt() / of;
        let d = (b * (1.0 - on.e2).sqrt() / (latitude.cos() * of.sqrt())).max(1.0);
        let root = (d * d - 1.0).sqrt();
        let f = d + side * root;
        let h = f.ln() - b * on.isometric(latitude);
        let g = (f - 1.0 / f) / 2.0;
        let skew = (p.azimuth.sin() / d).asin();
        // Where the line goes to the east, the product is 1 but for rounding, of which the
        // arc sine would make centimetres.
        let to_east = p.azimuth.cos().abs() < 1e-9;
        let start = match to_east {
            true => -side * FRAC_PI_2 / b,
            false => -(g * skew.tan()).clamp(-1.0, 1.0).asin() / b,
        };
        let center = match (at_center, to_east) {
            (false, _) => 0.0,
            (true, true) => -a * start,
            (true, false) => side * a / b * root.atan2(p.azimuth.cos()),
        };
        Some(Self {
            a,
            b,
            h,
            start,
            skew,
            rectified: p.rectified.unwrap_or(p.azimuth),
            center,
        })
    }

    fn forward(&self, on: &Ellipsoid, from: f64, latitude: f64) -> Option<(f64, f64)> {
        let q = (self.h + self.b * on.isometric(latitude)).exp();
        let (s, t) = ((q - 1.0 / q) / 2.0, (q + 1.0 / q) / 2.0);
        let angle = self.b * turned(from - self.start);
        let v = angle.sin();
        let of = (s * self.skew.sin() - v * self.skew.cos()) / t;
        if !(0.0..1.0 - 1e-12).contains(&of.abs()) {
            return None;
        }
        let across = -self.a * of.atanh() / self.b;
        let along = self.a / self.b
            * (s * self.skew.cos() + v * self.skew.sin()).atan2(angle.cos())
            - self.center;
        let (sine, cosine) = self.rectified.sin_cos();
        Some((
            across * cosine + along * sine,
            along * cosine - across * sine,
        ))
    }

    fn inverse(&self, on: &Ellipsoid, x: f64, y: f64) -> Option<(f64, f64)> {
        let (sine, cosine) = self.rectified.sin_cos();
        let across = x * cosine - y * sine;
        let along = y * cosine + x * sine + self.center;
        let q = (-self.b * across / self.a).exp();
        let (s, t) = ((q - 1.0 / q) / 2.0, (q + 1.0 / q) / 2.0);
        let angle = self.b * along / self.a;
        let v = angle.sin();
        let of = (v * self.skew.cos() + s * self.skew.sin()) / t;
        if !(0.0..1.0 - 1e-12).contains(&of.abs()) {
            return None;
        }
        let isometric = (of.atanh() - self.h) / self.b;
        let turn = (s * self.skew.cos() - v * self.skew.sin()).atan2(angle.cos());
        Some((self.start - turn / self.b, on.of_isometric(isometric)))
    }
}

impl Krovak {
    fn new(on: Ellipsoid, p: &Parameters) -> Option<Self> {
        let parallel = p.parallels[0]?;
        if is_pole(p.latitude) || is_pole(parallel) || parallel <= 0.0 {
            return None;
        }
        // EPSG had this angle a tenth of a millisecond too small for years, which is 3 mm, and
        // many WKTs still do. PROJ takes the right one always.
        let axis = match (p.azimuth - AXIS_OF_KROVAK).abs() < 1e-8 {
            true => AXIS_OF_KROVAK,
            false => p.azimuth,
        };
        let sine = p.latitude.sin();
        let radius = on.a * (1.0 - on.e2).sqrt() / (1.0 - on.e2 * sine * sine);
        let b = (1.0 + on.e2 * p.latitude.cos().powi(4) / (1.0 - on.e2)).sqrt();
        let origin = (sine / b).asin();
        let n = parallel.sin();
        Some(Self {
            b,
            shift: origin.tan().asinh() - b * on.isometric(p.latitude),
            axis,
            n,
            size: p.scale * radius / parallel.tan() * (n * parallel.tan().asinh()).exp(),
        })
    }

    /// East and north of the origin.
    fn forward(&self, on: &Ellipsoid, from: f64, latitude: f64) -> Option<(f64, f64)> {
        let u = (self.shift + self.b * on.isometric(latitude)).sinh().atan();
        let v = -self.b * from;
        let sine = self.axis.cos() * u.sin() + self.axis.sin() * u.cos() * v.cos();
        let t = sine.clamp(-1.0, 1.0).asin();
        let up = self.axis.cos() * u.cos() * v.cos() - self.axis.sin() * u.sin();
        let angle = self.n * (u.cos() * v.sin()).atan2(up);
        // The cone opens to the south.
        let radius = self.size * (-self.n * t.tan().asinh()).exp();
        Some((-radius * angle.sin(), -radius * angle.cos()))
    }

    fn inverse(&self, on: &Ellipsoid, x: f64, y: f64) -> Option<(f64, f64)> {
        let radius = x.hypot(y);
        if radius == 0.0 {
            return None;
        }
        let d = (-x).atan2(-y) / self.n;
        let t = (-(radius / self.size).ln() / self.n).sinh().atan();
        let sine = self.axis.cos() * t.sin() - self.axis.sin() * t.cos() * d.cos();
        let u = sine.clamp(-1.0, 1.0).asin();
        let up = self.axis.sin() * t.sin() + self.axis.cos() * t.cos() * d.cos();
        let v = (t.cos() * d.sin()).atan2(up);
        let isometric = (u.tan().asinh() - self.shift) / self.b;
        Some((-v / self.b, on.of_isometric(isometric)))
    }
}

/// The projection of Cassini and Soldner, a series that holds a few degrees from its
/// meridian.
fn cassini(on: &Ellipsoid, from: f64, latitude: f64, origin: f64) -> Option<(f64, f64)> {
    if from.abs() > FRAC_PI_4 || is_pole(latitude) {
        return None;
    }
    let (sine, cosine) = latitude.sin_cos();
    let radius = 1.0 / (1.0 - on.e2 * sine * sine).sqrt();
    let t = latitude.tan().powi(2);
    let c = on.e2 * cosine * cosine / (1.0 - on.e2);
    let a = from * cosine;
    let x = radius * (a - t * a.powi(3) / 6.0 - (8.0 - t + 8.0 * c) * t * a.powi(5) / 120.0);
    let y = on.meridian(latitude) - origin
        + radius * latitude.tan() * (a * a / 2.0 + (5.0 - t + 6.0 * c) * a.powi(4) / 24.0);
    Some((on.a * x, on.a * y))
}

/// The inverse of [`cassini`], by steps from the place on the sphere.
fn of_cassini(on: &Ellipsoid, x: f64, y: f64, origin: f64) -> Option<(f64, f64)> {
    let (right, up) = (x / on.a, y / on.a + origin);
    if right.abs() > FRAC_PI_4 || up.abs() > FRAC_PI_2 {
        return None;
    }
    let mut latitude = (up.sin() * right.cos()).asin();
    let mut from = right.tan().atan2(up.cos());
    for _ in 0..30 {
        let (is_x, is_y) = cassini(on, from, latitude, origin)?;
        let (more_x, more_y) = ((x - is_x) / on.a, (y - is_y) / on.a);
        // The directions of the axes there, as on the sphere.
        let turn = from.sin() * latitude.sin();
        latitude += more_y - more_x * turn;
        from += (more_x + more_y * turn) / latitude.cos();
        if more_x.abs().max(more_y.abs()) < 1e-14 {
            return Some((from, latitude));
        }
    }
    let (is_x, is_y) = cassini(on, from, latitude, origin)?;
    ((is_x - x).hypot(is_y - y) < 1e-4).then_some((from, latitude))
}
