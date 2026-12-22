//! Snapping coordinates to the road network: an R-tree of the segments of
//! every link, in a conformal projection.
//!
//! The tree is packed once and never changes: segments sorted along a
//! Hilbert curve, grouped by `FANOUT` into leaves, leaves grouped the same
//! way into the level above, and so on. It stores only which segment each
//! entry is (8 bytes) and one box per node (16 bytes, so about 5 bytes per
//! segment), in flat arrays. Segment ends are projected again from the
//! graph when a search reaches them.
//!
//! The index is built at import and saved with the graph
//! ([`SnapIndex::parts`], [`SnapIndex::from_parts`]): building it takes
//! seconds on France, reading it a fraction of that.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use crate::coord::Coord;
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

/// Position of `(x, y)` along a Hilbert curve over a 2^16 × 2^16 grid.
fn hilbert(mut x: u32, mut y: u32) -> u64 {
    const N: u32 = 1 << 16;
    let mut d = 0u64;
    let mut s = N / 2;
    while s > 0 {
        let rx = u32::from(x & s > 0);
        let ry = u32::from(y & s > 0);
        d += u64::from(s) * u64::from(s) * u64::from((3 * rx) ^ ry);
        if ry == 0 {
            if rx == 1 {
                x = N - 1 - x;
                y = N - 1 - y;
            }
            std::mem::swap(&mut x, &mut y);
        }
        s /= 2;
    }
    d
}

/// What a search has queued: a node of the tree (its level, 0 for leaves,
/// and its index there) or a segment (its index in the sorted order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Entry {
    Node(u32, u32),
    Segment(u32),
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
    /// Segments `(link, segment)`, in tree order.
    segments: Vec<(u32, u32)>,
    /// Boxes of the nodes, level by level from the leaves up: the nodes of
    /// level `l` are `boxes[levels[l]..levels[l + 1]]`. Node `j` of level
    /// `l` holds entries `FANOUT * j..` of level `l - 1` (segments for the
    /// leaves); the last level has a single node, the root.
    boxes: Vec<SmallBox>,
    levels: Vec<usize>,
}

/// Boxes are never NaN: built from coordinates, or checked when read.
impl Eq for SnapIndex {}

/// Where each level of the tree over `segments` segments starts in its
/// boxes, leaves first, and where the last one ends.
fn levels_for(segments: usize) -> Vec<usize> {
    let mut levels = vec![0, segments.div_ceil(FANOUT)];
    while levels[levels.len() - 1] - levels[levels.len() - 2] > 1 {
        let count = levels[levels.len() - 1] - levels[levels.len() - 2];
        levels.push(levels[levels.len() - 1] + count.div_ceil(FANOUT));
    }
    levels
}

/// Number of boxes in the tree over `segments` segments.
pub(crate) fn box_count(segments: usize) -> usize {
    *levels_for(segments).last().expect("at least two offsets")
}

impl SnapIndex {
    /// Indexes every segment of every link of `graph` but ferries: routes
    /// neither start nor end on them.
    pub fn new(graph: &RoadGraph) -> Self {
        // Centers of the segments, and the box around all of them.
        let mut centers = Vec::new();
        let mut all = EMPTY;
        for link in 0..graph.num_links() as u32 {
            if graph.is_ferry(link) {
                continue;
            }
            let last = graph.link_points(link).0.len() as u32 + 1;
            let mut from = project(graph.link_point(link, 0));
            for k in 0..last {
                let to = project(graph.link_point(link, k + 1));
                let center = [(from[0] + to[0]) / 2.0, (from[1] + to[1]) / 2.0];
                all = union(all, [center[0], center[1], center[0], center[1]]);
                centers.push((center, link, k));
                from = to;
            }
        }
        let cell = |v: f64, lo: f64, hi: f64| {
            if hi > lo {
                ((v - lo) / (hi - lo) * 65535.0).round() as u32
            } else {
                0
            }
        };
        let mut keyed: Vec<(u64, u32, u32)> = centers
            .iter()
            .map(|&(c, link, k)| {
                let key = hilbert(cell(c[0], all[0], all[2]), cell(c[1], all[1], all[3]));
                (key, link, k)
            })
            .collect();
        drop(centers);
        keyed.sort_unstable();
        let segments: Vec<(u32, u32)> = keyed.iter().map(|&(_, link, k)| (link, k)).collect();
        drop(keyed);

        // Leaves, then each level above, until a single root.
        let mut boxes: Vec<SmallBox> = segments
            .chunks(FANOUT)
            .map(|chunk| {
                shrink(chunk.iter().fold(EMPTY, |b, &(link, k)| {
                    union(b, Segment::of(graph, link, k).envelope())
                }))
            })
            .collect();
        let levels = levels_for(segments.len());
        for level in levels.windows(3) {
            let above: Vec<SmallBox> = boxes[level[0]..level[1]]
                .chunks(FANOUT)
                .map(|chunk| shrink(chunk.iter().fold(EMPTY, |b, c| union(b, widen(c)))))
                .collect();
            boxes.extend(above);
        }
        debug_assert_eq!(boxes.len(), *levels.last().unwrap());
        Self {
            segments,
            boxes,
            levels,
        }
    }

    /// What [`Self::from_parts`] takes back: the segments `(link, segment)`
    /// in tree order, and the boxes of the nodes, level by level from the
    /// leaves up (their number follows from that of the segments, see
    /// `box_count`).
    pub fn parts(&self) -> (&[(u32, u32)], &[[f32; 4]]) {
        (&self.segments, &self.boxes)
    }

    /// The index of `graph` from the parts [`Self::parts`] gave, checking
    /// that it holds every segment of every link but ferries once and that
    /// the boxes are boxes. Whether they hold their contents is not checked: that
    /// would cost as much as building the index.
    pub fn from_parts(
        graph: &RoadGraph,
        segments: Vec<(u32, u32)>,
        boxes: Vec<[f32; 4]>,
    ) -> Result<Self, &'static str> {
        // Segments of link `l` are numbered from `start(l) = first(l) + l`,
        // first(l) being where its intermediate points start: a link with
        // p of them has p + 1 segments.
        let links = graph.num_links() as u32;
        let start = |link: u32| graph.link_points_start(link) as usize + link as usize;
        let total = start(links);
        let ferry_segments: usize = graph
            .ferry_links()
            .iter()
            .map(|&l| start(l + 1) - start(l))
            .sum();
        if segments.len() != total - ferry_segments {
            return Err("the snapping index does not hold every segment");
        }
        let mut seen = vec![0u64; total.div_ceil(64)];
        for &(link, k) in &segments {
            if link >= links || k as usize >= start(link + 1) - start(link) {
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
        let levels = levels_for(segments.len());
        if boxes.len() != *levels.last().expect("at least two offsets") {
            return Err("the snapping index has the wrong number of boxes");
        }
        if !boxes.iter().all(|b| b[0] <= b[2] && b[1] <= b[3]) {
            return Err("the snapping index holds an empty or invalid box");
        }
        Ok(Self {
            segments,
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
        if !self.segments.is_empty() {
            let root = self.levels.len() - 2;
            let distance = box_distance_2(&self.boxes[self.levels[root]], &p);
            queue.push(Reverse((distance.to_bits(), Entry::Node(root as u32, 0))));
        }
        std::iter::from_fn(move || {
            while let Some(Reverse((_, entry))) = queue.pop() {
                match entry {
                    Entry::Segment(i) => {
                        let (link, k) = self.segments[i as usize];
                        return Some(snapped(c, &p, &Segment::of(graph, link, k)));
                    }
                    Entry::Node(0, j) => {
                        let start = FANOUT * j as usize;
                        let end = (start + FANOUT).min(self.segments.len());
                        for (i, &(link, k)) in self.segments[start..end].iter().enumerate() {
                            let distance = Segment::of(graph, link, k).distance_2(&p);
                            let entry = Entry::Segment((start + i) as u32);
                            queue.push(Reverse((distance.to_bits(), entry)));
                        }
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
