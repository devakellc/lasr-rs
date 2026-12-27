//! A pipeline, and what can be said of it without a run.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use lasrust_io::Location;
use serde_json::json;
use serde_json::value::RawValue;

use crate::describe::{Description, Files, Product, describe_with};
use crate::pipeline::{self, Document, PipelineError};
use crate::prepare::{MAX_PIPELINE_BYTES, Refused, directory, text_of};
use crate::reads::buffer_before;

/// Why a text is no pipeline, or no [`Options`](super::Options), or a name no
/// [`Location`](super::Location). Its text is one message, which holds nothing secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputError {
    message: String,
    place: Option<(usize, usize)>,
    stage: Option<usize>,
}

impl InputError {
    pub(super) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            place: None,
            stage: None,
        }
    }

    /// That of a text that is no JSON.
    pub(super) fn syntax(what: &str, error: &serde_json::Error) -> Self {
        Self {
            place: Some((error.line(), error.column())),
            ..Self::new(format!("{what}: it is not JSON: {error}"))
        }
    }

    /// The line of the text, from 1, where it stops to be JSON.
    pub fn line(&self) -> Option<usize> {
        self.place.map(|(line, _)| line)
    }

    /// The column in that line, from 1, in bytes; 0 for the end of the line before.
    pub fn column(&self) -> Option<usize> {
        self.place.map(|(_, column)| column)
    }

    /// The number of the stage that is wrong, as [`Stage::number`] counts.
    pub fn stage(&self) -> Option<usize> {
        self.stage
    }
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for InputError {}

/// A pipeline that was read and checked. No file that it names was looked at.
#[derive(Clone, Debug)]
pub struct Pipeline {
    pub(super) document: Arc<Document>,
    /// The file that it was read from, which no output may replace.
    pub(super) file: Option<Location>,
}

impl Pipeline {
    /// Reads the JSON that lasR's front ends write.
    ///
    /// # Errors
    ///
    /// A text that is no such document, and a pipeline that cannot be run: a stage that
    /// lasrust does not have, a value without a meaning.
    pub fn from_text(text: &str) -> Result<Self, InputError> {
        if text.len() as u64 > MAX_PIPELINE_BYTES {
            return Err(InputError::new(Refused::PipelineTooLong.to_string()));
        }
        Self::read(text.as_bytes(), None)
    }

    /// As [`from_text`](Self::from_text), of the text in a file. The names in it are
    /// those of the current directory, not of the one of the file.
    ///
    /// # Errors
    ///
    /// Those of [`from_text`](Self::from_text), and a file that cannot be read.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, InputError> {
        let path = path.as_ref();
        let text = text_of(path).map_err(|error| InputError::new(error.to_string()))?;
        // The program may be in another directory when it starts the run.
        let file = Location::local(path);
        let file = match directory() {
            Some(directory) => file.starting_in(&directory),
            None => file,
        };
        Self::read(&text, Some(file))
    }

    fn read(text: &[u8], file: Option<Location>) -> Result<Self, InputError> {
        let document = pipeline::read(text).map_err(|error| {
            let stage = match &error {
                PipelineError::Stage { stage, .. } | PipelineError::Unsupported { stage, .. } => {
                    stage.number
                }
                _ => None,
            };
            let text = text.strip_prefix("\u{feff}".as_bytes()).unwrap_or(text);
            let syntax = serde_json::from_slice::<&RawValue>(text).err();
            InputError {
                message: error.to_string(),
                place: syntax.map(|error| (error.line(), error.column())),
                stage,
            }
        })?;
        Ok(Self {
            document: Arc::new(document),
            file,
        })
    }

    /// What was passed over in the text, such as keys that no stage has. A run and a
    /// plan tell it too, as events.
    pub fn warnings(&self) -> impl ExactSizeIterator<Item = String> {
        self.document.warnings.iter().map(ToString::to_string)
    }

    /// Whether the pipeline asks for progress to be shown (`progress` of `processing`,
    /// yes when it says nothing). A run gives the events of it in any case.
    pub fn asks_for_progress(&self) -> bool {
        self.document.pipeline.options().progress
    }

    /// The stages, in their order, but for `build_catalog`.
    pub fn stages(&self) -> Vec<Stage> {
        let pipeline = &self.document.pipeline;
        let all = self.descriptions().into_iter().enumerate();
        all.map(|(index, description)| {
            let name = pipeline.stage_name(index);
            let (makes, output) = Makes::of(&description);
            Stage {
                number: name.and_then(|name| name.number).unwrap_or(index + 1),
                name: description.name,
                uid: description.uid.unwrap_or_default(),
                makes,
                output,
                result_key: description.result_key,
            }
        })
        .collect()
    }

    /// What a run of it needs, as far as the pipeline alone tells.
    pub fn needs(&self) -> Needs {
        let descriptions = self.descriptions();
        let mut others = descriptions.iter().filter(|of| of.name != "reader");
        let reads_points = others.any(|of| of.reads_points);
        Needs {
            reads_points,
            streams: reads_points && descriptions.iter().all(Description::streams),
            buffer: buffer_before(&self.document.pipeline, &descriptions),
        }
    }

    /// The stages, what a run needs, the warnings and whether progress is asked for, as one
    /// JSON object: `docs/schemas/pipeline.schema.json`. A later version can have more keys.
    pub fn to_json(&self) -> String {
        let stages = self.stages().into_iter().map(|stage| {
            json!({
                "number": stage.number,
                "stage": stage.name,
                "uid": stage.uid,
                "makes": stage.makes.word(),
                "output": stage.output,
                "result_key": stage.result_key,
            })
        });
        let needs = self.needs();
        json!({
            "stages": stages.collect::<Vec<_>>(),
            "needs": {
                "reads_points": needs.reads_points,
                "streams": needs.streams,
                "buffer": needs.buffer,
            },
            "warnings": self.warnings().collect::<Vec<_>>(),
            "progress": self.asks_for_progress(),
        })
        .to_string()
    }

    fn descriptions(&self) -> Vec<Description> {
        // Only the file of a `load_raster` says how large its cells are.
        describe_with(&self.document.pipeline, |_| Some([0.0; 2]))
    }
}

/// A stage of a [`Pipeline`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Stage {
    /// Its place in the text, from 1, with `build_catalog` counted when it is there: the
    /// number that messages and the report give.
    pub number: usize,
    /// Its name, that of `algoname`.
    pub name: &'static str,
    /// Its `uid`: that of the text, or one that was made.
    pub uid: String,
    /// What it makes.
    pub makes: Makes,
    /// Whether it writes that to files.
    pub output: bool,
    /// The key of its element in the result. `None` when it has no element, and for a
    /// matrix, whose element is bare.
    pub result_key: Option<&'static str>,
}

/// What a stage makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Makes {
    /// Nothing but what it does to the points, or to what is known of them.
    Nothing,
    /// Texts, which come as [`Event::Text`](super::Event::Text).
    Text,
    /// Numbers in the result.
    Summary,
    /// A matrix, in the result.
    Matrix,
    /// Triangles, for later stages and for its files.
    Triangulation,
    /// The tops of trees, for later stages and for its files.
    Trees,
    /// Features that no later stage takes, such as outlines, or trees with metrics.
    Features,
    /// A raster.
    Raster,
    /// Files of points.
    Points,
    /// A list of the files of the run.
    Catalog,
}

impl Makes {
    /// It in the JSON of a pipeline.
    fn word(self) -> &'static str {
        match self {
            Self::Nothing => "nothing",
            Self::Text => "text",
            Self::Summary => "summary",
            Self::Matrix => "matrix",
            Self::Triangulation => "triangulation",
            Self::Trees => "trees",
            Self::Features => "features",
            Self::Raster => "raster",
            Self::Points => "points",
            Self::Catalog => "catalog",
        }
    }

    /// Also whether it is in files.
    fn of(description: &Description) -> (Self, bool) {
        match description.product {
            Product::None => (Self::Nothing, false),
            Product::Text => (Self::Text, false),
            Product::Summary => (Self::Summary, false),
            Product::Matrix => (Self::Matrix, false),
            Product::Triangulation => (Self::Triangulation, description.triangles != Files::None),
            Product::Trees => (Self::Trees, description.result_key.is_some()),
            Product::Vectors(files) => (Self::Features, files != Files::None),
            Product::Raster(files) => (Self::Raster, files != Files::None),
            Product::Points(files) => (Self::Points, files != Files::None),
            Product::Catalog => (Self::Catalog, true),
        }
    }
}

/// What a run of a [`Pipeline`] needs.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Needs {
    /// Whether it reads points, and not headers alone.
    pub reads_points: bool,
    /// Whether it takes the points batch by batch, and never holds all those of a chunk.
    pub streams: bool,
    /// The buffer around each chunk, in the unit of the coordinates: the larger of what
    /// the pipeline asks for and what its stages need. It is an estimate where the files
    /// have a say, which are not looked at: a length that a stage has in metres is taken
    /// as if the coordinates were metres, and the cells of a raster file count as
    /// nothing. The [`Plan`](super::Plan) has the true one.
    pub buffer: f64,
}
