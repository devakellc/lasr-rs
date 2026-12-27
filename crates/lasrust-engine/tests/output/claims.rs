//! What may not be one file (EN-35), found before anything is read or written.

use std::path::Path;

use lasrust_core::BoundingBox;
use lasrust_engine::Location;
use lasrust_engine::output::{ChunkTags, Claims, OutputName};

use super::Dir;

fn chunk(index: usize, name: &str) -> ChunkTags<'_> {
    let core = BoundingBox::new(0.0, 0.0, 10.0, 10.0).unwrap();
    ChunkTags { index, name, core }
}

/// Claims plain outputs one after the other, and gives the error of the last.
fn last_of(inputs: &[Location], outputs: &[&str]) -> Option<String> {
    let mut claims = Claims::new(inputs).unwrap();
    let (last, first) = outputs.split_last().unwrap();
    for output in first {
        let name = OutputName::new("first", output).unwrap();
        claims.claim(&name, None).unwrap_or_else(|e| panic!("{e}"));
    }
    let name = OutputName::new("last", last).unwrap();
    claims.claim(&name, None).err().map(|e| e.to_string())
}

#[test]
fn two_spellings_of_one_output_are_refused() {
    let dir = Dir::new();
    let text = |name: &str| dir.text(name);
    let first = text("new/a.las");
    for second in [
        text("new/a.las"),
        text("./new//a.las"),
        text("new/../new/a.las"),
        text("other/../new/deep/../a.las"),
    ] {
        let error = last_of(&[], &[&first, &second]).expect(&second);
        assert!(error.starts_with("last: cannot write '"), "{error}");
        assert!(error.ends_with("it is the output of first"), "{error}");
    }
    assert_eq!(last_of(&[], &[&first, &text("new/b.las")]), None);
    // A relative path is one of the current directory.
    let here = std::env::current_dir().unwrap().join("new-a.las");
    assert!(last_of(&[], &["new-a.las", here.to_str().unwrap()]).is_some());
    // Nothing was created.
    assert!(dir.list().is_empty());
}

#[test]
fn an_output_over_an_input_is_refused() {
    let dir = Dir::new();
    let inputs = [
        dir.write("a.las", "points"),
        Location::parse("https://host/b.las").unwrap(),
    ];
    let error = last_of(&inputs, &[&dir.text("new/../a.las")]).unwrap();
    assert!(error.ends_with("it is an input of the run"), "{error}");
    assert_eq!(last_of(&inputs, &[&dir.text("b.las")]), None);
    assert_eq!(dir.read("a.las"), "points");
}

/// Two tiles of one name in two directories: lasR writes one file twice.
#[test]
fn chunks_of_one_name_are_refused() {
    let dir = Dir::new();
    let mut claims = Claims::new([]).unwrap();
    let name = dir.name("*.las");
    let first = claims.claim(&name, Some(&chunk(0, "tile"))).unwrap();
    assert_eq!(first.name(), dir.text("tile.las"));
    claims.claim(&name, Some(&chunk(1, "other"))).unwrap();
    let error = claims.claim(&name, Some(&chunk(2, "tile"))).unwrap_err();
    let error = error.to_string();
    assert!(
        error.contains("chunk 0 too, and is asked for by chunk 2"),
        "{error}"
    );
    // Another stage, and a merged output.
    let other = OutputName::new("stage 4", &dir.text("tile.las")).unwrap();
    let error = claims.claim(&other, None).unwrap_err().to_string();
    assert!(
        error.ends_with("the file of chunk 0 of stage 3, 'write_las'"),
        "{error}"
    );
}

#[test]
fn a_file_and_a_directory_of_one_name_are_refused() {
    let dir = Dir::new();
    let (file, below) = (dir.text("a.las"), dir.text("a.las/deep/b.las"));
    let error = last_of(&[], &[&file, &below]).unwrap();
    assert!(error.contains("in a directory of the name of"), "{error}");
    let error = last_of(&[], &[&below, &file]).unwrap();
    assert!(
        error.ends_with("the directory of the output of first"),
        "{error}"
    );
}

#[test]
fn the_files_of_a_dataset_that_is_read_are_not_written() {
    let dir = Dir::new();
    std::fs::create_dir(dir.path("ept-data")).unwrap();
    let inputs = [dir.write("ept.json", "{}")];
    for output in [
        "ept-data/0-0-0-0.laz",
        "ept-hierarchy/new/a.las",
        "ept.json",
    ] {
        assert!(last_of(&inputs, &[&dir.text(output)]).is_some(), "{output}");
    }
    assert_eq!(last_of(&inputs, &[&dir.text("a.las")]), None);
}

#[test]
fn what_is_there_and_is_no_file_is_not_replaced() {
    let dir = Dir::new();
    std::fs::create_dir(dir.path("d.las")).unwrap();
    dir.write("file", "text");
    let error = last_of(&[], &[&dir.text("d.las")]).unwrap();
    assert!(error.ends_with("it is a directory"), "{error}");
    let error = last_of(&[], &[&dir.text("file/a.las")]).unwrap();
    assert!(error.ends_with("its directory is a file"), "{error}");
    assert!(last_of(&[], &[&dir.text("file/b/a.las")]).is_some());
}

/// A URL that lost its scheme is a local name.
#[test]
fn a_signature_is_not_shown() {
    let dir = Dir::new();
    let name = "x?X-Amz-Signature=SECRET";
    // Windows has no such name, and refuses the output for it.
    let _ = std::fs::create_dir(dir.path(name));
    let error = last_of(&[], &[&dir.text(name)]).unwrap();
    assert!(!error.contains("SECRET"), "{error}");
}

#[test]
fn logs_are_claimed_like_outputs() {
    let dir = Dir::new();
    let input = dir.write("a.las", "points");
    let mut claims = Claims::new([&input]).unwrap();
    claims.claim(&dir.name("out.las"), None).unwrap();
    for name in ["a.las", "out.las"] {
        let error = claims.claim_text("log_file", &dir.path(name)).unwrap_err();
        assert!(error.to_string().starts_with("log_file: "), "{error}");
    }
    claims
        .claim_text("log_file", &dir.path("log{XMIN}.txt"))
        .unwrap();
    let error = claims
        .claim_text("--report", &dir.path("log{XMIN}.txt"))
        .unwrap_err();
    assert!(
        error.to_string().ends_with("the output of log_file"),
        "{error}"
    );
    let url = Path::new("https://host/log?SECRET");
    let error = claims.claim_text("log_file", url).unwrap_err().to_string();
    assert!(!error.contains("SECRET"), "{error}");
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    #[test]
    fn links_are_followed() {
        let dir = Dir::new();
        std::fs::create_dir(dir.path("real")).unwrap();
        let input = dir.write("real/in.las", "points");
        symlink(dir.path("real"), dir.path("link")).unwrap();
        symlink("real/in.las", dir.path("in")).unwrap();
        // To a file, and to one in a directory, that are not there yet.
        symlink("real/a.las", dir.path("later")).unwrap();
        symlink("new/b.las", dir.path("deeper")).unwrap();
        let clash = |first: &str, second: &str| {
            last_of(
                std::slice::from_ref(&input),
                &[&dir.text(first), &dir.text(second)],
            )
            .is_some()
        };
        assert!(clash("real/a.las", "link/a.las"));
        assert!(clash("real/a.las", "later"));
        assert!(clash("new/b.las", "deeper"));
        assert!(clash("x", "link/in.las"));
        assert!(clash("x", "in"));
        // `..` is that of the directory that the link leads to.
        assert!(clash("link/../a.las", "a.las"));
        assert!(!clash("real/a.las", "a.las"));
        // Also after a directory that is not there.
        assert!(clash("x", "new/../in"));
    }

    /// One file under two paths, neither of which is a symbolic link.
    #[test]
    fn a_hard_link_to_an_input_is_the_input() {
        let dir = Dir::new();
        let input = dir.write("in.las", "points");
        std::fs::hard_link(dir.path("in.las"), dir.path("log.txt")).unwrap();
        let mut claims = Claims::new([&input]).unwrap();
        for error in [
            claims.claim_text("log_file", &dir.path("log.txt")),
            claims.claim(&dir.name("log.txt"), None),
        ] {
            let error = error.unwrap_err().to_string();
            assert!(
                error.ends_with("an input of the run, under another name"),
                "{error}"
            );
        }
        // Of two outputs too.
        dir.write("a.las", "before");
        std::fs::hard_link(dir.path("a.las"), dir.path("b.las")).unwrap();
        let error = last_of(&[], &[&dir.text("a.las"), &dir.text("b.las")]).unwrap();
        assert!(
            error.ends_with("the output of first, under another name"),
            "{error}"
        );
    }

    #[test]
    fn the_tiles_of_a_dataset_are_found_behind_links() {
        let dir = Dir::new();
        for made in ["set", "big/ept-data", "work/ept-data"] {
            std::fs::create_dir_all(dir.path(made)).unwrap();
        }
        dir.write("big/ept-data/0-0-0-0.laz", "tile");
        let set = dir.write("set/ept.json", "{}");
        symlink("../big/ept-data", dir.path("set/ept-data")).unwrap();
        // Where the hierarchy leads is not there.
        symlink("../gone", dir.path("set/ept-hierarchy")).unwrap();
        symlink("../set/ept.json", dir.path("work/ept.json")).unwrap();
        symlink("big/ept-data/0-0-0-0.laz", dir.path("tile.laz")).unwrap();
        let work = Location::local(dir.path("work/ept.json"));
        let of_set = [
            "set/ept-data/0-0-0-0.laz",
            "big/ept-data/new.laz",
            "gone/new.json",
            "tile.laz",
        ];
        for output in of_set {
            for input in [&set, &work] {
                let error = last_of(std::slice::from_ref(input), &[&dir.text(output)]);
                assert!(error.unwrap().contains("of an EPT dataset"), "{output}");
            }
        }
        let beside = dir.text("work/ept-data/0-0-0-0.laz");
        assert!(last_of(&[work], &[&beside]).is_some());
        assert_eq!(last_of(&[set], &[&beside]), None);
    }

    /// The file of a tile under a name that is outside the dataset.
    #[test]
    fn a_tile_under_another_name_is_a_tile() {
        let dir = Dir::new();
        for made in ["set/ept-data", "set/ept-hierarchy", "store"] {
            std::fs::create_dir_all(dir.path(made)).unwrap();
        }
        let input = dir.write("set/ept.json", "{}");
        dir.write("store/linked.laz", "tile");
        dir.write("set/ept-data/0-0-0-0.laz", "tile");
        dir.write("set/ept-hierarchy/0-0-0-0.json", "{}");
        dir.write("other.las", "before");
        symlink(
            "../../store/linked.laz",
            dir.path("set/ept-data/1-0-0-0.laz"),
        )
        .unwrap();
        for (file, name) in [
            ("set/ept-data/0-0-0-0.laz", "hard.laz"),
            ("set/ept-hierarchy/0-0-0-0.json", "hard.json"),
        ] {
            std::fs::hard_link(dir.path(file), dir.path(name)).unwrap();
        }
        let mut claims = Claims::new([&input]).unwrap();
        for name in ["store/linked.laz", "hard.laz", "hard.json"] {
            let error = claims.claim_text("log_file", &dir.path(name)).unwrap_err();
            assert!(
                error.to_string().contains("a file of an EPT dataset"),
                "{error}"
            );
        }
        for name in ["other.las", "store/new.laz"] {
            claims.claim(&dir.name(name), None).unwrap();
        }
    }

    #[test]
    fn a_file_that_is_not_open_is_refused() {
        let mut claims = Claims::new([]).unwrap();
        let error = claims.claim_text("--report", Path::new("/dev/fd/99999"));
        let error = error.unwrap_err().to_string();
        assert!(error.contains("it is no open file"), "{error}");
        claims
            .claim_text("--report", Path::new("/dev/fd/2"))
            .unwrap();
        claims
            .claim_text("--report", Path::new("/dev/stdout"))
            .unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_behind_proc_is_a_file() {
        let dir = Dir::new();
        let input = dir.write("in.las", "points");
        let mut claims = Claims::new([&input]).unwrap();
        let behind = format!("/proc/self/root{}", dir.text("in.las"));
        let error = claims.claim_text("log_file", Path::new(&behind));
        assert!(
            error
                .unwrap_err()
                .to_string()
                .contains("an input of the run")
        );
        // An open file, as a shell gives one, may be an input as well.
        let open = std::fs::File::open(dir.path("in.las")).unwrap();
        let number = std::os::fd::AsRawFd::as_raw_fd(&open);
        let behind = format!("/proc/self/fd/{number}");
        assert!(claims.claim_text("log_file", Path::new(&behind)).is_err());
    }

    #[test]
    fn links_without_end_are_an_error() {
        let dir = Dir::new();
        symlink("loop", dir.path("loop")).unwrap();
        symlink("gone/../around", dir.path("around")).unwrap();
        for name in ["loop", "loop/a.las", "around", "around/a.las"] {
            assert!(last_of(&[], &[&dir.text(name)]).is_some(), "{name}");
        }
    }

    #[test]
    fn a_file_that_the_user_protected_is_not_replaced() {
        let dir = Dir::new();
        dir.write("a.las", "before");
        let read_only = std::fs::Permissions::from_mode(0o444);
        std::fs::set_permissions(dir.path("a.las"), read_only).unwrap();
        // Root may write to it.
        let refused = std::fs::OpenOptions::new()
            .write(true)
            .open(dir.path("a.las"))
            .is_err();
        assert_eq!(last_of(&[], &[&dir.text("a.las")]).is_some(), refused);
    }

    #[test]
    fn a_device_takes_a_text_and_is_not_replaced() {
        let error = last_of(&[], &["/dev/null"]).unwrap();
        assert!(error.ends_with("is no regular file"), "{error}");
        let mut claims = Claims::new([]).unwrap();
        for owner in ["log_file", "--report"] {
            let null = claims.claim_text(owner, Path::new("/dev/null")).unwrap();
            lasrust_engine::output::write_text(&null, "text").unwrap();
        }
    }
}
