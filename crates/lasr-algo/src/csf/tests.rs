//! The cloth against a plain translation of lasR's code that works on one
//! particle after the other, on random and on nasty clouds and for several
//! numbers of threads; and against lasR's own results (`tests/golden/csf`, made
//! by `tools/reference/run.sh csf`).

use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;

use super::*;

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

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())]
    }

    /// From 0 to below 1.
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

#[derive(Clone, Default)]
struct Cloud {
    x: Vec<f64>,
    y: Vec<f64>,
    z: Vec<f64>,
}

impl Cloud {
    fn new(points: &[[f64; 3]]) -> Self {
        let axis = |axis: usize| points.iter().map(|p| p[axis]).collect();
        Self {
            x: axis(0),
            y: axis(1),
            z: axis(2),
        }
    }

    fn points(&self) -> Points<'_> {
        Points {
            x: &self.x,
            y: &self.y,
            z: &self.z,
        }
    }

    fn classify(&self, parameters: &Parameters) -> Result<Vec<bool>, Error> {
        self.ground(parameters).map(|ground| ground.points)
    }

    fn ground(&self, parameters: &Parameters) -> Result<Ground, Error> {
        classify(
            &self.x,
            &self.y,
            &self.z,
            parameters,
            NonZeroUsize::MAX,
            &|| false,
        )
    }

    /// The bits of the heights of the cloth, made by this many threads at most.
    fn drape_by(&self, parameters: &Parameters, threads: usize) -> Vec<u64> {
        let threads = NonZeroUsize::new(threads).unwrap();
        let job = Job::new(parameters, threads, &|| false);
        let cloth = Cloth::of(self.points(), &job).unwrap();
        bits(&drape(self.points(), &cloth, &job).unwrap().0)
    }

    fn drape(&self, parameters: &Parameters) -> Vec<u64> {
        self.drape_by(parameters, usize::MAX)
    }
}

/// One that nobody stops.
fn job(parameters: &Parameters) -> Job<'_> {
    Job::new(parameters, NonZeroUsize::MAX, &|| false)
}

fn bits(values: &[f64]) -> Vec<u64> {
    values.iter().map(|v| v.to_bits()).collect()
}

fn on_threads<T: Send>(threads: usize, run: impl FnOnce() -> T + Send) -> T {
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
    pool.build().unwrap().install(run)
}

/// lasR's code as it stands: particles that hold their neighbours, moved one
/// after the other.
mod plain {
    use super::*;

    const NONE: f64 = -9_999_999_999.0;

    #[derive(Clone)]
    struct Particle {
        position: f64,
        last: f64,
        movable: bool,
        visited: bool,
        place: usize,
        own: f64,
        distance: f64,
        neighbours: Vec<usize>,
    }

    pub struct Plain {
        particles: Vec<Particle>,
        heights: Vec<f64>,
        width: usize,
        height: usize,
    }

    impl Plain {
        pub fn new(points: Points<'_>, parameters: &Parameters) -> Self {
            let step = f64::from(parameters.cloth_resolution);
            let least = |v: &[f64]| v.iter().copied().fold(f64::INFINITY, f64::min);
            let most = |v: &[f64]| v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let side = |v: &[f64]| ((most(v) - least(v)) / step).floor() as usize + 4;
            let (width, height) = (side(points.x), side(points.y));
            let (x0, y0) = (least(points.x) - 2.0 * step, least(points.y) - 2.0 * step);
            let start = -least(points.z) + 0.05;
            let particle = Particle {
                position: start,
                last: start,
                movable: true,
                visited: false,
                place: 0,
                own: NONE,
                distance: 9_999_999_999.0,
                neighbours: Vec::new(),
            };
            let mut plain = Self {
                particles: vec![particle; width * height],
                heights: Vec::new(),
                width,
                height,
            };
            for away in [1, 2] {
                for x in 0..width {
                    for y in 0..height {
                        let (right, above) = (x + away < width, y + away < height);
                        if right {
                            plain.join((x, y), (x + away, y));
                        }
                        if above {
                            plain.join((x, y), (x, y + away));
                        }
                        if right && above {
                            plain.join((x, y), (x + away, y + away));
                            plain.join((x + away, y), (x, y + away));
                        }
                    }
                }
            }
            for i in 0..points.x.len() {
                let (dx, dy) = (points.x[i] - x0, points.y[i] - y0);
                let (column, row) = ((dx / step + 0.5) as usize, (dy / step + 0.5) as usize);
                let particle = &mut plain.particles[row * width + column];
                let (dx, dy) = (
                    points.x[i] - (x0 + column as f64 * step),
                    points.y[i] - (y0 + row as f64 * step),
                );
                if dx * dx + dy * dy < particle.distance {
                    particle.distance = dx * dx + dy * dy;
                    particle.own = -points.z[i];
                }
            }
            for i in 0..plain.particles.len() {
                let height = if plain.particles[i].own > NONE {
                    plain.particles[i].own
                } else {
                    plain.by_scanline(i)
                };
                plain.heights.push(height);
            }
            plain
        }

        /// The bits of the heights of the ground, and the particles that a search
        /// left marked.
        pub fn ground(&self) -> (Vec<u64>, Vec<bool>) {
            let visited = self.particles.iter().map(|p| p.visited).collect();
            (bits(&self.heights), visited)
        }

        fn join(&mut self, a: (usize, usize), b: (usize, usize)) {
            let (a, b) = (a.1 * self.width + a.0, b.1 * self.width + b.0);
            self.particles[a].neighbours.push(b);
            self.particles[b].neighbours.push(a);
        }

        fn by_scanline(&mut self, i: usize) -> f64 {
            let (x, y) = (i % self.width, i / self.width);
            let own = |x: usize, y: usize| self.particles[y * self.width + x].own;
            let row = (x + 1..self.width).chain((0..x).rev()).map(|x| own(x, y));
            let column = (0..y).rev().chain(y + 1..self.height).map(|y| own(x, y));
            let found = row.chain(column).find(|&h| h > NONE);
            found.unwrap_or_else(|| self.by_neighbour(i))
        }

        fn by_neighbour(&mut self, i: usize) -> f64 {
            self.particles[i].visited = true;
            let mut queue = VecDeque::from(self.particles[i].neighbours.clone());
            let mut back = Vec::new();
            while let Some(at) = queue.pop_front() {
                back.push(at);
                if self.particles[at].own > NONE {
                    for i in back.into_iter().chain(queue) {
                        self.particles[i].visited = false;
                    }
                    return self.particles[at].own;
                }
                for next in self.particles[at].neighbours.clone() {
                    if !self.particles[next].visited {
                        self.particles[next].visited = true;
                        queue.push_back(next);
                    }
                }
            }
            NONE
        }

        pub fn run(&mut self, parameters: &Parameters) -> Vec<u64> {
            let time = f64::from(parameters.time_step);
            let time = time * time;
            for _ in 0..parameters.iterations {
                let movement = self.step(-0.2 * time * time, parameters.rigidness as usize);
                for (particle, &height) in self.particles.iter_mut().zip(&self.heights) {
                    if particle.position < height && particle.movable {
                        particle.position += height - particle.position;
                        particle.movable = false;
                    }
                }
                if movement != 0.0 && movement < 0.005 {
                    break;
                }
            }
            if parameters.slope_smooth {
                self.smooth();
            }
            self.particles
                .iter()
                .map(|p| p.position.to_bits())
                .collect()
        }

        fn step(&mut self, fall: f64, rigidness: usize) -> f64 {
            const BOTH: [f64; 15] = [
                0.0, 0.3, 0.42, 0.468, 0.4872, 0.4949, 0.498, 0.4992, 0.4997, 0.4999, 0.4999, 0.5,
                0.5, 0.5, 0.5,
            ];
            const ONE: [f64; 15] = [
                0.0, 0.3, 0.51, 0.657, 0.7599, 0.83193, 0.88235, 0.91765, 0.94235, 0.95965,
                0.97175, 0.98023, 0.98616, 0.99031, 0.99322,
            ];
            for particle in self.particles.iter_mut().filter(|p| p.movable) {
                let now = particle.position;
                particle.position = now + (now - particle.last) * (1.0 - 0.01) + fall;
                particle.last = now;
            }
            for i in 0..self.particles.len() {
                for n in self.particles[i].neighbours.clone() {
                    let correction = self.particles[n].position - self.particles[i].position;
                    let both = self.particles[i].movable && self.particles[n].movable;
                    let share = match (both, rigidness > 14) {
                        (true, true) => 0.5,
                        (false, true) => 1.0,
                        (true, false) => BOTH[rigidness],
                        (false, false) => ONE[rigidness],
                    };
                    if self.particles[i].movable {
                        self.particles[i].position += correction * share;
                    }
                    if self.particles[n].movable {
                        self.particles[n].position += -(correction * share);
                    }
                }
            }
            let movable = self.particles.iter().filter(|p| p.movable);
            movable
                .map(|p| (p.last - p.position).abs())
                .fold(0.0, |a, b| if b > a { b } else { a })
        }

        fn beside(&self, i: usize) -> Vec<usize> {
            let (x, y) = (i % self.width, i / self.width);
            let mut beside = Vec::new();
            if x > 0 {
                beside.push(i - 1);
            }
            if x + 1 < self.width {
                beside.push(i + 1);
            }
            if y > 0 {
                beside.push(i - self.width);
            }
            if y + 1 < self.height {
                beside.push(i + self.width);
            }
            beside
        }

        fn lay(&mut self, i: usize) {
            if self.particles[i].movable {
                self.particles[i].position += self.heights[i] - self.particles[i].position;
                self.particles[i].movable = false;
            }
        }

        fn smooth(&mut self) {
            for i in 0..self.particles.len() {
                // Column by column.
                let i = (i % self.height) * self.width + i / self.height;
                if !self.particles[i].movable || self.particles[i].visited {
                    continue;
                }
                self.particles[i].visited = true;
                let mut group = vec![i];
                let mut lists: Vec<Vec<usize>> = Vec::new();
                while lists.len() < group.len() {
                    let mut list = Vec::new();
                    for n in self.beside(group[lists.len()]) {
                        if self.particles[n].movable {
                            if !self.particles[n].visited {
                                self.particles[n].visited = true;
                                self.particles[n].place = group.len();
                                group.push(n);
                            }
                            list.push(self.particles[n].place);
                        }
                    }
                    lists.push(list);
                }
                if group.len() > 50 {
                    self.smooth_group(&group, &lists);
                }
            }
        }

        fn smooth_group(&mut self, group: &[usize], lists: &[Vec<usize>]) {
            let mut queue = VecDeque::new();
            let mut visited = vec![false; group.len()];
            for (place, &i) in group.iter().enumerate() {
                for n in self.beside(i) {
                    if !self.particles[n].movable
                        && (self.heights[i] - self.heights[n]).abs() < 0.3
                        && self.particles[i].position - self.heights[i] < 9999.0
                    {
                        self.lay(i);
                        queue.push_back(place);
                        visited[place] = true;
                        break;
                    }
                }
            }
            while let Some(place) = queue.pop_front() {
                let i = group[place];
                for &next in &lists[place] {
                    let n = group[next];
                    if (self.heights[i] - self.heights[n]).abs() < 0.3
                        && (self.particles[n].position - self.heights[n]).abs() < 9999.0
                    {
                        self.lay(n);
                        if !visited[next] {
                            visited[next] = true;
                            queue.push_back(next);
                        }
                    }
                }
            }
        }
    }
}

/// Ground with a slope and a step, and things that stand on it.
fn random_cloud(random: &mut Random) -> Cloud {
    let (width, height) = (
        random.of(&[0.0, 3.0, 12.0, 30.0]),
        random.of(&[1.0, 9.0, 25.0]),
    );
    let slope = random.of(&[0.0, 0.1, 0.6]);
    let step = random.of(&[0.0, 0.2, 4.0]);
    let empty = random.of(&[0.0, 0.5]);
    let count = random.of(&[1, 4, 30, 700]);
    let offset = random.of(&[0.0, -31.0, 10_000_000.0]);
    // Near 0 a height minus the way to it is not that height to the bit.
    let base = random.of(&[0.0, 300.0]);
    let mut points = Vec::new();
    for _ in 0..count {
        let (x, y) = (random.unit() * width, random.unit() * height);
        // Two opposite corners alone, so that rows and columns are empty.
        let corner = |v: f64, side: f64| (v / side - 0.5).abs() > 0.4 || side == 0.0;
        let apart = (x < width / 2.0) == (y < height / 2.0);
        if empty > 0.0 && !(corner(x, width) && corner(y, height) && apart) {
            continue;
        }
        let ground = x * slope + if y > height / 2.0 { step } else { 0.0 };
        let above = if random.below(3) == 0 {
            random.unit() * 8.0
        } else {
            random.unit() * 0.1
        };
        let round = |v: f64| (v * 100.0).round() / 100.0;
        points.push([
            offset + round(x),
            offset + round(y),
            round(base + ground + above),
        ]);
    }
    points.push([offset, offset, base]);
    Cloud::new(&points)
}

fn random_parameters(random: &mut Random) -> Parameters {
    Parameters {
        slope_smooth: random.below(2) == 0,
        class_threshold: random.of(&[0.5, 0.1]),
        cloth_resolution: random.of(&[0.5, 0.7, 1.0, 2.5]),
        rigidness: random.of(&[0, 1, 1, 2, 3, 14, 15]),
        iterations: random.of(&[0, 1, 20, 60]),
        time_step: random.of(&[0.65, 0.65, 1.5]),
    }
}

#[test]
fn the_cloth_is_that_of_one_particle_after_the_other() {
    let mut random = Random(1);
    let rounds = if cfg!(debug_assertions) { 40 } else { 2000 };
    for round in 0..rounds {
        let cloud = random_cloud(&mut random);
        let parameters = random_parameters(&mut random);
        let expected = plain::Plain::new(cloud.points(), &parameters).run(&parameters);
        for threads in [1, random.of(&[2, 3, 8])] {
            let most = random.of(&[1, 2, usize::MAX]);
            let found = on_threads(threads, || cloud.drape_by(&parameters, most));
            assert!(
                found == expected,
                "round {round}, {threads} threads, {most} at most, {} points, {parameters:?}",
                cloud.x.len()
            );
        }
    }
}

/// Cloths whose last rows and columns fall on each place of a band.
#[test]
fn a_cloth_of_any_size_is_that_of_one_particle_after_the_other() {
    let mut random = Random(3);
    let parameters = Parameters {
        cloth_resolution: 1.0,
        iterations: 4,
        ..Parameters::default()
    };
    for columns in 127..=133 {
        for rows in [17, 18, 19, 23] {
            let mut points = vec![
                [0.0, 0.0, 9.0],
                [columns as f64 - 4.0, rows as f64 - 4.0, 9.0],
            ];
            for _ in 0..columns * rows / 5 {
                let (x, y) = (random.below(columns - 3), random.below(rows - 3));
                points.push([x as f64, y as f64, random.unit()]);
            }
            let cloud = Cloud::new(&points);
            let expected = plain::Plain::new(cloud.points(), &parameters).run(&parameters);
            assert_eq!(expected.len(), columns * rows);
            let found = on_threads(2, || cloud.drape(&parameters));
            assert!(found == expected, "{columns} by {rows}");
        }
    }
}

/// Groups of up to 50 particles are not smoothed.
#[test]
fn a_small_group_stays() {
    let (columns, rows) = (60, 4);
    let cloth = Cloth {
        columns,
        rows,
        x: 0.0,
        y: 0.0,
        start: 1.0,
        step: 1.0,
    };
    for (size, laid) in [(50, false), (51, true)] {
        let moves = |i: usize| (columns..columns + size).contains(&i);
        let mut movable: Vec<bool> = (0..cloth.len()).map(moves).collect();
        let mut positions: Vec<f64> = movable.iter().map(|&m| m.into()).collect();
        let ground = vec![0.0; cloth.len()];
        let marks = vec![0; cloth.len()];
        smoothing::run(
            &mut positions,
            &mut movable,
            &ground,
            marks,
            &cloth,
            &job(&Parameters::default()),
        )
        .unwrap();
        assert_eq!(positions.contains(&1.0), !laid);
        assert_eq!(movable.contains(&true), !laid);
    }
}

fn compare_search(points: &[[f64; 3]]) {
    let parameters = Parameters {
        cloth_resolution: 1.0,
        ..Parameters::default()
    };
    let cloud = Cloud::new(points);
    let cloth = Cloth::of(cloud.points(), &job(&parameters)).unwrap();
    let found = heights::ground(cloud.points(), &cloth, &job(&parameters)).unwrap();
    let expected = plain::Plain::new(cloud.points(), &parameters).ground();
    let stuck = found.stuck.iter().map(|&mark| mark != 0).collect();
    let found = (bits(&found.heights), stuck);
    assert!(found == expected, "{points:?}");
}

/// The limits of `slope_smooth`: the ground beside one that lies must be less than 0.3
/// higher or lower, and less than 9,999 under the cloth.
#[test]
fn the_limits_of_smoothing_are_those_of_lasr() {
    let cloth = Cloth {
        columns: 60,
        rows: 3,
        x: 0.0,
        y: 0.0,
        start: 1.0,
        step: 1.0,
    };
    // A row of 58 that move, whose first one lies beside one on the ground.
    let row = 61..119;
    let below = |v: f64| f64::from_bits(v.to_bits() - 1);
    for (step, height, laid) in [
        (below(0.3), 1.0, true),
        (0.3, 1.0, false),
        (-below(0.3), 1.0, true),
        (-0.3, 1.0, false),
        (0.0, below(9999.0), true),
        (0.0, 9999.0, false),
    ] {
        let mut movable: Vec<bool> = (0..cloth.len()).map(|i| row.contains(&i)).collect();
        // The rows beside are too low or high to count.
        let mut ground = vec![-5.0; cloth.len()];
        ground[60] = 0.0;
        ground[row.clone()].fill(step);
        ground[row.end] = 5.0;
        let mut positions = ground.clone();
        positions[row.clone()].fill(step + height);
        let marks = vec![0; cloth.len()];
        smoothing::run(
            &mut positions,
            &mut movable,
            &ground,
            marks,
            &cloth,
            &job(&Parameters::default()),
        )
        .unwrap();
        let lie = !movable[row.clone()].contains(&true);
        assert_eq!(lie, laid, "{step} {height}");
        assert_eq!(movable.contains(&true), !laid, "{step} {height}");
    }
}

/// The steps end when the largest movement is below 0.005: one that falls by a little
/// less in its first step stops there, and one that falls by a little more goes on.
#[test]
fn a_movement_of_five_millimetres_goes_on() {
    let cloud = Cloud::new(&[[0.0, 0.0, 0.0], [9.0, 9.0, 0.0]]);
    // 0.2 times the fourth power is the fall of a step.
    let time = (0.005f64 / 0.2).powf(0.25);
    for (factor, goes_on) in [(1.0 - 1e-5, false), (1.0 + 1e-5, true)] {
        let of = |iterations| Parameters {
            cloth_resolution: 1.0,
            time_step: (time * factor) as f32,
            iterations,
            ..Parameters::default()
        };
        let [one, many] = [1, 500].map(|iterations| cloud.drape(&of(iterations)));
        assert_eq!(one != many, goes_on, "{factor}");
    }
}

/// A particle that the search for a height left marked is in no group, and stays.
#[test]
fn a_marked_particle_is_not_smoothed() {
    let cloth = Cloth {
        columns: 70,
        rows: 4,
        x: 0.0,
        y: 0.0,
        start: 1.0,
        step: 1.0,
    };
    let line = 75..135;
    let mut movable: Vec<bool> = (0..cloth.len()).map(|i| line.contains(&i)).collect();
    let mut positions: Vec<f64> = movable.iter().map(|&m| m.into()).collect();
    let mut marks = vec![0; cloth.len()];
    marks[line.start] = heights::STUCK;
    let ground = vec![0.0; cloth.len()];
    smoothing::run(
        &mut positions,
        &mut movable,
        &ground,
        marks,
        &cloth,
        &job(&Parameters::default()),
    )
    .unwrap();
    let up: Vec<usize> = (0..cloth.len()).filter(|&i| positions[i] != 0.0).collect();
    assert_eq!(up, [line.start]);
}

/// Points in a few rows and columns, so that most particles search among their
/// neighbours, past marks that others left. The heights tell which point a
/// search found.
#[test]
fn the_search_among_neighbours_is_that_of_lasr() {
    // A mark in the way sends a search to another height, 4 steps away and more
    // in the last.
    compare_search(&[
        [7.0, 8.0, 0.0],
        [8.0, 7.0, 1.0],
        [10.0, 12.0, 2.0],
        [8.0, 9.0, 3.0],
    ]);
    let far = [
        [14.0, 10.0, 0.0],
        [20.0, 13.0, 1.0],
        [11.0, 8.0, 2.0],
        [13.0, 5.0, 3.0],
    ];
    compare_search(&far);
    // Too high to count: no particle has a height.
    compare_search(&[[0.0, 0.0, 1e10], [9.0, 6.0, 1e11]]);
    let mut random = Random(2);
    let rounds = if cfg!(debug_assertions) { 400 } else { 40_000 };
    for _ in 0..rounds {
        let mut lines = |side: usize| -> Vec<usize> {
            let count = 1 + random.below(9);
            (0..count).map(|_| random.below(side)).collect()
        };
        let (columns, rows) = (lines(22), lines(18));
        let points = 1 + random.below(12);
        let points: Vec<_> = (0..points)
            .map(|i| {
                [
                    random.of(&columns) as f64,
                    random.of(&rows) as f64,
                    i as f64,
                ]
            })
            .collect();
        compare_search(&points);
    }
}

/// Two points in opposite corners leave nearly every particle to search among
/// its neighbours. lasR takes 24 s for a square of 60 m, and for this one, whose searches
/// take sixteen times as many steps for sixteen times as many particles, hours. How much
/// is done is told by the questions, which come after so many steps, and not by a time.
#[test]
fn a_cloth_over_two_far_points_takes_few_steps() {
    let cloud = Cloud::new(&[[0.0, 0.0, 0.0], [240.0, 240.0, 1.0]]);
    let parameters = Parameters {
        iterations: 1,
        slope_smooth: true,
        ..Parameters::default()
    };
    const MOST: usize = 1000;
    let asked = AtomicUsize::new(0);
    let stop = || asked.fetch_add(1, Ordering::Relaxed) >= MOST;
    let [x, y, z] = [&cloud.x, &cloud.y, &cloud.z];
    let ground = classify(x, y, z, &parameters, NonZeroUsize::MIN, &stop);
    println!("{asked:?} questions");
    assert_eq!(ground.map(|g| g.points), Ok(vec![true, false]), "{asked:?}");
}

#[test]
fn equally_near_points_give_the_height_of_the_first() {
    // Both are 0.1 from the particle at 1.0.
    let ends = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
    for (heights, expected) in [([5.0, 7.0], 5.0), ([7.0, 5.0], 7.0)] {
        let pair = [[1.125, 0.0, heights[0]], [0.875, 0.0, heights[1]]];
        let cloud = Cloud::new(&[ends[0], pair[0], pair[1], ends[1]]);
        let parameters = Parameters {
            cloth_resolution: 1.0,
            ..Parameters::default()
        };
        let cloth = Cloth::of(cloud.points(), &job(&parameters)).unwrap();
        let ground = heights::ground(cloud.points(), &cloth, &job(&parameters)).unwrap();
        let particle = 2 * cloth.columns + 3;
        assert_eq!(ground.heights[particle], -expected);
    }
}

#[test]
fn a_cloth_that_lies_ends_the_steps() {
    // Every particle lies after some steps, and nothing moves by 0.005 or less
    // before: lasR would go on for all steps, here for hours.
    let cloud = Cloud::new(&[[0.0, 0.0, 3.0]]);
    let parameters = Parameters {
        iterations: u32::MAX,
        time_step: 2.0,
        ..Parameters::default()
    };
    let few = Parameters {
        iterations: 100,
        ..parameters
    };
    assert_eq!(cloud.drape(&parameters), cloud.drape(&few));
    // So small a time that nothing falls: the numbers do not change.
    let parameters = Parameters {
        time_step: 1e-10,
        ..parameters
    };
    assert_eq!(cloud.classify(&parameters), Ok(vec![true]));
}

/// A cloth that did not reach all points says so, and one that only sags does not.
#[test]
fn a_cloth_that_still_falls_says_so() {
    let points = |height: &dyn Fn(f64) -> f64| {
        let places = (0..60).flat_map(|x| (0..20).map(move |y| [x, y].map(f64::from)));
        let points: Vec<_> = places.map(|[x, y]| [x, y, height(x)]).collect();
        Cloud::new(&points)
    };
    let with = |iterations, time_step| Parameters {
        iterations,
        time_step,
        ..Parameters::default()
    };
    let ground = |cloud: &Cloud, parameters: &Parameters, high: bool| {
        let ground = cloud.ground(parameters).unwrap();
        let points = ground.points.iter().zip(&cloud.x);
        let count = points.filter(|&(&is, &x)| is && (x >= 50.0) == high);
        (ground.hanging, count.count())
    };
    let steep = points(&|x| 0.3 * x);
    let (falling, high) = ground(&steep, &with(500, 0.65), true);
    assert_eq!((falling, high), (None, 200));
    let (falling, high) = ground(&steep, &with(20, 0.65), true);
    // The speed of a free fall.
    let time = f64::from(0.65f32);
    let free = (0..20).fold(0.0, |v, _| v * 0.99 + 0.2 * (time * time) * (time * time));
    let Some(Hanging::Falling(movement)) = falling else {
        panic!("{falling:?}")
    };
    assert!((movement / free - 1.0).abs() < 1e-4, "{movement} {free}");
    assert_eq!(high, 0);
    // The first step already counts as standing still, or is lost in rounding.
    for (time_step, iterations) in [(0.397, 500), (0.3, 500), (0.3, 1), (5e-4, 500), (5e-4, 1)] {
        let (hanging, high) = ground(&steep, &with(iterations, time_step), true);
        assert_eq!(hanging, Some(Hanging::StepTooShort), "{time_step}");
        assert_eq!(high, 0);
    }
    let (hanging, _) = ground(&steep, &with(500, 0.398), true);
    assert_ne!(hanging, Some(Hanging::StepTooShort));
    // A roof, to which the cloth sags after it met the ground.
    let roof = points(&|x| if (20.0..30.0).contains(&x) { 8.0 } else { 0.0 });
    for iterations in [12, 15, 500] {
        let (falling, _) = ground(&roof, &with(iterations, 0.65), false);
        assert_eq!(falling, None, "{iterations}");
    }
    // Nobody asked it to fall.
    assert_eq!(ground(&steep, &with(0, 0.65), true), (None, 0));
}

/// Where the ground lies 20 above that around it, the cloth hangs between what it lies on:
/// just above half the speed of a free fall it falls, and a step later no more. Nor does
/// one that has met the ground everywhere, though it did so at full speed.
#[test]
fn a_cloth_falls_above_half_the_speed_of_a_free_fall() {
    let after = |width: f64, iterations: u32| {
        let height = |x: f64| {
            if (x - 30.0).abs() < width / 2.0 {
                20.0
            } else {
                0.0
            }
        };
        let places = (0..60).flat_map(|x| (0..20).map(move |y| [x, y].map(f64::from)));
        let points: Vec<_> = places.map(|[x, y]| [x, y, height(x)]).collect();
        let parameters = Parameters {
            iterations,
            ..Parameters::default()
        };
        let time = f64::from(parameters.time_step).powi(4);
        let free = (0..iterations).fold(0.0, |v, _| v * 0.99 + 0.2 * time);
        match Cloud::new(&points).ground(&parameters).unwrap().hanging {
            None => None,
            Some(Hanging::Falling(movement)) => Some(movement / free),
            other => panic!("{other:?}"),
        }
    };
    // 0.557 and 0.455 of it.
    let share = after(30.0, 13).unwrap();
    assert!((0.5..0.6).contains(&share), "{share}");
    assert_eq!(after(30.0, 14), None);
    // It starts 0.05 away.
    assert!(after(0.0, 1).is_some());
    assert_eq!(after(0.0, 2), None);
}

/// Damping holds a long fall at a speed that no sum of its steps has.
#[test]
fn a_cloth_falls_after_many_steps() {
    let parameters = Parameters {
        iterations: 400,
        ..Parameters::default()
    };
    let job = Job::new(&parameters, NonZeroUsize::MIN, &|| false);
    let cloth = Cloth {
        columns: 8,
        rows: 8,
        x: 0.0,
        y: 0.0,
        start: 0.0,
        step: 0.5,
    };
    let far = vec![-1e6; cloth.len()];
    let fallen = simulation::run(&far, &cloth, &job).unwrap();
    let Some(Hanging::Falling(movement)) = fallen.hanging else {
        panic!("{:?}", fallen.hanging)
    };
    // 98 % of the 3.57 that a step has at most.
    assert!((3.4..3.57).contains(&movement), "{movement}");
}

#[test]
fn what_cannot_be_laid_on_is_refused() {
    let square = [[0.0, 0.0, 1.0], [10.0, 10.0, 2.0]];
    let defaults = Parameters::default();
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for axis in 0..3 {
            for point in 0..3 {
                let mut points = [square[0], square[1], square[1]];
                points[point][axis] = value;
                let found = Cloud::new(&points).classify(&defaults);
                assert_eq!(found, Err(Error::NotFinite { point }));
            }
        }
    }
    let refused = |points: &[[f64; 3]], parameters: Parameters| {
        Cloud::new(points).classify(&parameters).unwrap_err()
    };
    let far = [[-1e9, 0.0, 0.0], [1e9, 1e9, 0.0]];
    let error = refused(&far, defaults);
    assert!(matches!(error, Error::TooLarge { .. }), "{error}");
    let error = refused(&[[-1e308, 0.0, 0.0], [1e308, 0.0, 0.0]], defaults);
    assert!(matches!(error, Error::TooLarge { .. }), "{error}");
    // The step of f64 is 2 there.
    let error = refused(
        &[[1e16, 0.0, 0.0], [1e16 + 2.0, 0.0, 0.0]],
        Parameters {
            cloth_resolution: 0.6,
            ..defaults
        },
    );
    assert_eq!(
        error,
        Error::TooFine {
            resolution: f64::from(0.6f32)
        }
    );

    for resolution in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        let parameters = Parameters {
            cloth_resolution: resolution,
            ..defaults
        };
        assert!(
            parameters
                .check()
                .unwrap_err()
                .to_string()
                .contains("cloth_resolution")
        );
        assert!(matches!(
            refused(&square, parameters),
            Error::Parameter { .. }
        ));
        // Also without points.
        assert!(matches!(refused(&[], parameters), Error::Parameter { .. }));
    }
    for time_step in [0.0, -0.65, f32::NAN] {
        let parameters = Parameters {
            time_step,
            ..defaults
        };
        assert!(
            parameters
                .check()
                .unwrap_err()
                .to_string()
                .contains("time_step")
        );
    }
    for class_threshold in [-0.5, f32::NAN, f32::INFINITY] {
        let parameters = Parameters {
            class_threshold,
            ..defaults
        };
        assert!(
            parameters
                .check()
                .unwrap_err()
                .to_string()
                .contains("class_threshold")
        );
    }
}

#[test]
fn odd_clouds_and_parameters_have_a_result() {
    let defaults = Parameters::default();
    assert_eq!(Cloud::default().classify(&defaults), Ok(Vec::new()));
    // Heights near the ends of f64, whose differences are infinite.
    let high = Cloud::new(&[[0.0, 0.0, 1e308], [5.0, 3.0, -1e308], [2.0, 2.0, 0.0]]);
    for slope_smooth in [false, true] {
        let parameters = Parameters {
            slope_smooth,
            ..defaults
        };
        assert_eq!(high.classify(&parameters).unwrap().len(), 3);
    }
    // A width that rounds down to 1 step and a place that rounds up to 4:
    // the last point asks for particles beyond the last row and column.
    for (resolution, first, steps) in [(0.1, 0.1, 2.0), (0.3, 0.7, 25.0), (0.7, 3.3, 44.0)] {
        let step = f64::from(resolution);
        let last = first + steps * step;
        let cloud = Cloud::new(&[[first, first, 1.0], [last, last, 1.0], [last, first, 1.0]]);
        let parameters = Parameters {
            cloth_resolution: resolution,
            iterations: 3,
            ..defaults
        };
        let cloth = Cloth::of(cloud.points(), &job(&parameters)).unwrap();
        assert_eq!(((last - cloth.y) / step) as usize, cloth.rows - 1);
        assert_eq!(cloud.classify(&parameters), Ok(vec![true; 3]));
    }
}

#[test]
fn the_memory_of_a_cloth() {
    let bounds = |width: f64, height: f64| BoundingBox::new(0.0, 0.0, width, height).unwrap();
    let defaults = Parameters::default();
    let smooth = Parameters {
        slope_smooth: true,
        ..defaults
    };
    // 2,004 by 2,004 particles for a square of 1 km.
    assert_eq!(memory(&bounds(1000.0, 1000.0), &defaults), 29 * 2004 * 2004);
    assert_eq!(memory(&bounds(1000.0, 1000.0), &smooth), 30 * 2004 * 2004);
    assert_eq!(memory(&bounds(0.0, 1.9), &defaults), 29 * 4 * 7);
    assert_eq!(memory(&bounds(1e9, 1e9), &defaults), u64::MAX);
    let refused = Parameters {
        cloth_resolution: 0.0,
        ..defaults
    };
    assert_eq!(memory(&bounds(1.0, 1.0), &refused), u64::MAX);
}

/// Told to stop at any of the times at which it asks, a run ends with that error,
/// whatever its threads are at, and asks hardly more.
#[test]
fn a_run_can_be_stopped_wherever_it_asks() {
    let mut random = Random(5);
    // Rough ground, on which some of the cloth stays loose, with a corner far away
    // for searches among neighbours.
    let mut points: Vec<[f64; 3]> = (0..800)
        .map(|_| {
            let [x, y] = [(); 2].map(|()| random.below(3000) as f64 / 100.0);
            [
                x,
                y,
                3.0 * (x / 3.0).sin() + random.below(100) as f64 / 100.0,
            ]
        })
        .collect();
    points.push([50.0, 45.0, 0.0]);
    let cloud = Cloud::new(&points);
    let parameters = Parameters {
        slope_smooth: true,
        cloth_resolution: 1.0,
        iterations: 3,
        ..Parameters::default()
    };
    let run = |threads, last: usize| {
        let asked = AtomicUsize::new(0);
        let stop = || asked.fetch_add(1, Ordering::Relaxed) >= last;
        let result = on_threads(threads, || {
            classify(
                &cloud.x,
                &cloud.y,
                &cloud.z,
                &parameters,
                NonZeroUsize::MAX,
                &stop,
            )
        });
        (result, asked.into_inner())
    };
    let (whole, asks) = run(1, usize::MAX);
    assert!(whole.is_ok() && asks > 30, "{asks}");
    for last in 0..asks {
        assert_eq!(run(1, last), (Err(Error::Stopped), last + 1));
    }
    assert_eq!(run(1, asks), (whole.clone(), asks));
    for last in (0..asks).step_by(3) {
        let (result, asked) = run(4, last);
        assert_eq!(result, Err(Error::Stopped), "{last} of {asks}");
        assert!(asked <= last + 4, "{asked} after {last}");
    }
    assert_eq!(run(4, usize::MAX).0, whole);
}

/// One line of `tests/golden/csf/cases.txt`.
struct Case {
    cloud: String,
    parameters: Parameters,
    /// The particles, a digest of their heights, the ground points and a digest
    /// of the classes.
    expected: String,
}

fn cases(text: &str) -> Vec<Case> {
    let case = |line: &str| {
        let mut words = line.split(' ');
        let mut next = || words.next().unwrap();
        Case {
            cloud: next().to_owned(),
            parameters: Parameters {
                slope_smooth: next() == "1",
                rigidness: next().parse().unwrap(),
                iterations: next().parse().unwrap(),
                class_threshold: next().parse().unwrap(),
                cloth_resolution: next().parse().unwrap(),
                time_step: next().parse().unwrap(),
            },
            expected: words.collect::<Vec<_>>().join(" "),
        }
    };
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .map(case)
        .collect()
}

/// FNV-1a, a word at a time.
fn digest(words: impl Iterator<Item = u64>) -> u64 {
    words.fold(0xcbf2_9ce4_8422_2325, |state, word| {
        (state ^ word).wrapping_mul(0x100_0000_01b3)
    })
}

fn result(cloud: &Cloud, parameters: &Parameters) -> String {
    let points = cloud.points();
    let cloth = Cloth::of(points, &job(parameters)).unwrap();
    let (heights, _) = drape(points, &cloth, &job(parameters)).unwrap();
    let classes = cloth.near(points, &heights, &job(parameters));
    format!(
        "{} {:016x} {} {:016x}",
        heights.len(),
        digest(heights.iter().map(|h| h.to_bits())),
        classes.iter().filter(|&&c| c).count(),
        digest(classes.iter().map(|&c| c.into())),
    )
}

/// The clouds that the script makes, one after another: the number of points
/// (`i32`), the scale and three offsets (`f64`), and x, y, z of each (`i32`).
fn made(bytes: &[u8]) -> Vec<Cloud> {
    let (mut clouds, mut rest) = (Vec::new(), bytes);
    let mut take = |n: usize| {
        let (taken, left) = rest.split_at_checked(n)?;
        rest = left;
        Some(taken)
    };
    while let Some(count) = take(4) {
        let count = i32::from_le_bytes(count.try_into().unwrap()) as usize;
        let (reals, _) = take(32).unwrap().as_chunks::<8>();
        let real: Vec<f64> = reals.iter().map(|&b| f64::from_le_bytes(b)).collect();
        clouds.push(stored(
            take(12 * count).unwrap(),
            12,
            [real[0]; 3],
            [real[1], real[2], real[3]],
        ));
    }
    clouds
}

/// The points of records that begin with x, y, z as `i32`.
fn stored(records: &[u8], width: usize, scale: [f64; 3], offset: [f64; 3]) -> Cloud {
    let axis = |axis: usize| {
        let value = |record: &[u8]| {
            let stored = record[4 * axis..4 * axis + 4].try_into().unwrap();
            scale[axis] * f64::from(i32::from_le_bytes(stored)) + offset[axis]
        };
        records.chunks_exact(width).map(value).collect()
    };
    Cloud {
        x: axis(0),
        y: axis(1),
        z: axis(2),
    }
}

fn las(path: &Path) -> Cloud {
    let bytes = std::fs::read(path).unwrap();
    let real = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let start = u32::from_le_bytes(bytes[96..100].try_into().unwrap()) as usize;
    let width = u16::from_le_bytes([bytes[105], bytes[106]]).into();
    let scale = [131, 139, 147].map(real);
    stored(&bytes[start..], width, scale, [155, 163, 171].map(real))
}

fn golden() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/csf")
}

#[test]
fn golden_files_of_lasr() {
    let cases = cases(&std::fs::read_to_string(golden().join("cases.txt")).unwrap());
    let clouds = made(&std::fs::read(golden().join("clouds.bin")).unwrap());
    assert!(cases.len() > 20);
    for case in cases {
        let cloud = &clouds[case.cloud.parse::<usize>().unwrap()];
        let found = on_threads(3, || result(cloud, &case.parameters));
        assert_eq!(
            found, case.expected,
            "cloud {}, {:?}",
            case.cloud, case.parameters
        );
    }
}

#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn golden_files_of_lasr_large_fixtures() {
    let data = PathBuf::from(std::env::var_os("LASR_RS_DATA").expect("LASR_RS_DATA"));
    let cases = cases(&std::fs::read_to_string(golden().join("large.txt")).unwrap());
    assert!(cases.len() > 5);
    for case in cases {
        let cloud = las(&data.join("lasr").join(&case.cloud));
        let found = on_threads(4, || result(&cloud, &case.parameters));
        assert_eq!(
            found, case.expected,
            "{}, {:?}",
            case.cloud, case.parameters
        );
    }
}
