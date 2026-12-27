//! The end of a run: what it gives, its last warnings, and its report (EN-9,
//! EN-49).

use std::collections::BTreeSet;
use std::fmt;
use std::time::Instant;

use lasrust_io::MAX_OPEN_FILES;

use super::chunk::{Counted, is_of_output};
use super::contract::name;
use super::telling::{Telling, begun, shown};
use super::{Message, Settings};
use crate::output::{Leftovers, OutputPath, write_text};
use crate::reads::ReadPlan;
use crate::report::{Outcome, RunReport, StageReport, Volume, not_printed};
use crate::result::{StageResult, to_json};
use crate::run::RunOutcome;
use crate::runner::{Error, Failure, Peak, Warning};

/// A chunk that failed while the run went on (EN-44).
#[derive(Debug)]
pub struct FailedChunk {
    /// Its index ([`Chunk::index`](crate::plan::Chunk::index)).
    pub index: usize,
    /// Its name.
    pub name: String,
    /// Why.
    pub error: Error,
    /// The names of the files that it had committed by then, which are there, whole,
    /// and in no result.
    pub files: Vec<String>,
}

/// The message for the user.
impl fmt::Display for FailedChunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            index, name, error, ..
        } = self;
        write!(f, "chunk {index}, {name}: {}", shown(error))
    }
}

/// How a run ended. Everything that it tells while it goes on, and its last warnings,
/// went to [`Settings::tell`]; what is here is for the caller to tell, but for the
/// failed chunks, each of which was told when it failed.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct Ended {
    /// What the stages return, in the order of the pipeline (EN-9); empty when an
    /// error ended the run.
    pub results: Vec<StageResult>,
    /// What ended the run early.
    pub error: Option<Failure>,
    /// The message of that error, with the chunk that it is of.
    pub message: Option<String>,
    /// The chunks that failed while the run went on, in their order.
    pub failed: Vec<FailedChunk>,
    /// The report, which was written when it has a file, unless `unwritten` says that
    /// it was not.
    pub report: RunReport,
    /// What the run left that is no output.
    pub leftovers: Leftovers,
    /// The result or the report that could not be written, each as its message.
    pub unwritten: Vec<String>,
}

impl Ended {
    /// A run that did not begin. Its report is written all the same: that of an
    /// earlier run may be there.
    pub(super) fn before(
        plan: &ReadPlan<'_>,
        settings: &Settings<'_>,
        start: Instant,
        error: Error,
    ) -> Self {
        let message = shown(&error);
        if let Some(text) = not_printed(settings.warnings.len() as u64, "warnings") {
            (settings.tell)(Message::Warning(&text));
        }
        let mut report = begun(plan, settings);
        report.outcome = Outcome::Failed(message.clone());
        let mut ended = Self {
            error: Some(Failure { chunk: None, error }),
            message: Some(message),
            leftovers: settings.files.end(),
            ..Self::default()
        };
        ended.reported(report, settings, start);
        ended
    }

    /// Takes the report, and writes it when it has a file, which it then gives.
    fn reported<'s>(
        &mut self,
        mut report: RunReport,
        settings: &Settings<'s>,
        start: Instant,
    ) -> Option<&'s OutputPath> {
        report.time = start.elapsed();
        report.syncing = settings.files.time_of_syncs();
        let written = settings.report_file.filter(|file| {
            let written = write_text(file, &report.to_json());
            let written = written.map_err(|error| self.unwritten.push(error.to_string()));
            written.is_ok()
        });
        self.report = report;
        written
    }
}

/// The warnings that come while the points are read.
pub(super) struct LateWarnings {
    /// Those that the catalog had before.
    of_catalog: usize,
}

impl LateWarnings {
    pub(super) fn before(plan: &ReadPlan<'_>) -> Self {
        Self {
            of_catalog: plan.catalog().warnings().len(),
        }
    }

    /// What the run found, once nothing is read any more.
    fn after(&self, plan: &ReadPlan<'_>) -> Vec<String> {
        let of_sources = plan.warnings_of_sources();
        let mut all: Vec<String> = of_sources.iter().map(ToString::to_string).collect();
        let catalog = plan.catalog();
        let mut late = catalog.warnings();
        late.drain(..self.of_catalog.min(late.len()));
        late.extend(catalog.totals());
        late.extend(plan.sources().warnings());
        all.extend(late.iter().map(ToString::to_string));
        for (source, pages, points) in plan.missing_pages() {
            all.push(format!(
                "{}: {} pages of its COPC hierarchy could not be read and are left out, with all \
                 that they list: {points} of the points that its header counts are in no page \
                 that was read",
                catalog.sources()[source].location(),
                pages.count()
            ));
        }
        if let Some(most) = lasrust_io::open_files_lowered() {
            all.push(format!(
                "the system lets this process hold {most} local files open for reading, less than \
                 the {MAX_OPEN_FILES} that it asks for: files are closed and opened again, which \
                 takes time when a run reads many; a higher limit of open files (`ulimit -n`) \
                 helps"
            ));
        }
        all
    }
}

/// Ends a run, well or not.
pub(super) struct Closing<'t, 'c> {
    plan: &'t ReadPlan<'c>,
    telling: &'t Telling<'t, 'c>,
    settings: &'t Settings<'t>,
    late: LateWarnings,
    /// From before the first read until the stages have ended: what they do after the
    /// last chunk takes memory too.
    pub(super) peak: Peak,
    pub(super) results: Vec<StageResult>,
    ran: Option<RunOutcome<()>>,
    counted: Vec<Counted>,
}

impl<'t, 'c> Closing<'t, 'c> {
    pub(super) fn new(
        plan: &'t ReadPlan<'c>,
        telling: &'t Telling<'t, 'c>,
        settings: &'t Settings<'t>,
        late: LateWarnings,
    ) -> Self {
        Self {
            plan,
            telling,
            settings,
            late,
            peak: Peak::start(),
            results: Vec::new(),
            ran: None,
            counted: Vec::new(),
        }
    }

    /// Takes what the runner and the stages say of the chunks.
    pub(super) fn ran(&mut self, outcome: RunOutcome<()>, counted: &[Counted]) {
        self.ran = Some(outcome);
        self.counted = counted.to_vec();
    }

    pub(super) fn end(mut self, error: Option<Failure>) -> Ended {
        let (plan, telling, settings) = (self.plan, self.telling, self.settings);
        // The last read and the last commit are behind, or are ended here.
        let leftovers = settings.files.end();
        let message = error.as_ref().map(|failure| match failure.chunk {
            Some(place) => {
                telling.last(place, &failure.error);
                telling.of_chunk(place, &failure.error)
            }
            None => shown(&failure.error),
        });
        let message = message.map(|message| match &error {
            Some(failure) if is_of_output(&failure.error) => message + &self.files_there(),
            _ => message,
        });
        let mut ran = self.ran.take();
        // That of the chunks too, which were looked at as they ran.
        let of_chunks = ran.as_ref().and_then(|ran| ran.outcome.peak_memory);
        let peak = self.peak.end().max(of_chunks);
        let of_runner = ran.iter().flat_map(|ran| &ran.outcome.warnings);
        of_runner.for_each(|warning| telling.of_run(warning.to_string()));
        let budget = settings.budget;
        // Of a program that has other work than its run, or several, the peak is not that
        // of the run (D436).
        let is_program = !settings.pool.is_own();
        if let Some(peak) = peak.filter(|&peak| is_program && peak > budget) {
            let threads = settings.pool.threads();
            let warning = Warning::BeyondBudget {
                peak,
                budget,
                threads,
            };
            telling.of_run(warning.to_string());
        }
        if let Some(ran) = &ran {
            for (&source, strays) in &ran.strays {
                if strays.stripped > 0 {
                    let source = plan.catalog().sources()[source].location();
                    telling.of_run(format!(
                        "{source}: {} of its points belong to chunks of other files, which lack \
                         some of its attributes, and lost these: they lie outside the box that \
                         the file declares",
                        strays.stripped
                    ));
                }
            }
        }
        (self.late.after(plan).into_iter()).for_each(|warning| telling.of_run(warning));

        let mut report = telling.report();
        report.outcome = match (&error, &message) {
            (Some(failure), _) if let Error::Interrupted(signal) = failure.error => {
                Outcome::Interrupted((!(settings.is_stopped)()).then_some(signal))
            }
            (_, Some(message)) => Outcome::Failed(message.clone()),
            _ => Outcome::Completed,
        };
        self.fill(&mut report, ran.as_ref());
        report.peak_memory = peak;
        leftovers
            .kept
            .iter()
            .for_each(|file| report.partial_file(file));

        let failed = ran
            .as_mut()
            .map(|ran| std::mem::take(&mut ran.outcome.failed));
        let stages = 0..plan.pipeline().stages().len();
        let files_of = |place| -> Vec<String> {
            let files = (stages.clone()).filter_map(|stage| plan.outputs().of_chunk(stage, place));
            let named = files.filter(|file| settings.files.is_named(file));
            named.map(|file| file.name().to_owned()).collect()
        };
        let mut of_failed = BTreeSet::new();
        let failed = failed.into_iter().flatten().filter_map(|(place, error)| {
            of_failed.insert(place);
            let chunk = plan.chunks().get(place)?;
            Some(FailedChunk {
                index: chunk.index(),
                name: chunk.name().to_owned(),
                error,
                files: files_of(place),
            })
        });
        let failed: Vec<FailedChunk> = failed.collect();
        for chunk in &failed {
            report.failed_chunk(chunk.index, &chunk.name, &chunk.error, &chunk.files);
        }
        if let Some(failure) = &error {
            // What the run gave names to before it ended is there, and in no result (D454).
            // The files of a chunk that failed are with the chunk.
            of_failed.extend(failure.chunk);
            let first = settings.files.first_of_chunks();
            let places = plan.chunks().iter().map(|chunk| chunk.place());
            for place in places.filter(|place| !of_failed.contains(place)) {
                for stage in stages.clone() {
                    if let Some(file) = plan.outputs().of_chunk(stage, place)
                        && (first.contains(&(place, stage)) || settings.files.is_named(file))
                    {
                        report.new_file(file.name());
                    }
                }
            }
            report.other_new_files(settings.files.of_chunks() - first.len());
            let chunk = failure.chunk.and_then(|place| plan.chunks().get(place));
            if let Some(chunk) = chunk {
                let files = files_of(chunk.place());
                if settings.keep_going || !files.is_empty() {
                    report.failed_chunk(chunk.index(), chunk.name(), &failure.error, &files);
                }
            }
            let files = stages.clone().flat_map(|k| plan.outputs().at_the_end(k));
            let files = files.filter(|(_, file)| settings.files.is_named(file));
            files.for_each(|(_, file)| report.new_file(file.name()));
        }
        let mut ended = Ended {
            results: self.results,
            error,
            message,
            failed,
            report: RunReport::default(),
            leftovers,
            unwritten: Vec::new(),
        };
        let mut result = settings.result_file.filter(|_| ended.error.is_none());
        if let Some(file) = result
            && let Err(error) = write_text(file, &to_json(&ended.results))
        {
            let message = error.to_string();
            report.warning(&message);
            ended.unwritten.push(message);
            result = None;
        }
        let of_names = |also| {
            let failed = settings.files.sync_names(also).into_iter();
            failed.map(|error| error.to_string()).collect::<Vec<_>>()
        };
        for message in of_names(result) {
            report.warning(&message);
            telling.of_run(message);
        }
        if let Some(file) = ended.reported(report, settings, telling.start) {
            // Too late for the report.
            of_names(Some(file))
                .into_iter()
                .for_each(|message| telling.of_run(message));
        }
        // So that who waits for 100 finds every file (D207).
        telling.finish(ended.error.is_none() && ended.unwritten.is_empty());
        ended
    }

    /// The files of chunks that are there when the run ends because one could not be
    /// written, for its message (D419); empty when it writes none.
    fn files_there(&self) -> String {
        let (plan, files) = (self.plan, self.settings.files);
        let stages = 0..plan.pipeline().stages().len();
        let places = plan.chunks().iter().map(|chunk| chunk.place());
        let outputs = places.flat_map(|place| {
            (stages.clone()).filter_map(move |stage| plan.outputs().of_chunk(stage, place))
        });
        let mut outputs = outputs.peekable();
        if outputs.peek().is_none() {
            return String::new();
        }
        // Those of the chunk that failed, and what was written in its turn.
        let others = outputs.filter(|file| files.is_named(file)).count();
        match files.of_chunks() + others {
            0 => "; the run ends, and no file of a chunk is there".into(),
            1 => "; the run ends, and one file of a chunk is there".into(),
            count => format!("; the run ends, and {count} files of chunks are there"),
        }
    }

    /// The numbers of the report.
    fn fill(&self, report: &mut RunReport, ran: Option<&RunOutcome<()>>) {
        let plan = self.plan;
        let sources = plan.catalog().sources();
        report.io = plan.sources().counts();
        for (source, pages, _) in plan.missing_pages() {
            report.missing_pages(sources[source].location(), &pages);
        }
        for source in sources {
            if let Some(dataset) = source.ept() {
                report.skipped_units(&dataset.skipped());
            }
        }
        let Some(ran) = ran else { return };
        report.estimated = Volume {
            points_decoded: Some(ran.expected.decoded),
            points_kept: Some(ran.expected.kept.round() as u64),
            bytes: Some(ran.expected.bytes),
            chunk_memory: Some(ran.expected.memory),
        };
        // The system reads local files, and nobody counts their bytes.
        let is_remote = sources.iter().all(|source| source.location().is_remote());
        let total = &report.io.total;
        let first = plan.reader();
        report.measured = Volume {
            points_decoded: Some(ran.decoded.points),
            points_kept: first.and_then(|k| Some(self.counted.get(k)?.points_out)),
            bytes: is_remote.then_some(total.points.bytes),
            chunk_memory: None,
        };
        let stages = self
            .counted
            .iter()
            .enumerate()
            .map(|(k, counted)| StageReport {
                stage: name(plan.pipeline(), k),
                time: counted.time,
                points_in: if Some(k) == first {
                    ran.decoded.points
                } else {
                    counted.points_in
                },
                points_out: counted.points_out,
            });
        report.stages = stages.collect();
        for (&source, strays) in &ran.strays {
            let location = sources[source].location();
            report.outside_bounds(source, location, strays.outside, strays.lost);
        }
    }
}
