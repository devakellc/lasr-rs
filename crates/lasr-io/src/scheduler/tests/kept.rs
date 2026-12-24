//! What the scheduler keeps, and how far it reads ahead: the bound of the
//! metadata (IO-11, D135), the cache of read units (IO-12), and the bytes held
//! until they are decoded, the order of the requests and what stops them
//! (IO-14).

use std::sync::Barrier;

use super::*;
use crate::{UnitBytes, Units};

/// 1 KiB of an object of its own.
const KIB: usize = 1 << 10;
const MIB: usize = 1 << 20;

fn rig_with(change: impl FnOnce(&mut SchedulerSettings)) -> Rig {
    let mut settings = SchedulerSettings::default();
    change(&mut settings);
    Rig::new(settings, Jitter::fixed([1.0]))
}

/// The requests seen for each path.
fn asked(rig: &Rig) -> BTreeMap<String, usize> {
    let mut asked = BTreeMap::new();
    for seen in rig.server.seen() {
        *asked.entry(seen.target).or_default() += 1;
    }
    asked
}

fn units_of(rig: &Rig, paths: &[String]) -> Vec<BatchRead> {
    let read = |path: &String| BatchRead::whole(rig.source(path), ReadKind::Points, MOST);
    paths.iter().map(read).collect()
}

fn unit(units: &mut impl Iterator<Item = (usize, Result<UnitBytes, Error>)>) -> (usize, UnitBytes) {
    let (index, read) = units.next().expect("a unit");
    (index, read.unwrap())
}

/// The metadata used longest ago is dropped first, and one of more than a
/// quarter of the bound is not kept, but is given to every read that waits.
#[test]
fn metadata_used_longest_ago_goes_first() {
    let name = |path: &str| CacheName {
        url: Url::parse(&format!("http://host/{path}")).unwrap(),
        of_s3: false,
    };
    let key = |path: &str| CacheKey {
        name: name(path),
        asked: Asked::Whole { most: 1 << 30 },
        known: None,
        version: None,
    };
    let told = |len: usize| Told {
        length: Some(len as u64),
        redirected: false,
        stamp: Stamp::default(),
    };
    // Room for four of 10,000 bytes with what an entry costs, and not five.
    let mut cache = Cache::new(43_000);
    let object = |path: &str| Object::new(name(path).url);
    let kept = |cache: &mut Cache, path: &str| {
        let read = cache.get(&object(path), &Asked::Range(5..10));
        read.is_some_and(|read| read.unwrap().len() == 5)
    };
    for path in ["a", "b", "c", "d"] {
        cache.resolve(key(path), vec![1; 10_000], told(10_000));
    }
    assert!(kept(&mut cache, "a"));
    cache.resolve(key("e"), vec![1; 10_000], told(10_000));
    let left = ["a", "b", "c", "d", "e"].map(|path| kept(&mut cache, path));
    assert_eq!(left, [true, false, true, true, true]);
    assert!(cache.kept() <= 43_000, "{}", cache.kept());
    // More than a quarter: given to both that wait, and nothing else goes.
    let (sender, receiver) = mpsc::channel();
    let link = Arc::new(Link {
        sender,
        batch: Arc::default(),
    });
    for index in 0..2 {
        let link = Arc::clone(&link);
        let waiter = Waiter {
            delivery: Delivery { index, link },
            object: Arc::new(object("f")),
        };
        assert_eq!(cache.wait(key("f"), waiter), index == 1);
    }
    cache.resolve(key("f"), vec![7; 11_000], told(11_000));
    for index in 0..2 {
        let read = receiver.recv().unwrap();
        assert!(matches!(read, Message::Read(i, Ok(b), 0) if i == index && b == [7; 11_000]));
    }
    assert_eq!(
        ["a", "c", "f"].map(|p| kept(&mut cache, p)),
        [true, true, false]
    );
    // A page alone is let go of, and then the object.
    for range in [0..100, 100..200] {
        let key = CacheKey {
            asked: Asked::Range(range),
            ..key("g")
        };
        cache.resolve(key, vec![3; 100], told(500));
    }
    let of = |cache: &mut Cache, range| cache.get(&object("g"), &Asked::Range(range)).is_some();
    cache.forget(&name("g"), Some(&(0..100)));
    assert!(!of(&mut cache, 0..100) && of(&mut cache, 100..200));
    for path in ["a", "b", "c", "d", "e", "f", "g"] {
        cache.forget(&name(path), None);
    }
    assert_eq!((cache.kept(), cache.ready.len()), (0, 0));
}

/// Metadata dropped is asked for again, and is right.
#[test]
fn metadata_dropped_is_asked_for_again() {
    let rig = rig_with(|s| s.max_metadata_bytes = 20 << 10);
    let paths = rig.objects(8, 4 * KIB);
    for turn in 0..2 {
        for (i, path) in paths.iter().enumerate() {
            let read = rig.source(path).read_all_metadata(MOST).unwrap();
            assert_eq!(read, pattern(4 * KIB, i), "turn {turn}");
        }
    }
    // Four fit, so that none of the eight was still there when it came again.
    assert_eq!(rig.server.seen().len(), 16);
    rig.source(&paths[7]).read_all_metadata(MOST).unwrap();
    assert_eq!(rig.server.seen().len(), 16);
}

/// Requests of point data start in the order of their places, whenever they
/// were handed over, those without one and metadata first.
#[test]
fn requests_start_in_the_order_of_the_chunks() {
    let rig = rig_with(|s| (s.initial_limit, s.ceiling) = (1, 1));
    let paths = rig.objects(6, KIB);
    rig.server.limit_rate();
    let read = |i: usize, kind| [BatchRead::whole(rig.source(&paths[i]), kind, MOST)];
    let batches = [
        Batch::at(7, read(0, ReadKind::Points)),
        Batch::at(5, read(1, ReadKind::Points)),
        Batch::at(3, read(2, ReadKind::Points)),
        Batch::at(5, read(3, ReadKind::Points)),
        Batch::new(read(4, ReadKind::Points)),
        Batch::at(9, read(5, ReadKind::Metadata)),
    ];
    let read = background(move || {
        let read = batches.into_iter().flatten().filter(|(_, r)| r.is_ok());
        read.count()
    });
    assert_eq!(fed(&rig, &read), 6);
    let order: Vec<_> = rig.server.seen().into_iter().map(|s| s.target).collect();
    // The first was in flight before the others came.
    assert_eq!(order, ["/o/0", "/o/4", "/o/5", "/o/2", "/o/1", "/o/3"]);
}

/// Bytes count as held until they are decoded and not only until they are
/// taken: with room for two units, the third starts when one is dropped.
#[test]
fn bytes_are_held_until_they_are_decoded() {
    let rig = rig_with(|s| s.max_held_bytes = 2 * MIB as u64);
    let paths = rig.objects(4, MIB);
    let ranges = paths
        .iter()
        .map(|path| BatchRead::range(rig.source(path), 0..MIB as u64, ReadKind::Points));
    let mut batch = Batch::new(ranges);
    let quiet = || wait_for("no request in flight", || rig.scheduler.in_flight() == 0);
    quiet();
    let (one, two) = (
        batch.next_unit().unwrap().1.unwrap(),
        batch.next_unit().unwrap().1.unwrap(),
    );
    quiet();
    assert_eq!(
        (rig.server.seen().len(), rig.scheduler.held()),
        (2, 2 * MIB as u64)
    );
    drop(one);
    quiet();
    assert_eq!(
        (rig.server.seen().len(), rig.scheduler.held()),
        (3, 2 * MIB as u64)
    );
    // Shared by a source in memory, they are held until the last of it goes.
    let source = crate::MemorySource::of_unit(Location::Local("a".into()), two);
    let clone = source.clone();
    drop(source);
    assert_eq!(rig.server.seen().len(), 3);
    drop(clone);
    quiet();
    assert_eq!(rig.server.seen().len(), 4);
    // Plain bytes are not followed.
    let plain = batch.next().unwrap().1.unwrap();
    assert_eq!((plain.len(), rig.scheduler.held()), (MIB, MIB as u64));
    drop(batch);
    assert_eq!(rig.scheduler.held(), 0);
}

/// A reader that waits gets its bytes while it, or another, holds all that may
/// be held, one request at a time.
#[test]
fn a_reader_that_holds_the_bytes_goes_on() {
    let rig = rig_with(|s| s.max_held_bytes = MIB as u64);
    let batch = Batch::new(units_of(&rig, &rig.objects(6, MIB)));
    let read = within(&background(move || {
        let mut batch = batch;
        let mut all = Vec::new();
        while let Some((_, read)) = batch.next_unit() {
            all.push(read.unwrap());
        }
        all.len()
    }));
    assert_eq!(read, 6);
    assert_eq!(rig.scheduler.held(), 0);
}

/// What the requests of whole objects of unknown length receive is bounded: 32
/// bodies that arrive together, each as long as the bound, never hold much more
/// than twice that. Those stopped are made again, which is neither a failure
/// nor a retry, and each reader gets its bytes.
#[test]
fn requests_are_stopped_when_too_much_arrives() {
    const SIZE: usize = 256 * KIB;
    let bound = SIZE as u64;
    let rig = rig_with(|s| {
        (s.initial_limit, s.max_held_bytes) = (32, bound);
    });
    let paths = rig.objects(32, SIZE);
    rig.server.limit_rate();
    let batch = Batch::new(units_of(&rig, &paths));
    wait_for("all requests at the server", || rig.server.waiting() == 32);
    let read = background(move || {
        let mut lengths = Vec::new();
        for (index, read) in batch {
            let bytes = read.unwrap();
            assert_eq!(bytes, pattern(SIZE, index));
            lengths.push(bytes.len());
        }
        lengths
    });
    let arrivals = &rig.scheduler.shared.arrivals;
    let mut most = 0;
    let end = Instant::now() + Duration::from_secs(60);
    let read = loop {
        rig.server.grant(16 << 10, None);
        most = most.max(arrivals.held() + arrivals.arrived());
        match read.recv_timeout(Duration::from_millis(1)) {
            Ok(read) => break read,
            Err(mpsc::RecvTimeoutError::Timeout) => assert!(Instant::now() < end),
            Err(error) => panic!("{error}"),
        }
    };
    assert_eq!(read, [SIZE; 32]);
    // The bound and a quarter; the one needed first; a step of the others; and
    // two whole ones, which the reader takes and waits for.
    let worst = bound + bound / 4 + 3 * bound + 32 * (16 << 10);
    assert!(most <= worst, "{most} of {worst}");
    let counts = rig.scheduler.counts().total.points;
    println!("{most} of {worst}: {counts:?}");
    assert!(counts.stopped >= 20, "{counts:?}");
    assert_eq!(counts.retries, 0);
    assert_eq!(counts.requests, 32 + counts.stopped);
    let state = rig.scheduler.shared.lock();
    assert_eq!(
        (state.reserved, arrivals.held(), arrivals.beyond()),
        (0, 0, 0)
    );
    // The rule of the limit saw no failure.
    assert!(state.core.limit() >= 32);
}

/// Bodies sent one after the other, in the order of need, while no reader
/// waits: each is the first of those in flight in its turn, and still no more
/// of them come in than may be held. The others are read afterwards.
#[test]
fn bodies_sent_in_turn_stay_within_the_bound() {
    const SIZE: usize = 256 * KIB;
    let rig = rig_with(|s| (s.initial_limit, s.max_held_bytes) = (32, 2 * SIZE as u64));
    let paths = rig.objects(32, SIZE);
    rig.server.limit_rate();
    let batch = Batch::new(units_of(&rig, &paths));
    wait_for("all requests at the server", || rig.server.waiting() == 32);
    let seen = rig.server.seen();
    for (done, path) in paths.iter().enumerate() {
        let of_path = seen.iter().find(|seen| seen.target == *path);
        assert!(rig.server.grant_to(of_path.unwrap().connection, 1 << 30));
        wait_for("its end", || rig.scheduler.in_flight() == 31 - done);
    }
    let arrivals = &rig.scheduler.shared.arrivals;
    assert_eq!((arrivals.held(), arrivals.arrived()), (2 * SIZE as u64, 0));
    assert_eq!(rig.scheduler.counts().total.points.stopped, 30);
    // Their length is known now: no more is stopped.
    let read = background(move || batch.filter(|(_, read)| read.is_ok()).count());
    assert_eq!(fed(&rig, &read), 32);
    let counts = rig.scheduler.counts().total.points;
    assert_eq!((counts.requests, counts.stopped), (62, 30));
}

/// A request stopped reserves the next time what its answer showed of its
/// length, and waits until that fits: else it would be sent and stopped again
/// without end.
#[test]
fn a_request_stopped_waits_for_room() {
    let rig = rig_with(|s| s.max_held_bytes = 64 << 10);
    let paths = rig.objects(2, 40 * KIB);
    // Its length is never told.
    rig.server
        .faults(&paths[1], vec![Fault::Unframed(None); 100]);
    let held = BatchRead::range(rig.source(&paths[0]), 0..40 << 10, ReadKind::Points);
    let held = Batch::new([held]);
    wait_for("the first", || rig.scheduler.held() == 40 << 10);
    let mut batch = Batch::new(units_of(&rig, &paths[1..]));
    let stopped = || rig.scheduler.counts().total.points.stopped;
    wait_for("the second to wait", || {
        stopped() > 1 || (stopped() == 1 && rig.scheduler.in_flight() == 0)
    });
    assert_eq!((stopped(), rig.scheduler.waiting()), (1, 1));
    drop(held);
    wait_for("the second", || rig.scheduler.held() == 40 << 10);
    assert_eq!(batch.next().unwrap().1.unwrap(), pattern(40 * KIB, 1));
    assert_eq!(asked(&rig)[&paths[1]], 2);
}

/// Requests whose length was known when they started are never stopped, since
/// what they bring was reserved: ranges make one request each, whatever is held.
#[test]
fn ranges_are_never_stopped() {
    let rig = rig_with(|s| s.max_held_bytes = MIB as u64);
    let paths = rig.objects(20, 600 * KIB);
    let whole = 0..600 * KIB as u64;
    let reads: Vec<_> = paths
        .iter()
        .map(|path| BatchRead::range(rig.source(path), whole.clone(), ReadKind::Points))
        .collect();
    let read = within(&background(move || {
        Batch::new(reads).filter(|r| r.1.is_ok()).count()
    }));
    assert_eq!((read, rig.server.seen().len()), (20, 20));
    assert_eq!(rig.scheduler.counts().total.points.stopped, 0);
}

/// Chunks that share units, as the tiles of an octree are shared: chunk `i`
/// needs the units `i`, `i + 1` and the last, which all need.
fn sharing(chunks: usize) -> Vec<Vec<usize>> {
    (0..chunks).map(|i| vec![i, i + 1, chunks + 1]).collect()
}

/// Reads the chunks of `units` on `threads` threads, each chunk by the one that
/// comes for it, and checks each unit.
fn read_chunks(units: Units, chunks: Vec<Vec<usize>>, threads: usize, size: usize) {
    let turn = Mutex::new((0..chunks.len()).collect::<VecDeque<_>>());
    let start = Barrier::new(threads);
    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                start.wait();
                loop {
                    let Some(chunk) = turn.lock().unwrap().pop_front() else {
                        return;
                    };
                    let mut given = Vec::new();
                    for (index, read) in units.chunk(chunk) {
                        assert_eq!(read.unwrap()[..], pattern(size, index), "{index}");
                        given.push(index);
                    }
                    given.sort_unstable();
                    assert_eq!(given, chunks[chunk]);
                }
            });
        }
    });
}

/// A unit that several chunks need is fetched once, and nothing is left of it
/// after the last, on one thread and on several.
#[test]
fn a_unit_of_several_chunks_is_fetched_once() {
    for threads in [1, 4] {
        let rig = rig_with(|_| ());
        let paths = rig.objects(32, 10 * KIB);
        let chunks = sharing(30);
        let units = Units::new(units_of(&rig, &paths), chunks.clone());
        within(&background(move || {
            read_chunks(units, chunks, threads, 10 * KIB)
        }));
        assert_eq!(rig.server.seen().len(), 32);
        assert_eq!(rig.scheduler.counts().total.points.refetched, 0);
        assert_eq!(rig.scheduler.held(), 0);
    }
}

/// Beyond the bound units are dropped and fetched again, each counted; every
/// chunk still gets its bytes, whatever the bounds.
#[test]
fn units_dropped_are_fetched_again_and_counted() {
    for (kept, held, threads) in [(0, 512 << 10, 1), (25 << 10, 30 << 10, 4), (0, 1, 4)] {
        let rig = rig_with(|s| (s.max_shared_bytes, s.max_held_bytes) = (kept, held));
        let paths = rig.objects(42, 10 * KIB);
        // Known lengths, so that no request is stopped.
        let read = |path: &String| {
            BatchRead::range(rig.source(path), 0..10 * KIB as u64, ReadKind::Points)
        };
        let chunks = sharing(40);
        let units = Units::new(paths.iter().map(read).collect(), chunks.clone());
        within(&background(move || {
            read_chunks(units, chunks, threads, 10 * KIB)
        }));
        let counts = rig.scheduler.counts().total.points;
        assert_eq!(counts.requests, 42 + counts.refetched, "{kept} {held}");
        assert_eq!(counts.stopped, 0);
        if kept == 0 && threads == 1 {
            // Every use after the first is a fetch: 120 uses of 42 units.
            assert_eq!(counts.requests, 120);
        }
        assert_eq!(rig.scheduler.held(), 0);
    }
}

/// The units dropped are those whose next chunk comes last, and none that a
/// chunk still decodes.
#[test]
fn the_units_needed_last_are_dropped() {
    let rig = rig_with(|s| s.max_shared_bytes = 20 << 10);
    let paths = rig.objects(3, 10 * KIB);
    // Decoded by chunk 0; needed again by chunks 3, 1 and 2.
    let units = Units::new(
        units_of(&rig, &paths),
        vec![vec![0, 1, 2], vec![1], vec![2], vec![0]],
    );
    let store = Arc::clone(units.remote.as_ref().unwrap());
    let mut first = units.chunk(0);
    let mut in_use: Vec<_> = (0..3).map(|_| unit(&mut first)).collect();
    in_use.sort_by_key(|(index, _)| *index);
    // None is kept until it is decoded.
    assert_eq!((store.kept(), rig.scheduler.held()), (0, 30 << 10));
    let mut in_use = in_use.into_iter().map(|(_, bytes)| bytes);
    let zero = in_use.next();
    drop(in_use);
    assert_eq!((store.kept(), rig.scheduler.held()), (20 << 10, 10 << 10));
    drop(zero);
    // The third, which chunk 3 needs, went.
    assert_eq!((store.kept(), rig.scheduler.held()), (20 << 10, 0));
    for (chunk, index) in [(1, 1), (2, 2)] {
        let (given, bytes) = unit(&mut units.chunk(chunk));
        assert_eq!((given, &bytes[..]), (index, &pattern(10 * KIB, index)[..]));
        assert_eq!(asked(&rig)[&paths[index]], 1);
    }
    // Asked for again when the chunk before the one that needs it started.
    wait_for("the unit once more", || asked(&rig)[&paths[0]] == 2);
    let (given, bytes) = unit(&mut units.chunk(3));
    assert_eq!((given, &bytes[..]), (0, &pattern(10 * KIB, 0)[..]));
    assert_eq!(rig.scheduler.counts().total.points.refetched, 1);
    drop(bytes);
    assert_eq!((store.kept(), rig.scheduler.held()), (0, 0));
}

/// The bound is that of all units that live at once, as those of two windows of a run
/// do: what comes when others have all of the room goes, and what goes makes room.
#[test]
fn units_of_two_windows_have_one_bound() {
    let rig = rig_with(|s| s.max_shared_bytes = 30 << 10);
    let paths = rig.objects(6, 10 * KIB);
    // Each window: chunk 0 decodes both units, chunk 1 needs them again.
    let window = |of: &[String]| Units::new(units_of(&rig, of), vec![vec![0, 1], vec![0, 1]]);
    let all = rig.scheduler.kept_units();
    let all = || all.load(Ordering::Relaxed);
    let store = |units: &Units| Arc::clone(units.remote.as_ref().unwrap());
    let windows: Vec<Units> = paths.chunks(2).map(window).collect();
    let stores: Vec<_> = windows.iter().map(store).collect();
    let mut kept = Vec::new();
    for units in &windows {
        units.chunk(0).for_each(|(_, bytes)| drop(bytes.unwrap()));
        kept.push(all());
    }
    assert_eq!(kept, [20 << 10, 30 << 10, 30 << 10]);
    let of = || stores.iter().map(|store| store.kept()).collect::<Vec<_>>();
    assert_eq!(of(), [20 << 10, 10 << 10, 0]);
    // The first is over: its last chunk decodes what was kept.
    let mut windows = windows.into_iter();
    let first = windows.next().unwrap();
    first.chunk(1).for_each(|(_, bytes)| drop(bytes.unwrap()));
    assert_eq!((all(), of()), (10 << 10, vec![0, 10 << 10, 0]));
    assert_eq!(rig.scheduler.counts().total.points.refetched, 0);
    // What the second kept goes with it, whether its chunks were read or not.
    drop((stores, windows));
    assert_eq!(all(), 0);
}

/// A chunk may ask for its units one by one, and do without some. What was dropped
/// is not asked for ahead for one that likely does without, and still comes when it
/// asks after all.
#[test]
fn a_chunk_asks_for_the_units_that_it_uses() {
    let rig = rig_with(|s| s.max_shared_bytes = 0);
    let paths = rig.objects(3, KIB);
    let units = Units::new(units_of(&rig, &paths), vec![vec![0, 1, 2]; 3]);
    let store = Arc::clone(units.remote.as_ref().unwrap());
    let spared = |chunk, _| chunk > 0;
    let mut first = units.chunk_with(0, spared);
    for index in [2, 0, 1] {
        let bytes = first.unit(index).unwrap().unwrap();
        assert_eq!(bytes[..], pattern(KIB, index)[..]);
        assert!(first.unit(index).is_none());
    }
    assert_eq!(
        (first.size_hint(), first.next().is_none()),
        ((0, Some(0)), true)
    );
    // Nothing was kept, and nobody asked again.
    let mut second = units.chunk_with(1, spared);
    second.give_up(0);
    second.give_up(0);
    assert!(second.unit(0).is_none());
    assert_eq!(second.size_hint(), (2, Some(2)));
    assert_eq!(rig.scheduler.counts().total.points.refetched, 0);
    let bytes = second.unit(1).unwrap().unwrap();
    assert_eq!(bytes[..], pattern(KIB, 1)[..]);
    assert_eq!(rig.scheduler.counts().total.points.refetched, 1);
    // Also when it takes them as they come.
    assert_eq!(second.map(|(index, _)| index).collect::<Vec<_>>(), [2]);
    units.skip(2);
    drop(bytes);
    let counts = rig.scheduler.counts().total.points;
    assert_eq!((counts.requests, counts.refetched), (5, 2));
    assert_eq!((store.kept(), rig.scheduler.held()), (0, 0));
}

/// A unit that a chunk names twice is asked for once, also when the chunk
/// before it asks for it again.
#[test]
fn a_unit_named_twice_is_asked_for_once() {
    let rig = rig_with(|s| s.max_shared_bytes = 0);
    let paths = rig.objects(2, KIB);
    let units = Units::new(units_of(&rig, &paths), vec![vec![0], vec![1], vec![0, 0]]);
    let store = Arc::clone(units.remote.as_ref().unwrap());
    for (chunk, wanted) in [0, 1, 0].into_iter().enumerate() {
        let given: Vec<_> = units.chunk(chunk).map(|(index, _)| index).collect();
        assert_eq!(given, [wanted]);
    }
    let counts = rig.scheduler.counts().total.points;
    assert_eq!((counts.requests, counts.refetched), (3, 1));
    assert_eq!((store.kept(), rig.scheduler.held()), (0, 0));
}

/// What only chunks that are not read need is not fetched, and is let go of
/// when it was.
#[test]
fn units_of_chunks_given_up_are_not_fetched() {
    let rig = rig_with(|s| (s.initial_limit, s.ceiling) = (1, 1));
    rig.server.limit_rate();
    let paths = rig.objects(6, KIB);
    let chunks = vec![vec![0, 1], vec![1, 2], vec![2, 3], vec![4], vec![5]];
    let units = Units::new(units_of(&rig, &paths), chunks);
    wait_for("the first", || rig.server.waiting() == 1);
    assert_eq!(rig.scheduler.waiting(), 5);
    units.skip(1);
    assert_eq!(rig.scheduler.waiting(), 5);
    units.skip(2);
    assert_eq!(rig.scheduler.waiting(), 3);
    assert_eq!(units.chunk(2).count(), 0);
    // A chunk that stops half-way.
    let open = units.chunk(3);
    drop(open);
    assert_eq!(rig.scheduler.waiting(), 2);
    let mut open = units.chunk(0);
    // One grant for each body: what follows the first stays at the server.
    rig.server.grant(1 << 30, None);
    assert_eq!(unit(&mut open).0, 0);
    wait_for("the second", || rig.server.waiting() == 1);
    assert_eq!(rig.scheduler.waiting(), 1);
    drop(units);
    assert_eq!(rig.scheduler.waiting(), 0);
    rig.server.grant(1 << 30, None);
    assert_eq!(open.map(|(index, _)| index).collect::<Vec<_>>(), [1]);
    wait_for("nothing in flight", || rig.scheduler.in_flight() == 0);
    assert_eq!(
        asked(&rig).into_keys().collect::<Vec<_>>(),
        ["/o/0", "/o/1"]
    );
    assert_eq!(rig.scheduler.held(), 0);
}

/// Every chunk that needs a unit which cannot be read is told so, the unit
/// asked for once, and the others go on. A run cancelled ends all of them.
#[test]
fn every_chunk_is_told_of_a_unit_that_failed() {
    let rig = rig_with(|_| ());
    let paths = rig.objects(3, KIB);
    rig.server.faults(&paths[1], [Fault::Status(404)]);
    let chunks = vec![vec![0, 1], vec![1, 2]];
    let units = Units::new(units_of(&rig, &paths), chunks.clone());
    for chunk in 0..2 {
        for (index, read) in units.chunk(chunk) {
            assert_eq!(read.is_ok(), index != 1);
            if let Err(error) = read {
                assert!(error.is_not_found(), "{error}");
                assert!(error.to_string().contains("(1 attempt)"), "{error}");
            }
        }
    }
    assert_eq!(rig.server.seen().len(), 3);

    rig.server.limit_rate();
    let units = Units::new(units_of(&rig, &paths), chunks);
    let read = |chunk: usize| {
        let open = units.chunk(chunk);
        background(move || open.map(|(_, read)| read.unwrap_err()).collect::<Vec<_>>())
    };
    let waiting = [read(0), read(1)];
    wait_for("the requests", || rig.server.waiting() == 3);
    rig.scheduler.cancel();
    for errors in waiting.map(|read| within(&read)) {
        assert_eq!(errors.len(), 2);
        assert!(errors.iter().all(|e| matches!(e, Error::Cancelled { .. })));
    }
}

/// A later chunk that is read first, by the only thread, gets its units though
/// the earlier ones, which nobody reads, would fill what may be held; and the
/// earlier ones come after it.
#[test]
fn chunks_read_out_of_order_wait_for_nobody() {
    let rig = rig_with(|s| s.max_held_bytes = 2 * MIB as u64);
    let paths = rig.objects(6, MIB);
    let chunks = vec![vec![0, 1], vec![2, 3], vec![4, 5]];
    let units = Units::new(units_of(&rig, &paths), chunks);
    let read = background(move || {
        let mut open: Vec<_> = (0..3).map(|chunk| units.chunk(chunk)).collect();
        let mut given = Vec::new();
        let mut kept = Vec::new();
        for _ in 0..2 {
            for chunk in open.iter_mut().rev() {
                let (index, bytes) = unit(chunk);
                given.push(index);
                kept.push(bytes);
            }
        }
        given.sort_unstable();
        given
    });
    assert_eq!(within(&read), [0, 1, 2, 3, 4, 5]);
    wait_for("nothing held", || rig.scheduler.held() == 0);
}

/// The units of one chunk that lie close are one request, those of two chunks
/// are not merged, and local units are read by each chunk that needs them.
#[test]
fn units_are_merged_within_a_chunk() {
    let rig = rig_with(|_| ());
    rig.server.put("/a", pattern(1000, 0));
    let source = rig.source("/a");
    let dir = crate::scratch::fresh_dir(std::env::temp_dir(), "units");
    std::fs::write(dir.join("a"), pattern(1000, 0)).unwrap();
    let local: Arc<dyn ByteSource> = Arc::new(crate::LocalFile::open(dir.join("a")).unwrap());
    let read = |source: &Arc<dyn ByteSource>, range| {
        BatchRead::range(Arc::clone(source), range, ReadKind::Points)
    };
    let units = Units::new(
        vec![
            read(&source, 0..100),
            read(&source, 100..200),
            read(&source, 200..300),
            read(&local, 300..400),
        ],
        vec![vec![0, 1, 3], vec![1, 2, 3]],
    );
    for (chunk, wanted) in [(0, [0, 1, 3]), (1, [1, 2, 3])] {
        let mut given = Vec::new();
        for (index, read) in units.chunk(chunk) {
            assert_eq!(read.unwrap()[..], pattern(1000, 0)[index * 100..][..100]);
            given.push(index);
        }
        given.sort_unstable();
        assert_eq!(given, wanted);
    }
    std::fs::remove_dir_all(&dir).unwrap();
    let seen = rig.server.seen();
    let mut ranges: Vec<_> = seen.iter().filter_map(|s| s.header("range")).collect();
    ranges.sort_unstable();
    assert_eq!(ranges, ["bytes=0-199", "bytes=200-299"]);
}

/// The readers of EPT and COPC give the text of a page back once they parsed
/// it, and ask for none twice: nothing is left in the cache, and a query that
/// comes again makes no request (D135).
#[test]
fn pages_are_given_back_once_parsed() {
    let rig = rig_with(|_| ());
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests");
    rig.server
        .serve_dir(format!("{data}/data/synthetic/pdrf6/ept"));
    let file = std::fs::read(format!("{data}/golden/copc/made/pages.copc.laz"));
    rig.server.put("/f.copc.laz", file.unwrap());
    let sources = crate::ByteSources::with_scheduler(Arc::clone(&rig.scheduler));
    let kept = || {
        let state = rig.scheduler.shared.lock();
        (state.cache.ready.len(), state.cache.kept())
    };

    use crate::ept::{EptDataset, EptQuery, MissingUnits};
    let location = Location::parse(&rig.server.url("/ept.json")).unwrap();
    let ept = EptDataset::open(&sources, &location, MissingUnits::Fail).unwrap();
    assert_eq!(kept(), (0, 0));
    for _ in 0..2 {
        assert_eq!(ept.nodes(&sources, &EptQuery::default()).unwrap().len(), 10);
        assert_eq!(kept(), (0, 0));
    }

    use crate::copc::{CopcFile, Query};
    let file = CopcFile::open(rig.source("/f.copc.laz")).unwrap();
    let selected = file.las().select(&crate::las::Selection::all());
    for _ in 0..2 {
        let nodes = file.nodes(&Query::default(), &selected).unwrap();
        assert_eq!(nodes.len(), 149);
        assert_eq!(kept(), (0, 0));
    }
    let counts = rig.scheduler.counts().total;
    // The `ept.json` and two pages; the pages of three depths, near each other.
    let pages = asked(&rig);
    assert!(
        pages
            .iter()
            .all(|(path, n)| *n == 1 || path == "/f.copc.laz"),
        "{pages:?}"
    );
    assert_eq!(counts.metadata.requests, 3 + 3, "{pages:?}");
}
