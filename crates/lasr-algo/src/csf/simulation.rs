//! The fall of the cloth (`Cloth::timeStep`, `Cloth::terrCollision`).
//!
//! lasR draws the particles together one after the other, row by row, each with
//! its neighbours in the order of [`NEIGHBOURS`]. A particle reads and moves
//! those up to 2 rows and columns away, so two particles have one in common only
//! when they are at most 4 rows and 4 columns apart, and any order gives the same
//! result in which the first of two such particles stays the first. (One row
//! apart they are at most 3 columns apart, for the neighbours at 2 lie in every
//! second row and column only.) A row may therefore work on column x when the
//! row before it has passed column x + 4, and by that the rows before that one
//! theirs.
//!
//! This is used twice. One thread works on [`LANES`] rows at a time, 4 columns
//! apart, whose particles have nothing in common, so that a processor computes
//! them side by side; one after the other each addition waits for the one before.
//! And the threads take such bands of rows in turn, each staying behind the
//! thread of the band before.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use rayon::prelude::*;

use super::{Cloth, Error, NEIGHBOURS, Parameters, filled, neighbours};

/// The particles of a block of work, for loops without an order.
const WORK: usize = 1 << 14;
/// The rows that are worked on at a time, 4 at least.
const LANES: usize = 4;
/// How many columns a row stays behind the row before it.
const LAG: usize = 4;
/// How many columns a thread goes before it looks at the band before again.
const STRIDE: usize = 128;

/// What is kept of the movement from step to step, `1 - DAMPING`.
const KEPT: f64 = 1.0 - 0.01;
const GRAVITY: f64 = 0.2;
/// The cloth is still when nothing moves farther, though something does.
const STILL: f64 = 0.005;

/// The share of their distance by which two particles that move are each drawn to
/// the other, for the rigidnesses from 0 to 14 (`doubleMove1`).
const BOTH: [f64; 15] = [
    0.0, 0.3, 0.42, 0.468, 0.4872, 0.4949, 0.498, 0.4992, 0.4997, 0.4999, 0.4999, 0.5, 0.5, 0.5,
    0.5,
];
/// The same for one beside one that lies (`singleMove1`).
const ONE: [f64; 15] = [
    0.0, 0.3, 0.51, 0.657, 0.7599, 0.83193, 0.88235, 0.91765, 0.94235, 0.95965, 0.97175, 0.98023,
    0.98616, 0.99031, 0.99322,
];

/// The heights of the cloth when it is still or its steps are used up, and which
/// particles still move.
pub(super) fn run(
    ground: &[f64],
    cloth: &Cloth,
    parameters: &Parameters,
) -> Result<(Vec<f64>, Vec<bool>), Error> {
    let time = f64::from(parameters.time_step);
    let time = time * time;
    let fall = -GRAVITY * time * time;
    let rigidness = parameters.rigidness as usize;
    let mut fabric = Fabric {
        positions: Vec::new(),
        movable: filled(true, cloth, parameters)?,
        both: *BOTH.get(rigidness).unwrap_or(&0.5),
        one: *ONE.get(rigidness).unwrap_or(&1.0),
        columns: cloth.columns,
        rows: cloth.rows,
    };
    let mut last = filled(cloth.start, cloth, parameters)?;
    // An `AtomicU64` cannot be cloned, but the vector is made in place.
    let mut positions = filled(cloth.start, cloth, parameters)?
        .into_iter()
        .map(|p| AtomicU64::new(p.to_bits()))
        .collect();
    std::mem::swap(&mut fabric.positions, &mut positions);

    let mut still = 0;
    for _ in 0..parameters.iterations {
        fabric.fall(&mut last, fall);
        fabric.draw();
        let (movement, landed) = fabric.land(&last, ground);
        if movement != 0.0 && movement < STILL {
            break;
        }
        // Without any movement lasR goes on. But the second such step in a row
        // starts and ends with the same cloth, and so would all that follow.
        still = if movement == 0.0 && !landed {
            still + 1
        } else {
            0
        };
        if still == 2 {
            break;
        }
    }
    drop(last);
    let positions = fabric.positions.into_iter();
    let positions = positions.map(|p| f64::from_bits(p.into_inner())).collect();
    Ok((positions, fabric.movable))
}

struct Fabric {
    /// The heights of the particles, upside down, as the bits of `f64`: threads
    /// that work on different columns share rows.
    positions: Vec<AtomicU64>,
    movable: Vec<bool>,
    both: f64,
    one: f64,
    columns: usize,
    rows: usize,
}

impl Fabric {
    /// Moves every particle on, as it moved in the last step, and down.
    fn fall(&mut self, last: &mut [f64], fall: f64) {
        self.positions
            .par_chunks_mut(WORK)
            .zip(last.par_chunks_mut(WORK))
            .zip(self.movable.par_chunks(WORK))
            .for_each(|((positions, last), movable)| {
                for ((position, last), &movable) in positions.iter_mut().zip(last).zip(movable) {
                    let position = position.get_mut();
                    let now = f64::from_bits(*position);
                    let next = now + (now - *last) * KEPT + fall;
                    *position = if movable { next } else { now }.to_bits();
                    *last = if movable { now } else { *last };
                }
            });
    }

    /// The largest movement of a particle, and whether one met the ground, on
    /// which it then stays.
    fn land(&mut self, last: &[f64], ground: &[f64]) -> (f64, bool) {
        self.positions
            .par_chunks_mut(WORK)
            .zip(self.movable.par_chunks_mut(WORK))
            .zip(last.par_chunks(WORK).zip(ground.par_chunks(WORK)))
            .map(|((positions, movable), (last, ground))| {
                let (mut largest, mut landed) = (0.0, false);
                for (((position, movable), &last), &ground) in
                    positions.iter_mut().zip(movable).zip(last).zip(ground)
                {
                    if !*movable {
                        continue;
                    }
                    let position = position.get_mut();
                    let now = f64::from_bits(*position);
                    let movement = (last - now).abs();
                    if movement > largest {
                        largest = movement;
                    }
                    if now < ground {
                        *position = (now + (ground - now)).to_bits();
                        *movable = false;
                        landed = true;
                    }
                }
                (largest, landed)
            })
            .reduce(
                || (0.0, false),
                |a, b| (if b.0 > a.0 { b.0 } else { a.0 }, a.1 || b.1),
            )
    }

    /// Draws every particle and its neighbours together, with the result of one
    /// thread that goes row by row.
    fn draw(&self) {
        let bands = self.rows.div_ceil(LANES);
        // A band is taken by a thread that works on it at once, and waits for the
        // band before alone, which was taken before: nobody waits for a task that
        // has not started.
        let threads = rayon::current_num_threads()
            .min(bands)
            .min(self.steps().div_ceil(LANES * LAG + STRIDE));
        let taken = AtomicUsize::new(0);
        let done: Vec<AtomicUsize> = (0..bands).map(|_| AtomicUsize::new(0)).collect();
        let work = || {
            loop {
                let band = taken.fetch_add(1, Ordering::Relaxed);
                if band >= bands {
                    break;
                }
                let before = band.checked_sub(1).map(|b| &done[b]);
                self.band(band * LANES, before, &done[band]);
            }
        };
        if threads < 2 {
            work();
        } else {
            rayon::scope(|scope| (0..threads).for_each(|_| scope.spawn(|_| work())));
        }
    }

    /// The steps of a band: in step t its row l is at column t - l * LAG.
    fn steps(&self) -> usize {
        self.columns + (LANES - 1) * LAG
    }

    /// Works on the rows from `first` on, behind the band before.
    fn band(&self, first: usize, before: Option<&AtomicUsize>, done: &AtomicUsize) {
        let steps = self.steps();
        let mut from = 0;
        while from < steps {
            let to = (from + STRIDE).min(steps);
            if let Some(before) = before {
                // The last row of the band before has passed the column 4 beyond
                // that of the first row of this one.
                let needed = (to + LANES * LAG).min(steps);
                let mut tries = 0u32;
                // Acquires what the thread of that band wrote.
                while before.load(Ordering::Acquire) < needed {
                    tries += 1;
                    if tries < 100 {
                        std::hint::spin_loop();
                    } else {
                        std::thread::yield_now();
                    }
                }
            }
            self.stretch(first, from, to);
            done.store(to, Ordering::Release);
            from = to;
        }
    }

    /// The steps of a band from `from` to before `to`.
    fn stretch(&self, first: usize, from: usize, to: usize) {
        // Within these every row is at a particle with all its neighbours.
        let whole = first >= 2 && first + LANES + 2 <= self.rows;
        let start = (LANES - 1) * LAG + 2;
        let end = self.columns - 2;
        let (start, end) = if whole && start < end {
            (start.clamp(from, to), end.clamp(from, to))
        } else {
            (to, to)
        };
        for step in from..start {
            self.apart(first, step);
        }
        for step in start..end {
            self.together(first * self.columns + step);
        }
        for step in end.max(start)..to {
            self.apart(first, step);
        }
    }

    /// One step of a band, row after row, for the rows that the cloth has and
    /// that are within it.
    fn apart(&self, first: usize, step: usize) {
        for lane in 0..LANES {
            let (row, Some(column)) = (first + lane, step.checked_sub(lane * LAG)) else {
                break;
            };
            if row < self.rows && column < self.columns {
                self.particle(column, row);
            }
        }
    }

    fn position(&self, particle: usize) -> f64 {
        f64::from_bits(self.positions[particle].load(Ordering::Relaxed))
    }

    fn set(&self, particle: usize, position: f64) {
        self.positions[particle].store(position.to_bits(), Ordering::Relaxed);
    }

    /// Draws one particle and its neighbours together
    /// (`Particle::satisfyConstraintSelf`).
    fn particle(&self, column: usize, row: usize) {
        let at = row * self.columns + column;
        let moves = self.movable[at];
        let mut position = self.position(at);
        for neighbour in neighbours(column, row, self.columns, self.rows) {
            let other = self.position(neighbour);
            let other_moves = self.movable[neighbour];
            let share = if moves && other_moves {
                self.both
            } else {
                self.one
            };
            let pull = (other - position) * share;
            if moves {
                position += pull;
            }
            if other_moves {
                self.set(neighbour, other - pull);
            }
        }
        self.set(at, position);
    }

    /// The same for the particles of all rows of a band, that of the first being
    /// `at`. They have no neighbour in common.
    fn together(&self, at: usize) {
        let at: [usize; LANES] = std::array::from_fn(|lane| at + lane * (self.columns - LAG));
        let moves = at.map(|at| self.movable[at]);
        let mut positions = at.map(|at| self.position(at));
        for (dx, dy) in NEIGHBOURS {
            let away = dy * self.columns as isize + dx;
            let neighbour = at.map(|at| at.wrapping_add_signed(away));
            let others = neighbour.map(|n| self.position(n));
            let others_move = neighbour.map(|n| self.movable[n]);
            let mut moved = [0.0; LANES];
            for lane in 0..LANES {
                let share = if moves[lane] && others_move[lane] {
                    self.both
                } else {
                    self.one
                };
                let pull = (others[lane] - positions[lane]) * share;
                moved[lane] = if others_move[lane] {
                    others[lane] - pull
                } else {
                    others[lane]
                };
                if moves[lane] {
                    positions[lane] += pull;
                }
            }
            for lane in 0..LANES {
                self.set(neighbour[lane], moved[lane]);
            }
        }
        for lane in 0..LANES {
            self.set(at[lane], positions[lane]);
        }
    }
}
