//! A small reader of the files that lasr-rs writes, made from the TIFF 6.0,
//! BigTIFF and GeoTIFF documents and not from the writer. It refuses what a
//! reader may stumble over: tags out of order, values and tiles at odd bytes,
//! beyond the file or over each other. It belongs to no crate: test targets
//! include it with `#[path]`.

#![allow(dead_code)]

use std::collections::BTreeMap;

pub const SIDE: usize = 512;

/// The values of a tag, as numbers or as text.
#[derive(Clone, Debug, PartialEq)]
pub enum Tag {
    Integers(Vec<u64>),
    Doubles(Vec<f64>),
    Text(Vec<u8>),
}

pub struct Tiff<'a> {
    read: &'a dyn Fn(u64, usize) -> Vec<u8>,
    pub big: bool,
    pub tags: BTreeMap<u16, Tag>,
    pub ncols: usize,
    pub nrows: usize,
    pub nbands: usize,
}

fn integer(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .rev()
        .fold(0, |v, &b| v.checked_mul(256).unwrap() + u64::from(b))
}

impl<'a> Tiff<'a> {
    /// The file of `len` bytes whose bytes `read` gives.
    pub fn open(len: u64, read: &'a dyn Fn(u64, usize) -> Vec<u8>) -> Self {
        let head = read(0, 16);
        assert_eq!(&head[..2], b"II");
        let big = match integer(&head[2..4]) {
            42 => false,
            43 => {
                assert_eq!(head[4..8], [8, 0, 0, 0]);
                true
            }
            other => panic!("no TIFF: {other}"),
        };
        let word = if big { 8 } else { 4 };
        let at = integer(&head[word..2 * word]);
        assert_eq!(at % 2, 0);
        let width = if big { 8 } else { 2 };
        let count = integer(&read(at, width)) as usize;
        let entry = 4 + 2 * word;
        let bytes = read(at + width as u64, count * entry + word);
        assert_eq!(integer(&bytes[count * entry..]), 0, "another directory");
        // What is taken of the file: no two may overlap.
        let mut taken = vec![(0, 2 * word as u64), (at, (width + bytes.len()) as u64)];
        let mut tags = BTreeMap::new();
        for e in bytes[..count * entry].chunks_exact(entry) {
            let id = integer(&e[..2]) as u16;
            let size = match integer(&e[2..4]) {
                2 => 1,
                3 => 2,
                4 => 4,
                12 | 16 => 8,
                other => panic!("type {other} of tag {id}"),
            };
            let n = integer(&e[4..4 + word]) as usize;
            let mut values = e[4 + word..].to_vec();
            if n * size > word {
                let at = integer(&values);
                assert_eq!(at % 2, 0, "tag {id}");
                taken.push((at, (n * size) as u64));
                values = read(at, n * size);
            }
            values.truncate(n * size);
            let tag = match integer(&e[2..4]) {
                2 => {
                    assert_eq!(values.last(), Some(&0), "tag {id}");
                    values.pop();
                    Tag::Text(values)
                }
                12 => {
                    let values = values.as_chunks().0.iter();
                    Tag::Doubles(values.map(|&b| f64::from_le_bytes(b)).collect())
                }
                _ => Tag::Integers(values.chunks_exact(size).map(integer).collect()),
            };
            if let Some((&last, _)) = tags.last_key_value() {
                assert!(last < id, "tag {id} after {last}");
            }
            tags.insert(id, tag);
        }
        let mut tiff = Self {
            read,
            big,
            tags,
            ncols: 0,
            nrows: 0,
            nbands: 0,
        };
        let size = [256, 257, 277].map(|tag| tiff.integers(tag)[0] as usize);
        [tiff.ncols, tiff.nrows, tiff.nbands] = size;
        let bands = tiff.nbands;
        assert_eq!(tiff.integers(258), vec![32; bands]);
        assert_eq!(tiff.integers(259), [8]);
        assert_eq!(tiff.integers(262), [1]);
        assert_eq!(tiff.integers(284), [if bands == 1 { 1 } else { 2 }]);
        assert_eq!(tiff.integers(317), [3]);
        assert_eq!(
            (tiff.integers(322), tiff.integers(323)),
            (&[512][..], &[512][..])
        );
        assert_eq!(tiff.integers(339), vec![3; bands]);
        assert_eq!(tiff.tags.contains_key(&338), bands > 1);
        let (offsets, counts) = (tiff.integers(324), tiff.integers(325));
        let tiles = tiff.ncols.div_ceil(SIDE) * tiff.nrows.div_ceil(SIDE) * bands;
        assert_eq!((offsets.len(), counts.len()), (tiles, tiles));
        for (&at, &n) in offsets.iter().zip(counts) {
            assert_eq!(at == 0, n == 0);
            assert_eq!(at % 2, 0);
            if n > 0 {
                taken.push((at, n));
            }
        }
        taken.sort_unstable();
        for pair in taken.windows(2) {
            assert!(pair[0].0 + pair[0].1 <= pair[1].0, "{pair:?}");
        }
        let last = taken.last().unwrap();
        assert!(last.0 + last.1 <= len, "{last:?} beyond {len}");
        tiff
    }

    pub fn integers(&self, tag: u16) -> &[u64] {
        match &self.tags[&tag] {
            Tag::Integers(v) => v,
            other => panic!("tag {tag}: {other:?}"),
        }
    }

    pub fn doubles(&self, tag: u16) -> &[f64] {
        match &self.tags[&tag] {
            Tag::Doubles(v) => v,
            other => panic!("tag {tag}: {other:?}"),
        }
    }

    pub fn text(&self, tag: u16) -> &str {
        match &self.tags[&tag] {
            Tag::Text(v) => std::str::from_utf8(v).unwrap(),
            other => panic!("tag {tag}: {other:?}"),
        }
    }

    /// The tiles of a row and of a band.
    fn layout(&self) -> (usize, usize) {
        let across = self.ncols.div_ceil(SIDE);
        (across, across * self.nrows.div_ceil(SIDE))
    }

    /// A tile, or `None` for one left out.
    pub fn tile(&self, band: usize, row: usize, col: usize) -> Option<Vec<f32>> {
        let (across, of_band) = self.layout();
        let i = band * of_band + row * across + col;
        let (at, n) = (self.integers(324)[i], self.integers(325)[i] as usize);
        if n == 0 {
            return None;
        }
        let packed = (self.read)(at, n);
        let raw = SIDE * SIDE * 4;
        let bytes = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&packed, raw).unwrap();
        assert_eq!(bytes.len(), raw);
        let mut cells = Vec::new();
        let mut row = [0u8; SIDE * 4];
        for bytes in bytes.as_chunks::<{ SIDE * 4 }>().0 {
            let mut sum = 0u8;
            let mut i = 0;
            // Loops that are fast enough unoptimised.
            while i < SIDE * 4 {
                sum = sum.wrapping_add(bytes[i]);
                row[i] = sum;
                i += 1;
            }
            i = 0;
            while i < SIDE {
                let value = [row[i], row[SIDE + i], row[2 * SIDE + i], row[3 * SIDE + i]];
                cells.push(f32::from_be_bytes(value));
                i += 1;
            }
        }
        Some(cells)
    }

    /// The cells of a band, row by row, as a reader shows them: tiles left out
    /// are no-data. What a tile holds beyond the raster is no-data too.
    pub fn band(&self, band: usize) -> Vec<f32> {
        let nodata: f32 = self.text(42113).parse().unwrap();
        let mut out = vec![nodata; self.ncols * self.nrows];
        for row in 0..self.nrows.div_ceil(SIDE) {
            for col in 0..self.ncols.div_ceil(SIDE) {
                let Some(cells) = self.tile(band, row, col) else {
                    continue;
                };
                assert!(cells.iter().any(|&v| v != nodata), "a tile of no-data");
                let (first, left) = (col * SIDE, col * SIDE + row * SIDE * self.ncols);
                let held = SIDE.min(self.ncols - first);
                for (i, line) in cells.as_chunks::<SIDE>().0.iter().enumerate() {
                    let held = if row * SIDE + i < self.nrows { held } else { 0 };
                    let (inside, beyond) = line.split_at(held);
                    if held > 0 {
                        out[left + i * self.ncols..][..held].copy_from_slice(inside);
                    }
                    assert!(beyond.iter().all(|&v| v == nodata), "beyond the raster");
                }
            }
        }
        out
    }

    /// The west edge, the north edge and the resolution.
    pub fn origin(&self) -> [f64; 3] {
        let scale = self.doubles(33550);
        assert_eq!((scale.len(), scale[0], scale[2]), (3, scale[1], 0.0));
        let tie = self.doubles(33922);
        assert_eq!((tie.len(), &tie[..3], tie[5]), (6, &[0.0; 3][..], 0.0));
        [tie[3], tie[4], scale[0]]
    }

    /// The bytes of the key directory.
    pub fn keys(&self) -> Option<Vec<u8>> {
        self.tags.get(&34735)?;
        let words = self.integers(34735).iter();
        Some(words.flat_map(|&v| (v as u16).to_le_bytes()).collect())
    }
}

/// A VRT as lasr-rs writes it, one element to a line. The rasters that it lists are
/// read by who asks for its cells.
pub struct Vrt {
    pub ncols: usize,
    pub nrows: usize,
    /// The west edge, the north edge and the resolution.
    pub origin: [f64; 3],
    pub bands: Vec<VrtBand>,
}

pub struct VrtBand {
    pub name: String,
    /// The names of the files from the directory of the VRT, each with the row and the
    /// column of its first cell.
    pub files: Vec<(String, [usize; 2])>,
}

impl Vrt {
    pub fn parse(text: &str) -> Self {
        fn after<'t>(line: &'t str, start: &str, end: &str) -> Option<&'t str> {
            let rest = &line[line.find(start)? + start.len()..];
            Some(&rest[..rest.find(end)?])
        }
        let number = |line: &str, name: &str| {
            let of = after(line, &format!(" {name}=\""), "\"").unwrap();
            of.parse::<usize>().unwrap()
        };
        let mut lines = text.lines();
        let head = lines.next().unwrap();
        let mut vrt = Self {
            ncols: number(head, "rasterXSize"),
            nrows: number(head, "rasterYSize"),
            origin: [0.0; 3],
            bands: Vec::new(),
        };
        for line in lines {
            if let Some(numbers) = after(line, "<GeoTransform>", "<") {
                let of: Vec<f64> = numbers.split(", ").map(|n| n.parse().unwrap()).collect();
                assert_eq!([of[1], 0.0, 0.0], [-of[5], of[2], of[4]]);
                vrt.origin = [of[0], of[3], of[1]];
            } else if line.contains("<VRTRasterBand") {
                assert_eq!(number(line, "band"), vrt.bands.len() + 1);
                vrt.bands.push(VrtBand {
                    name: String::new(),
                    files: Vec::new(),
                });
            }
            let Some(band) = vrt.bands.last_mut() else {
                continue;
            };
            if let Some(name) = after(line, "<Description>", "</") {
                band.name = name.to_owned();
            } else if let Some(name) = after(line, "<SourceFilename relativeToVRT=\"1\">", "</") {
                let name = ["&lt;<", "&gt;>", "&quot;\"", "&#32; ", "&amp;&"]
                    .iter()
                    .fold(name.to_owned(), |name, of| {
                        let (escaped, plain) = of.split_at(of.len() - 1);
                        name.replace(escaped, plain)
                    });
                band.files.push((name, [0; 2]));
            } else if line.contains("<DstRect ") {
                let at = ["yOff", "xOff"].map(|name| number(line, name));
                band.files.last_mut().unwrap().1 = at;
            }
        }
        vrt
    }

    /// The cells of a band, row by row: where files overlap the last that has a value.
    /// `read` gives the bytes of a file by its name.
    pub fn band(&self, band: usize, read: &dyn Fn(&str) -> Vec<u8>) -> Vec<f32> {
        let mut cells = vec![-9999.0; self.ncols * self.nrows];
        for (name, [row, col]) in &self.bands[band].files {
            let bytes = read(name);
            let part = |at: u64, n: usize| bytes[at as usize..][..n].to_vec();
            let tiff = Tiff::open(bytes.len() as u64, &part);
            let [west, north, res] = tiff.origin();
            assert_eq!(res, self.origin[2]);
            let near = |a: f64, b: f64| (a - b).abs() < 0.01 * res;
            assert!(near(west, self.origin[0] + *col as f64 * res), "{name}");
            assert!(near(north, self.origin[1] - *row as f64 * res), "{name}");
            for (i, value) in tiff.band(band).into_iter().enumerate() {
                if value != -9999.0 {
                    let (r, c) = (i / tiff.ncols, i % tiff.ncols);
                    cells[(row + r) * self.ncols + col + c] = value;
                }
            }
        }
        cells
    }
}
