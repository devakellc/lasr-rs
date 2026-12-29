//! The reader of lasR's JSON document (EN-4 to EN-7, EN-50).
//!
//! [`read`] is a function of the text and of nothing else: it opens no file,
//! so that a fuzz target calls it as it is. The members of an object are kept
//! as slices of the text, one object at a time, and only the values that a
//! stage has are decoded, each into its own type: no tree of the document is
//! made (EN-42).

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::path::PathBuf;

use lasrust_algo::shape::Features;
use lasrust_algo::{focal, pit_fill, ptd, quote};
use lasrust_core::attribute::canonical;
use lasrust_core::cloud::GpsTimeType;
use lasrust_core::{Attribute, BoundingBox, Scaling, StorageType};
use lasrust_io::geotiff::Resampling;
use lasrust_io::{Location, MAX_WARNINGS_PER_KIND};
use serde_json::value::RawValue;

use lasrust_algo::{csf, layers, octree, walker};

use super::catalogue::{self, Unsupported};
use super::error::shown_message;
use super::{
    Area, CatalogOptions, CopcOptions, Exposed, Extreme, INDEPENDENT_FILES, Matrix, Metrics,
    Operation, Operator, Options, Pipeline, PipelineError, PipelineWarning, PixelMethod, Queries,
    Query, Stage, StageName, StopCondition, Tops, UNUSED_FILTER, Windows, WindowsError, as_single,
    single,
};

/// What a document holds.
#[derive(Clone, Debug, PartialEq)]
pub struct Document {
    /// The pipeline.
    pub pipeline: Pipeline,
    /// What was passed over (EN-8), a bounded number of warnings.
    pub warnings: Vec<PipelineWarning>,
}

/// Reads the JSON document of a pipeline, as lasR writes it.
///
/// # Errors
///
/// A text that is not such a document, a stage that lasrust does not
/// support, a value that has no meaning where it is, and what
/// [`Pipeline::new`] refuses.
pub fn read(text: &[u8]) -> Result<Document, PipelineError> {
    let invalid = |reason: String| PipelineError::Document(reason);
    let text = std::str::from_utf8(text)
        .map_err(|e| invalid(format!("it is not UTF-8 text at byte {}", e.valid_up_to())))?;
    // lasR's parser passes over a byte-order mark too.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // An error of syntax gives the line and the column, and quotes nothing.
    let whole: &RawValue =
        serde_json::from_str(text).map_err(|e| invalid(format!("it is not JSON: {e}")))?;
    let Some(mut top) = Object::new(whole) else {
        return Err(invalid("it is not a JSON object".into()));
    };
    if top.take("drawflow").is_some() {
        return Err(invalid("Drawflow documents are not supported".into()));
    }
    // Absent, every option takes its default, as in lasR.
    let mut processing = match top.take("processing") {
        None => Object::default(),
        Some(raw) if raw.get() == "null" => Object::default(),
        Some(raw) => {
            Object::new(raw).ok_or_else(|| invalid("its `processing` is not an object".into()))?
        }
    };
    let elements = top
        .take("pipeline")
        .and_then(|raw| elements(raw.get()))
        .ok_or_else(|| invalid("it has no `pipeline`, an array of stages".into()))?;
    drop(top);

    let mut warnings = Warnings::default();
    let options = options(&mut processing).map_err(PipelineError::Options)?;
    // No more than there can be: none is shorter than this one.
    const SHORTEST: &str = "{\"algoname\":\"info\"}";
    let count = elements.clone().count().min(text.len() / SHORTEST.len());
    let mut elements = (1..).zip(elements).peekable();

    let declared = match elements.peek() {
        Some(&(number, raw)) => {
            let (name, object) = stage_object(number, raw)?;
            (name == "build_catalog").then_some((StageName::new(Some(number), &name), object))
        }
        None => None,
    };
    let first = if declared.is_some() {
        elements.next();
        2
    } else {
        1
    };
    let catalog = catalog(declared, &mut processing, &mut warnings)?;
    warnings.unknown(None, processing);

    let mut stages = Vec::with_capacity(count);
    for (number, raw) in elements {
        stages.push(stage(number, raw, &mut warnings)?);
    }
    Ok(Document {
        pipeline: Pipeline::numbered(catalog, options, stages, first)?,
        warnings: warnings.finish(),
    })
}

/// The `processing` of a document but for what makes the catalog (EN-6).
fn options(processing: &mut Object<'_>) -> Result<Options, String> {
    let ncores = processing.list("ncores", INTEGERS, whole)?;
    let strategy = processing.text("strategy")?;
    let core = |at: usize| match ncores.as_ref().and_then(|n| n.get(at)) {
        Some(&n) if n >= 0 => Ok(usize::try_from(n).unwrap_or(usize::MAX)),
        Some(_) => Err("`ncores` must hold numbers of threads from 0".to_owned()),
        None if at == 0 => Ok(1),
        None => Err("the strategy `nested` needs two numbers in `ncores`".to_owned()),
    };
    let ncores = match strategy.as_deref() {
        Some("sequential") => 1,
        None | Some("concurrent-points" | "concurrent-files") => core(0)?,
        Some("nested") => {
            // A second number of 0 adds no thread, as in lasR.
            let inner = core(1)?.max(1);
            core(0)?.saturating_mul(inner)
        }
        Some(other) => {
            return Err(format!(
                "`strategy` must be `sequential`, `concurrent-points`, `concurrent-files` or \
                 `nested`, and is '{}'",
                quote(other)
            ));
        }
    };
    let mut file = |key| -> Result<Option<PathBuf>, String> {
        let name = processing.text(key)?;
        Ok(name.filter(|name| !name.is_empty()).map(PathBuf::from))
    };
    let (progress_file, log_file) = (file("progress_file")?, file("log_file")?);
    let (profile_file, checkpoint) = (file("profile_file")?, file("checkpoint")?);
    Ok(Options {
        // OpenMP takes 0 for all the threads there are.
        ncores: NonZeroUsize::new(ncores),
        progress: processing.boolean("progress")?.unwrap_or(true),
        verbose: processing.boolean("verbose")?.unwrap_or(false),
        progress_file,
        log_file,
        profile_file,
        checkpoint,
        resume: processing.boolean("resume")?.unwrap_or(false),
    })
}

/// The catalog: that of `build_catalog` when the document has one, else that
/// of `processing` (EN-5, EN-7).
fn catalog(
    declared: Option<(StageName, Object<'_>)>,
    processing: &mut Object<'_>,
    warnings: &mut Warnings,
) -> Result<CatalogOptions, PipelineError> {
    let wrong = PipelineError::Options;
    let buffer = processing.number("buffer").map_err(wrong)?;
    let chunk = processing.number("chunk").map_err(wrong)?;
    let independent = processing.boolean("independent_files").map_err(wrong)?;

    let mut no_effect = |key, reason| {
        warnings.push(PipelineWarning::NoEffect {
            stage: None,
            key,
            reason,
        });
    };
    let options = match declared {
        None => {
            if chunk.is_some_and(|chunk| chunk != 0.0) {
                no_effect("chunk", "it is read from `build_catalog` only");
            }
            CatalogOptions {
                files: locations(processing).map_err(wrong)?,
                buffer: buffer.unwrap_or(0.0),
                chunk: 0.0,
                noprocess: None,
                independent_files: independent.unwrap_or(false),
            }
        }
        Some((stage, mut object)) => {
            const DECLARED: &str = "`build_catalog` gives another value, which is used";
            let refused = |reason| PipelineError::Stage {
                stage: stage.clone(),
                reason,
            };
            match object.text("type").map_err(refused)?.as_deref() {
                None | Some("files") => {}
                Some("dataframe" | "externalptr") => {
                    return Err(PipelineError::Unsupported {
                        stage,
                        form: Some("of a `type` other than `files`"),
                        support: catalogue::R_OBJECTS,
                    });
                }
                Some(other) => {
                    let reason = format!("`type` must be `files`, and is '{}'", quote(other));
                    return Err(refused(reason));
                }
            }
            if processing.take("files").is_some() {
                no_effect("files", "`build_catalog` gives the files");
            }
            let made = (|| {
                Ok(CatalogOptions {
                    files: locations(&mut object)?,
                    buffer: object.number("buffer")?.unwrap_or(0.0),
                    chunk: object.number("chunk")?.unwrap_or(0.0),
                    noprocess: object
                        .array("noprocess", "an array of booleans", |raw| raw.parse().ok())?,
                    independent_files: object.boolean("independent_files")?.unwrap_or(false),
                })
            })();
            let mut made = made.map_err(refused)?;
            if buffer.is_some_and(|buffer| buffer != made.buffer) {
                no_effect("buffer", DECLARED);
            }
            if chunk.is_some_and(|chunk| chunk != made.chunk) {
                no_effect("chunk", DECLARED);
            }
            made.check().map_err(refused)?;
            made.independent_files = independent.unwrap_or(made.independent_files);
            // It is no stage of the pipeline: its identifier names nothing.
            object.text("uid").map_err(refused)?;
            let output = object.text("output").map_err(refused)?;
            let filter = object.filter().map_err(refused)?;
            if filter.iter().any(|text| !text.is_empty()) {
                return Err(refused(UNUSED_FILTER.into()));
            }
            if output.is_some_and(|output| !output.is_empty()) {
                warnings.unused_output(&stage);
            }
            warnings.unknown(Some(&stage), object);
            made
        }
    };
    // The values of `processing` count here even beside a `build_catalog`, as
    // in lasR.
    let asked = |value: Option<f64>| value.is_some_and(|value| value != 0.0);
    if options.independent_files && (asked(buffer) || asked(chunk)) {
        return Err(wrong(INDEPENDENT_FILES.into()));
    }
    Ok(options)
}

/// The `files` of an object, none when it has none.
fn locations(object: &mut Object<'_>) -> Result<Vec<Location>, String> {
    // The error shows the location as IO-4 allows.
    let mut refused = None;
    let files = object.list("files", TEXTS, |raw| {
        Location::parse(&text(raw)?)
            .map_err(|error| refused = Some(shown_message(&format!("in `files`: {error}"))))
            .ok()
    });
    match refused {
        Some(refused) => Err(refused),
        None => Ok(files?.unwrap_or_default()),
    }
}

/// The `algoname` of an element of `pipeline`, and its other members.
fn stage_object(number: usize, raw: &RawValue) -> Result<(String, Object<'_>), PipelineError> {
    let refused = |reason: String| {
        let reason = format!("stage {number} {reason}");
        PipelineError::Document(reason)
    };
    let mut object = Object::new(raw).ok_or_else(|| refused("is not an object".into()))?;
    let name = object
        .text("algoname")
        .map_err(|reason| refused(format!("is not readable: {reason}")))?
        .ok_or_else(|| refused("has no `algoname`".into()))?;
    Ok((name, object))
}

/// A stage other than `build_catalog`.
fn stage(number: usize, raw: &RawValue, warnings: &mut Warnings) -> Result<Stage, PipelineError> {
    let (name, mut object) = stage_object(number, raw)?;
    let stage_name = StageName::new(Some(number), &name);
    let refused = |fault: Fault| match fault {
        Fault::Reason(reason) => PipelineError::Stage {
            stage: stage_name.clone(),
            reason,
        },
        Fault::Unsupported(form, support) => PipelineError::Unsupported {
            stage: stage_name.clone(),
            form,
            support,
        },
    };
    let operation = operation(&name, &mut object).map_err(refused)?;
    let common = (|| {
        Ok((
            object.text("uid")?,
            object.text("output")?.unwrap_or_default(),
            object.filter()?,
        ))
    })();
    let (uid, output, filter) = common.map_err(|reason: String| refused(reason.into()))?;
    if !output.is_empty() && !operation.takes_output() {
        warnings.unused_output(&stage_name);
    }
    if let Some((key, reason)) = object.without_effect {
        warnings.push(PipelineWarning::NoEffect {
            stage: Some(stage_name.clone()),
            key,
            reason,
        });
    }
    let mut connections = Vec::new();
    for takes in operation.links().takes {
        let uid = object.text(takes.key.as_str());
        if let Some(uid) = uid.map_err(|r| refused(r.into()))? {
            connections.push((takes.key, uid));
        }
    }
    warnings.unknown(Some(&stage_name), object);
    let mut stage = Stage::new(operation, filter, &output).map_err(|error| match error {
        PipelineError::Stage { reason, .. } => refused(reason.into()),
        PipelineError::Unsupported { form, support, .. } => {
            refused(Fault::Unsupported(form, support))
        }
        other => other,
    })?;
    for (key, uid) in connections {
        stage = stage.with_connection(key, &uid);
    }
    Ok(match uid {
        Some(uid) => stage.with_uid(&uid),
        None => stage,
    })
}

/// Why a stage is refused.
enum Fault {
    Reason(String),
    Unsupported(Option<&'static str>, Unsupported),
}

impl From<String> for Fault {
    fn from(reason: String) -> Self {
        Self::Reason(reason)
    }
}

impl From<&str> for Fault {
    fn from(reason: &str) -> Self {
        Self::Reason(reason.into())
    }
}

/// The operation of a stage, its keys taken from `object` (appendix B). A key
/// that is absent takes the default of the `set_parameters` of lasR's stage.
fn operation(name: &str, object: &mut Object<'_>) -> Result<Operation, Fault> {
    Ok(match name {
        "reader" | "reader_las" => Operation::Reader(queries(object)?),
        "info" => Operation::Info,
        "summarise" => Operation::Summarise {
            zwbin: object.number("zwbin")?.unwrap_or(2.0),
            iwbin: object.number("iwbin")?.unwrap_or(50.0),
            metrics: object.metrics("metrics")?.unwrap_or_default(),
        },
        "filter" => Operation::DeletePoints,
        "edit_attribute" => Operation::EditAttribute {
            attribute: object.text("attribute")?.unwrap_or_default(),
            value: object.number("value")?.unwrap_or(0.0),
        },
        "add_attribute" => {
            let data_type = object.required("data_type", Object::text)?;
            let scale = object.number("scale")?.unwrap_or(1.0);
            let offset = object.number("offset")?.unwrap_or(0.0);
            Operation::AddAttribute(Box::new(Attribute::new(
                object.required("name", Object::text)?,
                storage(&data_type)?,
                scaling(scale, offset)?,
                object.required("description", Object::text)?,
            )))
        }
        "remove_attribute" | "remove_attributes" | "keep_attributes" => {
            let one = object.text("name")?;
            let names = object.array("names", TEXTS, text)?;
            let keep = object.array("keep", TEXTS, text)?;
            match (one, names, keep) {
                (None, None, Some(keep)) => Operation::KeepAttributes(keep),
                (Some(_), ..) | (_, Some(_), _) if name == "keep_attributes" => {
                    return Err("it takes the attributes to keep in `keep`, no other key".into());
                }
                (Some(name), None, None) => Operation::RemoveAttributes(vec![name]),
                (None, Some(names), None) => Operation::RemoveAttributes(names),
                (None, None, None) => {
                    return Err("it names no attribute, in `name`, `names` or `keep`".into());
                }
                _ => return Err("it takes one of `name`, `names` and `keep`, not several".into()),
            }
        }
        "add_rgb" => Operation::AddRgb,
        "remove_rgb" => Operation::RemoveRgb,
        "set_crs" | "transform_crs" => {
            let epsg = object.integer("epsg")?.unwrap_or(0);
            let epsg = u32::try_from(epsg)
                .ok()
                .filter(|&code| code <= i32::MAX as u32);
            let epsg = epsg.ok_or("`epsg` is not an EPSG code")?;
            let epsg = Some(epsg).filter(|&code| code != 0);
            let wkt = object.text("wkt")?.filter(|wkt| !wkt.is_empty());
            match name {
                "transform_crs" => Operation::TransformCrs { epsg, wkt },
                _ => Operation::SetCrs { epsg, wkt },
            }
        }
        "stop_if" => {
            let condition = object.required("condition", Object::text)?;
            Operation::StopIf(match condition.as_str() {
                "outside_bbox" => {
                    let mut edge = |key| object.required(key, Object::number);
                    let edges = [edge("xmin")?, edge("ymin")?, edge("xmax")?, edge("ymax")?];
                    StopCondition::OutsideBox(rectangle(edges).ok_or("its box is inside out")?)
                }
                "chunk_id_below" => {
                    let index = object.required("index", Object::integer)?;
                    let index = i32::try_from(index);
                    StopCondition::ChunkIdBelow(index.map_err(|_| "`index` is out of range")?)
                }
                other => {
                    let reason = format!(
                        "`condition` must be `outside_bbox` or `chunk_id_below`, and is '{}'",
                        quote(other)
                    );
                    return Err(reason.into());
                }
            })
        }
        "nothing" => Operation::Nothing {
            read: object.boolean("read")?.unwrap_or(false),
            stream: object.boolean("stream")?.unwrap_or(false),
            r#loop: object.boolean("loop")?.unwrap_or(false),
        },
        "rasterize" => {
            let res = object.required("res", Object::number)?;
            if object.members.contains_key("connect") {
                for key in ["window", "method", "default_value"] {
                    if object.take(key).is_some() {
                        let reason = format!(
                            "`{key}` has no meaning with `connect`: the values are those of the \
                             triangulation at the centres of the cells"
                        );
                        return Err(reason.into());
                    }
                }
                Operation::RasterizeTriangulation { res }
            } else {
                Operation::Rasterize {
                    res,
                    window: object.number("window")?.unwrap_or(res),
                    method: object.required("method", Object::metrics)?,
                    // Rounded as lasR rounds it.
                    default_value: object.number("default_value")?.map(|value| value as f32),
                }
            }
        }
        "triangulate" => Operation::Triangulate {
            max_edge: object.required("max_edge", Object::number)?,
            attribute: object.required("use_attribute", Object::text)?,
        },
        "load_raster" => {
            let file = object.required("file", Object::text)?;
            let file = Location::parse(&file)
                .map_err(|error| shown_message(&format!("in `file`: {error}")))?;
            let band = object.integer("band")?.unwrap_or(1);
            Operation::LoadRaster {
                file,
                // What does not fit is no band of any file.
                band: u32::try_from(band)
                    .map_err(|_| format!("`band` counts from 1, and is {band}"))?,
            }
        }
        "hulls" => Operation::Hulls,
        "load_matrix" => {
            let numbers =
                object.required("matrix", |object, key| object.list(key, NUMBERS, number))?;
            let numbers: Result<[f64; 16], _> = numbers.try_into();
            let numbers = numbers.map_err(|numbers: Vec<f64>| {
                format!("`matrix` must hold 16 numbers, and holds {}", numbers.len())
            })?;
            Operation::LoadMatrix {
                matrix: Matrix::new(numbers).map_err(|error| error.to_string())?,
                check: object.boolean("check")?.unwrap_or(true),
            }
        }
        "transform_with" => Operation::TransformWith {
            operator: match object.text("operator")?.as_deref() {
                None | Some("-") => Operator::Subtract,
                Some("+") => Operator::Add,
                Some("=") => Operator::Set,
                Some(other) => {
                    let reason = format!(
                        "`operator` must be `-`, `+` or `=`, and is '{}'",
                        quote(other)
                    );
                    return Err(reason.into());
                }
            },
            bilinear: object.boolean("bilinear")?.unwrap_or(true),
            store_in: (object.text("store_in_attribute")?).filter(|name| !name.is_empty()),
        },
        // The defaults of the stage; those of lasR's function are 0.5, 1 and 0.5.
        "spikefree" => Operation::Spikefree {
            res: object.number("res")?.unwrap_or(1.0),
            freeze_distance: object.number("freeze_distance")?.unwrap_or(0.5),
            height_buffer: object.number("height_buffer")?.unwrap_or(0.5),
        },
        "focal" => {
            let name = object.text("fun")?;
            let name = name.as_deref().unwrap_or("mean");
            Operation::Focal {
                size: object.number("size")?.ok_or("`size` is missing")?,
                function: focal::Function::from_name(name).ok_or_else(|| {
                    format!(
                        "`fun` must be mean, median, sum, min or max, not '{}'",
                        quote(name)
                    )
                })?,
            }
        }
        "pit_fill" => {
            let mut cells = |key: &str, default, least: u32| -> Result<u32, String> {
                let given = object
                    .integer(key)?
                    .map_or(Some(default), |v| v.try_into().ok());
                given
                    .filter(|v| *v >= least)
                    .ok_or_else(|| format!("`{key}` must be a number of cells of {least} or more"))
            };
            let lap_size = cells("lap_size", 3, 1)?;
            let med_size = cells("med_size", 3, 1)?;
            let dil_radius = cells("dil_radius", 0, 0)?;
            let thr_lap = object.number("thr_lap")?.map_or(0.1, |v| v as f32);
            let thr_spk = object.number("thr_spk")?.map_or(-0.1, |v| v as f32);
            let parameters =
                pit_fill::Parameters::new(lap_size, thr_lap, thr_spk, med_size, dil_radius);
            Operation::PitFill {
                parameters: parameters.map_err(|error| error.to_string())?,
            }
        }
        "classify_with_ptd" => {
            // As `LASRptd::set_parameters` has them, not as the builder of lasR. That
            // reads a `rotation` too, and makes no use of it.
            if object.number("rotation")?.is_some_and(|angle| angle != 0.0) {
                object.without_effect = Some((
                    "rotation",
                    "the cells of this stage are not turned, nor are those of lasR",
                ));
            }
            let of = ptd::Parameters::default();
            let mut or = |key, default| -> Result<f64, String> {
                Ok(object.number(key)?.unwrap_or(default))
            };
            let parameters = ptd::Parameters {
                distance: or("distance", of.distance)?,
                angle: or("angle", of.angle)?,
                res: or("res", of.res)?,
                spacing: or("spacing", of.spacing)?,
                buffer: of.buffer,
                outlier: of.outlier,
                max_iter: match object.integer("max_iter")? {
                    None => of.max_iter,
                    Some(count) => match i32::try_from(count) {
                        Ok(count @ 0..) => count.unsigned_abs(),
                        _ => {
                            let most = i32::MAX;
                            let reason = "`max_iter` must be a whole number from 0 to";
                            return Err(format!("{reason} {most}").into());
                        }
                    },
                },
            };
            Operation::ClassifyWithPtd {
                parameters: single(&parameters),
                ring: object.number("buffer_size")?.map(as_single),
                class: class(object, 2)?,
            }
        }
        "write_las" => {
            let copc = copc(object)?;
            let mut small = |key| -> Result<Option<u8>, String> {
                // What does not fit is out of the range of both keys too.
                let value = object.integer(key)?;
                Ok(value.map(|value| u8::try_from(value).unwrap_or(u8::MAX)))
            };
            Operation::WriteLas {
                version: small("version")?,
                pdrf: small("pdrf")?,
                keep_buffer: object.boolean("keep_buffer")?.unwrap_or(false),
                copc,
                gps_time_type: match object.text("gps_time_type")?.as_deref() {
                    None => None,
                    Some("week") => Some(GpsTimeType::Week),
                    Some("adjusted") => Some(GpsTimeType::AdjustedStandard),
                    Some(other) => {
                        let reason = format!(
                            "`gps_time_type` must be `week` or `adjusted`, and is '{}'",
                            quote(other)
                        );
                        return Err(reason.into());
                    }
                },
            }
        }
        "write_cog" => Operation::WriteCog {
            resampling: match object.text("resampling")? {
                Some(name) => super::resampling(&name)?,
                None => Resampling::default(),
            },
        },
        "sampling_voxel" => {
            // lasR has one method here, and reads none.
            pixel_method(object, &["random"])?;
            Operation::SamplingVoxel {
                res: object.required("res", Object::number)?,
                shuffle_size: shuffle_size(object)?,
            }
        }
        "sampling_pixel" => Operation::SamplingPixel {
            res: object.required("res", Object::number)?,
            method: pixel_method(object, &["random", "min", "max"])?,
            use_attribute: object.text("use_attribute")?.unwrap_or_else(|| "Z".into()),
            shuffle_size: shuffle_size(object)?,
        },
        "sampling_poisson" => Operation::SamplingPoisson {
            distance: object.required("distance", Object::number)?,
            shuffle_size: shuffle_size(object)?,
        },
        "filter_grid" => Operation::FilterGrid {
            res: object.required("res", Object::number)?,
            operator: match object.text("operator")?.as_deref() {
                // The default of the stage; that of lasR's function is `min`.
                None | Some("" | "max") => Extreme::Highest,
                Some("min") => Extreme::Lowest,
                Some(other) => {
                    let reason = format!(
                        "`operator` must be `min` or `max`, and is '{}'",
                        quote(other)
                    );
                    return Err(reason.into());
                }
            },
        },
        "callback" => {
            // What pylasr says of the function, which is here that of the caller: addresses
            // in its memory, and what it does with the values that come back.
            for key in ["fun", "args", "no_las_update"] {
                object.take(key);
            }
            let is_list = |raw: &&RawValue| raw.get().trim_start().starts_with('[');
            let expose = object.members.get("expose").filter(|raw| is_list(raw));
            Operation::Callback {
                exposed: match expose.is_some() {
                    true => Exposed::names(object.texts("expose")?.unwrap_or_default())?,
                    false => {
                        let letters = object.text("expose")?;
                        Exposed::letters(letters.as_deref().unwrap_or("xyz"))?
                    }
                },
                drop_buffer: object.boolean("drop_buffer")?.unwrap_or(false),
            }
        }
        "keep_latest" => Operation::KeepLatest {
            res: object.required("res", Object::number)?,
            window: object.number("window")?.unwrap_or(3600.0),
            use_attribute: object
                .text("use_attribute")?
                .unwrap_or_else(|| canonical::GPS_TIME.name().into()),
        },
        "classify_with_ivf" => {
            let all = object.number("res")?.unwrap_or(5.0);
            let mut side = |key| object.number(key).map(|side| side.unwrap_or(all));
            let res = [side("res_x")?, side("res_y")?, side("res_z")?];
            let n = object.integer("n")?.unwrap_or(6);
            // How lasR counts, which changes no result.
            object.boolean("force_map")?;
            Operation::ClassifyWithIvf {
                res,
                n: u32::try_from(n)
                    .map_err(|_| "`n` must be a number of points from 0 to 4294967295")?,
                class: class(object, 18)?,
            }
        }
        "write_vpc" => Operation::WriteVpc {
            absolute_path: object.boolean("absolute_path")?.unwrap_or(false),
            use_gpstime: object.boolean("use_gpstime")?.unwrap_or(false),
        },
        "write_lax" => Operation::WriteLax {
            embedded: object.boolean("embedded")?.unwrap_or(false),
            overwrite: object.boolean("overwrite")?.unwrap_or(false),
        },
        "sort" => Operation::Sort {
            spatial: object.boolean("spatial")?.unwrap_or(true),
        },
        "classify_with_csf" => {
            // As the builder of lasR has them, which never writes `rigidness`.
            let of = csf::Parameters::default();
            // lasR rounds them so, which changes the result (ST-18).
            let mut single = |key, default: f32| {
                let value = object.number(key);
                value.map(|value| value.map_or(default, |value| value as f32))
            };
            let class_threshold = single("class_threshold", of.class_threshold)?;
            let cloth_resolution = single("cloth_resolution", of.cloth_resolution)?;
            let time_step = single("time_step", of.time_step)?;
            let mut count = |key: &str, default: u32| match object.integer(key)? {
                None => Ok(default),
                Some(count) => match i32::try_from(count) {
                    Ok(count @ 0..) => Ok(count.unsigned_abs()),
                    _ => Err(format!(
                        "`{key}` must be a whole number from 0 to {}",
                        i32::MAX
                    )),
                },
            };
            Operation::ClassifyWithCsf {
                parameters: csf::Parameters {
                    class_threshold,
                    cloth_resolution,
                    time_step,
                    rigidness: count("rigidness", of.rigidness)?,
                    iterations: count("iterations", of.iterations)?,
                    slope_smooth: object.boolean("slope_smooth")?.unwrap_or(of.slope_smooth),
                },
                class: class(object, 2)?,
            }
        }
        "classify_with_sor" => Operation::ClassifyWithSor {
            k: count(object, "k", 10, "neighbours from 2")?,
            m: object.number("m")?.unwrap_or(3.0),
            class: class(object, 18)?,
        },
        "classify_with_ipf" => Operation::ClassifyWithIpf {
            radius: object.number("radius")?.unwrap_or(1.0),
            n: count(object, "n", 0, "points from 0")?,
            class: class(object, 18)?,
        },
        "neighborhood_metrics" => Operation::NeighborhoodMetrics {
            k: count(object, "k", 0, "neighbours from 0")?,
            r: object.number("r")?.unwrap_or(0.0),
            metrics: object.metrics("metrics")?.unwrap_or_default(),
        },
        "local_maximum" => Operation::LocalMaximum {
            tops: Tops {
                min_height: object.number("min_height")?.unwrap_or(2.0),
                windows: windows(object)?,
            },
            attribute: object
                .text("use_attribute")?
                .unwrap_or_else(|| canonical::Z.into()),
            record: object.boolean("record_attributes")?.unwrap_or(false),
            store_in: (object.text("store_in_attribute")?).filter(|name| !name.is_empty()),
        },
        "region_growing" => Operation::RegionGrowing {
            th_tree: object.number("th_tree")?.unwrap_or(2.0),
            th_seed: object.number("th_seed")?.unwrap_or(0.45),
            th_cr: object.number("th_cr")?.unwrap_or(0.55),
            max_cr: object.number("max_cr")?.unwrap_or(20.0),
        },
        "random_walker" => {
            let of = walker::Parameters::default();
            let mut number = |key, absent| object.number(key).map(|v| v.unwrap_or(absent));
            Operation::RandomWalker {
                parameters: walker::Parameters {
                    th_tree: number("th_tree", of.th_tree)?,
                    th_cr: number("th_cr", of.th_cr)?,
                    max_cr: number("max_cr", of.max_cr)?,
                    beta: number("beta", of.beta)?,
                },
            }
        }
        "multichm" => multichm(object)?,
        "svd" => Operation::Svd {
            k: count(object, "k", 0, "neighbours from 0")?,
            r: object.number("r")?.unwrap_or(0.0),
            features: features(&object.text("features")?.unwrap_or_default())?,
            always_up: object.boolean("always_up")?.unwrap_or(false),
        },
        "build_catalog" => {
            return Err("it must be the first stage, and the only one of its name".into());
        }
        other => return Err(Fault::Unsupported(None, catalogue::unsupported(other))),
    })
}

/// The `method` of a stage `sampling_*`, one of those `allowed`.
fn pixel_method(object: &mut Object<'_>, allowed: &[&str]) -> Result<PixelMethod, Fault> {
    let method = object.text("method")?;
    let method = method.as_deref().unwrap_or("random");
    match method {
        _ if !allowed.contains(&method) => {
            let names: Vec<String> = allowed.iter().map(|name| format!("`{name}`")).collect();
            let names = names.join(" or ");
            let reason = format!("`method` must be {names}, and is '{}'", quote(method));
            Err(reason.into())
        }
        "min" => Ok(PixelMethod::Min),
        "max" => Ok(PixelMethod::Max),
        _ => Ok(PixelMethod::Random),
    }
}

/// The `shuffle_size` of a stage `sampling_*`.
fn shuffle_size(object: &mut Object<'_>) -> Result<i32, Fault> {
    let size = object.integer("shuffle_size")?.unwrap_or(10_000);
    Ok(i32::try_from(size).map_err(|_| "`shuffle_size` is out of range")?)
}

/// The features of an `svd`, by their letters.
pub(super) fn features(letters: &str) -> Result<Features, String> {
    Features::parse(letters).map_err(|unknown| {
        format!("`features` must hold letters of `CEapslocein`, or `*` for all: {unknown}")
    })
}

/// A number of points; `what` says of which, and from where on.
fn count(object: &mut Object<'_>, key: &str, absent: usize, what: &str) -> Result<usize, Fault> {
    let count = object.integer(key)?.map(usize::try_from);
    let count = count.unwrap_or(Ok(absent));
    Ok(count.map_err(|_| format!("`{key}` must be a number of {what}"))?)
}

/// A `multichm`, whose defaults are those of the fork that has it.
fn multichm(object: &mut Object<'_>) -> Result<Operation, Fault> {
    let windows = windows(object)?;
    let report_top = match object.text("report")?.as_deref() {
        None | Some("" | "z") => false,
        Some("zrep") => true,
        Some(other) => {
            let reason = format!("`report` must be `z` or `zrep`, and is '{}'", quote(other));
            return Err(reason.into());
        }
    };
    let use_max = object.boolean("use_max")?.unwrap_or(false);
    let lit_union = object.boolean("lit_union")?.unwrap_or(false);
    let mut number = |key, absent| object.number(key).map(|v| v.unwrap_or(absent));
    let of = layers::Depth::default();
    Ok(Operation::Multichm {
        res: number("res", 1.0)?,
        parameters: Box::new(layers::Parameters {
            windows,
            min_height: number("min_height", 2.0)?,
            layer_thickness: number("layer_thickness", 0.5)?,
            dist_2d: number("dist_2d", 3.0)?,
            dist_3d: number("dist_3d", 5.0)?,
            use_max,
            depth: layers::Depth {
                depth_max: number("depth_max", of.depth_max)?,
                near_2d: number("near_2d", of.near_2d)?,
                zmin: number("zmin", of.zmin)?,
                zmin_surface: number("zmin_surface", of.zmin_surface)?,
                lit_union,
                cover_min: number("cover_min", of.cover_min)?,
                report_top,
            },
        }),
    })
}

/// The windows of a `local_maximum` or a `multichm`: those of a table when it gives one, whatever `ws`
/// says, as in lasR (FX-31).
fn windows(object: &mut Object<'_>) -> Result<Windows, Fault> {
    let table = object.list("ws_lut", NUMBERS, number)?;
    let min = object.number("ws_lut_min")?.unwrap_or(0.0);
    let step = object.number("ws_lut_step")?.unwrap_or(0.5);
    let windows = match table.filter(|table| !table.is_empty()) {
        Some(table) => {
            object.number("ws")?;
            Windows::table(min, step, table).map_err(|error| match error {
                WindowsError::Step(_) => "`ws_lut_step` must be a number above 0",
                WindowsError::Min(_) => "`ws_lut_min` must be a number",
                _ => "`ws_lut` must hold numbers above 0",
            })
        }
        None => Windows::fixed(object.required("ws", Object::number)?)
            .map_err(|_| "`ws` must be a number above 0"),
    };
    Ok(windows?)
}

/// The `class` that a stage gives.
fn class(object: &mut Object<'_>, default: u8) -> Result<u8, Fault> {
    let class = object.integer("class")?;
    let class = class.map_or(Ok(default), u8::try_from);
    Ok(class.map_err(|_| "`class` must be a class from 0 to 255")?)
}

/// The keys of `write_las` for a COPC file (IO-64); `None` when it writes none, and
/// they are keys that it does not know.
fn copc(object: &mut Object<'_>) -> Result<Option<Box<CopcOptions>>, Fault> {
    let output = object.members.get("output").and_then(|raw| text(raw.get()));
    if !output.is_some_and(|output| super::is_copc(&output)) {
        return Ok(None);
    }
    let of = octree::Options::default();
    // -1 is what lasR writes for a value that was not given. What does not fit is out
    // of the range of every key.
    let mut whole = |key| -> Result<Option<Option<u32>>, String> {
        let value = object.integer(key)?;
        Ok(value.map(|v| (v != -1).then(|| u32::try_from(v).unwrap_or(u32::MAX))))
    };
    let options =
        CopcOptions {
            octree: octree::Options {
                density: match whole("density")? {
                    Some(density) => density.unwrap_or(0),
                    None => of.density,
                },
                max_depth: whole("max_depth")?.flatten(),
                max_extra_depth: whole("max_extra_depth")?.unwrap_or(of.max_extra_depth),
                max_points: whole("max_points_per_chunk")?
                    .flatten()
                    .unwrap_or(of.max_points),
            },
            bbox: match object.list("bbox", NUMBERS, number)?.as_deref() {
                None => None,
                Some(edges) => Some(edges.try_into().map_err(|_| {
                    format!("`bbox` must hold 6 numbers, and holds {}", edges.len())
                })?),
            },
        };
    // lasR has two writers, and asks which.
    object.boolean("experimental_writer")?;
    Ok(Some(Box::new(options)))
}

/// The queries of a reader, circles first (DM-19), and its area (ST-41).
fn queries(object: &mut Object<'_>) -> Result<Queries, Fault> {
    let mut queries = Vec::new();
    if let Some([x, y, radius]) = columns(object, ["xcenter", "ycenter", "radius"])? {
        queries.reserve_exact(x.len());
        for ((x, y), radius) in x.into_iter().zip(y).zip(radius) {
            queries.push(Query::Circle { x, y, radius });
        }
    }
    if let Some(edges) = columns(object, ["xmin", "ymin", "xmax", "ymax"])? {
        let [xmin, ymin, xmax, ymax] = edges;
        queries.reserve_exact(xmin.len());
        for (i, &west) in xmin.iter().enumerate() {
            let query = rectangle([west, ymin[i], xmax[i], ymax[i]]);
            let inside_out = || format!("rectangle {} has a minimum above its maximum", i + 1);
            queries.push(Query::Rectangle(query.ok_or_else(inside_out)?));
        }
    }
    let Some(wkt) = object.text("aoi")?.filter(|wkt| !wkt.is_empty()) else {
        return Ok(queries.into());
    };
    let area = Area::from_wkt(&wkt).map_err(|error| format!("`aoi`: {error}"))?;
    if queries
        .iter()
        .any(|query| matches!(query, Query::Circle { .. }))
    {
        return Err("`aoi` clips rectangles, and cannot be combined with circles".into());
    }
    if queries.is_empty() {
        queries.extend(area.boxes().iter().copied().map(Query::Rectangle));
    }
    Ok(Queries::within(queries, area))
}

/// The lists that describe the queries of one kind, of one length; `None` when
/// the reader has none of them.
fn columns<const N: usize>(
    object: &mut Object<'_>,
    keys: [&str; N],
) -> Result<Option<[Vec<f64>; N]>, Fault> {
    if keys.iter().all(|key| !object.members.contains_key(*key)) {
        return Ok(None);
    }
    let mut lists = [const { Vec::new() }; N];
    for (key, list) in keys.iter().zip(&mut lists) {
        *list = object.list(key, NUMBERS, number)?.unwrap_or_default();
    }
    let all = keys.map(|key| format!("`{key}`")).join(", ");
    if lists.iter().any(|list| list.len() != lists[0].len()) {
        return Err(format!("{all} must hold as many numbers as one another").into());
    }
    if lists[0].is_empty() {
        // lasR reads the whole catalog then (V141).
        return Err(format!("{all} hold no query").into());
    }
    Ok(Some(lists))
}

fn rectangle([xmin, ymin, xmax, ymax]: [f64; 4]) -> Option<BoundingBox> {
    BoundingBox::new(xmin, ymin, xmax, ymax).ok()
}

/// The storage that a `data_type` of `add_attribute` names.
pub(super) fn storage(data_type: &str) -> Result<StorageType, String> {
    Ok(match data_type {
        "uchar" => StorageType::U8,
        "char" => StorageType::I8,
        "ushort" => StorageType::U16,
        "short" => StorageType::I16,
        "uint" => StorageType::U32,
        "int" => StorageType::I32,
        "uint64" => StorageType::U64,
        "int64" => StorageType::I64,
        "float" => StorageType::F32,
        "double" => StorageType::F64,
        other => {
            return Err(format!(
                "`data_type` must be `uchar`, `char`, `ushort`, `short`, `uint`, `int`, \
                 `uint64`, `int64`, `float` or `double`, and is '{}'",
                quote(other)
            ));
        }
    })
}

pub(super) fn scaling(scale: f64, offset: f64) -> Result<Scaling, String> {
    Scaling::new(scale, offset)
        .map_err(|_| "`scale` must be a number other than 0, and `offset` a number".into())
}

const TEXTS: &str = "an array of strings";
const NUMBERS: &str = "an array of numbers";
const INTEGERS: &str = "an array of integers";

/// The members of a JSON object, those that were not taken yet. Of members of
/// one name the last counts, as in lasR's parser.
#[derive(Default)]
struct Object<'a> {
    members: BTreeMap<String, &'a RawValue>,
    /// A key that was read and changes nothing, and why.
    without_effect: Option<(&'static str, &'static str)>,
}

impl<'a> Object<'a> {
    fn new(raw: &'a RawValue) -> Option<Self> {
        let members = serde_json::from_str(raw.get()).ok()?;
        Some(Self {
            members,
            without_effect: None,
        })
    }

    fn take(&mut self, key: &str) -> Option<&'a RawValue> {
        self.members.remove(key)
    }

    /// The value of a key, which `decode` must read.
    fn value<T>(
        &mut self,
        key: &str,
        shape: &str,
        mut decode: impl FnMut(&str) -> Option<T>,
    ) -> Result<Option<T>, String> {
        let Some(raw) = self.take(key) else {
            return Ok(None);
        };
        let value = decode(raw.get()).ok_or_else(|| wrong_shape(key, shape, raw.get()))?;
        Ok(Some(value))
    }

    fn text(&mut self, key: &str) -> Result<Option<String>, String> {
        self.value(key, "a string", text)
    }

    fn number(&mut self, key: &str) -> Result<Option<f64>, String> {
        self.value(key, "a number", number)
    }

    fn integer(&mut self, key: &str) -> Result<Option<i64>, String> {
        self.value(key, "an integer", whole)
    }

    fn boolean(&mut self, key: &str) -> Result<Option<bool>, String> {
        self.value(key, "a boolean", |raw| raw.parse().ok())
    }

    fn texts(&mut self, key: &str) -> Result<Option<Vec<String>>, String> {
        self.list(key, TEXTS, text)
    }

    /// The metrics that a list names.
    fn metrics(&mut self, key: &str) -> Result<Option<Metrics>, String> {
        let names = self.texts(key)?;
        let metrics = names.map(Metrics::new).transpose();
        metrics.map_err(|error| format!("`{key}`: {error}"))
    }

    /// A list: an array, or its only element alone; `null` is as absent
    /// (`get_vector` in `src/LASRcore/Stage.h`). R's own writer of JSON
    /// writes a vector of one element so.
    fn list<T>(
        &mut self,
        key: &str,
        shape: &str,
        mut decode: impl FnMut(&str) -> Option<T>,
    ) -> Result<Option<Vec<T>>, String> {
        let found = self.value(key, shape, |raw| {
            if raw == "null" {
                Some(None)
            } else if let Some(elements) = elements(raw) {
                // Counted first, since a list that grows holds three times its
                // size; up to the first that is wrong, since room for the
                // others could be 50 times their text.
                let good = elements.clone().take_while(|e| decode(e.get()).is_some());
                let mut list = Vec::with_capacity(good.count());
                for element in elements {
                    list.push(decode(element.get())?);
                }
                Some(Some(list))
            } else {
                Some(Some(vec![decode(raw)?]))
            }
        })?;
        Ok(found.flatten())
    }

    /// A list that lasR reads from an array alone (`get<std::vector>`).
    fn array<T>(
        &mut self,
        key: &str,
        shape: &str,
        decode: impl FnMut(&str) -> Option<T>,
    ) -> Result<Option<Vec<T>>, String> {
        match self.members.get(key) {
            Some(raw) if !raw.get().starts_with('[') => Err(wrong_shape(key, shape, raw.get())),
            _ => self.list(key, shape, decode),
        }
    }

    /// The texts of a filter: here `null` is no list, as in lasR.
    fn filter(&mut self) -> Result<Vec<String>, String> {
        let null = |raw: &&RawValue| raw.get() == "null";
        if self.members.get("filter").is_some_and(null) {
            return Err(wrong_shape("filter", TEXTS, "null"));
        }
        Ok(self.texts("filter")?.unwrap_or_default())
    }

    /// The value of a key without default.
    fn required<T>(
        &mut self,
        key: &str,
        get: impl FnOnce(&mut Self, &str) -> Result<Option<T>, String>,
    ) -> Result<T, String> {
        get(self, key)?.ok_or_else(|| format!("the key `{key}` is missing"))
    }
}

/// The elements of a valid JSON array, found one at a time; `None` when the
/// value is not one.
fn elements(raw: &str) -> Option<Elements<'_>> {
    let inside = raw.strip_prefix('[')?.strip_suffix(']')?;
    Some(Elements(inside))
}

#[derive(Clone)]
struct Elements<'a>(&'a str);

impl<'a> Iterator for Elements<'a> {
    type Item = &'a RawValue;

    fn next(&mut self) -> Option<&'a RawValue> {
        let mut values = serde_json::Deserializer::from_str(self.0).into_iter::<&RawValue>();
        let value = values.next()?.ok()?;
        let after = self.0.get(values.byte_offset()..)?.trim_ascii_start();
        self.0 = after.strip_prefix(',').unwrap_or(after);
        Some(value)
    }
}

/// Says what a key must hold and what it holds, without quoting it.
fn wrong_shape(key: &str, shape: &str, raw: &str) -> String {
    let found = match raw.as_bytes().first() {
        Some(b'"') if text(raw).is_none() => "holds an escape that is no character",
        Some(b'"') => "is a string",
        Some(b'[') => "is an array",
        Some(b'{') => "is an object",
        Some(b't' | b'f') => "is a boolean",
        Some(b'n') => "is null",
        _ if !shape.ends_with("integer") && shape != "a number" => "is a number",
        _ => match number(raw) {
            Some(n) if n.fract() != 0.0 => "has a fraction",
            _ => "is too large",
        },
    };
    let found = match (found, shape) {
        ("is an array", _) if shape.starts_with("an array") => "holds something else",
        _ => found,
    };
    format!("`{key}` must be {shape}, and {found}")
}

fn text(raw: &str) -> Option<String> {
    serde_json::from_str(raw).ok()
}

fn number(raw: &str) -> Option<f64> {
    serde_json::from_str(raw).ok()
}

/// A whole number, also written `4.0`, up to 2^53, beyond which an `f64` no
/// longer tells whole numbers apart.
fn whole(raw: &str) -> Option<i64> {
    serde_json::from_str(raw).ok().or_else(|| {
        number(raw)
            .filter(|n| n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_992.0)
            // Exact: a whole number that both types hold.
            .map(|n| n as i64)
    })
}

/// The warnings on a document, a bounded number of them.
#[derive(Default)]
struct Warnings {
    kept: Vec<PipelineWarning>,
    omitted: usize,
}

impl Warnings {
    fn push(&mut self, warning: PipelineWarning) {
        if self.kept.len() < MAX_WARNINGS_PER_KIND {
            self.kept.push(warning);
        } else {
            self.omitted += 1;
        }
    }

    /// The output of a stage that writes none.
    fn unused_output(&mut self, stage: &StageName) {
        self.push(PipelineWarning::NoEffect {
            stage: Some(stage.clone()),
            key: "output",
            reason: "the stage does not use it",
        });
    }

    /// The keys that nothing took.
    fn unknown(&mut self, stage: Option<&StageName>, object: Object<'_>) {
        for key in object.members.keys() {
            self.push(PipelineWarning::UnknownKey {
                stage: stage.cloned(),
                key: quote(key),
            });
        }
    }

    fn finish(mut self) -> Vec<PipelineWarning> {
        if self.omitted > 0 {
            self.kept.push(PipelineWarning::Omitted(self.omitted));
        }
        self.kept
    }
}
