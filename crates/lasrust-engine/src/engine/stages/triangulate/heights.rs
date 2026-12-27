//! The value of a [`Triangulation`] at every point, those that no triangle holds included
//! (ST-13).

use lasrust_algo::index::{self, KdTree, Points};
use lasrust_core::Scaling;
use rayon::prelude::*;

use super::{Lookup, Shape, Triangulation};

/// The values of a triangulation for `transform_with`: in a triangle the interpolated
/// one, in a hole of `max_edge` none, and outside all of them that of the nearest vertex
/// that has one (D250), of equally near ones that with the smaller X, then the smaller Y
/// (D287).
#[derive(Debug)]
pub struct Heights<'t> {
    of: &'t Triangulation,
    /// The vertices by their places in `values`, which are in the order of X, then Y: of
    /// equally near ones the first is found.
    vertices: KdTree<2>,
    values: Vec<f64>,
    /// How X and Y of the vertices are stored.
    scaling: [Scaling; 2],
}

impl<'t> Heights<'t> {
    /// The bytes that they hold for each point of the triangulation: the tree and the
    /// value.
    pub(crate) const PER_POINT: f64 = 22.0;
    /// Those that they take beside while they are made: the X, Y and value of each vertex
    /// as they are sorted.
    pub(crate) const MAKING: f64 = 16.0;

    /// Those of a triangulation, `None` when `stop` said so. It is asked between the steps,
    /// of which none takes longer than a sort.
    ///
    /// # Errors
    ///
    /// Scales of X and Y between which there is no distance.
    pub fn new(
        of: &'t Triangulation,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<Self>, index::Error> {
        if stop() {
            return Ok(None);
        }
        let (plane, sites, values) = of.places();
        let mut all = Vec::with_capacity(sites.len());
        let with_value = (sites.iter().zip(values)).filter(|(_, value)| value.is_finite());
        all.extend(with_value.map(|(&site, &value)| (site, value)));
        // One for each place. The order of the sites is that of the coordinates.
        all.par_sort_unstable_by_key(|(site, _)| *site);
        if stop() {
            return Ok(None);
        }
        // The number that is stored, which a negative scale turns around.
        let stored = |&([x, y], _): &([i32; 2], f64)| match plane {
            Some(plane) => plane.site(x, y),
            None => [x, y],
        };
        let [x, y] = [0, 1].map(|axis| all.iter().map(|v| stored(v)[axis]).collect::<Vec<_>>());
        let scaling = plane.map_or([Scaling::IDENTITY; 2], |plane| plane.scalings());
        let points = Points::new([&x, &y], scaling, None)?;
        let Some(vertices) = KdTree::new_unless(&points, stop) else {
            return Ok(None);
        };
        drop((x, y));
        let values = all.iter().map(|(_, value)| *value).collect();
        Ok(Some(Self {
            of,
            vertices,
            values,
            scaling,
        }))
    }

    /// Whether there is no value for any point.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// The value at a point, and whether the points that the chunk did not read could not
    /// change it, nor give one where there is none (ST-11). The point is given by its
    /// stored X and Y and their scalings, and `lookup` is one of the triangulation.
    pub fn at(
        &self,
        lookup: &mut Lookup<'_>,
        stored: [i32; 2],
        scaling: [Scaling; 2],
    ) -> (Option<f64>, bool) {
        let [x, y] = [0, 1].map(|axis| scaling[axis].coordinate(stored[axis]));
        let found = lookup.find(x, y);
        if !found.is_outside {
            return (found.value, found.is_sure);
        }
        // Stored numbers are exact, and tell that two vertices are equally near.
        let from = match scaling == self.scaling {
            true => self.vertices.at_stored(stored),
            false => self.vertices.at([x, y]),
        };
        match self.vertices.nearest(&from) {
            Some(vertex) => {
                let known = self.of.known();
                let is_sure = found.is_surely_outside && known.covers_disc(x, y, vertex.distance);
                (Some(self.values[vertex.point as usize]), is_sure)
            }
            None => (None, self.of.known().is_everything()),
        }
    }
}

impl Triangulation {
    /// The places of the vertices with their values, and what the places mean.
    pub(super) fn places(&self) -> (Option<&super::Plane>, &[super::Site], &[f64]) {
        match &self.shape {
            Shape::NoPoint => (None, &[], &[]),
            Shape::NoTriangle {
                plane,
                sites,
                values,
                owned: _,
            } => (Some(plane), sites, values),
            Shape::Triangles(all) => {
                let delaunay = all.locator.delaunay();
                (Some(delaunay.plane()), delaunay.kept(), &all.values)
            }
        }
    }
}
