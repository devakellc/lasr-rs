//! Metadata that nobody waits for any more (IO-11): its requests are
//! withdrawn while they wait, and end by themselves in flight. The order of
//! everything is forced, by the grants and the held answers of the test
//! server and by the test's clock.

use super::*;
use crate::ept::{EptDataset, EptQuery, MissingUnits};
use crate::error::TOLD;
use crate::http::test_server::Seen;
use crate::{ByteSources, Catalog};

/// A rig that lets this many requests be in flight, whose bodies wait for a
/// grant.
fn rig(limit: usize) -> Rig {
    let settings = SchedulerSettings {
        initial_limit: limit,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    rig.server.limit_rate();
    rig
}

fn metadata(rig: &Rig, paths: &[String]) -> Batch {
    let whole = |path: &String| BatchRead::whole(rig.source(path), ReadKind::Metadata, MOST);
    Batch::new(paths.iter().map(whole).collect::<Vec<_>>())
}

/// The metadata asked for that has not ended, and the objects kept.
fn cached(rig: &Rig) -> (usize, usize) {
    let state = rig.scheduler.shared.lock();
    (state.cache.pending.len(), state.cache.ready.len())
}

fn waited(rig: &Rig) -> Duration {
    rig.scheduler.counts().total.metadata.waiting
}

/// Lets the bodies that wait go, and waits until the server has sent them:
/// until then it still counts them among those that wait.
fn send(rig: &Rig) {
    let before = rig.server.body_bytes();
    let granted = rig.server.grant(1 << 20, None);
    wait_for("the bodies to be sent", || {
        rig.server.body_bytes() == before + granted
    });
}

/// Lets every body go and waits until nothing is in flight.
fn end(rig: &Rig) {
    wait_for("the requests to end", || {
        rig.server.grant(1 << 40, None);
        rig.scheduler.in_flight() == 0
    });
}

/// What a thread gives, every body being let go until it does.
fn served<T>(rig: &Rig, given: &mpsc::Receiver<T>) -> T {
    let result = OnceLock::new();
    wait_for("what the thread gives", || {
        rig.server.grant(1 << 40, None);
        given
            .try_recv()
            .is_ok_and(|given| result.set(given).is_ok())
    });
    result.into_inner().unwrap()
}

/// Metadata that is queued when its batch is dropped is never requested, and
/// its wait ends there (IO-13). Asked for again, it is.
#[test]
fn queued_metadata_is_withdrawn() {
    let rig = rig(1);
    let paths = rig.objects(10, 100);
    let first = metadata(&rig, &paths[..1]);
    let others = metadata(&rig, &paths[1..]);
    rig.settle();
    assert_eq!((rig.scheduler.waiting(), cached(&rig)), (9, (10, 0)));
    rig.clock.advance(Duration::from_millis(100));
    drop(others);
    assert_eq!((rig.scheduler.waiting(), cached(&rig)), (0, (1, 0)));
    rig.clock.advance(Duration::from_millis(100));
    assert_eq!(waited(&rig), 9 * Duration::from_millis(100));
    send(&rig);
    let first: Vec<_> = first.map(|(_, read)| read.unwrap()).collect();
    assert_eq!(first, [pattern(100, 0)]);
    end(&rig);
    assert_eq!(rig.server.seen().len(), 1);
    let again = metadata(&rig, &paths[1..2]);
    wait_for("the body", || rig.server.waiting() == 1);
    send(&rig);
    let read = within(&background(move || again.map(|(_, read)| read).next()));
    assert_eq!(read.unwrap().unwrap(), pattern(100, 1));
    assert_eq!(rig.server.seen().len(), 2);
}

/// A wait between two attempts ends when nobody waits for the metadata any
/// more: no retry is made nor counted, and the limit stays what the answer
/// made it.
#[test]
fn a_wait_for_a_retry_ends() {
    let rig = rig(8);
    let paths = rig.objects(1, 100);
    rig.server.faults(&paths[0], [Fault::Status(503)]);
    let batch = metadata(&rig, &paths);
    wait_for("a retry waiting", || rig.scheduler.deadlines().len() == 1);
    assert_eq!(rig.scheduler.limit(), 4);
    rig.clock.advance(Duration::from_millis(50));
    drop(batch);
    assert_eq!((rig.scheduler.waiting(), cached(&rig)), (0, (0, 0)));
    assert_eq!(rig.scheduler.shared.lock().core.next_wake(), None);
    rig.clock.advance(SECOND);
    assert_eq!((rig.scheduler.in_flight(), rig.scheduler.limit()), (0, 4));
    let counts = rig.scheduler.counts().total.metadata;
    assert_eq!((counts.requests, counts.retries), (1, 0));
    assert_eq!(counts.waiting, Duration::from_millis(50));
}

/// Several batches that wait for one request share it: it is withdrawn when
/// the last has gone, not before, and whoever comes then has a request of
/// its own, never the end of the one that others gave up.
#[test]
fn a_shared_request_goes_with_its_last_reader() {
    let rig = rig(1);
    let paths = rig.objects(2, 100);
    let _first = metadata(&rig, &paths[..1]);
    rig.settle();
    let [one, two, three] = [0; 3].map(|_| metadata(&rig, &paths[1..]));
    drop(one);
    assert_eq!((rig.scheduler.waiting(), cached(&rig).0), (1, 2));
    drop(three);
    assert_eq!((rig.scheduler.waiting(), cached(&rig).0), (1, 2));
    drop(two);
    assert_eq!((rig.scheduler.waiting(), cached(&rig).0), (0, 1));
    let late = metadata(&rig, &paths[1..]);
    assert_eq!((rig.scheduler.waiting(), cached(&rig).0), (1, 2));
    let late = background(move || late.map(|(_, read)| read).next());
    end(&rig);
    wait_for("the second request", || rig.server.seen().len() == 2);
    end(&rig);
    assert_eq!(within(&late).unwrap().unwrap(), pattern(100, 1));
    assert_eq!(rig.server.seen().len(), 2);
}

/// A request in flight that nobody waits for ends by itself, its place taken
/// until then. What it brings is not kept: a later read makes a request.
#[test]
fn a_request_in_flight_ends_and_is_not_kept() {
    let rig = rig(1);
    let paths = rig.objects(2, 100);
    let batch = metadata(&rig, &paths[..1]);
    rig.settle();
    drop(batch);
    let next = metadata(&rig, &paths[1..]);
    rig.settle();
    assert_eq!((rig.scheduler.in_flight(), rig.scheduler.waiting()), (1, 1));
    assert_eq!(cached(&rig), (1, 0));
    send(&rig);
    wait_for("the next request", || {
        rig.server.seen().len() == 2 && rig.server.waiting() == 1
    });
    assert_eq!(cached(&rig), (1, 0));
    assert_eq!(rig.scheduler.counts().total.metadata.bytes, 100);
    let next = background(move || next.map(|(_, read)| read).next());
    send(&rig);
    assert!(within(&next).unwrap().is_ok());
    // That one had a reader, and is kept.
    assert_eq!(cached(&rig), (0, 1));
    let again = metadata(&rig, &paths[..1]);
    wait_for("a third request", || rig.server.seen().len() == 3);
    drop(again);
    end(&rig);
}

/// One in flight that fails when nobody waits for it any more is not
/// retried; the rule of the limit is told, as of any answer (IO-6). With a
/// read that joined it before its first reader went it is retried, and that
/// read gets its bytes.
#[test]
fn a_failure_is_retried_for_a_reader_that_waits() {
    for joined in [false, true] {
        let rig = rig(8);
        let paths = rig.objects(2, 100);
        let fails = Fault::HoldThen(2, Box::new(Fault::Status(503)));
        rig.server.faults(&paths[0], [fails]);
        rig.server.faults(&paths[1], [Fault::Hold(2)]);
        let batch = metadata(&rig, &paths[..1]);
        wait_for("the request", || rig.server.seen().len() == 1);
        let late = joined.then(|| metadata(&rig, &paths[..1]));
        drop(batch);
        assert_eq!((rig.scheduler.in_flight(), rig.scheduler.waiting()), (1, 0));
        // The second request lets the answer to the first go.
        let _other = metadata(&rig, &paths[1..]);
        wait_for("the answer", || rig.scheduler.in_flight() == 1);
        assert_eq!(rig.scheduler.limit(), 4);
        assert_eq!(rig.scheduler.waiting(), usize::from(joined));
        assert_eq!(cached(&rig).0, 1 + usize::from(joined));
        rig.clock.advance(SECOND);
        if let Some(late) = late {
            let late = background(move || late.map(|(_, read)| read).next());
            wait_for("the retry", || rig.server.waiting() == 2);
            end(&rig);
            assert_eq!(within(&late).unwrap().unwrap(), pattern(100, 0));
        }
        end(&rig);
        let counts = rig.scheduler.counts().total.metadata;
        assert_eq!(counts.retries, u64::from(joined));
        assert_eq!(rig.server.seen().len(), 2 + usize::from(joined));
    }
}

/// A request that serves several ranges stays while one of them is waited
/// for. A read of another, given up before, joins it; what nobody waits for
/// is not kept.
#[test]
fn a_merged_request_stays_for_one_of_its_reads() {
    let rig = rig(1);
    let paths = rig.objects(2, 1000);
    let _first = metadata(&rig, &paths[..1]);
    rig.settle();
    let source = rig.source(&paths[1]);
    // From these starts, 10 bytes each.
    let ranges = |starts: &[u64]| {
        let read = |&start: &u64| {
            BatchRead::range(Arc::clone(&source), start..start + 10, ReadKind::Metadata)
        };
        Batch::new(starts.iter().map(read).collect::<Vec<_>>())
    };
    let all = ranges(&[0, 20, 40]);
    let one = ranges(&[20]);
    assert_eq!((rig.scheduler.waiting(), cached(&rig).0), (1, 4));
    drop(all);
    assert_eq!((rig.scheduler.waiting(), cached(&rig).0), (1, 4));
    let late = ranges(&[40]);
    assert_eq!((rig.scheduler.waiting(), cached(&rig).0), (1, 4));
    let read = |batch: Batch| background(move || batch.map(|(_, read)| read.unwrap()).next());
    let (one, late) = (read(one), read(late));
    send(&rig);
    wait_for("the second request", || rig.server.seen().len() == 2);
    end(&rig);
    let object = pattern(1000, 1);
    assert_eq!(within(&one).unwrap(), object[20..30]);
    assert_eq!(within(&late).unwrap(), object[40..50]);
    let state = rig.scheduler.shared.lock();
    assert!(state.cache.pending.is_empty());
    let kept = state.cache.ready.values().flatten();
    let mut starts: Vec<_> = kept.map(|cached| cached.start).collect();
    starts.sort_unstable();
    // The first object, and the two ranges.
    assert_eq!(starts, [0, 20, 40]);
}

/// One started that no worker has taken yet is taken back: its place is free
/// again, and no request is made.
#[test]
fn a_request_that_no_worker_took_is_withdrawn() {
    let rig = rig(1);
    let paths = rig.objects(1, 100);
    let object = scheduled(&rig.source(&paths[0])).unwrap().1;
    let (sender, receiver) = mpsc::channel();
    let link = Arc::new(Link {
        sender,
        batch: Arc::default(),
    });
    let shared = &rig.scheduler.shared;
    // In one change, so that no worker runs between.
    let seen = shared.locked(|state| {
        let whole = Asked::Whole { most: MOST };
        let read = (0, object, whole, ReadKind::Metadata);
        rig.scheduler
            .queue(state, None, vec![read], &link, &mut Vec::new());
        shared.dispatch(state);
        let before = (state.handoff.len(), state.core.in_flight());
        link.batch.abandoned.store(true, Ordering::Relaxed);
        shared.leave(state, &[]);
        let after = (state.handoff.len(), state.core.in_flight());
        (before, after, state.cache.pending.len())
    });
    assert_eq!(seen, Some(((1, 1), (0, 0), 0)));
    drop(link);
    assert!(receiver.recv().is_err(), "nothing is told, nobody waits");
    // The worker woken for it finds nothing, and serves the next.
    let batch = metadata(&rig, &paths);
    wait_for("the body", || rig.server.waiting() == 1);
    send(&rig);
    let read = within(&background(move || batch.map(|(_, read)| read).next()));
    assert!(read.unwrap().is_ok());
    assert_eq!(rig.server.seen().len(), 1);
    assert_eq!(rig.scheduler.counts().total.metadata.requests, 1);
}

/// Reads that threads wait for, given up by another ([`Cutoff`]): those
/// behind the end return at once, in flight or queued, those before it go
/// on, and one that comes later returns without a request.
#[test]
fn reads_behind_a_cutoff_are_given_up() {
    let rig = rig(3);
    let paths = rig.objects(8, 100);
    let cutoff = Arc::new(Cutoff::new());
    let read = |place: usize| {
        let target = scheduled(&rig.source(&paths[place])).unwrap();
        let cutoff = Arc::clone(&cutoff);
        let whole = Asked::Whole { most: MOST };
        background(move || read_one(target, whole, ReadKind::Metadata, Some((&*cutoff, place))))
    };
    // Those of 4, 5 and 1 are in flight, those of 6, 2, 3 and 0 queued.
    let mut reads = Vec::new();
    for (count, place) in [4, 5, 1, 6, 2, 3, 0].into_iter().enumerate() {
        reads.push((place, read(place)));
        wait_for("the read to wait", || {
            rig.scheduler.metadata_waiting() == count + 1
        });
    }
    rig.settle();
    cutoff.end_at(3);
    // Nearer only.
    cutoff.end_at(5);
    assert!(cutoff.needs(2) && !cutoff.needs(3));
    assert_eq!(rig.scheduler.metadata_waiting(), 3);
    assert_eq!((rig.scheduler.in_flight(), rig.scheduler.waiting()), (3, 2));
    reads.push((7, read(7)));
    for (place, read) in reads.iter().filter(|(place, _)| *place >= 3) {
        let error = within(read).unwrap_err();
        assert!(matches!(error, Error::Cancelled { .. }), "{place}: {error}");
    }
    send(&rig);
    wait_for("the two requests left", || rig.server.seen().len() == 5);
    end(&rig);
    for (place, read) in reads.iter().filter(|(place, _)| *place < 3) {
        assert_eq!(within(read).unwrap(), pattern(100, *place), "{place}");
    }
    assert_eq!(rig.server.seen().len(), 5);
    assert_eq!(rig.scheduler.limit(), 3);
}

/// Reads given up between their entry and their submission are not queued.
#[test]
fn reads_given_up_before_they_are_queued_are_not() {
    let rig = rig(1);
    let paths = rig.objects(1, 100);
    let object = scheduled(&rig.source(&paths[0])).unwrap().1;
    let (sender, receiver) = mpsc::channel();
    let link = Arc::new(Link {
        sender,
        batch: Arc::default(),
    });
    rig.scheduler.give_up(&[Arc::clone(&link)]);
    let whole = Asked::Whole { most: MOST };
    rig.scheduler.submit(
        vec![(None, vec![(0, object, whole, ReadKind::Metadata)])],
        &link,
    );
    drop(link);
    let told = within(&background(move || receiver.iter().collect::<Vec<_>>()));
    assert!(matches!(told[..], [Message::Cancelled]));
    assert_eq!(rig.scheduler.counts().total, HostCounts::default());
    assert_eq!((rig.scheduler.in_flight(), cached(&rig)), (0, (0, 0)));
}

const LAS: &[u8] = include_bytes!("../../../../../tests/data/synthetic/formats/las1.2_pdrf0.las");

/// The locations of `count` files, `/0.las` and so on, that are LAS files but
/// for the one at `fault`.
fn files(rig: &Rig, count: usize, fault: usize) -> Vec<Location> {
    let put = |i| {
        let path = format!("/{i}.las");
        let bytes = if i == fault { b"no LAS file" } else { LAS };
        rig.server.put(&path, bytes);
        Location::parse(&rig.server.url(&path)).unwrap()
    };
    (0..count).map(put).collect()
}

/// A catalog of remote files of which the first is no LAS file (IO-45), the
/// other headers waiting for a place under a limit of 8. With its error
/// nothing waits any more, no more requests were made than the limit let start
/// as the last ones ended, and the threads that read headers end, though the
/// requests in flight go on.
#[test]
fn a_catalog_that_fails_leaves_no_reads() {
    let rig = rig(8);
    let inputs = files(&rig, 200, 0);
    let sources = ByteSources::with_scheduler(Arc::clone(&rig.scheduler));
    let catalog = background(move || Catalog::build(&inputs, &sources));
    // As many threads as the ceiling wait each for a header, in no order.
    let first = |seen: &Seen| seen.path() == "/0.las";
    loop {
        wait_for("the headers asked for", || {
            rig.scheduler.metadata_waiting() == 64 && rig.server.waiting() == 8
        });
        if rig.server.seen().iter().any(first) {
            break;
        }
        send(&rig);
    }
    let seen = rig.server.seen().len();
    assert_eq!(rig.scheduler.waiting(), 56);
    send(&rig);
    let error = within(&catalog).unwrap_err().to_string();
    assert!(error.contains("/0.las"), "{error}");
    assert_eq!(rig.scheduler.waiting(), 0);
    assert_eq!(rig.scheduler.metadata_waiting(), 0);
    // Each of those threads held the scheduler.
    wait_for("the threads to end", || {
        Arc::strong_count(&rig.scheduler) == 1
    });
    rig.settle();
    let left = rig.scheduler.in_flight();
    assert!((1..=8).contains(&left), "{left}");
    assert_eq!(rig.server.seen().len(), seen + left);
    end(&rig);
    assert_eq!(rig.server.seen().len(), seen + left);
    assert_eq!(cached(&rig), (0, 0));
}

/// The file at fault waits for one before it (IO-45): the read of that one
/// goes on, those after the fault are given up meanwhile, also when the fault is
/// one that only the calling thread finds, bounds that are none.
#[test]
fn files_before_the_one_at_fault_are_still_read() {
    for bounds in [false, true] {
        a_file_before_the_one_at_fault_is_still_read(bounds);
    }
}

fn a_file_before_the_one_at_fault_is_still_read(bounds: bool) {
    let rig = rig(20);
    let inputs = files(&rig, 20, 1);
    if bounds {
        let mut las = LAS.to_vec();
        las[179..187].copy_from_slice(&(-1e9f64).to_le_bytes());
        rig.server.put("/1.las", las);
    }
    rig.server.put("/0.las", "no LAS file either");
    rig.server.faults("/0.las", [Fault::Hold(2)]);
    for i in 2..20 {
        rig.server.faults(&format!("/{i}.las"), [Fault::Stall]);
    }
    let sources = ByteSources::with_scheduler(Arc::clone(&rig.scheduler));
    let catalog = background(move || Catalog::build(&inputs, &sources));
    wait_for("the headers asked for", || {
        rig.server.seen().len() == 20 && rig.server.waiting() == 1
    });
    assert_eq!(rig.scheduler.metadata_waiting(), 20);
    send(&rig);
    wait_for("the reads after it to be given up", || {
        rig.scheduler.metadata_waiting() == 1
    });
    assert_eq!(rig.scheduler.in_flight(), 19);
    assert!(catalog.try_recv().is_err());
    // Another request lets its answer go.
    rig.server.put("/release", pattern(10, 0));
    rig.server.faults("/release", [Fault::Hold(2)]);
    let _release = metadata(&rig, &["/release".to_string()]);
    wait_for("both bodies", || rig.server.waiting() == 2);
    send(&rig);
    let error = within(&catalog).unwrap_err().to_string();
    assert!(error.contains("/0.las"), "{error}");
}

/// The first file is a local one that is no LAS file: the reads of the remote
/// ones after it are given up, though the server never answers them, and their
/// threads end.
#[test]
fn a_local_file_at_fault_ends_the_reads_after_it() {
    let rig = rig(8);
    let mut inputs = files(&rig, 40, usize::MAX);
    rig.server.faults_any(vec![Fault::Stall; 40]);
    let dir = crate::scratch::fresh_dir(std::env::temp_dir(), "unwanted");
    let local = dir.join("none.las");
    std::fs::write(&local, "no LAS file").unwrap();
    inputs.insert(0, Location::local(local.clone()));
    let sources = ByteSources::with_scheduler(Arc::clone(&rig.scheduler));
    let error = Catalog::build(&inputs, &sources).unwrap_err();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(matches!(error, Error::InvalidLas { .. }), "{error}");
    drop(sources);
    wait_for("the threads to end", || {
        Arc::strong_count(&rig.scheduler) == 1
    });
    assert_eq!(rig.scheduler.metadata_waiting(), 0);
}

/// A cancel (EN-43) after reads were given up: the others end with it, and
/// those given up are not told twice.
#[test]
fn a_cancel_after_reads_were_given_up() {
    let rig = rig(1);
    let paths = rig.objects(4, 100);
    let kept = metadata(&rig, &paths[..2]);
    drop(metadata(&rig, &paths[1..]));
    assert_eq!(cached(&rig).0, 2);
    rig.scheduler.cancel();
    let reads: Vec<_> = within(&background(move || kept.collect()));
    assert_eq!(reads.len(), 2);
    for (_, read) in reads {
        assert!(matches!(read, Err(Error::Cancelled { .. })));
    }
    drop(metadata(&rig, &paths));
    assert_eq!((rig.scheduler.waiting(), cached(&rig)), (0, (0, 0)));
}

/// The end of a run waits for the workers of its scheduler (BN-5), here for one that
/// takes its time to go.
#[test]
fn the_end_waits_for_the_workers() {
    let rig = rig(1);
    let sources = ByteSources::with_scheduler(Arc::clone(&rig.scheduler));
    let is_gone = Arc::new(AtomicBool::new(false));
    let gone = Arc::clone(&is_gone);
    let worker = move || {
        thread::sleep(Duration::from_millis(100));
        gone.store(true, Ordering::SeqCst);
    };
    let workers = &rig.scheduler.shared.threads;
    workers.spawn("lasrust-io", worker).unwrap();
    sources.end(Duration::from_secs(1000));
    assert!(is_gone.load(Ordering::SeqCst));
}

/// A panic while reads are withdrawn cancels the run with its message
/// (D130), and the thread that dropped or gave up the reads goes on.
///
/// The request in flight stalls at a server that closes when its client
/// does, not one that waits for a grant: on Windows that is what wakes the
/// worker ([`HttpClient::shutdown`]).
#[test]
fn a_panic_while_reads_are_withdrawn() {
    for given_up in [false, true] {
        let rig = rig(1);
        let paths = rig.objects(3, 100);
        rig.server.faults(&paths[0], [Fault::Stall]);
        let first = metadata(&rig, &paths[..1]);
        wait_for("the request at the server", || rig.server.seen().len() == 1);
        let panics = || rig.clock.panics.store(true, Ordering::Relaxed);
        if given_up {
            let cutoff = Arc::new(Cutoff::new());
            let target = scheduled(&rig.source(&paths[1])).unwrap();
            let of_reader = Arc::clone(&cutoff);
            let read = background(move || {
                let whole = Asked::Whole { most: MOST };
                read_one(target, whole, ReadKind::Metadata, Some((&*of_reader, 0)))
            });
            wait_for("the read queued", || rig.scheduler.waiting() == 1);
            panics();
            cutoff.end_at(0);
            let error = within(&read).unwrap_err();
            assert!(error.ended_run(), "{error}");
        } else {
            let queued = metadata(&rig, &paths[1..]);
            panics();
            drop(queued);
        }
        let read = within(&background(move || first.map(|(_, read)| read).next()));
        let error = read.unwrap().unwrap_err();
        assert!(
            matches!(&error, Error::SchedulerPanicked { message, .. }
                if message == "a panic of the clock"),
            "{error}"
        );
        wait_for("the workers to end", || {
            rig.scheduler.shared.lock().workers == 0
        });
    }
}

/// Files of a catalog whose reader panics (EN-43) while others are read: the
/// headers after it are given up as after any error, and the catalog ends with
/// the panic, not as a run that was cancelled, once the file before it was
/// read. After the error of a file before it, that one is given, and the panic
/// changes nothing. Both times the threads end and the run goes on.
#[test]
fn a_reader_of_headers_that_panics_beside_reads_given_up() {
    for before in [true, false] {
        let rig = rig(20);
        let mut inputs = files(&rig, 20, if before { usize::MAX } else { 0 });
        inputs[1] = Location::parse(&rig.server.url("/panics-told.las")).unwrap();
        for i in 2..20 {
            rig.server.faults(&format!("/{i}.las"), [Fault::Stall]);
        }
        let (tell, told) = mpsc::channel();
        TOLD.lock().unwrap().push((inputs[1].to_string(), told));
        let sources = ByteSources::with_scheduler(Arc::clone(&rig.scheduler));
        let catalog = background(move || Catalog::build(&inputs, &sources));
        wait_for("the headers asked for", || {
            rig.server.seen().len() == 19 && rig.server.waiting() == 1
        });
        assert_eq!(rig.scheduler.metadata_waiting(), 19);
        if before {
            tell.send(()).unwrap();
            wait_for("the reads after it to be given up", || {
                rig.scheduler.metadata_waiting() == 1
            });
            assert!(catalog.try_recv().is_err());
            send(&rig);
            let error = within(&catalog).unwrap_err();
            assert!(matches!(&error, Error::HeaderPanicked { location, .. }
                if location.to_string().ends_with("/panics-told.las")));
            assert!(!error.ended_run());
        } else {
            send(&rig);
            let error = within(&catalog).unwrap_err().to_string();
            assert!(error.contains("/0.las"), "{error}");
            assert_eq!(rig.scheduler.metadata_waiting(), 0);
            tell.send(()).unwrap();
        }
        wait_for("the threads to end", || {
            Arc::strong_count(&rig.scheduler) == 1
        });
        assert_eq!((rig.scheduler.in_flight(), cached(&rig).1), (18, 0));
        rig.server.put("/next", pattern(10, 0));
        let next = metadata(&rig, &["/next".to_string()]);
        let read = served(&rig, &background(move || next.map(|(_, read)| read).next()));
        assert_eq!(read.unwrap().unwrap(), pattern(10, 0));
    }
}

/// The calling thread is held in a local file, whose reader panics when it is
/// told, while a remote one fails: the reads after that one are given up all the
/// same.
#[test]
fn reads_are_given_up_while_a_local_file_is_read() {
    let rig = rig(20);
    let mut inputs = files(&rig, 20, 1);
    let dir = crate::scratch::fresh_dir(std::env::temp_dir(), "held");
    let local = dir.join("panics-told.las");
    std::fs::write(&local, LAS).unwrap();
    inputs[0] = Location::local(local);
    for i in 2..20 {
        rig.server.faults(&format!("/{i}.las"), [Fault::Stall]);
    }
    let (tell, told) = mpsc::channel();
    TOLD.lock().unwrap().push((inputs[0].to_string(), told));
    let sources = ByteSources::with_scheduler(Arc::clone(&rig.scheduler));
    let catalog = background(move || Catalog::build(&inputs, &sources));
    wait_for("the headers asked for", || {
        rig.server.seen().len() == 19 && rig.server.waiting() == 1
    });
    send(&rig);
    wait_for("the reads after it to be given up", || {
        rig.scheduler.metadata_waiting() == 0
    });
    assert!(catalog.try_recv().is_err());
    tell.send(()).unwrap();
    let error = within(&catalog).unwrap_err();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(matches!(error, Error::HeaderPanicked { .. }), "{error}");
}

/// The pages of an EPT dataset that a query asks for together (IO-37): once
/// one of them is found damaged, or is no page at all (D165), those that are
/// queued are not fetched. The dataset stays open, and the next query reads what
/// the first did not.
#[test]
fn pages_after_a_damaged_one_are_withdrawn() {
    for sent in ["{", "no page"] {
        pages_after_one_at_fault_are_withdrawn(sent);
    }
}

fn pages_after_one_at_fault_are_withdrawn(sent: &str) {
    let settings = SchedulerSettings {
        initial_limit: 1,
        ceiling: 1,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/data/synthetic/pdrf6/ept");
    for name in ["ept.json", "ept-data/0-0-0-0.laz"] {
        let bytes = std::fs::read(from.join(name)).unwrap();
        rig.server.put(&format!("/{name}"), bytes);
    }
    let children = (0..8).map(|i| format!("1-{}-{}-{}", i >> 2, (i >> 1) & 1, i & 1));
    let children: Vec<String> = children.collect();
    let page = |key: &str| format!("/ept-hierarchy/{key}.json");
    let listed = children.iter().map(|key| format!(", \"{key}\": -1"));
    let root = format!("{{\"0-0-0-0\": 31{}}}", listed.collect::<String>());
    rig.server.put(&page("0-0-0-0"), root);
    for key in &children {
        rig.server.put(&page(key), sent);
    }
    let sources = ByteSources::with_scheduler(Arc::clone(&rig.scheduler));
    let input = Location::parse(&rig.server.url("/ept.json")).unwrap();
    let dataset = EptDataset::open(&sources, &input, MissingUnits::Fail).unwrap();
    assert_eq!(rig.server.seen().len(), 3);

    rig.server.limit_rate();
    let query = background(move || {
        let nodes = dataset.nodes(&sources, &EptQuery::default());
        (nodes, dataset, sources)
    });
    wait_for("the first page", || rig.server.waiting() == 1);
    assert_eq!(rig.scheduler.waiting(), 7);
    send(&rig);
    let (nodes, dataset, sources) = within(&query);
    let error = nodes.unwrap_err();
    if sent == "{" {
        assert!(matches!(error, Error::InvalidEpt { .. }), "{error}");
    } else {
        assert!(matches!(error, Error::NotTheFile { .. }), "{error}");
    }
    assert_eq!(rig.scheduler.waiting(), 0);
    end(&rig);
    // The one that took the place of the first at most.
    let seen = rig.server.seen().len();
    assert!((4..=5).contains(&seen), "{seen}");
    assert_eq!(cached(&rig).0, 0);

    // What arrived before is kept for the run (IO-11), damaged or not.
    for key in &children {
        rig.server.put(&page(key), format!("{{\"{key}\": 5}}"));
        let source = sources
            .open(&input.resolve(&page(key)[1..]).unwrap())
            .unwrap();
        sources.forget_metadata(&source);
    }
    let (dataset, sources) = if sent == "{" {
        // The dataset knows of its damaged page, and does not ask for it again.
        let again = dataset.nodes(&sources, &EptQuery::default()).unwrap_err();
        assert_eq!(again.to_string(), error.to_string());
        assert_eq!(rig.server.waiting(), 0);
        let opened = background(move || {
            let dataset = EptDataset::open(&sources, &input, MissingUnits::Fail);
            (dataset.unwrap(), sources)
        });
        served(&rig, &opened)
    } else {
        (dataset, sources)
    };
    let query = background(move || dataset.nodes(&sources, &EptQuery::default()));
    assert_eq!(served(&rig, &query).unwrap().len(), 9);
}

/// An object of S3 and the same URL given as a URL are asked for apart
/// (IO-11): the readers of one do not keep the request of the other, nor take
/// it with them.
#[test]
fn an_object_of_s3_goes_without_its_url() {
    for s3_goes in [true, false] {
        let rig = rig(1);
        let paths = rig.objects(2, 100);
        let first = metadata(&rig, &paths[..1]);
        wait_for("the first request", || rig.server.waiting() == 1);
        let read = |of_s3: bool| {
            let url = Url::parse(&rig.server.url(&paths[1])).unwrap();
            let mut object = Object::new(url.clone());
            object.name.of_s3 = of_s3;
            let source = ScheduledObject {
                scheduler: Arc::clone(&rig.scheduler),
                location: Location::Http(url),
                object: Arc::new(object),
            };
            Batch::new([BatchRead::whole(Arc::new(source), ReadKind::Metadata, MOST)])
        };
        let (goes, stays) = (read(s3_goes), read(!s3_goes));
        assert_eq!((rig.scheduler.waiting(), cached(&rig).0), (2, 3));
        drop(goes);
        assert_eq!((rig.scheduler.waiting(), cached(&rig).0), (1, 2));
        for batch in [first, stays] {
            let read = served(
                &rig,
                &background(move || batch.map(|(_, read)| read).next()),
            );
            assert_eq!(read.unwrap().unwrap().len(), 100);
        }
        assert_eq!(rig.server.seen().len(), 2);
    }
}

/// One of two requests started that no worker has taken yet is taken back: the
/// other stays handed out and brings its bytes, and the rule of the limit is
/// told of no failure (IO-6).
#[test]
fn one_of_two_that_no_worker_took_is_withdrawn() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    let paths = rig.objects(2, 100);
    let link = || {
        let (sender, receiver) = mpsc::channel();
        let batch = Arc::default();
        (Arc::new(Link { sender, batch }), receiver)
    };
    let ((goes, _gone), (stays, told)) = (link(), link());
    let read = |i: usize| {
        let object = scheduled(&rig.source(&paths[i])).unwrap().1;
        vec![(0, object, Asked::Whole { most: MOST }, ReadKind::Metadata)]
    };
    let (first, second) = (read(0), read(1));
    let shared = &rig.scheduler.shared;
    let seen = shared.locked(|state| {
        let tickets = &mut Vec::new();
        rig.scheduler.queue(state, None, first, &goes, tickets);
        rig.scheduler.queue(state, None, second, &stays, tickets);
        shared.dispatch(state);
        let before = state.handoff.len();
        goes.batch.abandoned.store(true, Ordering::Relaxed);
        shared.leave(state, &[]);
        let core = &state.core;
        (before, state.handoff.len(), core.in_flight(), core.limit())
    });
    assert_eq!(seen, Some((2, 1, 1, 8)));
    drop(stays);
    let read = told.recv_timeout(Duration::from_secs(60)).unwrap();
    assert!(matches!(read, Message::Read(0, Ok(bytes), 0) if bytes == pattern(100, 1)));
    assert_eq!(rig.server.seen().len(), 1);
}

/// A batch over two runs, one of which is cancelled: its reads end at once,
/// though the other run has not answered, also when they are of metadata alone,
/// and when it is dropped the other run fetches nothing for it.
#[test]
fn a_batch_over_two_runs_of_which_one_is_cancelled() {
    for kind in [ReadKind::Points, ReadKind::Metadata] {
        let (a, b) = (rig(1), rig(1));
        let (of_a, of_b) = (a.objects(1, 100), b.objects(3, 100));
        let first = metadata(&b, &of_b[..1]);
        wait_for("the first request", || b.server.waiting() == 1);
        let both = Batch::new([
            BatchRead::whole(a.source(&of_a[0]), kind, MOST),
            BatchRead::whole(b.source(&of_b[1]), ReadKind::Metadata, MOST),
            BatchRead::whole(b.source(&of_b[2]), ReadKind::Metadata, MOST),
        ]);
        assert_eq!((b.scheduler.waiting(), cached(&b).0), (2, 3));
        a.scheduler.cancel();
        let reads = within(&background(move || both.collect::<Vec<_>>()));
        assert_eq!(reads.len(), 3);
        for (_, read) in reads {
            assert!(matches!(read, Err(Error::Cancelled { .. })));
        }
        assert_eq!((b.scheduler.waiting(), cached(&b).0), (0, 1));
        let read = served(&b, &background(move || first.map(|(_, read)| read).next()));
        assert_eq!(read.unwrap().unwrap(), pattern(100, 0));
        assert_eq!(b.server.seen().len(), 1);
    }
}

/// A [`Cutoff`] keeps nothing of the reads that ended: a catalog of many
/// files makes as many.
#[test]
fn a_cutoff_forgets_the_reads_that_ended() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    let cutoff = Cutoff::new();
    for (i, path) in rig.objects(20, 100).iter().enumerate() {
        let target = scheduled(&rig.source(path)).unwrap();
        let whole = Asked::Whole { most: MOST };
        read_one(target, whole, ReadKind::Metadata, Some((&cutoff, i))).unwrap();
        assert!(cutoff.kept() <= 1, "{}", cutoff.kept());
    }
}

/// A request in flight that nobody waits for any more and that fails for good
/// ends nothing and is told to nobody: the next read asks again. A reader that
/// joined it before the first went gets its error, which says as ever whether
/// it is of the object or of the run (D149).
#[test]
fn a_failure_goes_to_who_joined_and_to_no_other() {
    for (status, failure, of_the_run) in [
        (404, Failure::NotFound, false),
        (403, Failure::Refused, false),
        (400, Failure::Final, true),
        (503, Failure::Throttled, true),
    ] {
        for joined in [false, true] {
            let settings = SchedulerSettings {
                retries: 0,
                ..SchedulerSettings::default()
            };
            let rig = Rig::new(settings, Jitter::fixed([1.0]));
            let paths = rig.objects(2, 100);
            let fails = Fault::HoldThen(2, Box::new(Fault::Status(status)));
            rig.server.faults(&paths[0], [fails]);
            rig.server.faults(&paths[1], [Fault::Hold(2)]);
            let batch = metadata(&rig, &paths[..1]);
            wait_for("the request", || rig.server.seen().len() == 1);
            let late = joined.then(|| metadata(&rig, &paths[..1]));
            drop(batch);
            // The second request lets the answer to the first go.
            let other = metadata(&rig, &paths[1..]);
            let other = background(move || other.map(|(_, read)| read).next());
            assert!(within(&other).unwrap().is_ok());
            wait_for("the answer", || rig.scheduler.in_flight() == 0);
            if let Some(late) = late {
                let late = background(move || late.map(|(_, read)| read).next());
                let error = within(&late).unwrap().unwrap_err();
                assert_eq!(error.failure(), Some(failure), "{error}");
                assert_eq!(error.concerns_run(), of_the_run, "{error}");
                assert!(!error.ended_run());
            }
            assert_eq!(cached(&rig), (0, 1));
            assert_eq!(rig.server.seen().len(), 2);
            let again = metadata(&rig, &paths[..1]);
            let again = background(move || again.map(|(_, read)| read).next());
            assert_eq!(within(&again).unwrap().unwrap(), pattern(100, 0));
        }
    }
}

/// A read that comes when the last reader of a request in flight has gone has a
/// request of its own, though the old one is still there: it gets what the
/// server says now. What comes to the old one, before that or after it, an
/// object, another one or a failure, goes to nobody: it is not kept, takes the
/// place of nothing, teaches the source no length, and is not retried. Each holds
/// a place under the limit until it ends.
#[test]
fn a_read_after_the_last_reader_went_asks_for_itself() {
    for (old, limit) in [
        (Fault::Pass, 8),
        (Fault::Chunked(Some(40)), 8),
        (Fault::Status(404), 8),
        (Fault::Status(400), 8),
        (Fault::Status(503), 4),
    ] {
        for old_first in [true, false] {
            let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
            rig.server.put("/a", pattern(100, 0));
            let held = |count, fault: &Fault| Fault::HoldThen(count, Box::new(fault.clone()));
            rig.server
                .faults("/a", [held(2, &old), held(3, &Fault::Pass)]);
            let source = rig.source("/a");
            let read = || {
                Batch::new([BatchRead::whole(
                    Arc::clone(&source),
                    ReadKind::Metadata,
                    MOST,
                )])
            };
            let first = read();
            wait_for("the first request", || rig.server.seen().len() == 1);
            drop(first);
            assert_eq!((rig.scheduler.in_flight(), cached(&rig)), (1, (0, 0)));
            let second = read();
            let third = read();
            wait_for("the second request", || rig.server.seen().len() == 2);
            assert_eq!((rig.scheduler.in_flight(), cached(&rig)), (2, (1, 0)));
            assert_eq!(rig.scheduler.metadata_waiting(), 2);
            let ended = |left: usize| {
                wait_for("a request to end", || rig.scheduler.in_flight() == left);
            };
            if old_first {
                release(&rig, 2);
                ended(1);
                assert_eq!(cached(&rig), (1, 0), "{old:?}");
                assert_eq!(source.length(), None, "{old:?}");
                release(&rig, 3);
            } else {
                release(&rig, 3);
                ended(1);
                assert_eq!(cached(&rig), (0, 1), "{old:?}");
                release(&rig, 2);
            }
            ended(0);
            for batch in [second, third] {
                let read = background(move || batch.map(|(_, read)| read).next());
                assert_eq!(within(&read).unwrap().unwrap(), pattern(100, 0), "{old:?}");
            }
            assert_eq!(cached(&rig), (0, 1), "{old:?}");
            assert_eq!(source.length(), Some(100), "{old:?}");
            // It is kept, and the old one is not retried.
            rig.clock.advance(SECOND);
            let batch = read();
            let again = background(move || batch.map(|(_, read)| read).next());
            assert_eq!(within(&again).unwrap().unwrap(), pattern(100, 0));
            let asked = rig.server.seen();
            assert_eq!(asked.iter().filter(|seen| seen.path() == "/a").count(), 2);
            assert_eq!(rig.scheduler.counts().total.metadata.retries, 0);
            assert_eq!(rig.scheduler.limit(), limit, "{old:?}");
        }
    }
}

/// A cancel while a request that was left and that of the read that came after
/// are both in flight: the read is told once, and nothing stays behind.
#[test]
fn a_run_that_ends_beside_a_request_that_was_left() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    rig.server.put("/a", pattern(100, 0));
    rig.server.faults("/a", [Fault::Stall, Fault::Stall]);
    let paths = ["/a".to_string()];
    let first = metadata(&rig, &paths);
    wait_for("the first request", || rig.server.seen().len() == 1);
    drop(first);
    let second = metadata(&rig, &paths);
    wait_for("the second request", || rig.server.seen().len() == 2);
    rig.scheduler.cancel();
    let reads: Vec<_> = within(&background(move || second.collect()));
    assert!(matches!(reads[..], [(0, Err(Error::Cancelled { .. }))]));
    wait_for("nothing in flight", || rig.scheduler.in_flight() == 0);
    assert_eq!(cached(&rig), (0, 0));
}

/// The header of a file that is in flight when a catalog fails at the file
/// before it (IO-45): another catalog of the same run asks for it itself, and is
/// not given the end of the request that was left.
#[test]
fn a_catalog_after_one_that_failed_asks_for_its_headers() {
    let settings = SchedulerSettings {
        retries: 0,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    let inputs = files(&rig, 2, usize::MAX);
    let refusal = Fault::HoldThen(3, Box::new(Fault::Status(404)));
    let failure = Fault::HoldThen(2, Box::new(Fault::Status(503)));
    rig.server.faults("/0.las", [refusal]);
    rig.server.faults("/1.las", [failure]);
    let sources = Arc::new(ByteSources::with_scheduler(Arc::clone(&rig.scheduler)));
    let build = || {
        let (inputs, sources) = (inputs.clone(), Arc::clone(&sources));
        background(move || Catalog::build(&inputs, &sources).map(|_| ()))
    };
    let first = build();
    wait_for("both headers asked for", || rig.server.seen().len() == 2);
    release(&rig, 3);
    let error = within(&first).unwrap_err();
    assert!(error.to_string().contains("/0.las"), "{error}");
    assert_eq!(rig.scheduler.in_flight(), 1);
    // The old request is held still, and ends after the second catalog.
    within(&build()).unwrap();
    assert_eq!(rig.scheduler.in_flight(), 1);
    release(&rig, 2);
}

/// Lets the answers held for `count` requests go, one of which waits.
fn release(rig: &Rig, count: usize) {
    let others: Vec<_> = (1..count).map(|i| format!("/go/{count}/{i}")).collect();
    for path in &others {
        rig.server.put(path, "x");
        rig.server.faults(path, [Fault::Hold(count)]);
    }
    assert!(within(&rig.read_all(&others)).iter().all(Result::is_ok));
}

/// So with the pages of a COPC hierarchy that are asked for together: after the
/// failure of one, the next query asks for the others itself.
#[test]
fn a_query_of_copc_pages_after_one_that_failed() {
    let settings = SchedulerSettings {
        retries: 0,
        // Each page in a request of its own.
        merge_max: 1,
        ..SchedulerSettings::default()
    };
    let rig = Rig::new(settings, Jitter::fixed([1.0]));
    let file = copc_after_its_root_page(&rig);
    let before = rig.server.seen().len();
    let held = |count| Fault::HoldThen(count, Box::new(Fault::Status(503)));
    rig.server.faults("/f.copc.laz", [held(3), held(2)]);
    let query = || {
        let file = Arc::clone(&file);
        background(move || nodes_and_missing(&file))
    };
    let first = query();
    wait_for("both pages asked for", || {
        rig.server.seen().len() == before + 2
    });
    release(&rig, 3);
    let error = within(&first).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Throttled), "{error}");
    assert_eq!(rig.scheduler.in_flight(), 1);
    assert_eq!(within(&query()).unwrap(), (149, 0));
    assert_eq!(rig.scheduler.in_flight(), 1);
    release(&rig, 2);
}
