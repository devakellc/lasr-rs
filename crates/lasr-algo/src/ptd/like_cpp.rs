//! What `classify_with_ptd` takes from the C++ library, written anew so that the
//! classes can be compared with lasR's point by point (D257, D286): the generator
//! `std::mt19937`, whose numbers the C++ standard fixes, and what it leaves open,
//! as libstdc++ of GCC 13 has it, which built the reference image: the two
//! distributions and the order in which `std::sort` leaves equal elements.
//! The algorithms are the ranges of D. Lemire (2019) and the introspective sort
//! of D. Musser (1997), in the steps of libstdc++, whose `std::sort` comes from the
//! STL of Hewlett-Packard (1994) and Silicon Graphics (1996, 1997): `THIRD_PARTY.md`
//! has their notices.

/// The Mersenne twister MT19937 (M. Matsumoto and T. Nishimura, 1998).
pub(super) struct Mt19937 {
    state: [u32; Self::N],
    /// The place of the next number. Each part of the state is renewed when it
    /// is used: few numbers of a generator are.
    next: usize,
}

impl Mt19937 {
    const N: usize = 624;

    pub(super) fn new(seed: u32) -> Self {
        let mut state = [seed; Self::N];
        for i in 1..Self::N {
            let last = state[i - 1];
            state[i] = 1_812_433_253_u32
                .wrapping_mul(last ^ last >> 30)
                .wrapping_add(i as u32);
        }
        Self { state, next: 0 }
    }

    pub(super) fn next(&mut self) -> u32 {
        let i = self.next;
        self.next = (i + 1) % Self::N;
        let y = self.state[i] & 0x8000_0000 | self.state[self.next] & 0x7fff_ffff;
        let odd = if y & 1 == 1 { 0x9908_b0df } else { 0 };
        let mut y = self.state[(i + 397) % Self::N] ^ y >> 1 ^ odd;
        self.state[i] = y;
        y ^= y >> 11;
        y ^= y << 7 & 0x9d2c_5680;
        y ^= y << 15 & 0xefc6_0000;
        y ^ y >> 18
    }

    /// As `std::uniform_real_distribution<double>(-0.5, 0.5)`.
    pub(super) fn half(&mut self) -> f64 {
        let low = f64::from(self.next());
        let high = f64::from(self.next());
        // Below 1: rounding can reach it.
        let unit = (low + high * 4_294_967_296.0) / 18_446_744_073_709_551_616.0;
        unit.min(1.0_f64.next_down()) - 0.5
    }

    /// A number below `count`, which is not 0, as
    /// `std::uniform_int_distribution<int>(0, count - 1)`.
    pub(super) fn below(&mut self, count: u32) -> u32 {
        let mut product = u64::from(self.next()) * u64::from(count);
        if (product as u32) < count {
            let uneven = count.wrapping_neg() % count;
            while (product as u32) < uneven {
                product = u64::from(self.next()) * u64::from(count);
            }
        }
        (product >> 32) as u32
    }
}

/// Up to so many elements are left to the last pass.
const FEW: usize = 16;

/// Every so many elements the sort asks whether to stop.
const ASKS: usize = 1 << 15;

/// Sorts as `std::sort` does, equal elements coming to lie where it leaves them. Once
/// `stops` has said so the elements are left in any order.
pub(super) fn sort<T: Copy>(
    all: &mut [T],
    less: impl Fn(&T, &T) -> bool + Copy,
    stops: &dyn Fn() -> bool,
) {
    let Some(depth) = all.len().checked_ilog2() else {
        return;
    };
    if !part(all, 2 * depth, less, stops) {
        return;
    }
    // Now every element is less than FEW places away from its own.
    let (first, rest) = (all.len().min(FEW), all.len());
    for i in 1..first {
        if less(&all[i], &all[0]) {
            all[..=i].rotate_right(1);
        } else {
            sink(all, i, less);
        }
    }
    for i in first..rest {
        if i.is_multiple_of(ASKS) && stops() {
            return;
        }
        sink(all, i, less);
    }
}

/// Moves an element down behind the first that is not greater, which there is.
fn sink<T: Copy>(all: &mut [T], from: usize, less: impl Fn(&T, &T) -> bool) {
    let value = all[from];
    let mut to = from;
    while to > 0 && less(&value, &all[to - 1]) {
        all[to] = all[to - 1];
        to -= 1;
    }
    all[to] = value;
}

/// Quicksort down to parts of [`FEW`]; a part for which that takes too many turns
/// is sorted by a heap. False when it was stopped.
fn part<T: Copy>(
    mut all: &mut [T],
    mut depth: u32,
    less: impl Fn(&T, &T) -> bool + Copy,
    stops: &dyn Fn() -> bool,
) -> bool {
    while all.len() > FEW {
        if all.len() > ASKS && stops() {
            return false;
        }
        if depth == 0 {
            heap_sort(all, less);
            return true;
        }
        depth -= 1;
        let cut = cut(all, less);
        let (low, high) = all.split_at_mut(cut);
        if !part(high, depth, less, stops) {
            return false;
        }
        all = low;
    }
    true
}

/// Parts a slice by the median of three of its elements, which goes first.
fn cut<T: Copy>(all: &mut [T], less: impl Fn(&T, &T) -> bool) -> usize {
    let (a, b, c) = (1, all.len() / 2, all.len() - 1);
    let median = if less(&all[a], &all[b]) {
        if less(&all[b], &all[c]) {
            b
        } else if less(&all[a], &all[c]) {
            c
        } else {
            a
        }
    } else if less(&all[a], &all[c]) {
        a
    } else if less(&all[b], &all[c]) {
        c
    } else {
        b
    };
    all.swap(0, median);
    let pivot = all[0];
    // The other two stop the first run on either side.
    let (mut low, mut high) = (1, all.len());
    loop {
        while less(&all[low], &pivot) {
            low += 1;
        }
        high -= 1;
        while less(&pivot, &all[high]) {
            high -= 1;
        }
        if low >= high {
            return low;
        }
        all.swap(low, high);
        low += 1;
    }
}

fn heap_sort<T: Copy>(all: &mut [T], less: impl Fn(&T, &T) -> bool + Copy) {
    for hole in (0..all.len() / 2).rev() {
        settle(all, hole, all[hole], less);
    }
    for end in (1..all.len()).rev() {
        let value = all[end];
        all[end] = all[0];
        settle(&mut all[..end], 0, value, less);
    }
}

/// Fills a hole of the heap with a value: the hole goes down to a leaf along the
/// greater children, and the value from there up.
fn settle<T: Copy>(all: &mut [T], top: usize, value: T, less: impl Fn(&T, &T) -> bool) {
    let mut hole = top;
    loop {
        let right = 2 * hole + 2;
        let child = if right < all.len() {
            if less(&all[right], &all[right - 1]) {
                right - 1
            } else {
                right
            }
        } else if right == all.len() {
            right - 1
        } else {
            break;
        };
        all[hole] = all[child];
        hole = child;
    }
    while hole > top {
        let parent = (hole - 1) / 2;
        if !less(&all[parent], &value) {
            break;
        }
        all[hole] = all[parent];
        hole = parent;
    }
    all[hole] = value;
}

// Miri isolates the tests from the file system.
#[cfg(all(test, not(miri)))]
mod tests {
    use super::*;

    /// The lines of `tests/golden/delaunay/ptd.txt` with these tags.
    fn lines(tags: &str) -> Vec<Vec<String>> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/golden/delaunay/ptd.txt"
        );
        let text = std::fs::read_to_string(path).unwrap();
        let lines = text.lines().filter(|l| l.starts_with(|c| tags.contains(c)));
        lines
            .map(|l| l.split(' ').skip(1).map(str::to_string).collect())
            .collect()
    }

    #[test]
    fn random_numbers_are_those_of_libstdcpp() {
        let all = lines("R");
        assert_eq!(all.len(), 9);
        for line in all {
            let mut random = Mt19937::new(line[0].parse().unwrap());
            let count = line[1].parse().unwrap();
            let (halves, numbers) = line[2..].split_at(20);
            for want in halves {
                assert_eq!(format!("{:016x}", random.half().to_bits()), *want);
            }
            for want in numbers {
                assert_eq!(random.below(count).to_string(), *want);
            }
        }
        // The ten thousandth of the seed 5489, from the C++ standard, after
        // which the state was renewed many times.
        let mut random = Mt19937::new(5489);
        let last = (0..10_000).map(|_| random.next()).last();
        assert_eq!(last, Some(4_123_659_995));
    }

    #[test]
    fn equal_elements_lie_where_libstdcpp_leaves_them() {
        let all = lines("KO");
        assert_eq!(all.len(), 22);
        for pair in all.as_chunks::<2>().0 {
            let [keys, places] = pair
                .each_ref()
                .map(|line| -> Vec<u32> { line.iter().map(|v| v.parse().unwrap()).collect() });
            let mut all: Vec<(u32, u32)> = keys.into_iter().zip(0..).collect();
            sort(&mut all, |a, b| a.0 < b.0, &|| false);
            assert!(all.is_sorted_by_key(|&(key, _)| key));
            let got: Vec<u32> = all.into_iter().map(|(_, place)| place).collect();
            assert_eq!(got, places);
        }
        sort::<u32>(&mut [], |a, b| a < b, &|| false);
    }
}
