//! What a `.vpc` file supplies (IO-46), which form of its CRS counts, and
//! what is filled from the files it lists (IO-47). What lasR does with the
//! same files was run in the reference image and is given where it differs.

use std::path::PathBuf;

use lasrust_core::crs::{Crs, CrsKind, CrsSource, MAX_PARSED_WKT, epsg};
use lasrust_io::catalog::vpc::MAX_HREF;
use lasrust_io::las::LasFile;
use lasrust_io::{Catalog, Location, MAX_WARNINGS_PER_KIND, SourceKind, SpatialIndex, WarningKind};
use serde_json::{Value, json};

use super::golden::{self, Manifest};
use super::{Scratch, build, fixture, kinds, names, refused, sources, told};

/// A feature of a file, complete, with these properties changed or, with
/// `null`, removed.
fn feature(href: &str, changes: Value) -> Value {
    let mut feature = json!({
        "type": "Feature",
        "stac_version": "1.0.0",
        "assets": {"data": {"href": href, "roles": ["data"]}},
        "properties": {
            "datetime": "2026-12-22T00:00:00Z",
            "pc:count": 10,
            "proj:bbox": [0.0, 0.0, 100.0, 100.0],
        }
    });
    let properties = feature["properties"].as_object_mut().unwrap();
    for (key, value) in changes.as_object().unwrap() {
        if value.is_null() {
            properties.remove(key);
        } else {
            properties.insert(key.clone(), value.clone());
        }
    }
    feature
}

fn collection(features: &[Value]) -> Value {
    json!({"type": "FeatureCollection", "features": features})
}

/// Writes a VPC of these features, and an empty file, which no LAS reader
/// opens, for each file they name in its directory that is not there.
fn write(dir: &Scratch, features: &[Value]) -> PathBuf {
    for feature in features {
        for (_, asset) in feature["assets"].as_object().unwrap() {
            let href = asset["href"].as_str().unwrap();
            if !href.contains("://") && !dir.0.join(href).exists() {
                dir.write(href, "");
            }
        }
    }
    dir.write("a.vpc", collection(features).to_string())
}

/// The catalog of a VPC of these features, in a directory of its own.
fn catalog(features: &[Value]) -> Catalog {
    build(&[write(&Scratch::new(), features)]).unwrap()
}

/// The message with which a VPC is refused.
fn malformed(text: impl AsRef<[u8]>) -> String {
    let dir = Scratch::new();
    let message = refused(&[dir.write("a.vpc", text)]);
    assert!(message.contains("a.vpc"), "{message}");
    message
}

/// One of the WKT strings of the fixtures.
fn wkt_of(code: u32) -> String {
    epsg::lookup(code).unwrap().wkt.to_owned()
}

#[test]
fn the_edge_tiles_as_a_vpc_and_as_files() {
    let vpc = build(&[fixture("synthetic/edges/tiles.vpc")]).unwrap();
    // The order of the features, not of the names.
    assert_eq!(names(&vpc), ["west.las", "east.las"]);
    assert_eq!(vpc.point_count(), Some(225));
    // lasR's area is that of the declared boxes.
    let golden = Manifest::load().case("summarise_edges_vpc").result();
    let b = vpc.bounds();
    assert_eq!(
        (b.xmin(), b.ymin(), b.xmax(), b.ymax()),
        (1e3, 2e3, 1.2e3, 2.1e3)
    );
    assert_eq!(golden[0]["summary"]["area"], 2e4);
    assert!(!vpc.sources()[0].is_crs_known());
    assert_eq!(vpc.sources()[0].is_indexed(), None);
    // Filled, the VPC's bounds stand: the files declare others.
    vpc.fill_all(&sources()).unwrap();
    let files = build(&[
        fixture("synthetic/edges/tiles/west.las"),
        fixture("synthetic/edges/tiles/east.las"),
    ])
    .unwrap();
    for (a, b) in vpc.sources().iter().zip(files.sources()) {
        assert_ne!(a.bounds(), b.bounds());
        assert_eq!(a.location(), b.location());
        assert_eq!(a.kind(), Some(SourceKind::Las));
        assert_eq!(a.schema(), b.schema());
        assert_eq!(a.scaling(), b.scaling());
        assert_eq!(a.point_count(), b.point_count());
        assert_eq!(a.is_indexed(), Some(false));
        assert!(a.is_crs_known());
    }
    assert_eq!(told(&vpc), []);
}

#[test]
fn versions_of_stac_and_of_its_extensions() {
    let with = |version: Value| {
        let mut f = feature("a.laz", json!({}));
        f["stac_version"] = version;
        collection(&[f]).to_string()
    };
    let dir = Scratch::new();
    dir.write("a.laz", "");
    // lasR reads 1.0.0 alone.
    for version in ["1.0.0", "1.1.0", "1.12.3", "1.0.0-rc.1", "1.0"] {
        let path = dir.write("v.vpc", with(version.into()));
        assert!(build(&[path]).is_ok(), "{version}");
    }
    for version in ["2.0.0", "0.9.0", "1", "10.0.0", "1.", "1.x", "", "v1.0.0"] {
        let message = malformed(with(version.into()));
        assert!(
            message.contains("feature 1: its 'stac_version'"),
            "{message}"
        );
    }
    for version in [json!(1.0), Value::Null] {
        assert!(malformed(with(version)).contains("no 'stac_version'"));
    }
    // The pointcloud extension: both versions, and whatever else is there.
    for extensions in [
        json!(["https://stac-extensions.github.io/pointcloud/v1.0.0/schema.json"]),
        json!(["https://stac-extensions.github.io/pointcloud/v2.0.0/schema.json"]),
        json!([]),
        json!(7),
    ] {
        let mut f = feature("a.laz", json!({}));
        f["stac_extensions"] = extensions;
        assert_eq!(catalog(&[f]).point_count(), Some(10));
    }
}

#[test]
fn a_malformed_datetime_is_ignored() {
    for datetime in [
        json!("0-01-01T00:00:00Z"),
        json!("yesterday"),
        json!(7),
        json!({"a": []}),
        Value::Null,
    ] {
        let f = feature("a.laz", json!({"datetime": datetime}));
        assert_eq!(catalog(&[f]).point_count(), Some(10));
    }
}

#[test]
fn counts_are_64_bit_numbers() {
    let max = u64::MAX;
    for (count, expected) in [
        (json!(4_294_967_296u64), 4_294_967_296),
        (json!(max), max),
        // As a writer that knows only floating-point numbers has it.
        (json!(531_662.0), 531_662),
    ] {
        let c = catalog(&[feature("a.laz", json!({"pc:count": count}))]);
        assert_eq!(c.sources()[0].point_count(), Some(expected));
    }
    // lasR reads -1 as 2^64 - 1.
    let beyond: Value = serde_json::from_str("18446744073709551616").unwrap();
    for count in [
        json!(-1),
        json!(1.5),
        json!("10"),
        json!([10]),
        json!(true),
        beyond,
    ] {
        let f = feature("a.laz", json!({"pc:count": count}));
        let message = malformed(collection(&[f]).to_string());
        assert!(
            message.contains("'pc:count' is not a whole number from 0 to 2^64 - 1"),
            "{message}"
        );
    }
    let f = feature("a.laz", json!({"pc:count": max}));
    let g = feature("b.laz", json!({"pc:count": 1}));
    let message = refused(&[write(&Scratch::new(), &[f, g])]);
    assert!(message.contains("2^64"), "{message}");
}

#[test]
fn boxes_of_two_and_three_dimensions() {
    let f = feature("a.laz", json!({"proj:bbox": [1, 2.5, 3, 4]}));
    let g = feature("b.laz", json!({"proj:bbox": [-1, 2, 7, 4, 5, 6]}));
    let c = catalog(&[f, g]);
    let edges: Vec<_> = c
        .sources()
        .iter()
        .map(|s| {
            let b = s.bounds();
            ([b.xmin(), b.ymin(), b.xmax(), b.ymax()], s.z())
        })
        .collect();
    assert_eq!(edges[0], ([1.0, 2.5, 3.0, 4.0], None));
    assert_eq!(edges[1], ([-1.0, 2.0, 4.0, 5.0], Some([7.0, 6.0])));
    for (bbox, expected) in [
        (json!([1, 2, 3]), "4 or 6 numbers"),
        (json!([1, 2, 3, 4, 5]), "4 or 6 numbers"),
        (json!([1, 2, 3, 4, 5, 6, 7]), "4 or 6 numbers"),
        (json!([1, 2, 3, "4"]), "4 or 6 numbers"),
        (json!([1, 2, null, 4]), "4 or 6 numbers"),
        (json!({"a": 1}), "4 or 6 numbers"),
        (json!([3, 2, 1, 4]), "a minimum above its maximum"),
        (json!([1, 2, 0, 0, 3, 9]), "a minimum above its maximum"),
    ] {
        let f = feature("a.laz", json!({"proj:bbox": bbox}));
        let message = malformed(collection(&[f]).to_string());
        assert!(message.contains(expected), "{message}");
    }
    let huge = collection(&[feature("a.laz", json!({}))])
        .to_string()
        .replace("100.0]", "1e999]");
    assert!(huge.contains("1e999"));
    assert!(malformed(huge).contains("4 or 6 numbers"));
}

/// Which form of the CRS counts: `proj:wkt2`, as in lasR, whatever
/// `proj:epsg` says, and a warning when they say otherwise.
#[test]
fn the_wkt_of_a_vpc_comes_before_its_code() {
    let bcts = golden::json(&fixture("lasr/bcts/bcts.vpc"));
    let compound = bcts["features"][0]["properties"]["proj:wkt2"]
        .as_str()
        .unwrap();
    let projected = wkt_of(26917);
    let geographic = wkt_of(4326);
    let bare = "PROJCS[\"no code\",GEOGCS[\"g\"],UNIT[\"metre\",1]]";
    let rd = wkt_of(7415);
    // The WKT, the code, the horizontal code read, and whether they agree.
    for (wkt, code, horizontal, agree) in [
        (projected.as_str(), 26917, Some(26917), true),
        (&projected, 3005, Some(26917), false),
        // The code of the bounds in WGS 84, given for that of the data.
        (&projected, 4326, Some(26917), false),
        (&geographic, 4326, Some(4326), true),
        (&geographic, 26917, Some(4326), false),
        // A compound CRS and the code of its horizontal or vertical part.
        (compound, 3005, Some(3005), true),
        (compound, 5713, Some(3005), false),
        (compound, 4269, Some(3005), false),
        // A compound code and a horizontal one.
        (&rd, 7415, Some(28992), true),
        (&rd, 28992, Some(28992), true),
        (&wkt_of(28992), 7415, Some(28992), true),
        // A WKT without code agrees with a code of its kind.
        (bare, 3005, None, true),
        (bare, 4326, None, false),
        (bare, 999_999, None, true),
        // One whose only code is not that of a horizontal part.
        (
            "VERT_CS[\"v\",AUTHORITY[\"EPSG\",\"5713\"]]",
            3005,
            None,
            false,
        ),
    ] {
        let f = feature("a.laz", json!({"proj:wkt2": wkt, "proj:epsg": code}));
        let c = catalog(&[f]);
        let crs = c.crs().unwrap();
        assert_eq!(crs.source(), &CrsSource::Wkt(wkt.as_bytes().to_vec()));
        assert_eq!(crs.info().horizontal, horizontal, "{code} {wkt}");
        // The CRS of the VPC as it is, without the file.
        let expected = (!agree).then_some((
            "a.vpc".to_owned(),
            WarningKind::VpcCrsConflict {
                feature: 1,
                used: "proj:wkt2",
                other: "proj:epsg",
                code,
            },
        ));
        assert_eq!(kinds(&told(&c)), Vec::from_iter(expected), "{code} {wkt}");
    }
    let c = catalog(&[feature("a.laz", json!({"proj:wkt2": projected}))]);
    assert_eq!(c.crs().unwrap().info().kind, Some(CrsKind::Projected));
}

#[test]
fn the_code_of_a_vpc_is_read_when_it_has_no_wkt() {
    // `null` is absent, as STAC writes a CRS without code; lasR fails on it.
    // A WKT of whitespace gives way too, where lasR takes it for the CRS.
    for wkt in [
        Value::Null,
        json!(""),
        json!(" \n"),
        json!("\u{0}PROJCS[\"x\"]"),
    ] {
        for code in [json!(3005), json!(3005.0)] {
            let mut f = feature("a.laz", json!({}));
            f["properties"]["proj:wkt2"] = wkt.clone();
            f["properties"]["proj:epsg"] = code;
            let c = catalog(&[f]);
            let crs = c.crs().unwrap();
            assert_eq!(crs.info().code, Some(3005));
            assert_eq!(crs.info().kind, Some(CrsKind::Projected));
            assert_eq!(crs.wkt(), Some(wkt_of(3005).as_bytes()));
            assert_eq!(told(&c), []);
        }
    }
    // A geographic code stays geographic.
    let c = catalog(&[feature("a.laz", json!({"proj:epsg": 4326}))]);
    assert_eq!(c.crs().unwrap().info().kind, Some(CrsKind::Geographic));
    // No CRS: that of the file, not known yet.
    for epsg in [Value::Null, json!(0), json!(32767)] {
        let mut f = feature("a.laz", json!({}));
        f["properties"]["proj:epsg"] = epsg;
        let c = catalog(&[f]);
        assert!(c.crs().is_none() && !c.sources()[0].is_crs_known());
    }
    for (key, value) in [
        ("proj:epsg", json!("3005")),
        ("proj:epsg", json!(-1)),
        ("proj:epsg", json!(4_294_967_296u64)),
        ("proj:wkt2", json!(3005)),
        ("proj:wkt2", json!({"a": "b"})),
    ] {
        let f = feature("a.laz", json!({key: value}));
        let message = malformed(collection(&[f]).to_string());
        assert!(
            message.contains(&format!("its '{key}' is not")),
            "{message}"
        );
    }
}

/// `proj:code`, which version 2 of the projection extension has in the place
/// of `proj:epsg` (D70). lasR does not read it.
#[test]
fn an_epsg_code_in_proj_code_is_read_after_the_other_forms() {
    let projected = wkt_of(26917);
    let conflict = |used, other, code| WarningKind::VpcCrsConflict {
        feature: 1,
        used,
        other,
        code,
    };
    let (wkt2, epsg, code) = ("proj:wkt2", "proj:epsg", "proj:code");
    for (properties, horizontal, expected) in [
        (json!({code: "EPSG:3005"}), 3005, None),
        (json!({code: "epsg: 3005 "}), 3005, None),
        (json!({code: "EPSG:4326"}), 4326, None),
        (json!({code: "EPSG:3005", epsg: 0, wkt2: " "}), 3005, None),
        (json!({code: "EPSG:3005", epsg: 3005}), 3005, None),
        (
            json!({code: "EPSG:3005", epsg: 26917}),
            26917,
            Some(conflict(epsg, code, 3005)),
        ),
        (json!({code: "EPSG:26917", wkt2: projected}), 26917, None),
        (
            json!({code: "EPSG:4326", wkt2: projected}),
            26917,
            Some(conflict(wkt2, code, 4326)),
        ),
        (
            json!({code: "EPSG:4326", epsg: 26917, wkt2: projected}),
            26917,
            Some(conflict(wkt2, code, 4326)),
        ),
        // Another authority says nothing beside a form that is read.
        (json!({code: "ESRI:102001", epsg: 3005}), 3005, None),
    ] {
        let mut f = feature("a.laz", json!({}));
        for (key, value) in properties.as_object().unwrap() {
            f["properties"][key] = value.clone();
        }
        let c = catalog(&[f]);
        let info = c.crs().unwrap().info();
        assert_eq!(info.horizontal, Some(horizontal), "{properties}");
        let expected = expected.map(|kind| ("a.vpc".to_owned(), kind));
        assert_eq!(kinds(&told(&c)), Vec::from_iter(expected), "{properties}");
    }
    for none in ["EPSG:0", "EPSG:32767"] {
        assert!(
            catalog(&[feature("a.laz", json!({code: none}))])
                .crs()
                .is_none()
        );
    }
    // What is not one code of EPSG is not read, and refuses nothing: alone a
    // warning says so; beside a form that is read, nothing does.
    for other in [
        json!("EPSG:26917+5703"),
        json!("26917"),
        json!(26917),
        json!("EPSG:"),
        json!("EPSG:x"),
        json!("EPSG:-1"),
        json!(""),
        json!({"a": 1}),
    ] {
        let c = catalog(&[feature("a.laz", json!({ code: other }))]);
        assert!(!c.sources()[0].is_crs_known(), "{other}");
        let expected = WarningKind::VpcCrsNotRead {
            feature: 1,
            form: code,
        };
        assert_eq!(kinds(&told(&c)), [("a.vpc".into(), expected)], "{other}");
        for beside in [json!({ wkt2: projected }), json!({ epsg: 26917 })] {
            let mut f = feature("a.laz", beside);
            f["properties"][code] = other.clone();
            let c = catalog(&[f]);
            assert_eq!(c.crs().unwrap().info().horizontal, Some(26917), "{other}");
            assert_eq!(told(&c), [], "{other}");
        }
    }
}

#[test]
fn forms_of_the_crs_that_are_not_read_leave_it_to_the_file() {
    let dir = Scratch::new();
    dir.copy("synthetic/crs/geotiff_projected.las", "a.las");
    let projjson = json!({"type": "ProjectedCRS", "id": {"authority": "EPSG", "code": 3005}});
    for (form, value) in [
        ("proj:projjson", projjson),
        ("proj:code", json!("ESRI:102001")),
        ("proj:code", json!("IAU_2015:30100")),
    ] {
        let f = feature("a.las", json!({form: value, "pc:count": 50}));
        let c = build(&[write(&dir, &[f])]).unwrap();
        assert!(!c.sources()[0].is_crs_known());
        assert_eq!(
            kinds(&told(&c)),
            [(
                "a.vpc".into(),
                WarningKind::VpcCrsNotRead { feature: 1, form }
            )]
        );
        c.fill_all(&sources()).unwrap();
        assert_eq!(c.crs().unwrap().info().code, Some(26917));
        // Beside a form that is read, nothing is said.
        let f = feature("a.las", json!({form: value, "proj:epsg": 3005}));
        let c = catalog(&[f]);
        assert_eq!(c.crs().unwrap().info().code, Some(3005));
        assert_eq!(told(&c), []);
    }
}

#[test]
fn features_of_several_crs_give_the_warning_of_dm39() {
    let with = |epsg: Value| feature("a.laz", json!({ "proj:epsg": epsg }));
    let mixed = |codes: &[Value]| {
        let features: Vec<Value> = codes
            .iter()
            .enumerate()
            .map(|(i, code)| {
                let mut f = with(code.clone());
                f["assets"]["data"]["href"] = format!("{i}.laz").into();
                f
            })
            .collect();
        kinds(&told(&catalog(&features)))
    };
    assert_eq!(mixed(&[json!(3005), json!(3005)]), []);
    let [(name, WarningKind::MixedCrs { count: 2, .. })] =
        &mixed(&[json!(3005), json!(3005), json!(26917), json!(4326)])[..]
    else {
        panic!()
    };
    assert_eq!(name, "2.laz");
    // A CRS that is not known yet is compared once it is.
    assert_eq!(mixed(&[json!(3005), Value::Null]), []);
    assert_eq!(mixed(&[Value::Null, json!(3005), json!(26917)]), []);
    let dir = Scratch::new();
    dir.copy("synthetic/crs/geotiff_projected.las", "a.las");
    dir.copy("synthetic/crs/none.las", "b.las");
    let features = [
        feature("a.las", json!({"pc:count": 50, "proj:bbox": BOX})),
        feature("b.las", json!({"pc:count": 50, "proj:bbox": BOX})),
    ];
    let c = build(&[write(&dir, &features)]).unwrap();
    assert_eq!(told(&c), []);
    c.fill_all(&sources()).unwrap();
    assert!(matches!(
        &kinds(&told(&c))[..],
        [(name, WarningKind::MixedCrs { count: 1, .. })] if name == "b.las"
    ));
}

/// The box of `synthetic/crs/geotiff_projected.las`, in its header.
const BOX: [f64; 6] = [
    499_991.08,
    4_399_990.91,
    -41.25,
    500_009.39,
    4_400_009.64,
    196.32,
];

/// The catalog of a VPC of one feature with these changes, whose file is a
/// fixture of `synthetic/crs`, opened.
fn opened(fixture: &str, changes: Value) -> Catalog {
    let dir = Scratch::new();
    dir.copy(&format!("synthetic/crs/{fixture}.las"), "a.las");
    let mut all = json!({"pc:count": 50, "proj:bbox": BOX});
    for (key, value) in changes.as_object().unwrap() {
        all[key] = value.clone();
    }
    let c = build(&[write(&dir, &[feature("a.las", all)])]).unwrap();
    c.fill_all(&sources()).unwrap();
    c
}

/// What the VPC declares stands when the file says otherwise, with a warning
/// for the count, the box and the CRS.
#[test]
fn a_stale_vpc_is_told() {
    let changes = json!({"pc:count": 49, "proj:epsg": 3005, "index:indexed": true,
                         "proj:bbox": [0, 0, 100, 100]});
    let c = opened("geotiff_projected", changes);
    assert_eq!(c.point_count(), Some(49));
    assert_eq!(c.crs().unwrap().info().code, Some(3005));
    assert_eq!(c.bounds().xmax(), 100.0);
    let names: Vec<_> = c.warnings().iter().map(|w| w.kind.name()).collect();
    assert_eq!(
        names,
        ["VpcCountDiffers", "VpcBoundsDiffer", "VpcCrsDiffers"]
    );
    let shown = c.warnings()[2].to_string();
    assert!(
        shown.contains("EPSG:3005, which is used, the file EPSG:26917"),
        "{shown}"
    );
    // The index is what is found: a claim selects no point.
    assert_eq!(c.sources()[0].index(), Some(SpatialIndex::None));
    assert_eq!(c.sources()[0].is_indexed(), Some(false));
    // Fewer points than the file, or more.
    for declared in [49, 51] {
        let c = opened("geotiff_projected", json!({"pc:count": declared}));
        let expected = WarningKind::VpcCountDiffers { declared, held: 50 };
        assert_eq!(kinds(&told(&c)), [("a.las".into(), expected)]);
        assert!(!c.sources()[0].is_counted());
    }
    // One that it leaves open is that of the file.
    for open in [json!(null), json!(0)] {
        let c = opened("geotiff_projected", json!({"pc:count": open}));
        let source = &c.sources()[0];
        assert_eq!(
            (source.point_count(), source.is_counted()),
            (Some(50), true)
        );
    }
    let c = opened("geotiff_projected", json!({"proj:epsg": 26917}));
    assert_eq!(told(&c), []);
    // The Z the VPC does not say is the file's.
    let [xmin, ymin, _, xmax, ymax, _] = BOX;
    let flat = json!({"proj:bbox": [xmin, ymin, xmax, ymax]});
    let c = opened("geotiff_projected", flat);
    assert_eq!(told(&c), []);
    assert_eq!(c.sources()[0].z(), Some([-41.25, 196.32]));
}

/// Each edge, by more than a centimetre: what a VPC writes with 2 decimals
/// or more passes.
#[test]
fn a_box_that_is_not_that_of_the_file_is_told() {
    let edges = ["xmin", "ymin", "zmin", "xmax", "ymax", "zmax"];
    for (i, edge) in edges.into_iter().enumerate() {
        for (by, tells) in [(0.01, false), (-0.01, false), (0.02, true), (-0.02, true)] {
            let mut declared = BOX;
            declared[i] += by;
            let c = opened("geotiff_projected", json!({ "proj:bbox": declared }));
            let expected = tells.then_some((
                "a.las".to_owned(),
                WarningKind::VpcBoundsDiffer {
                    edge,
                    declared: declared[i].to_bits(),
                    held: BOX[i].to_bits(),
                },
            ));
            assert_eq!(kinds(&told(&c)), Vec::from_iter(expected), "{edge} {by}");
        }
    }
    // The edge that is the farthest.
    let mut declared = BOX;
    declared[0] -= 1.0;
    declared[4] += 4000.0;
    let c = opened("geotiff_projected", json!({ "proj:bbox": declared }));
    let shown = c.warnings()[0].to_string();
    assert!(
        shown.contains("ymax is 4404009.64") && shown.contains("at 4400009.64"),
        "{shown}"
    );
}

/// An edge of the header that is not a number is the farthest of all.
#[test]
fn an_edge_that_is_not_a_number_is_told() {
    let dir = Scratch::new();
    let path = dir.copy("synthetic/crs/geotiff_projected.las", "a.las");
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[179..187].copy_from_slice(&f64::NAN.to_le_bytes());
    std::fs::write(&path, bytes).unwrap();
    let mut declared = BOX;
    declared[1] -= 500.0;
    let changes = json!({"pc:count": 50, "proj:bbox": declared});
    let c = build(&[write(&dir, &[feature("a.las", changes)])]).unwrap();
    c.fill_all(&sources()).unwrap();
    let expected = WarningKind::VpcBoundsDiffer {
        edge: "xmax",
        declared: BOX[3].to_bits(),
        held: f64::NAN.to_bits(),
    };
    assert_eq!(kinds(&told(&c)), [("a.las".into(), expected)]);
}

/// lasR writes `proj:bbox` with 3 decimals, half a millimetre of a projected
/// CRS and up to 55 m of a geographic one: the VPC it wrote for a copy of
/// Example.laz in EPSG:4326 declares a point, 41 m from the 30 points, of
/// which it then reads none.
#[test]
fn the_box_that_lasr_writes_in_degrees_is_told() {
    let dir = Scratch::new();
    let held: [f64; 4] = [-83.132_299_9, 47.365_621, -83.132_138, 47.365_633_9];
    for (crs, wkt, tells) in [
        ("none", Some(wkt_of(4326)), true),
        // Without any CRS, what can be degrees is taken for degrees.
        ("none", None, true),
        // Small coordinates of a projected CRS that the VPC alone gives.
        ("none", Some(wkt_of(26917)), false),
        ("geotiff_geographic", None, true),
        // The file knows better than the VPC.
        ("geotiff_projected", None, false),
    ] {
        let mut bytes = std::fs::read(fixture(&format!("synthetic/crs/{crs}.las"))).unwrap();
        for (at, value) in [187, 203, 179, 195].into_iter().zip(held) {
            bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        dir.write("a.las", bytes);
        let open = |bbox: [f64; 4]| {
            let changes = json!({"pc:count": 50, "proj:bbox": bbox, "proj:wkt2": wkt});
            let c = build(&[write(&dir, &[feature("a.las", changes)])]).unwrap();
            c.fill_all(&sources()).unwrap();
            c.warnings()
        };
        let warnings = open([-83.132, 47.366, -83.132, 47.366]);
        let [_] = &warnings[..] else {
            assert!(!tells && warnings.is_empty(), "{crs}: {warnings:?}");
            continue;
        };
        assert!(tells, "{crs}");
        assert_eq!(warnings[0].kind.name(), "VpcBoundsDiffer");
        // With 7 decimals, a centimetre, nothing is said.
        assert_eq!(open(held.map(|v| (v * 1e7).round() / 1e7)), []);
    }
}

/// The CRS of a VPC against that of its file, where codes are missing.
#[test]
fn a_crs_that_is_not_that_of_the_file_is_told() {
    let metre = "PROJCS[\"p\",GEOGCS[\"g\"],UNIT[\"metre\",1]]";
    let foot = "PROJCS[\"p\",GEOGCS[\"g\"],UNIT[\"foot\",0.3048]]";
    let geographic = "GEOGCS[\"g\",UNIT[\"degree\",0.0174532925199433]]";
    let with_vertical = |v: &str| format!("COMPD_CS[\"c\",{},{v}]", wkt_of(26917));
    let v5703 = with_vertical("VERT_CS[\"v\",AUTHORITY[\"EPSG\",\"5703\"]]");
    let v5713 = with_vertical("VERT_CS[\"v\",AUTHORITY[\"EPSG\",\"5713\"]]");
    let v_none = with_vertical("VERT_CS[\"v\"]");
    let utm = wkt_of(26917);
    let vertical = "geotiff_projected_vertical";
    for (declared, file, expected) in [
        // A projected dataset described as geographic, and the reverse.
        (
            geographic,
            "geotiff_projected",
            Some("a geographic CRS without code"),
        ),
        (
            metre,
            "geotiff_geographic",
            Some("without code, in units of 1 m"),
        ),
        (&utm, "geotiff_user_defined", None),
        (metre, "geotiff_projected", None),
        (foot, "geotiff_projected", Some("in units of 0.3048 m")),
        // lasR writes the horizontal part alone of a file with a vertical key.
        (
            &utm,
            vertical,
            Some("file EPSG:26917 with the vertical EPSG:5703"),
        ),
        (&v5703, vertical, None),
        (&v_none, vertical, None),
        (
            &v5713,
            vertical,
            Some("26917 with the vertical EPSG:5713, which"),
        ),
        (
            &v5703,
            "geotiff_projected",
            Some("vertical EPSG:5703, which"),
        ),
        // The "unknown" part that PDAL makes for a file without one.
        (&v_none, "geotiff_projected", None),
        // A file that says nothing contradicts nothing.
        (&utm, "none", None),
    ] {
        let c = opened(file, json!({ "proj:wkt2": declared }));
        assert_eq!(c.crs(), Some(&Crs::from_wkt(declared)), "it stands");
        let warnings = c.warnings();
        match expected {
            None => assert_eq!(warnings, [], "{declared} {file}"),
            Some(text) => {
                let [w] = &warnings[..] else {
                    panic!("{declared} {file}: {warnings:?}")
                };
                assert_eq!(w.kind.name(), "VpcCrsDiffers");
                assert!(w.to_string().contains(text), "{w}");
            }
        }
    }
}

/// A WKT that is no CRS is kept (DM-35) and told, with a code beside it or
/// without.
#[test]
fn a_wkt_that_cannot_be_read_is_told() {
    for wkt in ["nonsense", "PROJCS[\"cut", "SPHEROID[\"s\",1,2]"] {
        for epsg in [Value::Null, json!(3005)] {
            let c = opened(
                "geotiff_projected_vertical",
                json!({"proj:wkt2": wkt, "proj:epsg": epsg}),
            );
            let crs = c.crs().unwrap();
            assert_eq!(crs.source(), &CrsSource::Wkt(wkt.into()));
            assert_eq!((crs.info().code, crs.info().kind), (None, None));
            assert_eq!(
                kinds(&told(&c)),
                [("a.vpc".into(), WarningKind::VpcWktInvalid { feature: 1 })]
            );
        }
    }
}

/// What a caller has reported stays, and only the end grows, in whatever
/// order the sources are opened; the totals are asked for at the end.
#[test]
fn warnings_given_stay_as_sources_are_filled() {
    let dir = Scratch::new();
    let n = 12;
    let features: Vec<Value> = (0..n)
        .map(|i| {
            let crs = if i % 2 == 0 {
                "geotiff_projected"
            } else {
                "none"
            };
            dir.copy(&format!("synthetic/crs/{crs}.las"), &format!("{i}.las"));
            feature(
                &format!("{i}.las"),
                json!({"pc:count": 1 + i, "proj:bbox": BOX}),
            )
        })
        .collect();
    let c = build(&[write(&dir, &features)]).unwrap();
    let mut given = c.warnings();
    assert_eq!(told(&c), []);
    for i in (0..n).rev() {
        let location = c.sources()[i].location().clone();
        let file = LasFile::open(sources().open(&location).unwrap()).unwrap();
        c.fill(i, &file).unwrap();
        c.fill(i, &file).unwrap();
        let now = c.warnings();
        assert_eq!(now[..given.len()], given[..], "{i}");
        given = now;
    }
    assert_eq!(given.len(), MAX_WARNINGS_PER_KIND);
    let totals = kinds(&c.totals());
    let more = n as u64 - MAX_WARNINGS_PER_KIND as u64;
    assert_eq!(totals.len(), 2);
    let counted = WarningKind::OmittedInCatalog {
        kind: "VpcCountDiffers",
        count: more,
    };
    assert_eq!(totals[0], ("7.las".into(), counted));
    assert!(matches!(
        totals[1],
        (_, WarningKind::MixedCrs { count: 6, .. })
    ));
}

#[test]
fn an_index_is_what_the_vpc_says_until_the_file_is_opened() {
    let said = |value: Value| {
        catalog(&[feature("a.laz", json!({"index:indexed": value}))]).sources()[0].is_indexed()
    };
    assert_eq!(said(json!(true)), Some(true));
    assert_eq!(said(json!(false)), Some(false));
    assert_eq!(said(Value::Null), None);
    let f = feature("a.laz", json!({"index:indexed": "yes"}));
    let message = malformed(collection(&[f]).to_string());
    assert!(
        message.contains("'index:indexed' is not a boolean"),
        "{message}"
    );
}

/// Without its box or its count a source cannot be planned: its file is
/// opened when the catalog is built. lasR does so without `proj:bbox`, and
/// fails without `pc:count`.
#[test]
fn a_feature_without_box_or_count_has_its_file_opened() {
    let dir = Scratch::new();
    dir.copy("synthetic/crs/geotiff_projected.las", "a.las");
    let vpc = |changes: [Value; 2]| {
        let [a, b] = changes;
        let features = [feature("none.las", a), feature("a.las", b)];
        // Not the files: "none.las" is not there.
        dir.write("a.vpc", collection(&features).to_string())
    };
    dir.write("none.las", "");
    let epsg = json!({"proj:bbox": null, "pc:count": 50, "proj:epsg": 3005});
    let c = build(&[vpc([json!({}), epsg])]).unwrap();
    let [closed, opened] = c.sources() else {
        panic!()
    };
    assert!(!closed.is_filled() && opened.is_filled());
    assert_eq!(opened.bounds().xmin(), 499_991.08);
    // The CRS stays the VPC's (DM-35); lasR takes the file's.
    assert_eq!(opened.crs().unwrap().info().code, Some(3005));
    let c = build(&[vpc([
        json!({}),
        json!({"pc:count": null, "proj:bbox": BOX}),
    ])])
    .unwrap();
    assert_eq!(c.sources()[1].point_count(), Some(50));
    assert_eq!(c.sources()[1].bounds().xmax(), BOX[3]);
    assert_eq!(told(&c), []);
    let vpc = vpc([json!({"pc:count": null}), json!({})]);
    let message = refused(&[&vpc]);
    assert!(
        message.contains("none.las") && message.contains("not a LAS file"),
        "{message}"
    );
}

/// A count of 0 is confirmed by the header of the file (D72): the tile is
/// left out when it counts 0 too, and else is what the header says. lasR
/// keeps the feature as it is, box included.
#[test]
fn a_feature_that_counts_no_point_has_its_file_opened() {
    let dir = Scratch::new();
    dir.copy("synthetic/crs/geotiff_projected.las", "a.las");
    let mut zero = std::fs::read(fixture("synthetic/formats/las1.2_pdrf1.las")).unwrap();
    let start = u32::from_le_bytes(zero[96..100].try_into().unwrap()) as usize;
    zero.truncate(start);
    zero[107..131].fill(0);
    dir.write("zero.las", zero);
    let other = feature("b.las", json!({"proj:epsg": 26917}));
    let build = |href: &str, bbox: &Value| {
        let mut f = feature(href, json!({"pc:count": 0, "proj:epsg": 26917}));
        f["properties"]["proj:bbox"] = bbox.clone();
        build(&[write(&dir, &[f, other.clone()])])
    };
    // The box of nothing means nothing: PDAL writes zeros, others one inside
    // out. It is not looked at, whatever the file holds.
    for bbox in [
        Value::Null,
        json!([1, 1, 0, 0]),
        json!([0, 0, 0, 0]),
        json!([]),
        json!("none"),
    ] {
        let c = build("zero.las", &bbox).unwrap();
        assert_eq!(names(&c), ["b.las"]);
        assert_eq!(c.bounds(), c.sources()[0].bounds());
        assert_eq!(
            kinds(&told(&c)),
            [("zero.las".into(), WarningKind::NoPoints)]
        );

        let c = build("a.las", &bbox).unwrap();
        assert_eq!(names(&c), ["a.las", "b.las"]);
        assert_eq!(c.point_count(), Some(50 + 10));
        let b = c.sources()[0].bounds();
        assert_eq!((b.xmin(), b.ymax()), (BOX[0], BOX[4]));
        assert_eq!(c.sources()[0].z(), Some([BOX[2], BOX[5]]));
        let stale = WarningKind::VpcCountDiffers {
            declared: 0,
            held: 50,
        };
        assert_eq!(kinds(&told(&c)), [("a.las".into(), stale)]);
    }
    // A file that cannot be opened confirms nothing.
    let vpc = [feature("gone.las", json!({"pc:count": 0}))];
    let error = super::build(&[dir.write("c.vpc", collection(&vpc).to_string())]).unwrap_err();
    assert!(error.is_not_found(), "{error}");
    let vpc = [feature("zero.las", json!({"pc:count": 0}))];
    let message = refused(&[write(&dir, &vpc)]);
    assert!(
        message.contains("every source holds zero points"),
        "{message}"
    );
}

#[test]
fn hrefs_are_resolved_against_the_vpc() {
    let dir = Scratch::new();
    let absolute = dir.write("abs.laz", "");
    let v = dir.0.join("v");
    let hrefs = [
        ("./sub/a.laz", v.join("sub").join("a.laz")),
        ("b.laz", v.join("b.laz")),
        ("../c.laz", v.join("..").join("c.laz")),
        // A path, not a URI: nothing is decoded.
        ("d%20e f.laz", v.join("d%20e f.laz")),
        (absolute.to_str().unwrap(), absolute.clone()),
    ];
    for name in ["v/sub/a.laz", "v/b.laz", "c.laz", "v/d%20e f.laz"] {
        dir.write(name, "");
    }
    let mut features: Vec<Value> = hrefs.iter().map(|(h, _)| feature(h, json!({}))).collect();
    let url = "https://h.example/d/e.copc.laz?sig=secret";
    features.push(feature(url, json!({})));
    features.push(feature("s3://bucket/f.laz", json!({})));
    let path = dir.write("v/a.vpc", collection(&features).to_string());
    let c = build(&[path]).unwrap();
    let mut expected: Vec<Location> = hrefs
        .iter()
        .map(|(_, p)| Location::local(p.clone()))
        .collect();
    expected.push(Location::parse(url).unwrap());
    expected.push(Location::parse("s3://bucket/f.laz").unwrap());
    let found: Vec<_> = c.sources().iter().map(|s| s.location().clone()).collect();
    assert_eq!(found, expected);
    assert_eq!(told(&c), []);
    // The query string of a signed URL is in no message (IO-4).
    for href in [
        "https://h.example/a@b.laz?sig=secret",
        "gs://u:secret@h/a.laz",
        "https:/h/a.laz?sig=secret",
        "https://h.example/ept/ept.json?sig=secret",
        "file:///secret/a.laz",
        "secret\u{1b}[2Ja.laz",
        "secret\na.laz",
        "secret\u{202e}zal.a",
        "secret\u{2066}a.laz",
        &format!("secret{}", "a".repeat(MAX_HREF)),
        "./ept/ept.json",
    ] {
        let message = malformed(collection(&[feature(href, json!({}))]).to_string());
        assert!(message.contains("feature 1: its "), "{message}");
        assert!(!message.contains("secret"), "{message}");
    }
}

/// The parent of a directory reached through a link is that of its target,
/// as lasR and the file system have it, not that of the link.
#[cfg(unix)]
#[test]
fn an_href_leaves_a_linked_directory_as_the_file_system_does() {
    let dir = Scratch::new();
    let right = dir.write("real/t.laz", "");
    dir.write("t.laz", "");
    let text = collection(&[feature("../t.laz", json!({}))]).to_string();
    dir.write("real/deep/a.vpc", text);
    std::os::unix::fs::symlink(dir.0.join("real/deep"), dir.0.join("ln")).unwrap();
    let c = build(&[dir.0.join("ln/a.vpc")]).unwrap();
    let Location::Local(found) = c.sources()[0].location() else {
        panic!()
    };
    let real = |p: &PathBuf| p.canonicalize().unwrap();
    assert_eq!(real(&found.on_disk().into()), real(&right));
}

/// The files of a VPC are looked for before anything is read, and none is
/// opened. lasR leaves out one that is missing and says nothing.
#[test]
fn a_missing_file_of_a_vpc_is_an_error_when_the_catalog_is_built() {
    let dir = Scratch::new();
    let features = [feature("a.laz", json!({})), feature("b.laz", json!({}))];
    let vpc = write(&dir, &features);
    assert_eq!(build(&[&vpc]).unwrap().sources().len(), 2);
    std::fs::remove_file(dir.0.join("b.laz")).unwrap();
    let error = build(&[&vpc]).unwrap_err();
    assert!(
        error.is_not_found() && error.to_string().contains("b.laz"),
        "{error}"
    );
    std::fs::create_dir(dir.0.join("b.laz")).unwrap();
    let message = refused(&[&vpc]);
    assert!(
        message.contains("b.laz") && message.contains("not a regular file"),
        "{message}"
    );
}

/// One file: what the file system says is one, or the same remote location
/// (D73). The files are not opened for it: these are empty.
#[test]
fn a_file_that_two_features_name_is_refused() {
    let message = |hrefs: &[&str]| {
        let features: Vec<Value> = hrefs.iter().map(|h| feature(h, json!({}))).collect();
        refused(&[write(&Scratch::new(), &features)])
    };
    let told = message(&["a.laz", "b.laz", "./b.laz"]);
    assert!(told.contains("b.laz is given twice"), "{told}");
    let told = message(&["s/a.laz", "s/../s/a.laz"]);
    assert!(told.contains("are the same file"), "{told}");
    let url = "https://h.example/a.laz?sig=secret";
    let told = message(&["a.laz", url, url]);
    assert!(
        told.contains("https://h.example/a.laz is given twice"),
        "{told}"
    );
    // A query string may name the object.
    let other = "https://h.example/a.laz?sig=other";
    let features = ["a.laz", url, other].map(|h| feature(h, json!({})));
    assert_eq!(catalog(&features).sources().len(), 3);
}

/// Of assets of one name the last counts, however it is escaped, its role
/// included.
#[test]
fn the_last_asset_of_a_name_counts() {
    let data = |href: &str| format!(r#"{{"href":"{href}","roles":["data"]}}"#);
    let plain = |href: &str| format!(r#"{{"href":"{href}"}}"#);
    for (assets, expected) in [
        (format!(r#""b":{},"b":{}"#, data("x"), plain("y")), "y"),
        (format!(r#""b":{},"b":{}"#, data("x"), data("y")), "y"),
        (
            format!(r#""b":{},"\u0062":{}"#, plain("x"), plain("y")),
            "y",
        ),
        (
            format!(
                r#""b":{},"\u0062":{},"c":{}"#,
                data("x"),
                plain("y"),
                data("z")
            ),
            "z",
        ),
        (
            format!(r#""data":{},"data":{}"#, data("x"), plain("y")),
            "y",
        ),
    ] {
        let mut f = feature("x", json!({}));
        f["assets"] = "ASSETS".into();
        let text = collection(&[f]).to_string();
        let text = text.replace("\"ASSETS\"", &format!("{{{assets}}}"));
        let dir = Scratch::new();
        for name in ["x", "y", "z"] {
            dir.write(name, "");
        }
        let c = build(&[dir.write("a.vpc", text)]).unwrap();
        assert_eq!(names(&c), [expected], "{assets}");
    }
}

/// lasR takes the first asset by name, here the overview.
#[test]
fn the_data_asset_of_a_feature() {
    let asset = |href: &str, role: &str| json!({"href": href, "roles": [role]});
    let with = |assets: Value| {
        let mut f = feature("x", json!({}));
        f["assets"] = assets;
        f
    };
    for (assets, expected) in [
        (
            json!({"a": asset("a.laz", "overview"), "data": asset("d.laz", "data")}),
            "d.laz",
        ),
        // The name counts before the role, and needs none.
        (
            json!({"a": asset("a.laz", "data"), "data": {"href": "d.laz"}}),
            "d.laz",
        ),
        // The first by name of those with the role, in any order.
        (
            json!({"a": asset("a.png", "thumbnail"), "c": asset("c.laz", "data"),
                   "b": asset("b.laz", "data")}),
            "b.laz",
        ),
        (json!({"copc": {"href": "only.laz"}}), "only.laz"),
    ] {
        assert_eq!(names(&catalog(&[with(assets)])), [expected]);
    }
    let text = collection(&[with(json!("ASSETS"))]).to_string().replace(
        "\"ASSETS\"",
        r#"{"c":{"href":"c.laz","roles":["data"]},"b":{"href":"b.laz","roles":["data"]}}"#,
    );
    let dir = Scratch::new();
    dir.write("b.laz", "");
    assert_eq!(
        names(&build(&[dir.write("o.vpc", text)]).unwrap()),
        ["b.laz"]
    );
    for (assets, expected) in [
        (json!({}), "none of its 'assets'"),
        (
            json!({"a": {"href": "a"}, "b": {"href": "b"}}),
            "none of its 'assets'",
        ),
        (json!([]), "is not an object"),
        (json!({"data": {}}), "no 'href'"),
        (json!({"data": {"href": " "}}), "no 'href'"),
        (json!({"data": {"href": 7}}), "no 'href'"),
        (json!({"data": 7}), "no 'href'"),
    ] {
        let message = malformed(collection(&[with(assets)]).to_string());
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn files_that_are_no_vpc() {
    let good = collection(&[feature("a.laz", json!({}))]);
    let without = |pointer: &str, key: &str| {
        let mut v = good.clone();
        let object = v.pointer_mut(pointer).unwrap().as_object_mut().unwrap();
        object.remove(key).unwrap();
        v.to_string()
    };
    for (text, expected) in [
        (String::new(), "it is not JSON"),
        ("[]".into(), "not a virtual point cloud"),
        ("{}".into(), "not a virtual point cloud"),
        ("{\"type\":\"Feature\"}".into(), "not a virtual point cloud"),
        (without("", "features"), "no array 'features'"),
        (
            json!({"type": "FeatureCollection", "features": {}}).to_string(),
            "no array 'features'",
        ),
        (
            json!({"type": "FeatureCollection", "features": [7]}).to_string(),
            "feature 1: it is not an object",
        ),
        (without("/features/0", "type"), "'type' is not 'Feature'"),
        (without("/features/0", "assets"), "no 'assets'"),
        (without("/features/0", "properties"), "no 'properties'"),
        (format!("{good}x"), "it is not JSON"),
    ] {
        let message = malformed(text);
        assert!(message.contains(expected), "{message}");
    }
    let dir = Scratch::new();
    let message = refused(&[dir.write("a.vpc", collection(&[]).to_string())]);
    assert!(message.contains("nothing to read"), "{message}");
    // The number of the feature at fault, from 1.
    let mut bad = feature("b.laz", json!({}));
    bad["type"] = "x".into();
    let message = malformed(collection(&[feature("a.laz", json!({})), bad]).to_string());
    assert!(message.contains("feature 2:"), "{message}");
    // A byte-order mark, as lasR; an extension in capitals, which it refuses.
    dir.write("a.laz", "");
    let marked = dir.write("B.VPC", format!("\u{feff}{good}"));
    assert_eq!(build(&[marked]).unwrap().point_count(), Some(10));
}

/// D75: a WKT longer than those that are parsed is kept
/// as text, not parsed, and told.
#[test]
fn a_wkt_too_long_to_be_parsed_is_kept_and_told() {
    let of = |length: usize| {
        let (start, end) = ("PROJCS[\"", "\",AUTHORITY[\"EPSG\",\"3005\"]]");
        format!(
            "{start}{}{end}",
            "x".repeat(length - start.len() - end.len())
        )
    };
    for (length, code) in [
        (MAX_PARSED_WKT, Some(3005)),
        (MAX_PARSED_WKT + 1, None),
        (5 * MAX_PARSED_WKT, None),
    ] {
        let c = catalog(&[feature(
            "a.laz",
            json!({"proj:wkt2": of(length), "proj:epsg": 3005}),
        )]);
        let crs = c.crs().unwrap();
        assert_eq!(crs.wkt(), Some(of(length).as_bytes()));
        assert_eq!(crs.info().code, code);
        assert_eq!(crs.info().kind.is_some(), code.is_some());
        let kind = WarningKind::WktNotParsed {
            feature: Some(1),
            length: length as u64,
        };
        let expected = code.is_none().then_some(("a.vpc".to_owned(), kind));
        assert_eq!(kinds(&told(&c)), Vec::from_iter(expected));
    }
}
