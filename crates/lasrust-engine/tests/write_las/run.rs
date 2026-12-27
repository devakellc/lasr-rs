//! A run of a pipeline that writes point clouds, on the engine; or, for batches of
//! any size, on a loop over the stages with the least of a reader, which gives the
//! points to the [`ChunkWriter`]s of the product itself.

use std::num::NonZeroUsize;
use std::path::{MAIN_SEPARATOR_STR, Path, PathBuf};
use std::sync::Arc;

use lasrust_algo::attributes;
use lasrust_algo::removal::{compact, delete_points, mark_removed};
use lasrust_algo::{Descriptors, Mask};
use lasrust_core::PointCloud;
use lasrust_core::flags::BUFFERED;
use lasrust_engine::output::OutputFiles;
use lasrust_engine::pipeline::{self, Operation, Pipeline, Stage};
use lasrust_engine::plan::{Chunk, Place};
use lasrust_engine::platform::Signal;
use lasrust_engine::reads::{ReadPlan, ReadSettings, Reader};
use lasrust_engine::run::TileTimes;
use lasrust_engine::runner::{
    self, Error, Ordered, OrderedSink, Pool, Runner, Spill, WAITING_MEMORY,
};
use lasrust_engine::write_las::{
    ChunkWriter, CopcMemory, LasFile, LasOutput, LasOutputs, MergedEnd, MergedLas,
};
use lasrust_io::{ByteSources, Catalog, Environment, HttpSettings, LocalFile, las};
use serde_json::Value;

use super::engine::{On, on_engine};
use super::{golden, scratch};

/// A directory of one test, removed at its end.
#[derive(Debug)]
pub struct Dir(pub PathBuf);

impl Dir {
    pub fn new() -> Self {
        Self(scratch::fresh_dir(std::env::temp_dir(), "write-las"))
    }

    /// The name of a file in it, as a pipeline holds it.
    pub fn text(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }

    /// The names of what is in it, in their order.
    pub fn names(&self) -> Vec<String> {
        let entries = std::fs::read_dir(&self.0).unwrap();
        let mut names: Vec<String> = entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    pub fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.0.join(name)).unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Called with the place of a chunk before each of its batches, and with that of
/// the batch.
pub type Before<'a> = &'a (dyn Fn(usize, usize) -> Result<(), Error> + Sync);

/// How a pipeline runs.
#[derive(Clone, Copy)]
pub struct How<'a> {
    pub threads: usize,
    /// The points of a batch, for the calls to a [`ChunkWriter`] that are made here;
    /// `None` runs the engine.
    pub batch: Option<u64>,
    pub keep_going: bool,
    /// The memory for the pieces that wait, beside the file for others.
    pub waiting: u64,
    /// That of a COPC file.
    pub copc: CopcMemory,
    pub before: Before<'a>,
    /// The chunk and the batch before which, after `before`, the chunk waits until the
    /// runner has stopped it, which looks for a signal now and then.
    pub until_stopped: Option<(usize, usize)>,
    /// What becomes of a batch before the first stage.
    pub change: &'a (dyn Fn(PointCloud) -> PointCloud + Sync),
    pub interrupted: &'a (dyn Fn() -> Option<Signal> + Sync),
}

impl Default for How<'_> {
    fn default() -> Self {
        Self {
            threads: 2,
            batch: None,
            keep_going: false,
            waiting: WAITING_MEMORY,
            copc: CopcMemory::default(),
            before: &|_, _| Ok(()),
            until_stopped: None,
            change: &|cloud| cloud,
            interrupted: &|| None,
        }
    }
}

/// What a run gave.
#[derive(Debug, Default)]
pub struct Done {
    /// What was said of the files, before the run and after it.
    pub warnings: Vec<String>,
    /// The points that each stage that writes gave its files.
    pub points: Vec<u64>,
    /// The places and the errors of the chunks that failed.
    pub failed: Vec<(usize, String)>,
    /// What ended the run.
    pub error: Option<String>,
}

/// Replaces the names of the directories of the corpus in a pipeline.
pub fn placed(value: &mut Value, out: &Path) {
    match value {
        Value::String(text) => {
            for (name, dir) in [
                ("@TESTDATA@/", golden::path("tests/data")),
                ("@OUT@/", out.to_owned()),
                ("@DATA@/", data().unwrap_or_default()),
            ] {
                if let Some(rest) = text.strip_prefix(name) {
                    let rest = rest.replace('/', MAIN_SEPARATOR_STR);
                    *text = dir.join(rest).to_str().unwrap().to_owned();
                    break;
                }
            }
        }
        Value::Array(all) => all.iter_mut().for_each(|v| placed(v, out)),
        Value::Object(all) => all.values_mut().for_each(|v| placed(v, out)),
        _ => {}
    }
}

/// The large fixtures.
pub fn data() -> Option<PathBuf> {
    std::env::var_os("LASRUST_DATA").map(PathBuf::from)
}

/// The place, the file and the kind of a stage that writes.
type Writing<'a, 'c, 's> = (usize, Option<(&'a Arc<LasFile<'c>>, LasOutput<'a, 's>)>);

/// Plans a pipeline and the files that it writes, and gives them to `then`.
///
/// # Errors
///
/// What was refused before a point was read; those of `then`.
pub fn planned<T>(
    document: &Value,
    then: impl FnOnce(&Pipeline, &ReadPlan<'_>, &LasOutputs<'_>) -> Result<T, String>,
) -> Result<T, String> {
    let text = document.to_string();
    let pipeline = pipeline::read(text.as_bytes()).map_err(|e| e.to_string())?;
    let pipeline = pipeline.pipeline;
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    let catalog = Catalog::build(&pipeline.catalog().files, &sources).map_err(|e| e.to_string())?;
    let settings = ReadSettings::default();
    let reads = ReadPlan::new(&pipeline, &catalog, &sources, settings, &[]);
    let reads = reads.map_err(|e| e.to_string())?;
    let outputs = LasOutputs::new(&reads);
    then(&pipeline, &reads, &outputs.map_err(|e| e.to_string())?)
}

/// Runs a pipeline.
///
/// # Errors
///
/// What was refused before a point was read.
pub fn run(document: &Value, how: How<'_>) -> Result<Done, String> {
    match how.batch {
        Some(batch) => planned(document, |pipeline, reads, outputs| {
            run_planned(pipeline, reads, outputs, how, batch)
        }),
        None => run_engine(document, how),
    }
}

fn run_engine(document: &Value, how: How<'_>) -> Result<Done, String> {
    let on = On {
        threads: how.threads,
        keep_going: how.keep_going,
        interrupted: how.interrupted,
        ..On::default()
    };
    let gave = on_engine(document, on)?;
    let points = |file: &String| {
        let file = LocalFile::open(PathBuf::from(file)).unwrap();
        las::LasFile::open(Arc::new(file)).unwrap().point_count()
    };
    let of_stage = |files: &Vec<String>| files.iter().map(points).sum();
    let failed = gave.ended.failed.iter();
    Ok(Done {
        warnings: gave.warnings,
        points: gave.files.iter().map(of_stage).collect(),
        failed: failed.map(|f| (f.index, f.error.to_string())).collect(),
        error: gave.ended.message,
    })
}

fn run_planned(
    pipeline: &Pipeline,
    reads: &ReadPlan<'_>,
    outputs: &LasOutputs<'_>,
    how: How<'_>,
    batch: u64,
) -> Result<Done, String> {
    let mut done = Done::default();
    let told = outputs.warnings().iter().map(ToString::to_string);
    done.warnings.extend(told);

    let files = OutputFiles::new(false, None).unwrap();
    // The files of the run, and the ordered output of each.
    let stages: Vec<usize> = outputs.stages().collect();
    let planned: Vec<Option<&Arc<LasFile<'_>>>> =
        stages.iter().map(|&s| outputs.merged(s)).collect();
    let mut merged = Vec::new();
    for file in &planned {
        let new = |file: &&Arc<LasFile<'_>>| {
            MergedLas::create_within(file, &files, how.copc, how.keep_going)
        };
        merged.push(
            file.as_ref()
                .map(new)
                .transpose()
                .map_err(|e| e.to_string())?,
        );
    }
    // The outputs write to the files, and the run ends them.
    let mut shared = merged.clone();
    let mut sinks = Vec::new();
    for (writer, file) in shared.iter_mut().zip(&planned) {
        sinks.push(writer.as_mut().zip(*file).map(|(writer, file)| {
            let spill = Spill::new(files.scratch(file.path()).unwrap(), 1 << 30);
            OrderedSink::new(writer, how.waiting, Some(spill))
        }));
    }
    let ordered: Vec<&dyn Ordered> = sinks.iter().flatten().map(|s| s as &dyn Ordered).collect();
    let writing: Vec<Writing<'_, '_, '_>> = stages
        .iter()
        .zip(planned.iter().zip(merged.iter().zip(&sinks)))
        .map(|(&stage, (file, (merged, sink)))| {
            let to = merged.as_ref().zip(sink.as_ref());
            (
                stage,
                file.zip(to.map(|(file, sink)| LasOutput::Run(file, sink))),
            )
        })
        .collect();

    let pool = Pool::separate(NonZeroUsize::new(how.threads).unwrap()).unwrap();
    let mut runner = Runner::new(&pool, 1 << 30);
    runner.keep_going = how.keep_going;
    runner.interrupted = how.interrupted;
    let estimates = vec![1 << 20; reads.chunks().len()];
    let outcome = runner.run(&estimates, &ordered, |chunk| {
        let planned = reads.chunks().get(chunk.place()).unwrap();
        of_chunk(
            pipeline, reads, outputs, &writing, &files, chunk, &planned, how, batch,
        )
    });
    drop(sinks);
    for (_, warnings) in outcome.results.iter().flatten() {
        done.warnings.extend(warnings.iter().cloned());
    }
    let of_stage = |stage: usize| {
        let points = outcome.results.iter().flatten();
        points.map(|(points, _)| points[stage]).sum()
    };
    done.points = (0..stages.len()).map(of_stage).collect();
    done.failed = (outcome.failed.iter())
        .map(|(place, error)| (*place, error.to_string()))
        .collect();
    done.error = outcome.error.map(|failure| failure.error.to_string());
    if done.error.is_none() {
        for (stage, writer) in merged.into_iter().enumerate() {
            let Some(writer) = writer else { continue };
            let end = writer
                .finish(done.points[stage], &pool, &|| Ok(()))
                .map_err(|e| e.to_string())?;
            let warning = match end {
                MergedEnd::Ready(ready) => {
                    let told = ready.warning().into_iter().chain(ready.crowded());
                    done.warnings.extend(told.map(|w| w.to_string()));
                    ready.commit().map_err(|e| e.to_string())?
                }
                MergedEnd::NotWritten(warning) => Some(warning),
            };
            done.warnings.extend(warning.map(|w| w.to_string()));
        }
    }
    Ok(done)
}

#[expect(clippy::too_many_arguments, reason = "what a run knows")]
fn of_chunk(
    pipeline: &Pipeline,
    reads: &ReadPlan<'_>,
    outputs: &LasOutputs<'_>,
    writing: &[Writing<'_, '_, '_>],
    files: &OutputFiles,
    chunk: &runner::Chunk<'_>,
    planned: &Chunk,
    how: How<'_>,
    batch: u64,
) -> Result<(Vec<u64>, Vec<String>), Error> {
    let stage = |error: String| Error::Stage(error.into());
    let mut own = Vec::new();
    for (index, to) in writing {
        own.push(match to {
            Some(_) => None,
            None => {
                let file = outputs.of_chunk(reads, *index, planned);
                file.map_err(|e| stage(e.to_string()))?
            }
        });
    }
    let mut writers = Vec::new();
    for ((index, to), own) in writing.iter().zip(own) {
        let writer = match (to, own) {
            (Some((file, to)), _) => Some((ChunkWriter::new(Arc::clone(file)), *to)),
            (None, Some(file)) => {
                let writer = ChunkWriter::within(file, how.copc);
                Some((writer, LasOutput::Chunk(files)))
            }
            // A chunk that does not come to the stage.
            (None, None) => None,
        };
        writers.push((*index, writer));
    }
    if reads.reads(planned) {
        let stopped = reads.stopped_at(planned).unwrap_or(usize::MAX);
        let mut number = 0;
        batches(pipeline, reads, planned, batch, &mut |mut cloud| {
            (how.before)(chunk.place(), number)?;
            let waits = std::time::Instant::now();
            while how.until_stopped == Some((chunk.place(), number)) {
                chunk.check()?;
                assert!(waits.elapsed().as_secs() < 60, "nothing stops the chunk");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            number += 1;
            cloud = (how.change)(cloud);
            for (index, stage) in pipeline.stages().iter().enumerate().take(stopped) {
                let writer = writers.iter_mut().find(|(at, _)| *at == index);
                match writer {
                    Some((_, Some((writer, to)))) => {
                        writer.add(chunk, *to, &cloud, TileTimes::default())?
                    }
                    Some((_, None)) => {}
                    None => chunk.compute(|| match pipeline.moves_by(index) {
                        Some(matrix) => matrix.apply(&mut cloud).unwrap(),
                        None => apply(stage, &mut cloud),
                    })?,
                }
            }
            Ok(())
        })?;
    }
    let mut points = Vec::new();
    let mut ready = Vec::new();
    for (_, writer) in writers {
        let end = writer.map(|(writer, to)| writer.end(chunk, to, TileTimes::default()));
        let end = end.transpose()?;
        points.push(end.as_ref().map_or(0, |end| end.points));
        ready.extend(end.and_then(|end| end.file));
    }
    let mut warnings = Vec::new();
    for file in ready {
        warnings.extend(file.commit()?.map(|w| w.to_string()));
    }
    Ok((points, warnings))
}

/// Reads the points of a chunk that the reader keeps, source by source, with
/// every attribute and in the order of the files.
fn batches(
    pipeline: &Pipeline,
    reads: &ReadPlan<'_>,
    chunk: &Chunk,
    batch: u64,
    take: &mut dyn FnMut(PointCloud) -> Result<(), Error>,
) -> Result<(), Error> {
    let stage = |error: String| Error::Stage(error.into());
    let reader = pipeline.stages().iter();
    let filter = reader.filter_map(|s| s.filter().of_reader()).next();
    let schema = reads
        .chunk_schema(chunk)
        .map_err(|e| stage(e.to_string()))?;
    let mut places = Vec::new();
    for (at, source) in chunk.sources().iter().enumerate() {
        let open = reads
            .source(source.index)
            .map_err(|e| stage(e.to_string()))?;
        let file = match open.reader() {
            Reader::Plain(plain) => &**plain.file(),
            Reader::Copc(copc) => copc.las(),
            Reader::Ept(_) => panic!("only the engine reads EPT datasets"),
        };
        let conversion = &schema.schema.sources()[schema.before + at];
        let [x, y, _] = file.schema().coordinates();
        let test = chunk.test(source.index, [x, y]);
        let selected = file.select(&conversion.selection());
        let mut start = 0;
        while start < file.point_count() {
            let end = file.point_count().min(start + batch);
            let mut cloud = file.read(start..end, &selected)?;
            *cloud.header_mut() = file.cloud_header()?;
            test.places(cloud.x(), cloud.y(), &mut places);
            for (flags, place) in cloud.flags_mut().iter_mut().zip(&places) {
                if *place != Place::Core {
                    *flags |= BUFFERED;
                }
            }
            if filter.is_none_or(|filter| filter.is_empty()) {
                // Points that the chunk does not keep are not converted. A filter
                // counts them.
                mark_removed(
                    &mut cloud,
                    &Mask::from_fn(places.len(), |i| places[i] == Place::Dropped),
                );
                compact(&mut cloud).unwrap();
                places.retain(|place| *place != Place::Dropped);
            }
            let mut cloud = conversion.convert(cloud)?;
            let kept = filter.map(|filter| filter.evaluate(&cloud, start));
            let gone = Mask::from_fn(cloud.len(), |i| {
                places[i] == Place::Dropped || kept.as_ref().is_some_and(|m| !m.contains(i))
            });
            mark_removed(&mut cloud, &gone);
            compact(&mut cloud).unwrap();
            start = end;
            if !cloud.is_empty() {
                take(cloud)?;
            }
        }
    }
    Ok(())
}

/// Does a stage that writes nothing to the points of a batch.
pub fn apply(stage: &Stage, cloud: &mut PointCloud) {
    let filter = stage.filter().of_stage();
    let all = Descriptors::AllRead;
    let schema = cloud.schema();
    let change = match stage.operation() {
        Operation::DeletePoints => {
            delete_points(cloud, filter.unwrap());
            compact(cloud).unwrap();
            return;
        }
        Operation::EditAttribute { attribute, value } => {
            let filter = filter.filter(|filter| !filter.is_empty());
            let mask = filter.map(|filter| filter.evaluate(cloud));
            attributes::edit_attribute(cloud, attribute, *value, mask.as_ref()).unwrap();
            return;
        }
        Operation::AddAttribute(added) => attributes::plan_add(schema, added, all).unwrap(),
        Operation::RemoveAttributes(names) => attributes::plan_remove(schema, names, all).unwrap(),
        Operation::KeepAttributes(names) => attributes::plan_keep(schema, names, all).unwrap(),
        Operation::AddRgb => attributes::plan_add_rgb(schema),
        Operation::RemoveRgb => attributes::plan_remove_rgb(schema),
        _ => return,
    };
    change.apply(cloud).unwrap();
}
