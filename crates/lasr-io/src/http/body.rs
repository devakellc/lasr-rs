//! Reading the body of an answer: no further than what was asked (IO-15),
//! each read handed to the meter of the call, which bounds the body by the
//! bytes that arrive from the network (`meter`, IO-8 with D33).

use std::io::{self, Read};

use super::Observer;
use super::meter::{Call, Limits, Tripped};
use crate::error::Failure;

/// The most bytes reserved ahead of a body, whatever its headers announce;
/// a longer body grows the buffer as it arrives.
const MAX_RESERVED: u64 = 64 << 20;

/// The body reader of a call, which tells the meter and the observer what
/// it delivers, as it arrives.
struct Delivering<'a, R> {
    reader: R,
    call: &'a Call,
    observer: &'a dyn Observer,
}

impl<R: Read> Read for Delivering<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.reader.read(buf)?;
        self.call.delivered(read as u64);
        if read > 0 {
            self.observer.received(read as u64);
        }
        Ok(read)
    }
}

/// Reads a body to its end, or to `limit` bytes: no other limit on its size
/// (IO-15). `expected` only sizes the buffer.
pub(crate) fn read(
    call: &Call,
    limits: &Limits,
    observer: &dyn Observer,
    body: ureq::Body,
    limit: Option<u64>,
    expected: u64,
) -> Result<Vec<u8>, (Failure, String)> {
    let reserved = usize::try_from(expected.min(MAX_RESERVED)).unwrap_or(0);
    let mut bytes = Vec::with_capacity(reserved);
    let mut reader = Delivering {
        reader: body.into_reader(),
        call,
        observer,
    };
    let read = match limit {
        Some(limit) => (&mut reader).take(limit).read_to_end(&mut bytes),
        None => reader.read_to_end(&mut bytes),
    };
    match read {
        Ok(_) => Ok(bytes),
        Err(error) => Err(match call.tripped() {
            Some(tripped) => describe(tripped, limits),
            None => super::classify(ureq::Error::from(error)),
        }),
    }
}

/// Reads the body of an answer that is not used, an error page or a
/// redirect, so that its connection goes back to the pool: only when its
/// `Content-Length` announces at most `limit` bytes. Any other body, chunked,
/// unframed or longer, is not read, and its connection is closed.
pub(crate) fn drain(
    call: &Call,
    limits: &Limits,
    observer: &dyn Observer,
    body: ureq::Body,
    content_length: Option<u64>,
    limit: u64,
) {
    if content_length.is_some_and(|length| length <= limit) {
        let _ = read(call, limits, observer, body, Some(limit), 0);
    }
}

/// The failure of a call that its meter ended.
fn describe(tripped: Tripped, limits: &Limits) -> (Failure, String) {
    match tripped {
        Tripped::TooSlow => (
            Failure::Timeout,
            format!(
                "the answer came slower than {} bytes per second over {} s",
                limits.min_rate,
                limits.window.as_secs_f64()
            ),
        ),
        Tripped::TooMuch { beyond, body } => (
            Failure::Final,
            format!(
                "the answer sent {beyond} bytes beyond its body of {body} bytes, more than \
                 the {} bytes and a quarter of the body allowed",
                limits.overhead
            ),
        ),
    }
}
