//! The CRS of a GeoJSON file (IO-62).
//!
//! RFC 7946 knows one CRS, longitude and latitude of WGS 84, and has removed
//! the member `crs` of the format of 2008, whose use stays open to those who
//! agree on it (section 4). GDAL writes and reads it, and so do the programs
//! that read their files with GDAL. Without it, or with a name that GDAL does
//! not know, it takes the coordinates for WGS 84, without a word (V430): so
//! that a file never names a code that is known to be none, and a file that
//! names nothing is told.

use lasr_core::crs::{Crs, CrsInfo, CrsKind};

use crate::geotiff::vertical_epsg;

/// What programs do with a file without the member.
const TAKEN: &str = "GDAL and other programs take the coordinates of a GeoJSON file without a CRS \
                     for longitude and latitude of WGS 84";

/// The name of a CRS in the forms of GDAL, and what of it is lost.
pub(super) fn name(crs: Option<&Crs>) -> (Option<String>, Option<String>) {
    let Some(info) = crs.map(Crs::info) else {
        return (None, Some(format!("the points have no CRS: {TAKEN}")));
    };
    let vertical = info.vertical.map(|code| vertical_epsg(code).ok_or(code));
    let Some(horizontal) = info.horizontal else {
        return match vertical {
            Some(Ok(code)) => {
                let lost = format!(
                    "its CRS is a vertical one alone, EPSG:{code}: nothing says what X and Y are"
                );
                (Some(format!("urn:ogc:def:crs:EPSG::{code}")), Some(lost))
            }
            _ => {
                let lost = format!("its CRS is not written, because it has no EPSG code: {TAKEN}");
                (None, Some(lost))
            }
        };
    };
    match vertical {
        Some(Ok(vertical)) => {
            let name = format!("urn:ogc:def:crs,crs:EPSG::{horizontal},crs:EPSG::{vertical}");
            (Some(name), unknown(info))
        }
        lost => {
            let name = match horizontal {
                4326 => "urn:ogc:def:crs:OGC:1.3:CRS84".into(),
                _ => format!("urn:ogc:def:crs:EPSG::{horizontal}"),
            };
            let vertical = lost_vertical(info, lost.and_then(Result::err));
            (Some(name), vertical.or_else(|| unknown(info)))
        }
    }
}

/// What is said when the vertical part of a CRS, of this code or of none, is not
/// written.
fn lost_vertical(info: &CrsInfo, code: Option<u32>) -> Option<String> {
    let reason = match code {
        Some(code) => format!("EPSG:{code} is not known to be a vertical CRS"),
        None if info.kind == Some(CrsKind::Compound) && info.code != info.horizontal => {
            "it has no EPSG code".into()
        }
        None => return None,
    };
    Some(format!(
        "the vertical part of its CRS is not written: {reason}; its horizontal part is, as EPSG:{}",
        info.horizontal?
    ))
}

/// What is said of a horizontal code that the EPSG table does not have, and that
/// may be none.
fn unknown(info: &CrsInfo) -> Option<String> {
    let code = info.horizontal.filter(|_| info.horizontal_kind.is_none())?;
    Some(format!(
        "the EPSG table of lasr-rs has no EPSG:{code}: where GDAL has none either, it takes the \
         coordinates of the file for longitude and latitude of WGS 84"
    ))
}
