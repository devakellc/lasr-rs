//! Local byte sources (IO-1, IO-5) and the opening of locations, with and
//! without the feature `remote` (AR-4). No network is used.

#[path = "scratch/mod.rs"]
mod scratch;

use std::path::PathBuf;
use std::sync::Arc;
use std::thread;

use lasrust_io::{
    Batch, BatchRead, ByteSource, ByteSources, Environment, Error, HttpSettings, LocalFile,
    Location, ReadKind,
};

/// The most bytes that these tests read of a whole object.
const MOST: u64 = 64 << 20;

/// A file of `length` bytes, byte `i` being `i * 7 % 251`, in a directory of
/// its own.
fn pattern_file(name: &str, length: usize) -> (PathBuf, Vec<u8>) {
    let dir = scratch::fresh_dir(env!("CARGO_TARGET_TMPDIR"), "io-local");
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
    assert_eq!(file.location(), &Location::local(path.clone()));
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
    let file: Arc<dyn ByteSource> = sources().open(&Location::local(path)).unwrap();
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
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("lasrust-io-no-such-file.las");
    let error = sources().open(&Location::local(path.clone())).unwrap_err();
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

/// What is of the file itself, on the system that runs the test (D162): it is
/// not there, its name cannot be one, a part of its path is a file, or it is
/// no regular file. None of them ends a run that allows missing units.
#[test]
fn what_is_no_file_does_not_end_the_run() {
    let (path, _) = pattern_file("a-file.bin", 10);
    let dir = path.parent().unwrap().to_path_buf();
    let long = "n".repeat(5000);
    let mut paths = vec![
        dir.join("absent.bin"),
        dir.join(long),
        dir.join("a\0b"),
        path.join("below"),
        dir.clone(),
    ];
    if cfg!(unix) {
        paths.push("/dev/null".into());
    }
    #[cfg(unix)]
    let _socket = {
        // The name of a socket is short: 104 bytes on macOS.
        let path = scratch::fresh_dir(std::env::temp_dir(), "s").join("s");
        let socket = std::os::unix::net::UnixListener::bind(&path).unwrap();
        paths.push(path);
        socket
    };
    for path in &paths {
        let error = LocalFile::open(path).unwrap_err();
        assert!(!error.concerns_run(), "{error:?}");
    }
    #[cfg(unix)]
    std::fs::remove_dir_all(paths.last().unwrap().parent().unwrap()).unwrap();
}

/// A file that may not be opened is of the file too.
#[cfg(unix)]
#[test]
fn a_file_that_may_not_be_opened_does_not_end_the_run() {
    use std::os::unix::fs::PermissionsExt;
    let (path, _) = pattern_file("closed.bin", 10);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    // Whoever may read everything, such as root, opens it.
    if let Err(error) = LocalFile::open(&path) {
        assert!(!error.concerns_run(), "{error:?}");
    }
    // Left there, it stops continuous integration from saving target/.
    std::fs::remove_file(&path).unwrap();
}

/// A loop of symbolic links does not say whether the data is there: it is of the
/// run (IO-17, D162), and a link to nothing is an absent file.
#[cfg(unix)]
#[test]
fn a_loop_of_symbolic_links_ends_the_run() {
    let dir = scratch::fresh_dir(env!("CARGO_TARGET_TMPDIR"), "io-links");
    for (name, to, of_the_run) in [
        ("loop.las", "loop.las", true),
        ("gone.las", "no.las", false),
    ] {
        std::os::unix::fs::symlink(to, dir.join(name)).unwrap();
        let error = LocalFile::open(dir.join(name)).unwrap_err();
        assert_eq!(error.concerns_run(), of_the_run, "{error}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A file that is cut, added to or written over since it was opened gives an
/// error of the run at every read, also of bytes that are there still, and no
/// bytes: it is not the file that was opened (IO-1, D162).
#[test]
fn a_file_that_changes_ends_the_run() {
    use std::io::Write;
    type Change = fn(&mut std::fs::File);
    let changes: [(&str, Change); 3] = [
        ("1000 bytes long and is now 400", |file| {
            file.set_len(400).unwrap();
        }),
        ("1000 bytes long and is now 1001", |file| {
            file.set_len(1001).unwrap();
        }),
        ("it was written to", |file| {
            let modified = file.metadata().unwrap().modified().unwrap();
            file.write_all(b"x").unwrap();
            // Whatever the clock of the file system.
            let later = modified + std::time::Duration::from_secs(10);
            file.set_modified(later).unwrap();
        }),
    ];
    for (says, change) in changes {
        let (path, bytes) = pattern_file("changes.bin", 1000);
        let file = LocalFile::open(&path).unwrap();
        assert_eq!(file.read(100..400).unwrap(), &bytes[100..400]);
        change(&mut std::fs::OpenOptions::new().write(true).open(&path).unwrap());
        for read in [
            file.read(100..400),
            file.read(300..500),
            file.read(600..700),
            file.read_metadata(0..1),
            file.read_all(MOST),
        ] {
            let error = read.unwrap_err();
            assert!(error.concerns_run(), "{error}");
            let text = error.to_string();
            assert!(text.contains("changed while it was read"), "{text}");
            assert!(text.contains(says), "{text}");
        }
        // Nothing is read of it.
        assert!(file.read(1000..1100).unwrap().is_empty());
    }
}

/// With no file descriptor left a file that is there cannot be opened: that is
/// of the run, and one that is absent is still absent. This test starts its
/// own program again with few descriptors, to run the ignored test below.
#[cfg(unix)]
#[test]
fn no_descriptor_left_ends_the_run() {
    let mut child = std::process::Command::new("sh");
    child.args(["-c", "ulimit -n 64 && exec \"$0\" \"$@\""]);
    child.arg(std::env::current_exe().unwrap());
    child.args(["--ignored", "--exact", "--nocapture", "--test-threads=1"]);
    child.arg("open_in_a_process_without_descriptors");
    child.env("LASRUST_TEST_FEW_DESCRIPTORS", "1");
    let output = child.output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    assert!(text.contains("found none left"), "{text}");
}

#[cfg(unix)]
#[test]
#[ignore = "run by no_descriptor_left_ends_the_run"]
fn open_in_a_process_without_descriptors() {
    // Nothing to use up when the ignored tests are run by hand.
    if std::env::var_os("LASRUST_TEST_FEW_DESCRIPTORS").is_none() {
        return;
    }
    let (path, bytes) = pattern_file("descriptors.bin", 10);
    let open = |path: PathBuf| sources().open(&Location::local(path));
    let mut held = Vec::new();
    while let Ok(file) = std::fs::File::open(&path) {
        held.push(file);
        assert!(held.len() < 100, "the limit is not kept");
    }
    let there = open(path.clone()).unwrap_err();
    let absent = open(path.with_extension("absent")).unwrap_err();
    drop(held);
    assert!(there.concerns_run(), "{there}");
    assert!(absent.is_not_found() && !absent.concerns_run(), "{absent}");
    // The lack is over, and did not lower the number of files that stay open.
    let files: Vec<_> = (0..20).map(|_| open(path.clone()).unwrap()).collect();
    if let Ok(links) = std::fs::read_dir("/proc/self/fd") {
        let to = links.filter_map(|link| std::fs::read_link(link.unwrap().path()).ok());
        let name = path.file_name();
        assert_eq!(to.filter(|to| to.file_name() == name).count(), files.len());
    }
    assert_eq!(files[0].read_all(MOST).unwrap(), bytes);
    println!("found none left: {there}");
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

/// A run over local files never makes the HTTP client, so a certificate
/// bundle that cannot be read does not stop it (IO-16 reads bundles for
/// remote access only).
#[test]
fn local_files_open_whatever_the_bundles() {
    let (path, bytes) = pattern_file("bundles.bin", 10);
    let env = Environment::from_pairs([("SSL_CERT_FILE", "/no/such/bundle.pem")]);
    let sources = ByteSources::new(HttpSettings::default(), env);
    let file = sources.open(&Location::local(path)).unwrap();
    assert_eq!(file.read_all(MOST).unwrap(), bytes);
}

/// A local file of exactly the most is read whole, one of a byte more is
/// refused before it is read, by its name, the most and its length.
#[test]
fn a_file_longer_than_the_most_is_refused() {
    let (path, bytes) = pattern_file("most.bin", 1000);
    let source = sources().open(&Location::local(path)).unwrap();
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
