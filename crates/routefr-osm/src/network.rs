//! Builds the compacted road graph and its turn graph from the roads read
//! in OSM.
//!
//! 1. Each way is cut into *links* at its intersections (nodes used more than
//!    once, or way ends), and at the nodes turn restrictions rely on. Travel
//!    time and length are rounded on cumulative values along the way, so the
//!    sum over a way's segments stays within one unit of the exact value.
//! 2. Links meeting at a node of degree 2 with matching directions are merged:
//!    only real intersections and dead ends stay nodes. The nodes merged away
//!    are kept as the geometry of the link.
//! 3. Only the largest strongly connected component is kept.
//! 4. The edge-based graph is built on top: one state per directed edge, one
//!    arc per allowed turn, costing the edge entered plus the turn
//!    ([`crate::turns`]). Its largest strongly connected component is kept.
//!
//! Node penalties (traffic signals, gates...) are paid when entering the
//! node, except at the dead ends of the final graph: a dead end cannot be
//! passed through, and routes ending there should not pay. Since dead ends
//! are only known at the end, the structure is built once, then the weights
//! are computed again without those penalties.
//!
//! Turn costs and rules only depend on the network as read (roads meeting at
//! a node, directions of the roads measured along the OSM ways), never on
//! how links were cut. Merging only adds integer weights at nodes where no
//! turn is possible, so shortest paths between the nodes that remain are
//! exactly those of the uncompacted segment graph ([`reference_graph`]).

use std::collections::HashMap;
use std::fmt;
use std::ops::Add;

use routefr_core::{
    ChError, ContractionHierarchy, Graph, GraphError, InputEdge, NodeId,
    strongly_connected_components,
};

use crate::coord::{Coord, along_curve};
use crate::profile::{NodeRules, WayRules};
use crate::road_graph::{EndPenalties, Geometry, RoadGraph, ViaCost};
use crate::turns::{
    BEARING_LOOKAHEAD_M, Junction, LinkEnds, ROUNDABOUT_LOOKAHEAD_M, RestrictionKind, TurnGraph,
    TurnInput, TurnRestriction, TurnStats, build_turn_graph, road_heading, routable_turn_states,
};

/// Roads read from OSM, before graph construction. Nodes are numbered
/// densely: `coords` and `node_rules` have one entry per node referenced by
/// a way.
#[derive(Debug, Clone, Default)]
pub struct OsmRoads {
    /// Position of each node; `None` if the node is missing from the extract.
    pub coords: Vec<Option<Coord>>,
    /// Barriers and penalties of each node.
    pub node_rules: Vec<NodeRules>,
    /// The ways a car can use.
    pub ways: Vec<RoadWay>,
    /// Turn restrictions for cars.
    pub restrictions: Vec<TurnRestriction>,
    /// Restriction relations for cars that could not be used: members
    /// missing or not drivable, via part not at the ends of the ways...
    pub skipped_restrictions: usize,
}

/// A way a car can use.
#[derive(Debug, Clone)]
pub struct RoadWay {
    /// Dense node indices, in way order.
    pub nodes: Vec<u32>,
    /// Directions, speeds and kind of the way.
    pub rules: WayRules,
}

/// Counts reported by [`build_road_graph`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BuildStats {
    /// Ways read.
    pub ways: usize,
    /// Node references of those ways.
    pub way_nodes: usize,
    /// References to nodes missing from the extract.
    pub missing_nodes: usize,
    /// Nodes closed to cars (barriers).
    pub blocked_nodes: usize,
    /// Nodes (intersections and dead ends) before keeping the largest component.
    pub nodes_before_scc: usize,
    /// Strongly connected components found.
    pub components: usize,
    /// Share of the road nodes (intersections and geometry) in the largest
    /// component.
    pub largest_component_share: f64,
    /// Nodes of the graph: intersections and dead ends.
    pub nodes: usize,
    /// Directed edges of the graph.
    pub edges: usize,
    /// Intermediate points of the edges' shapes.
    pub geometry_points: usize,
    /// Links that are ferries or car shuttle trains.
    pub ferry_links: usize,
    /// Turn restrictions read, and how many of them apply to the graph.
    pub restrictions: usize,
    /// See [`Self::restrictions`].
    pub restrictions_applied: usize,
    /// Counts of the turn graph.
    pub turns: TurnStats,
}

/// The compacted graph, its statistics, and for each graph node the dense
/// index of the OSM node it comes from.
#[derive(Debug, Clone)]
pub struct Built {
    /// The road graph.
    pub graph: RoadGraph,
    /// What was read and built.
    pub stats: BuildStats,
    /// Dense index of the OSM node of each graph node.
    pub origin: Vec<u32>,
    /// Dense indices of the dead ends whose node penalty was dropped.
    pub penalty_free: Vec<u32>,
    /// Dense indices of the nodes left with a single way out once the other
    /// components were removed: U-turns are allowed there.
    pub new_dead_ends: Vec<u32>,
}

/// Why a graph could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildError {
    /// A merged edge is longer or slower than a `u32` can hold.
    EdgeTooLong,
    /// More geometry points than a `u32` can count.
    TooLarge,
    /// The node-based graph could not be built.
    Graph(GraphError),
    /// The turn graph could not be built.
    Turns(&'static str),
    /// The contraction failed.
    Contraction(ChError),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EdgeTooLong => write!(f, "an edge exceeds u32 milliseconds or meters"),
            Self::TooLarge => write!(f, "more geometry points than u32 can count"),
            Self::Graph(e) => write!(f, "{e}"),
            Self::Turns(e) => write!(f, "turn graph: {e}"),
            Self::Contraction(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for BuildError {}

impl From<GraphError> for BuildError {
    fn from(e: GraphError) -> Self {
        Self::Graph(e)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Weight {
    time_ms: u64,
    distance_m: u64,
}

impl Add for Weight {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self {
            time_ms: self.time_ms + other.time_ms,
            distance_m: self.distance_m + other.distance_m,
        }
    }
}

/// A time or a distance as the `u32` the graph stores.
fn narrow(x: u64) -> Result<u32, BuildError> {
    u32::try_from(x).map_err(|_| BuildError::EdgeTooLong)
}

/// End penalties seen from the other end.
fn reversed(p: EndPenalties) -> EndPenalties {
    EndPenalties {
        b_forward_ms: p.a_backward_ms,
        a_backward_ms: p.b_forward_ms,
    }
}

/// The fixed part of a link, a road piece between nodes `a` and `b`; its
/// intermediate nodes are kept by [`Links`].
#[derive(Debug, Clone, Copy)]
struct LinkHead {
    a: u32,
    b: u32,
    /// Node penalties paid at the ends.
    end_penalties: EndPenalties,
    /// Time of `a -> b`, if allowed.
    forward_ms: Option<u32>,
    /// Time of `b -> a`, if allowed.
    backward_ms: Option<u32>,
    /// Length from end to end.
    distance_m: u32,
    ends: LinkEnds,
}

/// A list of links. Their intermediate nodes, and the costs at those nodes
/// ([`ViaCost`]: 0 in a direction the link does not allow), are stored end
/// to end rather than in lists of their own: there are millions of links,
/// most with a few intermediate nodes.
#[derive(Debug, Clone)]
struct Links {
    heads: Vec<LinkHead>,
    /// Intermediate nodes of link `i` are `via[first[i]..first[i + 1]]`,
    /// from `a` to `b`.
    first: Vec<u32>,
    via: Vec<u32>,
    /// Costs at each intermediate node.
    costs: Vec<ViaCost>,
}

/// A link of [`Links`].
#[derive(Debug, Clone, Copy)]
struct Link<'a> {
    a: u32,
    b: u32,
    end_penalties: EndPenalties,
    forward_ms: Option<u32>,
    backward_ms: Option<u32>,
    distance_m: u32,
    ends: LinkEnds,
    via: &'a [u32],
    costs: &'a [ViaCost],
}

impl Links {
    fn new() -> Self {
        Self {
            heads: Vec::new(),
            first: vec![0],
            via: Vec::new(),
            costs: Vec::new(),
        }
    }

    fn len(&self) -> usize {
        self.heads.len()
    }

    fn get(&self, i: usize) -> Link<'_> {
        let h = self.heads[i];
        let range = self.first[i] as usize..self.first[i + 1] as usize;
        Link {
            a: h.a,
            b: h.b,
            end_penalties: h.end_penalties,
            forward_ms: h.forward_ms,
            backward_ms: h.backward_ms,
            distance_m: h.distance_m,
            ends: h.ends,
            via: &self.via[range.clone()],
            costs: &self.costs[range],
        }
    }

    fn iter(&self) -> impl Iterator<Item = Link<'_>> {
        (0..self.len()).map(|i| self.get(i))
    }

    /// Adds an intermediate node to the link being built.
    fn push_via(&mut self, v: u32, cost: ViaCost) {
        self.via.push(v);
        self.costs.push(cost);
    }

    /// Ends the link being built: its intermediate nodes are those added
    /// since the last link was closed.
    fn close(&mut self, head: LinkHead) -> Result<(), BuildError> {
        let end = u32::try_from(self.via.len()).map_err(|_| BuildError::TooLarge)?;
        self.heads.push(head);
        self.first.push(end);
        Ok(())
    }

    /// Keeps only the links `keep` accepts, in order, without copying the
    /// list.
    fn retain(&mut self, keep: impl Fn(&LinkHead) -> bool) {
        let (mut kept, mut to, mut from) = (0, 0, 0);
        for i in 0..self.heads.len() {
            // Read before `first[kept]` is written below (`kept <= i + 1`).
            let end = self.first[i + 1] as usize;
            if keep(&self.heads[i]) {
                self.via.copy_within(from..end, to);
                self.costs.copy_within(from..end, to);
                self.heads[kept] = self.heads[i];
                to += end - from;
                kept += 1;
                self.first[kept] = to as u32;
            }
            from = end;
        }
        self.heads.truncate(kept);
        self.first.truncate(kept + 1);
        self.via.truncate(to);
        self.costs.truncate(to);
    }
}

impl Links {
    /// Puts the links in the order of `key`, those with the same key in the
    /// order they are in.
    fn sort_by_key<K: Ord>(&mut self, key: impl Fn(&LinkHead) -> K) {
        let mut order: Vec<u32> = (0..self.heads.len() as u32).collect();
        order.sort_by_key(|&i| key(&self.heads[i as usize]));
        let range = |i: u32| self.first[i as usize] as usize..self.first[i as usize + 1] as usize;
        let mut first = Vec::with_capacity(self.first.len());
        let mut via = Vec::with_capacity(self.via.len());
        first.push(0);
        for &i in &order {
            via.extend_from_slice(&self.via[range(i)]);
            first.push(via.len() as u32);
        }
        self.via = via;
        let mut costs = Vec::with_capacity(self.costs.len());
        for &i in &order {
            costs.extend_from_slice(&self.costs[range(i)]);
        }
        self.costs = costs;
        self.heads = order.iter().map(|&i| self.heads[i as usize]).collect();
        self.first = first;
    }
}

impl Link<'_> {
    /// Forward time, backward time and distance from end to end (times 0 in
    /// a direction not allowed, distance 0 if neither is).
    fn totals(&self) -> (u64, u64, u64) {
        let allowed = self.forward_ms.is_some() || self.backward_ms.is_some();
        (
            self.forward_ms.map_or(0, u64::from),
            self.backward_ms.map_or(0, u64::from),
            if allowed {
                u64::from(self.distance_m)
            } else {
                0
            },
        )
    }

    /// Costs at the `k`-th intermediate node met travelling from `b` to `a`
    /// if `reversed` (from `a` to `b` otherwise): directions swap, and costs
    /// are counted from `b`.
    fn oriented_cost(&self, k: usize, reversed: bool) -> ViaCost {
        if !reversed {
            return self.costs[k];
        }
        let (forward_ms, backward_ms, distance_m) = self.totals();
        let p = self.costs[self.costs.len() - 1 - k];
        let less = |total: u64, x: u32| (total - u64::from(x)) as u32;
        ViaCost {
            forward_ms: less(backward_ms, p.backward_ms),
            backward_ms: less(forward_ms, p.forward_ms),
            forward_penalty_ms: p.backward_penalty_ms,
            backward_penalty_ms: p.forward_penalty_ms,
            distance_m: less(distance_m, p.distance_m),
        }
    }

    /// End penalties, oriented as [`Self::oriented_cost`].
    fn oriented_end_penalties(&self, reversed: bool) -> EndPenalties {
        if reversed {
            self::reversed(self.end_penalties)
        } else {
            self.end_penalties
        }
    }

    /// Dense nodes from `a` to `b`, or from `b` to `a` if `reversed`.
    fn nodes(&self, reversed: bool) -> impl Iterator<Item = u32> + '_ {
        let n = self.via.len() + 2;
        (0..n).map(move |i| match if reversed { n - 1 - i } else { i } {
            0 => self.a,
            i if i == n - 1 => self.b,
            i => self.via[i - 1],
        })
    }

    /// First and last segments when travelled forward or `reversed`.
    fn end_segments(&self, reversed: bool) -> ((u32, u32), (u32, u32)) {
        let after_a = self.via.first().copied().unwrap_or(self.b);
        let before_b = self.via.last().copied().unwrap_or(self.a);
        if reversed {
            ((self.b, before_b), (after_a, self.a))
        } else {
            ((self.a, after_a), (before_b, self.b))
        }
    }
}

/// Builds the compacted graph and its turn graph, both restricted to their
/// largest strongly connected component.
pub fn build_road_graph(roads: &OsmRoads) -> Result<Built, BuildError> {
    build(roads, true, true)
}

/// The first part of [`build_road_graph`]: the graph and its turn graph,
/// without the contraction hierarchy. It no longer needs the roads read, so
/// they can be freed before [`Prepared::contract`], the part that needs the
/// most memory.
pub fn prepare_road_graph(roads: &OsmRoads) -> Result<Prepared, BuildError> {
    prepare(roads, true)
}

/// A road graph waiting for its contraction hierarchy.
#[derive(Debug, Clone)]
pub struct Prepared {
    nodes: NodeParts,
    turns: TurnGraph,
    stats: BuildStats,
    penalty_free: Vec<u32>,
    new_dead_ends: Vec<u32>,
}

impl Prepared {
    /// Contracts the turn graph and assembles the road graph.
    pub fn contract(self) -> Result<Built, BuildError> {
        self.finish(true)
    }

    /// `contract`: computes the contraction hierarchy (left empty
    /// otherwise, for tests that never query it).
    fn finish(self, contract: bool) -> Result<Built, BuildError> {
        let Self {
            nodes,
            turns,
            stats,
            penalty_free,
            new_dead_ends,
        } = self;
        let ch = if contract {
            ContractionHierarchy::build(turns.graph())
        } else {
            ContractionHierarchy::build(&Graph::from_edges(turns.graph().num_nodes(), &[])?)
        }
        .map_err(BuildError::Contraction)?;
        let graph = RoadGraph::from_parts(nodes.graph, nodes.coords, nodes.geometry, turns, ch)
            .expect("assembled parts are consistent");
        Ok(Built {
            graph,
            stats,
            origin: nodes.origin,
            penalty_free,
            new_dead_ends,
        })
    }
}

/// Builds the graph; `keep_routable_states` applies the last component
/// filter to the turn graph, `contract` computes its contraction hierarchy
/// (left empty otherwise).
fn build(
    roads: &OsmRoads,
    keep_routable_states: bool,
    contract: bool,
) -> Result<Built, BuildError> {
    prepare(roads, keep_routable_states)?.finish(contract)
}

/// Everything but the contraction. Large intermediate results are dropped
/// as soon as they are no longer needed.
fn prepare(roads: &OsmRoads, keep_routable_states: bool) -> Result<Prepared, BuildError> {
    let n = roads.coords.len();
    let mut stats = BuildStats {
        ways: roads.ways.len(),
        way_nodes: n,
        missing_nodes: roads.coords.iter().filter(|c| c.is_none()).count(),
        blocked_nodes: roads.node_rules.iter().filter(|r| r.blocked).count(),
        restrictions: roads.restrictions.len(),
        ..BuildStats::default()
    };
    let pinned = restriction_nodes(roads);

    let mut no_penalty = vec![false; n];
    let (links, read_junctions) = largest_compacted(roads, &no_penalty, &pinned, &mut stats)?;

    // Dead ends of the final graph (one neighbor) that have a penalty.
    let penalty_free = {
        let mut neighbor = vec![u32::MAX; n];
        let mut passable = vec![false; n];
        for l in &links.heads {
            for (v, w) in [(l.a, l.b), (l.b, l.a)] {
                match neighbor[v as usize] {
                    u32::MAX => neighbor[v as usize] = w,
                    x if x != w => passable[v as usize] = true,
                    _ => {}
                }
            }
        }
        (0..n as u32)
            .filter(|&v| {
                let r = roads.node_rules[v as usize];
                neighbor[v as usize] != u32::MAX
                    && !passable[v as usize]
                    && (r.penalty_forward_ms > 0 || r.penalty_backward_ms > 0)
            })
            .collect::<Vec<u32>>()
    };
    let links = if penalty_free.is_empty() {
        links
    } else {
        // Weights do not change the structure: same links, new weights.
        drop(links);
        for &v in &penalty_free {
            no_penalty[v as usize] = true;
        }
        largest_compacted(roads, &no_penalty, &pinned, &mut stats)?.0
    };
    drop((no_penalty, pinned));

    // U-turns are allowed where a single way out is left in the final graph.
    let final_junctions = junctions(&links, n);
    let new_dead_ends: Vec<u32> = (0..n as u32)
        .filter(|&v| final_junctions[v as usize].exits == 1 && read_junctions[v as usize].exits > 1)
        .collect();
    let junctions: Vec<Junction> = read_junctions
        .iter()
        .zip(&final_junctions)
        .map(|(read, kept)| Junction {
            roads: read.roads,
            exits: if kept.exits == 1 { 1 } else { read.exits },
        })
        .collect();
    drop((read_junctions, final_junctions));

    let mut links = links;
    let mut nodes = assemble(roads, &mut links)?;
    let mut node_of = vec![NodeId::MAX; n];
    for (v, &o) in nodes.origin.iter().enumerate() {
        node_of[o as usize] = v as NodeId;
    }
    let (forbidden, applied) = forbidden_walks(
        &roads.restrictions,
        &nodes.graph,
        &nodes.geometry.edge_link,
        &links,
        &node_of,
    );
    drop(node_of);
    stats.restrictions_applied = applied;
    let link_ends: Vec<LinkEnds> = links.heads.iter().map(|l| l.ends).collect();
    stats.geometry_points = links.via.len();
    stats.ferry_links = link_ends.iter().filter(|e| e.ferry).count();
    take_geometry(&mut nodes.geometry, roads, links);
    let node_junctions: Vec<Junction> = nodes
        .origin
        .iter()
        .map(|&o| junctions[o as usize])
        .collect();
    drop(junctions);
    let (mut turns, mut turn_stats) = build_turn_graph(&TurnInput {
        graph: &nodes.graph,
        edge_link: &nodes.geometry.edge_link,
        links: &link_ends,
        junctions: &node_junctions,
        forbidden: &forbidden,
    })
    .map_err(BuildError::Turns)?;
    if keep_routable_states {
        turns = routable_turn_states(turns, &mut turn_stats);
    }

    stats.nodes = nodes.graph.num_nodes();
    stats.edges = nodes.graph.num_edges();
    stats.turns = turn_stats;
    Ok(Prepared {
        nodes,
        turns,
        stats,
        penalty_free,
        new_dead_ends,
    })
}

/// Nodes a turn restriction relies on, which must stay graph nodes: the via
/// node, or both ends of the via ways.
fn restriction_nodes(roads: &OsmRoads) -> Vec<bool> {
    let mut pinned = vec![false; roads.coords.len()];
    for r in &roads.restrictions {
        if r.nodes.len() >= 3 {
            pinned[r.nodes[1] as usize] = true;
            pinned[r.nodes[r.nodes.len() - 2] as usize] = true;
        }
    }
    pinned
}

/// Steps 1 to 3: links of the largest strongly connected component, and the
/// junctions of the network before any component is removed.
fn largest_compacted(
    roads: &OsmRoads,
    no_penalty: &[bool],
    pinned: &[bool],
    stats: &mut BuildStats,
) -> Result<(Links, Vec<Junction>), BuildError> {
    let n = roads.coords.len();
    let split = split_ways(roads, false, no_penalty, pinned)?;
    let junctions = junctions(&split, n);
    let mut links = compact(split, n, pinned)?;
    stats.nodes_before_scc = count_nodes(&links, n);

    let (inside, components, share) = largest_component(&links, n)?;
    stats.components = components;
    stats.largest_component_share = share;
    links.retain(|l| inside[l.a as usize] && inside[l.b as usize]);
    Ok((links, junctions))
}

/// The uncompacted graphs: every usable OSM node is a node (numbered by its
/// dense index), every segment between consecutive way nodes an edge, with
/// the same rounded weights and the same turn rules as [`build_road_graph`].
/// No component is removed. To compare with a built graph, give its
/// [`Built::penalty_free`] (node penalties are dropped there) and
/// [`Built::new_dead_ends`] (U-turns are allowed there). This is the
/// reference the built graphs are tested against.
#[derive(Debug, Clone)]
pub struct Reference {
    /// Node-based segment graph.
    pub nodes: Graph,
    /// Its turn graph.
    pub turns: TurnGraph,
}

/// Builds the [`Reference`] graphs.
pub fn reference_graph(
    roads: &OsmRoads,
    penalty_free: &[u32],
    new_dead_ends: &[u32],
) -> Result<Reference, BuildError> {
    let n = roads.coords.len();
    let mut no_penalty = vec![false; n];
    for &v in penalty_free {
        no_penalty[v as usize] = true;
    }
    let links = split_ways(roads, true, &no_penalty, &vec![false; n])?;
    let mut junctions = junctions(&links, n);
    for &v in new_dead_ends {
        junctions[v as usize].exits = 1;
    }
    let mut edges = directed_edges(&links)?;
    edges.sort_by_key(|(e, _)| e.from);
    let input: Vec<InputEdge> = edges.iter().map(|&(e, _)| e).collect();
    let nodes = Graph::from_edges(n, &input)?;
    let edge_link: Vec<u32> = edges.iter().map(|&(_, g)| g).collect();

    let node_of: Vec<NodeId> = (0..n as NodeId).collect();
    let (forbidden, _) = forbidden_walks(&roads.restrictions, &nodes, &edge_link, &links, &node_of);
    let link_ends: Vec<LinkEnds> = links.heads.iter().map(|l| l.ends).collect();
    let (turns, _) = build_turn_graph(&TurnInput {
        graph: &nodes,
        edge_link: &edge_link,
        links: &link_ends,
        junctions: &junctions,
        forbidden: &forbidden,
    })
    .map_err(BuildError::Turns)?;
    Ok(Reference { nodes, turns })
}

/// Maximal runs of usable nodes of a way, consecutive duplicates removed.
fn usable_runs(roads: &OsmRoads, way: &RoadWay) -> Vec<Vec<u32>> {
    let usable =
        |v: u32| roads.coords[v as usize].is_some() && !roads.node_rules[v as usize].blocked;
    let mut runs = Vec::new();
    let mut run: Vec<u32> = Vec::new();
    for &v in &way.nodes {
        if !usable(v) {
            if run.len() >= 2 {
                runs.push(std::mem::take(&mut run));
            }
            run.clear();
        } else if run.last() != Some(&v) {
            run.push(v);
        }
    }
    if run.len() >= 2 {
        runs.push(run);
    }
    runs
}

/// Cuts every way into links at intersections, way ends and `pinned` nodes,
/// or at every node if `split_everywhere`. Node penalties are left out where
/// `no_penalty` is set.
fn split_ways(
    roads: &OsmRoads,
    split_everywhere: bool,
    no_penalty: &[bool],
    pinned: &[bool],
) -> Result<Links, BuildError> {
    let n = roads.coords.len();
    let mut uses = vec![0u8; n];
    let mut is_end = vec![false; n];
    for way in &roads.ways {
        for run in usable_runs(roads, way) {
            for &v in &run {
                uses[v as usize] = uses[v as usize].saturating_add(1);
            }
            is_end[run[0] as usize] = true;
            is_end[run[run.len() - 1] as usize] = true;
        }
    }
    let cut_at = |v: u32| {
        split_everywhere || uses[v as usize] >= 2 || is_end[v as usize] || pinned[v as usize]
    };
    let coord = |v: u32| roads.coords[v as usize].expect("runs only hold usable nodes");
    let rules = |v: u32| {
        if no_penalty[v as usize] {
            NodeRules::default()
        } else {
            roads.node_rules[v as usize]
        }
    };

    let mut links = Links::new();
    for way in &roads.ways {
        let WayRules {
            forward_kmh,
            backward_kmh,
            roundabout,
            ferry,
            duration_s,
        } = way.rules;
        let runs = usable_runs(roads, way);
        // A crossing time replaces the speeds: the speed that covers the
        // way in that time.
        let length_m = || -> f64 {
            runs.iter()
                .flat_map(|run| run.windows(2))
                .map(|p| coord(p[0]).distance_m(coord(p[1])))
                .sum()
        };
        let (forward_kmh, backward_kmh) = match duration_s.map(|s| (s, length_m())) {
            Some((seconds, length)) if length > 0.0 => {
                let kmh = length / seconds * 3.6;
                (forward_kmh.map(|_| kmh), backward_kmh.map(|_| kmh))
            }
            _ => (forward_kmh, backward_kmh),
        };
        let lookahead = if roundabout {
            ROUNDABOUT_LOOKAHEAD_M
        } else {
            BEARING_LOOKAHEAD_M
        };
        // Rounded cumulative time (ms) at a cumulative distance, per direction.
        let time_at =
            |speed: Option<f64>, d: f64| speed.map_or(0, |s| (d * 3600.0 / s).round() as u64);
        // Penalties of entering a node forward, and backward.
        let penalty_forward = |x: u32| forward_kmh.map_or(0, |_| rules(x).penalty_forward_ms);
        let penalty_backward = |x: u32| backward_kmh.map_or(0, |_| rules(x).penalty_backward_ms);

        for run in runs {
            let mut cumulative_m = 0.0;
            let (mut prev_d, mut prev_tf, mut prev_tb) = (0u64, 0u64, 0u64);
            let mut start = 0;
            let mut fwd = Weight::default();
            let mut bwd = Weight::default();

            for (i, pair) in run.windows(2).enumerate() {
                let (u, v) = (pair[0], pair[1]);
                cumulative_m += coord(u).distance_m(coord(v));
                let d = cumulative_m.round() as u64;
                let tf = time_at(forward_kmh, cumulative_m);
                let tb = time_at(backward_kmh, cumulative_m);
                fwd = fwd
                    + Weight {
                        time_ms: tf - prev_tf + u64::from(penalty_forward(v)),
                        distance_m: d - prev_d,
                    };
                bwd = bwd
                    + Weight {
                        time_ms: tb - prev_tb + u64::from(penalty_backward(u)),
                        distance_m: d - prev_d,
                    };
                (prev_d, prev_tf, prev_tb) = (d, tf, tb);

                if cut_at(v) || i + 2 == run.len() {
                    // Road directions at both ends, measured along the way.
                    let ends = LinkEnds {
                        bearing_a: road_heading(run[start..].iter().map(|&x| coord(x)), lookahead),
                        bearing_b: road_heading(
                            run[..=i + 1].iter().rev().map(|&x| coord(x)),
                            lookahead,
                        ),
                        roundabout_a: roundabout,
                        roundabout_b: roundabout,
                        ferry,
                    };
                    links.close(LinkHead {
                        a: run[start],
                        b: v,
                        end_penalties: EndPenalties {
                            b_forward_ms: penalty_forward(v),
                            a_backward_ms: penalty_backward(run[start]),
                        },
                        forward_ms: forward_kmh.map(|_| narrow(fwd.time_ms)).transpose()?,
                        backward_ms: backward_kmh.map(|_| narrow(bwd.time_ms)).transpose()?,
                        distance_m: narrow(fwd.distance_m)?,
                        ends,
                    })?;
                    start = i + 1;
                    fwd = Weight::default();
                    bwd = Weight::default();
                } else {
                    links.push_via(
                        v,
                        ViaCost {
                            forward_ms: narrow(forward_kmh.map_or(0, |_| fwd.time_ms))?,
                            backward_ms: narrow(backward_kmh.map_or(0, |_| bwd.time_ms))?,
                            forward_penalty_ms: penalty_forward(v),
                            backward_penalty_ms: penalty_backward(v),
                            distance_m: narrow(fwd.distance_m)?,
                        },
                    );
                }
            }
        }
    }
    Ok(links)
}

/// Roads and exits at each node. A road is a link end (a loop counts twice);
/// an exit, a direction allowed away from the node.
fn junctions(links: &Links, num_nodes: usize) -> Vec<Junction> {
    let mut j = vec![Junction::default(); num_nodes];
    for l in &links.heads {
        j[l.a as usize].roads += 1;
        j[l.b as usize].roads += 1;
        j[l.a as usize].exits += u32::from(l.forward_ms.is_some());
        j[l.b as usize].exits += u32::from(l.backward_ms.is_some());
    }
    j
}

fn add(acc: Option<u64>, time_ms: Option<u32>) -> Option<u64> {
    Some(acc? + u64::from(time_ms?))
}

/// Merges links through nodes of degree 2 whose two links allow the same
/// directions, unless `pinned`. Every node that stays has degree other than
/// 2, links that cannot be merged (a one-way street meeting a two-way one, a
/// ferry meeting a road, a self-loop), or is pinned.
fn compact(links: Links, num_nodes: usize, pinned: &[bool]) -> Result<Links, BuildError> {
    // Links incident to each node (a self-loop appears twice).
    let mut first = vec![0u32; num_nodes + 1];
    for l in &links.heads {
        first[l.a as usize + 1] += 1;
        first[l.b as usize + 1] += 1;
    }
    for v in 0..num_nodes {
        first[v + 1] += first[v];
    }
    let mut incident = vec![0u32; 2 * links.len()];
    let mut next = first.clone();
    for (i, l) in links.heads.iter().enumerate() {
        for v in [l.a, l.b] {
            incident[next[v as usize] as usize] = i as u32;
            next[v as usize] += 1;
        }
    }
    drop(next);
    let incident_to =
        |v: u32| &incident[first[v as usize] as usize..first[v as usize + 1] as usize];

    // Directions allowed on `link` towards `v` and away from `v`.
    let directions_at = |link: &LinkHead, v: u32| {
        if link.b == v {
            (link.forward_ms.is_some(), link.backward_ms.is_some())
        } else {
            (link.backward_ms.is_some(), link.forward_ms.is_some())
        }
    };
    let mut removable: Vec<bool> = (0..num_nodes as u32)
        .map(|v| match *incident_to(v) {
            [l1, l2] if l1 != l2 && !pinned[v as usize] => {
                let (l1, l2) = (&links.heads[l1 as usize], &links.heads[l2 as usize]);
                // Into v along l1, then out of v along l2 (and back).
                let (in1, out1) = directions_at(l1, v);
                let (in2, out2) = directions_at(l2, v);
                l1.a != l1.b
                    && l2.a != l2.b
                    && in1 == out2
                    && out1 == in2
                    && l1.ends.ferry == l2.ends.ferry
            }
            _ => false,
        })
        .collect();

    let mut consumed = vec![false; links.len()];
    // Adds to `out` the link leaving `start` by `first_link`, merged on
    // through removable nodes.
    let walk = |out: &mut Links,
                start: u32,
                first_link: u32,
                removable: &[bool],
                consumed: &mut [bool]|
     -> Result<(), BuildError> {
        // Points of `out` before this link.
        let opened = out.costs.len();
        // Times and distance from `start` to the current node.
        let (mut forward_ms, mut backward_ms, mut distance_m) = (0, 0, 0);
        let mut a_backward_ms = None;
        let mut forward = Some(0);
        let mut backward = Some(0);
        let mut ends: Option<LinkEnds> = None;
        let (mut from, mut current) = (start, first_link);
        loop {
            consumed[current as usize] = true;
            let link = links.get(current as usize);
            let reversed = link.a != from;
            let penalties = link.oriented_end_penalties(reversed);
            let (to, oriented) = if reversed {
                out.via.extend(link.via.iter().rev());
                forward = add(forward, link.backward_ms);
                backward = add(backward, link.forward_ms);
                (link.a, link.ends.reversed())
            } else {
                out.via.extend_from_slice(link.via);
                forward = add(forward, link.forward_ms);
                backward = add(backward, link.backward_ms);
                (link.b, link.ends)
            };
            // The node merged before this link pays, backward, the penalty
            // this link pays at its start.
            let merging = out.costs.len() > opened;
            match out.costs.last_mut() {
                Some(merged) if merging && a_backward_ms.is_some() => {
                    merged.backward_penalty_ms = penalties.a_backward_ms;
                }
                _ => a_backward_ms = Some(penalties.a_backward_ms),
            }
            for k in 0..link.via.len() {
                let p = link.oriented_cost(k, reversed);
                out.costs.push(ViaCost {
                    forward_ms: narrow(forward_ms + u64::from(p.forward_ms))?,
                    backward_ms: narrow(backward_ms + u64::from(p.backward_ms))?,
                    distance_m: narrow(distance_m + u64::from(p.distance_m))?,
                    ..p
                });
            }
            let (f, b, d) = link.totals();
            let (f, b) = if reversed { (b, f) } else { (f, b) };
            (forward_ms, backward_ms, distance_m) =
                (forward_ms + f, backward_ms + b, distance_m + d);
            let ends = ends.get_or_insert(oriented);
            ends.bearing_b = oriented.bearing_b;
            ends.roundabout_b = oriented.roundabout_b;
            if !removable[to as usize] {
                return out.close(LinkHead {
                    a: start,
                    b: to,
                    end_penalties: EndPenalties {
                        b_forward_ms: penalties.b_forward_ms,
                        a_backward_ms: a_backward_ms.unwrap_or(0),
                    },
                    forward_ms: forward.map(narrow).transpose()?,
                    backward_ms: backward.map(narrow).transpose()?,
                    distance_m: narrow(distance_m)?,
                    ends: *ends,
                });
            }
            out.push_via(
                to,
                ViaCost {
                    forward_ms: narrow(forward_ms)?,
                    backward_ms: narrow(backward_ms)?,
                    forward_penalty_ms: penalties.b_forward_ms,
                    // Set by the next link.
                    backward_penalty_ms: 0,
                    distance_m: narrow(distance_m)?,
                },
            );
            let &[x, y] = incident_to(to) else {
                unreachable!("removable nodes have two links")
            };
            current = if x == current { y } else { x };
            from = to;
        }
    };

    let mut out = Links::new();
    for v in 0..num_nodes as u32 {
        if removable[v as usize] {
            continue;
        }
        for &l in incident_to(v) {
            if !consumed[l as usize] {
                walk(&mut out, v, l, &removable, &mut consumed)?;
            }
        }
    }
    // What is left are cycles made only of removable nodes: keep one node.
    for l in 0..links.len() as u32 {
        if !consumed[l as usize] {
            let start = links.heads[l as usize].a;
            removable[start as usize] = false;
            walk(&mut out, start, l, &removable, &mut consumed)?;
        }
    }
    Ok(out)
}

/// Number of distinct link endpoints.
fn count_nodes(links: &Links, num_nodes: usize) -> usize {
    let mut seen = vec![false; num_nodes];
    for l in &links.heads {
        seen[l.a as usize] = true;
        seen[l.b as usize] = true;
    }
    seen.iter().filter(|&&s| s).count()
}

/// Directed edges of the links, each with its geometry reference
/// (`link index << 1 | reversed`).
fn directed_edges(links: &Links) -> Result<Vec<(InputEdge, u32)>, BuildError> {
    let mut edges = Vec::new();
    for (i, l) in links.heads.iter().enumerate() {
        let geometry = u32::try_from(i << 1).map_err(|_| BuildError::EdgeTooLong)?;
        for (from, to, time, reversed) in
            [(l.a, l.b, l.forward_ms, 0), (l.b, l.a, l.backward_ms, 1)]
        {
            if let Some(time_ms) = time {
                edges.push((
                    InputEdge {
                        from,
                        to,
                        time_ms,
                        distance_m: l.distance_m,
                    },
                    geometry | reversed,
                ));
            }
        }
    }
    Ok(edges)
}

/// Marks the nodes of the largest strongly connected component. Size counts
/// the nodes and the geometry points of the links inside the component, so
/// it measures the share of the road network kept. Returns the marks, the
/// number of components (of nodes that have links) and the share kept.
fn largest_component(links: &Links, n: usize) -> Result<(Vec<bool>, usize, f64), BuildError> {
    let edges: Vec<InputEdge> = directed_edges(links)?.into_iter().map(|(e, _)| e).collect();
    let graph = Graph::from_edges(n, &edges)?;
    drop(edges);
    let components = strongly_connected_components(&graph);
    drop(graph);

    let mut has_link = vec![false; n];
    for l in &links.heads {
        has_link[l.a as usize] = true;
        has_link[l.b as usize] = true;
    }
    let mut size = vec![0usize; components.count];
    let mut lowest_node = vec![u32::MAX; components.count];
    let mut used = vec![false; components.count];
    for v in (0..n).filter(|&v| has_link[v]) {
        let c = components.of_node[v] as usize;
        size[c] += 1;
        lowest_node[c] = lowest_node[c].min(v as u32);
        used[c] = true;
    }
    let mut total = size.iter().sum::<usize>();
    for l in links.iter() {
        total += l.via.len();
        let (ca, cb) = (
            components.of_node[l.a as usize],
            components.of_node[l.b as usize],
        );
        if ca == cb {
            size[ca as usize] += l.via.len();
        }
    }
    // Largest first; ties go to the component holding the lowest node index.
    let best = (0..components.count)
        .filter(|&c| used[c])
        .max_by_key(|&c| (size[c], std::cmp::Reverse(lowest_node[c])));
    let inside = (0..n)
        .map(|v| has_link[v] && Some(components.of_node[v] as usize) == best)
        .collect();
    let share = best.map_or(0.0, |c| size[c] as f64 / total as f64);
    Ok((inside, used.iter().filter(|&&u| u).count(), share))
}

/// The node-based graph and its geometry, before the turn graph is added.
#[derive(Debug, Clone)]
struct NodeParts {
    graph: Graph,
    coords: Vec<Coord>,
    /// Shape of the edges: only [`Geometry::edge_link`] until
    /// [`take_geometry`].
    geometry: Geometry,
    /// Dense index of the OSM node of each graph node.
    origin: Vec<u32>,
}

/// Numbers the nodes, puts the links in the same order, and builds the
/// node-based graph.
fn assemble(roads: &OsmRoads, links: &mut Links) -> Result<NodeParts, BuildError> {
    let n = roads.coords.len();
    let mut new_id = vec![NodeId::MAX; n];
    for l in &links.heads {
        new_id[l.a as usize] = 0;
        new_id[l.b as usize] = 0;
    }
    let mut origin: Vec<u32> = (0..n as u32).filter(|&v| new_id[v as usize] == 0).collect();
    let coord = |&v: &u32| roads.coords[v as usize].expect("graph nodes have coordinates");
    // Neighbors on the ground get close numbers: searches and walks along
    // roads then read memory close together. On France, a search of an hour
    // around Paris takes 28 ms, against 77 ms in the order of the ways.
    let places = along_curve(&origin.iter().map(coord).collect::<Vec<_>>());
    let mut order: Vec<(u64, u32)> = places.into_iter().zip(origin).collect();
    order.sort_unstable();
    origin = order.into_iter().map(|(_, v)| v).collect();
    for (id, &v) in origin.iter().enumerate() {
        new_id[v as usize] = id as NodeId;
    }

    // Links follow their first end.
    links.sort_by_key(|l| (new_id[l.a as usize], new_id[l.b as usize]));
    let mut edges = directed_edges(links)?;
    for (e, _) in &mut edges {
        e.from = new_id[e.from as usize];
        e.to = new_id[e.to as usize];
    }
    drop(new_id);
    // Stable sort by source: CSR edge order is then the order of `edges`.
    edges.sort_by_key(|(e, _)| e.from);
    let input: Vec<InputEdge> = edges.iter().map(|&(e, _)| e).collect();
    let graph = Graph::from_edges(origin.len(), &input)?;
    drop(input);
    let edge_link = edges.iter().map(|&(_, g)| g).collect();
    let coords = origin.iter().map(coord).collect();
    Ok(NodeParts {
        graph,
        coords,
        geometry: Geometry {
            edge_link,
            ..Geometry::default()
        },
        origin,
    })
}

/// Moves the shape and the costs of `links`, the links of the graph, into
/// `geometry`.
fn take_geometry(geometry: &mut Geometry, roads: &OsmRoads, links: Links) {
    let Links {
        heads,
        first,
        via,
        costs,
    } = links;
    geometry.end_penalties = heads.iter().map(|l| l.end_penalties).collect();
    geometry.ferry_links = (0..heads.len() as u32)
        .filter(|&i| heads[i as usize].ends.ferry)
        .collect();
    drop(heads);
    geometry.points = via
        .iter()
        .map(|&v| roads.coords[v as usize].expect("graph nodes have coordinates"))
        .collect();
    drop(via);
    geometry.first = first;
    geometry.costs = costs;
}

/// Turn restrictions as forbidden walks of edges of `graph` (whose edges
/// refer to `links` through `edge_link`, and whose nodes come from the
/// dense indices mapped by `node_of`). Returns the walks and the number of
/// restrictions that apply.
///
/// A `no_*` restriction forbids its walk: from edge, via edges, to edge. An
/// `only_*` restriction forbids, after its from edge, every turn that leaves
/// its path; it still applies when the end of its path is not in the graph
/// (all turns are then forbidden where the path leaves the graph).
fn forbidden_walks(
    restrictions: &[TurnRestriction],
    graph: &Graph,
    edge_link: &[u32],
    links: &Links,
    node_of: &[NodeId],
) -> (Vec<Vec<u32>>, usize) {
    // Edges by first and last segment, for the segments restrictions use.
    let mut by_first: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
    let mut by_last: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
    for r in restrictions {
        let p = &r.nodes;
        by_last.entry((p[0], p[1])).or_default();
        for w in p[1..].windows(2) {
            by_first.entry((w[0], w[1])).or_default();
        }
    }
    let link_of = |e: u32| {
        let g = edge_link[e as usize];
        (links.get((g >> 1) as usize), g & 1 == 1)
    };
    for e in 0..graph.num_edges() as u32 {
        let (link, reversed) = link_of(e);
        let (first, last) = link.end_segments(reversed);
        if let Some(list) = by_first.get_mut(&first) {
            list.push(e);
        }
        if let Some(list) = by_last.get_mut(&last) {
            list.push(e);
        }
    }
    let empty = Vec::new();
    let starting = |a: u32, b: u32| by_first.get(&(a, b)).unwrap_or(&empty);

    let mut walks = Vec::new();
    let mut applied = 0;
    for r in restrictions {
        let p = &r.nodes;
        let from = &by_last[&(p[0], p[1])];
        if from.is_empty() || node_of[p[1] as usize] == NodeId::MAX {
            continue;
        }
        // Edges along the via ways (none for a via node), as far as they go.
        let b = p.len() - 2;
        let mut chain: Vec<u32> = Vec::new();
        let mut i = 1;
        while i < b {
            let next = starting(p[i], p[i + 1]).iter().find_map(|&g| {
                let (link, reversed) = link_of(g);
                let nodes: Vec<u32> = link.nodes(reversed).collect();
                (i + nodes.len() - 1 <= b && nodes[..] == p[i..i + nodes.len()])
                    .then_some((g, i + nodes.len() - 1))
            });
            let Some((g, j)) = next else { break };
            chain.push(g);
            i = j;
        }
        let complete = i == b;
        let to: &[u32] = if complete {
            starting(p[b], p[b + 1])
        } else {
            &[]
        };

        match r.kind {
            RestrictionKind::No => {
                if !complete || to.is_empty() {
                    continue;
                }
                for &e0 in from {
                    for &t in to {
                        let mut walk = Vec::with_capacity(chain.len() + 2);
                        walk.push(e0);
                        walk.extend_from_slice(&chain);
                        walk.push(t);
                        walks.push(walk);
                    }
                }
            }
            RestrictionKind::Only => {
                for &e0 in from {
                    let mut prefix = vec![e0];
                    // At each step, every turn but the one along the path.
                    for step in 0..=chain.len() {
                        let allowed: &[u32] = if step < chain.len() {
                            &chain[step..=step]
                        } else {
                            to
                        };
                        let at = graph.edge(*prefix.last().expect("not empty") as usize).to;
                        for x in graph.out_edge_range(at) {
                            if !allowed.contains(&(x as u32)) {
                                let mut walk = prefix.clone();
                                walk.push(x as u32);
                                walks.push(walk);
                            }
                        }
                        if step < chain.len() {
                            prefix.push(chain[step]);
                        }
                    }
                }
            }
        }
        applied += 1;
    }
    (walks, applied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isochrone::{RADIUS_CELLS, ReachGrid};
    use crate::road_graph::LinkPosition;
    use crate::route::Router;
    use crate::snap::Snapped;
    use crate::turns::{RestrictionKind, StateRole, TurnRestriction};
    use routefr_core::dijkstra::{one_to_one, shortest_path};
    use routefr_core::{ChQuery, Cost};

    /// Small deterministic PRNG (xorshift64*), so the tests need no dependency.
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) % n
        }
    }

    const BOTH: WayRules = WayRules {
        forward_kmh: Some(36.0),
        backward_kmh: Some(36.0),
        roundabout: false,
        ferry: false,
        duration_s: None,
    };
    const ONEWAY: WayRules = WayRules {
        forward_kmh: Some(36.0),
        backward_kmh: None,
        ..BOTH
    };

    fn roads_at(coords: Vec<Coord>, ways: &[(&[u32], WayRules)]) -> OsmRoads {
        let n = coords.len();
        OsmRoads {
            coords: coords.into_iter().map(Some).collect(),
            node_rules: vec![NodeRules::default(); n],
            ways: ways
                .iter()
                .map(|&(nodes, rules)| RoadWay {
                    nodes: nodes.to_vec(),
                    rules,
                })
                .collect(),
            restrictions: Vec::new(),
            skipped_restrictions: 0,
        }
    }

    /// Nodes on a line, 0.001 degree of longitude apart (about 80 m).
    fn roads(num_nodes: usize, ways: &[(&[u32], WayRules)]) -> OsmRoads {
        let coords = (0..num_nodes)
            .map(|i| Coord::from_degrees(45.0, 5.0 + 0.001 * i as f64))
            .collect();
        roads_at(coords, ways)
    }

    fn origin_set(built: &Built) -> Vec<u32> {
        let mut o = built.origin.clone();
        o.sort_unstable();
        o
    }

    /// Graph node of an OSM node (dense index).
    fn id(built: &Built, dense: u32) -> NodeId {
        built.origin.iter().position(|&o| o == dense).unwrap() as NodeId
    }

    /// Route cost between two OSM nodes (dense indices), turns included.
    fn cost(built: &Built, s: u32, t: u32) -> Option<Cost> {
        let g = &built.graph;
        g.turns().node_costs(g.graph(), id(built, s))[id(built, t) as usize]
    }

    fn time(built: &Built, s: u32, t: u32) -> u64 {
        cost(built, s, t).unwrap().time_ms
    }

    /// Node-based edge between two OSM nodes.
    fn edge(built: &Built, a: u32, b: u32) -> usize {
        let g = built.graph.graph();
        let (a, b) = (id(built, a), id(built, b));
        g.out_edge_range(a).find(|&e| g.edge(e).to == b).unwrap()
    }

    /// Turns allowed after edge `a -> b`: the edges they lead into, with
    /// their arc time.
    fn turns_after(built: &Built, a: u32, b: u32) -> Vec<(usize, u32)> {
        let turns = built.graph.turns();
        let state = turns.edge_state(edge(built, a, b)).unwrap();
        let mut out: Vec<(usize, u32)> = turns
            .graph()
            .out_edges(state)
            .map(|arc| (turns.state_edges()[arc.to as usize] as usize, arc.time_ms))
            .collect();
        out.sort_unstable();
        out
    }

    #[test]
    fn a_single_two_way_street_becomes_one_edge_pair() {
        let r = roads(5, &[(&[0, 1, 2, 3, 4], BOTH)]);
        let built = build_road_graph(&r).unwrap();
        assert_eq!(origin_set(&built), vec![0, 4]);
        assert_eq!(built.graph.graph().num_edges(), 2);
        assert_eq!(built.stats.geometry_points, 3);
        // Geometry runs in travel direction.
        let g = &built.graph;
        let from = id(&built, 0);
        let e = g.graph().out_edge_range(from).start;
        let points: Vec<_> = g.edge_geometry(e).collect();
        assert_eq!(
            points,
            vec![
                r.coords[1].unwrap(),
                r.coords[2].unwrap(),
                r.coords[3].unwrap()
            ]
        );
        let back = g.graph().out_edge_range(1 - from).start;
        let points: Vec<_> = g.edge_geometry(back).collect();
        assert_eq!(
            points,
            vec![
                r.coords[3].unwrap(),
                r.coords[2].unwrap(),
                r.coords[1].unwrap()
            ]
        );
        // 4 * 78.85 m = 315.39 m (WGS84 at 45 N), at 36 km/h (10 m/s).
        let edge = g.graph().edge(e);
        assert_eq!(edge.distance_m, 315);
        assert_eq!(edge.time_ms, 31_539);
        // No turn on the way: the route costs the edge.
        assert_eq!(time(&built, 0, 4), 31_539);
    }

    #[test]
    fn ways_joined_end_to_end_are_merged() {
        // Two ways meeting at node 2 without any other road there.
        let r = roads(5, &[(&[0, 1, 2], BOTH), (&[4, 3, 2], BOTH)]);
        let built = build_road_graph(&r).unwrap();
        assert_eq!(origin_set(&built), vec![0, 4]);
        assert_eq!(built.graph.graph().num_edges(), 2);
    }

    #[test]
    fn intersections_and_direction_changes_stay_nodes() {
        // A T-junction at 2, and a one-way street continuing a two-way one at
        // 4: both stay nodes. The one-way stretch 4 -> 5 -> 6 must loop back
        // to be in the strongly connected component, via 6 -> 2.
        let r = roads(
            7,
            &[
                (&[0, 1, 2, 3, 4], BOTH),
                (&[2, 6], BOTH),
                (&[4, 5, 6], ONEWAY),
            ],
        );
        let built = build_road_graph(&r).unwrap();
        assert_eq!(origin_set(&built), vec![0, 2, 4, 6]);
    }

    #[test]
    fn one_way_dead_ends_are_dropped() {
        // 3 -> 4 can be entered but not left.
        let r = roads(5, &[(&[0, 1, 2, 3], BOTH), (&[3, 4], ONEWAY)]);
        let built = build_road_graph(&r).unwrap();
        assert_eq!(origin_set(&built), vec![0, 3]);
        assert_eq!(built.stats.components, 2);
        // 3 is left with a single way out: U-turns are allowed there, so
        // the whole street stays usable.
        assert_eq!(built.new_dead_ends, vec![3]);
        assert_eq!(built.stats.turns.largest_component_share, 1.0);
        assert!(cost(&built, 0, 3).is_some() && cost(&built, 3, 0).is_some());
    }

    #[test]
    fn blocked_and_missing_nodes_cut_ways() {
        let mut r = roads(7, &[(&[0, 1, 2, 3, 4, 5, 6], BOTH)]);
        r.node_rules[2].blocked = true;
        r.coords[4] = None;
        let built = build_road_graph(&r).unwrap();
        // Pieces left: 0-1 and 5-6 (3 alone is no road), of equal size: the
        // lowest node wins.
        assert_eq!(origin_set(&built), vec![0, 1]);
        assert_eq!(built.stats.components, 2);
    }

    #[test]
    fn closed_ring_keeps_one_node() {
        let r = roads(4, &[(&[0, 1, 2, 3, 0], ONEWAY)]);
        let built = build_road_graph(&r).unwrap();
        assert_eq!(built.graph.graph().num_nodes(), 1);
        assert_eq!(built.graph.graph().num_edges(), 1);
        assert_eq!(built.stats.geometry_points, 3);
        // Going round again is a turn from the loop into itself.
        assert_eq!(built.graph.turns().graph().num_edges(), 1);
    }

    #[test]
    fn node_penalties_apply_when_entering_the_node() {
        let mut r = roads(3, &[(&[0, 1, 2], BOTH)]);
        r.node_rules[1] = NodeRules {
            blocked: false,
            penalty_forward_ms: 2_000,
            penalty_backward_ms: 0,
        };
        let g = reference_graph(&r, &[], &[]).unwrap().nodes;
        let time = |s, t| one_to_one(&g, s, t).unwrap().cost.time_ms;
        assert_eq!(time(0, 2), time(2, 0) + 2_000);
        assert_eq!(time(0, 1), time(1, 0) + 2_000);
    }

    const GATE: NodeRules = NodeRules {
        blocked: false,
        penalty_forward_ms: 60_000,
        penalty_backward_ms: 60_000,
    };

    #[test]
    fn no_node_penalty_at_dead_ends() {
        // A gate closing the road at 2: routes can only end there.
        let mut r = roads(3, &[(&[0, 1, 2], BOTH)]);
        r.node_rules[2] = GATE;
        let built = build_road_graph(&r).unwrap();
        assert_eq!(built.penalty_free, vec![2]);
        assert_eq!(time(&built, 0, 2), time(&built, 2, 0));

        // A gate opening on a one-way piece that cannot be left, which is
        // dropped with its component: the gate becomes a dead end too.
        let mut r = roads(4, &[(&[0, 1, 2], BOTH), (&[2, 3], ONEWAY)]);
        r.node_rules[2] = GATE;
        let built = build_road_graph(&r).unwrap();
        assert_eq!(built.penalty_free, vec![2]);
        assert_eq!(time(&built, 0, 2), time(&built, 2, 0));

        // The same gate between two roads is paid when passing it.
        let free = roads(4, &[(&[0, 1, 2], BOTH), (&[2, 3], BOTH)]);
        let mut r = free.clone();
        r.node_rules[2] = GATE;
        let (built, free) = (
            build_road_graph(&r).unwrap(),
            build_road_graph(&free).unwrap(),
        );
        assert!(built.penalty_free.is_empty());
        assert_eq!(time(&built, 0, 3), time(&free, 0, 3) + 60_000);
        assert_eq!(time(&built, 3, 0), time(&free, 3, 0) + 60_000);
    }

    #[test]
    fn rounding_stays_within_one_unit_per_way() {
        // Many short segments: rounding each one separately would drift.
        let n = 200;
        let nodes: Vec<u32> = (0..n).collect();
        let mut r = roads(n as usize, &[(&nodes, BOTH)]);
        for (i, c) in r.coords.iter_mut().enumerate() {
            // About 1.6 m apart.
            *c = Some(Coord::from_degrees(45.0, 5.0 + 0.000_02 * i as f64));
        }
        let exact = r.coords[0]
            .unwrap()
            .distance_m(r.coords[n as usize - 1].unwrap());
        let g = reference_graph(&r, &[], &[]).unwrap().nodes;
        let path = one_to_one(&g, 0, n - 1).unwrap();
        assert!((path.cost.distance_m as f64 - exact).abs() <= 1.0);
        assert!((path.cost.time_ms as f64 - exact * 100.0).abs() <= 1.0);
    }

    /// A crossroads: center 0, arms to the north (1), east (2), south (3)
    /// and west (4), each a dead end.
    fn crossroads() -> OsmRoads {
        let c = Coord::from_degrees;
        roads_at(
            vec![
                c(45.0, 5.0),
                c(45.001, 5.0),
                c(45.0, 5.001),
                c(44.999, 5.0),
                c(45.0, 4.999),
            ],
            &[(&[4, 0, 2], BOTH), (&[3, 0, 1], BOTH)],
        )
    }

    #[test]
    fn turns_cost_time_at_intersections() {
        let built = build_road_graph(&crossroads()).unwrap();
        let leg = |a, b| time(&built, a, b);
        // From the west: right to the south, left to the north (across
        // oncoming traffic), and straight on to the east. Along a parallel,
        // great circles make "straight on" a hair to the left (-0.0007
        // degree), where OSRM's sigmoid has its left branch: 0.092 s, against
        // 0.007 s a hair to the right, both cut down to nothing.
        assert_eq!(time(&built, 4, 3), leg(4, 0) + leg(0, 3) + 2_100);
        assert_eq!(time(&built, 4, 1), leg(4, 0) + leg(0, 1) + 7_300);
        assert_eq!(time(&built, 4, 2), leg(4, 0) + leg(0, 2));
        assert_eq!(time(&built, 3, 1), leg(3, 0) + leg(0, 1));
    }

    #[test]
    fn ferries_keep_their_crossing_time_and_boarding_is_a_turn() {
        const FERRY: WayRules = WayRules {
            forward_kmh: Some(5.0),
            backward_kmh: Some(5.0),
            roundabout: false,
            ferry: true,
            duration_s: Some(600.0),
        };
        let c = Coord::from_degrees;
        // A road east to the pier, a ferry north, a road east again.
        let r = roads_at(
            vec![
                c(45.0, 4.998),
                c(45.0, 4.999),
                c(45.0, 5.0),
                c(45.001, 5.0),
                c(45.002, 5.0),
                c(45.002, 5.001),
            ],
            &[(&[0, 1, 2], BOTH), (&[2, 3, 4], FERRY), (&[4, 5], BOTH)],
        );
        let built = build_road_graph(&r).unwrap();
        let g = &built.graph;
        // The ferry is not merged with the roads, and keeps its duration.
        assert_eq!(g.num_links(), 3);
        assert_eq!(built.stats.ferry_links, 1);
        assert_eq!(g.ferry_links().len(), 1);
        let ferry = g.edge_link(edge(&built, 2, 4)).0;
        assert!(g.is_ferry(ferry));
        let leg = |a, b| u64::from(g.graph().edge(edge(&built, a, b)).time_ms);
        assert_eq!(leg(2, 4), 600_000);
        assert_eq!(leg(4, 2), 600_000);
        // Boarding (a left turn) and leaving (a right turn) cost a turn
        // although only two roads meet; no oncoming traffic is crossed.
        assert_eq!(
            time(&built, 0, 5),
            leg(0, 2) + 5_300 + 600_000 + 2_100 + leg(4, 5)
        );
        // Points near the ferry snap to a road.
        let router = Router::new(g);
        let s = router.snap_source(c(45.0012, 5.0)).unwrap();
        assert!(!g.is_ferry(s.link));
        assert_eq!(s.link, g.edge_link(edge(&built, 4, 5)).0);
    }

    #[test]
    fn routes_start_on_streets_entered_only_by_u_turns() {
        // A two-way street 0 - 1 and a one-way loop 1 -> 2 -> 3 -> 0. At 1
        // there is another way out than back, so no U-turn: 1 -> 0 along
        // the street can only be taken by starting there. Its state is
        // kept for that, outside the core.
        let c = Coord::from_degrees;
        let r = roads_at(
            vec![
                c(45.0, 5.0),
                c(45.0, 5.001),
                c(45.001, 5.001),
                c(45.001, 5.0),
            ],
            &[(&[0, 1], BOTH), (&[1, 2, 3, 0], ONEWAY)],
        );
        let built = build_road_graph(&r).unwrap();
        let g = built.graph.graph();
        let turns = built.graph.turns();
        let back = g
            .out_edge_range(id(&built, 1))
            .filter(|&e| g.edge(e).to == id(&built, 0))
            .min_by_key(|&e| g.edge(e).time_ms)
            .unwrap();
        let state = turns.edge_state(back).unwrap();
        assert_eq!(turns.role(state), StateRole::StartOnly);
        assert_eq!(
            (built.stats.turns.start_only, built.stats.turns.end_only),
            (1, 0)
        );
        assert_eq!(time(&built, 1, 0), u64::from(g.edge(back).time_ms));
        assert!(turns.ends_are_connected());
    }

    #[test]
    fn u_turns_only_where_there_is_no_other_way_out() {
        let built = build_road_graph(&crossroads()).unwrap();
        let after = |a, b| -> Vec<usize> {
            turns_after(&built, a, b)
                .into_iter()
                .map(|(e, _)| e)
                .collect()
        };
        // At the center: every way but back.
        let mut expected = vec![edge(&built, 0, 1), edge(&built, 0, 2), edge(&built, 0, 3)];
        expected.sort_unstable();
        assert_eq!(after(4, 0), expected);
        // At a dead end: back, with the U-turn penalty.
        let back = edge(&built, 1, 0);
        let back_time = built.graph.graph().edge(back).time_ms;
        assert_eq!(turns_after(&built, 0, 1), vec![(back, back_time + 27_400)]);
    }

    fn restricted(kind: RestrictionKind, nodes: &[u32]) -> OsmRoads {
        let mut r = crossroads();
        r.restrictions.push(TurnRestriction {
            kind,
            nodes: nodes.to_vec(),
        });
        r
    }

    #[test]
    fn restrictions_over_a_node() {
        // No left turn from the west to the north.
        let built = build_road_graph(&restricted(RestrictionKind::No, &[4, 0, 1])).unwrap();
        assert_eq!(built.stats.restrictions_applied, 1);
        let after: Vec<usize> = turns_after(&built, 4, 0).iter().map(|t| t.0).collect();
        assert!(!after.contains(&edge(&built, 0, 1)));
        assert_eq!(after.len(), 2);
        // The north is still reached, with a U-turn at the end of an arm.
        let free = build_road_graph(&crossroads()).unwrap();
        assert!(time(&built, 4, 1) > time(&free, 4, 1) + 20_000);

        // Only straight on from the west.
        let built = build_road_graph(&restricted(RestrictionKind::Only, &[4, 0, 2])).unwrap();
        let after: Vec<usize> = turns_after(&built, 4, 0).iter().map(|t| t.0).collect();
        assert_eq!(after, vec![edge(&built, 0, 2)]);
        // Other approaches are not affected.
        assert_eq!(turns_after(&built, 3, 0).len(), 3);
    }

    #[test]
    fn restrictions_over_a_way() {
        // A ladder: 0 - 1 - 2 - 3 along the bottom, 1 - 4 - 5 - 2 above,
        // with dead ends 6 and 7 above 4 and 5 so that those are nodes.
        let c = Coord::from_degrees;
        let ways: &[(&[u32], WayRules)] = &[
            (&[0, 1, 2, 3], BOTH),
            (&[1, 4], BOTH),
            (&[4, 5], BOTH),
            (&[5, 2], BOTH),
            (&[4, 6], BOTH),
            (&[5, 7], BOTH),
        ];
        let coords = vec![
            c(45.0, 5.0),
            c(45.0, 5.001),
            c(45.0, 5.002),
            c(45.0, 5.003),
            c(45.001, 5.001),
            c(45.001, 5.002),
            c(45.002, 5.001),
            c(45.002, 5.002),
        ];
        let mut r = roads_at(coords.clone(), ways);
        // From 0 -> 1, along 1 -> 2, not into 2 -> 5.
        r.restrictions.push(TurnRestriction {
            kind: RestrictionKind::No,
            nodes: vec![0, 1, 2, 5],
        });
        let built = build_road_graph(&r).unwrap();
        assert_eq!(built.stats.restrictions_applied, 1);
        assert_eq!(built.stats.turns.copies, 1);
        // The plain state of 1 -> 2 still turns into 2 -> 5...
        let into_25 = edge(&built, 2, 5);
        assert!(turns_after(&built, 1, 2).iter().any(|t| t.0 == into_25));
        // ...but the route from 0 to 5 cannot go 0 -> 1 -> 2 -> 5.
        let g = &built.graph;
        let (_, edges) = g
            .turns()
            .route(g.graph(), id(&built, 0), id(&built, 5))
            .unwrap();
        let forbidden = [edge(&built, 0, 1), edge(&built, 1, 2), into_25].map(|e| e as u32);
        assert!(
            !edges.windows(3).any(|w| w == forbidden),
            "route {edges:?} takes the forbidden walk"
        );
        let free = build_road_graph(&roads_at(coords, ways)).unwrap();
        let (_, free_edges) = free
            .graph
            .turns()
            .route(free.graph.graph(), id(&free, 0), id(&free, 5))
            .unwrap();
        assert_eq!(
            free_edges.len(),
            3,
            "without the restriction: 0 -> 1 -> 2 -> 5"
        );
    }

    fn random_roads(rng: &mut Rng) -> OsmRoads {
        let n = 2 + rng.below(25) as usize;
        let mut r = OsmRoads {
            coords: (0..n)
                .map(|_| {
                    Some(Coord::from_degrees(
                        45.0 + rng.below(1000) as f64 * 1e-5,
                        5.0 + rng.below(1000) as f64 * 1e-5,
                    ))
                })
                .collect(),
            node_rules: vec![NodeRules::default(); n],
            ..OsmRoads::default()
        };
        for v in 0..n {
            match rng.below(20) {
                0 => r.coords[v] = None,
                1 => r.node_rules[v].blocked = true,
                2 => r.node_rules[v].penalty_forward_ms = 2_000,
                3 => r.node_rules[v].penalty_backward_ms = 1_000,
                _ => {}
            }
        }
        let speed =
            |rng: &mut Rng| [None, Some(10.0), Some(25.0), Some(50.0)][rng.below(4) as usize];
        for _ in 0..rng.below(2 * n as u64) {
            let len = 2 + rng.below(6) as usize;
            let nodes = (0..len).map(|_| rng.below(n as u64) as u32).collect();
            let ferry = rng.below(6) == 0;
            let mut rules = WayRules {
                forward_kmh: speed(rng),
                backward_kmh: speed(rng),
                roundabout: !ferry && rng.below(5) == 0,
                ferry,
                duration_s: (ferry && rng.below(2) == 0).then(|| 30.0 + rng.below(600) as f64),
            };
            if rules.forward_kmh.is_none() && rules.backward_kmh.is_none() {
                rules.forward_kmh = Some(30.0);
            }
            r.ways.push(RoadWay { nodes, rules });
        }

        // Restrictions along the ways: a node or a stretch of a way, entered
        // and left by a neighbor on any way.
        let neighbors = |v: u32, r: &OsmRoads| -> Vec<u32> {
            let mut out = Vec::new();
            for w in &r.ways {
                for (i, &x) in w.nodes.iter().enumerate() {
                    if x == v {
                        out.extend(i.checked_sub(1).map(|j| w.nodes[j]));
                        out.extend(w.nodes.get(i + 1).copied());
                    }
                }
            }
            out
        };
        for _ in 0..rng.below(4) {
            if r.ways.is_empty() {
                break;
            }
            let w = &r.ways[rng.below(r.ways.len() as u64) as usize].nodes;
            let i = rng.below(w.len() as u64) as usize;
            let j = (i + rng.below(3) as usize).min(w.len() - 1);
            let via = w[i..=j].to_vec();
            let (before, after) = (neighbors(via[0], &r), neighbors(via[via.len() - 1], &r));
            if before.is_empty() || after.is_empty() {
                continue;
            }
            let mut nodes = vec![before[rng.below(before.len() as u64) as usize]];
            nodes.extend(via);
            nodes.push(after[rng.below(after.len() as u64) as usize]);
            let kind = if rng.below(3) == 0 {
                RestrictionKind::Only
            } else {
                RestrictionKind::No
            };
            r.restrictions.push(TurnRestriction { kind, nodes });
        }
        r
    }

    /// Before its last component filter, the built turn graph gives exactly
    /// the reference costs between the nodes it keeps. The node-based graph
    /// covers the largest component of the reference graph, and the final
    /// turn graph is strongly connected.
    #[test]
    fn compaction_matches_reference_dijkstra_on_random_roads() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let (mut checked, mut dropped_penalties, mut applied, mut copies) = (0, 0, 0, 0);
        let (mut start_only, mut end_only) = (0, 0);
        for _ in 0..3000 {
            let r = random_roads(&mut rng);
            let built = build(&r, false, false).unwrap();
            let reference = reference_graph(&r, &built.penalty_free, &built.new_dead_ends).unwrap();
            let g = built.graph.graph();
            applied += built.stats.restrictions_applied;
            copies += built.stats.turns.copies;

            // Penalties are only dropped at dead ends of the final graph.
            dropped_penalties += built.penalty_free.len();
            for &v in &built.penalty_free {
                let v = id(&built, v);
                let mut neighbors: Vec<NodeId> = g.out_edges(v).map(|e| e.to).collect();
                for u in 0..g.num_nodes() as NodeId {
                    if g.out_edges(u).any(|e| e.to == v) {
                        neighbors.push(u);
                    }
                }
                neighbors.sort_unstable();
                neighbors.dedup();
                assert_eq!(neighbors.len(), 1, "node {v} is a dead end");
            }

            let turns = built.graph.turns();
            for s in 0..g.num_nodes() as NodeId {
                let expected = reference
                    .turns
                    .node_costs(&reference.nodes, built.origin[s as usize]);
                let got = turns.node_costs(g, s);
                for t in 0..g.num_nodes() {
                    assert_eq!(got[t], expected[built.origin[t] as usize], "{s} -> {t}");
                    checked += 1;
                }
            }

            // Coverage: graph nodes plus geometry points are exactly the
            // largest component of the reference graph, when it is unique.
            let comps = strongly_connected_components(&reference.nodes);
            let mut sizes = comps.sizes();
            sizes.sort_unstable();
            let unique_largest = sizes.len() < 2 || sizes[sizes.len() - 1] > sizes[sizes.len() - 2];
            if g.num_edges() > 0 && unique_largest {
                let c = comps.of_node[built.origin[0] as usize];
                let expected: usize = comps.of_node.iter().filter(|&&x| x == c).count();
                assert_eq!(
                    built.stats.nodes + built.stats.geometry_points,
                    expected,
                    "coverage of the largest component"
                );
            }

            // In the final turn graph, every state that can start a route
            // reaches every state that can end one.
            let last = build(&r, true, false).unwrap();
            assert!(last.graph.turns().ends_are_connected());
            start_only += last.stats.turns.start_only;
            end_only += last.stats.turns.end_only;
        }
        assert!(checked > 5000, "only {checked} pairs checked");
        assert!(
            dropped_penalties > 20,
            "only {dropped_penalties} dead-end penalties"
        );
        assert!(applied > 300, "only {applied} restrictions applied");
        assert!(copies > 30, "only {copies} restriction copies");
        assert!(start_only > 20, "only {start_only} start-only states");
        assert!(end_only > 20, "only {end_only} end-only states");
    }

    /// Costs at the intermediate points of merged links are the sums of the
    /// OSM segments up to them, in both directions, and node penalties are
    /// recorded where they are paid.
    #[test]
    fn link_profiles_add_up_the_segments() {
        let mut rng = Rng(0x0123_4567_89AB_CDEF);
        let (mut checked, mut penalties) = (0, 0);
        for _ in 0..4000 {
            let r = random_roads(&mut rng);
            let n = r.coords.len();
            let none = vec![false; n];
            // Segments by travel direction: forward time, backward time,
            // distance, end penalties. `None` if two ways share it.
            type Segment = (u64, u64, u64, EndPenalties);
            let mut segments: HashMap<(u32, u32), Option<Segment>> = HashMap::new();
            for l in split_ways(&r, true, &none, &none).unwrap().iter() {
                let (f, b, d) = l.totals();
                let p = l.end_penalties;
                for (key, value) in [
                    ((l.a, l.b), (f, b, d, p)),
                    ((l.b, l.a), (b, f, d, reversed(p))),
                ] {
                    segments
                        .entry(key)
                        .and_modify(|v| *v = None)
                        .or_insert(Some(value));
                }
            }
            let compacted =
                compact(split_ways(&r, false, &none, &none).unwrap(), n, &none).unwrap();
            'links: for l in compacted.iter() {
                assert_eq!(l.costs.len(), l.via.len());
                let nodes: Vec<u32> = l.nodes(false).collect();
                let mut parts = Vec::new();
                for w in nodes.windows(2) {
                    let Some(Some(segment)) = segments.get(&(w[0], w[1])) else {
                        continue 'links;
                    };
                    parts.push(*segment);
                }
                let (mut forward, mut backward, mut distance) = (0, 0, 0);
                for (i, p) in l.costs.iter().enumerate() {
                    let (f, b, d, _) = parts[i];
                    (forward, backward, distance) = (forward + f, backward + b, distance + d);
                    assert_eq!(u64::from(p.distance_m), distance);
                    if l.forward_ms.is_some() {
                        assert_eq!(u64::from(p.forward_ms), forward);
                        assert_eq!(p.forward_penalty_ms, parts[i].3.b_forward_ms);
                    }
                    if l.backward_ms.is_some() {
                        assert_eq!(u64::from(p.backward_ms), backward);
                        assert_eq!(p.backward_penalty_ms, parts[i + 1].3.a_backward_ms);
                    }
                    penalties += usize::from(p.forward_penalty_ms + p.backward_penalty_ms > 0);
                    checked += 1;
                }
                assert_eq!(l.end_penalties.a_backward_ms, parts[0].3.a_backward_ms);
                assert_eq!(
                    l.end_penalties.b_forward_ms,
                    parts[parts.len() - 1].3.b_forward_ms
                );
            }
        }
        assert!(checked > 2000, "only {checked} points checked");
        assert!(penalties > 100, "only {penalties} points with a penalty");
    }

    /// Inserts nodes into the ways: each at `c`, between the adjacent nodes
    /// `x` and `y`, `fraction` of the way from `x`. Returns their dense
    /// indices, or `None` if a segment is not on exactly one way, or a
    /// restriction relies on it.
    fn insert_nodes(r: &mut OsmRoads, points: &[(u32, u32, Coord, f64)]) -> Option<Vec<u32>> {
        let mut places = Vec::new();
        for (p, &(x, y, _, fraction)) in points.iter().enumerate() {
            let restricted = r
                .restrictions
                .iter()
                .any(|t| t.nodes.contains(&x) || t.nodes.contains(&y));
            if x == y || restricted {
                return None;
            }
            let mut found = None;
            for (w, way) in r.ways.iter().enumerate() {
                for i in 0..way.nodes.len().saturating_sub(1) {
                    let (a, b) = (way.nodes[i], way.nodes[i + 1]);
                    if (a, b) == (x, y) || (a, b) == (y, x) {
                        if found.is_some() {
                            return None;
                        }
                        let along = if a == x { fraction } else { 1.0 - fraction };
                        found = Some((w, i, along, p));
                    }
                }
            }
            places.push(found?);
        }
        let ids: Vec<u32> = (0..points.len())
            .map(|p| (r.coords.len() + p) as u32)
            .collect();
        for &(_, _, c, _) in points {
            r.coords.push(Some(c));
            r.node_rules.push(NodeRules::default());
        }
        // From the last place in each way, so indices stay valid; on the
        // same segment, the furthest first.
        places.sort_by(|a, b| (b.0, b.1).cmp(&(a.0, a.1)).then(b.2.total_cmp(&a.2)));
        for (w, i, _, p) in places {
            r.ways[w].nodes.insert(i + 1, ids[p]);
        }
        Some(ids)
    }

    /// Routes between points in the middle of road segments, snapped to
    /// them, cost what the reference gives once real nodes are inserted at
    /// those points, within rounding: times and distances are interpolated
    /// along a segment instead of rounded at a node, and the inserted nodes
    /// are rounded to 1e-7 degree (about 1 cm, so 4 ms at 10 km/h). Routes
    /// can only cost more where the import dropped states of the turn graph
    /// that the reference keeps. Dijkstra on the same search gives the costs
    /// of the contraction hierarchy.
    #[test]
    fn routes_between_snapped_points_match_inserted_nodes() {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        let (mut checked, mut costlier, mut same_link, mut behind) = (0, 0, 0, 0);
        for _ in 0..200 {
            let r = random_roads(&mut rng);
            let built = build_road_graph(&r).unwrap();
            let g = &built.graph;
            if g.num_links() == 0 {
                continue;
            }
            let mut router = Router::new(g);
            let mut by_coord: HashMap<Coord, Option<u32>> = HashMap::new();
            for (v, c) in r.coords.iter().enumerate() {
                if let Some(c) = c {
                    by_coord
                        .entry(*c)
                        .and_modify(|x| *x = None)
                        .or_insert(Some(v as u32));
                }
            }
            let dense = |c: Coord| by_coord.get(&c).copied().flatten();
            for _ in 0..80 {
                // A point on a random segment, as (coordinate, link,
                // segment, its ends); the second one often on the same link.
                let pick = |rng: &mut Rng, link: Option<u32>| {
                    let link = link.unwrap_or_else(|| rng.below(g.num_links() as u64) as u32);
                    let k = rng.below(g.link_points(link).len() as u64 + 1) as u32;
                    let fraction = 0.05 + 0.9 * rng.below(1000) as f64 / 1000.0;
                    let (p, q) = (g.link_point(link, k), g.link_point(link, k + 1));
                    let c = Coord::from_degrees(
                        p.lat() + fraction * (q.lat() - p.lat()),
                        p.lon() + fraction * (q.lon() - p.lon()),
                    );
                    (c, link, k, p, q)
                };
                let (cs, ls, ks, ps, qs) = pick(&mut rng, None);
                let same = rng.below(3) == 0;
                let (ct, lt, kt, pt, qt) = pick(&mut rng, same.then_some(ls));
                let (Some(source), Some(target)) = (router.snap_source(cs), router.snap_target(ct))
                else {
                    continue;
                };
                // Points moved onto a node are tested apart.
                let on_node = |f: f64| f == 0.0 || f == 1.0;
                if (source.link, source.position.segment) != (ls, ks)
                    || (target.link, target.position.segment) != (lt, kt)
                    || source.position == target.position
                    || on_node(source.position.fraction)
                    || on_node(target.position.fraction)
                {
                    continue;
                }
                let (Some(xs), Some(ys), Some(xt), Some(yt)) =
                    (dense(ps), dense(qs), dense(pt), dense(qt))
                else {
                    continue;
                };
                let mut roads = r.clone();
                let points = [
                    (xs, ys, source.coord, source.position.fraction),
                    (xt, yt, target.coord, target.position.fraction),
                ];
                let Some(ids) = insert_nodes(&mut roads, &points) else {
                    continue;
                };
                let reference =
                    reference_graph(&roads, &built.penalty_free, &built.new_dead_ends).unwrap();
                let expected =
                    reference.turns.node_costs(&reference.nodes, ids[0])[ids[1] as usize];

                let search = router.search(source, target);
                let route = router.route_between(source, target);
                let dijkstra = shortest_path(g.turns().graph(), &search.sources, &search.targets)
                    .map(|p| search.route_cost(p.cost));
                assert_eq!(route.as_ref().map(|r| r.cost), dijkstra, "CH and Dijkstra");
                let (Some(route), Some(expected)) = (route.clone(), expected) else {
                    panic!("route {route:?}, reference {expected:?}");
                };
                // Rounding, and a tenth of a second for a turn whose angle,
                // taken toward an inserted node (a rounded coordinate),
                // lands across one of the steps turns are cut down to.
                const ROUNDING_MS: u64 = 12 + 100;
                const ROUNDING_M: u64 = 4;
                assert!(
                    route.cost.time_ms + ROUNDING_MS >= expected.time_ms,
                    "{:?} cheaper than the reference {expected:?}",
                    route.cost
                );
                if route.cost.time_ms > expected.time_ms + ROUNDING_MS {
                    costlier += 1;
                    // Only where the import dropped states the reference
                    // can still use (see `routable_turn_states`).
                    assert!(
                        built.stats.turns.states < built.stats.turns.states_before_scc,
                        "{:?} costlier than the reference {expected:?}",
                        route.cost
                    );
                } else if route.cost.time_ms == expected.time_ms {
                    assert!(
                        route.cost.distance_m.abs_diff(expected.distance_m) <= ROUNDING_M,
                        "{:?} {expected:?}",
                        route.cost
                    );
                }

                // The shape goes from one point to the other along the
                // edges, as long as the route.
                assert_eq!(route.geometry.first(), Some(&source.coord));
                assert_eq!(route.geometry.last(), Some(&target.coord));
                let length: f64 = route
                    .geometry
                    .windows(2)
                    .map(|w| w[0].distance_m(w[1]))
                    .sum();
                assert!(
                    (length - route.cost.distance_m as f64).abs() <= 2.0 + route.edges.len() as f64,
                    "shape {length} m, route {:?}",
                    route.cost
                );
                if source.link == target.link {
                    same_link += 1;
                    if route.edges.len() > 1 && route.edges[0] == route.edges[route.edges.len() - 1]
                    {
                        behind += 1;
                    }
                }
                checked += 1;
            }
        }
        assert!(checked > 2000, "only {checked} routes checked");
        assert!(same_link > 300, "only {same_link} routes on one link");
        assert!(
            behind > 30,
            "only {behind} routes coming back to their edge"
        );
        assert!(
            costlier * 100 < checked,
            "{costlier} of {checked} routes costlier than the reference"
        );
    }

    /// Points on a node, or close to it, are moved onto it: routes start on
    /// every edge leaving it that can start a route, and end on every edge
    /// reaching the other node that can end one (or on the edge they start
    /// on), as Dijkstra on the turn graph gives.
    #[test]
    fn routes_between_nodes_match_turn_dijkstra() {
        let mut rng = Rng(0x6A09_E667_F3BC_C908);
        let (mut checked, mut same) = (0, 0);
        for _ in 0..150 {
            let r = random_roads(&mut rng);
            let built = build_road_graph(&r).unwrap();
            let g = &built.graph;
            let n = g.graph().num_nodes() as NodeId;
            if n == 0 {
                continue;
            }
            let turns = g.turns();
            let mut router = Router::new(g);
            for _ in 0..40 {
                let (s, t) = (rng.below(n as u64) as NodeId, rng.below(n as u64) as NodeId);
                // Exactly on the node, or 0.3 m north of it.
                let shift = if rng.below(2) == 0 { 0 } else { 30 };
                let at = |v: NodeId| {
                    let c = g.coord(v);
                    Coord {
                        lat_e7: c.lat_e7 + shift,
                        ..c
                    }
                };
                let Some(route) = router.route(at(s), at(t)) else {
                    continue;
                };
                let on = |snapped: Snapped, v: NodeId| {
                    let (a, b) = g.link_nodes(snapped.link);
                    snapped.coord == g.coord(v) && (a == v || b == v)
                };
                if !on(route.source, s) || !on(route.target, t) {
                    continue;
                }
                let sources: Vec<(NodeId, Cost)> = turns
                    .sources_at(g.graph(), s)
                    .into_iter()
                    .filter(|&(state, _)| turns.role(state).can_start())
                    .collect();
                let heads = turns.state_heads(g.graph());
                let targets: Vec<(NodeId, Cost)> = (0..heads.len() as NodeId)
                    .filter(|&state| heads[state as usize] == t && turns.role(state).can_end())
                    .map(|state| (state, Cost::ZERO))
                    .collect();
                // A route along one edge takes no turn: it can end on a state
                // that cannot end routes in general.
                let direct = sources
                    .iter()
                    .filter(|&&(state, _)| heads[state as usize] == t)
                    .map(|&(_, cost)| cost);
                let expected = if s == t {
                    same += 1;
                    Cost::ZERO
                } else {
                    shortest_path(turns.graph(), &sources, &targets)
                        .map(|p| p.cost)
                        .into_iter()
                        .chain(direct)
                        .min()
                        .unwrap()
                };
                assert_eq!(route.cost, expected, "{s} -> {t}");
                if s != t {
                    assert_eq!(g.graph().edge_tail(route.edges[0] as usize), s);
                    assert_eq!(g.graph().edge(*route.edges.last().unwrap() as usize).to, t);
                }
                assert_eq!(route.geometry.first(), Some(&g.coord(s)));
                assert_eq!(route.geometry.last(), Some(&g.coord(t)));
                checked += 1;
            }
        }
        assert!(checked > 2000, "only {checked} routes checked");
        assert!(same > 20, "only {same} routes on one node");
    }

    /// Matrices give the cost of the route between each source and each
    /// target: points along links, on nodes, several on one link, repeated.
    #[test]
    fn matrices_match_routes_between_points() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let (mut cells, mut same_link) = (0, 0);
        for _ in 0..150 {
            let r = random_roads(&mut rng);
            let built = build_road_graph(&r).unwrap();
            let g = &built.graph;
            if g.num_links() == 0 {
                continue;
            }
            let mut router = Router::new(g);
            let mut coords: Vec<Coord> = Vec::new();
            for _ in 0..2 + rng.below(14) {
                let c = match rng.below(4) {
                    0 => g.coord(rng.below(g.graph().num_nodes() as u64) as NodeId),
                    1 if !coords.is_empty() => coords[rng.below(coords.len() as u64) as usize],
                    _ => {
                        let link = rng.below(g.num_links() as u64) as u32;
                        let k = rng.below(g.link_points(link).len() as u64 + 1) as u32;
                        let f = rng.below(1001) as f64 / 1000.0;
                        let (p, q) = (g.link_point(link, k), g.link_point(link, k + 1));
                        Coord::from_degrees(
                            p.lat() + f * (q.lat() - p.lat()),
                            p.lon() + f * (q.lon() - p.lon()),
                        )
                    }
                };
                coords.push(c);
            }
            let sources: Vec<Snapped> = coords
                .iter()
                .filter_map(|&c| router.snap_source(c))
                .collect();
            let targets: Vec<Snapped> = coords
                .iter()
                .rev()
                .filter_map(|&c| router.snap_target(c))
                .collect();
            let threads = 1 + rng.below(3) as usize;
            let m = router.matrix(&sources, &targets, threads);
            assert_eq!((m.rows(), m.cols()), (sources.len(), targets.len()));
            for (i, &s) in sources.iter().enumerate() {
                for (j, &t) in targets.iter().enumerate() {
                    let expected = router.route_between(s, t).map(|route| route.cost);
                    assert_eq!(m.get(i, j), expected, "{s:?} -> {t:?}");
                    cells += 1;
                    same_link += usize::from(s.link == t.link);
                }
            }
        }
        assert!(cells > 5000, "only {cells} cells");
        assert!(same_link > 500, "only {same_link} cells on one link");
    }

    /// A random point of a random link of `g`, off the road.
    fn point_near_link(rng: &mut Rng, g: &RoadGraph) -> Coord {
        let link = rng.below(g.num_links() as u64) as u32;
        let k = rng.below(g.link_points(link).len() as u64 + 1) as u32;
        let f = rng.below(1001) as f64 / 1000.0;
        let (p, q) = (g.link_point(link, k), g.link_point(link, k + 1));
        Coord::from_degrees(
            p.lat() + f * (q.lat() - p.lat()) + (rng.below(21) as f64 - 10.0) * 1e-6,
            p.lon() + f * (q.lon() - p.lon()) + (rng.below(21) as f64 - 10.0) * 1e-6,
        )
    }

    /// Points along every link of `g`, at most `step_m` apart, and its
    /// nodes.
    fn road_points(g: &RoadGraph, step_m: f64) -> Vec<Snapped> {
        let mut points = Vec::new();
        for link in 0..g.num_links() as u32 {
            let last = g.link_points(link).len() as u32;
            for segment in 0..=last {
                let (p, q) = (g.link_point(link, segment), g.link_point(link, segment + 1));
                let pieces = (p.distance_m(q) / step_m).ceil().max(1.0) as u32;
                for k in 0..=pieces {
                    let fraction = f64::from(k) / f64::from(pieces);
                    points.push(Snapped {
                        link,
                        position: LinkPosition { segment, fraction },
                        coord: Coord::from_degrees(
                            p.lat() + fraction * (q.lat() - p.lat()),
                            p.lon() + fraction * (q.lon() - p.lon()),
                        ),
                        distance_m: 0.0,
                    });
                }
            }
        }
        points
    }

    /// Times read from what a point reaches are those of the routes from
    /// it, within the limit.
    #[test]
    fn reach_matches_routes_from_the_point() {
        let mut rng = Rng(0xD1B5_4A32_D192_ED03);
        let (mut within, mut beyond, mut zero) = (0, 0, 0);
        for _ in 0..150 {
            let r = random_roads(&mut rng);
            let built = build_road_graph(&r).unwrap();
            let g = &built.graph;
            if g.num_links() == 0 {
                continue;
            }
            let mut router = Router::new(g);
            let mut targets: Vec<Snapped> = (0..30)
                .filter_map(|_| {
                    let c = match rng.below(3) {
                        0 => g.coord(rng.below(g.graph().num_nodes() as u64) as NodeId),
                        _ => point_near_link(&mut rng, g),
                    };
                    router.snap_target(c)
                })
                .collect();
            targets.extend(road_points(g, 200.0));
            for _ in 0..3 {
                let c = match rng.below(3) {
                    0 => g.coord(rng.below(g.graph().num_nodes() as u64) as NodeId),
                    _ => point_near_link(&mut rng, g),
                };
                let Some(source) = router.snap_source(c) else {
                    continue;
                };
                let limit = rng.below(240_000);
                let reach = router.reach(source, limit);
                for t in targets.iter().chain([&source]) {
                    let expected = router
                        .route_between(source, *t)
                        .map(|route| route.cost.time_ms)
                        .filter(|&time| time <= limit);
                    assert_eq!(router.time_at(&reach, t), expected, "{source:?} -> {t:?}");
                    match expected {
                        Some(0) => zero += 1,
                        Some(_) => within += 1,
                        None => beyond += 1,
                    }
                }
            }
        }
        assert!(
            within > 10_000 && beyond > 10_000,
            "{within} within, {beyond} beyond"
        );
        assert!(zero > 100, "only {zero} at time zero");
    }

    /// A point reaches the part of its own street behind it by going round
    /// a one-way loop, even though no route from elsewhere can end on that
    /// loop (its state only starts routes).
    #[test]
    fn reach_comes_back_round_a_loop_routes_cannot_end_on() {
        // A two-way street 0 - 1 and a one-way ring 1 -> 2 -> 3 -> 1 that
        // the street may not turn into: the ring can be left, not entered.
        let c = Coord::from_degrees;
        let mut r = roads_at(
            vec![
                c(45.0, 4.998),
                c(45.0, 5.0),
                c(45.0, 5.002),
                c(45.002, 5.002),
            ],
            &[(&[0, 1], BOTH), (&[1, 2, 3, 1], ONEWAY)],
        );
        r.restrictions.push(TurnRestriction {
            kind: RestrictionKind::No,
            nodes: vec![0, 1, 2],
        });
        let built = build_road_graph(&r).unwrap();
        let g = &built.graph;
        let mut router = Router::new(g);
        let source = router.snap_source(c(45.001, 5.002)).unwrap();
        // Behind the source on the ring: snapped as a source, since routes
        // from elsewhere cannot end there.
        let behind = router.snap_source(c(45.0, 5.001)).unwrap();
        assert_eq!(source.link, behind.link);
        let edge = g
            .link_edges(source.link)
            .into_iter()
            .flatten()
            .next()
            .unwrap();
        let state = g.turns().edge_state(edge).unwrap();
        assert_eq!(g.turns().role(state), StateRole::StartOnly);
        let route = router.route_between(source, behind).unwrap();
        let reach = router.reach(source, route.cost.time_ms);
        assert_eq!(router.time_at(&reach, &behind), Some(route.cost.time_ms));
        let reach = router.reach(source, route.cost.time_ms - 1);
        assert_eq!(router.time_at(&reach, &behind), None);
    }

    /// Isochrone polygons hold every road point reached within their
    /// limit, and nothing farther than `(2 + sqrt(2))` cells from them.
    #[test]
    fn isochrones_enclose_the_roads_reached_and_little_else() {
        let mut rng = Rng(0x94D0_49BB_1331_11EB);
        let (mut inside, mut checked) = (0, 0);
        for _ in 0..60 {
            let r = random_roads(&mut rng);
            let built = build_road_graph(&r).unwrap();
            let g = &built.graph;
            if g.num_links() == 0 {
                continue;
            }
            let router = Router::new(g);
            let Some(source) = router.snap_source(point_near_link(&mut rng, g)) else {
                continue;
            };
            let cell = 10.0 + rng.below(50) as f64;
            let limit = rng.below(150_000);
            let reach = router.reach(source, limit);
            let grid = ReachGrid::new(g, &reach, cell, 1);
            let block = 1 + rng.below(8) as usize;
            let by_blocks = ReachGrid::by_blocks(g, &reach, cell, 1 + block % 3, block);
            assert_eq!(by_blocks, grid, "blocks of {block} edges");
            // Road points reached, with their time, on the plane. Points
            // are close enough that one lies within a tenth of a cell
            // before every sample, along its road. Ferries reach their far
            // end, not the water they cross.
            let mut reached: Vec<((f64, f64), u64)> = road_points(g, cell / 10.0)
                .iter()
                .filter(|p| !g.is_ferry(p.link))
                .chain([&source])
                .filter_map(|p| {
                    let time = router.time_at(&reach, p)?;
                    Some((grid.plane.to_xy(p.coord), time))
                })
                .collect();
            // Even where no road goes on from there in time.
            reached.extend(reach.edges.iter().filter_map(|r| {
                let edge = r.edge as usize;
                let e = g.graph().edge(edge);
                let landing = r.time_ms + g.split_edge(edge, r.from).1.time_ms;
                (g.is_ferry(g.edge_link(edge).0) && landing <= limit)
                    .then(|| (grid.plane.to_xy(g.coord(e.to)), landing))
            }));
            reached.sort_unstable_by_key(|&(_, t)| t);
            let (x0, y0) = grid.grid.origin;
            let (w, h) = (grid.grid.nx as f64 * cell, grid.grid.ny as f64 * cell);
            for level in [limit, rng.below(limit + 1)] {
                let polygons = grid.polygons(level);
                let contains = |p| polygons.iter().any(|poly| poly.contains(p));
                for &(p, _) in reached.iter().take_while(|&&(_, t)| t <= level) {
                    assert!(contains(p), "{p:?} reached within {level} ms is outside");
                    // What makes it so: the corners of its cell are inside.
                    let (i, j) = (
                        ((p.0 - x0) / cell).floor() as usize,
                        ((p.1 - y0) / cell).floor() as usize,
                    );
                    for (a, b) in [(i, j), (i + 1, j), (i, j + 1), (i + 1, j + 1)] {
                        let v = grid.grid.values[b * grid.grid.nx + a];
                        assert!(u64::from(v) <= level, "corner ({a}, {b}) of {p:?}: {v} ms");
                    }
                    checked += 1;
                }
                let far = (RADIUS_CELLS + 2f64.sqrt() + 0.1) * cell;
                for _ in 0..100 {
                    let p = (
                        x0 + rng.below(1000) as f64 / 1000.0 * w,
                        y0 + rng.below(1000) as f64 / 1000.0 * h,
                    );
                    if contains(p) {
                        let near = reached
                            .iter()
                            .take_while(|&&(_, t)| t <= level)
                            .any(|&(q, _)| (q.0 - p.0).hypot(q.1 - p.1) <= far);
                        assert!(near, "{p:?} is inside but far from the roads");
                        inside += 1;
                    }
                }
            }
        }
        assert!(checked > 50_000, "only {checked} road points checked");
        assert!(inside > 1_000, "only {inside} plane points inside");
    }

    /// The contraction hierarchy of the final turn graph gives the costs of
    /// Dijkstra on it, between every pair of nodes.
    #[test]
    fn contraction_matches_turn_dijkstra_on_random_roads() {
        let mut rng = Rng(0x5DEE_CE66_D1CE_B00C);
        let mut checked = 0;
        for _ in 0..150 {
            let r = random_roads(&mut rng);
            let built = build_road_graph(&r).unwrap();
            let g = built.graph.graph();
            let turns = built.graph.turns();
            let heads = turns.state_heads(g);
            let mut query = ChQuery::new(built.graph.ch());
            for s in 0..g.num_nodes() as NodeId {
                let expected = turns.node_costs(g, s);
                let sources = turns.sources_at(g, s);
                for t in 0..g.num_nodes() as NodeId {
                    if t == s {
                        continue;
                    }
                    let targets: Vec<(NodeId, Cost)> = (0..heads.len() as NodeId)
                        .filter(|&state| heads[state as usize] == t)
                        .map(|state| (state, Cost::ZERO))
                        .collect();
                    let got = query.cost(&sources, &targets);
                    assert_eq!(got, expected[t as usize], "{s} -> {t}");
                    checked += 1;
                }
            }
        }
        assert!(checked > 5000, "only {checked} pairs checked");
    }

    #[test]
    fn empty_input() {
        let built = build_road_graph(&OsmRoads::default()).unwrap();
        assert_eq!(built.graph.graph().num_nodes(), 0);
        assert_eq!(built.stats.components, 0);
        assert_eq!(
            reference_graph(&OsmRoads::default(), &[], &[])
                .unwrap()
                .nodes
                .num_nodes(),
            0
        );
    }
}
