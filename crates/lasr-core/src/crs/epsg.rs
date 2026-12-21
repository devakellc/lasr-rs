//! The EPSG table of DM-40: EPSG codes and their WKT, from the
//! `crs-definitions` crate, version 0.6.0 (CC0-1.0, decision D19), built
//! with its feature `wkt` only.
//!
//! The table holds 6,184 codes from 2000 to 32766, each with a WKT string;
//! 8 strings are empty. A code with a non-empty string gives that string and
//! its kind, the kind of its root object; every other code, vertical codes
//! included, is absent. The table gives text only: no coordinate is ever
//! transformed (D4).

use super::{CrsKind, wkt};
use crate::Error;

/// A code of the EPSG table, with its WKT and its kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Entry {
    /// The code.
    pub code: u16,
    /// The WKT, as the table holds it: WKT 1 for most codes, WKT 2 for 195.
    pub wkt: &'static str,
    /// The kind of the root object of the WKT; for a `BOUNDCRS`, of its
    /// source CRS.
    pub kind: CrsKind,
}

/// The WKT of a code with a non-empty entry in the table.
pub(crate) fn wkt_of(code: u32) -> Option<&'static str> {
    let code = u16::try_from(code).ok()?;
    let wkt = crs_definitions::from_code(code)?.wkt;
    (!wkt.is_empty()).then_some(wkt)
}

/// The entry of a code, or `None` when the table lacks it or holds an empty
/// string for it.
pub fn lookup(code: u32) -> Option<Entry> {
    let short = u16::try_from(code).ok()?;
    let wkt = wkt_of(code)?;
    // Every non-empty WKT of the table parses as a CRS (tested over the whole
    // table); `Other` stands in should one not.
    let kind = wkt::info(wkt.as_bytes())
        .ok()
        .and_then(|info| info.kind)
        .unwrap_or(CrsKind::Other);
    Some(Entry {
        code: short,
        wkt,
        kind,
    })
}

/// The entry of a code, or an error that names the code when the table does
/// not give one.
pub fn require(code: u32) -> Result<Entry, Error> {
    lookup(code).ok_or(Error::EpsgNotInTable { code })
}
