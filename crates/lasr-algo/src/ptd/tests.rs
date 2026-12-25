use super::*;

/// SplitMix64.
struct Random(u32);

impl Random {
    fn below(&mut self, n: u64) -> i32 {
        self.0 += 1;
        (mix(self.0) % n) as i32
    }
}

fn scales(scale: f64) -> [Scaling; 3] {
    [Scaling::new(scale, 0.0).unwrap(); 3]
}

type Columns = [Vec<i32>; 3];

fn of(columns: &Columns, scaling: [Scaling; 3], mask: Option<&Mask>, p: &Parameters) -> Classes {
    let [x, y, z] = columns;
    classify([x, y, z], scaling, mask, p, &|| false).unwrap()
}

/// Rough ground of 40 m with steps of 1 mm, with many points far below and above.
fn rough(points: usize) -> Columns {
    let mut r = Random(1);
    let mut columns = Columns::default();
    for _ in 0..points {
        let (x, y) = (r.below(40_000), r.below(40_000));
        let mut z = x / 20 + r.below(20) * 10;
        if r.below(6) == 0 {
            z += r.below(5000) - 2500;
        }
        for (column, v) in columns.iter_mut().zip([x, y, z]) {
            column.push(v);
        }
    }
    columns
}

const STEEP: Parameters = Parameters {
    distance: 2.0,
    angle: 80.0,
    res: 4.0,
    spacing: 0.25,
    buffer: 30.0,
    max_iter: 50,
    outlier: 0.75,
};

#[test]
fn outliers_are_those_of_one_loop_over_the_vertices() {
    let columns = rough(1500);
    let [x, y, _] = &columns;
    let scaling = scales(0.001);
    let end = |of: fn(f64, f64) -> f64| {
        [x, y].map(|c| c.iter().map(|&v| f64::from(v)).reduce(of).unwrap())
    };
    let cloud = Cloud {
        columns: columns.each_ref().map(|c| &c[..]),
        scaling,
        plane: Plane::new(scaling[0], scaling[1]).unwrap(),
        bounds: [end(f64::min), end(f64::max)],
    };
    let on = &Stop::new(&|| false);
    let candidates = cloud.candidates(None, STEEP.spacing, on).unwrap();
    let seeds = cloud.seeds(&candidates, STEEP.res, on).unwrap();
    let mut ground = Ground::new(cloud, candidates, &STEEP);
    ground.start(&seeds, &STEEP, on).unwrap();
    ground.densify(&STEEP, on).unwrap();
    let around = ground.around(&STEEP, on).unwrap();
    let mut want = vec![false; ground.vertices.len()];
    let mut asked = 0;
    for _ in 0..2 {
        let before = want.clone();
        for v in 0..want.len() {
            if !want[v] {
                want[v] = ground.is_outlier(v, &around[v], &want, 0.75);
                asked += usize::from(want[v] != ground.is_outlier(v, &around[v], &before, 0.75));
            }
        }
    }
    assert_eq!(ground.outliers(&STEEP, on).unwrap(), want);
    // Those found in the same pass made a difference.
    let found = want.iter().filter(|&&o| o).count();
    assert!(found > 50 && asked > 3, "{found} {asked}");
}

#[test]
fn neither_threads_nor_the_order_of_the_points_change_the_classes() {
    let columns = rough(1500);
    let want = of(&columns, scales(0.001), None, &STEEP);
    assert!(want.ground.len() > 300 && want.outliers.len() > 20);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let one = pool.install(|| of(&columns, scales(0.001), None, &STEEP));
    assert_eq!(one, want);

    let mut order: Vec<u32> = (0..1500).collect();
    order.sort_unstable_by_key(|&p| mix(p + 77));
    let mixed = columns
        .each_ref()
        .map(|c| order.iter().map(|&p| c[p as usize]).collect());
    let got = of(&mixed, scales(0.001), None, &STEEP);
    let back = |points: Vec<u32>| {
        let mut points: Vec<u32> = points.into_iter().map(|p| order[p as usize]).collect();
        points.sort_unstable();
        points
    };
    assert_eq!(back(got.ground), want.ground);
    assert_eq!(back(got.outliers), want.outliers);
}

#[test]
fn a_caller_can_stop_it_at_every_ask() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let columns = rough(1500);
    let [x, y, z] = &columns;
    let until = |last: usize| {
        let asks = AtomicUsize::new(0);
        let stop = || asks.fetch_add(1, SeqCst) >= last;
        let found = classify([x, y, z], scales(0.001), None, &STEEP, &stop);
        (found, asks.into_inner())
    };
    let (all, asks) = until(usize::MAX);
    assert!(all.is_ok() && asks > 12, "{asks}");
    for last in 0..asks {
        let (found, asked) = until(last);
        assert_eq!(found, Err(Error::Stopped), "{last} of {asks}");
        // Threads that ask at the same time, and none after that.
        assert!(asked <= last + 1 + rayon::current_num_threads());
    }
    // Of the sort the asks come with the number of elements.
    let mut many: Vec<u32> = (0..100_000).map(|k| mix(k) as u32).collect();
    let before = many.clone();
    like_cpp::sort(&mut many, |a, b| a < b, &|| true);
    assert_eq!(many, before);
}

#[test]
fn the_memory_follows_the_cells_where_points_are_dense() {
    let bounds = |side: f64| BoundingBox::new(10.5, 10.5, 10.5 + side, 10.5 + side).unwrap();
    let of = |points, side| memory(points, &bounds(side), &Parameters::default());
    // 42 columns, from 10 on, and as many rows; far apart each point is a candidate.
    let few = of(42 * 42, 10.0);
    assert_eq!(of(4000, 10.0), few);
    assert!(of(42 * 42 - 1, 10.0) < few);
    assert!(of(42 * 42, 1e6) > few && of(4000, 1e6) > of(42 * 42, 1e6));
    assert_eq!(of(1_000_000, 10.0), 24_000_000 + 8 * 42 * 42);
    assert!(of(u64::MAX, 1e6) == u64::MAX);
}

#[test]
fn of_a_cell_the_lowest_point_counts_and_then_the_first() {
    // Three cells of 0.25, no two within `res`.
    let columns = [
        vec![1000, 1010, 1020, 90_000, 90_001, 50_000],
        vec![1000, 1010, 1020, 1000, 1000, 90_000],
        vec![500, 300, 300, 10, 20, 0],
    ];
    let p = Parameters {
        max_iter: 0,
        res: 10.0,
        ..Parameters::default()
    };
    assert_eq!(of(&columns, scales(0.001), None, &p).ground, [1, 3, 5]);
    let mask = Mask::from_fn(6, |p| p != 1 && p != 3);
    let masked = of(&columns, scales(0.001), Some(&mask), &p);
    assert_eq!(masked.ground, [2, 4, 5]);
    // Heights that fall as the stored numbers grow.
    let [x, y, _] = scales(0.001);
    let down = [x, y, Scaling::new(-0.001, 0.0).unwrap()];
    assert_eq!(of(&columns, down, None, &p).ground, [0, 4, 5]);
}

#[test]
fn a_point_at_the_limit_is_not_ground() {
    // One seed, a ring as high, and a point 1 above and beside it.
    let columns = [vec![0, 1], vec![0, 0], vec![0, 1]];
    let ground = |distance, angle| {
        let p = Parameters {
            distance,
            angle,
            max_iter: 1,
            ..Parameters::default()
        };
        of(&columns, scales(1.0), None, &p).ground.len()
    };
    assert_eq!(ground(1.0, 89.0), 1);
    assert_eq!(ground(1.0 + 1e-9, 89.0), 2);
    assert_eq!(ground(2.0, 45.0), 1);
    assert_eq!(ground(2.0, 45.0 + 1e-9), 2);
}

#[test]
fn triangles_shorter_than_the_spacing_are_not_refined() {
    let [a, b, c] = [[0.0; 3], [0.0, 1.0, 0.0], [0.0, 0.0, 2.0]];
    for corners in [[a, b, c], [b, c, a], [c, a, b]] {
        assert!((longest2(corners) - 5.0).abs() < 1e-12);
    }
    // Four points around the corner of four cells of 10, the last, a little
    // higher, in the triangle of the others; two that make the box, and one that is
    // the seed in its place in the second grid.
    let columns = [
        vec![990, 1010, 990, 1001, 0, 3000, 2400],
        vec![990, 990, 1020, 1001, 0, 3000, 1200],
        vec![0, 0, 0, 10, 50, 50, 0],
    ];
    let ground = |spacing| {
        let p = Parameters {
            angle: 89.0,
            res: 20.0,
            spacing,
            max_iter: 9,
            ..Parameters::default()
        };
        of(&columns, scales(0.01), None, &p).ground
    };
    assert_eq!(ground(10.0)[..3], [0, 1, 2]);
    assert!(!ground(10.0).contains(&3));
    assert!(ground(0.1).starts_with(&[0, 1, 2, 3]));
}

#[test]
fn three_vertices_are_enough_for_an_outlier() {
    let columns = [vec![0, 30, 60, 30], vec![0, 60, 0, 20], vec![0, 0, 0, 40]];
    let p = Parameters {
        res: 1.0,
        buffer: 0.0,
        max_iter: 1,
        ..Parameters::default()
    };
    // The first is far from the plane of the others, which then are two.
    assert_eq!(of(&columns, scales(1.0), None, &p).outliers, [0]);
}

#[test]
fn the_ring_has_a_point_at_each_corner_at_least() {
    let p = Parameters {
        res: 500.0,
        ..Parameters::default()
    };
    let corners = ring([[0.0, 0.0], [10.0, 20.0]], &p);
    let want = [[-29.0, -29.0], [-29.0, 49.0], [39.0, -29.0], [39.0, 49.0]];
    assert_eq!(corners.len(), 4);
    for (at, want) in corners.iter().zip(want) {
        assert!((0..2).all(|k| (at[k] - want[k]).abs() <= 0.5), "{at:?}");
    }
    let many = ring([[0.0, 0.0], [1e9, 1e9]], &p);
    assert_eq!(many.len(), 4000);
}

#[test]
fn passes_go_on_while_they_add_one_point_to_2000() {
    assert!(goes_on(1, 2000) && !goes_on(1, 2001) && !goes_on(0, 1));
}

#[test]
fn a_place_above_a_triangle_has_a_distance_and_an_angle() {
    let corners = [[0.0, 0.0, 5.0], [0.0, 4.0, 5.0], [3.0, 0.0, 5.0]];
    let (distance, angle) = above([1.0, 1.0, 6.0], corners).unwrap();
    assert!((distance - 1.0).abs() < 1e-12);
    // From the nearest corner, √2 away.
    assert!((angle - (0.5_f64.sqrt()).atan().to_degrees()).abs() < 1e-9);
    // As far below, and on a corner.
    assert_eq!(above([1.0, 1.0, 4.0], corners), Some((distance, angle)));
    assert_eq!(above([0.0, 0.0, 7.0], corners), Some((2.0, 90.0)));
    // Beside it, and a triangle that is a line.
    assert_eq!(above([3.0, 3.0, 5.0], corners), None);
    assert_eq!(above([1.0, 1.0, 1.0], [[0.0; 3], [1.0; 3], [2.0; 3]]), None);
}

#[test]
fn hostile_points_are_classified() {
    let (lo, hi) = (i32::MIN, i32::MAX);
    let p = Parameters::default();
    let clouds: [[Vec<i32>; 3]; 6] = [
        [vec![], vec![], vec![]],
        [vec![0; 40], vec![0; 40], (0..40).collect()],
        [(0..60).map(|i| 500 * i).collect(), vec![0; 60], vec![7; 60]],
        [
            vec![lo, hi, lo, hi, 0, lo + 1],
            vec![lo, hi, hi, lo, 0, lo + 1],
            vec![lo, hi, 0, 0, 0, 5],
        ],
        [vec![hi; 3], vec![lo; 3], vec![hi; 3]],
        rough(300),
    ];
    for columns in clouds {
        let len = columns[0].len();
        for scale in [0.01, -0.01, 1e-7, 1e3] {
            for buffer in [0.0, 0.5, 30.0] {
                let p = Parameters { buffer, ..p };
                let classes = of(&columns, scales(scale), None, &p);
                let mut all = [classes.ground, classes.outliers].concat();
                all.sort_unstable();
                assert!(all.windows(2).all(|w| w[0] < w[1]));
                assert!(all.iter().all(|&p| (p as usize) < len));
            }
        }
    }
    // One place has one candidate, the lowest, and it is ground.
    let one = [vec![5; 9], vec![5; 9], (0..9).rev().collect()];
    assert_eq!(of(&one, scales(0.01), None, &p).ground, [8]);
    // A point at the end of the numbers is none, though it is a seed.
    let ends = [vec![lo, 0], vec![0, 0], vec![0, 0]];
    assert_eq!(of(&ends, scales(0.01), None, &p).ground, [1]);
}

#[test]
fn parameters_out_of_range_are_errors() {
    let columns = rough(20);
    let [x, y, z] = &columns;
    let go = |p: Parameters| classify([x, y, z], scales(0.001), None, &p, &|| false);
    let p = Parameters::default();
    for (name, wrong) in [
        ("distance", Parameters { distance: 0.0, ..p }),
        (
            "distance",
            Parameters {
                distance: f64::NAN,
                ..p
            },
        ),
        ("angle", Parameters { angle: 90.1, ..p }),
        (
            "angle",
            Parameters {
                angle: f64::NAN,
                ..p
            },
        ),
        (
            "res",
            Parameters {
                res: f64::INFINITY,
                ..p
            },
        ),
        ("spacing", Parameters { spacing: 0.0, ..p }),
        (
            "spacing",
            Parameters {
                spacing: 1e-300,
                ..p
            },
        ),
        ("buffer_size", Parameters { buffer: -1.0, ..p }),
        ("outlier", Parameters { outlier: 0.0, ..p }),
    ] {
        match go(wrong) {
            Err(Error::Parameter { name: found, .. }) => assert_eq!(found, name),
            other => panic!("{name}: {other:?}"),
        }
    }
    let error = go(Parameters { spacing: 0.0, ..p }).unwrap_err();
    assert_eq!(
        error.to_string(),
        "\"spacing\" is 0 and has to be a number above 0"
    );
    assert!(go(Parameters { angle: 0.0, ..p }).is_ok());
    let apart = [1.0, 1e-9, 1.0].map(|s| Scaling::new(s, 0.0).unwrap());
    let error = classify([x, y, z], apart, None, &p, &|| false).unwrap_err();
    assert!(matches!(error, Error::ScalesApart(_)));
}
