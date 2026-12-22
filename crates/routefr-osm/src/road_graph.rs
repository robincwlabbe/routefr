//! The road graph with node positions and edge geometry, and its file format.
//!
//! # File format (version 5)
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
//! | costs at geometry points (see [`ViaCost`]) | g × 5 × u32 |
//! | node penalties at link ends (see [`EndPenalties`]) | l × 2 × u32 |
//! | ferry links: count `f`, then the links in increasing order | u32, f × u32 |
//! | turn graph: state count `s`, turn count `t`, base state count `b` | 3 × u32 |
//! | turn graph `first_out` | (s + 1) × u32 |
//! | turn `head`, `time_ms`, `distance_m` | 3 × t × u32 |
//! | node-based edge of each state | s × u32 |
//! | role of each state: 1 start only, 2 end only, 3 both | s × u8 |
//! | contraction hierarchy: rank of each state | s × u32 |
//! | CH edge count `c` | u32 |
//! | CH edges: from, to, time, distance, first half, second half | c × 6 × u32 |
//! | snapping index: segment count `k` | u32 |
//! | its segments in tree order: link, segment | k × 2 × u32 |
//! | its boxes, leaves first (count from `k`, see [`SnapIndex`]): min x, min y, max x, max y | 4 × f32 each |
//! | checksum of everything before (see [`Checksum`]) | u64 |
//!
//! Version 1 had no turn graph; version 2 had neither costs at geometry
//! points nor contraction hierarchy; version 3 had no snapping index and
//! a byte-by-byte FNV-1a checksum (1 GB/s at best: 4 s on France); version
//! 4 had no ferries.

use std::fmt;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

use routefr_core::checksum::{Checksum, HashingWriter};
use routefr_core::{ChEdge, ChError, ContractionHierarchy, Cost, Graph, GraphError, NodeId};

use crate::coord::Coord;
use crate::snap::{self, SnapIndex};
use crate::turns::{InvalidTurnGraph, StateRole, TurnGraph};

const MAGIC: &[u8; 8] = b"RTFRGRPH";
const VERSION: u32 = 5;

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
    geometry_costs: Vec<ViaCost>,
    end_penalties: Vec<EndPenalties>,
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
        let mut assembled = Self::assemble(graph, coords, geometry, turns, ch)?;
        assembled.snap = SnapIndex::new(&assembled);
        Ok(assembled)
    }

    /// [`Self::from_parts`] with an empty snapping index.
    fn assemble(
        graph: Graph,
        coords: Vec<Coord>,
        geometry: Geometry,
        turns: TurnGraph,
        ch: ContractionHierarchy,
    ) -> Result<Self, FormatError> {
        let Geometry {
            edge_link: edge_geometry,
            first: geometry_first,
            points: geometry,
            costs: geometry_costs,
            end_penalties,
            ferry_links,
        } = geometry;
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
        if geometry_costs.len() != geometry.len() {
            return invalid("one cost per geometry point expected");
        }
        if end_penalties.len() + 1 != geometry_first.len() {
            return invalid("end penalties for each link expected");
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
            geometry_costs,
            end_penalties,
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

    /// Intermediate points of link `link` from its `a` end, with their costs.
    pub fn link_points(&self, link: u32) -> (&[Coord], &[ViaCost]) {
        let range = self.geometry_first[link as usize] as usize
            ..self.geometry_first[link as usize + 1] as usize;
        (&self.geometry[range.clone()], &self.geometry_costs[range])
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
        let (points, _) = self.link_points(link);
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
        let (link, reversed) = self.edge_link(edge);
        let (_, costs) = self.link_points(link);
        let n = costs.len() as u32;
        let [forward, backward] = self.link_edges(link);
        let time = |e: Option<usize>| e.map_or(0, |e| u64::from(self.graph.edge(e).time_ms));
        let (total_forward, total_backward) = (time(forward), time(backward));
        let e = self.graph.edge(edge);
        let total_distance = u64::from(e.distance_m);
        let ends = self.end_penalties[link as usize];
        // Point k (`a` is 0, `b` is n + 1) as: time from `a` to just after
        // it travelling `a -> b`, penalty paid there; time from it to `a`
        // travelling `b -> a`, penalty paid there; distance from `a`.
        let point = |k: u32| -> [u64; 5] {
            if k == 0 {
                [0, 0, 0, u64::from(ends.a_backward_ms), 0]
            } else if k > n {
                let b = u64::from(ends.b_forward_ms);
                [total_forward, b, total_backward, 0, total_distance]
            } else {
                let c = costs[k as usize - 1];
                [
                    c.forward_ms,
                    c.forward_penalty_ms,
                    c.backward_ms,
                    c.backward_penalty_ms,
                    c.distance_m,
                ]
                .map(u64::from)
            }
        };
        let k = position.segment.min(n);
        let fraction = position.fraction.clamp(0.0, 1.0);
        let part = |x: u64| (x as f64 * fraction).round() as u64;
        let [f0, _, b0, pb0, d0] = point(k);
        let [f1, pf1, b1, _, d1] = point(k + 1);
        let distance = (d0 + part(d1.saturating_sub(d0))).min(total_distance);
        // The point the position is on, if any.
        let on = if fraction == 0.0 {
            Some(point(k))
        } else if fraction == 1.0 {
            Some(point(k + 1))
        } else {
            None
        };
        let total_time = u64::from(e.time_ms);
        let (before_ms, after_ms) = if reversed {
            // From the position to `a`, its penalty excluded.
            let to_a = match on {
                Some([_, _, b, _, _]) => b,
                None => b0 + pb0 + part(b1.saturating_sub(b0 + pb0)),
            };
            let to_a = to_a.min(total_time);
            (total_time - to_a, to_a)
        } else {
            // From `a` to just after the position, its penalty included.
            let a_to = match on {
                Some([f, _, _, _, _]) => f,
                None => f0 + part(f1.saturating_sub(pf1 + f0)),
            };
            let a_to = a_to.min(total_time);
            (a_to, total_time - a_to)
        };
        let distance_before = if reversed {
            total_distance - distance
        } else {
            distance
        };
        (
            Cost {
                time_ms: before_ms,
                distance_m: distance_before,
            },
            Cost {
                time_ms: after_ms,
                distance_m: total_distance - distance_before,
            },
        )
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
        write_records(
            &mut w,
            self.geometry_costs.iter().map(|c| {
                [
                    c.forward_ms,
                    c.backward_ms,
                    c.forward_penalty_ms,
                    c.backward_penalty_ms,
                    c.distance_m,
                ]
            }),
        )?;
        write_records(
            &mut w,
            self.end_penalties
                .iter()
                .map(|p| [p.b_forward_ms, p.a_backward_ms]),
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
        write_u32s(&mut w, self.ch.rank())?;
        w.write_all(&count(self.ch.edges().len()).to_le_bytes())?;
        write_records(
            &mut w,
            self.ch
                .edges()
                .iter()
                .map(|e| [e.from, e.to, e.time_ms, e.distance_m, e.first, e.second]),
        )?;
        let (segments, boxes) = self.snap.parts();
        w.write_all(&count(segments.len()).to_le_bytes())?;
        write_records(&mut w, segments.iter().map(|&(link, k)| [link, k]))?;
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
        let geometry_costs = r.records(g, |c: [u32; 5]| ViaCost {
            forward_ms: c[0],
            backward_ms: c[1],
            forward_penalty_ms: c[2],
            backward_penalty_ms: c[3],
            distance_m: c[4],
        })?;
        let end_penalties = r.records(links, |p: [u32; 2]| EndPenalties {
            b_forward_ms: p[0],
            a_backward_ms: p[1],
        })?;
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
        let rank = r.u32s(states)?;
        let ch_count = r.u32()? as usize;
        let ch_edges = r.records(ch_count, |e: [u32; 6]| ChEdge {
            from: e[0],
            to: e[1],
            time_ms: e[2],
            distance_m: e[3],
            first: e[4],
            second: e[5],
        })?;
        let segment_count = r.u32()? as usize;
        let segments = r.records(segment_count, |[link, k]: [u32; 2]| (link, k))?;
        let boxes = r.records(snap::box_count(segment_count), |b: [u32; 4]| {
            b.map(f32::from_bits)
        })?;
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
        let ch = ContractionHierarchy::from_parts(rank, ch_edges)?;
        let mut assembled = Self::assemble(
            graph,
            coords,
            Geometry {
                edge_link: edge_geometry,
                first: geometry_first,
                points: geometry,
                costs: geometry_costs,
                end_penalties,
                ferry_links,
            },
            turns,
            ch,
        )?;
        assembled.snap = SnapIndex::from_parts(&assembled, segments, boxes)
            .map_err(|reason| FormatError::Invalid(reason.to_owned()))?;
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
        let (segments, boxes) = g.snap_index().parts();
        let (segments, boxes) = (segments.to_vec(), boxes.to_vec());
        assert!(!segments.is_empty());
        assert_eq!(
            SnapIndex::from_parts(&g, segments.clone(), boxes.clone()).as_ref(),
            Ok(g.snap_index())
        );
        let mut twice = segments.clone();
        twice[0] = twice[1];
        assert!(SnapIndex::from_parts(&g, twice, boxes.clone()).is_err());
        let mut unknown = segments.clone();
        unknown[0].1 = 1000;
        assert!(SnapIndex::from_parts(&g, unknown, boxes.clone()).is_err());
        assert!(SnapIndex::from_parts(&g, segments[1..].to_vec(), boxes.clone()).is_err());
        // Link 1 is a ferry: not in the index, and refused there.
        assert!(segments.iter().all(|&(link, _)| link != 1));
        let mut ferry = segments.clone();
        ferry[0] = (1, 0);
        assert!(SnapIndex::from_parts(&g, ferry, boxes.clone()).is_err());
        let mut inverted = boxes.clone();
        inverted[0].swap(0, 2);
        inverted[0][0] += 1.0;
        assert!(SnapIndex::from_parts(&g, segments.clone(), inverted).is_err());
        assert!(SnapIndex::from_parts(&g, segments, boxes[1..].to_vec()).is_err());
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
                    costs: g.geometry_costs.clone(),
                    end_penalties: g.end_penalties.clone(),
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
                end_penalties: g.end_penalties.clone(),
                ferry_links: Vec::new(),
            },
            g.turns.clone(),
            g.ch.clone(),
        );
        assert!(no_costs.is_err());
    }
}
