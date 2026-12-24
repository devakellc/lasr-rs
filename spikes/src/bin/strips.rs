//! P3-0: what a cache of the edge strips of plain files could save (OQ-9).
//!
//! ```text
//! strips FILE...
//! ```
//!
//! For each LAZ file and for buffers of several widths: the points of the LAZ
//! chunks whose box meets the strip that a neighbour reads, summed over the
//! eight neighbours, as a share of the points of the file. That is what is
//! decoded again when the boxes of the chunks are known (IO-49). Beside it, the
//! points that lie in the strips, which a cache would keep.

use lasr_spikes::LazFile;
use laz::DecompressionSelection;
use rayon::prelude::*;

type Box2 = [i64; 4];

fn main() {
    let widths = [2.0, 5.0, 10.0, 20.0, 30.0];
    println!("file, points, chunks, then for each buffer: decoded again %, in the strips %");
    for path in std::env::args().skip(1) {
        let file = LazFile::open(&path).unwrap();
        let selection = DecompressionSelection::base();
        let chunks: Vec<(Box2, Vec<[i64; 2]>)> = file
            .chunks
            .par_iter()
            .map(|c| {
                let mut b = vec![0; c.count * file.record_len];
                file.decode_chunk(c, selection, &mut b);
                let p: Vec<[i64; 2]> = b
                    .chunks(file.record_len)
                    .map(|r| {
                        let v = |i: usize| i32::from_le_bytes(r[i..i + 4].try_into().unwrap());
                        [v(0).into(), v(4).into()]
                    })
                    .collect();
                (bounds(&p), p)
            })
            .collect();
        let whole = chunks.iter().fold(EMPTY, |a, c| join(a, c.0));
        print!(
            "{}, {}, {}",
            path.rsplit('/').next().unwrap(),
            file.points,
            chunks.len()
        );
        for w in widths {
            let w = [(w / file.scale[0]) as i64, (w / file.scale[1]) as i64];
            let (mut again, mut inside) = (0, 0);
            for side in 0..9 {
                let (i, j) = (side % 3, side / 3);
                if (i, j) == (1, 1) {
                    continue;
                }
                let cut = |k: i64, lo: i64, hi: i64, w: i64| match k {
                    0 => (lo, lo + w),
                    1 => (lo, hi),
                    _ => (hi - w, hi),
                };
                let (x0, x1) = cut(i, whole[0], whole[2], w[0]);
                let (y0, y1) = cut(j, whole[1], whole[3], w[1]);
                for (b, p) in &chunks {
                    if b[0] <= x1 && b[2] >= x0 && b[1] <= y1 && b[3] >= y0 {
                        again += p.len();
                        inside += p
                            .iter()
                            .filter(|p| p[0] >= x0 && p[0] <= x1 && p[1] >= y0 && p[1] <= y1)
                            .count();
                    }
                }
            }
            let share = |n: usize| 100.0 * n as f64 / file.points as f64;
            print!(", {:.0} / {:.1}", share(again), share(inside));
        }
        println!();
    }
}

const EMPTY: Box2 = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];

fn join(a: Box2, b: Box2) -> Box2 {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

fn bounds(p: &[[i64; 2]]) -> Box2 {
    p.iter()
        .fold(EMPTY, |a, p| join(a, [p[0], p[1], p[0], p[1]]))
}
