//! `lasrust run` as a user runs it (section 9, EN-9, EN-39, EN-44, EN-45): the corpus
//! against what lasR returned, the exit statuses, what goes to which stream, and
//! what is left on the disk.

mod cases;
mod features;
mod running;
#[path = "../../lasrust-engine/tests/schema/mod.rs"]
mod schema;
#[path = "../../lasrust-io/tests/golden/sha256.rs"]
mod sha256;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
#[cfg(unix)]
use std::time::Duration;
use std::time::{Instant, SystemTime};

#[cfg(unix)]
use running::Running;
use serde_json::Value;

/// The cases that run when this was written, and the files whose points are compared:
/// that none of them is lost.
const LEAST: (usize, usize) = (178, 49);
const LEAST_LARGE: (usize, usize) = (173, 30);

/// The cases of which lasrust refuses what lasR runs, by deviations that say so.
const REFUSED: [&str; 8] = [
    "filter_text_after_number",
    "reader_flag_on_stage",
    "reader_head_on_stage",
    "summarise_las15",
    "summarise_metrics_name_tail",
    "transform_matrix_unchecked",
    "write_las_gps_adjusted_first",
    "write_las_gps_week_first",
];

/// Copies the files of `tests/data` that a case names under `@COPY@`, with the `.lax`
/// beside each, for a case that changes its inputs.
fn copies_of(text: &str, to: &Path) {
    for name in text.split("\"@COPY@/").skip(1) {
        let name = name.split('"').next().unwrap();
        let from = data(name);
        let path = to.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, fs::read(&from).unwrap()).unwrap();
        if let Ok(index) = fs::read(from.with_extension("lax")) {
            fs::write(path.with_extension("lax"), index).unwrap();
        }
    }
}

/// The files of points that a pipeline indexes, none without `write_lax`. An error when
/// one of them, its `.lax` or an output does not lie in `scratch`, links followed: the
/// program would change what is not the case's own. Its paths are looked at and nothing
/// is run, a directory with all below it, and a VPC with the files that it names.
fn changed_by(text: &str, scratch: &Path) -> Result<Vec<PathBuf>, String> {
    let scratch = scratch.canonicalize().unwrap();
    let inside = |path: &Path| {
        // What is not there yet is made in the directory above it.
        let there = path.ancestors().find(|p| p.symlink_metadata().is_ok());
        let there = there.and_then(|p| p.canonicalize().ok());
        let goes_up = path
            .components()
            .any(|c| c == std::path::Component::ParentDir);
        if there.is_some_and(|p| p.starts_with(&scratch)) && !goes_up {
            return Ok(());
        }
        Err(format!("{} is not the case's own", path.display()))
    };
    let pipeline: Value = serde_json::from_str(text).unwrap();
    let stages = pipeline["pipeline"].as_array().unwrap();
    let logs = ["log_file", "progress_file", "profile_file"];
    let logs = logs.map(|key| &pipeline["processing"][key]);
    let outputs = stages.iter().map(|stage| &stage["output"]).chain(logs);
    for output in outputs.filter_map(Value::as_str).filter(|o| !o.is_empty()) {
        inside(Path::new(output))?;
    }
    if stages.iter().all(|stage| stage["algoname"] != "write_lax") {
        return Ok(Vec::new());
    }
    let mut waiting: Vec<PathBuf> = Vec::new();
    for stage in stages {
        let files = match &stage["files"] {
            Value::Array(files) => &files[..],
            file => std::slice::from_ref(file),
        };
        waiting.extend(files.iter().filter_map(Value::as_str).map(PathBuf::from));
    }
    let mut clouds = Vec::new();
    while let Some(path) = waiting.pop() {
        inside(&path)?;
        if path.is_dir() {
            let below = fs::read_dir(&path).unwrap();
            waiting.extend(below.map(|entry| entry.unwrap().path()));
        } else if path.extension().is_some_and(|e| e == "vpc") {
            let features = json(&path)["features"].as_array().unwrap().clone();
            let assets = features.iter().map(|f| f["assets"].as_object().unwrap());
            let names = assets.flat_map(|a| a.values().map(|a| a["href"].as_str().unwrap()));
            // As the program finds them; one with `..` is refused though it may lead back.
            let folder = path.parent().unwrap();
            for name in names.map(str::trim) {
                if name.contains("://") {
                    return Err(format!("{name} is not the case's own"));
                }
                waiting.push(folder.join(name.trim_start_matches("./")));
            }
        } else if path.extension().is_some_and(|e| e == "las" || e == "laz") {
            inside(&path.with_extension("lax"))?;
            clouds.push(path);
        } else if path.extension().is_none_or(|e| e != "lax") {
            // A pattern too, which no case has.
            return Err(format!("{} is no file of points", path.display()));
        }
    }
    Ok(clouds)
}

/// A case that would change a file that is not its own is refused before the program
/// starts, and the file is as it was: named itself, by its directory, a pattern, a link
/// or a VPC, alone or beside a copy, and as an output.
#[test]
fn a_case_that_changes_a_fixture_is_refused() {
    // A place of its own for the fixtures, should the case run after all.
    let (fixtures, own) = (Scratch::new(), Scratch::new());
    let copy = |to: &Path| fs::copy(data("indexes/plain/sparse.las"), to).unwrap();
    let cloud = fixtures.0.join("t.las");
    let mine = own.0.join("t.las");
    copy(&cloud);
    copy(&mine);
    let vpc = |at: &Scratch, name: &str| {
        let path = at.0.join(name.replace(['/', '\\', ':'], "_") + ".vpc");
        let asset = serde_json::json!({"features": [{"assets": {"data": {"href": name}}}]});
        fs::write(&path, asset.to_string()).unwrap();
        path
    };
    let up = format!("../{}/t.las", fixtures.0.file_name().unwrap().display());
    let others = vec![
        cloud.clone(),
        fixtures.0.clone(),
        fixtures.0.join("*.las"),
        own.0.join(&up),
        vpc(&fixtures, "./t.las"),
        vpc(&own, cloud.to_str().unwrap()),
        vpc(&own, &up),
        vpc(&own, &format!(" {}", cloud.display())),
        vpc(&own, &format!("file://{}", cloud.display())),
    ];
    #[cfg(unix)]
    let others = {
        use std::os::unix::fs::symlink;
        symlink(&cloud, own.0.join("link.las")).unwrap();
        symlink(&fixtures.0, own.0.join("folder")).unwrap();
        copy(&own.0.join("beside.las"));
        symlink(fixtures.0.join("t.lax"), own.0.join("beside.lax")).unwrap();
        let links = ["link.las", "folder", "folder/t.las", "beside.las"];
        [others, links.map(|n| own.0.join(n)).to_vec()].concat()
    };
    let text = |files: &[&Path], stage: &str, output: &Path| {
        serde_json::json!({"pipeline": [
            {"algoname": "build_catalog", "files": files},
            {"algoname": "reader"},
            {"algoname": stage, "output": output},
        ]})
        .to_string()
    };
    let none = Path::new("");
    let _fixtures = Untouched::new(&fixtures.0);
    let index = serde_json::json!({"expect": {"outcome": "ok"}});
    for other in &others {
        for files in [vec![&**other], vec![&*mine, &**other]] {
            let case = text(&files, "write_lax", none);
            let found = changed_by(&case, &own.0);
            assert!(found.is_err(), "{}: {found:?}", other.display());
            // The other stages may read them.
            assert_eq!(
                changed_by(&text(&files, "summarise", none), &own.0),
                Ok(vec![])
            );
            let case = std::panic::catch_unwind(|| {
                let of = Case {
                    id: "one that is refused",
                    of: &index,
                    deviations: &[],
                };
                of.runs(&case)
            });
            let told = case.unwrap_err().downcast::<String>().unwrap();
            assert!(told.starts_with("one that is refused: "), "{told}");
        }
    }
    let output = text(&[&mine], "write_las", &fixtures.0.join("new.las"));
    assert!(changed_by(&output, &own.0).is_err());
    let output = text(&[&mine], "write_las", &own.0.join("new/a.las"));
    assert_eq!(changed_by(&output, &own.0), Ok(vec![]));
    let own_files = text(&[&mine, &vpc(&own, "./t.las")], "write_lax", none);
    assert_eq!(changed_by(&own_files, &own.0).unwrap().len(), 2);
}

/// Whether an index lies beside a file or in it.
fn has_index(file: &Path) -> bool {
    let holds = |bytes: &[u8]| bytes.windows(4).any(|four| four == b"LASX");
    file.with_extension("lax").is_file() || holds(&fs::read(file).unwrap())
}

/// The files below a directory with their lengths and times: a run of the corpus
/// changes none of the fixtures, also when a case fails (IO-51).
struct Untouched(PathBuf, BTreeMap<PathBuf, (u64, SystemTime)>);

impl Untouched {
    fn new(dir: &Path) -> Self {
        Self(dir.to_owned(), files_below(dir))
    }
}

impl Drop for Untouched {
    fn drop(&mut self) {
        let after = files_below(&self.0);
        let of = |file: &PathBuf| after.get(file) != self.1.get(file);
        let changed: Vec<_> = after
            .keys()
            .chain(self.1.keys())
            .filter(|f| of(f))
            .collect();
        if !changed.is_empty() {
            println!("the corpus changed {changed:?}");
        }
        // A second panic would hide the first.
        assert!(changed.is_empty() || std::thread::panicking());
    }
}

#[test]
fn a_changed_fixture_is_seen() {
    let scratch = Scratch::new();
    fs::write(scratch.at("t.las"), "points").unwrap();
    drop(Untouched::new(&scratch.0));
    let change = |name: &str| {
        let _fixtures = Untouched::new(&scratch.0);
        fs::write(scratch.at(name), "an index").unwrap();
    };
    for name in ["t.lax", "t.las"] {
        let changed = std::panic::AssertUnwindSafe(|| change(name));
        assert!(std::panic::catch_unwind(changed).is_err(), "{name}");
    }
}

fn files_below(dir: &Path) -> BTreeMap<PathBuf, (u64, SystemTime)> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap().map(Result::unwrap) {
        let of = entry.metadata().unwrap();
        if of.is_dir() {
            found.extend(files_below(&entry.path()));
        } else {
            found.insert(entry.path(), (of.len(), of.modified().unwrap()));
        }
    }
    found
}

/// The cases whose files agree with lasR's within a tolerance and not to the byte, which
/// the tests of the engine compare (`points::shape`).
const WITHIN: [&str; 6] = [
    "svd_both",
    "svd_chunks",
    "svd_few",
    "svd_letters",
    "svd_nearest",
    "svd_sphere",
];

/// Records of `labels.laz` of `crowns_label` with the numbers that lasR stores in them:
/// each point lies exactly as near to a cell of one tree as to one of another (V447).
const TIES: [(usize, i32); 12] = [
    (3841, 9400),
    (3991, 3300),
    (4510, 900),
    (9798, 9900),
    (12578, 1600),
    (19264, 15200),
    (24807, 13700),
    (28290, 9400),
    (28583, 900),
    (30196, 15200),
    (30453, 15200),
    (36829, 5300),
];

fn repository() -> PathBuf {
    // Not made canonical, which on Windows takes no `/` any more.
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn data(name: &str) -> PathBuf {
    let root = repository().join("tests").join("data");
    name.split('/').fold(root, |path, part| path.join(part))
}

/// The report of a run, which is as its schema says.
fn report_at(path: &str) -> Value {
    let report = json(Path::new(path));
    schema::assert_valid("report", &report);
    report
}

fn json(path: &Path) -> Value {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap()
}

/// A directory of a test, removed when it is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("lasrust-run-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn at(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }

    /// A pipeline over these files, with a reader and these stages.
    fn pipeline(&self, files: &[&Path], stages: &str) -> String {
        let files: Vec<String> = files.iter().map(|f| in_json(f)).collect();
        let text = format!(
            r#"{{"pipeline": [{{"algoname": "build_catalog", "files": [{}]}},
            {{"algoname": "reader"}}{stages}]}}"#,
            files.join(", ")
        );
        let path = self.at("p.json");
        fs::write(&path, text).unwrap();
        path
    }

    fn names(&self) -> BTreeSet<String> {
        let files = fs::read_dir(&self.0).unwrap();
        let name = |f: std::io::Result<fs::DirEntry>| f.unwrap().file_name();
        files.map(|f| name(f).into_string().unwrap()).collect()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn in_json(path: &Path) -> String {
    Value::from(path.to_str().unwrap()).to_string()
}

const SUMMARISE: &str = r#", {"algoname": "summarise"}"#;

fn lasrust(arguments: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lasrust"));
    set(&mut command, arguments);
    command
}

/// Gives a command its arguments, no input, and pipes for what it writes.
fn set(command: &mut Command, arguments: &[&str]) {
    let arguments = running::with_memory(arguments);
    command.args(arguments).stdin(Stdio::null());
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
}

/// The status, standard output and standard error of a command.
fn ran(command: &mut Command) -> (Option<i32>, String, String) {
    let Output {
        status,
        stdout,
        stderr,
    } = running::output(command);
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (status.code(), text(stdout), text(stderr))
}

fn run(arguments: &[&str]) -> (Option<i32>, String, String) {
    ran(&mut lasrust(arguments))
}

/// A LAZ file whose points cannot be decoded, which only a read of them shows.
fn damaged(scratch: &Scratch) -> PathBuf {
    let mut bytes = fs::read(data("synthetic/pdrf6/dataset.laz")).unwrap();
    let points = u32::from_le_bytes(bytes[96..100].try_into().unwrap()) as usize;
    bytes[points + 48..points + 148].fill(0xff);
    let path = scratch.0.join("damaged.laz");
    fs::write(&path, bytes).unwrap();
    path
}

/// A case of the corpus with its deviations from lasR.
struct Case<'a> {
    id: &'a str,
    /// Of the index of the corpus.
    of: &'a Value,
    /// Those of the manifest, which are more than those of the index; for a case
    /// without golden files, which it does not have, those of the index.
    deviations: &'a [Value],
}

impl Case<'_> {
    /// Whether a deviation names the value at a JSON pointer of the result, one
    /// above it, or the whole result (`tests/golden/README.md`).
    fn skips(&self, pointer: &str) -> bool {
        let fields = self
            .deviations
            .iter()
            .flat_map(|d| d["fields"].as_array().unwrap());
        fields.filter_map(Value::as_str).any(|field| {
            let below = || pointer.strip_prefix(field);
            field == "result.json"
                || field.starts_with('/')
                    && below().is_some_and(|b| b.is_empty() || b.starts_with('/'))
        })
    }

    fn compare(&self, pointer: &str, found: &Value, golden: &Value) {
        let id = self.id;
        if self.skips(pointer) {
            return;
        }
        match (found, golden) {
            (Value::Object(found), Value::Object(golden)) => {
                assert!(found.keys().eq(golden.keys()), "{id}: {pointer}");
                for (key, found) in found {
                    self.compare(&format!("{pointer}/{key}"), found, &golden[key]);
                }
            }
            (Value::Array(found), Value::Array(golden)) => {
                assert_eq!(found.len(), golden.len(), "{id}: {pointer}");
                for (n, (found, golden)) in found.iter().zip(golden).enumerate() {
                    self.compare(&format!("{pointer}/{n}"), found, golden);
                }
            }
            // The text of GDAL for a code, or that of the source (V30).
            _ if pointer.ends_with("/crs/wkt") => {
                assert_eq!(found == "", golden == "", "{id}: {pointer}");
            }
            // The tolerance of the manifest: lasR adds in the order of its threads.
            _ if ["/area", "/density", "/pulse_density"]
                .iter()
                .any(|end| pointer.ends_with(end)) =>
            {
                let (found, golden) = (found.as_f64().unwrap(), golden.as_f64().unwrap());
                let within = 1e-12 * golden.abs();
                assert!((found - golden).abs() <= within, "{id}: {pointer}: {found}");
            }
            _ => assert_eq!(found, golden, "{id}: {pointer}"),
        }
    }

    /// Whether a deviation names this field of a file, or the file.
    fn names(&self, file: &str, field: &str) -> bool {
        let fields = self.deviations.iter().map(|d| d["fields"].as_array());
        let mut fields = fields.flat_map(|fields| fields.unwrap());
        fields.any(|f| f == file || *f == format!("{file}#{field}"))
    }

    /// Compares the point records of a written file with what lasR wrote, and says
    /// whether it did: where a deviation names the points it is left to the tests of
    /// the engine, which compare each attribute that no deviation names, and so are the
    /// cases of [`WITHIN`].
    fn compare_points(&self, path: &Path) -> bool {
        let name = path.file_name().unwrap().to_str().unwrap();
        if self.names(name, "points") || WITHIN.contains(&self.id) {
            return false;
        }
        let id = self.id;
        let golden = repository().join("tests/golden").join(id);
        let points = &json(&golden.join(format!("{name}.json")))["points"];
        let mut bytes = fs::read(path).unwrap();
        // The bit that LASzip sets in the byte of the format.
        if bytes[104] & 0x80 != 0 {
            // By the program itself, as its records.
            let scratch = Scratch::new();
            let plain = scratch.0.join("plain.las");
            let output = in_json(&plain);
            let stage = format!(r#", {{"algoname": "write_las", "output": {output}}}"#);
            let (status, _, error) = run(&["run", &scratch.pipeline(&[path], &stage)]);
            assert_eq!(status, Some(0), "{id}: {name}: {error}");
            bytes = fs::read(plain).unwrap();
        }
        let number = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let length = usize::from(u16::from_le_bytes([bytes[105], bytes[106]]));
        let count = points["count"].as_u64().unwrap();
        // Of LAS 1.4 the count of 64 bits, which every version has.
        let counted = if bytes[25] >= 4 {
            u64::from_le_bytes(bytes[247..255].try_into().unwrap())
        } else {
            u64::from(number(107))
        };
        assert_eq!(counted, count, "{id}: {name}");
        let start = number(96) as usize;
        let mut records = bytes[start..start + count as usize * length].to_vec();
        if id == "crowns_label" {
            // The number of the tree ends a record. With these every byte is that of lasR.
            for (record, number) in TIES {
                let place = &mut records[(record + 1) * length - 4..][..4];
                assert_ne!(place, number.to_le_bytes(), "{id}: {name}: {record}");
                place.copy_from_slice(&number.to_le_bytes());
            }
        }
        let mut key = "records_sha256";
        if self.names(name, "order") {
            let mut sorted: Vec<&[u8]> = records.chunks_exact(length).collect();
            sorted.sort_unstable();
            records = sorted.concat();
            key = "records_sha256_sorted";
        }
        let found = sha256::hex(&sha256::sha256(&records));
        assert_eq!(points[key], found, "{id}: {name}: its points");
        true
    }

    /// Compares the features of a written file with those that lasR wrote, but for what
    /// deviations name.
    fn compare_features(&self, path: &Path) {
        let (id, name) = (self.id, path.file_name().unwrap().to_str().unwrap());
        let golden = repository().join("tests/golden").join(id);
        let golden = json(&golden.join(format!("{name}.json")));
        let is_named = |field: &str| self.names(name, field);
        let compared = features::compare(&fs::read_to_string(path).unwrap(), &golden, &is_named);
        compared.unwrap_or_else(|difference| panic!("{id}: {name}: {difference}"));
    }

    /// Runs the case, and says of how many files it compared the points.
    fn runs(&self, text: &str) -> usize {
        let id = self.id;
        let mut compared = 0;
        let scratch = Scratch::new();
        let out = scratch.0.join("out");
        fs::create_dir(&out).unwrap();
        // As JSON writes a path of Windows.
        let within = |path: &Path| in_json(path).trim_matches('"').to_owned();
        let copies = scratch.0.join("copy");
        copies_of(text, &copies);
        let text = text
            .replace("@COPY@", &within(&copies))
            .replace("@TESTDATA@", &within(&data("")))
            .replace("@OUT@", &within(&out));
        let copied = changed_by(&text, &scratch.0).unwrap_or_else(|e| panic!("{id}: {e}"));
        let pipeline = scratch.at("p.json");
        fs::write(&pipeline, &text).unwrap();
        let report = scratch.at("report.json");
        let options = ["--no-progress", "--report", &report];
        let (status, printed, error) = run(&[&["run", &pipeline][..], &options].concat());
        // Of one that is refused before it is planned there is none.
        if Path::new(&report).exists() {
            report_at(&report);
        } else {
            assert_ne!(status, Some(0), "{id}");
        }
        let lines: Vec<&str> = error.lines().collect();
        let once: BTreeSet<&&str> = lines.iter().collect();
        assert_eq!(once.len(), lines.len(), "{id}: told twice: {error}");
        let deviates = !self.deviations.is_empty();
        let golden = repository().join("tests/golden").join(id);
        if status == Some(0) {
            let found: Value = serde_json::from_str(&printed).unwrap();
            schema::assert_valid("result", &found);
            if self.of["expect"]["outcome"] == "ok" {
                let golden = json(&golden.join("result.json"));
                let shown = printed.replace(&within(&out), "@OUT@").replace("\\\\", "/");
                self.compare("", &serde_json::from_str(&shown).unwrap(), &golden);
            } else {
                assert!(deviates, "{id}: lasR fails");
            }
            for stage in found.as_array().unwrap() {
                // One of `load_matrix` is the bare matrix.
                let values = stage
                    .as_object()
                    .into_iter()
                    .flat_map(|stage| stage.values());
                let files = values.filter_map(Value::as_array);
                for file in files.flatten().filter_map(Value::as_str) {
                    let file = Path::new(file);
                    assert!(file.is_file(), "{id}: {}", file.display());
                    let is_vector = file.extension().is_some_and(|e| e == "geojson");
                    if is_vector && self.of["expect"]["outcome"] == "ok" {
                        self.compare_features(file);
                    }
                    let is_cloud = file.extension().is_some_and(|e| e == "las" || e == "laz");
                    if is_cloud && self.of["expect"]["outcome"] == "ok" {
                        compared += usize::from(self.compare_points(file));
                    }
                }
            }
        } else {
            let fails = self.of["expect"]["outcome"] != "ok" || REFUSED.contains(&id);
            assert!(fails && printed.is_empty(), "{id}: {status:?}: {error}");
            assert!(matches!(status, Some(1 | 2)), "{id}: {status:?}: {error}");
            let last = error.lines().last().unwrap_or_default();
            assert!(last.starts_with("error: "), "{id}: {error}");
        }
        for file in copied {
            assert!(has_index(&file), "{id}: {}", file.display());
        }
        let left = fs::read_dir(&out).unwrap();
        let left = left.map(|file| file.unwrap().file_name().into_string().unwrap());
        let part: Vec<String> = left.filter(|name| name.contains(".part")).collect();
        assert!(part.is_empty(), "{id}: {part:?}");
        compared
    }
}

/// Runs the cases of the corpus, those on the data directory or the others,
/// several at a time, and gives how many, and of how many files the points were
/// compared.
fn corpus(large: Option<&Path>) -> (usize, usize) {
    let index = json(&repository().join("tests/corpus/index.json"));
    let manifest = json(&repository().join("tests/golden/manifest.json"));
    let cases = index["cases"].as_array().unwrap();
    let (done, compared) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let _fixtures = Untouched::new(&data(""));
    let _large = large.map(|dir| Untouched::new(&dir.join("lasr")));
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    let name = |of: &Value| of["id"].as_str().unwrap().to_owned();
    cases::each(cases, threads, name, |of| {
        let file = repository().join(of["file"].as_str().unwrap());
        let mut text = fs::read_to_string(file).unwrap();
        if text.contains("@DATA@") != large.is_some() {
            return;
        }
        if let Some(dir) = large {
            text = text.replace("@DATA@", in_json(dir).trim_matches('"'));
        }
        let id = of["id"].as_str().unwrap();
        let of_manifest = manifest["cases"][id]["deviations"].as_array();
        let deviations = of_manifest.or(of["deviations"].as_array()).unwrap();
        let case = Case { id, of, deviations };
        // Of a run that does not end only the first line is there.
        println!("{id} starts");
        let start = Instant::now();
        compared.fetch_add(case.runs(&text), Ordering::Relaxed);
        done.fetch_add(1, Ordering::Relaxed);
        println!("{id} took {:.1?}", start.elapsed());
    });
    (done.into_inner(), compared.into_inner())
}

#[test]
fn the_corpus_gives_what_lasr_gives() {
    let done = corpus(None);
    println!("{done:?} ran and compared");
    assert!(done.0 >= LEAST.0 && done.1 >= LEAST.1, "{done:?}");
}

#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_the_corpus_gives_what_lasr_gives() {
    let dir = std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA is not set");
    let done = corpus(Some(Path::new(&dir)));
    println!("{done:?} ran and compared");
    assert!(
        done.0 >= LEAST_LARGE.0 && done.1 >= LEAST_LARGE.1,
        "{done:?}"
    );
}

/// The directories of `tests/data/indexes` with what lasrust writes, and whether the
/// index is inside the LAZ file.
const OWN: [(&str, bool); 2] = [("own_beside", false), ("own_inside", true)];

/// Indexes the plain files of `tests/data/indexes`, and gives every file with its name.
fn indexed(embedded: bool) -> BTreeMap<String, Vec<u8>> {
    let scratch = Scratch::new();
    let dir = scratch.0.join("files");
    fs::create_dir(&dir).unwrap();
    let files = ["dense.laz", "sparse.las"].map(|name| {
        let file = dir.join(name);
        fs::write(
            &file,
            fs::read(data(&format!("indexes/plain/{name}"))).unwrap(),
        )
        .unwrap();
        file
    });
    let stage = format!(r#", {{"algoname": "write_lax", "embedded": {embedded}}}"#);
    let pipeline = scratch.pipeline(&[&files[0], &files[1]], &stage);
    let (status, _, error) = run(&["run", &pipeline]);
    assert_eq!(status, Some(0), "{error}");
    files_in(&dir)
}

fn files_in(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let name = |path: &Path| path.file_name().unwrap().to_str().unwrap().to_owned();
    let files = files_below(dir).into_keys();
    files.map(|f| (name(&f), fs::read(&f).unwrap())).collect()
}

/// The files that lasR reads in the cases `lax_of_lasr_rs` and
/// `lax_of_lasr_rs_embedded` are what the program writes.
#[test]
fn the_indexes_that_lasr_read_are_those_of_the_program() {
    for (name, embedded) in OWN {
        let found = indexed(embedded);
        let kept = files_in(&data(&format!("indexes/{name}")));
        assert!(found.keys().eq(kept.keys()), "{name}: {:?}", found.keys());
        for (file, bytes) in &found {
            assert!(*bytes == kept[file], "{name}/{file}");
        }
    }
}

/// `cargo test -p lasrust-cli --test run -- --ignored write_the_indexes`, then
/// `tools/reference/run.sh run` and `golden`.
#[test]
#[ignore = "writes tests/data/indexes"]
fn write_the_indexes() {
    for (name, embedded) in OWN {
        let dir = data(&format!("indexes/{name}"));
        fs::create_dir_all(&dir).unwrap();
        for (file, bytes) in indexed(embedded) {
            fs::write(dir.join(file), bytes).unwrap();
        }
    }
}

/// A wrong index costs a warning and no point: the results are those of the case that
/// makes the indexes anew, where lasR loses points (V86).
#[test]
fn a_wrong_index_loses_no_point() {
    for case in ["write_lax_wrong", "write_lax_wrong_embedded"] {
        let scratch = Scratch::new();
        let file = repository().join(format!("tests/corpus/{case}.json"));
        let text = fs::read_to_string(file).unwrap();
        let within = |path: &Path| in_json(path).trim_matches('"').to_owned();
        let copies = scratch.0.join("copy");
        copies_of(&text, &copies);
        let text = text.replace("@COPY@", &within(&copies));
        let pipeline = scratch.at("p.json");
        fs::write(&pipeline, text.replace("@OUT@", &within(&scratch.0))).unwrap();
        let (status, printed, error) = run(&["run", &pipeline, "--no-progress"]);
        assert_eq!(status, Some(0), "{case}: {error}");
        assert_eq!(error.matches("`overwrite`").count(), 2, "{case}: {error}");
        let golden = repository().join("tests/golden/write_lax_overwrite");
        let found: Value = serde_json::from_str(&printed).unwrap();
        let count = |of: &Value| of[0]["summary"]["npoints"].as_u64().unwrap();
        assert_eq!(
            count(&found),
            count(&json(&golden.join("result.json"))),
            "{case}"
        );
        let of = Case {
            id: "write_lax_overwrite",
            of: &Value::Null,
            deviations: &[],
        };
        assert!(of.compare_points(&scratch.0.join("points.las")), "{case}");
    }
}

/// The texts of `info` go to standard error, in the order of the chunks, and an
/// edited attribute shows in the result (CL-2, V23, ST-4).
#[test]
fn the_texts_of_info_are_no_result() {
    let scratch = Scratch::new();
    let [west, east] = ["west", "east"].map(|t| data(&format!("synthetic/edges/tiles/{t}.las")));
    let stages = r#", {"algoname": "edit_attribute", "attribute": "Classification", "value": 7},
        {"algoname": "info"}, {"algoname": "summarise"}"#;
    let file = scratch.pipeline(&[&west, &east], stages);
    let (status, printed, error) = run(&["run", &file, "--no-progress"]);
    assert_eq!(status, Some(0), "{error}");
    let points = error.lines().filter(|line| line.starts_with("Points "));
    let points: Vec<&str> = points.collect();
    assert_eq!(
        points,
        ["Points       : 113.00", "Points       : 112.00"],
        "{error}"
    );
    let result: Value = serde_json::from_str(&printed).unwrap();
    assert_eq!(result.as_array().unwrap().len(), 1);
    let classes = &result[0]["summary"]["npoints_per_class"];
    assert_eq!(*classes, serde_json::json!([[7, 225]]));
}

/// The stages on voxels and cells: `plan` names the buffer that they need together, and
/// `run` gives one point of each cell, here by file and in one chunk (FX-19, EN-15).
#[test]
fn stages_on_cells_leave_one_point_of_each() {
    let scratch = Scratch::new();
    let [west, east] = ["west", "east"].map(|t| data(&format!("synthetic/edges/tiles/{t}.las")));
    let stages = r#", {"algoname": "filter_grid", "res": 40, "operator": "max"},
        {"algoname": "classify_with_ivf", "res": 20, "n": 1}, {"algoname": "sort"},
        {"algoname": "summarise"}"#;
    let file = scratch.pipeline(&[&west, &east], stages);
    let (status, plan, error) = run(&["plan", &file, "--json"]);
    assert_eq!(status, Some(0), "{error}");
    let plan: Value = serde_json::from_str(&plan).unwrap();
    // 40 and twice 20.
    let told = plan.to_string();
    assert!(told.contains(r#""buffer":80.0"#), "{told}");
    let mut summaries = Vec::new();
    for chunk in ["", r#""chunk": 1e6, "#] {
        let text = fs::read_to_string(&file).unwrap();
        fs::write(
            &file,
            text.replace(r#""files""#, &format!(r#"{chunk}"files""#)),
        )
        .unwrap();
        let (status, printed, error) = run(&["run", &file, "--no-progress"]);
        assert_eq!(status, Some(0), "{error}");
        let result: Value = serde_json::from_str(&printed).unwrap();
        summaries.push(result[0]["summary"]["npoints"].as_u64().unwrap());
    }
    assert_eq!(summaries[0], summaries[1]);
    assert!((9..=24).contains(&summaries[0]), "{summaries:?}");
}

/// ST-18: `plan` names the buffer of five times the resolution, and `run` finds ground,
/// the same on one thread and on more; what makes no sense is refused by both.
#[test]
fn a_cloth_finds_the_ground() {
    let scratch = Scratch::new();
    let file = data("synthetic/pdrf6/dataset.las");
    let stages = |more: &str| {
        format!(
            r#", {{"algoname": "classify_with_csf", "class": 77{more}}},
            {{"algoname": "summarise"}}"#
        )
    };
    let pipeline = scratch.pipeline(&[&file], &stages(r#", "cloth_resolution": 0.75"#));
    let (status, plan, error) = run(&["plan", &pipeline, "--json"]);
    assert_eq!(status, Some(0), "{error}");
    assert!(plan.contains("3.75"), "{plan}");
    let printed = ["1", "4"].map(|threads| {
        let (status, printed, error) =
            run(&["run", &pipeline, "--no-progress", "--threads", threads]);
        assert_eq!(status, Some(0), "{error}");
        printed
    });
    assert_eq!(printed[0], printed[1]);
    let result: Value = serde_json::from_str(&printed[0]).unwrap();
    let classes = result[0]["summary"]["npoints_per_class"].clone();
    let ground = classes.as_array().unwrap().iter().find(|c| c[0] == 77);
    assert!(ground.unwrap()[1].as_u64().unwrap() > 0, "{classes}");

    let refused = scratch.pipeline(&[&file], &stages(r#", "time_step": 0"#));
    for command in ["plan", "run"] {
        let (status, printed, error) = run(&[command, &refused]);
        assert_eq!((status, printed.as_str()), (Some(2), ""), "{error}");
        let expected = "'classify_with_csf': `time_step` must be a number above 0";
        assert!(error.contains(expected), "{error}");
    }
}

/// A COPC file of few points needs little memory, however many threads there are, and
/// the run does not say that it had too little (IO-66).
#[test]
fn a_small_copc_file_has_enough_memory() {
    let scratch = Scratch::new();
    let output = in_json(Path::new(&scratch.at("a.copc.laz")));
    let stages = format!(r#", {{"algoname": "write_las", "output": {output}}}"#);
    let file = scratch.pipeline(&[&data("synthetic/pdrf6/dataset.las")], &stages);
    let few = ["--threads", "8", "--memory", "100M"];
    for options in [few, ["--threads", "36", "--memory", "512M"]] {
        let (status, _, error) = run(&[&["run", &file, "--no-progress"], &options[..]].concat());
        assert_eq!(status, Some(0), "{error}");
        assert!(!error.contains("more than there was"), "{error}");
    }
}

/// A run that did all: the result alone on standard output, or in its file, and
/// the report in its own.
#[test]
fn a_run_that_is_done() {
    let scratch = Scratch::new();
    let file = scratch.pipeline(&[&data("synthetic/edges/tiles/west.las")], SUMMARISE);
    let (status, printed, error) = run(&["run", &file]);
    assert_eq!(status, Some(0), "{error}");
    let result: Value = serde_json::from_str(&printed).unwrap();
    assert!(result[0]["summary"]["npoints"].as_u64() > Some(0));
    assert!(printed.ends_with("]\n"), "{printed}");
    assert_eq!(scratch.names(), BTreeSet::from(["p.json".to_owned()]));

    let (result, report) = (scratch.at("result.json"), scratch.at("report.json"));
    let (status, out, _) = run(&["run", &file, "--result", &result, "--report", &report]);
    assert_eq!((status, out.as_str()), (Some(0), ""));
    assert_eq!(fs::read_to_string(&result).unwrap(), printed);
    assert_eq!(report_at(&report)["outcome"], "completed");
    let names = ["p.json", "report.json", "result.json"].map(String::from);
    assert_eq!(scratch.names(), BTreeSet::from(names));
}

/// A chunk that fails ends the run with 1 and no result. With `--keep-going` the
/// others run, there is a result, and the status is 1 all the same (EN-44).
#[test]
fn a_run_that_fails() {
    let scratch = Scratch::new();
    let damaged = damaged(&scratch);
    let file = scratch.pipeline(&[&damaged, &data("synthetic/pdrf6/dataset.las")], SUMMARISE);
    let (result, report) = (scratch.at("result.json"), scratch.at("report.json"));
    fs::write(&result, "of an earlier run").unwrap();
    let files = ["run", &file, "--result", &result, "--report", &report];
    let (status, out, error) = run(&files);
    assert_eq!((status, out.as_str()), (Some(1), ""), "{error}");
    let of_chunk = "chunk 0, damaged: cannot read ";
    assert!(error.contains(&format!("error: {of_chunk}")), "{error}");
    assert_eq!(fs::read_to_string(&result).unwrap(), "of an earlier run");
    let told = report_at(&report);
    assert_eq!(told["outcome"], "failed");
    assert!(told["error"].as_str().unwrap().starts_with(of_chunk));

    let (status, out, error) = run(&[&files[..], &["--keep-going"]].concat());
    assert_eq!((status, out.as_str()), (Some(1), ""), "{error}");
    assert_eq!(error.matches(of_chunk).count(), 1, "{error}");
    let result = json(Path::new(&result));
    assert_eq!(result[0]["summary"]["npoints"], 3002);
    let told = report_at(&report);
    assert_eq!(told["outcome"], "incomplete");
    assert_eq!(told["failed_chunks"]["listed"][0]["index"], 0);
}

/// The report of a run that failed names every file that is there (D454): those of a
/// chunk that failed are with the chunk, and here it has none.
#[test]
fn the_files_that_a_failed_run_leaves_are_told() {
    for option in ["", r#""independent_files": true"#] {
        for keep_going in [false, true] {
            let scratch = Scratch::new();
            let damaged = damaged(&scratch);
            let [west, east] =
                ["west", "east"].map(|name| data(&format!("synthetic/edges/tiles/{name}.las")));
            let outputs = ["o/*.tif", "o/*.laz"].map(|name| in_json(Path::new(&scratch.at(name))));
            let stages = format!(
                r#", {{"algoname": "rasterize", "res": 20, "method": "max", "output": {}}},
                   {{"algoname": "write_las", "output": {}}}"#,
                outputs[0], outputs[1]
            );
            let file = scratch.pipeline(&[&west, &east, &damaged], &stages);
            if !option.is_empty() {
                let text = fs::read_to_string(&file).unwrap();
                let with = format!(r#""algoname": "build_catalog", {option},"#);
                let text = text.replacen(r#""algoname": "build_catalog","#, &with, 1);
                assert!(text.contains(option));
                fs::write(&file, text).unwrap();
            }
            let report = scratch.at("report.json");
            let mut arguments = vec!["run", &file, "--report", &report];
            arguments.extend(keep_going.then_some("--keep-going"));
            let (status, _, error) = run(&arguments);
            assert_eq!(status, Some(1), "{error}");
            let told = report_at(&report);
            let expected: &[&str] = match keep_going {
                // The result names them.
                true => &[],
                false => &["west.tif", "west.laz", "east.tif", "east.laz"],
            };
            let of_run = &told["new_files"];
            let names = of_run["listed"].as_array().unwrap().iter();
            let names: Vec<_> = names.map(|n| Path::new(n.as_str().unwrap())).collect();
            assert!(names.iter().all(|name| name.is_file()), "{names:?}");
            let names: Vec<_> = names.iter().map(|n| n.file_name().unwrap()).collect();
            assert_eq!(names, expected, "{told}");
            assert_eq!(of_run["others"], 0);
        }
    }
}

/// Whoever reads the result may stop, and the disk of a redirection may be full:
/// no panic, and a status that says that the result is not whole.
#[cfg(target_os = "linux")]
#[test]
fn streams_that_take_nothing() {
    let scratch = Scratch::new();
    let file = scratch.pipeline(&[&data("synthetic/edges/tiles/west.las")], SUMMARISE);
    let full = || fs::File::options().write(true).open("/dev/full").unwrap();
    let (status, _, error) = ran(lasrust(&["run", &file, "--no-progress"]).stdout(full()));
    assert_eq!(status, Some(1));
    assert!(
        error.starts_with("error: cannot write to standard output: "),
        "{error}"
    );
    assert_eq!(error.lines().count(), 1, "{error}");
    // The warnings and errors are lost, not the result.
    let damaged = scratch.pipeline(
        &[&data("synthetic/defects/vlr_count_too_large.las")],
        SUMMARISE,
    );
    let (status, out, _) = ran(lasrust(&["run", &damaged]).stderr(full()));
    assert_eq!(status, Some(0));
    assert!(serde_json::from_str::<Value>(&out).is_ok());

    // A pipe whose reader is gone, on either stream, before the program starts: one that
    // goes later leaves room for the few bytes, which are then written.
    for closed in ["1", "2"] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let mut command = lasrust(&["run", &damaged]);
        if closed == "1" {
            command.stdout(writer);
        } else {
            command.stderr(writer);
        }
        let (status, _, error) = ran(&mut command);
        let expected = if closed == "1" { 1 } else { 0 };
        assert_eq!(status, Some(expected), "{error}");
        assert!(!error.contains("panic"), "{error}");
    }

    // A device that is full in the place of the result or the report, which has the
    // error of the other among its warnings.
    for (option, other) in [("--result", "--report"), ("--report", "--result")] {
        let text = scratch.at(other);
        let (status, _, error) = run(&["run", &file, option, "/dev/full", other, &text]);
        assert_eq!(status, Some(1));
        assert!(error.contains("error: cannot write "), "{error}");
        assert!(error.contains("'/dev/full'"), "{error}");
        assert_eq!(error.matches("error: ").count(), 1, "{error}");
        let text = json(Path::new(&text));
        if other == "--report" {
            schema::assert_valid("report", &text);
            assert_eq!(text["outcome"], "completed");
            let told = text["warnings"]["listed"].to_string();
            assert!(told.contains("cannot write '/dev/full'"), "{text}");
        } else {
            assert!(text[0]["summary"].is_object(), "{text}");
        }
    }
}

/// A result or a report in a directory without the right to write.
#[cfg(unix)]
#[test]
fn a_directory_without_rights() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new();
    let file = scratch.pipeline(&[&data("synthetic/edges/tiles/west.las")], SUMMARISE);
    let dir = scratch.0.join("closed");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    if fs::write(dir.join("root"), "").is_ok() {
        eprintln!("this user writes everywhere: not tested");
        return;
    }
    for option in ["--result", "--report"] {
        let output = dir.join("r.json");
        let (status, _, error) = run(&["run", &file, option, output.to_str().unwrap()]);
        assert_eq!(status, Some(1), "{error}");
        assert!(error.contains("error: cannot "), "{error}");
        assert!(error.contains("closed"), "{error}");
        // Before anything is read: the progress has not begun.
        assert_eq!(error.lines().count(), 1, "{error}");
        assert!(fs::read_dir(&dir).unwrap().next().is_none());
    }
    // The directory that was made for the one goes when the other cannot be.
    let (result, report) = (scratch.at("new/r.json"), dir.join("r.json"));
    let options = ["--result", &result, "--report", report.to_str().unwrap()];
    let (status, ..) = run(&[&["run", &file], &options[..]].concat());
    assert_eq!(status, Some(1));
    assert!(!scratch.0.join("new").exists());
}

/// The files of EN-48 are written as the pipeline asks; one that cannot be made
/// ends the run before a point is read.
#[test]
fn the_files_that_the_pipeline_asks_for() {
    let scratch = Scratch::new();
    let file = scratch.pipeline(&[&data("synthetic/edges/tiles/west.las")], SUMMARISE);
    let names = ["progress_file", "log_file", "profile_file"];
    let dir = scratch.0.join("logs");
    fs::create_dir(&dir).unwrap();
    let options = names.map(|name| format!("\"{name}\": {}", in_json(&dir.join(name))));
    let text = fs::read_to_string(&file).unwrap();
    let with = format!("{{\"processing\": {{{}}},", options.join(", "));
    fs::write(&file, text.replacen('{', &with, 1)).unwrap();
    let (status, out, error) = run(&["run", &file, "--no-progress"]);
    assert_eq!((status, error.as_str()), (Some(0), ""));
    assert!(serde_json::from_str::<Value>(&out).is_ok());
    let text = |name: &str| fs::read_to_string(dir.join(name)).unwrap();
    assert_eq!(text("progress_file"), "100");
    assert!(names.iter().all(|name| !text(name).is_empty()));

    fs::remove_dir_all(&dir).unwrap();
    fs::write(&dir, "a file in the place of the directory").unwrap();
    let (status, out, error) = run(&["run", &file, "--no-progress"]);
    assert_eq!(out, "", "{error}");
    assert!(matches!(status, Some(1 | 2)), "{error}");
}

/// Every warning is told once and is in the report, whether it is found while the
/// run is planned or while it goes on.
#[test]
fn every_warning_is_told_once() {
    let scratch = Scratch::new();
    let source = data("synthetic/defects/count_smaller_than_file.las");
    let missing = r#", {"algoname": "summarise", "metrics": ["Amplitude_mean"]}"#;
    let file = scratch.pipeline(&[&source], &(SUMMARISE.repeat(10) + missing));
    let report = scratch.at("report.json");
    let options = ["--threads=1000000", "--memory=1M", "--no-progress"];
    let options = [&options[..], &["--report", &report]].concat();
    let (status, _, error) = run(&[&["run", &file], &options[..]].concat());
    assert_eq!(status, Some(0), "{error}");
    let report = report_at(&report);
    let listed = report["warnings"]["listed"].as_array().unwrap();
    let count = |text: &str| {
        let holds = |line: &&str| line.starts_with("warning: ") && line.contains(text);
        error.lines().filter(holds).count()
    };
    // Of the settings, of the catalog, of the plan, and of the run.
    let alone = "it runs alone and may exceed the budget";
    for text in [
        "1000000 threads",
        "its header counts 60",
        "'Amplitude'",
        alone,
        // What the process held, whatever the estimates say (EN-28).
        "more than the budget of 1.0 MiB",
    ] {
        assert_eq!(count(text), 1, "{text}: {error}");
        let held = listed.iter().filter(|w| w.to_string().contains(text));
        assert_eq!(held.count(), 1, "{text}: {report}");
    }
    assert_eq!(error.lines().count(), listed.len(), "{error}{report}");
    // What helps against that depends on the threads.
    assert!(error.contains("a run with fewer threads"), "{error}");
    let (_, _, error) = run(&["run", &file, "--threads=1", "--memory=1M", "--no-progress"]);
    let advice = "more than the budget of 1.0 MiB: give a larger one (`--memory`)";
    assert!(error.contains(advice), "{error}");
    assert!(!error.contains("fewer threads"), "{error}");
}

/// A run with a small budget leaves glibc few arenas, which keep what each thread freed,
/// and obeys who says otherwise (EN-22, D436). An arena reserves 64 MiB of addresses, so
/// that the most that a run of many small chunks on 16 threads had tells them apart: some
/// 300 MiB with 3, and 2,800 to 3,700 with an arena for each thread.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn a_small_budget_has_few_arenas() {
    let scratch = Scratch::new();
    let tiles = in_json(&data("synthetic/edges/tiles"));
    let file = scratch.at("p.json");
    let text = format!(
        r#"{{"pipeline": [{{"algoname": "build_catalog", "files": [{tiles}], "chunk": 8}},
        {{"algoname": "reader"}}{SUMMARISE}, {{"algoname": "nothing", "loop": true}}]}}"#
    );
    fs::write(&file, text).unwrap();
    let addresses = |memory: &str, set: Option<(&str, &str)>| {
        let mut command = lasrust(&["run", &file, "--threads=16", memory, "--no-progress"]);
        command.stdout(Stdio::null()).stderr(Stdio::null());
        command
            .env_remove("MALLOC_ARENA_MAX")
            .env_remove("GLIBC_TUNABLES")
            .envs(set);
        let mut child = command.spawn().unwrap();
        let [status, exe] = ["status", "exe"].map(|of| format!("/proc/{}/{of}", child.id()));
        let mut most = 0;
        let ended = loop {
            // For a moment after its start the process has the memory of this one still,
            // with an arena for each test. Of one that has ended there is no such line.
            let is_started = fs::read_link(&exe).is_ok_and(|exe| exe.ends_with("lasrust"));
            let text = match is_started {
                true => fs::read_to_string(&status).unwrap_or_default(),
                false => String::new(),
            };
            let line = text.lines().find_map(|line| line.strip_prefix("VmPeak:"));
            if let Some(line) = line {
                let number = line.trim().strip_suffix(" kB").unwrap();
                most = most.max(number.parse::<u64>().unwrap() >> 10);
            }
            if let Some(ended) = child.try_wait().unwrap() {
                break ended;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        assert!(ended.success());
        most
    };
    let few = addresses("--memory=600M", None);
    assert!((1..1000).contains(&few), "{few} MiB");
    // Another setting of glibc says nothing of the arenas.
    let other = ("GLIBC_TUNABLES", "glibc.malloc.tcache_count=0");
    let with_other = addresses("--memory=600M", Some(other));
    assert!((1..1000).contains(&with_other), "{with_other} MiB");
    let of_the_user = ("MALLOC_ARENA_MAX", "64");
    let tuned = ("GLIBC_TUNABLES", "glibc.malloc.arena_max=64");
    for (memory, set) in [
        // Enough for an arena for each thread.
        ("--memory=4G", None),
        ("--memory=600M", Some(of_the_user)),
        ("--memory=600M", Some(tuned)),
    ] {
        let many = addresses(memory, set);
        assert!(many > 2 * few, "{memory}, {set:?}: {many} MiB, and {few}");
    }
}

/// So is one of an index that `write_lax` leaves, which the plan finds and the read of
/// the file again: for each of two files, beside another warning of the file, and also
/// without the stage, when only the read finds it (ST-37, IO-48).
#[test]
fn a_warning_of_an_index_is_told_once() {
    let scratch = Scratch::new();
    // One that is damaged, and one that is none (D444).
    let files = [("a", "LASX, cut short"), ("b", "nothing")].map(|(folder, index)| {
        let dir = scratch.0.join(folder);
        fs::create_dir(&dir).unwrap();
        let file = dir.join("t.las");
        let source = data("synthetic/defects/count_smaller_than_file.las");
        fs::write(&file, fs::read(source).unwrap()).unwrap();
        fs::write(dir.join("t.lax"), index).unwrap();
        file
    });
    for stages in [
        SUMMARISE.to_owned(),
        format!(r#"{SUMMARISE}, {{"algoname": "write_lax"}}"#),
    ] {
        let pipeline = scratch.pipeline(&[&files[0], &files[1]], &stages);
        let report = scratch.at("report.json");
        let (status, _, error) = run(&["run", &pipeline, "--no-progress", "--report", &report]);
        assert_eq!(status, Some(0), "{error}");
        let report = json(Path::new(&report));
        let listed = report["warnings"]["listed"].as_array().unwrap();
        let listed: Vec<&str> = listed.iter().map(|w| w.as_str().unwrap()).collect();
        let lines: Vec<&str> = error.lines().collect();
        for file in &files {
            for text in ["is not used", "its header counts 60"] {
                let of = |all: &[&str]| {
                    let all = all.iter().filter(|w| w.contains(text));
                    all.filter(|w| w.contains(file.to_str().unwrap())).count()
                };
                assert_eq!((of(&lines), of(&listed)), (1, 1), "{text}: {error}{report}");
            }
        }
        assert_eq!((lines.len(), listed.len()), (4, 4), "{error}{report}");
    }
    let (status, _, error) = run(&["plan", &scratch.at("p.json")]);
    assert_eq!(status, Some(0), "{error}");
    for (file, index) in files.iter().zip(["LASX, cut short", "nothing"]) {
        let lax = file.with_extension("lax");
        let warning = format!("{} is not used", lax.display());
        assert_eq!(error.matches(&warning).count(), 1, "{error}");
        assert_eq!(fs::read_to_string(lax).unwrap(), index);
    }
}

/// Of many warnings `run` and `plan` print the first 1,000, those before the run counted
/// with those during it, and then how many more there are (EN-49), also when the run
/// does not begin.
#[test]
fn many_warnings_are_counted() {
    let scratch = Scratch::new();
    let points = fs::read(data("indexes/plain/sparse.las")).unwrap();
    for n in 0..1003 {
        fs::write(scratch.0.join(format!("{n}.las")), &points).unwrap();
        fs::write(scratch.0.join(format!("{n}.lax")), "nothing").unwrap();
    }
    // A warning of the catalog, before those of the plan.
    let defect = data("synthetic/defects/count_smaller_than_file.las");
    fs::copy(defect, scratch.0.join("t.las")).unwrap();
    let pipeline = scratch.pipeline(&[&scratch.0], r#", {"algoname": "write_lax"}"#);
    let report = scratch.at("report.json");
    let ran = run(&["run", &pipeline, "--no-progress", "--report", &report]);
    for (status, _, error) in [ran, run(&["plan", &pipeline])] {
        assert_eq!(status, Some(0), "{error}");
        let lines: Vec<&str> = error.lines().collect();
        assert_eq!(lines.len(), 1001);
        let unused = lines[..1000].iter().filter(|l| l.contains("is not used"));
        assert_eq!(unused.count(), 999);
        let last = "warning: 4 more warnings are not printed";
        assert!(lines[1000].ends_with(last), "{}", lines[1000]);
    }
    let warnings = &json(Path::new(&report))["warnings"];
    assert_eq!(warnings["listed"].as_array().unwrap().len(), 1000);
    assert_eq!(warnings["others"], 4);
    // A log that cannot be begun.
    if cfg!(target_os = "linux") {
        let text = fs::read_to_string(&pipeline).unwrap();
        let mut text: Value = serde_json::from_str(&text).unwrap();
        text["processing"]["log_file"] = "/dev/full".into();
        fs::write(&pipeline, text.to_string()).unwrap();
        let (status, _, error) = run(&["run", &pipeline, "--no-progress"]);
        let end: Vec<&str> = error.lines().skip(1000).collect();
        assert_eq!((status, end.len()), (Some(1), 2), "{end:?}");
        assert!(end[0].ends_with("warning: 4 more warnings are not printed"));
    }
}

/// `plan` names the buffer of the stages that find noise and `run` gives the points their
/// class; both warn of a radius that lasR takes for a square, once (ST-17, D288).
#[test]
fn stages_that_find_noise() {
    let scratch = Scratch::new();
    let [west, east] = ["west", "east"].map(|t| data(&format!("synthetic/edges/tiles/{t}.las")));
    let stages = r#", {"algoname": "classify_with_sor", "k": 8, "m": 1, "class": 30},
        {"algoname": "classify_with_ipf", "radius": 14.5, "n": 0, "class": 31},
        {"algoname": "summarise"}"#;
    let file = scratch.pipeline(&[&west, &east], stages);
    let (status, plan, error) = run(&["plan", &file, "--json"]);
    assert_eq!(status, Some(0), "{error}");
    assert!(plan.contains(r#""buffer": 24.5"#), "{plan}");
    assert_eq!(error.matches("square root").count(), 1, "{error}");
    let (status, printed, error) = run(&["run", &file, "--no-progress"]);
    assert_eq!(status, Some(0), "{error}");
    assert_eq!(error.matches("square root").count(), 1, "{error}");
    let result: Value = serde_json::from_str(&printed).unwrap();
    let classes = &result[0]["summary"]["npoints_per_class"];
    let of = |class: u64| {
        let classes = classes.as_array().unwrap();
        classes.iter().any(|entry| entry[0].as_u64() == Some(class))
    };
    assert!(of(30) && of(31), "{classes}");
}

/// A signal while the result waits for its reader ends the program, with nothing left
/// to clean up.
#[cfg(unix)]
#[test]
fn a_signal_while_nobody_reads_the_result() {
    for (signal, expected) in [("TERM", 143), ("XCPU", 152)] {
        let Some(mut command) = running::heeding(signal, env!("CARGO_BIN_EXE_lasrust")) else {
            continue;
        };
        let scratch = Scratch::new();
        let source = data("synthetic/edges/tiles/west.las");
        // More than a pipe holds.
        let file = scratch.pipeline(&[&source], &SUMMARISE.repeat(300));
        set(&mut command, &["run", &file, "--threads=1"]);
        let mut child = command.spawn().unwrap();
        let unread = child.stdout.take();
        let mut child = Running::of(child);
        child.says("100 %");
        child.kill(signal);
        assert_eq!(child.status().code(), Some(expected), "{}", child.error());
        drop(unread);
    }
}

#[cfg(unix)]
fn pipe_at(scratch: &Scratch, name: &str) -> String {
    let pipe = scratch.at(name);
    let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    pipe
}

/// The text of a pipeline with a member in its options.
#[cfg(unix)]
fn with_options(file: &str, options: &str) {
    let text = fs::read_to_string(file).unwrap();
    let options = format!("{{\"processing\": {{{options}}},");
    fs::write(file, text.replacen('{', &options, 1)).unwrap();
}

/// One signal ends a program that waits for the reader of a pipe, whatever goes to
/// it, with its status. A result that is not printed by then is not begun.
#[cfg(unix)]
#[test]
fn a_signal_while_nobody_reads_a_pipe() {
    for name in ["--result", "--report", "/dev/stdout"] {
        assert!(signal_at_a_pipe(name, Duration::from_millis(200)), "{name}");
    }
    // Nothing says that these wait for a reader.
    for name in ["log_file", "progress_file"] {
        running::patiently(|pause| signal_at_a_pipe(name, pause));
    }
}

/// A run with a pipe that nobody reads, and a signal after a pause. `false` when the
/// program did not listen to signals yet.
#[cfg(unix)]
fn signal_at_a_pipe(name: &str, pause: Duration) -> bool {
    use std::os::unix::process::ExitStatusExt;

    let Some(mut command) = running::heeding("TERM", env!("CARGO_BIN_EXE_lasrust")) else {
        return true;
    };
    let scratch = Scratch::new();
    let source = data("synthetic/edges/tiles/west.las");
    // More than a pipe holds.
    let file = scratch.pipeline(&[&source], &SUMMARISE.repeat(300));
    let pipe = pipe_at(&scratch, "pipe");
    let mut arguments = vec!["run", &file];
    let is_of_run = match name {
        "/dev/stdout" => {
            arguments.extend(["--result", name]);
            true
        }
        "--result" | "--report" => {
            arguments.extend([name, &pipe]);
            true
        }
        _ => {
            with_options(&file, &format!("\"{name}\": \"{pipe}\""));
            false
        }
    };
    set(&mut command, &arguments);
    let mut child = command.spawn().unwrap();
    let unread = child.stdout.take().unwrap();
    let mut child = Running::of(child);
    if is_of_run {
        child.says("100 %");
    }
    std::thread::sleep(pause);
    assert!(child.runs(), "{name}: {}", child.error());
    child.kill("TERM");
    let status = child.status();
    if !is_of_run && status.signal() == Some(15) {
        return false;
    }
    assert_eq!(status.code(), Some(143), "{name}: {}", child.error());
    let printed = std::io::read_to_string(unread).unwrap();
    assert!(printed.is_empty() || name == "/dev/stdout", "{name}");
    let names = ["p.json", "pipe"].map(String::from);
    assert_eq!(scratch.names(), BTreeSet::from(names), "{name}");
    true
}

/// The reader of a progress or a log file that is a pipe leaves while the run goes on:
/// one warning, and the run is done (EN-48).
#[cfg(unix)]
#[test]
fn a_reader_that_leaves_during_a_run() {
    for name in ["progress_file", "log_file"] {
        let scratch = Scratch::new();
        let file = scratch.pipeline(&[&data("synthetic/edges/tiles/west.las")], SUMMARISE);
        // The log is larger than a pipe, so that no run ends before somebody reads it.
        let text = fs::read_to_string(&file).unwrap();
        fs::write(
            &file,
            text.replacen("\"files\"", "\"chunk\": 3, \"files\"", 1),
        )
        .unwrap();
        let pipe = pipe_at(&scratch, "pipe");
        // The progress is a few bytes: there the log is read when its reader is gone.
        let log = pipe_at(&scratch, "log");
        let (options, script) = match name {
            "log_file" => (String::new(), r#"head -c 1 "$0""#),
            _ => (
                format!("\"log_file\": \"{log}\", "),
                r#"exec 3<>"$1"; head -c 1 "$0"; exec 4<"$1" 3>&-; cat <&4 >/dev/null"#,
            ),
        };
        with_options(&file, &format!("{options}\"{name}\": \"{pipe}\""));
        let mut child = Running::of(lasrust(&["run", &file, "--no-progress"]).spawn().unwrap());
        // Reads what there is first, one byte, and is gone.
        let mut reader = Command::new("sh");
        set(&mut reader, &["-c", script, &pipe, &log]);
        assert_eq!(running::output(&mut reader).stdout.len(), 1, "{name}");
        let status = child.status();
        assert_eq!(status.code(), Some(0), "{name}: {}", child.error());
        let output = child.end();
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(error.matches("warning: ").count(), 1, "{name}: {error}");
        assert!(error.contains(&pipe), "{name}: {error}");
        // The last write of the progress, when all chunks are through, says no more.
        let goes_on = error.contains("the run goes on without it");
        assert!(goes_on || name == "progress_file", "{name}: {error}");
        assert!(
            serde_json::from_slice::<Value>(&output.stdout).is_ok(),
            "{name}"
        );
    }
}

/// A script that reads the pipe of the progress, the log or the timings to its end,
/// and then that of the result, gets both (EN-48).
///
/// macOS sometimes does not tell a reader that the last writer has closed the pipe, without
/// `lasrust` too (section 13 of `docs/plan.md`). That state alone is passed there, and printed.
#[cfg(unix)]
#[test]
fn one_pipe_read_after_the_other() {
    use std::io::Write;

    for name in ["progress_file", "log_file", "profile_file"] {
        let scratch = Scratch::new();
        let file = scratch.pipeline(&[&data("synthetic/edges/tiles/west.las")], SUMMARISE);
        let (first, second) = (pipe_at(&scratch, "first"), pipe_at(&scratch, "second"));
        with_options(&file, &format!("\"{name}\": \"{first}\""));
        let arguments = ["run", &file, "--no-progress", "--result", &second];
        let mut child = Running::of(lasrust(&arguments).spawn().unwrap());
        let mut reader = Command::new("sh");
        let script = r#"test -n "$(cat "$0")" && cat "$1""#;
        set(&mut reader, &["-c", script, &first, &second]);
        let mut reader = Running::of(reader.spawn().unwrap());
        // It does not come to the second when the first was empty, and `lasrust` waits then.
        let start = std::time::Instant::now();
        let mut lost = cfg!(target_os = "macos").then_some(Duration::from_secs(120));
        while reader.runs() {
            if lost.take_if(|after| start.elapsed() > *after).is_some() {
                let state = state_of(&child, &scratch, &[&first, &second]);
                let ended = end_again(&first);
                // Not by `eprintln`, which a test that passes keeps to itself.
                let _ = writeln!(std::io::stderr(), "{name}: {ended}\n{state}");
            }
            if reader.is_late() {
                let state = state_of(&child, &scratch, &[&first, &second]);
                panic!("{name}: the reader does not end\n{state}");
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let read = reader.end();
        if read.stdout.is_empty() {
            let state = state_of(&child, &scratch, &[&first, &second]);
            panic!("{name}: the first pipe was empty\n{state}");
        }
        assert_eq!(child.status().code(), Some(0), "{name}: {}", child.error());
        let result = serde_json::from_slice::<Value>(&read.stdout);
        assert!(result.is_ok(), "{name}: {result:?}");
    }
}

/// Opens a pipe to write and closes it, so that a reader that missed its end sees it. One
/// whose writer still has it open goes on waiting, and to one that has read nothing the
/// pipe is empty, so that nothing but the lost end is mended.
#[cfg(unix)]
fn end_again(pipe: &str) -> String {
    let mut again = Command::new("sh");
    set(&mut again, &["-c", r#": >>"$0""#, pipe]);
    let status = running::output(&mut again).status;
    format!("the reader still waits, and the pipe was opened and closed for it: {status}")
}

/// What `lasrust` and those at the other end of its pipes are doing: the stacks of its
/// threads, on macOS, the processes, and who has the pipes open.
#[cfg(unix)]
fn state_of(child: &Running, scratch: &Scratch, pipes: &[&str]) -> String {
    let (id, stacks) = (child.id().to_string(), scratch.at("stacks"));
    let run = |program: &str, arguments: &[&str]| {
        let mut command = Command::new(program);
        set(&mut command, arguments);
        command.spawn().map(Running::of).map_or_else(
            |error| format!("{program}: {error}"),
            |read| String::from_utf8_lossy(&read.end().stdout).into_owned(),
        )
    };
    if cfg!(target_os = "macos") {
        run("sample", &[&id, "1", "-file", &stacks]);
    }
    let stacks = fs::read_to_string(&stacks).unwrap_or_default();
    let all = run("ps", &["-axo", "pid,ppid,state,wchan,command"]);
    let directory = scratch.at("");
    let ours: Vec<&str> = all.lines().filter(|l| l.contains(&directory)).collect();
    let (ours, open) = (ours.join("\n"), run("lsof", pipes));
    let said = child.error();
    format!("lasrust is {id} and said: {said}\n{ours}\n{open}\n{stacks}")
}

/// The shell script runs before the program, which has its place as `$0`.
#[cfg(unix)]
fn through_shell(mut shell: Command, script: &str, arguments: &[&str]) -> Running {
    let script = format!(r#"{script}; exec "$0" "$@""#);
    let program = env!("CARGO_BIN_EXE_lasrust");
    set(&mut shell, &[&["-c", &script, program], arguments].concat());
    Running::of(shell.spawn().unwrap())
}

/// Two that are not one: half a second or more lies between them.
#[cfg(unix)]
fn interrupt_twice(child: &Running) {
    child.kill("INT");
    std::thread::sleep(Duration::from_millis(700));
    child.kill("INT");
}

/// The second Ctrl-C ends a run that is stuck where nothing looks for a signal, half a
/// second or more after the first (EN-45): here its log goes to a pipe that is full,
/// whose reader reads no more. The program was started with a low limit of open files,
/// which it raised (D230).
#[cfg(unix)]
#[test]
fn a_second_interrupt_ends_a_run_that_is_stuck() {
    // At first 0.4 s without another line.
    running::patiently(|pause| interrupts_at_a_full_pipe(2 * pause));
}

/// `false` when the run was not stuck yet, and ended at the first signal.
#[cfg(unix)]
fn interrupts_at_a_full_pipe(pause: Duration) -> bool {
    use std::os::unix::process::ExitStatusExt;

    let Some(shell) = running::heeding("INT", "sh") else {
        return true;
    };
    let scratch = Scratch::new();
    let file = scratch.pipeline(&[&data("synthetic/edges/tiles/west.las")], SUMMARISE);
    // Thousands of chunks, with a line each in the log.
    let text = fs::read_to_string(&file).unwrap();
    let cut = text.replacen("\"files\"", "\"chunk\": 2, \"files\"", 1);
    fs::write(&file, cut).unwrap();
    let (pipe, timings) = (pipe_at(&scratch, "pipe"), scratch.at("timings"));
    let options = format!("\"log_file\": \"{pipe}\", \"profile_file\": \"{timings}\"");
    with_options(&file, &options);
    // For reading and writing, which waits for nobody.
    let reader = fs::File::options().read(true).write(true).open(&pipe);
    let _reader = reader.unwrap();
    let mut child = through_shell(shell, "ulimit -S -n 64", &["run", &file, "--no-progress"]);
    // Stuck once the timings, which follow the log, do not grow any more. Their
    // heading alone is there while the run begins.
    let heading = 200;
    let size = || fs::metadata(&timings).map_or(0, |file| file.len());
    let mut before = 0;
    loop {
        std::thread::sleep(pause);
        assert!(child.runs(), "{}", child.error());
        child.wait_a_little("it is not stuck");
        let now = size();
        if now > heading && now == before {
            break;
        }
        before = now;
    }
    if cfg!(target_os = "linux") {
        let limits = fs::read_to_string(format!("/proc/{}/limits", child.id())).unwrap();
        let of_files = limits.lines().find(|l| l.starts_with("Max open files"));
        let numbers: Vec<&str> = of_files.unwrap().split_whitespace().skip(3).collect();
        assert_eq!(numbers[0], numbers[1], "{limits}");
    }
    child.kill("INT");
    // One that comes less than half a second after the first is the same Ctrl-C, and a
    // machine under load may bring the two together.
    while child.runs() {
        child.wait_a_little("it does not end");
        std::thread::sleep(Duration::from_millis(700));
        if child.runs() {
            child.kill("INT");
        }
    }
    let status = child.status();
    if status.code() == Some(130) {
        return false;
    }
    // As if nobody listened.
    assert_eq!(status.signal(), Some(2), "{status}");
    true
}

/// A LAS 1.2 file of so many points of format 0, spread evenly over a square and in no
/// order, in whole centimetres.
#[cfg(unix)]
fn many_points(count: u32) -> Vec<u8> {
    let mut bytes = vec![0; 227];
    bytes[..4].copy_from_slice(b"LASF");
    bytes[24..26].copy_from_slice(&[1, 2]);
    bytes[94..96].copy_from_slice(&227_u16.to_le_bytes());
    bytes[96..100].copy_from_slice(&227_u32.to_le_bytes());
    bytes[105..107].copy_from_slice(&20_u16.to_le_bytes());
    bytes[107..111].copy_from_slice(&count.to_le_bytes());
    let side = 1 << 16;
    for axis in 0..3 {
        // Scale, offset, and the highest and the lowest coordinate.
        let highest = f64::from(side) * 0.01;
        for (at, value) in [(131 + 8 * axis, 0.01), (179 + 16 * axis, highest)] {
            bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
    }
    let mut state = 1_u64;
    for _ in 0..count {
        for _ in 0..3 {
            state = state.wrapping_mul(6_364_136_223_846_793_005);
            state = state.wrapping_add(1);
            let value = (state >> 40) as i32 % side;
            bytes.extend(value.to_le_bytes());
        }
        bytes.extend([0, 0, 0b1001, 2, 0, 0, 0, 0]);
    }
    bytes
}

/// A signal ends a run that triangulates, long before the triangulation would be done
/// (EN-45), and leaves no raster. It goes by the time that a run takes, which another machine
/// or other work on it changes between two runs. That the stage stops in the middle, by its
/// questions, is tested in `lasrust-engine`, `engine::stages::stops`.
#[cfg(unix)]
#[test]
#[ignore = "is about time, for a machine with nothing else to do"]
fn a_signal_ends_a_run_that_triangulates() {
    let scratch = Scratch::new();
    let source = scratch.0.join("many.las");
    fs::write(&source, many_points(200_000)).unwrap();
    let raster = scratch.at("a.tif");
    let stages = format!(
        r#", {{"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z", "uid": "t"}},
        {{"algoname": "rasterize", "connect": "t", "res": 100, "output": {}}}"#,
        in_json(Path::new(&raster))
    );
    let file = scratch.pipeline(&[&source], &stages);
    // Gives how long it goes on once all points are read: nearly all of that is the
    // triangulation, the raster having few cells.
    let runs = |signal: Option<(&str, Duration)>| {
        let mut command = match signal {
            Some((signal, _)) => running::heeding(signal, env!("CARGO_BIN_EXE_lasrust"))?,
            None => Command::new(env!("CARGO_BIN_EXE_lasrust")),
        };
        set(&mut command, &["run", &file, "--threads=1"]);
        let mut child = Running::of(command.spawn().unwrap());
        child.says("200,000 points");
        let start = Instant::now();
        if let Some((signal, after)) = signal {
            std::thread::sleep(after);
            assert!(child.runs(), "{}", child.error());
            child.kill(signal);
        }
        let status = child.status();
        Some((status.code(), start.elapsed()))
    };
    let (status, whole) = runs(None).unwrap();
    assert_eq!(status, Some(0));
    assert!(fs::remove_file(&raster).is_ok());
    for (signal, expected) in [("INT", 130), ("TERM", 143)] {
        let Some((status, taken)) = runs(Some((signal, whole / 4))) else {
            return;
        };
        println!("{signal}: {taken:?} of {whole:?}");
        assert_eq!(status, Some(expected), "{signal}");
        assert!(taken < whole / 4 * 3, "{signal}: {taken:?} of {whole:?}");
        let names = ["many.las", "p.json"].map(String::from);
        assert_eq!(scratch.names(), BTreeSet::from(names), "{signal}");
    }
}

/// A run that needs more processor time than it may have (`ulimit -t`) ends as one that is
/// told to, with a message that says why, and leaves nothing (D439).
#[cfg(unix)]
#[test]
fn a_limit_on_processor_time_ends_a_run() {
    let Some(mut shell) = running::heeding("XCPU", "sh") else {
        return;
    };
    let scratch = Scratch::new();
    let (source, output) = (scratch.0.join("many.las"), scratch.0.join("a.las"));
    fs::write(&source, many_points(500_000)).unwrap();
    fs::write(&output, "of before").unwrap();
    // Many times what the limit lets it do, also when it is optimized.
    let mut stages: String = (0..20)
        .map(|k| {
            format!(
                r#", {{"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z",
                "uid": "t{k}"}}, {{"algoname": "rasterize", "connect": "t{k}", "res": 100,
                "output": ""}}"#
            )
        })
        .collect();
    let written = in_json(&output);
    stages += &format!(r#", {{"algoname": "write_las", "output": {written}}}"#);
    let file = scratch.pipeline(&[&source], &stages);
    // The soft limit alone: at the hard one the system ends the program.
    let script = r#"ulimit -S -t 1; exec "$0" "$@""#;
    let program = env!("CARGO_BIN_EXE_lasrust");
    set(
        &mut shell,
        &["-c", script, program, "run", &file, "--threads=1"],
    );
    let (status, out, error) = ran(&mut shell);
    assert_eq!((status, out.as_str()), (Some(152), ""), "{error}");
    let told = error.lines().filter(|line| line.starts_with("error: "));
    let told: Vec<&str> = told.collect();
    assert!(
        told.len() == 1 && told[0].contains("processor time") && told[0].contains("ulimit -S -t"),
        "{error}"
    );
    assert_eq!(fs::read(&output).unwrap(), b"of before", "{error}");
    let names = ["many.las", "a.las", "p.json"].map(String::from);
    assert_eq!(scratch.names(), BTreeSet::from(names), "{error}");
}

/// A disk that is full in the middle of the file of a chunk, which a limit on the size of
/// a file plays: the run ends, also with `--keep-going` (D419). It ends with its error, not
/// by the signal of the limit (D434), says which file it was and leaves nothing of it, but
/// what had that name before. The files of other chunks are whole or not there: how far
/// these are when the run ends is up to the machine.
#[cfg(unix)]
#[test]
fn a_disk_that_is_full_during_a_run() {
    for (name, stage) in [
        (
            "*_x.las",
            r#", {"algoname": "write_las", "output": OUTPUT}"#,
        ),
        (
            "*_x.copc.laz",
            r#", {"algoname": "write_las", "output": OUTPUT}"#,
        ),
        (
            "*_x.tif",
            r#", {"algoname": "rasterize", "res": 1, "method": "max", "output": OUTPUT}"#,
        ),
        (
            "*_x.geojson",
            r#", {"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z",
            "output": OUTPUT}"#,
        ),
    ] {
        let scratch = Scratch::new();
        let sources = ["a.las", "b.las", "c.las"].map(|name| scratch.0.join(name));
        for (source, count) in sources.iter().zip([40, 20_000, 40]) {
            fs::write(source, many_points(count)).unwrap();
        }
        let files: Vec<&Path> = sources.iter().map(PathBuf::as_path).collect();
        let output = in_json(&scratch.0.join(name));
        let file = scratch.pipeline(&files, &stage.replace("OUTPUT", &output));
        let arguments = ["run", &file, "--threads=1", "--keep-going"];
        let [first, refused, last] = ["a", "b", "c"].map(|chunk| name.replace('*', chunk));
        let (status, _, error) = ran(&mut lasrust(&arguments));
        assert_eq!(status, Some(0), "{error}");
        let whole = [&first, &last].map(|name| (name, fs::read(scratch.0.join(name)).unwrap()));
        for (name, _) in &whole {
            fs::remove_file(scratch.0.join(name)).unwrap();
        }
        fs::write(scratch.0.join(&refused), "of before").unwrap();
        // 64 blocks of 512 or 1,024 bytes: more than the files of the first and the last
        // chunk need, and less than that of the one between them.
        let script = r#"ulimit -f 64; exec "$0" "$@""#;
        let program = env!("CARGO_BIN_EXE_lasrust");
        let mut shell = Command::new("sh");
        set(
            &mut shell,
            &[&["-c", script, program], &arguments[..]].concat(),
        );
        let (status, out, error) = ran(&mut shell);
        assert_eq!((status, out.as_str()), (Some(1), ""), "{error}");
        let told = error.lines().find(|line| line.starts_with("error: "));
        let told = told.unwrap_or_else(|| panic!("{error}"));
        for part in ["chunk 1, b: ", &refused, "os error", "; the run ends, and "] {
            assert!(told.contains(part), "{part}: {told}");
        }
        let left = fs::read(scratch.0.join(&refused)).unwrap();
        assert_eq!(left, b"of before", "{told}");
        let mut names = scratch.names();
        for (name, whole) in &whole {
            if names.remove(*name) {
                assert!(
                    fs::read(scratch.0.join(name)).unwrap() == *whole,
                    "{name}: {told}"
                );
            }
        }
        let others = ["a.las", "b.las", "c.las", "p.json", &refused].map(String::from);
        assert_eq!(names, BTreeSet::from(others), "{told}");
    }
}

/// The same limit in the files of a run, a COPC file and a COG, and in the scratch files
/// that they need: nothing is left, but what had the name before (D434).
#[cfg(unix)]
#[test]
fn a_disk_that_is_full_at_the_end_of_a_run() {
    let copc = r#", {"algoname": "write_las", "output": OUTPUT}"#;
    let cog = r#", {"algoname": "rasterize", "res": 1, "method": "max", "uid": "r"},
        {"algoname": "write_cog", "connect": "r", "output": OUTPUT}"#;
    // With the smaller budget the points wait on the disk.
    for (name, stages, points, memory, refused) in [
        ("x.copc.laz", copc, 20_000, "4G", "x.copc.laz: "),
        ("x.copc.laz", copc, 600_000, "1M", "a scratch file in "),
        ("x.tif", cog, 20_000, "4G", "x.tif: "),
    ] {
        let scratch = Scratch::new();
        let (source, output) = (scratch.0.join("a.las"), scratch.0.join(name));
        let waiting = scratch.0.join("waiting");
        fs::create_dir(&waiting).unwrap();
        fs::write(&source, many_points(points)).unwrap();
        fs::write(&output, "of before").unwrap();
        let file = scratch.pipeline(&[&source], &stages.replace("OUTPUT", &in_json(&output)));
        let script = r#"ulimit -f 64; exec "$0" "$@""#;
        let (memory, directory) = (format!("--memory={memory}"), waiting.to_str().unwrap());
        let mut shell = Command::new("sh");
        let program = env!("CARGO_BIN_EXE_lasrust");
        let options = [
            "run",
            &file,
            "--threads=1",
            &memory,
            "--temp-dir",
            directory,
        ];
        set(
            &mut shell,
            &[&["-c", script, program], &options[..]].concat(),
        );
        let (status, out, error) = ran(&mut shell);
        assert_eq!((status, out.as_str()), (Some(1), ""), "{error}");
        let told = error.lines().find(|line| line.starts_with("error: "));
        let told = told.unwrap_or_else(|| panic!("{error}"));
        assert!(
            told.contains(refused) && told.contains("os error"),
            "{error}"
        );
        assert_eq!(fs::read(&output).unwrap(), b"of before", "{error}");
        assert_eq!(fs::read_dir(&waiting).unwrap().count(), 0, "{error}");
        let names = ["a.las", "p.json", "waiting", name].map(String::from);
        assert_eq!(scratch.names(), BTreeSet::from(names), "{error}");
    }
}

/// The same limit where a file of the user is to be replaced by a copy with its index
/// (ST-37): it stays as it was, and one that is small enough has its index (D434).
#[cfg(unix)]
#[test]
fn a_disk_that_is_full_leaves_the_files_that_are_indexed() {
    let scratch = Scratch::new();
    let [a, b, points] = ["a.laz", "b.laz", "p.las"].map(|name| scratch.0.join(name));
    fs::copy(data("lasr/Example.laz"), &a).unwrap();
    fs::write(&points, many_points(100_000)).unwrap();
    let stage = r#", {"algoname": "write_las", "output": OUTPUT}"#;
    let file = scratch.pipeline(&[&points], &stage.replace("OUTPUT", &in_json(&b)));
    let (status, _, error) = run(&["run", &file]);
    assert_eq!(status, Some(0), "{error}");
    let before = [&a, &b].map(|path| fs::read(path).unwrap());
    // More than the 64 blocks of 512 or 1,024 bytes.
    assert!(before[1].len() > 1 << 16, "{}", before[1].len());
    let names = scratch.names();
    let file = scratch.pipeline(
        &[&a, &b],
        r#", {"algoname": "write_lax", "embedded": true}"#,
    );
    let script = r#"ulimit -f 64; exec "$0" "$@""#;
    let mut shell = Command::new("sh");
    let program = env!("CARGO_BIN_EXE_lasrust");
    set(
        &mut shell,
        &[
            "-c",
            script,
            program,
            "run",
            &file,
            "--threads=1",
            "--keep-going",
        ],
    );
    let (status, out, error) = ran(&mut shell);
    assert_eq!((status, out.as_str()), (Some(1), ""), "{error}");
    let told = error.lines().find(|line| line.starts_with("error: "));
    let told = told.unwrap_or_else(|| panic!("{error}"));
    assert!(
        told.contains("b.laz") && told.contains("os error"),
        "{told}"
    );
    assert!(fs::read(&b).unwrap() == before[1], "{told}");
    // Whole without the index, or with it.
    let first = fs::read(&a).unwrap();
    assert!(first == before[0] || first.len() > before[0].len());
    assert_eq!(scratch.names(), names, "{told}");
    // Without the limit both have it.
    let (status, _, error) = run(&["run", &file]);
    assert_eq!(status, Some(0), "{error}");
    let lengths = [&a, &b].map(|path| fs::read(path).unwrap().len());
    assert!(lengths[0] > before[0].len() && lengths[1] > before[1].len());
    assert_eq!(scratch.names(), names);
}

/// The same limit where standard output is the file: an error, and no end by a signal
/// (D434).
#[cfg(unix)]
#[test]
fn a_standard_output_that_is_too_large() {
    let scratch = Scratch::new();
    let script = r#"ulimit -f 1; exec "$0" version --licenses > "$1""#;
    let mut shell = Command::new("sh");
    let program = env!("CARGO_BIN_EXE_lasrust");
    set(&mut shell, &["-c", script, program, &scratch.at("out")]);
    let (status, _, error) = ran(&mut shell);
    assert_eq!(status, Some(1), "{error}");
    assert!(
        error.starts_with("error: ") && error.contains("os error"),
        "{error}"
    );
}

/// A program that was started to ignore Ctrl-C goes on ignoring it, and ends when
/// what it waits for comes (EN-45).
#[cfg(unix)]
#[test]
fn an_interrupt_that_is_ignored() {
    let scratch = Scratch::new();
    let file = scratch.pipeline(&[&data("synthetic/edges/tiles/west.las")], SUMMARISE);
    let pipe = pipe_at(&scratch, "pipe");
    let arguments = ["run", &file, "--report", &pipe];
    let mut child = through_shell(Command::new("sh"), "trap '' INT", &arguments);
    child.says("100 %");
    interrupt_twice(&child);
    std::thread::sleep(Duration::from_millis(100));
    assert!(child.runs(), "{}", child.error());
    // `cat` ends with the program, which `Running` limits.
    let mut reader = Command::new("cat");
    set(&mut reader, &[&pipe]);
    let report = running::output(&mut reader).stdout;
    assert!(serde_json::from_slice::<Value>(&report).is_ok());
    let output = child.end();
    assert_eq!(output.status.code(), Some(0));
    assert!(serde_json::from_slice::<Value>(&output.stdout).is_ok());
}
