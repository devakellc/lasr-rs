//! LAS files whose headers make a reader hold the most memory (IO-33, D134),
//! made here: they take megabytes. What opening them holds is counted in
//! `tests/headers.rs` of this package, and seen as resident memory in
//! `crates/lasrust-io/tests/header_memory.rs`, which includes this file. It uses
//! nothing but the standard library.

/// The size of a LAS 1.4 header.
const HEADER: usize = 375;

/// The most variable-length records that have a header and nothing else in the
/// 4 MiB that are read of them (`MAX_VLR_BYTES`), near enough.
const EMPTY: usize = 77_600;

/// A record, so many times.
pub type Repeated = (usize, Vec<u8>);

/// The header of a record, whose length is written into `width` bytes, and
/// its payload.
fn made(user: &[u8], id: u16, width: usize, description: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0; 20 + width + 32];
    out[2..2 + user.len()].copy_from_slice(user);
    out[18..20].copy_from_slice(&id.to_le_bytes());
    let length = (payload.len() as u64).to_le_bytes();
    assert!(length[width..].iter().all(|&b| b == 0), "a record too long");
    out[20..20 + width].copy_from_slice(&length[..width]);
    out[20 + width..][..description.len()].copy_from_slice(description);
    out.extend(payload);
    out
}

/// A variable-length record.
fn ordinary(user: &str, id: u16, payload: &[u8]) -> Vec<u8> {
    made(user.as_bytes(), id, 2, b"", payload)
}

/// Little-endian words.
fn words(words: &[u16]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// Records without payload, as many as are read.
pub fn empty() -> Vec<Repeated> {
    vec![(EMPTY, ordinary("other", 1, b""))]
}

/// Empty records whose names fill their fields, which a catalog that keeps
/// the list of the records keeps.
pub fn empty_named() -> Vec<Repeated> {
    vec![(EMPTY, made(&[b'u'; 16], 1, 2, &[b'd'; 32], b""))]
}

/// GeoTIFF key directories of one key each, all the same.
pub fn small_directories() -> Vec<Repeated> {
    let keys = words(&[1, 1, 0, 1, 3072, 0, 1, 26917]);
    vec![(59_900, ordinary("LASF_Projection", 34735, &keys))]
}

/// A GeoTIFF key directory of 8,190 keys, as many as a record holds, each
/// with its value `at` a place: in the directory, or the whole of the ASCII
/// parameters, so that the values overlap.
fn full_directory(overlapping: bool) -> Vec<u8> {
    let mut entries = vec![1, 1, 0, 8_190];
    for id in 0..8_190 {
        entries.extend(if overlapping {
            [id, 34737, 65_528, 0]
        } else {
            [id, 0, 1, id]
        });
    }
    ordinary("LASF_Projection", 34735, &words(&entries))
}

/// Full GeoTIFF key directories, all the same.
pub fn full_directories() -> Vec<Repeated> {
    vec![(63, full_directory(false))]
}

/// Full GeoTIFF key directories whose values overlap: two records of ASCII
/// parameters, each the value of every key.
pub fn overlapping_values() -> Vec<Repeated> {
    let text = ordinary("LASF_Projection", 34737, &[b'a'; 65_528]);
    vec![(2, text), (61, full_directory(true))]
}

/// An extra-bytes descriptor of one opaque byte, which keeps its descriptor,
/// under a name of its own that is not UTF-8 after its number, as its
/// description is not. Text that is not UTF-8 takes three times its bytes.
fn descriptor(number: usize) -> [u8; 192] {
    let mut out = [0; 192];
    out[3] = 1;
    out[4..36].fill(0xff);
    out[4..10].copy_from_slice(format!("{number:06}").as_bytes());
    out[160..].fill(0xff);
    out
}

/// Extra-bytes descriptors, 341 in each of 63 records, as many as they hold.
pub fn descriptors() -> Vec<Repeated> {
    let record = |r: usize| {
        let payload: Vec<u8> = (341 * r..341 * (r + 1)).flat_map(descriptor).collect();
        (1, ordinary("LASF_Spec", 4, &payload))
    };
    (0..63).map(record).collect()
}

/// As many of those descriptors as are read, in 17 records, then empty
/// records whose names fill their fields, up to the 4 MiB that are read.
pub fn descriptors_and_named() -> Vec<Repeated> {
    let mut out = descriptors();
    out.truncate(17);
    let (_, empty) = empty_named().remove(0);
    out.push((56_900, empty));
    out
}

/// The bytes that are read of extended records (`MAX_EVLR_BYTES`).
const EXTENDED: usize = 1 << 20;

/// An extended record of as many extra-bytes descriptors as are read of those
/// records beside `other` bytes.
pub fn extended_descriptors(other: usize) -> Vec<u8> {
    let count = (EXTENDED - other) / 192;
    let payload: Vec<u8> = (0..count).flat_map(descriptor).collect();
    made(b"LASF_Spec", 4, 8, b"", &payload)
}

/// An extended WKT record of as many bytes as are read of those records
/// (`MAX_EVLR_BYTES`), too long to be parsed.
pub fn long_wkt() -> Vec<u8> {
    let payload = vec![b'A'; EXTENDED];
    made(b"LASF_Projection", 2112, 8, b"", &payload)
}

/// The WKT that costs the most of all that are parsed, and as many descriptors
/// as are read beside it, 4,942: the most that a header takes without the list
/// of its records.
pub fn costly_wkt_and_descriptors() -> Vec<Vec<u8>> {
    let wkt = costly_wkt();
    let descriptors = extended_descriptors(wkt.len() - 60);
    vec![wkt, descriptors]
}

/// An extended WKT record that costs the most of all that are parsed (D75).
pub fn costly_wkt() -> Vec<u8> {
    let payload = include_bytes!("../seeds/crs/budget_nodes.wkt");
    made(b"LASF_Projection", 2112, 8, b"", payload)
}

/// A LAS 1.4 file of point format 1 with these variable-length records, one
/// point of zeros and these extended records.
pub fn file(ordinary: &[Repeated], extended: &[Vec<u8>]) -> Vec<u8> {
    // Room for the bytes that the descriptors of any of these files describe.
    const RECORD: u16 = 28 + 63 * 341;
    let count: usize = ordinary.iter().map(|(n, _)| n).sum();
    let mut out = vec![0; HEADER];
    for (n, record) in ordinary {
        (0..*n).for_each(|_| out.extend(record));
    }
    let points = out.len();
    out.resize(points + usize::from(RECORD), 0);
    let end = out.len();
    extended.iter().for_each(|record| out.extend(record));
    let mut put = |at: usize, bytes: &[u8]| out[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, b"LASF");
    put(24, &[1, 4]);
    put(94, &(HEADER as u16).to_le_bytes());
    put(96, &(points as u32).to_le_bytes());
    put(100, &(count as u32).to_le_bytes());
    put(104, &[1]);
    put(105, &RECORD.to_le_bytes());
    put(107, &1u32.to_le_bytes());
    // The scales of X, Y and Z; the offsets and the bounds are 0.
    (0..3).for_each(|axis| put(131 + 8 * axis, &0.01f64.to_le_bytes()));
    if !extended.is_empty() {
        put(235, &(end as u64).to_le_bytes());
        put(243, &(extended.len() as u32).to_le_bytes());
    }
    put(247, &1u64.to_le_bytes());
    out
}
