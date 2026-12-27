//! The licenses of the program and of the third-party code in it, which `lasrust
//! version --licenses` prints (CL-3, D13).
//!
//! `licenses/notices.txt` has the crates of every binary that lasrust is built as,
//! each with the binaries that hold it; `tools/licenses/notices.py` makes it and
//! describes its format, and continuous integration checks that it is not stale.

use std::collections::BTreeSet;
use std::env::consts::{ARCH, OS};

const NOTICES: &str = include_str!("../licenses/notices.txt");
/// What was translated from other projects, with their licenses.
const TRANSLATED: &str = include_str!("../../../THIRD_PARTY.md");
const LINE: &str =
    "================================================================================\n";

/// A crate, as its lines give it.
#[derive(Default)]
struct Held<'a> {
    name: &'a str,
    license: &'a str,
    source: &'a str,
    on: &'a str,
    texts: Vec<&'a str>,
}

/// The crates and the numbered texts of the file.
fn read() -> (Vec<Held<'static>>, Vec<(&'static str, &'static str)>) {
    let (mut crates, mut texts) = (Vec::new(), Vec::new());
    // Every entry starts with `@` at the start of a line, and no other line does.
    for entry in NOTICES.trim_start_matches('@').split("\n@") {
        let (head, rest) = entry.split_once('\n').unwrap_or((entry, ""));
        if let Some(number) = head.strip_prefix("text ") {
            texts.push((number, rest));
        } else if let Some(name) = head.strip_prefix("crate ") {
            let value = |key: &str| {
                let of_key = |line: &'static str| line.strip_prefix(key)?.strip_prefix(' ');
                rest.lines().find_map(of_key).unwrap_or_default()
            };
            crates.push(Held {
                name,
                license: value("license"),
                source: value("source"),
                on: value("on"),
                texts: value("texts").split(' ').collect(),
            });
        }
    }
    (crates, texts)
}

/// The crates that the binary of this name holds, `linux-x86_64+remote`; all of them
/// for one that the file does not know, which is built for another platform.
fn held_by<'a>(crates: Vec<Held<'a>>, binary: &str) -> Vec<Held<'a>> {
    let holds = |held: &Held<'_>| held.on.split(' ').any(|on| on == binary);
    let known = crates.iter().any(holds) || crates.iter().all(|held| held.on == "all");
    crates
        .into_iter()
        .filter(|held| !known || held.on == "all" || holds(held))
        .collect()
}

/// The licenses of this program and of everything in it.
pub fn text() -> String {
    let remote = if lasrust_engine::api::REMOTE {
        "+remote"
    } else {
        ""
    };
    text_of(&format!("{OS}-{ARCH}{remote}"))
}

fn text_of(binary: &str) -> String {
    let (crates, texts) = read();
    let crates = held_by(crates, binary);
    let mut out = format!(
        "lasrust {} is free software under the GNU General Public License, version 3,\n\
         without any warranty. The source code of this version and the text of the\n\
         license are at\n\
         {}/tree/v{}\n\n\
         It holds the crates below, each under its own license, and the standard\n\
         library of Rust, which is under MIT or Apache-2.0 at your choice, with parts\n\
         under other licenses that https://www.rust-lang.org/policies/licenses names.\n\
         Parts of it were translated from lasR, LASlib, LASzip and laz, as the table at\n\
         the end says.\n\n",
        lasrust_engine::api::VERSION,
        env!("CARGO_PKG_REPOSITORY"),
        lasrust_engine::api::VERSION,
    );
    for held in &crates {
        out += &format!("{}: {}\n    {}\n", held.name, held.license, held.source);
        out += &format!("    text {}\n", held.texts.join(", "));
    }
    let wanted: BTreeSet<&str> = crates
        .iter()
        .flat_map(|c| c.texts.iter().copied())
        .collect();
    for (number, text) in texts.iter().filter(|(number, _)| wanted.contains(number)) {
        out += &format!("\n{LINE}Text {number}\n{LINE}\n{}\n", text.trim_end());
    }
    out += &format!("\n{LINE}{LINE}\n{}", TRANSLATED.replace('\r', ""));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names of the binaries of QR-9, by the file.
    fn binaries() -> BTreeSet<&'static str> {
        let (crates, _) = read();
        let named = crates.iter().filter(|held| held.on != "all");
        named.flat_map(|held| held.on.split(' ')).collect()
    }

    #[test]
    fn every_crate_has_its_license_and_a_text() {
        let (crates, texts) = read();
        assert!(crates.len() > 20 && texts.len() > 10);
        for held in &crates {
            assert!(
                !held.license.is_empty() && !held.on.is_empty(),
                "{}",
                held.name
            );
            assert!(held.source.starts_with("https://"), "{}", held.name);
            for number in &held.texts {
                let found = texts.iter().find(|(n, _)| n == number);
                assert!(found.is_some_and(|(_, text)| text.len() > 100), "{number}");
            }
        }
    }

    /// The certificates come with the feature `remote`, and their text with them (D13).
    #[test]
    fn a_binary_says_what_it_holds() {
        const DATA: &str = "Community Data License Agreement - Permissive - Version 2.0";
        let own = format!("{OS}-{ARCH}");
        for binary in ["linux-x86_64", "windows-x86_64", "macos-aarch64", &own] {
            let (alone, remote) = (text_of(binary), text_of(&format!("{binary}+remote")));
            assert!(remote.contains("\nwebpki-root-certs ") && remote.contains(DATA));
            // One that is built for another platform names everything.
            if binaries().contains(format!("{binary}+remote").as_str()) {
                assert!(!alone.contains("\nwebpki-root-certs ") && !alone.contains(DATA));
                let windows = binary.starts_with("windows");
                assert_eq!(alone.contains("\nwindows-sys "), windows, "{binary}");
            }
            for text in [&alone, &remote] {
                assert!(text.contains("\nserde_json ") && text.contains("lasrust"));
                assert!(text.contains("LGPL-2.1") && !text.contains('\r'));
            }
        }
        assert_eq!(text_of("plan9-mips"), text_of("plan9-mips+remote"));
        assert_eq!(text().contains("\nureq "), lasrust_engine::api::REMOTE);
    }
}
