//! What writing a file makes the process hold (EN-42, EN-30): the run that
//! is encoded and what compresses it, and 8 bytes a chunk of a LAZ file, not
//! what the file holds. As
//! `laz_memory`, one test in its own process that reads the most memory it
//! had resident (`VmHWM`).

#![cfg(all(target_os = "linux", not(miri)))]

use std::io::{Seek, SeekFrom, Write};

use lasr_core::attribute::{Scaling, canonical};
use lasr_core::cloud::{Header, PointCloud};
use lasr_core::schema::Schema;
use lasr_io::Location;
use lasr_io::las::{LasContent, LasOptions, LasPlan, LasWriter, Piece};

fn peak() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
    let kib: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    kib >> 10
}

/// An output that keeps nothing.
#[derive(Default)]
struct Nowhere(u64);

impl Write for Nowhere {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 += bytes.len() as u64;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Seek for Nowhere {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        if let SeekFrom::Start(at) = to {
            self.0 = at;
        }
        Ok(self.0)
    }
}

#[test]
fn a_writer_holds_a_run_and_not_the_file() {
    let s = Scaling::new(0.01, 0.0).unwrap();
    let mut schema = Schema::new(s, s, s);
    schema.push(canonical::GPS_TIME).unwrap();
    // 200,000 points, held here; written 100 times, 20 million points and
    // 560 MB of records.
    let mut cloud = PointCloud::new(schema.clone(), 200_000);
    if let lasr_core::ValuesMut::I32(x) = cloud.values_mut(0) {
        // Without a pattern, so that they do not compress to nothing.
        let mut seed = 0x9E37_79B9u32;
        for x in x {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *x = seed as i32 >> 8;
        }
    }
    for compressed in [false, true] {
        let plan = LasPlan::new(
            &LasOptions {
                compressed,
                ..LasOptions::default()
            },
            &LasContent {
                location: &Location::Local("nowhere".into()),
                schema: &schema,
                crs: None,
                header: &Header::default(),
                source: None,
                extended_source: false,
                single_source: true,
                timed_sources: &[],
                most_points: None,
                changed: &[],
            },
        )
        .unwrap();
        let before = peak();
        let times = if compressed { 20 } else { 100 };
        let mut writer = LasWriter::create(&plan, Nowhere::default()).unwrap();
        for i in 0..times {
            writer.write_cloud(Piece::new(i, 0), &cloud).unwrap();
        }
        let written = writer.finish(times * 200_000).unwrap().1;
        let grown = peak() - before;
        assert_eq!(written.points, times * 200_000);
        assert!(written.bytes > 10 << 20, "{} bytes", written.bytes);
        // A run is 1.4 MB of records.
        assert!(grown < 8, "{grown} MiB, compressed {compressed}");
    }
    widest_run();
}

/// The most that encoding one run holds: the records of a run, 16 MiB, and
/// what compresses 4,096 extra bytes without a pattern, the most a LAZ file
/// may have (D48), in four scanner channels.
fn widest_run() {
    let s = Scaling::new(0.01, 0.0).unwrap();
    let mut schema = Schema::new(s, s, s);
    schema.push(canonical::SCANNER_CHANNEL).unwrap();
    let width = std::num::NonZeroU16::new(4096).unwrap();
    let extra = lasr_core::Attribute::extra_bytes("extrabytes_0", width, None, "").unwrap();
    schema.push(extra).unwrap();
    let options = LasOptions {
        compressed: true,
        pdrf: Some(6),
        version: None,
    };
    let content = LasContent {
        location: &Location::Local("nowhere".into()),
        schema: &schema,
        crs: None,
        header: &Header::default(),
        source: None,
        extended_source: false,
        single_source: true,
        timed_sources: &[],
        most_points: None,
        changed: &[],
    };
    let plan = LasPlan::new(&options, &content).unwrap();
    let n = plan.runs(1_000_000).next().unwrap().end;
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let bytes = (0..n * 4096)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 32) as u8
        })
        .collect();
    let zeros = || lasr_core::Column::zeros(lasr_core::StorageType::I32, n);
    let channels: Vec<u8> = (0..n).map(|i| (i % 4) as u8).collect();
    let extra = lasr_core::Column::from_bytes(width, bytes).unwrap();
    let columns = vec![zeros(), zeros(), zeros(), channels.into(), extra];
    let cloud = PointCloud::from_columns(schema, columns, vec![0; n]).unwrap();
    let before = peak();
    plan.encode(Piece::default(), &cloud, 0..n).unwrap();
    let grown = peak() - before;
    println!("{grown} MiB for a run of {n} points of 4,126 bytes");
    let most = plan.encoding_memory() >> 20;
    assert!((30..most).contains(&grown), "{grown} MiB of {most}");
}
