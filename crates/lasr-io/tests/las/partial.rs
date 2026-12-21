//! Partial reads (the read unit of an uncompressed file is a range of
//! records): any range gives the same points as the whole file; a selection
//! gives the same values as the full read for its attributes; many threads
//! read ranges of one file at once. And what opening costs: one read for a
//! header and records that fit in the first 64 KiB, more only when someone
//! asks for the extended records (IO-23, IO-33).

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use lasr_core::cloud::PointCloud;
use lasr_core::column::Column;
use lasr_core::schema::AttributeId;
use lasr_io::las::{HEADER_READ, LasFile, Selection};
use lasr_io::{ByteSource, Error, LocalFile, Location, MemorySource};

use super::{bytes, golden, open, read_all};

/// The values of the points `range` of a column.
fn slice(column: &Column, range: Range<usize>) -> Vec<u8> {
    let width = column.storage().size();
    column.as_bytes()[range.start * width..range.end * width].to_vec()
}

/// Whether `part` holds the points `range` of `whole`, attribute by
/// attribute and flag by flag, for the attributes and flags of `part`.
fn same_points(part: &PointCloud, whole: &PointCloud, range: Range<usize>) {
    assert_eq!(part.len(), range.len());
    for (i, attribute) in part.schema().attributes().iter().enumerate() {
        let AttributeId::Column(j) = whole.schema().find(attribute.name()).unwrap() else {
            panic!("{} is a column", attribute.name())
        };
        assert_eq!(&whole.schema().attributes()[j], attribute);
        assert_eq!(
            part.columns()[i].as_bytes(),
            slice(&whole.columns()[j], range.clone()),
            "{} of {range:?}",
            attribute.name()
        );
    }
    for flag in part.schema().flags() {
        let expected: Vec<bool> = whole.flags()[range.clone()]
            .iter()
            .map(|&f| flag.is_set(f))
            .collect();
        let actual: Vec<bool> = part.flags().iter().map(|&f| flag.is_set(f)).collect();
        assert_eq!(actual, expected, "{} of {range:?}", flag.name());
    }
}

const FILES: [&str; 4] = [
    "synthetic/pdrf6/dataset.las",
    "synthetic/extrabytes/all_types.las",
    "synthetic/formats/las1.3_pdrf5.las",
    "lasr/Example.las",
];

#[test]
fn any_range_gives_the_points_of_the_whole_file() {
    for file in FILES {
        let f = open(file);
        let whole = read_all(&f);
        let n = f.point_count() as usize;
        let mut ranges = vec![0..0, 0..1, n - 1..n, 0..n, n / 3..2 * n / 3];
        let step = (n / 37).max(1);
        for start in (0..n).step_by(step) {
            for len in [1, 2, 7, step, 3 * step] {
                ranges.push(start..(start + len).min(n));
            }
        }
        for range in ranges {
            let r = range.start as u64..range.end as u64;
            let part = f.read(r, &Selection::all()).unwrap();
            assert_eq!(part.schema(), whole.schema());
            same_points(&part, &whole, range);
        }
        // Batches that cover the file, as the engine forms them, give the
        // file.
        let batches: Vec<PointCloud> = (0..n)
            .step_by(1000)
            .map(|s| {
                f.read(s as u64..(s + 1000).min(n) as u64, &Selection::all())
                    .unwrap()
            })
            .collect();
        assert_eq!(batches.iter().map(PointCloud::len).sum::<usize>(), n);
    }
}

#[test]
fn a_selection_gives_the_values_of_the_full_read() {
    for file in FILES {
        let f = open(file);
        let whole = read_all(&f);
        let n = whole.len();
        let names: Vec<String> = f
            .schema()
            .attributes()
            .iter()
            .map(|a| a.name().to_owned())
            .chain(f.schema().flags().map(|flag| flag.name().to_owned()))
            .collect();
        // Each attribute alone, every other one, none, and names the file
        // does not have.
        let mut selections: Vec<Vec<String>> = names.iter().map(|n| vec![n.clone()]).collect();
        selections.push(names.iter().step_by(2).cloned().collect());
        selections.push(vec![]);
        selections.push(vec!["NoSuchAttribute".into(), "intensity".into()]);
        for names in selections {
            let selection = Selection::of(names.iter().cloned());
            let part = f.read(0..n as u64, &selection).unwrap();
            assert_eq!(part.schema(), &f.selected_schema(&selection));
            // X, Y and Z always; nothing that was not asked for.
            let got: Vec<&str> = part
                .schema()
                .attributes()
                .iter()
                .map(|a| a.name())
                .collect();
            assert_eq!(&got[..3], ["X", "Y", "Z"]);
            for name in &got[3..] {
                assert!(names.iter().any(|n| n == name), "{file}: {name}");
            }
            for flag in part.schema().flags() {
                assert!(names.iter().any(|n| n == flag.name()));
            }
            // Flags not asked for are not set.
            let mask: u8 = part.schema().flags().map(|f| f.mask()).sum();
            assert!(part.flags().iter().all(|&f| f & !mask == 0), "{file}");
            same_points(&part, &whole, 0..n);
        }
    }
}

#[test]
fn many_threads_read_ranges_of_one_file_at_once() {
    let path = golden::path("tests/data/synthetic/pdrf6/dataset.las");
    let f = Arc::new(LasFile::open(Arc::new(LocalFile::open(path).unwrap())).unwrap());
    let whole = Arc::new(read_all(&f));
    let n = f.point_count();
    let threads: Vec<_> = (0..8u64)
        .map(|t| {
            let f = Arc::clone(&f);
            let whole = Arc::clone(&whole);
            std::thread::spawn(move || {
                for i in 0..40u64 {
                    let start = (t * 977 + i * 389) % n;
                    let end = (start + 1 + (i * 131 + t * 17) % 700).min(n);
                    let selection = if i % 2 == 0 {
                        Selection::all()
                    } else {
                        Selection::of(["gpstime", "Classification", "Overlap"])
                    };
                    let part = f.read(start..end, &selection).unwrap();
                    same_points(&part, &whole, start as usize..end as usize);
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
}

/// A source that counts its reads and records their ranges.
#[derive(Debug)]
struct Counting {
    inner: MemorySource,
    reads: AtomicUsize,
    ranges: Mutex<Vec<Range<u64>>>,
}

impl Counting {
    fn new(name: &str, data: Vec<u8>) -> Arc<Self> {
        Arc::new(Self {
            inner: MemorySource::new(Location::Local(name.into()), data),
            reads: AtomicUsize::new(0),
            ranges: Mutex::new(Vec::new()),
        })
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl ByteSource for Counting {
    fn location(&self) -> &Location {
        self.inner.location()
    }
    fn length(&self) -> Option<u64> {
        self.inner.length()
    }
    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.ranges.lock().unwrap().push(range.clone());
        self.inner.read(range)
    }
    fn read_all(&self) -> Result<Vec<u8>, Error> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.read_all()
    }
}

#[test]
fn a_header_and_records_within_64_kib_cost_one_read() {
    // No extended records, or a WKT in an ordinary record: the CRS costs
    // nothing more.
    for file in [
        "synthetic/crs/geotiff_projected.las",
        "synthetic/crs/wkt_vlr.las",
        "synthetic/extrabytes/all_types.las",
        "lasr/extra_byte.las",
    ] {
        let source = Counting::new(file, bytes(file));
        let f = LasFile::open(source.clone()).unwrap();
        assert_eq!(source.reads(), 1, "{file}");
        assert_eq!(source.ranges.lock().unwrap()[0], 0..HEADER_READ);
        assert!(f.crs().unwrap().is_some() || file.contains("extra"));
        assert_eq!(source.reads(), 1, "{file}");
        // A range of points is one read.
        f.read(10..20, &Selection::all()).unwrap();
        assert_eq!(source.reads(), 2, "{file}");
    }
    // A WKT in an extended record: listing them is one read more, once.
    let file = "synthetic/crs/wkt_evlr_and_geotiff.las";
    let source = Counting::new(file, bytes(file));
    let f = LasFile::open(source.clone()).unwrap();
    assert_eq!(source.reads(), 1);
    assert_eq!(f.crs().unwrap().unwrap().info().code, Some(26917));
    assert_eq!(source.reads(), 2);
    let extended = f.extended_records().unwrap();
    assert_eq!(extended.len(), 1);
    assert!(extended[0].payload.bytes().is_some());
    f.crs().unwrap();
    assert_eq!(source.reads(), 2);
}

/// Records that run beyond the first 64 KiB: one read more, for all of them.
#[test]
fn records_beyond_64_kib_cost_one_read_more() {
    let mut data = bytes("synthetic/formats/las1.2_pdrf1.las");
    let header = usize::from(u16::from_le_bytes([data[94], data[95]]));
    // Two records of 40,000 bytes before the points.
    let mut records = Vec::new();
    for id in [1u16, 2] {
        records.extend(0u16.to_le_bytes());
        let mut user = [0u8; 16];
        user[..4].copy_from_slice(b"test");
        records.extend(user);
        records.extend(id.to_le_bytes());
        records.extend(40_000u16.to_le_bytes());
        records.extend([0u8; 32]);
        records.extend(vec![id as u8; 40_000]);
    }
    let vlrs = u32::from_le_bytes(data[100..104].try_into().unwrap());
    let offset = u32::from_le_bytes(data[96..100].try_into().unwrap());
    let at = offset as usize;
    data.splice(at..at, records.iter().copied());
    data[96..100].copy_from_slice(&(offset + records.len() as u32).to_le_bytes());
    data[100..104].copy_from_slice(&(vlrs + 2).to_le_bytes());
    assert!(header <= at);
    let source = Counting::new("big.las", data);
    let f = LasFile::open(source.clone()).unwrap();
    assert_eq!(source.reads(), 2);
    assert_eq!(f.records().len(), vlrs as usize + 2);
    let last = f.records().last().unwrap();
    assert!(last.is("test", 2));
    assert_eq!(last.payload.bytes(), Some(&[2u8; 40_000][..]));
    assert_eq!(read_all(&f).len(), 100);
}

/// An extended record whose payload is not read stays in the file, where a
/// writer reads it; the header fields for a writer list every record.
#[test]
fn payloads_left_in_the_file_are_where_they_say() {
    let file = "synthetic/crs/wkt_evlr_and_geotiff.las";
    let mut data = bytes(file);
    // Rename the extended record so that its payload is not read.
    let start = u64::from_le_bytes(data[235..243].try_into().unwrap()) as usize;
    data[start + 2..start + 18].copy_from_slice(b"other\0\0\0\0\0\0\0\0\0\0\0");
    let f = lasr_io::las::LasFile::open(Arc::new(MemorySource::new(
        Location::Local("other.las".into()),
        data.clone(),
    )))
    .unwrap();
    let record = &f.extended_records().unwrap()[0];
    let lasr_core::record::Payload::Unread { offset, length } = record.payload else {
        panic!("{:?}", record.payload)
    };
    let bytes = f.source().read(offset..offset + length).unwrap();
    assert_eq!(bytes, data[start + 60..start + 60 + length as usize]);
    assert!(bytes.starts_with(b"PROJCS[\"NAD83 / UTM zone 17N\""));
    let header = f.cloud_header().unwrap();
    assert_eq!(header.records.len(), f.records().len() + 1);
    assert_eq!(header.records.last(), Some(record));
    assert_eq!(header.creation_year, 2026);
    // The keys are the CRS now.
    assert_eq!(f.crs().unwrap().unwrap().info().code, Some(32617));
}

/// Through the local test server: a remote file whose header and records
/// fit in 64 KiB is opened with one request (P1-9: a thousand headers, one
/// request each), its CRS read from an ordinary record with none more.
#[cfg(feature = "remote")]
#[test]
fn a_remote_header_is_one_request() {
    use super::test_server::TestServer;
    use lasr_io::{ByteSources, Environment, HttpSettings};

    let server = TestServer::start();
    server.serve_dir(golden::path("tests/data"));
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    for (file, code, requests) in [
        ("synthetic/crs/wkt_vlr.las", 26917, 1),
        ("synthetic/crs/geotiff_projected.las", 26917, 1),
        ("synthetic/crs/wkt_evlr.las", 26917, 2),
    ] {
        let before = server.seen().len();
        let location = Location::parse(&server.url(&format!("/{file}?token=abc"))).unwrap();
        let f = LasFile::open(sources.open(&location).unwrap()).unwrap();
        assert_eq!(f.point_count(), 50);
        assert_eq!(f.crs().unwrap().unwrap().info().code, Some(code));
        let seen = server.seen();
        assert_eq!(seen.len() - before, requests, "{file}");
        assert!(
            seen[before]
                .header("range")
                .unwrap()
                .starts_with("bytes=0-65535")
        );
        // The query string goes with every request (IO-3).
        assert!(
            seen[before..]
                .iter()
                .all(|s| s.target.ends_with("?token=abc"))
        );
        let cloud = f.read(0..50, &Selection::all()).unwrap();
        assert_eq!(cloud, read_all(&super::open(file)));
    }
}

/// Extended records beyond the window of 64 KiB read with their headers: a
/// record of 100,000 bytes left in the file, then a WKT record of 70,000
/// bytes, whose header and payload each cost one read more.
#[test]
fn extended_records_beyond_one_window() {
    let file = "synthetic/crs/wkt_evlr.las";
    let mut data = bytes(file);
    let start = u64::from_le_bytes(data[235..243].try_into().unwrap()) as usize;
    let wkt = data[start + 60..].to_vec();
    data.truncate(start);
    let evlr = |user: &[u8], id: u16, payload: &[u8]| {
        let mut out = 0u16.to_le_bytes().to_vec();
        let mut u = [0u8; 16];
        u[..user.len()].copy_from_slice(user);
        out.extend(u);
        out.extend(id.to_le_bytes());
        out.extend((payload.len() as u64).to_le_bytes());
        out.extend([0u8; 32]);
        out.extend(payload);
        out
    };
    data.extend(evlr(b"big", 7, &vec![9u8; 100_000]));
    let mut long = wkt.clone();
    long.extend(vec![0u8; 70_000 - wkt.len()]);
    data.extend(evlr(b"LASF_Projection", 2112, &long));
    data[243..247].copy_from_slice(&2u32.to_le_bytes());
    let source = Counting::new("windows.las", data);
    let f = LasFile::open(source.clone()).unwrap();
    assert_eq!(source.reads(), 1);
    assert_eq!(f.crs().unwrap().unwrap().info().code, Some(26917));
    // The window at the first record, one at the second, its payload.
    assert_eq!(source.reads(), 4);
    let records = f.extended_records().unwrap();
    assert!(matches!(
        records[0].payload,
        lasr_core::record::Payload::Unread {
            length: 100_000,
            ..
        }
    ));
    assert_eq!(records[1].payload.len(), 70_000);
    assert_eq!(read_all(&f).len(), 50);
}
