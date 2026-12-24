//! `lasr plan` and the checks of `lasr run` as a user runs them (section 9,
//! EN-10, EN-17): the golden files of plans, the options, the exit statuses and
//! what goes to which stream.
//!
//! The golden files, `tests/golden/plan`, are this project's own: what
//! `lasr plan --json` prints for pipelines of the corpus, run in `tests/data` (in
//! the data directory for those under `large/`) with one thread and 4 GiB, so that
//! nothing of the machine is in them. After a change that is meant:
//!
//! ```sh
//! LASR_RS_BLESS=1 cargo test -p lasr-cli --test plan -- --include-ignored
//! ```
//!
//! writes them again, to be read in the diff before they are committed.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

/// Cases on fixtures of the repository: each mode, kind of source and way to
/// cut a run, with buffers, queries, depth limits and output files.
const CASES: &[&str] = &[
    "hw_minimal_keys",
    "info_example",
    "nothing_read",
    "rasterize_cell_lines_per_chunk",
    "rasterize_window_chunks",
    "reader_copc_depth",
    "reader_ept_depth",
    "reader_head_buffer",
    "remove_attributes",
    "summarise_copc_buffer",
    "summarise_copc_chunks",
    "summarise_edges_tiles",
    "summarise_edges_vpc",
    "summarise_ept_buffer",
    "summarise_example_las",
    "summarise_independent_files",
    "summarise_l_shape_chunks",
    "summarise_overlapping_files",
    "summarise_stale_bounds_chunks",
    "write_las_copc_query",
    "write_las_ept_query",
    "write_las_keep_buffer",
];

/// Cases on the large fixtures.
const LARGE: &[&str] = &[
    "hw_reader_circles_and_rectangles",
    "processing_noprocess",
    "query_circle_two_tiles",
    "query_rectangle_two_tiles",
    "reader_circles",
    "stop_if_chunk_id_below",
    "stop_if_outside",
    "summarise_bcts_vpc",
    "write_las_merged_chunks",
    "write_las_per_chunk",
];

/// Those whose text is compared too.
const TEXTS: &[&str] = &["summarise_l_shape_chunks", "write_las_ept_query"];

const MACHINE: [&str; 2] = ["--threads=1", "--memory=4G"];

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn data() -> PathBuf {
    repository().join("tests/data")
}

/// A scratch directory, removed when it is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("lasr-plan-{}-{n}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// Writes a file and gives its path.
    fn write(&self, name: &str, text: impl AsRef<[u8]>) -> String {
        let path = self.0.join(name);
        fs::write(&path, text).unwrap();
        path.to_str().unwrap().to_owned()
    }

    fn names(&self) -> BTreeSet<String> {
        let entries = fs::read_dir(&self.0).unwrap();
        let names = entries.map(|e| e.unwrap().file_name().into_string().unwrap());
        names.collect()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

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
    let output = lasr(&data(), arguments);
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

/// The document of a case, its files named from the directory that holds them.
fn document(case: &str, root: &str) -> String {
    let folder = if case.starts_with("hw_") {
        "handwritten/"
    } else {
        ""
    };
    let path = repository().join(format!("tests/corpus/{folder}{case}.json"));
    let text = fs::read_to_string(path).unwrap();
    let text = text.replace(root, "").replace("@OUT@/", "never-made/");
    assert!(!text.contains('@'), "{case} needs another directory");
    text
}

/// A pipeline over these files, JSON strings, with these stages after a reader.
fn pipeline(files: &str, stages: &str) -> String {
    format!(
        r#"{{"pipeline": [{{"algoname": "build_catalog", "files": [{files}]}},
        {{"algoname": "reader"}}{stages}]}}"#
    )
}

const SUMMARISE: &str = r#", {"algoname": "summarise"}"#;
const WEST: &str = r#""synthetic/edges/tiles/west.las""#;

/// Compares the plans of cases with their golden files, or writes these.
fn compare(cases: &[&str], root: &str, directory: &Path, golden: &Path) {
    let bless = std::env::var_os("LASR_RS_BLESS").is_some();
    let scratch = Scratch::new();
    let mut faults = Vec::new();
    for case in cases {
        let file = scratch.write("pipeline.json", document(case, root));
        let is_text = TEXTS.contains(case);
        for (form, end) in [(&["--json"][..], "json"), (&[], "txt")] {
            if end == "txt" && !is_text {
                continue;
            }
            let output = lasr(directory, &[&["plan", &file], &MACHINE[..], form].concat());
            if !output.status.success() {
                let error = String::from_utf8_lossy(&output.stderr).into_owned();
                faults.push(format!("{case}: {error}"));
                continue;
            }
            // Windows joins the files of a directory and of a VPC with `\`.
            let printed = String::from_utf8(output.stdout).unwrap();
            let printed = if cfg!(windows) {
                printed.replace("\\\\", "/").replace('\\', "/")
            } else {
                printed
            };
            let path = golden.join(format!("{case}.{end}"));
            if bless {
                fs::create_dir_all(golden).unwrap();
                fs::write(&path, printed).unwrap();
            } else if fs::read_to_string(&path).ok().as_ref() != Some(&printed) {
                faults.push(format!(
                    "{case}: {} differs or is missing: {printed}",
                    path.display()
                ));
            }
        }
    }
    let of_case = |case: &&str| {
        let text = TEXTS.contains(case).then(|| format!("{case}.txt"));
        [Some(format!("{case}.json")), text].into_iter().flatten()
    };
    let expected: BTreeSet<String> = cases.iter().flat_map(of_case).collect();
    let there = fs::read_dir(golden).unwrap().map(|e| e.unwrap());
    let there = there.filter(|e| e.file_type().unwrap().is_file());
    let there: BTreeSet<String> = there
        .map(|e| e.file_name().into_string().unwrap())
        .collect();
    for file in there.symmetric_difference(&expected) {
        faults.push(format!("{file}: extra or missing"));
    }
    assert!(
        faults.is_empty(),
        "\n{}\nthe head of crates/lasr-cli/tests/plan.rs says how to write the golden files\n",
        faults.join("\n")
    );
    assert!(!directory.join("never-made").exists());
}

#[test]
fn plans_of_the_corpus() {
    let golden = repository().join("tests/golden/plan");
    compare(CASES, "@TESTDATA@/", &data(), &golden);
}

#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_have_plans() {
    let data = PathBuf::from(std::env::var_os("LASR_RS_DATA").expect("LASR_RS_DATA"));
    let golden = repository().join("tests/golden/plan/large");
    compare(LARGE, "@DATA@/", &data, &golden);
}

/// Every option is taken by both commands, and none of them has a file written.
/// Only `plan` succeeds: `run` ends with a status that nobody takes for a run
/// that was done, and prints no result (P2a-8b).
#[test]
fn every_option_is_taken_and_nothing_is_written() {
    let scratch = Scratch::new();
    let output = scratch.0.join("o_*.las");
    // As JSON writes a path of Windows.
    let output = output.to_str().unwrap().replace('\\', "\\\\");
    let writer = format!(r#", {{"algoname": "write_las", "output": "{output}"}}"#);
    let file = scratch.write("p.json", pipeline(WEST, &writer));
    let at = |name: &str| scratch.0.join(name).to_str().unwrap().to_owned();
    let (temp, report, result) = (at("temp"), at("report.json"), at("result.json"));
    let options = [
        "--threads",
        "1",
        "--memory",
        "2G",
        "--io-concurrency",
        "8",
        "--temp-dir",
        &temp,
        "--allow-missing",
        "--keep-going",
        "--keep-partial",
        "--report",
        &report,
        "--result",
        &result,
        "--no-progress",
    ];
    let (status, out, error) = run(&[&["plan", &file, "--json"], &options[..]].concat());
    assert_eq!((status, error.as_str()), (Some(0), ""));
    assert!(out.contains("\"threads\": 1\n"), "{out}");
    // Half of 2 GiB is for what the I/O layer keeps (EN-23).
    let memory = r#""memory": {"budget":2147483648,"chunks":1073741824}"#;
    assert!(out.contains(memory), "{out}");
    let (status, out, error) = run(&[&["run", &file], &options[..]].concat());
    assert_eq!((status, out.as_str()), (Some(1), ""));
    assert!(error.contains("does not run pipelines yet"), "{error}");
    assert_eq!(error.lines().count(), 1, "{error}");
    assert_eq!(scratch.names(), BTreeSet::from(["p.json".to_owned()]));
}

/// Whatever is wrong with a pipeline, its sources or its outputs is refused by
/// both commands, with 2 and one message on standard error (CL-1, EN-10).
#[test]
fn refusals_of_plan_time() {
    let scratch = Scratch::new();
    let good = scratch.write("good.json", pipeline(WEST, SUMMARISE));
    let write = |name: &str, text: String| scratch.write(name, text);
    let to_itself = format!(r#", {{"algoname": "write_las", "output": {WEST}}}"#);
    let text = scratch.write("no.json", "{");
    let stage = write("a.json", pipeline(WEST, r#", {"algoname": "hulls"}"#));
    let source = write("b.json", pipeline(r#""no/such.las""#, SUMMARISE));
    let input = write("c.json", pipeline(WEST, &to_itself));
    let damaged = r#""synthetic/defects/truncated_last_record.las""#;
    let damaged = write("d.json", pipeline(damaged, SUMMARISE));
    let twice = write("e.json", pipeline(&format!("{WEST}, {WEST}"), SUMMARISE));
    let two = scratch.0.join("r.json").to_str().unwrap().to_owned();
    let directory = scratch.0.to_str().unwrap();
    for (arguments, part) in [
        (&["no/such.json"][..], "cannot open no/such.json"),
        (&[directory], ""),
        (&[&text], "cannot read the pipeline: it is not JSON"),
        (&[&stage], "stage 3, 'hulls' is not supported"),
        (&[&source], "no/such.las"),
        (&[&input], "it is an input of the run"),
        (&[&damaged], "the last point record is cut"),
        (&[&twice], "west.las"),
        (&[&good, "--report", &good], "it is an input of the run"),
        (&[&good, "--report", &two, "--result", &two], "--report"),
        (&[&good, "--result", directory], "it is a directory"),
        (&[&good, "--temp-dir", &good], "it is a file"),
        (&[&good, "--temp-dir", "s3://b/d"], "a URL"),
        (&[&good, "--report", "https://h/r.json?sig=secret"], "a URL"),
    ] {
        for command in ["run", "plan"] {
            let (status, out, error) = run(&[&[command], arguments].concat());
            assert_eq!(status, Some(2), "{command} {arguments:?}: {error}");
            assert_eq!(out, "");
            assert_eq!(error.lines().count(), 1, "{error}");
            assert!(
                error.starts_with("error: ") && error.contains(part),
                "{error}"
            );
            assert!(!error.contains("secret"), "{error}");
        }
    }
    // What is wrong in the command line is told with a hint.
    let (status, out, error) = run(&["plan", &good, "--memory", "secret"]);
    assert_eq!((status, out.as_str()), (Some(2), ""));
    assert!(error.contains("`--memory` must be"), "{error}");
    assert!(
        error.contains("lasr help") && !error.contains("secret"),
        "{error}"
    );
}

/// Warnings go to standard error, before an error too: what is unknown in the
/// pipeline, what the options say, and what the sources have.
#[test]
fn warnings_of_a_plan() {
    let scratch = Scratch::new();
    let source = r#""synthetic/defects/vlr_count_too_large.las""#;
    let text = pipeline(source, SUMMARISE).replacen(
        '{',
        "{\"processing\": {\"token\\u001b[2J\": \"SECRET\", \"ncores\": 1},",
        1,
    );
    let file = scratch.write("p.json", text);
    for (command, status, last) in [("plan", 0, 0), ("run", 1, 1)] {
        let (given, out, error) = run(&[command, &file, "--threads", "1000000"]);
        assert_eq!(given, Some(status), "{error}");
        let lines: Vec<&str> = error.lines().collect();
        assert_eq!(lines.len(), 3 + last, "{error}");
        assert!(
            lines[..3].iter().all(|l| l.starts_with("warning: ")),
            "{error}"
        );
        assert!(lines[0].contains("the key 'token"), "{error}");
        assert!(lines[1].contains("asks for 1000000 threads"), "{error}");
        assert!(lines[2].contains("counts 3"), "{error}");
        let all = format!("{out}{error}");
        assert!(!all.contains('\u{1b}') && !all.contains("SECRET"), "{all}");
    }
}

/// A chunk that needs more than the budget is told of (EN-25).
#[test]
fn a_chunk_beyond_the_budget() {
    let scratch = Scratch::new();
    let source = r#""lasr/ept-test-multi/ept.json""#;
    let file = scratch.write("p.json", pipeline(source, SUMMARISE));
    let (status, out, error) = run(&["plan", &file, "--memory", "1M", "--json"]);
    assert_eq!(status, Some(0), "{error}");
    assert!(out.contains(r#""chunks_over_memory":1"#), "{out}");
    assert!(
        error.starts_with("warning: 1 of 1 chunks need more memory than the 512.0 KiB"),
        "{error}"
    );
}

/// The name of a chunk is that of a file, and acts on no terminal.
#[cfg(unix)]
#[test]
fn a_name_does_not_act_on_the_terminal() {
    let scratch = Scratch::new();
    let west = fs::read(data().join("synthetic/edges/tiles/west.las")).unwrap();
    scratch.write("a\u{1b}[2J\u{9b}.las", west);
    let file = scratch.write("p.json", pipeline(r#""a\u001b[2J\u009b.las""#, SUMMARISE));
    for (form, shown) in [
        (&[][..], r"chunk 0, a\u{1b}[2J\u{9b}"),
        (&["--json"], r#""name":"a\u001b[2J\u009b""#),
    ] {
        let output = lasr(&scratch.0, &[&["plan", &file], form].concat());
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains(shown), "{text}");
        assert!(!text.contains(['\u{1b}', '\u{9b}']), "{text}");
    }
}

/// A pipeline may come through a pipe, which is no input that an output could
/// replace.
#[cfg(unix)]
#[test]
fn a_pipeline_from_a_pipe() {
    let (reader, mut writer) = std::io::pipe().unwrap();
    std::io::Write::write_all(&mut writer, pipeline(WEST, SUMMARISE).as_bytes()).unwrap();
    drop(writer);
    let output = Command::new(env!("CARGO_BIN_EXE_lasr"))
        .args(["plan", "/dev/stdin"])
        .current_dir(data())
        .stdin(reader)
        .output()
        .unwrap();
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!((output.status.code(), error.as_str()), (Some(0), ""));
}

/// A plan that nobody reads to its end is no plan that was given.
#[cfg(unix)]
#[test]
fn a_closed_standard_output() {
    let scratch = Scratch::new();
    let file = scratch.write("p.json", pipeline(WEST, SUMMARISE));
    for form in [&[][..], &["--json"]] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = Command::new(env!("CARGO_BIN_EXE_lasr"))
            .args(["plan", &file])
            .args(form)
            .current_dir(data())
            .stdout(writer)
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(output.stderr, b"");
    }
}
