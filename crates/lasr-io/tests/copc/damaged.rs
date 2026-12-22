//! COPC files with one thing wrong (`tests/golden/copc/made/damaged`), and
//! what lasR and PDAL do with them (`tests/golden/copc/damaged/*.json`): a
//! fault that loses points is an error here, and never a shorter answer.

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};

use lasr_io::copc::{CopcFile, Query, Region, is_copc};
use lasr_io::las::{LasFile, Selection};
use lasr_io::{ByteSource, Error, Location, MemorySource, Url, WarningKind};
use serde_json::Value;

use super::{
    Listing, Points, bytes, down_to, golden, keys, made, open, open_bytes, rectangle, within,
};

/// What a tool answered to the queries of a damaged file: a count, or an
/// error.
fn answers(name: &str, tool: &str) -> Vec<Result<u64, String>> {
    let golden = golden::json(&golden::path(&format!(
        "tests/golden/copc/damaged/{name}.json"
    )));
    golden["queries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|q| !q[tool].is_null())
        .map(|q| match &q[tool]["error"] {
            Value::String(e) => Err(e.clone()),
            _ => Ok(q[tool]["count"].as_u64().unwrap()),
        })
        .collect()
}

/// The western half of the file, the last query of each golden file.
fn west() -> Query {
    within(rectangle([
        400000.24,
        3000000.07,
        400009.95999999996,
        3000019.99,
    ]))
}

fn refused(file: &CopcFile, query: &Query) -> String {
    let e = file.list(query).unwrap_err();
    // Of a kind that no caller skips (IO-17).
    assert!(matches!(e, Error::CopcHierarchy { .. }), "{e:?}");
    let e = e.to_string();
    // A fault found stays: whatever is asked later is refused the same way.
    assert_eq!(file.list(&Query::default()).unwrap_err().to_string(), e);
    assert_eq!(file.list_but_missing(query).unwrap_err().to_string(), e);
    e
}

/// The points of the file that nothing was done to.
fn sound(query: Query) -> Vec<Vec<u8>> {
    let file = open(&made("small"));
    let nodes = file.list(&query).unwrap();
    Points::read(&file, &nodes, query.region).sorted_records()
}

/// The entry of an empty node is missing, those of its children are not: they
/// are read. lasR and PDAL, which go down from the root, leave them out
/// without a word, of the whole file too (V113).
#[test]
fn nodes_whose_parent_is_not_listed_are_read() {
    let file = open(&made("damaged/parent-left-out"));
    for query in [Query::default(), west()] {
        let nodes = file.list(&query).unwrap();
        let points = Points::read(&file, &nodes, query.region);
        assert_eq!(points.sorted_records(), sound(query));
    }
    assert_eq!(sound(Query::default()).len(), 100);
    assert_eq!(
        answers("parent-left-out", "lasr")[..3],
        [Ok(93), Ok(52), Ok(40)]
    );
    assert_eq!(answers("parent-left-out", "pdal")[..2], [Ok(93), Ok(40)]);
}

/// A node that the hierarchy gives no points: whatever is asked, the points of
/// the whole hierarchy are counted first (D83), and the file is refused. lasR
/// counts them too, drops the hierarchy, reads the file whole and refuses a
/// depth limit (V115); PDAL reads fewer points. In the second file the page
/// that lacks the node is the root page, and the query needs no other.
#[test]
fn a_hierarchy_that_leaves_a_node_out_is_refused() {
    let corner = within(rectangle([400_000.0, 3_000_000.0, 400_009.0, 3_000_009.0]));
    for (name, held) in [("node-left-out", 99), ("node-left-out-of-a-page", 98)] {
        for query in [Query::default(), west(), down_to(0), corner] {
            let e = refused(&open(&made(&format!("damaged/{name}"))), &query);
            let what = format!("hold {held} points, and its header counts 100");
            assert!(e.contains(&what), "{e}");
        }
        let lasr = answers(name, "lasr");
        assert_eq!((&lasr[0], &lasr[2], &lasr[3]), (&Ok(100), &Ok(47), &Ok(15)));
        assert!(lasr[1].as_ref().unwrap_err().contains("depth limit"));
        assert_eq!(answers(name, "pdal")[0], Ok(held));
    }
    assert_eq!(sound(corner).len(), 15);
    assert_eq!(answers("node-left-out-of-a-page", "pdal")[2], Ok(14));
    // The LAZ file it is gives every point, which is what the planner reads of
    // a local one (D84).
    let file = open(&made("damaged/node-left-out"));
    let cloud = file
        .las()
        .read(0..100, &file.las().select(&Selection::all()))
        .unwrap();
    let points = Points::of(vec![cloud], None);
    assert_eq!(points.sorted_records(), sound(Query::default()));
}

/// Each of the 149 nodes of the file of five depths left out in turn, and the
/// smallest query there is: refused each time.
#[test]
fn any_node_left_out_is_seen_by_any_query() {
    let data = bytes(&made("pages"));
    let nodes = open(&made("pages")).list(&Query::default()).unwrap();
    assert_eq!(nodes.len(), 149);
    for node in &nodes {
        let start = node.bytes().start.to_le_bytes();
        let at = data.windows(8).rposition(|w| w == start).unwrap();
        let mut data = data.clone();
        data[at..at + 16].fill(0);
        let e = open_bytes(data).unwrap().list(&down_to(0)).unwrap_err();
        assert!(
            matches!(e, Error::CopcHierarchy { .. }),
            "{}: {e}",
            node.key()
        );
    }
}

/// A page that lists a node of another place: refused, though the points add
/// up. lasR takes it, PDAL reads a point fewer.
#[test]
fn a_page_that_lists_a_foreign_node_is_refused() {
    let e = refused(&open(&made("damaged/foreign-node")), &Query::default());
    assert!(
        e.contains("lists the node 2-0-3-0, which does not lie below it"),
        "{e}"
    );
    assert_eq!(answers("foreign-node", "pdal")[0], Ok(99));
}

/// The errors of a file whose `misplaced` nodes are read for a query that
/// leaves nodes out, each naming the cube.
fn outside(file: &CopcFile, query: &Query) -> Vec<String> {
    let selected = file.las().select(&Selection::all());
    file.list(query)
        .unwrap()
        .iter()
        .filter_map(|n| file.read(n, &selected).err())
        .map(|e| {
            assert!(matches!(e, Error::CopcHierarchy { .. }), "{e:?}");
            let text = e.to_string();
            assert!(text.contains("lies outside the cube of the node"), "{text}");
            text
        })
        .collect()
}

/// Two nodes with each other's bytes: a query of a region is refused when it
/// decodes one of them, since it left out the other on the word of the
/// hierarchy, where lasR and PDAL give 40 points for 47 (V116). A query that
/// left nothing out, with a region or without, gives every point, with a
/// warning.
#[test]
fn nodes_with_the_points_of_others_are_seen() {
    let file = open(&made("damaged/nodes-swapped"));
    let errors = outside(&file, &west());
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(file.warnings().is_empty());
    assert_eq!(sound(west()).len(), 47);
    assert_eq!(answers("nodes-swapped", "lasr")[2], Ok(40));
    assert_eq!(answers("nodes-swapped", "pdal")[1], Ok(40));

    let around = within(rectangle([399_000.0, 2_999_000.0, 401_000.0, 3_001_000.0]));
    // Down to the depth of the two, which leaves deeper ones out, not these.
    let shallow = Query {
        depth: Some(1),
        ..around
    };
    for query in [Query::default(), around, shallow] {
        let file = open(&made("damaged/nodes-swapped"));
        let nodes = file.list(&query).unwrap();
        // Read twice, the points are counted once.
        for _ in 0..2 {
            let points = Points::read(&file, &nodes, query.region);
            assert_eq!(points.sorted_records(), sound(query));
            let warnings = file.warnings();
            assert_eq!(warnings.len(), 1);
            let WarningKind::PointsOutsideNodes { points, nodes } = warnings[0].kind else {
                panic!("{warnings:?}");
            };
            assert_eq!(nodes, 2);
            assert!(points > 2, "{points}");
            let text = warnings[0].to_string();
            assert!(text.contains("2 nodes of its COPC hierarchy"), "{text}");
        }
    }
}

/// The same along Y alone, X being right: 1-0-1-1 and 1-0-0-1 exchanged, and a
/// query of the south.
#[test]
fn points_outside_along_y_are_seen() {
    let mut data = bytes(&made("small"));
    let entry = |key: [i32; 4]| {
        let wanted: Vec<u8> = key.iter().flat_map(|v| v.to_le_bytes()).collect();
        (5806 + 128..data.len())
            .step_by(32)
            .find(|&at| data[at..at + 16] == wanted)
            .unwrap()
    };
    let (a, b) = (entry([1, 0, 1, 1]), entry([1, 0, 0, 1]));
    let (first, second) = (data[a + 16..a + 32].to_vec(), data[b + 16..b + 32].to_vec());
    data[a + 16..a + 32].copy_from_slice(&second);
    data[b + 16..b + 32].copy_from_slice(&first);
    let file = open_bytes(data).unwrap();
    let south = within(rectangle([400_000.0, 3_000_000.0, 400_020.0, 3_000_009.0]));
    assert_eq!(outside(&file, &south).len(), 1);
}

/// A page that is the page pointing to it, on which PDAL does not end, and a
/// page beyond the end of the file.
#[test]
fn pages_that_lead_nowhere_are_refused() {
    let e = refused(&open(&made("damaged/page-cycle")), &Query::default());
    assert!(e.contains("the two overlap"), "{e}");
    assert_eq!(
        answers("page-cycle", "pdal"),
        [Err("no answer in 20 s".to_owned())]
    );
    assert_eq!(answers("page-cycle", "lasr"), [Ok(100)]);
    let e = refused(&open(&made("damaged/page-beyond-the-file")), &west());
    assert!(e.contains("and the file ends at 7118"), "{e}");
    assert_eq!(answers("page-beyond-the-file", "lasr")[0], Ok(100));
}

/// The info record is not the first: a LAZ file like any other (IO-32), which
/// reads whole; lasR uses its hierarchy (V117), PDAL refuses it.
#[test]
fn an_info_record_that_is_not_first_makes_no_copc_file() {
    let data = bytes(&made("damaged/info-second"));
    let e = open_bytes(data).unwrap_err().to_string();
    assert!(e.contains("not a COPC file"), "{e}");
    let source = lasr_io::LocalFile::open(golden::path(&made("damaged/info-second"))).unwrap();
    let las = LasFile::open(std::sync::Arc::new(source)).unwrap();
    assert!(!is_copc(&las) && las.records()[1].is("copc", 1));
    let cloud = las.read(0..100, &las.select(&Selection::all())).unwrap();
    let points = Points::of(vec![cloud], None);
    assert_eq!(points.sorted_records(), sound(Query::default()));
    assert_eq!(
        answers("info-second", "lasr")[..3],
        [Ok(100), Ok(52), Ok(47)]
    );
}

/// A count that the bytes of the node do not bear out: the sum of the counts
/// still agrees with the header, and decoding says so.
#[test]
fn counts_that_the_bytes_do_not_bear_out_are_refused() {
    let mut data = bytes(&made("small"));
    let file = open_bytes(data.clone()).unwrap();
    let nodes = file.list(&Query::default()).unwrap();
    let entry = |data: &[u8], n: &lasr_io::copc::Node| {
        let mut wanted = n.bytes().start.to_le_bytes().to_vec();
        wanted.extend(((n.bytes().end - n.bytes().start) as u32).to_le_bytes());
        data.windows(12).rposition(|w| w == wanted).unwrap() + 12
    };
    let (a, b) = (entry(&data, &nodes[0]), entry(&data, &nodes[1]));
    data[a] += 1;
    data[b] -= 1;
    let file = open_bytes(data).unwrap();
    let nodes = file.list(&Query::default()).unwrap();
    let selected = file.las().select(&Selection::all());
    for node in &nodes[..2] {
        let e = file.read(node, &selected).unwrap_err().to_string();
        assert!(e.contains("the chunk stores the count"), "{e}");
    }
    assert!(file.read(&nodes[2], &selected).is_ok());
    assert_eq!(keys(&nodes)[..2], ["0-0-0-0", "1-0-0-1"]);
}

/// Makes the error of a read of a run that has ended.
type Ended = fn(Box<Url>, Range<u64>) -> Error;

/// A local source, slow enough that threads which ask at once wait for each
/// other, that counts its reads of metadata and fails those that start at one
/// byte, as a file does or as a run that has ended.
#[derive(Debug)]
struct Watched {
    memory: MemorySource,
    fails_at: Option<u64>,
    /// The error of a run that has ended, when the read fails with one.
    ended: Option<Ended>,
    /// The length it says it has, when not its own.
    says: Option<u64>,
    reads: AtomicUsize,
}

impl ByteSource for Watched {
    fn location(&self) -> &Location {
        self.memory.location()
    }
    fn length(&self) -> Option<u64> {
        self.says.or(self.memory.length())
    }
    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        self.memory.read(range)
    }
    fn read_all(&self) -> Result<Vec<u8>, Error> {
        self.memory.read_all()
    }
    fn read_metadata(&self, range: Option<Range<u64>>) -> Result<Vec<u8>, Error> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let range = range.unwrap();
        if self.fails_at == Some(range.start) {
            if let Some(ended) = self.ended {
                let url = Url::parse("https://h.example/made.copc.laz").unwrap();
                return Err(ended(Box::new(url), range));
            }
            return Err(Error::File {
                path: "made.copc.laz".into(),
                range: Some(range),
                error: std::io::ErrorKind::UnexpectedEof.into(),
            });
        }
        self.memory.read(range)
    }
}

fn watched(data: Vec<u8>, fails_at: Option<u64>, ended: Option<Ended>) -> (Arc<Watched>, CopcFile) {
    let source = Arc::new(Watched {
        memory: MemorySource::new(Location::Local("made.copc.laz".into()), data),
        fails_at,
        ended,
        says: None,
        reads: AtomicUsize::new(0),
    });
    let file = CopcFile::open(Arc::clone(&source) as Arc<dyn ByteSource>).unwrap();
    (source, file)
}

/// Threads that ask first at once read the five pages once between them.
#[test]
fn the_pages_are_read_by_one_thread() {
    let (source, file) = watched(bytes(&made("pages")), None, None);
    let start = Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                start.wait();
                assert_eq!(file.list(&Query::default()).unwrap().len(), 149);
            });
        }
    });
    assert_eq!(source.reads.load(Ordering::SeqCst), 5);
}

/// A missing page beside the region counts as nodes left out: points outside
/// their nodes are then an error, as they are when nodes were left out.
#[test]
fn a_missing_page_beside_the_region_is_left_out_as_nodes_are() {
    // 1-0-1-1 and 1-0-0-1 exchanged, and of the north-east nothing listed at
    // depth 1 but the page of 1-1-1-1, which cannot be read.
    let mut data = bytes(&made("small"));
    let entry = |data: &[u8], key: [i32; 4]| {
        let wanted: Vec<u8> = key.iter().flat_map(|v| v.to_le_bytes()).collect();
        (5806 + 128..data.len())
            .step_by(32)
            .find(|&at| data[at..at + 16] == wanted)
            .unwrap()
            + 16
    };
    let (a, b) = (entry(&data, [1, 0, 1, 1]), entry(&data, [1, 0, 0, 1]));
    let (first, second) = (data[a..a + 16].to_vec(), data[b..b + 16].to_vec());
    data[a..a + 16].copy_from_slice(&second);
    data[b..b + 16].copy_from_slice(&first);
    let other = entry(&data, [1, 1, 1, 0]);
    data[other..other + 16].fill(0);
    let (_, file) = watched(data, Some(5806), None);
    // Over the south-west, into the two quarters beside it, and short of the
    // middle, 400010 and 3000010.
    let query = Query {
        region: Some(Region::Circle {
            x: 400_005.0,
            y: 3_000_005.0,
            radius: 6.0,
        }),
        depth: Some(1),
    };
    let (nodes, missing) = file.list_but_missing(&query).unwrap();
    assert!(missing.is_empty(), "the query needs no missing page");
    assert_eq!(file.missing().0.len(), 1);
    let selected = file.las().select(&Selection::all());
    let refused = |e: &Error| matches!(e, Error::CopcHierarchy { .. });
    let errors = nodes.iter().filter_map(|n| file.read(n, &selected).err());
    assert_eq!(errors.filter(refused).count(), 2);
    // With the page's place in the region, nothing is left out: a warning.
    let query = down_to(1);
    let (nodes, missing) = file.list_but_missing(&query).unwrap();
    assert_eq!(missing.len(), 1);
    assert!(nodes.iter().all(|n| file.read(n, &selected).is_ok()));
}

/// A page that is not read because the run has ended, by a cancel or by a
/// panic of the scheduler, is not a missing one (IO-17): the query ends with
/// that error, and nothing is kept, so that a later one reads the page again.
#[test]
fn a_run_that_has_ended_has_no_missing_pages() {
    let cancelled: Ended = |url, range| Error::Cancelled {
        url,
        range: Some(range),
    };
    let panicked: Ended = |url, range| Error::SchedulerPanicked {
        url,
        range: Some(range),
        message: "a trap".into(),
    };
    for ended in [cancelled, panicked] {
        let (source, file) = watched(bytes(&made("small")), Some(5806), Some(ended));
        let url = Url::parse("https://h.example/made.copc.laz").unwrap();
        let expected = ended(Box::new(url), 0..1);
        let same = |e: &Error| std::mem::discriminant(e) == std::mem::discriminant(&expected);
        // The root page and the one that fails, each time.
        for reads in [2, 4] {
            let e = file.list_but_missing(&Query::default()).unwrap_err();
            assert!(same(&e), "{e}");
            assert_eq!(file.missing().0.len(), 0);
            assert_eq!(source.reads.load(Ordering::SeqCst), reads);
        }
        // Not the error of a file whose earlier queries went on without a page.
        let e = file.list(&Query::default()).unwrap_err();
        assert!(same(&e), "{e}");
    }
}

/// A hierarchy of more bytes than are read, in a file that is as long as it
/// says: an error that says it is too large, of a kind that is not that of
/// damage (D87), before any of it is asked for.
#[test]
fn a_hierarchy_too_large_is_not_called_damaged() {
    let mut data = bytes(&made("small"));
    let at = 375 + 54 + 48;
    data[at..at + 8].copy_from_slice(&((256u64 << 20) + 32).to_le_bytes());
    let source = Arc::new(Watched {
        memory: MemorySource::new(Location::Local("made.copc.laz".into()), data),
        fails_at: None,
        ended: None,
        says: Some(1 << 40),
        reads: AtomicUsize::new(0),
    });
    let file = CopcFile::open(Arc::clone(&source) as Arc<dyn ByteSource>).unwrap();
    for _ in 0..2 {
        for e in [
            file.list(&down_to(0)).unwrap_err(),
            file.list_but_missing(&west()).unwrap_err(),
        ] {
            assert!(matches!(e, Error::CopcTooLarge { .. }), "{e:?}");
            let text = e.to_string();
            assert!(text.contains("made.copc.laz"), "{text}");
            assert!(
                text.contains("too large") && text.contains("may be sound"),
                "{text}"
            );
        }
    }
    assert_eq!(source.reads.load(Ordering::SeqCst), 0);
}
