//! Compressing a tile: the floating-point predictor of TIFF (`Predictor` 3)
//! and Deflate in the zlib format (`Compression` 8).

use lasrust_core::raster::{TILE_CELLS, TILE_SIZE};
use miniz_oxide::deflate::core::{
    CompressorOxide, TDEFLFlush, TDEFLStatus, compress, create_comp_flags_from_zip_params,
};
use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::inflate_flags::{
    TINFL_FLAG_COMPUTE_ADLER32, TINFL_FLAG_PARSE_ZLIB_HEADER,
    TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
};
use miniz_oxide::inflate::core::{DecompressorOxide, decompress};

/// The bytes of a tile that is not compressed.
const RAW: usize = TILE_CELLS * size_of::<f32>();
/// The most bytes of a compressed tile: `mz_deflateBound` of miniz.
pub(super) const MOST_BYTES: usize = 128 + RAW * 110 / 100;
/// The bytes around a tile of a file that is made to be read from afar: its length
/// before it, and its last four bytes again behind it.
pub(super) const FRAME: usize = 8;
/// The level of Deflate, 1 to 10, of which GDAL's default is 6.
const LEVEL: i32 = 6;

/// A tile on its way to the file, and all that compressing it needs.
pub(super) struct Slot {
    cells: Vec<f32>,
    predicted: Vec<u8>,
    out: Vec<u8>,
    len: usize,
    deflate: Box<CompressorOxide>,
}

impl Default for Slot {
    fn default() -> Self {
        // A zlib header, and no strategy but the usual one.
        let flags = create_comp_flags_from_zip_params(LEVEL, 1, 0);
        Self {
            cells: vec![0.0; TILE_CELLS],
            predicted: vec![0; RAW],
            out: vec![0; MOST_BYTES],
            len: 0,
            deflate: Box::new(CompressorOxide::new(flags)),
        }
    }
}

impl Slot {
    /// What a slot holds. The tables of the compressor are some 350 KB.
    pub(super) const BYTES: u64 = (2 * RAW + MOST_BYTES + 400_000) as u64;

    /// The cells to compress.
    pub(super) fn cells(&mut self) -> &mut [f32] {
        &mut self.cells
    }

    /// The bytes of the tile in the file.
    pub(super) fn compressed(&self) -> &[u8] {
        &self.out[..self.len]
    }

    pub(super) fn compress(&mut self) {
        const ROW: usize = TILE_SIZE as usize;
        let rows = self.cells.as_chunks::<ROW>().0.iter();
        for (cells, to) in rows.zip(self.predicted.as_chunks_mut::<{ 4 * ROW }>().0) {
            predict(cells, to);
        }
        self.deflate.reset();
        let (status, read, len) = compress(
            &mut self.deflate,
            &self.predicted,
            &mut self.out,
            TDEFLFlush::Finish,
        );
        assert!(
            status == TDEFLStatus::Done && read == RAW,
            "a tile did not fit in {MOST_BYTES} bytes: {status:?}"
        );
        self.len = len;
    }
}

/// The floating-point predictor (TIFF Technical Note 3) of a row: the highest
/// bytes of its values, then the next ones, down to the lowest, each byte less
/// the one before it.
fn predict<const N: usize, const BYTES: usize>(cells: &[f32; N], to: &mut [u8; BYTES]) {
    let (high, rest) = to.split_at_mut(N);
    let (second, rest) = rest.split_at_mut(N);
    let (third, low) = rest.split_at_mut(N);
    for (i, v) in cells.iter().enumerate() {
        [high[i], second[i], third[i], low[i]] = v.to_bits().to_be_bytes();
    }
    let mut before = 0;
    for byte in to {
        before = std::mem::replace(byte, byte.wrapping_sub(before));
    }
}

/// The cells of a tile that [`Slot::compress`] gave; `None` when they are not.
pub(super) fn unpacked(tile: &[u8]) -> Option<Vec<f32>> {
    const ROW: usize = 4 * TILE_SIZE as usize;
    let mut bytes = vec![0; RAW];
    let flags = TINFL_FLAG_PARSE_ZLIB_HEADER
        | TINFL_FLAG_COMPUTE_ADLER32
        | TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    let mut state = Box::<DecompressorOxide>::default();
    let (status, _, n) = decompress(&mut state, tile, &mut bytes, 0, flags);
    if status != TINFLStatus::Done || n != RAW {
        return None;
    }
    let mut cells = Vec::with_capacity(TILE_CELLS);
    for row in bytes.as_chunks_mut::<ROW>().0 {
        let mut sum = 0u8;
        for byte in row.iter_mut() {
            sum = sum.wrapping_add(*byte);
            *byte = sum;
        }
        let (high, rest) = row.split_at(ROW / 4);
        let (second, rest) = rest.split_at(ROW / 4);
        let (third, low) = rest.split_at(ROW / 4);
        let bytes = high.iter().zip(second).zip(third).zip(low);
        cells.extend(bytes.map(|(((&a, &b), &c), &d)| f32::from_be_bytes([a, b, c, d])));
    }
    Some(cells)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_is_predicted_as_libtiff_does() {
        // 1.0 is 3F800000, -2.5 is C0200000.
        let mut to = [0; 8];
        predict(&[1.0, -2.5], &mut to);
        let bytes = [0x3Fu8, 0xC0, 0x80, 0x20, 0, 0, 0, 0];
        let mut before = 0;
        for (byte, expected) in to.into_iter().zip(bytes) {
            assert_eq!(byte, expected.wrapping_sub(before));
            before = expected;
        }
    }

    #[test]
    fn what_does_not_compress_fits_and_what_was_before_leaves_nothing() {
        let mut slot = Slot::default();
        let mut seed = 1u64;
        for v in slot.cells() {
            seed = seed.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
            *v = f32::from_bits((seed >> 32) as u32);
        }
        slot.compress();
        assert!((RAW..MOST_BYTES).contains(&slot.compressed().len()));
        let bits = |cells: &[f32]| cells.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        let again = unpacked(slot.compressed()).unwrap();
        assert!(bits(&again) == bits(slot.cells()));
        let mut damaged = slot.compressed().to_vec();
        damaged[RAW / 2] ^= 1;
        assert_eq!(unpacked(&damaged), None);
        assert_eq!(unpacked(&damaged[..RAW / 2]), None);
        slot.cells().fill(1.5);
        slot.compress();
        let mut fresh = Slot::default();
        fresh.cells().fill(1.5);
        fresh.compress();
        assert_eq!(slot.compressed(), fresh.compressed());
        assert!(fresh.compressed().len() < 10_000);
    }
}
