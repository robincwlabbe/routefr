//! Text outputs shared by the command line and the HTTP server: GeoJSON
//! geometries, encoded polylines, matrices as JSON. Positions are written
//! longitude first, as GeoJSON does, with 7 decimals: the precision of the
//! graph's coordinates.

use std::fmt::Write as _;
use std::io::{self, Write};

use routefr_core::CostMatrix;

use crate::coord::Coord;
use crate::isochrone::Isochrone;
use crate::snap::Snapped;

/// `[lon,lat]`.
pub fn position(c: &Coord) -> String {
    format!("[{:.7},{:.7}]", c.lon(), c.lat())
}

/// A GeoJSON `LineString` geometry.
pub fn line_string(points: &[Coord]) -> String {
    let mut s = String::from(r#"{"type":"LineString","coordinates":["#);
    for (i, p) in points.iter().enumerate() {
        let sep = if i == 0 { "" } else { "," };
        write!(s, "{sep}[{:.7},{:.7}]", p.lon(), p.lat()).expect("writing to a String");
    }
    s.push_str("]}");
    s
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
    let rows = |w: &mut dyn Write, values: &mut dyn Iterator<Item = u32>| -> io::Result<()> {
        write!(w, "[")?;
        for i in 0..m.rows() {
            write!(w, "{}[", if i == 0 { "" } else { "," })?;
            for j in 0..m.cols() {
                let sep = if j == 0 { "" } else { "," };
                match values.next() {
                    Some(u32::MAX) | None => write!(w, "{sep}null")?,
                    Some(v) => write!(w, "{sep}{v}")?,
                }
            }
            write!(w, "]")?;
        }
        write!(w, "]")?;
        Ok(())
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
    let ring = |r: &[Coord]| {
        // GeoJSON rings are closed.
        let points: Vec<String> = r.iter().chain(r.first()).map(position).collect();
        format!("[{}]", points.join(","))
    };
    let mut features = Vec::new();
    for iso in isochrones.iter().rev() {
        let polygons: Vec<String> = iso
            .polygons
            .iter()
            .map(|(outer, holes)| {
                let rings: Vec<String> = std::iter::once(outer)
                    .chain(holes)
                    .map(|r| ring(r))
                    .collect();
                format!("[{}]", rings.join(","))
            })
            .collect();
        features.push(format!(
            "{{\"type\":\"Feature\",\"properties\":{{\"time_s\":{},\"minutes\":{}}},\
             \"geometry\":{{\"type\":\"MultiPolygon\",\"coordinates\":[{}]}}}}",
            iso.limit_ms / 1000,
            iso.limit_ms as f64 / 60_000.0,
            polygons.join(",")
        ));
    }
    features.push(format!(
        "{{\"type\":\"Feature\",\"properties\":{{\"snapped_distance_m\":{:.1}}},\
         \"geometry\":{{\"type\":\"Point\",\"coordinates\":{}}}}}",
        source.distance_m,
        position(&source.coord)
    ));
    format!(
        "{{\"type\":\"FeatureCollection\",\"features\":[{}]}}",
        features.join(",")
    )
}
