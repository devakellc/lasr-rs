//! The CRS of a raster (IO-56): the keys of the source, the codes, the WKT in
//! a file beside it, or nothing.

use std::fs;
use std::path::Path;

use lasr_core::crs::{
    CrsKind, GEO_ASCII_PARAMS, GEO_DOUBLE_PARAMS, GEOKEY_DIRECTORY, LASF_PROJECTION, epsg,
};
use lasr_core::record::{Payload, Record};
use lasr_io::geotiff::{aux_xml_path, remove_aux_xml};

use super::reader::Tag;
use super::*;

fn small() -> Raster {
    let mut raster = Raster::new(grid(0.0, 0.0, 2, 2, 1.0), ["a"]).unwrap();
    raster.bands_mut()[0].cells_mut()[0] = 1.0;
    raster
}

/// The tags 34735 to 34737, the text of the other file and the warning.
type Written = (Vec<Option<Tag>>, Option<String>, Option<String>);

fn written(crs: &Crs) -> Written {
    let raster = small();
    let plan = plan(&raster, Some(crs));
    let bytes = write(&raster, Some(crs));
    let tags = read(&bytes, |tiff| {
        (34735..=34737)
            .map(|tag| tiff.tags.get(&tag).cloned())
            .collect()
    });
    assert!(plan.warnings().len() <= 1);
    let warning = plan.warnings().first().map(ToString::to_string);
    (tags, plan.aux_xml().map(Into::into), warning)
}

fn directory(minor: u64, keys: &[[u64; 4]]) -> Option<Tag> {
    let mut words = vec![1, 1, minor, keys.len() as u64];
    words.extend(keys.as_flattened());
    Some(Tag::Integers(words))
}

/// The WKT of a file of `tests/data/wkt`.
fn wkt(name: &str) -> Crs {
    let path = golden::path(&format!("tests/data/wkt/{name}.wkt"));
    Crs::from_wkt(fs::read(path).unwrap())
}

#[test]
fn codes_become_keys() {
    let projected = |code| directory(0, &[[1024, 0, 1, 1], [1025, 0, 1, 1], [3072, 0, 1, code]]);
    let compound = |h, v| {
        directory(
            1,
            &[
                [1024, 0, 1, 1],
                [1025, 0, 1, 1],
                [3072, 0, 1, h],
                [4096, 0, 1, v],
            ],
        )
    };
    let geographic = directory(0, &[[1024, 0, 1, 2], [1025, 0, 1, 1], [2048, 0, 1, 4326]]);
    for (crs, expected) in [
        (Crs::from_codes(Some(26917), None), projected(26917)),
        (Crs::from_codes(Some(4326), None), geographic.clone()),
        // A compound code of the table has two parts, and so have two codes.
        (Crs::from_codes(Some(7415), None), compound(28992, 5709)),
        (
            Crs::from_codes(Some(26917), Some(5703)),
            compound(26917, 5703),
        ),
        (wkt("gdal_26917_wkt1"), projected(26917)),
        (wkt("gdal_4326_wkt2_2019"), geographic),
        (wkt("gdal_26917+5703_wkt1"), compound(26917, 5703)),
        // D29, D31: a code on the root alone.
        (wkt("gdal_7415_wkt2_2019"), compound(28992, 5709)),
    ] {
        let (tags, aux, warning) = written(&crs);
        assert_eq!(tags, [expected, None, None], "{crs:?}");
        assert_eq!((aux, warning), (None, None));
    }
    // DM-37: the code given with a WKT is the one written.
    let text = epsg::lookup(26917).unwrap().wkt;
    let given = Crs::given(Some(26918), Some(text)).unwrap().unwrap().crs;
    assert_eq!(written(&given).0[0], projected(26918));
}

#[test]
fn a_vertical_part_without_a_code_is_missed() {
    let compound = String::from(
        r#"COMPD_CS["a",PROJCS["b",GEOGCS["c",DATUM["d",SPHEROID["e",6378137,298.257]],PRIMEM["f",0],UNIT["degree",0.0174]],PROJECTION["Transverse_Mercator"],UNIT["metre",1],AUTHORITY["EPSG","26917"]],VERT_CS["g",VERT_DATUM["h",2005],UNIT["metre",1]]]"#,
    );
    let crs = Crs::from_wkt(compound);
    assert_eq!(crs.info().kind, Some(CrsKind::Compound));
    let (tags, aux, warning) = written(&crs);
    assert!(tags[0].is_some());
    assert_eq!(aux, None);
    let warning = warning.unwrap();
    assert!(warning.contains("the vertical part"), "{warning}");
    assert!(warning.contains("EPSG:26917"), "{warning}");
}

#[test]
fn a_wkt_without_a_code_lies_beside_the_raster() {
    let none = [None, None, None];
    for (crs, part) in [
        (
            wkt("gdal_esri102003_wkt1"),
            "PROJCS[&quot;USA_Contiguous_Albers",
        ),
        // Geocentric, for which there is no key: the WKT of the table.
        (Crs::from_codes(Some(4978), None), "GEOCCS[&quot;WGS 84"),
        (wkt("gdal_5703_wkt1"), "VERT_CS[&quot;NAVD88"),
        // That cannot be parsed, and in Latin-1.
        (
            Crs::from_wkt(&b" no <WKT> \xE9 \0 else"[..]),
            "no &lt;WKT&gt; é",
        ),
    ] {
        let (tags, aux, warning) = written(&crs);
        assert_eq!(tags, none, "{crs:?}");
        let aux = aux.unwrap();
        assert!(
            aux.starts_with(&format!("<PAMDataset>\n  <SRS>{part}")),
            "{aux}"
        );
        assert!(aux.ends_with("</SRS>\n</PAMDataset>\n"), "{aux}");
        let warning = warning.unwrap();
        assert!(warning.contains("a.tif.aux.xml beside it"), "{warning}");
    }
}

#[test]
fn what_no_file_can_hold_is_told_once() {
    let none = [None, None, None];
    for (crs, part) in [
        (Crs::from_codes(Some(9473), None), Some("EPSG:9473")),
        (Crs::from_codes(None, Some(5703)), Some("EPSG:5703")),
        (Crs::from_geokeys(Vec::new()), Some("GeoTIFF keys alone")),
        (
            Crs::from_wkt(format!("PROJCS[\"{}\"]", "a".repeat(100_000))),
            Some("WKT of 100010 bytes"),
        ),
        // They declare nothing.
        (Crs::from_wkt("  "), None),
        (Crs::from_wkt("\0PROJCS"), None),
        (Crs::from_codes(None, None), None),
    ] {
        let (tags, aux, warning) = written(&crs);
        assert_eq!((tags.as_slice(), aux), (&none[..], None), "{crs:?}");
        match part {
            Some(part) => assert!(warning.unwrap().contains(part), "{crs:?}"),
            None => assert_eq!(warning, None, "{crs:?}"),
        }
    }
    let raster = small();
    assert!(plan(&raster, None).warnings().is_empty());
}

fn record(id: u16, payload: Vec<u8>) -> Record {
    Record {
        user_id: {
            let mut user = [0; 16];
            user[..LASF_PROJECTION.len()].copy_from_slice(LASF_PROJECTION.as_bytes());
            user
        },
        record_id: id,
        description: [0; 32],
        reserved: 0,
        extended: false,
        payload: Payload::Bytes(payload),
    }
}

/// The records of keys, of 2 doubles and of the text `a|b`, without a NUL.
fn keys(words: &[u16]) -> Vec<Record> {
    let doubles = [1.5f64, -2.0].iter().flat_map(|v| v.to_le_bytes());
    vec![
        record(GEO_ASCII_PARAMS, b"a|b".to_vec()),
        record(
            GEOKEY_DIRECTORY,
            words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        ),
        // And the start of a third.
        record(GEO_DOUBLE_PARAMS, doubles.chain([1, 2, 3]).collect()),
    ]
}

#[test]
fn the_keys_of_a_source_are_copied_but_for_the_place_of_a_cell() {
    // User-defined, with a value after the entries, and with the word that
    // the coordinates are those of the middle of a cell.
    let source = [
        1, 1, 0, 5, 1024, 0, 1, 1, 1025, 0, 1, 2, 1026, 34737, 2, 0, 3072, 0, 1, 32767, 3080,
        34736, 2, 0, 99,
    ];
    let mut expected = source;
    expected[11] = 1;
    let (tags, aux, warning) = written(&Crs::from_geokeys(keys(&source)));
    let expected = expected.iter().map(|&v| u64::from(v)).collect();
    assert_eq!(
        tags,
        [
            Some(Tag::Integers(expected)),
            Some(Tag::Doubles(vec![1.5, -2.0])),
            Some(Tag::Text(b"a|b".to_vec()))
        ]
    );
    assert_eq!((aux, warning), (None, None));
}

#[test]
fn damaged_keys_give_way_to_their_code() {
    let whole = [1, 1, 0, 2, 1024, 0, 1, 1, 3072, 0, 1, 26917];
    assert_eq!(
        written(&Crs::from_geokeys(keys(&whole))).0[0],
        directory(0, &[[1024, 0, 1, 1], [3072, 0, 1, 26917]])
    );
    let by_code = directory(0, &[[1024, 0, 1, 1], [1025, 0, 1, 1], [3072, 0, 1, 26917]]);
    let entries = &whole[4..];
    for damaged in [
        // It declares more keys than it holds, or is of another version.
        [&[1, 1, 0, 3], entries].concat(),
        [&[2, 1, 0, 2], entries].concat(),
        // Values beyond their record, or in one that no file has.
        [&[1, 1, 0, 3], entries, &[1026, 34737, 4, 0]].concat(),
        [&[1, 1, 0, 3], entries, &[3080, 34736, 1, 2]].concat(),
        [&[1, 1, 0, 3], entries, &[1026, 34735, 9, 8]].concat(),
        [&[1, 1, 0, 3], entries, &[1026, 5, 1, 0]].concat(),
    ] {
        let (tags, aux, warning) = written(&Crs::from_geokeys(keys(&damaged)));
        assert_eq!(tags, [by_code.clone(), None, None], "{damaged:?}");
        assert_eq!((aux, warning), (None, None));
    }
    // A text that was left in the source, for keys that need it or not.
    let mut records = keys(&whole);
    records[0].payload = Payload::Unread {
        offset: 0,
        length: 3,
    };
    assert_eq!(written(&Crs::from_geokeys(records)).0[0], by_code);
}

#[test]
fn a_file_that_an_old_raster_left_is_removed() {
    let dir = scratch::fresh_dir(env!("CARGO_TARGET_TMPDIR"), "aux");
    let raster = dir.join("a.b.tif");
    assert_eq!(
        aux_xml_path(&raster).strip_prefix(&dir).unwrap(),
        Path::new("a.b.tif.aux.xml")
    );
    assert!(!remove_aux_xml(&raster).unwrap());
    fs::write(dir.join("a.b.tif.aux.xml"), "old").unwrap();
    fs::write(dir.join("a.b.aux.xml"), "not GDAL's").unwrap();
    assert!(remove_aux_xml(&raster).unwrap());
    assert!(!aux_xml_path(&raster).exists());
    assert!(dir.join("a.b.aux.xml").exists());
    fs::create_dir(aux_xml_path(&raster)).unwrap();
    assert!(remove_aux_xml(&raster).is_err());
    fs::remove_dir_all(dir).unwrap();
}
