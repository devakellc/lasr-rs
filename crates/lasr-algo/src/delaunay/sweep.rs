//! The sweep that makes the triangles: a port of `Delaunator::Delaunator` and
//! `legalize` of lasR's `src/vendor/delaunator/delaunator.cpp` (`v0.23`,
//! `c16f7aa9`; MIT, Volodymyr Bilonenko and Mapbox).
//!
//! Points are added in the order of their distance from a centre, each joined to
//! the sides of the hull that it sees, and sides are turned until every circle
//! is empty. What differs from the original:
//!
//! - The distances are exact, and so every point lies outside the hull of those
//!   before it: they all lie in a disc on whose border, or beyond, the new one
//!   is, and a point on the border of a disc is not between others of the disc.
//!   It therefore always sees a side. The original rounds the centre and the
//!   distances, and leaves out a point that sees none.
//! - Any centre will do then, and no first triangle around it is needed: the
//!   points that come first may lie on one line, and the first one beside that
//!   line is joined to them all.
//! - A side is seen when the new point lies strictly beyond its line, by an
//!   exact test, so that no triangle is flat (lasR issue 355) and points along a
//!   straight border all belong to the hull.
//! - The circle is tested by [`Plane::in_circle`], which is never undecided.
//! - The triangles of a new point are gone through once around it. That needs no
//!   stack: turning a side changes the triangle at hand, which is tested again,
//!   and the next one, whose turn is still to come.
//! - The hull is searched both ways from where the hash points.

use super::{Error, NONE, Triangle, next, previous};
use crate::plane::{Plane, Site, orient};

/// The buckets of the hash that are looked at for a point of the hull, or as many as the
/// hull has points if that is more, which is what a walk over all of it takes. Most
/// buckets are empty in a large cloud, and without a point near the direction sought the
/// walk begins anywhere on the hull.
const PROBES: usize = 8;

/// The triangles, and the points of the hull.
type Made = (Vec<Triangle>, Vec<u32>);

/// After so many points and turned sides together it is asked whether to stop: some
/// ten milliseconds.
const STEPS: u64 = 1 << 14;

pub(super) struct Sweep<'a> {
    plane: &'a Plane,
    /// In the order of the sweep.
    sites: &'a [Site],
    centre: Site,
    triangles: Vec<Triangle>,
    /// For a point on the hull, the next one clockwise, and for one that is no
    /// longer on it itself.
    after: Vec<u32>,
    before: Vec<u32>,
    /// For a point on the hull, the side of a triangle that leaves it along the
    /// hull.
    border: Vec<u32>,
    /// Points on the hull by their direction from the centre.
    hash: Vec<u32>,
    /// How many points are on the hull.
    hull: usize,
    /// How many sides were turned, against the limit that `plane` proves: a
    /// test that would go on without end fails there.
    turns: u64,
    /// How many steps along the hull the sides took that the points see first, and how
    /// many buckets were looked at.
    pub(super) steps: u64,
    pub(super) looks: u64,
}

/// The triangles of `sites`, which are all different and ordered by their
/// distance from `centre`, and the points of their hull, clockwise from the
/// first by its coordinates. `None` when all lie on one line. Now and then it asks
/// whether to `stop`.
pub(super) fn triangles(
    plane: &Plane,
    sites: &[Site],
    centre: Site,
    stop: &(dyn Fn() -> bool + Sync),
) -> Result<Option<Made>, Error> {
    let Some(sweep) = swept(plane, sites, centre, stop)? else {
        return Ok(None);
    };
    let last = sites.len() as u32 - 1;
    let first = sweep
        .around(last)
        .min_by_key(|&p| sites[p as usize])
        .unwrap_or(last);
    let hull = sweep.around(first).collect();
    Ok(Some((sweep.triangles, hull)))
}

/// The sweep when it has gone over all `sites`.
pub(super) fn swept<'a>(
    plane: &'a Plane,
    sites: &'a [Site],
    centre: Site,
    stop: &(dyn Fn() -> bool + Sync),
) -> Result<Option<Sweep<'a>>, Error> {
    let &[a, b, ref others @ ..] = sites else {
        return Ok(None);
    };
    let Some(line) = others.iter().position(|&s| orient(a, b, s) != 0) else {
        return Ok(None);
    };
    let line = 2 + line;
    let n = sites.len();
    let mut sweep = Sweep {
        plane,
        sites,
        centre,
        triangles: Vec::with_capacity(2 * n - 5),
        after: vec![0; n],
        before: vec![0; n],
        border: vec![0; n],
        hash: vec![NONE; buckets(n)],
        hull: 0,
        turns: 0,
        steps: 0,
        looks: 0,
    };
    sweep.start(line as u32);
    let mut ask = 0;
    for point in line as u32 + 1..n as u32 {
        let done = u64::from(point) + sweep.turns;
        if done >= ask {
            if stop() {
                return Err(Error::Stopped);
            }
            ask = done + STEPS;
        }
        sweep.insert(point);
    }
    Ok(Some(sweep))
}

/// The buckets of the hash at the start: about as many as the hull of evenly
/// spread points has at the most.
pub(super) fn buckets(points: usize) -> usize {
    (1.618 * (points as f64).sqrt()).ceil() as usize
}

impl Sweep<'_> {
    #[inline]
    fn site(&self, point: u32) -> Site {
        self.sites[point as usize]
    }

    /// The points of the hull from `first` on.
    fn around(&self, first: u32) -> impl Iterator<Item = u32> + '_ {
        std::iter::successors(Some(first), move |&p| {
            Some(self.after[p as usize]).filter(|&p| p != first)
        })
    }

    /// Joins the points before `apex`, which lie on one line, to it.
    fn start(&mut self, apex: u32) {
        // Along a line the order of the sites is that of the points.
        let mut line: Vec<u32> = (0..apex).collect();
        line.sort_unstable_by_key(|&p| self.site(p));
        if orient(self.site(line[0]), self.site(line[1]), self.site(apex)) > 0 {
            line.reverse();
        }
        let count = apex - 1;
        for t in 0..count {
            self.triangles.push(Triangle {
                corners: [line[t as usize], line[t as usize + 1], apex],
                beyond: [
                    NONE,
                    if t + 1 < count { 3 * (t + 1) + 2 } else { NONE },
                    if t > 0 { 3 * (t - 1) + 1 } else { NONE },
                ],
            });
            self.border[line[t as usize] as usize] = 3 * t;
        }
        self.border[line[count as usize] as usize] = 3 * (count - 1) + 1;
        self.border[apex as usize] = 2;
        line.push(apex);
        for (k, &p) in line.iter().enumerate() {
            let q = line[(k + 1) % line.len()];
            self.after[p as usize] = q;
            self.before[q as usize] = p;
        }
        self.hull = line.len();
        for p in line {
            self.remember(p);
        }
    }

    /// Whether `site` lies strictly beyond the side of the hull that leaves
    /// `point`.
    #[inline]
    fn sees(&self, site: Site, point: u32) -> bool {
        let end = self.after[point as usize];
        orient(self.site(point), self.site(end), site) > 0
    }

    fn insert(&mut self, point: u32) {
        let site = self.site(point);
        let seen = self.seen_from(site, point);
        // The sides it sees follow each other, and are not the whole hull.
        let (mut first, mut last) = (seen, self.after[seen as usize]);
        while self.sees(site, self.before[first as usize]) {
            first = self.before[first as usize];
        }
        while self.sees(site, last) {
            last = self.after[last as usize];
        }

        let start = 3 * self.triangles.len() as u32;
        let (mut at, mut shared) = (first, NONE);
        while at != last {
            let end = self.after[at as usize];
            let t = 3 * self.triangles.len() as u32;
            let inner = self.border[at as usize];
            self.triangles.push(Triangle {
                corners: [at, point, end],
                beyond: [shared, NONE, inner],
            });
            *self.beyond(inner) = t + 2;
            if shared != NONE {
                *self.beyond(shared) = t;
                self.after[at as usize] = at;
                self.hull -= 1;
            }
            shared = t + 1;
            at = end;
        }
        self.after[first as usize] = point;
        self.before[point as usize] = first;
        self.after[point as usize] = last;
        self.before[last as usize] = point;
        self.hull += 1;
        self.border[first as usize] = start;
        self.legalize(point, start + 2);

        self.remember(point);
        self.remember(first);
    }

    /// A point of the hull whose side `site` sees.
    fn seen_from(&mut self, site: Site, point: u32) -> u32 {
        let size = self.hash.len();
        let key = self.key(site);
        let most = self.hull.max(PROBES).min(size);
        let (before, behind) = self.hash.split_at(key);
        let buckets = behind.iter().chain(before).take(most);
        let start = buckets
            .inspect(|_| self.looks += 1)
            .copied()
            .find(|&p| p != NONE && self.after[p as usize] != p)
            // The point before this one is on the hull.
            .unwrap_or(point - 1);
        let (mut on, mut back) = (start, self.before[start as usize]);
        for _ in 0..self.hull {
            self.steps += 1;
            if self.sees(site, on) {
                return on;
            }
            if self.sees(site, back) {
                return back;
            }
            on = self.after[on as usize];
            back = self.before[back as usize];
        }
        unreachable!("a point of the sweep lies in the hull of those before it")
    }

    #[inline]
    fn corner(&mut self, side: u32) -> &mut u32 {
        &mut self.triangles[(side / 3) as usize].corners[(side % 3) as usize]
    }

    #[inline]
    fn beyond(&mut self, side: u32) -> &mut u32 {
        &mut self.triangles[(side / 3) as usize].beyond[(side % 3) as usize]
    }

    #[inline]
    fn link(&mut self, a: u32, b: u32) {
        *self.beyond(a) = b;
        if b != NONE {
            *self.beyond(b) = a;
        }
    }

    /// Turns sides until the triangles around `point` have empty circles. `a` is
    /// the side opposite to it in the first of them, from which the others
    /// follow clockwise along the hull.
    ///
    /// ```text
    ///            l                     l
    ///          / | \                 /   \ a
    ///         /  |  \               /     \
    ///   point   a|b   far   =>  point --- far
    ///         \  |  /               \     /
    ///      near\ | / side            \   / b's next
    ///            r                     r
    /// ```
    fn legalize(&mut self, point: u32, mut a: u32) {
        loop {
            let near = previous(a);
            let b = *self.beyond(a);
            if b != NONE {
                let r = *self.corner(a);
                let l = *self.corner(next(a));
                let side = previous(b);
                let far = *self.corner(side);
                let [p, r, l, f] = [point, r, l, far].map(|p| self.site(p));
                if self.plane.in_circle(p, r, l, f) {
                    *self.corner(a) = far;
                    *self.corner(b) = point;
                    let outer = *self.beyond(side);
                    self.link(a, outer);
                    if outer == NONE {
                        self.border[far as usize] = a;
                    }
                    let outer = *self.beyond(near);
                    self.link(b, outer);
                    self.link(near, side);
                    self.turns += 1;
                    let n = self.sites.len() as u64;
                    debug_assert!(self.turns <= n * (n - 1) / 2, "sides turn without end");
                    continue;
                }
            }
            let on = *self.beyond(near);
            if on == NONE {
                self.border[point as usize] = near;
                return;
            }
            a = previous(on);
        }
    }

    /// The bucket of a direction, by a number that grows with its angle.
    fn key(&self, site: Site) -> usize {
        let [dx, dy] = [0, 1].map(|k| f64::from(site[k]) - f64::from(self.centre[k]));
        let part = dx / (dx.abs() + dy.abs());
        let turn = if dy > 0.0 { 3.0 - part } else { 1.0 + part } / 4.0;
        // The centre itself has no direction: NaN is cast to 0.
        (turn * self.hash.len() as f64) as usize % self.hash.len()
    }

    fn remember(&mut self, point: u32) {
        let key = self.key(self.site(point));
        self.hash[key] = point;
    }
}
