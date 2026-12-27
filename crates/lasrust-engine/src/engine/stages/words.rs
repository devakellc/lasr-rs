//! What several stages say of a run in the same words: what helps against points that a
//! chunk did not read (ST-11), and that a stage got nothing at all (D455).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use lasrust_core::PointCloud;

use super::Making;
use super::triangulate::Triangulation;
use crate::engine::{Setup, StageRun};
use crate::pipeline::{ConnectKey, Operation, Operator, Pipeline, ProductKind, Stage};
use crate::plan::LargerBuffer;

/// What helps where points that a chunk did not read could change something, after a
/// semicolon. The circle around a triangle that is in doubt has no point in it, so that a
/// buffer wider than the widest gap reaches over it; at the outer edge of all points these
/// circles have no bound. A file that is run alone and was not split has no buffer.
pub(super) fn wider(larger: LargerBuffer, gaps: &str) -> String {
    let read = match larger.is_alone && larger.than == 0.0 {
        true => String::new(),
        false => format!(
            "each chunk read the points up to {} around it, and ",
            larger.than
        ),
    };
    format!(
        "{read}{}a `buffer` wider than the gaps in {gaps} helps, but not everywhere at the outer \
         edge of all points",
        larger.without()
    )
}

/// The texts of a filter.
fn quoted(texts: &[String]) -> String {
    let quoted = texts
        .iter()
        .map(|text| format!("'{}'", lasrust_algo::quote(text)));
    quoted.collect::<Vec<_>>().join(" and ")
}

/// What the chunks of a run had of the points that a stage makes something of.
#[derive(Debug, Default)]
pub(super) struct Seen {
    /// Whether a point met the filter, whether a chunk had triangles, of which `max_edge`
    /// may have left out all, whether one had points on a line alone, which give a value to
    /// those at their places, and whether what the stage makes was there.
    has_points: AtomicBool,
    has_triangles: AtomicBool,
    has_lines: AtomicBool,
    has_made: AtomicBool,
    /// Whether a chunk came to its end, and whether one failed: that one could have had
    /// what the others did not.
    has_ended: AtomicBool,
    has_failed: AtomicBool,
}

/// What a stage takes, when it was made of points and the chunks of the run read all of
/// them: no query and no file is left out, and no chunk stops before.
#[derive(Debug)]
pub(super) struct Root {
    seen: Arc<Seen>,
    /// Whether every triangle shorter than the `max_edge` over the core of a chunk is one of
    /// its own: the buffer has its corners, and no stage before moved or judged the points.
    sees_all: bool,
}

impl Root {
    pub(super) fn of(setup: &Setup<'_, '_>, making: &Making<'_>) -> Option<Self> {
        let (plan, pipeline) = (setup.plan(), setup.plan().pipeline());
        let from = setup.connection(ConnectKey::Connect)?.stage;
        // The raster of points or of triangles that filters began with.
        let first = pipeline.maker(from);
        let first = pipeline
            .connection(first, ConnectKey::Connect)
            .unwrap_or(first);
        let is_whole = !plan.chunks().by_query() && pipeline.catalog().noprocess.is_none();
        let sees_all = match pipeline.stages()[first].operation() {
            Operation::Triangulate { max_edge, .. } => {
                let is_within = *max_edge > 0.0 && *max_edge <= plan.chunks().larger_buffer().than;
                is_within
                    && plan.judged(first) == 0.0
                    && setup.plan().moves().before(first).is_none()
            }
            _ => false,
        };
        let mut chunks = plan.chunks().iter();
        let is_whole = is_whole && chunks.all(|chunk| plan.gets_to(chunk.place(), first));
        making
            .seen
            .get(&first)
            .filter(|_| is_whole)
            .map(|seen| Self {
                seen: Arc::clone(seen),
                sees_all,
            })
    }

    /// Whether there was no point at all, or no triangle that counts, so that no point that
    /// a chunk did not read can change anything.
    pub(super) fn is_nothing(&self) -> bool {
        let is = |of: &AtomicBool| of.load(Relaxed);
        let seen = &self.seen;
        // Points on a line give their values to others at their places.
        let has_none = self.sees_all && !is(&seen.has_made) && !is(&seen.has_lines);
        is(&seen.has_ended) && !is(&seen.has_failed) && (has_none || !is(&seen.has_points))
    }
}

/// Tells when a stage makes nothing in the whole run for the stages that take it.
#[derive(Debug)]
pub(super) struct Nothing<'p> {
    pipeline: &'p Pipeline,
    index: usize,
    seen: Arc<Seen>,
}

impl<'p> Nothing<'p> {
    pub(super) fn new(setup: &Setup<'p, '_>) -> Self {
        Self {
            pipeline: setup.plan().pipeline(),
            index: setup.index(),
            seen: Arc::default(),
        }
    }

    pub(super) fn seen(&self) -> Arc<Seen> {
        Arc::clone(&self.seen)
    }

    /// Notes the points of a chunk, for a stage that makes a raster of them, with whether
    /// each gives a value. They are looked at until one meets the filter.
    pub(super) fn points(&self, stage: &Stage, points: &PointCloud, is_value: bool) {
        if self.seen.has_points.load(Relaxed) || points.is_empty() {
            return;
        }
        let filter = stage.filter().of_stage().filter(|f| !f.is_empty());
        if filter.is_none_or(|filter| filter.evaluate(points).count() > 0) {
            self.seen.has_points.store(true, Relaxed);
            self.seen.has_made.fetch_or(is_value, Relaxed);
        }
    }

    /// Notes that a cell has a value.
    pub(super) fn has_value(&self) {
        self.seen.has_made.store(true, Relaxed);
    }

    /// Notes the triangles of a chunk. They are looked at until one counts.
    pub(super) fn triangles(&self, of: &Triangulation) {
        self.seen.has_points.fetch_or(!of.is_empty(), Relaxed);
        self.seen
            .has_triangles
            .fetch_or(of.has_triangles(), Relaxed);
        self.seen
            .has_lines
            .fetch_or(!of.is_empty() && !of.has_triangles(), Relaxed);
        if !self.seen.has_made.load(Relaxed) && of.keeps_any() {
            self.seen.has_made.store(true, Relaxed);
        }
    }

    /// Notes that a chunk ended, well or not.
    pub(super) fn ended(&self, is_well: bool) {
        let of = if is_well {
            &self.seen.has_ended
        } else {
            &self.seen.has_failed
        };
        of.store(true, Relaxed);
    }

    /// Says it once, at the end of the run, when a later stage gets nothing and does not
    /// say so itself.
    pub(super) fn warn(&self, run: &StageRun<'_>) {
        let is = |of: &AtomicBool| of.load(Relaxed);
        if is(&self.seen.has_made) || is(&self.seen.has_failed) || !is(&self.seen.has_ended) {
            return;
        }
        let stages = self.pipeline.stages();
        let stage = &stages[self.index];
        let is_silent = |&taker: &usize| match stages[taker].operation() {
            // It says which points it deletes, and takes the value of one point too.
            Operation::TransformWith { operator, .. } => {
                *operator == Operator::Set && !is(&self.seen.has_lines)
            }
            _ => true,
        };
        let takers: Vec<_> = (self.pipeline.takers(self.index).filter(is_silent))
            .filter_map(|taker| self.pipeline.stage_name(taker))
            .map(|name| name.to_string())
            .collect();
        let gets = match &takers[..] {
            [] => return,
            [_] => "gets",
            _ => "get",
        };
        let is_triangles = stage.operation().links().makes == Some(ProductKind::Triangulation);
        let what = match is_triangles {
            true => "there is no triangle in the whole run",
            false => "there is no cell with a value in the whole run",
        };
        let texts = stage.filter().texts();
        let quoted = quoted(texts);
        // It leaves out points of every stage.
        let is_reader = |stage: &Stage| matches!(stage.operation(), Operation::Reader(_));
        let reader = stages.iter().position(is_reader);
        let texts_of_reader = reader.map_or(&[][..], |at| stages[at].filter().texts());
        let of_reader = match reader.and_then(|at| self.pipeline.stage_name(at)) {
            Some(name) if !texts_of_reader.is_empty() => {
                format!(
                    ", and the `filter` of {name}, is {}",
                    self::quoted(texts_of_reader)
                )
            }
            _ => String::new(),
        };
        let of_filter = match texts.is_empty() {
            true => String::new(),
            false => format!(" and meet its `filter`, {quoted}"),
        };
        let why = match stage.operation() {
            _ if !is(&self.seen.has_points) && texts.is_empty() => {
                format!("no point came to it{of_reader}")
            }
            _ if !is(&self.seen.has_points) => {
                format!("no point meets its `filter`, {quoted}{of_reader}")
            }
            Operation::Triangulate { max_edge, .. } if is(&self.seen.has_triangles) => {
                format!("its `max_edge` of {max_edge} leaves out every triangle")
            }
            Operation::Triangulate { .. } => {
                format!("no chunk has three points that are not on one line{of_filter}")
            }
            _ => "its points make no triangle over the centre of a cell".to_owned(),
        };
        let all = texts.iter().chain(texts_of_reader);
        // As a condition, and as a flag of lasR such as `-keep_class 2`.
        let is_of_class =
            |text: &String| text.contains("Classification") || text.contains("_class");
        let is_of_class = all.clone().any(is_of_class);
        let look = match is_of_class && !is(&self.seen.has_points) {
            true => "; `npoints_per_class` of `summarise` says which classes the points have",
            false => "",
        };
        run.warn(format!(
            "{}: {what}, and {}, {gets} nothing: {why}{look}",
            run.name(),
            takers.join(", and "),
        ));
    }
}
