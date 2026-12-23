//! The aliases of lasR (appendix A of the specification): other names under
//! which conditions and metrics accept the canonical attributes (DM-5).
//!
//! The table is `attribute_map` of `src/LASRreaders/PointSchema.h` of lasR at
//! the reference commit `c16f7aa9`, tag `v0.23` (GPL-3.0, `THIRD_PARTY.md`),
//! without the canonical names themselves. It is in this crate because two
//! crates that do not know each other need it: the parsers of conditions and
//! metrics, and the reader of extra bytes, which gives another name to an
//! attribute named as an alias so that no alias is ambiguous (D120).

/// The canonical attributes that have aliases, each with them.
pub const ALIASES: [(&str, &[&str]); 21] = [
    ("X", &["x"]),
    ("Y", &["y"]),
    ("Z", &["z"]),
    ("Intensity", &["intensity", "i"]),
    ("ReturnNumber", &["return", "Return", "return_number", "r"]),
    (
        "NumberOfReturns",
        &["NumberReturns", "numberofreturns", "n"],
    ),
    ("Classification", &["classification", "class", "c"]),
    ("gpstime", &["gps_time", "GPStime", "t", "time", "gps"]),
    ("Synthetic", &["synthetic", "Synthetic_flag", "s"]),
    ("Keypoint", &["keypoint", "Keypoint_flag", "k"]),
    ("Withheld", &["Withheld_flag", "w"]),
    ("Overlap", &["overlap", "Overlap_flag", "o"]),
    ("UserData", &["userdata", "user_data", "ud", "u"]),
    (
        "PointSourceID",
        &[
            "point_source",
            "point_source_id",
            "pointsourceid",
            "psid",
            "p",
        ],
    ),
    ("EdgeOfFlightline", &["edgeofflightline", "e"]),
    ("ScanDirectionFlag", &["scandirectionflag", "d"]),
    (
        "ScanAngle",
        &[
            "angle",
            "Angle",
            "ScanAngleRank",
            "scananglerank",
            "scan_angle",
            "a",
        ],
    ),
    ("R", &["Red", "red"]),
    ("G", &["Green", "green"]),
    ("B", &["Blue", "blue"]),
    ("NIR", &["N", "nir"]),
];

/// The canonical attribute that `name` is an alias of; `None` for any other
/// name, a canonical one included. Names are compared exactly, as in lasR.
pub fn canonical_of_alias(name: &str) -> Option<&'static str> {
    ALIASES
        .iter()
        .find(|(_, aliases)| aliases.contains(&name))
        .map(|&(canonical, _)| canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Appendix A of the specification, read from the document.
    #[test]
    #[cfg_attr(miri, ignore = "reads a file")]
    fn the_table_is_appendix_a() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/spec.md");
        let text = std::fs::read_to_string(path).expect("the specification");
        let appendix = text
            .split("\n## Appendix A.")
            .nth(1)
            .and_then(|rest| rest.split("\n## ").next())
            .expect("appendix A");
        let names = |cell: &str| -> Vec<String> {
            cell.split('`')
                .skip(1)
                .step_by(2)
                .map(String::from)
                .collect()
        };
        let documented: Vec<(String, Vec<String>)> = appendix
            .lines()
            .filter(|line| line.starts_with("| `"))
            .map(|line| {
                let cells: Vec<&str> = line.split('|').collect();
                (names(cells[1]).remove(0), names(cells[2]))
            })
            .collect();
        let built: Vec<(String, Vec<String>)> = ALIASES
            .iter()
            .map(|(name, aliases)| {
                let aliases = aliases.iter().copied().map(String::from).collect();
                ((*name).to_owned(), aliases)
            })
            .collect();
        assert_eq!(built, documented);
    }

    #[test]
    fn an_alias_names_one_attribute_and_is_no_canonical_name() {
        let mut seen = HashSet::new();
        for (canonical, aliases) in ALIASES {
            assert_eq!(canonical_of_alias(canonical), None);
            for alias in aliases {
                assert!(seen.insert(alias), "{alias} twice");
                assert_eq!(canonical_of_alias(alias), Some(canonical));
                assert!(ALIASES.iter().all(|(name, _)| name != alias), "{alias}");
            }
        }
        assert_eq!(seen.len(), 58);
        // Names are exact; ScannerChannel has no alias.
        for name in ["", "INTENSITY", " z", "zz", "ScannerChannel", "withheld"] {
            assert_eq!(canonical_of_alias(name), None, "{name}");
        }
    }
}
