//! Rules of the workspace that Cargo does not enforce, checked by reading the
//! manifests and the sources as text:
//!
//! - AR-1: a workspace crate depends only on the workspace crates AR-1 allows,
//!   in every dependency table (normal, dev, build, per target);
//! - D406: `lasrust-cli` uses `lasrust-engine` by its library interface, as any program does,
//!   and so does `lasrust-capi` (BN-7);
//! - QR-15: the keyword `unsafe` appears only in the three allowed module files.
//!
//! The compiler already rejects `unsafe` code outside the modules marked
//! `#[allow(unsafe_code)]`; the second check also catches a new module marked
//! that way. The tests live in lasrust-cli because it sits on top of the
//! dependency graph. They read files only, so they need no tool but cargo.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// The crates of the workspace and the workspace crates each may depend on
/// (AR-1). A new crate must be added here, with its allowed dependencies.
const ALLOWED_DEPENDENCIES: &[(&str, &[&str])] = &[
    ("lasrust-core", &[]),
    ("lasrust-io", &["lasrust-core"]),
    ("lasrust-algo", &["lasrust-core"]),
    (
        "lasrust-engine",
        &["lasrust-core", "lasrust-io", "lasrust-algo"],
    ),
    ("lasrust-capi", &["lasrust-engine"]),
    ("lasrust-cli", &["lasrust-engine"]),
];

/// The only files allowed to contain the keyword `unsafe` (QR-15), relative
/// to the workspace root.
const UNSAFE_ALLOWED: &[&str] = &[
    "crates/lasrust-capi/src/ffi.rs",
    "crates/lasrust-core/src/cast.rs",
    "crates/lasrust-engine/src/platform.rs",
];

/// Directories, relative to the workspace root, whose manifests the AR-1
/// check does not read. `spikes` holds the throwaway measurement programs of
/// phase 0 and `fuzz` the fuzz targets (QR-8): packages that the root
/// manifest excludes from the workspace, with dependencies of their own, to
/// which AR-1 does not apply. Their sources are still scanned for `unsafe`.
const NOT_IN_WORKSPACE: &[&str] = &["spikes", "fuzz"];

const DEPENDENCY_TABLES: &[&str] = &["dependencies", "dev-dependencies", "build-dependencies"];

#[test]
fn crates_depend_only_on_what_ar1_allows() {
    let root = workspace_root();
    let allowed: BTreeMap<&str, &[&str]> = ALLOWED_DEPENDENCIES.iter().copied().collect();
    let aliases = workspace_aliases(&read(&root.join("Cargo.toml")));

    let mut packages = BTreeMap::new();
    for manifest in files(&root, |name| name == "Cargo.toml", NOT_IN_WORKSPACE) {
        let text = read(&manifest);
        if let Some(name) = package_name(&text) {
            packages.insert(name, (relative(&root, &manifest), text));
        }
    }

    let mut violations = Vec::new();
    for name in allowed.keys() {
        if !packages.contains_key(*name) {
            violations.push(format!("{name}: no manifest found"));
        }
    }
    for (name, (path, text)) in &packages {
        let Some(permitted) = allowed.get(name.as_str()) else {
            violations.push(format!(
                "{path}: crate {name} is not listed in ALLOWED_DEPENDENCIES"
            ));
            continue;
        };
        for dependency in dependencies(text, &aliases) {
            if packages.contains_key(&dependency) && !permitted.contains(&dependency.as_str()) {
                violations.push(format!(
                    "{path}: {name} depends on {dependency}, which AR-1 does not allow"
                ));
            }
        }
    }
    assert!(violations.is_empty(), "\n{}\n", violations.join("\n"));
}

#[test]
fn unsafe_appears_only_in_the_allowed_modules() {
    let root = workspace_root();
    let mut violations = Vec::new();
    for allowed in UNSAFE_ALLOWED {
        if !root.join(allowed).is_file() {
            violations.push(format!("{allowed}: listed in UNSAFE_ALLOWED but missing"));
        }
    }
    let sources = files(&root, |name| name.ends_with(".rs"), &[]);
    assert!(
        !sources.is_empty(),
        "no Rust source found under {}",
        root.display()
    );
    for source in sources {
        let path = relative(&root, &source);
        if UNSAFE_ALLOWED.contains(&path.as_str()) {
            continue;
        }
        for line in unsafe_lines(&read(&source)) {
            violations.push(format!(
                "{path}:{line}: `unsafe` outside the allowed modules"
            ));
        }
    }
    assert!(violations.is_empty(), "\n{}\n", violations.join("\n"));
}

/// The modules of `lasrust-engine` that the command line may name (BN-3, D406), and the C
/// interface, which is no program (BN-7).
#[test]
fn what_is_above_the_engine_uses_the_library_interface_alone() {
    uses_alone("crates/lasrust-cli/src", &["api", "process"]);
    uses_alone("crates/lasrust-capi/src", &["api"]);
}

fn uses_alone(directory: &str, of_the_engine: &[&str]) {
    let sources = files(
        &workspace_root().join(directory),
        |name| name.ends_with(".rs"),
        &[],
    );
    let mut violations = Vec::new();
    let mut found = 0;
    for source in sources {
        let text = read(&source);
        for (number, name) in engine_names(&text) {
            found += 1;
            if !of_the_engine.contains(&name.as_str()) {
                violations.push(format!("{}:{number}: `{name}`", source.display()));
            }
        }
    }
    assert!(found > 0, "{directory} names nothing of lasrust-engine");
    assert!(violations.is_empty(), "\n{}\n", violations.join("\n"));
}

/// What a source names right after `lasrust_engine`, and the lines; empty for what is no
/// module: a list in braces, another name for the crate, everything of it.
fn engine_names(source: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for (number, line) in (1..).zip(source.lines()) {
        let code = line.split("//").next().unwrap_or_default();
        for (at, name) in code.match_indices("lasrust_engine") {
            // The end of a longer name.
            if code[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let after = code[at + name.len()..]
                .strip_prefix("::")
                .unwrap_or_default();
            let end = after.find(|c: char| !c.is_alphanumeric() && c != '_');
            found.push((number, after[..end.unwrap_or(after.len())].to_owned()));
        }
    }
    found
}

#[test]
fn names_of_the_engine_are_found_in_every_form() {
    let source = "\
// lasrust_engine::pipeline in a comment
use lasrust_engine::api::Run;
use lasrust_engine::{api, prepare};
use lasrust_engine as other;
fn not_lasrust_engine() { lasrust_engine::platform::raise_open_files(); }
";
    let names = [(2, "api"), (3, ""), (4, ""), (5, "platform")];
    assert_eq!(
        engine_names(source),
        names.map(|(line, name)| (line, name.to_owned()))
    );
}

#[test]
fn manifest_parser_reads_every_form_of_dependency() {
    let workspace = r#"
[workspace.dependencies]
engine = { package = "lasrust-engine", path = "crates/lasrust-engine" }
"#;
    let manifest = r#"
[package]
name = "demo" # a comment

[dependencies]
lasrust-core = { path = "../lasrust-core" }
lasrust-io.workspace = true
"lasrust-algo" = { path = "../lasrust-algo" }
engine = { workspace = true }

[target.'cfg(unix)'.dev-dependencies]
renamed = { package = "lasrust-cli", path = "../lasrust-cli" }

[build-dependencies.other]
package = "lasrust-x"

[[bin]]
name = "not-a-dependency"
"#;
    assert_eq!(package_name(manifest).as_deref(), Some("demo"));
    let aliases = workspace_aliases(workspace);
    assert_eq!(
        dependencies(manifest, &aliases),
        [
            "lasrust-core",
            "lasrust-io",
            "lasrust-algo",
            "lasrust-engine",
            "lasrust-cli",
            "lasrust-x"
        ]
    );
}

#[test]
fn scanner_finds_the_keyword_only_in_code() {
    let source = r###"
// unsafe in a line comment
/* unsafe in a /* nested */
   block comment */
/// unsafe in a doc comment
fn f<'a>(s: &'a str) -> &'a str {
    let _ = "unsafe in a string \" still in the string";
    let _ = r##"unsafe in a raw string "# still in it"##;
    let _ = (r"\", b"unsafe", '"', '\'', b'\\', '\u{1F600}', 'x');
    let _ = (not_unsafe, r#unsafe, 'label: loop {});
    unsafe { core::hint::unreachable_unchecked() }
}
#[allow(unsafe_code)] unsafe impl Send for T {}
"###;
    assert_eq!(unsafe_lines(source), [11, 13]);
}

/// The directory of the workspace manifest, found above this crate.
fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|dir| {
            fs::read_to_string(dir.join("Cargo.toml"))
                .is_ok_and(|text| text.lines().any(|line| line.trim() == "[workspace]"))
        })
        .expect("no workspace manifest above CARGO_MANIFEST_DIR")
        .to_path_buf()
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The path of `path` relative to `root`, with `/` as separator.
fn relative(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).expect("path outside the workspace");
    let parts: Vec<_> = relative.iter().map(|part| part.to_string_lossy()).collect();
    parts.join("/")
}

/// Files under `dir` whose name passes `keep`, skipping `target`, hidden
/// directories and the directories `skip` names relative to the workspace
/// root, in a stable order.
fn files(dir: &Path, keep: fn(&str) -> bool, skip: &[&str]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|entry| entry.expect("unreadable directory entry").path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if path.is_dir() {
            let skipped = skip.iter().any(|s| path == workspace_root().join(s));
            if name != "target" && !name.starts_with('.') && !skipped {
                found.extend(files(&path, keep, skip));
            }
        } else if keep(&name) {
            found.push(path);
        }
    }
    found
}

/// The name in the `[package]` table of a manifest, if it has one.
fn package_name(manifest: &str) -> Option<String> {
    let mut in_package = false;
    for line in manifest.lines().map(strip_comment) {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
        } else if in_package
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == "name"
        {
            return Some(unquote(value));
        }
    }
    None
}

/// One entry of a dependency table: the dotted path of the table without its
/// last part, the key, and the package it names when it is renamed.
struct Declaration {
    prefix: String,
    key: String,
    package: Option<String>,
}

/// The entries of every dependency table of a manifest, in order.
fn declarations(manifest: &str) -> Vec<Declaration> {
    enum Table {
        Other,
        /// `[dependencies]`, `[target.'cfg(unix)'.dev-dependencies]`...
        List(String),
        /// `[dependencies.name]`: one entry, at this index.
        Entry(usize),
    }
    let mut found: Vec<Declaration> = Vec::new();
    let mut table = Table::Other;
    for line in manifest.lines().map(strip_comment) {
        let line = line.trim();
        if line.starts_with("[[") {
            table = Table::Other;
        } else if let Some(header) = line.strip_prefix('[') {
            let parts = split_dotted(header.trim_end().trim_end_matches(']'));
            let n = parts.len();
            table = if n >= 1 && DEPENDENCY_TABLES.contains(&parts[n - 1].as_str()) {
                Table::List(parts[..n - 1].join("."))
            } else if n >= 2 && DEPENDENCY_TABLES.contains(&parts[n - 2].as_str()) {
                found.push(Declaration {
                    prefix: parts[..n - 2].join("."),
                    key: parts[n - 1].clone(),
                    package: None,
                });
                Table::Entry(found.len() - 1)
            } else {
                Table::Other
            };
        } else if let Some((key, _)) = line.split_once('=') {
            match &table {
                Table::Other => {}
                Table::List(prefix) => found.push(Declaration {
                    prefix: prefix.clone(),
                    key: split_dotted(key).swap_remove(0),
                    package: renamed_package(line),
                }),
                Table::Entry(index) => {
                    if let Some(package) = renamed_package(line) {
                        found[*index].package = Some(package);
                    }
                }
            }
        }
    }
    found
}

/// Keys of `[workspace.dependencies]` and the packages they name.
fn workspace_aliases(root_manifest: &str) -> BTreeMap<String, String> {
    declarations(root_manifest)
        .into_iter()
        .filter(|declaration| declaration.prefix == "workspace")
        .map(|declaration| {
            let package = declaration
                .package
                .unwrap_or_else(|| declaration.key.clone());
            (declaration.key, package)
        })
        .collect()
}

/// The packages a member manifest depends on, in all its dependency tables.
fn dependencies(manifest: &str, aliases: &BTreeMap<String, String>) -> Vec<String> {
    declarations(manifest)
        .into_iter()
        .filter(|declaration| declaration.prefix != "workspace")
        .map(|declaration| match declaration.package {
            Some(package) => package,
            None => aliases
                .get(&declaration.key)
                .cloned()
                .unwrap_or(declaration.key),
        })
        .collect()
}

/// The value of a `package = "..."` key on a line, if there is one.
fn renamed_package(line: &str) -> Option<String> {
    let mut rest = line;
    while let Some(at) = rest.find("package") {
        let before = rest[..at].chars().next_back();
        let after = rest[at + "package".len()..].trim_start();
        let is_key = !before.is_some_and(|c| c.is_alphanumeric() || c == '-' || c == '_');
        if is_key && let Some(value) = after.strip_prefix('=') {
            let value = value.trim_start();
            let value = value.split([',', '}']).next().unwrap_or_default();
            return Some(unquote(value));
        }
        rest = &rest[at + "package".len()..];
    }
    None
}

/// A line of TOML without its comment.
fn strip_comment(line: &str) -> &str {
    let mut quote = None;
    for (i, c) in line.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), _) if c == q => quote = None,
            (None, '#') => return &line[..i],
            _ => {}
        }
    }
    line
}

/// The parts of a dotted TOML key, unquoted. Dots inside quotes do not split.
fn split_dotted(key: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    for c in key.chars() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), _) if c == q => quote = None,
            (None, '.') => parts.push(std::mem::take(&mut current).trim().to_string()),
            _ => current.push(c),
        }
    }
    parts.push(current.trim().to_string());
    parts
}

fn unquote(value: &str) -> String {
    value.trim().trim_matches(['"', '\'']).to_string()
}

/// The lines, counted from 1, where the keyword `unsafe` appears in Rust
/// source, ignoring comments, strings and character literals.
fn unsafe_lines(source: &str) -> Vec<usize> {
    let c: Vec<char> = source.chars().collect();
    let at = |i: usize| c.get(i).copied().unwrap_or('\0');
    let is_word = |ch: char| ch.is_alphanumeric() || ch == '_';
    let mut hits = Vec::new();
    let mut line = 1;
    let mut i = 0;
    while i < c.len() {
        match (c[i], at(i + 1)) {
            ('\n', _) => {
                line += 1;
                i += 1;
            }
            ('/', '/') => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
            }
            ('/', '*') => {
                let mut depth = 0;
                while i < c.len() {
                    match (c[i], at(i + 1)) {
                        ('/', '*') => (depth, i) = (depth + 1, i + 2),
                        ('*', '/') => (depth, i) = (depth - 1, i + 2),
                        ('\n', _) => (line, i) = (line + 1, i + 1),
                        _ => i += 1,
                    }
                    if depth == 0 {
                        break;
                    }
                }
            }
            ('"', _) => i = skip_string(&c, i + 1, None, &mut line),
            // A character literal: '\n', '\'', '\u{1F600}'.
            ('\'', '\\') => {
                i += 3;
                while i < c.len() && c[i] != '\'' {
                    i += 1;
                }
                i += 1;
            }
            // A character literal 'x', or else a lifetime or a label.
            ('\'', _) => i += if at(i + 2) == '\'' { 3 } else { 1 },
            (ch, _) if is_word(ch) => {
                let start = i;
                while i < c.len() && is_word(c[i]) {
                    i += 1;
                }
                let word: String = c[start..i].iter().collect();
                if matches!(word.as_str(), "r" | "br" | "cr") && matches!(at(i), '"' | '#') {
                    let mut hashes = 0;
                    while at(i + hashes) == '#' {
                        hashes += 1;
                    }
                    if at(i + hashes) == '"' {
                        i = skip_string(&c, i + hashes + 1, Some(hashes), &mut line);
                    } else {
                        // A raw identifier such as r#type: never the keyword.
                        i += hashes;
                        while i < c.len() && is_word(c[i]) {
                            i += 1;
                        }
                    }
                } else if word == "unsafe" {
                    hits.push(line);
                }
            }
            _ => i += 1,
        }
    }
    hits
}

/// The index just after the closing quote of a string whose content starts at
/// `i`. `raw` is `None` for a string with escapes, and the number of `#` of a
/// raw string otherwise.
fn skip_string(c: &[char], mut i: usize, raw: Option<usize>, line: &mut usize) -> usize {
    while i < c.len() {
        match (c[i], raw) {
            ('\n', _) => *line += 1,
            ('\\', None) => {
                if c.get(i + 1) == Some(&'\n') {
                    *line += 1;
                }
                i += 1;
            }
            ('"', None) => return i + 1,
            ('"', Some(n)) if (1..=n).all(|k| c.get(i + k) == Some(&'#')) => return i + 1 + n,
            _ => {}
        }
        i += 1;
    }
    i
}
