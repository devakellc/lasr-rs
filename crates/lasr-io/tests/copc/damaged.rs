//! COPC files with one thing wrong (`tests/golden/copc/made/damaged`), and
//! what lasR and PDAL do with them (`tests/golden/copc/damaged/*.json`): a
//! fault that loses points is an error here, and never a shorter answer.

use lasr_io::WarningKind;
use lasr_io::copc::{CopcFile, Query, is_copc};
use lasr_io::las::{LasFile, Selection};
use serde_json::Value;

use super::{Points, bytes, golden, keys, made, open, open_bytes, rectangle, within};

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
    let e = file.nodes(query).unwrap_err().to_string();
    // A fault found stays: whatever is asked later is refused the same way.
    assert_eq!(file.nodes(&Query::default()).unwrap_err().to_string(), e);
    assert_eq!(file.nodes_but_missing(query).unwrap_err().to_string(), e);
    e
}

/// The points of the file that nothing was done to.
fn sound(query: Query) -> Vec<Vec<u8>> {
    let file = open(&made("small"));
    let nodes = file.nodes(&query).unwrap();
    Points::read(&file, &nodes, query.region).sorted_records()
}

/// The entry of an empty node is missing, those of its children are not: they
/// are read. lasR and PDAL, which go down from the root, leave them out
/// without a word, of the whole file too (V113).
#[test]
fn nodes_whose_parent_is_not_listed_are_read() {
    let file = open(&made("damaged/parent-left-out"));
    for query in [Query::default(), west()] {
        let nodes = file.nodes(&query).unwrap();
        let points = Points::read(&file, &nodes, query.region);
        assert_eq!(points.sorted_records(), sound(query));
    }
    assert_eq!(sound(Query::default()).len(), 100);
    assert_eq!(answers("parent-left-out", "lasr"), [Ok(93), Ok(52), Ok(40)]);
    assert_eq!(answers("parent-left-out", "pdal"), [Ok(93), Ok(40)]);
}

/// A node that the hierarchy gives no points: refused, where lasR drops the
/// hierarchy, reads the file whole and refuses a depth limit (V115), and PDAL
/// reads one point fewer.
#[test]
fn a_hierarchy_that_leaves_a_node_out_is_refused() {
    let file = open(&made("damaged/node-left-out"));
    // The west needs one page of two, and nothing shows yet that the other
    // lacks a node; its own points are all there.
    let nodes = file.nodes(&west()).unwrap();
    let points = Points::read(&file, &nodes, west().region);
    assert_eq!(points.sorted_records(), sound(west()));
    let e = refused(&file, &Query::default());
    assert!(
        e.contains("hold 99 points, and its header counts 100"),
        "{e}"
    );
    let lasr = answers("node-left-out", "lasr");
    assert_eq!((&lasr[0], &lasr[2]), (&Ok(100), &Ok(47)));
    assert!(lasr[1].as_ref().unwrap_err().contains("depth limit"));
    assert_eq!(answers("node-left-out", "pdal")[0], Ok(99));
}

/// Two nodes with each other's bytes: a query of a region is refused when it
/// decodes one of them, since it left out the other on the word of the
/// hierarchy, where lasR and PDAL give 40 points for 47 (V116). The whole
/// file reads, with a warning.
#[test]
fn nodes_with_the_points_of_others_are_seen() {
    let file = open(&made("damaged/nodes-swapped"));
    let nodes = file.nodes(&west()).unwrap();
    let selected = file.las().select(&Selection::all());
    let errors: Vec<String> = nodes
        .iter()
        .filter_map(|n| file.read(n, &selected).err())
        .map(|e| e.to_string())
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].contains("lies outside the cube of the node"),
        "{}",
        errors[0]
    );
    assert!(file.warnings().is_empty());
    assert_eq!(sound(west()).len(), 47);
    assert_eq!(answers("nodes-swapped", "lasr")[2], Ok(40));
    assert_eq!(answers("nodes-swapped", "pdal")[1], Ok(40));

    let nodes = file.nodes(&Query::default()).unwrap();
    // Read twice, the points are counted once.
    for _ in 0..2 {
        let points = Points::read(&file, &nodes, None);
        assert_eq!(points.sorted_records(), sound(Query::default()));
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
    assert_eq!(answers("info-second", "lasr"), [Ok(100), Ok(52), Ok(47)]);
}

/// A count that the bytes of the node do not bear out: the sum of the counts
/// still agrees with the header, and decoding says so.
#[test]
fn counts_that_the_bytes_do_not_bear_out_are_refused() {
    let mut data = bytes(&made("small"));
    let file = open_bytes(data.clone()).unwrap();
    let nodes = file.nodes(&Query::default()).unwrap();
    let entry = |data: &[u8], n: &lasr_io::copc::Node| {
        let mut wanted = n.bytes().start.to_le_bytes().to_vec();
        wanted.extend(((n.bytes().end - n.bytes().start) as u32).to_le_bytes());
        data.windows(12).rposition(|w| w == wanted).unwrap() + 12
    };
    let (a, b) = (entry(&data, &nodes[0]), entry(&data, &nodes[1]));
    data[a] += 1;
    data[b] -= 1;
    let file = open_bytes(data).unwrap();
    let nodes = file.nodes(&Query::default()).unwrap();
    let selected = file.las().select(&Selection::all());
    for node in &nodes[..2] {
        let e = file.read(node, &selected).unwrap_err().to_string();
        assert!(e.contains("the chunk stores the count"), "{e}");
    }
    assert!(file.read(&nodes[2], &selected).is_ok());
    assert_eq!(keys(&nodes)[..2], ["0-0-0-0", "1-0-0-1"]);
}
