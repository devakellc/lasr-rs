//! The outline of triangles (FX-34) as GDAL sees it: `tests/golden/outline` has
//! outlines as WKT, which this test makes, and what GDAL finds of each. To write
//! them again:
//!
//! ```text
//! cargo test -p lasrust-algo --test outline_golden -- --ignored
//! tools/reference/run.sh outline
//! ```

// Miri isolates the test from the file system.
#![cfg(not(miri))]

use std::fmt::Write;
use std::path::Path;

use lasrust_algo::delaunay::{Delaunay, Polygon};
use lasrust_algo::plane::orient;
use lasrust_core::Scaling;

const SCALE: f64 = 0.01;

/// An outline, and its area from the triangles.
struct Made {
    name: String,
    wkt: String,
    parts: usize,
    holes: usize,
    area: f64,
}

/// SplitMix64.
fn random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn made(name: String, [x, y]: [&[i32]; 2], keep: impl Fn(&Delaunay, u32) -> bool) -> Made {
    // Coordinates as large as those of a survey.
    let scaling = [273_000.0, 5_274_000.0, 0.0].map(|o| Scaling::new(SCALE, o).unwrap());
    let d = Delaunay::new([x, y, &vec![0; x.len()]], scaling, None, &|| false);
    let d = d.unwrap().unwrap();
    let polygons = d.outline(|t| keep(&d, t));
    let ring = |points: &[u32]| {
        let at = |&p: &u32| {
            let site = d.plane().site(x[p as usize], y[p as usize]);
            let [x, y] = d.plane().coordinates(site);
            format!("{x} {y}")
        };
        let points: Vec<String> = points.iter().map(at).collect();
        format!("({})", points.join(","))
    };
    let part = |polygon: &Polygon| {
        let rings = std::iter::once(&polygon.outer).chain(&polygon.holes);
        let rings: Vec<String> = rings.map(|r| ring(r)).collect();
        format!("({})", rings.join(","))
    };
    let parts: Vec<String> = polygons.iter().map(part).collect();
    let kept = (0..d.len() as u32).filter(|&t| keep(&d, t));
    let twice: i128 = kept
        .map(|t| d.sites(t))
        .map(|[a, b, c]| orient(a, c, b))
        .sum();
    Made {
        name,
        wkt: format!("MULTIPOLYGON({})", parts.join(",")),
        parts: polygons.len(),
        holes: polygons.iter().map(|p| p.holes.len()).sum(),
        area: twice as f64 / 2.0 * SCALE * SCALE,
    }
}

fn all() -> Vec<Made> {
    let mut state = 34;
    let mut all = Vec::new();
    // Cells of a lattice, whose rings touch each other often.
    let lattice = |side: i32, step: i32| -> [Vec<i32>; 2] {
        let of = |f: fn(i32, i32) -> i32| (0..side * side).map(|i| step * f(i, side)).collect();
        [of(|i, side| i % side), of(|i, side| i / side)]
    };
    for share in [2, 4, 5, 6, 8] {
        let [x, y] = lattice(14, 100);
        let chosen: Vec<bool> = (0..2000).map(|_| random(&mut state) % 10 < share).collect();
        let keep = |_: &Delaunay, t: u32| chosen[t as usize];
        all.push(made(format!("lattice_{share}"), [&x, &y], keep));
        // By cell and not by triangle.
        let keep = |d: &Delaunay, t: u32| {
            let least = |k: usize| d.sites(t).iter().map(|s| s[k] / 100).min().unwrap();
            chosen[(least(0) * 40 + least(1)) as usize]
        };
        all.push(made(format!("cells_{share}"), [&x, &y], keep));
    }
    for share in [2, 5, 8] {
        let mut of = |n: usize| (0..n).map(|_| (random(&mut state) % 9000) as i32).collect();
        let [x, y]: [Vec<i32>; 2] = [of(300), of(300)];
        let chosen: Vec<bool> = (0..2000).map(|_| random(&mut state) % 10 < share).collect();
        let keep = |_: &Delaunay, t: u32| chosen[t as usize];
        all.push(made(format!("random_{share}"), [&x, &y], keep));
        let edge = 2.0 * share as f64;
        let keep = |d: &Delaunay, t: u32| d.keeps(t, edge);
        all.push(made(format!("edge_{edge}"), [&x, &y], keep));
    }
    // The two of V392: groups that lie apart, and a ring with an island in it.
    let [x, y] = lattice(5, 100);
    let far: Vec<i32> = x.iter().map(|x| x + 3400).collect();
    let keep = |d: &Delaunay, t: u32| d.keeps(t, 3.0);
    let (x, y) = ([x, far].concat(), y.repeat(2));
    all.push(made("two_groups".into(), [&x, &y], keep));
    let [x, y] = lattice(17, 100);
    let is_kept = |i: &usize| {
        let far = [x[*i], y[*i]].map(|v| (v - 800).abs()).into_iter().max();
        far.unwrap() <= 100 || far.unwrap() >= 600
    };
    let kept: Vec<usize> = (0..x.len()).filter(is_kept).collect();
    let [x, y] = [&x, &y].map(|v| kept.iter().map(|&i| v[i]).collect::<Vec<_>>());
    all.push(made("island".into(), [&x, &y], keep));
    all
}

fn path(name: &str) -> std::path::PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/outline");
    root.join(name)
}

fn text() -> String {
    let mut text = String::new();
    for made in all() {
        writeln!(text, "{} {}", made.name, made.wkt).unwrap();
    }
    text
}

/// Writes them again: run by hand, see the module.
#[test]
#[ignore = "writes tests/golden/outline"]
fn write_the_outlines() {
    std::fs::create_dir_all(path("")).unwrap();
    std::fs::write(path("outlines.txt"), text()).unwrap();
}

#[test]
fn gdal_finds_them_valid_and_as_large() {
    let read = |name: &str| {
        let text = std::fs::read_to_string(path(name)).unwrap();
        text.replace("\r\n", "\n")
    };
    assert!(read("outlines.txt") == text(), "other outlines");
    let all = all();
    let gdal = read("gdal.txt");
    assert_eq!(gdal.lines().count(), all.len());
    for (line, made) in gdal.lines().zip(&all) {
        let fields: Vec<&str> = line.split(' ').collect();
        let [name, valid, parts, holes, area] = fields[..] else {
            panic!("{line}");
        };
        let found = (name, valid, parts.parse(), holes.parse());
        let expected = (&*made.name, "valid", Ok(made.parts), Ok(made.holes));
        assert_eq!(found, expected);
        let area: f64 = area.parse().unwrap();
        assert!((area - made.area).abs() < 1e-6 * made.area, "{line}");
    }
    let of = |name: &str| all.iter().find(|m| m.name == name).unwrap();
    let (groups, island) = (of("two_groups"), of("island"));
    assert_eq!((groups.parts, groups.holes, groups.area), (2, 0, 32.0));
    assert_eq!((island.parts, island.holes), (2, 1));
}
