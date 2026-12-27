use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Barrier, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use rayon::prelude::*;

use super::*;
use crate::output::{Claims, OutputFiles, OutputName, ScratchFile};

thread_local! {
    /// The questions of chunks on this thread since [`interrupt_at`], and at which of them
    /// the signal comes.
    static ASKED: Cell<(u64, u64)> = const { Cell::new((0, u64::MAX)) };
}

/// Sends the run a signal at this [`Chunk::check`] on this thread from now on, the first
/// being 1. The runner itself looks for one by the clock, so that a job may be over before.
pub(crate) fn interrupt_at(question: u64) {
    ASKED.set((0, question));
}

/// The questions on this thread since then.
pub(crate) fn asked() -> u64 {
    ASKED.get().0
}

/// Counts a question.
pub(super) fn count(chunk: &Chunk<'_>) {
    let (asked, at) = ASKED.get();
    ASKED.set((asked + 1, at));
    if asked + 1 == at {
        chunk.interrupt(Signal::Terminate);
    }
}

/// The questions of the chunks of a run, on whatever thread, since [`Questions::of`], and at
/// which of them the signal comes. A kernel asks on the threads of the pool.
pub(crate) struct Questions {
    asked: AtomicU64,
    at: u64,
}

/// By the number of the run.
static QUESTIONS: Mutex<Vec<(u64, Arc<Questions>)>> = Mutex::new(Vec::new());

impl Questions {
    /// Counts those of the run of this chunk from now on, the first being 1.
    pub(crate) fn of(chunk: &Chunk<'_>, at: u64) -> Arc<Self> {
        let asked = AtomicU64::new(0);
        let questions = Arc::new(Self { asked, at });
        lock(&QUESTIONS).push((chunk.shared.id, Arc::clone(&questions)));
        questions
    }

    pub(crate) fn asked(&self) -> u64 {
        self.asked.load(SeqCst)
    }
}

/// Counts a question of a run that a test listens to.
pub(super) fn hear(chunk: &Chunk<'_>) {
    let of_run = |(run, questions): &(u64, Arc<Questions>)| {
        (*run == chunk.shared.id).then(|| Arc::clone(questions))
    };
    let questions = lock(&QUESTIONS).iter().find_map(of_run);
    let Some(questions) = questions else { return };
    // Each later one too: the thread of this one may be held up before it has told the run.
    if questions.asked.fetch_add(1, SeqCst) + 1 >= questions.at {
        chunk.interrupt(Signal::Terminate);
    }
}

/// A directory of a test, removed at its end, or by [`ends`] when it hangs.
pub(crate) struct Directory(pub PathBuf);

impl Directory {
    pub fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("lasrust-run-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        DIRECTORIES.lock().unwrap().push(path.clone());
        Self(path)
    }

    pub fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.0).unwrap();
        entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }
}

impl Directory {
    /// A file of at most `most` bytes for the pieces of an output there.
    pub fn spill(&self, most: u64) -> Spill {
        let output = self.0.join("a.las");
        let output = OutputName::new("test", output.to_str().unwrap()).unwrap();
        let output = Claims::new([]).unwrap().claim(&output, None).unwrap();
        let files = OutputFiles::new(false, None).unwrap();
        Spill::new(files.scratch(&output).unwrap(), most)
    }
}

static DIRECTORIES: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Fails a test that hangs, where it would keep the machine for hours. The
/// limit is far above what any takes.
fn ends<T: Send + 'static>(test: impl FnOnce() -> T + Send + 'static) -> T {
    ends_named("the test", test)
}

fn ends_named<T: Send + 'static>(name: &str, test: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, receiver) = channel();
    let thread = thread::spawn(move || {
        let _ = sender.send(test());
    });
    match receiver.recv_timeout(Duration::from_secs(120)) {
        Ok(value) => value,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            // Its thread, which has the directory, never ends. The tests beside
            // it end long before.
            for path in DIRECTORIES.lock().unwrap().iter() {
                let _ = fs::remove_dir_all(path);
            }
            panic!("{name} hangs")
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            std::panic::resume_unwind(thread.join().unwrap_err())
        }
    }
}

fn pool(threads: usize) -> Pool {
    Pool::separate(NonZeroUsize::new(threads).unwrap()).unwrap()
}

fn stage(text: impl Into<String>) -> Error {
    Error::Stage(text.into().into())
}

/// An output that keeps what it is told, and fails where it is asked to.
#[derive(Default)]
struct Log {
    lines: Vec<String>,
    /// The pieces that fail, or panic.
    fails: Vec<(String, bool)>,
    /// What is done when a line is written.
    then: Option<(String, Box<dyn FnMut() + Send>)>,
}

impl Log {
    fn say(&mut self, line: String) -> Result<(), Error> {
        match self.fails.iter().find(|(at, _)| *at == line) {
            Some((_, true)) => panic!("the output panics"),
            Some(_) => Err(stage(format!("no {line}"))),
            None => {
                if let Some((at, then)) = &mut self.then
                    && *at == line
                {
                    then();
                }
                self.lines.push(line);
                Ok(())
            }
        }
    }
}

impl Commit<Vec<u8>> for Log {
    fn piece(&mut self, chunk: usize, piece: Vec<u8>) -> Result<(), Error> {
        let text = String::from_utf8(piece).unwrap();
        // Whatever follows the first word only makes it long.
        self.say(format!("{chunk}:{}", text.split(' ').next().unwrap()))
    }

    fn end_chunk(&mut self, chunk: usize, complete: bool) -> Result<(), Error> {
        self.say(format!("{chunk}{}", if complete { "." } else { "!" }))
    }
}

fn wait(receiver: &Mutex<Receiver<()>>) {
    receiver.lock().unwrap().recv().unwrap();
}

fn signal() -> (Sender<()>, Mutex<Receiver<()>>) {
    let (sender, receiver) = channel();
    (sender, Mutex::new(receiver))
}

/// The error of a run and its chunk, as text.
fn error<T>(outcome: &Outcome<T>) -> Option<(Option<usize>, String)> {
    let failure = outcome.error.as_ref()?;
    Some((failure.chunk, failure.error.to_string()))
}

/// A server that answers the later of two requests first, so that every chunk
/// waits while others could go on.
#[test]
fn a_pool_of_one_thread_completes_with_waits_and_an_ordered_output() {
    ends(|| {
        let (server, requests) = channel::<(usize, Sender<Vec<u8>>)>();
        thread::spawn(move || {
            let mut kept: Option<(usize, Sender<Vec<u8>>)> = None;
            // The last answer comes when nothing else is asked for.
            loop {
                match requests.recv_timeout(Duration::from_millis(5)) {
                    Ok((value, reply)) => {
                        let _ = reply.send(vec![value as u8; 100]);
                        if let Some((value, reply)) = kept.take() {
                            let _ = reply.send(vec![value as u8; 100]);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
                if kept.is_none() {
                    kept = requests.try_recv().ok();
                } else if let Some((value, reply)) = kept.take() {
                    let _ = reply.send(vec![value as u8; 100]);
                }
            }
        });
        let pool = pool(1);
        let directory = Directory::new("one-thread");
        let spill = directory.spill(300);
        let mut log = Log::default();
        let sink = OrderedSink::new(&mut log, 100, Some(spill));
        let mut runner = Runner::new(&pool, 100);
        runner.most = NonZeroUsize::new(8).unwrap();
        let outcome = runner.run(&[10; 20], &[&sink], |chunk| {
            let mut batch = 0;
            let mut sum = 0;
            chunk.in_order(
                || {
                    batch += 1;
                    let (reply, answer) = channel();
                    server.send((batch, reply)).unwrap();
                    Ok((batch <= 5).then(|| answer.recv().unwrap()))
                },
                |number, bytes| {
                    let sum: usize = bytes.par_iter().map(|&b| usize::from(b)).sum();
                    Ok((format!("{number}={sum} {}", "x".repeat(sum)), sum))
                },
                |_, (text, value)| {
                    sum += value;
                    chunk.push(&sink, text.into_bytes())
                },
            )?;
            Ok(sum)
        });
        assert_eq!(error(&outcome), None);
        assert_eq!(outcome.results, vec![Some(1500); 20]);
        assert!(outcome.peak_memory.is_some_and(|peak| peak > 1 << 20));
        drop(sink);
        let expected = (0..20).flat_map(|c| {
            let pieces = (0..5).map(move |b| format!("{c}:{b}={}", (b + 1) * 100));
            pieces.chain([format!("{c}.")])
        });
        assert_eq!(log.lines, expected.collect::<Vec<_>>());
    });
}

#[test]
fn chunks_start_in_order_and_within_the_memory() {
    ends(|| {
        // The estimates, and which chunks must run at once, first to last.
        let estimates = [40, 60, 1, 250, 30, 70, 10];
        let groups: [&[usize]; 5] = [&[0, 1], &[2], &[3], &[4, 5], &[6]];
        let pool = pool(4);
        let barriers = groups.map(|group| Barrier::new(group.len()));
        let running = Mutex::new(Vec::new());
        let started = Mutex::new(Vec::new());
        let outcome = Runner::new(&pool, 100).run(&estimates, &[], |chunk| {
            let index = chunk.place();
            started.lock().unwrap().push(index);
            let mut now = running.lock().unwrap();
            now.push(estimates[index]);
            assert!(now.len() == 1 || now.iter().sum::<u64>() <= 100, "{now:?}");
            drop(now);
            // Those of a group wait for each other: they do run at once.
            let group = groups.iter().position(|g| g.contains(&index)).unwrap();
            barriers[group].wait();
            let mut now = running.lock().unwrap();
            let own = now.iter().position(|&e| e == estimates[index]).unwrap();
            now.remove(own);
            Ok(())
        });
        assert_eq!(error(&outcome), None);
        assert_eq!(outcome.peak_estimate, 250);
        let mut started = started.into_inner().unwrap();
        // Two that start together reach the list in any order.
        for group in groups {
            let first = group[0];
            started[first..first + group.len()].sort_unstable();
        }
        assert_eq!(started, [0, 1, 2, 3, 4, 5, 6]);
    });
}

/// EN-23: what the run holds beside its chunks takes room of them, asked for anew
/// whenever one may start. One that is alone starts whatever that is.
#[test]
fn what_a_run_holds_keeps_chunks_from_starting() {
    ends(|| {
        let pool = pool(2);
        let held = AtomicU64::new(0);
        let (beside, running) = (|| held.load(SeqCst), AtomicUsize::new(0));
        let barrier = Barrier::new(2);
        let mut runner = Runner::new(&pool, 100);
        runner.beside = &beside;
        let outcome = runner.run(&[40; 6], &[], |chunk| {
            let others = running.fetch_add(1, SeqCst);
            if chunk.place() < 2 {
                barrier.wait();
                held.store(21, SeqCst);
            } else {
                thread::sleep(Duration::from_millis(5));
                assert_eq!(others, 0, "{}", chunk.place());
                assert_eq!(running.load(SeqCst), 1);
                // More than there is.
                held.store(200, SeqCst);
            }
            running.fetch_sub(1, SeqCst);
            Ok(())
        });
        assert_eq!(error(&outcome), None);
    });
}

/// D322: one that runs alone may use the whole pool, several share it, and each has one
/// thread at least.
#[test]
fn chunks_that_run_at_once_share_the_threads() {
    ends(|| {
        // Of each estimate as many run at once as fit in 60.
        let estimates = [60, 30, 30, 20, 20, 20, 10, 10, 10, 10, 10, 10];
        let pool = pool(5);
        let barriers = [1, 2, 3, 6].map(Barrier::new);
        let outcome = Runner::new(&pool, 60).run(&estimates, &[], |chunk| {
            let group = match estimates[chunk.place()] {
                60 => 0,
                30 => 1,
                20 => 2,
                _ => 3,
            };
            barriers[group].wait();
            let threads = chunk.threads().get();
            barriers[group].wait();
            Ok(threads)
        });
        assert_eq!(error(&outcome), None);
        let expected = [5, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1];
        assert_eq!(outcome.results, expected.map(Some));
    });
}

#[test]
fn no_more_chunks_run_than_are_allowed() {
    ends(|| {
        let pool = pool(2);
        let runner = Runner::new(&pool, u64::MAX);
        assert_eq!(runner.most.get(), 4);
        let (now, highest) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let outcome = runner.run(&[u64::MAX / 100; 40], &[], |_| {
            highest.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
            // Time for another to start, if one may.
            thread::sleep(Duration::from_millis(2));
            now.fetch_sub(1, SeqCst);
            Ok(())
        });
        assert_eq!(error(&outcome), None);
        assert!(highest.into_inner() <= 4);
        // Estimates whose sum does not fit in 64 bits.
        let outcome = runner.run(&[u64::MAX; 3], &[], |_| Ok(()));
        assert_eq!(outcome.results, [Some(()); 3]);
        let outcome = runner.run(&[], &[], |_| Ok(()));
        assert!(outcome.results.is_empty() && outcome.error.is_none());
    });
}

/// An interrupt while an output writes the first of the pieces that waited: none
/// after it is written.
#[test]
fn no_piece_is_written_after_an_interrupt() {
    ends(|| {
        let pool = pool(1);
        let interrupted = Arc::new(OnceLock::new());
        let (released, has_ended) = channel();
        let set = Arc::clone(&interrupted);
        let mut log = Log {
            then: Some((
                "1:a".into(),
                Box::new(move || {
                    set.set(Signal::Interrupt).unwrap();
                    has_ended.recv().unwrap();
                }),
            )),
            ..Log::default()
        };
        let sink = OrderedSink::new(&mut log, 1 << 20, None);
        let (given, all_given) = signal();
        let release = || released.send(()).unwrap();
        let runner = Runner {
            interrupted: &|| interrupted.get().copied(),
            release: &release,
            ..Runner::new(&pool, 2)
        };
        let outcome = runner.run(&[1; 2], &[&sink], |chunk| {
            if chunk.place() == 0 {
                wait(&all_given);
                return Ok(());
            }
            for piece in ["a", "b", "c"] {
                chunk.push(&sink, piece.into())?;
            }
            given.send(()).unwrap();
            Ok(())
        });
        let failure = outcome.error.unwrap();
        assert!(matches!(
            failure.error,
            Error::Interrupted(Signal::Interrupt)
        ));
        drop(sink);
        assert_eq!(log.lines, ["0.", "1:a"]);
    });
}

/// Small pieces, whose places in the file take more memory than their bytes.
#[test]
fn the_places_in_the_file_stay_within_the_memory() {
    ends(|| {
        let pool = pool(1);
        let directory = Directory::new("places");
        let entry = OrderedSink::<Vec<u8>>::ENTRY;
        let memory = 20 * entry;
        let mut log = Log::default();
        let spill = directory.spill(1 << 20);
        let sink = OrderedSink::new(&mut log, memory, Some(spill));
        let outcome = Runner::new(&pool, 2).run(&[1; 2], &[&sink], |chunk| {
            if chunk.place() == 0 {
                // Until there is room for no other.
                while sink.held() + entry <= memory {
                    thread::yield_now();
                }
                assert!(sink.spilled());
                thread::sleep(Duration::from_millis(5));
                assert!(sink.held() <= memory, "{} of {memory}", sink.held());
                return Ok(());
            }
            (0..500).try_for_each(|piece| chunk.push(&sink, format!("{piece}").into_bytes()))
        });
        assert_eq!(error(&outcome), None);
        assert_eq!(sink.held(), 0);
        drop(sink);
        assert_eq!(log.lines.len(), 502);
    });
}

/// Batch 0 is not done before as many batches were given as may be, and none
/// more is asked for.
#[test]
fn batches_are_bounded() {
    ends(|| {
        let pool = pool(1);
        let (given, taken) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let (ready, all_given) = signal();
        let outcome = Runner::new(&pool, 1).run(&[1], &[], |chunk| {
            assert_eq!(chunk.batches(), 2);
            chunk.in_order(
                || {
                    let number = given.fetch_add(1, SeqCst);
                    assert!(number - taken.load(SeqCst) < 2, "{number}");
                    if number == 1 {
                        ready.send(()).unwrap();
                    }
                    Ok((number < 50).then_some(()))
                },
                |number, ()| {
                    if number == 0 {
                        wait(&all_given);
                        thread::sleep(Duration::from_millis(5));
                    }
                    Ok(())
                },
                |_, ()| {
                    taken.fetch_add(1, SeqCst);
                    Ok(())
                },
            )
        });
        assert_eq!(error(&outcome), None);
        assert_eq!(taken.into_inner(), 50);
    });
}

/// Batch 0 is refused where it is taken, while batch 1 waits for the thread of
/// the pool, which something else keeps until the batches are given up.
#[test]
fn a_batch_that_nobody_takes_is_not_computed() {
    ends(|| {
        struct Unblock(Sender<()>);
        impl Drop for Unblock {
            fn drop(&mut self) {
                self.0.send(()).unwrap();
            }
        }
        let pool = pool(1);
        let (unblock, unblocked) = channel();
        let blocker = Mutex::new(Some((Unblock(unblock), unblocked)));
        let computed = Mutex::new(Vec::new());
        let outcome = Runner::new(&pool, 1).run(&[1], &[], |chunk| {
            let (unblock, unblocked) = blocker.lock().unwrap().take().unwrap();
            let mut unblocked = Some(unblocked);
            thread::scope(|scope| {
                let mut number = 0;
                let pool = &pool;
                chunk.in_order(
                    || {
                        number += 1;
                        if number == 2 {
                            // Batch 0 is done when this runs.
                            let unblocked = unblocked.take().unwrap();
                            let (runs, is_running) = channel();
                            scope.spawn(move || {
                                pool.compute(move || {
                                    runs.send(()).unwrap();
                                    unblocked.recv().unwrap();
                                })
                            });
                            is_running.recv().unwrap();
                        }
                        Ok(Some(()))
                    },
                    |number, ()| {
                        computed.lock().unwrap().push(number);
                        Ok(())
                    },
                    move |_, ()| {
                        let _until_given_up = &unblock;
                        Err(stage("refused"))
                    },
                )
            })
        });
        assert_eq!(error(&outcome).unwrap().1, "refused");
        assert_eq!(computed.into_inner().unwrap(), [0]);
    });
}

/// No more than it is told to, one at least, and never more than without a bound.
#[test]
fn batches_are_as_few_as_asked_for() {
    ends(|| {
        let pool = pool(3);
        for (most, expected) in [(0, 1), (1, 1), (3, 3), (100, 4)] {
            let (given, taken) = (AtomicUsize::new(0), AtomicUsize::new(0));
            let largest = AtomicUsize::new(0);
            let outcome = Runner::new(&pool, 1).run(&[1], &[], |chunk| {
                chunk.in_order_within(
                    most,
                    || {
                        let number = given.fetch_add(1, SeqCst);
                        if number == 50 {
                            return Ok(None);
                        }
                        largest.fetch_max(number + 1 - taken.load(SeqCst), SeqCst);
                        Ok(Some(()))
                    },
                    |_, ()| {
                        // Until as many are there as there may be.
                        let start = Instant::now();
                        while largest.load(SeqCst) < expected {
                            assert!(start.elapsed().as_secs() < 60, "{largest:?} at once");
                            thread::yield_now();
                        }
                        Ok(())
                    },
                    |_, ()| {
                        taken.fetch_add(1, SeqCst);
                        Ok(())
                    },
                )
            });
            assert_eq!(error(&outcome), None);
            assert_eq!(largest.into_inner(), expected, "{most}");
        }
    });
}

/// A chunk that may take more than its estimate has none beside it that would not fit
/// then, until it is known better; one that is alone starts, and nobody is told that
/// it is too large.
#[test]
fn a_chunk_that_may_take_more_keeps_others_from_starting() {
    ends(|| {
        let pool = pool(2);
        let is_known = AtomicBool::new(false);
        let at_most = |place: usize| match place {
            0 if !is_known.load(SeqCst) => 100,
            1 => 4,
            3 => panic!("no answer"),
            _ => 0,
        };
        let runner = Runner {
            at_most: &at_most,
            // It is told, and does not look by itself.
            look: Duration::from_secs(3600),
            ..Runner::new(&pool, 10)
        };
        let begun = Mutex::new(Vec::new());
        let (sender, has_begun) = signal();
        let (seen, is_seen) = signal();
        let (sender, seen) = (Mutex::new(sender), Mutex::new(seen));
        let outcome = runner.run(&[5, 3, 3, 3], &[], |chunk| {
            begun.lock().unwrap().push(chunk.place());
            match chunk.place() {
                0 => {
                    thread::sleep(Duration::from_millis(30));
                    assert_eq!(*begun.lock().unwrap(), [0]);
                    is_known.store(true, SeqCst);
                    chunk.learned();
                    // 5 and 4 fit, and 3 beside them do not.
                    wait(&has_begun);
                    thread::sleep(Duration::from_millis(30));
                    assert_eq!(*begun.lock().unwrap(), [0, 1]);
                    seen.lock().unwrap().send(()).unwrap();
                }
                1 => {
                    sender.lock().unwrap().send(()).unwrap();
                    wait(&is_seen);
                }
                _ => {}
            }
            Ok(())
        });
        assert_eq!(error(&outcome), None);
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
    });
}

/// Batch 1 fails once the stream panicked at batch 2, which one thread would
/// not have come to.
#[test]
fn a_panic_of_the_stream_comes_after_the_batches_before_it() {
    ends(|| {
        let pool = pool(1);
        for fails in [true, false] {
            struct Panicked<'a>(&'a Mutex<Sender<()>>);
            impl Drop for Panicked<'_> {
                fn drop(&mut self) {
                    self.0.lock().unwrap().send(()).unwrap();
                }
            }
            let (sender, has_panicked) = signal();
            let sender = Mutex::new(sender);
            let outcome = Runner::new(&pool, 1).run(&[1], &[], |chunk| {
                let mut number = 0;
                chunk.in_order(
                    || {
                        number += 1;
                        if number == 3 {
                            let _panicked = Panicked(&sender);
                            panic!("the stream");
                        }
                        Ok(Some(()))
                    },
                    |number, ()| {
                        if number == 1 {
                            wait(&has_panicked);
                            if fails {
                                return Err(stage("batch 1"));
                            }
                        }
                        Ok(())
                    },
                    |_, ()| Ok(()),
                )
            });
            let text = error(&outcome).unwrap().1;
            assert!(
                text.ends_with(if fails { "batch 1" } else { ": the stream" }),
                "{text}"
            );
        }
    });
}

/// Two chunks panic at once with one text at two places.
#[test]
fn panics_of_one_text_keep_their_places() {
    ends(|| {
        let pool = pool(2);
        let runner = Runner {
            keep_going: true,
            ..Runner::new(&pool, 2)
        };
        let nothing = || std::hint::black_box(None::<()>);
        for _ in 0..50 {
            let both = Barrier::new(2);
            let lines = [const { AtomicU64::new(0) }; 2];
            let outcome = runner.run(&[1; 2], &[], |chunk| {
                let line = &lines[chunk.place()];
                chunk.compute(|| {
                    both.wait();
                    if chunk.place() == 0 {
                        line.store(u64::from(line!()) + 1, SeqCst);
                        nothing().unwrap();
                    } else {
                        line.store(u64::from(line!()) + 1, SeqCst);
                        nothing().unwrap();
                    }
                })
            });
            for ((_, error), line) in outcome.failed.iter().zip(lines) {
                let place = here(line.into_inner() as u32);
                assert!(error.to_string().contains(&place), "{error} not at {place}");
            }
            assert_eq!(outcome.failed.len(), 2);
        }
    });
}

/// Chunk 0 leaves a panic on every thread that no job of the runner catches, as
/// a loop does that hands on one of several. Chunk 1 comes after it and panics
/// with the same text on another thread than the one of its job.
/// No other test may use that text: a panic of another run at the same time and
/// with the same text can be taken for it.
#[test]
fn a_panic_of_an_earlier_job_is_not_taken_for_another() {
    ends(|| {
        let pool = pool(2);
        let runner = Runner {
            keep_going: true,
            ..Runner::new(&pool, 1)
        };
        let nothing = || std::hint::black_box(None::<()>);
        let line = AtomicU64::new(0);
        let outcome = runner.run(&[1; 2], &[], |chunk| {
            chunk.compute(|| {
                if chunk.place() == 0 {
                    rayon::broadcast(|_| {
                        assert!(
                            std::panic::catch_unwind(
                                || nothing().expect("a text of this test alone")
                            )
                            .is_err()
                        );
                    });
                    return;
                }
                let own = rayon::current_thread_index().unwrap();
                rayon::broadcast(|on| {
                    if on.index() != own {
                        line.store(u64::from(line!()) + 1, SeqCst);
                        nothing().expect("a text of this test alone");
                    }
                });
            })
        });
        let place = here(line.into_inner() as u32);
        let error = &outcome.failed[0].1;
        assert!(error.to_string().contains(&place), "{error} not at {place}");
    });
}

fn start<'r>(
    count: usize,
    estimate: &'r mut dyn FnMut(usize) -> Option<u64>,
    large: &'r mut Vec<(usize, u64)>,
    (peak, most_estimated): (&'r mut Peak, &'r mut u128),
) -> Start<'r> {
    Start {
        count,
        estimate,
        large,
        peak,
        most_estimated,
    }
}

/// The system refuses a thread while others run: the run goes on, and asks again
/// when one ended. It ends when nothing runs and it gives none for a while.
#[test]
fn a_run_asks_again_for_a_thread() {
    ends(|| {
        let pool = pool(1);
        let shared = Shared {
            id: 0,
            pool: &pool,
            sinks: &[],
            seed: 0,
            keep_going: false,
            stop: Stop::new(),
            memory: 0,
            running: Mutex::new(BTreeMap::new()),
            changed: Condvar::new(),
            untold: Mutex::new(BTreeMap::new()),
        };
        let none = || Err(std::io::Error::other("no thread left"));
        let started = Mutex::new(Vec::new());
        let runner = Runner {
            most: NonZeroUsize::new(4).unwrap(),
            ..Runner::new(&pool, 100)
        };
        // Refused once, for chunk 2: chunks 2 to 5 run at once all the same.
        let refused = AtomicBool::new(false);
        let (both, four) = (Barrier::new(2), Barrier::new(4));
        thread::scope(|scope| {
            runner.start(
                &shared,
                start(
                    9,
                    &mut |_| Some(1),
                    &mut Vec::new(),
                    (&mut Peak::start(), &mut 0),
                ),
                |index| {
                    if index == 2 && !refused.swap(true, SeqCst) {
                        both.wait();
                        return none();
                    }
                    started.lock().unwrap().push(index);
                    let (shared, both, four) = (&shared, &both, &four);
                    scope.spawn(move || {
                        let _ended = Ended { shared, index };
                        match index {
                            0 => drop(both.wait()),
                            2..6 => drop(four.wait()),
                            _ => {}
                        }
                    });
                    Ok(())
                },
            )
        });
        assert!(!shared.stop.is_set());
        // For chunk 2 to tell.
        let told = std::mem::take(&mut *lock(&shared.untold));
        let told: Vec<_> = told.into_iter().collect();
        let [(2, warnings)] = &told[..] else {
            panic!("{told:?}");
        };
        let [Warning::ThreadsRefused { running: 1..=2 }] = warnings[..] else {
            panic!("{warnings:?}");
        };
        assert_eq!(started.into_inner().unwrap(), (0..9).collect::<Vec<_>>());

        // The thread of a chunk that ended is still there for a moment.
        let runner = Runner::new(&pool, 1);
        let (asked, given) = (AtomicUsize::new(0), AtomicUsize::new(0));
        thread::scope(|scope| {
            runner.start(
                &shared,
                start(
                    41,
                    &mut |_| Some(1),
                    &mut Vec::new(),
                    (&mut Peak::start(), &mut 0),
                ),
                |index| {
                    if index > 0 && asked.fetch_add(1, SeqCst) % 4 < 3 {
                        return none();
                    }
                    given.fetch_add(1, SeqCst);
                    let shared = &shared;
                    scope.spawn(move || drop(Ended { shared, index }));
                    Ok(())
                },
            )
        });
        assert!(!shared.stop.is_set() && lock(&shared.untold).is_empty());
        assert_eq!(given.into_inner(), 41);

        // Never again after chunk 0; then not even once.
        let ended = Shared {
            id: 0,
            pool: &pool,
            sinks: &[],
            seed: 0,
            keep_going: false,
            stop: Stop::new(),
            memory: 0,
            running: Mutex::new(BTreeMap::new()),
            changed: Condvar::new(),
            untold: Mutex::new(BTreeMap::new()),
        };
        thread::scope(|scope| {
            runner.start(
                &ended,
                start(
                    9,
                    &mut |_| Some(1),
                    &mut Vec::new(),
                    (&mut Peak::start(), &mut 0),
                ),
                |index| {
                    if index > 0 {
                        return none();
                    }
                    let shared = &ended;
                    scope.spawn(move || drop(Ended { shared, index }));
                    Ok(())
                },
            )
        });
        assert_eq!(ended.stop.into_first().unwrap().0.chunk, 1);
        let asked = AtomicUsize::new(0);
        runner.start(
            &shared,
            start(
                9,
                &mut |_| Some(1),
                &mut Vec::new(),
                (&mut Peak::start(), &mut 0),
            ),
            |_| {
                asked.fetch_add(1, SeqCst);
                none()
            },
        );
        assert_eq!(asked.into_inner(), 1);
        let (place, error) = shared.stop.into_first().unwrap();
        assert_eq!(place.chunk, 0);
        assert_eq!(
            error.to_string(),
            "no thread can be started: no thread left"
        );
    });
}

/// Chunk 0 gives its piece only once chunk 1 gave all of its own, which so
/// cannot wait for anything but memory and the file.
#[test]
fn pieces_wait_in_memory_and_then_in_the_file() {
    ends(|| {
        for (memory, spill, in_file) in [(1 << 20, None, false), (20_000, Some(1 << 20), true)] {
            let pool = pool(2);
            let directory = Directory::new("wait");
            let spill = spill.map(|most| directory.spill(most));
            let mut log = Log::default();
            let sink = OrderedSink::new(&mut log, memory, spill);
            let (given, all_given) = signal();
            let spilled = AtomicBool::new(false);
            let outcome = Runner::new(&pool, 2).run(&[1, 1], &[&sink], |chunk| {
                if chunk.place() == 0 {
                    wait(&all_given);
                    spilled.store(sink.spilled(), SeqCst);
                    return chunk.push(&sink, b"first".to_vec());
                }
                for piece in 0..20 {
                    let text = format!("{piece} {}", "y".repeat(1000));
                    chunk.push(&sink, text.into_bytes())?;
                }
                given.send(()).unwrap();
                Ok(())
            });
            assert_eq!(error(&outcome), None);
            assert_eq!(spilled.into_inner(), in_file);
            assert!(!sink.spilled());
            assert_eq!(sink.held(), 0);
            drop(sink);
            assert_eq!(log.lines.len(), 23);
            assert_eq!(log.lines[..4], ["0:first", "0.", "1:0", "1:1"]);
            assert_eq!(log.lines[21..], ["1:19", "1."]);
            assert_eq!(directory.names(), [""; 0]);
        }
    });
}

/// With room for nothing, with a file that is full, and with one that cannot be
/// written: the producer waits, and goes on when its turn comes.
#[test]
fn a_producer_waits_when_everything_is_full() {
    ends(|| {
        let directory = Directory::new("full");
        let spills = [
            None,
            Some(directory.spill(5)),
            Some(Spill::new(
                ScratchFile::unwritable(&directory.0.join("unwritable")),
                u64::MAX,
            )),
        ];
        for spill in spills {
            let pool = pool(1);
            let mut log = Log::default();
            // Room for the place of a piece in the file, not for a piece.
            let sink = OrderedSink::new(&mut log, 1000, spill);
            let (ready, both_ready) = signal();
            let ended = AtomicUsize::new(0);
            let outcome = Runner {
                most: NonZeroUsize::new(3).unwrap(),
                ..Runner::new(&pool, 3)
            }
            .run(&[1; 3], &[&sink], |chunk| {
                let index = chunk.place();
                if index == 0 {
                    wait(&both_ready);
                    wait(&both_ready);
                    // Nobody passed, however long they had.
                    thread::sleep(Duration::from_millis(5));
                    assert_eq!(ended.load(SeqCst), 0);
                } else {
                    ready.send(()).unwrap();
                }
                for piece in 0..3 {
                    chunk.push(&sink, format!("{piece} {}", "x".repeat(2000)).into_bytes())?;
                    ended.fetch_add(1, SeqCst);
                }
                Ok(())
            });
            assert_eq!(error(&outcome), None);
            assert_eq!(sink.held(), 0);
            assert!(!sink.spilled(), "a place in the file was not given back");
            drop(sink);
            let expected = ["0", "1", "2"].map(|c| {
                let line = |piece| format!("{c}:{piece}");
                [line("0"), line("1"), line("2"), format!("{c}.")]
            });
            assert_eq!(log.lines, expected.concat());
        }
    });
}

/// Chunk 2 fails first, chunk 1 after it, and chunk 3 waits for a server that
/// never answers until the run lets go of it.
#[test]
fn the_first_error_is_the_first_in_the_order_of_the_chunks() {
    ends(|| {
        for _ in 0..20 {
            let pool = pool(1);
            let (failed, has_failed) = signal();
            let (answer, server) = signal();
            let releases = AtomicUsize::new(0);
            let ended = AtomicBool::new(false);
            let release = || {
                assert!(ended.load(SeqCst), "chunk 1 still runs");
                releases.fetch_add(1, SeqCst);
                // One for each chunk that can wait.
                (0..4).for_each(|_| answer.send(()).unwrap());
            };
            let runner = Runner {
                most: NonZeroUsize::new(4).unwrap(),
                release: &release,
                ..Runner::new(&pool, 4)
            };
            let started = Barrier::new(4);
            let outcome = runner.run(&[1; 50], &[], |chunk| {
                // Chunk 4 starts when chunk 0 ends, if nothing failed by then.
                if chunk.place() < 4 {
                    started.wait();
                }
                match chunk.place() {
                    0 => Ok(()),
                    1 => {
                        wait(&has_failed);
                        assert!(!chunk.is_stopped());
                        // The loop of the run sees chunk 2, and waits for this.
                        thread::sleep(Duration::from_millis(1));
                        ended.store(true, SeqCst);
                        Err(stage("the first"))
                    }
                    2 => {
                        failed.send(()).unwrap();
                        Err(stage("the second"))
                    }
                    _ => {
                        wait(&server);
                        assert!(chunk.is_stopped());
                        chunk.check()
                    }
                }
            });
            assert_eq!(error(&outcome), Some((Some(1), "the first".into())));
            assert_eq!(releases.load(SeqCst), 1);
            assert_eq!(outcome.results[0], Some(()));
            assert!(outcome.results[1..].iter().all(Option::is_none));
            assert!(outcome.failed.is_empty());
        }
    });
}

/// Chunk 1 fails while its piece, which the output will refuse, still waits:
/// one thread alone would have met the refusal first.
#[test]
fn an_error_of_an_output_comes_before_what_followed_it() {
    ends(|| {
        for keep_going in [false, true] {
            let pool = pool(2);
            let mut log = Log {
                fails: vec![("1:b".into(), false)],
                ..Log::default()
            };
            let sink = OrderedSink::new(&mut log, 1 << 20, None);
            let (failed, has_failed) = signal();
            let runner = Runner {
                keep_going,
                ..Runner::new(&pool, 9)
            };
            let outcome = runner.run(&[1; 9], &[&sink], |chunk| match chunk.place() {
                0 => {
                    wait(&has_failed);
                    chunk.push(&sink, b"a".to_vec())
                }
                1 => {
                    chunk.push(&sink, b"a".to_vec())?;
                    chunk.push(&sink, b"b".to_vec())?;
                    chunk.push(&sink, b"c".to_vec())?;
                    failed.send(()).unwrap();
                    Err(stage("of the chunk"))
                }
                _ => chunk.push(&sink, b"a".to_vec()),
            });
            assert_eq!(error(&outcome), Some((Some(1), "no 1:b".into())));
            assert!(outcome.failed.is_empty());
            drop(sink);
            assert_eq!(log.lines, ["0:a", "0.", "1:a"]);
        }
    });
}

#[test]
fn batches_fail_in_their_order() {
    ends(|| {
        let pool = pool(4);
        // Batch 2 fails once batch 3 did, and the stream after both.
        let run = |last: usize| {
            let (failed, has_failed) = signal();
            let outcome = Runner::new(&pool, 1).run(&[1], &[], |chunk| {
                let mut batch = 0;
                let mut numbers = Vec::new();
                let result = chunk.in_order(
                    || {
                        batch += 1;
                        match batch {
                            5 => Err(stage("of the stream")),
                            n => Ok(Some(n - 1)),
                        }
                    },
                    |number, batch| {
                        assert_eq!(number, batch);
                        match number {
                            2 if last > 2 => {
                                wait(&has_failed);
                                Err(stage("of batch 2"))
                            }
                            3 if last > 3 => {
                                failed.send(()).unwrap();
                                Err(stage("of batch 3"))
                            }
                            _ => Ok(number),
                        }
                    },
                    |number, value| {
                        assert_eq!(number, value);
                        numbers.push(number);
                        Ok(())
                    },
                );
                result.map_err(|e| stage(format!("{numbers:?} {e}")))
            });
            error(&outcome).unwrap().1
        };
        assert_eq!(run(4), "[0, 1] of batch 2");
        assert_eq!(run(2), "[0, 1, 2, 3] of the stream");
    });
}

/// Where a line of this file is, in the text of an error.
fn here(line: u32) -> String {
    format!("{}:{line}:", file!())
}

#[test]
fn a_panic_is_an_error_with_its_place() {
    ends(|| {
        let pool = pool(3);
        let line = AtomicU64::new(0);
        let run = |work: &(dyn Fn(&Chunk<'_>) -> Result<(), Error> + Sync)| {
            let outcome = Runner::new(&pool, 1).run(&[1], &[], work);
            let (chunk, text) = error(&outcome).unwrap();
            assert_eq!(chunk, Some(0));
            let start = "internal error, a defect of lasrust to be reported: a panic at ";
            assert!(text.starts_with(start), "{text}");
            let place = here(line.load(SeqCst) as u32);
            assert!(text.contains(&place), "{text} not at {place}");
            text
        };

        // On the thread of the chunk, which a text of the code may tell of.
        let text = run(&|_| {
            line.store(u64::from(line!()) + 1, SeqCst);
            panic!("a literal");
        });
        assert!(text.ends_with(": a literal"), "{text}");
        // On some thread of the pool, in a loop, with a text that may hold a
        // part of a location.
        let text = run(&|chunk| {
            let sum = chunk.compute(|| {
                (0..1000)
                    .into_par_iter()
                    .map(|i| {
                        if i == 700 {
                            line.store(u64::from(line!()) + 1, SeqCst);
                            panic!("secret {i}");
                        }
                        i
                    })
                    .sum::<i32>()
            })?;
            Err(stage(sum.to_string()))
        });
        assert!(!text.contains("secret"), "{text}");
        assert!(text.contains("not shown"), "{text}");
        // In a batch, and in what gives and takes them.
        let batches = |at: u8| {
            run(&|chunk| {
                let mut left = 9;
                let boom = |here: u8| {
                    if here == at {
                        line.store(u64::from(line!()) + 1, SeqCst);
                        panic!("a batch");
                    }
                };
                chunk.in_order(
                    || {
                        boom(0);
                        left -= 1;
                        Ok((left > 0).then_some(()))
                    },
                    |_, ()| {
                        boom(1);
                        Ok(())
                    },
                    |_, ()| {
                        boom(2);
                        Ok(())
                    },
                )
            })
        };
        for at in 0..3 {
            assert!(batches(at).ends_with(": a batch"));
        }

        // An output that panicked is not written again, whatever comes.
        let mut log = Log {
            fails: vec![("1:x".into(), true)],
            ..Log::default()
        };
        let sink = OrderedSink::new(&mut log, 1 << 20, None);
        let runner = Runner {
            keep_going: true,
            ..Runner::new(&pool, 9)
        };
        let outcome = runner.run(&[1; 9], &[&sink], |chunk| chunk.push(&sink, b"x".to_vec()));
        let (chunk, text) = error(&outcome).unwrap();
        assert_eq!(chunk, Some(1));
        assert!(text.ends_with(": the output panics"), "{text}");
        drop(sink);
        assert_eq!(log.lines, ["0:x", "0."]);
    });
}

#[test]
fn a_run_that_keeps_going_lists_the_chunks_that_failed() {
    ends(|| {
        for threads in [1, 4] {
            let pool = pool(threads);
            let mut log = Log::default();
            let sink = OrderedSink::new(&mut log, 200, None);
            let runner = Runner {
                keep_going: true,
                ..Runner::new(&pool, 100)
            };
            let outcome = runner.run(&[1; 6], &[&sink], |chunk| {
                chunk.push(&sink, b"a".to_vec())?;
                match chunk.place() {
                    2 => Err(stage("bad points")),
                    4 => panic!("a stage"),
                    index => Ok(index),
                }
            });
            assert_eq!(error(&outcome), None);
            assert_eq!(
                outcome.results,
                [Some(0), Some(1), None, Some(3), None, Some(5)]
            );
            let failed: Vec<usize> = outcome.failed.iter().map(|(index, _)| *index).collect();
            assert_eq!(failed, [2, 4]);
            assert!(matches!(outcome.failed[1].1, Error::Panicked { .. }));
            drop(sink);
            // The output is told what to take back.
            let lines = "0:a 0. 1:a 1. 2:a 2! 3:a 3. 4:a 4! 5:a 5.";
            assert_eq!(log.lines.join(" "), lines);

            // An error of the run ends it all the same.
            let outcome = runner.run(&[1; 6], &[], |chunk| match chunk.place() {
                1 => Err(stage("bad points")),
                3 => Err(Error::Threads(std::io::Error::other("none"))),
                5 => Err(stage("later")),
                _ => Ok(()),
            });
            assert_eq!(error(&outcome).unwrap().0, Some(3));
            assert_eq!(outcome.failed.len(), 1);
            assert_eq!(outcome.failed[0].0, 1);
        }
    });
}

/// An output that takes long to end a chunk learns of a signal meanwhile (EN-45).
#[test]
fn an_interrupt_reaches_the_end_of_a_chunk_at_an_output() {
    struct Slow<'a>(&'a OnceLock<Signal>);
    impl Commit<Vec<u8>> for Slow<'_> {
        fn piece(&mut self, _: usize, _: Vec<u8>) -> Result<(), Error> {
            Ok(())
        }
        fn end_chunk(&mut self, _: usize, _: bool) -> Result<(), Error> {
            unreachable!("the sink calls the other")
        }
        fn end_chunk_asking(
            &mut self,
            _: usize,
            _: bool,
            check: &dyn Fn() -> Result<(), Error>,
        ) -> Result<(), Error> {
            check()?;
            self.0.set(Signal::HangUp).unwrap();
            loop {
                check()?;
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
    ends(|| {
        let pool = pool(1);
        let interrupted = OnceLock::new();
        let mut slow = Slow(&interrupted);
        let sink = OrderedSink::new(&mut slow, 0, None);
        let runner = Runner {
            interrupted: &|| interrupted.get().copied(),
            ..Runner::new(&pool, 100)
        };
        let outcome = runner.run(&[1; 2], &[&sink], |_| Ok(()));
        let error = outcome.error.unwrap().error;
        assert!(matches!(error, Error::Interrupted(Signal::HangUp)));
    });
}

#[test]
fn an_interrupt_ends_the_run() {
    ends(|| {
        let pool = pool(1);
        let interrupted = OnceLock::new();
        let (answer, server) = signal();
        let mut log = Log::default();
        let sink = OrderedSink::new(&mut log, 0, None);
        let release = || answer.send(()).unwrap();
        let runner = Runner {
            most: NonZeroUsize::new(3).unwrap(),
            interrupted: &|| interrupted.get().copied(),
            release: &release,
            ..Runner::new(&pool, 100)
        };
        let started = Barrier::new(3);
        let outcome = runner.run(&[1; 9], &[&sink], |chunk| {
            started.wait();
            match chunk.place() {
                // Waits for a server, then would go on.
                0 => {
                    interrupted.set(Signal::Terminate).unwrap();
                    wait(&server);
                    chunk.compute(|| panic!("not computed any more"))
                }
                // Wait for chunk 0, which gives nothing.
                _ => chunk.push(&sink, b"x".to_vec()),
            }
        });
        let failure = outcome.error.unwrap();
        assert!(matches!(
            failure.error,
            Error::Interrupted(Signal::Terminate)
        ));
        assert_eq!(failure.error.exit_status(), 143);
        assert_eq!(stage("other").exit_status(), 1);
        assert_eq!(outcome.results, vec![None; 9]);
        assert!(outcome.failed.is_empty());
        drop(sink);
        assert_eq!(log.lines, [""; 0]);
    });
}

#[test]
fn a_call_that_would_hang_is_an_error() {
    ends(|| {
        let pool = pool(1);
        let runner = Runner::new(&pool, 10);
        let mut log = Log::default();
        let sink = OrderedSink::new(&mut log, 0, None);
        let run = |sinks: &[&dyn Ordered], in_pool: bool| {
            let outcome = runner.run(&[1, 1], sinks, |chunk| {
                let push = || chunk.push(&sink, Vec::new());
                if in_pool {
                    chunk.compute(push)?
                } else {
                    push()
                }
            });
            error(&outcome).unwrap()
        };
        let (chunk, text) = run(&[], false);
        assert_eq!(chunk, Some(0));
        assert!(text.contains("the output is none of the run"), "{text}");
        let (chunk, text) = run(&[&sink], true);
        assert_eq!(chunk, Some(0));
        assert!(text.contains("a thread of the pool would wait"), "{text}");
        let (chunk, text) = run(&[&sink], false);
        assert_eq!(chunk, None);
        assert!(text.contains("twice"), "{text}");
        let nested = pool.compute(|| runner.run(&[1], &[], |_| Ok(()))).unwrap();
        assert!(
            error(&nested)
                .unwrap()
                .1
                .contains("on a thread of the pool")
        );
        let in_order = runner.run(&[1], &[], |chunk| {
            chunk.compute(|| chunk.in_order(|| Ok(None::<()>), |_, ()| Ok(()), |_, ()| Ok(())))?
        });
        assert!(error(&in_order).is_some());
        let stopped = runner.run(&[1], &[], |_| Err::<(), _>(Error::Stopped));
        assert!(error(&stopped).unwrap().1.contains("not told to"));
    });
}

/// What happens at a step of a chunk in the stress test.
#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    Error,
    Panic,
    /// The stream fails in place of the batch, or panics.
    Stream(bool),
    /// An output refuses the piece, or panics.
    Refused(bool),
}

/// The estimate of chunk 1 waits for what chunk 0 does, on the pool and in an
/// output, and for its end; that of chunk 2 is asked for only once chunk 1 was
/// started, which one chunk at a time holds back.
#[test]
fn an_estimate_is_asked_for_while_chunks_run() {
    ends(|| {
        let pool = pool(1);
        let mut log = Log::default();
        let (ended, has_ended) = signal();
        log.then = Some(("0.".into(), Box::new(move || ended.send(()).unwrap())));
        let sink = OrderedSink::new(&mut log, 1 << 20, None);
        let runner = Runner {
            most: NonZeroUsize::MIN,
            ..Runner::new(&pool, 100)
        };
        let asked = Mutex::new(Vec::new());
        let (asked_2, is_asked_2) = signal();
        let estimate = |of: &Asked<'_>| {
            assert!(!on_pool() && !of.is_stopped());
            asked.lock().unwrap().push(of.place());
            match of.place() {
                1 => wait(&has_ended),
                2 => asked_2.send(()).unwrap(),
                _ => {}
            }
            Ok(100)
        };
        let outcome = runner.run_asking(5, estimate, &[&sink], |chunk| {
            if chunk.place() == 1 {
                wait(&is_asked_2);
                // It is known, and chunk 2 waits for its turn.
                thread::sleep(Duration::from_millis(5));
                assert_eq!(*asked.lock().unwrap(), [0, 1, 2]);
            }
            let piece = chunk.compute(|| b"x".to_vec())?;
            chunk.push(&sink, piece)?;
            Ok(chunk.place())
        });
        assert_eq!(error(&outcome), None);
        assert_eq!(outcome.results, [0, 1, 2, 3, 4].map(Some));
        assert_eq!(asked.into_inner().unwrap(), [0, 1, 2, 3, 4]);
        // Without a chunk nothing is asked.
        let none = |_: &Asked<'_>| -> Result<u64, Error> { panic!("asked") };
        let outcome = runner.run_asking(0, none, &[], |_| Ok(()));
        assert!(outcome.error.is_none() && outcome.results.is_empty());
    });
}

/// Chunk 1 fails, or not, once the estimate of chunk 2 failed.
#[test]
fn an_error_of_an_estimate_is_one_of_its_chunk() {
    ends(|| {
        let pool = pool(1);
        for (fails, panics) in [(true, false), (false, false), (false, true)] {
            let (failed, has_failed) = signal();
            let estimate = |of: &Asked<'_>| {
                if of.place() < 2 {
                    return Ok(1);
                }
                failed.send(()).unwrap();
                assert!(!panics, "no estimate");
                Err(stage("no estimate"))
            };
            let outcome = Runner::new(&pool, 9).run_asking(4, estimate, &[], |chunk| {
                if chunk.place() == 1 {
                    wait(&has_failed);
                    if fails {
                        return Err(stage("chunk 1"));
                    }
                }
                Ok(())
            });
            let (chunk, text) = error(&outcome).unwrap();
            assert_eq!(chunk, Some(if fails { 1 } else { 2 }));
            assert!(text.ends_with(if fails { "chunk 1" } else { "no estimate" }));
            assert_eq!(outcome.results[0], Some(()));
            assert_eq!(outcome.results[1].is_some(), !fails);
        }
    });
}

#[test]
fn a_run_that_keeps_going_goes_on_after_an_estimate_that_failed() {
    ends(|| {
        let pool = pool(2);
        let runner = Runner {
            keep_going: true,
            ..Runner::new(&pool, 9)
        };
        for ends in [false, true] {
            let mut log = Log::default();
            let sink = OrderedSink::new(&mut log, 1 << 20, None);
            let estimate = |of: &Asked<'_>| match of.place() {
                1 => Err(stage("no estimate")),
                2 => panic!("no estimate"),
                4 if ends => Err(Error::Run("ends it".into())),
                _ => Ok(1),
            };
            let outcome = runner.run_asking(6, estimate, &[&sink], |chunk| {
                chunk.push(&sink, b"x".to_vec())
            });
            drop(sink);
            let failed: Vec<usize> = outcome.failed.iter().map(|(chunk, _)| *chunk).collect();
            assert_eq!(failed, [1, 2]);
            let mut lines = vec!["0:x", "0.", "1!", "2!", "3:x", "3."];
            if ends {
                assert_eq!(error(&outcome).unwrap().0, Some(4));
            } else {
                assert_eq!(error(&outcome), None);
                lines.extend(["4:x", "4.", "5:x", "5."]);
            }
            assert_eq!(log.lines, lines);
        }
    });
}

/// The estimate of chunk 1 waits for the release alone, as for a remote source,
/// or asks whether to stop.
#[test]
fn a_run_that_ends_frees_the_question_for_an_estimate() {
    ends(|| {
        let pool = pool(1);
        for (interrupts, asks) in [(true, false), (true, true), (false, false), (false, true)] {
            let interrupted = OnceLock::new();
            let (released, is_released) = signal();
            let (waits, is_waiting) = signal();
            let release = || released.send(()).unwrap();
            let runner = Runner {
                interrupted: &|| interrupted.get().copied(),
                release: &release,
                ..Runner::new(&pool, 9)
            };
            let estimate = |of: &Asked<'_>| {
                if of.place() == 1 {
                    waits.send(()).unwrap();
                    if asks {
                        loop {
                            of.check()?;
                            thread::yield_now();
                        }
                    }
                    wait(&is_released);
                    return Err(stage("cancelled"));
                }
                Ok(1)
            };
            let outcome = runner.run_asking(3, estimate, &[], |_| {
                wait(&is_waiting);
                if interrupts {
                    interrupted.set(Signal::HangUp).unwrap();
                    return Ok(());
                }
                Err(stage("chunk 0"))
            });
            let failure = outcome.error.unwrap();
            if interrupts {
                assert!(matches!(failure.error, Error::Interrupted(Signal::HangUp)));
            } else {
                assert_eq!(failure.chunk, Some(0));
            }
            // Once.
            let released = is_released.lock().unwrap().try_iter().count();
            assert_eq!(released, usize::from(asks));
        }
    });
}

/// The first before its work, which waits for it, the others at the end. While
/// it is told, the estimate of the next is asked for and known.
#[test]
fn chunks_that_are_too_large_are_told() {
    ends(|| {
        let pool = pool(2);
        let estimates = [5, 11, 10, 30, 20, 1];
        for (fails, total) in [(9, Some((3, 30))), (2, None), (3, Some((2, 30)))] {
            for asks in [false, true] {
                let told = Mutex::new(Vec::new());
                let (asked, was_asked) = signal();
                let warn = |warning| {
                    if asks {
                        wait(&was_asked);
                    }
                    told.lock().unwrap().push(warning);
                };
                let runner = Runner {
                    smaller: SmallerChunks::ByChunk,
                    warn: &warn,
                    ..Runner::new(&pool, 10)
                };
                let first = [Warning::ChunkTooLarge {
                    chunk: 1,
                    estimate: 11,
                    memory: 10,
                    smaller: SmallerChunks::ByChunk,
                }];
                let work = |chunk: &Chunk<'_>| {
                    let place = chunk.place();
                    if place > 0 {
                        assert_eq!(*told.lock().unwrap(), first);
                    }
                    if place == fails {
                        return Err(stage("fails"));
                    }
                    Ok(())
                };
                let outcome = if asks {
                    let estimate = |of: &Asked<'_>| {
                        if of.place() == 2 {
                            asked.send(()).unwrap();
                        }
                        Ok(estimates[of.place()])
                    };
                    runner.run_asking(6, estimate, &[], work)
                } else {
                    runner.run(&estimates, &[], work)
                };
                let total = total.map(|(count, largest)| Warning::ChunksTooLarge {
                    count,
                    first: 1,
                    largest,
                    memory: 10,
                });
                assert_eq!(outcome.warnings, Vec::from_iter(total));
                assert_eq!(
                    error(&outcome).map(|e| e.0),
                    (fails < 6).then_some(Some(fails))
                );
                assert_eq!(*told.lock().unwrap(), first);
            }
        }
        let runner = Runner {
            warn: &|warning| panic!("{warning}"),
            ..Runner::new(&pool, 10)
        };
        let outcome = runner.run(&[10, 0], &[], |_| Ok(()));
        assert!(outcome.error.is_none() && outcome.warnings.is_empty());
    });
}

/// With hours between two looks of the thread that starts chunks, which waits
/// for each estimate.
#[test]
fn a_chunk_starts_when_its_estimate_is_known() {
    ends(|| {
        let pool = pool(1);
        let runner = Runner {
            look: Duration::from_secs(36_000),
            ..Runner::new(&pool, 1)
        };
        let estimate = |_: &Asked<'_>| {
            thread::sleep(Duration::from_millis(2));
            Ok(1)
        };
        let outcome = runner.run_asking(20, estimate, &[], |_| Ok(()));
        assert_eq!(outcome.results, [Some(()); 20]);
    });
}

/// Random runs against a model that is one loop: chunks and batches that end in
/// any order, faults of every kind, interrupts, two outputs, any memory.
fn random_runs(name: &'static str, numbers: std::ops::Range<u64>) {
    let pools = Arc::new([1, 2, 4].map(pool));
    let directory = Arc::new(Directory::new(name));
    // How often each way to end was seen: none may be missing.
    let mut seen = [0; 4];
    let count = numbers.end - numbers.start;
    for number in numbers {
        let (pools, directory) = (Arc::clone(&pools), Arc::clone(&directory));
        // The limit is for each: all of them take a minute on a busy machine, and
        // two on one that is overloaded.
        let run = move || random_run(number, &pools[number as usize % 3], &directory);
        seen[ends_named(&format!("run {number}"), run)] += 1;
    }
    // How many interrupts come before the end depends on the machine.
    assert!(seen[0] > 0, "{seen:?}");
    assert!(seen[1..].iter().all(|&seen| seen > count / 40), "{seen:?}");
    assert_eq!(directory.names(), [""; 0]);
}

#[test]
fn random_runs_equal_those_of_one_thread() {
    random_runs("stress", 0..450);
}

/// It needs no fixture: the full check runs the ignored tests of this name.
#[test]
#[ignore = "takes some seconds"]
fn large_fixtures_more_random_runs() {
    random_runs("more-stress", 450..2000);
}

fn random_run(number: u64, pool: &Pool, directory: &Directory) -> usize {
    let draws = AtomicU64::new(0);
    let draw = |below: u64| seed(number, 1, 0, draws.fetch_add(1, SeqCst)) % below;
    let keep_going = draw(2) == 0;
    // One run in two has faults, one in five an interrupt after some steps.
    let faulty = draw(2) == 0;
    let interrupt_after = if draw(5) == 0 { draw(40) } else { u64::MAX };
    let mut plan: Vec<Vec<(Fault, usize, usize)>> = (0..1 + draw(12))
        .map(|_| {
            (0..draw(6))
                .map(|_| {
                    let fault = match draw(40) {
                        0 if faulty => Fault::Error,
                        1 if faulty => Fault::Panic,
                        2 if faulty => Fault::Refused(false),
                        3 if faulty => Fault::Refused(true),
                        4 if faulty => Fault::Stream(false),
                        5 if faulty => Fault::Stream(true),
                        _ => Fault::None,
                    };
                    // The output, and how long the piece is.
                    (fault, draw(2) as usize, draw(900) as usize)
                })
                .collect()
        })
        .collect();
    if let Some(batch) = plan.last_mut().and_then(|chunk| chunk.last_mut()) {
        batch.2 = 5000;
    }
    let estimates: Vec<u64> = plan.iter().map(|_| draw(120)).collect();
    // Whether estimates are asked for, and which fail, or panic.
    let asks = draw(2) == 0;
    let unknown: Vec<Option<bool>> = plan
        .iter()
        .map(|_| (asks && faulty && draw(20) == 0).then(|| draw(2) == 0))
        .collect();

    // The model: what one thread alone writes, and how it ends.
    let mut lines = [Vec::new(), Vec::new()];
    let mut logs = [Log::default(), Log::default()];
    // The lines that are written for sure, when an error ends the run.
    let mut certain = None;
    let mut end = None;
    let mut failed = Vec::new();
    for (c, chunk) in plan.iter().enumerate() {
        let mut complete = true;
        let without = unknown[c].map(|panics| match panics {
            true => ": the estimate panics".to_string(),
            false => format!("no estimate {c}"),
        });
        let chunk = if without.is_some() { &[][..] } else { chunk };
        if let Some(text) = without {
            if keep_going {
                complete = false;
                failed.push((c, text));
            } else if end.is_none() {
                certain = Some([lines[0].len(), lines[1].len()]);
                end = Some((c, text));
            }
        }
        for (b, &(fault, output, _)) in chunk.iter().enumerate() {
            let line = format!("{c}:{b}");
            let text = match fault {
                Fault::None => {
                    lines[output].push(line);
                    continue;
                }
                Fault::Error => format!("error of {c}:{b}"),
                Fault::Panic => ": a job panics".into(),
                Fault::Stream(false) => format!("no batch {c}:{b}"),
                Fault::Stream(true) => ": the stream panics".into(),
                Fault::Refused(panics) => {
                    logs[output].fails.push((line.clone(), panics));
                    if panics {
                        ": the output panics".into()
                    } else {
                        format!("no {line}")
                    }
                }
            };
            if keep_going && !matches!(fault, Fault::Refused(_)) {
                complete = false;
                failed.push((c, text));
                break;
            }
            if end.is_none() {
                certain = Some([lines[0].len(), lines[1].len()]);
                end = Some((c, text));
            }
            if matches!(fault, Fault::Refused(_)) {
                // Nothing comes after it in this output.
                continue;
            }
            break;
        }
        for output in 0..2 {
            let line = format!("{c}{}", if complete { "." } else { "!" });
            if faulty && draw(40) == 0 {
                // The output refuses the end of the chunk.
                if end.is_none() {
                    certain = Some([lines[0].len(), lines[1].len()]);
                    end = Some((c, format!("no {line}")));
                }
                logs[output].fails.push((line, false));
            } else {
                lines[output].push(line);
            }
        }
    }
    if let Some((chunk, _)) = &end {
        failed.retain(|(c, _)| c < chunk);
    }

    let [first, second] = &mut logs;
    let sink = |log| {
        let spill = (draw(2) == 0).then(|| directory.spill(draw(3000)));
        OrderedSink::new(log, draw(4) * 900, spill)
    };
    let sinks = [sink(first), sink(second)];
    let memory = 60 + draw(200);
    let steps = AtomicU64::new(0);
    let releases = AtomicUsize::new(0);
    let running = Mutex::new(Vec::new());
    let runner = Runner {
        most: NonZeroUsize::new(1 + draw(6) as usize).unwrap(),
        keep_going,
        interrupted: &|| (steps.load(SeqCst) >= interrupt_after).then_some(Signal::Interrupt),
        release: &|| {
            releases.fetch_add(1, SeqCst);
        },
        ..Runner::new(pool, memory)
    };
    let pause = || {
        steps.fetch_add(1, SeqCst);
        match draw(8) {
            0 => thread::sleep(Duration::from_micros(draw(200))),
            1 | 2 => thread::yield_now(),
            _ => {}
        }
    };
    let work = |chunk: &Chunk<'_>| {
        let c = chunk.place();
        let estimate = estimates[c];
        {
            let mut running = running.lock().unwrap();
            running.push((c, estimate));
            let sum: u64 = running.iter().map(|(_, estimate)| estimate).sum();
            assert!(running.len() == 1 || sum <= memory);
        }
        // Whatever way it ends, before the runner frees its memory.
        struct Leaves<'a>(&'a Mutex<Vec<(usize, u64)>>, usize);
        impl Drop for Leaves<'_> {
            fn drop(&mut self) {
                self.0.lock().unwrap().retain(|&(c, _)| c != self.1);
            }
        }
        let _leaves = Leaves(&running, c);
        let mut batches = plan[c].iter().enumerate();
        chunk.in_order(
            || {
                pause();
                match batches.next() {
                    Some((b, (Fault::Stream(false), ..))) => {
                        Err(stage(format!("no batch {c}:{b}")))
                    }
                    Some((_, (Fault::Stream(true), ..))) => panic!("the stream panics"),
                    batch => Ok(batch.map(|(_, batch)| batch)),
                }
            },
            |b, &(fault, output, length)| {
                pause();
                match fault {
                    Fault::Error => Err(stage(format!("error of {c}:{b}"))),
                    Fault::Panic => panic!("a job panics"),
                    _ => Ok((output, format!("{b} {}", "z".repeat(length)))),
                }
            },
            |_, (output, text)| {
                pause();
                chunk.push(&sinks[output], text.into_bytes())
            },
        )?;
        Ok(c)
    };
    let both: [&dyn Ordered; 2] = [&sinks[0], &sinks[1]];
    let outcome = if asks {
        let mut asked = 0;
        let estimate = |of: &Asked<'_>| {
            pause();
            assert_eq!(of.place(), asked);
            asked += 1;
            match unknown[of.place()] {
                None => Ok(estimates[of.place()]),
                Some(false) => Err(stage(format!("no estimate {}", of.place()))),
                Some(true) => panic!("the estimate panics"),
            }
        };
        runner.run_asking(estimates.len(), estimate, &both, work)
    } else {
        runner.run(&estimates, &both, work)
    };
    let left = sinks.each_ref().map(|sink| (sink.spilled(), sink.held()));
    drop(sinks);

    let told = |errors: &[(usize, Error)]| -> Vec<(usize, String)> {
        let text = |(c, e): &(usize, Error)| (*c, e.to_string());
        errors.iter().map(text).collect()
    };
    let same = |a: &(usize, String), b: &(usize, String)| a.0 == b.0 && a.1.ends_with(&b.1);
    let interrupted = matches!(&outcome.error, Some(e) if matches!(e.error, Error::Interrupted(_)));
    let written = [&logs[0].lines, &logs[1].lines];
    for (written, lines) in written.iter().zip(&lines) {
        // Never out of order, doubled or with a gap.
        assert!(
            lines.starts_with(written),
            "run {number}: {written:?} {lines:?}"
        );
    }
    assert_eq!(running.into_inner().unwrap(), []);
    assert_eq!(releases.into_inner(), usize::from(outcome.error.is_some()));
    if interrupted {
        assert!(steps.into_inner() >= interrupt_after);
        return 0;
    }
    let found = told(&outcome.failed);
    assert_eq!(
        found.len(),
        failed.len(),
        "run {number}: {found:?} {failed:?}"
    );
    assert!(found.iter().zip(&failed).all(|(a, b)| same(a, b)));
    match (error(&outcome), end) {
        (None, None) => {
            assert_eq!(written, [&lines[0], &lines[1]], "run {number}");
            assert_eq!(left, [(false, 0); 2], "run {number}");
            for (c, result) in outcome.results.iter().enumerate() {
                let ok = failed.iter().all(|(f, _)| *f != c);
                assert_eq!(*result, ok.then_some(c));
            }
            if failed.is_empty() { 1 } else { 2 }
        }
        (Some((chunk, text)), Some(expected)) => {
            let text = (chunk.unwrap(), text);
            assert!(
                same(&text, &expected),
                "run {number}: {text:?} {expected:?}"
            );
            for (written, certain) in written.iter().zip(certain.unwrap()) {
                assert!(written.len() >= certain, "run {number}: {written:?}");
            }
            3
        }
        (found, expected) => panic!("run {number}: {found:?} {expected:?}"),
    }
}

/// What chunk 0 shows is counted for chunk 1, which waits for it, and for no
/// chunk before.
#[test]
fn an_estimate_is_revised_until_its_chunk_starts() {
    ends(|| {
        let pool = pool(2);
        let found = Mutex::new(0);
        let largest = Mutex::new(Vec::new());
        let revise = |place: usize, known: u64| {
            assert!(place != 3, "no estimate");
            known
                + if place == 1 {
                    *found.lock().unwrap()
                } else {
                    0
                }
        };
        let warn = |warning| largest.lock().unwrap().push(warning);
        let runner = Runner {
            revise: &revise,
            warn: &warn,
            ..Runner::new(&pool, 10)
        };
        let outcome = runner.run(&[8, 4, 4, 4], &[], |chunk| {
            if chunk.place() == 0 {
                *found.lock().unwrap() = 20;
            }
            Ok(())
        });
        assert_eq!(error(&outcome), None);
        // Told once, with what it was let in with.
        let told = Warning::ChunkTooLarge {
            chunk: 1,
            estimate: 24,
            memory: 10,
            smaller: SmallerChunks::None,
        };
        assert_eq!(largest.into_inner().unwrap(), [told]);
    });
}

/// EN-24: chunk 0 grows before chunk 1 is asked for, which then waits for its end. Which
/// chunk may start is asked again and again: a second time only when it was held back.
#[test]
fn a_chunk_that_needs_more_keeps_others_from_starting() {
    ends(|| {
        let pool = pool(2);
        // Up to a number, or by one more: 10 bytes are there, and chunk 1 takes 3.
        for (grows, to) in [(false, 7), (true, 8), (false, 4), (true, 5)] {
            let is_by_more = to < 7;
            let (grown, has_grown) = signal();
            let (seen, was_seen) = channel();
            let was_seen = Mutex::new(was_seen);
            let ended = AtomicBool::new(false);
            let looks = AtomicUsize::new(0);
            let estimate = |of: &Asked<'_>| {
                if of.place() == 1 {
                    wait(&has_grown);
                }
                Ok(3)
            };
            let revise = |place: usize, known: u64| {
                if place == 1 && looks.fetch_add(1, Ordering::SeqCst) == 1 {
                    seen.send(false).unwrap();
                }
                known
            };
            let runner = Runner {
                revise: &revise,
                ..Runner::new(&pool, 10)
            };
            let outcome = runner.run_asking(2, estimate, &[], |chunk| {
                if chunk.place() == 1 {
                    let is_ended = ended.load(Ordering::SeqCst);
                    if !is_ended {
                        seen.send(true).unwrap();
                    }
                    return Ok(is_ended);
                }
                assert_eq!(chunk.counted(), 3);
                if is_by_more {
                    chunk.needs_more(to);
                    assert_eq!(chunk.counted(), 3 + to);
                } else {
                    chunk.needs(to);
                    // Never less than before.
                    chunk.needs(1);
                    assert_eq!(chunk.counted(), to);
                }
                grown.send(()).unwrap();
                // That chunk 1 was held back, or that it runs.
                let runs = was_seen.lock().unwrap().recv().unwrap();
                assert_eq!(runs, !grows);
                ended.store(true, Ordering::SeqCst);
                Ok(false)
            });
            assert_eq!(error(&outcome), None);
            assert_eq!(outcome.results, [Some(false), Some(grows)]);
        }
    });
}
