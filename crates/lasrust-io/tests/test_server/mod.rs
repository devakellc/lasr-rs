//! A local HTTP server for the tests of remote access (VF-6).
//!
//! It serves objects held in memory and the files of a directory, with byte
//! ranges, over HTTP or HTTPS, and acts as an HTTP CONNECT proxy. Faults are
//! scripted per request, for one path or for any: an answer with a status
//! (throttling, transient or final), a delay, a stall before or within the
//! body, a connection dropped or reset, a truncated body, `Range` ignored, a
//! redirect, an extra header, a connection closed after the answer, and a
//! hold that answers a number of requests only once they have all arrived.
//! It can also limit its rate as a link would, the test granting the bytes
//! that each body may send ([`TestServer::limit_rate`]). It records every
//! request with its headers and counts the connections it accepts and the
//! bytes of bodies it sends, so that tests assert on requests and bytes,
//! never on wall time. For a test that hangs, [`TestServer::describe`] says
//! what it did and when.
//!
//! It belongs to no crate. Test targets include this file with `#[path]`:
//! the unit and integration tests of lasrust-io now, those of lasrust-engine and
//! lasrust-cli later (the replay of P2a-4). It is therefore never compiled into
//! a product build, whatever the features, and adds no crate to the
//! workspace (AR-1). It needs the standard library, and `rustls` for HTTPS,
//! which a test target that includes it takes as a development dependency.
//!
//! Its certificate for 127.0.0.1 and `localhost` comes from a private CA
//! whose certificate is [`CA_PEM`]; so does one for `other.example`, which
//! [`TestServer::start_tls_other_name`] presents; `tls/make.sh` made them. Bind and
//! connect use 127.0.0.1 with ephemeral ports, which works the same on Linux,
//! macOS and Windows.

#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// The certificate of the private CA that signed the server's certificate,
/// as PEM: the bundle that `SSL_CERT_FILE` or `AWS_CA_BUNDLE` names.
pub const CA_PEM: &[u8] = include_bytes!("tls/ca.pem");
const SERVER_PEM: &[u8] = include_bytes!("tls/server.pem");
const OTHER_NAME_PEM: &[u8] = include_bytes!("tls/other-name.pem");
const SERVER_KEY: &[u8] = include_bytes!("tls/server-key.pem");

/// A port of 127.0.0.1 where nothing listens, for tests of a host that
/// refuses connections. A port taken from the system and given back would
/// not do: the next server to start may get it, of another test or another
/// run of the tests, and answer. The system never gives this one.
pub const CLOSED_PORT: u16 = 1;

/// The bytes after which a body without end ends all the same: a client that
/// has lost its bound then fails its test, and does not fill the memory of
/// the machine.
const NO_END: usize = 100 << 20;

/// The longest request line or header line read.
const MAX_LINE: usize = 16 << 10;

/// What the server does with one request instead of answering it plainly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Answer plainly: a place in a script.
    Pass,
    /// Answer with this status and an empty body: 429 or 503 to throttle,
    /// 500 for a transient failure, 404 for a missing object.
    Status(u16),
    /// Answer with this status, these headers and this body, framed with
    /// chunks as S3 frames its errors.
    Refuse {
        /// The status.
        status: u16,
        /// Headers besides those of the framing.
        headers: Vec<(String, String)>,
        /// The body.
        body: String,
    },
    /// Answer with this status and this body, announced whole, of which this
    /// many bytes are sent; then close the connection.
    RefuseCut(u16, String, usize),
    /// Send this text in place of an answer, then close the connection.
    Raw(String),
    /// Wait this long, then answer plainly.
    Delay(Duration),
    /// Wait until this many requests with a `Hold` of the same count wait,
    /// then answer them all plainly. With `n` requests held, `n` connections
    /// are open at once, whatever the speed of the threads.
    Hold(usize),
    /// [`Fault::Hold`], then answer as this one says, one of those that
    /// answer at once.
    HoldThen(usize, Box<Fault>),
    /// Never answer, and keep the connection open until the client closes it.
    Stall,
    /// Send the headers and this many bytes of the body, then stall.
    StallBody(usize),
    /// Close the connection without answering.
    Drop,
    /// Close the connection without reading the request's headers, which
    /// makes the system reset it (RST) where it does so for unread data,
    /// Linux and Windows among them.
    Reset,
    /// Send the headers, which announce the whole body, and this many bytes
    /// of it, then close the connection.
    Truncate(usize),
    /// Answer 200 with the whole object, whatever `Range` asks.
    IgnoreRange,
    /// Answer with this redirect status and `Location`.
    Redirect(u16, String),
    /// Answer plainly, with this header added.
    Header(String, String),
    /// Answer plainly, with these headers added, in order; a name may come
    /// more than once.
    Headers(Vec<(String, String)>),
    /// Answer plainly with `Connection: close`, then close the connection.
    Close,
    /// Send the headers a byte at a time, one every this long, then the
    /// body.
    TrickleHeaders(Duration),
    /// Send the headers, then the body a byte at a time, one every this
    /// long.
    TrickleBody(Duration),
    /// Frame the body with chunks instead of `Content-Length`; with a
    /// number, end the chunks properly after that many bytes of the body.
    Chunked(Option<usize>),
    /// Frame the body with chunks and go on after it with zeros until the
    /// client closes the connection: without end for a client that bounds what
    /// it reads, and up to 100 MiB for one that does not.
    Endless,
    /// Announce this `Content-Length` instead of the body's, and send that
    /// many bytes: the body, cut or followed by zeros, of which no more than
    /// 100 MiB are sent.
    ContentLength(u64),
    /// Answer a range plainly, but give the object this length in
    /// `Content-Range`: a server that lies.
    Total(u64),
    /// Send neither `Content-Length` nor chunks, so that the body ends when
    /// the connection closes: after this many bytes, or the whole body.
    Unframed(Option<usize>),
    /// Frame the body with chunks, end them, then send a trailer line every
    /// `every` (`Duration::ZERO`: as fast as the connection takes them) and
    /// never end the trailers. With a status, answer it instead of the
    /// object, with a short page as the body, and `Location: /moved` for a
    /// redirect.
    EndlessTrailers {
        /// The status of the answer, the object's when `None`.
        status: Option<u16>,
        /// The time between two trailer lines.
        every: Duration,
    },
    /// Frame the body with chunks, the first one announced by a size line
    /// whose extension of 1,000 bytes is sent a byte every this long.
    TrickleFraming(Duration),
    /// Answer with this status and a page of 1,000 bytes, announced by its
    /// `Content-Length` and sent a byte every `every`.
    TricklePage {
        /// The status of the answer.
        status: u16,
        /// The time between two bytes of the page.
        every: Duration,
    },
    /// Write the whole answer to the socket a byte every this long, below
    /// TLS on an HTTPS server, so that a TLS record arrives slowly.
    TrickleWire(Duration),
}

/// A request as the server received it.
#[derive(Clone, Debug)]
pub struct Seen {
    /// The index of its connection, counted from 0 in the order accepted.
    pub connection: usize,
    /// `GET`, `CONNECT`...
    pub method: String,
    /// The request target: a path with its query string, or `host:port`
    /// for `CONNECT`.
    pub target: String,
    /// The headers, in order. Empty for a request that a [`Fault::Reset`]
    /// cut short.
    pub headers: Vec<(String, String)>,
}

impl Seen {
    /// The path of the target, without query string.
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or_default()
    }

    /// The value of a header, by a name in any case.
    pub fn header(&self, name: &str) -> Option<&str> {
        header(&self.headers, name)
    }
}

/// Something the server did, for [`TestServer::describe`].
struct Event {
    at: Instant,
    connection: usize,
    what: String,
}

/// A test server, listening on 127.0.0.1 until dropped.
pub struct TestServer {
    addr: SocketAddr,
    https: bool,
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
}

#[derive(Clone)]
enum Mode {
    Http,
    Https(Arc<rustls::ServerConfig>),
    /// Accept connections and never write: no answer, no TLS handshake.
    Silent,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    held: Condvar,
    granted: Condvar,
    stopping: AtomicBool,
}

/// What a server has at a path, by the first byte that a request asks for: the
/// whole object and the headers of the answer ([`TestServer::put_by`]).
type Rule = dyn Fn(u64) -> Object + Send + Sync;

/// An object, and headers of the answer that brings it.
type Object = (Arc<Vec<u8>>, Vec<(String, String)>);

/// What a cache before the server keeps of a path ([`TestServer::cache`]).
struct Kept {
    /// Whether a request with `Cache-Control: no-cache` goes past it.
    honours: bool,
    /// The answers, by the range asked for.
    answers: HashMap<Option<(u64, Option<u64>)>, Object>,
}

#[derive(Default)]
struct State {
    rules: HashMap<String, Arc<Rule>>,
    caches: HashMap<String, Kept>,
    objects: HashMap<String, Arc<Vec<u8>>>,
    dir: Option<PathBuf>,
    /// The headers that every answer with the object at a path has.
    headers: HashMap<String, Vec<(String, String)>>,
    faults: HashMap<String, VecDeque<Fault>>,
    any_faults: VecDeque<Fault>,
    seen: Vec<Seen>,
    connections: usize,
    /// Clones of the sockets of each open connection, a tunnel's included,
    /// shut down when the server stops. A connection removes its own when it
    /// ends, so that closing its socket closes the connection.
    sockets: HashMap<usize, Vec<TcpStream>>,
    /// The thread of each connection, by its index.
    handlers: Vec<(usize, JoinHandle<()>)>,
    /// Requests held by [`Fault::Hold`], and the number of releases so far,
    /// both per count.
    holding: HashMap<usize, usize>,
    releases: HashMap<usize, u64>,
    /// Whether bodies wait for grants ([`TestServer::limit_rate`]).
    rate_limited: bool,
    /// The connections whose body waits for a grant, in the order accepted,
    /// with the bytes it has left to send.
    unsent: BTreeMap<usize, u64>,
    /// The bytes each of them may send now.
    allowance: HashMap<usize, u64>,
    /// How the server treats every GET ([`TestServer::shape`]).
    shape: Shape,
    /// When the next request may be served, one after the other.
    next_slot: Option<Instant>,
    /// The second counted now, by its start, and the GETs that came in it.
    second: Option<(Instant, usize)>,
    /// The GETs that came so far.
    asked: u64,
    /// The GETs being answered.
    answering: usize,
    /// Bytes of bodies sent, every answer together, counted before they
    /// are written.
    body_bytes: u64,
    /// What happened on each connection, in order.
    events: Vec<Event>,
}

/// How a server treats every GET, besides the faults of its script.
#[derive(Clone, Debug, Default)]
pub struct Shape {
    /// How long the headers of each answer wait.
    pub delay: Duration,
    /// When not zero, the server answers one request after the other, in
    /// the order they arrive, each taking this long before its delay.
    pub each: Duration,
    /// When given, a request that comes while this many are being answered
    /// meets this fault after its delay.
    pub at_most: Option<(usize, Fault)>,
    /// When given, a request beyond this many in one second is answered 503
    /// after its delay.
    pub per_second: Option<usize>,
    /// When given, this share of the requests, by chance, meets this fault
    /// after its delay.
    pub at_random: Option<(f64, Fault)>,
    /// Another number gives other requests that chance.
    pub luck: u64,
}

impl TestServer {
    /// An HTTP server, which is also an HTTP CONNECT proxy.
    pub fn start() -> Self {
        Self::spawn(Mode::Http)
    }

    /// An HTTPS server whose certificate, for 127.0.0.1, comes from the
    /// private CA of [`CA_PEM`].
    pub fn start_tls() -> Self {
        Self::spawn(Mode::Https(Arc::new(tls_config(SERVER_PEM))))
    }

    /// An HTTPS server whose certificate, from the same CA, is for
    /// `other.example` only: not for the host a client reaches it by.
    pub fn start_tls_other_name() -> Self {
        Self::spawn(Mode::Https(Arc::new(tls_config(OTHER_NAME_PEM))))
    }

    /// A server that accepts connections and never writes a byte: a TLS
    /// handshake or a proxy tunnel asked of it never completes.
    pub fn start_silent() -> Self {
        Self::spawn(Mode::Silent)
    }

    fn spawn(mode: Mode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1");
        let addr = listener.local_addr().expect("local address");
        let https = matches!(mode, Mode::Https(_));
        let shared = Arc::new(Shared::default());
        let accept = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || accept_loop(&listener, &shared, &mode))
        };
        Self {
            addr,
            https,
            shared,
            accept: Some(accept),
        }
    }

    /// The address it listens on.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The URL of `path` on this server, `path` starting with `/`, or empty
    /// for the server itself, as a proxy URL.
    pub fn url(&self, path: &str) -> String {
        let scheme = if self.https { "https" } else { "http" };
        format!("{scheme}://{}{path}", self.addr)
    }

    /// Serves `bytes` at `path`, ahead of the directory of
    /// [`TestServer::serve_dir`].
    pub fn put(&self, path: &str, bytes: impl Into<Vec<u8>>) {
        self.shared
            .lock()
            .objects
            .insert(path.to_string(), Arc::new(bytes.into()));
    }

    /// From now on, each answer that sends the object at `path` has these
    /// headers in place of those given before, such as its `ETag`.
    pub fn describe_as(&self, path: &str, headers: &[(&str, &str)]) {
        let headers = headers.iter().map(|&(n, v)| (n.to_string(), v.to_string()));
        self.shared
            .lock()
            .headers
            .insert(path.to_string(), headers.collect());
    }

    /// From now on, `rule` says for each request for `path`, given the first
    /// byte that it asks for, which object the server has there and what headers
    /// the answer gets: several servers behind one name. It may wait.
    pub fn put_by(&self, path: &str, rule: impl Fn(u64) -> Object + Send + Sync + 'static) {
        self.shared
            .lock()
            .rules
            .insert(path.to_string(), Arc::new(rule));
    }

    /// Puts a cache before a `path` of [`put_by`](Self::put_by): from now on the first answer to each range is
    /// given again to every later request for it, but for one that asks with
    /// `Cache-Control: no-cache` when the cache `honours` that. Such an answer
    /// takes the place of what was kept.
    pub fn cache(&self, path: &str, honours: bool) {
        let kept = Kept {
            honours,
            answers: HashMap::new(),
        };
        self.shared.lock().caches.insert(path.to_string(), kept);
    }

    /// Serves the files of `dir`: the path `/a/b.laz` is the file `a/b.laz`
    /// of `dir`. A path with `..` is not found.
    pub fn serve_dir(&self, dir: impl Into<PathBuf>) {
        self.shared.lock().dir = Some(dir.into());
    }

    /// Scripts the next requests for `path`, one fault each, in order; a
    /// request beyond the script is answered plainly. For a `CONNECT`, the
    /// path is the target `host:port`.
    pub fn faults(&self, path: &str, faults: impl IntoIterator<Item = Fault>) {
        self.shared
            .lock()
            .faults
            .entry(path.to_string())
            .or_default()
            .extend(faults);
    }

    /// Scripts the next requests for any path, after the script of their
    /// own path is spent.
    pub fn faults_any(&self, faults: impl IntoIterator<Item = Fault>) {
        self.shared.lock().any_faults.extend(faults);
    }

    /// From now on, treats every GET as `shape` says.
    pub fn shape(&self, shape: Shape) {
        self.shared.lock().shape = shape;
    }

    /// Every request received so far, in order of arrival.
    pub fn seen(&self) -> Vec<Seen> {
        self.shared.lock().seen.clone()
    }

    /// The connections accepted so far.
    pub fn connections(&self) -> usize {
        self.shared.lock().connections
    }

    /// From now on, the body of each answer is sent only as
    /// [`TestServer::grant`] allows, as on a link whose rate the test sets:
    /// the headers go at once, then the body waits. Faults that write their
    /// own body are not limited.
    ///
    /// A body that waits does not look at its connection, so the server does
    /// not close it when the client does. On Windows a client that is shut
    /// down stays blocked on such a body until its read timeout: a test that
    /// waits for the client's threads to end takes [`Fault::Stall`].
    pub fn limit_rate(&self) {
        self.shared.lock().rate_limited = true;
    }

    /// Lets each body that waits send up to `each` more bytes, and all of
    /// them together at most `link`, shared equally in the order the
    /// connections were accepted. Returns the bytes they will send: what is
    /// granted beyond the end of a body is lost.
    pub fn grant(&self, each: u64, link: Option<u64>) -> u64 {
        let mut state = self.shared.lock();
        let waiting: Vec<(usize, u64)> = state.unsent.iter().map(|(c, left)| (*c, *left)).collect();
        let count = waiting.len() as u64;
        let mut total = 0;
        for (i, (connection, left)) in waiting.into_iter().enumerate() {
            let share = match link {
                Some(link) if count > 0 => {
                    let extra = u64::from((i as u64) < link % count);
                    each.min(link / count + extra)
                }
                _ => each,
            };
            state.allowance.insert(connection, share);
            total += share.min(left);
        }
        drop(state);
        self.shared.granted.notify_all();
        total
    }

    /// Lets the body of this connection ([`Seen::connection`]), if it waits,
    /// send up to `bytes` more. Returns whether it waits.
    pub fn grant_to(&self, connection: usize, bytes: u64) -> bool {
        let mut state = self.shared.lock();
        let waits = state.unsent.contains_key(&connection);
        if waits {
            state.allowance.insert(connection, bytes);
        }
        drop(state);
        self.shared.granted.notify_all();
        waits
    }

    /// The bodies that wait for a grant: not one whose last bytes were
    /// granted and are on their way.
    pub fn waiting(&self) -> usize {
        self.shared.lock().unsent.len()
    }

    /// The bytes of bodies sent so far, every answer together, counted
    /// before they are written: a client never holds bytes the count does
    /// not have yet.
    pub fn body_bytes(&self) -> u64 {
        self.shared.lock().body_bytes
    }

    /// What the server knows, as text for the failure of a test that hangs:
    /// its counts, each open connection with the last thing that happened on
    /// it, the longest times in which nothing happened, and the last events.
    /// The times are those of this call minus those of the events.
    pub fn describe(&self) -> String {
        let now = Instant::now();
        let state = self.shared.lock();
        let ago = |at: Instant| {
            format!(
                "{:.3} s ago",
                now.saturating_duration_since(at).as_secs_f64()
            )
        };
        let show = |event: &Event| {
            format!(
                "    {}: connection {}: {}\n",
                ago(event.at),
                event.connection,
                event.what
            )
        };
        let mut text = format!(
            "the test server at {}: {} requests on {} connections, {} bytes of bodies; {} \
             bodies wait for a grant, {} requests are held\n  open connections:\n",
            self.addr,
            state.seen.len(),
            state.connections,
            state.body_bytes,
            state.unsent.len(),
            state.holding.values().sum::<usize>(),
        );
        let mut open: Vec<usize> = state.sockets.keys().copied().collect();
        open.sort_unstable();
        for index in open {
            if let Some(last) = state.events.iter().rev().find(|e| e.connection == index) {
                text.push_str(&show(last));
            }
        }
        let mut gaps: Vec<(Duration, &Event, &Event)> = state
            .events
            .windows(2)
            .map(|pair| {
                let gap = pair[1].at.saturating_duration_since(pair[0].at);
                (gap, &pair[0], &pair[1])
            })
            .collect();
        gaps.sort_by_key(|(gap, _, _)| std::cmp::Reverse(*gap));
        text.push_str("  the longest times without an event:\n");
        for (gap, before, after) in gaps.iter().take(12) {
            text.push_str(&format!("   {:.3} s between\n", gap.as_secs_f64()));
            text.push_str(&show(before));
            text.push_str(&show(after));
        }
        text.push_str("  the last events:\n");
        let skipped = state.events.len().saturating_sub(24);
        for event in &state.events[skipped..] {
            text.push_str(&show(event));
        }
        text
    }
}

/// How long a stopping server waits for its connections to end before it
/// fails the test.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// Stops the server: its connections are shut down and their threads
/// joined. On Windows that does not wake a thread that reads a connection which
/// its client keeps open: it waits until the client closes the connection, or for
/// the 120 s after which the system drops a half-closed one. The other systems
/// would wake it, and are not asked to, so that a test which fails there fails
/// everywhere. A test must therefore close its clients, or drop them, before its
/// servers (the fields of a structure are dropped from the first to the last); one
/// that does not fails here after 10 s, naming the server and the connections
/// still open, instead of hanging.
impl Drop for TestServer {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        // Wakes the accept loop, which then sees that the server stops.
        let _ = TcpStream::connect(self.addr);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
        let (sockets, handlers) = {
            let mut state = self.shared.lock();
            (
                std::mem::take(&mut state.sockets),
                std::mem::take(&mut state.handlers),
            )
        };
        self.shared.held.notify_all();
        self.shared.granted.notify_all();
        let how = if cfg!(windows) {
            Shutdown::Both
        } else {
            Shutdown::Write
        };
        for socket in sockets.values().flatten() {
            let _ = socket.shutdown(how);
        }
        let deadline = Instant::now() + STOP_TIMEOUT;
        let mut stuck = Vec::new();
        for (index, handler) in handlers {
            while !handler.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(1));
            }
            if handler.is_finished() {
                let _ = handler.join();
            } else {
                stuck.push(index);
            }
        }
        if !stuck.is_empty() && !thread::panicking() {
            panic!(
                "the test server at {} could not stop within {} s: its connections {stuck:?} \
                 are still open, their client keeping them; close or drop every client of a \
                 server before the server",
                self.addr,
                STOP_TIMEOUT.as_secs()
            );
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    fn next_fault(&self, path: &str) -> Option<Fault> {
        let mut state = self.lock();
        let own = state.faults.get_mut(path).and_then(VecDeque::pop_front);
        own.or_else(|| state.any_faults.pop_front())
    }

    fn record(&self, seen: Seen, fault: Option<&Fault>) {
        let what = match fault {
            Some(fault) => format!("{} {}, to meet {fault:?}", seen.method, seen.target),
            None => format!("{} {}", seen.method, seen.target),
        };
        self.event(seen.connection, what);
        self.lock().seen.push(seen);
    }

    fn event(&self, connection: usize, what: impl Into<String>) {
        let what = what.into();
        let mut state = self.lock();
        // Under the lock, so that the events are in the order of their times.
        let at = Instant::now();
        state.events.push(Event {
            at,
            connection,
            what,
        });
    }

    /// A GET arrived: waits as the shape of the server says. Returns the
    /// fault that the shape gives it, if any.
    fn enter(&self) -> Option<Fault> {
        let (wait, fault) = {
            let mut state = self.lock();
            state.answering += 1;
            let shape = state.shape.clone();
            let mut wait = shape.delay;
            if !shape.each.is_zero() {
                let now = Instant::now();
                let slot = state.next_slot.map_or(now, |slot| slot.max(now));
                state.next_slot = Some(slot + shape.each);
                wait += slot + shape.each - now;
            }
            let now = Instant::now();
            let second = match state.second {
                Some((from, count)) if now - from < Duration::from_secs(1) => (from, count + 1),
                _ => (now, 1),
            };
            state.second = Some(second);
            state.asked += 1;
            // SplitMix64 of the number of the request, as a share.
            let asked = state.asked + (shape.luck << 32);
            let mut z = asked.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            let drawn = ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64;
            let fault = match (shape.at_most, shape.at_random) {
                (Some((most, fault)), _) if state.answering > most => Some(fault),
                _ if shape.per_second.is_some_and(|most| second.1 > most) => {
                    Some(Fault::Status(503))
                }
                (_, Some((share, fault))) if drawn < share => Some(fault),
                _ => None,
            };
            (wait, fault)
        };
        // A stopping server does not wait for the requests that queue.
        let until = Instant::now() + wait;
        while !self.stopping() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            thread::sleep(left.min(Duration::from_millis(200)));
        }
        fault
    }

    fn object(&self, path: &str) -> Option<Arc<Vec<u8>>> {
        let state = self.lock();
        if let Some(object) = state.objects.get(path) {
            return Some(Arc::clone(object));
        }
        let mut file = state.dir.clone()?;
        drop(state);
        let relative = Path::new(path.trim_start_matches('/'));
        if relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
        {
            return None;
        }
        file.push(relative);
        fs::read(file).ok().map(Arc::new)
    }

    /// Sends `body` as grants allow, then returns.
    ///
    /// A body waits until its last bytes are granted, not until they are
    /// written: a test that has them may at once wait for the next body and
    /// grant it its bytes, before this thread runs again. Were this body
    /// still among those that wait, it would be taken for the next one, and
    /// the grant would go to it and be lost. An empty body never waits.
    fn write_granted(&self, index: usize, stream: &mut impl Write, body: &[u8]) -> io::Result<()> {
        if body.is_empty() {
            return Ok(());
        }
        self.lock().unsent.insert(index, body.len() as u64);
        let mut sent = 0;
        let written = loop {
            if sent == body.len() {
                break Ok(());
            }
            let allowed = {
                let mut state = self.lock();
                loop {
                    if self.stopping() {
                        break None;
                    }
                    if let Some(allowance) = state.allowance.remove(&index)
                        && allowance > 0
                    {
                        let left = (body.len() - sent) as u64;
                        let allowed = allowance.min(left);
                        // Counted before the write, and with the grant
                        // taken: a client that has the bytes may grant more
                        // at once, which counts what is left.
                        state.body_bytes += allowed;
                        if allowed == left {
                            state.unsent.remove(&index);
                        } else {
                            state.unsent.insert(index, left - allowed);
                        }
                        break Some(allowed as usize);
                    }
                    state = self
                        .granted
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };
            let Some(allowed) = allowed else {
                break Err(io::Error::from(io::ErrorKind::Interrupted));
            };
            if let Err(error) = stream
                .write_all(&body[sent..sent + allowed])
                .and_then(|()| stream.flush())
            {
                break Err(error);
            }
            sent += allowed;
        };
        // A body cut short.
        let mut state = self.lock();
        state.unsent.remove(&index);
        state.allowance.remove(&index);
        written
    }

    /// Waits until `count` requests are held, then releases them all.
    /// Returns false when the server stops first.
    fn hold(&self, count: usize) -> bool {
        let mut state = self.lock();
        let held = state.holding.entry(count).or_default();
        *held += 1;
        if *held >= count {
            *held = 0;
            *state.releases.entry(count).or_default() += 1;
            self.held.notify_all();
            return true;
        }
        let release = state.releases.get(&count).copied();
        while state.releases.get(&count).copied() == release && !self.stopping() {
            state = self
                .held
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        !self.stopping()
    }
}

fn accept_loop(listener: &TcpListener, shared: &Arc<Shared>, mode: &Mode) {
    for stream in listener.incoming() {
        if shared.stopping() {
            break;
        }
        let Ok(stream) = stream else { continue };
        let _ = stream.set_nodelay(true);
        let mut state = shared.lock();
        let index = state.connections;
        state.connections += 1;
        state.events.push(Event {
            at: Instant::now(),
            connection: index,
            what: "accepted".to_string(),
        });
        if let Ok(clone) = stream.try_clone() {
            state.sockets.insert(index, vec![clone]);
        }
        let handler = {
            let shared = Arc::clone(shared);
            let mode = mode.clone();
            thread::spawn(move || handle(&shared, index, stream, &mode))
        };
        state.handlers.push((index, handler));
    }
}

/// The socket of a connection, whose writes [`Fault::TrickleWire`] slows to
/// a byte at a time, below TLS on an HTTPS server.
struct Wire {
    stream: TcpStream,
    every: Arc<Mutex<Option<Duration>>>,
}

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buf)
    }
}

impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let every = *self.every.lock().unwrap_or_else(PoisonError::into_inner);
        match every {
            Some(every) if !buf.is_empty() => {
                self.stream.write_all(&buf[..1])?;
                thread::sleep(every);
                Ok(1)
            }
            _ => self.stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// Removes the sockets of a connection from the state when it ends.
struct Unregister<'a> {
    shared: &'a Shared,
    index: usize,
}

impl Drop for Unregister<'_> {
    fn drop(&mut self) {
        self.shared.lock().sockets.remove(&self.index);
        self.shared.event(self.index, "closed");
    }
}

fn handle(shared: &Shared, index: usize, stream: TcpStream, mode: &Mode) {
    let Ok(raw) = stream.try_clone() else { return };
    // Declared after `stream` and `raw`, so dropped before them: the clone
    // kept in the state is gone when the connection's own socket closes.
    let _unregister = Unregister { shared, index };
    match mode {
        Mode::Silent => {
            let mut stream = stream;
            read_until_closed(&mut stream);
        }
        Mode::Http => {
            let every = Arc::new(Mutex::new(None));
            let wire = Wire {
                stream,
                every: Arc::clone(&every),
            };
            serve(shared, index, wire, &raw, &every, false);
        }
        Mode::Https(config) => {
            let Ok(connection) = rustls::ServerConnection::new(Arc::clone(config)) else {
                return;
            };
            let every = Arc::new(Mutex::new(None));
            let wire = Wire {
                stream,
                every: Arc::clone(&every),
            };
            serve(
                shared,
                index,
                rustls::StreamOwned::new(connection, wire),
                &raw,
                &every,
                true,
            );
        }
    }
}

/// Serves the requests of one connection until it closes or a fault closes
/// it.
fn serve(
    shared: &Shared,
    index: usize,
    mut stream: impl Read + Write,
    raw: &TcpStream,
    wire: &Mutex<Option<Duration>>,
    https: bool,
) {
    loop {
        let Some(line) = read_line(&mut stream) else {
            return;
        };
        if line.is_empty() {
            continue;
        }
        let mut words = line.split(' ');
        let method = words.next().unwrap_or_default().to_string();
        let target = words.next().unwrap_or_default().to_string();
        let path = target.split('?').next().unwrap_or_default().to_string();
        let fault = shared.next_fault(&path);
        if fault == Some(Fault::Reset) {
            shared.record(
                Seen {
                    connection: index,
                    method,
                    target,
                    headers: Vec::new(),
                },
                fault.as_ref(),
            );
            return;
        }
        let Some(headers) = read_headers(&mut stream) else {
            return;
        };
        let client_closes =
            header(&headers, "connection").is_some_and(|value| value.eq_ignore_ascii_case("close"));
        shared.record(
            Seen {
                connection: index,
                method: method.clone(),
                target: target.clone(),
                headers: headers.clone(),
            },
            fault.as_ref(),
        );
        if method == "CONNECT" && !https {
            drop(stream);
            tunnel(shared, index, raw, &target, fault);
            return;
        }
        let keep_open = if method == "GET" || method == "PUT" {
            let fault = shared.enter().or(fault);
            let kept = answer(shared, index, &mut stream, wire, &path, &headers, fault);
            shared.lock().answering -= 1;
            kept
        } else {
            write_head(&mut stream, 405, &[], Some(0)).is_ok()
        };
        if !keep_open || client_closes {
            shared.event(index, "over, to be closed by the server");
            return;
        }
        shared.event(index, "answered");
    }
}

/// Answers a GET, or a PUT without a body, which is answered as a GET is: how
/// the EC2 metadata service is asked for a token. Returns whether the connection stays open.
fn answer(
    shared: &Shared,
    index: usize,
    stream: &mut (impl Read + Write),
    wire: &Mutex<Option<Duration>>,
    path: &str,
    request: &[(String, String)],
    fault: Option<Fault>,
) -> bool {
    let fault = match fault {
        Some(Fault::HoldThen(count, then)) => {
            if !shared.hold(count) {
                return false;
            }
            Some(*then)
        }
        other => other,
    };
    let mut extra = Vec::new();
    let mut ignore_range = false;
    match &fault {
        Some(Fault::EndlessTrailers {
            status: Some(status),
            every,
        }) => {
            // The connection is closed after the answer, and says so.
            let mut headers = vec![
                ("Transfer-Encoding".to_string(), "chunked".to_string()),
                ("Connection".to_string(), "close".to_string()),
            ];
            if (300..400).contains(status) {
                headers.push(("Location".to_string(), "/moved".to_string()));
            }
            let written = write_head(stream, *status, &headers, None)
                .and_then(|()| write_chunk(stream, b"not the object"))
                .and_then(|()| endless_trailers(stream, *every));
            let _ = written;
            return false;
        }
        Some(Fault::TricklePage { status, every }) => {
            let page = [b'p'; 1000];
            let close = [("Connection".to_string(), "close".to_string())];
            let _ = write_head(stream, *status, &close, Some(page.len() as u64))
                .and_then(|()| write_trickle(stream, &page, *every));
            return false;
        }
        Some(Fault::TrickleWire(every)) => {
            *wire.lock().unwrap_or_else(PoisonError::into_inner) = Some(*every);
        }
        Some(Fault::Status(status)) => return write_head(stream, *status, &[], Some(0)).is_ok(),
        Some(Fault::Refuse {
            status,
            headers,
            body,
        }) => {
            let mut headers = headers.clone();
            headers.push(("Transfer-Encoding".to_string(), "chunked".to_string()));
            return write_head(stream, *status, &headers, None)
                .and_then(|()| write_chunk(stream, body.as_bytes()))
                .and_then(|()| stream.write_all(b"0\r\n\r\n"))
                .and_then(|()| stream.flush())
                .is_ok();
        }
        Some(Fault::RefuseCut(status, body, sent)) => {
            let _ = write_head(stream, *status, &[], Some(body.len() as u64))
                .and_then(|()| stream.write_all(&body.as_bytes()[..*sent]))
                .and_then(|()| stream.flush());
            return false;
        }
        Some(Fault::Raw(text)) => {
            let _ = stream
                .write_all(text.as_bytes())
                .and_then(|()| stream.flush());
            return false;
        }
        Some(Fault::Delay(delay)) => thread::sleep(*delay),
        Some(Fault::Hold(count)) => {
            if !shared.hold(*count) {
                return false;
            }
        }
        Some(Fault::Stall) => {
            read_until_closed(stream);
            return false;
        }
        Some(Fault::Drop | Fault::Reset) => return false,
        Some(Fault::IgnoreRange) => ignore_range = true,
        Some(Fault::Redirect(status, location)) => {
            let headers = [("Location".to_string(), location.clone())];
            return write_head(stream, *status, &headers, Some(0)).is_ok();
        }
        Some(Fault::Header(name, value)) => extra.push((name.clone(), value.clone())),
        Some(Fault::Headers(headers)) => extra.extend(headers.iter().cloned()),
        Some(Fault::Close | Fault::Unframed(_)) => {
            extra.push(("Connection".to_string(), "close".to_string()));
        }
        Some(Fault::Chunked(_) | Fault::Endless | Fault::TrickleFraming(_)) => {
            extra.push(("Transfer-Encoding".to_string(), "chunked".to_string()));
        }
        Some(Fault::EndlessTrailers { .. }) => {
            extra.push(("Transfer-Encoding".to_string(), "chunked".to_string()));
            extra.push(("Connection".to_string(), "close".to_string()));
        }
        _ => {}
    }
    let range = header(request, "range").and_then(parse_range);
    let rule = shared.lock().rules.get(path).cloned();
    let is_fresh = header(request, "cache-control") == Some("no-cache");
    let kept = shared.lock().caches.get(path).and_then(|cache| {
        let kept = cache.answers.get(&range).cloned();
        kept.filter(|_| !(cache.honours && is_fresh))
    });
    let object = if let Some((object, headers)) = kept {
        extra.extend(headers);
        object
    } else if let Some(rule) = rule {
        let (object, headers) = rule(range.map_or(0, |(first, _)| first));
        if let Some(cache) = shared.lock().caches.get_mut(path) {
            let answer = (Arc::clone(&object), headers.clone());
            cache.answers.insert(range, answer);
        }
        extra.extend(headers);
        object
    } else {
        let Some(object) = shared.object(path) else {
            return write_head(stream, 404, &extra, Some(0)).is_ok();
        };
        extra.extend(shared.lock().headers.get(path).cloned().unwrap_or_default());
        object
    };
    let length = object.len() as u64;
    let (status, body) = match range {
        Some((first, last)) if !ignore_range => {
            let last = last.map_or(length.saturating_sub(1), |last| {
                last.min(length.saturating_sub(1))
            });
            if first >= length || last < first {
                extra.push(("Content-Range".to_string(), format!("bytes */{length}")));
                return write_head(stream, 416, &extra, Some(0)).is_ok();
            }
            extra.push((
                "Content-Range".to_string(),
                match &fault {
                    Some(Fault::Total(total)) => format!("bytes {first}-{last}/{total}"),
                    _ => format!("bytes {first}-{last}/{length}"),
                },
            ));
            (206, &object[first as usize..=last as usize])
        }
        _ => (200, &object[..]),
    };
    let content_length = match &fault {
        Some(
            Fault::Chunked(_)
            | Fault::Endless
            | Fault::Unframed(_)
            | Fault::EndlessTrailers { .. }
            | Fault::TrickleFraming(_),
        ) => None,
        Some(Fault::ContentLength(announced)) => Some(*announced),
        _ => Some(body.len() as u64),
    };
    let head = match &fault {
        Some(Fault::TrickleHeaders(every)) => {
            write_trickle(stream, &head_text(status, &extra, content_length), *every)
        }
        _ => write_head(stream, status, &extra, content_length),
    };
    if head.is_err() {
        return false;
    }
    let cut = |bytes: usize| &body[..bytes.min(body.len())];
    // The bytes of the body that a write below sends, when it succeeds.
    let body_sent = match &fault {
        Some(Fault::StallBody(bytes) | Fault::Truncate(bytes)) => cut(*bytes).len(),
        Some(Fault::Unframed(bytes) | Fault::Chunked(bytes)) => {
            cut(bytes.unwrap_or(body.len())).len()
        }
        Some(Fault::Endless | Fault::ContentLength(_)) => 0,
        _ => body.len(),
    };
    // Faults that write a body of their own are not limited in rate.
    let own_body = matches!(
        fault,
        Some(
            Fault::TrickleBody(_)
                | Fault::StallBody(_)
                | Fault::Truncate(_)
                | Fault::Unframed(_)
                | Fault::Chunked(_)
                | Fault::EndlessTrailers { .. }
                | Fault::TrickleFraming(_)
                | Fault::Endless
                | Fault::ContentLength(_)
        )
    );
    let granted = {
        let mut state = shared.lock();
        let granted = state.rate_limited && !own_body;
        // Counted before the bytes are written, so that a client never has
        // them before the count does; a write that fails still counts. A
        // body sent as grants allow counts as it goes.
        if !granted {
            state.body_bytes += body_sent as u64;
        }
        granted
    };
    let written = match &fault {
        Some(Fault::TrickleBody(every)) => write_trickle(stream, body, *every),
        Some(Fault::StallBody(bytes) | Fault::Truncate(bytes)) => stream.write_all(cut(*bytes)),
        Some(Fault::Unframed(bytes)) => stream.write_all(cut(bytes.unwrap_or(body.len()))),
        Some(Fault::Chunked(bytes)) => write_chunk(stream, cut(bytes.unwrap_or(body.len())))
            .and_then(|()| stream.write_all(b"0\r\n\r\n")),
        Some(Fault::EndlessTrailers { every, .. }) => {
            write_chunk(stream, body).and_then(|()| endless_trailers(stream, *every))
        }
        Some(Fault::TrickleFraming(every)) => {
            let size = format!("{:x};ext={}\r\n", body.len(), "e".repeat(1000));
            write_trickle(stream, size.as_bytes(), *every)
                .and_then(|()| stream.write_all(body))
                .and_then(|()| stream.write_all(b"\r\n0\r\n\r\n"))
        }
        Some(Fault::Endless) => {
            let zeros = [0; 16 << 10];
            let mut written = write_chunk(stream, body);
            for _ in 0..NO_END / zeros.len() {
                if written.is_err() {
                    break;
                }
                written = write_chunk(stream, &zeros);
            }
            written.and_then(|()| stream.write_all(b"0\r\n\r\n"))
        }
        Some(Fault::ContentLength(announced)) => {
            let announced = usize::try_from(*announced).unwrap_or(usize::MAX);
            let mut written = stream.write_all(cut(announced));
            let mut left = announced.saturating_sub(body.len()).min(NO_END);
            let zeros = [0; 16 << 10];
            while written.is_ok() && left > 0 {
                let block = left.min(zeros.len());
                written = stream.write_all(&zeros[..block]);
                left -= block;
            }
            written
        }
        // Counted as it goes.
        _ if granted => return shared.write_granted(index, stream, body).is_ok(),
        _ => stream.write_all(body),
    };
    let written = written.and_then(|()| stream.flush());
    *wire.lock().unwrap_or_else(PoisonError::into_inner) = None;
    if written.is_err() {
        return false;
    }
    match fault {
        Some(Fault::StallBody(_)) => {
            read_until_closed(stream);
            false
        }
        Some(
            Fault::Truncate(_)
            | Fault::Close
            | Fault::Unframed(_)
            | Fault::Endless
            | Fault::EndlessTrailers { .. },
        ) => false,
        _ => true,
    }
}

/// Answers a CONNECT: opens the connection to `target` and copies bytes both
/// ways until either side closes. [`Fault::Stall`] never answers it, and
/// [`Fault::Status`] refuses it.
fn tunnel(shared: &Shared, index: usize, client: &TcpStream, target: &str, fault: Option<Fault>) {
    let Ok(mut client) = client.try_clone() else {
        return;
    };
    match fault {
        Some(Fault::Stall) => return read_until_closed(&mut client),
        Some(Fault::Status(status)) => {
            let _ = write_head(&mut client, status, &[], Some(0));
            return;
        }
        _ => {}
    }
    let Ok(upstream) = TcpStream::connect(target) else {
        let _ = write_head(&mut client, 502, &[], Some(0));
        return;
    };
    if let Ok(clone) = upstream.try_clone() {
        shared.lock().sockets.entry(index).or_default().push(clone);
    }
    if client
        .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
        .is_err()
    {
        return;
    }
    let (Ok(mut from_client), Ok(mut to_client), Ok(mut from_upstream), mut to_upstream) = (
        client.try_clone(),
        client.try_clone(),
        upstream.try_clone(),
        upstream,
    ) else {
        return;
    };
    let downstream = thread::spawn(move || {
        let _ = io::copy(&mut from_upstream, &mut to_client);
        let _ = to_client.shutdown(Shutdown::Both);
        let _ = from_upstream.shutdown(Shutdown::Both);
    });
    let _ = io::copy(&mut from_client, &mut to_upstream);
    let _ = to_upstream.shutdown(Shutdown::Both);
    let _ = from_client.shutdown(Shutdown::Both);
    let _ = downstream.join();
}

/// `bytes=first-last` or `bytes=first-`.
fn parse_range(value: &str) -> Option<(u64, Option<u64>)> {
    let (first, last) = value.trim().strip_prefix("bytes=")?.split_once('-')?;
    let first = first.trim().parse().ok()?;
    let last = match last.trim() {
        "" => None,
        digits => Some(digits.parse().ok()?),
    };
    Some((first, last))
}

/// The status line and headers of an answer, with `Content-Length` when
/// it is given.
fn head_text(status: u16, headers: &[(String, String)], content_length: Option<u64>) -> Vec<u8> {
    let reason = match status {
        200 => "OK",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        307 => "Temporary Redirect",
        404 => "Not Found",
        407 => "Proxy Authentication Required",
        416 => "Range Not Satisfiable",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Status",
    };
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    if let Some(length) = content_length {
        head.push_str(&format!("Content-Length: {length}\r\n"));
    }
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    head.into_bytes()
}

fn write_head(
    stream: &mut impl Write,
    status: u16,
    headers: &[(String, String)],
    content_length: Option<u64>,
) -> io::Result<()> {
    stream.write_all(&head_text(status, headers, content_length))?;
    stream.flush()
}

/// Writes `bytes` one at a time, one every `every`.
fn write_trickle(stream: &mut impl Write, bytes: &[u8], every: Duration) -> io::Result<()> {
    for byte in bytes {
        stream.write_all(&[*byte])?;
        stream.flush()?;
        thread::sleep(every);
    }
    Ok(())
}

/// Ends a chunked body with its last chunk, then sends trailer lines of 100
/// bytes, one every `every`, until the client closes the connection.
fn endless_trailers(stream: &mut impl Write, every: Duration) -> io::Result<()> {
    stream.write_all(b"0\r\n")?;
    let line = format!("x-trailer: {}\r\n", "t".repeat(87));
    loop {
        stream.write_all(line.as_bytes())?;
        stream.flush()?;
        if !every.is_zero() {
            thread::sleep(every);
        }
    }
}

/// Writes one chunk of a chunked body; an empty one is skipped, since it
/// would end the body.
fn write_chunk(stream: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    stream.write_all(format!("{:x}\r\n", bytes.len()).as_bytes())?;
    stream.write_all(bytes)?;
    stream.write_all(b"\r\n")
}

/// Reads a line ending in CRLF, a byte at a time so that nothing after it is
/// taken from the socket. `None` at the end of the connection.
fn read_line(stream: &mut impl Read) -> Option<String> {
    let mut line = Vec::new();
    let mut byte = [0];
    loop {
        match stream.read(&mut byte) {
            Ok(0) => return None,
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
        if byte[0] == b'\n' {
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return String::from_utf8(line).ok();
        }
        line.push(byte[0]);
        if line.len() > MAX_LINE {
            return None;
        }
    }
}

fn read_headers(stream: &mut impl Read) -> Option<Vec<(String, String)>> {
    let mut headers = Vec::new();
    loop {
        let line = read_line(stream)?;
        if line.is_empty() {
            return Some(headers);
        }
        let (name, value) = line.split_once(':')?;
        headers.push((name.trim().to_string(), value.trim().to_string()));
    }
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// Reads until the other side closes the connection or the server stops.
fn read_until_closed(stream: &mut impl Read) {
    let mut buf = [0; 1024];
    while matches!(stream.read(&mut buf), Ok(n) if n > 0) {}
}

fn tls_config(certificate: &[u8]) -> rustls::ServerConfig {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let certificates = CertificateDer::pem_slice_iter(certificate)
        .collect::<Result<Vec<_>, _>>()
        .expect("the test server's certificate");
    let key = PrivateKeyDer::from_pem_slice(SERVER_KEY).expect("the test server's key");
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("TLS versions")
        .with_no_client_auth()
        .with_single_cert(certificates, key)
        .expect("the test server's identity")
}

/// The tests of the server itself. They run in each test target that
/// includes this file.
#[cfg(test)]
mod tests {
    use super::*;

    /// The connection of a client that acts on the bytes it has before the
    /// server's thread runs again: at each write, what waits then and what
    /// a grant made then sends.
    struct Prompt<'a> {
        server: &'a TestServer,
        seen: Vec<(usize, usize, u64)>,
    }

    impl Write for Prompt<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let waiting = self.server.waiting();
            let granted = self.server.grant(100, None);
            self.seen.push((bytes.len(), waiting, granted));
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A client that has the last bytes of a body sees no body wait, and
    /// grants nothing to the one it has: the next body on the connection
    /// waits for a grant of its own. The body once waited until the
    /// server's thread ran again, which made tests of the scheduler hang
    /// under load, their grant for the next body lost.
    #[test]
    fn a_body_whose_last_bytes_are_granted_no_longer_waits() {
        let server = TestServer::start();
        let mut client = Prompt {
            server: &server,
            seen: Vec::new(),
        };
        let connection = 7;
        thread::scope(|scope| {
            let body = scope.spawn(|| {
                let written = server
                    .shared
                    .write_granted(connection, &mut client, &[1; 150]);
                (written, client.seen)
            });
            while server.waiting() == 0 && !body.is_finished() {
                thread::yield_now();
            }
            // The rest is granted at the first write.
            assert_eq!(server.grant(100, None), 100);
            let (written, seen) = body.join().unwrap();
            written.unwrap();
            assert_eq!(seen, [(100, 1, 50), (50, 0, 0)]);
        });
        assert_eq!(server.body_bytes(), 150);
        assert!(server.shared.lock().allowance.is_empty());
    }

    /// An empty body does not wait, not even for a moment: a grant for the
    /// next body that came then would go to it. Its connection has a grant
    /// here that is not its own, which a body that waits takes or drops.
    #[test]
    fn an_empty_body_takes_no_grant() {
        let server = TestServer::start();
        let connection = 7;
        server.shared.lock().allowance.insert(connection, 100);
        let mut sent = Vec::new();
        server
            .shared
            .write_granted(connection, &mut sent, &[])
            .unwrap();
        assert!(sent.is_empty());
        assert_eq!(server.shared.lock().allowance.get(&connection), Some(&100));
    }
}
