//! The files that share a few descriptors: which is closed, who waits, and
//! what becomes of a file that changes while it is closed.

use std::cell::Cell;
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
    let open = |path: &PathBuf| SharedFile::open(files, &LocalPath::from(path)).unwrap();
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
    assert_eq!(state.waiting.len(), 0);
    assert_eq!(files.queued.load(Ordering::SeqCst), 0);
    state.places
}

/// Ends the process when `test` takes a minute: a read that waits for ever would
/// keep the program, which joins its threads, from ending.
fn within_a_minute(test: impl FnOnce()) {
    let (done, waits) = std::sync::mpsc::channel::<()>();
    let watch = thread::spawn(move || {
        if waits.recv_timeout(Duration::from_secs(60)) == Err(RecvTimeoutError::Timeout) {
            // Not with `eprintln!`, which the harness keeps for the end of a
            // test, and this one has none.
            let said = b"\nopen_files::tests: a read waits for ever\n";
            let _ = std::io::Write::write_all(&mut io::stderr(), said);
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

/// The system gives fewer descriptors than are counted on: for each refusal an
/// idle file is closed and the file tried again, and as many as the system gave
/// are the most from then on.
#[test]
fn idle_files_are_closed_when_the_system_has_no_descriptor() {
    let (dir, paths) = made(6);
    let files = files_of(10);
    let mut all = opened(files, &paths[..5]);
    let slot = closed_slot(files, &paths[5]);
    let fails = Cell::new(3);
    let open = || match fails.get() {
        0 => File::open(&paths[5]),
        n => {
            fails.set(n - 1);
            Err(no_descriptor())
        }
    };
    drop(files.open_into(&slot, open).unwrap());
    assert_eq!(which(&all), [false, false, false, true, true]);
    assert_eq!(at_rest(files), 3);
    assert_eq!(lock(&files.state).most, 3);
    // Nobody is refused any more: the next takes the place of another.
    drop(all[0].reading().unwrap());
    assert_eq!(which(&all), [true, false, false, false, true]);
    // Also when places were given back while the system was asked: it is not
    // taken to give fewer for that.
    let place = files.place();
    drop(all.remove(0));
    assert_eq!(lock(&files.state).places, 2);
    assert!(place.refused());
    assert_eq!(lock(&files.state).places, 1);
    assert_eq!(lock(&files.state).most, 2);
    // Nothing helps: everything is closed, and the error is that of the system.
    let slot = closed_slot(files, &paths[5]);
    let error = files.open_into(&slot, || Err(no_descriptor())).err();
    assert!(none_left(&error.unwrap()));
    assert_eq!(which(&all), [false; 4]);
    assert_eq!(at_rest(files), 0);
    // One at a time is left, and any other error closes nothing.
    drop(all[0].reading().unwrap());
    let error = files.open_into(&slot, || Err(io::ErrorKind::TimedOut.into()));
    assert_eq!(error.err().unwrap().kind(), io::ErrorKind::TimedOut);
    assert_eq!(at_rest(files), 0);
    drop(all[1].reading().unwrap());
    assert_eq!(at_rest(files), 1);
    drop(all);
    std::fs::remove_dir_all(dir).unwrap();
}

/// By the numbers of the system.
#[test]
fn no_descriptor_is_left() {
    let codes: &[i32] = if cfg!(windows) { &[4] } else { &[23, 24] };
    for code in codes {
        assert!(none_left(&io::Error::from_raw_os_error(*code)), "{code}");
    }
    assert!(!none_left(&io::Error::from_raw_os_error(2)));
    assert!(!none_left(&io::ErrorKind::TimedOut.into()));
}

/// The number that IO-5 gives, which leaves 160 of the 256 of macOS.
#[test]
fn the_most_files_are_those_of_the_specification() {
    assert_eq!(MAX_OPEN_FILES, 96);
    assert_eq!(lock(&OpenFiles::new(MAX_OPEN_FILES).state).most, 96);
}

/// The slot of a file that is closed.
fn closed_slot(files: &'static OpenFiles, path: &Path) -> Arc<Slot> {
    Arc::clone(&opened(files, &[path.to_path_buf()])[0].slot)
}

/// A read waits, and the place that it needs comes back from a file that could
/// not be opened, or for which the system had no descriptor, and from one that is
/// dropped: no read ends that would tell it.
#[test]
fn a_place_that_is_given_back_goes_to_who_waits() {
    within_a_minute(|| {
        let (dir, paths) = made(2);
        type Failure = fn() -> io::Error;
        let failures: [Option<Failure>; 3] = [
            None,
            Some(|| io::ErrorKind::TimedOut.into()),
            Some(no_descriptor),
        ];
        for failure in failures {
            let files = files_of(1);
            let waits = opened(files, &paths[..1]).remove(0);
            let other = SharedFile::open(files, &LocalPath::from(&paths[1])).unwrap();
            let slot = Arc::clone(&other.slot);
            let (started, starts) = std::sync::mpsc::channel();
            let (go, goes) = std::sync::mpsc::channel::<()>();
            thread::scope(|scope| {
                let Some(failure) = failure else {
                    // The file is being closed for as long as this is held.
                    let held = slot.file.read().unwrap();
                    scope.spawn(move || drop(other));
                    while !lock(&files.state).open.is_empty() {
                        thread::yield_now();
                    }
                    scope.spawn(|| drop(waits.reading().unwrap()));
                    until_queued(files, 1);
                    drop(held);
                    return;
                };
                {
                    drop(other);
                    let slot = &slot;
                    scope.spawn(move || {
                        let failed = files.open_into(slot, || {
                            started.send(()).unwrap();
                            goes.recv().unwrap();
                            Err(failure())
                        });
                        assert!(failed.is_err());
                    });
                    starts.recv().unwrap();
                    scope.spawn(|| drop(waits.reading().unwrap()));
                    until_queued(files, 1);
                    go.send(()).unwrap();
                }
            });
            assert_eq!(at_rest(files), 1);
        }
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// A file whose opening hangs, as on a network mount that went away, keeps its
/// place and stops no other file: neither those that are open nor those that
/// are to be opened.
#[test]
fn an_opening_that_hangs_stops_nobody_else() {
    within_a_minute(|| {
        let (dir, paths) = made(5);
        let files = files_of(2);
        let all = opened(files, &paths[..4]);
        let hangs = closed_slot(files, &paths[4]);
        let (started, starts) = std::sync::mpsc::channel();
        let (go, goes) = std::sync::mpsc::channel::<()>();
        thread::scope(|scope| {
            // Both places are in use, so that the opening had to wait first.
            let mut held = vec![all[2].reading().unwrap(), all[3].reading().unwrap()];
            let (path, hangs) = (&paths[4], &hangs);
            let hanging = scope.spawn(move || {
                let open = || {
                    started.send(()).unwrap();
                    goes.recv().unwrap();
                    File::open(path)
                };
                drop(files.open_into(hangs, open).unwrap());
            });
            until_queued(files, 1);
            held.pop();
            starts.recv().unwrap();
            drop(held);
            for file in all.iter().chain(&all) {
                drop(file.reading().unwrap());
            }
            assert!(!hanging.is_finished());
            go.send(()).unwrap();
        });
        assert_eq!(at_rest(files), 2);
        drop(all);
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// Whoever comes to open a file while others wait goes behind them, also when a
/// place is free at that moment: the one that waits may not have seen it yet.
#[test]
fn who_comes_to_open_goes_behind_those_that_wait() {
    within_a_minute(|| {
        let (dir, paths) = made(1);
        let files = files_of(1);
        let slot = closed_slot(files, &paths[0]);
        // One that waits and never looks.
        lock(&files.state).waiting.push_back(Arc::default());
        files.queued.fetch_add(1, Ordering::SeqCst);
        thread::scope(|scope| {
            scope.spawn(|| drop(files.open_into(&slot, || File::open(&paths[0])).unwrap()));
            until_queued(files, 2);
            let mut state = lock(&files.state);
            assert_eq!(state.places, 0);
            state.waiting.pop_front();
            files.queued.fetch_sub(1, Ordering::SeqCst);
            state.tell();
        });
        assert_eq!(at_rest(files), 1);
        std::fs::remove_dir_all(dir).unwrap();
    });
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

/// What may happen to a file, and what the next read says when the file was
/// closed and when it was not: the same, but for one that was deleted. The error
/// is of the run: the file was there (IO-1, IO-17).
#[test]
fn a_file_that_changed_is_an_error_whether_it_was_open_or_not() {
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
    let cases = changes.iter().flat_map(|c| [(c, false), (c, true)]);
    for (&(name, says, change), stays_open) in cases {
        let says = match name {
            // Windows keeps the name of a deleted file until it is closed. Every
            // change closes the file that it writes to: only then is Windows
            // sure to tell of it.
            "a directory" if stays_open => continue,
            "deleted" if stays_open && cfg!(windows) => continue,
            "deleted" if stays_open => None,
            _ => says,
        };
        let (dir, paths) = made(2);
        let files = files_of(if stays_open { 2 } else { 1 });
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
                assert!(at_rest(files) <= if stays_open { 2 } else { 1 });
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

/// One that stayed open is read to its end when it was deleted, and when another
/// took its name.
#[cfg(unix)]
#[test]
fn a_file_that_stays_open_may_lose_its_name() {
    let (dir, paths) = made(2);
    let file = LocalFile::open_among(files_of(1), &paths[0]).unwrap();
    std::fs::rename(&paths[1], &paths[0]).unwrap();
    assert_eq!(file.read(0..100).unwrap(), [0; 100]);
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(file.read(0..100).unwrap(), [0; 100]);
}

/// What becomes of a file between the look at it and its opening: it is looked
/// at again, and one that is gone by then is told as one that was gone before.
#[test]
fn a_file_that_changes_while_it_is_opened_again() {
    let (dir, paths) = made(3);
    let all = opened(files_of(1), &paths);
    // The first two are closed, so that Windows lets go of a name at once.
    assert_eq!(which(&all), [false, false, true]);
    let longer = || std::fs::write(&paths[0], [0; 101]).unwrap();
    let error = all[0].open_at(&paths[0], longer).unwrap_err().to_string();
    assert!(error.contains("100 bytes long and is now 101"), "{error}");
    let deleted = || std::fs::remove_file(&paths[1]).unwrap();
    let error = all[1].open_at(&paths[1], deleted).unwrap_err().to_string();
    assert!(error.contains("no longer there"), "{error}");
    drop(all);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A write between the bytes of a read and its end is noticed: the bytes may be
/// of two states of the file.
#[test]
fn a_file_is_looked_at_after_its_bytes() {
    let (dir, paths) = made(1);
    let file = LocalFile::open_among(files_of(1), &paths[0]).unwrap();
    let mut bytes = [1; 100];
    let longer = || std::fs::write(&paths[0], [2; 101]).unwrap();
    let error = file.read_at_then(&mut bytes, 0, longer).unwrap_err();
    assert_eq!(bytes, [0; 100]);
    assert!(error.to_string().contains("is now 101"), "{error}");
    drop(file);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A refusal of the system is no error of the path: it is passed on, so that an
/// idle file is closed for it, and the relative path is not tried after it.
#[test]
fn a_refusal_is_passed_on_from_either_path() {
    let mut file =
        SharedFile::open(files_of(1), &LocalPath::from(Path::new("Cargo.toml"))).unwrap();
    let absolute = file.path.clone();
    let refused_first = file.open_with(|path| {
        assert_eq!(path, absolute, "tried after a refusal");
        Err(no_descriptor())
    });
    assert!(none_left(&refused_first.unwrap_err()));
    let refused_then = |path: &Path| {
        Err(if path == absolute {
            changed("it is no longer there")
        } else {
            no_descriptor()
        })
    };
    assert!(none_left(&file.open_with(refused_then).unwrap_err()));
    file.given = None;
    assert!(!none_left(&file.open_with(refused_then).unwrap_err()));
}

/// A bound that was lowered holds until no file is held any more, open or not,
/// and one that a first opening lowered, which failed, does not outlive it.
#[test]
fn a_lowered_bound_ends_with_the_last_file() {
    let (dir, paths) = made(4);
    let files = files_of(3);
    let most = || lock(&files.state).most;
    let lowered = || lock(&files.state).lowered;
    let mut all = opened(files, &paths[..3]);
    assert_eq!(lowered(), None);
    let slot = Arc::clone(&all[0].slot);
    // All three are open: the refusals close them, and nothing is left.
    let refused = files.open_into(&slot, || Err(no_descriptor()));
    assert!(none_left(&refused.err().unwrap()));
    assert_eq!((most(), at_rest(files)), (1, 0));
    // Files that are closed count too.
    all.truncate(1);
    all.extend(opened(files, &paths[3..]));
    assert_eq!((most(), at_rest(files)), (1, 1));
    drop(all);
    assert_eq!((most(), at_rest(files)), (3, 0));
    // To be told after the last file, until another is held.
    assert_eq!(lowered(), Some(1));
    drop(opened(files, &paths[..1]));
    assert_eq!(lowered(), None);
    // As the first opening of `SharedFile::open`, which holds before it opens.
    let held = Held::new(files);
    let refused = files.open_into(&slot, || Err(no_descriptor()));
    assert!(refused.is_err());
    assert_eq!(most(), 1);
    drop(held);
    assert_eq!((most(), at_rest(files)), (3, 0));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Two disks may each have a file of one number, with one length and one time.
#[cfg(unix)]
#[test]
fn a_file_is_told_by_its_device_too() {
    let metadata = std::fs::metadata("Cargo.toml").unwrap();
    let mut seen = Seen::of(&metadata);
    seen.check(&metadata).unwrap();
    seen.node.0 += 1;
    let error = seen.check(&metadata).unwrap_err().to_string();
    assert!(error.contains("another file"), "{error}");
}

/// A link that leads to another file since: the file is looked for by the path
/// that was given and not by the one that its links led to at first.
#[cfg(unix)]
#[test]
fn a_link_that_leads_elsewhere_is_another_file() {
    let (dir, paths) = made(2);
    let link = dir.join("link");
    std::os::unix::fs::symlink(&paths[0], &link).unwrap();
    let files = files_of(1);
    let file = SharedFile::open(files, &LocalPath::from(&link)).unwrap();
    let other = SharedFile::open(files, &LocalPath::from(&paths[1])).unwrap();
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&paths[1], &link).unwrap();
    let error = file.reading().err().unwrap().to_string();
    assert!(error.contains("another file is in its place"), "{error}");
    drop((file, other));
    std::fs::remove_dir_all(dir).unwrap();
}

/// The absolute path does not lead to the file any more, because a directory
/// above it was renamed or may not be searched, and the relative one does. When
/// neither does, the error is that of the absolute one.
#[test]
fn a_relative_path_is_tried_as_it_was_given() {
    let mut file =
        SharedFile::open(files_of(1), &LocalPath::from(Path::new("Cargo.toml"))).unwrap();
    file.path = file.path.join("nowhere");
    file.open_again().unwrap();
    file.given = Some("no-such-file".into());
    let error = file.open_again().unwrap_err();
    let first = file.open_at(&file.path, || ()).unwrap_err();
    assert_eq!(error.to_string(), first.to_string());
    // Another file by that name is not taken for it.
    file.given = Some("src/lib.rs".into());
    file.open_again().unwrap_err();
}

/// A share of Windows that went away may come back: its files are not gone.
#[cfg(windows)]
#[test]
fn a_share_that_is_away_is_not_a_file_that_is_gone() {
    for code in [53, 67] {
        let gone = gone(io::Error::from_raw_os_error(code));
        assert_eq!(gone.raw_os_error(), Some(code));
    }
}

/// The directory of the process may change before the file is opened again.
#[test]
fn a_relative_path_is_kept_absolute() {
    let file = SharedFile::open(files_of(1), &LocalPath::from(Path::new("Cargo.toml"))).unwrap();
    assert!(file.path.is_absolute(), "{:?}", file.path);
}
