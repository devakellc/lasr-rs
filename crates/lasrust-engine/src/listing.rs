//! What `lasrust plan` prints (EN-17): the chunks of a run, its buffer, its mode,
//! the attributes that it decodes and what it is estimated to take (EN-13).
//!
//! [`Listing::new`] goes over the chunks as the run will, some that follow each
//! other at a time (EN-42), and keeps the estimates alone. What is printed of a
//! chunk is made when it is printed, since there can be a million.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;
use std::io::{self, Write};

use lasrust_core::attribute::canonical;
use serde_json::{Value, json};

use crate::describe::KeepsChunks;
use crate::ending::FailedChunk;
use crate::engine::{Outlook, RunKind, outlook};
use crate::pipeline::{Operation, Query};
use crate::plan::{Chunk, Core, is_raised, of_pieces};
use crate::prepare::Planned;
use crate::printable;
use crate::printable::printable_json;
use crate::reads::{
    ChunkEstimate, Mode, NoSquares, ReadError, Smaller, UnitId, Whole, WindowLimits,
};
use crate::run::least_memory;
use crate::runner::SmallerChunks;

/// The most chunks that the text lists. The JSON has all.
const MAX_SHOWN: usize = 20;

/// What the chunks of a run take together.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Totals {
    /// The points decoded, those of a unit once for each chunk that reads it.
    decoded: u64,
    kept: f64,
    /// The bytes read, counted so.
    bytes: u64,
    /// The same with each unit once.
    bytes_once: u64,
    /// The largest memory of a chunk, with its place.
    largest: Option<(u64, usize)>,
    /// The chunks that need more memory than there is for chunks, as the run counts it,
    /// and the most that one of them needs.
    too_large: (usize, u64),
}

/// A plan with the estimates of its chunks. [`write_json`](Self::write_json)
/// writes it for programs, [`write_text`](Self::write_text) for people.
pub struct Listing<'p, 'c> {
    planned: &'p Planned<'c>,
    /// What the stages say of the run.
    outlook: &'p Outlook,
    /// By the places of the chunks; `None` for one that reads no point and has no cells, or
    /// that failed.
    estimates: Vec<Option<ChunkEstimate>>,
    failed: BTreeMap<usize, FailedChunk>,
    totals: Totals,
    /// The requests made of servers, and the bytes that came, until every chunk
    /// was listed: for headers, tables of chunks and hierarchies (EN-14).
    requested: (u64, u64),
}

impl<'p, 'c> Listing<'p, 'c> {
    /// Lists what every chunk reads: opens the sources that chunks read, some at
    /// a time, and reads the hierarchies of their regions (EN-14), but no point.
    /// It may wait for the network. The sources are closed after it, so that a run
    /// makes a plan of its own.
    ///
    /// # Errors
    ///
    /// The first error of a chunk that would end the run: any, unless the run
    /// keeps going and the error is of the chunk alone (EN-44), which is then
    /// among the [`failed`](Self::failed).
    pub fn new(planned: &'p Planned<'c>, outlook: &'p Outlook) -> Result<Self, ReadError> {
        let reads = &planned.reads;
        let settings = &planned.prepared.settings;
        let mut estimates = Vec::with_capacity(reads.chunks().len());
        let mut failed = BTreeMap::new();
        let mut totals = Totals::default();
        let mut known = Known::default();
        while let Some(window) = reads.window(estimates.len(), WindowLimits::default()) {
            for unit in &window.units {
                let new = known.add(unit.source, unit.unit.id(), unit.bytes);
                totals.bytes_once = totals.bytes_once.saturating_add(new);
            }
            for (place, listed) in window.places.clone().zip(window.chunks) {
                let Some(chunk) = reads.chunks().get(place) else {
                    estimates.push(None);
                    continue;
                };
                if reads.reads(&chunk) {
                    reads.done(&chunk);
                } else if !matches!(&listed, Ok((_, estimate)) if estimate.memory > 0) {
                    estimates.push(None);
                    continue;
                }
                match listed {
                    Ok((units, mut estimate)) => {
                        if settings.keep_going {
                            estimate = estimate.gathering();
                        }
                        let beside = outlook.beside.of(estimate.reads.decoded);
                        let needed = least_memory(&estimate, reads.mode(), units.len());
                        let needed = needed.saturating_add(beside);
                        estimate.memory = estimate.memory.saturating_add(beside);
                        totals.add(&estimate, place);
                        if needed > outlook.chunk_memory {
                            let (count, most) = totals.too_large;
                            totals.too_large = (count + 1, most.max(needed));
                        }
                        estimates.push(Some(estimate));
                    }
                    Err(error) if !settings.keep_going || error.concerns_run() => {
                        return Err(error);
                    }
                    Err(error) => {
                        let chunk = FailedChunk {
                            index: chunk.index(),
                            name: chunk.name().to_owned(),
                            error: error.to_string(),
                        };
                        failed.insert(place, chunk);
                        estimates.push(None);
                    }
                }
            }
        }
        let counts = planned.prepared.sources.counts().total;
        Ok(Self {
            planned,
            outlook,
            estimates,
            failed,
            totals,
            // The table of a LAZ file counts among the points, of which none is read.
            requested: (
                counts.metadata.requests + counts.points.requests,
                counts.metadata.bytes + counts.points.bytes,
            ),
        })
    }

    /// The chunks that cannot be run, in their order (EN-44).
    pub fn failed(&self) -> impl Iterator<Item = &FailedChunk> {
        self.failed.values()
    }

    /// What the user should know of the memory (EN-25).
    pub fn warning(&self) -> Option<String> {
        let (count, largest) = self.totals.too_large;
        if count == 0 {
            return None;
        }
        let pipeline = &self.planned.prepared.pipeline;
        let is_alone = pipeline.catalog().independent_files;
        let smaller = SmallerChunks::of(is_alone, self.has_queries());
        let settings = &self.planned.prepared.settings;
        let (reads, threads) = (&self.planned.reads, settings.threads.get());
        let run = RunKind {
            budget: settings.memory,
            keep_going: settings.keep_going,
        };
        let such = match smaller {
            SmallerChunks::ByChunk => outlook::smaller(reads, run, threads),
            _ => Smaller::Unknown,
        };
        // What the stages take at most goes by the threads, for some of them.
        let beside = self.outlook.beside.most();
        let is_for_threads = threads > 1
            && !matches!(such, Smaller::Such(_))
            && beside >= self.outlook.chunk_memory
            && Outlook::new(reads, run, 1).is_ok_and(|one| one.beside.most() < beside);
        Some(format!(
            "{count} of {} chunks need more memory than the {} that there are for chunks, up to \
             {}: each would run alone and may exceed the budget{}",
            self.estimates.len(),
            size(self.outlook.chunk_memory),
            size(largest),
            if is_for_threads {
                "; fewer threads need less".to_owned()
            } else {
                format!("{smaller}{such}")
            }
        ))
    }

    /// Whether a stage writes the outline of triangles, whose size only the run knows
    /// (EN-22).
    fn has_outlines(&self) -> bool {
        let pipeline = &self.planned.prepared.pipeline;
        let mut stages = pipeline.stages().iter().enumerate();
        stages.any(|(index, stage)| {
            matches!(stage.operation(), Operation::Hulls)
                && stage.output().is_some()
                && !pipeline.connections(index).is_empty()
        })
    }

    fn has_queries(&self) -> bool {
        let stages = self.planned.prepared.pipeline.stages();
        let mut operations = stages.iter().map(|stage| stage.operation());
        operations.any(|o| matches!(o, Operation::Reader(queries) if !queries.is_empty()))
    }

    /// The attributes that are decoded, and those of the sources that are not,
    /// each once, in the order of the sources whose headers are known.
    fn attributes(&self) -> [Vec<String>; 2] {
        let mut found = [Vec::new(), Vec::new()];
        if self.planned.reads.mode() == Mode::NoPoints {
            return found;
        }
        let selected = &self.planned.reads.decoded().all;
        let always = [canonical::X, canonical::Y, canonical::Z];
        let mut seen = BTreeSet::new();
        let sources = self.planned.catalog.sources().iter();
        for schema in sources.filter_map(|source| source.schema()) {
            let attributes = schema.attributes().iter().map(|a| a.name());
            for name in attributes.chain(schema.flags().map(|flag| flag.name())) {
                if !seen.contains(name) {
                    seen.insert(name.to_owned());
                    let is_read = always.contains(&name) || selected.contains(name);
                    found[usize::from(!is_read)].push(name.to_owned());
                }
            }
        }
        found
    }

    /// The stage that keeps every chunk whole, and why.
    fn kept_by(&self) -> Option<String> {
        let chunks = self.planned.reads.chunks();
        match self.planned.reads.whole(&chunks.get(0)?)? {
            Whole::Stage(stage, why) => Some(format!("{stage}: {}", why_kept(why))),
            _ => None,
        }
    }

    /// Writes the plan as one JSON object (EN-17), with a line end after it: a
    /// line for each member, source and chunk. Characters that act on a terminal
    /// are escaped (CL-2).
    ///
    /// # Errors
    ///
    /// Those of `out`.
    pub fn write_json(&self, out: &mut dyn Write) -> io::Result<()> {
        let reads = &self.planned.reads;
        let settings = &self.planned.prepared.settings;
        let [decoded, left_out] = self.attributes();
        writeln!(out, "{{")?;
        let attributes = json!({ "decoded": decoded, "left_out": left_out });
        member(out, "attributes", &attributes)?;
        member(out, "buffer", &json!(reads.chunks().buffer().width()))?;
        let of_pieces = reads.chunks().width_of_pieces();
        member(out, "buffer_of_pieces", &json!(of_pieces))?;
        let chunks = reads.chunks().iter().map(|chunk| self.chunk(&chunk));
        list(out, "chunks", chunks)?;
        let totals = &self.totals;
        let estimate = json!({
            "points_decoded": totals.decoded,
            "points_kept": points(totals.kept),
            "bytes": totals.bytes,
            "bytes_once": totals.bytes_once,
            "largest_memory": totals.largest.map(|(bytes, _)| bytes),
            "chunks_over_memory": totals.too_large.0,
        });
        member(out, "estimate", &estimate)?;
        member(out, "kept_whole_by", &json!(self.kept_by()))?;
        let ending = self.outlook.ending;
        let memory = json!({
            "budget": settings.memory,
            "chunks": self.outlook.chunk_memory,
            "run": self.outlook.run_memory,
            "ending": ending.memory,
            "scratch": ending.scratch,
        });
        member(out, "memory", &memory)?;
        member(out, "mode", &json!(mode(reads.mode()).0))?;
        let (requests, bytes) = self.requested;
        let requested = json!({ "requests": requests, "bytes": bytes });
        member(out, "requested", &requested)?;
        let sources = self.planned.catalog.sources().iter().map(|source| {
            json!({
                "location": source.location().to_string(),
                "kind": source.kind().map(|kind| kind.name()),
                "point_count": source.point_count(),
            })
        });
        list(out, "sources", sources)?;
        member(out, "squares", &json!(reads.squares()))?;
        writeln!(out, "  \"threads\": {}\n}}", settings.threads)
    }

    fn chunk(&self, chunk: &Chunk) -> Value {
        let reads = &self.planned.reads;
        let circle = match chunk.query() {
            Some(Query::Circle { x, y, radius }) => Some([x, y, radius]),
            _ => None,
        };
        let sources = |core: bool| -> Vec<usize> {
            let of_kind = chunk.sources().iter().filter(|s| s.core == core);
            of_kind.map(|s| s.index).collect()
        };
        let pipeline = &self.planned.prepared.pipeline;
        let stopped = reads.stopped_at(chunk).and_then(|s| pipeline.stage_name(s));
        let estimate = self.estimates[chunk.place()].map(|estimate| {
            json!({
                "points_decoded": estimate.reads.decoded,
                "points_kept": points(estimate.reads.kept),
                "bytes": estimate.reads.bytes,
                "memory": estimate.memory,
            })
        });
        json!({
            "index": chunk.index(),
            "piece": chunk.piece().map(|piece| piece.number),
            "name": chunk.name(),
            "bounds": bounds(chunk),
            "circle": circle,
            "sources": sources(true),
            "buffer_sources": sources(false),
            "whole": reads.whole(chunk).map(|whole| why_whole(&whole).0),
            "stopped_at": stopped.and_then(|stage| stage.number),
            "estimate": estimate,
            "error": self.failed.get(&chunk.place()).map(|failed| &failed.error),
        })
    }

    /// Writes the plan as text for a person, which lists some chunks and counts
    /// the others. Its layout is not specified.
    ///
    /// # Errors
    ///
    /// Those of `out`.
    pub fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        let reads = &self.planned.reads;
        let settings = &self.planned.prepared.settings;
        let chunks = reads.chunks();
        writeln!(out, "mode         {}", mode(reads.mode()).1)?;
        writeln!(out, "threads      {}", settings.threads)?;
        let (budget, left) = (size(settings.memory), size(self.outlook.chunk_memory));
        writeln!(out, "memory       {budget}, of which {left} for chunks")?;
        if self.outlook.run_memory > 0 {
            let run = size(self.outlook.run_memory);
            writeln!(
                out,
                "             {run} for what the stages keep for the run"
            )?;
        }
        let ending = self.outlook.ending;
        if ending.memory > 0 {
            let most = size(ending.memory);
            writeln!(
                out,
                "             {most} to finish files, after the last chunk"
            )?;
        }
        if ending.scratch > 0 {
            writeln!(
                out,
                "scratch      {} on the disk at most",
                size(ending.scratch)
            )?;
        }
        let (width, asked) = (chunks.buffer().width(), reads.pipeline().catalog().buffer);
        let raised = match is_raised(asked, width) {
            true => format!(", not the {asked} asked for: the stages need more"),
            // Files that are run alone exclude a `buffer`.
            false => of_pieces(chunks.width_of_pieces()),
        };
        writeln!(out, "buffer       {width}{raised}")?;
        writeln!(out, "sources      {}", self.planned.catalog.sources().len())?;
        writeln!(out, "chunks       {}", chunks.len())?;
        let mut whole: BTreeMap<&str, usize> = BTreeMap::new();
        let mut pieces = 0;
        for chunk in chunks.iter() {
            match reads.whole(&chunk) {
                Some(why) => *whole.entry(why_whole(&why).1).or_default() += 1,
                None => pieces += 1,
            }
        }
        if pieces > 0 {
            let squares = reads.squares().map_or(String::new(), |side| {
                format!(" into squares of {side}: whole, their cells take too much memory")
            });
            writeln!(
                out,
                "  pieces     {pieces}, of chunks that were split{squares}"
            )?;
        }
        let kept_by = self.kept_by();
        let no_squares = format!(
            "the run does not split them, whatever their cells take: {}",
            why_no_squares(&reads.why_no_squares())
        );
        for (why, count) in &whole {
            let why = kept_by.as_deref().unwrap_or(match reads.mode() {
                Mode::NoPoints if self.totals.too_large.0 > 0 => &no_squares,
                Mode::NoPoints if reads.has_cells() => "their cells fit the memory for chunks",
                Mode::Streaming if reads.has_cells() => {
                    "chunks that stream are not split, whatever their cells take"
                }
                _ => why,
            });
            writeln!(out, "  whole      {count}: {}", printable(why))?;
        }
        if !self.failed.is_empty() {
            writeln!(out, "  failed     {}", self.failed.len())?;
        }
        let [decoded, left_out] = self.attributes();
        for (label, names) in [("attributes", decoded), ("left out", left_out)] {
            let names = if names.is_empty() {
                "none".to_owned()
            } else {
                names.join(", ")
            };
            writeln!(out, "{label:<12} {}", printable(&names))?;
        }
        let totals = &self.totals;
        writeln!(out, "estimate")?;
        writeln!(out, "  decoded    {} points", totals.decoded)?;
        writeln!(out, "  kept       about {} points", points(totals.kept))?;
        writeln!(out, "  read       {}", size(totals.bytes))?;
        if totals.bytes_once != totals.bytes {
            let once = size(totals.bytes_once);
            writeln!(
                out,
                "  once       {once}, with what chunks share counted once"
            )?;
        }
        if let (requests @ 1.., bytes) = self.requested {
            let bytes = size(bytes);
            writeln!(
                out,
                "  planning   {bytes} in {requests} requests, for headers, tables and hierarchies"
            )?;
        }
        if let Some((bytes, place)) = totals.largest {
            let name = chunks.get(place).map(|c| c.name().to_owned());
            let name = name.unwrap_or_default();
            let (bytes, name) = (size(bytes), printable(&name));
            if self.has_outlines() {
                writeln!(
                    out,
                    "  memory     {bytes} for a chunk, {name}, and the outline of `hulls` on top, \
                     which goes by the points on it and is not known before the run"
                )?;
            } else {
                writeln!(out, "  memory     {bytes} at most for a chunk, {name}")?;
            }
        }
        for chunk in chunks.iter().take(MAX_SHOWN) {
            self.write_chunk(out, &chunk)?;
        }
        match chunks.len().saturating_sub(MAX_SHOWN) {
            0 => Ok(()),
            others => writeln!(out, "and {others} more chunks, which `--json` lists"),
        }
    }

    fn write_chunk(&self, out: &mut dyn Write, chunk: &Chunk) -> io::Result<()> {
        let name = printable(chunk.name());
        writeln!(out, "chunk {}, {name}", chunk.index())?;
        match bounds(chunk) {
            Some([xmin, ymin, xmax, ymax]) => {
                writeln!(out, "  x          {xmin} to {xmax}")?;
                writeln!(out, "  y          {ymin} to {ymax}")?;
            }
            None => writeln!(out, "  bounds     none, points of its buffer alone")?,
        }
        if let Some(Query::Circle { x, y, radius }) = chunk.query() {
            writeln!(out, "  circle     {radius} around {x} {y}")?;
        }
        let buffer = chunk.sources().iter().filter(|s| !s.core).count();
        let core = chunk.sources().len() - buffer;
        let mut sources = core.to_string();
        if buffer > 0 {
            // Writing to a String does not fail.
            let _ = write!(sources, ", and {buffer} for the buffer");
        }
        writeln!(out, "  sources    {sources}")?;
        let stopped = self.planned.reads.stopped_at(chunk);
        let pipeline = &self.planned.prepared.pipeline;
        if let Some(stage) = stopped.and_then(|stage| pipeline.stage_name(stage)) {
            writeln!(out, "  stopped    at {stage}")?;
        }
        if let Some(failed) = self.failed.get(&chunk.place()) {
            writeln!(out, "  error      {}", printable(&failed.error))
        } else if let Some(estimate) = &self.estimates[chunk.place()] {
            let memory = size(estimate.memory);
            if !self.planned.reads.reads(chunk) {
                return writeln!(
                    out,
                    "  points     none is read; {memory} of memory for cells"
                );
            }
            let kept = points(estimate.reads.kept);
            writeln!(out, "  points     about {kept}, in {memory} of memory")
        } else {
            writeln!(out, "  points     none is read")
        }
    }
}

impl Totals {
    fn add(&mut self, estimate: &ChunkEstimate, place: usize) {
        self.decoded = self.decoded.saturating_add(estimate.reads.decoded);
        self.kept += estimate.reads.kept;
        self.bytes = self.bytes.saturating_add(estimate.reads.bytes);
        // The first of those that need as much.
        if self.largest.is_none_or(|(most, _)| estimate.memory > most) {
            self.largest = Some((estimate.memory, place));
        }
    }
}

/// What of the sources was counted: tens of bytes for each unit.
#[derive(Default)]
struct Known {
    /// The nodes and tiles.
    units: HashSet<(usize, UnitId)>,
    /// Of each plain file the records, as ranges that neither overlap nor touch,
    /// the ends by the starts. With an index a chunk reads ranges of its own,
    /// which overlap those of others.
    records: BTreeMap<usize, BTreeMap<u64, u64>>,
}

impl Known {
    /// Adds a unit, and gives its bytes that are new: of a range of records those
    /// of its share that no range before has.
    fn add(&mut self, source: usize, id: UnitId, bytes: u64) -> u64 {
        let UnitId::Records(start, end) = id else {
            let is_new = self.units.insert((source, id));
            return if is_new { bytes } else { 0 };
        };
        if start >= end {
            return 0;
        }
        let ranges = self.records.entry(source).or_default();
        let (mut from, mut to, mut new) = (start, end, end - start);
        // Those that touch it, from the last: each is taken into it.
        while let Some((&s, &e)) = ranges.range(..=to).next_back()
            && e >= from
        {
            new -= e.min(end).saturating_sub(s.max(start));
            ranges.remove(&s);
            (from, to) = (from.min(s), to.max(e));
        }
        ranges.insert(from, to);
        let share = u128::from(bytes) * u128::from(new) / u128::from(end - start);
        // No more than `bytes`.
        u64::try_from(share).unwrap_or(bytes)
    }
}

/// A member of the object, on its line. There is always another after it.
fn member(out: &mut dyn Write, name: &str, value: &Value) -> io::Result<()> {
    let value = printable_json(value.to_string());
    writeln!(out, "  \"{name}\": {value},")
}

/// A list, each entry on its line.
fn list(out: &mut dyn Write, name: &str, entries: impl Iterator<Item = Value>) -> io::Result<()> {
    write!(out, "  \"{name}\": [")?;
    let mut end = "";
    for (i, entry) in entries.enumerate() {
        let start = if i == 0 { "" } else { "," };
        let entry = printable_json(entry.to_string());
        write!(out, "{start}\n    {entry}")?;
        end = "\n  ";
    }
    writeln!(out, "{end}],")
}

/// `xmin, ymin, xmax, ymax` of the core region, `None` when it is empty.
fn bounds(chunk: &Chunk) -> Option<[f64; 4]> {
    let core = match chunk.core() {
        Core::Empty => return None,
        core => core.bounds()?,
    };
    Some([core.xmin(), core.ymin(), core.xmax(), core.ymax()])
}

/// An estimate as a number of points.
fn points(estimate: f64) -> u64 {
    // Saturates, and none is negative.
    estimate.round() as u64
}

/// The name of a mode in the JSON, and what it means.
fn mode(mode: Mode) -> (&'static str, &'static str) {
    match mode {
        Mode::NoPoints => ("no_points", "no point is read"),
        Mode::Streaming => ("streaming", "streaming, in batches of points"),
        Mode::Loaded => ("loaded", "loaded, each chunk in memory at once"),
    }
}

/// Why a chunk is whole: its name in the JSON, and what it means.
fn why_whole(whole: &Whole) -> (&'static str, &'static str) {
    match whole {
        Whole::Mode => ("mode", "the memory does not depend on their size"),
        Whole::Stage(..) => ("stage", "a stage needs them as they are"),
        Whole::Grid => ("grid", "the size of a chunk was given"),
        Whole::Circle => ("circle", "circles are not split"),
        Whole::Sources => ("sources", "they own points of several sources"),
        Whole::NoOctree => ("no_octree", "their source has no octree"),
        Whole::Fits => ("fits", "they are small enough"),
    }
}

/// Why chunks whose cells take too much are not split.
fn why_no_squares(why: &NoSquares) -> String {
    match why {
        NoSquares::Stage(stage, why) => format!("{stage}: {}", why_kept(*why)),
        NoSquares::Queries => "they are those of queries".into(),
        NoSquares::IndependentFiles => "`independent_files` keeps each file to itself".into(),
        NoSquares::Given => "`chunk` gives their size".into(),
        NoSquares::NoneFits => "no size was found that is small enough".into(),
    }
}

/// What of a stage keeps chunks whole.
fn why_kept(why: KeepsChunks) -> &'static str {
    match why {
        KeepsChunks::FilePerChunk => "it writes a file for each chunk",
        KeepsChunks::ValuePerChunk => "it returns a value for each chunk",
        KeepsChunks::Moved => "it comes after a matrix, and runs over one chunk alone",
        KeepsChunks::Taken => "a later stage takes its crowns, in a run of one chunk alone",
        KeepsChunks::BufferOfChunk => "it writes the buffer of each chunk to one file",
        KeepsChunks::StopIf => "it tests the index or the box of each chunk",
        KeepsChunks::Head => "it keeps the first points of each chunk",
    }
}

/// A number of bytes in the unit that suits it.
pub(crate) fn size(bytes: u64) -> String {
    for (unit, name) in [(1u64 << 30, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB")] {
        if bytes >= unit {
            return format!("{:.1} {name}", bytes as f64 / unit as f64);
        }
    }
    format!("{bytes} bytes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prepare::{Prepared, RunOptions};

    /// Records count once, whatever ranges they come in.
    #[test]
    fn ranges_that_overlap_count_once() {
        let mut known = Known::default();
        for (source, start, end, new) in [
            (0, 10, 20, 10),
            (0, 10, 20, 0),
            (0, 30, 40, 10),
            (0, 12, 15, 0),
            (0, 15, 35, 10),
            // Within what those before have become, then around all of it.
            (0, 11, 39, 0),
            (0, 5, 50, 15),
            (0, 50, 60, 10),
            (0, 7, 7, 0),
            (1, 10, 20, 10),
        ] {
            let bytes = 28 * (end - start);
            let id = UnitId::Records(start, end);
            assert_eq!(known.add(source, id, bytes), 28 * new, "{start}..{end}");
        }
        assert_eq!(known.records[&0], BTreeMap::from([(5, 60)]));
    }

    /// The message of a chunk that failed acts on no terminal, in either form
    /// (CL-2).
    #[test]
    fn the_error_of_a_chunk_is_escaped() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data");
        let las = format!("{root}/synthetic/edges/tiles/west.las");
        let text = json!({"pipeline": [
            {"algoname": "build_catalog", "files": [las]},
            {"algoname": "reader"}, {"algoname": "summarise"}]});
        let name = format!("lasrust-listing-{}.json", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, text.to_string()).unwrap();
        let prepared = Prepared::read(&path, RunOptions::default());
        std::fs::remove_file(&path).unwrap();
        let prepared = prepared.unwrap();
        let catalog = prepared.catalog().unwrap();
        let planned = prepared.plan(&catalog).unwrap();
        let run = crate::engine::RunKind {
            budget: 1 << 30,
            keep_going: false,
        };
        let outlook = Outlook::new(&planned.reads, run, 1).unwrap();
        let mut listing = Listing::new(&planned, &outlook).unwrap();
        let failed = FailedChunk {
            index: 0,
            name: "west".into(),
            error: "no \u{1b}[2J\u{9b}".into(),
        };
        listing.failed.insert(0, failed);
        let (mut json, mut text) = (Vec::new(), Vec::new());
        listing.write_json(&mut json).unwrap();
        listing.write_text(&mut text).unwrap();
        for (out, shown) in [
            (json, r#""error":"no \u001b[2J\u009b""#),
            (text, r"error      no \u{1b}[2J\u{9b}"),
        ] {
            let out = String::from_utf8(out).unwrap();
            assert!(out.contains(shown), "{out}");
            assert!(!out.contains(['\u{1b}', '\u{9b}']), "{out}");
        }
    }
}
