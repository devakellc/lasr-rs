//! `write_vpc` in whole runs (ST-43).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};

/// A directory of a test, removed when it is dropped, in which the program runs.
struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn data(name: &str) -> PathBuf {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/data");
    data.join(name)
}

const UTM: &str = "synthetic/pdrf6/dataset.las";

impl Dir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("lasrust-write-vpc-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    /// Copies a file of the test data.
    fn put(&self, of: &str, to: &str) {
        let to = self.0.join(to);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(data(of), to).unwrap();
    }

    /// The result, or what the program said when it failed; and the warnings.
    fn run(&self, files: &[&str], stages: &Value) -> (Result<Value, String>, String) {
        let mut all = vec![
            json!({"algoname": "build_catalog", "files": files}),
            json!({"algoname": "reader"}),
        ];
        all.extend(stages.as_array().unwrap().iter().cloned());
        fs::write(self.0.join("p.json"), json!({"pipeline": all}).to_string()).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_lasrust"));
        command.current_dir(&self.0).args(["run", "p.json"]);
        command.args(["--no-progress", "--threads", "2"]);
        let output = command.output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        let (out, told) = (text(output.stdout), text(output.stderr));
        match output.status.code() {
            Some(0) => (Ok(serde_json::from_str(&out).unwrap()), told),
            _ => (Err(told.clone()), told),
        }
    }

    /// The items of a list.
    fn items(&self, name: &str) -> Vec<Value> {
        let text = fs::read(self.0.join(name)).unwrap();
        let whole: Value = serde_json::from_slice(&text).unwrap();
        assert_eq!(whole["type"], "FeatureCollection");
        whole["features"].as_array().unwrap().clone()
    }

    /// The number of points of a run over these files, which warns of nothing.
    fn count(&self, files: &[&str]) -> Value {
        let (result, told) = self.run(files, &json!([{"algoname": "summarise"}]));
        assert_eq!(told, "");
        result.unwrap()[0]["summary"]["npoints"].clone()
    }
}

fn write(output: &str) -> Value {
    json!({"algoname": "write_vpc", "output": output})
}

/// The list has what lasrust and others read in it, and a run over it gives what one over
/// the files does.
#[test]
fn a_list_of_files() {
    let dir = Dir::new();
    dir.put(UTM, "tiles/west 1.las");
    dir.put("synthetic/pdrf6/dataset.copc.laz", "tiles/east.copc.laz");
    let files = ["tiles/west 1.las", "tiles/east.copc.laz"];
    let (result, told) = dir.run(&files, &json!([write("lists/new/all.vpc")]));
    assert_eq!(told, "");
    assert_eq!(
        result.unwrap(),
        json!([{"write_vpc": ["lists/new/all.vpc"]}])
    );

    let items = dir.items("lists/new/all.vpc");
    let of = |key: &str| -> Vec<&Value> { items.iter().map(|item| &item[key]).collect() };
    assert_eq!(of("id"), ["west 1", "east"]);
    for (item, href) in items.iter().zip(["west 1.las", "east.copc.laz"]) {
        assert_eq!(item["type"], "Feature");
        assert_eq!(item["stac_version"], "1.0.0");
        let href = format!("./../../tiles/{href}");
        assert_eq!(
            item["assets"],
            json!({"data": {"href": href, "roles": ["data"]}})
        );
        let properties = &item["properties"];
        assert_eq!(properties["pc:count"], 3002);
        assert_eq!(properties["proj:epsg"], 26917);
        assert!(
            properties["proj:wkt2"]
                .as_str()
                .unwrap()
                .contains("UTM zone 17N")
        );
        assert_eq!(properties["proj:bbox"].as_array().unwrap().len(), 6);
        // Near the places that PROJ gives.
        let at = |value: &Value, is: f64| (value.as_f64().unwrap() - is).abs() < 5e-5;
        let bbox = item["bbox"].as_array().unwrap();
        assert!(
            at(&bbox[0], -80.999_81) && at(&bbox[3], -80.999_44),
            "{bbox:?}"
        );
        assert!(
            at(&bbox[1], 39.749_92) && at(&bbox[4], 39.750_15),
            "{bbox:?}"
        );
        let ring = item["geometry"]["coordinates"][0].as_array().unwrap();
        assert_eq!((ring.len(), &ring[0]), (5, &ring[4]));
        for place in ring {
            let within = |axis: usize| {
                let of = |v: &Value| v.as_f64().unwrap();
                (of(&bbox[axis])..=of(&bbox[axis + 3])).contains(&of(&place[axis]))
            };
            assert!(within(0) && within(1), "{place}");
        }
    }
    // The octree of COPC is an index.
    let indexed: Vec<_> = (items
        .iter()
        .map(|item| &item["properties"]["index:indexed"]))
    .collect();
    assert_eq!(indexed, [&Value::Null, &json!(true)]);

    assert_eq!(dir.count(&["lists/new/all.vpc"]), 6004);
    // From another place, and so not by the names that the first run was given.
    let full = json!([{"algoname": "write_vpc", "output": "full.vpc", "absolute_path": true}]);
    dir.run(&["lists/new/all.vpc"], &full).0.unwrap();
    for item in dir.items("full.vpc") {
        let href = item["assets"]["data"]["href"].as_str().unwrap();
        assert!(Path::new(href).is_absolute(), "{href}");
    }
    assert_eq!(dir.count(&["full.vpc"]), 6004);
}

/// The list goes by the links of directories, but names a file that is a link itself.
#[cfg(unix)]
#[test]
fn a_list_by_links() {
    let dir = Dir::new();
    dir.put(UTM, "far/away/tiles/a.las");
    let link = |to: &str, at: &str| std::os::unix::fs::symlink(dir.0.join(to), dir.0.join(at));
    link("far/away/tiles", "near").unwrap();
    dir.put("synthetic/pdrf6/dataset.laz", "far/away/b.laz");
    link("far/away/b.laz", "b.laz").unwrap();
    dir.run(&["near/a.las", "b.laz"], &json!([write("near/all.vpc")]))
        .0
        .unwrap();
    let hrefs = |item: &Value| item["assets"]["data"]["href"].clone();
    let hrefs: Vec<_> = dir.items("near/all.vpc").iter().map(hrefs).collect();
    assert_eq!(hrefs, ["./a.las", "./../../../b.laz"]);
    assert_eq!(dir.count(&["far/away/tiles/all.vpc"]), 6004);
}

/// A date that a header or a first point gives, and what is said when it gives none.
#[test]
fn dates() {
    let dir = Dir::new();
    let mut file = fs::read(data(UTM)).unwrap();
    // The 60th day of a year with 29 February.
    file[90..94].copy_from_slice(&[60, 0, 0xe4, 0x07]);
    fs::write(dir.0.join("a.las"), &file).unwrap();
    let date = |use_gpstime: bool, files: &[&str]| {
        let mut stage = write("a.vpc");
        stage["use_gpstime"] = use_gpstime.into();
        let (result, told) = dir.run(files, &json!([stage]));
        result.unwrap();
        let items = dir.items("a.vpc");
        (
            items[0]["properties"]["datetime"]
                .as_str()
                .unwrap()
                .to_owned(),
            told,
        )
    };
    assert_eq!(
        date(false, &["a.las"]),
        ("2020-02-29T00:00:00Z".into(), String::new())
    );

    // The time of the first point, at byte 22 of a record of format 6, is made one of
    // adjusted standard GPS time: 100 days after its 0, on 14 September 2011.
    let first = u32::from_le_bytes(file[96..100].try_into().unwrap()) as usize;
    let time = |file: &mut Vec<u8>, time: f64, is_adjusted: bool| {
        file[first + 22..first + 30].copy_from_slice(&time.to_le_bytes());
        file[6] = file[6] & !1 | u8::from(is_adjusted);
        fs::write(dir.0.join("b.las"), &file).unwrap();
    };
    time(&mut file, 8_640_000.0, true);
    assert_eq!(
        date(true, &["b.las"]),
        ("2011-12-23T00:00:00Z".into(), String::new())
    );
    for (value, is_adjusted, says) in [
        (
            0.0,
            true,
            "1 of 1 files have a first point without a GPS time",
        ),
        (
            8_640_000.0,
            false,
            "1 of 1 files have no adjusted standard GPS times",
        ),
    ] {
        time(&mut file, value, is_adjusted);
        let (date, told) = date(true, &["b.las"]);
        assert_eq!(date, "2020-02-29T00:00:00Z");
        assert!(told.contains(says), "{told}");
    }
}

#[test]
fn each_file_has_its_crs_unless_it_is_set() {
    let dir = Dir::new();
    dir.put(UTM, "a.las");
    let to = json!([
        {"algoname": "transform_crs", "epsg": 32618},
        {"algoname": "write_las", "output": "b.las"},
    ]);
    dir.run(&["a.las"], &to).0.unwrap();
    dir.run(&["a.las", "b.las"], &json!([write("all.vpc")]))
        .0
        .unwrap();
    let items = dir.items("all.vpc");
    let codes: Vec<_> = items
        .iter()
        .map(|item| &item["properties"]["proj:epsg"])
        .collect();
    assert_eq!(codes, [26917, 32618]);
    // Both are at one place, but for the turn of the second box.
    let of = |k: usize, edge: usize| items[k]["bbox"][edge].as_f64().unwrap();
    for edge in [0, 1, 3, 4] {
        assert!((of(0, edge) - of(1, edge)).abs() < 3e-5, "{items:?}");
    }

    // One without a CRS, and that of all.
    dir.put("lasr/nocrs.las", "none.las");
    let refused = dir.run(&["a.las", "none.las"], &json!([write("no.vpc")])).0;
    let refused = refused.unwrap_err();
    assert!(
        refused.contains("none.las: it has no CRS that is known"),
        "{refused}"
    );
    let set = json!([{"algoname": "set_crs", "epsg": 26918}, write("set.vpc")]);
    dir.run(&["a.las", "none.las"], &set).0.unwrap();
    for item in dir.items("set.vpc") {
        assert_eq!(item["properties"]["proj:epsg"], 26918);
    }
}

#[test]
fn refusals() {
    let dir = Dir::new();
    dir.put(UTM, "a.las");
    let ept = data("synthetic/pdrf6/ept/ept.json").display().to_string();
    for (files, stages, says) in [
        (
            [&*ept],
            json!([write("a.vpc")]),
            "a virtual point cloud lists files, and this is an EPT dataset",
        ),
        (
            ["a.las"],
            json!([{"algoname": "transform_crs", "epsg": 26918}, write("a.vpc")]),
            "put it before that stage",
        ),
        (
            ["a.las"],
            json!([{"algoname": "set_crs", "epsg": 26717}, write("a.vpc")]),
            "it needs the places of the files in WGS 84: no way is known from the datum",
        ),
        (
            ["a.las"],
            json!([write("a.json")]),
            "`output` must end with `.vpc`",
        ),
        (
            ["a.las"],
            json!([write("*.vpc")]),
            "`output` can hold no * and no tag",
        ),
        (
            ["a.las"],
            json!([write("")]),
            "`output`, the file to write, is missing",
        ),
    ] {
        let refused = dir.run(&files, &stages).0.unwrap_err();
        assert!(refused.contains(says), "{refused}");
        assert!(!dir.0.join("a.vpc").exists());
    }
}
