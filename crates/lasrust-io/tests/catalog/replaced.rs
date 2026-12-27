//! A remote file that another took the place of since its header was read (IO-1,
//! D219), told by its length, or by its `ETag` and `Last-Modified` and its first
//! bytes: what is an error, what goes on, and what each costs in requests.

use std::ops::Range;
use std::sync::Arc;

use lasrust_io::copc::{CopcFile, Query};
use lasrust_io::las::{LasFile, Selection};
use lasrust_io::{
    Asked, Batch, BatchRead, ByteSource, ByteSources, Catalog, Error, Location, ReadKind, Units,
};

use super::remote::{KEYS, bytes, locations, long_las, requests, s3_sources, sources};
use super::test_server::{Fault, TestServer};

/// Headers of an answer.
type Headers<'a> = &'a [(&'a str, &'a str)];

const PATH: &str = "/bucket/a.las";
const COPC: &str = "synthetic/pdrf6/dataset.copc.laz";

/// `PATH` as the server has it, and its catalog.
struct Served {
    sources: ByteSources,
    catalog: Catalog,
    /// The requests seen once the catalog was made.
    before: usize,
    /// Dropped last, once nothing holds a connection to it.
    server: TestServer,
}

impl Served {
    /// `file` with these headers, read over HTTP with at most `ceiling` requests
    /// in flight.
    fn new(file: Vec<u8>, headers: Headers<'_>, ceiling: usize) -> Self {
        let server = TestServer::start();
        let input = locations(&server, &[PATH.into()]);
        Self::with(server, sources(ceiling), &input, file, headers)
    }

    /// The same as an object of S3.
    fn on_s3(file: Vec<u8>, headers: Headers<'_>) -> Self {
        let server = TestServer::start();
        let input = [Location::parse("s3://bucket/a.las").unwrap()];
        let sources = s3_sources(&server);
        Self::with(server, sources, &input, file, headers)
    }

    fn with(
        server: TestServer,
        sources: ByteSources,
        input: &[Location],
        file: Vec<u8>,
        headers: Headers<'_>,
    ) -> Self {
        server.put(PATH, file);
        server.describe_as(PATH, headers);
        let catalog = Catalog::build(input, &sources).unwrap();
        let before = server.seen().len();
        Self {
            server,
            sources,
            catalog,
            before,
        }
    }

    fn replace(&self, file: Vec<u8>, headers: Headers<'_>) {
        self.server.put(PATH, file);
        self.server.describe_as(PATH, headers);
    }

    fn open(&self) -> LasFile {
        self.catalog.open(0, &self.sources).unwrap()
    }

    /// The ranges asked for since the catalog was made.
    fn asked(&self) -> Vec<String> {
        let ranges = self.server.seen().split_off(self.before);
        (ranges.iter())
            .map(|seen| {
                seen.header("range")
                    .unwrap_or("whole")
                    .replace("bytes=", "")
            })
            .collect()
    }
}

/// Points far behind the first 64 KiB.
fn read(file: &LasFile) -> Result<usize, Error> {
    let end = file.point_count();
    let points = file.read(end - 50..end, &file.select(&Selection::all()));
    points.map(|points| points.len())
}

/// Other first bytes, the same length: the day of the year in the header.
pub(super) fn other(mut file: Vec<u8>) -> Vec<u8> {
    file[90] ^= 1;
    file
}

pub(super) fn is_changed(error: &Error) {
    assert!(error.concerns_run(), "{error}");
    let text = error.to_string();
    assert!(
        text.contains("the object changed while it was read"),
        "{text}"
    );
}

const OLD: Headers<'static> = &[
    ("ETag", "\"old\""),
    ("Last-Modified", "Wed, 23 Dec 2026 10:00:00 GMT"),
];
const NEW: Headers<'static> = &[
    ("ETag", "\"new\""),
    ("Last-Modified", "Thu, 24 Dec 2026 10:00:00 GMT"),
];

/// A file that did not change costs what it did: one request for its points.
#[test]
fn a_file_that_did_not_change_costs_no_request_more() {
    for headers in [&[][..], OLD, &OLD[..1], &OLD[1..], &[("ETag", "W/\"a\"")]] {
        let served = Served::new(long_las(KEYS), headers, 8);
        assert_eq!(read(&served.open()).unwrap(), 50);
        assert_eq!(served.asked().len(), 1, "{headers:?}");
        assert_eq!(requests(&served.sources), (1, 1));
    }
}

/// Another file of the same length: its first answer for the points costs one
/// request for the header, after which nothing more is read of it.
#[test]
fn another_file_is_an_error() {
    let long = || long_las(KEYS);
    let made: [fn(Vec<u8>, Headers<'_>) -> Served; 3] = [
        |file, headers| Served::new(file, headers, 8),
        // The header is read again in the place of the points.
        |file, headers| Served::new(file, headers, 1),
        Served::on_s3,
    ];
    for make in made {
        for (then, now) in [
            (OLD, NEW),
            // One of the two is enough, and so is one that both answers have.
            (&OLD[..1], &NEW[..1]),
            (&OLD[1..], &NEW[1..]),
            (OLD, &NEW[1..]),
            (&[OLD[0], NEW[1]], NEW),
            // A weak tag that stays, and a date that does not.
            (
                &[("ETag", "W/\"a\""), OLD[1]],
                &[("ETag", "W/\"a\""), NEW[1]],
            ),
            // A weak tag of another text.
            (&[("ETag", "W/\"old\"")], &[("ETag", "W/\"new\"")]),
        ] {
            let served = make(long(), then);
            served.replace(other(long()), now);
            let file = served.open();
            is_changed(&read(&file).unwrap_err());
            let asked = served.asked();
            assert_eq!(asked.len(), 2, "{asked:?}");
            assert_eq!(asked[1], "0-65535");
            assert_eq!(requests(&served.sources), (2, 1));
            // Known by now.
            is_changed(&read(&file).unwrap_err());
            assert_eq!(requests(&served.sources), (2, 2));
        }
    }
}

/// The same file under another tag, as servers behind a balancer give it: one
/// request for each tag, and no word.
#[test]
fn the_same_file_under_another_tag_goes_on() {
    for served in [
        Served::new(long_las(KEYS), OLD, 1),
        Served::on_s3(long_las(KEYS), OLD),
    ] {
        let file = served.open();
        for (tag, checks) in [("\"b\"", 1), ("\"b\"", 1), ("\"c\"", 2), ("\"old\"", 2)] {
            served.replace(long_las(KEYS), &[("ETag", tag)]);
            assert_eq!(read(&file).unwrap(), 50);
            let metadata = requests(&served.sources).0;
            assert_eq!(metadata, 1 + checks, "{tag}");
        }
        assert_eq!(served.catalog.warnings(), []);
    }
}

/// A server that says neither, or that says the same of both, is believed: the
/// points are read with the old header.
#[test]
fn a_server_that_says_nothing_is_not_doubted() {
    for (then, now) in [
        (&[][..], &[][..]),
        (&[], NEW),
        (OLD, &[]),
        (OLD, OLD),
        // A strong tag promises the bytes, whatever the date.
        (&[NEW[0], OLD[1]], NEW),
        (&OLD[..1], &NEW[1..]),
        (&[("ETag", "W/\"a\"")], &[("ETag", "\"a\"")]),
        (&[("ETag", "")], &[("ETag", "\"a\"")]),
    ] {
        let served = Served::new(long_las(KEYS), then, 8);
        served.replace(other(long_las(KEYS)), now);
        assert_eq!(read(&served.open()).unwrap(), 50);
        assert_eq!(served.asked().len(), 1);
    }
}

/// A file that is replaced between two answers for its points.
#[test]
fn a_file_replaced_between_two_reads_of_points() {
    let served = Served::new(long_las(KEYS), OLD, 8);
    let file = served.open();
    assert_eq!(read(&file).unwrap(), 50);
    served.replace(other(long_las(KEYS)), NEW);
    is_changed(&read(&file).unwrap_err());
    // The old one again, as from a balancer whose servers are not all updated.
    served.replace(long_las(KEYS), OLD);
    assert_eq!(read(&file).unwrap(), 50);
}

/// A header that the catalog did not keep, since it is long, is read again
/// when the file is opened: another one is an error of that, for no request.
#[test]
fn a_header_that_was_not_kept_is_compared() {
    let mut long = long_las(KEYS);
    let points = u32::from_le_bytes(long[96..100].try_into().unwrap());
    let mut record = vec![0u8; 54 + 40_000];
    record[2..6].copy_from_slice(b"test");
    record[20..22].copy_from_slice(&40_000u16.to_le_bytes());
    let at = usize::from(u16::from_le_bytes([long[94], long[95]]));
    long[96..100].copy_from_slice(&(points + 40_054).to_le_bytes());
    let count = u32::from_le_bytes(long[100..104].try_into().unwrap()) + 1;
    long[100..104].copy_from_slice(&count.to_le_bytes());
    long.splice(at..at, record);

    let mut longer = long.clone();
    longer.push(0);
    for changed in [other(long.clone()), longer] {
        let served = Served::new(long.clone(), OLD, 8);
        served.replace(changed, NEW);
        let error = served.catalog.open(0, &served.sources).unwrap_err();
        is_changed(&error);
        assert_eq!(served.asked(), ["0-65535"]);
    }
    let served = Served::new(long.clone(), OLD, 8);
    served.replace(long, NEW);
    assert_eq!(read(&served.open()).unwrap(), 50);
    assert_eq!(served.asked().len(), 2);
}

/// Many answers of another version at once have the header read once.
#[test]
fn answers_that_come_together_have_the_header_read_once() {
    for is_same in [true, false] {
        let file = long_las(KEYS);
        let served = Served::new(file.clone(), OLD, 32);
        served.replace(if is_same { file } else { other(file) }, NEW);
        served.server.faults(PATH, vec![Fault::Hold(8); 8]);
        let opened = served.open();
        let source = opened.source();
        // One each: they lie farther from each other than are merged.
        let units: Vec<BatchRead> = (0..8)
            .map(|_| BatchRead::range(Arc::clone(source), 70_000..70_100, ReadKind::Points))
            .collect();
        let batches: Vec<Batch> = units.into_iter().map(|unit| Batch::new([unit])).collect();
        for mut batch in batches {
            let (_, read) = batch.next().unwrap();
            match read {
                Ok(bytes) => assert!(is_same && bytes.len() == 100),
                Err(error) => {
                    assert!(!is_same, "{error}");
                    is_changed(&error);
                }
            }
        }
        assert_eq!(requests(&served.sources), (2, 8));
    }
}

/// A header that cannot be read again: a server in trouble is asked again, with
/// the points; any other refusal ends the run, and leaves no unit out.
#[test]
fn a_header_that_cannot_be_read_again() {
    let served = Served::new(long_las(KEYS), OLD, 1);
    served.replace(long_las(KEYS), NEW);
    let faults = [Fault::Pass, Fault::Status(503)];
    served.server.faults(PATH, faults);
    assert_eq!(read(&served.open()).unwrap(), 50);
    assert_eq!(requests(&served.sources), (3, 2));

    for status in [404, 403, 416] {
        let served = Served::new(long_las(KEYS), OLD, 1);
        served.replace(long_las(KEYS), NEW);
        served
            .server
            .faults(PATH, [Fault::Pass, Fault::Status(status)]);
        let error = read(&served.open()).unwrap_err();
        assert!(error.concerns_run(), "{error}");
        let text = error.to_string();
        assert!(
            text.contains("the start of the object was read again"),
            "{text}"
        );
        assert_eq!(served.asked().len(), 2);
    }
}

/// A COPC file: the first answer after the header is that of its hierarchy,
/// also with missing pages allowed.
#[test]
fn a_copc_file_is_told_by_its_hierarchy() {
    // Its hierarchy lies behind what the header is read with.
    let query = |served: &Served, allow_missing| {
        let file = CopcFile::new(served.open())?;
        let selected = file.las().select(&Selection::all());
        let nodes = if allow_missing {
            file.nodes_but_missing(&Query::default(), &selected)?.0
        } else {
            file.nodes(&Query::default(), &selected)?
        };
        file.read(&nodes[0], &selected).map(|points| points.len())
    };
    for missing in [false, true] {
        let served = Served::new(bytes(COPC), OLD, 8);
        assert!(query(&served, missing).unwrap() > 0);
        let asked = served.asked();
        served.replace(other(bytes(COPC)), NEW);
        is_changed(&query(&served, missing).unwrap_err());
        let asked = served.asked().split_off(asked.len());
        assert_eq!(asked.len(), 2, "{asked:?}");
    }
}

/// Metadata kept of the older file (IO-11) serves a reader of that one, and
/// not one that knows the newer: it asks for its own, which takes the place.
#[test]
fn metadata_of_the_older_file_does_not_serve_the_newer() {
    let server = TestServer::start();
    let (old, new) = (long_las(KEYS), other(long_las(KEYS)));
    server.put(PATH, old.clone());
    server.describe_as(PATH, OLD);
    let sources = sources(8);
    let location = &locations(&server, &[PATH.into()])[0];
    let open = || sources.open(location).unwrap();
    let get = |source: &Arc<dyn ByteSource>, range: Range<u64>| source.read_metadata(range);
    let first = open();
    assert_eq!(get(&first, 0..1000).unwrap(), old[..1000]);
    assert_eq!(get(&first, 70_000..70_100).unwrap(), old[70_000..70_100]);
    server.put(PATH, new.clone());
    server.describe_as(PATH, NEW);
    // Read by point data, which is not kept: a source of the newer file.
    let second = open();
    assert_eq!(second.read(0..1000).unwrap(), new[..1000]);
    let asked = server.seen().len();
    assert_eq!(get(&second, 0..1000).unwrap(), new[..1000]);
    assert_eq!(get(&second, 0..1000).unwrap(), new[..1000]);
    assert_eq!(server.seen().len(), asked + 1);
    // The older one is served what is left of it, and is told of the newer.
    assert_eq!(get(&first, 70_000..70_100).unwrap(), old[70_000..70_100]);
    is_changed(&get(&first, 0..1000).unwrap_err());
    // One that knows nothing yet takes what is kept of either, as long as it is
    // of one version.
    let third = open();
    assert_eq!(get(&third, 0..100).unwrap(), new[..100]);
    assert_eq!(get(&third, 70_000..70_100).unwrap(), new[70_000..70_100]);
}

/// A tile that was dropped and is fetched again (IO-12) is compared with what
/// it was, for no request: it comes from its first byte.
#[test]
fn a_tile_fetched_again_is_the_same_tile() {
    for is_same in [true, false] {
        let server = TestServer::start();
        let tile = bytes("lasr/Example.laz");
        server.put("/tile.laz", tile.clone());
        server.describe_as("/tile.laz", OLD);
        let mut settings = sources(8).settings().clone();
        settings.scheduler.max_shared_bytes = 0;
        let sources = ByteSources::new(settings, lasrust_io::Environment::default());
        let location = Location::parse(&server.url("/tile.laz")).unwrap();
        let read = BatchRead {
            source: sources.open(&location).unwrap(),
            asked: Asked::Whole { most: 1 << 20 },
            kind: ReadKind::Points,
        };
        let units = Units::new(vec![read], vec![vec![0], vec![], vec![0]]);
        let get = |chunk| units.chunk(chunk).next().unwrap().1;
        assert_eq!(get(0).unwrap().into_vec(), tile);
        if !is_same {
            server.put("/tile.laz", other(tile.clone()));
        }
        server.describe_as("/tile.laz", NEW);
        match get(2) {
            Ok(bytes) => assert!(is_same && *bytes == tile),
            Err(error) => {
                assert!(!is_same, "{error}");
                is_changed(&error);
            }
        }
        assert_eq!(server.seen().len(), 2);
        assert_eq!(sources.counts().total.points.refetched, 1);
    }
}
