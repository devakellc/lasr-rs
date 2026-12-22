//! CRS extraction (DM-35, DM-36): from the CRS of every fixture that has one
//! and from real WKT strings, WKT 1 and WKT 2, simple, compound and bound
//! (`tests/data/wkt`, origins in `tests/data/README.md`).
//!
//! lasr-core has no LAS reader: [`las_records`] reads the header and the
//! records of a fixture with a few lines of its own, and [`json`] reads the
//! manifest of the synthetic fixtures, `ept.json` and VPC files.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

use std::fs;
use std::path::{Path, PathBuf};

use lasr_core::crs::{self, CrsKind, CrsSource};
use lasr_core::record::Payload;
use lasr_core::{Crs, Record};

fn repository(parts: &[&str]) -> PathBuf {
    let mut path = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    for part in parts {
        path.push(part);
    }
    path
}

/// A path relative to `root`, written with `/`, from its parts.
fn under(root: PathBuf, relative: &str) -> PathBuf {
    relative.split('/').fold(root, |path, part| path.join(part))
}

fn read(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The variable-length and extended records of a LAS or LAZ file, as read.
/// Records that the header counts but that would run into the points are
/// left out, as a tolerant reader does (IO-24).
fn las_records(path: &Path) -> Vec<Record> {
    let b = read(path);
    assert_eq!(&b[..4], b"LASF", "{}", path.display());
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    let u64_at = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
    let record = |at: usize, extended: bool, description: usize, data: usize, len: usize| Record {
        reserved: u16_at(at),
        user_id: b[at + 2..at + 18].try_into().unwrap(),
        record_id: u16_at(at + 18),
        description: b[description..description + 32].try_into().unwrap(),
        extended,
        payload: Payload::Bytes(b[data..data + len].to_vec()),
    };
    let header_size = usize::from(u16_at(94));
    let points = u32_at(96) as usize;
    let mut records = Vec::new();
    let mut at = header_size;
    for _ in 0..u32_at(100) {
        if at + 54 > points {
            break;
        }
        let len = usize::from(u16_at(at + 20));
        records.push(record(at, false, at + 22, at + 54, len));
        at += 54 + len;
    }
    if b[25] >= 4 {
        let mut at = u64_at(235) as usize;
        for _ in 0..u32_at(243) {
            let len = u64_at(at + 20) as usize;
            records.push(record(at, true, at + 28, at + 60, len));
            at += 60 + len;
        }
    }
    records
}

/// A JSON value, enough for the manifests and the files of the fixtures.
#[derive(Debug)]
enum Json {
    Null,
    /// `true` or `false`, which no test reads.
    Bool,
    Number(f64),
    Text(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
        .filter(|v| !matches!(v, Json::Null))
    }

    fn text(&self) -> Option<&str> {
        match self {
            Json::Text(s) => Some(s),
            _ => None,
        }
    }

    fn code(&self) -> Option<u32> {
        match self {
            Json::Number(n) => Some(*n as u32),
            Json::Text(s) => s.parse().ok(),
            _ => None,
        }
    }
}

/// Parses JSON text; panics on malformed text, which test data is not.
fn json(text: &str) -> Json {
    fn value(s: &[char], i: &mut usize) -> Json {
        while s[*i].is_whitespace() {
            *i += 1;
        }
        match s[*i] {
            '{' => {
                *i += 1;
                let mut entries = Vec::new();
                loop {
                    let v = value(s, i);
                    if let Json::Text(key) = v {
                        while s[*i] != ':' {
                            *i += 1;
                        }
                        *i += 1;
                        entries.push((key, value(s, i)));
                    }
                    while s[*i].is_whitespace() || s[*i] == ',' {
                        *i += 1;
                    }
                    if s[*i] == '}' {
                        *i += 1;
                        return Json::Object(entries);
                    }
                }
            }
            '[' => {
                *i += 1;
                let mut items = Vec::new();
                loop {
                    while s[*i].is_whitespace() || s[*i] == ',' {
                        *i += 1;
                    }
                    if s[*i] == ']' {
                        *i += 1;
                        return Json::Array(items);
                    }
                    items.push(value(s, i));
                }
            }
            '"' => {
                *i += 1;
                let mut out = String::new();
                let mut units: Vec<u16> = Vec::new();
                loop {
                    let c = s[*i];
                    *i += 1;
                    if c == '\\' {
                        let e = s[*i];
                        *i += 1;
                        if e == 'u' {
                            let hex: String = s[*i..*i + 4].iter().collect();
                            *i += 4;
                            units.push(u16::from_str_radix(&hex, 16).unwrap());
                            continue;
                        }
                        out.extend(char::decode_utf16(units.drain(..)).map(Result::unwrap));
                        out.push(match e {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            'b' => '\u{8}',
                            'f' => '\u{c}',
                            other => other,
                        });
                        continue;
                    }
                    out.extend(char::decode_utf16(units.drain(..)).map(Result::unwrap));
                    if c == '"' {
                        return Json::Text(out);
                    }
                    out.push(c);
                }
            }
            't' => {
                *i += 4;
                Json::Bool
            }
            'f' => {
                *i += 5;
                Json::Bool
            }
            'n' => {
                *i += 4;
                Json::Null
            }
            _ => {
                let start = *i;
                while matches!(s[*i], '-' | '+' | '.' | 'e' | 'E' | '0'..='9') {
                    *i += 1;
                }
                let n: String = s[start..*i].iter().collect();
                Json::Number(n.parse().unwrap())
            }
        }
    }
    let chars: Vec<char> = text.chars().collect();
    value(&chars, &mut 0)
}

fn json_file(path: &Path) -> Json {
    json(&String::from_utf8(read(path)).unwrap())
}

/// The CRS of an `ept.json`, without a probe tile.
fn ept_crs(path: &Path) -> Option<Crs> {
    let ept = json_file(path);
    let srs = ept.get("srs");
    let get = |key: &str| srs.and_then(|s| s.get(key));
    Crs::for_ept(
        get("wkt").and_then(Json::text),
        get("horizontal").and_then(Json::code),
        get("vertical").and_then(Json::code),
        None,
    )
}

/// What a test expects of a CRS: its code (ST-3), kind, horizontal code and
/// kind, vertical code, and linear unit.
#[derive(Debug)]
struct Expected {
    code: Option<u32>,
    kind: Option<CrsKind>,
    horizontal: Option<u32>,
    horizontal_kind: Option<CrsKind>,
    vertical: Option<u32>,
    unit: Option<(&'static str, f64)>,
}

/// Asserts that a CRS has the expected facts.
#[track_caller]
fn assert_facts(crs: &Crs, expected: &Expected, what: &str) {
    let i = crs.info();
    let found = (
        i.code,
        i.kind,
        i.horizontal,
        i.horizontal_kind,
        i.vertical,
        i.linear_unit.as_ref().map(|u| (u.name.as_str(), u.factor)),
    );
    let wanted = (
        expected.code,
        expected.kind,
        expected.horizontal,
        expected.horizontal_kind,
        expected.vertical,
        expected.unit,
    );
    assert_eq!(found, wanted, "{what}");
}

const P: Option<CrsKind> = Some(CrsKind::Projected);
const G: Option<CrsKind> = Some(CrsKind::Geographic);
const GC: Option<CrsKind> = Some(CrsKind::Geocentric);
const V: Option<CrsKind> = Some(CrsKind::Vertical);
const C: Option<CrsKind> = Some(CrsKind::Compound);
const METRE: Option<(&str, f64)> = Some(("metre", 1.0));
const US_FOOT: Option<(&str, f64)> = Some(("US survey foot", 0.304800609601219));

/// A projected CRS of one code, in metres.
fn projected(code: u32) -> Expected {
    Expected {
        code: Some(code),
        kind: P,
        horizontal: Some(code),
        horizontal_kind: P,
        vertical: None,
        unit: METRE,
    }
}

#[test]
fn real_wkt_strings() {
    // tests/data/wkt: written by GDAL 3.8.4 in the reference image, found
    // in lasR's fixtures, lasR's results or a USGS tile (tests/data/README.md).
    let compound = |code, horizontal, vertical, unit| Expected {
        code,
        kind: C,
        horizontal,
        horizontal_kind: P,
        vertical,
        unit,
    };
    let simple = |code: u32, kind, unit| Expected {
        code: Some(code),
        kind,
        horizontal: Some(code),
        horizontal_kind: kind,
        vertical: None,
        unit,
    };
    let vertical = |code: u32| Expected {
        code: Some(code),
        kind: V,
        horizontal: None,
        horizontal_kind: None,
        vertical: Some(code),
        unit: None,
    };
    let cases = [
        ("gdal_26917_wkt1.wkt", projected(26917)),
        ("gdal_26917_wkt2_2019.wkt", projected(26917)),
        ("gdal_26917_wkt2_2015.wkt", projected(26917)),
        (
            "gdal_26917_esri.wkt",
            Expected {
                code: None,
                kind: P,
                horizontal: None,
                horizontal_kind: P,
                vertical: None,
                unit: Some(("Meter", 1.0)),
            },
        ),
        ("gdal_2263_wkt1.wkt", simple(2263, P, US_FOOT)),
        ("gdal_2263_wkt2_2019.wkt", simple(2263, P, US_FOOT)),
        (
            "gdal_2222_wkt1.wkt",
            simple(2222, P, Some(("foot", 0.3048))),
        ),
        (
            "gdal_2222_wkt2_2019.wkt",
            simple(2222, P, Some(("foot", 0.3048))),
        ),
        ("gdal_4326_wkt1.wkt", simple(4326, G, None)),
        ("gdal_4326_wkt2_2019.wkt", simple(4326, G, None)),
        ("gdal_4326_wkt2_2015.wkt", simple(4326, G, None)),
        ("gdal_4978_wkt1.wkt", simple(4978, GC, METRE)),
        ("gdal_4978_wkt2_2019.wkt", simple(4978, GC, METRE)),
        ("gdal_5703_wkt1.wkt", vertical(5703)),
        ("gdal_5703_wkt2_2019.wkt", vertical(5703)),
        ("gdal_6360_wkt2_2019.wkt", vertical(6360)),
        (
            "gdal_26917+5703_wkt1.wkt",
            compound(None, Some(26917), Some(5703), METRE),
        ),
        (
            "gdal_26917+5703_wkt2_2019.wkt",
            compound(None, Some(26917), Some(5703), METRE),
        ),
        (
            "gdal_7415_wkt1.wkt",
            compound(Some(7415), Some(28992), Some(5709), METRE),
        ),
        // GDAL writes the parts of this compound CRS without their codes:
        // they come from the EPSG table's WKT of its root code (D29).
        (
            "gdal_7415_wkt2_2019.wkt",
            compound(Some(7415), Some(28992), Some(5709), METRE),
        ),
        (
            "gdal_5498_wkt2_2019.wkt",
            Expected {
                code: Some(5498),
                kind: C,
                horizontal: Some(4269),
                horizontal_kind: G,
                vertical: Some(5703),
                unit: None,
            },
        ),
        // A BOUNDCRS takes the code and the kind of its source CRS (DM-36).
        ("gdal_2949_boundcrs_wkt2_2019.wkt", projected(2949)),
        // Doubled quotes and brackets inside a quoted name.
        ("gdal_quoted_wkt1.wkt", projected(26917)),
        ("gdal_quoted_wkt2_2019.wkt", projected(26917)),
        (
            "lasr_bcts_liblas.wkt",
            compound(None, Some(3005), Some(5713), METRE),
        ),
        ("lasr_gdal_2949_wkt2.wkt", projected(2949)),
        ("lasr_gdal_3005_wkt2.wkt", projected(3005)),
        (
            "usgs_ca_northcoastranges_b23_502378.wkt",
            compound(None, Some(6339), Some(5703), Some(("meter", 1.0))),
        ),
        // ESRI's compound CRS: two roots, horizontal then vertical, without
        // codes; GDAL reads them as compound CRS with the unit of the
        // horizontal part.
        (
            "gdal_7415_esri.wkt",
            compound(None, None, None, Some(("Meter", 1.0))),
        ),
        (
            "gdal_26917+5703_esri.wkt",
            compound(None, None, None, Some(("Meter", 1.0))),
        ),
        (
            "gdal_3005+5713_esri.wkt",
            compound(None, None, None, Some(("Meter", 1.0))),
        ),
        (
            "gdal_6339+5703_esri.wkt",
            compound(None, None, None, Some(("Meter", 1.0))),
        ),
        (
            "gdal_2263+6360_esri.wkt",
            compound(None, None, None, US_FOOT),
        ),
        (
            "gdal_5498_esri.wkt",
            Expected {
                code: None,
                kind: C,
                horizontal: None,
                horizontal_kind: G,
                vertical: None,
                unit: None,
            },
        ),
        // An authority other than EPSG gives no code (DM-36): see
        // an_esri_code_is_not_an_epsg_code.
        (
            "gdal_esri102100_wkt1.wkt",
            Expected {
                code: None,
                kind: P,
                horizontal: None,
                horizontal_kind: P,
                vertical: None,
                unit: METRE,
            },
        ),
        (
            "gdal_esri102100_wkt2_2019.wkt",
            Expected {
                code: None,
                kind: P,
                horizontal: None,
                horizontal_kind: P,
                vertical: None,
                unit: METRE,
            },
        ),
        (
            "gdal_esri102003_wkt1.wkt",
            Expected {
                code: None,
                kind: P,
                horizontal: None,
                horizontal_kind: P,
                vertical: None,
                unit: METRE,
            },
        ),
        // Derived, not real: no tool at hand writes parentheses.
        ("derived_26917_wkt1_parentheses.wkt", projected(26917)),
    ];
    let mut real = 0;
    for (name, expected) in cases {
        let text = read(&repository(&["tests", "data", "wkt", name]));
        assert!(crs::parse_wkt(&text).is_ok(), "{name}");
        let crs = Crs::from_wkt(text.clone());
        assert_facts(&crs, &expected, name);
        // Kept unchanged (DM-35), and that is its WKT (ST-3).
        assert_eq!(crs.source(), &CrsSource::Wkt(text.clone()));
        assert_eq!(crs.wkt(), Some(&text[..]));
        real += usize::from(!name.starts_with("derived"));
    }
    let names: Vec<String> = fs::read_dir(repository(&["tests", "data", "wkt"]))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(
        names.len(),
        real + 1,
        "every file of tests/data/wkt is tested"
    );
    assert!(real >= 20);
    assert!(names.iter().filter(|n| n.contains("wkt2")).count() >= 10);
    assert!(
        names
            .iter()
            .filter(|n| n.contains("+") && n.contains("esri"))
            .count()
            >= 4
    );
}

/// D75: a WKT of 65,535 bytes is parsed; one byte more, and it is kept as
/// text with nothing extracted, as one that cannot be parsed is.
#[test]
fn a_wkt_longer_than_an_ordinary_record_is_kept_and_not_parsed() {
    let real = read(&repository(&[
        "tests",
        "data",
        "wkt",
        "gdal_26917_wkt1.wkt",
    ]));
    assert_eq!(crs::MAX_PARSED_WKT, 65_535);
    for (length, code) in [(65_535, Some(26917)), (65_536, None), (200_000, None)] {
        let mut text = real.clone();
        text.resize(length, b' ');
        let long = code.is_none().then_some(length);
        let check = |crs: &Crs, what: &str| {
            assert_eq!(crs.info().code, code, "{what} of {length}");
            assert_eq!(crs.info().kind.is_some(), code.is_some(), "{what}");
            assert_eq!(crs.unparsed_wkt(), long, "{what} of {length}");
            assert_eq!(crs.wkt(), Some(&text[..]), "{what}");
        };
        check(&Crs::from_wkt(text.clone()), "a string");
        let e = crs::parse_wkt(&text).err().map(|e| e.to_string());
        assert_eq!(
            e,
            long.map(|n| format!(
                "the WKT is {n} bytes long; one of more than 65535 bytes is not parsed"
            ))
        );
        // The records of a file, up to the first NUL, and an EPT source.
        let mut payload = text.clone();
        payload.extend([0; 100_000]);
        let record = Record::new(crs::LASF_PROJECTION, crs::WKT_RECORD, true, payload);
        assert_eq!(crs::las_wkt([&record].into_iter()), Some(&text[..]));
        check(&Crs::from_las_records(&[record]).unwrap(), "a record");
        let srs = std::str::from_utf8(&text).unwrap();
        let ept = Crs::for_ept(Some(srs), Some(32617), None, None);
        check(&ept.unwrap(), "an EPT source");
    }
    // A CRS in another form has no text to be too long.
    assert_eq!(Crs::from_codes(Some(26917), None).unparsed_wkt(), None);
}

#[test]
fn an_esri_code_is_not_an_epsg_code() {
    // DM-36 extracts EPSG codes only. lasR takes the code of whatever
    // authority GDAL's GetAuthorityCode finds, and reports this CRS with the
    // epsg 102100 (a deviation of lasr-rs).
    let text = read(&repository(&[
        "tests",
        "data",
        "wkt",
        "gdal_esri102100_wkt1.wkt",
    ]));
    let end = b"AUTHORITY[\"ESRI\",\"102100\"]]";
    assert!(text.ends_with(end));
    let crs = Crs::from_wkt(text.clone());
    assert_eq!(crs.info().code, None);
    assert_eq!(crs.info().kind, P);
    // The same CRS with an EPSG authority instead has its code.
    let mut epsg = text[..text.len() - end.len()].to_vec();
    epsg.extend(b"AUTHORITY[\"EPSG\",\"102100\"]]");
    assert_eq!(Crs::from_wkt(epsg).info().code, Some(102_100));
}

#[test]
fn every_synthetic_fixture_gives_the_crs_of_its_manifest() {
    let root = repository(&["tests", "data", "synthetic"]);
    let manifest = json_file(&root.join("MANIFEST.json"));
    let Some(Json::Object(files)) = manifest.get("files") else {
        panic!("no files in the manifest")
    };
    let (mut with_crs, mut without) = (0, 0);
    for (name, entry) in files {
        let path = under(root.clone(), name);
        let crs = if name.ends_with("ept.json") {
            ept_crs(&path)
        } else if name.ends_with(".las") || name.ends_with(".laz") {
            Crs::from_las_records(&las_records(&path))
        } else {
            continue;
        };
        let Some(expected) = entry.get("crs") else {
            assert_eq!(crs, None, "{name}");
            without += 1;
            continue;
        };
        let crs = crs.unwrap_or_else(|| panic!("{name}: no CRS"));
        let record = expected.get("record").and_then(Json::text).unwrap();
        let code = |key| expected.get(key).and_then(Json::code);
        let info = crs.info();
        match (record, crs.source()) {
            ("geotiff", CrsSource::GeoKeys(_)) => {
                // ST-3: key 3072, else key 2048.
                assert_eq!(info.code, code("horizontal"), "{name}");
            }
            ("wkt-vlr" | "wkt-evlr", CrsSource::Wkt(_)) => {
                assert_eq!(info.code, code("root"), "{name}");
            }
            (record, source) => panic!("{name}: {record} read as {source:?}"),
        }
        assert_eq!(info.horizontal, code("horizontal"), "{name}");
        assert_eq!(info.vertical, code("vertical"), "{name}");
        // The kind PDAL read from the file. PDAL read no CRS from the two
        // defect files, whose keys are 1024 = 1 and 3072 = 26917.
        let pdal = entry
            .get("pdal")
            .and_then(|p| p.get("crs"))
            .and_then(|c| c.get("type"))
            .and_then(Json::text);
        // Too long to be parsed (D75): PDAL and lasR read its code.
        let long = crs.unparsed_wkt().is_some();
        assert_eq!(long, name == "crs/wkt_evlr_long.las", "{name}");
        let kind = match pdal {
            Some("ProjectedCRS") if long => None,
            Some("ProjectedCRS") => P,
            Some("GeographicCRS") => G,
            Some("CompoundCRS") => C,
            Some(other) => panic!("{name}: {other}"),
            None if name.starts_with("defects/") => P,
            None => panic!("{name}: no CRS type from PDAL"),
        };
        assert_eq!(info.kind, kind, "{name}");
        // Keys without a horizontal code give no WKT (DM-38): user-defined
        // keys, and the user-defined projection on the EPSG geographic base
        // of crs/geotiff_custom_projection.las.
        if record == "geotiff" && code("horizontal").is_none() {
            assert_eq!(crs.wkt(), None, "{name}");
        }
        match expected.get("linear_unit").and_then(Json::text) {
            Some(unit) => {
                let found = info
                    .linear_unit
                    .as_ref()
                    .unwrap_or_else(|| panic!("{name}"));
                assert_eq!((found.name.as_str(), found.factor), (unit, 1.0), "{name}");
            }
            None => assert_eq!(info.linear_unit, None, "{name}"),
        }
        if record == "wkt-evlr" {
            let records = las_records(&path);
            let wkt = records
                .iter()
                .find(|r| r.is(crs::LASF_PROJECTION, crs::WKT_RECORD));
            assert!(wkt.unwrap().extended, "{name}");
        }
        with_crs += 1;
    }
    // 16 files of crs/ (none.las has none), two defects, the LAS, LAZ and
    // COPC copies of the format 6 dataset, its ten EPT tiles and ept.json,
    // and its two LAS 1.5 copies.
    assert_eq!(with_crs, 34);
    // The 25 files of formats/, 10 defects, the 4 LAS files of edges/,
    // all_types.las and crs/none.las.
    assert_eq!(without, 41);
}

#[test]
fn the_fixtures_of_lasr() {
    let path = |name: &str| under(repository(&["tests", "data", "lasr"]), name);
    let las = |name: &str| Crs::from_las_records(&las_records(&path(name)));
    let table = |code: u16| crs_definitions::from_code(code).unwrap().wkt.as_bytes();

    for name in ["Example.las", "Example.laz"] {
        let crs = las(name).unwrap();
        assert!(matches!(crs.source(), CrsSource::GeoKeys(_)), "{name}");
        assert_facts(&crs, &projected(26917), name);
        // One code of the EPSG table: its WKT (ST-3).
        assert_eq!(crs.wkt(), Some(table(26917)), "{name}");
    }

    let copc = las("example.copc.laz").unwrap();
    assert!(matches!(copc.source(), CrsSource::Wkt(_)));
    assert_facts(&copc, &projected(26917), "example.copc.laz");

    // User-defined GeoTIFF keys: no code, so no WKT (V41, DM-38); key 3076
    // gives the unit.
    let extra = las("extra_byte.las").unwrap();
    let user_defined = Expected {
        code: None,
        kind: P,
        horizontal: None,
        horizontal_kind: P,
        vertical: None,
        unit: METRE,
    };
    assert_facts(&extra, &user_defined, "extra_byte.las");
    assert_eq!(extra.wkt(), None);

    // A compound WKT 1 written by Leica software whose brackets do not
    // balance: a `]` closes the COMPD_CS after its PROJCS, before its
    // VERT_CS. GDAL 3.8.4 refuses it ("compound CRS should have at least 2
    // components"), and so does DM-36. It is kept as read, with nothing
    // extracted.
    let leica = las("las14_pdrf6.laz").unwrap();
    let CrsSource::Wkt(text) = leica.source() else {
        panic!("{:?}", leica.source())
    };
    assert!(text.starts_with(b"COMPD_CS[\"Projected\", PROJCS[\"UTM_10N\", GEOGCS ["));
    assert_eq!(
        crs::parse_wkt(text).map_err(|e| e.to_string()),
        Err("malformed WKT at byte 0: a compound CRS with fewer than two parts".to_string())
    );
    assert_eq!(leica.info(), &lasr_core::CrsInfo::default());
    assert_eq!(leica.wkt(), Some(&text[..]));

    assert_eq!(las("nocrs.las"), None);
    assert_eq!(las("malformed_extrabytes.las"), None);

    // ept-test-multi: srs with a horizontal code only, which the EPSG table
    // has.
    let ept = ept_crs(&path("ept-test-multi/ept.json")).unwrap();
    assert_eq!(
        ept.source(),
        &CrsSource::Codes {
            horizontal: Some(2949),
            vertical: None
        }
    );
    assert_facts(&ept, &projected(2949), "ept-test-multi");
    assert_eq!(ept.wkt(), Some(table(2949)));

    // bcts.vpc: every feature declares the compound WKT 1 of 3005 and 5713
    // (IO-46).
    let vpc = json_file(&path("bcts/bcts.vpc"));
    let Some(Json::Array(features)) = vpc.get("features") else {
        panic!("no features")
    };
    assert_eq!(features.len(), 4);
    for feature in features {
        let wkt = feature
            .get("properties")
            .and_then(|p| p.get("proj:wkt2"))
            .and_then(Json::text)
            .unwrap();
        let crs = Crs::from_wkt(wkt);
        let expected = Expected {
            code: None,
            kind: C,
            horizontal: Some(3005),
            horizontal_kind: P,
            vertical: Some(5713),
            unit: METRE,
        };
        assert_facts(&crs, &expected, "bcts.vpc");
    }
}

#[test]
#[ignore = "needs lasR's large fixtures: tools/data/fetch.py --group lasr, LASR_RS_DATA"]
fn the_large_fixtures_of_lasr() {
    let data = std::env::var_os("LASR_RS_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| repository(&["data"]));
    let las = |name: &str| Crs::from_las_records(&las_records(&under(data.join("lasr"), name)));
    assert_facts(
        &las("Megaplot.las").unwrap(),
        &projected(26917),
        "Megaplot.las",
    );
    assert_facts(
        &las("MixedConifer.las").unwrap(),
        &projected(26912),
        "MixedConifer.las",
    );
    assert_facts(
        &las("Topography.las").unwrap(),
        &projected(2949),
        "Topography.las",
    );
    for n in 1..=4 {
        // GeoTIFF keys 3072 and 4096; the `liblas` copy of a WKT beside
        // them is not the WKT record and is not read (DM-35).
        let crs = las(&format!("bcts/bcts_{n}.laz")).unwrap();
        assert!(matches!(crs.source(), CrsSource::GeoKeys(_)));
        let expected = Expected {
            code: Some(3005),
            kind: C,
            horizontal: Some(3005),
            horizontal_kind: P,
            vertical: Some(5713),
            unit: METRE,
        };
        assert_facts(&crs, &expected, "bcts");
        // A horizontal and a vertical code: no WKT (ST-3, DM-38).
        assert_eq!(crs.wkt(), None);
    }
}
