//! What `slope_smooth` does to a cloth that is still (`Cloth::movableFilter`):
//! where a slope kept it off the ground, the particles beside one that lies on
//! the ground are laid down too when the ground is about as high there, and so
//! on from particle to particle.

use super::heights::STUCK;
use super::{Cloth, Error, Job, filled, room};

/// The most difference in height of the ground from one particle to the next.
const SMOOTH: f64 = 0.3;
/// The most height of the cloth above the ground.
const HIGH: f64 = 9999.0;
/// Groups of at most this many particles stay as they are.
const SMALL: usize = 50;

/// A particle that is in a group. lasR has one mark for this and for what the
/// search for a height leaves behind: a particle marked by that is in no group,
/// and stands for the first particle of a group that it touches.
const SEEN: u8 = STUCK;
/// A particle whose neighbours were or will be looked at.
const REACHED: u8 = 2;
/// The particle has the neighbour as one of its group.
const LEFT: u8 = 4;
const RIGHT: u8 = 8;
const BELOW: u8 = 16;
const ABOVE: u8 = 32;

struct Smoothing<'a> {
    positions: &'a mut [f64],
    movable: &'a mut [bool],
    ground: &'a [f64],
    marks: Vec<u8>,
    /// The place of a particle in its group.
    places: Vec<u32>,
    columns: usize,
    rows: usize,
}

/// Lays down the particles beside those that lie. `marks` are those that the
/// search for heights left.
pub(super) fn run(
    positions: &mut [f64],
    movable: &mut [bool],
    ground: &[f64],
    marks: Vec<u8>,
    cloth: &Cloth,
    job: &Job<'_>,
) -> Result<(), Error> {
    let places = filled(cloth, job, || 0)?;
    let mut group = room(cloth, 0, job)?;
    let mut queue = room(cloth, 0, job)?;
    let mut smoothing = Smoothing {
        positions,
        movable,
        ground,
        marks,
        places,
        columns: cloth.columns,
        rows: cloth.rows,
    };
    for column in 0..cloth.columns {
        for row in 0..cloth.rows {
            let first = row * cloth.columns + column;
            job.check_at(column * cloth.rows + row)?;
            if smoothing.movable[first] && smoothing.marks[first] & SEEN == 0 {
                smoothing.gather(first, &mut group, job)?;
                if group.len() > SMALL {
                    smoothing.edges(&group, &mut queue, job)?;
                    smoothing.spread(&group, &mut queue, job)?;
                }
            }
        }
    }
    Ok(())
}

impl Smoothing<'_> {
    /// The neighbours to the left, to the right, below and above, in the order of
    /// lasR.
    fn beside(&self, particle: usize) -> impl Iterator<Item = (u8, usize)> + use<> {
        let (column, row) = (particle % self.columns, particle / self.columns);
        [
            (column > 0).then(|| (LEFT, particle - 1)),
            (column + 1 < self.columns).then(|| (RIGHT, particle + 1)),
            (row > 0).then(|| (BELOW, particle - self.columns)),
            (row + 1 < self.rows).then(|| (ABOVE, particle + self.columns)),
        ]
        .into_iter()
        .flatten()
    }

    /// The particles that move and hang together with `first`.
    fn gather(&mut self, first: usize, group: &mut Vec<u32>, job: &Job<'_>) -> Result<(), Error> {
        group.clear();
        group.push(first as u32);
        self.marks[first] |= SEEN;
        let mut next = 0;
        while let Some(&particle) = group.get(next) {
            next += 1;
            job.check_at(next)?;
            let particle = particle as usize;
            for (side, neighbour) in self.beside(particle) {
                if self.movable[neighbour] {
                    self.marks[particle] |= side;
                    if self.marks[neighbour] & SEEN == 0 {
                        self.marks[neighbour] |= SEEN;
                        self.places[neighbour] = group.len() as u32;
                        group.push(neighbour as u32);
                    }
                }
            }
        }
        Ok(())
    }

    fn level(&self, a: usize, b: usize) -> bool {
        (self.ground[a] - self.ground[b]).abs() < SMOOTH
    }

    fn lay(&mut self, particle: usize) {
        if self.movable[particle] {
            self.positions[particle] += self.ground[particle] - self.positions[particle];
            self.movable[particle] = false;
        }
    }

    /// Lays down those of the group beside one that lies, and those beside them
    /// that come later in the group (`findUnmovablePoint`).
    fn edges(&mut self, group: &[u32], queue: &mut Vec<u32>, job: &Job<'_>) -> Result<(), Error> {
        queue.clear();
        for (step, &particle) in group.iter().enumerate() {
            job.check_at(step)?;
            let at = particle as usize;
            if self.positions[at] - self.ground[at] < HIGH
                && self
                    .beside(at)
                    .any(|(_, n)| !self.movable[n] && self.level(at, n))
            {
                self.lay(at);
                self.marks[at] |= REACHED;
                queue.push(particle);
            }
        }
        Ok(())
    }

    /// Goes on from those (`handle_slop_connected`).
    fn spread(&mut self, group: &[u32], queue: &mut Vec<u32>, job: &Job<'_>) -> Result<(), Error> {
        let mut next = 0;
        while let Some(&particle) = queue.get(next) {
            next += 1;
            job.check_at(next)?;
            let at = particle as usize;
            for (side, neighbour) in self.beside(at) {
                if self.marks[at] & side == 0 {
                    continue;
                }
                let neighbour = group[self.places[neighbour] as usize] as usize;
                if self.level(at, neighbour)
                    && (self.positions[neighbour] - self.ground[neighbour]).abs() < HIGH
                {
                    self.lay(neighbour);
                    if self.marks[neighbour] & REACHED == 0 {
                        self.marks[neighbour] |= REACHED;
                        queue.push(neighbour as u32);
                    }
                }
            }
        }
        Ok(())
    }
}
