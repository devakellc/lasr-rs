//! Reads a location whole, as the engine reads sources, and prints what it
//! read: the number of bytes, their SHA-256, the region that the bucket
//! reported and the counters of requests. For a read of a private S3 bucket by
//! hand (plan, P1-6; the steps are in docs/benchmarks.md):
//!
//! ```sh
//! cargo run --release -p lasrust-io --example read_source -- s3://bucket/key
//! ```
//!
//! The credentials, the region and the endpoint are those of the environment
//! it runs in, looked up as the specification says (IO-19 to IO-21); it takes
//! none as arguments. It prints no key, no token and nothing of the content,
//! and of a URL neither its user information nor its query string.
//! An optional second argument is the most bytes to read.

use std::process::ExitCode;
use std::sync::Arc;

use lasrust_io::{
    Batch, BatchRead, ByteSources, Environment, Error, HttpSettings, Location, ReadKind,
};

#[path = "../tests/golden/sha256.rs"]
#[allow(dead_code)]
mod sha256;

/// The bytes of one read, and the reads made at once.
const PIECE: u64 = 4 << 20;
const AT_ONCE: u64 = 8;

fn main() -> ExitCode {
    let mut arguments = std::env::args().skip(1);
    let (Some(location), limit, None) = (
        arguments.next(),
        arguments.next().map(|limit| limit.parse::<u64>()),
        arguments.next(),
    ) else {
        eprintln!("usage: read_source <location> [<most bytes to read>]");
        return ExitCode::from(2);
    };
    let Ok(limit) = limit.transpose() else {
        eprintln!("the most bytes to read is not a number");
        return ExitCode::from(2);
    };
    let sources = ByteSources::new(HttpSettings::default(), Environment::from_process());
    let report = report(&sources, &location, limit.unwrap_or(u64::MAX));
    for line in &report.errors {
        eprintln!("{line}");
    }
    for line in &report.lines {
        println!("{line}");
    }
    if report.failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// What the program prints, line by line.
pub struct Report {
    /// Of the record, for standard output.
    pub lines: Vec<String>,
    /// Of the warnings and of the error, for standard error.
    pub errors: Vec<String>,
    /// Whether the read failed.
    pub failed: bool,
}

/// Reads at most `limit` bytes of the location that `text` gives.
pub fn report(sources: &ByteSources, text: &str, limit: u64) -> Report {
    let mut report = Report {
        lines: Vec::new(),
        errors: Vec::new(),
        failed: false,
    };
    let location = Location::parse(text);
    let error = match &location {
        Ok(location) => match read(sources, location, limit) {
            Ok((bytes, digest)) => {
                report.lines = vec![
                    // Not as it was typed: a URL may hold a password.
                    format!("read      {location}"),
                    format!("bytes     {bytes}"),
                    format!("sha256    {digest}"),
                ];
                None
            }
            Err(error) => Some(error.to_string()),
        },
        Err(error) => Some(error.to_string()),
    };
    let warnings = sources.warnings();
    report.errors = warnings.iter().map(|w| format!("warning: {w}")).collect();
    report.failed = error.is_some();
    report.errors.extend(error.map(|e| format!("error: {e}")));
    if let Ok(location @ Location::S3 { .. }) = &location {
        match sources.reported_region(location) {
            Some(region) => report
                .lines
                .push(format!("region    {region}, reported by the bucket")),
            // The error of a read that failed may name one that was reported.
            None if report.failed => {}
            None => report
                .lines
                .push("region    not reported by the bucket".to_string()),
        }
    }
    let total = sources.counts().total;
    report.lines.extend([
        format!("requests  {}", total.points.requests),
        format!("retries   {}", total.points.retries),
        format!("throttled {}", total.points.throttled),
        format!("received  {}", total.points.bytes),
        format!("opened    {} connections", total.connections),
    ]);
    report
}

/// Reads the location in pieces, hashed in their order: the bytes read and
/// their digest.
fn read(sources: &ByteSources, location: &Location, limit: u64) -> Result<(u64, String), Error> {
    let source = sources.open(location)?;
    let mut hash = sha256::Sha256::new();
    let mut at = 0;
    while at < limit {
        // The first answer gives the length. When none does, the pieces are
        // read one after the other until one is empty.
        let (end, at_once) = match source.length() {
            Some(length) => (length.min(limit), AT_ONCE),
            None => (limit, 1),
        };
        let reads: Vec<_> = (0..at_once)
            .map(|i| at + i * PIECE)
            .filter(|start| *start < end)
            .map(|start| {
                let range = start..(start + PIECE).min(end);
                BatchRead::range(Arc::clone(&source), range, ReadKind::Points)
            })
            .collect();
        let mut pieces: Vec<_> = Batch::new(reads).collect();
        pieces.sort_by_key(|(index, _)| *index);
        let before = at;
        for (_, piece) in pieces {
            let piece = piece?;
            hash.update(&piece);
            at += piece.len() as u64;
        }
        if at == before {
            break;
        }
    }
    Ok((at, sha256::hex(&hash.finalize())))
}
