//! The global pool of the process (EN-18), which is made once: a process of its
//! own, and one test.

use lasr_engine::runner::{Pool, Runner, Warning};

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
