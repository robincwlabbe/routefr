//! Checks on real OSM data: the Monaco extract, if it has been downloaded to
//! `data/osm/monaco-latest.osm.pbf` (see `data/README.md`). Skipped otherwise.

use std::path::PathBuf;

use routefr_core::NodeId;
use routefr_osm::{RoadGraph, build_road_graph, read_roads, reference_graph};

fn monaco() -> Option<PathBuf> {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data/osm/monaco-latest.osm.pbf");
    if path.exists() {
        Some(path)
    } else {
        eprintln!("skipped: {} is missing", path.display());
        None
    }
}

/// From every node of the compacted graph, Dijkstra on the turn graph gives
/// the costs of the uncompacted OSM segment graph with the same turn rules.
/// The last filter (largest component of the turn graph) can only remove
/// routes or make them longer: costs are never below the reference, and
/// equal for almost every pair. The exact equality before that filter is
/// checked on random networks in the unit tests.
#[test]
fn compacted_graph_matches_reference_dijkstra() {
    let Some(path) = monaco() else { return };
    let roads = read_roads(&path).unwrap();
    assert!(
        roads.restrictions.len() > 20,
        "{} restrictions",
        roads.restrictions.len()
    );
    let built = build_road_graph(&roads).unwrap();
    let reference = reference_graph(&roads, &built.penalty_free, &built.new_dead_ends).unwrap();
    let g = built.graph.graph();
    let turns = built.graph.turns();
    assert!(g.num_nodes() > 500, "{} nodes", g.num_nodes());
    assert!(built.stats.restrictions_applied > 20);
    assert!(built.stats.turns.largest_component_share > 0.99);
    assert!(turns.ends_are_connected());

    // Pairs whose start and end are kept by the last filter: removing states
    // can only make routes longer, and the states removed are those no
    // route can both enter and leave.
    let mut equal = 0;
    for s in 0..g.num_nodes() as NodeId {
        let expected = reference
            .turns
            .node_costs(&reference.nodes, built.origin[s as usize]);
        let got = turns.node_costs(g, s);
        for (t, cost) in got.iter().enumerate() {
            let want = expected[built.origin[t] as usize];
            match (cost, want) {
                (Some(c), Some(w)) => {
                    assert!(*c >= w, "{s} -> {t}: {c:?} < {w:?}");
                    equal += usize::from(*c == w);
                }
                (None, _) => {}
                (Some(c), None) => panic!("{s} -> {t}: {c:?} without a reference route"),
            }
        }
    }
    let pairs = g.num_nodes() * g.num_nodes();
    assert!(
        equal as f64 > 0.99 * pairs as f64,
        "{equal} of {pairs} pairs equal"
    );
}

/// The import is deterministic and the file round-trips.
#[test]
fn import_is_deterministic_and_saves() {
    let Some(path) = monaco() else { return };
    let a = build_road_graph(&read_roads(&path).unwrap()).unwrap().graph;
    let b = build_road_graph(&read_roads(&path).unwrap()).unwrap().graph;
    assert_eq!(a, b);
    let mut bytes = Vec::new();
    a.write_to(&mut bytes).unwrap();
    assert_eq!(RoadGraph::from_bytes(&bytes).unwrap(), a);
}
