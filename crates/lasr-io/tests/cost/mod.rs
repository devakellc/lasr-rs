//! Whether reading a text takes time linear in its length, told without a
//! limit of time, which a slow or busy machine would pass (P1-5i). It belongs
//! to no crate: test targets include this file with `#[path]`.

use std::time::{Duration, Instant};

/// How many times as long the long text of a pair is.
const TIMES: usize = 16;

/// Above this, reading was not linear: a linear pass gives about 1, and a
/// quadratic one [`TIMES`].
const MOST: f64 = 4.0;

/// How often a pair is timed at least, and for how long, before it counts as
/// read in linear time, and before it counts as too slow: what else the machine
/// does may stop one side of a measurement, the more easily the shorter it is,
/// but not every time.
const ENOUGH: (usize, Duration) = (1, Duration::from_millis(100));
const PATIENCE: (usize, Duration) = (10, Duration::from_secs(2));

/// Reads `long` once and `short`, a text of the same form and about
/// 1/[`TIMES`] of its length, as often as makes the same number of bytes.
/// Returns by how much the first takes longer for each byte, when that is
/// more than reading in linear time explains. Both sides take about as long,
/// so that a machine that is slow, or shared, slows them alike.
fn beyond_linear(short: &str, long: &str, read: impl Fn(&str)) -> Option<f64> {
    let repeats = long.len().div_ceil(short.len());
    assert!((TIMES / 2..=2 * TIMES).contains(&repeats), "{repeats}");
    let time = |text: &str, count: usize| {
        let started = Instant::now();
        (0..count).for_each(|_| read(text));
        started.elapsed().max(Duration::from_nanos(1)).as_secs_f64() / (count * text.len()) as f64
    };
    let started = Instant::now();
    // The least of each side is what the machine disturbed least. Where it was
    // busier during all of the other, the pair in the middle tells.
    let (mut of_short, mut of_long) = (f64::INFINITY, f64::INFINITY);
    let mut pairs = Vec::new();
    let timed =
        |count: usize, least: (usize, Duration)| count >= least.0 && started.elapsed() >= least.1;
    while !timed(pairs.len(), PATIENCE) {
        let pair = (time(short, repeats), time(long, 1));
        (of_short, of_long) = (of_short.min(pair.0), of_long.min(pair.1));
        pairs.push(pair.1 / pair.0);
        if of_long / of_short < MOST && timed(pairs.len(), ENOUGH) {
            return None;
        }
    }
    pairs.sort_by(f64::total_cmp);
    let middle = pairs[pairs.len() / 2];
    (middle >= MOST).then_some(middle)
}

/// Reads the texts that `made` gives for two sizes, the second [`TIMES`] the
/// first: fails at the first text that is not read in linear time, or of which
/// `read` does not say what stands beside it.
pub fn assert_linear<const N: usize>(
    size: usize,
    made: impl Fn(usize) -> [(String, bool); N],
    read: impl Fn(&str) -> bool,
) {
    let pairs = made(size).into_iter().zip(made(size * TIMES));
    for (index, ((short, readable), (long, _))) in pairs.enumerate() {
        let start = &short[..short.len().min(200)];
        let beyond = beyond_linear(&short, &long, |text| {
            assert_eq!(read(text), readable, "text {index}: {start}");
        });
        assert!(
            beyond.is_none(),
            "{TIMES} times as long, text {index} takes {:.1} times as long for each byte: {start}",
            beyond.unwrap_or_default()
        );
    }
}

/// The measurement tells a quadratic pass from a linear one.
#[test]
fn a_quadratic_pass_is_told() {
    let [short, long] = [1 << 8, TIMES << 8].map(|n| "a".repeat(n));
    // Byte by byte, so that the length tells and not the number of calls.
    let scan = |text: &str| assert!(text.bytes().all(|b| std::hint::black_box(b) == b'a'));
    assert_eq!(beyond_linear(&short, &long, scan), None);
    let quadratic = |text: &str| (0..text.len()).for_each(|end| scan(&text[..end]));
    let beyond = beyond_linear(&short, &long, quadratic);
    assert!(beyond.is_some_and(|times| times > 8.0), "{beyond:?}");
}
