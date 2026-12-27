//! `lasrust info` and `lasrust version` as a user runs them (CL-1 to CL-4): the
//! golden files of `lasrust info --json` for every fixture, the exit statuses and
//! what goes to which stream.
//!
//! The golden files, `tests/golden/info`, are this project's own: they hold
//! what `lasrust info --json` prints, run in `tests/data` (in the data directory
//! for those under `large/`), and `tools/reference/run.sh info` compares them
//! with `pdal info`. After a change that is meant:
//!
//! ```sh
//! LASRUST_BLESS=1 cargo test -p lasrust-cli --test info
//! ```
//!
//! writes them again (add `-- --include-ignored` for the large ones), to be
//! read in the diff and checked with `run.sh info` before they are committed.

mod running;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

/// The fixtures that `lasrust info` refuses: they have no golden file. Each with
/// the reason, and a part of the message it gives, which is checked: a fixture
/// that can be opened one day needs a golden file.
const REFUSED: &[(&str, &str, &str)] = &[
    (
        "lasr/bcts/bcts.vpc",
        "its tiles are in the data directory: its golden file is large/lasr/bcts/bcts.vpc.json",
        "bcts_1.laz",
    ),
    (
        "synthetic/defects/count_larger_than_file.las",
        "a header that counts more points than the file holds is an error (IO-24)",
        "the header counts 150 point records",
    ),
    (
        "synthetic/defects/truncated_last_record.las",
        "a last point record that is cut is an error (IO-24)",
        "the last point record is cut",
    ),
    (
        "synthetic/las15/pdrf6.las",
        "LAS 1.5 is refused (IO-22, D14)",
        "LAS 1.5 is not supported",
    ),
    (
        "synthetic/las15/pdrf6.laz",
        "LAS 1.5 is refused (IO-22, D14)",
        "LAS 1.5 is not supported",
    ),
];

/// The files of `tests/data` that are no source, by the end of their path, and
/// what they are.
const NOT_SOURCES: &[(&str, &str)] = &[
    (".lax", "the index of a LAS or LAZ file"),
    (".tif", "a raster"),
    (".wkt", "the text of a CRS"),
    ("ept-hierarchy/0-0-0-0.json", "a page of an EPT hierarchy"),
    ("ept-hierarchy/1-1-0-0.json", "a page of an EPT hierarchy"),
    ("MANIFEST.json", "the list of the synthetic fixtures"),
    ("SHA256SUMS", "the checksums of lasR's fixtures"),
    ("README.md", "documentation"),
];

/// Directories that have a golden file as sources: two tiles, and files of
/// several CRS (DM-39).
const DIRECTORIES: &[&str] = &["synthetic/crs", "synthetic/edges/tiles"];

/// The sources of the data directory that have a golden file.
const LARGE: &[&str] = &[
    "lasr/Megaplot.las",
    "lasr/MixedConifer.las",
    "lasr/Topography.las",
    "lasr/bcts",
    "lasr/bcts/bcts.vpc",
    "lasr/bcts/bcts_1.laz",
    "lasr/bcts/bcts_2.laz",
    "lasr/bcts/bcts_3.laz",
    "lasr/bcts/bcts_4.laz",
];

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Runs `lasrust` in a directory.
fn lasrust(directory: &Path, arguments: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lasrust"));
    command.args(arguments).current_dir(directory);
    command.stdin(Stdio::null()).stdout(Stdio::piped());
    running::output(command.stderr(Stdio::piped()))
}

/// Runs `lasrust` in `tests/data`: its exit status, standard output and standard
/// error.
fn run(arguments: &[&str]) -> (Option<i32>, String, String) {
    let output = lasrust(&repository().join("tests/data"), arguments);
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

/// The files under a directory, by their paths from it with `/`.
fn files(root: &Path) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut directories = vec![root.to_path_buf()];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(&directory).into_iter().flatten() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else {
                let parts: Vec<_> = path.strip_prefix(root).unwrap().iter().collect();
                let parts: Vec<_> = parts.iter().map(|p| p.to_str().unwrap()).collect();
                found.insert(parts.join("/"));
            }
        }
    }
    found
}

/// Compares what `lasrust info --json` prints for each source, run in `data`,
/// with its golden file under `golden`, or writes it with `LASRUST_BLESS`.
/// The differences.
fn compare(data: &Path, golden: &Path, sources: &[&str]) -> Vec<String> {
    let bless = std::env::var_os("LASRUST_BLESS").is_some();
    let mut faults = Vec::new();
    for source in sources {
        let output = lasrust(data, &["info", "--json", source]);
        let printed = String::from_utf8(output.stdout).unwrap();
        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr).into_owned();
            faults.push(format!("{source}: {error}"));
            continue;
        }
        // No fixture is cut short (D178).
        let error = String::from_utf8_lossy(&output.stderr);
        if error.contains("cut short") {
            faults.push(format!("{source}: {error}"));
        }
        // Windows joins the files of a directory and of a VPC with `\`.
        let printed = if cfg!(windows) {
            printed.replace("\\\\", "/")
        } else {
            printed
        };
        let path = golden.join(format!("{source}.json"));
        if bless {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, printed).unwrap();
        } else if fs::read_to_string(&path).ok().as_ref() != Some(&printed) {
            faults.push(format!(
                "{source}: {} differs or is missing",
                path.display()
            ));
        }
    }
    faults
}

#[test]
fn every_fixture_has_a_golden_file_or_a_reason() {
    let data = repository().join("tests/data");
    let golden = repository().join("tests/golden/info");
    let refused: BTreeSet<&str> = REFUSED.iter().map(|(path, ..)| *path).collect();
    let all = files(&data);
    let mut sources = Vec::new();
    let mut faults = Vec::new();
    for file in &all {
        if refused.contains(file.as_str()) || NOT_SOURCES.iter().any(|(end, _)| file.ends_with(end))
        {
            continue;
        }
        if [".las", ".laz", ".vpc", "/ept.json"]
            .iter()
            .any(|e| file.ends_with(e))
        {
            sources.push(file.as_str());
        } else {
            faults.push(format!(
                "{file}: neither a source, nor in REFUSED or NOT_SOURCES"
            ));
        }
    }
    assert!(sources.len() > 70, "{} fixtures", sources.len());
    sources.extend(DIRECTORIES);
    faults.extend(compare(&data, &golden, &sources));
    for (path, reason, part) in REFUSED {
        let (status, out, error) = run(&["info", "--json", path]);
        // Named in the JSON too, which holds no source then (D104).
        let named = out.contains("\"sources\": [],\n  \"unreadable\": [\n") && out.contains(part);
        if status != Some(1) || !named || !error.contains(part) {
            faults.push(format!("{path} ({reason}): status {status:?}, {error}"));
        }
        if !all.contains(*path) {
            faults.push(format!("{path}: in REFUSED and not in tests/data"));
        }
    }
    // No golden file without its source.
    let expected: BTreeSet<String> = sources
        .iter()
        .map(|s| format!("{s}.json"))
        .chain(LARGE.iter().map(|s| format!("large/{s}.json")))
        .chain(["pdal.json".to_owned()])
        .collect();
    for file in files(&golden).symmetric_difference(&expected) {
        faults.push(format!("tests/golden/info/{file}: extra or missing"));
    }
    assert!(
        faults.is_empty(),
        "\n{}\nthe head of crates/lasrust-cli/tests/info.rs says how to write the golden files\n",
        faults.join("\n")
    );
}

#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_have_golden_files() {
    let data = PathBuf::from(std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA"));
    let golden = repository().join("tests/golden/info/large");
    let faults = compare(&data, &golden, LARGE);
    assert!(faults.is_empty(), "\n{}\n", faults.join("\n"));
}

#[test]
fn version_names_the_program_and_the_reference() {
    let (status, out, error) = run(&["version"]);
    assert_eq!((status, error.as_str()), (Some(0), ""));
    let remote = if cfg!(feature = "remote") {
        "on"
    } else {
        "off"
    };
    // The commit whose golden files the tests compare with.
    let manifest = fs::read_to_string(repository().join("tests/golden/manifest.json")).unwrap();
    let commit = out
        .rsplit(' ')
        .next()
        .map(str::trim_end)
        .filter(|c| c.len() == 40)
        .unwrap_or_else(|| panic!("no commit in {out}"));
    assert!(manifest.contains(commit), "{commit}");
    assert_eq!(
        out,
        format!(
            "lasrust {} (remote: {remote})\nfollows lasR v0.23, commit {commit}\n",
            env!("CARGO_PKG_VERSION")
        )
    );
}

/// The text form says what the JSON says; its layout is free (CL-4).
#[test]
fn the_text_gives_what_the_json_gives() {
    let source = "synthetic/crs/geotiff_projected_vertical.las";
    let (status, out, error) = run(&["info", source]);
    assert_eq!((status, error.as_str()), (Some(0), ""));
    let expected = "\
synthetic/crs/geotiff_projected_vertical.las
  kind         las
  version      1.4
  format       1
  points       50
  x            499991.08 to 500009.39
  y            4399990.91 to 4400009.64
  z            -41.25 to 196.32
  scale        0.01 0.01 0.01
  offset       500000 4400000 0
  epsg         26917
  vertical     5703
  unit         metre (1 m)
  wkt          none
  index        none
  records      LASF_Projection 34735, 56 bytes, GeoKeyDirectoryTag

catalog
  sources      1
  points       50
  x            499991.08 to 500009.39
  y            4399990.91 to 4400009.64
  z            -41.25 to 196.32
  epsg         26917
  vertical     5703
  unit         metre (1 m)
  wkt          none
";
    assert_eq!(out, expected);
}

/// Warnings go to standard error, in both forms, and the command succeeds; so
/// does the count of DM-39, once.
#[test]
fn warnings_go_to_standard_error() {
    for arguments in [
        &["info", "synthetic/defects/vlr_count_too_large.las"][..],
        &[
            "info",
            "--json",
            "synthetic/defects/vlr_count_too_large.las",
        ],
    ] {
        let (status, out, error) = run(arguments);
        assert_eq!(status, Some(0));
        assert!(!out.contains("warning"), "{out}");
        assert_eq!(
            error,
            "warning: synthetic/defects/vlr_count_too_large.las: the header counts 3 \
             variable-length records, 1 fit before the point data and are read\n"
        );
    }
    let (_, _, error) = run(&["info", "synthetic/crs"]);
    // One of the files has a WKT too long to be parsed (D75).
    assert_eq!(error.lines().count(), 2, "{error}");
    assert!(error.contains("wkt_evlr_long.las: the WKT"), "{error}");
    assert!(error.contains("16 sources differ from it"), "{error}");
}

#[test]
fn exit_statuses_and_streams_of_failures() {
    for (arguments, status, part) in [
        (&["info", "README.md"][..], 1, "README.md"),
        (&["info", "no/such", "README.md"], 1, "README.md"),
        (&["info", "no/such.vpc"], 1, "no/such.vpc"),
        (
            &["info", "synthetic/edges/tiles.vpc", "lasr/Example.las"],
            1,
            ".vpc",
        ),
        (
            &["info", "lasr/Example.las", "./lasr/Example.las"],
            1,
            "Example.las",
        ),
        (&["info"], 2, "at least one source"),
        (&["info", "gs://bucket/a.laz"], 2, "gs"),
        (&["inof"], 2, "unknown command `inof`"),
        (&[], 2, "no command"),
    ] {
        let (given, out, error) = run(arguments);
        assert_eq!(given, Some(status), "{arguments:?}: {error}");
        assert_eq!(out, "", "{arguments:?}");
        assert!(error.starts_with("error: "), "{error}");
        assert!(error.contains(part), "{error}");
    }
}

/// The help names every kind of source and every scheme that the messages of a
/// source of another kind or scheme do, so that no list falls behind.
#[test]
fn the_help_names_every_kind_of_source() {
    let (_, help, _) = run(&["help"]);
    let help: Vec<&str> = help
        .split(|c: char| !(c.is_alphanumeric() || c == '.'))
        .collect();
    for (source, start, count) in [
        ("README.md", "an input is a ", 5),
        ("gs://bucket/a.laz", "lasrust reads ", 3),
    ] {
        let (_, _, error) = run(&["info", source]);
        let (_, list) = error.lines().next().unwrap().split_once(start).unwrap();
        let passed_over = ["or", "and", "a", "an", "file", "locations"];
        let names: Vec<&str> = list
            .split([' ', ','])
            .filter(|word| !word.is_empty() && !passed_over.contains(word))
            .collect();
        assert_eq!(names.len(), count, "{names:?}");
        for name in names {
            let is_named = |word: &&str| {
                let word = word.trim_matches('.');
                word.eq_ignore_ascii_case(name.trim_matches('.'))
            };
            assert!(help.iter().any(is_named), "{name}");
        }
    }
}

/// A signed URL is refused, or fails, without its query string or its password
/// (IO-4), also one that lost its scheme and is taken for a local path, as an
/// argument or as the `href` of a VPC.
#[test]
fn no_message_holds_a_query_string() {
    for arguments in [
        &["info", "http://u:secret@127.0.0.1:1/a.laz?sig=secret"][..],
        &["info", "ftp://127.0.0.1/a.laz?sig=secret"],
        &["http://127.0.0.1:1/a.laz?sig=secret"],
        &["version", "http://127.0.0.1:1/a.laz?sig=secret"],
        &["info", "--json=secret", "a.las"],
        &[
            "info",
            "bucket.s3.amazonaws.com/a.laz?X-Amz-Signature=secret",
        ],
        &["info", "//127.0.0.1/a.laz?sig=secret"],
        &["info", "htps:/h/a.laz?sig=secret"],
        &["info", "u:secret@h/a.laz"],
        &["info", "u:se?cret@h/a.laz?x=@secret"],
        &["info", "https://h:secret/a.laz"],
        &["info", "https://u:secret/a.laz"],
        &["info", "http://[::1]:secret/a.laz"],
    ] {
        let (status, out, error) = run(arguments);
        assert!(matches!(status, Some(1 | 2)), "{arguments:?}");
        assert!(
            !out.contains("secret") && !error.contains("secret"),
            "{error}"
        );
    }
}

/// What is left out of the name of a file that cannot be opened is said; the
/// name of one that is there is whole, whatever it holds.
#[test]
fn a_name_is_cut_only_when_the_file_cannot_be_opened() {
    let (_, _, error) = run(&["info", "no/a.laz?sig=secret"]);
    assert!(error.contains("cannot open no/a.laz: "), "{error}");
    assert!(error.contains("a part of the name"), "{error}");
    let (_, _, error) = run(&["info", "no/such.las"]);
    assert!(!error.contains("a part of the name"), "{error}");
    let dir = Scratch::new();
    dir.changed("synthetic/crs/none.las", "u@v.las", |_| {});
    let output = lasrust(&dir.0, &["info", "u@v.las"]);
    assert!(output.stdout.starts_with(b"u@v.las\n"));
    // And of a VPC, whose file names its tiles.
    dir.vpc("a.vpc", "h.example/a.laz?sig=secret", "");
    let output = lasrust(&dir.0, &["info", "a.vpc"]);
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        error.contains("a.laz") && !error.contains("secret"),
        "{error}"
    );
}

/// A file that is there is no URL without its scheme: it is named whole when it
/// cannot be opened, so that it can be found among thousands (IO-44). So is a
/// link to nothing that a directory holds.
#[cfg(unix)]
#[test]
fn a_file_that_is_there_is_named_whole() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = Scratch::new();
    let run = dir.0.join("run #3@x");
    fs::create_dir(&run).unwrap();
    dir.changed("synthetic/crs/none.las", "run #3@x/tile?1.las", |_| {});
    let error = |source: &str| {
        let output = lasrust(&dir.0, &["info", source]);
        assert_eq!(output.status.code(), Some(1), "{source}");
        String::from_utf8(output.stderr).unwrap()
    };
    symlink("gone", run.join("tile#7?.las")).unwrap();
    let message = error("run #3@x");
    assert!(
        message.contains("cannot open run #3@x/tile#7?.las: No such"),
        "{message}"
    );
    assert!(!message.contains("a part of the name"), "{message}");
    fs::remove_file(run.join("tile#7?.las")).unwrap();
    // Not a regular file, named by a VPC.
    fs::create_dir(run.join("d?.las")).unwrap();
    dir.vpc("a.vpc", "run #3@x/d?.las", "");
    let message = error("a.vpc");
    assert!(
        message.contains("cannot open run #3@x/d?.las: it is not"),
        "{message}"
    );
    // Not allowed; who runs the tests as root may read it all the same.
    let closed = run.join("b?.las");
    fs::copy(run.join("tile?1.las"), &closed).unwrap();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(&closed).is_err() {
        for source in ["run #3@x", "run #3@x/b?.las"] {
            let message = error(source);
            assert!(
                message.contains("cannot open run #3@x/b?.las: Permission"),
                "{message}"
            );
            assert!(!message.contains("a part of the name"), "{message}");
        }
    }
    // One that is typed and is not there is cut, as is a name too long for
    // one, which a signed URL often is.
    let long = format!("h/a.laz?sig=secret{}", "x".repeat(300));
    for typed in [
        "run #3@x/no.las?secret",
        "run #3@x/tile?1.las/secret",
        &long,
    ] {
        let message = error(typed);
        assert!(message.contains("a part of the name"), "{message}");
        assert!(!message.contains("secret"), "{message}");
    }
}

/// A scratch directory, removed when it is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("lasrust-cli-{}-{n}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// Writes a copy of a fixture, changed.
    fn changed(&self, fixture: &str, name: &str, change: impl FnOnce(&mut Vec<u8>)) {
        let mut bytes = fs::read(repository().join("tests/data").join(fixture)).unwrap();
        change(&mut bytes);
        fs::write(self.0.join(name), bytes).unwrap();
    }

    /// Writes a VPC of one feature that counts 50 points, the box of the files
    /// of `synthetic/crs`, with more properties.
    fn vpc(&self, name: &str, href: &str, properties: &str) {
        let text = format!(
            r#"{{"type": "FeatureCollection", "features": [{{"type": "Feature",
            "stac_version": "1.0.0", "assets": {{"data": {{"href": "{href}"}}}},
            "properties": {{"pc:count": 50, "proj:bbox":
            [499991.08, 4399990.91, -41.25, 500009.39, 4400009.64, 196.32]{properties}}}}}]}}"#
        );
        fs::write(self.0.join(name), text).unwrap();
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What a file holds cannot act on the terminal: the text and the warnings
/// show it escaped, the JSON as JSON escapes it.
#[test]
fn the_text_of_a_file_does_not_act_on_the_terminal() {
    let dir = Scratch::new();
    dir.changed("synthetic/crs/geotiff_projected.las", "a.las", |bytes| {
        // The user ID of the first record, 2 bytes after the header of 375.
        bytes[375 + 2..375 + 6].copy_from_slice(b"\x1b[2J");
    });
    let shown = lasrust(&dir.0, &["info", "a.las"]);
    assert!(shown.status.success());
    let text = String::from_utf8(shown.stdout).unwrap();
    assert!(
        !text.contains('\x1b') && text.contains(r"\u{1b}[2J"),
        "{text}"
    );
    let json = lasrust(&dir.0, &["info", "--json", "a.las"]);
    let json = String::from_utf8(json.stdout).unwrap();
    assert!(json.contains(r"\u001b[2J"), "{json}");
    // The name of an extra-bytes attribute, in a warning.
    dir.changed("lasr/malformed_extrabytes.las", "b.las", |bytes| {
        let at = bytes.windows(6).position(|w| w == b"TestEB").unwrap();
        bytes[at..at + 4].copy_from_slice(b"\x1b[2J");
    });
    let shown = lasrust(&dir.0, &["info", "b.las"]);
    let error = String::from_utf8(shown.stderr).unwrap();
    assert!(
        !error.contains('\x1b') && error.contains(r"\u{1b}[2JEB"),
        "{error}"
    );
}

/// The same of everything else that a file or its name gives: the name of the
/// file, a description, the name of a unit, a WKT. The characters are DEL, a
/// one-character CSI, the change of direction, and one that is not UTF-8,
/// which becomes U+FFFD. The JSON holds none of them as they are, and is read
/// back as what they were.
#[test]
fn nothing_that_a_file_gives_acts_in_either_form() {
    let dir = Scratch::new();
    let acts = "\u{7f}\u{9b}\u{202e}";
    dir.changed("synthetic/crs/geotiff_projected.las", "a.las", |bytes| {
        // The description of the first record, after its header of 22 bytes.
        let at = 375 + 22;
        bytes[at..at + 32].fill(0);
        bytes[at] = b'd';
        bytes[at + 1..at + 1 + acts.len()].copy_from_slice(acts.as_bytes());
        bytes[at + 1 + acts.len()] = 0xff;
    });
    let wkt = format!(r#"PROJCS[\"n{acts}\",GEOGCS[\"g\"],UNIT[\"u{acts}\",0.5]]"#);
    dir.vpc("a.vpc", "a.las", &format!(r#", "proj:wkt2": "{wkt}""#));
    let escaped = r"\u{7f}\u{9b}\u{202e}";
    let output = lasrust(&dir.0, &["info", "a.vpc"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(!text.contains(['\u{7f}', '\u{9b}', '\u{202e}']), "{text}");
    for part in [
        format!(", d{escaped}\u{fffd}\n"),
        format!("  unit         u{escaped} (0.5 m)\n"),
        format!("PROJCS[\"n{escaped}\""),
    ] {
        assert!(text.contains(&part), "{part} in {text}");
    }
    let json = lasrust(&dir.0, &["info", "--json", "a.vpc"]).stdout;
    let json = String::from_utf8(json).unwrap();
    assert!(!json.contains(['\u{7f}', '\u{9b}', '\u{202e}']), "{json}");
    let escaped = r"\u007f\u009b\u202e";
    assert_eq!(json.matches(escaped).count(), 1 + 2 * 3, "{json}");
    assert!(json.contains(&format!("\"d{escaped}\u{fffd}\"")), "{json}");
    assert!(json.contains("\"factor\": 0.5"), "{json}");
}

/// A name with a character that acts, where the file system allows one.
#[cfg(unix)]
#[test]
fn the_name_of_a_file_does_not_act() {
    let dir = Scratch::new();
    dir.changed("synthetic/crs/none.las", "a\u{1b}[2J.las", |_| {});
    let text = lasrust(&dir.0, &["info", "a\u{1b}[2J.las"]).stdout;
    assert!(text.starts_with(br"a\u{1b}[2J.las"));
}

/// The factor of a unit is the CRS's: that of the US survey foot.
#[test]
fn the_unit_of_a_crs_in_feet() {
    let dir = Scratch::new();
    dir.changed("synthetic/crs/none.las", "a.las", |_| {});
    let path = repository().join("tests/data/wkt/gdal_2263_wkt1.wkt");
    let wkt = fs::read_to_string(path).unwrap().replace('"', "\\\"");
    dir.vpc("a.vpc", "a.las", &format!(r#", "proj:wkt2": "{wkt}""#));
    let json = String::from_utf8(lasrust(&dir.0, &["info", "--json", "a.vpc"]).stdout).unwrap();
    assert!(json.contains("\"horizontal_epsg\": 2263"), "{json}");
    assert!(json.contains("\"factor\": 0.304800609601219"), "{json}");
    assert!(json.contains("\"name\": \"US survey foot\""), "{json}");
}

/// The length of a record that is cut at the point data is what is read of it
/// (CL-4).
#[test]
fn a_record_that_is_cut_has_the_length_kept() {
    let dir = Scratch::new();
    dir.changed(
        "synthetic/crs/geotiff_projected_vertical.las",
        "a.las",
        |bytes| {
            // The length its header gives, 56, at 20.
            bytes[375 + 20..375 + 22].copy_from_slice(&500u16.to_le_bytes());
        },
    );
    let output = lasrust(&dir.0, &["info", "a.las"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("LASF_Projection 34735, 56 bytes"), "{text}");
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("500 bytes long"), "{error}");
}

/// The edges of Z are not checked when the catalog is built (IO-44): one that
/// is not a number is `null` in the JSON, which stays JSON, and does not hide
/// that of another source.
#[test]
fn an_edge_that_is_not_a_number_is_null() {
    let dir = Scratch::new();
    let zmax = 211; // of the header
    dir.changed("synthetic/edges/tiles/west.las", "a.las", |bytes| {
        bytes[zmax..zmax + 8].copy_from_slice(&f64::NAN.to_le_bytes());
    });
    dir.changed("synthetic/edges/tiles/east.las", "b.las", |_| {});
    let json = String::from_utf8(lasrust(&dir.0, &["info", "--json", "a.las"]).stdout).unwrap();
    assert_eq!(json.matches("null\n").count(), 2, "{json}");
    let text = String::from_utf8(lasrust(&dir.0, &["info", "a.las", "b.las"]).stdout).unwrap();
    assert!(
        text.contains("  z            100.35000000000001 to NaN\n"),
        "{text}"
    );
    assert!(text.contains("  z            100.08 to 120\n"), "{text}");
}

/// Warnings are bounded over the catalog, those of extended records that only
/// `info` lists among them: 4 of a kind, then the count of the others (IO-47).
#[test]
fn warnings_of_many_files_are_bounded() {
    let dir = Scratch::new();
    for i in 0..12 {
        dir.changed(
            "synthetic/crs/wkt_vlr.las",
            &format!("{i:02}.las"),
            bad_extended_keys,
        );
    }
    let output = lasrust(&dir.0, &["info", "."]);
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        error.matches("counts 3 keys and holds 1").count(),
        4,
        "{error}"
    );
    assert!(
        error.contains("8 more warnings of the kind GeoKeysTruncated"),
        "{error}"
    );
    assert_eq!(error.lines().count(), 5, "{error}");
}

/// Files that cannot be read do not hide the others (D104): those of a
/// directory, and those that the command line names, a mistyped one among them
/// (D164). Each is named on standard error and in the JSON, in the order of the
/// sources, the totals are of the others, and the exit status is 1.
#[test]
fn files_that_cannot_be_read_do_not_hide_the_others() {
    let dir = Scratch::new();
    dir.changed("synthetic/crs/none.las", "a.las", |_| {});
    dir.changed("synthetic/crs/none.las", "d.las", |_| {});
    for bad in ["b.las", "c.las"] {
        dir.changed("synthetic/crs/none.las", bad, |bytes| bytes.truncate(100));
    }
    for (sources, gone) in [
        (&["."][..], false),
        (&["a.las", "b.las", "c.las", "gone.las", "d.las"], true),
    ] {
        let output = lasrust(&dir.0, &[&["info"], sources].concat());
        let text = String::from_utf8(output.stdout).unwrap();
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(1));
        let named = ["b.las", "c.las", "gone.las"];
        let named = &named[..2 + usize::from(gone)];
        assert_eq!(error.lines().count(), named.len(), "{error}");
        for (line, name) in error.lines().zip(named) {
            assert!(line.starts_with("error: cannot "), "{line}");
            assert_eq!(line.matches(name).count(), 1, "{line}");
        }
        assert_eq!(text.matches("a.las\n").count(), 1, "{text}");
        assert_eq!(text.matches("d.las\n").count(), 1, "{text}");
        let total = format!(
            "\ncatalog\n  sources      2\n  unreadable   {}\n  points       100\n",
            named.len()
        );
        assert!(text.contains(&total), "{text}");
        let output = lasrust(&dir.0, &[&["info", "--json"], sources].concat());
        let json = String::from_utf8(output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(String::from_utf8(output.stderr).unwrap(), error);
        assert!(json.contains("\"point_count\": 100,"), "{json}");
        assert!(json.contains("\"sources\": 2\n"), "{json}");
        let (_, unreadable) = json.split_once("\n  \"unreadable\": [\n").unwrap();
        assert_eq!(
            unreadable.matches("\"error\": \"cannot ").count(),
            named.len()
        );
        assert_eq!(unreadable.matches("\"location\": \"").count(), named.len());
        let places: Vec<_> = named.iter().map(|n| unreadable.find(n)).collect();
        assert!(places.is_sorted() && places[0].is_some(), "{unreadable}");
    }
}

/// Nor does a file whose header counts more points than any holds, which would
/// make their sum too large: the sum is not given, and a warning says why.
#[test]
fn a_point_count_that_is_too_large_does_not_hide_the_others() {
    let dir = Scratch::new();
    dir.changed("synthetic/pdrf6/dataset.laz", "huge.laz", |bytes| {
        bytes[247..255].copy_from_slice(&u64::MAX.to_le_bytes());
    });
    dir.changed("synthetic/pdrf6/dataset.laz", "a.laz", |_| {});
    let sources = ["huge.laz", "a.laz", "gone.las"];
    for json in [&[][..], &["--json"]] {
        let output = lasrust(&dir.0, &[&["info"], &sources[..], json].concat());
        let out = String::from_utf8(output.stdout).unwrap();
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(1));
        let lines: Vec<&str> = error.lines().collect();
        assert_eq!(lines.len(), 2, "{error}");
        let warning = "warning: a.laz: with this source the point counts add up to 2^64 or more";
        assert!(lines.iter().any(|l| l.starts_with(warning)), "{error}");
        assert!(lines.iter().any(|l| l.contains("gone.las")), "{error}");
        if json.is_empty() {
            assert!(
                out.contains("\n  points       18446744073709551615\n"),
                "{out}"
            );
            let total = "\n  sources      2\n  unreadable   1\n  points       not known\n";
            assert!(out.contains(total), "{out}");
        } else {
            assert!(
                out.contains("\"point_count\": 18446744073709551615,"),
                "{out}"
            );
            assert!(
                out.contains("    \"point_count\": null,\n    \"sources\": 2\n"),
                "{out}"
            );
        }
    }
}

/// Nor does a directory that is not there (D167): it is named, in the JSON
/// too, as it was given.
#[test]
fn a_directory_that_is_not_there_does_not_hide_the_others() {
    let sources = ["lasr/Example.las", "no/such/"];
    let (status, out, error) = run(&[&["info"], &sources[..]].concat());
    assert_eq!(status, Some(1));
    assert!(
        error.starts_with("error: cannot open no/such/: "),
        "{error}"
    );
    assert_eq!(error.lines().count(), 1, "{error}");
    assert!(out.starts_with("lasr/Example.las\n"), "{out}");
    assert!(
        out.contains("  sources      1\n  unreadable   1\n"),
        "{out}"
    );
    let (status, out, _) = run(&[&["info", "--json"], &sources[..]].concat());
    assert_eq!(status, Some(1));
    let (_, unreadable) = out.split_once("\n  \"unreadable\": [\n").unwrap();
    assert!(unreadable.contains("\"location\": \"no/such/\""), "{out}");
}

/// When no source is left, the JSON has the form that CL-4 gives, and the text
/// says the same.
#[test]
fn a_source_that_cannot_be_read_alone() {
    let (status, out, _) = run(&["info", "no/such.las"]);
    assert_eq!(status, Some(1));
    let expected = "catalog
  sources      0
  unreadable   1
  points       0
  bounds       none
  epsg         none
  vertical     none
  unit         none
  wkt          none
";
    assert_eq!(out, expected);
    let (status, out, error) = run(&["info", "--json", "no/such.las"]);
    assert_eq!(status, Some(1));
    let message = error
        .strip_prefix("error: ")
        .and_then(|e| e.strip_suffix('\n'))
        .unwrap();
    assert!(message.starts_with("cannot open no/such.las: "), "{error}");
    let expected = format!(
        r#"{{
  "catalog": {{
    "bounds": null,
    "crs": {{
      "horizontal_epsg": null,
      "linear_unit": null,
      "vertical_epsg": null,
      "wkt": ""
    }},
    "point_count": 0,
    "sources": 0
  }},
  "sources": [],
  "unreadable": [
    {{
      "error": "{message}",
      "location": "no/such.las"
    }}
  ]
}}
"#
    );
    assert_eq!(out, expected);
}

/// The name of a source that cannot be read is shown as the message shows it,
/// in the JSON too (CL-4): without what could be a signature when it is not
/// there, and with nothing that acts on the terminal. Such a name may be typed
/// on every platform, whatever its file system allows.
#[test]
fn the_name_of_an_unreadable_source_is_shown_as_its_message_shows_it() {
    let source = "no/a\u{9b}\u{202e}b.las";
    let secret = "h.example/b.las?sig=SECRET";
    for json in [&[][..], &["--json"]] {
        let (status, out, error) =
            run(&[&["info", source, "u:SECRET@h.example/a.las"], json].concat());
        assert_eq!(status, Some(1));
        let shown = format!("{out}{error}");
        assert!(!shown.contains(['\u{9b}', '\u{202e}']), "{shown}");
        assert!(!shown.contains("SECRET"), "{shown}");
        assert!(error.contains(r"no/a\u{9b}\u{202e}b.las"), "{error}");
        assert_eq!(error.lines().count(), 2, "{error}");
        let named = r#""location": "no/a\u009b\u202eb.las""#;
        assert_eq!(out.contains(named), !json.is_empty(), "{out}");
    }
    // As the href of a VPC, which takes no name that acts.
    let dir = Scratch::new();
    dir.vpc("a.vpc", secret, "");
    let output = lasrust(&dir.0, &["info", "--json", "a.vpc"]);
    let shown = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(!shown.contains("SECRET"), "{shown}");
    assert_eq!(shown.matches("b.las").count(), 3, "{shown}");
}

/// The records are part of what is printed: extended records that the header
/// counts and the file does not hold are an error that names the file, though
/// the points could be read (D103).
#[test]
fn extended_records_that_are_not_there_are_an_error() {
    let dir = Scratch::new();
    dir.changed("synthetic/crs/wkt_vlr.las", "a.las", |bytes| {
        // The start of the extended records and their number: LAS 1.4, at 235.
        let end = bytes.len() as u64;
        bytes[235..243].copy_from_slice(&end.to_le_bytes());
        bytes[243..247].copy_from_slice(&1u32.to_le_bytes());
    });
    let output = lasrust(&dir.0, &["info", "a.las"]);
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1), "{error}");
    assert!(output.stdout.starts_with(b"catalog\n  sources      0\n"));
    assert!(
        error.contains("a.las") && error.contains("the header counts 1 extended records"),
        "{error}"
    );
}

/// Adds to a LAS 1.4 file an extended record, a GeoTIFF key directory that
/// counts 3 keys and holds 1, and bytes past the first read of a file.
fn bad_extended_keys(bytes: &mut Vec<u8>) {
    let end = bytes.len() as u64;
    bytes[235..243].copy_from_slice(&end.to_le_bytes());
    bytes[243..247].copy_from_slice(&1u32.to_le_bytes());
    let keys = [1u16, 1, 0, 3, 3072, 0, 1, 26917];
    bytes.extend([0; 2]);
    bytes.extend(b"LASF_Projection\0");
    bytes.extend(34735u16.to_le_bytes());
    bytes.extend((2 * keys.len() as u64).to_le_bytes());
    bytes.extend([0; 32]);
    bytes.extend(keys.iter().flat_map(|k| k.to_le_bytes()));
    bytes.resize(bytes.len() + (70 << 10), 0);
}

/// What is tolerated in an extended record is told once: by the catalog, when
/// it looks for the CRS there, or when the records are listed for `info`
/// alone, the CRS being in an ordinary record. The file is longer than the
/// first read, which else lists them as it opens the file.
#[test]
fn a_warning_of_an_extended_record_is_given_once() {
    for fixture in ["synthetic/crs/none.las", "synthetic/crs/wkt_vlr.las"] {
        let dir = Scratch::new();
        dir.changed(fixture, "a.las", bad_extended_keys);
        let output = lasrust(&dir.0, &["info", "a.las"]);
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains("LASF_Projection 34735, 16 bytes"), "{text}");
        assert!(text.contains("  epsg         26917\n"), "{text}");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            "warning: a.las: the GeoTIFF key directory counts 3 keys and holds 1; the 1 are \
             read\n",
            "{fixture}"
        );
    }
}

/// What a VPC declares stands, and the files give the rest (CL-4, IO-47).
#[test]
fn the_files_of_a_vpc_are_opened_for_what_it_leaves_out() {
    let dir = Scratch::new();
    fs::create_dir(dir.0.join("tiles")).unwrap();
    for tile in ["west.las", "east.las"] {
        let from = format!("synthetic/edges/tiles/{tile}");
        dir.changed(&from, &format!("tiles/{tile}"), |_| {});
    }
    dir.changed("synthetic/edges/tiles.vpc", "a.vpc", |bytes| {
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.contains("\"pc:count\": 113"), "{text}");
        *bytes = text
            .replace("\"pc:count\": 113", "\"pc:count\": 114")
            .into();
    });
    let output = lasrust(&dir.0, &["info", "a.vpc"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("  points       114\n"), "{text}");
    assert!(text.contains("  points       226\n"), "{text}");
    assert!(text.contains("  scale        0.01 0.01 0.01\n"), "{text}");
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!(error.lines().count(), 1, "{error}");
    assert!(
        error.contains("counts 114 points, the header of the file 113"),
        "{error}"
    );
}

/// A reader that closes standard output ends the command without a message;
/// what was asked for was not all given, which the status says.
#[cfg(unix)]
#[test]
fn a_closed_standard_output() {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let mut command = Command::new(env!("CARGO_BIN_EXE_lasrust"));
    command.arg("version").stdout(writer).stderr(Stdio::piped());
    let output = running::output(&mut command);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stderr, b"");
}

/// A result that cannot be written is a failure that says so.
#[cfg(target_os = "linux")]
#[test]
fn a_full_disk() {
    let full = fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_lasrust"));
    command.arg("version").stdout(full).stderr(Stdio::piped());
    let output = running::output(&mut command);
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        error.starts_with("error: cannot write to standard output: "),
        "{error}"
    );
}

/// The files a VPC names by URL are read over HTTP, each with one request,
/// whether the VPC says how many points it holds or its file must be opened to
/// build the catalog: a file is never read twice for `info`, so that what is
/// printed of it is of one file. Nothing of the credentials is printed.
#[cfg(feature = "remote")]
#[test]
fn the_remote_files_of_a_vpc_are_read_once() {
    use std::io::{BufRead, BufReader, Write};
    use std::sync::{Arc, Mutex};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = Arc::clone(&requests);
    let file = fs::read(repository().join("tests/data/synthetic/crs/wkt_evlr.las")).unwrap();
    // Ends with the process of the test.
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let head: Vec<String> = lines
                .by_ref()
                .map_while(Result::ok)
                .take_while(|line| !line.is_empty())
                .collect();
            let Some(first) = head.first() else { continue };
            seen.lock().unwrap().push(first.clone());
            let length = file.len();
            let _ = write!(
                stream,
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-{}/{length}\r\n\
                 Content-Length: {length}\r\nConnection: close\r\n\r\n",
                length - 1
            );
            let _ = stream.write_all(&file);
        }
    });
    let dir = Scratch::new();
    let href = format!("http://u:secret@127.0.0.1:{port}/a.las?sig=secret");
    dir.vpc("a.vpc", &href, "");
    let declared = fs::read_to_string(dir.0.join("a.vpc")).unwrap();
    let silent = declared.replace("\"pc:count\": 50, ", "");
    assert_ne!(declared, silent);
    fs::write(dir.0.join("b.vpc"), silent).unwrap();
    for vpc in ["a.vpc", "b.vpc"] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_lasrust"));
        // No proxy of the machine that runs the tests.
        for name in ["http_proxy", "HTTP_PROXY", "all_proxy", "ALL_PROXY"] {
            command.env_remove(name);
        }
        command.args(["info", vpc]).current_dir(&dir.0);
        let output = running::output(command.stdout(Stdio::piped()).stderr(Stdio::piped()));
        let text = String::from_utf8(output.stdout).unwrap();
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(0), "{error}");
        assert!(
            text.starts_with(&format!("http://127.0.0.1:{port}/a.las\n")),
            "{text}"
        );
        assert!(text.contains("LASF_Projection 2112, 616 bytes"), "{text}");
        assert!(
            !text.contains("secret") && !error.contains("secret"),
            "{text}{error}"
        );
        let made = std::mem::take(&mut *requests.lock().unwrap());
        assert_eq!(made, ["GET /a.las?sig=secret HTTP/1.1"], "{vpc}");
    }
}

/// The count of an EPT dataset that `ept.json` does not give is `null`, and in
/// the text not known; a dataset has no version (CL-4).
#[test]
fn a_dataset_that_does_not_count_its_points_has_no_count() {
    let scratch = Scratch::new();
    let from = repository().join("tests/data/synthetic/pdrf6/ept");
    for name in ["ept-hierarchy/0-0-0-0.json", "ept-data/0-0-0-0.laz"] {
        let to = scratch.0.join(name);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(from.join(name), to).unwrap();
    }
    let info = fs::read_to_string(from.join("ept.json")).unwrap();
    let without = info.replace("\"points\": 3002,", "");
    assert_ne!(info, without);
    fs::write(scratch.0.join("ept.json"), without).unwrap();
    let json = lasrust(&scratch.0, &["info", "--json", "ept.json"]);
    let json = String::from_utf8(json.stdout).unwrap();
    assert_eq!(json.matches("\"point_count\": null").count(), 2, "{json}");
    assert!(!json.contains("\"version\""), "{json}");
    let text = lasrust(&scratch.0, &["info", "ept.json"]);
    let text = String::from_utf8(text.stdout).unwrap();
    assert_eq!(text.matches("  points       not known\n").count(), 2);
    assert!(!text.contains("version"), "{text}");
}

/// What is wrong with the probe tile of a dataset is told, as it is of a file
/// (IO-47).
#[test]
fn the_warnings_of_the_probe_tile_are_told() {
    let dir = Scratch::new();
    let ept = "synthetic/pdrf6/ept";
    for part in ["ept-hierarchy", "ept-data"] {
        fs::create_dir(dir.0.join(part)).unwrap();
    }
    for name in ["ept.json", "ept-hierarchy/0-0-0-0.json"] {
        dir.changed(&format!("{ept}/{name}"), name, |_| {});
    }
    let tile = "ept-data/0-0-0-0.laz";
    dir.changed(&format!("{ept}/{tile}"), tile, |bytes| {
        bytes[100..104].copy_from_slice(&6u32.to_le_bytes());
    });
    for source in ["ept.json", tile] {
        let output = lasrust(&dir.0, &["info", source]);
        assert_eq!(output.status.code(), Some(0));
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(error.lines().count(), 1, "{source}: {error}");
        let told = "0-0-0-0.laz: the header counts 6 variable-length records, 3 fit";
        assert!(error.contains(told), "{source}: {error}");
    }
}

/// A dataset in whose first 1,000 pages no tile is found (D157) is named by its
/// `ept.json`, once, in the JSON as on standard error.
#[test]
fn a_dataset_whose_search_met_a_limit_is_named() {
    let dir = Scratch::new();
    dir.changed("synthetic/pdrf6/ept/ept.json", "ept.json", |_| {});
    fs::create_dir(dir.0.join("ept-hierarchy")).unwrap();
    let page = |key: &str, text: &str| {
        fs::write(dir.0.join(format!("ept-hierarchy/{key}.json")), text).unwrap();
    };
    let mut root = r#"{"0-0-0-0":0"#.to_owned();
    for x in 0..1000 {
        let key = format!("12-{x}-0-0");
        root += &format!(r#","{key}":-1"#);
        page(&key, &format!(r#"{{"{key}":0}}"#));
    }
    page("0-0-0-0", &(root + "}"));
    for json in [false, true] {
        let arguments = ["info", "ept.json", "--json"];
        let output = lasrust(&dir.0, &arguments[..2 + usize::from(json)]);
        assert_eq!(output.status.code(), Some(1));
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(
            error.starts_with("error: cannot read ept.json: "),
            "{error}"
        );
        assert!(error.contains("in 1000 pages of its hierarchy"), "{error}");
        assert_eq!(error.lines().count(), 1, "{error}");
        assert_eq!(error.matches("ept.json").count(), 1, "{error}");
        let out = String::from_utf8(output.stdout).unwrap();
        if json {
            assert!(out.contains("\"location\": \"ept.json\""), "{out}");
            assert!(out.contains("\"error\": \"cannot read ept.json: "), "{out}");
        } else {
            assert!(
                out.contains("  sources      0\n  unreadable   1\n"),
                "{out}"
            );
        }
    }
}

/// Of the extra-bytes descriptors of a file the first 1 MiB are read (D166):
/// `lasrust info` says so once, in both forms, and names the file.
#[test]
fn descriptors_that_are_not_read_are_told() {
    let dir = Scratch::new();
    let count = 5_500;
    dir.changed("synthetic/formats/las1.4_pdrf6.las", "a.las", |bytes| {
        let mut data = bytes[..375].to_vec();
        for first in (0..count).step_by(341) {
            let last = count.min(first + 341);
            data.extend(b"\0\0LASF_Spec\0\0\0\0\0\0\0");
            data.extend(4u16.to_le_bytes());
            data.extend(((last - first) as u16 * 192).to_le_bytes());
            data.extend([0; 32]);
            for i in first..last {
                let mut d = [0; 192];
                d[2] = 1;
                let name = format!("d{i}");
                d[4..4 + name.len()].copy_from_slice(name.as_bytes());
                data.extend(d);
            }
        }
        let points = data.len() as u32;
        data.resize(data.len() + 100 * (30 + count), 0);
        data[96..100].copy_from_slice(&points.to_le_bytes());
        data[100..104].copy_from_slice(&(count.div_ceil(341) as u32).to_le_bytes());
        data[105..107].copy_from_slice(&(30 + count as u16).to_le_bytes());
        *bytes = data;
    });
    for arguments in [&["info", "a.las"][..], &["info", "--json", "a.las"]] {
        let output = lasrust(&dir.0, arguments);
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            "warning: a.las: the file describes 5500 extra-bytes attributes, and the first 5461 \
             are read, the most that are; the others cannot be used by name: their bytes are \
             carried unread as 'extrabytes_5461', and a copy of the file keeps them and their \
             descriptors, but one merged from several files the bytes alone\n"
        );
    }
}

/// Of several GeoTIFF key directories `lasrust info` gives the CRS of the first,
/// and says that a later one disagrees (D155).
#[test]
fn key_directories_that_disagree_are_told() {
    let dir = Scratch::new();
    let words = [1u16, 1, 0, 1, 3072, 0, 1, 32617];
    dir.changed("synthetic/crs/geotiff_projected.las", "a.las", |bytes| {
        let points = u32::from_le_bytes(bytes[96..100].try_into().unwrap());
        let count = u32::from_le_bytes(bytes[100..104].try_into().unwrap());
        let mut record = b"\0\0LASF_Projection\0".to_vec();
        record.extend(34735u16.to_le_bytes());
        record.extend(16u16.to_le_bytes());
        record.extend([0; 32]);
        record.extend(words.iter().flat_map(|w| w.to_le_bytes()));
        bytes[96..100].copy_from_slice(&(points + record.len() as u32).to_le_bytes());
        bytes[100..104].copy_from_slice(&(count + 1).to_le_bytes());
        bytes.splice(points as usize..points as usize, record);
    });
    let output = lasrust(&dir.0, &["info", "a.las"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("  epsg         26917\n"), "{text}");
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "warning: a.las: the file holds several GeoTIFF key directories that disagree: the first \
         is the CRS of the file, EPSG:26917; a later one gives EPSG:32617\n"
    );
}

/// A LAZ file that is cut short is told on standard error, once, with and
/// without `--json`, and is printed as before (D178).
#[test]
fn a_laz_file_that_is_cut_short_is_told() {
    let dir = Scratch::new();
    let laz = "synthetic/pdrf6/dataset.laz";
    dir.changed(laz, "sound.laz", |_| {});
    let mut told = String::new();
    dir.changed(laz, "a.laz", |bytes| {
        let points = u32::from_le_bytes(bytes[96..100].try_into().unwrap()) as usize;
        let table = i64::from_le_bytes(bytes[points..points + 8].try_into().unwrap()) as usize;
        bytes.truncate(table - 100);
        told = format!(
            "warning: a.laz: it seems to be cut short, as by a broken download, or the offset of \
             its chunk table is damaged: the table should be at byte {table}, and the file has {} \
             bytes; reading its points may fail\n",
            table - 100
        );
    });
    for form in [&["info"][..], &["info", "--json"]] {
        let of = |file: &str| lasrust(&dir.0, &[form, &[file]].concat());
        let (cut, sound) = (of("a.laz"), of("sound.laz"));
        assert_eq!(cut.status.code(), Some(0));
        assert_eq!(String::from_utf8(cut.stderr).unwrap(), told);
        assert!(sound.stderr.is_empty());
        let printed = String::from_utf8(cut.stdout).unwrap();
        let expected = String::from_utf8(sound.stdout).unwrap();
        assert_eq!(printed, expected.replace("sound.laz", "a.laz"));
    }
}

/// Of a COPC file that is cut, and so refused, the error is all that is told.
#[test]
fn a_copc_file_that_is_cut_short_is_told_once() {
    let dir = Scratch::new();
    dir.changed("synthetic/pdrf6/dataset.copc.laz", "a.copc.laz", |bytes| {
        bytes.truncate(20_000);
    });
    let output = lasrust(&dir.0, &["info", "a.copc.laz"]);
    assert_eq!(output.status.code(), Some(1));
    let printed = String::from_utf8(output.stdout).unwrap();
    let named = "catalog\n  sources      0\n  unreadable   1\n";
    assert!(printed.starts_with(named), "{printed}");
    let told = String::from_utf8(output.stderr).unwrap();
    assert_eq!(told.lines().count(), 1, "{told}");
    assert!(told.contains("the file ends at 20000"), "{told}");
}
