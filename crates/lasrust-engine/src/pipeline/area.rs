//! The area of interest of a reader (ST-41): polygons, of which a run takes the points
//! that lie in them.
//!
//! The index by bands, the tests of a point and of a box, and the split of the boxes are
//! ported from a fork of lasR, `devakellc/lasR` (GPL-3.0), commit `8c038488`:
//! `PolygonShape` and `wkt_part_bboxes` of `src/LASRcore/Shape.cpp`. The WKT is read here
//! and not by GDAL.

use std::ops::Deref;
use std::sync::Arc;

use lasrust_core::BoundingBox;

use super::Query;

type Point = [f64; 2];

/// Polygons with holes, by the even-odd rule over all their rings.
#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    /// Whose sides have a length. The area is on the left of each.
    sides: Vec<[Point; 2]>,
    bounds: BoundingBox,
    /// The sides that reach into each of as many bands of one height, from the south.
    bands: Vec<Vec<u32>>,
    height: f64,
    /// The boxes of the polygons, in their order, each without what an earlier one has.
    boxes: Vec<BoundingBox>,
}

/// The queries of a reader (DM-19): circles first, and the area that they are clipped to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Queries {
    list: Vec<Query>,
    area: Option<Arc<Area>>,
}

impl Queries {
    /// These, and of their points those in the area.
    pub fn within(list: Vec<Query>, area: Area) -> Self {
        Self {
            list,
            area: Some(Arc::new(area)),
        }
    }

    /// The area, when there is one.
    pub fn area(&self) -> Option<&Arc<Area>> {
        self.area.as_ref()
    }
}

impl From<Vec<Query>> for Queries {
    fn from(list: Vec<Query>) -> Self {
        Self { list, area: None }
    }
}

impl Deref for Queries {
    type Target = [Query];

    fn deref(&self) -> &[Query] {
        &self.list
    }
}

impl Area {
    /// Reads a `POLYGON` or a `MULTIPOLYGON` in WKT. Heights and measures are left out,
    /// and so are polygons without a ring.
    ///
    /// # Errors
    ///
    /// Another geometry or text, a ring that does not end where it begins or has fewer than
    /// four places, a coordinate that is not finite, and an area of nothing.
    pub fn from_wkt(wkt: &str) -> Result<Self, String> {
        let polygons = Reader { left: wkt }.area()?;
        let mut sides = Vec::new();
        let mut boxes = Vec::new();
        for polygon in &polygons {
            let Some(outer) = polygon.first() else {
                continue;
            };
            subtract(bounds_of(outer)?, &mut boxes)?;
            for (number, ring) in polygon.iter().enumerate() {
                // The outer ring anticlockwise and the holes clockwise.
                let is_right = (twice(ring) > 0.0) == (number == 0);
                let of_ring = ring.windows(2).map(|side| match is_right {
                    true => [side[0], side[1]],
                    false => [side[1], side[0]],
                });
                sides.extend(of_ring.filter(|[a, b]| a != b));
            }
        }
        if sides.is_empty() {
            return Err("it has no polygon".into());
        }
        if u32::try_from(sides.len()).is_err() {
            return Err("it has too many sides".into());
        }
        let ends: Vec<Point> = sides.iter().map(|side| side[0]).collect();
        let bounds = bounds_of(&ends)?;
        // A few sides in each: enough to have few to look at, and one that spans the whole
        // height is not in too many.
        let count = (sides.len() / 2).clamp(1, 512);
        let height = (bounds.ymax() - bounds.ymin()) / count as f64;
        let count = if height > 0.0 { count } else { 1 };
        let mut area = Self {
            sides,
            bounds,
            bands: vec![Vec::new(); count],
            height,
            boxes,
        };
        for (side, [a, b]) in (0..).zip(&area.sides) {
            for band in area.band(a[1].min(b[1]))..=area.band(a[1].max(b[1])) {
                area.bands[band].push(side);
            }
        }
        // The rest of a box around another polygon can be without any of its own.
        let mut boxes = std::mem::take(&mut area.boxes);
        boxes.retain(|b| area.touches([b.xmin(), b.ymin(), b.xmax(), b.ymax()]));
        area.boxes = boxes;
        Ok(area)
    }

    /// Its box.
    pub fn bounds(&self) -> BoundingBox {
        self.bounds
    }

    /// The boxes of its polygons, in their order, each cut around those before it.
    pub fn boxes(&self) -> &[BoundingBox] {
        &self.boxes
    }

    fn band(&self, y: f64) -> usize {
        if self.height <= 0.0 {
            return 0;
        }
        // As a cast does: 0 for what is below.
        let band = ((y - self.bounds.ymin()) / self.height) as usize;
        band.min(self.bands.len() - 1)
    }

    /// The sides that reach into the bands between two heights; one can come twice.
    fn sides_between(&self, low: f64, high: f64) -> impl Iterator<Item = &[Point; 2]> {
        let bands = &self.bands[self.band(low)..=self.band(high)];
        bands.iter().flatten().map(|&i| &self.sides[i as usize])
    }

    /// Whether a point lies in it.
    pub fn contains(&self, x: f64, y: f64) -> bool {
        let b = &self.bounds;
        if !(x >= b.xmin() && x <= b.xmax() && y >= b.ymin() && y <= b.ymax()) {
            return false;
        }
        let crossed = self.sides_between(y, y).filter(|[a, b]| {
            (a[1] > y) != (b[1] > y) && x < a[0] + (y - a[1]) * (b[0] - a[0]) / (b[1] - a[1])
        });
        crossed.count() % 2 == 1
    }

    /// Whether a point lies in it or no farther from it than this.
    pub fn is_near(&self, x: f64, y: f64, distance: f64) -> bool {
        self.contains(x, y) || {
            let b = &self.bounds;
            x >= b.xmin() - distance
                && x <= b.xmax() + distance
                && y >= b.ymin() - distance
                && y <= b.ymax() + distance
                && self
                    .sides_between(y - distance, y + distance)
                    .any(|side| square_to(side, [x, y]) <= distance * distance)
        }
    }

    /// Whether all of a disc lies in it or no farther from it than `reach`. It can say no
    /// for one that does.
    pub fn holds(&self, [x, y]: [f64; 2], radius: f64, reach: f64) -> bool {
        // All of the disc is as near as its centre, and its radius more.
        (radius <= reach && self.is_near(x, y, reach - radius))
            || (radius.is_finite() && self.contains(x, y) && {
                let mut sides = self.sides_between(y - radius, y + radius);
                sides.all(|side| square_to(side, [x, y]) > radius * radius)
            })
    }

    /// How much of it lies in a rectangle `[xmin, ymin, xmax, ymax]`. Of polygons that
    /// share a place each counts.
    pub fn within(&self, of: [f64; 4]) -> f64 {
        // It is on the left of its sides: those that go west are above it.
        let part = |side: &[Point; 2]| match side[0][0] > side[1][0] {
            true => under(side, of),
            false => -under(side, of),
        };
        self.sides.iter().map(part).sum::<f64>().max(0.0)
    }

    /// Whether some of it can lie in this rectangle `[xmin, ymin, xmax, ymax]`.
    pub fn touches(&self, [west, south, east, north]: [f64; 4]) -> bool {
        let b = &self.bounds;
        if east < b.xmin() || west > b.xmax() || north < b.ymin() || south > b.ymax() {
            return false;
        }
        // Without a side in it the rectangle is inside or outside as a whole.
        self.contains(west, south)
            || self
                .sides_between(south, north)
                .any(|side| crosses(side, [west, south, east, north]))
    }
}

/// Twice the area in a ring, below 0 for one that goes clockwise.
fn twice(ring: &[Point]) -> f64 {
    let [x, y] = ring[0];
    let across = |two: &[Point]| {
        let [a, b] = [two[0], two[1]];
        (a[0] - x) * (b[1] - y) - (b[0] - x) * (a[1] - y)
    };
    ring.windows(2).map(across).sum()
}

/// What lies between the south edge of a rectangle and a side, within the rectangle.
fn under([a, b]: &[Point; 2], [west, south, east, north]: [f64; 4]) -> f64 {
    let [low, high] = [a[0].min(b[0]).max(west), a[0].max(b[0]).min(east)];
    if low >= high {
        return 0.0;
    }
    let slope = (b[1] - a[1]) / (b[0] - a[0]);
    // Its heights over the south edge at the two ends.
    let [first, last] = [low, high].map(|x| a[1] + (x - a[0]) * slope - south);
    let (less, more) = (first.min(last), first.max(last));
    let top = north - south;
    // The mean of the heights between 0 and the top.
    let mean = if more <= 0.0 {
        0.0
    } else if less >= top {
        top
    } else if less >= 0.0 && more <= top {
        f64::midpoint(less, more)
    } else {
        // Of the way up, the part that lies between.
        let square = |v: f64| v * v / 2.0;
        let (from, to) = (less.max(0.0), more.min(top));
        (square(to) - square(from) + (more - to) * top) / (more - less)
    };
    mean * (high - low)
}

/// The square of the distance of a point from a side.
fn square_to([a, b]: &[Point; 2], [x, y]: Point) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let along = ((x - a[0]) * dx + (y - a[1]) * dy) / (dx * dx + dy * dy);
    let along = along.clamp(0.0, 1.0);
    let (px, py) = (a[0] + along * dx - x, a[1] + along * dy - y);
    px * px + py * py
}

/// Whether a side meets a rectangle, after Liang and Barsky.
fn crosses([a, b]: &[Point; 2], [west, south, east, north]: [f64; 4]) -> bool {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (mut from, mut to) = (0.0_f64, 1.0_f64);
    for (p, q) in [
        (-dx, a[0] - west),
        (dx, east - a[0]),
        (-dy, a[1] - south),
        (dy, north - a[1]),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return false;
            }
        } else if p < 0.0 {
            from = from.max(q / p);
        } else {
            to = to.min(q / p);
        }
    }
    // The ends are rounded: rather one too many.
    from <= to + 1e-9
}

fn bounds_of(places: &[Point]) -> Result<BoundingBox, String> {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for [x, y] in places {
        b = [b[0].min(*x), b[1].min(*y), b[2].max(*x), b[3].max(*y)];
    }
    BoundingBox::new(b[0], b[1], b[2], b[3]).map_err(|error| error.to_string())
}

/// The most rectangles that the boxes may be cut into: each new one is cut around all
/// others.
const MOST_BOXES: usize = 20_000;

/// Adds the parts of a box that lie in none of those that are there, so that each point is
/// in the query of one.
fn subtract(of: BoundingBox, boxes: &mut Vec<BoundingBox>) -> Result<(), String> {
    let mut parts = vec![[of.xmin(), of.ymin(), of.xmax(), of.ymax()]];
    for b in boxes.iter() {
        let mut left = Vec::with_capacity(parts.len());
        for part in parts {
            let [west, south, east, north] = part;
            let [w, s] = [west.max(b.xmin()), south.max(b.ymin())];
            let [e, n] = [east.min(b.xmax()), north.min(b.ymax())];
            if w >= e || s >= n {
                left.push(part);
                continue;
            }
            // The columns beside it have the whole height.
            let around = [
                (w > west, [west, south, w, north]),
                (e < east, [e, south, east, north]),
                (s > south, [w, south, e, s]),
                (n < north, [w, n, e, north]),
            ];
            left.extend(
                around
                    .into_iter()
                    .filter(|(is, _)| *is)
                    .map(|(_, part)| part),
            );
        }
        parts = left;
    }
    if boxes.len() + parts.len() > MOST_BOXES {
        return Err(format!("its polygons make more than {MOST_BOXES} queries"));
    }
    let parts = parts.into_iter();
    boxes.extend(parts.filter_map(|[w, s, e, n]| BoundingBox::new(w, s, e, n).ok()));
    Ok(())
}

/// What is left of a text.
struct Reader<'t> {
    left: &'t str,
}

type Ring = Vec<Point>;

impl<'t> Reader<'t> {
    fn area(mut self) -> Result<Vec<Vec<Ring>>, String> {
        let kind = self.word().to_ascii_uppercase();
        let (kind, suffix) = match kind.strip_suffix("ZM").or(kind.strip_suffix(['Z', 'M'])) {
            Some(kind) => (kind.to_owned(), true),
            None => (kind, false),
        };
        let mut is_empty = false;
        let next = self.word().to_ascii_uppercase();
        match next.as_str() {
            "" => {}
            "Z" | "M" | "ZM" if !suffix => {
                is_empty = match self.word().to_ascii_uppercase().as_str() {
                    "" => false,
                    "EMPTY" => true,
                    _ => return Err(self.expected("`(`")),
                }
            }
            "EMPTY" => is_empty = true,
            _ => return Err(self.expected("`(`")),
        }
        let polygons = match kind.as_str() {
            "POLYGON" | "MULTIPOLYGON" if is_empty => Vec::new(),
            "POLYGON" => vec![self.polygon()?],
            "MULTIPOLYGON" => {
                self.list(|reader| match reader.word().to_ascii_uppercase().as_str() {
                    "" => reader.polygon(),
                    "EMPTY" => Ok(Vec::new()),
                    _ => Err(reader.expected("a polygon")),
                })?
            }
            _ => return Err("it must be a POLYGON or a MULTIPOLYGON in WKT".into()),
        };
        self.left = self.left.trim_start();
        match self.left.is_empty() {
            true => Ok(polygons),
            false => Err(self.expected("nothing")),
        }
    }

    fn polygon(&mut self) -> Result<Vec<Ring>, String> {
        self.list(|reader| {
            let ring = reader.list(Self::place)?;
            if ring.len() < 4 {
                return Err("a ring has fewer than 4 places".into());
            }
            if ring.first() != ring.last() {
                return Err("a ring does not end where it begins".into());
            }
            Ok(ring)
        })
    }

    /// `(`, some with `,` in between, and `)`.
    fn list<T>(
        &mut self,
        mut one: impl FnMut(&mut Self) -> Result<T, String>,
    ) -> Result<Vec<T>, String> {
        if !self.takes('(') {
            return Err(self.expected("`(`"));
        }
        let mut all = vec![one(self)?];
        while self.takes(',') {
            all.push(one(self)?);
        }
        match self.takes(')') {
            true => Ok(all),
            false => Err(self.expected("`,` or `)`")),
        }
    }

    fn place(&mut self) -> Result<Point, String> {
        let mut numbers = Vec::with_capacity(4);
        loop {
            let left = self.left.trim_start();
            let end = left.find(|c: char| c.is_whitespace() || "(),".contains(c));
            let (number, rest) = left.split_at(end.unwrap_or(left.len()));
            if number.is_empty() {
                break;
            }
            let number = number.parse().ok().filter(|v: &f64| v.is_finite());
            numbers.push(number.ok_or_else(|| self.expected("a number"))?);
            self.left = rest;
        }
        match numbers[..] {
            [x, y] | [x, y, _] | [x, y, _, _] => Ok([x, y]),
            _ => Err(self.expected("a place of 2 to 4 numbers")),
        }
    }

    fn takes(&mut self, sign: char) -> bool {
        let left = self.left.trim_start().strip_prefix(sign);
        self.left = left.unwrap_or(self.left);
        left.is_some()
    }

    /// The letters that come next, or none.
    fn word(&mut self) -> &'t str {
        let left = self.left.trim_start();
        let end = left.find(|c: char| !c.is_ascii_alphabetic());
        let (word, rest) = left.split_at(end.unwrap_or(left.len()));
        self.left = rest;
        word
    }

    fn expected(&self, what: &str) -> String {
        let next: String = self.left.trim_start().chars().take(20).collect();
        match next.is_empty() {
            true => format!("{what} is expected at its end"),
            false => format!("{what} is expected before '{next}'"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::random::Random;

    fn edges(b: &BoundingBox) -> [f64; 4] {
        [b.xmin(), b.ymin(), b.xmax(), b.ymax()]
    }

    #[test]
    fn texts() {
        let square = "((0 0, 0 9, 9 9, 9 0, 0 0))";
        for text in [
            format!("POLYGON {square}"),
            format!(" polygon{square} "),
            "POLYGON Z ((0 0 5, 0 9 5, 9 9 5, 9 0 5, 0 0 5))".into(),
            "PolygonZM((0 0 5 1,0 9 5 1,9 9 5 1,9 0 5 1,0 0 5 1))".into(),
            format!("MULTIPOLYGON ({square})"),
            format!("MULTIPOLYGON (EMPTY, {square})"),
            "POLYGON ((0 0, 0 9e0, 9.0 9, +9 0, 9 0, -0 0))".into(),
        ] {
            let area = Area::from_wkt(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
            assert_eq!(edges(&area.bounds()), [0.0, 0.0, 9.0, 9.0], "{text}");
            assert!(area.contains(4.0, 4.0) && !area.contains(10.0, 4.0));
        }
        for (text, expected) in [
            ("", "it must be a POLYGON or a MULTIPOLYGON in WKT"),
            (
                "POINT (1 2)",
                "it must be a POLYGON or a MULTIPOLYGON in WKT",
            ),
            ("POLYGON EMPTY", "it has no polygon"),
            (
                "POLYGON ((0 0, 1 1, 0 0))",
                "a ring has fewer than 4 places",
            ),
            (
                "POLYGON ((0 0, 1 0, 1 1, 0 1))",
                "a ring does not end where it begins",
            ),
            (
                "POLYGON ((0 0, 1 a, 1 1, 0 0))",
                "a number is expected before 'a, 1 1, 0 0))'",
            ),
            (
                "POLYGON ((0 0, 1 inf, 1 1, 0 0))",
                "a number is expected before 'inf, 1 1, 0 0))'",
            ),
            (
                "POLYGON ((0 0, 1, 1 1, 0 0))",
                "a place of 2 to 4 numbers is expected before ', 1 1, 0 0))'",
            ),
            (
                "POLYGON ((0 0, 1 0, 1 1, 0 0)",
                "`,` or `)` is expected at its end",
            ),
            (
                "POLYGON ((0 0, 1 0, 1 1, 0 0)) x",
                "nothing is expected before 'x'",
            ),
            ("POLYGON ((1 1, 1 1, 1 1, 1 1))", "it has no polygon"),
        ] {
            assert_eq!(Area::from_wkt(text).unwrap_err(), expected, "{text}");
        }
    }

    /// Stars with holes at random, against the same tests over all sides.
    #[test]
    fn the_bands_leave_nothing_out() {
        let mut random = Random::new(5);
        let mut found = [0; 5];
        for _ in 0..200 {
            let mut unit = || random.below(1 << 20) as f64 / f64::from(1 << 20);
            let corners = 3 + (unit() * 60.0) as usize;
            let mut ring = |x: f64, y: f64, most: f64| {
                let at = |i: usize, by: f64| {
                    let turn = i as f64 / corners as f64 * std::f64::consts::TAU;
                    format!("{} {}", x + by * turn.cos(), y + by * turn.sin())
                };
                let mut places: Vec<String> = (0..corners)
                    .map(|i| at(i, most * (0.5 + 0.5 * unit())))
                    .collect();
                places.push(places[0].clone());
                format!("({})", places.join(","))
            };
            let (outer, hole, other) = (
                ring(0.0, 0.0, 50.0),
                ring(0.0, 0.0, 20.0),
                ring(80.0, 10.0, 25.0),
            );
            let area = format!("MULTIPOLYGON (({outer},{hole}),({other}))");
            let area = Area::from_wkt(&area).unwrap();
            for _ in 0..200 {
                let [x, y] = [unit() * 180.0 - 60.0, unit() * 120.0 - 60.0];
                let crossed = area.sides.iter().filter(|[a, b]| {
                    (a[1] > y) != (b[1] > y)
                        && x < a[0] + (y - a[1]) * (b[0] - a[0]) / (b[1] - a[1])
                });
                let inside = crossed.count() % 2 == 1;
                assert_eq!(area.contains(x, y), inside);
                let by = unit() * 10.0;
                let near = area
                    .sides
                    .iter()
                    .any(|side| square_to(side, [x, y]) <= by * by);
                assert_eq!(area.is_near(x, y, by), inside || near);
                // A point of the area in a box touches it.
                let [w, h] = [unit() * 30.0, unit() * 30.0];
                let of = [x, y, x + w, y + h];
                let grid = (0..64).map(|i| {
                    [
                        x + w * f64::from(i % 8) / 7.0,
                        y + h * f64::from(i / 8) / 7.0,
                    ]
                });
                let holds = grid.clone().any(|[x, y]| area.contains(x, y));
                let touches = area.touches(of);
                assert!(touches || !holds, "{of:?}");
                found[usize::from(inside)] += 1;
                found[2] += usize::from(near && !inside);
                found[3 + usize::from(touches)] += 1;
            }
        }
        assert!(found.iter().all(|&n| n > 2000), "{found:?}");
    }

    #[test]
    fn how_much_lies_in_a_rectangle() {
        // The hole goes as its ring does, and the second polygon clockwise.
        let area = Area::from_wkt(
            "MULTIPOLYGON (((0 0, 10 0, 0 10, 0 0), (1 1, 3 1, 3 3, 1 3, 1 1)), \
             ((20 0, 20 4, 24 4, 24 0, 20 0)))",
        );
        let area = area.unwrap();
        let near = |of, expected: f64| {
            let found = area.within(of);
            assert!(
                (found - expected).abs() < 1e-9,
                "{of:?}: {found}, not {expected}"
            );
        };
        near([-9.0, -9.0, 99.0, 99.0], 50.0 - 4.0 + 16.0);
        near([0.0, 0.0, 10.0, 10.0], 46.0);
        near([2.0, 2.0, 22.0, 3.0], 7.5 - 1.0 - 2.0 + 2.0);
        near([5.0, 5.0, 10.0, 10.0], 0.0);
        near([4.0, 4.0, 6.0, 6.0], 2.0);
        near([-5.0, 0.0, 0.0, 9.0], 0.0);
    }

    /// The boxes cover those of all polygons, and share no more than sides.
    #[test]
    fn the_boxes_share_no_place() {
        let square = |x: f64, y: f64, w: f64| {
            let (e, n) = (x + w, y + w);
            format!("(({x} {y},{e} {y},{e} {n},{x} {n},{x} {y}))")
        };
        let all = [
            (0.0, 0.0, 10.0),
            (5.0, 5.0, 10.0),
            (2.0, 2.0, 3.0),
            (-5.0, 4.0, 30.0),
        ];
        let text: Vec<String> = all.iter().map(|&(x, y, w)| square(x, y, w)).collect();
        let area = Area::from_wkt(&format!("MULTIPOLYGON ({})", text.join(","))).unwrap();
        for i in 0..80 * 80 {
            let [x, y] = [i % 80, i / 80].map(|v| f64::from(v) * 0.5 - 7.25);
            let holds = |[w, s, e, n]: [f64; 4]| x > w && x < e && y > s && y < n;
            let asked = all.iter().any(|&(x, y, w)| holds([x, y, x + w, y + w]));
            let count = area.boxes().iter().filter(|b| holds(edges(b))).count();
            assert_eq!(count, usize::from(asked), "{x} {y}");
        }
    }
}
