//! `lasr info` and `lasr version` as a user runs them (CL-1 to CL-4): the
//! golden files of `lasr info --json` for every fixture, the exit statuses and
//! what goes to which stream.
//!
//! The golden files, `tests/golden/info`, are this project's own: they hold
//! what `lasr info --json` prints, run in `tests/data` (in the data directory
//! for those under `large/`), and `tools/reference/run.sh info` compares them
//! with `pdal info`. After a change that is meant:
//!
//! ```sh
//! LASR_RS_BLESS=1 cargo test -p lasr-cli --test info
//! ```
//!
//! writes them again (add `-- --include-ignored` for the large ones), to be
//! read in the diff and checked with `run.sh info` before they are committed.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

/// The fixtures that `lasr info` refuses: they have no golden file. Each with
/// the reason, and a part of the message it gives, which is checked: a fixture
/// that can be opened one day needs a golden file.
const REFUSED: &[(&str, &str, &str)] = &[
    (
        "lasr/bcts/bcts.vpc",
        "its tiles are in the data directory: its golden file is large/lasr/bcts/bcts.vpc.json",
        "bcts_1.laz",
    ),
    (
        "lasr/ept-test-multi/ept.json",
        "EPT sources come with the second half of P1-11",
        "ept.json",
    ),
    (
        "synthetic/pdrf6/ept/ept.json",
        "EPT sources come with the second half of P1-11",
        "ept.json",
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

/// Runs `lasr` in a directory.
fn lasr(directory: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lasr"))
        .args(arguments)
        .current_dir(directory)
        .stdin(Stdio::null())
        .output()
        .expect("lasr does not start")
}

/// Runs `lasr` in `tests/data`: its exit status, standard output and standard
/// error.
fn run(arguments: &[&str]) -> (Option<i32>, String, String) {
    let output = lasr(&repository().join("tests/data"), arguments);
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

/// Compares what `lasr info --json` prints for each source, run in `data`,
/// with its golden file under `golden`, or writes it with `LASR_RS_BLESS`.
/// The differences.
fn compare(data: &Path, golden: &Path, sources: &[&str]) -> Vec<String> {
    let bless = std::env::var_os("LASR_RS_BLESS").is_some();
    let mut faults = Vec::new();
    for source in sources {
        let output = lasr(data, &["info", "--json", source]);
        let printed = String::from_utf8(output.stdout).unwrap();
        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr).into_owned();
            faults.push(format!("{source}: {error}"));
            continue;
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
        if [".las", ".laz", ".vpc"].iter().any(|e| file.ends_with(e)) {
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
        if status != Some(1) || !out.is_empty() || !error.contains(part) {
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
        "\n{}\nthe head of crates/lasr-cli/tests/info.rs says how to write the golden files\n",
        faults.join("\n")
    );
}

#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_have_golden_files() {
    let data = PathBuf::from(std::env::var_os("LASR_RS_DATA").expect("LASR_RS_DATA"));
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
            "lasr {} (remote: {remote})\nfollows lasR v0.23, commit {commit}\n",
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
    assert_eq!(error.lines().count(), 1, "{error}");
    assert!(error.contains("15 sources differ from it"), "{error}");
}

#[test]
fn exit_statuses_and_streams_of_failures() {
    for (arguments, status, part) in [
        (&["info", "no/such.las"][..], 1, "no/such.las"),
        (&["info", "README.md"], 1, "README.md"),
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
        // One bad source: nothing is printed of the good one.
        (
            &["info", "lasr/Example.las", "synthetic/las15/pdrf6.las"],
            1,
            "1.5",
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

/// A signed URL is refused, or fails, without its query string or its password
/// (IO-4).
#[test]
fn no_message_holds_a_query_string() {
    for arguments in [
        &["info", "http://u:secret@127.0.0.1:1/a.laz?sig=secret"][..],
        &["info", "ftp://127.0.0.1/a.laz?sig=secret"],
        &["http://127.0.0.1:1/a.laz?sig=secret"],
        &["version", "http://127.0.0.1:1/a.laz?sig=secret"],
        &["info", "--json=secret", "a.las"],
    ] {
        let (status, out, error) = run(arguments);
        assert!(matches!(status, Some(1 | 2)), "{arguments:?}");
        assert!(
            !out.contains("secret") && !error.contains("secret"),
            "{error}"
        );
    }
}

/// A scratch directory, removed when it is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("lasr-cli-{}-{n}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// Writes a copy of a fixture, changed.
    fn changed(&self, fixture: &str, name: &str, change: impl FnOnce(&mut Vec<u8>)) {
        let mut bytes = fs::read(repository().join("tests/data").join(fixture)).unwrap();
        change(&mut bytes);
        fs::write(self.0.join(name), bytes).unwrap();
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
    let shown = lasr(&dir.0, &["info", "a.las"]);
    assert!(shown.status.success());
    let text = String::from_utf8(shown.stdout).unwrap();
    assert!(
        !text.contains('\x1b') && text.contains(r"\u{1b}[2J"),
        "{text}"
    );
    let json = lasr(&dir.0, &["info", "--json", "a.las"]);
    let json = String::from_utf8(json.stdout).unwrap();
    assert!(json.contains(r"\u001b[2J"), "{json}");
    // The name of an extra-bytes attribute, in a warning.
    dir.changed("lasr/malformed_extrabytes.las", "b.las", |bytes| {
        let at = bytes.windows(6).position(|w| w == b"TestEB").unwrap();
        bytes[at..at + 4].copy_from_slice(b"\x1b[2J");
    });
    let shown = lasr(&dir.0, &["info", "b.las"]);
    let error = String::from_utf8(shown.stderr).unwrap();
    assert!(
        !error.contains('\x1b') && error.contains(r"\u{1b}[2JEB"),
        "{error}"
    );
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
    let json = String::from_utf8(lasr(&dir.0, &["info", "--json", "a.las"]).stdout).unwrap();
    assert_eq!(json.matches("null\n").count(), 2, "{json}");
    let text = String::from_utf8(lasr(&dir.0, &["info", "a.las", "b.las"]).stdout).unwrap();
    assert!(
        text.contains("  z            100.35000000000001 to NaN\n"),
        "{text}"
    );
    assert!(text.contains("  z            100.08 to 120\n"), "{text}");
}

/// The records are part of what is printed: extended records that the header
/// counts and the file does not hold are an error that names the file, though
/// the points could be read (OQ-71).
#[test]
fn extended_records_that_are_not_there_are_an_error() {
    let dir = Scratch::new();
    dir.changed("synthetic/crs/wkt_vlr.las", "a.las", |bytes| {
        // The start of the extended records and their number: LAS 1.4, at 235.
        let end = bytes.len() as u64;
        bytes[235..243].copy_from_slice(&end.to_le_bytes());
        bytes[243..247].copy_from_slice(&1u32.to_le_bytes());
    });
    let output = lasr(&dir.0, &["info", "a.las"]);
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1), "{error}");
    assert!(output.stdout.is_empty());
    assert!(
        error.contains("a.las") && error.contains("the header counts 1 extended records"),
        "{error}"
    );
}

/// What is tolerated in an extended record is told once: by the catalog, when
/// it looks for the CRS there, or when the records are listed for `info`
/// alone, the CRS being in an ordinary record. The file is longer than the
/// first read, which else lists them as it opens the file.
#[test]
fn a_warning_of_an_extended_record_is_given_once() {
    for fixture in ["synthetic/crs/none.las", "synthetic/crs/wkt_vlr.las"] {
        let dir = Scratch::new();
        dir.changed(fixture, "a.las", |bytes| {
            let end = bytes.len() as u64;
            bytes[235..243].copy_from_slice(&end.to_le_bytes());
            bytes[243..247].copy_from_slice(&1u32.to_le_bytes());
            // A GeoTIFF key directory that counts 3 keys and holds 1.
            let keys = [1u16, 1, 0, 3, 3072, 0, 1, 26917];
            bytes.extend([0; 2]);
            bytes.extend(b"LASF_Projection\0");
            bytes.extend(34735u16.to_le_bytes());
            bytes.extend((2 * keys.len() as u64).to_le_bytes());
            bytes.extend([0; 32]);
            bytes.extend(keys.iter().flat_map(|k| k.to_le_bytes()));
            bytes.resize(bytes.len() + (70 << 10), 0);
        });
        let output = lasr(&dir.0, &["info", "a.las"]);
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
    let output = lasr(&dir.0, &["info", "a.vpc"]);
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
    let output = Command::new(env!("CARGO_BIN_EXE_lasr"))
        .arg("version")
        .stdout(writer)
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stderr, b"");
}
