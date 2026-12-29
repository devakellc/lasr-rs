//! The library from outside: a program in C (tests/c/program.c), compiled by the compiler
//! of the platform against `include/lasrust.h` and linked with the shared library, and what
//! the header says against the functions that are there (BN-7).

#[path = "../../lasrust-engine/tests/schema/mod.rs"]
mod schema;

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

const CRATE: &str = env!("CARGO_MANIFEST_DIR");

/// A directory for one test, empty at its start and gone at its end.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("capi-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn done(command: &mut Command) -> Output {
    let output = command
        .output()
        .unwrap_or_else(|e| panic!("{command:?}: {e}"));
    assert!(
        output.status.success(),
        "{command:?}: {}\n{}{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// The shared libraries that Cargo has made, the newest first. It makes one before this
/// test, of which it does not say where it is; asked by another `cargo build` it would
/// make all crates again, since the tests of the workspace turn on more features.
fn libraries() -> Vec<PathBuf> {
    let program = env::current_exe().unwrap();
    let is_ours = |dir: &&Path| dir.ends_with("build/lasrust-capi");
    let ours = program.ancestors().find(is_ours);
    let ours = ours.unwrap_or_else(|| panic!("not where Cargo puts it: {program:?}"));
    let name = format!(
        "{}lasrust_capi{}",
        env::consts::DLL_PREFIX,
        env::consts::DLL_SUFFIX
    );
    let mut found: Vec<_> = fs::read_dir(ours)
        .unwrap()
        .map(|dir| dir.unwrap().path().join("out").join(&name))
        .filter_map(|file| Some((fs::metadata(&file).ok()?.modified().ok()?, file)))
        .collect();
    found.sort();
    assert!(!found.is_empty(), "no {name} in {ours:?}");
    found.into_iter().rev().map(|(_, file)| file).collect()
}

/// The program with a library, which the system finds by this or beside the program.
fn with_library(program: &Path, library: &Path) -> Command {
    let mut command = Command::new(program);
    if cfg!(windows) {
        let name = library.file_name().unwrap();
        fs::copy(library, program.with_file_name(name)).unwrap();
    } else {
        let beside = library.parent().unwrap();
        command
            .env("LD_LIBRARY_PATH", beside)
            .env("DYLD_LIBRARY_PATH", beside);
    }
    command
}

fn compiler(cpp: bool) -> cc::Tool {
    let target = format!(
        "{}-{}",
        env::consts::ARCH,
        match env::consts::OS {
            "linux" => "unknown-linux-gnu",
            "macos" => "apple-darwin",
            "windows" => "pc-windows-msvc",
            other => panic!("no compiler is known for {other}"),
        }
    );
    cc::Build::new()
        .cargo_metadata(false)
        .cpp(cpp)
        .target(&target)
        .host(&target)
        .opt_level(1)
        .debug(true)
        .out_dir(env!("CARGO_TARGET_TMPDIR"))
        .get_compiler()
}

/// Compiles `source` in `dir`, with every warning an error.
fn compile(dir: &Path, cpp: bool, source: &Path, more: &[&str]) -> Command {
    let tool = compiler(cpp);
    let mut command = tool.to_command();
    let include = Path::new(CRATE).join("include");
    if tool.is_like_msvc() {
        command
            .args(["/W4", "/WX", "/utf-8", "/nologo"])
            .arg("/I")
            .arg(include);
    } else {
        let standard = if cpp { "-std=c++11" } else { "-std=c99" };
        command.args([standard, "-Wall", "-Wextra", "-Wpedantic", "-Werror", "-I"]);
        command.arg(include);
    }
    command.args(more).arg(source).current_dir(dir);
    command
}

/// The header needs nothing before it, and means the same in C++.
#[test]
fn the_header_stands_alone() {
    let dir = Dir::new("header");
    for (cpp, name) in [(false, "alone.c"), (true, "alone.cpp")] {
        let source = dir.0.join(name);
        fs::write(&source, "#include \"lasrust.h\"\n#include \"lasrust.h\"\nint one(void);\nint one(void) { return LASRUST_EVENT; }\n").unwrap();
        done(&mut compile(&dir.0, cpp, &source, &["-c"]));
    }
}

fn lines(dir: &Path, name: &str) -> Vec<Value> {
    let text = fs::read_to_string(dir.join(name)).unwrap();
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Compiles the program with more arguments for the compiler, runs it, and holds what it
/// got from the library against the schemas.
fn run_the_program(name: &str, more: &[&str]) {
    let dir = Dir::new(name);
    let libraries = libraries();
    let source = Path::new(CRATE).join("tests/c/program.c");
    let program = dir.0.join(format!("program{}", env::consts::EXE_SUFFIX));
    let mut command = compile(&dir.0, false, &source, more);
    if cfg!(windows) {
        // What stands for the library when a program is linked.
        command.arg(libraries[0].with_extension("dll.lib"));
        command.arg(format!("/Fe:{}", program.display()));
    } else {
        // By its name: a program that is linked with a path loads that file and no other.
        command
            .arg("-L")
            .arg(libraries[0].parent().unwrap())
            .args(["-llasrust_capi", "-pthread"])
            .arg("-o")
            .arg(&program);
    }
    done(&mut command);
    // One that was made with other features can be newer, and not made anew for this test.
    let remote = i32::from(cfg!(feature = "remote")).to_string();
    let is_ours = |library: &&PathBuf| {
        let output = done(&mut with_library(&program, library));
        String::from_utf8(output.stdout).unwrap().trim() == remote
    };
    let library = libraries
        .iter()
        .find(is_ours)
        .expect("a library with these features");

    let data = Path::new(CRATE).join("../../tests/data/synthetic");
    let made = dir.0.join("made");
    fs::create_dir(&made).unwrap();
    let output = done(
        with_library(&program, library)
            .arg(data.join("pdrf6/dataset.las"))
            .arg(damaged(&dir.0, &data.join("pdrf6/dataset.laz")))
            .arg(&made)
            .env("UBSAN_OPTIONS", "halt_on_error=1"),
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "all of it"
    );
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.is_empty(), "the library prints nothing: {said}");

    for (name, at_least) in [("event", 3), ("result", 1), ("report", 22), ("pipeline", 1)] {
        let found = lines(&made, name);
        assert!(found.len() >= at_least, "{name}: {}", found.len());
        found
            .iter()
            .for_each(|value| schema::assert_valid(name, value));
    }
    // These have no schema; that they are JSON is what `lines` finds.
    for name in ["plan", "info"] {
        assert!(lines(&made, name)[0].is_object(), "{name}");
    }
}

/// A copy of a LAZ file with a good header and points that cannot be decoded.
fn damaged(dir: &Path, laz: &Path) -> PathBuf {
    let mut bytes = fs::read(laz).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle - 2000..middle + 2000].fill(0xff);
    let path = dir.join("damaged.laz");
    fs::write(&path, bytes).unwrap();
    path
}

/// Python, which the binding of the documents needs from 3.8 on. On Windows `python3` can
/// be a stand-in that only offers to install it.
fn python() -> &'static str {
    let is_new_enough = |name: &&str| {
        let code = "import sys; sys.exit(sys.version_info < (3, 8))";
        let output = Command::new(name).args(["-c", code]).output();
        output.is_ok_and(|output| output.status.success())
    };
    let found = ["python3", "python"].into_iter().find(is_new_enough);
    found.expect("this test needs Python 3.8 or newer, as `python3` or `python` on the PATH")
}

/// The binding that `docs/c-interface.md` shows runs as it stands there.
#[test]
fn the_binding_of_the_documents_runs() {
    let dir = Dir::new("binding");
    let root = Path::new(CRATE).join("../..");
    let text = fs::read_to_string(root.join("docs/c-interface.md")).unwrap();
    let text = text.replace("\r\n", "\n");
    let (_, code) = text.split_once("```python\n").unwrap();
    let binding = dir.0.join("binding.py");
    fs::write(&binding, code.split_once("```").unwrap().0).unwrap();
    // One with other features does the same here.
    let library = &libraries()[0];
    let python = python();
    let run = |cloud: &Path| {
        let pipeline = dir.0.join("pipeline.json");
        let stages = serde_json::json!([
            {"algoname": "build_catalog", "files": [cloud]},
            {"algoname": "reader"},
            {"algoname": "info"},
            {"algoname": "summarise"},
        ]);
        let whole = serde_json::json!({"processing": {}, "pipeline": stages});
        fs::write(&pipeline, whole.to_string()).unwrap();
        let mut command = Command::new(python);
        command.arg(&binding).arg(library).arg(&pipeline);
        // On Windows Python writes to a pipe in the code page of the system.
        command.env("PYTHONIOENCODING", "utf-8");
        command.output().unwrap_or_else(|e| panic!("{python}: {e}"))
    };

    let output = run(&root.join("tests/data/synthetic/pdrf6/dataset.las"));
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success() && said.is_empty(), "{said}");
    let shown = String::from_utf8(output.stdout).unwrap();
    assert!(shown.contains("'kind': 'text'"), "{shown}");
    let result: Value = serde_json::from_str(shown.lines().last().unwrap()).unwrap();
    schema::assert_valid("result", &result);
    assert_eq!(result[0]["summary"]["npoints"], 3002);

    let output = run(&dir.0.join("no_such.las"));
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "it is an error");
    assert!(
        said.contains("RuntimeError: ") && said.contains("no_such.las"),
        "{said}"
    );
}

#[test]
fn a_program_in_c_uses_all_of_it() {
    run_the_program("plain", &[]);
}

/// Every use of memory that was freed or is not there, in the program and through what the
/// library calls of the system's, and every leak. What the library's own code reads and
/// writes is seen when it was built for the sanitizer too, which takes a nightly compiler:
/// the nightly workflow does it, and says so by a variable.
#[cfg(target_os = "linux")]
#[test]
fn the_address_sanitizer_finds_nothing() {
    if env::var_os("LASRUST_CAPI_IS_SANITIZED").is_some() {
        let library = fs::read(&libraries()[0]).unwrap();
        let name = b"__asan_report_load";
        let is_there = library.windows(name.len()).any(|bytes| bytes == name);
        assert!(is_there, "the library was not built for the sanitizer");
    }
    run_the_program(
        "sanitized",
        &["-fsanitize=address,undefined", "-fno-sanitize-recover=all"],
    );
}

/// The type of C for one of Rust.
fn of_c(rust: &str) -> &str {
    match rust {
        "()" => "void",
        "i32" => "int32_t",
        "u32" => "uint32_t",
        "u64" => "uint64_t",
        "usize" => "size_t",
        "*const c_char" => "const char*",
        "*const c_void" => "const void*",
        "*const *const c_char" => "const char*const*",
        "*mut *const c_char" => "const char**",
        "*const PipelineHandle" => "const lasrust_pipeline*",
        "*mut PipelineHandle" => "lasrust_pipeline*",
        "*const RunHandle" => "const lasrust_run*",
        "*mut RunHandle" => "lasrust_run*",
        other => panic!("a type that the header has no word for: {other}"),
    }
}

/// Each function with its type and those of its parameters.
type Functions = BTreeMap<String, Vec<String>>;

fn functions_of_rust(source: &str) -> Functions {
    let mut found = Functions::new();
    let parts: Vec<_> = source.split("#[unsafe(no_mangle)]").collect();
    for part in &parts[1..] {
        let head = part.split_once('{').unwrap().0;
        let head: String = head.split_whitespace().collect::<Vec<_>>().join(" ");
        let head = head
            .trim_start_matches("pub ")
            .trim_start_matches("unsafe ")
            .strip_prefix("extern \"C\" fn ")
            .unwrap_or_else(|| panic!("not a function for C: {head}"));
        let (name, rest) = head.split_once('(').unwrap();
        let (parameters, gives) = rest.rsplit_once(')').unwrap();
        let gives = gives.trim().strip_prefix("-> ").unwrap_or("()");
        let types = parameters
            .split(',')
            .filter(|p| !p.trim().is_empty())
            .map(|p| p.split_once(": ").unwrap().1.trim());
        let types = std::iter::once(gives)
            .chain(types)
            .map(|t| of_c(t).to_owned());
        assert!(found.insert(name.to_owned(), types.collect()).is_none());
    }
    found
}

/// The header without its comments and what is for the preprocessor.
fn functions_of_c(header: &str) -> Functions {
    let mut code = String::new();
    let mut rest = header;
    while let Some((before, after)) = rest.split_once("/*") {
        code += before;
        rest = after.split_once("*/").unwrap().1;
    }
    code += rest;
    let lines = code.lines().filter(|line| !line.starts_with('#'));
    let code = lines.collect::<Vec<_>>().join(" ");
    let mut found = Functions::new();
    for one in code.split(';').filter(|one| one.contains('(')) {
        let one = one.rsplit(['{', '}']).next().unwrap().trim();
        let (head, parameters) = one.strip_suffix(')').unwrap().split_once('(').unwrap();
        // The name is the last word, and what is before it the type.
        let split = |text: &str| {
            let text = text.trim();
            let at = text
                .rfind(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap()
                + 1;
            let kind = text[..at].split_whitespace().collect::<Vec<_>>().join(" ");
            (
                kind.replace(" *", "*").replace("* ", "*"),
                text[at..].to_owned(),
            )
        };
        let (gives, name) = split(head);
        let mut types = vec![gives];
        if parameters != "void" {
            types.extend(parameters.split(',').map(|p| split(p).0));
        }
        assert!(found.insert(name, types).is_none());
    }
    found
}

#[test]
fn the_header_has_the_functions_that_are_there() {
    let read = |path: &str| fs::read_to_string(Path::new(CRATE).join(path)).unwrap();
    let header = read("include/lasrust.h");
    let there = functions_of_rust(&read("src/ffi.rs"));
    assert!(there.len() > 20, "{there:?}");
    assert_eq!(functions_of_c(&header), there);

    let of_header: BTreeMap<_, _> = header
        .lines()
        .filter_map(|line| line.strip_prefix("#define LASRUST_")?.split_once(' '))
        .filter(|(name, _)| *name != "H")
        .map(|(name, value)| (name, value.trim_matches(['(', ')']).parse::<i32>().unwrap()))
        .collect();
    let of_rust = [
        ("RUNNING", lasrust_capi::LASRUST_RUNNING),
        ("COMPLETED", lasrust_capi::LASRUST_COMPLETED),
        ("INCOMPLETE", lasrust_capi::LASRUST_INCOMPLETE),
        ("REFUSED", lasrust_capi::LASRUST_REFUSED),
        ("FAILED", lasrust_capi::LASRUST_FAILED),
        ("STOPPED", lasrust_capi::LASRUST_STOPPED),
        ("QUIET", lasrust_capi::LASRUST_QUIET),
        ("EVENT", lasrust_capi::LASRUST_EVENT),
        ("ENDED", lasrust_capi::LASRUST_ENDED),
    ];
    assert_eq!(of_header, BTreeMap::from(of_rust));
}
