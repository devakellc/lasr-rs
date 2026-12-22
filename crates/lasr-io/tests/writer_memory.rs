//! What writing a file makes the process hold (EN-42, EN-30): a run of
//! points and, for a LAZ file, 8 bytes a chunk, not what the file holds. As
//! `laz_memory`, one test in its own process that reads the most memory it
//! had resident (`VmHWM`).

#![cfg(all(target_os = "linux", not(miri)))]

use std::io::{Seek, SeekFrom, Write};

use lasr_core::attribute::{Scaling, canonical};
use lasr_core::cloud::{Header, PointCloud};
use lasr_core::schema::Schema;
use lasr_io::Location;
use lasr_io::las::{LasContent, LasOptions, LasPlan, LasWriter};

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
            },
        )
        .unwrap();
        let before = peak();
        let times = if compressed { 20 } else { 100 };
        let mut writer = LasWriter::create(&plan, Nowhere::default()).unwrap();
        for _ in 0..times {
            writer.write_cloud(&cloud).unwrap();
        }
        let written = writer.finish().unwrap().1;
        let grown = peak() - before;
        assert_eq!(written.points, times * 200_000);
        assert!(written.bytes > 10 << 20, "{} bytes", written.bytes);
        // A run is 1.4 MB of records.
        assert!(grown < 8, "{grown} MiB, compressed {compressed}");
    }
}
