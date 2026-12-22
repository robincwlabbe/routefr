//! Directed road graph stored in CSR (compressed sparse row) form.
//!
//! Nodes are intersections, edges are directed road segments. Each edge
//! carries a travel time (milliseconds) and a length (meters).

use std::fmt;
use std::ops::Range;

/// Index of a node (intersection) in the graph.
pub type NodeId = u32;
/// Travel time in milliseconds.
pub type Millis = u32;
/// Distance in meters.
pub type Meters = u32;

/// A directed edge, as given to [`Graph::from_edges`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputEdge {
    /// Tail of the edge.
    pub from: NodeId,
    /// Head of the edge.
    pub to: NodeId,
    /// Travel time, in milliseconds.
    pub time_ms: Millis,
    /// Length, in meters.
    pub distance_m: Meters,
}

/// An outgoing edge, as returned by [`Graph::out_edges`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edge {
    /// Head of the edge.
    pub to: NodeId,
    /// Travel time, in milliseconds.
    pub time_ms: Millis,
    /// Length, in meters.
    pub distance_m: Meters,
}

/// Why a graph could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphError {
    /// More nodes or edges than a `u32` index can address.
    TooLarge {
        /// `nodes` or `edges`.
        what: &'static str,
        /// How many were given.
        count: usize,
    },
    /// An edge refers to a node outside `0..num_nodes`.
    NodeOutOfRange {
        /// Position of the edge in the list given.
        edge_index: usize,
        /// The node it refers to.
        node: NodeId,
        /// Number of nodes of the graph.
        num_nodes: usize,
    },
    /// CSR arrays given to [`Graph::from_csr`] are inconsistent.
    InvalidCsr(&'static str),
}

impl fmt::Display for GraphError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { what, count } => {
                write!(f, "too many {what} ({count}), the limit is {}", u32::MAX)
            }
            Self::NodeOutOfRange {
                edge_index,
                node,
                num_nodes,
            } => write!(
                f,
                "edge {edge_index} refers to node {node}, but the graph has {num_nodes} nodes"
            ),
            Self::InvalidCsr(reason) => write!(f, "invalid CSR arrays: {reason}"),
        }
    }
}

impl std::error::Error for GraphError {}

/// Directed graph in CSR form.
///
/// The outgoing edges of node `v` sit at indices `first_out[v]..first_out[v + 1]`
/// of `head`, `time_ms` and `distance_m`. Parallel edges and self-loops are
/// allowed; edges keep their input order within each node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Graph {
    first_out: Vec<u32>,
    head: Vec<NodeId>,
    time_ms: Vec<Millis>,
    distance_m: Vec<Meters>,
}

impl Graph {
    /// Builds a graph with `num_nodes` nodes from a list of directed edges.
    pub fn from_edges(num_nodes: usize, edges: &[InputEdge]) -> Result<Self, GraphError> {
        // Node ids must fit in NodeId, and NodeId::MAX is kept free as a sentinel.
        if num_nodes >= NodeId::MAX as usize {
            return Err(GraphError::TooLarge {
                what: "nodes",
                count: num_nodes,
            });
        }
        if edges.len() > u32::MAX as usize {
            return Err(GraphError::TooLarge {
                what: "edges",
                count: edges.len(),
            });
        }
        for (edge_index, e) in edges.iter().enumerate() {
            for node in [e.from, e.to] {
                if node as usize >= num_nodes {
                    return Err(GraphError::NodeOutOfRange {
                        edge_index,
                        node,
                        num_nodes,
                    });
                }
            }
        }

        // Counting sort of the edges by source node.
        let mut first_out = vec![0u32; num_nodes + 1];
        for e in edges {
            first_out[e.from as usize + 1] += 1;
        }
        for v in 0..num_nodes {
            first_out[v + 1] += first_out[v];
        }

        let m = edges.len();
        let mut head = vec![0; m];
        let mut time_ms = vec![0; m];
        let mut distance_m = vec![0; m];
        let mut next_slot = first_out[..num_nodes].to_vec();
        for e in edges {
            let slot = &mut next_slot[e.from as usize];
            let i = *slot as usize;
            head[i] = e.to;
            time_ms[i] = e.time_ms;
            distance_m[i] = e.distance_m;
            *slot += 1;
        }

        Ok(Self {
            first_out,
            head,
            time_ms,
            distance_m,
        })
    }

    /// Rebuilds a graph from the arrays returned by [`Graph::first_out`],
    /// [`Graph::heads`], [`Graph::times_ms`] and [`Graph::distances_m`],
    /// for example after reading them from disk. The arrays are validated.
    pub fn from_csr(
        first_out: Vec<u32>,
        head: Vec<NodeId>,
        time_ms: Vec<Millis>,
        distance_m: Vec<Meters>,
    ) -> Result<Self, GraphError> {
        let Some(&last) = first_out.last() else {
            return Err(GraphError::InvalidCsr("first_out is empty"));
        };
        let num_nodes = first_out.len() - 1;
        if num_nodes >= NodeId::MAX as usize {
            return Err(GraphError::TooLarge {
                what: "nodes",
                count: num_nodes,
            });
        }
        if first_out[0] != 0 {
            return Err(GraphError::InvalidCsr("first_out does not start at 0"));
        }
        if first_out.windows(2).any(|w| w[0] > w[1]) {
            return Err(GraphError::InvalidCsr("first_out is not sorted"));
        }
        if last as usize != head.len() {
            return Err(GraphError::InvalidCsr(
                "first_out does not end at the edge count",
            ));
        }
        if time_ms.len() != head.len() || distance_m.len() != head.len() {
            return Err(GraphError::InvalidCsr("edge arrays differ in length"));
        }
        if let Some((edge_index, &node)) = head
            .iter()
            .enumerate()
            .find(|&(_, &v)| v as usize >= num_nodes)
        {
            return Err(GraphError::NodeOutOfRange {
                edge_index,
                node,
                num_nodes,
            });
        }
        Ok(Self {
            first_out,
            head,
            time_ms,
            distance_m,
        })
    }

    /// Number of nodes.
    pub fn num_nodes(&self) -> usize {
        self.first_out.len() - 1
    }

    /// Number of directed edges.
    pub fn num_edges(&self) -> usize {
        self.head.len()
    }

    /// Outgoing edges of `v`.
    ///
    /// # Panics
    /// If `v` is not a node of the graph.
    pub fn out_edges(&self, v: NodeId) -> impl Iterator<Item = Edge> + '_ {
        self.out_edge_range(v).map(move |i| self.edge(i))
    }

    /// Indices of the outgoing edges of `v`. Edge indices run from 0 to
    /// [`Graph::num_edges`] and let callers attach their own data to edges.
    ///
    /// # Panics
    /// If `v` is not a node of the graph.
    pub fn out_edge_range(&self, v: NodeId) -> Range<usize> {
        let v = v as usize;
        self.first_out[v] as usize..self.first_out[v + 1] as usize
    }

    /// The edge with index `i`.
    ///
    /// # Panics
    /// If `i` is not an edge index.
    pub fn edge(&self, i: usize) -> Edge {
        Edge {
            to: self.head[i],
            time_ms: self.time_ms[i],
            distance_m: self.distance_m[i],
        }
    }

    /// Source node of the edge with index `i` (binary search on the offsets).
    ///
    /// # Panics
    /// If `i` is not an edge index.
    pub fn edge_tail(&self, i: usize) -> NodeId {
        assert!(i < self.head.len(), "{i} is not an edge index");
        (self.first_out.partition_point(|&f| f as usize <= i) - 1) as NodeId
    }

    /// [`Self::edge_tail`], faster when it is close after `near`, a node
    /// (the tail of the edge before, for edges taken in increasing order).
    ///
    /// # Panics
    /// If `i` is not an edge index.
    pub fn edge_tail_near(&self, i: usize, near: NodeId) -> NodeId {
        assert!(i < self.head.len(), "{i} is not an edge index");
        let mut from = near as usize;
        if self.first_out[from] as usize > i {
            from = 0;
        }
        let mut step = 1;
        while from + step < self.first_out.len() && self.first_out[from + step] as usize <= i {
            from += step;
            step *= 2;
        }
        let end = (from + step).min(self.first_out.len());
        let after = &self.first_out[from + 1..end];
        (from + after.partition_point(|&f| f as usize <= i)) as NodeId
    }

    /// CSR offsets: the edges of `v` are `first_out[v]..first_out[v + 1]`.
    pub fn first_out(&self) -> &[u32] {
        &self.first_out
    }

    /// Target node of each edge.
    pub fn heads(&self) -> &[NodeId] {
        &self.head
    }

    /// Travel time of each edge.
    pub fn times_ms(&self) -> &[Millis] {
        &self.time_ms
    }

    /// Length of each edge.
    pub fn distances_m(&self) -> &[Meters] {
        &self.distance_m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(from: NodeId, to: NodeId, time_ms: Millis) -> InputEdge {
        InputEdge {
            from,
            to,
            time_ms,
            distance_m: time_ms * 10,
        }
    }

    #[test]
    fn groups_edges_by_source_and_keeps_input_order() {
        let g = Graph::from_edges(
            3,
            &[edge(2, 0, 1), edge(0, 1, 2), edge(2, 1, 3), edge(0, 2, 4)],
        )
        .unwrap();
        assert_eq!(g.num_nodes(), 3);
        assert_eq!(g.num_edges(), 4);
        let targets = |v| {
            g.out_edges(v)
                .map(|e| (e.to, e.time_ms))
                .collect::<Vec<_>>()
        };
        assert_eq!(targets(0), vec![(1, 2), (2, 4)]);
        assert_eq!(targets(1), vec![]);
        assert_eq!(targets(2), vec![(0, 1), (1, 3)]);
        assert_eq!(g.out_edges(2).next().unwrap().distance_m, 10);
    }

    #[test]
    fn empty_graph() {
        let g = Graph::from_edges(0, &[]).unwrap();
        assert_eq!(g.num_nodes(), 0);
        assert_eq!(g.num_edges(), 0);
    }

    #[test]
    fn csr_round_trip() {
        let g = Graph::from_edges(
            3,
            &[edge(2, 0, 1), edge(0, 1, 2), edge(2, 1, 3), edge(0, 2, 4)],
        )
        .unwrap();
        let rebuilt = Graph::from_csr(
            g.first_out().to_vec(),
            g.heads().to_vec(),
            g.times_ms().to_vec(),
            g.distances_m().to_vec(),
        )
        .unwrap();
        assert_eq!(rebuilt, g);
        assert_eq!(g.out_edge_range(2), 2..4);
        assert_eq!(g.edge(3).to, 1);
        let tails: Vec<NodeId> = (0..4).map(|i| g.edge_tail(i)).collect();
        assert_eq!(tails, vec![0, 0, 2, 2]);
    }

    #[test]
    fn from_csr_rejects_inconsistent_arrays() {
        let csr = |first_out: &[u32], head: &[u32]| {
            Graph::from_csr(
                first_out.to_vec(),
                head.to_vec(),
                vec![0; head.len()],
                vec![0; head.len()],
            )
        };
        assert!(csr(&[], &[]).is_err());
        assert!(csr(&[1, 1], &[0]).is_err());
        assert!(csr(&[0, 2, 1], &[0]).is_err());
        assert!(csr(&[0, 1, 1], &[0, 1]).is_err());
        assert_eq!(
            csr(&[0, 1, 1], &[7]),
            Err(GraphError::NodeOutOfRange {
                edge_index: 0,
                node: 7,
                num_nodes: 2
            })
        );
        assert!(Graph::from_csr(vec![0, 1], vec![0], vec![], vec![0]).is_err());
        assert!(csr(&[0, 1, 1], &[1]).is_ok());
    }

    #[test]
    fn rejects_edges_to_unknown_nodes() {
        let err = Graph::from_edges(2, &[edge(0, 1, 1), edge(1, 5, 1)]).unwrap_err();
        assert_eq!(
            err,
            GraphError::NodeOutOfRange {
                edge_index: 1,
                node: 5,
                num_nodes: 2
            }
        );
    }

    #[test]
    fn tails_found_from_any_node_are_the_same() {
        let mut rng = crate::testutil::Rng(0xA076_1D64_78BD_642F);
        for _ in 0..200 {
            // Many nodes have no edge, first and last ones included.
            let n = 1 + rng.below(40) as u32;
            let edges: Vec<InputEdge> = (0..rng.below(60))
                .map(|_| {
                    let from = rng.below(u64::from(n)) as NodeId;
                    edge(from, rng.below(u64::from(n)) as NodeId, 1)
                })
                .collect();
            let g = Graph::from_edges(n as usize, &edges).unwrap();
            for i in 0..g.num_edges() {
                let tail = g.edge_tail(i);
                assert!(g.out_edge_range(tail).contains(&i));
                for near in 0..n {
                    assert_eq!(g.edge_tail_near(i, near), tail, "edge {i} from {near}");
                }
            }
        }
    }
}
