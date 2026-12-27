//! More local files than the process may open (IO-5), in a process of its own:
//! the other tests hold files too.

#[cfg(unix)]
#[path = "../../lasrust-cli/tests/running/mod.rs"]
mod running;
#[path = "scratch/mod.rs"]
mod scratch;

#[cfg(unix)]
use std::process::Stdio;
use std::thread;

use lasrust_io::{ByteSource, LocalFile, MAX_OPEN_FILES};

/// Set for a process that has few descriptors.
const FEW: &str = "LASRUST_TEST_FEW_DESCRIPTORS";

/// The descriptors of this process that lead into `dir`. `None` where the system
/// does not list them, or has none left to do it. Exact while no thread opens or
/// closes a file: see [`is_bound`].
fn held(dir: &std::path::Path) -> Option<usize> {
    let links = std::fs::read_dir("/proc/self/fd").ok()?.flatten();
    let to = links.filter_map(|link| std::fs::read_link(link.path()).ok());
    Some(to.filter(|to| to.starts_with(dir)).count())
}

/// Whether no more files are open than may be, while other threads read. A listing is
/// no picture of one moment: a file that it saw at one number is closed, and the next
/// is opened at a number that it has not come to, where another descriptor pushed it;
/// both count. Beside threads that never held more than 96 files, 698 of 41,137
/// listings had up to 99, and three in a row at most. So one that is over is taken
/// again, but not often: a file too many that is open for moments, again and again, is
/// missed by one listing in some.
fn is_bound(dir: &std::path::Path) -> bool {
    (0..5).any(|_| held(dir).is_none_or(|held| held <= MAX_OPEN_FILES))
}

/// The limit of the system for this process, which is 256 on macOS, stays as it
/// is. Windows, which has no such limit and is slow to make files, opens fewer
/// of them, several times each.
#[test]
fn five_thousand_files_are_open_at_once() {
    const SOURCES: usize = 5000;
    let made = if cfg!(windows) { 1000 } else { SOURCES };
    let dir = scratch::fresh_dir(env!("CARGO_TARGET_TMPDIR"), "io-open-files");
    // As the system names the open files, whatever links lead there.
    let dir = dir.canonicalize().unwrap();
    let path = |i: usize| dir.join(format!("{}.bin", i % made));
    let bytes = |i: usize| ((i % made) as u64 * 0x9E37_79B9).to_le_bytes();
    for i in 0..made {
        std::fs::write(path(i), bytes(i)).unwrap();
    }
    let sources: Vec<_> = (0..SOURCES)
        .map(|i| LocalFile::open(path(i)).unwrap())
        .collect();
    assert!(held(&dir).is_none_or(|held| held <= MAX_OPEN_FILES));
    thread::scope(|scope| {
        for t in 0..8 {
            let (sources, bytes, dir) = (&sources, &bytes, &dir);
            scope.spawn(move || {
                // Every thread a part of the files, in an order that jumps:
                // 2,477 is a prime. Between them a few that all threads read.
                for i in (t..SOURCES).step_by(8) {
                    let i = i * 2_477 % SOURCES;
                    assert_eq!(sources[i].read(0..8).unwrap(), bytes(i));
                    let again = i * 7 % 50;
                    assert_eq!(sources[again].read(2..6).unwrap(), bytes(again)[2..6]);
                    if i.is_multiple_of(20) {
                        assert!(is_bound(dir));
                    }
                }
            });
        }
    });
    // All that may be are in use, and the count sees them. The system gives the
    // child below fewer.
    if let (Some(held), None) = (held(&dir), std::env::var_os(FEW)) {
        assert_eq!(held, MAX_OPEN_FILES);
    }
    drop(sources);
    assert_eq!(held(&dir).unwrap_or(0), 0);
    std::fs::remove_dir_all(&dir).unwrap();
    println!("read them all");
}

/// The same with fewer descriptors than lasrust-io counts on, which the system
/// refuses in the middle: idle files are closed for others.
#[cfg(unix)]
#[test]
fn a_process_with_few_descriptors_reads_them_too() {
    let mut child = std::process::Command::new("sh");
    child.args(["-c", "ulimit -n 40 && exec \"$0\" \"$@\""]);
    child.arg(std::env::current_exe().unwrap());
    child.args(["--exact", "--nocapture", "--test-threads=1"]);
    child.arg("five_thousand_files_are_open_at_once");
    child.env(FEW, "1");
    child.stdin(Stdio::null());
    child.stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = running::output(&mut child);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    assert!(text.contains("read them all"), "{text}");
}
