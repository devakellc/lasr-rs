//! A Delaunay triangulation to which points are added one after the other, and
//! in which triangles can be frozen, for `classify_with_ptd` and `spikefree`.
//!
//! Ported from lasR's `src/vendor/hporro/delaunay.cpp` at commit c16f7aa9,
//! Copyright (c) 2020 Heinich Porro and (c) 2026 Jean-Romain Roussel, MIT: the
//! outer square, the splitting of the triangle that holds a point, the turning
//! of sides, and triangles that are frozen. The tests are those of
//! [`plane`](crate::plane), and triangles are found in another way.
//!
//! # What a caller keeps to
//!
//! - Vertices have numbers in the order in which they came in. The numbers 0 to
//!   3 are the corners of the outer square ([`OUTER`]); what belongs to a point,
//!   such as its height, the caller keeps in a list of its own, which grows by
//!   one with every [`Insertion::New`].
//! - The first triangles, and those along the border later, have a corner of the
//!   outer square ([`Incremental::is_outer`]), which has no height: none is to be
//!   taken from such a triangle.
//! - Without frozen triangles the result is a function of the set of points, and
//!   the order in which they come decides the numbers alone. **With frozen
//!   triangles, or when the triangles that are there decide whether a point is
//!   inserted, the order decides the result.** Such a caller has to sort the points
//!   so that no two of them tie. [`spikefree`](crate::spikefree) sorts by Z and
//!   then by a number that mixes X and Y, which makes the result one of the set of
//!   points (D308). lasR sorts by Z alone, with a sort that leaves the order of
//!   equal heights open, and for `spikefree` by Z in single precision (V323).
//!   `classify_with_ptd` keeps lasR's order (D286).
//! - A subset of the points that is spread over all of the ground goes in first,
//!   as both stages have it with the first point of each cell of a coarse grid, and
//!   that subset itself comes in no order of places, but mixed. The order costs no
//!   correctness, but time: points that come sorted by place each meet the long
//!   thin triangles between all points at the front so far and the outer square,
//!   and turn many of them. A grid of 1,000,000 points by X and then Y did not end
//!   within 90 s, where a random order took 4.7 s, and the sorted one after the
//!   first point of each square of 10 m 2.6 s; for two parallel lines, one after
//!   the other, the time grows with the square of the points. Flat ground sorted
//!   by Z, X and Y is in just this order.
//! - With frozen triangles neighbouring chunks can differ, however far a triangle
//!   is from the edge of what was read: what froze follows from points around it,
//!   and that from points around these. There is no counterpart of
//!   [`Delaunay::is_sure`] that could tell.
//! - A triangle keeps its number until a point is inserted, and then the number
//!   can mean another triangle. One that is frozen keeps its number and its
//!   corners.
//!
//! # The outer square
//!
//! It has its corners at the ends of the numbers that can be stored, so that it
//! depends on no box and the triangulation is one of the points alone. Points lie
//! inside it: one whose X or Y is stored as the least or the greatest `i32` is
//! refused ([`Insertion::Outside`]).
//!
//! Without frozen triangles, the triangles without a corner of the square are
//! those of the Delaunay triangulation of the points ([`Delaunay`]) whose circles
//! hold no corner of it. What is missing are slivers along the convex hull. With
//! `d` steps from the points to the nearest corner of the square, a triangle over
//! a side of the hull of `l` steps can be missing when its third point is less
//! than about `l² / 4d` steps from that side: for points around the middle of the
//! numbers, where `d` is 2³¹, that is less than a step up to `l` = 92,000, which
//! is 920 m with a scale of 0.01. Only a cloud near a corner of the range, both its X and
//! its Y stored as numbers near ±2³¹, loses more. A place in such a sliver lies in
//! a triangle with an outer corner. lasR's square has its corners 10⁸ units from
//! the middle of the box of the points, so that its slivers are others.
//!
//! # Frozen triangles
//!
//! A frozen triangle stays as it is: no point is inserted in it or on one of its
//! sides, and its sides are not turned. The rest is a triangulation around it, in
//! which every side between two triangles that are not frozen passes the test of
//! the circle: the far corner of one lies outside the circle of the other.
//!
//! *Why.* A new point `p` splits the triangle that holds it, or the two that share
//! the side on which it lies, and is joined to their corners. Then the side `ab`
//! of each new triangle `pab` is looked at. When the triangle beyond, `abd`, is
//! not frozen and `d` lies in the circle of `pab`, the side is turned: `pab` and
//! `abd` become `pad` and `pdb`, whose sides `ad` and `db` are looked at next.
//!
//! - The turned triangles do not overlap: the part of the circle beyond the chord
//!   `ab` lies between the ways from `p` through `a` and through `b`, so that `p`,
//!   `a`, `d`, `b` is convex. This needs no triangle around to be Delaunay, and so
//!   holds beside frozen ones; lasR tests it each time.
//! - It ends: each turn joins `p` to a vertex that it was not joined to, and no
//!   turn parts it from one. There are fewer turns than vertices. This holds even
//!   without the argument of `plane`, whatever the test of the circle says.
//! - Sides away from `p` pass: a side `ab` was looked at when its triangle was
//!   made, and the others were not touched. A side `pd` passes: `d` was a corner
//!   of the triangles that were taken away around it, and `p` lies in the circles
//!   of all of these. Lifted as in `plane`, `p` is below the planes of these
//!   triangles, which are convex around `d` since none of them was frozen; so the
//!   two new faces at `pd` are convex where the two triangles make a convex
//!   quadrilateral, and where they do not, the first argument says that the far
//!   corner lies outside.
//! - Without frozen triangles every side passes, and there is one triangulation
//!   for which this is so. With them it depends on what was there when they were
//!   frozen. Freezing takes away conditions and adds none, which is why there is
//!   no way back: a triangle that thawed could have sides that do not pass.
//!
//! # Finding triangles
//!
//! A grid of cells knows a vertex in each cell, and coarser grids above it one in
//! each block of 2 by 2, 4 by 4 and so on, up to one cell. A search starts at the
//! vertex of the smallest cell around the place that has one and follows the
//! straight line to the place, from triangle to triangle. That ends in every
//! triangulation, since each triangle on the line is met once. lasR's walk goes to
//! any neighbour on whose side the place lies, which is known to end where the
//! triangulation is Delaunay, but not beside frozen triangles, and gives up after
//! as many steps as there are triangles. Within a cell of the smallest grid the
//! quarters of the cell, their quarters and so on have a vertex each, so that
//! points crowded in one cell, as when a stray point makes the box large, are
//! found as fast. The cells decide the time and no result.

#[cfg(doc)]
use crate::delaunay::Delaunay;
use crate::plane::{Place, Plane, Site, orient, orient_place};

/// The number of a vertex.
pub type Vertex = u32;

/// The vertices below this number are the corners of the outer square.
pub const OUTER: Vertex = 4;

/// The most points.
pub const MAX_POINTS: u32 = 1 << 30;

/// No triangle, no vertex.
const NONE: u32 = u32::MAX;

/// The number of a triangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Triangle(u32);

/// What became of a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Insertion {
    /// It is this vertex, whose number is that of the vertices before.
    New(Vertex),
    /// This vertex is at the same site. Nothing changed.
    Duplicate(Vertex),
    /// It lies in a frozen triangle or on a side of one. Nothing changed.
    Frozen,
    /// It lies on the border of the outer square: its X or its Y is stored as the
    /// least or the greatest `i32`. Nothing changed.
    Outside,
    /// There are [`MAX_POINTS`] points. Nothing changed.
    Full,
}

#[derive(Clone, Copy, Debug)]
struct Corner {
    site: Site,
    /// One of the triangles around it.
    triangle: u32,
}

#[derive(Clone, Copy, Debug)]
struct Face {
    /// Clockwise.
    corners: [u32; 3],
    /// Beyond the side that is opposite to each corner.
    beyond: [u32; 3],
    frozen: bool,
}

impl Face {
    /// The place of a corner, or of a triangle beyond, that is there.
    #[inline]
    fn place(of: [u32; 3], one: u32) -> usize {
        if of[0] == one {
            0
        } else if of[1] == one {
            1
        } else {
            2
        }
    }
}

/// What is looked for: a point or a place.
trait Target: Copy {
    /// Above 0 when it lies to the right of the way from `a` to `b`.
    fn right_of(self, a: Site, b: Site) -> i128;
    fn is_at(self, site: Site) -> bool;
}

impl Target for Site {
    #[inline]
    fn right_of(self, a: Site, b: Site) -> i128 {
        -orient(a, b, self)
    }

    #[inline]
    fn is_at(self, site: Site) -> bool {
        self == site
    }
}

impl Target for Place {
    #[inline]
    fn right_of(self, a: Site, b: Site) -> i128 {
        -orient_place(a, b, self)
    }

    #[inline]
    fn is_at(self, site: Site) -> bool {
        self == site.into()
    }
}

/// A place a little to the right of a vertex, and by far less above it.
#[derive(Clone, Copy)]
struct Beside;

impl Beside {
    /// Whether it lies to the right of the way from `a`, near which it is, to `b`.
    #[inline]
    fn is_right_of(self, a: Site, b: Site) -> bool {
        b[1] > a[1] || b[1] == a[1] && b[0] < a[0]
    }
}

/// The triangulation. See the head of the module for what a caller keeps to.
///
/// ```
/// use lasrust_algo::delaunay::incremental::{Incremental, Insertion};
/// use lasrust_algo::plane::Plane;
/// use lasrust_core::Scaling;
///
/// let step = Scaling::new(0.01, 0.0)?;
/// let mut d = Incremental::new(Plane::new(step, step)?, [[0, 0], [900, 900]], 1.0, 4);
/// for (vertex, site) in (4..).zip([[0, 0], [0, 900], [900, 0]]) {
///     assert_eq!(d.insert(site), Insertion::New(vertex));
/// }
/// let triangle = d.locate([300, 300]).expect("a place inside the square");
/// assert!(!d.is_outer(triangle));
/// d.freeze(triangle);
/// assert_eq!(d.insert_in(triangle, [300, 300]), Insertion::Frozen);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug)]
pub struct Incremental {
    plane: Plane,
    vertices: Vec<Corner>,
    faces: Vec<Face>,
    cells: Cells,
    /// The most points: [`MAX_POINTS`], and fewer in the test of the limit.
    most: u32,
    /// The triangles around the new point whose far side is to be looked at.
    open: Vec<u32>,
}

impl Incremental {
    /// The outer square alone, for up to `points` points in the box from
    /// `bounds[0]` to `bounds[1]`, with cells of about `cell` in the unit of the
    /// coordinates.
    ///
    /// The three decide memory and time, not the result: points beyond the box and
    /// more of them are taken too. The cells are those of [`changed`] and of the
    /// search for triangles. Their sides are a power of two of steps, up to
    /// `cell`, or more where there would be more than four cells for each point.
    ///
    /// [`changed`]: Incremental::changed
    pub fn new(plane: Plane, bounds: [Site; 2], cell: f64, points: usize) -> Self {
        let points = points.min(MAX_POINTS as usize);
        let mut vertices = Vec::with_capacity(points + 4);
        let mut faces = Vec::with_capacity(2 * points + 2);
        let (lo, hi) = (i32::MIN, i32::MAX);
        // Clockwise, as the triangles: 0 1 2 and 0 2 3.
        for (site, triangle) in [([lo, lo], 0), ([lo, hi], 0), ([hi, hi], 0), ([hi, lo], 1)] {
            vertices.push(Corner { site, triangle });
        }
        for (corners, beyond) in [([0, 1, 2], [NONE, 1, NONE]), ([0, 2, 3], [NONE, NONE, 0])] {
            faces.push(Face {
                corners,
                beyond,
                frozen: false,
            });
        }
        Self {
            plane,
            vertices,
            faces,
            cells: Cells::new(&plane, bounds, cell, points),
            most: MAX_POINTS,
            open: Vec::new(),
        }
    }

    /// The most bytes that a triangulation made for `points` points holds while
    /// no more are inserted.
    pub fn memory(points: u64) -> u64 {
        Self::memory_with(points, Cells::memory(points))
    }

    /// The same where the box of the points has these sides, in the unit of the
    /// coordinates, and `cell` is that of [`new`](Self::new): where points are dense
    /// the cells are few beside them.
    pub fn memory_within(points: u64, sides: [f64; 2], cell: f64) -> u64 {
        Self::memory_with(points, Cells::memory_within(points, sides, cell))
    }

    fn memory_with(points: u64, cells: u64) -> u64 {
        let of = |count: u64, size: usize| count * size as u64;
        // One point can turn a side for each vertex there is, and all these wait in
        // `open`: up to eight bytes each in a list that doubles, and four in the shorter
        // one from which it is copied.
        of(points + 4, size_of::<Corner>())
            + of(2 * points + 2, size_of::<Face>())
            + of(points + 4, 3 * size_of::<u32>())
            + cells
    }

    /// How many vertices there are, the four of the outer square included.
    #[inline]
    pub fn vertices(&self) -> u32 {
        self.vertices.len() as u32
    }

    /// The triangles that are there, those with an outer corner included.
    pub fn triangles(&self) -> impl ExactSizeIterator<Item = Triangle> + use<> {
        (0..self.faces.len() as u32).map(Triangle)
    }

    /// The site of a vertex.
    ///
    /// # Panics
    ///
    /// This and the methods below, when there is no such vertex or triangle.
    #[inline]
    pub fn site(&self, vertex: Vertex) -> Site {
        self.vertices[vertex as usize].site
    }

    /// The three vertices of a triangle, clockwise.
    #[inline]
    pub fn corners(&self, triangle: Triangle) -> [Vertex; 3] {
        self.faces[triangle.0 as usize].corners
    }

    /// Whether a corner of the triangle is one of the outer square.
    #[inline]
    pub fn is_outer(&self, triangle: Triangle) -> bool {
        self.corners(triangle).iter().any(|&v| v < OUTER)
    }

    /// Freezes a triangle, for good.
    #[inline]
    pub fn freeze(&mut self, triangle: Triangle) {
        self.faces[triangle.0 as usize].frozen = true;
    }

    /// Whether a triangle is frozen.
    #[inline]
    pub fn is_frozen(&self, triangle: Triangle) -> bool {
        self.faces[triangle.0 as usize].frozen
    }

    /// The triangle that holds a site, `None` on the border of the outer square.
    ///
    /// Of several, for a site on a side or at a vertex, it is the one that holds
    /// the places a little to the right of the site, and by far less above it.
    pub fn locate(&self, site: Site) -> Option<Triangle> {
        is_inside(site).then(|| self.beside(site, self.find(site, site)))
    }

    /// As [`locate`](Incremental::locate), for a place, `None` for one that is
    /// less than a step from the border of the outer square, or beyond it.
    ///
    /// But when any of several has a corner of the outer square, it is such a one: a
    /// place on the outline of the points is outside, on whichever side of them it lies.
    pub fn locate_place(&self, place: Place) -> Option<Triangle> {
        self.locate_after(place, None)
    }

    /// The same, found faster when the place looked up before, in the triangle that is
    /// given with it, is nearer than any vertex that the index has: along a gap between
    /// the points, where the way from a vertex crosses many triangles.
    pub(crate) fn locate_after(
        &self,
        place: Place,
        before: Option<(Place, Triangle)>,
    ) -> Option<Triangle> {
        let site = place.floor().filter(|&site| is_inside(site))?;
        let mut from = self.start(site);
        if let Some((last, triangle)) = before {
            let vertex = self.site(from.0);
            if apart(site, last.nearest()) < apart(site, vertex) {
                // The way from any corner stays in that triangle until it is near.
                from = (self.faces[triangle.0 as usize].corners[0], triangle.0);
            }
        }
        let triangle = self.walk(place, from);
        let on = self.sides(place, triangle).map(|s| s == 0);
        // Most places are on no side.
        if on == [false; 3] {
            return Some(Triangle(triangle));
        }
        let outer = self.outer_beside(on, triangle);
        Some(outer.unwrap_or_else(|| self.beside(place, triangle)))
    }

    /// One with an outer corner of the triangles that hold what lies on the sides `on` of
    /// `triangle`, one side or the two at a corner.
    fn outer_beside(&self, on: [bool; 3], triangle: u32) -> Option<Triangle> {
        let is_outer = |&t: &Triangle| self.is_outer(t);
        let face = &self.faces[triangle as usize];
        if on.iter().filter(|&&on| on).count() == 1 {
            let k = Face::place(on.map(u32::from), 1);
            return [triangle, face.beyond[k]]
                .map(Triangle)
                .into_iter()
                .find(is_outer);
        }
        // The corner between the two sides.
        let vertex = face.corners[Face::place(on.map(u32::from), 0)];
        let mut t = triangle;
        loop {
            if is_outer(&Triangle(t)) {
                return Some(Triangle(t));
            }
            let face = &self.faces[t as usize];
            t = face.beyond[(Face::place(face.corners, vertex) + 1) % 3];
            if t == triangle {
                return None;
            }
        }
    }

    /// Whether the triangles around `site` may have changed since there were
    /// `since` vertices: `false` says that the triangle that [`locate`] gives for it
    /// has the corners that it had then. It is `true` for every site when `since`
    /// is 0. Freezing is no change.
    ///
    /// To look only at the points for which something changed since they were
    /// looked at, a loop in passes takes the number of vertices at the start of a
    /// pass, and in the next asks for changes since then: these include those that
    /// the next pass itself has made so far.
    ///
    /// [`locate`]: Incremental::locate
    #[inline]
    pub fn changed(&self, site: Site, since: u32) -> bool {
        self.cells.changed(site, since)
    }

    /// Inserts a point.
    pub fn insert(&mut self, site: Site) -> Insertion {
        if !is_inside(site) {
            return Insertion::Outside;
        }
        let triangle = self.find(site, site);
        let sides = self.sides(site, triangle);
        self.split(site, triangle, sides)
    }

    /// Inserts a point of which [`locate`](Incremental::locate) has just given the
    /// triangle. With any other triangle it does as
    /// [`insert`](Incremental::insert).
    pub fn insert_in(&mut self, triangle: Triangle, site: Site) -> Insertion {
        if is_inside(site) && (triangle.0 as usize) < self.faces.len() {
            let sides = self.sides(site, triangle.0);
            if sides.iter().all(|&s| s >= 0) {
                return self.split(site, triangle.0, sides);
            }
        }
        self.insert(site)
    }

    /// On which side of the side opposite to each corner a target lies: above 0
    /// where the corner is, 0 on it.
    #[inline]
    fn sides(&self, target: impl Target, triangle: u32) -> [i128; 3] {
        let [a, b, c] = self.faces[triangle as usize].corners.map(|v| self.site(v));
        [
            target.right_of(b, c),
            target.right_of(c, a),
            target.right_of(a, b),
        ]
    }

    /// A triangle that holds a target inside the outer square; `near` is a site
    /// near it.
    #[inline]
    fn find(&self, target: impl Target, near: Site) -> u32 {
        self.walk(target, self.start(near))
    }

    /// A vertex near a site, and a triangle at it.
    #[inline]
    fn start(&self, near: Site) -> (u32, u32) {
        let vertex = self.cells.vertex(near).unwrap_or(0);
        (vertex, self.vertices[vertex as usize].triangle)
    }

    /// The same on the way from a vertex, at which `first` is a triangle.
    #[inline]
    fn walk(&self, target: impl Target, (start, first): (u32, u32)) -> u32 {
        let from = self.site(start);
        if target.is_at(from) {
            return first;
        }
        // The line passes a little to the left of what lies on it, so that it
        // meets no vertex. `right` and `left` are the ends of the side by which it
        // leaves a triangle.
        let mut triangle = self.around(start, first, |site| target.right_of(from, site) >= 0);
        let mut face = &self.faces[triangle as usize];
        let mut corner = Face::place(face.corners, start);
        let mut left = self.site(face.corners[(corner + 1) % 3]);
        let mut right = self.site(face.corners[(corner + 2) % 3]);
        while target.right_of(left, right) < 0 {
            #[cfg(test)]
            STEPS.set(STEPS.get() + 1);
            let beyond = face.beyond[corner];
            face = &self.faces[beyond as usize];
            let far = Face::place(face.beyond, triangle);
            triangle = beyond;
            let site = self.site(face.corners[far]);
            // The corners after the far one are `right` and `left`.
            if target.right_of(from, site) >= 0 {
                left = site;
                corner = (far + 2) % 3;
            } else {
                right = site;
                corner = (far + 1) % 3;
            }
        }
        triangle
    }

    /// The triangle around a vertex in which a way from it begins: `is_right` says
    /// whether the way passes to the right of a site, or through it. The search goes
    /// around from `first`.
    #[inline]
    fn around(&self, vertex: u32, first: u32, is_right: impl Fn(Site) -> bool) -> u32 {
        let mut triangle = first;
        let face = |t: u32| {
            let face = &self.faces[t as usize];
            (face, Face::place(face.corners, vertex))
        };
        let (mut at, mut corner) = face(triangle);
        // Clockwise while the way is to the right of the second side, otherwise
        // against the clock until it is to the right of the first. The angles are
        // below 180 degrees and make up the full circle, or at a corner of the
        // outer square the part of it that is inside: one of them has the way.
        if is_right(self.site(at.corners[(corner + 2) % 3])) {
            loop {
                #[cfg(test)]
                STEPS.set(STEPS.get() + 1);
                triangle = at.beyond[(corner + 1) % 3];
                (at, corner) = face(triangle);
                if !is_right(self.site(at.corners[(corner + 2) % 3])) {
                    return triangle;
                }
            }
        }
        while !is_right(self.site(at.corners[(corner + 1) % 3])) {
            #[cfg(test)]
            STEPS.set(STEPS.get() + 1);
            triangle = at.beyond[(corner + 2) % 3];
            (at, corner) = face(triangle);
        }
        triangle
    }

    /// Of the triangles that hold a target, of which `triangle` is one, the one
    /// that `locate` promises.
    #[inline]
    fn beside(&self, target: impl Target, triangle: u32) -> Triangle {
        let face = &self.faces[triangle as usize];
        let sides = self.sides(target, triangle);
        let on = sides.map(|s| s == 0);
        let found = match on {
            [false, false, false] => triangle,
            [true, false, false] | [false, true, false] | [false, false, true] => {
                let k = Face::place(sides.map(|s| u32::from(s != 0)), 0);
                let [a, b] = [1, 2].map(|i| self.site(face.corners[(k + i) % 3]));
                if Beside.is_right_of(a, b) {
                    triangle
                } else {
                    face.beyond[k]
                }
            }
            _ => {
                // The corner between the two sides.
                let k = Face::place(sides.map(|s| u32::from(s == 0)), 0);
                let vertex = face.corners[k];
                let site = self.site(vertex);
                let first = self.vertices[vertex as usize].triangle;
                self.around(vertex, first, |to| Beside.is_right_of(site, to))
            }
        };
        Triangle(found)
    }

    /// Inserts a point in a triangle that holds it, with `sides` as
    /// [`sides`](Self::sides) gives them.
    fn split(&mut self, site: Site, triangle: u32, sides: [i128; 3]) -> Insertion {
        let t = triangle;
        let face = self.faces[t as usize];
        let zeros = sides.iter().filter(|&&s| s == 0).count();
        if zeros == 2 {
            let k = Face::place(sides.map(|s| u32::from(s == 0)), 0);
            return Insertion::Duplicate(face.corners[k]);
        }
        if face.frozen {
            return Insertion::Frozen;
        }
        let vertex = self.vertices.len() as u32;
        if vertex - OUTER >= self.most {
            return Insertion::Full;
        }
        let new = self.faces.len() as u32;
        if zeros == 0 {
            // t = abc becomes pab, pbc and pca.
            let ([a, b, c], [ta, tb, tc]) = (face.corners, face.beyond);
            self.set(t, [vertex, a, b], [tc, new, new + 1]);
            self.push([vertex, b, c], [ta, new + 1, t]);
            self.push([vertex, c, a], [tb, t, new]);
            self.relink(ta, t, new);
            self.relink(tb, t, new + 1);
            self.vertices[c as usize].triangle = new;
            self.open.extend([t, new, new + 1]);
        } else {
            let k = Face::place(sides.map(|s| u32::from(s != 0)), 0);
            // The point is inside the outer square: there is a triangle beyond.
            let u = face.beyond[k];
            let other = self.faces[u as usize];
            if other.frozen {
                return Insertion::Frozen;
            }
            // t = cab and u = dba, with the point on ab, become pbc and pca, and
            // pad and pdb.
            let [c, a, b] = [0, 1, 2].map(|i| face.corners[(k + i) % 3]);
            let [ta, tb] = [1, 2].map(|i| face.beyond[(k + i) % 3]);
            let j = Face::place(other.beyond, t);
            let d = other.corners[j];
            let [ub, ua] = [1, 2].map(|i| other.beyond[(j + i) % 3]);
            self.set(t, [vertex, b, c], [ta, new, new + 1]);
            self.push([vertex, c, a], [tb, u, t]);
            self.set(u, [vertex, a, d], [ub, new + 1, new]);
            self.push([vertex, d, b], [ua, t, u]);
            self.relink(tb, t, new);
            self.relink(ua, u, new + 1);
            self.vertices[a as usize].triangle = u;
            self.vertices[b as usize].triangle = t;
            self.open.extend([t, new, u, new + 1]);
        }
        self.vertices.push(Corner { site, triangle: t });
        self.turn(site);
        self.mark(vertex);
        self.cells.add(vertex, site);
        Insertion::New(vertex)
    }

    /// Turns sides until those of the triangles in `open` pass, each of which has
    /// the new point, at `site`, as its first corner.
    fn turn(&mut self, site: Site) {
        // See the head of the module: fewer turns than vertices.
        let mut left = self.vertices.len();
        while let Some(s) = self.open.pop() {
            let near = self.faces[s as usize];
            let [n, sa, sb] = near.beyond;
            if n == NONE {
                continue;
            }
            let far = self.faces[n as usize];
            if far.frozen {
                continue;
            }
            let [p, a, b] = near.corners;
            let j = Face::place(far.beyond, s);
            let d = far.corners[j];
            let [at_a, at_b, at_d] = [a, b, d].map(|v| self.site(v));
            if !self.plane.in_circle(site, at_a, at_b, at_d) {
                continue;
            }
            debug_assert!(left > 0, "a side is turned for ever");
            left = left.saturating_sub(1);
            // s = pab and n = dba become pad and pdb. What n was to d it stays.
            let [nb, na] = [1, 2].map(|i| far.beyond[(j + i) % 3]);
            self.set(s, [p, a, d], [nb, n, sb]);
            self.set(n, [p, d, b], [na, sa, s]);
            self.relink(nb, n, s);
            self.relink(sa, s, n);
            self.vertices[a as usize].triangle = s;
            self.vertices[b as usize].triangle = n;
            self.open.extend([s, n]);
        }
    }

    #[inline]
    fn set(&mut self, triangle: u32, corners: [u32; 3], beyond: [u32; 3]) {
        self.faces[triangle as usize] = Face {
            corners,
            beyond,
            frozen: false,
        };
    }

    #[inline]
    fn push(&mut self, corners: [u32; 3], beyond: [u32; 3]) {
        self.faces.push(Face {
            corners,
            beyond,
            frozen: false,
        });
    }

    /// What was `old` beyond a side of `triangle` is `new` now.
    #[inline]
    fn relink(&mut self, triangle: u32, old: u32, new: u32) {
        if let Some(face) = self.faces.get_mut(triangle as usize) {
            face.beyond[Face::place(face.beyond, old)] = new;
        }
    }

    /// Notes that the triangles around a new vertex are new. They cover what was
    /// taken away, and nothing else changed.
    fn mark(&mut self, vertex: u32) {
        let first = self.vertices[vertex as usize].triangle;
        let mut triangle = first;
        loop {
            let face = &self.faces[triangle as usize];
            let [a, b, c] = face.corners.map(|v| self.site(v));
            let end = |of: fn(i32, i32) -> i32| [0, 1].map(|k| of(of(a[k], b[k]), c[k]));
            self.cells.mark([end(i32::min), end(i32::max)], vertex);
            triangle = face.beyond[1];
            if triangle == first {
                return;
            }
        }
    }
}

/// The square of a distance, in steps.
#[inline]
fn apart(a: Site, b: Site) -> f64 {
    let [x, y] = [0, 1].map(|k| f64::from(a[k]) - f64::from(b[k]));
    x * x + y * y
}

#[cfg(test)]
std::thread_local! {
    /// The triangles through which the walks of this thread went.
    pub(crate) static STEPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Whether a site lies inside the outer square, and not on its border.
#[inline]
fn is_inside(site: Site) -> bool {
    site.iter().all(|&v| v > i32::MIN && v < i32::MAX)
}

/// Grids over the box of the points, each with cells of twice the side of those
/// of the one before, up to a single cell.
#[derive(Clone, Debug)]
struct Cells {
    least: Site,
    /// From the least to the greatest site, in steps.
    extent: [u32; 2],
    /// The sides of the smallest cells are powers of two of steps.
    shift: [u32; 2],
    levels: Vec<Level>,
    /// A vertex in each cell of each level, or [`NONE`].
    near: Vec<u32>,
    /// For each vertex but the outer ones, which stands for a cell, one in each
    /// quarter of that cell, or [`NONE`].
    quarters: Vec<[u32; 4]>,
    /// The last vertex that changed triangles there.
    changed: Vec<u32>,
}

#[derive(Clone, Copy, Debug)]
struct Level {
    /// Where its cells begin.
    first: usize,
    columns: usize,
    /// The last change in any of its cells.
    changed: u32,
}

impl Cells {
    /// The most cells of the first level.
    fn most(points: usize) -> usize {
        points.saturating_mul(4).max(64)
    }

    fn new(plane: &Plane, bounds: [Site; 2], cell: f64, points: usize) -> Self {
        let [a, b] = bounds;
        let least = [0, 1].map(|k| a[k].min(b[k]));
        let extent = [0, 1].map(|k| a[k].abs_diff(b[k]));
        let mut shift = [[1, 0], [0, 1]].map(|step| {
            let steps = cell / plane.distance2([0, 0], step).sqrt();
            // 1 for what is no number.
            (steps as u32).max(1).ilog2()
        });
        let size = |shift: [u32; 2]| [0, 1].map(|k| (extent[k] >> shift[k]) as usize + 1);
        let cells = |[columns, rows]: [usize; 2]| columns.saturating_mul(rows);
        while cells(size(shift)) > Self::most(points) {
            shift = shift.map(|s| (s + 1).min(31));
        }
        let [mut columns, mut rows] = size(shift);
        let (mut levels, mut first) = (Vec::new(), 0);
        loop {
            levels.push(Level {
                first,
                columns,
                changed: 0,
            });
            first += columns * rows;
            if columns * rows == 1 {
                break;
            }
            columns = columns.div_ceil(2);
            rows = rows.div_ceil(2);
        }
        Self {
            least,
            extent,
            shift,
            levels,
            near: vec![NONE; first],
            quarters: Vec::with_capacity(points),
            changed: vec![0; first],
        }
    }

    fn memory(points: u64) -> u64 {
        Self::memory_of(points, (4 * points).max(64))
    }

    fn memory_within(points: u64, sides: [f64; 2], cell: f64) -> u64 {
        // A cell is longer than half of `cell` along each axis. Saturates, and what is
        // no number is no bound.
        let [columns, rows] = sides.map(|side| (2.0 * side / cell).max(0.0) + 1.0);
        let within = (columns * rows).ceil();
        let within = if within.is_nan() {
            u64::MAX
        } else {
            within as u64
        };
        Self::memory_of(points, within.min((4 * points).max(64)))
    }

    fn memory_of(points: u64, first: u64) -> u64 {
        // The levels above the first have at most as many cells as it, for a
        // single row, and otherwise about a third. Four quarters a point.
        8 * 2 * first + 1024 + 16 * points
    }

    /// The way to a site from the least one, for a site beyond the box to the
    /// nearest in it.
    #[inline]
    fn from(&self, site: Site) -> [u32; 2] {
        [0, 1].map(|k| {
            if site[k] <= self.least[k] {
                0
            } else {
                site[k].abs_diff(self.least[k]).min(self.extent[k])
            }
        })
    }

    #[inline]
    fn cell_at(&self, from: [u32; 2]) -> [u32; 2] {
        [0, 1].map(|k| from[k] >> self.shift[k])
    }

    /// The cell of a site on the first level.
    #[inline]
    fn cell(&self, site: Site) -> [u32; 2] {
        self.cell_at(self.from(site))
    }

    #[inline]
    fn index(level: &Level, up: usize, cell: [u32; 2]) -> usize {
        level.first + (cell[1] >> up) as usize * level.columns + (cell[0] >> up) as usize
    }

    /// The quarter in which a site lies of the cell that is reached from one of the
    /// first level by going into a quarter `depth` times; `None` for a step.
    #[inline]
    fn quarter(&self, from: [u32; 2], depth: u32) -> Option<usize> {
        let half = [0, 1].map(|k| self.shift[k].checked_sub(depth + 1));
        if half == [None, None] {
            return None;
        }
        let [x, y] = [0, 1].map(|k| half[k].map_or(0, |half| from[k] >> half & 1));
        Some((2 * y + x) as usize)
    }

    /// From the vertex of a cell of the first level to that of the smallest part of
    /// it around a site that has one, and the quarter of it that has none.
    #[inline]
    fn descend(&self, mut vertex: u32, from: [u32; 2]) -> (u32, Option<usize>) {
        let mut depth = 0;
        loop {
            let quarter = self.quarter(from, depth);
            match quarter.map(|q| self.quarters[(vertex - OUTER) as usize][q]) {
                None | Some(NONE) => return (vertex, quarter),
                Some(next) => vertex = next,
            }
            depth += 1;
        }
    }

    /// A vertex near a site, from the smallest cell around it that has one.
    #[inline]
    fn vertex(&self, site: Site) -> Option<u32> {
        let from = self.from(site);
        let cell = self.cell_at(from);
        let mut near = self
            .levels
            .iter()
            .enumerate()
            .map(|(up, level)| self.near[Self::index(level, up, cell)]);
        match near.next() {
            Some(first) if first != NONE => Some(self.descend(first, from).0),
            _ => near.find(|&v| v != NONE),
        }
    }

    /// Takes the next vertex.
    #[inline]
    fn add(&mut self, vertex: u32, site: Site) {
        self.quarters.push([NONE; 4]);
        let from = self.from(site);
        let cell = self.cell_at(from);
        for (up, level) in self.levels.iter().enumerate() {
            let near = &mut self.near[Self::index(level, up, cell)];
            if *near != NONE {
                if up == 0 {
                    let first = *near;
                    // Beyond the box several sites can be in one step of it.
                    if let (last, Some(quarter)) = self.descend(first, from) {
                        self.quarters[(last - OUTER) as usize][quarter] = vertex;
                    }
                }
                return;
            }
            *near = vertex;
        }
    }

    /// Notes a change in a box, on the first level where it meets no more than
    /// three columns and three rows.
    #[inline]
    fn mark(&mut self, [least, greatest]: [Site; 2], vertex: u32) {
        let (a, b) = (self.cell(least), self.cell(greatest));
        let across = |up: usize| (0..2).any(|k| (b[k] >> up) - (a[k] >> up) > 2);
        let mut up = 0;
        while across(up) {
            up += 1;
        }
        let level = &mut self.levels[up];
        level.changed = vertex;
        for row in a[1] >> up..=b[1] >> up {
            for column in a[0] >> up..=b[0] >> up {
                self.changed[level.first + row as usize * level.columns + column as usize] = vertex;
            }
        }
    }

    #[inline]
    fn changed(&self, site: Site, since: u32) -> bool {
        let cell = self.cell(site);
        self.levels.iter().enumerate().any(|(up, level)| {
            level.changed >= since && self.changed[Self::index(level, up, cell)] >= since
        })
    }
}

#[cfg(test)]
mod tests;
