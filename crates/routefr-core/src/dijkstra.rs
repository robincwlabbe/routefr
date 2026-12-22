//! Plain Dijkstra: the reference implementation.
//!
//! It is kept deliberately simple and is never optimized: faster algorithms
//! are checked against it. Paths minimize travel time; among paths of equal
//! time, the shortest in distance wins (lexicographic order on [`Cost`]).

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::ops::Add;

use crate::graph::{Graph, NodeId};

const NO_NODE: NodeId = NodeId::MAX;

/// Cost of a path. Ordered by time first, then distance.
///
/// Sums are kept in `u64` so the reference can never overflow.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Cost {
    /// Travel time, in milliseconds.
    pub time_ms: u64,
    /// Length, in meters.
    pub distance_m: u64,
}

impl Cost {
    /// No time, no distance: the cost of an empty path.
    pub const ZERO: Self = Self {
        time_ms: 0,
        distance_m: 0,
    };
}

/// A shortest path and its cost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path {
    /// Cost of the whole path.
    pub cost: Cost,
    /// Nodes from source to target, both included.
    pub nodes: Vec<NodeId>,
}

impl Add for Cost {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self {
            time_ms: self.time_ms + other.time_ms,
            distance_m: self.distance_m + other.distance_m,
        }
    }
}

/// Cost from `source` to every node; `None` for unreachable nodes.
///
/// # Panics
/// If `source` is not a node of the graph.
pub fn one_to_all(graph: &Graph, source: NodeId) -> Vec<Option<Cost>> {
    many_to_all(graph, &[(source, Cost::ZERO)])
}

/// Shortest path from `source` to `target`, or `None` if unreachable.
///
/// # Panics
/// If `source` or `target` is not a node of the graph.
pub fn one_to_one(graph: &Graph, source: NodeId, target: NodeId) -> Option<Path> {
    shortest_path(graph, &[(source, Cost::ZERO)], &[(target, Cost::ZERO)])
}

/// Cost to every node from the best of several sources, each starting with
/// its own cost (the part of the trip already done when it is reached, such
/// as the end of a road piece). `None` for unreachable nodes.
///
/// # Panics
/// If a source is not a node of the graph.
pub fn many_to_all(graph: &Graph, sources: &[(NodeId, Cost)]) -> Vec<Option<Cost>> {
    search(graph, sources, &[]).best
}

/// Cheapest path from one of `sources` to one of `targets`. Each source
/// starts with its own cost and each target adds its own (the rest of the
/// trip once it is reached); the returned cost includes both. `None` if no
/// target is reachable.
///
/// # Panics
/// If a source or a target is not a node of the graph.
pub fn shortest_path(
    graph: &Graph,
    sources: &[(NodeId, Cost)],
    targets: &[(NodeId, Cost)],
) -> Option<Path> {
    let s = search(graph, sources, targets);
    let (cost, target) = s.found?;
    let mut nodes = vec![target];
    let mut v = target;
    while s.pred[v as usize] != NO_NODE {
        v = s.pred[v as usize];
        nodes.push(v);
    }
    nodes.reverse();
    Some(Path { cost, nodes })
}

struct Search {
    best: Vec<Option<Cost>>,
    pred: Vec<NodeId>,
    /// Best total cost through a target, and that target.
    found: Option<(Cost, NodeId)>,
}

/// Dijkstra from `sources`. With targets, stops once no unsettled node can
/// lead to a cheaper total than the best target found.
fn search(graph: &Graph, sources: &[(NodeId, Cost)], targets: &[(NodeId, Cost)]) -> Search {
    let n = graph.num_nodes();
    let mut target_cost: Vec<Option<Cost>> = vec![None; if targets.is_empty() { 0 } else { n }];
    for &(t, c) in targets {
        assert!((t as usize) < n, "target {t} is not a node");
        let slot = &mut target_cost[t as usize];
        if slot.is_none_or(|old| c < old) {
            *slot = Some(c);
        }
    }

    let mut best: Vec<Option<Cost>> = vec![None; n];
    let mut pred = vec![NO_NODE; n];
    let mut settled = vec![false; n];
    let mut heap = BinaryHeap::new();
    for &(s, c) in sources {
        assert!((s as usize) < n, "source {s} is not a node");
        if best[s as usize].is_none_or(|old| c < old) {
            best[s as usize] = Some(c);
            heap.push(Reverse((c, s)));
        }
    }

    let mut found: Option<(Cost, NodeId)> = None;
    while let Some(Reverse((cost, v))) = heap.pop() {
        if found.is_some_and(|(total, _)| cost >= total) {
            break;
        }
        if std::mem::replace(&mut settled[v as usize], true) {
            continue;
        }
        if let Some(extra) = target_cost.get(v as usize).copied().flatten() {
            let total = cost + extra;
            if found.is_none_or(|(old, _)| total < old) {
                found = Some((total, v));
            }
        }
        for e in graph.out_edges(v) {
            let candidate = cost
                + Cost {
                    time_ms: u64::from(e.time_ms),
                    distance_m: u64::from(e.distance_m),
                };
            let slot = &mut best[e.to as usize];
            if slot.is_none_or(|old| candidate < old) {
                *slot = Some(candidate);
                pred[e.to as usize] = v;
                heap.push(Reverse((candidate, e.to)));
            }
        }
    }

    Search { best, pred, found }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::InputEdge;
    use crate::testutil::Rng;

    fn edge(from: NodeId, to: NodeId, time_ms: u32, distance_m: u32) -> InputEdge {
        InputEdge {
            from,
            to,
            time_ms,
            distance_m,
        }
    }

    fn cost(time_ms: u64, distance_m: u64) -> Cost {
        Cost {
            time_ms,
            distance_m,
        }
    }

    #[test]
    fn prefers_the_faster_route_even_if_longer() {
        // 0 -> 1 -> 3 is short but slow, 0 -> 2 -> 3 is long but fast.
        let g = Graph::from_edges(
            4,
            &[
                edge(0, 1, 50, 100),
                edge(1, 3, 50, 100),
                edge(0, 2, 20, 400),
                edge(2, 3, 20, 400),
            ],
        )
        .unwrap();
        let path = one_to_one(&g, 0, 3).unwrap();
        assert_eq!(path.cost, cost(40, 800));
        assert_eq!(path.nodes, vec![0, 2, 3]);
    }

    #[test]
    fn equal_times_are_broken_by_distance() {
        let g = Graph::from_edges(
            3,
            &[
                edge(0, 1, 10, 500),
                edge(1, 2, 10, 500),
                edge(0, 2, 20, 300),
            ],
        )
        .unwrap();
        let path = one_to_one(&g, 0, 2).unwrap();
        assert_eq!(path.cost, cost(20, 300));
        assert_eq!(path.nodes, vec![0, 2]);
    }

    #[test]
    fn respects_one_way_edges() {
        let g = Graph::from_edges(2, &[edge(0, 1, 5, 5)]).unwrap();
        assert!(one_to_one(&g, 0, 1).is_some());
        assert_eq!(one_to_one(&g, 1, 0), None);
        assert_eq!(one_to_all(&g, 1), vec![None, Some(Cost::ZERO)]);
    }

    #[test]
    fn source_equals_target() {
        let g = Graph::from_edges(1, &[]).unwrap();
        assert_eq!(
            one_to_one(&g, 0, 0),
            Some(Path {
                cost: Cost::ZERO,
                nodes: vec![0]
            })
        );
    }

    fn random_graph(rng: &mut Rng) -> (usize, Vec<InputEdge>) {
        let n = 1 + rng.below(12) as usize;
        let m = rng.below(4 * n as u64) as usize;
        let edges = (0..m)
            .map(|_| {
                // Small weight ranges on purpose, to create many ties.
                edge(
                    rng.below(n as u64) as NodeId,
                    rng.below(n as u64) as NodeId,
                    rng.below(5) as u32,
                    rng.below(5) as u32,
                )
            })
            .collect();
        (n, edges)
    }

    /// All-pairs costs by Floyd–Warshall. Valid with lexicographic costs,
    /// because adding the same cost to both sides preserves their order.
    fn floyd_warshall(n: usize, edges: &[InputEdge]) -> Vec<Vec<Option<Cost>>> {
        let mut d = vec![vec![None; n]; n];
        for (v, row) in d.iter_mut().enumerate() {
            row[v] = Some(Cost::ZERO);
        }
        for e in edges {
            let c = cost(e.time_ms.into(), e.distance_m.into());
            let slot = &mut d[e.from as usize][e.to as usize];
            if slot.is_none_or(|old| c < old) {
                *slot = Some(c);
            }
        }
        for k in 0..n {
            for i in 0..n {
                for j in 0..n {
                    if let (Some(a), Some(b)) = (d[i][k], d[k][j]) {
                        let c = cost(a.time_ms + b.time_ms, a.distance_m + b.distance_m);
                        if d[i][j].is_none_or(|old| c < old) {
                            d[i][j] = Some(c);
                        }
                    }
                }
            }
        }
        d
    }

    /// Cost of walking `nodes`, using the cheapest parallel edge at each step.
    fn walk_cost(edges: &[InputEdge], nodes: &[NodeId]) -> Option<Cost> {
        nodes.windows(2).try_fold(Cost::ZERO, |acc, w| {
            let step = edges
                .iter()
                .filter(|e| e.from == w[0] && e.to == w[1])
                .map(|e| cost(e.time_ms.into(), e.distance_m.into()))
                .min()?;
            Some(cost(
                acc.time_ms + step.time_ms,
                acc.distance_m + step.distance_m,
            ))
        })
    }

    #[test]
    fn matches_floyd_warshall_on_random_graphs() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for _ in 0..500 {
            let (n, edges) = random_graph(&mut rng);
            let g = Graph::from_edges(n, &edges).unwrap();
            let expected = floyd_warshall(n, &edges);
            for (s, expected_row) in expected.iter().enumerate() {
                assert_eq!(
                    &one_to_all(&g, s as NodeId),
                    expected_row,
                    "one_to_all from {s}"
                );
                for (t, &expected_cost) in expected_row.iter().enumerate() {
                    let path = one_to_one(&g, s as NodeId, t as NodeId);
                    assert_eq!(path.as_ref().map(|p| p.cost), expected_cost, "{s} -> {t}");
                    if let Some(p) = path {
                        assert_eq!(p.nodes.first(), Some(&(s as NodeId)));
                        assert_eq!(p.nodes.last(), Some(&(t as NodeId)));
                        assert_eq!(walk_cost(&edges, &p.nodes), Some(p.cost), "{s} -> {t}");
                    }
                }
            }
        }
    }

    #[test]
    fn many_sources_and_targets_match_floyd_warshall() {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        for _ in 0..500 {
            let (n, edges) = random_graph(&mut rng);
            let g = Graph::from_edges(n, &edges).unwrap();
            let d = floyd_warshall(n, &edges);
            let endpoints = |rng: &mut Rng| -> Vec<(NodeId, Cost)> {
                (0..rng.below(4))
                    .map(|_| {
                        let c = cost(rng.below(6), rng.below(6));
                        (rng.below(n as u64) as NodeId, c)
                    })
                    .collect()
            };
            let sources = endpoints(&mut rng);
            let targets = endpoints(&mut rng);

            // Best start cost of each node, and expected costs.
            let start = |v: usize, list: &[(NodeId, Cost)]| {
                list.iter()
                    .filter(|&&(x, _)| x as usize == v)
                    .map(|&(_, c)| c)
                    .min()
            };
            let expected: Vec<Option<Cost>> = (0..n)
                .map(|t| {
                    sources
                        .iter()
                        .filter_map(|&(s, c)| d[s as usize][t].map(|x| c + x))
                        .min()
                })
                .collect();
            assert_eq!(many_to_all(&g, &sources), expected);

            let expected_total = targets
                .iter()
                .filter_map(|&(t, c)| expected[t as usize].map(|x| x + c))
                .min();
            let path = shortest_path(&g, &sources, &targets);
            assert_eq!(path.as_ref().map(|p| p.cost), expected_total);
            if let Some(p) = path {
                let (first, last) = (p.nodes[0] as usize, *p.nodes.last().unwrap() as usize);
                let total = start(first, &sources).unwrap()
                    + walk_cost(&edges, &p.nodes).unwrap()
                    + start(last, &targets).unwrap();
                assert_eq!(total, p.cost, "path cost");
            }
        }
    }
}
