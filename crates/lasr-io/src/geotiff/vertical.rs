//! The codes of vertical CRS that GDAL knows. In a text such as
//! `EPSG:26917+5703` one that it does not know costs the whole CRS, so that a
//! VRT names these alone (IO-58). `tools/reference/geotiff.py` writes what GDAL
//! says of every code into `tests/golden/geotiff/gdal.json`, and a test
//! compares the tables here with it.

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

/// The code of EPSG for one of the codes of GeoTIFF 1.0.
pub(super) fn of_geotiff_1_0(code: u16) -> Option<u16> {
    let found = GEOTIFF_1_0.iter().find(|(old, _)| *old == code);
    found.map(|&(_, today)| today)
}

/// The code of EPSG for the vertical CRS that `code` means, when GDAL knows it.
pub(super) fn epsg(code: u32) -> Option<u16> {
    let code = u16::try_from(code).ok()?;
    if let Some(today) = of_geotiff_1_0(code) {
        return Some(today);
    }
    let known = EPSG.iter().any(|&[a, b]| (a..=b).contains(&code));
    known.then_some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(not(miri))]
    fn the_codes_are_those_that_gdal_knows() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/golden/geotiff/gdal.json");
        let found = std::fs::read(path).unwrap();
        let found: serde_json::Value = serde_json::from_slice(&found).unwrap();
        let vertical = &found["vertical_codes"];
        assert_eq!(vertical["epsg"], serde_json::json!(EPSG));
        assert_eq!(vertical["geotiff_1_0"], serde_json::json!(GEOTIFF_1_0));
        assert_eq!(epsg(5103), Some(5703));
        assert_eq!(epsg(5703), Some(5703));
        for none in [0, 5001, 5030, 5107, 26917, 99_999, 65_536 + 5703] {
            assert_eq!(epsg(none), None);
        }
    }
}
