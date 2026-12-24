//! The CRS in the file `.aux.xml` beside a raster (IO-59, D316).

use std::fs;
use std::path::{Path, PathBuf};

use lasr_io::geotiff::{GeoTiff, aux_xml_crs, aux_xml_path};
use lasr_io::{ByteSources, Environment, HttpSettings};

use super::*;

fn sources() -> ByteSources {
    ByteSources::new(HttpSettings::default(), Environment::default())
}

/// The CRS of a raster, and the warning when there is none.
fn crs_of(path: &Path) -> (Option<Crs>, Option<String>) {
    let tiff = GeoTiff::open_at(&sources(), &Location::Local(path.into())).unwrap();
    let mut cells = [0.0; 4];
    tiff.read(1, 0..2, 0..2, &mut cells).unwrap();
    assert_eq!(cells, [1.0, NODATA, NODATA, NODATA]);
    assert!(tiff.warnings().len() <= 1);
    let warning = tiff.warnings().first().map(ToString::to_string);
    (tiff.crs().cloned(), warning)
}

/// A raster with this CRS in its keys or beside it, as a run leaves it.
fn written(name: &str, crs: Option<&Crs>) -> PathBuf {
    let dir = scratch::fresh_dir(env!("CARGO_TARGET_TMPDIR"), name);
    let path = dir.join("a b.tif");
    let mut raster = Raster::new(grid(0.0, 0.0, 2, 2, 1.0), ["a"]).unwrap();
    raster.bands_mut()[0].cells_mut()[0] = 1.0;
    fs::write(&path, write(&raster, crs)).unwrap();
    if let Some(text) = plan(&raster, crs).aux_xml() {
        fs::write(aux_xml_path(&path), text).unwrap();
    }
    path
}

fn done(path: &Path) {
    fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

fn esri() -> Vec<u8> {
    fs::read(golden::path("tests/data/wkt/gdal_esri102003_wkt1.wkt")).unwrap()
}

#[test]
fn our_own_rasters_are_read_whole() {
    let local = &b"LOCAL_CS[\"<\xE9> & 'b'\",\r\n\tUNIT[\"metre\",1]]"[..];
    for (i, wkt) in [esri(), local.to_vec()].into_iter().enumerate() {
        let path = written(
            &format!("beside_ours_{i}"),
            Some(&Crs::from_wkt(wkt.clone())),
        );
        let (crs, warning) = crs_of(&path);
        // One in Latin-1 is written in UTF-8.
        let expected = match String::from_utf8(wkt) {
            Ok(text) => text,
            Err(e) => e.into_bytes().iter().map(|&b| char::from(b)).collect(),
        };
        let crs = crs.unwrap();
        assert_eq!(String::from_utf8_lossy(crs.wkt().unwrap()), expected.trim(),);
        assert_eq!(warning, None);
        done(&path);
    }
}

#[test]
fn a_file_beside_a_raster_with_keys_is_not_looked_at() {
    let path = written("beside_keys", Some(&Crs::from_codes(Some(26917), None)));
    let aux = aux_xml_path(&path);
    fs::write(&aux, "<PAMDataset><SRS>PROJCS[&quot;other&quot;]</SRS>").unwrap();
    let (crs, warning) = crs_of(&path);
    assert_eq!(crs.unwrap().info().horizontal, Some(26917));
    assert_eq!(warning, None);
    done(&path);
}

#[test]
fn a_file_that_cannot_be_used_stops_nothing() {
    let path = written("beside_damaged", None);
    let aux = aux_xml_path(&path);
    assert_eq!(crs_of(&path), (None, None));
    let refused = |what: &str| {
        let (crs, warning) = crs_of(&path);
        assert_eq!(crs, None);
        let warning = warning.unwrap();
        assert!(
            warning.contains("a b.tif.aux.xml beside it") && warning.contains(what),
            "{warning}"
        );
    };
    fs::write(&aux, "<PAMDataset><SRS>PROJCS[&quot;a").unwrap();
    refused("it ends within an element");
    // Longer than what is read, with the CRS at its end, then at its start.
    let long = format!("<Metadata>{}</Metadata>", " ".repeat(2 << 20));
    let srs = "<SRS>LOCAL_CS[&quot;a&quot;]</SRS>";
    fs::write(&aux, format!("<PAMDataset>{long}{srs}</PAMDataset>")).unwrap();
    refused("no CRS is in its first 1048576 bytes");
    fs::write(&aux, format!("<PAMDataset>{srs}{long}</PAMDataset>")).unwrap();
    let (crs, warning) = crs_of(&path);
    assert_eq!(
        (crs.unwrap().wkt(), warning),
        (Some(&b"LOCAL_CS[\"a\"]"[..]), None)
    );
    fs::remove_file(&aux).unwrap();
    fs::create_dir(&aux).unwrap();
    refused("a directory");
    done(&path);
}

#[test]
fn what_a_file_beside_a_raster_says() {
    let wkt = |text: &str| {
        aux_xml_crs(text.as_bytes(), true)
            .map(|crs| crs.map(|crs| String::from_utf8(crs.wkt().unwrap().to_vec()).unwrap()))
    };
    let srs = "<SRS>LOCAL_CS[&quot;a&quot;]</SRS>";
    let found = Ok(Some("LOCAL_CS[\"a\"]".to_string()));
    for text in [
        format!("<PAMDataset>{srs}</PAMDataset>"),
        // As GDAL writes it when it adds its statistics.
        format!(
            "<PAMDataset>\n  {}\n  <PAMRasterBand band=\"1\">\n    <Metadata>\n      \
             <MDI key=\"STATISTICS_MAXIMUM\">1</MDI>\n",
            srs.replace("<SRS>", "<SRS dataAxisToSRSAxisMapping=\"1,2\">")
        ),
        // Behind others, with what looks like a tag and is none.
        format!(
            "<?xml version=\"1.0\"?><!-- <SRS> --><PAMDataset a='>' b=\"'>\"><Metadata><SRS>x</SRS>\
             <![CDATA[</Metadata><SRS>y</SRS>]]></Metadata><SRS/>{srs}"
        ),
        // A quote in the other kind of quotes, and what ends no comment or CDATA.
        format!("<PAMDataset a=\"'\" b='\"><SRS>x</SRS>'>{srs}"),
        format!("<PAMDataset><!-- > <SRS>x</SRS> -->{srs}"),
        format!("<PAMDataset><![CDATA[ > <SRS>x</SRS> ]]>{srs}"),
    ] {
        assert_eq!(wkt(&text), found, "{text}");
    }
    assert_eq!(
        wkt("<PAMDataset><SRS> LOCAL_CS[&#34;&#x3c;&lt;&gt;&amp;&apos;&#xE9;&#233;&quot;] </SRS>"),
        Ok(Some("LOCAL_CS[\"<<>&'éé\"]".into()))
    );
    for none in [
        "",
        "no XML",
        "<VRTDataset><SRS>LOCAL_CS[]</SRS></VRTDataset>",
        "<PAMDataset/>",
        "<PAMDataset></PAMDataset><PAMDataset><SRS>x</SRS></PAMDataset>",
        "<PAMDataset><SRS> </SRS></PAMDataset>",
        "<PAMDataset><GCPList><SRS>x</SRS></GCPList></PAMDataset>",
        "<PAMDataset><srs>x</srs></PAMDataset>",
    ] {
        assert_eq!(wkt(none), Ok(None), "{none}");
    }
    for (damaged, what) in [
        ("<PAMDataset", "it ends within"),
        ("<PAMDataset><!-- ", "it ends within"),
        ("<PAMDataset><SRS a=\">", "it ends within"),
        ("<PAMDataset><SRS>a<b/></SRS>", "is no text"),
        ("<PAMDataset><SRS>&nbsp;</SRS>", "a '&' that stands"),
        ("<PAMDataset><SRS>&#xD800;</SRS>", "a '&' that stands"),
        ("<PAMDataset><SRS>a & b</SRS>", "a '&' that stands"),
        ("<PAMDataset><SRS>LOCAL_CS[</SRS>", ""),
        ("<PAMDataset><SRS>/etc/passwd</SRS>", ""),
    ] {
        let error = wkt(damaged).unwrap_err();
        assert!(error.contains(what), "{damaged}: {error}");
    }
}

/// Nothing is asked of a server for the CRS of a raster: a warning says so.
#[test]
#[cfg(feature = "remote")]
fn a_remote_raster_without_keys() {
    let server = super::test_server::TestServer::start();
    let mut raster = Raster::new(grid(0.0, 0.0, 2, 2, 1.0), ["a"]).unwrap();
    raster.bands_mut()[0].cells_mut()[0] = 1.0;
    let keys = Crs::from_codes(Some(26917), None);
    server.put("/none.tif", write(&raster, None));
    server.put("/keys.tif", write(&raster, Some(&keys)));
    let sources = sources();
    for (path, warns) in [("/none.tif", true), ("/keys.tif", false)] {
        let location = Location::parse(&server.url(path)).unwrap();
        let tiff = GeoTiff::open_at(&sources, &location).unwrap();
        assert_eq!(tiff.crs().is_none(), warns);
        let warnings: Vec<String> = tiff.warnings().iter().map(ToString::to_string).collect();
        assert_eq!(warnings.len(), usize::from(warns));
        assert!(
            warnings
                .iter()
                .all(|w| w.contains("is not asked of a server"))
        );
    }
    assert!(
        server
            .seen()
            .iter()
            .all(|seen| !seen.path().contains("xml"))
    );
    // Before the server stops (Windows).
    sources.cancel();
}
