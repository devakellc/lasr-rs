//! What `lasrust run` and `lasrust plan` share before the first point is read: the
//! options of the command line with their defaults, the files that are read for
//! the plan, and every check of plan time (section 9, EN-10).
//!
//! ```no_run
//! use lasrust_engine::prepare::{Prepared, RunOptions};
//!
//! let prepared = Prepared::read("a.json".as_ref(), RunOptions::default())?;
//! let catalog = prepared.catalog()?;
//! let planned = prepared.plan(&catalog)?;
//! println!("{} chunks", planned.reads.chunks().len());
//! # Ok::<(), lasrust_engine::prepare::Refused>(())
//! ```
//!
//! Each step may wait for the network, and none may be made on a thread of the
//! computation pool (EN-19). Nothing is written, nor created: a program that is
//! told to stop meanwhile may end at once.

use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use lasrust_io::ept::MissingUnits;
use lasrust_io::{ByteSources, Catalog, CatalogOptions, Environment, HttpSettings, Location};

use crate::checkpoint::Checkpoint;
use crate::engine::{RunKind, split_to_fit};
use crate::listing::size;
use crate::output::{OutputError, OutputFiles, OutputPath};
use crate::pipeline::{self, Document, Pipeline, PipelineError};
use crate::platform;
use crate::reads::{ReadError, ReadPlan, ReadSettings};
use crate::runner::{self, Given};

/// The longest document of a pipeline that is read, in bytes (EN-42): some
/// 500,000 files by name.
pub const MAX_PIPELINE_BYTES: u64 = 64 << 20;

/// The least memory budget that can be asked for. Less holds no unit of a real
/// file, and is a number that lacks its suffix.
pub const MIN_MEMORY: u64 = 1 << 20;

/// The highest ceiling of requests in flight that can be asked for: each has a
/// thread of its own.
pub const MAX_IO_CONCURRENCY: usize = 1024;

/// What the command line says of a run (section 9), `None` for what it leaves
/// to the pipeline or to the defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunOptions {
    /// `--threads`: the size of the computation pool, instead of what the
    /// pipeline asks for. As there, 0 is every thread available, and no more
    /// than these are used (EN-6).
    pub threads: Option<usize>,
    /// `--memory`: the budget in bytes (EN-22), [`MIN_MEMORY`] or more.
    pub memory: Option<u64>,
    /// `--io-concurrency`: the ceiling of the requests in flight (IO-6), at most
    /// [`MAX_IO_CONCURRENCY`].
    pub io_concurrency: Option<NonZeroUsize>,
    /// `--temp-dir` (EN-37).
    pub temp_dir: Option<PathBuf>,
    /// `--allow-missing` (IO-17).
    pub allow_missing: bool,
    /// `--keep-going` (EN-44).
    pub keep_going: bool,
    /// `--keep-partial` (EN-39).
    pub keep_partial: bool,
    /// `--report` (EN-49).
    pub report: Option<PathBuf>,
    /// `--result`: the file of the result (EN-9), instead of standard output.
    pub result: Option<PathBuf>,
    /// `--checkpoint` (EN-51), instead of the file that the pipeline names.
    pub checkpoint: Option<PathBuf>,
    /// `--resume`: as if the pipeline said it.
    pub resume: bool,
    /// `--progress` and `--no-progress`, instead of what the pipeline says.
    pub progress: Option<bool>,
}

/// The settings of a run, from its options, its pipeline and the machine.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Settings {
    /// The threads of the pool (EN-18).
    pub threads: NonZeroUsize,
    /// The memory budget in bytes (EN-22).
    pub memory: u64,
    /// What the other runs in the process were given, when the budget is a share of what
    /// they left (D432); 0 otherwise.
    pub given: u64,
    /// Those of remote access, within the budget (EN-23).
    pub http: HttpSettings,
    /// Those of the read plan.
    pub reads: ReadSettings,
    /// Whether the run goes on after a chunk that failed.
    pub keep_going: bool,
    /// Whether progress is shown.
    pub progress: bool,
}

/// What the system says of the machine.
struct Machine {
    /// The threads that can run at once.
    threads: io::Result<NonZeroUsize>,
    /// The memory that the process may use now.
    available: Option<u64>,
    /// What the other runs in the process were given (D432).
    given: u64,
    /// The memory that there is.
    memory: Option<u64>,
}

impl Settings {
    fn new(
        options: &RunOptions,
        pipeline: &Pipeline,
        machine: Machine,
        warnings: &mut Vec<String>,
    ) -> Self {
        let mut of_run = pipeline.options().clone();
        if let Some(threads) = options.threads {
            of_run.ncores = NonZeroUsize::new(threads);
        }
        let (threads, warning) = runner::threads(&of_run, machine.threads);
        warnings.extend(warning.map(|w| w.to_string()));
        if let Some(asked) = options.threads.filter(|&asked| asked > threads.get()) {
            warnings.push(format!(
                "`--threads` asks for {asked} threads, and {threads} can run at once: the run has \
                 {threads}"
            ));
        }
        let memory = options.memory.unwrap_or_else(|| {
            let (memory, warning) =
                runner::default_budget(machine.available, machine.given, MIN_MEMORY);
            warnings.extend(warning.map(|w| w.to_string()));
            memory
        });
        if let (Some(asked), Some(total)) = (options.memory, machine.memory)
            && asked > total
        {
            warnings.push(format!(
                "`--memory` gives {}, more than the {} of this machine: the run may use more than \
                 there is",
                size(asked),
                size(total)
            ));
        }
        let mut http = HttpSettings::default();
        if let Some(ceiling) = options.io_concurrency {
            http.scheduler.ceiling = ceiling.get();
        }
        http.scheduler = http.scheduler.with_budget(memory);
        Self {
            threads,
            memory,
            given: if options.memory.is_none() {
                machine.given
            } else {
                0
            },
            http,
            reads: ReadSettings {
                allow_missing: options.allow_missing,
                threads: Some(threads),
                ..ReadSettings::default()
            },
            keep_going: options.keep_going,
            progress: options.progress.unwrap_or(pipeline.options().progress),
        }
    }
}

/// What a warning of a chunk that needs more than its run has says beside other runs, which
/// were `given` so much (D432). Nothing when the budget is no share.
pub(crate) fn beside_others(given: u64) -> String {
    if given == 0 {
        return String::new();
    }
    format!(
        "; the other runs in this program were given {}: give each run a `memory`",
        size(given)
    )
}

/// Why a run is refused before it reads a point: an exit status of 2 (CL-1).
/// The text is one message, without anything secret (IO-4).
#[derive(Debug)]
#[non_exhaustive]
pub enum Refused {
    /// The file of the pipeline cannot be read, or the catalog not be built.
    Source(lasrust_io::Error),
    /// The file of the pipeline is longer than [`MAX_PIPELINE_BYTES`].
    PipelineTooLong,
    /// The pipeline is wrong.
    Pipeline(PipelineError),
    /// The run cannot be planned.
    Plan(ReadError),
    /// A file that an option names cannot be written.
    Output(OutputError),
    /// The run has no checkpoint, or cannot go on with it.
    Checkpoint(String),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(error) => error.fmt(f),
            Self::PipelineTooLong => write!(
                f,
                "cannot read the pipeline: it is longer than {MAX_PIPELINE_BYTES} bytes; name a \
                 directory or a VPC instead of its files"
            ),
            Self::Pipeline(error) => error.fmt(f),
            Self::Plan(error) => error.fmt(f),
            Self::Output(error) => error.fmt(f),
            Self::Checkpoint(error) => write!(f, "checkpoint: {error}"),
        }
    }
}

impl std::error::Error for Refused {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Source(error) => Some(error),
            Self::PipelineTooLong | Self::Checkpoint(_) => None,
            Self::Pipeline(error) => Some(error),
            Self::Plan(error) => Some(error),
            Self::Output(error) => Some(error),
        }
    }
}

impl From<lasrust_io::Error> for Refused {
    fn from(error: lasrust_io::Error) -> Self {
        Self::Source(error)
    }
}

impl From<PipelineError> for Refused {
    fn from(error: PipelineError) -> Self {
        Self::Pipeline(error)
    }
}

impl From<ReadError> for Refused {
    fn from(error: ReadError) -> Self {
        Self::Plan(error)
    }
}

impl From<OutputError> for Refused {
    fn from(error: OutputError) -> Self {
        Self::Output(error)
    }
}

/// A run whose pipeline and options have been read, and none of its sources.
pub struct Prepared {
    /// The pipeline.
    pub pipeline: Pipeline,
    /// What the command line says.
    pub options: RunOptions,
    /// What follows from both.
    pub settings: Settings,
    /// Opens the sources, with these settings. To cancel the run is to
    /// [`cancel`](ByteSources::cancel) them.
    pub sources: Arc<ByteSources>,
    /// Writes the outputs, by `--temp-dir` and `--keep-partial`.
    pub files: OutputFiles,
    /// The file of the pipeline, which no output may replace.
    inputs: Vec<Location>,
    warnings: Vec<String>,
    /// Its budget, as long as the run is under way.
    _given: Option<Given>,
}

impl Prepared {
    /// Reads the pipeline in the file `path`, whose relative names are those of
    /// the current directory, as in lasR.
    ///
    /// # Errors
    ///
    /// The file cannot be read, holds no pipeline that can be run, or
    /// `--temp-dir` names no directory of this machine.
    pub fn read(path: &Path, options: RunOptions) -> Result<Self, Refused> {
        let document = pipeline::read(&text_of(path)?)?;
        Self::of(document, Some(&Location::local(path)), options, false)
    }

    /// As [`read`](Self::read), of a document that was read, from the file `path` when it
    /// came from one. `is_run` says that it is about to run, and that its budget is not
    /// there for another run until this is dropped.
    ///
    /// # Errors
    ///
    /// `--temp-dir` names no directory of this machine.
    pub fn of(
        document: Document,
        file: Option<&Location>,
        options: RunOptions,
        is_run: bool,
    ) -> Result<Self, Refused> {
        let directory = directory();
        let mut files = OutputFiles::new(options.keep_partial, options.temp_dir.clone())?;
        let Document {
            mut pipeline,
            warnings,
        } = document;
        if let Some(directory) = &directory {
            files = files.starting_in(directory);
            pipeline.start_in(directory);
        }
        let mut warnings: Vec<String> = warnings.iter().map(ToString::to_string).collect();
        let (given, settings) = Given::take(|given| {
            let machine = Machine {
                threads: thread::available_parallelism(),
                available: platform::available_memory(),
                given,
                memory: platform::total_memory(),
            };
            let made = Settings::new(&options, &pipeline, machine, &mut warnings);
            (made.memory, made)
        });
        // A pipe holds nothing that an output could replace.
        let file =
            file.filter(|file| matches!(file, Location::Local(path) if path.on_disk().is_file()));
        Ok(Self {
            sources: Arc::new(ByteSources::new(
                settings.http.clone(),
                Environment::from_process(),
            )),
            inputs: Vec::from_iter(file.cloned()),
            pipeline,
            options,
            settings,
            files,
            warnings,
            _given: is_run.then_some(given),
        })
    }

    /// What was passed over in the pipeline (EN-8), and what the user should
    /// know of the settings.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Builds the catalog of the sources (IO-43 to IO-47).
    ///
    /// # Errors
    ///
    /// Those of [`Catalog::build`]: here one source that cannot be read is
    /// enough (D101).
    pub fn catalog(&self) -> Result<Catalog, Refused> {
        let options = CatalogOptions {
            missing: if self.options.allow_missing {
                MissingUnits::Skip
            } else {
                MissingUnits::Fail
            },
            ..CatalogOptions::default()
        };
        let files = &self.pipeline.catalog().files;
        Ok(Catalog::build_with(files, &self.sources, options)?)
    }

    /// Plans the run, and takes the names of all files that it will write.
    ///
    /// # Errors
    ///
    /// Everything else that is wrong with the run and shows without its points
    /// (EN-10).
    pub fn plan<'c>(&'c self, catalog: &'c Catalog) -> Result<Planned<'c>, Refused> {
        let settings = self.settings.reads;
        let reads = ReadPlan::new(
            &self.pipeline,
            catalog,
            &self.sources,
            settings,
            &self.inputs,
        )?;
        let mut reads = split_to_fit(
            reads,
            RunKind {
                budget: self.settings.memory,
                keep_going: self.settings.keep_going,
            },
            self.settings.threads.get(),
            &self.inputs,
        )?;
        let of_run = self.pipeline.options();
        let checkpoint = (self.options.checkpoint.as_ref()).or(of_run.checkpoint.as_ref());
        let resume = self.options.resume || of_run.resume;
        let (texts, checkpoint) = {
            let mut claims = reads.claims();
            let mut claim = |owner: &str, path: &Option<PathBuf>| {
                let path = path.as_ref();
                path.map(|p| claims.claim_text(owner, p)).transpose()
            };
            let texts = Texts {
                progress: claim("progress_file", &of_run.progress_file)?,
                log: claim("log_file", &of_run.log_file)?,
                profile: claim("profile_file", &of_run.profile_file)?,
                report: claim("--report", &self.options.report)?,
                result: claim("--result", &self.options.result)?,
            };
            (texts, claim("checkpoint", &checkpoint.cloned())?)
        };
        let checkpoint = match checkpoint {
            None if resume => {
                return Err(Refused::Checkpoint("`resume` needs the file of one".into()));
            }
            // What was left out for want of a tile is not done.
            Some(_) if self.options.allow_missing => {
                let why = "it excludes `--allow-missing`".into();
                return Err(Refused::Checkpoint(why));
            }
            None => None,
            Some(file) => {
                let checkpoint = Checkpoint::new(&reads, self.settings.memory, file, resume);
                Some(checkpoint.map_err(Refused::Checkpoint)?)
            }
        };
        if let Some(checkpoint) = &checkpoint {
            reads.set_done(checkpoint.done().clone());
        }
        Ok(Planned {
            prepared: self,
            catalog,
            reads,
            texts,
            checkpoint,
        })
    }
}

/// The current directory, in which the relative names of a run that is started now
/// start. `None` when it cannot be reached by its name, since a directory above it may
/// not be entered or it is gone: then the names are left to the system, which still
/// finds the files, as long as the process stays there.
pub(crate) fn directory() -> Option<Arc<Path>> {
    let directory = std::env::current_dir().ok()?;
    directory.metadata().ok()?;
    Some(directory.into())
}

/// The text in the file of a pipeline, of a bounded length.
pub(crate) fn text_of(path: &Path) -> Result<Vec<u8>, Refused> {
    let failed = |error| {
        Refused::Source(lasrust_io::Error::File {
            path: path.to_owned(),
            range: None,
            error,
        })
    };
    let mut text = Vec::new();
    let file = File::open(path).map_err(failed)?;
    let mut file = file.take(MAX_PIPELINE_BYTES + 1);
    file.read_to_end(&mut text).map_err(failed)?;
    if text.len() as u64 > MAX_PIPELINE_BYTES {
        return Err(Refused::PipelineTooLong);
    }
    Ok(text)
}

/// The files of a run that no stage writes, those that were asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Texts {
    /// `progress_file` (EN-48).
    pub progress: Option<OutputPath>,
    /// `log_file`.
    pub log: Option<OutputPath>,
    /// `profile_file`.
    pub profile: Option<OutputPath>,
    /// `--report` (EN-49).
    pub report: Option<OutputPath>,
    /// `--result` (EN-9).
    pub result: Option<OutputPath>,
}

/// A run that has passed every check of plan time.
pub struct Planned<'c> {
    /// What it was made from.
    pub prepared: &'c Prepared,
    /// Its sources.
    pub catalog: &'c Catalog,
    /// What it reads and writes.
    pub reads: ReadPlan<'c>,
    /// The other files that it writes.
    pub texts: Texts,
    /// Its checkpoint.
    pub checkpoint: Option<Checkpoint>,
}

/// How many of the warnings of the catalog were told.
#[derive(Clone, Copy, Debug)]
pub struct Told(usize);

impl Planned<'_> {
    /// What to warn of before the run starts.
    pub fn first_warnings(&self) -> (Vec<String>, Told) {
        let of_catalog = self.catalog.warnings();
        let mut all: Vec<String> = of_catalog.iter().map(ToString::to_string).collect();
        all.extend(self.reads.warnings().iter().map(ToString::to_string));
        all.extend(self.checkpoint.as_ref().and_then(Checkpoint::warning));
        (all, Told(of_catalog.len()))
    }

    /// What to warn of at its end: what was found since in the sources, what is
    /// counted over them, and what concerns S3 access.
    pub fn last_warnings(&self, told: Told) -> Vec<String> {
        let mut all = self.catalog.warnings().split_off(told.0);
        all.extend(self.catalog.totals());
        all.extend(self.prepared.sources.warnings());
        let of_sources = self.reads.warnings_of_sources();
        let of_sources = of_sources.iter().map(ToString::to_string);
        of_sources
            .chain(all.iter().map(ToString::to_string))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &[u8] = br#"{"processing": {"ncores": [4]}, "pipeline": [
        {"algoname": "build_catalog", "files": ["a.las"]}, {"algoname": "reader"}]}"#;

    /// The text of a pipeline that has no progress.
    const QUIET: &[u8] = br#"{"processing": {"progress": false}, "pipeline": [
        {"algoname": "build_catalog", "files": ["a.las"]}, {"algoname": "reader"}]}"#;

    fn settings(options: RunOptions, threads: usize) -> (Settings, Vec<String>) {
        settings_of(TEXT, options, threads)
    }

    fn settings_of(text: &[u8], options: RunOptions, threads: usize) -> (Settings, Vec<String>) {
        let pipeline = pipeline::read(text).unwrap().pipeline;
        let mut warnings = Vec::new();
        let threads = NonZeroUsize::new(threads);
        let threads = threads.ok_or_else(|| io::Error::other("unknown"));
        let machine = Machine {
            threads,
            available: Some(10 << 30),
            given: 0,
            memory: Some(16 << 30),
        };
        let settings = Settings::new(&options, &pipeline, machine, &mut warnings);
        (settings, warnings)
    }

    #[test]
    fn the_defaults_are_those_of_the_pipeline_and_the_machine() {
        let (settings, warnings) = settings(RunOptions::default(), 8);
        assert_eq!(settings.threads.get(), 4);
        // 60 % of what is available (EN-22).
        assert_eq!(settings.memory, 6 << 30);
        assert_eq!(settings.http.scheduler.max_unit_bytes, 6 << 30);
        assert_eq!(settings.http.scheduler.ceiling, 64);
        assert!(settings.progress && !settings.keep_going && !settings.reads.allow_missing);
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn each_option_sets_what_it_names() {
        let options = RunOptions {
            memory: Some(1 << 30),
            io_concurrency: NonZeroUsize::new(3),
            allow_missing: true,
            keep_going: true,
            progress: Some(false),
            ..RunOptions::default()
        };
        let (settings, _) = settings(options, 8);
        assert_eq!(settings.memory, 1 << 30);
        let scheduler = &settings.http.scheduler;
        assert_eq!(scheduler.max_unit_bytes, 1 << 30);
        assert_eq!(scheduler.reserved_bytes(), 1 << 29);
        assert_eq!(scheduler.ceiling, 3);
        assert!(settings.reads.allow_missing && settings.keep_going && !settings.progress);
    }

    #[test]
    fn progress_is_that_of_the_pipeline_unless_an_option_says() {
        for (asked, shown) in [(None, false), (Some(true), true), (Some(false), false)] {
            let options = RunOptions {
                progress: asked,
                ..RunOptions::default()
            };
            assert_eq!(settings_of(QUIET, options, 1).0.progress, shown);
        }
    }

    /// The machine of these tests has 16 GiB.
    #[test]
    fn a_budget_beyond_the_machine_is_told() {
        for (memory, count) in [(16 << 30, 0), ((16 << 30) + 1, 1)] {
            let options = RunOptions {
                memory: Some(memory),
                ..RunOptions::default()
            };
            let (settings, warnings) = settings(options, 8);
            assert_eq!(settings.memory, memory);
            assert_eq!(warnings.len(), count, "{warnings:?}");
        }
    }

    #[test]
    fn a_pipeline_that_is_too_long() {
        let path = std::env::temp_dir().join(format!("lasrust-long-{}.json", std::process::id()));
        let file = File::create(&path).unwrap();
        file.set_len(MAX_PIPELINE_BYTES + 1).unwrap();
        let too_long = text_of(&path);
        file.set_len(5).unwrap();
        let text = text_of(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(too_long, Err(Refused::PipelineTooLong)));
        assert_eq!(text.unwrap(), [0; 5]);
    }

    /// A relative `--temp-dir` is one of the directory in which the run starts.
    #[test]
    fn scratch_files_have_an_absolute_directory() {
        let options = RunOptions {
            temp_dir: Some("not-there".into()),
            ..RunOptions::default()
        };
        let prepared = Prepared::of(pipeline::read(TEXT).unwrap(), None, options, false).unwrap();
        let expected = std::env::current_dir().unwrap().join("not-there");
        let files = format!("{:?}", prepared.files);
        assert!(files.contains(&format!("{expected:?}")), "{files}");
    }

    /// `--keep-partial` reaches the files that a run creates.
    #[test]
    fn incomplete_files_are_kept_when_asked() {
        let dir = std::env::temp_dir().join(format!("lasrust-prepare-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pipeline = dir.join("p.json");
        let las = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/synthetic/edges/tiles/west.las"
        );
        let text = String::from_utf8(TEXT.to_vec()).unwrap();
        let text = text.replace("a.las", &las.replace('\\', "/"));
        std::fs::write(&pipeline, text).unwrap();
        for keep_partial in [false, true] {
            let options = RunOptions {
                keep_partial,
                report: Some(dir.join("r.json")),
                ..RunOptions::default()
            };
            let prepared = Prepared::read(&pipeline, options).unwrap();
            let catalog = prepared.catalog().unwrap();
            let planned = prepared.plan(&catalog).unwrap();
            drop(
                prepared
                    .files
                    .create(planned.texts.report.as_ref().unwrap()),
            );
            assert_eq!(prepared.files.end().kept.len(), usize::from(keep_partial));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The number of the command line goes before that of the pipeline, by the
    /// same rule: 0 is all there are, and there are no more than these.
    #[test]
    fn threads_of_the_command_line() {
        for (asked, available, threads, warning) in [
            (2, 8, 2, None),
            (8, 8, 8, None),
            (0, 8, 8, None),
            (100, 8, 8, Some("asks for 100 threads, and 8 can")),
            // Their number cannot be told.
            (100, 0, 100, None),
            (0, 0, 1, Some("cannot be told")),
        ] {
            let options = RunOptions {
                threads: Some(asked),
                ..RunOptions::default()
            };
            let (settings, warnings) = settings(options, available);
            assert_eq!(settings.threads.get(), threads, "{asked} of {available}");
            assert_eq!(settings.reads.threads, Some(settings.threads));
            assert_eq!(warnings.len(), usize::from(warning.is_some()));
            if let Some(part) = warning {
                assert!(warnings[0].contains(part), "{warnings:?}");
            }
        }
    }
}
