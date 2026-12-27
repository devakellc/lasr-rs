//! A remote file whose servers do not agree (IO-1, D219): one of those behind a
//! balancer has another version, or each names the same one in its own way. No
//! byte of another version is given without a word, and what each costs in
//! requests is bounded.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use lasrust_io::las::LasFile;
use lasrust_io::{
    Batch, BatchRead, ByteSource, ByteSources, Catalog, Error, Location, ReadKind, Warning,
    WarningKind,
};

use super::remote::{KEYS, locations, long_las, requests, s3_sources, sources};
use super::replaced::{is_changed, other};
use super::test_server::{Fault, TestServer};

const PATH: &str = "/a.las";
/// Behind the first 64 KiB.
const FAR: std::ops::Range<u64> = 70_000..70_100;

type Told = (Arc<Vec<u8>>, Vec<(String, String)>);

/// The old file and another of the same length, with another day in its header
/// and other points.
fn files() -> (Arc<Vec<u8>>, Arc<Vec<u8>>) {
    let old = long_las(KEYS);
    let mut new = other(old.clone());
    new[66_000..].iter_mut().for_each(|byte| *byte ^= 1);
    (Arc::new(old), Arc::new(new))
}

fn say(file: &Arc<Vec<u8>>, tag: &str, date: &str) -> Told {
    let headers = [("ETag", tag), ("Last-Modified", date)];
    let given = headers.iter().filter(|(_, value)| !value.is_empty());
    let given = given.map(|(name, value)| (name.to_string(), value.to_string()));
    (Arc::clone(file), given.collect())
}

/// Sources, the catalog of the file at [`PATH`] as `rule` gives it, and the file.
struct Opened {
    sources: ByteSources,
    catalog: Catalog,
    file: LasFile,
    /// Dropped last, once nothing holds a connection to it.
    server: TestServer,
}

fn open(ceiling: usize, rule: impl Fn(u64) -> Told + Send + Sync + 'static) -> Opened {
    let server = TestServer::start();
    server.put_by(PATH, rule);
    let sources = sources(ceiling);
    let catalog = Catalog::build(&locations(&server, &[PATH.into()]), &sources).unwrap();
    let file = catalog.open(0, &sources).unwrap();
    Opened {
        server,
        sources,
        catalog,
        file,
    }
}

impl Opened {
    fn read(&self, range: std::ops::Range<u64>) -> Result<Vec<u8>, Error> {
        self.file.source().read(range)
    }
}

/// Numbers by chance, the same in each run.
fn chance(luck: &AtomicU64) -> u64 {
    let mut x = luck.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn is_mixed(error: &Error) {
    assert!(error.concerns_run(), "{error}");
    let text = error.to_string();
    assert!(text.contains("give different versions"), "{text}");
}

/// One of two servers has the new file: the points come from it, and the header
/// is read again from the other one, for ever. Each of the six attempts reads the
/// header eight times, and the next read starts anew.
#[test]
fn a_server_that_is_ahead_is_an_error() {
    let (old, new) = files();
    let opened = open(1, move |first| match first {
        0 => say(&old, "\"old\"", ""),
        _ => say(&new, "\"new\"", ""),
    });
    for reads in 1..3 {
        let error = opened.read(FAR).unwrap_err();
        is_mixed(&error);
        assert!(error.to_string().contains("(6 attempts)"), "{error}");
        assert_eq!(requests(&opened.sources), (1 + reads * 48, reads * 6));
    }
}

/// Servers with the same file that come into step while it is read, and later.
#[test]
fn servers_out_of_step_for_a_while_are_no_error() {
    // The header has the old tag 20 times more: the third attempt gets the new.
    for (behind, first_is_good) in [(20, true), (48, false)] {
        let (file, _) = files();
        let before = Arc::clone(&file);
        let opened = open(1, move |_| say(&before, "\"a\"", ""));
        let left = AtomicU64::new(behind);
        opened.server.put_by(PATH, move |first| {
            let is_behind = first == 0
                && (left.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)))
                    .is_ok();
            say(&file, if is_behind { "\"a\"" } else { "\"b\"" }, "")
        });
        match opened.read(FAR) {
            Ok(_) => assert!(first_is_good),
            Err(error) => {
                assert!(!first_is_good);
                is_mixed(&error);
            }
        }
        opened.read(FAR).unwrap();
        assert_eq!(requests(&opened.sources).0, 1 + behind + 1);
    }
}

/// One of the servers of a sound file answers seldom, with a tag of its own: the
/// answer is asked for again, and comes from another one.
#[test]
fn a_server_that_answers_seldom_is_no_error() {
    let luck = Arc::new(AtomicU64::new(7));
    for _ in 0..15 {
        let (file, _) = files();
        let luck = Arc::clone(&luck);
        let opened = open(4, move |_| {
            let is_seldom = chance(&luck).is_multiple_of(50);
            say(&file, if is_seldom { "\"b\"" } else { "\"a\"" }, "")
        });
        for i in 0..100 {
            opened.read(FAR.start + i..FAR.end + i).unwrap();
        }
    }
}

/// A cache that keeps the header, before servers that have another tag for the
/// same file since: the header is asked for past it. One that gives what it kept
/// all the same is an error, and no other request asks to go past it.
#[test]
fn a_cache_is_asked_for_what_the_server_has() {
    for honours in [true, false] {
        let (file, _) = files();
        let before = Arc::clone(&file);
        let server = TestServer::start();
        server.cache(PATH, honours);
        server.put_by(PATH, move |_| say(&before, "\"a\"", ""));
        let sources = sources(1);
        let catalog = Catalog::build(&locations(&server, &[PATH.into()]), &sources).unwrap();
        server.put_by(PATH, move |_| say(&file, "\"b\"", ""));
        let opened = catalog.open(0, &sources).unwrap();
        match opened.source().read(FAR) {
            Ok(_) => assert!(honours),
            Err(error) => {
                assert!(!honours, "{error}");
                is_mixed(&error);
            }
        }
        let seen = server.seen();
        assert_eq!(seen.len(), if honours { 3 } else { 1 + 6 * 9 });
        for (i, seen) in seen.iter().enumerate() {
            let is_header = seen.header("range") == Some("bytes=0-65535");
            let expected = (i > 0 && is_header).then_some("no-cache");
            assert_eq!(seen.header("cache-control"), expected);
        }
    }
}

/// On S3 that header is not signed: the signature names the same headers as that
/// of any other request.
#[test]
fn what_is_asked_of_a_cache_is_in_no_signature() {
    let (file, _) = files();
    let server = TestServer::start();
    let path = "/bucket/a.las";
    let before = Arc::clone(&file);
    server.put_by(path, move |_| say(&before, "\"a\"", ""));
    let sources = s3_sources(&server);
    let input = [Location::parse("s3://bucket/a.las").unwrap()];
    let catalog = Catalog::build(&input, &sources).unwrap();
    server.put_by(path, move |_| say(&file, "\"b\"", ""));
    let opened = catalog.open(0, &sources).unwrap();
    opened.source().read(FAR).unwrap();
    let asked: Vec<_> = (server.seen().iter())
        .map(|seen| {
            let authorization = seen.header("authorization").unwrap();
            let (_, signed) = authorization.split_once("SignedHeaders=").unwrap();
            let signed = signed.split_once(',').unwrap().0;
            assert!(!signed.contains("cache"), "{signed}");
            let fresh = seen.header("cache-control").is_some();
            (fresh, signed.to_owned())
        })
        .collect();
    assert_eq!(
        asked.iter().map(|a| a.0).collect::<Vec<_>>(),
        [false, false, true]
    );
    assert!(asked.iter().all(|a| a.1 == asked[0].1));
}

/// It is sent again after a redirect, to the server that has the file.
#[test]
fn a_cache_behind_a_redirect_is_asked_too() {
    let (file, _) = files();
    let server = TestServer::start();
    let before = Arc::clone(&file);
    server.put_by(PATH, move |_| say(&before, "\"a\"", ""));
    let to = server.url(PATH);
    server.faults("/link.las", vec![Fault::Redirect(302, to); 3]);
    let sources = sources(1);
    let input = locations(&server, &["/link.las".into()]);
    let catalog = Catalog::build(&input, &sources).unwrap();
    server.put_by(PATH, move |_| say(&file, "\"b\"", ""));
    let opened = catalog.open(0, &sources).unwrap();
    opened.source().read(FAR).unwrap();
    let seen = server.seen();
    let fresh = seen.iter().map(|seen| seen.header("cache-control"));
    let expected = [None, None, None, None, Some("no-cache"), Some("no-cache")];
    assert!(fresh.eq(expected));
}

/// Two servers answer by chance, and one has the new file: a run ends with an
/// error, or has read the old file alone.
#[test]
fn servers_of_two_versions_are_never_mixed() {
    let (mut errors, mut good) = (0, 0);
    for run in 0..60 {
        let (old, new) = files();
        let is_open = Arc::new(AtomicU64::new(0));
        let luck = AtomicU64::new(run);
        let (then, before) = (Arc::clone(&is_open), Arc::clone(&old));
        let opened = open(4, move |_| {
            if then.load(Ordering::Relaxed) == 0 || chance(&luck).is_multiple_of(2) {
                say(&old, "\"old\"", "")
            } else {
                say(&new, "\"new\"", "")
            }
        });
        is_open.store(1, Ordering::Relaxed);
        let result = (0..4u64).try_for_each(|i| {
            let range = FAR.start + i * 200..FAR.start + i * 200 + 100;
            let bytes = opened.read(range.clone())?;
            assert_eq!(bytes, before[range.start as usize..range.end as usize]);
            Ok::<(), Error>(())
        });
        match result {
            Ok(()) => good += 1,
            Err(error) => {
                assert!(error.concerns_run(), "{error}");
                errors += 1;
            }
        }
    }
    assert!(errors > 40 && good > 0, "{errors} errors, {good} good");
}

/// Four servers with the same file, a tag each, that answer by chance: every
/// read succeeds, and few requests are added.
#[test]
fn servers_that_agree_are_no_error() {
    for run in 0..20 {
        let (old, _) = files();
        let luck = AtomicU64::new(run);
        let opened = open(4, move |_| {
            say(&old, &format!("\"{}\"", chance(&luck) % 4), "Mon")
        });
        for i in 0..40 {
            opened.read(FAR.start + i..FAR.end + i).unwrap();
        }
        let (metadata, points) = requests(&opened.sources);
        assert!(points <= 40 + 3 * 5);
        assert!(metadata <= 1 + 3 * 48, "{metadata}");
        assert_eq!(opened.sources.warnings(), []);
    }
}

/// The header is read again without a tag, or with the old date alone, and the
/// answer has a tag: that says nothing, so that points which may be of another
/// file have a warning, and the next tag is still looked at.
#[test]
fn a_header_that_says_nothing_has_a_warning() {
    for (first, start, now) in [
        (("\"old\"", ""), ("", ""), ("\"new\"", "")),
        (("\"old\"", "Mon"), ("", ""), ("\"new\"", "Tue")),
        (("\"old\"", "Mon"), ("", "Mon"), ("\"new\"", "")),
    ] {
        let (old, new) = files();
        let before = Arc::clone(&old);
        let opened = open(1, move |_| say(&before, first.0, first.1));
        let after = Arc::clone(&new);
        opened.server.put_by(PATH, move |at| match at {
            0 => say(&old, start.0, start.1),
            _ => say(&after, now.0, now.1),
        });
        opened.read(FAR).unwrap();
        opened.read(FAR).unwrap();
        assert_eq!(requests(&opened.sources), (1 + 8, 2));
        let kinds: Vec<_> = (opened.sources.warnings().into_iter())
            .map(|warning| warning.kind)
            .collect();
        assert_eq!(kinds, [WarningKind::MayBeRewritten]);
        opened
            .server
            .put_by(PATH, move |_| say(&new, "\"newer\"", "Wed"));
        is_changed(&opened.read(FAR).unwrap_err());
    }
}

/// A date that follows the clock: it is let go of after eight, or at once when
/// a strong tag stays, and another tag is still an error.
#[test]
fn a_date_of_the_clock_does_not_hide_the_tag() {
    for (tag, checks) in [("\"a\"", 0), ("W/\"a\"", 8)] {
        let (old, new) = files();
        let clock = AtomicU64::new(0);
        let opened = open(1, move |_| {
            let second = clock.fetch_add(1, Ordering::Relaxed);
            say(&old, tag, &format!("{second}"))
        });
        for i in 0..12 {
            opened.read(FAR.start + i..FAR.end + i).unwrap();
        }
        assert_eq!(requests(&opened.sources), (1 + checks, 12), "{tag}");
        opened
            .server
            .put_by(PATH, move |_| say(&new, "\"b\"", "Tue"));
        is_changed(&opened.read(FAR).unwrap_err());
        assert_eq!(opened.sources.warnings(), []);
    }
}

/// The same header with another tag and another date: one warning for the file,
/// however often it is opened, and none for a tag alone.
#[test]
fn a_file_that_may_be_written_again_has_a_warning() {
    for (tag, date, is_told) in [("\"b\"", "Tue", true), ("\"b\"", "Mon", false)] {
        let (old, _) = files();
        let before = Arc::clone(&old);
        let opened = open(4, move |_| say(&before, "\"a\"", "Mon"));
        opened.server.put_by(PATH, move |_| say(&old, tag, date));
        for _ in 0..2 {
            let file = opened.catalog.open(0, &opened.sources).unwrap();
            file.source().read(FAR).unwrap();
            file.source().read(FAR).unwrap();
        }
        let expected = is_told.then(|| Warning {
            location: opened.file.location().clone(),
            kind: WarningKind::MayBeRewritten,
        });
        assert_eq!(opened.sources.warnings(), Vec::from_iter(expected));
        assert_eq!(opened.catalog.warnings(), []);
    }
}

/// Of many such files the first few are named, and the others counted.
#[test]
fn the_warnings_of_many_files_are_bounded() {
    let server = TestServer::start();
    let sources = sources(4);
    let (old, _) = files();
    let paths: Vec<String> = (0..7).map(|i| format!("/{i}.las")).collect();
    for path in &paths {
        let old = Arc::clone(&old);
        server.put_by(path, move |first| match first {
            0 => say(&old, "\"a\"", "Mon"),
            _ => say(&old, "\"b\"", "Tue"),
        });
    }
    let catalog = Catalog::build(&locations(&server, &paths), &sources).unwrap();
    for (i, path) in paths.iter().enumerate() {
        let old = Arc::clone(&old);
        server.put_by(path, move |_| say(&old, "\"b\"", "Tue"));
        let file = catalog.open(i, &sources).unwrap();
        file.source().read(FAR).unwrap();
    }
    let warnings = sources.warnings();
    assert_eq!(warnings.len(), 5);
    let counted = WarningKind::OmittedInCatalog {
        kind: "MayBeRewritten",
        count: 3,
    };
    assert_eq!(warnings[4].kind, counted);
}

/// The header that is read again says another length.
#[test]
fn the_length_of_a_header_read_again_is_compared() {
    let (old, _) = files();
    let mut longer = old.to_vec();
    longer.extend([0; 100]);
    let (before, longer) = (Arc::clone(&old), Arc::new(longer));
    let opened = open(1, move |_| say(&before, "\"a\"", ""));
    opened.server.put_by(PATH, move |first| match first {
        0 => say(&longer, "\"b\"", ""),
        _ => say(&old, "\"b\"", ""),
    });
    let error = opened.read(FAR).unwrap_err();
    assert!(error.concerns_run(), "{error}");
    assert_eq!(requests(&opened.sources), (2, 1));
}

/// Holds the answers to requests until it is opened, and counts them.
#[derive(Default)]
struct Gate(Mutex<(usize, bool)>, Condvar);

impl Gate {
    /// Waits at the gate, a minute at most.
    fn pass(&self) {
        let mut state = self.0.lock().unwrap();
        state.0 += 1;
        self.1.notify_all();
        let wait = Duration::from_secs(60);
        drop(self.1.wait_timeout_while(state, wait, |state| !state.1));
    }

    /// Waits until `count` requests are there.
    fn arrived(&self, count: usize) {
        let state = self.0.lock().unwrap();
        let wait = Duration::from_secs(60);
        let waited = self
            .1
            .wait_timeout_while(state, wait, |state| state.0 < count);
        assert!(!waited.unwrap().1.timed_out(), "{count} requests");
    }

    fn open(&self) {
        self.0.lock().unwrap().1 = true;
        self.1.notify_all();
    }
}

/// A server that has `new`, whose answers but those from the first byte on wait
/// at the gate.
fn gated(server: &TestServer, new: &Arc<Vec<u8>>) -> Arc<Gate> {
    let gate = Arc::new(Gate::default());
    let (held, new) = (Arc::clone(&gate), Arc::clone(new));
    server.put_by(PATH, move |first| {
        if first > 0 {
            held.pass();
        }
        say(&new, "\"new\"", "")
    });
    gate
}

fn metadata(source: &Arc<dyn ByteSource>) -> Batch {
    let read = BatchRead::range(Arc::clone(source), FAR, ReadKind::Metadata);
    Batch::new([read])
}

fn first(batch: &mut Batch) -> Result<Vec<u8>, Error> {
    batch.next().unwrap().1.map(|bytes| bytes.to_vec())
}

/// Metadata that nobody waits for any more has no header read again.
#[test]
fn an_answer_that_nobody_waits_for_is_not_compared() {
    let (old, new) = files();
    let before = Arc::clone(&old);
    let opened = open(1, move |_| say(&before, "\"old\"", ""));
    let gate = gated(&opened.server, &new);
    let left = metadata(opened.file.source());
    gate.arrived(1);
    drop(left);
    opened
        .server
        .put_by(PATH, move |_| say(&old, "\"old\"", ""));
    gate.open();
    // It gets the place of the one that was left, so that this one is over.
    opened.read(FAR).unwrap();
    assert_eq!(requests(&opened.sources), (2, 1));
}

/// The header is not read again for points that nobody waits for any more.
#[test]
fn points_given_up_have_no_header_read_again() {
    let (file, _) = files();
    let before = Arc::clone(&file);
    let opened = open(1, move |_| say(&before, "\"a\"", ""));
    let gate = Arc::new(Gate::default());
    let held = Arc::clone(&gate);
    opened.server.put_by(PATH, move |first| {
        if first == 0 {
            held.pass();
            return say(&file, "\"a\"", "");
        }
        // The last one, which waits for the place of the other, is known.
        say(
            &file,
            if first == FAR.start { "\"b\"" } else { "\"a\"" },
            "",
        )
    });
    let source = opened.file.source();
    let left = Batch::new([BatchRead::range(Arc::clone(source), FAR, ReadKind::Points)]);
    gate.arrived(1);
    drop(left);
    gate.open();
    opened.read(FAR.start + 1..FAR.end).unwrap();
    assert_eq!(requests(&opened.sources), (2, 2));
}

/// A source that knows the older file and one that knows the newer ask for the
/// same metadata, each with a request of its own: only the first fails.
#[test]
fn sources_of_two_versions_do_not_share_a_request() {
    let (old, new) = files();
    let server = TestServer::start();
    let sources = sources(4);
    let location = &locations(&server, &[PATH.into()])[0];
    let knowing = |file: &Arc<Vec<u8>>, tag: &'static str| {
        let file = Arc::clone(file);
        server.put_by(PATH, move |_| say(&file, tag, ""));
        let source = sources.open(location).unwrap();
        source.read(0..1000).unwrap();
        source
    };
    let (older, newer) = (knowing(&old, "\"old\""), knowing(&new, "\"new\""));
    let gate = gated(&server, &new);
    let mut of_older = metadata(&older);
    gate.arrived(1);
    let mut of_newer = metadata(&newer);
    gate.open();
    is_changed(&first(&mut of_older).unwrap_err());
    let range = FAR.start as usize..FAR.end as usize;
    assert_eq!(first(&mut of_newer).unwrap(), new[range]);
}

/// A source that joined a request before it knew its version is not given what
/// the request brings of another one.
#[test]
fn a_source_that_learned_its_version_meanwhile_is_compared() {
    let (old, new) = files();
    let server = TestServer::start();
    let sources = sources(4);
    let location = &locations(&server, &[PATH.into()])[0];
    let (one, joined) = (
        sources.open(location).unwrap(),
        sources.open(location).unwrap(),
    );
    let gate = gated(&server, &new);
    let mut of_one = metadata(&one);
    gate.arrived(1);
    let mut of_joined = metadata(&joined);
    server.put_by(PATH, move |_| say(&old, "\"old\"", ""));
    joined.read(0..1000).unwrap();
    gate.open();
    let range = FAR.start as usize..FAR.end as usize;
    assert_eq!(first(&mut of_one).unwrap(), new[range]);
    is_changed(&first(&mut of_joined).unwrap_err());
    assert_eq!(requests(&sources), (1, 1));
}

/// A source whose header came from what was kept of another's (IO-11) knows the
/// version of it.
#[test]
fn a_header_that_was_kept_gives_its_version() {
    let (old, new) = files();
    let server = TestServer::start();
    let sources = sources(4);
    let location = &locations(&server, &[PATH.into()])[0];
    server.put_by(PATH, move |_| say(&old, "\"old\"", ""));
    let (one, two) = (
        sources.open(location).unwrap(),
        sources.open(location).unwrap(),
    );
    one.read_metadata(0..1000).unwrap();
    two.read_metadata(0..1000).unwrap();
    assert_eq!(requests(&sources), (1, 0));
    server.put_by(PATH, move |_| say(&new, "\"new\"", ""));
    is_changed(&two.read(FAR).unwrap_err());
}
