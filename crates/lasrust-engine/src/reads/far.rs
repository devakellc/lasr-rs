//! Sources whose points have no place in the 32-bit coordinates of the points they
//! are read with, whose scales and offsets are those of another source (DM-14):
//! found before a point is read, where the declared boxes say so for certain. A
//! header that is wrong is found while its points are read.

use std::collections::BTreeSet;
use std::fmt;

use lasrust_core::Scaling;
use lasrust_io::Catalog;

use super::{ReadError, ReadPlan, checks};
use crate::pipeline::{Operation, StageName};
use crate::plan::Chunk;

/// How far the edge of a declared box is trusted: a VPC of lasR has 3 decimals.
const SLACK: f64 = 0.001;

/// A source whose declared box lies outside what coordinates can hold that have the
/// scales and offsets of another source (DM-14).
#[derive(Clone, Debug, PartialEq)]
pub struct FarSource {
    /// Why its points are read with the scale of the other source.
    pub with: ReadWith,
    /// The source, as its location prints it (IO-4).
    pub source: String,
    /// The source that gives the scales.
    pub first: String,
    /// `X`, `Y` or `Z`.
    pub axis: &'static str,
    /// The scale of that axis.
    pub scale: f64,
    /// And its offset.
    pub offset: f64,
    /// The lowest and the highest coordinate that they can hold.
    pub held: [f64; 2],
    /// Those that the source declares.
    pub declared: [f64; 2],
}

/// What makes the points of several sources go into one scale.
#[derive(Clone, Debug, PartialEq)]
pub enum ReadWith {
    /// The stage writes one file for the run, in whose scale every chunk is read
    /// (D195).
    File(StageName),
    /// They are read for the chunk of this name.
    Chunk(String),
}

impl fmt::Display for FarSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            with,
            source,
            first,
            axis,
            scale,
            offset,
            held: [least, most],
            declared: [low, high],
        } = self;
        let of = match with {
            ReadWith::File(stage) => {
                write!(f, "{stage}: ")?;
                "file"
            }
            ReadWith::Chunk(name) => {
                write!(f, "the chunk {name}: ")?;
                "chunk"
            }
        };
        write!(
            f,
            "the points of {source}, of {axis} from {low} to {high}, do not fit in the {of}: \
             its {axis} has the scale {scale} and the offset {offset} of {first}, the first of \
             its sources, and holds {least} to {most}. Name a source of a coarser scale first, "
        )?;
        f.write_str(match with {
            ReadWith::File(_) => "or write one file per source",
            ReadWith::Chunk(_) => "or run the sources apart",
        })
    }
}

/// The lowest and the highest coordinate that a scale and an offset can hold, and how
/// far beyond them a declared one may lie.
fn held(scaling: &Scaling) -> ([f64; 2], f64) {
    let ends = [i32::MIN, i32::MAX].map(|end| scaling.coordinate(end));
    let held = [ends[0].min(ends[1]), ends[0].max(ends[1])];
    (held, SLACK + scaling.scale().abs())
}

/// Finds them, chunk by chunk.
pub(super) struct Fit<'p> {
    catalog: &'p Catalog,
    /// The stage that writes the file of the run.
    merged: Option<StageName>,
    /// Whether the reader needs every point of what a chunk reads: not with `head`,
    /// nor with a flag that goes by the number of a record, before the conversion.
    is_certain: bool,
    /// Whether every point of the sources is read by some chunk.
    all_points: bool,
    /// The sources that give chunks points of their own, and the one whose scales a
    /// merged file has.
    read: BTreeSet<usize>,
    first: usize,
}

impl<'p> Fit<'p> {
    pub(super) fn new(plan: &'p ReadPlan<'_>) -> Self {
        let stages = plan.pipeline.stages();
        let mut has_queries = false;
        let mut is_certain = true;
        for stage in stages {
            if let Operation::Reader(queries) = stage.operation() {
                has_queries |= !queries.is_empty();
                let filter = stage.filter().of_reader();
                is_certain &= filter.is_none_or(|filter| {
                    !filter.needs_reading_order() && !filter.needs_record_numbers()
                });
            }
        }
        let merged = (0..stages.len()).find(|&stage| plan.writes_merged(stage));
        Self {
            catalog: plan.catalog,
            merged: merged.map(|stage| checks::name(plan.pipeline, stage)),
            is_certain,
            all_points: !has_queries,
            read: BTreeSet::new(),
            first: 0,
        }
    }

    /// A chunk that is not read, whose points no other chunk has.
    pub(super) fn passes_over(&mut self) {
        self.all_points = false;
    }

    /// The sources that a chunk reads whole, into the scales of the source `first`.
    pub(super) fn chunk(&mut self, chunk: &Chunk, first: usize) -> Result<(), ReadError> {
        if !self.is_certain {
            return Ok(());
        }
        self.first = first;
        let core = chunk.sources().iter().filter(|source| source.core);
        self.read.extend(core.map(|source| source.index));
        let whole = |index: &usize| {
            let Some(region) = chunk.region(*index) else {
                return true;
            };
            let b = self.catalog.sources()[*index].bounds();
            // Not on its edge, where another chunk can own a point.
            let (x, y) = (
                [b.xmin() - SLACK, b.xmax() + SLACK],
                [b.ymin() - SLACK, b.ymax() + SLACK],
            );
            x.iter().all(|&x| y.iter().all(|&y| region.contains(x, y)))
        };
        let read = chunk.sources().iter().map(|source| source.index);
        self.sources(read.filter(whole), first, || match &self.merged {
            Some(stage) => ReadWith::File(stage.clone()),
            None => ReadWith::Chunk(chunk.name().to_owned()),
        })
    }

    /// After the last chunk: a merged file gets every point of its sources, though no
    /// chunk may read one of them whole.
    pub(super) fn end(&self) -> Result<(), ReadError> {
        match &self.merged {
            // No source was noted where some points may be dropped.
            Some(stage) if self.all_points => {
                let with = || ReadWith::File(stage.clone());
                self.sources(self.read.iter().copied(), self.first, with)
            }
            _ => Ok(()),
        }
    }

    /// That sources all of whose points are read have some that fit.
    fn sources(
        &self,
        read: impl Iterator<Item = usize>,
        first: usize,
        with: impl Fn() -> ReadWith,
    ) -> Result<(), ReadError> {
        let all = self.catalog.sources();
        let Some(to) = all[first].scaling() else {
            return Ok(());
        };
        for source in read.map(|index| &all[index]) {
            // Each has a point: the catalog leaves out those without (IO-44).
            if source.scaling() == Some(to) {
                continue;
            }
            let b = source.bounds();
            let boxes = [
                Some([b.xmin(), b.xmax()]),
                Some([b.ymin(), b.ymax()]),
                source.z(),
            ];
            // A box in which the points of the source cannot lie says nothing of them.
            let is_possible = |own: [Scaling; 3]| {
                own.iter().zip(boxes).all(|(own, declared)| {
                    let (held, slack) = held(own);
                    declared.is_none_or(|[low, high]| {
                        low <= high && low >= held[0] - slack && high <= held[1] + slack
                    })
                })
            };
            if !source.scaling().is_some_and(is_possible) {
                continue;
            }
            for ((axis, to), declared) in ["X", "Y", "Z"].into_iter().zip(to).zip(boxes) {
                // The whole box, since an edge of it can lie beyond the points.
                let (held, slack) = held(&to);
                if let Some([low, high]) = declared
                    && (low > held[1] + slack || high < held[0] - slack)
                {
                    return Err(ReadError::Coordinates(Box::new(FarSource {
                        with: with(),
                        source: source.location().to_string(),
                        first: all[first].location().to_string(),
                        axis,
                        scale: to.scale(),
                        offset: to.offset(),
                        held,
                        declared: [low, high],
                    })));
                }
            }
        }
        Ok(())
    }
}
