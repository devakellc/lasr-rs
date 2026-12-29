//! `callback` (ST-44): the points of each chunk for the program that has the run, which
//! looks at them on a thread of its own.

use std::sync::Arc;
use std::time::Duration;

use lasrust_core::flags::BUFFERED;
use lasrust_core::{AttributeId, PointCloud, Scaling, Schema, StorageType};
use rayon::prelude::*;

use crate::api::{Column, Points, Values};
use crate::engine::{Execute, Setup, StageChunk, StageRun};
use crate::pipeline::{Exposed, Operation};
use crate::plan;
use crate::result::StageResult;
use crate::runner::Error;

/// How often a chunk that waits for the caller looks whether the run is to stop.
const LOOK: Duration = Duration::from_millis(50);

/// The points of a task.
const BLOCK: usize = 1 << 16;

/// The stage, with what gives the points to the caller.
pub(crate) struct Callback<'p, 'c> {
    exposed: &'p Exposed,
    drop_buffer: bool,
    uid: &'p str,
    setup: Setup<'p, 'c>,
    give: &'p (dyn Fn(Points) + Sync),
}

impl<'p, 'c> Callback<'p, 'c> {
    /// `None` for any other stage.
    pub(crate) fn new(setup: &Setup<'p, 'c>, give: &'p (dyn Fn(Points) + Sync)) -> Option<Self> {
        let stage = setup.stage();
        let Operation::Callback {
            exposed,
            drop_buffer,
        } = stage.operation()
        else {
            return None;
        };
        Some(Self {
            exposed,
            drop_buffer: *drop_buffer,
            uid: stage.uid().unwrap_or_default(),
            setup: *setup,
            give,
        })
    }

    fn give(&self, chunk: &StageChunk<'_>, (len, columns): Part) -> Result<(), Error> {
        let of = chunk.plan();
        let (points, turn) = Points::new(self.uid, (of.place(), of.name()), len, columns);
        (self.give)(points);
        while !turn.is_over(LOOK) {
            chunk.runner().check()?;
        }
        // The caller may have let go of them because the run is to stop.
        chunk.runner().check()
    }
}

/// How many points there are, and their attributes.
type Part = (usize, Vec<Column>);

/// The values at these places, or all.
fn picked<T: Copy + Send + Sync>(values: &[T], at: Option<&[usize]>) -> Vec<T> {
    match at {
        None => values.to_vec(),
        Some(at) => at.par_iter().map(|&point| values[point]).collect(),
    }
}

fn exposed(cloud: &PointCloud, exposed: &Exposed, drop_buffer: bool) -> Part {
    let all = cloud.flags().len();
    let at: Option<Vec<usize>> = drop_buffer.then(|| {
        let core = |&point: &usize| cloud.flags()[point] & BUFFERED == 0;
        (0..all).into_par_iter().filter(core).collect()
    });
    let at = at.filter(|at| at.len() < all);
    let len = at.as_ref().map_or(all, Vec::len);
    let at = at.as_deref();
    let schema = cloud.schema();
    let columns = exposed.of(schema).map(|(name, id)| {
        let values = match id {
            AttributeId::Flag(flag) => {
                let of = |&flags: &u8| u8::from(flag.is_set(flags));
                Values::U8(picked(cloud.flags(), at).iter().map(of).collect())
            }
            AttributeId::Column(index) => {
                let attribute = &schema.attributes()[index];
                match attribute.scaling() == Scaling::IDENTITY {
                    true => stored(cloud.columns()[index].values(), at),
                    false => {
                        let mut values = vec![0.0; all];
                        values
                            .par_chunks_mut(BLOCK)
                            .enumerate()
                            .for_each(|(n, out)| {
                                // Those that are no numbers are not exposed.
                                let _ = cloud.read_f64(id, n * BLOCK, out);
                            });
                        Values::F64(match at {
                            None => values,
                            Some(_) => picked(&values, at),
                        })
                    }
                }
            }
        };
        Column {
            name: name.to_owned(),
            values,
        }
    });
    (len, columns.collect())
}

fn stored(values: lasrust_core::Values<'_>, at: Option<&[usize]>) -> Values {
    use lasrust_core::Values as Of;
    match values {
        Of::U8(v) => Values::U8(picked(v, at)),
        Of::I8(v) => Values::I8(picked(v, at)),
        Of::U16(v) => Values::U16(picked(v, at)),
        Of::I16(v) => Values::I16(picked(v, at)),
        Of::U32(v) => Values::U32(picked(v, at)),
        Of::I32(v) => Values::I32(picked(v, at)),
        Of::U64(v) => Values::U64(picked(v, at)),
        Of::I64(v) => Values::I64(picked(v, at)),
        Of::F32(v) => Values::F32(picked(v, at)),
        Of::F64(v) => Values::F64(picked(v, at)),
        // They are not exposed.
        Of::Bytes { data, .. } => Values::U8(data.to_vec()),
    }
}

impl Exposed {
    /// The attributes of these points that are asked for, in their order, the flags last.
    fn of<'s>(&self, schema: &'s Schema) -> impl Iterator<Item = (&'s str, AttributeId)> {
        let mut extra = 0;
        let columns = schema.attributes().iter().enumerate();
        let columns = columns.filter_map(move |(index, attribute)| {
            let name = attribute.name();
            let is_extra = !Self::is_canonical(name);
            extra += usize::from(is_extra);
            let is_asked = self.has(name, is_extra.then_some(extra));
            let is_asked = is_asked && !matches!(attribute.storage(), StorageType::Bytes(_));
            is_asked.then_some((name, AttributeId::Column(index)))
        });
        let flags = schema.flags().filter(|flag| self.has(flag.name(), None));
        columns.chain(flags.map(|flag| (flag.name(), AttributeId::Flag(flag))))
    }
}

impl Execute for Callback<'_, '_> {
    /// Whether the caller got the points.
    type State = bool;
    type Part = Part;
    type Output = ();
    type Sum = ();

    fn begin(&self, _: &StageChunk<'_>) -> Result<bool, Error> {
        Ok(false)
    }

    fn points(&self, _: &StageChunk<'_>, points: &mut Arc<PointCloud>) -> Result<Part, Error> {
        Ok(exposed(points, self.exposed, self.drop_buffer))
    }

    fn take(&self, chunk: &StageChunk<'_>, given: &mut bool, part: Part) -> Result<(), Error> {
        *given = true;
        self.give(chunk, part)
    }

    fn end(&self, chunk: &StageChunk<'_>, given: bool) -> Result<(), Error> {
        if given {
            return Ok(());
        }
        // Every chunk is given, also one without points, with the attributes that they
        // would have.
        let schema = chunk.schema();
        let schema = schema.map(|read| self.setup.plan().schema_at(self.setup.index(), read));
        let none = schema.map(|schema| exposed(&PointCloud::new(schema, 0), self.exposed, false));
        self.give(chunk, none.unwrap_or_default())
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        (): &mut (),
        _: &plan::Chunk,
        _: Option<()>,
    ) -> Result<(), Error> {
        Ok(())
    }

    fn result(&self, _: &StageRun<'_>, (): ()) -> Result<Option<StageResult>, Error> {
        Ok(Some(StageResult::Callback))
    }
}
