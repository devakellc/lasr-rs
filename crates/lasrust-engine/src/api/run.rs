//! A run with a thread of its own, its events and its outcome (BN-4).

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::json;

use super::work::{self, Job};
use super::{Info, Location, Options, Pipeline, Points};
use crate::platform::{Interrupt, Signal, block_write_signals, limit_arenas};
use crate::prepare::Prepared;
use crate::printable;
use crate::runner::{Error, caught, note_places};
use lasrust_io::{ByteSources, Environment, HttpSettings};

/// The texts of stages that wait for the caller before the run waits for him.
const MAX_TEXTS: usize = 1000;

/// How often what waits for the caller looks whether a signal came.
const LOOK: Duration = Duration::from_millis(50);

/// How long the end of a run waits for the threads that made its requests. All but those
/// that a stop cannot reach are gone at once ([`ByteSources::end`]).
const LAST: Duration = Duration::from_secs(1);

/// The stack of the thread of a run, that of the first thread of a program.
const STACK: usize = 8 << 20;

/// Something that a run says while it goes on. Its text is what `lasrust` prints for it.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Event {
    /// What a stage such as `info` says, of one or more lines.
    Text(String),
    /// Something to warn of. The report has the warnings too.
    Warning(String),
    /// A chunk that failed while the run goes on, a file that could not be written, or
    /// what ended the run: that is the last of them, and [`Outcome::error`] has it too.
    Error(String),
    /// How far the run has come. A caller that is slow gets fewer of them, one for each
    /// tenth of the chunks at least.
    Progress(Progress),
    /// The points of a chunk, of a stage `callback`. The chunk waits until they are dropped.
    Points(Points),
}

impl Event {
    /// The event as a JSON object, by its `kind`: `docs/schemas/event.schema.json`.
    pub fn to_json(&self) -> String {
        let of_text = |kind, text: &str| json!({ "kind": kind, "text": text });
        let value = match self {
            Self::Text(text) => of_text("text", text),
            Self::Warning(text) => of_text("warning", text),
            Self::Error(text) => of_text("error", text),
            Self::Progress(p) => json!({
                "kind": "progress",
                "percent": p.percent,
                "chunks": p.chunks,
                "of": p.of,
                "points": p.points,
                "bytes": p.bytes,
                "is_last": p.is_last,
            }),
            Self::Points(points) => points.json(),
        };
        value.to_string()
    }
}

/// One line, or those of a stage, without a line end after them and without anything
/// that acts on a terminal.
impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => {
                let lines: Vec<_> = text.lines().map(printable).collect();
                f.write_str(&lines.join("\n"))
            }
            Self::Warning(text) => write!(f, "warning: {}", printable(text)),
            Self::Error(text) => write!(f, "error: {}", printable(text)),
            Self::Progress(p) => write!(
                f,
                "{:.0} %, chunk {} of {}, {} points",
                p.percent.floor(),
                p.chunks,
                p.of,
                p.points
            ),
            Self::Points(points) => write!(
                f,
                "{} points of chunk {}",
                points.len(),
                printable(points.name())
            ),
        }
    }
}

/// How far a run has come.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Progress {
    /// 100 once every file of the run has its name, and less before.
    pub percent: f64,
    /// The chunks that are finished, those that failed included.
    pub chunks: usize,
    /// All chunks.
    pub of: usize,
    /// The points read.
    pub points: u64,
    /// The bytes that came from servers.
    pub bytes: u64,
    /// Whether no other comes: the run went through, or was broken off.
    pub is_last: bool,
}

/// What [`Run::next`] gives.
#[derive(Clone, Debug, PartialEq)]
pub enum Next {
    /// The next event.
    Event(Event),
    /// None came in that time.
    Quiet,
    /// The run has ended, and every event was taken.
    Ended,
}

/// How a run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Kind {
    /// It did all it was asked.
    Completed,
    /// It has a result, a plan or the headers, without all that was asked: chunks failed
    /// while it went on, a file for the result or the report could not be written, or a
    /// source not be read.
    Incomplete,
    /// It was refused before a point was read, and wrote nothing.
    Refused,
    /// An error ended it.
    Failed,
    /// It was stopped.
    Stopped,
}

/// What came of a run.
#[derive(Clone, Debug)]
pub struct Outcome {
    pub(super) kind: Kind,
    pub(super) status: u8,
    pub(super) error: Option<String>,
    pub(super) result: Option<Arc<str>>,
    pub(super) report: Option<Arc<str>>,
    pub(super) plan: Option<Plan>,
    pub(super) info: Option<Info>,
}

impl Outcome {
    pub(super) fn of(kind: Kind, status: u8, error: Option<String>) -> Self {
        Self {
            kind,
            status,
            error,
            result: None,
            report: None,
            plan: None,
            info: None,
        }
    }

    /// How it ended.
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// The exit status that `lasrust` has for it: 0, completed; 1, incomplete or failed; 2,
    /// refused; 128 and the number of a signal, stopped, 130 when the caller did.
    pub fn exit_status(&self) -> u8 {
        self.status
    }

    /// Why it is not [`Completed`](Kind::Completed), in one message: what ended the run,
    /// or how many chunks failed.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The result, the JSON array of `docs/results.md`: of a run that is
    /// [`Completed`](Kind::Completed) or [`Incomplete`](Kind::Incomplete).
    pub fn result(&self) -> Option<&str> {
        self.result.as_deref()
    }

    /// The report, the JSON object of `docs/results.md`: of a run that began, however it
    /// ended.
    pub fn report(&self) -> Option<&str> {
        self.report.as_deref()
    }

    /// The plan, of [`Run::plan`].
    pub fn plan(&self) -> Option<&Plan> {
        self.plan.as_ref()
    }

    /// The headers of the sources, of [`Run::info`].
    pub fn info(&self) -> Option<&Info> {
        self.info.as_ref()
    }
}

/// What a run would read, and how. Its text is that for a person, which `lasrust plan`
/// prints.
#[derive(Clone, Debug)]
pub struct Plan {
    pub(super) text: Arc<str>,
    pub(super) json: Arc<str>,
}

impl Plan {
    /// It as one JSON object, that of `lasrust plan --json`.
    pub fn to_json(&self) -> &str {
        &self.json
    }
}

impl fmt::Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// Where a run stands, which says what a program may do when it is to end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Nothing was created.
    Planning,
    /// It cleans up after itself when it is stopped.
    Running,
    /// All is done but what goes to a pipe.
    Delivering,
    Ended,
}

struct State {
    phase: Phase,
    events: VecDeque<Event>,
    /// How many of them are texts.
    texts: usize,
    /// While the run is planned: the sources, which a stop cancels.
    sources: Option<Arc<ByteSources>>,
    /// Once the run has ended.
    outcome: Option<Outcome>,
}

/// What the thread of a run and its caller share.
pub(crate) struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    /// What the caller asked the run to stop by.
    asked: OnceLock<Signal>,
    /// The signals of the program, for one that listens.
    interrupt: Option<Arc<Interrupt>>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // Whatever it guards is changed in one step.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What asks the run to stop.
    pub(super) fn stopping(&self) -> Option<Signal> {
        let signal = || self.interrupt.as_ref()?.signal();
        self.asked().or_else(signal)
    }

    /// The same without the signals: where nothing is to be cleaned up, the program ends
    /// by them itself.
    pub(super) fn asked(&self) -> Option<Signal> {
        self.asked.get().copied()
    }

    /// Gives an event to the caller. A text waits while too many are there, unless the
    /// run is to stop.
    pub(super) fn tell(&self, event: Event) {
        let mut state = self.lock();
        match &event {
            Event::Text(_) => {
                while state.texts >= MAX_TEXTS && self.stopping().is_none() {
                    let woken = self.changed.wait_timeout(state, LOOK);
                    state = woken.unwrap_or_else(PoisonError::into_inner).0;
                }
                state.texts += 1;
            }
            Event::Progress(new) => {
                let tenth = |p: &Progress| p.chunks * 10 / p.of.max(1);
                if let Some(Event::Progress(last)) = state.events.back_mut()
                    && tenth(last) == tenth(new)
                {
                    *last = *new;
                    return;
                }
            }
            _ => {}
        }
        state.events.push_back(event);
        self.changed.notify_all();
    }

    /// The run begins: from here on it cleans up after itself. Not when it was asked to
    /// stop before.
    pub(super) fn begin(&self) -> Result<(), Signal> {
        let mut state = self.lock();
        if let Some(signal) = self.asked() {
            return Err(signal);
        }
        state.phase = Phase::Running;
        state.sources = None;
        Ok(())
    }

    /// All is done but what goes to pipes.
    pub(super) fn deliver(&self) {
        self.lock().phase = Phase::Delivering;
    }

    fn end(&self, outcome: Outcome) {
        let mut state = self.lock();
        state.phase = Phase::Ended;
        state.sources = None;
        state.outcome = Some(outcome);
        self.changed.notify_all();
    }

    fn stop(&self, signal: Signal) {
        let _ = self.asked.set(signal);
        let sources = self.lock().sources.clone();
        if let Some(sources) = sources {
            sources.cancel();
        }
        self.changed.notify_all();
    }

    /// Calls `then` when the program may end now: nothing of the run is there that it
    /// would have to clean up. The run waits meanwhile, and does not begin.
    pub(crate) fn at_rest(&self, then: impl FnOnce()) {
        let state = self.lock();
        if matches!(state.phase, Phase::Planning | Phase::Delivering) {
            then();
        }
    }
}

/// A run, the making of a plan or the reading of headers, on a thread of its own.
///
/// It can be shared: one thread may wait in [`next`](Self::next) or
/// [`outcome`](Self::outcome) while another calls [`stop`](Self::stop). To drop it stops
/// it and waits until it has ended.
pub struct Run {
    shared: Arc<Shared>,
    /// `None` once it is gone.
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Run {
    /// Runs a pipeline. What is wrong with it, or with the options, comes with the
    /// [`Outcome`].
    pub fn start(pipeline: Pipeline, options: Options) -> Self {
        Self::of(Job::Run, pipeline, options, None)
    }

    /// Plans a run of a pipeline: opens its sources, reads no point and writes nothing.
    /// The [`Outcome`] has the [`Plan`].
    pub fn plan(pipeline: Pipeline, options: Options) -> Self {
        Self::of(Job::Plan, pipeline, options, None)
    }

    /// Reads the headers of sources, files or directories, and no point. The [`Outcome`]
    /// has the [`Info`]. A source that cannot be read does not hide the others: it is
    /// told as an error, and the outcome is [`Incomplete`](Kind::Incomplete).
    pub fn info(sources: &[Location]) -> Self {
        let locations = Location::bound(sources);
        let sources = ByteSources::new(HttpSettings::default(), Environment::from_process());
        let sources = Arc::new(sources);
        let bytes = Arc::clone(&sources);
        Self::with(Some(sources), None, move |shared| {
            work::info(shared, &locations, &bytes)
        })
    }

    /// With the signals of the program and the pool of the process, of a program that has
    /// one run.
    pub(crate) fn of_program(
        is_plan: bool,
        pipeline: Pipeline,
        options: Options,
        interrupt: Option<Arc<Interrupt>>,
    ) -> Self {
        let job = if is_plan { Job::Plan } else { Job::Run };
        Self::of(job, pipeline, options, Some(interrupt))
    }

    fn of(
        job: Job,
        pipeline: Pipeline,
        options: Options,
        program: Option<Option<Arc<Interrupt>>>,
    ) -> Self {
        let is_program = program.is_some();
        // On this thread, whose environment and directory are those of the caller.
        let prepared = options.checked().and_then(|options| {
            let document = (*pipeline.document).clone();
            let prepared = Prepared::of(document, pipeline.file.as_ref(), options, job == Job::Run);
            prepared.map(Arc::new).map_err(|error| error.to_string())
        });
        // The budget is known, no source is open and no thread of the run is there. The
        // allocator of a program that has other work is left alone (D436).
        if is_program && let Ok(prepared) = &prepared {
            limit_arenas(prepared.settings.memory, prepared.settings.threads);
        }
        let sources = prepared.as_ref().ok().map(|p| Arc::clone(&p.sources));
        Self::with(sources, program, move |shared| {
            work::work(shared, prepared, job, is_program)
        })
    }

    /// Does `work` on a thread, for the program that has this one run, with its signals,
    /// or for any other, in which nothing of it stays behind.
    fn with(
        sources: Option<Arc<ByteSources>>,
        program: Option<Option<Arc<Interrupt>>>,
        work: impl FnOnce(&Shared) -> Outcome + Send + 'static,
    ) -> Self {
        // The program ends after it, and does not wait for a server that is silent.
        let left = sources.clone().filter(|_| program.is_none());
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                phase: Phase::Planning,
                events: VecDeque::new(),
                texts: 0,
                sources,
                outcome: None,
            }),
            changed: Condvar::new(),
            asked: OnceLock::new(),
            interrupt: program.flatten(),
        });
        let of_thread = Arc::clone(&shared);
        let work = move || {
            let shared = &*of_thread;
            // For all threads of the run, which are started from this one. On the thread
            // of the caller nothing is written.
            block_write_signals();
            let worked = {
                let _places = note_places();
                caught(|| work(shared))
            };
            if let Some(sources) = left {
                sources.end(LAST);
            }
            shared.end(worked.unwrap_or_else(|error| work::failed(shared, &error)));
        };
        let thread = thread::Builder::new()
            .name("run".into())
            .stack_size(STACK)
            .spawn(work);
        let thread = match thread {
            Ok(thread) => Some(thread),
            Err(error) => {
                shared.end(work::failed(&shared, &Error::Threads(error)));
                None
            }
        };
        Self {
            shared,
            thread: Mutex::new(thread),
        }
    }

    /// Whether the outcome is there, so that [`outcome`](Self::outcome) does not wait for
    /// the run. Events may be left. It does not wait itself.
    pub fn has_ended(&self) -> bool {
        self.shared.lock().phase == Phase::Ended
    }

    pub(crate) fn shared(&self) -> Arc<Shared> {
        Arc::clone(&self.shared)
    }

    /// The next event. It waits for one up to so long, and gives those that are there
    /// also after the end of the run.
    pub fn next(&self, wait: Duration) -> Next {
        let start = Instant::now();
        let mut state = self.shared.lock();
        loop {
            if let Some(event) = state.events.pop_front() {
                if matches!(event, Event::Text(_)) {
                    state.texts -= 1;
                    self.shared.changed.notify_all();
                }
                return Next::Event(event);
            }
            if state.phase == Phase::Ended {
                return Next::Ended;
            }
            let left = wait.saturating_sub(start.elapsed());
            if left.is_zero() {
                return Next::Quiet;
            }
            let woken = self.shared.changed.wait_timeout(state, left);
            state = woken.unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// Asks it to stop, from any thread and at any time, and comes back at once. It
    /// then removes the files that it had begun, and ends as [`Kind::Stopped`], unless it
    /// had ended by then. What it says until its end is to be fetched as before.
    ///
    /// A run that waits for whoever reads a pipe, one that is named as a file of the
    /// result, of the report or of a log, goes on to wait.
    pub fn stop(&self) {
        self.shared.stop(Signal::Interrupt);
    }

    /// Waits for the end, and gives each event until then to `each`, on the calling
    /// thread.
    pub fn wait_with(self, each: impl FnMut(Event)) -> Outcome {
        self.ended(each)
    }

    /// Waits for the end, and can be asked again, from any thread, while another
    /// [stops](Self::stop) the run. The events that nobody took are lost: the texts of
    /// the stages with them, while the warnings are in the report and what ended the run
    /// is here. Who wants them takes them with [`next`](Self::next) until
    /// [`Next::Ended`], and asks for the outcome then.
    pub fn outcome(&self) -> Outcome {
        self.ended(drop)
    }

    /// [`outcome`](Self::outcome), of a run that is not needed after that.
    pub fn wait(self) -> Outcome {
        self.outcome()
    }

    fn ended(&self, mut each: impl FnMut(Event)) -> Outcome {
        loop {
            match self.next(Duration::MAX) {
                Next::Event(event) => each(event),
                Next::Quiet => {}
                Next::Ended => break,
            }
        }
        self.join();
        let outcome = self.shared.lock().outcome.clone();
        // The thread sets it before it ends.
        outcome.unwrap_or_else(|| Outcome::of(Kind::Failed, 1, None))
    }

    /// Waits until the thread is gone. Another that asks meanwhile waits too.
    fn join(&self) {
        let mut thread = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(thread) = thread.take() {
            // It catches its panics.
            let _ = thread.join();
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let has_ended = self.shared.lock().phase == Phase::Ended;
        if !has_ended {
            self.stop();
        }
        self.join();
    }
}

impl fmt::Debug for Run {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let phase = self.shared.lock().phase;
        f.debug_struct("Run").field("phase", &phase).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A panic is the end of its run alone, and the hook of the program hears of it.
    #[test]
    fn a_run_works_after_a_panic() {
        let las = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/synthetic/edges/tiles/west.las"
        );
        let text = format!(
            r#"{{"processing": {{}}, "pipeline": [
                {{"algoname": "build_catalog", "files": [{las:?}]}}, {{"algoname": "reader"}},
                {{"algoname": "summarise"}}]}}"#
        );
        for _ in 0..3 {
            let outcome = Run::with(None, None, |_| panic!("of the test")).wait();
            assert_eq!(outcome.kind(), Kind::Failed);
            let error = outcome.error().unwrap();
            assert!(
                error.contains("of the test") && error.contains("run.rs"),
                "{error}"
            );
            let pipeline = Pipeline::from_text(&text).unwrap();
            let outcome = Run::start(pipeline, Options::default()).wait();
            assert_eq!(outcome.kind(), Kind::Completed, "{:?}", outcome.error());
        }
    }

    /// The events of a caller that takes none until the run has ended.
    #[test]
    fn progress_is_kept_for_each_tenth_of_the_chunks() {
        let run = Run::with(None, None, |shared| {
            for chunks in 0..=200 {
                shared.tell(Event::Progress(Progress {
                    percent: 0.0,
                    chunks,
                    of: 200,
                    points: 0,
                    bytes: 0,
                    is_last: chunks == 200,
                }));
            }
            Outcome::of(Kind::Completed, 0, None)
        });
        while !run.has_ended() {
            thread::sleep(Duration::from_millis(1));
        }
        let mut kept = Vec::new();
        run.wait_with(|event| {
            if let Event::Progress(progress) = event {
                kept.push(progress.chunks);
            }
        });
        let last_of_each = (0..10).map(|tenth| tenth * 20 + 19).chain([200]);
        assert_eq!(kept, Vec::from_iter(last_of_each));
    }

    /// Whoever has the outcome may call `fork`: the thread is gone, and not only done.
    #[test]
    fn the_outcome_waits_for_the_thread() {
        use std::sync::atomic::{AtomicBool, Ordering};

        static IS_GONE: AtomicBool = AtomicBool::new(false);
        struct Slow;
        impl Drop for Slow {
            fn drop(&mut self) {
                thread::sleep(Duration::from_millis(300));
                IS_GONE.store(true, Ordering::SeqCst);
            }
        }
        thread_local!(static LAST: Slow = const { Slow });

        let run = Run::with(None, None, |_| {
            // It is dropped when the thread ends.
            LAST.with(|_| {});
            Outcome::of(Kind::Completed, 0, None)
        });
        assert_eq!(run.outcome().kind(), Kind::Completed);
        assert!(IS_GONE.load(Ordering::SeqCst));
    }

    /// A write that fails ends its run and not the program that has it, where `SIGPIPE`
    /// and `SIGXFSZ` end a program (D441). In a process of its own, since they do so to
    /// all of its threads.
    #[cfg(unix)]
    #[test]
    fn a_write_that_fails_does_not_end_the_process() {
        use std::io::Read;
        use std::process::Command;

        use crate::platform::signal::{writes_are_blocked, writes_end_the_process};

        const DIR: &str = "LASRUST_TEST_WRITES";
        let Some(dir) = std::env::var_os(DIR) else {
            let dir = std::env::temp_dir().join(format!("lasrust-writes-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            // Of 512 or 1,024 bytes, by the shell: less than the file of points.
            let output = Command::new("sh")
                .args(["-c", r#"ulimit -f 4; exec "$0" "$@""#])
                .arg(std::env::current_exe().unwrap())
                .arg("a_write_that_fails_does_not_end_the_process")
                .arg("--nocapture")
                .env(DIR, &dir)
                .output()
                .unwrap();
            std::fs::remove_dir_all(&dir).unwrap();
            let said = String::from_utf8_lossy(&output.stdout);
            let and = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{}: {said}{and}", output.status);
            assert!(said.contains("1 passed"), "{said}");
            return;
        };
        writes_end_the_process();
        let before = writes_are_blocked();
        assert_eq!(before, [false; 2]);
        let dir = std::path::PathBuf::from(dir);
        let las = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/synthetic/pdrf6/dataset.las"
        );
        let run = |processing: &str, stages: &str, options: &str| {
            let text = format!(
                r#"{{"processing": {{{processing}}}, "pipeline": [
                    {{"algoname": "build_catalog", "chunk": 1.5, "files": [{las:?}]}},
                    {{"algoname": "reader"}}, {stages}]}}"#
            );
            let pipeline = Pipeline::from_text(&text).unwrap();
            let mut said = Vec::new();
            let options = Options::from_json(options).unwrap();
            let outcome = Run::start(pipeline, options).wait_with(|event| {
                if !matches!(event, Event::Progress(_)) {
                    said.push(event.to_string());
                }
            });
            assert_eq!(writes_are_blocked(), before);
            (outcome, said)
        };

        // A pipe whose reader goes after the first bytes.
        let summary = r#"{"algoname": "summarise"}"#;
        let pipe = dir.join("pipe");
        assert!(
            Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        for (processing, options) in [
            (r#""log_file": PIPE"#, "{}"),
            (r#""profile_file": PIPE"#, "{}"),
            ("", r#"{"report": PIPE}"#),
            ("", r#"{"result": PIPE}"#),
        ] {
            let name = format!("{pipe:?}");
            let from = pipe.clone();
            let reader = thread::spawn(move || {
                let mut start = [0];
                std::fs::File::open(from).unwrap().read_exact(&mut start)
            });
            let named = |text: &str| text.replace("PIPE", &name);
            let (outcome, said) = run(&named(processing), summary, &named(options));
            reader.join().unwrap().unwrap();
            // A short text has gone into the pipe before the reader went.
            let kinds = [Kind::Completed, Kind::Incomplete];
            assert!(
                kinds.contains(&outcome.kind()),
                "{processing}{options}: {said:?}"
            );
            if processing.contains("log_file") {
                assert!(
                    said.iter().any(|text| text.contains("Broken pipe")),
                    "{said:?}"
                );
            }
        }

        // A file that is larger than the process may write. The signal of macOS is one for
        // the process, which nothing of a run keeps away.
        if cfg!(target_os = "macos") {
            return;
        }
        let output = dir.join("all.las");
        let write = format!(r#"{{"algoname": "write_las", "output": {output:?}}}"#);
        let (outcome, said) = run("", &write, "{}");
        assert_eq!(outcome.kind(), Kind::Failed, "{said:?}");
        assert!(
            outcome.error().unwrap().contains("File too large"),
            "{said:?}"
        );
        assert!(!output.exists());
    }
}
