//! Geographic coordinates and distances.

/// WGS84 semi-major axis, in meters.
const WGS84_A_M: f64 = 6_378_137.0;
/// WGS84 flattening.
const WGS84_F: f64 = 1.0 / 298.257_223_563;

/// A WGS84 coordinate in fixed point (1e-7 degree), the precision used by
/// OSM itself. Fixed point keeps coordinates exact and compact (8 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Coord {
    /// Latitude, in 10⁻⁷ degrees.
    pub lat_e7: i32,
    /// Longitude, in 10⁻⁷ degrees.
    pub lon_e7: i32,
}

impl Coord {
    /// Rounds degrees to the nearest 1e-7 degree.
    pub fn from_degrees(lat: f64, lon: f64) -> Self {
        Self {
            lat_e7: (lat * 1e7).round() as i32,
            lon_e7: (lon * 1e7).round() as i32,
        }
    }

    /// Latitude, in degrees.
    pub fn lat(self) -> f64 {
        f64::from(self.lat_e7) * 1e-7
    }

    /// Longitude, in degrees.
    pub fn lon(self) -> f64 {
        f64::from(self.lon_e7) * 1e-7
    }

    /// Distance in meters on the WGS84 ellipsoid, using the local flat-earth
    /// approximation at the mean latitude (the "cheap ruler", as OSRM does).
    ///
    /// Exact to the centimeter for road segments and within 0.02 % up to a
    /// few hundred kilometers in France, where a spherical haversine is off
    /// by up to 0.3 % (east-west distances are underestimated).
    pub fn distance_m(self, other: Coord) -> f64 {
        let (kx, ky) = meters_per_degree((self.lat() + other.lat()) / 2.0);
        let dx = (other.lon() - self.lon()) * kx;
        let dy = (other.lat() - self.lat()) * ky;
        dx.hypot(dy)
    }
}

/// Meters per degree of longitude (prime vertical) and of latitude
/// (meridian) at latitude `lat`, on the WGS84 ellipsoid.
fn meters_per_degree(lat: f64) -> (f64, f64) {
    let e2 = WGS84_F * (2.0 - WGS84_F);
    let m_per_degree = WGS84_A_M.to_radians();
    let cos_lat = lat.to_radians().cos();
    let w2 = 1.0 / (1.0 - e2 * (1.0 - cos_lat * cos_lat));
    let w = w2.sqrt();
    (
        m_per_degree * w * cos_lat,
        m_per_degree * w * w2 * (1.0 - e2),
    )
}

/// A flat map around a point: meters east (`x`) and north (`y`) of it,
/// with the scale of [`Coord::distance_m`] at its latitude. Distances on
/// it are within 1 % of those on the ground up to about 50 km north or
/// south of the point, in France; good enough to draw areas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalPlane {
    origin: Coord,
    kx: f64,
    ky: f64,
}

impl LocalPlane {
    /// A plane tangent at `origin`.
    pub fn new(origin: Coord) -> Self {
        let (kx, ky) = meters_per_degree(origin.lat());
        Self { origin, kx, ky }
    }

    /// Position of `c` on the plane, in meters east and north of the origin.
    pub fn to_xy(&self, c: Coord) -> (f64, f64) {
        (
            (c.lon() - self.origin.lon()) * self.kx,
            (c.lat() - self.origin.lat()) * self.ky,
        )
    }

    /// The coordinate of a point of the plane.
    pub fn to_coord(&self, (x, y): (f64, f64)) -> Coord {
        Coord::from_degrees(
            self.origin.lat() + y / self.ky,
            self.origin.lon() + x / self.kx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn degrees_round_trip() {
        let c = Coord::from_degrees(43.738_347_1, 7.424_615_8);
        assert_eq!(c.lat_e7, 437_383_471);
        assert_eq!(c.lon_e7, 74_246_158);
        assert!((c.lat() - 43.738_347_1).abs() < 1e-9);
    }

    #[test]
    fn known_distances() {
        // Reference values: geodesics on the WGS84 ellipsoid (Vincenty).
        let close = |a: Coord, b: Coord, expected_m: f64, tolerance: f64| {
            let d = a.distance_m(b);
            assert!(
                (d / expected_m - 1.0).abs() < tolerance,
                "{a:?} -> {b:?}: {d} m, expected {expected_m} m"
            );
            assert!((d - b.distance_m(a)).abs() < 1e-6);
        };
        let a = Coord::from_degrees(43.0, 7.0);
        assert_eq!(a.distance_m(a), 0.0);
        // One degree of latitude at 43.5 N.
        close(a, Coord::from_degrees(44.0, 7.0), 111_102.486, 1e-7);
        // A short east-west street in Nice: 80.609 m.
        let nice = Coord::from_degrees(43.7, 7.0);
        close(nice, Coord::from_degrees(43.7, 7.001), 80.609, 1e-5);
        close(nice, Coord::from_degrees(43.7, 7.1), 8_060.922, 1e-7);
        // Paris (Notre-Dame) to Lyon (Bellecour): 391.924 km.
        let paris = Coord::from_degrees(48.853, 2.3499);
        let lyon = Coord::from_degrees(45.7578, 4.8320);
        close(paris, lyon, 391_923.778, 2e-4);
    }
}
