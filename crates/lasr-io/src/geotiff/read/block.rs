//! A strip or a tile: its compression, its predictor and its samples.

use std::fmt;
use std::ops::Range;

use lasr_core::raster::NODATA;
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
            // Tables.
            Self::Lzw | Self::Deflate => 128 << 10,
            // What was unpacked is held once more, in a buffer whose size is a
            // power of two, and while it grows in two of them; and tables.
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
}

impl Block {
    pub(super) fn new(codec: Codec) -> Self {
        Self {
            codec,
            bytes: Vec::new(),
            row: Vec::new(),
            deflate: None,
            zstd: FrameDecoder::new(),
        }
    }

    /// Unpacks the `whole` bytes of a block. What follows them is not looked at,
    /// as in libtiff: a last strip may be written with the rows of the others, up
    /// to `full` bytes.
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
            Codec::Deflate => self.inflate(stored)?,
            Codec::Lzw => lzw(stored, &mut self.bytes)?,
            Codec::Zstd => self.zstd(stored, full)?,
        };
        if filled < whole {
            return Err(short(filled));
        }
        Ok(())
    }

    fn inflate(&mut self, stored: &[u8]) -> Result<usize, String> {
        let state = self.deflate.get_or_insert_default();
        state.init();
        let flags = TINFL_FLAG_PARSE_ZLIB_HEADER
            | TINFL_FLAG_COMPUTE_ADLER32
            | TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
        let (status, _, n) = decompress(state, stored, &mut self.bytes, 0, flags);
        match status {
            // More than the cells take, or as much and no end.
            TINFLStatus::Done | TINFLStatus::HasMoreOutput => Ok(n),
            TINFLStatus::Adler32Mismatch => Err("its checksum is wrong".into()),
            TINFLStatus::FailedCannotMakeProgress | TINFLStatus::NeedsMoreInput
                if n == self.bytes.len() =>
            {
                Ok(n)
            }
            TINFLStatus::FailedCannotMakeProgress | TINFLStatus::NeedsMoreInput => {
                Err(format!("its Deflate data ends after {n} bytes of cells"))
            }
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
        self.zstd.set_max_window_size(window);
        let mut from = std::io::Read::chain(&start[..], rest);
        self.zstd.reset(&mut from).map_err(|e| fault(&e))?;
        let mut filled = 0;
        loop {
            // Until its end the decoder keeps what a copy may reach.
            filled += std::io::Read::read(&mut self.zstd, &mut self.bytes[filled..])
                .map_err(|e| fault(&e))?;
            if filled == self.bytes.len() || self.zstd.is_finished() {
                return Ok(filled);
            }
            self.zstd
                .decode_blocks(&mut from, BlockDecodingStrategy::UptoBlocks(1))
                .map_err(|e| fault(&e))?;
        }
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

/// LZW as TIFF writes it since version 6: codes from their highest bit, which
/// grow one code early.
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
            Err(e) => {
                return Err(format!(
                    "its LZW data is damaged after {filled} bytes of cells: {e}"
                ));
            }
        }
    }
    Ok(filled)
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
                // It is written with the digits of an f64 or fewer.
                let none = number
                    .filter(|n| n.is_infinite() || (*n as f32).is_finite())
                    .map(|n| n as f32);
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
