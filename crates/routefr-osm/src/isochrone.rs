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

use crate::contour::{Grid, Polygon, contour};
use crate::coord::{Coord, LocalPlane};
use crate::road_graph::{LinkPosition, RoadGraph};
use crate::route::Reach;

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
    /// Times at the grid's vertices, in milliseconds (infinite where not reached).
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
    /// Samples the roads of `reach` and fills a grid of `cell_m` meters.
    ///
    /// # Panics
    /// If `cell_m` is not positive.
    pub fn new(graph: &RoadGraph, reach: &Reach, cell_m: f64) -> Self {
        assert!(cell_m > 0.0, "cell size {cell_m} is not positive");
        let plane = LocalPlane::new(reach.source.coord);
        let samples: Vec<Sample> = reached_roads(graph, reach, &plane, cell_m / 2.0)
            .into_iter()
            .flatten()
            .collect();
        let radius = RADIUS_CELLS * cell_m;
        let margin = radius + cell_m;
        let (mut x0, mut y0, mut x1, mut y1) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for s in &samples {
            (x0, y0) = (x0.min(s.x), y0.min(s.y));
            (x1, y1) = (x1.max(s.x), y1.max(s.y));
        }
        // Vertices at whole multiples of the cell from the point.
        let i0 = ((x0 - margin) / cell_m).floor();
        let j0 = ((y0 - margin) / cell_m).floor();
        let nx = (((x1 + margin) / cell_m).ceil() - i0) as usize + 1;
        let ny = (((y1 + margin) / cell_m).ceil() - j0) as usize + 1;
        let mut grid = Grid {
            nx,
            ny,
            origin: (i0 * cell_m, j0 * cell_m),
            cell: cell_m,
            values: vec![f64::INFINITY; nx * ny],
        };
        for s in &samples {
            let (fx, fy) = (
                (s.x - grid.origin.0) / cell_m,
                (s.y - grid.origin.1) / cell_m,
            );
            let r = RADIUS_CELLS;
            let (ia, ib) = ((fx - r).ceil() as usize, (fx + r).floor() as usize);
            let (ja, jb) = ((fy - r).ceil() as usize, (fy + r).floor() as usize);
            for j in ja..=jb {
                for i in ia..=ib {
                    let (dx, dy) = (i as f64 - fx, j as f64 - fy);
                    if dx * dx + dy * dy <= r * r {
                        let v = &mut grid.values[j * nx + i];
                        *v = v.min(s.time_ms as f64);
                    }
                }
            }
        }
        Self {
            plane,
            grid,
            samples: samples.len(),
        }
    }

    /// Polygons on the plane enclosing the area reached within `limit_ms`.
    pub fn polygons(&self, limit_ms: u64) -> Vec<Polygon> {
        contour(&self.grid, limit_ms as f64)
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
    let mut runs = Vec::with_capacity(reach.edges.len());
    for r in &reach.edges {
        let mut samples = Vec::new();
        let edge = r.edge as usize;
        let (link, reversed) = graph.edge_link(edge);
        let last = graph.link_points(link).0.len() as u32;
        // A ferry reaches its landing, not the water it crosses.
        if graph.is_ferry(link) {
            let (x, y) = plane.to_xy(graph.link_point(link, if reversed { 0 } else { last + 1 }));
            let edge_ms = u64::from(graph.graph().edge(edge).time_ms);
            let before = graph.split_edge(edge, r.from).0.time_ms;
            samples.push(Sample {
                x,
                y,
                time_ms: r.time_ms + edge_ms - before,
            });
            runs.push(samples);
            continue;
        }
        // Positions of the points of the link from `from` to the head.
        let mut stops = vec![r.from];
        if reversed {
            let first = if r.from.fraction > 0.0 {
                Some(r.from.segment)
            } else {
                r.from.segment.checked_sub(1)
            };
            if let Some(first) = first {
                stops.extend((0..=first.min(last)).rev().map(|k| point_position(k, last)));
            }
        } else {
            stops.extend((r.from.segment + 1..=last + 1).map(|k| point_position(k, last)));
        }
        let at = |p: LinkPosition| {
            let (a, b) = (
                plane.to_xy(graph.link_point(link, p.segment)),
                plane.to_xy(graph.link_point(link, p.segment + 1)),
            );
            (
                a.0 + p.fraction * (b.0 - a.0),
                a.1 + p.fraction * (b.1 - a.1),
            )
        };
        // Times along the edge from its tail, `from` not after `p`.
        let before = graph.split_edge(edge, r.from).0.time_ms;
        let time = |p: LinkPosition| r.time_ms + graph.split_edge(edge, p).0.time_ms - before;
        let mut previous = at(r.from);
        samples.push(Sample {
            x: previous.0,
            y: previous.1,
            time_ms: r.time_ms,
        });
        'stops: for pair in stops.windows(2) {
            let (p, q) = (pair[0], pair[1]);
            let next = at(q);
            // `p` and `q` are on one segment: positions and places between
            // them go together.
            let length = (next.0 - previous.0).hypot(next.1 - previous.1);
            let pieces = (length / step_m).ceil().max(1.0) as u32;
            for k in 1..=pieces {
                let t = f64::from(k) / f64::from(pieces);
                let time_ms = time(between(p, q, t, last));
                samples.push(Sample {
                    x: previous.0 + t * (next.0 - previous.0),
                    y: previous.1 + t * (next.1 - previous.1),
                    time_ms,
                });
                if time_ms > reach.limit_ms {
                    break 'stops;
                }
            }
            previous = next;
        }
        runs.push(samples);
    }
    runs
}

/// Position of point `k` of a link with `last + 1` segments.
fn point_position(k: u32, last: u32) -> LinkPosition {
    if k > last {
        LinkPosition {
            segment: last,
            fraction: 1.0,
        }
    } else {
        LinkPosition {
            segment: k,
            fraction: 0.0,
        }
    }
}

/// The position at `t` (0 to 1) of the way from `p` to `q`, two positions
/// on one segment of a link (or at its ends) with `last + 1` segments.
fn between(p: LinkPosition, q: LinkPosition, t: f64, last: u32) -> LinkPosition {
    if t >= 1.0 {
        return q;
    }
    let along = |p: LinkPosition| f64::from(p.segment) + p.fraction;
    let x = along(p) + t * (along(q) - along(p));
    let segment = (x.floor() as u32).min(last);
    LinkPosition {
        segment,
        fraction: x - f64::from(segment),
    }
}
