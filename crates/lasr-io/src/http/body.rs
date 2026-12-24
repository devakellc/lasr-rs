//! Reading the body of an answer: no further than what was asked (IO-15),
//! each read handed to the meter of the call, which bounds the body by the
//! bytes that arrive from the network (`meter`, IO-8 with D33).

use std::io::{self, Read};

use super::Observer;
use super::meter::{Call, Limits, Tripped};
use crate::error::Failure;

/// The bytes reserved before any of a body has arrived. From then on as many
/// are reserved as have arrived, whatever its headers announce, so that nobody
/// makes a run reserve what never comes (EN-42).
const FIRST_RESERVED: u64 = 64 << 10;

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
            if !self.observer.goes_on() {
                // What the caller, who stopped it, does not look at.
                return Err(io::Error::other("the request was stopped"));
            }
        }
        Ok(read)
    }
}

/// Reads a body to its end, or to `limit` bytes (IO-15). `expected`, what the
/// headers announce, or 0, only sizes the buffer: one that receives as much
/// takes no more.
pub(crate) fn read(
    call: &Call,
    limits: &Limits,
    observer: &dyn Observer,
    body: ureq::Body,
    limit: u64,
    expected: u64,
) -> Result<Vec<u8>, (Failure, String)> {
    let mut reader = Delivering {
        reader: body.into_reader(),
        call,
        observer,
    };
    fill(&mut reader, limit, expected).map_err(|error| match call.tripped() {
        Some(tripped) => describe(tripped, limits),
        None => super::classify(ureq::Error::from(error)),
    })
}

/// The bytes of `reader`, to its end or to `limit`.
fn fill(reader: &mut impl Read, limit: u64, expected: u64) -> io::Result<Vec<u8>> {
    let mut bytes: Vec<u8> = Vec::new();
    let mut step = FIRST_RESERVED;
    loop {
        let len = bytes.len() as u64;
        let left = expected.min(limit).saturating_sub(len);
        if left == 0 {
            break;
        }
        // At most twice what has arrived, and at the end just what is expected.
        let step_now = step.min(left);
        bytes.reserve_exact(usize::try_from(step_now).unwrap_or(usize::MAX));
        if reader.take(step_now).read_to_end(&mut bytes)? as u64 != step_now {
            return Ok(shrunk(bytes));
        }
        step = bytes.len() as u64;
    }
    let len = bytes.len() as u64;
    // Nothing more is expected: a byte that comes is looked for apart, so that
    // the buffer does not grow for it.
    let mut more = [0; 32];
    let probe = limit.saturating_sub(len).min(more.len() as u64) as usize;
    let probed = loop {
        match reader.read(&mut more[..probe]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            read => break read?,
        }
    };
    if probed > 0 {
        bytes.extend_from_slice(&more[..probed]);
        let left = limit.saturating_sub(bytes.len() as u64);
        reader.take(left).read_to_end(&mut bytes)?;
    }
    Ok(shrunk(bytes))
}

/// The same bytes, without most of the room behind them that a body of unknown
/// length leaves: what is held is counted by its length (IO-14).
fn shrunk(mut bytes: Vec<u8>) -> Vec<u8> {
    if bytes.capacity() - bytes.len() > bytes.len() / 8 {
        bytes.shrink_to_fit();
    }
    bytes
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
        let _ = read(call, limits, observer, body, limit, 0);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Gives `len` bytes, `at_once` at most in one read, and keeps the longest
    /// buffer that it was given.
    struct Body {
        len: usize,
        at_once: usize,
        longest: usize,
    }

    impl Read for Body {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.longest = self.longest.max(buf.len());
            let read = self.len.min(self.at_once).min(buf.len());
            buf[..read].fill(7);
            self.len -= read;
            Ok(read)
        }
    }

    fn body(len: usize) -> Body {
        Body {
            len,
            at_once: 10_000,
            longest: 0,
        }
    }

    /// A buffer takes what a body of the length announced has, and no more; one
    /// that ends early took at most twice what came, whatever was announced.
    #[test]
    fn a_buffer_grows_with_what_arrives() {
        for len in [0, 1, 65_536, 65_537, 1_000_000] {
            let expected = len as u64;
            let bytes = fill(&mut body(len), expected + 1, expected).unwrap();
            assert_eq!((bytes.len(), bytes.capacity()), (len, len));
        }
        let mut short = body(300_000);
        let bytes = fill(&mut short, u64::MAX, 1 << 40).unwrap();
        assert_eq!(bytes.len(), 300_000);
        assert!(bytes.capacity() <= 337_500, "{}", bytes.capacity());
        assert!(short.longest <= 300_000, "{}", short.longest);
        // One that says no length, and one longer than it said, to the limit.
        let bytes = fill(&mut body(300_000), u64::MAX, 0).unwrap();
        assert_eq!(bytes.len(), 300_000);
        assert!(bytes.capacity() <= 337_500, "{}", bytes.capacity());
        assert_eq!(fill(&mut body(300_000), 101, 100).unwrap().len(), 101);
        assert_eq!(fill(&mut body(300_000), 90, 100).unwrap().len(), 90);
    }
}
