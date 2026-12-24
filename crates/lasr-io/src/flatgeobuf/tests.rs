use std::cell::Cell;
use std::io::Cursor;

use lasr_core::crs::Crs;
use lasr_core::vector::{Field, Position};

use super::*;

type Bytes = Cursor<Vec<u8>>;

fn plan_of(geometry: GeometryType, fields: Vec<Field>, crs: Option<Crs>) -> FlatGeobufPlan {
    let layer = Layer::new("layer", geometry, false, fields, crs).unwrap();
    FlatGeobufPlan::new(&Location::Local("a.fgb".into()), layer).unwrap()
}

fn points() -> FlatGeobufPlan {
    plan_of(GeometryType::Point, Vec::new(), None)
}

fn point(x: f64, y: f64) -> Feature {
    Feature {
        id: None,
        geometry: Geometry::Point(Position::new(x, y)),
        values: Vec::new(),
    }
}

/// Points anywhere, ten at each place.
fn scattered(n: u32) -> Vec<Feature> {
    let mix = |i: u32, by: u32| f64::from((i % (n / 10)).wrapping_mul(by) >> 12) * 0.01;
    (0..n)
        .map(|i| point(mix(i, 2_654_435_761), mix(i, 1_664_525)))
        .collect()
}

fn writer(plan: &FlatGeobufPlan) -> FlatGeobufWriter<Bytes, Bytes> {
    FlatGeobufWriter::create(plan, Cursor::default(), Cursor::default()).unwrap()
}

fn file(writer: FlatGeobufWriter<Bytes, Bytes>, features: u64) -> Vec<u8> {
    let (out, written) = writer.finish(features).unwrap();
    assert_eq!(out.position(), written.bytes);
    assert_eq!(out.get_ref().len() as u64, written.bytes);
    out.into_inner()
}

#[test]
fn the_memory_does_not_change_the_file() {
    let plan = points();
    let features = plan.encode(&scattered(3_000)).unwrap();
    let within = |memory| {
        let mut writer = writer(&plan);
        writer.write_numbered(&features, 0).unwrap();
        let (out, written) = writer.finish_within(3_000, memory).unwrap();
        assert_eq!(out.get_ref().len() as u64, written.bytes);
        out.into_inner()
    };
    let whole = within(MEMORY);
    // Below the bytes of one feature, of a few, and of many; several runs.
    for memory in [0, 150, 2_000, 60_000, 200_000] {
        assert!(within(memory) == whole, "{memory}");
    }
}

/// The curve of the reference implementation: 0 at the corner of the origin,
/// the last cell at the end of the x axis, neighbours side by side.
#[test]
fn the_curve_visits_neighbours_one_after_the_other() {
    let extent = [0.0, 0.0, 65535.0, 65535.0];
    let at = |x: u32, y: u32| {
        let [x, y] = [x, y].map(f64::from);
        hilbert(&[x, y, x, y], &extent)
    };
    assert_eq!([at(0, 0), at(65535, 0)], [0, u32::MAX]);
    let mut cells: Vec<_> = (0..64 * 64).map(|i| (at(i % 64, i / 64), i)).collect();
    cells.sort_unstable();
    for (place, pair) in cells.windows(2).enumerate() {
        assert_eq!(pair[0].0, place as u32);
        let [(ax, ay), (bx, by)] = [pair[0].1, pair[1].1].map(|i| (i % 64, i / 64));
        assert_eq!(ax.abs_diff(bx) + ay.abs_diff(by), 1);
    }
    // Extents without a width, and sums that overflow.
    assert_eq!(hilbert(&[5.0; 4], &[5.0; 4]), 0);
    hilbert(&[f64::MAX; 4], &[f64::MIN, f64::MIN, f64::MAX, f64::MAX]);
}

#[test]
fn a_file_is_that_of_the_order_of_writing() {
    let plan = points();
    let all = scattered(200);
    let pieces = |cuts: &[usize]| {
        let mut writer = writer(&plan);
        let mut start = 0;
        for &cut in cuts.iter().chain([&all.len()]) {
            let piece = plan.encode(&all[start..cut]).unwrap();
            writer.write_numbered(&piece, start as u64).unwrap();
            start = cut;
        }
        file(writer, 200)
    };
    let whole = pieces(&[]);
    assert!(pieces(&[1, 1, 77, 199]) == whole);
    // Numbers of the features themselves make the same file.
    let own: Vec<_> = (0..)
        .zip(&all)
        .map(|(i, f)| Feature {
            id: Some(i),
            ..f.clone()
        })
        .collect();
    let mut one = writer(&plan);
    one.write(&plan.encode(&own).unwrap()).unwrap();
    assert!(file(one, 200) == whole);
}

#[test]
fn what_is_taken_back_leaves_nothing() {
    let plan = points();
    let of = |x: f64, n: usize| plan.encode(&vec![point(x, 1.0); n]).unwrap();
    let mut first = writer(&plan);
    let start = first.mark();
    first.write_numbered(&of(9.0, 500), 0).unwrap();
    first.take_back(&start).unwrap();
    first.write(&of(1.0, 1)).unwrap();
    let mark = first.mark();
    first.write_numbered(&of(-9.0, 7), 1).unwrap();
    first.take_back(&mark).unwrap();
    first.write(&of(2.0, 2)).unwrap();

    let mut whole = writer(&plan);
    whole.write(&of(1.0, 1)).unwrap();
    whole.write(&of(2.0, 2)).unwrap();
    // Without the box, the numbers and the bytes of the others.
    assert_eq!(file(first, 3), file(whole, 3));

    let mut none = writer(&plan);
    let start = none.mark();
    none.write(&of(9.0, 5)).unwrap();
    let later = none.mark();
    none.take_back(&start).unwrap();
    for void in [start, later] {
        let error = none.take_back(&void).unwrap_err().to_string();
        assert!(error.contains("were taken back"), "{error}");
    }
    assert_eq!(file(none, 0), file(writer(&plan), 0));
}

/// D408: a feature without a number is left out, with its box.
#[test]
fn features_get_the_numbers_of_their_trees() {
    let plan = points();
    let given = [9.0, 1.0, -9.0, 2.0].map(|x| point(x, 1.0));
    let mut some = writer(&plan);
    let encoded = plan.encode(&given).unwrap();
    some.write_as(&encoded, &[None, Some(7), None, Some(3)])
        .unwrap();
    some.write_as(&encoded, &[None; 4]).unwrap();
    let mut own = writer(&plan);
    let kept = [(1.0, 7), (2.0, 3)].map(|(x, id)| Feature {
        id: Some(id),
        ..point(x, 1.0)
    });
    own.write(&plan.encode(&kept).unwrap()).unwrap();
    assert!(file(some, 2) == file(own, 2));

    let mut none = writer(&plan);
    let mut refused = |numbers: &[Option<u64>], features: &Features| {
        none.write_as(features, numbers).unwrap_err().to_string()
    };
    let error = refused(&[None; 3], &encoded);
    assert!(error.contains("3 numbers are given for 4"), "{error}");
    let error = refused(&[None, Some(1 << 63), None, None], &encoded);
    assert!(error.contains("9223372036854775808"), "{error}");
    let numbered = plan.encode(&kept).unwrap();
    let error = refused(&[None; 2], &numbered);
    assert!(error.contains("a number already"), "{error}");
}

#[test]
fn what_would_make_another_file_is_refused() {
    let plan = points();
    let held = Cursor::new(vec![0; 3]);
    let error = FlatGeobufWriter::create(&plan, held, Cursor::new(Vec::new())).unwrap_err();
    assert!(error.to_string().contains("already holds 3 bytes"));

    let mut one = writer(&plan);
    let mut features = plan.encode(&[point(1.0, 2.0)]).unwrap();
    let said = |result: Result<(), Error>| result.unwrap_err().to_string();
    let other = points().encode(&[point(1.0, 2.0)]).unwrap();
    assert!(said(one.write(&other)).contains("another file"));
    let bytes = features.take_bytes();
    assert_eq!(features.held(), 0);
    assert!(said(one.write(&features)).contains("not given back"));
    features.put_bytes(bytes);
    one.write_numbered(&features, i64::MAX as u64).unwrap();
    let beyond = said(one.write_numbered(&features, 1 << 63));
    assert!(beyond.contains("9223372036854775808"), "{beyond}");
    let numbered = Feature {
        id: Some(1),
        ..point(1.0, 2.0)
    };
    let numbered = plan.encode(&[numbered]).unwrap();
    assert!(said(one.write_numbered(&numbered, 1)).contains("a number already"));
    let error = plan.encode(&[point(1.0, 2.0), point(f64::NAN, 2.0)]);
    assert!(error.unwrap_err().to_string().contains("(feature 1 of"));
    let error = one.finish(2).unwrap_err().to_string();
    assert!(error.contains("1 features were written, and 2"), "{error}");
}

#[test]
fn a_layer_has_no_more_than_the_format_holds() {
    let plan = |fields: Vec<Field>| {
        let layer = Layer::new("layer", GeometryType::Point, false, fields, None).unwrap();
        FlatGeobufPlan::new(&Location::Local("a.fgb".into()), layer)
    };
    let field = |name: String| Field::new(name, FieldType::Real);
    let many = |n: usize| (0..n).map(|i| field(format!("{i}"))).collect();
    plan(many(65_535)).unwrap();
    let error = plan(many(65_536)).unwrap_err().to_string();
    assert!(error.contains("65536 attributes"), "{error}");
    let error = plan(vec![field("a".repeat(10 << 20))]).unwrap_err();
    assert!(error.to_string().contains("10 MiB"), "{error}");
    // The attribute of the numbers has a name of its own.
    let names = ["ID", "id_2", "x"].map(|name| field(name.into())).to_vec();
    assert_eq!(plan(names).unwrap().0.number, "id_3");
}

/// A feature larger than the memory of the end is copied in parts, and one that
/// a reader refuses is told.
#[test]
fn a_large_feature_is_written_and_told() {
    let plan = plan_of(GeometryType::LineString, Vec::new(), None);
    let line = |n: u32| Feature {
        id: None,
        geometry: Geometry::LineString((0..n).map(|i| Position::new(f64::from(i), 0.0)).collect()),
        values: Vec::new(),
    };
    let mut written = Vec::new();
    for memory in [MEMORY, 1 << 20] {
        let mut writer = writer(&plan);
        let features = [line(700_000), line(3), line(600_000)];
        writer.write(&plan.encode(&features).unwrap()).unwrap();
        let (out, said) = writer.finish_within(3, memory).unwrap();
        assert_eq!(said.warnings.len(), 1);
        let said = said.warnings[0].to_string();
        assert!(said.contains("1 of its features take more"), "{said}");
        written.push(out.into_inner());
    }
    assert!(written[0] == written[1]);
}

/// A real that is not finite is left out of its feature, as one that is missing:
/// GeoJSON has no such number, and other readers stumble over it.
#[test]
fn a_real_that_is_not_finite_is_missing() {
    let plan = plan_of(
        GeometryType::Point,
        vec![Field::new("a", FieldType::Real)],
        None,
    );
    let of = |value: FieldValue| {
        let feature = Feature {
            values: vec![value],
            ..point(1.0, 2.0)
        };
        plan.encode(&[feature]).unwrap().take_bytes()
    };
    let missing = of(FieldValue::Missing);
    for value in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        assert_eq!(of(FieldValue::Real(value)), missing, "{value}");
    }
    assert_ne!(of(FieldValue::Real(f64::MAX)), missing);
}

/// A FlatBuffer holds less than 2 GiB, whatever the feature is made of.
#[test]
fn a_feature_that_the_format_cannot_hold_is_refused() {
    let plan = points();
    let held = |of: [usize; 4]| {
        let [positions, lines, texts, values] = of;
        let said = plan.0.holds(positions, lines, texts, values);
        said.map_err(|error| error.to_string())
    };
    let gib = 1 << 30;
    for good in [
        [gib / 13, 1, 0, 0],
        [1, gib / 65, 0, 0],
        [1, 1, 2 * gib - (2 << 20), 65_535],
    ] {
        held(good).unwrap();
    }
    for bad in [
        [gib / 12, 1, 0, 0],
        [1, gib / 64, 0, 0],
        [1, 1, 2 * gib, 0],
        [1, 1, 2 * gib - (2 << 20), 200_000],
    ] {
        let error = held(bad).unwrap_err();
        assert!(error.contains("2 GiB"), "{error}");
    }
}

/// What a batch notes of its features counts in its memory.
#[test]
fn a_batch_has_room_for_so_many_features() {
    let mut batch = Batch::new(4_000);
    let most = batch.pieces.capacity();
    assert!((1..=4_000 / 4 / size_of::<Piece>()).contains(&most));
    while batch.has_room(1) {
        batch.pieces.push(Piece {
            from: 0,
            to: 0,
            length: 1,
        });
        assert!(batch.pieces.len() <= most);
    }
    assert_eq!([batch.pieces.len(), batch.pieces.capacity()], [most; 2]);
}

#[test]
fn a_file_without_a_feature_has_the_attribute_of_the_numbers() {
    let features = points().with_numbers();
    let has = |bytes: &[u8]| bytes.windows(3).any(|at| at == b"id\0");
    let mut taken_back = writer(&features);
    let start = taken_back.mark();
    let one = features.encode(&[point(1.0, 2.0)]).unwrap();
    taken_back.write_numbered(&one, 0).unwrap();
    taken_back.take_back(&start).unwrap();
    let empty = file(writer(&features), 0);
    assert!(has(&empty) && file(taken_back, 0) == empty);
    assert!(!has(&file(writer(&points()), 0)));
    // One with a feature is the same either way.
    let of = |plan: &FlatGeobufPlan| {
        let mut writer = writer(plan);
        let one = plan.encode(&[point(1.0, 2.0)]).unwrap();
        writer.write_numbered(&one, 0).unwrap();
        file(writer, 1)
    };
    assert!(of(&features) == of(&points()));
}

/// The end of a file, which can take a minute, asks before every part of it that
/// takes long, and stops where it is told to.
#[test]
fn the_end_of_a_file_asks_whether_to_go_on() {
    const MEMORY: usize = 40_000;
    /// Counts the bytes that go through it since somebody asked.
    struct Counted<'a>(Bytes, &'a Cell<usize>);
    impl Counted<'_> {
        fn count(&self, bytes: usize) {
            self.1.set(self.1.get() + bytes);
        }
    }
    impl Read for Counted<'_> {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            self.count(bytes.len());
            self.0.read(bytes)
        }
    }
    impl Write for Counted<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.count(bytes.len());
            self.0.write(bytes)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Seek for Counted<'_> {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.0.seek(to)
        }
    }

    let plan = plan_of(GeometryType::LineString, Vec::new(), None);
    // Many small ones, and one that is copied in parts.
    let line = |n: u32| Feature {
        id: None,
        geometry: Geometry::LineString((0..n).map(|i| Position::new(f64::from(i), 0.0)).collect()),
        values: Vec::new(),
    };
    let mut features = vec![line(20_000)];
    features.extend((2..3_000).map(|i| line(2 + i % 7)));
    let features = plan.encode(&features).unwrap();
    // Stops at the call with this number, and says how many there were.
    let run = |last: usize| {
        let moved = Cell::new(0);
        let [out, scratch] = [(); 2].map(|()| Counted(Cursor::default(), &moved));
        let mut writer = FlatGeobufWriter::create(&plan, out, scratch).unwrap();
        writer.write(&features).unwrap();
        moved.set(0);
        let mut asked = 0;
        let ended = writer.finish_asking(2_999, MEMORY, || {
            // With what the index gathers and a reader has ahead.
            assert!(moved.take() < MEMORY + (200 << 10));
            asked += 1;
            match asked == last {
                true => Err(plan.0.failed("stopped".into())),
                false => Ok(()),
            }
        });
        assert!(moved.get() < MEMORY + (200 << 10));
        (asked, ended.map(|_| ()).map_err(|error| error.to_string()))
    };
    let (asked, ended) = run(usize::MAX);
    ended.unwrap();
    assert!(asked > 3_000, "{asked}");
    for last in [1, 2_999, 3_000, 3_001, asked - 1, asked] {
        let (stopped, ended) = run(last);
        assert_eq!(stopped, last);
        assert!(ended.unwrap_err().contains("stopped"));
    }
}

/// An output or a scratch file that takes so many bytes.
struct Full(Bytes, usize);

impl Read for Full {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.0.read(bytes)
    }
}

impl Write for Full {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.1 = self
            .1
            .checked_sub(bytes.len())
            .ok_or(io::ErrorKind::StorageFull)?;
        self.0.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for Full {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.0.seek(to)
    }
}

/// Wherever the disk is full, the error names the file, and nothing ends as
/// if it were whole.
#[test]
fn a_disk_that_is_full_is_an_error() {
    let plan = points();
    let features = plan.encode(&scattered(300)).unwrap();
    let run = |out: usize, scratch: usize| {
        let [out, scratch] = [out, scratch].map(|room| Full(Cursor::default(), room));
        let mut writer = FlatGeobufWriter::create(&plan, out, scratch)?;
        writer.write(&features)?;
        writer.write(&features)?;
        writer
            .finish_within(600, 5_000)
            .map(|(_, written)| written.bytes)
    };
    let plenty = 1 << 20;
    let size = run(plenty, plenty).unwrap() as usize;
    assert_eq!(run(size, plenty).unwrap(), size as u64);
    for room in (0..size).step_by(499).chain([size - 1]) {
        let error = run(room, plenty).unwrap_err().to_string();
        assert!(
            error.contains("a.fgb") && !error.contains("scratch"),
            "{error}"
        );
    }
    let waiting = 2 * features.bytes.len();
    // The runs of the sorting need more than the features.
    for room in [0, waiting - 1, waiting + 1_000] {
        let error = run(plenty, room).unwrap_err().to_string();
        assert!(
            error.contains("a.fgb") && error.contains("its scratch file"),
            "{error}"
        );
    }

    let small = Full(Cursor::default(), features.bytes.len());
    let mut writer = FlatGeobufWriter::create(&plan, Bytes::default(), small).unwrap();
    let start = writer.mark();
    writer.write(&features).unwrap();
    writer.write(&features).unwrap_err();
    let error = writer.take_back(&start).unwrap_err().to_string();
    assert!(error.contains("could not be written"), "{error}");
    writer.finish(300).unwrap_err();
}

#[test]
fn what_is_lost_of_a_crs_is_told() {
    let said = |crs: Option<Crs>| {
        let plan = plan_of(GeometryType::Point, Vec::new(), crs);
        let warnings = plan.warnings().iter().map(ToString::to_string);
        (plan.0.crs.clone(), warnings.collect::<String>())
    };
    let codes = |h, v| Some(Crs::from_codes(h, v));
    assert_eq!(said(None), (None, String::new()));

    let (held, lost) = said(codes(Some(7415), None));
    assert_eq!((held.unwrap().code, lost.as_str()), (Some(7415), ""));

    let (held, lost) = said(codes(Some(32617), Some(5703)));
    let held = held.unwrap();
    assert_eq!((held.code, held.wkt), (Some(32617), None));
    assert!(
        lost.contains("vertical part") && lost.contains("EPSG:5703"),
        "{lost}"
    );

    let (held, lost) = said(codes(Some(99_999), None));
    assert_eq!(held.unwrap().code, Some(99_999));
    assert!(lost.contains("has no EPSG:99999"), "{lost}");

    // The code of GeoTIFF 1.0 is written as that of EPSG.
    let (held, lost) = said(codes(None, Some(5103)));
    assert_eq!(held.unwrap().code, Some(5703));
    assert!(lost.contains("a vertical one alone"), "{lost}");

    let (held, lost) = said(Some(Crs::from_wkt("no WKT")));
    assert!(held.is_none() && lost.contains("not written"), "{lost}");
    let (held, lost) = said(codes(None, None));
    assert!(held.is_none() && lost.contains("neither"), "{lost}");
}
