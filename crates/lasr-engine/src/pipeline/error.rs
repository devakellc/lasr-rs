//! What is wrong with a pipeline, and what is tolerated in one.
//!
//! No message shows a value of the document but short names (a stage, a key,
//! an identifier, a word that is none of those expected): a location may hold
//! a signature (IO-4), and locations are printed by lasr-io alone.

use std::fmt;

use super::catalogue::Unsupported;

/// Why a pipeline cannot be run. Each is found before anything is read
/// (EN-1, EN-8).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PipelineError {
    /// The text is no JSON document that holds a pipeline (EN-4).
    Document(String),
    /// The processing options or the catalog are wrong (EN-5 to EN-7).
    Options(String),
    /// A stage is wrong, or is where it cannot be.
    Stage {
        /// The stage.
        stage: StageName,
        /// What is wrong.
        reason: String,
    },
    /// A stage of lasR, or a form of one, that lasr-rs does not support, or
    /// one that lasR does not have either (EN-8).
    Unsupported {
        /// The stage.
        stage: StageName,
        /// What of the stage is not supported, when it is not all of it.
        form: Option<&'static str>,
        /// Whether it is planned.
        support: Unsupported,
    },
}

impl fmt::Display for PipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Document(reason) => write!(f, "cannot read the pipeline: {reason}"),
            Self::Options(reason) => write!(f, "invalid pipeline: {reason}"),
            Self::Stage { stage, reason } => write!(f, "{stage}: {reason}"),
            Self::Unsupported {
                stage,
                form,
                support,
            } => {
                write!(f, "{stage} ")?;
                if let Some(form) = form {
                    write!(f, "{form} ")?;
                }
                write!(f, "{support}")
            }
        }
    }
}

impl std::error::Error for PipelineError {}

/// Names a stage in a message: `stage 3, 'rasterize'`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageName {
    /// Its place, counted from 1, among the elements of `pipeline` in the
    /// document it was read from, or among the stages given to
    /// [`Pipeline::new`](super::Pipeline::new). `None` for a stage that is in
    /// no pipeline yet.
    pub number: Option<usize>,
    /// Its `algoname`, made fit to be shown.
    pub algoname: String,
}

impl StageName {
    pub(super) fn new(number: Option<usize>, algoname: &str) -> Self {
        Self {
            number,
            algoname: shown(algoname),
        }
    }
}

impl fmt::Display for StageName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(number) = self.number {
            write!(f, "stage {number}, ")?;
        }
        write!(f, "'{}'", self.algoname)
    }
}

/// What is passed over in the document of a pipeline (EN-8).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PipelineWarning {
    /// A key that the stage, or `processing`, does not have.
    UnknownKey {
        /// The stage, or `None` for `processing`.
        stage: Option<StageName>,
        /// The key, made fit to be shown.
        key: String,
    },
    /// A key that is known and has no effect where it is.
    NoEffect {
        /// The stage, or `None` for `processing`.
        stage: Option<StageName>,
        /// The key.
        key: &'static str,
        /// Why.
        reason: &'static str,
    },
    /// More warnings than are kept.
    Omitted(usize),
}

impl fmt::Display for PipelineWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let place = |f: &mut fmt::Formatter<'_>, stage: &Option<StageName>| match stage {
            Some(stage) => write!(f, "{stage}: "),
            None => f.write_str("`processing`: "),
        };
        match self {
            Self::UnknownKey { stage, key } => {
                place(f, stage)?;
                write!(f, "the key '{key}' is unknown and is ignored")
            }
            Self::NoEffect { stage, key, reason } => {
                place(f, stage)?;
                write!(f, "the key '{key}' has no effect: {reason}")
            }
            Self::Omitted(count) => write!(f, "{count} more warnings on the pipeline"),
        }
    }
}

/// The most characters of a name that a message shows, as many as those of
/// `lasr-algo` show of a filter.
const SHOWN: usize = 60;

/// A name of the document fit for a message: at most [`SHOWN`] characters,
/// those that would act on a terminal escaped.
pub(super) fn shown(name: &str) -> String {
    let mut out: String = name
        .chars()
        .take(SHOWN)
        .flat_map(char::escape_debug)
        .collect();
    if name.chars().nth(SHOWN).is_some() {
        out.push_str("...");
    }
    out
}

/// The message of an error about a location, which holds the location whole:
/// its start and its end, where the reason is, when it is long, and escaped
/// as [`shown`] escapes a name, but for the quotes.
pub(super) fn shown_message(message: &str) -> String {
    const START: usize = 160;
    const END: usize = 160;
    let count = message.chars().count();
    let mut out = String::new();
    for (at, c) in message.chars().enumerate() {
        if count <= START + END || at < START || at >= count - END {
            match c {
                '\'' | '"' | '\\' => out.push(c),
                c => out.extend(c.escape_debug()),
            }
        } else if at == START {
            out.push_str("...");
        }
    }
    out
}
