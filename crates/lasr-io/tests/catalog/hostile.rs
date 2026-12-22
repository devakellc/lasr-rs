//! Hostile VPC files (QR-8, EN-42): cut at every byte, mutated, nested, and
//! made of many small values, all through the body of the fuzz target of the
//! parser (`fuzz/src/vpc.rs`), which compares what is read with a tree of the
//! same JSON.

use std::time::Instant;

use lasr_io::catalog::vpc::{self, Vpc};
use lasr_io::{MAX_WARNINGS_PER_KIND, WarningKind};

use super::budget::unmetered;
use super::{Scratch, build, fixture, fuzz_vpc};

/// The body of the fuzz target, then what it read.
fn exercise(bytes: &[u8]) -> Option<Vpc> {
    fuzz_vpc::parse(bytes, unmetered).then(|| vpc::parse(bytes).unwrap())
}

/// The seeds of the fuzz target and the files that cost the most.
#[test]
fn seeds_through_the_fuzz_target() {
    let mut read = 0;
    for entry in std::fs::read_dir(super::golden::path("fuzz/seeds")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "vpc") {
            let data = std::fs::read(&path).unwrap();
            assert!(exercise(&data).is_some(), "{}", path.display());
            read += 1;
        }
    }
    assert!(read >= 5, "{read}");
}

/// Features of every form that is read.
fn sample() -> Vec<u8> {
    br#"{"type":"FeatureCollection","features":[
{"type":"Feature","stac_version":"1.1.0","assets":{"data":{"href":"./a.laz","roles":["data"]}},
"properties":{"datetime":null,"pc:count":10,"proj:bbox":[0,0,1.5e1,100],"proj:epsg":3005,
"proj:wkt2":"PROJCS[\"x\",AUTHORITY[\"EPSG\",\"3005\"]]","index:indexed":true}},
{"type":"Feature","stac_version":"1.0.0","assets":{"o":{"href":"o"},"b":{"href":"b.las","roles":
["x","data"]}},"properties":{"pc:count":1e3,"proj:bbox":[0,0,-1,1,1,2],"proj:code":"EPSG:1"}}]}"#
        .to_vec()
}

#[test]
fn cut_at_every_byte() {
    let whole = std::fs::read(fixture("synthetic/edges/tiles.vpc")).unwrap();
    let whole = whole.trim_ascii_end();
    for data in [whole, &sample()] {
        assert_eq!(exercise(data).unwrap().items.len(), 2);
        for end in 0..data.len() {
            assert!(exercise(&data[..end]).is_none(), "{end}");
        }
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
    let edges = std::fs::read(fixture("synthetic/edges/tiles.vpc")).unwrap();
    for data in [sample(), edges] {
        let (mut read, mut total) = (0, 0);
        for _ in 0..30_000 {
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
            read += usize::from(exercise(&d).is_some());
            total += 1;
        }
        assert!(read > total / 20 && read < total, "{read} of {total}");
    }
}

/// A feature with these texts for its asset and its other properties.
fn feature(href: &str, more: &str) -> String {
    format!(
        "{{\"type\":\"Feature\",\"stac_version\":\"1.0.0\",\"assets\":{{\"data\":{{\"href\":\
         \"{href}\"}}}},\"properties\":{{\"pc:count\":1,\"proj:bbox\":[0,0,1,1]{more}}}}}"
    )
}

fn collection(features: &str) -> String {
    format!("{{\"type\":\"FeatureCollection\",\"features\":[{features}]}}")
}

/// Text that would cost a tree of values, a stack or a square of its length:
/// each is parsed in time linear in its length. The limit is far above what
/// a debug build takes, and far below what a quadratic pass over megabytes
/// or a hang would.
#[test]
fn texts_made_to_cost() {
    let n = 1 << 20;
    let good = feature("a", "");
    let deep = "[".repeat(n) + &"]".repeat(n);
    let zeros = "0,".repeat(n) + "0";
    let started = Instant::now();
    for (text, readable) in [
        // What is not asked for, beside and inside a feature.
        (collection(&feature("a", &format!(",\"x\":{deep}"))), true),
        (
            collection(&feature("a", &format!(",\"x\":[{zeros}]"))),
            true,
        ),
        (collection(&feature("a", &",\"x\":0".repeat(n))), true),
        (collection(&feature("a", &",\"\\u0070\":0".repeat(n))), true),
        (format!("{{\"x\":{deep},{}", &collection(&good)[1..]), true),
        // Where a value is asked for.
        (collection(&deep), false),
        (collection(&zeros), false),
        (
            collection(&feature("a", &format!(",\"proj:bbox\":[{zeros}]"))),
            false,
        ),
        (
            collection(&feature("a", &format!(",\"pc:count\":{}", "9".repeat(n)))),
            false,
        ),
        // Kept as text, not parsed (D75).
        (
            collection(&feature(
                "a",
                &format!(",\"proj:wkt2\":\"{}\"", "A[".repeat(n)),
            )),
            true,
        ),
        (collection(&good.replace("{\"href\":\"a\"}", &deep)), false),
        ("[".repeat(n), false),
        ("\"".repeat(n), false),
        (format!("\"{}", "\\".repeat(n)), false),
        // An href as long as the text.
        (collection(&feature(&"../".repeat(n), "")), false),
        (collection(&feature(&"a/".repeat(n), "")), false),
    ] {
        let vpc = exercise(text.as_bytes());
        assert_eq!(vpc.is_some(), readable, "{}", &text[..text.len().min(200)]);
    }
    assert!(started.elapsed().as_secs() < 120, "{:?}", started.elapsed());
}

/// A CRS for every feature: each is shared by the features that declare it,
/// one parsed at a time, and the warnings are bounded.
#[test]
fn a_crs_in_every_feature() {
    let nested = "A[0,".repeat(60) + "0" + &"]".repeat(60);
    let wkt = format!(",\"proj:epsg\":4326,\"proj:wkt2\":\"PROJCS[{nested}]\"");
    let same = vec![feature("a", &wkt); 5_000].join(",");
    let vpc = exercise(collection(&same).as_bytes()).unwrap();
    let first = vpc.items[0].crs.as_ref().unwrap();
    let shared = |item: &vpc::VpcItem| std::sync::Arc::ptr_eq(first, item.crs.as_ref().unwrap());
    assert!(vpc.items.iter().all(shared));

    let dir = Scratch::new();
    let distinct: Vec<String> = (0..5_000)
        .map(|i| {
            feature(
                &format!("{i}"),
                &wkt.replace("PROJCS[", &format!("PROJCS[{i},")),
            )
        })
        .collect();
    for i in 0..5_000 {
        dir.write(&i.to_string(), "");
    }
    let path = dir.write("a.vpc", collection(&distinct.join(",")));
    let catalog = build(&[path]).unwrap();
    assert_eq!(catalog.sources().len(), 5_000);
    assert_eq!(catalog.warnings().len(), MAX_WARNINGS_PER_KIND);
    let totals: Vec<WarningKind> = catalog.totals().into_iter().map(|w| w.kind).collect();
    let [counted, WarningKind::MixedCrs { count: 4_999, .. }] = &totals[..] else {
        panic!("{totals:?}")
    };
    let expected = WarningKind::OmittedInCatalog {
        kind: "VpcCrsConflict",
        count: 5_000 - MAX_WARNINGS_PER_KIND as u64,
    };
    assert_eq!(*counted, expected);
}

/// The files a VPC lists are its writer's choice: one that is no regular
/// file is refused, not waited for.
#[cfg(unix)]
#[test]
fn devices_and_pipes_are_not_waited_for() {
    use super::refused;
    let dir = Scratch::new();
    let text = collection(&feature("/dev/zero", "")).replace("\"pc:count\":1,", "");
    let message = refused(&[dir.write("a.vpc", text)]);
    assert!(message.contains("/dev/zero"), "{message}");
    assert!(message.contains("not a regular file"), "{message}");
    // A named pipe, whose opening would wait for a writer: as the file, and
    // as its index.
    let pipe = |name: &str| {
        let path = dir.0.join(name);
        let made = std::process::Command::new("mkfifo").arg(&path).status();
        assert!(made.unwrap().success());
        path
    };
    pipe("p.las");
    let text = collection(&feature("p.las", "")).replace("\"pc:count\":1,", "");
    let message = refused(&[dir.write("b.vpc", text)]);
    assert!(message.contains("not a regular file"), "{message}");
    // As an input, whatever its name says.
    for name in ["q.las", "q.vpc", "ept.json"] {
        let message = refused(&[pipe(name)]);
        assert!(message.contains("an input is a"), "{message}");
    }
    pipe("west.lax");
    let west = dir.copy("synthetic/edges/tiles/west.las", "west.las");
    let index = build(&[west]).unwrap().sources()[0].index();
    assert_eq!(index, Some(lasr_io::SpatialIndex::None));
}
