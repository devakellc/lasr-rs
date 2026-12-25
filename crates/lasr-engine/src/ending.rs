//! How a command ends: its exit status and what it says last, from plain data
//! (CL-1, CL-2, EN-43 to EN-45).

use crate::platform::Signal;
use crate::runner;

/// The most chunks that failed that are named on standard error; the others are
/// counted, as in the report (EN-49).
pub const MAX_TOLD: usize = crate::report::MAX_LISTED;

/// What ended a run before it went through its chunks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EndedBy {
    /// It was refused at plan time (EN-10), with this message.
    Refused(String),
    /// An error, with this message.
    Failed(String),
    /// A signal asked the program to stop (EN-45).
    Signal(Signal),
}

impl From<&runner::Error> for EndedBy {
    fn from(error: &runner::Error) -> Self {
        match error {
            runner::Error::Interrupted(signal) => Self::Signal(*signal),
            error => Self::Failed(error.to_string()),
        }
    }
}

/// A chunk that failed while the run went on (EN-44).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailedChunk {
    /// Its index ([`Chunk::index`](crate::plan::Chunk::index)).
    pub index: usize,
    /// Its name.
    pub name: String,
    /// Why.
    pub error: String,
}

/// How a run ended. The default is one that did all it was asked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ending {
    /// The chunks that failed, in their order.
    pub failed: Vec<FailedChunk>,
    /// Whether chunks failed that were told when they did, as a run does.
    pub told_of_failed: bool,
    /// What ended it early.
    pub ended_by: Option<EndedBy>,
    /// The incomplete outputs that were kept (`--keep-partial`), as messages
    /// show them.
    pub kept: Vec<String>,
    /// Temporary files that could not be removed, each as its message.
    pub not_removed: Vec<String>,
    /// The result or the report that could not be written, each as its message.
    pub unwritten: Vec<String>,
}

impl Ending {
    /// The exit status (CL-1). A signal goes before every error, and a refusal
    /// or an error before what follows from it.
    pub fn status(&self) -> u8 {
        match &self.ended_by {
            Some(EndedBy::Signal(signal)) => signal.exit_status(),
            Some(EndedBy::Refused(_)) => 2,
            Some(EndedBy::Failed(_)) => 1,
            None => {
                let failed = self.told_of_failed || !self.failed.is_empty();
                u8::from(failed || !self.unwritten.is_empty())
            }
        }
    }

    /// Whether the run has a result to print (EN-9): it went through its chunks,
    /// also when some failed (EN-44).
    pub fn has_result(&self) -> bool {
        self.ended_by.is_none()
    }

    /// The lines for standard error, in order, with what they are before them:
    /// `error: ` or `warning: `. What acts on a terminal is not escaped here.
    pub fn messages(&self) -> Vec<String> {
        let failed = self.failed.iter().take(MAX_TOLD).map(|chunk| {
            let FailedChunk { index, name, error } = chunk;
            format!("error: chunk {index}, {name}: {error}")
        });
        let mut lines: Vec<String> = failed.collect();
        if self.failed.len() > MAX_TOLD {
            let others = self.failed.len() - MAX_TOLD;
            lines.push(format!("error: {others} more chunks failed"));
        }
        lines.extend(self.ended_by.as_ref().map(|by| match by {
            EndedBy::Refused(message) | EndedBy::Failed(message) => format!("error: {message}"),
            EndedBy::Signal(signal) => {
                format!("error: {}", runner::Error::Interrupted(*signal))
            }
        }));
        let kept = self.kept.iter();
        lines.extend(kept.map(|name| format!("warning: an incomplete output was kept: {name}")));
        let left = self.not_removed.iter();
        lines.extend(left.map(|message| format!("warning: {message}")));
        let unwritten = self.unwritten.iter();
        lines.extend(unwritten.map(|message| format!("error: {message}")));
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(index: usize) -> FailedChunk {
        FailedChunk {
            index,
            name: format!("tile_{index}"),
            error: "it is damaged".into(),
        }
    }

    #[test]
    fn a_run_that_did_all_says_nothing() {
        let ending = Ending::default();
        assert_eq!((ending.status(), ending.has_result()), (0, true));
        assert!(ending.messages().is_empty());
    }

    #[test]
    fn statuses_and_what_goes_before_what() {
        let refused = || Some(EndedBy::Refused("no".into()));
        let error = || Some(EndedBy::Failed("no".into()));
        let signal = |signal| Some(EndedBy::Signal(signal));
        let told = Ending {
            told_of_failed: true,
            ..Ending::default()
        };
        assert_eq!((told.status(), told.messages().len()), (1, 0));
        for (ended_by, chunks, unwritten, status) in [
            (None, 0, false, 0),
            (None, 1, false, 1),
            (None, 0, true, 1),
            (refused(), 0, false, 2),
            (error(), 0, false, 1),
            (error(), 1, true, 1),
            (signal(Signal::Interrupt), 0, false, 130),
            (signal(Signal::Terminate), 1, true, 143),
            (signal(Signal::HangUp), 1, false, 129),
            (signal(Signal::ProcessorTime), 0, true, 152),
        ] {
            let ending = Ending {
                failed: (0..chunks).map(failed).collect(),
                unwritten: Vec::from_iter(unwritten.then(|| "no".to_owned())),
                ended_by,
                ..Ending::default()
            };
            assert_eq!(ending.status(), status, "{ending:?}");
            assert_eq!(ending.has_result(), ending.ended_by.is_none());
        }
    }

    #[test]
    fn the_messages_come_in_order() {
        let ending = Ending {
            failed: vec![failed(3), failed(5)],
            told_of_failed: false,
            ended_by: Some((&runner::Error::Interrupted(Signal::Interrupt)).into()),
            kept: vec!["a.las.1.part".into()],
            not_removed: vec!["cannot remove b".into()],
            unwritten: vec!["cannot write r.json".into()],
        };
        assert_eq!(
            ending.messages(),
            [
                "error: chunk 3, tile_3: it is damaged",
                "error: chunk 5, tile_5: it is damaged",
                "error: the run was interrupted",
                "warning: an incomplete output was kept: a.las.1.part",
                "warning: cannot remove b",
                "error: cannot write r.json",
            ]
        );
        let error = runner::Error::Stage("no".into());
        assert_eq!(EndedBy::from(&error), EndedBy::Failed("no".into()));
    }

    #[test]
    fn many_failed_chunks_are_counted() {
        let ending = Ending {
            failed: (0..MAX_TOLD + 7).map(failed).collect(),
            ..Ending::default()
        };
        let lines = ending.messages();
        assert_eq!(lines.len(), MAX_TOLD + 1);
        assert_eq!(lines[MAX_TOLD], "error: 7 more chunks failed");
    }
}
