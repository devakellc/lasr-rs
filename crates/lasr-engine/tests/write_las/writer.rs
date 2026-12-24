//! What a chunk gives its files, cloud by cloud.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use lasr_core::attribute::{Attribute, Scaling, StorageType};
use lasr_core::flags::{BUFFERED, REMOVED};
use lasr_core::{PointCloud, ValuesMut};
use lasr_engine::output::OutputFiles;
use lasr_engine::platform::Signal;
use lasr_engine::runner::{Chunk, Error, Ordered, OrderedSink, Pool, Runner, WAITING_MEMORY};
use lasr_engine::write_las::{ChunkWriter, LasFile, LasOutput, MergedLas};
use lasr_io::las::Selection;
use serde_json::{Value, json};

use super::random::{made, open, records};
use super::rules::{data, document};
use super::run::{Dir, How, planned, run};

/// A file in a directory, and a pipeline that writes it.
fn one(dir: &Dir, points: usize, output: &str) -> Value {
    let name = dir.text("in.las");
    std::fs::write(&name, made(points, 1, [0.0, 0.0])).unwrap();
    let stage = json!([{"algoname": "write_las", "output": output}]);
    document(&[name], &stage, dir)
}

/// The points of a file.
fn cloud(data: &[u8]) -> PointCloud {
    let file = open(data);
    let mut cloud = file
        .read(0..file.point_count(), &file.select(&Selection::all()))
        .unwrap();
    *cloud.header_mut() = file.cloud_header().unwrap();
    cloud
}

/// Gives the one chunk of a pipeline to `work`, on one thread, with its file and
/// where that goes. The error of the run.
fn in_chunk(
    document: &Value,
    interrupted: &(dyn Fn() -> Option<Signal> + Sync),
    work: impl Fn(&Chunk<'_>, &Arc<LasFile<'_>>, LasOutput<'_, '_>, &OutputFiles) -> Result<(), Error>
    + Sync,
) -> Result<(), String> {
    planned(document, |_, reads, outputs| {
        let files = OutputFiles::new(false, None).unwrap();
        let stage = outputs.stages().next().unwrap();
        let own = outputs.of_chunk(reads, stage, &reads.chunks().get(0).unwrap());
        let own = own.unwrap();
        let file = outputs.merged(stage).or(own.as_ref()).unwrap();
        let mut merged = outputs
            .merged(stage)
            .map(|file| MergedLas::create(file, &files).unwrap());
        let sink = merged
            .as_mut()
            .map(|merged| OrderedSink::new(merged, WAITING_MEMORY, None));
        let to = sink
            .as_ref()
            .map_or(LasOutput::Chunk(&files), LasOutput::Run);
        let pool = Pool::separate(NonZeroUsize::MIN).unwrap();
        let mut runner = Runner::new(&pool, 1 << 30);
        runner.interrupted = interrupted;
        let ordered: Vec<&dyn Ordered> = sink.iter().map(|s| s as _).collect();
        let outcome = runner.run(&[1 << 20], &ordered, |chunk| work(chunk, file, to, &files));
        match outcome.error {
            Some(failure) => Err(failure.error.to_string()),
            None => Ok(()),
        }
    })
}

/// Points that come while others wait are all written, those of the last run that
/// is not whole too (IO-31), and the others before the chunk ends.
#[test]
fn points_that_wait_are_written() {
    let dir = Dir::new();
    let mut document = one(&dir, 112_000, "*_out.las");
    let written = AtomicBool::new(false);
    let how = How {
        threads: 1,
        batch: 37_000,
        before: &|_, batch| {
            // 111,000 points came, and two runs of 50,000 went.
            if batch == 3 {
                written.store(dir.names().len() > 1, Ordering::SeqCst);
            }
            Ok(())
        },
        ..How::default()
    };
    for output in ["*_out.las", "all_out.las"] {
        document["pipeline"][2]["output"] = json!(dir.text(output));
        let done = run(&document, how).unwrap();
        assert_eq!(done.error, None);
        assert_eq!(done.points, [Some(vec![112_000])]);
        assert!(written.swap(false, Ordering::SeqCst), "{output}");
        let name = output.replace('*', "in");
        assert!(records(&dir.read(&name)) == records(&dir.read("in.las")));
    }
}

/// Batches of a point each, which a condition leaves few of, give the same file.
#[test]
fn a_selective_condition_and_small_batches() {
    let dir = Dir::new();
    let mut document = one(&dir, 2_000, "a.las");
    document["pipeline"][2]["filter"] = json!(["Intensity < 9000"]);
    let mut files = Vec::new();
    for batch in [1, 3, 10_000] {
        let how = How {
            batch,
            ..How::default()
        };
        let done = run(&document, how).unwrap();
        assert_eq!(done.error, None);
        files.push(dir.read("a.las"));
    }
    let count = records(&files[0]).len();
    assert!(count > 100 && count < 500, "{count}");
    assert!(files[0] == files[1] && files[1] == files[2]);
}

/// Points that a stage marked as removed are not written, also when nobody took
/// them out of the cloud, and with `keep_buffer`.
#[test]
fn removed_points_are_not_written() {
    let dir = Dir::new();
    let mut document = one(&dir, 900, "a.las");
    for keep_buffer in [false, true] {
        document["pipeline"][2]["keep_buffer"] = json!(keep_buffer);
        let how = How {
            batch: 300,
            change: &|mut cloud| {
                for flags in cloud.flags_mut().iter_mut().step_by(3) {
                    *flags |= REMOVED;
                }
                cloud
            },
            ..How::default()
        };
        let done = run(&document, how).unwrap();
        assert_eq!((done.error, done.points), (None, vec![Some(vec![600])]));
        let mut expected = records(&dir.read("in.las"));
        let mut place = 0;
        expected.retain(|_| {
            place += 1;
            (place - 1) % 3 != 0
        });
        assert!(records(&dir.read("a.las")) == expected);
    }
}

/// A core point that was removed is none: the buffer points that are left make no
/// file (V35).
#[test]
fn a_chunk_whose_core_points_were_removed() {
    let dir = Dir::new();
    for i in 0..2 {
        let data = made(100, i, [f64::from(i) * 100.0, 0.0]);
        std::fs::write(dir.0.join(format!("{i}.las")), data).unwrap();
    }
    let stage = json!([{"algoname": "write_las", "output": "*_out.las", "keep_buffer": true}]);
    let mut document = document(&["0.las", "1.las"].map(|n| dir.text(n)), &stage, &dir);
    document["pipeline"][0]["buffer"] = json!(50);
    let how = How {
        change: &|mut cloud| {
            let flags = cloud.flags_mut().iter_mut();
            flags
                .filter(|flags| **flags & BUFFERED == 0)
                .for_each(|flags| *flags |= REMOVED);
            cloud
        },
        ..How::default()
    };
    let done = run(&document, how).unwrap();
    assert_eq!((done.error, done.points), (None, vec![Some(vec![0]); 2]));
    assert_eq!(dir.names(), ["0.las", "1.las"]);
}

/// With `keep_buffer` a chunk whose points are all of its buffer makes no file
/// (V35), though its source was to give it some.
#[test]
fn buffer_points_alone_make_no_file() {
    let dir = Dir::new();
    std::fs::write(dir.0.join("in.las"), made(12, 5, [0.0, 0.0])).unwrap();
    let mut names = Vec::new();
    for keep_buffer in [false, true] {
        let out = Dir::new();
        let stage = json!([{"algoname": "write_las", "output": "*.las",
            "keep_buffer": keep_buffer}]);
        let mut document = document(&[dir.text("in.las")], &stage, &out);
        document["pipeline"][0]["chunk"] = json!(20);
        document["pipeline"][0]["buffer"] = json!(15);
        let done = run(&document, How::default()).unwrap();
        assert_eq!(done.error, None);
        let of_files: u64 = (out.names().iter())
            .map(|name| records(&out.read(name)).len() as u64)
            .sum();
        assert_eq!(
            of_files,
            done.points.iter().flatten().map(|p| p[0]).sum::<u64>()
        );
        names.push((out.names(), of_files));
    }
    assert!(names[0].0.len() > 2, "{names:?}");
    assert_eq!(names[0].0, names[1].0);
    assert!(names[0].1 == 12 && names[1].1 > 12, "{names:?}");
}

/// The runs of a LAZ file end where the encoding of the GPS times changes only
/// when the file holds any.
#[test]
fn runs_of_a_file_without_gps_times() {
    let files = ["week", "adjusted"].map(|n| data(&format!("synthetic/gps/{n}.las")));
    let dir = Dir::new();
    let stage = json!([{"algoname": "write_las", "output": "a.laz", "pdrf": 0}]);
    let mut document = document(&files, &stage, &dir);
    document["pipeline"][0]["chunk"] = json!(1_000_000);
    for batch in [3, 1_000] {
        let how = How {
            batch,
            ..How::default()
        };
        assert_eq!(run(&document, how).unwrap().error, None);
        let data = dir.read("a.laz");
        let number = |at: usize| u64::from_le_bytes(data[at..at + 8].try_into().unwrap());
        // The chunk table: where the points begin says where it is, and it begins
        // with a version and the number of chunks.
        let table = number(number(96) as usize & 0xFFFF_FFFF) as usize;
        assert_eq!(number(table) >> 32, 1, "{batch}");
    }
}

/// Clouds of two schemas are a mistake of the engine.
#[test]
fn points_of_two_schemas() {
    let dir = Dir::new();
    let document = one(&dir, 100, "a.las");
    let error = in_chunk(&document, &|| None, |chunk, file, to, _| {
        let mut cloud = cloud(&std::fs::read(dir.0.join("in.las")).unwrap());
        let mut writer = ChunkWriter::new(Arc::clone(file));
        writer.add(chunk, to, &cloud, cloud.header().gps_encoding())?;
        let more = Attribute::new("more", StorageType::I32, Scaling::IDENTITY, "");
        cloud.add_attribute(more).unwrap();
        writer.add(chunk, to, &cloud, cloud.header().gps_encoding())?;
        writer.end(chunk, to).map(drop)
    });
    assert!(error.unwrap_err().contains("points of two schemas"));
}

/// Each file goes where it belongs: by chunk, that of the run would be replaced
/// by each.
#[test]
fn a_file_of_the_run_and_one_of_a_chunk() {
    let dir = Dir::new();
    let mut document = one(&dir, 10, "a.las");
    let error = in_chunk(&document, &|| None, |chunk, file, _, files| {
        let mut writer = ChunkWriter::new(Arc::clone(file));
        let cloud = cloud(&std::fs::read(dir.0.join("in.las")).unwrap());
        let to = LasOutput::Chunk(files);
        assert!(writer.add(chunk, to, &cloud, None).is_err());
        writer.end(chunk, to).map(drop)
    });
    assert!(error.unwrap_err().contains("taken for each other"));
    document["pipeline"][2]["output"] = json!(dir.text("*_out.las"));
    let error = in_chunk(&document, &|| None, |_, file, _, files| {
        MergedLas::create(file, files).map(drop)
    });
    assert!(error.unwrap_err().contains("is written by the run"));
    assert_eq!(dir.names(), ["in.las"]);
}

/// Points lost to an error that the caller passes over are not lost in silence,
/// nor are those of a writer that is dropped.
#[test]
fn a_chunk_that_goes_on_after_an_error() {
    let dir = Dir::new();
    let mut document = one(&dir, 100, "a.las");
    document["pipeline"][2]["pdrf"] = json!(1);
    for again in [false, true] {
        let error = in_chunk(&document, &|| None, |chunk, file, to, _| {
            let mut good = cloud(&std::fs::read(dir.0.join("in.las")).unwrap());
            let mut writer = ChunkWriter::new(Arc::clone(file));
            writer.add(chunk, to, &good, good.header().gps_encoding())?;
            // Class 100 has no place in format 1; another encoding of the times
            // makes the points that wait be written.
            let all = good.schema().attributes();
            let at = all.iter().position(|a| a.name() == "Classification");
            if let ValuesMut::U8(v) = good.values_mut(at.unwrap()) {
                v.fill(100);
            }
            writer.add(chunk, to, &good, good.header().gps_encoding())?;
            let other = lasr_core::cloud::GpsTimeType::AdjustedStandard;
            good.header_mut().gps_time_type = other;
            assert!(
                writer
                    .add(chunk, to, &good, good.header().gps_encoding())
                    .is_err()
            );
            if again {
                assert!(
                    writer
                        .add(chunk, to, &good, good.header().gps_encoding())
                        .is_err()
                );
            }
            writer.end(chunk, to).map(drop)
        });
        let error = error.unwrap_err();
        assert!(error.contains("lost points to an error"), "{error}");
    }
    let error = in_chunk(&document, &|| None, |chunk, file, to, _| {
        let cloud = cloud(&std::fs::read(dir.0.join("in.las")).unwrap());
        let mut writer = ChunkWriter::new(Arc::clone(file));
        writer.add(chunk, to, &cloud, cloud.header().gps_encoding())
    });
    assert!(error.unwrap_err().contains("did not end its part"));
}

/// A run that ends while a chunk has nothing left to encode makes no file of it.
#[test]
fn a_chunk_that_is_stopped_at_its_end() {
    let dir = Dir::new();
    let document = one(&dir, 100_000, "*_out.las");
    let asked = AtomicBool::new(false);
    let interrupted = || asked.load(Ordering::SeqCst).then_some(Signal::Interrupt);
    let ended = AtomicBool::new(false);
    let error = in_chunk(&document, &interrupted, |chunk, file, to, _| {
        let cloud = cloud(&std::fs::read(dir.0.join("in.las")).unwrap());
        let mut writer = ChunkWriter::new(Arc::clone(file));
        writer.add(chunk, to, &cloud, cloud.header().gps_encoding())?;
        asked.store(true, Ordering::SeqCst);
        // The runner looks now and then.
        while chunk.check().is_ok() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let end = writer.end(chunk, to);
        ended.store(end.is_ok(), Ordering::SeqCst);
        end.map(drop)
    });
    assert_eq!(error.unwrap_err(), "the run was interrupted");
    assert!(!ended.load(Ordering::SeqCst));
    assert_eq!(dir.names(), ["in.las"]);
}
