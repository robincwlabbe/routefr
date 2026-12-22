//! OSM import for routefr: car profile, compacted road graph with its turn
//! graph, graph files.
//!
//! [`read_roads`] reads the drivable ways and the turn restrictions of an
//! `.osm.pbf` file, [`build_road_graph`] turns them into a compacted
//! [`RoadGraph`] carrying a strongly connected [`TurnGraph`] (turn costs and
//! restrictions, see [`turns`]), which [`RoadGraph::save`] and
//! [`RoadGraph::load`] store on disk. A [`Router`] snaps points to the roads
//! and computes routes and cost matrices between them, which
//! [`write_matrix`] stores in a binary file.

pub mod contour;
pub mod coord;
pub mod isochrone;
pub mod matrix_file;
pub mod network;
pub mod output;
pub mod pbf;
pub mod profile;
pub mod road_graph;
pub mod route;
pub mod snap;
pub mod turns;

pub use coord::{Coord, LocalPlane};
pub use isochrone::{Isochrone, ReachGrid};
pub use matrix_file::{MatrixFile, read_matrix, write_matrix};
pub use network::{
    BuildError, BuildStats, Built, OsmRoads, Prepared, Reference, RoadWay, build_road_graph,
    prepare_road_graph, reference_graph,
};
pub use pbf::read_roads;
pub use profile::{NodeRules, Tags, WayRules, car_node, car_way};
pub use road_graph::{EndPenalties, FormatError, Geometry, LinkPosition, RoadGraph, ViaCost};
pub use route::{Reach, ReachSearch, ReachedEdge, Route, Router, RouterIndex, Search};
pub use snap::{SnapIndex, Snapped};
pub use turns::{RestrictionKind, StateRole, TurnGraph, TurnRestriction, TurnStats};
