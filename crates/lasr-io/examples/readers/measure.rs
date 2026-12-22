//! The measurements of the readers for QR-1 and QR-2, as functions: the
//! program is in `main.rs`, and `tests/readers_harness.rs` runs them on small
//! fixtures.
//!
//! What is timed is `lasr_io::las`, the reader the engine will use, from
//! batches to columns: phase 0 timed the decoder alone, unpacking into columns
//! of its own (`spikes/src/bin/decode.rs`).

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use lasr_core::cloud::PointCloud;
use lasr_core::column::Values;
use lasr_io::las::{LasFile, Selected, Selection};
use lasr_io::{ByteSource, Error, LocalFile, Location, MemorySource};

/// What a timed run does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Opens the file, reads every batch from it and keeps the columns of all:
    /// what lasR's `nothing(read = TRUE)` does within `exec()`.
    Load,
    /// Reads the batches of a file already opened on its bytes in memory, and
    /// keeps the columns: what phase 0 timed of `laz` as its load.
    Memory,
    /// Opens the file, reads every batch and drops it: no more than one batch a
    /// thread is held, as with lasR's `nothing(stream = TRUE)`.
    Stream,
    /// Reads nothing, to show that the checks stop the program.
    Noop,
}

impl Mode {
    /// The mode of this name.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "load" => Self::Load,
            "memory" => Self::Memory,
            "stream" => Self::Stream,
            "noop" => Self::Noop,
            _ => return None,
        })
    }
}

/// The attributes a run reads: `all`, or `zc`, which a `max` raster with the
/// filter `Classification == 2` needs: X, Y and Z, and the classification.
pub fn selection(name: &str) -> Option<Selection> {
    match name {
        "all" => Some(Selection::all()),
        "zc" => Some(Selection::of(["Classification"])),
        _ => None,
    }
}

/// The ranges of records a file is read by, in file order. A batch of a LAZ
/// file is whole units, as many as it takes to hold `points` points, so that
/// no chunk is decoded twice; one of a LAS file is `points` records.
pub fn batches(file: &LasFile, points: u64) -> Result<Vec<Range<u64>>, Error> {
    let points = points.max(1);
    let count = file.point_count();
    let mut batches: Vec<Range<u64>> = Vec::new();
    match file.units()? {
        Some(units) => {
            for unit in units {
                match batches.last_mut() {
                    Some(last) if last.end - last.start < points => last.end = unit.records().end,
                    _ => batches.push(unit.records()),
                }
            }
        }
        None => {
            let mut start = 0;
            while start < count {
                let end = start.saturating_add(points).min(count);
                batches.push(start..end);
                start = end;
            }
        }
    }
    Ok(batches)
}

/// What a run read, checked after it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checksum {
    /// The points.
    pub points: u64,
    /// Per column, the sum over the points of its bits mixed with the number
    /// of the point: two files of the same points in the same order give the
    /// same, whatever the batches they were read by.
    pub columns: BTreeMap<String, u64>,
}

impl Checksum {
    /// Adds a batch whose first point is `first` in the file.
    fn add(&mut self, first: u64, cloud: &PointCloud) {
        self.points += cloud.len() as u64;
        let attributes = cloud.schema().attributes().iter();
        for (attribute, column) in attributes.zip(cloud.columns()) {
            let sum = self.columns.entry(attribute.name().to_owned());
            let sum = sum.or_default();
            macro_rules! bits {
                ($values:expr, $bits:expr) => {
                    for (i, v) in $values.iter().enumerate() {
                        *sum = sum.wrapping_add(mix(first + i as u64, $bits(*v)));
                    }
                };
            }
            match column.values() {
                Values::U8(v) => bits!(v, u64::from),
                Values::I8(v) => bits!(v, |x: i8| x as u64),
                Values::U16(v) => bits!(v, u64::from),
                Values::I16(v) => bits!(v, |x: i16| x as u64),
                Values::U32(v) => bits!(v, u64::from),
                Values::I32(v) => bits!(v, |x: i32| x as u64),
                Values::U64(v) => bits!(v, |x: u64| x),
                Values::I64(v) => bits!(v, |x: i64| x as u64),
                Values::F32(v) => bits!(v, |x: f32| u64::from(x.to_bits())),
                Values::F64(v) => bits!(v, f64::to_bits),
                Values::Bytes { width, data } => {
                    for (i, value) in data.chunks(usize::from(width.get())).enumerate() {
                        for (k, byte) in value.iter().enumerate() {
                            let value = (k as u64) << 8 | u64::from(*byte);
                            *sum = sum.wrapping_add(mix(first + i as u64, value));
                        }
                    }
                }
            }
        }
        if cloud.schema().flags().next().is_some() {
            let sum = self.columns.entry("flags".to_owned()).or_default();
            for (i, v) in cloud.flags().iter().enumerate() {
                *sum = sum.wrapping_add(mix(first + i as u64, u64::from(*v)));
            }
        }
    }

    fn merge(&mut self, other: &Self) {
        self.points += other.points;
        for (name, value) in &other.columns {
            let sum = self.columns.entry(name.clone()).or_default();
            *sum = sum.wrapping_add(*value);
        }
    }

    /// Whether what a run read is what the reference holds: its points, and
    /// the columns it read, `columns` of them at least.
    pub fn is_of(&self, reference: &Self, columns: usize) -> bool {
        self.points == reference.points
            && self.columns.len() >= columns
            && (self.columns.iter()).all(|(name, sum)| reference.columns.get(name) == Some(sum))
    }
}

/// The finaliser of SplitMix64 over a value and the number of its point.
fn mix(index: u64, value: u64) -> u64 {
    let mut z = value ^ index.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Runs `work` for each batch on `threads` threads, the calling one alone when
/// it is 1, each taking the next batch when it is free, and gives what each
/// thread made. The threads start within the call, and so within the time
/// measured.
fn on_threads<T: Send + Default>(
    threads: usize,
    batches: &[Range<u64>],
    work: impl Fn(&mut T, usize, Range<u64>) -> Result<(), Error> + Sync,
) -> Result<Vec<T>, Error> {
    let next = AtomicUsize::new(0);
    let worker = || {
        let mut made = T::default();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(batch) = batches.get(i) else {
                return Ok(made);
            };
            work(&mut made, i, batch.clone())?;
        }
    };
    if threads <= 1 {
        return Ok(vec![worker()?]);
    }
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads).map(|_| scope.spawn(worker)).collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("a reading thread panicked"))
            .collect()
    })
}

/// The time a run took.
#[derive(Clone, Copy, Debug)]
pub struct Times {
    /// Wall time, in seconds.
    pub wall: f64,
    /// CPU time of the process over all its threads, in steps of 0.01 s; 0
    /// where the system does not give it.
    pub cpu: f64,
    /// Wall time of freeing the columns kept, not in `wall`.
    pub free: f64,
}

/// A file to measure.
pub struct Subject {
    location: Location,
    /// The file opened on its bytes in memory, for [`Mode::Memory`].
    memory: Option<LasFile>,
}

impl Subject {
    /// The file at a path, whose bytes are read now when `in_memory`.
    pub fn new(path: &Path, in_memory: bool) -> Result<Self, Error> {
        let location = Location::Local(path.to_path_buf());
        let memory = if in_memory {
            let bytes = LocalFile::open(path)?.read_all()?;
            let source = MemorySource::new(location.clone(), bytes);
            Some(LasFile::open(Arc::new(source))?)
        } else {
            None
        };
        Ok(Self { location, memory })
    }

    fn open(&self) -> Result<LasFile, Error> {
        let Location::Local(path) = &self.location else {
            unreachable!("made from a path");
        };
        LasFile::open(Arc::new(LocalFile::open(path)?))
    }

    /// The checksum of every attribute of the file, read a batch at a time.
    pub fn reference(&self, threads: usize) -> Result<Checksum, Error> {
        let file = self.open()?;
        let selected = file.select(&Selection::all());
        let batches = batches(&file, 1 << 16)?;
        let sums = on_threads(threads, &batches, |sum: &mut Checksum, _, batch| {
            sum.add(batch.start, &file.read(batch, &selected)?);
            Ok(())
        })?;
        Ok(merged(&sums))
    }

    /// One run: the time it took, and the checksum of what it read. The points
    /// of a [`Mode::Stream`] run are counted and not summed, which would be
    /// timed: its checksum has no column.
    pub fn run(
        &self,
        mode: Mode,
        selection: &Selection,
        threads: usize,
        batch: u64,
    ) -> Result<(Times, Checksum), Error> {
        let cpu = cpu_seconds();
        let start = Instant::now();
        let opened;
        let file = match mode {
            Mode::Memory => self.memory.as_ref().expect("the bytes were not read"),
            _ => {
                opened = self.open()?;
                &opened
            }
        };
        let selected: Selected = file.select(selection);
        let batches = batches(file, batch)?;
        if mode == Mode::Noop {
            return Ok((ended(start, cpu), Checksum::default()));
        }
        if mode == Mode::Stream {
            let counts = on_threads(threads, &batches, |count: &mut u64, _, batch| {
                *count += std::hint::black_box(file.read(batch, &selected)?).len() as u64;
                Ok(())
            })?;
            let times = ended(start, cpu);
            let checksum = Checksum {
                points: counts.iter().sum(),
                columns: BTreeMap::new(),
            };
            return Ok((times, checksum));
        }
        let kept = on_threads(
            threads,
            &batches,
            |clouds: &mut Vec<(u64, PointCloud)>, _, batch| {
                clouds.push((batch.start, file.read(batch, &selected)?));
                Ok(())
            },
        )?;
        let mut times = ended(start, cpu);
        let sums: Vec<Checksum> = std::thread::scope(|scope| {
            let handles: Vec<_> = kept
                .iter()
                .map(|clouds| {
                    scope.spawn(move || {
                        let mut sum = Checksum::default();
                        for (first, cloud) in clouds {
                            sum.add(*first, cloud);
                        }
                        sum
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("a checking thread panicked"))
                .collect()
        });
        let start = Instant::now();
        drop(kept);
        times.free = start.elapsed().as_secs_f64();
        Ok((times, merged(&sums)))
    }
}

fn merged(sums: &[Checksum]) -> Checksum {
    let mut all = Checksum::default();
    for sum in sums {
        all.merge(sum);
    }
    all
}

fn ended(start: Instant, cpu: f64) -> Times {
    Times {
        wall: start.elapsed().as_secs_f64(),
        cpu: cpu_seconds() - cpu,
        free: 0.0,
    }
}

/// The CPU time of the process so far, user and system, the threads that
/// ended included: fields 14 and 15 of `/proc/self/stat`, in ticks of 0.01 s
/// on Linux; 0 elsewhere.
fn cpu_seconds() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    // The name of the program, in parentheses, may hold spaces.
    let after = stat.rsplit(')').next().unwrap_or_default();
    let ticks: u64 = (after.split_whitespace().skip(11).take(2))
        .filter_map(|field| field.parse::<u64>().ok())
        .sum();
    ticks as f64 / 100.0
}

/// The median of some values, the mean of the two in the middle when their
/// number is even.
pub fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    match sorted.len() {
        0 => f64::NAN,
        n if n % 2 == 1 => sorted[n / 2],
        n => (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0,
    }
}
