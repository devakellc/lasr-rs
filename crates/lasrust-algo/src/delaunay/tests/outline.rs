use super::super::Polygon;
use super::*;

fn sites(d: &Delaunay) -> HashMap<u32, Site> {
    d.points.iter().copied().zip(d.sites.clone()).collect()
}

/// Twice the area, above 0 when it runs counterclockwise.
fn area(ring: &[Site]) -> i128 {
    let sides = ring.windows(2).map(|w| orient(ring[0], w[0], w[1]));
    sides.sum()
}

/// Whether a ring holds a point that is on none of its sides, given three times as
/// far from the origin as it is.
fn holds(ring: &[Site], point: [i64; 2]) -> bool {
    let mut is_in = false;
    for w in ring.windows(2) {
        let [a, b] = [w[0], w[1]].map(|p| p.map(|v| i128::from(v) * 3));
        let [x, y] = point.map(i128::from);
        if (a[1] > y) != (b[1] > y) {
            let left = (b[0] - a[0]) * (y - a[1]) - (x - a[0]) * (b[1] - a[1]);
            assert_ne!(left, 0, "on a side");
            is_in ^= (left > 0) == (b[1] > a[1]);
        }
    }
    is_in
}

/// Whether two sides have more in common than an end of both.
fn cross(p: [Site; 2], q: [Site; 2]) -> bool {
    let range = |s: [Site; 2], k: usize| [s[0][k].min(s[1][k]), s[0][k].max(s[1][k])];
    let common = |k: usize| {
        let (p, q) = (range(p, k), range(q, k));
        i64::from(p[1].min(q[1])) - i64::from(p[0].max(q[0]))
    };
    if common(0) < 0 || common(1) < 0 {
        return false;
    }
    let of = |p: [Site; 2], q: [Site; 2]| q.map(|e| orient(p[0], p[1], e).signum());
    let (a, b) = (of(p, q), of(q, p));
    if a == [0, 0] {
        // On one line.
        return common(0) > 0 || common(1) > 0;
    }
    let shares = p.iter().any(|e| q.contains(e));
    !shares && a[0] * a[1] <= 0 && b[0] * b[1] <= 0
}

fn root(parents: &mut [usize], mut k: usize) -> usize {
    while parents[k] != k {
        parents[k] = parents[parents[k]];
        k = parents[k];
    }
    k
}

/// Holds an outline against the triangles, and against what OGC calls valid, by
/// nothing that it was made with.
fn check(name: &str, d: &Delaunay, keep: &dyn Fn(u32) -> bool) -> Vec<Polygon> {
    let polygons = d.outline(keep);
    let at = sites(d);
    let rings = |p: &Polygon| -> Vec<Vec<Site>> {
        let all = std::iter::once(&p.outer).chain(&p.holes);
        all.map(|r| r.iter().map(|p| at[p]).collect()).collect()
    };
    let parts: Vec<Vec<Vec<Site>>> = polygons.iter().map(rings).collect();

    // The area, exactly.
    let kept: Vec<u32> = (0..d.len() as u32).filter(|&t| keep(t)).collect();
    let of_triangles = kept.iter().map(|&t| d.sites(t));
    let of_triangles: i128 = of_triangles.map(|[a, b, c]| orient(a, c, b)).sum();
    let of_rings: i128 = parts.iter().flatten().map(|r| area(r)).sum();
    assert_eq!(of_rings, of_triangles, "{name}");

    let start = |ring: &Vec<Site>| [ring[0], ring[1]];
    let mut sides = Vec::new();
    for rings in &parts {
        for (k, ring) in rings.iter().enumerate() {
            assert!(ring.len() >= 4 && ring[0] == ring[ring.len() - 1], "{name}");
            // It goes the right way around, starts at its first point, and does not
            // come to one again.
            assert_eq!(area(ring) > 0, k == 0, "{name}");
            let points: HashSet<Site> = ring.iter().copied().collect();
            assert_eq!(points.len(), ring.len() - 1, "{name}");
            assert_eq!(ring.iter().min(), Some(&ring[0]), "{name}");
            sides.extend(ring.windows(2).map(|w| [w[0], w[1]]));
        }
        assert!(
            rings[1..].windows(2).all(|w| start(&w[0]) < start(&w[1])),
            "{name}"
        );
        // The inside hangs together: rings that touch make no circle. A point is a
        // node beside the rings, each ring at it a way between the two.
        let mut nodes: HashMap<Site, usize> = HashMap::new();
        let mut parents: Vec<usize> = (0..rings.len()).collect();
        for (k, ring) in rings.iter().enumerate() {
            for point in &ring[1..] {
                let node = *nodes.entry(*point).or_insert_with(|| {
                    parents.push(parents.len());
                    parents.len() - 1
                });
                let (a, b) = (root(&mut parents, k), root(&mut parents, node));
                assert_ne!(a, b, "{name}: rings part the inside at {point:?}");
                parents[a] = b;
            }
        }
    }
    assert!(
        parts.windows(2).all(|w| start(&w[0][0]) < start(&w[1][0])),
        "{name}"
    );
    sides.sort_unstable_by_key(|s| s[0][0].min(s[1][0]));
    for (k, &p) in sides.iter().enumerate() {
        for &q in &sides[k + 1..] {
            if q[0][0].min(q[1][0]) > p[0][0].max(p[1][0]) {
                break;
            }
            assert!(!cross(p, q), "{name}: {p:?} and {q:?}");
        }
    }
    assert_eq!(sides.len(), d.border(keep).count(), "{name}");

    // Every triangle that is kept lies in one polygon, that of the others that it
    // hangs together with, and no other triangle in any.
    let mut parents: Vec<usize> = (0..d.len()).collect();
    for &t in &kept {
        for n in d.neighbours(t).into_iter().flatten().filter(|&n| keep(n)) {
            let a = root(&mut parents, t as usize);
            let b = root(&mut parents, n as usize);
            parents[a] = b;
        }
    }
    let mut polygon_of: HashMap<usize, usize> = HashMap::new();
    for t in 0..d.len() as u32 {
        let corners = d.sites(t);
        let middle = [0, 1].map(|k| corners.iter().map(|c| i64::from(c[k])).sum::<i64>());
        let is_in = |p: &Vec<Vec<Site>>| {
            holds(&p[0], middle) && !p[1..].iter().any(|hole| holds(hole, middle))
        };
        let found: Vec<usize> = (0..parts.len()).filter(|&p| is_in(&parts[p])).collect();
        assert_eq!(found.len(), usize::from(keep(t)), "{name}: triangle {t}");
        if let [p] = found[..] {
            let set = root(&mut parents, t as usize);
            assert_eq!(*polygon_of.entry(set).or_insert(p), p, "{name}");
        }
    }
    let used: HashSet<usize> = polygon_of.values().copied().collect();
    assert_eq!([used.len(), polygon_of.len()], [parts.len(); 2], "{name}");
    polygons
}

/// The rings of the outline of the cells of a drawing that are `#`, its last row at
/// Y 0, with the corners where they turn.
fn drawn_cells(rows: &[&str]) -> Vec<Vec<Vec<Site>>> {
    let (width, height) = (rows[0].len() as i32, rows.len() as i32);
    let points = (0..=height).flat_map(|y| (0..=width).map(move |x| [x, y]));
    let d = of(&points.collect::<Vec<_>>()).unwrap();
    let keep = |t: u32| {
        let corners = d.sites(t);
        let [x, y] = [0, 1].map(|k| corners.iter().map(|c| c[k]).min().unwrap());
        rows[(height - 1 - y) as usize].as_bytes()[x as usize] == b'#'
    };
    let at = sites(&d);
    let turns = |ring: &Vec<u32>| -> Vec<Site> {
        let ring: Vec<Site> = ring.iter().map(|p| at[p]).collect();
        let n = ring.len() - 1;
        let turns = (0..n).filter(|&k| orient(ring[(k + n - 1) % n], ring[k], ring[k + 1]) != 0);
        turns.map(|k| ring[k]).collect()
    };
    let polygons = check("cells", &d, &keep);
    let rings = |p: &Polygon| {
        std::iter::once(&p.outer)
            .chain(&p.holes)
            .map(turns)
            .collect()
    };
    polygons.iter().map(rings).collect()
}

fn square(x: i32, y: i32, side: i32) -> Vec<Site> {
    vec![[x, y], [x + side, y], [x + side, y + side], [x, y + side]]
}

fn hole(x: i32, y: i32, side: i32) -> Vec<Site> {
    vec![[x, y], [x, y + side], [x + side, y + side], [x + side, y]]
}

#[test]
fn parts_and_islands() {
    assert!(drawn_cells(&["..", ".."]).is_empty());
    assert_eq!(
        drawn_cells(&["#..#"]),
        [[square(0, 0, 1)], [square(3, 0, 1)]]
    );
    // An island is a part of its own, and so is one in it.
    let rings = [
        "#########",
        "#.......#",
        "#.#####.#",
        "#.#...#.#",
        "#.#.#.#.#",
        "#.#...#.#",
        "#.#####.#",
        "#.......#",
        "#########",
    ];
    assert_eq!(
        drawn_cells(&rings),
        [
            vec![square(0, 0, 9), hole(1, 1, 7)],
            vec![square(2, 2, 5), hole(3, 3, 3)],
            vec![square(4, 4, 1)],
        ]
    );
    // Holes above, below and beside each other.
    let found = drawn_cells(&["#######", "#.#.#.#", "#######", "#.#.#.#", "#######"]);
    let mut expected = vec![vec![[0, 0], [7, 0], [7, 5], [0, 5]]];
    expected.extend(
        [1, 3, 5]
            .iter()
            .flat_map(|&x| [hole(x, 1, 1), hole(x, 3, 1)]),
    );
    assert_eq!(found, [expected]);
}

#[test]
fn what_touches_in_a_point() {
    // Two parts.
    assert_eq!(
        drawn_cells(&[".#", "#."]),
        [[square(0, 0, 1)], [square(1, 1, 1)]]
    );
    // A hole and the outer ring.
    let found = drawn_cells(&[".####", "#.###", "#####", "#####"]);
    let outer = vec![[0, 0], [5, 0], [5, 4], [1, 4], [1, 3], [0, 3]];
    assert_eq!(found, [[outer, hole(1, 2, 1)]]);
    // Two holes.
    let found = drawn_cells(&["####", "#.##", "##.#", "####"]);
    assert_eq!(found, [[square(0, 0, 4), hole(1, 2, 1), hole(2, 1, 1)]]);
    // A hole and the island in it.
    let found = drawn_cells(&["#####", "#...#", "#.#.#", "#..##", "#####"]);
    let around = vec![[1, 1], [1, 4], [4, 4], [4, 2], [3, 2], [3, 1]];
    assert_eq!(
        found,
        [vec![square(0, 0, 5), around], vec![square(2, 2, 1)]]
    );
    // Four empty cells in a circle part what is in it from what is around: one hole.
    let found = drawn_cells(&["#####", "##.##", "#.#.#", "##.##", "#####"]);
    assert_eq!([found.len(), found[0].len()], [2, 2]);
    assert_eq!(found[1], [square(2, 2, 1)]);
}

/// Two holes with one first point are in the order of their second ones.
#[test]
fn holes_that_start_at_one_point() {
    let corners = [[-9, -9], [9, -9], [9, 9], [-9, 9]];
    let more = [[0, 0], [5, 1], [5, 3], [5, -1], [5, -3]];
    let d = of(&[&corners[..], &more].concat()).unwrap();
    let at = sites(&d);
    let holes = [[[0, 0], [5, 1], [5, 3]], [[0, 0], [5, -1], [5, -3]]];
    let is_hole = |t: u32| {
        let is = |h: &[Site; 3]| h.iter().all(|c| d.sites(t).contains(c));
        holes.iter().any(is)
    };
    assert_eq!((0..d.len() as u32).filter(|&t| is_hole(t)).count(), 2);
    let found = check("one start", &d, &|t| !is_hole(t));
    let found: Vec<Vec<Site>> = (found[0].holes.iter())
        .map(|h| h.iter().map(|p| at[p]).collect())
        .collect();
    assert_eq!(
        found,
        [
            [[0, 0], [5, -1], [5, -3], [0, 0]],
            [[0, 0], [5, 3], [5, 1], [0, 0]]
        ]
    );
}

#[test]
fn every_choice_of_a_few_triangles() {
    let mut r = Random(34);
    let grid = |w: i32, h: i32| (0..w * h).map(move |i| [i % w, i / w]);
    let mut sets = vec![grid(3, 3).collect::<Vec<_>>(), grid(4, 3).collect()];
    sets.extend((0..12).map(|_| r.sites(7, 6, 6)));
    for sites in &sets {
        let Some(d) = of(sites) else { continue };
        for choice in 0..1u32 << d.len() {
            let name = format!("{sites:?} {choice:b}");
            check(&name, &d, &|t| (choice >> t) & 1 == 1);
        }
    }
}

#[test]
fn random_choices_of_the_triangles_of_nasty_sets() {
    let mut r = Random(35);
    for (name, sites) in nasty() {
        let Some(d) = of(&sites) else { continue };
        for share in [0, 1, 3, 5, 7, 9, 10] {
            let chosen: Vec<bool> = (0..d.len()).map(|_| r.below(10) < share).collect();
            check(name, &d, &|t| chosen[t as usize]);
        }
    }
}

/// Neither the order of the triangles nor which corner of one comes first counts.
#[test]
fn the_order_of_the_triangles_does_not_matter() {
    let mut r = Random(36);
    let d = of(&r.sites(400, 50, 50)).unwrap();
    let n = d.len();
    for share in [3, 5, 8] {
        let chosen: Vec<bool> = (0..n).map(|_| r.below(10) < share).collect();
        let expected = d.outline(|t| chosen[t as usize]);
        // Where each triangle goes, and by how much it is turned.
        let mut to: Vec<u32> = (0..n as u32).collect();
        r.shuffle(&mut to);
        let turns: Vec<u32> = (0..n).map(|_| r.below(3) as u32).collect();
        let moved = |side: u32| {
            let t = (side / 3) as usize;
            3 * to[t] + (side + turns[t]) % 3
        };
        let mut other = d.clone();
        let mut choice = vec![false; n];
        for side in 0..3 * n as u32 {
            let (t, k) = ((moved(side) / 3) as usize, (moved(side) % 3) as usize);
            let beyond = d.beyond(side);
            other.triangles[t].corners[k] = d.corner(side);
            other.triangles[t].beyond[k] = if beyond == NONE { NONE } else { moved(beyond) };
            choice[t] = chosen[(side / 3) as usize];
        }
        assert_ne!(other.triangles, d.triangles);
        assert_eq!(other.outline(|t| choice[t as usize]), expected);
    }
}
