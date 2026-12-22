//! Text outputs shared by the command line and the HTTP server: GeoJSON
//! geometries, encoded polylines, matrices as JSON. Positions are written
//! longitude first, as GeoJSON does, with 7 decimals: the precision of the
//! graph's coordinates.

use std::io::{self, Write};

use routefr_core::CostMatrix;

use crate::coord::Coord;
use crate::isochrone::Isochrone;
use crate::snap::Snapped;

/// The digits of 0 to 99, two by two.
const PAIRS: [[u8; 2]; 100] = {
    let mut pairs = [[0; 2]; 100];
    let mut i = 0;
    while i < 100 {
        pairs[i] = [b'0' + (i / 10) as u8, b'0' + (i % 10) as u8];
        i += 1;
    }
    pairs
};

/// Appends `v` in decimal: what `{v}` writes, without the formatting
/// machinery, which took most of the time of large answers.
fn push_u32(out: &mut Vec<u8>, mut v: u32) {
    let mut digits = [0; 10];
    let mut at = digits.len();
    while v >= 100 {
        at -= 2;
        digits[at..at + 2].copy_from_slice(&PAIRS[(v % 100) as usize]);
        v /= 100;
    }
    let [tens, ones] = PAIRS[v as usize];
    at -= 1;
    digits[at] = ones;
    if v >= 10 {
        at -= 1;
        digits[at] = tens;
    }
    out.extend_from_slice(&digits[at..]);
}

/// Appends a number of 1e-7 degrees in degrees, with 7 decimals.
fn push_degrees(out: &mut Vec<u8>, e7: i32) {
    const ONE: u32 = 10_000_000;
    if e7 < 0 {
        out.push(b'-');
    }
    let v = e7.unsigned_abs();
    push_u32(out, v / ONE);
    // A leading 1 keeps the zeros after the point; the point replaces it.
    let at = out.len();
    push_u32(out, ONE + v % ONE);
    out[at] = b'.';
}

/// Appends `[lon,lat]`.
fn push_position(out: &mut Vec<u8>, c: &Coord) {
    out.push(b'[');
    push_degrees(out, c.lon_e7);
    out.push(b',');
    push_degrees(out, c.lat_e7);
    out.push(b']');
}

/// Appends positions separated by commas.
fn push_positions<'a>(out: &mut Vec<u8>, points: impl Iterator<Item = &'a Coord>) {
    for (i, p) in points.enumerate() {
        if i > 0 {
            out.push(b',');
        }
        push_position(out, p);
    }
}

fn text(ascii: Vec<u8>) -> String {
    String::from_utf8(ascii).expect("only ASCII is written")
}

/// `[lon,lat]`.
pub fn position(c: &Coord) -> String {
    let mut out = Vec::with_capacity(28);
    push_position(&mut out, c);
    text(out)
}

/// A GeoJSON `LineString` geometry.
pub fn line_string(points: &[Coord]) -> String {
    let mut out = Vec::with_capacity(48 + 26 * points.len());
    out.extend_from_slice(br#"{"type":"LineString","coordinates":["#);
    push_positions(&mut out, points.iter());
    out.extend_from_slice(b"]}");
    text(out)
}

/// A point given and where it was snapped:
/// `{"location":[lon,lat],"snapped":[lon,lat],"distance_m":d}`.
pub fn snapped_point(given: &Coord, snapped: &Snapped) -> String {
    format!(
        r#"{{"location":{},"snapped":{},"distance_m":{:.1}}}"#,
        position(given),
        position(&snapped.coord),
        snapped.distance_m
    )
}

/// The matrix as JSON: the points given and where they were snapped, then
/// times and distances row by row, `null` where unreachable.
pub fn write_matrix_json(
    w: &mut impl Write,
    m: &CostMatrix,
    source_points: &[Coord],
    sources: &[Snapped],
    target_points: &[Coord],
    targets: &[Snapped],
) -> io::Result<()> {
    let points = |w: &mut dyn Write, given: &[Coord], snapped: &[Snapped]| -> io::Result<()> {
        write!(w, "[")?;
        for (i, (c, s)) in given.iter().zip(snapped).enumerate() {
            let sep = if i == 0 { "" } else { "," };
            write!(w, "{sep}{}", snapped_point(c, s))?;
        }
        write!(w, "]")?;
        Ok(())
    };
    // Rows go through a buffer, written out as it fills.
    let rows = |w: &mut dyn Write, values: &mut dyn Iterator<Item = u32>| -> io::Result<()> {
        const FULL: usize = 1 << 16;
        let mut out = Vec::with_capacity(FULL + 16 * m.cols());
        out.push(b'[');
        for i in 0..m.rows() {
            out.extend_from_slice(if i == 0 { b"[" } else { b",[" });
            for (j, v) in values.take(m.cols()).enumerate() {
                if j > 0 {
                    out.push(b',');
                }
                if v == u32::MAX {
                    out.extend_from_slice(b"null");
                } else {
                    push_u32(&mut out, v);
                }
            }
            out.push(b']');
            if out.len() >= FULL {
                w.write_all(&out)?;
                out.clear();
            }
        }
        out.push(b']');
        w.write_all(&out)
    };
    write!(w, r#"{{"sources":"#)?;
    points(w, source_points, sources)?;
    write!(w, r#","targets":"#)?;
    points(w, target_points, targets)?;
    write!(w, r#","durations_ms":"#)?;
    rows(w, &mut m.times_ms())?;
    write!(w, r#","distances_m":"#)?;
    rows(w, &mut m.distances_m())?;
    writeln!(w, "}}")?;
    Ok(())
}

/// Encoded polyline (Google's algorithm) with 6 decimals, latitude first.
pub fn polyline6(points: &[Coord]) -> String {
    let mut out = String::new();
    let mut push = |mut v: i64| {
        v = if v < 0 { !(v << 1) } else { v << 1 };
        while v >= 0x20 {
            out.push(char::from((0x20 | (v & 0x1f)) as u8 + 63));
            v >>= 5;
        }
        out.push(char::from(v as u8 + 63));
    };
    let (mut lat, mut lon) = (0i64, 0i64);
    for p in points {
        // 1e-7 to 1e-6 degree with the same floating-point steps as OSRM
        // (degrees, times 1e6, rounded half away from zero), so that equal
        // OSM nodes give equal points.
        let round = |x: i32| (f64::from(x) / 1e7 * 1e6).round() as i64;
        let (la, lo) = (round(p.lat_e7), round(p.lon_e7));
        push(la - lat);
        push(lo - lon);
        (lat, lon) = (la, lo);
    }
    out
}

/// The isochrones as a GeoJSON `FeatureCollection`: a `MultiPolygon` per
/// limit, largest first, then the snapped point.
pub fn isochrone_geojson(source: &Snapped, isochrones: &[Isochrone]) -> String {
    let points: usize = isochrones
        .iter()
        .flat_map(|iso| &iso.polygons)
        .map(|(outer, holes)| outer.len() + holes.iter().map(|h| h.len() + 1).sum::<usize>())
        .sum();
    let mut out = Vec::with_capacity(1024 + 28 * points);
    out.extend_from_slice(br#"{"type":"FeatureCollection","features":["#);
    for iso in isochrones.iter().rev() {
        let properties = format!(
            r#"{{"type":"Feature","properties":{{"time_s":{},"minutes":{}}},"geometry":{{"type":"MultiPolygon","coordinates":["#,
            iso.limit_ms / 1000,
            iso.limit_ms as f64 / 60_000.0,
        );
        out.extend_from_slice(properties.as_bytes());
        for (i, (outer, holes)) in iso.polygons.iter().enumerate() {
            out.extend_from_slice(if i > 0 { b",[" } else { b"[" });
            for (k, ring) in std::iter::once(outer).chain(holes).enumerate() {
                out.extend_from_slice(if k > 0 { b",[" } else { b"[" });
                // GeoJSON rings are closed.
                push_positions(&mut out, ring.iter().chain(ring.first()));
                out.push(b']');
            }
            out.push(b']');
        }
        out.extend_from_slice(b"]}},");
    }
    let point = format!(
        r#"{{"type":"Feature","properties":{{"snapped_distance_m":{:.1}}},"geometry":{{"type":"Point","coordinates":{}}}}}]}}"#,
        source.distance_m,
        position(&source.coord)
    );
    out.extend_from_slice(point.as_bytes());
    text(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_written_as_the_standard_library_does() {
        let mut values = vec![
            0, 1, 9, 10, 11, 99, 100, 101, 9_999_999, 10_000_000, 10_000_001,
        ];
        values.extend([
            1_799_999_999,
            1_800_000_000,
            i32::MAX as u32,
            u32::MAX - 1,
            u32::MAX,
        ]);
        // Powers of ten and their neighbors, then values spread over all.
        for p in 0..10 {
            values.extend([10u32.pow(p) - 1, 10u32.pow(p), 10u32.pow(p) + 1]);
        }
        values.extend((0..200_000u32).map(|i| i.wrapping_mul(2_654_435_761)));
        for v in values {
            let mut out = Vec::new();
            push_u32(&mut out, v);
            assert_eq!(text(out), v.to_string());
            for e7 in [v as i32, (v as i32).wrapping_neg()] {
                let mut out = Vec::new();
                push_degrees(&mut out, e7);
                assert_eq!(text(out), format!("{:.7}", f64::from(e7) / 1e7), "{e7}");
            }
        }
    }
}
