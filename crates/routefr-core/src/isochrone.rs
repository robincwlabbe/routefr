//! Everything reachable within a time limit: Dijkstra stopped at the limit.
//!
//! Isochrones need the cost of every node reachable within a time limit
//! from one point. A Dijkstra that stops once the cheapest queued node is
//! beyond the limit settles exactly those nodes, with the costs of
//! [`crate::dijkstra::many_to_all`] (time, then distance). Its state is an
//! [`IdMap`], sized to what the search reaches: arrays over the turn graph
//! of France cost 300 MB per search, an hour of driving reaches a fraction.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use crate::dijkstra::Cost;
use crate::graph::{Graph, NodeId};
use crate::id_map::IdMap;

const UNREACHED: Cost = Cost {
    time_ms: u64::MAX,
    distance_m: u64::MAX,
};

/// Reusable state of a Dijkstra bounded in time.
pub struct BoundedSearch<'g> {
    graph: &'g Graph,
    /// Best cost of each node reached, and whether it is settled.
    best: IdMap<(Cost, bool)>,
    heap: BinaryHeap<Reverse<(Cost, NodeId)>>,
    /// Nodes settled by the last run, in the order they were settled.
    reached: Vec<(NodeId, Cost)>,
}

impl<'g> BoundedSearch<'g> {
    /// A search state for `graph`, empty until the first search.
    pub fn new(graph: &'g Graph) -> Self {
        Self {
            graph,
            best: IdMap::new(),
            heap: BinaryHeap::new(),
            reached: Vec::new(),
        }
    }

    /// The graph searched.
    pub fn graph(&self) -> &'g Graph {
        self.graph
    }

    /// Settles, from the best of `sources` (each with its starting cost),
    /// every node whose cost takes at most `limit_ms` milliseconds. Returns
    /// them with their cost, cheapest first.
    ///
    /// # Panics
    /// If a source is not a node of the graph.
    pub fn run(&mut self, sources: &[(NodeId, Cost)], limit_ms: u64) -> &[(NodeId, Cost)] {
        self.best.clear();
        self.heap.clear();
        self.reached.clear();
        let n = self.graph.num_nodes();
        for &(s, c) in sources {
            assert!((s as usize) < n, "source {s} is not a node");
            self.improve(s, c);
        }
        while let Some(Reverse((cost, v))) = self.heap.pop() {
            if cost.time_ms > limit_ms {
                break;
            }
            let state = self.best.get_mut(v).expect("queued nodes are reached");
            if std::mem::replace(&mut state.1, true) {
                continue;
            }
            self.reached.push((v, cost));
            for e in self.graph.out_edges(v) {
                let step = Cost {
                    time_ms: e.time_ms.into(),
                    distance_m: e.distance_m.into(),
                };
                self.improve(e.to, cost + step);
            }
        }
        &self.reached
    }

    /// Cost of `v` if the last run settled it.
    pub fn cost(&self, v: NodeId) -> Option<Cost> {
        self.best
            .get(v)
            .and_then(|(cost, settled)| settled.then_some(cost))
    }

    /// Nodes settled by the last run, cheapest first.
    pub fn reached(&self) -> &[(NodeId, Cost)] {
        &self.reached
    }

    fn improve(&mut self, v: NodeId, cost: Cost) {
        let slot = self.best.get_or_insert(v, (UNREACHED, false));
        if cost < slot.0 {
            slot.0 = cost;
            self.heap.push(Reverse((cost, v)));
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
                let found = search.run(&sources, limit).to_vec();
                let expected = many_to_all(&g, &sources);
                for (v, e) in expected.iter().enumerate() {
                    let within = e.filter(|c| c.time_ms <= limit);
                    assert_eq!(search.cost(v as NodeId), within, "node {v}, limit {limit}");
                }
                let count = expected.iter().flatten().filter(|c| c.time_ms <= limit);
                assert_eq!(found.len(), count.count());
                assert!(found.windows(2).all(|w| w[0].1 <= w[1].1), "cheapest first");
                reached += found.len();
            }
        }
        assert!(reached > 20_000, "only {reached} nodes reached");
    }
}
