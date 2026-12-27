//! Catalogs that go on past the sources that cannot be read, for `lasrust info`
//! (D104, D150, D164, D167, D168, D170, D180,
//! D181): what is left out and with which error, in catalog
//! order, what the others add up to, and what still ends the catalog. The
//! same inputs end [`Catalog::build`] with the first error.

use lasrust_io::{
    ByteSources, Catalog, CatalogOptions, CatalogSource, Error, Location, Readable, WarningKind,
};
use serde_json::{Value, json};

use super::{Scratch, fixture, kinds, names, sources};

const KEYS: &str = "synthetic/crs/geotiff_projected.las";

fn bytes(relative: &str) -> Vec<u8> {
    std::fs::read(fixture(relative)).unwrap()
}

fn readable(inputs: &[Location], sources: &ByteSources) -> Result<Readable, Error> {
    let options = CatalogOptions {
        records: true,
        ..CatalogOptions::default()
    };
    Catalog::build_readable(inputs, sources, options)
}

/// The end of the name of each source that was not read, and its error.
fn unreadable(found: &Readable) -> Vec<(String, String)> {
    let end = |name: String| name.rsplit(['/', '\\']).next().unwrap().to_owned();
    found
        .unreadable
        .iter()
        .map(|u| (end(u.name()), u.error.to_string()))
        .collect()
}

/// That these sources were not read, in this order, each with an error that
/// holds this part.
fn assert_unreadable(found: &Readable, expected: &[(&str, &str)]) {
    let given = unreadable(found);
    assert_eq!(given.len(), expected.len(), "{given:?}");
    for ((name, error), (expected, part)) in given.iter().zip(expected) {
        assert_eq!(name, expected, "{given:?}");
        assert!(error.contains(part), "{name}: {part}: {error}");
    }
}

/// The names of the sources that were read; every one is filled.
fn read(found: &Readable) -> Vec<String> {
    let Some(catalog) = &found.catalog else {
        return Vec::new();
    };
    assert!(catalog.sources().iter().all(CatalogSource::is_filled));
    names(catalog)
}

/// A file whose header gives bounds that are none, farther out than any other.
fn inside_out() -> Vec<u8> {
    let mut data = bytes(KEYS);
    data[179..187].copy_from_slice(&(-1e9f64).to_le_bytes());
    data
}

/// A file without points.
fn empty() -> Vec<u8> {
    let mut data = bytes("synthetic/formats/las1.2_pdrf1.las");
    let start = u32::from_le_bytes(data[96..100].try_into().unwrap()) as usize;
    data.truncate(start);
    data[107..131].fill(0);
    data
}

fn feature(href: &str, changes: Value) -> Value {
    let mut properties = json!({"pc:count": 50, "proj:epsg": 26917, "proj:bbox":
        [499_991.08, 4_399_990.91, -41.25, 500_009.39, 4_400_009.64, 196.32]});
    for (key, value) in changes.as_object().unwrap() {
        properties[key] = value.clone();
    }
    json!({"type": "Feature", "stac_version": "1.0.0", "properties": properties,
           "assets": {"data": {"href": href}}})
}

fn collection(features: &[Value]) -> String {
    json!({"type": "FeatureCollection", "features": features}).to_string()
}

/// Files that are named, those of a directory, and those that are missing,
/// each in its place; the bounds, the count and the CRS are of the others.
#[test]
fn files_and_directories() {
    let dir = Scratch::new();
    let first = dir.write("0.las", "not a LAS file");
    let a = dir.copy(KEYS, "tiles/a.las");
    dir.write("tiles/b.las", inside_out());
    dir.write("tiles/c.las", empty());
    let d = dir.copy(KEYS, "tiles/d.laz");
    let gone = dir.0.join("gone.LAZ");
    let index = dir.0.join("gone.lax");
    let inputs = [first, dir.0.join("tiles"), gone, index].map(Location::local);
    let found = readable(&inputs, &sources()).unwrap();
    assert_eq!(read(&found), ["a.las", "d.laz"]);
    assert_unreadable(
        &found,
        &[
            ("0.las", "not a LAS file"),
            ("b.las", "invalid bounding box"),
            ("gone.LAZ", "cannot open"),
            ("gone.lax", "cannot open"),
        ],
    );
    assert_eq!(
        kinds(&found.warnings()),
        [("c.las".into(), WarningKind::NoPoints)]
    );
    let catalog = found.catalog.as_ref().unwrap();
    let alone = super::build(&[a, d]).unwrap();
    assert_eq!(catalog.bounds(), alone.bounds());
    assert_eq!(catalog.point_count(), alone.point_count());
    assert_eq!(catalog.crs(), alone.crs());
    // A run ends with the first.
    let error = Catalog::build(&inputs[..2], &sources()).unwrap_err();
    assert!(error.to_string().contains("not a LAS file"), "{error}");
}

/// Whose bounds are none is said with the name of its file, though a file
/// before it is not there and has no header.
#[test]
fn bounds_that_are_none_after_a_missing_file() {
    let dir = Scratch::new();
    dir.copy(KEYS, "g1.las");
    dir.write("box.las", inside_out());
    let names = ["gone.las", "g1.las", "box.las"];
    let features = names.map(|name| feature(name, json!({"proj:bbox": null})));
    let vpc = dir.write("a.vpc", collection(&features));
    let files = names.map(|name| Location::local(dir.0.join(name)));
    for inputs in [&files[..], &[Location::local(vpc)]] {
        let found = readable(inputs, &sources()).unwrap();
        assert_eq!(read(&found), ["g1.las"]);
        let expected = [("gone.las", "gone.las"), ("box.las", "box.las")];
        assert_unreadable(&found, &expected);
        let error = found.unreadable[1].error.to_string();
        assert!(error.contains("invalid bounding box"), "{error}");
    }
}

/// A VPC that counts points in a file without any, and gives no box, takes the
/// one of its header: when that is none, the file is named (D104).
#[test]
fn a_vpc_that_counts_points_in_an_empty_file() {
    let dir = Scratch::new();
    let mut none = empty();
    none[179..187].copy_from_slice(&(-1e9f64).to_le_bytes());
    dir.write("empty0.las", &none);
    dir.write("empty0b.las", none);
    dir.write("empty1.las", empty());
    dir.copy(KEYS, "a.las");
    let boxless = json!({"proj:bbox": null});
    let features = [
        feature("empty0.las", boxless.clone()),
        feature("empty0b.las", json!({"proj:bbox": null, "pc:count": 0})),
        feature("empty1.las", json!({"proj:bbox": null, "pc:count": 0})),
        feature("a.las", boxless),
    ];
    let vpc = [Location::local(dir.write("a.vpc", collection(&features)))];
    let found = readable(&vpc, &sources()).unwrap();
    assert_eq!(read(&found), ["a.las"]);
    assert_unreadable(&found, &[("empty0.las", "invalid bounding box")]);
    let empty = kinds(&found.warnings());
    let names: Vec<&str> = empty.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["empty0b.las", "empty1.las"]);
}

/// A LAZ file whose header counts more points than any file holds is opened,
/// since its chunk table is not read, and hides no other source: the sum is not
/// known, with a warning (D104). So it is with what a VPC counts. A run ends.
#[test]
fn point_counts_that_add_up_to_too_much() {
    let dir = Scratch::new();
    let mut laz = bytes("synthetic/pdrf6/dataset.laz");
    laz[247..255].copy_from_slice(&u64::MAX.to_le_bytes());
    dir.write("huge.laz", laz);
    dir.copy(KEYS, "a.las");
    dir.copy(KEYS, "b.las");
    let half = json!({"pc:count": 1_u64 << 63});
    let vpc = ["a.las", "gone.las", "b.las"].map(|name| feature(name, half.clone()));
    let vpc = [Location::local(dir.write("a.vpc", collection(&vpc)))];
    let files =
        ["huge.laz", "a.las", "gone.las", "b.las"].map(|name| Location::local(dir.0.join(name)));
    let cases: [(&[Location], &[&str], &str); 2] = [
        (&files, &["huge.laz", "a.las", "b.las"], "a.las"),
        (&vpc, &["a.las", "b.las"], "b.las"),
    ];
    for (inputs, names, at) in cases {
        let found = readable(inputs, &sources()).unwrap();
        assert_eq!(read(&found), names);
        assert_unreadable(&found, &[("gone.las", "cannot open")]);
        let mut warned = kinds(&found.warnings());
        warned.retain(|(_, kind)| *kind == WarningKind::PointCountsTooLarge);
        assert_eq!(warned, [(at.into(), WarningKind::PointCountsTooLarge)]);
        assert_eq!(found.catalog.unwrap().point_count(), None);
    }
    // Alone its count is given, and it is the most a sum may be.
    let alone = readable(&files[..1], &sources()).unwrap();
    assert_eq!(alone.catalog.unwrap().point_count(), Some(u64::MAX));
    let error = Catalog::build(&files[..2], &sources()).unwrap_err();
    assert!(error.to_string().contains("2^64 or more"), "{error}");
}

/// A run too names a file that a directory holds whole, whatever its name,
/// where one that is typed loses what may be a signature (IO-4, IO-44).
#[cfg(unix)]
#[test]
fn a_run_names_a_listed_file_whole() {
    let dir = Scratch::new();
    std::os::unix::fs::symlink("gone", dir.0.join("tile#7?.las")).unwrap();
    let error = Catalog::build(&[Location::local(dir.0.clone())], &sources()).unwrap_err();
    assert!(error.to_string().contains("tile#7?.las: "), "{error}");
}

/// When no source is left there is no catalog; without any that is unreadable
/// this stays an error (IO-43).
#[test]
fn no_source_is_left() {
    let dir = Scratch::new();
    let empty = Location::local(dir.write("empty.las", empty()));
    let bad = Location::local(dir.write("bad.las", "bad"));
    let found = readable(&[empty.clone(), bad], &sources()).unwrap();
    assert!(found.catalog.is_none());
    assert_unreadable(&found, &[("bad.las", "not a LAS file")]);
    assert_eq!(
        kinds(&found.warnings()),
        [("empty.las".into(), WarningKind::NoPoints)]
    );
    let error = readable(&[empty], &sources()).unwrap_err().to_string();
    assert!(error.contains("every source holds zero points"), "{error}");
    let error = readable(&[Location::local(dir.0.join("tiles.las"))], &sources());
    assert_eq!(unreadable(&error.unwrap()).len(), 1);
}

/// What concerns no single source ends the catalog, a file that cannot be read
/// beside it or not.
#[test]
fn what_concerns_no_single_source_ends_the_catalog() {
    let dir = Scratch::new();
    dir.copy(KEYS, "a.las");
    dir.write("bad.las", "bad");
    dir.write("README.md", "text");
    dir.write("bad.vpc", "{\"type\":");
    for (name, second) in [("twice.vpc", "./a.las"), ("nested.vpc", "ept.json")] {
        let features = ["bad.las", "a.las", second].map(|href| feature(href, json!({})));
        dir.write(name, collection(&features));
    }
    let cases: [(&[&str], &str); 11] = [
        (&["bad.las", "a.las", "README.md"], "README.md: an input is"),
        // A directory that is not there hides none of these.
        (&["gone", "README.md"], "README.md: an input is"),
        (&["gone", "a.las", "a.las"], "is given twice"),
        (&["gone", "a.las", "gone.vpc"], "cannot open"),
        (&["gone.vpc"], "cannot open"),
        (&["gone/ept.json", "bad.vpc"], "only input"),
        (&["bad.las", "a.las", "a.las"], "is given twice"),
        (&["bad.las", "a.las", "."], "given twice"),
        (&["bad.vpc"], "not JSON"),
        (&["twice.vpc"], "given twice"),
        (&["nested.vpc"], "feature 3"),
    ];
    for (names, part) in cases {
        let path = |name: &&str| match *name {
            "." => dir.0.clone(),
            name => dir.0.join(name),
        };
        let inputs: Vec<Location> = names.iter().map(|n| Location::local(path(n))).collect();
        let error = readable(&inputs, &sources()).unwrap_err().to_string();
        assert!(error.contains(part), "{names:?}: {error}");
    }
}

/// Directories that are not there, for which every input is taken that is not
/// there and whose name does not say what it is, are named in their places
/// (D167); one that is there and holds no point cloud is no fault.
#[test]
fn directories_that_are_not_there() {
    let dir = Scratch::new();
    dir.copy(KEYS, "a.las");
    dir.copy(KEYS, "tiles/b.las");
    dir.write("tiles/c.las", "bad");
    std::fs::create_dir(dir.0.join("none")).unwrap();
    let local = |name: &str| Location::local(dir.0.join(name));
    let inputs = ["tilse", "a.las", "gone.md", "a.las/x", "tiles", "none", "e"].map(local);
    let found = readable(&inputs, &sources()).unwrap();
    assert_eq!(read(&found), ["a.las", "b.las"]);
    let error = "cannot open";
    let expected = ["tilse", "gone.md", "x"].map(|name| (name, error));
    assert_unreadable(
        &found,
        &[&expected[..], &[("c.las", "not a LAS file"), ("e", error)]].concat(),
    );
    // Nothing else is given; and a run ends with it.
    let found = readable(&inputs[..1], &sources()).unwrap();
    assert!(found.catalog.is_none());
    assert_unreadable(&found, &expected[..1]);
    assert!(Catalog::build(&inputs[..1], &sources()).is_err());
    let error = readable(&inputs[5..6], &sources()).unwrap_err().to_string();
    assert!(error.contains("hold no LAS or LAZ file"), "{error}");
}

/// A local path that is a URL without its scheme shows neither its password nor
/// its signature in any text made of it, `Debug` included (IO-4).
#[test]
fn a_url_without_its_scheme_is_shown_without_secrets() {
    let text = "user:SECRET@h.example/a.las?sig=SECRET";
    let location = Location::parse(text).unwrap();
    assert!(matches!(&location, Location::Local(path) if path.given().as_os_str() == text));
    assert_eq!(format!("{location:?}"), "Local(\"h.example/a.las\")");
    let found = readable(&[location], &sources()).unwrap();
    let source = &found.unreadable[0];
    assert_eq!(source.name(), "h.example/a.las");
    for shown in [
        format!("{source:?}"),
        format!("{source:#?}"),
        format!("{found:?}"),
        format!("{found:#?}"),
        source.error.to_string(),
    ] {
        assert!(shown.contains("h.example/a.las"), "{shown}");
        assert!(!shown.contains("SECRET"), "{shown}");
    }
}

/// A directory that is there and that its user may not list.
#[cfg(unix)]
#[test]
fn a_directory_that_cannot_be_listed() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Scratch::new();
    let a = Location::local(dir.copy(KEYS, "a.las"));
    dir.copy(KEYS, "tiles/b.las");
    let tiles = dir.0.join("tiles");
    let allow = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(&tiles, mode).unwrap();
    };
    allow(0o300);
    // The administrator may list it all the same.
    let refused = std::fs::read_dir(&tiles).is_err();
    let found = readable(&[Location::local(tiles.clone()), a], &sources());
    allow(0o700);
    if refused {
        let found = found.unwrap();
        assert_eq!(read(&found), ["a.las"]);
        assert_unreadable(&found, &[("tiles", "cannot open")]);
    }
}

/// Every file of a VPC is opened, whatever the VPC says of it: one that cannot
/// be read takes its box and its count with it. The warnings, of a VPC that is
/// stale, come in catalog order.
#[test]
fn the_files_of_a_vpc() {
    let dir = Scratch::new();
    for name in ["a.las", "d.las", "f.las"] {
        dir.copy(KEYS, name);
    }
    dir.write("b.las", "bad");
    dir.write("e.las", inside_out());
    dir.write("g.las", empty());
    let far = json!({"proj:bbox": [0, 0, 1, 1], "pc:count": 1000});
    let features = [
        feature("a.las", json!({"pc:count": 49})),
        feature("b.las", far.clone()),
        feature("c.las", far),
        feature("d.las", json!({"proj:bbox": null, "pc:count": 48})),
        feature("e.las", json!({"proj:bbox": null})),
        feature("f.las", json!({"pc:count": 0})),
        feature("g.las", json!({"pc:count": 0})),
        feature("h.las", json!({"pc:count": null})),
    ];
    let vpc = [Location::local(dir.write("a.vpc", collection(&features)))];
    let found = readable(&vpc, &sources()).unwrap();
    assert_eq!(read(&found), ["a.las", "d.las", "f.las"]);
    assert_unreadable(
        &found,
        &[
            ("b.las", "not a LAS file"),
            ("c.las", "cannot open"),
            ("e.las", "invalid bounding box"),
            ("h.las", "cannot open"),
        ],
    );
    let warned: Vec<String> = kinds(&found.warnings()).into_iter().map(|w| w.0).collect();
    assert_eq!(warned, ["a.las", "d.las", "f.las", "g.las"]);
    let catalog = found.catalog.unwrap();
    assert_eq!(catalog.point_count(), Some(49 + 48 + 50));
    assert!(catalog.bounds().xmin() > 400_000.0);
}

/// A dataset is one source: whatever cannot be read of it, it is named.
#[test]
fn a_dataset() {
    let dir = Scratch::new();
    let ept = "synthetic/pdrf6/ept";
    let input = [Location::local(dir.0.join("ept.json"))];
    assert_unreadable(
        &readable(&input, &sources()).unwrap(),
        &[("ept.json", "cannot open")],
    );
    dir.copy(&format!("{ept}/ept.json"), "ept.json");
    assert_unreadable(
        &readable(&input, &sources()).unwrap(),
        &[("ept.json", "0-0-0-0.json")],
    );
    let page = "ept-hierarchy/0-0-0-0.json";
    dir.copy(&format!("{ept}/{page}"), page);
    dir.write("ept-data/0-0-0-0.laz", "bad");
    let found = readable(&input, &sources()).unwrap();
    assert_eq!(unreadable(&found).len(), 1);
    dir.copy(
        &format!("{ept}/ept-data/0-0-0-0.laz"),
        "ept-data/0-0-0-0.laz",
    );
    let found = readable(&input, &sources()).unwrap();
    assert_eq!(read(&found), ["ept.json"]);
    assert!(found.unreadable.is_empty());
}

/// With no file descriptor left each file is named, whatever its place, and so
/// is a directory: such an error, which ends a run (D162), does not end the
/// catalog. This test starts its own program again with few descriptors, to run
/// the ignored test below.
#[cfg(unix)]
#[test]
fn no_descriptor_left_names_each_file() {
    let mut child = std::process::Command::new("sh");
    child.args(["-c", "ulimit -n 64 && exec \"$0\" \"$@\""]);
    child.arg(std::env::current_exe().unwrap());
    child.args(["--ignored", "--exact", "--nocapture", "--test-threads=1"]);
    child.arg("readable::read_in_a_process_without_descriptors");
    child.env("LASRUST_TEST_INFO_FEW_DESCRIPTORS", "1");
    let output = child.output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    assert!(text.contains("each was named"), "{text}");
}

#[cfg(unix)]
#[test]
#[ignore = "run by no_descriptor_left_names_each_file"]
fn read_in_a_process_without_descriptors() {
    // Nothing to use up when the ignored tests are run by hand.
    if std::env::var_os("LASRUST_TEST_INFO_FEW_DESCRIPTORS").is_none() {
        return;
    }
    let dir = Scratch::new();
    dir.copy(KEYS, "tiles/b.las");
    let inputs = [
        dir.copy(KEYS, "a.las"),
        dir.0.join("tiles"),
        dir.0.join("gone"),
    ];
    let c = dir.copy(KEYS, "c.las");
    let inputs = [&inputs[..], &[c]].concat();
    let inputs: Vec<Location> = inputs.into_iter().map(Location::local).collect();
    let mut held = Vec::new();
    while let Ok(file) = std::fs::File::open("/dev/null") {
        held.push(file);
        assert!(held.len() < 100, "the limit is not kept");
    }
    let found = readable(&inputs, &sources());
    let run = Catalog::build(&inputs[..1], &sources());
    // Nor is a server given up for it, which is not asked.
    #[cfg(feature = "remote")]
    let elsewhere = remote::without_descriptors();
    drop(held);
    #[cfg(feature = "remote")]
    for source in elsewhere {
        let error = source.error.to_string();
        assert!(error.contains("os error 24"), "{error}");
    }
    let found = found.unwrap();
    assert!(found.catalog.is_none());
    let names = ["a.las", "tiles", "gone", "c.las"].map(|name| (name, "cannot open"));
    assert_unreadable(&found, &names);
    let ends = found.unreadable.iter().map(|u| u.error.concerns_run());
    assert!(ends.eq([true, true, false, true]));
    assert!(run.unwrap_err().concerns_run());
    let found = readable(&inputs[..2], &sources()).unwrap();
    assert_eq!(read(&found), ["a.las", "b.las"]);
    println!("each was named");
}

/// What is no regular file is never opened, which for a pipe would wait for
/// ever: it is named, as one that a directory holds is.
#[cfg(unix)]
#[test]
fn what_is_no_regular_file_is_not_opened() {
    let null = std::path::Path::new("/dev/null");
    let dir = Scratch::new();
    std::fs::create_dir_all(dir.0.join("d")).unwrap();
    for name in ["a.las", "ept.json", "d/b.las"] {
        std::os::unix::fs::symlink(null, dir.0.join(name)).unwrap();
    }
    for (input, name) in [("a.las", "a.las"), ("ept.json", "ept.json"), ("d", "b.las")] {
        let input = [Location::local(dir.0.join(input))];
        let found = readable(&input, &sources()).unwrap();
        assert_unreadable(&found, &[(name, "it is not a regular file")]);
    }
}

#[cfg(feature = "remote")]
mod remote {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use std::time::Duration;

    use lasrust_io::{Environment, Failure, HttpSettings};

    use super::super::remote::{asked, s3_sources};
    use super::super::test_server::{CLOSED_PORT, Fault, TestServer};
    use super::*;

    fn quick(ceiling: usize) -> ByteSources {
        quick_with(ceiling, Environment::default())
    }

    /// [`quick`], for S3 at this server.
    fn quick_s3(server: &TestServer, ceiling: usize) -> ByteSources {
        let endpoint = server.url("");
        let env = Environment::from_pairs([
            ("AWS_ACCESS_KEY_ID", "ID"),
            ("AWS_SECRET_ACCESS_KEY", "s"),
            ("AWS_REGION", "us-east-1"),
            ("AWS_ENDPOINT_URL", &endpoint),
        ]);
        quick_with(ceiling, env)
    }

    fn quick_with(ceiling: usize, env: Environment) -> ByteSources {
        let mut settings = HttpSettings::default();
        settings.scheduler.backoff = Duration::from_millis(1);
        settings.scheduler.ceiling = ceiling;
        settings.scheduler.initial_limit = settings.scheduler.initial_limit.min(ceiling);
        ByteSources::new(settings, env)
    }

    /// Remote files at fault, each in its own way, among good ones and a local
    /// one: all are asked for, each good one once, and the outcome is the same
    /// for any number of requests in flight.
    #[test]
    fn every_file_is_asked_for() {
        let dir = Scratch::new();
        let local = Location::local(dir.0.join("gone.las"));
        for ceiling in [1, 4, 64] {
            let server = TestServer::start();
            let paths: Vec<String> = (0..60).map(|i| format!("/{i}.las")).collect();
            for (i, path) in paths.iter().enumerate() {
                match i {
                    3 => {}
                    7 => server.put(path, "not a LAS file"),
                    20 => server.put(path, inside_out()),
                    _ => server.put(path, bytes(KEYS)),
                }
            }
            server.faults("/3.las", [Fault::Delay(Duration::from_millis(30))]);
            server.faults("/40.las", vec![Fault::Status(503); 6]);
            server.faults("/41.las", [Fault::Status(403)]);
            let url = |path: &String| Location::parse(&server.url(&format!("{path}?s=SECRET")));
            let mut inputs: Vec<Location> = paths.iter().map(|p| url(p).unwrap()).collect();
            inputs.insert(10, local.clone());
            let found = readable(&inputs, &quick(ceiling)).unwrap();
            assert_unreadable(
                &found,
                &[
                    ("3.las", "404"),
                    ("7.las", "what came is no LAS or LAZ file"),
                    ("gone.las", "cannot open"),
                    ("20.las", "invalid bounding box"),
                    ("40.las", "503"),
                    ("41.las", "403"),
                ],
            );
            for (name, error) in unreadable(&found) {
                assert!(!name.contains("SECRET") && !error.contains("SECRET"));
            }
            let expected: Vec<String> = (0..60)
                .filter(|i| ![3, 7, 20, 40, 41].contains(i))
                .map(|i| format!("{i}.las"))
                .collect();
            assert_eq!(read(&found), expected, "{ceiling}");
            assert_eq!(server.seen().len(), 60 + 5, "{ceiling}");
        }
    }

    /// A VPC on disk of objects of two buckets, of which one is refused, and
    /// access that is not set up: each source is named, and the others are
    /// read (D150). A run ends with the first.
    #[test]
    fn s3_that_refuses_hides_no_other_source() {
        let server = TestServer::start();
        let dir = Scratch::new();
        server.put("/good/1.las", bytes(KEYS));
        let names = ["s3://bad/0.las", "s3://good/1.las", "s3://bad/2.las"];
        dir.copy(KEYS, "local.las");
        let mut features = names.map(|name| feature(name, json!({}))).to_vec();
        features.push(feature("local.las", json!({})));
        let vpc = [Location::local(dir.write("a.vpc", collection(&features)))];
        for code in ["NoSuchBucket", "InvalidAccessKeyId", "ExpiredToken"] {
            let refuse = Fault::Refuse {
                status: 403,
                headers: Vec::new(),
                body: format!("<Error><Code>{code}</Code></Error>"),
            };
            for path in ["/bad/0.las", "/bad/2.las"] {
                server.faults(path, [refuse.clone()]);
            }
            let before = server.seen().len();
            let found = readable(&vpc, &s3_sources(&server)).unwrap();
            assert_eq!(read(&found), ["1.las", "local.las"], "{code}");
            assert_unreadable(&found, &[("0.las", code), ("2.las", code)]);
            assert!(found.unreadable.iter().all(|u| u.error.concerns_run()));
            assert_eq!(asked(&server, before).len(), 3, "each is asked for once");
        }
        // A setup that version 1 does not support: nothing is asked for.
        let before = server.seen().len();
        let env = Environment::from_pairs([
            ("AWS_REGION", "us-east-1"),
            ("AWS_WEB_IDENTITY_TOKEN_FILE", "/token"),
            ("AWS_ROLE_ARN", "arn"),
        ]);
        let unset = ByteSources::new(HttpSettings::default(), env);
        let found = readable(&vpc, &unset).unwrap();
        assert_eq!(read(&found), ["local.las"]);
        assert_eq!(unreadable(&found).len(), 3);
        assert_eq!(server.seen().len(), before);
    }

    /// A proxy that cannot be used, as every remote source meets it, hides no
    /// local one.
    #[test]
    fn a_network_that_is_not_set_up_hides_no_local_source() {
        let dir = Scratch::new();
        let local = Location::local(dir.copy(KEYS, "a.las"));
        let remote = |i: u32| Location::parse(&format!("http://h.example/{i}.las")).unwrap();
        let env = Environment::from_pairs([("http_proxy", "ftp://SECRET")]);
        let sources = ByteSources::new(HttpSettings::default(), env);
        let found = readable(&[remote(0), local, remote(1)], &sources).unwrap();
        assert_eq!(read(&found), ["a.las"]);
        assert_unreadable(&found, &[("0.las", "proxy"), ("1.las", "proxy")]);
    }

    /// A run that has ended ends the catalog: the files not read yet are not
    /// named with its error. Here with three requests in flight, the others held
    /// back until one of them has its answer (D168).
    #[test]
    fn a_cancel_ends_the_catalog() {
        let server = Arc::new(TestServer::start());
        server.faults_any(vec![Fault::Stall; 40]);
        let url = |i: u32| Location::parse(&server.url(&format!("/{i}.las"))).unwrap();
        let inputs: Vec<Location> = (0..40).map(url).collect();
        let sources = Arc::new(quick(64));
        let (seen, cancels) = (Arc::clone(&server), Arc::clone(&sources));
        let canceller = thread::spawn(move || {
            while seen.seen().len() < 3 {
                thread::yield_now();
            }
            cancels.cancel();
        });
        let error = readable(&inputs, &sources).unwrap_err();
        assert!(matches!(error, Error::Cancelled { .. }), "{error}");
        canceller.join().unwrap();
    }

    /// That the files of these numbers were not asked for, since their server
    /// was given up, and that the others were.
    fn assert_given_up(found: &Readable, expected: impl IntoIterator<Item = usize>) {
        let is_given_up = |error: &Error| matches!(error, Error::ServerGivenUp { .. });
        let mut given_up = Vec::new();
        for source in &found.unreadable {
            if is_given_up(&source.error) {
                given_up.push(format!("{}", source.location));
                let error = source.error.to_string();
                assert!(error.contains("was not asked for: "), "{error}");
                assert!(error.contains(&source.location.to_string()), "{error}");
            }
        }
        let given_up: Vec<usize> = given_up
            .iter()
            .map(|l| l.rsplit('/').next().unwrap().trim_end_matches(".las"))
            .map(|name| name.parse().unwrap())
            .collect();
        assert_eq!(given_up, expected.into_iter().collect::<Vec<_>>());
    }

    fn numbered(server: &TestServer, count: usize) -> Vec<Location> {
        (0..count)
            .map(|i| Location::parse(&server.url(&format!("/{i}.las?s=SECRET"))).unwrap())
            .collect()
    }

    /// The attempts of a request that no answer is given for (IO-9).
    const ATTEMPTS: usize = 6;

    /// A server that answers nothing is asked for three files, with their
    /// retries, whatever the number of requests in flight; its other files are
    /// named and not asked for, and those of another server and of this
    /// machine are read (D168). A run ends with the first.
    #[test]
    fn a_silent_server_is_given_up() {
        for ceiling in [1, 2, 64] {
            let (silent, good) = (TestServer::start(), TestServer::start());
            silent.faults_any(vec![Fault::Drop; 200]);
            let dir = Scratch::new();
            let mut inputs = Vec::new();
            for (i, location) in numbered(&silent, 20).into_iter().enumerate() {
                inputs.push(location);
                let name = format!("/good{i}.las");
                good.put(&name, bytes(KEYS));
                inputs.push(Location::parse(&good.url(&name)).unwrap());
            }
            inputs.push(Location::local(dir.copy(KEYS, "a.las")));
            let found = readable(&inputs, &quick(ceiling)).unwrap();
            assert_eq!(read(&found).len(), 21, "{ceiling}");
            assert_eq!(found.unreadable.len(), 20);
            assert_given_up(&found, 3..20);
            assert_eq!(silent.seen().len(), 3 * ATTEMPTS, "{ceiling}");
            assert_eq!(good.seen().len(), 20);
            for (_, error) in unreadable(&found) {
                assert!(!error.contains("SECRET"), "{error}");
            }
            let error = Catalog::build(&inputs, &quick(ceiling)).unwrap_err();
            assert_eq!(error.failure(), Some(Failure::ConnectionLost), "{error}");
        }
    }

    /// Files of a server when this machine has no descriptor for a connection.
    #[cfg(unix)]
    pub(super) fn without_descriptors() -> Vec<lasrust_io::Unreadable> {
        let urls = (0..6).map(|i| format!("http://127.0.0.1:{CLOSED_PORT}/{i}.las"));
        let urls: Vec<Location> = urls.map(|url| Location::parse(&url).unwrap()).collect();
        let found = readable(&urls, &quick(64)).unwrap();
        assert_eq!(found.unreadable.len(), 6);
        found.unreadable
    }

    /// What is no answer: no connection, a name that is not resolved, a proxy
    /// that opens no tunnel, a certificate that is not trusted, and a server
    /// that says nothing in time.
    #[test]
    fn what_no_answer_is() {
        let tls = TestServer::start_tls();
        let silent = TestServer::start_silent();
        // Without retries: Windows takes its time to say that a connection is
        // refused.
        let once = |env: Environment, timeout: Duration| {
            let mut settings = HttpSettings::default();
            settings.scheduler.retries = 0;
            settings.headers_timeout = timeout;
            ByteSources::new(settings, env)
        };
        let long = Duration::from_secs(30);
        let direct = || once(Environment::default(), long);
        let impatient = once(Environment::default(), Duration::from_millis(20));
        let refusing = TestServer::start();
        refusing.faults_any(vec![Fault::Status(403); 200]);
        let proxy = refusing.url("");
        let by_proxy = once(
            Environment::from_pairs([("https_proxy", proxy.as_str())]),
            long,
        );
        for (root, sources, part) in [
            (
                format!("http://127.0.0.1:{CLOSED_PORT}"),
                direct(),
                "refused",
            ),
            ("http://no.invalid".into(), direct(), ""),
            ("https://h.example".into(), by_proxy, "the proxy refused"),
            (tls.url(""), direct(), "TLS: "),
            (silent.url(""), impatient, "in time"),
        ] {
            let urls = (0..5).map(|i| Location::parse(&format!("{root}/{i}.las")).unwrap());
            let found = readable(&urls.collect::<Vec<_>>(), &sources).unwrap();
            assert_eq!(found.unreadable.len(), 5, "{root}");
            assert_given_up(&found, 3..5);
            let error = found.unreadable[0].error.to_string();
            assert!(error.contains(part), "{error}");
        }
    }

    /// A server that answers is asked for every file, when what it says is
    /// not retried: a refusal, and a redirect that
    /// cannot be followed or that leads to a server that answers.
    #[test]
    fn a_server_that_answers_is_not_given_up() {
        let store = TestServer::start();
        for fault in [
            Fault::Status(403),
            Fault::Status(416),
            Fault::Status(401),
            Fault::Redirect(302, "http://[".into()),
            Fault::Redirect(302, store.url("/gone.las")),
        ] {
            let server = TestServer::start();
            for i in 0..8 {
                server.put(&format!("/{i}.las"), bytes(KEYS));
            }
            server.faults_any(vec![fault.clone(); 100]);
            let mut settings = HttpSettings::default();
            settings.scheduler.retries = 0;
            let sources = ByteSources::new(settings, Environment::default());
            let found = readable(&numbered(&server, 8), &sources).unwrap();
            assert_eq!(found.unreadable.len(), 8, "{fault:?}");
            assert_given_up(&found, []);
            assert_eq!(server.seen().len(), 8, "{fault:?}");
        }
    }

    /// A server that is overloaded or failing for three files in a row, after the
    /// retries, is given up as one that does not answer (D186), and so is one
    /// that redirects to such a server. Its other files say what happened.
    #[test]
    fn a_failing_server_is_given_up() {
        for (status, ceiling) in [408, 429, 500, 502, 503, 504]
            .into_iter()
            .flat_map(|status| [(status, 1), (status, 64)])
        {
            let (server, archive) = (TestServer::start(), TestServer::start());
            server.faults_any(vec![Fault::Status(status); 100]);
            for i in 0..12 {
                let to = Fault::Redirect(302, server.url(&format!("/{i}.las")));
                archive.faults(&format!("/{i}.las"), vec![to; 10]);
            }
            let inputs = [numbered(&server, 12), numbered(&archive, 12)].concat();
            let found = readable(&inputs, &quick(ceiling)).unwrap();
            assert_eq!(found.unreadable.len(), 24);
            assert_given_up(&found, (3..12).chain(3..12));
            assert_eq!(archive.seen().len(), 3 * ATTEMPTS, "{status}");
            assert_eq!(server.seen().len(), 2 * 3 * ATTEMPTS, "{status}");
            let error = found.unreadable[2].error.to_string();
            assert!(error.contains(&status.to_string()), "{error}");
            let how = "answered with a status that says it is overloaded or failing, such as 503, \
                       for 3 other files in a row";
            let (from, to) = (archive.url(""), server.url(""));
            let expected = format!("{to}/11.las was not asked for: {to} {how}");
            assert_eq!(found.unreadable[11].error.to_string(), expected);
            let expected = format!(
                "{from}/11.las was not asked for: {from}, or a server that it redirects to, {how}"
            );
            assert_eq!(found.unreadable[23].error.to_string(), expected);
        }
    }

    /// A server that begins its answers and does not finish them, after the
    /// retries, is given up as one that does not answer (D187): it stops after the
    /// headers or within the body, or closes the connection. Its other files say
    /// so, and not that it is overloaded. A server that stops is tried once for
    /// each file, for the sake of time: a second is long enough for the headers
    /// on a busy machine.
    #[test]
    fn a_server_that_finishes_no_answer_is_given_up() {
        thread::scope(|scope| {
            for fault in [
                Fault::StallBody(0),
                Fault::StallBody(100),
                Fault::Truncate(100),
            ] {
                for ceiling in [1, 64] {
                    let fault = fault.clone();
                    scope.spawn(move || finishes_no_answer(&fault, ceiling));
                }
            }
        });
    }

    fn finishes_no_answer(fault: &Fault, ceiling: usize) {
        let stops = matches!(fault, Fault::StallBody(_));
        let retries = if stops { 0 } else { 1 };
        let server = TestServer::start();
        for i in 0..12 {
            server.put(&format!("/{i}.las"), bytes(KEYS));
        }
        server.faults_any(vec![fault.clone(); 100]);
        let mut settings = HttpSettings::default();
        settings.scheduler.retries = retries;
        settings.scheduler.backoff = Duration::from_millis(1);
        settings.scheduler.ceiling = ceiling;
        settings.scheduler.initial_limit = settings.scheduler.initial_limit.min(ceiling);
        if stops {
            settings.read_timeout = Duration::from_secs(1);
        }
        let sources = ByteSources::new(settings, Environment::default());
        let found = readable(&numbered(&server, 12), &sources).unwrap();
        assert_eq!(found.unreadable.len(), 12);
        assert_given_up(&found, 3..12);
        assert_eq!(server.seen().len(), 3 * (1 + retries as usize), "{fault:?}");
        let root = server.url("");
        let expected = format!(
            "{root}/11.las was not asked for: {root} did not finish its answer for 3 other \
                 files in a row"
        );
        assert_eq!(found.unreadable[11].error.to_string(), expected);
    }

    /// The kinds of failure count together, in one row (D186, D187); an answer that
    /// says something of a file ends it, and a file that is read ends all rows.
    #[test]
    fn overload_silence_and_answers_in_a_row() {
        let busy = || vec![Fault::Status(503); 10];
        let silent = || vec![Fault::Drop; 10];
        for ceiling in [1, 64] {
            let server = TestServer::start();
            for (i, faults) in [busy(), silent(), busy()].into_iter().enumerate() {
                server.faults(&format!("/{i}.las"), faults);
            }
            let found = readable(&numbered(&server, 8), &quick(ceiling)).unwrap();
            assert_given_up(&found, 3..8);
            assert_eq!(server.seen().len(), 3 * ATTEMPTS);
            let error = found.unreadable[7].error.to_string();
            let how = "did not answer, or answered with a status that says it is overloaded or \
                       failing, such as 503, for 3 other files in a row";
            assert!(error.ends_with(how), "{error}");

            let server = TestServer::start();
            let cut = || vec![Fault::Truncate(100); 10];
            for (i, faults) in [cut(), busy(), silent()].into_iter().enumerate() {
                server.put(&format!("/{i}.las"), bytes(KEYS));
                server.faults(&format!("/{i}.las"), faults);
            }
            let found = readable(&numbered(&server, 8), &quick(ceiling)).unwrap();
            assert_given_up(&found, 3..8);
            assert_eq!(server.seen().len(), 3 * ATTEMPTS);
            let error = found.unreadable[7].error.to_string();
            let how = "did not answer, or did not finish its answer, or answered with a status \
                       that says it is overloaded or failing, such as 503, for 3 other files in a \
                       row";
            assert!(error.ends_with(how), "{error}");

            // 404, 410, 403 and a damaged file, each after two that say nothing.
            let server = TestServer::start();
            for i in 0..20 {
                let faults = match i {
                    2 => vec![Fault::Status(404)],
                    5 => vec![Fault::Status(410)],
                    8 => vec![Fault::Status(403)],
                    11 => {
                        server.put("/11.las", "LASF, cut short");
                        continue;
                    }
                    _ if i % 2 == 0 => silent(),
                    _ => busy(),
                };
                server.faults(&format!("/{i}.las"), faults);
            }
            let found = readable(&numbered(&server, 20), &quick(ceiling)).unwrap();
            assert_given_up(&found, 15..20);
            assert_eq!(server.seen().len(), 4 + 11 * ATTEMPTS);

            let server = TestServer::start();
            server.put("/2.las", bytes(KEYS));
            for i in (0..12).filter(|&i| i != 2) {
                server.faults(&format!("/{i}.las"), busy());
            }
            let found = readable(&numbered(&server, 12), &quick(ceiling)).unwrap();
            assert_eq!(read(&found).len(), 1);
            assert_given_up(&found, []);
            assert_eq!(server.seen().len(), 1 + 11 * ATTEMPTS);
        }
    }

    /// An archive that redirects its files to a server that does not answer is
    /// given up as one that does not (D170), however far the redirects go: a
    /// redirect frees none of the files that wait. The files of that server that
    /// are inputs themselves are counted apart.
    #[test]
    fn a_redirect_to_a_silent_server_counts() {
        for (ceiling, hops) in [(1, 1), (64, 1), (64, 2)] {
            let (archive, store) = (TestServer::start(), TestServer::start());
            store.faults_any(vec![Fault::Drop; 300]);
            for i in 0..12 {
                let name = format!("/{i}.las");
                let mut to = store.url(&format!("{name}?s=SECRET"));
                if hops == 2 {
                    let through = format!("/moved{name}");
                    archive.faults(&through, vec![Fault::Redirect(302, to); 10]);
                    to = through;
                }
                archive.faults(&name, vec![Fault::Redirect(302, to); 10]);
            }
            let mut inputs = numbered(&archive, 12);
            inputs.extend(numbered(&store, 5));
            let found = readable(&inputs, &quick(ceiling)).unwrap();
            assert_eq!(found.unreadable.len(), 17);
            assert_given_up(&found, (3..12).chain(3..5));
            assert_eq!(archive.seen().len(), 3 * ATTEMPTS * hops, "{ceiling}");
            assert_eq!(store.seen().len(), 2 * 3 * ATTEMPTS, "{ceiling}");
            let (from, to) = (archive.url(""), store.url(""));
            let last = |i: usize| found.unreadable[i].error.to_string();
            let expected = format!(
                "{from}/11.las was not asked for: {from}, or a server that it redirects to, did \
                 not answer for 3 other files in a row"
            );
            assert_eq!(last(11), expected);
            let expected = format!(
                "{to}/4.las was not asked for: {to} did not answer for 3 other files in a row"
            );
            assert_eq!(last(16), expected);
            let shown = unreadable(&found);
            assert!(shown.iter().all(|(_, error)| !error.contains("SECRET")));
        }
    }

    /// Some files are elsewhere: one that is read, or that is refused where
    /// the redirect leads, frees the others and breaks the row (D170); the
    /// silence of the archive itself and that of a redirect count together.
    #[test]
    fn a_redirect_in_a_row() {
        let (archive, store) = (TestServer::start(), TestServer::start());
        let away = |path: &str| {
            let to = Fault::Redirect(302, store.url(path));
            archive.faults(path, vec![to; 10]);
        };
        let silent = |path: &str| {
            away(path);
            store.faults(path, vec![Fault::Drop; 10]);
        };
        // 2 is not there; 3 to 5 make a row, 4 without a redirect.
        for path in ["/0.las", "/1.las", "/3.las", "/5.las"] {
            silent(path);
        }
        away("/2.las");
        archive.faults("/4.las", vec![Fault::Drop; 10]);
        let found = readable(&numbered(&archive, 9), &quick(1)).unwrap();
        assert_eq!(found.unreadable.len(), 9);
        assert_given_up(&found, 6..9);
        // What the last attempt met is what is said: here the archive itself.
        let archive = TestServer::start();
        for i in 0..4 {
            let name = format!("/{i}.las");
            let mut faults = vec![Fault::Redirect(302, store.url("/0.las"))];
            faults.extend(vec![Fault::Drop; 10]);
            archive.faults(&name, faults);
        }
        store.faults("/0.las", vec![Fault::Drop; 10]);
        let found = readable(&numbered(&archive, 4), &quick(1)).unwrap();
        assert_given_up(&found, 3..4);
        let error = found.unreadable[3].error.to_string();
        assert!(!error.contains("redirects"), "{error}");
        // One that is read shows that the archive gives files.
        let (archive, store) = (TestServer::start(), TestServer::start());
        store.put("/0.las", bytes(KEYS));
        store.faults_any(vec![Fault::Pass]);
        for i in 0..9 {
            let name = format!("/{i}.las");
            archive.faults(&name, vec![Fault::Redirect(302, store.url(&name)); 10]);
            if i > 0 {
                store.faults(&name, vec![Fault::Drop; 10]);
            }
        }
        let found = readable(&numbered(&archive, 9), &quick(1)).unwrap();
        assert_eq!(read(&found).len(), 1);
        assert_given_up(&found, []);
    }

    /// A file cut short that a VPC lists is refused each time it is read in a
    /// run, also when its first bytes are kept for another reader and it makes
    /// no request of its own (IO-1, IO-11); the other is read.
    #[test]
    fn a_file_cut_short_is_refused_each_time() {
        let server = TestServer::start();
        let bytes = bytes("synthetic/pdrf6/dataset.las");
        server.put("/v/cut.las", bytes[..bytes.len() - 1000].to_vec());
        server.put("/v/whole.las", bytes);
        let features = ["cut.las", "whole.las"].map(|name| feature(name, json!({})));
        server.put("/v/a.vpc", collection(&features));
        let vpc = [Location::parse(&server.url("/v/a.vpc")).unwrap()];
        let cut = Location::parse(&server.url("/v/cut.las")).unwrap();
        for kept in [false, true] {
            let sources = quick(64);
            if kept {
                let other = sources.open(&cut).unwrap();
                other.read_metadata(0..64 << 10).unwrap();
            }
            for _ in 0..2 {
                let found = readable(&vpc, &sources).unwrap();
                assert_eq!(read(&found), ["whole.las"], "{kept}");
                assert_unreadable(&found, &[("cut.las", "the file holds")]);
            }
        }
    }

    /// The same location twice: a URL is compared before it is asked for, so
    /// that it ends the catalog whether it is there or not; a local file that is
    /// not there is no file, and is named as often as it is given.
    #[test]
    fn what_is_not_there_twice() {
        let server = TestServer::start();
        let dir = Scratch::new();
        let good = Location::local(dir.copy(KEYS, "a.las"));
        let gone = Location::local(dir.0.join("gone.las"));
        let found = readable(&[gone.clone(), gone, good.clone()], &sources()).unwrap();
        assert_eq!(read(&found), ["a.las"]);
        let error = "cannot open";
        assert_unreadable(&found, &[("gone.las", error), ("gone.las", error)]);
        let gone = Location::parse(&server.url("/gone.las")).unwrap();
        let error = readable(&[gone.clone(), gone, good], &sources()).unwrap_err();
        assert!(matches!(error, Error::SameFile { .. }), "{error}");
        assert!(server.seen().is_empty());
    }

    /// What is no HTTP is an answer too, and so is a refusal that ends a run.
    #[test]
    fn an_answer_that_is_no_http() {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&asked);
        // It ends with the process, however many files are asked for.
        thread::spawn(move || {
            for stream in listener.incoming() {
                count.fetch_add(1, Ordering::Relaxed);
                let mut stream = stream.unwrap();
                let mut request = [0; 4096];
                let _ = stream.read(&mut request).unwrap();
                stream.write_all(b"220 ready for new user\r\n\r\n").unwrap();
            }
        });
        let inputs: Vec<Location> = (0..5)
            .map(|i| Location::parse(&format!("http://127.0.0.1:{port}/{i}.las")).unwrap())
            .collect();
        let found = readable(&inputs, &quick(1)).unwrap();
        assert_eq!(asked.load(Ordering::Relaxed), 5);
        let error = "is not valid HTTP";
        let expected = ["0.las", "1.las", "2.las", "3.las", "4.las"].map(|name| (name, error));
        assert_unreadable(&found, &expected);
        assert!(found.unreadable.iter().all(|u| u.error.concerns_run()));
    }

    /// One file read, among the first three, and every other is asked for. The
    /// VPC that lists them is no such file, though the same server gave it
    /// (D180).
    #[test]
    fn a_server_that_gave_a_file_is_not_given_up() {
        for ceiling in [1, 64] {
            let server = TestServer::start();
            server.put("/2.las", bytes(KEYS));
            let locations = numbered(&server, 9);
            for i in (0..9).filter(|&i| i != 2) {
                server.faults(&format!("/{i}.las"), vec![Fault::Drop; 100]);
            }
            let found = readable(&locations, &quick(ceiling)).unwrap();
            assert_eq!(read(&found).len(), 1);
            assert_eq!(found.unreadable.len(), 8);
            assert_given_up(&found, []);
            assert_eq!(server.seen().len(), 1 + 8 * ATTEMPTS);

            let features: Vec<Value> = (3..9)
                .map(|i| feature(&format!("{i}.las"), json!({})))
                .collect();
            server.put("/a.vpc", collection(&features));
            let before = server.seen().len();
            let vpc = [Location::parse(&server.url("/a.vpc")).unwrap()];
            let found = readable(&vpc, &quick(ceiling)).unwrap();
            assert_given_up(&found, 6..9);
            assert_eq!(server.seen().len() - before, 1 + 3 * ATTEMPTS);
        }
    }

    /// One after the other, the server answers for the first file and then for
    /// none: three in a row, and the rest is not asked for.
    #[test]
    fn a_server_that_stops_answering_is_given_up() {
        let server = TestServer::start();
        for i in 1..9 {
            server.faults(&format!("/{i}.las"), vec![Fault::Drop; 100]);
        }
        let found = readable(&numbered(&server, 9), &quick(1)).unwrap();
        assert_eq!(found.unreadable.len(), 9);
        assert_given_up(&found, 4..9);
        assert_eq!(server.seen().len(), 1 + 3 * ATTEMPTS);
    }

    /// A server that answers once and then no more is given up after three more
    /// files, and which files are asked for does not depend on how many are at
    /// once: a good one behind them is not.
    #[test]
    fn a_server_that_answers_once_is_given_up_as_soon() {
        for ceiling in [1, 2, 64] {
            let server = TestServer::start();
            for i in 1..40 {
                server.faults(&format!("/{i}.las"), vec![Fault::Drop; 100]);
            }
            server.put("/9.las", bytes(KEYS));
            server.faults("/9.las", [Fault::Pass]);
            let found = readable(&numbered(&server, 40), &quick(ceiling)).unwrap();
            assert_given_up(&found, 4..40);
            assert_eq!(server.seen().len(), 1 + 3 * ATTEMPTS, "{ceiling}");
        }
    }

    /// A sign-in page in place of a file is an answer of the server, though it
    /// ends a run (D172): the files are asked for one and all, once each, until
    /// three in a row get no answer.
    #[test]
    fn a_sign_in_page_is_an_answer() {
        for ceiling in [1, 64] {
            let server = TestServer::start();
            for i in 0..12 {
                let path = format!("/{i}.las");
                if i % 3 == 0 && i < 7 {
                    server.put(&path, "<html>Sign in</html>");
                } else {
                    server.faults(&path, vec![Fault::Drop; 10]);
                }
            }
            let found = readable(&numbered(&server, 12), &quick(ceiling)).unwrap();
            assert!(unreadable(&found)[6].1.contains("sign-in page"));
            assert_given_up(&found, 10..12);
            assert_eq!(server.seen().len(), 3 + 7 * ATTEMPTS);
        }
    }

    /// The buckets of an S3 endpoint are counted apart (D181): one that gets no
    /// answer keeps no file of another from being read.
    #[test]
    fn a_silent_bucket_hides_no_other() {
        for ceiling in [1, 64] {
            let server = TestServer::start();
            let mut inputs = Vec::new();
            for (bucket, i) in ["silent", "sound", "dead"]
                .into_iter()
                .flat_map(|bucket| (0..5).map(move |i| (bucket, i)))
            {
                let path = format!("/{bucket}/{i}.las");
                if bucket == "sound" {
                    server.put(&path, bytes(KEYS));
                } else {
                    server.faults(&path, vec![Fault::Drop; 10]);
                }
                inputs.push(Location::parse(&format!("s3:/{path}")).unwrap());
            }
            let found = readable(&inputs, &quick_s3(&server, ceiling)).unwrap();
            assert_eq!(read(&found).len(), 5);
            assert_given_up(&found, [3, 4, 3, 4]);
            // Each bucket costs its own three files.
            assert_eq!(server.seen().len(), 2 * 3 * ATTEMPTS + 5);
        }
    }

    /// A server that gives a VPC and none of the files it lists is given up
    /// (D180): over HTTP, by a redirect to one that does not answer, and on S3.
    #[test]
    fn a_vpc_is_no_file_of_its_server() {
        for (on_s3, redirects) in [(false, false), (false, true), (true, false)] {
            let (server, store) = (TestServer::start(), TestServer::start());
            store.faults_any(vec![Fault::Drop; 200]);
            let features: Vec<Value> = (0..12)
                .map(|i| feature(&format!("{i}.las"), json!({})))
                .collect();
            server.put("/bucket/a.vpc", collection(&features));
            for i in 0..12 {
                let fault = if redirects {
                    Fault::Redirect(302, store.url(&format!("/{i}.las")))
                } else {
                    Fault::Drop
                };
                server.faults(&format!("/bucket/{i}.las"), vec![fault; 10]);
            }
            let (vpc, sources) = if on_s3 {
                ("s3://bucket/a.vpc".to_owned(), quick_s3(&server, 64))
            } else {
                (server.url("/bucket/a.vpc"), quick(64))
            };
            let found = readable(&[Location::parse(&vpc).unwrap()], &sources).unwrap();
            assert_given_up(&found, 3..12);
            assert_eq!(server.seen().len(), 1 + 3 * ATTEMPTS);
        }
    }

    /// Files that are refused before anything is asked for, as those of a
    /// directory bucket of S3 are, are each named with the refusal, however
    /// many there are, whether the headers are read one after the other or at
    /// once.
    #[test]
    fn files_refused_without_a_request_are_not_counted() {
        for ceiling in [1, 64] {
            let refusing = TestServer::start();
            refusing.faults_any(vec![Fault::Status(403); 200]);
            // The hosts of AWS, through a proxy that opens no tunnel.
            let proxy = refusing.url("");
            let env = Environment::from_pairs([
                ("AWS_ACCESS_KEY_ID", "ID"),
                ("AWS_SECRET_ACCESS_KEY", "s"),
                ("AWS_REGION", "us-east-1"),
                ("https_proxy", &proxy),
            ]);
            let mut settings = HttpSettings::default();
            settings.scheduler.retries = 0;
            settings.scheduler.ceiling = ceiling;
            settings.scheduler.initial_limit = settings.scheduler.initial_limit.min(ceiling);
            let inputs: Vec<Location> = (0..10)
                .map(|i| match i % 2 {
                    0 => format!("s3://b--use1-az4--x-s3/{i}.las"),
                    _ => format!("s3://bucket/{i}.las"),
                })
                .map(|text| Location::parse(&text).unwrap())
                .collect();
            let found = readable(&inputs, &ByteSources::new(settings, env)).unwrap();
            assert_eq!(found.unreadable.len(), 10);
            for (_, error) in unreadable(&found).iter().step_by(2) {
                assert!(error.contains("directory bucket"), "{error}");
            }
            assert_given_up(&found, [7, 9]);
        }
    }

    /// The bucket of an S3 location is its server. A refusal that makes
    /// lasrust ask again, for the region that it names, is no answer when the
    /// request after it gets none, as a redirect is not.
    #[test]
    fn a_silent_s3_endpoint_is_given_up() {
        for refuses in [false, true] {
            silent_s3_endpoint(refuses);
        }
    }

    fn silent_s3_endpoint(refuses: bool) {
        let server = TestServer::start();
        if refuses {
            let other = Fault::Refuse {
                status: 400,
                headers: vec![("x-amz-bucket-region".into(), "eu-west-3".into())],
                body: String::new(),
            };
            server.faults("/bucket/0.las", [other, Fault::Drop]);
        }
        server.faults_any(vec![Fault::Drop; 100]);
        let mut settings = HttpSettings::default();
        settings.scheduler.backoff = Duration::from_millis(1);
        if refuses {
            settings.scheduler.retries = 0;
            // One after the other: only the first is refused, before the
            // region of the bucket is known.
            settings.scheduler.ceiling = 1;
            settings.scheduler.initial_limit = 1;
        }
        let endpoint = server.url("");
        let env = Environment::from_pairs([
            ("AWS_ACCESS_KEY_ID", "ID"),
            ("AWS_SECRET_ACCESS_KEY", "s"),
            ("AWS_ENDPOINT_URL", &endpoint),
            // A region that is given stands, whatever a bucket says.
            ("AWS_REGION", if refuses { "" } else { "us-east-1" }),
        ]);
        let inputs: Vec<Location> = (0..6)
            .map(|i| Location::parse(&format!("s3://bucket/{i}.las")).unwrap())
            .collect();
        let found = readable(&inputs, &ByteSources::new(settings, env)).unwrap();
        assert_given_up(&found, 3..6);
        let requests = if refuses { 2 + 1 + 1 } else { 3 * ATTEMPTS };
        assert_eq!(server.seen().len(), requests);
        let (_, error) = &unreadable(&found)[5];
        let expected = "s3://bucket/5.las was not asked for: s3://bucket did not answer for 3 \
                        other files in a row";
        assert_eq!(error, expected);
    }

    /// A refusal of S3 is an answer, also one of the credentials: each file is
    /// asked for and named, however many there are (D150).
    #[test]
    fn a_refusal_of_the_credentials_gives_no_bucket_up() {
        let codes = [
            (403, "InvalidAccessKeyId"),
            (400, "ExpiredToken"),
            (403, "SignatureDoesNotMatch"),
        ];
        for (status, code) in codes {
            for ceiling in [1, 64] {
                let server = TestServer::start();
                let refuse = Fault::Refuse {
                    status,
                    headers: Vec::new(),
                    body: format!("<Error><Code>{code}</Code></Error>"),
                };
                server.faults_any(vec![refuse; 100]);
                let inputs = [0, 1, 2, 3, 4, 5, 6, 7]
                    .map(|i| Location::parse(&format!("s3://bucket/{i}.las")).unwrap());
                let found = readable(&inputs, &quick_s3(&server, ceiling)).unwrap();
                assert_eq!(found.unreadable.len(), 8);
                for (_, error) in unreadable(&found) {
                    assert!(error.contains(code), "{error}");
                }
                assert_eq!(server.seen().len(), 8, "{code}, {ceiling}");
            }
        }
    }

    /// The files of a VPC that says all of them are read at once with those of
    /// which it says too little, each with one request; that a redirect
    /// answered for the VPC is said of a file that is not there.
    #[test]
    fn a_remote_vpc() {
        let server = TestServer::start();
        server.put("/0.las", bytes(KEYS));
        server.put("/2.las", bytes(KEYS));
        let features = [
            feature("0.las", json!({})),
            feature("1.las", json!({})),
            feature("2.las", json!({"pc:count": null})),
            feature("3.las", json!({"pc:count": null})),
        ];
        server.put("/moved.vpc", collection(&features));
        server.faults("/a.vpc", [Fault::Redirect(302, "/moved.vpc".into())]);
        let vpc = [Location::parse(&server.url("/a.vpc")).unwrap()];
        let found = readable(&vpc, &quick(64)).unwrap();
        assert_eq!(read(&found), ["0.las", "2.las"]);
        let part = "a.vpc, which lists it, was redirected";
        assert_unreadable(&found, &[("1.las", part), ("3.las", part)]);
        assert_eq!(server.seen().len(), 2 + 4);
        // The VPC itself is no source.
        let gone = [Location::parse(&server.url("/gone.vpc")).unwrap()];
        assert!(readable(&gone, &quick(64)).unwrap_err().is_not_found());
    }
}
