//! The octree against its rules written down plainly, and against itself with
//! other orders, other memory and other threads.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use lasrust_core::attribute::Scaling;

use super::*;

/// Numbers without a pattern (SplitMix64).
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> i32 {
        (self.next() % n) as i32
    }
}

const LEN: usize = 32;

fn record(xyz: [i32; 3], number: u8, channel: u8, time: f64, extra: u16) -> [u8; LEN] {
    let mut r = [0; LEN];
    for (axis, v) in xyz.into_iter().enumerate() {
        r[4 * axis..][..4].copy_from_slice(&v.to_le_bytes());
    }
    r[14] = number;
    r[15] = channel << 4;
    r[22..30].copy_from_slice(&time.to_le_bytes());
    r[30..].copy_from_slice(&extra.to_le_bytes());
    r
}

/// Points of a scan: ground that rises, a dense spot, some that are the same.
fn scan(points: usize, seed: u64) -> Vec<[u8; LEN]> {
    let mut random = Random(seed);
    let mut all: Vec<[u8; LEN]> = Vec::new();
    for i in 0..points {
        let (x, y) = match i % 4 {
            0 => (4_000 + random.below(900), 7_000 + random.below(900)),
            _ => (random.below(10_000), random.below(10_000)),
        };
        let z = x / 20 + random.below(300);
        let number = 1 + random.below(3) as u8;
        // Few times, so that the rest of the order counts.
        let time = f64::from(random.below(50));
        all.push(record(
            [x - 5_000, y, z],
            number,
            random.below(3) as u8,
            time,
            0,
        ));
        if i % 100 == 0 {
            all.push(all[all.len() / 2]);
        }
    }
    all
}

fn scalings() -> [Scaling; 3] {
    [
        Scaling::new(0.01, 1_000.0).unwrap(),
        Scaling::new(-0.01, 0.1).unwrap(),
        Scaling::new(0.02, 0.0).unwrap(),
    ]
}

fn coordinates(r: &[u8]) -> [f64; 3] {
    std::array::from_fn(|axis| scalings()[axis].coordinate(integer(r, 4 * axis)))
}

fn bounds(records: &[[u8; LEN]]) -> [f64; 6] {
    let mut b = [f64::INFINITY; 6];
    b[3..].fill(f64::NEG_INFINITY);
    for r in records {
        for (axis, c) in coordinates(r).into_iter().enumerate() {
            b[axis] = b[axis].min(c);
            b[axis + 3] = b[axis + 3].max(c);
        }
    }
    b
}

fn tree(records: &[[u8; LEN]], options: &Options) -> Tree {
    let b = bounds(records);
    let space = Space::around(b, scalings());
    Tree::new(space, b, records.len() as u64, LEN, options)
}

/// Few points in an octant, so that small clouds make deep trees.
fn small() -> Options {
    Options {
        max_points: 300,
        ..Options::default()
    }
}

/// A store in memory, of small blocks, that says what it held at most.
#[derive(Default)]
struct Memory {
    held: AtomicU64,
    most: AtomicU64,
    takes: AtomicU64,
    /// The bytes that were put since it settled, and the most of them.
    unsettled: AtomicU64,
    most_unsettled: AtomicU64,
}

/// So much for what is sampled, whatever the passes take.
fn sampling(memory: u64) -> Sampling {
    Sampling {
        all: memory,
        least: memory,
    }
}

/// The input of `records` with this memory, and what it kept at most.
fn finish<N: Nodes<String>>(
    input: Input<&Memory>,
    records: &[[u8; LEN]],
    tree: &Tree,
    memory: u64,
    nodes: &N,
) -> Result<(), String> {
    for some in records.chunks(1_000) {
        input.add(&mut some.as_flattened().to_vec()).unwrap();
    }
    let memory = sampling(memory);
    input.finish(tree, memory, None, nodes, &|| Ok(()))?;
    Ok(())
}

const BLOCK: usize = 7 * LEN;

impl Store for &Memory {
    type List = Vec<u8>;
    type Error = String;

    fn put(&self, list: &mut Vec<u8>, records: &[u8]) -> Result<(), String> {
        assert_eq!(records.len() % LEN, 0);
        list.extend_from_slice(records);
        let n = records.len() as u64;
        self.most
            .fetch_max(self.held.fetch_add(n, Relaxed) + n, Relaxed);
        let unsettled = self.unsettled.fetch_add(n, Relaxed) + n;
        self.most_unsettled.fetch_max(unsettled, Relaxed);
        Ok(())
    }

    fn append(&self, list: &mut Vec<u8>, more: Vec<u8>) -> Result<(), String> {
        list.extend(more);
        Ok(())
    }

    fn settle(&self) -> Result<(), String> {
        self.unsettled.store(0, Relaxed);
        Ok(())
    }

    fn bytes(&self, list: &Vec<u8>) -> u64 {
        list.len() as u64
    }

    fn take(&self, list: &mut Vec<u8>, records: &mut Vec<u8>) -> Result<(), String> {
        self.takes.fetch_add(1, Relaxed);
        records.clear();
        records.extend(list.drain(..BLOCK.min(list.len())));
        self.held.fetch_sub(records.len() as u64, Relaxed);
        Ok(())
    }
}

/// The nodes in the order in which they are written.
#[derive(Default)]
struct File(Mutex<Vec<(Key, Vec<u8>)>>);

impl Nodes<String> for File {
    type Open = (Key, Vec<u8>);
    type Ready = (Key, Vec<u8>);

    fn open(&self, key: Key) -> Result<Self::Open, String> {
        Ok((key, Vec::new()))
    }

    fn add(&self, node: &mut Self::Open, records: &[u8]) -> Result<(), String> {
        node.1.extend_from_slice(records);
        Ok(())
    }

    fn end(&self, node: Self::Open) -> Result<Self::Ready, String> {
        Ok(node)
    }

    fn held(&self, node: &Self::Ready) -> u64 {
        node.1.len() as u64
    }

    fn write(&self, node: Self::Ready) -> Result<(), String> {
        self.0.lock().unwrap().push(node);
        Ok(())
    }
}

fn written(tree: &Tree, records: &[[u8; LEN]], memory: u64) -> Vec<(Key, Vec<u8>)> {
    guessed(tree, records, memory, None)
}

fn guessed(
    tree: &Tree,
    records: &[[u8; LEN]],
    memory: u64,
    guess: Option<&Tree>,
) -> Vec<(Key, Vec<u8>)> {
    let store = Memory::default();
    let input = Input::new(&store, LEN, memory, guess.cloned());
    let file = File::default();
    finish(input, records, tree, memory, &file).unwrap();
    assert_eq!(store.held.into_inner(), 0);
    let most = store.most.into_inner() as usize;
    assert!(most <= records.len() * LEN, "each point is kept once");
    file.0.into_inner().unwrap()
}

/// The rule, point after point: each cell keeps the largest hash, small octants go
/// into their parents from the deepest up, and each is sorted.
fn plainly(tree: &Tree, records: &[[u8; LEN]]) -> BTreeMap<Key, Vec<[u8; LEN]>> {
    let size = 2.0 * tree.space.halfsize();
    let low: [f64; 3] = std::array::from_fn(|a| tree.space.center()[a] - tree.space.halfsize());
    let mut left: Vec<[u8; LEN]> = records.to_vec();
    left.sort_by_key(|r| std::cmp::Reverse((hash(r), *r)));
    let mut nodes: BTreeMap<Key, Vec<[u8; LEN]>> = BTreeMap::new();
    for depth in 0..=tree.deepest {
        let edge = size / f64::from(1 << depth);
        let mut taken = BTreeSet::new();
        left.retain(|r| {
            let c = coordinates(r);
            let at = |axis: usize| {
                let k = ((c[axis] - low[axis]) / edge) as u32;
                k.min((1 << depth) - 1)
            };
            let key = Key {
                depth,
                x: at(0),
                y: at(1),
                z: at(2),
            };
            let cell = |axis: usize, k: u32| {
                let from = low[axis] + f64::from(k) * edge;
                let cell = (c[axis] - from) / (edge / f64::from(tree.grid));
                (cell as u32).min(tree.grid - 1)
            };
            let stays =
                depth == tree.deepest || taken.insert((key, cell(0, key.x), cell(1, key.y)));
            if stays {
                nodes.entry(key).or_default().push(*r);
            }
            !stays
        });
    }
    let keys: Vec<Key> = nodes.keys().copied().collect();
    for depth in (1..=tree.deepest).rev() {
        for key in keys.iter().filter(|key| key.depth == depth) {
            let parent = key.parent().unwrap();
            if nodes[key].len() < 100 && nodes[key].len() + nodes[&parent].len() <= tree.most {
                let own = nodes.remove(key).unwrap();
                nodes.get_mut(&parent).unwrap().extend(own);
            }
        }
    }
    for points in nodes.values_mut() {
        points.sort_by(|a, b| order(a, b));
    }
    nodes
}

fn by_key(nodes: &[(Key, Vec<u8>)]) -> BTreeMap<Key, Vec<[u8; LEN]>> {
    let all: BTreeMap<_, _> = nodes
        .iter()
        .map(|(key, records)| (*key, records.as_chunks().0.to_vec()))
        .collect();
    assert_eq!(all.len(), nodes.len(), "each node is written once");
    all
}

#[test]
fn the_nodes_are_those_of_the_rule() {
    let records = scan(6_000, 1);
    for options in [
        small(),
        Options {
            max_extra_depth: None,
            ..small()
        },
        Options {
            max_extra_depth: Some(0),
            density: 8,
            ..small()
        },
        Options {
            max_depth: Some(2),
            ..small()
        },
        Options {
            max_depth: Some(0),
            ..small()
        },
        // The parent may have no room for a small octant.
        Options {
            max_points: 110,
            max_depth: Some(7),
            ..small()
        },
        Options::default(),
    ] {
        let tree = tree(&records, &options);
        let expected = plainly(&tree, &records);
        // All in memory, some subtrees, one at a time, and not even one point.
        for memory in [u64::MAX, 60_000, 0] {
            let nodes = written(&tree, &records, memory);
            assert!(by_key(&nodes) == expected, "{options:?} in {memory} bytes");
        }
    }
}

/// Neither the order of the points, nor the memory, nor the threads change a byte
/// or the order of the nodes.
#[test]
fn one_file_for_the_same_points() {
    let records = scan(3_000, 2);
    for depth in 1..=7 {
        one_file(&records, depth);
    }
}

fn one_file(records: &[[u8; LEN]], depth: u32) {
    let mut records = records.to_vec();
    let tree = tree(
        &records,
        &Options {
            max_points: 60,
            max_depth: Some(depth),
            ..small()
        },
    );
    let expected = written(&tree, &records, u64::MAX);
    let first = expected
        .iter()
        .position(|(key, _)| key.depth < depth.min(3));
    let first = first.unwrap();
    assert!(expected[first..].is_sorted_by_key(|(key, _)| *key));
    assert!(
        expected[first..]
            .iter()
            .all(|(key, _)| key.depth < depth.min(3))
    );
    assert!(expected[..first].is_sorted_by_key(|(key, _)| key.above(depth.min(3))));
    let mut random = Random(3);
    for i in (1..records.len()).rev() {
        records.swap(i, random.below(i as u64 + 1) as usize);
    }
    let shuffled = records.clone();
    records.sort_by(|a, b| order(a, b));
    for threads in [1, 3] {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
        pool.build().unwrap().install(|| {
            for memory in [u64::MAX, 3_000] {
                assert!(written(&tree, &shuffled, memory) == expected);
                assert!(written(&tree, &records, memory) == expected);
            }
        });
    }
}

/// Every point is in the octant that readers compute, at edges too, where scales
/// and centres round.
#[test]
fn points_lie_in_their_octants() {
    let mut random = Random(4);
    for round in 0..60 {
        // On a lattice, so that many points are on edges.
        let side = 1 << (round % 6);
        let step = 1 + random.below(1_000);
        let records: Vec<_> = (0..300)
            .map(|_| {
                let xyz = std::array::from_fn(|_| step * random.below(side + 1));
                record(xyz, 1, 0, 0.0, 0)
            })
            .collect();
        let options = Options {
            max_points: 4,
            max_depth: Some(5),
            ..Options::default()
        };
        let tree = tree(&records, &options);
        let nodes = tree.sample(Key::ROOT, records.as_flattened(), &|| Ok::<(), ()>(()));
        for node in nodes.unwrap() {
            let cube = tree.space().cube(node.key);
            for &i in &node.points {
                let c = coordinates(&records[i as usize]);
                for axis in 0..3 {
                    assert!(
                        cube[axis] <= c[axis] && c[axis] <= cube[axis + 3],
                        "{node:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn the_cube_holds_its_box() {
    let mut random = Random(5);
    for _ in 0..2_000 {
        let mut box_ = [0.0; 6];
        for axis in 0..3 {
            let at = f64::from(random.below(1 << 30)) / 7.0 * [1.0, 1e-6, 1e6][axis];
            box_[axis] = at;
            box_[axis + 3] = at + f64::from(random.below(1_000)) / 3.0;
        }
        let space = Space::around(box_, scalings());
        assert!(space.holds(box_) && space.halfsize() > 0.0, "{box_:?}");
        // No larger than it must be.
        let side = (0..3).map(|a| box_[a + 3] - box_[a]).fold(0.02, f64::max);
        let far = box_.iter().fold(0.0f64, |m, c| m.max(c.abs()));
        assert!(2.0 * space.halfsize() <= side + 8.0 * far * f64::EPSILON);
    }
    let one = Space::around([5.0, 6.0, 7.0, 5.0, 6.0, 7.0], scalings());
    assert_eq!((one.center(), one.halfsize()), ([5.0, 6.0, 7.0], 0.01));
}

/// The depth as lasR's `EPToctree::compute_max_depth` gives it, and what is added.
#[test]
fn the_depth_follows_the_points() {
    let tile = [0.0, 0.0, 0.0, 1_000.0, 1_000.0, 60.0];
    assert_eq!(estimate(tile, 100_000, 100_000), 0);
    assert_eq!(estimate(tile, 100_001, 100_000), 1);
    assert_eq!(estimate(tile, 45_000_000, 100_000), 5);
    assert_eq!(estimate([0.0; 6], 800_000, 100_000), 1);
    let depth = |points, options: &Options| {
        let space = Space::around(tile, scalings());
        Tree::new(space, tile, points, LEN, options).deepest()
    };
    let with = |max_depth, max_extra_depth| Options {
        max_depth,
        max_extra_depth,
        ..Options::default()
    };
    assert_eq!(depth(45_000_000, &Options::default()), 6);
    assert_eq!(depth(45_000_000, &with(None, Some(0))), 5);
    assert_eq!(depth(45_000_000, &with(None, None)), 16);
    assert_eq!(depth(45_000_000, &with(Some(3), Some(4))), 3);
    assert_eq!(depth(45_000_000, &with(Some(40), None)), 16);
    assert_eq!(depth(100_000, &with(None, None)), 0);
    assert_eq!(depth(u64::MAX, &Options::default()), 11);
    // The grid never has more cells than an octant may hold points.
    for (density, max_points, grid) in [(64, 100_000, 128), (512, 100_000, 316), (128, 1, 1)] {
        let options = Options {
            density,
            max_points,
            ..Options::default()
        };
        let space = Space::around(tile, scalings());
        assert_eq!(Tree::new(space, tile, 0, LEN, &options).grid, grid);
    }
}

/// A tree that was guessed is used when it is the one of the points, and changes
/// nothing when it is another.
#[test]
fn a_guess_changes_nothing() {
    let records = scan(4_000, 8);
    let right = tree(&records, &small());
    let expected = written(&right, &records, u64::MAX);
    let mut wrong = vec![right.clone()];
    // Too few points were expected, and in a smaller box.
    wrong.push(tree(&records[..500], &small()));
    wrong.push(tree(&records[..1_500], &small()));
    let options = Options {
        max_depth: Some(1),
        ..small()
    };
    wrong.push(tree(&records, &options));
    for guess in &wrong {
        for memory in [u64::MAX, 50_000, 0] {
            let nodes = guessed(&right, &records, memory, Some(guess));
            assert!(nodes == expected, "{guess:?} in {memory} bytes");
        }
    }
    // It was begun with, so that only the points that came before wait.
    let store = Memory::default();
    let input = Input::new(&store, LEN, 0, Some(right));
    let (first, rest) = records.split_at(10);
    input.add(&mut first.as_flattened().to_vec()).unwrap();
    assert_eq!(store.held.load(Relaxed), 10 * LEN as u64);
    input.add(&mut rest.as_flattened().to_vec()).unwrap();
    assert!(store.held.load(Relaxed) < (records.len() * LEN) as u64);
}

/// Several threads give points at once, before the pass begins and in it.
#[test]
fn threads_give_points_at_once() {
    let records = scan(6_000, 11);
    let tree = tree(&records, &small());
    let expected = written(&tree, &records, u64::MAX);
    for (most, guess) in [(0, Some(&tree)), (40_000, Some(&tree)), (u64::MAX, None)] {
        let store = Memory::default();
        let input = Input::new(&store, LEN, most, guess.cloned());
        std::thread::scope(|scope| {
            for part in records.chunks(records.len() / 4) {
                let input = &input;
                scope.spawn(move || {
                    for some in part.chunks(37) {
                        input.add(&mut some.as_flattened().to_vec()).unwrap();
                    }
                });
            }
        });
        let file = File::default();
        let end = input.finish(&tree, sampling(50_000), None, &file, &|| Ok(()));
        end.unwrap();
        assert!(file.0.into_inner().unwrap() == expected, "{most} bytes");
        assert_eq!(store.held.into_inner(), 0);
    }
}

/// The numbers that sort records first are in the order of the records.
#[test]
fn the_keys_have_the_order_of_the_records() {
    let mut random = Random(12);
    let times = [
        f64::NEG_INFINITY,
        -2.5,
        -0.0,
        0.0,
        1e-310,
        2.5,
        f64::INFINITY,
        f64::NAN,
        -f64::NAN,
    ];
    let places = [i32::MIN, -65, -64, -1, 0, 1, 63, 64, i32::MAX];
    let mut one = || {
        let xyz = std::array::from_fn(|_| places[random.below(9) as usize]);
        let (number, channel) = (random.below(16) as u8, random.below(4) as u8);
        let time = times[random.below(9) as usize];
        // Half of them differ in little.
        match random.below(2) {
            0 => record(xyz, number, channel, time, 0),
            _ => record(xyz, 1, 0, 2.5, 0),
        }
    };
    for _ in 0..20_000 {
        let (a, b) = (one(), one());
        let keys = order_key(&a).cmp(&order_key(&b));
        assert!(keys.is_eq() || keys == order(&a, &b), "{a:?} {b:?}");
    }
}

#[test]
fn nothing_gives_no_node() {
    let tree = tree(&scan(10, 6), &small());
    assert!(written(&tree, &[], 0).is_empty());
    let none = tree.sample(Key::ROOT, &[], &|| Ok::<(), ()>(()));
    assert!(none.unwrap().is_empty());
}

/// Points that differ in no field that sorts have one order all the same.
#[test]
fn equal_places_are_told_apart_by_their_bytes() {
    // More than are sorted at once.
    let records: Vec<_> = (0..1_000)
        .map(|extra| record([5, 6, 7], 1, 0, 3.0, extra))
        .collect();
    let tree = tree(&records, &small());
    let turned: Vec<_> = records.iter().rev().copied().collect();
    let none = || Ok::<(), ()>(());
    let sorted = |records: &Vec<[u8; LEN]>| tree.sorted(records.as_flattened(), &none).unwrap();
    let [a, b] = [&records, &turned].map(sorted);
    assert!(a == b);
}

/// A point on the edge between octants is in the upper one, as readers have it.
#[test]
fn an_edge_belongs_to_the_upper_octant() {
    let scaling = Scaling::new(1.0, 0.0).unwrap();
    let space = Space::around([0.0, 0.0, 0.0, 8.0, 8.0, 8.0], [scaling; 3]);
    let middle = space.middle(Key::ROOT);
    assert_eq!(middle, [4.0; 3]);
    let child = |xyz| space.child(middle, &record(xyz, 1, 0, 0.0, 0));
    assert_eq!(
        [[4, 4, 4], [3, 4, 4], [4, 3, 4], [4, 4, 3]].map(child),
        [7, 3, 5, 6]
    );
}

/// Fewer than 100 points go into the octant above, when it has room for all.
#[test]
fn small_octants_are_those_of_fewer_than_100() {
    let tree = tree(&scan(10, 3), &small());
    let of = [(99, 201), (99, 202), (100, 0), (100, 200)];
    let merges = of.map(|(child, parent)| tree.merges(child, parent));
    assert_eq!(merges, [true, false, false, false]);
}

/// The check of the caller ends the work, whatever it does then. With a guess the
/// points that wait go through the pass there, without one all of them. It is asked
/// before each block that is read, so that no reading is long.
#[test]
fn a_stop_ends_it() {
    let records = scan(3_000, 9);
    let tree = tree(&records, &small());
    let mut whole = tree.clone();
    whole.deepest = 0;
    let of = [(&tree, None), (&tree, Some(&tree)), (&whole, None)];
    let all = of.map(|of| [(of, u64::MAX), (of, 0)]);
    for ((tree, guess), memory) in all.into_iter().flatten() {
        let (mut after, mut ended) = (0, false);
        while !ended {
            let calls = AtomicU64::new(0);
            let store = Memory::default();
            let input = Input::new(&store, LEN, 0, guess.cloned());
            input.add(&mut records.as_flattened().to_vec()).unwrap();
            let check = || match calls.fetch_add(1, Relaxed) {
                n if n == after => Err("stop".into()),
                _ => Ok(()),
            };
            let before = store.takes.load(Relaxed);
            let end = input.finish(tree, sampling(memory), None, &File::default(), &check);
            let calls = calls.into_inner();
            ended = calls <= after;
            assert_eq!(end.is_ok(), ended, "{after}");
            // Sorted parts of a node are read again while it is written, each to its end.
            let parts = if tree.deepest == 0 { 3 } else { 1 };
            let takes = store.takes.load(Relaxed) - before;
            assert!(!ended || calls >= takes / parts, "{calls} for {takes}");
            after += 1 + after / 4;
        }
    }
}

/// Each step over many points asks as it goes: the hashes, which points stay, and
/// where the others go.
#[test]
fn every_step_of_sampling_asks() {
    let records = scan(3_000, 11);
    let options = Options {
        max_depth: Some(1),
        ..small()
    };
    let tree = tree(&records, &options);
    let calls = AtomicU64::new(0);
    let check = || {
        calls.fetch_add(1, Relaxed);
        Ok::<(), ()>(())
    };
    tree.sample(Key::ROOT, records.as_flattened(), &check)
        .unwrap();
    assert_eq!(calls.into_inner(), 3 * records.len().div_ceil(ASK) as u64);
}

/// A single node of many points is loaded, sorted and encoded piece by piece, and the
/// check is called before each.
#[test]
fn a_large_node_asks_while_it_is_encoded() {
    let records = scan(3_000, 12);
    let mut tree = tree(&records, &small());
    tree.deepest = 0;
    let store = Memory::default();
    let input = Input::new(&store, LEN, u64::MAX, None);
    input.add(&mut records.as_flattened().to_vec()).unwrap();
    let calls = AtomicU64::new(0);
    let check = || {
        calls.fetch_add(1, Relaxed);
        Ok(())
    };
    let file = File::default();
    input
        .finish(&tree, sampling(u64::MAX), None, &file, &check)
        .unwrap();
    assert_eq!(file.0.lock().unwrap().len(), 1);
    let n = records.len();
    let steps = [
        // Each block.
        n.div_ceil(BLOCK / LEN),
        // The hashes; the node; its pieces sorted and merged; and encoded.
        n.div_ceil(ASK),
        1,
        n.div_ceil(PIECE),
        n.div_ceil(ASK),
        (n * LEN).div_ceil(super::write::OUT),
    ];
    assert_eq!(calls.into_inner(), steps.iter().sum::<usize>() as u64);
}

/// A node of more points than one is to have counts in full, in memory and in parts.
#[test]
fn a_large_node_is_counted() {
    let records = scan(3_000, 14);
    let bytes = (records.len() * LEN) as u64;
    let mut tree = tree(&records, &small());
    tree.deepest = 0;
    let over = |memory| {
        let store = Memory::default();
        let input = Input::new(&store, LEN, u64::MAX, None);
        input.add(&mut records.as_flattened().to_vec()).unwrap();
        let end = input.finish(&tree, sampling(memory), None, &File::default(), &|| Ok(()));
        end.unwrap()
    };
    let sampled = bytes + Tree::sampling_memory(records.len() as u64);
    let beyond = bytes - (tree.most * LEN) as u64;
    assert_eq!(over(sampled + beyond), 0);
    // Then in parts, whose encoded node alone is larger than that.
    assert_eq!(over(bytes / 2), bytes - bytes / 2);
    assert_eq!(over(bytes), 0);
}

/// So it does when it is sampled in memory, where no part of it is sorted alone.
#[test]
fn a_large_node_in_memory_is_counted() {
    let records = scan(3_000, 14);
    let bytes = (records.len() * LEN) as u64;
    let mut tree = tree(&records, &small());
    tree.deepest = 0;
    let store = Memory::default();
    let input = Input::new(&store, LEN, u64::MAX, None);
    input.add(&mut records.as_flattened().to_vec()).unwrap();
    // Enough for the points and their sampling, and no pass however much more it takes.
    let memory = Sampling {
        all: bytes + Tree::sampling_memory(records.len() as u64),
        least: u64::MAX,
    };
    let over = input.finish(&tree, memory, None, &File::default(), &|| Ok(()));
    assert_eq!(over, Ok(bytes - (tree.most * LEN) as u64));
}

/// The points of a pass go back to the store some at a time, which has the time to write
/// them between.
#[test]
fn a_pass_lets_the_store_settle() {
    let records = scan(20_000, 15);
    let tree = tree(&records, &small());
    let store = Memory::default();
    let input = Input::new(&store, LEN, u64::MAX, None);
    input.add(&mut records.as_flattened().to_vec()).unwrap();
    (&store).settle().unwrap();
    store.most_unsettled.store(0, Relaxed);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build();
    let pool = pool.unwrap();
    let end = input.finish(
        &tree,
        sampling(0),
        Some(&pool),
        &File::default(),
        &|| Ok(()),
    );
    end.unwrap();
    let window = (write::WINDOW * 2 * BLOCK) as u64;
    let most = store.most_unsettled.into_inner();
    assert!(most > 0 && most <= window, "{most} of {window}");
}

/// What a pass is counted for is what it holds, for a flat cloud and a high one.
#[test]
fn a_pass_holds_what_it_says() {
    let mut random = Random(10);
    for high in [100, 10_000] {
        let records: Vec<_> = (0..3_000)
            .map(|_| {
                let at = [10_000, 10_000, high / 2].map(|side| random.below(side));
                record(at, 1, 0, 0.0, 0)
            })
            .collect();
        let tree = tree(&records, &small());
        let pass = Pass::new(&tree, Key::ROOT, 3);
        pass.add(&mut records.as_flattened().to_vec(), |_, _, _| {
            Ok::<(), ()>(())
        })
        .unwrap();
        let octants = pass.end().len() as u64;
        let each = u64::from(tree.grid * tree.grid) * (LEN as u64 + 12);
        let said = Pass::memory(&tree, 3, bounds(&records));
        assert!(
            octants * each <= said && said <= 73 * each,
            "{octants} {said}"
        );
        // A flat cloud is in the middle of the cube, on both sides of it.
        assert!(high > 100 || said <= (1 + 2 * 4 + 2 * 16) * each);
    }
}

/// An error of the store or of the file ends the work.
#[test]
fn an_error_ends_it() {
    struct Full(AtomicU64);
    impl Nodes<String> for Full {
        type Open = Key;
        type Ready = Key;
        fn open(&self, key: Key) -> Result<Key, String> {
            Ok(key)
        }
        fn add(&self, _: &mut Key, _: &[u8]) -> Result<(), String> {
            Ok(())
        }
        fn end(&self, key: Key) -> Result<Key, String> {
            Ok(key)
        }
        fn held(&self, _: &Key) -> u64 {
            0
        }
        fn write(&self, _: Key) -> Result<(), String> {
            if self.0.fetch_add(1, Relaxed) == 3 {
                return Err("full".into());
            }
            Ok(())
        }
    }
    let records = scan(5_000, 7);
    let tree = tree(&records, &small());
    for memory in [u64::MAX, 0] {
        let file = Full(AtomicU64::new(0));
        let store = Memory::default();
        let input = Input::new(&store, LEN, memory, None);
        let end = finish(input, &records, &tree, memory, &file);
        assert_eq!(end, Err("full".into()));
        assert_eq!(file.0.into_inner(), 4);
    }
}

/// After an error no node is encoded that was only given to the pool. On one thread, which
/// is that of the caller, the nodes that were given are all made before the first is
/// written, and one more is given for each that was.
#[test]
fn nothing_is_encoded_after_an_error() {
    struct Full {
        opened: AtomicU64,
        written: AtomicU64,
    }
    impl Nodes<String> for Full {
        type Open = ();
        type Ready = ();
        fn open(&self, _: Key) -> Result<(), String> {
            self.opened.fetch_add(1, Relaxed);
            Ok(())
        }
        fn add(&self, _: &mut (), _: &[u8]) -> Result<(), String> {
            Ok(())
        }
        fn end(&self, _: ()) -> Result<(), String> {
            Ok(())
        }
        fn held(&self, _: &()) -> u64 {
            0
        }
        fn write(&self, _: ()) -> Result<(), String> {
            match self.written.fetch_add(1, Relaxed) {
                0 => Ok(()),
                _ => Err("full".into()),
            }
        }
    }
    let records = scan(5_000, 7);
    let tree = tree(&records, &small());
    let file = Full {
        opened: AtomicU64::new(0),
        written: AtomicU64::new(0),
    };
    let store = Memory::default();
    let input = Input::new(&store, LEN, u64::MAX, None);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(1).build();
    let end = pool
        .unwrap()
        .install(|| finish(input, &records, &tree, u64::MAX, &file));
    assert_eq!(end, Err("full".into()));
    assert_eq!(file.written.into_inner(), 2);
    assert_eq!(file.opened.into_inner(), write::WINDOW as u64);
}
