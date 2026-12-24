//! Why a chunk, or the run, ended early (EN-43).

use std::any::Any;
use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::panic;
use std::path::PathBuf;
use std::sync::{Mutex, Once, PoisonError};
use std::thread::{self, ThreadId};

use lasr_io::literal_message;

use crate::platform::Signal;

/// What ends a chunk, and the run with it unless it keeps going
/// ([`concerns_run`](Self::concerns_run)).
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// A source could not be read, or an output not be written.
    Io(lasr_io::Error),
    /// What a stage says of its chunk.
    Stage(Box<dyn std::error::Error + Send + Sync>),
    /// A panic in the work of a chunk or in an output, a defect of lasr-rs.
    Panicked {
        /// The file, line and column in the code, when they are known.
        place: Option<String>,
        /// The text of the panic, when it is a literal of the code.
        message: String,
    },
    /// The spill file of an ordered output (EN-37) could not be made or read.
    Spill {
        /// The directory that it is in.
        directory: PathBuf,
        /// Why.
        error: io::Error,
    },
    /// The system gives no thread.
    Threads(io::Error),
    /// The runner was called as it may not be, a defect of lasr-rs.
    Misused(&'static str),
    /// A signal asked the program to stop (EN-45).
    Interrupted(Signal),
    /// The chunk was told to stop, because the run ends for another reason.
    /// [`Chunk::check`](super::Chunk::check) gives it, and the runner drops it.
    Stopped,
}

impl Error {
    /// Whether the run ends with this error, also when it goes on after the
    /// failure of a chunk (EN-44): what [`lasr_io::Error::concerns_run`] says
    /// of a source, and everything here that is not of the points of a chunk.
    pub fn concerns_run(&self) -> bool {
        match self {
            Self::Io(error) => error.concerns_run(),
            Self::Stage(_) | Self::Panicked { .. } => false,
            Self::Spill { .. }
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

    /// The error of a panic, from what `catch_unwind` gives.
    pub(super) fn panicked(payload: &(dyn Any + Send)) -> Self {
        Self::Panicked {
            place: take_place(&text(payload)),
            message: literal_message(payload),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::Stage(error) => error.fmt(f),
            Self::Panicked { place, message } => write!(
                f,
                "internal error, a defect of lasr-rs to be reported: a panic at {}: {message}",
                place.as_deref().unwrap_or("an unknown place")
            ),
            Self::Spill { directory, error } => write!(
                f,
                "the spill file in {} cannot be used: {error}",
                directory.display()
            ),
            Self::Threads(error) => write!(f, "no thread can be started: {error}"),
            Self::Misused(how) => {
                write!(
                    f,
                    "internal error, a defect of lasr-rs to be reported: {how}"
                )
            }
            Self::Interrupted(signal) => f.write_str(match signal {
                Signal::Interrupt => "the run was interrupted",
                Signal::Terminate => "the run was told to terminate",
                Signal::HangUp => "the run was stopped, since its terminal was closed",
            }),
            Self::Stopped => f.write_str("the chunk was stopped, since the run ends"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => error.source(),
            Self::Stage(error) => error.source(),
            Self::Spill { error, .. } | Self::Threads(error) => Some(error),
            _ => None,
        }
    }
}

impl From<lasr_io::Error> for Error {
    fn from(error: lasr_io::Error) -> Self {
        Self::Io(error)
    }
}

/// A panic that nobody caught yet.
struct Panic {
    thread: ThreadId,
    text: String,
    place: String,
}

/// The last panics. Only the hook of a panic is told its place. What catches a
/// panic mostly does so on the thread that panicked, and finds it by that. A
/// panic in a loop of rayon can be on another thread of the pool, which hands it
/// on: then the text finds it, and two panics of one text at two places at once
/// can be taken for each other. Each is a place where one was.
static PANICS: Mutex<VecDeque<Panic>> = Mutex::new(VecDeque::new());

/// More than the panics that can wait to be caught, one for each chunk that
/// runs, on all but the largest machines.
const MAX_PANICS: usize = 256;

/// Notes the place of each panic from now on, and goes on to the hook that is
/// there: the one of the program prints it (EN-43).
pub(super) fn note_places() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let next = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if let Some(place) = info.location() {
                let mut panics = PANICS.lock().unwrap_or_else(PoisonError::into_inner);
                if panics.len() == MAX_PANICS {
                    panics.pop_front();
                }
                panics.push_back(Panic {
                    thread: thread::current().id(),
                    text: text(info.payload()),
                    place: place.to_string(),
                });
            }
            next(info);
        }));
    });
}

/// The place of a panic of this text that the calling thread caught.
fn take_place(text: &str) -> Option<String> {
    let mut panics = PANICS.lock().unwrap_or_else(PoisonError::into_inner);
    let own = thread::current().id();
    let found = panics
        .iter()
        .rposition(|panic| panic.thread == own && panic.text == text)
        .or_else(|| panics.iter().rposition(|panic| panic.text == text))?;
    // It is not found again, for a later one.
    panics.remove(found).map(|panic| panic.place)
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
