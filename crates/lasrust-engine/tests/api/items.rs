//! The list of the public items of `lasrust_engine::api`, `api.txt` of the crate, which goes
//! by its sources: what a version takes away or changes there breaks the programs that use
//! it (BN-9). `LASRUST_UPDATE_API=1` writes it anew.

use std::fmt::Write;
use std::path::Path;

/// The public items of a source that `rustfmt` wrote, each on one line and with the item
/// that it is in.
fn items(source: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut within = String::new();
    let mut attributes = String::new();
    let mut lines = source.lines().peekable();
    while let Some(line) = lines.next() {
        let indent = line.len() - line.trim_start().len();
        let text = line.trim();
        if line == "#[cfg(test)]" {
            break;
        }
        if text == "#[non_exhaustive]" || text.starts_with("#[derive(") {
            attributes.push_str(text);
            attributes.push(' ');
            continue;
        }
        if text.starts_with("#[") || text.starts_with("//") || text.is_empty() {
            continue;
        }
        let of_trait = text.starts_with("impl") && text.contains(" for ");
        if indent == 0 && text != "}" {
            within.clear();
            if text.ends_with('{') && !text.starts_with("use ") && !text.starts_with("pub use ") {
                within = text.trim_end_matches('{').trim().to_owned();
            }
        }
        let is_variant = indent == 4
            && within.starts_with("pub enum ")
            && text.starts_with(|c: char| c.is_ascii_uppercase());
        if !(text.starts_with("pub ") || indent == 0 && of_trait || is_variant) {
            attributes.clear();
            continue;
        }
        let mut item = text.to_owned();
        // Up to the body, or to the end of what has none.
        let ends = |item: &str| {
            item.ends_with(['{', ';', '}']) || (item.ends_with(',') && !item.ends_with("(,"))
        };
        let is_open = |item: &str| item.matches('(').count() > item.matches(')').count();
        while !ends(&item) || is_open(&item) {
            let Some(next) = lines.next() else { break };
            if !item.ends_with('(') {
                item.push(' ');
            }
            item.push_str(next.trim());
        }
        if text.starts_with("pub use ") && item.ends_with('{') {
            for next in lines.by_ref() {
                write!(item, " {}", next.trim()).unwrap();
                if next.ends_with("};") {
                    break;
                }
            }
        }
        let item = item
            .trim_end_matches(['{', ',', ';'])
            .trim()
            .replace(", )", ")")
            .replace("( ", "(");
        let owner = if indent > 0 {
            format!("{within}: ")
        } else {
            String::new()
        };
        found.push(format!("{owner}{attributes}{item}"));
        attributes.clear();
    }
    found
}

#[test]
fn the_public_items_are_those_of_the_list() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut list = String::from(
        "The public items of lasrust_engine::api (BN-9), as tests/api/items.rs finds them. What\n\
         is taken away from here, or changes, breaks a program that uses it.\n",
    );
    for file in ["mod", "info", "options", "pipeline", "points", "run"] {
        let source = std::fs::read_to_string(root.join(format!("src/api/{file}.rs"))).unwrap();
        writeln!(list, "\n{file}.rs").unwrap();
        for item in items(&source) {
            writeln!(list, "  {item}").unwrap();
        }
    }
    let path = root.join("api.txt");
    if std::env::var_os("LASRUST_UPDATE_API").is_some() {
        std::fs::write(&path, &list).unwrap();
    }
    let listed = std::fs::read_to_string(&path).unwrap().replace('\r', "");
    for (listed, found) in listed.lines().zip(list.lines()) {
        assert_eq!(
            listed, found,
            "run this with LASRUST_UPDATE_API=1 if it is meant"
        );
    }
    assert_eq!(listed.lines().count(), list.lines().count());
    // Every file of the module is looked at, but the one that has nothing public.
    let mut files: Vec<_> = std::fs::read_dir(root.join("src/api")).unwrap().collect();
    files.retain(|f| f.as_ref().unwrap().file_name() != "work.rs");
    assert_eq!(files.len(), 6);
    let work = std::fs::read_to_string(root.join("src/api/work.rs")).unwrap();
    assert!(!work.lines().any(|line| line.trim().starts_with("pub ")));
}

#[test]
fn items_of_a_source() {
    let source = "\
use a::{
    B,
};
pub use c::{D, E};
/// Text.
#[derive(Debug)]
#[non_exhaustive]
pub enum A {
    /// Text.
    One,
    Two(u8),
}
pub struct S {
    pub a: u8,
    b: u8,
}
impl S {
    pub fn long(
        a: u8,
        b: u8,
    ) -> u8 {
        let c = One;
    }
    fn hidden() {}
    pub(crate) fn inside() {}
}
impl Drop for S {
    fn drop(&mut self) {}
}
pub const N: u8 = 1;
#[cfg(test)]
pub fn test() {}
";
    let expected = [
        "pub use c::{D, E}",
        "#[derive(Debug)] #[non_exhaustive] pub enum A",
        "pub enum A: One",
        "pub enum A: Two(u8)",
        "pub struct S",
        "pub struct S: pub a: u8",
        "impl S: pub fn long(a: u8, b: u8) -> u8",
        "impl Drop for S",
        "pub const N: u8 = 1",
    ];
    assert_eq!(items(source), expected);
}
