//! Command-line tool: import an `.osm.pbf` file, inspect the graph, compute
//! routes and matrices, check the contraction hierarchy against the
//! reference Dijkstra.

use std::error::Error;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use routefr_core::dijkstra;
use routefr_core::{BoundedSearch, Cost, Phast};
use routefr_osm::isochrone::reached_roads;
use routefr_osm::output;
use routefr_osm::{
    Coord, Isochrone, Reach, ReachGrid, ReachSearch, RoadGraph, Router, Snapped,
    prepare_road_graph, read_roads, write_matrix,
};

const USAGE: &str = "\
usage:
  routefr-osm import <input.osm.pbf> <output.graph>
  routefr-osm info <graph>
  routefr-osm route <graph> <lat,lon> <lat,lon> [--geojson <file>]
  routefr-osm pairs <graph> <count> [--seed <n>] [--geometry]
  routefr-osm check <graph> <count> [--seed <n>]
  routefr-osm points <graph> <count> [--seed <n>]
  routefr-osm matrix <graph> <sources.csv> [<targets.csv>] [--out <file>]
                     [--threads <n>] [--check]
  routefr-osm isochrone <graph> <lat,lon> [--minutes <m,...>] [--cell <m>]
                        [--out <file.geojson>] [--html <file.html>]
  routefr-osm isochrone <graph> --points <file.csv> [--minutes <m,...>]
                        [--cell <m>] [--check]

route: snaps both points to the nearest road and computes the fastest route
(ties broken by distance) on the contraction hierarchy.
pairs: draws random pairs of points on the roads (uniformly along them) and
prints their route time and distance as CSV, for comparisons with other
engines; with --geometry, also the route shape (polyline, 6 decimals, as
OSRM's polyline6).
check: routes random pairs of points with the contraction hierarchy and with
the reference Dijkstra on the turn graph, compares the costs and times both.
points: draws random points on the roads, as CSV (lat,lon).
matrix: times and distances from every source to every target (CSV files of
lat,lon lines; the targets are the sources if not given). Written as JSON
to the standard output, or to --out: JSON if the name ends in .json, the
binary format of routefr otherwise. Timings go to the standard error. With
--check, every cell is compared with the route computed alone.
isochrone: the areas reachable from a point within each time limit
(default 15,30,60 minutes), as GeoJSON polygons on a grid of --cell meters
(default 100), to the standard output or to --out; --html draws them with
the roads reached, in a page with no outside resource. With --points, times
every step from each point of the file, for each limit; with --check, also
compares the time to each other point with its route.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["import", input, output] => import(input, output),
        ["info", graph] => info(graph),
        ["route", graph, from, to] => route(graph, from, to, None),
        ["route", graph, from, to, "--geojson", out] => route(graph, from, to, Some(out)),
        ["pairs", graph, count, options @ ..] => pairs(graph, count, options),
        ["check", graph, count, options @ ..] => check(graph, count, options),
        ["points", graph, count, options @ ..] => points(graph, count, options),
        ["matrix", graph, options @ ..] => matrix(graph, options),
        ["isochrone", graph, options @ ..] => isochrone(graph, options),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn import(input: &str, output: &str) -> Result<()> {
    let start = Instant::now();
    let roads = read_roads(input)?;
    let read_time = start.elapsed();

    let start = Instant::now();
    // The roads read are freed before the contraction, which needs the
    // most memory.
    let prepared = prepare_road_graph(&roads)?;
    let skipped_restrictions = roads.skipped_restrictions;
    drop(roads);
    let built = prepared.contract()?;
    let build_time = start.elapsed();
    let ch = built.graph.ch();

    let start = Instant::now();
    built.graph.save(output)?;
    let save_time = start.elapsed();

    let s = &built.stats;
    let size = std::fs::metadata(output)?.len();
    eprintln!("ways kept by the car profile: {}", s.ways);
    eprintln!(
        "OSM nodes on those ways:      {} ({} missing from the extract, {} barriers)",
        s.way_nodes, s.missing_nodes, s.blocked_nodes
    );
    eprintln!("graph nodes before SCC:       {}", s.nodes_before_scc);
    eprintln!(
        "strongly connected comps:     {} (largest holds {:.2} % of road nodes)",
        s.components,
        100.0 * s.largest_component_share
    );
    eprintln!(
        "final graph:                  {} nodes, {} edges, {} geometry points, {} ferry links",
        s.nodes, s.edges, s.geometry_points, s.ferry_links
    );
    eprintln!(
        "node penalties dropped:       {} (dead ends)",
        built.penalty_free.len()
    );
    let t = &s.turns;
    eprintln!(
        "turn restrictions:            {} applied, of {} read ({} relations unusable)",
        s.restrictions_applied, s.restrictions, skipped_restrictions
    );
    eprintln!(
        "turn graph:                   {} states ({} restriction copies), {} turns",
        t.states, t.copies, t.turns
    );
    eprintln!(
        "turn graph components:        {} (largest holds {:.2} % of {} states)",
        t.components,
        100.0 * t.largest_component_share,
        t.states_before_scc,
    );
    eprintln!(
        "states outside it:            {} start only, {} end only; {} edges left without state",
        t.start_only, t.end_only, t.edges_without_state
    );
    eprintln!(
        "contraction hierarchy:        {} edges, {} of them shortcuts",
        ch.edges().len(),
        ch.num_shortcuts()
    );
    eprintln!(
        "file:                         {output} ({:.1} MB)",
        size as f64 / 1e6
    );
    eprintln!(
        "time:                         read {:.2} s, build {:.2} s, save {:.2} s",
        read_time.as_secs_f64(),
        build_time.as_secs_f64(),
        save_time.as_secs_f64()
    );
    Ok(())
}

fn load(path: &str) -> Result<RoadGraph> {
    Ok(RoadGraph::load(path).map_err(|e| format!("{path}: {e}"))?)
}

fn info(path: &str) -> Result<()> {
    let start = Instant::now();
    let g = load(path)?;
    println!("nodes: {}", g.graph().num_nodes());
    println!("edges: {}", g.graph().num_edges());
    println!("turn states: {}", g.turns().graph().num_nodes());
    println!("turns: {}", g.turns().graph().num_edges());
    println!(
        "contraction hierarchy: {} edges, {} shortcuts",
        g.ch().edges().len(),
        g.ch().num_shortcuts()
    );
    println!("loaded in {:.3} s", start.elapsed().as_secs_f64());
    Ok(())
}

fn parse_coord(s: &str) -> Result<Coord> {
    let (lat, lon) = s
        .split_once(',')
        .ok_or_else(|| format!("expected lat,lon, got {s:?}"))?;
    let (lat, lon): (f64, f64) = (lat.trim().parse()?, lon.trim().parse()?);
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err(format!("coordinate out of range: {s}").into());
    }
    Ok(Coord::from_degrees(lat, lon))
}

fn route(path: &str, from: &str, to: &str, geojson: Option<&str>) -> Result<()> {
    let g = load(path)?;
    let start = Instant::now();
    let mut router = Router::new(&g);
    let setup = start.elapsed();
    let start = Instant::now();
    let route = router
        .route(parse_coord(from)?, parse_coord(to)?)
        .ok_or("no route")?;
    let elapsed = start.elapsed();
    println!(
        "start snapped {:.1} m away, end {:.1} m away",
        route.source.distance_m, route.target.distance_m
    );
    let cost = route.cost;
    let secs = cost.time_ms as f64 / 1000.0;
    println!(
        "time: {:.0} min {:02.0} s ({} ms)",
        (secs / 60.0).floor(),
        secs % 60.0,
        cost.time_ms
    );
    println!(
        "distance: {:.2} km ({} m)",
        cost.distance_m as f64 / 1000.0,
        cost.distance_m
    );
    println!(
        "{} road pieces; snapping and route in {:.2} ms (index built in {:.0} ms)",
        route.edges.len(),
        elapsed.as_secs_f64() * 1000.0,
        setup.as_secs_f64() * 1000.0
    );

    if let Some(out) = geojson {
        std::fs::write(out, line_geojson(&route.geometry))?;
        println!("geometry written to {out}");
    }
    Ok(())
}

/// Random points on the roads of a graph, uniformly along them
/// (xorshift64*).
struct RoadPoints<'g> {
    graph: &'g RoadGraph,
    /// Segments as (link, segment), with their cumulative length.
    segments: Vec<(u32, u32)>,
    cumulative_m: Vec<f64>,
    state: u64,
}

impl<'g> RoadPoints<'g> {
    fn new(graph: &'g RoadGraph, seed: u64) -> Self {
        let (mut segments, mut cumulative_m, mut total) = (Vec::new(), Vec::new(), 0.0);
        for link in 0..graph.num_links() as u32 {
            if graph.is_ferry(link) {
                continue;
            }
            for k in 0..=graph.link_points(link).0.len() as u32 {
                total += graph
                    .link_point(link, k)
                    .distance_m(graph.link_point(link, k + 1));
                segments.push((link, k));
                cumulative_m.push(total);
            }
        }
        Self {
            graph,
            segments,
            cumulative_m,
            // The state must not be zero.
            state: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
        }
    }

    /// Uniform in `[0, 1)`.
    fn uniform(&mut self) -> f64 {
        self.state ^= self.state >> 12;
        self.state ^= self.state << 25;
        self.state ^= self.state >> 27;
        (self.state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn next_point(&mut self) -> Result<Coord> {
        let total = *self.cumulative_m.last().ok_or("the graph is empty")?;
        let at = self.uniform() * total;
        let i = self
            .cumulative_m
            .partition_point(|&c| c <= at)
            .min(self.segments.len() - 1);
        let (link, k) = self.segments[i];
        let (p, q) = (
            self.graph.link_point(link, k),
            self.graph.link_point(link, k + 1),
        );
        let t = self.uniform();
        Ok(Coord::from_degrees(
            p.lat() + t * (q.lat() - p.lat()),
            p.lon() + t * (q.lon() - p.lon()),
        ))
    }
}

/// Parses `--seed <n>` and, if `allow_geometry`, `--geometry`.
fn options(args: &[&str], allow_geometry: bool) -> Result<(u64, bool)> {
    let (mut seed, mut geometry) = (1, false);
    let mut rest = args;
    while let Some((&first, tail)) = rest.split_first() {
        match (first, tail) {
            ("--seed", [n, more @ ..]) => {
                seed = n.parse()?;
                rest = more;
            }
            ("--geometry", more) if allow_geometry => {
                geometry = true;
                rest = more;
            }
            _ => return Err(format!("unexpected argument {first:?}\n{USAGE}").into()),
        }
    }
    Ok((seed, geometry))
}

fn line_geojson(points: &[Coord]) -> String {
    format!(
        r#"{{"type":"Feature","properties":{{}},"geometry":{}}}"#,
        output::line_string(points)
    ) + "\n"
}

fn pairs(path: &str, count: &str, args: &[&str]) -> Result<()> {
    let (seed, geometry) = options(args, true)?;
    let g = load(path)?;
    let count: usize = count.parse()?;
    let mut router = Router::new(&g);
    let mut points = RoadPoints::new(&g, seed);
    let geometry_column = if geometry { ",geometry" } else { "" };
    println!("id,src_lat,src_lon,dst_lat,dst_lon,time_ms,distance_m{geometry_column}");
    for id in 0..count {
        let (a, b) = (points.next_point()?, points.next_point()?);
        let route = router
            .route(a, b)
            .ok_or("no route: the turn graph is not connected")?;
        let shape = if geometry {
            format!(",{}", output::polyline6(&route.geometry))
        } else {
            String::new()
        };
        println!(
            "{id},{:.7},{:.7},{:.7},{:.7},{},{}{shape}",
            a.lat(),
            a.lon(),
            b.lat(),
            b.lon(),
            route.cost.time_ms,
            route.cost.distance_m
        );
    }
    Ok(())
}

fn check(path: &str, count: &str, args: &[&str]) -> Result<()> {
    let (seed, _) = options(args, false)?;
    let start = Instant::now();
    let g = load(path)?;
    let load_time = start.elapsed();
    let start = Instant::now();
    let mut router = Router::new(&g);
    let setup = start.elapsed();
    let count: usize = count.parse()?;
    let mut points = RoadPoints::new(&g, seed);

    let mut times: [Vec<Duration>; 4] = Default::default();
    let (mut mismatches, mut same_point) = (0, 0);
    for _ in 0..count {
        let (a, b) = (points.next_point()?, points.next_point()?);
        let start = Instant::now();
        let source = router.snap_source(a).ok_or("no road to start on")?;
        let target = router.snap_target(b).ok_or("no road to end on")?;
        times[0].push(start.elapsed());

        let start = Instant::now();
        let search = router.search(source, target);
        if search.same_point() {
            same_point += 1;
            continue;
        }
        let found = router.shortest_path_cost(&search);
        times[1].push(start.elapsed());

        let start = Instant::now();
        let full = router.route_between(source, target);
        times[2].push(start.elapsed());

        let start = Instant::now();
        let expected = dijkstra::shortest_path(g.turns().graph(), &search.sources, &search.targets)
            .map(|p| search.route_cost(p.cost));
        times[3].push(start.elapsed());

        if found != expected || full.map(|r| r.cost) != expected {
            mismatches += 1;
            if mismatches <= 10 {
                eprintln!(
                    "mismatch from {a:?} to {b:?}: hierarchy {found:?}, Dijkstra {expected:?}"
                );
            }
        }
    }
    println!(
        "graph loaded in {:.2} s, snapping index and query state built in {:.2} s",
        load_time.as_secs_f64(),
        setup.as_secs_f64()
    );
    println!(
        "{count} routes between random points on the roads (seed {seed}), {same_point} empty (both points the same)"
    );
    println!("differences with the reference Dijkstra: {mismatches}");
    let names = [
        "snapping both points",
        "hierarchy, cost only",
        "hierarchy, full route",
        "reference Dijkstra",
    ];
    for (name, times) in names.iter().zip(&mut times) {
        times.sort_unstable();
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let mean = times.iter().map(|&d| ms(d)).sum::<f64>() / times.len().max(1) as f64;
        let at = |q: f64| {
            let i = ((times.len() as f64 - 1.0) * q).round() as usize;
            times.get(i).map_or(0.0, |&d| ms(d))
        };
        println!(
            "{name:<22} mean {mean:.3} ms, median {:.3} ms, p99 {:.3} ms, max {:.3} ms",
            at(0.5),
            at(0.99),
            at(1.0)
        );
    }
    if mismatches > 0 {
        return Err(format!("{mismatches} routes differ from the reference").into());
    }
    Ok(())
}

fn points(path: &str, count: &str, args: &[&str]) -> Result<()> {
    let (seed, _) = options(args, false)?;
    let g = load(path)?;
    let count: usize = count.parse()?;
    let mut points = RoadPoints::new(&g, seed);
    let mut out = BufWriter::new(std::io::stdout().lock());
    writeln!(out, "lat,lon")?;
    for _ in 0..count {
        let p = points.next_point()?;
        writeln!(out, "{:.7},{:.7}", p.lat(), p.lon())?;
    }
    out.flush()?;
    Ok(())
}

/// Points of a CSV file: `lat,lon` first on each line (more columns are
/// ignored), with an optional header line.
fn read_points(path: &str) -> Result<Vec<Coord>> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let mut points = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split(',');
        let pair = format!(
            "{},{}",
            fields.next().unwrap_or(""),
            fields.next().unwrap_or("")
        );
        match parse_coord(&pair) {
            Ok(c) => points.push(c),
            Err(_) if i == 0 => {} // header
            Err(e) => return Err(format!("{path}, line {}: {e}", i + 1).into()),
        }
    }
    Ok(points)
}

fn matrix(path: &str, args: &[&str]) -> Result<()> {
    let mut files = Vec::new();
    let (mut out, mut check) = (None, false);
    let mut threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut rest = args;
    while let Some((&first, tail)) = rest.split_first() {
        rest = match (first, tail) {
            ("--out", [file, more @ ..]) => {
                out = Some(*file);
                more
            }
            ("--threads", [n, more @ ..]) => {
                threads = n.parse()?;
                more
            }
            ("--check", more) => {
                check = true;
                more
            }
            (file, more) if !file.starts_with("--") && files.len() < 2 => {
                files.push(file);
                more
            }
            _ => return Err(format!("unexpected argument {first:?}\n{USAGE}").into()),
        };
    }
    let [sources_file, targets_file @ ..] = files.as_slice() else {
        return Err(format!("matrix needs a file of sources\n{USAGE}").into());
    };

    let start = Instant::now();
    let g = load(path)?;
    let load_time = start.elapsed();
    let start = Instant::now();
    let mut router = Router::new(&g);
    let setup = start.elapsed();

    let start = Instant::now();
    let source_points = read_points(sources_file)?;
    let target_points = match targets_file.first() {
        Some(file) => read_points(file)?,
        None => source_points.clone(),
    };
    let read_time = start.elapsed();

    let start = Instant::now();
    let snap = |points: &[Coord], source: bool| -> Result<Vec<Snapped>> {
        points
            .iter()
            .map(|&c| {
                let snapped = if source {
                    router.snap_source(c)
                } else {
                    router.snap_target(c)
                };
                snapped.ok_or_else(|| "the graph has no road".into())
            })
            .collect()
    };
    let sources = snap(&source_points, true)?;
    let targets = snap(&target_points, false)?;
    let snap_time = start.elapsed();

    let start = Instant::now();
    let m = router.matrix(&sources, &targets, threads);
    let matrix_time = start.elapsed();

    let start = Instant::now();
    match out {
        Some(file) => {
            let mut w = BufWriter::new(File::create(file).map_err(|e| format!("{file}: {e}"))?);
            if file.ends_with(".json") {
                output::write_matrix_json(
                    &mut w,
                    &m,
                    &source_points,
                    &sources,
                    &target_points,
                    &targets,
                )?;
            } else {
                write_matrix(&m, &mut w)?;
            }
            w.flush()?;
        }
        None => {
            let mut w = BufWriter::new(std::io::stdout().lock());
            output::write_matrix_json(
                &mut w,
                &m,
                &source_points,
                &sources,
                &target_points,
                &targets,
            )?;
            w.flush()?;
        }
    }
    let write_time = start.elapsed();

    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    eprintln!(
        "graph loaded in {:.0} ms, snapping index and query state built in {:.0} ms",
        ms(load_time),
        ms(setup)
    );
    eprintln!(
        "{} sources x {} targets: points read in {:.1} ms, snapped in {:.1} ms, \
         matrix in {:.1} ms ({threads} threads), written in {:.1} ms",
        m.rows(),
        m.cols(),
        ms(read_time),
        ms(snap_time),
        ms(matrix_time),
        ms(write_time)
    );
    if check {
        let start = Instant::now();
        let mut differences = 0;
        for (i, &s) in sources.iter().enumerate() {
            for (j, &t) in targets.iter().enumerate() {
                let alone = router.route_between(s, t).map(|r| r.cost);
                if m.get(i, j) != alone {
                    differences += 1;
                    if differences <= 10 {
                        eprintln!("cell ({i}, {j}): matrix {:?}, route {alone:?}", m.get(i, j));
                    }
                }
            }
        }
        eprintln!(
            "check: {} cells against routes computed alone ({:.0} ms): {differences} differences",
            m.rows() * m.cols(),
            ms(start.elapsed())
        );
        if differences > 0 {
            return Err(format!("{differences} cells differ from the routes").into());
        }
    }
    Ok(())
}

/// Options of the isochrone command.
struct IsochroneOptions<'a> {
    point: Option<&'a str>,
    points: Option<&'a str>,
    minutes: Vec<u64>,
    cell_m: f64,
    out: Option<&'a str>,
    html: Option<&'a str>,
    check: bool,
}

fn isochrone_options<'a>(args: &[&'a str]) -> Result<IsochroneOptions<'a>> {
    let mut o = IsochroneOptions {
        point: None,
        points: None,
        minutes: vec![15, 30, 60],
        cell_m: 100.0,
        out: None,
        html: None,
        check: false,
    };
    let mut rest = args;
    while let Some((&first, tail)) = rest.split_first() {
        rest = match (first, tail) {
            ("--minutes", [m, more @ ..]) => {
                o.minutes = m
                    .split(',')
                    .map(|x| x.trim().parse::<u64>())
                    .collect::<std::result::Result<_, _>>()?;
                o.minutes.sort_unstable();
                o.minutes.dedup();
                more
            }
            ("--cell", [m, more @ ..]) => {
                o.cell_m = m.parse()?;
                if o.cell_m.is_nan() || o.cell_m < 1.0 {
                    return Err("--cell must be at least 1 meter".into());
                }
                more
            }
            ("--out", [file, more @ ..]) => {
                o.out = Some(*file);
                more
            }
            ("--html", [file, more @ ..]) => {
                o.html = Some(*file);
                more
            }
            ("--points", [file, more @ ..]) => {
                o.points = Some(*file);
                more
            }
            ("--check", more) => {
                o.check = true;
                more
            }
            (point, more) if !point.starts_with("--") && o.point.is_none() => {
                o.point = Some(point);
                more
            }
            _ => return Err(format!("unexpected argument {first:?}\n{USAGE}").into()),
        };
    }
    if o.minutes.is_empty() {
        return Err("--minutes needs at least one limit".into());
    }
    match (o.point, o.points) {
        (Some(_), None) if !o.check => Ok(o),
        (None, Some(_)) if o.out.is_none() && o.html.is_none() => Ok(o),
        _ => Err(format!("isochrone takes a point, or --points\n{USAGE}").into()),
    }
}

fn isochrone(path: &str, args: &[&str]) -> Result<()> {
    let o = isochrone_options(args)?;
    let g = load(path)?;
    let mut router = Router::new(&g);
    if let Some(file) = o.points {
        return isochrone_bench(&mut router, file, &o);
    }
    let c = parse_coord(o.point.expect("checked by the options"))?;
    let limits: Vec<u64> = o.minutes.iter().map(|m| m * 60_000).collect();
    let max = *limits.last().expect("checked by the options");

    let start = Instant::now();
    let source = router.snap_source(c).ok_or("the graph has no road")?;
    let snap_time = start.elapsed();
    let start = Instant::now();
    let reach = router.reach(source, max);
    let reach_time = start.elapsed();
    let start = Instant::now();
    let grid = ReachGrid::new(&g, &reach, o.cell_m);
    let grid_time = start.elapsed();
    eprintln!(
        "snapped {:.1} m from the point in {:.1} ms; {} min: {} states, {} road parts in {:.1} ms; \
         grid of {} x {} vertices ({} samples) in {:.1} ms",
        source.distance_m,
        ms(snap_time),
        o.minutes.last().unwrap(),
        reach.states,
        reach.edges.len(),
        ms(reach_time),
        grid.grid.nx,
        grid.grid.ny,
        grid.samples,
        ms(grid_time)
    );
    let mut isochrones = Vec::new();
    for (&limit, minutes) in limits.iter().zip(&o.minutes) {
        let start = Instant::now();
        let iso = grid.isochrone(limit);
        let points: usize = iso
            .polygons
            .iter()
            .map(|(outer, holes)| outer.len() + holes.iter().map(Vec::len).sum::<usize>())
            .sum();
        let holes: usize = iso.polygons.iter().map(|(_, h)| h.len()).sum();
        eprintln!(
            "{minutes} min: {} polygons, {holes} holes, {points} points in {:.1} ms",
            iso.polygons.len(),
            ms(start.elapsed())
        );
        isochrones.push(iso);
    }

    let json = output::isochrone_geojson(&source, &isochrones);
    match o.out {
        Some(file) => std::fs::write(file, json).map_err(|e| format!("{file}: {e}"))?,
        None => println!("{json}"),
    }
    if let Some(file) = o.html {
        let page = isochrone_html(&g, &reach, &grid, &isochrones, o.cell_m);
        std::fs::write(file, page).map_err(|e| format!("{file}: {e}"))?;
    }
    Ok(())
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

/// GeoJSON of isochrones, largest limit first, and of the point.
/// A page drawing the isochrones, the roads reached (colored by time) and
/// the other roads around, on the flat map of the grid. Self-contained: no
/// map tiles or scripts from elsewhere.
fn isochrone_html(
    g: &RoadGraph,
    reach: &Reach,
    grid: &ReachGrid,
    isochrones: &[Isochrone],
    cell_m: f64,
) -> String {
    let plane = &grid.plane;
    let (x0, y0) = grid.grid.origin;
    let (x1, y1) = (
        x0 + grid.grid.nx as f64 * cell_m,
        y0 + grid.grid.ny as f64 * cell_m,
    );
    let inside = |(x, y): (f64, f64)| x >= x0 && x <= x1 && y >= y0 && y <= y1;
    // Lines are simplified to a tenth of a cell: invisible at the scale of
    // the whole area, and it keeps pages of an hour's reach small.
    let tolerance = cell_m / 10.0;
    let flat = |points: &[(f64, f64)]| deltas(&simplify(points, tolerance));
    // Roads reached, in pieces colored by the first limit their end is
    // within: [x, y, x, y...] in meters, at the points of the roads only
    // (an infinite step). Links reached whole are not drawn again below.
    let limits: Vec<u64> = isochrones.iter().map(|iso| iso.limit_ms).collect();
    let mut bands: Vec<Vec<String>> = vec![Vec::new(); limits.len()];
    let mut whole = vec![false; g.num_links()];
    for (run, r) in reached_roads(g, reach, plane, f64::INFINITY)
        .iter()
        .zip(&reach.edges)
    {
        let mut piece: Vec<(f64, f64)> = Vec::new();
        let mut current = None;
        for pair in run.windows(2) {
            let band = limits.iter().position(|&l| pair[1].time_ms <= l);
            if band != current && !piece.is_empty() {
                if let Some(k) = current {
                    bands[k].push(flat(&piece));
                }
                piece.clear();
            }
            if piece.is_empty() {
                piece.push((pair[0].x, pair[0].y));
            }
            piece.push((pair[1].x, pair[1].y));
            current = band;
        }
        if let (Some(k), false) = (current, piece.is_empty()) {
            bands[k].push(flat(&piece));
        }
        if run.last().is_some_and(|s| s.time_ms <= reach.limit_ms) {
            whole[g.edge_link(r.edge as usize).0 as usize] = true;
        }
    }
    let runs: Vec<String> = bands.iter().map(|b| format!("[{}]", b.join(","))).collect();
    let runs = runs.join(",");
    // Other links with a point in the grid.
    let mut roads = String::new();
    for link in 0..g.num_links() as u32 {
        if whole[link as usize] {
            continue;
        }
        let n = g.link_points(link).0.len() as u32 + 2;
        let points: Vec<(f64, f64)> = (0..n).map(|k| plane.to_xy(g.link_point(link, k))).collect();
        if points.iter().any(|&p| inside(p)) {
            let _ = write!(roads, "{},", flat(&points));
        }
    }
    let mut areas = String::new();
    for iso in isochrones {
        let polygons: Vec<String> = iso
            .polygons
            .iter()
            .map(|(outer, holes)| {
                let rings: Vec<String> = std::iter::once(outer)
                    .chain(holes)
                    .map(|r| deltas(&r.iter().map(|&c| plane.to_xy(c)).collect::<Vec<_>>()))
                    .collect();
                format!("[{}]", rings.join(","))
            })
            .collect();
        let _ = write!(
            areas,
            "{{\"s\":{},\"polygons\":[{}]}},",
            iso.limit_ms / 1000,
            polygons.join(",")
        );
    }
    let source = reach.source.coord;
    let data = format!(
        "{{\"source\":[{:.7},{:.7}],\"cell\":{cell_m},\"box\":[{x0:.0},{y0:.0},{x1:.0},{y1:.0}],\
         \"roads\":[{}],\"runs\":[{}],\"areas\":[{}]}}",
        source.lat(),
        source.lon(),
        roads.trim_end_matches(','),
        runs,
        areas.trim_end_matches(',')
    );
    ISOCHRONE_PAGE.replace("/*DATA*/null", &data)
}

/// `[x, y, dx, dy, dx, dy...]` in whole meters: the first point, then the
/// step to each next one.
fn deltas(points: &[(f64, f64)]) -> String {
    let mut out = String::from("[");
    let mut previous = (0i64, 0i64);
    for (k, &(x, y)) in points.iter().enumerate() {
        let p = (x.round() as i64, y.round() as i64);
        let sep = if k == 0 { "" } else { "," };
        let _ = write!(out, "{sep}{},{}", p.0 - previous.0, p.1 - previous.1);
        previous = p;
    }
    out.push(']');
    out
}

/// The points of `line` that keep it within `tolerance` of itself
/// (Douglas-Peucker), ends included.
fn simplify(line: &[(f64, f64)], tolerance: f64) -> Vec<(f64, f64)> {
    if line.len() < 3 {
        return line.to_vec();
    }
    let mut keep = vec![false; line.len()];
    keep[0] = true;
    keep[line.len() - 1] = true;
    let mut stack = vec![(0, line.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        let (p, q) = (line[a], line[b]);
        let (dx, dy) = (q.0 - p.0, q.1 - p.1);
        let length = dx.hypot(dy);
        let distance = |r: (f64, f64)| {
            if length == 0.0 {
                (r.0 - p.0).hypot(r.1 - p.1)
            } else {
                ((r.0 - p.0) * dy - (r.1 - p.1) * dx).abs() / length
            }
        };
        let farthest = (a + 1..b).max_by(|&i, &j| distance(line[i]).total_cmp(&distance(line[j])));
        if let Some(k) = farthest.filter(|&k| distance(line[k]) > tolerance) {
            keep[k] = true;
            stack.push((a, k));
            stack.push((k, b));
        }
    }
    line.iter()
        .zip(&keep)
        .filter(|&(_, &k)| k)
        .map(|(&p, _)| p)
        .collect()
}

const ISOCHRONE_PAGE: &str = include_str!("isochrone_page.html");

/// Times every step of isochrones from each point of `file`, for each
/// limit; with `check`, compares times read from the area reached with
/// routes to the other points.
fn isochrone_bench(router: &mut Router, file: &str, o: &IsochroneOptions) -> Result<()> {
    let g = router.graph();
    let coords = read_points(file)?;
    let sources: Vec<Snapped> = coords
        .iter()
        .map(|&c| router.snap_source(c).ok_or("the graph has no road"))
        .collect::<std::result::Result<_, _>>()?;
    let targets: Vec<Snapped> = if o.check {
        coords
            .iter()
            .map(|&c| router.snap_target(c).ok_or("the graph has no road"))
            .collect::<std::result::Result<_, _>>()?
    } else {
        Vec::new()
    };
    println!(
        "{} points, grid of {} m; times in ms: median, 90th percentile, max",
        sources.len(),
        o.cell_m
    );
    // PHAST lays the hierarchy out on first use: time it apart.
    let start = Instant::now();
    router.reach_with(sources[0], 0, ReachSearch::Phast);
    println!("PHAST layout (once): {:.1} ms", ms(start.elapsed()));
    let quantiles = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
        format!("{:8.1} {:8.1} {:8.1}", at(0.5), at(0.9), at(1.0))
    };
    let (mut compared, mut differences) = (0usize, 0usize);
    for &minutes in &o.minutes {
        let limit = minutes * 60_000;
        let (mut search, mut grid_t, mut contour_t, mut total) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut search_phast = Vec::new();
        let mut phast_differs = 0;
        // The searches alone, from the state of the edge each point is on.
        let (mut bare_dijkstra, mut bare_phast) = (Vec::new(), Vec::new());
        let mut bounded = BoundedSearch::new(g.turns().graph());
        let mut phast = Phast::new(g.ch());
        let (mut states, mut points) = (Vec::new(), Vec::new());
        for (i, &source) in sources.iter().enumerate() {
            let start = Instant::now();
            let reach = router.reach(source, limit);
            let t1 = start.elapsed();
            let grid = ReachGrid::new(g, &reach, o.cell_m);
            let t2 = start.elapsed();
            let iso = grid.isochrone(limit);
            let t3 = start.elapsed();
            let phast_start = Instant::now();
            let by_phast = router.reach_with(source, limit, ReachSearch::Phast);
            search_phast.push(ms(phast_start.elapsed()));
            phast_differs += usize::from(by_phast != reach);
            let state = g
                .link_edges(source.link)
                .into_iter()
                .flatten()
                .find_map(|e| g.turns().edge_state(e));
            if let Some(state) = state {
                let start = Instant::now();
                bounded.run(&[(state, Cost::ZERO)], limit);
                bare_dijkstra.push(ms(start.elapsed()));
                let start = Instant::now();
                phast.run(&[(state, Cost::ZERO)]);
                bare_phast.push(ms(start.elapsed()));
            }
            search.push(ms(t1));
            grid_t.push(ms(t2 - t1));
            contour_t.push(ms(t3 - t2));
            total.push(ms(t3));
            states.push(reach.states as f64);
            points.push(
                iso.polygons
                    .iter()
                    .map(|(outer, holes)| outer.len() + holes.iter().map(Vec::len).sum::<usize>())
                    .sum::<usize>() as f64,
            );
            for (j, t) in targets.iter().enumerate() {
                if i == j {
                    continue;
                }
                let expected = router
                    .route_between(source, *t)
                    .map(|r| r.cost.time_ms)
                    .filter(|&time| time <= limit);
                if router.time_at(&reach, t) != expected {
                    differences += 1;
                    if differences <= 10 {
                        eprintln!(
                            "{minutes} min, point {i} -> {j}: reach {:?}, route {expected:?}",
                            router.time_at(&reach, t)
                        );
                    }
                }
                compared += 1;
            }
        }
        println!("{minutes} min:");
        println!("  search (bounded Dijkstra) {}", quantiles(search));
        println!(
            "  search (PHAST)            {}  ({phast_differs} results differ)",
            quantiles(search_phast)
        );
        println!("    Dijkstra alone          {}", quantiles(bare_dijkstra));
        println!("    PHAST alone             {}", quantiles(bare_phast));
        println!("  grid                      {}", quantiles(grid_t));
        println!("  polygons                  {}", quantiles(contour_t));
        println!("  total                     {}", quantiles(total));
        println!("  states settled  {}", quantiles(states));
        println!("  polygon points  {}", quantiles(points));
    }
    if o.check {
        println!("check: {compared} times against routes, {differences} differences");
    }
    Ok(())
}
