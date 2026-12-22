//! Reading the records an index selects, against decoding the whole file
//! and filtering by position (IO-48, IO-49).

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lasr_core::cloud::PointCloud;
use lasr_core::grid::BoundingBox;
use lasr_io::las::{LasFile, LaxIndex, Region, Selection};
use lasr_io::{ByteSource, Error, LocalFile, Location, MemorySource, WarningKind};

use super::index::{Index, las};
use super::selection::table;
use super::{Random, bytes, golden};

/// A source in memory that keeps the ranges read from it.
#[derive(Debug)]
struct Counting {
    inner: MemorySource,
    reads: Mutex<Vec<Range<u64>>>,
}

impl ByteSource for Counting {
    fn location(&self) -> &Location {
        self.inner.location()
    }
    fn length(&self) -> Option<u64> {
        self.inner.length()
    }
    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        self.reads.lock().unwrap().push(range.clone());
        self.inner.read(range)
    }
    fn read_all(&self, most: u64) -> Result<Vec<u8>, Error> {
        self.inner.read_all(most)
    }
}

fn counting(data: Vec<u8>) -> (LasFile, Arc<Counting>) {
    let source = Arc::new(Counting {
        inner: MemorySource::new(Location::Local("made.las".into()), data),
        reads: Mutex::default(),
    });
    let file = LasFile::open(Arc::clone(&source) as Arc<dyn ByteSource>).unwrap();
    source.reads.lock().unwrap().clear();
    (file, source)
}

/// The point `i` of a cloud: the bytes of its columns, and its flags.
fn point(cloud: &PointCloud, i: usize) -> Vec<u8> {
    let mut out = vec![cloud.flags()[i]];
    for column in cloud.columns() {
        let width = column.storage().size();
        out.extend(&column.as_bytes()[i * width..(i + 1) * width]);
    }
    out
}

/// The points of `cloud`, whose first record is `first`, for which `keep`
/// holds: their records and values.
fn filtered(
    cloud: &PointCloud,
    first: u64,
    keep: &dyn Fn(f64, f64) -> bool,
) -> Vec<(u64, Vec<u8>)> {
    let [sx, sy, _] = cloud.schema().coordinates();
    (0..cloud.len())
        .filter(|&i| keep(sx.coordinate(cloud.x()[i]), sy.coordinate(cloud.y()[i])))
        .map(|i| (first + i as u64, point(cloud, i)))
        .collect()
}

/// The points of a region read through the index, for which `keep` holds.
fn indexed(
    file: &LasFile,
    index: &LaxIndex,
    region: &Region,
    keep: &dyn Fn(f64, f64) -> bool,
) -> Result<Vec<(u64, Vec<u8>)>, Error> {
    let candidates = index.candidates(region);
    let selected = file.select(&Selection::all());
    let mut out = Vec::new();
    for r in candidates.intervals() {
        let cloud = file.read_candidates(r.clone(), &candidates, &selected)?;
        assert_eq!(cloud.len() as u64, r.end - r.start);
        out.extend(filtered(&cloud, r.start, keep));
    }
    Ok(out)
}

/// The regions of a table read through the index: the points of the whole
/// file that lie in them, and as many as LASlib reads, whose boxes and
/// circles do not hold their far edges. One region in `step` is read.
fn regions_of_the_table(name: &str, file: &LasFile, index: &LaxIndex, step: usize) {
    let whole = file
        .read(0..file.point_count(), &file.select(&Selection::all()))
        .unwrap();
    let [sx, sy, _] = whole.schema().coordinates();
    let place = |record: u64| {
        let i = record as usize;
        (sx.coordinate(whole.x()[i]), sy.coordinate(whole.y()[i]))
    };
    let mut compared = 0;
    for asked in table(name).asked.into_iter().step_by(step) {
        let region = asked.region;
        let inside = |x, y| region.contains(x, y);
        let expected = filtered(&whole, 0, &inside);
        assert_eq!(
            indexed(file, index, &region, &inside).unwrap(),
            expected,
            "{name}: {region:?}"
        );
        let as_laslib = |x: f64, y: f64| match region {
            Region::Rectangle(b) => b.xmin() <= x && x < b.xmax() && b.ymin() <= y && y < b.ymax(),
            Region::Circle {
                x: cx,
                y: cy,
                radius,
            } => (cx - x) * (cx - x) + (cy - y) * (cy - y) < radius * radius,
        };
        if let Some((Some(points), _)) = asked.answer {
            let read = expected.iter().filter(|(record, _)| {
                let (x, y) = place(*record);
                as_laslib(x, y)
            });
            assert_eq!(read.count() as u64, points, "{name}: {region:?}");
            compared += 1;
        }
    }
    assert!(compared * step > 60, "{name}: {compared}");
}

fn open(path: &Path) -> LasFile {
    LasFile::open(Arc::new(LocalFile::open(path).unwrap())).unwrap()
}

#[test]
fn the_regions_of_the_fixtures() {
    // The LAZ file has the same points in the same order, and the same index.
    for name in ["Example.las", "Example.laz"] {
        let example = open(&golden::path(&format!("tests/data/lasr/{name}")));
        let (index, warning) = example.lax_index();
        assert_eq!(warning, None);
        regions_of_the_table("Example", &example, &index.unwrap(), 1);
    }
    // Its header declares a box that 36 of its 100 points are out of: lasR
    // made the tree over that box and put those points in its outer cells.
    let stale = open(&golden::path(
        "tests/data/synthetic/defects/header_bounds_stale.las",
    ));
    assert!(matches!(stale.lax_index(), (None, None)));
    let index = LaxIndex::parse(&bytes("tests/golden/lax/header_bounds_stale.lax")).unwrap();
    regions_of_the_table("header_bounds_stale", &stale, &index, 1);
}

/// lasR's large fixtures, in the data directory: run with
/// `LASR_RS_DATA=<dir> cargo test -- --ignored large_fixtures`.
#[test]
#[ignore = "needs lasR's large fixtures (tools/data/fetch.py --group lasr)"]
fn the_regions_of_the_large_fixtures() {
    let root = PathBuf::from(std::env::var("LASR_RS_DATA").expect("LASR_RS_DATA"));
    for path in [
        "Megaplot.las",
        "MixedConifer.las",
        "Topography.las",
        "bcts/bcts_1.laz",
        "bcts/bcts_2.laz",
        "bcts/bcts_3.laz",
        "bcts/bcts_4.laz",
    ] {
        let path = root.join("lasr").join(path);
        let name = path.file_stem().unwrap().to_str().unwrap();
        let file = open(&path);
        let (index, warning) = file.lax_index();
        assert_eq!(warning, None, "{name}");
        // Each interval of a LAZ file costs its chunks from their start.
        let step = if file.is_compressed() { 6 } else { 1 };
        regions_of_the_table(name, &file, &index.unwrap(), step);
    }
}

/// Files made at random: points in short runs that wander, many of them on
/// cell lines and some beyond the box of the header, indexed in trees of
/// every depth, with cells of many intervals.
struct Made {
    data: Vec<u8>,
    index: Index,
    points: Vec<(f64, f64)>,
}

fn made(random: &mut Random) -> Made {
    let levels = (random.next() % 7) as u32;
    let offsets = [500_000.0, 4_000_000.0];
    // A square of 64 m in cells of whole metres, whose edges are exact, or
    // one of 63 m whose middles are rounded to 3 cm in X and 25 cm in Y.
    let west = offsets[0] as f32;
    let south = offsets[1] as f32;
    let side = [64.0, 63.0][(random.next() % 2) as usize];
    let edges = [west, west + side, south, south + side];
    let n = 1 + (random.next() % 3000) as usize;
    let (mut x, mut y) = (3200, 3200);
    let mut stored = Vec::with_capacity(n);
    for _ in 0..n {
        let r = random.next();
        if r.is_multiple_of(97) {
            x = (r >> 8) as i32 % 6400;
            y = (r >> 40) as i32 % 6400;
            (x, y) = (x.abs(), y.abs());
        }
        x += (r >> 20) as i32 % 40;
        y += (r >> 30) as i32 % 40;
        // One in four on a line of whole metres; a few run out of the box.
        stored.push(if r.is_multiple_of(4) {
            (x / 100 * 100, y / 100 * 100)
        } else {
            (x, y)
        });
    }
    let points: Vec<(f64, f64)> = stored
        .iter()
        .map(|&(x, y)| {
            (
                offsets[0] + 0.01 * f64::from(x),
                offsets[1] + 0.01 * f64::from(y),
            )
        })
        .collect();
    let threshold = [1, 10, 1000][(random.next() % 3) as usize];
    let minimum = [0, 50, 100_000][(random.next() % 3) as usize];
    let bounds = [offsets[0], offsets[1], offsets[0] + 64.0, offsets[1] + 64.0];
    Made {
        data: las(&stored, offsets, bounds),
        index: Index::of(&points, levels, edges, threshold, minimum),
        points,
    }
}

/// A region at random: boxes and circles of every size, on cell lines, on
/// points, of no extent, and out of the tree.
fn region(random: &mut Random, points: &[(f64, f64)]) -> Region {
    let metres = random.next().is_multiple_of(2);
    let mut place = |from: f64| {
        let v = from - 8.0 + 80.0 * random.unit();
        if metres { v.round() } else { v }
    };
    let (mut x0, mut y0) = (place(500_000.0), place(4_000_000.0));
    let (x1, y1) = (place(500_000.0), place(4_000_000.0));
    let kind = random.next() % 8;
    if kind < 3 {
        (x0, y0) = points[random.next() as usize % points.len()];
    }
    match kind {
        0 => Region::Rectangle(BoundingBox::new(x0, y0, x0, y0).unwrap()),
        1 | 4 => Region::Circle {
            x: x0,
            y: y0,
            radius: (x1 - x0).abs() / 4.0,
        },
        // A circle through a point of the file.
        2 => Region::Circle {
            x: x1,
            y: y1,
            radius: ((x1 - x0) * (x1 - x0) + (y1 - y0) * (y1 - y0)).sqrt(),
        },
        _ => Region::Rectangle(
            BoundingBox::new(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)).unwrap(),
        ),
    }
}

#[test]
fn an_indexed_read_gives_the_points_of_the_whole_file() {
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let (mut read, mut held, mut found, mut beyond) = (0, 0, 0, 0);
    for _ in 0..150 {
        let made = made(&mut random);
        let (file, source) = counting(made.data);
        let index = LaxIndex::parse(&made.index.write()).unwrap();
        let [xmin, ymin, _, xmax, ymax, _] = file.header().bounds();
        index
            .check(file.point_count(), [xmin, ymin, xmax, ymax])
            .unwrap();
        let whole = file
            .read(0..file.point_count(), &file.select(&Selection::all()))
            .unwrap();
        for _ in 0..40 {
            let region = region(&mut random, &made.points);
            let inside = |x, y| region.contains(x, y);
            source.reads.lock().unwrap().clear();
            let points = indexed(&file, &index, &region, &inside).unwrap();
            assert_eq!(points, filtered(&whole, 0, &inside), "{region:?}");
            // It reads the records of the intervals and no other byte.
            let candidates = index.candidates(&region);
            let expected: Vec<Range<u64>> = candidates
                .intervals()
                .iter()
                .map(|r| 227 + 20 * r.start..227 + 20 * r.end)
                .collect();
            assert_eq!(*source.reads.lock().unwrap(), expected);
            for pair in candidates.intervals().windows(2) {
                assert!(pair[0].end <= pair[1].start, "{pair:?}");
            }
            read += candidates.records();
            held += file.point_count();
            found += points.len();
            beyond += points
                .iter()
                .filter(|(r, _)| {
                    let (x, y) = made.points[*r as usize];
                    x > xmax || y > ymax
                })
                .count();
        }
    }
    // The regions hold points, some beyond the tree, and the index leaves
    // out much of files that are small beside the 1,000 records it joins
    // intervals over.
    assert!(found > 100_000 && beyond > 1_000, "{found} {beyond}");
    assert!(read * 3 < held * 2, "{read} of {held}");
}

/// The files beside a point file: none, an index that fits, and every way
/// for one not to be used, each with a warning that names it.
#[test]
fn the_index_beside_a_file() {
    let dir = std::env::temp_dir().join(format!("lasr-rs-lax-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // The index has the name of its file, the last extension replaced.
    let las = dir.join("a.tile.las");
    let lax = dir.join("a.tile.lax");
    std::fs::write(&las, bytes("tests/data/lasr/Example.las")).unwrap();
    let file = open(&las);
    assert!(matches!(file.lax_index(), (None, None)));
    let good = bytes("tests/data/lasr/Example.lax");
    std::fs::write(&lax, &good).unwrap();
    assert!(matches!(file.lax_index(), (Some(_), None)));
    let cut = good[..good.len() - 1].to_vec();
    for (data, expected) in [
        (Vec::new(), "it ends at byte 0 within the signature LASX"),
        (cut, "it ends at byte 103 within an interval"),
        (
            bytes("tests/data/lasr/Megaplot.lax"),
            "its intervals end at record 81590, the file holds 30",
        ),
    ] {
        std::fs::write(&lax, data).unwrap();
        let (index, warning) = file.lax_index();
        assert!(index.is_none());
        let warning = warning.unwrap();
        assert_eq!(warning.location, *file.location());
        let WarningKind::IndexNotUsed { index, reason } = &warning.kind else {
            panic!("{warning}")
        };
        assert_eq!(*index, Location::Local(lax.clone()));
        assert_eq!(reason, expected);
        assert_eq!(
            warning.to_string(),
            format!(
                "{}: the spatial index {} is not used: {expected}; without it a query decodes \
                 the whole file",
                las.display(),
                lax.display()
            )
        );
    }
    // One too long for the 30 points, of which nothing is read: it says so
    // although its first bytes are those of the good one, and one byte
    // fewer is read, what follows the cells being ignored.
    std::fs::write(&lax, &good).unwrap();
    let resize = |length: u64| {
        let made = std::fs::File::options().write(true).open(&lax).unwrap();
        made.set_len(length).unwrap();
    };
    let reason = || match file.lax_index() {
        (None, Some(warning)) => match warning.kind {
            WarningKind::IndexNotUsed { reason, .. } => reason,
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    };
    resize(64 + 32 * 30);
    assert!(matches!(file.lax_index(), (Some(_), None)));
    resize(64 + 32 * 30 + 1);
    assert_eq!(
        reason(),
        "it holds 1025 bytes, and an index of 30 points holds at most 1024"
    );
    // What is not a file: a directory, and a pipe, which would never end.
    std::fs::remove_file(&lax).unwrap();
    std::fs::create_dir(&lax).unwrap();
    assert_eq!(reason(), "it is not a regular file");
    std::fs::remove_dir(&lax).unwrap();
    #[cfg(unix)]
    {
        let made = std::process::Command::new("mkfifo").arg(&lax).status();
        assert!(made.unwrap().success());
        let (send, receive) = std::sync::mpsc::channel();
        let las = las.clone();
        std::thread::spawn(move || send.send(open(&las).lax_index().1.map(|w| w.to_string())));
        let answer = receive.recv_timeout(std::time::Duration::from_secs(60));
        let warning = answer.expect("the index beside the file hangs").unwrap();
        assert!(warning.contains("it is not a regular file"), "{warning}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
