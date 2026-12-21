//! EPT for the P0-6 fetcher: `ept.json`, hierarchy files, node cubes and the
//! selection of the tiles that touch a rectangle (IO-37 to IO-42), and the
//! LAS header of a tile.
//!
//! Throwaway code: it handles `laszip` tiles with a JSON hierarchy and
//! refuses the rest.

use std::fmt;
use std::io::Cursor;

use laz::{LasZipDecompressor, LazVlr};
use serde_json::Value;

/// What the fetcher uses of `ept.json`.
#[derive(Clone, Debug)]
pub struct EptInfo {
    /// The cube of the root node: min X, Y, Z, max X, Y, Z.
    pub bounds: [f64; 6],
    /// `boundsConforming` when present.
    pub bounds_conforming: Option<[f64; 6]>,
    pub points: u64,
    pub span: u64,
}

fn six(v: &Value, name: &str) -> Result<[f64; 6], String> {
    let a = v
        .as_array()
        .filter(|a| a.len() == 6)
        .ok_or_else(|| format!("ept.json: {name} is not an array of 6 numbers"))?;
    let mut out = [0.0; 6];
    for (o, x) in out.iter_mut().zip(a) {
        *o = x
            .as_f64()
            .ok_or_else(|| format!("ept.json: {name} holds a value that is not a number"))?;
    }
    Ok(out)
}

impl EptInfo {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let v: Value = serde_json::from_slice(bytes).map_err(|e| format!("ept.json: {e}"))?;
        let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("");
        if text("dataType") != "laszip" {
            return Err(format!(
                "ept.json: dataType {:?} is not handled",
                text("dataType")
            ));
        }
        if text("hierarchyType") != "json" {
            return Err(format!(
                "ept.json: hierarchyType {:?} is not handled",
                text("hierarchyType")
            ));
        }
        let bounds = six(v.get("bounds").unwrap_or(&Value::Null), "bounds")?;
        let bounds_conforming = match v.get("boundsConforming") {
            Some(b) => Some(six(b, "boundsConforming")?),
            None => None,
        };
        Ok(Self {
            bounds,
            bounds_conforming,
            points: v.get("points").and_then(Value::as_u64).unwrap_or(0),
            span: v.get("span").and_then(Value::as_u64).unwrap_or(0),
        })
    }

    /// The cube of a node: `bounds` cut in 2^depth along each axis.
    pub fn cube(&self, key: &Key) -> [f64; 6] {
        let b = &self.bounds;
        let n = (1u64 << key.d) as f64;
        let side = [(b[3] - b[0]) / n, (b[4] - b[1]) / n, (b[5] - b[2]) / n];
        let at = [key.x as f64, key.y as f64, key.z as f64];
        [
            b[0] + side[0] * at[0],
            b[1] + side[1] * at[1],
            b[2] + side[2] * at[2],
            b[0] + side[0] * (at[0] + 1.0),
            b[1] + side[1] * (at[1] + 1.0),
            b[2] + side[2] * (at[2] + 1.0),
        ]
    }
}

/// A node key `D-X-Y-Z`. Ordered by depth, then X, Y, Z.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key {
    pub d: u32,
    pub x: u64,
    pub y: u64,
    pub z: u64,
}

impl Key {
    pub const ROOT: Key = Key {
        d: 0,
        x: 0,
        y: 0,
        z: 0,
    };

    pub fn parse(s: &str) -> Option<Self> {
        let mut it = s.split('-');
        let d = it.next()?.parse().ok()?;
        let x = it.next()?.parse().ok()?;
        let y = it.next()?.parse().ok()?;
        let z = it.next()?.parse().ok()?;
        // Depths above 31 do not occur in practice; the bound keeps the
        // shifts below exact.
        if it.next().is_some() || d > 31 {
            return None;
        }
        let n = 1u64 << d;
        (x < n && y < n && z < n).then_some(Self { d, x, y, z })
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}-{}-{}", self.d, self.x, self.y, self.z)
    }
}

/// A rectangle in X and Y: min X, min Y, max X, max Y.
#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub min: [f64; 2],
    pub max: [f64; 2],
}

impl Rect {
    pub fn parse(s: &str) -> Result<Self, String> {
        let v: Vec<f64> = s
            .split(',')
            .map(|x| x.trim().parse::<f64>())
            .collect::<Result<_, _>>()
            .map_err(|e| format!("rectangle {s:?}: {e}"))?;
        if v.len() != 4 || v[0] > v[2] || v[1] > v[3] {
            return Err(format!("rectangle {s:?}: give xmin,ymin,xmax,ymax"));
        }
        Ok(Self {
            min: [v[0], v[1]],
            max: [v[2], v[3]],
        })
    }

    /// Whether a cube touches the rectangle in X and Y, edges included (the
    /// closed test of IO-34 and IO-40).
    pub fn touches(&self, cube: &[f64; 6]) -> bool {
        cube[0] <= self.max[0]
            && cube[3] >= self.min[0]
            && cube[1] <= self.max[1]
            && cube[4] >= self.min[1]
    }

    /// The `nx` by `ny` parts of the rectangle, row by row from the south
    /// west: the chunks of a split query.
    pub fn split(&self, nx: usize, ny: usize) -> Vec<Rect> {
        let dx = (self.max[0] - self.min[0]) / nx as f64;
        let dy = (self.max[1] - self.min[1]) / ny as f64;
        let mut out = Vec::with_capacity(nx * ny);
        for j in 0..ny {
            for i in 0..nx {
                let x0 = self.min[0] + dx * i as f64;
                let y0 = self.min[1] + dy * j as f64;
                let x1 = if i + 1 == nx { self.max[0] } else { x0 + dx };
                let y1 = if j + 1 == ny { self.max[1] } else { y0 + dy };
                out.push(Rect {
                    min: [x0, y0],
                    max: [x1, y1],
                });
            }
        }
        out
    }
}

/// What one hierarchy file holds for a query: the tiles with points whose
/// cube touches the rectangle, the files that −1 points to and that the
/// query reaches, and counts of what was skipped.
#[derive(Debug, Default)]
pub struct HierarchyPage {
    pub keys: usize,
    pub tiles: Vec<(Key, u64)>,
    pub links: Vec<Key>,
    pub zero: usize,
    pub outside: usize,
}

/// Reads one hierarchy file. Every key is a node, whether or not its parent
/// is listed (IO-39): nothing is assumed about the tree.
pub fn read_hierarchy(info: &EptInfo, rect: &Rect, bytes: &[u8]) -> Result<HierarchyPage, String> {
    let v: Value = serde_json::from_slice(bytes).map_err(|e| format!("hierarchy: {e}"))?;
    let map = v
        .as_object()
        .ok_or_else(|| "hierarchy: not a JSON object".to_string())?;
    let mut page = HierarchyPage {
        keys: map.len(),
        ..HierarchyPage::default()
    };
    for (k, count) in map {
        let key = Key::parse(k).ok_or_else(|| format!("hierarchy: bad key {k:?}"))?;
        let count = count
            .as_i64()
            .ok_or_else(|| format!("hierarchy: count of {k} is not an integer"))?;
        if !rect.touches(&info.cube(&key)) {
            page.outside += 1;
            continue;
        }
        match count {
            -1 => page.links.push(key),
            0 => page.zero += 1,
            n if n > 0 => page.tiles.push((key, n as u64)),
            n => return Err(format!("hierarchy: count {n} of {k}")),
        }
    }
    Ok(page)
}

/// The LAS header of a tile: what decoding needs.
#[derive(Clone, Debug)]
pub struct TileHeader {
    pub version: (u8, u8),
    pub point_format: u8,
    pub record_len: usize,
    pub points: u64,
    pub scale: [f64; 3],
    pub offset: [f64; 3],
    pub point_data: usize,
    pub vlr: Option<LazVlr>,
}

fn le<const N: usize>(b: &[u8], o: usize) -> Result<[u8; N], String> {
    b.get(o..o + N)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| format!("LAS header: truncated at byte {o}"))
}

impl TileHeader {
    pub fn parse(b: &[u8]) -> Result<Self, String> {
        if b.len() < 227 || &b[0..4] != b"LASF" {
            return Err("not a LAS file".into());
        }
        let u16_at = |o| le::<2>(b, o).map(u16::from_le_bytes);
        let u32_at = |o| le::<4>(b, o).map(u32::from_le_bytes);
        let f64_at = |o| le::<8>(b, o).map(f64::from_le_bytes);
        let version = (b[24], b[25]);
        let header_size = usize::from(u16_at(94)?);
        let point_data = u32_at(96)? as usize;
        let vlr_count = u32_at(100)? as usize;
        let point_format = b[104] & 0x3f;
        let record_len = usize::from(u16_at(105)?);
        let mut points = u64::from(u32_at(107)?);
        if version.1 >= 4 && points == 0 {
            points = le::<8>(b, 247).map(u64::from_le_bytes)?;
        }
        let scale = [f64_at(131)?, f64_at(139)?, f64_at(147)?];
        let offset = [f64_at(155)?, f64_at(163)?, f64_at(171)?];
        let mut vlr = None;
        let mut pos = header_size;
        for _ in 0..vlr_count {
            let user_id = b
                .get(pos + 2..pos + 18)
                .ok_or("LAS header: truncated record")?;
            let record_id = u16_at(pos + 18)?;
            let length = usize::from(u16_at(pos + 20)?);
            let body = b
                .get(pos + 54..pos + 54 + length)
                .ok_or("LAS header: truncated record")?;
            if user_id.starts_with(LazVlr::USER_ID.as_bytes()) && record_id == LazVlr::RECORD_ID {
                vlr = Some(LazVlr::from_buffer(body).map_err(|e| e.to_string())?);
            }
            pos += 54 + length;
        }
        Ok(Self {
            version,
            point_format,
            record_len,
            points,
            scale,
            offset,
            point_data,
            vlr,
        })
    }
}

/// Points of a decoded tile inside a rectangle, edges included, and how many
/// of those lie on an edge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Inside {
    pub decoded: u64,
    pub inside: u64,
    /// Inside and on the west or south edge.
    pub on_min_edge: u64,
    /// Inside and on the east or north edge.
    pub on_max_edge: u64,
}

impl std::ops::AddAssign for Inside {
    fn add_assign(&mut self, o: Self) {
        self.decoded += o.decoded;
        self.inside += o.inside;
        self.on_min_edge += o.on_min_edge;
        self.on_max_edge += o.on_max_edge;
    }
}

/// Decodes every point of a LAZ tile held in memory and counts those inside
/// the rectangle. Coordinates are computed as LASlib and PDAL compute them,
/// `scale × stored + offset` in `f64`.
pub fn decode_and_count(
    bytes: &[u8],
    rect: &Rect,
    scratch: &mut Vec<u8>,
) -> Result<Inside, String> {
    let h = TileHeader::parse(bytes)?;
    let vlr = h.vlr.clone().ok_or("tile without LASzip record")?;
    if vlr.items_size() as usize != h.record_len {
        return Err("LASzip items do not match the record length".into());
    }
    let n = usize::try_from(h.points).map_err(|e| e.to_string())?;
    scratch.clear();
    scratch.resize(n * h.record_len, 0);
    let mut source = Cursor::new(bytes);
    source.set_position(h.point_data as u64);
    let mut d = LasZipDecompressor::new(source, vlr).map_err(|e| e.to_string())?;
    d.decompress_many(scratch).map_err(|e| e.to_string())?;
    let mut out = Inside {
        decoded: n as u64,
        ..Inside::default()
    };
    for r in scratch.chunks_exact(h.record_len) {
        let sx = i32::from_le_bytes([r[0], r[1], r[2], r[3]]);
        let sy = i32::from_le_bytes([r[4], r[5], r[6], r[7]]);
        let x = h.scale[0] * f64::from(sx) + h.offset[0];
        let y = h.scale[1] * f64::from(sy) + h.offset[1];
        if x >= rect.min[0] && x <= rect.max[0] && y >= rect.min[1] && y <= rect.max[1] {
            out.inside += 1;
            out.on_min_edge += u64::from(x == rect.min[0] || y == rect.min[1]);
            out.on_max_edge += u64::from(x == rect.max[0] || y == rect.max[1]);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> EptInfo {
        EptInfo {
            bounds: [0.0, 0.0, 0.0, 8.0, 8.0, 8.0],
            bounds_conforming: None,
            points: 0,
            span: 128,
        }
    }

    #[test]
    fn keys_and_cubes() {
        let k = Key::parse("2-3-1-0").unwrap();
        assert_eq!(k.to_string(), "2-3-1-0");
        assert_eq!(info().cube(&k), [6.0, 2.0, 0.0, 8.0, 4.0, 2.0]);
        assert!(Key::parse("2-4-0-0").is_none());
        assert!(Key::parse("1-0-0").is_none());
        assert!(Key::parse("1-0-0-0-0").is_none());
        assert!(Key::parse("32-0-0-0").is_none());
        let deep = Key::parse("31-2147483647-0-0").unwrap();
        assert_eq!(info().cube(&deep)[3], 8.0);
        let mut v = [Key::parse("1-1-0-0").unwrap(), Key::ROOT, k];
        v.sort();
        assert_eq!(v[0], Key::ROOT);
        assert_eq!(v[2], k);
    }

    #[test]
    fn closed_test_and_split() {
        let r = Rect::parse("2,2,4,4").unwrap();
        // A cube that only shares the edge x = 4 touches.
        assert!(r.touches(&[4.0, 0.0, 0.0, 6.0, 2.0, 1.0]));
        assert!(!r.touches(&[4.5, 0.0, 0.0, 6.0, 8.0, 1.0]));
        let parts = r.split(2, 2);
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[0].min, [2.0, 2.0]);
        assert_eq!(parts[3].max, [4.0, 4.0]);
        assert_eq!(parts[1].min, [3.0, 2.0]);
    }

    #[test]
    fn hierarchy_without_root_or_parents() {
        // No root, a node whose parent is absent, a link, a zero and a node
        // outside the rectangle.
        let json = br#"{"2-0-0-0": 10, "1-1-1-0": -1, "2-1-1-0": 0, "2-3-3-0": 5}"#;
        let r = Rect::parse("0,0,5,5").unwrap();
        let page = read_hierarchy(&info(), &r, json).unwrap();
        assert_eq!(page.keys, 4);
        assert_eq!(page.tiles, vec![(Key::parse("2-0-0-0").unwrap(), 10)]);
        assert_eq!(page.links, vec![Key::parse("1-1-1-0").unwrap()]);
        assert_eq!(page.zero, 1);
        assert_eq!(page.outside, 1);
        assert!(read_hierarchy(&info(), &r, br#"{"0-0-0-0": -2}"#).is_err());
        assert!(read_hierarchy(&info(), &r, br#"{"x": 1}"#).is_err());
    }
}
