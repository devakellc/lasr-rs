//! The hierarchy of a COPC file that is written: an entry for each node and
//! for each of their ancestors, in pages of at most [`MOST_ENTRIES`].
//!
//! A page holds the root of a subtree of the octree and what lies below it,
//! but for the subtrees that have pages of their own, for each of which it has
//! a pointer. From the deepest nodes up, a node whose subtree does not fit in
//! a page gives the largest subtree of a child its own page until it does: at
//! most eight pointers and the node itself always fit. The result is a
//! function of the keys alone.

use super::hierarchy::{ENTRY, MAX_DEPTH, MAX_HIERARCHY, VoxelKey};

/// The most entries of a page (IO-69).
pub(super) const MOST_ENTRIES: u32 = 4_096;
/// The most entries of all pages, more than which lasr-rs does not read
/// (D87).
pub(super) const MOST_IN_FILE: usize = (MAX_HIERARCHY / ENTRY as u64) as usize;

/// What the entry of a node says beside its key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Place {
    pub(super) start: u64,
    /// At most 2³¹ − 1, as the points.
    pub(super) size: u32,
    pub(super) points: u32,
}

/// Whether a key names a node of an octree.
pub(super) fn is_node(key: VoxelKey) -> bool {
    key.depth <= MAX_DEPTH as u32
        && [key.x, key.y, key.z]
            .iter()
            .all(|&v| u64::from(v) < 1 << key.depth)
}

fn parent(key: VoxelKey) -> Option<VoxelKey> {
    Some(VoxelKey {
        depth: key.depth.checked_sub(1)?,
        x: key.x >> 1,
        y: key.y >> 1,
        z: key.z >> 1,
    })
}

fn children(key: VoxelKey) -> impl Iterator<Item = VoxelKey> {
    (0..8).map(move |i| VoxelKey {
        depth: key.depth + 1,
        x: key.x << 1 | i >> 2,
        y: key.y << 1 | i >> 1 & 1,
        z: key.z << 1 | i & 1,
    })
}

/// The pages of a hierarchy, one after the other, the root page first.
#[derive(Debug, PartialEq)]
pub(super) struct Pages {
    pub(super) bytes: Vec<u8>,
    /// The bytes of the root page.
    pub(super) root: u64,
}

/// The pages of the nodes `nodes`, in increasing order of their keys, when
/// the first byte of them goes to `at` in the file, each of at most `most`
/// entries, 9 or more: [`MOST_ENTRIES`], but in tests. Without a node, a root
/// of no point (IO-69). `Err` is the number of entries when they are more than
/// `most_in_file`.
pub(super) fn pages(
    mut nodes: Vec<(VoxelKey, Place)>,
    at: u64,
    most: u32,
    most_in_file: usize,
) -> Result<Pages, usize> {
    debug_assert!(most >= 9 && nodes.is_sorted_by(|a, b| a.0 < b.0));
    // The ancestors that hold no point: those of a depth, from the deepest.
    let mut missing: Vec<VoxelKey> = Vec::new();
    let find = |nodes: &[(VoxelKey, Place)], key| nodes.binary_search_by_key(&key, |n| n.0);
    let mut above: Vec<VoxelKey> = Vec::new();
    let mut end = nodes.len();
    let deepest = nodes.last().map_or(0, |n| n.0.depth);
    for depth in (1..=deepest).rev() {
        let start = nodes[..end].partition_point(|n| n.0.depth < depth);
        let mut parents: Vec<VoxelKey> = nodes[start..end]
            .iter()
            .map(|n| n.0)
            .chain(above)
            .filter_map(parent)
            .collect();
        parents.sort_unstable();
        parents.dedup();
        parents.retain(|&key| find(&nodes, key).is_err());
        missing.extend(&parents);
        above = parents;
        end = start;
    }
    if nodes.is_empty() {
        missing.push(VoxelKey::ROOT);
    }
    nodes.extend(missing.into_iter().map(|key| (key, Place::default())));
    nodes.sort_unstable_by_key(|n| n.0);
    if nodes.len() > most_in_file {
        return Err(nodes.len());
    }

    // The entries of the subtree of each node in the page of the node.
    let mut entries = vec![1u32; nodes.len()];
    let mut has_page = vec![false; nodes.len()];
    has_page[0] = true;
    let mut below: Vec<(u32, usize)> = Vec::with_capacity(8);
    for i in (0..nodes.len()).rev() {
        let key = nodes[i].0;
        if key.depth == deepest {
            continue;
        }
        below.clear();
        below.extend(
            children(key)
                .filter_map(|child| find(&nodes, child).ok())
                .map(|child| (entries[child], child)),
        );
        // The largest first, and of equal ones that of the smallest key.
        below.sort_unstable_by_key(|&(n, child)| (std::cmp::Reverse(n), child));
        let mut total = 1 + below.iter().map(|b| b.0).sum::<u32>();
        for &(n, child) in &below {
            if total <= most {
                break;
            }
            has_page[child] = true;
            total -= n - 1;
        }
        entries[i] = total;
    }
    let count = nodes.len() + has_page.iter().filter(|&&p| p).count() - 1;
    if count > most_in_file {
        return Err(count);
    }

    // Where the next entry of each page goes, by the node of the page.
    let mut next = vec![0usize; nodes.len()];
    let mut offset = 0;
    for i in 0..nodes.len() {
        if has_page[i] {
            next[i] = offset;
            offset += entries[i] as usize * ENTRY;
        }
    }
    let starts = next.clone();
    let mut bytes = vec![0; offset];
    let mut put = |page: usize, key: VoxelKey, start: u64, size: u32, count: i32| {
        let entry = &mut bytes[next[page]..next[page] + ENTRY];
        let words = [key.depth, key.x, key.y, key.z];
        for (to, word) in entry.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            to.copy_from_slice(&word.to_le_bytes());
        }
        entry[16..24].copy_from_slice(&start.to_le_bytes());
        entry[24..28].copy_from_slice(&size.to_le_bytes());
        entry[28..].copy_from_slice(&count.to_le_bytes());
        next[page] += ENTRY;
    };
    // The page of each node, that of its parent when it has none of its own.
    let mut page = vec![0usize; nodes.len()];
    for i in 0..nodes.len() {
        let (key, place) = nodes[i];
        // Every ancestor is among the nodes.
        let above = parent(key).and_then(|p| find(&nodes, p).ok());
        let of_parent = above.map_or(0, |p| page[p]);
        page[i] = if has_page[i] { i } else { of_parent };
        if has_page[i] && i > 0 {
            let size = entries[i] * ENTRY as u32;
            put(of_parent, key, at + starts[i] as u64, size, -1);
        }
        put(page[i], key, place.start, place.size, place.points as i32);
    }
    Ok(Pages {
        bytes,
        root: u64::from(entries[0]) * ENTRY as u64,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn key(depth: u32, x: u32, y: u32, z: u32) -> VoxelKey {
        VoxelKey { depth, x, y, z }
    }

    /// Every entry of a page, and the pages it points to, by their node.
    fn read(pages: &[u8], at: u64) -> Vec<([i32; 4], u64, i32, i32)> {
        let word = |i: usize| i32::from_le_bytes(pages[i..i + 4].try_into().unwrap());
        (at as usize..pages.len())
            .step_by(32)
            .map(|i| {
                (
                    [word(i), word(i + 4), word(i + 8), word(i + 12)],
                    u64::from_le_bytes(pages[i + 16..i + 24].try_into().unwrap()),
                    word(i + 24),
                    word(i + 28),
                )
            })
            .collect()
    }

    /// The place, the size and the points of the entry of each key.
    type Entries = BTreeMap<[i32; 4], (u64, i32, i32)>;

    /// Walks the pages from the root, and gives the nodes and the entries of
    /// each page. A key is below that of its page.
    fn walk(made: &Pages, at: u64) -> (Entries, Vec<usize>) {
        let (mut nodes, mut sizes) = (BTreeMap::new(), Vec::new());
        let mut todo = vec![([0; 4], at, made.root as i32)];
        let mut seen = 0;
        while let Some((of, start, size)) = todo.pop() {
            let from = (start - at) as usize;
            let entries = read(&made.bytes[..from + size as usize], from as u64);
            assert_eq!(entries[0].0, of);
            sizes.push(entries.len());
            seen += size as usize;
            for (k, start, size, count) in entries {
                let up = k[0] - of[0];
                assert!(up >= 0 && (1..4).all(|a| k[a] >> up == of[a]), "{k:?}");
                if count == -1 {
                    assert_ne!(k, of);
                    todo.push((k, start, size));
                } else {
                    assert_eq!(nodes.insert(k, (start, size, count)), None);
                }
            }
        }
        assert_eq!(seen, made.bytes.len());
        (nodes, sizes)
    }

    fn full(depth: u32) -> Vec<(VoxelKey, Place)> {
        let mut nodes = Vec::new();
        for d in 0..=depth {
            let side = 1 << d;
            for x in 0..side {
                for y in 0..side {
                    for z in 0..side {
                        let place = Place {
                            start: 1000 + nodes.len() as u64,
                            size: 1,
                            points: nodes.len() as u32 + 1,
                        };
                        nodes.push((key(d, x, y, z), place));
                    }
                }
            }
        }
        nodes
    }

    #[test]
    fn a_full_tree_is_in_pages_that_are_not_too_large() {
        for (depth, most) in [(0, 9), (1, 9), (2, 9), (3, 9), (3, 64), (4, 100), (4, 4096)] {
            let nodes = full(depth);
            let made = pages(nodes.clone(), 1 << 40, most, usize::MAX).unwrap();
            let (found, sizes) = walk(&made, 1 << 40);
            assert!(sizes.iter().all(|&s| s <= most as usize), "{sizes:?}");
            assert_eq!(sizes.len() > 1, nodes.len() > most as usize);
            assert_eq!(found.len(), nodes.len());
            for (k, p) in nodes {
                let k = [k.depth, k.x, k.y, k.z].map(|v| v as i32);
                assert_eq!(found[&k], (p.start, p.size as i32, p.points as i32));
            }
        }
    }

    /// 4,096 entries are one page, one more are two.
    #[test]
    fn a_page_is_split_at_its_limit() {
        let all = full(4);
        for (n, wanted) in [(4096, 1), (4097, 2)] {
            let made = pages(all[..n].to_vec(), 0, MOST_ENTRIES, usize::MAX).unwrap();
            assert_eq!(walk(&made, 0).1.len(), wanted, "{n}");
        }
    }

    #[test]
    fn the_ancestors_of_a_node_have_entries_without_points() {
        let deep = key(31, (1 << 31) - 1, 5, 0);
        let place = Place {
            start: 7,
            size: i32::MAX as u32,
            points: i32::MAX as u32,
        };
        for most in [9, MOST_ENTRIES] {
            let made = pages(vec![(deep, place)], 100, most, usize::MAX).unwrap();
            let (found, _) = walk(&made, 100);
            assert_eq!(found.len(), 32);
            let empty = found.values().filter(|v| **v == (0, 0, 0)).count();
            assert_eq!(empty, 31);
            assert_eq!(found[&[31, i32::MAX, 5, 0]], (7, i32::MAX, i32::MAX));
        }
        // Two that share all but their last ancestor.
        let nodes = vec![(key(3, 0, 0, 0), place), (key(3, 2, 0, 0), place)];
        assert_eq!(
            walk(&pages(nodes, 0, 9, 99).unwrap(), 0).0.len(),
            2 + 2 + 1 + 1
        );
        // None at all.
        let made = pages(Vec::new(), 100, MOST_ENTRIES, 1).unwrap();
        assert_eq!(made.root, 32);
        assert_eq!(walk(&made, 100).0, BTreeMap::from([([0; 4], (0, 0, 0))]));
    }

    /// The pointers count too.
    #[test]
    fn more_entries_than_are_read_are_refused() {
        let nodes = full(2);
        let split = pages(nodes.clone(), 0, 9, usize::MAX).unwrap();
        let count = split.bytes.len() / 32;
        assert_eq!(count, 73 + 8);
        assert!(pages(nodes.clone(), 0, 9, count).is_ok());
        assert_eq!(pages(nodes.clone(), 0, 9, count - 1), Err(count));
        assert_eq!(pages(nodes, 0, 9, 72), Err(73));
    }
}
