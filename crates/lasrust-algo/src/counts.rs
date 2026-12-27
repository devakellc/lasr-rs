//! What `summarise` counts (ST-3): points, those of each return and each
//! class, and two histograms.
//!
//! Every count is an exact integer, so that the counts of batches and of chunks
//! add up to the same whatever the order (EN-21, EN-31).
//!
//! The counts are those of `src/LASRstages/summary.cpp` of lasR at `c16f7aa9`
//! (GPL-3.0, `THIRD_PARTY.md`).

use std::collections::BTreeMap;

use lasrust_core::flags::{BUFFERED, REMOVED};
use lasrust_core::{PointCloud, Schema};
use rayon::prelude::*;

use crate::mask::Mask;
use crate::operand::{BLOCK, Operand, Unread, unread};
use crate::removal::WORK;

/// The attributes that [`Counts::of`] reads.
pub const COUNTED: [&str; 7] = [
    "Z",
    "Intensity",
    "ReturnNumber",
    "NumberOfReturns",
    "Classification",
    "Withheld",
    "Synthetic",
];

/// The widths of the bins of the histograms of `summarise`, each above 0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bins {
    /// Of Z.
    pub z: f64,
    /// Of the intensity.
    pub intensity: f64,
}

/// The counts of some points: a batch, a chunk or a run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// The number of points.
    pub npoints: u64,
    /// Those of a pulse with one return.
    pub nsingle: u64,
    /// Those flagged withheld.
    pub nwithheld: u64,
    /// Those flagged synthetic.
    pub nsynthetic: u64,
    /// The points of each return number that has some. A number is a whole one,
    /// its fraction cut, should a stage have made the attribute anew with a
    /// type that has others.
    pub per_return: BTreeMap<i64, u64>,
    /// The points of each class that has some.
    pub per_class: BTreeMap<i64, u64>,
    /// The points of each bin of Z that has some, by its index
    /// `floor(value / width)`.
    pub z: BTreeMap<i64, u64>,
    /// The points of each bin of the intensity that has some.
    pub intensity: BTreeMap<i64, u64>,
}

/// The points of a cloud that a result counts (ST-3): those of the core region
/// of the chunk, and not those that a stage has just removed.
pub fn core_points(cloud: &PointCloud) -> Mask {
    let flags = cloud.flags();
    Mask::from_fn(cloud.len(), |i| flags[i] & (BUFFERED | REMOVED) == 0)
}

impl Counts {
    /// The counts of the points of `mask`. An attribute that is not there reads
    /// as 0 ([`unread`](Self::unread)).
    ///
    /// # Panics
    ///
    /// When the mask is not of as many points as the cloud.
    pub fn of(cloud: &PointCloud, mask: &Mask, bins: Bins) -> Self {
        assert_eq!(mask.len(), cloud.len(), "the mask of another cloud");
        (0..cloud.len().div_ceil(WORK))
            .into_par_iter()
            .map(|block| {
                let start = block * WORK;
                Self::of_block(cloud, mask, bins, start, WORK.min(cloud.len() - start))
            })
            .reduce(Self::default, |mut a, b| {
                a.add(&b);
                a
            })
    }

    /// The attributes that read as 0 on clouds of this schema, to warn of
    /// (DM-6).
    pub fn unread(schema: &Schema) -> Vec<Unread> {
        unread(&COUNTED.map(str::to_owned), schema)
    }

    /// Adds the counts of other points.
    pub fn add(&mut self, other: &Self) {
        self.npoints += other.npoints;
        self.nsingle += other.nsingle;
        self.nwithheld += other.nwithheld;
        self.nsynthetic += other.nsynthetic;
        for (counts, others) in [
            (&mut self.per_return, &other.per_return),
            (&mut self.per_class, &other.per_class),
            (&mut self.z, &other.z),
            (&mut self.intensity, &other.intensity),
        ] {
            for (&key, count) in others {
                *counts.entry(key).or_default() += count;
            }
        }
    }

    fn of_block(cloud: &PointCloud, mask: &Mask, bins: Bins, start: usize, len: usize) -> Self {
        let operands = COUNTED.map(Operand::canonical);
        let [mut z, mut intensity, mut returns, mut classes] =
            std::array::from_fn(|_| Tally::default());
        let mut counts = Self::default();
        let mut values = [[0.0; BLOCK]; COUNTED.len()];
        for from in (start..start + len).step_by(BLOCK) {
            let n = BLOCK.min(start + len - from);
            let mut points = mask.iter_block(from, n).peekable();
            if points.peek().is_none() {
                continue;
            }
            for (operand, values) in operands.iter().zip(&mut values) {
                operand.read(cloud, from, &mut values[..n]);
            }
            let [zs, intensities, numbers, of, class, withheld, synthetic] = &values;
            for i in points {
                counts.npoints += 1;
                counts.nsingle += u64::from(of[i] == 1.0);
                counts.nwithheld += u64::from(withheld[i] == 1.0);
                counts.nsynthetic += u64::from(synthetic[i] == 1.0);
                // The conversions cut the fraction and saturate.
                returns.count(numbers[i] as i64);
                classes.count(class[i] as i64);
                z.count((zs[i] / bins.z).floor() as i64);
                intensity.count((intensities[i] / bins.intensity).floor() as i64);
            }
        }
        counts.per_return = returns.finish();
        counts.per_class = classes.finish();
        counts.z = z.finish();
        counts.intensity = intensity.finish();
        counts
    }
}

/// How often each key was counted. Keys near the first one, as nearly all are,
/// are counted in an array.
#[derive(Default)]
struct Tally {
    /// The key of the first place of `near`.
    base: i64,
    near: Vec<u64>,
    far: BTreeMap<i64, u64>,
}

/// The keys counted in an array, half of them below the first key.
const NEAR: i64 = 2048;

impl Tally {
    fn count(&mut self, key: i64) {
        if self.near.is_empty() {
            self.base = key.saturating_sub(NEAR / 2);
            self.near = vec![0; NEAR as usize];
        }
        let place = key.checked_sub(self.base);
        let place = place.and_then(|place| usize::try_from(place).ok());
        match place.and_then(|place| self.near.get_mut(place)) {
            Some(count) => *count += 1,
            None => *self.far.entry(key).or_default() += 1,
        }
    }

    fn finish(self) -> BTreeMap<i64, u64> {
        let mut counts = self.far;
        let near = (0..).zip(self.near).filter(|(_, count)| *count > 0);
        counts.extend(near.map(|(place, count): (i64, u64)| (self.base + place, count)));
        counts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lasrust_core::attribute::{Attribute, Scaling, StorageType, canonical};
    use lasrust_core::flags::Flag;

    const BINS: Bins = Bins {
        z: 2.0,
        intensity: 50.0,
    };

    fn cloud(n: usize) -> PointCloud {
        let z = Scaling::new(0.01, 0.0).unwrap();
        let mut schema = Schema::new(Scaling::IDENTITY, Scaling::IDENTITY, z);
        for attribute in [
            canonical::INTENSITY,
            canonical::RETURN_NUMBER,
            canonical::NUMBER_OF_RETURNS,
            canonical::CLASSIFICATION,
        ] {
            schema.push(attribute).unwrap();
        }
        schema.add_flag(Flag::Withheld).unwrap();
        schema.add_flag(Flag::Synthetic).unwrap();
        let of = |f: fn(usize) -> u8| (0..n).map(f).collect::<Vec<u8>>();
        // A step that no block has as a period.
        let z = (0..n as i64).map(|i| (i * 7919 % 100_003 - 50_000) as i32);
        let intensity = (0..n).map(|i| (i * 7907 % 65_536) as u16);
        PointCloud::from_columns(
            schema,
            vec![
                vec![0i32; n].into(),
                vec![0i32; n].into(),
                z.collect::<Vec<_>>().into(),
                intensity.collect::<Vec<_>>().into(),
                of(|i| (i % 5) as u8).into(),
                of(|i| (i % 3) as u8).into(),
                of(|i| (i * 31 % 256) as u8).into(),
            ],
            (0..n)
                .map(|i| match i % 11 {
                    0 => BUFFERED,
                    1 => Flag::Withheld.mask(),
                    2 => Flag::Synthetic.mask() | Flag::Withheld.mask(),
                    3 => REMOVED,
                    _ => 0,
                })
                .collect(),
        )
        .unwrap()
    }

    /// One point at a time, as lasR counts.
    fn by_hand(cloud: &PointCloud, mask: &Mask) -> Counts {
        let mut counts = Counts::default();
        let value = |name: &str, i: usize| {
            let mut out = [0.0];
            Operand::canonical(name).read(cloud, i, &mut out);
            out[0]
        };
        for i in mask.iter() {
            counts.npoints += 1;
            counts.nsingle += u64::from(value("NumberOfReturns", i) == 1.0);
            counts.nwithheld += u64::from(value("Withheld", i) == 1.0);
            counts.nsynthetic += u64::from(value("Synthetic", i) == 1.0);
            for (map, key) in [
                (&mut counts.per_return, value("ReturnNumber", i)),
                (&mut counts.per_class, value("Classification", i)),
                (&mut counts.z, value("Z", i) / BINS.z),
                (
                    &mut counts.intensity,
                    value("Intensity", i) / BINS.intensity,
                ),
            ] {
                *map.entry(key.floor() as i64).or_default() += 1;
            }
        }
        counts
    }

    #[test]
    fn the_counts_are_those_of_the_core_points_for_any_number_of_threads() {
        let pools = [1, 2, 8].map(|threads| {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
            pool.build().unwrap()
        });
        for n in [0, 1, BLOCK, BLOCK + 1, WORK, 2 * WORK + 77] {
            let cloud = cloud(n);
            let core = core_points(&cloud);
            assert_eq!(
                core.count(),
                (0..n).filter(|i| ![0, 3].contains(&(i % 11))).count()
            );
            let sparse = Mask::from_fn(n, |i| i % (3 * BLOCK) == 5);
            for mask in [&core, &sparse, &Mask::all(n)] {
                let expected = by_hand(&cloud, mask);
                for pool in &pools {
                    let found = pool.install(|| Counts::of(&cloud, mask, BINS));
                    assert_eq!(
                        found,
                        expected,
                        "{n} points, {} threads",
                        pool.current_num_threads()
                    );
                }
            }
        }
    }

    #[test]
    fn counts_add_up_in_any_order() {
        let cloud = cloud(5000);
        let part = |k: usize| Mask::from_fn(5000, |i| i % 3 == k);
        let whole = Counts::of(&cloud, &Mask::all(5000), BINS);
        for order in [[0, 1, 2], [2, 0, 1]] {
            let mut sum = Counts::default();
            for k in order {
                sum.add(&Counts::of(&cloud, &part(k), BINS));
            }
            assert_eq!(sum, whole);
        }
    }

    /// Bins are floors, below 0 too, and far from each other.
    #[test]
    fn keys_far_apart_are_counted() {
        let mut tally = Tally::default();
        let keys = [
            0,
            1,
            1,
            -1,
            5000,
            i64::MIN,
            i64::MAX,
            1023,
            1024,
            -1024,
            -1025,
        ];
        keys.iter().for_each(|&key| tally.count(key));
        let mut expected = BTreeMap::new();
        for key in keys {
            *expected.entry(key).or_default() += 1;
        }
        assert_eq!(tally.finish(), expected);
        for first in [i64::MIN, i64::MAX] {
            let mut tally = Tally::default();
            [first, 0, first].iter().for_each(|&key| tally.count(key));
            assert_eq!(tally.finish(), BTreeMap::from([(first, 2), (0, 1)]));
        }
    }

    /// DM-6, and an attribute that a stage made anew with a type of its own.
    #[test]
    fn attributes_that_are_gone_or_of_another_type() {
        let mut cloud = cloud(3);
        cloud.retain_attributes(|name| !["Intensity", "Withheld", "ReturnNumber"].contains(&name));
        let names: Vec<_> = Counts::unread(cloud.schema())
            .into_iter()
            .map(|u| u.attribute)
            .collect();
        assert_eq!(names, ["Intensity", "ReturnNumber", "Withheld"]);
        let number = Attribute::new("ReturnNumber", StorageType::F64, Scaling::IDENTITY, "");
        cloud.add_attribute(number).unwrap();
        let id = cloud.columns().len() - 1;
        if let lasrust_core::ValuesMut::F64(v) = cloud.values_mut(id) {
            v.copy_from_slice(&[300.9, -1.5, 1e300]);
        }
        let counts = Counts::of(&cloud, &Mask::all(3), BINS);
        assert_eq!(counts.nwithheld, 0);
        assert_eq!(counts.intensity, BTreeMap::from([(0, 3)]));
        let expected = BTreeMap::from([(300, 1), (-1, 1), (i64::MAX, 1)]);
        assert_eq!(counts.per_return, expected);
    }
}
