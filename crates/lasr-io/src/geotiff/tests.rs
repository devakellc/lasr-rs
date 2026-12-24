//! A file whose tiles pass 4 GiB: too long to compress in a test, so that the
//! writer is given the bytes of its tiles.

use std::collections::BTreeMap;
use std::fs;

use lasr_core::grid::BoundingBox;

use super::*;

#[path = "../../tests/geotiff/reader.rs"]
mod reader;

/// An output that keeps what a reader of the last tile needs: what is written
/// before `head` and after 4 GiB.
struct Sparse {
    at: u64,
    len: u64,
    head: Vec<u8>,
    tail: BTreeMap<u64, Vec<u8>>,
}

impl Write for Sparse {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let (at, end) = (self.at, self.at + bytes.len() as u64);
        if at < self.head.len() as u64 {
            assert!(end <= self.head.len() as u64);
            self.head[at as usize..end as usize].copy_from_slice(bytes);
        } else if at > u64::from(u32::MAX) && bytes.len() < 1 << 20 {
            self.tail.insert(at, bytes.to_vec());
        }
        self.at = end;
        self.len = self.len.max(end);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for Sparse {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let SeekFrom::Start(at) = to else {
            panic!("{to:?}")
        };
        self.at = at;
        Ok(at)
    }
}

const TILES: [u32; 2] = [75, 50];

/// 3,749 tiles without a pattern, and one with the numbers of its cells.
fn past_4_gib() -> (Sparse, GeoTiffSummary) {
    let [cols, rows] = TILES.map(|n| f64::from(n * TILE_SIZE) - 0.5);
    let grid = Grid::aligned(&BoundingBox::new(0.5, 0.5, cols, rows).unwrap(), 1.0).unwrap();
    let location = Location::Local("big.tif".into());
    let plan = GeoTiffPlan::new(&location, &grid, ["n"], None).unwrap();
    assert!(plan.is_big());
    assert_eq!(plan.tiles, u64::from(TILES[0] * TILES[1]));
    let out = Sparse {
        at: 0,
        len: 0,
        head: vec![0; plan.directory.len() as usize],
        tail: BTreeMap::new(),
    };
    let mut writer = Writer::create(&plan.directory, plan.tiles, out).unwrap();
    let noise = vec![0xAB; tile::MOST_BYTES - 1];
    for _ in 1..plan.tiles {
        writer.write(&noise).unwrap();
    }
    let mut slot = Slot::default();
    for (i, v) in slot.cells().iter_mut().enumerate() {
        *v = i as f32;
    }
    slot.compress();
    writer.write(slot.compressed()).unwrap();
    writer.finish(&plan.directory).unwrap()
}

/// The start of the file, and the last tile, which starts at the byte that its
/// name gives.
fn files() -> [(String, Vec<u8>); 2] {
    let (out, _) = past_4_gib();
    let (at, tile) = out.tail.into_iter().next().unwrap();
    [
        ("past_4_gib.head".into(), out.head),
        (format!("past_4_gib.{at}"), tile),
    ]
}

fn golden(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/golden/geotiff")
        .join(name)
}

#[test]
#[cfg(not(miri))]
fn the_vertical_codes_are_those_that_gdal_knows() {
    use lasr_core::crs::vertical::{epsg, of_geotiff_1_0};
    use std::collections::HashMap;

    let found = std::fs::read(golden("gdal.json")).unwrap();
    let found: serde_json::Value = serde_json::from_slice(&found).unwrap();
    let pairs = |key: &str| -> Vec<[u16; 2]> {
        serde_json::from_value(found["vertical_codes"][key].clone()).unwrap()
    };
    let (ranges, old) = (pairs("epsg"), pairs("geotiff_1_0"));
    let old: HashMap<u16, u16> = old.into_iter().map(|[a, b]| (a, b)).collect();
    for code in 0..=u16::MAX {
        let known = ranges.iter().any(|&[a, b]| (a..=b).contains(&code));
        let of_old = old.get(&code).copied();
        assert_eq!(
            epsg(code.into()),
            of_old.or(known.then_some(code)),
            "{code}"
        );
        assert_eq!(of_geotiff_1_0(code), of_old, "{code}");
    }
    assert_eq!(epsg(65_536 + 5703), None);
}

#[test]
fn tiles_beyond_4_gib_are_found() {
    let (out, summary) = past_4_gib();
    assert_eq!((summary.tiles, summary.omitted), (3750, 0));
    assert!(summary.bytes > 1 << 32);
    assert_eq!(summary.bytes, out.len);
    let read = |at: u64, n: usize| match out.tail.get(&at) {
        Some(tile) => tile[..n].to_vec(),
        None => out.head[at as usize..][..n].to_vec(),
    };
    let tiff = reader::Tiff::open(out.len, &read);
    assert!(tiff.big);
    let last = tiff.tile(0, 49, 74).unwrap();
    assert!(last.iter().enumerate().all(|(i, &v)| v == i as f32));
}

/// Writes the files again: run by hand, see `tests/geotiff/files.rs`.
#[test]
#[ignore = "writes tests/golden/geotiff"]
fn write_the_geotiff_files() {
    fs::create_dir_all(golden("")).unwrap();
    for (name, data) in files() {
        fs::write(golden(&name), data).unwrap();
    }
}

#[test]
#[cfg(not(miri))]
fn gdal_reads_a_tile_beyond_4_gib() {
    for (name, data) in files() {
        assert!(fs::read(golden(&name)).unwrap() == data, "{name}");
    }
    let found = fs::read(golden("gdal.json")).unwrap();
    let found: serde_json::Value = serde_json::from_slice(&found).unwrap();
    let found = &found["files"]["past_4_gib"];
    assert_eq!(found["messages"], serde_json::json!([]));
    assert_eq!(
        (&found["width"], &found["height"]),
        (&38400.into(), &25600.into())
    );
    assert_eq!(found["last_tile_counts_its_cells"], true);
    assert!(found["bytes"].as_u64().unwrap() > 1 << 32);
}
