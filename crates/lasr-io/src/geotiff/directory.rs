//! The start of a GeoTIFF file: the header, the directory of its tags and what
//! does not fit in it, the tables of the tiles last.

use std::io::{self, Write};

use lasr_core::NODATA;
use lasr_core::grid::Grid;
use lasr_core::raster::TILE_SIZE;

use super::crs::Keys;
use super::tile::MOST_BYTES;
use super::xml;

const TILE_OFFSETS: u16 = 324;
const TILE_BYTE_COUNTS: u16 = 325;

/// The type of the values of a tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Value {
    Ascii = 2,
    Short = 3,
    Long = 4,
    Double = 12,
    Long8 = 16,
}

impl Value {
    const fn size(self) -> u64 {
        match self {
            Self::Ascii => 1,
            Self::Short => 2,
            Self::Long => 4,
            Self::Double | Self::Long8 => 8,
        }
    }
}

/// The header and the directory, but for the values of the two tables.
#[derive(Clone, Debug)]
pub(super) struct Directory {
    big: bool,
    /// Up to the tables, or to the tiles when these are in the directory.
    bytes: Vec<u8>,
    /// The bytes of the whole, with the room for the tables.
    len: u64,
    /// Where the offsets and the lengths of the tiles go.
    tables: [(u64, Value); 2],
}

struct Tag {
    id: u16,
    value: Value,
    count: u64,
    /// Nothing for the tables.
    bytes: Vec<u8>,
}

impl Tag {
    fn new(id: u16, value: Value, bytes: Vec<u8>) -> Self {
        Self {
            id,
            value,
            count: bytes.len() as u64 / value.size(),
            bytes,
        }
    }

    fn ascii(id: u16, text: &str) -> Self {
        Self::new(id, Value::Ascii, [text.as_bytes(), b"\0"].concat())
    }

    fn short(id: u16, values: &[u16]) -> Self {
        let bytes = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        Self::new(id, Value::Short, bytes)
    }

    fn long(id: u16, value: u32) -> Self {
        Self::new(id, Value::Long, value.to_le_bytes().into())
    }

    fn double(id: u16, values: &[f64]) -> Self {
        let bytes = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        Self::new(id, Value::Double, bytes)
    }
}

impl Directory {
    /// For a raster of `tiles` tiles, all bands together.
    pub(super) fn new(grid: &Grid, bands: &[String], tiles: u64, keys: Option<Keys>) -> Self {
        // As many as `GeoTiffPlan::new` accepts.
        let count = bands.len() as u16;
        let mut tags = vec![
            Tag::long(256, grid.ncols()),
            Tag::long(257, grid.nrows()),
            Tag::short(258, &vec![32; bands.len()]), // BitsPerSample
            Tag::short(259, &[8]),                   // Compression: Deflate
            Tag::short(262, &[1]),                   // Photometric: 0 is black
            Tag::short(277, &[count]),               // SamplesPerPixel
            // Each band in tiles of its own, which one band is anyway.
            Tag::short(284, &[if count == 1 { 1 } else { 2 }]),
            Tag::short(317, &[3]), // Predictor: floating point
            Tag::long(322, TILE_SIZE),
            Tag::long(323, TILE_SIZE),
        ];
        let table = |id, value| Tag {
            id,
            value,
            count: tiles,
            bytes: Vec::new(),
        };
        tags.push(table(TILE_OFFSETS, Value::Long));
        tags.push(table(TILE_BYTE_COUNTS, Value::Long));
        if count > 1 {
            // ExtraSamples: bands that are no colour, unspecified.
            tags.push(Tag::short(338, &vec![0; bands.len() - 1]));
        }
        tags.push(Tag::short(339, &vec![3; bands.len()])); // SampleFormat: float
        let r = grid.resolution();
        tags.push(Tag::double(33550, &[r, r, 0.0])); // ModelPixelScale
        // ModelTiepoint: the north-west corner of the first cell.
        let corner = [0.0, 0.0, 0.0, grid.xmin(), grid.ymax(), 0.0];
        tags.push(Tag::double(33922, &corner));
        if let Some(keys) = keys {
            tags.push(Tag::new(34735, Value::Short, keys.directory));
            if !keys.doubles.is_empty() {
                tags.push(Tag::new(34736, Value::Double, keys.doubles));
            }
            if !keys.ascii.is_empty() {
                tags.push(Tag::new(34737, Value::Ascii, keys.ascii));
            }
        }
        if let Some(names) = names(bands) {
            tags.push(Tag::ascii(42112, &names)); // GDAL_METADATA
        }
        tags.push(Tag::ascii(42113, &NODATA.to_string())); // GDAL_NODATA

        // With tiles that do not compress, each with a byte that evens it.
        let small = Self::place(&tags, false);
        let most = tiles.saturating_mul(MOST_BYTES as u64 + 1);
        if small.len.saturating_add(most) <= u64::from(u32::MAX) {
            return small;
        }
        for tag in &mut tags {
            if tag.id == TILE_OFFSETS {
                tag.value = Value::Long8;
            }
        }
        Self::place(&tags, true)
    }

    fn place(tags: &[Tag], big: bool) -> Self {
        // The bytes of a count or an offset.
        let word = if big { 8 } else { 4 };
        let number = |v: u64| v.to_le_bytes().into_iter().take(word);
        let mut bytes = Vec::new();
        bytes.extend(b"II");
        if big {
            bytes.extend([43u16, 8, 0].iter().flat_map(|v| v.to_le_bytes()));
            bytes.extend(16u64.to_le_bytes());
            bytes.extend((tags.len() as u64).to_le_bytes());
        } else {
            bytes.extend(42u16.to_le_bytes());
            bytes.extend(8u32.to_le_bytes());
            bytes.extend((tags.len() as u16).to_le_bytes());
        }
        // Behind the directory, whose last word says that no other follows,
        // the values that do not fit in it, then the two tables.
        let start = bytes.len() + tags.len() * (4 + 2 * word) + word;
        let mut end = start.next_multiple_of(8) as u64;
        let mut values = vec![0; end as usize - start];
        let mut tables = [(0, Value::Long); 2];
        let is_table = |t: &&Tag| matches!(t.id, TILE_OFFSETS | TILE_BYTE_COUNTS);
        let mut entries = Vec::new();
        for tag in tags
            .iter()
            .filter(|t| !is_table(t))
            .chain(tags.iter().filter(is_table))
        {
            let len = tag.count * tag.value.size();
            let place = if len <= word as u64 {
                None
            } else {
                let at = end;
                end = (end + len).next_multiple_of(8);
                if !is_table(&tag) {
                    values.extend(&tag.bytes);
                    values.resize((end - start as u64) as usize, 0);
                }
                Some(at)
            };
            entries.push((tag, place));
        }
        // By their number, as a reader may expect them.
        entries.sort_by_key(|(tag, _)| tag.id);
        for (tag, place) in entries {
            bytes.extend(tag.id.to_le_bytes());
            bytes.extend((tag.value as u16).to_le_bytes());
            bytes.extend(number(tag.count));
            if is_table(&tag) {
                let at = place.unwrap_or(bytes.len() as u64);
                tables[usize::from(tag.id == TILE_BYTE_COUNTS)] = (at, tag.value);
            }
            match place {
                Some(at) => bytes.extend(number(at)),
                None => {
                    let end = bytes.len() + word;
                    bytes.extend(&tag.bytes);
                    bytes.resize(end, 0);
                }
            }
        }
        bytes.extend(number(0));
        bytes.extend(values);
        Self {
            big,
            bytes,
            len: end,
            tables,
        }
    }

    pub(super) fn is_big(&self) -> bool {
        self.big
    }

    /// Where the tiles start.
    pub(super) fn len(&self) -> u64 {
        self.len
    }

    pub(super) fn tables(&self) -> [(u64, Value); 2] {
        self.tables
    }

    /// Writes the start of the file, zeros for the tables.
    pub(super) fn write(&self, out: &mut impl Write) -> io::Result<()> {
        out.write_all(&self.bytes)?;
        let mut left = self.len - self.bytes.len() as u64;
        let zeros = [0; 1 << 13];
        while left > 0 {
            let n = left.min(zeros.len() as u64);
            out.write_all(&zeros[..n as usize])?;
            left -= n;
        }
        Ok(())
    }
}

/// The names of the bands as GDAL keeps them, in its own XML; `None` when none
/// has a name.
fn names(bands: &[String]) -> Option<String> {
    let mut text = String::from("<GDALMetadata>\n");
    let start = text.len();
    for (i, name) in bands.iter().enumerate().filter(|(_, n)| !n.is_empty()) {
        text += &format!("  <Item name=\"DESCRIPTION\" sample=\"{i}\" role=\"description\">");
        // Twice, as GDAL does: it undoes it when it parses the text, and again
        // when it takes the name.
        let mut once = String::new();
        xml::push(&mut once, name);
        xml::push(&mut text, &once);
        text += "</Item>\n";
    }
    (text.len() > start).then(|| text + "</GDALMetadata>\n")
}
