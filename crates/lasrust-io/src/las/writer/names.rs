//! Random files whose extra-bytes descriptors are not all read (D166), copied
//! and changed as stages change them: no byte is written under the name or the
//! type of another, and no name is lost without a warning. The limit is a few
//! descriptors here, so that every edge is met thousands of times, and what
//! was written is read again without a limit. The bytes themselves are not
//! made: where each comes from says all.

use std::collections::HashSet;
use std::ops::Range;

use lasrust_core::attribute::{Attribute, Scaling, StorageType, extra_bytes_size};
use lasrust_core::record::{Payload, Record};

use super::super::extra_bytes::{Described, layout_up_to, text, typed_attribute};
use super::super::format::Decode;
use super::super::records::{EXTRA_BYTES, LASF_SPEC};
use super::records::{Extra, extra};
use crate::warning::{Collector, WarningKind};

/// The descriptors that are read.
const MOST: usize = 5;

type Descriptor = [u8; 192];

/// Xorshift: every run is the same.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) % n as u64) as usize
    }

    fn percent(&mut self, p: usize) -> bool {
        self.below(100) < p
    }
}

/// Where an extra byte of a written point comes from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Origin {
    /// This extra byte of the source.
    Source(usize),
    /// A byte of the attribute at this place of the schema written, which has
    /// no byte in the source: a stage made it, or it reads as 0.
    Made(usize, usize),
}

/// An attribute of a schema, and its first byte in the source.
#[derive(Clone, Debug)]
struct Column {
    attribute: Attribute,
    from: Option<usize>,
}

fn descriptor(random: &mut Random, number: usize) -> Descriptor {
    const NAMES: [&[u8]; 9] = [
        b"",
        b"same",
        b"z",
        b"intensity",
        b"extrabytes_3",
        b"extrabytes_5",
        b"extrabytes_8",
        b"\xE9a",
        b"d7",
    ];
    let mut d = [0; 192];
    (d[2], d[3]) = match random.below(10) {
        0..=5 => (1 + random.below(10) as u8, random.below(32) as u8),
        6 | 7 => (0, random.below(4) as u8),
        8 => (11 + random.below(20) as u8, 0),
        _ => (31 + random.below(9) as u8, 0),
    };
    let own = format!("d{number}");
    let name = if random.percent(35) {
        NAMES[random.below(NAMES.len())]
    } else {
        own.as_bytes()
    };
    d[4..4 + name.len()].copy_from_slice(name);
    // Of 0, no scaling: such an attribute is carried as opaque bytes.
    let scale = [1.0, 0.5, 2.0, 0.0][random.below(4)];
    d[112..120].copy_from_slice(&f64::to_le_bytes(scale));
    d[136..144].copy_from_slice(&f64::to_le_bytes(random.below(3) as f64));
    d[160] = b'a' + random.below(3) as u8;
    d
}

/// The records of a file: descriptors in ordinary or extended ones, one of
/// which was perhaps too long to be read.
fn records(random: &mut Random) -> Vec<Record> {
    let extended = random.percent(40);
    let unread = (extended && random.percent(50)).then(|| random.below(3));
    let mut number = 0;
    let mut out = Vec::new();
    for i in 0..1 + random.below(4) {
        let mut payload = Vec::new();
        for _ in 0..random.below(6) {
            payload.extend(descriptor(random, number));
            number += 1;
        }
        if random.percent(10) {
            payload.extend([1; 77]);
        }
        let mut record = Record::new(LASF_SPEC, EXTRA_BYTES, extended, payload);
        if unread == Some(i) {
            record.payload = Payload::Unread {
                offset: 0,
                length: 192 * 6,
            };
        }
        out.push(record);
    }
    out
}

/// The descriptors of these records that were read, each with the bytes that
/// it describes, read without a limit by the rule of DM-3 alone.
fn described(records: &[Record]) -> Vec<(Descriptor, Range<usize>)> {
    let mut at = 0;
    let found = Described::of(records.iter());
    let with_bytes = found.all().map(|d| {
        let from = at;
        at += extra_bytes_size(d);
        (*d, from..at)
    });
    with_bytes.collect()
}

/// The attributes that a reader makes of `most` of the descriptors.
fn read(most: usize, records: &[Record], held: usize) -> Vec<Column> {
    let found = Described::of(records.iter());
    let mut warnings = Collector::default();
    layout_up_to(most, &found.payloads, 0, held, &|_| false, &mut warnings)
        .into_iter()
        .map(|e| Column {
            attribute: e.attribute,
            from: match e.decode {
                Decode::Zero => None,
                Decode::U8(at)
                | Decode::I8(at)
                | Decode::U16(at)
                | Decode::I16(at)
                | Decode::U32(at)
                | Decode::I32(at)
                | Decode::U64(at)
                | Decode::I64(at)
                | Decode::F32(at)
                | Decode::F64(at)
                | Decode::Bits { offset: at, .. }
                | Decode::Opaque { offset: at, .. } => Some(at),
            },
        })
        .collect()
}

/// What stages make of the columns: some removed, some added, some replaced by
/// others of the same name.
fn staged(random: &mut Random, columns: &[Column], names: &[String]) -> Vec<Column> {
    let removed = [0, 0, 30, 100][random.below(4)];
    let mut out: Vec<Column> = Vec::new();
    let added = |random: &mut Random, name: String, description: &str| Column {
        attribute: Attribute::new(
            name,
            [StorageType::U8, StorageType::U32, StorageType::F64][random.below(3)],
            Scaling::IDENTITY,
            description.to_owned(),
        ),
        from: None,
    };
    for (i, column) in columns.iter().enumerate() {
        let is_last = i + 1 == columns.len();
        if random.percent(if is_last { removed / 3 } else { removed }) {
            if random.percent(40) {
                let own = &column.attribute;
                out.push(added(random, own.name().to_owned(), own.description()));
            }
        } else {
            out.push(column.clone());
        }
    }
    for i in 0..[0, 0, 1, 2][random.below(4)] {
        let name = if random.percent(30) && !names.is_empty() {
            names[random.below(names.len())].clone()
        } else {
            format!("new{i}")
        };
        let column = added(random, name, "");
        let at = random.below(out.len() + 1);
        out.insert(at, column);
    }
    out
}

/// How often each kind of case was met.
#[derive(Debug, Default)]
struct Met {
    copied: usize,
    followed: usize,
    not_written: usize,
    merged: usize,
    refused: usize,
}

fn check(seed: u64, met: &mut Met) {
    let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let source = records(&mut random);
    let truth = described(&source);
    let total = truth.last().map_or(0, |(_, r)| r.end);
    let held = match random.below(4) {
        0 | 1 => total,
        2 => total + 1 + random.below(9),
        _ => random.below(total + 1),
    };
    let columns = read(MOST, &source, held);
    let whole = read(usize::MAX, &source, held);
    let names: Vec<String> = whole
        .iter()
        .map(|c| c.attribute.name_in_file().to_owned())
        .filter(|n| !n.is_empty())
        .collect();
    let written = staged(&mut random, &columns, &names);
    let mut unique = HashSet::new();
    if !written.iter().all(|c| unique.insert(c.attribute.name())) {
        // No schema has two attributes of one name.
        return;
    }
    // Those of the source, or others that a file cannot tell from them.
    let in_file = |c: &Column| {
        let a = &c.attribute;
        let name = a.name_in_file().to_owned();
        (
            name,
            a.storage(),
            a.scaling(),
            a.description().to_owned(),
            a.descriptor().copied(),
        )
    };
    let is_same = written.iter().map(in_file).eq(columns.iter().map(in_file));
    let single = random.percent(80);

    // As the plan has it: bytes without descriptor come last.
    let is_bare = |c: &Column| {
        c.attribute.descriptor().is_none() && matches!(c.attribute.storage(), StorageType::Bytes(_))
    };
    let indexed: Vec<(usize, &Column)> = written.iter().enumerate().collect();
    let (bare, own): (Vec<_>, Vec<_>) = indexed.iter().partition(|(_, c)| is_bare(c));
    let attributes = |of: &[(usize, &Column)]| -> Vec<Attribute> {
        of.iter().map(|(_, c)| c.attribute.clone()).collect()
    };
    let (own_attributes, bare_attributes) = (attributes(&own), attributes(&bare));
    let mut bytes = Vec::new();
    for (i, column) in own.iter().chain(&bare) {
        bytes.extend(
            (0..column.attribute.storage().size()).map(|k| match column.from {
                Some(from) => Origin::Source(from + k),
                None => Origin::Made(*i, k),
            }),
        );
    }

    let mut told = Vec::new();
    let result = extra(
        MOST,
        &own_attributes.iter().collect::<Vec<_>>(),
        &bare_attributes.iter().collect::<Vec<_>>(),
        &source,
        single,
        &mut told,
    );
    // The descriptors that were not read and whose bytes are written.
    let at = truth[..truth.len().min(MOST)]
        .last()
        .map_or(0, |(_, r)| r.end);
    let unread = Described::of(source.iter()).unread;
    let has_rest = (truth.len() > MOST || unread) && bare.iter().any(|(_, c)| c.from == Some(at));
    let made = match result {
        Err(e) => {
            // Only for a name that a stage gave.
            let is_given = |(_, c): &(usize, &Column)| {
                c.from.is_none() && names.iter().any(|n| n == c.attribute.name_in_file())
            };
            assert!(own.iter().any(is_given), "{seed}: {e}");
            met.refused += 1;
            return;
        }
        Ok(Extra::Source) => {
            assert!(has_rest && single && is_same, "{seed}: {written:?}");
            assert_eq!(told, [], "{seed}");
            met.copied += 1;
            return;
        }
        Ok(Extra::Made(made)) => made,
    };
    assert!(!(has_rest && single && is_same), "{seed}: not copied");
    let not_written = has_rest && (unread || !single);
    let lost: Vec<String> = truth
        .iter()
        .skip(if single { truth.len() } else { MOST })
        .filter(|(_, r)| !r.is_empty() && r.end <= held)
        .map(|(t, _)| text(&t[4..36]))
        .collect();
    let expected = WarningKind::ExtraBytesNotWritten {
        merged: !single,
        count: lost.len() as u64,
        names: lost.iter().take(8).cloned().collect(),
        record: unread,
    };
    let of_kind = |k: &&WarningKind| matches!(k, WarningKind::ExtraBytesNotWritten { .. });
    let told: Vec<_> = told.iter().filter(of_kind).collect();
    let has_lost = not_written && (unread || !lost.is_empty());
    let expected: Vec<_> = has_lost.then_some(&expected).into_iter().collect();
    assert_eq!(told, expected, "{seed}");
    met.not_written += usize::from(not_written && single);
    met.merged += usize::from(not_written && !single);

    // Every descriptor written describes what it says.
    let found = described(&made);
    for (d, range) in &found {
        if range.is_empty() {
            continue;
        }
        let name = text(&d[4..36]);
        let Some(origins) = bytes.get(range.clone()) else {
            // The source too had no bytes for it.
            let is_own = |(t, r): &(Descriptor, Range<usize>)| t == d && r.end > held;
            assert!(truth.iter().skip(MOST).any(is_own), "{seed}: {name}");
            continue;
        };
        let is_like = |wanted: &Attribute| {
            typed_attribute(d, d[2], d[3], &name).is_ok_and(|a| {
                (1..=10).contains(&d[2])
                    && a.storage() == wanted.storage()
                    && a.scaling() == wanted.scaling()
                    && name == wanted.name_in_file()
            })
        };
        match origins[0] {
            Origin::Source(from) => {
                let follows = |(k, o): (usize, &Origin)| *o == Origin::Source(from + k);
                assert!(origins.iter().enumerate().all(follows), "{seed}: {name}");
                let whose = truth
                    .iter()
                    .find(|(t, r)| *r == (from..from + range.len()) && text(&t[4..36]) == name);
                let (t, _) = whose.unwrap_or_else(|| panic!("{seed}: {name} at {from}"));
                let typed = typed_attribute(t, t[2], t[3], &name);
                assert!(t == d || typed.is_ok_and(|a| is_like(&a)), "{seed}: {name}");
            }
            Origin::Made(i, _) => {
                let follows = |(k, o): (usize, &Origin)| *o == Origin::Made(i, k);
                assert!(origins.iter().enumerate().all(follows), "{seed}: {name}");
                let own = &written[i].attribute;
                assert_eq!(origins.len(), own.storage().size(), "{seed}");
                assert!(
                    own.descriptor() == Some(d) || is_like(own),
                    "{seed}: {name}"
                );
            }
        }
    }
    // Every byte that the source describes still is, but those left out.
    for (i, (t, range)) in truth.iter().enumerate() {
        if range.is_empty() || range.end > held || i >= MOST && !single {
            continue;
        }
        let Some(first) = bytes.iter().position(|o| *o == Origin::Source(range.start)) else {
            continue;
        };
        let is_kept = |(d, r): &(Descriptor, Range<usize>)| {
            *r == (first..first + range.len()) && d[4..36] == t[4..36]
        };
        assert!(found.iter().any(is_kept), "{seed}: descriptor {i} is lost");
        met.followed += usize::from(i >= MOST);
    }
    // And whoever asks for a name gets what had it.
    let again = read(usize::MAX, &made, bytes.len());
    let get = |name: &str| {
        // Its own name: a generated one is that of a place.
        let is_it = |c: &&Column| {
            c.attribute.name() == name && c.attribute.name_in_file() == name && !is_bare(c)
        };
        let of = again.iter().find(is_it);
        of.and_then(|c| c.from).map(|at| bytes[at])
    };
    for (i, column) in written.iter().enumerate() {
        if column.from.is_none() && column.attribute.name().starts_with("new") {
            let found = get(column.attribute.name());
            assert_eq!(found, Some(Origin::Made(i, 0)), "{seed}");
        }
    }
    for column in whole.iter().filter(|c| !is_bare(c)) {
        let name = column.attribute.name();
        let (Some(from), Some(Origin::Source(got))) = (column.from, get(name)) else {
            continue;
        };
        if name == column.attribute.name_in_file() && bytes.contains(&Origin::Source(from)) {
            assert_eq!(got, from, "{seed}: {name}");
        }
    }
}

#[test]
fn no_byte_takes_the_name_of_another() {
    let mut met = Met::default();
    let runs = if cfg!(miri) { 50 } else { 20_000 };
    for seed in 0..runs {
        check(seed, &mut met);
    }
    println!("{met:?}");
    if runs > 1_000 {
        // None of them by chance only.
        let Met {
            copied,
            followed,
            not_written,
            merged,
            refused,
        } = met;
        let least = [copied, followed, not_written, merged, refused];
        assert!(least.iter().all(|&n| n > 100), "{least:?}");
    }
}
