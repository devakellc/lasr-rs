//! The bodies of the fuzz targets of the EPT reader (QR-8, IO-37 to IO-39):
//! an `ept.json` and a hierarchy file read from arbitrary bytes, through the
//! public interface of `lasrust-io`.
//!
//! The property is that nothing panics, hangs or allocates out of proportion
//! to the input, and that what is read is what a tree of the same JSON holds,
//! read here in the plainest way: the reader makes no such tree. For a
//! hierarchy, also that the walk ends whatever its pages point to, that it
//! asks for no page twice, and that it gives each node once, in order.
//!
//! The tiles of a dataset are LAZ files, which `laz.rs` reads.
//!
//! Compiled into the tests of `lasrust-io` too, as `las.rs` is.

use std::collections::{BTreeMap, HashSet};
use std::fmt::{self, Write as _};

use lasrust_core::grid::BoundingBox;
use lasrust_io::ept::{EptFault, EptHierarchy, EptInfo, EptKey, EptNode, EptQuery, PageFault};
use serde_json::Value;

use super::budget::{Budget, Meter};

/// Of reading an `ept.json`, or printing what it gives: the WKT, decoded into
/// a text that grows. The most measured is 1.5 a byte
/// (`fuzz/seeds/ept/budget_text.json`).
const INFO: Budget = Budget::new(4).with_fixed(16 << 10);

/// Of making its CRS: that of parsing a WKT, as for a LAS file.
const CRS: Budget = Budget::new(100);

/// Of taking a page: its entries, of 32 bytes for 12 of text at least, and
/// the sets of the nodes and pages it gives. The most measured is 7.4 a byte
/// (`fuzz/seeds/ept/budget_nodes.json`). A tree of a page takes 9 a byte and
/// more by itself, so that one made beside them, or instead, is a finding.
const PAGE: Budget = Budget::new(8).with_fixed(4 << 10);

/// Of listing the nodes: 24 bytes for 12 of text at least.
const NODES: Budget = Budget::new(4).with_fixed(16 << 10);

/// The most pages that an input is given for.
const PAGES: usize = 8;

/// Takes what is printed and keeps none of it.
struct Discard;

impl fmt::Write for Discard {
    fn write_str(&mut self, _: &str) -> fmt::Result {
        Ok(())
    }
}

/// The JSON of an input as a tree, a byte-order mark passed over.
fn tree(data: &[u8]) -> Option<Value> {
    serde_json::from_slice(data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data)).ok()
}

/// Reads `data` as an `ept.json` and makes its CRS. Returns whether it is
/// one.
pub fn info(data: &[u8], meter: Meter) -> bool {
    let n = data.len();
    let parsed = INFO.run(meter, "reading an ept.json", n, || EptInfo::parse(data));
    let tree = tree(data);
    let info = match parsed {
        Ok(info) => info,
        Err(EptFault::Invalid(reason) | EptFault::Unsupported(reason)) => {
            assert!(!reason.is_empty() && reason.len() < 300, "{reason}");
            return false;
        }
    };
    let Some(tree) = tree else {
        // A value that a tree cannot hold, such as 1e999, in a member that is
        // not read.
        return true;
    };
    assert_eq!(tree["dataType"], "laszip");
    assert!(tree["hierarchyType"].is_null() || tree["hierarchyType"] == "json");
    let numbers = |value: &Value| -> Option<Vec<f64>> {
        value.as_array()?.iter().map(Value::as_f64).collect()
    };
    let cube = info.cube();
    assert_eq!(numbers(&tree["bounds"]).as_deref(), Some(&cube[..]));
    let declared = numbers(&tree["boundsConforming"]);
    let ignored = info.ignored().contains(&"boundsConforming");
    if tree["boundsConforming"].is_null() || ignored {
        assert_eq!(info.bounds(), cube);
    } else {
        assert_eq!(declared.as_deref(), Some(&info.bounds()[..]));
    }
    if let Some(count) = tree["points"].as_u64() {
        assert_eq!(info.point_count(), Some(count));
    }
    let crs = CRS.run(meter, "the CRS of an ept.json", n, || info.crs(None));
    if let Some(wkt) = tree["srs"]["wkt"].as_str().filter(|w| !w.trim().is_empty()) {
        let crs = crs.expect("the CRS of srs.wkt");
        assert_eq!(crs.wkt(), Some(wkt.as_bytes()));
    }
    INFO.run(meter, "printing an ept.json", n, || {
        let _ = write!(Discard, "{info:?}");
    });
    true
}

/// Reads `data` as the pages of a dataset, one after the other between
/// semicolons, which no JSON holds outside of its strings: the first is the
/// root page, the others those it leads to, in the order they are asked for,
/// again and again. Selects nodes of them: all, then those of the first depths
/// in a region. Returns whether the first is a page.
pub fn hierarchy(data: &[u8], meter: Meter) -> bool {
    let cube = [0.0, 0.0, 0.0, 1024.0, 1024.0, 1024.0];
    let texts: Vec<&[u8]> = data.split(|&b| b == b';').collect();
    let mut hierarchy = EptHierarchy::new(cube);
    let mut taken = Vec::new();
    let Some(all) = select(
        &mut hierarchy,
        EptQuery::default(),
        &texts,
        &mut taken,
        data.len(),
        meter,
    ) else {
        return false;
    };
    // The nodes of the pages taken, each with its largest count.
    let mut expected = BTreeMap::new();
    let mut exact = true;
    for text in taken {
        let tree = tree(text).expect("the JSON of a page that was read");
        for (name, value) in tree.as_object().expect("the object of a page") {
            let numbers: Vec<u32> = name.split('-').map(|n| n.parse().unwrap()).collect();
            let [depth, x, y, z] = numbers[..] else {
                panic!("a page with the member {name}");
            };
            assert_eq!(format!("{depth}-{x}-{y}-{z}"), *name);
            let count = value.as_f64().expect("a count");
            assert!(count >= 0.0 || count == -1.0, "the count {count}");
            if count > 0.0 {
                // A count with a point or an exponent is rounded in the tree.
                exact &= value.is_u64();
                let count = value.as_u64().unwrap_or(count as u64);
                let known = expected.entry((depth, x, y, z)).or_default();
                *known = count.max(*known);
            }
        }
    }
    let found: BTreeMap<_, _> = all
        .iter()
        .map(|node| {
            let [x, y, z] = node.key().place();
            ((node.key().depth(), x, y, z), node.points())
        })
        .collect();
    let near = |nodes: &BTreeMap<_, u64>| -> Vec<_> {
        nodes.iter().map(|(&key, &n)| (key, n as f64)).collect()
    };
    assert_eq!(near(&found), near(&expected), "the nodes of the pages");
    assert!(!exact || found == expected, "the counts of the pages");

    let sum = data.iter().fold(0u8, |sum, b| sum.wrapping_add(*b));
    let edge = f64::from(sum) * 4.0;
    let region = BoundingBox::new(edge, edge / 2.0, edge + 64.0, edge / 2.0).expect("a box");
    let query = EptQuery {
        region: Some(region),
        depth: Some(u32::from(sum % 8)),
    };
    let some = select(
        &mut hierarchy,
        query,
        &[],
        &mut Vec::new(),
        data.len(),
        meter,
    )
    .expect("pages that are known");
    // A side of a cube that is one of the root cube is open.
    let touches = |node: &EptNode| {
        let mut c = node.key().cube(cube);
        for side in &mut c {
            *side = match *side {
                0.0 => f64::NEG_INFINITY,
                1024.0 => f64::INFINITY,
                inner => inner,
            };
        }
        Some(node.key().depth()) <= query.depth
            && c[0] <= region.xmax()
            && c[3] >= region.xmin()
            && c[1] <= region.ymax()
            && c[4] >= region.ymin()
    };
    // A page lists nodes below its own, so that one that touches the region
    // is reached through nodes that do: every node, with its count, is found,
    // whatever the pages.
    let named = |node: &EptNode| (node.key(), node.points());
    let kept = all.iter().filter(|node| touches(node)).map(named);
    // Each says that others were left out when one of the depths asked for was.
    let away = |node: &EptNode| Some(node.key().depth()) <= query.depth && !touches(node);
    let left_out = all.iter().any(away);
    assert!(some.iter().all(|node| node.others_left_out() || !left_out));
    let some: Vec<_> = some.iter().map(named).collect();
    assert_eq!(kept.collect::<Vec<_>>(), some, "the nodes of a region");
    true
}

/// The nodes of a query of a dataset whose pages are `texts`, none of which is
/// needed when there are none; `None` when the first is no page. Adds the
/// texts of the pages read to `taken`. The input is `len` bytes long.
fn select<'t>(
    hierarchy: &mut EptHierarchy,
    query: EptQuery,
    texts: &[&'t [u8]],
    taken: &mut Vec<&'t [u8]>,
    len: usize,
    meter: Meter,
) -> Option<Vec<EptNode>> {
    let mut walk = hierarchy.walk(query);
    let mut asked = HashSet::new();
    let mut size = 0;
    loop {
        let wanted = walk.wanted();
        if wanted.is_empty() {
            break;
        }
        for key in wanted {
            assert!(!texts.is_empty(), "{key} is read for a smaller query");
            let text = match asked.len() {
                0 => texts[0],
                n => texts[(1 + (n - 1) % (texts.len() - 1).max(1)) % texts.len()],
            };
            assert!(asked.insert(key), "the page {key} is asked for again");
            if asked.len() > PAGES {
                walk.leave_out(key);
                continue;
            }
            size += text.len();
            // The sets grow with every page given.
            match PAGE.run(meter, "reading a page", size, || walk.page(key, text)) {
                Ok(()) => taken.push(text),
                Err(PageFault::TooLarge(reason)) => panic!("{reason}"),
                Err(PageFault::Invalid(reason)) => {
                    assert!(!reason.is_empty() && reason.len() < 300, "{reason}");
                    if key == EptKey::ROOT {
                        return None;
                    }
                    walk.leave_out(key);
                }
            }
        }
    }
    let nodes = NODES.run(meter, "listing the nodes", size.max(len), || walk.finish());
    assert!(nodes.windows(2).all(|pair| pair[0].key() < pair[1].key()));
    assert!(nodes.iter().all(|node| node.points() > 0));
    Some(nodes)
}
