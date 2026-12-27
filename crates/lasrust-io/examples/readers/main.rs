//! Measures the readers of lasrust-io for QR-1 and QR-2 (plan P1-11).
//!
//! ```text
//! cargo build --release -p lasrust-io --example readers
//! target/release/examples/readers FILE [--reference LAS] [--threads N]
//!     [--reps R] [--warmup W] [--batch POINTS] [--variants V,V,...]
//! ```
//!
//! A variant is MODE-SELECTION: `load`, `memory`, `stream` or `noop`
//! (`measure::Mode`), and `all` or `zc` (`measure::selection`); by default
//! `load-all,load-zc,stream-all`. Each runs W times untimed (default 1), then
//! R rounds (default 5) run each once, timed. `--batch` is the least number of
//! points of a batch: 1 by default for a LAZ file, whose batches are then its
//! chunks, and 65,536 for a LAS file.
//!
//! The reference is a LAS file with the points of FILE in the same order, which
//! another program decompressed; a FILE that is not compressed is its own. Its
//! records are read here without the reader. After every run, timed or not, the
//! points it read are checked against it: the count, and of what a run kept a
//! sum of each column. A stream keeps nothing, and is run once more at the end
//! to be summed. The program stops when they differ.
//!
//! `tools/bench/readers.sh` runs it beside lasR, and `docs/benchmarks.md`
//! says how the measurement of record is made.

mod measure;

use std::path::Path;
use std::process::ExitCode;

use lasrust_io::{Error, LocalFile, las::LasFile};
use measure::{Mode, Subject, Times, median, selection};

const USAGE: &str = "usage: readers FILE [--reference LAS] [--threads N] [--reps R] [--warmup W] \
                     [--batch POINTS] [--variants MODE-SELECTION,...]";

struct Options {
    file: String,
    reference: Option<String>,
    threads: usize,
    reps: usize,
    warmup: usize,
    batch: Option<u64>,
    variants: Vec<String>,
}

fn options() -> Option<Options> {
    let mut options = Options {
        file: String::new(),
        reference: None,
        threads: 1,
        reps: 5,
        warmup: 1,
        batch: None,
        variants: ["load-all", "load-zc", "stream-all"]
            .map(String::from)
            .into(),
    };
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        let Some(name) = argument.strip_prefix("--") else {
            if !options.file.is_empty() {
                return None;
            }
            options.file = argument;
            continue;
        };
        let value = arguments.next()?;
        match name {
            "reference" => options.reference = Some(value),
            "threads" => options.threads = value.parse().ok().filter(|&n| n > 0)?,
            "reps" => options.reps = value.parse().ok().filter(|&n| n > 0)?,
            "warmup" => options.warmup = value.parse().ok()?,
            "batch" => options.batch = Some(value.parse().ok().filter(|&n| n > 0)?),
            "variants" => options.variants = value.split(',').map(String::from).collect(),
            _ => return None,
        }
    }
    (!options.file.is_empty()).then_some(options)
}

fn main() -> ExitCode {
    let Some(options) = options() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match measure(&options) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Runs every variant and prints its results; `false` when one is unknown or
/// read other points than the reference holds.
fn measure(options: &Options) -> Result<bool, Error> {
    let mut variants = Vec::new();
    for name in &options.variants {
        let parsed = name
            .split_once('-')
            .and_then(|(mode, select)| Some((Mode::parse(mode)?, select, selection(select)?)));
        let Some((mode, select, selection)) = parsed else {
            eprintln!("unknown variant {name}\n{USAGE}");
            return Ok(false);
        };
        variants.push((name, mode, select, selection));
    }
    let threads = options.threads;
    let path = Path::new(&options.file);
    let subject = Subject::new(path, variants.iter().any(|v| v.1 == Mode::Memory))?;
    let file = LasFile::open(std::sync::Arc::new(LocalFile::open(path)?))?;
    let units = file.units()?.map_or(0, <[_]>::len);
    let batch = options
        .batch
        .unwrap_or(if file.is_compressed() { 1 } else { 1 << 16 });
    println!(
        "FILE {} points={} format={} units={units} batches={} batch={batch}",
        path.file_name().unwrap_or_default().to_string_lossy(),
        file.point_count(),
        file.header().point_format().id(),
        measure::batches(&file, batch)?.len(),
    );
    let from = options.reference.as_ref().unwrap_or(&options.file);
    let reference = match measure::reference(Path::new(from)) {
        Ok(Some(reference)) => reference,
        Ok(None) => {
            eprintln!(
                "{from} cannot be the reference: it must be a LAS file, not compressed, of a \
                 point format of 0 to 3 or 6 to 8, without extra bytes"
            );
            return Ok(false);
        }
        Err(e) => {
            eprintln!("{from}: {e}");
            return Ok(false);
        }
    };
    println!(
        "REFERENCE {} points={} {}",
        if options.reference.is_some() {
            "another file"
        } else {
            "the file itself"
        },
        reference.points,
        (reference.columns.iter())
            .map(|(name, sum)| format!("{}={sum:016x}", name.replace(' ', "_")))
            .collect::<Vec<_>>()
            .join(" ")
    );

    let mut times: Vec<Vec<Times>> = vec![Vec::new(); variants.len()];
    for round in 0..options.warmup + options.reps {
        for ((name, mode, select, selection), times) in variants.iter().zip(&mut times) {
            let (time, checksum) = subject.run(*mode, selection, threads, batch)?;
            let right = match mode {
                // Counted now, summed after the last round.
                Mode::Stream => checksum.points == reference.points,
                _ => checksum.is_of(&reference, select),
            };
            if !right {
                eprintln!(
                    "{name}: wrong points: {} read, {} in the reference, columns {:x?}",
                    checksum.points, reference.points, checksum.columns
                );
                return Ok(false);
            }
            if round >= options.warmup {
                times.push(time);
            }
        }
    }

    for (name, mode, select, selection) in &variants {
        if *mode == Mode::Stream {
            let checksum = subject.streamed(selection, threads, batch)?;
            if !checksum.is_of(&reference, select) {
                eprintln!("{name}: wrong points: columns {:x?}", checksum.columns);
                return Ok(false);
            }
        }
    }

    let points = reference.points as f64 / 1e6;
    for ((name, ..), times) in variants.iter().zip(&times) {
        let of = |pick: fn(&Times) -> f64| times.iter().map(pick).collect::<Vec<f64>>();
        let wall = of(|t| t.wall);
        let best = wall.iter().copied().fold(f64::INFINITY, f64::min);
        println!(
            "RESULT readers-{name} threads={threads} batch={batch} median_s={:.4} best_s={best:.4} \
             median_mpts={:.2} best_mpts={:.2} cpu_s={:.2} free_s={:.4} checked={} runs=[{}]",
            median(&wall),
            points / median(&wall),
            points / best,
            median(&of(|t| t.cpu)),
            median(&of(|t| t.free)),
            options.warmup + options.reps,
            wall.iter()
                .map(|s| format!("{s:.4}"))
                .collect::<Vec<_>>()
                .join(" ")
        );
    }
    Ok(true)
}
