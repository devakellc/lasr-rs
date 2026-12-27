//! Any layer and any features, through the body of the fuzz target.

use super::budget::unmetered;
use super::fuzz_flatgeobuf;

#[test]
fn whatever_is_written_is_read_back() {
    // splitmix64.
    let mut state = 77u64;
    let mut next = || {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let (mut layers, mut features) = (0, 0);
    for i in 0..1_500 {
        let mut data: Vec<u8> = (0..i / 8).flat_map(|_| next().to_le_bytes()).collect();
        // Plain texts and numbers too.
        if i % 3 == 0 {
            data.iter_mut().for_each(|b| *b &= 0x7F);
        }
        if let Some(written) = fuzz_flatgeobuf::write(&data, unmetered) {
            layers += 1;
            features += written;
        }
    }
    assert!(layers > 1_000 && features > 3_000, "{layers}, {features}");
}
