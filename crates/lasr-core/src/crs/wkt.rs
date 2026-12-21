//! A tolerant reader of WKT strings, WKT 1 (OGC 01-009, with GDAL's and
//! ESRI's variants) and WKT 2 (ISO 19162:2015 and 2019), and the extraction
//! of DM-36. No CRS database is used: only what the text says.
//!
//! The reader builds a tree of keywords and their children. Either bracket
//! style is accepted, `[ ]` or `( )`, as long as a node closes with the
//! bracket it opened with; a quote inside quoted text is written twice, as
//! WKT 2 says; keywords are compared without regard to case; whitespace may
//! surround every token. Trailing NULs and whitespace are ignored. ESRI's
//! compound CRS, two roots separated by a comma, reads as a compound CRS of
//! the two.
//!
//! Only an EPSG code is a code (DM-36, D27): `AUTHORITY["ESRI","102100"]`
//! gives none, where lasR, through GDAL, reports 102100 (V62). A code must be
//! a whole number from 1; a unit factor a finite number above 0.

use std::borrow::Cow;

use super::{CrsInfo, CrsKind, LinearUnit, epsg};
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

/// What DM-36 extracts from a WKT string. A compound CRS whose root carries
/// a code of the EPSG table and whose parts carry none (GDAL writes EPSG:7415
/// so in WKT 2) takes the codes of its parts from the table's WKT of that
/// code (decision D29): each part without a code takes the code of the same
/// part there.
pub(crate) fn info(text: &[u8]) -> Result<CrsInfo, Error> {
    let mut info = summarize(&parse(text)?);
    if info.kind == Some(CrsKind::Compound)
        && (info.horizontal.is_none() || info.vertical.is_none())
        && let Some(table) = info.code.and_then(epsg::wkt_of)
    {
        // The compound entries of the table carry the codes of their parts,
        // so its WKT needs no such filling (tested over the whole table).
        let table = parse(table.as_bytes()).ok().map(|root| summarize(&root));
        if let Some(table) = table.filter(|t| t.kind == Some(CrsKind::Compound)) {
            info.horizontal = info.horizontal.or(table.horizontal);
            info.vertical = info.vertical.or(table.vertical);
        }
    }
    Ok(info)
}

/// Parses a WKT string into its root node. ESRI writes a compound CRS as two
/// roots separated by a comma, `PROJCS[...],VERTCS[...]`, which GDAL reads
/// as a compound CRS: such a pair is returned as a `COMPD_CS` node of the
/// two, without name or code.
pub(crate) fn parse(text: &[u8]) -> Result<Node<'_>, Error> {
    let mut parser = Parser { text, at: 0 };
    parser.skip_space();
    let mut root = parser.node(0)?;
    parser.skip_space();
    if parser.peek() == Some(b',') {
        parser.at += 1;
        parser.skip_space();
        let second = parser.node(0)?;
        root = Node {
            keyword: b"COMPD_CS",
            children: vec![Child::Node(root), Child::Node(second)],
        };
        parser.skip_space();
    }
    while parser.peek() == Some(0) {
        parser.at += 1;
        parser.skip_space();
    }
    if parser.at < text.len() {
        return Err(parser.error("text after the end of the CRS"));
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
    fn is(&self, keywords: &[&str]) -> bool {
        keywords
            .iter()
            .any(|k| self.keyword.eq_ignore_ascii_case(k.as_bytes()))
    }

    fn nodes(&self) -> impl Iterator<Item = &Node<'_>> {
        self.children.iter().filter_map(|c| match c {
            Child::Node(n) => Some(n),
            _ => None,
        })
    }

    fn child_node(&self, keywords: &[&str]) -> Option<&Node<'_>> {
        self.nodes().find(|n| n.is(keywords))
    }

    /// The text or value of the child at `index`.
    fn scalar(&self, index: usize) -> Option<&[u8]> {
        match self.children.get(index)? {
            Child::Text(t) => Some(t),
            Child::Value(v) => Some(v),
            Child::Node(_) => None,
        }
    }

    /// The EPSG code of the node, from its first child
    /// `AUTHORITY["EPSG","code"]` of WKT 1 or `ID["EPSG",code]` of WKT 2,
    /// when the code is a whole number from 1. Another authority gives no
    /// code.
    fn epsg(&self) -> Option<u32> {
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
    fn linear_unit(&self) -> Option<LinearUnit> {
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
fn kind(node: &Node<'_>) -> Option<CrsKind> {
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
            }
        }
        Some(CrsKind::Vertical) => CrsInfo {
            code,
            kind: Some(CrsKind::Vertical),
            vertical: code,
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
        assert_eq!(
            err("PROJCS[\"a\"] x"),
            (12, "text after the end of the CRS")
        );
        assert_eq!(err("1PROJCS[\"a\"]"), (0, "a keyword was expected"));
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

    #[test]
    fn esri_writes_a_compound_crs_as_two_roots() {
        let text = b"PROJCS[\"p\",UNIT[\"Meter\",1.0]] , VERTCS[\"v\",UNIT[\"Meter\",1.0]]\0";
        let i = info(text).unwrap();
        assert_eq!(i.kind, Some(CrsKind::Compound));
        assert_eq!(i.horizontal_kind, Some(CrsKind::Projected));
        assert_eq!((i.code, i.horizontal, i.vertical), (None, None, None));
        assert_eq!(i.linear_unit.unwrap().name, "Meter");
        // The codes of the parts, when they have them.
        let text = b"PROJCS[\"p\",AUTHORITY[\"EPSG\",\"26917\"]],VERTCS[\"v\",AUTHORITY[\"EPSG\",\"5703\"]]";
        let i = info(text).unwrap();
        assert_eq!(
            (i.code, i.horizontal, i.vertical),
            (None, Some(26917), Some(5703))
        );
        // Two roots only, and a comma must be followed by one.
        assert_eq!(
            err("PROJCS[\"a\"],VERTCS[\"b\"],VERTCS[\"c\"]").1,
            "text after the end of the CRS"
        );
        assert_eq!(err("PROJCS[\"a\"],").1, "a keyword was expected");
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
        let part = |code: &str| {
            if code.is_empty() {
                String::new()
            } else {
                format!(",ID[\"EPSG\",{code}]")
            }
        };
        let compound = |root: &str, h: &str, v: &str| {
            format!(
                "COMPOUNDCRS[\"c\",PROJCRS[\"p\",LENGTHUNIT[\"metre\",1]{}],\
                 VERTCRS[\"v\"{}]{}]",
                part(h),
                part(v),
                part(root)
            )
        };
        let codes = |text: String| {
            let i = info(text.as_bytes()).unwrap();
            (i.code, i.horizontal, i.horizontal_kind, i.vertical)
        };
        let p = Some(CrsKind::Projected);
        // 7415 is Amersfoort / RD New (28992) + NAP height (5709).
        assert_eq!(
            codes(compound("7415", "", "")),
            (Some(7415), Some(28992), p, Some(5709))
        );
        // A part with a code keeps it; only the other is taken.
        assert_eq!(
            codes(compound("7415", "1", "")),
            (Some(7415), Some(1), p, Some(5709))
        );
        assert_eq!(
            codes(compound("7415", "", "2")),
            (Some(7415), Some(28992), p, Some(2))
        );
        // A root code the table lacks, or whose entry is not compound: no
        // part codes.
        assert_eq!(
            codes(compound("999999", "", "")),
            (Some(999_999), None, p, None)
        );
        assert_eq!(
            codes(compound("26917", "", "")),
            (Some(26917), None, p, None)
        );
        // No root code: nothing to look up.
        assert_eq!(codes(compound("", "", "")), (None, None, p, None));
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
