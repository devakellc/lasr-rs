//! `lasrust plan`, and the checks that `lasrust run` shares with it, as a user runs them (section 9,
//! EN-10, EN-17): the golden files of plans, the options, the exit statuses and
//! what goes to which stream.
//!
//! The golden files, `tests/golden/plan`, are this project's own: what
//! `lasrust plan --json` prints for pipelines of the corpus, run in `tests/data` (in
//! the data directory for those under `large/`) with one thread and 4 GiB, so that
//! nothing of the machine is in them. After a change that is meant:
//!
//! ```sh
//! LASRUST_BLESS=1 cargo test -p lasrust-cli --test plan -- --include-ignored
//! ```
//!
//! writes them again, to be read in the diff before they are committed.

mod running;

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
const TEXTS: &[&str] = &[
    "summarise_l_shape_chunks",
    "write_las_ept_query",
    "stop_if_outside",
    "stop_if_chunk_id_below",
];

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
        let path = std::env::temp_dir().join(format!("lasrust-plan-{}-{n}", std::process::id()));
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

fn lasrust(directory: &Path, arguments: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lasrust"));
    let arguments = running::with_memory(arguments);
    command.args(arguments).current_dir(directory);
    piped(&mut command)
}

/// Runs a command without an input, and reads what it writes.
fn piped(command: &mut Command) -> Output {
    command.stdin(Stdio::null());
    running::output(command.stdout(Stdio::piped()).stderr(Stdio::piped()))
}

/// Copies a directory of files and of directories of files.
fn copy_folder(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_folder(&entry.path(), &to);
        } else {
            fs::copy(entry.path(), to).unwrap();
        }
    }
}

/// Runs `lasrust` in `tests/data`: its exit status, standard output and standard
/// error.
fn run(arguments: &[&str]) -> (Option<i32>, String, String) {
    let output = lasrust(&data(), arguments);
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
    let bless = std::env::var_os("LASRUST_BLESS").is_some();
    let scratch = Scratch::new();
    let mut faults = Vec::new();
    for case in cases {
        let file = scratch.write("pipeline.json", document(case, root));
        let is_text = TEXTS.contains(case);
        for (form, end) in [(&["--json"][..], "json"), (&[], "txt")] {
            if end == "txt" && !is_text {
                continue;
            }
            let output = lasrust(directory, &[&["plan", &file], &MACHINE[..], form].concat());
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
        "\n{}\nthe head of crates/lasrust-cli/tests/plan.rs says how to write the golden files\n",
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
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_have_plans() {
    let data = PathBuf::from(std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA"));
    let golden = repository().join("tests/golden/plan/large");
    compare(LARGE, "@DATA@/", &data, &golden);
}

/// Plans that no case of the corpus has, in loaded mode with a stage that lets
/// chunks be cut: a circle, a chunk of several files, one that is small enough,
/// one that is split, and more chunks than the text lists. The dataset that is
/// split is one of the fixtures, whose hierarchy says 10,000 times the points of the
/// tiles that a plan does not open.
#[test]
fn plans_of_other_pipelines() {
    let bless = std::env::var_os("LASRUST_BLESS").is_some();
    let golden = repository().join("tests/golden/plan/made");
    let scratch = Scratch::new();
    let from = data().join("synthetic/pdrf6/ept");
    copy_folder(&from, &scratch.0.join("large"));
    for page in ["0-0-0-0", "1-1-0-0"] {
        let page = scratch.0.join(format!("large/ept-hierarchy/{page}.json"));
        let text = fs::read_to_string(&page).unwrap();
        // Of each line `"<node>": <points>,`, where -1 is a page of its own.
        let lines = text.lines().map(|line| {
            let digits = line.trim_end_matches(',');
            // The tile that is opened for its header keeps its count.
            if line.contains("0-0-0-0")
                || digits.ends_with("-1")
                || !digits.ends_with(|c: char| c.is_ascii_digit())
            {
                return line.to_owned();
            }
            format!("{digits}0000{}", &line[digits.len()..])
        });
        fs::write(&page, lines.collect::<Vec<_>>().join("\n")).unwrap();
    }
    let ept = fs::read_to_string(scratch.0.join("large/ept.json")).unwrap();
    let ept = ept.replace("\"points\": 3002", "\"points\": 29710031");
    fs::write(scratch.0.join("large/ept.json"), ept).unwrap();
    for name in ["west.las", "east.las"] {
        let from = data().join("synthetic/edges/tiles").join(name);
        fs::copy(from, scratch.0.join(name)).unwrap();
    }
    copy_folder(&from, &scratch.0.join("small"));

    let tiles = r#""west.las", "east.las""#;
    let circle = r#", "xcenter": [1050], "ycenter": [2050], "radius": [20]"#;
    let both = r#", "xmin": [1050], "ymin": [2010], "xmax": [1150], "ymax": [2090]"#;
    let mut faults = Vec::new();
    let mut expected = BTreeSet::new();
    for (name, files, chunk, reader) in [
        ("circle", tiles, 0, circle),
        ("sources", tiles, 0, both),
        ("fits", r#""small/ept.json""#, 0, ""),
        ("split", r#""large/ept.json""#, 0, ""),
        ("many", tiles, 30, ""),
    ] {
        let text = format!(
            r#"{{"pipeline": [
            {{"algoname": "build_catalog", "files": [{files}], "chunk": {chunk}}},
            {{"algoname": "reader"{reader}}},
            {{"algoname": "rasterize", "res": 4, "window": 12, "method": ["z_mean"],
              "output": "never-made/a.tif"}}]}}"#
        );
        let file = scratch.write("pipeline.json", text);
        for (form, end) in [(&["--json"][..], "json"), (&[], "txt")] {
            let output = lasrust(&scratch.0, &[&["plan", &file], &MACHINE[..], form].concat());
            let error = String::from_utf8(output.stderr).unwrap();
            assert_eq!(output.status.code(), Some(0), "{error}");
            assert_eq!(error, "");
            let printed = String::from_utf8(output.stdout).unwrap();
            let path = golden.join(format!("{name}.{end}"));
            if bless {
                fs::create_dir_all(&golden).unwrap();
                fs::write(&path, printed).unwrap();
            } else if fs::read_to_string(&path).ok().as_ref() != Some(&printed) {
                faults.push(format!("{} differs: {printed}", path.display()));
            }
            expected.insert(format!("{name}.{end}"));
        }
    }
    // D333: a split that changes what a stage finds is told once, by the plan and by the
    // run, which reads the points that are there.
    for (stage, one) in [
        ("classify_with_csf", "a cloth"),
        ("classify_with_sor", "a threshold"),
    ] {
        let stages = format!(r#", {{"algoname": "{stage}"}}, {{"algoname": "summarise"}}"#);
        let expected = format!(
            "warning: chunks of more than 8000000 points are cut into pieces, on which results \
             depend: stage 3, '{stage}' has {one} of its own for each piece; "
        );
        for (files, count) in [(r#""large/ept.json""#, 1), (r#""small/ept.json""#, 0)] {
            let file = scratch.write("pipeline.json", pipeline(files, &stages));
            for command in ["plan", "run"] {
                let output = lasrust(&scratch.0, &[&[command, &file], &MACHINE[..]].concat());
                let error = String::from_utf8(output.stderr).unwrap();
                assert_eq!(output.status.code(), Some(0), "{error}");
                let cut = |line: &&str| line.contains("cut into pieces");
                let found: Vec<&str> = error.lines().filter(cut).collect();
                assert_eq!(found.len(), count, "{error}");
                assert!(
                    found.iter().all(|line| line.starts_with(&expected)),
                    "{error}"
                );
                // The run also tells how far it is, and of tiles that hold fewer points
                // than the hierarchy says.
                let whole = error.contains("chunk 0 of 1,");
                assert!(
                    command == "run" || error.lines().count() == count,
                    "{error}"
                );
                assert!(command == "plan" || whole == (count == 0), "{error}");
            }
        }
    }
    let there = fs::read_dir(&golden)
        .unwrap()
        .map(|e| e.unwrap().file_name());
    let there: BTreeSet<String> = there.map(|name| name.into_string().unwrap()).collect();
    assert_eq!(there, expected);
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

/// The other files that a run writes are claimed (EN-35): none replaces an input
/// or another output.
#[test]
fn the_files_of_the_pipeline_replace_nothing() {
    let scratch = Scratch::new();
    let good = pipeline(WEST, SUMMARISE);
    let report = scratch.0.join("r.json");
    let report = report.to_str().unwrap();
    let as_json = report.replace('\\', "\\\\");
    for key in ["log_file", "progress_file", "profile_file"] {
        for (target, options) in [
            (WEST, &[][..]),
            (&format!("\"{as_json}\""), &["--report", report]),
        ] {
            let of_run = format!("{{\"processing\": {{\"{key}\": {target}}},");
            let file = scratch.write("p.json", good.replacen('{', &of_run, 1));
            for command in ["run", "plan"] {
                let (status, out, error) = run(&[&[command, &file], options].concat());
                assert_eq!((status, out.as_str()), (Some(2), ""), "{key}: {error}");
                assert!(error.contains(key), "{error}");
            }
        }
    }
}

/// What the catalog warns of is told before the error that refuses the plan.
#[test]
fn warnings_come_before_a_refusal() {
    let scratch = Scratch::new();
    let source = r#""synthetic/defects/vlr_count_too_large.las""#;
    let writer = format!(r#", {{"algoname": "write_las", "output": {source}}}"#);
    let file = scratch.write("p.json", pipeline(source, &writer));
    let (status, _, error) = run(&["plan", &file]);
    assert_eq!(status, Some(2));
    let lines: Vec<&str> = error.lines().collect();
    assert_eq!(lines.len(), 2, "{error}");
    assert!(
        lines[0].starts_with("warning: ") && lines[0].contains("counts 3"),
        "{error}"
    );
    assert!(lines[1].starts_with("error: "), "{error}");
}

/// A source is closed once no chunk to come reads it: a plan over more files than
/// the process may have open goes through.
#[cfg(unix)]
#[test]
fn a_plan_over_more_files_than_may_be_open() {
    let scratch = Scratch::new();
    let west = fs::read(data().join("synthetic/edges/tiles/west.las")).unwrap();
    fs::create_dir(scratch.0.join("tiles")).unwrap();
    for i in 0..400 {
        scratch.write(&format!("tiles/{i}.las"), &west);
    }
    let text = pipeline(r#""tiles""#, SUMMARISE)
        .replace(r#""files""#, r#""independent_files": true, "files""#);
    let file = scratch.write("p.json", text);
    let limited = format!(
        "ulimit -n 200 && exec '{}' plan '{file}' --memory=4G --json",
        env!("CARGO_BIN_EXE_lasrust")
    );
    let mut command = Command::new("sh");
    let output = piped(command.args(["-c", &limited]).current_dir(&scratch.0));
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!((output.status.code(), error.as_str()), (Some(0), ""));
    let out = String::from_utf8(output.stdout).unwrap();
    assert_eq!(out.matches(r#""index":"#).count(), 400);
}

/// Every option is taken by `lasrust plan`, and none of them has a file written.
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
    // A sixteenth of 2 GiB is for the results that wait (EN-31), and nothing for the
    // I/O layer, which local files do not use (EN-23). The rest is for what waits at
    // the file.
    let memory = r#""memory": {"budget":2147483648,"chunks":2009965920,"ending":0,"run":3300000,"scratch":0}"#;
    assert!(out.contains(memory), "{out}");
    assert_eq!(scratch.names(), BTreeSet::from(["p.json".to_owned()]));
}

/// The program has no use for points, and can only plan a run that gives them (ST-44).
#[test]
fn a_callback_is_planned_and_not_run() {
    let scratch = Scratch::new();
    let written = r#", {"algoname": "callback"}, {"algoname": "write_las", "output": "all.las"}"#;
    let file = scratch.write("p.json", pipeline(WEST, written));
    let (status, _, error) = run(&["plan", &file]);
    assert_eq!((status, error.as_str()), (Some(0), ""));
    let (status, out, error) = run(&["run", &file]);
    assert_eq!((status, out.as_str()), (Some(2), ""));
    assert!(
        error.contains("'callback'") && error.contains("from Python"),
        "{error}"
    );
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
    let stage = write("a.json", pipeline(WEST, r#", {"algoname": "write_pcd"}"#));
    let source = write("b.json", pipeline(r#""no/such.las""#, SUMMARISE));
    let input = write("c.json", pipeline(WEST, &to_itself));
    let damaged = r#""synthetic/defects/truncated_last_record.las""#;
    let damaged = write("d.json", pipeline(damaged, SUMMARISE));
    let later = r#", {"algoname": "write_las", "output": "never-made/a.las"}"#;
    let times = r#""synthetic/gps/adjusted.las", "synthetic/gps/week.las""#;
    let times = write("f.json", pipeline(times, later));
    let twice = write("e.json", pipeline(&format!("{WEST}, {WEST}"), SUMMARISE));
    let ground = r#", {"algoname": "classify_with_ptd"}"#;
    let degrees = r#""synthetic/crs/geotiff_geographic.las""#;
    let degrees = write("g.json", pipeline(degrees, ground));
    let two = scratch.0.join("r.json").to_str().unwrap().to_owned();
    let directory = scratch.0.to_str().unwrap();
    for (arguments, part) in [
        (&["no/such.json"][..], "cannot open no/such.json"),
        (&[directory], ""),
        (&[&text], "cannot read the pipeline: it is not JSON"),
        (&[&stage], "stage 3, 'write_pcd' is not supported"),
        (&[&source], "no/such.las"),
        (&[&input], "it is an input of the run"),
        (&[&damaged], "the last point record is cut"),
        (&[&twice], "west.las"),
        // What a stage refuses, by the headers.
        (&[&times], "GPS times of two encodings"),
        (&[&degrees], "geographic coordinates (EPSG:4269)"),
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
        error.contains("lasrust help") && !error.contains("secret"),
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
    // More than any machine has.
    let (_, _, error) = run(&["plan", &file, "--threads=1", "--memory=1000000T"]);
    let of_memory = error.lines().nth(1).unwrap();
    assert!(
        of_memory.starts_with("warning: `--memory` gives "),
        "{error}"
    );
    for command in ["plan", "run"] {
        let options = ["--threads", "1000000", "--no-progress"];
        let (given, out, error) = run(&[&[command, &file], &options[..]].concat());
        assert_eq!(given, Some(0), "{error}");
        let lines: Vec<&str> = error.lines().collect();
        assert_eq!(lines.len(), 3, "{error}");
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

/// What a stage warns of before the run is told by both commands, once, and is in
/// the report.
#[test]
fn warnings_of_a_stage() {
    let scratch = Scratch::new();
    let output = scratch
        .0
        .join("a.las")
        .to_str()
        .unwrap()
        .replace('\\', "\\\\");
    let writer = format!(r#", {{"algoname": "write_las", "output": "{output}", "version": 2}}"#);
    let source = r#""synthetic/pdrf6/dataset.laz""#;
    let file = scratch.write("p.json", pipeline(source, &writer));
    let report = scratch.0.join("report.json").to_str().unwrap().to_owned();
    for (command, options) in [("plan", &[][..]), ("run", &["--no-progress"])] {
        let arguments = [&[command, &file, "--report", &report], options].concat();
        let (status, _, error) = run(&arguments);
        assert_eq!(status, Some(0), "{error}");
        assert_eq!(error.lines().count(), 1, "{error}");
        assert!(error.starts_with("warning: ") && error.contains("no field for"));
    }
    let report = fs::read_to_string(report).unwrap();
    assert_eq!(report.matches("no field for").count(), 1, "{report}");
}

/// EN-15: a buffer that the user gave and that the stages need more of is said, in the
/// plan and in the log of the run (V370); one that is as large, or none, is not.
#[test]
fn a_buffer_that_is_raised_is_said() {
    let scratch = Scratch::new();
    let log = scratch.0.join("log.txt");
    let more = |width: &str, asked: &str| {
        format!("{width}, not the {asked} asked for: the stages need more")
    };
    let sum = "0.30000000000000004";
    for (radii, asked, plan, run_says) in [
        ([3.0, 3.0], "0", "6".to_string(), "6.0".to_string()),
        ([3.0, 3.0], "5", more("6", "5"), more("6", "5")),
        ([3.0, 3.0], "6", "6".into(), "6.0".into()),
        ([3.0, 3.0], "7.5", "7.5".into(), "7.5".into()),
        // Both as they are, though they round to one number.
        (
            [3.0, 3.375],
            "6.37",
            more("6.375", "6.37"),
            more("6.375", "6.37"),
        ),
        // More by the rounding of the sum alone.
        ([0.1, 0.2], "0.3", sum.into(), "0.3".into()),
    ] {
        let ipf = radii.map(|radius| {
            format!(r#", {{"algoname": "classify_with_ipf", "radius": {radius}, "n": 1}}"#)
        });
        let mut text: serde_json::Value =
            serde_json::from_str(&pipeline(WEST, &ipf.concat())).unwrap();
        text["pipeline"][0]["buffer"] = serde_json::from_str(asked).unwrap();
        text["processing"]["log_file"] = log.to_str().unwrap().into();
        let file = scratch.write("p.json", text.to_string());
        let (status, out, error) = run(&["plan", &file]);
        assert_eq!(status, Some(0), "{error}");
        assert!(out.contains(&format!("\nbuffer       {plan}\n")), "{out}");
        let (status, _, error) = run(&["run", &file, "--no-progress"]);
        assert_eq!(status, Some(0), "{error}");
        let said = fs::read_to_string(&log).unwrap();
        assert!(
            said.contains(&format!("\n  Buffer: {run_says}\n")),
            "{said}"
        );
    }
}

/// A name of no attribute is told by both commands, once, though the plan of the run
/// has several chunks (ST-6).
#[test]
fn a_name_of_no_attribute() {
    let scratch = Scratch::new();
    let source = r#""synthetic/pdrf6/dataset.laz""#;
    let stages = format!(r#", {{"algoname": "keep_attributes", "keep": ["i"]}}{SUMMARISE}"#);
    let text = pipeline(source, &stages).replacen("\"files\"", "\"chunk\": 20, \"files\"", 1);
    assert!(text.contains("chunk"));
    let file = scratch.write("p.json", text);
    let report = scratch.0.join("report.json").to_str().unwrap().to_owned();
    for (command, options) in [("plan", &[][..]), ("run", &["--no-progress"])] {
        let arguments = [&[command, &file, "--report", &report], options].concat();
        let (status, _, error) = run(&arguments);
        assert_eq!(status, Some(0), "{error}");
        let lines: Vec<&str> = error.lines().collect();
        assert_eq!(
            lines[0],
            "warning: stage 3, 'remove_attributes' with `keep`, or 'keep_attributes': the points that are read have no attribute \
             'i' (write 'Intensity' if that is meant); it is ignored"
        );
        // Then what comes of it.
        assert!(
            lines[1].contains("no attribute 'Intensity'; it reads as 0"),
            "{error}"
        );
        assert_eq!(error.matches("if that is meant").count(), 1, "{error}");
    }
    let report = fs::read_to_string(report).unwrap();
    assert_eq!(report.matches("if that is meant").count(), 1, "{report}");
}

/// The plan and the run say the same of the memory of the chunks (EN-13, EN-23): what
/// the stages take is in both.
#[test]
fn a_run_takes_the_memory_that_its_plan_says() {
    let scratch = Scratch::new();
    let output = scratch
        .0
        .join("*.laz")
        .to_str()
        .unwrap()
        .replace('\\', "\\\\");
    let writer = format!(r#", {{"algoname": "write_las", "output": "{output}"}}"#);
    let raster = |name: &str| {
        let output = scratch.0.join(name).to_str().unwrap().replace('\\', "\\\\");
        format!(
            r#", {{"algoname": "rasterize", "res": 0.5, "window": 0.5, "method": ["max"],
            "output": "{output}"}}"#
        )
    };
    let (of_run, of_chunks) = (raster("a.tif"), raster("*.tif"));
    let mut found = Vec::new();
    for stage in ["", &writer, &of_run, &of_chunks] {
        let file = scratch.write("p.json", pipeline(WEST, &format!("{SUMMARISE}{stage}")));
        let (status, plan, error) = run(&[&["plan", &file, "--json"], &MACHINE[..]].concat());
        assert_eq!((status, error.as_str()), (Some(0), ""));
        let plan: serde_json::Value = serde_json::from_str(&plan).unwrap();
        let report = scratch.0.join("report.json").to_str().unwrap().to_owned();
        let options = ["--no-progress", "--report", &report];
        let (status, _, error) = run(&[&["run", &file], &options[..], &MACHINE].concat());
        assert_eq!(status, Some(0), "{error}");
        let report: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(report).unwrap()).unwrap();
        let largest = &plan["estimate"]["largest_memory"];
        assert_eq!(report["plan"]["estimated"]["chunk_memory"], *largest);
        let for_chunks = plan["memory"]["chunks"].as_u64().unwrap();
        found.push((largest.as_u64().unwrap(), for_chunks));
    }
    // The writer takes some for each chunk, as that of a raster for each does, and the
    // store of a raster of the run is there beside the chunks.
    assert!(found[1].0 > found[0].0, "{found:?}");
    assert!(found[2].1 < found[0].1, "{found:?}");
    assert!(found[3].0 > found[0].0, "{found:?}");
}

/// EN-22: the memory of a chunk is no upper limit where the outline of triangles comes on
/// top, and the plan says so.
#[test]
fn an_outline_is_on_top_of_the_memory() {
    let scratch = Scratch::new();
    let output = scratch.0.join("hulls.geojson");
    let mesh = r#", {"algoname": "triangulate", "uid": "t", "max_edge": 9, "use_attribute": "Z"}"#;
    let hulls = |connect: &str| {
        let output = serde_json::to_string(output.to_str().unwrap()).unwrap();
        format!(r#"{mesh}, {{"algoname": "hulls"{connect}, "output": {output}}}"#)
    };
    for (stages, is_on_top) in [
        (hulls(r#", "connect": "t""#), true),
        (hulls("").replace(r#""uid": "t""#, r#""uid": "u""#), false),
    ] {
        let file = scratch.write("p.json", pipeline(WEST, &stages));
        let (status, plan, error) = run(&[&["plan", &file], &MACHINE[..]].concat());
        assert_eq!(status, Some(0), "{error}");
        let memory = plan.lines().find(|line| line.starts_with("  memory  "));
        let memory = memory.unwrap_or_else(|| panic!("{plan}"));
        assert_eq!(
            memory.contains(" at most for a chunk, "),
            !is_on_top,
            "{memory}"
        );
        let on_top = ", and the outline of `hulls` on top, which goes by the points on it";
        assert_eq!(memory.contains(on_top), is_on_top, "{memory}");
    }
}

/// EN-17, EN-23: what the run takes when the chunks are gone, to write its rasters, and
/// what they take on the disk are in the plan, and both follow the budget.
#[test]
fn a_plan_tells_what_the_rasters_take_at_the_end() {
    let scratch = Scratch::new();
    let raster = |res: f64, output: &str| {
        format!(
            r#", {{"algoname": "rasterize", "uid": "r", "res": {res}, "window": {res},
            "method": ["max"], "output": "{output}"}}"#
        )
    };
    let cog = r#", {"algoname": "write_cog", "connect": "r", "output": "never-made/c.tif"}"#;
    let plan = |stages: &str, more: &[&str]| {
        let file = scratch.write("p.json", pipeline(WEST, stages));
        let budget = ["--memory", "100M", "--threads", "1"];
        let (status, out, error) = run(&[&["plan", &file], &budget[..], more].concat());
        assert_eq!((status, error.as_str()), (Some(0), ""));
        out
    };
    let crowns = r#", {"algoname": "local_maximum", "uid": "t", "connect": "r", "ws": 3},
        {"algoname": "region_growing", "connect1": "r", "connect2": "t",
         "output": "never-made/*_c.tif"}"#;
    for (stages, ends, spills) in [
        // The cells of each file wait for the numbers of the trees.
        (raster(1.0, "") + crowns, true, true),
        (raster(1.0, "never-made/*_a.tif"), false, false),
        (raster(1.0, "never-made/a.tif"), true, false),
        (raster(1.0, "") + cog, true, false),
        (raster(0.005, "never-made/a.tif"), true, true),
        (raster(0.005, "") + cog, true, true),
    ] {
        let found: serde_json::Value = serde_json::from_str(&plan(&stages, &["--json"])).unwrap();
        let memory = |name: &str| found["memory"][name].as_u64().unwrap();
        assert_eq!(memory("ending") > 0, ends, "{stages}");
        assert_eq!(memory("scratch") > 0, spills, "{stages}");
        assert!(memory("ending") <= memory("chunks"), "{stages}");
        let text = plan(&stages, &[]);
        let told = |what: &str| text.contains(what);
        assert_eq!(
            told(" to finish files, after the last chunk\n"),
            ends,
            "{text}"
        );
        assert_eq!(told(" on the disk at most\n"), spills, "{text}");
    }
}

/// EN-17, IO-66: so it is with a COPC file, whose points wait on the disk when a part of the
/// memory does not hold them, each once; not with a LAS file.
#[test]
fn a_plan_tells_what_a_copc_file_takes_at_the_end() {
    const POINTS: u32 = 2_000_000;
    const RECORD: u64 = 30;
    let scratch = Scratch::new();
    // Only its header is read, so the points are a hole in the file.
    let mut large = fs::read(data().join("synthetic/edges/tiles/west.las")).unwrap();
    let number = |at: usize| u32::from_le_bytes(large[at..at + 4].try_into().unwrap());
    let begin = u64::from(number(96));
    let record = u64::from(u16::from_le_bytes([large[105], large[106]]));
    large[107..111].copy_from_slice(&POINTS.to_le_bytes());
    let path = scratch.0.join("large.las");
    fs::write(&path, &large).unwrap();
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(begin + record * u64::from(POINTS)).unwrap();
    let large = serde_json::to_string(&path).unwrap();

    let all = u64::from(POINTS) * RECORD;
    for (files, output, memory, ends, spills) in [
        (large.as_str(), "a.copc.laz", "400M", true, all),
        (large.as_str(), "a.copc.laz", "4G", true, 0),
        (large.as_str(), "*.copc.laz", "400M", false, all),
        (large.as_str(), "a.laz", "400M", false, 0),
        (WEST, "a.copc.laz", "400M", false, 0),
    ] {
        let stage = format!(r#", {{"algoname": "write_las", "output": "never-made/{output}"}}"#);
        let file = scratch.write("p.json", pipeline(files, &stage));
        let options = ["--memory", memory, "--threads", "1", "--json"];
        let (status, out, error) = run(&[&["plan", &file], &options[..]].concat());
        assert_eq!((status, error.as_str()), (Some(0), ""), "{output} {memory}");
        let found: serde_json::Value = serde_json::from_str(&out).unwrap();
        let found = |name: &str| found["memory"][name].as_u64().unwrap();
        assert_eq!(found("ending") > 0, ends, "{files} {output} {memory}");
        assert!(found("ending") <= found("chunks"), "{output} {memory}");
        assert_eq!(found("scratch"), spills, "{files} {output} {memory}");
    }
}

/// D433, D438: the cells of a chunk count where no stage needs its points. A chunk that the
/// user made with more than its share is told by the plan and by the run, with a `chunk`
/// that helps. A run whose chunks are the files takes such squares without being asked,
/// says so, and writes the same bytes.
#[test]
fn cells_count_where_no_point_is_read() {
    cells_without_points(1250, "10M", false);
}

/// The same with a raster that shows in the memory of the program: what a chunk takes is
/// about what the plan says, and with the `chunk` of the warning, or without the option, the
/// chunks and the end of the run stay within their estimates. What the program takes for the
/// same run over a small raster is not counted, and glibc gives back what is freed: what it
/// keeps otherwise is no part of the estimates (D436).
#[test]
#[ignore = "takes long unoptimised"]
fn large_fixtures_cells_without_points_take_what_the_plan_says() {
    cells_without_points(2500, "60M", true);
}

/// `side` is that of the raster in cells; `is_measured` holds what the runs take against the
/// estimates.
fn cells_without_points(side: u32, budget: &str, is_measured: bool) {
    let res = 100.0 / f64::from(side);
    let window = u64::from(side) * u64::from(side) * 4;
    let scratch = Scratch::new();
    let at = |name: &str| scratch.0.join(name).to_str().unwrap().replace('\\', "\\\\");
    let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
    let made = format!(
        r#", {{"algoname": "rasterize", "res": {res}, "window": {res}, "method": ["max"],
            "output": "{}"}}"#,
        at("made.tif")
    );
    let file = scratch.write("made.json", pipeline(WEST, &made));
    let (status, _, error) = run(&["run", &file, "--no-progress", "--memory", "1G"]);
    assert_eq!(status, Some(0), "{error}");
    // The same extent in cells of 5 m.
    let small = made.replace("made.tif", "small.tif");
    let small = small.replace(&format!(": {res},"), ": 5,");
    let file = scratch.write("small.json", pipeline(WEST, &small));
    let (status, _, error) = run(&["run", &file, "--no-progress"]);
    assert_eq!(status, Some(0), "{error}");
    let load = |name: &str| {
        format!(
            r#", {{"algoname": "load_raster", "uid": "r", "file": "{}"}}"#,
            at(name)
        )
    };
    let focal = |name: &str, res: f64| {
        format!(
            r#"{}, {{"algoname": "focal", "connect": "r", "size": {}, "fun": "mean",
                "output": "{}"}}"#,
            load(name),
            3.0 * res,
            at("focal.tif")
        )
    };
    let cog = |name: &str| {
        format!(
            r#"{}, {{"algoname": "write_cog", "connect": "r", "output": "{}"}}"#,
            load(name),
            at("cog.tif")
        )
    };
    let budget = ["--memory", budget, "--threads", "1"];
    // What each of them works in is gone before the next one begins.
    let chain = |name: &str| {
        let pit_fill = |connect: &str, uid: &str, output: &str| {
            format!(
                r#", {{"algoname": "pit_fill", "connect": "{connect}", "uid": "{uid}",
                    "output": "{output}"}}"#
            )
        };
        let last = pit_fill("b", "c", &at("chain.tif"));
        load(name) + &pit_fill("r", "a", "") + &pit_fill("a", "b", "") + &last
    };
    let mut all = vec![
        (focal("made.tif", res), focal("small.tif", 5.0), "focal.tif"),
        (cog("made.tif"), cog("small.tif"), "cog.tif"),
    ];
    if is_measured {
        all.push((chain("made.tif"), chain("small.tif"), "chain.tif"));
    }
    for (stages, small, output) in all {
        let with = |stages: &str, chunk: Option<f64>| {
            let mut document = json(&pipeline(WEST, stages));
            if let Some(chunk) = chunk {
                document["pipeline"][0]["chunk"] = chunk.into();
            }
            let file = scratch.write("p.json", document.to_string());
            let (status, plan, told) = run(&[&["plan", &file, "--json"], &budget[..]].concat());
            assert_eq!(status, Some(0), "{told}");
            let report = at("report.json");
            let options = ["--no-progress", "--report", &report];
            let mut command = Command::new(env!("CARGO_BIN_EXE_lasrust"));
            command.args(["run", &file]).args(options).args(budget);
            command.env("MALLOC_MMAP_THRESHOLD_", "131072");
            let done = piped(command.current_dir(data()));
            let error = String::from_utf8(done.stderr).unwrap();
            assert_eq!(done.status.code(), Some(0), "{error}");
            let report = json(&fs::read_to_string(&report).unwrap());
            let bytes = fs::read(scratch.0.join(output)).unwrap();
            (json(&plan), told, report, error, bytes)
        };
        // One square around the file.
        let (plan, told, report, error, whole) = with(&stages, Some(1000.0));
        assert_eq!(plan["squares"], serde_json::Value::Null);
        let largest = plan["estimate"]["largest_memory"].as_u64().unwrap();
        assert_eq!(plan["mode"], "no_points");
        assert_eq!(plan["estimate"]["chunks_over_memory"], 1);
        assert_eq!(plan["chunks"][0]["estimate"]["memory"], largest);
        assert_eq!(plan["chunks"][0]["estimate"]["points_decoded"], 0);
        assert_eq!(report["plan"]["estimated"]["chunk_memory"], largest);
        // The window of the file and as many cells again for a COG, and at most what a
        // chain of `pit_fill` takes.
        assert!((2 * window..12 * window).contains(&largest), "{largest}");
        // What is written for people says it too.
        let file = at("p.json");
        let (status, shown, _) = run(&[&["plan", &file], &budget[..]].concat());
        assert_eq!(status, Some(0));
        assert!(!shown.contains("does not depend"), "{shown}");
        assert!(shown.contains("whatever their cells take"), "{shown}");
        let peak = |report: &serde_json::Value| report["memory"]["peak"].as_u64();
        let of_program = is_measured.then(|| peak(&with(&small, None).2)).flatten();
        // What the run took, and what the plan says of it: the rasters of the run, and with
        // them a chunk or the end of the run.
        let taken = |plan: &serde_json::Value, report: &serde_json::Value| {
            let taken = peak(report)?.saturating_sub(of_program?);
            let of = |key: &str| plan["memory"][key].as_u64().unwrap();
            let largest = plan["estimate"]["largest_memory"].as_u64().unwrap();
            let of_run = of("budget") - of("chunks");
            Some((taken, of_run + largest.max(of("ending"))))
        };
        if let Some((taken, estimated)) = taken(&plan, &report) {
            assert!(
                largest / 3 < taken && taken < estimated,
                "{taken} of {estimated}, {largest}"
            );
        }
        let advice = "; the `chunk` option makes smaller chunks, such as ";
        let chunk = [&told, &error].map(|text| {
            let (before, after) = text.split_once(advice).unwrap();
            assert!(before.contains("may exceed the budget"), "{text}");
            after.lines().next().unwrap().parse::<f64>().unwrap()
        });
        assert_eq!(chunk[0], chunk[1]);
        for given in [Some(chunk[0]), None] {
            let (plan, told, report, error, bytes) = with(&stages, given);
            // The end of the run may need more than so small a budget has, and say so.
            assert!(!told.contains("for chunks") && !error.contains("for chunks"));
            assert!(plan["chunks"].as_array().unwrap().len() > 1);
            assert_eq!(plan["estimate"]["chunks_over_memory"], 0);
            let squares = given.is_none().then_some(chunk[0]);
            assert_eq!(plan["squares"].as_f64(), squares);
            assert_eq!(report["plan"]["squares"].as_f64(), squares);
            assert!(bytes == whole, "{given:?}");
            if let Some((taken, estimated)) = taken(&plan, &report) {
                assert!(taken < estimated, "{taken} of {estimated}, {given:?}");
                eprintln!("{taken} of {estimated} bytes, beside {of_program:?} of the program");
            }
        }
        let (status, shown, _) = run(&[&["plan", &file], &budget[..]].concat());
        assert_eq!(status, Some(0));
        assert!(
            shown.contains(&format!("squares of {}:", chunk[0])),
            "{shown}"
        );
        // Where all fit nothing is split.
        let (status, plan, _) = run(&["plan", &file, "--json", "--memory", "4G"]);
        let plan = json(&plan);
        assert_eq!(status, Some(0));
        assert_eq!(plan["squares"], serde_json::Value::Null);
        assert_eq!(plan["chunks"].as_array().unwrap().len(), 1);
    }
}

/// D438: a plan says why chunks whose cells take too much are not split.
#[test]
fn a_plan_says_why_large_cells_are_not_split() {
    let scratch = Scratch::new();
    let at = |name: &str| scratch.0.join(name).to_str().unwrap().replace('\\', "/");
    let made = format!(
        r#", {{"algoname": "rasterize", "res": 0.2, "method": ["max"], "output": "{}"}}"#,
        at("r.tif")
    );
    let file = scratch.write("made.json", pipeline(WEST, &made));
    let (status, _, error) = run(&["run", &file, "--no-progress"]);
    assert_eq!(status, Some(0), "{error}");
    let shown = |memory: &str, output: &str, change: &dyn Fn(&mut serde_json::Value)| {
        let stages = format!(
            r#", {{"algoname": "load_raster", "uid": "r", "file": "{}"}},
            {{"algoname": "focal", "connect": "r", "size": 0.6, "output": "{}"}}"#,
            at("r.tif"),
            at(output)
        );
        let mut document = serde_json::from_str(&pipeline(WEST, &stages)).unwrap();
        change(&mut document);
        let file = scratch.write("p.json", document.to_string());
        let (status, shown, error) = run(&["plan", &file, "--memory", memory, "--threads", "1"]);
        assert_eq!(status, Some(0), "{error}");
        shown
    };
    let as_it_is = |_: &mut serde_json::Value| ();
    assert!(shown("8M", "a.tif", &as_it_is).contains("into squares of 10:"));
    for (memory, output, change, why) in [
        (
            "8M",
            "*_a.tif",
            &as_it_is as &dyn Fn(&mut serde_json::Value),
            "stage 4, 'focal': it writes a file for each chunk",
        ),
        (
            "4M",
            "a.tif",
            &as_it_is,
            "no size was found that is small enough",
        ),
        (
            "8M",
            "a.tif",
            &|document| document["pipeline"][0]["chunk"] = 200.into(),
            "`chunk` gives their size",
        ),
        (
            "8M",
            "a.tif",
            &|document| document["pipeline"][0]["independent_files"] = true.into(),
            "`independent_files` keeps each file to itself",
        ),
        (
            "8M",
            "a.tif",
            &|document| {
                for (key, value) in [("xmin", -1e6), ("ymin", -1e6), ("xmax", 1e7), ("ymax", 1e7)] {
                    document["pipeline"][1][key] = serde_json::json!([value]);
                }
            },
            "they are those of queries",
        ),
    ] {
        let shown = shown(memory, output, change);
        let whole = "the run does not split them, whatever their cells take: ";
        assert!(shown.contains(&format!("{whole}{why}\n")), "{why}: {shown}");
    }
}

/// D433: with the `chunk` that a plan names no chunk is too large, wherever the rasters lie,
/// whatever chunks the run has and however many threads; and one thread is not told that
/// fewer need less.
#[test]
fn the_chunk_that_a_plan_names_is_small_enough() {
    let scratch = Scratch::new();
    let at = |name: &str| scratch.0.join(name).to_str().unwrap().replace('\\', "/");
    let both = r#""synthetic/edges/tiles/west.las", "synthetic/edges/tiles/east.las""#;
    // Over all, over one file, and a fine one over a corner alone.
    let rasters = [
        (
            0.25,
            r#""xmin": [-1e6], "ymin": [-1e6], "xmax": [1e7], "ymax": [1e7]"#,
            both,
        ),
        (
            0.1,
            r#""xmin": [-1e6], "ymin": [-1e6], "xmax": [1e7], "ymax": [1e7]"#,
            WEST,
        ),
        (0.02, "CORNER", WEST),
    ];
    let (status, found, error) = run(&[
        "plan",
        &scratch.write("w.json", pipeline(WEST, SUMMARISE)),
        "--json",
    ]);
    assert_eq!(status, Some(0), "{error}");
    let found: serde_json::Value = serde_json::from_str(&found).unwrap();
    let [x, y] = [0, 1].map(|at| found["chunks"][0]["bounds"][at].as_f64().unwrap());
    let corner = format!(
        r#""xmin": [{x}], "ymin": [{y}], "xmax": [{}], "ymax": [{}]"#,
        x + 20.0,
        y + 20.0
    );
    for (number, (res, area, files)) in rasters.into_iter().enumerate() {
        let area = if area == "CORNER" { &corner } else { area };
        let text = format!(
            r#"{{"pipeline": [{{"algoname": "build_catalog", "files": [{files}]}},
                {{"algoname": "reader", {area}}}, {{"algoname": "rasterize", "res": {res},
                "window": {res}, "method": ["max"], "output": "{}"}}]}}"#,
            at(&format!("{number}.tif"))
        );
        let (status, _, error) = run(&["run", &scratch.write("made.json", text), "--no-progress"]);
        assert_eq!(status, Some(0), "{error}");
    }

    let mut state = 433_u64;
    let mut one_of = |count: u64| {
        // SplitMix64.
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (state ^ (state >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % count) as usize
    };
    let [mut named, mut none, mut threads_help] = [0; 3];
    for case in 0..50 {
        let mut stages = Vec::new();
        for number in 0..3 {
            if number == case % 3 || one_of(2) == 0 {
                let uid = format!("r{number}");
                stages.push(serde_json::json!({"algoname": "load_raster", "uid": uid,
                    "file": at(&format!("{number}.tif"))}));
                let mut taker = match one_of(3) {
                    0 => serde_json::json!({"algoname": "write_cog"}),
                    1 => serde_json::json!({"algoname": "pit_fill"}),
                    _ => serde_json::json!({"algoname": "focal", "size": 1, "fun": "mean"}),
                };
                taker["connect"] = uid.into();
                taker["output"] = at(&format!("never{number}.tif")).into();
                stages.push(taker);
            }
        }
        let files = [both, WEST][one_of(2)];
        let mut document: serde_json::Value = serde_json::from_str(&pipeline(files, "")).unwrap();
        let options = document["pipeline"].as_array_mut().unwrap();
        options.extend(stages);
        options[0]["buffer"] = [0.0, 2.5, 25.0][one_of(3)].into();
        options[0]["chunk"] = [0, 1000, 1000, 1000, 150][one_of(5)].into();
        let memory = ["6M", "10M", "20M", "40M", "80M"][one_of(5)];
        let threads = ["1", "2", "7"][one_of(3)];
        let plan = |document: &serde_json::Value| {
            let file = scratch.write("p.json", document.to_string());
            let (status, _, told) = run(&["plan", &file, "--memory", memory, "--threads", threads]);
            assert_eq!(status, Some(0), "{told}");
            told
        };
        let told = plan(&document);
        if !told.contains("for chunks, up to") {
            continue;
        }
        let what = format!("{document} {memory} {threads}: {told}");
        if let Some((_, after)) = told.split_once("smaller chunks, such as ") {
            let chunk: f64 = after.lines().next().unwrap().parse().unwrap();
            document["pipeline"][0]["chunk"] = chunk.into();
            let again = plan(&document);
            assert!(
                !again.contains("for chunks, up to"),
                "{chunk} of {what}{again}"
            );
            named += 1;
        } else if told.contains("smaller chunks, but no size was found that is small enough\n") {
            none += 1;
        } else {
            assert!(
                told.contains("; fewer threads need less\n") && threads != "1",
                "{what}"
            );
            threads_help += 1;
        }
    }
    println!("{named} named, {none} without, {threads_help} for the threads");
    assert!(named >= 10 && none > 0, "{named} {none}");
}

/// The tops of trees over a raster file and their crowns have the points of the chunks read
/// (8.1). Their cells count beside these: many more bytes than the few points take.
#[test]
fn the_cells_of_tops_and_crowns_over_a_raster_file_count() {
    let scratch = Scratch::new();
    let at = |name: &str| scratch.0.join(name).to_str().unwrap().replace('\\', "\\\\");
    let made = format!(
        r#", {{"algoname": "rasterize", "res": 0.1, "window": 0.1, "method": ["max"],
            "output": "{}"}}"#,
        at("made.tif")
    );
    let file = scratch.write("made.json", pipeline(WEST, &made));
    let (status, _, error) = run(&["run", &file, "--no-progress"]);
    assert_eq!(status, Some(0), "{error}");
    let load = format!(
        r#", {{"algoname": "load_raster", "uid": "r", "file": "{}"}}"#,
        at("made.tif")
    );
    let tops = r#", {"algoname": "local_maximum", "uid": "t", "connect": "r", "ws": 3}"#;
    let crowns = r#", {"algoname": "region_growing", "connect1": "r", "connect2": "t",
        "output": "never-made/c.tif"}"#;
    let [loaded, with_tops, with_crowns] = ["", tops, &format!("{tops}{crowns}")].map(|more| {
        let points = r#", {"algoname": "nothing", "loop": true}"#;
        let file = scratch.write("p.json", pipeline(WEST, &format!("{load}{more}{points}")));
        let budget = ["--memory", "20M", "--threads", "1"];
        let (status, plan, told) = run(&[&["plan", &file, "--json"], &budget[..]].concat());
        assert_eq!(status, Some(0), "{told}");
        let plan: serde_json::Value = serde_json::from_str(&plan).unwrap();
        assert_eq!(plan["mode"], "loaded");
        assert_eq!(
            told.contains("; the `chunk` option makes smaller chunks\n"),
            !more.is_empty(),
            "{told}"
        );
        plan["estimate"]["largest_memory"].as_u64().unwrap()
    });
    // The window of 1,000 by 1,000 cells, which nobody takes at first, and what looks for
    // the tops and grows the crowns.
    let window = 4_000_000;
    assert!(with_tops > loaded + 3 * window, "{loaded} {with_tops}");
    assert!(
        with_crowns > with_tops + 3 * window,
        "{with_tops} {with_crowns}"
    );
}

/// EN-10: what the raster of a pipeline is refused for ends a plan as it ends the run,
/// with the same words, and names the stage once.
#[test]
fn a_plan_refuses_the_rasters_that_a_run_refuses() {
    let scratch = Scratch::new();
    let west = fs::read(data().join("synthetic/edges/tiles/west.las")).unwrap();
    fs::write(scratch.0.join("west.las"), west).unwrap();
    fs::hard_link(
        scratch.0.join("west.las"),
        scratch.0.join("beside.tif.aux.xml"),
    )
    .unwrap();
    let path = |name: &str| scratch.0.join(name).to_str().unwrap().replace('\\', "/");
    let wkt = repository().join("tests/data/wkt/gdal_esri102003_wkt1.wkt");
    let wkt = serde_json::json!(fs::read_to_string(wkt).unwrap());
    for (name, res, why) in [
        ("a.img", "5", ".tif"),
        ("{XMIN}.vrt", "5", "no tag"),
        ("a.tif", "1e-7", "cells"),
        ("beside.tif", "5", ".aux.xml"),
    ] {
        let stages = format!(
            r#", {{"algoname": "set_crs", "wkt": {wkt}}}, {{"algoname": "rasterize",
            "res": {res}, "window": {res}, "method": ["max"], "output": "{}"}}"#,
            path(name)
        );
        let file = pipeline(&format!("{:?}", path("west.las")), &stages);
        let file = scratch.write("p.json", file);
        let [plan, ran] = ["plan", "run"].map(|command| {
            let (status, text, error) = run(&[command, &file]);
            assert_eq!((status, text.as_str()), (Some(2), ""), "{command}: {error}");
            assert_eq!(error.matches("rasterize").count(), 1, "{command}: {error}");
            assert!(error.contains(why), "{command}: {error}");
            error
        });
        assert_eq!(plan, ran);
    }
}

/// EN-24: what `write_las` holds of a chunk goes by the points that the chunk decodes,
/// so that a small budget runs small chunks side by side.
#[test]
fn what_a_stage_takes_goes_by_the_points_of_a_chunk() {
    let scratch = Scratch::new();
    let path = |name: &str| scratch.0.join(name).to_str().unwrap().replace('\\', "/");
    let writer = format!(
        r#", {{"algoname": "write_las", "output": "{}"}}"#,
        path("*.las")
    );
    let plans = ["", &writer].map(|stage| {
        let text = pipeline(
            r#""lasr/ept-test-multi/ept.json""#,
            &format!("{SUMMARISE}{stage}"),
        );
        let mut document: serde_json::Value = serde_json::from_str(&text).unwrap();
        document["pipeline"][0]["chunk"] = serde_json::json!(100);
        let file = scratch.write("p.json", document.to_string());
        let (status, plan, error) = run(&[&["plan", &file, "--json"], &MACHINE[..]].concat());
        assert_eq!((status, error.as_str()), (Some(0), ""));
        serde_json::from_str::<serde_json::Value>(&plan).unwrap()
    });
    let estimates = |plan: &serde_json::Value, of: &str| -> Vec<u64> {
        let chunks = plan["chunks"].as_array().unwrap().iter();
        chunks.filter_map(|c| c["estimate"][of].as_u64()).collect()
    };
    let decoded = estimates(&plans[0], "points_decoded");
    // Of the 73,403 points of the dataset.
    let (least, most) = (
        *decoded.iter().min().unwrap(),
        *decoded.iter().max().unwrap(),
    );
    assert!(decoded.len() > 4 && 2 * least < most, "{decoded:?}");
    let [without, with] = plans.each_ref().map(|plan| estimates(plan, "memory"));
    for ((points, without), with) in decoded.iter().zip(without).zip(with) {
        // The buffer of its file, once. A point as columns and as a record, and the
        // attributes that are read for it.
        let point = (with - without - (1 << 20)) / points;
        assert!((2 * 20..2 * 100).contains(&point), "{point} of {points}");
    }
}

/// Without `--memory` the budget is 60 % of what the machine has available (EN-22), as
/// much or as little as that is. Others take and free memory between the plan and the
/// looks at it here, so that half and twice as much will do, and another try.
#[test]
fn the_budget_is_a_part_of_what_is_available() {
    let scratch = Scratch::new();
    let file = scratch.write("p.json", pipeline(WEST, SUMMARISE));
    let available = || lasrust_engine::platform::available_memory().unwrap() / 10 * 6;
    let mut seen = Vec::new();
    for _ in 0..20 {
        let before = available();
        let mut command = Command::new(env!("CARGO_BIN_EXE_lasrust"));
        let output = piped(command.args(["plan", &file, "--json"]).current_dir(data()));
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let budget = plan["memory"]["budget"].as_u64().unwrap();
        let after = available();
        if (before.min(after) / 2..=before.max(after).saturating_mul(2)).contains(&budget) {
            return;
        }
        seen.push([before, budget, after]);
    }
    panic!("{seen:?}");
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
        error.starts_with("warning: 1 of 1 chunks need more memory than the 960.0 KiB"),
        "{error}"
    );
    assert!(
        error.ends_with("; the `chunk` option makes smaller chunks\n"),
        "{error}"
    );
}

/// Files that are run alone exclude `chunk`, so that it is no advice for them as they are.
#[test]
fn a_file_run_alone_beyond_the_budget() {
    let scratch = Scratch::new();
    let text = pipeline(r#""lasr/ept-test-multi/ept.json""#, SUMMARISE)
        .replace(r#""files""#, r#""independent_files": true, "files""#);
    let file = scratch.write("p.json", text);
    for command in [&["plan"][..], &["run", "--no-progress"]] {
        let (status, _, error) = run(&[command, &[&file, "--memory", "1M"]].concat());
        assert_eq!(status, Some(0), "{error}");
        let advice = "; without `independent_files`, the `chunk` option makes smaller chunks\n";
        assert!(error.contains(advice), "{error}");
    }
}

/// D452: beside the buffer of a run of files alone, which is 0, the plan says that of the
/// pieces of one that is split, whose points the estimate counts for each piece.
#[test]
fn a_plan_says_the_buffer_of_pieces() {
    let scratch = Scratch::new();
    // Of a plan nothing but the headers and the counts of the tiles is read.
    let folder = scratch.0.join("large");
    copy_folder(&data().join("synthetic/pdrf6/ept"), &folder);
    let counts = folder.join("ept-hierarchy/0-0-0-0.json");
    let text = fs::read_to_string(&counts).unwrap();
    let mut tiles: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut points = 0;
    for (_, count) in tiles.as_object_mut().unwrap() {
        // Not the one that stands for another page.
        if let Some(of_tile) = count.as_u64() {
            points += 100_000 * of_tile;
            *count = (100_000 * of_tile).into();
        }
    }
    fs::write(&counts, tiles.to_string()).unwrap();
    let mut ept: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(folder.join("ept.json")).unwrap()).unwrap();
    ept["points"] = points.into();
    fs::write(folder.join("ept.json"), ept.to_string()).unwrap();
    let source = format!("{:?}", folder.join("ept.json").to_str().unwrap());
    let stages = r#", {"algoname": "classify_with_ipf", "radius": 0.5, "n": 1}"#;
    let plan = |is_alone: bool| {
        let mut text: serde_json::Value = serde_json::from_str(&pipeline(&source, stages)).unwrap();
        text["pipeline"][0]["independent_files"] = is_alone.into();
        let file = scratch.write("p.json", text.to_string());
        let [text, plan] = [&[][..], &["--json"]].map(|options| {
            let (status, out, error) =
                run(&[&["plan", &file, "--memory", "64G"], options].concat());
            assert_eq!(status, Some(0), "{error}");
            out
        });
        let plan: serde_json::Value = serde_json::from_str(&plan).unwrap();
        (text, plan)
    };
    let [(text, plan), (plain_text, plain)] = [plan(true), plan(false)];
    let width = plain["buffer"].as_f64().unwrap();
    let pieces = plan["chunks"].as_array().unwrap().len();
    assert!(width > 0.0 && pieces > 1, "{width} {pieces}");
    assert_eq!(plan["buffer"], 0.0);
    assert_eq!(plan["buffer_of_pieces"].as_f64(), Some(width));
    assert_eq!(plain["buffer_of_pieces"], serde_json::Value::Null);
    let line = format!("\nbuffer       0, and {width} for the pieces of a file, from that file\n");
    assert!(text.contains(&line), "{text}");
    assert!(plain_text.contains(&format!("\nbuffer       {width}\n")));
    let of = |key: &str| plan["estimate"][key].as_f64().unwrap();
    assert_eq!(plan["estimate"], plain["estimate"]);
    assert!(of("points_kept") > points as f64);
}

/// EN-25: a plan and a run call the same chunks too large, also one that is so for its
/// decoder alone.
#[test]
fn a_plan_tells_the_chunks_that_a_run_tells() {
    let scratch = Scratch::new();
    let file = scratch.write("p.json", pipeline(WEST, SUMMARISE));
    let mut told = Vec::new();
    for memory in ["1M", "2M", "3M", "4M", "8M"] {
        let options = ["--threads", "1", "--memory", memory];
        let [plan, ran] = [&["plan"][..], &["run", "--no-progress"]].map(|command| {
            let (status, _, error) = run(&[command, &[&file], &options].concat());
            assert_eq!(status, Some(0), "{error}");
            // `chunks need more memory than the A that there are for chunks, up to B`,
            // and `chunk 0 needs B of memory, and there are A for chunks`. What the
            // process held is of the run alone (EN-28).
            let of_chunks = error
                .lines()
                .filter(|line| !line.contains("the process held"));
            let error: String = of_chunks.collect();
            let words: Vec<&str> = error.split([' ', ':', ',']).collect();
            let is_unit = |i: &usize| words[*i].ends_with("iB");
            let sizes = (1..words.len())
                .filter(is_unit)
                .map(|i| words[i - 1..=i].join(" "));
            let mut sizes: Vec<_> = sizes.collect();
            sizes.sort();
            sizes
        });
        assert_eq!(plan, ran, "{memory}");
        told.push(!plan.is_empty());
    }
    assert!(told[0] && !told[4], "{told:?}");
}

/// Smaller chunks are no advice where the stages take more than there is for each,
/// whatever its size (EN-24).
#[test]
fn chunks_that_a_stage_makes_too_large() {
    let scratch = Scratch::new();
    let output = scratch
        .0
        .join("*.laz")
        .to_str()
        .unwrap()
        .replace('\\', "\\\\");
    let writer = format!(r#", {{"algoname": "write_las", "output": "{output}"}}"#);
    let file = scratch.write(
        "p.json",
        pipeline(r#""lasr/ept-test-multi/ept.json""#, &writer),
    );
    let options = ["--threads", "8", "--memory", "4M", "--no-progress"];
    let (status, _, error) = run(&[&["plan", &file], &options[..]].concat());
    assert_eq!(status, Some(0), "{error}");
    assert!(error.ends_with("; fewer threads need less\n"), "{error}");
    let (status, _, error) = run(&[&["run", &file], &options[..]].concat());
    assert_eq!(status, Some(0), "{error}");
    assert!(error.contains("may exceed the budget\n"), "{error}");
}

/// Where there is memory for chunks and one is too large, the advice goes by the most
/// that the stages take for the points of a chunk, which goes by the threads.
#[test]
fn what_to_do_about_a_chunk_that_is_too_large() {
    let scratch = Scratch::new();
    let output = scratch.0.join("*.las").to_str().unwrap().replace('\\', "/");
    let writer = format!(r#", {{"algoname": "write_las", "output": "{output}"}}"#);
    let source = r#""lasr/ept-test-multi/ept.json""#;
    let file = scratch.write("p.json", pipeline(source, &writer));
    let smaller = "; the `chunk` option makes smaller chunks";
    for (threads, memory, planned, ran) in [
        ("1", "13100K", smaller, smaller),
        ("2", "17M", "; fewer threads need less", ""),
    ] {
        for (command, advice) in [("plan", planned), ("run", ran)] {
            let of = [command, &file, "--threads", threads, "--memory", memory];
            let quiet = (command == "run").then_some("--no-progress");
            let of: Vec<&str> = of.into_iter().chain(quiet).collect();
            let (status, _, error) = run(&of);
            assert_eq!(status, Some(0), "{error}");
            assert!(!error.contains(" 0 bytes "), "{error}");
            let end = format!("may exceed the budget{advice}\n");
            assert!(error.contains(&end), "{command} {threads}: {error}");
        }
    }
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
        let output = lasrust(&scratch.0, &[&["plan", &file], form].concat());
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
    let mut command = Command::new(env!("CARGO_BIN_EXE_lasrust"));
    command
        .args(running::with_memory(&["plan", "/dev/stdin"]))
        .current_dir(data())
        .stdin(reader)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = running::output(&mut command);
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
        let mut command = Command::new(env!("CARGO_BIN_EXE_lasrust"));
        command
            .args(running::with_memory(&["plan", &file]))
            .args(form)
            .current_dir(data())
            .stdout(writer)
            .stderr(Stdio::piped());
        let output = running::output(&mut command);
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(output.stderr, b"");
    }
}

/// What a stage takes is there once the chunk is whole, so the raster is loaded (EN-32).
#[test]
fn a_raster_that_a_stage_takes_is_loaded() {
    let scratch = Scratch::new();
    let west = data().join("synthetic/edges/tiles/west.las");
    fs::copy(west, scratch.0.join("west.las")).unwrap();
    let text = r#"{"pipeline": [
        {"algoname": "build_catalog", "files": ["west.las"]},
        {"algoname": "reader"},
        {"algoname": "rasterize", "uid": "r", "res": 4, "method": ["max"]},
        {"algoname": "transform_with", "connect": "r"}]}"#;
    let file = scratch.write("pipeline.json", text);
    let output = lasrust(&scratch.0, &["plan", &file]);
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    let printed = String::from_utf8(output.stdout).unwrap();
    assert!(printed.starts_with("mode         loaded"), "{printed}");
    let taker = ",\n        {\"algoname\": \"transform_with\", \"connect\": \"r\"}";
    assert!(text.contains(taker));
    let alone = text
        .replace(taker, "")
        .replace("\"res\"", "\"output\": \"a.tif\", \"res\"");
    let file = scratch.write("alone.json", alone);
    let printed = String::from_utf8(lasrust(&scratch.0, &["plan", &file]).stdout).unwrap();
    assert!(printed.starts_with("mode         streaming"), "{printed}");
}
