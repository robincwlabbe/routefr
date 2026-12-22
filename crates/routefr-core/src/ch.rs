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
//! Every edge of the hierarchy is stored once, from its tail to its head,
//! and indexed at its lower-ranked end: in the *up* list of its tail if the
//! head ranks higher, in the *down* list of its head otherwise. A shortcut
//! records the two edges it stands for, so paths unpack to original edges.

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

/// An edge of the hierarchy: an original edge or a shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChEdge {
    /// Tail of the edge.
    pub from: NodeId,
    /// Head of the edge.
    pub to: NodeId,
    /// Travel time, in milliseconds.
    pub time_ms: Millis,
    /// Length, in meters.
    pub distance_m: Meters,
    /// For a shortcut, the edges `from -> middle` and `middle -> to` it
    /// stands for (both with lower ids); `u32::MAX` for an original edge.
    pub first: u32,
    /// See [`Self::first`].
    pub second: u32,
}

impl ChEdge {
    /// Whether the edge is a shortcut rather than an original edge.
    pub fn is_shortcut(&self) -> bool {
        self.first != NONE
    }

    pub(crate) fn weight(&self) -> Weight {
        pack(self.time_ms, self.distance_m)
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

/// A contraction hierarchy over a graph of `rank.len()` nodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractionHierarchy {
    /// Contraction order: 0 is contracted first.
    rank: Vec<u32>,
    edges: Vec<ChEdge>,
    /// Edges leaving each node toward higher ranks.
    up_first: Vec<u32>,
    up: Vec<u32>,
    /// Edges entering each node from higher ranks.
    down_first: Vec<u32>,
    down: Vec<u32>,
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

    /// Assembles a hierarchy from the parts [`Self::rank`] and
    /// [`Self::edges`] give, checking that they fit together.
    pub fn from_parts(rank: Vec<u32>, edges: Vec<ChEdge>) -> Result<Self, ChError> {
        let n = rank.len();
        let invalid = |reason| Err(ChError::Invalid(reason));
        if n >= NONE as usize || edges.len() >= NONE as usize {
            return invalid("too many nodes or edges");
        }
        let mut seen = vec![false; n];
        for &r in &rank {
            if r as usize >= n || std::mem::replace(&mut seen[r as usize], true) {
                return invalid("ranks are not a permutation");
            }
        }
        for (i, e) in edges.iter().enumerate() {
            if e.from as usize >= n || e.to as usize >= n || e.from == e.to {
                return invalid("an edge has a bad endpoint");
            }
            if (e.first == NONE) != (e.second == NONE) {
                return invalid("a shortcut needs two halves");
            }
            if e.is_shortcut() {
                let (a, b) = (e.first as usize, e.second as usize);
                if a >= i || b >= i {
                    return invalid("a shortcut refers to a later edge");
                }
                let (a, b) = (edges[a], edges[b]);
                let middle = a.to;
                if a.from != e.from || b.from != middle || b.to != e.to {
                    return invalid("a shortcut's halves do not join");
                }
                let lower = rank[middle as usize];
                if lower >= rank[e.from as usize] || lower >= rank[e.to as usize] {
                    return invalid("a shortcut skips a node of higher rank");
                }
                let sum = a
                    .time_ms
                    .checked_add(b.time_ms)
                    .zip(a.distance_m.checked_add(b.distance_m));
                if sum != Some((e.time_ms, e.distance_m)) {
                    return invalid("a shortcut's cost is not the sum of its halves");
                }
            }
        }
        // Edge `i` goes up from its tail or down into its head; lists by
        // counting, in edge order within each node.
        let ups = |e: &ChEdge| rank[e.to as usize] > rank[e.from as usize];
        let (up_first, up) = group(n, edges.iter().map(|e| ups(e).then_some(e.from)));
        let (down_first, down) = group(n, edges.iter().map(|e| (!ups(e)).then_some(e.to)));
        Ok(Self {
            rank,
            edges,
            up_first,
            up,
            down_first,
            down,
        })
    }

    /// Number of nodes of the graph the hierarchy was built on.
    pub fn num_nodes(&self) -> usize {
        self.rank.len()
    }

    /// Contraction order of every node (0 first).
    pub fn rank(&self) -> &[u32] {
        &self.rank
    }

    /// Original edges kept, then shortcuts, in creation order.
    pub fn edges(&self) -> &[ChEdge] {
        &self.edges
    }

    /// Number of shortcuts added by the contraction.
    pub fn num_shortcuts(&self) -> usize {
        self.edges.iter().filter(|e| e.is_shortcut()).count()
    }

    pub(crate) fn up_edges(&self, v: NodeId) -> &[u32] {
        &self.up[self.up_first[v as usize] as usize..self.up_first[v as usize + 1] as usize]
    }

    pub(crate) fn down_edges(&self, v: NodeId) -> &[u32] {
        &self.down[self.down_first[v as usize] as usize..self.down_first[v as usize + 1] as usize]
    }

    /// Appends to `out` the head of every original edge `edge` stands for,
    /// in order.
    fn unpack_into(&self, edge: u32, out: &mut Vec<NodeId>) {
        let mut stack = vec![edge];
        while let Some(e) = stack.pop() {
            let e = self.edges[e as usize];
            if e.is_shortcut() {
                stack.push(e.second);
                stack.push(e.first);
            } else {
                out.push(e.to);
            }
        }
    }
}

/// Items grouped by the node `node_of` gives them (`None` for none), as
/// offsets per node (`n + 1`) and item indices, in item order within a
/// node. `node_of` is called twice.
fn group<I>(n: usize, node_of: I) -> (Vec<u32>, Vec<u32>)
where
    I: Iterator<Item = Option<NodeId>> + Clone,
{
    let mut first = vec![0u32; n + 1];
    for v in node_of.clone().flatten() {
        first[v as usize + 1] += 1;
    }
    for v in 0..n {
        first[v + 1] += first[v];
    }
    let mut next = first.clone();
    let mut items = vec![0; first[n] as usize];
    for (i, v) in node_of.enumerate() {
        if let Some(v) = v {
            items[next[v as usize] as usize] = i as u32;
            next[v as usize] += 1;
        }
    }
    (first, items)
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
    edges: Vec<ChEdge>,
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
            edges.extend(leaving.iter().map(|&(v, _, time_ms, distance_m)| ChEdge {
                from: u,
                to: v,
                time_ms,
                distance_m,
                first: NONE,
                second: NONE,
            }));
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
        ContractionHierarchy::from_parts(rank, self.edges)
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
            self.edges.push(ChEdge {
                from: s.from,
                to: s.to,
                time_ms,
                distance_m,
                first: s.first,
                second: s.second,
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
    /// Cost of each node reached, and the edge through which it was
    /// reached (`NONE` at a start). Sized to what the search touches
    /// ([`IdMap`]), not to the graph.
    reached: IdMap<(Weight, u32)>,
    heap: BinaryHeap<Reverse<(Weight, NodeId)>>,
}

impl Side {
    fn new() -> Self {
        Self {
            reached: IdMap::new(),
            heap: BinaryHeap::new(),
        }
    }

    fn reset(&mut self, n: usize, starts: &[(NodeId, Cost)]) {
        self.reached.clear();
        self.heap.clear();
        for &(v, c) in starts {
            assert!((v as usize) < n, "{v} is not a node");
            self.relax(v, pack_cost(c), NONE);
        }
    }

    fn dist(&self, v: NodeId) -> Weight {
        self.reached.get(v).map_or(INFINITY, |(d, _)| d)
    }

    fn pred(&self, v: NodeId) -> u32 {
        self.reached.get(v).map_or(NONE, |(_, e)| e)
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

    fn relax(&mut self, to: NodeId, d: Weight, edge: u32) {
        let slot = self.reached.get_or_insert(to, (INFINITY, NONE));
        if d < slot.0 {
            *slot = (d, edge);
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
        let mut up_edges = Vec::new();
        let mut v = meeting;
        while self.forward.pred(v) != NONE {
            let e = self.forward.pred(v);
            up_edges.push(e);
            v = ch.edges[e as usize].from;
        }
        let mut nodes = vec![v];
        for &e in up_edges.iter().rev() {
            ch.unpack_into(e, &mut nodes);
        }
        let mut v = meeting;
        while self.backward.pred(v) != NONE {
            let e = self.backward.pred(v);
            ch.unpack_into(e, &mut nodes);
            v = ch.edges[e as usize].to;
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
    ) -> Option<(Cost, NodeId)> {
        let n = self.ch.num_nodes();
        self.forward.reset(n, sources);
        self.backward.reset(n, targets);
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
            let through = other.dist(v);
            if through != INFINITY && d + through < best {
                best = d + through;
                meeting = v;
            }
            if forward {
                for &e in self.ch.up_edges(v) {
                    let edge = self.ch.edges[e as usize];
                    side.relax(edge.to, d + edge.weight(), e);
                }
            } else {
                for &e in self.ch.down_edges(v) {
                    let edge = self.ch.edges[e as usize];
                    side.relax(edge.from, d + edge.weight(), e);
                }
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
        let again =
            ContractionHierarchy::from_parts(ch.rank().to_vec(), ch.edges().to_vec()).unwrap();
        assert_eq!(again, ch);
        // Contraction is deterministic, whatever the number of threads.
        assert_eq!(ContractionHierarchy::build(&g).unwrap(), ch);

        let edge = |from, to, first, second| ChEdge {
            from,
            to,
            time_ms: 1,
            distance_m: 1,
            first,
            second,
        };
        let bad = |rank: Vec<u32>, edges: Vec<ChEdge>| {
            ContractionHierarchy::from_parts(rank, edges).is_err()
        };
        assert!(bad(vec![0, 0], vec![]));
        assert!(bad(vec![0, 1], vec![edge(0, 0, NONE, NONE)]));
        assert!(bad(vec![0, 1], vec![edge(0, 2, NONE, NONE)]));
        // 1 -> 0 -> 2 as a shortcut 1 -> 2: costs 2, ranks must put 0 lowest.
        let halves = vec![edge(1, 0, NONE, NONE), edge(0, 2, NONE, NONE)];
        let shortcut = ChEdge {
            time_ms: 2,
            distance_m: 2,
            ..edge(1, 2, 0, 1)
        };
        let mut ok = halves.clone();
        ok.push(shortcut);
        assert!(ContractionHierarchy::from_parts(vec![0, 1, 2], ok.clone()).is_ok());
        assert!(bad(vec![1, 0, 2], ok));
        let mut wrong_cost = halves.clone();
        wrong_cost.push(edge(1, 2, 0, 1));
        assert!(bad(vec![0, 1, 2], wrong_cost));
        let mut wrong_join = halves;
        wrong_join.push(ChEdge {
            time_ms: 2,
            distance_m: 2,
            ..edge(2, 1, 0, 1)
        });
        assert!(bad(vec![0, 1, 2], wrong_join));
    }
}
