//! What a read plan estimates of files that lie about themselves, and of a LAZ
//! file of very many chunks.

use std::fs;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use lasrust_engine::reads::{
    BATCH_POINTS, MAX_PIECES, Mode, ReadUnit, Reader, SourceUnits, StoredBox, WindowLimits,
};
use lasrust_io::las::Selection;
use serde_json::{Value, json};

use super::made::{Kind, directory, index, las, laz, laz_in_chunks, laz_start, write};
use super::planned::{Run, Units, counts, pipeline, strips};
use super::random::las_of;

fn count() -> Value {
    json!([{"algoname": "summarise", "metrics": ["count"]}])
}

/// A grid of 5,000 points, 100 by 50 at 1 m, with a header that declares a box.
fn grid(path: &Path, declared: [f64; 4]) {
    let at = |i: i32| (f64::from(i % 100), f64::from(i / 100));
    let points: Vec<_> = (0..5000).map(at).collect();
    fs::write(path, las_of(&points, [0.01; 2], [0.0; 2], declared)).unwrap();
}

/// A region or a box so large that areas are no numbers any more never makes an
/// estimate small (EN-13, EN-23).
#[test]
fn huge_regions_and_boxes_are_not_estimated_at_nothing() {
    let made = directory();
    let file = made.0.join("a.las");
    grid(&file, [0.0, 0.0, 99.0, 49.0]);
    let window = json!({"xmin": [0.0], "ymin": [0.0], "xmax": [99.0], "ymax": [49.0]});
    // A raster, whose cells take memory by the area.
    let raster = json!([{"algoname": "rasterize", "res": 1, "window": 1, "method": ["z_p50"],
        "output": "/nowhere/out.tif"}]);
    let check = |file: &PathBuf, reader: Value, stages: &Value| {
        let of = pipeline(
            std::slice::from_ref(file),
            json!({}),
            reader.clone(),
            stages.clone(),
        );
        let Ok(run) = Run::try_of(of) else {
            return false;
        };
        // A raster of such a size is refused.
        let Ok(plan) = run.try_plan() else {
            return false;
        };
        let estimates: Vec<_> = plan
            .chunks()
            .iter()
            .map(|chunk| plan.units(&chunk).unwrap().estimate)
            .collect();
        let counts = counts(&mut Units::new(&run, &plan, false));
        for (estimate, count) in estimates.iter().zip(counts) {
            let held: usize = count.iter().flatten().sum();
            let what = format!("{reader}: {estimate:?}, {held} points");
            assert!(estimate.reads.kept >= held as f64 * 0.5, "{what}");
            assert!(estimate.memory >= estimate.decoding, "{what}");
            assert!(estimate.memory > held as u64 * 20, "{what}");
        }
        true
    };
    let mut planned = 0;
    for stages in [count(), raster] {
        for (x, r) in [(50.0, 1e3), (1e9, 1e9), (1e100, 1e100), (1e160, 1e160)] {
            let reader = json!({"xcenter": [x], "ycenter": [20.0], "radius": [r]});
            planned += usize::from(check(&file, reader, &stages));
        }
        for b in [1e9, 1e100, 1e160, 1.7e308] {
            let file = made.0.join("b.las");
            grid(&file, [-b, -b, b, b]);
            for reader in [json!({}), window.clone()] {
                planned += usize::from(check(&file, reader, &stages));
            }
        }
    }
    assert!(planned >= 10, "{planned}");
}

/// The estimate of a query on a file with a box that is far too large, and once
/// the boxes of its pieces are known.
#[test]
fn a_file_with_a_box_too_large_is_estimated_by_its_pieces() {
    let made = directory();
    let mut data = strips(20_000, 1000);
    // X to 1e9 and Y to 1e6, within what its coordinates can be along Y only.
    data[179..187].copy_from_slice(&1e9f64.to_le_bytes());
    data[195..203].copy_from_slice(&1e6f64.to_le_bytes());
    let file = write(&made, "wide", &data, Kind::Las, ([0.0; 3], 1.0));
    let reader = json!({"xmin": [1000.0], "ymin": [2000.0], "xmax": [1100.0], "ymax": [2200.0]});
    let run = Run::of(pipeline(&[file], json!({}), reader, count()));
    let plan = run.plan();
    let chunk = plan.chunks().get(0).unwrap();
    let kept = || plan.units(&chunk).unwrap().estimate.reads.kept;
    assert_eq!(kept(), 20_000.0);
    counts(&mut Units::new(&run, &plan, true));
    // Half of the strips, and half as many again.
    assert!((kept() - 15_000.0).abs() < 200.0, "{}", kept());
}

/// A LAZ file without its table of chunks, of which a cursor holds a batch and
/// 16 MiB, or a chunk of an extended format, however long it is (IO-29).
#[test]
fn a_sequential_file_is_estimated_as_it_is_read() {
    let made = directory();
    let points = 59_600_000u32;
    for (pdrf, bytes) in [(None, 16u64 << 20), (Some(6), 32 << 20)] {
        let mut out = laz(strips(100, 100), pdrf);
        let start = u32::from_le_bytes(out[96..100].try_into().unwrap()) as usize;
        let id = out.windows(14).position(|w| w == b"laszip encoded");
        // Chunks of two million points: a thirtieth of the file.
        out[id.unwrap() + 64..][..4].copy_from_slice(&2_000_000u32.to_le_bytes());
        let is_extended = out[25] == 4;
        assert_eq!(is_extended, pdrf.is_some());
        if is_extended {
            out[247..255].copy_from_slice(&u64::from(points).to_le_bytes());
            // No records behind the points.
            out[235..247].fill(0);
        } else {
            out[107..111].copy_from_slice(&points.to_le_bytes());
        }
        out.truncate(start);
        // An interrupted compressor: the table lies where the points start.
        out.extend((start as i64).to_le_bytes());
        let path = made.0.join("cut.laz");
        let mut file = fs::File::create(&path).unwrap();
        file.write_all(&out).unwrap();
        file.set_len(480 << 20).unwrap();
        for (stages, mode) in [
            (json!([{"algoname": "summarise"}]), Mode::Streaming),
            (count(), Mode::Loaded),
        ] {
            let of = pipeline(std::slice::from_ref(&path), json!({}), json!({}), stages);
            let run = Run::of(of);
            let plan = run.plan();
            assert_eq!(plan.mode(), mode);
            let estimate = plan.units(&plan.chunks().get(0).unwrap()).unwrap().estimate;
            let what = format!("{pdrf:?} {estimate:?}");
            assert_eq!(estimate.reads.decoded, u64::from(points));
            assert_eq!(estimate.reads.largest_points, BATCH_POINTS, "{what}");
            let held = estimate.reads.largest_bytes;
            assert!((bytes..bytes * 11 / 10).contains(&held), "{what}");
            // It was some 2.7 GB.
            assert!(estimate.decoding < 200 << 20, "{what}");
            let is_small = estimate.memory < 200 << 20;
            assert_eq!(is_small, mode == Mode::Streaming, "{what}");
        }
    }
}

/// A sparse LAZ file that counts `count` chunks of one point, in 1 km². It can
/// be planned and not decoded.
fn many_chunks(path: &Path, count: u64) {
    let ends = [(0.0, 0.0), (1000.0, 1000.0)];
    let data = las_of(&ends, [0.01; 2], [0.0; 2], [0.0, 0.0, 1000.0, 1000.0]);
    let (mut out, vlr) = laz_start(&data, 1);
    let start = out.len() as u64;
    let length = u64::from(u16::from_le_bytes([out[105], out[106]]));
    out[107..111].copy_from_slice(&(count as u32).to_le_bytes());
    out[111..115].copy_from_slice(&(count as u32).to_le_bytes());
    let table = start + 8 + count * length;
    out.extend((table as i64).to_le_bytes());
    let mut entries = ::laz::laszip::ChunkTable::default();
    for _ in 0..count {
        entries.push(::laz::laszip::ChunkTableEntry {
            point_count: 1,
            byte_count: length,
        });
    }
    let mut bytes = Vec::new();
    entries.write_to(&mut bytes, &vlr).unwrap();
    let mut file = fs::File::create(path).unwrap();
    file.write_all(&out).unwrap();
    file.seek(SeekFrom::Start(table)).unwrap();
    file.write_all(&bytes).unwrap();
}

/// A file of more chunks than are each a piece: neighbours are read together
/// (IO-29), the same for every chunk of the run.
#[test]
fn small_chunks_are_listed_together() {
    let made = directory();
    let path = made.0.join("many.laz");
    many_chunks(&path, 60_000);
    let run = Run::of(pipeline(
        &[path],
        json!({"chunk": 100.0}),
        json!({}),
        count(),
    ));
    let plan = run.plan();
    let window = plan.window(0, WindowLimits::default()).unwrap();
    assert_eq!(window.places.len(), plan.chunks().len());
    let units = window.units.iter().map(|u| (u.unit.points(), u.chunks));
    let chunks = plan.chunks().len() as u32;
    assert_eq!(
        units.collect::<Vec<_>>(),
        [(50_000, chunks), (10_000, chunks)]
    );
}

/// An index beside a file of so many chunks says which pieces a chunk decodes;
/// one of other points is found out when they are.
#[test]
fn an_index_chooses_among_joined_pieces() {
    let made = directory();
    let points = 120_000;
    // The start of a LAZ file with a table of 120,000 chunks: no point of it is
    // decoded here.
    let path = made.0.join("many.laz");
    many_chunks(&path, u64::from(points));
    let data = strips(points, 1000);
    let mut header = fs::read(&path).unwrap();
    header[179..211].copy_from_slice(&data[179..211]);
    header[131..179].copy_from_slice(&data[131..179]);
    fs::write(&path, header).unwrap();
    let cube = ([1000.0, 2000.0, 0.0], 2048.0);
    fs::write(path.with_extension("lax"), index(&las(data), cube)).unwrap();
    let units = |west: f64| {
        let reader = json!({"xmin": [west], "ymin": [2010.0], "xmax": [west + 20.0],
            "ymax": [2030.0]});
        let run = Run::of(pipeline(
            std::slice::from_ref(&path),
            json!({}),
            reader,
            count(),
        ));
        let plan = run.plan();
        assert!(plan.warnings_of_sources().is_empty());
        let mut units = plan.units(&plan.chunks().get(0).unwrap()).unwrap();
        let of = units.sources.remove(0);
        assert!(of.candidates.is_some());
        assert!(units.estimate.reads.kept < 20_000.0);
        let pieces = |of: &SourceUnits| {
            let pieces = of.units.iter().map(|u| match &u.unit {
                ReadUnit::Piece(piece) => piece.records().start,
                other => panic!("{other:?}"),
            });
            pieces.collect::<Vec<_>>()
        };
        // Boxes that another chunk learned, far away: the index is wrong then,
        // which shows when the pieces are checked, and only then.
        let open = plan.source(0).unwrap();
        let Reader::Plain(plain) = open.reader() else {
            unreachable!()
        };
        for piece in plain.pieces() {
            let mut found = StoredBox::default();
            let far = vec![i32::MAX; piece.records().count()];
            found.add(&far, &far);
            plain.boxes().learn(&piece.records(), found);
        }
        assert_eq!(plain.boxes().known(), plain.pieces().len());
        let again = plan.units(&plan.chunks().get(0).unwrap()).unwrap().sources;
        assert_eq!(pieces(&again[0]), pieces(&of));
        assert!(again[0].units.iter().all(|unit| unit.core));
        let window = plan.window(0, WindowLimits::default()).unwrap();
        for unit in &window.units {
            assert!(plan.may_hold(unit, 0).unwrap());
        }
        pieces(&of)
    };
    assert_eq!(units(1100.0), [0]);
    assert_eq!(units(1700.0), [50_000]);
    assert_eq!(units(2150.0), [100_000]);
    assert_eq!(units(1490.0), [0, 50_000]);
}

/// The points of such pieces.
#[test]
#[ignore = "takes a minute without optimizations"]
fn small_chunks_are_read_together() {
    let made = directory();
    let path = made.0.join("many.laz");
    let points = 60_000;
    let data = strips(points, 1000);
    fs::write(&path, laz_in_chunks(&data, 1)).unwrap();
    let run = Run::of(pipeline(
        &[path],
        json!({"chunk": 100.0}),
        json!({}),
        count(),
    ));
    let plan = run.plan();
    let mut units = Units::new(&run, &plan, true);
    let counts = counts(&mut units);
    assert_eq!(units.decoded, 2);
    let held: usize = counts.iter().flatten().map(|c| c[0]).sum();
    assert_eq!(held, points as usize);
}

/// Chunks that are decoded together give the points of each.
#[test]
fn neighbouring_chunks_are_decoded_together() {
    let made = las(laz_in_chunks(&strips(2000, 100), 30));
    let selected = made.select(&Selection::all());
    let units = made.units().unwrap().unwrap();
    assert_eq!(units.len(), 67);
    for range in [0..67, 0..1, 5..9, 60..67] {
        let of = &units[range];
        let (first, last) = (&of[0], &of[of.len() - 1]);
        let bytes = first.bytes().start..last.bytes().end;
        let bytes = made.source().read(bytes).unwrap();
        let cloud = made.decode_units(of, &bytes, &selected).unwrap();
        let records = first.records().start..last.records().end;
        assert!(cloud == made.read(records, &selected).unwrap());
        assert!(made.decode_units(of, &bytes[1..], &selected).is_err());
    }
    let two = [units[0].clone(), units[2].clone()];
    let bytes = made.source().read(units[0].bytes()).unwrap();
    assert!(made.decode_units(&two, &bytes, &selected).is_err());
}

fn memory() -> String {
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let lines = status
        .lines()
        .filter(|l| l.starts_with("VmHWM") || l.starts_with("VmRSS"));
    lines.collect::<Vec<_>>().join(", ").replace('\t', " ")
}

/// The time and the memory of a hostile file of ten million chunks.
#[test]
#[ignore = "takes seconds and prints figures"]
fn ten_million_chunks() {
    let made = directory();
    let path = made.0.join("many.laz");
    let points = 10_000_000;
    many_chunks(&path, points);
    let start = Instant::now();
    let run = Run::of(pipeline(
        &[path],
        json!({"chunk": 100.0}),
        json!({}),
        count(),
    ));
    let plan = run.plan();
    println!(
        "{} chunks planned in {:?}, {}",
        plan.chunks().len(),
        start.elapsed(),
        memory()
    );
    let start = Instant::now();
    let open = plan.source(0).unwrap();
    println!("opened in {:?}, {}", start.elapsed(), memory());
    let start = Instant::now();
    let units = plan.units(&plan.chunks().get(0).unwrap()).unwrap();
    let listed = units.sources[0].units.len();
    assert!(listed <= MAX_PIECES);
    println!("{listed} units of a chunk in {:?}", start.elapsed());
    let start = Instant::now();
    let window = plan.window(0, WindowLimits::default()).unwrap();
    println!(
        "a window of {} in {:?}, {}",
        window.places.len(),
        start.elapsed(),
        memory()
    );
    assert_eq!(window.places.len(), plan.chunks().len());
    let Reader::Plain(plain) = open.reader() else {
        panic!("it is a plain file")
    };
    for (i, piece) in (0..).zip(plain.pieces()) {
        let records = piece.records();
        let points = vec![i * 400; (records.end - records.start) as usize];
        let mut found = StoredBox::default();
        found.add(&points, &points);
        plain.boxes().learn(&records, found);
    }
    let start = Instant::now();
    let units = |chunk| plan.units(&chunk).unwrap().sources[0].units.len();
    let listed: usize = plan.chunks().iter().map(units).sum();
    println!(
        "{listed} units of all chunks with the boxes known in {:?}",
        start.elapsed()
    );
}

/// EN-13 and D269: what a raster adds to the estimate of a chunk: the X and Y of the
/// sources where they differ from those of the chunk, and with `--keep-going` the
/// cells that the chunk gathers.
#[test]
fn a_raster_is_in_the_estimate_of_its_chunks() {
    let made = directory();
    let files = ["a.las", "b.las"].map(|name| made.0.join(name));
    let points: Vec<_> = (0..500)
        .map(|i| (f64::from(i % 50 + 1), f64::from(i / 50 + 1)))
        .collect();
    let of = |second: f64, stage: Value| {
        for (file, scale) in files.iter().zip([0.01, second]) {
            let bytes = las_of(&points, [scale; 2], [0.0; 2], [1.0, 1.0, 50.0, 10.0]);
            fs::write(file, bytes).unwrap();
        }
        // One chunk of both files.
        let catalog = json!({"chunk": 100});
        let text = pipeline(&files, catalog, json!({}), json!([stage]));
        let run = Run::try_of(text).unwrap();
        let plan = run.try_plan().unwrap();
        assert_eq!(plan.chunks().len(), 1);
        plan.units(&plan.chunks().get(0).unwrap()).unwrap().estimate
    };
    let raster = |method: &str| {
        json!({"algoname": "rasterize", "res": 1, "window": 1, "method": [method],
            "output": "/nowhere/out.tif"})
    };
    for method in ["max", "z_mean"] {
        let [same, differ] = [0.01, 0.001].map(|scale| of(scale, raster(method)));
        assert_eq!(differ.per_point - same.per_point, 8.0, "{method}");
        assert!(differ.memory > same.memory, "{method}");
        let gathering = same.gathering();
        assert_eq!(gathering.memory - same.memory, same.gathered);
        // 49 by 9 cells of 4 bytes, twice; a loaded chunk has them in its memory.
        let gathered = if method == "max" { 2 * 49 * 9 * 4 } else { 0 };
        assert_eq!(same.gathered, gathered, "{method}");
        assert_eq!(gathering.batch, same.batch);
    }
    let [same, differ] = [0.01, 0.001].map(|scale| of(scale, json!({"algoname": "summarise"})));
    assert_eq!(differ.per_point, same.per_point);
}
