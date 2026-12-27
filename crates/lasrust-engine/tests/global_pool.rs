//! The global pool of the process (EN-18), which is made once: a process of its
//! own, and one test that makes it. The other runs in a child.

use lasrust_engine::runner::{Pool, Runner, Warning};

#[test]
fn the_first_run_makes_the_pool_and_the_next_keep_it() {
    let two = 2.try_into().unwrap();
    let (pool, warning) = Pool::global(two).unwrap();
    assert_eq!((pool.threads(), warning), (two, None));
    let (same, warning) = Pool::global(two).unwrap();
    assert_eq!((same.threads(), warning), (two, None));
    let three = 3.try_into().unwrap();
    let (kept, warning) = Pool::global(three).unwrap();
    assert_eq!(kept.threads(), two);
    let expected = Warning::PoolKept {
        asked: three,
        held: two,
    };
    assert_eq!(warning, Some(expected));

    // What rayon runs without a pool of its own runs there too, as the codec
    // would.
    let outcome = Runner::new(&kept, 10).run(&[1; 5], &[], |chunk| {
        let inside = chunk.compute(|| (rayon::current_num_threads(), rayon::join(name, name)))?;
        let (threads, (a, b)) = inside;
        assert_eq!(threads, 2);
        Ok([a, b, rayon::join(name, name).0])
    });
    assert!(outcome.error.is_none());
    for names in outcome.results {
        for name in names.unwrap() {
            assert!(
                ["compute-0", "compute-1"].contains(&name.as_str()),
                "{name}"
            );
        }
    }
}

fn name() -> String {
    std::thread::current().name().unwrap_or_default().to_owned()
}

/// A process that may not have the memory for the stack of a thread, by far:
/// every call says so, where rayon would panic at the second.
#[cfg(target_os = "linux")]
#[test]
fn a_pool_that_the_system_refuses_is_an_error_each_time() {
    use std::process::Command;

    const PART: &str = "LASRUST_TEST_POOL";
    if std::env::var_os(PART).is_some() {
        for _ in 0..2 {
            let error = Pool::global(2.try_into().unwrap()).unwrap_err();
            assert!(error.to_string().starts_with("no thread can be started: "));
        }
        std::process::exit(42);
    }
    let status = Command::new("sh")
        .args(["-c", "ulimit -v 4000000; exec \"$0\" \"$@\""])
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_pool_that_the_system_refuses_is_an_error_each_time",
        ])
        // The test itself is then on the first thread, which has its stack.
        .arg("--test-threads=1")
        .env("RUST_MIN_STACK", (64_u64 << 30).to_string())
        .env(PART, "")
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(42));
}
