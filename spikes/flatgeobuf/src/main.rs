//! Writes the same points with an integer to a FlatGeobuf file:
//!
//! `flatgeobuf-spike ours|stopped|crate POINTS DIRECTORY`
//!
//! with the writer of lasrust-io or the `flatgeobuf` crate, and prints the seconds, the most
//! memory that the process had resident (`VmHWM`) and the bytes on the disk, once the
//! points are added and once the file is written. `stopped` is told to stop 5 s after the
//! end of the file began, and says how long that took.

use std::error::Error;
use std::fs::{File, OpenOptions, metadata};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use flatgeobuf::{ColumnType, FgbWriter, FgbWriterOptions};
use geozero::wkt::Wkt;
use geozero::{ColumnValue, PropertyProcessor};
use lasrust_core::vector::{
    Feature, Field, FieldType, FieldValue, Geometry, GeometryType, Layer, Position,
};
use lasrust_io::Location;
use lasrust_io::flatgeobuf::{FlatGeobufPlan, FlatGeobufWriter, MEMORY};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Coordinates to the centimetre, anywhere.
struct Places(u64);

impl Places {
    fn next(&mut self) -> f64 {
        self.0 = (self.0)
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 40) as f64 * 0.01
    }
}

fn say(what: &str, since: Instant, files: &[&Path]) -> Result<()> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let peak = status.lines().find_map(|line| line.strip_prefix("VmHWM:"));
    let peak: u64 = peak
        .ok_or("no VmHWM")?
        .trim()
        .trim_end_matches(" kB")
        .parse()?;
    let bytes = files.iter().map(|file| Ok(metadata(file)?.len()));
    let bytes = bytes.collect::<Result<Vec<_>>>()?;
    println!(
        "{what}: {:.1} s, {} MiB, bytes {bytes:?}",
        since.elapsed().as_secs_f64(),
        peak >> 10
    );
    Ok(())
}

fn of_the_crate(points: i64, to: &Path) -> Result<()> {
    let options = FgbWriterOptions {
        has_z: true,
        ..FgbWriterOptions::default()
    };
    let mut writer = FgbWriter::create_with_options("t", flatgeobuf::GeometryType::Point, options)?;
    writer.add_column("n", ColumnType::Long, |_, _| {});
    let (since, mut at) = (Instant::now(), Places(1));
    for i in 0..points {
        let text = format!("POINT Z({} {} {})", at.next(), at.next(), at.next());
        writer.add_feature_geom(Wkt(text), |feature| {
            // It gives false, and cannot fail.
            let _ = feature.property(0, "n", &ColumnValue::Long(i));
        })?;
    }
    say("added", since, &[])?;
    writer.write(BufWriter::new(File::create(to)?))?;
    say("written", since, &[to])
}

fn ours(points: i64, to: &Path, stops: bool) -> Result<()> {
    let new = |path: &Path| {
        let mut options = OpenOptions::new();
        let options = options.read(true).write(true).create(true).truncate(true);
        options.open(path)
    };
    let fields = vec![Field::new("n", FieldType::Integer)];
    let layer = Layer::new("t", GeometryType::Point, true, fields, None)?;
    let plan = FlatGeobufPlan::new(&Location::Local(to.into()), layer)?;
    let scratch = to.with_extension("scratch");
    let mut writer = FlatGeobufWriter::create(&plan, new(to)?, new(&scratch)?)?;
    let (since, mut at) = (Instant::now(), Places(1));
    for first in (0..points).step_by(10_000) {
        let features: Vec<_> = (first..points.min(first + 10_000))
            .map(|i| Feature {
                id: None,
                geometry: Geometry::Point(Position::with_z(at.next(), at.next(), at.next())),
                values: vec![FieldValue::Integer(i)],
            })
            .collect();
        writer.write(&plan.encode(&features)?)?;
    }
    say("added", since, &[&scratch])?;
    let began = Instant::now();
    let signal = Duration::from_secs(5);
    let mut longest = Duration::ZERO;
    let mut last = began;
    let ended = writer.finish_asking(points as u64, MEMORY, || {
        longest = longest.max(last.elapsed());
        last = Instant::now();
        match stops && began.elapsed() > signal {
            true => Err(Box::<dyn Error>::from("stopped")),
            false => Ok(()),
        }
    });
    if stops && ended.is_err() {
        println!(
            "stopped {:.3} s after it was told to",
            (began.elapsed() - signal).as_secs_f64()
        );
    } else {
        ended?;
        say("written", since, &[to, &scratch])?;
    }
    println!(
        "asked every {:.3} s at least",
        longest.max(last.elapsed()).as_secs_f64()
    );
    Ok(std::fs::remove_file(scratch)?)
}

fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [who, points, directory] = &arguments[..] else {
        return Err("give ours, stopped or crate, the number of points and a directory".into());
    };
    let to = PathBuf::from(directory).join(format!("{who}.fgb"));
    let points = points.parse()?;
    println!("{who}: {points} points");
    match who.as_str() {
        "ours" => ours(points, &to, false)?,
        "stopped" => ours(points, &to, true)?,
        "crate" => of_the_crate(points, &to)?,
        other => return Err(format!("nobody is called {other}").into()),
    }
    Ok(std::fs::remove_file(to)?)
}
