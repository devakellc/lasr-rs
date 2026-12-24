//! One pass over the points of a LAZ file (D44, EN-27, IO-29) by
//! [`UnitCursor`]: in batches of any size, with the chunk table removed or
//! damaged, the points that the file gives with its table; what it asks of a
//! file and of a server; cut files; and the bound on what is held of a unit
//! (EN-42). `tests/lax/reads.rs` reads through an index, and
//! `tests/laz_memory.rs` measures the memory.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use lasr_core::cloud::PointCloud;
use lasr_io::las::{Decoded, LasFile, Selection, UnitCursor};
use lasr_io::{Error, Location, MemorySource};

use super::laz_reads::{made, made_bytes, names, set_table_offset, table_offset};
use super::partial::{Counting, same_points};
use super::{golden, open_bytes, read_all};

/// Every LAZ file under `tests/golden/laz/made` whose chunks hold a fixed
/// number of points, by its name there.
fn fixed_chunks() -> Vec<String> {
    let mut out = Vec::new();
    for writer in [
        "laszip-chunk25",
        "laszip-chunk30",
        "laszip-items",
        "laszip-two-chunks",
        "pdal",
        "pdal-two-chunks",
    ] {
        let dir = golden::path(&format!("tests/golden/laz/made/{writer}"));
        for entry in std::fs::read_dir(dir).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            if name.ends_with(".laz") {
                out.push(format!("{writer}/{name}"));
            }
        }
    }
    out.sort();
    out
}

fn start_of_points(data: &[u8]) -> usize {
    u32::from_le_bytes(data[96..100].try_into().unwrap()) as usize
}

/// The file as an interrupted compressor leaves it: without chunk table.
pub(super) fn interrupted(mut data: Vec<u8>) -> Vec<u8> {
    data.truncate(table_offset(&data));
    let start = start_of_points(&data) as i64;
    set_table_offset(&mut data, start);
    data
}

/// The same file without its table, or with one that cannot be used, each way
/// that LASzip then reads it one chunk after the other.
fn without_table(data: &[u8]) -> Vec<(&'static str, Vec<u8>)> {
    let table = table_offset(data);
    let with = |edit: &dyn Fn(&mut Vec<u8>)| {
        let mut data = data.to_vec();
        edit(&mut data);
        data
    };
    vec![
        ("interrupted", interrupted(data.to_vec())),
        ("missing", data[..table].to_vec()),
        ("cut", data[..table + 9].to_vec()),
        ("zero", with(&|d| set_table_offset(d, 0))),
        (
            "beyond",
            with(&|d| set_table_offset(d, data.len() as i64 + 1000)),
        ),
        ("version", with(&|d| d[table] = 1)),
    ]
}

/// The points of the only unit of a file in batches of `size`, compared with
/// those of `whole`.
fn compare_batches(file: &Arc<LasFile>, selection: &Selection, size: u64, whole: &PointCloud) {
    let unit = &file.units().unwrap().unwrap()[0];
    let selected = Arc::new(file.select(selection));
    let mut cursor = UnitCursor::new(Arc::clone(file), unit, selected, size).unwrap();
    let mut next = 0;
    while let Some(batch) = cursor.next_batch().unwrap() {
        let end = file.point_count().min(next + size.min(file.point_count()));
        assert_eq!(batch.records, vec![next..end], "{}", file.location());
        assert_eq!(batch.points.len() as u64, end - next);
        same_points(&batch.points, whole, next as usize..end as usize);
        next = end;
    }
    assert_eq!(next, file.point_count(), "{}", file.location());
    // It stays at its end.
    assert!(cursor.next_batch().unwrap().is_none());
}

/// Each file with its table broken in one of the ways, in batches of one size,
/// both by its place in the list, so that every way meets several sizes.
#[test]
fn files_without_their_table_give_the_points_they_give_with_it() {
    without_tables(false);
}

/// Each file, with its table broken in every way, those of 50,005 points in one,
/// and in batches of each size.
/// Not a file of lasR: it bears the name by which the full check and the nightly
/// job run the tests that are too long for each change.
#[test]
#[ignore = "takes half a minute"]
fn large_fixtures_made_here_every_file_without_its_table() {
    without_tables(true);
}

fn without_tables(all: bool) {
    const SIZES: [u64; 5] = [7, 4_096, 16_384, u64::MAX, 1];
    let files = fixed_chunks();
    assert!(files.len() > 60, "{}", files.len());
    let one = |k: usize, name: &str| {
        let with = made(name);
        // Of the four files of 50,005 points in two chunks, those of laszip are
        // read, in batches of 16,384.
        let long = with.point_count() > 10_000;
        if !all && long && name.starts_with("pdal") {
            return;
        }
        let whole = read_all(&with);
        let data = made_bytes(name);
        // Those of laszip's compressor 1 never have a table.
        let has_table = !with.units().unwrap().unwrap()[0].is_sequential();
        assert_eq!(has_table, !name.contains(".c1-"), "{name}");
        let files = if has_table {
            without_table(&data)
        } else {
            vec![("as it is", data)]
        };
        for (i, (what, data)) in files.into_iter().enumerate() {
            let file = Arc::new(open_bytes(&format!("{name} {what}"), data).unwrap());
            assert!(file.units().unwrap().unwrap()[0].is_sequential());
            if (!all || long) && has_table && i != k % 6 {
                continue;
            }
            for size in SIZES {
                if all || size == SIZES[if long { 2 } else { k % 5 }] {
                    compare_batches(&file, &Selection::all(), size, &whole);
                }
            }
            if !all && (long || !k.is_multiple_of(4)) {
                continue;
            }
            // Half the attributes: layers are skipped (IO-30).
            let some = names(&file).into_iter().step_by(2);
            compare_batches(&file, &Selection::of(some), 11, &whole);
        }
    };
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let k = next.fetch_add(1, Relaxed);
                    let Some(name) = files.get(k) else { return };
                    one(k, name);
                }
            });
        }
    });
}

#[test]
fn a_chunk_of_a_table_is_read_in_batches_too() {
    for name in fixed_chunks().iter().step_by(5) {
        let file = Arc::new(made(name));
        let whole = read_all(&file);
        let selected = Arc::new(file.select(&Selection::all()));
        for unit in file.units().unwrap().unwrap() {
            let mut cursor =
                UnitCursor::new(Arc::clone(&file), unit, Arc::clone(&selected), 8).unwrap();
            let mut next = unit.records().start;
            while let Some(batch) = cursor.next_batch().unwrap() {
                let end = unit.records().end.min(next + 8);
                assert_eq!(batch.records, vec![next..end]);
                same_points(&batch.points, &whole, next as usize..end as usize);
                next = end;
            }
            assert_eq!(next, unit.records().end);
        }
    }
}

/// Bytes that no compressor shrinks.
fn noise(state: &mut u64) -> u8 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    (*state >> 32) as u8
}

/// A LAZ file of `count` points of random bytes in chunks of `chunk`: of
/// format 1 or 6 with `extra` extra bytes, which take about as many bytes
/// compressed as they are long.
fn large(format: u8, extra: u16, count: u32, chunk: u32) -> Vec<u8> {
    let (data, vlr, size) = header(format, extra, count, chunk);
    let start = data.len() as u64;
    let mut state = 0x9E37_79B9_7F4A_7C15;
    let mut records: Vec<u8> = (0..count as usize * size)
        .map(|_| noise(&mut state))
        .collect();
    for record in records.chunks_exact_mut(size) {
        // One return of one, and for format 6 one scanner channel, as LASzip
        // needs them sound.
        if format == 6 {
            record[14] = 0x11;
            record[15] = 0;
        } else {
            record[14] = 0x09;
        }
    }
    let mut out = std::io::Cursor::new(data);
    out.set_position(start);
    let mut compressor = laz::LasZipCompressor::new(out, vlr).unwrap();
    compressor.compress_many(&records).unwrap();
    compressor.done().unwrap();
    compressor.into_inner().into_inner()
}

/// The points of a chunk of [`layered`].
const POINTS: u32 = 100;

/// A LAZ file of format 6 with one extra byte, without chunk table, whose
/// `chunks` chunks are of `length` bytes each and cost nearly nothing to
/// decode: 100 points that are all as the first, whose X is the number of the
/// chunk, and a layer of the extra byte that is nearly the whole of it.
fn layered(chunks: u32, length: usize) -> Vec<u8> {
    let (mut data, _, size) = header(6, 1, chunks * POINTS, POINTS);
    let start = data.len() as i64;
    data.extend(start.to_le_bytes());
    for chunk in 0..chunks {
        let end = data.len() + length;
        let mut first = vec![0; size];
        first[..4].copy_from_slice(&chunk.to_le_bytes());
        first[14] = 0x11;
        data.extend(first);
        data.extend(POINTS.to_le_bytes());
        // The layer of X and Y, eight without bytes, and that of the extra byte.
        let layers = length - size - 4 - 4 * 10;
        data.extend(4096u32.to_le_bytes());
        data.extend([0; 4 * 8]);
        data.extend((layers as u32 - 4096).to_le_bytes());
        data.resize(end, 0);
    }
    data
}

/// Reads such a file to its end, and checks that each chunk came once.
fn read_layered(cursor: &mut UnitCursor, chunks: u32) {
    let mut next = 0;
    while let Some(batch) = cursor.next_batch().unwrap() {
        check_layered(&batch.points, &mut next);
    }
    assert_eq!(next, chunks * POINTS);
}

fn check_layered(points: &PointCloud, next: &mut u32) {
    for &x in points.x() {
        assert_eq!(x, (*next / POINTS) as i32);
        *next += 1;
    }
}

/// The header of a LAZ file and its LASzip record, that record, and the length
/// of a point record.
fn header(format: u8, extra: u16, count: u32, chunk: u32) -> (Vec<u8>, laz::LazVlr, usize) {
    let (source, header, size) = match format {
        1 => ("las1.2_pdrf1.las", 227, 28),
        _ => ("las1.4_pdrf6.las", 375, 30),
    };
    let mut data = super::bytes(&format!("synthetic/formats/{source}"))[..header].to_vec();
    let vlr = laz::LazVlrBuilder::default()
        .with_point_format(format, extra)
        .unwrap()
        .with_fixed_chunk_size(chunk)
        .build();
    let mut record = Vec::new();
    vlr.write_to(&mut record).unwrap();
    let start = (header + 54 + record.len()) as u32;
    data[96..100].copy_from_slice(&start.to_le_bytes());
    data[100..104].copy_from_slice(&1u32.to_le_bytes());
    data[104] = 0x80 | format;
    let size = size + extra;
    data[105..107].copy_from_slice(&size.to_le_bytes());
    let size = usize::from(size);
    if format == 1 {
        data[107..111].copy_from_slice(&count.to_le_bytes());
    } else {
        data[247..255].copy_from_slice(&u64::from(count).to_le_bytes());
    }
    data.extend([0, 0]);
    data.extend(*b"laszip encoded\0\0");
    data.extend(22204u16.to_le_bytes());
    data.extend((record.len() as u16).to_le_bytes());
    data.extend([0u8; 32]);
    data.extend(&record);
    (data, vlr, size)
}

/// The ranges of the points of `data`, one after the other and each byte once.
fn read_once(reads: &[std::ops::Range<u64>], data: &[u8]) {
    let (first, length) = (start_of_points(data) as u64 + 8, data.len() as u64);
    assert_eq!(reads.first().unwrap().start, first);
    assert_eq!(reads.last().unwrap().end, length);
    assert!(reads.windows(2).all(|r| r[0].end == r[1].start));
    assert_eq!(reads.len() as u64, (length - first).div_ceil(1 << 20));
}

#[test]
fn a_local_file_is_read_once_a_mebibyte_at_a_time() {
    // Points one after the other, decoded across the ranges.
    let data = large(1, 200, 5_000, 1_500);
    let whole = read_all(&open_bytes("whole", data.clone()).unwrap());
    let data = interrupted(data);
    assert!(data.len() > 1 << 20, "{}", data.len());
    let source = Counting::new("large.laz", data.clone());
    let file = Arc::new(LasFile::open(source.clone()).unwrap());
    file.units().unwrap();
    source.clear();
    let unit = &file.units().unwrap().unwrap()[0];
    let selected = Arc::new(file.select(&Selection::all()));
    let mut cursor = UnitCursor::new(Arc::clone(&file), unit, selected, 700).unwrap();
    let mut next = 0;
    loop {
        // Only `fetch` reads: a thread of the pool never waits (EN-19).
        let reads = source.reads();
        let decoded = cursor.decode().unwrap();
        assert_eq!(source.reads(), reads, "`decode` read the file");
        match decoded {
            Decoded::Batch(batch) => {
                let end = next + batch.points.len();
                same_points(&batch.points, &whole, next..end);
                next = end;
            }
            Decoded::NeedsBytes => cursor.fetch().unwrap(),
            Decoded::End => break,
        }
    }
    assert_eq!(next, whole.len());
    read_once(&source.clear(), &data);

    // Layers, in chunks longer than a range and across them.
    let data = layered(4, 1_500_000);
    let source = Counting::new("layers.laz", data.clone());
    let file = Arc::new(LasFile::open(source.clone()).unwrap());
    let unit = &file.units().unwrap().unwrap()[0];
    for (size, names) in [
        (30, Selection::all()),
        (1_000, Selection::of(["Intensity"])),
    ] {
        source.clear();
        let selected = Arc::new(file.select(&names));
        let mut cursor = UnitCursor::new(Arc::clone(&file), unit, selected, size).unwrap();
        read_layered(&mut cursor, 4);
        read_once(&source.clear(), &data);
    }
    // A read of the first points stops there.
    let part = file.read(10..50, &file.select(&Selection::all())).unwrap();
    assert_eq!(part.x(), [0; 40]);
    assert_eq!(source.clear().len(), 2);
}

/// D42: the count of the header ends within a chunk, which is sound and holds
/// more points. Its end is then not looked at, in batches and when the chunk is
/// longer than may be held as when it is read whole.
#[test]
fn a_chunk_that_the_count_of_the_header_cuts() {
    for name in [
        "laszip-chunk25/formats_las1.2_pdrf1.laz",
        "laszip-chunk25/formats_las1.4_pdrf6.laz",
    ] {
        let whole = read_all(&made(name));
        for count in [10u32, 25, 30] {
            let mut data = made_bytes(name);
            if name.contains("pdrf6") {
                // The older count is not used then.
                data[107..111].fill(0);
                data[247..255].copy_from_slice(&u64::from(count).to_le_bytes());
            } else {
                data[107..111].copy_from_slice(&count.to_le_bytes());
            }
            let file = Arc::new(open_bytes(name, data).unwrap());
            assert_eq!(file.point_count(), u64::from(count));
            let units = file.units().unwrap().unwrap().to_vec();
            let selected = Arc::new(file.select(&Selection::all()));
            let mut next = 0;
            for unit in &units {
                let mut cursor =
                    UnitCursor::new(Arc::clone(&file), unit, Arc::clone(&selected), 4).unwrap();
                while let Some(batch) = cursor.next_batch().unwrap() {
                    let end = next + batch.points.len();
                    same_points(&batch.points, &whole, next..end);
                    next = end;
                }
            }
            assert_eq!(next, count as usize, "{name}");
            if name.contains("pdrf1.") {
                // The units are listed: the bound is that of a chunk.
                let file = Arc::into_inner(file).unwrap().with_max_unit_bytes(10);
                let part = file.read(0..u64::from(count), &selected).unwrap();
                same_points(&part, &whole, 0..count as usize);
            }
        }
    }
}

/// The points before the cut come, and then an error that names the file: on
/// a file cut within its points, at any byte.
#[test]
fn a_cut_file_gives_its_points_up_to_the_cut_and_an_error() {
    for name in [
        "laszip-chunk30/formats_las1.2_pdrf3.laz",
        "laszip-chunk30/formats_las1.4_pdrf7.laz",
    ] {
        let whole = read_all(&made(name));
        let data = interrupted(made_bytes(name));
        let first = start_of_points(&data) + 8;
        let mut most = 0;
        for end in (first..data.len()).step_by(13) {
            let file = Arc::new(open_bytes(name, data[..end].to_vec()).unwrap());
            let units = match file.units() {
                Ok(units) => units.unwrap(),
                Err(error) => {
                    assert!(error.to_string().contains(name), "{error}");
                    continue;
                }
            };
            let selected = Arc::new(file.select(&Selection::all()));
            let mut cursor = UnitCursor::new(Arc::clone(&file), &units[0], selected, 10).unwrap();
            let mut next = 0;
            let error = loop {
                match cursor.next_batch() {
                    Ok(Some(batch)) => {
                        same_points(&batch.points, &whole, next..next + batch.points.len());
                        next += batch.points.len();
                    }
                    Ok(None) => panic!("{name}, cut at {end}: read whole"),
                    Err(error) => break error,
                }
            };
            assert!(matches!(error, Error::InvalidLas { .. }), "{error}");
            assert!(error.to_string().contains(name), "{error}");
            assert!(!error.concerns_run());
            // And only errors after it.
            assert!(cursor.next_batch().is_err());
            most = most.max(next);
        }
        assert!(most > whole.len() / 2, "{name}: {most}");
    }
}

/// EN-42: a chunk longer than may be held of a unit is read in pieces when
/// its points are coded one after the other, and is an error that names it
/// and its length when its layers must be held together.
#[test]
fn a_chunk_longer_than_may_be_held() {
    for format in [1, 6] {
        let data = large(format, 0, 5_000, 4_000);
        let whole = read_all(&open_bytes("whole", data.clone()).unwrap());
        for (data, sequential) in [(data.clone(), false), (interrupted(data), true)] {
            let source = Counting::new("large.laz", data);
            let file = LasFile::open(source.clone()).unwrap();
            let file = file.with_max_unit_bytes(64 << 10);
            let all = file.select(&Selection::all());
            let units = file.units().unwrap().unwrap();
            assert_eq!(units[0].is_sequential(), sequential);
            source.clear();
            let read = file.read(0..5_000, &all);
            let asked = source.clear();
            assert!(asked.iter().all(|r| r.end - r.start <= 1 << 20));
            if format == 1 {
                same_points(&read.unwrap(), &whole, 0..5_000);
                continue;
            }
            let error = read.unwrap_err();
            assert!(matches!(error, Error::UnitTooLarge { .. }), "{error}");
            // Not a unit to be left out: the file may be sound.
            assert!(error.concerns_run());
            let text = error.to_string();
            assert!(text.contains("large.laz"), "{text}");
            assert!(text.contains("the chunk of 4000 points, bytes"), "{text}");
            assert!(text.contains("more than the 65536 bytes"), "{text}");
            // Told from its first bytes.
            assert_eq!(asked.len(), 1, "{asked:?}");
            // With room for the longest chunk it is read.
            let file = file.with_max_unit_bytes(256 << 10);
            same_points(&file.read(0..5_000, &all).unwrap(), &whole, 0..5_000);
        }
    }
}

/// EN-42: a table that counts more chunks than may be listed is an error, not
/// a reason to read the file without it: what a file gives does not depend on
/// the memory of the machine.
#[test]
fn a_table_whose_list_is_longer_than_may_be_held() {
    let name = "laszip-chunk25/formats_las1.4_pdrf8.laz";
    let count = made(name).units().unwrap().unwrap().len();
    assert!(count >= 4);
    let open = |most| {
        let file = open_bytes(name, made_bytes(name)).unwrap();
        file.with_max_unit_bytes(most)
    };
    let error = open(100).units().unwrap_err();
    assert!(matches!(error, Error::ChunksTooMany { .. }), "{error}");
    assert!(error.concerns_run());
    let text = error.to_string();
    assert!(text.contains(name), "{text}");
    assert!(text.contains(&format!("counts {count} chunks")), "{text}");
    assert_eq!(open(4_096).units().unwrap().unwrap().len(), count);
}

#[test]
fn what_a_cursor_refuses() {
    let file = Arc::new(made("laszip-chunk30/formats_las1.4_pdrf6.laz"));
    let other = made("laszip-chunk30/formats_las1.4_pdrf6.laz");
    let unit = &file.units().unwrap().unwrap()[0];
    let foreign = Arc::new(other.select(&Selection::all()));
    assert!(UnitCursor::new(Arc::clone(&file), unit, foreign, 10).is_err());
    let las = Arc::new(super::open("synthetic/formats/las1.4_pdrf6.las"));
    let selected = Arc::new(las.select(&Selection::all()));
    assert!(UnitCursor::new(Arc::clone(&las), unit, selected, 10).is_err());
}

/// D74: a file made from its header gives what the opened one gives, without
/// a read before its points.
#[test]
fn a_file_made_from_its_header() {
    for name in [
        "laszip-chunk30/formats_las1.4_pdrf7.laz",
        "laszip-chunk30/extrabytes_all_types.laz",
        "laszip-chunk30/formats_las1.2_pdrf3.laz",
    ] {
        let data = made_bytes(name);
        let first = open_bytes(name, data.clone()).unwrap();
        let header = first.file_header();
        assert!(header.held_bytes() > 100 && header.held_bytes() < 16 << 10);
        let source = Counting::new(name, data.clone());
        let again = LasFile::from_header(source.clone(), &header).unwrap();
        assert_eq!(again.header(), first.header());
        assert_eq!(again.records(), first.records());
        assert_eq!(again.schema(), first.schema());
        assert_eq!(again.warnings(), first.warnings());
        assert_eq!(source.clear(), []);
        assert_eq!(read_all(&again), read_all(&first));
        // The units, once listed, come with the header.
        let source = Counting::new(name, data.clone());
        let third = LasFile::from_header(source.clone(), &first.file_header()).unwrap();
        assert_eq!(third.units().unwrap(), first.units().unwrap());
        assert_eq!(source.clear(), []);
        // Another length: the file changed.
        let mut longer = data.clone();
        longer.push(0);
        let memory =
            |name: &str, data| Arc::new(MemorySource::new(Location::Local(name.into()), data));
        let error = LasFile::from_header(memory(name, longer), &header).unwrap_err();
        assert!(error.to_string().contains("the file changed"), "{error}");
        // Another file.
        let error = LasFile::from_header(memory("b.laz", data), &header).unwrap_err();
        assert!(error.to_string().contains("b.laz"), "{error}");
        assert!(error.to_string().contains(name), "{error}");
    }
}

#[cfg(feature = "remote")]
mod remote {
    use std::ops::Range;
    use std::time::Duration;

    use lasr_io::{ByteSources, Environment, HttpSettings, WarningKind};

    use super::super::laz_reads::warnings;
    use super::super::test_server::{Fault, Seen, TestServer};
    use super::*;

    const READ: u64 = 4 << 20;

    fn asked(seen: &[Seen]) -> Vec<Range<u64>> {
        let mut ranges: Vec<_> = (seen.iter())
            .map(|s| {
                let range = s.header("range").unwrap().strip_prefix("bytes=").unwrap();
                let (first, last) = range.split_once('-').unwrap();
                first.parse().unwrap()..last.parse::<u64>().unwrap() + 1
            })
            .collect();
        ranges.sort_by_key(|r| r.start);
        ranges
    }

    /// The requests of a file of `length` whose points start at `first`, after
    /// those of its header.
    fn once(first: u64, length: u64) -> Vec<Range<u64>> {
        (first..length)
            .step_by(READ as usize)
            .map(|at| at..length.min(at + READ))
            .collect()
    }

    fn sources() -> ByteSources {
        let mut settings = HttpSettings::default();
        settings.scheduler.backoff = Duration::from_millis(1);
        settings.scheduler.retries = 1;
        ByteSources::new(settings, Environment::default())
    }

    fn open(server: &TestServer) -> Arc<LasFile> {
        let location = Location::parse(&server.url("/a.laz")).unwrap();
        let file = sources().open(&location).and_then(LasFile::open).unwrap();
        file.units().unwrap();
        Arc::new(file)
    }

    fn serve(data: Vec<u8>) -> (TestServer, Arc<LasFile>) {
        let server = TestServer::start();
        server.put("/a.laz", data);
        let file = open(&server);
        (server, file)
    }

    fn cursor(file: &Arc<LasFile>, size: u64) -> UnitCursor {
        let unit = &file.units().unwrap().unwrap()[0];
        let selected = Arc::new(file.select(&Selection::all()));
        UnitCursor::new(Arc::clone(file), unit, selected, size).unwrap()
    }

    /// Its bytes are fetched once, in ranges of 4 MiB. A range that fails is
    /// retried alone; one that fails for good is an error of the run, after
    /// which the cursor goes on where it was, whichever of those in flight
    /// failed.
    #[test]
    fn a_remote_file_is_fetched_once_whatever_fails() {
        const CHUNKS: u32 = 7;
        let data = layered(CHUNKS, 3 << 20);
        let expected = once(start_of_points(&data) as u64 + 8, data.len() as u64);
        assert!(expected.len() > 4);
        let (server, file) = serve(data);
        let header = server.seen().len();
        read_layered(&mut cursor(&file, 70), CHUNKS);
        assert_eq!(asked(&server.seen()[header..]), expected);

        // The first fails for good, with its only retry: then the cursor goes
        // on. The second after that fails once.
        let mut reader = cursor(&file, 70);
        let before = server.seen().len();
        let failed = Fault::Status(500);
        server.faults(
            "/a.laz",
            [failed.clone(), failed.clone(), Fault::Pass, failed.clone()],
        );
        assert!(matches!(reader.decode().unwrap(), Decoded::NeedsBytes));
        let error = reader.fetch().unwrap_err();
        assert!(error.concerns_run(), "{error}");
        read_layered(&mut reader, CHUNKS);
        let mut after = asked(&server.seen()[before..]);
        assert_eq!(after.len(), expected.len() + 3);
        after.dedup();
        assert_eq!(after, expected);

        // An outage in the middle, of eight answers: each range in flight fails
        // with its retry, four at most.
        let mut reader = cursor(&file, 70);
        let (mut next, mut fetches, mut errors) = (0, 0, 0);
        loop {
            match reader.decode().unwrap() {
                Decoded::Batch(batch) => check_layered(&batch.points, &mut next),
                Decoded::End => break,
                Decoded::NeedsBytes => {
                    fetches += 1;
                    if fetches == 2 {
                        server.faults("/a.laz", vec![failed.clone(); 8]);
                    }
                    while reader.fetch().is_err() {
                        errors += 1;
                        assert!(errors <= 4, "{errors}");
                    }
                }
            }
        }
        assert_eq!(next, CHUNKS * POINTS);
        assert!(errors >= 1);
    }

    /// The same of points that are coded one after the other, which take long
    /// to decode.
    #[test]
    #[ignore = "takes ten seconds"]
    fn large_fixtures_made_here_remote_points_one_after_the_other() {
        let data = large(1, 200, 60_000, 9_000);
        let whole = read_all(&open_bytes("whole", data.clone()).unwrap());
        let data = interrupted(data);
        let expected = once(start_of_points(&data) as u64 + 8, data.len() as u64);
        assert!(expected.len() >= 4);
        let (server, file) = serve(data);
        let header = server.seen().len();
        server.faults("/a.laz", [Fault::Pass, Fault::Pass, Fault::Status(500)]);
        compare_batches(&file, &Selection::all(), 16_384, &whole);
        let mut after = asked(&server.seen()[header..]);
        assert_eq!(after.len(), expected.len() + 1);
        after.dedup();
        assert_eq!(after, expected);
    }

    /// The first range is asked for alone, and never more than 16 MiB from the
    /// place of the cursor on, as the server sees it.
    #[test]
    fn what_is_asked_for_ahead_is_bounded() {
        // It does read ahead: with one request at a time it is 10 MiB. A machine under
        // load may need longer to send the requests.
        let ahead = |doubled: u32| most_ahead(Duration::from_millis(30_u64 << doubled)) > 12 << 20;
        assert!((0..6).any(ahead));
    }

    /// The most that was asked for ahead, with a pause after each fetch.
    fn most_ahead(pause: Duration) -> u64 {
        const CHUNKS: u32 = 14;
        const LENGTH: u64 = 3 << 20;
        let data = layered(CHUNKS, LENGTH as usize);
        let first = start_of_points(&data) as u64 + 8;
        let (server, file) = serve(data);
        let mut reader = cursor(&file, u64::from(POINTS));
        let header = server.seen().len();
        let (mut next, mut most, mut fetches) = (0, 0, 0);
        loop {
            match reader.decode().unwrap() {
                Decoded::Batch(batch) => check_layered(&batch.points, &mut next),
                Decoded::End => break,
                Decoded::NeedsBytes => {
                    // What is not decoded yet starts with this chunk.
                    let place = first + u64::from(next / POINTS) * LENGTH;
                    reader.fetch().unwrap();
                    fetches += 1;
                    // The requests that are on their way. One that comes later
                    // is seen after the next fetch: too short a wait never
                    // makes the test fail.
                    std::thread::sleep(pause);
                    let asked = asked(&server.seen()[header..]);
                    if fetches == 1 {
                        assert!(asked.len() <= 3, "{asked:?}");
                    }
                    let ahead = asked.last().unwrap().end - place;
                    assert!(ahead <= 16 << 20, "{ahead} bytes ahead");
                    most = most.max(ahead);
                }
            }
        }
        assert_eq!(next, CHUNKS * POINTS);
        most
    }

    /// A remote file whose header was read before costs no request until its
    /// points are read, and one that changed since is an error (IO-1).
    #[test]
    fn a_remote_file_made_from_its_header() {
        let data = large(1, 0, 5_000, 1_000);
        let whole = read_all(&open_bytes("whole", data.clone()).unwrap());
        let server = TestServer::start();
        server.put("/a.laz", data.clone());
        let header = open(&server).file_header();
        let before = server.seen().len();
        let location = Location::parse(&server.url("/a.laz")).unwrap();
        let again = |sources: &ByteSources| {
            LasFile::from_header(sources.open(&location).unwrap(), &header).unwrap()
        };
        let file = again(&sources());
        file.units().unwrap();
        assert_eq!(server.seen().len(), before);
        same_points(&read_all(&file), &whole, 0..whole.len());
        assert_eq!(server.seen().len(), before + 1);
        let mut longer = data;
        longer.extend([0; 10]);
        server.put("/a.laz", longer);
        let file = again(&sources());
        let error = file
            .read(0..10, &file.select(&Selection::all()))
            .unwrap_err();
        assert!(error.to_string().contains("changed"), "{error}");
    }

    /// An interrupted file is told of, as before.
    #[test]
    fn the_warning_of_a_file_without_table() {
        let data = large(1, 0, 500, 100);
        let server = TestServer::start();
        server.put("/a.laz", interrupted(data));
        assert!(matches!(
            &warnings(&open(&server))[..],
            [WarningKind::LazSequential { .. }]
        ));
    }
}
