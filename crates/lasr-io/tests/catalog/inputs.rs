//! What the inputs of a run may be (IO-43), what is left out or fails
//! (IO-44), what is kept of a file (IO-47), and the warning of DM-39.

use std::path::PathBuf;

use lasr_core::crs::{Crs, CrsKind};
use lasr_io::las::LasFile;
use lasr_io::{
    Catalog, Error, LocalFile, Location, MAX_WARNINGS_PER_KIND, SourceKind, SpatialIndex,
    WarningKind,
};

use super::{Scratch, build, fixture, golden, kinds, names, refused, sources, told};

const WEST: &str = "synthetic/edges/tiles/west.las";
const EAST: &str = "synthetic/edges/tiles/east.las";

/// A copy of a fixture whose header is changed.
fn edited(relative: &str, edit: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut bytes = std::fs::read(fixture(relative)).unwrap();
    edit(&mut bytes);
    bytes
}

/// A file of zero points, its bounds as writers leave them: inside out.
fn empty() -> Vec<u8> {
    edited("synthetic/formats/las1.2_pdrf1.las", |b| {
        let start = u32::from_le_bytes(b[96..100].try_into().unwrap()) as usize;
        b.truncate(start);
        b[107..131].fill(0);
        for (axis, at) in [179, 195, 211].into_iter().enumerate() {
            b[at..at + 8].copy_from_slice(&(-1e300 - axis as f64).to_le_bytes());
            b[at + 8..at + 16].copy_from_slice(&1e300f64.to_le_bytes());
        }
    })
}

/// Every synthetic file, against the manifest of the fixture generator.
#[test]
fn each_fixture_gives_what_its_manifest_says() {
    let manifest = golden::json(&fixture("synthetic/MANIFEST.json"));
    let mut checked = 0;
    for (name, entry) in manifest["files"].as_object().unwrap() {
        let kind = match name.rsplit_once('.').unwrap().1 {
            // Those of `defects/` count otherwise than their headers.
            // LAS 1.5 is not read (IO-22).
            _ if ["defects/", "las15/"].iter().any(|d| name.starts_with(d)) => continue,
            _ if name.contains("/ept/") => continue,
            "las" => SourceKind::Las,
            "laz" if name.ends_with(".copc.laz") => SourceKind::Copc,
            "laz" => SourceKind::Laz,
            _ => continue,
        };
        let catalog = build(&[fixture(&format!("synthetic/{name}"))]).unwrap();
        let [source] = catalog.sources() else {
            panic!("{name}")
        };
        assert_eq!(source.kind(), Some(kind), "{name}");
        assert_eq!(source.point_count(), entry["point_count"].as_u64());
        assert!(source.is_counted());
        assert_eq!(catalog.point_count(), source.point_count());
        let b = source.bounds();
        let [zmin, zmax] = source.z().unwrap();
        let bounds = [b.xmin(), b.ymin(), zmin, b.xmax(), b.ymax(), zmax];
        // The box of the header, which the manifest names apart when points lie
        // outside it (`edges/strays/near.las`).
        let declared = entry.get("header_bounds").unwrap_or(&entry["bounds"]);
        assert_eq!(&serde_json::json!(bounds), declared, "{name}");
        assert_eq!(catalog.bounds(), b);
        let scaling = source.scaling().unwrap();
        assert_eq!(
            serde_json::json!(scaling.map(|s| s.scale())),
            entry["scale"]
        );
        assert_eq!(
            serde_json::json!(scaling.map(|s| s.offset())),
            entry["offset"]
        );
        let (index, indexed) = match kind {
            SourceKind::Copc => (SpatialIndex::Copc, true),
            _ => (SpatialIndex::None, false),
        };
        assert_eq!(source.index(), Some(index), "{name}");
        assert_eq!(source.is_indexed(), Some(indexed), "{name}");
        assert!(source.is_filled() && source.is_crs_known());
        let code = source.crs().and_then(|c| c.info().horizontal);
        if let Some(crs) = entry["crs"].as_object() {
            assert_eq!(code.map(u64::from), crs["horizontal"].as_u64(), "{name}");
        }
        checked += 1;
    }
    assert!(checked >= 40, "{checked}");
}

#[test]
fn a_file_is_copc_by_its_first_record_not_by_its_name() {
    let dir = Scratch::new();
    let copc = dir.copy("synthetic/pdrf6/dataset.copc.laz", "plain.laz");
    let plain = dir.copy("synthetic/pdrf6/dataset.laz", "named.copc.laz");
    let other = dir.write(
        "other.laz",
        edited("synthetic/pdrf6/dataset.copc.laz", |b| {
            // The user ID of the first record, after the header.
            assert_eq!(&b[377..382], b"copc\0");
            b[377] = b'x';
        }),
    );
    // The record after a header that is longer than that of LAS 1.4.
    let longer = dir.write(
        "longer.laz",
        edited("synthetic/pdrf6/dataset.copc.laz", |b| {
            let points = u32::from_le_bytes(b[96..100].try_into().unwrap());
            let evlrs = u64::from_le_bytes(b[235..243].try_into().unwrap());
            b[94..96].copy_from_slice(&377u16.to_le_bytes());
            b[96..100].copy_from_slice(&(points + 2).to_le_bytes());
            b[235..243].copy_from_slice(&(evlrs + 2).to_le_bytes());
            b.splice(375..375, [0, 0]);
        }),
    );
    // LAS 1.3 with a header of 375 bytes, and a file that is not compressed.
    let las13 = dir.write(
        "las13.laz",
        edited("synthetic/pdrf6/dataset.copc.laz", |b| {
            b[25] = 3;
            b[107..111].copy_from_slice(&10u32.to_le_bytes());
        }),
    );
    let uncompressed = dir.write(
        "uncompressed.las",
        edited("synthetic/formats/las1.4_pdrf6.las", |b| {
            let points = u32::from_le_bytes(b[96..100].try_into().unwrap());
            let records = u32::from_le_bytes(b[100..104].try_into().unwrap());
            b[96..100].copy_from_slice(&(points + 54 + 160).to_le_bytes());
            b[100..104].copy_from_slice(&(records + 1).to_le_bytes());
            let mut record = vec![0; 54 + 160];
            record[2..6].copy_from_slice(b"copc");
            record[18..20].copy_from_slice(&1u16.to_le_bytes());
            record[20..22].copy_from_slice(&160u16.to_le_bytes());
            b.splice(375..375, record);
        }),
    );
    let catalog = build(&[copc, plain, other, longer, las13, uncompressed]).unwrap();
    let found: Vec<_> = catalog.sources().iter().map(|s| s.kind()).collect();
    assert_eq!(
        found,
        [
            SourceKind::Copc,
            SourceKind::Laz,
            SourceKind::Laz,
            SourceKind::Laz,
            SourceKind::Laz,
            SourceKind::Las,
        ]
        .map(Some)
    );
}

#[test]
fn a_lax_file_beside_a_file_is_its_index() {
    let dir = Scratch::new();
    let lax = std::fs::read(fixture("lasr/Example.lax")).unwrap();
    let with = dir.copy(WEST, "with.las");
    dir.write("with.lax", &lax);
    let without = dir.copy(WEST, "without.las");
    dir.write("other.lax", &lax);
    // One that is no LAX file is no index, as when LASlib cannot read it.
    let broken = dir.copy(WEST, "broken.las");
    dir.write("broken.lax", "LAS");
    let garbage = dir.copy(WEST, "garbage.las");
    dir.write("garbage.lax", "not an index");
    let directory = dir.copy(WEST, "directory.las");
    std::fs::create_dir(dir.0.join("directory.lax")).unwrap();
    let catalog = build(&[with, without, broken, garbage, directory]).unwrap();
    let found: Vec<_> = catalog.sources().iter().map(|s| s.index()).collect();
    let none = Some(SpatialIndex::None);
    assert_eq!(found, [Some(SpatialIndex::Lax), none, none, none, none]);
}

#[test]
fn the_files_of_a_directory_come_in_byte_order_of_their_names() {
    let dir = Scratch::new();
    // Byte order is neither that of a dictionary, nor of numbers, nor of
    // the full paths.
    for name in [
        "b.las", "a10.las", "a2.LAZ", "Z.LAS", "é.las", "a.Las", "a-1.las",
    ] {
        let fixture = if name.ends_with('Z') {
            "lasr/Example.laz"
        } else {
            WEST
        };
        dir.copy(fixture, &format!("tiles/{name}"));
    }
    dir.copy(WEST, "tiles/below/c.las");
    dir.copy(WEST, "tiles/named.las/d.las");
    dir.write("tiles/notes.txt", "x");
    dir.write("tiles/tiles.vpc", "not JSON");
    dir.write("tiles/las", "x");
    let sorted = [
        "Z.LAS", "a-1.las", "a.Las", "a10.las", "a2.LAZ", "b.las", "é.las",
    ];
    let directory = build(&[dir.0.join("tiles")]).unwrap();
    assert_eq!(names(&directory), sorted);
    // Among other inputs, the directory's files are where it is given.
    let z = dir.copy(EAST, "z.las");
    let first = dir.copy(EAST, "first.las");
    let mixed = build(&[z, dir.0.join("tiles"), first]).unwrap();
    let mut expected = vec!["z.las"];
    expected.extend(sorted);
    expected.push("first.las");
    assert_eq!(names(&mixed), expected);
}

#[test]
fn the_catalog_adds_up_its_sources() {
    let catalog = build(&[fixture(EAST), fixture(WEST)]).unwrap();
    assert_eq!(names(&catalog), ["east.las", "west.las"]);
    assert_eq!(catalog.point_count(), Some(112 + 113));
    let (b, [east, west]) = (catalog.bounds(), catalog.sources()) else {
        panic!()
    };
    let (e, w) = (east.bounds(), west.bounds());
    assert!(w.xmin() < e.xmin() && w.xmax() < e.xmax());
    assert_eq!((b.xmin(), b.xmax()), (w.xmin(), e.xmax()));
    assert_eq!(b.ymin(), w.ymin().min(e.ymin()));
    assert_eq!(b.ymax(), w.ymax().max(e.ymax()));
    assert_eq!(told(&catalog), []);
    // Each edge from another source, whatever their order.
    let dir = Scratch::new();
    let with = |name: &str, bounds: [f64; 4]| {
        let bytes = edited(WEST, |b| {
            for (at, value) in [187, 203, 179, 195].into_iter().zip(bounds) {
                b[at..at + 8].copy_from_slice(&value.to_le_bytes());
            }
        });
        dir.write(name, bytes)
    };
    let mut files = [
        with("a.las", [0.0, 5.0, 6.0, 6.0]),
        with("b.las", [5.0, 1.0, 7.0, 7.0]),
        with("c.las", [4.0, 4.0, 9.0, 5.0]),
        with("d.las", [3.0, 3.0, 4.0, 8.0]),
    ];
    for _ in 0..4 {
        files.rotate_left(1);
        let b = build(&files).unwrap().bounds();
        assert_eq!(
            [b.xmin(), b.ymin(), b.xmax(), b.ymax()],
            [0.0, 1.0, 9.0, 8.0]
        );
    }
}

#[test]
fn a_file_of_zero_points_is_left_out_with_a_warning() {
    let dir = Scratch::new();
    let zero = dir.write("zero.las", empty());
    let catalog = build(&[zero.clone(), fixture(WEST)]).unwrap();
    assert_eq!(names(&catalog), ["west.las"]);
    assert_eq!(catalog.bounds(), catalog.sources()[0].bounds());
    let warnings = told(&catalog);
    assert_eq!(
        kinds(&warnings),
        [("zero.las".into(), WarningKind::NoPoints)]
    );
    assert!(warnings[0].to_string().contains("zero points"));
    // Nothing else is left.
    let message = refused(&[zero]);
    assert!(
        message.contains("every source holds zero points"),
        "{message}"
    );
}

#[test]
fn inputs_that_do_not_mix() {
    let dir = Scratch::new();
    let vpc = fixture("synthetic/edges/tiles.vpc");
    let las = fixture(WEST);
    let ept = fixture("synthetic/pdrf6/ept/ept.json");
    let tiles = fixture("synthetic/edges/tiles");
    // Refused before anything is read: the last file is no LAS file.
    let bad = dir.write("bad.las", "x");
    for inputs in [
        [&vpc, &las],
        [&las, &vpc],
        [&vpc, &vpc],
        [&tiles, &vpc],
        [&ept, &las],
        [&ept, &ept],
        [&ept, &vpc],
        [&bad, &vpc],
    ] {
        let message = refused(&inputs);
        assert!(message.contains("cannot be mixed"), "{message}");
    }
    assert!(build(&[&tiles, &fixture("synthetic/edges/negative.las")]).is_ok());
}

#[test]
fn inputs_that_give_nothing_or_are_unknown() {
    let dir = Scratch::new();
    let none: [&str; 0] = [];
    let hollow = dir.0.join("hollow");
    std::fs::create_dir(&hollow).unwrap();
    // LAX files are passed over, as in lasR.
    let lax = fixture("lasr/Example.lax");
    for message in [refused(&none), refused(&[&hollow]), refused(&[&lax])] {
        assert!(message.contains("hold no LAS or LAZ file"), "{message}");
    }
    assert_eq!(
        names(&build(&[&lax, &fixture(WEST)]).unwrap()),
        ["west.las"]
    );
    for name in ["a.txt", "las", "a.las.gz", "my_ept.json"] {
        let message = refused(&[dir.write(name, "x")]);
        assert!(
            message.contains(name) && message.contains("an input is"),
            "{message}"
        );
    }
    let missing = build(&[fixture(WEST), dir.0.join("nope.las")]).unwrap_err();
    assert!(missing.is_not_found());
    assert!(missing.to_string().contains("nope.las"), "{missing}");
}

#[test]
fn a_source_that_cannot_be_read_fails_and_is_named() {
    let dir = Scratch::new();
    dir.copy(WEST, "tiles/a.las");
    dir.write("tiles/b.las", "not a LAS file");
    dir.write("tiles/c.las", "nor this");
    let message = refused(&[dir.0.join("tiles")]);
    assert!(message.contains("b.las"), "{message}");
    assert!(message.contains("this is not a LAS file"), "{message}");
    // A link to nothing is a file that cannot be read; lasR passes over it.
    #[cfg(unix)]
    {
        dir.copy(WEST, "links/b.las");
        std::os::unix::fs::symlink("nowhere", dir.0.join("links/a.las")).unwrap();
        let error = build(&[dir.0.join("links")]).unwrap_err();
        assert!(error.is_not_found(), "{error}");
        assert!(error.to_string().contains("a.las"), "{error}");
    }
}

#[test]
fn bounds_that_are_none_are_an_error() {
    let dir = Scratch::new();
    let mut n = 0;
    let mut with = |at: usize, value: f64| {
        n += 1;
        let bytes = edited(WEST, |b| {
            b[at..at + 8].copy_from_slice(&value.to_le_bytes())
        });
        dir.write(&format!("bounds{n}.las"), bytes)
    };
    // xmax, xmin, ymax, ymin.
    for (at, value) in [
        (179, -1e9),
        (187, 1e9),
        (195, -1e9),
        (203, 1e9),
        (179, f64::NAN),
        (203, f64::NEG_INFINITY),
    ] {
        let message = refused(&[with(at, value)]);
        assert!(message.contains("bounds"), "{message}");
        assert!(message.contains("invalid bounding box"), "{message}");
    }
    // Z decides no chunk, and is given as declared.
    let catalog = build(&[with(211, -1e9)]).unwrap();
    assert_eq!(catalog.sources()[0].z().unwrap()[1], -1e9);
}

/// The two names of one file that a run is refused for (D73).
fn same_file(paths: &[&PathBuf]) -> (String, String) {
    match build(paths) {
        Err(Error::SameFile { first, second }) => (first, second),
        other => panic!("{other:?}"),
    }
}

/// lasR reads it twice, with every point counted double.
#[test]
fn a_file_given_twice_is_refused() {
    let (west, east) = (fixture(WEST), fixture(EAST));
    let shown = west.display().to_string();
    assert_eq!(
        same_file(&[&west, &east, &west]),
        (shown.clone(), shown.clone())
    );
    let message = refused(&[&west, &west]);
    assert!(
        message.contains(&format!("{shown} is given twice")),
        "{message}"
    );
    // Before any header is read, and for a file of zero points too.
    let dir = Scratch::new();
    let bad = dir.write("bad.las", "not a LAS file");
    let zero = dir.write("zero.las", empty());
    same_file(&[&bad, &west, &west]);
    same_file(&[&zero, &west, &zero]);
}

/// However it is spelled or linked. lasR reads the points of two spellings
/// four times (`west.las` and `./west.las`: 452 points for 113).
#[test]
fn a_file_reached_twice_is_refused_whatever_its_names() {
    let dir = Scratch::new();
    let west = dir.copy(WEST, "d/west.las");
    let same = dir.0.join("d");
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut others = vec![
        dir.0.join("d").join("..").join("d").join("west.las"),
        // `.` is no part of a path to Rust, but is in what a user gives.
        format!("{}/./west.las", same.display()).into(),
    ];
    #[cfg(unix)]
    {
        let link = dir.0.join("link.las");
        std::os::unix::fs::symlink(&west, &link).unwrap();
        let hard = dir.0.join("hard.las");
        std::fs::hard_link(&west, &hard).unwrap();
        std::os::unix::fs::symlink(&same, dir.0.join("ld")).unwrap();
        others.extend([link, hard, dir.0.join("ld").join("west.las")]);
    }
    for other in &others {
        let expected = (west.display().to_string(), other.display().to_string());
        assert_eq!(same_file(&[&west, other]), expected);
        // A directory and a file inside it.
        assert_eq!(same_file(&[&same, other]), expected);
        let message = refused(&[&west, other]);
        assert!(
            message.contains(&expected.0) && message.contains(&expected.1),
            "{message}"
        );
    }
    // Relative and absolute, from the directory the tests run in.
    let relative = PathBuf::from("../../tests/data/synthetic/edges/tiles/west.las");
    let (_, second) = same_file(&[&fixture(WEST), &relative]);
    assert_eq!(second, relative.display().to_string());
    // Two files of the same bytes are two files.
    let copy = dir.copy(WEST, "copy.las");
    assert_eq!(build(&[&west, &copy]).unwrap().sources().len(), 2);
}

/// The warnings are bounded over the whole catalog, with a count of the
/// others.
#[test]
fn the_warnings_of_a_catalog_are_bounded() {
    let dir = Scratch::new();
    for i in 0..10 {
        dir.write(&format!("tiles/z{i}.las"), empty());
    }
    let catalog = build(&[dir.0.join("tiles"), fixture(WEST)]).unwrap();
    let counted = |kind, count| WarningKind::OmittedInCatalog { kind, count };
    assert_eq!(catalog.warnings().len(), MAX_WARNINGS_PER_KIND);
    assert_eq!(
        kinds(&catalog.totals()),
        [("z4.las".into(), counted("NoPoints", 6))]
    );
    // Those of the headers too.
    let copies = Vec::from_iter((0..7).map(|i| {
        dir.copy(
            "synthetic/defects/counts_legacy_smaller.las",
            &format!("{i}.las"),
        )
    }));
    let totals = kinds(&build(&copies).unwrap().totals());
    assert!(totals.contains(&("4.las".into(), counted("PointCountsDisagree", 3))));
}

#[test]
fn what_a_header_tolerates_is_among_the_warnings() {
    let path = fixture("synthetic/defects/counts_legacy_smaller.las");
    let catalog = build(&[fixture(WEST), path]).unwrap();
    let [(name, WarningKind::PointCountsDisagree { used: 100, .. })] = &kinds(&told(&catalog))[..]
    else {
        panic!("{:?}", told(&catalog))
    };
    assert_eq!(name, "counts_legacy_smaller.las");
}

/// DM-39 on files. lasR, run on the first two pairs, prints "mix CRS found.
/// First one retained".
#[test]
fn sources_of_several_crs_give_a_warning_and_the_first_is_used() {
    let crs = |name: &str| fixture(&format!("synthetic/crs/{name}.las"));
    let mixed = |names: &[&str]| {
        let catalog = build(&names.iter().map(|n| crs(n)).collect::<Vec<_>>()).unwrap();
        let first = catalog.sources()[0].crs().cloned();
        assert_eq!(catalog.crs(), first.as_ref());
        let warnings = told(&catalog);
        assert!(warnings.len() <= 1, "{warnings:?}");
        warnings.first().map(|w| {
            let WarningKind::MixedCrs { first, count } = &w.kind else {
                panic!("{w}")
            };
            assert!(first.to_string().contains(names[0]), "{w}");
            let differs = names.iter().position(|n| {
                let end = format!("{n}.las");
                w.location.to_string().ends_with(&end)
            });
            (differs.unwrap(), *count)
        })
    };
    assert_eq!(mixed(&["none", "wkt_vlr"]), Some((1, 1)));
    // One code, as keys and as a WKT: lasR compares the texts too.
    assert_eq!(mixed(&["geotiff_projected", "wkt_vlr"]), Some((1, 1)));
    assert_eq!(mixed(&["wkt_vlr", "none"]), Some((1, 1)));
    assert_eq!(
        mixed(&[
            "wkt_vlr",
            "wkt_evlr",
            "geotiff_projected",
            "geotiff_geographic"
        ]),
        Some((2, 2))
    );
    // The same horizontal code, with a vertical one and without.
    assert_eq!(
        mixed(&["geotiff_projected", "geotiff_projected_vertical"]),
        Some((1, 1))
    );
    // Two user-defined CRS, neither with a code.
    assert_eq!(
        mixed(&["geotiff_user_defined", "geotiff_custom_projection"]),
        Some((1, 1))
    );
    for name in ["none", "wkt_vlr", "geotiff_projected"] {
        let dir = Scratch::new();
        let copy = dir.copy(&format!("synthetic/crs/{name}.las"), "copy.las");
        let catalog = build(&[crs(name), copy]).unwrap();
        assert_eq!(told(&catalog), [], "{name}");
    }
}

/// DM-39: keys that say the unit of the heights and keys that do not, or that say another,
/// are one CRS where the codes are.
#[test]
fn the_unit_of_the_heights_makes_no_other_crs() {
    let dir = Scratch::new();
    let file = "synthetic/crs/geotiff_projected_vertical.las";
    // The keys 4096 and 4099, of the vertical CRS and its unit.
    let with = |crs: u16, unit: u16| {
        let bytes = edited(file, |bytes| {
            let keys = [4096, 0, 1, 5703, 4099, 0, 1, 9001]
                .map(u16::to_le_bytes)
                .concat();
            let at = bytes.windows(16).position(|w| w == keys).unwrap();
            bytes[at + 6..at + 8].copy_from_slice(&crs.to_le_bytes());
            bytes[at + 14..at + 16].copy_from_slice(&unit.to_le_bytes());
        });
        dir.write(&format!("{crs}-{unit}.las"), &bytes)
    };
    let [metres, feet, unknown] = [9001, 9003, 0].map(|unit| with(0, unit));
    let units = [&metres, &feet, &unknown].map(|path| {
        let catalog = build(std::slice::from_ref(path)).unwrap();
        let unit = catalog.crs().unwrap().info().vertical_unit.clone();
        unit.map(|unit| unit.factor)
    });
    assert_eq!(units, [Some(1.0), Some(1200.0 / 3937.0), None]);
    let plain = fixture("synthetic/crs/geotiff_projected.las");
    for pair in [
        [&metres, &feet],
        [&metres, &unknown],
        [&unknown, &feet],
        [&plain, &feet],
    ] {
        assert_eq!(told(&build(&pair.map(Clone::clone)).unwrap()), []);
    }
    // The code of a vertical CRS is a part of it, as before.
    let coded = with(5703, 9001);
    assert_eq!(told(&build(&[coded, metres]).unwrap()).len(), 1);
}

/// Key records that differ in what is no part of the CRS, the description of
/// the record, are one CRS; the user-defined ones are compared by content.
#[test]
fn key_records_are_compared_by_what_they_declare() {
    let dir = Scratch::new();
    for name in ["geotiff_projected", "geotiff_user_defined"] {
        let relative = format!("synthetic/crs/{name}.las");
        let header = |b: &[u8]| usize::from(u16::from_le_bytes([b[94], b[95]]));
        let described = dir.write(
            "described.las",
            edited(&relative, |b| {
                let at = header(b) + 22;
                b[at..at + 3].copy_from_slice(b"abc");
            }),
        );
        let catalog = build(&[fixture(&relative), described]).unwrap();
        assert_ne!(
            catalog.sources()[0].crs().map(Crs::source),
            catalog.sources()[1].crs().map(Crs::source)
        );
        assert_eq!(told(&catalog), [], "{name}");
        let kind = catalog.crs().unwrap().info().horizontal_kind;
        assert_eq!(kind, Some(CrsKind::Projected));
    }
}

#[test]
fn a_source_is_filled_only_by_its_own_file() {
    let catalog = build(&[fixture("synthetic/edges/tiles.vpc")]).unwrap();
    let open = |s: &str| LasFile::open(std::sync::Arc::new(LocalFile::open(fixture(s)).unwrap()));
    let (west, east) = (open(WEST).unwrap(), open(EAST).unwrap());
    let [w, e] = catalog.sources() else { panic!() };
    for (index, file) in [(0, &east), (1, &west), (2, &west)] {
        let error = catalog.fill(index, file).unwrap_err();
        assert!(matches!(error, Error::Catalog { .. }), "{error}");
    }
    assert!(!w.is_filled() && !e.is_filled());
    catalog.fill(0, &west).unwrap();
    assert!(w.is_filled() && !e.is_filled());
    assert_eq!(w.schema().unwrap().as_ref(), west.schema());
}

/// What is refused: an S3 location in a build without network access, by the
/// byte sources and not by the catalog; and a remote input that is told to be
/// no file by its path, whatever the scheme.
#[test]
fn what_is_refused_is_named() {
    let refused = |text: &str| {
        let error = Catalog::build(&[Location::parse(text).unwrap()], &sources()).unwrap_err();
        assert!(!error.to_string().contains("secret"), "{error}");
        error
    };
    if !lasr_io::REMOTE {
        for text in [
            "s3://bucket/a.copc.laz",
            "s3://bucket/a.vpc",
            "s3://bucket/ept/ept.json",
        ] {
            match refused(text) {
                Error::NoNetwork { location } => assert_eq!(location, text),
                error => panic!("{error}"),
            }
        }
    }
    // Directories, one with a dot in its name, and files whose path does not
    // say what they are.
    for text in [
        "https://h.example/tiles/?sig=secret",
        "https://h.example/v1.0",
        "https://h.example",
        "s3://bucket/tiles/",
        "https://h.example/get?file=secret.las",
        "https://h.example/a%2Elas",
        "https://h.example/index.html",
    ] {
        let error = refused(text);
        assert!(matches!(error, Error::UnknownRemoteInput { .. }), "{error}");
        for part in ["its path does not end in .las", "it cannot be listed"] {
            assert!(error.to_string().contains(part), "{error}");
        }
    }
    if !lasr_io::REMOTE {
        let error = refused("https://h.example/a.laz");
        assert!(matches!(error, Error::NoNetwork { .. }), "{error}");
    }
}

/// The encoding of the GPS times of each file, none for one whose point
/// format has no time, whatever its header says (D137), nor before the file
/// is opened.
#[test]
fn the_encoding_of_gps_times() {
    use lasr_core::cloud::GpsTimeType::{AdjustedStandard, Week};
    let untimed = "synthetic/formats/las1.2_pdrf0.las";
    assert_eq!(edited(untimed, |_| {})[6] & 1, 1);
    let files = [
        "synthetic/gps/week.las",
        "synthetic/gps/adjusted.las",
        untimed,
    ];
    let catalog = build(&files.map(fixture)).unwrap();
    let given: Vec<_> = catalog.sources().iter().map(|s| s.gps_encoding()).collect();
    assert_eq!(given, [Some(Week), Some(AdjustedStandard), None]);
    let vpc = build(&[fixture("synthetic/edges/tiles.vpc")]).unwrap();
    assert_eq!(vpc.sources()[0].gps_encoding(), None);
    vpc.fill_all(&sources()).unwrap();
    assert_eq!(vpc.sources()[0].gps_encoding(), Some(AdjustedStandard));
}

/// A `.vpc` file longer than any that is read is refused by its length,
/// before it is read. (The file is sparse, which Windows does not make.)
#[cfg(unix)]
#[test]
fn a_vpc_longer_than_any_is_refused() {
    let dir = Scratch::new();
    let path = dir.write("long.vpc", "{}");
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    file.set_len((2 << 30) + 1).unwrap();
    let text = refused(&[path]);
    assert!(text.contains("long.vpc"), "{text}");
    assert!(text.contains("more than the 2147483648 bytes"), "{text}");
}
