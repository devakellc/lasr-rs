//! What a `.vpc` file supplies (IO-46), which form of its CRS counts, and
//! what is filled from the files it lists (IO-47). What lasR does with the
//! same files was run in the reference image and is given where it differs.

use lasr_core::crs::{CrsKind, CrsSource, epsg};
use lasr_io::catalog::vpc::MAX_WKT;
use lasr_io::{Catalog, Location, SourceKind, SpatialIndex, WarningKind};
use serde_json::{Value, json};

use super::golden::{self, Manifest};
use super::{Scratch, build, fixture, kinds, names, refused, sources};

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

/// The catalog of a VPC of these features, in a directory of its own.
fn catalog(features: &[Value]) -> Catalog {
    let dir = Scratch::new();
    build(&[dir.write("a.vpc", collection(features).to_string())]).unwrap()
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
    assert_eq!(vpc.point_count(), 225);
    // lasR's area is that of the declared boxes.
    let golden = Manifest::load().case("summarise_edges_vpc").result();
    let b = vpc.bounds();
    assert_eq!(
        (b.xmin(), b.ymin(), b.xmax(), b.ymax()),
        (1e3, 2e3, 1.2e3, 2.1e3)
    );
    assert_eq!(golden[0]["summary"]["area"], 2e4);
    assert_eq!(vpc.sources()[0].is_crs_known(), false);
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
    assert_eq!(vpc.warnings(), []);
}

#[test]
fn versions_of_stac_and_of_its_extensions() {
    let with = |version: Value| {
        let mut f = feature("a.laz", json!({}));
        f["stac_version"] = version;
        collection(&[f]).to_string()
    };
    let dir = Scratch::new();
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
        assert_eq!(catalog(&[f]).point_count(), 10);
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
        assert_eq!(catalog(&[f]).point_count(), 10);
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
        assert_eq!(c.sources()[0].point_count(), expected);
    }
    // lasR reads -1 as 2^64 - 1.
    for count in [json!(-1), json!(1.5), json!("10"), json!([10]), json!(true)] {
        let f = feature("a.laz", json!({"pc:count": count}));
        let message = malformed(collection(&[f]).to_string());
        assert!(
            message.contains("'pc:count' is not a whole number"),
            "{message}"
        );
    }
    let f = feature("a.laz", json!({"pc:count": max}));
    let g = feature("b.laz", json!({"pc:count": 1}));
    let dir = Scratch::new();
    let message = refused(&[dir.write("a.vpc", collection(&[f, g]).to_string())]);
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
        // One that cannot be read agrees with none, and is kept (DM-35).
        ("nonsense", 3005, None, false),
    ] {
        let f = feature("a.laz", json!({"proj:wkt2": wkt, "proj:epsg": code}));
        let c = catalog(&[f]);
        let crs = c.crs().unwrap();
        assert_eq!(crs.source(), &CrsSource::Wkt(wkt.as_bytes().to_vec()));
        assert_eq!(crs.info().horizontal, horizontal, "{code} {wkt}");
        let expected = (!agree).then_some((
            "a.vpc".to_owned(),
            WarningKind::VpcCrsConflict { feature: 1, code },
        ));
        assert_eq!(
            kinds(&c.warnings()),
            Vec::from_iter(expected),
            "{code} {wkt}"
        );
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
            assert_eq!(c.warnings(), []);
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

#[test]
fn forms_of_the_crs_that_are_not_read_leave_it_to_the_file() {
    let dir = Scratch::new();
    dir.copy("synthetic/crs/geotiff_projected.las", "a.las");
    let projjson = json!({"type": "ProjectedCRS", "id": {"authority": "EPSG", "code": 3005}});
    for (form, value) in [
        ("proj:projjson", projjson),
        ("proj:code", json!("EPSG:3005")),
    ] {
        let f = feature("a.las", json!({form: value, "pc:count": 50}));
        let path = dir.write("a.vpc", collection(&[f]).to_string());
        let c = build(&[path]).unwrap();
        assert!(!c.sources()[0].is_crs_known());
        assert_eq!(
            kinds(&c.warnings()),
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
        assert_eq!(c.warnings(), []);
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
        kinds(&catalog(&features).warnings())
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
        feature("a.las", json!({"pc:count": 50})),
        feature("b.las", json!({"pc:count": 50})),
    ];
    let c = build(&[dir.write("a.vpc", collection(&features).to_string())]).unwrap();
    assert_eq!(c.warnings(), []);
    c.fill_all(&sources()).unwrap();
    assert!(matches!(
        &kinds(&c.warnings())[..],
        [(name, WarningKind::MixedCrs { count: 1, .. })] if name == "b.las"
    ));
}

/// What the VPC declares stands when the file says otherwise, with a warning
/// for the count and for the CRS.
#[test]
fn a_stale_vpc_is_told() {
    let dir = Scratch::new();
    dir.copy("synthetic/crs/geotiff_projected.las", "a.las");
    let open = |changes: Value| {
        let vpc = collection(&[feature("a.las", changes)]);
        let c = build(&[dir.write("a.vpc", vpc.to_string())]).unwrap();
        c.fill_all(&sources()).unwrap();
        c
    };
    let c = open(json!({"pc:count": 49, "proj:epsg": 3005, "index:indexed": true}));
    assert_eq!(c.point_count(), 49);
    assert_eq!(c.crs().unwrap().info().code, Some(3005));
    assert_eq!(c.bounds().xmax(), 100.0);
    assert_eq!(
        kinds(&c.warnings()),
        [
            (
                "a.las".into(),
                WarningKind::VpcCountDiffers {
                    declared: 49,
                    held: 50
                }
            ),
            (
                "a.las".into(),
                WarningKind::VpcCrsDiffers {
                    declared: 3005,
                    held: 26917
                }
            )
        ]
    );
    // The index is what is found: a claim selects no point.
    assert_eq!(c.sources()[0].index(), Some(SpatialIndex::None));
    assert_eq!(c.sources()[0].is_indexed(), Some(false));
    let c = open(json!({"pc:count": 50, "proj:epsg": 26917}));
    assert_eq!(c.warnings(), []);
    // The Z the VPC does not say is the file's.
    assert_eq!(c.sources()[0].z(), Some([-41.25, 196.32]));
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
        dir.write("a.vpc", collection(&features).to_string())
    };
    let epsg = json!({"proj:bbox": null, "pc:count": 50, "proj:epsg": 3005});
    let c = build(&[vpc([json!({}), epsg])]).unwrap();
    let [closed, opened] = c.sources() else {
        panic!()
    };
    assert!(!closed.is_filled() && opened.is_filled());
    assert_eq!(opened.bounds().xmin(), 499_991.08);
    // The CRS stays the VPC's (DM-35); lasR takes the file's.
    assert_eq!(opened.crs().unwrap().info().code, Some(3005));
    let c = build(&[vpc([json!({}), json!({"pc:count": null})])]).unwrap();
    assert_eq!(c.sources()[1].point_count(), 50);
    assert_eq!(c.sources()[1].bounds().xmax(), 100.0);
    assert_eq!(c.warnings(), []);
    let error = build(&[vpc([json!({"pc:count": null}), json!({})])]).unwrap_err();
    assert!(error.is_not_found(), "{error}");
    assert!(error.to_string().contains("none.las"), "{error}");
}

/// IO-44 for a VPC. lasR keeps such a feature, whose points it reads when the
/// count is wrong.
#[test]
fn a_feature_of_zero_points_is_left_out_with_a_warning() {
    // Its file is not opened, not even for a missing box.
    let f = feature("a.laz", json!({"pc:count": 0, "proj:bbox": null}));
    let g = feature("b.laz", json!({}));
    let c = catalog(&[f.clone(), g]);
    assert_eq!(names(&c), ["b.laz"]);
    assert_eq!(
        kinds(&c.warnings()),
        [("a.laz".into(), WarningKind::NoPoints)]
    );
    let dir = Scratch::new();
    let message = refused(&[dir.write("a.vpc", collection(&[f]).to_string())]);
    assert!(
        message.contains("every source holds zero points"),
        "{message}"
    );
}

#[test]
fn hrefs_are_resolved_against_the_vpc() {
    let dir = Scratch::new();
    let absolute = dir.0.join("abs.laz");
    let hrefs = [
        ("./sub/a.laz", dir.0.join("v").join("sub").join("a.laz")),
        ("b.laz", dir.0.join("v").join("b.laz")),
        ("../c.laz", dir.0.join("c.laz")),
        (absolute.to_str().unwrap(), absolute.clone()),
    ];
    let mut features: Vec<Value> = hrefs.iter().map(|(h, _)| feature(h, json!({}))).collect();
    let url = "https://h.example/d/e.copc.laz?sig=secret";
    features.push(feature(url, json!({})));
    features.push(feature("s3://bucket/f.laz", json!({})));
    let path = dir.write("v/a.vpc", collection(&features).to_string());
    let c = build(&[path]).unwrap();
    let mut expected: Vec<Location> = hrefs
        .iter()
        .map(|(_, p)| Location::Local(p.clone()))
        .collect();
    expected.push(Location::parse(url).unwrap());
    expected.push(Location::parse("s3://bucket/f.laz").unwrap());
    let found: Vec<_> = c.sources().iter().map(|s| s.location().clone()).collect();
    assert_eq!(found, expected);
    // The query string of a signed URL is in no message (IO-4).
    for href in [
        "https://h.example/a@b.laz?sig=secret",
        "gs://u:secret@h/a.laz",
        "https:/h/a.laz?sig=secret",
        "https://h.example/ept/ept.json?sig=secret",
        "./ept/ept.json",
    ] {
        let message = malformed(collection(&[feature(href, json!({}))]).to_string());
        assert!(message.contains("feature 1: its "), "{message}");
        assert!(!message.contains("secret"), "{message}");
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
    let marked = dir.write("B.VPC", format!("\u{feff}{good}"));
    assert_eq!(build(&[marked]).unwrap().point_count(), 10);
}

#[test]
fn a_wkt_is_bounded_in_length() {
    let of = |length: usize| {
        let start = "PROJCS[\"";
        format!("{start}{}\"]", "x".repeat(length - start.len() - 2))
    };
    let c = catalog(&[feature("a.laz", json!({"proj:wkt2": of(MAX_WKT)}))]);
    assert_eq!(c.crs().unwrap().wkt().unwrap().len(), MAX_WKT);
    let f = feature("a.laz", json!({"proj:wkt2": of(MAX_WKT + 1)}));
    let message = malformed(collection(&[f]).to_string());
    assert!(
        message.contains("65536 bytes long, more than 65535"),
        "{message}"
    );
}
