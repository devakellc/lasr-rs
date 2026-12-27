//! `ept.json` (IO-37, IO-42, DM-35): what an EPT dataset says of itself. The
//! `schema` it holds is not read (IO-38).

use lasrust_core::crs::Crs;

use crate::json::Json;

/// What `ept.json` declares, as far as it is used.
#[derive(Clone, Debug, PartialEq)]
pub struct EptInfo {
    cube: [f64; 6],
    conforming: Option<[f64; 6]>,
    points: Option<u64>,
    wkt: Option<String>,
    horizontal: Option<u32>,
    vertical: Option<u32>,
    ignored: Vec<&'static str>,
}

/// Why an `ept.json` cannot be read. The words quote nothing of the file but
/// a short plain value (IO-4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EptFault {
    /// The file is not an `ept.json`, or contradicts itself.
    Invalid(String),
    /// A form of EPT that lasrust does not read (IO-37).
    Unsupported(String),
}

/// How far the sides of `bounds` may differ, as a share of the longest, for
/// them to be a cube: a centimetre in 10 km.
const CUBE_TOLERANCE: f64 = 1e-6;

impl EptInfo {
    /// Reads the bytes of an `ept.json`.
    ///
    /// `dataType` must be `laszip`, and `hierarchyType`, when it is there,
    /// `json` (IO-37). `bounds` must be a cube, from which the cubes of the
    /// nodes follow (IO-39). The other members are of use but not needed:
    /// one whose value has no meaning is passed over and named by
    /// [`ignored`](Self::ignored). Of members of one name the last counts, as
    /// in lasR.
    ///
    /// # Errors
    ///
    /// [`EptFault`].
    pub fn parse(bytes: &[u8]) -> Result<Self, EptFault> {
        let invalid = |reason: &str| EptFault::Invalid(reason.to_owned());
        let names = [
            "dataType",
            "hierarchyType",
            "bounds",
            "boundsConforming",
            "points",
            "srs",
        ];
        let [data, hierarchy, bounds, conforming, points, srs] = Json::parse(bytes)
            .map_err(EptFault::Invalid)?
            .members(names)
            .ok_or_else(|| invalid("it is not a JSON object"))?;
        let data = data.ok_or_else(|| invalid("it has no dataType"))?;
        if !data.is_text("laszip") {
            return Err(EptFault::Unsupported(format!(
                "its dataType is {}, and lasrust reads EPT datasets of laszip tiles only",
                shown(data)
            )));
        }
        if let Some(hierarchy) = hierarchy.filter(|h| !h.is_text("json")) {
            return Err(EptFault::Unsupported(format!(
                "its hierarchyType is {}, and lasrust reads EPT hierarchies of json files only",
                shown(hierarchy)
            )));
        }
        let cube = bounds
            .and_then(six)
            .ok_or_else(|| invalid("its bounds are not 6 numbers, minima before maxima"))?;
        if !is_cube(&cube) {
            return Err(invalid(
                "its bounds are not a cube, so the place of its tiles is not known",
            ));
        }
        let mut ignored = Vec::new();
        let mut read = |name: &'static str, given: bool, read: bool| {
            if given && !read {
                ignored.push(name);
            }
        };
        let box_read = conforming.and_then(six);
        // Bounds away from the cube that holds every point are none.
        let box_read =
            box_read.filter(|b| (0..3).all(|i| b[i] <= cube[i + 3] && b[i + 3] >= cube[i]));
        read("boundsConforming", conforming.is_some(), box_read.is_some());
        let count = points.and_then(Json::whole);
        read("points", points.is_some(), count.is_some());
        let members = srs.and_then(|s| s.members(["authority", "horizontal", "vertical", "wkt"]));
        read("srs", srs.is_some(), members.is_some());
        let [authority, horizontal, vertical, wkt] = members.unwrap_or_default();
        let text = wkt.and_then(Json::text);
        read("srs.wkt", wkt.is_some(), text.is_some());
        let has_wkt = text.as_ref().is_some_and(|t| !t.trim().is_empty());
        // Only EPSG codes are codes (D27).
        let epsg = authority.is_some_and(|a| {
            a.text()
                .is_some_and(|a| a.trim().eq_ignore_ascii_case("EPSG"))
        });
        let codes =
            [("srs.horizontal", horizontal), ("srs.vertical", vertical)].map(|(name, value)| {
                // An empty string is no code, as in lasR.
                let value = value.filter(|v| !v.is_text(""));
                let code = value.filter(|_| epsg).and_then(epsg_code);
                // The code of another authority is missed only without a WKT.
                read(name, value.is_some() && (epsg || !has_wkt), code.is_some());
                code
            });
        Ok(Self {
            cube,
            conforming: box_read,
            points: count,
            wkt: text,
            horizontal: codes[0],
            vertical: codes[1],
            ignored,
        })
    }

    /// The cube of the root node, `bounds`: `[xmin, ymin, zmin, xmax, ymax,
    /// zmax]`.
    pub fn cube(&self) -> [f64; 6] {
        self.cube
    }

    /// The declared bounds of the dataset (IO-42), `boundsConforming` when it
    /// gives them, else `bounds`: `[xmin, ymin, zmin, xmax, ymax, zmax]`.
    pub fn bounds(&self) -> [f64; 6] {
        self.conforming.unwrap_or(self.cube)
    }

    /// The point count of the dataset, `points` (IO-42); `None` when the
    /// file does not say. It is what the file declares: nothing checks it
    /// against the hierarchy.
    pub fn point_count(&self) -> Option<u64> {
        self.points
    }

    /// The CRS of the dataset (DM-35), given that of its probe tile.
    pub fn crs(&self, probe: Option<Crs>) -> Option<Crs> {
        Crs::for_ept(self.wkt.as_deref(), self.horizontal, self.vertical, probe)
    }

    /// The members of the file that were passed over, their value having no
    /// meaning.
    pub fn ignored(&self) -> &[&'static str] {
        &self.ignored
    }
}

/// A string value as a message may show it: short and plain, or not at all.
fn shown(value: Json<'_>) -> String {
    let raw = value.raw();
    let plain = |s: &&str| {
        !s.is_empty()
            && s.len() <= 32
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    match raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .filter(plain)
    {
        Some(text) => format!("'{text}'"),
        None => "another value".to_owned(),
    }
}

/// The 6 numbers of a box whose minima are not above its maxima.
fn six(value: Json<'_>) -> Option<[f64; 6]> {
    let mut elements = value.elements()?;
    let mut found = [0.0; 6];
    for slot in &mut found {
        *slot = elements.next()?.number().filter(|n| n.is_finite())?;
    }
    let ordered = (0..3).all(|i| found[i] <= found[i + 3]);
    (elements.next().is_none() && ordered).then_some(found)
}

fn is_cube(b: &[f64; 6]) -> bool {
    let sides = [b[3] - b[0], b[4] - b[1], b[5] - b[2]];
    let longest = sides.iter().copied().fold(0.0, f64::max);
    longest.is_finite()
        && sides
            .iter()
            .all(|side| longest - side <= longest * CUBE_TOLERANCE)
}

/// An EPSG code, a string of digits as EPT writes it, or a number.
fn epsg_code(value: Json<'_>) -> Option<u32> {
    let code = match value.whole() {
        Some(code) => code,
        None => {
            let text = value.raw().strip_prefix('"')?.strip_suffix('"')?.trim();
            if !text.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            text.parse().ok()?
        }
    };
    u32::try_from(code).ok().filter(|&c| c > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEAST: &str = r#""dataType":"laszip","bounds":[0,0,0,8,8,8]"#;

    fn parse(members: &str) -> Result<EptInfo, EptFault> {
        EptInfo::parse(format!("{{{members}}}").as_bytes())
    }

    fn with(more: &str) -> EptInfo {
        parse(&format!("{LEAST},{more}")).unwrap_or_else(|e| panic!("{more}: {e:?}"))
    }

    #[test]
    fn the_least_that_is_needed() {
        let info = parse(LEAST).unwrap();
        assert_eq!(info.cube(), [0.0, 0.0, 0.0, 8.0, 8.0, 8.0]);
        assert_eq!(info.bounds(), info.cube());
        assert_eq!(info.point_count(), None);
        assert_eq!(info.crs(None), None);
        assert!(info.ignored().is_empty());
    }

    #[test]
    fn other_forms_are_refused_by_name() {
        for (members, expected) in [
            (r#""dataType":"zstandard""#, "'zstandard'"),
            (r#""dataType":"binary""#, "'binary'"),
            (r#""dataType":"a b?sig=secret""#, "another value"),
            (r#""dataType":3"#, "another value"),
            (
                r#""dataType":"laszip","hierarchyType":"gzip""#,
                "hierarchyType is 'gzip'",
            ),
        ] {
            match parse(members) {
                Err(EptFault::Unsupported(reason)) => {
                    assert!(reason.contains(expected), "{reason}");
                    assert!(!reason.contains("secret"), "{reason}");
                }
                other => panic!("{members}: {other:?}"),
            }
        }
        assert!(matches!(parse(""), Err(EptFault::Invalid(_))));
        assert!(matches!(EptInfo::parse(b"[]"), Err(EptFault::Invalid(_))));
        assert!(matches!(EptInfo::parse(b"{"), Err(EptFault::Invalid(_))));
    }

    #[test]
    fn bounds_must_be_a_cube() {
        for bounds in [
            "null",
            "[0,0,0,8,8]",
            "[0,0,0,8,8,8,8]",
            "[0,0,0,8,8,\"8\"]",
            "[0,0,0,8,8,1e999]",
            "[8,0,0,0,8,8]",
            "[0,0,0,8,8,4]",
            "[0,0,0,8,8.001,8]",
            "[-1.7e308,-1.7e308,-1.7e308,1.7e308,1.7e308,1.7e308]",
            "{}",
        ] {
            let made = format!(r#""dataType":"laszip","bounds":{bounds}"#);
            assert!(
                matches!(parse(&made), Err(EptFault::Invalid(_))),
                "{bounds}"
            );
        }
        // Sides that decimals round apart, and a cube of one point.
        for bounds in ["[0.1,0.2,0.3,8.1,8.2,8.300000001]", "[1,2,3,1,2,3]"] {
            assert!(parse(&format!(r#""dataType":"laszip","bounds":{bounds}"#)).is_ok());
        }
    }

    #[test]
    fn values_without_meaning_are_passed_over_and_named() {
        let info = with(
            r#""boundsConforming":[1,2,3],"points":-4,
               "srs":{"authority":"EPSG","horizontal":"EPSG:2949","vertical":[],"wkt":7}"#,
        );
        assert_eq!(info.bounds(), info.cube());
        assert_eq!(info.point_count(), None);
        assert_eq!(info.crs(None), None);
        assert_eq!(
            info.ignored(),
            [
                "boundsConforming",
                "points",
                "srs.wkt",
                "srs.horizontal",
                "srs.vertical"
            ]
        );
        assert_eq!(with(r#""srs":"EPSG:2949""#).ignored(), ["srs"]);
        // Away from the cube along one axis is away from it.
        for away in ["[9,1,1,9.5,2,2]", "[1,-3,1,2,-1,2]", "[1,1,8.5,2,2,9]"] {
            let info = with(&format!(r#""boundsConforming":{away}"#));
            assert_eq!(info.ignored(), ["boundsConforming"], "{away}");
            assert_eq!(info.bounds(), info.cube());
        }
        assert!(
            with(r#""boundsConforming":[8,1,1,9,2,2]"#)
                .ignored()
                .is_empty()
        );
        // The WKT says what the codes of another authority do.
        let beside = |wkt: &str| {
            let srs = r#""srs":{"authority":"ESRI","horizontal":"102100","vertical":"7","wkt":"#;
            with(&format!(r#"{srs}"{wkt}"}}"#)).ignored().len()
        };
        assert_eq!((beside("PROJCRS[]"), beside(" ")), (0, 2));
        // Nothing given is nothing ignored.
        let info = with(
            r#""boundsConforming":null,"points":null,
               "srs":{"authority":"EPSG","horizontal":"","vertical":null,"wkt":""}"#,
        );
        assert!(info.ignored().is_empty(), "{:?}", info.ignored());
    }

    #[test]
    fn the_codes_of_srs_are_epsg_codes_alone() {
        let code = |srs: &str| {
            let crs = with(&format!(r#""srs":{srs}"#)).crs(None);
            crs.map(|c| (c.info().horizontal, c.info().vertical))
        };
        let expected = Some((Some(26917), None));
        assert_eq!(
            code(r#"{"authority":"EPSG","horizontal":"26917"}"#),
            expected
        );
        // Written as a number, which lasR refuses and PDAL reads.
        assert_eq!(code(r#"{"authority":"EPSG","horizontal":26917}"#), expected);
        assert_eq!(
            code(r#"{"authority":"EPSG","horizontal":"26917","vertical":"5703"}"#),
            Some((Some(26917), Some(5703)))
        );
        assert_eq!(code(r#"{"authority":"ESRI","horizontal":"102100"}"#), None);
        assert_eq!(code(r#"{"horizontal":"26917"}"#), None);
        assert_eq!(code("{}"), None);
        // The probe tile's CRS comes before codes without WKT (DM-35).
        let probe = Crs::from_codes(Some(2949), None);
        let two = with(r#""srs":{"authority":"EPSG","horizontal":"26917","vertical":"5703"}"#);
        assert_eq!(two.crs(Some(probe.clone())), Some(probe.clone()));
        let one = with(r#""srs":{"authority":"EPSG","horizontal":"26917"}"#);
        assert_eq!(one.crs(Some(probe)).unwrap().info().code, Some(26917));
    }

    #[test]
    fn the_last_member_of_a_name_counts() {
        assert_eq!(with(r#""points":4,"points":5"#).point_count(), Some(5));
        assert_eq!(with(r#""points":1e3"#).point_count(), Some(1000));
    }

    /// Whole numbers are read from their digits, not through an `f64`.
    #[test]
    fn counts_and_codes_are_read_exactly() {
        let points = with(r#""points":9007199254740993.0"#).point_count();
        assert_eq!(points, Some(9_007_199_254_740_993));
        let near = with(r#""points":12345.0000000000000001"#);
        assert_eq!(near.point_count(), None);
        assert_eq!(near.ignored(), ["points"]);
        let code = |code: &str| {
            let srs = format!(r#""srs":{{"authority":"EPSG","horizontal":{code}}}"#);
            with(&srs).crs(None).and_then(|c| c.info().horizontal)
        };
        assert_eq!(code("26917.0"), Some(26917));
        assert_eq!(code("26917.0000000000000001"), None);
    }
}
