//! What a catalog says of a file that is cut short (IO-24, D178): one warning, on
//! disk and behind a URL, alone, in a directory and in a VPC, for a run, which
//! asks for no records, as for `lasrust info`.

use lasrust_io::las::{LasFile, Selection};
use lasrust_io::{ByteSources, Catalog, Error, Location, WarningKind};
use serde_json::{Value, json};

use super::{Scratch, fixture, kinds, sources, told};

const LAZ: &str = "synthetic/pdrf6/dataset.laz";

/// A sound file, and where its points and its chunk table start.
fn sound() -> (Vec<u8>, usize, usize) {
    let data = std::fs::read(fixture(LAZ)).unwrap();
    let points = u32::from_le_bytes(data[96..100].try_into().unwrap()) as usize;
    let table = i64::from_le_bytes(data[points..points + 8].try_into().unwrap());
    (data, points, table as usize)
}

/// The places where the file is cut, and the warning of each, none when the
/// first 8 bytes of the table are left. The file is longer than the first read
/// when `far`.
fn cuts(points: usize, table: usize) -> Vec<(usize, Option<WarningKind>)> {
    let kind = |table: Option<usize>, length: usize| {
        Some(WarningKind::LazCutShort {
            points: points as u64,
            table: table.map(|t| t as u64),
            length: length as u64,
        })
    };
    vec![
        (points, kind(None, points)),
        (points + 7, kind(None, points + 7)),
        (points + 8, kind(Some(table), points + 8)),
        (table / 2, kind(Some(table), table / 2)),
        (table, kind(Some(table), table)),
        (table + 7, kind(Some(table), table + 7)),
        (table + 8, None),
    ]
}

fn vpc(features: &[(&str, Value)]) -> String {
    let features: Vec<Value> = features
        .iter()
        .map(|(href, count)| {
            json!({"type": "Feature", "stac_version": "1.0.0",
                   "properties": {"pc:count": count, "proj:epsg": 26917,
                                  "proj:bbox": [0, 0, 0, 1, 1, 1]},
                   "assets": {"data": {"href": href}}})
        })
        .collect();
    json!({"type": "FeatureCollection", "features": features}).to_string()
}

fn build(input: Location, sources: &ByteSources) -> Result<Catalog, Error> {
    Catalog::build_with_records(&[input], sources)
}

/// The warnings of cut files among those of a catalog.
fn told_of_cuts(catalog: &Catalog) -> Vec<(String, WarningKind)> {
    let mut found = kinds(&told(catalog));
    found.retain(|(_, kind)| matches!(kind, WarningKind::LazCutShort { .. }));
    found
}

/// Alone, beside a sound file, and in a VPC, which is not asked for the file
/// while it says all that is needed.
#[test]
fn a_file_on_disk() {
    let (data, points, table) = sound();
    let sources = sources();
    for (length, expected) in cuts(points, table) {
        let expected: Vec<_> = expected
            .map(|k| ("b.laz".to_owned(), k))
            .into_iter()
            .collect();
        let dir = Scratch::new();
        dir.write("a.laz", &data);
        let cut = dir.write("b.laz", &data[..length]);
        let input = [Location::local(cut.clone())];
        for alone in [
            Catalog::build(&input, &sources),
            Catalog::build_with_records(&input, &sources),
        ] {
            assert_eq!(kinds(&told(&alone.unwrap())), expected, "{length}");
        }
        let both = build(Location::local(dir.0.clone()), &sources).unwrap();
        assert_eq!(both.sources().len(), 2);
        assert_eq!(kinds(&told(&both)), expected, "{length}");
        let list = dir.write("list.vpc", vpc(&[("a.laz", json!(9)), ("b.laz", json!(9))]));
        let listed = build(Location::local(list), &sources).unwrap();
        assert_eq!(told_of_cuts(&listed), [], "{length}");
        listed.fill_all(&sources).unwrap();
        assert_eq!(told_of_cuts(&listed), expected, "{length}");
        // Its reader says it again of the file it opens, and no more.
        let f = LasFile::open(sources.open(&Location::local(cut)).unwrap()).unwrap();
        let _ = f.read(0..f.point_count(), &f.select(&Selection::all()));
        if length < table + 8 {
            let mut found = kinds(&f.warnings());
            // That it is read as one unit, where there is one.
            found.retain(|(_, kind)| !matches!(kind, WarningKind::LazSequential { .. }));
            assert_eq!(found, expected, "{length}");
        }
    }
    // Cut before its points, it cannot be read, as before.
    let dir = Scratch::new();
    let cut = dir.write("a.laz", &data[..points - 1]);
    let error = build(Location::local(cut), &sources).unwrap_err();
    assert!(error.to_string().contains("beyond the end"), "{error}");
}

/// A file cut in its extended records gives a run a warning, which reads its
/// points; `lasrust info`, which lists the records, is refused it, and so has the
/// error alone (D103). COPC files end with such a record.
#[test]
fn a_file_cut_in_its_extended_records() {
    let sources = sources();
    for (name, extended, points_held) in [
        (LAZ, true, true),
        ("synthetic/pdrf6/dataset.las", true, true),
        ("synthetic/pdrf6/dataset.copc.laz", false, false),
    ] {
        let mut data = std::fs::read(fixture(name)).unwrap();
        if extended {
            let start = data.len() as u64;
            data[235..243].copy_from_slice(&start.to_le_bytes());
            data[243..247].copy_from_slice(&1u32.to_le_bytes());
            data.extend([0; 60]);
        }
        let start = u64::from_le_bytes(data[235..243].try_into().unwrap());
        let dir = Scratch::new();
        for length in [start, start + 59] {
            let path = dir.write("a.laz", &data[..length as usize]);
            let input = [Location::local(path)];
            let catalog = Catalog::build(&input, &sources).unwrap();
            let kind = WarningKind::RecordsCutShort {
                count: 1,
                index: 0,
                start,
                length,
                points_held,
            };
            let expected = [("a.laz".to_owned(), kind)];
            assert_eq!(kinds(&told(&catalog)), expected, "{name} {length}");
            let error = Catalog::build_with_records(&input, &sources).unwrap_err();
            let text =
                format!("record 0 would start at byte {start}, and the file ends at {length}");
            assert!(error.to_string().contains(&text), "{name}: {error}");
        }
        let path = dir.write("a.laz", &data);
        for catalog in [
            Catalog::build(&[Location::local(path.clone())], &sources),
            Catalog::build_with_records(&[Location::local(path)], &sources),
        ] {
            assert_eq!(kinds(&told(&catalog.unwrap())), [], "{name}");
        }
    }
}

/// Of many the first four are named and the others counted (IO-47).
#[test]
fn many_files() {
    let (data, _, table) = sound();
    let dir = Scratch::new();
    for i in 0..20 {
        dir.write(&format!("{i:02}.laz"), &data[..table]);
    }
    let catalog = build(Location::local(dir.0.clone()), &sources()).unwrap();
    let found = told(&catalog);
    assert_eq!(catalog.sources().len(), 20);
    assert_eq!(told_of_cuts(&catalog).len(), 4);
    assert_eq!(found.len(), 5);
    assert!(matches!(
        found[4].kind,
        WarningKind::OmittedInCatalog {
            kind: "LazCutShort",
            count: 16
        }
    ));
}

/// Behind a URL the warning costs nothing: as many requests as the sound file,
/// one, and none when the header is kept for another reader (IO-11).
#[cfg(feature = "remote")]
#[test]
fn a_file_behind_a_url() {
    use super::test_server::{Fault, TestServer};
    let server = TestServer::start();
    let (small, points, table) = sound();
    // Longer than the first read: chunks that nothing decodes here.
    let mut large = small[..table].to_vec();
    let far = 200_000;
    large.resize(far, 0);
    large.extend(&small[table..]);
    large[points..points + 8].copy_from_slice(&(far as i64).to_le_bytes());
    for (data, table) in [(&small, table), (&large, far)] {
        for (length, expected) in cuts(points, table) {
            let expected: Vec<_> = expected
                .map(|k| ("a.laz".to_owned(), k))
                .into_iter()
                .collect();
            server.put("/v/a.laz", &data[..length]);
            server.put("/v/a.vpc", vpc(&[("a.laz", json!(null))]));
            let input = |path: &str| Location::parse(&server.url(path)).unwrap();
            let before = server.seen().len();
            let alone = build(input("/v/a.laz"), &sources()).unwrap();
            assert_eq!(kinds(&told(&alone)), expected, "{length}");
            assert_eq!(server.seen().len(), before + 1, "{length}");
            let listed = build(input("/v/a.vpc"), &sources()).unwrap();
            assert_eq!(told_of_cuts(&listed), expected, "{length}");
            assert_eq!(server.seen().len(), before + 3, "{length}");

            let shared = sources();
            let other = shared.open(&input("/v/a.laz")).unwrap();
            other.read_metadata(0..64 << 10).unwrap();
            let kept = build(input("/v/a.laz"), &shared).unwrap();
            assert_eq!(kinds(&told(&kept)), expected, "{length}");
            // What is kept of a file shorter than the read is asked for again,
            // as of any other.
            let again = usize::from(length < 64 << 10);
            assert_eq!(server.seen().len(), before + 4 + again, "{length}");
        }
    }
    // Cut at its extended records, which start beyond the first read.
    let mut records = large.clone();
    records[235..243].copy_from_slice(&(large.len() as u64).to_le_bytes());
    records[243..247].copy_from_slice(&1u32.to_le_bytes());
    server.put("/v/r.laz", records);
    let input = [Location::parse(&server.url("/v/r.laz")).unwrap()];
    let before = server.seen().len();
    let catalog = Catalog::build(&input, &sources()).unwrap();
    let found = kinds(&told(&catalog));
    assert!(
        matches!(
            &found[..],
            [(
                _,
                WarningKind::RecordsCutShort {
                    points_held: true,
                    ..
                }
            )]
        ),
        "{found:?}"
    );
    assert_eq!(server.seen().len(), before + 1);
    // Without the length of the file nothing is said, nor asked for.
    server.faults(
        "/v/a.laz",
        [Fault::Header(
            "Content-Range".into(),
            "bytes 0-65535/*".into(),
        )],
    );
    server.put("/v/a.laz", &large[..far]);
    let before = server.seen().len();
    let input = Location::parse(&server.url("/v/a.laz")).unwrap();
    let catalog = build(input, &sources()).unwrap();
    assert_eq!(kinds(&told(&catalog)), []);
    assert_eq!(server.seen().len(), before + 1);
}
