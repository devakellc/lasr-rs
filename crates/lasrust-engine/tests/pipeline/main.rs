//! Pipelines read from JSON and made by the constructors (EN-1 to EN-8,
//! EN-50), and the result of a run written as JSON (EN-9), against the corpus
//! of pipelines that lasR wrote and what lasR returned for them.

#[path = "../../../../fuzz/src/budget.rs"]
mod budget;
#[path = "../../../lasrust-io/tests/cost/mod.rs"]
mod cost;
#[path = "../../../../fuzz/src/pipeline.rs"]
mod fuzz_pipeline;

mod connect;
mod corpus;
mod description;
mod forms;
mod hostile;
mod result;
#[path = "../schema/mod.rs"]
mod schema;
mod specification;

use std::path::{Path, PathBuf};

use lasrust_engine::pipeline::{self, Document, PipelineError};
use serde_json::{Value, json};

/// A path of the repository.
fn path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative)
}

fn load(path: &Path) -> Value {
    let text = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_slice(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The cases of the corpus: their names and their files, those written by
/// hand (`hw_*`) included.
fn cases() -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    for dir in ["tests/corpus", "tests/corpus/handwritten"] {
        for entry in std::fs::read_dir(path(dir)).unwrap() {
            let file = entry.unwrap().path();
            let name = file.file_stem().unwrap().to_string_lossy().into_owned();
            if file.extension().is_some_and(|e| e == "json") && name != "index" {
                found.push((name, file));
            }
        }
    }
    found.sort();
    // None is missing: the index lists them all.
    let index = load(&path("tests/corpus/index.json"));
    assert_eq!(found.len(), index["cases"].as_array().unwrap().len());
    found
}

fn read(document: &Value) -> Result<Document, PipelineError> {
    pipeline::read(document.to_string().as_bytes())
}

/// A document of these stages over one file, without `build_catalog`.
fn document(stages: Value) -> Value {
    json!({"processing": {"files": ["a.las"]}, "pipeline": stages})
}

/// The message with which a document is refused.
fn refusal(document: &Value) -> String {
    match read(document) {
        Ok(_) => panic!("read: {document}"),
        Err(error) => error.to_string(),
    }
}

/// What a document warns of.
fn warnings(document: &Value) -> Vec<String> {
    let read = read(document).unwrap_or_else(|e| panic!("{e}: {document}"));
    read.warnings.iter().map(ToString::to_string).collect()
}
