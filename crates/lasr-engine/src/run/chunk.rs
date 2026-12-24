//! A chunk from its first unit to what its stages give.

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use lasr_algo::Mask;
use lasr_core::PointCloud;
use lasr_io::ChunkSchema;
use lasr_io::copc::CopcFile;
use lasr_io::las::Unit;

use super::damage;
use super::decode::{self, Raw, Source, Taken, keep};
use super::join::join;
use super::memory::Admission;
use super::shared::Part;
use super::supply::{Item, Supply, Work};
use super::times::TileTimes;
use super::window::{Indexed, Listed, WindowRun};
use super::{Run, RunningChunk, Stages, error_of, lock, of_cloud};
use crate::plan;
use crate::reads::{Mode, ReadUnit, Reader, SchemaOfChunk, StoredBox, UnitId};
use crate::runner::{self, Error, caught};

/// Tells the plan and the window that a chunk ended, however it did.
struct Ending<'e, 'r, 'c, S> {
    run: &'e Run<'r, 'c, S>,
    window: &'e WindowRun,
    chunk: &'e plan::Chunk,
    units: Vec<usize>,
}

impl<S> Drop for Ending<'_, '_, '_, S> {
    fn drop(&mut self) {
        let place = self.chunk.place();
        self.window.leave(place);
        for &unit in self
            .units
            .iter()
            .filter(|&&unit| self.window.is_shared(unit))
        {
            self.window.shared.leave(unit, place);
        }
        self.run.plan.done(self.chunk);
    }
}

/// The boxes of the pieces that a chunk decodes in several batches.
type Boxes = std::collections::HashMap<(usize, UnitId), StoredBox>;

impl<'c, S: Stages> Run<'_, 'c, S> {
    pub(super) fn chunk(&self, runner: &runner::Chunk<'_>) -> Result<S::Output, Error> {
        let place = runner.place();
        let window = lock(&self.started).remove(&place);
        let window = window.ok_or(Error::Misused("a chunk without its window"))?;
        let chunk = self.plan.chunks().get(place);
        let chunk = chunk.ok_or(Error::Misused("a chunk that the plan does not have"))?;
        let mut running = RunningChunk {
            runner,
            plan: &chunk,
            points: None,
            times: AtomicU8::new(0),
            densified: 0,
        };
        if !self.plan.reads(&chunk) {
            let state = self.stages.begin(&running)?;
            return self.stages.end(&running, state);
        }
        let (listed, admission) = window.begin(self.plan, place, self.batches, self.memory);
        running.densified = listed.estimate.densified;
        let units = listed.units.clone();
        let _ending = Ending {
            run: self,
            window: &window,
            chunk: &chunk,
            units: listed.units.clone(),
        };
        let of_chunk = self.plan.chunk_schema(&chunk).map_err(error_of)?;
        let schema = &of_chunk.schema;
        running.points = Some((Arc::clone(schema.schema()), of_chunk.first));
        let sources = self.sources(&window, &chunk, &of_chunk, &units)?;
        let mut state = self.stages.begin(&running)?;
        let supply = Supply::new(self, &window, runner, &sources, units);
        if self.plan.mode() == Mode::Streaming {
            self.stream(&running, supply, &sources, admission.most, &mut state)?;
        } else {
            let points = self.load(&running, supply, &sources, (&listed, admission), schema)?;
            if !points.is_empty() {
                let part = runner.compute(|| self.stages.points(&running, 0, points))??;
                self.stages.take(&running, &mut state, part)?;
            }
        }
        drop(sources);
        self.stages.end(&running, state)
    }

    /// The sources that a chunk reads units of, by their places among its sources.
    fn sources<'s>(
        &self,
        window: &WindowRun,
        chunk: &plan::Chunk,
        of_chunk: &'s SchemaOfChunk,
        units: &[usize],
    ) -> Result<Vec<Option<Source<'s, 'c>>>, Error> {
        let mut read: Vec<usize> = units.iter().map(|&u| window.unit(u).source).collect();
        read.sort_unstable();
        read.dedup();
        let conversions = &of_chunk.schema.sources()[of_chunk.before..];
        let all = chunk.sources().iter().zip(conversions).enumerate();
        all.map(|(ordinal, (of, conversion))| {
            if read.binary_search(&of.index).is_err() {
                return Ok(None);
            }
            let open = self.plan.source(of.index).map_err(error_of)?;
            let selection = conversion.selection();
            let (selected, indexed) = match open.reader() {
                Reader::Plain(plain) => (
                    Some(plain.file().select(&selection)),
                    Indexed::of(plain, chunk, of.index),
                ),
                Reader::Copc(file) => (Some(file.las().select(&selection)), None),
                Reader::Ept(_) => (None, None),
            };
            Ok(Some(Source {
                ordinal,
                index: of.index,
                conversion,
                selection,
                selected: selected.map(Arc::new),
                indexed: indexed.map(Arc::new),
                is_stripped: !of.core && conversion.drops(),
                open,
            }))
        })
        .collect()
    }

    /// Steps 1 to 6 for a batch.
    fn batch(
        &self,
        window: &WindowRun,
        chunk: &plan::Chunk,
        source: &Source<'_, '_>,
        item: Item<'_>,
    ) -> Result<Taken<PointCloud>, Error> {
        let Item {
            id,
            work,
            claim,
            is_for_others,
            ..
        } = item;
        let mut decoded = None;
        let part = match work {
            Work::Failed(error) => return Err(error),
            Work::Ready(part) => part,
            work => {
                let raw = decode(window, source, work, claim.is_some());
                let Some(raw) = damage::of_batch(is_for_others, raw)? else {
                    return Ok(Taken::NOTHING);
                };
                let Some(raw) = raw else {
                    // A tile that is left out, for the others too.
                    if let Some(claim) = &claim {
                        claim.is_done();
                    }
                    return Ok(Taken::NOTHING);
                };
                decoded = Some((raw.points.len() as u64, raw.held));
                if let Some(claim) = claim.as_ref().filter(|_| raw.is_whole) {
                    self.share(window, claim, source, id, &raw);
                }
                // Those that wait for them need not wait for the rest.
                drop(claim);
                self.own_part(chunk, source, id, raw)?
            }
        };
        let Part { points, found, .. } = part;
        let (points, stripped) = if points.is_empty() {
            (None, 0)
        } else {
            let (points, stripped) = self.converted(source, points)?;
            (Some(points).filter(|points| !points.is_empty()), stripped)
        };
        Ok(Taken {
            points,
            found,
            stripped,
            decoded,
        })
    }

    /// Gives the batches of a chunk to jobs, and what each makes of its points,
    /// `then`, to `take`, in reading order. With `head n`, which only the batches
    /// before a batch can answer, the points themselves come to `take`.
    fn batches<T: Send>(
        &self,
        running: &RunningChunk<'_>,
        supply: Supply<'_, '_, '_, S>,
        sources: &[Option<Source<'_, '_>>],
        most: usize,
        then: impl Fn(u64, PointCloud) -> Result<T, Error> + Sync,
        mut take: impl FnMut(usize, T) -> Result<(), Error>,
    ) -> Result<(), Error> {
        enum Made<T> {
            Points(u64, Box<PointCloud>),
            Done(T),
        }
        // Known in reading order, as all that a chunk finds.
        let then = |number, mut points: PointCloud| {
            let times = TileTimes::taken(&mut points);
            Ok::<_, Error>((times, then(number, points)?))
        };
        let mut take = |source, (times, made): (TileTimes, T)| {
            running.times.fetch_or(times.0, Ordering::Relaxed);
            take(source, made)
        };
        let is_ordered = self.filter.needs_reading_order();
        let (runner, chunk) = (running.runner, running.plan);
        let window = supply.window();
        let supply = RefCell::new(supply);
        let head = RefCell::new(self.filter.start_head());
        let is_over = Cell::new(false);
        let mut boxes = Boxes::new();
        let next = || {
            if is_over.get() {
                return Ok(None);
            }
            supply.borrow_mut().next()
        };
        let job = |_, item: Item<'_>| {
            let (source, id) = (item.source, item.id);
            // An error, or a panic, of a batch that `head n` does not come to is
            // none: `take` sees which it is.
            let made = caught(|| {
                let of = sources.get(source).and_then(Option::as_ref);
                let of = of.ok_or(Error::Misused("a batch of no source of its chunk"))?;
                let number = decode::number(source, item.first);
                let taken = self.batch(window, chunk, of, item)?;
                let points = match taken.points {
                    None => None,
                    Some(points) if is_ordered => Some(Made::Points(number, points.into())),
                    Some(points) => Some(Made::Done(then(number, points)?)),
                };
                Ok(Taken {
                    points,
                    found: taken.found,
                    stripped: taken.stripped,
                    decoded: taken.decoded,
                })
            });
            Ok((source, id, made.flatten()))
        };
        runner.in_order_within(most, next, job, |_, (source, id, made)| {
            if is_over.get() {
                return Ok(());
            }
            let taken: Taken<Made<_>> = made?;
            if let Some(of) = &sources[source] {
                self.tell(of, id, &taken, &mut boxes);
            }
            match taken.points {
                None => Ok(()),
                Some(Made::Done(done)) => take(source, done),
                Some(Made::Points(number, mut points)) => {
                    let mut head = head.borrow_mut();
                    let mut mask = Mask::all(points.len());
                    head.take(&mut mask);
                    is_over.set(head.is_done());
                    let made = runner.compute(|| {
                        keep(&mut points, &mask)?;
                        then(number, *points)
                    });
                    take(source, made??)
                }
            }
        })
    }

    /// What the run learns of a batch, once those before it were taken.
    fn tell<T>(&self, source: &Source<'_, '_>, id: UnitId, taken: &Taken<T>, boxes: &mut Boxes) {
        self.tally.add(source.index, &taken.found);
        self.tally.stripped(source.index, taken.stripped);
        let Some((points, held)) = taken.decoded else {
            return;
        };
        self.units.fetch_add(1, Ordering::Relaxed);
        self.points.fetch_add(points, Ordering::Relaxed);
        if let (Reader::Plain(plain), UnitId::Records(start, end)) = (source.open.reader(), id) {
            let found = boxes.entry((source.index, id)).or_default();
            found.join(&held);
            // It takes the box of a whole piece alone.
            plain.boxes().learn(&(start..end), *found);
        }
    }

    fn stream(
        &self,
        running: &RunningChunk<'_>,
        supply: Supply<'_, '_, '_, S>,
        sources: &[Option<Source<'_, '_>>],
        most: usize,
        state: &mut S::State,
    ) -> Result<(), Error> {
        let then = |number, points| self.stages.points(running, number, points);
        let take = |_, part| self.stages.take(running, state, part);
        self.batches(running, supply, sources, most, then, take)
    }

    /// All points of a chunk, in reading order (EN-26); for a stage that goes by the
    /// points around a point, in the order of the catalog, so that chunks that share a
    /// voxel or a cell keep the same of several equal points (D345).
    fn load(
        &self,
        running: &RunningChunk<'_>,
        supply: Supply<'_, '_, '_, S>,
        sources: &[Option<Source<'_, '_>>],
        (listed, admission): (&Listed, Admission),
        schema: &ChunkSchema,
    ) -> Result<PointCloud, Error> {
        let mut parts = Vec::new();
        let estimate = &listed.estimate;
        let (mut all, mut of_source) = (0.0, vec![0.0; sources.len()]);
        let take = |source: usize, points: PointCloud| {
            let count = points.len() as f64;
            all += count;
            of_source[source] += count;
            if let Some(kept) = listed.kept.get(source)
                && of_source[source] > kept.points
            {
                lock(&self.shortfalls).found(*kept, of_source[source]);
            }
            if all > estimate.reads.kept {
                // It keeps more than it was let in for.
                let more = (all - estimate.reads.kept) * estimate.per_point;
                let memory = admission.estimate.saturating_add(more.ceil() as u64);
                running.runner.needs(memory);
            }
            parts.push((source, points));
            Ok(())
        };
        let then = |_, points| Ok(points);
        self.batches(running, supply, sources, admission.most, then, take)?;
        if self.plan.goes_by_neighbours() {
            // A chunk by file reads its own file first.
            let of_chunk = running.plan.sources();
            parts.sort_by_key(|&(source, _)| of_chunk[source].index);
        }
        let parts = parts.into_iter().map(|(_, points)| points).collect();
        let joined = running.runner.compute(|| join(schema.schema(), parts))?;
        joined.map_err(of_cloud)
    }
}

/// The points of a batch, as their source has them; `None` for a tile that is left
/// out. `whole` asks for all points of a piece, not those of the index alone, for
/// other chunks, when they can be read ([`damage`]).
fn decode(
    window: &WindowRun,
    source: &Source<'_, '_>,
    work: Work<'_>,
    whole: bool,
) -> Result<Option<Raw>, Error> {
    let selected = || {
        let selected = source.selected.as_deref();
        selected.ok_or(Error::Misused("a file without a selection"))
    };
    let raw = match (source.open.reader(), work) {
        (_, Work::Points(records, points)) => Raw::new(records, points),
        (Reader::Plain(plain), Work::Records(unit, bytes)) => {
            let points = plain.file().decode(&unit, &bytes, selected()?)?;
            Raw::new(vec![unit.records()], points)
        }
        (Reader::Plain(plain), Work::Bytes(unit, bytes)) => {
            let ReadUnit::Piece(piece) = &window.unit(unit).unit else {
                return Err(Error::Misused("a unit of another kind of source"));
            };
            let (file, records) = (plain.file(), piece.records());
            let units = piece.units(file)?;
            // The reads of an index are of one LAZ chunk each. A piece of several is
            // decoded whole, and what the index says of it checked then.
            let indexed = source.indexed.as_ref().filter(|_| units.len() <= 1);
            let all = || {
                let points = if units.is_empty() {
                    let unit = Unit::chunk(records.clone(), piece.bytes());
                    file.decode(&unit, &bytes, selected()?)?
                } else {
                    file.decode_units(units, &bytes, selected()?)?
                };
                Ok::<_, Error>(Raw::new(vec![records.clone()], points))
            };
            let own = || {
                let candidates = indexed.map(|i| i.read(file, records.start)).transpose()?;
                let Some((indexed, read)) = indexed.zip(candidates.flatten()) else {
                    return all();
                };
                let of = &indexed.candidates;
                let points = file.decode_candidates(&read, &bytes, of, selected()?)?;
                Ok(Raw {
                    is_whole: false,
                    ..Raw::new(read.records().to_vec(), points)
                })
            };
            if whole && indexed.is_some() {
                damage::of_piece(all, own)?
            } else {
                own()?
            }
        }
        (Reader::Copc(file), Work::Bytes(unit, bytes)) => {
            let ReadUnit::Node(node) = &window.unit(unit).unit else {
                return Err(Error::Misused("a unit of another kind of source"));
            };
            Raw::whole(CopcFile::decode(file, node, &bytes, selected()?)?)
        }
        (Reader::Ept(_), Work::Tile(tile)) => {
            let Some(tile) = tile.open()? else {
                return Ok(None);
            };
            match tile.whole(&tile.select(&source.selection))? {
                Some(mut points) => {
                    TileTimes::note(&mut points, tile.file());
                    Raw::whole(points)
                }
                None => return Ok(None),
            }
        }
        _ => return Err(Error::Misused("a unit of another kind of source")),
    };
    Ok(Some(raw))
}
