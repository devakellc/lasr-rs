//! What the handles of the C interface hold, without a pointer of the caller.

use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::process;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use lasrust_engine::api::{Event, InputError, Kind, Next, Options, Outcome, Pipeline, Points, Run};

/// The run goes on.
pub const LASRUST_RUNNING: i32 = -1;
/// It did all it was asked.
pub const LASRUST_COMPLETED: i32 = 0;
/// It has a result, a plan or the headers, without all that was asked.
pub const LASRUST_INCOMPLETE: i32 = 1;
/// It was refused before a point was read.
pub const LASRUST_REFUSED: i32 = 2;
/// An error ended it.
pub const LASRUST_FAILED: i32 = 3;
/// It was stopped.
pub const LASRUST_STOPPED: i32 = 4;

/// No event came in that time.
pub const LASRUST_QUIET: i32 = 0;
/// An event came.
pub const LASRUST_EVENT: i32 = 1;
/// The run has ended, and every event was taken.
pub const LASRUST_ENDED: i32 = 2;

/// A text for C, which ends it at the first zero byte: one within it is U+FFFD instead.
pub(crate) fn c_text(text: &str) -> CString {
    let text = text.replace('\0', "\u{fffd}");
    CString::new(text).expect("no zero byte is left")
}

/// Why there is no pipeline, and where: the line, the column and the stage, from 1, or 0.
pub(crate) struct Refusal {
    pub(crate) error: CString,
    pub(crate) line: u64,
    pub(crate) column: u64,
    pub(crate) stage: u64,
}

impl From<String> for Refusal {
    fn from(error: String) -> Self {
        Self {
            error: c_text(&error),
            line: 0,
            column: 0,
            stage: 0,
        }
    }
}

impl From<InputError> for Refusal {
    fn from(error: InputError) -> Self {
        let number = |n: Option<usize>| n.unwrap_or(0) as u64;
        Self {
            line: number(error.line()),
            column: number(error.column()),
            stage: number(error.stage()),
            ..error.to_string().into()
        }
    }
}

/// A pipeline, or why it is none. It does not change, so that threads can share it, and
/// a process made by `fork` can use it.
pub struct PipelineHandle {
    pipeline: Result<Pipeline, Refusal>,
    /// [`Pipeline::to_json`], or empty when there is none.
    json: CString,
}

impl PipelineHandle {
    pub(crate) fn new(pipeline: Result<Pipeline, Refusal>) -> Self {
        let json = pipeline
            .as_ref()
            .map(|pipeline| c_text(&pipeline.to_json()));
        Self {
            json: json.unwrap_or_default(),
            pipeline,
        }
    }

    pub(crate) fn refusal(&self) -> Option<&Refusal> {
        self.pipeline.as_ref().err()
    }

    pub(crate) fn json(&self) -> Option<&CStr> {
        self.pipeline.is_ok().then_some(self.json.as_c_str())
    }

    /// Starts what `start` makes of the pipeline, with options as JSON.
    pub(crate) fn begin(
        &self,
        options: Option<&str>,
        start: fn(Pipeline, Options) -> Run,
    ) -> Result<Run, String> {
        let pipeline = match &self.pipeline {
            Ok(pipeline) => pipeline.clone(),
            Err(refusal) => return Err(refusal.error.to_string_lossy().into_owned()),
        };
        let options = options.map_or(Ok(Options::default()), Options::from_json);
        Ok(start(pipeline, options.map_err(|error| error.to_string())?))
    }
}

/// How a run ended, in the texts of [`Asked`].
struct End {
    kind: i32,
    texts: [Option<CString>; 7],
}

/// The texts of a run that has ended.
#[derive(Clone, Copy)]
pub(crate) enum Asked {
    Error,
    Result,
    Report,
    PlanJson,
    PlanText,
    InfoJson,
    InfoText,
}

impl End {
    fn of(outcome: &Outcome) -> Self {
        let kind = match outcome.kind() {
            Kind::Completed => LASRUST_COMPLETED,
            Kind::Incomplete => LASRUST_INCOMPLETE,
            Kind::Refused => LASRUST_REFUSED,
            Kind::Stopped => LASRUST_STOPPED,
            // The enumeration can get others: one is added here with the constant for it.
            _ => LASRUST_FAILED,
        };
        let (plan, info) = (outcome.plan(), outcome.info());
        Self {
            kind,
            // In the order of `Asked`.
            texts: [
                outcome.error().map(c_text),
                outcome.result().map(c_text),
                outcome.report().map(c_text),
                plan.map(|plan| c_text(plan.to_json())),
                plan.map(|plan| c_text(&plan.to_string())),
                info.map(|info| c_text(&info.to_json())),
                info.map(|info| c_text(&info.to_string())),
            ],
        }
    }

    fn without_a_run(kind: i32, error: &str) -> Self {
        let mut texts = [const { None }; 7];
        texts[Asked::Error as usize] = Some(c_text(error));
        Self { kind, texts }
    }
}

#[derive(Default)]
struct Events {
    /// Those that were there when somebody asked how the run ended, before they were
    /// taken: [`Run::outcome`] would throw them away.
    kept: VecDeque<Event>,
    /// The text that the caller has of the last one.
    last: CString,
}

/// A run, or why there is none. Everything but the end of its life can be asked by several
/// threads at once.
pub struct RunHandle {
    /// None when it was refused before it began.
    run: Option<Run>,
    /// The process that made it. One that it makes by `fork` has none of its threads.
    process: u32,
    events: Mutex<Events>,
    /// Those of the last event. They are not among the events, which whoever waits for the
    /// next one holds.
    points: Mutex<Option<Points>>,
    end: OnceLock<End>,
}

impl RunHandle {
    pub(crate) fn new(run: Result<Run, String>) -> Self {
        match run {
            Ok(run) => Self::of(Some(run), OnceLock::new()),
            Err(error) => Self::ended(LASRUST_REFUSED, &error),
        }
    }

    /// One that has ended, without a run.
    pub(crate) fn ended(kind: i32, error: &str) -> Self {
        Self::of(None, End::without_a_run(kind, error).into())
    }

    fn of(run: Option<Run>, end: OnceLock<End>) -> Self {
        Self {
            run,
            process: process::id(),
            events: Mutex::default(),
            points: Mutex::default(),
            end,
        }
    }

    /// Whether this process made it.
    pub(crate) fn is_ours(&self) -> bool {
        self.process == process::id()
    }

    fn events(&self) -> MutexGuard<'_, Events> {
        self.events.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn points(&self) -> MutexGuard<'_, Option<Points>> {
        self.points.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Where the values of an attribute are that the last event gives. They stay there until
    /// the next call of [`next`](Self::next).
    pub(crate) fn column(&self, index: usize) -> Option<*const u8> {
        let points = self.points();
        let column = points.as_ref()?.columns().get(index)?;
        let values = column.values();
        (!values.is_empty()).then(|| values.as_ptr())
    }

    /// Waits for the next event, and gives its text to `take`, which stays where it is
    /// until the next call.
    ///
    /// Whoever is in here holds the events, also while it waits: when another asks how a
    /// run ended, that is over, so that this one is back at once, and the events stay in
    /// their order.
    pub(crate) fn next(&self, wait: Duration, take: impl FnOnce(&CStr)) -> i32 {
        if !self.is_ours() {
            return LASRUST_ENDED;
        }
        let mut events = self.events();
        events.last = CString::default();
        // Their chunk goes on: this one could wait for it.
        *self.points() = None;
        let next = match (events.kept.pop_front(), &self.run) {
            (Some(event), _) => Next::Event(event),
            (None, Some(run)) => run.next(wait),
            (None, None) => Next::Ended,
        };
        match next {
            Next::Event(event) => {
                events.last = c_text(&event.to_json());
                if let Event::Points(points) = event {
                    *self.points() = Some(points);
                }
                take(&events.last);
                LASRUST_EVENT
            }
            Next::Quiet => LASRUST_QUIET,
            Next::Ended => LASRUST_ENDED,
        }
    }

    pub(crate) fn stop(&self) {
        if let Some(run) = self.run.as_ref().filter(|_| self.is_ours()) {
            run.stop();
        }
    }

    /// Waits for the end. The events until then are lost.
    pub(crate) fn wait(&self) -> i32 {
        if self.is_ours()
            && let Some(run) = &self.run
            && !run.has_ended()
        {
            // The end does not come before their chunk goes on. The caller still has them.
            if let Some(points) = &*self.points() {
                points.release();
            }
            let outcome = run.outcome();
            self.end.get_or_init(|| End::of(&outcome));
        }
        self.kind()
    }

    /// Does not wait.
    pub(crate) fn kind(&self) -> i32 {
        if !self.is_ours() {
            return LASRUST_FAILED;
        }
        self.end().map_or(LASRUST_RUNNING, |end| end.kind)
    }

    /// A text of a run that has ended.
    pub(crate) fn text(&self, text: Asked) -> Option<&CStr> {
        if !self.is_ours() {
            const FORKED: &CStr =
                c"the run is of the process that made this one by fork: it has no threads here";
            return matches!(text, Asked::Error).then_some(FORKED);
        }
        self.end()?.texts[text as usize].as_deref()
    }

    fn end(&self) -> Option<&End> {
        if let Some(end) = self.end.get() {
            return Some(end);
        }
        let run = self.run.as_ref().filter(|run| run.has_ended())?;
        {
            let mut events = self.events();
            while let Next::Event(event) = run.next(Duration::ZERO) {
                events.kept.push_back(event);
            }
        }
        // It is there, and only the thread, which has no more to do, is waited for.
        let outcome = run.outcome();
        Some(self.end.get_or_init(|| End::of(&outcome)))
    }

    /// Drops it, which stops a run that goes on and waits for its thread. In another process
    /// than its own it is left where it is: `fork` copies no thread, so that the wait would
    /// not end. The memory lost is that process's copy of the handles that were there at the
    /// `fork`, no more with time, and goes with the process; the parent frees its own.
    pub(crate) fn free(self) {
        if !self.is_ours() {
            std::mem::forget(self);
        }
    }

    /// One whose events are there and whose run is not.
    #[cfg(test)]
    pub(crate) fn with_events(events: impl IntoIterator<Item = Event>) -> Self {
        let handle = Self::ended(LASRUST_COMPLETED, "none");
        handle.events().kept.extend(events);
        handle
    }
}

/// What the handles have to be, for all that `docs/c-interface.md` says of threads.
const _: () = {
    const fn shared<T: Send + Sync>() {}
    shared::<PipelineHandle>();
    shared::<RunHandle>();
};
