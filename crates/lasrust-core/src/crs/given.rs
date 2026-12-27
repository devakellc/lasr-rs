//! The CRS that `set_crs` gives a pipeline (DM-37): an EPSG code, a WKT, or
//! both. It is made before anything is read, since nothing of it depends on the
//! points.

use std::fmt;

use super::{Crs, CrsKind, epsg, parse_wkt};
use crate::Error;

/// The CRS that a code, a WKT or both give, and what to warn of.
#[derive(Clone, Debug, PartialEq)]
pub struct Given {
    /// The CRS. With a WKT it is the WKT, written as given.
    pub crs: Crs,
    /// The WKT is of another CRS than the code.
    pub disagreement: Option<CodeDisagreement>,
}

/// A WKT that is not of the CRS of the code given with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodeDisagreement {
    /// The code given.
    pub given: u32,
    /// The code of the root object of the WKT; `None` when it has none, and the
    /// two are of CRS of different kinds.
    pub root: Option<u32>,
}

/// The text of the warning.
impl fmt::Display for CodeDisagreement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let given = self.given;
        match self.root {
            Some(root) => write!(f, "the WKT is of EPSG:{root}, not of EPSG:{given}")?,
            None => write!(f, "the WKT is not of the kind of EPSG:{given}")?,
        }
        write!(
            f,
            ", the code given with it; the WKT is used as it is, and {given} is reported as its \
             code"
        )
    }
}

impl Crs {
    /// The CRS of a `set_crs` (DM-37); `None` when neither a code nor a WKT is
    /// given, as the code 0 and an empty WKT are not (appendix B).
    ///
    /// # Errors
    ///
    /// [`Error::EpsgNotInTable`] for a code alone that the EPSG table lacks, and
    /// the errors of [`parse_wkt`] for a WKT that cannot be read: nobody has
    /// read this one from a file that must be processed as it is. A code beside
    /// a WKT need not be in the table, which has nothing to add to the WKT.
    ///
    /// The WKT can also be `EPSG:26917`, or `EPSG:26917+5703` with the code of the heights,
    /// as GDAL and lasR take them. [`Error::EpsgNotVertical`] for a second code that the
    /// table has: it holds no vertical one.
    pub fn given(code: Option<u32>, wkt: Option<&str>) -> Result<Option<Given>, Error> {
        let code = code.filter(|&code| code != 0);
        let wkt = wkt.filter(|wkt| !wkt.is_empty());
        let Some(wkt) = wkt else {
            code.map(epsg::require).transpose()?;
            return Ok(code.map(|code| Given {
                crs: Self::from_codes(Some(code), None),
                disagreement: None,
            }));
        };
        let mut crs = match codes(wkt) {
            Some((horizontal, vertical)) => {
                epsg::require(horizontal)?;
                if let Some(code) = vertical.filter(|&code| epsg::lookup(code).is_some()) {
                    return Err(Error::EpsgNotVertical { code });
                }
                Self::from_codes(Some(horizontal), vertical)
            }
            None => {
                parse_wkt(wkt.as_bytes())?;
                Self::from_wkt(wkt)
            }
        };
        let mut disagreement = None;
        if let Some(given) = code {
            let info = &mut crs.info;
            let root = info.code;
            let differs = match root {
                Some(root) => root != given,
                // The kind of a code that the table lacks is not known.
                None => epsg::lookup(given)
                    .is_some_and(|entry| info.kind.is_some_and(|kind| kind != entry.kind)),
            };
            disagreement = differs.then_some(CodeDisagreement { given, root });
            info.code = code;
            // Of a CRS in one part, which is then of this code.
            match info.kind {
                Some(CrsKind::Compound) => {}
                Some(CrsKind::Vertical) => info.vertical = code,
                _ => info.horizontal = code,
            }
        }
        Ok(Some(Given { crs, disagreement }))
    }
}

/// The horizontal and the vertical code of a text that is no WKT but names these.
fn codes(text: &str) -> Option<(u32, Option<u32>)> {
    let text = text.trim();
    let (name, codes) = text.split_at_checked(5)?;
    if !name.eq_ignore_ascii_case("EPSG:") {
        return None;
    }
    let number = |text: &str| {
        let is_number = text.bytes().all(|b| b.is_ascii_digit());
        text.parse()
            .ok()
            .filter(|&code: &u32| is_number && code != 0)
    };
    Some(match codes.split_once('+') {
        Some((horizontal, vertical)) => (number(horizontal)?, Some(number(vertical)?)),
        None => (number(codes)?, None),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(code: u32) -> &'static str {
        epsg::lookup(code).unwrap().wkt
    }

    fn given(code: Option<u32>, wkt: Option<&str>) -> Given {
        Crs::given(code, wkt).unwrap().unwrap()
    }

    #[test]
    fn a_code_is_one_of_the_table() {
        assert_eq!(Crs::given(None, None), Ok(None));
        assert_eq!(Crs::given(Some(0), Some("")), Ok(None));
        let found = given(Some(26917), None);
        assert_eq!(found.disagreement, None);
        assert_eq!(found.crs, Crs::from_codes(Some(26917), None));
        assert_eq!(given(Some(26917), Some("")), found);
        assert_eq!(found.crs.wkt(), Some(table(26917).as_bytes()));
        // V58: a vertical code, one that no database has, no code.
        for code in [5713, 999_999, u32::MAX] {
            let error = Crs::given(Some(code), None).unwrap_err();
            assert_eq!(error, Error::EpsgNotInTable { code });
            let text = error.to_string();
            assert!(
                text.contains(&code.to_string()) && text.contains("WKT"),
                "{text}"
            );
        }
    }

    #[test]
    fn codes_as_text() {
        let of = |text| Crs::given(None, Some(text));
        assert_eq!(given(None, Some("EPSG:26917")), given(Some(26917), None));
        let both = given(None, Some(" epsg:26917+5703 ")).crs;
        assert_eq!(both, Crs::from_codes(Some(26917), Some(5703)));
        assert_eq!(of("EPSG:5713"), Err(Error::EpsgNotInTable { code: 5713 }));
        let error = of("EPSG:26917+4326").unwrap_err();
        assert_eq!(error, Error::EpsgNotVertical { code: 4326 });
        assert!(error.to_string().contains("EPSG:4326"), "{error}");
        for text in [
            "EPSG:",
            "EPSG:0",
            "EPSG:+1",
            "EPSG:1+",
            "EPSG:26917+5703+1",
            "ESRI:102008",
        ] {
            assert!(matches!(of(text), Err(Error::Wkt { .. })), "{text}");
        }
        // A code beside it is the one reported, as beside a WKT.
        let found = given(Some(32617), Some("EPSG:26917"));
        let (given, root) = (32617, Some(26917));
        assert_eq!(found.disagreement, Some(CodeDisagreement { given, root }));
    }

    #[test]
    fn a_code_beside_a_wkt_need_not_be_in_the_table() {
        let wkt = |root: &str| {
            format!(
                r#"GEOGCS["a",DATUM["b",SPHEROID["c",6378137,298.257]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]{root}]"#
            )
        };
        let with_root = wkt(r#",AUTHORITY["EPSG","10481"]"#);
        for (code, wkt, root) in [
            (10481, &with_root, None),
            (9473, &with_root, Some(10481)),
            // Nothing says that the two differ.
            (9473, &wkt(""), None),
        ] {
            assert!(epsg::lookup(code).is_none(), "{code}");
            let found = given(Some(code), Some(wkt));
            assert_eq!(found.crs.info().code, Some(code));
            assert_eq!(found.crs.wkt(), Some(wkt.as_bytes()));
            let expected = root.map(|root| CodeDisagreement {
                given: code,
                root: Some(root),
            });
            assert_eq!(found.disagreement, expected);
        }
        let vertical = r#"VERT_CS["b",VERT_DATUM["c",2005],UNIT["metre",1]]"#;
        let found = given(Some(5713), Some(vertical));
        let info = found.crs.info();
        assert_eq!((info.code, info.vertical), (Some(5713), Some(5713)));
        assert_eq!(info.horizontal, None);
    }

    #[test]
    fn a_wkt_is_the_crs_and_the_code_given_is_its_code() {
        let wkt = table(26917);
        let alone = given(None, Some(wkt));
        assert_eq!(
            (alone.crs.info().code, alone.disagreement),
            (Some(26917), None)
        );
        assert_eq!(given(Some(26917), Some(wkt)), alone);
        assert_eq!(given(Some(0), Some(wkt)), alone);
        let other = given(Some(32617), Some(wkt));
        assert_eq!(other.crs.wkt(), Some(wkt.as_bytes()));
        let info = other.crs.info();
        assert_eq!((info.code, info.horizontal), (Some(32617), Some(32617)));
        assert_eq!(info.horizontal_kind, Some(CrsKind::Projected));
        let disagreement = CodeDisagreement {
            given: 32617,
            root: Some(26917),
        };
        assert_eq!(other.disagreement, Some(disagreement));
        let text = disagreement.to_string();
        assert!(text.contains("26917") && text.contains("32617"), "{text}");
        assert_ne!(other.crs, alone.crs);
    }

    #[test]
    fn a_wkt_without_code_takes_the_one_given() {
        let wkt = r#"GEOGCS["a",DATUM["b",SPHEROID["c",6378137,298.257]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
        assert_eq!(given(None, Some(wkt)).crs.info().code, None);
        let found = given(Some(4326), Some(wkt));
        assert_eq!(
            (found.crs.info().code, found.disagreement),
            (Some(4326), None)
        );
        // A geographic CRS is not that of a projected code.
        let found = given(Some(26917), Some(wkt)).disagreement.unwrap();
        assert_eq!((found.given, found.root), (26917, None));
        assert!(found.to_string().contains("kind"));
    }

    #[test]
    fn a_compound_wkt_keeps_the_codes_of_its_parts() {
        let part = table(26917);
        let wkt = format!(
            r#"COMPD_CS["a",{part},VERT_CS["b",VERT_DATUM["c",2005],UNIT["metre",1],AUTHORITY["EPSG","5703"]]]"#
        );
        let found = given(Some(32617), Some(&wkt));
        let info = found.crs.info();
        assert_eq!((info.code, info.horizontal), (Some(32617), Some(26917)));
        assert_eq!(info.vertical, Some(5703));
        // The root has no code, and one of the table is projected.
        assert!(found.disagreement.is_some());
    }

    #[test]
    fn a_wkt_that_cannot_be_read_is_an_error() {
        for wkt in [" ", "nonsense", "PROJCS[\"a\""] {
            let error = Crs::given(None, Some(wkt)).unwrap_err();
            assert!(matches!(error, Error::Wkt { .. }), "{wkt}: {error}");
        }
        let long = " ".repeat(super::super::MAX_PARSED_WKT + 1);
        let error = Crs::given(Some(26917), Some(&long)).unwrap_err();
        assert!(matches!(error, Error::WktTooLong { .. }));
    }
}
