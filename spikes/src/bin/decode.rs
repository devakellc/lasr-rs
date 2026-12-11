//! P0-4: LAZ decoding speed of the `laz` crate.
//!
//! ```text
//! decode FILE [--reference LAS] [--threads N] [--reps R] [--warmup W]
//!        [--variants V,V,...]
//! ```
//!
//! A variant is MODE-SELECTION. MODE is one of:
//!
//! - `seq`: the sequential decompressor of `laz` (`LasZipDecompressor`)
//!   over the whole file, into one buffer of LAS records; it ignores N;
//! - `chunks`: each LAZ chunk decoded from memory into its part of that
//!   buffer, on a rayon pool of N threads (IO-29), with
//!   `laz::par_decompress_selective` on a table of one chunk;
//! - `direct`: the same with the public record decompressor of `laz`
//!   (`laz::record::LayeredPointRecordDecompressor`) on a cursor over the
//!   chunk;
//! - `directloop`: as `direct`, the chunks one after the other on the
//!   calling thread, without rayon; it ignores N;
//! - `noop`: decodes nothing, to show that the checks stop the program;
//! - `load`: as `direct`, each chunk decoded into a scratch buffer of its
//!   thread and unpacked into DM-2 columns allocated in the timed part. With
//!   `zc` only the columns of the decoded attributes are made and filled.
//!
//! SELECTION is `all`, or `zc` for Z and classification only, beside what is
//! always decoded (X, Y, return numbers, scanner channel; IO-30).
//!
//! The file is read whole before timing. The reference records are those of
//! LAS, the file decompressed by LAStools `las2las`, or else those of the
//! sequential decompressor. Each variant runs W times untimed (default 1),
//! then R rounds run each variant once, timed. Every run is checked against
//! the reference: all the bytes of the records with `all`, the decoded
//! fields with `zc`; columns are packed back into records to be checked.
//! Before each run of a mode that writes records, the buffer is filled with
//! a sentinel, which also touches its pages before timing.

use std::cell::RefCell;

use lasr_spikes::{
    Args, Checksum, ChunkDecoder, Columns, FORMAT6_LEN, LazFile, Timing, Variant,
    columns_decoded_digest, columns_digest, decoded_digest, las_records, measure_variants, median,
    pool, records_digest, report, report_ratios,
};
use laz::DecompressionSelection;

const SENTINEL: u8 = 0xa5;

fn z_and_classification() -> DecompressionSelection {
    DecompressionSelection::base()
        .decompress_z()
        .decompress_classification()
}

/// Shows what `laz` writes in the fields it does not decode: decodes the
/// second chunk with the selection of Z and classification into a buffer
/// filled with the sentinel, and compares each skipped field with the first
/// record of the chunk and with the reference.
fn skipped_fields(file: &LazFile, reference: &[u8]) {
    let chunk = &file.chunks[1];
    let n = chunk.count;
    let mut out = vec![SENTINEL; n * FORMAT6_LEN];
    file.decode_chunk_records(chunk, z_and_classification(), &mut out);
    let truth = &reference[chunk.first * FORMAT6_LEN..(chunk.first + n) * FORMAT6_LEN];
    let fields: [(&str, usize, usize, u8); 6] = [
        ("intensity", 12, 14, 0xff),
        ("flag_bits", 15, 16, 0xcf),
        ("user_data", 17, 18, 0xff),
        ("scan_angle", 18, 20, 0xff),
        ("point_source", 20, 22, 0xff),
        ("gps_time", 22, 30, 0xff),
    ];
    let mut line = format!("SKIPPED chunk=1 points={n}");
    for (name, start, end, mask) in fields {
        let bytes = |records: &[u8], i: usize| -> Vec<u8> {
            records[i * FORMAT6_LEN + start..i * FORMAT6_LEN + end]
                .iter()
                .map(|b| b & mask)
                .collect()
        };
        let first = bytes(&out, 0);
        let same_as_first = (0..n).filter(|&i| bytes(&out, i) == first).count();
        let first_is_true = first == bytes(truth, 0);
        let true_differs = (0..n).filter(|&i| bytes(truth, i) != first).count();
        line += &format!(
            " {name}:equal_to_first={same_as_first},first_is_first_point={first_is_true},\
             points_whose_value_differs={true_differs}"
        );
    }
    println!("{line}");
}

fn main() {
    let args = Args::parse();
    let [path] = &args.positional[..] else {
        eprintln!("usage: decode FILE [--reference LAS] [--threads N] [--reps R] [--warmup W]");
        std::process::exit(2);
    };
    let threads = args.number("threads", 1);
    let reps = args.number("reps", 5);
    let warmup = args.number("warmup", 1);
    let default = if threads == 1 {
        "seq-all,seq-zc,chunks-all,chunks-zc,load-all,load-zc"
    } else {
        "chunks-all,chunks-zc,load-all,load-zc"
    };
    let variants: Vec<String> = args
        .get("variants", default)
        .split(',')
        .map(str::to_string)
        .collect();

    let file = LazFile::open(path).unwrap_or_else(|e| panic!("{e}"));
    println!(
        "FILE {path} bytes={} points={} format={} record={} chunks={} chunk_size={} variable={}",
        file.data.len(),
        file.points,
        file.point_format,
        file.record_len,
        file.chunks.len(),
        file.vlr.chunk_size(),
        file.vlr.uses_variable_size_chunks()
    );
    let pool = pool(threads);

    let reference_path = args.get("reference", "");
    let reference = if reference_path.is_empty() {
        let mut records = vec![0u8; file.points * FORMAT6_LEN];
        file.decode_sequential(DecompressionSelection::all(), &mut records);
        records
    } else {
        las_records(&reference_path).unwrap_or_else(|e| panic!("{e}"))
    };
    assert_eq!(reference.len(), file.points * FORMAT6_LEN);
    let full = records_digest(&reference);
    let decoded = decoded_digest(&reference);
    println!(
        "REFERENCE source={} records_digest={full:016x} decoded_digest={decoded:016x} {}",
        if reference_path.is_empty() {
            "laz-sequential"
        } else {
            &reference_path
        },
        Checksum::of_records(&reference, FORMAT6_LEN)
    );
    skipped_fields(&file, &reference);
    drop(reference);

    let records = RefCell::new(vec![0u8; file.points * FORMAT6_LEN]);
    let frees: Vec<RefCell<Vec<f64>>> = variants.iter().map(|_| RefCell::default()).collect();
    let mut runs: Vec<Variant<'_>> = Vec::new();
    for (variant, frees) in variants.iter().zip(&frees) {
        let (mode, select) = variant
            .split_once('-')
            .unwrap_or_else(|| panic!("bad variant {variant}"));
        let (selection, all) = match select {
            "all" => (DecompressionSelection::all(), true),
            "zc" => (z_and_classification(), false),
            other => panic!("unknown selection {other}"),
        };
        let (file, pool, records) = (&file, &pool, &records);
        let name = format!("decode-{variant}");
        let v = match mode {
            "seq" | "chunks" | "direct" | "directloop" | "noop" => Variant::new(name, move || {
                let mut out = records.borrow_mut();
                let out: &mut [u8] = &mut out;
                match mode {
                    // Decodes nothing: the checks must stop the program.
                    "noop" => {}
                    "seq" => file.decode_sequential(selection, out),
                    "chunks" => pool.install(|| {
                        file.decode_parallel(ChunkDecoder::OneChunkTable, selection, out)
                    }),
                    "direct" => {
                        pool.install(|| file.decode_parallel(ChunkDecoder::Records, selection, out))
                    }
                    _ => file.decode_loop(ChunkDecoder::Records, selection, out),
                }
            })
            .prepare(move || records.borrow_mut().fill(SENTINEL))
            .check(move || {
                let out = records.borrow();
                if all {
                    assert_eq!(records_digest(&out), full, "{variant}: wrong records");
                } else {
                    assert_eq!(decoded_digest(&out), decoded, "{variant}: wrong fields");
                }
            }),
            "load" => {
                let slot: &RefCell<Option<Columns>> = Box::leak(Box::default());
                Variant::new(name, move || {
                    *slot.borrow_mut() = Some(pool.install(|| file.load(selection, !all)));
                })
                .prepare(move || {
                    // Freeing the columns of the previous run is not timed
                    // here; its time is reported apart.
                    if let Some(columns) = slot.borrow_mut().take() {
                        let start = std::time::Instant::now();
                        drop(columns);
                        frees.borrow_mut().push(start.elapsed().as_secs_f64());
                    }
                })
                .check(move || {
                    let slot = slot.borrow();
                    let columns = slot.as_ref().expect("no columns");
                    if all {
                        assert_eq!(columns_digest(columns), full, "{variant}: wrong columns");
                    } else {
                        assert_eq!(
                            columns_decoded_digest(columns),
                            decoded,
                            "{variant}: wrong columns"
                        );
                    }
                })
            }
            other => panic!("unknown mode {other}"),
        };
        runs.push(v);
    }

    let timings: Vec<Timing> = measure_variants(warmup, reps, &mut runs);
    drop(runs);
    for (variant, timing) in variants.iter().zip(&timings) {
        let single = variant.starts_with("seq") || variant.starts_with("directloop");
        let t = if single { 1 } else { threads };
        report(&format!("decode-{variant}"), t, file.points, timing);
    }
    for (variant, frees) in variants.iter().zip(&frees) {
        let frees = frees.borrow();
        if !frees.is_empty() {
            println!(
                "FREE decode-{variant} threads={threads} median_s={:.4} runs={}",
                median(&frees),
                frees.len()
            );
        }
    }

    // Each variant against the first with the same selection, and each
    // mode decoding everything against the same mode decoding Z and
    // classification only (the gain of QR-2).
    let names: Vec<String> = variants.iter().map(|v| format!("decode-{v}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let parts: Vec<(&str, &str)> = variants
        .iter()
        .map(|v| v.split_once('-').expect("bad variant"))
        .collect();
    let mut pairs = Vec::new();
    for i in 0..parts.len() {
        if let Some(j) = (0..i).find(|&j| parts[j].1 == parts[i].1) {
            pairs.push((i, j));
        }
    }
    for i in 0..parts.len() {
        if parts[i].1 == "all"
            && let Some(j) = (0..parts.len()).find(|&j| parts[j] == (parts[i].0, "zc"))
        {
            pairs.push((i, j));
        }
    }
    report_ratios(&names, &timings, &pairs, threads);
}
