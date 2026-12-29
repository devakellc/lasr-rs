//! What each stage says of itself (6.5), against the table of 8.1 and the
//! rules of EN-11, EN-12, FX-13 and FX-15.

use lasrust_core::attribute::canonical;
use lasrust_core::{Scaling, Schema};
use lasrust_engine::describe::{
    BufferNeed, Description, Files, KeepsChunks, Loads, Names, OnePerChunk, Product, describe,
    describe_with,
};
use lasrust_engine::pipeline::{Operation, Stage, stages};
use serde_json::{Value, json};

use super::specification::{OF_LATER, least, rows, specification, ticks, with};
use super::{cases, load, read};

/// The description of a stage of a document, the last one.
fn of(stage: Value) -> Description {
    let document = with(stage);
    let read = read(&document).unwrap_or_else(|e| panic!("{e}: {document}"));
    // The size of the cells of a raster file, which are not looked at.
    let mut all = describe_with(&read.pipeline, |_| Some([1.0; 2]));
    all.pop().unwrap()
}

/// The least form of a stage, with these keys more.
fn form(algoname: &str, more: Value) -> Description {
    let mut stage = least(algoname);
    for (key, value) in more.as_object().unwrap() {
        stage[key] = value.clone();
    }
    of(stage)
}

fn names(names: &[&str]) -> Names {
    Names::These(names.iter().map(|&n| n.to_owned()).collect())
}

/// Every row of the table of 8.1, in every form that it tells apart.
#[test]
fn the_traits_are_those_of_the_specification() {
    let text = specification();
    let rows = rows(&text, "### 8.1 Phase 2 stages in detail", "- **ST-1.**");
    let mut seen = 0;
    for row in &rows {
        let [stages, streams, reads, buffer, result] = row[..] else {
            panic!("{row:?}")
        };
        let mut algonames = ticks(stages);
        if stages.contains("`remove_attribute(s)`") {
            algonames.retain(|name| *name != "remove_attribute(s)");
            algonames.extend(["remove_attribute", "remove_attributes", "keep_attributes"]);
        }
        for name in algonames {
            seen += 1;
            // Forms with whether they stream and read points.
            let forms: Vec<(Value, bool, bool)> = match (name, streams) {
                (_, "yes") => vec![(json!({}), true, reads == "yes")],
                ("summarise", "without `metrics`") => vec![
                    (json!({}), true, true),
                    (json!({"metrics": ["count"]}), false, true),
                ],
                ("nothing", "when `stream` is set and `loop` is not") => {
                    assert_eq!(reads, "when `read`, `stream` or `loop` is set");
                    (0..8)
                        .map(|bits| {
                            let [read, stream, r#loop] = [1, 2, 4].map(|bit| bits & bit != 0);
                            (
                                json!({"read": read, "stream": stream, "loop": r#loop}),
                                stream && !r#loop,
                                bits != 0,
                            )
                        })
                        .collect()
                }
                ("rasterize", "under FX-13") => vec![
                    (json!({}), true, true),
                    (json!({"method": ["z_mean"]}), false, true),
                ],
                other => panic!("{other:?}"),
            };
            for (more, streams, reads) in forms {
                let found = form(name, more.clone());
                assert_eq!(found.streams(), streams, "{name} {more}");
                assert_eq!(found.reads_points, reads, "{name} {more}");
                let needs = !streams && buffer == "FX-15 when it cannot stream";
                assert!(needs || buffer == "0" || name == "rasterize");
                assert_eq!(found.buffer.is_some(), needs, "{name} {more}");
                // A raster that no file holds returns nothing.
                let has_output = found.product != Product::Raster(Files::None);
                let key = ticks(result).first().copied().filter(|_| has_output);
                assert_eq!(found.result_key, key, "{name} {more}");
            }
        }
    }
    assert_eq!(seen, 18);
}

/// EN-26: every stage of the table of 8.1, in the forms that matter. A new one has to
/// be put here.
#[test]
fn which_stages_lead_in_a_loaded_run() {
    let some = json!({"filter": ["Z > 1"]});
    let table: [(&str, Value, bool); 55] = [
        ("info", json!({}), true),
        ("set_crs", json!({}), true),
        ("transform_crs", json!({"epsg": 4326}), true),
        ("stop_if", json!({}), true),
        ("filter", some.clone(), true),
        ("edit_attribute", some.clone(), true),
        ("add_attribute", json!({}), true),
        ("remove_attribute", json!({}), true),
        ("remove_attributes", json!({}), true),
        ("keep_attributes", json!({}), true),
        ("add_rgb", json!({}), true),
        ("remove_rgb", json!({}), true),
        ("summarise", some, true),
        // It keeps a value of each point.
        ("summarise", json!({"metrics": ["z_p95"]}), false),
        ("summarise", json!({"metrics": ["z_mean"]}), false),
        ("nothing", json!({"stream": true}), true),
        ("nothing", json!({"read": true}), false),
        ("nothing", json!({}), false),
        ("nothing", json!({"stream": true, "loop": true}), false),
        // They stream, but write what goes by the batches.
        ("write_las", json!({}), false),
        ("rasterize", json!({"method": ["max"]}), false),
        ("rasterize", json!({"method": ["z_mean"]}), false),
        ("rasterize", json!({"method": ["max"], "ofile": ""}), false),
        ("load_matrix", json!({}), true),
        ("transform_with", json!({}), true),
        ("classify_with_sor", json!({}), false),
        ("classify_with_ipf", json!({}), false),
        // Its raster comes from the file, whatever the points.
        ("load_raster", json!({}), true),
        // Done with before the chunks begin.
        ("write_lax", json!({}), true),
        ("write_vpc", json!({}), true),
        ("focal", json!({}), false),
        ("pit_fill", json!({}), false),
        ("spikefree", json!({"res": 1}), false),
        // It has the chunk, though it waits for its end alone.
        ("write_cog", json!({}), false),
        ("triangulate", json!({}), false),
        ("classify_with_csf", json!({}), false),
        ("classify_with_ptd", json!({}), false),
        ("classify_with_ivf", json!({}), false),
        ("filter_grid", json!({}), false),
        ("sampling_voxel", json!({}), false),
        ("sampling_pixel", json!({}), false),
        ("sampling_poisson", json!({}), false),
        ("sort", json!({}), false),
        ("svd", json!({"features": "s"}), false),
        // It adds nothing.
        ("svd", json!({}), true),
        ("local_maximum", json!({}), false),
        ("region_growing", json!({}), false),
        ("random_walker", json!({}), false),
        ("multichm", json!({}), false),
        ("keep_latest", json!({}), false),
        ("callback", json!({}), false),
        ("neighborhood_metrics", json!({}), false),
        // It reads no point: the box of a chunk is known.
        ("hulls", json!({}), true),
        // No stage after it.
        ("reader", json!({}), true),
        ("reader", json!({"filter": ["head 5"]}), false),
    ];
    let text = specification();
    let rows = rows(&text, "### 8.1 Phase 2 stages in detail", "- **ST-1.**");
    let of_phase_2 = rows.iter().flat_map(|row| ticks(row[0]));
    for name in of_phase_2.chain(OF_LATER) {
        let name = name.trim_end_matches("(s)");
        assert!(table.iter().any(|(of, ..)| *of == name), "{name}");
    }
    for (name, more, leads) in table {
        let found = form(name, more.clone());
        assert_eq!(found.can_lead(), leads, "{name} {more}");
        assert!(found.streams() || !leads, "{name} {more}");
    }
    // One that takes a triangulation or a raster waits for it, and gets the chunk.
    for maker in ["triangulate", "rasterize", "load_raster", "spikefree"] {
        for operator in ["-", "+", "="] {
            let mut first = least(maker);
            first["uid"] = "m".into();
            if maker == "spikefree" {
                first["res"] = 1.into();
            }
            let mut taker = json!({"algoname": "transform_with", "connect": "m"});
            taker["operator"] = operator.into();
            if operator == "=" {
                taker["store_in_attribute"] = "Intensity".into();
            }
            let document = json!({"pipeline": [{"algoname": "build_catalog", "files": ["a.las"]},
                {"algoname": "reader"}, first, taker]});
            let read = read(&document).unwrap_or_else(|e| panic!("{e}: {document}"));
            let all = describe_with(&read.pipeline, |_| Some([1.0; 2]));
            assert!(!all.last().unwrap().can_lead(), "{maker} {operator}");
        }
    }
    // What is kept for each point goes by the points that come together (EN-24).
    let mut keeps = form("info", json!({}));
    keeps.memory.product_per_point = 1.0;
    assert!(!keeps.can_lead());
}

#[test]
fn what_each_stage_does_to_the_attributes() {
    let none = names(&[]);
    let check = |stage: Description, reads: Names, writes: &[&str], adds: &[&str], removes| {
        let a = &stage.attributes;
        assert_eq!(a.reads, reads, "{stage:?}");
        assert!(a.writes.iter().eq(writes), "{stage:?}");
        assert!(a.adds.iter().map(|a| a.name()).eq(adds.iter().copied()));
        assert_eq!(a.removes, removes, "{stage:?}");
    };
    let filter = json!({"filter": ["class == 2", "|angle| < 10"]});
    let c = "Classification";
    check(
        form("reader", filter.clone()),
        names(&["X", "Y", c, "ScanAngle"]),
        &[],
        &[],
        none.clone(),
    );
    let summarised = [
        "Z",
        "Intensity",
        "ReturnNumber",
        "NumberOfReturns",
        c,
        "Withheld",
        "Synthetic",
    ];
    check(
        form("summarise", json!({})),
        names(&summarised),
        &[],
        &[],
        none.clone(),
    );
    // `count` reads nothing (DM-6).
    let metrics =
        json!({"filter": ["UserData > 1"], "metrics": ["gpstime_max", "u_count", "foo_count"]});
    let mut reads = summarised.to_vec();
    reads.extend(["UserData", "gpstime"]);
    check(
        form("summarise", metrics),
        names(&reads),
        &[],
        &[],
        none.clone(),
    );
    check(
        form("filter", filter.clone()),
        names(&[c, "ScanAngle"]),
        &[],
        &[],
        none.clone(),
    );
    // Without a filter no value is kept, so that none is read.
    let edit = "edit_attribute";
    check(
        form(edit, json!({})),
        none.clone(),
        &["Intensity"],
        &[],
        none.clone(),
    );
    check(
        form(edit, json!({"filter": ["class == 2"]})),
        names(&[c, "Intensity"]),
        &["Intensity"],
        &[],
        none.clone(),
    );
    check(
        form("add_attribute", json!({})),
        none.clone(),
        &[],
        &["A"],
        none.clone(),
    );
    check(
        form("add_rgb", json!({})),
        none.clone(),
        &[],
        &["R", "G", "B"],
        none.clone(),
    );
    check(
        form("remove_rgb", json!({})),
        none.clone(),
        &[],
        &[],
        names(&["R", "G", "B"]),
    );
    check(
        form("remove_attribute", json!({"name": "Withheld"})),
        none.clone(),
        &[],
        &[],
        names(&["Withheld"]),
    );
    let kept = form("keep_attributes", json!({"keep": ["Intensity", "foo"]}));
    for (name, removed) in [("X", false), ("Intensity", false), ("intensity", true)] {
        assert_eq!(kept.attributes.removes.contains(name), removed, "{name}");
    }
    assert!(!kept.attributes.removes.is_empty());
    let raster = json!({"method": ["i_mean", "count"], "filter": ["class == 2"]});
    check(
        form("rasterize", raster),
        names(&["X", "Y", c, "Intensity"]),
        &[],
        &[],
        none.clone(),
    );
    let written = form("write_las", filter);
    assert!(written.attributes.reads.contains("anything"));
    for name in ["info", "set_crs", "stop_if", "nothing"] {
        check(form(name, json!({})), none.clone(), &[], &[], none.clone());
    }
}

/// EN-12, and D208 for `head n`, `info` and the buffers in a merged file.
#[test]
fn what_prevents_the_split_of_a_chunk() {
    let file = Some(KeepsChunks::FilePerChunk);
    for (name, more, expected) in [
        ("reader", json!({}), None),
        (
            "reader",
            json!({"filter": ["-depth 3", "class == 2"]}),
            None,
        ),
        (
            "reader",
            json!({"filter": ["head 5"]}),
            Some(KeepsChunks::Head),
        ),
        ("info", json!({}), None),
        ("summarise", json!({}), None),
        (
            "summarise",
            json!({"metrics": ["count"]}),
            Some(KeepsChunks::ValuePerChunk),
        ),
        ("stop_if", json!({}), Some(KeepsChunks::StopIf)),
        ("nothing", json!({"read": true}), None),
        ("filter", json!({}), None),
        ("write_las", json!({"output": "a.las"}), None),
        ("write_las", json!({"output": "*.las"}), file),
        (
            "write_las",
            json!({"output": "a.las", "keep_buffer": true}),
            Some(KeepsChunks::BufferOfChunk),
        ),
        (
            "write_las",
            json!({"output": "*.las", "keep_buffer": true}),
            file,
        ),
        ("write_las", json!({"output": "a_{XMIN}.laz"}), file),
        ("write_las", json!({"output": "a_{xmin}.laz"}), None),
        ("rasterize", json!({}), None),
        ("rasterize", json!({"output": "a.tif"}), None),
        ("rasterize", json!({"output": "a_{CHUNKNAME}.tif"}), file),
        ("rasterize", json!({"output": "a.VRT"}), file),
        ("rasterize", json!({"output": "a.vrt.tif"}), None),
    ] {
        assert_eq!(
            form(name, more.clone()).keeps_chunks,
            expected,
            "{name} {more}"
        );
    }
}

#[test]
fn a_raster_streams_and_needs_a_buffer_as_fx_13_and_fx_15_say() {
    let of = |res: f64, window: f64, method: &[&str], output: &str| {
        let stage = stages::rasterize(res, window, method, &[], output, None).unwrap();
        let description = Description::of(&stage);
        (description.loads, description.buffer)
    };
    let streamed = ["max", "min", "count", "z_max", "z_min"];
    for window in [2.0, 0.0, -7.0, 1.5] {
        assert_eq!(of(2.0, window, &streamed, "a.tif"), (None, None));
        // As in lasR, by the name: these take the default value (FX-14).
        for method in ["Z_max", "z_count", "i_max", "p50"] {
            let need = BufferNeed {
                by_query: 2.0,
                by_area: 2.0,
                cell: 2.0,
                metres: 0.0,
            };
            assert_eq!(
                of(2.0, window, &["max", method], "a.tif"),
                (Some(Loads::Metrics), Some(need))
            );
        }
    }
    // h is 2.
    let need = |by_area| BufferNeed {
        by_query: 4.0,
        by_area,
        cell: 2.0,
        metres: 0.0,
    };
    for (output, by_area) in [("a.tif", 6.0), ("", 6.0), ("*.tif", 4.0), ("a.vrt", 4.0)] {
        assert_eq!(
            of(2.0, 6.0, &["max"], output),
            (Some(Loads::Window), Some(need(by_area))),
            "{output}"
        );
    }
}

/// The surface of a chunk is made of all its points, with those of 20 m around it
/// (ST-16, D307).
#[test]
fn a_surface_loads_the_points_of_20_metres_around() {
    let of = |more: Value| form("spikefree", more);
    let found = of(json!({"res": 2, "output": "a.tif", "filter": ["UserData > 1"]}));
    assert_eq!(found.loads, Some(Loads::Surface));
    assert_eq!(found.one_per_chunk, Some(OnePerChunk::Triangulation));
    assert_eq!(found.buffer, Some(BufferNeed::of_metres(20.0)));
    let read = names(&["X", "Y", "Z", "UserData"]);
    assert_eq!(found.attributes.reads, read);
    assert!(!found.needs_order);
    assert_eq!(found.result_key, Some("spikefree"));
    // With a byte that says whether a cell is in the region of a chunk (D357).
    assert_eq!((found.memory.per_area, found.keeps_chunks), (2.25, None));
    // A coordinate of each axis and the filter. The kernel says what the surface takes.
    assert_eq!(found.memory.per_point, 12.0 + 0.125);
    let of_surface = found.memory.surface.unwrap();
    assert_eq!(
        (of_surface.freeze_distance, of_surface.height_buffer),
        (0.5, 0.5)
    );
    let file = of(json!({"res": 2, "output": "a_*.tif"}));
    assert_eq!(file.keeps_chunks, Some(KeepsChunks::FilePerChunk));
    assert_eq!(file.memory.per_area, 3.25);
    assert_eq!(of(json!({})).result_key, None);
}

/// ST-19: what `classify_with_ptd` reads, and the buffer that it needs, in metres
/// whatever its parameters (D253).
#[test]
fn the_ground_is_found_in_the_chunk_and_its_buffer() {
    let found = form(
        "classify_with_ptd",
        json!({"buffer_size": 5, "res": 100, "filter": ["UserData > 1"]}),
    );
    assert_eq!(found.loads, Some(Loads::Densification));
    let reads = ["X", "Y", "Z", "Classification", "UserData"];
    assert_eq!(found.attributes.reads, names(&reads));
    let writes = found.attributes.writes.iter().map(String::as_str);
    assert!(writes.eq(["Classification"]));
    assert_eq!(found.buffer, Some(BufferNeed::of_metres(30.0)));
    assert_eq!((found.result_key, found.keeps_chunks), (None, None));
    assert_eq!(found.memory.densification.unwrap().res, 100.0);
    assert_eq!(found.one_per_chunk, Some(OnePerChunk::Triangulation));
}

/// 8.3, as far as it is built: what the stages on voxels and cells read, and the buffer
/// that they need.
#[test]
fn stages_on_voxels_and_cells() {
    let xyz = ["X", "Y", "Z"];
    let plus = |more: &[&str]| names(&[&xyz[..], more].concat());
    let class = "Classification";
    let filter = ["UserData > 1"];
    for (name, more, reads, reach) in [
        ("sampling_voxel", json!({"res": 3}), names(&xyz), 3.0),
        (
            "sampling_voxel",
            json!({"res": 3, "filter": filter}),
            plus(&["UserData"]),
            3.0,
        ),
        // In a random order the rank of a point is made of its Z too.
        ("sampling_pixel", json!({"res": 3}), names(&xyz), 3.0),
        (
            "sampling_pixel",
            json!({"res": 3, "method": "min", "use_attribute": "i"}),
            names(&["X", "Y", "Intensity"]),
            3.0,
        ),
        (
            "sampling_poisson",
            json!({"distance": 3}),
            names(&xyz),
            15.0,
        ),
        (
            "sampling_poisson",
            json!({"distance": 3, "shuffle_size": 0}),
            names(&xyz),
            3.0,
        ),
        ("filter_grid", json!({"res": 3}), names(&xyz), 3.0),
        (
            "keep_latest",
            json!({"res": 3}),
            names(&["X", "Y", "gpstime"]),
            3.0,
        ),
        (
            "classify_with_ivf",
            json!({"res_x": 2, "res_y": 3, "res_z": 9}),
            plus(&[class]),
            6.0,
        ),
    ] {
        let found = form(name, more.clone());
        let loads = match name {
            "sampling_poisson" => Loads::Neighbours,
            _ => Loads::Cells,
        };
        assert_eq!(found.loads, Some(loads), "{name}");
        assert_eq!(found.attributes.reads, reads, "{name} {more}");
        let buffer = found.buffer.unwrap();
        // Beyond a disc the corner of a cell is as far as its diagonal (FX-17).
        let of_disc = match name {
            "sampling_poisson" => reach,
            "classify_with_ivf" => 2.0 * 2_f64.hypot(3.0),
            _ => 3_f64.hypot(3.0),
        };
        assert_eq!(
            (buffer.by_query, buffer.by_area),
            (of_disc, reach),
            "{name}"
        );
        assert_eq!(buffer.metres, 0.0);
        assert_eq!(buffer.cell, 3.0, "{name}");
        let writes = found.attributes.writes.iter().map(String::as_str);
        let expected = (name == "classify_with_ivf").then_some(class);
        assert!(writes.eq(expected), "{name}");
        assert_eq!((found.result_key, found.keeps_chunks), (None, None));
    }
    // What a `callback` gives is all that it reads (ST-44).
    let all = Names::AllBut(std::collections::BTreeSet::new());
    for (expose, reads) in [
        (json!("xyz"), names(&["X", "Y", "Z"])),
        (
            json!("RtCNz"),
            names(&["R", "gpstime", "ScannerChannel", "NIR", "Z"]),
        ),
        (
            json!(["t", "HAG", "Classification"]),
            names(&["gpstime", "HAG", "Classification"]),
        ),
        (json!("x*"), all.clone()),
        (json!("E"), all.clone()),
        (json!("0"), all.clone()),
        (json!("z9"), all),
    ] {
        let found = form("callback", json!({"expose": expose}));
        assert_eq!(found.attributes.reads, reads, "{expose}");
        assert_eq!((found.loads, found.buffer), (Some(Loads::Caller), None));
        assert_eq!(found.result_key, Some("callback"));
        assert!(!found.streams() && found.needs_order);
    }
    let sort = form("sort", json!({}));
    assert_eq!((sort.loads, sort.buffer), (Some(Loads::Order), None));
    assert_eq!(sort.attributes.reads, names(&["X", "Y"]));
    let nothing = form("sort", json!({"spatial": false}));
    assert_eq!((nothing.loads, nothing.buffer), (None, None));
    assert!(nothing.attributes.reads.is_empty() && nothing.reads_points);
}

/// 8.3 and 8.5: what `classify_with_csf` reads, the buffer that it needs, and the memory
/// of its cloth.
#[test]
fn a_cloth_is_laid_on_the_chunk_and_its_buffer() {
    let found = form(
        "classify_with_csf",
        json!({"cloth_resolution": 0.1, "filter": ["UserData > 1"]}),
    );
    assert_eq!(found.loads, Some(Loads::Cloth));
    let reads = ["X", "Y", "Z", "Classification", "UserData"];
    assert_eq!(found.attributes.reads, names(&reads));
    let writes = found.attributes.writes.iter().map(String::as_str);
    assert!(writes.eq(["Classification"]));
    // As lasR computes it, in single precision, without the tolerance of cells.
    let width = 5.0 * f64::from(0.1f32);
    let buffer = found.buffer.unwrap();
    assert_eq!(
        (buffer.by_query, buffer.by_area, buffer.cell),
        (width, width, 0.0)
    );
    assert_eq!((found.result_key, found.keeps_chunks), (None, None));
    assert_eq!(found.memory.cloth.unwrap().cloth_resolution, 0.1);
    // D333: no buffer makes up for a cloth of its own.
    assert_eq!(found.one_per_chunk, Some(OnePerChunk::Cloth));
    for name in ["reader", "summarise", "write_las", "rasterize", "nothing"] {
        assert_eq!(form(name, json!({})).one_per_chunk, None, "{name}");
    }
}

/// 8.3: what the stages that classify noise read, write and need.
#[test]
fn stages_that_classify_noise() {
    let class = "Classification";
    for (name, more, need) in [
        ("classify_with_sor", json!({}), BufferNeed::of_metres(10.0)),
        (
            "classify_with_ipf",
            json!({"radius": 2.5}),
            BufferNeed {
                cell: 2.5,
                ..BufferNeed::of(2.5)
            },
        ),
    ] {
        let mut more = more;
        more["filter"] = json!(["UserData > 1"]);
        let found = form(name, more);
        assert_eq!(found.loads, Some(Loads::Neighbours));
        assert_eq!(
            found.attributes.reads,
            names(&["X", "Y", "Z", class, "UserData"])
        );
        assert!(found.attributes.writes.iter().eq([class]));
        assert_eq!(found.buffer, Some(need));
        assert_eq!((found.result_key, found.keeps_chunks), (None, None));
        assert_eq!(found.product, Product::None);
        // D333: only the threshold is that of the chunk.
        let one = (name == "classify_with_sor").then_some(OnePerChunk::Threshold);
        assert_eq!(found.one_per_chunk, one);
    }
}

/// ST-35: what a stage that finds the shape of neighbours reads, writes and needs.
#[test]
fn stages_that_find_shapes() {
    let ten = BufferNeed::of_metres(10.0);
    let radius = |r: f64| BufferNeed {
        cell: r,
        ..BufferNeed::of(r)
    };
    for (more, need, needs_order) in [
        (json!({"k": 8}), ten, true),
        (json!({"k": 0, "r": 2.5}), radius(2.5), false),
        (json!({"k": 8, "r": 2.5}), radius(2.5), true),
    ] {
        let mut more = more;
        more["features"] = json!("ns");
        let all = form("svd", more.clone());
        assert_eq!(all.loads, Some(Loads::Neighbours));
        assert_eq!((all.buffer, all.needs_order), (Some(need), needs_order));
        assert_eq!((all.one_per_chunk, all.keeps_chunks), (None, None));
        let given = ["normalX", "normalY", "normalZ", "sphericity"];
        assert!(all.attributes.writes.iter().eq(given));
        assert_eq!(all.attributes.adds.len(), 4);
        assert_eq!(all.attributes.reads, names(&["X", "Y", "Z"]));
        // The others keep what an earlier stage or the source gave them.
        more["filter"] = json!(["UserData > 1"]);
        let mut read = vec!["X", "Y", "Z", "UserData"];
        read.extend(given);
        assert_eq!(form("svd", more).attributes.reads, names(&read));
    }
    // Without features nothing is done.
    let none = form("svd", json!({"k": 8}));
    assert!(none.streams() && none.buffer.is_none());
}

/// ST-36: the metrics of the points around trees.
#[test]
fn a_stage_that_measures_around_trees() {
    let of = |more: Value| {
        let mut stage = json!({"algoname": "neighborhood_metrics", "connect": "t",
            "metrics": ["z_mean", "i_max", "count"]});
        let more = more.as_object().unwrap().clone();
        stage.as_object_mut().unwrap().extend(more);
        let pipeline = json!({"pipeline": [
            {"algoname": "build_catalog", "files": "a.las"},
            {"algoname": "reader"},
            {"algoname": "local_maximum", "ws": 5, "uid": "t"},
            stage,
        ]});
        describe(&read(&pipeline).unwrap().pipeline).pop().unwrap()
    };
    let radius = BufferNeed {
        cell: 2.5,
        ..BufferNeed::of(2.5)
    };
    for (more, need) in [
        (json!({"k": 8}), BufferNeed::of_metres(10.0)),
        (json!({"r": 2.5}), radius),
        (json!({"k": 8, "r": 2.5}), radius),
    ] {
        let mut more = more;
        let found = of(more.clone());
        assert_eq!((found.buffer, found.needs_order), (Some(need), true));
        assert_eq!(found.loads, Some(Loads::Neighbours));
        assert_eq!((found.result_key, found.keeps_chunks), (None, None));
        assert_eq!(found.attributes.reads, names(&["X", "Y", "Z", "Intensity"]));
        assert!(found.attributes.writes.is_empty() && found.attributes.adds.is_empty());
        assert!((17.0..19.0).contains(&found.memory.per_point));
        more["filter"] = json!(["UserData > 1"]);
        more["output"] = json!("*_a.geojson");
        let found = of(more);
        let reads = names(&["X", "Y", "Z", "Intensity", "UserData"]);
        assert_eq!(found.attributes.reads, reads);
        assert_eq!(found.result_key, Some("neighborhood_metrics"));
        assert!(found.keeps_chunks.is_some());
    }
}

/// ST-31: what `local_maximum` reads, writes and needs, among points and among cells.
#[test]
fn the_tops_of_trees() {
    let table = json!({"ws_lut": [2, 9, 5], "filter": ["UserData > 1"],
        "use_attribute": "Amplitude", "store_in_attribute": "top"});
    let found = form("local_maximum", table);
    // Half of the largest window, wherever it is in the table.
    let need = BufferNeed {
        cell: 4.5,
        ..BufferNeed::of(4.5)
    };
    assert_eq!(found.buffer, Some(need));
    assert_eq!(found.loads, Some(Loads::Neighbours));
    let expected = names(&["X", "Y", "Z", "Amplitude", "UserData"]);
    assert_eq!(found.attributes.reads, expected);
    assert!(found.attributes.writes.iter().eq(["top"]));
    assert_eq!((found.product, found.result_key), (Product::Trees, None));
    assert!(found.memory.per_point > 0.0);
    let more = json!({"record_attributes": true, "output": "a.geojson"});
    let found = form("local_maximum", more);
    let expected = [
        "X",
        "Y",
        "Z",
        "Intensity",
        "gpstime",
        "ReturnNumber",
        "Classification",
        "ScanAngle",
    ];
    assert_eq!(found.attributes.reads, names(&expected));
    assert_eq!(found.result_key, Some("local_maximum"));

    let pipeline = json!({"pipeline": [
        {"algoname": "build_catalog", "files": "a.las"},
        {"algoname": "reader"},
        {"algoname": "rasterize", "res": 2, "method": "max", "uid": "r"},
        {"algoname": "local_maximum", "ws": 7, "connect": "r"},
    ]});
    let found = describe(&read(&pipeline).unwrap().pipeline).pop().unwrap();
    assert_eq!(found.loads, Some(Loads::Connection));
    // A cell more, for those that the window touches.
    let need = BufferNeed {
        cell: 2.0,
        ..BufferNeed::of(5.5)
    };
    assert_eq!(found.buffer, Some(need));
    assert!(!found.needs_order && found.attributes.reads == names(&[]));
    assert!(found.memory.per_area > 0.0 && found.memory.per_point == 0.0);
}

/// ST-39: what the rules by depth ask for beside the points, and how far it looks.
#[test]
fn the_tops_of_layers() {
    let found = form("multichm", json!({"ws_lut": [2, 9, 5], "res": 0.5}));
    let need = |reach: f64| BufferNeed {
        cell: 0.5,
        ..BufferNeed::of(reach + std::f64::consts::SQRT_2 * 0.5)
    };
    // Two trees that exclude each other in space, and half of the largest window.
    assert_eq!(found.buffer, Some(need(10.0 + 4.5)));
    assert_eq!(found.attributes.reads, names(&["X", "Y", "Z"]));
    assert_eq!((found.product, found.result_key), (Product::Trees, None));
    assert_eq!(found.one_per_chunk, None);
    let deep = json!({"ws": 2, "res": 0.5, "depth_max": 8, "near_2d": 6, "cover_min": 0.5,
        "filter": ["UserData > 1"], "output": "a.geojson"});
    let found = form("multichm", deep);
    assert_eq!(found.buffer, Some(need(12.0 + 3.0)));
    let expected = names(&["X", "Y", "Z", "ReturnNumber", "UserData"]);
    assert_eq!(found.attributes.reads, expected);
    assert_eq!(found.result_key, Some("multichm"));
    assert!(found.one_per_chunk.is_some());
}

#[test]
fn what_depends_on_the_order_of_the_points() {
    for (name, more, expected) in [
        ("reader", json!({"filter": ["head 5"]}), true),
        ("reader", json!({"filter": ["-keep_every_nth 5"]}), false),
        ("summarise", json!({}), false),
        (
            "summarise",
            json!({"metrics": ["z_p95", "i_max", "count"]}),
            false,
        ),
        ("summarise", json!({"metrics": ["i_max", "z_cv"]}), true),
        ("rasterize", json!({"method": ["max"]}), false),
        ("rasterize", json!({"method": ["i_mean"]}), true),
        ("write_las", json!({}), true),
        ("filter", json!({}), false),
        ("triangulate", json!({}), false),
        ("triangulate", json!({"use_attribute": "Intensity"}), false),
        ("classify_with_ptd", json!({}), true),
        // Of equal points the first counts.
        ("sampling_voxel", json!({}), true),
        ("sampling_pixel", json!({}), true),
        ("sampling_poisson", json!({}), true),
        ("filter_grid", json!({}), true),
        ("classify_with_ivf", json!({}), true),
        ("sort", json!({}), true),
        ("sort", json!({"spatial": false}), false),
        ("classify_with_csf", json!({}), true),
        ("classify_with_sor", json!({}), true),
        ("classify_with_ipf", json!({}), false),
        ("local_maximum", json!({}), true),
    ] {
        assert_eq!(
            form(name, more.clone()).needs_order,
            expected,
            "{name} {more}"
        );
    }
}

#[test]
fn the_memory_grows_with_what_a_stage_holds() {
    let memory = |name, more| form(name, more).memory;
    let filter = json!({"filter": ["Z > 1"]});
    // Bytes for each point: a filter has one bit, `add_attribute` an `int`,
    // `add_rgb` three `u16`, metrics two `f64`, a raster that cannot stream the
    // cell and the place of the point too.
    for (name, more, per_point, compacts) in [
        ("reader", json!({}), 0.0, true),
        ("reader", filter.clone(), 0.125, true),
        ("filter", json!({}), 0.0, true),
        ("filter", filter.clone(), 0.125, true),
        ("info", json!({}), 0.0, false),
        ("nothing", json!({"read": true}), 0.0, false),
        ("set_crs", json!({}), 0.0, false),
        ("transform_crs", json!({"epsg": 4326}), 0.0, true),
        ("stop_if", json!({}), 0.0, false),
        ("edit_attribute", json!({}), 0.0, false),
        ("edit_attribute", filter.clone(), 0.125, false),
        ("add_attribute", json!({}), 4.0, false),
        ("add_rgb", json!({}), 6.0, false),
        ("remove_attribute", json!({}), 0.0, false),
        ("remove_attributes", json!({}), 0.0, false),
        ("keep_attributes", json!({}), 0.0, false),
        ("remove_rgb", json!({}), 0.0, false),
        ("summarise", json!({}), 0.0, false),
        ("summarise", json!({"metrics": ["z_p95"]}), 16.0, false),
        ("rasterize", json!({"method": ["max"]}), 24.0, false),
        ("rasterize", json!({"method": ["z_mean"]}), 36.0, false),
        ("write_las", filter.clone(), 0.125, false),
        ("triangulate", filter.clone(), 4.125, false),
        ("classify_with_ptd", filter.clone(), 8.375, false),
        // FX-17, a voxel for each point.
        ("sampling_voxel", filter.clone(), 40.125, true),
        ("sampling_pixel", json!({}), 40.0, true),
        ("sampling_pixel", json!({"method": "max"}), 48.0, true),
        ("sampling_poisson", json!({}), 100.0, true),
        ("filter_grid", json!({}), 40.0, true),
        ("classify_with_ivf", json!({}), 100.0, false),
        ("sort", json!({}), 40.0, true),
        ("sort", json!({"spatial": false}), 0.0, false),
        ("classify_with_csf", filter.clone(), 25.5, false),
    ] {
        let found = memory(name, more.clone());
        assert_eq!(
            (found.per_point, found.compacts),
            (per_point, compacts),
            "{name} {more}"
        );
    }
    assert_eq!(memory("triangulate", json!({})).product_per_point, 70.5);
    // The tree and the values of the vertices, with these as they are sorted, and later the
    // new values; a point without a value goes, but not with `=`.
    for (more, compacts) in [
        (json!({}), true),
        (json!({"operator": "=", "store_in_attribute": "Z"}), false),
    ] {
        let mut taker = json!({"algoname": "transform_with", "connect": "t"});
        taker
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let text = json!({"pipeline": [
            {"algoname": "build_catalog", "files": ["a.las"]},
            {"algoname": "reader"},
            {"algoname": "triangulate", "uid": "t", "max_edge": 0, "use_attribute": "Z"},
            taker,
        ]});
        let found = describe_with(&read(&text).unwrap().pipeline, |_| None).remove(2);
        assert_eq!(
            (found.memory.per_point, found.memory.compacts),
            (38.0, compacts)
        );
        assert_eq!((found.buffer, found.loads), (None, Some(Loads::Connection)));
    }
    // FX-23 and FX-24, with the points that are found.
    for (name, least, most) in [
        ("classify_with_sor", 34.0, 34.2),
        ("classify_with_ipf", 20.0, 20.2),
    ] {
        let found = memory(name, json!({})).per_point;
        assert!((least..most).contains(&found), "{name} {found}");
        let filtered = memory(name, filter.clone()).per_point;
        assert_eq!(filtered, found + 0.125, "{name}");
    }
    // FX-35: the values of a point while all are found, in 1, 2, 4 .. 32 places, in the
    // pieces of the threads and together, and those that it gets.
    let shapes = |features| memory("svd", json!({"k": 8, "features": features})).per_point;
    let one = shapes("s");
    assert!((29.9..30.1).contains(&one), "{one}");
    for (features, places, given) in [("sl", 2.0, 2.0), ("Es", 4.0, 4.0), ("*", 32.0, 23.0)] {
        let (more, expected) = (
            shapes(features) - one,
            8.0 * (places - 1.0) + 4.0 * (given - 1.0),
        );
        assert!((more - expected).abs() < 0.001, "{features}: {more}");
    }
    // The widest column, and the flags twice.
    let mut schema = Schema::new(Scaling::IDENTITY, Scaling::IDENTITY, Scaling::IDENTITY);
    let deleted = memory("filter", filter);
    assert_eq!(deleted.for_schema(&schema), 6.125);
    schema.push(canonical::GPS_TIME).unwrap();
    schema.push(canonical::INTENSITY).unwrap();
    assert_eq!(deleted.for_schema(&schema), 10.125);
    assert_eq!(memory("add_rgb", json!({})).for_schema(&schema), 6.0);
    let raster = |res| {
        memory(
            "rasterize",
            json!({"res": res, "method": ["max", "min"], "output": "a.tif"}),
        )
    };
    assert_eq!((raster(1).patch_per_area, raster(1).per_area), (8.0, 0.0));
    assert_eq!(
        (raster(2).patch_per_area, raster(2).patch_per_point),
        (2.0, 16.0)
    );
}

/// Every stage of every pipeline of the corpus that can be read, in the
/// order of the pipeline and under its identifier.
#[test]
fn the_stages_of_the_corpus_are_described() {
    let mut stages = 0;
    for (name, file) in cases() {
        let Ok(document) = read(&load(&file)) else {
            continue;
        };
        let pipeline = document.pipeline;
        // The files of rasters are not there.
        let described = describe_with(&pipeline, |_| Some([10.0; 2]));
        assert_eq!(described.len(), pipeline.stages().len(), "{name}");
        let all = pipeline.stages().iter().zip(&described);
        for (index, (stage, description)) in all.enumerate() {
            stages += 1;
            // What a connection adds is tested in `connect`.
            if pipeline.connections(index).is_empty() && !pipeline.is_taken(index) {
                assert_eq!(description, &Description::of(stage), "{name}");
            }
            assert_eq!(description.uid.as_deref(), stage.uid());
            assert_eq!(description.name, stage.operation().algoname());
            // Its filter is read, whatever the stage.
            for attribute in stage.filter().attributes() {
                assert!(description.attributes.reads.contains(&attribute));
            }
        }
    }
    assert!(stages > 300, "{stages}");
    let alone = Stage::new(Operation::Info, Vec::new(), "").unwrap();
    assert_eq!(Description::of(&alone).uid, None);
}
