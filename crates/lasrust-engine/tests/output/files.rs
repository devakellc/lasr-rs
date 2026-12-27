//! Files that appear under their names only when they are complete (EN-36,
//! EN-37, EN-39).

use std::io::{Read, Seek, SeekFrom, Write};
use std::process::{Command, Stdio};

use lasrust_core::BoundingBox;
use lasrust_engine::output::{ChunkTags, Claims, OutputError, OutputFiles, OutputPath, write_text};

use super::Dir;

fn write(files: &OutputFiles, output: &OutputPath, text: &str) {
    let mut file = files.create(output).unwrap();
    file.write_all(text.as_bytes()).unwrap();
    file.commit().unwrap();
}

/// Whether this is a temporary name of `output`.
fn is_part(name: &str, output: &str) -> bool {
    let digits = name
        .strip_prefix(output)
        .and_then(|n| n.strip_suffix(".part"));
    digits.is_some_and(|d| d.len() == 17 && d.starts_with('.'))
}

#[test]
fn a_file_has_its_name_once_it_is_complete() {
    let dir = Dir::new();
    dir.write("a.las", "before");
    let output = dir.output("a.las");
    let files = OutputFiles::new(false, None).unwrap();
    let mut file = files.create(&output).unwrap();
    file.write_all(b"0fter").unwrap();
    file.seek(SeekFrom::Start(0)).unwrap();
    file.write_all(b"a").unwrap();
    file.seek(SeekFrom::Start(0)).unwrap();
    let mut text = String::new();
    file.read_to_string(&mut text).unwrap();
    assert_eq!(text, "after");
    let listed = dir.list();
    assert!(
        listed.len() == 2 && is_part(&listed[1], "a.las"),
        "{listed:?}"
    );
    assert_eq!(dir.read("a.las"), "before");
    file.commit().unwrap();
    assert_eq!(dir.list(), ["a.las"]);
    assert_eq!(dir.read("a.las"), "after");
}

#[test]
fn what_is_not_committed_is_removed_with_the_directories_made_for_it() {
    let dir = Dir::new();
    std::fs::create_dir(dir.path("there")).unwrap();
    let files = OutputFiles::new(false, None).unwrap();
    write(&files, &dir.output("new/done/a.las"), "a");
    let open = files.create(&dir.output("new/other/b.las")).unwrap();
    drop(files.create(&dir.output("new/other/c.las")).unwrap());
    drop(files.create(&dir.output("there/d.las")).unwrap());
    let left = files.end();
    assert!(left.kept.is_empty() && left.not_removed.is_empty());
    assert_eq!(
        dir.list(),
        ["new/", "new/done/", "new/done/a.las", "there/"]
    );
    // Nothing appears after the end.
    assert!(matches!(open.commit(), Err(OutputError::Ended { .. })));
    let late = files.create(&dir.output("late/e.las"));
    assert!(matches!(late, Err(OutputError::Ended { .. })));
    assert!(files.scratch(&dir.output("late/e.las")).is_err());
    drop(files);
    assert_eq!(
        dir.list(),
        ["new/", "new/done/", "new/done/a.las", "there/"]
    );
}

#[test]
fn a_panic_removes_too() {
    let dir = Dir::new();
    let output = dir.output("new/a.las");
    let run = std::panic::AssertUnwindSafe(|| {
        let files = OutputFiles::new(false, None).unwrap();
        let _file = files.create(&output).unwrap();
        std::panic::resume_unwind(Box::new("a defect"));
    });
    assert!(std::panic::catch_unwind(run).is_err());
    assert!(dir.list().is_empty());
}

#[test]
fn partial_outputs_are_kept_when_asked() {
    let dir = Dir::new();
    let files = OutputFiles::new(true, None).unwrap();
    write(&files, &dir.output("a.las"), "a");
    let mut file = files.create(&dir.output("new/b.las")).unwrap();
    file.write_all(b"part").unwrap();
    drop(file);
    let _open = files.create(&dir.output("c.las")).unwrap();
    let kept = files.end().kept;
    assert_eq!(kept.len(), 2);
    assert_eq!(std::fs::read_to_string(&kept[0]).unwrap(), "part");
    let listed = dir.list();
    assert_eq!(listed.len(), 4, "{listed:?}");
    assert!(
        is_part(&listed[1], "c.las") && is_part(&listed[3], "new/b.las"),
        "{listed:?}"
    );
}

/// A file that is not wanted is gone at once, also when incomplete ones are kept, and
/// what was there before stays.
#[test]
fn a_discarded_file_is_gone() {
    for keep in [false, true] {
        let dir = Dir::new();
        dir.write("a.las", "before");
        let files = OutputFiles::new(keep, None).unwrap();
        let mut file = files.create(&dir.output("a.las")).unwrap();
        file.write_all(b"after").unwrap();
        file.discard();
        assert_eq!(dir.list(), ["a.las"]);
        assert_eq!(dir.read("a.las"), "before");
        let left = files.end();
        assert!(left.kept.is_empty() && left.not_removed.is_empty());
    }
}

#[test]
fn scratch_files_have_no_name_left() {
    let dir = Dir::new();
    for (keep, place) in [(true, Some(dir.path("tmp/deep"))), (false, None)] {
        let files = OutputFiles::new(keep, place).unwrap();
        let mut file = files.scratch(&dir.output("new/a.las")).unwrap();
        file.write_all(b"pieces").unwrap();
        file.seek(SeekFrom::Start(3)).unwrap();
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        assert_eq!(text, "ces");
        drop(file);
        assert!(files.end().kept.is_empty());
        assert!(dir.list().is_empty(), "{:?}", dir.list());
    }
}

/// Two runs over one output: each has its own temporary file, and the last to
/// end has the name.
#[test]
fn two_runs_do_not_share_a_file() {
    let dir = Dir::new();
    let output = dir.output("a.las");
    let (one, two) = (
        OutputFiles::new(false, None).unwrap(),
        OutputFiles::new(false, None).unwrap(),
    );
    let (mut a, mut b) = (one.create(&output).unwrap(), two.create(&output).unwrap());
    assert_eq!(dir.list().len(), 2);
    a.write_all(b"one").unwrap();
    b.write_all(b"two").unwrap();
    b.commit().unwrap();
    drop(two);
    a.commit().unwrap();
    assert_eq!(dir.list(), ["a.las"]);
    assert_eq!(dir.read("a.las"), "one");
}

/// Threads commit while the run is cancelled: each file is there whole or not
/// at all, and none comes after the end.
#[test]
fn the_end_of_a_run_stops_every_thread() {
    let dir = Dir::new();
    let mut claims = Claims::new([]).unwrap();
    let name = dir.name("*.las");
    let core = BoundingBox::new(0.0, 0.0, 1.0, 1.0).unwrap();
    let outputs: Vec<OutputPath> = (0..400)
        .map(|index| {
            let of = index.to_string();
            let chunk = ChunkTags {
                index,
                name: &of,
                core,
            };
            claims.claim(&name, Some(&chunk)).unwrap()
        })
        .collect();
    let files = OutputFiles::new(false, None).unwrap();
    let done = std::sync::atomic::AtomicUsize::new(0);
    let (files_of, done_of) = (&files, &done);
    let listed = std::thread::scope(|scope| {
        for part in outputs.chunks(100) {
            scope.spawn(move || {
                for output in part {
                    let Ok(mut file) = files_of.create(output) else {
                        return;
                    };
                    file.write_all(b"whole").unwrap();
                    if file.commit().is_ok() {
                        done_of.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            });
        }
        while done.load(std::sync::atomic::Ordering::SeqCst) < 20 {
            std::thread::yield_now();
        }
        files.end();
        dir.list()
    });
    assert_eq!(dir.list(), listed);
    assert_eq!(listed.len(), done.into_inner());
    assert!(
        listed
            .iter()
            .all(|name| name.ends_with(".las") && dir.read(name) == "whole")
    );
}

#[test]
fn a_long_name_has_a_temporary_one() {
    let dir = Dir::new();
    // 251 bytes, of which a character stands where the name is cut.
    let name = format!("{}.las", "aé".repeat(82) + "b");
    let output = dir.output(&name);
    write(&OutputFiles::new(false, None).unwrap(), &output, "a");
    assert_eq!(dir.read(&name), "a");
}

#[test]
fn what_cannot_be_done_names_the_file() {
    let dir = Dir::new();
    let files = OutputFiles::new(false, None).unwrap();
    // Something took the names after they were claimed.
    let (first, second) = (dir.output("new/a.las"), dir.output("b.las"));
    dir.write("new", "a file");
    let error = files.create(&first).unwrap_err().to_string();
    assert!(
        error.starts_with("cannot create '") && error.contains("a.las"),
        "{error}"
    );
    let file = files.create(&second).unwrap();
    std::fs::create_dir_all(dir.path("b.las/full")).unwrap();
    let error = file.commit().unwrap_err().to_string();
    assert!(error.starts_with("cannot give its name to '"), "{error}");
    assert!(error.contains("b.las"), "{error}");
    assert_eq!(dir.list(), ["b.las/", "b.las/full/", "new"]);
}

#[test]
fn a_text_is_written_whole() {
    let dir = Dir::new();
    let output = dir.output("new/report.json");
    for text in ["a long text", "short"] {
        write_text(&output, text).unwrap();
        assert_eq!(dir.read("new/report.json"), text);
    }
    assert_eq!(dir.list(), ["new/", "new/report.json"]);
}

/// Runs that start together make one directory, several levels deep.
#[test]
fn runs_that_make_one_directory_do_not_hinder_each_other() {
    let dir = Dir::new();
    for round in 0..200 {
        let output = dir.output(&format!("{round}/a/b/c/x.las"));
        let start = std::sync::Barrier::new(3);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    let files = OutputFiles::new(false, None).unwrap();
                    start.wait();
                    // One may remove what it made while the other needs it.
                    drop(files.create(&output).unwrap());
                });
            }
            start.wait();
        });
    }
    assert!(dir.list().iter().all(|name| name.ends_with('/')));
}

#[test]
fn a_directory_for_scratch_files_is_one_of_this_machine() {
    let dir = Dir::new();
    dir.write("file", "text");
    for place in [
        "",
        "https://h/t?sig=SECRET",
        "https:/h/t?sig=SECRET",
        "s3://bucket/t",
        "/vsimem/t",
        &dir.text("file"),
    ] {
        let error = OutputFiles::new(false, Some(place.into())).unwrap_err();
        let error = error.to_string();
        assert!(
            error.starts_with("--temp-dir: ") && !error.contains("SECRET"),
            "{error}"
        );
    }
    for place in [dir.text(""), dir.text("new/"), ".".into(), "..".into()] {
        OutputFiles::new(false, Some(place.into())).unwrap();
    }
    assert_eq!(dir.list(), ["file"]);
}

const KILLED: &str = "LASRUST_TEST_KILLED_IN";

/// The process that the next test kills; nothing by itself.
#[test]
fn killed_process() {
    let Ok(place) = std::env::var(KILLED) else {
        return;
    };
    let name = |name: &str| {
        let text = format!("{place}/{name}");
        let name = lasrust_engine::output::OutputName::new("w", &text).unwrap();
        Claims::new([]).unwrap().claim(&name, None).unwrap()
    };
    let files = OutputFiles::new(false, None).unwrap();
    write(&files, &name("done.las"), "done");
    let mut open = files.create(&name("open.las")).unwrap();
    open.write_all(b"half").unwrap();
    let mut scratch = files.scratch(&name("open.las")).unwrap();
    scratch.write_all(b"pieces").unwrap();
    println!("ready");
    std::io::stdout().flush().unwrap();
    // Until it is killed, or its parent is gone.
    let _ = std::io::stdin().read(&mut [0]);
}

/// What `kill -9` leaves: the committed files, what was under the other names
/// before, and the temporary files of the outputs; no scratch file.
#[test]
fn a_killed_run_leaves_its_temporary_files_and_no_false_output() {
    let dir = Dir::new();
    dir.write("open.las", "before");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["files::killed_process", "--exact", "--nocapture"])
        .env(KILLED, &dir.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = Vec::new();
    let mut out = child.stdout.take().unwrap();
    while !said.ends_with(b"ready\n") && !said.ends_with(b"ready\r\n") {
        let mut byte = [0];
        assert_eq!(
            out.read(&mut byte).unwrap(),
            1,
            "{}",
            String::from_utf8_lossy(&said)
        );
        said.push(byte[0]);
    }
    child.kill().unwrap();
    child.wait().unwrap();
    let listed = dir.list();
    assert_eq!(listed.len(), 3, "{listed:?}");
    assert_eq!(listed[..2], ["done.las", "open.las"]);
    assert!(is_part(&listed[2], "open.las"), "{listed:?}");
    assert_eq!(dir.read("done.las"), "done");
    assert_eq!(dir.read("open.las"), "before");
}

#[cfg(unix)]
mod unix {
    use std::fs::Permissions;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    #[test]
    fn a_link_stays_and_its_file_is_replaced() {
        let dir = Dir::new();
        std::fs::create_dir(dir.path("disk")).unwrap();
        symlink("disk/a.las", dir.path("a.las")).unwrap();
        let output = dir.output("a.las");
        write(&OutputFiles::new(false, None).unwrap(), &output, "points");
        assert!(dir.path("a.las").symlink_metadata().unwrap().is_symlink());
        assert_eq!(dir.read("disk/a.las"), "points");
        assert_eq!(output.name(), dir.text("a.las"));
    }

    #[test]
    fn the_permissions_of_a_replaced_file_stay() {
        let dir = Dir::new();
        dir.write("a.las", "before");
        std::fs::set_permissions(dir.path("a.las"), Permissions::from_mode(0o660)).unwrap();
        write(
            &OutputFiles::new(false, None).unwrap(),
            &dir.output("a.las"),
            "after",
        );
        let mode = dir.path("a.las").metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o660);
    }

    /// Also while it is written, and when the process is killed.
    #[test]
    fn what_replaces_a_private_file_is_private() {
        let dir = Dir::new();
        dir.write("a.las", "before");
        for mode in [0o600, 0o644] {
            std::fs::set_permissions(dir.path("a.las"), Permissions::from_mode(mode)).unwrap();
            let files = OutputFiles::new(false, None).unwrap();
            let file = files.create(&dir.output("a.las")).unwrap();
            let part = dir.path(&dir.list()[1]);
            let of = |path: &std::path::Path| path.metadata().unwrap().permissions().mode() & 0o777;
            assert_eq!(of(&part), 0o600);
            file.commit().unwrap();
            assert_eq!(of(&dir.path("a.las")), mode);
        }
    }

    const SAYS: &str = "LASRUST_TEST_SAYS_TO";

    /// The process that the next test starts; nothing by itself.
    #[test]
    fn saying_process() {
        let Ok(place) = std::env::var(SAYS) else {
            return;
        };
        let mut claims = Claims::new([]).unwrap();
        let output = claims.claim_text("log_file", place.as_ref()).unwrap();
        for text in ["one\n", "two\n"] {
            write_text(&output, text).unwrap();
        }
        // The process says something itself, after them.
        std::io::stderr().write_all(b"three\n").unwrap();
    }

    /// `2> file` and `2>> file` of a shell.
    #[test]
    fn a_text_for_standard_error_overwrites_nothing() {
        for place in ["/dev/stderr", "/dev/fd/2"] {
            for before in ["", "history\n"] {
                let dir = Dir::new();
                dir.write("log", before);
                let mut log = std::fs::File::options()
                    .write(true)
                    .append(!before.is_empty())
                    .open(dir.path("log"))
                    .unwrap();
                log.flush().unwrap();
                let status = Command::new(std::env::current_exe().unwrap())
                    .args(["files::unix::saying_process", "--exact", "--nocapture"])
                    .env(SAYS, place)
                    .stdout(Stdio::null())
                    .stderr(log)
                    .status();
                assert!(status.unwrap().success());
                assert_eq!(dir.read("log"), format!("{before}one\ntwo\nthree\n"));
            }
        }
    }

    /// Another open file, which is opened anew.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_text_for_an_open_file_is_added_to_it() {
        let dir = Dir::new();
        dir.write("log", "history\n");
        let open = std::fs::File::options()
            .append(true)
            .open(dir.path("log"))
            .unwrap();
        let number = std::os::fd::AsRawFd::as_raw_fd(&open);
        let place = format!("/dev/fd/{number}");
        let mut claims = Claims::new([]).unwrap();
        let output = claims.claim_text("log_file", place.as_ref()).unwrap();
        write_text(&output, "one\n").unwrap();
        assert_eq!(dir.read("log"), "history\none\n");
    }

    #[test]
    fn a_directory_without_permission_is_named() {
        let dir = Dir::new();
        std::fs::create_dir(dir.path("closed")).unwrap();
        std::fs::set_permissions(dir.path("closed"), Permissions::from_mode(0o555)).unwrap();
        // Root may write there.
        if std::fs::write(dir.path("closed/probe"), "").is_ok() {
            std::fs::remove_file(dir.path("closed/probe")).unwrap();
            return;
        }
        let files = OutputFiles::new(false, Some(dir.path("closed/tmp"))).unwrap();
        for name in ["closed/a.las", "closed/new/a.las"] {
            let error = files.create(&dir.output(name)).unwrap_err().to_string();
            assert!(
                error.contains("closed") && error.contains("a.las"),
                "{error}"
            );
        }
        let error = files.scratch(&dir.output("a.las")).unwrap_err().to_string();
        assert!(
            error.contains("scratch file in") && error.contains("closed/tmp"),
            "{error}"
        );
    }

    /// What cannot be removed is told of, and tried again.
    #[test]
    fn a_file_that_cannot_be_removed_is_named() {
        let dir = Dir::new();
        std::fs::create_dir(dir.path("d")).unwrap();
        let files = OutputFiles::new(false, None).unwrap();
        let file = files.create(&dir.output("d/new/a.las")).unwrap();
        std::fs::set_permissions(dir.path("d/new"), Permissions::from_mode(0o555)).unwrap();
        if std::fs::write(dir.path("d/new/probe"), "").is_ok() {
            return;
        }
        drop(file);
        let left = files.end().not_removed;
        assert_eq!(left.len(), 1);
        assert!(left[0].to_string().contains(".part"), "{}", left[0]);
        std::fs::set_permissions(dir.path("d/new"), Permissions::from_mode(0o755)).unwrap();
        assert!(files.end().not_removed.is_empty());
        assert_eq!(dir.list(), ["d/"]);
    }

    /// A discarded file that could not be removed is tried again at the end, and is
    /// not one of those that the user asked to keep.
    #[test]
    fn a_discarded_file_that_stays_is_not_kept() {
        let dir = Dir::new();
        let files = OutputFiles::new(true, None).unwrap();
        let file = files.create(&dir.output("new/a.las")).unwrap();
        let mode = |mode| {
            std::fs::set_permissions(dir.path("new"), Permissions::from_mode(mode)).unwrap();
        };
        mode(0o555);
        if std::fs::write(dir.path("new/probe"), "").is_ok() {
            return;
        }
        file.discard();
        let left = files.end();
        assert_eq!((left.kept.len(), left.not_removed.len()), (0, 1));
        mode(0o755);
        let left = files.end();
        assert_eq!((left.kept.len(), left.not_removed.len()), (0, 0));
        assert!(dir.list().is_empty());
    }
}
