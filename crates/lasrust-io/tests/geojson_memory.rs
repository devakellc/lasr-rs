//! What writing a GeoJSON file makes the process hold: the features that are
//! encoded, and nothing of those that were written (IO-62, DM-34). As
//! `writer_memory`, one test in its own process that reads the most memory it
//! had resident (`VmHWM`).

#![cfg(all(target_os = "linux", not(miri)))]

use std::io::{Seek, SeekFrom, Write};

use lasrust_core::vector::{
    Feature, Field, FieldType, FieldValue, Geometry, GeometryType, Layer, Position,
};
use lasrust_io::Location;
use lasrust_io::geojson::{GeoJsonPlan, GeoJsonWriter};

fn peak() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
    let kib: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    kib >> 10
}

/// An output that keeps nothing.
struct Nowhere;

impl Write for Nowhere {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Seek for Nowhere {
    fn seek(&mut self, _: SeekFrom) -> std::io::Result<u64> {
        Ok(0)
    }
}

#[test]
fn a_writer_keeps_nothing_of_the_features() {
    let fields = vec![Field::new("Intensity", FieldType::Integer)];
    let layer = Layer::new("layer", GeometryType::Point, true, fields, None).unwrap();
    let plan = GeoJsonPlan::new(&Location::local("a.geojson"), layer);
    let features: Vec<_> = (0..1_000)
        .map(|i| Feature {
            id: None,
            geometry: Geometry::Point(Position::with_z(481_260.0 + f64::from(i), 0.01, 20.5)),
            values: vec![FieldValue::Integer(i64::from(i))],
        })
        .collect();
    let mut writer = GeoJsonWriter::create(&plan, Nowhere).unwrap();
    let encoded = plan.encode(&features).unwrap();
    writer.write_numbered(&encoded, 0).unwrap();
    let before = peak();
    let pieces = 600;
    for i in 1..pieces {
        writer.write_numbered(&encoded, i * 1_000).unwrap();
    }
    let written = writer.finish(pieces * 1_000).unwrap().1;
    let grown = peak() - before;
    assert!(written.bytes > 60 << 20, "{} bytes", written.bytes);
    assert!(grown < 4, "{grown} MiB for {} bytes", written.bytes);
}
