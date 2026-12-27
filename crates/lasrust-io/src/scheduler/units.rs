//! The cache of read units (IO-12), and their read-ahead (IO-14): the remote
//! part of [`Units`](crate::Units).
//!
//! Every unit is asked for once, at the start, in the place of the first chunk
//! that needs it. One that arrives is held for its first chunk by the bound of
//! IO-14, as the units of a batch are. Once a chunk has decoded it and others
//! still need it, it is kept, by the bound of this cache: beyond that, the units
//! whose next chunk comes last are dropped, but none that is being decoded. One
//! that was dropped is asked for again when the chunk before the next that needs
//! it starts, or that chunk itself, or, when that will likely do without, once it
//! asks for it.
//!
//! The chunks of a run are read by threads of their own. What arrives comes
//! through one channel, from which one of the threads that wait receives for
//! all of them, so that no thread is needed beside them. The lock of this state
//! may be held while that of the scheduler is taken, never the other way round.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use super::queue::{Need, Ticket};
use super::{
    BatchState, HeldBytes, Link, Message, Object, Scheduler, cancelled_error, same_error, scheduled,
};
use crate::batch::{Asked, BatchRead, ReadKind};
use crate::error::Error;
use crate::units::UnitBytes;

/// The remote units of a run.
pub(crate) struct Store {
    scheduler: Arc<Scheduler>,
    link: Arc<Link>,
    /// Locked by the thread that receives.
    receiver: Mutex<Receiver<Message>>,
    /// What each unit is read from; none for one that is not read here.
    objects: Vec<Option<(Arc<Object>, Asked)>>,
    /// The most bytes kept for chunks after the first, by all stores of the scheduler
    /// together: those of the windows of a run that live at once.
    most: u64,
    state: Mutex<State>,
    /// Something arrived, or nobody receives any more.
    changed: Condvar,
}

#[derive(Default)]
struct State {
    units: Vec<Unit>,
    /// The chunks being read.
    open: BTreeMap<usize, Open>,
    /// How many units that are still needed each request brings, by its place
    /// in the order of need.
    requests: HashMap<Need, usize>,
    /// The bytes of the units that a chunk has decoded and that are kept, or
    /// are being decoded again.
    kept: Kept,
    /// Those of them that nobody decodes now, by the next chunk that needs them.
    order: BTreeSet<(usize, usize)>,
    is_receiving: bool,
    is_cancelled: bool,
}

/// The bytes that a store keeps, which count for all stores of its scheduler. None is
/// left when the store goes: who needs a unit or decodes it holds the store.
#[derive(Default)]
struct Kept {
    own: u64,
    all: Arc<AtomicU64>,
}

impl Kept {
    fn add(&mut self, bytes: usize) {
        self.own += bytes as u64;
        self.all.fetch_add(bytes as u64, Ordering::Relaxed);
    }

    fn remove(&mut self, bytes: usize) {
        self.own -= bytes as u64;
        self.all.fetch_sub(bytes as u64, Ordering::Relaxed);
    }

    /// Those of all stores.
    fn all(&self) -> u64 {
        self.all.load(Ordering::Relaxed)
    }
}

struct Unit {
    /// The chunks that need it and were not given it.
    needs: BTreeSet<usize>,
    at: At,
    /// How many chunks decode it now.
    users: usize,
    /// Whether it was asked for before.
    was_asked: bool,
}

enum At {
    /// Not asked for yet, dropped, or needed by nobody any more.
    Absent,
    /// On its way, with its request when it waits for one.
    Asked(Option<Arc<Ticket>>),
    /// Here, and held by the bound of IO-14 until it was decoded once.
    Here(Arc<Vec<u8>>, Option<HeldBytes>),
    /// It cannot be read: every chunk that needs it is told.
    Failed(Error),
}

/// A chunk being read.
#[derive(Default)]
struct Open {
    /// The units not given yet, and those of them to look at.
    waiting: BTreeSet<usize>,
    ready: VecDeque<usize>,
}

impl State {
    /// Unit `unit` is no longer in the order of what may be dropped.
    fn unorder(&mut self, unit: usize) {
        if let Some(next) = self.units[unit].needs.first() {
            self.order.remove(&(*next, unit));
        }
    }

    /// `chunk` no longer needs `unit`: it was given it, or gives it up.
    fn unneed(&mut self, chunk: usize, unit: usize) {
        self.unorder(unit);
        self.units[unit].needs.remove(&chunk);
    }

    /// What follows once the needs or the users of `unit` changed: it is let go
    /// of when nobody needs it, and its request, if it brings nothing else that
    /// is needed, is added to `withdrawn`.
    fn settle(&mut self, unit: usize, withdrawn: &mut Vec<Arc<Ticket>>) {
        let Unit {
            needs, at, users, ..
        } = &mut self.units[unit];
        if *users > 0 {
            return;
        }
        match (at, needs.first()) {
            (At::Here(_, None), Some(next)) => {
                self.order.insert((*next, unit));
            }
            (_, Some(_)) | (At::Absent | At::Failed(_), None) => {}
            (at @ At::Here(..), None) => {
                if let At::Here(bytes, None) = std::mem::replace(at, At::Absent) {
                    self.kept.remove(bytes.len());
                }
            }
            (at @ At::Asked(_), None) => {
                if let At::Asked(Some(ticket)) = std::mem::replace(at, At::Absent)
                    && self.served(&ticket)
                {
                    withdrawn.push(ticket);
                }
            }
        }
    }

    /// The request of `ticket` brings one unit less: whether it brings none.
    fn served(&mut self, ticket: &Ticket) -> bool {
        let key = ticket.need();
        let Some(left) = self.requests.get_mut(&key) else {
            return true;
        };
        *left -= 1;
        let is_last = *left == 0;
        if is_last {
            self.requests.remove(&key);
        }
        is_last
    }

    /// Drops the units of this store needed last while all stores together keep more
    /// than `most` bytes.
    fn evict(&mut self, most: u64) {
        while self.kept.all() > most
            && let Some((_, unit)) = self.order.pop_last()
        {
            if let At::Here(bytes, _) = std::mem::replace(&mut self.units[unit].at, At::Absent) {
                self.kept.remove(bytes.len());
            }
        }
    }
}

impl Store {
    /// The store of those of `units` that one scheduler serves, which are asked
    /// for at once, and which of them it reads; `None` when there is none. A
    /// unit of a second scheduler, or of metadata, is left to the caller.
    pub(crate) fn new(units: &[BatchRead], chunks: &[Vec<usize>]) -> Option<Arc<Self>> {
        let mut scheduler: Option<Arc<Scheduler>> = None;
        let objects: Vec<_> = (units.iter())
            .map(|unit| {
                let (of, object) = scheduled(&unit.source)?;
                let first = scheduler.get_or_insert_with(|| Arc::clone(&of));
                let is_read = unit.kind == ReadKind::Points && Arc::ptr_eq(first, &of);
                is_read.then(|| (object, unit.asked.clone()))
            })
            .collect();
        let scheduler = scheduler.filter(|_| objects.iter().any(Option::is_some))?;
        let (sender, receiver) = mpsc::channel();
        let batch = Arc::<BatchState>::default();
        let mut state = State {
            kept: Kept {
                own: 0,
                all: scheduler.kept_units(),
            },
            ..State::default()
        };
        state.units.resize_with(units.len(), || Unit {
            needs: BTreeSet::new(),
            at: At::Absent,
            users: 0,
            was_asked: false,
        });
        let mut asked = Vec::new();
        for (chunk, needed) in chunks.iter().enumerate() {
            let mut first = Vec::new();
            for &unit in needed.iter().filter(|&&unit| objects[unit].is_some()) {
                let needs = &mut state.units[unit].needs;
                if needs.is_empty() {
                    first.push(unit);
                }
                needs.insert(chunk);
            }
            if !first.is_empty() {
                asked.push((chunk, first));
            }
        }
        let store = Arc::new(Self {
            most: scheduler.max_shared_bytes(),
            scheduler,
            link: Arc::new(Link { sender, batch }),
            receiver: Mutex::new(receiver),
            objects,
            state: Mutex::default(),
            changed: Condvar::new(),
        });
        store.ask(&mut state, asked);
        *store.lock() = state;
        Some(store)
    }

    /// Whether the unit is read here.
    pub(crate) fn reads(&self, unit: usize) -> bool {
        self.objects[unit].is_some()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks for units, each in the place of the chunk it stands with. One that
    /// was asked for before counts as fetched again (IO-13).
    fn ask(&self, state: &mut State, units: Vec<(usize, Vec<usize>)>) {
        if state.is_cancelled || units.is_empty() {
            return;
        }
        let mut reads = Vec::with_capacity(units.len());
        for (chunk, units) in units {
            let mut of_chunk = Vec::with_capacity(units.len());
            for unit in units {
                let Some((object, asked)) = &self.objects[unit] else {
                    continue;
                };
                let entry = &mut state.units[unit];
                if std::mem::replace(&mut entry.was_asked, true) {
                    self.scheduler.refetched(object);
                }
                entry.at = At::Asked(None);
                of_chunk.push((unit, Arc::clone(object), asked.clone(), ReadKind::Points));
            }
            reads.push((Some(chunk as u64), of_chunk));
        }
        for (unit, ticket) in self.scheduler.submit(reads, &self.link) {
            *state.requests.entry(ticket.need()).or_default() += 1;
            state.units[unit].at = At::Asked(Some(ticket));
        }
    }

    /// Asks again for the units of `chunk` that were dropped.
    fn ask_again(&self, state: &mut State, chunk: usize, units: &[usize]) {
        let absent = |unit: &usize| {
            let unit = &state.units[*unit];
            matches!(unit.at, At::Absent) && unit.needs.contains(&chunk)
        };
        // Each once: the chunk after may name one more than once.
        let units: BTreeSet<usize> = units.iter().copied().filter(absent).collect();
        if !units.is_empty() {
            self.ask(state, vec![(chunk, units.into_iter().collect())]);
        }
    }

    /// A message of the scheduler: a unit is here, or cannot be read, and the
    /// chunks being read that need it are given it to look at.
    fn arrived(&self, state: &mut State, message: Message) {
        let Message::Read(unit, result, held) = message else {
            state.is_cancelled = true;
            return;
        };
        let held = self.scheduler.taken(&self.link.batch, held);
        let entry = &mut state.units[unit];
        if let At::Asked(Some(ticket)) = &entry.at {
            let ticket = Arc::clone(ticket);
            state.served(&ticket);
        }
        let entry = &mut state.units[unit];
        if entry.needs.is_empty() {
            entry.at = At::Absent;
            return;
        }
        entry.at = match result {
            Ok(bytes) => At::Here(Arc::new(bytes), held),
            Err(error) => At::Failed(error),
        };
        for chunk in &entry.needs {
            if let Some(open) = state.open.get_mut(chunk) {
                open.ready.push_back(unit);
            }
        }
    }

    /// Takes what has arrived, unless another thread receives.
    fn receive(&self, state: &mut State) {
        if state.is_receiving {
            return;
        }
        let receiver = self.receiver.lock();
        let receiver = receiver.unwrap_or_else(PoisonError::into_inner);
        let mut is_changed = false;
        while let Ok(message) = receiver.try_recv() {
            self.arrived(state, message);
            is_changed = true;
        }
        if is_changed {
            self.changed.notify_all();
        }
    }

    /// Starts to read `chunk`, which needs `units`, those read here alone. Of what
    /// was dropped `now` is asked for again, and `next` for the chunk after it.
    pub(crate) fn open(
        self: &Arc<Self>,
        chunk: usize,
        units: BTreeSet<usize>,
        now: Vec<usize>,
        next: Vec<usize>,
    ) -> OpenChunk {
        let mut state = self.lock();
        self.ask_again(&mut state, chunk, &now);
        self.ask_again(&mut state, chunk + 1, &next);
        let is_here = |unit: &usize| matches!(state.units[*unit].at, At::Here(..) | At::Failed(_));
        let ready = units.iter().copied().filter(is_here).collect();
        let open = Open {
            waiting: units,
            ready,
        };
        state.open.insert(chunk, open);
        drop(state);
        OpenChunk {
            store: Arc::clone(self),
            chunk,
        }
    }

    /// Chunks that will not be read, or not to their end, no longer need these
    /// units: what nobody else needs is let go of, and not asked for.
    pub(crate) fn skip(&self, needs: impl IntoIterator<Item = (usize, usize)>) {
        let mut state = self.lock();
        let mut withdrawn = Vec::new();
        for (chunk, unit) in needs {
            if self.reads(unit) {
                state.unneed(chunk, unit);
                state.settle(unit, &mut withdrawn);
            }
        }
        if !withdrawn.is_empty() {
            self.scheduler.withdraw(&withdrawn);
        }
    }

    /// Gives `chunk` a unit that is here for it.
    fn give(self: &Arc<Self>, state: &mut State, chunk: usize) -> Option<Given> {
        loop {
            let unit = state.open.get_mut(&chunk)?.ready.pop_front()?;
            if let Some(given) = self.give_unit(state, chunk, unit) {
                return Some(given);
            }
        }
    }

    /// Gives `chunk` this unit, when it waits for it and it is here. One that was
    /// dropped is asked for again.
    fn give_unit(self: &Arc<Self>, state: &mut State, chunk: usize, unit: usize) -> Option<Given> {
        let open = state.open.get_mut(&chunk)?;
        if !open.waiting.contains(&unit) {
            return None;
        }
        match &state.units[unit].at {
            At::Absent => {
                self.ask_again(state, chunk, &[unit]);
                return None;
            }
            At::Asked(_) => return None,
            At::Here(..) | At::Failed(_) => {}
        }
        open.waiting.remove(&unit);
        state.unneed(chunk, unit);
        let entry = &mut state.units[unit];
        let is_last = entry.needs.is_empty() && entry.users == 0;
        let bytes = match &mut entry.at {
            At::Failed(error) => return Some((unit, Err(same_error(error)))),
            at if is_last => match std::mem::replace(at, At::Absent) {
                At::Here(bytes, Some(held)) => UnitBytes::in_use(bytes, held),
                At::Here(bytes, None) => {
                    let kept = LastUse {
                        bytes: bytes.len(),
                        store: Arc::clone(self),
                    };
                    UnitBytes::in_use(bytes, kept)
                }
                _ => return None,
            },
            At::Here(bytes, _) => {
                entry.users += 1;
                let store = Arc::clone(self);
                UnitBytes::in_use(Arc::clone(bytes), InUse { store, unit })
            }
            _ => return None,
        };
        Some((unit, Ok(bytes)))
    }
}

/// Nobody reads any more: what is on its way is given up.
impl Drop for Store {
    fn drop(&mut self) {
        self.scheduler.abandon(&self.link.batch, true);
    }
}

/// A unit being decoded that other chunks need, or decode too.
struct InUse {
    store: Arc<Store>,
    unit: usize,
}

/// Decoded: from the first time on it is kept, by the bound of this cache and
/// no longer by that of what waits to be decoded.
impl Drop for InUse {
    fn drop(&mut self) {
        let mut state = self.store.lock();
        let entry = &mut state.units[self.unit];
        entry.users -= 1;
        let mut held = None;
        if let At::Here(bytes, by) = &mut entry.at
            && by.is_some()
        {
            held = by.take();
            let bytes = bytes.len();
            state.kept.add(bytes);
        }
        state.settle(self.unit, &mut Vec::new());
        state.evict(self.store.most);
        drop(state);
        drop(held);
    }
}

/// A unit kept that its last chunk decodes.
struct LastUse {
    store: Arc<Store>,
    bytes: usize,
}

impl Drop for LastUse {
    fn drop(&mut self) {
        self.store.lock().kept.remove(self.bytes);
    }
}

type Given = (usize, Result<UnitBytes, Error>);

/// The remote units of a chunk being read.
pub(crate) struct OpenChunk {
    store: Arc<Store>,
    chunk: usize,
}

impl OpenChunk {
    /// A unit that is here, without waiting.
    pub(crate) fn try_next(&mut self) -> Option<Given> {
        let mut state = self.store.lock();
        self.store.receive(&mut state);
        self.store.give(&mut state, self.chunk)
    }

    /// The next unit to arrive, waited for; `None` when every one was given.
    pub(crate) fn next(&mut self) -> Option<Given> {
        self.wait(None)
    }

    /// This unit, waited for; `None` when the chunk does not wait for it.
    pub(crate) fn unit(&mut self, unit: usize) -> Option<Given> {
        self.wait(Some(unit))
    }

    /// The chunk does without a unit: whether it waited for it.
    pub(crate) fn give_up(&mut self, unit: usize) -> bool {
        let mut state = self.store.lock();
        let open = state.open.get_mut(&self.chunk);
        let is_one = open.is_some_and(|open| open.waiting.remove(&unit));
        drop(state);
        if is_one {
            self.store.skip([(self.chunk, unit)]);
        }
        is_one
    }

    fn wait(&mut self, unit: Option<usize>) -> Option<Given> {
        let store = &self.store;
        let mut state = store.lock();
        loop {
            store.receive(&mut state);
            let given = match unit {
                Some(unit) => store.give_unit(&mut state, self.chunk, unit),
                None => store.give(&mut state, self.chunk),
            };
            if given.is_some() {
                return given;
            }
            let waiting = &state.open.get(&self.chunk)?.waiting;
            let first = match unit {
                Some(unit) => *waiting.get(&unit)?,
                None => *waiting.first()?,
            };
            if state.is_cancelled {
                state.open.get_mut(&self.chunk)?.waiting.remove(&first);
                let (object, asked) = store.objects[first].as_ref()?;
                let schedulers = [&store.scheduler].into_iter();
                let error = cancelled_error(schedulers, object.url.clone(), asked.range());
                return Some((first, Err(error)));
            }
            match &state.units[first].at {
                At::Asked(Some(ticket)) => store.scheduler.hurry(ticket),
                // Dropped, and spared when the chunk began.
                At::Absent => {
                    store.ask_again(&mut state, self.chunk, &[first]);
                    continue;
                }
                _ => {}
            }
            if state.is_receiving {
                let changed = store.changed.wait(state);
                state = changed.unwrap_or_else(PoisonError::into_inner);
                continue;
            }
            state.is_receiving = true;
            drop(state);
            let message = {
                let receiver = store.receiver.lock();
                receiver.unwrap_or_else(PoisonError::into_inner).recv()
            };
            state = store.lock();
            state.is_receiving = false;
            // The store holds a sender: the channel is never closed.
            if let Ok(message) = message {
                store.arrived(&mut state, message);
            }
            store.changed.notify_all();
        }
    }
}

/// A chunk that was read, or gives up what it was not given.
impl Drop for OpenChunk {
    fn drop(&mut self) {
        let open = self.store.lock().open.remove(&self.chunk);
        let left = open.map(|open| open.waiting).unwrap_or_default();
        self.store
            .skip(left.into_iter().map(|unit| (self.chunk, unit)));
    }
}

/// What the tests look at.
#[cfg(test)]
impl Store {
    pub(crate) fn kept(&self) -> u64 {
        self.lock().kept.own
    }
}
