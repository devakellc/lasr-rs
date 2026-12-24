//! What a query of a remote COPC file costs, from the counters of the
//! scheduler (IO-13) and from what the test server saw: the header, the pages
//! that lead to the nodes, and those nodes, each once, and nothing else. No
//! test asserts on time.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use lasr_io::copc::{CopcFile, Node, Query, Region, VoxelKey};
use lasr_io::las::Selection;
use lasr_io::{ByteSources, Environment, Error, HostCounts, HttpSettings, Location, Units};

use super::test_server::{Fault, TestServer};
use super::{
    DATASET, Listing, Points, bytes, down_to, keys, made, open, open_bytes, rectangle, within,
};

/// A server that serves a file, and byte sources that merge the ranges of a
/// batch as a run does, or only those that touch, so that each request is a
/// node or a run of them.
struct Remote {
    sources: ByteSources,
    /// Declared last, so dropped last.
    server: TestServer,
}

/// The connections are closed before the server stops, whatever still holds
/// the sources: on Windows a server cannot stop while a client keeps one open,
/// and the scheduler's workers, which hold the client, end only some time
/// after the scheduler is dropped.
impl Drop for Remote {
    fn drop(&mut self) {
        self.sources.cancel();
    }
}

impl Remote {
    fn serve(path: &str, merge: bool) -> Self {
        let server = TestServer::start();
        server.put("/f.copc.laz", bytes(path));
        let mut settings = HttpSettings::default();
        settings.scheduler.backoff = Duration::from_millis(1);
        if !merge {
            settings.scheduler.merge_gap = 0;
        }
        let sources = ByteSources::new(settings, Environment::default());
        Self { sources, server }
    }

    fn open(&self) -> CopcFile {
        let location = Location::parse(&self.server.url("/f.copc.laz")).unwrap();
        CopcFile::open(self.sources.open(&location).unwrap()).unwrap()
    }

    fn counts(&self) -> HostCounts {
        self.sources.counts().total
    }

    /// The ranges the server was asked for since the first `after` requests.
    fn asked(&self, after: usize) -> Vec<Range<u64>> {
        let mut asked: Vec<_> = self.server.seen()[after..]
            .iter()
            .map(|seen| {
                let range = seen
                    .header("range")
                    .unwrap()
                    .strip_prefix("bytes=")
                    .unwrap();
                let (a, b) = range.split_once('-').unwrap();
                a.parse().unwrap()..b.parse::<u64>().unwrap() + 1
            })
            .collect();
        asked.sort_by_key(|r| r.start);
        asked
    }
}

fn key(depth: u32, x: u32, y: u32, z: u32) -> VoxelKey {
    VoxelKey { depth, x, y, z }
}

/// The points of nodes fetched in a batch, in the order of `nodes`.
fn fetch(file: &CopcFile, nodes: &[Node], region: Option<Region>) -> Points {
    let selected = file.las().select(&Selection::all());
    let mut clouds: Vec<_> = nodes.iter().map(|_| None).collect();
    for (i, read) in file.batch(nodes) {
        clouds[i] = Some(file.decode(&nodes[i], &read.unwrap(), &selected).unwrap());
    }
    Points::of(clouds.into_iter().map(Option::unwrap).collect(), region)
}

/// The runs of ranges that touch: what the scheduler merges at a gap of 0.
fn runs(ranges: impl IntoIterator<Item = Range<u64>>) -> Vec<Range<u64>> {
    let mut runs: Vec<Range<u64>> = Vec::new();
    for r in ranges {
        match runs.last_mut() {
            Some(last) if last.end == r.start => last.end = r.end,
            _ => runs.push(r),
        }
    }
    runs
}

/// The plan: a bounded query fetches only the nodes that touch it. A corner
/// of the file of five depths and 149 nodes: one request for the first
/// 64 KiB, which here is the whole file; the whole hierarchy, once (D83), 154
/// entries in five pages, the root page, then the two of the nodes above, then
/// the two below; and the bytes of the nodes that touch the corner.
#[test]
fn a_bounded_query_fetches_the_nodes_that_touch_it() {
    let remote = Remote::serve(&made("pages"), false);
    let file = remote.open();
    let opened = remote.counts();
    assert_eq!(opened.points.requests, 1);
    assert_eq!(opened.metadata.requests, 0);

    let region = rectangle([500_016.0, 4_400_021.0, 500_019.0, 4_400_023.0]);
    let nodes = file.list(&within(region)).unwrap();
    let listed = remote.counts();
    // The pages, by the pointers of the file.
    let data = bytes(&made("pages"));
    let page = |k: [i32; 4]| {
        let wanted: Vec<u8> = k.iter().flat_map(|v| v.to_le_bytes()).collect();
        let at = data
            .windows(32)
            .position(|w| w[..16] == wanted && w[28..] == (-1i32).to_le_bytes())
            .unwrap();
        let start = u64::from_le_bytes(data[at + 16..at + 24].try_into().unwrap());
        let size = u32::from_le_bytes(data[at + 24..at + 28].try_into().unwrap());
        start..start + u64::from(size)
    };
    let turn = |keys: [[i32; 4]; 2]| {
        let mut pages = keys.map(page).to_vec();
        pages.sort_by_key(|r| r.start);
        runs(pages)
    };
    let mut pages = vec![file.info().root_page()];
    pages.extend(turn([[1, 1, 0, 0], [2, 1, 1, 0]]));
    pages.extend(turn([[3, 4, 1, 0], [3, 5, 0, 0]]));
    pages.sort_by_key(|r| r.start);
    assert_eq!(remote.asked(1), pages);
    assert_eq!(listed.metadata.requests, pages.len() as u64);
    assert_eq!(listed.metadata.bytes, 154 * 32);

    // The nodes whose cube, from round edges, touches the corner: one or two
    // along X and Y at each depth, by a computation of the test's own.
    let whole = open(&made("pages"));
    let all = whole.list(&Query::default()).unwrap();
    let touching: Vec<_> = all
        .iter()
        .filter(|n| {
            let side = f64::from(64 >> n.key().depth);
            let west = 500_000.0 + side * f64::from(n.key().x);
            let south = 4_400_000.0 + side * f64::from(n.key().y);
            west <= 500_019.0
                && west + side >= 500_016.0
                && south <= 4_400_023.0
                && south + side >= 4_400_021.0
        })
        .map(|n| n.key().to_string())
        .collect();
    assert_eq!(keys(&nodes), touching);
    assert!(
        nodes.len() > 4 && nodes.len() < all.len() / 5,
        "{touching:?}"
    );

    let points = fetch(&file, &nodes, Some(region));
    let counts = remote.counts();
    let expected = runs(nodes.iter().map(Node::bytes));
    assert_eq!(remote.asked(1 + pages.len()), expected);
    let size: u64 = nodes.iter().map(|n| n.bytes().end - n.bytes().start).sum();
    assert_eq!(counts.points.requests - 1, expected.len() as u64);
    assert_eq!(counts.points.bytes - opened.points.bytes, size);
    assert_eq!(counts.metadata, listed.metadata);
    println!(
        "{} of {} nodes, {} points; hierarchy: {} requests, {} bytes; points: {} requests, {size} \
         bytes",
        nodes.len(),
        all.len(),
        points.len(),
        counts.metadata.requests,
        counts.metadata.bytes,
        expected.len(),
    );
    // Which is a small part of the file, and gives every point of the corner.
    assert!(size * 5 < file.las().source().length().unwrap());
    let reference = Points::read(&whole, &all, Some(region));
    assert_eq!(points.len(), 10);
    assert_eq!(points.sorted_records(), reference.sorted_records());
}

/// The hierarchy is read once, by the first query, however little that asks
/// for, and not when the file is opened; also when several threads ask first.
#[test]
fn the_hierarchy_is_read_whole_and_once() {
    let remote = Remote::serve(&made("pages"), true);
    let file = remote.open();
    assert_eq!(remote.counts().metadata.requests, 0);
    std::thread::scope(|scope| {
        for depth in 0..4 {
            let file = &file;
            scope.spawn(move || file.list(&down_to(depth)).unwrap());
        }
    });
    let read = remote.counts().metadata;
    // As a run merges ranges: a request for each depth of pages.
    assert_eq!((read.requests, read.bytes), (3, 154 * 32));
    assert_eq!(file.list(&Query::default()).unwrap().len(), 149);
    assert_eq!(keys(&file.list(&down_to(0)).unwrap()), ["0-0-0-0"]);
    assert_eq!(remote.counts().metadata, read);
}

/// With the settings of a run, the nodes of a small file come in one request
/// (IO-10), and the points are those of the file.
#[test]
fn nodes_that_lie_near_each_other_come_in_one_request() {
    let remote = Remote::serve(DATASET, true);
    let file = remote.open();
    let nodes = file.list(&Query::default()).unwrap();
    let points = fetch(&file, &nodes, None);
    let counts = remote.counts();
    assert_eq!((counts.metadata.requests, counts.points.requests), (1, 2));
    let local = open(DATASET);
    let expected = Points::read(&local, &nodes, None);
    assert_eq!(points.sorted_records(), expected.sorted_records());
}

/// A page that cannot be read (IO-17): an error, after which the next query
/// reads the hierarchy again, unless the caller allows missing units. Then the
/// nodes below it are left out of every query of the file, also once the page
/// could be read; a query that needs none of them is told of no page, the
/// report of the run of all; and how many points are in no page is known. The
/// root page is needed always.
#[test]
fn a_page_that_cannot_be_read_fails_the_query() {
    let remote = Remote::serve(&made("pages"), false);
    let file = remote.open();
    // The root page, then a request for each of the next two pages.
    let gone = |after: usize| {
        let mut faults = vec![Fault::Pass; after];
        faults.push(Fault::Status(404));
        remote.server.faults("/f.copc.laz", faults);
    };
    gone(1);
    let e = file.list(&down_to(1)).unwrap_err();
    assert!(e.is_not_found(), "{e}");
    assert_eq!(file.missing().0.count(), 0);

    // Of another run, which has kept no page (IO-11).
    let remote = Remote::serve(&made("pages"), true);
    let file = remote.open();
    remote
        .server
        .faults("/f.copc.laz", [Fault::Pass, Fault::Status(404)]);
    let (nodes, missing) = file.list_but_missing(&Query::default()).unwrap();
    // One request was to bring both pages.
    let names: Vec<_> = missing.named.iter().map(|m| m.key).collect();
    assert_eq!(names, [key(1, 1, 0, 0), key(2, 1, 1, 0)]);
    assert!(missing.named.iter().all(|m| m.error.is_not_found()));
    let below = |n: &Node| names.iter().any(|k| n.key().is_within(*k));
    assert!(nodes.len() > 1 && !nodes.iter().any(below));
    let held: u64 = nodes.iter().map(Node::point_count).sum();
    let (all, unlisted) = file.missing();
    assert_eq!((all.count(), unlisted), (2, 3002 - held));
    // The west below Y 4400016 needs neither page.
    let west = within(rectangle([500_016.0, 4_400_000.0, 500_031.0, 4_400_015.0]));
    let (some, none) = file.list_but_missing(&west).unwrap();
    assert!(!some.is_empty() && none.count() == 0);
    let (_, one) = file.list_but_missing(&down_to(1)).unwrap();
    assert_eq!(one.count(), 1);
    // The fault is over: the same answer to who allows it, and no request.
    let asked = remote.counts().metadata.requests;
    assert_eq!(file.list_but_missing(&Query::default()).unwrap().0, nodes);
    assert_eq!(remote.counts().metadata.requests, asked);
    // Who does not is refused, and the report stays: other queries were
    // answered without those pages (IO-36).
    for query in [Query::default(), west] {
        let e = file.list(&query).unwrap_err().to_string();
        assert!(e.contains("the page of the node 1-1-0-0"), "{e}");
        assert!(e.contains("answered without it"), "{e}");
    }
    assert_eq!(file.missing().0.count(), 2);
    assert_eq!(file.list_but_missing(&Query::default()).unwrap().0, nodes);
    assert_eq!(remote.counts().metadata.requests, asked);

    let other = Remote::serve(&made("pages"), false);
    let fresh = other.open();
    other.server.faults("/f.copc.laz", [Fault::Status(404)]);
    assert!(fresh.list_but_missing(&Query::default()).is_err());

    // Cancelled, a run has no missing pages, but an end: below a root page
    // that was read, and that the scheduler has kept.
    let root = fresh.info().root_page();
    fresh.las().source().read_metadata(root).unwrap();
    other.sources.cancel();
    let e = fresh.list_but_missing(&Query::default()).unwrap_err();
    assert!(matches!(e, Error::Cancelled { .. }), "{e}");
}

/// A node that cannot be read gives its own error and leaves the others.
#[test]
fn a_node_that_cannot_be_read_gives_its_own_error() {
    let remote = Remote::serve(&made("pages"), false);
    let file = remote.open();
    let all = file.list(&Query::default()).unwrap();
    // Three nodes that do not touch: three requests.
    let nodes = [all[0].clone(), all[2].clone(), all[4].clone()];
    remote.server.faults("/f.copc.laz", [Fault::Status(404)]);
    let reads: Vec<_> = file.batch(&nodes).collect();
    let failed: Vec<_> = reads.iter().filter(|(_, r)| r.is_err()).collect();
    assert_eq!((reads.len(), failed.len()), (3, 1));
}

/// Two nodes with each other's bytes end the run for a remote file as for a
/// local one (D161), whatever the order.
#[test]
fn swapped_nodes_end_the_run_of_a_remote_file() {
    let remote = Remote::serve(&made("damaged/nodes-swapped"), true);
    super::damaged::swapped_nodes_end_the_run(|| remote.open());

    // Once refused, no node is asked for: one that is gone meanwhile would be
    // a missing unit.
    let file = remote.open();
    let nodes = file.list(&Query::default()).unwrap();
    fetch(&file, &nodes, None);
    let north = within(rectangle([400_000.0, 3_000_011.0, 400_020.0, 3_000_020.0]));
    super::damaged::ends_the_run(&file.list(&north).unwrap_err());
    remote.server.faults("/f.copc.laz", [Fault::Status(404)]);
    let (selected, before) = (file.las().select(&Selection::all()), remote.counts());
    super::damaged::ends_the_run(&file.read(&nodes[0], &selected).unwrap_err());
    assert_eq!(remote.counts(), before);

    // Nor one that the same file, opened once more, gave for a region: of this
    // one only everything was read.
    let remote = Remote::serve(&made("damaged/nodes-swapped"), true);
    let sound = remote.open().list(&north).unwrap();
    let file = remote.open();
    fetch(&file, &file.list(&Query::default()).unwrap(), None);
    remote.server.faults("/f.copc.laz", [Fault::Status(404)]);
    let (selected, before) = (file.las().select(&Selection::all()), remote.counts());
    super::damaged::ends_the_run(&file.read(&sound[0], &selected).unwrap_err());
    assert_eq!(remote.counts(), before);
}

/// A length that the server does not give changes nothing but when a node
/// beyond the end is seen: when it is read.
#[test]
fn a_file_of_unknown_length_is_read() {
    let data = bytes(&made("small"));
    let source = Unsized(lasr_io::MemorySource::new(
        Location::Local("unsized.copc.laz".into()),
        data.clone(),
    ));
    let file = CopcFile::open(Arc::new(source)).unwrap();
    let nodes = file.list(&Query::default()).unwrap();
    assert_eq!(
        nodes,
        open_bytes(data).unwrap().list(&Query::default()).unwrap()
    );
    assert_eq!(Points::read(&file, &nodes, None).len(), 100);
}

#[derive(Debug)]
struct Unsized(lasr_io::MemorySource);

impl lasr_io::ByteSource for Unsized {
    fn location(&self) -> &Location {
        self.0.location()
    }
    fn length(&self) -> Option<u64> {
        None
    }
    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        self.0.read(range)
    }
    fn read_all(&self, most: u64) -> Result<Vec<u8>, Error> {
        self.0.read_all(most)
    }
}

/// What a server sends in place of a COPC file, and is no LAS file, ends the
/// run, as it does for any LAS file (D172); the same bytes in a local file, and
/// a remote file that begins as one and is damaged, are errors of the file.
#[test]
fn what_is_no_file_at_all_ends_the_run_when_remote() {
    const SIGN_IN: &str = "<html>S3CR3T</html>";
    let served = TestServer::start();
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    let open = |location: &Location| {
        let source = sources.open(location).unwrap();
        CopcFile::open(source).unwrap_err()
    };
    let remote = Location::parse(&served.url("/a.copc.laz?sig=S3CR3T")).unwrap();
    for (sent, run, words) in [
        (SIGN_IN, true, "a page of HTML or XML, 19 bytes long"),
        ("", true, "nothing, 0 bytes"),
        ("LAS", true, "something else, 3 bytes long"),
        ("LASF S3CR3T", false, "the file ends within its header"),
    ] {
        served.put("/a.copc.laz", sent);
        let error = open(&remote);
        assert_eq!(error.concerns_run(), run, "{error}");
        assert_eq!(matches!(error, Error::NotTheFile { .. }), run, "{error:?}");
        assert!(!error.ended_run());
        let shown = format!("{error} {error:?}");
        assert!(
            shown.contains(words) && shown.contains("/a.copc.laz"),
            "{shown}"
        );
        assert!(!shown.contains("S3CR3T"), "{shown}");
    }
    let path = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("lasr-io-copc-sign-in-{}.laz", std::process::id()));
    std::fs::write(&path, SIGN_IN).unwrap();
    let error = open(&Location::Local(path.clone()));
    std::fs::remove_file(&path).unwrap();
    assert!(!error.concerns_run(), "{error}");
    assert!(
        error.to_string().contains("this is not a LAS file"),
        "{error}"
    );
}

/// Four chunks with their buffers, whose nodes overlap: each gets the points
/// that it gets alone, and each node is fetched once for all of them (IO-12).
#[test]
fn the_nodes_of_overlapping_chunks_are_fetched_once() {
    let remote = Remote::serve(&made("pages"), false);
    let file = remote.open();
    let (x, y) = (500_000.0, 4_400_000.0);
    let regions = [(0.0, 0.0), (28.0, 0.0), (0.0, 28.0), (28.0, 28.0)]
        .map(|(dx, dy)| rectangle([x + dx, y + dy, x + dx + 36.0, y + dy + 36.0]));
    let mut nodes: Vec<Node> = Vec::new();
    let mut unit_of = BTreeMap::new();
    let mut uses = 0;
    let chunks: Vec<Vec<usize>> = (regions.iter())
        .map(|region| {
            let of_chunk = file.list(&within(*region)).unwrap();
            uses += of_chunk.len();
            let unit = |node: Node| {
                *unit_of.entry(node.key()).or_insert_with(|| {
                    nodes.push(node);
                    nodes.len() - 1
                })
            };
            of_chunk.into_iter().map(unit).collect()
        })
        .collect();
    assert!(uses > nodes.len(), "{uses} uses of {} nodes", nodes.len());
    let before = remote.counts().points;
    let units = Units::new(file.reads(&nodes), chunks.clone());
    let selected = file.las().select(&Selection::all());
    let mut together = Vec::new();
    for (i, chunk) in chunks.iter().enumerate() {
        let mut clouds = BTreeMap::new();
        for (unit, read) in units.chunk(i) {
            let cloud = file.decode(&nodes[unit], &read.unwrap(), &selected);
            clouds.insert(unit, cloud.unwrap());
        }
        let in_order = chunk.iter().map(|unit| clouds.remove(unit).unwrap());
        together.push(in_order.collect::<Vec<_>>());
    }
    let after = remote.counts().points;
    let size: u64 = nodes.iter().map(|n| n.bytes().end - n.bytes().start).sum();
    assert_eq!(after.bytes - before.bytes, size);
    assert_eq!((after.refetched, after.retries, after.stopped), (0, 0, 0));
    for (i, chunk) in chunks.iter().enumerate() {
        let of_chunk: Vec<Node> = chunk.iter().map(|&unit| nodes[unit].clone()).collect();
        assert_eq!(together[i], fetch(&file, &of_chunk, None).clouds);
    }
}

/// A node longer than a unit may be (EN-42) is an error of the run that names
/// the node, its bytes and the setting, before anything of it is asked for;
/// one as long as that is read. So with a local file.
#[test]
fn a_node_longer_than_a_unit_may_be_is_not_read() {
    let server = TestServer::start();
    server.put("/f.copc.laz", bytes(&made("pages")));
    let local = super::golden::path(&made("pages"));
    for location in [
        Location::parse(&server.url("/f.copc.laz?sig=S3CR3T")).unwrap(),
        Location::Local(local),
    ] {
        let open = |most: u64| {
            let mut settings = HttpSettings::default();
            settings.scheduler.max_unit_bytes = most;
            let sources = ByteSources::new(settings, Environment::default());
            let file = CopcFile::open(sources.open(&location).unwrap()).unwrap();
            (sources, file)
        };
        let (sources, file) = open(u64::MAX);
        let nodes = file.list(&Query::default()).unwrap();
        let size = |node: &Node| node.bytes().end - node.bytes().start;
        let longest = nodes.iter().max_by_key(|node| size(node)).unwrap();
        sources.cancel();
        let (sources, file) = open(size(longest));
        assert_eq!(file.list(&Query::default()).unwrap().len(), nodes.len());
        sources.cancel();
        let (sources, file) = open(size(longest) - 1);
        let before = sources.counts().total.points;
        let error = file.list(&Query::default()).unwrap_err();
        assert!(error.concerns_run() && !error.ended_run(), "{error}");
        let text = error.to_string();
        let bytes = longest.bytes();
        for part in [
            format!("the node {}", longest.key()),
            format!("bytes {}..{}", bytes.start, bytes.end),
            format!("is {} bytes long", size(longest)),
            format!("more than the {} bytes", size(longest) - 1),
            "max_unit_bytes".to_owned(),
        ] {
            assert!(text.contains(&part), "{part} in {text}");
        }
        assert!(!text.contains("S3CR3T"), "{text}");
        assert_eq!(sources.counts().total.points, before);
        sources.cancel();
    }
}
