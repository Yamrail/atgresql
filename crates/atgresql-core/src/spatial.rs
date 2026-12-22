//! Pure-Rust (#![no_std], #![forbid(unsafe_code)]) ISO WKB / PostGIS EWKB / WKT parser,
//! encoder, and deterministic 2D BBox extractor.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

use crate::trip::*;

pub const MAX_GEOM_NESTING_DEPTH: usize = 8;

const EWKB_Z: u32 = 0x8000_0000;
const EWKB_M: u32 = 0x4000_0000;
const EWKB_SRID: u32 = 0x2000_0000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BBox2D {
    pub xmin: f64,
    pub ymin: f64,
    pub xmax: f64,
    pub ymax: f64,
}

impl BBox2D {
    pub fn from_point(x: f64, y: f64) -> Self {
        Self {
            xmin: x,
            ymin: y,
            xmax: x,
            ymax: y,
        }
    }

    pub fn extend(&mut self, x: f64, y: f64) {
        if x < self.xmin {
            self.xmin = x;
        }
        if y < self.ymin {
            self.ymin = y;
        }
        if x > self.xmax {
            self.xmax = x;
        }
        if y > self.ymax {
            self.ymax = y;
        }
    }

    pub fn union(&mut self, other: BBox2D) {
        self.extend(other.xmin, other.ymin);
        self.extend(other.xmax, other.ymax);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Geom {
    Point(Option<(f64, f64)>),
    LineString(Vec<(f64, f64)>),
    Polygon(Vec<Vec<(f64, f64)>>),
    MultiPoint(Vec<(f64, f64)>),
    MultiLineString(Vec<Vec<(f64, f64)>>),
    MultiPolygon(Vec<Vec<Vec<(f64, f64)>>>),
    GeometryCollection(Vec<Geom>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParsedGeometry {
    pub srid: Option<i32>,
    pub has_z: bool,
    pub has_m: bool,
    pub geom: Geom,
}

impl ParsedGeometry {
    pub fn is_empty(&self) -> bool {
        geom_is_empty(&self.geom)
    }

    pub fn extract_bbox(&self) -> Result<Option<BBox2D>, TripError> {
        geom_bbox(&self.geom)
    }
}

fn geom_is_empty(g: &Geom) -> bool {
    match g {
        Geom::Point(p) => p.is_none(),
        Geom::LineString(v) => v.is_empty(),
        Geom::Polygon(rings) => rings.is_empty() || rings[0].is_empty(),
        Geom::MultiPoint(v) => v.is_empty(),
        Geom::MultiLineString(v) => v.is_empty() || v.iter().all(|l| l.is_empty()),
        Geom::MultiPolygon(v) => v.is_empty() || v.iter().all(|p| p.is_empty()),
        Geom::GeometryCollection(v) => v.is_empty() || v.iter().all(geom_is_empty),
    }
}

fn geom_bbox(g: &Geom) -> Result<Option<BBox2D>, TripError> {
    let mut acc: Option<BBox2D> = None;
    let mut add = |x: f64, y: f64| -> Result<(), TripError> {
        if !(x.is_finite() && y.is_finite()) {
            return Err(TripError::new(
                TRIP_NON_FINITE_COORD,
                "non-finite coordinate in geometry",
            ));
        }
        match acc.as_mut() {
            Some(b) => b.extend(x, y),
            None => acc = Some(BBox2D::from_point(x, y)),
        }
        Ok(())
    };
    match g {
        Geom::Point(Some((x, y))) => add(*x, *y)?,
        Geom::Point(None) => {}
        Geom::LineString(pts) | Geom::MultiPoint(pts) => {
            for &(x, y) in pts {
                add(x, y)?;
            }
        }
        Geom::Polygon(rings) | Geom::MultiLineString(rings) => {
            for r in rings {
                for &(x, y) in r {
                    add(x, y)?;
                }
            }
        }
        Geom::MultiPolygon(polys) => {
            for poly in polys {
                for r in poly {
                    for &(x, y) in r {
                        add(x, y)?;
                    }
                }
            }
        }
        Geom::GeometryCollection(items) => {
            for item in items {
                if let Some(b) = geom_bbox(item)? {
                    match acc.as_mut() {
                        Some(a) => a.union(b),
                        None => acc = Some(b),
                    }
                }
            }
        }
    }
    Ok(acc)
}

// ---------------------------------------------------------------------------
// ISO WKB / PostGIS EWKB Parser & Encoder
// ---------------------------------------------------------------------------
struct WkbCursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> WkbCursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    fn read_u8(&mut self) -> Result<u8, TripError> {
        if self.pos >= self.buf.len() {
            return Err(TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "truncated WKB u8"));
        }
        let v = self.buf[self.pos];
        self.pos += 1;
        Ok(v)
    }
    fn read_u32(&mut self, le: bool) -> Result<u32, TripError> {
        if self.pos + 4 > self.buf.len() {
            return Err(TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "truncated WKB u32"));
        }
        let b = [
            self.buf[self.pos],
            self.buf[self.pos + 1],
            self.buf[self.pos + 2],
            self.buf[self.pos + 3],
        ];
        self.pos += 4;
        Ok(if le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    }
    fn read_f64(&mut self, le: bool) -> Result<f64, TripError> {
        if self.pos + 8 > self.buf.len() {
            return Err(TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "truncated WKB f64"));
        }
        let b = [
            self.buf[self.pos],
            self.buf[self.pos + 1],
            self.buf[self.pos + 2],
            self.buf[self.pos + 3],
            self.buf[self.pos + 4],
            self.buf[self.pos + 5],
            self.buf[self.pos + 6],
            self.buf[self.pos + 7],
        ];
        self.pos += 8;
        Ok(if le {
            f64::from_le_bytes(b)
        } else {
            f64::from_be_bytes(b)
        })
    }
    fn read_coord(&mut self, le: bool, dims: usize) -> Result<(f64, f64), TripError> {
        let x = self.read_f64(le)?;
        let y = self.read_f64(le)?;
        for _ in 2..dims {
            let _ = self.read_f64(le)?;
        }
        Ok((x, y))
    }
}

pub fn parse_ewkb(bytes: &[u8]) -> Result<ParsedGeometry, TripError> {
    let mut cur = WkbCursor::new(bytes);
    let parsed = parse_ewkb_inner(&mut cur, 0)?;
    if cur.pos != cur.buf.len() {
        return Err(TripError::new(
            TRIP_MALFORMED_WKB_OR_WKT,
            "trailing bytes in WKB/EWKB",
        ));
    }
    Ok(parsed)
}

fn parse_ewkb_inner(cur: &mut WkbCursor<'_>, depth: usize) -> Result<ParsedGeometry, TripError> {
    if depth > MAX_GEOM_NESTING_DEPTH {
        return Err(TripError::new(
            TRIP_MALFORMED_WKB_OR_WKT,
            "geometry nesting depth > 8",
        ));
    }
    let bo = cur.read_u8()?;
    let le = match bo {
        1 => true,
        0 => false,
        _ => return Err(TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "invalid WKB byte order")),
    };
    let raw_type = cur.read_u32(le)?;
    let has_ewkb_z = (raw_type & EWKB_Z) != 0;
    let has_ewkb_m = (raw_type & EWKB_M) != 0;
    let has_srid = (raw_type & EWKB_SRID) != 0;
    let masked = raw_type & 0x0FFF_FFFF;
    let iso_dim = masked / 1000;
    let base_type = masked % 1000;
    let has_z = has_ewkb_z || iso_dim == 1 || iso_dim == 3;
    let has_m = has_ewkb_m || iso_dim == 2 || iso_dim == 3;
    let dims = 2 + (has_z as usize) + (has_m as usize);

    let srid = if has_srid {
        Some(cur.read_u32(le)? as i32)
    } else {
        None
    };

    let geom = match base_type {
        1 => {
            let (x, y) = cur.read_coord(le, dims)?;
            if x.is_nan() && y.is_nan() {
                Geom::Point(None)
            } else {
                Geom::Point(Some((x, y)))
            }
        }
        2 => {
            let n = cur.read_u32(le)? as usize;
            if n > (cur.buf.len() - cur.pos) / (dims * 8) {
                return Err(TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "forged point count"));
            }
            let mut pts = Vec::with_capacity(n);
            for _ in 0..n {
                pts.push(cur.read_coord(le, dims)?);
            }
            Geom::LineString(pts)
        }
        3 => {
            let n_rings = cur.read_u32(le)? as usize;
            if n_rings > (cur.buf.len() - cur.pos) / 4 {
                return Err(TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "forged ring count"));
            }
            let mut rings = Vec::with_capacity(n_rings);
            for _ in 0..n_rings {
                let n = cur.read_u32(le)? as usize;
                if n > (cur.buf.len() - cur.pos) / (dims * 8) {
                    return Err(TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "forged ring points"));
                }
                let mut r = Vec::with_capacity(n);
                for _ in 0..n {
                    r.push(cur.read_coord(le, dims)?);
                }
                rings.push(r);
            }
            Geom::Polygon(rings)
        }
        4 => {
            let n = cur.read_u32(le)? as usize;
            if n > (cur.buf.len() - cur.pos) / 5 {
                return Err(TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "forged multipoint count"));
            }
            let mut pts = Vec::with_capacity(n);
            for _ in 0..n {
                let sub = parse_ewkb_inner(cur, depth + 1)?;
                if let Geom::Point(Some(p)) = sub.geom {
                    pts.push(p);
                }
            }
            Geom::MultiPoint(pts)
        }
        5 => {
            let n = cur.read_u32(le)? as usize;
            if n > (cur.buf.len() - cur.pos) / 5 {
                return Err(TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "forged multilinestring count"));
            }
            let mut lines = Vec::with_capacity(n);
            for _ in 0..n {
                let sub = parse_ewkb_inner(cur, depth + 1)?;
                if let Geom::LineString(l) = sub.geom {
                    lines.push(l);
                }
            }
            Geom::MultiLineString(lines)
        }
        6 => {
            let n = cur.read_u32(le)? as usize;
            if n > (cur.buf.len() - cur.pos) / 5 {
                return Err(TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "forged multipolygon count"));
            }
            let mut polys = Vec::with_capacity(n);
            for _ in 0..n {
                let sub = parse_ewkb_inner(cur, depth + 1)?;
                if let Geom::Polygon(p) = sub.geom {
                    polys.push(p);
                }
            }
            Geom::MultiPolygon(polys)
        }
        7 => {
            let n = cur.read_u32(le)? as usize;
            if n > (cur.buf.len() - cur.pos) / 5 {
                return Err(TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "forged collection count"));
            }
            let mut items = Vec::with_capacity(n);
            for _ in 0..n {
                let sub = parse_ewkb_inner(cur, depth + 1)?;
                items.push(sub.geom);
            }
            Geom::GeometryCollection(items)
        }
        _ => {
            return Err(TripError::new(
                TRIP_UNSUPPORTED_GEOM_TYPE,
                "unsupported WKB geometry type (curves/TIN rejected)",
            ));
        }
    };

    Ok(ParsedGeometry {
        srid,
        has_z,
        has_m,
        geom,
    })
}

/// Encode 2D EWKB (little-endian) for Point / LineString / Polygon.
pub fn encode_ewkb(pg: &ParsedGeometry) -> Result<Vec<u8>, TripError> {
    let mut out = Vec::new();
    encode_ewkb_geom(&pg.geom, pg.srid, &mut out)?;
    Ok(out)
}

fn encode_ewkb_geom(g: &Geom, srid: Option<i32>, out: &mut Vec<u8>) -> Result<(), TripError> {
    out.push(1u8); // NDR little-endian
    let srid_bit = if srid.is_some() { EWKB_SRID } else { 0 };
    let write_srid = |out: &mut Vec<u8>| {
        if let Some(s) = srid {
            out.extend_from_slice(&s.to_le_bytes());
        }
    };
    match g {
        Geom::Point(p) => {
            out.extend_from_slice(&(1u32 | srid_bit).to_le_bytes());
            write_srid(out);
            let (x, y) = p.unwrap_or((f64::NAN, f64::NAN));
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
        }
        Geom::LineString(pts) => {
            out.extend_from_slice(&(2u32 | srid_bit).to_le_bytes());
            write_srid(out);
            out.extend_from_slice(&(pts.len() as u32).to_le_bytes());
            for &(x, y) in pts {
                out.extend_from_slice(&x.to_le_bytes());
                out.extend_from_slice(&y.to_le_bytes());
            }
        }
        Geom::Polygon(rings) => {
            out.extend_from_slice(&(3u32 | srid_bit).to_le_bytes());
            write_srid(out);
            out.extend_from_slice(&(rings.len() as u32).to_le_bytes());
            for r in rings {
                out.extend_from_slice(&(r.len() as u32).to_le_bytes());
                for &(x, y) in r {
                    out.extend_from_slice(&x.to_le_bytes());
                    out.extend_from_slice(&y.to_le_bytes());
                }
            }
        }
        _ => {
            return Err(TripError::new(
                TRIP_UNSUPPORTED_GEOM_TYPE,
                "EWKB encoder supports Point/LineString/Polygon",
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Minimal EWKT / WKT Parser & Formatter (POINT, LINESTRING, POLYGON, EMPTY)
// ---------------------------------------------------------------------------
pub fn parse_ewkt(input: &str) -> Result<ParsedGeometry, TripError> {
    let mut s = input.trim();
    let mut srid = None;
    if let Some(rest) = s.strip_prefix("SRID=").or_else(|| s.strip_prefix("srid=")) {
        let semi = rest
            .find(';')
            .ok_or_else(|| TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "missing ';' after SRID"))?;
        let sid: i32 = rest[..semi]
            .trim()
            .parse()
            .map_err(|_| TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "invalid SRID integer"))?;
        srid = Some(sid);
        s = rest[semi + 1..].trim();
    }
    let upper = s.to_ascii_uppercase();
    if upper.starts_with("POINT") {
        let rest = s[5..].trim();
        if rest.eq_ignore_ascii_case("EMPTY") {
            return Ok(ParsedGeometry {
                srid,
                has_z: false,
                has_m: false,
                geom: Geom::Point(None),
            });
        }
        let inner = strip_parens(rest)?;
        let pt = parse_coord_pair(inner)?;
        Ok(ParsedGeometry {
            srid,
            has_z: false,
            has_m: false,
            geom: Geom::Point(Some(pt)),
        })
    } else if upper.starts_with("LINESTRING") {
        let rest = s[10..].trim();
        if rest.eq_ignore_ascii_case("EMPTY") {
            return Ok(ParsedGeometry {
                srid,
                has_z: false,
                has_m: false,
                geom: Geom::LineString(Vec::new()),
            });
        }
        let inner = strip_parens(rest)?;
        let pts = parse_coord_list(inner)?;
        Ok(ParsedGeometry {
            srid,
            has_z: false,
            has_m: false,
            geom: Geom::LineString(pts),
        })
    } else if upper.starts_with("POLYGON") {
        let rest = s[7..].trim();
        if rest.eq_ignore_ascii_case("EMPTY") {
            return Ok(ParsedGeometry {
                srid,
                has_z: false,
                has_m: false,
                geom: Geom::Polygon(Vec::new()),
            });
        }
        let outer = strip_parens(rest)?;
        let mut rings = Vec::new();
        for part in split_top_level_parens(outer)? {
            let inner = strip_parens(part)?;
            rings.push(parse_coord_list(inner)?);
        }
        Ok(ParsedGeometry {
            srid,
            has_z: false,
            has_m: false,
            geom: Geom::Polygon(rings),
        })
    } else {
        Err(TripError::new(
            TRIP_UNSUPPORTED_GEOM_TYPE,
            "unsupported WKT geometry type",
        ))
    }
}

pub fn format_ewkt(pg: &ParsedGeometry) -> String {
    let mut out = String::new();
    if let Some(s) = pg.srid {
        let _ = write!(out, "SRID={};", s);
    }
    match &pg.geom {
        Geom::Point(None) => out.push_str("POINT EMPTY"),
        Geom::Point(Some((x, y))) => {
            let _ = write!(out, "POINT({} {})", x, y);
        }
        Geom::LineString(pts) if pts.is_empty() => out.push_str("LINESTRING EMPTY"),
        Geom::LineString(pts) => {
            out.push_str("LINESTRING(");
            for (i, (x, y)) in pts.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                let _ = write!(out, "{} {}", x, y);
            }
            out.push(')');
        }
        Geom::Polygon(rings) if rings.is_empty() => out.push_str("POLYGON EMPTY"),
        Geom::Polygon(rings) => {
            out.push_str("POLYGON(");
            for (ri, r) in rings.iter().enumerate() {
                if ri > 0 {
                    out.push_str(", ");
                }
                out.push('(');
                for (i, (x, y)) in r.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    let _ = write!(out, "{} {}", x, y);
                }
                out.push(')');
            }
            out.push(')');
        }
        _ => out.push_str("GEOMETRYCOLLECTION EMPTY"),
    }
    out
}

fn strip_parens(s: &str) -> Result<&str, TripError> {
    let t = s.trim();
    if t.starts_with('(') && t.ends_with(')') {
        Ok(&t[1..t.len() - 1])
    } else {
        Err(TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "expected parentheses in WKT"))
    }
}

fn parse_coord_pair(s: &str) -> Result<(f64, f64), TripError> {
    let mut it = s.split_whitespace();
    let x: f64 = it
        .next()
        .ok_or_else(|| TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "missing x coord"))?
        .parse()
        .map_err(|_| TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "invalid x float"))?;
    let y: f64 = it
        .next()
        .ok_or_else(|| TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "missing y coord"))?
        .parse()
        .map_err(|_| TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "invalid y float"))?;
    Ok((x, y))
}

fn parse_coord_list(s: &str) -> Result<Vec<(f64, f64)>, TripError> {
    let mut pts = Vec::new();
    for tok in s.split(',') {
        pts.push(parse_coord_pair(tok.trim())?);
    }
    Ok(pts)
}

fn split_top_level_parens(s: &str) -> Result<Vec<&str>, TripError> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return Err(TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "unbalanced parens"));
                }
            }
            ',' if depth == 0 => {
                parts.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err(TripError::new(TRIP_MALFORMED_WKB_OR_WKT, "unclosed parens"));
    }
    parts.push(s[start..].trim());
    Ok(parts)
}
