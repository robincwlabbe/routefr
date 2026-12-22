//! Turns: their cost (OSRM's car model), turn restrictions, and the
//! edge-based graph that carries both.
//!
//! In the edge-based graph ([`TurnGraph`]), each *state* is a directed edge
//! of the node-based graph, and each arc an allowed turn from one edge into
//! the next. An arc costs the edge it enters plus the time lost turning.
//! Restrictions over a single node remove arcs. Restrictions over several
//! edges (via ways) forbid a whole walk: the edges along the walk get copies,
//! reached only from its first edge, so the walk's last turn can be removed
//! there and nowhere else (an Aho–Corasick automaton over the forbidden
//! walks, the states being its prefixes).

use std::collections::{HashMap, HashSet};

use routefr_core::dijkstra::{many_to_all, shortest_path};
use routefr_core::{Cost, Graph, InputEdge, NodeId, strongly_connected_components};

use crate::coord::Coord;

/// Whether a restriction forbids its turn or makes it the only one allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestrictionKind {
    /// The turn is forbidden.
    No,
    /// The turn is the only one allowed from the *from* way.
    Only,
}

/// A turn restriction as a path of OSM nodes (dense indices): the node
/// before the via part on the *from* way, the via node (or the nodes of the
/// via ways, in order), and the node after it on the *to* way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRestriction {
    /// Forbidden or only allowed turn.
    pub kind: RestrictionKind,
    /// Dense node indices, as described above.
    pub nodes: Vec<u32>,
}

/// The via part of a restriction relation, as OSM node lists.
#[derive(Debug, Clone, Copy)]
pub enum Via<'a> {
    /// A via node.
    Node(i64),
    /// Via ways, each as its node list.
    Ways(&'a [&'a [i64]]),
}

/// Turns a restriction relation into its node path (OSM ids), or `None` if
/// it does not fit together. As in OSRM, the from and to ways must start or
/// end at the via part, and via ways must follow each other end to end.
pub fn restriction_path(from: &[i64], via: Via<'_>, to: &[i64]) -> Option<Vec<i64>> {
    let ends = |w: &[i64]| -> Option<(i64, i64)> { Some((*w.first()?, *w.last()?)) };
    // Node before `v` when arriving at `v` along `way`, and after it when
    // leaving `v` along `way`.
    let before = |way: &[i64], v: i64| match ends(way)? {
        (_, last) if last == v && way.len() >= 2 => Some(way[way.len() - 2]),
        (first, _) if first == v && way.len() >= 2 => Some(way[1]),
        _ => None,
    };
    let after = |way: &[i64], v: i64| match ends(way)? {
        (first, _) if first == v && way.len() >= 2 => Some(way[1]),
        (_, last) if last == v && way.len() >= 2 => Some(way[way.len() - 2]),
        _ => None,
    };

    let mut path = Vec::new();
    match via {
        Via::Node(v) => {
            path.push(before(from, v)?);
            path.push(v);
        }
        Via::Ways(ways) => {
            let (f1, f2) = ends(from)?;
            let (v1, v2) = ends(ways.first()?)?;
            let a = [f2, f1].into_iter().find(|&x| x == v1 || x == v2)?;
            path.push(before(from, a)?);
            path.push(a);
            for way in ways {
                let current = *path.last().expect("path is not empty");
                let (first, last) = ends(way)?;
                if way.len() < 2 {
                    return None;
                } else if first == current {
                    path.extend_from_slice(&way[1..]);
                } else if last == current {
                    path.extend(way[..way.len() - 1].iter().rev());
                } else {
                    return None;
                }
            }
        }
    }
    let b = *path.last().expect("path is not empty");
    path.push(after(to, b)?);
    // Consecutive nodes must differ (no zero-length piece).
    path.windows(2).all(|w| w[0] != w[1]).then_some(path)
}

// OSRM car profile (car.lua, v26.11), `process_turn`.
const TURN_PENALTY_S: f64 = 7.5;
const TURN_BIAS: f64 = 1.075;
const ONCOMING_TURN_PENALTY_S: f64 = 2.0;
const U_TURN_PENALTY_S: f64 = 20.0;

/// Distance along a road at which its direction is taken, at an
/// intersection (OSRM looks about as far ahead).
pub const BEARING_LOOKAHEAD_M: f64 = 10.0;

/// The same along a roundabout, whose ring curves too tightly for the
/// direction 10 m away to be the one at the junction.
pub const ROUNDABOUT_LOOKAHEAD_M: f64 = 2.0;

/// Time lost in a turn, in milliseconds, as OSRM's car profile counts it for
/// right-hand traffic. `angle` is in degrees, from -180 to 180: 0 straight
/// on, positive to the right. `roads` is the number of roads meeting at the
/// node, the road arrived by included. `mode_change` is boarding or leaving
/// a ferry.
///
/// Only intersections (more than two roads), U-turns and mode changes cost
/// time: a sigmoid of the angle up to 7.5 s, cheaper to the right; 2 s more
/// for a turn across oncoming traffic (to the left, at an intersection,
/// outside roundabouts); 20 s more for a U-turn. The sum is cut down to a
/// tenth of a second, as OSRM stores it.
pub fn turn_duration_ms(
    angle: f64,
    roads: u32,
    u_turn: bool,
    mode_change: bool,
    from_roundabout: bool,
    to_roundabout: bool,
) -> u32 {
    if roads <= 2 && !u_turn && !mode_change {
        return 0;
    }
    let mut seconds = if angle >= 0.0 {
        TURN_PENALTY_S / (1.0 + (-((13.0 / TURN_BIAS) * angle / 180.0 - 6.5 * TURN_BIAS)).exp())
    } else {
        TURN_PENALTY_S / (1.0 + (-((13.0 * TURN_BIAS) * -angle / 180.0 - 6.5 / TURN_BIAS)).exp())
    };
    if angle < 0.0 && !u_turn && roads > 2 && !from_roundabout && !to_roundabout {
        let sharpness = 1.0 / (1.0 + (-(13.0 * angle.abs() / 180.0 - 3.25)).exp());
        seconds += ONCOMING_TURN_PENALTY_S * sharpness;
    }
    if u_turn {
        seconds += U_TURN_PENALTY_S;
    }
    // OSRM keeps turn durations in tenths of a second, cut down rather than
    // rounded; a near-straight crossing (under 0.1 s) is then free.
    (seconds * 10.0) as u32 * 100
}

/// Initial bearing from `a` to `b`, in degrees clockwise from north, in
/// `[0, 360)`.
pub fn bearing(a: Coord, b: Coord) -> f64 {
    bearing_deg(a.lat(), a.lon(), b.lat(), b.lon())
}

/// [`bearing`] between points given in degrees.
fn bearing_deg(lat_a: f64, lon_a: f64, lat_b: f64, lon_b: f64) -> f64 {
    let (lat1, lat2) = (lat_a.to_radians(), lat_b.to_radians());
    let dlon = (lon_b - lon_a).to_radians();
    let y = dlon.sin() * lat2.cos();
    let x = lat1.cos() * lat2.sin() - lat1.sin() * lat2.cos() * dlon.cos();
    y.atan2(x).to_degrees().rem_euclid(360.0)
}

/// Angle of the turn from heading `from_deg` to heading `to_deg`, in
/// `(-180, 180]`, positive to the right.
pub fn turn_angle(from_deg: f64, to_deg: f64) -> f64 {
    let a = (to_deg - from_deg).rem_euclid(360.0);
    if a > 180.0 { a - 360.0 } else { a }
}

/// Bearing of a road leaving `points[0]`, taken at the point `lookahead_m`
/// further along `points` (or at its last point if the road is shorter).
pub(crate) fn road_heading(points: impl IntoIterator<Item = Coord>, lookahead_m: f64) -> f64 {
    let mut points = points.into_iter();
    let Some(start) = points.next() else {
        return 0.0;
    };
    let mut walked = 0.0;
    let mut prev = start;
    for p in points {
        let d = prev.distance_m(p);
        if walked + d >= lookahead_m && d > 0.0 {
            // Not rounded to a coordinate: 1e-7 degree is about 0.3 degree
            // of heading 2 m away.
            let t = (lookahead_m - walked) / d;
            return bearing_deg(
                start.lat(),
                start.lon(),
                prev.lat() + t * (p.lat() - prev.lat()),
                prev.lon() + t * (p.lon() - prev.lon()),
            );
        }
        walked += d;
        prev = p;
    }
    bearing(start, prev)
}

/// What turns need to know about the two ends of a link (a road piece
/// between two nodes `a` and `b`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct LinkEnds {
    /// Heading of the road leaving `a` into the link.
    pub bearing_a: f64,
    /// Heading of the road leaving `b` into the link.
    pub bearing_b: f64,
    /// Whether the piece of road at `a` (at `b`) is part of a roundabout.
    pub roundabout_a: bool,
    pub roundabout_b: bool,
    /// Whether the link is a ferry (or a car shuttle train): boarding and
    /// leaving it are turns.
    pub ferry: bool,
}

impl LinkEnds {
    pub fn reversed(self) -> Self {
        Self {
            bearing_a: self.bearing_b,
            bearing_b: self.bearing_a,
            roundabout_a: self.roundabout_b,
            roundabout_b: self.roundabout_a,
            ferry: self.ferry,
        }
    }
}

/// A node of the network as read, before any component is removed: the
/// number of roads meeting there and of ways to leave it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Junction {
    pub roads: u32,
    pub exits: u32,
}

/// Everything the edge-based graph is built from.
pub(crate) struct TurnInput<'a> {
    /// The node-based graph.
    pub graph: &'a Graph,
    /// Per edge, in CSR order: `link << 1 | reversed`.
    pub edge_link: &'a [u32],
    pub links: &'a [LinkEnds],
    /// Per node of `graph`.
    pub junctions: &'a [Junction],
    /// Forbidden walks: sequences of at least two consecutive edges.
    pub forbidden: &'a [Vec<u32>],
}

/// Counts reported for the edge-based graph.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnStats {
    /// States before keeping the largest component.
    pub states_before_scc: usize,
    /// States added by restrictions over several edges.
    pub copies: usize,
    /// Strongly connected components of the states.
    pub components: usize,
    /// Share of the states in the largest component (the core).
    pub largest_component_share: f64,
    /// States kept outside the core: leading into it (they can only start
    /// routes), reached from it (they can only end routes).
    pub start_only: usize,
    /// See [`Self::start_only`].
    pub end_only: usize,
    /// States of the graph.
    pub states: usize,
    /// Turns: edges of the turn graph.
    pub turns: usize,
    /// Node-based edges that have no state left.
    pub edges_without_state: usize,
}

/// What a state can be used for at the ends of a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateRole {
    /// Leads into the core of the graph, not reached from it.
    StartOnly = 1,
    /// Reached from the core, does not lead back to it.
    EndOnly = 2,
    /// In the core.
    Both = 3,
}

impl StateRole {
    /// Whether a route can start on the state.
    pub fn can_start(self) -> bool {
        self as u8 & 1 != 0
    }

    /// Whether a route can end on the state.
    pub fn can_end(self) -> bool {
        self as u8 & 2 != 0
    }

    /// The role stored as `b`, if valid.
    pub fn from_byte(b: u8) -> Option<Self> {
        match b {
            1 => Some(Self::StartOnly),
            2 => Some(Self::EndOnly),
            3 => Some(Self::Both),
            _ => None,
        }
    }
}

/// The edge-based graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnGraph {
    graph: Graph,
    /// Node-based edge of each state.
    state_edge: Vec<u32>,
    /// Role of each state at the ends of a route.
    roles: Vec<StateRole>,
    /// States `0..base_states` stand for their edge; the others are copies
    /// used by restrictions over several edges.
    base_states: u32,
    /// Base state of each node-based edge, `NodeId::MAX` if none.
    edge_state: Vec<NodeId>,
}

/// Why a [`TurnGraph`] cannot be assembled from its parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidTurnGraph(pub &'static str);

impl TurnGraph {
    /// Assembles an edge-based graph over a node-based graph of
    /// `num_edges` edges, checking that the parts fit together.
    pub fn from_parts(
        graph: Graph,
        state_edge: Vec<u32>,
        roles: Vec<StateRole>,
        base_states: u32,
        num_edges: usize,
    ) -> Result<Self, InvalidTurnGraph> {
        if state_edge.len() != graph.num_nodes() {
            return Err(InvalidTurnGraph("one edge per state expected"));
        }
        if roles.len() != graph.num_nodes() {
            return Err(InvalidTurnGraph("one role per state expected"));
        }
        if base_states as usize > state_edge.len() {
            return Err(InvalidTurnGraph("more base states than states"));
        }
        if state_edge.iter().any(|&e| e as usize >= num_edges) {
            return Err(InvalidTurnGraph("a state refers to an unknown edge"));
        }
        let bases = &state_edge[..base_states as usize];
        if bases.windows(2).any(|w| w[0] >= w[1]) {
            return Err(InvalidTurnGraph("base states must follow edge order"));
        }
        let mut edge_state = vec![NodeId::MAX; num_edges];
        for (s, &e) in bases.iter().enumerate() {
            edge_state[e as usize] = s as NodeId;
        }
        Ok(Self {
            graph,
            state_edge,
            roles,
            base_states,
            edge_state,
        })
    }

    /// The turn graph: states and turns.
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// Node-based edge of every state.
    pub fn state_edges(&self) -> &[u32] {
        &self.state_edge
    }

    /// Role of every state at the ends of a route.
    pub fn roles(&self) -> &[StateRole] {
        &self.roles
    }

    /// Role of `state` at the ends of a route.
    pub fn role(&self, state: NodeId) -> StateRole {
        self.roles[state as usize]
    }

    /// Whether every state that can start a route reaches every state that
    /// can end one, as the import guarantees.
    pub fn ends_are_connected(&self) -> bool {
        let n = self.graph.num_nodes();
        let Some(core) = (0..n).find(|&s| self.roles[s] == StateRole::Both) else {
            return n == 0;
        };
        let from_core = reachable(&self.graph, [core as NodeId]);
        let to_core = reachable(&reversed(&self.graph), [core as NodeId]);
        (0..n).all(|s| {
            (!self.roles[s].can_end() || from_core[s]) && (!self.roles[s].can_start() || to_core[s])
        })
    }

    /// States standing for their node-based edge: `0..base_states`. The others are copies made by restrictions over several edges.
    pub fn base_states(&self) -> u32 {
        self.base_states
    }

    /// Number of edges of the node-based graph this graph is built on.
    pub fn num_road_edges(&self) -> usize {
        self.edge_state.len()
    }

    /// The state standing for node-based edge `edge`, if it was kept.
    pub fn edge_state(&self, edge: usize) -> Option<NodeId> {
        Some(self.edge_state[edge]).filter(|&s| s != NodeId::MAX)
    }

    /// Starting points at node `v` of `nodes`: the states of the edges
    /// leaving it, each with the cost of its edge.
    pub fn sources_at(&self, nodes: &Graph, v: NodeId) -> Vec<(NodeId, Cost)> {
        nodes
            .out_edge_range(v)
            .filter_map(|e| {
                let edge = nodes.edge(e);
                self.edge_state(e).map(|s| {
                    (
                        s,
                        Cost {
                            time_ms: edge.time_ms.into(),
                            distance_m: edge.distance_m.into(),
                        },
                    )
                })
            })
            .collect()
    }

    /// Node of `nodes` reached at the end of each state.
    pub fn state_heads(&self, nodes: &Graph) -> Vec<NodeId> {
        self.state_edge
            .iter()
            .map(|&e| nodes.edge(e as usize).to)
            .collect()
    }

    /// Cost from node `s` of `nodes` to every node, turns included.
    pub fn node_costs(&self, nodes: &Graph, s: NodeId) -> Vec<Option<Cost>> {
        let mut out = vec![None; nodes.num_nodes()];
        out[s as usize] = Some(Cost::ZERO);
        let costs = many_to_all(&self.graph, &self.sources_at(nodes, s));
        for (state, cost) in costs.into_iter().enumerate() {
            let Some(cost) = cost else { continue };
            let head = nodes.edge(self.state_edge[state] as usize).to as usize;
            if out[head].is_none_or(|old| cost < old) {
                out[head] = Some(cost);
            }
        }
        out
    }

    /// Fastest route from node `s` to node `t` of `nodes`: its cost and its
    /// node-based edges. `None` if `t` cannot be reached.
    pub fn route(&self, nodes: &Graph, s: NodeId, t: NodeId) -> Option<(Cost, Vec<u32>)> {
        if s == t {
            return Some((Cost::ZERO, Vec::new()));
        }
        let targets: Vec<(NodeId, Cost)> = (0..self.graph.num_nodes() as NodeId)
            .filter(|&state| nodes.edge(self.state_edge[state as usize] as usize).to == t)
            .map(|state| (state, Cost::ZERO))
            .collect();
        let path = shortest_path(&self.graph, &self.sources_at(nodes, s), &targets)?;
        let edges = path
            .nodes
            .iter()
            .map(|&state| self.state_edge[state as usize])
            .collect();
        Some((path.cost, edges))
    }
}

/// Builds the edge-based graph (all states, no component removed).
pub(crate) fn build_turn_graph(input: &TurnInput) -> Result<(TurnGraph, TurnStats), &'static str> {
    let graph = input.graph;
    let m = graph.num_edges();
    let automaton = Automaton::new(m, input.forbidden);
    let num_states = m + automaton.last_edge.len();
    let state_edge = |s: usize| -> usize {
        if s < m {
            s
        } else {
            automaton.last_edge[s - m] as usize
        }
    };

    let link = |e: usize| {
        (
            (input.edge_link[e] >> 1) as usize,
            input.edge_link[e] & 1 == 1,
        )
    };
    // Heading leaving the tail of `e` into it, and leaving its head back
    // into it; whether those pieces are in a roundabout.
    let start_end = |e: usize| {
        let (l, reversed) = link(e);
        if reversed {
            input.links[l].reversed()
        } else {
            input.links[l]
        }
    };

    let mut edges: Vec<InputEdge> = Vec::new();
    for s in 0..num_states {
        let e = state_edge(s);
        let head = graph.edge(e).to;
        let junction = input.junctions[head as usize];
        let ends_in = start_end(e);
        let arriving = (ends_in.bearing_b + 180.0).rem_euclid(360.0);
        for f in graph.out_edge_range(head) {
            let u_turn = link(f).0 == link(e).0 && link(f).1 != link(e).1;
            // U-turns only where there is no other way out.
            if u_turn && junction.exits != 1 {
                continue;
            }
            let Some(next) = automaton.next(s, f as u32) else {
                continue;
            };
            let ends_out = start_end(f);
            let angle = turn_angle(arriving, ends_out.bearing_a);
            let turn_ms = turn_duration_ms(
                angle,
                junction.roads,
                u_turn,
                ends_in.ferry != ends_out.ferry,
                ends_in.roundabout_b,
                ends_out.roundabout_a,
            );
            let target = graph.edge(f);
            edges.push(InputEdge {
                from: s as NodeId,
                to: next as NodeId,
                time_ms: target
                    .time_ms
                    .checked_add(turn_ms)
                    .ok_or("a turn exceeds u32 milliseconds")?,
                distance_m: target.distance_m,
            });
        }
    }

    let turns = Graph::from_edges(num_states, &edges).map_err(|_| "invalid turn graph")?;
    let state_edge: Vec<u32> = (0..num_states).map(|s| state_edge(s) as u32).collect();
    let stats = TurnStats {
        states_before_scc: num_states,
        copies: num_states - m,
        states: num_states,
        turns: turns.num_edges(),
        ..TurnStats::default()
    };
    let roles = vec![StateRole::Both; num_states];
    let turn_graph = TurnGraph::from_parts(turns, state_edge, roles, m as u32, m)
        .map_err(|InvalidTurnGraph(reason)| reason)?;
    Ok((turn_graph, stats))
}

/// Keeps the states a route can use between two ends: the largest strongly
/// connected component of the edge-based graph (the core; ties go to the
/// component holding the lowest state), the states leading into it, which
/// can only start routes, and those reached from it, which can only end
/// them. A state that leads into the core and is reached from it belongs to
/// it, so every state that can start a route reaches every state that can
/// end one. Base states keep their order, so they still follow edge order.
///
/// The start-only states matter at the ends of routes: a two-way street
/// leaving a junction where U-turns are not allowed can only be entered by
/// starting on it, as OSRM allows.
pub(crate) fn routable_turn_states(turns: TurnGraph, stats: &mut TurnStats) -> TurnGraph {
    let g = &turns.graph;
    let n = g.num_nodes();
    let comps = strongly_connected_components(g);
    let sizes = comps.sizes();
    let mut lowest = vec![usize::MAX; comps.count];
    for (s, &c) in comps.of_node.iter().enumerate() {
        lowest[c as usize] = lowest[c as usize].min(s);
    }
    let best = (0..comps.count).max_by_key(|&c| (sizes[c], std::cmp::Reverse(lowest[c])));
    stats.components = comps.count;
    stats.largest_component_share = best.map_or(0.0, |c| sizes[c] as f64 / n as f64);

    let core: Vec<NodeId> = (0..n as NodeId)
        .filter(|&s| Some(comps.of_node[s as usize] as usize) == best)
        .collect();
    let from_core = reachable(g, core.iter().copied());
    let to_core = reachable(&reversed(g), core.iter().copied());
    let roles: Vec<Option<StateRole>> = (0..n)
        .map(|s| match (to_core[s], from_core[s]) {
            (true, true) => Some(StateRole::Both),
            (true, false) => Some(StateRole::StartOnly),
            (false, true) => Some(StateRole::EndOnly),
            (false, false) => None,
        })
        .collect();

    let mut new_id = vec![NodeId::MAX; n];
    let mut state_edge = Vec::new();
    let mut kept_roles = Vec::new();
    let mut base_states = 0;
    for s in 0..n {
        if let Some(role) = roles[s] {
            new_id[s] = state_edge.len() as NodeId;
            state_edge.push(turns.state_edge[s]);
            kept_roles.push(role);
            if s < turns.base_states as usize {
                base_states += 1;
            }
        }
    }
    let mut edges = Vec::new();
    for s in 0..n {
        if roles[s].is_none() {
            continue;
        }
        for e in g.out_edges(s as NodeId) {
            if roles[e.to as usize].is_some() {
                edges.push(InputEdge {
                    from: new_id[s],
                    to: new_id[e.to as usize],
                    time_ms: e.time_ms,
                    distance_m: e.distance_m,
                });
            }
        }
    }
    let graph = Graph::from_edges(state_edge.len(), &edges).expect("renumbered states are valid");
    let num_edges = turns.edge_state.len();
    let count = |role| kept_roles.iter().filter(|&&r| r == role).count();
    stats.start_only = count(StateRole::StartOnly);
    stats.end_only = count(StateRole::EndOnly);
    let kept = TurnGraph::from_parts(graph, state_edge, kept_roles, base_states, num_edges)
        .expect("kept states are consistent");
    stats.states = kept.graph.num_nodes();
    stats.turns = kept.graph.num_edges();
    stats.edges_without_state = kept
        .edge_state
        .iter()
        .filter(|&&s| s == NodeId::MAX)
        .count();
    kept
}

/// The graph with every edge reversed.
pub(crate) fn reversed(g: &Graph) -> Graph {
    let mut edges = Vec::with_capacity(g.num_edges());
    for s in 0..g.num_nodes() as NodeId {
        for e in g.out_edges(s) {
            edges.push(InputEdge {
                from: e.to,
                to: s,
                time_ms: e.time_ms,
                distance_m: e.distance_m,
            });
        }
    }
    Graph::from_edges(g.num_nodes(), &edges).expect("a reversed graph is valid")
}

/// Nodes of `g` reachable from any of `from`.
fn reachable(g: &Graph, from: impl IntoIterator<Item = NodeId>) -> Vec<bool> {
    let mut seen = vec![false; g.num_nodes()];
    let mut stack: Vec<NodeId> = Vec::new();
    for s in from {
        if !seen[s as usize] {
            seen[s as usize] = true;
            stack.push(s);
        }
    }
    while let Some(s) = stack.pop() {
        for e in g.out_edges(s) {
            if !seen[e.to as usize] {
                seen[e.to as usize] = true;
                stack.push(e.to);
            }
        }
    }
    seen
}

/// Aho–Corasick automaton over the forbidden walks. State `s < m` stands
/// for the walk made of edge `s` alone; the others are longer prefixes of
/// forbidden walks.
struct Automaton {
    m: usize,
    /// Last edge of each extra state.
    last_edge: Vec<u32>,
    /// Longest proper suffix of each extra state that is a state.
    fail: Vec<u32>,
    child: HashMap<(u32, u32), u32>,
    /// `(state, edge)`: taking `edge` from `state` completes a forbidden walk.
    forbidden: HashSet<(u32, u32)>,
}

impl Automaton {
    fn new(m: usize, walks: &[Vec<u32>]) -> Self {
        let mut a = Self {
            m,
            last_edge: Vec::new(),
            fail: Vec::new(),
            child: HashMap::new(),
            forbidden: HashSet::new(),
        };
        // Extra states with their parent, in creation order.
        let mut parent: Vec<u32> = Vec::new();
        for walk in walks {
            let Some((&last, prefix)) = walk.split_last() else {
                continue;
            };
            let Some((&first, middle)) = prefix.split_first() else {
                continue;
            };
            let mut state = first;
            for &e in middle {
                state = match a.child.get(&(state, e)) {
                    Some(&s) => s,
                    None => {
                        let s = (m + a.last_edge.len()) as u32;
                        a.child.insert((state, e), s);
                        a.last_edge.push(e);
                        parent.push(state);
                        s
                    }
                };
            }
            a.forbidden.insert((state, last));
        }

        // Failure links, by increasing depth: a child is always created
        // after its parent, but depth is what matters, so sort by it.
        let depth = |s: u32, parent: &[u32]| {
            let mut d = 1;
            let mut x = s;
            while x as usize >= m {
                x = parent[x as usize - m];
                d += 1;
            }
            d
        };
        let mut order: Vec<u32> = (m as u32..(m + a.last_edge.len()) as u32).collect();
        order.sort_by_key(|&s| depth(s, &parent));
        a.fail = vec![0; a.last_edge.len()];
        for s in order {
            let i = s as usize - m;
            let p = parent[i];
            a.fail[i] = if (p as usize) < m {
                a.last_edge[i]
            } else {
                a.step(a.fail[p as usize - m], a.last_edge[i])
            };
        }
        a
    }

    /// Next state from `state` along `edge`, ignoring forbidden walks.
    fn step(&self, mut state: u32, edge: u32) -> u32 {
        loop {
            if let Some(&s) = self.child.get(&(state, edge)) {
                return s;
            }
            if (state as usize) < self.m {
                return edge;
            }
            state = self.fail[state as usize - self.m];
        }
    }

    /// Next state from `state` along `edge`, or `None` if that completes a
    /// forbidden walk.
    fn next(&self, state: usize, edge: u32) -> Option<u32> {
        let mut s = state as u32;
        loop {
            if self.forbidden.contains(&(s, edge)) {
                return None;
            }
            if (s as usize) < self.m {
                break;
            }
            s = self.fail[s as usize - self.m];
        }
        Some(self.step(state as u32, edge))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_costs_follow_osrm() {
        let ms = |angle, roads| turn_duration_ms(angle, roads, false, false, false, false);
        // Straight on through an intersection: 0.007 s, cut down to nothing.
        // A slight bend to the right stays free up to 40 degrees; one to the
        // left crosses oncoming traffic and costs a tenth.
        assert_eq!(ms(0.0, 3), 0);
        assert_eq!(ms(35.0, 3), 0);
        assert_eq!(ms(45.0, 3), 100);
        assert_eq!(ms(-10.0, 3), 100);
        // Right 90: 2.105 s. Left 90: 5.395 s, plus 1.925 s across traffic.
        assert_eq!(ms(90.0, 4), 2_100);
        assert_eq!(ms(-90.0, 4), 7_300);
        // No oncoming traffic to cross in a roundabout.
        assert_eq!(turn_duration_ms(-90.0, 4, false, false, true, false), 5_300);
        // Only intersections, U-turns and mode changes cost time; boarding
        // a ferry crosses no oncoming traffic.
        assert_eq!(ms(-90.0, 2), 0);
        assert_eq!(
            turn_duration_ms(180.0, 1, true, false, false, false),
            27_400
        );
        assert_eq!(turn_duration_ms(-90.0, 2, false, true, false, false), 5_300);
        assert_eq!(turn_duration_ms(90.0, 2, false, true, false, false), 2_100);
    }

    #[test]
    fn angles_and_bearings() {
        let o = Coord::from_degrees(45.0, 5.0);
        let north = Coord::from_degrees(45.001, 5.0);
        let east = Coord::from_degrees(45.0, 5.001);
        assert!(bearing(o, north).abs() < 1e-9);
        assert!((bearing(o, east) - 90.0).abs() < 0.01);
        assert!((bearing(north, o) - 180.0).abs() < 1e-9);
        assert_eq!(turn_angle(0.0, 90.0), 90.0);
        assert_eq!(turn_angle(0.0, 270.0), -90.0);
        assert_eq!(turn_angle(350.0, 10.0), 20.0);
        assert_eq!(turn_angle(90.0, 270.0), 180.0);
        // The heading is taken 10 m along the road: a 2 m kink to the east
        // before going north barely moves it.
        let kink = Coord::from_degrees(45.0, 5.000_025);
        let far = Coord::from_degrees(45.001, 5.000_025);
        let h = road_heading([o, kink, far], BEARING_LOOKAHEAD_M);
        assert!(h > 5.0 && h < 15.0, "{h}");
        // On a roundabout, only 2 m ahead: the kink is the direction.
        let h = road_heading([o, kink, far], ROUNDABOUT_LOOKAHEAD_M);
        assert!(h > 80.0 && h < 95.0, "{h}");
    }

    #[test]
    fn restriction_paths() {
        let from = [1, 2, 3];
        let to = [3, 4, 5];
        assert_eq!(
            restriction_path(&from, Via::Node(3), &to),
            Some(vec![2, 3, 4])
        );
        // The to way drawn the other way.
        assert_eq!(
            restriction_path(&from, Via::Node(3), &[5, 4, 3]),
            Some(vec![2, 3, 4])
        );
        // Via node in the middle of a way: not supported.
        assert_eq!(restriction_path(&from, Via::Node(2), &to), None);
        // Via ways, the second one drawn backwards.
        let via: [&[i64]; 2] = [&[3, 6, 7], &[9, 8, 7]];
        assert_eq!(
            restriction_path(&from, Via::Ways(&via), &[9, 10]),
            Some(vec![2, 3, 6, 7, 8, 9, 10])
        );
        // Via ways that do not connect.
        let broken: [&[i64]; 2] = [&[3, 6, 7], &[8, 9]];
        assert_eq!(restriction_path(&from, Via::Ways(&broken), &[9, 10]), None);
        // U-turn ban: from and to are the same way.
        assert_eq!(
            restriction_path(&from, Via::Node(3), &from),
            Some(vec![2, 3, 2])
        );
    }

    #[test]
    fn automaton_forbids_exactly_the_walks() {
        // Edges 0..6; forbidden walks [0, 1, 2] and [1, 3].
        let a = Automaton::new(6, &[vec![0, 1, 2], vec![1, 3]]);
        let after_01 = a.next(0, 1).expect("0 -> 1 is allowed");
        assert!(after_01 >= 6, "a copy of edge 1");
        assert_eq!(a.next(after_01 as usize, 2), None);
        // From the copy, [1, 3] is still forbidden, other turns go back to
        // plain states.
        assert_eq!(a.next(after_01 as usize, 3), None);
        assert_eq!(a.next(after_01 as usize, 4), Some(4));
        // Edge 1 reached otherwise: 1 -> 2 is fine.
        assert_eq!(a.next(5, 1), Some(1));
        assert_eq!(a.next(1, 2), Some(2));
        assert_eq!(a.next(1, 3), None);
    }
}
