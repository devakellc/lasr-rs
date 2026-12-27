//! Mutated COPC files, in bounded time, through the body of the fuzz target
//! `copc_read` (`fuzz/src/copc.rs`, QR-8), which the nightly job runs under
//! libFuzzer: the fields of the info record and of the entries of the
//! hierarchy, entries copied over others, and cuts.

use lasrust_io::copc::Query;

use super::budget::unmetered;
use super::{Listing, MADE, bytes, fuzz_copc, made, open_bytes};

/// Every file as it is: the body reads it, whole.
#[test]
fn the_body_reads_every_file() {
    for name in MADE {
        assert!(fuzz_copc::read(&bytes(&made(name)), unmetered), "{name}");
    }
    for seed in ["budget_copc_nodes", "budget_copc_pages"] {
        let data = bytes(&format!("fuzz/seeds/{seed}.laz"));
        // Its hierarchy is sound and its points are not.
        let file = open_bytes(data.clone()).unwrap();
        assert!(file.list(&Query::default()).unwrap().len() > 4000);
        assert!(!fuzz_copc::read(&data, unmetered), "{seed}");
    }
    let deep = bytes("fuzz/seeds/copc_pages_31_deep.laz");
    assert!(fuzz_copc::read(&deep, unmetered));
}

/// Cut anywhere in its hierarchy, a file is refused when it is listed.
#[test]
fn truncated_at_every_offset() {
    let data = bytes(&made("small"));
    let start = open_bytes(data.clone()).unwrap().info().root_page().start as usize - 200;
    for end in start..data.len() {
        let file = open_bytes(data[..end].to_vec()).unwrap();
        assert!(file.list(&Query::default()).is_err(), "{end}");
    }
}

#[test]
fn mutations_of_the_hierarchy() {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    let (mut total, mut read) = (0, 0);
    for name in ["small", "pages", "lasr", "coarse"] {
        let data = bytes(&made(name));
        // The pages follow each other in the payload of the last record.
        let evlr = u64::from_le_bytes(data[235..243].try_into().unwrap()) as usize;
        let entries = (evlr + 60..data.len()).step_by(32).collect::<Vec<_>>();
        for i in 0..150 {
            let mut d = data.clone();
            let entry = entries[next() % entries.len()];
            match i % 6 {
                // A field of an entry: a bit of it, or one of another entry.
                0 => d[entry + next() % 32] ^= 1 << (next() % 8),
                1 => {
                    let (at, n) =
                        [(0, 4), (4, 4), (8, 4), (12, 4), (16, 8), (24, 4), (28, 4)][next() % 7];
                    let from = entries[next() % entries.len()] + at;
                    d.copy_within(from..from + n, entry + at);
                }
                // A whole entry over another.
                2 => {
                    let from = entries[next() % entries.len()];
                    d.copy_within(from..from + 32, entry);
                }
                // A page: of any entries, one's own page among them.
                3 => {
                    let to = entries[next() % entries.len()] as u64;
                    d[entry + 16..entry + 24].copy_from_slice(&to.to_le_bytes());
                    let size = 32 * (1 + next() % 4) as i32;
                    d[entry + 24..entry + 28].copy_from_slice(&size.to_le_bytes());
                    d[entry + 28..entry + 32].copy_from_slice(&(-1i32).to_le_bytes());
                }
                // The info record.
                4 => d[375 + 54 + next() % 56] ^= 1 << (next() % 8),
                _ => d.truncate(evlr + next() % (data.len() - evlr)),
            }
            total += 1;
            read += u32::from(fuzz_copc::read(&d, unmetered));
        }
    }
    assert_eq!(total, 600);
    // Changes of the info record that keep a cube, and of entries that hold
    // no points.
    assert!(read > 20 && read < total / 2, "{read} of {total} read");
}
