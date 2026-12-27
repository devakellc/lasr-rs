//! Partial reads (the read unit of an uncompressed file is a range of
//! records): any range gives the same points as the whole file; a selection
//! gives the same values as the full read for its attributes; many threads
//! read ranges of one file at once. And what opening costs: one read for a
//! header and records that fit in the first 64 KiB, more only when someone
//! asks for the extended records (IO-23, IO-33).

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use lasrust_core::cloud::PointCloud;
use lasrust_core::column::Column;
use lasrust_core::schema::AttributeId;
use lasrust_io::las::{HEADER_READ, LasFile, Selection};
use lasrust_io::{ByteSource, Error, LocalFile, Location, MemorySource};

use super::{bytes, golden, open, read_all};

/// The values of the points `range` of a column.
pub(super) fn slice(column: &Column, range: Range<usize>) -> Vec<u8> {
    let width = column.storage().size();
    column.as_bytes()[range.start * width..range.end * width].to_vec()
}

/// Whether `part` holds the points `range` of `whole`, attribute by
/// attribute and flag by flag, for the attributes and flags of `part`.
pub(super) fn same_points(part: &PointCloud, whole: &PointCloud, range: Range<usize>) {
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
        let all = f.select(&Selection::all());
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
            let part = f.read(r, &all).unwrap();
            assert_eq!(part.schema(), whole.schema());
            same_points(&part, &whole, range);
        }
        // Batches that cover the file, as the engine forms them, give the
        // file.
        let batches: Vec<PointCloud> = (0..n)
            .step_by(1000)
            .map(|s| f.read(s as u64..(s + 1000).min(n) as u64, &all).unwrap())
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
            let selected = f.select(&selection);
            let part = f.read(0..n as u64, &selected).unwrap();
            assert_eq!(part.schema(), selected.schema());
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
                    let part = f.read(start..end, &f.select(&selection)).unwrap();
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
pub(super) struct Counting {
    inner: MemorySource,
    reads: AtomicUsize,
    ranges: Mutex<Vec<Range<u64>>>,
}

impl Counting {
    pub(super) fn new(name: &str, data: Vec<u8>) -> Arc<Self> {
        Arc::new(Self {
            inner: MemorySource::new(Location::local(name), data),
            reads: AtomicUsize::new(0),
            ranges: Mutex::new(Vec::new()),
        })
    }

    pub(super) fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    /// The ranges read since the last call.
    pub(super) fn clear(&self) -> Vec<Range<u64>> {
        std::mem::take(&mut self.ranges.lock().unwrap())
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
    fn read_all(&self, most: u64) -> Result<Vec<u8>, Error> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.read_all(most)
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
        f.read(10..20, &f.select(&Selection::all())).unwrap();
        assert_eq!(source.reads(), 2, "{file}");
    }
    // A WKT in an extended record of a file that the first read brought
    // whole: listing them costs no read.
    let file = "synthetic/crs/wkt_evlr_and_geotiff.las";
    let source = Counting::new(file, bytes(file));
    let f = LasFile::open(source.clone()).unwrap();
    assert_eq!(f.crs().unwrap().unwrap().info().code, Some(26917));
    let extended = f.extended_records().unwrap();
    assert_eq!(extended.len(), 1);
    assert!(extended[0].payload.bytes().is_some());
    assert_eq!(source.reads(), 1);
    // Beyond the first 64 KiB: one read more, once.
    let source = Counting::new("big_evlr.las", big_evlr_file());
    let f = LasFile::open(source.clone()).unwrap();
    assert_eq!(f.point_count(), 2_500);
    assert_eq!(source.reads(), 1);
    assert_eq!(f.crs().unwrap().unwrap().info().code, Some(26917));
    assert_eq!(source.reads(), 2);
    f.crs().unwrap();
    f.extended_records().unwrap();
    assert_eq!(source.reads(), 2);
}

/// `crs/wkt_evlr.las` with its 50 points written 50 times, so that its
/// extended record, a WKT of 26917, lies beyond the first 64 KiB.
fn big_evlr_file() -> Vec<u8> {
    let data = bytes("synthetic/crs/wkt_evlr.las");
    let at = u32::from_le_bytes(data[96..100].try_into().unwrap()) as usize;
    let start = u64::from_le_bytes(data[235..243].try_into().unwrap()) as usize;
    let mut out = data[..at].to_vec();
    for _ in 0..50 {
        out.extend(&data[at..start]);
    }
    let evlr_at = out.len() as u64;
    out.extend(&data[start..]);
    out[107..111].copy_from_slice(&2_500u32.to_le_bytes());
    out[235..243].copy_from_slice(&evlr_at.to_le_bytes());
    out[247..255].copy_from_slice(&2_500u64.to_le_bytes());
    assert!(evlr_at > HEADER_READ);
    out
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
    let f = lasrust_io::las::LasFile::open(Arc::new(MemorySource::new(
        Location::local("other.las"),
        data.clone(),
    )))
    .unwrap();
    let record = &f.extended_records().unwrap()[0];
    let lasrust_core::record::Payload::Unread { offset, length } = record.payload else {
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
    use lasrust_io::{ByteSources, Environment, HttpSettings};

    let server = TestServer::start();
    server.serve_dir(golden::path("tests/data"));
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    server.put("/big_evlr.las", big_evlr_file());
    // A WKT in an extended record costs one request more when it lies
    // beyond the first 64 KiB, none when the first brought the whole file.
    for (file, points, code, requests) in [
        ("synthetic/crs/wkt_vlr.las", 50, 26917, 1),
        ("synthetic/crs/geotiff_projected.las", 50, 26917, 1),
        ("synthetic/crs/wkt_evlr.las", 50, 26917, 1),
        ("big_evlr.las", 2_500, 26917, 2),
    ] {
        let before = server.seen().len();
        let location = Location::parse(&server.url(&format!("/{file}?token=abc"))).unwrap();
        let f = LasFile::open(sources.open(&location).unwrap()).unwrap();
        assert_eq!(f.point_count(), points);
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
        // The first 50 points of the large file are those of `wkt_evlr.las`.
        let cloud = f.read(0..50, &f.select(&Selection::all())).unwrap();
        let reference = file
            .strip_prefix("big_")
            .map_or(file, |_| "synthetic/crs/wkt_evlr.las");
        assert_eq!(cloud, read_all(&super::open(reference)));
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
        lasrust_core::record::Payload::Unread {
            length: 100_000,
            ..
        }
    ));
    assert_eq!(records[1].payload.len(), 70_000);
    assert_eq!(read_all(&f).len(), 50);
}

/// A source whose length is not known, as a remote object served without
/// one (IO-15): extended records within 64 KiB of the end of the file are
/// listed from a short window, at open for extra-bytes descriptors and
/// later for a WKT.
#[test]
fn extended_records_of_a_source_without_length() {
    use super::open_unsized;
    let f = open_unsized("wkt_evlr.las", bytes("synthetic/crs/wkt_evlr.las")).unwrap();
    assert_eq!(f.crs().unwrap().unwrap().info().code, Some(26917));
    assert_eq!(read_all(&f).len(), 50);
    let f = open_unsized("big_evlr.las", big_evlr_file()).unwrap();
    assert_eq!(f.crs().unwrap().unwrap().info().code, Some(26917));
    // Descriptors in an extended record, read at open.
    let src = bytes("synthetic/formats/las1.4_pdrf6.las");
    let at = u32::from_le_bytes(src[96..100].try_into().unwrap()) as usize;
    let mut data = src[..at].to_vec();
    data[105..107].copy_from_slice(&32u16.to_le_bytes());
    for i in 0..100 {
        data.extend(&src[at + 30 * i..at + 30 * (i + 1)]);
        data.extend((7000 + i as u16).to_le_bytes());
    }
    let start = data.len() as u64;
    data.extend(0u16.to_le_bytes());
    data.extend(b"LASF_Spec\0\0\0\0\0\0\0");
    data.extend(4u16.to_le_bytes());
    data.extend(192u64.to_le_bytes());
    data.extend([0u8; 32]);
    let mut d = [0u8; 192];
    d[2] = 3;
    d[4..11].copy_from_slice(b"in_evlr");
    data.extend(d);
    data[235..243].copy_from_slice(&start.to_le_bytes());
    data[243..247].copy_from_slice(&1u32.to_le_bytes());
    let f = open_unsized("eb_evlr.las", data.clone()).unwrap();
    assert!(f.schema().find("in_evlr").is_some());
    // A count of extended records the file does not hold is still an
    // error when they are listed.
    data[243..247].copy_from_slice(&2u32.to_le_bytes());
    let e = open_unsized("eb_evlr.las", data).unwrap_err().to_string();
    assert!(e.contains("record 1 would start at byte"), "{e}");
}

/// A selection prepared for one file cannot read another, even one of the
/// same schema.
#[test]
fn a_selection_reads_only_the_file_it_was_prepared_for() {
    let a = open("synthetic/formats/las1.2_pdrf1.las");
    let b = open("synthetic/formats/las1.2_pdrf1.las");
    let selected = a.select(&Selection::all());
    let e = b.read(0..10, &selected).unwrap_err().to_string();
    assert!(
        e.contains("the selection was prepared for another file"),
        "{e}"
    );
    assert_eq!(a.read(0..10, &selected).unwrap().len(), 10);
}

/// A source without length whose extended record is cut within its header:
/// an error when they are listed, not a read beyond what came back.
#[test]
fn an_extended_record_cut_within_its_header() {
    let mut data = bytes("synthetic/crs/wkt_evlr.las");
    let start = u64::from_le_bytes(data[235..243].try_into().unwrap()) as usize;
    data.truncate(start + 10);
    let f = super::open_unsized("cut.las", data).unwrap();
    let e = f.crs().unwrap_err().to_string();
    assert!(
        e.contains(&format!(
            "record 0 would start at byte {start}, and the file ends at {}",
            start + 10
        )),
        "{e}"
    );
}

/// LAS 1.3 with waveform data inside the file, after the points (bit 1 of
/// the global encoding): the point data end where they start, so their
/// bytes are not taken for more records, and they do not count in the size
/// that decides a short record length (IO-24, D36).
#[test]
fn the_point_data_end_at_the_waveform_data() {
    let mut data = bytes("synthetic/formats/las1.3_pdrf4.las");
    let end = data.len() as u64;
    data.extend(vec![0xAB; 1_000]);
    let encoding = u16::from_le_bytes([data[6], data[7]]) | 0b10;
    data[6..8].copy_from_slice(&encoding.to_le_bytes());
    data[227..235].copy_from_slice(&end.to_le_bytes());
    let f = super::open_bytes("waveform.las", data.clone()).unwrap();
    assert!(f.warnings().is_empty(), "{:?}", f.warnings());
    assert_eq!(f.point_count(), 100);
    // A record length one byte short: the size of the point data fits the
    // 57 bytes of format 4.
    data[105..107].copy_from_slice(&56u16.to_le_bytes());
    let f = super::open_bytes("waveform56.las", data.clone()).unwrap();
    assert_eq!(f.record_length(), 57);
    assert_eq!(
        read_all(&f),
        read_all(&open("synthetic/formats/las1.3_pdrf4.las"))
    );
    // Without bit 1, the waveform data are not where the header says: the
    // point data run to the end of the file.
    let encoding = encoding & !0b10;
    data[6..8].copy_from_slice(&encoding.to_le_bytes());
    let e = super::open_bytes("external.las", data)
        .unwrap_err()
        .to_string();
    assert!(e.contains("the point data hold 6700 bytes"), "{e}");
}
