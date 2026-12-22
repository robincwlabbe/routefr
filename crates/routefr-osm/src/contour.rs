//! Polygons around the vertices of a grid whose value is at most a level:
//! marching squares.
//!
//! The grid holds a value at each vertex (a time, for isochrones), in a
//! plane with `x` to the right and `y` up. Every cell between four vertices
//! gets the pieces of boundary that separate its *inside* corners (value at
//! most the level) from the others. A boundary crosses a cell edge between
//! an inside and an outside vertex, at the interpolated level when both
//! values are finite, halfway otherwise, never on a vertex: every inside
//! vertex is strictly inside the polygons, every outside vertex strictly
//! outside. Two inside corners facing each other across a cell (a saddle)
//! are joined. Vertices beyond the grid are outside, so boundaries close.
//!
//! Pieces are oriented with the inside on their left and chained into
//! rings through the cell edges they cross: outer rings turn
//! counterclockwise, holes clockwise, and each hole goes to the smallest
//! outer ring around it.

use std::collections::HashMap;

/// Values at the vertices of a regular grid: `nx` by `ny` vertices, `cell`
/// apart, vertex `(i, j)` at `origin + (i, j) * cell` with value
/// `values[j * nx + i]`. Infinite values are never inside.
#[derive(Debug, Clone, PartialEq)]
pub struct Grid {
    /// Vertices along x.
    pub nx: usize,
    /// Vertices along y.
    pub ny: usize,
    /// Position of vertex `(0, 0)`.
    pub origin: (f64, f64),
    /// Distance between two vertices.
    pub cell: f64,
    /// Values at the vertices, row by row.
    pub values: Vec<f64>,
}

/// A polygon: its outer ring (counterclockwise) and its holes (clockwise).
/// Rings are not closed: the last point joins the first.
#[derive(Debug, Clone, PartialEq)]
pub struct Polygon {
    /// Outer ring, counterclockwise.
    pub outer: Vec<(f64, f64)>,
    /// Holes, clockwise.
    pub holes: Vec<Vec<(f64, f64)>>,
}

impl Polygon {
    /// Whether `p` is inside the outer ring and in none of the holes.
    pub fn contains(&self, p: (f64, f64)) -> bool {
        ring_contains(&self.outer, p) && !self.holes.iter().any(|h| ring_contains(h, p))
    }
}

impl Grid {
    /// Position of vertex `(i, j)`.
    pub fn position(&self, i: usize, j: usize) -> (f64, f64) {
        (
            self.origin.0 + i as f64 * self.cell,
            self.origin.1 + j as f64 * self.cell,
        )
    }

    /// Value at vertex `(i, j)`, infinite beyond the grid.
    fn value(&self, i: i64, j: i64) -> f64 {
        if i < 0 || j < 0 || i >= self.nx as i64 || j >= self.ny as i64 {
            f64::INFINITY
        } else {
            self.values[j as usize * self.nx + i as usize]
        }
    }
}

/// Which edge of the grid a boundary point lies on: the edge from vertex
/// `(i, j)` to `(i + 1, j)` (horizontal) or to `(i, j + 1)` (vertical).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct EdgeKey {
    i: i64,
    j: i64,
    vertical: bool,
}

/// Polygons enclosing the vertices of `grid` whose value is at most
/// `level`.
pub fn contour(grid: &Grid, level: f64) -> Vec<Polygon> {
    let inside = |i: i64, j: i64| grid.value(i, j) <= level;
    // Boundary pieces, by the edge they start from: the edge they end on.
    let mut next: HashMap<EdgeKey, EdgeKey> = HashMap::new();
    for j in -1..grid.ny as i64 {
        for i in -1..grid.nx as i64 {
            let case = usize::from(inside(i, j))
                | usize::from(inside(i + 1, j)) << 1
                | usize::from(inside(i + 1, j + 1)) << 2
                | usize::from(inside(i, j + 1)) << 3;
            let bottom = EdgeKey {
                i,
                j,
                vertical: false,
            };
            let top = EdgeKey {
                i,
                j: j + 1,
                vertical: false,
            };
            let left = EdgeKey {
                i,
                j,
                vertical: true,
            };
            let right = EdgeKey {
                i: i + 1,
                j,
                vertical: true,
            };
            // Corners: bottom left 1, bottom right 2, top right 4, top left 8.
            let pieces: &[(EdgeKey, EdgeKey)] = match case {
                1 => &[(bottom, left)],
                2 => &[(right, bottom)],
                3 => &[(right, left)],
                4 => &[(top, right)],
                5 => &[(bottom, right), (top, left)],
                6 => &[(top, bottom)],
                7 => &[(top, left)],
                8 => &[(left, top)],
                9 => &[(bottom, top)],
                10 => &[(left, bottom), (right, top)],
                11 => &[(right, top)],
                12 => &[(left, right)],
                13 => &[(bottom, right)],
                14 => &[(left, bottom)],
                _ => &[],
            };
            for &(from, to) in pieces {
                let previous = next.insert(from, to);
                debug_assert!(previous.is_none(), "an edge starts two pieces");
            }
        }
    }

    // Chain the pieces into rings, in a fixed order.
    let mut starts: Vec<EdgeKey> = next.keys().copied().collect();
    starts.sort_unstable_by_key(|k| (k.j, k.i, k.vertical));
    let mut rings: Vec<Vec<(f64, f64)>> = Vec::new();
    for start in starts {
        let Some(mut to) = next.remove(&start) else {
            continue;
        };
        let mut ring = vec![crossing(grid, level, start)];
        while to != start {
            ring.push(crossing(grid, level, to));
            to = next
                .remove(&to)
                .expect("every boundary piece is followed by another");
        }
        rings.push(ring);
    }

    let (outers, holes): (Vec<_>, Vec<_>) = rings.into_iter().partition(|r| area(r) > 0.0);
    let mut polygons: Vec<Polygon> = outers
        .into_iter()
        .map(|outer| Polygon {
            outer,
            holes: Vec::new(),
        })
        .collect();
    for hole in holes {
        let p = hole[0];
        let around = polygons
            .iter_mut()
            .filter(|poly| ring_contains(&poly.outer, p))
            .min_by(|a, b| area(&a.outer).total_cmp(&area(&b.outer)));
        around
            .expect("a hole lies inside an outer ring")
            .holes
            .push(hole);
    }
    polygons
}

/// Where the boundary crosses `edge`: interpolated between its vertices,
/// kept off them.
fn crossing(grid: &Grid, level: f64, edge: EdgeKey) -> (f64, f64) {
    let (di, dj) = if edge.vertical { (0, 1) } else { (1, 0) };
    let (a, b) = (
        grid.value(edge.i, edge.j),
        grid.value(edge.i + di, edge.j + dj),
    );
    let t = if a.is_finite() && b.is_finite() && a != b {
        ((level - a) / (b - a)).clamp(0.1, 0.9)
    } else {
        0.5
    };
    let (x0, y0) = (
        grid.origin.0 + edge.i as f64 * grid.cell,
        grid.origin.1 + edge.j as f64 * grid.cell,
    );
    (
        x0 + t * di as f64 * grid.cell,
        y0 + t * dj as f64 * grid.cell,
    )
}

/// Signed area of a ring: positive if it turns counterclockwise.
pub fn area(ring: &[(f64, f64)]) -> f64 {
    let n = ring.len();
    (0..n)
        .map(|k| {
            let (a, b) = (ring[k], ring[(k + 1) % n]);
            a.0 * b.1 - b.0 * a.1
        })
        .sum::<f64>()
        / 2.0
}

/// Whether `p` is inside `ring` (even-odd rule).
fn ring_contains(ring: &[(f64, f64)], p: (f64, f64)) -> bool {
    let n = ring.len();
    let mut inside = false;
    for k in 0..n {
        let (a, b) = (ring[k], ring[(k + 1) % n]);
        if (a.1 > p.1) != (b.1 > p.1) {
            let x = a.0 + (p.1 - a.1) / (b.1 - a.1) * (b.0 - a.0);
            if p.0 < x {
                inside = !inside;
            }
        }
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) % n
        }
    }

    fn grid(nx: usize, ny: usize, values: Vec<f64>) -> Grid {
        Grid {
            nx,
            ny,
            origin: (100.0, -50.0),
            cell: 10.0,
            values,
        }
    }

    fn contains(polygons: &[Polygon], p: (f64, f64)) -> bool {
        polygons.iter().any(|poly| poly.contains(p))
    }

    #[test]
    fn every_vertex_is_on_its_side() {
        let mut rng = Rng(0x2F0B_3C47_19DE_AA51);
        let (mut vertices, mut holes) = (0, 0);
        for _ in 0..3000 {
            let (nx, ny) = (1 + rng.below(12) as usize, 1 + rng.below(12) as usize);
            let values: Vec<f64> = (0..nx * ny)
                .map(|_| match rng.below(5) {
                    0 => f64::INFINITY,
                    _ => rng.below(100) as f64,
                })
                .collect();
            let g = grid(nx, ny, values);
            let level = rng.below(100) as f64;
            let polygons = contour(&g, level);
            for p in &polygons {
                assert!(area(&p.outer) > 0.0);
                for h in &p.holes {
                    assert!(area(h) < 0.0);
                    assert!(ring_contains(&p.outer, h[0]));
                }
                holes += p.holes.len();
            }
            for j in 0..ny {
                for i in 0..nx {
                    let inside = g.values[j * nx + i] <= level;
                    assert_eq!(
                        contains(&polygons, g.position(i, j)),
                        inside,
                        "vertex ({i}, {j}) of {g:?} at level {level}"
                    );
                    vertices += 1;
                }
            }
            // Centers of cells with four inside corners are inside too.
            for j in 0..ny.saturating_sub(1) {
                for i in 0..nx.saturating_sub(1) {
                    let all = [(i, j), (i + 1, j), (i, j + 1), (i + 1, j + 1)]
                        .iter()
                        .all(|&(a, b)| g.values[b * nx + a] <= level);
                    if all {
                        let (x, y) = g.position(i, j);
                        assert!(contains(&polygons, (x + 5.0, y + 5.0)));
                    }
                }
            }
        }
        assert!(vertices > 100_000, "only {vertices} vertices");
        assert!(holes > 300, "only {holes} holes");
    }

    #[test]
    fn a_ring_with_a_hole_and_a_separate_blob() {
        // 7 x 5 vertices: a ring of inside vertices around (2, 2), and a
        // lone vertex at (6, 0).
        #[rustfmt::skip]
        let values = [
            0., 0., 0., 0., 0., 9., 0.,
            0., 9., 9., 9., 0., 9., 9.,
            0., 9., 9., 9., 0., 9., 9.,
            0., 9., 9., 9., 0., 9., 9.,
            0., 0., 0., 0., 0., 9., 9.,
        ];
        let g = grid(7, 5, values.to_vec());
        // Level halfway between 0 and 9: boundaries cross edges halfway.
        let mut polygons = contour(&g, 4.5);
        polygons.sort_by(|a, b| area(&b.outer).total_cmp(&area(&a.outer)));
        assert_eq!(polygons.len(), 2);
        assert_eq!(polygons[0].holes.len(), 1);
        assert!(polygons[1].holes.is_empty());
        // The lone vertex gets a diamond of half cells: area 2 * 5 * 5.
        assert!((area(&polygons[1].outer) - 50.0).abs() < 1e-9);
        assert!(contour(&g, -1.0).is_empty());
    }

    #[test]
    fn crossings_follow_the_values() {
        // Two vertices, 0 and 10, level 2.5: the boundary crosses a quarter
        // of the way, then the grid edge is closed halfway to infinity.
        let g = grid(2, 1, vec![0.0, 10.0]);
        let polygons = contour(&g, 2.5);
        assert_eq!(polygons.len(), 1);
        assert!(polygons[0].outer.contains(&(102.5, -50.0)));
    }
}
