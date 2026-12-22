//! Local byte sources (IO-1, IO-5) and the opening of locations, with and
//! without the feature `remote` (AR-4). No network is used.

use std::path::PathBuf;
use std::sync::Arc;
use std::thread;

use lasr_io::{
    Batch, BatchRead, ByteSource, ByteSources, Environment, Error, HttpSettings, LocalFile,
    Location, ReadKind,
};

/// The most bytes that these tests read of a whole object.
const MOST: u64 = 64 << 20;

/// A file of `length` bytes, byte `i` being `i * 7 % 251`, in a directory of
/// this test process: two runs of the tests at once do not share it.
fn pattern_file(name: &str, length: usize) -> (PathBuf, Vec<u8>) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("lasr-io-local-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bytes: Vec<u8> = (0..length).map(|i| (i * 7 % 251) as u8).collect();
    let path = dir.join(name);
    std::fs::write(&path, &bytes).unwrap();
    (path, bytes)
}

fn sources() -> ByteSources {
    ByteSources::new(HttpSettings::default(), Environment::default())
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
    assert_eq!(file.read_all(MOST).unwrap(), bytes);
}

#[test]
fn an_empty_file() {
    let (path, _) = pattern_file("empty.bin", 0);
    let file = LocalFile::open(path).unwrap();
    assert_eq!(file.length(), Some(0));
    assert!(file.read(0..10).unwrap().is_empty());
    assert!(file.read_all(MOST).unwrap().is_empty());
}

/// Positional reads from several threads at once (IO-5): every thread reads
/// its own ranges of the same file and gets its own bytes.
#[test]
fn reads_from_many_threads_at_once() {
    let (path, bytes) = pattern_file("threads.bin", 1 << 20);
    let file: Arc<dyn ByteSource> = sources().open(&Location::Local(path)).unwrap();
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
    let error = sources().open(&Location::Local(path.clone())).unwrap_err();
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

/// Without the feature `remote`, a remote location is an error that says
/// the build has no network access (AR-4).
#[cfg(not(feature = "remote"))]
#[test]
fn remote_locations_need_the_feature_remote() {
    for text in [
        "https://h/x.laz?sig=secret",
        "/vsicurl/http://h/x.laz",
        "s3://bucket/x.laz",
        "/vsis3/bucket/x.laz",
    ] {
        let location = Location::parse(text).unwrap();
        let error = sources().open(&location).unwrap_err();
        assert!(
            matches!(error, Error::NoNetwork { .. }),
            "{text}: {error:?}"
        );
        let message = error.to_string();
        assert!(message.contains("no network access"), "{message}");
        assert!(message.contains("remote"), "{message}");
        assert!(!message.contains("secret"), "{message}");
    }
}

/// S3 locations are parsed, and opening one is an error until signed
/// requests are built (P1-6).
#[cfg(feature = "remote")]
#[test]
fn s3_locations_are_not_built_yet() {
    for text in ["s3://bucket/a/x.laz", "/vsis3/bucket/a/x.laz"] {
        let location = Location::parse(text).unwrap();
        let error = sources().open(&location).unwrap_err();
        assert!(
            matches!(error, Error::S3NotBuilt { .. }),
            "{text}: {error:?}"
        );
        let message = error.to_string();
        assert!(message.contains("s3://bucket/a/x.laz"), "{message}");
        assert!(message.contains("S3 access is not built yet"), "{message}");
    }
}

/// A run over local files never makes the HTTP client, so a certificate
/// bundle that cannot be read does not stop it (IO-16 reads bundles for
/// remote access only).
#[test]
fn local_files_open_whatever_the_bundles() {
    let (path, bytes) = pattern_file("bundles.bin", 10);
    let env = Environment::from_pairs([("SSL_CERT_FILE", "/no/such/bundle.pem")]);
    let sources = ByteSources::new(HttpSettings::default(), env);
    let file = sources.open(&Location::Local(path)).unwrap();
    assert_eq!(file.read_all(MOST).unwrap(), bytes);
}

/// A local file of exactly the most is read whole, one of a byte more is
/// refused before it is read, by its name, the most and its length.
#[test]
fn a_file_longer_than_the_most_is_refused() {
    let (path, bytes) = pattern_file("most.bin", 1000);
    let source = sources().open(&Location::Local(path)).unwrap();
    assert_eq!(source.read_all(1000).unwrap(), bytes);
    assert_eq!(source.read_all_metadata(1000).unwrap(), bytes);
    for error in [source.read_all(999), source.read_all_metadata(999)] {
        let text = error.unwrap_err().to_string();
        for part in ["most.bin", "1000 bytes long", "more than the 999 bytes"] {
            assert!(text.contains(part), "{text}");
        }
    }
    assert_eq!(source.read(0..1000).unwrap(), bytes);
    // In a batch, of either kind.
    for kind in [ReadKind::Points, ReadKind::Metadata] {
        let read = |most| {
            let mut batch = Batch::new([BatchRead::whole(Arc::clone(&source), kind, most)]);
            batch.next().unwrap().1
        };
        assert_eq!(read(1000).unwrap(), bytes);
        let error = read(999).unwrap_err();
        assert!(
            error.is_too_long() && error.to_string().starts_with("cannot read "),
            "{error}"
        );
        assert!(
            error
                .advising("raise it")
                .to_string()
                .ends_with("; raise it")
        );
    }
}
