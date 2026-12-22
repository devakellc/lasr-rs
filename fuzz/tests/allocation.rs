//! The bodies of the fuzz targets with the counting allocator of this
//! package, on stable, without libFuzzer: the budgets hold for every seed,
//! and what they are for goes beyond them.
//!
//! An input that a run of a target failed on, copied to
//! `fuzz/artifacts/<target>/`, is run here too.

use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use lasr_fuzz::budget::{Budget, Meter};
use lasr_fuzz::{las, laz, meter, pipeline, s3, vpc};

/// The meter counts what every thread allocates: one test at a time.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The files under a directory of the repository, none when it is not there.
fn files(dir: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut dirs = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(dir)];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten() {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

#[test]
fn the_seeds_stay_within_the_budgets() {
    let _alone = alone();
    let made = files("fuzz/seeds");
    assert!(made.len() >= 41, "{made:?}");
    let fixtures = files("tests/data").into_iter().filter(|p| {
        p.extension()
            .is_some_and(|e| e == "las" || e == "laz" || e == "vpc")
    });
    let corpus = files("tests/corpus")
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "json"));
    let mut pipelines = 0;
    for path in corpus {
        println!("{}", path.display());
        let data = std::fs::read(&path).expect("a pipeline");
        let name = path.file_stem().expect("a name").to_string_lossy();
        let read = pipeline::read(&data, meter::peak);
        // `cells/` holds no pipeline, nor does the index.
        let in_cells = path.parent().is_some_and(|dir| dir.ends_with("cells"));
        let refused = in_cells || name == "index" || pipeline::REFUSED.contains(&&*name);
        assert_eq!(read, !refused, "{name}");
        pipelines += usize::from(read);
    }
    assert!(pipelines > 150, "{pipelines} pipelines of the corpus");
    let (mut seen, mut seen_s3) = (0, 0);
    for path in made
        .into_iter()
        .chain(fixtures)
        .chain(files("fuzz/artifacts"))
    {
        // Shown when a body fails.
        println!("{}", path.display());
        let data = std::fs::read(&path).expect("a seed");
        // An artifact has no extension, and goes through every body.
        let extension = path.extension();
        if extension.is_none_or(|e| e == "vpc") {
            vpc::parse(&data, meter::peak);
        }
        let is_pipeline = extension.is_some_and(|e| e == "pipeline");
        if extension.is_none() || is_pipeline {
            let read = pipeline::read(&data, meter::peak);
            let refused = path.to_string_lossy().contains("refused");
            assert!(read != refused || !is_pipeline, "{}", path.display());
        }
        let of_s3 = extension.is_some_and(|e| e == "aws" || e == "json");
        if extension.is_none() || of_s3 {
            let file = s3::shared_file(&data, meter::peak);
            let answer = s3::credentials(&data, meter::peak);
            // Every seed of S3 is read but the answers that must be refused.
            if of_s3 {
                let name = path.file_name().expect("a name").to_string_lossy();
                assert_eq!(file, name.ends_with(".aws"), "{name}");
                let good = name.ends_with(".json") && !name.contains("refused");
                assert_eq!(answer, good, "{name}");
                seen_s3 += 1;
            }
        }
        if of_s3 || is_pipeline || extension.is_some_and(|e| e == "vpc") {
            continue;
        }
        las::open(&data, meter::peak);
        las::read(&data, meter::peak);
        let read = laz::read(&data, meter::peak);
        // A seed that no longer reads has lost its purpose.
        let name = path.file_name().expect("a name").to_string_lossy();
        match &*name {
            "laz_deep.laz"
            | "laz_deep_no_table.laz"
            | "laz_table_past_64k.laz"
            | "laz_counts_disagree.laz"
            | "budget_laz_extra.laz"
            | "budget_laz_units.laz" => {
                assert!(read, "{name} does not read");
                seen += 1;
            }
            "laz_extra_60000.laz" | "laz_items_65535.laz" => {
                assert!(!read, "{name} reads");
                seen += 1;
            }
            _ => {}
        }
    }
    assert_eq!(seen, 8, "seeds of the LAZ reader");
    assert_eq!(seen_s3, 10, "seeds of S3 access");
}

/// The most bytes held at once while `work` runs.
fn peak(mut work: impl FnMut()) -> usize {
    (meter::peak as Meter)(&mut work).expect("a count")
}

#[test]
fn the_meter_counts_what_is_held_at_once() {
    let _alone = alone();
    // The harness allocates and frees a little beside a test, as it starts
    // the next one: sizes of a megabyte and more, give or take 64 KiB.
    const MB: usize = 1 << 20;
    let about = |n: usize| n - (64 << 10)..n + (64 << 10);
    // Never written to, and freed before the end: counted all the same.
    let reserved = peak(|| drop(black_box(Vec::<u8>::with_capacity(160 * MB))));
    assert!(about(160 * MB).contains(&reserved), "{reserved}");
    let zeroed = peak(|| drop(black_box(vec![0u8; MB])));
    assert!(about(MB).contains(&zeroed), "{zeroed}");
    // One after the other, at most one is held; together, all of them.
    let one = peak(|| (0..16).for_each(|_| drop(black_box(vec![1u8; MB]))));
    assert!(about(MB).contains(&one), "{one}");
    let all = peak(|| {
        let many: Vec<_> = (0..16).map(|_| vec![1u8; MB]).collect();
        drop(black_box(many));
    });
    assert!(about(16 * MB).contains(&all), "{all}");
    // A list that grows holds its old block and the new one; the old one was
    // there before.
    let mut list = vec![1u8; MB];
    let grown = peak(|| list.reserve_exact(2 * MB));
    assert!(about(3 * MB).contains(&grown), "{grown}");
}

#[test]
#[should_panic(expected = "allocation out of proportion to the input: the work held")]
fn work_beyond_its_budget_fails() {
    let _alone = alone();
    let budget = Budget {
        per_byte: 10,
        fixed: 1000,
    };
    budget.run(meter::peak, "the work", 100, || vec![0u8; 1500]);
    budget.run(meter::peak, "the work", 100, || vec![0u8; 10_000]);
}
