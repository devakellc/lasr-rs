//! The examples of `docs/pipelines.md`, `docs/results.md` and the README, run as a user
//! would, so that none goes stale: every JSON block with a `pipeline` ends well and without a warning,
//! every block that is an array is what the example before it gives, and every stage
//! that runs has a section with an example.

mod running;
#[path = "../../lasrust-engine/tests/schema/mod.rs"]
mod schema;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};

/// The commands of the documents that name a server, each with the one that runs in its
/// place, on files of this machine. Such a command is never run: a new one fails the test
/// until it stands here.
const OF_SERVERS: [(&str, &str); 1] = [(
    "lasrust info s3://bucket/tiles.vpc",
    "lasrust info tiles.vpc",
)];

/// `lasrust` in an environment from which it reaches no server, whatever it is asked for: every
/// request goes to a proxy that is not there, and nothing looks for credentials.
fn offline() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lasrust"));
    // Before the others are set, since Windows does not tell the cases apart.
    for name in ["no_proxy", "NO_PROXY", "http_proxy", "https_proxy"] {
        command.env_remove(name);
    }
    for name in ["HTTP_PROXY", "HTTPS_PROXY"] {
        command.env(name, "http://127.0.0.1:1");
    }
    command.env("AWS_NO_SIGN_REQUEST", "YES");
    command.env("AWS_EC2_METADATA_DISABLED", "true");
    command
}

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// The text of a document, with the ends of lines of Unix.
fn document(name: &str) -> String {
    let text = fs::read_to_string(repository().join(name)).unwrap();
    text.replace("\r\n", "\n")
}

/// The blocks of code in a text, each with its language. One that is indented, or that
/// `~~~` opens, would be passed over.
fn blocks(text: &str) -> Vec<(&str, &str)> {
    let other = |line: &&str| {
        let start = line.trim_start_matches([' ', '\t', '>', '-', '*']);
        start.starts_with("~~~") || start.starts_with("```") && !line.starts_with("```")
    };
    assert_eq!(text.lines().find(other), None, "a block that no test sees");
    let mut parts = text.split("\n```");
    parts.next();
    let mut found = Vec::new();
    while let Some(opened) = parts.next() {
        found.push(opened.split_once('\n').unwrap());
        assert!(parts.next().is_some(), "a block is not closed: {opened}");
    }
    found
}

/// A directory with the files that the examples name, removed when it is dropped.
struct Files(PathBuf);

impl Files {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("lasrust-documents-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir_all(dir.join("tiles")).unwrap();
        let data = repository().join("tests/data/synthetic");
        for (from, to) in [
            ("edges/tiles/west.las", "tiles/west.las"),
            ("edges/tiles/east.las", "tiles/east.las"),
            ("edges/tiles.vpc", "tiles.vpc"),
            ("pdrf6/dataset.copc.laz", "forest.copc.laz"),
        ] {
            fs::copy(data.join(from), dir.join(to)).unwrap();
        }
        for part in ["", "ept-data", "ept-hierarchy"] {
            let to = dir.join("forest-ept").join(part);
            fs::create_dir_all(&to).unwrap();
            for entry in fs::read_dir(data.join("pdrf6/ept").join(part)).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_file() {
                    fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
                }
            }
        }
        Self(dir)
    }

    /// With tiles that have a CRS, for a file of vectors, which has a warning without one.
    fn with_crs() -> Self {
        let files = Self::new();
        let tiles = ["west.las", "east.las"];
        for tile in tiles {
            fs::rename(files.0.join("tiles").join(tile), files.0.join(tile)).unwrap();
        }
        let pipeline = r#"{"pipeline": [
            {"algoname": "build_catalog", "files": ["west.las", "east.las"]},
            {"algoname": "reader"},
            {"algoname": "set_crs", "epsg": 32632},
            {"algoname": "write_las", "output": "tiles/*.las"}
        ]}"#;
        fs::write(files.0.join("p.json"), pipeline).unwrap();
        let (status, _, error) = files.lasrust(&["run", "p.json", "--no-progress"]);
        assert_eq!((status, error.as_str()), (Some(0), ""));
        for tile in tiles {
            fs::remove_file(files.0.join(tile)).unwrap();
        }
        files
    }

    /// The status, standard output and standard error of `lasrust` in the directory.
    fn lasrust(&self, arguments: &[&str]) -> (Option<i32>, String, String) {
        for argument in arguments {
            assert!(!argument.contains("://"), "{arguments:?} names a server");
            if ["p.json", "pipeline.json"].contains(argument) {
                let text = fs::read_to_string(self.0.join(argument)).unwrap();
                assert!(!text.contains("://"), "a pipeline names a server: {text}");
            }
        }
        let mut command = offline();
        command.args(arguments).current_dir(&self.0);
        command.stdin(Stdio::null());
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let output = running::output(&mut command);
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (
            output.status.code(),
            text(output.stdout),
            text(output.stderr),
        )
    }

    /// The result of a pipeline, which must neither fail nor warn.
    fn run(&self, pipeline: &str) -> Value {
        fs::write(self.0.join("p.json"), pipeline).unwrap();
        // Not what is free on the machine, which may be nothing.
        let own = ["--no-progress", "--memory=4G", "--threads=1"];
        let own = [&own[..], &["--report", "report.json"]].concat();
        for command in ["plan", "run"] {
            let (status, out, error) = self.lasrust(&[&[command, "p.json"], &own[..]].concat());
            assert_eq!(
                status,
                Some(0),
                "`lasrust {command}` refuses an example, which has only `tiles/`, `tiles.vpc`, \
                 `forest.copc.laz`, `forest-ept/` and what the examples before it write as \
                 sources:\n{pipeline}\n{error}"
            );
            let told = |line: &str| line.starts_with("warning: ") || line.starts_with("error: ");
            assert!(
                !error.lines().any(told),
                "`lasrust {command}` warns of an example, which must give none:\n{pipeline}\n{error}"
            );
            // Only `info` has something to say there.
            assert!(
                error.is_empty() || pipeline.contains(r#""info""#),
                "{error}"
            );
            if command == "run" {
                let result = serde_json::from_str(&out).unwrap();
                self.holds_files_of(&result);
                schema::assert_valid("result", &result);
                return result;
            }
        }
        unreachable!()
    }
}

impl Files {
    /// The files that a result names are there.
    fn holds_files_of(&self, result: &Value) {
        let of_stages = result.as_array().unwrap().iter();
        let values = of_stages
            .filter_map(Value::as_object)
            .flat_map(|o| o.values());
        let names = values.filter_map(Value::as_array).flatten();
        for name in names.filter_map(Value::as_str) {
            assert!(self.0.join(name).is_file(), "{name} is not written");
        }
    }

    /// Runs the lines of a block of commands that start `lasrust`, but for [`OF_SERVERS`].
    fn commands(&self, block: &str) -> usize {
        let mut count = 0;
        for line in block.lines() {
            let mut command = line.split(['#', '>']).next().unwrap().trim();
            if command.starts_with("lasrust ") && command.contains("://") {
                let decided = OF_SERVERS.iter().find(|(named, _)| *named == command);
                let decided = decided.unwrap_or_else(|| {
                    panic!("`{command}` names a server and is not in `OF_SERVERS`")
                });
                command = decided.1;
            }
            let words: Vec<&str> = command.split_whitespace().collect();
            if words.first() != Some(&"lasrust") {
                continue;
            }
            let (status, out, error) = self.lasrust(&words[1..]);
            assert_eq!(status, Some(0), "{line}: {error}");
            assert!(!out.is_empty() || line.contains("--result"), "{line}");
            count += 1;
        }
        count
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The stages of a pipeline, by their names.
fn stages(pipeline: &Value) -> impl Iterator<Item = &str> {
    let stages = pipeline["pipeline"].as_array().unwrap();
    stages
        .iter()
        .map(|stage| stage["algoname"].as_str().unwrap())
}

/// What stands under a heading, up to the next of the same level or a higher one.
fn section<'a>(text: &'a str, heading: &str) -> &'a str {
    let line = format!("\n{heading}\n");
    let mut parts = text.split(&line);
    let found = parts.nth(1).unwrap_or_else(|| {
        panic!(
            "docs/pipelines.md has no section `{heading}`: a stage that runs needs one \
                 under `## The stages`, with this very heading, in the order of the alphabet"
        )
    });
    let level = heading.split(' ').next().unwrap().len();
    let ends = (2..=level).filter_map(|level| found.find(&format!("\n{} ", "#".repeat(level))));
    &found[..ends.min().unwrap_or(found.len())]
}

/// The pipelines of a section that have a stage of this name.
fn examples(section: &str, name: &str) -> Vec<Value> {
    let json = blocks(section)
        .into_iter()
        .filter(|(language, _)| *language == "json");
    let values = json.map(|(_, block)| serde_json::from_str::<Value>(block).unwrap());
    let pipelines = values.filter(Value::is_object);
    pipelines
        .filter(|value| stages(value).any(|stage| stage == name))
        .collect()
}

/// A report without what another run or machine measures otherwise.
fn without_measures(mut report: Value) -> Value {
    for at in [
        "/lasrust",
        "/seconds",
        "/seconds_syncing",
        "/memory/peak",
        "/plan/estimated/chunk_memory",
    ] {
        *report.pointer_mut(at).unwrap() = Value::Null;
    }
    for stage in report["stages"].as_array_mut().unwrap() {
        stage["seconds"] = Value::Null;
    }
    report
}

/// The names of the keys in a schema, but for those that the pipeline gives.
fn keys_of(schema: &Value, found: &mut BTreeSet<String>) {
    match schema {
        Value::Object(members) => {
            if let Some(Value::Object(named)) = members.get("properties") {
                found.extend(named.keys().cloned());
            }
            members.values().for_each(|member| keys_of(member, found));
        }
        Value::Array(elements) => elements.iter().for_each(|element| keys_of(element, found)),
        _ => {}
    }
}

/// `docs/results.md` describes every key that the schemas of the result and of the report
/// have, and the tables of the report name no key that is not there.
#[test]
fn every_key_of_the_result_and_the_report_is_described() {
    let text = document("docs/results.md");
    for (name, heading, least) in [
        ("result", "## The result", 25),
        ("report", "## The report", 55),
    ] {
        let mut keys = BTreeSet::new();
        keys_of(&schema::schema(name), &mut keys);
        assert!(keys.len() >= least, "{name}: {}", keys.len());
        // The blocks of code are no description.
        let text = section(&text, heading);
        let said: String = text.split("\n```").step_by(2).collect();
        let described: BTreeSet<&str> = ticks(&said).into_iter().collect();
        let missing: Vec<_> = (keys.iter())
            .filter(|key| !described.contains(key.as_str()))
            .collect();
        assert!(
            missing.is_empty(),
            "{heading} does not say what these are: {missing:?}"
        );
        if name == "report" {
            let rows = said.lines().filter(|line| line.starts_with("| `"));
            for key in rows.flat_map(|row| ticks(row.split('|').nth(1).unwrap())) {
                assert!(keys.contains(key), "the report has no key `{key}`");
            }
        }
    }
}

#[test]
fn every_example_runs() {
    let files = Files::new();
    for (name, least) in [
        ("docs/pipelines.md", 15),
        ("docs/results.md", 4),
        ("README.md", 1),
    ] {
        let text = document(name);
        let mut before = None;
        let mut count = 0;
        // The commands of the README have a test of their own.
        let mut commands = 0;
        for (language, block) in blocks(&text) {
            if language != "json" {
                assert!(["sh", "text"].contains(&language), "{name}: {language}");
                if language == "sh" && name != "README.md" {
                    commands += files.commands(block);
                }
                continue;
            }
            let value: Value =
                serde_json::from_str(block).unwrap_or_else(|e| panic!("{e}: {block}"));
            if value.is_array() {
                assert_eq!(
                    before.take(),
                    Some(value),
                    "{name}: a `json` block that is an array is the whole result of the \
                     example before it"
                );
            } else if value.get("outcome").is_some() {
                schema::assert_valid("report", &value);
                let written = fs::read_to_string(files.0.join("report.json")).unwrap();
                let written = serde_json::from_str(&written).unwrap();
                assert_eq!(
                    without_measures(value),
                    without_measures(written),
                    "{name}: a `json` block with an `outcome` is the report of the example \
                     before it"
                );
            } else {
                assert!(value["pipeline"].is_array(), "{name}: no pipeline: {block}");
                if block.contains("://") {
                    // It needs a server: the document is read, and nothing more. No command
                    // that follows may take it for its own, or a test asks that server.
                    let read = lasrust_engine::pipeline::read(block.as_bytes());
                    let read = read.unwrap_or_else(|e| panic!("{e}: {block}"));
                    assert!(read.warnings.is_empty(), "{:?}: {block}", read.warnings);
                    continue;
                }
                if stages(&value).any(|stage| stage == "callback") {
                    // The program has no use for the points, and can only plan it.
                    fs::write(files.0.join("callback.json"), block).unwrap();
                    let (status, _, error) =
                        files.lasrust(&["plan", "callback.json", "--memory=4G"]);
                    assert_eq!((status, error.as_str()), (Some(0), ""), "{block}");
                    continue;
                }
                // For the commands that follow, which name it so.
                fs::write(files.0.join("pipeline.json"), block).unwrap();
                // The tiles have no CRS, without which a file of vectors has a warning.
                let vectors = [".geojson", ".fgb", ".gpkg"]
                    .iter()
                    .any(|of| block.contains(of));
                before = Some(match vectors && block.contains("tiles") {
                    true => Files::with_crs().run(block),
                    false => files.run(block),
                });
                count += 1;
            }
        }
        assert!(count >= least, "{name} has {count} examples");
        assert!(
            commands >= 4 || name != "docs/pipelines.md",
            "{commands} commands"
        );
    }
}

/// What the documents make `lasrust` do asks no server, also where a file has an address in it.
#[test]
fn no_run_reaches_a_server() {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let url = format!("http://{}/tiles.vpc", server.local_addr().unwrap());
    let mut command = offline();
    command.args(["info", &url]).stdin(Stdio::null());
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = running::output(&mut command);
    assert_ne!(output.status.code(), Some(0));
    let asked = server.accept().unwrap_err();
    assert_eq!(asked.kind(), std::io::ErrorKind::WouldBlock);
}

/// The commands of the README, on the pipeline that it shows; for one that needs a server
/// another runs.
#[test]
fn every_command_of_the_readme_runs() {
    let files = Files::new();
    let text = document("README.md");
    let blocks = blocks(&text);
    let pipeline = blocks.iter().find(|(language, _)| *language == "json");
    fs::write(files.0.join("pipeline.json"), pipeline.unwrap().1).unwrap();
    let of_shell = blocks.iter().filter(|(language, _)| *language == "sh");
    let count: usize = of_shell.map(|(_, block)| files.commands(block)).sum();
    assert!(count >= 4, "{count} commands");
}

/// Every stage that appendix B of the specification lists either runs, and has a section
/// with an example, or is listed as one that is not here.
#[test]
fn every_stage_has_its_place() {
    let specification = document("docs/spec.md");
    let table = specification.split("\n## Appendix B.").nth(1).unwrap();
    let table = table.split("\n| `algoname` | Keys |\n").nth(1).unwrap();
    let rows = table.lines().take_while(|line| line.starts_with('|'));
    // The names of the first cell are its texts in backticks.
    let names = rows.skip(1).flat_map(|row| {
        let cell = row.split('|').nth(1).unwrap();
        cell.split('`').skip(1).step_by(2)
    });
    let text = document("docs/pipelines.md");
    let absent = text.split("\n## Stages of lasR that are not here\n").nth(1);
    let absent = absent.unwrap().split("\n## ").next().unwrap();
    let files = Files::new();
    let mut count = 0;
    for name in names {
        count += 1;
        let stage = json!({"algoname": name, "output": "o.las", "res": 1, "method": ["max"],
            "ws": 5, "connect1": "r", "connect2": "t"});
        let catalog = json!({"algoname": "build_catalog", "files": "tiles"});
        let mut pipeline = json!({"pipeline": [catalog, {"algoname": "reader"}, stage]});
        if matches!(name, "region_growing" | "random_walker") {
            // It is not refused as one that does not run before it has what it takes.
            let raster = json!({"algoname": "rasterize", "res": 1, "method": ["max"], "uid": "r"});
            let trees = json!({"algoname": "local_maximum", "ws": 5, "uid": "t"});
            let stages = pipeline["pipeline"].as_array_mut().unwrap();
            stages.splice(2..2, [raster, trees]);
        }
        fs::write(files.0.join("stage.json"), pipeline.to_string()).unwrap();
        // The plan makes the stages too, and says this of one that no run has; it reads no
        // points, of which a stage may make much work.
        let (_, _, error) = files.lasrust(&["plan", "stage.json", "--memory=4G"]);
        // A stage that is there may miss a key, or be there twice: another error.
        let refused = ["is not supported", "does not run this stage yet"];
        let runs = !refused.iter().any(|text| error.contains(text));
        let quoted = format!("`{name}`");
        if runs {
            // Two names of one stage share a section, and the catalog has one of its own.
            let of = match name {
                "build_catalog" => "## The sources",
                "remove_attributes" => "### `remove_attribute`",
                _ => &format!("### {quoted}"),
            };
            assert!(
                !examples(section(&text, of), name).is_empty(),
                "{name}: its section has no example: a block marked `json`, not indented, with a \
                 whole pipeline that has the stage"
            );
        } else {
            assert!(
                absent.contains(&quoted),
                "{name} does not run and is not under `## Stages of lasR that are not here`: {error}"
            );
        }
    }
    assert!(count > 30, "{count} stages");
}

/// The words of the table of warnings are those of the program, since a user searches for
/// them: they stand in a text of the sources, whose lines may be broken with a `\`.
#[test]
fn every_warning_of_the_guide_is_one_of_the_program() {
    fn sources(dir: &Path, all: &mut String) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, all);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = fs::read_to_string(path).unwrap();
                for (i, part) in text.replace("\r\n", "\n").split("\\\n").enumerate() {
                    all.push_str(if i > 0 { part.trim_start() } else { part });
                }
            }
        }
    }
    let mut all = String::new();
    for entry in fs::read_dir(repository().join("crates")).unwrap() {
        sources(&entry.unwrap().path().join("src"), &mut all);
    }
    let text = document("docs/pipelines.md");
    let table = section(&text, "## What the warnings mean");
    let rows = table.lines().filter(|line| line.starts_with("| `"));
    let mut count = 0;
    for row in rows {
        let words = ticks(row)[0];
        assert!(all.contains(words), "no text of the program has `{words}`");
        count += 1;
    }
    assert!(count > 10, "{count} warnings");
}

/// The texts in backticks.
fn ticks(text: &str) -> Vec<&str> {
    text.split('`').skip(1).step_by(2).collect()
}

/// The keys that a section describes are those that the code reads, a key that is
/// `required` is, and a default gives the pipeline that the stage without the key is.
///
/// What it does not see: whether a sentence is right, a default that is told in words
/// (`none`, `what the points need`), and the tables of the options of `lasrust`, of the
/// result and of the report.
#[test]
fn every_key_and_default_is_that_of_the_code() {
    use lasrust_engine::pipeline::read;

    let specification = document("docs/spec.md");
    let part = |from: &str, to: &str| {
        let part = specification.split(from).nth(1).unwrap();
        part.split(to).next().unwrap().to_owned()
    };
    // Every key that there is: a test of lasrust-engine holds these tables to the code.
    let tables = part("\n## Appendix B.", "\nValue shapes.") + &part("- **EN-6.**", "- **EN-7.**");
    let is_key = |word: &&str| word.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    let every: BTreeSet<&str> = ticks(&tables).into_iter().filter(is_key).collect();
    // Those of every stage are described once, for all.
    let common = ["algoname", "uid", "filter", "output"];
    // Read to be refused or without effect, or for what only R writes.
    let refused = |name: &str, key: &str| match name {
        "keep_attributes" => ["name", "names"].contains(&key),
        "build_catalog" => key == "type",
        "processing" => key == "chunk",
        "write_las" => key == "experimental_writer",
        "classify_with_ptd" => key == "rotation",
        "classify_with_ivf" => key == "force_map",
        "callback" => key == "fun",
        _ => false,
    };

    let text = document("docs/pipelines.md");
    let mut headings = vec![("## The sources".to_owned(), "build_catalog")];
    headings.push(("## Processing".to_owned(), "processing"));
    let of_stages = section(&text, "## The stages");
    for line in of_stages.lines().filter(|line| line.starts_with("### ")) {
        headings.push((line.to_owned(), ticks(line)[0]));
    }
    let mut defaults = 0;
    for (heading, name) in &headings {
        let section = section(&text, heading);
        // The examples, each with the way to the object that has the keys.
        let mut found: Vec<(Value, String)> = Vec::new();
        for example in match *name {
            "processing" => examples(section, "reader"),
            name => examples(section, name),
        } {
            let at = match stages(&example).position(|stage| stage == *name) {
                Some(stage) => format!("/pipeline/{stage}"),
                None => "/processing".to_owned(),
            };
            found.push((example, at));
        }
        let with = |(example, at): &(Value, String), key: &str, value: Option<Value>| {
            let mut example = example.clone();
            let object = example.pointer_mut(at).unwrap().as_object_mut().unwrap();
            match value {
                Some(value) => object.insert(key.to_owned(), value),
                None => object.remove(key),
            };
            read(example.to_string().as_bytes())
        };

        // Whether the stage is read with the keys alone that are said to be required: some
        // go together, such as those of a disc.
        let alone = |(example, at): &(Value, String)| {
            let is_required = |key: &str| {
                let mut rows = section.lines().filter(|line| line.starts_with('|'));
                rows.any(|row| {
                    let cells: Vec<&str> = row.split('|').map(str::trim).collect();
                    ticks(cells[1]).contains(&key) && cells[2].starts_with("required")
                })
            };
            let mut example = example.clone();
            let object = example.pointer_mut(at).unwrap().as_object_mut().unwrap();
            object.retain(|key, _| key == "algoname" || is_required(key));
            read(example.to_string().as_bytes()).is_ok()
        };

        let mut described = BTreeSet::new();
        let table = section.split("\n| Key | Default | Meaning |\n").nth(1);
        let rows = table.unwrap_or_default().lines().skip(1);
        for row in rows.take_while(|line| line.starts_with('|')) {
            let cells: Vec<&str> = row.split('|').map(str::trim).collect();
            let (keys, default) = (ticks(cells[1]), cells[2]);
            described.extend(keys.iter().copied());
            let values: Vec<&str> = default.split(", ").map(|v| v.trim_matches('`')).collect();
            for (i, key) in keys.into_iter().enumerate() {
                let what = format!("{name}: `{key}`, {default}");
                // These two are missed when the run is planned, not when the document
                // is read.
                let later = [("build_catalog", "files"), ("write_las", "output")];
                let is_later = later.contains(&(*name, key));
                if !default.starts_with("required") {
                    let is_optional = found.iter().any(|example| {
                        let object = example.0.pointer(&example.1).unwrap();
                        object[key].is_null() || with(example, key, None).is_ok() || alone(example)
                    });
                    // These need one of their keys, whichever.
                    let is_one_of_some = [
                        "neighborhood_metrics",
                        "remove_attribute",
                        "set_crs",
                        "svd",
                        "transform_crs",
                    ]
                    .contains(name);
                    assert!(
                        (is_optional || is_one_of_some) && !is_later,
                        "{what}: the stage is not read without it: say `required`, or, when it \
                         needs any one of several keys, add it to `is_one_of_some`"
                    );
                }
                if default.starts_with("required") {
                    let has = |(e, at): &&(Value, String)| !e.pointer(at).unwrap()[key].is_null();
                    let example = found.iter().find(has);
                    let example = example.unwrap_or_else(|| {
                        panic!("{what}: an example of the section must have each required key")
                    });
                    if !is_later {
                        assert!(
                            with(example, key, None).is_err(),
                            "{what}: the stage is read without it, so it is not required"
                        );
                    }
                } else if default != "none" && !default.contains(' ') || values.len() > 1 {
                    let value = values[i.min(values.len() - 1)];
                    let value = serde_json::from_str(value).unwrap_or_else(|_| json!(value));
                    // `set_crs` with neither a code nor a WKT is refused, either way.
                    // In every example: some keys count for one kind of file alone.
                    for example in &found {
                        let read =
                            |value| format!("{:?}", with(example, key, value).map(|d| d.pipeline));
                        assert_eq!(
                            read(Some(value.clone())),
                            read(None),
                            "{what}: not the default of the parser (json.rs)"
                        );
                    }
                    defaults += 1;
                }
            }
        }
        for key in &every {
            // An object is a value of no key: it is refused, or passed over with a
            // warning, which is another one for a key that is not known.
            let is_read = found.iter().any(|e| match with(e, key, Some(json!({}))) {
                Ok(read) => !read
                    .warnings
                    .iter()
                    .any(|w| w.to_string().contains("is unknown")),
                Err(_) => true,
            });
            if !common.contains(key) && !refused(name, key) {
                let (is_there, what) = (described.contains(key), format!("{name}: `{key}`"));
                assert!(
                    is_there || !is_read,
                    "{what} is read and not in the table of the section, whose head is \
                     `| Key | Default | Meaning |`; one that is read to be refused, or without \
                     effect, goes into `refused` of this test"
                );
                assert!(is_read || !is_there, "{what} is in the table and not read");
            }
        }
    }
    assert!(headings.len() > 15 && defaults > 15, "{defaults} defaults");
}
