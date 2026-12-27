//! Which points of a cloud are kept: one bit per point (FX-4).

/// One bit per point of a cloud, set for the points that are kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mask {
    /// 64 points a word, the first in the lowest bit; the bits beyond the
    /// last point are 0.
    words: Vec<u64>,
    len: usize,
}

impl Mask {
    /// Every point of `len`.
    pub fn all(len: usize) -> Self {
        let mut words = vec![u64::MAX; len.div_ceil(64)];
        if let (Some(last), rest @ 1..) = (words.last_mut(), len % 64) {
            *last = (1 << rest) - 1;
        }
        Self { words, len }
    }

    /// No point of `len`.
    pub(crate) fn none(len: usize) -> Self {
        let words = vec![0; len.div_ceil(64)];
        Self { words, len }
    }

    /// Keeps a point that is below `len`.
    pub(crate) fn insert(&mut self, point: usize) {
        debug_assert!(point < self.len);
        self.words[point / 64] |= 1 << (point % 64);
    }

    /// Drops a point that is below `len`.
    pub(crate) fn remove(&mut self, point: usize) {
        debug_assert!(point < self.len);
        self.words[point / 64] &= !(1 << (point % 64));
    }

    /// The points for which `keep` is true.
    pub fn from_fn(len: usize, mut keep: impl FnMut(usize) -> bool) -> Self {
        let mut mask = Self {
            words: vec![0; len.div_ceil(64)],
            len,
        };
        for point in 0..len {
            mask.words[point / 64] |= u64::from(keep(point)) << (point % 64);
        }
        mask
    }

    /// The number of points of the cloud, kept or not.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the cloud has no point.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether a point is kept.
    ///
    /// # Panics
    ///
    /// When `point` is not below [`len`](Self::len).
    pub fn contains(&self, point: usize) -> bool {
        assert!(point < self.len, "point {point} of {}", self.len);
        self.words[point / 64] >> (point % 64) & 1 != 0
    }

    /// The number of points kept.
    pub fn count(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }

    /// The points kept, in order.
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        ones(&self.words)
    }

    /// The points kept among `start..start + len`, as numbers from `start`,
    /// which is a multiple of 64.
    pub(crate) fn iter_block(&self, start: usize, len: usize) -> impl Iterator<Item = usize> + '_ {
        debug_assert!(start.is_multiple_of(64));
        let words = &self.words[start / 64..(start + len).div_ceil(64)];
        ones(words).take_while(move |&point| point < len)
    }

    /// Keeps only the points that `other` keeps too.
    ///
    /// # Panics
    ///
    /// When the two are not of clouds of the same length.
    pub fn and(&mut self, other: &Self) {
        assert_eq!(self.len, other.len, "masks of two clouds");
        for (w, o) in self.words.iter_mut().zip(&other.words) {
            *w &= o;
        }
    }

    /// The words of the points `start..start + len`, `start` a multiple
    /// of 64.
    pub(crate) fn words_mut(&mut self, start: usize, len: usize) -> &mut [u64] {
        debug_assert!(start.is_multiple_of(64));
        &mut self.words[start / 64..(start + len).div_ceil(64)]
    }

    /// Keeps the first `n` of the points kept, and drops the others; returns
    /// how many are kept.
    pub(crate) fn truncate(&mut self, n: u64) -> u64 {
        let mut kept = 0;
        for word in &mut self.words {
            while kept + u64::from(word.count_ones()) > n {
                // The highest bit set.
                *word &= !(1 << (63 - word.leading_zeros()));
            }
            kept += u64::from(word.count_ones());
        }
        kept
    }
}

/// The places of the bits that are set, in order.
fn ones(words: &[u64]) -> impl Iterator<Item = usize> + '_ {
    words.iter().enumerate().flat_map(|(i, &word)| {
        std::iter::successors(Some(word), |w| Some(w & w.wrapping_sub(1)))
            .take_while(|&w| w != 0)
            .map(move |w| i * 64 + w.trailing_zeros() as usize)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_of_every_length() {
        for len in [0, 1, 63, 64, 65, 127, 128, 200] {
            let all = Mask::all(len);
            assert_eq!((all.len(), all.count()), (len, len));
            assert_eq!(all.is_empty(), len == 0);
            assert!(all.iter().eq(0..len));
            assert_eq!(all, Mask::from_fn(len, |_| true));
            let third = Mask::from_fn(len, |i| i % 3 == 0);
            assert!(third.iter().eq((0..len).step_by(3)));
            assert_eq!(third.count(), len.div_ceil(3));
            for (start, n) in [(0, len), (64, 70), (128, 64)] {
                let n = n.min(len.saturating_sub(start));
                if n > 0 {
                    let expected = (0..n).filter(|i| (start + i) % 3 == 0);
                    assert!(third.iter_block(start, n).eq(expected), "{len} {start}");
                }
            }
            assert!((0..len).all(|i| third.contains(i) == (i % 3 == 0)));
            let mut sixth = third.clone();
            sixth.and(&Mask::from_fn(len, |i| i % 2 == 0));
            assert!(sixth.iter().eq((0..len).step_by(6)));
            for n in [0, 1, 7, 21, 22, 64, 1000] {
                let mut first = third.clone();
                let kept = first.truncate(n);
                assert_eq!(kept, n.min(third.count() as u64));
                let expected: Vec<usize> = third.iter().take(n as usize).collect();
                assert_eq!(first.iter().collect::<Vec<_>>(), expected, "{len} {n}");
            }
        }
    }

    #[test]
    #[should_panic(expected = "point 5 of 5")]
    fn a_point_beyond_the_cloud_panics() {
        Mask::all(5).contains(5);
    }
}
