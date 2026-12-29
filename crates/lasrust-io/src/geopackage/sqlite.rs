//! What a GeoPackage file needs of the file format of SQLite
//! (<https://www.sqlite.org/fileformat2.html>): a new database, whose tables
//! are written once, each with its rows in their order.
//!
//! So the pages of a table follow each other: its leaves, those of rows that
//! are too long for one, and the nodes above them as they fill up. A table
//! holds one page and what the nodes of each level have of children in memory.

use std::io::{self, Seek, SeekFrom, Write};

/// The bytes of a page.
pub(super) const PAGE: usize = 4096;
/// The page that holds the byte at 1 GiB, which SQLite locks and never uses.
const LOCKED: u32 = (1 << 30) / PAGE as u32 + 1;
/// The most bytes of a row that stand in its leaf, and how many at least do of
/// a longer one.
const MOST_LOCAL: usize = PAGE - 35;
const LEAST_LOCAL: usize = (PAGE - 12) * 32 / 255 - 23;
/// The most bytes of an entry of an index that this module writes: a longer one
/// would not stand in its page alone.
pub(super) const MOST_ENTRY: usize = (PAGE - 12) * 64 / 255 - 23;
/// The children of a node that fit whatever the numbers of their rows are.
const CHILDREN: usize = (PAGE - 12) / 15;
/// The bytes of overflow pages after which a writer is asked whether to go on.
const ASKED: usize = 64 << 10;

/// Why a table is not written.
pub(super) enum Stop<E> {
    /// The output failed.
    Out(io::Error),
    /// What gives the bytes did, or does not go on.
    Other(E),
}

impl<E> From<io::Error> for Stop<E> {
    fn from(error: io::Error) -> Self {
        Self::Out(error)
    }
}

/// A number of SQLite: seven bits in a byte, the first ones first, and eight in
/// the ninth.
pub(super) fn varint(out: &mut Vec<u8>, value: u64) {
    if value >> 56 != 0 {
        out.extend((0..8).map(|i| (value >> (57 - 7 * i)) as u8 | 0x80));
        out.push(value as u8);
        return;
    }
    let bytes = varint_size(value);
    out.extend((0..bytes).rev().map(|i| {
        let more = if i > 0 { 0x80 } else { 0 };
        (value >> (7 * i)) as u8 & 0x7F | more
    }));
}

fn varint_size(value: u64) -> usize {
    match value >> 56 {
        0 => (64 - value.leading_zeros() as usize).div_ceil(7).max(1),
        _ => 9,
    }
}

/// A value of a row.
#[derive(Clone, Copy, Debug)]
pub(super) enum Value<'a> {
    Null,
    Integer(i64),
    Real(f64),
    Text(&'a str),
    /// So many bytes, which the caller writes.
    Blob(usize),
}

impl Value<'_> {
    /// What the head of a row says of it.
    fn serial(&self) -> u64 {
        match self {
            Self::Null => 0,
            Self::Integer(0) => 8,
            Self::Integer(1) => 9,
            Self::Integer(value) => match integer_size(*value) {
                8 => 6,
                6 => 5,
                bytes => bytes as u64,
            },
            Self::Real(_) => 7,
            Self::Text(text) => 13 + 2 * text.len() as u64,
            Self::Blob(bytes) => 12 + 2 * *bytes as u64,
        }
    }

    /// Writes it, but for a blob.
    pub(super) fn write(&self, out: &mut Vec<u8>) {
        match self {
            Self::Null | Self::Blob(_) | Self::Integer(0 | 1) => {}
            Self::Integer(value) => {
                out.extend_from_slice(&value.to_be_bytes()[8 - integer_size(*value)..]);
            }
            Self::Real(value) => out.extend_from_slice(&value.to_be_bytes()),
            Self::Text(text) => out.extend_from_slice(text.as_bytes()),
        }
    }
}

fn integer_size(value: i64) -> usize {
    [1, 2, 3, 4, 6]
        .into_iter()
        .find(|bytes| {
            let shift = 64 - 8 * bytes;
            value << shift >> shift == value
        })
        .unwrap_or(8)
}

/// Writes what stands before the values of a row.
pub(super) fn head<'a>(out: &mut Vec<u8>, values: impl Iterator<Item = Value<'a>> + Clone) {
    let types: usize = values
        .clone()
        .map(|value| varint_size(value.serial()))
        .sum();
    // Its size counts itself.
    let size = (1..)
        .map(|own| types + own)
        .find(|size| varint_size(*size as u64) == size - types)
        .expect("a size of a few bytes");
    varint(out, size as u64);
    values.for_each(|value| varint(out, value.serial()));
}

/// A row without a blob.
pub(super) fn row(values: &[Value<'_>]) -> Vec<u8> {
    let mut out = Vec::new();
    head(&mut out, values.iter().copied());
    values.iter().for_each(|value| value.write(&mut out));
    out
}

/// The pages of a database, one after the other.
pub(super) struct Pages<W> {
    out: W,
    /// The number of the next.
    next: u32,
}

/// The page after this one, but for the one that is never used.
fn after(page: u32) -> u32 {
    if page + 1 == LOCKED {
        page + 2
    } else {
        page + 1
    }
}

impl<W: Write + Seek> Pages<W> {
    /// Starts an empty output. Until [`end`](Self::end) it is no database.
    pub(super) fn start(mut out: W) -> io::Result<Self> {
        out.rewind()?;
        out.write_all(&[0; PAGE])?;
        Ok(Self { out, next: 2 })
    }

    fn write(&mut self, page: &[u8]) -> io::Result<u32> {
        let number = self.next;
        if number > u32::MAX - 4 {
            return Err(io::Error::other("a database has at most 16 TiB"));
        }
        self.out.write_all(page)?;
        self.next = after(number);
        if self.next > number + 1 {
            self.out.write_all(&[0; PAGE])?;
        }
        Ok(number)
    }

    /// Writes an index of one entry, and says where it is.
    pub(super) fn index(&mut self, entry: &[u8]) -> io::Result<u32> {
        debug_assert!(entry.len() <= MOST_ENTRY);
        let mut leaf = Page::new(0x0A);
        let mut cell = Vec::new();
        varint(&mut cell, entry.len() as u64);
        cell.extend_from_slice(entry);
        leaf.cell(cell.len()).copy_from_slice(&cell);
        self.write(&leaf.bytes)
    }

    /// Writes a table of a few rows, and says where it is.
    pub(super) fn table(&mut self, rows: &[(i64, Vec<u8>)]) -> io::Result<u32> {
        let mut table = Table::new();
        for (id, row) in rows {
            let mut rest = &row[..];
            let fill = |to: &mut [u8]| {
                let (now, later) = rest.split_at(to.len());
                to.copy_from_slice(now);
                rest = later;
                Ok::<_, io::Error>(())
            };
            table
                .add(self, *id, row.len(), fill, || Ok(()))
                .map_err(whole)?;
        }
        table.end(self)
    }

    /// Writes the first page: the head of the database and the root of its
    /// schema, whose rows are given in two groups, of a page each. Gives the
    /// output back, flushed, and its bytes.
    pub(super) fn end(
        mut self,
        application: u32,
        version: u32,
        schema: [&[Vec<u8>]; 2],
    ) -> io::Result<(W, u64)> {
        let mut children = [(0, 0); 2];
        let mut last = 0;
        for (child, group) in children.iter_mut().zip(schema) {
            let rows: Vec<_> = (last + 1..).zip(group.iter().cloned()).collect();
            last += rows.len() as i64;
            *child = (self.table(&rows)?, last);
        }
        let pages = self.next - 1;
        let mut first = node(&children, 100);
        first[..16].copy_from_slice(b"SQLite format 3\0");
        first[16..18].copy_from_slice(&(PAGE as u16).to_be_bytes());
        // Versions to write and to read, bytes left free in each page, and the
        // fractions, which are always these.
        first[18..24].copy_from_slice(&[1, 1, 0, 64, 32, 32]);
        for (at, value) in [
            // The count of changes, which is that for which the pages are counted.
            (24, 1),
            (28, pages),
            (40, 1),
            // The format of the schema, and UTF-8.
            (44, 4),
            (56, 1),
            (60, version),
            (68, application),
            (92, 1),
        ] {
            first[at..][..4].copy_from_slice(&u32::to_be_bytes(value));
        }
        self.out.rewind()?;
        self.out.write_all(&first)?;
        let bytes = u64::from(pages) * PAGE as u64;
        self.out.seek(SeekFrom::Start(bytes))?;
        self.out.flush()?;
        Ok((self.out, bytes))
    }
}

fn whole(stop: Stop<io::Error>) -> io::Error {
    match stop {
        Stop::Out(error) | Stop::Other(error) => error,
    }
}

/// A leaf that is being filled: the places of its cells grow from its start, and
/// the cells from its end.
struct Page {
    bytes: Vec<u8>,
    cells: usize,
    /// Where the last cell starts.
    start: usize,
}

impl Page {
    fn new(kind: u8) -> Self {
        let mut bytes = vec![0; PAGE];
        bytes[0] = kind;
        bytes[5..7].copy_from_slice(&(PAGE as u16).to_be_bytes());
        Self {
            bytes,
            cells: 0,
            start: PAGE,
        }
    }

    fn has_room(&self, size: usize) -> bool {
        8 + 2 * (self.cells + 1) + size <= self.start
    }

    /// The room of the next cell.
    fn cell(&mut self, size: usize) -> &mut [u8] {
        self.start -= size;
        let place = 8 + 2 * self.cells;
        let start = (self.start as u16).to_be_bytes();
        self.bytes[place..][..2].copy_from_slice(&start);
        self.cells += 1;
        self.bytes[3..5].copy_from_slice(&(self.cells as u16).to_be_bytes());
        self.bytes[5..7].copy_from_slice(&start);
        &mut self.bytes[self.start..][..size]
    }
}

/// A page, and the number of the last row below it.
type Child = (u32, i64);

/// The page of a node of a table, whose head starts at `at`. It has two children
/// at least: SQLite takes one without a number for damaged.
fn node(children: &[Child], at: usize) -> Vec<u8> {
    let mut page = vec![0; PAGE];
    let (last, others) = children.split_last().expect("a node has children");
    let mut start = PAGE;
    for (i, (child, id)) in others.iter().enumerate() {
        let mut cell = child.to_be_bytes().to_vec();
        varint(&mut cell, *id as u64);
        start -= cell.len();
        page[start..][..cell.len()].copy_from_slice(&cell);
        page[at + 12 + 2 * i..][..2].copy_from_slice(&(start as u16).to_be_bytes());
    }
    page[at] = 5;
    page[at + 3..][..2].copy_from_slice(&(others.len() as u16).to_be_bytes());
    page[at + 5..][..2].copy_from_slice(&(start as u16).to_be_bytes());
    page[at + 8..][..4].copy_from_slice(&last.0.to_be_bytes());
    page
}

/// The bytes of a row that stand in its leaf.
fn local(length: usize) -> usize {
    if length <= MOST_LOCAL {
        return length;
    }
    let some = LEAST_LOCAL + (length - LEAST_LOCAL) % (PAGE - 4);
    if some <= MOST_LOCAL {
        some
    } else {
        LEAST_LOCAL
    }
}

/// A table that is being written.
pub(super) struct Table {
    leaf: Page,
    last: i64,
    /// The children that wait for their node, from the leaves up.
    levels: Vec<Vec<Child>>,
}

impl Table {
    pub(super) fn new() -> Self {
        Self {
            leaf: Page::new(0x0D),
            last: 0,
            levels: vec![Vec::new()],
        }
    }

    /// Adds a row of `length` bytes, which `fill` gives one after the other.
    /// Its number is above that of the row before it. `ask` says whether to go on.
    pub(super) fn add<E>(
        &mut self,
        pages: &mut Pages<impl Write + Seek>,
        id: i64,
        length: usize,
        mut fill: impl FnMut(&mut [u8]) -> Result<(), E>,
        mut ask: impl FnMut() -> Result<(), E>,
    ) -> Result<(), Stop<E>> {
        let mut head = Vec::with_capacity(18);
        varint(&mut head, length as u64);
        varint(&mut head, id as u64);
        let local = local(length);
        let is_whole = local == length;
        let size = head.len() + local + if is_whole { 0 } else { 4 };
        if !self.leaf.has_room(size) {
            self.end_leaf(pages)?;
        }
        self.last = id;
        let cell = self.leaf.cell(size);
        cell[..head.len()].copy_from_slice(&head);
        fill(&mut cell[head.len()..][..local]).map_err(Stop::Other)?;
        if is_whole {
            return Ok(());
        }
        cell[head.len() + local..].copy_from_slice(&pages.next.to_be_bytes());
        let mut left = length - local;
        let mut page = [0; PAGE];
        let mut asked = 0;
        while left > 0 {
            if asked >= ASKED {
                ask().map_err(Stop::Other)?;
                asked = 0;
            }
            asked += PAGE;
            let now = left.min(PAGE - 4);
            left -= now;
            let next = if left > 0 { after(pages.next) } else { 0 };
            page[..4].copy_from_slice(&next.to_be_bytes());
            fill(&mut page[4..][..now]).map_err(Stop::Other)?;
            page[4 + now..].fill(0);
            pages.write(&page)?;
        }
        Ok(())
    }

    fn end_leaf(&mut self, pages: &mut Pages<impl Write + Seek>) -> io::Result<()> {
        let leaf = std::mem::replace(&mut self.leaf, Page::new(0x0D));
        let child = (pages.write(&leaf.bytes)?, self.last);
        self.child(0, child, pages)
    }

    /// Adds a child to the node of a level that is being filled. The node is
    /// written when two are there beyond it, so that the last one has two.
    fn child(
        &mut self,
        level: usize,
        child: Child,
        pages: &mut Pages<impl Write + Seek>,
    ) -> io::Result<()> {
        if level == self.levels.len() {
            self.levels.push(Vec::new());
        }
        self.levels[level].push(child);
        if self.levels[level].len() == CHILDREN + 2 {
            self.node(level, CHILDREN, pages)?;
        }
        Ok(())
    }

    /// Writes a node of the first `count` children of a level.
    fn node(
        &mut self,
        level: usize,
        count: usize,
        pages: &mut Pages<impl Write + Seek>,
    ) -> io::Result<()> {
        let children: Vec<_> = self.levels[level].drain(..count).collect();
        let page = pages.write(&node(&children, 0))?;
        self.child(level + 1, (page, children[count - 1].1), pages)
    }

    /// Writes what is left, and says where the root is.
    pub(super) fn end(mut self, pages: &mut Pages<impl Write + Seek>) -> io::Result<u32> {
        if self.leaf.cells > 0 || self.levels[0].is_empty() {
            self.end_leaf(pages)?;
        }
        let mut level = 0;
        loop {
            let count = self.levels[level].len();
            if count == 1 && level + 1 == self.levels.len() {
                return Ok(self.levels[level][0].0);
            }
            if count > CHILDREN {
                self.node(level, count - 2, pages)?;
            }
            let count = self.levels[level].len();
            self.node(level, count, pages)?;
            level += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_as_short_as_sqlite_reads_them() {
        for (value, bytes) in [
            (0, &[0][..]),
            (127, &[0x7F]),
            (128, &[0x81, 0]),
            (16_383, &[0xFF, 0x7F]),
            (
                (1 << 56) - 1,
                &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F],
            ),
            (
                1 << 56,
                &[0x80, 0xC0, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0],
            ),
            (u64::MAX, &[0xFF; 9]),
        ] {
            let mut out = Vec::new();
            varint(&mut out, value);
            assert_eq!(out, bytes, "{value}");
            assert_eq!(varint_size(value), bytes.len());
        }
    }

    #[test]
    fn integers_take_the_bytes_they_need() {
        for (value, bytes) in [
            (-1, 1),
            (127, 1),
            (128, 2),
            (-32_768, 2),
            (1 << 23, 4),
            (1 << 40, 6),
            (1 << 47, 8),
            (i64::MIN, 8),
        ] {
            assert_eq!(integer_size(value), bytes, "{value}");
        }
    }

    #[test]
    fn the_locked_page_is_left_out() {
        assert_eq!(LOCKED, 262_145);
        assert_eq!(after(262_143), 262_144);
        assert_eq!(after(262_144), 262_146);
    }
}
