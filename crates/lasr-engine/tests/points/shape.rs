//! `svd` (FX-35, ST-35) on the engine of the product: in one chunk and in many, with what
//! it says of neighbours that a chunk does not see, and against what lasR wrote. The
//! shapes themselves are tested in `lasr-algo`.

use lasr_core::PointCloud;
use lasr_core::flags::BUFFERED;
use serde_json::{Value, json};

use super::cases::SHAPES;
use super::golden;
use super::noise::{Done, FILE, ONE, TILES, around, core, files, run, try_run};
use super::pipeline::corpus;
use super::stages::sorted;

fn svd(k: usize, r: f64, features: &str) -> Value {
    json!({"algoname": "svd", "k": k, "r": r, "features": features})
}

/// What a run says of points that may have nearer neighbours.
fn open(done: &Done) -> Vec<u64> {
    let told = done.told.iter();
    let texts = told.filter(|text| text.contains("may have nearer neighbours"));
    let numbers = texts.map(|text| {
        let words = text.split_once(": ").unwrap().1;
        words.split(' ').next().unwrap().parse().unwrap()
    });
    numbers.collect()
}

/// The values of an attribute of the points of the core of all chunks.
fn values(clouds: &[PointCloud], name: &str) -> Vec<f64> {
    let of = |cloud: &PointCloud| {
        let values = golden::attribute_values(cloud, name).unwrap_or_else(|| panic!("no {name}"));
        let values = values.map_or_else(|v| v, |v| v.into_iter().map(|v| v as f64).collect());
        let all = values.into_iter().zip(cloud.flags());
        let core = all.filter(|(_, flags)| **flags & BUFFERED == 0);
        core.map(|(value, _)| value).collect::<Vec<_>>()
    };
    clouds.iter().flat_map(of).collect()
}

/// Every attribute to the bit, in chunks by file, by squares and by pieces that are
/// turned, with any number of threads.
#[test]
fn many_chunks_give_the_shapes_of_one() {
    let half = 0.5f64.sqrt();
    let turn = json!({"algoname": "load_matrix", "uid": "turn", "matrix": [
        half, -half, 0, 0, half, half, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]});
    let turned = json!({"algoname": "transform_with", "connect": "turn"});
    let mut filtered = svd(6, 0.0, "Ei");
    filtered["filter"] = json!(["ReturnNumber == 1"]);
    for (stages, buffer) in [
        (vec![svd(10, 0.0, "*")], 10.0),
        (vec![svd(0, 2.5, "Csn")], 2.5),
        (vec![svd(7, 2.5, "aplo")], 2.5),
        (vec![filtered], 10.0),
        (vec![turn, turned, svd(5, 0.0, "En")], 10.0),
    ] {
        let of = |chunk, threads| run(&files(&FILE, chunk), &stages, threads);
        let one = of(ONE, 1);
        let points = sorted(core(&one.points));
        assert_eq!(points.len(), 3002);
        for (chunk, threads) in [(17.0, 4), (31.0, 1)] {
            let many = of(chunk, threads);
            assert!(many.points.len() > 3 && many.buffer == buffer);
            assert!(sorted(core(&many.points)) == points, "{stages:?} {chunk}");
            assert_eq!(open(&many), [0; 0]);
        }
        assert_eq!(open(&one), [0; 0]);
    }
}

/// Where the buffer does not hold the neighbours, the run counts the points, and no other
/// has other neighbours than in one chunk.
#[test]
fn neighbours_beyond_the_buffer_are_told() {
    // The tiles have 225 points, some meters apart.
    let stage = [svd(30, 0.0, "E")];
    let one = run(&files(&TILES, ONE), &stage, 2);
    assert_eq!(open(&one), [0; 0]);
    let points = sorted(core(&one.points));
    let mut told = Vec::new();
    for buffer in [0.0, 25.0, 1000.0] {
        for chunk in [0.0, 45.0] {
            let mut catalog = files(&TILES, chunk);
            catalog["buffer"] = json!(buffer);
            let many = run(&catalog, &stage, 2);
            let others = sorted(core(&many.points));
            let same = |row: &Vec<u8>| points.binary_search(row).is_ok();
            let differ = others.iter().filter(|row| !same(row)).count() as u64;
            let open = open(&many).first().copied().unwrap_or(0);
            assert!(
                differ <= open && open <= 225,
                "{buffer} {chunk}: {differ} {open}"
            );
            told.push((differ, open));
        }
    }
    assert!(told[0].0 > 0 && told[1].0 > 0, "{told:?}");
    assert!(told[2].1 < told[0].1 && told[3].1 < told[1].1, "{told:?}");
    assert_eq!(told[4..], [(0, 0); 2]);
    // A radius is the need. Files that are alone have nothing beyond them.
    let within = run(&files(&TILES, 45.0), &[svd(30, 9.0, "E")], 2);
    let mut alone = files(&TILES, 0.0);
    alone["independent_files"] = json!(true);
    let alone = run(&alone, &stage, 2);
    assert_eq!((open(&within), open(&alone)), (vec![], vec![]));
}

/// D344: behind a stage that removes points by those around them, a neighbour in the strip
/// along the edge of what a chunk read, where it may be another point, is told too.
#[test]
fn neighbours_that_were_judged_are_told() {
    let mut all = 0;
    for res in [9, 14] {
        for k in [6, 9] {
            let sampled = json!({"algoname": "sampling_pixel", "res": res, "method": "max"});
            let stages = [sampled, svd(k, 0.0, "E")];
            let points = sorted(core(&run(&files(&TILES, ONE), &stages, 2).points));
            for chunk in [0.0, 45.0] {
                let many = run(&files(&TILES, chunk), &stages, 2);
                let others = sorted(core(&many.points));
                let is_other = |row: &&Vec<u8>| points.binary_search(row).is_err();
                let others = others.iter().filter(is_other).count() as u64;
                let open = open(&many).first().copied().unwrap_or(0);
                assert!(others <= open, "{res} {k} {chunk}: {others} {open}");
                all += others;
            }
        }
    }
    assert!(all > 0);
}

/// The same when a matrix turned the points: the chunks are cut in the coordinates of the
/// files, and the neighbours are looked for in the others.
#[test]
fn neighbours_beyond_the_buffer_of_turned_points_are_told() {
    let (sin, cos) = 0.4f64.sin_cos();
    let turn = json!({"algoname": "load_matrix", "uid": "turn", "matrix": [
        cos, -sin, 0, 0, sin, cos, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]});
    let turned = json!({"algoname": "transform_with", "connect": "turn"});
    let stages = [turn, turned, svd(30, 0.0, "E")];
    let one = run(&files(&TILES, ONE), &stages, 2);
    assert_eq!(open(&one), [0; 0]);
    let points = sorted(core(&one.points));
    for (chunk, buffer) in [(0.0, 0.0), (45.0, 0.0), (45.0, 20.0)] {
        let mut catalog = files(&TILES, chunk);
        catalog["buffer"] = json!(buffer);
        let many = run(&catalog, &stages, 2);
        let others = sorted(core(&many.points));
        let differ = others
            .iter()
            .filter(|row| points.binary_search(row).is_err());
        let (differ, open) = (differ.count() as u64, open(&many));
        assert!(
            differ > 0 && differ <= open[0],
            "{chunk} {buffer}: {differ} {open:?}"
        );
    }
}

/// The buffer that the warning names shows every neighbour, also around a disc, and a
/// little less does not. One that no buffer of a known size helps is told so.
#[test]
fn the_buffer_that_is_named_finds_them() {
    let named = |done: &Done| -> f64 {
        let told = done.told.iter().find(|w| w.contains("may have nearer"));
        let size = told.unwrap().split("; a `buffer` of ").nth(1).unwrap();
        size.strip_suffix(" finds them").unwrap().parse().unwrap()
    };
    // Over the edge between the tiles.
    let disc = json!({"algoname": "reader", "xcenter": [1100.0], "ycenter": [2050.0],
        "radius": [20.0]});
    let mut cases = 0;
    for k in [4, 12, 30] {
        for (chunk, is_disc) in [(0.0, false), (45.0, false), (0.0, true)] {
            let of = |buffer: f64| {
                let mut catalog = files(&TILES, chunk);
                catalog["buffer"] = json!(buffer);
                let mut all = around(&catalog, &[svd(k, 0.0, "E")]);
                if is_disc {
                    all[1] = disc.clone();
                }
                try_run(&all, 2, &|| {}, &|| None).unwrap()
            };
            let few = of(12.0);
            if open(&few).is_empty() || few.told[0].contains("fewer points than it looks for") {
                continue;
            }
            cases += 1;
            let size = named(&few);
            assert!(size > 12.0, "{size}");
            assert_eq!(open(&of(size)), [0; 0], "{k} {chunk} {is_disc}: {size}");
        }
    }
    assert!(cases > 3, "{cases}");
    // No chunk has so many points.
    let many = run(&files(&TILES, 45.0), &[svd(220, 0.0, "E")], 2);
    assert!(many.told[0].contains("; a chunk had fewer points than it looks for"));
}

/// Behind a matrix too, in the coordinates that were read. Behind a stage that judges
/// points no size is named, as the neighbours of its points can be others then.
#[test]
fn the_buffer_that_is_named_behind_other_stages() {
    let half = 0.5_f64.sqrt();
    let turned = [half, -half, 0.0, 5.0, half, half, 0.0, 3.0];
    let shifted = [1.0, 0.0, 0.0, 1.234, 0.0, 1.0, 0.0, 2.345];
    // One that changes distances is for a run of one chunk, such as that of one query.
    let smaller = [0.3, 0.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0];
    let query = json!({"algoname": "reader", "xcenter": [1100.0], "ycenter": [2050.0],
        "radius": [20.0]});
    let (mut named, mut of_queries) = (0, 0);
    for (first, is_query) in [(turned, false), (shifted, false), (smaller, true)] {
        let mut matrix = first.to_vec();
        matrix.extend([0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
        let load = json!({"algoname": "load_matrix", "uid": "m", "matrix": matrix,
            "check": !is_query});
        let move_all = json!({"algoname": "transform_with", "connect": "m"});
        for k in [4, 12, 30] {
            let of = |buffer: f64| {
                let mut catalog = files(&TILES, 0.0);
                catalog["buffer"] = json!(buffer);
                let mut all = around(
                    &catalog,
                    &[load.clone(), move_all.clone(), svd(k, 0.0, "E")],
                );
                if is_query {
                    all[1] = query.clone();
                }
                try_run(&all, 2, &|| {}, &|| None).unwrap()
            };
            let few = of(0.5);
            let Some(told) = few.told.iter().find(|w| w.contains("may have nearer")) else {
                continue;
            };
            let size = told.split("; a `buffer` of ").nth(1).unwrap();
            let size = size.strip_suffix(" finds them").unwrap().parse().unwrap();
            assert_eq!(open(&of(size)), [0; 0], "{first:?} {k}: {size}");
            named += 1;
            of_queries += u32::from(is_query);
        }
    }
    assert!(named > 3 && of_queries > 0, "{named} {of_queries}");

    let sampled = json!({"algoname": "sampling_pixel", "res": 9, "method": "max"});
    let judged = run(&files(&TILES, 0.0), &[sampled, svd(9, 0.0, "E")], 2);
    let told = judged.told.iter().find(|w| w.contains("may have nearer"));
    assert!(
        told.unwrap().ends_with("; a larger `buffer` can find them"),
        "{told:?}"
    );
}

/// One point is told of too.
#[test]
fn one_point_near_an_edge_is_told() {
    let mut catalog = files(&TILES, 0.0);
    catalog["buffer"] = json!(14);
    let done = run(&catalog, &[svd(4, 0.0, "E")], 2);
    assert_eq!(open(&done), [1]);
    let text = ": 1 point may have nearer neighbours than those that were found, beyond the 14 ";
    assert!(done.told[0].contains(text), "{:?}", done.told);
}

/// `normalZ` is never below 0 with `always_up`. Without it, which is the default, it is for
/// some points.
#[test]
fn normals_look_up_when_asked_to() {
    let of = |up: Option<bool>| {
        let mut stage = svd(6, 0.0, "n");
        if let Some(up) = up {
            stage["always_up"] = json!(up);
        }
        let points = run(&files(&FILE, ONE), &[stage], 2).points;
        ["normalX", "normalY", "normalZ"].map(|name| values(&points, name))
    };
    let (up, down) = (of(Some(true)), of(Some(false)));
    assert_eq!(of(None), down);
    assert!(up[2].iter().all(|z| *z >= 0.0));
    let turned = down[2].iter().filter(|z| **z < 0.0).count();
    assert!(turned > 10, "{turned}");
    for axis in 0..3 {
        for (point, (a, b)) in up[axis].iter().zip(&down[axis]).enumerate() {
            let sign = if down[2][point] < 0.0 { -1.0 } else { 1.0 };
            assert_eq!(*a, sign * b, "{axis} {point}");
        }
    }
}

/// The points that the filter leaves out have 0, or what they had before; they are no
/// neighbours either.
#[test]
fn a_filter_leaves_points_out() {
    let mut first = svd(8, 0.0, "si");
    first["filter"] = json!(["ReturnNumber == 1"]);
    let of = |stages: &[Value]| run(&files(&FILE, ONE), stages, 3).points;
    let some = of(&[first.clone()]);
    let returns = values(&some, "ReturnNumber");
    let [found, slopes] = ["sphericity", "inclination"].map(|name| values(&some, name));
    let left_out = returns.iter().filter(|&&number| number != 1.0).count();
    assert!(left_out > 100 && left_out < 2900);
    for ((number, a), b) in returns.iter().zip(&found).zip(&slopes) {
        assert_eq!(*number != 1.0, *a == 0.0 && *b == 0.0);
    }
    // As if the others were not there.
    let gone = json!({"algoname": "filter", "filter": ["ReturnNumber != 1"]});
    let alone = values(&of(&[gone, svd(8, 0.0, "s")]), "sphericity");
    let kept = returns
        .iter()
        .zip(&found)
        .filter(|(number, _)| **number == 1.0);
    assert!(kept.map(|(_, value)| *value).eq(alone));
    // A second stage writes over the first, for its points alone.
    let mut second = svd(12, 0.0, "s");
    second["filter"] = json!(["ReturnNumber == 2"]);
    let both = values(&of(&[first, second.clone()]), "sphericity");
    let last = values(&of(&[second]), "sphericity");
    let expected = returns.iter().zip(found.iter().zip(&last));
    let expected = expected.map(|(number, (a, b))| if *number == 2.0 { *b } else { *a });
    assert!(expected.eq(both));
}

#[test]
fn what_the_points_have_and_what_is_told_before_a_run() {
    // One of another type is not written over (ST-5).
    let other = json!({"algoname": "add_attribute", "name": "lambda2", "data_type": "double",
                       "description": "of mine"});
    let all = around(&files(&FILE, ONE), &[other, svd(8, 0.0, "E")]);
    let error = try_run(&all, 1, &|| {}, &|| None).err().unwrap();
    assert!(
        error.contains("already have an attribute 'lambda2'"),
        "{error}"
    );
    // Nothing is asked for.
    let none = run(&files(&FILE, 25.0), &[svd(8, 4.0, "")], 1);
    assert_eq!((none.buffer, none.warnings.len()), (0.0, 0));
    // D288: lasR looks as far as the root of `r`.
    let warnings = |r| run(&files(&FILE, ONE), &[svd(0, r, "s")], 1).warnings;
    let [text] = &warnings(4.0)[..] else {
        panic!("one warning")
    };
    assert!(text.contains("within its `r`, 4, where") && text.ends_with("found here with 2"));
    assert_eq!(warnings(1.0), [""; 0]);
}

/// The document of a case.
fn case(id: &str) -> Vec<Value> {
    let quoted = |path: String| {
        let text = json!(path).to_string();
        text[1..text.len() - 1].to_owned()
    };
    let mut text = std::fs::read_to_string(corpus(id)).unwrap();
    if text.contains("@DATA@") {
        let data = std::env::var("LASR_RS_DATA").expect("LASR_RS_DATA");
        text = text.replace("@DATA@", &quoted(data));
    }
    let tests = golden::path("tests/data").to_str().unwrap().to_owned();
    let tests = tests.strip_prefix(r"\\?\").unwrap_or(&tests).to_owned();
    let text = text.replace("@TESTDATA@", &quoted(tests));
    let out = std::env::temp_dir().to_str().unwrap().to_owned();
    let document: Value = serde_json::from_str(&text.replace("@OUT@", &quoted(out))).unwrap();
    document["pipeline"].as_array().unwrap().clone()
}

/// What two numbers may differ in, as a share.
const TOLERANCE: f64 = 1e-5;

/// What this version and lasR give for a case, the core of all chunks each.
fn both(id: &str) -> [Vec<PointCloud>; 2] {
    let ours = try_run(&case(id), 3, &|| {}, &|| None).unwrap_or_else(|e| panic!("{id}: {e}"));
    let file = golden::path(&format!("tests/golden/{id}/features.las"));
    let file = file.to_str().unwrap().to_owned();
    let file = file.strip_prefix(r"\\?\").unwrap_or(&file);
    let theirs = json!({"algoname": "build_catalog", "files": [file]});
    [ours.points, run(&theirs, &[], 1).points]
}

/// Compares a case with the file that lasR wrote. Returns how many points have a shape,
/// and how many have fewer than three neighbours, where lasR has other numbers (V445).
fn agrees(id: &str) -> [usize; 2] {
    let [ours, theirs] = both(id);
    let schema = theirs[0].schema().clone();
    let names: Vec<&str> = schema.attributes().iter().map(|a| a.name()).collect();
    assert!(names.len() > 15);
    let found = ours[0].schema();
    // As lasR has them, in its order.
    let features = lasr_algo::shape::Features::parse("*").unwrap();
    let is_feature = |name: &&str| features.names().any(|of| of == *name);
    let given: Vec<&str> = names.iter().copied().filter(is_feature).collect();
    let mine = found
        .attributes()
        .iter()
        .map(|a| a.name())
        .filter(is_feature);
    assert!(mine.eq(given.iter().copied()), "{id}");
    for name in ["X", "Y", "Z", "Intensity"] {
        assert_eq!(values(&ours, name), values(&theirs, name), "{id}");
    }
    let of = |clouds: &[PointCloud]| -> Vec<Vec<f64>> {
        given.iter().map(|name| values(clouds, name)).collect()
    };
    let (ours, theirs) = (of(&ours), of(&theirs));
    let place = |name: &str| given.iter().position(|of| *of == name);
    let mut counts = [0; 2];
    for point in 0..ours[0].len() {
        // What is not a number tells that there is no shape.
        let is_none = place("sphericity").or(place("linearity"));
        if ours[is_none.unwrap()][point].is_nan() {
            for (name, column) in given.iter().zip(&ours) {
                let is_sum =
                    name.starts_with("lambda") || ["eigensum", "omnivariance"].contains(name);
                let value = column[point];
                assert!(
                    if is_sum { value == 0.0 } else { value.is_nan() },
                    "{id}: {name}"
                );
            }
            counts[1] += 1;
            continue;
        }
        counts[0] += 1;
        let first = place("lambda1").or(place("eigensum"));
        let first = first.map_or(1.0, |place| ours[place][point]);
        // Whether λ3 is 0 but for the rounding of lasR.
        let third = ["sphericity", "curvature"].into_iter().find_map(place);
        let is_flat = third.is_some_and(|place| ours[place][point] < 1e-12);
        for (at, name) in given.iter().enumerate() {
            let (a, b) = (ours[at][point], theirs[at][point]);
            let is_direction = name.starts_with("coeff") || name.starts_with("normal");
            let (off, of) = match *name {
                // Up to the sign of the whole, below.
                _ if is_direction => (a.abs() - b.abs(), 1.0),
                // The root of what is nearly 0, or below it.
                "omnivariance" if is_flat && b.is_nan() => (0.0, 0.0),
                "omnivariance" if is_flat => (b, first),
                "lambda1" | "lambda2" | "lambda3" if a < 1e-12 * first => (b, first),
                "lambda1" | "lambda2" | "lambda3" | "omnivariance" | "eigensum" => (a - b, a),
                "sphericity" | "curvature" if !is_flat => (a - b, a),
                "inclination" => (a - b, 90.0),
                _ => (a - b, 1.0),
            };
            let holds = off.abs() <= TOLERANCE * of;
            assert!(holds, "{id}, {point}, {name}: {a} {b}");
        }
        for of in [
            ["coeff00", "coeff10", "coeff20"],
            ["coeff01", "coeff11", "coeff21"],
            ["coeff02", "coeff12", "coeff22"],
            ["normalX", "normalY", "normalZ"],
        ] {
            let Some(places) = of
                .iter()
                .map(|name| place(name))
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            let along: f64 = places
                .iter()
                .map(|&at| ours[at][point] * theirs[at][point])
                .sum();
            assert!(
                (along.abs() - 1.0).abs() < TOLERANCE,
                "{id}, {point}: {of:?}"
            );
            // With `always_up` lasR's looks up too.
            assert!(id != "svd_letters" || along > 0.0, "{id}, {point}");
        }
    }
    println!("{id}: {counts:?}");
    counts
}

#[test]
fn few_neighbours_beside_lasr() {
    let [shapes, few] = agrees("svd_few");
    assert!(shapes > 0 && few > 0 && shapes + few == 30);
}

#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_the_shapes_are_those_of_lasr() {
    for id in SHAPES.into_iter().filter(|id| *id != "svd_chunks") {
        assert!(agrees(id)[0] > 0);
    }
    // lasR reads no buffer (V394): only near the edges it has other neighbours.
    let [ours, theirs] = both("svd_chunks").map(|points| {
        let of = |name| values(&points, name);
        let mut rows: Vec<_> = (of("X").into_iter().zip(of("Y")).zip(of("Z")))
            .zip(of("lambda1"))
            .collect();
        rows.sort_by(|a, b| a.partial_cmp(b).unwrap());
        rows
    });
    let pairs = || ours.iter().zip(&theirs);
    assert!(ours.len() == theirs.len() && pairs().all(|(a, b)| a.0 == b.0));
    let others = pairs().filter(|(a, b)| (a.1 - b.1).abs() > TOLERANCE * a.1);
    let others = others.count();
    println!("svd_chunks: {others} others of {}", ours.len());
    assert!(others > 0 && others * 3 < ours.len());
}

/// The exit of P4c-4: 37,657 points in chunks of 50 m, every attribute to the bit.
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_many_chunks_give_the_shapes_of_one() {
    let mut all = case("svd_nearest");
    // The whole file.
    all[1] = json!({"algoname": "reader"});
    all[0]["buffer"] = json!(0);
    let mut of = |chunk: f64| {
        all[0]["chunk"] = json!(chunk);
        try_run(&all, 4, &|| {}, &|| None).unwrap()
    };
    let (one, many) = (of(0.0), of(50.0));
    assert_eq!((one.points.len(), many.buffer), (1, 10.0));
    assert!(many.points.len() > 3);
    let [a, b] = [&one, &many].map(|done| sorted(core(&done.points)));
    assert!(a.len() == 37_657 && a == b);
    println!("{:?}", open(&many));
}
