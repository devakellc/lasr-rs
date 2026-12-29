//! The checkpoint of a run (EN-51): a file that says which chunks are done, so that a run
//! that was stopped goes on where it was.
//!
//! The file is a JSON object on its first line, which says of what run it is, and one on
//! each line after it for a chunk that is done, with what its files were. A line is added
//! once all files of the chunk have their names, so a line that is there is true, and one
//! that a killed process left without its end is no line.
//!
//! The idea and the rules for what goes on are those of `execute_checkpoint` of a fork of
//! lasR, `devakellc/lasR` (`src/LASRapi/checkpoint.cpp`, GPL-3.0, commit `8c038488`), which
//! has a directory with a file for each chunk; nothing of its code is here.

use std::collections::BTreeMap;
use std::fmt::{self, Debug, Write as _};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::UNIX_EPOCH;

use lasrust_io::Location;
use serde_json::{Value, json};

use crate::output::{OutputError, OutputPath, create_text};
use crate::pipeline::Operation;
use crate::reads::ReadPlan;

/// The form of the file.
const FORMAT: u64 = 1;

/// No checkpoint is longer: it is no file of lasrust.
const MAX_BYTES: u64 = 4 << 30;

/// The files that each chunk which is done has written, by the places of the chunk and of
/// the stages.
pub(crate) type Done = BTreeMap<usize, Vec<usize>>;

/// The checkpoint of a run.
#[derive(Debug)]
pub struct Checkpoint {
    output: OutputPath,
    /// The first line.
    of_run: String,
    /// The file, once it is open, and locked where the system can do that.
    file: Mutex<Option<File>>,
    /// The bytes of the file that are whole lines, none when it has yet to begin.
    whole: u64,
    done: Done,
    /// The chunks that were done and of which a file is not as it was, and the first such
    /// file.
    again: (usize, Option<String>),
}

impl Checkpoint {
    /// That of a planned run in this file, which goes on with `resume`, and begins without.
    /// Nothing is written.
    ///
    /// # Errors
    ///
    /// A pipeline that cannot go on after a stop; a file that is there, or with `resume` is
    /// not there, belongs to another run, or is damaged or in use.
    pub(crate) fn new(
        plan: &ReadPlan<'_>,
        memory: u64,
        output: OutputPath,
        resume: bool,
    ) -> Result<Self, String> {
        let name = output.shown();
        if output.in_place() {
            return Err(format!("{name} is no file"));
        }
        may_go_on(plan)?;
        let of_run = OfRun::new(plan, memory)?;
        let mut checkpoint = Self {
            of_run: of_run.0.to_string(),
            file: Mutex::default(),
            whole: 0,
            done: Done::new(),
            again: (0, None),
            output,
        };
        if !resume {
            return match checkpoint.output.target().try_exists() {
                Ok(false) => Ok(checkpoint),
                Ok(true) => Err(format!(
                    "{name} is there already: go on with it by `resume`, or name another file"
                )),
                Err(error) => Err(format!("{name}: {error}")),
            };
        }
        let mut options = OpenOptions::new();
        let opened = options
            .read(true)
            .write(true)
            .open(checkpoint.output.target());
        let mut file = opened.map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => {
                format!("{name} is not there: a run begins it without `resume`")
            }
            _ => format!("cannot open {name}: {error}"),
        })?;
        lock(&file).map_err(|error| format!("{name}: {error}"))?;
        let mut text = Vec::new();
        let read = Read::by_ref(&mut file)
            .take(MAX_BYTES)
            .read_to_end(&mut text);
        read.map_err(|error| format!("cannot read {name}: {error}"))?;
        // Whatever has no end was being written when the run was killed.
        let whole = text
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |at| at + 1);
        let mut lines = text[..whole].split(|&b| b == b'\n');
        if let Some(first) = lines.next().filter(|_| whole > 0) {
            let first: Value = serde_json::from_slice(first)
                .map_err(|_| format!("{name} is no checkpoint of lasrust"))?;
            of_run
                .goes_on_with(&first)
                .map_err(|why| format!("{name} is of another run: {why}"))?;
            // A chunk that ran again has a line of each time, of which the last is true.
            let mut chunks = BTreeMap::new();
            for line in lines.filter(|line| !line.is_empty()) {
                let chunk = Chunk::read(line, plan);
                let chunk = chunk.ok_or_else(|| format!("{name} is damaged"))?;
                chunks.insert(chunk.place, chunk.files);
            }
            for (place, files) in chunks {
                checkpoint.take(plan, place, &files);
            }
        }
        checkpoint.whole = whole as u64;
        checkpoint.file = Mutex::new(Some(file));
        Ok(checkpoint)
    }

    /// Takes a chunk that is done, if its files are as it left them.
    fn take(&mut self, plan: &ReadPlan<'_>, place: usize, files: &[(usize, Stamp)]) {
        let changed = files.iter().find_map(|(stage, was)| {
            let file = plan.outputs().of_chunk(*stage, place)?;
            (Stamp::of(file.target()).ok() != Some(*was)).then(|| file.shown())
        });
        match changed {
            None => {
                let stages = files.iter().map(|(stage, _)| *stage);
                self.done.insert(place, stages.collect());
            }
            Some(file) => {
                self.again.0 += 1;
                self.again.1.get_or_insert(file);
            }
        }
    }

    /// The chunks that are done.
    pub(crate) fn done(&self) -> &Done {
        &self.done
    }

    /// What the user should know before the run.
    pub fn warning(&self) -> Option<String> {
        let (count, file) = &self.again;
        let file = file.as_ref()?;
        Some(format!(
            "chunks that were done and run again, since files of theirs have changed or are \
             gone: {count}, the first for {file}"
        ))
    }

    fn failed(&self, error: io::Error) -> OutputError {
        OutputError::File {
            doing: "write",
            name: self.output.shown(),
            error,
        }
    }

    fn write(&self, line: &str) -> Result<(), OutputError> {
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        let open = file.as_mut().ok_or_else(|| {
            let error = "it was not opened, or could not be written before";
            self.failed(io::Error::other(error))
        })?;
        // In one write, so that lines are whole but for the last.
        let written = open
            .write_all(format!("{line}\n").as_bytes())
            .and_then(|()| open.sync_data());
        written.map_err(|error| {
            *file = None;
            self.failed(error)
        })
    }

    /// Makes the file ready for the chunks, when the run begins: a new one gets its first
    /// line, and one that is there loses what has no end.
    pub(crate) fn begin(&self) -> Result<(), OutputError> {
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(file) = file.as_mut() {
            let cut = file.set_len(self.whole);
            let at_end = cut.and_then(|()| file.seek(SeekFrom::Start(self.whole)));
            at_end.map_err(|error| self.failed(error))?;
        } else {
            let new = create_text(&self.output)?;
            lock(&new).map_err(|error| self.failed(io::Error::other(error)))?;
            *file = Some(new);
        }
        drop(file);
        match self.whole {
            0 => self.write(&self.of_run),
            _ => Ok(()),
        }
    }

    /// Notes that the chunk at a place is done, whose files, by their stages, all have
    /// their names.
    pub(crate) fn add<'o>(
        &self,
        place: usize,
        files: impl Iterator<Item = (usize, &'o OutputPath)>,
    ) -> Result<(), OutputError> {
        let files = files.map(|(stage, file)| {
            let stamp = Stamp::of(file.target()).map_err(|error| OutputError::File {
                doing: "look at",
                name: file.shown(),
                error,
            })?;
            Ok(json!([stage, stamp.bytes, stamp.modified]))
        });
        let files = files.collect::<Result<Vec<_>, OutputError>>()?;
        self.write(&json!({"chunk": place, "files": files}).to_string())
    }
}

/// Locks a file, as long as it is open. A system that has no locks for it does without.
fn lock(file: &File) -> Result<(), &'static str> {
    match file.try_lock() {
        Err(TryLockError::WouldBlock) => Err("another run is using it"),
        Ok(()) | Err(TryLockError::Error(_)) => Ok(()),
    }
}

/// What shows that a file is as it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    bytes: u64,
    /// In nanoseconds since 1970, 0 where the system does not say.
    modified: u64,
}

impl Stamp {
    fn of(path: &Path) -> io::Result<Self> {
        let metadata = path.metadata()?;
        let modified = metadata.modified().ok();
        let since = modified.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        Ok(Self {
            bytes: metadata.len(),
            modified: since.map_or(0, |time| u64::try_from(time.as_nanos()).unwrap_or(0)),
        })
    }
}

/// A line of a chunk.
struct Chunk {
    place: usize,
    files: Vec<(usize, Stamp)>,
}

impl Chunk {
    /// `None` when it is none of this plan.
    fn read(line: &[u8], plan: &ReadPlan<'_>) -> Option<Self> {
        let line: Value = serde_json::from_slice(line).ok()?;
        let index = |value: &Value| usize::try_from(value.as_u64()?).ok();
        let place = index(&line["chunk"]).filter(|&at| at < plan.chunks().len())?;
        let file = |file: &Value| {
            let stage = index(&file[0])?;
            plan.outputs().of_chunk(stage, place)?;
            let stamp = Stamp {
                bytes: file[1].as_u64()?,
                modified: file[2].as_u64()?,
            };
            Some((stage, stamp))
        };
        let files = line["files"].as_array()?.iter().map(file);
        Some(Self {
            place,
            files: files.collect::<Option<_>>()?,
        })
    }
}

/// Refuses a pipeline whose chunks leave something that is in none of their files. The
/// match names every stage, so that nobody adds one without a thought of this.
fn may_go_on(plan: &ReadPlan<'_>) -> Result<(), String> {
    let pipeline = plan.pipeline();
    let mut writes = false;
    for (index, stage) in pipeline.stages().iter().enumerate() {
        let why = match stage.operation() {
            Operation::Summarise { .. } => "its result is made of all chunks, and is in no file",
            Operation::Info => "what it prints is in no file",
            Operation::LocalMaximum { .. }
            | Operation::Multichm { .. }
            | Operation::RegionGrowing { .. }
            | Operation::RandomWalker { .. }
            | Operation::NeighborhoodMetrics { .. } => {
                "the trees of a chunk are numbered after those of the chunks before"
            }
            Operation::WriteLax { embedded: true, .. } => "it changes the sources",
            Operation::Callback { .. } => {
                "it gives the points of every chunk, also of those that are done"
            }
            Operation::Reader(_)
            | Operation::DeletePoints
            | Operation::EditAttribute { .. }
            | Operation::AddAttribute(_)
            | Operation::RemoveAttributes(_)
            | Operation::KeepAttributes(_)
            | Operation::AddRgb
            | Operation::RemoveRgb
            | Operation::SetCrs { .. }
            | Operation::TransformCrs { .. }
            | Operation::StopIf(_)
            | Operation::Nothing { .. }
            | Operation::Rasterize { .. }
            | Operation::RasterizeTriangulation { .. }
            | Operation::Triangulate { .. }
            | Operation::LoadRaster { .. }
            | Operation::Hulls
            | Operation::LoadMatrix { .. }
            | Operation::TransformWith { .. }
            | Operation::Spikefree { .. }
            | Operation::Focal { .. }
            | Operation::PitFill { .. }
            | Operation::ClassifyWithPtd { .. }
            | Operation::WriteLas { .. }
            | Operation::WriteCog { .. }
            | Operation::WriteVpc { .. }
            | Operation::SamplingVoxel { .. }
            | Operation::SamplingPixel { .. }
            | Operation::SamplingPoisson { .. }
            | Operation::FilterGrid { .. }
            | Operation::KeepLatest { .. }
            | Operation::ClassifyWithIvf { .. }
            | Operation::Sort { .. }
            | Operation::WriteLax { .. }
            | Operation::ClassifyWithCsf { .. }
            | Operation::ClassifyWithSor { .. }
            | Operation::Svd { .. }
            | Operation::ClassifyWithIpf { .. } => {
                if plan.outputs().at_the_end(index).next().is_none() {
                    writes |= (0..plan.chunks().len())
                        .any(|place| plan.outputs().of_chunk(index, place).is_some());
                    continue;
                }
                "it writes one file for the run: with a `*` in its name, and without a VRT, each \
                 chunk has its own"
            }
        };
        let name = pipeline.stage_name(index);
        let name = name.map_or_else(String::new, |name| name.to_string());
        return Err(format!("{name}: {why}"));
    }
    match writes || plan.chunks().is_empty() {
        true => Ok(()),
        false => Err("no stage writes a file for each chunk".into()),
    }
}

/// The first line of the file: of what run it is.
struct OfRun(Value);

impl OfRun {
    fn new(plan: &ReadPlan<'_>, memory: u64) -> Result<Self, String> {
        let pipeline = plan.pipeline();
        let stages = pipeline.stages().iter().enumerate().map(|(index, stage)| {
            let name = stage.operation().algoname();
            json!([name, hash(&pipeline.identity(index))])
        });
        let catalog = pipeline.catalog();
        let options = (
            catalog.buffer,
            catalog.chunk,
            &catalog.noprocess,
            catalog.independent_files,
        );
        let mut files = Vec::new();
        for source in plan.catalog().sources() {
            // Of one on a server what its header or its catalog says is all there is.
            let says = (source.bounds(), source.point_count());
            files.push(of_file(source.location(), &says)?);
        }
        for stage in pipeline.stages() {
            if let Operation::LoadRaster { file, .. } = stage.operation() {
                files.push(of_file(file, &())?);
            }
        }
        let (mut chunks, mut outputs) = (Hash::default(), Hash::default());
        for chunk in plan.chunks().iter() {
            let of = (chunk.index(), chunk.name(), chunk.core(), chunk.piece());
            chunks.add(&of);
            for stage in 0..pipeline.stages().len() {
                let file = plan.outputs().of_chunk(stage, chunk.place());
                outputs.add(&file.map(OutputPath::target));
            }
        }
        Ok(Self(json!({
            "lasrust_checkpoint": FORMAT,
            "version": env!("CARGO_PKG_VERSION"),
            "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            "memory": memory,
            "stages": stages.collect::<Vec<_>>(),
            "options": hash(&options),
            "files": files,
            "chunks": chunks.text(),
            "outputs": outputs.text(),
        })))
    }

    /// Whether a run with this line goes on where one with that line was; else why not.
    fn goes_on_with(&self, that: &Value) -> Result<(), String> {
        let differs = |key: &str| self.0[key] != that[key];
        let text = |value: &Value| value.as_str().unwrap_or("?").to_owned();
        if differs("lasrust_checkpoint") || differs("version") || differs("platform") {
            return Err(format!(
                "it is of lasr {} on {}, and this is {} on {}",
                text(&that["version"]),
                text(&that["platform"]),
                text(&self.0["version"]),
                text(&self.0["platform"])
            ));
        }
        if differs("stages") {
            return Err("the stages of the pipeline are not the same".into());
        }
        if differs("options") {
            return Err(
                "`buffer`, `chunk`, `noprocess` or `independent_files` is not the same".into(),
            );
        }
        if differs("files") {
            let none = Vec::new();
            let [these, those] = [&self.0, that].map(|of| of["files"].as_array().unwrap_or(&none));
            let other = these.iter().zip(those).find(|(this, that)| this != that);
            return Err(match other {
                Some((this, that)) if this[0] == that[0] => {
                    format!("{} has changed since", text(&this[0]))
                }
                Some((this, that)) => {
                    format!("it read {}, and not {}", text(&that[0]), text(&this[0]))
                }
                None => format!("it read {} files, and not {}", those.len(), these.len()),
            });
        }
        if differs("chunks") {
            return Err(format!(
                "it was cut into other chunks, with a memory budget of {} bytes",
                that["memory"]
            ));
        }
        match differs("outputs") {
            true => Err("its outputs have other places".into()),
            false => Ok(()),
        }
    }
}

/// A file that the run reads: its name, as messages show it, and what shows that it is the
/// same.
fn of_file(location: &Location, says: &dyn Debug) -> Result<Value, String> {
    let stamp = match location {
        Location::Local(path) => {
            let stamp = Stamp::of(&path.on_disk());
            Some(stamp.map_err(|error| format!("cannot look at {location}: {error}"))?)
        }
        _ => None,
    };
    Ok(json!([
        location.to_string(),
        hash(&(location, says)),
        stamp.map(|stamp| [stamp.bytes, stamp.modified])
    ]))
}

/// FNV-1a over what `Debug` writes of values, which is the same for one version of lasrust.
/// It tells runs apart that somebody changed by mistake, and is no protection.
struct Hash(u64);

impl Default for Hash {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl fmt::Write for Hash {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
        Ok(())
    }
}

impl Hash {
    fn add(&mut self, value: &dyn Debug) {
        // Writing to it never fails.
        let _ = write!(self, "{value:?};");
    }

    fn text(&self) -> String {
        format!("{:016x}", self.0)
    }
}

fn hash(value: &dyn Debug) -> String {
    let mut hash = Hash::default();
    hash.add(value);
    hash.text()
}
