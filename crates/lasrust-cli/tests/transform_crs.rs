//! `transform_crs` in whole runs (ST-42).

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

fn data(name: &str) -> String {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/data/synthetic");
    data.join(name).display().to_string()
}

/// 3,002 points in UTM zone 17 north on NAD83.
fn points() -> String {
    data("pdrf6/dataset.las")
}

/// The points of a file: their coordinates, and their intensity and class, in one order
/// whatever that of the file; and the scale of X.
struct Points {
    all: Vec<([f64; 3], [u16; 2])>,
    scale: f64,
}

impl Dir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("lasrust-transform-crs-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    /// The result, or what the program said when it failed; and the warnings.
    fn run(&self, catalog: &Value, stages: &Value) -> (Result<Value, String>, String) {
        let mut first = json!({"algoname": "build_catalog"});
        let more = catalog.as_object().unwrap().clone();
        first.as_object_mut().unwrap().extend(more);
        let mut all = vec![first];
        all.extend(stages.as_array().unwrap().iter().cloned());
        fs::write(self.0.join("p.json"), json!({"pipeline": all}).to_string()).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_lasrust"));
        command.current_dir(&self.0).args(["run", "p.json"]);
        command.args(["--no-progress", "--memory", "256M", "--threads", "3"]);
        let output = command.output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        let (out, told) = (text(output.stdout), text(output.stderr));
        match output.status.code() {
            Some(0) => (Ok(serde_json::from_str(&out).unwrap()), told),
            _ => (Err(told.clone()), told),
        }
    }

    fn points(&self, name: &str) -> Points {
        let file = fs::read(self.0.join(name)).unwrap();
        let f64_at = |at: usize| f64::from_le_bytes(file[at..at + 8].try_into().unwrap());
        let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        let i32_at = |at: usize| i32::from_le_bytes(file[at..at + 4].try_into().unwrap());
        let u16_at = |at: usize| u16::from_le_bytes(file[at..at + 2].try_into().unwrap());
        let count = u64::from_le_bytes(file[247..255].try_into().unwrap()) as usize;
        let of = |record: usize| {
            let at = u32_at(96) + record * usize::from(u16_at(105));
            let axis = |k: usize| {
                f64::from(i32_at(at + 4 * k)) * f64_at(131 + 8 * k) + f64_at(155 + 8 * k)
            };
            (
                [axis(0), axis(1), axis(2)],
                [u16_at(at + 12), u16::from(file[at + 16])],
            )
        };
        let mut all: Vec<_> = (0..count).map(of).collect();
        all.sort_by(|a, b| a.partial_cmp(b).unwrap());
        Points {
            all,
            scale: f64_at(131),
        }
    }
}

/// Points of the file, and where PROJ 9.4.0 has them in EPSG:4326, 3857 and 26918.
type Place = ([f64; 3], [(f64, f64); 3]);
const PLACES: [Place; 5] = [
    (
        [500_016.00, 4_400_003.22, 200.06],
        [
            (-80.999813237393, 39.749936532798),
            (-9_016_857.963937, 4_829_670.000457),
            (-14_177.650713, 4_417_252.478502),
        ],
    ),
    (
        [500_023.74, 4_400_004.65, 200.28],
        [
            (-80.999722890930, 39.749949417192),
            (-9_016_847.906615, 4_829_671.865968),
            (-14_169.806772, 4_417_253.389210),
        ],
    ),
    (
        [500_030.89, 4_400_002.02, 200.51],
        [
            (-80.999639431498, 39.749925720157),
            (-9_016_838.615953, 4_829_668.434912),
            (-14_162.826564, 4_417_250.275555),
        ],
    ),
    (
        [500_038.77, 4_400_007.44, 211.36],
        [
            (-80.999547450609, 39.749974555078),
            (-9_016_828.376687, 4_829_675.505644),
            (-14_154.574052, 4_417_255.170831),
        ],
    ),
    (
        [500_047.99, 4_400_024.63, 201.44],
        [
            (-80.999439827343, 39.750129439816),
            (-9_016_816.396120, 4_829_697.931197),
            (-14_144.188354, 4_417_271.757715),
        ],
    ),
];

fn to(code: u32) -> Value {
    json!({"algoname": "transform_crs", "epsg": code})
}

fn write(name: &str) -> Value {
    json!({"algoname": "write_las", "output": name})
}

/// The files have the points where the way of the coordinates takes them, and the CRS; the
/// chunks change nothing.
#[test]
fn a_file_in_another_crs() {
    let dir = Dir::new();
    let reader = json!({"algoname": "reader"});
    let of = json!({"files": [points()]});
    dir.run(&of, &json!([reader, write("before.las")]))
        .0
        .unwrap();
    let before = dir.points("before.las");
    let targets = [(4326, 1e-8), (3857, before.scale), (26918, before.scale)];
    for (nth, (code, scale)) in targets.into_iter().enumerate() {
        let stages = |name| json!([reader, to(code), write(name), {"algoname": "summarise"}]);
        let (result, told) = dir.run(&of, &stages("whole.las"));
        let result = result.unwrap();
        assert_eq!(result[1]["summary"]["crs"]["epsg"], code, "{result}");
        // The two datums are not quite the same.
        assert_eq!(
            told.contains("are taken for the same"),
            code != 26918,
            "{told}"
        );

        let after = dir.points("whole.las");
        assert_eq!(after.scale, scale);
        assert_eq!(after.all.len(), before.all.len());
        let by = 0.501 * scale;
        for (from, places) in &PLACES {
            let (x, y) = places[nth];
            let of_this = |p: &&([f64; 3], [u16; 2])| {
                let off = [p.0[0] - x, p.0[1] - y, p.0[2] - from[2]].map(f64::abs);
                off[0] <= by && off[1] <= by && off[2] < 1e-9
            };
            assert!(after.all.iter().any(|p| of_this(&p)), "{code}: {from:?}");
        }
        // And all of them back where they were, but for the two roundings.
        let whole = json!({"files": ["whole.las"]});
        let stages_back = json!([reader, to(26917), write("back.las")]);
        dir.run(&whole, &stages_back).0.unwrap();
        let back = dir.points("back.las").all;
        assert_eq!(back.len(), before.all.len());
        for (point, was) in &before.all {
            let near = |p: &&([f64; 3], [u16; 2])| {
                let off = [0, 1, 2].map(|k| (p.0[k] - point[k]).abs());
                p.1 == *was && off[0] < 0.016 && off[1] < 0.016 && off[2] < 1e-9
            };
            assert!(back.iter().any(|p| near(&p)), "{code}: {point:?}");
        }

        let chunks = json!({"files": [points()], "chunk": 9, "buffer": 2});
        dir.run(&chunks, &stages("chunks.las")).0.unwrap();
        assert_eq!(dir.points("chunks.las").all, after.all);
        // What a second run reads in the file.
        let again = json!({"files": ["whole.las"]});
        let result = dir
            .run(&again, &json!([reader, {"algoname": "summarise"}]))
            .0;
        assert_eq!(result.unwrap()[0]["summary"]["crs"]["epsg"], code);
    }
}

/// A raster and a triangulation of points that were taken to another CRS are those of a
/// second run over the file that has them, for a run of one chunk; several are refused, but
/// not where the points have the CRS already.
#[test]
fn a_raster_in_another_crs() {
    let dir = Dir::new();
    let reader = json!({"algoname": "reader"});
    let of = json!({"files": [points()]});
    let rasters = |name: &str| {
        [
            json!({"algoname": "rasterize", "res": 5, "window": 5, "method": ["max", "count"],
                "output": format!("{name}.tif")}),
            json!({"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z", "uid": "t"}),
            json!({"algoname": "rasterize", "res": 2, "connect": "t",
                "output": format!("{name}_t.tif")}),
            json!({"algoname": "summarise"}),
        ]
    };
    let with = |stages: &[Value], rasters: &[Value]| -> Value {
        stages.iter().chain(rasters).cloned().collect()
    };
    let there = [reader.clone(), to(26918), write("there.las")];
    let result = dir.run(&of, &with(&there, &rasters("one"))).0.unwrap();
    let second = json!({"files": ["there.las"]});
    let from_file = dir.run(
        &second,
        &with(std::slice::from_ref(&reader), &rasters("two")),
    );
    let summary = |result: &Value| result.as_array().unwrap().last().unwrap()["summary"].clone();
    let (one, two) = (summary(&result), summary(&from_file.0.unwrap()));
    assert_eq!(
        (&one["npoints"], &one["crs"]),
        (&two["npoints"], &two["crs"])
    );
    let cells = |name: &str| fs::read(dir.0.join(name)).unwrap();
    let (one, two) = (cells("one.tif"), cells("two.tif"));
    assert!(!one.is_empty() && one == two, "{} {}", one.len(), two.len());
    let (one, two) = (cells("one_t.tif"), cells("two_t.tif"));
    assert!(!one.is_empty() && one == two, "{} {}", one.len(), two.len());

    let chunks = json!({"files": [points()], "chunk": 9});
    let raster = &rasters("several")[..1];
    let refused = dir.run(&chunks, &with(&there, raster)).0.unwrap_err();
    assert!(
        refused.contains(
            "stage 5, 'rasterize': stage 3, 'transform_crs' moves the points, after which a \
             stage that makes or reads a raster runs over one chunk alone"
        ),
        "{refused}"
    );
    let same = [reader, to(26917)];
    dir.run(&chunks, &with(&same, raster)).0.unwrap();
}

/// A circle that is read, and a stage with a buffer after another CRS: its neighbours
/// beyond the circle are read too, however long a metre is there.
#[test]
fn the_buffer_of_a_circle_in_another_crs() {
    let dir = Dir::new();
    let reader = json!({"algoname": "reader"});
    let files = json!({"files": [points()]});
    dir.run(&files, &json!([reader, write("before.las")]))
        .0
        .unwrap();
    let before = dir.points("before.las").all;
    // A metre of Mercator is shorter there. And the same points taken for feet: what is a
    // metre in the other CRS is more than three of them.
    for (from, code, near, n) in [(26917, 3857, 3.0, 10), (2264, 32119, 1.2, 8)] {
        let from = json!({"algoname": "set_crs", "epsg": from});
        let ends = |k: usize| {
            let all = || before.iter().map(|p| p.0[k]);
            let low = all().fold(f64::INFINITY, f64::min);
            f64::midpoint(low, all().fold(f64::NEG_INFINITY, f64::max))
        };
        let circle = json!({"algoname": "reader", "xcenter": [ends(0)], "ycenter": [ends(1)],
            "radius": [6]});
        let stages = |reader: &Value, name: &str| {
            json!([reader, from, to(code),
                {"algoname": "classify_with_ipf", "radius": near, "n": n, "class": 18},
                write(name)])
        };
        dir.run(&files, &stages(&reader, "all.las")).0.unwrap();
        dir.run(&files, &stages(&circle, "circle.las")).0.unwrap();
        let (all, part) = (dir.points("all.las").all, dir.points("circle.las").all);
        let noise = part.iter().filter(|p| p.1[1] == 18).count();
        assert!(
            noise > 5 && noise < part.len() / 2,
            "{noise} of {}",
            part.len()
        );
        for point in &part {
            // The offsets are those of the box of the sources, the same in both.
            assert!(all.contains(point), "{point:?}");
        }
    }
}

#[test]
fn what_cannot_be_taken_to_a_crs() {
    let dir = Dir::new();
    let refusal = |files: &[&str], more: &[Value]| {
        let files: Vec<_> = files.iter().map(|file| data(file)).collect();
        let mut stages = vec![json!({"algoname": "reader"})];
        stages.extend(more.iter().cloned());
        stages.push(write("x.las"));
        let failed = dir.run(&json!({"files": files}), &stages.into()).0;
        assert!(!dir.0.join("x.las").exists());
        failed.unwrap_err()
    };
    let wgs84 = to(4326);
    for (files, stages, expected) in [
        (
            &["crs/none.las"][..],
            vec![wgs84.clone()],
            "the points have no CRS that is known",
        ),
        (
            &["crs/geotiff_user_defined.las"],
            vec![wgs84.clone()],
            "the CRS of the points cannot be used",
        ),
        // Heights: from none, and from others.
        (
            &["pdrf6/dataset.las"],
            vec![to(7415)],
            "says what its heights are and the CRS",
        ),
        (
            &["crs/wkt1_compound.las"],
            vec![to(7415)],
            "has other heights than the points",
        ),
        // NAD27 has no parameters.
        (
            &["pdrf6/dataset.las"],
            vec![to(26717)],
            "no way is known from the datum",
        ),
        // Polyconic.
        (
            &["pdrf6/dataset.las"],
            vec![to(5880)],
            "the target CRS cannot be used",
        ),
        (
            &["pdrf6/dataset.las"],
            vec![to(999_999)],
            "stage 3, 'transform_crs': EPSG code 999999",
        ),
        (
            &["pdrf6/dataset.las", "crs/geotiff_geographic.las"],
            vec![wgs84.clone()],
            "and they have several",
        ),
    ] {
        let message = refusal(files, &stages);
        assert!(message.contains(expected), "{message}\nnot {expected}");
    }
    // A `set_crs` gives all of them one.
    let files = [data("crs/none.las"), points()];
    let set = json!({"algoname": "set_crs", "epsg": 26917});
    let stages = json!([{"algoname": "reader"}, set, wgs84, write("x.las")]);
    dir.run(&json!({"files": files}), &stages).0.unwrap();
}

/// The heights keep their name, and points that the target has no place for are deleted
/// with a warning.
#[test]
fn heights_and_points_without_a_place() {
    let dir = Dir::new();
    let reader = json!({"algoname": "reader"});
    let summarise = json!({"algoname": "summarise"});
    let files = json!({"files": [data("crs/wkt1_compound.las")]});
    let result = dir.run(&files, &json!([reader, to(4326), summarise])).0;
    let wkt = result.unwrap()[0]["summary"]["crs"]["wkt"].clone();
    let wkt = wkt.as_str().unwrap();
    assert!(
        wkt.starts_with("COMPD_CS[\"WGS 84 + NAVD88 height\",GEOGCS["),
        "{wkt}"
    );
    assert!(wkt.contains(",VERT_CS["), "{wkt}");

    // Metres read as degrees lie beyond the poles.
    let set = json!({"algoname": "set_crs", "epsg": 4326});
    let files = json!({"files": [points()]});
    let (result, told) = dir.run(&files, &json!([reader, set, to(3857), summarise]));
    assert_eq!(result.unwrap()[0]["summary"]["npoints"], 0);
    assert!(
        told.contains(
            "'transform_crs': 3002 points are deleted, outside the area of one of the two CRS"
        ),
        "{told}"
    );
}
