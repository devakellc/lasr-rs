//! P3-0: the triangulations of OQ-8 side by side.
//!
//! ```text
//! triangulate gen KIND N OUT        points: uniform, cm, grid, strip, dup, circle
//! triangulate ground LAZ OUT [N]    the ground points of a LAZ file of format 6
//! triangulate las LAS OUT           the points of class 2 of an uncompressed file
//! triangulate METHOD IN [OUT]       METHOD: port, port-asis
//! triangulate compare IN A B        the triangles of two results
//! triangulate shuffled IN           the port on IN in other orders and cuts
//! ```
//!
//! Points are pairs of `f64`, triangles triples of `u32`. The points of files
//! are the integers that the records hold. spade was measured with this program
//! too, but is no dependency here: it brings `foldhash`, whose license, Zlib, is
//! not in the list of `deny.toml` (docs/benchmarks.md, P3-0).

use std::collections::HashSet;
use std::time::Instant;

use lasr_spikes::LazFile;
use lasr_spikes::delaunay::{NONE, P, triangulate};

/// SplitMix64.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn peak_mb() -> f64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap();
    let l = s.lines().find(|l| l.starts_with("VmHWM")).unwrap();
    l.split_whitespace().nth(1).unwrap().parse::<f64>().unwrap() / 1024.0
}

fn read(path: &str) -> Vec<P> {
    let b = std::fs::read(path).unwrap();
    b.as_chunks::<16>()
        .0
        .iter()
        .map(|b| {
            let f = |i: usize| f64::from_le_bytes(b[i..i + 8].try_into().unwrap());
            [f(0), f(8)]
        })
        .collect()
}

fn write(path: &str, p: &[P]) {
    let b: Vec<u8> = p.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
    std::fs::write(path, b).unwrap();
}

fn triangles(path: &str) -> Vec<[u32; 3]> {
    let b = std::fs::read(path).unwrap();
    let v: Vec<u32> = b
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| u32::from_le_bytes(*b))
        .collect();
    v.as_chunks::<3>().0.to_vec()
}

/// The triangles as a set of places, whatever the order and the numbers.
fn places(p: &[P], t: &[[u32; 3]]) -> HashSet<[[u64; 2]; 3]> {
    t.iter()
        .map(|t| {
            let mut v = t.map(|i| p[i as usize].map(f64::to_bits));
            v.sort_unstable();
            v
        })
        .collect()
}

fn generate(kind: &str, n: usize) -> Vec<P> {
    let mut r = Random(42);
    let side = (n as f64).sqrt();
    (0..n)
        .map(|i| match kind {
            // No two alike, no four on a circle: one triangulation.
            "uniform" => [r.unit() * side, r.unit() * side],
            // One point for each square metre, to the centimetre, as LAS has it.
            "cm" => [
                (r.unit() * side * 100.0).floor(),
                (r.unit() * side * 100.0).floor(),
            ],
            // Every cell has its four corners on a circle.
            "grid" => [(i % side as usize) as f64, (i / side as usize) as f64],
            // Lines of flight: rows whose points lie on one line each.
            "strip" => [(r.unit() * side * 1000.0).floor(), (i % 50) as f64],
            // Each place about four times.
            "dup" => [
                (r.unit() * side / 2.0).floor(),
                (r.unit() * side / 2.0).floor(),
            ],
            // All on one circle but for rounding.
            "circle" => {
                let a = r.unit() * std::f64::consts::TAU;
                [1e6 * a.cos(), 1e6 * a.sin()]
            }
            k => panic!("{k}"),
        })
        .collect()
}

fn run(method: &str, p: &[P]) -> (Vec<u32>, String) {
    match triangulate(p, method == "port") {
        Some(d) => {
            let note = format!(
                "lost {} duplicates {} ties {}",
                d.lost, d.duplicates, d.ties
            );
            (d.triangles, note)
        }
        None => (Vec::new(), "all on one line".into()),
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    match a[..] {
        ["gen", kind, n, out] => write(out, &generate(kind, n.parse().unwrap())),
        ["ground", laz, out, ref rest @ ..] => {
            let max = rest.first().map_or(usize::MAX, |n| n.parse().unwrap());
            let file = LazFile::open(laz).unwrap();
            let mut p: Vec<P> = Vec::new();
            for c in &file.chunks {
                let mut b = vec![0; c.count * file.record_len];
                file.decode_chunk(c, laz::DecompressionSelection::all(), &mut b);
                for r in b.chunks(file.record_len).filter(|r| r[16] == 2) {
                    let v = |i: usize| i32::from_le_bytes(r[i..i + 4].try_into().unwrap());
                    p.push([v(0).into(), v(4).into()]);
                }
                if p.len() >= max {
                    p.truncate(max);
                    break;
                }
            }
            println!("{} points", p.len());
            write(out, &p);
        }
        ["las", las, out] => {
            let b = std::fs::read(las).unwrap();
            let u = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as usize;
            let len = u16::from_le_bytes([b[105], b[106]]) as usize;
            assert!(b[104] < 6);
            let p: Vec<P> = b[u(96)..]
                .chunks_exact(len)
                .filter(|r| r[15] & 31 == 2)
                .map(|r| {
                    let v = |i: usize| i32::from_le_bytes(r[i..i + 4].try_into().unwrap());
                    [v(0).into(), v(4).into()]
                })
                .collect();
            println!("{} points", p.len());
            write(out, &p);
        }
        [method @ ("port" | "port-asis"), input, ref rest @ ..] => {
            let p = read(input);
            let (n, before, t0) = (p.len(), peak_mb(), Instant::now());
            let (t, note) = run(method, &p);
            let s = t0.elapsed().as_secs_f64();
            println!(
                "points {n} triangles {} seconds {s:.3} peak_mb {:.0} {note}",
                t.len() / 3,
                peak_mb() - before
            );
            if let Some(out) = rest.first() {
                let b: Vec<u8> = t.iter().flat_map(|v| v.to_le_bytes()).collect();
                std::fs::write(out, b).unwrap();
            }
        }
        ["compare", input, x, y] => {
            let p = read(input);
            let (x, y) = (places(&p, &triangles(x)), places(&p, &triangles(y)));
            println!(
                "{} and {} triangles, {} in the first alone, {} in the second alone",
                x.len(),
                y.len(),
                x.difference(&y).count(),
                y.difference(&x).count()
            );
        }
        ["shuffled", input] => {
            let p = read(input);
            for fixed in [true, false] {
                let of = |p: &[P]| {
                    let d = triangulate(p, fixed).unwrap();
                    assert_eq!(d.lost, 0);
                    assert!(
                        d.halfedges
                            .iter()
                            .zip(0..)
                            .all(|(&h, i)| h == NONE || d.halfedges[h as usize] == i)
                    );
                    places(p, d.triangles.as_chunks::<3>().0)
                };
                let whole = of(&p);
                let mut r = Random(1);
                let mut q = p.clone();
                for i in (1..q.len()).rev() {
                    q.swap(i, (r.next() % (i as u64 + 1)) as usize);
                }
                let shuffled = of(&q).symmetric_difference(&whole).count();
                // The western two thirds, looked at well inside.
                let mut x: Vec<f64> = p.iter().map(|p| p[0]).collect();
                x.sort_unstable_by(f64::total_cmp);
                let at = |f: f64| x[(f * (x.len() - 1) as f64) as usize];
                let (cut, inside) = (at(0.66), at(0.5));
                q.retain(|p| p[0] <= cut);
                let west = |t: HashSet<[[u64; 2]; 3]>| -> HashSet<_> {
                    t.into_iter()
                        .filter(|t| t.iter().all(|p| f64::from_bits(p[0]) <= inside))
                        .collect()
                };
                let (w, c) = (west(whole), west(of(&q)));
                println!(
                    "fixed_ties {fixed}: {shuffled} triangles differ in another order; {} of {} differ when the points east of the cut are missing",
                    w.symmetric_difference(&c).count(),
                    w.len()
                );
            }
        }
        _ => panic!("see the head of the source"),
    }
}
