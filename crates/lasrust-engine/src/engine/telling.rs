//! What a run says while it goes on: progress, logs, warnings (EN-48), and the
//! report of it (EN-49).

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::Settings;
use super::chunk::Counted;
use super::contract::{Message, lock, name};
use crate::output::OutputError;
use crate::progress::{
    ChunkEnd, Done, LogFile, Processing, ProfileFile, Progress, StageTime, Step,
};
use crate::reads::{Mode, ReadPlan};
use crate::report::{MAX_LISTED, RunReport, not_printed, without_secrets};
use crate::runner::Error;

/// A chunk that runs.
#[derive(Debug, Default)]
struct Running {
    /// The number of its thread, the lowest that is free.
    thread: usize,
    start: Duration,
    points: u64,
    stages: Vec<Counted>,
}

struct State {
    progress: Option<Progress>,
    log: Option<LogFile>,
    profile: Option<ProfileFile>,
    done: Done,
    running: BTreeMap<usize, Running>,
    report: RunReport,
    /// Warnings of the run as a whole, whose moment depends on time: the report has
    /// them after those of the chunks.
    of_run: Vec<String>,
    /// How many warnings, those before the run too, and how many failed chunks were
    /// told.
    told: [u64; 2],
}

/// The report of a run that begins.
pub(super) fn begun(plan: &ReadPlan<'_>, settings: &Settings<'_>) -> RunReport {
    let mut report = RunReport::default();
    report.threads = settings.pool.threads().get();
    report.memory_budget = settings.budget;
    report.chunks = plan.chunks().len();
    report.chunks_done_before = plan.done_before().len();
    report.is_streaming = plan.mode() == Mode::Streaming;
    report.squares = plan.squares();
    report.buffer = plan.chunks().buffer().width();
    report.buffer_of_pieces = plan.chunks().width_of_pieces();
    settings.warnings.iter().for_each(|w| report.warning(w));
    report
}

/// Tells the user of a run, for all of its threads.
pub(super) struct Telling<'t, 'c> {
    plan: &'t ReadPlan<'c>,
    tell: &'t (dyn Fn(Message<'_>) + Sync),
    pub(super) start: Instant,
    progress: Option<&'t (dyn Fn(&Step) + Sync)>,
    state: Mutex<State>,
}

impl<'t, 'c> Telling<'t, 'c> {
    /// Starts the files of EN-48.
    pub(super) fn start(
        plan: &'t ReadPlan<'c>,
        settings: &mut Settings<'t>,
        start: Instant,
    ) -> Result<Self, OutputError> {
        let chunks = plan.chunks().len();
        let options = Processing {
            reads_points: plan.mode() != Mode::NoPoints,
            is_streaming: plan.mode() == Mode::Streaming,
            buffer: plan.chunks().buffer().width(),
            buffer_of_pieces: plan.chunks().width_of_pieces(),
            asked: plan.pipeline().catalog().buffer,
            threads: settings.pool.threads(),
            memory: settings.budget,
            chunks,
        };
        let log = settings
            .log_file
            .map(|file| LogFile::create(file, &options));
        let profile = settings.profile_file.map(ProfileFile::create);
        let (log, profile) = (log.transpose()?, profile.transpose()?);
        let file = settings.progress_file.cloned();
        let progress = if file.is_some() || settings.screen.is_some() {
            Some(Progress::start(chunks, file, settings.screen.take())?)
        } else {
            None
        };
        Ok(Self {
            plan,
            tell: settings.tell,
            start,
            progress: settings.progress,
            state: Mutex::new(State {
                progress,
                log,
                profile,
                done: Done::default(),
                running: BTreeMap::new(),
                report: begun(plan, settings),
                of_run: Vec::new(),
                told: [settings.warnings.len() as u64, 0],
            }),
        })
    }

    /// Prints a message beside the progress. It is called with the state locked, so
    /// that two never mix.
    fn print(&self, state: &mut State, message: Message<'_>) {
        let count = match message {
            Message::Text(_) => None,
            Message::Warning(_) => Some(&mut state.told[0]),
            Message::Failed(_) => Some(&mut state.told[1]),
        };
        if let Some(count) = count {
            *count += 1;
            if *count > MAX_LISTED as u64 {
                return;
            }
        }
        self.say(state, message);
    }

    /// The one way out for a message, which loses its secrets here (IO-4).
    fn say(&self, state: &mut State, message: Message<'_>) {
        let (Message::Text(text) | Message::Warning(text) | Message::Failed(text)) = message;
        let text = &*without_secrets(text);
        let message = match message {
            Message::Text(_) => Message::Text(text),
            Message::Warning(_) => Message::Warning(text),
            Message::Failed(_) => Message::Failed(text),
        };
        match &mut state.progress {
            Some(progress) => progress.aside(|| (self.tell)(message)),
            None => (self.tell)(message),
        }
    }

    /// Prints a warning, and adds it to the log. The caller puts it in the report.
    fn warn(&self, state: &mut State, text: &str) {
        self.print(state, Message::Warning(text));
        let logged = state.log.as_ref().map(|log| log.message(text));
        self.wrote(state, logged, |state| state.log = None);
    }

    /// Warns of a file that cannot be written any more, once, and drops it.
    fn wrote(
        &self,
        state: &mut State,
        result: Option<Result<(), OutputError>>,
        drop: impl FnOnce(&mut State),
    ) {
        if let Some(Err(error)) = result {
            drop(state);
            let text = format!("{error}; the run goes on without it");
            self.warn(state, &text);
            state.of_run.push(text);
        }
    }

    /// Passes a message of a stage on, in the order of the chunks.
    pub(super) fn message(&self, message: Message<'_>) {
        let state = &mut *lock(&self.state);
        match message {
            Message::Warning(text) => {
                state.report.warning(&text);
                self.warn(state, text);
            }
            message => self.print(state, message),
        }
    }

    /// Warns of something of the run as a whole.
    pub(super) fn of_run(&self, text: String) {
        let state = &mut *lock(&self.state);
        self.warn(state, &text);
        state.of_run.push(text);
    }

    /// Tells how far the run is, when somebody asked for it.
    fn step(&self, state: &mut State, is_last: bool, is_whole: bool) {
        if state.progress.is_some() || self.progress.is_some() {
            state.done.bytes = fetched(self.plan);
        }
        if let Some(progress) = self.progress {
            progress(&Step {
                done: state.done,
                chunks: self.plan.chunks().len(),
                is_last,
                is_whole,
            });
        }
    }

    fn update(&self, state: &mut State) {
        self.step(state, false, false);
        let Some(progress) = &mut state.progress else {
            return;
        };
        let updated = Some(progress.update(&state.done, self.start.elapsed()));
        // It writes to its file no more, by itself.
        self.wrote(state, updated, |_| {});
    }

    /// A chunk begins.
    pub(super) fn begin(&self, place: usize) {
        let state = &mut *lock(&self.state);
        let used: Vec<usize> = state.running.values().map(|r| r.thread).collect();
        let thread = (0..).find(|n| !used.contains(n)).unwrap_or_default();
        let running = Running {
            thread,
            start: self.start.elapsed(),
            ..Running::default()
        };
        state.running.insert(place, running);
    }

    /// A chunk got points.
    pub(super) fn read(&self, place: usize, points: u64) {
        let state = &mut *lock(&self.state);
        state.done.points += points;
        if let Some(running) = state.running.get_mut(&place) {
            running.points += points;
        }
        self.update(state);
    }

    /// The stages of a chunk went through.
    pub(super) fn stages(&self, place: usize, counted: &[Counted]) {
        if let Some(running) = lock(&self.state).running.get_mut(&place) {
            running.stages = counted.to_vec();
        }
    }

    /// A chunk ended, and the run goes on.
    pub(super) fn ended(&self, place: usize, result: Result<(), &Error>) {
        let state = &mut *lock(&self.state);
        state.done.chunks += 1;
        self.log(state, place, result);
        if let Err(error) = result {
            let text = self.of_chunk(place, error);
            self.print(state, Message::Failed(&text));
        }
        self.update(state);
    }

    /// The lines of a chunk in the log and in the table of the timings.
    fn log(&self, state: &mut State, place: usize, result: Result<(), &Error>) {
        let running = state.running.remove(&place).unwrap_or_default();
        let Some(chunk) = self.plan.chunks().get(place) else {
            return;
        };
        let text = result.map_err(ToString::to_string);
        let is_empty = running.stages.last().is_some_and(|s| s.points_out == 0);
        let end = match &text {
            Err(error) => ChunkEnd::Failed(error),
            Ok(()) if self.plan.done_before().contains_key(&place) => ChunkEnd::DoneBefore,
            Ok(()) if self.plan.stopped_at(&chunk).is_some() => ChunkEnd::Stopped,
            Ok(()) if is_empty && self.plan.mode() != Mode::NoPoints => ChunkEnd::Empty,
            Ok(()) => ChunkEnd::Completed,
        };
        let time = self.start.elapsed().saturating_sub(running.start);
        let logged = (state.log.as_ref())
            .map(|log| log.chunk(chunk.index(), chunk.name(), end, running.points, time));
        self.wrote(state, logged, |state| state.log = None);
        let written = state.profile.as_ref().map(|profile| {
            running.stages.iter().enumerate().try_for_each(|(k, of)| {
                let Some(start) = of.from else {
                    return Ok(());
                };
                profile.stage(&StageTime {
                    stage: &name(self.plan.pipeline(), k).algoname,
                    start,
                    end: of.to,
                    thread: running.thread,
                    chunk: chunk.index(),
                })
            })
        });
        self.wrote(state, written, |state| state.profile = None);
    }

    /// An error with the name of its chunk, for the user.
    pub(super) fn of_chunk(&self, place: usize, error: &Error) -> String {
        let error = shown(error);
        match self.plan.chunks().get(place) {
            Some(chunk) => format!("chunk {}, {}: {error}", chunk.index(), chunk.name()),
            None => error.to_string(),
        }
    }

    /// The chunk whose error ended the run, in the log.
    pub(super) fn last(&self, place: usize, error: &Error) {
        self.log(&mut lock(&self.state), place, Err(error));
    }

    /// The report, once nothing is told of a chunk any more. What
    /// [`message`](Self::message) and [`of_run`](Self::of_run) are told after that
    /// goes into it by [`finish`](Self::finish) alone.
    pub(super) fn report(&self) -> RunReport {
        let state = &mut *lock(&self.state);
        for (told, what) in state.told.into_iter().zip(["warnings", "failed chunks"]) {
            if let Some(text) = not_printed(told, what) {
                self.say(state, Message::Warning(&text));
            }
        }
        state
            .of_run
            .drain(..)
            .for_each(|text| state.report.warning(&text));
        std::mem::take(&mut state.report)
    }

    /// Ends the progress: at 100 when the run is `whole`.
    pub(super) fn finish(&self, whole: bool) {
        let state = &mut *lock(&self.state);
        self.step(state, true, whole);
        let Some(progress) = state.progress.take().filter(|_| whole) else {
            return;
        };
        if let Err(error) = progress.finish(&state.done) {
            self.warn(state, &error.to_string());
        }
    }
}

/// The bytes that came over the network.
fn fetched(plan: &ReadPlan<'_>) -> u64 {
    let total = plan.sources().counts().total;
    total.metadata.bytes + total.points.bytes
}

/// A text for the user, without secrets (IO-4).
pub(super) fn shown(error: &Error) -> String {
    without_secrets(&error.to_string())
}
