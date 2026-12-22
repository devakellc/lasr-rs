//! Indexes that are damaged, that lie, or that are those of other files:
//! refused or not used, never a crash, a hang or a silent loss of points.

use std::sync::Arc;

use lasr_core::grid::BoundingBox;
use lasr_io::las::{LasFile, LaxIndex, Region, Selection};
use lasr_io::{Error, Location, MemorySource};

use super::index::{Index, las};
use super::selection::{TABLES, table};
use super::{Random, bytes};

const TOPOGRAPHY: &str = "tests/data/lasr/Topography.lax";

fn refused(data: &[u8]) -> String {
    LaxIndex::parse(data).unwrap_err().to_string()
}

fn rectangle(xmin: f64, ymin: f64, xmax: f64, ymax: f64) -> Region {
    Region::Rectangle(BoundingBox::new(xmin, ymin, xmax, ymax).unwrap())
}

#[test]
fn truncated_at_every_offset() {
    for (_, index) in &TABLES[..9] {
        let data = bytes(index);
        assert!(LaxIndex::parse(&data).is_ok());
        for end in 0..data.len() {
            let message = refused(&data[..end]);
            assert!(
                message.starts_with(&format!("it ends at byte {end} within ")),
                "{index}: {message}"
            );
        }
        // LASlib ignores what follows the last cell.
        let mut longer = data.clone();
        longer.extend([7; 13]);
        assert!(LaxIndex::parse(&longer).is_ok());
    }
}

/// Each field that lies, and what is said of it.
#[test]
fn fields_that_lie() {
    let good = bytes(TOPOGRAPHY);
    let set = |at: usize, value: &[u8]| {
        let mut d = good.clone();
        d[at..at + value.len()].copy_from_slice(value);
        refused(&d)
    };
    let one = 1u32.to_le_bytes();
    let cases = [
        (
            0,
            b"LASF".to_vec(),
            "it holds 'LASF' where the signature LASX",
        ),
        (4, one.to_vec(), "version 1 of the index is not known"),
        (8, b"LASX".to_vec(), "the signature LASS is expected"),
        (12, one.to_vec(), "its spatial structure is not a quadtree"),
        (16, b"LASV".to_vec(), "its quadtree has 1448296780 levels"),
        (20, one.to_vec(), "version 1 of the quadtree is not known"),
        (24, 16u32.to_le_bytes().to_vec(), "16 levels, more than 15"),
        (28, one.to_vec(), "its quadtree is a part of another"),
        (
            36,
            f32::NAN.to_le_bytes().to_vec(),
            "the edges of its quadtree are NaN to 273660",
        ),
        (
            40,
            f32::INFINITY.to_le_bytes().to_vec(),
            "the edges of its quadtree are 273340 to inf",
        ),
        (
            44,
            9e9f32.to_le_bytes().to_vec(),
            "and 9000000000 to 5274660",
        ),
        (52, b"LASQ".to_vec(), "the signature LASV is expected"),
        (
            56,
            2u32.to_le_bytes().to_vec(),
            "version 2 of the intervals is not known",
        ),
        (60, vec![0xFF; 4], "it ends at byte 5056 within a cell"),
        (
            64,
            1365u32.to_le_bytes().to_vec(),
            "it lists the cell 1365, beyond the last one of its quadtree, 1364",
        ),
        (64, vec![0xFF; 4], "it lists the cell 4294967295, beyond"),
        // The intervals of the first cell run into the cells after it.
        (68, vec![0xFF; 4], "before its start"),
        (76, vec![0xFF; 4], "before its start 4294967295"),
    ];
    for (at, value, expected) in cases {
        let message = set(at, &value);
        assert!(message.contains(expected), "byte {at}: {message}");
    }
    let mut index = Index::read(&good);
    index.cells.push(index.cells[3].clone());
    assert!(refused(&index.write()).ends_with("twice"));
    // The parent of a cell, and the root, which is above all: LASlib never
    // writes one with the cells it replaces, and reads only one of the two.
    // A damage to the number of a cell often gives such a pair.
    index.cells.pop();
    let (parent, child) = ((28 - 21) / 4 + 5, 28);
    assert_eq!(index.cells[0].0, child);
    for above in [parent, 0] {
        for first in [true, false] {
            let mut nested = index.clone();
            let at = if first { 0 } else { nested.cells.len() };
            nested.cells.insert(at, (above, 0, Vec::new()));
            let message = refused(&nested.write());
            assert!(
                message.ends_with(&format!(" and the cell {above} above it")),
                "{message}"
            );
        }
    }
    index.cells.push(index.cells[3].clone());
    // The last number of 64 bits has no record after it.
    index.cells.pop();
    index.version = 1;
    index.cells[0].2[0].1 = u64::MAX;
    assert!(refused(&index.write()).ends_with("has no end"));
}

/// The two forms that LASlib reads besides the one it writes for small
/// files: intervals of 64 bits, and a quadtree without signature.
#[test]
fn the_other_forms_of_the_file() {
    let good = bytes(TOPOGRAPHY);
    let mut index = Index::read(&good);
    assert_eq!(index.write(), good);
    index.version = 1;
    let mut old = good.clone();
    old.drain(16..24);
    let expected = LaxIndex::parse(&good).unwrap();
    for data in [index.write(), old] {
        let read = LaxIndex::parse(&data).unwrap();
        for asked in table("Topography").asked {
            assert_eq!(
                read.candidates(&asked.region).intervals(),
                expected.candidates(&asked.region).intervals()
            );
        }
    }
}

/// The intervals of indexes that LASlib does not write for small files or
/// reads otherwise (`defects.txt`): beyond record 2^32, where it loses some,
/// out of order, overlapping, and at the distance over which they are joined.
#[test]
fn intervals_are_ordered_and_joined() {
    let far = 1u64 << 32;
    let mut index = Index {
        levels: 1,
        edges: [339_000.0, 339_020.0, 5_247_990.0, 5_248_010.0],
        version: 1,
        cells: vec![
            (3, 101, vec![(100, 200)]),
            (4, 10, vec![(far + 5, far + 14)]),
        ],
    };
    let whole = rectangle(339_002.0, 5_248_000.0, 339_016.0, 5_248_002.0);
    let given = |index: &Index| {
        let index = LaxIndex::parse(&index.write()).unwrap();
        let candidates = index.candidates(&whole);
        let ends = candidates.intervals().iter().map(|r| (r.start, r.end));
        ends.collect::<Vec<_>>()
    };
    assert_eq!(given(&index), [(100, 201), (far + 5, far + 15)]);
    // A cell without interval holds nothing; LASlib gives record 0.
    index.version = 0;
    index.cells = vec![(4, 0, Vec::new())];
    assert_eq!(given(&index), []);
    // Intervals that overlap, of one cell and of two, are read once.
    index.cells = vec![(4, 1, vec![(50, 60), (10, 20), (15, 30)])];
    assert_eq!(given(&index), [(10, 31), (50, 61)]);
    index.cells.push((3, 1, vec![(0, 70)]));
    assert_eq!(given(&index), [(0, 71)]);
    // Those of two cells are joined over 999 records between them, not
    // over 1,000: a distance of 1,000 from the last to the first.
    index.cells = vec![(4, 1, vec![(0, 9)]), (3, 1, vec![(1009, 1010)])];
    assert_eq!(given(&index), [(0, 1011)]);
    index.cells[1].2 = vec![(1010, 1010)];
    assert_eq!(given(&index), [(0, 10), (1010, 1011)]);
}

/// An index that does not fit its file, and what is said of it.
#[test]
fn indexes_of_other_files() {
    let facts = table("Topography");
    let check = |index: &Index| {
        LaxIndex::parse(&index.write())
            .unwrap()
            .check(facts.points, facts.bounds)
            .map_err(|e| e.to_string())
    };
    let good = Index::read(&bytes(TOPOGRAPHY));
    assert_eq!(check(&good), Ok(()));
    let mut changed = good.clone();
    let last = changed
        .cells
        .iter_mut()
        .find_map(|c| c.2.iter_mut().find(|i| i.1 == 73_402));
    last.unwrap().1 += 1;
    assert_eq!(
        check(&changed).unwrap_err(),
        "its intervals end at record 73404, the file holds 73403"
    );
    // Every record is in some interval, but a cell counts one point fewer.
    let mut changed = good.clone();
    changed.cells[7].1 -= 1;
    assert_eq!(
        check(&changed).unwrap_err(),
        "its cells count 73402 points, the file holds 73403"
    );
    // Without every other cell, with which lasR reads 1,519 points for
    // 1,522 (`defects.txt`).
    let mut changed = good.clone();
    let mut keep = false;
    changed.cells.retain(|_| {
        keep = !keep;
        keep
    });
    assert!(check(&changed).is_err());
    // A record that no interval holds.
    let mut changed = good.clone();
    for c in &mut changed.cells {
        for i in &mut c.2 {
            i.0 = i.0.max(1);
        }
    }
    assert_eq!(
        check(&changed).unwrap_err(),
        "no interval holds the record 0 of the 73403 of the file"
    );
    let mut changed = good.clone();
    changed.cells.clear();
    assert!(check(&changed).unwrap_err().starts_with("no interval"));
    // The tree of a tile beside this one, along each axis and each way.
    for (axis, by) in [(0, 40.0), (0, -40.0), (2, 40.0), (2, -40.0)] {
        let mut changed = good.clone();
        changed.edges[axis] += by;
        changed.edges[axis + 1] += by;
        let message = check(&changed).unwrap_err();
        let name = ["X", "", "Y"][axis];
        assert!(
            message.starts_with("its quadtree covers ")
                && message.contains(&format!(" in {name},")),
            "{message}"
        );
    }
    // A square whose edges were rounded each its own way is still one.
    let mut changed = good.clone();
    changed.edges[1] = changed.edges[1].next_up();
    assert_eq!(check(&changed), Ok(()));
    // One edge moved out: a damage that would put every cell elsewhere.
    let mut changed = good.clone();
    changed.edges[2] -= 40.0;
    assert_eq!(
        check(&changed).unwrap_err(),
        "its quadtree is 320 by 360, and that of LASlib is a square"
    );
    // Each index of lasR's fixtures and of the tiles against the others.
    for (name, index) in TABLES {
        let index = LaxIndex::parse(&bytes(index)).unwrap();
        for (other, _) in TABLES {
            let facts = table(other);
            let fits = index.check(facts.points, facts.bounds).is_ok();
            assert_eq!(fits, name == other, "{name} for {other}");
        }
    }
}

fn open(data: Vec<u8>) -> LasFile {
    let location = Location::Local("made.las".into());
    LasFile::open(Arc::new(MemorySource::new(location, data))).unwrap()
}

/// Two files of the same points in another order have the same header: only
/// the points tell that the index of one is not that of the other. A read
/// that finds one out of place gives an error, not the points it found.
#[test]
fn an_index_of_the_same_points_in_another_order() {
    // 100 by 100 points, 10 cm apart, row by row.
    let rows: Vec<(i32, i32)> = (0..10_000)
        .map(|i| (10 * (i % 100), 10 * (i / 100)))
        .collect();
    let places = |stored: &[(i32, i32)]| -> Vec<(f64, f64)> {
        stored
            .iter()
            .map(|&(x, y)| (0.01 * f64::from(x), 0.01 * f64::from(y)))
            .collect()
    };
    let bounds = [0.0, 0.0, 9.9, 9.9];
    let edges = [0.0, 16.0, 0.0, 16.0];
    let index = Index::of(&places(&rows), 3, edges, 100, 0);
    let index = LaxIndex::parse(&index.write()).unwrap();
    let mut columns = rows.clone();
    columns.sort_unstable();
    let region = rectangle(5.0, 1.0, 5.5, 1.5);
    let read = |stored: &[(i32, i32)]| {
        let file = open(las(stored, [0.0, 0.0], bounds));
        index.check(file.point_count(), bounds).unwrap();
        let candidates = index.candidates(&region);
        let selected = file.select(&Selection::of(["Intensity"]));
        candidates
            .intervals()
            .iter()
            .map(|r| file.read_candidates(r.clone(), &candidates, &selected))
            .collect::<Result<Vec<_>, Error>>()
    };
    assert!(read(&rows).is_ok());
    let error = read(&columns).unwrap_err();
    let message = error.to_string();
    assert!(
        message.starts_with("the spatial index of made.las does not fit its points: record "),
        "{message}"
    );
    // The same points two metres to the east.
    let moved = |dx: i32, dy: i32| -> Vec<(i32, i32)> {
        rows.iter().map(|&(x, y)| (x + dx, y + dy)).collect()
    };
    assert!(matches!(
        read(&moved(200, 0)),
        Err(Error::IndexMismatch { .. })
    ));
    // Along each axis and each way. The cell of this region is a square of
    // 2 m from (4, 4), and its records go from the point (4, 4) to the
    // point (5.9, 5.9). One stored unit beyond an edge, by the rounding of
    // whoever made the index, is not out of place; two are.
    let region = rectangle(5.0, 5.0, 5.5, 5.5);
    let read = |stored: &[(i32, i32)]| {
        let file = open(las(stored, [0.0, 0.0], bounds));
        let candidates = index.candidates(&region);
        let [r] = candidates.intervals() else {
            panic!("{candidates:?}")
        };
        assert_eq!(*r, 4040..5960);
        let selected = file.select(&Selection::of(["Intensity"]));
        file.read_candidates(r.clone(), &candidates, &selected)
    };
    for (near, far) in [(-1, -2), (10, 12)] {
        assert!(read(&moved(near, near)).is_ok(), "{near}");
        for (dx, dy) in [(far, 0), (0, far)] {
            assert!(read(&moved(dx, dy)).is_err(), "{dx} {dy}");
        }
    }
    // A part of an interval is checked where its records are.
    let region = rectangle(5.0, 1.0, 5.5, 1.5);
    let file = open(las(&columns, [0.0, 0.0], bounds));
    let candidates = index.candidates(&region);
    let r = candidates.intervals()[0].clone();
    let selected = file.select(&Selection::all());
    let last = r.end - 1;
    for part in [r.start..r.start + 1, last..r.end] {
        assert!(file.read_candidates(part, &candidates, &selected).is_err());
    }
}

/// Deterministic mutations of the fields of an index, which stand in for the
/// fuzz target of the second half of P1-10: whatever parses gives sorted,
/// disjoint intervals, no more than its bytes hold, for any region.
#[test]
fn deterministic_mutations() {
    let mut random = Random(0xD1B5_4A32_D192_ED03);
    let regions = [
        rectangle(273_400.0, 5_274_400.0, 273_450.0, 5_274_450.0),
        rectangle(-1e300, -1e300, 1e300, 1e300),
        Region::Circle {
            x: 273_500.0,
            y: 5_274_500.0,
            radius: 20.0,
        },
        Region::Circle {
            x: f64::NAN,
            y: f64::INFINITY,
            radius: f64::INFINITY,
        },
    ];
    let facts = table("Topography");
    let (mut parsed, mut fit) = (0, 0);
    for file in [TOPOGRAPHY, "tests/data/lasr/Example.lax"] {
        let data = bytes(file);
        for _ in 0..10_000 {
            let mut d = data.clone();
            for _ in 0..1 + random.next() % 4 {
                let r = random.next();
                // Half of them in the 64 bytes before the cells.
                let end = if r.is_multiple_of(2) { 64 } else { d.len() };
                let at = (r >> 8) as usize % end;
                d[at] = match (r >> 40) % 4 {
                    0 => 0,
                    1 => 0xFF,
                    2 => d[at] ^ (1 << ((r >> 48) % 8)),
                    _ => (r >> 52) as u8,
                };
            }
            let Ok(index) = LaxIndex::parse(&d) else {
                continue;
            };
            parsed += 1;
            fit += usize::from(index.check(facts.points, facts.bounds).is_ok());
            for region in &regions {
                let candidates = index.candidates(region);
                let intervals = candidates.intervals();
                assert!(intervals.iter().all(|r| r.start < r.end));
                assert!(intervals.windows(2).all(|p| p[0].end <= p[1].start));
                assert!(intervals.len() * 8 <= d.len());
            }
        }
    }
    assert!(parsed > 2_000 && fit > 100, "{parsed} {fit}");
    assert!(parsed < 18_000, "{parsed}");
}
