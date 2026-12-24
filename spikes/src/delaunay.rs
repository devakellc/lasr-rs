//! P3-0: a port of the triangulation of lasR's `src/vendor/delaunator`
//! (`v0.23`, `c16f7aa9`; MIT, Volodymyr Bilonenko and Mapbox), to answer OQ-8.
//!
//! Three things differ from lasR's copy. The orientation test is exact, not
//! only the test of the circle. No noise is added and no point counts as equal
//! to another because it is near. Four points on one circle are decided by
//! their coordinates alone, not by the order in which they came: the circle is
//! taken as if the smallest of the four, by x and then y, lay a little inside.
//! That is a consistent perturbation, so that the triangulation of a set of
//! points is unique, and that of two sets agrees where they share the points
//! around.

use robust::{Coord, incircle, orient2d};

pub const NONE: u32 = u32::MAX;

/// A triangulation: three points for each triangle, clockwise, and for each
/// side the same side in the triangle beyond.
pub struct Delaunay {
    pub triangles: Vec<u32>,
    pub halfedges: Vec<u32>,
    /// A point of the hull, and for each point of the hull the next one.
    pub hull_start: u32,
    pub hull_next: Vec<u32>,
    /// Points for which no side of the hull was visible, but for duplicates.
    pub lost: usize,
    /// Points at the place of another.
    pub duplicates: usize,
    /// Tests of a circle that were 0: four points on one circle.
    pub ties: u64,
}

pub type P = [f64; 2];

fn c(p: P) -> Coord<f64> {
    Coord { x: p[0], y: p[1] }
}

/// Whether `r` lies strictly to the left of the way from `p` to `q`.
fn left(p: P, q: P, r: P) -> bool {
    orient2d(c(p), c(q), c(r)) > 0.0
}

fn dist2(a: P, b: P) -> f64 {
    let (dx, dy) = (a[0] - b[0], a[1] - b[1]);
    dx * dx + dy * dy
}

fn circle(a: P, b: P, c: P) -> Option<(f64, P)> {
    let (dx, dy, ex, ey) = (b[0] - a[0], b[1] - a[1], c[0] - a[0], c[1] - a[1]);
    let (bl, cl, d) = (dx * dx + dy * dy, ex * ex + ey * ey, dx * ey - dy * ex);
    if d == 0.0 || bl == 0.0 || cl == 0.0 {
        return None;
    }
    let (x, y) = ((ey * bl - dy * cl) * 0.5 / d, (dx * cl - ex * bl) * 0.5 / d);
    let r = x * x + y * y;
    r.is_finite().then_some((r, [a[0] + x, a[1] + y]))
}

struct Work<'a> {
    p: &'a [P],
    out: Delaunay,
    hull_prev: Vec<u32>,
    hull_tri: Vec<u32>,
    hash: Vec<u32>,
    center: P,
    stack: Vec<u32>,
    fixed_ties: bool,
}

impl Work<'_> {
    fn at(&self, i: u32) -> P {
        self.p[i as usize]
    }

    fn key(&self, p: P) -> usize {
        let (dx, dy) = (p[0] - self.center[0], p[1] - self.center[1]);
        let a = dx / (dx.abs() + dy.abs());
        let a = if dy > 0.0 { 3.0 - a } else { 1.0 + a } / 4.0;
        // NaN, for the centre itself, is cast to 0.
        (a * self.hash.len() as f64) as usize % self.hash.len()
    }

    fn link(&mut self, a: u32, b: u32) {
        let h = &mut self.out.halfedges;
        h[a as usize] = b;
        if b != NONE {
            h[b as usize] = a;
        }
    }

    fn add(&mut self, i: [u32; 3], n: [u32; 3]) -> u32 {
        let t = self.out.triangles.len() as u32;
        self.out.triangles.extend(i);
        self.out.halfedges.extend([NONE; 3]);
        for (k, n) in n.into_iter().enumerate() {
            self.link(t + k as u32, n);
        }
        t
    }

    /// Whether `d` lies in the circle of `a`, `b` and `cc`, which are clockwise.
    fn in_circle(&mut self, a: P, b: P, cc: P, d: P) -> bool {
        let det = incircle(c(a), c(b), c(cc), c(d));
        if det != 0.0 {
            return det < 0.0;
        }
        self.out.ties += 1;
        if !self.fixed_ties {
            return false;
        }
        let mut least = a;
        for q in [b, cc, d] {
            if q < least {
                least = q;
            }
        }
        // The derivative of the determinant by the height of that point, which
        // is lowered.
        let slope = if least == a {
            orient2d(c(b), c(cc), c(d))
        } else if least == b {
            orient2d(c(cc), c(a), c(d))
        } else if least == cc {
            orient2d(c(a), c(b), c(d))
        } else {
            -orient2d(c(a), c(b), c(cc))
        };
        slope > 0.0
    }

    fn legalize(&mut self, mut a: u32) -> u32 {
        self.stack.clear();
        loop {
            let b = self.out.halfedges[a as usize];
            let a0 = a - a % 3;
            let ar = a0 + (a + 2) % 3;
            if b != NONE {
                let b0 = b - b % 3;
                let (al, bl) = (a0 + (a + 1) % 3, b0 + (b + 2) % 3);
                let t = &self.out.triangles;
                let (p0, pr) = (t[ar as usize], t[a as usize]);
                let (pl, p1) = (t[al as usize], t[bl as usize]);
                if self.in_circle(self.at(p0), self.at(pr), self.at(pl), self.at(p1)) {
                    self.out.triangles[a as usize] = p1;
                    self.out.triangles[b as usize] = p0;
                    let hbl = self.out.halfedges[bl as usize];
                    if hbl == NONE {
                        let mut e = self.out.hull_start;
                        loop {
                            if self.hull_tri[e as usize] == bl {
                                self.hull_tri[e as usize] = a;
                                break;
                            }
                            e = self.hull_prev[e as usize];
                            if e == self.out.hull_start {
                                break;
                            }
                        }
                    }
                    self.link(a, hbl);
                    self.link(b, self.out.halfedges[ar as usize]);
                    self.link(ar, bl);
                    self.stack.push(b0 + (b + 1) % 3);
                    continue;
                }
            }
            match self.stack.pop() {
                Some(e) => a = e,
                None => return ar,
            }
        }
    }
}

/// The triangulation of `p`, or `None` when all points lie on one line.
/// `fixed_ties` decides four points on one circle by their coordinates;
/// without it, as in lasR, the side that is there stays.
pub fn triangulate(p: &[P], fixed_ties: bool) -> Option<Delaunay> {
    let n = p.len();
    assert!(n < (u32::MAX / 6) as usize);
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for q in p {
        for k in 0..2 {
            lo[k] = lo[k].min(q[k]);
            hi[k] = hi[k].max(q[k]);
        }
    }
    let mid = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
    fn least(p: &[P], f: impl Fn(P) -> Option<f64>) -> Option<usize> {
        let mut best = (f64::INFINITY, None);
        for (i, &q) in p.iter().enumerate() {
            if let Some(v) = f(q)
                && v < best.0
            {
                best = (v, Some(i));
            }
        }
        best.1
    }
    let i0 = least(p, |q| Some(dist2(mid, q)))?;
    let mut i1 = least(p, |q| Some(dist2(p[i0], q)).filter(|&d| d > 0.0))?;
    let (a, b) = (p[i0], p[i1]);
    let mut i2 = least(p, |q| {
        let v = circle(a, b, q)?;
        (orient2d(c(a), c(b), c(q)) != 0.0).then_some(v.0)
    })?;
    if left(p[i0], p[i1], p[i2]) {
        std::mem::swap(&mut i1, &mut i2);
    }
    let center = circle(p[i0], p[i1], p[i2])?.1;

    let mut ids: Vec<(f64, u32)> = p
        .iter()
        .zip(0..)
        .map(|(&q, i)| (dist2(q, center), i))
        .collect();
    // By coordinates among equals, so that duplicates follow each other.
    ids.sort_unstable_by(|a, b| {
        a.0.total_cmp(&b.0).then_with(|| {
            let (p, q) = (p[a.1 as usize], p[b.1 as usize]);
            p.partial_cmp(&q).unwrap().then(a.1.cmp(&b.1))
        })
    });

    let size = (1.618 * (n as f64).sqrt().ceil()) as usize;
    let mut w = Work {
        p,
        out: Delaunay {
            triangles: Vec::with_capacity(6 * n),
            halfedges: Vec::with_capacity(6 * n),
            hull_start: i0 as u32,
            hull_next: vec![0; n],
            lost: 0,
            duplicates: 0,
            ties: 0,
        },
        hull_prev: vec![0; n],
        hull_tri: vec![0; n],
        hash: vec![NONE; size],
        center,
        stack: Vec::new(),
        fixed_ties,
    };
    let seed = [i0 as u32, i1 as u32, i2 as u32];
    for k in 0..3 {
        w.out.hull_next[seed[k] as usize] = seed[(k + 1) % 3];
        w.hull_prev[seed[(k + 1) % 3] as usize] = seed[k];
        w.hull_tri[seed[k] as usize] = k as u32;
        let key = w.key(w.at(seed[k]));
        w.hash[key] = seed[k];
    }
    w.add(seed, [NONE; 3]);

    let mut last = None;
    for &(_, i) in &ids {
        let q = w.at(i);
        if seed.contains(&i) {
            continue;
        }
        if last == Some(q) || seed.iter().any(|&s| w.at(s) == q) {
            w.out.duplicates += 1;
            continue;
        }
        last = Some(q);
        let key = w.key(q);
        let mut start = 0;
        for j in 0..size {
            start = w.hash[(key + j) % size];
            if start != NONE && start != w.out.hull_next[start as usize] {
                break;
            }
        }
        start = w.hull_prev[start as usize];
        let mut e = start;
        loop {
            let next = w.out.hull_next[e as usize];
            if left(q, w.at(e), w.at(next)) {
                break;
            }
            e = next;
            if e == start {
                e = NONE;
                break;
            }
        }
        if e == NONE {
            w.out.lost += 1;
            continue;
        }
        let mut next = w.out.hull_next[e as usize];
        let t = w.add([e, i, next], [NONE, NONE, w.hull_tri[e as usize]]);
        w.hull_tri[i as usize] = w.legalize(t + 2);
        w.hull_tri[e as usize] = t;

        loop {
            let q2 = w.out.hull_next[next as usize];
            if !left(q, w.at(next), w.at(q2)) {
                break;
            }
            let t = w.add(
                [next, i, q2],
                [w.hull_tri[i as usize], NONE, w.hull_tri[next as usize]],
            );
            w.hull_tri[i as usize] = w.legalize(t + 2);
            w.out.hull_next[next as usize] = next;
            next = q2;
        }
        if e == start {
            loop {
                let q2 = w.hull_prev[e as usize];
                if !left(q, w.at(q2), w.at(e)) {
                    break;
                }
                let t = w.add(
                    [q2, i, e],
                    [NONE, w.hull_tri[e as usize], w.hull_tri[q2 as usize]],
                );
                w.legalize(t + 2);
                w.hull_tri[q2 as usize] = t;
                w.out.hull_next[e as usize] = e;
                e = q2;
            }
        }
        w.hull_prev[i as usize] = e;
        w.out.hull_start = e;
        w.hull_prev[next as usize] = i;
        w.out.hull_next[e as usize] = i;
        w.out.hull_next[i as usize] = next;
        w.hash[key] = i;
        let key = w.key(w.at(e));
        w.hash[key] = e;
    }
    Some(w.out)
}
