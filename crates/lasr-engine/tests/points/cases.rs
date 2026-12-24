//! Every case of the corpus whose stages are all point stages, or point stages
//! and `write_las`: run and compared with its golden file, refused, or named
//! here with the tests that run it. Each case is with the deviations that
//! touch what is compared, and no other field may differ.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use lasr_algo::{Error, StageFilter};
use lasr_core::{AttributeId, PointCloud};
use serde_json::Value;

use super::engine;
use super::golden::{Case, Manifest};
use super::pipeline::{Pipeline, filter, same_points, stages};

/// The cases that read files of the repository.
const HERE: [(&str, &[&str]); 45] = [
    ("defect_count_smaller_than_file", &[]),
    ("defect_counts_legacy_larger", &[]),
    ("defect_counts_legacy_larger_laz", &[]),
    ("defect_counts_legacy_smaller", &["V27"]),
    ("defect_counts_legacy_smaller_laz", &["V27"]),
    ("defect_extrabytes_bad_record_length", &[]),
    ("defect_extrabytes_unbacked", &[]),
    ("defect_geokeys_count_too_large", &[]),
    ("defect_header_bounds_stale", &["V28"]),
    ("defect_malformed_extrabytes", &[]),
    ("defect_vlr_count_too_large", &[]),
    ("extrabytes_all_types", &["V29"]),
    ("extrabytes_datatype0", &[]),
    ("extrabytes_deprecated", &[]),
    ("filter_operators_synthetic", &[]),
    ("flag_drop_overlap", &["V29"]),
    ("flag_drop_withheld", &["V29"]),
    ("flag_every_nth_after_class", &["V153"]),
    ("flag_keep_scan_angle_bound", &[]),
    ("flag_several", &[]),
    ("hw_build_catalog_type", &[]),
    ("hw_delete_points_no_condition", &[]),
    ("hw_minimal_keys", &[]),
    ("hw_reader_las_alias", &[]),
    ("hw_set_crs_epsg_only", &[]),
    ("nothing_loop", &[]),
    ("nothing_read", &[]),
    ("processing_log_files", &[]),
    ("processing_ncores_zero", &[]),
    ("reader_head_buffer", &[]),
    ("set_crs_epsg", &[]),
    ("set_crs_wkt", &[]),
    ("summarise_copc", &[]),
    ("summarise_copc_buffer", &[]),
    ("summarise_copc_chunks", &[]),
    ("summarise_example_las", &[]),
    ("summarise_extrabytes_conditions", &["V154", "V29", "V46"]),
    ("summarise_formats", &["V29"]),
    ("summarise_independent_files", &[]),
    ("summarise_metrics_one_point", &[]),
    ("summarise_metrics_synthetic", &["V15", "V26", "V44"]),
    ("summarise_negative", &[]),
    ("summarise_stale_bounds_chunks", &["V28"]),
    ("summarise_twice", &[]),
    ("write_las_extra_bytes", &["V41"]),
];

/// Those that read files of the data directory.
const LARGE: [(&str, &[&str]); 40] = [
    ("edit_attribute", &["V17"]),
    ("filter_delete_points", &[]),
    ("filter_operators", &[]),
    ("flag_drop_class", &[]),
    ("flag_drop_point_source", &[]),
    ("flag_drop_return", &[]),
    ("flag_drop_z_above", &[]),
    ("flag_keep_class", &[]),
    ("flag_keep_intensity", &[]),
    ("flag_keep_intensity_above", &[]),
    ("flag_keep_last", &[]),
    ("flag_keep_point_source", &[]),
    ("flag_keep_return", &[]),
    ("flag_keep_scan_angle", &[]),
    ("flag_keep_single", &[]),
    ("flag_keep_z", &[]),
    ("hw_edit_attribute_defaults", &[]),
    ("hw_filter_as_string", &[]),
    ("nothing_stream", &["V30"]),
    ("processing_concurrent_files", &["V30", "V40"]),
    ("query_circle_two_tiles", &["V30"]),
    ("reader_circles", &[]),
    ("reader_condition", &[]),
    ("reader_flags", &[]),
    ("reader_head", &[]),
    ("reader_head_condition", &[]),
    ("reader_head_flag", &[]),
    ("reader_head_streaming", &[]),
    ("reader_head_tiles", &["V30"]),
    ("reader_keep_every_nth", &["V30"]),
    ("reader_keep_every_nth_query", &["V30", "V42"]),
    ("summarise_all_metrics", &["V26", "V44"]),
    ("summarise_bcts", &["V30"]),
    ("summarise_buffer", &["V30"]),
    ("summarise_filter_bins", &[]),
    ("summarise_metrics_bcts", &["V30"]),
    ("summarise_metrics_buffer_only", &["OQ-15", "V30"]),
    ("summarise_metrics_emptied_chunk", &[]),
    ("write_las_circle_edge", &[]),
    ("summarise_metrics_empty_chunks", &["OQ-15", "V30"]),
];

/// The cases that only the engine runs: chunks that own points by several files,
/// and sources that are read by units or listed by another file.
const ENGINE: [(&str, &[&str]); 14] = [
    ("reader_copc_depth", &[]),
    ("reader_ept_depth", &["V33"]),
    ("reader_head_ept", &["V61"]),
    ("summarise_edges_tiles", &["V13"]),
    ("summarise_edges_vpc", &["V13"]),
    ("summarise_ept", &["V28"]),
    ("summarise_ept_buffer", &["V1", "V28"]),
    ("summarise_ept_chunks", &["V1", "V28"]),
    ("summarise_ept_synthetic", &[]),
    ("summarise_l_shape_chunks", &["V1"]),
    ("summarise_overlapping_files", &["V13", "V29"]),
    ("summarise_scales_chunks", &["V1", "V160"]),
    ("summarise_scales_y_chunks", &["V1", "V160"]),
    ("summarise_strays_chunks", &["V28"]),
];

/// Those that read files of the data directory.
const ENGINE_LARGE: [(&str, &[&str]); 12] = [
    ("hw_reader_circles_and_rectangles", &["V45"]),
    ("processing_noprocess", &["OQ-15", "V30"]),
    ("query_rectangle_two_tiles", &["V30"]),
    ("reader_circles_covering", &[]),
    ("reader_rectangles", &[]),
    ("stop_if_chunk_id_below", &["V30"]),
    ("stop_if_outside", &["OQ-15", "V30"]),
    ("stop_if_streaming_after_reader", &["V18", "V30"]),
    ("stop_if_streaming_first_kept", &["V30"]),
    ("summarise_bcts_directory", &["V19", "V30"]),
    ("summarise_bcts_vpc", &[]),
    ("summarise_grid_chunks", &["V1", "V30"]),
];

/// Cases whose stages add, edit or remove attributes before a `write_las`: the
/// points are compared with those of the file that lasR wrote.
const WRITTEN: [(&str, &[&str]); 12] = [
    ("add_attribute", &["V17"]),
    ("add_attribute_twice", &[]),
    ("add_attribute_types", &[]),
    ("add_rgb", &[]),
    ("add_rgb_edit", &["V38"]),
    ("add_rgb_existing", &["V15", "V29"]),
    ("hw_keep_attributes_algoname", &[]),
    ("keep_attributes", &[]),
    ("remove_attribute", &[]),
    (
        "remove_attribute_flag",
        &["V15", "V17", "V29", "V39", "V47"],
    ),
    ("remove_attributes", &["V17"]),
    ("remove_rgb", &["V15", "V29"]),
];

/// The cases that are refused, most as lasR refuses them, with what the message
/// says.
const REFUSED: [(&str, &str); 11] = [
    // V9, V61, V150 and V151: lasR runs these four.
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
    // V20, and defects that end lasR too.
    ("summarise_las15", "1.5"),
    ("defect_count_larger_than_file", "150 point records"),
    (
        "defect_truncated_last_record",
        "the last point record is cut",
    ),
    ("processing_independent_files_query", "queries"),
    ("edit_attribute_missing", "no attribute 'ABC'"),
    ("add_attribute_conflict", "'Height' with another type"),
    ("add_attribute_conflict_source", "with another"),
];

/// The cases without a golden file: lasR fails on an attribute whose name holds an
/// underscore (V150), which `deviating` tests, and crashes where `stop_if` stops the
/// first chunk of a streaming run (V18).
const NOT_IN_LASR: [&str; 2] = ["summarise_extrabytes_metrics", "stop_if_streaming"];

/// What it gives is a text (V23): `the_text_is_that_of_lasr_but_for_what_is_named`, of
/// the tests of the engine, compares it.
const TEXT: [&str; 1] = ["info_example"];

/// The cases that only write point clouds: `tests/write_las` compares the files, and
/// `the_corpus_gives_what_lasr_gives` of `lasr-cli` those of `user_denoise`.
const FILES_ALONE: [&str; 28] = [
    "crs_wkt_and_geotiff_pdrf6",
    "extrabytes_all_types_write",
    "extrabytes_datatype0_write",
    "extrabytes_deprecated_write",
    "formats_write_las",
    "formats_write_laz",
    "hw_defaults_write_las",
    "set_crs_geokeys_source",
    "user_denoise",
    "write_las_buffer_only_chunk",
    "write_las_copc_query",
    "write_las_drop_buffer",
    "write_las_ept_query",
    "write_las_ept_whole",
    "write_las_filter",
    "write_las_gps_adjusted_first",
    "write_las_gps_week_first",
    "write_las_independent_files",
    "write_las_keep_buffer",
    "write_las_megaplot_circle",
    "write_las_merged_buffer",
    "write_las_merged_chunks",
    "write_las_merged_laz",
    "write_las_pdrf6_laz",
    "write_las_per_chunk",
    "write_las_per_chunk_empty",
    "write_las_version_only",
    "write_las_version_pdrf",
];

/// Compares two values, but for the fields that a deviation names, and gives
/// the deviations that name one.
fn compare_value<'a>(
    case: &'a Case,
    pointer: &str,
    found: &Value,
    golden: &Value,
    named: &mut BTreeSet<&'a str>,
) {
    if case.skips_pointer(pointer) {
        let of = |field: &String| {
            pointer == field
                || pointer
                    .strip_prefix(field.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
        };
        let deviations = case.deviations.iter();
        let naming = deviations.filter(|d| d.fields.iter().any(of));
        named.extend(naming.flat_map(|d| d.ids.iter().map(String::as_str)));
        return;
    }
    let id = &case.id;
    match (found, golden) {
        (Value::Object(found), Value::Object(golden)) => {
            assert!(found.keys().eq(golden.keys()), "{id}: {pointer}");
            for (key, found) in found {
                let pointer = format!("{pointer}/{key}");
                compare_value(case, &pointer, found, &golden[key], named);
            }
        }
        // Per chunk: a deviation may name one of them.
        (Value::Array(found), Value::Array(golden)) if pointer.contains("/metrics/") => {
            assert_eq!(found.len(), golden.len(), "{id}: {pointer}");
            for (chunk, (found, golden)) in found.iter().zip(golden).enumerate() {
                compare_value(case, &format!("{pointer}/{chunk}"), found, golden, named);
            }
        }
        // GDAL's text for a code, or the source's (V30).
        _ if pointer.ends_with("/crs/wkt") => {
            assert_eq!(found == "", golden == "", "{id}: {pointer}");
        }
        // lasR adds the areas up in the order in which threads end.
        _ if ["/area", "/density", "/pulse_density"]
            .iter()
            .any(|end| pointer.ends_with(end)) =>
        {
            let (found, golden) = (found.as_f64().unwrap(), golden.as_f64().unwrap());
            let within = 1e-12 * golden.abs();
            assert!(
                (found - golden).abs() <= within,
                "{id}: {pointer}: {found} {golden}"
            );
        }
        _ => assert_eq!(found, golden, "{id}: {pointer}"),
    }
}

/// The cases of `classify_with_ptd`, which `densify` compares.
pub const DENSIFIED: [&str; 3] = [
    "classify_ptd",
    "classify_ptd_filter",
    "classify_ptd_parameters",
];

/// The cases of the stages on voxels and cells, which `cells` compares.
pub const CELLS: [&str; 14] = [
    "classify_ivf",
    "classify_ivf_filter",
    "filter_grid_filter",
    "filter_grid_max",
    "filter_grid_min",
    "hw_sort_not_spatial",
    "sampling_pixel_max",
    "sampling_pixel_min",
    "sampling_poisson",
    "sampling_poisson_random",
    "sampling_voxel",
    "sampling_voxel_filter",
    "sampling_voxel_random",
    "sort_spatial",
];

/// The cases of `classify_with_csf`, which `cloth` compares.
pub const CLOTH: [&str; 3] = ["classify_csf", "classify_csf_chunks", "classify_csf_smooth"];

/// The cases of the stages that classify noise, which `noise` compares.
pub const NOISE: [&str; 4] = [
    "classify_ipf",
    "classify_sor",
    "hw_classify_ipf_filter",
    "hw_classify_sor_filter",
];

/// The cases of `svd`, which `shape` compares.
pub const SHAPES: [&str; 5] = [
    "svd_both",
    "svd_few",
    "svd_letters",
    "svd_nearest",
    "svd_sphere",
];

/// A case that is not compared: lasR has no neighbours from the next chunk (V394). Chunks
/// are compared with one chunk instead, by `large_fixtures_many_chunks_give_the_shapes_of_one`.
const WITHOUT_BUFFER: [&str; 1] = ["svd_chunks"];

/// Every case of these stages alone is in one list above.
#[test]
fn every_case_of_point_stages_is_named() {
    const STAGES: [&str; 28] = [
        "add_attribute",
        "add_rgb",
        "build_catalog",
        "classify_with_csf",
        "classify_with_ipf",
        "classify_with_ivf",
        "classify_with_ptd",
        "classify_with_sor",
        "delete_points",
        "edit_attribute",
        "filter",
        "filter_grid",
        "info",
        "keep_attributes",
        "nothing",
        "reader",
        "reader_las",
        "remove_attribute",
        "remove_attributes",
        "remove_rgb",
        "sampling_pixel",
        "sampling_poisson",
        "sampling_voxel",
        "set_crs",
        "sort",
        "stop_if",
        "summarise",
        "svd",
    ];
    let mut named: Vec<&str> = Vec::new();
    named.extend(HERE.iter().chain(&LARGE).map(|(id, _)| id));
    named.extend(ENGINE.iter().chain(&ENGINE_LARGE).map(|(id, _)| id));
    named.extend(WRITTEN.iter().map(|(id, _)| id));
    named.extend(REFUSED.iter().map(|(id, _)| id));
    named.extend(DENSIFIED);
    named.extend(CELLS);
    named.extend(CLOTH);
    named.extend(NOISE);
    named.extend(SHAPES);
    named.extend(WITHOUT_BUFFER);
    named.extend(NOT_IN_LASR);
    named.extend(TEXT);
    named.extend(FILES_ALONE);
    named.sort_unstable();
    let index = super::golden::json(&super::golden::path("tests/corpus/index.json"));
    let cases = index["cases"].as_array().unwrap();
    let ids = cases.iter().map(|case| case["id"].as_str().unwrap());
    let mut found: Vec<&str> = ids
        .filter(|id| {
            stages(id).iter().all(|stage| {
                let name = stage["algoname"].as_str().unwrap();
                name == "write_las" || STAGES.contains(&name)
            })
        })
        .collect();
    found.sort_unstable();
    assert_eq!(named, found);
}

/// Runs a case, here and on the engine, and compares its summaries.
fn agrees(id: &str, deviations: &[&str]) {
    let run = Pipeline::load(id).map_err(|e| e.to_string());
    let run = run.and_then(|mut pipeline| pipeline.try_run());
    let run = run.unwrap_or_else(|e| panic!("{id}: {e}"));
    let engine = engine::try_run(id, 3).unwrap_or_else(|e| panic!("{id}: {e}"));
    assert_eq!(engine.results, run.results, "{id}: on the engine");
    are_those_of_lasr(id, &run.results, deviations);
}

/// Runs a case on the engine and compares its summaries.
fn agrees_on_the_engine(id: &str, deviations: &[&str]) {
    let of = |threads| engine::try_run(id, threads).unwrap_or_else(|e| panic!("{id}: {e}"));
    let results = of(1).results;
    assert_eq!(results, of(8).results, "{id}: 8 threads");
    are_those_of_lasr(id, &results, deviations);
}

fn are_those_of_lasr(id: &str, results: &[Value], deviations: &[&str]) {
    let case = Manifest::load().case(id);
    let golden = case.result();
    let golden = golden.as_array().unwrap();
    assert_eq!(results.len(), golden.len(), "{id}: results");
    let mut named = BTreeSet::new();
    let mut summaries = 0;
    for (k, (found, golden)) in results.iter().zip(golden).enumerate() {
        if !found.is_null() {
            summaries += 1;
            let pointer = format!("/{k}/summary");
            compare_value(&case, &pointer, found, &golden["summary"], &mut named);
        }
    }
    assert!(summaries > 0, "{id}");
    assert!(named.iter().eq(deviations), "{id}: {named:?}");
}

/// Runs cases, several at a time: a build without optimisation takes a minute
/// for the largest.
fn all_agree(cases: &[(&str, &[&str])], agrees: impl Fn(&str, &[&str]) + Sync) {
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some((id, deviations)) = cases.get(next.fetch_add(1, Relaxed)) {
                    agrees(id, deviations);
                }
            });
        }
    });
}

#[test]
fn the_summaries_are_those_of_lasr() {
    all_agree(&HERE, agrees);
    all_agree(&ENGINE, agrees_on_the_engine);
}

#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_the_summaries_are_those_of_lasr() {
    all_agree(&LARGE, agrees);
    all_agree(&ENGINE_LARGE, agrees_on_the_engine);
}

/// EN-47: `stop_if` gives in streaming mode, where lasR crashes, what it gives in
/// loaded mode.
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_stop_if_in_a_streaming_run() {
    let of = |id| engine::try_run(id, 2).unwrap().results;
    let mut loaded = of("stop_if_outside");
    // One chunk of the four is left.
    assert_eq!(loaded[0]["metrics"]["count"].as_array().unwrap().len(), 1);
    loaded[0].as_object_mut().unwrap().remove("metrics");
    for id in ["stop_if_streaming", "stop_if_streaming_after_reader"] {
        assert_eq!(of(id), loaded, "{id}");
    }
}

/// The values of an attribute, flags included.
fn values(cloud: &PointCloud, name: &str) -> Option<Vec<f64>> {
    let id = cloud.schema().find(name)?;
    let mut out = vec![0.0; cloud.len()];
    cloud.read_f64(id, 0, &mut out).unwrap();
    Some(out)
}

/// The points that the stages leave are those of the file that lasR wrote,
/// where an attribute that is gone is 0.
#[test]
fn the_points_are_those_that_lasr_writes() {
    for (id, deviations) in WRITTEN {
        let case = Manifest::load().case(id);
        let run = Pipeline::load(id).unwrap().try_run().unwrap();
        let [cloud] = &run.written[..] else {
            panic!("{id}: one chunk")
        };
        same_points(&engine::try_run(id, 2).unwrap().written, &run.written, id);
        let file = case.files.iter().find(|file| file.ends_with(".las"));
        let file = file.unwrap_or_else(|| panic!("{id}: no file"));
        let golden = super::deviating::read(case.dir.join(file));
        assert_eq!(cloud.len(), golden.len(), "{id}");
        let mut named = BTreeSet::new();
        let mut names: BTreeSet<&str> = BTreeSet::new();
        for schema in [cloud.schema(), golden.schema()] {
            names.extend(schema.attributes().iter().map(|a| a.name()));
            names.extend(schema.flags().map(|flag| flag.name()));
        }
        for name in names {
            if case.skips_attribute(file, name) {
                named.extend(case.ids_of(&format!("{file}#attribute:{name}")));
                continue;
            }
            let zeros = || vec![0.0; cloud.len()];
            let found = values(cloud, name).unwrap_or_else(zeros);
            let lasr = values(&golden, name).unwrap_or_else(zeros);
            assert_eq!(found, lasr, "{id}: {name}");
        }
        assert!(named.iter().eq(deviations), "{id}: {named:?}");
        // The types of the attributes that a stage added: the extra bytes.
        for attribute in &golden.schema().attributes()[3..] {
            let added = !super::deviating::is_built_in(attribute.name());
            if let Some(AttributeId::Column(i)) =
                cloud.schema().find(attribute.name()).filter(|_| added)
            {
                let ours = &cloud.schema().attributes()[i];
                assert_eq!(ours.storage(), attribute.storage(), "{id}");
                assert_eq!(ours.scaling(), attribute.scaling(), "{id}");
            }
        }
    }
}

/// ST-14, V297: lasR cuts coordinates off, so they are within a step of its own. The
/// scales, the offsets and everything else are the same.
#[test]
fn a_matrix_moves_the_points_as_in_lasr() {
    for (id, file) in [
        ("transform_matrix_rotate", "rotated.las"),
        ("transform_matrix_translate", "translated.las"),
    ] {
        let case = Manifest::load().case(id);
        let golden = super::deviating::read(case.dir.join(file));
        let run = engine::try_run(id, 2).unwrap();
        let of_lasr = super::golden::json(&case.dir.join("result.json"));
        assert_eq!(run.results[0], of_lasr[0], "{id}");
        let cloud = super::pipeline::joined(run.written).unwrap();
        let scalings = cloud.schema().coordinates();
        assert_eq!(scalings, golden.schema().coordinates(), "{id}");
        for attribute in golden.schema().attributes() {
            let name = attribute.name();
            let (found, lasr) = (values(&cloud, name), values(&golden, name));
            let (found, lasr) = (found.unwrap(), lasr.unwrap());
            assert_eq!(found.len(), lasr.len(), "{id}");
            let step = match ["X", "Y", "Z"].iter().position(|axis| *axis == name) {
                Some(axis) => scalings[axis].scale() * 1.001,
                None => 0.0,
            };
            let mut both = found.iter().zip(&lasr);
            assert!(both.all(|(a, b)| (a - b).abs() <= step), "{id}: {name}");
        }
    }
}

/// V358: a coordinate that does not fit in 32 bits is an error, where lasR gives every
/// point the same Y.
#[test]
fn a_matrix_that_moves_points_too_far_is_an_error() {
    let id = "transform_matrix_unchecked";
    let case = Manifest::load().case(id);
    let of_lasr = values(&super::deviating::read(case.dir.join("scaled.las")), "Y").unwrap();
    assert!(of_lasr.len() == 30 && of_lasr.iter().all(|y| *y == of_lasr[0]));
    let error = engine::try_run(id, 2).err().unwrap();
    assert!(error.contains("moves a point to Y 1049600"), "{error}");
    assert!(error.contains("does not fit in 32 bits"), "{error}");
}

/// EN-33, ST-15: the value of the cell of each point, as lasR has it, but for the raster
/// beside the grid (V298), where it is that of the file.
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_a_raster_file_gives_each_point_its_cell() {
    for (id, file, is_that_of_lasr) in [
        ("load_raster_dtm", "loaded.laz", true),
        ("load_raster_band", "band.laz", false),
    ] {
        let case = Manifest::load().case(id);
        let golden = super::deviating::read(case.dir.join(file));
        let run = engine::try_run(id, 2).unwrap();
        let cloud = super::pipeline::joined(run.written).unwrap();
        // The stages see the points of the buffer too, which no file has.
        let core = |values: Vec<f64>| -> Vec<f64> {
            let all = values.into_iter().enumerate();
            let core = all.filter(|(point, _)| !cloud.is_buffered(*point));
            core.map(|(_, value)| value).collect()
        };
        let of = |name: &str| {
            let found = core(values(&cloud, name).unwrap());
            (found, values(&golden, name).unwrap())
        };
        for name in ["X", "Y", "Z"] {
            let (found, lasr) = of(name);
            assert_eq!(found, lasr, "{id}: {name}");
        }
        let (found, lasr) = of("cell");
        assert!(found.iter().any(|value| *value != 0.0), "{id}");
        let others = found.iter().zip(&lasr).filter(|(a, b)| a != b).count();
        assert_eq!(others == 0, is_that_of_lasr, "{id}: {others}");
    }
    let error = engine::try_run("load_raster_outside", 2).err().unwrap();
    assert!(error.contains("the points do not meet"), "{error}");
}

#[test]
fn refused_cases_name_what_is_wrong() {
    for (id, text) in REFUSED {
        let error = match Pipeline::load(id) {
            Err(error) => error.to_string(),
            Ok(mut pipeline) => match pipeline.try_run() {
                Err(error) => error,
                Ok(_) => panic!("{id} runs"),
            },
        };
        assert!(error.contains(text), "{id}: {error}");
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
