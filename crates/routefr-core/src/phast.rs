//! Costs from a source to every node: PHAST on a contraction hierarchy.
//!
//! PHAST (Delling, Goldberg, Nowatzyk, Werneck, 2011) runs an upward search
//! from the source, then sweeps all nodes once, from the highest rank to
//! the lowest: each node takes the best of its own cost and of the costs of
//! the higher nodes that have an edge down to it, which are final by then.
//! The sweep does the same work whatever the source and however far the
//! costs matter, but it reads memory in order: nodes are numbered here by
//! descending rank, and the edges coming down into each node are stored
//! together, in that order. So it pays off when a large part of the graph
//! is wanted (isochrones of an hour, one-to-all), and not for small areas,
//! which a Dijkstra stopped early covers faster.

use crate::ch::{ContractionHierarchy, INFINITY, Weight, unpack};
use crate::dijkstra::Cost;
use crate::graph::NodeId;
use crate::matrix::{Direction, UpwardSearch};

/// Reusable PHAST state for one hierarchy.
pub struct Phast<'a> {
    ch: &'a ContractionHierarchy,
    /// Position of each node in the sweep: highest rank first.
    position: Vec<u32>,
    /// Node at each position.
    node: Vec<NodeId>,
    /// Edges coming down into each position, from higher ranks:
    /// `first[p]..first[p + 1]` in `tails` (their tail's position) and
    /// `weights`.
    first: Vec<u32>,
    tails: Vec<u32>,
    weights: Vec<Weight>,
    /// Cost of each position, after [`Self::run`].
    dist: Vec<Weight>,
    upward: UpwardSearch,
}

impl<'a> Phast<'a> {
    /// Lays the hierarchy out for sweeps: 12 bytes per edge going down,
    /// and 28 bytes per node (the upward search included).
    pub fn new(ch: &'a ContractionHierarchy) -> Self {
        let n = ch.num_nodes();
        let rank = ch.rank();
        let position: Vec<u32> = rank.iter().map(|&r| (n - 1) as u32 - r).collect();
        let mut node = vec![0; n];
        for (v, &p) in position.iter().enumerate() {
            node[p as usize] = v as NodeId;
        }
        let edges = ch.edges();
        let mut first = Vec::with_capacity(n + 1);
        let (mut tails, mut weights) = (Vec::new(), Vec::new());
        first.push(0);
        for &v in &node {
            for &e in ch.down_edges(v) {
                let edge = edges[e as usize];
                tails.push(position[edge.from as usize]);
                weights.push(edge.weight());
            }
            first.push(tails.len() as u32);
        }
        Self {
            ch,
            position,
            node,
            first,
            tails,
            weights,
            dist: vec![INFINITY; n],
            upward: UpwardSearch::new(),
        }
    }

    /// Computes the cost of every node from the best of `sources`, each
    /// starting with its own cost.
    ///
    /// # Panics
    /// If a source is not a node of the hierarchy.
    pub fn run(&mut self, sources: &[(NodeId, Cost)]) {
        self.dist.fill(INFINITY);
        let (dist, position) = (&mut self.dist, &self.position);
        self.upward
            .run(self.ch, sources, Direction::Forward, |v, d| {
                dist[position[v as usize] as usize] = d;
            });
        let (first, tails, weights) = (&self.first, &self.tails, &self.weights);
        for p in 0..self.dist.len() {
            let mut best = self.dist[p];
            for k in first[p] as usize..first[p + 1] as usize {
                // Tails come first in the sweep: their cost is final.
                let through = self.dist[tails[k] as usize].saturating_add(weights[k]);
                best = best.min(through);
            }
            self.dist[p] = best;
        }
    }

    /// Cost of `v` after the last run; `None` if unreachable.
    pub fn cost(&self, v: NodeId) -> Option<Cost> {
        let d = self.dist[self.position[v as usize] as usize];
        (d != INFINITY).then(|| unpack(d))
    }

    /// Nodes whose time is at most `limit_ms` after the last run, with
    /// their cost, in sweep order.
    pub fn within(&self, limit_ms: u64) -> impl Iterator<Item = (NodeId, Cost)> + '_ {
        self.dist
            .iter()
            .zip(&self.node)
            .filter(move |&(&d, _)| d != INFINITY && d >> 32 <= limit_ms)
            .map(|(&d, &v)| (v, unpack(d)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dijkstra::many_to_all;
    use crate::graph::{Graph, InputEdge};
    use crate::testutil::Rng;

    fn random_graph(rng: &mut Rng) -> Graph {
        let n = 1 + rng.below(60) as usize;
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

    #[test]
    fn matches_reference_dijkstra_on_random_graphs() {
        let mut rng = Rng(0x6A09_E667_F3BC_C908);
        let mut reached = 0;
        for _ in 0..1000 {
            let g = random_graph(&mut rng);
            let n = g.num_nodes();
            let ch = ContractionHierarchy::build(&g).unwrap();
            let mut phast = Phast::new(&ch);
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
                phast.run(&sources);
                let expected = many_to_all(&g, &sources);
                for (v, &e) in expected.iter().enumerate() {
                    assert_eq!(phast.cost(v as NodeId), e, "node {v} from {sources:?}");
                }
                let limit = rng.below(150);
                let mut within: Vec<(NodeId, Cost)> = phast.within(limit).collect();
                within.sort_unstable();
                let wanted: Vec<(NodeId, Cost)> = expected
                    .iter()
                    .enumerate()
                    .filter_map(|(v, e)| e.filter(|c| c.time_ms <= limit).map(|c| (v as NodeId, c)))
                    .collect();
                assert_eq!(within, wanted);
                reached += wanted.len();
            }
        }
        assert!(reached > 20_000, "only {reached} nodes within the limits");
    }
}
