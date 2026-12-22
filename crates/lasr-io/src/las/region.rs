//! The region a partial read asks for (5.9), and the test of the cells of a
//! spatial index against it.

use lasr_core::grid::BoundingBox;

/// A region of the plane, its edge included, as DM-22 tests a query: the
/// two kinds lasR asks a spatial index for. lasR grows them by the buffer
/// and by 1e-9 before it asks (`LASio::query`); whoever makes a region here
/// has added what it needs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Region {
    /// A rectangle.
    Rectangle(BoundingBox),
    /// A disc. One whose radius is negative or not a number holds no point.
    Circle {
        /// X of the centre.
        x: f64,
        /// Y of the centre.
        y: f64,
        /// The radius.
        radius: f64,
    },
}

impl Region {
    /// Whether a point lies in the region or on its edge.
    pub fn contains(&self, x: f64, y: f64) -> bool {
        match *self {
            Self::Rectangle(b) => b.xmin() <= x && x <= b.xmax() && b.ymin() <= y && y <= b.ymax(),
            Self::Circle {
                x: cx,
                y: cy,
                radius,
            } => {
                let (dx, dy) = (cx - x, cy - y);
                radius >= 0.0 && dx * dx + dy * dy <= radius * radius
            }
        }
    }

    /// The largest coordinate of the region along X and along Y, without
    /// sign: the size of the numbers its test rounds.
    pub(crate) fn largest(&self) -> [f64; 2] {
        match *self {
            Self::Rectangle(b) => [
                b.xmin().abs().max(b.xmax().abs()),
                b.ymin().abs().max(b.ymax().abs()),
            ],
            Self::Circle { x, y, radius } => [x.abs() + radius.abs(), y.abs() + radius.abs()],
        }
    }

    /// Whether the region may hold a point of a cell `[xmin, ymin, xmax,
    /// ymax]`, which has the points on its west and south edges and not those
    /// on the others; the edges may be infinite. Whenever
    /// [`contains`](Self::contains) holds for a point of the cell this does
    /// too, whatever the rounding: the nearest corner of the cell is no
    /// farther than the point, and the differences, their squares and the sum
    /// are rounded the same way for both.
    pub(crate) fn touches(&self, [xmin, ymin, xmax, ymax]: [f64; 4]) -> bool {
        match *self {
            Self::Rectangle(b) => {
                b.xmin() < xmax && b.xmax() >= xmin && b.ymin() < ymax && b.ymax() >= ymin
            }
            Self::Circle { x, y, radius } => {
                // The distance to the cell along an axis, 0 beside it.
                let away = |centre: f64, low: f64, high: f64| {
                    if high < centre {
                        centre - high
                    } else if low > centre {
                        low - centre
                    } else {
                        0.0
                    }
                };
                let (dx, dy) = (away(x, xmin, xmax), away(y, ymin, ymax));
                radius >= 0.0 && dx * dx + dy * dy <= radius * radius
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box on cell lines touches the cells it covers and those that begin
    /// on its east and north edges, whose points on that edge it holds; not
    /// those that end on its west and south edges, which hold none there.
    #[test]
    fn a_cell_has_its_west_and_south_edges() {
        let region = Region::Rectangle(BoundingBox::new(1.0, 1.0, 2.0, 2.0).unwrap());
        let touched = |x: f64, y: f64| region.touches([x, y, x + 1.0, y + 1.0]);
        let mut found = Vec::new();
        for x in 0..4 {
            for y in 0..4 {
                if touched(f64::from(x), f64::from(y)) {
                    found.push((x, y));
                }
            }
        }
        assert_eq!(found, [(1, 1), (1, 2), (2, 1), (2, 2)]);
        assert!(region.contains(2.0, 2.0) && region.contains(1.0, 1.0));
        assert!(!region.contains(2.0, 2.1) && !region.contains(f64::NAN, 1.5));
    }

    #[test]
    fn a_disc_of_no_radius_is_a_point() {
        let disc = |radius| Region::Circle {
            x: 1.0,
            y: 1.0,
            radius,
        };
        let cell = [0.0, 0.0, 2.0, 2.0];
        assert!(disc(0.0).contains(1.0, 1.0) && disc(0.0).touches(cell));
        for radius in [-1.0, f64::NAN] {
            assert!(!disc(radius).contains(1.0, 1.0) && !disc(radius).touches(cell));
        }
    }
}
