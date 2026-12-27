//! A server of objects in memory over HTTP, that lists what it was asked for.
//!
//! The test server of `lasrust-io` (VF-6) does far more and needs TLS, which the
//! tests of this crate would then have to build for every platform. Here a
//! request is answered, whole or in part, and counted.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Shared {
    objects: Mutex<HashMap<String, Arc<[u8]>>>,
    asked: Mutex<Vec<String>>,
    /// How long an answer waits.
    delay: Mutex<Duration>,
    /// The requests that wait now, and the most that did.
    waiting: Mutex<[usize; 2]>,
    /// How many must have waited at once before any is answered.
    together: Mutex<usize>,
    failing: Mutex<bool>,
    /// A path and the bytes of it that are not there.
    lost: Mutex<Option<(String, std::ops::Range<usize>)>>,
    /// The tag of every object, and a date when it has one.
    stamp: Mutex<(u8, Option<&'static str>)>,
}

/// It serves until the process of the tests ends.
pub struct Server {
    address: SocketAddr,
    shared: Arc<Shared>,
}

impl Server {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let shared = Arc::new(Shared::default());
        let server = Arc::clone(&shared);
        thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                let shared = Arc::clone(&server);
                // A connection that the client drops ends its thread.
                thread::spawn(move || serve(&shared, stream));
            }
        });
        Self { address, shared }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.address)
    }

    pub fn put(&self, path: &str, bytes: impl Into<Vec<u8>>) {
        let mut objects = self.shared.objects.lock().unwrap();
        objects.insert(path.to_owned(), bytes.into().into());
    }

    /// Lets every answer wait from now on, as a server far away does.
    pub fn delay(&self, by: Duration) {
        *self.shared.delay.lock().unwrap() = by;
    }

    /// Lets every answer wait from now on until so many requests waited at once, or for
    /// a minute, and as long as [`Self::delay`] says.
    #[allow(
        dead_code,
        reason = "not every program that has this server needs requests side by side"
    )]
    pub fn gather(&self, together: usize) {
        *self.shared.together.lock().unwrap() = together;
    }

    /// Answers 503 to everything, or no longer.
    pub fn fail(&self, on: bool) {
        *self.shared.failing.lock().unwrap() = on;
    }

    /// Answers 404 to every request for some of these bytes, from now on.
    #[allow(
        dead_code,
        reason = "not every program that has this server loses bytes"
    )]
    pub fn lose(&self, path: &str, bytes: std::ops::Range<usize>) {
        *self.shared.lost.lock().unwrap() = Some((path.to_owned(), bytes));
    }

    /// Gives every object another tag and this date, from now on.
    #[allow(
        dead_code,
        reason = "not every program that has this server changes its objects"
    )]
    pub fn stamp(&self, date: &'static str) {
        let mut stamp = self.shared.stamp.lock().unwrap();
        *stamp = (stamp.0 + 1, Some(date));
    }

    /// The most requests that waited at once.
    pub fn at_once(&self) -> usize {
        self.shared.waiting.lock().unwrap()[1]
    }

    /// The paths of the requests since the last call.
    pub fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.shared.asked.lock().unwrap())
    }
}

/// The first and the last byte that a `Range` asks for, of so many.
fn range(value: &str, length: usize) -> Option<(usize, usize)> {
    let (from, to) = value.trim().strip_prefix("bytes=")?.split_once('-')?;
    let last = length.checked_sub(1)?;
    let (from, to) = match (from, to) {
        ("", suffix) => (length.saturating_sub(suffix.parse().ok()?), last),
        (from, "") => (from.parse().ok()?, last),
        (from, to) => (from.parse().ok()?, to.parse::<usize>().ok()?.min(last)),
    };
    (from <= to).then_some((from, to))
}

fn serve(shared: &Shared, mut stream: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    loop {
        let mut request = String::new();
        if reader.read_line(&mut request)? == 0 {
            return Ok(());
        }
        let mut asked_range = None;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line)?;
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("range")
            {
                asked_range = Some(value.to_owned());
            }
        }
        let mut words = request.split_whitespace();
        let is_head = words.next() == Some("HEAD");
        let path = words.next().unwrap_or_default().to_owned();
        let object = shared.objects.lock().unwrap().get(&path).cloned();
        let lost = shared.lost.lock().unwrap().clone();
        let lost = lost.filter(|(of, _)| *of == path).map(|(_, bytes)| bytes);
        shared.asked.lock().unwrap().push(path);
        let delay = *shared.delay.lock().unwrap();
        if !delay.is_zero() {
            let wait = |by: isize| {
                let mut waiting = shared.waiting.lock().unwrap();
                waiting[0] = waiting[0].saturating_add_signed(by);
                waiting[1] = waiting[1].max(waiting[0]);
            };
            wait(1);
            thread::sleep(delay);
            let together = *shared.together.lock().unwrap();
            // Less than the 30 s after which a client asks again, while the request
            // that it gave up still counts here.
            let end = Instant::now() + Duration::from_secs(10);
            while shared.waiting.lock().unwrap()[1] < together && Instant::now() < end {
                thread::sleep(Duration::from_millis(1));
            }
            wait(-1);
        }
        let failing = *shared.failing.lock().unwrap();
        let (head, body) = match (&object, asked_range) {
            _ if failing => ("503 Service Unavailable".to_owned(), &[][..]),
            (None, _) => ("404 Not Found".to_owned(), &[][..]),
            (Some(object), None) => ("200 OK".to_owned(), &object[..]),
            (Some(object), Some(value)) => {
                let length = object.len();
                match range(&value, length) {
                    Some((from, to))
                        if lost.is_some_and(|lost| from < lost.end && lost.start <= to) =>
                    {
                        ("404 Not Found".to_owned(), &[][..])
                    }
                    Some((from, to)) => {
                        let head = "206 Partial Content\r\nContent-Range: bytes";
                        (format!("{head} {from}-{to}/{length}"), &object[from..=to])
                    }
                    None => {
                        let head = "416 Range Not Satisfiable\r\nContent-Range: bytes";
                        (format!("{head} */{length}"), &[][..])
                    }
                }
            }
        };
        let length = body.len();
        let (tag, date) = *shared.stamp.lock().unwrap();
        let date = date.map_or(String::new(), |date| format!("Last-Modified: {date}\r\n"));
        write!(
            stream,
            "HTTP/1.1 {head}\r\nETag: \"{tag}\"\r\n{date}Accept-Ranges: bytes\r\nContent-Length: {length}\r\n\r\n"
        )?;
        if !is_head {
            stream.write_all(body)?;
        }
    }
}
