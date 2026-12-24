//! The ranges of the rasters that lasR does not repeat (V296), as the tests of
//! phase 3 read them.

#[path = "golden/mod.rs"]
mod golden;

use golden::{Manifest, json, path};

/// The exit of phase 3: at most 1 cell in 1,000 outside, by more than 1 mm.
const STEP: f64 = 1e-3;

#[test]
fn a_raster_lies_in_its_range_and_a_changed_one_does_not() {
    let manifest = Manifest::load();
    for (id, file, runs) in [
        ("chm_tin_first", "chm.tif", 10),
        ("chm_tin_first", "chm_filled.tif", 10),
        ("dtm_lattice", "lattice_4m.tif", 20),
        // One without a file of ranges, and with cells without data.
        ("dtm_max_edge", "short.tif", 1),
    ] {
        let case = manifest.case(id);
        let ranges = case.ranges(file);
        assert_eq!(ranges.runs, runs, "{id}");
        let bytes = std::fs::read(case.dir.join(format!("{file}.f32"))).unwrap();
        let bytes = bytes.as_chunks().0.iter();
        let mut cells: Vec<f32> = bytes.map(|b| f32::from_le_bytes(*b)).collect();
        assert_eq!(ranges.outside(0, &cells, 0.0), 0, "{id}: the first run");

        // The other end of each range is in it too, and what lies beyond not.
        if runs > 1 {
            let listed = json(&path(&format!("tests/golden/{id}/{file}.ranges.json")));
            let listed = listed["bands"][0]["cells"].as_array().unwrap();
            assert!(!listed.is_empty());
            let width = case.summary(file)["width"].as_u64().unwrap();
            let mut set = |end: usize, by: f64| {
                for cell in listed {
                    let at = cell[0].as_u64().unwrap() * width + cell[1].as_u64().unwrap();
                    cells[at as usize] = (cell[end].as_f64().unwrap() + by) as f32;
                }
                ranges.outside(0, &cells, STEP)
            };
            assert_eq!((set(2, 0.0), set(3, 0.0)), (0, 0));
            assert_eq!((set(2, -0.01), set(3, 0.01)), (listed.len(), listed.len()));
            set(2, 0.0);
        }
        let nodata = -9999.0;
        let full = cells.iter().position(|&c| c != nodata).unwrap();
        cells[full] = nodata;
        assert_eq!(ranges.outside(0, &cells, STEP), 1, "{id}: a cell lost");
        if let Some(empty) = cells.iter().skip(full + 1).position(|&c| c == nodata) {
            cells[full + 1 + empty] = 1.0;
            assert_eq!(ranges.outside(0, &cells, STEP), 2, "{id}: a cell made up");
        }
    }
}
