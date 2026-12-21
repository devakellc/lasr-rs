//! Local byte sources (IO-1, IO-5).

use std::path::PathBuf;
use std::sync::Arc;
use std::thread;

use lasr_io::{ByteSource, Error, LocalFile, Location};

/// A file of `length` bytes, byte `i` being `i * 7 % 251`, in a directory of
/// this test target.
fn pattern_file(name: &str, length: usize) -> (PathBuf, Vec<u8>) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("lasr-io-local");
    std::fs::create_dir_all(&dir).unwrap();
    let bytes: Vec<u8> = (0..length).map(|i| (i * 7 % 251) as u8).collect();
    let path = dir.join(name);
    std::fs::write(&path, &bytes).unwrap();
    (path, bytes)
}

#[test]
fn reads_at_the_ends_of_a_file() {
    let (path, bytes) = pattern_file("ends.bin", 1000);
    let file = LocalFile::open(&path).unwrap();
    assert_eq!(file.length(), Some(1000));
    assert_eq!(file.location(), &Location::Local(path.clone()));
    let cases = [
        (0..1, &bytes[0..1]),
        (0..1000, &bytes[..]),
        (999..1000, &bytes[999..]),
        (990..1010, &bytes[990..]),
        (1000..1010, &[][..]),
        (2000..3000, &[][..]),
        (500..500, &[][..]),
        (0..u64::MAX, &bytes[..]),
    ];
    for (range, expected) in cases {
        assert_eq!(file.read(range.clone()).unwrap(), expected, "{range:?}");
    }
    #[allow(clippy::reversed_empty_ranges)]
    let reversed = 600..500;
    assert!(file.read(reversed).unwrap().is_empty());
    assert_eq!(file.read_all().unwrap(), bytes);
}

#[test]
fn an_empty_file() {
    let (path, _) = pattern_file("empty.bin", 0);
    let file = LocalFile::open(path).unwrap();
    assert_eq!(file.length(), Some(0));
    assert!(file.read(0..10).unwrap().is_empty());
    assert!(file.read_all().unwrap().is_empty());
}

/// Positional reads from several threads at once (IO-5): every thread reads
/// its own ranges of the same file and gets its own bytes.
#[test]
fn reads_from_many_threads_at_once() {
    let (path, bytes) = pattern_file("threads.bin", 1 << 20);
    let file: Arc<dyn ByteSource> = Arc::new(LocalFile::open(path).unwrap());
    let bytes = Arc::new(bytes);
    let threads: Vec<_> = (0..8u64)
        .map(|t| {
            let file = Arc::clone(&file);
            let bytes = Arc::clone(&bytes);
            thread::spawn(move || {
                for i in 0..200u64 {
                    let start = (t * 104_729 + i * 7_919) % (1 << 20);
                    let end = start + 1 + (i * 37 + t) % 9_000;
                    let read = file.read(start..end).unwrap();
                    let end = end.min(1 << 20);
                    assert_eq!(read, &bytes[start as usize..end as usize]);
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
}

#[test]
fn a_missing_file_is_not_found() {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("lasr-io-no-such-file.las");
    let error = LocalFile::open(&path).unwrap_err();
    assert!(error.is_not_found(), "{error:?}");
    assert_eq!(error.failure(), None);
    let message = error.to_string();
    assert!(message.contains(&path.display().to_string()), "{message}");
}

#[test]
fn a_directory_is_not_a_file() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let error = LocalFile::open(&dir).unwrap_err();
    assert!(
        matches!(error, Error::File { range: None, .. }),
        "{error:?}"
    );
}
