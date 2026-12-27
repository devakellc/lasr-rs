//! What becomes of the vertical part of a CRS when x and y go to another.

use super::wkt::{self, Node};
use super::{Crs, CrsKind, CrsSource};

/// Why the heights of some points cannot be those of a CRS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoHeights {
    /// The target says what its heights are, and the CRS of the points does not.
    Unknown,
    /// Both say it, and they are not the same.
    Others,
}

impl std::fmt::Display for NoHeights {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unknown => {
                "the target CRS says what its heights are and the CRS of the points does not: \
                 give the points their vertical CRS with a `set_crs`, or take a target without one"
            }
            Self::Others => {
                "the target CRS has other heights than the points, and lasr-rs changes no \
                 heights, which takes a grid of the geoid: take a target without a vertical part"
            }
        })
    }
}

impl std::error::Error for NoHeights {}

/// Whether a CRS says what its heights are. GeoTIFF keys can give their unit alone.
fn has_heights(crs: &Crs) -> bool {
    let info = crs.info();
    let is_unit_alone = matches!(crs.source(), CrsSource::GeoKeys(_));
    info.vertical.is_some()
        || info.kind == Some(CrsKind::Compound)
        || (info.vertical_unit.is_some() && !is_unit_alone)
}

impl Crs {
    /// The CRS of points in `from` whose x and y are taken to this one and whose heights
    /// stay as they are: this one with the vertical part of `from`, where it has none of its
    /// own. The second value says that `from` has heights which the result cannot name: they
    /// are above an ellipsoid, or known by their unit alone, or the two CRS are of different
    /// versions of WKT.
    ///
    /// # Errors
    ///
    /// This one has a vertical part, which is not that of `from`.
    pub fn with_heights_of(&self, from: &Self) -> Result<(Self, bool), NoHeights> {
        let (own, given) = (self.info(), from.info());
        if has_heights(self) {
            if !has_heights(from) {
                return Err(NoHeights::Unknown);
            }
            let is_same =
                self == from || (own.vertical.is_some() && own.vertical == given.vertical);
            return match is_same {
                true => Ok((self.clone(), false)),
                false => Err(NoHeights::Others),
            };
        }
        if !has_heights(from) {
            // Without a word of them heights are taken for metres.
            let unit = given.vertical_unit.as_ref();
            let is_lost = unit.is_some_and(|unit| (unit.factor - 1.0).abs() > 1e-9);
            return Ok((self.clone(), is_lost));
        }
        if let Some(wkt) = self.compound(from) {
            return Ok((Self::from_wkt(wkt), false));
        }
        Ok(match (own.code, given.vertical) {
            (Some(code), Some(vertical)) => (Self::from_codes(Some(code), Some(vertical)), false),
            _ => (self.clone(), true),
        })
    }

    /// The WKT of this one with the vertical part of another, when both are of one version.
    fn compound(&self, from: &Self) -> Option<Vec<u8>> {
        let own = wkt::parse(self.wkt()?).ok()?;
        let other = wkt::parse(from.wkt()?).ok()?;
        let is_vertical = |node: &&Node<'_>| wkt::kind(node) == Some(CrsKind::Vertical);
        let vertical = wkt::crs_parts(&other).find(is_vertical)?;
        let keyword = if own.is(&["PROJCS", "GEOGCS"]) && vertical.is(&["VERT_CS"]) {
            "COMPD_CS"
        } else if own.is(&[
            "PROJCRS",
            "PROJECTEDCRS",
            "GEOGCRS",
            "GEOGRAPHICCRS",
            "GEODCRS",
        ]) && vertical.is(&["VERTCRS", "VERTICALCRS"])
        {
            "COMPOUNDCRS"
        } else {
            return None;
        };
        let name =
            |node: &Node<'_>| String::from_utf8_lossy(node.scalar(0).unwrap_or(b"")).into_owned();
        let name = format!("{} + {}", name(&own), name(vertical)).replace('"', "\"\"");
        let mut to = format!("{keyword}[\"{name}\",").into_bytes();
        own.write(&mut to);
        to.push(b',');
        vertical.write(&mut to);
        to.push(b']');
        Some(to)
    }
}
