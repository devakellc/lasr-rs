//! Index and point files made for the tests: an index written as LASlib
//! writes one (`LASindex::add`, `complete` and `write`), from its own
//! description of the tree and not from the code under test.

use std::collections::BTreeMap;

use super::bytes;

/// The number that a cell index of a level starts from.
fn offset(level: u32) -> u32 {
    (0..level).map(|l| 4u32.pow(l)).sum()
}

/// A cell: its index, its number of points, and its intervals, both ends
/// included.
pub type Cell = (u32, u64, Vec<(u64, u64)>);

/// An index in parts, to be written or damaged.
#[derive(Clone)]
pub struct Index {
    pub levels: u32,
    /// `[xmin, xmax, ymin, ymax]`, in the order of the file.
    pub edges: [f32; 4],
    pub version: u32,
    pub cells: Vec<Cell>,
}

impl Index {
    /// The parts of a file with 32-bit intervals.
    pub fn read(data: &[u8]) -> Self {
        let word = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
        assert_eq!((&data[16..20], word(56)), (&b"LASQ"[..], 0));
        let mut at = 64;
        let mut next = || {
            at += 4;
            word(at - 4)
        };
        let cells = (0..word(60))
            .map(|_| {
                let (index, held, points) = (next(), next(), next());
                let intervals = (0..held)
                    .map(|_| (u64::from(next()), u64::from(next())))
                    .collect();
                (index, u64::from(points), intervals)
            })
            .collect();
        Self {
            levels: word(24),
            edges: [36, 40, 44, 48].map(|at| f32::from_bits(word(at))),
            version: 0,
            cells,
        }
    }

    /// The index of `points`, record by record: a tree of `levels` levels;
    /// intervals of a cell joined when at most `threshold` records are
    /// between them; four sibling cells joined while they hold fewer than
    /// `minimum` points together.
    pub fn of(
        points: &[(f64, f64)],
        levels: u32,
        edges: [f32; 4],
        threshold: u64,
        minimum: u64,
    ) -> Self {
        let mut found: BTreeMap<(u32, u32), Vec<u64>> = BTreeMap::new();
        for (record, &(x, y)) in points.iter().enumerate() {
            let [mut x0, mut x1, mut y0, mut y1] = edges;
            let mut position = 0;
            for _ in 0..levels {
                let (mx, my) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
                position *= 4;
                if x < f64::from(mx) {
                    x1 = mx;
                } else {
                    x0 = mx;
                    position += 1;
                }
                if y < f64::from(my) {
                    y1 = my;
                } else {
                    y0 = my;
                    position += 2;
                }
            }
            found
                .entry((levels, position))
                .or_default()
                .push(record as u64);
        }
        for level in (1..=levels).rev() {
            for parent in 0..4u32.pow(level - 1) {
                let four: Vec<_> = (0..4).map(|q| (level, parent * 4 + q)).collect();
                let held: Option<Vec<_>> = four.iter().map(|k| found.get(k)).collect();
                let Some(held) = held else { continue };
                if held.iter().map(|r| r.len() as u64).sum::<u64>() < minimum {
                    let mut all: Vec<u64> = held.into_iter().flatten().copied().collect();
                    all.sort_unstable();
                    four.iter().for_each(|k| drop(found.remove(k)));
                    found.insert((level - 1, parent), all);
                }
            }
        }
        let cells = found
            .into_iter()
            .map(|((level, position), records)| {
                let mut intervals: Vec<(u64, u64)> = Vec::new();
                for &r in &records {
                    match intervals.last_mut() {
                        Some(last) if r - last.1 <= threshold => last.1 = r,
                        _ => intervals.push((r, r)),
                    }
                }
                (offset(level) + position, records.len() as u64, intervals)
            })
            .collect();
        Self {
            levels,
            edges,
            version: 0,
            cells,
        }
    }

    pub fn write(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
        out.extend(b"LASX\0\0\0\0LASS\0\0\0\0LASQ\0\0\0\0");
        for v in [self.levels, 0, 0] {
            word(&mut out, v);
        }
        for v in self.edges {
            out.extend(v.to_le_bytes());
        }
        out.extend(b"LASV");
        word(&mut out, self.version);
        word(&mut out, self.cells.len() as u32);
        let wide = self.version > 0;
        let number = |out: &mut Vec<u8>, v: u64| {
            if wide {
                out.extend(v.to_le_bytes());
            } else {
                out.extend(u32::try_from(v).unwrap().to_le_bytes());
            }
        };
        for (index, points, intervals) in &self.cells {
            word(&mut out, *index);
            word(&mut out, intervals.len() as u32);
            number(&mut out, *points);
            for &(first, last) in intervals {
                number(&mut out, first);
                number(&mut out, last);
            }
        }
        out
    }
}

/// A LAS 1.2 file of format 0, of scale 0.01, whose points are at these
/// stored coordinates, with the number of the record as Z, and whose header
/// declares the box `[xmin, ymin, xmax, ymax]`.
pub fn las(points: &[(i32, i32)], offsets: [f64; 2], bounds: [f64; 4]) -> Vec<u8> {
    let mut out = bytes("tests/data/synthetic/formats/las1.2_pdrf0.las")[..227].to_vec();
    out[96..100].copy_from_slice(&227u32.to_le_bytes());
    out[100..104].copy_from_slice(&0u32.to_le_bytes());
    out[107..111].copy_from_slice(&(points.len() as u32).to_le_bytes());
    let [xmin, ymin, xmax, ymax] = bounds;
    let fields = [
        (131, 0.01),
        (139, 0.01),
        (147, 1.0),
        (155, offsets[0]),
        (163, offsets[1]),
        (171, 0.0),
        (179, xmax),
        (187, xmin),
        (195, ymax),
        (203, ymin),
    ];
    for (at, v) in fields {
        out[at..at + 8].copy_from_slice(&f64::to_le_bytes(v));
    }
    for (record, &(x, y)) in points.iter().enumerate() {
        out.extend(x.to_le_bytes());
        out.extend(y.to_le_bytes());
        out.extend((record as i32).to_le_bytes());
        out.extend([0; 8]);
    }
    out
}
