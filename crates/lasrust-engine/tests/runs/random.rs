//! Runs made at random: the points of each chunk are those of the whole files, in
//! their order, in both modes, for any number of threads and any windows.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use lasrust_engine::reads::{Mode, WindowLimits};
use lasrust_engine::run::{Beside, RunSettings};
use serde_json::{Value, json};

use super::bytes;
use super::engine::{Input, keep_in, pipeline, pool, rows};
use super::made::{Cube, Directory, KINDS, Kind, directory, extended, index, las, write_in_chunks};
use super::whole;

/// Numbers at random, the same for a seed.
pub struct Rng(pub u64);

impl Rng {
    pub fn of(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 11) % n
    }

    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn one<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len() as u64) as usize]
    }
}

/// A LAS file of points at places, each with values of its own, in a scale and
/// offset, declaring a box.
pub fn las_of(
    points: &[[f64; 2]],
    scale: [f64; 2],
    offset: [f64; 2],
    declared: [f64; 4],
) -> Vec<u8> {
    let data = bytes("tests/data/synthetic/edges/scales/fine.las");
    let mut out = data[..227].to_vec();
    for axis in 0..2 {
        out[131 + 8 * axis..][..8].copy_from_slice(&scale[axis].to_le_bytes());
        out[155 + 8 * axis..][..8].copy_from_slice(&offset[axis].to_le_bytes());
    }
    for (i, point) in points.iter().enumerate() {
        let mut record = data[227..227 + 28].to_vec();
        for axis in 0..2 {
            let stored = ((point[axis] - offset[axis]) / scale[axis]).round() as i32;
            record[4 * axis..][..4].copy_from_slice(&stored.to_le_bytes());
        }
        record[8..12].copy_from_slice(&(i as i32).to_le_bytes());
        record[12..14].copy_from_slice(&((i % 1000) as u16 * 7 % 100).to_le_bytes());
        record[15] = (i % 5) as u8;
        record[18..20].copy_from_slice(&(i as u16).to_le_bytes());
        record[20..28].copy_from_slice(&(i as f64 * 0.5).to_le_bytes());
        out.extend(record);
    }
    let count = points.len() as u32;
    out[107..111].copy_from_slice(&count.to_le_bytes());
    out[111..115].copy_from_slice(&count.to_le_bytes());
    let [xmin, ymin, xmax, ymax] = declared;
    for (at, value) in [(179, xmax), (187, xmin), (195, ymax), (203, ymin)] {
        out[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
    out
}

pub const CUBE: Cube = ([1010.0, 2010.0, 0.0], 32.0);

/// A file at random, that lies about its box one time in four.
pub fn file(r: &mut Rng) -> Vec<u8> {
    let scale = [
        r.one(&[0.01, 0.25, 0.001, 0.5, 0.1]),
        r.one(&[0.01, 0.25, 0.1]),
    ];
    let offset = r.one(&[[0.0, 0.0], [1000.0, 2000.0], [1010.3, 1999.9]]);
    let corner = [990.0 + r.unit() * 30.0, 1990.0 + r.unit() * 30.0];
    let is_snapped = r.below(2) == 0;
    let mut points: Vec<[f64; 2]> = (0..1 + r.below(400))
        .map(|_| {
            let x = (corner[0] + r.unit() * 15.0).clamp(980.0, 1040.0);
            let y = (corner[1] + r.unit() * 15.0).clamp(1980.0, 2040.0);
            if is_snapped && r.below(3) == 0 {
                [x.round(), y.round()]
            } else {
                [x, y]
            }
        })
        .collect();
    if r.below(2) == 0 {
        points.sort_by(|a, b| a[0].total_cmp(&b[0]));
    }
    let mut e = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for point in &points {
        for axis in 0..2 {
            let steps = ((point[axis] - offset[axis]) / scale[axis]).round();
            let at = steps * scale[axis] + offset[axis];
            e[axis] = e[axis].min(at);
            e[axis + 2] = e[axis + 2].max(at);
        }
    }
    if r.below(4) == 0 {
        let size = [e[2] - e[0], e[3] - e[1]];
        for axis in 0..2 {
            e[axis] += size[axis] * 0.3 * r.unit();
            e[axis + 2] -= size[axis] * 0.3 * r.unit();
        }
    }
    las_of(&points, scale, offset, e)
}

/// A LAZ file without its chunk table, as of a writer that was stopped: it is read
/// in one pass (IO-29).
pub fn without_table(mut laz: Vec<u8>) -> Vec<u8> {
    let start = u32::from_le_bytes(laz[96..100].try_into().unwrap()) as usize;
    let table = i64::from_le_bytes(laz[start..start + 8].try_into().unwrap());
    laz.truncate(table as usize);
    laz[start..start + 8].copy_from_slice(&(-1i64).to_le_bytes());
    laz
}

/// Files of a kind at random, their paths, and what holds them.
pub fn files(r: &mut Rng, kind: Kind) -> (Vec<String>, Directory) {
    let directory = directory();
    // Datasets of one directory are one source each, and slow to make.
    let count = if kind == Kind::Ept { 1 } else { 1 + r.below(3) };
    let of = |f| {
        let chunk = Some(r.one(&[30, 7, 100]));
        let mut data = file(r);
        // Every other one, whose records have 28 bytes after 227.
        if kind == Kind::Laz && ((data.len() - 227) / 28).is_multiple_of(2) {
            data = extended(data);
        }
        let path = write_in_chunks(&directory, &format!("f{f}"), &data, kind, CUBE, chunk);
        if matches!(kind, Kind::Laz | Kind::LazWithLax) && r.below(3) == 0 {
            let bytes = without_table(std::fs::read(&path).unwrap());
            std::fs::write(&path, bytes).unwrap();
        }
        if kind == Kind::Las && r.below(3) == 0 {
            let index = index(&las(std::fs::read(&path).unwrap()), CUBE);
            std::fs::write(path.with_extension("lax"), index).unwrap();
        }
        path.to_str().unwrap().to_owned()
    };
    ((0..count).map(of).collect(), directory)
}

/// How a run is cut: the arguments of the catalog and of the reader.
pub fn cut(r: &mut Rng) -> (Value, Value) {
    let buffer = r.one(&[0.0, 1.0, 2.5, 5.7]);
    let at = |r: &mut Rng, from: f64| {
        let v = from + r.unit() * 40.0;
        if r.below(2) == 0 { v.round() } else { v }
    };
    let count = 1 + r.below(5);
    match r.below(4) {
        0 => (json!({"buffer": buffer}), json!({})),
        1 => {
            let chunk = r.one(&[5.0, 10.0, 3.7]);
            (json!({"buffer": buffer, "chunk": chunk}), json!({}))
        }
        2 => {
            let mut v: [Vec<f64>; 4] = Default::default();
            for _ in 0..count {
                let (x, y) = (at(r, 985.0), at(r, 1985.0));
                let size = [r.below(12) as f64 + 0.5, 1.0 + r.unit() * 12.0];
                for (all, one) in v.iter_mut().zip([x, y, x + size[0], y + size[1]]) {
                    all.push(one);
                }
            }
            let reader = json!({"xmin": v[0], "ymin": v[1], "xmax": v[2], "ymax": v[3]});
            (json!({"buffer": buffer}), reader)
        }
        _ => {
            let mut v: [Vec<f64>; 3] = Default::default();
            for _ in 0..count {
                v[0].push(at(r, 985.0));
                v[1].push(at(r, 1985.0));
                v[2].push(r.one(&[5.0, 1.0, 13.0, 60.0]));
            }
            let reader = json!({"xcenter": v[0], "ycenter": v[1], "radius": v[2]});
            (json!({"buffer": buffer}), reader)
        }
    }
}

/// The filter of a reader.
fn filter(r: &mut Rng) -> Vec<&'static str> {
    let all = [
        "Intensity > 40",
        "-keep_every_nth 3",
        "head 17",
        "X < 1010",
        "-keep_class 1 2",
    ];
    let mut some: Vec<_> = all.into_iter().filter(|_| r.below(4) == 0).collect();
    if r.below(3) == 0 {
        some.clear();
    }
    some
}

/// Stages that need every attribute, that stream or do not.
pub fn stages(streams: bool, merges: bool) -> Value {
    let output = if merges {
        "/nowhere/out.las"
    } else {
        "/nowhere/*_out.las"
    };
    let mut all = vec![json!({"algoname": "write_las", "output": output, "keep_buffer": true})];
    if !streams {
        all.push(json!({"algoname": "summarise", "metrics": ["z_p50"]}));
    }
    all.into()
}

#[test]
fn runs_at_random_give_the_points_of_the_whole_files() {
    check(1, 1);
}

/// More of them. It needs no fixture: the name puts it among the long tests that the
/// nightly job runs, where 40 seeds take a minute or two. With `LASRUST_SEED` it takes
/// 300 from that on, for which optimizations are wanted.
#[test]
#[ignore = "takes minutes"]
fn large_fixtures_many_runs_at_random_give_the_points_of_the_whole_files() {
    let first = std::env::var("LASRUST_SEED").ok();
    let count = if first.is_some() { 300 } else { 40 };
    let first = first.map_or(2, |text| text.parse().unwrap());
    let next = AtomicU64::new(first);
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                loop {
                    let seed = next.fetch_add(1, Relaxed);
                    if seed >= first + count {
                        break;
                    }
                    check(seed, 4);
                }
            });
        }
    });
}

/// The runs of a seed: for each kind of source, so many cuts.
fn check(seed: u64, cuts: usize) {
    let pools = [1, 2, 8].map(pool);
    let mut points = 0;
    {
        let mut r = Rng::of(seed);
        for kind in KINDS {
            let (files, _directory) = files(&mut r, kind);
            for _ in 0..cuts {
                let cursor_points = r.one(&[1, 23, 1 << 18]);
                let record_bytes = r.one(&[500, 1 << 20]);
                let (catalog, mut reader) = cut(&mut r);
                reader["filter"] = json!(filter(&mut r));
                let merges = r.below(3) == 0;
                let split = (r.below(3) == 0).then(|| 1 + r.below(100));
                for streams in [true, false] {
                    let what = format!("{seed} {kind:?} {catalog} {reader} {merges} {split:?}");
                    let stages = stages(streams, merges);
                    let mut input = Input::of(pipeline(&files, &catalog, &reader, &stages));
                    if let Some(split) = split {
                        input = input.split_at(split);
                    }
                    let plan = input.plan();
                    let mode = [Mode::Loaded, Mode::Streaming][usize::from(streams)];
                    assert_eq!(plan.mode(), mode);
                    let expected = whole::points(&input, &plan);
                    points += expected.iter().map(Vec::len).sum::<usize>();
                    let (mut batches, mut strays) = (None, None);
                    for pool in &pools {
                        // Boxes are learned anew.
                        let plan = input.plan();
                        let settings = RunSettings {
                            gathers: false,
                            shared_bytes: r.one(&[0, 3000, 1 << 20]),
                            cursor_points,
                            record_bytes,
                            look_below: r.one(&[0.0, 0.4, 100.0]),
                            window: WindowLimits {
                                chunks: 1 + r.below(30) as usize,
                                units: 1 + r.below(100) as usize,
                                sources: 1 + r.below(3) as usize,
                            },
                            beside: Beside::default(),
                        };
                        // With little of it chunks wait for others, or run alone.
                        let memory = r.one(&[1, 6 << 20, 1 << 34]);
                        let run = keep_in(memory, &plan, pool, settings);
                        assert!(
                            run.outcome.error.is_none(),
                            "{what}: {:?}",
                            run.outcome.error
                        );
                        let found: Vec<_> = run.outcome.results;
                        let found = found.into_iter().map(Option::unwrap);
                        let (mut numbers, mut found_rows) = (Vec::new(), Vec::new());
                        for chunk in found {
                            let (of, clouds): (Vec<u64>, Vec<_>) = chunk.into_iter().unzip();
                            assert!(of.is_sorted_by(|a, b| a < b), "{what}: {of:?}");
                            let lens = clouds.iter().map(|c| c.len());
                            numbers.push(of.into_iter().zip(lens).collect::<Vec<_>>());
                            found_rows.push(clouds.iter().flat_map(rows).collect::<Vec<_>>());
                        }
                        assert!(found_rows == expected, "{what} {} threads", pool.threads());
                        // The batches do not depend on the threads (EN-41).
                        let first = batches.get_or_insert_with(|| numbers.clone());
                        assert_eq!(*first, numbers, "{what}");
                        // Nor do the strays, but for the units after `head`.
                        if input.pipeline_head().is_none() {
                            let first = strays.get_or_insert_with(|| run.strays.clone());
                            assert_eq!(*first, run.strays, "{what}");
                        }
                        // Every file is read whole by file, without `head`.
                        let is_by_file = catalog.get("chunk").is_none()
                            && reader.as_object().unwrap().len() == 1;
                        if is_by_file && input.pipeline_head().is_none() {
                            assert_eq!(run.strays, whole::strays(&input, &plan), "{what}");
                        }
                    }
                }
            }
        }
    }
    // Else a seed without points says nothing.
    assert!(points > 0 || seed != 1);
}
