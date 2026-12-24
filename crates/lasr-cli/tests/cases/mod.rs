//! The cases of a corpus, several at a time.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Runs `check` on every case, in so many threads. One that fails keeps no other from being
/// checked.
///
/// # Panics
///
/// When some failed, with what each said, under its name.
pub fn each<T: Sync>(
    cases: &[T],
    threads: usize,
    name: impl Fn(&T) -> String + Sync,
    check: impl Fn(&T) + Sync,
) {
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(case) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let checked = catch_unwind(AssertUnwindSafe(|| check(case)));
                    if let Err(panic) = checked {
                        let of_text = panic.downcast_ref::<String>().map(String::as_str);
                        let said = of_text.or(panic.downcast_ref::<&str>().copied());
                        let said = said.unwrap_or("it says nothing");
                        let mut failed = failed.lock().unwrap();
                        failed.push(format!("{}: {said}", name(case)));
                    }
                }
            });
        }
    });
    let mut failed = failed.into_inner().unwrap();
    failed.sort_unstable();
    assert!(
        failed.is_empty(),
        "{} of {} cases failed:\n{}",
        failed.len(),
        cases.len(),
        failed.join("\n")
    );
}

#[test]
fn every_case_is_checked_and_all_that_fail_are_named() {
    let checked = AtomicUsize::new(0);
    let all: Vec<usize> = (0..20).collect();
    let run = || {
        each(
            &all,
            3,
            |case| format!("case {case}"),
            |&case| {
                checked.fetch_add(1, Ordering::Relaxed);
                assert!(case % 6 != 1, "it is {case}");
            },
        );
    };
    let said = catch_unwind(AssertUnwindSafe(run)).unwrap_err();
    let said = said.downcast_ref::<String>().unwrap();
    assert_eq!(checked.into_inner(), 20);
    assert!(
        said.starts_with("4 of 20 cases failed:\ncase 1: it is 1"),
        "{said}"
    );
    assert!(
        ["case 13", "case 19", "case 7"]
            .iter()
            .all(|name| said.contains(name))
    );
}
