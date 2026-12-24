//! A chunk from its first unit to what its stages give.

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use lasr_algo::Mask;
use lasr_core::{PointCloud, Schema};
use lasr_io::ChunkSchema;
use lasr_io::copc::CopcFile;
use lasr_io::las::{Selected, Unit};

use super::damage;
use super::decode::{self, DecodedBatch, Raw, Read, Source, Taken, keep};
use super::join::Joined;
use super::memory::Admission;
use super::seen::Glance;
use super::shared::{Claim, Part};
use super::supply::{Item, Supply, Work};
use super::times::TileTimes;
use super::window::{Indexed, Listed, WindowRun};
use super::{Run, RunningChunk, Stages, error_of, lock, of_cloud};
use crate::plan::{self, Owners};
use crate::reads::{FilePiece, Mode, Plain, ReadUnit, Reader, SchemaOfChunk, StoredBox, UnitId};
use crate::runner::{self, Error, caught};

/// Tells the plan and the window that a chunk ended, however it did.
struct Ending<'e, 'r, 'c, S> {
    run: &'e Run<'r, 'c, S>,
    window: &'e WindowRun,
    chunk: &'e plan::Chunk,
    units: Arc<[usize]>,
}

/// A chunk that runs is looked up by its place until it ended.
struct Started<'e, 'r, 'c, S> {
    run: &'e Run<'r, 'c, S>,
    place: usize,
}

impl<S> Drop for Started<'_, '_, '_, S> {
    fn drop(&mut self) {
        let window = lock(&self.run.started).remove(&self.place);
        // Its lists may be the last of it, and take their time.
        drop(window);
    }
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
        let _started = Started { run: self, place };
        let window = lock(&self.started).get(&place).cloned();
        let window = window.ok_or(Error::Misused("a chunk without its window"))?;
        let chunk = self.plan.chunks().get(place);
        let chunk = chunk.ok_or(Error::Misused("a chunk that the plan does not have"))?;
        let mut running = RunningChunk {
            runner,
            plan: &chunk,
            points: None,
            keeps_places: false,
            keeps_owners: false,
            spare: 0,
            times: AtomicU8::new(0),
            laid: 0,
        };
        if !self.plan.reads(&chunk) {
            let state = self.stages.begin(&running)?;
            return self.stages.end(&running, state);
        }
        let (listed, admission) = window.begin(self.plan, place, self.batches, self.memory);
        running.laid = listed.estimate.laid;
        let units = Arc::clone(&listed.units);
        let _ending = Ending {
            run: self,
            window: &window,
            chunk: &chunk,
            units: Arc::clone(&listed.units),
        };
        let of_chunk = self.plan.chunk_schema(&chunk).map_err(error_of)?;
        let schema = &of_chunk.schema;
        running.points = Some((Arc::clone(schema.schema()), of_chunk.first));
        running.keeps_places = self.plan.keeps_places(&chunk, &of_chunk);
        running.keeps_owners = self.plan.keeps_owners(&chunk);
        let sources = self.sources(&window, &chunk, &of_chunk, &units)?;
        let mut state = self.stages.begin(&running)?;
        let supply = Supply::new(self, &window, runner, &sources, &units);
        if self.plan.mode() == Mode::Streaming {
            self.stream(&running, supply, &sources, admission.most, &mut state)?;
        } else {
            let on = (&listed, admission);
            let points = self.load(&running, supply, &sources, on, schema, &mut state)?;
            running.spare = admission.for_units;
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
        &'s self,
        window: &WindowRun,
        chunk: &plan::Chunk,
        of_chunk: &'s SchemaOfChunk,
        units: &[usize],
    ) -> Result<Vec<Option<Source<'s, 'c>>>, Error> {
        let mut read: Vec<usize> = units.iter().map(|&u| window.unit(u).source).collect();
        read.sort_unstable();
        read.dedup();
        let conversions = &of_chunk.schema.sources()[of_chunk.before..];
        let keeps_places = self.plan.keeps_places(chunk, of_chunk);
        let keeps_owners = self.plan.keeps_owners(chunk);
        let owners = keeps_owners.then(|| Arc::new(Owners::new(self.plan.chunks(), chunk)));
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
            let plane = match open.reader() {
                Reader::Plain(plain) if indexed.is_none() && chunk.region(of.index).is_some() => {
                    plain.file().select_plane()
                }
                _ => None,
            };
            Ok(Some(Source {
                plane,
                ordinal,
                index: of.index,
                conversion,
                selection,
                selected: selected.map(Arc::new),
                indexed: indexed.map(Arc::new),
                keeps_places,
                owners: owners.clone(),
                is_stripped: !of.core && conversion.drops(),
                open,
            }))
        })
        .collect()
    }

    /// Steps 1 to 6 for a batch.
    fn batch(
        &self,
        runner: &runner::Chunk<'_>,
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
            Work::Beside(glance) => return Ok(Taken::beside(glance)),
            work => {
                let read = self.read(runner, window, chunk, source, work, claim.as_deref());
                let raw = match damage::of_batch(is_for_others, read)? {
                    Some(Read::Points(raw)) => *raw,
                    Some(Read::Beside(glance)) => {
                        // Those that share it have nothing yet, and find what was seen.
                        drop(claim);
                        return Ok(Taken::beside(glance));
                    }
                    Some(Read::LeftOut) => {
                        // For the others too.
                        if let Some(claim) = &claim {
                            claim.is_done();
                        }
                        return Ok(Taken::NOTHING);
                    }
                    None => return Ok(Taken::NOTHING),
                };
                decoded = Some(DecodedBatch {
                    points: Some(raw.points.len() as u64),
                    held: raw.held,
                });
                if let Some(claim) = claim.as_ref().filter(|_| raw.is_whole) {
                    self.share(window, claim, source, id, &raw);
                }
                // Those that wait for them need not wait for the rest.
                drop(claim);
                self.compare(runner, source, id, &raw);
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

    /// Step 1 for a batch. A piece of a file whose box is not known is decoded in vain
    /// when none of its points is of the chunk. X and Y tell, and cost less than half
    /// of the whole: they are looked at first where that is likely.
    ///
    /// A piece that cannot be decoded is an error of the chunks that need it, whether
    /// one looked at it first or not, which depends on the threads (EN-43).
    fn read(
        &self,
        runner: &runner::Chunk<'_>,
        window: &WindowRun,
        chunk: &plan::Chunk,
        source: &Source<'_, '_>,
        work: Work<'_>,
        claim: Option<&Claim<'_>>,
    ) -> Result<Read, Error> {
        let piece = match (source.open.reader(), &work) {
            (Reader::Plain(plain), Work::Bytes(unit, bytes)) if source.indexed.is_none() => {
                match &window.unit(*unit).unit {
                    ReadUnit::Piece(piece) => Some((plain, piece, bytes)),
                    _ => None,
                }
            }
            _ => None,
        };
        let Some((plain, piece, bytes)) = piece else {
            let raw = decode(window, source, work, claim.is_some())?;
            return Ok(raw.map_or(Read::LeftOut, |raw| Read::Points(raw.into())));
        };
        let id = UnitId::Records(piece.records().start, piece.records().end);
        let region = chunk.region(source.index);
        let boxes = plain.boxes();
        let is_beside = |held: &StoredBox| !boxes.may_touch(held, region.as_ref());
        // Another may have seen it since the piece was given to this job.
        let mut seen = self.seen.of(source.index, id);
        let look = || {
            let selected = source.plane.as_ref()?;
            let points = decoded_piece(plain, piece, bytes, selected).ok()?;
            self.looked.fetch_add(1, Ordering::Relaxed);
            let raw = Raw::new(vec![piece.records()], points);
            Some(self.see(runner, source, id, &raw))
        };
        // What a chunk took is forgotten there, and its box learned: the piece is needed.
        if seen.is_none() && source.plane.is_some() && !boxes.is_known(&piece.records()) {
            let most = self.settings.look_below;
            let mut share = source.open.share_in(region.as_ref());
            let mut others = Vec::new();
            for place in claim.map(Claim::keepers).unwrap_or_default() {
                if share >= most {
                    break;
                }
                if let Some(other) = window.other(self.plan, place) {
                    let region = other.chunk.region(source.index);
                    share += source.open.share_in(region.as_ref());
                    others.push(region);
                }
            }
            if share < most && self.seen.pays(source.index) {
                seen = look();
                // Another that needs it decodes it all the same.
                let is_spared = |held: &StoredBox| {
                    let is_needed = |other: &Option<_>| boxes.may_touch(held, other.as_ref());
                    is_beside(held) && !others.iter().any(is_needed)
                };
                let spared = seen.as_ref().is_some_and(|glance| is_spared(&glance.held));
                self.seen.has_looked(source.index, spared);
            }
        }
        if let Some(glance) = seen.take_if(|glance| is_beside(&glance.held)) {
            return Ok(Read::Beside(glance));
        }
        let selected = source.selected.as_deref();
        let selected = selected.ok_or(Error::Misused("a file without a selection"))?;
        match decoded_piece(plain, piece, bytes, selected) {
            Ok(points) => {
                let raw = Raw::new(vec![piece.records()], points);
                if seen.is_none() && claim.is_some() {
                    // For those that wait and find no room.
                    self.see(runner, source, id, &raw);
                }
                Ok(Read::Points(raw.into()))
            }
            Err(error) => {
                let glance = if seen.is_none() { look() } else { None };
                let beside = glance.filter(|glance| is_beside(&glance.held));
                beside.map(Read::Beside).ok_or(error)
            }
        }
    }

    /// Holds a batch against the box that its source declares (D240).
    fn compare(&self, runner: &runner::Chunk<'_>, source: &Source<'_, '_>, id: UnitId, raw: &Raw) {
        if !self.compares {
            return;
        }
        let first = raw.records.first().map_or(0, |r| r.start);
        let [x, y, _] = raw.points.schema().coordinates();
        let (points, held) = (raw.points.len() as u64, raw.held.edges([x, y]));
        let extent = source.open.extent();
        if (self.first).saw(source.index, &extent, (id, first), points, held) {
            runner.learned();
        }
    }

    /// Keeps where the points of a piece lie for the chunks that come to it.
    fn see(
        &self,
        runner: &runner::Chunk<'_>,
        source: &Source<'_, '_>,
        id: UnitId,
        raw: &Raw,
    ) -> Glance {
        self.compare(runner, source, id, raw);
        let glance = Glance {
            held: raw.held,
            found: self.strays(source, id, raw, None),
        };
        self.seen.keep(source.index, id, glance.clone());
        glance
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
                let taken = self.batch(runner, window, chunk, of, item)?;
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
        let Some(DecodedBatch { points, held }) = &taken.decoded else {
            return;
        };
        if let Some(points) = points {
            self.units.fetch_add(1, Ordering::Relaxed);
            self.points.fetch_add(*points, Ordering::Relaxed);
        }
        if let (Reader::Plain(plain), UnitId::Records(start, end)) = (source.open.reader(), id) {
            let found = boxes.entry((source.index, id)).or_default();
            found.join(held);
            // It takes the box of a whole piece alone.
            plain.boxes().learn(&(start..end), *found);
            self.seen.forget(source.index, id);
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

    /// All points of a chunk that the leading stages leave, in reading order (EN-26); for
    /// a stage that goes by the points around a point, in the order of the catalog, so that
    /// chunks that share a voxel or a cell keep the same of several equal points (D345).
    fn load(
        &self,
        running: &RunningChunk<'_>,
        supply: Supply<'_, '_, '_, S>,
        sources: &[Option<Source<'_, '_>>],
        (listed, admission): (&Listed, Admission),
        schema: &ChunkSchema,
        state: &mut S::State,
    ) -> Result<PointCloud, Error> {
        let estimate = &listed.estimate;
        // A chunk by file reads its own file first: where the points are to be in the
        // order of the catalog, those of each source come together by themselves.
        let of_chunk = running.plan.sources();
        let by_source =
            self.plan.goes_by_neighbours() && !of_chunk.is_sorted_by_key(|source| source.index);
        let mut parts: Vec<Joined> = if by_source {
            let kept = |source: usize| listed.kept.get(source).map_or(0.0, |kept| kept.points);
            (0..sources.len()).map(|s| Joined::new(kept(s))).collect()
        } else {
            vec![Joined::new(estimate.reads.kept)]
        };
        let (mut all, mut of_source) = (0.0, vec![0.0; sources.len()]);
        let take = |source: usize, (read, points, part): (usize, PointCloud, Option<S::Part>)| {
            // What the box of a source says is of its points, and not of what the
            // stages leave of them; what the chunk holds is that.
            of_source[source] += read as f64;
            all += points.len() as f64;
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
            let of_part = if by_source { source } else { 0 };
            if parts[of_part].push(points) {
                running.runner.compute(|| parts[of_part].gather())?;
            }
            match part {
                Some(part) => self.stages.take(running, state, part),
                None => Ok(()),
            }
        };
        let then = |number, points: PointCloud| {
            let read = points.len();
            let (points, part) = self.stages.lead(running, number, points)?;
            Ok((read, points, part))
        };
        self.batches(running, supply, sources, admission.most, then, take)?;
        let joined = running.runner.compute(|| {
            let mut clouds = parts.into_iter().map(Joined::into_cloud);
            if !by_source {
                return clouds.next().transpose().map(Option::flatten);
            }
            let clouds: Vec<_> = clouds.collect::<Result<_, _>>()?;
            let mut clouds: Vec<_> = of_chunk.iter().zip(clouds).collect();
            clouds.sort_by_key(|(source, _)| source.index);
            let mut joined = Joined::new(all);
            for (_, cloud) in clouds {
                if let Some(cloud) = cloud
                    && joined.push(cloud)
                {
                    joined.gather();
                }
            }
            joined.into_cloud()
        })?;
        let joined = joined.map_err(of_cloud)?;
        Ok(joined.unwrap_or_else(|| PointCloud::new(Schema::clone(schema.schema()), 0)))
    }
}

/// All points of a piece of a file.
fn decoded_piece(
    plain: &Plain,
    piece: &FilePiece,
    bytes: &[u8],
    selected: &Selected,
) -> Result<PointCloud, Error> {
    let file = plain.file();
    let units = piece.units(file)?;
    let points = if units.is_empty() {
        let unit = Unit::chunk(piece.records(), piece.bytes());
        file.decode(&unit, bytes, selected)
    } else {
        file.decode_units(units, bytes, selected)
    };
    Ok(points?)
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
                let points = decoded_piece(plain, piece, &bytes, selected()?)?;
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
