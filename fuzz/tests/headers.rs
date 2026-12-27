//! What a catalog of one file with a hostile header holds, counted by the
//! allocator of this package. IO-33 states these figures, and D134 rests on
//! them, since 64 headers may be read at once. The budget of the target
//! `las_open`, 16 bytes for each of the input, is 67 MB for such a file and
//! does not see its records copied once more, which once doubled them.
//!
//! One test, alone in its process: the allocator counts what every thread
//! holds. `crates/lasrust-io/tests/header_memory.rs` measures one of these files
//! as resident memory, alone and 64 at once, which is less exact.

use lasrust_fuzz::{headers, meter};
use lasrust_io::{ByteSources, Catalog, Environment, HttpSettings, Location};

#[test]
fn a_hostile_header_holds_what_the_specification_says() {
    let (long, costly) = (headers::long_wkt(), headers::costly_wkt());
    let (long, costly) = (&[long][..], &[costly][..]);
    let extended = &[headers::extended_descriptors(0)][..];
    let (empty, named) = (headers::empty(), headers::empty_named());
    let both = headers::costly_wkt_and_descriptors();
    let descriptors = headers::descriptors();
    let mixed = headers::descriptors_and_named();
    // The variable-length records, the extended ones, and the most that may be
    // held, in kB, without the list of the records and with it: 2 to 6 % over
    // what was measured. A figure that changes is changed in IO-33 too.
    let cases = [
        ("empty", &empty, &[][..], [10_700, 11_900]),
        ("empty, long WKT", &empty, long, [10_700, 14_000]),
        ("empty, costly WKT", &empty, costly, [12_500, 12_500]),
        ("named", &named, &[], [10_700, 15_300]),
        ("named, long WKT", &named, long, [10_700, 17_400]),
        ("named, costly WKT", &named, costly, [12_500, 15_500]),
        (
            "empty, extended descriptors",
            &empty,
            extended,
            [12_400, 16_800],
        ),
        (
            "named, extended descriptors",
            &named,
            extended,
            [12_400, 20_200],
        ),
        (
            "empty, costly WKT and descriptors",
            &empty,
            &both,
            [17_100, 17_100],
        ),
        (
            "named, costly WKT and descriptors",
            &named,
            &both,
            [17_100, 20_000],
        ),
        (
            "small directories",
            &headers::small_directories(),
            &[],
            [10_200, 10_800],
        ),
        (
            "full directories",
            &headers::full_directories(),
            &[],
            [8_700, 8_700],
        ),
        (
            "overlapping values",
            &headers::overlapping_values(),
            &[],
            [8_700, 8_700],
        ),
        ("descriptors", &descriptors, &[], [9_200, 9_200]),
        ("descriptors and named", &mixed, &[], [10_700, 16_200]),
        (
            "descriptors and named, long WKT",
            &mixed,
            long,
            [11_800, 18_300],
        ),
        (
            "descriptors and named, costly WKT",
            &mixed,
            costly,
            [15_800, 16_400],
        ),
        (
            "descriptors, costly WKT",
            &descriptors,
            costly,
            [14_200, 14_200],
        ),
    ];

    let dir = std::env::temp_dir().join(format!("lasrust-headers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a directory");
    let path = dir.join("a.las");
    let mut wrong = Vec::new();
    for (name, ordinary, extended, most) in cases {
        std::fs::write(&path, headers::file(ordinary, extended)).expect("a file");
        for (records, most) in [(false, most[0]), (true, most[1])] {
            let inputs = [Location::local(path.clone())];
            let sources = ByteSources::new(HttpSettings::default(), Environment::default());
            let mut catalog = None;
            let held = meter::peak(&mut || {
                catalog = Some(if records {
                    Catalog::build_with_records(&inputs, &sources)
                } else {
                    Catalog::build(&inputs, &sources)
                });
            });
            let held = held.expect("a count") / 1000;
            // It was read, and not refused before it cost anything.
            let catalog = catalog.expect("a result").expect("a catalog");
            assert_eq!(catalog.sources().len(), 1, "{name}");
            let line = format!("{name}, records {records}: {held} kB, limit {most}");
            println!("{line}");
            // Far less: the figure is out of date too, or the file is no
            // longer what it was made to be.
            if held > most || held < most * 9 / 10 {
                wrong.push(line);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(wrong.is_empty(), "{wrong:#?}");
}
