//! The cases of the plan's P2a-2 row against their golden files.

use lasr_algo::{Error, ReaderFilter, StageFilter};
use serde_json::Value;

use super::golden::{Case, Manifest};
use super::pipeline::{Pipeline, filter, stages};

/// The cases that read files of the repository.
const HERE: [&str; 11] = [
    "filter_operators_synthetic",
    "flag_drop_overlap",
    "flag_drop_withheld",
    "flag_every_nth_after_class",
    "flag_keep_scan_angle_bound",
    "flag_several",
    "reader_head_buffer",
    "summarise_extrabytes_conditions",
    "summarise_metrics_one_point",
    "summarise_metrics_synthetic",
    "extrabytes_all_types",
];

/// Those that read files of the data directory.
const LARGE: [&str; 27] = [
    "filter_operators",
    "flag_drop_class",
    "flag_drop_point_source",
    "flag_drop_return",
    "flag_drop_z_above",
    "flag_keep_class",
    "flag_keep_intensity",
    "flag_keep_intensity_above",
    "flag_keep_last",
    "flag_keep_point_source",
    "flag_keep_return",
    "flag_keep_scan_angle",
    "flag_keep_single",
    "flag_keep_z",
    "reader_flags",
    "reader_head",
    "reader_head_condition",
    "reader_head_flag",
    "reader_head_streaming",
    "reader_head_tiles",
    "reader_keep_every_nth",
    "reader_keep_every_nth_query",
    "summarise_all_metrics",
    "summarise_metrics_bcts",
    "summarise_metrics_buffer_only",
    "summarise_metrics_empty_chunks",
    "summarise_bcts",
];

/// The cases that lasr-rs refuses.
const REFUSED: [&str; 5] = [
    "filter_text_after_number",
    "reader_flag_on_stage",
    "reader_head_on_stage",
    "summarise_metrics_name_tail",
    // Not refused: its golden file does not exist, since lasR fails.
    "summarise_extrabytes_metrics",
];

/// The fields that this level gives and a golden summary holds, compared
/// exactly but for those that a deviation names, whose number is returned.
pub fn compare(case: &Case, results: &[Value]) -> usize {
    let golden = case.result();
    let golden = golden.as_array().unwrap();
    assert_eq!(results.len(), golden.len(), "{}: results", case.id);
    let mut skipped = 0;
    for (k, (found, golden)) in results.iter().zip(golden).enumerate() {
        let golden = &golden["summary"];
        for (field, found) in found.as_object().unwrap() {
            let mut check = |pointer: String, found: &Value, golden: &Value| {
                if case.skips_pointer(&pointer) {
                    skipped += 1;
                } else {
                    assert_eq!(found, golden, "{}: {pointer}", case.id);
                }
            };
            if field == "metrics" {
                let found = found.as_object().unwrap();
                assert_eq!(found.len(), golden["metrics"].as_object().unwrap().len());
                for (name, values) in found {
                    // Per chunk: a deviation may name one of them.
                    let of_lasr = golden["metrics"][name].as_array().unwrap();
                    let values = values.as_array().unwrap();
                    assert_eq!(values.len(), of_lasr.len(), "{}: {name}", case.id);
                    for (c, (found, golden)) in values.iter().zip(of_lasr).enumerate() {
                        let pointer = format!("/{k}/summary/metrics/{name}/{c}");
                        check(pointer, found, golden);
                    }
                }
            } else {
                check(format!("/{k}/summary/{field}"), found, &golden[field]);
            }
        }
    }
    skipped
}

fn agrees(id: &str) {
    let case = Manifest::load().case(id);
    let results = Pipeline::load(id)
        .unwrap_or_else(|e| panic!("{id}: {e}"))
        .run();
    let skipped = compare(&case, &results);
    // A deviation that touches a field of this level is one of these.
    let named = case.deviations.iter().flat_map(|d| &d.ids);
    let here = named
        .filter(|id| ["V15", "V26", "V29", "V42", "V44", "V46", "V153", "V154"].contains(&&***id));
    assert_eq!(skipped > 0, here.count() > 0, "{id}: {skipped} fields");
}

#[test]
fn filters_and_metrics_give_what_lasr_gives() {
    HERE.iter().for_each(|id| agrees(id));
}

#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_filters_and_metrics_give_what_lasr_gives() {
    LARGE.iter().for_each(|id| agrees(id));
}

/// Every case of the corpus whose reader or `summarise` has a flag or
/// `head n` is one of those above, or is about the depth, a query or the
/// source, and named here with the package that runs it.
#[test]
fn no_case_with_a_flag_is_left_out() {
    let elsewhere = [
        // IO-35: the depth limit is parsed here and applied by the readers
        // of octree sources (P1-7, P1-8) and the planner (P2a-3).
        "reader_copc_depth",
        "reader_ept_depth",
        // Its points are those of the first test of `deviating`.
        "reader_head_ept",
    ];
    let covered = |id: &str| HERE.contains(&id) || LARGE.contains(&id) || REFUSED.contains(&id);
    let mut depths = 0;
    let mut left = Vec::new();
    for entry in std::fs::read_dir(super::golden::path("tests/corpus")).unwrap() {
        let path = entry.unwrap().path();
        let id = path.file_stem().unwrap().to_string_lossy().into_owned();
        if path.extension().is_none_or(|e| e != "json") || id == "index" {
            continue;
        }
        for stage in stages(&id) {
            let texts = filter(&stage);
            if stage["algoname"] == "reader" {
                // Every filter of a reader of the corpus is read.
                let parsed = ReaderFilter::parse(&texts).unwrap_or_else(|e| panic!("{id}: {e}"));
                depths += usize::from(parsed.depth().is_some());
            }
            let text = texts.iter().map(|t| t.trim());
            let is_flag = text
                .clone()
                .any(|t| t.starts_with('-') || t.starts_with("head "));
            if is_flag && !covered(&id) && !elsewhere.contains(&&*id) {
                left.push(id.clone());
            }
        }
    }
    assert_eq!(left, [""; 0]);
    assert_eq!(depths, 2);
}

/// V9, V61, V150, V151: refused with a message that names the text at fault.
#[test]
fn refused_cases_name_what_is_wrong() {
    for (id, text) in [
        (
            "reader_flag_on_stage",
            "'-keep_first' is a flag of the reader",
        ),
        (
            "reader_head_on_stage",
            "'head 10' is a filter of the reader",
        ),
        (
            "filter_text_after_number",
            "'205 & Z < 210' is not a decimal number",
        ),
        ("summarise_metrics_name_tail", "invalid metric 'z_p99_junk'"),
    ] {
        assert!(REFUSED.contains(&id));
        let e = Pipeline::load(id).map(|_| ()).unwrap_err().to_string();
        assert!(e.contains(text), "{id}: {e}");
    }
    // Each condition but the last, which is one.
    let stages: Vec<Value> = stages("filter_text_after_number");
    let parsed: Vec<bool> = stages
        .iter()
        .filter(|s| s["algoname"] == "summarise")
        .map(|s| match StageFilter::parse(&filter(s)) {
            Ok(_) => true,
            Err(Error::Value { .. } | Error::NotAnAttribute { .. }) => false,
            Err(e) => panic!("{e}"),
        })
        .collect();
    assert_eq!(parsed, [false, false, false, false, false, false, true]);
}
