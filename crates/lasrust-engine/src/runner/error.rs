//! Why a chunk, or the run, ended early (EN-43).

use std::any::Any;
use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::panic;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once, PoisonError};
use std::thread::{self, ThreadId};

use lasrust_io::literal_message;

use crate::platform::Signal;

/// What ends a chunk, and the run with it unless it keeps going
/// ([`concerns_run`](Self::concerns_run)).
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// A source could not be read, or an output not be written.
    Io(lasrust_io::Error),
    /// A source could not be opened, for its own damage: each chunk that reads it
    /// has the same error.
    Unopened(Arc<lasrust_io::Error>),
    /// What a stage says of its chunk.
    Stage(Box<dyn std::error::Error + Send + Sync>),
    /// An error of a caller that is not of one chunk, and ends the run also when
    /// it keeps going.
    Run(Box<dyn std::error::Error + Send + Sync>),
    /// A panic in the work of a chunk or in an output, a defect of lasrust.
    Panicked {
        /// The file, line and column in the code, when they are known.
        place: Option<String>,
        /// The text of the panic, when it is a literal of the code.
        message: String,
    },
    /// The spill file of an ordered output (EN-37) could not be read. The cause
    /// names its directory.
    Spill(io::Error),
    /// The system gives no thread.
    Threads(io::Error),
    /// The runner was called as it may not be, a defect of lasrust.
    Misused(&'static str),
    /// A signal asked the program to stop (EN-45).
    Interrupted(Signal),
    /// The chunk was told to stop, because the run ends for another reason.
    /// [`Chunk::check`](super::Chunk::check) gives it, and the runner drops it.
    Stopped,
}

impl Error {
    /// Whether the run ends with this error, also when it goes on after the
    /// failure of a chunk (EN-44): what [`lasrust_io::Error::concerns_run`] says
    /// of a source, and everything here that is not of the points of a chunk.
    pub fn concerns_run(&self) -> bool {
        match self {
            Self::Io(error) => error.concerns_run(),
            Self::Unopened(error) => error.concerns_run(),
            Self::Stage(_) | Self::Panicked { .. } => false,
            Self::Run(_)
            | Self::Spill(_)
            | Self::Threads(_)
            | Self::Misused(_)
            | Self::Interrupted(_)
            | Self::Stopped => true,
        }
    }

    /// The exit status of a program whose run ended with this error (CL-1).
    pub fn exit_status(&self) -> u8 {
        match self {
            Self::Interrupted(signal) => signal.exit_status(),
            _ => 1,
        }
    }

    /// The error of a panic, from what `catch_unwind` gives and what
    /// [`panics_so_far`] gave before it.
    pub(super) fn panicked(payload: &(dyn Any + Send), since: u64) -> Self {
        Self::Panicked {
            place: take_place(&text(payload), since),
            message: literal_message(payload),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::Unopened(error) => error.fmt(f),
            Self::Stage(error) | Self::Run(error) => error.fmt(f),
            Self::Panicked { place, message } => write!(
                f,
                "internal error, a defect of lasrust to be reported: a panic at {}: {message}",
                place.as_deref().unwrap_or("an unknown place")
            ),
            Self::Spill(error) => {
                write!(f, "what waited for its turn in an output is lost: {error}")
            }
            Self::Threads(error) => write!(f, "no thread can be started: {error}"),
            Self::Misused(how) => {
                write!(
                    f,
                    "internal error, a defect of lasrust to be reported: {how}"
                )
            }
            Self::Interrupted(signal) => f.write_str(match signal {
                Signal::Interrupt => "the run was interrupted",
                Signal::Terminate => "the run was told to terminate",
                Signal::HangUp => "the run was stopped, since its terminal was closed",
                Signal::ProcessorTime => {
                    "the run was stopped, since it reached the soft limit of the system on \
                     its processor time (`ulimit -S -t`)"
                }
            }),
            Self::Stopped => f.write_str("the chunk was stopped, since the run ends"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => error.source(),
            Self::Unopened(error) => error.source(),
            Self::Stage(error) | Self::Run(error) => error.source(),
            Self::Spill(error) | Self::Threads(error) => Some(error),
            _ => None,
        }
    }
}

impl From<lasrust_io::Error> for Error {
    fn from(error: lasrust_io::Error) -> Self {
        Self::Io(error)
    }
}

/// A panic of a run.
struct Panic {
    /// Its number among those that were noted.
    number: u64,
    thread: ThreadId,
    text: String,
    place: String,
}

/// The panics that were noted. Only the hook of a panic is told its place. What
/// catches a panic mostly does so on the thread that panicked, and finds it by
/// that. A panic in a loop of rayon can be on another thread of the pool, which
/// hands it on: then the text finds it.
///
/// A loop hands on one panic of several, and the others stay here. So only those
/// count that came since the job began, and what is found can be of another job
/// only when that ran at the same time and has the same text.
struct Panics {
    /// The last ones, none when no run goes on.
    last: VecDeque<Panic>,
    /// The runs that go on.
    runs: usize,
}

static PANICS: Mutex<Panics> = Mutex::new(Panics {
    last: VecDeque::new(),
    runs: 0,
});
/// How many were noted. It is read before every job, without the lock.
static NOTED: AtomicU64 = AtomicU64::new(0);

/// More than the panics that can wait to be caught, one for each chunk that
/// runs, on all but the largest machines.
const MAX_PANICS: usize = 256;

fn panics() -> MutexGuard<'static, Panics> {
    PANICS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The number of the next panic, for [`Error::panicked`].
pub(super) fn panics_so_far() -> u64 {
    NOTED.load(Ordering::SeqCst)
}

/// While it lives, the places of panics are noted.
pub(crate) struct Places(());

/// Notes the place of each panic while a run goes on, and goes on to the hook
/// that is there: the one of the program prints it (EN-43).
pub(crate) fn note_places() -> Places {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let next = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if let Some(place) = info.location() {
                let (text, place) = (text(info.payload()), place.to_string());
                let mut panics = panics();
                if panics.runs > 0 {
                    if panics.last.len() == MAX_PANICS {
                        panics.last.pop_front();
                    }
                    panics.last.push_back(Panic {
                        number: NOTED.fetch_add(1, Ordering::SeqCst),
                        thread: thread::current().id(),
                        text,
                        place,
                    });
                }
            }
            next(info);
        }));
    });
    panics().runs += 1;
    Places(())
}

impl Drop for Places {
    fn drop(&mut self) {
        let mut panics = panics();
        panics.runs -= 1;
        if panics.runs == 0 {
            panics.last = VecDeque::new();
        }
    }
}

/// The place of a panic of this text that the calling thread caught, of a job
/// that began when `since` had been noted.
fn take_place(text: &str, since: u64) -> Option<String> {
    let mut panics = panics();
    let own = thread::current().id();
    let ours = |panic: &Panic| panic.number >= since && panic.text == text;
    let last = &panics.last;
    let found = last
        .iter()
        .rposition(|panic| panic.thread == own && ours(panic))
        .or_else(|| last.iter().rposition(ours))?;
    // It is not found again, for a later one.
    panics.last.remove(found).map(|panic| panic.place)
}

/// The start of the text of a panic. It is only compared, never shown.
fn text(payload: &dyn Any) -> String {
    let text = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or_default();
    text.chars().take(300).collect()
}
