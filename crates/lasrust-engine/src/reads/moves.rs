//! Where the points of a run are when they come to each stage: what the stages before did
//! to their coordinates (ST-14, ST-42), and the CRS that these have then.

use std::sync::Arc;

use lasrust_algo::{Motion, Reprojection, Step};
use lasrust_core::crs::{Change, Crs, Transform};
use lasrust_core::{BoundingBox, Schema};

use super::checks;
use super::error::{ReadError, ReadWarning};
use crate::pipeline::{Operation, Pipeline};

/// The CRS that points in `from` have after a stage which gives them this one, `None`
/// for one that cannot be read, which the plan refuses.
fn given(epsg: Option<u32>, wkt: Option<&str>) -> Option<Crs> {
    let given = Crs::given(epsg, wkt).ok().flatten();
    given.map(|given| given.crs)
}

/// The CRS of the points where each stage is, and after the last: that of the first source
/// (DM-39), of a `set_crs` or of a `transform_crs`, which keeps the vertical part.
pub(crate) fn crs_of_stages(pipeline: &Pipeline, first: Option<&Crs>) -> Vec<Option<Crs>> {
    let mut crs = first.cloned();
    let mut all = Vec::with_capacity(pipeline.stages().len() + 1);
    for stage in pipeline.stages() {
        all.push(crs.clone());
        match stage.operation() {
            Operation::SetCrs { epsg, wkt } => crs = given(*epsg, wkt.as_deref()),
            Operation::TransformCrs { epsg, wkt } => {
                let to = given(*epsg, wkt.as_deref());
                crs = match (to, crs) {
                    (Some(to), Some(from)) => {
                        let with = to.with_heights_of(&from);
                        Some(with.map_or(to, |(crs, _)| crs))
                    }
                    (to, _) => to,
                };
            }
            _ => {}
        }
    }
    all.push(crs);
    all
}

/// What the stages of a run do to the coordinates of its points.
#[derive(Debug)]
pub(crate) struct Moves {
    /// What each stage does.
    steps: Vec<Option<Step>>,
    /// What those before each do together.
    before: Vec<Option<Motion>>,
    /// The CRS where each stage is, and after the last.
    crs: Vec<Option<Crs>>,
    /// The Y farthest from 0 where each stage is, of coordinates that may be angles.
    latitudes: Vec<f64>,
    /// How long at most, in the coordinates that are read, what is 1 long at each stage was.
    /// Only another CRS counts: what a matrix does to a buffer is not told (D251).
    reaches: Vec<f64>,
}

impl Moves {
    /// Of a run over points in this box, with their lowest and highest Z, `latitude` being
    /// the Y farthest from 0 of those that it reads. Without a box only what does not go by
    /// it is told: what a buffer needs before the sources are known.
    pub(super) fn new(
        pipeline: &Pipeline,
        first: Option<&Crs>,
        latitude: f64,
        of: Option<(BoundingBox, [f64; 2])>,
        warnings: &mut Vec<ReadWarning>,
    ) -> Result<Self, ReadError> {
        let crs = crs_of_stages(pipeline, first);
        let count = pipeline.stages().len();
        let mut moves = Self {
            steps: Vec::with_capacity(count),
            before: Vec::with_capacity(count),
            crs,
            latitudes: Vec::with_capacity(count),
            reaches: Vec::with_capacity(count),
        };
        let mut ends =
            of.map(|(b, [low, high])| [[b.xmin(), b.ymin(), low], [b.xmax(), b.ymax(), high]]);
        let (mut motion, mut latitude, mut reach) = (None::<Motion>, latitude, 1.0);
        for (index, stage) in pipeline.stages().iter().enumerate() {
            moves.before.push(motion.clone());
            moves.latitudes.push(latitude);
            moves.reaches.push(reach);
            let step = match (stage.operation(), ends) {
                (Operation::TransformCrs { epsg, wkt }, Some([low, high])) => {
                    let to = given(*epsg, wkt.as_deref());
                    let transform = moves.transform(pipeline, index, to, warnings)?;
                    let of = |v: [f64; 3]| [v[0], v[1]];
                    let (low, high) = (of(low), of(high));
                    (!transform.is_identity()).then(|| {
                        let crs = Reprojection::new(transform, low, high);
                        // Nothing has a place there: the run says so of each point.
                        reach *= crs.longest_back();
                        Step::Crs(Arc::new(crs))
                    })
                }
                _ => pipeline.moves_by(index).copied().map(Step::Matrix),
            };
            if let Some(step) = &step {
                motion = Some(Motion::then(motion.as_ref(), step));
                ends = ends.map(|[low, high]| Motion::then(None, step).bounds(low, high));
                if let (Step::Crs(_), Some([low, high])) = (step, ends) {
                    latitude = low[1].abs().max(high[1].abs());
                }
            }
            moves.steps.push(step);
        }
        Ok(moves)
    }

    /// The way of the points to the CRS of a `transform_crs`.
    fn transform(
        &self,
        pipeline: &Pipeline,
        index: usize,
        to: Option<Crs>,
        warnings: &mut Vec<ReadWarning>,
    ) -> Result<Transform, ReadError> {
        let stage = || checks::name(pipeline, index);
        let refused = |reason: String| ReadError::Transform {
            stage: stage(),
            reason,
        };
        let Some(from) = &self.crs[index] else {
            return Err(refused(
                "the points have no CRS that is known: give them theirs with a `set_crs` before \
                 the stage"
                    .into(),
            ));
        };
        let to = to.ok_or_else(|| refused("the target CRS cannot be read".into()))?;
        let with = to.with_heights_of(from);
        let (_, is_lost) = with.map_err(|error| refused(error.to_string()))?;
        if is_lost {
            warnings.push(ReadWarning::HeightsNotNamed { stage: stage() });
        }
        let transform = Transform::new(from, &to).map_err(|error| refused(error.to_string()))?;
        if *transform.change() != Change::None {
            warnings.push(ReadWarning::Datum {
                stage: stage(),
                change: transform.change().clone(),
            });
        }
        Ok(transform)
    }

    /// What a stage does to the coordinates; `None` when it leaves them as they are.
    pub fn by(&self, stage: usize) -> Option<&Step> {
        self.steps.get(stage)?.as_ref()
    }

    /// What the stages before one did to them.
    pub fn before(&self, stage: usize) -> Option<&Motion> {
        self.before.get(stage)?.as_ref()
    }

    /// The CRS where each stage is, and after the last.
    pub fn crs(&self) -> &[Option<Crs>] {
        &self.crs
    }

    pub(super) fn latitude(&self, stage: usize) -> f64 {
        self.latitudes[stage]
    }

    pub(super) fn reach(&self, stage: usize) -> f64 {
        self.reaches[stage]
    }

    /// What a stage does to the scales and offsets of a schema.
    pub fn apply(&self, stage: usize, schema: &mut Schema) -> Result<(), lasrust_core::Error> {
        self.by(stage).map_or(Ok(()), |step| step.schema(schema))
    }
}
