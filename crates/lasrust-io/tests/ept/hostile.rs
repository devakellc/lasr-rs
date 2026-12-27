//! Hierarchies that lie, and mutations of the files of the fixtures through
//! the bodies of the fuzz targets, in bounded time.

use std::fs;

use lasrust_core::cloud::PointCloud;
use lasrust_core::grid::BoundingBox;
use lasrust_io::ept::{EptHierarchy, EptKey, EptQuery};

use super::budget::unmetered;
use super::{Copy, MULTI, SYNTHETIC, fuzz_ept, golden, key, keys, open, read_all, sources};

/// Two pages that list one node, and a page that lists nodes of another: each
/// node is read once. lasR reads the tile twice (V121).
#[test]
fn a_node_listed_in_two_pages_is_read_once() {
    let copy = Copy::new("twice", SYNTHETIC);
    copy.page(
        "0-0-0-0",
        r#"{"0-0-0-0":31,"1-0-0-0":71,"1-1-0-0":-1,"2-1-0-0":639,"2-1-0-1":7,
            "2-1-1-0":847,"2-1-1-1":53,"2-2-0-0":700}"#,
    );
    let ept = open(&copy.location());
    let clouds = read_all(&ept);
    assert_eq!(clouds.iter().map(PointCloud::len).sum::<usize>(), 3002);
    let nodes = ept.nodes(&sources(), &EptQuery::default()).unwrap();
    assert_eq!(nodes.len(), 10);
    // The larger count.
    let node = nodes.iter().find(|n| n.key() == key("2-2-0-0")).unwrap();
    assert_eq!(node.points(), 706);
}

/// Walks a hierarchy whose pages are given by `page`; returns the pages
/// asked for, in rounds, and the nodes.
fn walk(page: impl Fn(EptKey) -> String, query: EptQuery) -> (Vec<Vec<String>>, Vec<String>) {
    let mut hierarchy = EptHierarchy::new([0.0, 0.0, 0.0, 8.0, 8.0, 8.0]);
    let mut walk = hierarchy.walk(query);
    let mut rounds = Vec::new();
    loop {
        let wanted = walk.wanted();
        if wanted.is_empty() {
            return (rounds, keys(&walk.finish()));
        }
        for &key in &wanted {
            walk.page(key, page(key).as_bytes()).unwrap();
        }
        rounds.push(wanted.iter().map(EptKey::to_string).collect());
    }
}

/// A page that two others lead to is asked for once, the pages of one round
/// together, and those at the depth limit are read.
#[test]
fn pages_are_asked_for_once_in_rounds() {
    let page = |key: EptKey| {
        let text = match key.to_string().as_str() {
            "0-0-0-0" => r#"{"0-0-0-0":1,"1-0-0-0":-1,"1-1-1-1":-1,"2-0-0-0":-1,"3-0-0-1":-1}"#,
            "1-0-0-0" => r#"{"1-0-0-0":2,"2-0-0-0":-1,"3-0-0-1":-1}"#,
            "1-1-1-1" => r#"{"1-1-1-1":0,"2-3-3-3":4,"3-6-6-6":-1}"#,
            "2-0-0-0" => r#"{"2-0-0-0":0,"3-0-0-1":-1}"#,
            "3-0-0-1" => r#"{"3-0-0-1":3}"#,
            "3-6-6-6" => r#"{"3-6-6-6":6}"#,
            other => panic!("{other}"),
        };
        text.to_owned()
    };
    let (rounds, nodes) = walk(page, EptQuery::default());
    assert_eq!(
        rounds,
        [
            vec!["0-0-0-0"],
            vec!["1-0-0-0", "1-1-1-1", "2-0-0-0", "3-0-0-1"],
            vec!["3-6-6-6"]
        ]
    );
    assert_eq!(
        nodes,
        ["0-0-0-0", "1-0-0-0", "2-3-3-3", "3-0-0-1", "3-6-6-6"]
    );
    let query = EptQuery {
        region: None,
        depth: Some(1),
    };
    let (rounds, nodes) = walk(page, query);
    assert_eq!(rounds.len(), 2);
    assert_eq!(nodes, ["0-0-0-0", "1-0-0-0"]);
}

/// A page lists its own node, with its count, and nodes below it: a query
/// that does not reach a page's node does not read the page, so that any
/// other node in it would be missing without a word. The root page alone need
/// not list its node.
#[test]
fn a_page_lists_its_node_and_those_below_it() {
    let given = |page: &str, text: &str| {
        let mut hierarchy = EptHierarchy::new([0.0, 0.0, 0.0, 8.0, 8.0, 8.0]);
        let mut walk = hierarchy.walk(EptQuery::default());
        assert_eq!(walk.wanted(), [EptKey::ROOT]);
        let root = format!(r#"{{"{page}":-1}}"#);
        walk.page(EptKey::ROOT, root.as_bytes()).unwrap();
        let page = key(page);
        assert_eq!(walk.wanted(), [page]);
        walk.page(page, text.as_bytes())
    };
    for text in [
        r#"{"2-1-2-3":0}"#,
        r#"{"3-3-5-7":1,"2-1-2-3":2,"4-4-8-12":-1}"#,
    ] {
        given("2-1-2-3", text).unwrap();
    }
    for (text, expected) in [
        (
            r#"{"2-1-2-3":2,"2-1-2-2":5}"#,
            "2-1-2-2, which is not below",
        ),
        (
            r#"{"2-1-2-3":2,"3-1-5-7":5}"#,
            "3-1-5-7, which is not below",
        ),
        (
            r#"{"2-1-2-3":2,"3-3-3-7":-1}"#,
            "3-3-3-7, which is not below",
        ),
        (
            r#"{"2-1-2-3":2,"3-3-5-5":5}"#,
            "3-3-5-5, which is not below",
        ),
        (
            r#"{"2-1-2-3":2,"1-0-1-1":5}"#,
            "1-0-1-1, which is not below",
        ),
        ("{}", "how many points its own node 2-1-2-3 holds"),
        (r#"{"3-3-5-7":1}"#, "how many points its own node 2-1-2-3"),
    ] {
        let reason = given("2-1-2-3", text).unwrap_err().to_string();
        assert!(reason.contains(expected), "{text}: {reason}");
    }
    let mut hierarchy = EptHierarchy::new([0.0, 0.0, 0.0, 8.0, 8.0, 8.0]);
    let mut root = hierarchy.walk(EptQuery::default());
    root.wanted();
    root.page(EptKey::ROOT, br#"{"1-0-0-0":4}"#).unwrap();
    assert_eq!(keys(&root.finish()), ["1-0-0-0"]);
}

/// The cube of a node touches a region at each of its four edges (IO-34),
/// tested here without the half step that a dataset adds.
#[test]
fn cubes_are_closed_on_every_edge() {
    let query = |region: [f64; 4]| EptQuery {
        region: Some(BoundingBox::new(region[0], region[1], region[2], region[3]).unwrap()),
        depth: None,
    };
    let page = |_| r#"{"2-1-1-0":5}"#.to_owned();
    // The cube is [2, 4] in X and Y.
    let found = |region| walk(page, query(region)).1.len();
    for region in [
        [4.0, 3.0, 5.0, 3.0],
        [1.0, 3.0, 2.0, 3.0],
        [3.0, 4.0, 3.0, 5.0],
        [3.0, 1.0, 3.0, 2.0],
        [3.0, 3.0, 3.0, 3.0],
    ] {
        assert_eq!(found(region), 1, "{region:?}");
    }
    for region in [
        [4.001, 3.0, 5.0, 3.0],
        [1.0, 3.0, 1.999, 3.0],
        [3.0, 4.001, 3.0, 5.0],
        [3.0, 1.0, 3.0, 1.999],
    ] {
        assert_eq!(found(region), 0, "{region:?}");
    }
}

/// Counts are read from their digits: a number near a whole one, or near -1,
/// is neither, and no count is rounded.
#[test]
fn counts_of_a_page_are_read_exactly() {
    let given = |count: &str| {
        let mut hierarchy = EptHierarchy::new([0.0, 0.0, 0.0, 8.0, 8.0, 8.0]);
        let mut walk = hierarchy.walk(EptQuery::default());
        walk.wanted();
        let page = format!(r#"{{"0-0-0-0":1,"1-0-0-0":{count}}}"#);
        walk.page(EptKey::ROOT, page.as_bytes())
            .map_err(|fault| fault.to_string())?;
        let pages = walk.wanted().len();
        Ok::<_, String>((pages, walk.finish().get(1).map(|node| node.points())))
    };
    assert_eq!(given("9007199254740993.0"), Ok((0, Some((1 << 53) + 1))));
    assert_eq!(given("-1.0"), Ok((1, None)));
    for near in ["-1.0000000000000000001", "706.0000000000000001", "-1e-400"] {
        let reason = given(near).unwrap_err();
        assert!(reason.contains("neither a whole number nor -1"), "{reason}");
    }
}

/// What counts as left out by its cube: a node with points, or a page, no
/// deeper than the limit, away from the region.
#[test]
fn nodes_say_whether_others_were_left_out() {
    // The region lies in 1-0-0-0; 1-1-1-1 and what is below it is away.
    let left_out = |others: &str, depth: Option<u32>| {
        let mut hierarchy = EptHierarchy::new([0.0, 0.0, 0.0, 8.0, 8.0, 8.0]);
        let page = format!(r#"{{"0-0-0-0":5,"1-0-0-0":5{others}}}"#);
        let mut walk = hierarchy.walk(EptQuery {
            region: BoundingBox::new(1.0, 1.0, 2.0, 2.0).ok(),
            depth,
        });
        walk.wanted();
        walk.page(EptKey::ROOT, page.as_bytes()).unwrap();
        let nodes = walk.finish();
        assert_eq!(keys(&nodes), ["0-0-0-0", "1-0-0-0"]);
        let all = nodes[0].others_left_out();
        assert!(nodes.iter().all(|node| node.others_left_out() == all));
        all
    };
    assert!(!left_out("", None));
    assert!(left_out(r#","1-1-1-1":1"#, None));
    assert!(left_out(r#","1-1-1-1":-1"#, None));
    assert!(!left_out(r#","1-1-1-1":0"#, None));
    assert!(left_out(r#","2-3-3-3":1"#, Some(2)));
    assert!(!left_out(r#","2-3-3-3":1"#, Some(1)));
}

/// A page for each node down to the deepest key there is, and none deeper.
#[test]
fn the_deepest_tree_ends() {
    let page = |key: EptKey| {
        let depth = key.depth();
        match depth {
            EptKey::MAX_DEPTH => format!(r#"{{"{key}":7}}"#),
            _ => format!(
                r#"{{"{key}":7,"{}-{x}-{x}-{x}":-1}}"#,
                depth + 1,
                x = (1u64 << (depth + 1)) - 1
            ),
        }
    };
    let (rounds, nodes) = walk(page, EptQuery::default());
    assert_eq!((rounds.len(), nodes.len()), (32, 32));
    let last = key(nodes.last().unwrap());
    let cube = last.cube([0.0, 0.0, 0.0, 8.0, 8.0, 8.0]);
    assert_eq!(cube[3], 8.0);
    assert!(cube[0] < 8.0);
    assert!(EptKey::parse("32-0-0-0").is_none());
}

#[test]
fn keys_are_read_as_ept_writes_them() {
    for text in ["0-0-0-0", "1-1-0-1", "10-1023-0-7"] {
        assert_eq!(key(text).to_string(), text);
    }
    for text in [
        "",
        "0-0-0",
        "0-0-0-0-0",
        "0-0-0-1",
        "1-2-0-0",
        "1-0-0-01",
        "1-0-0-+1",
        "1-0-0--1",
        "1-0-0-",
        " 1-0-0-0",
        "1-0-0-0 ",
        "1-0-0-0x",
        "4294967296-0-0-0",
        "31-2147483648-0-0",
    ] {
        assert_eq!(EptKey::parse(text), None, "{text}");
    }
}

/// The JSON files of the datasets of the tests, and the seeds of the targets.
fn files() -> Vec<Vec<u8>> {
    let mut files = Vec::new();
    for dataset in [SYNTHETIC, MULTI] {
        let dir = golden::path(dataset);
        files.push(fs::read(dir.join("ept.json")).unwrap());
        let pages = fs::read_dir(dir.join("ept-hierarchy")).unwrap();
        let mut pages: Vec<_> = pages.map(|page| page.unwrap().path()).collect();
        pages.sort();
        files.extend(pages.iter().map(|page| fs::read(page).unwrap()));
    }
    // The pages of a dataset in one text, as the target reads them.
    files.push(files[1..3].join(&b';'));
    let seeds = fs::read_dir(golden::path("fuzz/seeds/ept")).unwrap();
    for seed in seeds {
        files.push(fs::read(seed.unwrap().path()).unwrap());
    }
    files
}

/// Files cut at every byte, and 40,000 with bytes changed, removed or
/// repeated: the properties of the fuzz targets hold.
#[test]
fn mutated_files_keep_the_properties_of_the_targets() {
    let files: Vec<_> = files().into_iter().filter(|f| f.len() < 8000).collect();
    let run = |data: &[u8]| {
        let info = fuzz_ept::info(data, unmetered);
        let page = fuzz_ept::hierarchy(data, unmetered);
        assert!(!(info && page));
        (info, page)
    };
    let (mut infos, mut pages) = (0, 0);
    for file in &files {
        let (info, page) = run(file);
        infos += usize::from(info);
        pages += usize::from(page);
        for end in 0..file.len() {
            run(&file[..end]);
        }
    }
    assert!(infos >= 2 && pages >= 3, "{infos} {pages}");
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % below as u64) as usize
    };
    let bytes = b"0123456789-{}[],:\"\\ .eEn";
    let mut kept = 0;
    for round in 0..40_000 {
        let mut data = files[round % files.len()].clone();
        for _ in 0..=next(3) {
            let at = next(data.len());
            match next(4) {
                0 => data[at] = bytes[next(bytes.len())],
                1 => data[at] = next(256) as u8,
                2 => {
                    data.remove(at);
                }
                _ => {
                    let end = (at + next(24)).min(data.len());
                    let part = data[at..end].to_vec();
                    data.splice(at..at, part);
                }
            }
        }
        let (info, page) = run(&data);
        kept += usize::from(info || page);
    }
    // Neither all refused nor all taken: the mutations reach the parsers.
    assert!((4_000..36_000).contains(&kept), "{kept}");
}
