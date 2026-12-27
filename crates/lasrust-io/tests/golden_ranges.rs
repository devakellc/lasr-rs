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
        ("dtm_half_metre", "dtm_half_metre.tif", 20),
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

            // Halfway between the ends, where these are far enough apart.
            let ends = |cell: &serde_json::Value| (cell[2].as_f64(), cell[3].as_f64());
            let mut far = 0;
            for cell in listed {
                let (Some(low), Some(high)) = ends(cell) else {
                    continue;
                };
                if high - low > 4.0 * STEP {
                    let at = cell[0].as_u64().unwrap() * width + cell[1].as_u64().unwrap();
                    cells[at as usize] = f64::midpoint(low, high) as f32;
                    far += 1;
                }
            }
            assert!(far > 0, "{id}");
            let between = if id.starts_with("dtm_") { far } else { 0 };
            assert_eq!(ranges.outside(0, &cells, STEP), between, "{id}");
            for cell in listed {
                let at = cell[0].as_u64().unwrap() * width + cell[1].as_u64().unwrap();
                cells[at as usize] = cell[2].as_f64().unwrap() as f32;
            }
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

/// Another run of lasR gives other files, so only the manifest tells that one
/// of these was changed by hand.
#[test]
fn the_manifest_has_the_digests_of_files_that_lasr_does_not_repeat() {
    let manifest = Manifest::load();
    for id in ["chm_tin_first", "dtm_half_metre", "dtm_lattice"] {
        let case = manifest.case(id);
        let digests = case.sha256.as_object().unwrap();
        assert!(digests.keys().eq(&case.files), "{id}");
        for (name, digest) in digests {
            let bytes = std::fs::read(case.dir.join(name)).unwrap();
            let found = golden::sha256::hex(&golden::sha256::sha256(&bytes));
            assert_eq!(digest.as_str(), Some(found.as_str()), "{id}/{name}");
        }
    }
}

/// `Case::classes` compares them with the digest in the summary of the cloud.
#[test]
fn the_classes_of_sor_ipf_and_ptd_are_kept_point_by_point() {
    let manifest = Manifest::load();
    for (id, file, points, noise) in [
        ("classify_ipf", "ipf.laz", 73_403, 59_439),
        ("classify_sor", "sor.laz", 9_066, 237),
        ("hw_classify_sor_filter", "sor_ground.laz", 9_066, 0),
        ("hw_classify_ipf_filter", "ipf_ground.laz", 73_403, 73_295),
    ] {
        let classes = manifest.case(id).classes(file);
        let found = classes.iter().filter(|&&c| c == 18).count();
        assert_eq!((classes.len(), found), (points, noise), "{id}");
    }
}
