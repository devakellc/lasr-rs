//! The fall of the cloth (`Cloth::timeStep`, `Cloth::terrCollision`).
//!
//! lasR draws the particles together one after the other, row by row, each with
//! its neighbours in the order of [`NEIGHBOURS`]. A particle reads and moves
//! those up to 2 rows and columns away, so two particles have one in common only
//! when they are at most 4 rows and 4 columns apart, and any order gives the same
//! result in which the first of two such particles stays the first. (One row
//! apart they are at most 3 columns apart, for the neighbours at 2 lie in every
//! second row and column only.) A row may therefore work on column x when the
//! row before it has passed column x + 4, and by that the rows before that one
//! theirs.
//!
//! This is used twice. One thread works on [`LANES`] rows at a time, 4 columns
//! apart, whose particles have nothing in common, so that a processor computes
//! them side by side; one after the other each addition waits for the one before.
//! And the threads take such bands of rows in turn, each staying behind the
//! thread of the band before.

use std::ops::Range;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};

use rayon::prelude::*;

use super::{Cloth, Error, Hanging, Job, NEIGHBOURS, WORK, filled};

/// [`WORK`] for threads that work in bands. The tests take less, so that small
/// clouds use them.
const LEAST: usize = if cfg!(test) { 1 << 6 } else { WORK };
/// The rows of a band, which are worked on at a time, 4 at least.
const LANES: usize = 8;
/// Those and the rows of their neighbours.
const ROWS: usize = LANES + 4;
/// How many columns a row stays behind the row before it.
const LAG: usize = 4;
/// How many slanted columns the neighbours are away, 2 columns and 2 rows.
const REACH: usize = 2 + 2 * LAG;
/// How many steps a thread goes before it looks at the band before again,
/// [`REACH`] at least.
const STRIDE: usize = 64;
/// How often a thread looks at the band before until it sleeps. The tests take less, so
/// that threads sleep in them.
const SPINS: usize = if cfg!(test) { 1 } else { 2000 };
/// How many strides the band before is to be ahead by when a thread that slept goes on.
const AHEAD: usize = 8;
/// How many strides a thread goes before it asks whether to stop, less than a
/// millisecond.
const STRIDES: usize = 64;

/// What is kept of the movement from step to step, `1 - DAMPING`.
const KEPT: f64 = 1.0 - 0.01;
const GRAVITY: f64 = 0.2;
/// The cloth is still when nothing moves farther, though something does.
const STILL: f64 = 0.005;

/// The share of their distance by which two particles that move are each drawn to
/// the other, for the rigidnesses from 0 to 14 (`doubleMove1`).
const BOTH: [f64; 15] = [
    0.0, 0.3, 0.42, 0.468, 0.4872, 0.4949, 0.498, 0.4992, 0.4997, 0.4999, 0.4999, 0.5, 0.5, 0.5,
    0.5,
];
/// The same for one beside one that lies (`singleMove1`).
const ONE: [f64; 15] = [
    0.0, 0.3, 0.51, 0.657, 0.7599, 0.83193, 0.88235, 0.91765, 0.94235, 0.95965, 0.97175, 0.98023,
    0.98616, 0.99031, 0.99322,
];

/// The share of the speed of a free fall above which a particle still falls. Beside
/// particles that lie it slows down within a few steps, and then sags.
const FALLS: f64 = 0.5;

/// The cloth when it is still or its steps are used up.
pub(super) struct Fallen {
    /// Its heights.
    pub(super) positions: Vec<f64>,
    /// Which particles do not lie on the ground.
    pub(super) movable: Vec<bool>,
    /// Why it did not arrive.
    pub(super) hanging: Option<Hanging>,
}

/// Lets the cloth fall.
pub(super) fn run(ground: &[f64], cloth: &Cloth, job: &Job<'_>) -> Result<Fallen, Error> {
    let parameters = job.parameters;
    let time = f64::from(parameters.time_step);
    let time = time * time;
    let fall = -GRAVITY * time * time;
    let rigidness = parameters.rigidness as usize;
    let mut fabric = Fabric {
        positions: filled(cloth, job, || AtomicU64::new(cloth.start.to_bits()))?,
        movable: filled(cloth, job, || true)?,
        both: *BOTH.get(rigidness).unwrap_or(&0.5),
        one: *ONE.get(rigidness).unwrap_or(&1.0),
        columns: cloth.columns,
        rows: cloth.rows,
        threads: job.threads,
    };
    let mut last = filled(cloth, job, || cloth.start)?;

    let mut still = 0;
    // Whether it ever went as far as counts: the first step goes as far as a particle
    // falls by itself, wherever the ground is, and may already be the last.
    let mut went = parameters.iterations == 0;
    // What a particle that nothing holds goes in a step, and the farthest of all.
    let (mut free, mut farthest) = (0.0, 0.0);
    for _ in 0..parameters.iterations {
        fabric.fall(&mut last, fall, job);
        fabric.draw(job);
        let (movement, landed) = fabric.land(&last, ground, job);
        job.check()?;
        free = free * KEPT - fall;
        farthest = movement;
        went |= movement >= STILL;
        if movement != 0.0 && movement < STILL {
            break;
        }
        // Without any movement lasR goes on. But the second such step in a row
        // starts and ends with the same cloth, and so would all that follow.
        still = if movement == 0.0 && !landed {
            still + 1
        } else {
            0
        };
        if still == 2 {
            break;
        }
    }
    let falls = |movement: f64| movement > free * FALLS;
    // Those that met the ground in the last step count above, and not here.
    let falling = Some(farthest).filter(|&farthest| falls(farthest));
    let falling = falling.map(|_| fabric.movement(&last, job));
    let falling = falling.filter(|&movement| falls(movement));
    let hanging = match went {
        true => falling.map(Hanging::Falling),
        false => Some(Hanging::StepTooShort),
    };
    drop(last);
    let positions = fabric.positions.into_iter();
    let positions = positions.map(|p| f64::from_bits(p.into_inner())).collect();
    Ok(Fallen {
        positions,
        movable: fabric.movable,
        hanging,
    })
}

struct Fabric {
    /// The heights of the particles, upside down, as the bits of `f64`: threads
    /// that work on different columns share rows.
    positions: Vec<AtomicU64>,
    movable: Vec<bool>,
    both: f64,
    one: f64,
    columns: usize,
    rows: usize,
    /// The most threads that work on it.
    threads: usize,
}

impl Fabric {
    /// Moves every particle on, as it moved in the last step, and down.
    fn fall(&mut self, last: &mut [f64], fall: f64, job: &Job<'_>) {
        let least = job.blocks(last.len());
        self.positions
            .par_chunks_mut(WORK)
            .with_min_len(least)
            .zip(last.par_chunks_mut(WORK))
            .zip(self.movable.par_chunks(WORK))
            .for_each(|((positions, last), movable)| {
                if job.asks() {
                    return;
                }
                for ((position, last), &movable) in positions.iter_mut().zip(last).zip(movable) {
                    let position = position.get_mut();
                    let now = f64::from_bits(*position);
                    let next = now + (now - *last) * KEPT + fall;
                    *position = if movable { next } else { now }.to_bits();
                    *last = if movable { now } else { *last };
                }
            });
    }

    /// The largest movement of a particle, and whether one met the ground, on
    /// which it then stays.
    fn land(&mut self, last: &[f64], ground: &[f64], job: &Job<'_>) -> (f64, bool) {
        let least = job.blocks(last.len());
        self.positions
            .par_chunks_mut(WORK)
            .with_min_len(least)
            .zip(self.movable.par_chunks_mut(WORK))
            .zip(last.par_chunks(WORK).zip(ground.par_chunks(WORK)))
            .map(|((positions, movable), (last, ground))| {
                let (mut largest, mut landed) = (0.0, false);
                if job.asks() {
                    return (largest, landed);
                }
                for (((position, movable), &last), &ground) in
                    positions.iter_mut().zip(movable).zip(last).zip(ground)
                {
                    if !*movable {
                        continue;
                    }
                    let position = position.get_mut();
                    let now = f64::from_bits(*position);
                    let movement = (last - now).abs();
                    if movement > largest {
                        largest = movement;
                    }
                    if now < ground {
                        *position = (now + (ground - now)).to_bits();
                        *movable = false;
                        landed = true;
                    }
                }
                (largest, landed)
            })
            .reduce(
                || (0.0, false),
                |a, b| (if b.0 > a.0 { b.0 } else { a.0 }, a.1 || b.1),
            )
    }

    /// The farthest that one of the particles that do not lie went in the last step.
    fn movement(&mut self, last: &[f64], job: &Job<'_>) -> f64 {
        let least = job.blocks(last.len());
        self.positions
            .par_chunks_mut(WORK)
            .with_min_len(least)
            .zip(self.movable.par_chunks(WORK))
            .zip(last.par_chunks(WORK))
            .map(|((positions, movable), last)| {
                let of = positions.iter_mut().zip(movable).zip(last);
                of.filter(|((_, movable), _)| **movable)
                    .map(|((position, _), &last)| {
                        (last - f64::from_bits(*position.get_mut())).abs()
                    })
                    .fold(0.0, f64::max)
            })
            .reduce(|| 0.0, f64::max)
    }

    /// Draws every particle and its neighbours together, with the result of one
    /// thread that goes row by row. When it is to stop, the threads leave their
    /// bands, which counts as having gone through them, so that none waits.
    fn draw(&self, job: &Job<'_>) {
        let bands = self.rows.div_ceil(LANES);
        let threads = self.workers();
        // A band is taken by a thread that works on it at once, and waits for the
        // band before alone, which was taken before: nobody waits for a task that
        // has not started.
        let taken = AtomicUsize::new(0);
        let done: Vec<Progress> = (0..bands).map(|_| Progress::new()).collect();
        let work = || {
            let mut strip = Strip::new();
            loop {
                let index = taken.fetch_add(1, Ordering::Relaxed);
                if index >= bands {
                    break;
                }
                let _all = All(&done[index]);
                let mut band = Band::new(index);
                let mut strides = 0;
                while let Some(needed) = self.needed(&band) {
                    if index > 0 {
                        done[index - 1].wait(needed);
                    }
                    if job.is_stopped() || strides % STRIDES == 0 && job.asks() {
                        return;
                    }
                    strides += 1;
                    let finished = self.advance(&mut band, &mut strip);
                    done[index].reach(finished);
                }
            }
        };
        if threads < 2 {
            work();
        } else {
            rayon::scope(|scope| (0..threads).for_each(|_| scope.spawn(|_| work())));
        }
    }

    /// How many threads work on bands, 1 when less than 2.
    fn workers(&self) -> usize {
        // More would only wait for each other.
        let useful = self.steps().div_ceil(LANES * LAG + REACH + STRIDE);
        rayon::current_num_threads()
            .min(self.threads)
            .min(useful)
            .min(self.positions.len() / LEAST)
    }

    /// The steps of a band: in step t its row l is at column t - l * LAG.
    fn steps(&self) -> usize {
        self.columns + (LANES - 1) * LAG
    }

    /// How many slanted columns the band before must have finished with before
    /// this band goes on; `None` at its end.
    fn needed(&self, band: &Band) -> Option<usize> {
        let steps = self.steps();
        // The steps to come reach the columns before `to + REACH`, and column s
        // of this band is s + LANES * LAG of the band before.
        let to = (band.from + STRIDE).min(steps);
        (band.from < steps).then_some(to + REACH + LANES * LAG)
    }

    /// The next steps of a band, [`STRIDE`] at most. Gives how many slanted
    /// columns, from the first of the cloth on, the band has finished with.
    // Apart from its only caller the stage takes a tenth longer.
    #[inline(always)]
    fn advance(&self, band: &mut Band, strip: &mut Strip) -> usize {
        let steps = self.steps();
        let &mut Band { first, from, held } = band;
        let to = (from + STRIDE).min(steps);
        // The slanted column s of the cloth is column s + REACH - from of the
        // strip, which holds those that the steps reach.
        let width = to - from + 2 * REACH;
        self.exchange(strip, first, from, held..width, true);
        let whole = first >= 2
            && first + LANES + 2 <= self.rows
            && from >= (LANES - 1) * LAG + 2
            && to + 2 <= self.columns;
        let columns = REACH..REACH + to - from;
        match (whole, self.both == self.one) {
            (true, true) => columns.for_each(|c| self.step::<false, true>(strip, c)),
            (true, false) => columns.for_each(|c| self.step::<false, false>(strip, c)),
            (false, _) => columns.for_each(|c| self.step::<true, false>(strip, c)),
        }
        // The steps after these reach no farther back than REACH.
        let finished = if to == steps { width } else { to - from };
        self.exchange(strip, first, from, 0..finished, false);
        strip.heights.copy_within(finished..width, 0);
        strip.moves.copy_within(finished..width, 0);
        strip.there.copy_within(finished..width, 0);
        (band.from, band.held) = (to, width - finished);
        if to == steps { usize::MAX } else { to - REACH }
    }

    /// Copies slanted columns from the cloth into the strip, or their heights
    /// back.
    fn exchange(
        &self,
        strip: &mut Strip,
        first: usize,
        from: usize,
        columns: Range<usize>,
        load: bool,
    ) {
        if load {
            strip.heights[columns.clone()].fill([0.0; ROWS]);
            strip.moves[columns.clone()].fill([0; ROWS]);
            strip.there[columns.clone()].fill([0; ROWS]);
        }
        for lane in 0..ROWS {
            let Some(row) = (first + lane).checked_sub(2).filter(|&r| r < self.rows) else {
                continue;
            };
            // Column c of the strip is column c + ahead - behind of the cloth.
            let ahead = from + 2 * LAG;
            let behind = REACH + lane * LAG;
            let start = columns.start.max(behind.saturating_sub(ahead));
            let end = columns
                .end
                .min((self.columns + behind).saturating_sub(ahead));
            if start >= end {
                continue;
            }
            let cells = row * self.columns + start + ahead - behind;
            let cells = cells..cells + end - start;
            let heights = strip.heights[start..end].iter_mut().map(|c| &mut c[lane]);
            let cloth = &self.positions[cells.clone()];
            if load {
                for (height, position) in heights.zip(cloth) {
                    *height = f64::from_bits(position.load(Ordering::Relaxed));
                }
                let moves = strip.moves[start..end].iter_mut().map(|c| &mut c[lane]);
                for (moves, &movable) in moves.zip(&self.movable[cells]) {
                    *moves = u64::from(movable).wrapping_neg();
                }
                let there = strip.there[start..end].iter_mut().map(|c| &mut c[lane]);
                there.for_each(|there| *there = u64::MAX);
            } else {
                for (height, position) in heights.zip(cloth) {
                    position.store(height.to_bits(), Ordering::Relaxed);
                }
            }
        }
    }

    /// Draws one particle of each row of a band and its neighbours together
    /// (`Particle::satisfyConstraintSelf`): those of a slanted column, which have
    /// no neighbour in common. With `EDGE` some may be missing; `SAME` says that
    /// the two shares are.
    ///
    /// The lanes of the neighbours are copied and written back, and each result has a loop
    /// of its own, so that the compiler works on the lanes side by side wherever it puts
    /// this. When one loop did all that on the strip itself, that hung on how the crate was
    /// cut into codegen units: after it had grown elsewhere, the same source subtracted by
    /// 40 instructions for one number and 4 for two, where it had been 24 for two and none
    /// for one, and the stage took a third longer. No test shows that:
    /// `tools/bench/stages.py pairs` compares two builds.
    #[inline(always)]
    fn step<const EDGE: bool, const SAME: bool>(&self, strip: &mut Strip, column: usize) {
        let (both, one) = (self.both.to_bits(), self.one.to_bits());
        let mut heights = *lanes(&strip.heights[column], 2);
        let moves = *lanes(&strip.moves[column], 2);
        let there = *lanes(&strip.there[column], 2);
        for (dx, dy) in NEIGHBOURS {
            let column = column.wrapping_add_signed(dx + dy * LAG as isize);
            let row = 2usize.wrapping_add_signed(dy);
            let others_move = *lanes(&strip.moves[column], row);
            let others_there = *lanes(&strip.there[column], row);
            let mut others = *lanes(&strip.heights[column], row);
            let pull: [u64; LANES] = std::array::from_fn(|lane| {
                let two = moves[lane] & others_move[lane];
                let share = if SAME { one } else { both & two | one & !two };
                ((others[lane] - heights[lane]) * f64::from_bits(share)).to_bits()
            });
            for lane in 0..LANES {
                let mine = moves[lane] & if EDGE { others_there[lane] } else { u64::MAX };
                heights[lane] += f64::from_bits(pull[lane] & mine);
            }
            for lane in 0..LANES {
                let other = others_move[lane] & if EDGE { there[lane] } else { u64::MAX };
                others[lane] -= f64::from_bits(pull[lane] & other);
            }
            strip.heights[column][row..row + LANES].copy_from_slice(&others);
        }
        strip.heights[column][2..2 + LANES].copy_from_slice(&heights);
    }
}

/// The values of the rows of a band, `row` rows from the first of the strip.
#[inline(always)]
fn lanes<T>(column: &[T; ROWS], row: usize) -> &[T; LANES] {
    column[row..row + LANES].try_into().expect("as many")
}

/// How far the work on a band is, for the thread of the band behind it.
struct Progress {
    /// The slanted columns that it has finished with.
    done: AtomicUsize,
    /// How many the thread behind it sleeps for, `usize::MAX` when it does not.
    wanted: AtomicUsize,
    lock: Mutex<()>,
    woken: Condvar,
}

impl Progress {
    fn new() -> Self {
        Self {
            done: AtomicUsize::new(0),
            wanted: AtomicUsize::new(usize::MAX),
            lock: Mutex::new(()),
            woken: Condvar::new(),
        }
    }

    /// The work got so far: who waits for it sees what it wrote.
    fn reach(&self, done: usize) {
        // This and the sleeper's two are in one order: it sees what is done, or it is
        // seen here.
        self.done.store(done, Ordering::SeqCst);
        if done >= self.wanted.load(Ordering::SeqCst) {
            // It holds the lock until it sleeps, so that no call is lost.
            drop(self.lock.lock().unwrap_or_else(PoisonError::into_inner));
            self.woken.notify_one();
        }
    }

    /// Waits until the thread of this band has got to `needed`, and sees what it wrote.
    fn wait(&self, needed: usize) {
        // Some 50 µs, the time of several strides: mostly the band is as far by then.
        for _ in 0..SPINS {
            if self.done.load(Ordering::Acquire) >= needed {
                return;
            }
            std::hint::spin_loop();
        }
        // Its thread is away, for milliseconds on a busy machine, and all behind it wait
        // too: they leave the processors to others, it among them. Once awake a thread
        // is to find work for a while.
        let wanted = needed.saturating_add(AHEAD * STRIDE).min(usize::MAX - 1);
        let mut held = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.wanted.store(wanted, Ordering::SeqCst);
        while self.done.load(Ordering::SeqCst) < wanted {
            let woken = self.woken.wait(held);
            held = woken.unwrap_or_else(PoisonError::into_inner);
        }
        self.wanted.store(usize::MAX, Ordering::SeqCst);
    }
}

/// Says that a band is through when it is dropped, also by a panic, after which
/// the threads behind it must not wait for ever.
struct All<'a>(&'a Progress);

impl Drop for All<'_> {
    fn drop(&mut self) {
        self.0.reach(usize::MAX);
    }
}

/// [`LANES`] rows, and how far the work on them is.
struct Band {
    /// The first row.
    first: usize,
    /// The next step.
    from: usize,
    /// The columns of the strip that are loaded.
    held: usize,
}

impl Band {
    fn new(index: usize) -> Self {
        Self {
            first: index * LANES,
            from: 0,
            held: 0,
        }
    }
}

/// A piece of a band with the 2 rows before and after it, in slanted columns, in
/// which each row is [`LAG`] columns behind the row before: the particles that a
/// step works on lie side by side, and so do their neighbours of one kind.
struct Strip {
    heights: Vec<[f64; ROWS]>,
    /// All bits for a particle that moves, for one that is there, or none.
    moves: Vec<[u64; ROWS]>,
    there: Vec<[u64; ROWS]>,
}

impl Strip {
    fn new() -> Self {
        let columns = STRIDE + 2 * REACH;
        Self {
            heights: vec![[0.0; ROWS]; columns],
            moves: vec![[0; ROWS]; columns],
            there: vec![[0; ROWS]; columns],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::csf::Parameters;
    use std::num::NonZeroUsize;

    /// A band that panics frees those that wait for it, and the panic comes to the
    /// caller, who would wait for ever otherwise.
    #[test]
    fn a_panic_in_a_band_ends_the_work() {
        let (columns, rows) = (400, 200);
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let fabric = Fabric {
                positions: (0..columns * rows).map(|_| AtomicU64::new(0)).collect(),
                // The bands from the fifth on find that rows are missing.
                movable: vec![true; columns * 40],
                both: 0.3,
                one: 0.3,
                columns,
                rows,
                threads: usize::MAX,
            };
            let pool = rayon::ThreadPoolBuilder::new().num_threads(4);
            let pool = pool.build().unwrap();
            for _ in 0..10 {
                let parameters = Parameters::default();
                let job = Job::new(&parameters, NonZeroUsize::MAX, &|| false);
                let draw = || pool.install(|| fabric.draw(&job));
                let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(draw));
                sender.send(caught.is_err()).unwrap();
            }
        });
        for _ in 0..10 {
            let limit = std::time::Duration::from_secs(60);
            assert!(receiver.recv_timeout(limit).expect("the threads wait"));
        }
    }

    /// A thread that sleeps goes on when the band before is [`AHEAD`], also at its end, and
    /// says each time that it sleeps no more.
    #[test]
    fn a_thread_that_sleeps_is_woken() {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let progress = Progress::new();
            let asleep = || loop {
                match progress.wanted.load(Ordering::SeqCst) {
                    usize::MAX => std::thread::yield_now(),
                    wanted => break wanted,
                }
            };
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    for needed in (0..200).map(|i| 1 + i * 10 * AHEAD * STRIDE) {
                        progress.wait(needed);
                        sender.send(needed).unwrap();
                    }
                });
                for _ in 0..100 {
                    let wanted = asleep();
                    // Too few, and then enough.
                    progress.reach(wanted - 1);
                    std::thread::yield_now();
                    assert_eq!(asleep(), wanted);
                    progress.reach(wanted);
                    while progress.wanted.load(Ordering::SeqCst) == wanted {
                        std::thread::yield_now();
                    }
                }
                asleep();
                drop(All(&progress));
            });
        });
        for i in 0..200 {
            let limit = std::time::Duration::from_secs(60);
            let needed = receiver.recv_timeout(limit).expect("the thread sleeps");
            assert_eq!(needed, 1 + i * 10 * AHEAD * STRIDE);
        }
    }

    /// A thread that is woken before the band is ready sleeps on: it would draw on heights
    /// that are not there yet.
    #[test]
    fn a_thread_that_is_woken_too_early_sleeps_on() {
        let (progress, returned) = (Progress::new(), AtomicUsize::new(0));
        let early = std::thread::scope(|scope| {
            scope.spawn(|| {
                progress.wait(1);
                returned.store(1, Ordering::SeqCst);
            });
            while progress.wanted.load(Ordering::SeqCst) == usize::MAX
                && returned.load(Ordering::SeqCst) == 0
            {
                std::thread::yield_now();
            }
            for _ in 0..50 {
                drop(progress.lock.lock().unwrap());
                progress.woken.notify_one();
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let early = returned.load(Ordering::SeqCst);
            // Before the assertion, which must not leave the thread asleep.
            progress.reach(usize::MAX);
            early
        });
        assert_eq!(early, 0, "it went on before the band was ready");
    }

    /// A band can end at any moment while the thread behind it falls asleep: no call is
    /// lost, and the last one, for `usize::MAX`, is always made. A run that passes proves
    /// little: a signal before the count is stored was caught in 20 of 20 runs, one that
    /// does not take the lock in 12 of 20.
    #[test]
    fn a_thread_that_falls_asleep_is_woken() {
        const ROUNDS: usize = 50_000;
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let all: Vec<Progress> = (0..ROUNDS).map(|_| Progress::new()).collect();
            let begun = AtomicUsize::new(0);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    for (round, progress) in all.iter().enumerate() {
                        begun.store(round + 1, Ordering::SeqCst);
                        progress.wait(1);
                    }
                });
                for (round, progress) in all.iter().enumerate() {
                    let mut tries = 0;
                    while begun.load(Ordering::SeqCst) <= round {
                        tries += 1;
                        match tries % 1000 {
                            0 => std::thread::yield_now(),
                            _ => std::hint::spin_loop(),
                        }
                    }
                    // Some nanoseconds later each time.
                    (0..round % 100).for_each(|n| _ = std::hint::black_box(n));
                    progress.reach(usize::MAX);
                }
            });
            sender.send(()).unwrap();
        });
        let limit = std::time::Duration::from_secs(60);
        receiver.recv_timeout(limit).expect("a thread sleeps");
    }

    /// D322: a cloth that would take all threads of the pool takes no more than it may.
    #[test]
    fn a_cloth_takes_no_more_threads_than_it_may() {
        let (columns, rows) = (4000, 8);
        let mut fabric = Fabric {
            positions: (0..columns * rows).map(|_| AtomicU64::new(0)).collect(),
            movable: vec![true; columns * rows],
            both: 0.3,
            one: 0.3,
            columns,
            rows,
            threads: usize::MAX,
        };
        let pool = rayon::ThreadPoolBuilder::new().num_threads(4);
        let pool = pool.build().unwrap();
        for (most, taken) in [(usize::MAX, 4), (3, 3), (1, 1)] {
            fabric.threads = most;
            assert_eq!(pool.install(|| fabric.workers()), taken);
        }
        let parameters = Parameters::default();
        for (values, most, blocks) in [
            (10 * WORK, 1, 10),
            (10 * WORK, 3, 4),
            (10 * WORK, 10, 1),
            (10 * WORK, usize::MAX, 1),
            (0, 1, 1),
        ] {
            let most = NonZeroUsize::new(most).unwrap();
            let job = Job::new(&parameters, most, &|| false);
            assert_eq!(job.blocks(values), blocks);
        }
    }

    /// Threads work on bands at the same time, by chance: here every band goes on
    /// as soon as it may, the last ones first.
    #[test]
    fn a_band_that_goes_on_as_soon_as_it_may_changes_nothing() {
        for (columns, rows) in [(4, 40), (63, 24), (400, 47)] {
            let fabric = || {
                let height = |i: usize| (i * 2_654_435_761 % 1000) as f64 / 1000.0;
                Fabric {
                    positions: (0..columns * rows)
                        .map(|i| AtomicU64::new(height(i).to_bits()))
                        .collect(),
                    movable: (0..columns * rows).map(|i| i % 11 != 3).collect(),
                    both: 0.3,
                    one: 0.3,
                    columns,
                    rows,
                    threads: usize::MAX,
                }
            };
            let bits = |fabric: Fabric| -> Vec<u64> {
                let positions = fabric.positions.into_iter();
                positions.map(AtomicU64::into_inner).collect()
            };
            let (one, eager) = (fabric(), fabric());
            let parameters = Parameters::default();
            let job = Job::new(&parameters, NonZeroUsize::MAX, &|| false);
            let one_pool = rayon::ThreadPoolBuilder::new().num_threads(1);
            one_pool.build().unwrap().install(|| one.draw(&job));

            let bands = rows.div_ceil(LANES);
            let mut work: Vec<_> = (0..bands)
                .map(|i| (Band::new(i), Strip::new(), 0))
                .collect();
            let mut together = 0;
            loop {
                let may = |i: usize| {
                    let needed = eager.needed(&work[i].0);
                    needed.is_some_and(|needed| i == 0 || work[i - 1].2 >= needed)
                };
                let Some(next) = (0..bands).rev().find(|&i| may(i)) else {
                    break;
                };
                let (band, strip, done) = &mut work[next];
                *done = eager.advance(band, strip);
                let open = |(band, ..): &(Band, Strip, usize)| {
                    band.from > 0 && eager.needed(band).is_some()
                };
                together = together.max(work.iter().filter(|w| open(w)).count());
            }
            assert!(work.iter().all(|(_, _, done)| *done == usize::MAX));
            assert!(columns < 400 || together > 2, "{together} bands at a time");
            assert!(bits(one) == bits(eager), "{columns} by {rows}");
        }
    }
}
