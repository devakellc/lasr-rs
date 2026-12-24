//! What a [`Triangulation`] says of places, against one of all points.

use std::sync::atomic::{AtomicUsize, Ordering};

use lasr_core::attribute::canonical;
use lasr_core::column::ValuesMut;
use lasr_core::{BoundingBox, Schema};
use lasr_io::las::Region;

use super::*;
use crate::pipeline::Query;
use crate::plan::random::Random;
use crate::plan::{Buffer, Chunks, Cutting, Source};

const STEP: f64 = 0.01;

/// A cloud of these points, with their X, Y and Z in steps and an intensity.
fn cloud(points: &[([i32; 3], u16)]) -> PointCloud {
    let scaling = Scaling::new(STEP, 0.0).unwrap();
    let mut schema = Schema::new(scaling, scaling, scaling);
    schema.push(canonical::INTENSITY).unwrap();
    let mut cloud = PointCloud::new(schema, points.len());
    for axis in 0..3 {
        let ValuesMut::I32(column) = cloud.values_mut(axis) else {
            panic!("a coordinate")
        };
        (column.iter_mut().zip(points)).for_each(|(v, (at, _))| *v = at[axis]);
    }
    let ValuesMut::U16(column) = cloud.values_mut(3) else {
        panic!("the intensity")
    };
    (column.iter_mut().zip(points)).for_each(|(v, (_, intensity))| *v = *intensity);
    cloud
}

fn made(cloud: &PointCloud, attribute: &str, max_edge: f64, known: Known) -> Triangulation {
    Triangulation::new(cloud, None, attribute, max_edge, known, &|| false).unwrap()
}

fn heights_of(made: &Triangulation) -> Heights<'_> {
    Heights::new(made, &|| false).unwrap().unwrap()
}

/// Points in the box from 0 to 100 by 100 m: some everywhere, some close together, some
/// on a lattice, and none in a part.
fn points(r: &mut Random) -> Vec<([i32; 3], u16)> {
    let mut all = Vec::new();
    let hole = [r.unit() * 100.0, r.unit() * 100.0, r.unit() * 40.0];
    for k in 0..500 {
        let [x, y] = match k {
            0 => [0.0, 0.0],
            1 => [100.0, 100.0],
            2..300 => [r.unit() * 100.0, r.unit() * 100.0],
            300..350 => [40.0 + r.unit() * 3.0, 70.0 + r.unit() * 3.0],
            _ => [r.below(21), r.below(21)].map(|v| f64::from(v) * 5.0),
        };
        if k > 1 && (x - hole[0]).hypot(y - hole[1]) < hole[2] {
            continue;
        }
        let [x, y] = [x, y].map(|v| (v / STEP).round() as i32);
        // A height by the place, so that several points at one differ in nothing.
        let z = (x * 7 + y * 13) % 1000;
        all.push(([x, y, z], (z % 100) as u16));
    }
    all
}

/// A turn by an angle, moved.
fn turn(angle: f64, by: f64) -> Matrix {
    let (s, c) = angle.sin_cos();
    let rows = [
        [c, -s, 0.0, by],
        [s, c, 0.0, -by],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let numbers: Vec<f64> = rows.into_iter().flatten().collect();
    Matrix::new(numbers.try_into().unwrap()).unwrap()
}

/// ST-11: what a chunk calls sure is what the triangulation of all points says, for
/// chunks by file, by grid and by query, with small and large buffers, `max_edge` of
/// each sign, and behind turns. That of one chunk is sure everywhere.
#[test]
#[cfg_attr(miri, ignore = "many points")]
fn what_is_sure_is_what_all_points_say() {
    let bounds = |b: [f64; 4]| BoundingBox::new(b[0], b[1], b[2], b[3]).unwrap();
    let whole = bounds([0.0, 0.0, 100.0, 100.0]);
    // Places as far around one as 1.
    let around: Vec<[f64; 2]> = (0..128_u32)
        .map(|k| {
            let (s, c) = (f64::from(k % 32) / 32.0 * std::f64::consts::TAU).sin_cos();
            [c, s].map(|v| v * f64::from(1 + k / 32) / 4.0)
        })
        .collect();
    let of_round = |round: usize| {
        let mut r = Random::new(77 + round as u64);
        let (mut sure, mut unsure, mut wrong, mut by_edge) = ([0; 4], 0, 0, 0);
        let (mut sure_heights, mut unsure_heights, mut wrong_heights) = (0, 0, 0);
        let all = points(&mut r);
        let disc = Query::Circle {
            x: r.unit() * 100.0,
            y: r.unit() * 100.0,
            radius: 5.0 + r.unit() * 40.0,
        };
        let area = Query::Rectangle(bounds([20.0, -5.0, 50.0 + r.unit() * 60.0, 45.0]));
        let queries = match round % 4 {
            2 => vec![disc],
            3 => vec![area],
            _ => vec![],
        };
        let halves = [[0.0, 0.0, 50.0, 100.0], [50.0, 0.0, 100.0, 100.0]];
        let sources = halves.map(|b| Source {
            stem: "s".into(),
            bounds: bounds(b),
        });
        let cutting = Cutting {
            chunk: if round % 4 == 1 { 30.0 } else { 0.0 },
            queries: &queries,
            noprocess: None,
            buffer: Buffer::new([0.0, 3.0, 15.0, 40.0][round / 4 % 4], []).unwrap(),
        };
        let chunks = Chunks::new(sources.into(), &cutting).unwrap();
        assert_eq!(chunks.bounds(), whole);
        let max_edge = [0.0, 9.0, -9.0][round % 3];
        let turns = round / 7 % 3;
        let matrices: Vec<Matrix> = (0..turns).map(|_| turn(r.unit() * 7.0, 500.0)).collect();
        let moved = |points: &[([i32; 3], u16)]| {
            let mut cloud = cloud(points);
            matrices.iter().for_each(|m| m.apply(&mut cloud).unwrap());
            cloud
        };
        let both = matrices.iter().copied().reduce(|a, b| a.then(&b));
        let everywhere = made(&moved(&all), "Intensity", max_edge, Known::everything());
        let mut expected = everywhere.lookup();
        let of_all = heights_of(&everywhere);
        for chunk in chunks.iter() {
            let region = chunk.kept().unwrap();
            let is_in = |(p, _): &([i32; 3], u16)| {
                let [x, y] = [p[0], p[1]].map(|v| f64::from(v) * STEP);
                match region {
                    Region::Rectangle(b) => {
                        b.xmin() <= x && x <= b.xmax() && b.ymin() <= y && y <= b.ymax()
                    }
                    Region::Circle { .. } => region.contains(x, y),
                }
            };
            // In some rounds an earlier stage took points out near the edge of the region,
            // for what it had not read, and left others there that should be gone (D344).
            let judged = if round.is_multiple_of(5) { 4.0 } else { 0.0 };
            // Within reach of a place of the catalog that the chunk did not read.
            let is_near = |(p, _): &([i32; 3], u16)| {
                let is_missing = |by: &[f64; 2]| {
                    let x = f64::from(p[0]) * STEP + by[0] * judged;
                    let y = f64::from(p[1]) * STEP + by[1] * judged;
                    let is_there = [x, y].iter().all(|v| (0.0..=100.0).contains(v));
                    is_there && !region.contains(x, y)
                };
                judged > 0.0 && around.iter().any(is_missing)
            };
            let read = all.iter().copied().filter(is_in);
            let mut read: Vec<_> = read
                .filter(|p| !is_near(p) || (p.0[0] + p.0[1]) % 3 == 0)
                .collect();
            if judged > 0.0 {
                let anywhere = |_| {
                    let at = [0; 2].map(|_| r.below(10_001) as i32);
                    ([at[0], at[1], 0], 0)
                };
                let more = (0..2000).map(anywhere);
                read.extend(more.filter(|p| is_in(p) && is_near(p)));
            }
            let known = Known::new(&chunks, &chunk, (both, &matrices), STEP, 0.0, judged);
            let made = made(&moved(&read), "Intensity", max_edge, known);
            let mut lookup = made.lookup();
            let of_chunk = heights_of(&made);
            let frame = chunk.frame();
            for _ in 0..80 {
                // On a point, on a step, or anywhere, near the core.
                let [x, y] = [0, 1].map(|k| {
                    let (low, high) = match k {
                        0 => (frame.xmin(), frame.xmax()),
                        _ => (frame.ymin(), frame.ymax()),
                    };
                    low - 3.0 + r.unit() * (high - low + 6.0)
                });
                let place = match r.below(4) {
                    0 => [(x / 5.0).round() * 5.0, (y / 5.0).round() * 5.0],
                    1 if !all.is_empty() => {
                        let p = all[r.below(all.len() as u32) as usize].0;
                        [p[0], p[1]].map(|v| f64::from(v) * STEP)
                    }
                    _ => [x, y],
                };
                let to = |m: &Matrix| m.point([place[0], place[1], 0.0]);
                let [x, y, _] = both.as_ref().map_or([place[0], place[1], 0.0], to);
                // What `transform_with` gives a point there.
                let stored = [x, y].map(|v| (v / STEP).round() as i32);
                let scaling = [Scaling::new(STEP, 0.0).unwrap(); 2];
                let (height, is_sure) = of_chunk.at(&mut lookup, stored, scaling);
                let (right, all_sure) = of_all.at(&mut expected, stored, scaling);
                assert!(all_sure);
                if is_sure {
                    assert_eq!(height, right, "{round}: {place:?}");
                    sure_heights += 1;
                } else {
                    wrong_heights += usize::from(height != right);
                    unsure_heights += 1;
                }
                let (found, right) = (lookup.find(x, y), expected.find(x, y));
                assert!(right.is_sure && right.is_surely_outside == right.is_outside);
                assert!(found.is_sure || !found.is_surely_outside);
                if found.is_sure {
                    let of = format!("{round}: {place:?} in {:?}", chunk.core());
                    assert_eq!(found.value, right.value, "{of}");
                    assert!(found.is_outside || !right.is_outside, "{of}");
                    if found.is_surely_outside {
                        assert!(found.is_outside && right.is_outside, "{of}");
                    }
                    by_edge += usize::from(found.is_outside && !found.is_surely_outside);
                    let value = usize::from(right.value.is_some());
                    sure[2 * usize::from(right.is_outside) + value] += 1;
                } else {
                    unsure += 1;
                    wrong += usize::from(found.value != right.value);
                }
            }
        }
        [
            sure[0],
            sure[1],
            sure[2],
            sure[3],
            unsure,
            wrong,
            by_edge,
            sure_heights,
            unsure_heights,
            wrong_heights,
        ]
    };
    let next = AtomicUsize::new(0);
    let rounds = || {
        let mut sum = [0; 10];
        while let round @ 0..240 = next.fetch_add(1, Ordering::Relaxed) {
            let of = of_round(round);
            sum.iter_mut().zip(of).for_each(|(sum, of)| *sum += of);
        }
        sum
    };
    let sums = std::thread::scope(|scope| {
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(rounds)).collect();
        let of = threads.into_iter().map(|thread| match thread.join() {
            Ok(sum) => sum,
            Err(what) => std::panic::resume_unwind(what),
        });
        of.collect::<Vec<_>>()
    });
    let of = |at: usize| sums.iter().map(|sum| sum[at]).sum::<usize>();
    let (sure, unsure, wrong, by_edge) = ([0, 1, 2, 3].map(of), of(4), of(5), of(6));
    let (sure_heights, unsure_heights, wrong_heights) = (of(7), of(8), of(9));
    // With a value, without one in the hull, and beyond it; and those that are not sure
    // are often wrong indeed.
    assert!(
        sure[0] > 1000 && sure[1] > 5000 && sure[2] > 200,
        "{sure:?}"
    );
    assert!(wrong > 1000 && unsure < 8 * wrong, "{unsure} {wrong}");
    assert!(
        sure_heights > 5000 && wrong_heights > 1000 && unsure_heights < 8 * wrong_heights,
        "{sure_heights} {unsure_heights} {wrong_heights}"
    );
    // Without a value because `max_edge` reaches no farther than what was read.
    assert!(by_edge > 200, "{by_edge}");
}

/// The steps of a cloud whose axes have scales of their own, with either sign.
#[test]
fn the_longer_step_counts() {
    let mut cloud = cloud(&[([0, 0, 0], 0)]);
    let [_, _, z] = cloud.schema().coordinates();
    for (x, y) in [(0.01, 0.1), (0.1, 0.01), (-0.1, 0.01), (0.01, -0.1)] {
        let [x, y] = [x, y].map(|scale| Scaling::new(scale, 0.0).unwrap());
        cloud.set_coordinates([x, y, z]);
        assert_eq!(step(&cloud), 0.1);
    }
}

/// D249 and D336: of several points at one place the highest counts, of equally high ones
/// that with the largest value, with and without triangles.
#[test]
fn the_vertices_are_the_highest_points() {
    let line = [
        ([0, 0, 5], 1),
        ([100, 100, 5], 2),
        ([0, 0, 9], 3),
        ([100, 100, 5], 4),
        ([200, 200, 1], 5),
        ([0, 0, 9], 6),
    ];
    let vertices = |points: &[([i32; 3], u16)], attribute: &str| {
        let made = made(&cloud(points), attribute, 0.0, Known::everything());
        assert!(!made.is_empty());
        let mut all: Vec<_> = made.vertices().collect();
        all.sort_by(|a, b| a.partial_cmp(b).unwrap());
        (made.has_triangles(), all)
    };
    let expected = vec![[0.0, 0.0, 6.0], [1.0, 1.0, 4.0], [2.0, 2.0, 5.0]];
    assert_eq!(vertices(&line, "Intensity"), (false, expected.clone()));
    let mut more = line.to_vec();
    more.push(([0, 100, 0], 7));
    let mut all = expected;
    all.insert(1, [0.0, 1.0, 7.0]);
    assert_eq!(vertices(&more, "Intensity"), (true, all));
    let one = vertices(&line[..1], "Z");
    assert_eq!(one, (false, vec![[0.0, 0.0, 0.05]]));
    // One that is not there reads as 0 (DM-6).
    assert_eq!(vertices(&line[..1], "nope").1, [[0.0; 3]]);
}

/// The heights are those as they are stored, also with a scale below 0, with which the
/// numbers of the highest are the lowest.
#[test]
fn the_highest_point_with_a_scale_below_0() {
    let down = Scaling::new(-STEP, 0.0).unwrap();
    for corner in [None, Some(([0, 100, 0], 7))] {
        let mut points = vec![([0, 0, 5], 1), ([0, 0, 9], 2), ([100, 0, 0], 3)];
        points.extend(corner);
        let mut cloud = cloud(&points);
        let [x, y, _] = cloud.schema().coordinates();
        cloud.set_coordinates([x, y, down]);
        let made = made(&cloud, "Intensity", 0.0, Known::everything());
        assert_eq!(made.has_triangles(), corner.is_some());
        let at_0 = made.vertices().find(|v| v[..2] == [0.0; 2]);
        assert_eq!(at_0, Some([0.0, 0.0, 1.0]));
    }
}

/// `max_edge` with its three signs, on a triangle with sides of 3, 4 and 5 m.
#[test]
fn the_longest_edge_decides_which_triangles_count() {
    let cloud = cloud(&[([0, 0, 0], 0), ([300, 0, 300], 0), ([0, 400, 0], 0)]);
    let hole = Found {
        value: None,
        is_sure: true,
        is_outside: false,
        is_surely_outside: false,
    };
    for (max_edge, counts) in [
        (0.0, true),
        (5.0, false),
        (5.001, true),
        (4.0, false),
        (-5.0, false),
        (-4.999, true),
    ] {
        let made = made(&cloud, "Z", max_edge, Known::everything());
        let mut lookup = made.lookup();
        let value = counts.then_some(1.0);
        assert_eq!(lookup.find(1.0, 1.0), Found { value, ..hole }, "{max_edge}");
        let outside = Found {
            is_outside: true,
            is_surely_outside: true,
            ..hole
        };
        for [x, y] in [[-1.0, 1.0], [3.0, 4.0], [1e12, 0.0]] {
            assert_eq!(lookup.find(x, y), outside);
        }
    }
}

/// Four points on one circle: the diagonal leaves the first by X and then Y (QR-13).
#[test]
fn the_diagonal_of_a_square_leaves_its_first_corner() {
    // Heights 1, 0, 0, 0: along the diagonal from the first corner the middle has 0.5,
    // along the other one 0.
    let mut corners = [
        ([0, 0, 100], 0),
        ([0, 200, 0], 0),
        ([200, 0, 0], 0),
        ([200, 200, 0], 0),
    ];
    for turned in 0..4 {
        corners.rotate_left(turned);
        let made = made(&cloud(&corners), "Z", 0.0, Known::everything());
        assert_eq!(made.lookup().find(1.0, 1.0).value, Some(0.5));
    }
}

/// The bytes that it holds, while it is made too, are no more than what the plan has for
/// it, and without points it holds none but itself.
#[test]
fn it_holds_what_the_plan_counts() {
    let mut r = Random::new(3);
    let mut at = || (r.next() % 100_000) as i32;
    let points: Vec<_> = (0..5000).map(|_| ([at(), at(), 0], 0)).collect();
    let made = made(&cloud(&points), "Z", 0.0, Known::everything());
    let held = made.held() as f64;
    let own = (size_of::<Triangulation>() + size_of::<Triangles>()) as f64;
    let counted = Triangulation::PER_POINT * points.len() as f64;
    // The grid of the locator has whole cells, which matters for so few points.
    assert!(
        held <= 1.01 * counted + own && held > 0.98 * counted,
        "{held}"
    );
    // The hash of the sweep is a few bytes for so few points.
    let making = Delaunay::memory(points.len() as u64) as f64;
    let most = counted + Triangulation::MAKING * points.len() as f64;
    assert!(making <= most && making > 0.95 * most, "{making}");
    let empty = Triangulation::empty(0.0, Known::everything());
    assert!(empty.is_empty() && empty.vertices().len() == 0);
    assert_eq!(empty.held(), size_of::<Triangulation>());
}

/// The caller can stop it, and a scale of X unlike that of Y is an error.
#[test]
fn it_stops_and_refuses() {
    let cloud = cloud(&[([0, 0, 0], 0), ([300, 0, 300], 0), ([0, 400, 0], 0)]);
    let known = Known::everything;
    let stopped = Triangulation::new(&cloud, None, "Z", 0.0, known(), &|| true);
    let error = stopped.unwrap_err();
    assert_eq!(error, delaunay::Error::Stopped);
    assert!(matches!(of_run(error), Error::Stopped));
    let mut apart = cloud;
    let [x, _, z] = apart.schema().coordinates();
    apart.set_coordinates([x, Scaling::new(1e-12, 0.0).unwrap(), z]);
    let refused = Triangulation::new(&apart, None, "Z", 0.0, known(), &|| false);
    assert!(matches!(of_run(refused.unwrap_err()), Error::Stage(_)));
}

/// An attribute can hold what is no number: there is no value then, and a corner
/// without one takes it from no other triangle.
#[test]
fn a_value_that_is_no_number_is_none() {
    let corners = [
        ([0, 0, 0], 0),
        ([0, 200, 0], 0),
        ([200, 0, 0], 0),
        ([200, 201, 0], 0),
    ];
    let mut cloud = cloud(&corners);
    cloud.add_attribute(canonical::GPS_TIME).unwrap();
    let ValuesMut::F64(column) = cloud.values_mut(4) else {
        panic!("the time")
    };
    column.copy_from_slice(&[f64::NAN, 1.0, 1.0, 1.0]);
    let made = made(&cloud, "gpstime", 0.0, Known::everything());
    let mut lookup = made.lookup();
    let of = |value| Found {
        value,
        is_sure: true,
        is_outside: false,
        is_surely_outside: false,
    };
    assert_eq!(lookup.find(0.5, 0.5), of(None));
    assert_eq!(lookup.find(1.5, 1.5), of(Some(1.0)));
}

/// The heights as they were read, by the way back.
#[test]
fn the_highest_point_that_was_read() {
    let cloud = cloud(&[([0, 0, -700], 0), ([300, 0, 300], 0)]);
    let rows = [
        [1.0, 0.0, 0.0, 5.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 100.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let numbers: Vec<f64> = rows.into_iter().flatten().collect();
    let lifted = Matrix::new(numbers.try_into().unwrap()).unwrap();
    assert!((highest(&cloud, &lifted) - 107.0).abs() < 1e-9);
}

/// D336: the order of the points decides nothing, also of those at one place and one
/// height, and one without a number counts after all others there. Two chunks that read
/// the files at their common place in different orders so agree.
#[test]
fn the_order_of_equal_points_decides_nothing() {
    let values = [f64::NAN, -0.0, 7.0, 0.0, -3.0, f64::NAN];
    // Four corners with points of one height, of which only the values differ; the last
    // of them without any number.
    let at = |corner: usize| [[0, 0, 5], [0, 200, 5], [200, 0, 5], [200, 210, 5]][corner];
    let mut all: Vec<(usize, f64)> = Vec::new();
    for corner in 0..4 {
        let of = match corner {
            0 => &values[..],
            1 => &values[..2],
            2 => &[-0.0, 0.0, -1.0],
            _ => &[f64::NAN, f64::NAN],
        };
        all.extend(of.iter().map(|value| (corner, *value)));
    }
    for (corners, has_triangles) in [(4, true), (2, false)] {
        let all: Vec<_> = all.iter().filter(|p| p.0 < corners).copied().collect();
        for turned in 0..2 * all.len() {
            let mut all = all.clone();
            if turned >= all.len() {
                all.reverse();
            }
            let by = turned % all.len();
            all.rotate_left(by);
            let points: Vec<_> = all.iter().map(|(corner, _)| (at(*corner), 0)).collect();
            let mut cloud = cloud(&points);
            cloud.add_attribute(canonical::GPS_TIME).unwrap();
            let ValuesMut::F64(column) = cloud.values_mut(4) else {
                panic!("the time")
            };
            (column.iter_mut().zip(&all)).for_each(|(v, (_, value))| *v = *value);
            let made = made(&cloud, "gpstime", 0.0, Known::everything());
            assert_eq!(made.has_triangles(), has_triangles);
            let mut found: Vec<_> = made.vertices().collect();
            found.sort_by(|a, b| a[..2].partial_cmp(&b[..2]).unwrap());
            let found: Vec<u64> = found.iter().map(|v| v[2].to_bits()).collect();
            // A cloud reads -0 as 0.
            let expected = [7.0, 0.0, 0.0, f64::NAN].map(f64::to_bits);
            assert_eq!(found, expected[..corners], "{turned}");
        }
    }
}

/// ST-13: a point outside all triangles takes the value of the nearest vertex that has
/// one, of equally near ones that with the smaller X, then the smaller Y, against a look
/// at every vertex: with triangles, on a line and for one point, for scales of either sign.
#[test]
fn outside_the_nearest_vertex_counts() {
    let mut r = Random::new(5);
    let mut ties = 0;
    for round in 0..60 {
        let mut at = |n: u32| 10 * r.below(n) as i32;
        let points: Vec<_> = (0..[1, 2, 30, 30][round % 4])
            .map(|k| {
                let [x, y] = [at(8), at(8)];
                ([x, if round % 4 == 2 { 40 } else { y }, k * 3], k as u16)
            })
            .collect();
        let mut cloud = cloud(&points);
        let [_, y, z] = cloud.schema().coordinates();
        if round % 3 == 1 {
            let down = Scaling::new(-STEP, 5.0).unwrap();
            cloud.set_coordinates([down, y, z]);
        }
        let scaling: [Scaling; 2] = [cloud.schema().coordinates()[0], y];
        let made = made(&cloud, "Z", 0.0, Known::everything());
        assert_eq!(made.has_triangles(), round % 4 == 3);
        let heights = heights_of(&made);
        assert!(!heights.is_empty());
        let mut lookup = made.lookup();
        // In steps, exact.
        let steps = |v: f64, axis: usize| {
            ((v - scaling[axis].offset()) / scaling[axis].scale()).round() as i64
        };
        for _ in 0..200 {
            let stored = [0; 2].map(|_| 5 * r.below(30) as i32 - 40);
            let [x, y] = [0, 1].map(|axis| scaling[axis].coordinate(stored[axis]));
            if !lookup.find(x, y).is_outside {
                continue;
            }
            let near = made.vertices().map(|[vx, vy, value]| {
                let away = [steps(vx, 0), steps(vy, 1)];
                let away = [0, 1].map(|axis| (away[axis] - i64::from(stored[axis])).pow(2));
                (away[0] + away[1], vx, vy, value)
            });
            let mut near: Vec<_> = near.collect();
            near.sort_by(|a, b| {
                (a.0.cmp(&b.0))
                    .then(a.1.total_cmp(&b.1))
                    .then(a.2.total_cmp(&b.2))
            });
            ties += usize::from(near.len() > 1 && near[0].0 == near[1].0);
            let found = heights.at(&mut lookup, stored, scaling);
            assert_eq!(found, (Some(near[0].3), true), "{round} {stored:?}");
            // By its coordinates alone, as for a cloud that is stored otherwise.
            let other = [0, 1].map(|axis| Scaling::new(1e-3, scaling[axis].offset()).unwrap());
            let by_place = [0, 1].map(|axis| {
                let c = [x, y][axis] - other[axis].offset();
                (c / 1e-3).round() as i32
            });
            if near.len() == 1 || near[0].0 != near[1].0 {
                assert_eq!(heights.at(&mut lookup, by_place, other).0, found.0);
            }
        }
    }
    assert!(ties > 200, "{ties}");
}

/// A vertex without a value is none to a point outside, and without any there is nothing.
#[test]
fn a_vertex_without_a_value_is_not_the_nearest() {
    let mut cloud = cloud(&[([0, 0, 0], 0), ([100, 0, 0], 0)]);
    cloud.add_attribute(canonical::GPS_TIME).unwrap();
    let scaling = [cloud.schema().coordinates()[0]; 2];
    for (times, right) in [
        ([f64::NAN, 7.0], Some(7.0)),
        ([f64::INFINITY, f64::NAN], None),
    ] {
        let ValuesMut::F64(column) = cloud.values_mut(4) else {
            panic!("the time")
        };
        column.copy_from_slice(&times);
        let made = made(&cloud, "gpstime", 0.0, Known::everything());
        let heights = heights_of(&made);
        assert_eq!(heights.is_empty(), right.is_none());
        let found = heights.at(&mut made.lookup(), [-5, 0], scaling);
        assert_eq!(found, (right, true));
    }
    let empty = Triangulation::empty(0.0, Known::everything());
    let heights = heights_of(&empty);
    assert!(heights.is_empty());
    assert_eq!(
        heights.at(&mut empty.lookup(), [0, 0], scaling),
        (None, true)
    );
}

/// ST-11: a point beside all triangles is not sure while a place nearer than the nearest
/// vertex that the chunk read is one that it did not.
#[test]
fn a_nearer_vertex_that_was_not_read_makes_a_height_unsure() {
    let bounds = |b: [f64; 4]| BoundingBox::new(b[0], b[1], b[2], b[3]).unwrap();
    let sources = [[0.0, 0.0, 50.0, 100.0], [50.0, 0.0, 100.0, 100.0]].map(|b| Source {
        stem: "s".into(),
        bounds: bounds(b),
    });
    let cutting = Cutting {
        chunk: 0.0,
        queries: &[],
        noprocess: None,
        buffer: Buffer::new(20.0, []).unwrap(),
    };
    let chunks = Chunks::new(sources.into(), &cutting).unwrap();
    let chunk = chunks.iter().next().unwrap();
    let read = [
        ([700, 2800, 0], 1),
        ([1250, 3600, 0], 1),
        ([2000, 500, 0], 1),
    ];
    let mut all = read.to_vec();
    all.push(([7100, 6000, 0], 9));
    let scaling = [Scaling::new(STEP, 0.0).unwrap(); 2];
    let at = |points: &[_], known| {
        let made = made(&cloud(points), "Intensity", 0.0, known);
        let mut lookup = made.lookup();
        // Whatever was not read, no triangle can hold this place.
        assert!(lookup.find(40.0, 90.0).is_surely_outside);
        heights_of(&made).at(&mut lookup, [4000, 9000], scaling)
    };
    let known = Known::new(&chunks, &chunk, (None, &[]), STEP, 0.0, 0.0);
    assert_eq!(at(&read, known), (Some(1.0), false));
    assert_eq!(at(&all, Known::everything()), (Some(9.0), true));
}

/// A point exactly on the outline of the triangles lies in them: its value is that between
/// the corners, not that of the nearest one.
#[test]
fn a_point_on_the_outline_is_within_it() {
    let corners = [([0, 0, 0], 0), ([1000, 2000, 0], 10), ([2000, 0, 0], 20)];
    let made = made(&cloud(&corners), "Intensity", 0.0, Known::everything());
    let heights = heights_of(&made);
    let scaling = [Scaling::new(STEP, 0.0).unwrap(); 2];
    let mut lookup = made.lookup();
    for (stored, right) in [
        // On each side, one of them level, and at a corner.
        ([500, 1000], 5.0),
        ([1500, 1000], 15.0),
        ([500, 0], 5.0),
        ([1000, 2000], 10.0),
        // A step beside a side the nearest corner counts.
        ([500, -1], 0.0),
    ] {
        let found = heights.at(&mut lookup, stored, scaling);
        assert_eq!(found, (Some(right), true), "{stored:?}");
    }
}

/// EN-45: whoever asks for the heights can stop, at each question.
#[test]
fn heights_can_be_stopped() {
    let made = made(
        &cloud(&points(&mut Random::new(3))),
        "Z",
        0.0,
        Known::everything(),
    );
    let asked = AtomicUsize::new(0);
    let count = || asked.fetch_add(1, Ordering::Relaxed);
    let ask = || {
        count();
        false
    };
    assert!(Heights::new(&made, &ask).unwrap().is_some());
    let questions = asked.load(Ordering::Relaxed);
    assert!(questions > 1);
    for after in 0..questions {
        asked.store(0, Ordering::Relaxed);
        let stop = || count() >= after;
        assert!(Heights::new(&made, &stop).unwrap().is_none(), "{after}");
    }
}
