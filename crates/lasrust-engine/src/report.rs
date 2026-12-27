//! The report of a run (EN-49), as JSON.
//!
//! It holds no query string and no credential (IO-4): it takes locations as
//! [`Location`], which prints neither, and cuts them from the URLs in the texts
//! of errors, whose authors leave them out already. Every list is bounded, and
//! says how much it leaves out.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::time::Duration;

use lasrust_io::copc::MissingPages;
use lasrust_io::ept::{EptUnit, SkippedUnits};
use lasrust_io::{Counts, HostCounts, IoCounts, Location};
use serde_json::{Value, json};

use crate::VERSION;
use crate::pipeline::StageName;
use crate::platform::Signal;
use crate::printable::printable_json;

/// The most entries of each list of a report; of units left out, the most pages
/// and the most tiles (D147, D160).
pub const MAX_LISTED: usize = 1000;

/// The number of the form of the report (BN-8). It goes up when a key is taken away or
/// changes its type or its meaning, not with a new one: see `docs/results.md`.
pub const FORMAT: u32 = 1;

/// Says how many of the `told` things of a kind, such as `warnings`, were not printed,
/// when there are more than [`MAX_LISTED`].
pub fn not_printed(told: u64, what: &str) -> Option<String> {
    let others = told.saturating_sub(MAX_LISTED as u64);
    (others > 0).then(|| format!("{others} more {what} are not printed"))
}

/// How a run ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Outcome {
    /// It went through all chunks; some may have failed (`--keep-going`), which
    /// the report says.
    #[default]
    Completed,
    /// An error ended it, with this message.
    Failed(String),
    /// It was interrupted (EN-45): by this signal, or by the program that has the run.
    Interrupted(Option<Signal>),
}

/// What a stage did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageReport {
    /// The stage.
    pub stage: StageName,
    /// The time it took, summed over the chunks.
    pub time: Duration,
    /// The points it was given, those of the buffers included.
    pub points_in: u64,
    /// Those it passed on.
    pub points_out: u64,
}

/// The amount of data of a run: what the plan expected (EN-13), or what was
/// measured. `None` is not known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Volume {
    /// The points decoded.
    pub points_decoded: Option<u64>,
    /// Those of them in a chunk or its buffer.
    pub points_kept: Option<u64>,
    /// The bytes read, from disks and the network.
    pub bytes: Option<u64>,
    /// The largest memory that a chunk takes, in bytes.
    pub chunk_memory: Option<u64>,
}

/// The first entries of a list, by their keys whatever the order they come in,
/// so that the threads do not change the report, and the number of the others.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Listed<K, T> {
    named: BTreeMap<K, T>,
    others: u64,
}

impl<K, T> Default for Listed<K, T> {
    fn default() -> Self {
        Self {
            named: BTreeMap::new(),
            others: 0,
        }
    }
}

impl<K: Ord, T> Listed<K, T> {
    fn push(&mut self, key: K, entry: T) {
        self.named.insert(key, entry);
        if self.named.len() > MAX_LISTED {
            self.named.pop_last();
            self.others += 1;
        }
    }

    /// With the entries as JSON, under `listed`, and the number of the others.
    fn json(&self, entry: impl Fn(&K, &T) -> Value) -> Value {
        let listed: Vec<Value> = self.named.iter().map(|(k, t)| entry(k, t)).collect();
        json!({ "listed": listed, "others": self.others })
    }
}

/// A chunk that failed (EN-44).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Failed {
    name: String,
    error: String,
    files: Vec<String>,
}

/// A unit that was left out (IO-17).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Unit {
    location: String,
    key: String,
    points: Option<u64>,
    reason: String,
}

/// The points of a source outside its declared box (DM-24).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Strays {
    location: String,
    points: u64,
    without_owner: u64,
}

/// The report of a run (EN-49). The engine fills it as the run goes on, and
/// after its end; [`to_json`](Self::to_json) writes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunReport {
    /// How it ended.
    pub outcome: Outcome,
    /// The time it took.
    pub time: Duration,
    /// The threads of the pool.
    pub threads: usize,
    /// The memory budget in bytes (EN-22).
    pub memory_budget: u64,
    /// The most memory that the process held, in bytes (EN-28); `None` when the
    /// system does not say.
    pub peak_memory: Option<u64>,
    /// The number of chunks.
    pub chunks: usize,
    /// Those of them that an earlier run had done (EN-51).
    pub chunks_done_before: usize,
    /// Whether the stages ran in streaming mode (EN-16).
    pub is_streaming: bool,
    /// The buffer of the run (EN-15).
    pub buffer: f64,
    /// That of the pieces of files that are run alone, of points of their own file;
    /// `None` where no such file was split (D452).
    pub buffer_of_pieces: Option<f64>,
    /// What the plan expected.
    pub estimated: Volume,
    /// The side of the squares that chunks were split into for what their cells take
    /// (EN-12).
    pub squares: Option<f64>,
    /// What was measured.
    pub measured: Volume,
    /// The time that the engine waited for the disk to have what the stages wrote, which
    /// is in that of no stage; that of chunks side by side added up.
    pub syncing: Duration,
    /// The stages, in pipeline order.
    pub stages: Vec<StageReport>,
    /// The I/O counters (IO-13).
    pub io: IoCounts,
    failed: Listed<usize, Failed>,
    pages: Listed<u64, Unit>,
    tiles: Listed<u64, Unit>,
    /// The points of the tiles that are counted and not listed.
    other_tile_points: u64,
    strays: Listed<usize, Strays>,
    stray_points: u64,
    stray_points_without_owner: u64,
    warnings: Listed<u64, String>,
    kept: Listed<u64, String>,
    new: Listed<u64, String>,
}

impl RunReport {
    /// Adds a chunk that failed (EN-44), with the names of the files that it had
    /// committed before.
    pub fn failed_chunk(
        &mut self,
        index: usize,
        name: &str,
        error: &dyn Display,
        files: &[String],
    ) {
        let failed = Failed {
            name: name.to_owned(),
            error: without_secrets(&error.to_string()),
            files: files.to_vec(),
        };
        self.failed.push(index, failed);
    }

    /// How many chunks failed.
    pub fn failed_chunks(&self) -> u64 {
        self.failed.named.len() as u64 + self.failed.others
    }

    /// Adds the units of an EPT dataset that were left out, once for each
    /// dataset, in the order of the catalog.
    pub fn skipped_units(&mut self, skipped: &SkippedUnits) {
        for unit in &skipped.named {
            let of_kind = match unit.unit {
                EptUnit::Page => &mut self.pages,
                EptUnit::Tile => &mut self.tiles,
            };
            if of_kind.named.len() == MAX_LISTED && unit.unit == EptUnit::Tile {
                let points = unit.points.unwrap_or(0);
                self.other_tile_points = self.other_tile_points.saturating_add(points);
            }
            of_kind.push(
                of_kind.named.len() as u64 + of_kind.others,
                Unit {
                    location: unit.location.to_string(),
                    key: unit.key.to_string(),
                    points: unit.points,
                    reason: without_secrets(&unit.reason),
                },
            );
        }
        self.pages.others += skipped.other_pages;
        self.tiles.others += skipped.other_tiles;
        self.other_tile_points = (self.other_tile_points).saturating_add(skipped.other_tile_points);
    }

    /// Adds the pages of the hierarchy of a COPC file that were left out, once
    /// for each file, in the order of the catalog.
    pub fn missing_pages(&mut self, file: &Location, missing: &MissingPages) {
        for page in &missing.named {
            self.pages.push(
                self.pages.named.len() as u64 + self.pages.others,
                Unit {
                    location: file.to_string(),
                    key: page.key.to_string(),
                    points: None,
                    reason: without_secrets(&page.error.to_string()),
                },
            );
        }
        self.pages.others += missing.others;
    }

    /// Adds the points of a source outside its declared box, and those of them
    /// that no chunk owns (DM-24): once for each source, with its index in the
    /// catalog. A source without any is not listed.
    pub fn outside_bounds(
        &mut self,
        index: usize,
        source: &Location,
        points: u64,
        without_owner: u64,
    ) {
        if points == 0 {
            return;
        }
        self.stray_points = self.stray_points.saturating_add(points);
        self.stray_points_without_owner =
            (self.stray_points_without_owner).saturating_add(without_owner);
        self.strays.push(
            index,
            Strays {
                location: source.to_string(),
                points,
                without_owner,
            },
        );
    }

    /// Adds a warning of the run, in the order they were given.
    pub fn warning(&mut self, warning: &dyn Display) {
        let number = self.warnings.named.len() as u64 + self.warnings.others;
        let text = without_secrets(&warning.to_string());
        self.warnings.push(number, text);
    }

    /// Adds an incomplete output that was kept
    /// ([`Leftovers::kept`](crate::output::Leftovers::kept)).
    pub fn partial_file(&mut self, file: &std::path::Path) {
        let number = self.kept.named.len() as u64 + self.kept.others;
        self.kept.push(number, file.to_string_lossy().into_owned());
    }

    /// Adds an output that has its name, and is whole, of a run that failed or was
    /// interrupted: those of chunks first, in the order of these.
    pub fn new_file(&mut self, name: &str) {
        let number = self.new.named.len() as u64 + self.new.others;
        self.new.push(number, name.to_owned());
    }

    /// Counts more outputs of that kind, which are not named.
    pub fn other_new_files(&mut self, count: usize) {
        self.new.others += count as u64;
    }

    /// The report as JSON, with a line end at its end. A number that is not
    /// known is `null`, times are in seconds and sizes in bytes.
    pub fn to_json(&self) -> String {
        let (outcome, error) = match &self.outcome {
            Outcome::Completed if self.failed_chunks() > 0 => ("incomplete", None),
            Outcome::Completed => ("completed", None),
            Outcome::Failed(error) => ("failed", Some(without_secrets(error))),
            Outcome::Interrupted(_) => ("interrupted", None),
        };
        let signal = match &self.outcome {
            Outcome::Interrupted(signal) => signal.map(Signal::name),
            _ => None,
        };
        let stage = |stage: &StageReport| {
            json!({
                "number": stage.stage.number,
                "stage": stage.stage.algoname,
                "seconds": stage.time.as_secs_f64(),
                "points_in": stage.points_in,
                "points_out": stage.points_out,
            })
        };
        let volume = |volume: &Volume| {
            json!({
                "points_decoded": volume.points_decoded,
                "points_kept": volume.points_kept,
                "bytes": volume.bytes,
                "chunk_memory": volume.chunk_memory,
            })
        };
        let unit = |_: &u64, unit: &Unit| {
            json!({
                "location": unit.location,
                "key": unit.key,
                "points": unit.points,
                "reason": unit.reason,
            })
        };
        let mut tiles = self.tiles.json(unit);
        tiles["other_points"] = self.other_tile_points.into();
        let mut strays = self.strays.json(|_, source| {
            json!({
                "location": source.location,
                "points": source.points,
                "without_owner": source.without_owner,
            })
        });
        strays["points"] = self.stray_points.into();
        strays["without_owner"] = self.stray_points_without_owner.into();
        let text = |_: &u64, text: &String| text.as_str().into();
        let hosts = self.io.hosts.iter().take(MAX_LISTED);
        let hosts: serde_json::Map<String, Value> = hosts
            .map(|(name, host)| (name.clone(), counts(host)))
            .collect();
        let report = json!({
            "format": FORMAT,
            "lasrust": VERSION,
            "outcome": outcome,
            "error": error,
            "signal": signal,
            "seconds": self.time.as_secs_f64(),
            "seconds_syncing": self.syncing.as_secs_f64(),
            "threads": self.threads,
            "memory": { "budget": self.memory_budget, "peak": self.peak_memory },
            "plan": {
                "chunks": self.chunks,
                "chunks_done_before": self.chunks_done_before,
                "streaming": self.is_streaming,
                "buffer": self.buffer,
                "buffer_of_pieces": self.buffer_of_pieces,
                "estimated": volume(&self.estimated),
                "squares": self.squares,
                "measured": volume(&self.measured),
            },
            "stages": self.stages.iter().map(stage).collect::<Vec<_>>(),
            "io": {
                "total": counts(&self.io.total),
                "hosts": hosts,
                "other_hosts": self.io.hosts.len().saturating_sub(MAX_LISTED),
            },
            "failed_chunks": self.failed.json(|index, failed| {
                let Failed { name, error, files } = failed;
                json!({ "index": index, "name": name, "error": error, "files": files })
            }),
            "skipped_units": { "pages": self.pages.json(unit), "tiles": tiles },
            "outside_bounds": strays,
            "warnings": self.warnings.json(text),
            "partial_files": self.kept.json(text),
            "new_files": self.new.json(text),
        });
        let mut text = printable_json(format!("{report:#}"));
        text.push('\n');
        text
    }
}

/// The counters of a host or of all.
fn counts(host: &HostCounts) -> Value {
    let kind = |counts: &Counts| {
        json!({
            "requests": counts.requests,
            "bytes": counts.bytes,
            "retries": counts.retries,
            "throttled": counts.throttled,
            "refetched": counts.refetched,
            "stopped": counts.stopped,
            "seconds_waiting": counts.waiting.as_secs_f64(),
        })
    };
    json!({
        "metadata": kind(&host.metadata),
        "points": kind(&host.points),
        "connections": host.connections,
    })
}

/// A message without the query string and the user information of the URLs in
/// it, whatever their scheme (IO-4). The messages of lasrust-io hold neither: this
/// is for one that is made elsewhere, or by mistake, so that it rather cuts too
/// much. A space may be part of a query string: where one, or a user, is cut,
/// the rest of the line goes too.
pub(crate) fn without_secrets(text: &str) -> String {
    if !text.contains("://") && !text.contains('?') {
        return text.to_owned();
    }
    text.split_inclusive('\n')
        .map(line_without_secrets)
        .collect()
}

fn line_without_secrets(line: &str) -> String {
    let (line, end) = match line.strip_suffix('\n') {
        Some(line) => (line, "\n"),
        None => (line, ""),
    };
    let redacted = |text: &str| Location::local(text).shown_if_absent();
    let cut = |mut shown: String, more: &str| {
        shown += more;
        if !shown.ends_with("...") {
            shown += "...";
        }
        shown + end
    };
    let mut shown = String::new();
    let mut at = 0;
    for word in line.split_inclusive(char::is_whitespace) {
        let rest = &line[at..];
        at += word.len();
        let Some((_, after)) = word.split_once("://") else {
            // The query string of a URL that lost its scheme, not a question.
            if let Some((name, query)) = word.split_once('?')
                && !query.trim_end().is_empty()
                && rest[name.len()..].contains('=')
            {
                return cut(shown, name);
            }
            shown += word;
            continue;
        };
        // An `@` further on ends a user or a password that holds a space, unless
        // it is of the next URL.
        let next = line[at..].split(char::is_whitespace);
        let is_user = next
            .take_while(|w| !w.contains("://"))
            .any(|w| w.contains('@'));
        // Marks after the URL are of the sentence.
        let url = word.trim_end_matches(|c: char| {
            c.is_whitespace() || matches!(c, ':' | ',' | ';' | '.' | ')' | '\'' | '"')
        });
        // In the key of an object of S3 a `#` is a character like any.
        let is_s3 = word.to_ascii_lowercase().contains("s3://");
        let plain = if is_s3 {
            url.replace('#', "_")
        } else {
            url.into()
        };
        let is_whole = redacted(&plain) == plain;
        if is_user || url.contains(['?', '@']) || (url.contains('#') && !is_s3) {
            let shown_url = redacted(if is_user { rest } else { url });
            // What follows an `@` need not be a host: it may be of the sentence.
            let end = match shown_url.find("://") {
                Some(at) if is_user || url.contains('@') => at + 3,
                None if is_user || url.contains('@') => 0,
                _ => shown_url.len(),
            };
            return cut(shown, first_url(&shown_url[..end]));
        }
        if after.contains("://") {
            return cut(shown, first_url(&redacted(url)));
        }
        if is_whole {
            shown += word;
        } else {
            // A user without its `@`: what follows the word is no part of it.
            shown += &redacted(url);
            shown += &word[url.len()..];
        }
    }
    shown + end
}

/// The text up to the scheme of its second URL, which hides what the first hid.
fn first_url(text: &str) -> &str {
    let first = text.find("://").map_or(text.len(), |at| at + 3);
    match text[first..].find("://") {
        Some(at) => &text[..first + at],
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_cut_from_urls_and_nothing_else() {
        for (text, shown) in [
            ("no URL? a@b #1", "no URL? a@b #1"),
            (
                "the request for bytes 0-9 of https://h:8080/a%20b.las failed: 403\n",
                "the request for bytes 0-9 of https://h:8080/a%20b.las failed: 403\n",
            ),
            (
                "of HTTPS://u:SECRET@h/a.las?sig=SECRET, and\n  'http://h/b#SECRET' too",
                "of HTTPS://...\n  'http://h/b...",
            ),
            ("/vsicurl/https://h/x?SECRET", "/vsicurl/https://h/x..."),
            // A user without its `@`, or with it written `%40`.
            (
                "read https://u:SECRET/x failed",
                "read https://u:.../x failed",
            ),
            ("read https://jane%40SECRET/x: no", "read https://...: no"),
            // Every scheme.
            ("ftp://u:SECRET@h/a", "ftp://..."),
            ("s3://b/k?X-Amz-Signature=SECRET", "s3://b/k..."),
            ("s3://b/k#1.las: 404", "s3://b/k#1.las: 404"),
            // Spaces in the query string and in the user.
            (
                "url https://h/a.las?name=a b&sig=SECRET c SECRET",
                "url https://h/a.las...",
            ),
            ("of https://u:1 SECRET@h/a failed", "of https://..."),
            // An `@` of the sentence makes no host.
            (
                "https://h/a.las: attribute 'n@me' is not known",
                "https://...",
            ),
            // Two URLs, apart and in one word.
            (
                "https://h:80: no, \"https://u:SECRET@h/a\"",
                "https://h:80: no, \"https://...",
            ),
            ("https://h/a,https://u:SECRET/x", "https://h/a,https..."),
            (
                "x HTTPS://h/a;s?SECRET,https://u:SECRET@h/",
                "x HTTPS://...",
            ),
            // Without a scheme, or with half of one.
            ("no host/a.las?sig=SECRET", "no host/a.las..."),
            ("GET https:/h/a?n=a b&sig=SECRET", "GET https:/h/a..."),
            ("is x=1? yes", "is x=1? yes"),
        ] {
            assert_eq!(without_secrets(text), shown);
        }
    }
}
