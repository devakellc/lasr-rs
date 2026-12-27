//! The codes of vertical CRS that GDAL knows, and the units of their heights. In a
//! text such as `EPSG:26917+5703` one that it does not know costs the whole CRS, so
//! that a VRT names these alone (IO-58). `tools/reference/geotiff.py` writes what GDAL
//! says of every code into `tests/golden/geotiff/gdal.json`, and a test of `lasrust-io`
//! compares the codes here with it.

use super::LinearUnit;

/// The first and the last code of each row of codes that EPSG gives to
/// vertical CRS, by the database of PROJ 9.4, that of the reference image.
#[rustfmt::skip]
const EPSG: &[[u16; 2]] = &[
    [3855, 3855], [3886, 3886], [3900, 3900], [4440, 4440], [4458, 4458],
    [5193, 5193], [5195, 5195], [5214, 5214], [5237, 5237], [5317, 5317],
    [5336, 5336], [5597, 5597], [5600, 5621], [5701, 5706], [5709, 5799],
    [5829, 5829], [5831, 5831], [5843, 5843], [5861, 5874], [5941, 5941],
    [6130, 6132], [6178, 6187], [6357, 6360], [6638, 6644], [6647, 6647],
    [6693, 6695], [6916, 6916], [7446, 7447], [7651, 7652], [7699, 7700],
    [7707, 7707], [7832, 7832], [7837, 7837], [7839, 7839], [7841, 7841],
    [7888, 7890], [7962, 7962], [7968, 7968], [7976, 7976], [7979, 7979],
    [8050, 8053], [8089, 8089], [8228, 8228], [8266, 8267], [8357, 8358],
    [8378, 8378], [8434, 8434], [8675, 8675], [8690, 8691], [8841, 8841],
    [8881, 8881], [8897, 8897], [8904, 8904], [8911, 8911], [9130, 9130],
    [9245, 9245], [9255, 9255], [9274, 9274], [9279, 9279], [9287, 9288],
    [9303, 9303], [9335, 9335], [9351, 9351], [9389, 9390], [9392, 9402],
    [9451, 9451], [9458, 9458], [9471, 9471], [9650, 9651], [9663, 9663],
    [9666, 9666], [9669, 9669], [9672, 9672], [9675, 9675], [9681, 9681],
    [9721, 9722], [9923, 9923], [9927, 9927], [10150, 10151], [10190, 10190],
    [10349, 10349], [10352, 10354], [10364, 10364], [10370, 10379], [10482, 10485],
    [20000, 20000], [20034, 20036],
];

/// The codes of GeoTIFF 1.0 for vertical CRS, which are none of EPSG, and
/// those of EPSG that GDAL reads in their place.
const GEOTIFF_1_0: &[(u16, u16)] = &[
    (5101, 5701),
    (5102, 5702),
    (5103, 5703),
    (5104, 5736),
    (5105, 5705),
    (5106, 5706),
    (5109, 5709),
    (5110, 5710),
    (5111, 5711),
    (5112, 5712),
    (5171, 5773),
];

/// Those of EPSG whose heights are not in metres: the first and the last code of each
/// row, and the metres in the unit, by the same database (its tables `vertical_crs`,
/// `axis` and `unit_of_measure`). Depths have the unit of their heights.
const FEET: &[(u16, u16, &str, f64)] = &[
    (5614, 5614, FOOT, 0.3048),
    (5702, 5702, US_FOOT, 1200.0 / 3937.0),
    (5754, 5754, "British foot (1936)", 0.304_800_749_1),
    (6130, 6132, FOOT, 0.3048),
    (6358, 6360, US_FOOT, 1200.0 / 3937.0),
    (8050, 8051, FOOT, 0.3048),
    (8052, 8053, US_FOOT, 1200.0 / 3937.0),
    (8228, 8228, FOOT, 0.3048),
    (8897, 8897, FOOT, 0.3048),
];
const FOOT: &str = "foot";
const US_FOOT: &str = "US survey foot";

/// The code of EPSG for one of the codes of GeoTIFF 1.0.
pub fn of_geotiff_1_0(code: u16) -> Option<u16> {
    let found = GEOTIFF_1_0.iter().find(|(old, _)| *old == code);
    found.map(|&(_, today)| today)
}

/// The code of EPSG for the vertical CRS that `code` means, when GDAL knows it.
pub fn epsg(code: u32) -> Option<u16> {
    let code = u16::try_from(code).ok()?;
    if let Some(today) = of_geotiff_1_0(code) {
        return Some(today);
    }
    let known = EPSG.iter().any(|&[a, b]| (a..=b).contains(&code));
    known.then_some(code)
}

/// The unit of the heights of a vertical CRS by its code, `None` for a code that is not
/// known (D342).
pub(super) fn unit(code: u32) -> Option<LinearUnit> {
    let code = epsg(code)?;
    let feet = FEET.iter().find(|(a, b, ..)| (*a..=*b).contains(&code));
    let (name, factor) = feet.map_or(("metre", 1.0), |&(_, _, name, factor)| (name, factor));
    Some(LinearUnit {
        name: name.to_owned(),
        factor,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heights_are_in_metres_but_for_some_codes() {
        for &(first, last, ..) in FEET {
            assert!((first..=last).all(|code| epsg(code.into()) == Some(code)));
        }
        let factor = |code| unit(code).map(|unit| unit.factor);
        assert_eq!(factor(5703), Some(1.0));
        assert_eq!(factor(6360), Some(1200.0 / 3937.0));
        assert_eq!(factor(8228), Some(0.3048));
        // Two of GeoTIFF 1.0: NGVD29 and NAVD88.
        assert_eq!(factor(5102), Some(1200.0 / 3937.0));
        assert_eq!(factor(5103), Some(1.0));
        assert_eq!([factor(0), factor(5030), factor(26917)], [None; 3]);
    }
}
