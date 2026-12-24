//! The VRT of a run (IO-58), against those that `gdalbuildvrt` made for lasR.

use lasr_io::geotiff::VrtPlan;

use super::corpus::{las_crs, raster};
use super::*;
use crate::golden::Manifest;

pub fn text(grids: &[Grid], names: &[&str], bands: &[&str], crs: Option<&Crs>) -> String {
    let location = Location::Local("out/a.vrt".into());
    let plan = VrtPlan::new(&location, grids, bands.iter().copied(), crs).unwrap();
    let mut out = Vec::new();
    plan.write(names, &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

/// The lines of a VRT but those that lasr-rs writes in its own way: the CRS,
/// the numbers of the transform, the size of a tile.
fn lines(vrt: &str) -> Vec<String> {
    vrt.lines()
        .filter(|l| !l.starts_with("  <SRS"))
        .map(|line| {
            let Some(numbers) = line
                .strip_prefix("  <GeoTransform>")
                .and_then(|l| l.strip_suffix("</GeoTransform>"))
            else {
                // And the `./` before a name.
                return line.replace("\"256\"", "\"512\"").replace("\">./", "\">");
            };
            let numbers = numbers
                .split(',')
                .map(|n| n.trim().parse::<f64>().unwrap() + 0.0);
            format!("{:?}", numbers.collect::<Vec<_>>())
        })
        .collect()
}

#[test]
fn a_vrt_is_that_of_lasr() {
    let manifest = Manifest::load();
    let crs = Crs::from_codes(Some(3005), Some(5713));
    for (id, stem, band) in [
        ("rasterize_vrt", "bcts_mean", "z_mean"),
        ("rasterize_vrt_empty", "bcts_high", "max"),
    ] {
        let case = manifest.case(id);
        let names: Vec<String> = (1..=4).map(|i| format!("bcts_{i}_{stem}.tif")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let rasters: Vec<Raster> = names.iter().map(|n| raster(&case, n)).collect();
        let grids: Vec<Grid> = rasters.iter().map(|r| *r.grid()).collect();
        let theirs = std::fs::read_to_string(case.dir.join(format!("{stem}.vrt"))).unwrap();
        // lasR lists as many files as chunks have points (V34).
        let listed = theirs.matches("<ComplexSource>").count();
        let ours = text(&grids[..listed], &names[..listed], &[band], Some(&crs));
        assert_eq!(lines(&ours), lines(&theirs), "{id}");
        // The two parts of the CRS of the source (V22).
        assert!(ours.contains("  <SRS>EPSG:3005+5713</SRS>\n"), "{ours}");
        let ours = text(&grids, &names, &[band], None);
        assert_eq!(ours.matches("<ComplexSource>").count(), 4);
        assert!(!ours.contains("SRS"));
        let size = |r: &str| ours.contains(&format!("rasterYSize=\"{r}\""));
        assert!(size(if listed == 4 { "213" } else { "107" }), "{ours}");
    }
}

#[test]
fn each_band_lists_every_file() {
    let grids = [
        grid(-5.0, -5.0, 3, 2, 0.1),
        grid(-2.0, -7.0, 600, 4, 0.1),
        grid(1e6, 1e6, 1, 1, 0.1),
    ];
    let names = ["a&b.tif", " c.tif", "NITF_IM:0:\r.tif"];
    let vrt = text(&grids, &names, &["x<y", ""], None);
    assert_eq!(
        vrt.matches("<SourceFilename relativeToVRT=\"1\">").count(),
        6
    );
    assert_eq!(vrt.matches("<Description>").count(), 1);
    for part in [
        "rasterXSize=\"1000006\" rasterYSize=\"1000008\"",
        "<Description>x&lt;y</Description>",
        ">./a&amp;b.tif<",
        ">./&#32;c.tif<",
        ">./NITF_IM:0:&#13;.tif<",
        "<DstRect xOff=\"0\" yOff=\"1000004\" xSize=\"3\" ySize=\"2\" />",
        "<DstRect xOff=\"3\" yOff=\"1000004\" xSize=\"600\" ySize=\"4\" />",
        "<DstRect xOff=\"1000005\" yOff=\"0\" xSize=\"1\" ySize=\"1\" />",
        "<SourceBand>2</SourceBand>",
        "<ColorInterp>Undefined</ColorInterp>",
    ] {
        assert!(vrt.contains(part), "{part}: {vrt}");
    }
}

#[test]
fn the_crs_of_a_vrt_is_a_wkt_or_codes() {
    let one = [grid(0.0, 0.0, 1, 1, 1.0)];
    let of = |crs: &Crs| {
        let location = Location::Local("a.vrt".into());
        let plan = VrtPlan::new(&location, &one, ["a"], Some(crs)).unwrap();
        let vrt = text(&one, &["b.tif"], &["a"], Some(crs));
        let srs = vrt.split_once("<SRS>").map(|(_, rest)| {
            let (srs, _) = rest.split_once("</SRS>").unwrap();
            srs.to_owned()
        });
        (srs, plan.warnings().len())
    };
    let wkt = Crs::from_wkt("PROJCS[\"é\"]");
    assert_eq!(of(&wkt), (Some("PROJCS[&quot;é&quot;]".into()), 0));
    let table = of(&Crs::from_codes(Some(26917), None)).0.unwrap();
    assert!(table.starts_with("PROJCS[&quot;NAD83 / UTM zone 17N"));
    // GDAL may know a code that the table lacks.
    let absent = Crs::from_codes(Some(9473), None);
    assert_eq!(of(&absent), (Some("EPSG:9473".into()), 0));
    let user = las_crs("synthetic/crs/geotiff_user_defined.las").unwrap();
    assert_eq!(of(&user), (None, 1));
    assert_eq!(of(&Crs::from_wkt("A".repeat(100_001))), (None, 1));
    for no_wkt in ["PROJCS[\"a\"", "/etc/passwd", "EPSG:3857", "http://a.b/c"] {
        assert_eq!(of(&Crs::from_wkt(no_wkt)), (None, 1), "{no_wkt}");
    }
    // A vertical code that GDAL does not know would cost the whole CRS.
    for (vertical, expected, warnings) in [
        (5703, "EPSG:26917+5703", 0),
        (5103, "EPSG:26917+5703", 0),
        (5001, "EPSG:26917", 1),
        (99_999, "EPSG:26917", 1),
    ] {
        let crs = Crs::from_codes(Some(26917), Some(vertical));
        assert_eq!(of(&crs), (Some(expected.into()), warnings), "{vertical}");
    }
    // DM-37: the code given with a WKT, as in the keys of the files.
    let text = |code| lasr_core::crs::epsg::lookup(code).unwrap().wkt;
    let given = |code, wkt| {
        let crs = Crs::given(Some(code), Some(wkt)).unwrap().unwrap().crs;
        let (srs, warnings) = of(&crs);
        assert_eq!(warnings, 0);
        srs.unwrap()
    };
    let nad83 = |zone| format!("PROJCS[&quot;NAD83 / UTM zone {zone}");
    assert!(given(26918, text(26917)).starts_with(&nad83("18N")));
    assert!(given(26917, text(26917)).starts_with(&nad83("17N")));
    assert_eq!(given(9473, text(26917)), "EPSG:9473");
    // No key can hold it: the files have the WKT as well.
    assert!(given(99_999, text(26917)).starts_with(&nad83("17N")));
    assert_eq!(of(&Crs::from_wkt(" ")), (None, 0));
}

#[test]
fn files_that_make_no_raster_are_refused() {
    let location = Location::Local("a.vrt".into());
    let new = |grids: &[Grid], bands: &[&str]| {
        VrtPlan::new(&location, grids, bands.iter().copied(), None).map_err(|e| e.to_string())
    };
    let one = grid(0.0, 0.0, 2, 2, 1.0);
    assert!(new(&[], &["a"]).unwrap_err().contains("no raster"));
    assert!(new(&[one], &[]).unwrap_err().contains("no raster"));
    let error = new(&[one, grid(0.0, 0.0, 2, 2, 2.0)], &["a"]).unwrap_err();
    assert!(error.contains("do not lie on one grid"), "{error}");
    // Where an f64 cannot tell two cells.
    let small = |x| grid(x, 0.0, 2, 2, 1e-4);
    let error = new(&[small(1e15), small(1e15 + 3.0)], &["a"]).unwrap_err();
    assert!(error.contains("do not lie on one grid"), "{error}");
    let far = grid(3e9, 0.0, 2, 2, 1.0);
    let error = new(&[one, far], &["a"]).unwrap_err();
    assert!(error.contains("3000000002 cells"), "{error}");
    let plan = new(&[one, one], &["a"]).unwrap();
    assert_eq!(plan.size(), [2, 2]);
    let error = plan.write(&["b.tif"], Vec::new()).unwrap_err();
    assert!(error.to_string().contains("planned for 2"), "{error}");
    let error = plan.write(&["b.tif", "a<VRTDataset.tif"], Vec::new());
    let error = error.unwrap_err().to_string();
    assert!(error.contains("for the text of a VRT"), "{error}");
}
