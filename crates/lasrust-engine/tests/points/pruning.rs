//! Pipelines made at random, run with every attribute and with those that are
//! decoded: the results are the same (IO-24), and what no stage uses of the
//! points of a buffer changes none.

use serde_json::{Value, json};

use super::pipeline::Pipeline;

pub struct Rng(pub u64);
impl Rng {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) % n as u64) as usize
    }
    pub fn of<'a>(&mut self, list: &[&'a str]) -> &'a str {
        list[self.below(list.len())]
    }
}

pub const NAMES: [&str; 24] = [
    "Intensity",
    "i",
    "ReturnNumber",
    "n",
    "Classification",
    "class",
    "UserData",
    "u",
    "PointSourceID",
    "ScanAngle",
    "angle",
    "gpstime",
    "t",
    "R",
    "Green",
    "B",
    "NIR",
    "Withheld",
    "Synthetic",
    "Overlap",
    "EdgeOfFlightline",
    "ScanDirectionFlag",
    "Keypoint",
    "t4_scaled",
];

pub fn condition(r: &mut Rng) -> String {
    let name = r.of(&NAMES);
    match r.below(5) {
        0 => format!("{name} > {}", r.below(4)),
        1 => format!("|{name}| <= {}", r.below(40)),
        2 => format!("{name} != 0"),
        3 => format!("{name} %in% 0 1 2 5"),
        _ => format!("{name} == {}", r.below(3)),
    }
}

pub fn filter(r: &mut Rng) -> Value {
    match r.below(3) {
        0 => json!([condition(r)]),
        1 => json!([condition(r), condition(r)]),
        _ => json!([]),
    }
}

fn metric(r: &mut Rng) -> String {
    let name = r.of(&[
        "z",
        "i",
        "c",
        "u",
        "t",
        "R",
        "a",
        "r",
        "n",
        "p",
        "UserData",
        "Intensity",
        "NIR",
        "t4_scaled",
    ]);
    format!(
        "{name}_{}",
        r.of(&["max", "mean", "min", "sd", "p50", "above3", "mode", "count"])
    )
}

#[test]
fn pipelines_at_random_need_what_is_decoded() {
    check(1..200);
}

/// More of them, some minutes with optimizations.
#[test]
#[ignore = "takes minutes"]
fn many_pipelines_at_random_need_what_is_decoded() {
    check(200..4000);
}

fn check(seeds: std::ops::Range<u64>) {
    let files = [
        "synthetic/pdrf6/dataset.las",
        "synthetic/extrabytes/all_types.las",
        "lasr/Example.las",
    ];
    let (mut ran, mut refused, mut scrambled) = (0, 0, 0);
    for seed in seeds {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let file = r.below(3);
        let (cx, cy) = [
            (500022.0, 4400016.0),
            (500022.0, 4400016.0),
            (339008.0, 5248005.0),
        ][file];
        let mut reader = json!({"algoname": "reader"});
        if r.below(2) == 0 {
            let flag = [
                condition(&mut r),
                condition(&mut r),
                "-drop_withheld".into(),
                "-drop_overlap".into(),
                "-keep_first".into(),
                "-keep_last".into(),
                "-keep_single".into(),
                "-keep_class 1 2".into(),
                "-drop_return 2".into(),
                "-keep_scan_angle -10 10".into(),
                "-keep_intensity_above 20".into(),
                "-drop_point_source 1".into(),
                "-keep_every_nth 3".into(),
                "head 40".into(),
            ][r.below(14)]
            .clone();
            reader["filter"] = json!([flag]);
        }
        let buffered = r.below(2) == 0;
        if buffered {
            reader["xcenter"] = json!([cx, cx + 8.0]);
            reader["ycenter"] = json!([cy, cy]);
            reader["radius"] = json!([4.0, 5.0]);
        }
        let mut stages = vec![
            json!({"algoname": "build_catalog", "buffer": if buffered { 6.0 } else { 0.0 }, "files": [format!("@TESTDATA@/{}", files[file])]}),
            reader,
        ];
        let mut wrote = false;
        for _ in 0..1 + r.below(6) {
            let stage = match r.below(10) {
                0 => json!({"algoname": "summarise", "filter": filter(&mut r)}),
                1 => {
                    json!({"algoname": "summarise", "metrics": [metric(&mut r), metric(&mut r)], "filter": filter(&mut r)})
                }
                2 | 3 => {
                    json!({"algoname": "edit_attribute", "attribute": r.of(&NAMES), "value": r.below(3), "filter": filter(&mut r)})
                }
                4 => {
                    json!({"algoname": "remove_attributes", "names": [r.of(&NAMES), r.of(&NAMES)]})
                }
                5 => {
                    json!({"algoname": "remove_attributes", "keep": [r.of(&NAMES), r.of(&NAMES), r.of(&NAMES)]})
                }
                6 => json!({"algoname": r.of(&["add_rgb", "remove_rgb"])}),
                7 => {
                    json!({"algoname": "add_attribute", "name": r.of(&["foo", "bar", "t4_scaled"]), "description": "x", "data_type": "int", "scale": 1.0, "offset": 0.0})
                }
                8 => json!({"algoname": "filter", "filter": [condition(&mut r)]}),
                _ if !wrote => {
                    wrote = true;
                    json!({"algoname": "write_las", "output": "@OUT@/o.las", "keep_buffer": r.below(3) == 0, "filter": filter(&mut r)})
                }
                _ => {
                    json!({"algoname": "edit_attribute", "attribute": r.of(&["foo", "bar", "R"]), "value": 2, "filter": filter(&mut r)})
                }
            };
            stages.push(stage);
        }
        if r.below(2) == 0 {
            stages.push(json!({"algoname": "summarise", "metrics": [metric(&mut r)], "filter": filter(&mut r)}));
        }
        let text = json!({"pipeline": stages}).to_string();
        // What the parser or a stage refuses, both runs refuse.
        let Ok(mut pipeline) = Pipeline::of_text(&text) else {
            refused += 1;
            continue;
        };
        if pipeline.try_run().is_err() {
            refused += 1;
            continue;
        }
        ran += 1;
        if buffered {
            scrambled += pipeline.check_buffer().unwrap();
        }
    }
    assert!(
        ran > refused / 4 && scrambled > 0,
        "{ran} {refused} {scrambled}"
    );
}
