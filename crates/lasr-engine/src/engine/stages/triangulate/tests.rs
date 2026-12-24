//! What a [`Triangulation`] says of places, against one of all points.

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
    Triangulation::new(cloud, None, attribute, max_edge, known, &Alone, &|| false)
        .unwrap()
        .0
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
    let mut r = Random::new(77);
    let bounds = |b: [f64; 4]| BoundingBox::new(b[0], b[1], b[2], b[3]).unwrap();
    let whole = bounds([0.0, 0.0, 100.0, 100.0]);
    let (mut sure, mut unsure, mut wrong) = ([0; 4], 0, 0);
    let mut by_edge = 0;
    for round in 0..240 {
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
            let judged = if round % 5 == 0 { 4.0 } else { 0.0 };
            // Within reach of a place of the catalog that the chunk did not read.
            let is_near = |(p, _): &([i32; 3], u16)| {
                let is_missing = |k: u32| {
                    let (s, c) = (f64::from(k % 32) / 32.0 * std::f64::consts::TAU).sin_cos();
                    let away = judged * f64::from(1 + k / 32) / 4.0;
                    let x = f64::from(p[0]) * STEP + c * away;
                    let y = f64::from(p[1]) * STEP + s * away;
                    let is_there = [x, y].iter().all(|v| (0.0..=100.0).contains(v));
                    is_there && !region.contains(x, y)
                };
                judged > 0.0 && (0..128).any(is_missing)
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
    }
    // With a value, without one in the hull, and beyond it; and those that are not sure
    // are often wrong indeed.
    assert!(
        sure[0] > 1000 && sure[1] > 5000 && sure[2] > 200,
        "{sure:?}"
    );
    assert!(wrong > 1000 && unsure < 8 * wrong, "{unsure} {wrong}");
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
    let stopped = Triangulation::new(&cloud, None, "Z", 0.0, known(), &Alone, &|| true);
    let error = stopped.unwrap_err();
    assert_eq!(error, delaunay::Error::Stopped);
    assert!(matches!(of_run(error), Error::Stopped));
    let mut apart = cloud;
    let [x, _, z] = apart.schema().coordinates();
    apart.set_coordinates([x, Scaling::new(1e-12, 0.0).unwrap(), z]);
    let refused = Triangulation::new(&apart, None, "Z", 0.0, known(), &Alone, &|| false);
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

/// A triangle of a feature, by its corners in steps.
type Corners = [[i64; 3]; 3];

/// The triangles of the features of a chunk, in their order, and the area of its outline,
/// in square steps, twice; and how many of them are not sure.
fn own(made: &Triangulation) -> (Vec<Corners>, i128, u64) {
    let triangles = made.own();
    let (count, unsure) = (triangles.len(), triangles.unsure());
    let step = |v: f64| (v / STEP).round() as i64;
    let area = |ring: &[[i64; 2]]| -> i128 {
        let twice = ring.windows(2).map(|pair| {
            let [[ax, ay], [bx, by]] = [pair[0], pair[1]].map(|at| at.map(i128::from));
            ax * by - bx * ay
        });
        twice.sum()
    };
    let outline = triangles.outline();
    let covered = outline
        .iter()
        .flat_map(|geometry| geometry.lines())
        .map(|ring| {
            let ring: Vec<_> = ring.iter().map(|p| [step(p.x), step(p.y)]).collect();
            area(&ring)
        });
    let covered = covered.sum();
    let mut all = Vec::new();
    for mesh in triangles.meshes(None) {
        for ring in mesh.lines() {
            let corners = |k: usize| {
                let p = ring[k];
                [step(p.x), step(p.y), step(p.z.unwrap())]
            };
            assert!(ring.len() == 4 && ring[0] == ring[3]);
            let corners = [0, 1, 2].map(corners);
            // Counterclockwise, from the first by X and then Y.
            let flat = [0, 1, 2, 0].map(|k| [corners[k][0], corners[k][1]]);
            assert!(area(&flat) > 0 && flat[0] < flat[1] && flat[0] < flat[2]);
            all.push(corners);
        }
    }
    assert!(all.is_sorted());
    assert_eq!(all.len(), count);
    (all, covered, unsure)
}

/// The owner of a chunk without neighbours.
struct Alone;

impl Owners for Alone {
    fn is_first(&self, _: [f64; 3]) -> bool {
        true
    }

    fn others_own(&self, _: [f64; 3]) -> bool {
        false
    }
}

/// ST-33, ST-34 and D388: the triangles that the chunks own are those of all points that
/// have a corner of a chunk, each once, and the outlines cover what these do; for chunks
/// by file, of which some have points that others have too, also when one makes no chunk,
/// by grid, and by queries, whose edges triangles cross. Without the points that it needs a
/// chunk says so.
#[test]
#[cfg_attr(miri, ignore = "many points")]
fn each_triangle_is_of_one_chunk() {
    let mut r = Random::new(31);
    let bounds = |b: [f64; 4]| BoundingBox::new(b[0], b[1], b[2], b[3]).unwrap();
    // The points of the lattice at the edge of two files are in both, and so are all that
    // two boxes hold.
    let boxes = [
        [0.0, 0.0, 50.0, 100.0],
        [50.0, 0.0, 100.0, 60.0],
        [45.0, 60.0, 100.0, 100.0],
    ];
    let holds = |b: &[f64; 4], p: &([i32; 3], u16)| {
        let [x, y] = [p.0[0], p.0[1]].map(|v| f64::from(v) * STEP);
        b[0] <= x && x <= b[2] && b[1] <= y && y <= b[3]
    };
    let twice = |[a, b, c]: &Corners| {
        let to = |p: &[i64; 3]| [p[0] - a[0], p[1] - a[1]].map(i128::from);
        let (b, c) = (to(b), to(c));
        b[0] * c[1] - b[1] * c[0]
    };
    let (mut whole_runs, mut unsure, mut left) = (0, 0, 0);
    for round in 0..48 {
        let all = points(&mut r);
        let sources = boxes.map(|b| Source {
            stem: "s".into(),
            bounds: bounds(b),
        });
        let (x, y, radius) = (70.0 + r.unit() * 10.0, 60.0, 10.0 + r.unit() * 9.0);
        let queries = [
            Query::Rectangle(bounds([10.0, 20.0, 30.0, 60.0 + r.unit() * 60.0])),
            Query::Rectangle(bounds([30.01, 10.0, 45.0, 50.0])),
            Query::Circle { x, y, radius },
        ];
        let way = round % 4;
        let width = [100.0, 30.0, 8.0][round / 4 % 3];
        let noprocess = [false, true, false];
        let cutting = Cutting {
            chunk: if way == 1 { 30.0 } else { 0.0 },
            queries: if way == 2 { &queries } else { &[] },
            noprocess: (way == 3).then_some(&noprocess[..]),
            buffer: Buffer::new(width, []).unwrap(),
        };
        let chunks = Chunks::new(sources.into(), &cutting).unwrap();
        let max_edge = [0.0, 9.0, -9.0][round / 12 % 3];
        let everywhere = made(&cloud(&all), "Z", max_edge, Known::everything());
        let (expected, _, none) = own(&everywhere);
        assert_eq!(none, 0);
        let (mut found, mut covered, mut not_sure) = (Vec::new(), 0, 0);
        // The places of the points that some chunk owns.
        let mut owned = std::collections::HashSet::new();
        for chunk in chunks.iter() {
            // Its own file first, as it is read.
            let (mut read, mut flags) = (Vec::new(), Vec::new());
            for source in chunk.sources() {
                let of_file = all.iter().filter(|p| holds(&boxes[source.index], p));
                let of_file: Vec<_> = of_file.copied().collect();
                let [x, y] = [0, 1].map(|k| of_file.iter().map(|p| p.0[k]).collect::<Vec<_>>());
                let mut places = Vec::new();
                let scaling = Scaling::new(STEP, 0.0).unwrap();
                let test = chunk.test(source.index, [scaling; 2]);
                test.places(&x, &y, &mut places);
                for (point, place) in of_file.into_iter().zip(places) {
                    if place == plan::Place::Dropped {
                        continue;
                    }
                    if place == plan::Place::Core {
                        owned.insert([point.0[0], point.0[1]].map(i64::from));
                    }
                    read.push(point);
                    flags.push(place == plan::Place::Buffer);
                }
            }
            let mut cloud = cloud(&read);
            for (flag, is_buffered) in cloud.flags_mut().iter_mut().zip(flags) {
                *flag |= if is_buffered {
                    lasr_core::flags::BUFFERED
                } else {
                    0
                };
            }
            let known = Known::new(&chunks, &chunk, (None, &[]), STEP, 0.0, 0.0);
            let owners = OfPlan {
                chunks: &chunks,
                chunk: &chunk,
                back: None,
                by: 2.0 * STEP,
                cores: OnceCell::new(),
            };
            let made = Triangulation::new(&cloud, None, "Z", max_edge, known, &owners, &|| false);
            let (triangles, area, unsure) = own(&made.unwrap().0);
            if unsure == 0 {
                for triangle in &triangles {
                    assert!(expected.binary_search(triangle).is_ok(), "{triangle:?}");
                }
            }
            not_sure += unsure;
            found.extend(triangles);
            covered += area;
        }
        unsure += u32::from(not_sure > 0);
        if width == 100.0 {
            let is_owned = |p: &[i64; 3]| owned.contains(&[p[0], p[1]]);
            let of_chunks = expected
                .iter()
                .filter(|corners| corners.iter().any(is_owned));
            let of_chunks: Vec<Corners> = of_chunks.copied().collect();
            left += expected.len() - of_chunks.len();
            assert_eq!(not_sure, 0);
            found.sort_unstable();
            assert_eq!(found, of_chunks, "round {round}");
            assert_eq!(covered, of_chunks.iter().map(twice).sum());
            whole_runs += 1;
        }
    }
    assert!(
        whole_runs == 16 && unsure > 10 && left > 1000,
        "{unsure} {left}"
    );
}

/// D375: a feature holds 50,000 triangles at most, and the next has those that follow.
#[test]
#[cfg_attr(miri, ignore = "many points")]
fn a_chunk_of_many_triangles_has_several_features() {
    // A lattice of n by m squares has 2 n m triangles, and a point beside it one more.
    let lattice = |n: i32, m: i32, more: &[[i32; 2]]| {
        let places = (0..=n).flat_map(|x| (0..=m).map(move |y| [x * 100, y * 100]));
        let points = places.chain(more.iter().copied());
        let points: Vec<_> = points.map(|[x, y]| ([x, y, x + y], 0)).collect();
        made(&cloud(&points), "Intensity", 0.0, Known::everything())
    };
    let sizes = |made: &Triangulation| -> Vec<usize> {
        let heights = vec![1.5; made.vertices().len()];
        let meshes = made.own().meshes(Some(&heights));
        let sizes = meshes.map(|mesh| {
            let mut positions = mesh.lines().flatten();
            assert!(positions.all(|p| p.z == Some(1.5)));
            mesh.lines().count()
        });
        sizes.collect()
    };
    assert_eq!(sizes(&lattice(250, 100, &[])), [50_000]);
    let one_more = lattice(250, 100, &[[-100, 50]]);
    let count = one_more.own().len();
    assert!(count > 50_000);
    assert_eq!(sizes(&one_more), [50_000, count - 50_000]);
    // Without a triangle there is no feature.
    for points in [vec![], vec![([0, 0, 0], 0), ([100, 0, 0], 0)]] {
        let made = made(&cloud(&points), "Z", 0.0, Known::everything());
        assert!(made.own().meshes(None).next().is_none() && made.own().outline().is_none());
    }
    let none = made(
        &cloud(&[([0, 0, 0], 0), ([300, 0, 0], 0), ([0, 400, 0], 0)]),
        "Z",
        1.0,
        Known::everything(),
    );
    assert!(none.own().meshes(None).next().is_none() && none.own().outline().is_none());
}
