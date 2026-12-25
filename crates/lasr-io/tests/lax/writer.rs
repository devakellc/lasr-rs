//! The indexes that lasr-rs makes (IO-71): against those of lasR and of LASlib,
//! against the description of [`Index::of`], and what they select; and the copy of a
//! LAZ file that holds its index inside.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lasr_core::grid::BoundingBox;
use lasr_io::las::{LasFile, LaxBuilder, LaxIndex, LaxPart, Region, Selection};
use lasr_io::{Error, LocalFile, Location, MemorySource, SpatialIndex, WarningKind};

use super::index::{Index, las};
use super::{Random, bytes, golden, scratch};

fn open(path: &Path) -> LasFile {
    LasFile::open(Arc::new(LocalFile::open(path).unwrap())).unwrap()
}

/// The index of a file, made of parts of so many records.
fn index_of(file: &LasFile, records: u64) -> Vec<u8> {
    let [xmin, ymin, _, xmax, ymax, _] = file.header().bounds();
    let mut builder = LaxBuilder::new([xmin, ymin, xmax, ymax]).unwrap();
    let selected = file.select(&Selection::of(<[&str; 0]>::default()));
    let [sx, sy, _] = file.schema().coordinates();
    let part =
        |builder: &LaxBuilder, first: u64, cloud: &lasr_core::cloud::PointCloud| -> LaxPart {
            let points = cloud.x().iter().zip(cloud.y());
            builder.part(
                first,
                points.map(|(&x, &y)| (sx.coordinate(x), sy.coordinate(y))),
            )
        };
    let mut first = 0;
    while first < file.point_count() {
        let end = file.point_count().min(first + records);
        let made = part(&builder, first, &file.read(first..end, &selected).unwrap());
        builder.add(made).unwrap();
        first = end;
    }
    builder.finish().unwrap()
}

/// The parts of an index, its cells in order.
fn sorted(data: &[u8]) -> Index {
    let mut index = Index::read(data);
    index.cells.sort_unstable();
    index
}

/// `data/lasr` and `data/benchmark` of the machine; `None` where they are not.
fn data() -> Option<PathBuf> {
    std::env::var_os("LASR_RS_DATA").map(PathBuf::from)
}

/// The cells, the counts and the intervals are those of lasR's own index. lasR closes
/// gaps of one length in the order of its hash table, which no index says: where that
/// decides, the intervals differ, and as many of them.
#[test]
fn an_index_is_that_of_lasr() {
    let mut files = vec![(
        "header_bounds_stale",
        golden::path("tests/data/synthetic/defects/header_bounds_stale.las"),
    )];
    if let Some(data) = data() {
        for name in [
            "USGS_LPC_CA_NorthCoastRanges_B23_502378",
            "USGS_LPC_CA_NorthCoastRanges_B23_503379",
        ] {
            let path = data.join("benchmark").join(format!("{name}.laz"));
            // The nightly job has no benchmark tile.
            if path.exists() && !cfg!(debug_assertions) {
                files.push((name, path));
            }
        }
    }
    for (name, path) in files {
        let own = sorted(&index_of(&open(&path), 1_000_000));
        let of_lasr = sorted(&bytes(&format!("tests/golden/lax/{name}.lax")));
        assert_eq!(
            (own.levels, own.edges),
            (of_lasr.levels, of_lasr.edges),
            "{name}"
        );
        let cells =
            |index: &Index| -> Vec<(u32, u64)> { index.cells.iter().map(|c| (c.0, c.1)).collect() };
        assert_eq!(cells(&own), cells(&of_lasr), "{name}");
        // The gaps that were left open, each by the records on its sides.
        let gaps = |index: &Index| -> BTreeSet<(u32, u64, u64)> {
            let mut all = BTreeSet::new();
            for (cell, _, intervals) in &index.cells {
                all.extend(intervals.windows(2).map(|p| (*cell, p[0].1, p[1].0)));
            }
            all
        };
        let (a, b) = (gaps(&own), gaps(&of_lasr));
        assert_eq!(a.len(), b.len(), "{name}");
        let others = a.symmetric_difference(&b);
        let lengths: BTreeSet<u64> = others.map(|(_, end, start)| start - end).collect();
        println!("{name}: {} gaps, others of {lengths:?} records", a.len());
        assert!(lengths.len() <= 1, "{name}: {lengths:?}");
    }
}

/// However the records are cut, the index is the same, and it finds every point of a
/// region.
#[test]
fn an_index_finds_every_point() {
    let mut files = vec![
        golden::path("tests/data/lasr/Example.las"),
        golden::path("tests/data/synthetic/defects/header_bounds_stale.las"),
    ];
    if let Some(data) = data() {
        files.extend(
            ["Megaplot.las", "Topography.las", "bcts/bcts_1.laz"]
                .map(|f| data.join("lasr").join(f)),
        );
    }
    let mut random = Random(11);
    for path in files {
        let file = open(&path);
        let made = index_of(&file, 50_000);
        assert_eq!(made, index_of(&file, 777_777), "{}", path.display());
        let index = LaxIndex::parse(&made).unwrap();
        let [xmin, ymin, _, xmax, ymax, _] = file.header().bounds();
        index
            .check(file.point_count(), [xmin, ymin, xmax, ymax])
            .unwrap();
        let selected = file.select(&Selection::of(<[&str; 0]>::default()));
        let cloud = file.read(0..file.point_count(), &selected).unwrap();
        let [sx, sy, _] = file.schema().coordinates();
        let points: Vec<(f64, f64)> = cloud
            .x()
            .iter()
            .zip(cloud.y())
            .map(|(&x, &y)| (sx.coordinate(x), sy.coordinate(y)))
            .collect();
        for _ in 0..30 {
            // Among the points, of which a file may have some beyond its box.
            let of = |random: &mut Random| points[(random.unit() * points.len() as f64) as usize];
            let ((x0, y0), (x1, y1)) = (of(&mut random), of(&mut random));
            let region = Region::Rectangle(
                BoundingBox::new(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)).unwrap(),
            );
            let candidates = index.candidates(&region);
            let given = candidates.intervals();
            for (record, &(x, y)) in points.iter().enumerate() {
                let is_inside =
                    x >= x0.min(x1) && x <= x0.max(x1) && y >= y0.min(y1) && y <= y0.max(y1);
                let record = record as u64;
                assert!(
                    !is_inside || given.iter().any(|r| r.contains(&record)),
                    "{}: record {record}",
                    path.display()
                );
            }
        }
    }
}

/// The trees and the intervals of [`Index::of`], which shares nothing with the module
/// under test, over boxes of every size of cell.
#[test]
fn trees_of_every_size() {
    let mut random = Random(5);
    for (width, size) in [
        (90.0, 10.0),
        (999.0, 10.0),
        (1000.0, 100.0),
        (20_000.0, 1000.0),
    ] {
        for origin in [[0.0, 0.0], [-width / 2.0, -10.0], [-3.0 * width, 5e6]] {
            let points: Vec<(i32, i32)> = (0..20_000)
                .map(|_| {
                    let on = |v: f64| (v * width * 100.0) as i32;
                    (on(random.unit()), on(random.unit()))
                })
                .collect();
            let bounds = [origin[0], origin[1], origin[0] + width, origin[1] + width];
            let file = MemorySource::new(
                Location::Local("a.las".into()),
                las(&points, origin, bounds),
            );
            let file = LasFile::open(Arc::new(file)).unwrap();
            let made = sorted(&index_of(&file, 5_000));
            let cell = (made.edges[1] - made.edges[0]) / 2f32.powi(made.levels as i32);
            assert_eq!(cell, size, "{width}");
            let places: Vec<(f64, f64)> = points
                .iter()
                .map(|p| {
                    (
                        f64::from(p.0) * 0.01 + origin[0],
                        f64::from(p.1) * 0.01 + origin[1],
                    )
                })
                .collect();
            let mut expected = Index::of(&places, made.levels, made.edges, 1000, 100_000);
            expected.cells.sort_unstable();
            let counts = |i: &Index| i.cells.iter().map(|c| (c.0, c.1)).collect::<Vec<_>>();
            assert_eq!(counts(&made), counts(&expected), "{width}");
            // At most 20 for each cell, and those that LASlib starts from otherwise.
            let of = |i: &Index| i.cells.iter().map(|c| c.2.len()).sum::<usize>();
            assert_eq!(
                of(&made),
                of(&expected).min(20 * made.cells.len()),
                "{width}"
            );
        }
    }
}

/// A copy of `name` in a directory of its own, and its index inside.
pub(super) fn embed(dir: &Path, file: &LasFile, index: &[u8], name: &str) -> PathBuf {
    let place = file.lax_place().unwrap();
    let mut out = Vec::new();
    file.write_with_lax::<Error>(&place, index, &mut out, || Ok(()), |e| panic!("{e}"))
        .unwrap();
    let path = dir.join(name);
    std::fs::write(&path, out).unwrap();
    path
}

const LAZ: &str = "tests/golden/laz/made/laszip/formats_las1.2_pdrf0.laz";

#[test]
fn an_index_inside_a_file() {
    let dir = scratch::fresh_dir(std::env::temp_dir(), "embedded");
    let path = dir.join("a.laz");
    let original = bytes(LAZ);
    std::fs::write(&path, &original).unwrap();
    let file = open(&path);
    assert_eq!(file.embedded_lax().unwrap(), None);
    assert!(matches!(file.lax_index(), (None, None)));
    let index = index_of(&file, 1000);
    let with = open(&embed(&dir, &file, &index, "b.laz"));

    // Everything but the 16 bytes that name the record is as it was.
    let bytes = std::fs::read(dir.join("b.laz")).unwrap();
    assert_eq!(bytes.len(), original.len() + 60 + index.len());
    let changed: Vec<usize> = (0..original.len())
        .filter(|&i| bytes[i] != original[i])
        .collect();
    assert!(!changed.is_empty() && changed[changed.len() - 1] - changed[0] < 16);
    assert!(changed[changed.len() - 1] < file.header().offset_to_point_data() as usize);
    let range = with.embedded_lax().unwrap().unwrap();
    assert_eq!(&bytes[range.start as usize..range.end as usize], index);
    let (own, warning) = with.lax_index();
    assert!(own.is_some() && warning.is_none());
    let all = file.select(&Selection::all());
    let of_copy = with.select(&Selection::all());
    let count = file.point_count();
    assert_eq!(
        format!("{:?}", file.read(0..count, &all).unwrap().x()),
        format!("{:?}", with.read(0..count, &of_copy).unwrap().x())
    );

    // Written again: in the place of the old one, however long.
    let mut longer = index.clone();
    longer.extend([0; 100]);
    let again = open(&embed(&dir, &with, &longer, "c.laz"));
    assert_eq!(again.source().length(), Some(bytes.len() as u64 + 100));
    let back = embed(&dir, &again, &index, "d.laz");
    assert_eq!(std::fs::read(&back).unwrap(), bytes);

    // Something behind it stays, and so do its bytes.
    let mut more = bytes.clone();
    more.extend(b"more");
    let tail = dir.join("e.laz");
    std::fs::write(&tail, &more).unwrap();
    let f = embed(&dir, &open(&tail), &index, "f.laz");
    let after = std::fs::read(&f).unwrap();
    let named = changed[0]..changed[0] + 16;
    let same = (0..more.len()).filter(|i| !named.contains(i));
    assert!(same.into_iter().all(|i| after[i] == more[i]));
    assert!(open(&f).lax_index().0.is_some());

    // An index beside the file comes first, as in LASlib.
    std::fs::write(dir.join("b.lax"), b"nothing").unwrap();
    let (own, warning) = with.lax_index();
    assert!(own.is_none() && warning.is_some());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What the LASzip record says of the special records is not believed.
#[test]
fn an_index_inside_that_lies() {
    let dir = scratch::fresh_dir(std::env::temp_dir(), "embedded-lies");
    std::fs::write(dir.join("a.laz"), bytes(LAZ)).unwrap();
    let file = open(&dir.join("a.laz"));
    let index = index_of(&file, 1000);
    let good = std::fs::read(embed(&dir, &file, &index, "b.laz")).unwrap();
    let original = bytes(LAZ);
    let named = (0..original.len())
        .find(|&i| good[i] != original[i])
        .unwrap();
    let record = original.len();
    let path = dir.join("c.laz");
    let told = |change: &dyn Fn(&mut Vec<u8>)| {
        let mut bytes = good.clone();
        change(&mut bytes);
        std::fs::write(&path, &bytes).unwrap();
        let (index, warning) = open(&path).lax_index();
        assert!(index.is_none());
        warning.map(|w| {
            assert!(matches!(w.kind, WarningKind::IndexNotUsed { .. }));
            w.to_string()
        })
    };
    let put = |bytes: &mut Vec<u8>, at: usize, value: u64| {
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    };
    // No record there, or none of an index: a file without.
    for (count, at) in [
        (0, record as u64),
        (1, 0),
        (1, u64::MAX),
        (1, 1 << 62),
        (u64::MAX, 5),
    ] {
        assert_eq!(
            told(&|b| {
                put(b, named, count);
                put(b, named + 8, at)
            }),
            None
        );
    }
    assert_eq!(told(&|b| b[record + 18] = 31), None);
    assert_eq!(
        told(&|b| {
            b[record + 18] = 31;
            put(b, named, 1 << 60);
            put(b, record + 20, u64::MAX)
        }),
        None
    );
    // An index that is damaged, cut or too long.
    let text = told(&|b| b[record + 60] = 0).unwrap();
    assert!(
        text.contains("the spatial index inside the file is not used"),
        "{text}"
    );
    assert!(told(&|b| b.truncate(record + 100)).is_some());
    assert!(
        told(&|b| put(b, record + 20, 1 << 40))
            .unwrap()
            .contains("holds at most")
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn files_that_hold_no_index() {
    let refused = |data: Vec<u8>| {
        let file = MemorySource::new(Location::Local("a.laz".into()), data);
        let file = LasFile::open(Arc::new(file)).unwrap();
        match file.lax_place() {
            Err(Error::IndexNotEmbedded { reason, .. }) => reason,
            other => panic!("{other:?}"),
        }
    };
    let las = bytes("tests/data/synthetic/formats/las1.2_pdrf0.las");
    assert!(refused(las).contains("not compressed"));
    // A file that was written to a stream.
    let mut streamed = bytes(LAZ);
    let at = u32::from_le_bytes(streamed[96..100].try_into().unwrap()) as usize;
    let table: [u8; 8] = streamed[at..at + 8].try_into().unwrap();
    streamed[at..at + 8].fill(0xff);
    streamed.extend(table);
    assert!(refused(streamed).contains("last 8 bytes"));
    // One that names an index and two other records, which a copy would not name.
    let dir = scratch::fresh_dir(std::env::temp_dir(), "embedded-two");
    let original = bytes(LAZ);
    std::fs::write(dir.join("a.laz"), &original).unwrap();
    let file = open(&dir.join("a.laz"));
    let mut two = std::fs::read(embed(&dir, &file, &index_of(&file, 1000), "b.laz")).unwrap();
    let named = (0..original.len())
        .find(|&i| two[i] != original[i])
        .unwrap();
    two[named] = 3;
    two.extend([0; 120]);
    assert!(refused(two).contains("other records than an index"));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The catalog tells of an index inside a file as of one beside it.
#[test]
fn a_catalog_knows_an_index_inside() {
    let dir = scratch::fresh_dir(std::env::temp_dir(), "embedded-catalog");
    std::fs::write(dir.join("a.laz"), bytes(LAZ)).unwrap();
    let file = open(&dir.join("a.laz"));
    let path = embed(&dir, &file, &index_of(&file, 1000), "b.laz");
    let sources = lasr_io::ByteSources::new(
        lasr_io::HttpSettings::default(),
        lasr_io::Environment::from_process(),
    );
    let index = |path: PathBuf| {
        let files = [Location::Local(path)];
        let catalog = lasr_io::Catalog::build(&files, &sources).unwrap();
        catalog.sources()[0].index()
    };
    assert_eq!(index(dir.join("a.laz")), Some(SpatialIndex::None));
    assert_eq!(index(path), Some(SpatialIndex::Lax));
    std::fs::remove_dir_all(&dir).unwrap();
}
