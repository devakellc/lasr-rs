//! The CRS in the file `.aux.xml` beside a raster (IO-59, D316): what the writer
//! puts there for a CRS that no GeoTIFF key can hold (IO-56), also after GDAL has
//! added its statistics.

use std::io::ErrorKind;

use lasrust_core::crs::{Crs, parse_wkt};

use crate::error::Error;
use crate::geotiff::aux_xml_path;
use crate::location::Location;
use crate::source::ByteSources;

/// So much of such a file is read. The CRS comes first in it; tables of values
/// and histograms, which may be long, come behind.
const MOST: u64 = 1 << 20;

/// The CRS beside the raster at `location`, or `None` when there is none, or why
/// there may be one that was not read.
pub(super) fn crs(sources: &ByteSources, location: &Location) -> Result<Option<Crs>, String> {
    let Location::Local(raster) = location else {
        return Err(
            "it holds no CRS, and whether a file .aux.xml beside it does is not asked of a server"
                .into(),
        );
    };
    let path = raster.renamed(aux_xml_path);
    let name = path
        .given()
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let not_read = |reason: String| {
        format!("it holds no CRS, and {name} beside it, which may hold one, is not used: {reason}")
    };
    let source = match sources.open(&Location::local(path.clone())) {
        Ok(source) => source,
        // No file can have the name when it is too long.
        Err(Error::File { error, .. })
            if matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::InvalidFilename
            ) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(not_read(e.to_string())),
    };
    let text = source.read(0..MOST).map_err(|e| not_read(e.to_string()))?;
    let whole = source.length().is_some_and(|n| n <= MOST);
    aux_xml_crs(&text, whole).map_err(not_read)
}

/// The CRS in the text of a file `.aux.xml`: the WKT in the element `SRS` of its
/// element `PAMDataset`. `None` when it has none, as one with nothing but the
/// statistics of GDAL, or is of another kind. `whole` says whether `text` is the
/// whole file, or its start.
///
/// # Errors
///
/// Why the file is not read: it is damaged, the CRS does not end in its start,
/// or is no WKT that can be parsed.
pub fn aux_xml_crs(text: &[u8], whole: bool) -> Result<Option<Crs>, String> {
    let Some(wkt) = srs(text, whole)? else {
        return Ok(None);
    };
    let wkt = wkt.trim_ascii();
    if wkt.is_empty() {
        return Ok(None);
    }
    parse_wkt(wkt).map_err(|e| e.to_string())?;
    Ok(Some(Crs::from_wkt(wkt)))
}

/// The text of the element `SRS`.
fn srs(text: &[u8], whole: bool) -> Result<Option<Vec<u8>>, String> {
    let ends = || {
        if whole {
            "it ends within an element".to_string()
        } else {
            format!("no CRS is in its first {} bytes", text.len())
        }
    };
    let find = |from: usize, what: &[u8]| {
        let mut windows = text[from..].windows(what.len());
        windows.position(|w| w == what).map(|n| from + n)
    };
    // The elements that are open, and where the next text starts.
    let (mut open, mut at) = (0usize, 0);
    loop {
        let Some(start) = text[at..].iter().position(|&b| b == b'<') else {
            // Text without an element is of another kind.
            return if open == 0 { Ok(None) } else { Err(ends()) };
        };
        let start = at + start;
        let tag = &text[start..];
        let skipped: Option<&[u8]> = if tag.starts_with(b"<!--") {
            Some(b"-->")
        } else if tag.starts_with(b"<![CDATA[") {
            Some(b"]]>")
        } else if tag.starts_with(b"<?") {
            Some(b"?>")
        } else {
            None
        };
        if let Some(end) = skipped {
            at = find(start, end).ok_or_else(ends)? + end.len();
            continue;
        }
        let end = start + end_of_tag(tag).ok_or_else(ends)?;
        at = end + 1;
        if tag.starts_with(b"</") {
            open = open.saturating_sub(1);
            if open == 0 {
                return Ok(None);
            }
            continue;
        }
        let inside = &text[start + 1..end];
        let name = inside
            .split(|b| b.is_ascii_whitespace() || *b == b'/')
            .next()
            .unwrap_or_default();
        if open == 0 && name != b"PAMDataset" {
            return Ok(None);
        }
        if inside.ends_with(b"/") {
            if open == 0 {
                return Ok(None);
            }
            continue;
        }
        if open == 1 && name == b"SRS" {
            let end = find(at, b"<").ok_or_else(ends)?;
            if !text[end..].starts_with(b"</") {
                return Err("its CRS is no text".into());
            }
            return unescaped(&text[at..end]).map(Some);
        }
        open += 1;
    }
}

/// The place of the `>` that ends a tag, which one in quotes does not.
fn end_of_tag(tag: &[u8]) -> Option<usize> {
    let mut quote = None;
    tag.iter().position(|&b| {
        match quote {
            Some(q) if q == b => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None => return b == b'>',
        }
        false
    })
}

/// The text of an element without its references.
fn unescaped(text: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.iter().position(|&b| b == b'&') {
        out.extend_from_slice(&rest[..at]);
        rest = &rest[at + 1..];
        // The longest is that of a character by its number.
        let end = rest.iter().take(12).position(|&b| b == b';');
        let name = end.and_then(|end| std::str::from_utf8(&rest[..end]).ok());
        let number = |digits: &str| match digits.strip_prefix('x') {
            Some(digits) => u32::from_str_radix(digits, 16).ok(),
            None => digits.parse().ok(),
        };
        let c = name.and_then(|name| match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => name
                .strip_prefix('#')
                .and_then(number)
                .and_then(char::from_u32),
        });
        let (Some(end), Some(c)) = (end, c) else {
            return Err("its CRS has a '&' that stands for nothing".into());
        };
        out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        rest = &rest[end + 1..];
    }
    out.extend_from_slice(rest);
    Ok(out)
}
