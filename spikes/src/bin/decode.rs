//! P0-4: LAZ decoding speed of the `laz` crate.
//!
//! ```text
//! decode FILE [--threads N] [--reps R] [--warmup W] [--variants V,V,...]
//! ```
//!
//! A variant is MODE-SELECTION. MODE is one of:
//!
//! - `seq`: the sequential decompressor of `laz` (`LasZipDecompressor`)
//!   over the whole file, into one buffer of LAS records; it ignores N;
//! - `chunks`: each LAZ chunk decoded from memory into its part of that
//!   buffer, on a rayon pool of N threads (IO-29);
//! - `load`: as `chunks`, each chunk decoded into a scratch buffer of its
//!   thread and unpacked into DM-2 columns. Allocating and freeing the
//!   columns is timed, as lasR allocates and frees its point cloud inside
//!   `exec()`.
//!
//! SELECTION is `all`, or `zc` for Z and classification only, beside what is
//! always decoded (X, Y, return numbers, scanner channel; IO-30).
//!
//! The file is read whole before timing. Each variant runs W times untimed
//! (default 1), then R rounds run each variant once, timed. The first untimed
//! run of each variant computes a checksum of X, Y, Z and classification;
//! the program stops if two variants differ. With W = 0 there is no check.

use std::cell::RefCell;

use lasr_spikes::{Args, Checksum, LazFile, measure_interleaved, pool, report};
use laz::DecompressionSelection;

fn main() {
    let args = Args::parse();
    let [path] = &args.positional[..] else {
        eprintln!("usage: decode FILE [--threads N] [--reps R] [--warmup W] [--variants V,...]");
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
    let records = RefCell::new(vec![0u8; file.points * file.record_len]);
    let checksums = RefCell::new(Vec::new());

    let mut runs: Vec<Box<dyn FnMut()>> = variants
        .iter()
        .map(|variant| {
            let (mode, select) = variant
                .split_once('-')
                .unwrap_or_else(|| panic!("bad variant {variant}"));
            let selection = match select {
                "all" => DecompressionSelection::all(),
                "zc" => DecompressionSelection::base()
                    .decompress_z()
                    .decompress_classification(),
                other => panic!("unknown selection {other}"),
            };
            let (file, pool, records, checksums) = (&file, &pool, &records, &checksums);
            let mut first = warmup > 0;
            let run: Box<dyn FnMut()> = match mode {
                "seq" | "chunks" => Box::new(move || {
                    let mut out = records.borrow_mut();
                    let out: &mut [u8] = &mut out;
                    if mode == "seq" {
                        file.decode_sequential(selection, out);
                    } else {
                        pool.install(|| file.decode_parallel(selection, out));
                    }
                    if std::mem::take(&mut first) {
                        let sum = Checksum::of_records(out, file.record_len);
                        checksums.borrow_mut().push((variant.clone(), sum));
                    }
                }),
                "load" => Box::new(move || {
                    let columns = pool.install(|| file.load(selection));
                    if std::mem::take(&mut first) {
                        let sum = Checksum::of_columns(&columns);
                        checksums.borrow_mut().push((variant.clone(), sum));
                    }
                    drop(columns);
                }),
                other => panic!("unknown mode {other}"),
            };
            run
        })
        .collect();

    let mut fs: Vec<&mut dyn FnMut()> = runs.iter_mut().map(|f| f.as_mut() as _).collect();
    let timings = measure_interleaved(warmup, reps, &mut fs);
    for (variant, timing) in variants.iter().zip(&timings) {
        let threads = if variant.starts_with("seq") {
            1
        } else {
            threads
        };
        report(&format!("decode-{variant}"), threads, file.points, timing);
    }
    let checksums = checksums.borrow();
    for (variant, sum) in checksums.iter() {
        println!("CHECKSUM decode-{variant} {sum}");
    }
    let Some((_, first)) = checksums.first() else {
        println!("CHECKSUM none: no untimed run");
        return;
    };
    assert_eq!(first.points as usize, file.points);
    assert!(
        checksums.iter().all(|(_, sum)| sum == first),
        "the variants decode different points"
    );
}
