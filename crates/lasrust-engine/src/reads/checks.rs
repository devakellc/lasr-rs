//! What is found wrong with a run before it reads a point (EN-10): what its
//! stages do to the attributes of the points, how the sources of a chunk go
//! together (DM-9, DM-14), GPS times of two encodings (D137), the most points of a
//! chunk (DM-12), and the files that it writes (EN-34, EN-35).

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use lasrust_algo::{Change, Descriptors, Operand, UnreadOnce, attributes};
use lasrust_core::alias::canonical_of_alias;
use lasrust_core::attribute::canonical;
use lasrust_core::cloud::{GpsTimeType, MAX_POINTS};
use lasrust_core::{Attribute, Crs, CrsKind, LinearUnit, Schema};
use lasrust_io::las::PointFormat;
use lasrust_io::{Catalog, CatalogSource, ChunkWarnings, Location, describe_crs};

use super::error::{GpsSources, NAMES_TOLD, ReadError, ReadWarning};
use super::far::Fit;
use super::indexes::{self, Indexes};
use super::moves::Moves;
use super::share::{Density, edges};
use super::units::kept_of_plain;
use super::{Mode, ReadPlan};
use crate::describe::{Description, Files, Names, needs_one_chunk, replaces_gps_times};
use crate::output::{ChunkTags, Claims, OutputName, OutputPath};
use crate::pipeline::{
    Operation, Pipeline, PixelMethod, ProductKind, Stage, StageName, is_coordinate,
};
use crate::plan::{Chunk, Owners, box_to_read};
use crate::raster_file::{RasterFile, Shown, differ};
use crate::summarise::Summarise;

/// How many times as many points as its area says a chunk of a remote source with
/// an octree may hold before its nodes are looked at while the run is planned.
const DENSER: f64 = 4.0;

/// The most names of descriptors of one name that a warning lists.
const CARRIED_TOLD: usize = 3;

/// The files that a run writes, each claimed before anything is read (EN-35).
#[derive(Debug, Default)]
pub struct Outputs {
    /// For each stage, the file of each chunk by its place, in order, or the
    /// one file of the run at the place `None`.
    pub(super) stages: Vec<Vec<(Option<usize>, OutputPath)>>,
    /// The VRT of a stage whose files, one for each chunk, are listed in one (IO-58).
    vrts: BTreeMap<usize, OutputPath>,
    /// The indexes that are made before the chunks run (ST-37).
    pub(super) indexes: Option<Indexes>,
}

impl Outputs {
    /// The file that a stage, by its index, writes for the chunk at a place, or
    /// for the run; `None` when it writes none, as for a chunk that is stopped
    /// before it.
    pub fn of(&self, stage: usize, place: usize) -> Option<&OutputPath> {
        let files = self.stages.get(stage)?;
        if let [(None, file)] = &files[..] {
            return Some(file);
        }
        let at = files.binary_search_by_key(&Some(place), |(place, _)| *place);
        files.get(at.ok()?).map(|(_, file)| file)
    }

    /// The file that a stage writes for this chunk alone, and that gets its name when
    /// the chunk ends: no file of a VRT, which is a part of an output of the run.
    pub(crate) fn of_chunk(&self, stage: usize, place: usize) -> Option<&OutputPath> {
        self.of(stage, place)
            .filter(|_| self.of_run(stage).is_none() && self.vrt(stage).is_none())
    }

    /// The indexes that `write_lax` makes before the chunks run.
    pub(crate) fn indexes(&self) -> Option<&Indexes> {
        self.indexes.as_ref()
    }

    /// The VRT that lists the files of a stage.
    pub(crate) fn vrt(&self, stage: usize) -> Option<&OutputPath> {
        self.vrts.get(&stage)
    }

    /// The files of a stage that get their names when the run ends, each with the place
    /// of the chunk that it is made of alone.
    pub(crate) fn at_the_end(
        &self,
        stage: usize,
    ) -> impl Iterator<Item = (Option<usize>, &OutputPath)> {
        let vrt = self.vrt(stage);
        let files = self.stages.get(stage).into_iter().flatten();
        files
            .filter(move |(place, _)| place.is_none() || vrt.is_some())
            .map(|(place, file)| (*place, file))
            .chain(vrt.map(|file| (None, file)))
    }

    /// The one file that a stage writes for the run.
    pub(crate) fn of_run(&self, stage: usize) -> Option<&OutputPath> {
        match &self.stages.get(stage)?[..] {
            [(None, file)] => Some(file),
            _ => None,
        }
    }

    /// All of them.
    pub fn iter(&self) -> impl Iterator<Item = &OutputPath> {
        let files = self.stages.iter().flatten().map(|(_, file)| file);
        files.chain(self.vrts.values())
    }
}

/// Names a stage for a message.
pub(super) fn name(pipeline: &Pipeline, stage: usize) -> StageName {
    pipeline.stage_name(stage).unwrap_or(StageName {
        number: None,
        algoname: String::new(),
    })
}

/// Whether a stage is a `sampling_poisson` in the order of the points: what it leaves
/// depends on how the run is cut, whatever the buffer (D272).
fn depends_on_chunks(operation: &Operation) -> bool {
    matches!(operation, Operation::SamplingPoisson { shuffle_size, .. } if *shuffle_size <= 0)
}

/// The sizes of the voxels or cells of a stage along X, Y and Z, where it has some whose
/// number goes by the coordinates (FX-17); a cell has none along Z.
fn cells(operation: &Operation) -> Option<[Option<f64>; 3]> {
    match operation {
        Operation::SamplingVoxel { res, .. } => Some([Some(*res); 3]),
        Operation::SamplingPixel { res, .. }
        | Operation::FilterGrid { res, .. }
        | Operation::KeepLatest { res, .. } => Some([Some(*res), Some(*res), None]),
        Operation::ClassifyWithIvf { res, .. } => Some(res.map(Some)),
        _ => None,
    }
}

/// That the voxels and cells of the stages before `stopped` can be told apart in the box
/// that a source declares, at one place of it at least (EN-10): what its points say more
/// is known in the run.
fn too_fine(
    plan: &ReadPlan<'_>,
    source: &CatalogSource,
    stopped: Option<usize>,
) -> Result<(), ReadError> {
    if source.point_count() == Some(0) {
        return Ok(());
    }
    let bounds = source.bounds();
    let ends = [
        Some([bounds.xmin(), bounds.xmax()]),
        Some([bounds.ymin(), bounds.ymax()]),
        source.z(),
    ];
    // Behind a `transform_with` or a `transform_crs` the points are not in that box any more.
    let before = plan.pipeline.stages().iter().enumerate();
    let before = before
        .take(stopped.unwrap_or(usize::MAX))
        .take_while(|(_, stage)| {
            !matches!(
                stage.operation(),
                Operation::TransformWith { .. } | Operation::TransformCrs { .. }
            )
        });
    for (index, stage) in before {
        let sizes = cells(stage.operation()).into_iter().flatten().zip(ends);
        for (size, ends) in sizes.filter_map(|(size, ends)| size.zip(ends)) {
            lasrust_algo::check_between(size, ends).map_err(|error| ReadError::Cells {
                stage: name(plan.pipeline, index),
                source: source.location().to_string(),
                error,
            })?;
        }
    }
    Ok(())
}

/// The value by which a stage chooses among points.
fn compared(operation: &Operation) -> Option<Operand> {
    match operation {
        Operation::SamplingPixel {
            method: PixelMethod::Min | PixelMethod::Max,
            use_attribute,
            ..
        }
        | Operation::KeepLatest { use_attribute, .. } => Operand::parse(use_attribute),
        Operation::Triangulate { attribute, .. } | Operation::LocalMaximum { attribute, .. } => {
            Some(Operand::canonical(attribute))
        }
        _ => None,
    }
}

/// What a stage does to the attributes of points of this schema.
pub(crate) fn change(
    pipeline: &Pipeline,
    index: usize,
    schema: &Schema,
    descriptors: Descriptors,
) -> Result<Change, lasrust_algo::AttributeError> {
    let stage = &pipeline.stages()[index];
    match stage.operation() {
        Operation::EditAttribute { attribute, .. } => {
            let every_point = stage.filter().is_empty();
            attributes::plan_edit(schema, attribute, every_point, descriptors)
        }
        Operation::AddAttribute(added) => attributes::plan_add(schema, added, descriptors),
        Operation::RemoveAttributes(names) => attributes::plan_remove(schema, names, descriptors),
        Operation::KeepAttributes(names) => attributes::plan_keep(schema, names, descriptors),
        Operation::AddRgb => Ok(attributes::plan_add_rgb(schema)),
        Operation::RemoveRgb => Ok(attributes::plan_remove_rgb(schema)),
        // Of some of the points.
        Operation::ClassifyWithIvf { .. }
        | Operation::ClassifyWithSor { .. }
        | Operation::ClassifyWithIpf { .. }
        | Operation::ClassifyWithCsf { .. }
        | Operation::ClassifyWithPtd { .. } => {
            let class = canonical::CLASSIFICATION;
            attributes::plan_edit(schema, class.name(), false, descriptors)
        }
        Operation::Svd { features, .. } => {
            let every_point = stage.filter().is_empty();
            attributes::plan_give(schema, &features.attributes(), every_point, descriptors)
        }
        Operation::LocalMaximum {
            store_in: Some(name),
            ..
        } => attributes::plan_edit(schema, name, true, descriptors),
        // A matrix moves the points and stores nothing in an attribute.
        Operation::TransformWith { store_in, .. } if pipeline.moves_by(index).is_none() => {
            let name = store_in.as_deref().unwrap_or(canonical::Z);
            attributes::plan_store(schema, name, descriptors)
        }
        _ => Ok(Change::default()),
    }
}

/// The schemas of the points before each stage, given that of the points read,
/// which every stage can work on.
pub(crate) fn schemas(pipeline: &Pipeline, moves: &Moves, read: &Schema) -> Vec<Schema> {
    let mut schema = read.clone();
    let mut all = Vec::with_capacity(pipeline.stages().len());
    for index in 0..pipeline.stages().len() {
        all.push(schema.clone());
        if let Ok(change) = change(pipeline, index, &schema, Descriptors::AllRead) {
            let _ = change.apply_to_schema(&mut schema);
        }
        let _ = moves.apply(index, &mut schema);
    }
    all
}

/// That the stages after a matrix can do with the chunks of the run (D251).
pub(super) fn after_matrix(plan: &ReadPlan<'_>) -> Result<(), ReadError> {
    let chunks = plan.chunks.len();
    let mut all = 0..plan.descriptions.len();
    let found = all.find_map(|index| {
        let reason = needs_one_chunk(plan.pipeline, &plan.descriptions, index, |at| {
            plan.moves.by(at).is_some()
        })?;
        Some((index, reason))
    });
    match found {
        Some((stage, (moved, reason))) if chunks > 1 => Err(ReadError::AfterMatrix {
            stage: name(plan.pipeline, stage),
            moved: name(plan.pipeline, moved),
            reason,
            chunks,
        }),
        _ => Ok(()),
    }
}

/// That crowns are taken in a run of one chunk alone: in one of several the numbers of
/// their trees are known when all chunks have ended (D387).
pub(super) fn crowns(plan: &ReadPlan<'_>) -> Result<(), ReadError> {
    let chunks = plan.chunks.len();
    let stages = plan.pipeline.stages().iter().enumerate();
    let mut crowns = stages.filter(|(_, stage)| stage.operation().makes_crowns());
    let taken = crowns.find_map(|(maker, _)| Some((plan.pipeline.takers(maker).next()?, maker)));
    match taken {
        Some((stage, maker)) if chunks > 1 => Err(ReadError::Crowns {
            stage: name(plan.pipeline, stage),
            maker: name(plan.pipeline, maker),
            chunks,
        }),
        _ => Ok(()),
    }
}

/// That no query is stopped between two stages that write triangles, the later of them for
/// the run, where a query that goes on reads points of it: a point keeps one owner, that at
/// the first of these stages, and the triangles that the two share would be in no file of
/// the later one (D424, D437).
pub(super) fn triangles(plan: &ReadPlan<'_>) -> Result<(), ReadError> {
    let Some(first) = plan.writers_of_triangles().next() else {
        return Ok(());
    };
    if plan.pipeline.catalog().independent_files {
        return Ok(());
    }
    // Files of each query have its triangles whatever the others own (D423).
    let of_run = |writer: &usize| plan.descriptions[*writer].triangles == Files::Merged;
    for chunk in plan.chunks.iter() {
        let Some(stop) = plan.stopped_at(&chunk).filter(|&at| at > first) else {
            continue;
        };
        let later = plan.writers_of_triangles().filter(|&writer| writer > stop);
        let last = later.filter(of_run).find(|&writer| {
            let goes_on = |place| plan.gets_to(place, writer);
            Owners::is_read_by(&plan.chunks, &chunk, goes_on)
        });
        if let Some(last) = last {
            return Err(ReadError::StopBetween {
                stage: name(plan.pipeline, stop),
                first: name(plan.pipeline, first),
                last: name(plan.pipeline, last),
            });
        }
    }
    Ok(())
}

/// That no stage which measures in space ([`measures_space`]) gets points with
/// geographic coordinates (D343), given the CRS of the points where each stage is.
///
/// [`measures_space`]: crate::describe::Description::measures_space
pub(super) fn measures_space(
    pipeline: &Pipeline,
    descriptions: &[Description],
    crs: &[Option<Crs>],
) -> Result<(), ReadError> {
    for (index, (description, crs)) in descriptions.iter().zip(crs).enumerate() {
        let info = crs.as_ref().map(Crs::info);
        if let Some(info) = info.filter(|_| description.measures_space)
            && info.horizontal_kind == Some(CrsKind::Geographic)
        {
            return Err(ReadError::Geographic {
                stage: name(pipeline, index),
                crs: describe_crs(info),
            });
        }
    }
    Ok(())
}

/// Warns of a stage that measures in space where the sources have heights in units that
/// are known and differ (D342): it takes that of the first. After a `set_crs` they are
/// in its unit. A CRS that says nothing of heights is no reason for a warning.
pub(super) fn units_of_heights(
    pipeline: &Pipeline,
    descriptions: &[Description],
    catalog: &Catalog,
) -> Option<ReadWarning> {
    let stages = pipeline.stages();
    let before = stages
        .iter()
        .take_while(|stage| !matches!(stage.operation(), Operation::SetCrs { .. }));
    let index = descriptions[..before.count()]
        .iter()
        .position(|d| d.measures_space)?;
    let unit = |source: &CatalogSource| source.crs()?.info().vertical_unit.clone();
    let source = catalog.sources().first()?;
    let first = unit(source)?;
    // The two feet differ by 2e-6, which is nothing to a length of a stage.
    let differs = |unit: &LinearUnit| (unit.factor / first.factor - 1.0).abs() > 1e-5;
    let mut others = (catalog.sources().iter())
        .filter_map(|source| Some((source, unit(source).filter(differs)?)));
    let (other, its) = others.next()?;
    Some(ReadWarning::Heights {
        stage: name(pipeline, index),
        first: (source.location().clone(), first.name),
        other: (other.location().clone(), its.name),
        count: 1 + others.count(),
    })
}

/// Checks the raster files against the points: that each meets a chunk, as lasR asks, and
/// what is known of the CRS and of the grid (ST-15).
pub(super) fn rasters(
    plan: &ReadPlan<'_>,
    warnings: &mut Vec<ReadWarning>,
) -> Result<(), ReadError> {
    for (index, file) in plan.rasters.iter().enumerate() {
        let Some(file) = file else { continue };
        // Two stages may read one file.
        for warning in file.warnings().iter().cloned().map(ReadWarning::Source) {
            if !warnings.contains(&warning) {
                warnings.push(warning);
            }
        }
        let shown = || file.location().to_string();
        let mut chunks = plan.chunks.iter();
        let mut comes_to = false;
        let meets = chunks.any(|chunk| {
            if plan.stopped_at(&chunk).is_some_and(|stage| stage <= index) {
                return false;
            }
            comes_to = true;
            let mut areas = plan.raster_areas(index, &chunk, 0.0);
            areas.any(|area| file.grid().meets(area))
        });
        if comes_to && !meets {
            return Err(ReadError::RasterBeside {
                stage: name(plan.pipeline, index),
                file: shown(),
            });
        }
        let mut crs = None;
        for taker in plan.pipeline.takers(index) {
            let links = plan.pipeline.stages()[taker].operation().links();
            if (links.makes == Some(ProductKind::Raster) || links.at_end)
                && let Some(reason) = file.grid().beside()
            {
                return Err(ReadError::RasterGrid {
                    stage: name(plan.pipeline, taker),
                    file: shown(),
                    reason,
                });
            }
            let of_points = plan.moves.crs()[taker].as_ref().map(Crs::info);
            if let (Some(a), Some(b)) = (file.crs(), of_points)
                && differ(a, b)
            {
                crs.get_or_insert((Shown(a).to_string(), Shown(b).to_string()));
            }
        }
        if let Some((of_file, of_points)) = crs {
            warnings.push(ReadWarning::RasterCrs {
                stage: name(plan.pipeline, index),
                file: shown(),
                of_file,
                of_points,
            });
        }
    }
    Ok(())
}

/// That the sources have one CRS where a `transform_crs` takes that of the first for all
/// (ST-42): the points of another would come to a wrong place.
pub(super) fn one_crs(plan: &ReadPlan<'_>) -> Result<(), ReadError> {
    let mut stages = plan.pipeline.stages().iter().map(Stage::operation);
    let first =
        stages.position(|o| matches!(o, Operation::SetCrs { .. } | Operation::TransformCrs { .. }));
    let Some(index) = first else { return Ok(()) };
    let is_set = matches!(
        plan.pipeline.stages()[index].operation(),
        Operation::SetCrs { .. }
    );
    match plan.catalog.mixed_crs().filter(|_| !is_set) {
        Some(mixed) => Err(ReadError::Transform {
            stage: name(plan.pipeline, index),
            reason: format!(
                "it takes the points of all sources from one CRS, and they have several: \
                 {mixed}. Run it over the sources of each CRS by themselves"
            ),
        }),
        None => Ok(()),
    }
}

/// Checks each `set_crs` (DM-37) and the target of each `transform_crs`.
pub(super) fn crs(pipeline: &Pipeline, warnings: &mut Vec<ReadWarning>) -> Result<(), ReadError> {
    for (index, stage) in pipeline.stages().iter().enumerate() {
        if let Operation::SetCrs { epsg, wkt } | Operation::TransformCrs { epsg, wkt } =
            stage.operation()
        {
            let stage = || name(pipeline, index);
            let given = Crs::given(*epsg, wkt.as_deref()).map_err(|error| ReadError::Stage {
                stage: stage(),
                error,
            })?;
            if let Some(disagreement) = given.and_then(|given| given.disagreement) {
                warnings.push(ReadWarning::Crs {
                    stage: stage(),
                    disagreement,
                });
            }
        }
    }
    Ok(())
}

/// The first stage with a radius that lasR takes for another one (D288): one warning
/// tells a user of lasR what the numbers of all are.
pub(super) fn radius(pipeline: &Pipeline) -> Option<ReadWarning> {
    let mut stages = pipeline.stages().iter().enumerate();
    stages.find_map(|(index, stage)| match stage.operation() {
        // Both are the same for 1.
        Operation::ClassifyWithIpf { radius, .. } if *radius != 1.0 => Some(ReadWarning::Radius {
            stage: name(pipeline, index),
            key: "radius",
            radius: *radius,
        }),
        Operation::NeighborhoodMetrics { r, .. } if *r > 0.0 && *r != 1.0 => {
            Some(ReadWarning::Radius {
                stage: name(pipeline, index),
                key: "r",
                radius: *r,
            })
        }
        Operation::Svd { r, features, .. } if *r > 0.0 && *r != 1.0 && !features.is_empty() => {
            Some(ReadWarning::Radius {
                stage: name(pipeline, index),
                key: "r",
                radius: *r,
            })
        }
        _ => None,
    })
}

/// The `local_maximum` whose window does not reach from the centre of a cell to those of
/// all that touch it, so that two of these can be tops (D458). One at half the window is
/// outside (FX-30).
pub(super) fn windows(plan: &ReadPlan<'_>) -> Vec<ReadWarning> {
    let stages = plan.pipeline.stages().iter().enumerate();
    let narrow = stages.filter_map(|(index, stage)| {
        let Operation::LocalMaximum { tops, .. } = stage.operation() else {
            return None;
        };
        let &(_, maker) = plan.pipeline.connections(index).first()?;
        let size = match plan.raster(maker) {
            Some(file) => {
                let placement = file.grid().placement();
                [placement.width, placement.height]
            }
            None => [plan.cell(maker)?; 2],
        };
        let window = tops.windows.smallest_from(tops.min_height);
        let corner = size[0].hypot(size[1]);
        (window / 2.0 <= corner).then(|| ReadWarning::Window {
            stage: name(plan.pipeline, index),
            window,
            is_of_table: tops.windows.smallest_from(f64::NEG_INFINITY) != tops.windows.largest(),
            size,
            enough: rounded_up(2.0 * corner),
        })
    });
    narrow.collect()
}

/// A number above 0 of three digits, or a few more, that is larger than this one.
pub(crate) fn rounded_up(number: f64) -> f64 {
    let digits = 2 - number.log10().floor() as i32;
    let at = |step: f64| match digits {
        0.. => step / 10_f64.powi(digits),
        _ => step * 10_f64.powi(-digits),
    };
    let steps = match digits {
        0.. => number * 10_f64.powi(digits),
        _ => number / 10_f64.powi(-digits),
    };
    // Always more, also of a number of three digits: against the rounding of coordinates, and
    // for a limit that is not enough itself.
    at(steps.floor() + 1.0)
}

/// The sources that have GPS times, by their encoding, each once and in the
/// order of the catalog.
#[derive(Default)]
struct Timed {
    week: BTreeSet<usize>,
    adjusted: BTreeSet<usize>,
}

impl Timed {
    fn add(&mut self, source: usize, encoding: Option<GpsTimeType>) {
        match encoding {
            None => {}
            Some(GpsTimeType::Week) => drop(self.week.insert(source)),
            Some(GpsTimeType::AdjustedStandard) => drop(self.adjusted.insert(source)),
        }
    }

    /// What there is of each, when there are both.
    fn mixed(&self, plan: &ReadPlan<'_>) -> Option<GpsSources> {
        let of = |sources: &BTreeSet<usize>| {
            let first = plan.catalog.sources()[*sources.first()?].location();
            Some((sources.len(), first.to_string()))
        };
        let (week, adjusted) = (Some(of(&self.week)?), Some(of(&self.adjusted)?));
        Some(GpsSources { week, adjusted })
    }

    /// The first of several sources of week times, when no other are there.
    fn weeks(&self, plan: &ReadPlan<'_>) -> Option<(usize, String)> {
        let first = plan.catalog.sources()[*self.week.first()?].location();
        let is_told = self.week.len() > 1 && self.adjusted.is_empty();
        is_told.then(|| (self.week.len(), first.to_string()))
    }
}

/// A `write_las` whose files may keep the GPS times of the sources.
struct TimedWriter {
    stage: usize,
    keep_buffer: bool,
    merged: bool,
    /// Those of the file of the run.
    of_run: Timed,
}

/// What the stages do with the GPS times of the sources, whatever the points
/// have: the writers that can keep them, and the first stage that reads them.
fn timed_stages(plan: &ReadPlan<'_>) -> (Vec<TimedWriter>, Option<usize>) {
    let gps = canonical::GPS_TIME;
    let mut writers = Vec::new();
    let mut reader = None;
    for (index, stage) in plan.pipeline.stages().iter().enumerate() {
        let filtered = || stage.filter().attributes().iter().any(|n| n == gps.name());
        let attributes = &plan.descriptions[index].attributes;
        let reads = match (stage.operation(), &attributes.reads) {
            (Operation::WriteLas { .. }, _) => filtered(),
            (_, Names::These(names)) => names.contains(gps.name()),
            (_, Names::AllBut(_)) => false,
        };
        // One that may keep what a point has counts as reading it:
        // it compares nothing, but its condition may.
        let compares = match stage.operation() {
            Operation::EditAttribute { .. } | Operation::TransformWith { .. } => filtered(),
            _ => reads,
        };
        if compares && reader.is_none() {
            reader = Some(index);
        }
        // One that states the encoding says it of all its sources (D140).
        if let Operation::WriteLas {
            keep_buffer,
            pdrf,
            gps_time_type: None,
            copc,
            ..
        } = stage.operation()
            // The formats of a COPC file all have times, whatever `pdrf` they are
            // promoted from (IO-69).
            && (copc.is_some()
                || pdrf
                    .and_then(PointFormat::new)
                    .is_none_or(PointFormat::has_gps_time))
        {
            writers.push(TimedWriter {
                stage: index,
                keep_buffer: *keep_buffer,
                merged: plan.writes_merged(index),
                of_run: Timed::default(),
            });
        }
        // From here on the times are not those of the sources: they are gone, or
        // a stage gave every point its own (P2a-7).
        if replaces_gps_times(stage, attributes) {
            break;
        }
    }
    (writers, reader)
}

/// Goes over the chunks that are read, each described, checked and dropped.
pub(super) fn chunks(
    plan: &ReadPlan<'_>,
    warnings: &mut Vec<ReadWarning>,
) -> Result<(), ReadError> {
    let sources = plan.catalog.sources();
    let (mut writers, times_read) = timed_stages(plan);
    let mut read = Timed::default();
    let mut densities = HashMap::new();
    let mut of_schemas = ChunkWarnings::default();
    // The points that the stages were checked for.
    let mut checked = HashSet::new();
    let told = UnreadOnce::default();
    // How many chunks come to each stage that depends on them.
    let depending = (0..).zip(plan.pipeline.stages());
    let mut depending: Vec<(usize, usize)> = depending
        .filter(|(_, stage)| depends_on_chunks(stage.operation()))
        .map(|(index, _)| (index, 0))
        .collect();
    // The sources whose boxes the voxels and cells were checked for.
    let mut boxes = HashSet::new();
    let mut fit = Fit::new(plan);
    for chunk in plan.chunks.iter() {
        if !plan.reads(&chunk) {
            fit.passes_over();
            continue;
        }
        let stopped = plan.stopped_at(&chunk);
        for (stage, chunks) in &mut depending {
            *chunks += usize::from(stopped.is_none_or(|stopped| stopped > *stage));
        }
        let schema = plan.chunk_schema(&chunk)?;
        of_schemas.add(&schema.schema);
        fit.chunk(&chunk, schema.first)?;

        let unread = chunk
            .sources()
            .iter()
            .any(|s| sources[s.index].has_unread_descriptors());
        let descriptors = if unread {
            Descriptors::SomeLeft
        } else {
            Descriptors::AllRead
        };
        if checked.insert((schema.first, unread, stopped)) {
            stages(plan, schema.first, stopped, descriptors, &told, warnings)?;
        }

        for source in chunk.sources() {
            if source.core && boxes.insert((source.index, stopped)) {
                too_fine(plan, &sources[source.index], stopped)?;
            }
            read.add(source.index, sources[source.index].gps_encoding());
        }
        for writer in &mut writers {
            let has_times = || {
                let schema = sources[schema.first].schema();
                schema.is_some_and(|s| s.find(canonical::GPS_TIME.name()).is_some())
            };
            if stopped.is_some_and(|stage| stage <= writer.stage) || !has_times() {
                continue;
            }
            let mut of_chunk = Timed::default();
            let of = if writer.merged {
                &mut writer.of_run
            } else {
                &mut of_chunk
            };
            for source in chunk.sources() {
                if source.core || writer.keep_buffer {
                    of.add(source.index, sources[source.index].gps_encoding());
                }
            }
            if !writer.merged
                && let Some(sources) = of_chunk.mixed(plan)
            {
                return Err(ReadError::GpsTimes {
                    stage: name(plan.pipeline, writer.stage),
                    chunk: Some(chunk.name().to_owned()),
                    sources: Box::new(sources),
                });
            }
        }
        if plan.mode == Mode::Loaded {
            most_points(plan, &chunk, &mut densities)?;
        }
    }
    fit.end()?;
    for writer in &writers {
        if let Some(sources) = writer.of_run.mixed(plan) {
            return Err(ReadError::GpsTimes {
                stage: name(plan.pipeline, writer.stage),
                chunk: None,
                sources: Box::new(sources),
            });
        }
    }
    if let (Some(stage), Some(sources)) = (times_read, read.mixed(plan)) {
        warnings.push(ReadWarning::GpsTimes {
            stage: name(plan.pipeline, stage),
            sources,
        });
    }
    let latest = plan.pipeline.stages().iter().position(|stage| {
        matches!(stage.operation(), Operation::KeepLatest { use_attribute, .. }
            if Operand::parse(use_attribute)
                .is_some_and(|time| time.name() == canonical::GPS_TIME.name()))
    });
    if let (Some(stage), Some((sources, first))) = (latest, read.weeks(plan)) {
        warnings.push(ReadWarning::WeekTimes {
            stage: name(plan.pipeline, stage),
            sources,
            first,
        });
    }
    let several = depending.into_iter().filter(|&(_, chunks)| chunks > 1);
    warnings.extend(several.map(|(stage, _)| ReadWarning::DependsOnChunks {
        stage: name(plan.pipeline, stage),
    }));
    warnings.extend(of_schemas.finish().into_iter().map(ReadWarning::Source));
    Ok(())
}

/// Warns of what `remove_attribute(s)` and `keep_attributes` name and no source has nor
/// a stage before them adds: once for each stage (ST-6).
///
/// It goes by the headers that were read, which are those of every source that the
/// chunks read. When they read none, and there is one whose header is not known, nothing
/// is said. A name that a source without points for this run has is no mistake.
pub(super) fn names(plan: &ReadPlan<'_>, warnings: &mut Vec<ReadWarning>) {
    // The names that nothing was found for, in the order given, and their stages.
    let mut missing: Vec<(usize, Vec<&str>)> = Vec::new();
    let mut added = HashSet::new();
    for (index, stage) in plan.pipeline.stages().iter().enumerate() {
        let (Operation::RemoveAttributes(names) | Operation::KeepAttributes(names)) =
            stage.operation()
        else {
            let adds = &plan.descriptions[index].attributes.adds;
            added.extend(adds.iter().map(Attribute::name));
            continue;
        };
        let mut seen = HashSet::new();
        // Those of the coordinates are kept, whatever is named.
        let of_stage = names
            .iter()
            .map(String::as_str)
            .filter(|&name| !added.contains(name) && !is_coordinate(name) && seen.insert(name));
        missing.push((index, of_stage.collect()));
    }
    if missing.iter().all(|(_, names)| names.is_empty()) {
        return;
    }
    let sources = plan.catalog.sources();
    let reads = plan.chunks.iter().any(|chunk| plan.reads(&chunk));
    if !reads && !sources.iter().all(CatalogSource::is_filled) {
        return;
    }
    let mut looked_at = HashSet::new();
    for source in sources {
        let Some(schema) = source.schema() else {
            continue;
        };
        let descriptors = if source.has_unread_descriptors() {
            Descriptors::SomeLeft
        } else {
            Descriptors::AllRead
        };
        // Sources may share a schema.
        if !looked_at.insert((Arc::as_ptr(schema), descriptors == Descriptors::SomeLeft)) {
            continue;
        }
        for (_, names) in &mut missing {
            names.retain(|name| {
                schema.find(name).is_none() && !attributes::may_be_left(name, descriptors)
            });
        }
    }
    for (index, names) in missing {
        if names.is_empty() {
            continue;
        }
        let told = names.iter().take(NAMES_TOLD);
        warnings.push(ReadWarning::NoAttributes {
            stage: name(plan.pipeline, index),
            keeps: matches!(
                plan.pipeline.stages()[index].operation(),
                Operation::KeepAttributes(_)
            ),
            others: names.len().saturating_sub(NAMES_TOLD),
            names: told
                .map(|&name| (name.to_owned(), meant(plan, index, name)))
                .collect(),
        });
    }
}

/// The attributes that may be meant by a name of none, given to the stage at `index`:
/// those of descriptors of this very name, which are carried under others (DM-3), or,
/// when no source has such a descriptor, the one that the name is an alias of. Only
/// what the points have there, and the stage does not name too.
fn meant(plan: &ReadPlan<'_>, index: usize, name: &str) -> Vec<String> {
    let sources = plan.catalog.sources();
    let schemas = || sources.iter().filter_map(CatalogSource::schema);
    let before = plan.descriptions.iter();
    let is_there = |name: &str, is_read: bool| {
        let named = match plan.pipeline.stages()[index].operation() {
            Operation::RemoveAttributes(names) | Operation::KeepAttributes(names) => {
                names.iter().any(|n| **n == *name)
            }
            _ => false,
        };
        let there = before.clone().take(index).fold(is_read, |there, d| {
            let adds = d.attributes.adds.iter().any(|a| a.name() == name);
            (there || adds) && !d.attributes.removes.contains(name)
        });
        there && !named
    };
    let mut carried = Vec::new();
    for attribute in schemas().flat_map(|schema| schema.attributes()) {
        let is_of_name = attribute.name_in_file() == name && attribute.name() != name;
        if is_of_name && !carried.iter().any(|c| c == attribute.name()) {
            carried.push(attribute.name().to_owned());
        }
        // Files that carry it under more names than these are not told apart.
        if carried.len() == CARRIED_TOLD {
            break;
        }
    }
    if !carried.is_empty() {
        carried.retain(|name| is_there(name, true));
        return carried;
    }
    // One that was not read may have the name.
    if sources.iter().any(CatalogSource::has_unread_descriptors) {
        return Vec::new();
    }
    let canonical = canonical_of_alias(name).filter(|canonical| {
        let is_read = schemas().any(|schema| schema.find(canonical).is_some());
        is_there(canonical, is_read)
    });
    canonical.map(str::to_owned).into_iter().collect()
}

/// Checks what the stages before `stopped` do to points that have every
/// attribute of the source `first`.
fn stages(
    plan: &ReadPlan<'_>,
    first: usize,
    stopped: Option<usize>,
    descriptors: Descriptors,
    told: &UnreadOnce,
    warnings: &mut Vec<ReadWarning>,
) -> Result<(), ReadError> {
    let source = &plan.catalog.sources()[first];
    let Some(schema) = source.schema() else {
        return Ok(());
    };
    let mut schema = Schema::clone(schema);
    let all = plan.pipeline.stages().iter().enumerate();
    for (index, stage) in all.take(stopped.unwrap_or(usize::MAX)) {
        let refused = |error| ReadError::Attribute {
            stage: name(plan.pipeline, index),
            source: source.location().to_string(),
            error,
        };
        let mut unread = match (Summarise::of(stage), stage.filter().of_reader()) {
            (Some(summarise), _) => summarise.unread(&schema),
            (None, Some(filter)) => filter.unread(&schema),
            (None, None) => {
                let filter = stage.filter().of_stage();
                filter.map_or_else(Vec::new, |filter| filter.unread(&schema))
            }
        };
        if let Operation::Rasterize { method, .. } = stage.operation() {
            unread.extend(method.set().unread(&schema));
        }

        if let Some(value) = compared(stage.operation()) {
            unread.extend(value.unread(&schema));
        }
        let unread = attributes::reads_as_0(unread, descriptors).map_err(refused)?;
        let new = unread.into_iter().filter(|unread| told.first(unread));
        warnings.extend(new.map(ReadWarning::Unread));
        let change = change(plan.pipeline, index, &schema, descriptors).map_err(refused)?;
        let moved = change.apply_to_schema(&mut schema);
        let moved = moved.and_then(|()| plan.moves.apply(index, &mut schema));
        moved.map_err(|error| ReadError::Stage {
            stage: name(plan.pipeline, index),
            error,
        })?;
    }
    Ok(())
}

/// That a loaded chunk holds no more points than a cloud (DM-12). Its units are
/// listed only when its sources have more together, and what is known of where
/// they lie leaves it open: for a local octree the counts of its nodes, for a
/// remote one its box, since the many small chunks of a dataset of billions of
/// points are not all to ask for its hierarchy now (EN-14). They are again when
/// they run.
///
/// `densities` holds the nodes of the octrees that were looked at.
fn most_points(
    plan: &ReadPlan<'_>,
    chunk: &Chunk,
    densities: &mut HashMap<usize, Density>,
) -> Result<(), ReadError> {
    let sources = plan.catalog.sources();
    // Of a remote dataset the whole hierarchy is read when the chunk reads it.
    let is_near =
        |index: usize| !sources[index].location().is_remote() || chunk.region(index).is_none();
    let mut all = 0u64;
    for source in chunk.sources() {
        let index = source.index;
        let points = match (sources[index].point_count(), densities.get(&index)) {
            (Some(points), _) => points,
            (None, Some(density)) => density.total(),
            // A dataset that does not count its points (D95).
            (None, None) if is_near(index) => {
                let density = plan.density(&*plan.source(index)?, None)?;
                let points = density.total();
                densities.insert(index, density);
                points
            }
            (None, None) => 0,
        };
        all = all.saturating_add(points);
    }
    if all <= MAX_POINTS {
        return Ok(());
    }
    if points_at_most(plan, chunk, densities)? > MAX_POINTS as f64 {
        plan.units(chunk)?;
    }
    Ok(())
}

/// The points that a chunk may hold, by the counts of the nodes of its local
/// octrees and [`DENSER`] times the share of the box of a remote one.
fn points_at_most(
    plan: &ReadPlan<'_>,
    chunk: &Chunk,
    densities: &mut HashMap<usize, Density>,
) -> Result<f64, ReadError> {
    let sources = plan.catalog.sources();
    let is_near =
        |index: usize| !sources[index].location().is_remote() || chunk.region(index).is_none();
    let mut most = 0.0;
    for source in chunk.sources() {
        let index = source.index;
        let region = chunk.region(index);
        if plan.has_octree(index) && is_near(index) {
            let open = plan.source(index)?;
            let density = match densities.entry(index) {
                Entry::Occupied(known) => known.into_mut(),
                Entry::Vacant(at) => at.insert(plan.density(&open, None)?),
            };
            // A disc lies in its box: no less than its nodes give.
            most += match region.as_ref().map(box_to_read) {
                Some(Some(area)) => open.points_within(density, &area),
                _ => density.total() as f64,
            };
            continue;
        }
        let (Some(points), Some(schema)) = (sources[index].point_count(), sources[index].schema())
        else {
            continue;
        };
        let bounds = edges(&sources[index].bounds());
        let kept = kept_of_plain(bounds, points, region.as_ref(), schema.coordinates());
        most += if plan.has_octree(index) {
            (kept * DENSER).min(points as f64)
        } else {
            kept
        };
    }
    Ok(most)
}

/// Claims every file that the run writes, but for those of the chunks that are
/// stopped before (EN-47), and of a raster or of features without core region (EN-46).
pub(super) fn outputs(
    plan: &ReadPlan<'_>,
    inputs: &[Location],
    warnings: &mut Vec<ReadWarning>,
) -> Result<(Outputs, Claims), ReadError> {
    let of_catalog = plan.catalog.sources().iter().map(|s| s.location());
    let given = plan.pipeline.catalog().files.iter();
    let rasters = plan.rasters.iter().flatten().map(RasterFile::location);
    let inputs = inputs.iter().chain(given).chain(of_catalog).chain(rasters);
    let directory = plan.pipeline.directory().cloned();
    let mut claims = Claims::new(inputs)?.starting_in(directory);
    let mut outputs = Outputs::default();
    for (index, stage) in plan.pipeline.stages().iter().enumerate() {
        let mut files = Vec::new();
        let output = stage.output().filter(|_| stage.operation().takes_output());
        if let Some(output) = output {
            let owner = name(plan.pipeline, index);
            let is_raster = stage.operation().makes_raster()
                || matches!(stage.operation(), Operation::WriteCog { .. });
            let is_points = matches!(stage.operation(), Operation::WriteLas { .. });
            let is_vrt = Path::new(output)
                .extension()
                .is_some_and(|end| end.eq_ignore_ascii_case("vrt"));
            let output = if is_raster && is_vrt {
                let (vrt, files) = OutputName::of_vrt(owner, output)?;
                outputs.vrts.insert(index, claims.claim(&vrt, None)?);
                files
            } else if is_raster {
                OutputName::new(owner, output)?
            } else if is_points {
                OutputName::of_las(owner, output)?
            } else if matches!(stage.operation(), Operation::WriteVpc { .. }) {
                OutputName::new(owner, output)?
            } else {
                OutputName::of_vectors(owner, output)?
            };
            if output.is_per_chunk() {
                for chunk in plan.chunks.iter() {
                    let stopped = plan.stopped_at(&chunk).is_some_and(|stage| stage <= index);
                    if stopped || (!is_points && chunk.core().bounds().is_none()) {
                        continue;
                    }
                    let tags = ChunkTags {
                        index: chunk.index(),
                        name: chunk.name(),
                        core: chunk.frame(),
                    };
                    files.push((Some(chunk.place()), claims.claim(&output, Some(&tags))?));
                }
            } else {
                files.push((None, claims.claim(&output, None)?));
            }
        }
        outputs.stages.push(files);
    }
    outputs.indexes = indexes::planned(plan, &mut claims, warnings)?;
    Ok((outputs, claims))
}

#[cfg(all(test, not(miri)))]
mod tests {
    use lasrust_io::{ByteSources, Catalog, Environment, HttpSettings};
    use serde_json::json;

    use super::*;
    use crate::reads::ReadSettings;

    /// The points of a chunk of a local file are those that its nodes give, and
    /// no multiple of them (DM-12, OQ-179).
    #[test]
    fn the_nodes_of_a_local_file_are_counted_as_they_are() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/synthetic");
        let text = json!({"pipeline": [
            {"algoname": "build_catalog", "files": [format!("{root}/pdrf6/dataset.copc.laz")],
             "chunk": 20.0},
            {"algoname": "reader"},
            {"algoname": "summarise", "metrics": ["count"]},
        ]});
        let read = crate::pipeline::read(text.to_string().as_bytes()).unwrap();
        let sources = ByteSources::new(HttpSettings::default(), Environment::default());
        let catalog = Catalog::build(&read.pipeline.catalog().files, &sources).unwrap();
        let settings = ReadSettings::default();
        let plan = ReadPlan::new(&read.pipeline, &catalog, &sources, settings, &[]).unwrap();
        let mut densities = HashMap::new();
        let mut all = 0.0;
        for chunk in plan.chunks().iter() {
            let most = points_at_most(&plan, &chunk, &mut densities).unwrap();
            let kept = plan.units(&chunk).unwrap().estimate.reads.kept;
            assert!((most - kept).abs() <= 1e-6 * kept, "{most} {kept}");
            all += most;
        }
        assert!(plan.chunks().len() > 1 && all > 0.0);
    }
}
