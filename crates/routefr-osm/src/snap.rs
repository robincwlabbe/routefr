//! Snapping coordinates to the road network: an R-tree of the segments of
//! every link, in a conformal projection.
//!
//! The tree is packed once and never changes. Its leaves are *runs*: up to
//! `RUN` segments in a row on a link, whose points are next to each other
//! in memory. Runs are sorted along a Hilbert curve, grouped by `FANOUT`
//! into nodes, nodes grouped the same way into the level above, and so on.
//! The tree stores where each run starts (8 bytes) and one box per run and
//! per node (16 bytes), in flat arrays. Segment ends are projected again
//! from the graph when a search reaches them.
//!
//! The index is built at import and saved with the graph
//! ([`SnapIndex::parts`], [`SnapIndex::from_parts`]): building it takes
//! seconds on France, reading it a fraction of that.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use crate::coord::{Coord, hilbert};
use crate::road_graph::{LinkPosition, RoadGraph};

/// Earth radius of the spherical Mercator projection, in meters.
const RADIUS_M: f64 = 6_378_137.0;

/// Spherical Mercator. It is conformal: around a point, distances are
/// scaled by the same factor in every direction, so the segment closest to
/// a point in projected coordinates is also the closest on the ground.
fn project(c: Coord) -> [f64; 2] {
    let lat = c.lat().to_radians();
    [
        RADIUS_M * c.lon().to_radians(),
        RADIUS_M * (std::f64::consts::FRAC_PI_4 + lat / 2.0).tan().ln(),
    ]
}

fn unproject(p: [f64; 2]) -> Coord {
    let lon = (p[0] / RADIUS_M).to_degrees();
    let lat = (2.0 * (p[1] / RADIUS_M).exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees();
    Coord::from_degrees(lat, lon)
}

/// Segment `segment` of link `link`, projected.
#[derive(Debug, Clone)]
struct Segment {
    from: [f64; 2],
    to: [f64; 2],
    link: u32,
    segment: u32,
}

impl Segment {
    /// Where the point of the segment closest to `p` is: 0 at `from`, 1 at
    /// `to`.
    fn fraction(&self, p: &[f64; 2]) -> f64 {
        let (dx, dy) = (self.to[0] - self.from[0], self.to[1] - self.from[1]);
        let length_2 = dx * dx + dy * dy;
        if length_2 == 0.0 {
            return 0.0;
        }
        (((p[0] - self.from[0]) * dx + (p[1] - self.from[1]) * dy) / length_2).clamp(0.0, 1.0)
    }

    fn at(&self, fraction: f64) -> [f64; 2] {
        [
            self.from[0] + fraction * (self.to[0] - self.from[0]),
            self.from[1] + fraction * (self.to[1] - self.from[1]),
        ]
    }
}

impl Segment {
    /// Segment `k` of link `link`, projected.
    fn of(graph: &RoadGraph, link: u32, k: u32) -> Self {
        Self {
            from: project(graph.link_point(link, k)),
            to: project(graph.link_point(link, k + 1)),
            link,
            segment: k,
        }
    }

    fn envelope(&self) -> Bbox {
        [
            self.from[0].min(self.to[0]),
            self.from[1].min(self.to[1]),
            self.from[0].max(self.to[0]),
            self.from[1].max(self.to[1]),
        ]
    }

    /// Squared distance from `p` to the closest point of the segment.
    fn distance_2(&self, p: &[f64; 2]) -> f64 {
        let q = self.at(self.fraction(p));
        (q[0] - p[0]).powi(2) + (q[1] - p[1]).powi(2)
    }
}

/// A box in projected coordinates: min x, min y, max x, max y.
type Bbox = [f64; 4];

const EMPTY: Bbox = [
    f64::INFINITY,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::NEG_INFINITY,
];

fn union(a: Bbox, b: Bbox) -> Bbox {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

/// A box as stored in the tree: in `f32`, rounded outward so that it
/// still holds everything its `f64` box held. Distances to it stay lower
/// bounds of the distances to its contents, so searches stay exact.
type SmallBox = [f32; 4];

fn shrink(b: Bbox) -> SmallBox {
    let down = |x: f64| {
        let y = x as f32;
        if f64::from(y) > x { y.next_down() } else { y }
    };
    let up = |x: f64| {
        let y = x as f32;
        if f64::from(y) < x { y.next_up() } else { y }
    };
    [down(b[0]), down(b[1]), up(b[2]), up(b[3])]
}

fn widen(b: &SmallBox) -> Bbox {
    b.map(f64::from)
}

/// Squared distance from `p` to the closest point of `b` (0 inside).
fn box_distance_2(b: &SmallBox, p: &[f64; 2]) -> f64 {
    let b = widen(b);
    let dx = (b[0] - p[0]).max(p[0] - b[2]).max(0.0);
    let dy = (b[1] - p[1]).max(p[1] - b[3]).max(0.0);
    dx * dx + dy * dy
}

/// Entries per node of the tree.
const FANOUT: usize = 4;
/// Segments per run, at most.
const RUN: u32 = 8;

/// What a search has queued: a node of the tree (its level, 0 for runs,
/// and its index there) or a segment (its link and its number there). At
/// equal distance, nodes come first, then segments in this order: the
/// segment found does not depend on the shape of the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Entry {
    Node(u32, u32),
    Segment(u32, u32),
}

/// A point of the road network.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Snapped {
    /// The link the point is on.
    pub link: u32,
    /// Where on the link.
    pub position: LinkPosition,
    /// The point, on the road.
    pub coord: Coord,
    /// Distance from the coordinate that was snapped, in meters.
    pub distance_m: f64,
}

/// Spatial index of the segments of a [`RoadGraph`], for that graph only.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SnapIndex {
    /// Runs `(link, first segment)`, in tree order: a run goes on for
    /// `RUN` segments or to the end of its link.
    runs: Vec<(u32, u32)>,
    /// Boxes, level by level: those of the runs, then those of the nodes
    /// above them, up to the root. Level `l` is
    /// `boxes[levels[l]..levels[l + 1]]`, and node `j` of level `l > 0`
    /// holds entries `FANOUT * j..` of level `l - 1`; the last level has a
    /// single entry.
    boxes: Vec<SmallBox>,
    levels: Vec<usize>,
}

/// Boxes are never NaN: built from coordinates, or checked when read.
impl Eq for SnapIndex {}

/// Where each level of the tree over `runs` runs starts in its boxes, runs
/// first, and where the last one ends.
fn levels_for(runs: usize) -> Vec<usize> {
    let mut levels = vec![0, runs];
    while levels[levels.len() - 1] - levels[levels.len() - 2] > 1 {
        let count = levels[levels.len() - 1] - levels[levels.len() - 2];
        levels.push(levels[levels.len() - 1] + count.div_ceil(FANOUT));
    }
    levels
}

/// Number of boxes in the tree over `runs` runs.
pub(crate) fn box_count(runs: usize) -> usize {
    *levels_for(runs).last().expect("at least two offsets")
}

/// Number of segments of link `link`.
fn segments(graph: &RoadGraph, link: u32) -> u32 {
    graph.link_points(link).len() as u32 + 1
}

/// The links routes can start and end on: not ferries.
fn roads(graph: &RoadGraph) -> impl Iterator<Item = u32> + '_ {
    (0..graph.num_links() as u32).filter(|&link| !graph.is_ferry(link))
}

/// The segments of the run of link `link` that starts at `k`.
fn run(graph: &RoadGraph, link: u32, k: u32) -> impl Iterator<Item = Segment> + '_ {
    let end = (k + RUN).min(segments(graph, link));
    let mut from = project(graph.link_point(link, k));
    (k..end).map(move |segment| {
        let to = project(graph.link_point(link, segment + 1));
        let from = std::mem::replace(&mut from, to);
        Segment {
            from,
            to,
            link,
            segment,
        }
    })
}

impl SnapIndex {
    /// Indexes every segment of every link of `graph` but ferries: routes
    /// neither start nor end on them.
    pub fn new(graph: &RoadGraph) -> Self {
        let mut found: Vec<(SmallBox, u32, u32)> = Vec::new();
        let mut all = EMPTY;
        for link in roads(graph) {
            for k in (0..segments(graph, link)).step_by(RUN as usize) {
                let b = run(graph, link, k).fold(EMPTY, |b, s| union(b, s.envelope()));
                all = union(all, b);
                found.push((shrink(b), link, k));
            }
        }
        // Boxes are rounded outward: a center can be just outside.
        let cell = |lo: f32, hi: f32, axis: usize| {
            let (from, to) = (all[axis], all[axis + 2]);
            let center = (f64::from(lo) + f64::from(hi)) / 2.0;
            if to > from {
                ((center - from) / (to - from) * 65535.0)
                    .round()
                    .clamp(0.0, 65535.0) as u32
            } else {
                0
            }
        };
        found.sort_by_cached_key(|&(b, link, k)| {
            (hilbert(cell(b[0], b[2], 0), cell(b[1], b[3], 1)), link, k)
        });
        let runs: Vec<(u32, u32)> = found.iter().map(|&(_, link, k)| (link, k)).collect();
        let levels = levels_for(runs.len());
        let mut boxes: Vec<SmallBox> = Vec::with_capacity(levels[levels.len() - 1]);
        boxes.extend(found.iter().map(|&(b, _, _)| b));
        drop(found);
        for level in levels.windows(3) {
            for start in (level[0]..level[1]).step_by(FANOUT) {
                let below = &boxes[start..(start + FANOUT).min(level[1])];
                let around = below.iter().fold(EMPTY, |b, c| union(b, widen(c)));
                boxes.push(shrink(around));
            }
        }
        debug_assert_eq!(boxes.len(), *levels.last().unwrap());
        Self {
            runs,
            boxes,
            levels,
        }
    }

    /// What [`Self::from_parts`] takes back: the runs `(link, first
    /// segment)` in tree order, and the boxes, level by level from the runs
    /// up (their number follows from that of the runs, see `box_count`).
    pub fn parts(&self) -> (&[(u32, u32)], &[[f32; 4]]) {
        (&self.runs, &self.boxes)
    }

    /// The index of `graph` from the parts [`Self::parts`] gave, checking
    /// that it holds every run of every link but ferries once and that the
    /// boxes are boxes. Whether they hold their contents is not checked:
    /// that would cost as much as building the index.
    pub fn from_parts(
        graph: &RoadGraph,
        runs: Vec<(u32, u32)>,
        boxes: Vec<[f32; 4]>,
    ) -> Result<Self, &'static str> {
        // Segments of link `l` are numbered from `start(l) = first(l) + l`,
        // first(l) being where its intermediate points start: a link with
        // p of them has p + 1 segments.
        let links = graph.num_links() as u32;
        let start = |link: u32| graph.link_points_start(link) as usize + link as usize;
        let expected: usize = roads(graph)
            .map(|link| segments(graph, link).div_ceil(RUN) as usize)
            .sum();
        if runs.len() != expected {
            return Err("the snapping index does not hold every segment");
        }
        let mut seen = vec![0u64; start(links).div_ceil(64)];
        for &(link, k) in &runs {
            if link >= links || k % RUN != 0 || k >= segments(graph, link) {
                return Err("the snapping index refers to an unknown segment");
            }
            if graph.is_ferry(link) {
                return Err("the snapping index holds a ferry");
            }
            let i = start(link) + k as usize;
            if seen[i / 64] & (1 << (i % 64)) != 0 {
                return Err("the snapping index holds a segment twice");
            }
            seen[i / 64] |= 1 << (i % 64);
        }
        let levels = levels_for(runs.len());
        if boxes.len() != *levels.last().expect("at least two offsets") {
            return Err("the snapping index has the wrong number of boxes");
        }
        if !boxes.iter().all(|b| b[0] <= b[2] && b[1] <= b[3]) {
            return Err("the snapping index holds an empty or invalid box");
        }
        Ok(Self {
            runs,
            boxes,
            levels,
        })
    }

    /// Closest point of every segment of `graph` (the graph the index was
    /// made for) to `c`, nearest segment first. The position along the
    /// segment is measured on the ground (times and distances are
    /// proportional to it), not in the projection.
    pub fn nearest<'a>(
        &'a self,
        graph: &'a RoadGraph,
        c: Coord,
    ) -> impl Iterator<Item = Snapped> + 'a {
        let p = project(c);
        // Searched best first: entries by distance (non-negative floats
        // order as their bits do), nodes before segments at equal distance.
        let mut queue: BinaryHeap<Reverse<(u64, Entry)>> = BinaryHeap::new();
        if !self.runs.is_empty() {
            let root = self.levels.len() - 2;
            let distance = box_distance_2(&self.boxes[self.levels[root]], &p);
            queue.push(Reverse((distance.to_bits(), Entry::Node(root as u32, 0))));
        }
        std::iter::from_fn(move || {
            while let Some(Reverse((_, entry))) = queue.pop() {
                match entry {
                    Entry::Segment(link, k) => {
                        return Some(snapped(c, &p, &Segment::of(graph, link, k)));
                    }
                    Entry::Node(0, j) => {
                        let (link, k) = self.runs[j as usize];
                        queue.extend(run(graph, link, k).map(|s| {
                            let entry = Entry::Segment(link, s.segment);
                            Reverse((s.distance_2(&p).to_bits(), entry))
                        }));
                    }
                    Entry::Node(level, j) => {
                        let below = level as usize - 1;
                        let (first, last) = (self.levels[below], self.levels[below + 1]);
                        let start = first + FANOUT * j as usize;
                        let end = (start + FANOUT).min(last);
                        for (i, b) in self.boxes[start..end].iter().enumerate() {
                            let distance = box_distance_2(b, &p);
                            let entry = Entry::Node(below as u32, (start + i - first) as u32);
                            queue.push(Reverse((distance.to_bits(), entry)));
                        }
                    }
                }
            }
            None
        })
    }
}

/// The point of `s` closest to `c` (`p` once projected).
fn snapped(c: Coord, p: &[f64; 2], s: &Segment) -> Snapped {
    let coord = unproject(s.at(s.fraction(p)));
    let from = unproject(s.from);
    let length = from.distance_m(unproject(s.to));
    let fraction = if length > 0.0 {
        (from.distance_m(coord) / length).min(1.0)
    } else {
        0.0
    };
    Snapped {
        link: s.link,
        position: LinkPosition {
            segment: s.segment,
            fraction,
        },
        coord,
        distance_m: c.distance_m(coord),
    }
}

/// Every segment `(link, segment)` of the roads of `graph`, nearest to `c`
/// first, by looking at all of them: what [`SnapIndex::nearest`] is tested
/// against.
#[cfg(test)]
pub(crate) fn scan(graph: &RoadGraph, c: Coord) -> Vec<(u32, u32)> {
    let p = project(c);
    let mut all: Vec<(u64, u32, u32)> = roads(graph)
        .flat_map(|link| (0..segments(graph, link)).map(move |k| (link, k)))
        .map(|(link, k)| {
            let distance = Segment::of(graph, link, k).distance_2(&p);
            (distance.to_bits(), link, k)
        })
        .collect();
    all.sort_unstable();
    all.into_iter().map(|(_, link, k)| (link, k)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_round_trips() {
        for (lat, lon) in [(43.7, 7.42), (51.08, 2.55), (41.36, 9.2), (48.85, -4.8)] {
            let c = Coord::from_degrees(lat, lon);
            let back = unproject(project(c));
            assert!((back.lat_e7 - c.lat_e7).abs() <= 1, "{c:?} {back:?}");
            assert!((back.lon_e7 - c.lon_e7).abs() <= 1, "{c:?} {back:?}");
        }
    }

    #[test]
    fn closest_point_of_a_segment() {
        let s = Segment {
            from: [0.0, 0.0],
            to: [10.0, 0.0],
            link: 0,
            segment: 0,
        };
        assert_eq!(s.fraction(&[2.5, 3.0]), 0.25);
        assert_eq!(s.fraction(&[-4.0, 1.0]), 0.0);
        assert_eq!(s.fraction(&[14.0, 1.0]), 1.0);
        assert_eq!(s.distance_2(&[2.5, 3.0]), 9.0);
        assert_eq!(s.distance_2(&[13.0, 4.0]), 25.0);
        let point = Segment {
            to: [0.0, 0.0],
            ..s
        };
        assert_eq!(point.fraction(&[3.0, 4.0]), 0.0);
        assert_eq!(point.distance_2(&[3.0, 4.0]), 25.0);
    }
}
