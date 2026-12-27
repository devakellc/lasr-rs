//! The start of a GeoTIFF file: the header, the directory of its tags and what
//! does not fit in it, the tables of the tiles last.

use std::io::{self, Write};

use lasrust_core::NODATA;
use lasrust_core::grid::Grid;
use lasrust_core::raster::TILE_SIZE;

use super::crs::Keys;
use super::tile::{FRAME, MOST_BYTES};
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

/// What GDAL writes between the header and the directories of a file that is made
/// to be read from afar, so that its reader can rely on the order of what follows.
/// The last space is part of it: a program that changes the file puts `YES` there.
const GHOST: [&str; 2] = [
    "LAYOUT=IFDS_BEFORE_DATA\nBLOCK_ORDER=ROW_MAJOR\nBLOCK_LEADER=SIZE_AS_UINT4\n\
     BLOCK_TRAILER=LAST_4_BYTES_REPEATED\n",
    "KNOWN_INCOMPATIBLE_EDITION=NO\n ",
];

/// The header and the directories, but for the values of their two tables.
#[derive(Clone, Debug)]
pub(super) struct Directory {
    big: bool,
    /// Up to the tables, or to the tiles when these are in the directory.
    bytes: Vec<u8>,
    /// The bytes of the whole, with the room for the tables.
    len: u64,
    /// Where the offsets and the lengths of the tiles go, for each directory.
    tables: Vec<[(u64, Value); 2]>,
    /// The tiles of each.
    tiles: Vec<u64>,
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

    /// The bytes of its values.
    fn len(&self) -> u64 {
        self.count * self.value.size()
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

/// The tags of an image of so many rows and columns, but for what a raster alone has.
fn image([nrows, ncols]: [u32; 2], bands: usize, tiles: u64) -> Vec<Tag> {
    // As many as `GeoTiffPlan::new` accepts.
    let count = bands as u16;
    let table = |id| Tag {
        id,
        value: Value::Long,
        count: tiles,
        bytes: Vec::new(),
    };
    let mut tags = vec![
        Tag::long(256, ncols),
        Tag::long(257, nrows),
        Tag::short(258, &vec![32; bands]), // BitsPerSample
        Tag::short(259, &[8]),             // Compression: Deflate
        Tag::short(262, &[1]),             // Photometric: 0 is black
        Tag::short(277, &[count]),         // SamplesPerPixel
        // Each band in tiles of its own, which one band is anyway.
        Tag::short(284, &[if count == 1 { 1 } else { 2 }]),
        Tag::short(317, &[3]), // Predictor: floating point
        Tag::long(322, TILE_SIZE),
        Tag::long(323, TILE_SIZE),
        table(TILE_OFFSETS),
        table(TILE_BYTE_COUNTS),
        Tag::short(339, &vec![3; bands]), // SampleFormat: float
        Tag::ascii(42113, &NODATA.to_string()), // GDAL_NODATA
    ];
    if count > 1 {
        // ExtraSamples: bands that are no colour, unspecified.
        tags.push(Tag::short(338, &vec![0; bands - 1]));
    }
    tags
}

/// The tags of a raster: those of its image, its place, its CRS and its names.
fn raster(grid: &Grid, bands: &[String], tiles: u64, keys: Option<Keys>) -> Vec<Tag> {
    let mut tags = image([grid.nrows(), grid.ncols()], bands.len(), tiles);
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
    tags
}

impl Directory {
    /// For a raster of `tiles` tiles, all bands together.
    pub(super) fn new(grid: &Grid, bands: &[String], tiles: u64, keys: Option<Keys>) -> Self {
        // Tiles that do not compress, each with a byte that evens it.
        let most = tiles.saturating_mul(MOST_BYTES as u64 + 1);
        Self::sized(vec![raster(grid, bands, tiles, keys)], "", most)
    }

    /// For a raster and its overviews, of which `overviews` has the rows, the columns
    /// and the tiles, the largest first.
    pub(super) fn with_overviews(
        grid: &Grid,
        bands: &[String],
        tiles: u64,
        keys: Option<Keys>,
        overviews: &[([u32; 2], u64)],
    ) -> Self {
        let mut images = vec![raster(grid, bands, tiles, keys)];
        for &(size, tiles) in overviews {
            let mut tags = image(size, bands.len(), tiles);
            tags.push(Tag::long(254, 1)); // NewSubfileType: an overview
            images.push(tags);
        }
        let [order, end] = GHOST;
        let bands = if bands.len() > 1 {
            "INTERLEAVE=BAND\n"
        } else {
            ""
        };
        let ghost = format!("{order}{bands}{end}");
        let size = ghost.len();
        let ghost = format!("GDAL_STRUCTURAL_METADATA_SIZE={size:06} bytes\n{ghost}");
        let tiles = tiles + overviews.iter().map(|(_, tiles)| tiles).sum::<u64>();
        let most = tiles.saturating_mul((MOST_BYTES + FRAME) as u64);
        Self::sized(images, &ghost, most)
    }

    /// A BigTIFF when so many bytes after the directories would pass 4 GiB.
    fn sized(mut images: Vec<Vec<Tag>>, ghost: &str, most: u64) -> Self {
        for tags in &mut images {
            // By their number, as a reader may expect them.
            tags.sort_by_key(|tag| tag.id);
        }
        let small = Self::place(&images, ghost, false);
        if small.len.saturating_add(most) <= u64::from(u32::MAX) {
            return small;
        }
        for tag in images.iter_mut().flatten() {
            if tag.id == TILE_OFFSETS {
                tag.value = Value::Long8;
            }
        }
        Self::place(&images, ghost, true)
    }

    fn place(images: &[Vec<Tag>], ghost: &str, big: bool) -> Self {
        // The bytes of a count or an offset.
        let word = if big { 8 } else { 4 };
        let number = |v: u64| v.to_le_bytes().into_iter().take(word);
        let is_table = |t: &Tag| matches!(t.id, TILE_OFFSETS | TILE_BYTE_COUNTS);
        let of_header = if big { 16 } else { 8 };
        let of_count = if big { 8 } else { 2 };
        let count = |tags: &Vec<Tag>| tags.iter().find(|t| is_table(t)).map_or(0, |t| t.count);
        // Each directory with the values that do not fit in it behind it, then the
        // tables of all.
        let first = (of_header + ghost.len()).next_multiple_of(2) as u64;
        let mut starts = vec![first];
        let mut end = first;
        for tags in images {
            end += (of_count + tags.len() * (4 + 2 * word) + word) as u64;
            for tag in tags.iter().filter(|t| !is_table(t)) {
                if tag.len() > word as u64 {
                    end = end.next_multiple_of(8) + tag.len();
                }
            }
            end = end.next_multiple_of(8);
            starts.push(end);
        }
        let mut bytes = Vec::new();
        bytes.extend(b"II");
        if big {
            bytes.extend([43u16, 8, 0].iter().flat_map(|v| v.to_le_bytes()));
        } else {
            bytes.extend(42u16.to_le_bytes());
        }
        bytes.extend(number(first));
        bytes.extend(ghost.as_bytes());
        let mut tables = Vec::with_capacity(images.len());
        for (index, tags) in images.iter().enumerate() {
            bytes.resize(starts[index] as usize, 0);
            let count = (tags.len() as u64).to_le_bytes();
            bytes.extend(&count[..of_count]);
            let after = bytes.len() + tags.len() * (4 + 2 * word) + word;
            let mut values = Vec::new();
            let mut of_image = [(0, Value::Long); 2];
            for tag in tags {
                bytes.extend(tag.id.to_le_bytes());
                bytes.extend((tag.value as u16).to_le_bytes());
                bytes.extend(number(tag.count));
                let fits = tag.len() <= word as u64;
                if is_table(tag) {
                    let at = if fits {
                        bytes.len() as u64
                    } else {
                        let at = end;
                        end = (end + tag.len()).next_multiple_of(8);
                        at
                    };
                    of_image[usize::from(tag.id == TILE_BYTE_COUNTS)] = (at, tag.value);
                    bytes.extend(number(if fits { 0 } else { at }));
                } else if fits {
                    let end = bytes.len() + word;
                    bytes.extend(&tag.bytes);
                    bytes.resize(end, 0);
                } else {
                    let at = (after + values.len()).next_multiple_of(8);
                    values.resize(at - after, 0);
                    values.extend(&tag.bytes);
                    bytes.extend(number(at as u64));
                }
            }
            // The next directory; 0 behind the last.
            let next = starts[index + 1];
            bytes.extend(number(if index + 1 < images.len() { next } else { 0 }));
            bytes.extend(values);
            bytes.resize(next as usize, 0);
            tables.push(of_image);
        }
        Self {
            big,
            bytes,
            len: end,
            tables,
            tiles: images.iter().map(count).collect(),
        }
    }

    pub(super) fn is_big(&self) -> bool {
        self.big
    }

    /// Where the tiles start.
    pub(super) fn len(&self) -> u64 {
        self.len
    }

    /// Those of the raster first, then those of its overviews.
    pub(super) fn tables(&self) -> &[[(u64, Value); 2]] {
        &self.tables
    }

    /// The number of tiles of each.
    pub(super) fn tiles(&self) -> &[u64] {
        &self.tiles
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
