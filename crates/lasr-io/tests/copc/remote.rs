//! What a query of a remote COPC file costs, from the counters of the
//! scheduler (IO-13) and from what the test server saw: the header, the pages
//! that lead to the nodes, and those nodes, each once, and nothing else. No
//! test asserts on time.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use lasr_io::copc::{CopcFile, Node, Query, Region, VoxelKey};
use lasr_io::las::Selection;
use lasr_io::{ByteSources, Environment, Error, HostCounts, HttpSettings, Location};

use super::test_server::{Fault, TestServer};
use super::{DATASET, Points, bytes, down_to, keys, made, open, open_bytes, rectangle, within};

/// A server that serves a file, and byte sources that merge the ranges of a
/// batch as a run does, or only those that touch, so that each request is a
/// node or a run of them.
struct Remote {
    server: TestServer,
    sources: ByteSources,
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
        Self { server, sources }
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
/// 64 KiB, which here is the whole file, one for the root page and one for
/// the page of a node that touches the corner, none for the three other
/// pages, and the bytes of the nodes that touch it.
#[test]
fn a_bounded_query_fetches_the_nodes_that_touch_it() {
    let remote = Remote::serve(&made("pages"), false);
    let file = remote.open();
    let opened = remote.counts();
    assert_eq!(opened.points.requests, 1);
    assert_eq!(opened.metadata.requests, 0);

    let region = rectangle([500_016.0, 4_400_021.0, 500_019.0, 4_400_023.0]);
    let nodes = file.nodes(&within(region)).unwrap();
    let listed = remote.counts();
    // The root page, and of the four others that of 2-1-1-0, X 500,016 to
    // 500,032 and Y 4,400,016 to 4,400,032, the only one it touches.
    let entry = |k: [i32; 4], count: i32| {
        let data = bytes(&made("pages"));
        let wanted: Vec<u8> = k.iter().flat_map(|v| v.to_le_bytes()).collect();
        let at = data
            .windows(32)
            .position(|w| w[..16] == wanted && w[28..] == count.to_le_bytes())
            .unwrap();
        let start = u64::from_le_bytes(data[at + 16..at + 24].try_into().unwrap());
        let size = u32::from_le_bytes(data[at + 24..at + 28].try_into().unwrap());
        start..start + u64::from(size)
    };
    let mut pages = vec![file.info().root_page(), entry([2, 1, 1, 0], -1)];
    pages.sort_by_key(|r| r.start);
    assert_eq!(remote.asked(1), pages);
    assert_eq!(listed.metadata.requests, 2);
    let size: u64 = pages.iter().map(|r| r.end - r.start).sum();
    assert_eq!(listed.metadata.bytes, size);

    // The nodes whose cube, from round edges, touches the corner: one or two
    // along X and Y at each depth, by a computation of the test's own.
    let whole = open(&made("pages"));
    let all = whole.nodes(&Query::default()).unwrap();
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
    assert_eq!(remote.asked(3), expected);
    let size: u64 = nodes.iter().map(|n| n.bytes().end - n.bytes().start).sum();
    assert_eq!(counts.points.requests - 1, expected.len() as u64);
    assert_eq!(counts.points.bytes - opened.points.bytes, size);
    assert_eq!(counts.metadata, listed.metadata);
    // Which is a small part of the file, and gives every point of the corner.
    println!(
        "{} of {} nodes, {} points, {size} bytes of points in {} requests, {} of metadata",
        nodes.len(),
        all.len(),
        points.len(),
        expected.len(),
        counts.metadata.bytes
    );
    assert!(size * 5 < file.las().source().length().unwrap());
    let reference = Points::read(&whole, &all, Some(region));
    assert_eq!(points.len(), 10);
    assert_eq!(points.sorted_records(), reference.sorted_records());
}

/// The pages: those a query needs, each once, the pages of one depth
/// together, whatever is asked later.
#[test]
fn a_page_is_read_when_a_query_needs_it_and_once() {
    let remote = Remote::serve(&made("pages"), false);
    let file = remote.open();
    // Pages: the root, 1-1-0-0, 2-1-1-0, and below the first of these two
    // 3-4-1-0 and 3-5-0-0.
    let requests = || remote.counts().metadata.requests;
    // Depth 0 needs the root page alone.
    assert_eq!(keys(&file.nodes(&down_to(0)).unwrap()), ["0-0-0-0"]);
    assert_eq!(requests(), 1);
    // Depth 1: the page of 1-1-0-0, for that node.
    let nodes = file.nodes(&down_to(1)).unwrap();
    assert!(nodes.iter().any(|n| n.key() == key(1, 1, 0, 0)));
    let at_one = requests();
    assert_eq!(at_one, 2);
    // Everything, then again, and a region: nothing twice.
    let all = file.nodes(&Query::default()).unwrap();
    assert_eq!(all.len(), 149);
    let whole = remote.counts().metadata;
    let pages = open(&made("pages")).nodes(&Query::default()).unwrap();
    assert_eq!(keys(&all), keys(&pages));
    file.nodes(&Query::default()).unwrap();
    file.nodes(&within(rectangle([
        500_016.0,
        4_400_000.0,
        500_048.0,
        4_400_032.0,
    ])))
    .unwrap();
    assert_eq!(remote.counts().metadata, whole);
    // 154 entries of 32 bytes, each page read once: the two pages of depth 3
    // that lie one after the other in one request.
    assert_eq!(whole.bytes, 154 * 32);
}

/// With the settings of a run, the nodes of a small file come in one request
/// (IO-10), and the points are those of the file.
#[test]
fn nodes_that_lie_near_each_other_come_in_one_request() {
    let remote = Remote::serve(DATASET, true);
    let file = remote.open();
    let nodes = file.nodes(&Query::default()).unwrap();
    let points = fetch(&file, &nodes, None);
    let counts = remote.counts();
    assert_eq!((counts.metadata.requests, counts.points.requests), (1, 2));
    let local = open(DATASET);
    let expected = Points::read(&local, &nodes, None);
    assert_eq!(points.sorted_records(), expected.sorted_records());
}

/// A page that cannot be read (IO-17): an error, unless the caller allows
/// missing units, who is given its key and the nodes of the others; asked
/// again, it is read. The root page is needed always.
#[test]
fn a_page_that_cannot_be_read_fails_the_query() {
    let remote = Remote::serve(&made("pages"), false);
    let file = remote.open();
    file.nodes(&down_to(0)).unwrap();
    let gone = || remote.server.faults("/f.copc.laz", [Fault::Status(404)]);
    gone();
    let e = file.nodes(&down_to(1)).unwrap_err();
    assert!(e.is_not_found(), "{e}");
    gone();
    let (nodes, missing) = file.nodes_but_missing(&down_to(1)).unwrap();
    assert!(nodes.iter().all(|n| n.key() != key(1, 1, 0, 0)));
    assert!(nodes.len() > 1);
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].key, key(1, 1, 0, 0));
    assert!(missing[0].error.is_not_found());
    // The fault is over.
    let (nodes, missing) = file.nodes_but_missing(&down_to(1)).unwrap();
    assert!(missing.is_empty());
    assert_eq!(nodes, file.nodes(&down_to(1)).unwrap());
    assert!(nodes.iter().any(|n| n.key() == key(1, 1, 0, 0)));

    // Another run: this one has kept the root page (IO-11).
    let other = Remote::serve(&made("pages"), false);
    let fresh = other.open();
    other.server.faults("/f.copc.laz", [Fault::Status(404)]);
    assert!(fresh.nodes_but_missing(&Query::default()).is_err());
    // Cancelled, a run has no missing pages, but an end: below a root page
    // that was read.
    let fresh = other.open();
    fresh.nodes(&down_to(0)).unwrap();
    other.sources.cancel();
    let e = fresh.nodes_but_missing(&Query::default()).unwrap_err();
    assert!(matches!(e, Error::Cancelled { .. }), "{e}");
}

/// A node that cannot be read gives its own error and leaves the others.
#[test]
fn a_node_that_cannot_be_read_gives_its_own_error() {
    let remote = Remote::serve(&made("pages"), false);
    let file = remote.open();
    let all = file.nodes(&Query::default()).unwrap();
    // Three nodes that do not touch: three requests.
    let nodes = [all[0].clone(), all[2].clone(), all[4].clone()];
    remote.server.faults("/f.copc.laz", [Fault::Status(404)]);
    let reads: Vec<_> = file.batch(&nodes).collect();
    let failed: Vec<_> = reads.iter().filter(|(_, r)| r.is_err()).collect();
    assert_eq!((reads.len(), failed.len()), (3, 1));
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
    let nodes = file.nodes(&Query::default()).unwrap();
    assert_eq!(
        nodes,
        open_bytes(data).unwrap().nodes(&Query::default()).unwrap()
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
    fn read_all(&self) -> Result<Vec<u8>, Error> {
        self.0.read_all()
    }
}
