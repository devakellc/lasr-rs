//! What the readers of COPC files and of EPT datasets give, written as LAS and
//! as LAZ and read again (VF-4: every source kind; the LAS and LAZ files are
//! in `writer`): the same points, the same CRS, the fields of the header that
//! the format keeps, and the same records but those IO-23 rebuilds or drops.
//! The points come to the writer as in a run, a cloud for each node or tile.

use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use lasr_core::cloud::{Header, PointCloud};
use lasr_core::crs::Crs;
use lasr_core::schema::Schema;
use lasr_io::copc::{CopcFile, Query};
use lasr_io::ept::{EptDataset, EptQuery, MissingUnits};
use lasr_io::las::{LasContent, LasFile, LasPlan, LasWriter, Piece, Selection, TimedSource};
use lasr_io::{ByteSources, Environment, HttpSettings, Location, MemorySource};

use super::golden;
use super::writer::{LAS, LAZ, all_records, passed_through, reopen};

/// A source read whole, and what the plan of a file takes of it.
struct Source<'a> {
    name: &'a str,
    /// The points of each node or tile that holds some, in the order of the
    /// source.
    clouds: Vec<PointCloud>,
    schema: &'a Schema,
    crs: Option<Crs>,
    header: Header,
    /// The file that the header and the records are of: the COPC file, or the
    /// probe tile of the dataset.
    file: &'a LasFile,
    /// Whether it is one file, whose GUID and file source ID are kept (D16).
    single: bool,
}

impl Source<'_> {
    fn is_the_same_written_and_read_again(&self) {
        let count: usize = self.clouds.iter().map(PointCloud::len).sum();
        let bounds = self.clouds.iter().map(|c| golden::bounds(c).unwrap());
        let bounds = bounds
            .reduce(|a, b| {
                std::array::from_fn(|i| {
                    if i < 3 {
                        a[i].min(b[i])
                    } else {
                        a[i].max(b[i])
                    }
                })
            })
            .unwrap();
        let format = self.file.header().point_format();
        let location = self.file.location().clone();
        let encoding = self.header.gps_encoding();
        let timed = encoding.map(|encoding| TimedSource { location, encoding });
        for options in [LAS, LAZ] {
            let what = format!("{}, compressed {}", self.name, options.compressed);
            let plan = LasPlan::new(
                &options,
                &LasContent {
                    location: &Location::Local("out.las".into()),
                    schema: self.schema,
                    crs: self.crs.as_ref(),
                    header: &self.header,
                    source: Some(Arc::clone(self.file.source())),
                    extended_source: format.is_extended(),
                    single_source: self.single,
                    timed_sources: timed.as_slice(),
                    most_points: None,
                    changed: &[],
                },
            )
            .unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_eq!(plan.warnings(), [], "{what}");
            let mut writer = LasWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
            for (chunk, cloud) in (0..).zip(&self.clouds) {
                // A run gives a cloud the header of its source (DM-8).
                let mut cloud = cloud.clone();
                *cloud.header_mut() = self.header.clone();
                writer.write_cloud(Piece::new(chunk, 0), &cloud).unwrap();
            }
            let (out, _) = writer.finish(count as u64).unwrap();
            let written = reopen(out.into_inner());

            // The points, in their order: every column and every flag.
            assert_eq!(written.point_count(), count as u64, "{what}");
            assert_eq!(written.schema(), self.schema, "{what}");
            let selected = written.select(&Selection::all());
            let mut start = 0;
            for cloud in &self.clouds {
                let end = start + cloud.len() as u64;
                let again = written.read(start..end, &selected).unwrap();
                assert!(again.columns() == cloud.columns(), "{what}: from {start}");
                assert!(again.flags() == cloud.flags(), "{what}: from {start}");
                start = end;
            }

            // The header.
            let h = written.header();
            assert_eq!(h.point_format(), format, "{what}");
            assert_eq!(h.version(), (1, 4), "{what}");
            assert_eq!(written.is_compressed(), options.compressed);
            assert_eq!(h.bounds(), bounds, "{what}");
            let from = self.file.header();
            assert_eq!(
                (h.creation_day(), h.creation_year()),
                (from.creation_day(), from.creation_year()),
                "{what}"
            );
            let of_one_file = if self.single {
                (from.guid(), from.file_source_id())
            } else {
                ([0; 16], 0)
            };
            assert_eq!((h.guid(), h.file_source_id()), of_one_file, "{what}");
            // The encoding of the GPS times, and the synthetic return numbers.
            let synthetic = u16::from(self.header.synthetic_returns) << 3;
            let bits = from.global_encoding() & 1 | synthetic;
            assert_eq!(h.global_encoding() & 0b1111, bits, "{what}");

            // The CRS: a WKT as it was, a code as the WKT of the table (IO-26).
            let of = |crs: &Option<Crs>| {
                let crs = crs.as_ref()?;
                Some((crs.info().clone(), crs.wkt().map(<[u8]>::to_vec)))
            };
            assert_eq!(of(&written.crs().unwrap()), of(&self.crs), "{what}");
            // The records, and none of COPC, which the filter leaves out of
            // both sides.
            let wkt = self.crs.is_some();
            let records = all_records(&written);
            assert!(records.iter().all(|r| r.user() != b"copc"), "{what}");
            assert_eq!(
                passed_through(&records, wkt),
                passed_through(&all_records(self.file), wkt),
                "{what}"
            );
        }
    }
}

/// Makes the first record of `user` one of somebody else, which is passed on.
fn a_foreign_record(bytes: &mut [u8], user: &[u8]) {
    let at = bytes.windows(user.len()).position(|w| w == user).unwrap();
    bytes[at..at + 16].copy_from_slice(b"somebody else's\0");
}

/// A COPC file with a GUID, a file source ID and synthetic return numbers,
/// which the files of the tests lack, and changed by `change` before that.
fn a_copc_file(name: &str, change: impl Fn(&mut Vec<u8>)) {
    let mut bytes = fs::read(golden::path(name)).unwrap();
    change(&mut bytes);
    bytes[4..6].copy_from_slice(&77u16.to_le_bytes());
    bytes[6] |= 0b1000;
    bytes[8..24].copy_from_slice(&[0xAB; 16]);
    let location = Location::Local("made.copc.laz".into());
    let copc = CopcFile::open(Arc::new(MemorySource::new(location, bytes))).unwrap();
    let file = copc.las();
    let selected = file.select(&Selection::all());
    let nodes = copc.nodes(&Query::default(), &selected).unwrap();
    let clouds: Vec<_> = nodes
        .iter()
        .map(|node| copc.read(node, &selected).unwrap())
        .filter(|cloud| !cloud.is_empty())
        .collect();
    let count: usize = clouds.iter().map(PointCloud::len).sum();
    assert_eq!(count as u64, file.point_count(), "{name}");
    Source {
        name,
        clouds,
        schema: file.schema(),
        crs: file.crs().unwrap(),
        header: file.cloud_header().unwrap(),
        file,
        single: true,
    }
    .is_the_same_written_and_read_again();
}

/// COPC files of PDAL, of lasR and of this repository, of point formats 6 to
/// 8, with a CRS or none, with extra bytes, up to five depths.
#[test]
fn copc_files_written_and_read_again() {
    let dataset = "tests/data/synthetic/pdrf6/dataset.copc.laz";
    a_copc_file(dataset, |_| {});
    for name in [
        "pages",
        "small",
        "coarse",
        "lasr",
        "pdal-pdrf7",
        "pdal-pdrf8",
        "pdal-extra",
    ] {
        a_copc_file(&format!("tests/golden/copc/made/{name}.copc.laz"), |_| {});
    }
    // None of them holds a record that is passed on: here the WKT is one of
    // somebody else.
    a_copc_file(dataset, |bytes| {
        a_foreign_record(bytes, b"LASF_Projection\0");
        let source = MemorySource::new(Location::Local("a.laz".into()), bytes.clone());
        let file = LasFile::open(Arc::new(source)).unwrap();
        assert_eq!(passed_through(&all_records(&file), false).len(), 1);
    });
}

/// An EPT dataset, of which `passed` records of the probe tile are passed on.
fn an_ept_dataset(name: &str, directory: &Path, passed: usize) {
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    let location = Location::Local(directory.join("ept.json"));
    let ept = EptDataset::open(&sources, &location, MissingUnits::Fail).unwrap();
    let nodes = ept.nodes(&sources, &EptQuery::default()).unwrap();
    let mut tiles: Vec<_> = ept
        .tiles(&sources, &nodes)
        .unwrap()
        .map(|fetched| {
            let tile = fetched.unwrap().open().unwrap().unwrap();
            let cloud = tile.read_whole(&Selection::all()).unwrap().unwrap();
            (tile.node().key(), cloud)
        })
        .collect();
    tiles.sort_by_key(|(key, _)| *key);
    assert!(tiles.len() > 1, "{name}");
    let clouds: Vec<_> = tiles.into_iter().map(|(_, cloud)| cloud).collect();
    let count: usize = clouds.iter().map(PointCloud::len).sum();
    assert_eq!(Some(count as u64), ept.info().point_count(), "{name}");
    let probe = ept.probe().1;
    let records = passed_through(&all_records(probe), ept.crs().is_some());
    assert_eq!(records.len(), passed, "{name}");
    Source {
        name,
        clouds,
        schema: ept.schema(),
        crs: ept.crs().cloned(),
        header: ept.cloud_header().unwrap(),
        file: probe,
        single: false,
    }
    .is_the_same_written_and_read_again();
}

/// EPT datasets, whose CRS `ept.json` gives and whose tiles make one file.
#[test]
fn ept_datasets_written_and_read_again() {
    let dataset = "tests/data/synthetic/pdrf6/ept";
    for name in [dataset, "tests/data/lasr/ept-test-multi"] {
        an_ept_dataset(name, &golden::path(name), 0);
    }
    // No tile of them holds a record that is passed on: here the probe tile,
    // and no other, has one of somebody else.
    let copy = crate::scratch::fresh_dir(env!("CARGO_TARGET_TMPDIR"), "io-written-ept");
    for part in ["", "ept-data", "ept-hierarchy"] {
        fs::create_dir_all(copy.join(part)).unwrap();
        for entry in fs::read_dir(golden::path(dataset).join(part)).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                let to = copy.join(part).join(path.file_name().unwrap());
                fs::write(to, fs::read(&path).unwrap()).unwrap();
            }
        }
    }
    let probe = copy.join("ept-data/0-0-0-0.laz");
    let mut bytes = fs::read(&probe).unwrap();
    a_foreign_record(&mut bytes, b"liblas\0");
    fs::write(&probe, bytes).unwrap();
    an_ept_dataset("a foreign record", &copy, 1);
    let _ = fs::remove_dir_all(&copy);
}
