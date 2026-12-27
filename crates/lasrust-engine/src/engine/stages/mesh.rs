//! The triangles that a chunk owns as features: their outline (ST-33) and themselves
//! (ST-34).

use lasrust_algo::delaunay::Delaunay;
use lasrust_algo::plane::Site;
use lasrust_core::vector::{Geometry, Polygon, Position};
use rayon::prelude::*;

use super::words::wider;
use crate::engine::Needs;
use crate::plan::{self, LargerBuffer};

/// So many triangles are in one feature at most: GDAL opens no GeoJSON file with a
/// feature of some 200,000 (D375).
const TRIANGLES: usize = 50_000;

/// The positions of such a feature.
pub(super) const POSITIONS: usize = 4 * TRIANGLES;

/// What a feature of triangles takes beside its text: four positions of 32 bytes and a
/// polygon each. A chunk of few points has them all in one, and its text in a list that
/// has just grown, which the vector files count once: 1,144 bytes a point were measured,
/// of which they count 512.
pub(super) const FEATURE: Needs = Needs {
    run: 0,
    chunk: 0,
    point: 700,
    at_most: 176 * TRIANGLES as u64,
};

/// The most bytes that the outline takes for each side as a geometry: three sides make
/// four positions, of 32 bytes, and a polygon, or fewer.
const GEOMETRY: u64 = 60;
/// Those that its text takes beside it: up to 40 a position, in a list that has just
/// grown and is there twice.
const TEXT: u64 = 160;

/// The triangles of a [`Triangulation`](super::Triangulation) that count and that the
/// chunk owns.
pub(super) struct Own<'t> {
    /// The triangulation, whose points are numbered, and the values of its points.
    of: Option<(&'t Delaunay, &'t [f64])>,
    /// Which triangles of all they are: a byte for each, which the plan counts.
    are_own: Vec<bool>,
    count: usize,
    unsure: Unsure,
}

impl<'t> Own<'t> {
    pub(super) fn new(
        of: Option<(&'t Delaunay, &'t [f64])>,
        are_own: Vec<bool>,
        unsure: Unsure,
    ) -> Self {
        Self {
            of,
            count: are_own.par_iter().filter(|&&is_own| is_own).count(),
            are_own,
            unsure,
        }
    }

    /// How many there are.
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.count
    }

    /// What points that the chunk did not read could change.
    pub(super) fn unsure(&self) -> Unsure {
        self.unsure
    }

    /// The most bytes that [`outline`](Self::outline) and the writing of it hold at once:
    /// they go by the sides of the outline, which no plan knows.
    pub(super) fn outline_bytes(&self) -> u64 {
        let Some((delaunay, _)) = self.of else {
            return 0;
        };
        let sides = delaunay.border(|triangle| self.are_own[triangle as usize]);
        let sides = sides.count() as u64;
        Delaunay::outline_bytes(sides).max(TEXT * sides) + GEOMETRY * sides
    }

    /// The polygons that they cover (FX-34), `None` when there are none.
    pub(super) fn outline(&self) -> Option<Geometry> {
        let (delaunay, _) = self.of.filter(|_| self.count > 0)?;
        let ring = |ring: Vec<u32>| -> Vec<Position> {
            let place = |&point: &u32| {
                let [x, y] = delaunay
                    .plane()
                    .coordinates(delaunay.kept()[point as usize]);
                Position::new(x, y)
            };
            ring.iter().map(place).collect()
        };
        let outline = delaunay.outline(|triangle| self.are_own[triangle as usize]);
        let polygons = outline.into_iter().map(|polygon| Polygon {
            outer: ring(polygon.outer),
            holes: polygon.holes.into_iter().map(ring).collect(),
        });
        Some(Geometry::MultiPolygon(polygons.collect()))
    }

    /// Themselves, each a polygon with Z, in the order of their corners and as many in
    /// one geometry as a feature may have. `heights` are those of the points, when the
    /// values of the triangulation are not.
    pub(super) fn meshes(self, heights: Option<&'t [f64]>) -> impl Iterator<Item = Geometry> + 't {
        // Of the very length: the plan counts them.
        let mut triangles = Vec::with_capacity(self.count);
        let numbers = 0..self.are_own.len() as u32;
        triangles.extend(numbers.filter(|&triangle| self.are_own[triangle as usize]));
        if let Some((delaunay, _)) = self.of {
            let key = |&triangle: &u32| -> [Site; 3] {
                corners(delaunay, triangle).map(|point| delaunay.kept()[point as usize])
            };
            triangles.par_sort_unstable_by_key(key);
        }
        let of = self.of;
        let mut from = 0;
        std::iter::from_fn(move || {
            let (delaunay, values) = of?;
            let heights = heights.unwrap_or(values);
            let part = &triangles[from..triangles.len().min(from + TRIANGLES)];
            from += part.len();
            let polygon = |&triangle: &u32| {
                let [a, b, c] = corners(delaunay, triangle).map(|point| {
                    let point = point as usize;
                    let [x, y] = delaunay.plane().coordinates(delaunay.kept()[point]);
                    Position::with_z(x, y, heights[point])
                });
                Polygon {
                    outer: vec![a, b, c, a],
                    holes: Vec::new(),
                }
            };
            (!part.is_empty()).then(|| Geometry::MultiPolygon(part.iter().map(polygon).collect()))
        })
    }
}

/// The box of the core region of a chunk, which a `hulls` without a triangulation makes
/// (ST-33): that of the disc of a query too, and of a chunk that was split that of the
/// whole, with its first piece. `None` for a region without an area, of which no polygon is
/// valid, and for the other pieces.
pub(super) fn frame(chunk: &plan::Chunk) -> Option<Geometry> {
    let b = match chunk.piece() {
        Some(piece) if piece.number > 0 => return None,
        Some(piece) => piece.whole,
        None => chunk.core().bounds()?,
    };
    let [west, south, east, north] = [b.xmin(), b.ymin(), b.xmax(), b.ymax()];
    let corners = [
        [west, south],
        [east, south],
        [east, north],
        [west, north],
        [west, south],
    ];
    let outer = corners.map(|[x, y]| Position::new(x, y)).to_vec();
    let holes = Vec::new();
    (west < east && south < north).then_some(Geometry::Polygon(Polygon { outer, holes }))
}

/// What points that the chunks did not read could change in their features (ST-11). It is a
/// least: next to a triangle that is not one of all points others may be missing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Unsure {
    /// The triangles that are not sure.
    pub(super) triangles: u64,
    /// The vertices at the edge of what was read of which triangles can be missing.
    pub(super) corners: u64,
}

impl Unsure {
    /// Adds those of another chunk.
    pub(super) fn add(&mut self, other: Self) {
        self.triangles += other.triangles;
        self.corners += other.corners;
    }

    /// What the run says of it once, with the buffer that it had. `max_edge` says nothing
    /// of the triangles here: one that counts, and that is there, has points around it that
    /// were not read, however short its sides are.
    pub(super) fn warning(self, larger: LargerBuffer) -> Option<String> {
        let triangles = match self.triangles {
            0 => None,
            1 => Some(
                "at least 1 triangle of the output is one that points that its chunk did not \
                 read could change"
                    .to_owned(),
            ),
            count => Some(format!(
                "at least {count} triangles of the output are such that points that their chunks \
                 did not read could change them"
            )),
        };
        let corners = match self.corners {
            0 => None,
            1 => {
                Some("triangles can be missing at 1 point, beyond which its chunk read none".into())
            }
            count => Some(format!(
                "triangles can be missing at {count} points, beyond which their chunks read none"
            )),
        };
        let all: Vec<String> = triangles.into_iter().chain(corners).collect();
        (!all.is_empty()).then(|| {
            let what = all.join(", and ");
            format!("{what}; {}", wider(larger, "the points"))
        })
    }
}

/// The points of a triangle, counterclockwise from the first by X and then Y.
pub(super) fn corners(delaunay: &Delaunay, triangle: u32) -> [u32; 3] {
    let mut points = delaunay.points(triangle);
    let sites = delaunay.sites(triangle);
    let first = (0..3).min_by_key(|&at| sites[at]).unwrap_or(0);
    // They are clockwise.
    points.rotate_left(first);
    points[1..].reverse();
    points
}

#[cfg(test)]
mod tests {
    use lasrust_core::BoundingBox;

    use super::*;
    use crate::pipeline::Query;
    use crate::plan::{Buffer, Chunks, Cutting, PlanError, Source, Split};

    /// The box of each chunk, that of a disc too; none for a file whose points all have
    /// one X, and for a query beside the catalog.
    #[test]
    fn the_frame_is_the_box_of_the_core_region() {
        let bounds = |b: [f64; 4]| BoundingBox::new(b[0], b[1], b[2], b[3]).unwrap();
        let frames = |boxes: &[[f64; 4]], queries: &[Query], is_cut: bool| -> Vec<_> {
            let sources = boxes.iter().map(|&b| Source {
                stem: "s".into(),
                bounds: bounds(b),
            });
            let cutting = Cutting {
                chunk: 0.0,
                queries,
                noprocess: None,
                buffer: Buffer::new(5.0, []).unwrap(),
            };
            let mut chunks = Chunks::new(sources.collect(), &cutting).unwrap();
            let corners = |chunk: plan::Chunk| {
                let frame = frame(&chunk)?;
                let ring: Vec<_> = frame.lines().flatten().map(|p| [p.x, p.y]).collect();
                Some(ring)
            };
            // Files are octrees that are cut once.
            if queries.is_empty() {
                let split = Split {
                    target: 10,
                    max_depth: 1,
                };
                let root = |source: usize| is_cut.then(|| bounds(boxes[source]));
                let count = |_: usize, _: &BoundingBox| Ok::<_, PlanError>(100);
                chunks.split(&split, root, count).unwrap();
                assert_eq!(chunks.len(), if is_cut { 4 } else { boxes.len() });
            }
            chunks.iter().map(corners).collect()
        };
        let ring = |[w, s, e, n]: [f64; 4]| Some(vec![[w, s], [e, s], [e, n], [w, n], [w, s]]);
        let files = [[0.0, 0.0, 10.0, 20.0], [30.0, 0.0, 30.0, 20.0]];
        assert_eq!(frames(&files, &[], false), [ring(files[0]), None]);
        let (x, y, radius) = (5.0, 5.0, 2.0);
        let queries = [
            Query::Circle { x, y, radius },
            Query::Rectangle(bounds([-3.0, 1.0, 4.0, 6.0])),
            Query::Rectangle(bounds([-3.0, 1.0, -1.0, 6.0])),
        ];
        let expected = [ring([3.0, 3.0, 7.0, 7.0]), ring([0.0, 1.0, 4.0, 6.0]), None];
        assert_eq!(frames(&files[..1], &queries, false), expected);
        // The box of the whole, once.
        let whole = [ring(files[0]), None, None, None];
        assert_eq!(frames(&files[..1], &[], true), whole);
    }

    #[test]
    fn the_warning_counts_the_triangles_and_where_some_can_be_missing() {
        let larger = LargerBuffer {
            than: 20.0,
            is_alone: false,
        };
        let warning = |triangles, corners| Unsure { triangles, corners }.warning(larger);
        assert_eq!(warning(0, 0), None);
        let tail = "outer edge of all points";
        let one = warning(1, 0).unwrap();
        assert!(one.starts_with("at least 1 triangle ") && one.ends_with(tail));
        let both = warning(2, 3).unwrap();
        assert!(both.starts_with("at least 2 triangles ") && both.ends_with(tail));
        assert!(both.contains("them, and triangles can be missing at 3 points, beyond"));
        assert!(
            warning(0, 1)
                .unwrap()
                .starts_with("triangles can be missing at 1 point, ")
        );
    }
}
