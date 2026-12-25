//! A checker of the layout of a Cloud Optimized GeoTIFF (IO-60), from the bytes, the TIFF
//! 6.0 and BigTIFF documents and the page of GDAL's COG driver, and not through the reader
//! or the writer. GDAL's script looks at the first band alone; this looks at every tile of
//! every band and image. Each kind of damage is made by a test, and must be found.

use std::collections::BTreeMap;
use std::ops::Range;

const SIDE: u64 = 512;
const RAW: usize = 512 * 512 * 4;

/// An image of the file.
#[derive(Debug)]
pub struct Image {
    pub size: [u64; 2],
    pub bands: u64,
    /// The bytes of its tiles, in the order of the tables.
    pub tiles: Vec<Range<usize>>,
    /// Where its directory is, and where the number of the next one stands.
    pub directory: usize,
    next: usize,
    /// Where the values of each tag are, and how many bytes one has.
    pub values: BTreeMap<u16, (Range<usize>, usize)>,
}

fn number(bytes: &[u8]) -> u64 {
    let digits = bytes.iter().rev();
    digits.fold(0, |v, &b| v << 8 | u64::from(b))
}

struct File<'a> {
    bytes: &'a [u8],
    /// The bytes of a count or an offset.
    word: usize,
}

impl File<'_> {
    fn at(&self, start: usize, len: usize) -> Result<&[u8], String> {
        let end = start
            .checked_add(len)
            .filter(|&end| end <= self.bytes.len());
        let end = end.ok_or_else(|| format!("{len} bytes at {start} are beyond the file"))?;
        Ok(&self.bytes[start..end])
    }

    fn image(&self, at: usize) -> Result<Image, String> {
        let word = self.word;
        let of_count = if word == 8 { 8 } else { 2 };
        let count = number(self.at(at, of_count)?) as usize;
        let mut values = BTreeMap::new();
        for entry in 0..count {
            let entry = at + of_count + entry * (4 + 2 * word);
            let id = number(self.at(entry, 2)?) as u16;
            let size = match number(self.at(entry + 2, 2)?) {
                2 => 1,
                3 => 2,
                4 => 4,
                12 | 16 => 8,
                other => return Err(format!("tag {id} has the type {other}")),
            };
            let len = size * number(self.at(entry + 4, word)?) as usize;
            let mut start = entry + 4 + word;
            if len > word {
                start = number(self.at(start, word)?) as usize;
            }
            self.at(start, len)?;
            if values.last_key_value().is_some_and(|(last, _)| *last >= id) {
                return Err(format!("tag {id} is not in its order"));
            }
            values.insert(id, (start..start + len, size));
        }
        let all = |id: u16| -> Result<Vec<u64>, String> {
            let (range, size) = values.get(&id).ok_or_else(|| format!("no tag {id}"))?;
            Ok(self.bytes[range.clone()]
                .chunks(*size)
                .map(number)
                .collect())
        };
        let one = |id: u16| Ok::<_, String>(all(id)?.first().copied().unwrap_or(0));
        for (id, is) in [(259, 8), (317, 3), (322, SIDE), (323, SIDE)] {
            if one(id)? != is {
                return Err(format!("tag {id} is {} and not {is}", one(id)?));
            }
        }
        let (size, bands) = ([one(257)?, one(256)?], one(277)?);
        if bands > 1 && one(284)? != 2 {
            return Err("the bands are not separate".into());
        }
        let (offsets, counts) = (all(324)?, all(325)?);
        let count = size.iter().map(|n| n.div_ceil(SIDE)).product::<u64>() * bands;
        if [offsets.len(), counts.len()] != [count as usize; 2] {
            return Err(format!("the tables have not {count} tiles"));
        }
        let tiles = offsets.iter().zip(counts);
        let tiles = tiles.map(|(&at, n)| at as usize..(at + n) as usize);
        Ok(Image {
            size,
            bands,
            tiles: tiles.collect(),
            directory: at,
            next: at + of_count + values.len() * (4 + 2 * word),
            values,
        })
    }
}

/// The images of a file that is laid out as a COG of lasr-rs is; else what is
/// wrong with it.
pub fn check(bytes: &[u8]) -> Result<Vec<Image>, String> {
    let head = bytes.get(..8).ok_or("no header")?;
    let word = match &head[..4] {
        b"II\x2a\0" => 4,
        b"II\x2b\0" if head[4..] == [8, 0, 0, 0] => 8,
        _ => return Err("no TIFF of this byte order".into()),
    };
    let file = File { bytes, word };
    // The description of the layout stands right behind the header.
    let start = 2 * word;
    let line = file.at(start, 43)?;
    let digits = line
        .strip_prefix(b"GDAL_STRUCTURAL_METADATA_SIZE=")
        .and_then(|rest| rest.strip_suffix(b" bytes\n"))
        .and_then(|digits| std::str::from_utf8(digits).ok()?.parse::<usize>().ok());
    let len = digits.ok_or("no description of the layout")?;
    let text = std::str::from_utf8(file.at(start + 43, len)?).map_err(|e| e.to_string())?;
    let first = number(file.at(word, word)?) as usize;
    if first != (start + 43 + len).next_multiple_of(2) {
        return Err("the first directory is not behind the description".into());
    }
    let mut images: Vec<Image> = Vec::new();
    let mut next = first;
    while next != 0 {
        if images.last().is_some_and(|last| next <= last.directory) || next % 2 == 1 {
            return Err(format!("the directory at {next} is not in its order"));
        }
        let image = file.image(next)?;
        next = number(file.at(image.next, word)?) as usize;
        images.push(image);
    }
    let mut lines = vec![
        "LAYOUT=IFDS_BEFORE_DATA",
        "BLOCK_ORDER=ROW_MAJOR",
        "BLOCK_LEADER=SIZE_AS_UINT4",
        "BLOCK_TRAILER=LAST_4_BYTES_REPEATED",
    ];
    if images[0].bands > 1 {
        lines.push("INTERLEAVE=BAND");
    }
    lines.extend(["KNOWN_INCOMPATIBLE_EDITION=NO", " "]);
    if !text.split('\n').eq(lines) {
        return Err(format!("the description is {text:?}"));
    }
    // From the full image to the smallest, each half of the one before.
    for (index, image) in images.iter().enumerate() {
        let kind = image.values.get(&254);
        let kind = kind.map_or(0, |(at, _)| number(&bytes[at.clone()]));
        let expected = match index.checked_sub(1) {
            None => image.size,
            Some(before) => images[before].size.map(|n| (n / 2).max(1)),
        };
        if kind != u64::from(index > 0) || image.size != expected || image.bands != images[0].bands
        {
            return Err(format!("image {index} is no overview of the one before it"));
        }
    }
    if images
        .last()
        .is_some_and(|last| last.size.iter().any(|&n| n > SIDE))
    {
        return Err("an overview is missing".into());
    }
    // Everything but the tiles lies before them.
    let of_tags = images.iter().flat_map(|image| image.values.values());
    let of_tags = of_tags.map(|(at, _)| at.end);
    let ends = images.iter().map(|image| image.next + word);
    let mut end = of_tags.chain(ends).max().unwrap_or(0).next_multiple_of(8);
    // The tiles, from the smallest image to the full one, without a byte between them.
    for (index, image) in images.iter().enumerate().rev() {
        for (place, tile) in image.tiles.iter().enumerate() {
            let what = format!("tile {place} of image {index}");
            if tile.start != end + 4 || tile.len() < 4 {
                return Err(format!(
                    "{what} is at {tile:?}, and the one before ends at {end}"
                ));
            }
            let packed = file.at(tile.start, tile.len())?;
            if number(file.at(end, 4)?) != tile.len() as u64 {
                return Err(format!("{what} does not stand behind its length"));
            }
            if *file.at(tile.end, 4)? != packed[tile.len() - 4..] {
                return Err(format!("{what} does not end with its last bytes again"));
            }
            let cells = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(packed, RAW);
            if !cells.is_ok_and(|cells| cells.len() == RAW) {
                return Err(format!("{what} cannot be unpacked"));
            }
            end = tile.end + 4;
        }
    }
    if end != bytes.len() {
        return Err(format!("{} bytes, of which {end} are used", bytes.len()));
    }
    Ok(images)
}
