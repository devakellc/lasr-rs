//! The CRS of a raster (IO-56): the keys of the source, the codes, the WKT in
//! a file beside it, or nothing.

use std::fs;
use std::path::{Path, PathBuf};

use lasrust_core::crs::{
    CrsKind, GEO_ASCII_PARAMS, GEO_DOUBLE_PARAMS, GEOKEY_DIRECTORY, LASF_PROJECTION, epsg,
};
use lasrust_core::record::{Payload, Record};
use lasrust_io::geotiff::{aux_xml_path, beside, remove_beside};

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

/// The WKT of a projected CRS that says it has this code of EPSG.
fn coded_wkt(code: &str) -> Crs {
    Crs::from_wkt(format!(
        "PROJCS[\"code {code}\",UNIT[\"metre\",1],AUTHORITY[\"EPSG\",\"{code}\"]]"
    ))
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
        (coded_wkt("1"), projected(1)),
        (coded_wkt("32766"), projected(32766)),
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
        // In Latin-1, with ends of lines, and with codes that no key can hold.
        (
            Crs::from_wkt(&b" PROJCS[\"<\xE9>\",\r\n\tUNIT[\"metre\",1]] \0 else"[..]),
            "PROJCS[&quot;&lt;é&gt;&quot;,&#13;\n\tUNIT[",
        ),
        (coded_wkt("0"), "PROJCS[&quot;code 0&quot;"),
        (coded_wkt("32767"), "PROJCS[&quot;code 32767&quot;"),
        (coded_wkt("102100"), "PROJCS[&quot;code 102100&quot;"),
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
        // No WKT, which GDAL would refuse, or take for the name of a CRS.
        (
            Crs::from_wkt("PROJCS[\"cut short\",GEOGCS["),
            Some("its CRS is not written: "),
        ),
        (
            Crs::from_wkt("/etc/passwd"),
            Some("its CRS is not written: "),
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
        // One value in the directory, or none, is one value.
        [&[1, 1, 0, 3], entries, &[3076, 0, 0, 9001]].concat(),
        [&[1, 1, 0, 3], entries, &[3076, 0, 2, 9001]].concat(),
    ] {
        let (tags, aux, warning) = written(&Crs::from_geokeys(keys(&damaged)));
        assert_eq!(tags, [by_code.clone(), None, None], "{damaged:?}");
        assert_eq!((aux, warning), (None, None));
    }
    // Keys that GDAL reads otherwise than DM-36.
    for (keys_of, copied) in [
        // The model of the CRS: projected, or none that says so.
        (vec![[1024, 0, 1, 1], [3072, 0, 1, 26917]], true),
        (vec![[1024, 0, 1, 32767], [3072, 0, 1, 26917]], true),
        (vec![[3072, 0, 1, 26917]], true),
        (vec![[1024, 0, 1, 2], [3072, 0, 1, 26917]], false),
        (vec![[1024, 0, 1, 0], [3072, 0, 1, 26917]], false),
        (vec![[1024, 0, 1, 3], [3072, 0, 1, 26917]], false),
        (vec![[1024, 0, 1, 2], [2048, 0, 1, 4326]], true),
        (vec![[2048, 0, 1, 4326]], false),
        (vec![[1024, 0, 1, 32767], [2048, 0, 1, 4326]], false),
        // Without a code there is nothing to write in their place.
        (vec![[1024, 0, 1, 7], [3072, 0, 1, 32767]], true),
        // The same key twice.
        (vec![[3072, 0, 1, 26917], [3072, 0, 1, 26917]], true),
        (vec![[3072, 0, 1, 26917], [3072, 0, 1, 26918]], false),
    ] {
        let words = [&[1, 1, 0, keys_of.len() as u16], keys_of.as_flattened()].concat();
        let (tags, aux, warning) = written(&Crs::from_geokeys(keys(&words)));
        assert_eq!(tags[1].is_some(), copied, "{keys_of:?}");
        assert!(tags[0].is_some() && aux.is_none() && warning.is_none());
    }
    // A compound CRS in the place of a vertical one, and a projected one whose
    // code lies between those of GeoTIFF 1.0.
    for code in [7415, 5107] {
        let other = [&[1, 1, 0, 3], entries, &[4096, 0, 1, code]].concat();
        for crs in [
            Crs::from_geokeys(keys(&other)),
            Crs::from_codes(Some(26917), Some(code.into())),
        ] {
            let (tags, _, warning) = written(&crs);
            assert_eq!(tags, [by_code.clone(), None, None]);
            let warning = warning.unwrap();
            assert!(warning.contains(&format!("EPSG:{code} is no vertical CRS")));
        }
    }
    // A text ends at its first NUL for GDAL, which reads no key beyond.
    for (text, start, count, copied) in [
        (&b"a\0b|"[..], 0, 1, true),
        (b"a\0b|", 0, 4, true),
        (b"a\0b|", 1, 0, true),
        (b"a\0b|", 1, 1, true),
        (b"a\0b|", 1, 2, false),
        (b"a\0b|", 2, 0, false),
        (b"a\0b|", 2, 2, false),
        (b"\0\0\0", 0, 1, true),
        (b"\0\0\0", 0, 3, false),
        (b"ab|", 2, 1, true),
    ] {
        let mut records = keys(&[&[1, 1, 0, 3], entries, &[1026, 34737, count, start]].concat());
        records[0].payload = Payload::Bytes(text.to_vec());
        let (tags, ..) = written(&Crs::from_geokeys(records));
        assert_eq!(tags[0] != by_code, copied, "{text:?} {start} {count}");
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
fn the_revision_of_copied_keys_says_that_they_have_a_vertical_code() {
    let with = |revision: [u16; 2], vertical: &[[u16; 4]]| {
        let count = 2 + vertical.len() as u16;
        let mut words = vec![1, revision[0], revision[1], count];
        words.extend([1024, 0, 1, 1, 3072, 0, 1, 26917]);
        words.extend(vertical.as_flattened());
        words
    };
    let code = |code| [4096, 0, 1, code];
    for (revision, vertical, expected) in [
        ([1, 0], vec![code(5703)], [1, 1]),
        ([1, 0], vec![code(5703), [4099, 0, 1, 9001]], [1, 1]),
        ([0, 9], vec![code(5703)], [1, 1]),
        ([1, 0], vec![code(1)], [1, 1]),
        ([1, 0], vec![code(11000)], [1, 1]),
        ([1, 0], vec![code(5100)], [1, 1]),
        // As late or later.
        ([1, 1], vec![code(5703)], [1, 1]),
        ([1, 2], vec![code(5703)], [1, 2]),
        ([2, 0], vec![code(5703)], [2, 0]),
        // No code, a user-defined CRS, a code of a user, and values elsewhere.
        ([1, 0], vec![], [1, 0]),
        ([1, 0], vec![[4099, 0, 1, 9001]], [1, 0]),
        ([1, 0], vec![code(0)], [1, 0]),
        ([1, 0], vec![code(32767)], [1, 0]),
        ([1, 0], vec![code(40000)], [1, 0]),
        ([1, 0], vec![[4096, 34737, 2, 1]], [1, 0]),
        // The codes of GeoTIFF 1.0, which GDAL reads with revision 1.0 alone.
        ([1, 0], vec![code(5101)], [1, 0]),
        ([1, 0], vec![code(5103)], [1, 0]),
        // EPSG has projected CRS of these.
        ([1, 0], vec![code(5105)], [1, 0]),
        ([1, 0], vec![code(5106)], [1, 0]),
        ([1, 0], vec![code(5109)], [1, 0]),
        ([1, 0], vec![code(5112)], [1, 0]),
        ([1, 0], vec![code(5171)], [1, 0]),
    ] {
        let (tags, ..) = written(&Crs::from_geokeys(keys(&with(revision, &vertical))));
        let words = with(expected, &vertical);
        let expected = words.into_iter().map(u64::from).collect();
        assert_eq!(
            tags[0],
            Some(Tag::Integers(expected)),
            "{revision:?} {vertical:?}"
        );
    }
    // Damaged keys with such a code, which are written anew by it.
    let mut damaged = with([1, 0], &[code(5103)]);
    damaged[3] = 4;
    let (tags, ..) = written(&Crs::from_geokeys(keys(&damaged)));
    let anew = [
        [1024, 0, 1, 1],
        [1025, 0, 1, 1],
        [3072, 0, 1, 26917],
        [4096, 0, 1, 5103],
    ];
    assert_eq!(tags[0], directory(0, &anew));
}

/// A directory with a raster and what lies beside it and beside others.
fn beside_a_raster(name: &str) -> (PathBuf, PathBuf) {
    let dir = scratch::fresh_dir(env!("CARGO_TARGET_TMPDIR"), name);
    for file in [
        "a.b.tif",
        "a.b.tif.aux.xml",
        "a.b.tif.ovr",
        "a.b.tif.msk",
        // Of no raster, or of another.
        "a.b.aux.xml",
        "a.b.ovr",
        "a.b.msk",
        "a.b.tif.tfw",
        "b.tif.ovr",
    ] {
        fs::write(dir.join(file), "old").unwrap();
    }
    let raster = dir.join("a.b.tif");
    (dir, raster)
}

fn listed(dir: &Path) -> Vec<String> {
    let names = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name());
    let mut names: Vec<String> = names.map(|n| n.into_string().unwrap()).collect();
    names.sort();
    names
}

const OTHERS: [&str; 6] = [
    "a.b.aux.xml",
    "a.b.msk",
    "a.b.ovr",
    "a.b.tif",
    "a.b.tif.tfw",
    "b.tif.ovr",
];

#[test]
fn what_an_old_raster_left_is_removed() {
    let (dir, raster) = beside_a_raster("beside");
    assert_eq!(aux_xml_path(&raster), dir.join("a.b.tif.aux.xml"));
    let all = beside(&raster);
    assert_eq!(remove_beside(&raster, false, |_| false).unwrap(), all);
    assert_eq!(listed(&dir), OTHERS);
    assert!(
        remove_beside(&raster, false, |_| panic!("nothing is there"))
            .unwrap()
            .is_empty()
    );
    // One that cannot be removed keeps no other.
    fs::create_dir(&all[1]).unwrap();
    fs::write(&all[2], "old").unwrap();
    let error = remove_beside(&raster, false, |_| false).unwrap_err();
    assert!(error.to_string().contains("a.b.tif.ovr"), "{error}");
    assert!(all[1].exists() && !all[2].exists());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_file_of_the_new_raster_or_of_the_input_is_not_removed() {
    let (dir, raster) = beside_a_raster("beside_kept");
    let [aux, ovr, msk] = beside(&raster);
    let removed = remove_beside(&raster, true, |path| path == ovr).unwrap();
    assert_eq!(removed, std::slice::from_ref(&msk));
    assert!(aux.exists() && ovr.exists() && !msk.exists());
    let removed = remove_beside(&raster, false, |path| path == aux).unwrap();
    assert_eq!(removed, [ovr]);
    assert!(aux.exists());
    fs::remove_dir_all(dir).unwrap();
}
