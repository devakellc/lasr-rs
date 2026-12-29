//! The CRS of a FlatGeobuf file (IO-70), and of a GeoPackage file (IO-72): the code of EPSG, a WKT, or both.
//!
//! GDAL takes the code when there is one, and gives a CRS without anything in it,
//! without a word, when it does not know that code, even with a WKT beside it
//! (V461). So a code stands beside a WKT only when the EPSG table has it. The
//! format has no form for a horizontal and a vertical code together but the WKT
//! of both.

use lasrust_core::crs::{Crs, CrsKind, epsg, vertical};

use crate::geotiff::{crs_wkt, xml_text};

/// What the header says of the CRS.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Held {
    pub(crate) code: Option<u32>,
    pub(crate) name: Option<String>,
    pub(crate) wkt: Option<String>,
}

/// The CRS as a file of `format` holds it, and what of it is lost.
pub(crate) fn held(crs: Option<&Crs>, format: &str) -> (Option<Held>, Option<String>) {
    let Some(crs) = crs else {
        return (None, None);
    };
    let info = crs.info();
    let wkt = crs_wkt(crs).map(|wkt| wkt.map(|wkt| xml_text(wkt).into_owned()));
    // A code of the whole, and not of the horizontal part of a CRS that has a
    // vertical one too, with a code or without.
    let part = info.kind == Some(CrsKind::Compound) && info.code == info.horizontal;
    let code = match info.horizontal {
        Some(_) => info.code.filter(|_| !part),
        None => info
            .code
            .or(info.vertical.and_then(vertical::epsg).map(u32::from)),
    };
    let known = |code: &u32| epsg::lookup(*code).is_some();
    if let Ok(Some(wkt)) = wkt {
        let held = Held {
            code: code.filter(known),
            name: crs.name(),
            wkt: Some(wkt),
        };
        return (Some(held), None);
    }
    let coded = |code| {
        Some(Held {
            code: Some(code),
            ..Held::default()
        })
    };
    if let Some(code) = code {
        let lost = if info.horizontal.is_none() {
            format!("its CRS is a vertical one alone, EPSG:{code}: nothing says what X and Y are")
        } else {
            format!(
                "the EPSG table of lasrust has no EPSG:{code}, and the file holds the code alone: \
                 a program that does not know it either finds no CRS"
            )
        };
        return (coded(code), (!known(&code)).then_some(lost));
    }
    let lost = match (wkt, info.horizontal) {
        (Err(lost), _) => lost,
        (Ok(_), Some(horizontal)) => {
            let vertical = match info.vertical {
                Some(code) => format!("EPSG:{code}"),
                None => "it has no EPSG code".into(),
            };
            let lost = format!(
                "the vertical part of its CRS is not written: {vertical}, and {format} holds \
                 both parts only as a WKT, which is not known; its horizontal part is, as \
                 EPSG:{horizontal}"
            );
            return (coded(horizontal), Some(lost));
        }
        (Ok(_), None) => {
            "its CRS is not written, because it has neither an EPSG code nor a WKT".into()
        }
    };
    (None, Some(lost))
}
