//! Everything reachable within a time limit: Dijkstra stopped at the limit.
//!
//! Isochrones need the cost of every node reachable within a time limit
//! from one point: those of [`crate::dijkstra::many_to_all`] (time, then
//! distance) that are within it. No order between nodes is needed, only
//! final costs, so nodes wait in buckets of about a second instead of a
//! heap. Buckets are emptied one after the other; a node improved by
//! another of its bucket goes back into it, which is rare: most edges take
//! longer than a bucket lasts.
//!
//! Costs are kept by pages of neighboring nodes: the memory of a search
//! goes with the area it reaches (7 MB for an hour from Paris), when the
//! graph numbers its nodes from place to place.

use crate::ch::{INFINITY, Weight, pack_cost, unpack};
use crate::dijkstra::Cost;
use crate::graph::{Graph, NodeId};
use crate::page_map::PageMap;

/// Time each bucket spans.
const BUCKET_MS: u64 = 1 << 10;

/// Reusable state of a Dijkstra bounded in time.
pub struct BoundedSearch<'g> {
    graph: &'g Graph,
    limit_ms: u64,
    /// Best cost found for each node touched: final if within the limit.
    best: PageMap<Weight>,
    /// Nodes to relax, with the cost they had when they were put there.
    buckets: Vec<Vec<(Weight, NodeId)>>,
}

impl<'g> BoundedSearch<'g> {
    /// A search state for `graph`, empty until the first search.
    pub fn new(graph: &'g Graph) -> Self {
        Self {
            graph,
            limit_ms: 0,
            best: PageMap::new(graph.num_nodes(), INFINITY),
            buckets: Vec::new(),
        }
    }

    /// The graph searched.
    pub fn graph(&self) -> &'g Graph {
        self.graph
    }

    /// Finds, from the best of `sources` (each with its starting cost), the
    /// cost of every node that takes at most `limit_ms` milliseconds.
    ///
    /// # Panics
    /// If a source is not a node of the graph, or its cost does not fit in
    /// `u32` milliseconds and meters.
    pub fn run(&mut self, sources: &[(NodeId, Cost)], limit_ms: u64) {
        self.limit_ms = limit_ms;
        self.best.clear();
        let n = self.graph.num_nodes();
        for &(s, c) in sources {
            assert!((s as usize) < n, "source {s} is not a node");
            self.improve(s, pack_cost(c));
        }
        let mut b = 0;
        while b < self.buckets.len() {
            while let Some((d, v)) = self.buckets[b].pop() {
                // Improved since: relaxed at its better cost instead.
                if self.best.get(v) != d {
                    continue;
                }
                for e in self.graph.out_edges(v) {
                    let step = u64::from(e.time_ms) << 32 | u64::from(e.distance_m);
                    self.improve(e.to, d.saturating_add(step));
                }
            }
            b += 1;
        }
    }

    /// Cost of `v` if it is within the limit of the last run.
    pub fn cost(&self, v: NodeId) -> Option<Cost> {
        let w = self.best.get(v);
        (w != INFINITY && w >> 32 <= self.limit_ms).then(|| unpack(w))
    }

    /// Nodes the last run touched, in increasing order: those within the
    /// limit with their cost, and those an edge from them leads to, with
    /// the best cost through such an edge.
    pub fn touched(&self) -> impl Iterator<Item = (NodeId, Cost)> + '_ {
        self.best.iter().map(|(v, w)| (v, unpack(w)))
    }

    fn improve(&mut self, v: NodeId, w: Weight) {
        let slot = self.best.get_mut(v);
        if w >= *slot {
            return;
        }
        *slot = w;
        let time = w >> 32;
        if time <= self.limit_ms {
            let b = (time / BUCKET_MS) as usize;
            if b >= self.buckets.len() {
                self.buckets.resize_with(b + 1, Vec::new);
            }
            self.buckets[b].push((w, v));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dijkstra::many_to_all;
    use crate::graph::InputEdge;
    use crate::testutil::Rng;

    fn random_graph(rng: &mut Rng) -> Graph {
        let n = 1 + rng.below(60) as usize;
        let m = rng.below(4 * n as u64 + 1) as usize;
        let edges: Vec<InputEdge> = (0..m)
            .map(|_| InputEdge {
                from: rng.below(n as u64) as NodeId,
                to: rng.below(n as u64) as NodeId,
                time_ms: rng.below(6) as u32 * 10,
                distance_m: rng.below(4) as u32 * 7,
            })
            .collect();
        Graph::from_edges(n, &edges).unwrap()
    }

    #[test]
    fn matches_reference_dijkstra_below_the_limit() {
        let mut rng = Rng(0x5851_F42D_4C95_7F2D);
        let mut reached = 0;
        for _ in 0..2000 {
            let g = random_graph(&mut rng);
            let n = g.num_nodes();
            let mut search = BoundedSearch::new(&g);
            // Several runs on one state, to check that it resets.
            for _ in 0..3 {
                let sources: Vec<(NodeId, Cost)> = (0..1 + rng.below(3))
                    .map(|_| {
                        let cost = Cost {
                            time_ms: rng.below(4) * 10,
                            distance_m: rng.below(3) * 5,
                        };
                        (rng.below(n as u64) as NodeId, cost)
                    })
                    .collect();
                let limit = rng.below(150);
                search.run(&sources, limit);
                let expected = many_to_all(&g, &sources);
                for (v, e) in expected.iter().enumerate() {
                    let within = e.filter(|c| c.time_ms <= limit);
                    assert_eq!(search.cost(v as NodeId), within, "node {v}, limit {limit}");
                }
                // Nodes beyond the limit are touched by an edge from within.
                let best_edge_into = |v: NodeId| {
                    let from = |u: NodeId| {
                        let cost = search.cost(u)?;
                        let into = g.out_edges(u).filter(|e| e.to == v);
                        into.map(|e| Cost {
                            time_ms: cost.time_ms + u64::from(e.time_ms),
                            distance_m: cost.distance_m + u64::from(e.distance_m),
                        })
                        .min()
                    };
                    let started = sources.iter().filter(|s| s.0 == v).map(|s| s.1);
                    (0..n as NodeId).filter_map(from).chain(started).min()
                };
                let touched: Vec<_> = search.touched().collect();
                let every: Vec<_> = (0..n as NodeId)
                    .filter_map(|v| best_edge_into(v).map(|c| (v, c)))
                    .collect();
                assert_eq!(touched, every);
                reached += touched.iter().filter(|(_, c)| c.time_ms <= limit).count();
            }
        }
        assert!(reached > 20_000, "only {reached} nodes reached");
    }
}
