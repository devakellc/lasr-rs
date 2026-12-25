//! What several stages say of a run in the same words: what helps against points that a
//! chunk did not read (ST-11), and that a stage got nothing at all (D455).

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use lasr_core::PointCloud;

use super::triangulate::Triangulation;
use crate::engine::{Setup, StageRun};
use crate::pipeline::{Operation, Operator, Pipeline, ProductKind, Stage};

/// What helps where points that a chunk did not read could change something, after a
/// semicolon. The circle around a triangle that is in doubt has no point in it, so that a
/// buffer wider than the widest gap reaches over it; at the outer edge of all points these
/// circles have no bound.
pub(super) fn wider(width: f64, gaps: &str) -> String {
    format!(
        "each chunk read the points up to {width} around it, and {}",
        helps(gaps)
    )
}

/// The same without what was read.
pub(super) fn helps(gaps: &str) -> String {
    format!(
        "a `buffer` wider than the gaps in {gaps} helps, but not everywhere at the outer edge of \
         all points"
    )
}

/// The texts of a filter.
fn quoted(texts: &[String]) -> String {
    let quoted = texts
        .iter()
        .map(|text| format!("'{}'", lasr_algo::quote(text)));
    quoted.collect::<Vec<_>>().join(" and ")
}

/// Tells when a stage makes nothing in the whole run for the stages that take it.
#[derive(Debug)]
pub(super) struct Nothing<'p> {
    pipeline: &'p Pipeline,
    index: usize,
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

impl<'p> Nothing<'p> {
    pub(super) fn new(setup: &Setup<'p, '_>) -> Self {
        let no = || AtomicBool::new(false);
        Self {
            pipeline: setup.plan().pipeline(),
            index: setup.index(),
            has_points: no(),
            has_triangles: no(),
            has_lines: no(),
            has_made: no(),
            has_ended: no(),
            has_failed: no(),
        }
    }

    /// Notes the points of a chunk, for a stage that makes a raster of them, with whether
    /// each gives a value. They are looked at until one meets the filter.
    pub(super) fn points(&self, stage: &Stage, points: &PointCloud, is_value: bool) {
        if self.has_points.load(Relaxed) || points.is_empty() {
            return;
        }
        let filter = stage.filter().of_stage().filter(|f| !f.is_empty());
        if filter.is_none_or(|filter| filter.evaluate(points).count() > 0) {
            self.has_points.store(true, Relaxed);
            self.has_made.fetch_or(is_value, Relaxed);
        }
    }

    /// Notes that a cell has a value.
    pub(super) fn has_value(&self) {
        self.has_made.store(true, Relaxed);
    }

    /// Notes the triangles of a chunk. They are looked at until one counts.
    pub(super) fn triangles(&self, of: &Triangulation) {
        self.has_points.fetch_or(!of.is_empty(), Relaxed);
        self.has_triangles.fetch_or(of.has_triangles(), Relaxed);
        self.has_lines
            .fetch_or(!of.is_empty() && !of.has_triangles(), Relaxed);
        if !self.has_made.load(Relaxed) && of.keeps_any() {
            self.has_made.store(true, Relaxed);
        }
    }

    /// Notes that a chunk ended, well or not.
    pub(super) fn ended(&self, is_well: bool) {
        let of = if is_well {
            &self.has_ended
        } else {
            &self.has_failed
        };
        of.store(true, Relaxed);
    }

    /// Says it once, at the end of the run, when a later stage gets nothing and does not
    /// say so itself.
    pub(super) fn warn(&self, run: &StageRun<'_>) {
        let is = |of: &AtomicBool| of.load(Relaxed);
        if is(&self.has_made) || is(&self.has_failed) || !is(&self.has_ended) {
            return;
        }
        let stages = self.pipeline.stages();
        let stage = &stages[self.index];
        let is_silent = |&taker: &usize| match stages[taker].operation() {
            // It says which points it deletes, and takes the value of one point too.
            Operation::TransformWith { operator, .. } => {
                *operator == Operator::Set && !is(&self.has_lines)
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
            _ if !is(&self.has_points) && texts.is_empty() => {
                format!("no point came to it{of_reader}")
            }
            _ if !is(&self.has_points) => {
                format!("no point meets its `filter`, {quoted}{of_reader}")
            }
            Operation::Triangulate { max_edge, .. } if is(&self.has_triangles) => {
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
        let look = match is_of_class && !is(&self.has_points) {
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
