//! The filters and the metrics of a stage: the texts of a pipeline, and what
//! the parsers of `lasrust-algo` read in them (section 7 of the specification).
//!
//! This is the one place where a pipeline, read from JSON or made by the
//! constructors, meets these parsers, so that a text that means nothing is an
//! error of the stage that holds it, before anything is read. The planner and
//! the stages take what was parsed from here; the texts are kept as they were
//! written, for messages, reports and the names of bands and results.

use lasrust_algo::{Error, MetricSet, ReaderFilter, StageFilter};

/// The filter of a stage: conditions (FX-1), combined with "and" (FX-2), and,
/// for the reader alone, flags (FX-5) and `head n` (FX-16). Empty when the
/// stage has none.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    texts: Vec<String>,
    parsed: Parsed,
}

#[derive(Clone, Debug, PartialEq)]
enum Parsed {
    Reader(ReaderFilter),
    Stage(StageFilter),
}

impl Default for Parsed {
    fn default() -> Self {
        Self::Stage(StageFilter::default())
    }
}

impl Filter {
    /// The filter that these texts write, `on_reader` telling whether it is
    /// that of the reader. An empty text is no condition (EN-4).
    ///
    /// # Errors
    ///
    /// Those of [`ReaderFilter::parse`] or of [`StageFilter::parse`], for
    /// which flags and `head n` are errors (V9, V61).
    pub fn new(mut texts: Vec<String>, on_reader: bool) -> Result<Self, Error> {
        texts.retain(|text| !text.is_empty());
        let parsed = if on_reader {
            Parsed::Reader(ReaderFilter::parse(&texts)?)
        } else {
            Parsed::Stage(StageFilter::parse(&texts)?)
        };
        Ok(Self { texts, parsed })
    }

    /// The texts, as written, without the empty ones.
    pub fn texts(&self) -> &[String] {
        &self.texts
    }

    /// Whether there is no text at all. A filter of `-depth N` alone is not
    /// empty, though it keeps every point that is read.
    pub fn is_empty(&self) -> bool {
        self.texts.is_empty()
    }

    /// The filter of a reader, with its depth limit, its `head n` and what it
    /// asks of the order of reading; `None` for that of another stage.
    pub fn of_reader(&self) -> Option<&ReaderFilter> {
        match &self.parsed {
            Parsed::Reader(filter) => Some(filter),
            Parsed::Stage(_) => None,
        }
    }

    /// The filter of a stage that is not the reader, `None` for a reader's.
    pub fn of_stage(&self) -> Option<&StageFilter> {
        match &self.parsed {
            Parsed::Reader(_) => None,
            Parsed::Stage(filter) => Some(filter),
        }
    }

    /// The names of the attributes it reads, each once, which a read must
    /// select.
    pub fn attributes(&self) -> Vec<String> {
        match &self.parsed {
            Parsed::Reader(filter) => filter.attributes(),
            Parsed::Stage(filter) => filter.attributes(),
        }
    }
}

/// The metrics of a `summarise` or a `rasterize` (FX-10), in the order they
/// were given. One that is given twice is there twice: a `rasterize` makes a
/// band of each, and the result of a `summarise` has one array for the name
/// (D115).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Metrics {
    names: Vec<String>,
    set: MetricSet,
}

impl Metrics {
    /// The metrics of these names.
    ///
    /// # Errors
    ///
    /// Those of [`MetricSet::parse`].
    pub fn new(names: Vec<String>) -> Result<Self, Error> {
        let set = MetricSet::parse(&names)?;
        Ok(Self { names, set })
    }

    /// The names, as written: those of the bands and of the arrays of a
    /// result, the metric of the same index in [`set`](Self::set).
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// The metrics, in the same order, to evaluate; it also gives the
    /// attributes that a read must select.
    pub fn set(&self) -> &MetricSet {
        &self.set
    }

    /// Whether there is no metric.
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}
