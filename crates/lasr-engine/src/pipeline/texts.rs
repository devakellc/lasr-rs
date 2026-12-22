//! The texts of filters and metrics, whose syntax and meaning section 7 of
//! the specification gives. The model carries them as they were written.
//!
//! This is the one place where a pipeline, read from JSON or made by the
//! constructors, meets the parsers of work package P2a-2: [`Filter::new`]
//! and [`Metrics::new`] will call them, so that a text that means nothing is
//! an error of the stage that holds it, before anything is read. Until then
//! they accept every text.

/// The filter of a stage: conditions (FX-1), reader flags (FX-5) and `head n`
/// (FX-16), combined with "and" (FX-2). Empty when the stage has none.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    texts: Vec<String>,
}

impl Filter {
    /// The filter that these texts write, `on_reader` telling whether it is
    /// that of the reader, the only one that takes flags and `head n`. An
    /// empty text is no condition (EN-4).
    ///
    /// # Errors
    ///
    /// What is wrong with a text, in words. None yet: see the module.
    pub fn new(mut texts: Vec<String>, on_reader: bool) -> Result<Self, String> {
        texts.retain(|text| !text.is_empty());
        // P2a-2: parse `texts` here.
        let _ = on_reader;
        Ok(Self { texts })
    }

    /// The texts, as written, without the empty ones.
    pub fn texts(&self) -> &[String] {
        &self.texts
    }

    /// Whether there is no condition at all.
    pub fn is_empty(&self) -> bool {
        self.texts.is_empty()
    }
}

/// The metrics of a `summarise` or a `rasterize` (FX-10), in the order they
/// were given.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Metrics {
    names: Vec<String>,
}

impl Metrics {
    /// The metrics of these names.
    ///
    /// # Errors
    ///
    /// What is wrong with a name, in words. None yet: see the module.
    pub fn new(names: Vec<String>) -> Result<Self, String> {
        // P2a-2: parse `names` here.
        Ok(Self { names })
    }

    /// The names, as written.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// Whether there is no metric.
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}
