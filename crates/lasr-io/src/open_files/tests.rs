//! The files that share a few descriptors: which is closed, who waits, and
//! what becomes of a file that changes while it is closed.

use std::sync::atomic::AtomicBool;
use std::sync::mpsc::RecvTimeoutError;
use std::thread;
use std::time::Duration;

use super::*;
use crate::scratch::fresh_dir;
use crate::source::{ByteSource, LocalFile};

/// A number of descriptors for one test.
fn files_of(most: usize) -> &'static OpenFiles {
    Box::leak(Box::new(OpenFiles::new(most)))
}

/// `count` files of 100 bytes in a directory of their own, every byte that of
/// the number of its file.
fn made(count: u8) -> (PathBuf, Vec<PathBuf>) {
    let dir = fresh_dir(std::env::temp_dir(), "open-files");
    let paths = (0..count).map(|i| dir.join(format!("{i}")));
    let paths: Vec<_> = paths.collect();
    for (i, path) in paths.iter().enumerate() {
        std::fs::write(path, [i as u8; 100]).unwrap();
    }
    (dir, paths)
}

fn opened(files: &'static OpenFiles, paths: &[PathBuf]) -> Vec<SharedFile> {
    let open = |path: &PathBuf| SharedFile::open(files, path).unwrap();
    paths.iter().map(open).collect()
}

/// Which are open now.
fn which(files: &[SharedFile]) -> Vec<bool> {
    let is_open = |file: &SharedFile| file.slot.file.read().unwrap().is_some();
    files.iter().map(is_open).collect()
}

/// The places held, checked against the files that are open while nobody reads.
fn at_rest(files: &OpenFiles) -> usize {
    let state = lock(&files.state);
    assert_eq!(state.places, state.open.len());
    assert_eq!(state.next, state.serving);
    assert_eq!(files.queued.load(Ordering::SeqCst), 0);
    state.places
}

/// Ends the process when `test` takes a minute: a read that waits for ever would
/// keep the program, which joins its threads, from ending.
fn within_a_minute(test: impl FnOnce()) {
    let (done, waits) = std::sync::mpsc::channel::<()>();
    let watch = thread::spawn(move || {
        if waits.recv_timeout(Duration::from_secs(60)) == Err(RecvTimeoutError::Timeout) {
            eprintln!("a read of open_files::tests waits for ever");
            std::process::exit(1);
        }
    });
    test();
    drop(done);
    watch.join().unwrap();
}

/// Waits until `count` threads are queued.
fn until_queued(files: &OpenFiles, count: usize) {
    while files.queued.load(Ordering::SeqCst) != count {
        thread::yield_now();
    }
}

fn no_descriptor() -> io::Error {
    io::Error::from_raw_os_error(if cfg!(windows) { 4 } else { 24 })
}

#[test]
fn the_file_read_longest_ago_is_closed() {
    let (dir, paths) = made(5);
    let files = files_of(3);
    let mut all = opened(files, &paths[..3]);
    assert_eq!(which(&all), [true; 3]);
    drop(all[0].reading().unwrap());
    all.extend(opened(files, &paths[3..4]));
    assert_eq!(which(&all), [true, false, true, true]);
    all.extend(opened(files, &paths[4..]));
    assert_eq!(which(&all), [true, false, false, true, true]);
    // Opened again, in the place of the one that is the oldest now.
    drop(all[1].reading().unwrap());
    assert_eq!(which(&all), [false, true, false, true, true]);
    assert_eq!(at_rest(files), 3);
    // One that is closed has no place to give back, one that is open has.
    all.remove(0);
    assert_eq!(at_rest(files), 3);
    all.remove(0);
    assert_eq!(at_rest(files), 2);
    drop(all);
    assert_eq!(at_rest(files), 0);
    std::fs::remove_dir_all(dir).unwrap();
}

/// With every descriptor in use a read waits, and whoever comes after it waits
/// behind it, also to read a file that is open: else the first might wait for
/// ever. They go on when one read ends, whichever it is.
#[test]
fn a_read_beyond_the_descriptors_waits_for_one() {
    within_a_minute(|| {
        let (dir, paths) = made(3);
        for ends in [0, 1] {
            let files = files_of(2);
            let all = opened(files, &paths);
            let mut held = [Some(all[0].reading().unwrap()), None];
            held[1] = Some(all[1].reading().unwrap());
            let (first, second) = (AtomicBool::new(false), AtomicBool::new(false));
            thread::scope(|scope| {
                scope.spawn(|| {
                    drop(all[2].reading().unwrap());
                    first.store(true, Ordering::SeqCst);
                });
                until_queued(files, 1);
                let other = 1 - ends;
                scope.spawn(|| {
                    drop(all[1 - ends].reading().unwrap());
                    second.store(true, Ordering::SeqCst);
                });
                until_queued(files, 2);
                assert!(!first.load(Ordering::SeqCst) && !second.load(Ordering::SeqCst));
                held[ends] = None;
                // Both, while the other read goes on.
                until_queued(files, 0);
                while !(first.load(Ordering::SeqCst) && second.load(Ordering::SeqCst)) {
                    thread::yield_now();
                }
                assert!(held[other].is_some());
            });
            drop(held);
            assert_eq!(at_rest(files), 2);
            drop(all);
        }
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// Four times as many threads as descriptors, over more files still: each gets
/// the bytes of its file, no more are ever held than may be, and none is left
/// waiting.
#[test]
fn many_threads_share_few_descriptors() {
    within_a_minute(|| {
        let (dir, paths) = made(20);
        for most in [1, 4] {
            let files = files_of(most);
            let open = |path| LocalFile::open_among(files, path).unwrap();
            let all: Vec<_> = paths.iter().map(open).collect();
            thread::scope(|scope| {
                for t in 0..16_usize {
                    let all = &all;
                    scope.spawn(move || {
                        for i in 0..200 {
                            // Some files are read by many, others by few.
                            let index = (t * 7 + i * i) % 20;
                            let bytes = all[index].read(10..60).unwrap();
                            assert_eq!(bytes, [index as u8; 50]);
                            assert!(lock(&files.state).places <= most);
                        }
                    });
                }
            });
            assert_eq!(at_rest(files), most);
            drop(all);
            assert_eq!(at_rest(files), 0);
        }
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// The system gives fewer descriptors than are counted on: the idle ones are
/// closed one after the other, and the file is opened again after each.
#[test]
fn idle_files_are_closed_when_the_system_has_no_descriptor() {
    let (dir, paths) = made(5);
    let files = files_of(10);
    let all = opened(files, &paths[..4]);
    let slot = |file: &SharedFile| Arc::clone(&file.slot);
    let last = SharedFile::open(files, &paths[4]).unwrap();
    // As if it had been closed.
    let place = {
        let mut state = lock(&files.state);
        let index = state.open.len() - 1;
        state.open.swap_remove(index);
        Place(files)
    };
    *last.slot.file.write().unwrap() = None;
    drop(place);
    let fails = std::cell::Cell::new(3);
    let open = || match fails.get() {
        0 => File::open(&paths[4]),
        n => {
            fails.set(n - 1);
            Err(no_descriptor())
        }
    };
    // The first failure closes nothing: it queues, and tries again.
    drop(files.open_into(&slot(&last), open).unwrap());
    assert_eq!(which(&all), [false, false, true, true]);
    assert_eq!(at_rest(files), 3);
    // Nothing helps: everything is closed, and the error is that of the system.
    let none = opened(files, &paths[..1]);
    let slot = slot(&none[0]);
    drop(none);
    let error = files.open_into(&slot, || Err(no_descriptor())).err();
    assert!(none_left(&error.unwrap()));
    assert_eq!(which(&all), [false; 4]);
    assert_eq!(at_rest(files), 0);
    // Any other error closes nothing.
    drop(all[0].reading().unwrap());
    let error = files.open_into(&slot, || Err(io::ErrorKind::TimedOut.into()));
    assert_eq!(error.err().unwrap().kind(), io::ErrorKind::TimedOut);
    assert_eq!(at_rest(files), 1);
    drop((all, last));
    std::fs::remove_dir_all(dir).unwrap();
}

/// The descriptors that the system lacks are those of reads in progress: the
/// read waits for one of them and does not fail.
#[test]
fn a_read_does_not_fail_because_others_read() {
    within_a_minute(|| {
        let (dir, paths) = made(2);
        let files = files_of(10);
        let all = opened(files, &paths[..1]);
        let other = opened(files, &paths[1..]).remove(0).slot.clone();
        let reading = all[0].reading().unwrap();
        let busy = AtomicBool::new(true);
        thread::scope(|scope| {
            let opening = scope.spawn(|| {
                let open = || {
                    if which_is_open(&all[0]) {
                        return Err(no_descriptor());
                    }
                    assert!(!busy.load(Ordering::SeqCst));
                    File::open(&paths[1])
                };
                files.open_into(&other, open).map(drop)
            });
            until_queued(files, 1);
            thread::sleep(Duration::from_millis(5));
            assert!(!opening.is_finished());
            busy.store(false, Ordering::SeqCst);
            drop(reading);
            opening.join().unwrap().unwrap();
        });
        assert_eq!(which(&all), [false]);
        // The slot of a file that is gone, and would stay open.
        *other.file.write().unwrap() = None;
        std::fs::remove_dir_all(dir).unwrap();
    });
}

fn which_is_open(file: &SharedFile) -> bool {
    lock(&file.files.state)
        .open
        .iter()
        .any(|slot| Arc::ptr_eq(slot, &file.slot))
}

/// What may happen to a file while it is closed, and what the next read says.
/// The error is of the run: the file was there (IO-1, IO-17).
#[test]
fn a_file_that_changed_while_it_was_closed() {
    type Change = fn(&Path);
    fn time(path: &Path) -> SystemTime {
        std::fs::metadata(path).unwrap().modified().unwrap()
    }
    let changes: [(&str, Option<&str>, Change); 7] = [
        ("nothing", None, |_| {}),
        ("deleted", Some("no longer there"), |path| {
            std::fs::remove_file(path).unwrap();
        }),
        ("cut", Some("100 bytes long and is now 40"), |path| {
            let file = std::fs::OpenOptions::new().write(true).open(path);
            file.unwrap().set_len(40).unwrap();
        }),
        ("added to", Some("100 bytes long and is now 101"), |path| {
            use std::io::Write;
            let file = std::fs::OpenOptions::new().append(true).open(path);
            file.unwrap().write_all(b"x").unwrap();
        }),
        ("written to", Some("it was written to"), |path| {
            // A moment later, whatever the clock of the file system.
            let later = time(path) + Duration::from_secs(10);
            let file = std::fs::OpenOptions::new().write(true).open(path);
            let mut file = file.unwrap();
            std::io::Write::write_all(&mut file, b"y").unwrap();
            file.set_modified(later).unwrap();
        }),
        ("a directory", Some("another file"), |path| {
            std::fs::remove_file(path).unwrap();
            std::fs::create_dir(path).unwrap();
        }),
        ("renamed and back", None, |path| {
            let aside = path.with_extension("aside");
            std::fs::rename(path, &aside).unwrap();
            std::fs::rename(&aside, path).unwrap();
        }),
    ];
    for (name, says, change) in changes {
        let (dir, paths) = made(2);
        let files = files_of(1);
        let file = LocalFile::open_among(files, &paths[1]).unwrap();
        assert_eq!(file.read(0..100).unwrap(), [1; 100]);
        let other = LocalFile::open_among(files, &paths[0]).unwrap();
        change(&paths[1]);
        match says {
            None => assert_eq!(file.read(0..100).unwrap(), [1; 100], "{name}"),
            // As long as it is so, not once.
            Some(says) => {
                for _ in 0..2 {
                    let error = file.read(20..30).unwrap_err();
                    let text = error.to_string();
                    assert!(
                        text.contains("the file changed while it was read"),
                        "{text}"
                    );
                    assert!(text.contains(says), "{name}: {text}");
                    assert!(text.contains("bytes 20-29"), "{text}");
                    assert!(error.concerns_run() && !error.is_not_found(), "{text}");
                }
                // Its place was given back.
                assert!(at_rest(files) <= 1);
            }
        }
        drop((file, other));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// Another file of the same length and time in its place, by a rename, and a
/// named pipe, whose opening would wait for ever.
#[cfg(unix)]
#[test]
fn another_file_in_the_place_of_a_closed_one() {
    within_a_minute(|| {
        for pipe in [false, true] {
            let (dir, paths) = made(3);
            let files = files_of(1);
            let all = opened(files, &paths[..2]);
            assert_eq!(which(&all), [false, true]);
            if pipe {
                std::fs::remove_file(&paths[0]).unwrap();
                let made = std::process::Command::new("mkfifo").arg(&paths[0]).status();
                assert!(made.unwrap().success());
            } else {
                let time = std::fs::metadata(&paths[0]).unwrap().modified().unwrap();
                File::open(&paths[2]).unwrap().set_modified(time).unwrap();
                std::fs::rename(&paths[2], &paths[0]).unwrap();
            }
            let error = all[0].reading().err().unwrap().to_string();
            assert!(error.contains("another file is in its place"), "{error}");
            std::fs::remove_dir_all(dir).unwrap();
        }
    });
}

/// One that stayed open is read as before: nothing is asked of the system but
/// the bytes.
#[cfg(unix)]
#[test]
fn a_file_that_stays_open_may_be_deleted() {
    let (dir, paths) = made(1);
    let file = LocalFile::open_among(files_of(1), &paths[0]).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(file.read(0..100).unwrap(), [0; 100]);
}

/// The directory of the process may change before the file is opened again.
#[test]
fn a_relative_path_is_kept_absolute() {
    let file = SharedFile::open(files_of(1), Path::new("Cargo.toml")).unwrap();
    assert!(file.path.is_absolute(), "{:?}", file.path);
}
