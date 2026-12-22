//! The body of the fuzz target of the VPC parser (QR-8, IO-46): a `.vpc`
//! file read from arbitrary bytes, and what a caller does with it.
//!
//! The property is that nothing panics, hangs or allocates out of
//! proportion to the input, and that what the parser gives holds together:
//! the bounds are boxes, a feature that counts no point has none, an href can
//! be shown, a fault says what is wrong in a few words, and what is read of
//! each feature is what `serde_json` reads there with a tree of the whole
//! text, which the parser does without.
//!
//! Each call has a budget of memory in proportion to the input
//! (`budget.rs`), which the meter that the caller gives counts.
//!
//! This file is the body of the target `vpc_parse` of the fuzz package, and
//! it is compiled into the tests of `lasr-io` on stable as well
//! (`crates/lasr-io/tests/catalog/hostile.rs`). It uses nothing but the
//! public interface of `lasr-io` and `lasr-core`, `budget.rs`, and
//! `serde_json`.

use std::fmt::Write as _;

use lasr_core::crs::{Crs, CrsSource, MAX_PARSED_WKT};
use lasr_io::Location;
use lasr_io::catalog::vpc::{self, MAX_HREF, Vpc, VpcItem};
use serde_json::Value;

use super::budget::{Budget, Meter};

/// The name the bytes are read under, which every warning must give.
const NAME: &str = "fuzz-input.vpc";

/// Bytes per byte of input, over the most that was measured but for the WKT:
/// 5.6, features of 98 bytes, each with a CRS of its own, one more than a
/// power of two (`fuzz/seeds/budget_features.vpc`).
const PER_BYTE: usize = 10;

/// Bytes per byte of the longest string of the input, up to the longest WKT
/// that is parsed: what the CRS of a LAS file may take (`las.rs`), since the
/// tree of a WKT is made for one feature at a time. The most measured is 62.
const PER_WKT_BYTE: usize = 100;

/// The budget of parsing `data`. One bound for the whole, of 100 bytes per
/// byte, would let a tree of every value of the text pass, 16 to 50 times it.
fn parsing(data: &[u8]) -> Budget {
    Budget {
        per_byte: PER_BYTE,
        fixed: (64 << 10) + PER_WKT_BYTE * longest_string(data).min(MAX_PARSED_WKT),
    }
}

/// Of anything else: a message, the hrefs resolved.
const REST: Budget = Budget {
    per_byte: PER_BYTE,
    fixed: 64 << 10,
};

/// Reads `data` as a `.vpc` file, and does what a caller does with it.
/// Returns whether it was read.
pub fn parse(data: &[u8], meter: Meter) -> bool {
    match parsing(data).run(meter, "parsing", data.len(), || vpc::parse(data)) {
        Ok(vpc) => {
            walk(&vpc, data.len(), meter);
            compare(&vpc, data);
            true
        }
        Err(fault) => {
            assert!(
                fault.reason.len() < 200,
                "a fault that quotes the input: {}",
                fault.reason
            );
            assert_ne!(fault.feature, Some(0), "features are counted from 1");
            false
        }
    }
}

/// The length of the longest JSON string of a text, between its quotes.
fn longest_string(data: &[u8]) -> usize {
    let (mut longest, mut start, mut at) = (0, None, 0);
    while let Some(&byte) = data.get(at) {
        match (byte, start) {
            (b'"', None) => start = Some(at + 1),
            (b'"', Some(from)) => {
                longest = longest.max(at - from);
                start = None;
            }
            (b'\\', Some(_)) => at += 1,
            _ => {}
        }
        at += 1;
    }
    longest
}

/// Takes what is printed and keeps nothing.
struct Discard;

impl std::fmt::Write for Discard {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        std::hint::black_box(s);
        Ok(())
    }
}

/// What a caller reaches from a VPC.
fn walk(vpc: &Vpc, size: usize, meter: Meter) {
    // The shortest feature that is read takes more.
    assert!(vpc.items.len() * 60 <= size, "{} features", vpc.items.len());
    let location = Location::Local(NAME.into());
    let warnings = REST.run(meter, "the warnings", size, || vpc.warnings(&location));
    REST.run(meter, "printing the warnings", size, || {
        for warning in &warnings {
            let text = warning.to_string();
            assert!(text.starts_with(NAME), "no name: {text}");
            assert!(text.len() < 300, "a warning that quotes the input: {text}");
        }
    });
    REST.run(meter, "printing", size, || {
        let _ = write!(Discard, "{vpc:?}");
    });
    let bases = [
        "dir/a.vpc",
        "https://u:p@h.example/d/e/a.vpc?sig=1",
        "s3://bucket/d/a.vpc",
    ]
    .map(|base| Location::parse(base).expect("a base"));
    for base in &bases {
        REST.run(meter, "resolving the hrefs", size, || {
            for item in &vpc.items {
                match base.resolve(&item.href) {
                    Ok(location) => drop(location.to_string()),
                    Err(e) => drop(e.to_string()),
                }
            }
        });
    }
}

/// What is read of each feature, against the tree that `serde_json` makes.
/// It reads less than the parser accepts: values nested deeper than 128, and
/// texts whose values that are not asked for are out of range.
fn compare(vpc: &Vpc, data: &[u8]) {
    let text = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    let Ok(tree) = serde_json::from_slice::<Value>(text) else {
        return;
    };
    let features = tree["features"].as_array().expect("an array of features");
    assert_eq!(vpc.items.len(), features.len(), "the number of features");
    for (item, feature) in vpc.items.iter().zip(features) {
        check(item, feature);
    }
}

fn check(item: &VpcItem, feature: &Value) {
    let properties = &feature["properties"];
    let assets = feature["assets"].as_object().expect("assets");
    let href = |asset: &Value| asset["href"].as_str().map(|href| href.trim().to_owned());
    let has_role = |asset: &&Value| {
        let roles = asset["roles"].as_array();
        roles.is_some_and(|roles| roles.iter().any(|role| role == "data"))
    };
    // The assets of a tree are in the order of their names.
    let expected = assets
        .get("data")
        .filter(|asset| !asset.is_null())
        .or_else(|| assets.values().find(has_role))
        .or_else(|| assets.values().next().filter(|_| assets.len() == 1));
    assert_eq!(
        Some(&item.href),
        expected.and_then(href).as_ref(),
        "the asset"
    );
    assert!(!item.href.is_empty() && item.href.len() <= MAX_HREF);
    assert!(!item.href.contains(char::is_control), "{:?}", item.href);

    let count = &properties["pc:count"];
    assert_eq!(item.point_count.is_none(), count.is_null());
    if let Some(expected) = count.as_u64() {
        assert_eq!(item.point_count, Some(expected));
    } else if let Some(count) = item.point_count {
        assert_eq!(properties["pc:count"].as_f64(), Some(count as f64));
    }
    assert_eq!(item.indexed, properties["index:indexed"].as_bool());

    let declared: Option<Vec<f64>> = properties["proj:bbox"]
        .as_array()
        .filter(|_| item.point_count != Some(0))
        .map(|b| b.iter().filter_map(Value::as_f64).collect());
    let found = item.bounds.map(|b| match item.z {
        None => vec![b.xmin(), b.ymin(), b.xmax(), b.ymax()],
        Some([low, high]) => vec![b.xmin(), b.ymin(), low, b.xmax(), b.ymax(), high],
    });
    assert_eq!(found, declared, "the box");
    if let Some(b) = item.bounds {
        assert!(b.xmin() <= b.xmax() && b.ymin() <= b.ymax());
    }

    let wkt = properties["proj:wkt2"].as_str().unwrap_or_default();
    let wkt = wkt.split('\0').next().unwrap_or_default();
    let crs = item.crs.as_deref();
    if !wkt.trim_ascii().is_empty() {
        let kept = CrsSource::Wkt(wkt.as_bytes().to_vec());
        assert_eq!(crs.map(Crs::source), Some(&kept), "the WKT");
        let info = crs.map(Crs::info);
        assert!(
            wkt.len() <= MAX_PARSED_WKT
                || info.is_some_and(|i| i.kind.is_none() && i.code.is_none()),
            "a WKT of {} bytes was parsed",
            wkt.len()
        );
        return;
    }
    let named = |code: &u64| *code != 0 && *code != 32767;
    // `1e4` is a code of the parser that `as_u64` does not give.
    let epsg = &properties["proj:epsg"];
    let code = || {
        let (authority, code) = properties["proj:code"].as_str()?.split_once(':')?;
        let epsg = authority.trim().eq_ignore_ascii_case("EPSG");
        // As the parser: a code that 32 bits do not hold is none.
        let code: Option<u32> = code.trim().parse().ok();
        code.filter(|_| epsg).map(u64::from)
    };
    if epsg.is_null() || epsg.is_u64() {
        let expected = epsg.as_u64().filter(named).or_else(|| code().filter(named));
        let found = crs.and_then(|c| c.info().code);
        assert_eq!(found.map(u64::from), expected, "the code");
    }
}
