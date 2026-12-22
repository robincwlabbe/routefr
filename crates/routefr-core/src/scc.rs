//! Strongly connected components (Tarjan's algorithm, iterative).
//!
//! A road network extracted from OSM always contains small pieces that are
//! cut off in one direction (a one-way street leaving the extract, a parking
//! lot behind a barrier). Routing only makes sense inside one strongly
//! connected component, so imports keep the largest one.

use crate::graph::{Graph, NodeId};

const UNVISITED: u32 = u32::MAX;

/// The strongly connected component of every node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Components {
    /// Component id of each node, in `0..count`.
    pub of_node: Vec<u32>,
    /// Number of components.
    pub count: usize,
}

impl Components {
    /// Number of nodes in each component.
    pub fn sizes(&self) -> Vec<usize> {
        let mut sizes = vec![0; self.count];
        for &c in &self.of_node {
            sizes[c as usize] += 1;
        }
        sizes
    }
}

/// Computes the strongly connected components of `graph`.
///
/// Component ids come out in reverse topological order of the condensation
/// (a component only has edges towards components with smaller ids).
pub fn strongly_connected_components(graph: &Graph) -> Components {
    let n = graph.num_nodes();
    let mut t = Tarjan {
        index: vec![UNVISITED; n],
        low: vec![0; n],
        on_stack: vec![false; n],
        stack: Vec::new(),
        dfs: Vec::new(),
        next_index: 0,
    };
    let mut of_node = vec![UNVISITED; n];
    let mut count = 0u32;

    for root in 0..n as NodeId {
        if t.index[root as usize] != UNVISITED {
            continue;
        }
        t.visit(graph, root);

        while let Some(&(v, pos)) = t.dfs.last() {
            if pos < graph.out_edge_range(v).end {
                t.dfs.last_mut().expect("not empty").1 += 1;
                let w = graph.edge(pos).to;
                if t.index[w as usize] == UNVISITED {
                    t.visit(graph, w);
                } else if t.on_stack[w as usize] {
                    t.low[v as usize] = t.low[v as usize].min(t.index[w as usize]);
                }
                continue;
            }
            t.dfs.pop();
            if let Some(&(parent, _)) = t.dfs.last() {
                t.low[parent as usize] = t.low[parent as usize].min(t.low[v as usize]);
            }
            if t.low[v as usize] == t.index[v as usize] {
                loop {
                    let w = t.stack.pop().expect("v is still on the stack");
                    t.on_stack[w as usize] = false;
                    of_node[w as usize] = count;
                    if w == v {
                        break;
                    }
                }
                count += 1;
            }
        }
    }

    Components {
        of_node,
        count: count as usize,
    }
}

struct Tarjan {
    index: Vec<u32>,
    low: Vec<u32>,
    on_stack: Vec<bool>,
    stack: Vec<NodeId>,
    /// Explicit DFS stack: node and index of the next edge to look at.
    dfs: Vec<(NodeId, usize)>,
    next_index: u32,
}

impl Tarjan {
    fn visit(&mut self, graph: &Graph, v: NodeId) {
        self.index[v as usize] = self.next_index;
        self.low[v as usize] = self.next_index;
        self.next_index += 1;
        self.stack.push(v);
        self.on_stack[v as usize] = true;
        self.dfs.push((v, graph.out_edge_range(v).start));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::InputEdge;
    use crate::testutil::Rng;

    fn graph(n: usize, arcs: &[(NodeId, NodeId)]) -> Graph {
        let edges: Vec<_> = arcs
            .iter()
            .map(|&(from, to)| InputEdge {
                from,
                to,
                time_ms: 1,
                distance_m: 1,
            })
            .collect();
        Graph::from_edges(n, &edges).unwrap()
    }

    #[test]
    fn two_cycles_joined_one_way() {
        // 0 <-> 1 -> 2 <-> 3, plus an isolated node 4.
        let g = graph(5, &[(0, 1), (1, 0), (1, 2), (2, 3), (3, 2)]);
        let c = strongly_connected_components(&g);
        assert_eq!(c.count, 3);
        assert_eq!(c.of_node[0], c.of_node[1]);
        assert_eq!(c.of_node[2], c.of_node[3]);
        assert_ne!(c.of_node[0], c.of_node[2]);
        // Reverse topological order: {2, 3} is finished before {0, 1}.
        assert!(c.of_node[2] < c.of_node[0]);
        let mut sizes = c.sizes();
        sizes.sort_unstable();
        assert_eq!(sizes, vec![1, 2, 2]);
    }

    #[test]
    fn empty_graph() {
        let c = strongly_connected_components(&graph(0, &[]));
        assert_eq!(c.count, 0);
        assert!(c.of_node.is_empty());
    }

    #[test]
    fn long_path_does_not_overflow_the_stack() {
        let n = 200_000;
        let arcs: Vec<_> = (0..n - 1).map(|v| (v, v + 1)).chain([(n - 1, 0)]).collect();
        let c = strongly_connected_components(&graph(n as usize, &arcs));
        assert_eq!(c.count, 1);
    }

    /// Two nodes share a component iff each reaches the other.
    #[test]
    fn matches_mutual_reachability_on_random_graphs() {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        for _ in 0..500 {
            let n = 1 + rng.below(15) as usize;
            let m = rng.below(3 * n as u64) as usize;
            let arcs: Vec<_> = (0..m)
                .map(|_| (rng.below(n as u64) as NodeId, rng.below(n as u64) as NodeId))
                .collect();
            let g = graph(n, &arcs);

            let mut reach = vec![vec![false; n]; n];
            for (v, row) in reach.iter_mut().enumerate() {
                row[v] = true;
            }
            for &(a, b) in &arcs {
                reach[a as usize][b as usize] = true;
            }
            for k in 0..n {
                for i in 0..n {
                    for j in 0..n {
                        reach[i][j] |= reach[i][k] && reach[k][j];
                    }
                }
            }

            let c = strongly_connected_components(&g);
            assert!(c.of_node.iter().all(|&id| (id as usize) < c.count));
            for i in 0..n {
                for j in 0..n {
                    assert_eq!(
                        c.of_node[i] == c.of_node[j],
                        reach[i][j] && reach[j][i],
                        "nodes {i} and {j} in {arcs:?}"
                    );
                    if reach[i][j] && c.of_node[i] != c.of_node[j] {
                        assert!(c.of_node[i] > c.of_node[j], "topological order");
                    }
                }
            }
        }
    }
}
