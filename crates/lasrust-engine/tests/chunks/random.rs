//! Runs made at random: files of every kind with boxes that are too small, of
//! many scales, cut in every way. No unit that holds a point of a chunk is left
//! out, whatever boxes are known, and the windows list what the chunks do.

use std::path::PathBuf;

use lasrust_engine::reads::{ReadUnit, WindowLimits};
use serde_json::json;

use super::bytes;
use super::made::{Cube, KINDS, Kind, directory, write_in_chunks};
use super::planned::{Run, Units, counts, pipeline, whole};

/// Numbers at random, the same for a seed.
pub struct Rng(pub u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 11) % n
    }

    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// A LAS file of points at places, in a scale and offset, declaring a box.
pub fn las_of(
    points: &[(f64, f64)],
    scale: [f64; 2],
    offset: [f64; 2],
    declared: [f64; 4],
) -> Vec<u8> {
    let data = bytes("tests/data/synthetic/edges/scales/fine.las");
    let start = u32::from_le_bytes(data[96..100].try_into().unwrap()) as usize;
    let length = usize::from(u16::from_le_bytes([data[105], data[106]]));
    let mut out = data[..start].to_vec();
    for axis in 0..2 {
        out[131 + 8 * axis..][..8].copy_from_slice(&scale[axis].to_le_bytes());
        out[155 + 8 * axis..][..8].copy_from_slice(&offset[axis].to_le_bytes());
    }
    for &(x, y) in points {
        let mut record = data[start..start + length].to_vec();
        let stored = |v: f64, axis: usize| ((v - offset[axis]) / scale[axis]).round() as i32;
        record[..4].copy_from_slice(&stored(x, 0).to_le_bytes());
        record[4..8].copy_from_slice(&stored(y, 1).to_le_bytes());
        out.extend(record);
    }
    let count = points.len() as u32;
    out[107..111].copy_from_slice(&count.to_le_bytes());
    out[111..115].copy_from_slice(&count.to_le_bytes());
    let [xmin, ymin, xmax, ymax] = declared;
    for (at, value) in [(179, xmax), (187, xmin), (195, ymax), (203, ymin)] {
        out[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
    out
}

#[test]
fn units_at_random_hold_what_the_chunks_keep() {
    check(1..2);
}

/// More of them, some minutes with optimizations.
#[test]
#[ignore = "takes minutes"]
fn many_units_at_random_hold_what_the_chunks_keep() {
    check(2..400);
}

fn check(seeds: std::ops::Range<u64>) {
    let cube: Cube = ([1010.0, 2010.0, 0.0], 32.0);
    let count = json!([{"algoname": "summarise", "metrics": ["count"]}]);
    let raster = json!([{"algoname": "rasterize", "res": 1, "window": 1, "method": ["z_p50"], "output": "/nowhere/out.tif"}]);
    let (mut kept, mut left, mut runs, mut pieces) = (0, 0, 0, 0);
    for seed in seeds {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        for kind in KINDS {
            let dir = directory();
            let n = if kind == Kind::Ept { 1 } else { 1 + r.below(3) };
            let mut files: Vec<PathBuf> = Vec::new();
            for f in 0..n {
                let scale = [0.01, 0.25, 0.001, 0.5, 0.1][r.below(5) as usize];
                let sy = [0.01, 0.25, 0.1][r.below(3) as usize];
                let offset = [[0.0, 0.0], [1000.0, 2000.0], [1010.3, 1999.9]][r.below(3) as usize];
                let (cx, cy) = (990.0 + r.unit() * 30.0, 1990.0 + r.unit() * 30.0);
                let count = 1 + r.below(400) as usize;
                let snap = r.below(2) == 0;
                let sorted = r.below(2) == 0;
                let mut points: Vec<(f64, f64)> = (0..count)
                    .map(|_| {
                        let (x, y) = (cx + r.unit() * 15.0, cy + r.unit() * 15.0);
                        let (x, y) = (x.clamp(980.0, 1040.0), y.clamp(1980.0, 2040.0));
                        if snap && r.below(3) == 0 {
                            (x.round(), y.round())
                        } else {
                            (x, y)
                        }
                    })
                    .collect();
                if sorted {
                    points.sort_by(|a, b| a.0.total_cmp(&b.0));
                }
                let at = |v: f64, axis: usize| {
                    let s = [scale, sy][axis];
                    ((v - offset[axis]) / s).round() * s + offset[axis]
                };
                let mut e = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
                for &(x, y) in &points {
                    let (x, y) = (at(x, 0), at(y, 1));
                    e = [e[0].min(x), e[1].min(y), e[2].max(x), e[3].max(y)];
                }
                match r.below(4) {
                    // Too small.
                    0 => {
                        let (w, h) = (e[2] - e[0], e[3] - e[1]);
                        e = [
                            e[0] + w * 0.3 * r.unit(),
                            e[1] + h * 0.3 * r.unit(),
                            e[2] - w * 0.3 * r.unit(),
                            e[3] - h * 0.3 * r.unit(),
                        ];
                    }
                    1 => e = e.map(f64::round),
                    _ => {}
                }
                if e[0] > e[2] {
                    e.swap(0, 2)
                }
                if e[1] > e[3] {
                    e.swap(1, 3)
                }
                let data = las_of(&points, [scale, sy], offset, e);
                let chunk = Some(30);
                files.push(write_in_chunks(
                    &dir,
                    &format!("f{f}"),
                    &data,
                    kind,
                    cube,
                    chunk,
                ));
            }
            for cut in 0..6 {
                let buffer = [0.0, 1.0, 2.5, r.unit() * 6.0][r.below(4) as usize];
                let num = |r: &mut Rng, at: f64| {
                    let v = at + r.unit() * 40.0;
                    if r.below(2) == 0 { v.round() } else { v }
                };
                let (catalog, reader, stages, split) = match cut {
                    0 => (json!({"buffer": buffer}), json!({}), count.clone(), false),
                    1 => (
                        {
                            let c = [5.0, 10.0, 3.7][r.below(3) as usize];
                            json!({"chunk": c, "buffer": buffer})
                        },
                        json!({}),
                        count.clone(),
                        false,
                    ),
                    2 | 5 => {
                        let mut v: [Vec<f64>; 4] = Default::default();
                        for _ in 0..1 + r.below(4) {
                            let (x, y) = (num(&mut r, 985.0), num(&mut r, 1985.0));
                            let (w, h) = (r.below(12) as f64 + 0.5, 1.0 + r.unit() * 12.0);
                            for (a, b) in v.iter_mut().zip([x, y, x + w, y + h]) {
                                a.push(b)
                            }
                        }
                        let q = json!({"xmin": v[0], "ymin": v[1], "xmax": v[2], "ymax": v[3]});
                        (
                            json!({"buffer": buffer}),
                            q,
                            if cut == 2 {
                                count.clone()
                            } else {
                                raster.clone()
                            },
                            cut == 5,
                        )
                    }
                    3 => {
                        let mut v: [Vec<f64>; 3] = Default::default();
                        for _ in 0..1 + r.below(4) {
                            v[0].push(num(&mut r, 985.0));
                            v[1].push(num(&mut r, 1985.0));
                            v[2].push([5.0, 1.0, 13.0, 60.0][r.below(4) as usize]);
                        }
                        (
                            json!({"buffer": buffer}),
                            json!({"xcenter": v[0], "ycenter": v[1], "radius": v[2]}),
                            count.clone(),
                            false,
                        )
                    }
                    _ => (json!({"buffer": buffer}), json!({}), raster.clone(), true),
                };
                let what = format!("seed {seed} {kind:?} {catalog} {reader} {split}");
                let mut run = Run::of(pipeline(&files, catalog, reader, stages));
                if split {
                    run = run.split_at(1 + r.below(100));
                }
                let plan = run.try_plan().unwrap_or_else(|e| panic!("{what}: {e}"));
                runs += 1;
                pieces += plan.chunks().iter().filter(|c| c.piece().is_some()).count();
                let whole = whole(&run, &plan);
                kept += whole.iter().flatten().map(|c| c[0] + c[1]).sum::<usize>();
                assert_eq!(counts(&mut Units::new(&run, &plan, false)), whole, "{what}");
                for _ in 0..2 {
                    assert_eq!(
                        counts(&mut Units::new(&run, &plan, true)),
                        whole,
                        "learned {what}"
                    );
                }
                for (chunk, w) in plan.chunks().iter().zip(&whole) {
                    let u = plan.units(&chunk).unwrap();
                    left += u.sources.iter().filter(|s| s.units.is_empty()).count();
                    let real: usize = w.iter().map(|c| c[0] + c[1]).sum();
                    assert!(u.estimate.reads.kept.is_finite());
                    assert!(u.estimate.reads.decoded as usize >= real, "{what}");
                }
                // The windows, of any limits.
                let limits = WindowLimits {
                    chunks: 1 + r.below(9) as usize,
                    units: 1 + r.below(40) as usize,
                    sources: 1 + r.below(3) as usize,
                };
                let mut from = 0;
                while let Some(w) = plan.window(from, limits) {
                    assert_eq!(w.places.start, from);
                    assert_eq!(w.places.len(), w.chunks.len());
                    let mut seen = vec![(0u32, usize::MAX); w.units.len()];
                    for (place, c) in w.places.clone().zip(&w.chunks) {
                        let (units, _) = c.as_ref().unwrap();
                        let chunk = plan.chunks().get(place).unwrap();
                        let direct = plan.units(&chunk).unwrap();
                        let ids: Vec<_> = chunk
                            .sources()
                            .iter()
                            .zip(&direct.sources)
                            .flat_map(|(s, u)| u.units.iter().map(move |u| (s.index, u.unit.id())))
                            .collect();
                        assert_eq!(
                            ids,
                            units
                                .iter()
                                .map(|&u| (w.units[u].source, w.units[u].unit.id()))
                                .collect::<Vec<_>>()
                        );
                        for &u in units {
                            seen[u].0 += 1;
                            seen[u].1 = place;
                        }
                    }
                    for (u, s) in w.units.iter().zip(&seen) {
                        assert_eq!((u.chunks, u.last), *s);
                        assert!(!matches!(u.unit, ReadUnit::Candidates { .. }));
                    }
                    from = w.places.end;
                }
                assert_eq!(from, plan.chunks().len());
            }
        }
    }
    assert!(
        kept > 1000 && left > 0 && pieces > 0,
        "{runs}: {kept} {left} {pieces}"
    );
}
