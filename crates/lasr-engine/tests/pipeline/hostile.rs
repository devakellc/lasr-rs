//! Hostile documents (QR-8, EN-42): cut at every byte, mutated, nested, and
//! made of many small values, all through the body of the fuzz target of the
//! reader (`fuzz/src/pipeline.rs`), which compares what is read with a tree
//! of the same JSON.

use std::time::Instant;

use super::budget::unmetered;
use super::{cases, fuzz_pipeline, path};

fn exercise(bytes: &[u8]) -> bool {
    fuzz_pipeline::read(bytes, unmetered)
}

/// The seeds of the fuzz target and the files that cost the most.
#[test]
fn seeds_through_the_fuzz_target() {
    for (name, file) in cases() {
        let read = exercise(&std::fs::read(file).unwrap());
        assert_eq!(read, !fuzz_pipeline::REFUSED.contains(&&*name), "{name}");
    }
    let mut made = 0;
    for entry in std::fs::read_dir(path("fuzz/seeds")).unwrap() {
        let file = entry.unwrap().path();
        if file.extension().is_some_and(|e| e == "pipeline") {
            let data = std::fs::read(&file).unwrap();
            let refused = file.to_string_lossy().contains("refused");
            assert_eq!(exercise(&data), !refused, "{}", file.display());
            made += 1;
        }
    }
    assert!(made >= 11, "{made}");
}

/// A document with every stage and every key that is read.
fn sample() -> Vec<u8> {
    std::fs::read(path("fuzz/seeds/every_key.pipeline")).unwrap()
}

#[test]
fn cut_at_every_byte() {
    let sample = sample();
    let sample = sample.trim_ascii_end();
    assert!(exercise(sample));
    for end in 0..sample.len() {
        assert!(!exercise(&sample[..end]), "{end}");
    }
}

#[test]
fn deterministic_mutations() {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    // Bytes that change the structure, more often than any.
    let structure = b"{}[]\",:\\u0-1.e nt";
    let lasr = std::fs::read(path("tests/corpus/rasterize_window.json")).unwrap();
    for data in [sample(), lasr] {
        let (mut read, mut total) = (0, 0);
        for _ in 0..20_000 {
            let mut d = data.clone();
            for _ in 0..1 + next() % 3 {
                let r = next();
                let at = (r >> 8) as usize % d.len();
                let from = (r >> 32) as usize % d.len();
                match r % 5 {
                    0 => d[at] = structure[(r >> 48) as usize % structure.len()],
                    1 => d[at] = (r >> 56) as u8,
                    2 => {
                        d.remove(at);
                    }
                    3 => d.insert(at, structure[(r >> 48) as usize % structure.len()]),
                    // A piece of the text put elsewhere.
                    _ => {
                        let end = (from + (r >> 57) as usize).min(d.len());
                        let piece = d[from..end].to_vec();
                        d.splice(at..at, piece);
                    }
                }
            }
            read += usize::from(exercise(&d));
            total += 1;
        }
        assert!(read > total / 20 && read < total, "{read} of {total}");
    }
}

/// Texts that would cost a tree of values, a stack or a square of their
/// length: each is read in time linear in its length. The limit is far above
/// what a debug build takes, and far below a quadratic pass or a hang.
#[test]
fn texts_made_to_cost() {
    let n = 1 << 19;
    let document = |processing: &str, stages: &str| {
        format!("{{\"processing\":{{\"files\":\"a\"{processing}}},\"pipeline\":[{stages}]}}")
    };
    let reader = "{\"algoname\":\"reader\"}";
    let with = |keys: &str| document("", &format!("{{\"algoname\":\"reader\",{keys}}}"));
    let deep = "[".repeat(n) + &"]".repeat(n);
    let zeros = "0,".repeat(n) + "0";
    let info = ",{\"algoname\":\"info\"}".repeat(n / 16);
    // Identifiers that push the names that are made aside.
    let taken: String = (0..1000)
        .map(|i| {
            format!(
                ",{{\"algoname\":\"info\",\"uid\":\"stage-1{}\"}}",
                "_".repeat(i)
            )
        })
        .collect();
    let started = Instant::now();
    for (text, readable) in [
        // What is not asked for.
        (with(&format!("\"x\":{deep}")), true),
        (with(&format!("\"x\":[{zeros}]")), true),
        (with(&("\"x\":0,".repeat(n) + "\"x\":0")), true),
        (document(&format!(",\"x\":{deep}"), reader), true),
        (document(&",\"x\":0".repeat(n), reader), true),
        (document("", &format!("{reader}{info}")), true),
        (document("", &format!("{reader}{taken}")), true),
        // Where a value is asked for.
        (with(&format!("\"filter\":{deep}")), false),
        (
            with(&format!("\"filter\":[{}\"\"]", "\"\",".repeat(n))),
            true,
        ),
        (with(&format!("\"xcenter\":[{zeros}]")), false),
        (
            with(&format!(
                "\"radius\":[{zeros}],\"xcenter\":[{zeros}],\"ycenter\":[{zeros}]"
            )),
            false,
        ),
        (document(&format!(",\"ncores\":[{zeros}]"), reader), true),
        (
            document(&format!(",\"buffer\":{}", "9".repeat(n)), reader),
            false,
        ),
        (document("", &deep), false),
        (document("", &zeros), false),
        ("[".repeat(n), false),
        ("{\"a\":".repeat(n), false),
        ("\"".repeat(n), false),
        (format!("\"{}", "\\".repeat(n)), false),
        (
            document("", &format!("{{\"algoname\":\"{}\"}}", "a".repeat(n))),
            false,
        ),
    ] {
        let read = exercise(text.as_bytes());
        assert_eq!(read, readable, "{}", &text[..text.len().min(200)]);
    }
    assert!(started.elapsed().as_secs() < 120, "{:?}", started.elapsed());
}

/// Warnings are bounded, whatever the document holds.
#[test]
fn warnings_are_counted() {
    let keys: String = (0..1000).map(|i| format!(",\"k{i}\":0")).collect();
    let text = format!(
        "{{\"processing\":{{\"files\":\"a\"}},\"pipeline\":[{{\"algoname\":\"reader\"{keys}}}]}}"
    );
    let warnings = lasr_engine::pipeline::read(text.as_bytes())
        .unwrap()
        .warnings;
    let kept = lasr_io::MAX_WARNINGS_PER_KIND;
    assert_eq!(warnings.len(), kept + 1);
    let last = warnings.last().unwrap().to_string();
    assert_eq!(
        last,
        format!("{} more warnings on the pipeline", 1000 - kept)
    );
}
