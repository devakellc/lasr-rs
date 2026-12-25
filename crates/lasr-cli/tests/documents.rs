//! The examples of `docs/pipelines.md`, `docs/results.md` and the README, run as a user would, so that
//! none goes stale: every JSON block with a `pipeline` ends well and without a warning,
//! every block that is an array is what the example before it gives, and every stage
//! that runs has a section with an example.

mod running;
#[path = "../../lasr-engine/tests/schema/mod.rs"]
mod schema;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};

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
        let name = format!("lasr-documents-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir_all(dir.join("tiles")).unwrap();
        let data = repository().join("tests/data/synthetic");
        for (from, to) in [
            ("edges/tiles/west.las", "tiles/west.las"),
            ("edges/tiles/east.las", "tiles/east.las"),
            ("pdrf6/dataset.copc.laz", "forest.copc.laz"),
        ] {
            fs::copy(data.join(from), dir.join(to)).unwrap();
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
        let (status, _, error) = files.lasr(&["run", "p.json", "--no-progress"]);
        assert_eq!((status, error.as_str()), (Some(0), ""));
        for tile in tiles {
            fs::remove_file(files.0.join(tile)).unwrap();
        }
        files
    }

    /// The status, standard output and standard error of `lasr` in the directory.
    fn lasr(&self, arguments: &[&str]) -> (Option<i32>, String, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_lasr"));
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
            let (status, out, error) = self.lasr(&[&[command, "p.json"], &own[..]].concat());
            assert_eq!(
                status,
                Some(0),
                "`lasr {command}` refuses an example, which has only `tiles/` and \
                 `forest.copc.laz` as sources:\n{pipeline}\n{error}"
            );
            let told = |line: &str| line.starts_with("warning: ") || line.starts_with("error: ");
            assert!(
                !error.lines().any(told),
                "`lasr {command}` warns of an example, which must give none:\n{pipeline}\n{error}"
            );
            // Only `info` has something to say there.
            assert!(
                error.is_empty() || pipeline.contains(r#""info""#),
                "{error}"
            );
            if command == "run" {
                let result = serde_json::from_str(&out).unwrap();
                schema::assert_valid("result", &result);
                return result;
            }
        }
        unreachable!()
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
        "/lasr_rs",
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
        for (language, block) in blocks(&text) {
            if language != "json" {
                assert!(["sh", "text"].contains(&language), "{name}: {language}");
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
                let vectors = [".geojson", ".fgb"].iter().any(|of| block.contains(of));
                before = Some(match vectors {
                    true => Files::with_crs().run(block),
                    false => files.run(block),
                });
                count += 1;
            }
        }
        assert!(count >= least, "{name} has {count} examples");
    }
}

/// The commands of the README, on the pipeline that it shows, but for those that need
/// a server.
#[test]
fn every_command_of_the_readme_runs() {
    let files = Files::new();
    let text = document("README.md");
    let blocks = blocks(&text);
    let pipeline = blocks.iter().find(|(language, _)| *language == "json");
    fs::write(files.0.join("pipeline.json"), pipeline.unwrap().1).unwrap();
    let lines = blocks.iter().filter(|(language, _)| *language == "sh");
    let mut count = 0;
    for line in lines.flat_map(|(_, block)| block.lines()) {
        let command = line.split(['#', '>']).next().unwrap();
        let words: Vec<&str> = command.split_whitespace().collect();
        if words.first() != Some(&"lasr") || line.contains("://") {
            continue;
        }
        let (status, out, error) = files.lasr(&words[1..]);
        assert_eq!(status, Some(0), "{line}: {error}");
        assert!(!out.is_empty(), "{line}");
        count += 1;
    }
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
        if name == "region_growing" {
            // It is not refused as one that does not run before it has what it takes.
            let raster = json!({"algoname": "rasterize", "res": 1, "method": ["max"], "uid": "r"});
            let trees = json!({"algoname": "local_maximum", "ws": 5, "uid": "t"});
            let stages = pipeline["pipeline"].as_array_mut().unwrap();
            stages.splice(2..2, [raster, trees]);
        }
        fs::write(files.0.join("stage.json"), pipeline.to_string()).unwrap();
        // The plan makes the stages too, and says this of one that no run has; it reads no
        // points, of which a stage may make much work.
        let (_, _, error) = files.lasr(&["plan", "stage.json", "--memory=4G"]);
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

/// The texts in backticks.
fn ticks(text: &str) -> Vec<&str> {
    text.split('`').skip(1).step_by(2).collect()
}

/// The keys that a section describes are those that the code reads, a key that is
/// `required` is, and a default gives the pipeline that the stage without the key is.
///
/// What it does not see: whether a sentence is right, a default that is told in words
/// (`none`, `what the points need`), and the tables of the options of `lasr`, of the
/// result and of the report.
#[test]
fn every_key_and_default_is_that_of_the_code() {
    use lasr_engine::pipeline::read;

    let specification = document("docs/spec.md");
    let part = |from: &str, to: &str| {
        let part = specification.split(from).nth(1).unwrap();
        part.split(to).next().unwrap().to_owned()
    };
    // Every key that there is: a test of lasr-engine holds these tables to the code.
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
                    let is_one_of_some =
                        ["neighborhood_metrics", "remove_attribute", "set_crs", "svd"]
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
