//! COPC files that the writer wrote (IO-65, IO-69), of the octree of `tree`:
//! against the assertions of `copc_check`, which are first held against files
//! of other writers and damaged ones; read back whole by our reader and by
//! the crate `copc-reader`; and small ones in `tests/golden/written`, which
//! PDAL, lasR and LAStools read in the reference image
//! (`tools/reference/run.sh written`).
//!
//! When their bytes change for a good reason, write them again and have them
//! read again:
//!
//! ```sh
//! cargo test -p lasrust-io --test copc -- --ignored write_the_written_files
//! tools/reference/run.sh written
//! ```

use std::collections::BTreeSet;
use std::io::{Cursor, Seek, SeekFrom, Write};

use copc_reader::{BoundsSelection, CopcReader, LodSelection};
use lasrust_core::attribute::{Scaling, StorageType, canonical};
use lasrust_core::cloud::GpsTimeType;
use lasrust_core::column::ValuesMut;
use lasrust_core::schema::{AttributeId, Schema};
use lasrust_io::copc::{CopcPlan, CopcWriter, EncodedNode, Octree, VoxelKey};
use lasrust_io::las::{LasOptions, LasWriter};

use super::copc_check::{Report, Rule, check};
use super::tree::{COPC, Input, Tree, key};
use super::*;

const FORMATS: &str = "tests/data/synthetic/formats";

fn input(path: &str) -> Input {
    Input::of(bytes(path))
}

/// The records of every node, one after the other, sorted.
fn sorted(records: &[u8], len: usize) -> Vec<&[u8]> {
    let mut all: Vec<&[u8]> = records.chunks_exact(len).collect();
    all.sort_unstable();
    all
}

/// The file holds the points given, by the checker, by our reader and by
/// `copc-reader`, and every assertion holds.
#[track_caller]
fn holds_the_points(input: &Input, plan: &CopcPlan, data: &[u8]) -> Report {
    let report = check(data).holds();
    let adjusted = input.header.gps_time_type == GpsTimeType::AdjustedStandard;
    assert_eq!(report.adjusted_times, adjusted);
    let len = usize::from(plan.las().record_length());
    let given = input.records(plan);
    let held: Vec<u8> = report.records.values().flatten().copied().collect();
    assert!(sorted(&held, len) == sorted(&given, len), "other points");

    // Our reader.
    let file = open_bytes(data.to_vec()).unwrap_or_else(|e| panic!("{e}"));
    let nodes = file
        .list(&Query::default())
        .unwrap_or_else(|e| panic!("{e}"));
    let read = Points::read(&file, &nodes, None);
    let warnings: Vec<_> = file.warnings().into_iter().map(|w| w.kind).collect();
    // The attributes of the source, but the scan angle of formats 0 to 5,
    // which formats 6 to 8 store in other steps, and opaque bytes: the records
    // above have them.
    let own = Points::of(vec![input.cloud.clone()], None);
    assert_eq!(read.len(), input.cloud.len());
    for attribute in input.cloud.schema().attributes() {
        let name = attribute.name();
        if !attribute.storage().is_numeric()
            || attribute.storage() == StorageType::I8 && name == canonical::SCAN_ANGLE.name()
        {
            continue;
        }
        let (a, b) = (read.digest(name), own.digest(name));
        assert_eq!(a.sha256_sorted, b.sha256_sorted, "{name}, {warnings:?}");
    }

    // copc-reader.
    let mut other = CopcReader::open(Cursor::new(data)).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(other.header().number_of_points(), input.cloud.len() as u64);
    let mut read: Vec<[u64; 6]> = other
        .points(LodSelection::All, BoundsSelection::All)
        .unwrap()
        .map(|p| {
            let p = p.unwrap_or_else(|e| panic!("{e}"));
            [
                p.x.to_bits(),
                p.y.to_bits(),
                p.z.to_bits(),
                p.gps_time.unwrap().to_bits(),
                p.intensity.into(),
                p.point_source_id.into(),
            ]
        })
        .collect();
    let scaling = input.cloud.schema().coordinates();
    let mut own: Vec<[u64; 6]> = given
        .chunks_exact(len)
        .map(|r| {
            let of = |axis: usize| {
                let at = 4 * axis;
                let v = i32::from_le_bytes(r[at..at + 4].try_into().unwrap());
                scaling[axis].coordinate(v).to_bits()
            };
            let short = |at: usize| u16::from_le_bytes([r[at], r[at + 1]]).into();
            let time = u64::from_le_bytes(r[22..30].try_into().unwrap());
            [of(0), of(1), of(2), time, short(12), short(20)]
        })
        .collect();
    read.sort_unstable();
    own.sort_unstable();
    assert!(read == own, "copc-reader reads other points");
    report
}

/// The checker on files of others: those of PDAL and lasR meet every
/// assertion but those that their writers are known not to keep, and each
/// damage is found.
#[test]
fn the_assertions_on_files_of_others() {
    use Rule::*;
    let broken = |path: &str| -> Vec<Rule> { check(&bytes(path)).broken().into_iter().collect() };
    let of = |name: &str| broken(&made(name));
    // The density of PDAL is 147, none of those of `write_las`.
    for name in ["pdal-pdrf7", "pdal-pdrf8", "pdal-extra"] {
        assert_eq!(of(name), [Spacing], "{name}");
    }
    // PDAL sorts neither the points of a node nor the entries of a page.
    assert_eq!(broken(DATASET), [Order, Entries, Spacing]);
    // It chooses the node of a point, and the bounds, before it rounds the
    // coordinates.
    assert_eq!(of("coarse"), [Points, Ranges, Entries, Spacing]);
    // Those of `tools/reference/copc.py`, which writes the pointers of a
    // page after its nodes, and does not sort the points; those of the first are in their
    // order already.
    assert_eq!(of("pages"), [Entries]);
    assert_eq!(of("small"), [Order, Entries]);
    assert_eq!(of("clamped"), [Cube, Points, Order]);
    // lasR's writer says that its chunks, of any number of points, have 0, and
    // gives the entries in no order.
    assert_eq!(of("lasr"), [Laszip, Entries]);

    for (name, wanted) in [
        ("info-second", vec![Info]),
        ("node-left-out", vec![Chunks, Counts, Order, Entries]),
        (
            "node-left-out-of-a-page",
            vec![Chunks, Counts, Ranges, Order, Entries],
        ),
        ("parent-left-out", vec![Keys, Order, Entries]),
        ("foreign-node", vec![Pages, Points, Order, Entries]),
        ("nodes-swapped", vec![Points, Order, Entries]),
    ] {
        assert_eq!(of(&format!("damaged/{name}")), wanted, "{name}");
    }
    for (name, wanted) in [("page-cycle", Pages), ("page-beyond-the-file", PageSize)] {
        let found = of(&format!("damaged/{name}"));
        assert!(found.contains(&wanted), "{name}: {found:?}");
    }
}

/// Every assertion fails on a file of our own where one thing was changed.
#[test]
fn each_assertion_is_made() {
    let input = input(&format!("{FORMATS}/las1.4_pdrf6.las"));
    let data = input.copc(20, 2);
    assert_eq!(check(&data).holds().nodes[&[0; 4]].points, 20);
    let u64_at = |at: usize| u64::from_le_bytes(data[at..at + 8].try_into().unwrap()) as usize;
    let root = u64_at(429 + 40);
    let laszip = data
        .windows(14)
        .position(|w| w == b"laszip encoded")
        .unwrap()
        + 52;
    // The second entry is a node of depth 1, the last the deepest.
    let (second, last) = (root + 32, root + u64_at(429 + 48) - 32);
    for (rule, at, bytes) in [
        (Rule::Header, 24, vec![1, 3]),
        (Rule::Header, 107, vec![1]),
        (Rule::Header, 6, vec![0]),
        // Reserved bits, and one and the place of waveforms.
        (Rule::Header, 7, vec![0x80]),
        (Rule::Header, 6, vec![data[6] | 2]),
        (Rule::Header, 227, vec![1]),
        (Rule::Info, 375, vec![1]),
        (Rule::Laszip, laszip - 54, vec![1]),
        // Options, special records, and more items than the record holds.
        (Rule::Laszip, laszip + 8, vec![1]),
        (Rule::Laszip, laszip + 16, vec![0]),
        (Rule::Laszip, laszip + 24, vec![0]),
        (Rule::Laszip, laszip + 32, vec![0xFF; 2]),
        // The record cut: the length of its header.
        (Rule::Laszip, laszip - 34, vec![20]),
        (Rule::Spacing, 429 + 32, 7f64.to_le_bytes().to_vec()),
        // More points than any memory holds.
        (Rule::Chunks, root + 28, i32::MAX.to_le_bytes().to_vec()),
        // The version of the chunk table.
        (Rule::Chunks, u64_at(laszip + 40), vec![1]),
        (Rule::Info, 429 + 72, vec![1]),
        (Rule::Info, 429 + 159, vec![1]),
        (Rule::Info, 377, b"Copc".to_vec()),
        (Rule::Laszip, laszip, vec![2]),
        (Rule::Laszip, laszip + 12, vec![0; 4]),
        (Rule::Cube, 429 + 32, 0f64.to_le_bytes().to_vec()),
        (Rule::Cube, 429 + 24, 0.1f64.to_le_bytes().to_vec()),
        (Rule::Cube, 429, f64::NAN.to_le_bytes().to_vec()),
        (Rule::PageSize, 429 + 48, vec![1]),
        (Rule::PageSize, 429 + 40, vec![0; 8]),
        (Rule::Keys, second, vec![0; 16]),
        (Rule::Keys, second + 4, vec![2]),
        (Rule::Keys, last, vec![200]),
        (Rule::Pages, second + 28, vec![0xFF; 4]),
        (Rule::Chunks, second + 16, vec![0; 8]),
        (Rule::Chunks, second + 24, vec![1]),
        (Rule::Chunks, second + 28, vec![0; 4]),
        (Rule::Layout, 96, 1000u32.to_le_bytes().to_vec()),
        (Rule::Layout, 243, vec![2]),
        (Rule::Counts, 247, vec![99]),
        (Rule::Counts, 255, vec![99]),
        (Rule::Points, last + 4, vec![data[last + 4] ^ 1]),
        (Rule::Ranges, 179, vec![data[179] ^ 1]),
        (Rule::Ranges, 429 + 56, vec![data[429 + 56] ^ 1]),
        (Rule::Ranges, 429 + 64, vec![data[429 + 64] ^ 1]),
    ] {
        let mut changed = data.clone();
        changed[at..at + bytes.len()].copy_from_slice(&bytes);
        assert_ne!(changed, data, "{at}");
        let report = check(&changed);
        assert!(report.broken().contains(&rule), "{rule:?} {at}: {report:?}");
    }
    // Entries of a page that change places.
    let mut swapped = data.clone();
    swapped.copy_within(second..second + 32, second + 32);
    swapped[second..second + 32].copy_from_slice(&data[second + 32..second + 64]);
    assert_eq!(check(&swapped).broken(), BTreeSet::from([Rule::Entries]));
    // Bytes after the last record.
    let mut longer = data.clone();
    longer.push(0);
    assert_eq!(check(&longer).broken(), BTreeSet::from([Rule::Layout]));
}

/// The entry of a node moved into the page above, while that of its parent stays below:
/// the parent is there, but whoever reads the page of the node does not know it.
#[test]
fn a_parent_is_not_in_a_page_below() {
    let mut data = bytes(&made("pages"));
    let number =
        |data: &[u8], at: usize| u64::from_le_bytes(data[at..at + 8].try_into().unwrap()) as usize;
    assert_eq!(check(&data).broken(), BTreeSet::from([Rule::Entries]));
    let (root, size) = (number(&data, 429 + 40), number(&data, 429 + 48));
    let length = |data: &[u8], at: usize| {
        u32::from_le_bytes(data[at + 24..at + 28].try_into().unwrap()) as usize
    };
    // The page that ends where that of the root begins, by the pointer to it.
    let mut entries = (root..root + size).step_by(32);
    let pointer = entries.find(|&at| {
        data[at + 28..at + 32] == [0xFF; 4] && number(&data, at + 16) + length(&data, at) == root
    });
    let pointer = pointer.unwrap();
    let mut entries = (number(&data, pointer + 16)..root).step_by(32);
    // A node right below that of the page.
    let node = entries.find(|&at| data[at] == data[pointer] + 1).unwrap();
    // It becomes the last there, and then the first of the page of the root.
    let shorter = (length(&data, pointer) - 32) as u32;
    data[pointer + 24..pointer + 28].copy_from_slice(&shorter.to_le_bytes());
    data[node..root].rotate_left(32);
    data[429 + 40..429 + 48].copy_from_slice(&(root as u64 - 32).to_le_bytes());
    data[429 + 48..429 + 56].copy_from_slice(&(size as u64 + 32).to_le_bytes());
    let report = check(&data);
    let broken = BTreeSet::from([Rule::Keys, Rule::Entries]);
    assert_eq!(report.broken(), broken, "{report:?}");
}

/// Every byte of a file but those of its points, changed in two ways, and the
/// file cut at every length: a fault, not a panic, but for the bytes that
/// nothing in the file contradicts.
#[test]
fn each_byte_of_the_frame_is_looked_at() {
    let (input, plan) = scattered(3);
    let data = Tree::of(&input, &plan, 2, 1).write(&plan);
    assert!(check(&data).holds().records.len() > 1);
    let u64_at = |at: usize| u64::from_le_bytes(data[at..at + 8].try_into().unwrap()) as usize;
    let points = u32::from_le_bytes(data[96..100].try_into().unwrap()) as usize;
    let (table, evlr) = (u64_at(points), u64_at(235));
    // The info record is the first, and the LASzip record the last.
    let laszip = points - 54 - 40;
    let free = |at: usize, change: u8| match at {
        // The kind of the GPS times, which the report gives, and that of the
        // return numbers.
        6 => change == 1,
        // The source ID, the GUID, the names of the programs, the date.
        4..6 | 8..24 | 26..94 => true,
        // The last digits of the scales, the offsets and the cube, which move
        // no coordinate enough.
        131..155 => (at - 131) % 8 < 6,
        // Offsets of 0.
        155..179 => change == 1 || (at - 155) % 8 < 7,
        // The centre, within the room that its points have in the cube.
        429..453 => (at - 429) % 8 < 7,
        453..461 => at < 459,
        // The version of LASzip.
        _ if (laszip + 58..laszip + 62).contains(&at) => true,
        // The last bytes of what compresses the chunk table.
        _ if at < evlr => at + 4 >= evlr,
        _ => false,
    };
    // Descriptions.
    let is_text = |at: usize| {
        [375 + 22, laszip + 22, evlr + 28]
            .iter()
            .any(|&from| (from..from + 32).contains(&at))
    };
    for at in (0..points + 8).chain(table..data.len()) {
        for change in [0xFF, 0x01] {
            let mut changed = data.clone();
            changed[at] ^= change;
            let found = !check(&changed).faults.is_empty();
            assert!(found || is_text(at) || free(at, change), "{at} {change:#x}");
        }
    }
    for end in 0..data.len() {
        assert!(!check(&data[..end]).faults.is_empty(), "{end}");
    }
}

/// Every point format, extra bytes, every kind of CRS record, and records of
/// the source, extended ones among them.
#[test]
fn files_of_every_format_hold_their_points() {
    let mut paths: Vec<String> = Vec::new();
    for directory in ["formats", "extrabytes", "crs", "gps"] {
        let directory = format!("tests/data/synthetic/{directory}");
        for entry in std::fs::read_dir(golden::path(&directory)).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            if name.ends_with(".las") {
                paths.push(format!("{directory}/{name}"));
            }
        }
    }
    paths.push("tests/data/synthetic/pdrf6/dataset.las".into());
    // Whose own COPC records are not passed through.
    paths.push(DATASET.into());
    let (mut written, mut formats) = (0, BTreeSet::new());
    for path in &paths {
        println!("{path}");
        let input = input(path);
        let plan = match input.plan(&COPC) {
            Ok(plan) => plan,
            // Formats 6 to 8 hold a WKT alone, as in a LAZ file.
            Err(e) if e.to_string().contains("no WKT is known") => continue,
            Err(e) => panic!("{path}: {e}"),
        };
        let keep = (input.cloud.len() / 4).max(20);
        let data = Tree::of(&input, &plan, keep, 2).write(&plan);
        holds_the_points(&input, &plan, &data);
        written += 1;
        formats.insert(plan.las().format().id());
        let file = open_bytes(data).unwrap();
        // The records of the source, but the CRS, which is a WKT here.
        let evlrs = file.las().extended_records().unwrap();
        assert!(evlrs[0].is("copc", 1000));
        assert_eq!(evlrs.iter().filter(|r| r.is("copc", 1000)).count(), 1);
        if let Some(crs) = &input.crs {
            let read = file.las().crs().unwrap().unwrap();
            assert_eq!(read.info().horizontal, crs.info().horizontal, "{path}");
        }
    }
    assert_eq!(formats, BTreeSet::from([6, 7, 8]));
    assert!(written > 35, "{written} of {}", paths.len());
}

/// Waveforms are not kept (DM-4): of a source that has them the file holds no
/// place, no bit of the global encoding, no record and no packet.
#[test]
fn waveforms_are_left_out() {
    let mut data = bytes(&format!("{FORMATS}/las1.4_pdrf9.las"));
    let end = data.len() as u64;
    // They are in the file, and in another one.
    data[6] |= 0b110;
    data[227..235].copy_from_slice(&end.to_le_bytes());
    data[235..243].copy_from_slice(&end.to_le_bytes());
    data[243..247].copy_from_slice(&1u32.to_le_bytes());
    let mut record = [0; 60 + 100];
    record[2..11].copy_from_slice(b"LASF_Spec");
    record[18..20].copy_from_slice(&65535u16.to_le_bytes());
    record[20] = 100;
    record[60..].fill(7);
    data.extend(record);
    let input = Input::of(data);
    assert_eq!(
        input.header.records.iter().filter(|r| r.extended).count(),
        1
    );
    let plan = input.plan(&COPC).unwrap();
    assert_eq!(
        (plan.las().format().id(), plan.las().record_length()),
        (6, 30)
    );
    let data = Tree::of(&input, &plan, 20, 2).write(&plan);
    holds_the_points(&input, &plan, &data);
    let file = open_bytes(data).unwrap();
    let records = file.las().extended_records().unwrap();
    assert_eq!(records.len(), 1);
}

/// The range of the GPS times is that of all points: a time of 0 counts
/// (D392), and one that is not a number does not.
#[test]
fn a_gps_time_of_0_counts() {
    let mut input = input(&format!("{FORMATS}/las1.4_pdrf6.las"));
    let column = input.cloud.schema().find(canonical::GPS_TIME.name());
    let Some(AttributeId::Column(column)) = column else {
        panic!("no GPS time");
    };
    let mut range = |first: f64| {
        let ValuesMut::F64(times) = input.cloud.values_mut(column) else {
            panic!("GPS times that are no f64");
        };
        times[0] = first;
        let least = times[1..].iter().copied().fold(f64::INFINITY, f64::min);
        let data = input.copc(100, 0);
        check(&data).holds();
        let info = open_bytes(data).unwrap().info().gps_time();
        (info[0], least)
    };
    let (low, least) = range(0.0);
    assert!(low == 0.0 && least > 0.0, "{low} {least}");
    let (low, _) = range(-1.0);
    assert_eq!(low, -1.0);
}

#[test]
fn a_format_below_6_stands_for_the_one_with_its_fields() {
    let input = input(&format!("{FORMATS}/las1.2_pdrf3.las"));
    let format = |pdrf| {
        input
            .plan(&LasOptions { pdrf, ..COPC })
            .map(|p| p.las().format().id())
            .map_err(|e| e.to_string())
    };
    for (asked, given) in [
        (None, 7),
        (Some(0), 6),
        (Some(1), 6),
        (Some(2), 7),
        (Some(3), 7),
        (Some(6), 6),
        (Some(7), 7),
        (Some(8), 8),
    ] {
        assert_eq!(format(asked), Ok(given), "{asked:?}");
    }
    for asked in [4, 5, 9, 10] {
        let e = format(Some(asked)).unwrap_err();
        assert!(e.contains("wave packets"), "{e}");
    }
    assert!(format(Some(11)).unwrap_err().contains("0 to 10"));
    for version in [0, 2, 3, 5] {
        let e = input.plan(&LasOptions {
            version: Some(version),
            ..COPC
        });
        let e = e.unwrap_err().to_string();
        assert!(e.contains("is LAS 1.4"), "{e}");
    }
    let four = LasOptions {
        version: Some(4),
        ..COPC
    };
    assert_eq!(input.plan(&four).unwrap().las().version(), 4);
    let plain = LasOptions {
        compressed: false,
        ..COPC
    };
    assert!(input.plan(&plain).is_err());
}

/// The same bytes for any number of threads that encode, and for the records
/// of a node in any pieces. Another order of the nodes gives the same
/// hierarchy but for the places.
#[test]
fn the_bytes_do_not_depend_on_threads_and_pieces() {
    let input = input("tests/data/synthetic/pdrf6/dataset.las");
    let plan = input.plan(&COPC).unwrap();
    let tree = Tree::of(&input, &plan, 60, 3);
    let data = tree.write(&plan);
    let len = usize::from(plan.las().record_length());
    for (threads, piece) in [(1, 1), (3, 7), (8, 1000)] {
        let next = std::sync::atomic::AtomicUsize::new(0);
        let done = std::sync::Mutex::new(vec![None; tree.nodes.len()]);
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some((key, records)) = tree.nodes.get(i) else {
                            break;
                        };
                        let mut node = plan.node(*key).unwrap();
                        for r in records.chunks(piece * len) {
                            node.add(r).unwrap();
                        }
                        done.lock().unwrap()[i] = Some(node.end().unwrap());
                    }
                });
            }
        });
        let nodes = done.into_inner().unwrap().into_iter().map(Option::unwrap);
        assert!(tree.try_write(&plan, nodes).unwrap().0 == data, "{threads}");
    }
    let mut turned = Tree::of(&input, &plan, 60, 3);
    turned.nodes.reverse();
    let other = turned.write(&plan);
    assert!(other != data && other.len() == data.len());
    let (a, b) = (check(&data).holds(), check(&other).holds());
    assert_eq!(a.records, b.records);
}

/// More nodes than a page holds, down to depth 6, in several pages.
/// The file stays in the directory of the tests, for other programs.
#[test]
#[ignore = "takes long unoptimised"]
fn a_large_hierarchy_is_in_pages() {
    let (input, plan) = scattered(5_000);
    let tree = Tree::of(&input, &plan, 1, 6);
    assert!(tree.nodes.len() > 4096, "{}", tree.nodes.len());
    let data = tree.write(&plan);
    let report = holds_the_points(&input, &plan, &data);
    assert!(report.pages.len() > 1, "{:?}", report.pages);
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pages.copc.laz");
    std::fs::write(path, data).unwrap();
}

/// Points without a pattern in a cube of 1 km.
fn scattered(points: usize) -> (Input, CopcPlan) {
    let s = Scaling::new(0.01, 0.0).unwrap();
    let mut schema = Schema::new(s, s, s);
    schema.push(canonical::RETURN_NUMBER).unwrap();
    let mut cloud = PointCloud::new(schema, points);
    let mut seed = 0x9E37_79B9u32;
    for axis in 0..3 {
        if let ValuesMut::I32(v) = cloud.values_mut(axis) {
            for v in v {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                *v = (seed % 100_000) as i32;
            }
        }
    }
    if let ValuesMut::U8(v) = cloud.values_mut(3) {
        v.fill(1);
    }
    let input = Input::made(cloud);
    let plan = input.plan(&COPC).unwrap();
    (input, plan)
}

const UNIT: Octree = Octree {
    center: [500.0; 3],
    halfsize: 500.0,
    spacing: 1000.0 / 128.0,
};

/// A file without a point: a root of no point, bounds and times of 0.
#[test]
fn a_file_without_a_point_has_an_empty_root() {
    let (input, plan) = scattered(0);
    let writer = CopcWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
    let (out, written) = writer.finish(&UNIT, 0).unwrap();
    let data = out.into_inner();
    assert_eq!((written.points, written.bounds), (0, [0.0; 6]));
    let report = holds_the_points(&input, &plan, &data);
    assert_eq!(report.pages, [1]);
    let root = report.nodes[&[0; 4]];
    assert_eq!((root.start, root.size, root.points), (0, 0, 0));
}

/// One node of many points that are all the same, the densest chunk there is:
/// the readers still take it (D43).
#[test]
fn a_node_of_identical_points_is_read() {
    let (one, _) = scattered(1);
    let mut cloud = PointCloud::new(one.cloud.schema().clone(), 100_000);
    if let ValuesMut::U8(v) = cloud.values_mut(3) {
        v.fill(1);
    }
    let input = Input::made(cloud);
    let data = input.copc(1_000_000, 0);
    let file = open_bytes(data).unwrap();
    let nodes = file.list(&Query::default()).unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(Points::read(&file, &nodes, None).len(), 100_000);
}

fn encode(plan: &CopcPlan, at: VoxelKey, records: &[u8]) -> EncodedNode {
    Tree::encode(plan, at, records)
}

/// What the caller may get wrong is an error, and the file is not finished.
#[test]
fn faults_of_the_octree_are_refused() {
    let (input, plan) = scattered(2);
    let len = usize::from(plan.las().record_length());
    // Both in the root; the first alone at 1-0-0-0.
    let mut records = input.records(&plan);
    records[..12].fill(0);
    records[len..len + 12].copy_from_slice(&[99_999i32.to_le_bytes(); 3].concat());
    let (first, second) = records.split_at(len);
    let start = || CopcWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
    let root = encode(&plan, VoxelKey::ROOT, second);
    let refused = |result: Result<(), Error>, what: &str| {
        let e = result.unwrap_err().to_string();
        assert!(e.contains(what) && e.contains("out.copc.laz"), "{e}");
    };
    let finish = |w: CopcWriter<_>, octree: &Octree, points| w.finish(octree, points).map(|_| ());

    // Sound: the corner of the cube is in it.
    let mut w = start();
    w.write(&encode(&plan, key(1, 0, 0, 0), first)).unwrap();
    w.write(&root).unwrap();
    assert!(w.held() > 0);
    finish(w, &UNIT, 2).unwrap();

    // A key twice, after which the file cannot be finished.
    let mut w = start();
    w.write(&root).unwrap();
    refused(w.write(&root), "0-0-0-0 was given twice");
    refused(finish(w, &UNIT, 1), "could not be written");

    // A node of another plan.
    let other = input.plan(&COPC).unwrap();
    let foreign = encode(&other, VoxelKey::ROOT, second);
    refused(start().write(&foreign), "another file");

    // A point outside the cube of its node, along one axis alone, and one
    // step of the scale beyond the edge.
    let mut w = start();
    w.write(&encode(&plan, key(1, 0, 0, 0), second)).unwrap();
    refused(finish(w, &UNIT, 1), "1-0-0-0");
    for axis in 0..3 {
        for (stored, sound) in [(50_000i32, true), (50_001, false)] {
            let mut moved = first.to_vec();
            moved[4 * axis..4 * axis + 4].copy_from_slice(&stored.to_le_bytes());
            let mut w = start();
            w.write(&encode(&plan, key(1, 0, 0, 0), &moved)).unwrap();
            assert_eq!(finish(w, &UNIT, 1).is_ok(), sound, "{axis} {stored}");
        }
    }

    // Points that never came.
    let mut w = start();
    w.write(&root).unwrap();
    refused(finish(w, &UNIT, 2), "1 points were written, and 2");

    // No octree.
    for octree in [
        Octree {
            halfsize: 0.0,
            ..UNIT
        },
        Octree {
            halfsize: -500.0,
            ..UNIT
        },
        Octree {
            halfsize: f64::INFINITY,
            ..UNIT
        },
        Octree {
            halfsize: f64::MAX,
            ..UNIT
        },
        Octree {
            spacing: 0.0,
            ..UNIT
        },
        Octree {
            spacing: f64::NAN,
            ..UNIT
        },
        Octree {
            center: [f64::NAN, 0.0, 0.0],
            ..UNIT
        },
        Octree {
            center: [0.0, 0.0, 1e300],
            ..UNIT
        },
    ] {
        refused(finish(start(), &octree, 0), "octree has no cube");
    }

    // Nodes that are none.
    for at in [
        key(32, 0, 0, 0),
        key(0, 1, 0, 0),
        key(3, 0, 8, 0),
        key(3, 0, 0, u32::MAX),
    ] {
        refused(plan.node(at).map(|_| ()), "names no node");
    }
    let deepest = (1 << 31) - 1;
    plan.node(key(31, deepest, deepest, deepest)).unwrap();
    let node = plan.node(VoxelKey::ROOT).unwrap();
    refused(node.end().map(|_| ()), "without a point");
    let mut node = plan.node(VoxelKey::ROOT).unwrap();
    refused(node.add(&first[1..]), "whole number of records");

    // The writer of LAZ files, whose file would be no COPC file.
    let e = LasWriter::create(plan.las(), Cursor::new(Vec::new())).unwrap_err();
    assert!(e.to_string().contains("octree"), "{e}");
    // An output that is not empty.
    assert!(CopcWriter::create(&plan, Cursor::new(vec![0])).is_err());
}

/// An output with room for some bytes.
#[derive(Debug)]
struct Full(Cursor<Vec<u8>>, u64);

impl Write for Full {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.0.position() + bytes.len() as u64 > self.1 {
            return Err(std::io::ErrorKind::StorageFull.into());
        }
        self.0.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Seek for Full {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.0.seek(to)
    }
}

/// Whatever byte a full disk stops at, there is an error, and until the file
/// is finished it says that it holds no point.
#[test]
fn a_full_disk_is_an_error_at_any_byte() {
    let input = input(&format!("{FORMATS}/las1.4_pdrf6.las"));
    let plan = input.plan(&COPC).unwrap();
    let tree = Tree::of(&input, &plan, 20, 2);
    let whole = tree.write(&plan);
    let nodes: Vec<EncodedNode> = tree
        .nodes
        .iter()
        .map(|(k, r)| Tree::encode(&plan, *k, r))
        .collect();
    let write = |room: usize| -> Result<Vec<u8>, Error> {
        let out = Full(Cursor::new(Vec::new()), room as u64);
        let mut writer = CopcWriter::create(&plan, out)?;
        for node in &nodes {
            writer.write(node)?;
        }
        let (out, _) = writer.finish(&tree.octree, tree.points)?;
        Ok(out.0.into_inner())
    };
    for room in (0..whole.len()).step_by(97).chain([whole.len() - 1]) {
        assert!(matches!(write(room), Err(Error::Output { .. })), "{room}");
    }
    assert!(write(whole.len()).unwrap() == whole);

    let mut out = Cursor::new(Vec::new());
    let mut writer = CopcWriter::create(&plan, &mut out).unwrap();
    nodes.iter().for_each(|n| writer.write(n).unwrap());
    drop(writer);
    let data = out.into_inner();
    assert_eq!(data[247..375], [0; 128]);
    assert_eq!(data[429..589], [0; 160]);
}

/// The files of `tests/golden/written`, and the points they are made from.
fn files() -> Vec<(String, Input, Vec<u8>)> {
    let mut out = Vec::new();
    for (name, path) in [
        ("pdrf6", "formats/las1.4_pdrf6.las"),
        ("pdrf7", "formats/las1.4_pdrf7.las"),
        ("pdrf8", "formats/las1.4_pdrf8.las"),
        ("extra", "extrabytes/all_types.las"),
        ("crs", "crs/wkt2_compound.las"),
        ("dataset", "pdrf6/dataset.las"),
    ] {
        let input = input(&format!("tests/data/synthetic/{path}"));
        let data = input.copc(20, 3);
        out.push((format!("copc_{name}.copc.laz"), input, data));
    }
    let (input, plan) = scattered(0);
    let data = Tree::of(&input, &plan, 1, 0).write(&plan);
    out.push(("copc_empty.copc.laz".into(), input, data));
    out
}

/// Writes them again: run by hand, see the module.
#[test]
#[ignore = "writes tests/golden/written"]
fn write_the_written_files() {
    for (name, _, data) in files() {
        std::fs::write(golden::path(&format!("tests/golden/written/{name}")), data).unwrap();
    }
}

/// `laszip`, PDAL and lasR read every point of the files, and LAStools'
/// `lasinfo` finds nothing in them.
#[test]
fn other_programs_read_what_the_writer_wrote() {
    let directory = golden::path("tests/golden/written");
    let mut compared = [0; 3];
    for (name, input, data) in files() {
        // The bytes, but the version of lasrust in the header.
        let committed = std::fs::read(directory.join(&name)).unwrap();
        assert_eq!(committed.len(), data.len(), "{name}");
        assert!(committed[..58] == data[..58] && committed[90..] == data[90..]);
        let read = golden::json(&directory.join(format!("{name}.json")));
        let digest = golden::sha256::hex(&golden::sha256::sha256(&committed));
        assert_eq!(read["sha256"], digest, "{name}");
        for c in read["lasinfo"]["complaints"].as_array().unwrap() {
            // Of the source: a type that LAS 1.4 calls so.
            assert!(c.as_str().unwrap().contains("is deprecated"), "{name}: {c}");
        }
        // What our reader reads is what the source holds (`holds_the_points`).
        let file = open_bytes(data).unwrap();
        let own = Points::read(&file, &file.list(&Query::default()).unwrap(), None);
        assert_eq!(own.len(), input.cloud.len());
        let programs = [
            &read["laszip"]["points"],
            &read["pdal"],
            &read["lasr"]["points"],
        ];
        for (i, points) in programs.into_iter().enumerate() {
            if i == 2 && own.len() == 0 {
                // lasR leaves a file without points out, and finds no other.
                let error = read["lasr"]["error"].as_str().unwrap();
                assert!(error.contains("There is no file to read"), "{error}");
                continue;
            }
            assert_eq!(points["count"], own.len(), "{name} {i}");
            for (attribute, expected) in points["attributes"].as_object().unwrap() {
                // lasR clamps these (V15, V29).
                let clamped = ["ReturnNumber", "NumberOfReturns", "PointSourceID"];
                if i == 2 && clamped.contains(&attribute.as_str()) {
                    continue;
                }
                let digest = if expected["kind"] == "value" {
                    // The values, not what is stored of them.
                    let floats = |c| golden::attribute_floats(c, attribute).unwrap();
                    let values: Vec<f64> = own.clouds.iter().flat_map(floats).collect();
                    golden::Digest::of_floats(&values)
                } else {
                    own.digest(attribute)
                };
                if own.len() > 0 {
                    let expected = &expected["sha256_sorted"];
                    assert_eq!(*expected, digest.sha256_sorted, "{name} {i} {attribute}");
                    compared[i] += 1;
                }
            }
        }
    }
    assert!(compared.iter().all(|&n| n > 60), "{compared:?}");
}
