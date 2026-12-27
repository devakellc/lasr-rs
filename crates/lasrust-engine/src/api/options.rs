//! The options of a run (BN-1).

use std::ffi::OsString;
use std::num::NonZeroUsize;
use std::path::PathBuf;

use lasrust_algo::quote;
use serde_json::value::RawValue;
use serde_json::{Map, Value};

use super::InputError;
use crate::prepare::{MAX_IO_CONCURRENCY, MIN_MEMORY, RunOptions};

/// How to run a pipeline: the options of `lasrust run`. What is not set goes by the
/// pipeline and the machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Options {
    /// The threads that compute, 0 for all there are, instead of what the pipeline says.
    pub threads: Option<usize>,
    /// The memory budget in bytes, 1 MiB at least; 60 % of what is available without it.
    pub memory: Option<u64>,
    /// The most requests to servers in flight, 1 to 1024; 64 without it.
    pub io_concurrency: Option<usize>,
    /// The directory of scratch files, instead of beside the outputs.
    pub temp_dir: Option<PathBuf>,
    /// Leave out tiles, nodes and hierarchy pages of EPT and COPC that are missing.
    pub allow_missing: bool,
    /// Go on after a chunk that failed.
    pub keep_going: bool,
    /// Keep incomplete outputs after a failure.
    pub keep_partial: bool,
    /// A file for the report, which the [`Outcome`](super::Outcome) gives in any case.
    pub report: Option<PathBuf>,
    /// A file for the result, likewise.
    pub result: Option<PathBuf>,
    /// The file that says which chunks are done, instead of what the pipeline says: a run
    /// that is stopped goes on with it.
    pub checkpoint: Option<PathBuf>,
    /// Go on with the checkpoint of a run that was stopped.
    pub resume: bool,
}

/// The keys of the options as JSON, the long names of the command line.
const KEYS: [&str; 11] = [
    "threads",
    "memory",
    "io-concurrency",
    "temp-dir",
    "allow-missing",
    "keep-going",
    "keep-partial",
    "report",
    "result",
    "checkpoint",
    "resume",
];

/// The options of the command line that are of the program and not of a run.
const OF_THE_PROGRAM: [(&str, &str); 3] = [
    (
        "progress",
        "a run always gives its progress as events, and the caller shows them or not",
    ),
    ("no-progress", "the caller shows the events or not"),
    ("json", "the outcome gives the plan in both forms"),
];

impl Options {
    /// Reads the options from a JSON object, whose keys are the long names of the
    /// options of `lasrust run`: `{"threads": 8, "memory": "16G", "keep-going": true}`.
    /// `memory` is a number of bytes or a text as on the command line; `null` is as if
    /// the key were not there. `docs/schemas/options.schema.json` describes it.
    ///
    /// # Errors
    ///
    /// A text that is no such object, a key that there is not or that is given twice, and
    /// a value that its key cannot have. The message names the key and never repeats the value.
    pub fn from_json(text: &str) -> Result<Self, InputError> {
        const WHAT: &str = "cannot read the options";
        let value: Value =
            serde_json::from_str(text).map_err(|error| InputError::syntax(WHAT, &error))?;
        let Value::Object(members) = value else {
            return Err(InputError::new(format!("{WHAT}: they are no JSON object")));
        };
        let mut keys = keys(text);
        keys.sort_unstable();
        // One that is given twice has no value that is meant, as on the command line.
        if let Some(twice) = keys.windows(2).find(|two| two[0] == two[1]) {
            let error = match KEYS.contains(&twice[0].as_str()) {
                true => format!("the option `{}` is given twice", twice[0]),
                false => unknown(&twice[0]),
            };
            return Err(InputError::new(error));
        }
        let options = Self::of(&members).map_err(InputError::new)?;
        options.checked().map_err(InputError::new)?;
        Ok(options)
    }

    fn of(members: &Map<String, Value>) -> Result<Self, String> {
        let mut options = Self::default();
        for (key, value) in members {
            if !KEYS.contains(&key.as_str()) {
                return Err(unknown(key));
            }
            if value.is_null() {
                continue;
            }
            let must = |what: &str| format!("the option `{key}` must be {what}");
            let is_flag = match key.as_str() {
                "allow-missing" => Some(&mut options.allow_missing),
                "keep-going" => Some(&mut options.keep_going),
                "keep-partial" => Some(&mut options.keep_partial),
                "resume" => Some(&mut options.resume),
                _ => None,
            };
            if let Some(flag) = is_flag {
                *flag = value.as_bool().ok_or_else(|| must("true or false"))?;
                continue;
            }
            let is_count = matches!(key.as_str(), "threads" | "io-concurrency");
            let text = match value {
                Value::Number(n) if is_count || key == "memory" => n.to_string(),
                Value::String(text) if !is_count => text.clone(),
                // Nothing that an option can be.
                _ => String::new(),
            };
            options.set(key, text.into()).map_err(|what| must(&what))?;
        }
        Ok(options)
    }

    /// Sets an option that has a value, by its key and as the command line has it. The
    /// error says what the value must be.
    pub(crate) fn set(&mut self, key: &str, value: OsString) -> Result<(), String> {
        let count = || {
            let number = number(value.to_str()?)?;
            usize::try_from(number).ok()
        };
        match key {
            "threads" => {
                let what = "a number of threads, 0 for every one there is";
                self.threads = Some(count().ok_or(what)?);
            }
            "memory" => {
                let bytes = value.to_str().and_then(size);
                self.memory = Some(bytes.filter(|&b| b >= MIN_MEMORY).ok_or(MEMORY)?);
            }
            "io-concurrency" => {
                let requests = count().filter(|n| (1..=MAX_IO_CONCURRENCY).contains(n));
                self.io_concurrency = Some(requests.ok_or_else(self::requests)?);
            }
            _ if value.is_empty() && key == "temp-dir" => {
                return Err("the name of a directory".into());
            }
            _ if value.is_empty() => return Err("the name of a file".into()),
            "temp-dir" => self.temp_dir = Some(value.into()),
            "report" => self.report = Some(value.into()),
            "checkpoint" => self.checkpoint = Some(value.into()),
            _ => self.result = Some(value.into()),
        }
        Ok(())
    }

    /// The options as the engine takes them, or which of them cannot be.
    pub(super) fn checked(&self) -> Result<RunOptions, String> {
        let wrong = |key: &str, what: &str| format!("the option `{key}` must be {what}");
        if self.memory.is_some_and(|bytes| bytes < MIN_MEMORY) {
            return Err(wrong("memory", MEMORY));
        }
        let io_concurrency = match self.io_concurrency {
            None => None,
            Some(n) => match NonZeroUsize::new(n).filter(|n| n.get() <= MAX_IO_CONCURRENCY) {
                None => return Err(wrong("io-concurrency", &requests())),
                some => some,
            },
        };
        Ok(RunOptions {
            threads: self.threads,
            memory: self.memory,
            io_concurrency,
            temp_dir: self.temp_dir.clone(),
            allow_missing: self.allow_missing,
            keep_going: self.keep_going,
            keep_partial: self.keep_partial,
            report: self.report.clone(),
            result: self.result.clone(),
            checkpoint: self.checkpoint.clone(),
            resume: self.resume,
            // The caller shows it.
            progress: Some(false),
        })
    }
}

/// The keys of an object, in a text that holds one, each as often as it is given.
fn keys(text: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut left = text.trim_ascii_start();
    // After the `{`, and then after each `,`.
    while let Some(member) = left.get(1..) {
        let mut key = serde_json::Deserializer::from_str(member).into_iter::<String>();
        let Some(Ok(name)) = key.next() else {
            break;
        };
        let value = member[key.byte_offset()..].trim_ascii_start();
        let value = value.strip_prefix(':').unwrap_or_default();
        let mut whole = serde_json::Deserializer::from_str(value).into_iter::<&RawValue>();
        if !matches!(whole.next(), Some(Ok(_))) {
            break;
        }
        keys.push(name);
        left = value[whole.byte_offset()..].trim_ascii_start();
    }
    keys
}

const MEMORY: &str = "a whole number with a suffix, `K`, `M`, `G` or `T`, or a number of bytes, \
                      and `1M` at least";

fn requests() -> String {
    format!("a number of requests from 1 to {MAX_IO_CONCURRENCY}")
}

fn unknown(key: &str) -> String {
    if let Some((_, why)) = OF_THE_PROGRAM.iter().find(|(name, _)| *name == key) {
        return format!("`{key}` is an option of the program `lasrust` and not of a run: {why}");
    }
    // One that is short enough can be meant for another, and no secret.
    let near = KEYS.iter().map(|name| (distance(key, name), name)).min();
    let near = near.filter(|&(far, name)| far <= 2 && far < name.len() / 2);
    let near = near.map(|(_, name)| format!("; `{name}` may be meant"));
    format!(
        "there is no option '{}'{}",
        quote(key),
        near.unwrap_or_default()
    )
}

/// How many letters are to be changed, added or taken away to make one word the other.
fn distance(a: &str, b: &str) -> usize {
    // No key is as long, and a text of many megabytes is not worth the time.
    if a.len() > 40 {
        return usize::MAX;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.bytes().enumerate() {
        let mut before = std::mem::replace(&mut row[0], i + 1);
        for (j, y) in b.bytes().enumerate() {
            let changed = before + usize::from(x != y);
            before = row[j + 1];
            row[j + 1] = changed.min(before + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

/// A number of digits alone.
fn number(text: &str) -> Option<u64> {
    let is_number = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    is_number.then(|| text.parse().ok()).flatten()
}

/// A size in bytes, with a suffix of a power of 1024.
fn size(text: &str) -> Option<u64> {
    let powers = [('K', 10), ('M', 20), ('G', 30), ('T', 40)];
    let found = powers
        .iter()
        .find_map(|&(suffix, power)| Some((text.strip_suffix(suffix)?, 1u64 << power)));
    let (digits, unit) = found.unwrap_or((text, 1));
    number(digits)?.checked_mul(unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<Options, String> {
        Options::from_json(text).map_err(|error| error.to_string())
    }

    #[test]
    fn sizes() {
        for (text, bytes) in [
            ("16G", Some(16 << 30)),
            ("1M", Some(1 << 20)),
            ("3K", Some(3072)),
            ("2T", Some(2 << 40)),
            ("1048576", Some(1 << 20)),
            ("16777215T", Some(16_777_215 << 40)),
            ("16777216T", None),
            ("99999999999999999999", None),
            ("", None),
            ("G", None),
            ("1.5G", None),
            ("-1G", None),
            ("+1G", None),
            ("1 G", None),
            ("1g", None),
            ("1GB", None),
            ("1GK", None),
            ("\u{0661}G", None),
        ] {
            assert_eq!(size(text), bytes, "{text}");
        }
    }

    #[test]
    fn every_option_by_its_key() {
        let all = r#"{"threads": 0, "memory": "2G", "io-concurrency": 3, "temp-dir": "t",
            "allow-missing": true, "keep-going": true, "keep-partial": true,
            "report": "r.json", "result": "o.json", "checkpoint": "c", "resume": true}"#;
        let expected = Options {
            threads: Some(0),
            memory: Some(2 << 30),
            io_concurrency: Some(3),
            temp_dir: Some("t".into()),
            allow_missing: true,
            keep_going: true,
            keep_partial: true,
            report: Some("r.json".into()),
            result: Some("o.json".into()),
            checkpoint: Some("c".into()),
            resume: true,
        };
        assert_eq!(read(all), Ok(expected));
        let bytes = Options {
            memory: Some(1 << 20),
            ..Options::default()
        };
        assert_eq!(read(r#"{"memory": 1048576}"#), Ok(bytes));
        assert_eq!(read("{}"), Ok(Options::default()));
        for key in KEYS {
            assert_eq!(
                read(&format!(r#"{{"{key}": null}}"#)),
                Ok(Options::default())
            );
            // No key takes this, and no message repeats it.
            let error = read(&format!(r#"{{"{key}": ["secret"]}}"#)).unwrap_err();
            assert!(
                error.starts_with(&format!("the option `{key}` must be ")),
                "{error}"
            );
            assert!(!error.contains("secret"), "{error}");
        }
    }

    #[test]
    fn what_is_wrong() {
        for (text, part) in [
            (r#"{"memory": 5}"#, "`memory` must be"),
            (r#"{"memory": "secret"}"#, "`memory` must be"),
            (r#"{"memory": -1}"#, "`memory` must be"),
            (r#"{"io-concurrency": 0}"#, "from 1 to 1024"),
            (r#"{"io-concurrency": 1025}"#, "from 1 to 1024"),
            (r#"{"threads": 1.5}"#, "`threads` must be"),
            (r#"{"temp-dir": ""}"#, "the name of a directory"),
            (
                r#"{"keep_going": true}"#,
                "no option 'keep_going'; `keep-going` may be meant",
            ),
            (r#"{"thread": 1}"#, "`threads` may be meant"),
            (
                r#"{"progress": true}"#,
                "an option of the program `lasrust` and not of a run",
            ),
            (
                r#" { "threads" : 1 , "memory":{"a":[1,"}"]}, "thr\u0065ads":null } "#,
                "the option `threads` is given twice",
            ),
            (r#"{"a": 1, "a": 2}"#, "no option 'a'"),
            ("[]", "no JSON object"),
        ] {
            let error = read(text).unwrap_err();
            assert!(error.contains(part) && !error.contains("secret"), "{error}");
        }
        assert!(!read(r#"{"ncores": 1}"#).unwrap_err().contains("meant"));
        let error = Options::from_json("{\n  \"threads\": }").unwrap_err();
        assert_eq!(
            (error.line(), error.column(), error.stage()),
            (Some(2), Some(14), None)
        );
    }

    #[test]
    fn distances() {
        for (a, b, far) in [("", "abc", 3), ("abc", "abc", 0), ("kitten", "sitting", 3)] {
            assert_eq!(distance(a, b), far);
        }
    }
}
