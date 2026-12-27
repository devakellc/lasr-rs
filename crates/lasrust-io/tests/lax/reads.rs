//! Reading the records an index selects, against decoding the whole file
//! and filtering by position (IO-48, IO-49).

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lasrust_core::attribute::Scaling;
use lasrust_core::cloud::PointCloud;
use lasrust_core::grid::BoundingBox;
use lasrust_io::las::{
    CandidateRead, Candidates, LasFile, LaxIndex, MAX_READ, Region, Selected, Selection, UnitBatch,
    UnitCursor,
};
use lasrust_io::{ByteSource, Error, LocalFile, Location, MemorySource, WarningKind};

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
        inner: MemorySource::new(Location::local("made.las"), data),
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

/// The points of a region read through the index with `selected`, for which
/// `keep` holds.
fn indexed(
    file: &LasFile,
    index: &LaxIndex,
    region: &Region,
    selected: &Selected,
    keep: &dyn Fn(f64, f64) -> bool,
) -> Result<Vec<(u64, Vec<u8>)>, Error> {
    let candidates = file.candidates(index, region, selected);
    let reads = file.candidate_reads(&candidates, selected)?;
    // Together the reads give the intervals, cut.
    let mut records = reads.iter().flat_map(|r| r.records().iter().cloned());
    for interval in candidates.intervals() {
        let mut next = interval.start;
        while next < interval.end {
            let part = records.next().expect("a part of the interval");
            assert_eq!(part.start, next);
            next = part.end;
        }
        assert_eq!(next, interval.end);
    }
    assert!(records.next().is_none());
    let mut out = Vec::new();
    for read in &reads {
        let cloud = file.read_candidates(read, &candidates, selected)?;
        assert_eq!(cloud.len() as u64, read.len());
        let mut records = read.records().iter().cloned().flatten();
        let points = filtered(&cloud, 0, &|_, _| true);
        let [sx, sy, _] = cloud.schema().coordinates();
        for (i, point) in points {
            let record = records.next().unwrap();
            let i = i as usize;
            if keep(sx.coordinate(cloud.x()[i]), sy.coordinate(cloud.y()[i])) {
                out.push((record, point));
            }
        }
    }
    Ok(out)
}

/// The regions of a table read through the index: the points of the whole
/// file that lie in them, and as many as LASlib reads, whose boxes and
/// circles do not hold their far edges. One region in `step` is read.
fn regions_of_the_table(name: &str, file: &LasFile, index: &LaxIndex, step: usize) {
    let all = file.select(&Selection::all());
    let whole = file.read(0..file.point_count(), &all).unwrap();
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
            indexed(file, index, &region, &all, &inside).unwrap(),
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
/// `LASRUST_DATA=<dir> cargo test -- --ignored large_fixtures`.
#[test]
#[ignore = "needs lasR's large fixtures (tools/data/fetch.py --group lasr)"]
fn the_regions_of_the_large_fixtures() {
    let root = PathBuf::from(std::env::var("LASRUST_DATA").expect("LASRUST_DATA"));
    let regions = |path: &str| {
        let path = root.join("lasr").join(path);
        let name = path.file_stem().unwrap().to_str().unwrap();
        let file = open(&path);
        let (index, warning) = file.lax_index();
        assert_eq!(warning, None, "{name}");
        // The LAZ files hold up to 887,254 points, slow to filter unoptimised.
        let step = if file.is_compressed() { 6 } else { 1 };
        regions_of_the_table(name, &file, &index.unwrap(), step);
    };
    std::thread::scope(|scope| {
        for path in [
            "Megaplot.las",
            "MixedConifer.las",
            "Topography.las",
            "bcts/bcts_1.laz",
            "bcts/bcts_2.laz",
            "bcts/bcts_3.laz",
            "bcts/bcts_4.laz",
        ] {
            let regions = &regions;
            scope.spawn(move || regions(path));
        }
    });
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
        let all = file.select(&Selection::all());
        let whole = file.read(0..file.point_count(), &all).unwrap();
        for _ in 0..40 {
            let region = region(&mut random, &made.points);
            let inside = |x, y| region.contains(x, y);
            source.reads.lock().unwrap().clear();
            let points = indexed(&file, &index, &region, &all, &inside).unwrap();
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

/// Points read into another scale and offset are rounded (DM-14), and tested
/// here after it, more than DM-23 asks for (D136): the index gives every point that lies
/// in the region once read, those that rounding carries into it from a cell
/// beside it among them, as the whole file read into that scale does.
#[test]
fn an_indexed_read_into_another_scale_gives_the_points_of_the_whole_file() {
    let mut random = Random(0x2545_F491_4F6C_DD1D);
    let (mut found, mut lost, mut extra, mut records) = (0, 0, 0, 0);
    for round in 0..160 {
        let made = made(&mut random);
        let (file, _) = counting(made.data);
        let index = LaxIndex::parse(&made.index.write()).unwrap();
        // For X and Y: coarser, coarser by a part of a step, coarser than
        // the cells; half a step beside; finer; whole steps beside; the same;
        // and a scale below 0, whose steps go west and south.
        let (coarse, part, coarsest) = ((0.25, 0.0), (0.25, 0.07), (3.0, 0.0));
        let (beside, finer, whole, same) = ((0.01, 0.005), (0.001, 0.0), (0.01, 3.0), (0.01, 0.0));
        let scales = [
            [coarse, coarse],
            [part, coarsest],
            [coarsest, finer],
            [same, coarse],
            [coarse, same],
            [beside, whole],
            [whole, beside],
            [(-0.25, 1.0), (-0.4, 0.0)],
        ][round % 8];
        let to = |axis: usize| {
            let own = file.schema().coordinates()[axis];
            let (scale, offset) = scales[axis];
            Scaling::new(scale, own.offset() + offset).unwrap()
        };
        let z = file.schema().coordinates()[2];
        let selected = file.select_scaled(&Selection::all(), [to(0), to(1), z]);
        let whole = file.read(0..file.point_count(), &selected).unwrap();
        for _ in 0..40 {
            let region = region(&mut random, &made.points);
            let inside = |x, y| region.contains(x, y);
            let expected = filtered(&whole, 0, &inside);
            let points = indexed(&file, &index, &region, &selected, &inside).unwrap();
            assert_eq!(points, expected, "{scales:?}: {region:?}");
            // What the cells that the region itself touches would give.
            let bare = index.candidates(&region);
            let held = |record: &u64| bare.intervals().iter().any(|r| r.contains(record));
            lost += expected.iter().filter(|(record, _)| !held(record)).count();
            found += expected.len();
            extra += file.candidates(&index, &region, &selected).records() - bare.records();
            records += bare.records();
        }
    }
    assert!(found > 100_000 && lost > 100, "{found} {lost}");
    assert!(extra < records / 2, "{extra} more than {records}");
}

/// A file of three points along an axis, the second at `place`, whose index
/// has a cell line at `line`; read into `to`, the first and the last being
/// in other cells. Returns the points that the whole file has from
/// `edge` on, and the second's record when the index gives it.
fn beside_a_line(
    axis: usize,
    from: Scaling,
    to: Scaling,
    stored: i32,
    line: f64,
    edge: f64,
) -> (usize, bool) {
    let along = |stored: i32| if axis == 0 { (stored, 0) } else { (0, stored) };
    let steps = (32.0 / from.scale()) as i32;
    let points = [stored, stored - steps, stored + steps].map(along);
    let place = |(x, y): (i32, i32)| {
        let v = from.coordinate(if axis == 0 { x } else { y });
        if axis == 0 { (v, 0.0) } else { (0.0, v) }
    };
    let places = points.map(place);
    let ((x0, y0), (x1, y1)) = (places[1], places[2]);
    let offsets = if axis == 0 {
        [from.offset(), 0.0]
    } else {
        [0.0, from.offset()]
    };
    let mut data = las(&points, offsets, [x0, y0, x1, y1]);
    data[131 + 8 * axis..139 + 8 * axis].copy_from_slice(&from.scale().to_le_bytes());
    let (file, _) = counting(data);
    // Cells of 8 m; the other coordinate is 0, within its cells.
    let (low, high) = (line as f32 - 64.0, line as f32 + 64.0);
    let edges = if axis == 0 {
        [low, high, -64.0, 64.0]
    } else {
        [-64.0, 64.0, low, high]
    };
    let index = LaxIndex::parse(&Index::of(&places, 4, edges, 0, 0).write()).unwrap();
    index.check(3, [x0, y0, x1, y1]).unwrap();
    let mut scales = file.schema().coordinates();
    scales[axis] = to;
    let selected = file.select_scaled(&Selection::all(), scales);
    let whole = file.read(0..3, &selected).unwrap();
    let end = edge + 20.0;
    let region = if axis == 0 {
        BoundingBox::new(edge, -1.0, end, 1.0)
    } else {
        BoundingBox::new(-1.0, edge, 1.0, end)
    };
    let region = Region::Rectangle(region.unwrap());
    let inside = |x, y| region.contains(x, y);
    let expected = filtered(&whole, 0, &inside);
    let points = indexed(&file, &index, &region, &selected, &inside).unwrap();
    let bare = index.candidates(&region);
    assert!(
        bare.intervals().iter().all(|r| !r.contains(&0)),
        "no candidate by its cell"
    );
    (expected.len(), points == expected && !points.is_empty())
}

/// A point just west or south of a cell line that reading moves over it, on
/// each axis: by `f64` alone, when the offsets are whole steps apart and the
/// stored integer is exact; and by as much as half a step.
#[test]
fn a_point_that_reading_carries_over_a_cell_line() {
    let scaling = |scale, offset| Scaling::new(scale, offset).unwrap();
    for axis in 0..2 {
        // 99.99999999999977 in the file, and 100 once read.
        let (from, to) = (scaling(0.01, 1244.1), scaling(0.01, 15844.41));
        assert!(from.coordinate(-114_410) < 100.0);
        assert_eq!(
            beside_a_line(axis, from, to, -114_410, 100.0, 100.0),
            (1, true)
        );
        // Offsets that count as the same, half a millionth of a step apart.
        let (from, to) = (scaling(0.01, 100.0 - 3e-9), scaling(0.01, 100.0 + 2e-9));
        assert_eq!(
            beside_a_line(axis, from, to, 0, 100.0, 100.0 + 1e-9),
            (1, true)
        );
        // A step of 1/1024 before the line at 128, half a step of 0.25 from
        // the coordinate it becomes, 1/1024 less than half a step beyond the
        // line. Every number is exact in f64.
        let step = 1.0 / 1024.0;
        let from = scaling(step, 0.0);
        for scale in [0.25, -0.25] {
            let to = scaling(scale, 0.125 - step);
            let edge = 128.125 - step;
            let found = beside_a_line(axis, from, to, 128 * 1024 - 1, 128.0, edge);
            assert_eq!(found, (1, true), "{scale}");
        }
    }
}

/// Candidates asked for with a selection that keeps the scale of the file
/// may lack points of a coarser one: reading them into it is an error, along
/// either axis, also when there is no candidate; as is a read of another
/// file, and a check of another number of points than of records.
#[test]
fn candidates_of_another_scale_are_refused() {
    let file = open(&golden::path("tests/data/lasr/Example.laz"));
    let index = file.lax_index().0.unwrap();
    let region = table("Example").asked[0].region;
    let own = file.schema().coordinates();
    let into = |x: f64, y: f64| {
        let to = |axis: usize, scale| Scaling::new(scale, own[axis].offset()).unwrap();
        file.select_scaled(&Selection::all(), [to(0, x), to(1, y), own[2]])
    };
    let [sx, sy] = [own[0].scale(), own[1].scale()];
    // Whole steps beside: the stored integers are exact, the coordinates in
    // f64 are not the same.
    let beside = own.map(|s| Scaling::new(s.scale(), s.offset() + 100.0 * s.scale()).unwrap());
    let beside = file.select_scaled(&Selection::all(), beside);
    let (same, coarse, coarser) = (into(sx, sy), into(0.25, 0.25), into(0.5, 0.5));
    let nowhere = Region::Circle {
        x: 0.0,
        y: 0.0,
        radius: -1.0,
    };
    for (asked, read, fits) in [
        (&same, &same, true),
        (&same, &beside, false),
        (&same, &into(0.25, sy), false),
        (&same, &into(sx, 0.25), false),
        (&coarse, &coarse, true),
        (&coarse, &same, true),
        (&coarse, &beside, true),
        (&coarse, &into(0.25, 0.5), false),
        (&coarse, &into(0.5, 0.25), false),
        (&coarse, &coarser, false),
    ] {
        let refused = |r: Result<(), Error>| match r {
            Ok(()) => assert!(fits),
            Err(e) => assert!(!fits && e.to_string().contains("another scale"), "{e}"),
        };
        for region in [&region, &nowhere] {
            let candidates = file.candidates(&index, region, asked);
            refused(file.candidate_reads(&candidates, read).map(drop));
        }
        // One who did not ask with the selection it reads with.
        let candidates = file.candidates(&index, &region, asked);
        let [r] = &file.candidate_reads(&candidates, asked).unwrap()[..] else {
            panic!("one chunk")
        };
        refused(file.read_candidates(r, &candidates, read).map(drop));
    }
    let other = open(&golden::path("tests/data/lasr/Example.laz"));
    let selected = other.select(&Selection::all());
    let candidates = other.candidates(&index, &region, &selected);
    let foreign = file.candidate_reads(&candidates, &same).unwrap();
    let e = other.read_candidates(&foreign[0], &candidates, &selected);
    assert!(
        e.unwrap_err()
            .to_string()
            .ends_with("the read was made for another file")
    );
    let candidates = file.candidates(&index, &region, &same);
    let cloud = file.read(0..29, &same).unwrap();
    let e = file.check_candidates(std::slice::from_ref(&(0..30)), &cloud, &candidates);
    assert!(
        e.unwrap_err()
            .to_string()
            .ends_with("29 points were given for 30 records")
    );
}

/// An index whose cells have many short intervals.
fn fine_index(file: &LasFile, points: &PointCloud) -> LaxIndex {
    let [sx, sy, _] = points.schema().coordinates();
    let places: Vec<(f64, f64)> = points
        .x()
        .iter()
        .zip(points.y())
        .map(|(&x, &y)| (sx.coordinate(x), sy.coordinate(y)))
        .collect();
    let [xmin, ymin, _, xmax, ymax, _] = file.header().bounds();
    let (west, south) = (xmin.floor() as f32 - 1.0, ymin.floor() as f32 - 1.0);
    let side = ((xmax - xmin).max(ymax - ymin) as f32 + 4.0).ceil();
    let edges = [west, west + side, south, south + side];
    // Four cells: the points of each are all over a file of 100.
    let index = Index::of(&places, 1, edges, 1, 0);
    let index = LaxIndex::parse(&index.write()).unwrap();
    index
        .check(file.point_count(), [xmin, ymin, xmax, ymax])
        .unwrap();
    index
}

/// A LAZ file through an index: the points of the whole file, each chunk that
/// holds a candidate fetched and decoded once, and no other; of every point
/// format, in chunks of fixed and of variable size, by the encoders of
/// laszip and of PDAL. A file without a chunk table is one unit, fetched once
/// for a query. Units decoded whole pass the same check.
#[test]
fn each_chunk_is_read_once() {
    let mut random = Random(0x6A09_E667_F3BC_C908);
    let (mut sequential, mut chunks, mut reads) = (0, 0, 0);
    // The reads of several ranges of a unit, and the most ranges of one.
    let (mut several, mut most) = (0, 0);
    let root = golden::path("tests/golden/laz/made");
    let mut files = Vec::new();
    for writer in [
        "laszip-chunk25",
        "laszip-chunk30",
        "laszip-items",
        "laszip-two-chunks",
        "pdal-two-chunks",
        "laszip-variable",
    ] {
        for entry in std::fs::read_dir(root.join(writer)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "laz") {
                files.push(path);
            }
        }
    }
    files.sort();
    // And the same without their chunk table, as an interrupted compressor
    // leaves them: one unit of several chunks one after the other. A file of
    // chunks of variable size cannot be read so.
    let whole = files.iter().map(|path| (path, false));
    let cut = files.iter().filter(|path| {
        let name = path.to_string_lossy();
        name.contains("chunk25") || name.contains("chunk30") || name.contains("two-chunks")
    });
    for (path, cut) in whole.chain(cut.map(|path| (path, true))) {
        let mut data = std::fs::read(path).unwrap();
        if cut {
            let start = u32::from_le_bytes(data[96..100].try_into().unwrap());
            let at = start as usize;
            data[at..at + 8].copy_from_slice(&u64::from(start).to_le_bytes());
        }
        let (file, source) = counting(data);
        let file = Arc::new(file);
        let selected = Arc::new(file.select(&Selection::all()));
        let whole = file.read(0..file.point_count(), &selected).unwrap();
        let index = fine_index(&file, &whole);
        let units = file.units().unwrap().unwrap().to_vec();
        assert!(!cut || units[0].is_sequential(), "{}", path.display());
        let [xmin, ymin, _, xmax, ymax, _] = file.header().bounds();
        let [sx, sy, _] = whole.schema().coordinates();
        let queries = if whole.len() > 1_000 { 6 } else { 30 };
        for query in 0..queries {
            let (x, y) = (
                xmin + (xmax - xmin) * random.unit(),
                ymin + (ymax - ymin) * random.unit(),
            );
            let radius = (xmax - xmin) * random.unit() / 2.0;
            // Every other one a point of the file, in one cell, whose
            // intervals are not joined.
            let i = random.next() as usize % whole.len();
            let region = if query % 2 == 0 {
                Region::Circle { x, y, radius }
            } else {
                let (x, y) = (sx.coordinate(whole.x()[i]), sy.coordinate(whole.y()[i]));
                Region::Rectangle(BoundingBox::new(x, y, x, y).unwrap())
            };
            let inside = |x, y| region.contains(x, y);
            source.reads.lock().unwrap().clear();
            let points = indexed(&file, &index, &region, &selected, &inside).unwrap();
            assert_eq!(points, filtered(&whole, 0, &inside), "{}", path.display());
            // The bytes of the units that hold candidates, each once.
            let candidates = file.candidates(&index, &region, &selected);
            let holds = |r: &Range<u64>| {
                let given = candidates.intervals();
                given.iter().any(|i| i.start < r.end && r.start < i.end)
            };
            let expected: Vec<Range<u64>> = units
                .iter()
                .filter(|u| holds(&u.records()))
                .map(|u| u.bytes())
                .collect();
            assert_eq!(*source.reads.lock().unwrap(), expected);
            if units[0].is_sequential() {
                sequential += 1;
            }
            reads += expected.len();
            chunks += units.len();
            for read in file.candidate_reads(&candidates, &selected).unwrap() {
                several += usize::from(read.records().len() > 1);
                most = most.max(read.records().len());
                // In batches that cut the ranges, for one query of a small file: the
                // same points, checked, and the bytes of the unit once.
                if query != 2 || whole.len() > 1_000 {
                    continue;
                }
                let cloud = file.read_candidates(&read, &candidates, &selected).unwrap();
                let size = 1 + random.next() % 40;
                source.reads.lock().unwrap().clear();
                let batches = in_batches(&file, &read, &candidates, &selected, size).unwrap();
                assert_eq!(*source.reads.lock().unwrap(), [read.unit().bytes()]);
                let all = batches
                    .iter()
                    .flat_map(|b| b.records.iter().cloned().flatten());
                assert!(all.eq(read.records().iter().cloned().flatten()));
                let points = batches
                    .iter()
                    .flat_map(|b| filtered(&b.points, 0, &|_, _| true));
                let points: Vec<_> = points.map(|(_, point)| point).collect();
                assert!((0..cloud.len()).all(|i| points[i] == point(&cloud, i)));
                let (last, others) = batches.split_last().unwrap();
                assert!(others.iter().all(|b| b.points.len() as u64 == size));
                assert!(last.points.len() as u64 <= size);
            }
            // Every unit of a file, against its first two queries.
            for unit in units.iter().filter(|_| query < 2) {
                let bytes = file.source().read(unit.bytes()).unwrap();
                let cloud = file.decode(unit, &bytes, &selected).unwrap();
                let records = unit.records();
                file.check_candidates(std::slice::from_ref(&records), &cloud, &candidates)
                    .unwrap();
            }
        }
    }
    assert!(sequential >= 900, "{sequential}");
    assert!(reads < chunks, "{reads} of {chunks}");
    assert!(several > 1_000 && most > 15, "{several} {most}");
}

/// The points of several ranges of records, one after the other, are each
/// checked against the cell of their own record.
#[test]
fn the_points_of_several_ranges_are_checked() {
    // A point in the south-west cell, 1,500 in the north-west one, a point in
    // the south-east one.
    let mut stored = vec![(100, 300); 1502];
    (stored[0], stored[1501]) = ((100, 100), (300, 100));
    let places: Vec<(f64, f64)> = stored
        .iter()
        .map(|&(x, y)| (0.01 * f64::from(x), 0.01 * f64::from(y)))
        .collect();
    let index = Index::of(&places, 1, [0.0, 4.0, 0.0, 4.0], 1000, 0);
    let index = LaxIndex::parse(&index.write()).unwrap();
    let open = |stored: &[(i32, i32)]| counting(las(stored, [0.0, 0.0], [1.0, 1.0, 3.0, 3.0])).0;
    let file = open(&stored);
    let selected = file.select(&Selection::all());
    let region = Region::Rectangle(BoundingBox::new(0.5, 0.5, 3.5, 1.5).unwrap());
    let candidates = file.candidates(&index, &region, &selected);
    assert_eq!(candidates.intervals(), [0..1, 1501..1502]);
    let check = |points: [(i32, i32); 2]| {
        let two = open(&points);
        let cloud = two.read(0..2, &two.select(&Selection::all())).unwrap();
        file.check_candidates(candidates.intervals(), &cloud, &candidates)
    };
    assert!(check([stored[0], stored[1501]]).is_ok());
    let error = check([stored[0], stored[0]]).unwrap_err();
    assert!(
        matches!(error, Error::IndexMismatch { record: 1501, .. }),
        "{error}"
    );
    // Of the run, and it says what to do (D191).
    assert!(error.concerns_run());
    let advice = "delete the `.lax` file beside it, or write it again";
    assert!(error.to_string().contains(advice), "{error}");
}

/// The interval of a large uncompressed file is cut in reads of a million
/// records, so that no read holds the whole of it.
#[test]
fn a_long_interval_is_cut() {
    let n = MAX_READ as usize + 1;
    let (file, _) = counting(las(&vec![(100, 100); n], [0.0, 0.0], [1.0; 4]));
    let index = Index {
        levels: 0,
        edges: [0.0, 2.0, 0.0, 2.0],
        version: 0,
        cells: vec![(0, n as u64, vec![(0, n as u64 - 1)])],
    };
    let index = LaxIndex::parse(&index.write()).unwrap();
    index.check(n as u64, [1.0; 4]).unwrap();
    let region = Region::Rectangle(BoundingBox::new(0.0, 0.0, 2.0, 2.0).unwrap());
    let selected = file.select(&Selection::of(["Intensity"]));
    let candidates = file.candidates(&index, &region, &selected);
    let reads = file.candidate_reads(&candidates, &selected).unwrap();
    let [first, last] = &reads[..] else {
        panic!("{reads:?}")
    };
    assert_eq!((first.len(), last.len()), (MAX_READ, 1));
    let cloud = file.read_candidates(last, &candidates, &selected).unwrap();
    assert_eq!(cloud.z(), [MAX_READ as i32]);
    // An index of a longer file, whose records this one does not hold.
    let short = counting(las(&[(100, 100); 3], [0.0, 0.0], [1.0; 4])).0;
    assert!(matches!(
        short.candidate_reads(&candidates, &short.select(&Selection::all())),
        Err(Error::PointRange { count: 3, .. })
    ));
}

/// The batches of a cursor over a read.
fn in_batches(
    file: &Arc<LasFile>,
    read: &CandidateRead,
    candidates: &Candidates,
    selected: &Arc<Selected>,
    size: u64,
) -> Result<Vec<UnitBatch>, Error> {
    let mut cursor = UnitCursor::of_candidates(
        Arc::clone(file),
        read,
        Arc::new(candidates.clone()),
        Arc::clone(selected),
        size,
    )?;
    std::iter::from_fn(|| cursor.next_batch().transpose()).collect()
}

/// The index of a LAZ file whose points were put in another order: found by
/// the check of a read, and of a unit that was decoded whole.
#[test]
fn an_index_that_does_not_fit_a_laz_file() {
    let path = "tests/golden/laz/made/laszip-chunk30/formats_las1.4_pdrf6.laz";
    let (file, _) = counting(bytes(path));
    let file = Arc::new(file);
    let selected = Arc::new(file.select(&Selection::all()));
    let whole = file.read(0..100, &selected).unwrap();
    let [sx, sy, _] = whole.schema().coordinates();
    let mut places: Vec<(f64, f64)> = (0..100)
        .map(|i| (sx.coordinate(whole.x()[i]), sy.coordinate(whole.y()[i])))
        .collect();
    places.rotate_left(17);
    let [xmin, ymin, _, xmax, _, _] = file.header().bounds();
    let side = (xmax - xmin) as f32 + 4.0;
    let (west, south) = (xmin as f32 - 2.0, ymin as f32 - 2.0);
    let index = Index::of(&places, 3, [west, west + side, south, south + side], 1, 0);
    let written = index.write();
    let index = LaxIndex::parse(&written).unwrap();
    let (x, y) = places[40];
    let region = Region::Circle { x, y, radius: 1.0 };
    // One inside the file: the advice is not to delete a file beside.
    let dir = super::scratch::fresh_dir(std::env::temp_dir(), "misfit");
    let inside = open(&super::writer::embed(&dir, &file, &written, "a.laz"));
    let own = inside.lax_index().0.unwrap();
    let all = inside.select(&Selection::all());
    let candidates = inside.candidates(&own, &region, &all);
    let reads = inside.candidate_reads(&candidates, &all).unwrap();
    let error = reads
        .iter()
        .find_map(|r| inside.read_candidates(r, &candidates, &all).err())
        .unwrap()
        .to_string();
    assert!(error.contains("index inside ") && error.contains("`embedded`"));
    assert!(!error.contains("delete"), "{error}");
    std::fs::remove_dir_all(&dir).unwrap();
    let candidates = file.candidates(&index, &region, &selected);
    let reads = file.candidate_reads(&candidates, &selected).unwrap();
    let mismatch = |r: Result<(), Error>| matches!(r, Err(Error::IndexMismatch { .. }));
    assert!(
        reads
            .iter()
            .any(|r| { mismatch(file.read_candidates(r, &candidates, &selected).map(drop)) })
    );
    // And in batches of one point.
    assert!(
        reads
            .iter()
            .any(|r| { mismatch(in_batches(&file, r, &candidates, &selected, 1).map(drop)) })
    );
    assert!(file.units().unwrap().unwrap().iter().any(|unit| {
        let bytes = file.source().read(unit.bytes()).unwrap();
        let cloud = file.decode(unit, &bytes, &selected).unwrap();
        let records = unit.records();
        mismatch(file.check_candidates(std::slice::from_ref(&records), &cloud, &candidates))
    }));
}

/// The files beside a point file: none, an index that fits, and every way
/// for one not to be used, each with a warning that names it.
#[test]
fn the_index_beside_a_file() {
    let dir = crate::scratch::fresh_dir(std::env::temp_dir(), "rs-lax");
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
        let WarningKind::IndexNotUsed { index, reason, .. } = &warning.kind else {
            panic!("{warning}")
        };
        assert_eq!(*index, Location::local(lax.clone()));
        assert_eq!(reason, expected);
        assert_eq!(
            warning.to_string(),
            format!(
                "{}: the spatial index {} is not used: {expected}; without it a query decodes \
                 the whole file; the stage `write_lax` with `overwrite` makes it anew",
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
        assert!(warning.contains("in the way") && !warning.contains("`overwrite`"));
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
