//! The coordinates that decide on the cell of a point (DM-16, DM-29, D136).

use lasr_core::flags::REMOVED;
use lasr_core::{PointCloud, Scaling};

/// The X and Y of the points of a chunk or a batch as their sources give them.
///
/// The points of a chunk are converted to the scale and offset of the chunk
/// (DM-14), which moves those of other sources by up to half a step. Their cells
/// go by the coordinates before (DM-29), which are the same whatever chunk reads
/// a point. Nothing is kept when every source has the numbers of the chunk, the
/// usual case; else the stored X and Y of each point, 8 bytes
/// ([`bytes_per_point`](Self::bytes_per_point)), beside the cloud.
///
/// Every batch of a chunk announces all sources of the chunk, also those that it
/// has no point of: whether anything is kept depends on them, and batches that
/// differ in it cannot be joined.
///
/// It goes along with the points: what adds some calls [`push`](Self::push),
/// what joins batches [`append`](Self::append), and before
/// [`compact`](lasr_algo::removal::compact) takes the marked ones out of the
/// cloud, [`retain`](Self::retain) takes them out here.
#[derive(Clone, Debug, PartialEq)]
pub struct SourcePlaces {
    /// The X and the Y of the chunk.
    chunk: [Scaling; 2],
    kept: Option<Kept>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Kept {
    x: Vec<i32>,
    y: Vec<i32>,
    /// The scales and offsets of the points up to an index, not included, from
    /// that of the entry before.
    runs: Vec<(usize, [Scaling; 2])>,
}

impl SourcePlaces {
    /// For no points yet, of a chunk in this scale and offset of X and Y, read
    /// from sources of these: those of the files, and of a dataset of EPT, not
    /// of a tile that has its own (DM-16).
    pub fn new(chunk: [Scaling; 2], sources: impl IntoIterator<Item = [Scaling; 2]>) -> Self {
        let differs = sources.into_iter().any(|source| source != chunk);
        Self {
            chunk,
            kept: differs.then(Kept::default),
        }
    }

    /// What it keeps of each point, for the estimate of a chunk (EN-13).
    pub fn bytes_per_point(&self) -> usize {
        if self.kept.is_some() {
            2 * size_of::<i32>()
        } else {
            0
        }
    }

    /// Adds points of a source, by the X and Y that it stores.
    ///
    /// # Panics
    ///
    /// When there is not one X for each Y, or when the source has other numbers
    /// than the chunk and was not announced.
    pub fn push(&mut self, x: &[i32], y: &[i32], source: [Scaling; 2]) {
        assert_eq!(x.len(), y.len(), "a point has an X and a Y");
        let Some(kept) = &mut self.kept else {
            assert!(source == self.chunk, "a source that was not announced");
            return;
        };
        if x.is_empty() {
            return;
        }
        kept.x.extend_from_slice(x);
        kept.y.extend_from_slice(y);
        kept.ends_with(source);
    }

    /// Adds the points of another, after these.
    ///
    /// # Panics
    ///
    /// When it is that of another chunk, or announced other sources than this
    /// one, so that only one of the two keeps the places.
    pub fn append(&mut self, other: &Self) {
        assert!(self.chunk == other.chunk, "the places of another chunk");
        match (&mut self.kept, &other.kept) {
            (None, None) => {}
            (Some(kept), Some(other)) => {
                let before = kept.x.len();
                kept.x.extend_from_slice(&other.x);
                kept.y.extend_from_slice(&other.y);
                for &(end, scaling) in &other.runs {
                    kept.run_to(before + end, scaling);
                }
            }
            _ => panic!("batches that announced different sources"),
        }
    }

    /// Takes out the points that these flags of the cloud mark as removed.
    ///
    /// # Panics
    ///
    /// When the flags are not of as many points as it keeps.
    pub fn retain(&mut self, flags: &[u8]) {
        let Some(kept) = &mut self.kept else {
            return;
        };
        assert_eq!(flags.len(), kept.x.len(), "the flags of other points");
        let (mut start, mut left) = (0, 0);
        let runs = std::mem::take(&mut kept.runs);
        for (end, scaling) in runs {
            for point in start..end {
                if flags[point] & REMOVED == 0 {
                    kept.x[left] = kept.x[point];
                    kept.y[left] = kept.y[point];
                    left += 1;
                }
            }
            kept.run_to(left, scaling);
            start = end;
        }
        for column in [&mut kept.x, &mut kept.y] {
            column.truncate(left);
            column.shrink_to_fit();
        }
    }

    /// Calls `each` with the index and the coordinates of every point of the
    /// cloud that these are the places of, in their order.
    ///
    /// # Panics
    ///
    /// When the cloud has not as many points.
    pub fn for_each(&self, cloud: &PointCloud, mut each: impl FnMut(usize, f64, f64)) {
        let mut run = |from: usize, x: &[i32], y: &[i32], [sx, sy]: [Scaling; 2]| {
            for (i, (&x, &y)) in x.iter().zip(y).enumerate() {
                each(from + i, sx.coordinate(x), sy.coordinate(y));
            }
        };
        let Some(kept) = &self.kept else {
            run(0, cloud.x(), cloud.y(), self.chunk);
            return;
        };
        assert_eq!(kept.x.len(), cloud.len(), "the places of other points");
        let mut from = 0;
        for &(end, scaling) in &kept.runs {
            run(from, &kept.x[from..end], &kept.y[from..end], scaling);
            from = end;
        }
    }
}

impl Kept {
    fn ends_with(&mut self, scaling: [Scaling; 2]) {
        self.run_to(self.x.len(), scaling);
    }

    /// The points up to `end` that no run holds yet have this scaling.
    fn run_to(&mut self, end: usize, scaling: [Scaling; 2]) {
        match self.runs.last_mut() {
            Some((last, _)) if *last == end => {}
            None if end == 0 => {}
            Some((last, same)) if *same == scaling => *last = end,
            _ => self.runs.push((end, scaling)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lasr_core::{Column, Schema};

    fn scaling(scale: f64, offset: f64) -> [Scaling; 2] {
        [Scaling::new(scale, offset).unwrap(); 2]
    }

    fn cloud(x: &[i32], [sx, sy]: [Scaling; 2]) -> PointCloud {
        let schema = Schema::new(sx, sy, Scaling::IDENTITY);
        let columns = [x, x, x].map(|v| Column::from(v.to_vec())).into();
        PointCloud::from_columns(schema, columns, vec![0; x.len()]).unwrap()
    }

    fn all(places: &SourcePlaces, cloud: &PointCloud) -> Vec<f64> {
        let mut found = Vec::new();
        places.for_each(cloud, |i, x, y| {
            assert_eq!((i, x), (found.len(), y));
            found.push(x);
        });
        found
    }

    #[test]
    fn nothing_is_kept_of_sources_in_the_scale_of_the_chunk() {
        let chunk = scaling(0.01, 5.0);
        let mut places = SourcePlaces::new(chunk, [chunk, chunk]);
        assert_eq!(places.bytes_per_point(), 0);
        places.push(&[1, 2], &[1, 2], chunk);
        places.retain(&[0, REMOVED]);
        assert_eq!(all(&places, &cloud(&[7], chunk)), [5.07]);
    }

    #[test]
    fn the_places_of_the_sources_go_along_with_the_points() {
        let (chunk, fine) = (scaling(0.25, 0.0), scaling(0.01, 0.0));
        let mut places = SourcePlaces::new(chunk, [chunk, fine]);
        assert_eq!(places.bytes_per_point(), 8);
        places.push(&[], &[], fine);
        places.push(&[1, 2], &[1, 2], chunk);
        places.push(&[96, 97], &[96, 97], fine);
        let mut batch = SourcePlaces::new(chunk, [fine]);
        batch.push(&[99], &[99], fine);
        batch.push(&[4], &[4], chunk);
        places.append(&batch);
        let converted = cloud(&[1, 2, 4, 4, 4, 4], chunk);
        assert_eq!(all(&places, &converted), [0.25, 0.5, 0.96, 0.97, 0.99, 1.0]);
        // The first run goes whole, and one point of the second.
        places.retain(&[REMOVED, REMOVED, REMOVED, 0, 0, 0]);
        assert_eq!(all(&places, &cloud(&[4, 4, 4], chunk)), [0.97, 0.99, 1.0]);
        places.push(&[8], &[8], chunk);
        assert_eq!(
            all(&places, &cloud(&[4, 4, 4, 8], chunk)),
            [0.97, 0.99, 1.0, 2.0]
        );
        places.retain(&[REMOVED; 4]);
        assert_eq!(all(&places, &cloud(&[], chunk)), [0.0; 0]);
    }

    #[test]
    #[should_panic(expected = "not announced")]
    fn a_source_of_other_numbers_must_be_announced() {
        let chunk = scaling(0.25, 0.0);
        SourcePlaces::new(chunk, [chunk]).push(&[1], &[1], scaling(0.01, 0.0));
    }
}
