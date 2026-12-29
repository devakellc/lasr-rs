//! The points of a chunk for the caller: what a `callback` gives (ST-44).

use std::fmt;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};

/// The points that a stage `callback` gives for a chunk, by
/// [`Event::Points`](super::Event::Points).
///
/// The chunk stands still until this and every clone of it is dropped, or one was
/// [released](Self::release), while the others go on. So whoever has it does not wait for
/// the end of the run meanwhile. It is a copy: nothing that is done to it comes back to the
/// run.
#[derive(Clone)]
pub struct Points(Arc<Held>);

struct Held {
    stage: String,
    chunk: usize,
    name: String,
    len: usize,
    columns: Vec<Column>,
    /// Dropped to let the chunk go on.
    turn: Mutex<Option<Sender<()>>>,
}

/// What a chunk waits by for the end of its [`Points`].
pub(crate) struct Turn(Receiver<()>);

impl Turn {
    /// Whether the caller is done with the points. It waits for that up to so long.
    pub(crate) fn is_over(&self, wait: Duration) -> bool {
        // Nothing is ever sent.
        self.0.recv_timeout(wait) == Err(RecvTimeoutError::Disconnected)
    }
}

impl Points {
    /// Those of a chunk, by the `uid` of the stage and the place and the name of the chunk.
    /// Each of the columns has `len` values.
    pub(crate) fn new(
        stage: &str,
        (chunk, name): (usize, &str),
        len: usize,
        columns: Vec<Column>,
    ) -> (Self, Turn) {
        debug_assert!(columns.iter().all(|column| column.values.len() == len));
        let (sender, receiver) = channel();
        let held = Held {
            stage: stage.to_owned(),
            chunk,
            name: name.to_owned(),
            len,
            columns,
            turn: Mutex::new(Some(sender)),
        };
        (Self(Arc::new(held)), Turn(receiver))
    }

    /// The `uid` of the stage that gives them.
    pub fn stage(&self) -> &str {
        &self.0.stage
    }

    /// The place of the chunk among those of the run, from 0. Chunks come as they are done,
    /// in any order.
    pub fn chunk(&self) -> usize {
        self.0.chunk
    }

    /// The name of the chunk, that of its file as a rule.
    pub fn name(&self) -> &str {
        &self.0.name
    }

    /// How many they are.
    pub fn len(&self) -> usize {
        self.0.len
    }

    /// Whether the chunk has none.
    pub fn is_empty(&self) -> bool {
        self.0.len == 0
    }

    /// The attributes that the stage was asked for, as far as the points have them.
    pub fn columns(&self) -> &[Column] {
        &self.0.columns
    }

    /// Lets the chunk go on, while the points stay here.
    pub fn release(&self) {
        let mut turn = self.0.turn.lock().unwrap_or_else(PoisonError::into_inner);
        *turn = None;
    }

    pub(super) fn json(&self) -> Value {
        let columns = self.columns().iter();
        let columns = columns.map(|c| json!({ "name": c.name, "type": c.values.type_name() }));
        json!({
            "kind": "points",
            "stage": self.stage(),
            "chunk": self.chunk(),
            "name": self.name(),
            "points": self.len(),
            "columns": columns.collect::<Vec<_>>(),
        })
    }
}

/// Of the same chunk, given once.
impl PartialEq for Points {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for Points {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let columns = self.columns().iter().map(Column::name);
        f.debug_struct("Points")
            .field("stage", &self.stage())
            .field("chunk", &self.chunk())
            .field("len", &self.len())
            .field("columns", &columns.collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

/// An attribute of [`Points`].
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub(crate) name: String,
    pub(crate) values: Values,
}

impl Column {
    /// The name of the attribute.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// A value for each point.
    pub fn values(&self) -> &Values {
        &self.values
    }
}

/// The values of a [`Column`]: `F64` for coordinates and for any other attribute that has a
/// scale or an offset, `U8` of 0 and 1 for a flag, and else the type that the file has.
#[derive(Clone, Debug, PartialEq)]
pub enum Values {
    /// Unsigned, of 8 bits.
    U8(Vec<u8>),
    /// Signed, of 8 bits.
    I8(Vec<i8>),
    /// Unsigned, of 16 bits.
    U16(Vec<u16>),
    /// Signed, of 16 bits.
    I16(Vec<i16>),
    /// Unsigned, of 32 bits.
    U32(Vec<u32>),
    /// Signed, of 32 bits.
    I32(Vec<i32>),
    /// Unsigned, of 64 bits.
    U64(Vec<u64>),
    /// Signed, of 64 bits.
    I64(Vec<i64>),
    /// Real, of 32 bits.
    F32(Vec<f32>),
    /// Real, of 64 bits.
    F64(Vec<f64>),
}

/// The same for every type.
macro_rules! each {
    ($values:expr, $list:ident => $then:expr) => {
        match $values {
            Values::U8($list) => $then,
            Values::I8($list) => $then,
            Values::U16($list) => $then,
            Values::I16($list) => $then,
            Values::U32($list) => $then,
            Values::I32($list) => $then,
            Values::U64($list) => $then,
            Values::I64($list) => $then,
            Values::F32($list) => $then,
            Values::F64($list) => $then,
        }
    };
}

impl Values {
    /// The name of the type in the JSON of an event: `u8`, `i16`, `f64` and so on.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::U8(_) => "u8",
            Self::I8(_) => "i8",
            Self::U16(_) => "u16",
            Self::I16(_) => "i16",
            Self::U32(_) => "u32",
            Self::I32(_) => "i32",
            Self::U64(_) => "u64",
            Self::I64(_) => "i64",
            Self::F32(_) => "f32",
            Self::F64(_) => "f64",
        }
    }

    /// How many they are.
    pub fn len(&self) -> usize {
        each!(self, list => list.len())
    }

    /// Whether there is none.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Where the first is, and the others after it without a gap: for a program that takes
    /// them by a pointer. They stay there as long as the [`Points`] do.
    pub fn as_ptr(&self) -> *const u8 {
        each!(self, list => list.as_ptr().cast())
    }
}
