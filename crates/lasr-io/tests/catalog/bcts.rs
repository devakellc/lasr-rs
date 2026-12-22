//! The plan's P1-9 row: the `bcts` tiles as files, as a directory and as
//! `bcts.vpc` give the same bounds and counts, the same index once both sides
//! know it, and the CRS codes the row names, against what the golden files
//! record for lasR.

use std::path::PathBuf;

use lasr_core::crs::CrsKind;
use lasr_io::{Catalog, SourceKind, SpatialIndex};
use serde_json::Value;

use super::golden::Manifest;
use super::{Scratch, build, names, sources, told};

const TILES: [&str; 4] = ["bcts_1.laz", "bcts_2.laz", "bcts_3.laz", "bcts_4.laz"];

/// The summary lasR gave, whose fields are compared below.
fn summary(case: &str) -> Value {
    Manifest::load().case(case).result()[0]["summary"].clone()
}

/// The count is lasR's `npoints`. Its `area` is the sum of the areas of the
/// chunks, here the declared boxes of the files (DM-17, DM-19): lasR's own
/// record of the bounds, within the tolerance that `tests/golden/README.md`
/// gives areas.
fn assert_count_and_bounds(catalog: &Catalog, golden: &Value) {
    assert_eq!(catalog.point_count(), golden["npoints"].as_u64().unwrap());
    let area: f64 = catalog
        .sources()
        .iter()
        .map(|s| {
            let b = s.bounds();
            (b.xmax() - b.xmin()) * (b.ymax() - b.ymin())
        })
        .sum();
    let expected = golden["area"].as_f64().unwrap();
    assert!((area / expected - 1.0).abs() < 1e-12, "{area} {expected}");
}

#[test]
fn the_vpc_gives_what_lasr_reads_from_it() {
    // The tiles are not in the repository. Empty files in their place: the
    // catalog asks whether they are there and opens none.
    let dir = Scratch::new();
    let vpc = dir.copy("lasr/bcts/bcts.vpc", "bcts.vpc");
    let paths = TILES.map(|tile| dir.write(tile, ""));
    let catalog = build(&[&vpc]).unwrap();
    assert_eq!(names(&catalog), TILES);
    let golden = summary("summarise_bcts_vpc");
    assert_count_and_bounds(&catalog, &golden);
    // The CRS of the VPC: a compound WKT without root code, `epsg` 0.
    let crs = catalog.crs().unwrap();
    assert_eq!(
        crs.wkt().unwrap(),
        golden["crs"]["wkt"].as_str().unwrap().as_bytes()
    );
    assert_eq!(golden["crs"]["epsg"], 0);
    let info = crs.info();
    assert_eq!((info.code, info.kind), (None, Some(CrsKind::Compound)));
    assert_eq!((info.horizontal, info.vertical), (Some(3005), Some(5713)));
    assert_eq!(info.horizontal_kind, Some(CrsKind::Projected));
    // Nothing was opened. The VPC says nothing of an index, and the rest
    // waits for the files.
    for source in catalog.sources() {
        assert_eq!(source.is_indexed(), None);
        assert!(!source.is_filled() && source.is_crs_known());
        assert!(source.kind().is_none() && source.schema().is_none());
    }
    assert_eq!(catalog.sources()[0].z(), Some([325.83, 358.28]));
    assert_eq!(told(&catalog), []);
    let message = catalog.fill_all(&sources()).unwrap_err().to_string();
    assert!(message.contains("bcts_1.laz"), "{message}");
    assert!(message.contains("not a LAS file"), "{message}");
    // A tile that is not there is told before anything is read (IO-44).
    std::fs::remove_file(&paths[2]).unwrap();
    let error = build(&[&vpc]).unwrap_err();
    assert!(error.is_not_found(), "{error}");
    assert!(error.to_string().contains("bcts_3.laz"), "{error}");
}

/// The files themselves, 12 MB that are not in the repository.
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_files_directory_and_vpc_agree() {
    let data = std::env::var_os("LASR_RS_DATA").expect("LASR_RS_DATA");
    let dir = PathBuf::from(data).join("lasr").join("bcts");
    let files = build(&TILES.map(|t| dir.join(t))).unwrap();
    let directory = build(&[&dir]).unwrap();
    let vpc = build(&[dir.join("bcts.vpc")]).unwrap();

    assert_count_and_bounds(&files, &summary("summarise_bcts"));
    assert_count_and_bounds(&directory, &summary("summarise_bcts_directory"));
    for catalog in [&files, &directory] {
        // lasR reports EPSG 3005; the vertical code of key 4096 is V22.
        let golden = summary("summarise_bcts");
        let info = catalog.crs().unwrap().info();
        assert_eq!(info.code.map(u64::from), golden["crs"]["epsg"].as_u64());
        assert_eq!((info.horizontal, info.vertical), (Some(3005), Some(5713)));
        assert_eq!(told(catalog), []);
    }
    vpc.fill_all(&sources()).unwrap();
    assert_eq!(told(&vpc), []);
    for catalog in [&files, &directory, &vpc] {
        assert_eq!(names(catalog), TILES);
        assert_eq!(catalog.bounds(), files.bounds());
        for (a, b) in catalog.sources().iter().zip(files.sources()) {
            assert_eq!(a.location(), b.location());
            assert_eq!(a.point_count(), b.point_count());
            assert_eq!(a.bounds(), b.bounds());
            // The VPC writes 358.28 for the 358.28000000000003 of a header:
            // X and Y are equal to the bit, Z to the last one.
            let (za, zb) = (a.z().unwrap(), b.z().unwrap());
            assert!((0..2).all(|i| (za[i] - zb[i]).abs() < 1e-12 * zb[i]));
            assert_eq!(a.kind(), Some(SourceKind::Laz));
            assert_eq!(a.index(), Some(SpatialIndex::Lax));
            assert_eq!(a.is_indexed(), Some(true));
            assert_eq!(a.schema(), b.schema());
            let codes = |s: &lasr_io::CatalogSource| {
                let info = s.crs().unwrap().info().clone();
                (info.horizontal, info.vertical)
            };
            assert_eq!(codes(a), codes(b));
        }
    }
}
