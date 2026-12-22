//! Isochrones: the areas reachable from a point within time limits, as
//! polygons.
//!
//! The roads reached ([`Reach`]) are sampled at most half a cell apart, on
//! a flat map around the point ([`LocalPlane`]). Every vertex of a grid of
//! `cell_m` meters gets the time of the fastest sample within
//! [`RADIUS_CELLS`] cells of it, and the polygons of a limit enclose the
//! vertices whose time is within it ([`contour`]). So, for each limit:
//!
//! - every road point reached within the limit is inside its polygons:
//!   the corners of its cell are within `cell * sqrt(2)` of it, so within
//!   `cell * (sqrt(2) + 1/2)` of a sample before it on its road, reached
//!   no later; that is within the radius of `2 * cell`, so the four
//!   corners, and the whole cell, are inside;
//! - every point inside is within `cell * (2 + sqrt(2))` of a road point
//!   reached within the limit: one corner of its cell at least is inside,
//!   and has a sample reached within the limit within `2 * cell`.
//!
//! The polygons follow the roads reached: places farther than about two
//! cells from them are left out, which makes holes between distant roads
//! (see D18 in `docs/DECISIONS.md`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use routefr_core::NodeId;

use crate::contour::{Grid, Polygon, UNREACHED, contour};
use crate::coord::{Coord, LocalPlane};
use crate::road_graph::{LinkPosition, RoadGraph};
use crate::route::{Reach, ReachedEdge};

/// Radius around each road sample, in cells.
pub const RADIUS_CELLS: f64 = 2.0;

/// A point of a road reached, on the plane, with its time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    /// East of the plane's origin, in meters.
    pub x: f64,
    /// North of the plane's origin, in meters.
    pub y: f64,
    /// Time to reach the sample, in milliseconds.
    pub time_ms: u64,
}

/// Times on a grid around the roads reached from a point.
#[derive(Debug, Clone, PartialEq)]
pub struct ReachGrid {
    /// The plane the grid lies on, centred on the point.
    pub plane: LocalPlane,
    /// Times at the grid's vertices, in milliseconds.
    pub grid: Grid,
    /// Road samples (sampled positions within the limit, and the first
    /// one beyond it on each road).
    pub samples: usize,
}

/// Polygons of the area reached within `limit_ms`, in coordinates: each
/// one an outer ring (counterclockwise) and its holes (clockwise), rings
/// not closed.
#[derive(Debug, Clone, PartialEq)]
pub struct Isochrone {
    /// The time limit, in milliseconds.
    pub limit_ms: u64,
    /// Polygons: each an outer ring and its holes.
    pub polygons: Vec<(Vec<Coord>, Vec<Vec<Coord>>)>,
}

impl ReachGrid {
    /// Samples the roads of `reach` and fills a grid of `cell_m` meters,
    /// with up to `threads` threads.
    ///
    /// # Panics
    /// If `cell_m` is not positive.
    pub fn new(graph: &RoadGraph, reach: &Reach, cell_m: f64, threads: usize) -> Self {
        let count = reach.edges.len();
        let threads = threads.clamp(1, count.div_ceil(EDGES_PER_THREAD).max(1));
        let block = match threads {
            1 => count.max(1),
            _ => count.div_ceil(4 * threads),
        };
        Self::by_blocks(graph, reach, cell_m, threads, block)
    }

    /// [`Self::new`], each thread taking `block` edges at a time. Edges in a
    /// row are close to each other: a grid around a block of them is small.
    pub(crate) fn by_blocks(
        graph: &RoadGraph,
        reach: &Reach,
        cell_m: f64,
        threads: usize,
        block: usize,
    ) -> Self {
        assert!(cell_m > 0.0, "cell size {cell_m} is not positive");
        let plane = LocalPlane::new(reach.source.coord);
        let next = AtomicUsize::new(0);
        let work = || {
            let mut tiles = Vec::new();
            while let Some(edges) = reach
                .edges
                .chunks(block)
                .nth(next.fetch_add(1, Ordering::Relaxed))
            {
                tiles.push(Tile::new(graph, reach, edges, &plane, cell_m));
            }
            tiles
        };
        let mut tiles = thread::scope(|scope| {
            let others: Vec<_> = (1..threads).map(|_| scope.spawn(work)).collect();
            let mut tiles = work();
            for h in others {
                tiles.extend(h.join().expect("no thread panics"));
            }
            tiles
        });
        // The point itself is reached, even if only ferries leave from it.
        let mut start = Tile::new(graph, reach, &[], &plane, cell_m);
        start.reach(0.0, 0.0, 0);
        tiles.push(start);
        let samples = tiles.iter().map(|t| t.samples).sum();
        let whole = Tile::union(tiles);
        Self {
            plane,
            grid: Grid {
                nx: whole.nx,
                ny: whole.ny,
                origin: (whole.i0 as f64 * cell_m, whole.j0 as f64 * cell_m),
                cell: cell_m,
                values: whole.values,
            },
            samples,
        }
    }

    /// Polygons on the plane enclosing the area reached within `limit_ms`.
    pub fn polygons(&self, limit_ms: u64) -> Vec<Polygon> {
        contour(&self.grid, limit_ms.try_into().unwrap_or(u32::MAX))
    }

    /// The area reached within `limit_ms`, in coordinates.
    pub fn isochrone(&self, limit_ms: u64) -> Isochrone {
        let ring = |r: &[(f64, f64)]| r.iter().map(|&p| self.plane.to_coord(p)).collect();
        Isochrone {
            limit_ms,
            polygons: self
                .polygons(limit_ms)
                .iter()
                .map(|p| (ring(&p.outer), p.holes.iter().map(|h| ring(h)).collect()))
                .collect(),
        }
    }
}

/// Samples along every part of road reached (one run for each entry of
/// [`Reach::edges`]), at most `step_m` apart, up to the first one beyond the
/// limit. A ferry has one sample, at its landing: the water it crosses is
/// not reached.
pub fn reached_roads(
    graph: &RoadGraph,
    reach: &Reach,
    plane: &LocalPlane,
    step_m: f64,
) -> Vec<Vec<Sample>> {
    let mut walk = Walk::new(graph, plane, step_m, reach.limit_ms);
    let run = |r| {
        let mut samples = Vec::new();
        walk.along(r, |s| samples.push(s));
        samples
    };
    reach.edges.iter().map(run).collect()
}

/// Reached edges that are worth one more thread.
const EDGES_PER_THREAD: usize = 1 << 13;

/// Times at the vertices around some of the roads reached. Vertices are at
/// whole multiples of the cell from the source.
struct Tile {
    /// First vertex, in cells from the source.
    i0: i64,
    j0: i64,
    nx: usize,
    ny: usize,
    values: Vec<u32>,
    samples: usize,
}

impl Tile {
    fn new(
        graph: &RoadGraph,
        reach: &Reach,
        edges: &[ReachedEdge],
        plane: &LocalPlane,
        cell_m: f64,
    ) -> Self {
        let ((x0, y0), (x1, y1)) = bounds(graph, reach, edges, plane);
        let margin = RADIUS_CELLS + 1.0;
        let (i0, j0) = (
            (x0 / cell_m - margin).floor() as i64,
            (y0 / cell_m - margin).floor() as i64,
        );
        let (i1, j1) = (
            (x1 / cell_m + margin).ceil() as i64,
            (y1 / cell_m + margin).ceil() as i64,
        );
        let mut tile = Self::empty(i0, j0, (i1 - i0) as usize + 1, (j1 - j0) as usize + 1);
        let mut walk = Walk::new(graph, plane, cell_m / 2.0, reach.limit_ms);
        for r in edges {
            walk.along(r, |s| {
                tile.samples += 1;
                tile.reach(s.x / cell_m, s.y / cell_m, s.time_ms);
            });
        }
        tile
    }

    fn empty(i0: i64, j0: i64, nx: usize, ny: usize) -> Self {
        Self {
            i0,
            j0,
            nx,
            ny,
            values: vec![UNREACHED; nx * ny],
            samples: 0,
        }
    }

    /// Puts the time of a sample at `(x, y)`, in cells from the source, on
    /// the vertices within [`RADIUS_CELLS`] of it that have no better one.
    fn reach(&mut self, x: f64, y: f64, time_ms: u64) {
        const R: f64 = RADIUS_CELLS;
        let time = u32::try_from(time_ms).unwrap_or(UNREACHED);
        // Vertices at -1, 0, 1 and 2 from the one before the sample, along
        // each axis; -2 is within the radius only for a sample on a vertex.
        let (i, j) = (x.floor(), y.floor());
        let (tx, ty) = (x - i, y - j);
        let (i, j) = ((i as i64 - self.i0) as usize, (j as i64 - self.j0) as usize);
        let square = |k: usize, t: f64| (k as f64 - 1.0 - t) * (k as f64 - 1.0 - t);
        let dx: [f64; 4] = std::array::from_fn(|k| square(k, tx));
        for k in 0..4 {
            let dy = square(k, ty);
            let start = (j + k - 1) * self.nx + i - 1;
            let row: &mut [u32; 4] = (&mut self.values[start..start + 4])
                .try_into()
                .expect("four vertices");
            for (v, dx) in row.iter_mut().zip(dx) {
                let t = if dx + dy <= R * R { time } else { UNREACHED };
                *v = t.min(*v);
            }
        }
        if tx == 0.0 && ty == 0.0 {
            for v in [j * self.nx + i - 2, (j - 2) * self.nx + i] {
                self.values[v] = self.values[v].min(time);
            }
        }
    }

    /// The best times of all the tiles, around all of them (at least one).
    fn union(mut tiles: Vec<Self>) -> Self {
        let low = |of: fn(&Self) -> i64| tiles.iter().map(of).min().expect("a tile");
        let high = |of: fn(&Self) -> i64| tiles.iter().map(of).max().expect("a tile");
        let (i0, j0) = (low(|t| t.i0), low(|t| t.j0));
        let nx = (high(|t| t.i0 + t.nx as i64) - i0) as usize;
        let ny = (high(|t| t.j0 + t.ny as i64) - j0) as usize;
        let covers = |t: &Self| (t.i0, t.j0, t.nx, t.ny) == (i0, j0, nx, ny);
        let mut whole = match tiles.iter().position(covers) {
            Some(k) => tiles.swap_remove(k),
            None => Self::empty(i0, j0, nx, ny),
        };
        for t in tiles {
            let (i, j) = ((t.i0 - i0) as usize, (t.j0 - j0) as usize);
            for (k, row) in t.values.chunks_exact(t.nx).enumerate() {
                let start = (j + k) * nx + i;
                for (v, &time) in whole.values[start..start + t.nx].iter_mut().zip(row) {
                    *v = time.min(*v);
                }
            }
        }
        whole
    }
}

/// Corners of a box around `edges`, some of those of `reach`, and its
/// source if it is on them.
fn bounds(
    graph: &RoadGraph,
    reach: &Reach,
    edges: &[ReachedEdge],
    plane: &LocalPlane,
) -> ((f64, f64), (f64, f64)) {
    let mut corners: Option<(Coord, Coord)> = None;
    let mut add = |c: Coord| {
        let (low, high) = corners.get_or_insert((c, c));
        low.lat_e7 = low.lat_e7.min(c.lat_e7);
        low.lon_e7 = low.lon_e7.min(c.lon_e7);
        high.lat_e7 = high.lat_e7.max(c.lat_e7);
        high.lon_e7 = high.lon_e7.max(c.lon_e7);
    };
    let mut tail = 0;
    for r in edges {
        let edge = r.edge as usize;
        let (link, _) = graph.edge_link(edge);
        add(graph.coord(graph.graph().edge(edge).to));
        // Of a ferry, only the landing is reached.
        if !graph.is_ferry(link) {
            tail = graph.graph().edge_tail_near(edge, tail);
            add(graph.coord(tail));
            graph.link_points(link).iter().copied().for_each(&mut add);
        }
    }
    let (low, high) = corners.unwrap_or((reach.source.coord, reach.source.coord));
    (plane.to_xy(low), plane.to_xy(high))
}

/// Walks along the edges of a [`Reach`], in their order.
struct Walk<'a> {
    graph: &'a RoadGraph,
    plane: &'a LocalPlane,
    step_m: f64,
    limit_ms: u64,
    /// Tail of the edge walked last.
    tail: NodeId,
}

impl<'a> Walk<'a> {
    fn new(graph: &'a RoadGraph, plane: &'a LocalPlane, step_m: f64, limit_ms: u64) -> Self {
        Self {
            graph,
            plane,
            step_m,
            limit_ms,
            tail: 0,
        }
    }

    /// Calls `visit` on the samples along the part of road `r` (see
    /// [`reached_roads`]).
    fn along(&mut self, r: &ReachedEdge, mut visit: impl FnMut(Sample)) {
        let (graph, plane) = (self.graph, self.plane);
        let edge = r.edge as usize;
        let (link, reversed) = graph.edge_link(edge);
        let head = graph.graph().edge(edge).to;
        self.tail = graph.graph().edge_tail_near(edge, self.tail);
        let points = graph.link_points(link);
        let last = points.len() as u32;
        // Point `k` of the link: `a`, its intermediate points, `b`.
        let (a, b) = if reversed {
            (head, self.tail)
        } else {
            (self.tail, head)
        };
        let point = |k: u32| {
            plane.to_xy(match k {
                0 => graph.coord(a),
                k if k > last => graph.coord(b),
                k => points[k as usize - 1],
            })
        };
        let times = graph.edge_times(edge);
        let before = times.before(r.from);
        // A ferry reaches its landing, not the water it crosses.
        if graph.is_ferry(link) {
            let (x, y) = plane.to_xy(graph.coord(head));
            let edge_ms = u64::from(graph.graph().edge(edge).time_ms);
            visit(Sample {
                x,
                y,
                time_ms: r.time_ms + edge_ms - before,
            });
            return;
        }
        let from = LinkPosition {
            segment: r.from.segment.min(last),
            fraction: r.from.fraction,
        };
        let mut previous = {
            let (p, q) = (point(from.segment), point(from.segment + 1));
            (
                p.0 + from.fraction * (q.0 - p.0),
                p.1 + from.fraction * (q.1 - p.1),
            )
        };
        visit(Sample {
            x: previous.0,
            y: previous.1,
            time_ms: r.time_ms,
        });
        // Segments from there to the head, each from where it is entered
        // (`k` plus a fraction) to its end.
        let mut start = f64::from(from.segment) + from.fraction;
        let mut k = if reversed && from.fraction == 0.0 {
            match from.segment.checked_sub(1) {
                Some(k) => k,
                None => return,
            }
        } else {
            from.segment
        };
        loop {
            let (end, end_fraction) = if reversed { (k, 0.0) } else { (k + 1, 1.0) };
            let next = point(end);
            let on_segment = times.on_segment(k);
            let (dx, dy) = (next.0 - previous.0, next.1 - previous.1);
            let length = (dx * dx + dy * dy).sqrt();
            let pieces = (length / self.step_m).ceil().max(1.0) as u32;
            for i in 1..=pieces {
                let t = f64::from(i) / f64::from(pieces);
                let fraction = if i == pieces {
                    end_fraction
                } else {
                    start + t * (f64::from(end) - start) - f64::from(k)
                };
                let time_ms = r.time_ms + on_segment.before(fraction) - before;
                visit(Sample {
                    x: previous.0 + t * dx,
                    y: previous.1 + t * dy,
                    time_ms,
                });
                if time_ms > self.limit_ms {
                    return;
                }
            }
            if end == if reversed { 0 } else { last + 1 } {
                return;
            }
            (previous, start) = (next, f64::from(end));
            k = if reversed { k - 1 } else { k + 1 };
        }
    }
}
