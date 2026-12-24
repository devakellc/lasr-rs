use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::Duration;

use rayon::prelude::*;

use super::*;

/// A directory of a test, removed at its end.
pub(super) struct Directory(pub PathBuf);

impl Directory {
    pub fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("lasr-run-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.0).unwrap();
        entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Fails a test that hangs, where it would keep the machine for hours. The
/// limit is far above what any takes.
fn ends<T: Send + 'static>(test: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, receiver) = channel();
    let thread = thread::spawn(move || {
        let _ = sender.send(test());
    });
    match receiver.recv_timeout(Duration::from_secs(120)) {
        Ok(value) => value,
        Err(mpsc::RecvTimeoutError::Timeout) => panic!("the test hangs"),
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
}

impl Log {
    fn say(&mut self, line: String) -> Result<(), Error> {
        match self.fails.iter().find(|(at, _)| *at == line) {
            Some((_, true)) => panic!("the output panics"),
            Some(_) => Err(stage(format!("no {line}"))),
            None => {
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
        let spill = Spill::create(&directory.0, 300).unwrap();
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
            let index = chunk.index();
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
        let mut started = started.into_inner().unwrap();
        // Two that start together reach the list in any order.
        for group in groups {
            let first = group[0];
            started[first..first + group.len()].sort_unstable();
        }
        assert_eq!(started, [0, 1, 2, 3, 4, 5, 6]);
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
            thread::yield_now();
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

/// The system gives no more threads than two: the run goes on with those, and
/// ends when it gives none.
#[test]
fn a_run_goes_on_with_the_threads_it_gets() {
    ends(|| {
        let pool = pool(1);
        let shared = Shared {
            id: 0,
            pool: &pool,
            sinks: &[],
            seed: 0,
            keep_going: false,
            stop: Stop::new(),
            running: Mutex::new(BTreeMap::new()),
            changed: Condvar::new(),
        };
        let none = || Err(std::io::Error::other("no thread left"));
        let started = Mutex::new(Vec::new());
        let threads = AtomicUsize::new(0);
        let runner = Runner {
            most: NonZeroUsize::new(5).unwrap(),
            ..Runner::new(&pool, 100)
        };
        thread::scope(|scope| {
            runner.start(&shared, &[1; 9], &mut Peak::start(), |index| {
                if threads.load(SeqCst) == 2 {
                    return none();
                }
                threads.fetch_add(1, SeqCst);
                started.lock().unwrap().push(index);
                let (shared, threads) = (&shared, &threads);
                scope.spawn(move || {
                    // Free before the runner knows of it.
                    let _ended = Ended { shared, index };
                    threads.fetch_sub(1, SeqCst);
                });
                Ok(())
            });
        });
        assert!(!shared.stop.is_set());
        assert_eq!(started.into_inner().unwrap(), (0..9).collect::<Vec<_>>());
        runner.start(&shared, &[1; 9], &mut Peak::start(), |_| none());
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
        for (memory, spill, in_file) in [(1 << 20, None, false), (3000, Some(1 << 20), true)] {
            let pool = pool(2);
            let directory = Directory::new("wait");
            let spill = spill.map(|most| Spill::create(&directory.0, most).unwrap());
            let mut log = Log::default();
            let sink = OrderedSink::new(&mut log, memory, spill);
            let (given, all_given) = signal();
            let spilled = AtomicBool::new(false);
            let outcome = Runner::new(&pool, 2).run(&[1, 1], &[&sink], |chunk| {
                if chunk.index() == 0 {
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
            Some(Spill::create(&directory.0, 5).unwrap()),
            Some(Spill::unwritable(&directory.0)),
        ];
        for spill in spills {
            let pool = pool(1);
            let mut log = Log::default();
            let sink = OrderedSink::new(&mut log, 0, spill);
            let (ready, both_ready) = signal();
            let ended = AtomicUsize::new(0);
            let outcome = Runner {
                most: NonZeroUsize::new(3).unwrap(),
                ..Runner::new(&pool, 3)
            }
            .run(&[1; 3], &[&sink], |chunk| {
                let index = chunk.index();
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
                    chunk.push(&sink, format!("{piece} long enough").into_bytes())?;
                    ended.fetch_add(1, SeqCst);
                }
                Ok(())
            });
            assert_eq!(error(&outcome), None);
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
                if chunk.index() < 4 {
                    started.wait();
                }
                match chunk.index() {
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
            let outcome = runner.run(&[1; 9], &[&sink], |chunk| match chunk.index() {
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
            let start = "internal error, a defect of lasr-rs to be reported: a panic at ";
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
                match chunk.index() {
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
            let outcome = runner.run(&[1; 6], &[], |chunk| match chunk.index() {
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

#[test]
fn an_interrupt_ends_the_run() {
    ends(|| {
        let pool = pool(1);
        let interrupted = AtomicBool::new(false);
        let (answer, server) = signal();
        let mut log = Log::default();
        let sink = OrderedSink::new(&mut log, 0, None);
        let release = || answer.send(()).unwrap();
        let runner = Runner {
            most: NonZeroUsize::new(3).unwrap(),
            interrupted: &|| interrupted.load(SeqCst),
            release: &release,
            ..Runner::new(&pool, 100)
        };
        let started = Barrier::new(3);
        let outcome = runner.run(&[1; 9], &[&sink], |chunk| {
            started.wait();
            match chunk.index() {
                // Waits for a server, then would go on.
                0 => {
                    interrupted.store(true, SeqCst);
                    wait(&server);
                    chunk.compute(|| panic!("not computed any more"))
                }
                // Wait for chunk 0, which gives nothing.
                _ => chunk.push(&sink, b"x".to_vec()),
            }
        });
        let failure = outcome.error.unwrap();
        assert!(matches!(failure.error, Error::Interrupted));
        assert_eq!(failure.error.exit_status(), 130);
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
    /// An output refuses the piece, or panics.
    Refused(bool),
}

/// Random runs against a model that is one loop: chunks and batches that end in
/// any order, faults of every kind, interrupts, two outputs, any memory.
#[test]
fn random_runs_equal_those_of_one_thread() {
    ends(|| {
        let pools = Arc::new([1, 2, 4].map(pool));
        let directory = Directory::new("stress");
        // How often each way to end was seen: none may be missing.
        let mut seen = [0; 4];
        for number in 0..900 {
            let way = random_run(number, &pools[number as usize % 3], &directory);
            seen[way] += 1;
        }
        // How many interrupts come before the end depends on the machine.
        assert!(seen[0] > 0, "{seen:?}");
        assert!(seen[1..].iter().all(|&count| count > 30), "{seen:?}");
        assert_eq!(directory.names(), [""; 0]);
    });
}

fn random_run(number: u64, pool: &Pool, directory: &Directory) -> usize {
    let draws = AtomicU64::new(0);
    let draw = |below: u64| seed(number, 1, draws.fetch_add(1, SeqCst)) % below;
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

    // The model: what one thread alone writes, and how it ends.
    let mut lines = [Vec::new(), Vec::new()];
    let mut logs = [Log::default(), Log::default()];
    // The lines that are written for sure, when an error ends the run.
    let mut certain = None;
    let mut end = None;
    let mut failed = Vec::new();
    for (c, chunk) in plan.iter().enumerate() {
        let mut complete = true;
        for (b, &(fault, output, _)) in chunk.iter().enumerate() {
            let line = format!("{c}:{b}");
            let text = match fault {
                Fault::None => {
                    lines[output].push(line);
                    continue;
                }
                Fault::Error => format!("error of {c}:{b}"),
                Fault::Panic => ": a job panics".into(),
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
        let spill = (draw(2) == 0).then(|| Spill::create(&directory.0, draw(3000)).unwrap());
        OrderedSink::new(log, draw(4) * 700, spill)
    };
    let sinks = [sink(first), sink(second)];
    let memory = 60 + draw(200);
    let steps = AtomicU64::new(0);
    let releases = AtomicUsize::new(0);
    let running = Mutex::new(Vec::new());
    let runner = Runner {
        most: NonZeroUsize::new(1 + draw(6) as usize).unwrap(),
        keep_going,
        interrupted: &|| steps.load(SeqCst) >= interrupt_after,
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
    let outcome = runner.run(&estimates, &[&sinks[0], &sinks[1]], |chunk| {
        let c = chunk.index();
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
        let mut batches = plan[c].iter();
        chunk.in_order(
            || {
                pause();
                Ok(batches.next())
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
    });
    let left = sinks.each_ref().map(OrderedSink::spilled);
    drop(sinks);

    let told = |errors: &[(usize, Error)]| -> Vec<(usize, String)> {
        let text = |(c, e): &(usize, Error)| (*c, e.to_string());
        errors.iter().map(text).collect()
    };
    let same = |a: &(usize, String), b: &(usize, String)| a.0 == b.0 && a.1.ends_with(&b.1);
    let interrupted = matches!(&outcome.error, Some(e) if matches!(e.error, Error::Interrupted));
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
            assert_eq!(left, [false; 2], "run {number}");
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
