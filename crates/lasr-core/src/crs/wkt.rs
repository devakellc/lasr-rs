//! A tolerant reader of WKT strings, WKT 1 (OGC 01-009, with GDAL's and
//! ESRI's variants) and WKT 2 (ISO 19162:2015 and 2019), and the extraction
//! of DM-36. No CRS database is used: only what the text says.
//!
//! The reader builds a tree of keywords and their children. Either bracket
//! style is accepted, `[ ]` or `( )`, as long as a node closes with the
//! bracket it opened with; a quote inside quoted text is written twice, as
//! WKT 2 says; keywords are compared without regard to case; whitespace may
//! surround every token. As GDAL 3.8.4 reads a WKT, and lasR reads every WKT
//! through GDAL, whatever follows the first complete root is ignored, but
//! for ESRI's compound CRS, a `PROJCS` or `GEOGCS` root, a comma and a
//! `VERTCS` root, which reads as a compound CRS of the two ([`parse`]).
//!
//! Only an EPSG code is a code (DM-36, D27): `AUTHORITY["ESRI","102100"]`
//! gives none, where lasR, through GDAL, reports 102100 (V62). A code must be
//! a whole number from 1; a unit factor a finite number above 0.

use std::borrow::Cow;

use super::{CrsInfo, CrsKind, LinearUnit, MAX_PARSED_WKT, epsg};
use crate::Error;

/// Nesting deeper than this is refused, so that a hostile string cannot
/// exhaust the stack. Real CRS nest fewer than 10 levels.
const MAX_DEPTH: usize = 64;

/// A keyword and its children: `KEYWORD[child, child, ...]`.
#[derive(Debug)]
pub(crate) struct Node<'a> {
    keyword: &'a [u8],
    children: Vec<Child<'a>>,
}

/// A child of a node.
#[derive(Debug)]
enum Child<'a> {
    Node(Node<'a>),
    /// Quoted text, without its quotes, with doubled quotes made single.
    Text(Cow<'a, [u8]>),
    /// Anything else: a number, or an enumeration value such as `east`.
    Value(&'a [u8]),
}

/// What DM-36 extracts from a WKT string, with the part codes of D29. Every
/// WKT that lasr-rs reads is parsed here, and one longer than
/// [`MAX_PARSED_WKT`] is refused before anything is made of it (D75).
pub(crate) fn info(text: &[u8]) -> Result<CrsInfo, Error> {
    if text.len() > MAX_PARSED_WKT {
        return Err(Error::WktTooLong { length: text.len() });
    }
    let root = parse(text)?;
    let mut info = summarize(&root);
    if let Some((horizontal, vertical)) = table_parts(&root, &info) {
        info.horizontal = Some(horizontal);
        info.vertical = Some(vertical);
    }
    Ok(info)
}

/// The name of the root of a WKT string ([`Crs::name`](super::Crs::name)).
pub(crate) fn name(text: &[u8]) -> Option<String> {
    fn of(node: &Node<'_>) -> Option<String> {
        if node.is(&["BOUNDCRS"]) {
            return of(node.child_node(&["SOURCECRS"])?.nodes().next()?);
        }
        if let Some(Child::Text(name)) = node.children.first() {
            return Some(String::from_utf8_lossy(name).into_owned());
        }
        let parts: Option<Vec<String>> = crs_parts(node).map(of).collect();
        parts.filter(|p| !p.is_empty()).map(|p| p.join(" + "))
    }
    if text.len() > MAX_PARSED_WKT {
        return None;
    }
    of(&parse(text).ok()?).filter(|name| !name.is_empty())
}

/// Decision D29: the codes of the parts of a compound CRS whose root carries
/// a code of the EPSG table (GDAL writes every compound code of the table so
/// in WKT 2, EPSG:7415 for one), taken from the table's WKT of that code,
/// when the WKT has a horizontal and a vertical part, no part carries a code
/// of any authority, and the horizontal part is of the kind of the table's;
/// otherwise none.
fn table_parts(root: &Node<'_>, info: &CrsInfo) -> Option<(u32, u32)> {
    if info.kind != Some(CrsKind::Compound) {
        return None;
    }
    let table = epsg::wkt_of(info.code?)?;
    let parts: Vec<&Node<'_>> = crs_parts(root).collect();
    let kinds: Vec<Option<CrsKind>> = parts.iter().map(|p| summarize(p).kind).collect();
    let has_vertical = kinds.contains(&Some(CrsKind::Vertical));
    if info.horizontal_kind.is_none() || !has_vertical || parts.iter().any(|p| p.carries_id()) {
        return None;
    }
    // The compound entries of the table carry the codes of their parts
    // (tested over the whole table): no filling there.
    let table = summarize(&parse(table.as_bytes()).ok()?);
    if table.kind != Some(CrsKind::Compound) || table.horizontal_kind != info.horizontal_kind {
        return None;
    }
    Some((table.horizontal?, table.vertical?))
}

/// The parts of a compound CRS node: its children that are CRS.
pub(super) fn crs_parts<'n>(node: &'n Node<'_>) -> impl Iterator<Item = &'n Node<'n>> {
    node.nodes()
        .filter(|n| kind(n).is_some() || n.is(&["BOUNDCRS"]))
}

/// Parses a WKT string into its root node, as GDAL 3.8.4 reads it: whatever
/// follows the first complete root is ignored, but for ESRI's form of a
/// compound CRS, a `PROJCS` or `GEOGCS` root, a comma and a `VERTCS` root,
/// which is returned as a `COMPD_CS` node of the two, without name or code
/// (anything after it is ignored too). A `VERT_CS`, `VERTCRS` or any other
/// second root, or a first root of another keyword, leaves the first root
/// alone. A compound root with fewer than two parts is refused, as GDAL
/// refuses it.
pub(crate) fn parse(text: &[u8]) -> Result<Node<'_>, Error> {
    let mut parser = Parser { text, at: 0 };
    parser.skip_space();
    let mut root = parser.node(0)?;
    parser.skip_space();
    if root.is(&["PROJCS", "GEOGCS"]) && parser.peek() == Some(b',') {
        parser.at += 1;
        parser.skip_space();
        if parser.keyword_ahead().eq_ignore_ascii_case(b"VERTCS") {
            let second = parser.node(0)?;
            root = Node {
                keyword: b"COMPD_CS",
                children: vec![Child::Node(root), Child::Node(second)],
            };
        }
    }
    if kind(&root) == Some(CrsKind::Compound) && crs_parts(&root).count() < 2 {
        return Err(Error::Wkt {
            position: 0,
            reason: "a compound CRS with fewer than two parts",
        });
    }
    Ok(root)
}

struct Parser<'a> {
    text: &'a [u8],
    at: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn error(&self, reason: &'static str) -> Error {
        Error::Wkt {
            position: self.at,
            reason,
        }
    }

    /// The keyword at the current position, without consuming it.
    fn keyword_ahead(&self) -> &'a [u8] {
        let rest = &self.text[self.at..];
        let end = rest
            .iter()
            .position(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
            .unwrap_or(rest.len());
        &rest[..end]
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.at += 1;
        }
    }

    /// `KEYWORD [ children ]` or `KEYWORD ( children )`.
    fn node(&mut self, depth: usize) -> Result<Node<'a>, Error> {
        if depth >= MAX_DEPTH {
            return Err(self.error("nested too deeply"));
        }
        if !matches!(self.peek(), Some(b) if b.is_ascii_alphabetic()) {
            return Err(self.error("a keyword was expected"));
        }
        let start = self.at;
        while matches!(self.peek(), Some(b) if b.is_ascii_alphanumeric() || b == b'_') {
            self.at += 1;
        }
        let keyword = &self.text[start..self.at];
        self.skip_space();
        let close = match self.peek() {
            Some(b'[') => b']',
            Some(b'(') => b')',
            _ => return Err(self.error("an opening bracket was expected")),
        };
        self.at += 1;
        let mut children = Vec::new();
        loop {
            self.skip_space();
            children.push(self.child(depth)?);
            self.skip_space();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b) if b == close => {
                    self.at += 1;
                    return Ok(Node { keyword, children });
                }
                Some(b']' | b')') => return Err(self.error("mismatched closing bracket")),
                None => return Err(self.error("unterminated node")),
                Some(_) => return Err(self.error("a comma or a closing bracket was expected")),
            }
        }
    }

    fn child(&mut self, depth: usize) -> Result<Child<'a>, Error> {
        match self.peek() {
            Some(b'"') => self.text_child(),
            Some(b) if b.is_ascii_alphabetic() => {
                // A keyword with children, or a bare value such as `east`.
                let start = self.at;
                while matches!(self.peek(), Some(b) if b.is_ascii_alphanumeric() || b == b'_') {
                    self.at += 1;
                }
                let end = self.at;
                self.skip_space();
                if matches!(self.peek(), Some(b'[' | b'(')) {
                    self.at = start;
                    Ok(Child::Node(self.node(depth + 1)?))
                } else {
                    self.at = end;
                    Ok(Child::Value(&self.text[start..end]))
                }
            }
            _ => {
                let start = self.at;
                while matches!(
                    self.peek(),
                    Some(b) if !matches!(b, b',' | b'[' | b']' | b'(' | b')' | b'"' | b' ' | b'\t' | b'\r' | b'\n')
                ) {
                    self.at += 1;
                }
                if self.at == start {
                    return Err(self.error("a value was expected"));
                }
                Ok(Child::Value(&self.text[start..self.at]))
            }
        }
    }

    /// Quoted text; `""` inside it is one quote.
    fn text_child(&mut self) -> Result<Child<'a>, Error> {
        let open = self.at;
        self.at += 1;
        let start = self.at;
        let mut escaped = false;
        loop {
            match self.peek() {
                None => {
                    self.at = open;
                    return Err(self.error("unterminated quoted text"));
                }
                Some(b'"') if self.text.get(self.at + 1) == Some(&b'"') => {
                    escaped = true;
                    self.at += 2;
                }
                Some(b'"') => break,
                Some(_) => self.at += 1,
            }
        }
        let raw = &self.text[start..self.at];
        self.at += 1;
        let text = if escaped {
            let mut out = Vec::with_capacity(raw.len());
            let mut i = 0;
            while i < raw.len() {
                out.push(raw[i]);
                i += if raw[i] == b'"' { 2 } else { 1 };
            }
            Cow::Owned(out)
        } else {
            Cow::Borrowed(raw)
        };
        Ok(Child::Text(text))
    }
}

impl Node<'_> {
    /// Writes the node as text, without space between its parts.
    pub(super) fn write(&self, to: &mut Vec<u8>) {
        to.extend(self.keyword);
        for (index, child) in self.children.iter().enumerate() {
            to.push(if index == 0 { b'[' } else { b',' });
            match child {
                Child::Node(node) => node.write(to),
                Child::Value(value) => to.extend(*value),
                Child::Text(text) => {
                    to.push(b'"');
                    for &byte in text.iter() {
                        to.extend(std::iter::repeat_n(byte, 1 + usize::from(byte == b'"')));
                    }
                    to.push(b'"');
                }
            }
        }
        if !self.children.is_empty() {
            to.push(b']');
        }
    }

    pub(super) fn is(&self, keywords: &[&str]) -> bool {
        keywords
            .iter()
            .any(|k| self.keyword.eq_ignore_ascii_case(k.as_bytes()))
    }

    pub(super) fn nodes(&self) -> impl Iterator<Item = &Node<'_>> {
        self.children.iter().filter_map(|c| match c {
            Child::Node(n) => Some(n),
            _ => None,
        })
    }

    pub(super) fn child_node(&self, keywords: &[&str]) -> Option<&Node<'_>> {
        self.nodes().find(|n| n.is(keywords))
    }

    /// The text or value of the child at `index`.
    pub(super) fn scalar(&self, index: usize) -> Option<&[u8]> {
        match self.children.get(index)? {
            Child::Text(t) => Some(t),
            Child::Value(v) => Some(v),
            Child::Node(_) => None,
        }
    }

    /// Whether the node, or the source CRS of a `BOUNDCRS`, carries a code
    /// of any authority (`AUTHORITY` or `ID`).
    fn carries_id(&self) -> bool {
        if self.is(&["BOUNDCRS"]) {
            return self
                .child_node(&["SOURCECRS"])
                .and_then(|source| source.nodes().next())
                .is_some_and(Node::carries_id);
        }
        self.nodes().any(|n| n.is(&["AUTHORITY", "ID"]))
    }

    /// The EPSG code of the node, from its first child
    /// `AUTHORITY["EPSG","code"]` of WKT 1 or `ID["EPSG",code]` of WKT 2,
    /// when the code is a whole number from 1. Another authority gives no
    /// code.
    pub(super) fn epsg(&self) -> Option<u32> {
        self.nodes()
            .filter(|n| n.is(&["AUTHORITY", "ID"]))
            .find(|n| n.scalar(0).is_some_and(|a| a.eq_ignore_ascii_case(b"EPSG")))
            .and_then(|n| n.scalar(1))
            .and_then(|code| std::str::from_utf8(code).ok()?.trim().parse().ok())
            .filter(|&code: &u32| code >= 1)
    }

    /// The linear unit of a CRS node: its `UNIT` or `LENGTHUNIT` child, else
    /// the unit of its first axis that has one (WKT 2 puts units there). A
    /// factor that is not a finite number above 0 gives no unit.
    pub(super) fn linear_unit(&self) -> Option<LinearUnit> {
        const UNITS: &[&str] = &["UNIT", "LENGTHUNIT"];
        let unit = self.child_node(UNITS).or_else(|| {
            self.nodes()
                .filter(|n| n.is(&["AXIS"]))
                .find_map(|axis| axis.child_node(UNITS))
        })?;
        let name = String::from_utf8_lossy(unit.scalar(0)?).into_owned();
        let factor: f64 = std::str::from_utf8(unit.scalar(1)?)
            .ok()?
            .trim()
            .parse()
            .ok()?;
        (factor.is_finite() && factor > 0.0).then_some(LinearUnit { name, factor })
    }
}

/// The kind of a CRS node, or `None` for a node that is not a CRS.
/// `BOUNDCRS` is handled apart.
pub(super) fn kind(node: &Node<'_>) -> Option<CrsKind> {
    if node.is(&["PROJCS", "PROJCRS", "PROJECTEDCRS"]) {
        Some(CrsKind::Projected)
    } else if node.is(&["GEOGCS", "GEOGCRS", "GEOGRAPHICCRS"]) {
        Some(CrsKind::Geographic)
    } else if node.is(&["GEOCCS"]) {
        Some(CrsKind::Geocentric)
    } else if node.is(&["GEODCRS", "GEODETICCRS"]) {
        // WKT 2 writes a geographic CRS of 2015 and a geocentric CRS this
        // way; the coordinate system tells them apart.
        let cs = node.child_node(&["CS"]).and_then(|cs| cs.scalar(0));
        Some(match cs {
            Some(t) if t.eq_ignore_ascii_case(b"Cartesian") => CrsKind::Geocentric,
            Some(t) if t.eq_ignore_ascii_case(b"ellipsoidal") => CrsKind::Geographic,
            _ => CrsKind::Other,
        })
    } else if node.is(&["VERT_CS", "VERTCS", "VERTCRS", "VERTICALCRS"]) {
        Some(CrsKind::Vertical)
    } else if node.is(&["COMPD_CS", "COMPOUNDCRS"]) {
        Some(CrsKind::Compound)
    } else if node.is(&[
        "LOCAL_CS",
        "FITTED_CS",
        "ENGCRS",
        "ENGINEERINGCRS",
        "PARAMETRICCRS",
        "TIMECRS",
        "IMAGECRS",
        "DERIVEDPROJCRS",
    ]) {
        Some(CrsKind::Other)
    } else {
        None
    }
}

/// DM-36 for a parsed CRS.
fn summarize(node: &Node<'_>) -> CrsInfo {
    if node.is(&["BOUNDCRS"]) {
        // A BOUNDCRS takes the code and the kind of its source CRS.
        return node
            .child_node(&["SOURCECRS"])
            .and_then(|source| source.nodes().next())
            .map(summarize)
            .unwrap_or_default();
    }
    let code = node.epsg();
    match kind(node) {
        Some(CrsKind::Compound) => {
            let parts: Vec<CrsInfo> = node
                .nodes()
                .filter(|n| kind(n).is_some() || n.is(&["BOUNDCRS"]))
                .map(summarize)
                .collect();
            let horizontal = parts
                .iter()
                .find(|p| p.kind.is_some_and(|k| k != CrsKind::Vertical));
            let vertical = parts.iter().find(|p| p.kind == Some(CrsKind::Vertical));
            CrsInfo {
                code,
                kind: Some(CrsKind::Compound),
                horizontal: horizontal.and_then(|h| h.code),
                horizontal_kind: horizontal.and_then(|h| h.kind),
                vertical: vertical.and_then(|v| v.code),
                linear_unit: horizontal.and_then(|h| h.linear_unit.clone()),
                vertical_unit: vertical.and_then(|v| v.vertical_unit.clone()),
            }
        }
        Some(CrsKind::Vertical) => CrsInfo {
            code,
            kind: Some(CrsKind::Vertical),
            vertical: code,
            vertical_unit: node
                .linear_unit()
                .or_else(|| code.and_then(super::vertical::unit)),
            ..CrsInfo::default()
        },
        Some(k) => CrsInfo {
            code,
            kind: Some(k),
            horizontal: code,
            horizontal_kind: Some(k),
            vertical: None,
            linear_unit: if k == CrsKind::Geographic {
                None
            } else {
                node.linear_unit()
            },
            // Of a CRS of three axes of WKT 2.
            vertical_unit: node
                .nodes()
                .filter(|n| n.is(&["AXIS"]))
                .nth(2)
                .and_then(Node::linear_unit),
        },
        None => CrsInfo {
            code,
            ..CrsInfo::default()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err(text: &str) -> (usize, &'static str) {
        match parse(text.as_bytes()) {
            Err(Error::Wkt { position, reason }) => (position, reason),
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn malformed_strings_are_errors_with_a_position() {
        assert_eq!(err(""), (0, "a keyword was expected"));
        assert_eq!(err("   "), (3, "a keyword was expected"));
        assert_eq!(err("PROJCS"), (6, "an opening bracket was expected"));
        assert_eq!(err("PROJCS[\"a\""), (10, "unterminated node"));
        assert_eq!(err("PROJCS[\"a]"), (7, "unterminated quoted text"));
        assert_eq!(err("PROJCS[\"a\")"), (10, "mismatched closing bracket"));
        assert_eq!(err("PROJCS(\"a\"]"), (10, "mismatched closing bracket"));
        assert_eq!(err("PROJCS[\"a\",]"), (11, "a value was expected"));
        assert_eq!(
            err("PROJCS[\"a\" \"b\"]"),
            (11, "a comma or a closing bracket was expected")
        );
        assert_eq!(err("1PROJCS[\"a\"]"), (0, "a keyword was expected"));
        // GDAL refuses a compound CRS of one part, as in las14_pdrf6.laz.
        assert_eq!(
            err("COMPD_CS[\"c\",PROJCS[\"p\"]],VERT_CS[\"v\"]]"),
            (0, "a compound CRS with fewer than two parts")
        );
        assert_eq!(
            err("COMPOUNDCRS[\"c\",VERTCRS[\"v\"],ID[\"EPSG\",7415]]"),
            (0, "a compound CRS with fewer than two parts")
        );
        let deep = "A[".repeat(MAX_DEPTH + 1) + &"]".repeat(MAX_DEPTH + 1);
        assert_eq!(err(&deep).1, "nested too deeply");
    }

    #[test]
    fn quotes_brackets_space_and_nuls() {
        let text = b" PROJCS [ \"a \"\"b\"\" [c] (d)\" , UNIT ( \"US survey foot\" , \
                     0.304800609601219 ) , AUTHORITY[\"epsg\",\" 2263 \"] ]\0\0\n";
        let root = parse(text).unwrap();
        assert!(root.is(&["projcs"]));
        assert_eq!(root.scalar(0), Some(&b"a \"b\" [c] (d)"[..]));
        assert_eq!(root.epsg(), Some(2263));
        let unit = root.linear_unit().unwrap();
        assert_eq!(unit.name, "US survey foot");
        assert_eq!(unit.factor, 0.304800609601219);
    }

    #[test]
    fn codes_that_are_not_epsg_or_not_numbers_are_ignored() {
        let root =
            parse(b"GEOGCS[\"x\",AUTHORITY[\"ESRI\",\"104000\"],ID[\"EPSG\",\"abc\"]]").unwrap();
        assert_eq!(root.epsg(), None);
        let root =
            parse(b"GEOGCS[\"x\",ID[\"ESRI\",104000],ID[\"EPSG\",4326,URI[\"u\"]]]").unwrap();
        assert_eq!(root.epsg(), Some(4326));
    }

    /// The kind, the code, and the horizontal and vertical codes.
    type Read = (Option<CrsKind>, Option<u32>, Option<u32>, Option<u32>);

    /// What DM-36 extracts from a WKT, or why it cannot.
    fn read(text: &str) -> Result<Read, &'static str> {
        match info(text.as_bytes()) {
            Ok(i) => Ok((i.kind, i.code, i.horizontal, i.vertical)),
            Err(Error::Wkt { reason, .. }) => Err(reason),
            Err(other) => panic!("{other}"),
        }
    }

    #[test]
    fn what_follows_the_first_root_is_read_as_gdal_reads_it() {
        // Each line was read by GDAL 3.8.4 in the reference image, with the
        // projected root P (26917), the vertical root V (OGC VERT_CS, 5703),
        // the ESRI vertical root EV (VERTCS, no code), and G (GEOGCS, 4326).
        let p = "PROJCS[\"p\",AUTHORITY[\"EPSG\",\"26917\"]]";
        let v = "VERT_CS[\"v\",AUTHORITY[\"EPSG\",\"5703\"]]";
        let ev = "VERTCS[\"v\",UNIT[\"Meter\",1.0]]";
        let g = "GEOGCS[\"g\",AUTHORITY[\"EPSG\",\"4326\"]]";
        let gc = "GEOCCS[\"gc\",AUTHORITY[\"EPSG\",\"4978\"]]";
        let p2 = "PROJCRS[\"p\",ID[\"EPSG\",26917]]";
        let projected = Ok((Some(CrsKind::Projected), Some(26917), Some(26917), None));
        let compound = |horizontal| Ok((Some(CrsKind::Compound), None, horizontal, None));
        // The first root, whatever follows it.
        for tail in [" garbage", "]", ",1", ",", ";x", "\0junk"] {
            assert_eq!(read(&format!("{p}{tail}")), projected, "{tail:?}");
        }
        for second in [p, g, v, "VERTCRS[\"v\"]", "x[", &v[..v.len() - 1]] {
            assert_eq!(read(&format!("{p},{second}")), projected, "{second}");
        }
        assert_eq!(read(&format!("{p} x,{ev}")), projected);
        assert_eq!(
            read(&format!("{p2},{ev}")),
            Ok((Some(CrsKind::Projected), Some(26917), Some(26917), None))
        );
        assert_eq!(
            read(&format!("{gc},{ev}")),
            Ok((Some(CrsKind::Geocentric), Some(4978), Some(4978), None))
        );
        assert_eq!(
            read(&format!("{v},{p}")),
            Ok((Some(CrsKind::Vertical), Some(5703), None, Some(5703)))
        );
        // ESRI's compound: PROJCS or GEOGCS, a comma, VERTCS in any case,
        // with whitespace around the comma; what follows is ignored.
        for text in [
            format!("{p},{ev}"),
            format!("{p} ,\n {ev}"),
            format!("{p},{}", ev.to_lowercase()),
            format!("{p},{ev},{ev}"),
            format!("{p},{ev} garbage"),
        ] {
            assert_eq!(read(&text), compound(Some(26917)), "{text}");
        }
        assert_eq!(read(&format!("{g},{ev}")), compound(Some(4326)));
        let i = info(format!("{p},{ev}").as_bytes()).unwrap();
        assert_eq!(i.horizontal_kind, Some(CrsKind::Projected));
        // The VERTCS root must be complete, as GDAL says "missing ]".
        assert_eq!(
            read(&format!("{p},{}", &ev[..ev.len() - 1])),
            Err("unterminated node")
        );
        // The parts' codes, when they have them.
        let ev_code = "VERTCS[\"v\",AUTHORITY[\"EPSG\",\"5703\"]]";
        assert_eq!(
            read(&format!("{p},{ev_code}")),
            Ok((Some(CrsKind::Compound), None, Some(26917), Some(5703)))
        );
    }

    #[test]
    fn codes_that_are_not_whole_numbers_from_1_are_no_codes() {
        let code = |value: &str| {
            let text = format!("GEOGCS[\"x\",AUTHORITY[\"EPSG\",\"{value}\"]]");
            parse(text.as_bytes()).unwrap().epsg()
        };
        assert_eq!(code("4326"), Some(4326));
        assert_eq!(code(" 4326 "), Some(4326));
        assert_eq!(code("1"), Some(1));
        for bad in [
            "0",
            "00",
            "-1",
            "4326.5",
            "4326.0",
            "1e3",
            "",
            "x",
            "4294967296",
        ] {
            assert_eq!(code(bad), None, "{bad}");
        }
        // As a WKT 2 number too.
        let root = parse(b"GEOGCRS[\"x\",ID[\"EPSG\",0]]").unwrap();
        assert_eq!(root.epsg(), None);
    }

    #[test]
    fn unit_factors_that_are_not_finite_and_positive_give_no_unit() {
        let unit = |factor: &str| {
            let text = format!("PROJCS[\"x\",UNIT[\"metre\",{factor}]]");
            parse(text.as_bytes()).unwrap().linear_unit()
        };
        assert_eq!(unit("1").map(|u| u.factor), Some(1.0));
        assert_eq!(unit("1e-300").map(|u| u.factor), Some(1e-300));
        for bad in ["nan", "NaN", "inf", "-inf", "1e400", "0", "-0", "-1", "x"] {
            assert_eq!(unit(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_compound_with_a_root_code_only_takes_its_part_codes_from_the_table() {
        let id = |authority: &str, code: &str| {
            if code.is_empty() {
                String::new()
            } else {
                format!(",ID[\"{authority}\",{code}]")
            }
        };
        let projected =
            |code: &str| format!("PROJCRS[\"p\",LENGTHUNIT[\"metre\",1]{}]", id("EPSG", code));
        let geographic = "GEOGCRS[\"g\",CS[ellipsoidal,2]]".to_string();
        let vertical = |code: &str| format!("VERTCRS[\"v\"{}]", id("EPSG", code));
        let compound = |root: &str, parts: &[String]| {
            format!("COMPOUNDCRS[\"c\",{}{}]", parts.join(","), id("EPSG", root))
        };
        let codes = |text: String| {
            let i = info(text.as_bytes()).unwrap();
            (i.code, i.horizontal, i.horizontal_kind, i.vertical)
        };
        let p = Some(CrsKind::Projected);
        let g = Some(CrsKind::Geographic);
        // 7415 is Amersfoort / RD New (28992) + NAP height (5709): both parts,
        // no code, the horizontal part projected as the table's.
        assert_eq!(
            codes(compound("7415", &[projected(""), vertical("")])),
            (Some(7415), Some(28992), p, Some(5709))
        );
        // 5498 is NAD83 (4269, geographic) + NAVD88 height (5703).
        assert_eq!(
            codes(compound("5498", &[geographic.clone(), vertical("")])),
            (Some(5498), Some(4269), g, Some(5703))
        );
        // Nothing is filled when a part carries a code, of any authority...
        assert_eq!(
            codes(compound("7415", &[projected("1"), vertical("")])),
            (Some(7415), Some(1), p, None)
        );
        assert_eq!(
            codes(compound("7415", &[projected(""), vertical("2")])),
            (Some(7415), None, p, Some(2))
        );
        let esri = format!("PROJCRS[\"p\"{}]", id("ESRI", "102100"));
        assert_eq!(
            codes(compound("7415", &[esri, vertical("")])),
            (Some(7415), None, p, None)
        );
        // ...when the horizontal part is of another kind than the table's...
        assert_eq!(
            codes(compound("5498", &[projected(""), vertical("")])),
            (Some(5498), None, p, None)
        );
        // ...when the WKT lacks a part...
        assert_eq!(
            codes(compound("7415", &[vertical(""), vertical("")])),
            (Some(7415), None, None, None)
        );
        assert_eq!(
            codes(compound("7415", &[projected(""), geographic.clone()])),
            (Some(7415), None, p, None)
        );
        // ...when the table lacks the root code, or its entry is not compound,
        // or there is no root code.
        assert_eq!(
            codes(compound("999999", &[projected(""), vertical("")])),
            (Some(999_999), None, p, None)
        );
        assert_eq!(
            codes(compound("26917", &[projected(""), vertical("")])),
            (Some(26917), None, p, None)
        );
        assert_eq!(
            codes(compound("", &[projected(""), vertical("")])),
            (None, None, p, None)
        );
    }

    /// ST-2: as GDAL names a CRS.
    #[test]
    fn a_crs_has_the_name_of_its_root() {
        let of = |text: &str| name(text.as_bytes());
        let some = |name: &str| Some(name.to_owned());
        assert_eq!(of(r#"PROJCS["a ""b""",GEOGCS["c"]]"#), some(r#"a "b""#));
        let bound = r#"BOUNDCRS[SOURCECRS[PROJCRS["a"]],TARGETCRS[GEOGCRS["b"]]]"#;
        assert_eq!(of(bound), some("a"));
        // ESRI's compound CRS has no name of its own.
        assert_eq!(of(r#"PROJCS["a"],VERTCS["b"]"#), some("a + b"));
        assert_eq!(of(r#"COMPD_CS["c",PROJCS["a"],VERT_CS["b"]]"#), some("c"));
        for none in [
            "",
            "PROJCS",
            r#"PROJCS["a""#,
            r#"PROJCS[""]"#,
            "PROJCS[1]",
            "BOUNDCRS[1]",
        ] {
            assert_eq!(of(none), None, "{none}");
        }
        let long = format!(r#"PROJCS["{}"]"#, "a".repeat(MAX_PARSED_WKT));
        assert_eq!(of(&long), None);
    }

    #[test]
    fn a_root_that_is_not_a_crs_has_no_kind() {
        let i = info(b"SPHEROID[\"GRS 1980\",6378137,298.257222101,AUTHORITY[\"EPSG\",\"7019\"]]")
            .unwrap();
        assert_eq!(i.kind, None);
        assert_eq!(i.code, Some(7019));
        assert_eq!(i.horizontal, None);
    }
}
