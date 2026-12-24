//! The examples of `docs/pipelines.md` and of the README, run as a user would, so that
//! none goes stale: every JSON block with a `pipeline` ends well and without a warning,
//! every block that is an array is what the example before it gives, and every stage
//! that runs has a section with an example.

mod running;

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

/// The blocks of code in a text, each with its language.
fn blocks(text: &str) -> Vec<(&str, &str)> {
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
        let own = ["--no-progress", "--memory=4G"];
        for command in ["plan", "run"] {
            let (status, out, error) = self.lasr(&[&[command, "p.json"], &own[..]].concat());
            assert_eq!(status, Some(0), "{pipeline}\n{error}");
            let told = |line: &str| line.starts_with("warning: ") || line.starts_with("error: ");
            assert!(!error.lines().any(told), "{pipeline}\n{error}");
            // Only `info` has something to say there.
            assert!(
                error.is_empty() || pipeline.contains(r#""info""#),
                "{error}"
            );
            if command == "run" {
                return serde_json::from_str(&out).unwrap();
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

#[test]
fn every_example_runs() {
    let files = Files::new();
    for (name, least) in [("docs/pipelines.md", 15), ("README.md", 1)] {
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
                assert_eq!(before.take(), Some(value), "{name}: not what it gives");
            } else {
                assert!(value["pipeline"].is_array(), "{name}: no pipeline: {block}");
                before = Some(files.run(block));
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
    let examples: Vec<Value> = blocks(&text)
        .iter()
        .filter(|(language, _)| *language == "json")
        .map(|(_, block)| serde_json::from_str(block).unwrap())
        .filter(Value::is_object)
        .collect();
    let shown: BTreeSet<&str> = examples.iter().flat_map(stages).collect();
    let files = Files::new();
    let mut count = 0;
    for name in names {
        count += 1;
        let stage = json!({"algoname": name, "output": "o.las", "res": 1, "method": ["max"]});
        let catalog = json!({"algoname": "build_catalog", "files": "tiles"});
        let pipeline = json!({"pipeline": [catalog, {"algoname": "reader"}, stage]});
        fs::write(files.0.join("stage.json"), pipeline.to_string()).unwrap();
        let (_, _, error) = files.lasr(&["run", "stage.json", "--memory=4G"]);
        // A stage that is there may miss a key, or be there twice: another error.
        let refused = ["is not supported", "does not run this stage yet"];
        let runs = !refused.iter().any(|text| error.contains(text));
        assert_eq!(
            shown.contains(name),
            runs,
            "{name}: an example, or none: {error}"
        );
        let quoted = format!("`{name}`");
        if runs {
            assert!(text.contains(&quoted), "{name}");
            // Two names of one stage share a section, and the catalog has one of its own.
            let has_section = text.contains(&format!("\n### {quoted}\n"));
            let shares = ["build_catalog", "remove_attributes"].contains(&name);
            assert!(has_section != shares, "{name}");
        } else {
            assert!(absent.contains(&quoted), "{name} is in no list");
        }
    }
    assert!(count > 30, "{count} stages");
}
