//! Core of routefr: the road graph and the routing algorithms that run on it.
//!
//! [`dijkstra`] is the deliberately simple reference implementation. Every
//! faster algorithm added later (contraction hierarchies, many-to-many
//! matrices, isochrones) must agree with it on randomized tests.

pub mod ch;
pub mod checksum;
pub mod dijkstra;
pub mod graph;
pub mod id_map;
pub mod isochrone;
pub mod matrix;
pub mod phast;
pub mod scc;

#[cfg(test)]
mod testutil;

pub use ch::{ChEdge, ChError, ChQuery, ContractionHierarchy};
pub use dijkstra::{Cost, Path};
pub use graph::{Edge, Graph, GraphError, InputEdge, Meters, Millis, NodeId};
pub use id_map::IdMap;
pub use isochrone::BoundedSearch;
pub use matrix::{CostMatrix, many_to_many};
pub use phast::Phast;
pub use scc::{Components, strongly_connected_components};
