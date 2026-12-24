//! The height of the ground under each particle (`Rasterization.cpp`).
//!
//! That of the nearest point among those whose nearest particle it is, by a
//! grid; without one, that of the next particle with a height along the row,
//! then along the column. Particles whose row and column have none search among
//! their neighbours, then the neighbours of those, and so on. lasR marks what a
//! search has seen and leaves one mark behind, at the particle that searched,
//! until a later search has it as a neighbour; a marked particle is not searched
//! through, and is not smoothed ([`super::smoothing`]). Both are reproduced.
//!
//! lasR makes each such search from scratch, over an area that grows with the
//! square of the distance: two points in opposite corners of a square of 1 km
//! would take it hours. Here the distance of every particle to the next height,
//! and the height that a search without marks finds, are worked out once. Only a
//! search that a mark could change goes along its path, straight to the end.

use super::{Cloth, Error, Job, NEIGHBOURS, Points, filled, neighbours, room};

/// The height of a particle without one (`MIN_INF`), and the most that counts as
/// none. A point above 9,999,999,999 is none either.
const NONE: f64 = -9_999_999_999.0;
/// The square of a distance from which on a point is no nearest one (`MAX_INF`).
const FAR: f64 = 9_999_999_999.0;

/// Left by the search of a particle.
pub(super) const STUCK: u8 = 1;
/// No way to a height goes through here, in the search at hand.
const DEAD: u8 = 2;
/// Up to this distance a search goes along its path, which costs no more than to
/// tell whether it has to. The tests take less, to reach the other branch.
const CLOSE: u32 = if cfg!(test) { 1 } else { 4 };
/// With more marks than this it does so too.
const MANY: usize = 32;

pub(super) struct Ground {
    /// Upside down.
    pub heights: Vec<f64>,
    /// [`STUCK`] or 0.
    pub stuck: Vec<u8>,
}

/// The ground under the cloth, upside down.
pub(super) fn ground(points: Points<'_>, cloth: &Cloth, job: &Job<'_>) -> Result<Ground, Error> {
    let own = nearest(points, cloth, job)?;
    let mut heights = filled(cloth, job, || NONE)?;
    along_lines(&own, &mut heights, cloth.columns, job)?;
    let marks = filled(cloth, job, || 0)?;
    if own.iter().all(|&own| own <= NONE) {
        // No search has a result, and the first one sees and marks all.
        let mut stuck = marks;
        stuck.fill(STUCK);
        return Ok(Ground { heights, stuck });
    }
    let mut search = Search {
        own: &own,
        marks,
        stuck: Vec::new(),
        distance: Vec::new(),
        ends: Vec::new(),
        list: Vec::new(),
        cloth,
        job,
    };
    for (particle, height) in heights.iter_mut().enumerate() {
        job.check_at(particle)?;
        if *height <= NONE {
            if search.distance.is_empty() {
                search.distance = filled(cloth, job, || u32::MAX)?;
                search.ends = filled(cloth, job, || 0)?;
                // Each particle once, and the first neighbours twice.
                search.list = room(cloth, NEIGHBOURS.len(), job)?;
                search.measure()?;
            }
            *height = search.from(particle)?;
        }
    }
    let stuck = search.marks;
    debug_assert!(stuck.iter().all(|&mark| mark & DEAD == 0));
    Ok(Ground { heights, stuck })
}

/// The height of the nearest point of each particle, the first of equally near
/// ones.
fn nearest(points: Points<'_>, cloth: &Cloth, job: &Job<'_>) -> Result<Vec<f64>, Error> {
    let mut own = filled(cloth, job, || NONE)?;
    let mut distance = filled(cloth, job, || FAR)?;
    let columns = points.x.iter().zip(points.y).zip(points.z);
    for (point, ((&x, &y), &z)) in columns.enumerate() {
        job.check_at(point)?;
        let column = ((x - cloth.x) / cloth.step + 0.5) as usize;
        let row = ((y - cloth.y) / cloth.step + 0.5) as usize;
        let (dx, dy) = (
            x - (cloth.x + column as f64 * cloth.step),
            y - (cloth.y + row as f64 * cloth.step),
        );
        let square = dx * dx + dy * dy;
        let particle = row * cloth.columns + column;
        if square < distance[particle] {
            distance[particle] = square;
            own[particle] = -z;
        }
    }
    Ok(own)
}

/// Gives each particle its own height, or the next one of its row, to the right
/// before the left, or of its column, below before above.
fn along_lines(
    own: &[f64],
    heights: &mut [f64],
    columns: usize,
    job: &Job<'_>,
) -> Result<(), Error> {
    // A row of the largest cloth can be as long as all of it, but takes a second or
    // two then.
    let rows = Job::STEPS.div_ceil(columns);
    // From the last row: the next height above.
    let mut next = vec![NONE; columns];
    let lines = own.chunks_exact(columns);
    let lines = lines.zip(heights.chunks_exact_mut(columns));
    for (row, (own, heights)) in lines.enumerate().rev() {
        if row % rows == 0 {
            job.check()?;
        }
        for ((next, &own), height) in next.iter_mut().zip(own).zip(heights) {
            *height = *next;
            if own > NONE {
                *next = own;
            }
        }
    }
    // From the first: the next one below, and those of the row.
    let mut below = vec![NONE; columns];
    let lines = own.chunks_exact(columns);
    let lines = lines.zip(heights.chunks_exact_mut(columns));
    for (row, (own, heights)) in lines.enumerate() {
        if row % rows == 0 {
            job.check()?;
        }
        let mut left = NONE;
        for ((&own, height), below) in own.iter().zip(&mut *heights).zip(&mut below) {
            if left > NONE {
                *height = left;
            } else if *below > NONE {
                *height = *below;
            }
            if own > NONE {
                (left, *below) = (own, own);
            }
        }
        let mut right = NONE;
        for (&own, height) in own.iter().zip(heights).rev() {
            if own > NONE {
                right = own;
            }
            if right > NONE {
                *height = right;
            }
        }
    }
    Ok(())
}

/// The search for a height among neighbours (`findHeightValByNeighbor`).
struct Search<'a> {
    own: &'a [f64],
    marks: Vec<u8>,
    /// The particles that are marked as stuck, but for those of a search without
    /// a result.
    stuck: Vec<usize>,
    /// How many steps from neighbour to neighbour the next height is away.
    distance: Vec<u32>,
    /// The particle whose height a search finds when nothing is marked.
    ends: Vec<u32>,
    /// What a search has seen, with room for every particle.
    list: Vec<u32>,
    cloth: &'a Cloth,
    job: &'a Job<'a>,
}

impl Search<'_> {
    fn neighbours(&self, particle: usize) -> impl Iterator<Item = usize> + use<> {
        let Cloth { columns, rows, .. } = *self.cloth;
        neighbours(particle % columns, particle / columns, columns, rows)
    }

    fn measure(&mut self) -> Result<(), Error> {
        // The particles whose neighbours are still to be told, the first and the
        // last. Until it is its turn, the end of each is the one after it.
        let mut queue: Option<(usize, usize)> = None;
        let push = |queue: &mut Option<(usize, usize)>, ends: &mut [u32], particle: usize| {
            if let Some((_, last)) = queue {
                ends[*last] = particle as u32;
                *last = particle;
            } else {
                *queue = Some((particle, particle));
            }
        };
        for (particle, &own) in self.own.iter().enumerate() {
            self.job.check_at(particle)?;
            if own > NONE {
                self.distance[particle] = 0;
                self.ends[particle] = particle as u32;
                // Those within the data have nobody to tell.
                if self.neighbours(particle).any(|n| self.own[n] <= NONE) {
                    push(&mut queue, &mut self.ends, particle);
                }
            }
        }
        let mut steps = 0;
        while let Some((particle, last)) = queue {
            let after = self.ends[particle] as usize;
            queue = (particle != last).then_some((after, last));
            steps += 1;
            self.job.check_at(steps)?;
            let distance = self.distance[particle];
            // All that are closer have their ends.
            let closer = self
                .neighbours(particle)
                .find(|&n| self.distance[n] < distance);
            self.ends[particle] = closer.map_or(particle as u32, |closer| self.ends[closer]);
            for neighbour in self.neighbours(particle) {
                if self.distance[neighbour] == u32::MAX {
                    self.distance[neighbour] = distance + 1;
                    push(&mut queue, &mut self.ends, neighbour);
                }
            }
        }
        Ok(())
    }

    /// The height that lasR finds from a particle without one, and the marks that
    /// it leaves.
    fn from(&mut self, particle: usize) -> Result<f64, Error> {
        let found = if self.free(particle) {
            self.ends[particle] as usize
        } else if let Some(found) = self.straight(particle) {
            found
        } else {
            return self.around(particle);
        };
        self.stick(particle);
        for neighbour in self.neighbours(particle) {
            if self.marks[neighbour] & STUCK != 0 {
                self.marks[neighbour] &= !STUCK;
                // Marked not long ago, so close to the end.
                if let Some(place) = self.stuck.iter().rposition(|&p| p == neighbour) {
                    self.stuck.swap_remove(place);
                }
            }
        }
        Ok(self.own[found])
    }

    fn stick(&mut self, particle: usize) {
        self.marks[particle] |= STUCK;
        self.stuck.push(particle);
    }

    /// Whether no marked particle can be in the way to a height: one that is lies
    /// closer to it by the steps to get there, of 2 columns and rows at most. The
    /// first step may go to a marked one.
    fn free(&self, particle: usize) -> bool {
        let distance = self.distance[particle];
        if distance <= CLOSE || distance == u32::MAX || self.stuck.len() > MANY {
            return false;
        }
        let place = |p: usize| (p % self.cloth.columns, p / self.cloth.columns);
        let (column, row) = place(particle);
        self.stuck.iter().all(|&other| {
            let (x, y) = place(other);
            let apart = column.abs_diff(x).max(row.abs_diff(y));
            let steps = distance.saturating_sub(self.distance[other]);
            steps < 2 || apart > 2 * steps as usize
        })
    }

    /// The end of the first shortest way to a height, the neighbours being taken
    /// in their order at every step, which is the height that a search in
    /// widening circles meets first. Only the first step may go to a marked
    /// particle. `None` when marks block all ways of that length.
    fn straight(&mut self, particle: usize) -> Option<usize> {
        self.list.clear();
        let mut way = vec![particle];
        let found = loop {
            let Some(&at) = way.last() else {
                break None;
            };
            let distance = self.distance[at];
            if distance == 0 {
                break Some(at);
            }
            if distance == u32::MAX {
                break None;
            }
            let blocked = if way.len() == 1 { DEAD } else { DEAD | STUCK };
            let next = self
                .neighbours(at)
                .find(|&n| self.distance[n] == distance - 1 && self.marks[n] & blocked == 0);
            if let Some(next) = next {
                way.push(next);
            } else {
                way.pop();
                self.marks[at] |= DEAD;
                self.list.push(at as u32);
            }
        };
        for &particle in &self.list {
            self.marks[particle as usize] &= !DEAD;
        }
        found
    }

    /// lasR's own search, for the rare particle whose shortest ways are blocked.
    /// What a search without a result has seen stays marked, so that all such
    /// searches together see each particle once.
    fn around(&mut self, particle: usize) -> Result<f64, Error> {
        self.stick(particle);
        // The first ones are not marked, and can come twice.
        self.list.clear();
        self.list
            .extend(self.neighbours(particle).map(|n| n as u32));
        let mut next = 0;
        while let Some(&at) = self.list.get(next) {
            next += 1;
            self.job.check_at(next)?;
            let at = at as usize;
            if self.own[at] > NONE {
                for &particle in &self.list {
                    self.marks[particle as usize] &= !STUCK;
                }
                let marks = &self.marks;
                self.stuck.retain(|&p| marks[p] & STUCK != 0);
                return Ok(self.own[at]);
            }
            for neighbour in self.neighbours(at) {
                if self.marks[neighbour] & STUCK == 0 {
                    self.marks[neighbour] |= STUCK;
                    self.list.push(neighbour as u32);
                }
            }
        }
        Ok(NONE)
    }
}
