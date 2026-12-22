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

/// The value of a vertex that is never inside.
pub const UNREACHED: u32 = u32::MAX;

/// Values at the vertices of a regular grid: `nx` by `ny` vertices, `cell`
/// apart, vertex `(i, j)` at `origin + (i, j) * cell` with value
/// `values[j * nx + i]`, or [`UNREACHED`].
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
    pub values: Vec<u32>,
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

    /// Value at vertex `(i, j)`, if it is on the grid and reached.
    fn value(&self, i: i64, j: i64) -> Option<f64> {
        if i < 0 || j < 0 || i >= self.nx as i64 || j >= self.ny as i64 {
            return None;
        }
        let v = self.values[j as usize * self.nx + i as usize];
        (v != UNREACHED).then_some(v.into())
    }
}

/// Columns of bits before those of the grid: whole words, so that the bits
/// of a row start on one.
const PAD: usize = 64;

/// A bit for each vertex of the grid and around it, at `(c, r)` for vertex
/// `(c - PAD, r - 1)`, or for the grid edge that starts there.
struct Bits {
    /// Words per row.
    width: usize,
    words: Vec<u64>,
}

impl Bits {
    fn get(&self, c: usize, r: usize) -> bool {
        self.words[r * self.width + c / 64] >> (c % 64) & 1 != 0
    }

    fn row(&self, r: usize) -> &[u64] {
        &self.words[r * self.width..(r + 1) * self.width]
    }

    /// The vertices of `grid` whose value is at most `level`. The first and
    /// last rows, and the first word and last bit of every row, are empty.
    fn inside(grid: &Grid, level: u32) -> Self {
        let level = level.min(UNREACHED - 1);
        let width = 1 + (grid.nx + 1).div_ceil(64);
        let mut words = vec![0u64; width * (grid.ny + 2)];
        for (j, values) in grid.values.chunks_exact(grid.nx).enumerate() {
            let row = &mut words[(j + 1) * width + PAD / 64..];
            for (word, values) in row.iter_mut().zip(values.chunks(64)) {
                for (k, bytes) in values.chunks(8).enumerate() {
                    let byte = bytes
                        .iter()
                        .enumerate()
                        .fold(0, |b, (i, &v)| b | u64::from(v <= level) << i);
                    *word |= byte << (8 * k);
                }
            }
        }
        Self { width, words }
    }
}

/// The grid edges in one direction that the boundary crosses, numbered row
/// by row, and the ring that goes through each.
struct Crossings {
    at: Bits,
    /// Number of crossings before each word.
    before: Vec<u32>,
    /// By number, `NO_RING` until its ring is followed.
    ring: Vec<u32>,
}

const NO_RING: u32 = u32::MAX;

impl Crossings {
    fn new(at: Bits) -> Self {
        let mut count = 0;
        let before = at
            .words
            .iter()
            .map(|w| {
                let before = count;
                count += w.count_ones();
                before
            })
            .collect();
        Self {
            at,
            before,
            ring: vec![NO_RING; count as usize],
        }
    }

    /// The ring through the crossed edge at `(c, r)`.
    fn ring(&mut self, c: usize, r: usize) -> &mut u32 {
        let w = r * self.at.width + c / 64;
        let below = self.at.words[w] & ((1 << (c % 64)) - 1);
        &mut self.ring[(self.before[w] + below.count_ones()) as usize]
    }

    /// The last crossed edge of row `r` before column `c`.
    fn last_before(&self, c: usize, r: usize) -> Option<usize> {
        let row = self.at.row(r);
        let mut word = row[c / 64] & ((1 << (c % 64)) - 1);
        let mut w = c / 64;
        while word == 0 {
            w = w.checked_sub(1)?;
            word = row[w];
        }
        Some(64 * w + 63 - word.leading_zeros() as usize)
    }
}

/// Sides of a cell.
const BOTTOM: usize = 0;
const RIGHT: usize = 1;
const TOP: usize = 2;
const LEFT: usize = 3;

/// The side the boundary leaves a cell by, from its inside corners (bottom
/// left 1, bottom right 2, top right 4, top left 8) and the side it came
/// in by, with the inside on its left.
const LEAVES_BY: [[usize; 4]; 16] = {
    let mut table = [[usize::MAX; 4]; 16];
    table[1][BOTTOM] = LEFT;
    table[2][RIGHT] = BOTTOM;
    table[3][RIGHT] = LEFT;
    table[4][TOP] = RIGHT;
    table[5][BOTTOM] = RIGHT;
    table[5][TOP] = LEFT;
    table[6][TOP] = BOTTOM;
    table[7][TOP] = LEFT;
    table[8][LEFT] = TOP;
    table[9][BOTTOM] = TOP;
    table[10][LEFT] = BOTTOM;
    table[10][RIGHT] = TOP;
    table[11][RIGHT] = TOP;
    table[12][LEFT] = RIGHT;
    table[13][BOTTOM] = RIGHT;
    table[14][LEFT] = BOTTOM;
    table
};

/// Polygons enclosing the vertices of `grid` whose value is at most
/// `level`.
///
/// Rings are found from their lowest point, going up the rows. It is on a
/// vertical grid edge: just below a ring, the vertex under that edge is
/// outside of an outer ring, but inside, around a hole. From there to the
/// left, the first boundary met is the outer ring around the hole, or
/// another hole in it, both followed before.
pub fn contour(grid: &Grid, level: u32) -> Vec<Polygon> {
    if grid.values.is_empty() {
        return Vec::new();
    }
    let inside = Bits::inside(grid, level);
    let width = inside.width;
    // Edges from `(c, r)` to `(c + 1, r)`, then to `(c, r + 1)`.
    let mut horizontal = vec![0u64; inside.words.len()];
    let mut vertical = vec![0u64; inside.words.len()];
    for r in 0..=grid.ny {
        let (row, above) = (inside.row(r), inside.row(r + 1));
        for w in 0..width {
            let next = row.get(w + 1).map_or(0, |n| n << 63);
            horizontal[r * width + w] = row[w] ^ (row[w] >> 1 | next);
            vertical[r * width + w] = row[w] ^ above[w];
        }
    }
    let crossings = |words| Crossings::new(Bits { width, words });
    let (mut horizontal, mut vertical) = (crossings(horizontal), crossings(vertical));

    let mut polygons: Vec<Polygon> = Vec::new();
    // Polygon each ring belongs to.
    let mut polygon_of: Vec<usize> = Vec::new();
    for r in 0..=grid.ny {
        for w in 0..width {
            let mut starts = vertical.at.row(r)[w];
            while starts != 0 {
                let c = 64 * w + starts.trailing_zeros() as usize;
                starts &= starts - 1;
                if *vertical.ring(c, r) != NO_RING {
                    continue;
                }
                let number = polygon_of.len() as u32;
                let is_hole = inside.get(c, r);
                let mut ring = Vec::new();
                // The cell the boundary goes into, and by which side.
                let start = if is_hole {
                    (c - 1, r, RIGHT)
                } else {
                    (c, r, LEFT)
                };
                let (mut c, mut r, mut side) = start;
                loop {
                    // The edge it comes by: `(c, r)` up or right, or the
                    // same of the next cell.
                    let (ec, er, up) = match side {
                        BOTTOM => (c, r, false),
                        TOP => (c, r + 1, false),
                        LEFT => (c, r, true),
                        _ => (c + 1, r, true),
                    };
                    let through = if up { &mut vertical } else { &mut horizontal };
                    *through.ring(ec, er) = number;
                    ring.push(crossing(grid, level, ec, er, up));
                    let case = usize::from(inside.get(c, r))
                        | usize::from(inside.get(c + 1, r)) << 1
                        | usize::from(inside.get(c + 1, r + 1)) << 2
                        | usize::from(inside.get(c, r + 1)) << 3;
                    (c, r, side) = match LEAVES_BY[case][side] {
                        BOTTOM => (c, r - 1, TOP),
                        RIGHT => (c + 1, r, LEFT),
                        TOP => (c, r + 1, BOTTOM),
                        _ => (c - 1, r, RIGHT),
                    };
                    if (c, r, side) == start {
                        break;
                    }
                }
                if is_hole {
                    let (c, r) = (start.0 + 1, start.1);
                    let left = horizontal
                        .last_before(c, r)
                        .expect("the boundary goes around the inside");
                    let polygon = polygon_of[*horizontal.ring(left, r) as usize];
                    polygons[polygon].holes.push(ring);
                    polygon_of.push(polygon);
                } else {
                    polygon_of.push(polygons.len());
                    polygons.push(Polygon {
                        outer: ring,
                        holes: Vec::new(),
                    });
                }
            }
        }
    }
    polygons
}

/// Where the boundary crosses the grid edge at `(c, r)`, going up or right:
/// interpolated between its vertices, kept off them.
fn crossing(grid: &Grid, level: u32, c: usize, r: usize, up: bool) -> (f64, f64) {
    let (i, j) = (c as i64 - PAD as i64, r as i64 - 1);
    let (di, dj) = if up { (0, 1) } else { (1, 0) };
    let t = match (grid.value(i, j), grid.value(i + di, j + dj)) {
        (Some(a), Some(b)) if a != b => ((f64::from(level) - a) / (b - a)).clamp(0.1, 0.9),
        _ => 0.5,
    };
    let (x0, y0) = (
        grid.origin.0 + i as f64 * grid.cell,
        grid.origin.1 + j as f64 * grid.cell,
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

    fn grid(nx: usize, ny: usize, values: Vec<u32>) -> Grid {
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
            let values: Vec<u32> = (0..nx * ny)
                .map(|_| match rng.below(5) {
                    0 => UNREACHED,
                    _ => rng.below(100) as u32,
                })
                .collect();
            let g = grid(nx, ny, values);
            let level = rng.below(100) as u32;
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
            0, 0, 0, 0, 0, 90, 0,
            0, 90, 90, 90, 0, 90, 90,
            0, 90, 90, 90, 0, 90, 90,
            0, 90, 90, 90, 0, 90, 90,
            0, 0, 0, 0, 0, 90, 90,
        ];
        let g = grid(7, 5, values.to_vec());
        // Level halfway between 0 and 90: boundaries cross edges halfway.
        let mut polygons = contour(&g, 45);
        polygons.sort_by(|a, b| area(&b.outer).total_cmp(&area(&a.outer)));
        assert_eq!(polygons.len(), 2);
        assert_eq!(polygons[0].holes.len(), 1);
        assert!(polygons[1].holes.is_empty());
        // The lone vertex gets a diamond of half cells: area 2 * 5 * 5.
        assert!((area(&polygons[1].outer) - 50.0).abs() < 1e-9);
        assert!(contour(&grid(2, 1, vec![9, UNREACHED]), 8).is_empty());
        assert_eq!(contour(&grid(2, 1, vec![9, UNREACHED]), u32::MAX).len(), 1);
    }

    #[test]
    fn crossings_follow_the_values() {
        // Two vertices, 0 and 100, level 25: the boundary crosses a quarter
        // of the way, then the grid edge is closed halfway to infinity.
        let g = grid(2, 1, vec![0, 100]);
        let polygons = contour(&g, 25);
        assert_eq!(polygons.len(), 1);
        assert!(polygons[0].outer.contains(&(102.5, -50.0)));
    }
}
