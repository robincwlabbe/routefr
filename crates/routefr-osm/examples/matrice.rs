//! The library used directly: a route, then a cost matrix between a few
//! points, on a graph imported by `routefr-osm import`.
//!
//! ```text
//! cargo run --release -p routefr-osm --example matrice -- data/graphs/monaco.graph
//! ```
//!
//! The points are in Monaco; give others (`lon,lat`) after the graph for
//! another area.

use std::error::Error;

use routefr_osm::{Coord, RoadGraph, Router};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(path) = args.first() else {
        return Err("usage: matrice <graph> [lon,lat ...]".into());
    };
    let mut points: Vec<Coord> = args[1..]
        .iter()
        .map(|p| {
            let (lon, lat) = p.split_once(',').ok_or("expected lon,lat")?;
            Ok::<_, Box<dyn Error>>(Coord::from_degrees(lat.parse()?, lon.parse()?))
        })
        .collect::<Result<_, _>>()?;
    if points.is_empty() {
        // Casino, Port Hercule, Fontvieille: (lon, lat), and `from_degrees`
        // takes the latitude first.
        points = [(7.4280, 43.7397), (7.4223, 43.7350), (7.4155, 43.7275)]
            .iter()
            .map(|&(lon, lat)| Coord::from_degrees(lat, lon))
            .collect();
    }

    let graph = RoadGraph::load(path)?;
    // A router holds the search state: one per thread.
    let mut router = Router::new(&graph);

    if let Some(route) = router.route(points[0], points[points.len() - 1]) {
        println!(
            "route: {:.1} min, {} m, {} points of shape",
            route.cost.time_ms as f64 / 60_000.0,
            route.cost.distance_m,
            route.geometry.len()
        );
    }

    // Points are snapped once, as departures and as arrivals (one-way
    // streets make them differ), then the matrix uses all the cores.
    let sources = points
        .iter()
        .map(|&c| router.snap_source(c).ok_or("no road"))
        .collect::<Result<Vec<_>, _>>()?;
    let targets = points
        .iter()
        .map(|&c| router.snap_target(c).ok_or("no road"))
        .collect::<Result<Vec<_>, _>>()?;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let matrix = router.matrix(&sources, &targets, threads);
    println!("travel times (s):");
    for i in 0..matrix.rows() {
        let row: Vec<String> = (0..matrix.cols())
            .map(|j| match matrix.get(i, j) {
                Some(cost) => format!("{:6.0}", cost.time_ms as f64 / 1000.0),
                None => format!("{:>6}", "-"),
            })
            .collect();
        println!("{}", row.join(" "));
    }
    Ok(())
}
