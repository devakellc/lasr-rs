//! COPC files with one thing wrong (`tests/golden/copc/made/damaged`), and
//! what lasR and PDAL do with them (`tests/golden/copc/damaged/*.json`): a
//! fault that loses points is an error here, and never a shorter answer.

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};

use lasr_core::attribute::Scaling;
use lasr_io::copc::{CopcFile, Node, Query, Region, is_copc};
use lasr_io::las::{LasFile, Selection};
use lasr_io::{ByteSource, Error, Failure, Location, MemorySource, Url, WarningKind};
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

/// That an error is the one of a node that holds points outside its cube: it
/// ends the run, and says why what was read before may be short (D161).
pub(super) fn ends_the_run(e: &Error) -> String {
    assert!(matches!(e, Error::CopcPlaces { .. }), "{e:?}");
    assert!(e.concerns_run() && !e.ended_run(), "{e:?}");
    let text = e.to_string();
    for part in [
        ".copc.laz",
        "the node 1-",
        "outside the cube of the node",
        "before or now, may lack points",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    text
}

/// The nodes that a query gives, by their keys, each with its error if it has
/// one when all are read in turn.
fn read_in_turn(file: &CopcFile, query: &Query) -> Vec<(String, Option<Error>)> {
    let selected = file.las().select(&Selection::all());
    let nodes = file.list(query).unwrap();
    let read = |n: &Node| (n.key().to_string(), file.read(n, &selected).err());
    nodes.iter().map(read).collect()
}

/// That the nodes a region needs are read up to a misplaced one, and that one
/// and all after it end the run.
fn stops_at_a_node(file: &CopcFile, query: &Query, misplaced: &[&str]) {
    let read = read_in_turn(file, query);
    let at = read.iter().position(|(_, e)| e.is_some()).unwrap();
    assert!(misplaced.contains(&&*read[at].0), "{read:?}");
    let first = ends_the_run(read[at].1.as_ref().unwrap());
    assert!(first.contains(&format!("the node {} of", read[at].0)));
    for (_, e) in &read[at..] {
        ends_the_run(e.as_ref().unwrap());
    }
}

/// Two nodes with each other's bytes: a query of a region is refused when it
/// decodes one of them, since it left out the other on the word of the
/// hierarchy, where lasR and PDAL give 40 points for 47 (V116). A query that
/// left nothing out, with a region or without, gives every point, with a
/// warning.
#[test]
fn nodes_with_the_points_of_others_are_seen() {
    let file = open(&made("damaged/nodes-swapped"));
    stops_at_a_node(&file, &west(), &SWAPPED);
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

/// The two nodes of `nodes-swapped` that have each other's bytes.
const SWAPPED: [&str; 2] = ["1-0-0-1", "1-1-0-0"];

/// The north of the file, whose nodes are sound and leave out those two.
fn north() -> Query {
    within(rectangle([400_000.0, 3_000_011.0, 400_020.0, 3_000_020.0]))
}

/// What a run with `--allow-missing` does with the nodes of a query: it leaves
/// out one that cannot be read, unless the error is of the run (IO-17). Gives
/// the points and how many nodes were left out.
fn read_allowing_missing(file: &CopcFile, query: &Query) -> Result<(usize, usize), Error> {
    let selected = file.las().select(&Selection::all());
    let (nodes, pages) = file.list_but_missing(query)?;
    assert_eq!(pages.count(), 0);
    let (mut points, mut left_out) = (0, 0);
    for (i, bytes) in file.batch(&nodes) {
        match bytes.and_then(|bytes| file.decode(&nodes[i], &bytes, &selected)) {
            Ok(cloud) => points += cloud.len(),
            Err(e) if !e.concerns_run() => left_out += 1,
            Err(e) => return Err(e),
        }
    }
    Ok((points, left_out))
}

/// That everything asked of a file from now on ends the run: every query, also
/// one that leaves nothing out, and every node, also a sound one and one whose
/// bytes are damaged, which would else be a missing unit.
fn is_refused_for_good(file: &CopcFile, given_before: &[Node]) {
    let selected = file.las().select(&Selection::all());
    for query in [Query::default(), down_to(0), north(), west()] {
        ends_the_run(&file.list(&query).unwrap_err());
        ends_the_run(&file.list_but_missing(&query).unwrap_err());
    }
    assert!(given_before.len() > 4);
    for node in given_before {
        ends_the_run(&file.read(node, &selected).unwrap_err());
        ends_the_run(&file.decode(node, &[0; 8], &selected).unwrap_err());
    }
}

/// Two nodes with each other's bytes, in every order of the region that leaves
/// them out and the read that finds them (D161). `open` opens the file anew.
pub(super) fn swapped_nodes_end_the_run(open: impl Fn() -> CopcFile) {
    // Only read whole, the file is complete: a warning, however often.
    let file = open();
    for _ in 0..2 {
        let read = read_allowing_missing(&file, &Query::default()).unwrap();
        assert_eq!(read, (100, 0));
        let kinds: Vec<_> = file.warnings().iter().map(|w| w.kind.name()).collect();
        assert_eq!(kinds, ["PointsOutsideNodes"]);
    }
    // The read first: the region is refused, though its nodes are sound, and
    // the file from then on.
    let all = file.list(&Query::default()).unwrap();
    let e = ends_the_run(&file.list(&north()).unwrap_err());
    assert!(e.contains("the node 1-0-0-1 of"), "{e}");
    is_refused_for_good(&file, &all);

    // The region first, which is answered. The nodes of the whole file are
    // given before it, after it, or as leave to miss units reads them.
    for (before, after) in [(true, false), (false, true), (false, false)] {
        let file = open();
        let mut given = before.then(|| file.list(&Query::default()).unwrap());
        let (points, left_out) = read_allowing_missing(&file, &north()).unwrap();
        assert!(points > 0 && left_out == 0);
        if after {
            given = Some(file.list(&Query::default()).unwrap());
        }
        if let Some(nodes) = &given {
            let selected = file.las().select(&Selection::all());
            let errors: Vec<_> = (nodes.iter())
                .map(|n| file.read(n, &selected).err())
                .collect();
            let at = errors.iter().position(Option::is_some).unwrap();
            assert!(SWAPPED.contains(&&*nodes[at].key().to_string()));
            assert!(errors[at..].iter().all(Option::is_some));
        } else {
            ends_the_run(&read_allowing_missing(&file, &Query::default()).unwrap_err());
        }
        is_refused_for_good(&file, &all);
    }
}

#[test]
fn swapped_nodes_end_the_run_of_a_local_file() {
    swapped_nodes_end_the_run(|| open(&made("damaged/nodes-swapped")));
}

/// One thread asks for a region while another reads the node that shows the
/// fault, and a third a sound one: one of the first two at least is told, and
/// everything that comes after both.
#[test]
fn of_two_threads_one_is_told_of_a_misplaced_node() {
    let mut told = [0, 0];
    for _ in 0..200 {
        let file = open(&made("damaged/nodes-swapped"));
        let selected = file.las().select(&Selection::all());
        let all = file.list(&Query::default()).unwrap();
        let of = |key: &str| all.iter().find(|n| n.key().to_string() == key).unwrap();
        let bytes = |node: &Node| file.las().source().read(node.bytes()).unwrap();
        let (wrong, right) = (of(SWAPPED[0]), of("1-0-1-1"));
        let (of_wrong, of_right) = (bytes(wrong), bytes(right));
        let start = Barrier::new(3);
        let [asked, read] = std::thread::scope(|scope| {
            let asked = scope.spawn(|| {
                start.wait();
                file.nodes(&north(), &selected).err()
            });
            let read = scope.spawn(|| {
                start.wait();
                file.decode(wrong, &of_wrong, &selected).err()
            });
            scope.spawn(|| {
                start.wait();
                if let Err(e) = file.decode(right, &of_right, &selected) {
                    ends_the_run(&e);
                }
            });
            [asked.join().unwrap(), read.join().unwrap()]
        });
        assert!(asked.is_some() || read.is_some(), "neither is told");
        for (told, e) in told.iter_mut().zip([&asked, &read]) {
            *told += u32::from(e.as_ref().map(ends_the_run).is_some());
        }
        is_refused_for_good(&file, &all);
    }
    println!("told: the region {}, the read {}", told[0], told[1]);
}

/// The file of five depths with the cube of its info record moved east by so
/// many of its half sizes.
fn cube_moved(by: f64) -> CopcFile {
    let mut data = bytes(&made("pages"));
    let at = 375 + 54;
    let field = |i: usize| f64::from_le_bytes(data[at + i..at + i + 8].try_into().unwrap());
    let x = field(0) + by * field(24);
    data[at..at + 8].copy_from_slice(&x.to_le_bytes());
    open_bytes(data).unwrap()
}

/// 400 small regions over the points of the file of five depths.
fn small_regions() -> impl Iterator<Item = Query> {
    (0..400).map(|i| {
        let (x, y) = (f64::from(i % 20), f64::from(i / 20));
        let (x, y) = (500_000.0 + 1.6 * x, 4_400_000.0 + 1.6 * y);
        within(rectangle([x, y, x + 1.6, y + 1.6]))
    })
}

/// The points of a region, or the first error of its query or of its nodes.
fn count(file: &CopcFile, query: &Query) -> Result<usize, Error> {
    let selected = file.las().select(&Selection::all());
    let clouds = file.list(query)?;
    let clouds = clouds.iter().map(|n| file.read(n, &selected));
    let clouds = clouds.collect::<Result<Vec<_>, _>>()?;
    Ok(Points::of(clouds, query.region).len())
}

/// A file kept open for the chunks of a run, whose cube is wrong: once a read
/// of everything found points outside their nodes, no region is answered
/// short, though its own nodes may be sound. What leaves nothing out is
/// answered until a region was refused.
#[test]
fn a_file_known_to_be_misplaced_answers_no_region() {
    let sound = open(&made("pages"));
    for by in [0.3, 1.0, 2.0] {
        let read = || {
            let file = cube_moved(by);
            let all = count(&file, &Query::default()).unwrap();
            assert_eq!(all as u64, file.las().point_count());
            file
        };
        let (mut refused, mut short) = (0, 0);
        for (i, query) in small_regions().enumerate() {
            // A refusal is for good, so that each region needs a file of its
            // own, read whole, which takes most of the time of this test.
            if i % 16 == 0 {
                match count(&read(), &query) {
                    Ok(found) => {
                        assert_eq!(found, count(&sound, &query).unwrap(), "{by}: {query:?}");
                    }
                    Err(e) => {
                        ends_the_run(&e);
                        refused += 1;
                    }
                }
            }
            // The same region asked of a file of which nothing is known: what
            // was short in silence before.
            let fresh = count(&cube_moved(by), &query);
            let expected = count(&sound, &query).unwrap();
            short += u32::from(fresh.is_ok_and(|found| found < expected));
        }
        assert!(refused > 18 && short > 0, "{by}: {refused} {short}");
        // Whether missing pages are allowed changes nothing.
        let file = read();
        // Nodes left out by the depth limit alone are not missed.
        assert!(file.list(&down_to(1)).is_ok());
        let e = file.list_but_missing(&small_regions().next().unwrap());
        ends_the_run(&e.unwrap_err());
        ends_the_run(&file.list(&down_to(1)).unwrap_err());
    }
}

/// The other order: a region whose nodes are sound is answered short, since
/// nothing can be known then, and whatever reads the node that shows it, for a
/// query that leaves nothing out too, gets the error, each time.
#[test]
fn a_node_found_misplaced_after_a_region_is_an_error() {
    let whole = |file: &CopcFile| {
        ends_the_run(&count(file, &Query::default()).unwrap_err());
    };
    let (sound, file) = (open(&made("pages")), cube_moved(2.0));
    let short = small_regions()
        .find(|q| count(&file, q).unwrap() < count(&sound, q).unwrap())
        .unwrap();
    // Nodes given for a query of everything before the region was asked.
    for before in [false, true] {
        let file = cube_moved(2.0);
        let nodes = before.then(|| file.list(&Query::default()).unwrap());
        assert!(count(&file, &short).is_ok());
        if let Some(nodes) = nodes {
            let selected = file.las().select(&Selection::all());
            assert!(nodes.iter().any(|n| file.read(n, &selected).is_err()));
        }
        for _ in 0..2 {
            whole(&file);
        }
        // Found by an error, it is known as well.
        ends_the_run(&file.list(&short).unwrap_err());
    }
    // A node keeps what it was selected for, if it is read through the same
    // file opened once more.
    let [first, second] = [(), ()].map(|()| open(&made("damaged/nodes-swapped")));
    let nodes = first.list(&west()).unwrap();
    let selected = second.las().select(&Selection::all());
    assert!(nodes.iter().any(|n| second.read(n, &selected).is_err()));
    ends_the_run(&second.list(&Query::default()).unwrap_err());
    // Known there from a read of everything, a sound node of a region is
    // refused too: others were left out for it.
    let third = open(&made("damaged/nodes-swapped"));
    assert_eq!(count(&third, &Query::default()).unwrap(), 100);
    let nodes = open(&made("damaged/nodes-swapped")).list(&north()).unwrap();
    let selected = third.las().select(&Selection::all());
    ends_the_run(&third.read(&nodes[0], &selected).unwrap_err());
    // As a run reads it, from a batch.
    let fourth = open(&made("damaged/nodes-swapped"));
    assert_eq!(count(&fourth, &Query::default()).unwrap(), 100);
    let selected = fourth.las().select(&Selection::all());
    let (_, bytes) = fourth.batch(&nodes[..1]).next().unwrap();
    let e = fourth.decode(&nodes[0], &bytes.unwrap(), &selected);
    ends_the_run(&e.unwrap_err());
}

/// A region where no node is: none to decode, and refused all the same once a
/// node is known to be misplaced; asked first, it makes a node found so later
/// an error.
#[test]
fn a_region_without_nodes_is_refused_too() {
    let south = within(rectangle([60.0, 2_999_000.0, 140.0, 2_999_990.0]));
    let data = super::scales::two_nodes([-113_410, -114_410]);
    let file = open_bytes(data.clone()).unwrap();
    assert!(file.list(&south).unwrap().is_empty());
    count(&file, &Query::default()).unwrap_err();
    let file = open_bytes(data).unwrap();
    assert_eq!(count(&file, &Query::default()).unwrap(), 2);
    ends_the_run(&file.list(&south).unwrap_err());
    // With each point in its node, nothing is refused.
    let data = super::scales::two_nodes([-114_410, -113_410]);
    let file = open_bytes(data).unwrap();
    assert_eq!(count(&file, &Query::default()).unwrap(), 2);
    assert!(file.list(&south).unwrap().is_empty());
}

/// Files that nothing is wrong with, those with points that rounding carried
/// over the planes of their nodes (V114) or beyond the root cube among them,
/// read whole into three scales and then asked for regions: none is refused,
/// in either order.
#[test]
fn no_region_of_a_sound_file_is_refused() {
    let mut left_out = 0;
    for path in super::MADE
        .map(made)
        .iter()
        .map(String::as_str)
        .chain([super::DATASET])
    {
        let file = open(path);
        let own = file.las().schema().coordinates();
        let [xmin, ymin, _, xmax, ymax, _] = file.las().header().bounds();
        for _ in 0..2 {
            for steps in [1.0, 16.0, 0.01] {
                let to = own.map(|s| Scaling::new(s.scale() * steps, s.offset()).unwrap());
                let selected = file.las().select_scaled(&Selection::all(), to);
                let all = file.nodes(&Query::default(), &selected).unwrap();
                for node in &all {
                    file.read(node, &selected)
                        .unwrap_or_else(|e| panic!("{path}: {e}"));
                }
                for i in 0..100 {
                    let place =
                        |low: f64, high: f64, i: i32| low + (high - low) * f64::from(i) / 10.0;
                    let (x, y) = (i % 10, i / 10);
                    let region = rectangle([
                        place(xmin, xmax, x),
                        place(ymin, ymax, y),
                        place(xmin, xmax, x + 1),
                        place(ymin, ymax, y + 1),
                    ]);
                    let nodes = file.nodes(&within(region), &selected);
                    let nodes = nodes.unwrap_or_else(|e| panic!("{path}: {e}"));
                    left_out += usize::from(nodes.len() < all.len());
                }
            }
        }
        let kinds = file.warnings();
        let outside = |k: &WarningKind| matches!(k, WarningKind::PointsOutsideNodes { .. });
        assert!(!kinds.iter().any(|w| outside(&w.kind)), "{path}: {kinds:?}");
    }
    assert!(left_out > 1000, "{left_out}");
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
    stops_at_a_node(&file, &south, &["1-0-1-1", "1-0-0-1"]);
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

/// Makes the error of a read that ends the run.
type Ended = fn(Box<Url>, Range<u64>) -> Error;

/// A local source, slow enough that threads which ask at once wait for each
/// other, that counts its reads of metadata and fails those that start at one
/// byte, as a page that may not be read does or with an error of the run.
#[derive(Debug)]
struct Watched {
    memory: MemorySource,
    fails_at: Option<u64>,
    /// The error of the run, when the read fails with one.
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
    fn read_all(&self, most: u64) -> Result<Vec<u8>, Error> {
        self.memory.read_all(most)
    }
    fn read_metadata(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(20));
        if self.fails_at == Some(range.start) {
            if let Some(ended) = self.ended {
                let url = Url::parse("https://h.example/made.copc.laz").unwrap();
                return Err(ended(Box::new(url), range));
            }
            return Err(Error::Request {
                url: Box::new(Url::parse("https://h.example/made.copc.laz").unwrap()),
                range: Some(range),
                failure: Failure::Refused,
                cause: "a trap".into(),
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
    let (_, file) = watched(data.clone(), Some(5806), None);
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
    assert!(missing.count() == 0, "the query needs no missing page");
    assert_eq!(file.missing().0.count(), 1);
    let selected = file.las().select(&Selection::all());
    let errors = nodes.iter().filter_map(|n| file.read(n, &selected).err());
    let errors: Vec<_> = errors.map(|e| ends_the_run(&e)).collect();
    assert!(errors.len() >= 2, "{errors:?}");
    // Before the error of the missing page, which is of the file alone.
    ends_the_run(&file.list(&query).unwrap_err());
    // With the page's place in the region, nothing is left out: a warning, of
    // a file of which no more was asked.
    let (_, file) = watched(data, Some(5806), None);
    let selected = file.las().select(&Selection::all());
    let query = down_to(1);
    let (nodes, missing) = file.list_but_missing(&query).unwrap();
    assert_eq!(missing.count(), 1);
    assert!(nodes.iter().all(|n| file.read(n, &selected).is_ok()));
}

/// `small` with a root page that leads to `count` more pages, of nodes at depth
/// 20 along its south edge, all missing beyond the end of what can be read.
#[derive(Debug)]
struct Holes {
    memory: MemorySource,
    /// Where the first missing page starts.
    from: u64,
    reads: AtomicUsize,
}

impl Holes {
    fn open(count: u32) -> (Arc<Self>, CopcFile) {
        let mut data = bytes(&made("small"));
        // The place and the size of the root page, in the info record.
        let at = 375 + 54 + 40;
        let word = |at: usize| u64::from_le_bytes(data[at..at + 8].try_into().unwrap()) as usize;
        let (offset, size) = (word(at), word(at + 8));
        let mut root = data[offset..offset + size].to_vec();
        let start = data.len();
        let from = (start + size) as u64 + 32 * u64::from(count);
        for i in 0..count {
            // From the highest key down.
            let x = (1 << 20) - 1 - i as i32;
            root.extend([20, x, 0, 0].iter().flat_map(|v: &i32| v.to_le_bytes()));
            root.extend((from + 32 * u64::from(i)).to_le_bytes());
            root.extend([32i32, -1].iter().flat_map(|v| v.to_le_bytes()));
        }
        data[at..at + 8].copy_from_slice(&(start as u64).to_le_bytes());
        data[at + 8..at + 16].copy_from_slice(&(root.len() as u64).to_le_bytes());
        data.extend(root);
        data.resize(data.len() + 32 * count as usize, 0);
        let source = Arc::new(Self {
            memory: MemorySource::new(Location::Local("made.copc.laz".into()), data),
            from,
            reads: AtomicUsize::new(0),
        });
        let file = CopcFile::open(Arc::clone(&source) as Arc<dyn ByteSource>).unwrap();
        (source, file)
    }
}

impl ByteSource for Holes {
    fn location(&self) -> &Location {
        self.memory.location()
    }
    fn length(&self) -> Option<u64> {
        self.memory.length()
    }
    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        self.memory.read(range)
    }
    fn read_all(&self, most: u64) -> Result<Vec<u8>, Error> {
        self.memory.read_all(most)
    }
    fn read_metadata(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        let before = self.reads.fetch_add(1, Ordering::SeqCst);
        // Rather than for ever.
        assert!(before < 5000, "missing pages are asked for again");
        if range.start < self.from {
            return self.memory.read(range);
        }
        Err(Error::Request {
            url: Box::new(Url::parse("https://h.example/made.copc.laz").unwrap()),
            range: Some(range),
            failure: Failure::Refused,
            cause: "a trap".into(),
        })
    }
}

/// Each missing page is asked for once for the file, also those that are
/// counted and not named.
#[test]
fn more_missing_pages_than_are_named_are_asked_for_once() {
    for (count, named) in [(1000, 1000), (1001, 1000), (3000, 1000)] {
        let (source, file) = Holes::open(count);
        let opened = source.reads.load(Ordering::SeqCst);
        for _ in 0..2 {
            let (nodes, missing) = file.list_but_missing(&Query::default()).unwrap();
            assert!(!nodes.is_empty());
            assert_eq!(missing.count(), u64::from(count));
            assert_eq!(missing.named.len(), named);
        }
        // Every page, the root page and the one that `small` has below it.
        let asked = source.reads.load(Ordering::SeqCst) - opened;
        assert_eq!(asked, count as usize + 2);
        // Those below a depth limit are not missed.
        let (_, missing) = file.list_but_missing(&down_to(2)).unwrap();
        assert_eq!(missing.count(), 0);
        let asked = source.reads.load(Ordering::SeqCst) - opened;
        assert_eq!(asked, count as usize + 2);
    }
}

/// A page that is not read because the run has ended, by a cancel or by a
/// panic of the scheduler, or because a local file cannot be read any more
/// (D162), is not a missing one (IO-17): the query ends with that error, and a
/// later one reads that page again, but not those that were parsed (D135).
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
    let failed: Ended = |_, range| Error::File {
        path: "made.copc.laz".into(),
        range: Some(range),
        error: std::io::Error::other("the disk failed"),
    };
    for ended in [cancelled, panicked, failed] {
        let (source, file) = watched(bytes(&made("small")), Some(5806), Some(ended));
        let url = Url::parse("https://h.example/made.copc.laz").unwrap();
        let expected = ended(Box::new(url), 0..1);
        let same = |e: &Error| std::mem::discriminant(e) == std::mem::discriminant(&expected);
        // The root page once, and the one that fails each time.
        for reads in [2, 3] {
            let e = file.list_but_missing(&Query::default()).unwrap_err();
            assert!(same(&e), "{e}");
            assert_eq!(file.missing().0.count(), 0);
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
