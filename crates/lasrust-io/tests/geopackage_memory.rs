//! What writing a GeoPackage file makes the process hold: the limit that it is
//! given, however many features there are (IO-72). As `writer_memory`, one test
//! in its own process that reads the most memory it had resident (`VmHWM`).

#![cfg(all(target_os = "linux", not(miri)))]

use std::fs::{File, OpenOptions};
use std::path::Path;

use lasrust_core::vector::{
    Feature, Field, FieldType, FieldValue, Geometry, GeometryType, Layer, Position,
};
use lasrust_io::Location;
use lasrust_io::geopackage::{GeoPackagePlan, GeoPackageWriter};

fn peak() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
    let kib: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    kib >> 10
}

/// A new file that has no name any more.
fn file(name: &str) -> File {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let mut options = OpenOptions::new();
    let options = options.read(true).write(true).create(true).truncate(true);
    let file = options.open(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    file
}

#[test]
fn a_writer_holds_what_it_is_allowed() {
    let fields = vec![Field::new("Intensity", FieldType::Integer)];
    let layer = Layer::new("layer", GeometryType::Point, true, fields, None).unwrap();
    let plan = GeoPackagePlan::new(&Location::local("a.gpkg"), layer).unwrap();
    let [out, scratch] = ["out", "scratch"].map(|name| file(&format!("gpkg_memory.{name}")));
    let mut writer = GeoPackageWriter::create(&plan, out, scratch).unwrap();
    let mut start = None;
    let (pieces, each) = (400u32, 1_000);
    for piece in 0..pieces {
        let feature = |i: u32| {
            let place = (piece * each + i).wrapping_mul(2_654_435_761);
            let [x, y] = [place >> 16, place & 0xFFFF].map(f64::from);
            Feature {
                id: None,
                geometry: Geometry::Point(Position::with_z(x, y, 20.5)),
                values: vec![FieldValue::Integer(i64::from(i))],
            }
        };
        let features: Vec<_> = (0..each).map(feature).collect();
        let encoded = plan.encode(&features).unwrap();
        // Not in their order, so that they are sorted.
        let first = u64::from((pieces - 1 - piece) * each);
        writer.write_numbered(&encoded, first).unwrap();
        start.get_or_insert_with(peak);
    }
    let count = u64::from(pieces * each);
    let written = writer.finish_within(count, 2 << 20).unwrap().1;
    let grown = peak() - start.unwrap();
    // The places of the rows alone take 7 MiB.
    assert!(written.bytes > 15 << 20, "{} bytes", written.bytes);
    assert!(grown < 5, "{grown} MiB for {} bytes", written.bytes);
}
