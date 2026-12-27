//! Hostile documents (QR-8, EN-42): cut at every byte, mutated, nested, and
//! made of many small values, all through the body of the fuzz target of the
//! reader (`fuzz/src/pipeline.rs`), which compares what is read with a tree
//! of the same JSON.

use serde_json::{Value, json};

use super::budget::unmetered;
use super::cost::assert_linear;
use super::{cases, fuzz_pipeline, path};

fn exercise(bytes: &[u8]) -> bool {
    fuzz_pipeline::read(bytes, unmetered)
}

/// The seeds of the fuzz target and the files that cost the most.
#[test]
fn seeds_through_the_fuzz_target() {
    for (name, file) in cases() {
        let read = exercise(&std::fs::read(file).unwrap());
        assert_eq!(read, !fuzz_pipeline::refused(&name), "{name}");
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
/// length: each is read in time linear in its length, by the time that a text
/// of the same form takes that is a sixteenth as long.
#[test]
fn texts_made_to_cost() {
    let document = |processing: &str, stages: &str| {
        format!("{{\"processing\":{{\"files\":\"a\"{processing}}},\"pipeline\":[{stages}]}}")
    };
    let reader = "{\"algoname\":\"reader\"}";
    let with = |keys: &str| document("", &format!("{{\"algoname\":\"reader\",{keys}}}"));
    let texts = |n: usize| {
        let deep = "[".repeat(n) + &"]".repeat(n);
        let zeros = "0,".repeat(n) + "0";
        let info = ",{\"algoname\":\"info\"}".repeat(n / 16);
        // Identifiers that push the names that are made aside, as long together
        // as the other texts.
        let taken: String = (0..(4 * n).isqrt())
            .map(|i| {
                format!(
                    ",{{\"algoname\":\"info\",\"uid\":\"stage-1{}\"}}",
                    "_".repeat(i)
                )
            })
            .collect();
        // None of them twice, which is looked for.
        let metrics: String = (0..n / 16).map(|i| format!("\"z_above{i}\",")).collect();
        let trees = "{\"algoname\":\"local_maximum\",\"ws\":3,\"uid\":\"t\"}";
        let around = "\"algoname\":\"neighborhood_metrics\",\"connect\":\"t\",\"k\":1";
        let around = format!("{{{around},\"metrics\":[{metrics}\"count\"]}}");
        [
            (document("", &format!("{reader},{trees},{around}")), true),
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
        ]
    };
    assert_linear(1 << 13, texts, |text| exercise(text.as_bytes()));
}

/// No message is longer than [`fuzz_pipeline::MESSAGE`] characters, whatever
/// it quotes: every key and every text of a document with all of them, and of
/// the documents that are refused, gives way in turn to long texts whose
/// characters are escaped, take several bytes or neither, in the shapes that
/// the parsers behind the pipeline take apart. Each stage stands behind a
/// reader and that which it is connected to alone, so that a stage more adds
/// its own keys and texts and does not make the others longer to read.
#[test]
fn every_message_is_short() {
    let sample: Value = serde_json::from_slice(&sample()).unwrap();
    let stages = sample["pipeline"].as_array().unwrap();
    let is = |stage: &Value, name: &str| stage["algoname"] == name;
    let reader = json!({"algoname": "reader"});
    let with = |stages: Vec<Value>| {
        let mut document = sample.clone();
        document["pipeline"] = stages.into();
        document
    };
    // A document, and the stage of it that changes; all of it but the stages where there
    // is none.
    let mut cases = vec![(with(Vec::new()), None)];
    for stage in stages {
        let mut before = stages
            .iter()
            .filter(|s| is(s, "build_catalog"))
            .collect::<Vec<_>>();
        before.push(&reader);
        before.retain(|s| s["algoname"] != stage["algoname"]);
        // What it is connected to, and what that is.
        let mut needed = vec![stage];
        let mut connected = Vec::new();
        for earlier in stages.iter().rev() {
            let is_named = |key| !earlier["uid"].is_null() && earlier["uid"] == key;
            let keys = |s: &Value| ["connect", "connect1", "connect2"].map(|key| s[key].clone());
            if needed.iter().any(|s| keys(s).into_iter().any(is_named)) {
                needed.push(earlier);
                connected.insert(0, earlier);
            }
        }
        before.extend(connected);
        let mut all: Vec<Value> = before.into_iter().cloned().collect();
        let at = if is(stage, "build_catalog") {
            0
        } else {
            all.len()
        };
        all.insert(at, stage.clone());
        cases.push((with(all), Some(at)));
    }
    // Nothing of the sample is left out.
    let count = |(document, stage): &(Value, Option<usize>)| match stage {
        Some(at) => places(&document["pipeline"][at]),
        None => places(document),
    };
    assert_eq!(cases.iter().map(count).sum::<usize>(), places(&sample));
    for (document, _) in &cases[1..] {
        assert!(exercise(document.to_string().as_bytes()), "{document}");
    }
    cases.extend([
        json!({"algoname": "rasterize", "method": ["max"], "res": 1, "output": "a", "connect": "b"}),
        json!({"algoname": "set_crs", "wkt": "a"}),
        json!({"algoname": "write_las", "output": "a.las", "filter": "Z > 1"}),
        json!({"algoname": "add_rgb", "filter": "Z > 1"}),
    ].map(|stage| (super::document(json!([reader, stage])), None)));
    // The keys around the stages are read once there is something to read of.
    let catalog = stages.iter().find(|s| is(s, "build_catalog"));
    cases[0].0["pipeline"] = json!([catalog, reader]);

    const SHAPES: usize = 17;
    let texts: [[String; SHAPES]; _] = ["\u{202e}", "\0", "\u{10ffff}", "é", "x"].map(|unit| {
        let h = unit.repeat(700);
        [
            h.clone(),
            format!("{h} > 1"),
            format!("{h} < {h} < 1"),
            format!("Z > {h}"),
            format!("Z %in% 1 {h}"),
            format!("Z %between% {h}"),
            format!("-{h}"),
            format!("-keep_class {h}"),
            format!("-depth {h}"),
            format!("head {h}"),
            format!("{h}_{h}"),
            format!("{h}_max"),
            format!("z_p{h}"),
            format!("{h}_p101"),
            format!("{h}://{h}"),
            format!("s3://{h}/{h}"),
            format!("https://{h}/{h}"),
        ]
    });
    let texts: Vec<String> = texts
        .iter()
        .flatten()
        .map(|t| json!(t).to_string())
        .collect();

    let (mut longest, mut escaped, mut refused) = (String::new(), 0, 0);
    let mut read = 0;
    for (document, stage) in &cases {
        let part = stage.map_or(document, |at| &document["pipeline"][at]);
        for at in 0..places(part) {
            let mut changed = part.clone();
            put(&mut changed, &mut { at }, "here");
            if let Some(stage) = *stage {
                let mut whole = document.clone();
                whole["pipeline"][stage] = changed;
                changed = whole;
            }
            let changed = changed.to_string();
            let (before, after) = changed.split_once("\"here\"").unwrap();
            // A key is compared, and no parser takes it apart: the first shape is enough.
            let each = if after.starts_with(':') { SHAPES } else { 1 };
            for text in texts.iter().step_by(each) {
                read += 1;
                let text = [before, text, after].concat();
                let messages: Vec<String> = match lasrust_engine::pipeline::read(text.as_bytes()) {
                    Ok(read) => read.warnings.iter().map(|w| w.to_string()).collect(),
                    Err(error) => {
                        refused += 1;
                        vec![error.to_string()]
                    }
                };
                for message in messages {
                    escaped += usize::from(message.contains("\\u{"));
                    if message.chars().count() > longest.chars().count() {
                        longest = message;
                    }
                }
            }
        }
    }
    println!("{read} documents, {refused} refused, {escaped} escaped");
    println!("{} characters: {longest}", longest.chars().count());
    assert!(
        longest.chars().count() <= fuzz_pipeline::MESSAGE,
        "{longest}"
    );
    assert!(escaped > 1000 && refused > 1000, "{escaped} {refused}");
}

/// The number of keys and texts of a document.
fn places(value: &Value) -> usize {
    match value {
        Value::String(_) => 1,
        Value::Array(elements) => elements.iter().map(places).sum(),
        Value::Object(members) => members.values().map(|v| 1 + places(v)).sum(),
        _ => 0,
    }
}

/// Puts `text` in the place of the key or the text that `at` others precede.
fn put(value: &mut Value, at: &mut usize, text: &str) -> bool {
    match value {
        Value::String(old) if *at == 0 => {
            *old = text.into();
            true
        }
        Value::String(_) => {
            *at -= 1;
            false
        }
        Value::Array(elements) => elements.iter_mut().any(|v| put(v, at, text)),
        Value::Object(members) => {
            let keys: Vec<String> = members.keys().cloned().collect();
            for key in keys {
                if *at == 0 {
                    let old = members.remove(&key).unwrap();
                    members.insert(text.into(), old);
                    return true;
                }
                *at -= 1;
                if put(members.get_mut(&key).unwrap(), at, text) {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

/// Warnings are bounded, whatever the document holds.
#[test]
fn warnings_are_counted() {
    let keys: String = (0..1000).map(|i| format!(",\"k{i}\":0")).collect();
    let text = format!(
        "{{\"processing\":{{\"files\":\"a\"}},\"pipeline\":[{{\"algoname\":\"reader\"{keys}}}]}}"
    );
    let warnings = lasrust_engine::pipeline::read(text.as_bytes())
        .unwrap()
        .warnings;
    let kept = lasrust_io::MAX_WARNINGS_PER_KIND;
    assert_eq!(warnings.len(), kept + 1);
    let last = warnings.last().unwrap().to_string();
    assert_eq!(
        last,
        format!("{} more warnings on the pipeline", 1000 - kept)
    );
}
