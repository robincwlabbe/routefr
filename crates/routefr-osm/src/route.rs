//! Routes between coordinates: both ends are snapped to the road network,
//! then the cheapest route is searched on the contraction hierarchy of the
//! turn graph.
//!
//! A route starts in the middle of an edge and ends in the middle of
//! another. In the turn graph, a path from state `s` to state `t` costs the
//! part of edge `s` left after the start, the turns, and the whole of every
//! edge entered, `t` included. So the search starts from the states of the
//! start edges with the cost of their part after the start, and each end
//! state is charged *minus* the part of its edge after the end. Searches
//! need non-negative costs: every end state is charged `offset` more, and
//! `offset` is subtracted from the cost found.
//!
//! When a route starts and ends on the same edge, the end after the start,
//! the search finds the direct route: it meets at that state (even if that
//! state cannot end routes in general, see [`crate::turns::StateRole`]).
//! When the end is before the start, the route has to come back to the
//! edge: that end is replaced by the states leading into its state, charged
//! the turn into it and its part before the end.
//!
//! A point snapped within [`NODE_SNAP_M`] of a node (an intersection or a
//! dead end) is moved onto it: the route then starts on every edge leaving
//! the node, or ends on every edge reaching it, without a turn there.
//!
//! [`Router::matrix`] gives the costs between many sources and targets,
//! each set up as here, with the bucket algorithm of
//! [`routefr_core::matrix`]: the same costs as routes searched one by one.
//!
//! [`Router::reach`] gives everything reachable from a point within a time
//! limit, with a Dijkstra on the turn graph stopped at the limit
//! ([`routefr_core::isochrone`]): for each edge reached, the part of it
//! reached and the time at its start. [`Router::time_at`] reads the time
//! to any point from it: the time of the route [`Router::route_between`]
//! finds, when within the limit.

use std::sync::Arc;

use routefr_core::{
    BoundedSearch, ChQuery, Cost, CostMatrix, Graph, IdMap, NodeId, Path, Phast, many_to_many,
};

use crate::coord::Coord;
use crate::road_graph::{LinkPosition, RoadGraph};
use crate::snap::Snapped;
use crate::turns::reversed;

/// Points snapped this close to a node, in meters, are moved onto it.
pub const NODE_SNAP_M: f64 = 1.0;

/// Edges a route can take at a snapped point, each with the point's
/// position on the edge's link.
type Anchors = Vec<(usize, LinkPosition)>;

/// Where a route can end, for one start: the states, their cost (offset
/// included) and the state the route ends on if not this one.
#[derive(Debug, Clone)]
struct Ends {
    targets: Vec<(NodeId, Cost, Option<NodeId>)>,
    offset: Cost,
}

/// A route between two points of the road network.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    /// Travel time and distance, from the source to the target.
    pub cost: Cost,
    /// Where the route starts, on the road.
    pub source: Snapped,
    /// Where the route ends, on the road.
    pub target: Snapped,
    /// Node-based edges followed, from the one the route starts on to the
    /// one it ends on (one edge if the route stays on it).
    pub edges: Vec<u32>,
    /// Shape, from the start to the end, both on the road.
    pub geometry: Vec<Coord>,
}

/// Part of an edge reached from a point: from position `from` of the edge's
/// link (its tail, or the point itself) to its head, reached at `time_ms`
/// at `from`. A position further along the edge is reached at `time_ms`
/// plus the time from `from` to it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReachedEdge {
    /// The node-based edge.
    pub edge: u32,
    /// Where on its link the reached part starts.
    pub from: LinkPosition,
    /// Time to reach `from`, in milliseconds.
    pub time_ms: u64,
}

/// How [`Router::reach_with`] finds the states within the limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReachSearch {
    /// Dijkstra on the turn graph, stopped at the limit: its work grows
    /// with the area reached.
    Dijkstra,
    /// PHAST on the contraction hierarchy: the same work for every source
    /// and limit, a sweep of the whole graph.
    Phast,
}

/// Everything reachable from a point within a time limit: see
/// [`Router::reach`].
#[derive(Debug, Clone, PartialEq)]
pub struct Reach {
    /// Where the search started, on the road.
    pub source: Snapped,
    /// The time limit, in milliseconds.
    pub limit_ms: u64,
    /// Parts of edges reached, sorted by edge, then by `from` along the
    /// edge: at most one from the edge's tail, the cheapest, and one from
    /// the point itself on the edges it starts on. Each has `time_ms` at
    /// most the limit, but its part may go beyond the limit: positions
    /// whose time exceeds it are not reached.
    pub edges: Vec<ReachedEdge>,
    /// States of the turn graph the search settled.
    pub states: usize,
}

impl Reach {
    /// Parts reached of edge `edge`.
    pub fn on_edge(&self, edge: usize) -> &[ReachedEdge] {
        let from = self.edges.partition_point(|r| (r.edge as usize) < edge);
        let to = self.edges.partition_point(|r| (r.edge as usize) <= edge);
        &self.edges[from..to]
    }
}

/// The search for a route between two snapped points, on the turn graph.
#[derive(Debug, Clone, PartialEq)]
pub struct Search {
    /// States the route can start on, with the cost of their edge after the
    /// start.
    pub sources: Vec<(NodeId, Cost)>,
    /// States the route can end on (or come from, see the module docs),
    /// with their cost, `offset` included.
    pub targets: Vec<(NodeId, Cost)>,
    /// Added to the cost of every target, to subtract from costs found.
    pub offset: Cost,
    /// For each target standing for the states it leads into, that state.
    then: Vec<Option<NodeId>>,
    source: Snapped,
    target: Snapped,
    /// Edges leaving the start, edges reaching the end.
    starts: Anchors,
    ends: Anchors,
    /// Both points are the same (on the same node, or at the same position
    /// of a link): the route is empty, and the search has no source.
    same_point: bool,
}

impl Search {
    /// Whether both points are the same: the route is empty.
    pub fn same_point(&self) -> bool {
        self.same_point
    }

    /// The route's cost, from the cost of a path found with
    /// [`Self::sources`] and [`Self::targets`].
    pub fn route_cost(&self, found: Cost) -> Cost {
        Cost {
            time_ms: found.time_ms - self.offset.time_ms,
            distance_m: found.distance_m - self.offset.distance_m,
        }
    }
}

/// What a [`Router`] reads but never changes, built once per graph and
/// shared by every router on it ([`Router::with_index`]).
pub struct RouterIndex {
    /// The turn graph reversed: the states leading into each state.
    before: Graph,
    /// States that are copies of their edge's state (restrictions), by
    /// edge.
    copies: Vec<(u32, NodeId)>,
    /// Edges reaching each node: `edges_in[first_in[v]..first_in[v + 1]]`.
    first_in: Vec<u32>,
    edges_in: Vec<u32>,
}

impl RouterIndex {
    /// The index of `graph`; it serves routers on that graph only.
    pub fn new(graph: &RoadGraph) -> Self {
        let turns = graph.turns();
        let mut copies: Vec<(u32, NodeId)> = (turns.base_states()
            ..turns.graph().num_nodes() as NodeId)
            .map(|s| (turns.state_edges()[s as usize], s))
            .collect();
        copies.sort_unstable();
        let nodes = graph.graph();
        let mut first_in = vec![0u32; nodes.num_nodes() + 1];
        for &head in nodes.heads() {
            first_in[head as usize + 1] += 1;
        }
        for v in 0..nodes.num_nodes() {
            first_in[v + 1] += first_in[v];
        }
        let mut next = first_in.clone();
        let mut edges_in = vec![0; nodes.num_edges()];
        for (e, &head) in nodes.heads().iter().enumerate() {
            edges_in[next[head as usize] as usize] = e as u32;
            next[head as usize] += 1;
        }
        Self {
            before: reversed(turns.graph()),
            copies,
            first_in,
            edges_in,
        }
    }
}

/// Snapping and routing on a [`RoadGraph`]. Keeps its search space between
/// queries: one router per thread, sharing a [`RouterIndex`].
pub struct Router<'g> {
    graph: &'g RoadGraph,
    index: Arc<RouterIndex>,
    query: ChQuery<'g>,
    /// PHAST on the hierarchy, made on first use.
    phast: Option<Phast<'g>>,
}

impl<'g> Router<'g> {
    /// A router on `graph`, with its own index.
    pub fn new(graph: &'g RoadGraph) -> Self {
        Self::with_index(graph, Arc::new(RouterIndex::new(graph)))
    }

    /// A router on `graph` sharing `index`, which must be the index of
    /// `graph` ([`RouterIndex::new`]).
    pub fn with_index(graph: &'g RoadGraph, index: Arc<RouterIndex>) -> Self {
        Self {
            graph,
            index,
            query: ChQuery::new(graph.ch()),
            phast: None,
        }
    }

    /// Another router on the same graph and index, with a search space of
    /// its own.
    pub fn fork(&self) -> Self {
        Self::with_index(self.graph, Arc::clone(&self.index))
    }

    /// The index this router shares.
    pub fn index(&self) -> &Arc<RouterIndex> {
        &self.index
    }

    /// The graph routed on.
    pub fn graph(&self) -> &'g RoadGraph {
        self.graph
    }

    /// States of edge `edge`: its base state and its copies.
    fn edge_states(&self, edge: usize) -> impl Iterator<Item = NodeId> + '_ {
        let from = self
            .index
            .copies
            .partition_point(|&(e, _)| (e as usize) < edge);
        let to = self
            .index
            .copies
            .partition_point(|&(e, _)| (e as usize) <= edge);
        let turns = self.graph.turns();
        turns
            .edge_state(edge)
            .into_iter()
            .chain(self.index.copies[from..to].iter().map(|&(_, s)| s))
    }

    /// State a route can start on at edge `edge`.
    fn start_state(&self, edge: usize) -> Option<NodeId> {
        let turns = self.graph.turns();
        turns
            .edge_state(edge)
            .filter(|&s| turns.role(s).can_start())
    }

    /// States a route can end on at edge `edge`.
    fn end_states(&self, edge: usize) -> impl Iterator<Item = NodeId> + '_ {
        let turns = self.graph.turns();
        self.edge_states(edge)
            .filter(move |&s| turns.role(s).can_end())
    }

    /// The point closest to `c` where a route can start.
    pub fn snap_source(&self, c: Coord) -> Option<Snapped> {
        self.graph
            .snap_index()
            .nearest(self.graph, c)
            .map(|s| self.onto_node(c, s))
            .find(|s| {
                self.anchors(s, true)
                    .iter()
                    .any(|&(e, _)| self.start_state(e).is_some())
            })
    }

    /// The point closest to `c` where a route can end.
    pub fn snap_target(&self, c: Coord) -> Option<Snapped> {
        self.graph
            .snap_index()
            .nearest(self.graph, c)
            .map(|s| self.onto_node(c, s))
            .find(|s| {
                self.anchors(s, false)
                    .iter()
                    .any(|&(e, _)| self.end_states(e).next().is_some())
            })
    }

    /// `s`, snapped from `c`, moved onto the node at an end of its link if
    /// it is within [`NODE_SNAP_M`] of it.
    fn onto_node(&self, c: Coord, s: Snapped) -> Snapped {
        let g = self.graph;
        let last = g.link_points(s.link).0.len() as u32;
        let (a, b) = g.link_nodes(s.link);
        let ends = [
            (
                a,
                s.position.segment == 0,
                LinkPosition {
                    segment: 0,
                    fraction: 0.0,
                },
            ),
            (
                b,
                s.position.segment == last,
                LinkPosition {
                    segment: last,
                    fraction: 1.0,
                },
            ),
        ];
        ends.into_iter()
            .filter(|&(_, on_end_segment, _)| on_end_segment)
            .map(|(v, _, position)| (g.coord(v), position))
            .map(|(node, position)| (s.coord.distance_m(node), node, position))
            .filter(|&(d, _, _)| d <= NODE_SNAP_M)
            .min_by(|x, y| x.0.total_cmp(&y.0))
            .map_or(s, |(_, node, position)| Snapped {
                link: s.link,
                position,
                coord: node,
                distance_m: c.distance_m(node),
            })
    }

    /// The node a snapped point is on, if it is at an end of its link.
    fn node_of(&self, s: &Snapped) -> Option<NodeId> {
        let last = self.graph.link_points(s.link).0.len() as u32;
        let (a, b) = self.graph.link_nodes(s.link);
        let p = s.position;
        if p.segment == 0 && p.fraction == 0.0 {
            Some(a)
        } else if p.segment == last && p.fraction == 1.0 {
            Some(b)
        } else {
            None
        }
    }

    /// Edges a route can start on at `s` (`start`), or end on.
    fn anchors(&self, s: &Snapped, start: bool) -> Anchors {
        let g = self.graph;
        let Some(v) = self.node_of(s) else {
            return g
                .link_edges(s.link)
                .into_iter()
                .flatten()
                .map(|e| (e, s.position))
                .collect();
        };
        let edges: Vec<usize> = if start {
            g.graph().out_edge_range(v).collect()
        } else {
            let index = &self.index;
            let range =
                index.first_in[v as usize] as usize..index.first_in[v as usize + 1] as usize;
            index.edges_in[range].iter().map(|&e| e as usize).collect()
        };
        edges
            .into_iter()
            .map(|e| (e, edge_end(g, e, !start)))
            .collect()
    }

    /// Fastest route from `from` to `to`, both snapped to the road network.
    /// `None` if they cannot be snapped or the route does not exist.
    pub fn route(&mut self, from: Coord, to: Coord) -> Option<Route> {
        let source = self.snap_source(from)?;
        let target = self.snap_target(to)?;
        self.route_between(source, target)
    }

    /// Cost of the route of `search`, without the route.
    pub fn shortest_path_cost(&mut self, search: &Search) -> Option<Cost> {
        if search.same_point {
            return Some(Cost::ZERO);
        }
        self.query
            .cost(&search.sources, &search.targets)
            .map(|c| search.route_cost(c))
    }

    /// Fastest route between two snapped points.
    pub fn route_between(&mut self, source: Snapped, target: Snapped) -> Option<Route> {
        let search = self.search(source, target);
        if search.same_point {
            return Some(Route {
                cost: Cost::ZERO,
                source,
                target,
                edges: Vec::new(),
                geometry: vec![source.coord],
            });
        }
        let path = self.query.shortest_path(&search.sources, &search.targets)?;
        Some(self.finish(&search, path))
    }

    /// The search for a route between two snapped points.
    pub fn search(&self, source: Snapped, target: Snapped) -> Search {
        let starts = self.anchors(&source, true);
        let finishes = self.anchors(&target, false);
        let same_point = self.same_point(&source, &target);
        let mut sources = self.start_costs(&starts);
        let mut ends = self.end_costs(&finishes, &starts);
        if same_point {
            sources.clear();
            ends.targets.clear();
        }
        Search {
            sources,
            then: ends.targets.iter().map(|&(_, _, then)| then).collect(),
            targets: ends.targets.iter().map(|&(t, cost, _)| (t, cost)).collect(),
            offset: ends.offset,
            source,
            target,
            starts,
            ends: finishes,
            same_point,
        }
    }

    /// Whether `source` and `target` are the same point (on the same node,
    /// or at the same position of a link): the route between them is empty.
    fn same_point(&self, source: &Snapped, target: &Snapped) -> bool {
        let node = self.node_of(source);
        (node.is_some() && node == self.node_of(target))
            || (source.link == target.link && source.position == target.position)
    }

    /// States a route can start on at `starts`, with the cost of their edge
    /// after the start; one entry per state.
    fn start_costs(&self, starts: &Anchors) -> Vec<(NodeId, Cost)> {
        let g = self.graph;
        let mut sources: Vec<(NodeId, Cost)> = starts
            .iter()
            .filter_map(|&(edge, position)| {
                self.start_state(edge)
                    .map(|s| (s, g.split_edge(edge, position).1))
            })
            .collect();
        sources.sort_unstable();
        sources.dedup_by_key(|&mut (s, _)| s);
        sources
    }

    /// Where a route can end at `finishes`, for a route starting at
    /// `starts` (which matters only when they share an edge).
    fn end_costs(&self, finishes: &Anchors, starts: &Anchors) -> Ends {
        let g = self.graph;
        // Ends: (state, cost to add to the path found before the offset,
        // and the state the route ends on, if not this one) as
        // (state, positive part, negative part, then).
        let mut ends: Vec<(NodeId, Cost, Cost, Option<NodeId>)> = Vec::new();
        for &(edge, position) in finishes {
            let after = g.split_edge(edge, position).1;
            // The state the route can start on at this edge, and where.
            let start_here = starts
                .iter()
                .find(|&&(e, _)| e == edge)
                .and_then(|&(e, start)| self.start_state(e).map(|s| (s, start)));
            for t in self.edge_states(edge) {
                let starts_here = start_here.filter(|&(s, _)| s == t);
                let behind =
                    starts_here.is_some_and(|(_, start)| is_before(g, edge, position, start));
                if !behind {
                    // A state that cannot end routes still ends the direct
                    // route from a start before the end on its edge.
                    if starts_here.is_some() || g.turns().role(t).can_end() {
                        ends.push((t, Cost::ZERO, after, None));
                    }
                    continue;
                }
                for arc in self.index.before.out_edges(t) {
                    let into = Cost {
                        time_ms: arc.time_ms.into(),
                        distance_m: arc.distance_m.into(),
                    };
                    ends.push((arc.to, into, after, Some(t)));
                }
            }
        }
        let offset = ends.iter().fold(Cost::ZERO, |acc, &(_, _, minus, _)| Cost {
            time_ms: acc.time_ms.max(minus.time_ms),
            distance_m: acc.distance_m.max(minus.distance_m),
        });
        let mut targets: Vec<(NodeId, Cost, Option<NodeId>)> = ends
            .into_iter()
            .map(|(t, plus, minus, then)| {
                let cost = Cost {
                    time_ms: plus.time_ms + offset.time_ms - minus.time_ms,
                    distance_m: plus.distance_m + offset.distance_m - minus.distance_m,
                };
                (t, cost, then)
            })
            .collect();
        // One entry per state, the cheapest.
        targets.sort_unstable_by_key(|&(t, cost, _)| (t, cost));
        targets.dedup_by_key(|&mut (t, _, _)| t);
        Ends { targets, offset }
    }

    /// Everything reachable from `source` within `limit_ms` milliseconds.
    ///
    /// A Dijkstra on the turn graph from the states the point can start
    /// on gives the cost of each state up to the limit: the time to the end
    /// of its edge. Each state reached leads, through its turns, to the
    /// start of the next edges: those entered within the limit are reached
    /// from their tail, if a route can end on them (or come back to the
    /// point's own edge). The edges the point is on are also reached from
    /// the point itself.
    pub fn reach(&mut self, source: Snapped, limit_ms: u64) -> Reach {
        self.reach_with(source, limit_ms, ReachSearch::Dijkstra)
    }

    /// [`Self::reach`], finding the states within the limit with `search`:
    /// the result is the same.
    pub fn reach_with(&mut self, source: Snapped, limit_ms: u64, search: ReachSearch) -> Reach {
        let g = self.graph;
        let turns = g.turns();
        let starts = self.anchors(&source, true);
        let sources = self.start_costs(&starts);
        let from_start: Vec<ReachedEdge> = starts
            .iter()
            .filter(|&&(edge, _)| self.start_state(edge).is_some())
            .map(|&(edge, position)| ReachedEdge {
                edge: edge as u32,
                from: position,
                time_ms: 0,
            })
            .collect();
        // The earliest entry into each edge through a turn. Made for each
        // call, like the bounded search below: they start small, and a long
        // isochrone gives its memory back when it ends.
        let mut entries: IdMap<u64> = IdMap::new();
        let mut entered: Vec<u32> = Vec::new();
        let phast = &mut self.phast;
        let state_edges = turns.state_edges();
        let mut enter = |state: NodeId, cost: Cost| {
            for arc in turns.graph().out_edges(state) {
                let next = arc.to;
                if !turns.role(next).can_end() && !sources.iter().any(|&(s, _)| s == next) {
                    continue;
                }
                let edge = state_edges[next as usize];
                // The arc costs the turn and the whole of the next edge.
                let whole = g.graph().edge(edge as usize).time_ms;
                let entry = cost.time_ms + u64::from(arc.time_ms - whole);
                if entry > limit_ms {
                    continue;
                }
                let slot = entries.get_or_insert(edge, u64::MAX);
                if entry < *slot {
                    if *slot == u64::MAX {
                        entered.push(edge);
                    }
                    *slot = entry;
                }
            }
        };
        let states = match search {
            ReachSearch::Dijkstra => {
                let mut bounded = BoundedSearch::new(turns.graph());
                let within = bounded.run(&sources, limit_ms);
                for &(state, cost) in within {
                    enter(state, cost);
                }
                within.len()
            }
            ReachSearch::Phast => {
                let phast = phast.get_or_insert_with(|| Phast::new(g.ch()));
                phast.run(&sources);
                let mut count = 0;
                for (state, cost) in phast.within(limit_ms) {
                    enter(state, cost);
                    count += 1;
                }
                count
            }
        };
        entered.sort_unstable();
        let mut edges: Vec<ReachedEdge> = Vec::with_capacity(entered.len() + from_start.len());
        for &edge in entered.iter() {
            edges.push(ReachedEdge {
                edge,
                from: edge_end(g, edge as usize, false),
                time_ms: entries.get(edge).expect("entered edges have an entry"),
            });
        }
        // The parts from the point itself go after the part of their edge
        // from its tail, or replace it if the point is at the tail.
        for r in from_start {
            let at = edges.partition_point(|e| e.edge < r.edge);
            match edges.get_mut(at) {
                Some(e) if e.edge == r.edge && e.from == r.from => e.time_ms = 0,
                Some(e) if e.edge == r.edge => edges.insert(at + 1, r),
                _ => edges.insert(at, r),
            }
        }
        Reach {
            source,
            limit_ms,
            states,
            edges,
        }
    }

    /// Time to `target` from the point of `reach`, if within its limit:
    /// the time of the route [`Self::route_between`] finds.
    pub fn time_at(&self, reach: &Reach, target: &Snapped) -> Option<u64> {
        if self.same_point(&reach.source, target) {
            return Some(0);
        }
        let g = self.graph;
        self.anchors(target, false)
            .into_iter()
            .flat_map(|(edge, position)| {
                reach
                    .on_edge(edge)
                    .iter()
                    .filter(move |r| !is_before(g, edge, position, r.from))
                    .map(move |r| r.time_ms + time_between(g, edge, r.from, position))
            })
            .min()
            .filter(|&t| t <= reach.limit_ms)
    }

    /// Costs from every source to every target, as [`Self::route_between`]
    /// gives them, with `threads` threads.
    ///
    /// The bucket algorithm ([`routefr_core::matrix`]) computes every cell
    /// with the starts of each source and the ends of each target. Pairs
    /// whose route the search sets up differently (both points on the same
    /// edge, or the same point) are then searched one by one.
    pub fn matrix(
        &mut self,
        sources: &[Snapped],
        targets: &[Snapped],
        threads: usize,
    ) -> CostMatrix {
        let starts: Vec<Anchors> = sources.iter().map(|s| self.anchors(s, true)).collect();
        let finishes: Vec<Anchors> = targets.iter().map(|t| self.anchors(t, false)).collect();
        let source_costs: Vec<Vec<(NodeId, Cost)>> =
            starts.iter().map(|a| self.start_costs(a)).collect();
        let ends: Vec<Ends> = finishes
            .iter()
            .map(|f| self.end_costs(f, &Vec::new()))
            .collect();
        let target_costs: Vec<Vec<(NodeId, Cost)>> = ends
            .iter()
            .map(|e| e.targets.iter().map(|&(t, cost, _)| (t, cost)).collect())
            .collect();
        let mut matrix = many_to_many(self.graph.ch(), &source_costs, &target_costs, threads);
        // A path costs less than the offset only if it starts and ends on
        // the same state, without its whole edge: the two points share that
        // edge, and the pair is searched again below.
        let offsets: Vec<Cost> = ends.iter().map(|e| e.offset).collect();
        matrix.subtract_columns(&offsets);

        // Sources by edge they can start on.
        let mut by_edge: Vec<(usize, usize)> = starts
            .iter()
            .enumerate()
            .flat_map(|(i, a)| a.iter().map(move |&(edge, _)| (edge, i)))
            .collect();
        by_edge.sort_unstable();
        by_edge.dedup();
        let mut special: Vec<(usize, usize)> = Vec::new();
        for (j, f) in finishes.iter().enumerate() {
            for &(edge, _) in f {
                let from = by_edge.partition_point(|&(e, _)| e < edge);
                let to = by_edge.partition_point(|&(e, _)| e <= edge);
                special.extend(by_edge[from..to].iter().map(|&(_, i)| (i, j)));
            }
        }
        // Sources by node they are on.
        let mut by_node: Vec<(NodeId, usize)> = sources
            .iter()
            .enumerate()
            .filter_map(|(i, s)| self.node_of(s).map(|v| (v, i)))
            .collect();
        by_node.sort_unstable();
        for (j, t) in targets.iter().enumerate() {
            if let Some(v) = self.node_of(t) {
                let from = by_node.partition_point(|&(w, _)| w < v);
                let to = by_node.partition_point(|&(w, _)| w <= v);
                special.extend(by_node[from..to].iter().map(|&(_, i)| (i, j)));
            }
        }
        special.sort_unstable();
        special.dedup();
        for (i, j) in special {
            let search = self.search(sources[i], targets[j]);
            matrix.set(i, j, self.shortest_path_cost(&search));
        }
        matrix
    }
    /// The route of `search` following `path`, a path from one of its
    /// sources to one of its targets on the turn graph.
    pub fn finish(&self, search: &Search, path: Path) -> Route {
        let turns = self.graph.turns();
        let last = *path.nodes.last().expect("paths have a node");
        let i = search
            .targets
            .binary_search_by_key(&last, |&(t, _)| t)
            .expect("paths end on a target");
        let mut states = path.nodes;
        states.extend(search.then[i]);
        let edges: Vec<u32> = states
            .iter()
            .map(|&s| turns.state_edges()[s as usize])
            .collect();

        let mut geometry = Vec::new();
        let at = |anchors: &Anchors, e: usize| {
            anchors
                .iter()
                .find(|&&(edge, _)| edge == e)
                .map(|&(_, position)| position)
                .expect("routes start and end on anchors")
        };
        let m = edges.len();
        for (i, &e) in edges.iter().enumerate() {
            let e = e as usize;
            let from = (i == 0).then(|| (at(&search.starts, e), search.source.coord));
            let to = (i + 1 == m).then(|| (at(&search.ends, e), search.target.coord));
            for c in self.edge_part(e, from, to) {
                if geometry.last() != Some(&c) {
                    geometry.push(c);
                }
            }
        }
        Route {
            cost: search.route_cost(path.cost),
            source: search.source,
            target: search.target,
            edges,
            geometry,
        }
    }

    /// Shape of edge `edge` from `from` (its tail if `None`) to `to` (its
    /// head if `None`), positions on its link with their coordinates.
    fn edge_part(
        &self,
        edge: usize,
        from: Option<(LinkPosition, Coord)>,
        to: Option<(LinkPosition, Coord)>,
    ) -> Vec<Coord> {
        let g = self.graph;
        let (link, reversed) = g.edge_link(edge);
        let last = g.link_points(link).0.len() as u32 + 1;
        // Positions along the link, `a` at 0 and `b` at `last`.
        let (tail, head) = if reversed {
            (f64::from(last), 0.0)
        } else {
            (0.0, f64::from(last))
        };
        let u_from = from.map_or(tail, |(p, _)| along(p));
        let u_to = to.map_or(head, |(p, _)| along(p));
        let mut out = Vec::new();
        out.push(from.map_or_else(
            || g.link_point(link, if reversed { last } else { 0 }),
            |(_, c)| c,
        ));
        let between = |k: u32| {
            let u = f64::from(k);
            if reversed {
                u < u_from && u > u_to
            } else {
                u > u_from && u < u_to
            }
        };
        let mut points: Vec<u32> = (0..=last).filter(|&k| between(k)).collect();
        if reversed {
            points.reverse();
        }
        out.extend(points.into_iter().map(|k| g.link_point(link, k)));
        out.push(to.map_or_else(
            || g.link_point(link, if reversed { 0 } else { last }),
            |(_, c)| c,
        ));
        out
    }
}

/// Time along `edge` from position `p` to position `q`, `q` not before `p`.
pub(crate) fn time_between(g: &RoadGraph, edge: usize, p: LinkPosition, q: LinkPosition) -> u64 {
    g.split_edge(edge, q).0.time_ms - g.split_edge(edge, p).0.time_ms
}

/// Position of the tail of `edge` on its link, or of its head.
fn edge_end(g: &RoadGraph, edge: usize, head: bool) -> LinkPosition {
    let (link, reversed) = g.edge_link(edge);
    if head != reversed {
        LinkPosition {
            segment: g.link_points(link).0.len() as u32,
            fraction: 1.0,
        }
    } else {
        LinkPosition {
            segment: 0,
            fraction: 0.0,
        }
    }
}

/// Whether position `p` comes before position `q` when travelling along
/// edge `edge`.
fn is_before(g: &RoadGraph, edge: usize, p: LinkPosition, q: LinkPosition) -> bool {
    let (_, reversed) = g.edge_link(edge);
    let (p, q) = (along(p), along(q));
    if reversed { p > q } else { p < q }
}

/// Position along a link: `a` at 0, its point `k` at `k`.
fn along(p: LinkPosition) -> f64 {
    f64::from(p.segment) + p.fraction
}
