//! The road graph with node positions and edge geometry, and its file format.
//!
//! # File format (version 6)
//!
//! Little-endian throughout:
//!
//! | field | type |
//! |---|---|
//! | magic `RTFRGRPH` | 8 bytes |
//! | version | u32 |
//! | node count `n`, edge count `m`, link count `l`, geometry point count `g` | 4 × u32 |
//! | `first_out` | (n + 1) × u32 |
//! | `head`, `time_ms`, `distance_m` | 3 × m × u32 |
//! | node coordinates (lat, lon in 1e-7 degree) | n × 2 × i32 |
//! | edge geometry reference (`link << 1 \| reversed`) | m × u32 |
//! | `geometry_first` | (l + 1) × u32 |
//! | geometry points | g × 2 × i32 |
//! | costs at geometry points: time, distance (see `costs.rs`) | g × 2 × u32 |
//! | links with node penalties: count `p`, then link, first detail, penalty at `b`, at `a` | u32, p × 4 × u32 |
//! | their details, point by point: count `q`, then backward time, forward and backward penalty | u32, q × 3 × u32 |
//! | ferry links: count `f`, then the links in increasing order | u32, f × u32 |
//! | turn graph: state count `s`, turn count `t`, base state count `b` | 3 × u32 |
//! | turn graph `first_out` | (s + 1) × u32 |
//! | turn `head`, `time_ms`, `distance_m` | 3 × t × u32 |
//! | node-based edge of each state | s × u32 |
//! | role of each state: 1 start only, 2 end only, 3 both | s × u8 |
//! | contraction hierarchy: the states, highest rank first; edges refer to positions in this order | s × u32 |
//! | its edges toward higher ranks: count `c`, where those of each position start | u32, (s + 1) × u32 |
//! | their other end, time, distance and the node a shortcut goes over (see [`HalfEdge`]) | c × 4 × u32 |
//! | its edges from higher ranks | the same |
//! | snapping index: run count `k` | u32 |
//! | its runs of segments in tree order: link, first segment | k × 2 × u32 |
//! | its boxes, leaves first (count from `k`, see [`SnapIndex`]): min x, min y, max x, max y | 4 × f32 each |
//! | checksum of everything before (see [`Checksum`]) | u64 |
//!
//! Version 1 had no turn graph; version 2 had neither costs at geometry
//! points nor contraction hierarchy; version 3 had no snapping index and
//! a byte-by-byte FNV-1a checksum (1 GB/s at best: 4 s on France); version
//! 4 had no ferries; version 5 stored the edges of the hierarchy apart from
//! its lists, five numbers at every geometry point and every segment of the
//! snapping index.

use std::fmt;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

use routefr_core::checksum::{Checksum, HashingWriter};
use routefr_core::{
    ChError, ContractionHierarchy, Cost, EdgeLists, Graph, GraphError, HalfEdge, NodeId,
};

use crate::coord::Coord;
use crate::costs::{CostsOfLink, Detailed, LinkCosts, PointDetail};
use crate::snap::{self, SnapIndex};
use crate::turns::{InvalidTurnGraph, StateRole, TurnGraph};

const MAGIC: &[u8; 8] = b"RTFRGRPH";
const VERSION: u32 = 6;

/// Costs at an intermediate point of a link (a road piece between nodes
/// `a` and `b`). Node penalties (traffic signals, gates...) are paid on
/// entering a node; times are counted between `a` and just after passing
/// the point, penalty paid. They are 0 in a direction the link does not
/// allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ViaCost {
    /// Time from `a` to just after this point, travelling `a -> b`.
    pub forward_ms: u32,
    /// Time from this point to `a`, travelling `b -> a`.
    pub backward_ms: u32,
    /// Penalty paid at this point travelling `a -> b`.
    pub forward_penalty_ms: u32,
    /// Penalty paid at this point travelling `b -> a`.
    pub backward_penalty_ms: u32,
    /// Distance from `a`.
    pub distance_m: u32,
}

/// Node penalties a link pays at its ends: entering `b` travelling
/// `a -> b`, entering `a` travelling `b -> a` (0 if not allowed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EndPenalties {
    /// Penalty entering `b`, travelling `a -> b`, in milliseconds.
    pub b_forward_ms: u32,
    /// Penalty entering `a`, travelling `b -> a`, in milliseconds.
    pub a_backward_ms: u32,
}

/// A position on a link: on its segment `segment`, which joins its points
/// `segment` and `segment + 1`, counting `a` as point 0 and `b` as the last
/// one, at `fraction` (0 to 1) of the segment from its first point.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Default)]
pub struct LinkPosition {
    /// The segment.
    pub segment: u32,
    /// From 0 at its first point to 1 at its second.
    pub fraction: f64,
}

/// Shape of the edges: stored once per *link* (a road piece between two
/// nodes), shared by its two directions.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Geometry {
    /// Per edge, in CSR order: `link << 1 | reversed`.
    pub edge_link: Vec<u32>,
    /// Intermediate points of link `i` are `points[first[i]..first[i + 1]]`,
    /// from its `a` end (the tail of its forward edge) to its `b` end.
    pub first: Vec<u32>,
    /// Intermediate points of every link, in link order.
    pub points: Vec<Coord>,
    /// Costs at each point.
    pub costs: Vec<ViaCost>,
    /// Node penalties at the ends of each link.
    pub end_penalties: Vec<EndPenalties>,
    /// Links that are ferries (or car shuttle trains), in increasing order:
    /// routes cross them but do not start or end on them.
    pub ferry_links: Vec<u32>,
}

/// Times from the tail of an edge to positions on its link (see
/// [`RoadGraph::split_edge`]).
#[derive(Debug, Clone, Copy)]
pub(crate) struct EdgeTimes<'a> {
    costs: CostsOfLink<'a>,
    /// Number of intermediate points of the link.
    points: u32,
    reversed: bool,
    /// Time of the whole edge.
    total: u64,
}

/// Times on one segment of the link of an edge, measured from the `a` end
/// of the link: from there to just after the position travelling `a -> b`,
/// or from the position to `a` travelling `b -> a`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SegmentTimes {
    /// At the start and at the end of the segment, on its points.
    ends: [u64; 2],
    /// Between them: `after_start`, and `span` more over the segment.
    after_start: u64,
    span: u64,
    reversed: bool,
    total: u64,
}

impl EdgeTimes<'_> {
    /// Times on segment `k`, from point `k` (0 is `a`) to the next.
    pub fn on_segment(&self, k: u32) -> SegmentTimes {
        // Time and penalty at point `k`, in the direction of the edge.
        let point = |k: u32| -> (u64, u64) {
            let ends = self.costs.ends;
            let (time, penalty) = if k == 0 {
                (0, if self.reversed { ends.a_backward_ms } else { 0 })
            } else if k > self.points {
                let penalty = if self.reversed { 0 } else { ends.b_forward_ms };
                return (self.total, penalty.into());
            } else {
                let c = self.costs.at(k as usize - 1);
                if self.reversed {
                    (c.backward_ms, c.backward_penalty_ms)
                } else {
                    (c.forward_ms, c.forward_penalty_ms)
                }
            };
            (time.into(), penalty.into())
        };
        let ((t0, p0), (t1, p1)) = (point(k), point(k + 1));
        // The penalty of a point is paid by the part that passes it.
        let (after_start, before_end) = if self.reversed {
            (t0 + p0, t1)
        } else {
            (t0, t1.saturating_sub(p1))
        };
        SegmentTimes {
            ends: [t0, t1],
            after_start,
            span: before_end.saturating_sub(after_start),
            reversed: self.reversed,
            total: self.total,
        }
    }

    /// Time from the tail of the edge to `position`.
    pub fn before(&self, position: LinkPosition) -> u64 {
        self.on_segment(position.segment.min(self.points))
            .before(position.fraction)
    }
}

impl SegmentTimes {
    /// Time from the tail of the edge to `fraction` of the segment.
    pub fn before(&self, fraction: f64) -> u64 {
        let fraction = fraction.clamp(0.0, 1.0);
        let time = if fraction == 0.0 {
            self.ends[0]
        } else if fraction == 1.0 {
            self.ends[1]
        } else {
            self.after_start + part(self.span, fraction)
        };
        let time = time.min(self.total);
        if self.reversed {
            self.total - time
        } else {
            time
        }
    }
}

fn part(x: u64, fraction: f64) -> u64 {
    (x as f64 * fraction).round() as u64
}

/// A [`Geometry`] with its costs packed.
struct Shape {
    edge_link: Vec<u32>,
    first: Vec<u32>,
    points: Vec<Coord>,
    costs: LinkCosts,
    ferry_links: Vec<u32>,
}

/// Road graph: a node-based [`Graph`] with the position of each node and
/// the shape of each edge, the edge-based [`TurnGraph`] routes are
/// computed on, its contraction hierarchy, and the index points are
/// snapped with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoadGraph {
    graph: Graph,
    coords: Vec<Coord>,
    /// Per edge, in CSR order: `link << 1 | reversed`.
    edge_geometry: Vec<u32>,
    /// Geometry of link `i` is `geometry[geometry_first[i]..geometry_first[i + 1]]`.
    geometry_first: Vec<u32>,
    geometry: Vec<Coord>,
    costs: LinkCosts,
    /// In increasing order.
    ferry_links: Vec<u32>,
    turns: TurnGraph,
    ch: ContractionHierarchy,
    /// Derived: edges `a -> b` and `b -> a` of each link, `u32::MAX` if none.
    link_edges: Vec<[u32; 2]>,
    snap: SnapIndex,
}

/// Why a graph file could not be read.
#[derive(Debug)]
pub enum FormatError {
    /// The file could not be read.
    Io(io::Error),
    /// The file does not start like a graph file.
    NotAGraphFile,
    /// The file is a graph of another version of the format: import the extract again.
    UnsupportedVersion(u32),
    /// The file ends too early.
    Truncated,
    /// The file is damaged: its checksum does not match.
    ChecksumMismatch,
    /// The file holds an inconsistent graph.
    Invalid(String),
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::NotAGraphFile => write!(f, "not a routefr graph file"),
            Self::UnsupportedVersion(v) => {
                write!(
                    f,
                    "graph file version {v}, this build reads version {VERSION}"
                )
            }
            Self::Truncated => write!(f, "graph file is truncated"),
            Self::ChecksumMismatch => write!(f, "graph file is corrupted (checksum mismatch)"),
            Self::Invalid(reason) => write!(f, "invalid graph file: {reason}"),
        }
    }
}

impl std::error::Error for FormatError {}

impl From<io::Error> for FormatError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<GraphError> for FormatError {
    fn from(e: GraphError) -> Self {
        Self::Invalid(e.to_string())
    }
}

impl From<ChError> for FormatError {
    fn from(e: ChError) -> Self {
        Self::Invalid(e.to_string())
    }
}

impl From<InvalidTurnGraph> for FormatError {
    fn from(InvalidTurnGraph(reason): InvalidTurnGraph) -> Self {
        Self::Invalid(format!("turn graph: {reason}"))
    }
}

impl RoadGraph {
    /// Assembles a road graph, checking that the parts fit together, and
    /// builds its snapping index.
    pub fn from_parts(
        graph: Graph,
        coords: Vec<Coord>,
        geometry: Geometry,
        turns: TurnGraph,
        ch: ContractionHierarchy,
    ) -> Result<Self, FormatError> {
        let invalid = |reason: &str| Err(FormatError::Invalid(reason.to_owned()));
        let Geometry {
            edge_link,
            first,
            points,
            costs,
            end_penalties,
            ferry_links,
        } = geometry;
        if first.first() != Some(&0)
            || first.windows(2).any(|w| w[0] > w[1])
            || first[first.len() - 1] as usize != costs.len()
        {
            return invalid("one cost per geometry point expected");
        }
        if end_penalties.len() + 1 != first.len() {
            return invalid("end penalties for each link expected");
        }
        let mut directions = vec![[false; 2]; end_penalties.len()];
        for &g in &edge_link {
            let Some(link) = directions.get_mut((g >> 1) as usize) else {
                return invalid("an edge refers to an unknown link");
            };
            link[(g & 1) as usize] = true;
        }
        let packed = LinkCosts::new(&first, &costs, &end_penalties, |link| directions[link]);
        drop((costs, end_penalties, directions));
        let shape = Shape {
            edge_link,
            first,
            points,
            costs: packed,
            ferry_links,
        };
        let mut assembled = Self::assemble(graph, coords, shape, turns, ch)?;
        assembled.snap = SnapIndex::new(&assembled);
        Ok(assembled)
    }

    /// [`Self::from_parts`] with an empty snapping index.
    fn assemble(
        graph: Graph,
        coords: Vec<Coord>,
        shape: Shape,
        turns: TurnGraph,
        ch: ContractionHierarchy,
    ) -> Result<Self, FormatError> {
        let Shape {
            edge_link: edge_geometry,
            first: geometry_first,
            points: geometry,
            costs,
            ferry_links,
        } = shape;
        let invalid = |reason: &str| Err(FormatError::Invalid(reason.to_owned()));
        if coords.len() != graph.num_nodes() {
            return invalid("one coordinate per node expected");
        }
        if edge_geometry.len() != graph.num_edges() {
            return invalid("one geometry reference per edge expected");
        }
        if geometry_first.first() != Some(&0)
            || geometry_first.windows(2).any(|w| w[0] > w[1])
            || *geometry_first.last().unwrap_or(&0) as usize != geometry.len()
        {
            return invalid("geometry offsets are inconsistent");
        }
        let links = geometry_first.len() - 1;
        if ferry_links.windows(2).any(|w| w[0] >= w[1])
            || ferry_links.last().is_some_and(|&l| l as usize >= links)
        {
            return invalid("ferry links are not increasing link numbers");
        }
        let mut link_edges = vec![[u32::MAX; 2]; links];
        for (e, &g) in edge_geometry.iter().enumerate() {
            let Some(slot) = link_edges.get_mut((g >> 1) as usize) else {
                return invalid("an edge refers to an unknown link");
            };
            if slot[(g & 1) as usize] != u32::MAX {
                return invalid("two edges share a link and a direction");
            }
            slot[(g & 1) as usize] = e as u32;
        }
        for &[forward, backward] in &link_edges {
            if forward == u32::MAX && backward == u32::MAX {
                return invalid("a link has no edge");
            }
            if forward != u32::MAX && backward != u32::MAX {
                let (f, b) = (graph.edge(forward as usize), graph.edge(backward as usize));
                if graph.edge_tail(forward as usize) != b.to
                    || graph.edge_tail(backward as usize) != f.to
                    || f.distance_m != b.distance_m
                {
                    return invalid("the two directions of a link do not match");
                }
            }
        }
        if turns.num_road_edges() != graph.num_edges() {
            return invalid("the turn graph is for another graph");
        }
        if ch.num_nodes() != turns.graph().num_nodes() {
            return invalid("the contraction hierarchy is for another graph");
        }
        Ok(Self {
            graph,
            coords,
            edge_geometry,
            geometry_first,
            geometry,
            costs,
            ferry_links,
            turns,
            ch,
            link_edges,
            snap: SnapIndex::default(),
        })
    }

    /// Contraction hierarchy of the turn graph.
    pub fn ch(&self) -> &ContractionHierarchy {
        &self.ch
    }

    /// Number of links (road pieces whose two directions share a shape).
    pub fn num_links(&self) -> usize {
        self.geometry_first.len() - 1
    }

    /// Where the intermediate points of `link` start among all of them; for
    /// `link` = [`Self::num_links`], their total.
    pub fn link_points_start(&self, link: u32) -> u32 {
        self.geometry_first[link as usize]
    }

    /// Whether `link` is a ferry (or a car shuttle train): routes cross it
    /// but do not start or end on it.
    pub fn is_ferry(&self, link: u32) -> bool {
        self.ferry_links.binary_search(&link).is_ok()
    }

    /// The ferry links, in increasing order.
    pub fn ferry_links(&self) -> &[u32] {
        &self.ferry_links
    }

    /// Spatial index of the segments of the links that are not ferries.
    pub fn snap_index(&self) -> &SnapIndex {
        &self.snap
    }

    /// Link of edge `edge`, and whether the edge runs from its `b` end to
    /// its `a` end.
    pub fn edge_link(&self, edge: usize) -> (u32, bool) {
        let g = self.edge_geometry[edge];
        (g >> 1, g & 1 == 1)
    }

    /// Intermediate points of link `link`, from its `a` end.
    pub fn link_points(&self, link: u32) -> &[Coord] {
        let range = self.geometry_first[link as usize] as usize
            ..self.geometry_first[link as usize + 1] as usize;
        &self.geometry[range]
    }

    /// Costs at intermediate point `k` (from 0) of link `link`.
    pub fn via_cost(&self, link: u32, k: u32) -> ViaCost {
        self.costs_of(link).at(k as usize)
    }

    fn costs_of(&self, link: u32) -> CostsOfLink<'_> {
        let l = link as usize;
        let points = self.geometry_first[l] as usize..self.geometry_first[l + 1] as usize;
        self.costs
            .of(link, points, self.link_edges[l].map(|e| e != u32::MAX))
    }

    /// Edges of link `link`: `a -> b` and `b -> a`, if they exist.
    pub fn link_edges(&self, link: u32) -> [Option<usize>; 2] {
        self.link_edges[link as usize].map(|e| (e != u32::MAX).then_some(e as usize))
    }

    /// Nodes `a` and `b` of link `link`.
    pub fn link_nodes(&self, link: u32) -> (NodeId, NodeId) {
        let head = |e: u32| self.graph.edge(e as usize).to;
        match self.link_edges[link as usize] {
            // Two ways: each end is the head of an edge, no search needed.
            [f, b] if f != u32::MAX && b != u32::MAX => (head(b), head(f)),
            [f, _] if f != u32::MAX => (self.graph.edge_tail(f as usize), head(f)),
            [_, b] => (head(b), self.graph.edge_tail(b as usize)),
        }
    }

    /// Point `k` of link `link`: `a` for 0, then the intermediate points,
    /// then `b`.
    pub fn link_point(&self, link: u32, k: u32) -> Coord {
        let points = self.link_points(link);
        match k as usize {
            0 => self.coord(self.link_nodes(link).0),
            k if k <= points.len() => points[k - 1],
            _ => self.coord(self.link_nodes(link).1),
        }
    }

    /// Costs of the parts of edge `edge` before and after `position` (a
    /// position on the edge's link): from its tail to the position, and from
    /// the position to its head.
    ///
    /// Node penalties are paid where the nodes are, by the part that passes
    /// them; times and distances are interpolated along the segment. A
    /// penalty at the position itself (the position is on a node, or on an
    /// intermediate point that has one) is in the part before: as on the
    /// turn graph, a route pays the penalty of the node it ends on, not of
    /// the one it starts from. The two parts add up to the cost of the
    /// edge.
    pub fn split_edge(&self, edge: usize, position: LinkPosition) -> (Cost, Cost) {
        let times = self.edge_times(edge);
        let n = times.points;
        let e = self.graph.edge(edge);
        let total_distance = u64::from(e.distance_m);
        // Distance from `a` to point `k` (`a` is 0, `b` is n + 1).
        let point = |k: u32| match k {
            0 => 0,
            k if k > n => total_distance,
            k => u64::from(times.costs.at(k as usize - 1).distance_m),
        };
        let k = position.segment.min(n);
        let (d0, d1) = (point(k), point(k + 1));
        let along = part(d1.saturating_sub(d0), position.fraction.clamp(0.0, 1.0));
        let distance = (d0 + along).min(total_distance);
        let distance_before = if times.reversed {
            total_distance - distance
        } else {
            distance
        };
        let before_ms = times.on_segment(k).before(position.fraction);
        (
            Cost {
                time_ms: before_ms,
                distance_m: distance_before,
            },
            Cost {
                time_ms: u64::from(e.time_ms) - before_ms,
                distance_m: total_distance - distance_before,
            },
        )
    }

    /// Times along edge `edge`.
    pub(crate) fn edge_times(&self, edge: usize) -> EdgeTimes<'_> {
        let (link, reversed) = self.edge_link(edge);
        EdgeTimes {
            costs: self.costs_of(link),
            points: self.link_points(link).len() as u32,
            reversed,
            total: self.graph.edge(edge).time_ms.into(),
        }
    }

    /// The node-based graph: intersections and dead ends, joined by edges.
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// The edge-based graph: routes are computed on it.
    pub fn turns(&self) -> &TurnGraph {
        &self.turns
    }

    /// Position of every node.
    pub fn coords(&self) -> &[Coord] {
        &self.coords
    }

    /// Position of node `v`.
    pub fn coord(&self, v: NodeId) -> Coord {
        self.coords[v as usize]
    }

    /// Intermediate points of edge `edge`, in travel order, endpoints excluded.
    pub fn edge_geometry(&self, edge: usize) -> impl Iterator<Item = Coord> + '_ {
        let g = self.edge_geometry[edge];
        let link = (g >> 1) as usize;
        let reversed = g & 1 == 1;
        let points = &self.geometry
            [self.geometry_first[link] as usize..self.geometry_first[link + 1] as usize];
        let n = points.len();
        (0..n).map(move |i| points[if reversed { n - 1 - i } else { i }])
    }

    /// Full shape of a path given as nodes. Between two consecutive nodes,
    /// the cheapest edge is used, as Dijkstra does.
    ///
    /// # Panics
    /// If two consecutive nodes are not joined by an edge.
    pub fn path_geometry(&self, nodes: &[NodeId]) -> Vec<Coord> {
        let mut points: Vec<Coord> = nodes.first().map(|&v| self.coord(v)).into_iter().collect();
        for pair in nodes.windows(2) {
            let (u, v) = (pair[0], pair[1]);
            let edge = self
                .graph
                .out_edge_range(u)
                .filter(|&e| self.graph.edge(e).to == v)
                .min_by_key(|&e| {
                    let e = self.graph.edge(e);
                    (e.time_ms, e.distance_m)
                })
                .unwrap_or_else(|| panic!("no edge from {u} to {v}"));
            points.extend(self.edge_geometry(edge));
            points.push(self.coord(v));
        }
        points
    }

    /// Full shape of a route given as node-based edges.
    pub fn edges_geometry(&self, edges: &[u32]) -> Vec<Coord> {
        let mut points: Vec<Coord> = Vec::new();
        for (i, &e) in edges.iter().enumerate() {
            let e = e as usize;
            if i == 0 {
                let tail = self.graph.edge_tail(e);
                points.push(self.coord(tail));
            }
            points.extend(self.edge_geometry(e));
            points.push(self.coord(self.graph.edge(e).to));
        }
        points
    }

    /// The node closest to `c` (straight line), and its distance in meters.
    /// `None` for an empty graph.
    pub fn nearest_node(&self, c: Coord) -> Option<(NodeId, f64)> {
        self.coords
            .iter()
            .enumerate()
            .map(|(v, &p)| (v as NodeId, p.distance_m(c)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// Writes the graph in the binary format described in the module docs.
    pub fn write_to(&self, writer: impl Write) -> io::Result<()> {
        let mut w = HashingWriter {
            inner: writer,
            hash: Checksum::new(),
        };
        let count = |len: usize| u32::try_from(len).expect("sizes are checked at build time");
        w.write_all(MAGIC)?;
        for x in [
            VERSION,
            count(self.graph.num_nodes()),
            count(self.graph.num_edges()),
            count(self.geometry_first.len() - 1),
            count(self.geometry.len()),
        ] {
            w.write_all(&x.to_le_bytes())?;
        }
        write_u32s(&mut w, self.graph.first_out())?;
        write_u32s(&mut w, self.graph.heads())?;
        write_u32s(&mut w, self.graph.times_ms())?;
        write_u32s(&mut w, self.graph.distances_m())?;
        write_coords(&mut w, &self.coords)?;
        write_u32s(&mut w, &self.edge_geometry)?;
        write_u32s(&mut w, &self.geometry_first)?;
        write_coords(&mut w, &self.geometry)?;
        let (points, detailed, details) = self.costs.parts();
        write_records(&mut w, points.iter().copied())?;
        w.write_all(&count(detailed.len()).to_le_bytes())?;
        write_records(
            &mut w,
            detailed
                .iter()
                .map(|d| [d.link, d.first, d.ends.b_forward_ms, d.ends.a_backward_ms]),
        )?;
        w.write_all(&count(details.len()).to_le_bytes())?;
        write_records(
            &mut w,
            details
                .iter()
                .map(|d| [d.backward_ms, d.forward_penalty_ms, d.backward_penalty_ms]),
        )?;
        w.write_all(&count(self.ferry_links.len()).to_le_bytes())?;
        write_u32s(&mut w, &self.ferry_links)?;
        let turns = self.turns.graph();
        for x in [
            count(turns.num_nodes()),
            count(turns.num_edges()),
            self.turns.base_states(),
        ] {
            w.write_all(&x.to_le_bytes())?;
        }
        write_u32s(&mut w, turns.first_out())?;
        write_u32s(&mut w, turns.heads())?;
        write_u32s(&mut w, turns.times_ms())?;
        write_u32s(&mut w, turns.distances_m())?;
        write_u32s(&mut w, self.turns.state_edges())?;
        let roles: Vec<u8> = self.turns.roles().iter().map(|&r| r as u8).collect();
        w.write_all(&roles)?;
        let (nodes, up, down) = self.ch.parts();
        write_u32s(&mut w, nodes)?;
        for lists in [up, down] {
            w.write_all(&count(lists.edges.len()).to_le_bytes())?;
            write_u32s(&mut w, &lists.first)?;
            write_records(
                &mut w,
                lists
                    .edges
                    .iter()
                    .map(|e| [e.node, e.time_ms, e.distance_m, e.middle]),
            )?;
        }
        let (runs, boxes) = self.snap.parts();
        w.write_all(&count(runs.len()).to_le_bytes())?;
        write_records(&mut w, runs.iter().map(|&(link, k)| [link, k]))?;
        write_records(&mut w, boxes.iter().map(|b| b.map(f32::to_bits)))?;
        let hash = w.hash.finish();
        w.inner.write_all(&hash.to_le_bytes())?;
        w.inner.flush()
    }

    /// Reads a graph written by [`RoadGraph::write_to`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, FormatError> {
        Self::read_from(bytes, bytes.len() as u64)
    }

    /// Reads a graph written by [`RoadGraph::write_to`] from `reader`,
    /// which holds `len` bytes. The file is read once, straight into the
    /// graph's arrays: loading never needs room for a copy of the file.
    /// Sizes are checked against `len` before anything is allocated, and
    /// the checksum before the parts are checked and assembled.
    pub fn read_from(reader: impl Read, len: u64) -> Result<Self, FormatError> {
        let mut r = Reader {
            inner: reader,
            hash: Checksum::new(),
            left: len,
            buf: Vec::new(),
        };
        let mut magic = [0; MAGIC.len()];
        if len < MAGIC.len() as u64 || r.inner.read_exact(&mut magic).is_err() || &magic != MAGIC {
            return Err(FormatError::NotAGraphFile);
        }
        r.hash.update(&magic);
        // What follows the magic number, up to the checksum.
        r.left = len
            .checked_sub((MAGIC.len() + 8) as u64)
            .ok_or(FormatError::Truncated)?;
        let version = r.u32()?;
        if version != VERSION {
            return Err(FormatError::UnsupportedVersion(version));
        }
        let n = r.u32()? as usize;
        let m = r.u32()? as usize;
        let links = r.u32()? as usize;
        let g = r.u32()? as usize;
        let first_out = r.u32s(n.checked_add(1).ok_or(FormatError::Truncated)?)?;
        let head = r.u32s(m)?;
        let time_ms = r.u32s(m)?;
        let distance_m = r.u32s(m)?;
        let coords = r.coords(n)?;
        let edge_geometry = r.u32s(m)?;
        let geometry_first = r.u32s(links.checked_add(1).ok_or(FormatError::Truncated)?)?;
        let geometry = r.coords(g)?;
        let points = r.records(g, |c: [u32; 2]| c)?;
        let count = r.u32()? as usize;
        let detailed = r.records(count, |[link, first, b_forward_ms, a_backward_ms]| {
            Detailed {
                link,
                first,
                ends: EndPenalties {
                    b_forward_ms,
                    a_backward_ms,
                },
            }
        })?;
        let count = r.u32()? as usize;
        let details = r.records(
            count,
            |[backward_ms, forward_penalty_ms, backward_penalty_ms]| PointDetail {
                backward_ms,
                forward_penalty_ms,
                backward_penalty_ms,
            },
        )?;
        let ferry_count = r.u32()? as usize;
        let ferry_links = r.u32s(ferry_count)?;
        let states = r.u32()? as usize;
        let turn_count = r.u32()? as usize;
        let base_states = r.u32()?;
        let turn_first_out = r.u32s(states.checked_add(1).ok_or(FormatError::Truncated)?)?;
        let turn_head = r.u32s(turn_count)?;
        let turn_time = r.u32s(turn_count)?;
        let turn_distance = r.u32s(turn_count)?;
        let state_edge = r.u32s(states)?;
        let roles = r.read(states)?.to_vec();
        let ch_nodes = r.u32s(states)?;
        let mut lists = || -> Result<EdgeLists, FormatError> {
            let count = r.u32()? as usize;
            Ok(EdgeLists {
                first: r.u32s(states + 1)?,
                edges: r.records(count, |[node, time_ms, distance_m, middle]| HalfEdge {
                    node,
                    time_ms,
                    distance_m,
                    middle,
                })?,
            })
        };
        let (up, down) = (lists()?, lists()?);
        let run_count = r.u32()? as usize;
        let runs = r.records(run_count, |[link, k]: [u32; 2]| (link, k))?;
        let box_count = snap::box_count(run_count);
        let boxes = r.records(box_count, |b: [u32; 4]| b.map(f32::from_bits))?;
        if r.left != 0 {
            return Err(FormatError::Invalid("trailing bytes".to_owned()));
        }
        let mut expected = [0; 8];
        r.inner
            .read_exact(&mut expected)
            .map_err(|_| FormatError::Truncated)?;
        if r.hash.finish() != u64::from_le_bytes(expected) {
            return Err(FormatError::ChecksumMismatch);
        }

        let roles = roles
            .iter()
            .map(|&b| StateRole::from_byte(b))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| FormatError::Invalid("unknown state role".to_owned()))?;
        let graph = Graph::from_csr(first_out, head, time_ms, distance_m)?;
        let turn_graph = Graph::from_csr(turn_first_out, turn_head, turn_time, turn_distance)?;
        let turns = TurnGraph::from_parts(turn_graph, state_edge, roles, base_states, m)?;
        let ch = ContractionHierarchy::from_parts(ch_nodes, up, down)?;
        let invalid = |reason: &str| FormatError::Invalid(reason.to_owned());
        if geometry_first[0] != 0 || geometry_first.windows(2).any(|w| w[0] > w[1]) {
            return Err(invalid("geometry offsets are inconsistent"));
        }
        let costs =
            LinkCosts::from_parts(&geometry_first, points, detailed, details).map_err(invalid)?;
        let shape = Shape {
            edge_link: edge_geometry,
            first: geometry_first,
            points: geometry,
            costs,
            ferry_links,
        };
        let mut assembled = Self::assemble(graph, coords, shape, turns, ch)?;
        assembled.snap = SnapIndex::from_parts(&assembled, runs, boxes).map_err(invalid)?;
        Ok(assembled)
    }

    /// Saves the graph to `path`.
    pub fn save(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.write_to(BufWriter::new(File::create(path)?))
    }

    /// Loads a graph saved by [`RoadGraph::save`].
    pub fn load(path: impl AsRef<Path>) -> Result<Self, FormatError> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        Self::read_from(BufReader::with_capacity(1 << 20, file), len)
    }
}

fn write_u32s(w: &mut impl Write, values: &[u32]) -> io::Result<()> {
    let mut buf = Vec::with_capacity(4 * values.len().min(1 << 16));
    for chunk in values.chunks(1 << 16) {
        buf.clear();
        for v in chunk {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        w.write_all(&buf)?;
    }
    Ok(())
}

fn write_coords(w: &mut impl Write, coords: &[Coord]) -> io::Result<()> {
    write_records(w, coords.iter().map(|c| [c.lat_e7 as u32, c.lon_e7 as u32]))
}

/// Writes records of `K` u32 each, without gathering them first.
fn write_records<const K: usize>(
    w: &mut impl Write,
    records: impl Iterator<Item = [u32; K]>,
) -> io::Result<()> {
    const CHUNK: usize = 1 << 18;
    let mut buf = Vec::with_capacity(CHUNK + 4 * K);
    for record in records {
        for v in record {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        if buf.len() >= CHUNK {
            w.write_all(&buf)?;
            buf.clear();
        }
    }
    w.write_all(&buf)
}

/// Reads a graph file in one pass, hashing what it reads.
struct Reader<R> {
    inner: R,
    hash: Checksum,
    /// Bytes left before the checksum.
    left: u64,
    buf: Vec<u8>,
}

impl<R: Read> Reader<R> {
    /// The next `len` bytes, which must come before the checksum.
    fn read(&mut self, len: usize) -> Result<&[u8], FormatError> {
        if len as u64 > self.left {
            return Err(FormatError::Truncated);
        }
        self.buf.resize(len, 0);
        self.inner.read_exact(&mut self.buf).map_err(|e| {
            if e.kind() == io::ErrorKind::UnexpectedEof {
                FormatError::Truncated
            } else {
                FormatError::Io(e)
            }
        })?;
        self.hash.update(&self.buf);
        self.left -= len as u64;
        Ok(&self.buf)
    }

    fn u32(&mut self) -> Result<u32, FormatError> {
        Ok(u32::from_le_bytes(
            self.read(4)?.try_into().expect("4 bytes"),
        ))
    }

    /// `count` records of `K` u32 each, each turned into a `T` by `f`; read
    /// in chunks, so the bytes are never all held at once.
    fn records<T, const K: usize>(
        &mut self,
        count: usize,
        f: impl Fn([u32; K]) -> T,
    ) -> Result<Vec<T>, FormatError> {
        const CHUNK: usize = 1 << 16;
        let size = count.checked_mul(4 * K).ok_or(FormatError::Truncated)?;
        if size as u64 > self.left {
            return Err(FormatError::Truncated);
        }
        let mut out = Vec::with_capacity(count);
        while out.len() < count {
            let n = (count - out.len()).min(CHUNK);
            let bytes = self.read(4 * K * n)?;
            out.extend(
                bytes
                    .as_chunks::<4>()
                    .0
                    .as_chunks::<K>()
                    .0
                    .iter()
                    .map(|r| f(r.map(u32::from_le_bytes))),
            );
        }
        Ok(out)
    }

    fn u32s(&mut self, count: usize) -> Result<Vec<u32>, FormatError> {
        self.records(count, |[x]: [u32; 1]| x)
    }

    fn coords(&mut self, count: usize) -> Result<Vec<Coord>, FormatError> {
        self.records(count, |[lat, lon]: [u32; 2]| Coord {
            lat_e7: lat as i32,
            lon_e7: lon as i32,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use routefr_core::InputEdge;

    /// Turn graph allowing every turn but U-turns, at no extra cost.
    fn turns_of(graph: &Graph, edge_geometry: &[u32]) -> TurnGraph {
        let mut arcs = Vec::new();
        for e in 0..graph.num_edges() {
            let head = graph.edge(e).to;
            for f in graph.out_edge_range(head) {
                if edge_geometry[f] >> 1 != edge_geometry[e] >> 1 {
                    let target = graph.edge(f);
                    arcs.push(InputEdge {
                        from: e as NodeId,
                        to: f as NodeId,
                        time_ms: target.time_ms,
                        distance_m: target.distance_m,
                    });
                }
            }
        }
        let m = graph.num_edges();
        let g = Graph::from_edges(m, &arcs).unwrap();
        TurnGraph::from_parts(
            g,
            (0..m as u32).collect(),
            vec![StateRole::Both; m],
            m as u32,
            m,
        )
        .unwrap()
    }

    fn sample() -> RoadGraph {
        let graph = Graph::from_edges(
            3,
            &[
                InputEdge {
                    from: 0,
                    to: 1,
                    time_ms: 1000,
                    distance_m: 10,
                },
                InputEdge {
                    from: 1,
                    to: 0,
                    time_ms: 1000,
                    distance_m: 10,
                },
                InputEdge {
                    from: 1,
                    to: 2,
                    time_ms: 500,
                    distance_m: 7,
                },
            ],
        )
        .unwrap();
        let c = |lat, lon| Coord {
            lat_e7: lat,
            lon_e7: lon,
        };
        let turns = turns_of(&graph, &[0, 1, 2]);
        let ch = ContractionHierarchy::build(turns.graph()).unwrap();
        let cost = |forward_ms, backward_ms, distance_m| ViaCost {
            forward_ms,
            backward_ms,
            forward_penalty_ms: 0,
            backward_penalty_ms: 0,
            distance_m,
        };
        RoadGraph::from_parts(
            graph,
            vec![c(0, 0), c(0, 100), c(-5, 200)],
            Geometry {
                edge_link: vec![0, 1, 2],
                first: vec![0, 2, 2],
                points: vec![c(1, 30), c(2, 60)],
                costs: vec![cost(300, 300, 3), cost(600, 600, 6)],
                end_penalties: vec![EndPenalties::default(); 2],
                ferry_links: vec![1],
            },
            turns,
            ch,
        )
        .unwrap()
    }

    /// Nodes on a row, joined by two-way links of 0 to 40 random points:
    /// links of one segment, of several runs, and runs of every length.
    fn winding(rng: &mut impl FnMut(u32) -> u32) -> RoadGraph {
        const NODES: u32 = 12;
        let mut edges = Vec::new();
        for v in 1..NODES {
            for (from, to) in [(v - 1, v), (v, v - 1)] {
                edges.push(InputEdge {
                    from,
                    to,
                    time_ms: 1000,
                    distance_m: 100,
                });
            }
        }
        let graph = Graph::from_edges(NODES as usize, &edges).unwrap();
        // In CSR order, `v` has its edge back to `v - 1`, then to `v + 1`.
        let edge_link = (0..NODES)
            .flat_map(|v| {
                [
                    (v > 0).then(|| (v - 1) << 1 | 1),
                    (v + 1 < NODES).then_some(v << 1),
                ]
            })
            .flatten()
            .collect::<Vec<u32>>();
        let mut near = |x: u32| Coord {
            lat_e7: 488_000_000 + rng(40_000) as i32,
            lon_e7: 23_000_000 + (x * 20_000 + rng(40_000)) as i32,
        };
        let coords: Vec<Coord> = (0..NODES).map(&mut near).collect();
        let (mut first, mut points) = (vec![0], Vec::new());
        for link in 0..NODES - 1 {
            let count = [0, 1, 6, 7, 8, 9, 15, 16, 17, 33, 40][link as usize];
            points.extend((0..count).map(|_| near(link)));
            first.push(points.len() as u32);
        }
        let turns = turns_of(&graph, &edge_link);
        let ch = ContractionHierarchy::build(turns.graph()).unwrap();
        let geometry = Geometry {
            edge_link,
            costs: vec![ViaCost::default(); points.len()],
            end_penalties: vec![EndPenalties::default(); first.len() - 1],
            first,
            points,
            ferry_links: Vec::new(),
        };
        RoadGraph::from_parts(graph, coords, geometry, turns, ch).unwrap()
    }

    #[test]
    fn nearest_segments_match_a_scan_of_all_of_them() {
        let mut x = 88_172_645_463_325_252_u64;
        let mut rng = move |n: u32| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % u64::from(n)) as u32
        };
        for _ in 0..20 {
            let g = winding(&mut rng);
            let segments: usize = (0..g.num_links() as u32)
                .map(|l| g.link_points(l).len() + 1)
                .sum();
            for _ in 0..20 {
                let c = Coord {
                    lat_e7: 487_980_000 + rng(80_000) as i32,
                    lon_e7: 22_980_000 + rng(320_000) as i32,
                };
                let found: Vec<_> = g.snap_index().nearest(&g, c).collect();
                // Every segment once, nearest first, in a fixed order when
                // several are as near.
                let mut all: Vec<_> = found.iter().map(|s| (s.link, s.position.segment)).collect();
                all.sort_unstable();
                all.dedup();
                assert_eq!((found.len(), all.len()), (segments, segments));
                let scan = crate::snap::scan(&g, c);
                let order = found.iter().map(|s| (s.link, s.position.segment));
                assert!(order.eq(scan), "around {c:?}");
            }
            let (runs, boxes) = g.snap_index().parts();
            let mut twice = runs.to_vec();
            twice[0] = twice[1];
            assert!(SnapIndex::from_parts(&g, twice, boxes.to_vec()).is_err());
        }
    }

    #[test]
    fn round_trip_through_bytes() {
        let g = sample();
        let mut bytes = Vec::new();
        g.write_to(&mut bytes).unwrap();
        assert_eq!(RoadGraph::from_bytes(&bytes).unwrap(), g);
    }

    #[test]
    fn detects_damaged_files() {
        let mut bytes = Vec::new();
        sample().write_to(&mut bytes).unwrap();
        assert!(matches!(
            RoadGraph::from_bytes(b"something else"),
            Err(FormatError::NotAGraphFile)
        ));
        let mut flipped = bytes.clone();
        flipped[40] ^= 1;
        assert!(matches!(
            RoadGraph::from_bytes(&flipped),
            Err(FormatError::ChecksumMismatch)
        ));
        assert!(RoadGraph::from_bytes(&bytes[..bytes.len() - 1]).is_err());
        let mut older = bytes.clone();
        older[8] = 3;
        assert!(matches!(
            RoadGraph::from_bytes(&older),
            Err(FormatError::UnsupportedVersion(3))
        ));
    }

    #[test]
    fn snap_index_is_saved_and_checked() {
        let g = sample();
        let (runs, boxes) = g.snap_index().parts();
        let (runs, boxes) = (runs.to_vec(), boxes.to_vec());
        assert!(!runs.is_empty());
        assert_eq!(
            SnapIndex::from_parts(&g, runs.clone(), boxes.clone()).as_ref(),
            Ok(g.snap_index())
        );
        for k in [1, 8] {
            let mut unknown = runs.clone();
            unknown[0].1 = k;
            assert!(SnapIndex::from_parts(&g, unknown, boxes.clone()).is_err());
        }
        assert!(SnapIndex::from_parts(&g, runs[1..].to_vec(), boxes.clone()).is_err());
        // Link 1 is a ferry: not in the index, and refused there.
        assert!(runs.iter().all(|&(link, _)| link != 1));
        let mut ferry = runs.clone();
        ferry[0] = (1, 0);
        assert!(SnapIndex::from_parts(&g, ferry, boxes.clone()).is_err());
        let mut inverted = boxes.clone();
        inverted[0].swap(0, 2);
        inverted[0][0] += 1.0;
        assert!(SnapIndex::from_parts(&g, runs.clone(), inverted).is_err());
        assert!(SnapIndex::from_parts(&g, runs, boxes[1..].to_vec()).is_err());
    }

    #[test]
    fn geometry_follows_travel_direction() {
        let g = sample();
        let forward: Vec<_> = g.edge_geometry(0).map(|c| c.lon_e7).collect();
        let backward: Vec<_> = g.edge_geometry(1).map(|c| c.lon_e7).collect();
        assert_eq!(forward, vec![30, 60]);
        assert_eq!(backward, vec![60, 30]);
        let path: Vec<_> = g
            .path_geometry(&[0, 1, 2])
            .iter()
            .map(|c| c.lon_e7)
            .collect();
        assert_eq!(path, vec![0, 30, 60, 100, 200]);
        assert_eq!(g.path_geometry(&[2]).len(), 1);
        let route: Vec<_> = g.edges_geometry(&[0, 2]).iter().map(|c| c.lon_e7).collect();
        assert_eq!(route, vec![0, 30, 60, 100, 200]);
        assert!(g.edges_geometry(&[]).is_empty());
    }

    #[test]
    fn nearest_node() {
        let g = sample();
        let (v, _) = g
            .nearest_node(Coord {
                lat_e7: 0,
                lon_e7: 90,
            })
            .unwrap();
        assert_eq!(v, 1);
    }

    #[test]
    fn rejects_inconsistent_parts() {
        let g = sample();
        let parts_with = |edge_link: Vec<u32>, first: Vec<u32>, ferry_links: Vec<u32>| {
            RoadGraph::from_parts(
                g.graph.clone(),
                g.coords.clone(),
                Geometry {
                    edge_link,
                    first,
                    points: g.geometry.clone(),
                    costs: vec![g.via_cost(0, 0), g.via_cost(0, 1)],
                    end_penalties: vec![EndPenalties::default(); 2],
                    ferry_links,
                },
                g.turns.clone(),
                g.ch.clone(),
            )
        };
        let parts = |edge_link, first| parts_with(edge_link, first, Vec::new());
        assert!(parts(vec![0, 1], vec![0, 2, 2]).is_err());
        assert!(parts(vec![0, 1, 4], vec![0, 2, 2]).is_err());
        assert!(parts(vec![0, 1, 2], vec![0, 3, 2]).is_err());
        assert!(parts(vec![0, 1, 2], vec![0, 2, 2]).is_ok());
        assert!(parts_with(vec![0, 1, 2], vec![0, 2, 2], vec![0, 1]).is_ok());
        assert!(parts_with(vec![0, 1, 2], vec![0, 2, 2], vec![1, 0]).is_err());
        assert!(parts_with(vec![0, 1, 2], vec![0, 2, 2], vec![1, 1]).is_err());
        assert!(parts_with(vec![0, 1, 2], vec![0, 2, 2], vec![2]).is_err());
        let no_costs = RoadGraph::from_parts(
            g.graph.clone(),
            g.coords.clone(),
            Geometry {
                edge_link: vec![0, 1, 2],
                first: vec![0, 2, 2],
                points: g.geometry.clone(),
                costs: Vec::new(),
                end_penalties: vec![EndPenalties::default(); 2],
                ferry_links: Vec::new(),
            },
            g.turns.clone(),
            g.ch.clone(),
        );
        assert!(no_costs.is_err());
    }
}
