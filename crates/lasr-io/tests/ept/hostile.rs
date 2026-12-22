//! Hierarchies that lie, and mutations of the files of the fixtures through
//! the bodies of the fuzz targets, in bounded time.

use std::fs;

use lasr_core::cloud::PointCloud;
use lasr_core::grid::BoundingBox;
use lasr_io::ept::{EptHierarchy, EptKey, EptQuery};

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
    let node = nodes.iter().find(|n| n.key == key("2-2-0-0")).unwrap();
    assert_eq!(node.points, 706);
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

/// Pages that point to each other, and all to the root: each is asked for
/// once, those of one round together, and the walk ends.
#[test]
fn pages_that_point_to_each_other_end() {
    let page = |key: EptKey| {
        let text = match key.to_string().as_str() {
            "0-0-0-0" => r#"{"0-0-0-0":1,"1-0-0-0":-1,"1-1-1-1":-1}"#,
            "1-0-0-0" => r#"{"0-0-0-0":-1,"1-0-0-0":2,"1-1-1-1":-1,"2-0-0-0":-1}"#,
            "1-1-1-1" => r#"{"1-0-0-0":-1,"2-3-3-3":4}"#,
            "2-0-0-0" => r#"{"0-0-0-0":-1,"1-0-0-0":-1,"2-0-0-0":0}"#,
            other => panic!("{other}"),
        };
        text.to_owned()
    };
    let (rounds, nodes) = walk(page, EptQuery::default());
    assert_eq!(
        rounds,
        [vec!["0-0-0-0"], vec!["1-0-0-0", "1-1-1-1"], vec!["2-0-0-0"]]
    );
    assert_eq!(nodes, ["0-0-0-0", "1-0-0-0", "2-3-3-3"]);
    // At depth 1 the pages of depth 1 are read, and none below.
    let query = EptQuery {
        region: None,
        depth: Some(1),
    };
    let (rounds, nodes) = walk(page, query);
    assert_eq!(rounds.len(), 2);
    assert_eq!(nodes, ["0-0-0-0", "1-0-0-0"]);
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
        for page in fs::read_dir(dir.join("ept-hierarchy")).unwrap() {
            files.push(fs::read(page.unwrap().path()).unwrap());
        }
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
