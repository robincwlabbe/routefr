//! Contraction hierarchies (CH).
//!
//! Preprocessing ranks the nodes and contracts them one by one, lowest rank
//! first: contracting a node removes it and adds a *shortcut* `u -> w` for
//! every pair of remaining neighbors whose shortest path ran through it
//! (unless a *witness*, a path at most as cheap avoiding it, is found). A
//! query then searches only upward in rank, forward from the sources and
//! backward from the targets, and meets at the top.
//!
//! Costs follow the order of [`Cost`] (time, then distance). They are packed
//! in a `u64`, time in the high 32 bits and distance in the low 32 bits, so
//! that sums and comparisons follow that order exactly as long as the
//! distance of a path stays below 2^32 m (4.29 million km).
//!
//! Nodes are numbered again by *position*: the highest rank first. Every
//! edge is stored once, at its lower-ranked end: in the *up* list of its
//! tail if the head ranks higher, in the *down* list of its head otherwise.
//! The lists hold the edges themselves, node after node, so a search reads
//! the edges of a node in one go, and the nodes most searches go through,
//! near the top, are next to each other in memory. A shortcut records the
//! node it goes over; its two halves are in the lists of that node, so
//! paths unpack to original edges.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::dijkstra::{Cost, Path};
use crate::graph::{Graph, Meters, Millis, NodeId};
use crate::id_map::IdMap;

/// Marks the absence of an edge or a node.
const NONE: u32 = u32::MAX;
/// Witness searches stop after settling this many nodes; a search cut short
/// only adds a shortcut that was not needed.
const WITNESS_SETTLE_LIMIT: usize = 500;
/// The same when estimating the priority of a node.
const SIMULATION_SETTLE_LIMIT: usize = 100;

/// A packed cost: time in the high 32 bits, distance in the low 32 bits.
pub(crate) type Weight = u64;
pub(crate) const INFINITY: Weight = Weight::MAX;

fn pack(time_ms: Millis, distance_m: Meters) -> Weight {
    (u64::from(time_ms) << 32) | u64::from(distance_m)
}

pub(crate) fn pack_cost(c: Cost) -> Weight {
    let time = u32::try_from(c.time_ms).expect("a CH cost fits in u32 milliseconds");
    let distance = u32::try_from(c.distance_m).expect("a CH cost fits in u32 meters");
    pack(time, distance)
}

pub(crate) fn unpack(w: Weight) -> Cost {
    Cost {
        time_ms: w >> 32,
        distance_m: w & 0xFFFF_FFFF,
    }
}

/// An edge being built: an original edge or a shortcut.
#[derive(Debug, Clone, Copy)]
struct BuiltEdge {
    from: NodeId,
    to: NodeId,
    time_ms: Millis,
    distance_m: Meters,
    /// The node a shortcut goes over; [`NONE`] for an original edge.
    middle: NodeId,
}

impl BuiltEdge {
    fn weight(&self) -> Weight {
        pack(self.time_ms, self.distance_m)
    }
}

/// An edge of the hierarchy, as stored at its lower-ranked end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HalfEdge {
    /// Position of the higher-ranked end.
    pub node: u32,
    /// Travel time, in milliseconds.
    pub time_ms: Millis,
    /// Length, in meters.
    pub distance_m: Meters,
    /// For a shortcut, the position of the node it goes over: its halves
    /// are in the lists of that node. `u32::MAX` for an original edge.
    pub middle: u32,
}

impl HalfEdge {
    /// Whether the edge is a shortcut rather than an original edge.
    pub fn is_shortcut(&self) -> bool {
        self.middle != NONE
    }

    pub(crate) fn weight(&self) -> Weight {
        pack(self.time_ms, self.distance_m)
    }
}

/// The edges of every node in one direction, at their lower-ranked end:
/// those of position `p` are `edges[first[p]..first[p + 1]]`, by increasing
/// position of their other end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeLists {
    /// Where the edges of each position start; one more than positions.
    pub first: Vec<u32>,
    /// The edges.
    pub edges: Vec<HalfEdge>,
}

impl EdgeLists {
    /// Edges stored at position `p`.
    pub(crate) fn of(&self, p: u32) -> &[HalfEdge] {
        &self.edges[self.first[p as usize] as usize..self.first[p as usize + 1] as usize]
    }

    /// The edge between position `p`, its lower-ranked end, and `node`.
    fn find(&self, p: u32, node: u32) -> Option<&HalfEdge> {
        self.of(p).iter().find(|e| e.node == node)
    }

    /// The edges `built` that `place` puts in these lists, by position of
    /// their lower-ranked end, then of the other; of parallel edges, only
    /// the cheapest: the others are on no shortest path.
    fn group(
        n: usize,
        built: &[BuiltEdge],
        place: impl Fn(&BuiltEdge) -> Option<(u32, HalfEdge)>,
    ) -> Self {
        let mut first = vec![0u32; n + 1];
        for (p, _) in built.iter().filter_map(&place) {
            first[p as usize + 1] += 1;
        }
        for p in 0..n {
            first[p + 1] += first[p];
        }
        let mut next = first.clone();
        let mut edges = vec![HalfEdge::default(); first[n] as usize];
        for (p, e) in built.iter().filter_map(&place) {
            edges[next[p as usize] as usize] = e;
            next[p as usize] += 1;
        }
        drop(next);
        let mut kept = 0;
        for p in 0..n {
            let range = first[p] as usize..first[p + 1] as usize;
            first[p] = kept as u32;
            edges[range.clone()].sort_unstable_by_key(|e| (e.node, e.weight(), e.middle));
            let start = kept;
            for i in range {
                if kept == start || edges[kept - 1].node != edges[i].node {
                    edges[kept] = edges[i];
                    kept += 1;
                }
            }
        }
        first[n] = kept as u32;
        edges.truncate(kept);
        edges.shrink_to_fit();
        Self { first, edges }
    }
}

/// Why a hierarchy cannot be built or assembled from its parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChError {
    /// A shortcut would cost more than `u32` milliseconds or meters.
    Overflow,
    /// The parts given to [`ContractionHierarchy::from_parts`] do not fit.
    Invalid(&'static str),
}

impl fmt::Display for ChError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Overflow => write!(f, "a shortcut exceeds u32 milliseconds or meters"),
            Self::Invalid(reason) => write!(f, "invalid contraction hierarchy: {reason}"),
        }
    }
}

impl std::error::Error for ChError {}

/// A contraction hierarchy over a graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractionHierarchy {
    /// Node at each position: the last contracted first.
    node: Vec<NodeId>,
    /// Position of each node.
    position: Vec<u32>,
    /// Edges leaving each position toward higher ranks (lower positions).
    up: EdgeLists,
    /// Edges entering each position from higher ranks.
    down: EdgeLists,
}

impl ContractionHierarchy {
    /// Contracts `graph` on every available core. Self-loops are dropped
    /// and, between two nodes, only the cheapest edge is kept: neither
    /// changes shortest paths.
    pub fn build(graph: &Graph) -> Result<Self, ChError> {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        Self::build_with_threads(graph, threads)
    }

    /// [`Self::build`] on `threads` threads; the result is the same for any
    /// number.
    pub fn build_with_threads(graph: &Graph, threads: usize) -> Result<Self, ChError> {
        Builder::new(graph).run(threads)
    }

    /// Lays out the edges found by a contraction that ranked the nodes
    /// `rank` (0 contracted first).
    fn lay_out(rank: &[u32], built: Vec<BuiltEdge>) -> Result<Self, ChError> {
        let n = rank.len();
        let position: Vec<u32> = rank.iter().map(|&r| n as u32 - 1 - r).collect();
        let mut node = vec![0; n];
        for (v, &p) in position.iter().enumerate() {
            node[p as usize] = v as NodeId;
        }
        let at = |v: NodeId| position[v as usize];
        let half = |e: &BuiltEdge, node: u32| HalfEdge {
            node,
            time_ms: e.time_ms,
            distance_m: e.distance_m,
            middle: if e.middle == NONE { NONE } else { at(e.middle) },
        };
        let lists = |upward: bool| {
            EdgeLists::group(n, &built, |e| {
                let (from, to) = (at(e.from), at(e.to));
                match upward {
                    true => (to < from).then(|| (from, half(e, to))),
                    false => (from < to).then(|| (to, half(e, from))),
                }
            })
        };
        let (up, down) = (lists(true), lists(false));
        drop(built);
        Self::from_parts(node, up, down)
    }

    /// Assembles a hierarchy from the parts [`Self::parts`] gives, checking
    /// that they fit together, on every available core.
    pub fn from_parts(node: Vec<NodeId>, up: EdgeLists, down: EdgeLists) -> Result<Self, ChError> {
        let n = node.len();
        let invalid = |reason| Err(ChError::Invalid(reason));
        if n >= NONE as usize || up.edges.len().max(down.edges.len()) >= NONE as usize {
            return invalid("too many nodes or edges");
        }
        let mut position = vec![NONE; n];
        for (p, &v) in node.iter().enumerate() {
            match position.get_mut(v as usize) {
                Some(at) if *at == NONE => *at = p as u32,
                _ => return invalid("the nodes are not a permutation"),
            }
        }
        for lists in [&up, &down] {
            if lists.first.len() != n + 1
                || lists.first[0] != 0
                || lists.first.windows(2).any(|w| w[0] > w[1])
                || lists.first[n] as usize != lists.edges.len()
            {
                return invalid("edge offsets are inconsistent");
            }
        }
        let ch = Self {
            node,
            position,
            up,
            down,
        };
        ch.check_edges()?;
        Ok(ch)
    }

    /// Checks every edge: it goes to a higher rank, and a shortcut goes over
    /// a node of lower rank than both its ends, where its two halves are and
    /// add up to its cost.
    fn check_edges(&self) -> Result<(), ChError> {
        const BLOCK: usize = 1 << 14;
        let n = self.num_nodes();
        let next = AtomicUsize::new(0);
        let check = || -> Result<(), ChError> {
            loop {
                let start = next.fetch_add(BLOCK, Ordering::Relaxed);
                if start >= n {
                    return Ok(());
                }
                for p in start..(start + BLOCK).min(n) {
                    self.check_position(p as u32).map_err(ChError::Invalid)?;
                }
            }
        };
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        std::thread::scope(|scope| {
            let others: Vec<_> = (1..threads.min(n.div_ceil(BLOCK)))
                .map(|_| scope.spawn(check))
                .collect();
            let own = check();
            others
                .into_iter()
                .map(|h| h.join().expect("no check panics"))
                .fold(own, |all, one| all.and(one))
        })
    }

    fn check_position(&self, p: u32) -> Result<(), &'static str> {
        let n = self.num_nodes() as u32;
        for (upward, lists) in [(true, &self.up), (false, &self.down)] {
            let edges = lists.of(p);
            if edges.windows(2).any(|w| w[0].node >= w[1].node) {
                return Err("the edges of a node are not sorted");
            }
            for e in edges {
                if e.node >= p {
                    return Err("an edge does not go up in rank");
                }
                if !e.is_shortcut() {
                    continue;
                }
                if e.middle <= p || e.middle >= n {
                    return Err("a shortcut does not go over a node of lower rank");
                }
                let (from, to) = if upward { (p, e.node) } else { (e.node, p) };
                let halves = self.halves(from, to, e.middle);
                let Some((a, b)) = halves else {
                    return Err("a shortcut's halves are missing");
                };
                let sum = a.time_ms.checked_add(b.time_ms);
                if sum.zip(a.distance_m.checked_add(b.distance_m))
                    != Some((e.time_ms, e.distance_m))
                {
                    return Err("a shortcut's cost is not the sum of its halves");
                }
            }
        }
        Ok(())
    }

    /// The edges `from -> middle` and `middle -> to` (positions).
    fn halves(&self, from: u32, to: u32, middle: u32) -> Option<(&HalfEdge, &HalfEdge)> {
        self.down.find(middle, from).zip(self.up.find(middle, to))
    }

    /// Number of nodes of the graph the hierarchy was built on.
    pub fn num_nodes(&self) -> usize {
        self.node.len()
    }

    /// What [`Self::from_parts`] takes back: the node at each position (the
    /// last contracted first), the edges toward higher ranks and those from
    /// higher ranks.
    pub fn parts(&self) -> (&[NodeId], &EdgeLists, &EdgeLists) {
        (&self.node, &self.up, &self.down)
    }

    /// Number of edges: original edges kept and shortcuts.
    pub fn num_edges(&self) -> usize {
        self.up.edges.len() + self.down.edges.len()
    }

    /// Number of shortcuts added by the contraction.
    pub fn num_shortcuts(&self) -> usize {
        let edges = self.up.edges.iter().chain(&self.down.edges);
        edges.filter(|e| e.is_shortcut()).count()
    }

    /// Position of node `v`.
    ///
    /// # Panics
    /// If `v` is not a node.
    pub(crate) fn position(&self, v: NodeId) -> u32 {
        assert!((v as usize) < self.num_nodes(), "{v} is not a node");
        self.position[v as usize]
    }

    /// Node at position `p`.
    pub(crate) fn node(&self, p: u32) -> NodeId {
        self.node[p as usize]
    }

    /// Edges leaving position `p` toward higher ranks.
    pub(crate) fn up_edges(&self, p: u32) -> &[HalfEdge] {
        self.up.of(p)
    }

    /// Edges entering position `p` from higher ranks.
    pub(crate) fn down_edges(&self, p: u32) -> &[HalfEdge] {
        self.down.of(p)
    }

    /// Appends to `out` the head of every original edge that the edge
    /// `from -> to` (positions) stands for, in order.
    fn unpack_into(&self, from: u32, to: u32, out: &mut Vec<NodeId>) {
        let edge = if to < from {
            self.up.find(from, to)
        } else {
            self.down.find(to, from)
        };
        let middle = edge.expect("the edge is in the hierarchy").middle;
        let mut stack = vec![(from, to, middle)];
        while let Some((from, to, middle)) = stack.pop() {
            if middle == NONE {
                out.push(self.node(to));
                continue;
            }
            let halves = self.halves(from, to, middle);
            let (a, b) = halves.expect("halves were checked");
            stack.push((middle, to, b.middle));
            stack.push((from, middle, a.middle));
        }
    }
}

/// An edge of the graph being contracted, seen from one of its ends.
#[derive(Debug, Clone, Copy)]
struct Arc {
    node: NodeId,
    weight: Weight,
    edge: u32,
}

/// A shortcut to add when contracting a node.
struct Shortcut {
    from: NodeId,
    to: NodeId,
    first: u32,
    second: u32,
}

/// Contracts the graph in rounds. Each round takes the nodes whose priority
/// is lower than that of every node within two arcs: no two of them are
/// neighbors, so their shortcuts are found in parallel on the graph as the
/// round finds it, then added in a fixed order. The result does not depend
/// on the number of threads.
struct Builder {
    out: Vec<Vec<Arc>>,
    inc: Vec<Vec<Arc>>,
    edges: Vec<BuiltEdge>,
    contracted: Vec<bool>,
    deleted_neighbors: Vec<u32>,
    level: Vec<u32>,
}

impl Builder {
    fn new(graph: &Graph) -> Self {
        let n = graph.num_nodes();
        // Cheapest edge between each ordered pair of distinct nodes, in
        // order of tail then head. Each node's edges are sorted on their
        // own: no list of every edge is made.
        // Room for the shortcuts too (road graphs end with about 2.5 times
        // their edges): growing a list of tens of millions of edges would
        // copy it, and pages never written take no memory.
        let mut edges = Vec::with_capacity(3 * graph.num_edges());
        let mut out_degree = vec![0u32; n];
        let mut leaving: Vec<(NodeId, Weight, Millis, Meters)> = Vec::new();
        for u in 0..n as NodeId {
            leaving.clear();
            leaving.extend(
                graph
                    .out_edges(u)
                    .filter(|e| e.to != u)
                    .map(|e| (e.to, pack(e.time_ms, e.distance_m), e.time_ms, e.distance_m)),
            );
            leaving.sort_unstable_by_key(|&(v, w, _, _)| (v, w));
            leaving.dedup_by_key(|&mut (v, _, _, _)| v);
            out_degree[u as usize] = leaving.len() as u32;
            edges.extend(
                leaving
                    .iter()
                    .map(|&(v, _, time_ms, distance_m)| BuiltEdge {
                        from: u,
                        to: v,
                        time_ms,
                        distance_m,
                        middle: NONE,
                    }),
            );
        }
        let mut in_degree = vec![0u32; n];
        for e in &edges {
            in_degree[e.to as usize] += 1;
        }
        // Lists sized exactly: most nodes never get more arcs than they
        // start with.
        let mut out: Vec<Vec<Arc>> = out_degree
            .iter()
            .map(|&d| Vec::with_capacity(d as usize))
            .collect();
        let mut inc: Vec<Vec<Arc>> = in_degree
            .iter()
            .map(|&d| Vec::with_capacity(d as usize))
            .collect();
        drop((out_degree, in_degree));
        for (i, e) in edges.iter().enumerate() {
            let weight = e.weight();
            out[e.from as usize].push(Arc {
                node: e.to,
                weight,
                edge: i as u32,
            });
            inc[e.to as usize].push(Arc {
                node: e.from,
                weight,
                edge: i as u32,
            });
        }
        Self {
            out,
            inc,
            edges,
            contracted: vec![false; n],
            deleted_neighbors: vec![0; n],
            level: vec![0; n],
        }
    }

    fn run(mut self, threads: usize) -> Result<ContractionHierarchy, ChError> {
        let n = self.out.len();
        let mut searches: Vec<WitnessSearch> =
            (0..threads.max(1)).map(|_| WitnessSearch::new()).collect();
        let mut remaining: Vec<NodeId> = (0..n as NodeId).collect();
        let cost = self.work(&remaining);
        let mut priority =
            parallel_map(&remaining, cost, &mut searches, |w, &v| self.priority(w, v));
        let mut rank = vec![NONE; n];
        let mut next_rank = 0;
        let mut neighbors = Vec::new();
        while !remaining.is_empty() {
            let cost = self.work(&remaining);
            let chosen = parallel_map(&remaining, cost, &mut searches, |_, &v| {
                self.is_local_minimum(&priority, v)
            });
            let mut round: Vec<NodeId> = remaining
                .iter()
                .zip(chosen)
                .filter_map(|(&v, chosen)| chosen.then_some(v))
                .collect();
            round.sort_unstable_by_key(|&v| key(&priority, v));
            // Marked before the witness searches, which then avoid every
            // node of the round: each search sees the graph as it will be
            // once the round is over, so the round needs no other order.
            for &v in &round {
                self.contracted[v as usize] = true;
                rank[v as usize] = next_rank;
                next_rank += 1;
            }
            let cost = self.work(&round);
            let found = parallel_map(&round, cost, &mut searches, |w, &v| {
                self.shortcuts(w, v, WITNESS_SETTLE_LIMIT)
            });
            neighbors.clear();
            for (&v, found) in round.iter().zip(found) {
                self.contract(v, found, &mut neighbors)?;
            }
            neighbors.sort_unstable();
            neighbors.dedup();
            let cost = self.work(&neighbors);
            let fresh = parallel_map(&neighbors, cost, &mut searches, |w, &u| self.priority(w, u));
            for (&u, p) in neighbors.iter().zip(fresh) {
                priority[u as usize] = p;
            }
            remaining.retain(|&v| !self.contracted[v as usize]);
        }
        let edges = std::mem::take(&mut self.edges);
        drop((self, searches, priority));
        ContractionHierarchy::lay_out(&rank, edges)
    }

    /// Estimated work of the witness searches around `nodes`: the square of
    /// their number of arcs, summed. Late in the contraction few nodes are
    /// left, but each is joined to many others and costs a lot.
    fn work(&self, nodes: &[NodeId]) -> usize {
        nodes
            .iter()
            .map(|&v| (self.out[v as usize].len() + self.inc[v as usize].len()).pow(2))
            .sum()
    }

    /// Contraction priority: low first. Nodes whose removal adds few
    /// shortcuts, next to few contracted nodes and low in the hierarchy.
    fn priority(&self, w: &mut WitnessSearch, v: NodeId) -> i64 {
        let added = self.shortcuts(w, v, SIMULATION_SETTLE_LIMIT).len() as i64;
        let removed = (self.out[v as usize].len() + self.inc[v as usize].len()) as i64;
        2 * (added - removed)
            + i64::from(self.deleted_neighbors[v as usize])
            + i64::from(self.level[v as usize])
    }

    /// The remaining nodes joined to `v` by an arc, either way.
    fn around(&self, v: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.out[v as usize]
            .iter()
            .chain(&self.inc[v as usize])
            .map(|a| a.node)
    }

    /// Whether `v` comes before every other node within two arcs.
    fn is_local_minimum(&self, priority: &[i64], v: NodeId) -> bool {
        let k = key(priority, v);
        self.around(v)
            .all(|u| key(priority, u) > k && self.around(u).all(|x| x == v || key(priority, x) > k))
    }

    /// Shortcuts needed to contract `v`: the witness searches avoid `v` and
    /// the nodes already marked contracted.
    fn shortcuts(&self, w: &mut WitnessSearch, v: NodeId, settle_limit: usize) -> Vec<Shortcut> {
        let mut found = Vec::new();
        let outs = &self.out[v as usize];
        for &a in &self.inc[v as usize] {
            let u = a.node;
            let max = outs
                .iter()
                .filter(|b| b.node != u)
                .map(|b| a.weight + b.weight)
                .max();
            let Some(max) = max else { continue };
            w.run(&self.out, &self.contracted, u, v, max, settle_limit);
            for &b in outs {
                if b.node != u && w.cost(b.node) > a.weight + b.weight {
                    found.push(Shortcut {
                        from: u,
                        to: b.node,
                        first: a.edge,
                        second: b.edge,
                    });
                }
            }
        }
        found
    }

    /// Removes `v`, marked contracted, and adds the shortcuts `found` for
    /// it; appends its remaining neighbors to `neighbors`.
    fn contract(
        &mut self,
        v: NodeId,
        found: Vec<Shortcut>,
        neighbors: &mut Vec<NodeId>,
    ) -> Result<(), ChError> {
        for s in found {
            let (a, b) = (self.edges[s.first as usize], self.edges[s.second as usize]);
            let time_ms = a.time_ms.checked_add(b.time_ms).ok_or(ChError::Overflow)?;
            let distance_m = a
                .distance_m
                .checked_add(b.distance_m)
                .ok_or(ChError::Overflow)?;
            let weight = pack(time_ms, distance_m);
            let existing = self.out[s.from as usize]
                .iter()
                .position(|arc| arc.node == s.to);
            if existing.is_some_and(|i| self.out[s.from as usize][i].weight <= weight) {
                continue;
            }
            let edge = self.edges.len() as u32;
            if edge == NONE {
                return Err(ChError::Overflow);
            }
            self.edges.push(BuiltEdge {
                from: s.from,
                to: s.to,
                time_ms,
                distance_m,
                middle: v,
            });
            let new_out = Arc {
                node: s.to,
                weight,
                edge,
            };
            let new_in = Arc {
                node: s.from,
                weight,
                edge,
            };
            match existing {
                Some(i) => {
                    self.out[s.from as usize][i] = new_out;
                    let j = self.inc[s.to as usize]
                        .iter()
                        .position(|arc| arc.node == s.from)
                        .expect("arcs are mirrored");
                    self.inc[s.to as usize][j] = new_in;
                }
                None => {
                    self.out[s.from as usize].push(new_out);
                    self.inc[s.to as usize].push(new_in);
                }
            }
        }

        let outs = std::mem::take(&mut self.out[v as usize]);
        let ins = std::mem::take(&mut self.inc[v as usize]);
        for a in &outs {
            self.inc[a.node as usize].retain(|b| b.node != v);
        }
        for a in &ins {
            self.out[a.node as usize].retain(|b| b.node != v);
        }
        let level = self.level[v as usize] + 1;
        let first = neighbors.len();
        neighbors.extend(outs.iter().chain(&ins).map(|a| a.node));
        neighbors[first..].sort_unstable();
        let mut last = NONE;
        for &u in &neighbors[first..] {
            if u != last {
                self.deleted_neighbors[u as usize] += 1;
                self.level[u as usize] = self.level[u as usize].max(level);
                last = u;
            }
        }
        Ok(())
    }
}

/// Order of contraction within a neighborhood: priority, then a fixed
/// shuffle of the ids, so that ties between neighbors do not follow the
/// numbering (along a chain of equal priorities, ids in order would let one
/// node through per round).
fn key(priority: &[i64], v: NodeId) -> (i64, u32) {
    let mut x = v;
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    (priority[v as usize], x)
}

/// Below this estimated work per thread (see [`Builder::work`]), more
/// threads cost more than they save: small graphs, the tests' among them,
/// are contracted on one thread.
const WORK_PER_THREAD: usize = 1 << 8;

/// `work` applied to every item, in item order, on up to as many threads as
/// there are `searches` (one each), the calling thread included: one per
/// [`WORK_PER_THREAD`] of the estimated `cost`. A thread the system refuses
/// to start is done without.
fn parallel_map<T, R, F>(
    items: &[T],
    cost: usize,
    searches: &mut [WitnessSearch],
    work: F,
) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(&mut WitnessSearch, &T) -> R + Sync,
{
    let threads = searches
        .len()
        .min(items.len())
        .min(cost / WORK_PER_THREAD)
        .max(1);
    if threads == 1 {
        let w = &mut searches[0];
        return items.iter().map(|item| work(w, item)).collect();
    }
    // Small blocks taken in turn: the cost of a node varies a lot.
    let block = (items.len() / (threads * 16)).clamp(1, 1024);
    let next = AtomicUsize::new(0);
    let run = |w: &mut WitnessSearch| {
        let mut done = Vec::new();
        loop {
            let start = next.fetch_add(block, Ordering::Relaxed);
            if start >= items.len() {
                return done;
            }
            let end = (start + block).min(items.len());
            let results = items[start..end].iter().map(|item| work(w, item)).collect();
            done.push((start, results));
        }
    };
    let mut blocks: Vec<(usize, Vec<R>)> = std::thread::scope(|scope| {
        let (own, others) = searches[..threads]
            .split_first_mut()
            .expect("at least one search");
        let handles: Vec<_> = others
            .iter_mut()
            .filter_map(|w| {
                let run = &run;
                std::thread::Builder::new()
                    .spawn_scoped(scope, move || run(w))
                    .ok()
            })
            .collect();
        let mut blocks = run(own);
        for h in handles {
            blocks.extend(h.join().expect("a contraction thread panicked"));
        }
        blocks
    });
    blocks.sort_unstable_by_key(|&(start, _)| start);
    blocks
        .into_iter()
        .flat_map(|(_, results)| results)
        .collect()
}

/// Bounded Dijkstra over the remaining graph, avoiding one node and the
/// nodes marked contracted. Searches settle a few hundred nodes at most, so
/// their costs go in an [`IdMap`], cleared in constant time, rather than in
/// an array over the whole graph (one per thread).
struct WitnessSearch {
    /// Costs found by the current search.
    costs: IdMap<Weight>,
    heap: BinaryHeap<Reverse<(Weight, NodeId)>>,
}

impl WitnessSearch {
    fn new() -> Self {
        Self {
            costs: IdMap::new(),
            heap: BinaryHeap::new(),
        }
    }

    /// Cost found to `v` by the last search.
    fn cost(&self, v: NodeId) -> Weight {
        self.costs.get(v).unwrap_or(INFINITY)
    }

    /// Lowers the cost of `v` to `cost`; whether it was higher.
    fn lower(&mut self, v: NodeId, cost: Weight) -> bool {
        let slot = self.costs.get_or_insert(v, INFINITY);
        if cost < *slot {
            *slot = cost;
            true
        } else {
            false
        }
    }

    fn clear(&mut self) {
        self.costs.clear();
        self.heap.clear();
    }

    fn run(
        &mut self,
        out: &[Vec<Arc>],
        contracted: &[bool],
        source: NodeId,
        avoid: NodeId,
        max: Weight,
        limit: usize,
    ) {
        self.clear();
        self.lower(source, 0);
        self.heap.push(Reverse((0, source)));
        let mut settled = 0;
        while let Some(Reverse((d, x))) = self.heap.pop() {
            if d > self.cost(x) {
                continue;
            }
            if d > max || settled == limit {
                break;
            }
            settled += 1;
            for arc in &out[x as usize] {
                if arc.node == avoid || contracted[arc.node as usize] {
                    continue;
                }
                let nd = d + arc.weight;
                if self.lower(arc.node, nd) {
                    self.heap.push(Reverse((nd, arc.node)));
                }
            }
        }
    }
}

/// One direction of a query.
struct Side {
    /// Cost of each position reached, and the position it was reached from
    /// (`NONE` at a start). Sized to what the search touches
    /// ([`IdMap`]), not to the graph.
    reached: IdMap<(Weight, u32)>,
    heap: BinaryHeap<Reverse<(Weight, u32)>>,
}

impl Side {
    fn new() -> Self {
        Self {
            reached: IdMap::new(),
            heap: BinaryHeap::new(),
        }
    }

    fn reset(&mut self, ch: &ContractionHierarchy, starts: &[(NodeId, Cost)]) {
        self.reached.clear();
        self.heap.clear();
        for &(v, c) in starts {
            self.relax(ch.position(v), pack_cost(c), NONE);
        }
    }

    fn dist(&self, v: u32) -> Weight {
        self.reached.get(v).map_or(INFINITY, |(d, _)| d)
    }

    /// Whether one of `edges` gives less than `d` from the cost of its
    /// other end.
    fn improves(&self, edges: &[HalfEdge], d: Weight) -> bool {
        let below = |e: &HalfEdge, (dv, _): (Weight, u32)| dv + e.weight() < d;
        edges
            .iter()
            .any(|e| self.reached.get(e.node).is_some_and(|r| below(e, r)))
    }

    /// The position `v` was reached from; `None` at a start.
    fn pred(&self, v: u32) -> Option<u32> {
        let (_, from) = self.reached.get(v)?;
        (from != NONE).then_some(from)
    }

    /// Smallest key still queued, skipping stale entries.
    fn top(&mut self) -> Weight {
        while let Some(&Reverse((d, v))) = self.heap.peek() {
            if d > self.dist(v) {
                self.heap.pop();
            } else {
                return d;
            }
        }
        INFINITY
    }

    fn relax(&mut self, to: u32, d: Weight, from: u32) {
        let slot = self.reached.get_or_insert(to, (INFINITY, NONE));
        if d < slot.0 {
            *slot = (d, from);
            self.heap.push(Reverse((d, to)));
        }
    }
}

/// Reusable query state over a hierarchy: bidirectional upward Dijkstra.
pub struct ChQuery<'a> {
    ch: &'a ContractionHierarchy,
    forward: Side,
    backward: Side,
}

impl<'a> ChQuery<'a> {
    /// A query state for `ch`, empty until the first search.
    pub fn new(ch: &'a ContractionHierarchy) -> Self {
        Self {
            ch,
            forward: Side::new(),
            backward: Side::new(),
        }
    }

    /// Cheapest path from one of `sources` to one of `targets`, with the
    /// same meaning as [`crate::dijkstra::shortest_path`]: each source
    /// starts with its own cost, each target adds its own, and the returned
    /// cost includes both. `None` if no target is reachable.
    ///
    /// # Panics
    /// If a source or target is not a node, or a start cost does not fit in
    /// `u32` milliseconds and meters.
    pub fn shortest_path(
        &mut self,
        sources: &[(NodeId, Cost)],
        targets: &[(NodeId, Cost)],
    ) -> Option<Path> {
        let (cost, meeting) = self.search(sources, targets)?;
        let ch = self.ch;
        // Up to the meeting node, from the start of the forward search.
        let mut climb = vec![meeting];
        while let Some(p) = self.forward.pred(climb[climb.len() - 1]) {
            climb.push(p);
        }
        let mut nodes = vec![ch.node(climb[climb.len() - 1])];
        for w in climb.windows(2).rev() {
            ch.unpack_into(w[1], w[0], &mut nodes);
        }
        let mut v = meeting;
        while let Some(p) = self.backward.pred(v) {
            ch.unpack_into(v, p, &mut nodes);
            v = p;
        }
        Some(Path { cost, nodes })
    }

    /// Cost of [`Self::shortest_path`], without the path.
    pub fn cost(&mut self, sources: &[(NodeId, Cost)], targets: &[(NodeId, Cost)]) -> Option<Cost> {
        self.search(sources, targets).map(|(cost, _)| cost)
    }

    fn search(
        &mut self,
        sources: &[(NodeId, Cost)],
        targets: &[(NodeId, Cost)],
    ) -> Option<(Cost, u32)> {
        self.forward.reset(self.ch, sources);
        self.backward.reset(self.ch, targets);
        let mut best = INFINITY;
        let mut meeting = NONE;
        loop {
            let (f, b) = (self.forward.top(), self.backward.top());
            if f >= best && b >= best {
                break;
            }
            let forward = f <= b;
            let (side, other) = if forward {
                (&mut self.forward, &self.backward)
            } else {
                (&mut self.backward, &self.forward)
            };
            let Reverse((d, v)) = side.heap.pop().expect("a key below infinity is queued");
            let (up, down) = (self.ch.up_edges(v), self.ch.down_edges(v));
            let (relaxed, stalling) = if forward { (up, down) } else { (down, up) };
            // Stall on demand, as in [`crate::matrix`]: an edge from a
            // higher node already reached gives `v` a strictly lower cost,
            // so no cheapest path goes through it at this one.
            if side.improves(stalling, d) {
                continue;
            }
            let through = other.dist(v);
            if through != INFINITY && d + through < best {
                best = d + through;
                meeting = v;
            }
            for e in relaxed {
                side.relax(e.node, d + e.weight(), v);
            }
        }
        (meeting != NONE).then(|| (unpack(best), meeting))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dijkstra::shortest_path;
    use crate::graph::InputEdge;
    use crate::testutil::Rng;

    fn random_graph(rng: &mut Rng) -> Graph {
        let n = 1 + rng.below(40) as usize;
        let m = rng.below(4 * n as u64 + 1) as usize;
        let edges: Vec<InputEdge> = (0..m)
            .map(|_| InputEdge {
                from: rng.below(n as u64) as NodeId,
                to: rng.below(n as u64) as NodeId,
                // Few distinct values, so that ties are common.
                time_ms: rng.below(6) as u32 * 10,
                distance_m: rng.below(4) as u32 * 7,
            })
            .collect();
        Graph::from_edges(n, &edges).unwrap()
    }

    fn random_starts(rng: &mut Rng, n: usize) -> Vec<(NodeId, Cost)> {
        (0..1 + rng.below(3))
            .map(|_| {
                (
                    rng.below(n as u64) as NodeId,
                    Cost {
                        time_ms: rng.below(3) * 10,
                        distance_m: rng.below(3) * 5,
                    },
                )
            })
            .collect()
    }

    /// Cheapest original edge from `u` to `v`.
    fn step(g: &Graph, u: NodeId, v: NodeId) -> Cost {
        g.out_edges(u)
            .filter(|e| e.to == v)
            .map(|e| Cost {
                time_ms: e.time_ms.into(),
                distance_m: e.distance_m.into(),
            })
            .min()
            .expect("consecutive path nodes are joined by an edge")
    }

    /// The path starts at a source, ends at a target and costs what it says.
    fn check_path(g: &Graph, p: &Path, sources: &[(NodeId, Cost)], targets: &[(NodeId, Cost)]) {
        let first = p.nodes[0];
        let last = *p.nodes.last().unwrap();
        let start = sources.iter().filter(|s| s.0 == first).map(|s| s.1).min();
        let end = targets.iter().filter(|t| t.0 == last).map(|t| t.1).min();
        let mut total = start.expect("starts at a source") + end.expect("ends at a target");
        for w in p.nodes.windows(2) {
            total = total + step(g, w[0], w[1]);
        }
        assert_eq!(total, p.cost);
    }

    #[test]
    fn matches_reference_dijkstra_on_random_graphs() {
        let mut rng = Rng(0xC0FF_EE11);
        let mut shortcuts = 0;
        for _ in 0..1000 {
            let g = random_graph(&mut rng);
            let ch = ContractionHierarchy::build(&g).unwrap();
            shortcuts += ch.num_shortcuts();
            let mut q = ChQuery::new(&ch);
            let n = g.num_nodes() as NodeId;
            for s in 0..n {
                for t in 0..n {
                    let one = [(s, Cost::ZERO)];
                    let other = [(t, Cost::ZERO)];
                    let expected = shortest_path(&g, &one, &other);
                    let got = q.shortest_path(&one, &other);
                    assert_eq!(got.as_ref().map(|p| p.cost), expected.map(|p| p.cost));
                    if let Some(p) = got {
                        check_path(&g, &p, &one, &other);
                    }
                }
            }
            for _ in 0..20 {
                let sources = random_starts(&mut rng, n as usize);
                let targets = random_starts(&mut rng, n as usize);
                let expected = shortest_path(&g, &sources, &targets).map(|p| p.cost);
                let got = q.shortest_path(&sources, &targets);
                assert_eq!(got.as_ref().map(|p| p.cost), expected);
                assert_eq!(q.cost(&sources, &targets), expected);
                if let Some(p) = got {
                    check_path(&g, &p, &sources, &targets);
                }
            }
        }
        assert!(shortcuts > 1000, "only {shortcuts} shortcuts");
    }

    /// A grid of `side` x `side` nodes with two-way streets and a few
    /// one-way ones, costs varying.
    fn grid(rng: &mut Rng, side: u32) -> Graph {
        let mut edges = Vec::new();
        let mut street = |from: NodeId, to: NodeId| {
            let time_ms = 10 + rng.below(50) as u32;
            let distance_m = 5 + rng.below(20) as u32;
            let one_way = rng.below(10) == 0;
            edges.push(InputEdge {
                from,
                to,
                time_ms,
                distance_m,
            });
            if !one_way {
                edges.push(InputEdge {
                    from: to,
                    to: from,
                    time_ms,
                    distance_m,
                });
            }
        };
        for y in 0..side {
            for x in 0..side {
                let v = y * side + x;
                if x + 1 < side {
                    street(v, v + 1);
                }
                if y + 1 < side {
                    street(v, v + side);
                }
            }
        }
        Graph::from_edges((side * side) as usize, &edges).unwrap()
    }

    #[test]
    fn threads_change_nothing() {
        let mut rng = Rng(0x5EED);
        let g = grid(&mut rng, 60);
        let one = ContractionHierarchy::build_with_threads(&g, 1).unwrap();
        let four = ContractionHierarchy::build_with_threads(&g, 4).unwrap();
        assert_eq!(one, four);
        let mut q = ChQuery::new(&four);
        let n = g.num_nodes() as u64;
        for _ in 0..300 {
            let s = [(rng.below(n) as NodeId, Cost::ZERO)];
            let t = [(rng.below(n) as NodeId, Cost::ZERO)];
            let expected = shortest_path(&g, &s, &t).map(|p| p.cost);
            let got = q.shortest_path(&s, &t);
            assert_eq!(got.as_ref().map(|p| p.cost), expected);
            if let Some(p) = got {
                check_path(&g, &p, &s, &t);
            }
        }
    }

    #[test]
    fn a_line_unpacks_to_every_node() {
        // 0 - 1 - 2 - 3 - 4, both ways.
        let edges: Vec<InputEdge> = (0..4)
            .flat_map(|i| {
                [(i, i + 1), (i + 1, i)].map(|(from, to)| InputEdge {
                    from,
                    to,
                    time_ms: 10,
                    distance_m: 3,
                })
            })
            .collect();
        let g = Graph::from_edges(5, &edges).unwrap();
        let ch = ContractionHierarchy::build(&g).unwrap();
        let mut q = ChQuery::new(&ch);
        let p = q
            .shortest_path(&[(0, Cost::ZERO)], &[(4, Cost::ZERO)])
            .unwrap();
        assert_eq!(p.nodes, vec![0, 1, 2, 3, 4]);
        assert_eq!(
            p.cost,
            Cost {
                time_ms: 40,
                distance_m: 12
            }
        );
        let p = q
            .shortest_path(&[(3, Cost::ZERO)], &[(3, Cost::ZERO)])
            .unwrap();
        assert_eq!(p.nodes, vec![3]);
        assert_eq!(
            q.cost(&[(4, Cost::ZERO)], &[(0, Cost::ZERO)])
                .unwrap()
                .time_ms,
            40
        );
    }

    #[test]
    fn unreachable_targets() {
        let g = Graph::from_edges(
            3,
            &[InputEdge {
                from: 0,
                to: 1,
                time_ms: 1,
                distance_m: 1,
            }],
        )
        .unwrap();
        let ch = ContractionHierarchy::build(&g).unwrap();
        let mut q = ChQuery::new(&ch);
        assert_eq!(q.cost(&[(1, Cost::ZERO)], &[(0, Cost::ZERO)]), None);
        assert_eq!(q.cost(&[(0, Cost::ZERO)], &[(2, Cost::ZERO)]), None);
        assert_eq!(q.cost(&[], &[(2, Cost::ZERO)]), None);
    }

    #[test]
    fn parts_round_trip_and_are_checked() {
        let mut rng = Rng(7);
        let g = random_graph(&mut rng);
        let ch = ContractionHierarchy::build(&g).unwrap();
        let (node, up, down) = ch.parts();
        let again = ContractionHierarchy::from_parts(node.to_vec(), up.clone(), down.clone());
        assert_eq!(again.as_ref(), Ok(&ch));
        // Contraction is deterministic, whatever the number of threads.
        assert_eq!(ContractionHierarchy::build(&g).unwrap(), ch);

        let edge = |node, time_ms, middle| HalfEdge {
            node,
            time_ms,
            distance_m: time_ms,
            middle,
        };
        let lists = |at: [Vec<HalfEdge>; 3]| {
            let mut first = vec![0];
            for l in &at {
                first.push(first[first.len() - 1] + l.len() as u32);
            }
            EdgeLists {
                first,
                edges: at.concat(),
            }
        };
        let parts = |node: Vec<NodeId>, up, down| {
            ContractionHierarchy::from_parts(node, lists(up), lists(down))
        };
        // Position 2 lies between 1 and 0: 1 -> 2 -> 0 costs 2, and a
        // shortcut 1 -> 0 goes over it.
        let none = || [vec![], vec![], vec![]];
        let up = |shortcut| [vec![], vec![shortcut], vec![edge(0, 1, NONE)]];
        let down = || [vec![], vec![], vec![edge(1, 1, NONE)]];
        assert!(parts(vec![4, 5, 6], none(), none()).is_err());
        assert!(parts(vec![0, 0, 1], none(), none()).is_err());
        let ok = parts(vec![2, 0, 1], up(edge(0, 2, 2)), down()).unwrap();
        assert_eq!((ok.num_edges(), ok.num_shortcuts()), (3, 1));
        let path = ChQuery::new(&ok).shortest_path(&[(0, Cost::ZERO)], &[(2, Cost::ZERO)]);
        assert_eq!(path.unwrap().nodes, [0, 1, 2]);
        let refused = |up, down| parts(vec![2, 0, 1], up, down).unwrap_err();
        for (up, down, reason) in [
            (up(edge(1, 2, 2)), down(), "an edge does not go up in rank"),
            (
                up(edge(0, 2, 0)),
                down(),
                "a shortcut does not go over a node of lower rank",
            ),
            (
                up(edge(0, 2, 3)),
                down(),
                "a shortcut does not go over a node of lower rank",
            ),
            (up(edge(0, 2, 2)), none(), "a shortcut's halves are missing"),
            (
                up(edge(0, 3, 2)),
                down(),
                "a shortcut's cost is not the sum of its halves",
            ),
            (
                [vec![], vec![], vec![edge(1, 1, NONE), edge(0, 1, NONE)]],
                none(),
                "the edges of a node are not sorted",
            ),
        ] {
            assert_eq!(refused(up, down), ChError::Invalid(reason));
        }
        let mut short = lists(none());
        short.first.pop();
        let refused = ContractionHierarchy::from_parts(vec![0, 1, 2], short, lists(none()));
        assert!(refused.is_err());
    }
}
