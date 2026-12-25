//! The structural assertions of a written COPC file (IO-65; the list is in
//! section 10a of the plan), made from the bytes of the file. Nothing here
//! comes from the crates of lasr-rs: the layouts are those of LAS 1.4 R15, of
//! COPC 1.0 and of the LASzip record, and `laz` alone decodes the chunk table
//! and the chunks.
//!
//! A file that lies gives faults, not a panic, and asks for no more memory than
//! its chunk table and its bytes can account for.
//!
//! Tests of other crates take it in with `#[path]`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Cursor;

use laz::LazVlr;
use laz::laszip::ChunkTable;
use laz::record::{LayeredPointRecordDecompressor, RecordDecompressor};

const HEADER: usize = 375;
const VLR: usize = 54;
const EVLR: usize = 60;
const ENTRY: usize = 32;
const MOST_ENTRIES: usize = 4096;
/// More points than a byte of a chunk holds, as the reader of lasr-rs has it.
const MOST_PER_BYTE: u64 = 4096;

/// The number of an assertion of the list in the plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rule {
    Header = 1,
    Info = 2,
    Laszip = 3,
    Cube = 4,
    PageSize = 5,
    Keys = 6,
    Pages = 7,
    Chunks = 8,
    Layout = 9,
    Counts = 10,
    Points = 11,
    Ranges = 12,
    Order = 13,
    Entries = 14,
    Spacing = 15,
}

/// A key: depth, X, Y, Z.
pub type Key = [i32; 4];

/// A node as its entry gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Node {
    pub start: u64,
    pub size: i32,
    pub points: i32,
}

/// What was found in a file.
#[derive(Default)]
pub struct Report {
    pub faults: Vec<(Rule, String)>,
    /// Every entry that is no pointer.
    pub nodes: BTreeMap<Key, Node>,
    /// The entries of each page, the root page first.
    pub pages: Vec<usize>,
    /// The records of each node that holds points, uncompressed.
    pub records: BTreeMap<Key, Vec<u8>>,
    pub record_length: usize,
    /// Whether the header says that GPS times are adjusted standard ones, not
    /// seconds of a week: the file alone does not show which is true.
    pub adjusted_times: bool,
    /// The side of the cube over the spacing, the key `density` of
    /// `write_las`.
    pub density: f64,
}

impl fmt::Debug for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let nodes = self.nodes.len();
        writeln!(f, "{nodes} nodes in pages of {:?} entries", self.pages)?;
        for (rule, what) in self.faults.iter().take(20) {
            writeln!(f, "{} {rule:?}: {what}", *rule as u8)?;
        }
        write!(f, "{} faults", self.faults.len())
    }
}

impl Report {
    /// The assertions that do not hold.
    pub fn broken(&self) -> BTreeSet<Rule> {
        self.faults.iter().map(|f| f.0).collect()
    }

    /// Fails the test unless every assertion holds.
    #[track_caller]
    pub fn holds(self) -> Self {
        assert!(self.faults.is_empty(), "{self:?}");
        self
    }

    fn check(&mut self, rule: Rule, holds: bool, what: impl FnOnce() -> String) {
        if !holds {
            self.faults.push((rule, what()));
        }
    }
}

/// The bytes of a file, 0 beyond its end, which the layout checks find.
struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn at<const N: usize>(&self, at: usize) -> [u8; N] {
        let mut out = [0; N];
        if let Some(b) = at.checked_add(N).and_then(|end| self.0.get(at..end)) {
            out.copy_from_slice(b);
        }
        out
    }
    fn u16(&self, at: usize) -> u16 {
        u16::from_le_bytes(self.at(at))
    }
    fn u32(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.at(at))
    }
    fn i32(&self, at: usize) -> i32 {
        i32::from_le_bytes(self.at(at))
    }
    fn u64(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.at(at))
    }
    fn f64(&self, at: usize) -> f64 {
        f64::from_le_bytes(self.at(at))
    }
    fn f64s<const N: usize>(&self, at: usize) -> [f64; N] {
        std::array::from_fn(|i| self.f64(at + 8 * i))
    }
    /// Whether the record at `at` is of this user and ID.
    fn is(&self, at: usize, user: &str, id: u16) -> bool {
        let name: [u8; 16] = self.at(at + 2);
        name.split(|&b| b == 0).next() == Some(user.as_bytes()) && self.u16(at + 18) == id
    }
    /// Whether the reserved field of the record at `at` is 0, and its user ID
    /// filled up with 0.
    fn is_clean(&self, at: usize) -> bool {
        let name: [u8; 16] = self.at(at + 2);
        let end = name.iter().position(|&b| b == 0).unwrap_or(16);
        self.u16(at) == 0 && name[end..].iter().all(|&b| b == 0)
    }
}

/// Checks a file against every assertion. When the header, the info record or
/// the LASzip record does not hold, what depends on it is not looked at.
pub fn check(data: &[u8]) -> Report {
    let mut report = Report::default();
    let r = &mut report;
    let b = Bytes(data);
    let length = data.len();

    // 1. The header.
    let format = b.at::<1>(104)[0];
    let record_length = usize::from(b.u16(105));
    r.record_length = record_length;
    let base = match format {
        0x86 => 30,
        0x87 => 36,
        0x88 => 38,
        _ => 0,
    };
    r.check(Rule::Header, data.starts_with(b"LASF"), || "no LASF".into());
    r.check(Rule::Header, b.at::<2>(24) == [1, 4], || {
        format!("version {:?}", b.at::<2>(24))
    });
    r.check(Rule::Header, usize::from(b.u16(94)) == HEADER, || {
        format!("a header of {} bytes", b.u16(94))
    });
    r.check(Rule::Header, base > 0 && record_length >= base, || {
        format!("point format {format:#x}, records of {record_length} bytes")
    });
    r.check(Rule::Header, b.at::<24>(107) == [0; 24], || {
        "legacy counts".into()
    });
    // Beside it those of the GPS time and of synthetic return numbers. The
    // others are of waveforms, which these files do not hold, or reserved.
    let encoding = b.u16(6);
    r.adjusted_times = encoding & 1 != 0;
    r.check(Rule::Header, encoding & !0b1001 == 0x10, || {
        format!("a global encoding of {encoding:#x}")
    });
    r.check(Rule::Header, b.u64(227) == 0, || {
        format!("waveforms at {}", b.u64(227))
    });
    r.check(Rule::Header, length >= HEADER, || {
        format!("a file of {length} bytes")
    });
    if base == 0 || record_length < base || length < HEADER {
        return report;
    }
    let point_data = b.u32(96) as usize;
    let scale: [f64; 3] = b.f64s(131);
    let offset: [f64; 3] = b.f64s(155);
    // Largest and smallest of each axis.
    let bounds: [f64; 6] = b.f64s(179);
    let (first_evlr, evlrs) = (b.u64(235) as usize, b.u32(243));
    let points = b.u64(247);
    let by_return: [u64; 15] = std::array::from_fn(|i| b.u64(255 + 8 * i));

    // 2. The records, and the info record first of them.
    let mut laszip = None;
    let mut at = HEADER;
    for i in 0..b.u32(100) {
        let size = usize::from(b.u16(at + 20));
        if at + VLR + size > point_data.min(length) {
            r.check(Rule::Layout, false, || {
                format!("the record {i} runs into the points")
            });
            break;
        }
        if i > 0 {
            r.check(Rule::Info, !b.is(at, "copc", 1), || {
                format!("the record {i} is another info record")
            });
        }
        r.check(Rule::Info, !b.is(at, "copc", 1000), || {
            format!("the record {i} is a hierarchy that is not extended")
        });
        if b.is(at, "laszip encoded", 22204) {
            r.check(Rule::Laszip, laszip.is_none(), || {
                "two LASzip records".into()
            });
            r.check(Rule::Laszip, b.is_clean(at), || {
                "the header of the LASzip record".into()
            });
            laszip = Some(at + VLR..at + VLR + size);
        }
        at += VLR + size;
    }
    r.check(Rule::Layout, at == point_data, || {
        format!("the records end at {at}, the points begin at {point_data}")
    });
    let info = HEADER + VLR;
    let is_info = b.is(HEADER, "copc", 1) && b.u16(HEADER + 20) == 160;
    r.check(Rule::Info, b.is_clean(HEADER), || {
        "the header of the info record".into()
    });
    r.check(Rule::Info, is_info, || {
        "the first record is no info record of 160 bytes".into()
    });
    r.check(Rule::Info, b.at::<88>(info + 72) == [0; 88], || {
        "reserved bytes of the info record are not 0".into()
    });

    // 3. The LASzip record.
    let Some(at) = laszip.filter(|_| is_info) else {
        r.check(Rule::Laszip, !is_info, || "no LASzip record".into());
        return report;
    };
    let p = Bytes(&data[at.clone()]);
    // Compressor, coder, options, points of a chunk, special records.
    for (what, found, wanted) in [
        ("compressor", u64::from(p.u16(0)), 3),
        ("coder", p.u16(2).into(), 0),
        ("options", p.u32(8).into(), 0),
        ("chunk size", p.u32(12).into(), u32::MAX.into()),
        ("special records", p.u64(16), u64::MAX),
        ("place of special records", p.u64(24), u64::MAX),
    ] {
        r.check(Rule::Laszip, found == wanted, || {
            format!("{what}: {found}, not {wanted}")
        });
    }
    // The type and the size of each item.
    let mut wanted = vec![(10u16, 30u16)];
    match base {
        36 => wanted.push((11, 6)),
        38 => wanted.push((12, 8)),
        _ => {}
    }
    let extra = record_length - base;
    if extra > 0 {
        wanted.push((14, extra as u16));
    }
    let items: Vec<(u16, u16)> = (0..usize::from(p.u16(32)))
        .map(|i| (p.u16(34 + 6 * i), p.u16(36 + 6 * i)))
        .collect();
    let versions = (0..wanted.len()).map(|i| p.u16(38 + 6 * i));
    let sound = items == wanted
        && at.len() == 34 + 6 * wanted.len()
        && versions.clone().all(|v| matches!(v, 3 | 4));
    r.check(Rule::Laszip, sound, || {
        let versions: Vec<u16> = versions.collect();
        format!(
            "items {items:?} of the versions {versions:?} in {} bytes, not {wanted:?}",
            at.len()
        )
    });
    let vlr = LazVlr::read_from(&data[at]).ok().filter(|_| sound);
    let Some(vlr) = vlr else {
        return report;
    };

    // 4. The cube.
    let center: [f64; 3] = b.f64s(info);
    let [halfsize, spacing] = b.f64s(info + 24);
    let positive = |v: f64| v.is_finite() && v > 0.0;
    r.check(
        Rule::Cube,
        center.iter().all(|c| c.is_finite()) && positive(halfsize) && positive(spacing),
        || format!("centre {center:?}, half size {halfsize}, spacing {spacing}"),
    );
    // One of the densities of `write_las` (IO-64), all powers of 2.
    let density = 2.0 * halfsize / spacing;
    r.density = density;
    r.check(
        Rule::Spacing,
        [64.0, 128.0, 256.0, 512.0].contains(&density),
        || format!("the cube is {density} times the spacing"),
    );
    // The rounding of the edges.
    let slack = |axis: usize| 8.0 * f64::EPSILON * (f64::abs(center[axis]) + halfsize);
    for axis in 0..3 {
        let (high, low) = (bounds[2 * axis], bounds[2 * axis + 1]);
        let within = points == 0
            || low >= center[axis] - halfsize - slack(axis)
                && high <= center[axis] + halfsize + slack(axis);
        r.check(Rule::Cube, within, || {
            format!("axis {axis}: {low} to {high} is not in the cube")
        });
    }

    // The extended records, to the end of the file (9), one of them the
    // hierarchy (2).
    let mut hierarchy = None;
    let mut at = first_evlr;
    for i in 0..evlrs {
        let size = b.u64(at + 20) as usize;
        let end = (at + EVLR).checked_add(size).filter(|&e| e <= length);
        let Some(end) = end else {
            r.check(Rule::Layout, false, || {
                format!("the extended record {i} ends after the file")
            });
            break;
        };
        if b.is(at, "copc", 1000) {
            r.check(Rule::Info, b.is_clean(at), || {
                "the header of the hierarchy".into()
            });
            r.check(Rule::Info, hierarchy.is_none(), || "two hierarchies".into());
            hierarchy.get_or_insert(at + EVLR..end);
        }
        r.check(Rule::Info, !b.is(at, "copc", 1), || {
            "an extended info record".into()
        });
        at = end;
    }
    r.check(Rule::Layout, at == length, || {
        format!("the extended records end at {at}, the file at {length}")
    });
    let Some(hierarchy) = hierarchy else {
        r.check(Rule::Info, false, || "no hierarchy".into());
        return report;
    };

    // 5 to 7. The pages.
    let root = (b.u64(info + 40), b.u64(info + 48));
    let mut todo = vec![([0; 4], root.0, root.1)];
    let mut places = BTreeMap::new();
    // The page of each node, and that with the pointer to each page.
    let (mut page_of, mut above) = (BTreeMap::new(), BTreeMap::new());
    while let Some((of, start, size)) = todo.pop() {
        let (from, bytes) = (start as usize, size as usize);
        let within = start >= hierarchy.start as u64
            && start
                .checked_add(size)
                .is_some_and(|end| end <= hierarchy.end as u64);
        r.check(Rule::PageSize, within, || {
            format!("the page of {of:?} at {start} is not in the hierarchy record")
        });
        r.check(
            Rule::PageSize,
            size > 0 && bytes.is_multiple_of(ENTRY) && bytes / ENTRY <= MOST_ENTRIES,
            || format!("the page of {of:?} is of {size} bytes"),
        );
        let twice = places.insert(from, from + bytes).is_some();
        r.check(Rule::Pages, !twice, || {
            format!("two pointers to the page at {start}")
        });
        if !within || twice {
            continue;
        }
        r.pages.push(bytes / ENTRY);
        let mut own = false;
        let mut last: Option<Key> = None;
        for at in (from..from + bytes / ENTRY * ENTRY).step_by(ENTRY) {
            let key: Key = std::array::from_fn(|i| b.i32(at + 4 * i));
            let node = Node {
                start: b.u64(at + 16),
                size: b.i32(at + 24),
                points: b.i32(at + 28),
            };
            let valid = (0..=31).contains(&key[0])
                && key[1..]
                    .iter()
                    .all(|&v| v >= 0 && i64::from(v) < 1 << key[0]);
            r.check(Rule::Keys, valid, || format!("the key {key:?}"));
            if !valid {
                continue;
            }
            r.check(Rule::Entries, last.is_none_or(|l| l < key), || {
                format!("{key:?} comes after {last:?} in the page of {of:?}")
            });
            last = Some(key);
            let up = key[0] - of[0];
            let below = up >= 0 && (1..4).all(|i| i64::from(key[i]) >> up == i64::from(of[i]));
            r.check(Rule::Pages, below, || {
                format!("the page of {of:?} lists {key:?}")
            });
            if node.points == -1 {
                let sound = key != of && node.size > 0;
                r.check(Rule::Pages, sound, || {
                    format!("the pointer of {key:?} in the page of {of:?}")
                });
                if sound {
                    above.insert(key, of);
                    todo.push((key, node.start, node.size as u64));
                }
                continue;
            }
            own |= key == of;
            r.check(Rule::Chunks, node.points >= 0, || {
                format!("{key:?} counts {} points", node.points)
            });
            page_of.insert(key, of);
            let twice = r.nodes.insert(key, node).is_some();
            r.check(Rule::Keys, !twice, || format!("{key:?} has two entries"));
        }
        r.check(Rule::Pages, own, || {
            format!("the page of {of:?} does not list it")
        });
    }
    let mut end = hierarchy.start;
    for (from, to) in places {
        r.check(Rule::Pages, from == end, || {
            format!("a page begins at {from}, where {end} is the next byte")
        });
        end = to;
    }
    r.check(Rule::Pages, end == hierarchy.end, || {
        format!("the pages end at {end}, their record at {}", hierarchy.end)
    });
    let nodes = r.nodes.clone();
    for key in nodes.keys().filter(|k| k[0] > 0) {
        let parent = [key[0] - 1, key[1] >> 1, key[2] >> 1, key[3] >> 1];
        r.check(Rule::Keys, nodes.contains_key(&parent), || {
            format!("{key:?} has no parent")
        });
        // Whoever has read the pages down to that of a node knows its parent. A page is
        // that of a shallower node than the pages below it, so this ends.
        if let Some(wanted) = page_of.get(&parent) {
            let mut page = page_of.get(key);
            while page.is_some_and(|page| page != wanted) {
                page = page.and_then(|page| above.get(page).filter(|up| up[0] < page[0]));
            }
            r.check(Rule::Keys, page.is_some(), || {
                format!("the parent of {key:?} is in a page that is not above its own")
            });
        }
    }
    r.check(Rule::Keys, nodes.contains_key(&[0; 4]), || "no root".into());

    // 8 and 9. The chunks.
    let table_at = b.u64(point_data);
    let mut chunks = BTreeMap::new();
    let mut at = point_data as u64 + 8;
    let in_file = table_at >= at && table_at < first_evlr as u64 && first_evlr <= length;
    r.check(Rule::Layout, in_file, || {
        format!("the chunk table is at {table_at}, the extended records at {first_evlr}")
    });
    if !in_file {
        return report;
    }
    let mut ends = None;
    r.check(Rule::Chunks, b.u32(table_at as usize) == 0, || {
        "the version of the chunk table".into()
    });
    // Before what lies is read for its length.
    let named = u64::from(b.u32(table_at as usize + 4));
    let with_points = nodes.values().filter(|n| n.points > 0).count() as u64;
    r.check(Rule::Chunks, named == with_points, || {
        format!("{named} chunks of {with_points} nodes with points")
    });
    if named > length as u64 / 34 {
        return report;
    }
    let mut cursor = Cursor::new(&data[table_at as usize..first_evlr]);
    match ChunkTable::read(&mut cursor, true) {
        Ok(table) => {
            for chunk in &table {
                chunks.insert(at, (chunk.byte_count, chunk.point_count));
                at += chunk.byte_count;
            }
            r.check(Rule::Chunks, chunks.len() == table.len(), || {
                "chunks without bytes".into()
            });
            ends = Some(table_at + cursor.position());
        }
        Err(e) => r.check(Rule::Chunks, false, || format!("the chunk table: {e}")),
    }
    r.check(Rule::Layout, ends == Some(first_evlr as u64), || {
        format!("the chunk table ends at {ends:?}, the extended records begin at {first_evlr}")
    });
    r.check(Rule::Layout, at == table_at, || {
        format!("the chunks end at {at}, their table is at {table_at}")
    });
    let mut sound = BTreeSet::new();
    for (key, n) in &nodes {
        if n.points == 0 {
            r.check(Rule::Chunks, (n.start, n.size) == (0, 0), || {
                format!("{key:?} has no point and the place {} {}", n.start, n.size)
            });
            continue;
        }
        let chunk = chunks.remove(&n.start);
        let same = chunk.is_some_and(|c| c == (n.size as u64, n.points as u64));
        let held = n.points as i64 as u64 <= (n.size as i64 as u64).saturating_mul(MOST_PER_BYTE);
        r.check(Rule::Chunks, held, || {
            format!("{} points in the {} bytes of {key:?}", n.points, n.size)
        });
        if same && held {
            sound.insert(*key);
        }
        r.check(Rule::Chunks, same, || {
            format!("{key:?} is {n:?}, and the chunk there {chunk:?}")
        });
    }
    r.check(Rule::Chunks, chunks.is_empty(), || {
        format!("chunks of no node: {chunks:?}")
    });

    // 10 to 13. The points.
    let (mut count, mut returns) = (0u64, [0u64; 16]);
    let mut range = [(i32::MAX, i32::MIN); 3];
    let mut times = (f64::INFINITY, f64::NEG_INFINITY);
    for (key, n) in nodes.iter().filter(|(_, n)| n.points > 0) {
        count += n.points as u64;
        // What the chunk table does not confirm is not decoded.
        if !sound.contains(key) {
            continue;
        }
        let chunk = usize::try_from(n.start)
            .ok()
            .and_then(|s| data.get(s..s.checked_add(usize::try_from(n.size).ok()?)?));
        let Some(chunk) = chunk.filter(|c| c.len() > record_length + 4) else {
            r.check(Rule::Points, false, || format!("{key:?} has no bytes"));
            continue;
        };
        // The first point, then the number of points.
        r.check(
            Rule::Points,
            Bytes(chunk).i32(record_length) == n.points,
            || format!("the chunk of {key:?} counts other points than its entry"),
        );
        let mut records = vec![0; n.points as usize * record_length];
        let mut decoder = LayeredPointRecordDecompressor::new(Cursor::new(chunk));
        let done = decoder
            .set_fields_from(vlr.items())
            .map_err(|e| e.to_string())
            .and_then(|()| {
                decoder
                    .decompress_many(&mut records)
                    .map_err(|e| e.to_string())
            });
        if let Err(e) = done {
            r.check(Rule::Points, false, || format!("{key:?}: {e}"));
            continue;
        }
        let read = decoder.into_inner().position() as usize;
        r.check(Rule::Points, read == chunk.len(), || {
            format!(
                "{key:?}: {read} of its {} bytes are its points",
                chunk.len()
            )
        });

        let side = 2.0 * halfsize / f64::from(1u32 << key[0]);
        let mut last = None;
        let (mut outside, mut disorder) = (0, 0);
        for p in records.chunks_exact(record_length) {
            let p = Bytes(p);
            for axis in 0..3 {
                let v = p.i32(4 * axis);
                range[axis] = (range[axis].0.min(v), range[axis].1.max(v));
                let c = f64::from(v) * scale[axis] + offset[axis];
                let low = center[axis] - halfsize + f64::from(key[axis + 1]) * side;
                if c < low - slack(axis) || c > low + side + slack(axis) {
                    outside += 1;
                }
            }
            let [returned, flags] = p.at::<2>(14);
            returns[usize::from(returned & 15)] += 1;
            let time = p.f64(22);
            if !time.is_nan() {
                times = (times.0.min(time), times.1.max(time));
            }
            let place = (time, flags >> 4 & 3, returned & 15);
            if last.is_some_and(|l| l > place) {
                disorder += 1;
            }
            last = Some(place);
        }
        r.check(Rule::Points, outside == 0, || {
            format!("{outside} coordinates of points outside the cube of {key:?}")
        });
        r.check(Rule::Order, disorder == 0, || {
            format!("{disorder} points of {key:?} out of the order of time, channel and return")
        });
        r.records.insert(*key, records);
    }
    r.check(Rule::Counts, count == points, || {
        format!("the nodes count {count} points, the header {points}")
    });
    if !r.broken().contains(&Rule::Points) && r.records.len() as u64 == with_points {
        // No place in the header for the return number 0.
        r.check(Rule::Counts, returns[1..] == by_return, || {
            format!("points by return {returns:?}, in the header {by_return:?}")
        });
    }
    for axis in 0..3 {
        let (low, high) = range[axis];
        let of = |v: i32| f64::from(v) * scale[axis] + offset[axis];
        let (a, z) = if count == 0 {
            (0.0, 0.0)
        } else {
            (of(low).min(of(high)), of(low).max(of(high)))
        };
        let named = (bounds[2 * axis + 1], bounds[2 * axis]);
        r.check(Rule::Ranges, named == (a, z), || {
            format!("axis {axis}: {a} to {z}, in the header {named:?}")
        });
    }
    let named: [f64; 2] = b.f64s(info + 56);
    let times = if times.0 > times.1 {
        [0.0; 2]
    } else {
        [times.0, times.1]
    };
    r.check(Rule::Ranges, named == times, || {
        format!("GPS times {times:?}, in the info record {named:?}")
    });
    report
}
