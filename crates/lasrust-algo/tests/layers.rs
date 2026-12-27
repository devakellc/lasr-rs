//! The tops of the layers of a canopy (FX-38) against a plain implementation of the rule,
//! which looks at all the points and all the trees each time, and by hand.

// Miri would take hours.
#![cfg(not(miri))]

use lasrust_algo::layers::{BESIDE, Depth, Error, FirstReturns, Frame, Parameters, Top, find};
use lasrust_algo::tops::Windows;
use lasrust_algo::{Coordinates, Mask};
use lasrust_core::attribute::Scaling;

/// SplitMix64.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n as u64) as usize
    }

    fn one_of<T: Clone>(&mut self, values: &[T]) -> T {
        values[self.below(values.len())].clone()
    }
}

struct Cloud {
    points: Vec<[f64; 3]>,
    stored: [Vec<i32>; 3],
    first: Mask,
    core: Mask,
    area: f64,
}

const SCALE: f64 = 0.01;

impl Cloud {
    fn new(stored: &[[i32; 3]], is_first: impl Fn(usize) -> bool) -> Self {
        let scaling = Scaling::new(SCALE, 0.0).unwrap();
        let points: Vec<_> = stored
            .iter()
            .map(|p| p.map(|v| scaling.coordinate(v)))
            .collect();
        let is_core = |i: usize| points[i][0] >= 2.0;
        Self {
            stored: [0, 1, 2].map(|axis| stored.iter().map(|p| p[axis]).collect()),
            first: Mask::from_fn(points.len(), is_first),
            core: Mask::from_fn(points.len(), is_core),
            area: 60.0,
            points,
        }
    }

    fn find(&self, frame: &Frame, parameters: &Parameters, threads: usize) -> Vec<Top> {
        let scaling = [Scaling::new(SCALE, 0.0).unwrap(); 3];
        let coordinates = Coordinates::new([0, 1, 2].map(|i| &*self.stored[i]), scaling);
        let first = FirstReturns {
            are: Some(&self.first),
            core: &self.core,
            area: self.area,
        };
        let cell_of = |&point: &[f64; 3]| cell(frame, point).map_or(BESIDE, |cell| cell as u32);
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
        let all = Mask::all(self.points.len());
        let run = || {
            find(
                &coordinates,
                &all,
                Some(first),
                frame,
                self.points.iter().map(cell_of).collect(),
                parameters,
                &|| false,
            )
        };
        pool.build().unwrap().install(run).unwrap()
    }
}

fn cell(frame: &Frame, [x, y, _]: [f64; 3]) -> Option<usize> {
    let col = ((x - frame.corner[0]) / frame.res).floor() - f64::from(frame.first[1]);
    let row = ((frame.corner[1] - y) / frame.res).floor() - f64::from(frame.first[0]);
    let is_in = col >= 0.0 && row >= 0.0 && col < frame.ncols as f64 && row < frame.nrows as f64;
    is_in.then(|| row as usize * frame.ncols + col as usize)
}

/// A candidate: its cell, its place, whether of the first layer, its highest point.
type Candidate = (usize, [f64; 3], bool, f64);

fn plain(cloud: &Cloud, frame: &Frame, p: &Parameters) -> Vec<Top> {
    let count = frame.ncols * frame.nrows;
    let mut left: Vec<Vec<f64>> = vec![Vec::new(); count];
    for &point in &cloud.points {
        if let Some(cell) = cell(frame, point) {
            left[cell].push(point[2]);
        }
    }
    for of in &mut left {
        of.sort_by(f64::total_cmp);
    }
    let centre = |cell: usize| {
        let (row, col) = (cell / frame.ncols, cell % frame.ncols);
        let along = |first: u32, at: usize| (first as usize + at) as f64 + 0.5;
        let [x, y] = frame.corner;
        [
            x + along(frame.first[1], col) * frame.res,
            y - along(frame.first[0], row) * frame.res,
        ]
    };
    let flat = |a: usize, b: usize| {
        let along = |a: usize, b: usize| (a.abs_diff(b) as f64 * frame.res).powi(2);
        along(a / frame.ncols, b / frame.ncols) + along(a % frame.ncols, b % frame.ncols)
    };
    let mut candidates: Vec<Candidate> = Vec::new();
    for layer in 0.. {
        let height = |of: &Vec<f64>| {
            let last = of.last()?;
            let rank = 0.95 * (of.len() - 1) as f64;
            let low = of[rank as usize];
            let high = of[(rank as usize + 1).min(of.len() - 1)];
            Some(match p.use_max {
                true => *last,
                false => low + (high - low) * rank.fract(),
            })
        };
        let heights: Vec<Option<f64>> = left.iter().map(height).collect();
        if !heights.iter().flatten().any(|&h| h >= p.min_height) {
            break;
        }
        for cell in 0..count {
            let has = |cell: usize, all: &[Candidate]| all.iter().any(|c| c.0 == cell);
            let Some(h) = heights[cell].filter(|&h| h >= p.min_height) else {
                continue;
            };
            let half = p.windows.at(h) / 2.0;
            let excludes = |other: usize| {
                other != cell
                    && flat(cell, other) <= half * half
                    && heights[other].is_some_and(|of| of > h || of == h && has(other, &candidates))
            };
            if !has(cell, &candidates) && !(0..count).any(excludes) {
                let [x, y] = centre(cell);
                candidates.push((cell, [x, y, h], layer == 0, *left[cell].last().unwrap()));
            }
        }
        for (of, height) in left.iter_mut().zip(heights) {
            of.retain(|&z| height.is_some_and(|h| z < h - p.layer_thickness));
        }
    }
    let rules = &p.depth;
    let mut is_closed = false;
    let mut above: Vec<f64> = candidates.iter().map(|c| c.1[2]).collect();
    if rules.is_used() {
        let ones =
            (0..cloud.points.len()).filter(|&i| cloud.first.contains(i) && cloud.core.contains(i));
        let ones: Vec<f64> = ones.map(|i| cloud.points[i][2]).collect();
        let high = ones.iter().filter(|&&z| z > 2.0).count() as f64;
        let cover = high / ones.len() as f64;
        let radius = match ones.len() {
            0 => 3.0,
            n => (8.0 * cloud.area / n as f64 / std::f64::consts::PI)
                .sqrt()
                .clamp(1.0, 3.0),
        };
        is_closed = rules.cover_min == 0.0 || rules.cover_min > 0.0 && cover >= rules.cover_min;
        above.clear();
        candidates.retain(|&(_, at, is_first_layer, top)| {
            let far = |p: &[f64; 3]| (p[0] - at[0]).powi(2) + (p[1] - at[1]).powi(2);
            let is_in = |p: &[f64; 3]| cell(frame, *p).is_some() && far(p) <= radius * radius;
            let mut column: Vec<f64> = (cloud.points.iter().filter(|p| is_in(p)))
                .map(|p| p[2])
                .collect();
            column.sort_by(f64::total_cmp);
            let highest = column.last().copied().unwrap_or(top).max(top);
            let mut reached = top;
            for z in column.into_iter().filter(|&z| z > top) {
                if z - reached > 1.5 {
                    break;
                }
                reached = z;
            }
            let near = (0..cloud.points.len()).filter(|&i| {
                let p = &cloud.points[i];
                is_in(p) && far(p) <= 1.0 && (p[2] - top).abs() <= 1.0
            });
            let near: Vec<usize> = near.collect();
            let lit = near.iter().filter(|&&i| cloud.first.contains(i)).count();
            let is_lit = !near.is_empty() && lit as f64 / near.len() as f64 >= 0.75;
            let depth = highest - at[2];
            let stays = match is_first_layer {
                true => at[2] >= rules.zmin_surface,
                false => {
                    let is_shallow = rules.depth_max == 0.0
                        || depth <= rules.depth_max
                        || rules.lit_union && is_lit && depth <= 5.0;
                    at[2] >= rules.zmin && (!is_closed || is_shallow)
                }
            };
            if stays {
                above.push(reached);
            }
            stays
        });
    }
    let mut order: Vec<usize> = (0..candidates.len()).collect();
    order.sort_by(|&a, &b| {
        let ([ax, ay, az], [bx, by, bz]) = (candidates[a].1, candidates[b].1);
        [bz, ax, ay].partial_cmp(&[az, bx, by]).unwrap()
    });
    let mut trees: Vec<usize> = Vec::new();
    for i in order {
        let (_, at, is_first_layer, _) = candidates[i];
        let is_near = |&tree: &usize| {
            let of = candidates[tree].1;
            let flat = (at[0] - of[0]).powi(2) + (at[1] - of[1]).powi(2);
            match is_closed && rules.near_2d > 0.0 {
                true => flat < rules.near_2d.powi(2),
                false => {
                    flat < p.dist_2d.powi(2) || flat + (at[2] - of[2]).powi(2) < p.dist_3d.powi(2)
                }
            }
        };
        let is_exempt = is_closed && rules.near_2d == 0.0 && is_first_layer;
        if is_exempt || !trees.iter().any(is_near) {
            trees.push(i);
        }
    }
    let mut tops: Vec<Top> = (trees.into_iter())
        .map(|i| Top {
            cell: candidates[i].0 as u32,
            height: match rules.report_top {
                true => above[i],
                false => candidates[i].1[2],
            },
        })
        .collect();
    tops.sort_by_key(|top| top.cell);
    tops
}

fn default() -> Parameters {
    Parameters {
        windows: Windows::fixed(3.0).unwrap(),
        min_height: 2.0,
        layer_thickness: 0.5,
        dist_2d: 3.0,
        dist_3d: 5.0,
        use_max: false,
        depth: Depth::default(),
    }
}

#[test]
fn the_plain_rule_on_any_threads() {
    let mut random = Random(3);
    let mut layered = 0;
    for case in 0..400 {
        let step = random.one_of(&[1, 10, 100]);
        let n = random.below(400);
        let density = random.one_of(&[2, 3, 10]);
        let points: Vec<[i32; 3]> = (0..n)
            .map(|_| {
                let mut one = |top: usize| (random.below(top / step + 1) * step) as i32;
                [one(1200), -one(900), one(2500)]
            })
            .collect();
        let cloud = Cloud::new(&points, |i| i % density != 0);
        let res = random.one_of(&[1.0, 0.5, 2.0]);
        let frame = Frame {
            corner: [-4.0, 6.0],
            res,
            first: [(6.0 / res) as u32, (4.0 / res) as u32],
            ncols: random.one_of(&[(12.0 / res) as usize + 1, 5]),
            nrows: (9.0 / res) as usize + 1,
        };
        let depth = Depth {
            depth_max: random.one_of(&[0.0, 3.0, 8.0]),
            near_2d: random.one_of(&[0.0, 0.0, 2.0, 4.0]),
            zmin: random.one_of(&[0.0, 5.0]),
            zmin_surface: random.one_of(&[0.0, 10.0]),
            lit_union: random.below(2) == 0,
            cover_min: random.one_of(&[-1.0, 0.0, 0.5, 0.9]),
            report_top: random.below(2) == 0,
        };
        let table = Windows::table(4.0, 2.0, vec![1.0, 2.0, 2.5, 6.0]).unwrap();
        let parameters = Parameters {
            windows: random.one_of(&[Windows::fixed(3.0).unwrap(), table]),
            min_height: random.one_of(&[2.0, 0.0, 12.0]),
            layer_thickness: random.one_of(&[0.5, 0.05, 5.0]),
            dist_2d: random.one_of(&[3.0, 1.0, 0.1]),
            dist_3d: random.one_of(&[5.0, 2.0, 0.1]),
            use_max: random.below(2) == 0,
            depth: random.one_of(&[Depth::default(), depth]),
        };
        let expected = plain(&cloud, &frame, &parameters);
        layered += expected.len();
        for threads in [1, 8] {
            let found = cloud.find(&frame, &parameters, threads);
            assert_eq!(found, expected, "{case}: {parameters:?}");
        }
    }
    assert!(layered > 2000, "{layered}");
}

/// A small tree under a tall one, which the surface alone does not show.
#[test]
fn a_tree_under_another() {
    let mut points = Vec::new();
    for col in 0..9_i32 {
        // The crown of the tall one is over all of them.
        points.push([50 + 100 * col, -50, 2000 - 10 * (col - 4).abs()]);
        points.push([50 + 100 * col, -50, 900 - 50 * (col - 8).abs()]);
    }
    let cloud = Cloud::new(&points, |i| i % 2 == 0);
    let frame = Frame {
        corner: [0.0; 2],
        res: 1.0,
        first: [0; 2],
        ncols: 9,
        nrows: 1,
    };
    let parameters = Parameters {
        use_max: true,
        ..default()
    };
    let found = |parameters: &Parameters| -> Vec<(u32, f64)> {
        let tops = cloud.find(&frame, parameters, 1).into_iter();
        tops.map(|top| (top.cell, top.height)).collect()
    };
    assert_eq!(found(&parameters), [(4, 20.0), (8, 9.0)]);
    // In a closed stand it lies too deep, by 11 m.
    let mut deep = parameters.clone();
    deep.depth.cover_min = 0.0;
    deep.depth.depth_max = 10.0;
    assert_eq!(found(&deep), [(4, 20.0)]);
    deep.depth.depth_max = 11.0;
    assert_eq!(found(&deep), [(4, 20.0), (8, 9.0)]);
    // This stand is no closed one: no return is below 2 m, but no share is above 1.
    deep.depth.depth_max = 10.0;
    deep.depth.cover_min = 1.1;
    assert_eq!(found(&deep), [(4, 20.0), (8, 9.0)]);
}

#[test]
fn what_is_refused() {
    let cloud = Cloud::new(&[[50, -50, 500]], |_| true);
    let frame = Frame {
        corner: [0.0; 2],
        res: 1.0,
        first: [0; 2],
        ncols: 1,
        nrows: 1,
    };
    let scaling = [Scaling::new(SCALE, 0.0).unwrap(); 3];
    let coordinates = Coordinates::new([0, 1, 2].map(|i| &*cloud.stored[i]), scaling);
    let run = |parameters: &Parameters, stop: bool| {
        let all = Mask::all(1);
        find(
            &coordinates,
            &all,
            None,
            &frame,
            vec![0],
            parameters,
            &|| stop,
        )
    };
    let mut parameters = default();
    assert_eq!(run(&parameters, true), Err(Error::Stopped));
    assert_eq!(run(&parameters, false).unwrap().len(), 1);
    assert_eq!(parameters.reach(), 11.5);
    parameters.depth.cover_min = -2.0;
    let error = run(&parameters, false).unwrap_err();
    assert_eq!(error.to_string(), "`cover_min` must be a number from -1");
    parameters.dist_2d = 0.0;
    let error = run(&parameters, false).unwrap_err();
    assert_eq!(error.to_string(), "`dist_2d` must be a number above 0");
}
