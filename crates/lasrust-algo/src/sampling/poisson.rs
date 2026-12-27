//! Points no two of which are nearer to each other than a distance.
//!
//! What is kept is defined by an order: each point in turn is kept unless one
//! kept before it is too near. To do so with many threads, every voxel of the
//! size of the distance decides its own points in that order. One that has no
//! kept point near goes at once; one that has none waits until the voxels
//! around have decided all that come before it, and is then kept. The result is
//! that of the points one by one, whatever voxel gets there first.

use std::sync::atomic::{AtomicU32, Ordering};

use rayon::prelude::*;

use super::{Order, Ranks};
use crate::mask::Mask;
use crate::voxels::{CellError, Cells, Coordinates, Lattice, Neighbours};

/// Voxels fewer than these are not worth a second thread.
const FEW: usize = 256;

/// From so many threads on the rounds of [`Sampler::run`] are quicker than one thread
/// that never waits, in the order of the cloud.
const MANY: usize = 4;

/// The points of `points` that go so that no two of those that stay are nearer
/// to each other than `distance` in space, and none that went could stay beside
/// them: the stage `sampling_poisson`. Two at exactly the distance both stay.
///
/// The points are looked at in `order`, and each is kept that is not too near
/// to one kept before it, as in lasR: in the order of the cloud these are the
/// points that lasR keeps with a `shuffle_size` of 0.
///
/// Whether a point stays depends on those around it, on what is around those,
/// and so on. No buffer makes the chunks agree in every case: across the edge
/// between two chunks, points can be nearer to each other than the distance. The
/// wider the buffer the fewer, in a random order with one seed for the run.
///
/// # Errors
///
/// When `distance` or its square is not a finite number above 0, or a
/// coordinate is not finite.
///
/// # Panics
///
/// When the mask is not of as many points as the coordinates.
pub fn poisson(
    coordinates: &Coordinates,
    points: &Mask,
    distance: f64,
    order: Order,
) -> Result<Mask, CellError> {
    let square = distance * distance;
    if !(distance > 0.0 && square.is_normal()) {
        return Err(CellError::Size { size: distance });
    }
    if order == Order::Cloud && rayon::current_num_threads() < MANY {
        return one_by_one(coordinates, points, distance);
    }
    let sampler = Sampler::new(coordinates, points, distance, order)?;
    sampler.run();
    let mut gone = points.clone();
    for voxel in 0..sampler.neighbours.len() {
        let kept = sampler.kept(voxel);
        kept.for_each(|place| gone.remove(sampler.points[place] as usize));
    }
    Ok(gone)
}

/// The same in the order of the cloud, one point after the other by one thread: no voxel
/// waits for another, to be looked at again with all that is around it.
fn one_by_one(coordinates: &Coordinates, points: &Mask, distance: f64) -> Result<Mask, CellError> {
    let lattice = Lattice::neighbourhoods(distance, coordinates, points);
    let (cells, neighbours) = Cells::with_neighbours(&lattice, coordinates, points)?;
    let mut voxel_of = vec![0; coordinates.len()];
    for voxel in 0..cells.len() {
        for &point in &cells.points[cells.range(voxel)] {
            voxel_of[point as usize] = voxel as u32;
        }
    }
    let square = distance * distance;
    // The points that each voxel kept, from the place of its first point on.
    let mut places = vec![[0.0; 3]; cells.points.len()];
    let mut counts = vec![0u32; cells.len()];
    let mut gone = points.clone();
    for point in points.iter() {
        let at = coordinates.at(point);
        let voxel = voxel_of[point] as usize;
        let of = |voxel: usize| {
            let start = cells.starts[voxel] as usize;
            start..start + counts[voxel] as usize
        };
        let is_near = |voxel: usize| places[of(voxel)].iter().any(|&p| too_near(at, p, square));
        // Its own voxel first: nearly all points go for one there.
        if is_near(voxel) || neighbours[voxel].iter().any(|v| v != voxel && is_near(v)) {
            continue;
        }
        let free = of(voxel).end;
        places[free] = at;
        counts[voxel] += 1;
        gone.remove(point);
    }
    Ok(gone)
}

#[inline]
fn too_near(a: [f64; 3], b: [f64; 3], square: f64) -> bool {
    let [x, y, z] = [0, 1, 2].map(|i| (a[i] - b[i]) * (a[i] - b[i]));
    x + y + z < square
}

/// Sorts the points of each cell by a rank, those of the same by their number.
fn sort_each(cells: &mut Cells, rank: impl Fn(u32) -> u64 + Sync) {
    let mut rest = cells.points.as_mut_slice();
    let mut slices = Vec::with_capacity(cells.starts.len());
    for ends in cells.starts.windows(2) {
        let (points, after) = rest.split_at_mut((ends[1] - ends[0]) as usize);
        rest = after;
        if points.len() > 1 {
            slices.push(points);
        }
    }
    slices
        .into_par_iter()
        .with_min_len(FEW)
        .for_each_init(Vec::new, |ranked, points| {
            ranked.clear();
            ranked.extend(points.iter().map(|&point| (rank(point), point)));
            ranked.sort_unstable();
            for (out, &(_, point)) in points.iter_mut().zip(&*ranked) {
                *out = point;
            }
        });
}

struct Voxel {
    /// The place of its first point; those of the next voxel follow its last.
    start: u32,
    /// The place of the first point that is not decided. Only the thread that
    /// has the voxel in a round moves it.
    next: AtomicU32,
    /// How many points it kept.
    kept: AtomicU32,
    /// The voxel around it that has to go on first, when it waits.
    waits_for: AtomicU32,
}

struct Sampler {
    /// `None` for the order of the cloud.
    ranks: Option<Ranks>,
    square: f64,
    /// The voxels, and one that starts where the last ends.
    voxels: Vec<Voxel>,
    /// The points of the voxels, those of each in the order they are decided.
    points: Vec<u32>,
    /// Where they are.
    places: Vec<[f64; 3]>,
    /// From the start of each voxel on, which of its points it kept.
    kept: Vec<AtomicU32>,
    neighbours: Vec<Neighbours>,
}

impl Sampler {
    /// Every voxel with all its points undecided.
    fn new(
        coordinates: &Coordinates,
        points: &Mask,
        distance: f64,
        order: Order,
    ) -> Result<Self, CellError> {
        let lattice = Lattice::neighbourhoods(distance, coordinates, points);
        let (mut cells, neighbours) = Cells::with_neighbours(&lattice, coordinates, points)?;
        let ranks = Ranks::new(order, coordinates);
        if let Some(ranks) = &ranks {
            sort_each(&mut cells, |point| ranks.of(coordinates.at(point as usize)));
        }
        let voxel = |&start| Voxel {
            start,
            next: AtomicU32::new(start),
            kept: AtomicU32::new(0),
            waits_for: AtomicU32::new(0),
        };
        Ok(Self {
            ranks,
            square: distance * distance,
            voxels: cells.starts.par_iter().map(voxel).collect(),
            places: cells
                .points
                .par_iter()
                .map(|&point| coordinates.at(point as usize))
                .collect(),
            kept: cells.points.par_iter().map(|_| AtomicU32::new(0)).collect(),
            points: cells.points,
            neighbours,
        })
    }

    /// Rounds in which each voxel that may go on decides what it can. The voxel
    /// that has the first of all undecided points decides at least that one, and
    /// one that waits does so for a voxel that has an earlier point, and is woken
    /// when that one went on: so they come to an end.
    fn run(&self) {
        let mut awake: Vec<u32> = (0..self.voxels.len() as u32 - 1).collect();
        while !awake.is_empty() {
            awake = if awake.len() < FEW {
                let mut around = Vec::new();
                awake.retain(|&voxel| self.advance(voxel, &mut around));
                awake.iter().flat_map(|&voxel| self.woken(voxel)).collect()
            } else {
                let moved: Vec<u32> = awake
                    .into_par_iter()
                    .with_min_len(FEW / 4)
                    .map_init(Vec::new, |around, voxel| {
                        self.advance(voxel, around).then_some(voxel)
                    })
                    .flatten_iter()
                    .collect();
                moved
                    .into_par_iter()
                    .with_min_len(FEW / 4)
                    .flat_map_iter(|voxel| self.woken(voxel))
                    .collect()
            };
        }
    }

    /// The voxels that wait for one that went on, which may be one still.
    fn woken(&self, voxel: u32) -> impl Iterator<Item = u32> + '_ {
        let around = self.neighbours[voxel as usize].iter();
        around.map(|other| other as u32).filter(move |&other| {
            self.undecided(other as usize).is_some()
                && self.voxels[other as usize]
                    .waits_for
                    .load(Ordering::Relaxed)
                    == voxel
        })
    }

    /// The first undecided place of a voxel.
    #[inline]
    fn undecided(&self, voxel: usize) -> Option<usize> {
        let next = self.voxels[voxel].next.load(Ordering::Acquire);
        (next < self.voxels[voxel + 1].start).then_some(next as usize)
    }

    /// The places of the points that a voxel kept.
    #[inline]
    fn kept(&self, voxel: usize) -> impl Iterator<Item = usize> + '_ {
        let Voxel { start, kept, .. } = &self.voxels[voxel];
        let start = *start as usize;
        let kept = kept.load(Ordering::Acquire) as usize;
        let kept = self.kept[start..start + kept].iter();
        kept.map(|place| place.load(Ordering::Relaxed) as usize)
    }

    /// Decides the points of a voxel until one has to wait; whether there was
    /// one to decide. `near` is room for the points kept around it.
    fn advance(&self, voxel: u32, near: &mut Vec<[f64; 3]>) -> bool {
        let voxel = voxel as usize;
        let Voxel {
            start, next, kept, ..
        } = &self.voxels[voxel];
        let first = next.load(Ordering::Relaxed);
        let end = self.voxels[voxel + 1].start;
        let mut count = kept.load(Ordering::Relaxed);
        near.clear();
        let around = self.neighbours[voxel].iter();
        near.extend(
            around
                .flat_map(|other| self.kept(other))
                .map(|place| self.places[place]),
        );
        for place in first..end {
            let at = self.places[place as usize];
            // Nearly all points go for one that was kept long ago, often the one
            // that the point before them went for.
            if let Some(found) = near.iter().position(|&other| self.too_near(at, other)) {
                near.swap(0, found);
            } else {
                match self.stays(voxel, place as usize) {
                    Err(other) => {
                        let waits_for = &self.voxels[voxel].waits_for;
                        waits_for.store(other as u32, Ordering::Relaxed);
                        return place > first;
                    }
                    Ok(false) => {}
                    Ok(true) => {
                        let free = &self.kept[(start + count) as usize];
                        free.store(place, Ordering::Relaxed);
                        count += 1;
                        kept.store(count, Ordering::Release);
                        near.push(at);
                    }
                }
            }
            next.store(place + 1, Ordering::Release);
        }
        true
    }

    /// Whether a point stays that is not too near to any of its voxel; or the
    /// voxel that has to go on before that is known.
    fn stays(&self, voxel: usize, place: usize) -> Result<bool, usize> {
        let rank = self.rank(place);
        let at = self.places[place];
        let mut before = None;
        for other in self.neighbours[voxel].iter().filter(|&v| v != voxel) {
            // First whether it has decided all that comes before this point: what
            // it kept of that is then seen below. What it may keep later comes
            // after this point only once this one is decided.
            if before.is_none()
                && self
                    .undecided(other)
                    .is_some_and(|next| self.rank(next) < rank)
            {
                before = Some(other);
            }
            if self
                .kept(other)
                .any(|kept| self.too_near(at, self.places[kept]))
            {
                return Ok(false);
            }
        }
        before.map_or(Ok(true), Err)
    }

    #[inline]
    fn too_near(&self, a: [f64; 3], b: [f64; 3]) -> bool {
        too_near(a, b, self.square)
    }

    #[inline]
    fn rank(&self, place: usize) -> (u64, u32) {
        let rank = self
            .ranks
            .as_ref()
            .map_or(0, |ranks| ranks.of(self.places[place]));
        (rank, self.points[place])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lasrust_core::attribute::Scaling;

    /// What another thread may do between the two looks at the voxels around.
    #[test]
    fn a_point_kept_since_the_first_look_is_seen() {
        // At a distance of 7 the first two stay, in one voxel, and the third, in
        // the next, is too near to the second.
        let x = [0, 7, 9];
        let coordinates = Coordinates::new([&x, &[0; 3], &[0; 3]], [Scaling::IDENTITY; 3]);
        let sampler = Sampler::new(&coordinates, &Mask::all(3), 7.0, Order::Cloud).unwrap();
        assert_eq!(sampler.neighbours.len(), 2);
        assert_eq!(sampler.stays(1, 2), Err(0));
        assert!(sampler.advance(0, &mut Vec::new()));
        assert_eq!(sampler.stays(1, 2), Ok(false));
    }
}
