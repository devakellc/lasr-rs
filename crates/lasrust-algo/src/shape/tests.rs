use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

use super::*;
use crate::mask::Mask;
use lasrust_core::Scaling;

/// A deterministic sequence (SplitMix64).
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// From `-top` to `top`.
    fn around(&mut self, top: i64) -> i64 {
        (self.next() % (2 * top as u64 + 1)) as i64 - top
    }
}

const ONE: [f64; 3] = [1.0; 3];

fn shape(places: &[[i64; 3]]) -> Shape {
    Shape::of(places.iter().copied(), ONE)
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The covariance as it is written in books, in `f64`, by rows.
fn covariance(places: &[[i64; 3]], scales: [f64; 3]) -> [[f64; 3]; 3] {
    let n = places.len() as f64;
    let at = |axis: usize| places.iter().map(move |p| p[axis] as f64 * scales[axis]);
    let mean = [0, 1, 2].map(|axis| at(axis).sum::<f64>() / n);
    let of = |a: usize, b: usize| {
        let products = at(a).zip(at(b)).map(|(v, w)| (v - mean[a]) * (w - mean[b]));
        products.sum::<f64>() / (n - 1.0)
    };
    [0, 1, 2].map(|a| [0, 1, 2].map(|b| of(a, b)))
}

/// That the values and directions are those of the matrix, by what defines them.
#[track_caller]
fn solves(found: &Shape, matrix: [[f64; 3]; 3], tolerance: f64) {
    let [first, second, third] = found.values;
    assert!(
        first >= second && second >= third && third >= 0.0,
        "{found:?}"
    );
    for (i, (value, direction)) in found.values.iter().zip(found.directions).enumerate() {
        for (row, along) in matrix.iter().zip(direction) {
            let off = (dot(*row, direction) - value * along).abs();
            assert!(off <= tolerance * first, "{off} of {first}: {found:?}");
        }
        for (j, other) in found.directions.iter().enumerate() {
            let expected = f64::from(u8::from(i == j));
            assert!(
                (dot(direction, *other) - expected).abs() < 1e-14,
                "{found:?}"
            );
        }
        let largest = direction.iter().fold(0.0, |a: f64, b| a.max(b.abs()));
        assert!(direction.contains(&largest), "its sign: {direction:?}");
    }
}

#[test]
fn values_and_directions_solve_the_covariance() {
    let mut r = Random(1);
    for round in 0..3000 {
        let n = 3 + round % 20;
        // Round, flat, long, and with steps of other sizes along each axis.
        let tops = [[50, 50, 50], [1000, 1000, 3], [2000, 4, 3], [1, 1, 1]][round % 4];
        let scales = [ONE, [0.01, 0.01, 0.001], [0.25, -2.0, 1e-3]][round % 3];
        let places: Vec<_> = (0..n).map(|_| tops.map(|top| r.around(top))).collect();
        let found = Shape::of(places.iter().copied(), scales);
        if found.values[0] == 0.0 {
            assert!(places.iter().all(|p| *p == places[0]));
            continue;
        }
        solves(&found, covariance(&places, scales), 1e-13);
    }
}

/// Small values beside large ones have their digits too.
#[test]
fn a_thin_layer_has_its_thickness() {
    // On a slanted plane, and three steps to one side or the other.
    let mut r = Random(2);
    for _ in 0..200 {
        let places: Vec<_> = (0..12)
            .map(|i| {
                let [u, v] = [0; 2].map(|_| r.around(100_000));
                let off = if i % 2 == 0 { 3 } else { -3 };
                // The normal is (1, 2, 2) / 3.
                [2 * u + off, -u + 2 * v + 2 * off, -2 * v + 2 * off]
            })
            .collect();
        let found = shape(&places);
        // From the determinant in whole numbers, by which λ3 is known.
        let [a, b, c] = [0, 1, 2].map(|axis| {
            places
                .iter()
                .map(|p| i128::from(p[axis]))
                .collect::<Vec<_>>()
        });
        let n = places.len() as i128;
        let s = |v: &[i128], w: &[i128]| {
            n * v.iter().zip(w).map(|(v, w)| v * w).sum::<i128>()
                - v.iter().sum::<i128>() * w.iter().sum::<i128>()
        };
        let [xx, yy, zz, xy, xz, yz] = [
            s(&a, &a),
            s(&b, &b),
            s(&c, &c),
            s(&a, &b),
            s(&a, &c),
            s(&b, &c),
        ];
        let determinant =
            xx * (yy * zz - yz * yz) - xy * (xy * zz - yz * xz) + xz * (xy * yz - yy * xz);
        let pairs = (n * (n - 1)) as f64;
        let expected = determinant as f64 / (found.values[0] * found.values[1] * pairs.powi(3));
        let share = found.values[2] / expected - 1.0;
        assert!(share.abs() < 1e-6, "{share} {found:?}");
        assert!(found.values[2] < 1e-7 * found.values[0]);
        let normal = found.normal(true);
        for (found, expected) in normal.iter().zip([1.0, 2.0, 2.0]) {
            assert!((found - expected / 3.0).abs() < 1e-3, "{normal:?}");
        }
    }
}

#[test]
fn lines_planes_and_lattices_are_exact() {
    // Five places in steps of (1, 2, 2), 3 long: the variance is that of 0, 3, 6, 9, 12.
    let line = shape(&[0, 1, 2, 3, 4].map(|i| [i, 2 * i, 2 * i]));
    assert_eq!(line.values, [22.5, 0.0, 0.0]);
    assert_eq!(
        [line.linearity(), line.anisotropy(), line.planarity()],
        [1.0, 1.0, 0.0]
    );
    assert_eq!(
        [line.sphericity(), line.curvature(), line.omnivariance()],
        [0.0; 3]
    );
    for (found, expected) in line.directions[0].iter().zip([1.0, 2.0, 2.0]) {
        assert!((found - expected / 3.0).abs() < 1e-15);
    }
    // Along the axes: 5 by 5 places in a plane, and 3 by 3 by 3 in space.
    let places = |x: i64, y: i64, z: i64| {
        let all =
            (0..x).flat_map(move |i| (0..y).flat_map(move |j| (0..z).map(move |k| [i, j, k])));
        all.collect::<Vec<_>>()
    };
    let level = shape(&places(5, 5, 1));
    assert_eq!(level.values[0], level.values[1]);
    assert!((level.values[0] - 50.0 / 24.0).abs() < 1e-15);
    assert_eq!(level.values[2], 0.0);
    assert_eq!((level.planarity(), level.linearity()), (1.0, 0.0));
    assert_eq!(
        (level.normal(false), level.inclination()),
        ([0.0, 0.0, 1.0], 0.0)
    );
    let wall = shape(&places(1, 5, 4));
    for (found, expected) in wall.values.iter().zip([40.0 / 19.0, 25.0 / 19.0, 0.0]) {
        assert!((found - expected).abs() < 1e-15, "{:?}", wall.values);
    }
    assert_eq!(
        (wall.normal(false), wall.inclination()),
        ([1.0, 0.0, 0.0], 90.0)
    );
    let cube = shape(&places(3, 3, 3));
    let value = 18.0 / 26.0;
    assert_eq!(cube.values, [value; 3]);
    assert_eq!((cube.sphericity(), cube.omnivariance()), (1.0, value));
    assert_eq!((cube.anisotropy(), cube.eigensum()), (0.0, 3.0 * value));
    // Planes that lie anyhow, and scales that differ.
    let mut r = Random(3);
    for _ in 0..500 {
        let [u, v] = [[0; 3]; 2].map(|way: [i64; 3]| way.map(|_| r.around(9)));
        let places: Vec<_> = (0..10)
            .map(|_| {
                let [a, b] = [0; 2].map(|_| r.around(500));
                [0, 1, 2].map(|axis| a * u[axis] + b * v[axis])
            })
            .collect();
        let found = Shape::of(places, [0.01, 0.1, 0.003]);
        assert_eq!(found.values[2], 0.0);
        assert_eq!(found.omnivariance(), 0.0);
    }
    // Lines that lie anyhow.
    for _ in 0..500 {
        let way = [0; 3].map(|_| r.around(99));
        let places = [0; 9].map(|_| r.around(99)).map(|i| way.map(|v| v * i));
        let found = Shape::of(places, [0.01, 0.1, 0.003]);
        assert_eq!(found.values[1..], [0.0, 0.0]);
    }
    // A normal that points down, (2, 0, -1), unless it is asked to point up.
    let steep = shape(&[[0, 0, 0], [1, 0, 2], [0, 5, 0], [1, 5, 2]]);
    let [down, up] = [false, true].map(|up| steep.normal(up));
    assert!(down[0] > 0.8 && down[2] < -0.4, "{down:?}");
    assert_eq!(up, down.map(|v| -v));
    assert!((steep.inclination() - 2.0_f64.atan().to_degrees()).abs() < 1e-13);
    // At 45 degrees.
    let slope = shape(&[[0, 0, 0], [1, 0, 1], [0, 1, 0], [1, 1, 1], [2, 0, 2]]);
    assert!((slope.inclination() - 45.0).abs() < 1e-13);
}

/// FX-35: the component of the largest amount is positive, the first of those that are
/// equal, whatever the way that the places go and the sign of a scale.
#[test]
fn directions_have_the_sign_of_their_largest_component() {
    let half = 0.5_f64.sqrt();
    for (way, expected) in [
        ([1, -1, 0], [half, -half, 0.0]),
        ([-1, 1, 0], [half, -half, 0.0]),
        ([0, 1, -1], [0.0, half, -half]),
        ([1, 0, 1], [half, 0.0, half]),
        ([-1, 0, 2], [-0.2_f64.sqrt(), 0.0, 0.8_f64.sqrt()]),
        ([1, 0, -2], [-0.2_f64.sqrt(), 0.0, 0.8_f64.sqrt()]),
    ] {
        let line = [0, 1, 2, 5].map(|i| way.map(|v| v * i));
        let found = shape(&line).directions[0];
        for (a, b) in found.iter().zip(expected) {
            assert!((a - b).abs() < 1e-15, "{way:?}: {found:?}");
        }
    }
    let mut r = Random(8);
    for _ in 0..200 {
        let places = [(); 6].map(|()| [0; 3].map(|_| r.around(50)));
        let mirrored = places.map(|[x, y, z]| [-x, y, -z]);
        let found = Shape::of(places, [-0.01, 0.1, -0.003]);
        assert_eq!(found, Shape::of(mirrored, [0.01, 0.1, 0.003]));
        for direction in found.directions {
            let largest = direction
                .into_iter()
                .max_by(|a, b| a.abs().total_cmp(&b.abs()));
            assert!(largest.unwrap() > 0.0, "{direction:?}");
        }
    }
}

/// V396, V445: a shape has no direction then, and what divides by λ1 is no number.
#[test]
fn few_places_have_no_shape() {
    let same = [[7, 8, 9]; 5];
    for places in [&[][..], &same[..1], &[[0; 3], [5, 5, 5]], &same] {
        let found = shape(places);
        assert_eq!(found.values, [0.0; 3]);
        assert_eq!((found.eigensum(), found.omnivariance()), (0.0, 0.0));
        assert!(found.directions.iter().flatten().all(|v| v.is_nan()));
        for value in [
            found.anisotropy(),
            found.planarity(),
            found.sphericity(),
            found.linearity(),
            found.curvature(),
            found.inclination(),
            found.normal(true)[2],
        ] {
            assert!(value.is_nan(), "{value}");
        }
    }
    assert_eq!(
        shape(&[[0; 3], [0; 3], [0, 0, 4]]).directions[0],
        [0.0, 0.0, 1.0]
    );
}

/// The farthest that stored numbers can be apart, and scales of all sizes.
#[test]
fn nothing_overflows_and_nothing_goes_on_for_ever() {
    const FAR: i64 = u32::MAX as i64;
    let mut r = Random(4);
    for _ in 0..2000 {
        let places: Vec<_> = (0..5 + r.next() % 4)
            .map(|_| {
                [0; 3].map(|_| {
                    if r.next().is_multiple_of(2) {
                        FAR
                    } else {
                        r.around(2)
                    }
                })
            })
            .collect();
        let found = shape(&places);
        if found.values[0] > 0.0 {
            solves(&found, covariance(&places, ONE), 1e-13);
        }
    }
    // As many places as there can be, one apart from all others: the products wrap, the
    // result does not.
    let (others, far) = ((1i128 << 32) - 1, i128::from(FAR));
    let most = Sums {
        count: 1 << 32,
        of: [others * far; 3],
        products: [others * far * far; 6],
    };
    let found = most.shape(ONE);
    let expected = 3.0 * (FAR as f64).powi(2) / (1u64 << 32) as f64;
    assert!(
        (found.values[0] / expected - 1.0).abs() < 1e-14,
        "{found:?}"
    );
    // Not what a cloud gives: it ends all the same.
    let hostile = [
        0.0,
        1.0,
        -1.0,
        5e-324,
        1e-300,
        1e300,
        f64::MAX,
        f64::INFINITY,
        f64::NAN,
    ];
    for _ in 0..20_000 {
        let matrix = [0; 6].map(|_| hostile[(r.next() % hostile.len() as u64) as usize]);
        let (values, _) = solver::solve(matrix);
        assert!(values.iter().all(|v| v.is_nan() || *v >= 0.0));
    }
    for scale in [1e-150, 1e-9, 1e9, 1e150] {
        let found = Shape::of([[0, 0, 0], [3, 0, 0], [0, 2, 0], [0, 0, 1]], [scale; 3]);
        let one = shape(&[[0, 0, 0], [3, 0, 0], [0, 2, 0], [0, 0, 1]]);
        assert_eq!(found.directions, one.directions);
        assert!((found.omnivariance() / scale / scale / one.omnivariance() - 1.0).abs() < 1e-14);
    }
}

#[test]
fn own_functions_are_those_of_the_library() {
    let mut r = Random(5);
    for _ in 0..100_000 {
        let v = (r.next() >> 11) as f64 / (1u64 << 53) as f64;
        for v in [v, v * v * v, v * 1e-300, v * 1e-315] {
            let (found, expected) = (functions::cube_root(v), v.cbrt());
            assert!(
                (found - expected).abs() <= 1e-15 * expected,
                "{v}: {found} {expected}"
            );
        }
        let (sine, cosine) = (v * 1.57).sin_cos();
        let (found, expected) = (
            functions::degrees(sine, cosine),
            sine.atan2(cosine).to_degrees(),
        );
        assert!(
            (found - expected).abs() <= 1e-15 * 90.0,
            "{v}: {found} {expected}"
        );
    }
    assert_eq!([0.0, 0.125, 1.0].map(functions::cube_root), [0.0, 0.5, 1.0]);
    let ends = [(0.0, 1.0), (1.0, 1.0), (1.0, 0.0)].map(|(s, c)| functions::degrees(s, c));
    assert_eq!(ends, [0.0, 45.0, 90.0]);
}

/// Every pair of points is looked at: the same shapes, to the bit, for any number of
/// threads, any order of the cloud and any place where it lies.
#[test]
fn shapes_are_those_of_a_search_through_all_points() {
    let mut r = Random(6);
    let places: Vec<[i32; 3]> = (0..400)
        .map(|_| [60, 60, 9].map(|top| r.around(top) as i32))
        .collect();
    let scales = [0.01, 0.01, 0.005];
    let mask = Mask::from_fn(places.len(), |point| point % 7 != 0);
    let run =
        |places: &[[i32; 3]], offset: f64, mask: Option<&Mask>, near: Near, threads: usize| {
            let columns = [0, 1, 2].map(|axis| places.iter().map(|p| p[axis]).collect::<Vec<_>>());
            let scalings = scales.map(|scale| Scaling::new(scale, offset).unwrap());
            let points =
                Points::new([&columns[0], &columns[1], &columns[2]], scalings, mask).unwrap();
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
            pool.build().unwrap().install(|| {
                shapes(&points, near, |around| {
                    assert!(around.point < 400);
                    Some((around.shape, around.count, around.kth))
                })
                .unwrap()
            })
        };
    let ten = NonZeroUsize::new(10).unwrap();
    for near in [
        Near::Nearest(ten),
        Near::Within(0.15),
        Near::NearestWithin(ten, 0.15),
    ] {
        let made = run(&places, 0.0, Some(&mask), near, 1);
        assert_eq!(made, run(&places, 1e7, Some(&mask), near, 5));
        for (point, found) in made.iter().enumerate() {
            if !mask.contains(point) {
                assert_eq!(*found, None);
                continue;
            }
            // In half steps of 0.005.
            let mut all: Vec<_> = (0..places.len())
                .filter(|&other| mask.contains(other))
                .map(|other| {
                    let d = [0, 1, 2].map(|a| i64::from(places[other][a] - places[point][a]));
                    (4 * d[0] * d[0] + 4 * d[1] * d[1] + d[2] * d[2], other, d)
                })
                .collect();
            all.sort_unstable();
            if near != Near::Nearest(ten) {
                all.retain(|&(squared, ..)| squared < 30 * 30);
            }
            if near != Near::Within(0.15) {
                all.truncate(10);
            }
            let expected = Shape::of(all.iter().map(|&(_, _, d)| d), scales);
            let (shape, count, kth) = found.unwrap();
            assert_eq!(count, all.len());
            let expected_kth = (near != Near::Within(0.15) && count == 10)
                .then(|| (all[9].0 as f64).sqrt() * 0.005);
            assert_eq!(kth.is_some(), expected_kth.is_some());
            assert!((kth.unwrap_or(0.0) - expected_kth.unwrap_or(0.0)).abs() < 1e-12);
            assert_eq!(format!("{shape:?}"), format!("{expected:?}"));
        }
    }
    // Of a radius the neighbours are the same in any order of the cloud.
    let reversed: Vec<_> = places.iter().rev().copied().collect();
    let mut back = run(&reversed, 0.0, None, Near::Within(0.3), 2);
    back.reverse();
    assert_eq!(run(&places, 0.0, None, Near::Within(0.3), 2), back);
}

#[test]
fn a_radius_and_a_stop() {
    let columns = [[0, 1, 2, 3]; 3];
    let points = Points::new(
        [&columns[0], &columns[1], &columns[2]],
        [Scaling::IDENTITY; 3],
        None,
    );
    let points = points.unwrap();
    for radius in [0.0, -1.0, f64::NAN] {
        let error = shapes(&points, Near::Within(radius), |_| 0u8).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("a radius must be above 0, not ")
        );
        let near = Near::NearestWithin(NonZeroUsize::MIN, radius);
        assert!(shapes(&points, near, |_| 0u8).is_err());
    }
    let near = Near::Within(f64::INFINITY);
    let stopped = shapes_while(&points, near, || false, |_| 0u8);
    assert_eq!(stopped, Ok(None));
    let counts = shapes(&points, near, |around| around.count);
    assert_eq!(counts, Ok(vec![4; 4]));
}

/// EN-45: no thread takes another point once it is told to stop.
#[test]
fn no_point_is_looked_at_after_a_stop() {
    const THREADS: usize = 3;
    let column: Vec<i32> = (0..10_000).collect();
    let columns = [&column[..]; 3];
    let points = Points::new(columns, [Scaling::IDENTITY; 3], None).unwrap();
    let near = Near::Nearest(NonZeroUsize::new(4).unwrap());
    let (stops, seen) = (AtomicBool::new(false), AtomicUsize::new(0));
    let pool = rayon::ThreadPoolBuilder::new().num_threads(THREADS);
    let found = pool.build().unwrap().install(|| {
        let go_on = || !stops.load(SeqCst);
        shapes_while(&points, near, go_on, |_| {
            if seen.fetch_add(1, SeqCst) + 1 >= 100 {
                stops.store(true, SeqCst);
            }
        })
    });
    assert_eq!(found, Ok(None));
    let seen = seen.into_inner();
    // Each other thread may have begun with one.
    assert!((100..100 + THREADS).contains(&seen), "{seen}");
}

/// The digest is that of one machine: every other has the same bits.
#[test]
fn every_processor_gives_the_same_bits() {
    let mut r = Random(7);
    let mut digest = 0xCBF2_9CE4_8422_2325_u64;
    for _ in 0..2000 {
        let places = [[0; 3]; 7].map(|p| p.map(|_: i64| r.around(3000)));
        let found = Shape::of(places, [0.01, 0.01, 0.001]);
        let made = [found.omnivariance(), found.inclination(), found.curvature()];
        let all = found.values.iter().chain(found.directions.as_flattened());
        for value in all.chain(&made) {
            digest = (digest ^ value.to_bits()).wrapping_mul(0x100_0000_01B3);
        }
    }
    assert_eq!(digest, 0x5C5E_7CDA_E855_44C7);
}

#[test]
fn the_letters_of_features() {
    let all = Features::parse("*").unwrap();
    assert_eq!(all, Features::parse("nieco*").unwrap());
    assert_eq!(all, Features::parse("niecolspaEC").unwrap());
    assert_eq!((all.count(), all.places()), (Features::MOST, 32));
    let names: Vec<&str> = all.names().collect();
    assert_eq!(names[..4], ["coeff00", "coeff01", "coeff02", "coeff10"]);
    assert_eq!(names[9..12], ["lambda1", "lambda2", "lambda3"]);
    assert_eq!(
        names[19..],
        ["inclination", "normalX", "normalY", "normalZ"]
    );
    let attributes = all.attributes();
    assert!(attributes.iter().map(|a| a.name()).eq(names));
    let of = |name| attributes.iter().find(|a| a.name() == name).unwrap();
    assert_eq!(of("lambda2").description(), "Eigen value 2");
    assert_eq!(of("normalY").description(), "y component of normal vector");
    // In lasR's order, whatever that of the letters; twice is once.
    let some = Features::parse("nsEs").unwrap();
    let names: Vec<&str> = some.names().collect();
    let expected = [
        "lambda1",
        "lambda2",
        "lambda3",
        "sphericity",
        "normalX",
        "normalY",
        "normalZ",
    ];
    assert_eq!(names, expected);
    assert!(Features::parse("").unwrap().is_empty());
    assert_eq!(Features::parse("aAb"), Err(UnknownFeature('A')));
    assert!(UnknownFeature('A').to_string().contains("'A'"));
}

#[test]
fn features_are_written_in_their_order() {
    // The normal points down, (2, 0, -1).
    let steep = shape(&[[0, 0, 0], [1, 0, 2], [0, 5, 0], [1, 5, 2]]);
    let mut values = [7.0; 24];
    let all = Features::parse("*").unwrap();
    all.write(&steep, true, &mut values);
    let single = |v: f64| v as f32;
    for axis in 0..3 {
        for value in 0..3 {
            assert_eq!(
                values[3 * axis + value],
                single(steep.directions[value][axis])
            );
        }
    }
    assert_eq!(values[9..12], steep.values.map(single));
    let rest = [
        steep.anisotropy(),
        steep.planarity(),
        steep.sphericity(),
        steep.linearity(),
        steep.omnivariance(),
        steep.curvature(),
        steep.eigensum(),
        steep.inclination(),
    ];
    assert_eq!(values[12..20], rest.map(single));
    // `coeff` stays, the normal looks up.
    assert!(values[8] < 0.0 && values[22] > 0.0);
    assert_eq!(values[20..23], steep.normal(true).map(single));
    assert_eq!(values[23], 7.0, "beyond the last");
    // One not a number for all, whose bits every processor has.
    all.write(&Shape::NONE, false, &mut values);
    let nan = values.iter().filter(|v| v.is_nan());
    assert!(nan.clone().all(|v| v.to_bits() == 0x7FC0_0000));
    assert_eq!(nan.count(), 23 - 3 - 2);
}
