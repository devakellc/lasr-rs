//! Coordinates from one CRS in another, against those of PROJ 9.4.0.
//!
//! `proj/projections.txt` has a line for each code of the EPSG table that is projected: the
//! code, a longitude and a latitude in the units of its base CRS, and the place there.
//! `proj/datums.txt` has two codes, a place in the first and that in the second, for each
//! datum of the table with parameters to WGS 84. PROJ was given the WKTs of the table, and
//! the points were chosen in the area of use of each code.

use lasrust_core::crs::{Change, Crs, NoTransform, Transform, epsg};

/// PROJ reads the WKT of this one without the turn of the Belgian method, some 750 m off
/// the example of EPSG, which has a test below.
const BELGIUM: u32 = 31300;

/// Miri opens no file, so the tables are in the program; it is slow, and takes few lines.
fn lines(text: &str) -> Vec<Vec<f64>> {
    let numbers = |line: &str| {
        line.split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect()
    };
    let step = if cfg!(miri) { 200 } else { 1 };
    text.lines().step_by(step).map(numbers).collect()
}

fn of_code(code: u32) -> Crs {
    Crs::from_codes(Some(code), None)
}

/// The geographic CRS in the WKT of one that is projected.
fn base(code: u32) -> Crs {
    let wkt = epsg::lookup(code).unwrap().wkt;
    let from = wkt.find("GEOGCS[").unwrap();
    let mut depth = 0;
    let end = wkt[from..].find(|c| {
        depth += i32::from(c == '[') - i32::from(c == ']');
        c == ']' && depth == 0
    });
    Crs::from_wkt(&wkt.as_bytes()[from..=from + end.unwrap()])
}

#[test]
fn every_projection_of_the_table_is_that_of_proj() {
    let (mut compared, mut refused) = (0, 0);
    for line in lines(include_str!("proj/projections.txt")) {
        let [code, x, y, to_x, to_y] = line[..] else {
            panic!("{line:?}")
        };
        let code = code as u32;
        let there = match Transform::new(&base(code), &of_code(code)) {
            Ok(there) => there,
            Err(NoTransform::To(why)) => {
                assert!(why.contains("projection"), "{code}: {why}");
                refused += 1;
                continue;
            }
            Err(error) => panic!("{code}: {error}"),
        };
        assert_eq!(there.change(), &Change::None);
        let (is_x, is_y) = there.at(x, y).unwrap();
        if code != BELGIUM {
            // No unit of the table is shorter than a foot.
            let off = (is_x - to_x).hypot(is_y - to_y);
            assert!(off < 1e-3, "{code}: {is_x} {is_y}, not {to_x} {to_y}");
            compared += 1;
        }
        let (back_x, back_y) = there.reversed().at(is_x, is_y).unwrap();
        let around = (back_x - x) - 360.0 * ((back_x - x) / 360.0).round();
        assert!(around.hypot(back_y - y) < 1e-9, "{code}: {back_x} {back_y}");
    }
    if !cfg!(miri) {
        assert_eq!((compared, refused), (5186, 15));
    }
}

#[test]
fn every_datum_with_parameters_is_that_of_proj() {
    let mut compared = 0;
    for line in lines(include_str!("proj/datums.txt")) {
        let [from, to, x, y, to_x, to_y] = line[..] else {
            panic!("{line:?}")
        };
        if from as u32 == BELGIUM {
            continue;
        }
        let there = match Transform::new(&of_code(from as u32), &of_code(to as u32)) {
            Ok(there) => there,
            Err(NoTransform::From(why)) => {
                assert!(why.contains("is not supported"), "{from}: {why}");
                continue;
            }
            Err(error) => panic!("{from}: {error}"),
        };
        let (is_x, is_y) = there.at(x, y).unwrap();
        let metres = if to == 4326.0 { 111e3 } else { 1.0 };
        let off = (is_x - to_x).hypot(is_y - to_y) * metres;
        assert!(
            off < 1e-3,
            "{from} to {to}: {is_x} {is_y}, not {to_x} {to_y}"
        );
        compared += 1;
    }
    if !cfg!(miri) {
        assert_eq!(compared, 747);
    }
}

/// The worked example of the IOGP Guidance Note 7-2.
#[test]
fn belgium_is_that_of_epsg() {
    let there = Transform::new(&base(BELGIUM), &of_code(BELGIUM)).unwrap();
    let place = (
        5.0 + 48.0 / 60.0 + 26.533 / 3600.0,
        50.0 + 40.0 / 60.0 + 46.461 / 3600.0,
    );
    let (x, y) = there.at(place.0, place.1).unwrap();
    assert!((x - 251_763.20).hypot(y - 153_034.13) < 0.02, "{x} {y}");
}

/// GeoTIFF keys often name a horizontal and a vertical CRS, each by its code.
#[test]
fn two_codes_go_by_the_horizontal_one() {
    let both = Crs::from_codes(Some(26917), Some(5703));
    let there = |from: &Crs| Transform::new(from, &of_code(26918)).unwrap();
    let place = (500_000.0, 4_400_000.0);
    let (x, y) = there(&both).at(place.0, place.1).unwrap();
    let (one_x, one_y) = there(&of_code(26917)).at(place.0, place.1).unwrap();
    // Miri gives a sine another last bit each time.
    assert!(
        (x - one_x).hypot(y - one_y) < 1e-6,
        "{x} {y}, not {one_x} {one_y}"
    );
    assert!(there(&both).reversed().at(place.0, place.1).is_some());
}

/// The heights stay what they are: the target takes the vertical CRS of the points, and one
/// that has another is refused.
#[test]
fn a_target_takes_the_heights_of_the_points() {
    use lasrust_core::crs::NoHeights;
    let of = |code| Crs::from_codes(Some(code), None);
    let (crs, lost) = of(4326).with_heights_of(&of(7415)).unwrap();
    assert!(!lost);
    let info = crs.info();
    assert_eq!((info.horizontal, info.vertical), (Some(4326), Some(5709)));
    assert_eq!(crs.name().as_deref(), Some("WGS 84 + NAP height"));
    // To a place and back, by what was written.
    let there = Transform::new(&of(28992), &crs).unwrap();
    let at = there.at(155_000.0, 463_000.0).unwrap();
    assert!(
        (at.0 - 5.3872).abs() < 1e-3 && (at.1 - 52.1551).abs() < 1e-3,
        "{at:?}"
    );

    assert_eq!(
        of(4326).with_heights_of(&of(28992)).unwrap(),
        (of(4326), false)
    );
    assert_eq!(
        of(7415).with_heights_of(&of(28992)),
        Err(NoHeights::Unknown)
    );
    assert_eq!(of(7415).with_heights_of(&of(5555)), Err(NoHeights::Others));
    assert_eq!(
        of(7415).with_heights_of(&of(7415)).unwrap(),
        (of(7415), false)
    );
    // Heights above the ellipsoid have no vertical CRS.
    assert_eq!(
        of(32631).with_heights_of(&of(4979)).unwrap(),
        (of(32631), true)
    );
}
