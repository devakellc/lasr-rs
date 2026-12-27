//! The bodies of the fuzz targets with the counting allocator of this
//! package, on stable, without libFuzzer: the budgets hold for every seed,
//! and what they are for goes beyond them. A seed goes through the bodies of
//! its own parser, by its extension.
//!
//! An input that a run of a target failed on, copied to
//! `fuzz/artifacts/<target>/`, is run here too, through every body: it has no
//! extension.

use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use lasrust_fuzz::budget::{Budget, Meter};
use lasrust_fuzz::{
    copc, crs, ept, filter, flatgeobuf, geojson, geotiff, las, lax, laz, meter, pipeline, s3, vpc,
};

/// The meter counts what every thread allocates: one test at a time.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The files under a directory of the repository, none when it is not there.
fn files(dir: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut dirs = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(dir)];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten() {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Whether a file is an `ept.json` or a hierarchy file, or a seed of theirs.
fn is_ept(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "json")
        && path
            .components()
            .any(|c| c.as_os_str() == "ept" || c.as_os_str() == "ept-test-multi")
}

/// Prints a path when the test fails over it. Printing each would make an output
/// that the harness holds, in a block of 64 KiB by now, and may free while
/// another test counts what is held.
struct Shown<'p>(&'p Path);

impl Drop for Shown<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            println!("{}", self.0.display());
        }
    }
}

#[test]
fn the_seeds_stay_within_the_budgets() {
    let _alone = alone();
    let made = files("fuzz/seeds");
    assert!(made.len() >= 188, "{made:?}");
    let (mut points, mut indexes) = (0, 0);
    let (mut seen, mut seen_copc, mut seen_s3) = (0, 0, 0);
    let (mut seen_crs, mut seen_text) = (0, 0);
    let corpus = files("tests/corpus")
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "json"));
    let (mut pipelines, mut rasters) = (0, 0);
    for path in corpus {
        let _shown = Shown(&path);
        let data = std::fs::read(&path).expect("a pipeline");
        let name = path.file_stem().expect("a name").to_string_lossy();
        let read = pipeline::read(&data, meter::peak);
        // `cells/` holds no pipeline, nor does the index.
        let in_cells = path.parent().is_some_and(|dir| dir.ends_with("cells"));
        let refused = in_cells || name == "index" || pipeline::refused(&name);
        assert_eq!(read, !refused, "{name}");
        pipelines += usize::from(read);
    }
    assert!(pipelines > 150, "{pipelines} pipelines of the corpus");
    for path in made
        .into_iter()
        .chain(files("tests/data"))
        .chain(files("tests/golden/lax"))
        .chain(files("tests/golden/copc/made"))
        .chain(files("fuzz/artifacts"))
    {
        let name = path.file_name().expect("a name").to_string_lossy();
        let has = |names: &[&str]| {
            let extension = path.extension().and_then(|e| e.to_str());
            extension.is_some_and(|e| names.contains(&e))
        };
        // What a run failed on has no extension: through every body.
        let any = path.extension().is_none() && path.iter().any(|p| p == "artifacts");
        // The other JSON files are not answers of a credential endpoint.
        let of_s3 = has(&["aws", "json", "xml"]) && path.iter().any(|p| p == "seeds");
        let of_crs = has(&["wkt", "keys"]);
        let _shown = Shown(&path);
        let data = std::fs::read(&path).expect("a seed");
        if any || is_ept(&path) {
            let info = ept::info(&data, meter::peak);
            let pages = ept::hierarchy(&data, meter::peak);
            assert!(any || info != pages, "one of the two");
        }
        if is_ept(&path) {
            continue;
        }
        if any || has(&["vpc"]) {
            vpc::parse(&data, meter::peak);
        }
        let is_pipeline = has(&["pipeline"]);
        if any || is_pipeline {
            let read = pipeline::read(&data, meter::peak);
            let refused = path.to_string_lossy().contains("refused");
            assert!(read != refused || !is_pipeline, "{}", path.display());
        }
        if any || has(&["tif"]) {
            let read = geotiff::read(&data, meter::peak);
            assert!(any || read != name.contains("refused"), "{name}");
            rasters += 1;
        }
        if any {
            geojson::write(&data, meter::peak);
            flatgeobuf::write(&data, meter::peak);
        }
        if any || has(&["lax"]) {
            assert!(lax::index(&data, meter::peak) || any);
            indexes += 1;
        }
        if any || of_s3 {
            let file = s3::shared_file(&data, meter::peak);
            let answer = s3::credentials(&data, meter::peak);
            let refusal = s3::refusal(&data, meter::peak);
            // Every seed of S3 is read but the answers that must be refused.
            if of_s3 {
                assert_eq!(file, name.ends_with(".aws"), "{name}");
                let good = name.ends_with(".json") && !name.contains("refused");
                assert_eq!(answer, good, "{name}");
                let known = name.ends_with(".xml")
                    && !matches!(&*name, "s3_past_64k.xml" | "s3_unknown_region.xml");
                assert_eq!(refusal, known, "{name}");
                seen_s3 += 1;
            }
        }
        if any || of_crs {
            crs::read(&data, meter::peak);
            seen_crs += usize::from(of_crs);
        }
        // The other text files are golden files.
        let of_text = has(&["txt"]) && path.iter().any(|p| p == "seeds");
        if any || of_text {
            let filters = filter::filter(&data, meter::peak);
            let metrics = filter::metrics(&data, meter::peak);
            if of_text {
                let is_metric = name.contains("metric");
                let read = if is_metric { metrics } else { filters };
                assert_eq!(read, !name.contains("refused"), "{name}");
                seen_text += 1;
            }
        }
        if any || has(&["las", "laz"]) {
            las::open(&data, meter::peak);
            las::read(&data, meter::peak);
            points += 1;
            let read = laz::read(&data, meter::peak);
            let read_copc = copc::read(&data, meter::peak);
            // A seed that no longer reads has lost its purpose.
            match &*name {
                "laz_deep.laz"
                | "laz_deep_no_table.laz"
                | "laz_table_past_64k.laz"
                | "laz_counts_disagree.laz"
                | "budget_laz_extra.laz"
                | "budget_laz_units.laz" => {
                    assert!(read, "{name} does not read");
                    seen += 1;
                }
                "laz_extra_60000.laz" | "laz_items_65535.laz" => {
                    assert!(!read, "{name} reads");
                    seen += 1;
                }
                "copc_pages_31_deep.laz" => {
                    assert!(read_copc, "{name} does not read");
                    seen += 1;
                }
                _ if name.ends_with(".copc.laz") => {
                    // Two of the damaged ones read whole: no point is lost.
                    let sound = !path.components().any(|c| c.as_os_str() == "damaged")
                        || ["parent-left-out.copc.laz", "nodes-swapped.copc.laz"].contains(&&*name);
                    assert_eq!(read_copc, sound, "{name}");
                    seen_copc += 1;
                }
                _ => {}
            }
        }
    }
    assert!(points >= 90 && indexes >= 18, "{points} {indexes}");
    assert!(rasters >= 3, "{rasters} GeoTIFF files");
    assert_eq!(seen, 9, "seeds of the LAZ and COPC readers");
    assert!(seen_copc >= 18, "{seen_copc} COPC files");
    assert_eq!(seen_s3, 15, "seeds of S3 access");
    assert!(seen_crs >= 47, "{seen_crs} seeds of the CRS");
    assert_eq!(seen_text, 101, "seeds of filters and metrics");
}

#[test]
fn the_rasters_stay_within_what_the_reader_says() {
    let _alone = alone();
    let (mut read, mut beside) = (0, 0);
    let written = files("tests/golden/geotiff_read");
    for path in written.into_iter().chain(files("tests/golden/geotiff")) {
        if path.extension().is_some_and(|e| e == "tif") {
            let _shown = Shown(&path);
            let data = std::fs::read(&path).expect("a raster");
            read += usize::from(geotiff::read(&data, meter::peak));
        } else if path.extension().is_some_and(|e| e == "xml") {
            let _shown = Shown(&path);
            let data = std::fs::read(&path).expect("a file beside a raster");
            assert!(geotiff::beside(&data, meter::peak));
            beside += 1;
        }
    }
    assert!(beside >= 1, "{beside}");
    // The WKT that cost the most to parse.
    for path in files("fuzz/seeds/crs") {
        if path.extension().is_some_and(|e| e == "wkt") {
            let _shown = Shown(&path);
            let wkt = std::fs::read(&path).expect("a WKT");
            let start: &[u8] = b"<PAMDataset><SRS>";
            geotiff::beside(&[start, &wkt, b"</SRS></PAMDataset>"].concat(), meter::peak);
        }
    }
    assert!(read >= 110, "{read}");
}

#[test]
fn the_vectors_stay_within_what_they_become() {
    let _alone = alone();
    let seeds = files("tests/golden/geojson");
    assert!(seeds.len() > 10);
    let binary = files("tests/golden/flatgeobuf");
    assert!(binary.len() > 10);
    // Any bytes make a layer: golden files, and rasters, whose bytes are any.
    let any = files("tests/golden/geotiff");
    for path in seeds.into_iter().chain(binary).chain(any) {
        let _shown = Shown(&path);
        let data = std::fs::read(&path).expect("a file");
        geojson::write(&data, meter::peak);
        flatgeobuf::write(&data, meter::peak);
    }
}

/// The most bytes held at once while `work` runs.
fn peak(mut work: impl FnMut()) -> usize {
    (meter::peak as Meter)(&mut work).expect("a count")
}

#[test]
fn the_meter_counts_what_is_held_at_once() {
    let _alone = alone();
    // The harness allocates and frees a little beside a test, as it starts
    // the next one: sizes of a megabyte and more, give or take 64 KiB.
    const MB: usize = 1 << 20;
    let about = |n: usize| n - (64 << 10)..n + (64 << 10);
    // Never written to, and freed before the end: counted all the same.
    let reserved = peak(|| drop(black_box(Vec::<u8>::with_capacity(160 * MB))));
    assert!(about(160 * MB).contains(&reserved), "{reserved}");
    let zeroed = peak(|| drop(black_box(vec![0u8; MB])));
    assert!(about(MB).contains(&zeroed), "{zeroed}");
    // One after the other, at most one is held; together, all of them.
    let one = peak(|| (0..16).for_each(|_| drop(black_box(vec![1u8; MB]))));
    assert!(about(MB).contains(&one), "{one}");
    let all = peak(|| {
        let many: Vec<_> = (0..16).map(|_| vec![1u8; MB]).collect();
        drop(black_box(many));
    });
    assert!(about(16 * MB).contains(&all), "{all}");
    // A list that grows holds its old block and the new one; the old one was
    // there before.
    let mut list = vec![1u8; MB];
    let grown = peak(|| list.reserve_exact(2 * MB));
    assert!(about(3 * MB).contains(&grown), "{grown}");
}

#[test]
#[should_panic(expected = "allocation out of proportion to the input: the work held")]
fn work_beyond_its_budget_fails() {
    let _alone = alone();
    let budget = Budget::new(10).and_first(20, 100);
    let allowed = (64 << 10) + 10 * 1000 + 20 * 100;
    assert_eq!(budget.bytes(1000), allowed);
    budget.run(meter::peak, "the work", 1000, || vec![0u8; allowed - 8192]);
    budget.run(meter::peak, "the work", 1000, || vec![0u8; allowed + 8192]);
}
