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
//!   buffer, on a rayon pool of N threads (IO-29), with
//!   `laz::par_decompress_selective` on a table of one chunk;
//! - `direct`: the same with the public record decompressor of `laz`
//!   (`laz::record::LayeredPointRecordDecompressor`) on a cursor over the
//!   chunk;
//! - `directloop`: as `direct`, the chunks one after the other on the
//!   calling thread, without rayon; it ignores N;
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
//! the program stops if two variants differ. Variants that decode every
//! attribute into LAS records must also give the same bytes. With W = 0 there
//! is no check. Each variant's time is also given over the time of the first
//! variant with the same selection, per round.

use std::cell::RefCell;

use lasr_spikes::{
    Args, Checksum, ChunkDecoder, LazFile, digest, measure_interleaved, median, pool, report,
};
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
    let digests = RefCell::new(Vec::new());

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
            let (file, pool, records) = (&file, &pool, &records);
            let (checksums, digests) = (&checksums, &digests);
            let mut first = warmup > 0;
            let run: Box<dyn FnMut()> = match mode {
                "seq" | "chunks" | "direct" | "directloop" => Box::new(move || {
                    let mut out = records.borrow_mut();
                    let out: &mut [u8] = &mut out;
                    match mode {
                        "seq" => file.decode_sequential(selection, out),
                        "chunks" => pool.install(|| {
                            file.decode_parallel(ChunkDecoder::OneChunkTable, selection, out)
                        }),
                        "direct" => pool.install(|| {
                            file.decode_parallel(ChunkDecoder::Records, selection, out)
                        }),
                        _ => file.decode_loop(ChunkDecoder::Records, selection, out),
                    }
                    if std::mem::take(&mut first) {
                        let sum = Checksum::of_records(out, file.record_len);
                        checksums.borrow_mut().push((variant.clone(), sum));
                        if select == "all" {
                            digests.borrow_mut().push((variant.clone(), digest(out)));
                        }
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
        let threads = if variant.starts_with("seq") || variant.starts_with("directloop") {
            1
        } else {
            threads
        };
        report(&format!("decode-{variant}"), threads, file.points, timing);
    }
    // The time of each variant over the time of the first variant with the
    // same selection, in the same round.
    for (i, variant) in variants.iter().enumerate() {
        let select = variant.split_once('-').map(|(_, s)| s);
        let Some(j) = (0..i).find(|&j| variants[j].split_once('-').map(|(_, s)| s) == select)
        else {
            continue;
        };
        let ratios: Vec<f64> = (timings[i].wall.iter())
            .zip(&timings[j].wall)
            .map(|(a, b)| a / b)
            .collect();
        let (low, high) = ratios
            .iter()
            .fold((f64::INFINITY, 0f64), |(l, h), &r| (l.min(r), h.max(r)));
        println!(
            "RATIO decode-{variant}/decode-{} threads={threads} median={:.3} min={low:.3} max={high:.3}",
            variants[j],
            median(&ratios)
        );
    }
    let checksums = checksums.borrow();
    for (variant, sum) in checksums.iter() {
        println!("CHECKSUM decode-{variant} {sum}");
    }
    // Decoding every attribute, the records must be equal byte for byte.
    let digests = digests.borrow();
    for (variant, digest) in digests.iter() {
        println!("RECORDS decode-{variant} digest={digest:016x}");
    }
    assert!(
        digests.iter().all(|(_, d)| *d == digests[0].1),
        "the variants decode different records"
    );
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
