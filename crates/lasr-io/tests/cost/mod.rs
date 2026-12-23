//! Whether reading a text takes time linear in its length, told without a
//! limit of time, which a slow or busy machine would pass (P1-5i). It belongs
//! to no crate: test targets include this file with `#[path]`.

use std::time::{Duration, Instant};

/// How many times as long the long text of a pair is.
const TIMES: usize = 16;

/// Above this, reading was not linear: a linear pass gives about 1, and a
/// quadratic one [`TIMES`]. Of a text that takes both, a quadratic part shows
/// when it takes more than 4 times as long as the linear part of the long text.
const MOST: f64 = 4.0;

/// Below this, one pair is enough to call it linear: a pass above [`MOST`]
/// would need its short side held up for longer than it takes. Any stop does
/// that to a text of fewer bytes than [`SHORT`], which one pair never settles.
const SURELY: f64 = 2.0;
const SHORT: usize = 1 << 12;

/// How often a pair is timed before a measurement between the two counts: what
/// else the machine does may stop one side, but not every time.
const FEW: usize = 3;

/// For how long the shortest texts are timed: the shorter one is, the more
/// easily the whole of it falls in or out of a stop.
const SETTLED: Duration = Duration::from_millis(100);

/// How often a pair is timed, and for how long, before it counts as too slow.
/// When pairs take long, [`FEW`] of them are enough after [`LONG`].
const ATTEMPTS: usize = 10;
const PATIENCE: Duration = Duration::from_secs(2);
const LONG: Duration = Duration::from_secs(20);

/// Reads `long` once and `short`, a text of the same form and about
/// 1/[`TIMES`] of its length, as often as makes the same number of bytes.
/// Returns by how much the first takes longer for each byte, when that is
/// more than reading in linear time explains. Both sides take about as long,
/// so that a machine that is slow, or shared, slows them alike. Every other
/// pair starts with the long text: a busy machine stops a program every few
/// milliseconds, and in step with the pairs it would stop the same side each
/// time.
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
    loop {
        let pair = if pairs.len().is_multiple_of(2) {
            (time(short, repeats), time(long, 1))
        } else {
            let of_long = time(long, 1);
            (time(short, repeats), of_long)
        };
        (of_short, of_long) = (of_short.min(pair.0), of_long.min(pair.1));
        pairs.push(pair.1 / pair.0);
        let (count, passed) = (pairs.len(), started.elapsed());
        let most = match count {
            FEW.. => MOST,
            _ if long.len() < SHORT => 0.0,
            _ => SURELY,
        };
        if of_long / of_short < most && passed >= SETTLED {
            return None;
        }
        if count >= ATTEMPTS && passed >= PATIENCE || count >= FEW && passed >= LONG {
            break;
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

/// The measurement tells a quadratic pass from a linear one. The texts are
/// short, so that many pairs are timed.
#[test]
fn a_quadratic_pass_is_told() {
    let [short, long] = [1 << 5, TIMES << 5].map(|n| "a".repeat(n));
    // Byte by byte, so that the length tells and not the number of calls.
    let scan = |text: &str| assert!(text.bytes().all(|b| std::hint::black_box(b) == b'a'));
    assert_eq!(beyond_linear(&short, &long, scan), None);
    let quadratic = |text: &str| (0..text.len()).for_each(|end| scan(&text[..end]));
    let beyond = beyond_linear(&short, &long, quadratic);
    assert!(beyond.is_some_and(|times| times > 8.0), "{beyond:?}");
}

/// A machine that stops the program once, for as long as the shortest texts are
/// timed and in the first of them, hides no quadratic pass.
#[test]
fn one_stop_hides_no_quadratic_pass() {
    let [short, long] = [1 << 5, TIMES << 5].map(|n| "a".repeat(n));
    let stopped = std::cell::Cell::new(false);
    let quadratic = |text: &str| {
        if !stopped.replace(true) {
            std::thread::sleep(SETTLED);
        }
        for end in 0..text.len() {
            assert!(
                text.as_bytes()[..end]
                    .iter()
                    .all(|b| std::hint::black_box(*b) == b'a')
            );
        }
    };
    let beyond = beyond_linear(&short, &long, quadratic);
    assert!(beyond.is_some_and(|times| times > 8.0), "{beyond:?}");
}

/// A machine that stops the program in step with the pairs, here once for
/// every two times the bytes of the long text, makes no pass quadratic.
#[test]
fn stops_in_step_with_the_pairs_are_no_cost() {
    let [short, long] = [1 << 5, TIMES << 5].map(|n| "a".repeat(n));
    let passed = std::cell::Cell::new(long.len() / 2);
    let read = |text: &str| {
        assert!(text.bytes().all(|b| std::hint::black_box(b) == b'a'));
        let (before, period) = (passed.get(), 2 * long.len());
        passed.set(before + text.len());
        if before / period < passed.get() / period {
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    assert_eq!(beyond_linear(&short, &long, read), None);
}
