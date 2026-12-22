//! Reads a location whole, as the engine reads sources, and prints what it
//! read: the number of bytes, their SHA-256 and the counters of requests. For
//! a read of a private S3 bucket by hand (plan, P1-6):
//!
//! ```sh
//! cargo run --release -p lasr-io --example read_source -- s3://bucket/key
//! ```
//!
//! The credentials, the region and the endpoint are those of the environment
//! it runs in, looked up as the specification says (IO-19 to IO-21); it takes
//! none as arguments. It prints no key, no token and nothing of the content.
//! An optional second argument is the most bytes to read.

use std::process::ExitCode;
use std::sync::Arc;

use lasr_io::{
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
    let read = read(&sources, &location, limit.unwrap_or(u64::MAX));
    for warning in sources.warnings() {
        eprintln!("warning: {warning}");
    }
    let counts = sources.counts();
    let failed = match read {
        Ok((bytes, digest)) => {
            println!("read      {location}");
            println!("bytes     {bytes}");
            println!("sha256    {digest}");
            false
        }
        Err(error) => {
            eprintln!("error: {error}");
            true
        }
    };
    let points = &counts.total.points;
    println!("requests  {}", points.requests);
    println!("retries   {}", points.retries);
    println!("throttled {}", points.throttled);
    println!("received  {}", points.bytes);
    println!("opened    {} connections", counts.total.connections);
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Reads the location in pieces, hashed in their order: the bytes read and
/// their digest.
fn read(sources: &ByteSources, location: &str, limit: u64) -> Result<(u64, String), Error> {
    let source = sources.open(&Location::parse(location)?)?;
    let mut hash = sha256::Sha256::new();
    let first = source.read(0..PIECE.min(limit))?;
    hash.update(&first);
    let mut at = first.len() as u64;
    // Without a length, as when a server gives none, the first piece is all.
    let end = source.length().unwrap_or(at).min(limit);
    while at < end {
        let starts = (0..AT_ONCE)
            .map(|i| at + i * PIECE)
            .filter(|start| *start < end);
        let reads: Vec<_> = starts
            .map(|start| {
                let range = start..(start + PIECE).min(end);
                BatchRead::range(Arc::clone(&source), range, ReadKind::Points)
            })
            .collect();
        let mut pieces: Vec<_> = Batch::new(reads).collect();
        pieces.sort_by_key(|(index, _)| *index);
        for (_, piece) in pieces {
            let piece = piece?;
            hash.update(&piece);
            at += piece.len() as u64;
        }
    }
    Ok((at, sha256::hex(&hash.finalize())))
}
