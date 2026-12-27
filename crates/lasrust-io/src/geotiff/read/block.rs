//! A strip or a tile: its compression, its predictor and its samples.

use std::fmt;
use std::ops::Range;

use lasrust_core::raster::NODATA;
use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::inflate_flags::{
    TINFL_FLAG_COMPUTE_ADLER32, TINFL_FLAG_PARSE_ZLIB_HEADER,
    TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
};
use miniz_oxide::inflate::core::{DecompressorOxide, decompress};
use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};
use weezl::{BitOrder, LzwStatus};

/// A compression that is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Codec {
    None,
    Lzw,
    Deflate,
    Zstd,
}

impl Codec {
    /// The one of a tag 259, else the name of what it says.
    pub(super) fn of(tag: u64) -> Result<Self, String> {
        let name = match tag {
            1 => return Ok(Self::None),
            5 => return Ok(Self::Lzw),
            // The number that Adobe registered, and that of before.
            8 | 32946 => return Ok(Self::Deflate),
            50000 => return Ok(Self::Zstd),
            2 => "CCITT RLE",
            3 => "CCITT fax 3",
            4 => "CCITT fax 4",
            6 => "JPEG in its old form",
            7 => "JPEG",
            32773 => "PackBits",
            34712 => "JPEG 2000",
            34887 => "LERC",
            34925 => "LZMA",
            50001 => "WebP",
            50002 | 52546 => "JPEG XL",
            _ => return Err(format!("of the number {tag}")),
        };
        Err(format!("{name} ({tag})"))
    }

    /// The most bytes that so many compressed ones can hold. Deflate copies at
    /// most 258 bytes for 2 bits. A code of LZW, of at least 9 bits, stands for
    /// at most 4,096 bytes. A block of ZSTD takes 4 bytes at least and gives at
    /// most 128 KiB.
    fn most_unpacked(self, stored: u64) -> u64 {
        stored.saturating_mul(match self {
            Self::None => 1,
            Self::Lzw => 4096,
            Self::Deflate => 1032,
            Self::Zstd => 32 << 10,
        })
    }

    /// The most bytes that a compressed block takes in a file that is read:
    /// LZW, the worst, writes 12 bits for a byte.
    pub(super) fn most_stored(unpacked: u64) -> u64 {
        unpacked.saturating_mul(2).saturating_add(64 << 10)
    }

    /// What unpacking a block of so many bytes holds beside it.
    pub(super) fn memory(self, block: u64) -> u64 {
        match self {
            Self::None => 0,
            // Tables, and with Deflate what lies beyond the cells.
            Self::Lzw => 128 << 10,
            Self::Deflate => 256 << 10,
            // What was unpacked is held once more, in a buffer whose size is a
            // power of two, and while it grows in two of them; tables, and what lies
            // beyond the cells.
            Self::Zstd => {
                let window = block.saturating_add(256 << 10);
                window.checked_next_power_of_two().unwrap_or(window) * 3 + (1 << 20)
            }
        }
    }
}

/// The bytes of a block that was unpacked, and what unpacks it.
pub(super) struct Block {
    codec: Codec,
    bytes: Vec<u8>,
    /// A row while its predictor is undone.
    row: Vec<u8>,
    deflate: Option<Box<DecompressorOxide>>,
    zstd: FrameDecoder,
    /// What a stream holds beyond the cells, which is thrown away.
    beyond: Vec<u8>,
}

/// How far back a copy of Deflate reaches.
const REACH: usize = 32 << 10;

/// The last block of a ZSTD frame, without bytes.
const LAST_BLOCK: &[u8] = &[1, 0, 0];

/// Why a stream is refused whose cells are all there: another end than its own means that
/// some of its bytes are not those that were written.
const NO_END: &str = "its data goes on after its cells and does not end as it should";

impl Block {
    pub(super) fn new(codec: Codec) -> Self {
        Self {
            codec,
            bytes: Vec::new(),
            row: Vec::new(),
            deflate: None,
            zstd: FrameDecoder::new(),
            beyond: Vec::new(),
        }
    }

    /// Unpacks the `whole` bytes of a block. More are thrown away: a last strip may be
    /// written with the rows of the others, up to `full` bytes, and some programs write
    /// more. A stream that can have a checksum is read to its end all the same, where that
    /// is; one that just stops behind the cells is taken, as by GDAL. What follows the
    /// stream is not looked at, as in libtiff.
    pub(super) fn unpack(
        &mut self,
        stored: &[u8],
        whole: usize,
        full: usize,
    ) -> Result<(), String> {
        let short = |n: usize| format!("it unpacks to {n} bytes, and its cells take {whole}");
        let most = self.codec.most_unpacked(stored.len() as u64);
        if most < whole as u64 {
            return Err(format!(
                "it is {} bytes long, which unpack to {most} at most, and its cells take {whole}",
                stored.len()
            ));
        }
        // A buffer that is as long already keeps its bytes: they are written over.
        self.bytes.resize(whole, 0);
        let filled = match self.codec {
            Codec::None => unreachable!("read as it is"),
            Codec::Deflate => self.inflate(stored, full)?,
            Codec::Lzw => lzw(stored, &mut self.bytes)?,
            Codec::Zstd => self.zstd(stored, full)?,
        };
        if filled < whole {
            return Err(short(filled));
        }
        Ok(())
    }

    fn inflate(&mut self, stored: &[u8], full: usize) -> Result<usize, String> {
        let state = self.deflate.get_or_insert_default();
        state.init();
        let flags = TINFL_FLAG_PARSE_ZLIB_HEADER
            | TINFL_FLAG_COMPUTE_ADLER32
            | TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
        let (mut status, read, n) = decompress(state, stored, &mut self.bytes, 0, flags);
        // The bytes beyond the cells.
        let mut beyond = 0;
        if status == TINFLStatus::HasMoreOutput {
            // All cells are there, and the stream may be at its end or go on.
            let mut from = &stored[read..];
            let kept = n.min(REACH);
            self.beyond.resize(4 * REACH, 0);
            self.beyond[..kept].copy_from_slice(&self.bytes[n - kept..]);
            let mut at = kept;
            while status == TINFLStatus::HasMoreOutput {
                let (read, n);
                (status, read, n) = decompress(state, from, &mut self.beyond, at, flags);
                from = &from[read..];
                beyond += n;
                if beyond > most_beyond(full) {
                    return Err(NO_END.into());
                }
                // Full: a copy may reach back into the last of it.
                at += n;
                if status == TINFLStatus::HasMoreOutput {
                    self.beyond.copy_within(at - REACH..at, 0);
                    at = REACH;
                }
            }
        }
        let has_cells = n == self.bytes.len();
        let is_cut = matches!(
            status,
            TINFLStatus::FailedCannotMakeProgress | TINFLStatus::NeedsMoreInput
        );
        match status {
            TINFLStatus::Done => Ok(n),
            TINFLStatus::Adler32Mismatch => Err("its checksum is wrong".into()),
            // Just the cells, and no end.
            _ if has_cells && beyond == 0 && is_cut => Ok(n),
            _ if has_cells => Err(NO_END.into()),
            _ if is_cut => Err(format!("its Deflate data ends after {n} bytes of cells")),
            _ => Err(format!(
                "its Deflate data is damaged after {n} bytes of cells"
            )),
        }
    }

    fn zstd(&mut self, stored: &[u8], full: usize) -> Result<usize, String> {
        let fault = |e: &dyn fmt::Display| format!("its ZSTD data is damaged: {e}");
        // A frame says how far back its copies reach, 128 MiB at the highest
        // level, and the decoder takes that much at once. No copy reaches
        // farther back than the block is long: the frame may say so.
        let window = (full.max(1 << 10) as u64).next_power_of_two();
        // Behind the 4 bytes of the magic number, a byte whose bit 5 says that
        // the next one is not there; it holds the exponent in its highest 5 bits.
        let (start, rest) = stored.split_at(stored.len().min(6));
        let mut start = start.to_vec();
        if let [_, _, _, _, flags, size] = &mut start[..]
            && *flags & 1 << 5 == 0
        {
            let least = ((window.trailing_zeros() - 10) << 3) as u8;
            *size = (*size).min(least);
        }
        // The checksum is compared here: the decoder is not to ask for it (RFC 8878,
        // 3.1.1.1.1).
        let mut hash = None;
        if let Some(flags) = start.get_mut(4)
            && *flags & 1 << 2 != 0
        {
            *flags ^= 1 << 2;
            hash = Some(Xxh64::default());
        }
        self.zstd.set_max_window_size(window);
        let mut from = std::io::Read::chain(&start[..], rest);
        self.zstd.reset(&mut from).map_err(|e| fault(&e))?;
        let (mut filled, mut beyond, mut is_cut) = (0, 0, false);
        self.beyond.resize(4 * REACH, 0);
        // The whole frame: its end tells whether all of it was as it was written.
        loop {
            // Until its end the decoder keeps what a copy may reach.
            let read = if filled < self.bytes.len() {
                let read = std::io::Read::read(&mut self.zstd, &mut self.bytes[filled..]);
                let read = read.map_err(|e| fault(&e))?;
                filled += read;
                &self.bytes[filled - read..filled]
            } else {
                let read = std::io::Read::read(&mut self.zstd, &mut self.beyond);
                let read = read.map_err(|e| fault(&e))?;
                beyond += read;
                if beyond > most_beyond(full) {
                    return Err(NO_END.into());
                }
                &self.beyond[..read]
            };
            if let Some(hash) = &mut hash {
                hash.write(read);
            }
            if !read.is_empty() {
                continue;
            }
            if self.zstd.is_finished() {
                break;
            }
            let (head, rest) = from.get_ref();
            let read = if head.is_empty() && rest.is_empty() {
                // A writer that did not finish its frame. The decoder gives the last bytes
                // of one that is finished only.
                is_cut = true;
                let mut end = LAST_BLOCK;
                self.zstd
                    .decode_blocks(&mut end, BlockDecodingStrategy::UptoBlocks(1))
            } else {
                self.zstd
                    .decode_blocks(&mut from, BlockDecodingStrategy::UptoBlocks(1))
            };
            read.map_err(|e| fault(&e))?;
        }
        if is_cut {
            return match filled == self.bytes.len() {
                true if beyond == 0 => Ok(filled),
                true => Err(NO_END.into()),
                false => Err(fault(&format!("it ends after {filled} bytes of cells"))),
            };
        }
        // 0 where the frame does not say it.
        let said = self.zstd.content_size();
        if said != 0 && said != (filled + beyond) as u64 {
            let found = filled + beyond;
            return Err(fault(&format!("it says {said} bytes and has {found}")));
        }
        let Some(hash) = hash else { return Ok(filled) };
        let (head, rest) = from.into_inner();
        let checksum: Vec<u8> = head.iter().chain(rest).take(4).copied().collect();
        if checksum.len() < 4 {
            return if beyond == 0 {
                Ok(filled)
            } else {
                Err(NO_END.into())
            };
        }
        // The lowest 32 bits.
        if checksum != (hash.end() as u32).to_le_bytes() {
            return Err("its checksum is wrong".into());
        }
        Ok(filled)
    }

    /// Undoes the predictor of a row. The samples of predictor 3 have their
    /// highest byte first then, the others as in the file.
    pub(super) fn unpredict(
        &mut self,
        row: Range<usize>,
        predictor: u8,
        sample: Sample,
        stride: usize,
        big: bool,
    ) {
        let row = &mut self.bytes[row];
        match predictor {
            2 => match sample.bytes() {
                1 => add::<1>(row, stride, big),
                2 => add::<2>(row, stride, big),
                4 => add::<4>(row, stride, big),
                _ => add::<8>(row, stride, big),
            },
            3 => {
                // The differences of bytes, `stride` apart.
                for i in stride..row.len() {
                    row[i] = row[i].wrapping_add(row[i - stride]);
                }
                // The highest bytes of all samples, then the next ones.
                self.row.clear();
                self.row.extend_from_slice(row);
                let size = sample.bytes() as usize;
                let n = row.len() / size;
                for (byte, plane) in self.row.chunks_exact(n).enumerate() {
                    for (to, &from) in row[byte..].iter_mut().step_by(size).zip(plane) {
                        *to = from;
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The bytes, which it no longer holds.
    pub(super) fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bytes)
    }
}

/// Undoes the differences between a sample of `N` bytes and the one `stride`
/// samples before it, as whole numbers, whatever they are.
fn add<const N: usize>(row: &mut [u8], stride: usize, big: bool) {
    let samples = row.as_chunks_mut::<N>().0;
    let number = |bytes: &[u8; N]| {
        let mut word = [0; 8];
        word[..N].copy_from_slice(bytes);
        if big {
            word[..N].reverse();
        }
        u64::from_le_bytes(word)
    };
    for i in stride..samples.len() {
        let sum = number(&samples[i]).wrapping_add(number(&samples[i - stride]));
        samples[i].copy_from_slice(&sum.to_le_bytes()[..N]);
        if big {
            samples[i].reverse();
        }
    }
}

/// The most bytes that a block may hold beyond its cells: as many as a whole one, and
/// what a program may add.
fn most_beyond(full: usize) -> usize {
    full.saturating_add(1 << 20)
}

/// LZW as TIFF writes it since version 6: codes from their highest bit, which
/// grow one code early. What follows the cells is not looked at: nothing there tells
/// damage, and libtiff wrote the code that ends it a bit too short until version 4.0.7,
/// where the code before it filled a width.
fn lzw(stored: &[u8], bytes: &mut [u8]) -> Result<usize, String> {
    // Before, codes were written from their lowest bit: the first one, 256, is
    // then these two bytes, and 0x80 when it starts at the highest.
    if stored.len() >= 2 && stored[0] == 0 && stored[1] & 1 == 1 {
        return Err("its LZW data is in the form of before TIFF 6, which is not read".into());
    }
    let mut decoder = weezl::decode::Configuration::with_tiff_size_switch(BitOrder::Msb, 8).build();
    let (mut from, mut filled) = (stored, 0);
    while filled < bytes.len() {
        let step = decoder.decode_bytes(from, &mut bytes[filled..]);
        from = &from[step.consumed_in..];
        filled += step.consumed_out;
        match step.status {
            Ok(LzwStatus::Ok) => {}
            Ok(LzwStatus::Done | LzwStatus::NoProgress) => break,
            // The decoder looks at some codes at once, also behind the cells.
            Err(_) if filled == bytes.len() => break,
            Err(e) => {
                return Err(format!(
                    "its LZW data is damaged after {filled} bytes of cells: {e}"
                ));
            }
        }
    }
    Ok(filled)
}

/// The hash of the bytes of a ZSTD frame, XXH64 with a seed of 0, of which the frame may
/// hold the lowest 32 bits (RFC 8878, 3.1.1).
struct Xxh64 {
    lanes: [u64; 4],
    /// Those that are no 32 bytes yet.
    rest: Vec<u8>,
    length: u64,
}

const PRIMES: [u64; 5] = [
    0x9E37_79B1_85EB_CA87,
    0xC2B2_AE3D_27D4_EB4F,
    0x1656_67B1_9E37_79F9,
    0x85EB_CA77_C2B2_AE63,
    0x27D4_EB2F_1656_67C5,
];

impl Default for Xxh64 {
    fn default() -> Self {
        let [first, second, ..] = PRIMES;
        Self {
            lanes: [first.wrapping_add(second), second, 0, first.wrapping_neg()],
            rest: Vec::with_capacity(32),
            length: 0,
        }
    }
}

impl Xxh64 {
    fn round(lane: u64, word: u64) -> u64 {
        lane.wrapping_add(word.wrapping_mul(PRIMES[1]))
            .rotate_left(31)
            .wrapping_mul(PRIMES[0])
    }

    fn stripe(&mut self, stripe: &[u8; 32]) {
        for (lane, word) in self.lanes.iter_mut().zip(stripe.as_chunks().0) {
            *lane = Self::round(*lane, u64::from_le_bytes(*word));
        }
    }

    fn write(&mut self, mut bytes: &[u8]) {
        self.length += bytes.len() as u64;
        if !self.rest.is_empty() {
            let (start, after) = bytes.split_at(bytes.len().min(32 - self.rest.len()));
            self.rest.extend_from_slice(start);
            bytes = after;
            let Some(stripe) = self.rest.first_chunk().copied() else {
                return;
            };
            self.stripe(&stripe);
            self.rest.clear();
        }
        let (stripes, rest) = bytes.as_chunks();
        stripes.iter().for_each(|stripe| self.stripe(stripe));
        self.rest.extend_from_slice(rest);
    }

    fn end(self) -> u64 {
        let [first, second, third, fourth, fifth] = PRIMES;
        let mut hash = if self.length < 32 {
            fifth
        } else {
            let turned = self.lanes.iter().zip([1, 7, 12, 18]);
            let sum = turned.fold(0, |sum: u64, (l, by)| sum.wrapping_add(l.rotate_left(by)));
            self.lanes.iter().fold(sum, |hash, &lane| {
                (hash ^ Self::round(0, lane))
                    .wrapping_mul(first)
                    .wrapping_add(fourth)
            })
        };
        hash = hash.wrapping_add(self.length);
        let (words, rest) = self.rest.as_chunks();
        for word in words {
            hash = (hash ^ Self::round(0, u64::from_le_bytes(*word)))
                .rotate_left(27)
                .wrapping_mul(first)
                .wrapping_add(fourth);
        }
        let (halves, rest) = rest.as_chunks();
        for half in halves {
            hash = (hash ^ u64::from(u32::from_le_bytes(*half)).wrapping_mul(first))
                .rotate_left(23)
                .wrapping_mul(second)
                .wrapping_add(third);
        }
        for &byte in rest {
            hash = (hash ^ u64::from(byte).wrapping_mul(fifth))
                .rotate_left(11)
                .wrapping_mul(first);
        }
        hash = (hash ^ hash >> 33).wrapping_mul(second);
        hash = (hash ^ hash >> 29).wrapping_mul(third);
        hash ^ hash >> 32
    }
}

/// Whether a value is the no-data value `$b`: the same, or close to it when that
/// is close to the largest or the lowest `f32`, which programs write with fewer
/// digits than it has (`-3.402823e+38`). The rule is that of GDAL's mask of no
/// data (`ARE_REAL_EQUAL`), which it uses for every no-data value. In `f32` the
/// sum overflows, there as here: all from some 1e32 on is close then.
macro_rules! is_no_data {
    ($a:expr, $b:expr, $t:ident) => {{
        let (a, b): ($t, $t) = ($a, $b);
        a == b || b.abs() > 3e38 && (a - b).abs() < $t::from(f32::EPSILON) * (a + b).abs() * 2.0
    }};
}

/// The type of a sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sample {
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
    U64,
    I64,
    F32,
    F64,
}

impl fmt::Display for Sample {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            Self::U8 | Self::U16 | Self::U32 | Self::U64 => "integers without a sign",
            Self::I8 | Self::I16 | Self::I32 | Self::I64 => "integers with a sign",
            Self::F32 | Self::F64 => "floating-point numbers",
        };
        write!(f, "{kind} of {} bits", 8 * self.bytes())
    }
}

impl Sample {
    /// The one of the tags 339 and 258, else what they say.
    pub(super) fn of(format: u64, bits: u64) -> Result<Self, String> {
        Ok(match (format, bits) {
            // 4 says that it is not known, which GDAL takes as 1.
            (1 | 4, 8) => Self::U8,
            (1 | 4, 16) => Self::U16,
            (1 | 4, 32) => Self::U32,
            (1 | 4, 64) => Self::U64,
            (2, 8) => Self::I8,
            (2, 16) => Self::I16,
            (2, 32) => Self::I32,
            (2, 64) => Self::I64,
            (3, 32) => Self::F32,
            (3, 64) => Self::F64,
            (1 | 4, _) => return Err(format!("integers of {bits} bits")),
            (2, _) => return Err(format!("integers with a sign of {bits} bits")),
            (3, _) => return Err(format!("floating-point numbers of {bits} bits")),
            (5 | 6, _) => return Err(format!("complex numbers of {bits} bits")),
            _ => return Err(format!("of the sample format {format}")),
        })
    }

    pub(super) const fn bytes(self) -> u32 {
        match self {
            Self::U8 | Self::I8 => 1,
            Self::U16 | Self::I16 => 2,
            Self::U32 | Self::I32 | Self::F32 => 4,
            Self::U64 | Self::I64 | Self::F64 => 8,
        }
    }

    pub(super) const fn is_float(self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }

    /// The cells of samples that start `stride` bytes apart.
    pub(super) fn convert(
        self,
        bytes: &[u8],
        stride: usize,
        big: bool,
        no_data: Option<NoData>,
        to: &mut [f32],
    ) {
        /// Each sample as `$t`, no data when `$none` says so.
        macro_rules! convert {
            ($t:ty, $none:expr) => {{
                let none = $none;
                let cell = |bytes: &[u8; size_of::<$t>()]| {
                    let value = if big {
                        <$t>::from_be_bytes(*bytes)
                    } else {
                        <$t>::from_le_bytes(*bytes)
                    };
                    if none(value) { NODATA } else { value as f32 }
                };
                if stride == size_of::<$t>() {
                    // The same, in a form that the compiler makes fast.
                    for (bytes, to) in bytes.as_chunks().0.iter().zip(to) {
                        *to = cell(bytes);
                    }
                    return;
                }
                for (bytes, to) in bytes.chunks(stride).zip(to) {
                    *to = cell(bytes.first_chunk().expect("a sample for each"));
                }
            }};
        }
        let whole = no_data.and_then(|n| n.whole);
        macro_rules! integers {
            ($t:ty) => {{
                // One that the type does not hold is no cell's.
                let none = whole.and_then(|n| <$t>::try_from(n).ok());
                convert!($t, |v| Some(v) == none)
            }};
        }
        let number = no_data.map(|n| n.number);
        let nan = number.is_some_and(f64::is_nan);
        match self {
            Self::U8 => integers!(u8),
            Self::I8 => integers!(i8),
            Self::U16 => integers!(u16),
            Self::I16 => integers!(i16),
            Self::U32 => integers!(u32),
            Self::I32 => integers!(i32),
            Self::U64 => integers!(u64),
            Self::I64 => integers!(i64),
            Self::F32 => {
                // As GDAL: one beyond the numbers of an f32 is an infinity.
                let none = number.map(|n| n as f32);
                convert!(f32, |v: f32| none.is_some_and(|n| is_no_data!(v, n, f32))
                    || nan && v.is_nan());
            }
            Self::F64 => convert!(f64, |v: f64| {
                number.is_some_and(|n| is_no_data!(v, n, f64)) || nan && v.is_nan()
            }),
        }
    }
}

/// The no-data value of a file (tag 42113).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct NoData {
    number: f64,
    /// The same, when it is a whole number: an f64 does not hold all of those
    /// of 64 bits.
    whole: Option<i128>,
}

impl NoData {
    pub(super) fn parse(text: &str) -> Option<Self> {
        let starts = |with: &[&str]| with.iter().any(|w| text.starts_with(w));
        // As old C libraries of Windows write what is no number, and GDAL reads it.
        let number: f64 = if starts(&["1.#QNAN", "-1.#QNAN", "1.#SNAN", "-1.#IND"]) {
            f64::NAN
        } else if starts(&["1.#INF"]) {
            f64::INFINITY
        } else if starts(&["-1.#INF"]) {
            f64::NEG_INFINITY
        } else {
            text.parse().ok()?
        };
        // Below 2^64 in size when a cell can hold it.
        let whole = text
            .parse()
            .ok()
            .or_else(|| (number.fract() == 0.0 && number.abs() < 1e30).then_some(number as i128));
        Some(Self { number, whole })
    }
}

#[cfg(test)]
mod tests {
    use miniz_oxide::deflate::compress_to_vec_zlib;

    use super::*;

    /// Heights of 16 by 16 cells, and 3 bytes that are of no cell.
    fn heights() -> Vec<u8> {
        let of = |at: u32| 100.0 + ((at / 16 * 7 + at % 16 * 3) % 11 + at / 80) as f32 * 0.25;
        let mut bytes: Vec<u8> = (0..256).flat_map(|at| of(at).to_le_bytes()).collect();
        bytes.extend([1, 2, 3]);
        bytes
    }

    fn bytes(hex: &str) -> Vec<u8> {
        let digits = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).unwrap();
        (0..hex.len()).step_by(2).map(digits).collect()
    }

    /// [`heights`] by the program `zstd` with `-19 --check`: the last 4 bytes are the
    /// checksum.
    fn with_checksum() -> Vec<u8> {
        bytes(concat!(
            "28b52ffd640303b502005203090de02d0622bb03b802047058b95312b0b4ef933f478ffde80fd273",
            "3f454fd2833f464f7d20a8b187f6ff0d702bd20131043b84770814e1e9c21c0f400644a3e6ec4fb9",
            "63d38b0e19e35a474caeb5c837dfd5aa3470077d",
        ))
    }

    /// The same without one: a bit of the descriptor says so.
    fn without_checksum() -> Vec<u8> {
        let mut frame = with_checksum();
        frame.truncate(frame.len() - 4);
        frame[4] ^= 1 << 2;
        frame
    }

    /// A frame of ZSTD that says that it is longer than a whole block is refused.
    fn unpack(block: &mut Block, stored: &[u8], whole: usize) -> Result<(), String> {
        block.unpack(stored, whole, whole.max(1027))
    }

    fn unpacked(codec: Codec, stored: &[u8], whole: usize) -> Result<Vec<u8>, String> {
        let mut block = Block::new(codec);
        unpack(&mut block, stored, whole)?;
        Ok(block.take())
    }

    /// How many of all copies with one other byte are read as other cells: with one bit
    /// turned, or all of a byte.
    fn misread(codec: Codec, stored: &[u8], whole: usize) -> (usize, usize) {
        let cells = &heights()[..whole];
        assert_eq!(unpacked(codec, stored, whole).unwrap(), cells);
        let (mut others, mut copies) = (0, 0);
        let mut block = Block::new(codec);
        for at in 0..stored.len() {
            for change in (0..8).map(|bit| 1 << bit).chain([0xFF]) {
                let mut copy = stored.to_vec();
                copy[at] ^= change;
                let is_read = unpack(&mut block, &copy, whole).is_ok();
                others += usize::from(is_read && block.bytes() != cells);
                copies += 1;
            }
        }
        (others, copies)
    }

    /// Whether the stream has just the cells or more, no damaged byte gives other cells
    /// where there is a checksum.
    #[test]
    fn no_damage_is_read_as_cells_where_there_is_a_checksum() {
        let all = heights();
        for whole in [all.len(), 1024] {
            for level in [0, 1, 9] {
                let stream = compress_to_vec_zlib(&all, level);
                let (others, copies) = misread(Codec::Deflate, &stream, whole);
                assert!(
                    others == 0 && copies > 900,
                    "level {level}, {whole}: {others}"
                );
            }
            assert_eq!(
                misread(Codec::Zstd, &with_checksum(), whole).0,
                0,
                "{whole}"
            );
        }
    }

    /// LZW has no checksum, and a frame of ZSTD need not have one: some damage is found,
    /// not all.
    #[test]
    fn some_damage_is_read_as_cells_where_there_is_no_checksum() {
        let lzw = weezl::encode::Encoder::with_tiff_size_switch(BitOrder::Msb, 8)
            .encode(&heights())
            .unwrap();
        for (codec, stream) in [(Codec::Lzw, lzw), (Codec::Zstd, without_checksum())] {
            let (others, copies) = misread(codec, &stream, 1024);
            println!("{codec:?}: {others} of {copies}");
            assert!(others > 0 && others < copies);
        }
    }

    /// A stream with more than the cells that ends before its own end is damaged, and one
    /// with an end is not; what follows a stream is not looked at.
    #[test]
    fn a_stream_is_read_to_its_end() {
        let all = heights();
        for (codec, stream, checksum) in [
            (Codec::Deflate, compress_to_vec_zlib(&all, 6), 4),
            (Codec::Zstd, with_checksum(), 4),
            (Codec::Zstd, without_checksum(), 0),
        ] {
            for whole in [all.len(), 1024, 1] {
                for end in 0..stream.len() {
                    let found = unpacked(codec, &stream[..end], whole);
                    // It may just stop behind the cells, as GDAL has it.
                    if let Ok(found) = &found {
                        assert_eq!(*found, all[..whole], "{codec:?} {whole} {end}");
                    }
                    let is_near_end = end + checksum >= stream.len();
                    let expected = is_near_end && whole == all.len();
                    assert!(
                        !is_near_end || found.is_ok() == expected,
                        "{codec:?} {whole} {end}"
                    );
                }
                let followed = [&stream[..], &[7; 9]].concat();
                assert_eq!(unpacked(codec, &followed, whole).unwrap(), all[..whole]);
            }
        }
        let mut wrong = compress_to_vec_zlib(&all, 6);
        *wrong.last_mut().unwrap() ^= 1;
        let mut of_frame = with_checksum();
        *of_frame.last_mut().unwrap() ^= 1;
        for (codec, stream) in [(Codec::Deflate, wrong), (Codec::Zstd, of_frame)] {
            for whole in [all.len(), 1024] {
                let error = unpacked(codec, &stream, whole).unwrap_err();
                assert_eq!(error, "its checksum is wrong");
            }
        }
    }

    /// What tells damage without a checksum, behind the cells too: a frame of ZSTD that
    /// has other than the bytes that it says. An end that is not there tells none.
    #[test]
    fn what_cannot_be_is_damage_without_a_checksum() {
        let mut frame = without_checksum();
        // 256 less than the length.
        assert_eq!(frame[5..7], (1027_u16 - 256).to_le_bytes());
        frame[5] += 1;
        let mut block = Block::new(Codec::Zstd);
        let error = block.unpack(&frame, 1024, 4096).unwrap_err();
        assert!(error.contains("it says 1028 bytes and has 1027"), "{error}");

        // Codes of 9 bits: clear, 100 bytes, and one far beyond those that there are. It
        // matters where it stands for cells.
        let codes = [256].into_iter().chain(0..100).chain([500, 257]);
        let bits: Vec<u8> = codes
            .flat_map(|code: u16| (0..9).rev().map(move |bit| (code >> bit & 1) as u8))
            .collect();
        let byte = |bits: &[u8]| (0..8).fold(0, |v, k| v << 1 | bits.get(k).unwrap_or(&0));
        let stream: Vec<u8> = bits.chunks(8).map(byte).collect();
        let cells: Vec<u8> = (0..100).collect();
        for whole in [12, 99, 100] {
            assert_eq!(
                unpacked(Codec::Lzw, &stream, whole).unwrap(),
                cells[..whole]
            );
        }
        let error = unpacked(Codec::Lzw, &stream, 101).unwrap_err();
        assert!(error.contains("damaged after 100 bytes"), "{error}");

        // A frame that was flushed and not ended, with just the cells and with more.
        let mut frame = vec![0x28, 0xB5, 0x2F, 0xFD, 0, 3 << 3, 0x20, 0x03, 0];
        frame.extend(&cells);
        assert_eq!(unpacked(Codec::Zstd, &frame, 100).unwrap(), cells);
        assert!(unpacked(Codec::Zstd, &frame, 99).is_err());
    }

    /// Copies that reach far back come right beyond the cells too, or the checksum would
    /// be another; and a block that goes on and on is not read for ever.
    #[test]
    fn what_lies_beyond_the_cells_has_a_limit() {
        let mut state = 1_u32;
        let noise = std::iter::repeat_with(|| {
            state = state.wrapping_mul(48_271) % 0x7FFF_FFFF;
            (state >> 8) as u8
        });
        // The same again, from almost 32 KiB before.
        let noise: Vec<u8> = noise.take(REACH - 300).collect();
        let long = noise.repeat(9);
        let stream = compress_to_vec_zlib(&long, 9);
        assert!(stream.len() < 2 * REACH);
        for whole in [1, 5000, REACH, REACH + 1, 5 * REACH, long.len()] {
            let found = unpacked(Codec::Deflate, &stream, whole).unwrap();
            assert!(found == long[..whole], "{whole}");
        }
        let endless = vec![0; 3 << 20];
        let stream = compress_to_vec_zlib(&endless, 6);
        assert_eq!(unpacked(Codec::Deflate, &stream, 100).unwrap_err(), NO_END);
        assert!(unpacked(Codec::Deflate, &stream, 2 << 20).is_ok());
    }

    /// The values of the reference implementation, however the bytes are cut.
    #[test]
    fn the_hash_of_zstd() {
        for (text, expected) in [
            ("", 0xEF46_DB37_51D8_E999),
            ("a", 0xD24E_C4F1_A98C_6E5B),
            ("abc", 0x44BC_2CF5_AD77_0999),
            (
                "The quick brown fox jumps over the lazy dog",
                0x0B24_2D36_1FDA_71BC_u64,
            ),
        ] {
            for cut in 0..=text.len() {
                let mut hash = Xxh64::default();
                hash.write(&text.as_bytes()[..cut]);
                hash.write(&text.as_bytes()[cut..]);
                assert_eq!(hash.end(), expected, "{text} {cut}");
            }
        }
        let mut hash = Xxh64::default();
        heights().chunks(45).for_each(|some| hash.write(some));
        assert_eq!((hash.end() as u32).to_le_bytes(), with_checksum()[96..]);
    }
}
