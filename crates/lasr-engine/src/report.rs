//! The report of a run (EN-49), as JSON.
//!
//! It holds no query string and no credential (IO-4): it takes locations as
//! [`Location`], which prints neither, and cuts them from the URLs in the texts
//! of errors, whose authors leave them out already. Every list is bounded, and
//! says how much it leaves out.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::path::PathBuf;
use std::time::Duration;

use lasr_io::copc::MissingPages;
use lasr_io::ept::{EptUnit, SkippedUnits};
use lasr_io::{Counts, HostCounts, IoCounts, Location};
use serde_json::{Value, json};

use crate::VERSION;
use crate::pipeline::StageName;
use crate::printable::printable_json;

/// The most entries of each list of a report; of units left out, the most pages
/// and the most tiles (D147, D160).
pub const MAX_LISTED: usize = 1000;

/// How a run ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Outcome {
    /// It went through all chunks; some may have failed (`--keep-going`), which
    /// the report says.
    #[default]
    Completed,
    /// An error ended it, with this message.
    Failed(String),
    /// The user interrupted it (EN-45).
    Interrupted,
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
    /// Whether the stages ran in streaming mode (EN-16).
    pub is_streaming: bool,
    /// The buffer of the run (EN-15).
    pub buffer: f64,
    /// What the plan expected.
    pub estimated: Volume,
    /// What was measured.
    pub measured: Volume,
    /// The stages, in pipeline order.
    pub stages: Vec<StageReport>,
    /// The I/O counters (IO-13).
    pub io: IoCounts,
    failed: Listed<usize, (String, String)>,
    pages: Listed<u64, Unit>,
    tiles: Listed<u64, Unit>,
    /// The points of the tiles that are counted and not listed.
    other_tile_points: u64,
    strays: Listed<usize, Strays>,
    stray_points: u64,
    stray_points_without_owner: u64,
    warnings: Listed<u64, String>,
    kept: Listed<u64, String>,
}

impl RunReport {
    /// Adds a chunk that failed (EN-44).
    pub fn failed_chunk(&mut self, index: usize, name: &str, error: &dyn Display) {
        let error = without_secrets(&error.to_string());
        self.failed.push(index, (name.to_owned(), error));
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

    /// The report as JSON, with a line end at its end. A number that is not
    /// known is `null`, times are in seconds and sizes in bytes.
    pub fn to_json(&self) -> String {
        let (outcome, error) = match &self.outcome {
            Outcome::Completed if self.failed_chunks() > 0 => ("incomplete", None),
            Outcome::Completed => ("completed", None),
            Outcome::Failed(error) => ("failed", Some(without_secrets(error))),
            Outcome::Interrupted => ("interrupted", None),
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
            "lasr_rs": VERSION,
            "outcome": outcome,
            "error": error,
            "seconds": self.time.as_secs_f64(),
            "threads": self.threads,
            "memory": { "budget": self.memory_budget, "peak": self.peak_memory },
            "plan": {
                "chunks": self.chunks,
                "streaming": self.is_streaming,
                "buffer": self.buffer,
                "estimated": volume(&self.estimated),
                "measured": volume(&self.measured),
            },
            "stages": self.stages.iter().map(stage).collect::<Vec<_>>(),
            "io": {
                "total": counts(&self.io.total),
                "hosts": hosts,
                "other_hosts": self.io.hosts.len().saturating_sub(MAX_LISTED),
            },
            "failed_chunks": self.failed.json(|index, (name, error)| {
                json!({ "index": index, "name": name, "error": error })
            }),
            "skipped_units": { "pages": self.pages.json(unit), "tiles": tiles },
            "outside_bounds": strays,
            "warnings": self.warnings.json(text),
            "partial_files": self.kept.json(text),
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
            "seconds_waiting": counts.waiting.as_secs_f64(),
        })
    };
    json!({
        "metadata": kind(&host.metadata),
        "points": kind(&host.points),
        "connections": host.connections,
    })
}

/// A message with the query string and the user information cut from every
/// `http` URL in it (IO-4). The messages of lasr-io hold neither: this is for
/// one that is made elsewhere, or by mistake.
pub(crate) fn without_secrets(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if !lower.contains("http://") && !lower.contains("https://") {
        return text.to_owned();
    }
    let word = |word: &str| {
        let lower = word.to_ascii_lowercase();
        let is_url = lower.contains("http://") || lower.contains("https://");
        if !is_url || !word.contains(['?', '#', '@']) {
            return word.to_owned();
        }
        let (text, end) = match word.char_indices().next_back() {
            Some((at, c)) if c.is_whitespace() => word.split_at(at),
            _ => (word, ""),
        };
        let shown = Location::Local(PathBuf::from(text)).shown_if_absent();
        format!("{shown}...{end}")
    };
    text.split_inclusive(char::is_whitespace)
        .map(word)
        .collect()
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
                "of HTTPS://h/a.las... and\n  'http://h/b... too",
            ),
            ("/vsicurl/https://h/x?SECRET", "/vsicurl/https://h/x..."),
        ] {
            assert_eq!(without_secrets(text), shown);
        }
    }
}
