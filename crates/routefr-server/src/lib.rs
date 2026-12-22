//! HTTP API of routefr on one graph, loaded once: routes, matrices,
//! isochrones and snapping, with a debug page (D20).
//!
//! Positions are longitude first everywhere, as in GeoJSON and OSRM:
//! `lon,lat` in URLs, `[lon, lat]` in JSON. Times are in milliseconds,
//! distances in meters.
//!
//! - `GET /route?from=lon,lat&to=lon,lat[&geometry=geojson|polyline6|none]`
//! - `POST /matrix` with `{"sources": [[lon, lat], ...], "targets": [...]}`
//!   (the targets are the sources if absent): JSON, or the binary format of
//!   D6 with `Accept: application/octet-stream`
//! - `GET /isochrone?point=lon,lat[&minutes=15,30,60][&cell=100]`: GeoJSON
//! - `GET /snap?point=lon,lat`: where the point is snapped as a start and
//!   as an end
//! - `GET /geocode?q=...[&limit=5][&autocomplete=true]`: addresses of the
//!   BAN matching a free text, best first (D24)
//! - `POST /geocode` with `{"queries": ["...", ...], "limit": 1}`: many at
//!   once, on `matrix_threads` threads
//! - `GET /reverse?point=lon,lat[&limit=1]`: the nearest house numbers
//! - `GET /info`: the graph and the limits of the server
//! - `GET /`: the debug page
//!
//! Errors are JSON: `{"code": "...", "message": "..."}`. Every answer gives
//! its computing time in a `Server-Timing` header (`compute;dur=<ms>`), and
//! isochrones the search used (`search;desc=dijkstra` or `phast`).
//!
//! Geocoding needs an address index (`Service::with_geocoder`); without
//! one, its endpoints answer `501 NoGeocoder`.
//!
//! Requests are computed off the async threads, on a pool of [`Router`]s
//! that share one [`RouterIndex`]: at most `workers` at a time, and among
//! them at most `isochrones` isochrones, the longest requests and the
//! largest in memory, so that they leave routers to routes and matrices.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router as Routes};
use routefr_geocode::{Found, Geocoder};
use routefr_osm::{
    Coord, ReachGrid, ReachSearch, RoadGraph, Route, Router, RouterIndex, Snapped, output,
    write_matrix,
};
use serde::Deserialize;
use tokio::sync::Semaphore;

const JSON: &str = "application/json";
const GEOJSON: &str = "application/geo+json";
const BINARY: &str = "application/octet-stream";
const PAGE: &str = include_str!("page.html");

/// Isochrone limits when none are given, in minutes.
pub const DEFAULT_MINUTES: [u64; 3] = [15, 30, 60];
/// Isochrone grid cell when none is given, in meters.
pub const DEFAULT_CELL_M: f64 = 100.0;
/// Largest isochrone grid cell, in meters.
pub const MAX_CELL_M: f64 = 2_000.0;
/// Most isochrone limits in one request.
pub const MAX_LIMITS: usize = 10;
/// Most results of one geocoding query.
pub const MAX_GEOCODE_RESULTS: usize = 50;

/// Limits and resources of a server.
#[derive(Debug, Clone)]
pub struct Config {
    /// Requests computed at the same time, each on its own router.
    pub workers: usize,
    /// Isochrones computed at the same time, among the `workers`: a
    /// two-hour isochrone of France takes seconds and hundreds of
    /// megabytes.
    pub isochrones: usize,
    /// Threads of each matrix.
    pub matrix_threads: usize,
    /// Largest matrix, in cells.
    pub max_matrix_cells: usize,
    /// Points farther than this from any road are refused, in meters.
    pub max_snap_m: f64,
    /// Longest isochrone limit, in minutes.
    pub max_isochrone_minutes: u64,
    /// Smallest isochrone grid cell, in meters: it bounds the grid's size.
    pub min_isochrone_cell_m: f64,
    /// Isochrones whose longest limit is at least this many minutes are
    /// searched with PHAST (D19), the others with a bounded Dijkstra;
    /// `None`: never PHAST.
    pub phast_from_minutes: Option<u64>,
    /// Most addresses in one `POST /geocode`.
    pub max_geocode_queries: usize,
}

impl Default for Config {
    fn default() -> Self {
        let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
        Self {
            workers: cpus,
            isochrones: cpus.div_ceil(2),
            matrix_threads: cpus,
            max_matrix_cells: 25_000_000,
            max_snap_m: 5_000.0,
            max_isochrone_minutes: 120,
            min_isochrone_cell_m: 50.0,
            phast_from_minutes: None,
            max_geocode_queries: 10_000,
        }
    }
}

/// A graph served over HTTP: the graph, the routers' shared index and a
/// pool of routers.
pub struct Service {
    graph: &'static RoadGraph,
    index: Arc<RouterIndex>,
    routers: Mutex<Vec<Router<'static>>>,
    permits: Semaphore,
    isochrone_permits: Semaphore,
    config: Config,
    /// West, south, east, north, in degrees.
    bbox: [f64; 4],
    geocoder: Option<&'static Geocoder>,
}

impl Service {
    /// Serves `graph`, kept for the rest of the process. Builds the routers'
    /// index (a second on a region); routers are made as requests need
    /// them, up to `config.workers`.
    pub fn new(graph: RoadGraph, config: Config) -> Arc<Self> {
        Self::with_geocoder(graph, None, config)
    }

    /// [`Service::new`], with an address index for the geocoding endpoints.
    pub fn with_geocoder(
        graph: RoadGraph,
        geocoder: Option<Geocoder>,
        config: Config,
    ) -> Arc<Self> {
        let geocoder = geocoder.map(|g| &*Box::leak(Box::new(g)));
        let graph: &'static RoadGraph = Box::leak(Box::new(graph));
        // The roads, where points are snapped: not the ports abroad that
        // ferries alone reach.
        let mut bbox = [f64::INFINITY, f64::INFINITY, -f64::INFINITY, -f64::INFINITY];
        for link in 0..graph.num_links() as u32 {
            if graph.is_ferry(link) {
                continue;
            }
            let (a, b) = graph.link_nodes(link);
            for c in [graph.coord(a), graph.coord(b)] {
                // From the integers, so that the degrees print as stored.
                let (lon, lat) = (f64::from(c.lon_e7) / 1e7, f64::from(c.lat_e7) / 1e7);
                bbox[0] = bbox[0].min(lon);
                bbox[1] = bbox[1].min(lat);
                bbox[2] = bbox[2].max(lon);
                bbox[3] = bbox[3].max(lat);
            }
        }
        let workers = config.workers.max(1);
        let isochrones = config.isochrones.clamp(1, workers);
        Arc::new(Self {
            graph,
            index: Arc::new(RouterIndex::new(graph)),
            routers: Mutex::new(Vec::new()),
            permits: Semaphore::new(workers),
            isochrone_permits: Semaphore::new(isochrones),
            config: Config {
                workers,
                isochrones,
                ..config
            },
            bbox,
            geocoder,
        })
    }

    /// The graph served.
    pub fn graph(&self) -> &'static RoadGraph {
        self.graph
    }

    /// The limits and settings of the service.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Routers made so far and waiting for requests: at most `workers`.
    pub fn pooled_routers(&self) -> usize {
        self.routers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// The address index, if the service has one.
    pub fn geocoder(&self) -> Option<&'static Geocoder> {
        self.geocoder
    }

    /// The address index, or the error that there is none.
    fn need_geocoder(&self) -> Result<&'static Geocoder, ApiError> {
        self.geocoder.ok_or_else(|| ApiError {
            status: StatusCode::NOT_IMPLEMENTED,
            code: "NoGeocoder",
            message: "this server has no address index: start it with --geocode <index>".into(),
        })
    }

    /// Runs `f` on a blocking thread, once one of the `workers` permits is
    /// free, without a router. Gives the time `f` took.
    async fn run_plain<T, F>(self: &Arc<Self>, f: F) -> Result<(T, Duration), ApiError>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, ApiError> + Send + 'static,
    {
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| ApiError::internal("the server is shutting down"))?;
        tokio::task::spawn_blocking(move || {
            let start = Instant::now();
            f().map(|t| (t, start.elapsed()))
        })
        .await
        .map_err(|_| ApiError::internal("the computation failed"))?
    }

    /// A router on the graph, sharing the server's index.
    pub fn router(&self) -> Router<'static> {
        Router::with_index(self.graph, Arc::clone(&self.index))
    }

    /// Runs `f` on a router of the pool, on a blocking thread, once one of
    /// the `workers` permits is free. Gives the time `f` took.
    async fn run<T, F>(self: &Arc<Self>, f: F) -> Result<(T, Duration), ApiError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Router<'static>) -> Result<T, ApiError> + Send + 'static,
    {
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| ApiError::internal("the server is shutting down"))?;
        let service = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let pool = || {
                service
                    .routers
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
            };
            let popped = pool().pop();
            let mut router = popped.unwrap_or_else(|| service.router());
            let start = Instant::now();
            let out = f(&mut router);
            let elapsed = start.elapsed();
            pool().push(router);
            out.map(|t| (t, elapsed))
        })
        .await
        .map_err(|_| ApiError::internal("the computation failed"))?
    }
}

/// The routes of the API.
pub fn app(service: Arc<Service>) -> Routes {
    Routes::new()
        .route("/", get(page))
        .route("/info", get(info))
        .route("/snap", get(snap))
        .route("/route", get(route))
        .route("/matrix", post(matrix))
        .route("/isochrone", get(isochrone))
        .route("/geocode", get(geocode).post(geocode_many))
        .route("/reverse", get(reverse))
        .layer(DefaultBodyLimit::max(64 << 20))
        .with_state(service)
}

/// An error answer: `{"code": ..., "message": ...}`.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    fn invalid(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "InvalidInput",
            message: message.into(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "Internal",
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = serde_json::json!({ "code": self.code, "message": self.message });
        (
            self.status,
            [(header::CONTENT_TYPE, JSON)],
            body.to_string(),
        )
            .into_response()
    }
}

/// A successful answer, with its computing time.
fn reply(content_type: &'static str, body: impl Into<Body>, compute: Duration) -> Response {
    reply_with(content_type, body, compute, "")
}

/// [`reply`], with more `Server-Timing` entries (`, name;desc=...`).
fn reply_with(
    content_type: &'static str,
    body: impl Into<Body>,
    compute: Duration,
    timing: &str,
) -> Response {
    let mut response = ([(header::CONTENT_TYPE, content_type)], body.into()).into_response();
    let timing = format!("compute;dur={:.3}{timing}", compute.as_secs_f64() * 1000.0);
    if let Ok(value) = HeaderValue::from_str(&timing) {
        response.headers_mut().insert("server-timing", value);
    }
    response
}

/// Query parameters of every `GET` request; each takes the ones it needs.
#[derive(Debug, Default, Deserialize)]
struct Params {
    from: Option<String>,
    to: Option<String>,
    point: Option<String>,
    geometry: Option<String>,
    minutes: Option<String>,
    cell: Option<String>,
    q: Option<String>,
    limit: Option<String>,
    autocomplete: Option<String>,
}

fn params(query: Result<Query<Params>, QueryRejection>) -> Result<Params, ApiError> {
    query
        .map(|Query(p)| p)
        .map_err(|e| ApiError::invalid(e.body_text()))
}

fn required<'a>(value: &'a Option<String>, name: &str) -> Result<&'a str, ApiError> {
    value
        .as_deref()
        .ok_or_else(|| ApiError::invalid(format!("missing parameter {name} (lon,lat)")))
}

/// A position from its longitude and latitude in degrees.
fn position(lon: f64, lat: f64, name: &str) -> Result<Coord, ApiError> {
    if !(-180.0..=180.0).contains(&lon) || !(-90.0..=90.0).contains(&lat) {
        return Err(ApiError::invalid(format!(
            "{name}: longitude {lon} or latitude {lat} out of range"
        )));
    }
    Ok(Coord::from_degrees(lat, lon))
}

/// A position from `lon,lat`.
fn parse_position(s: &str, name: &str) -> Result<Coord, ApiError> {
    let invalid = || ApiError::invalid(format!("{name}: expected lon,lat, got {s:?}"));
    let (lon, lat) = s.split_once(',').ok_or_else(invalid)?;
    let lon: f64 = lon.trim().parse().map_err(|_| invalid())?;
    let lat: f64 = lat.trim().parse().map_err(|_| invalid())?;
    position(lon, lat, name)
}

/// Snaps `c` as a start or an end, within `max_m` of a road.
fn snap_point(
    router: &Router,
    c: Coord,
    as_source: bool,
    max_m: f64,
    name: &str,
) -> Result<Snapped, ApiError> {
    let snapped = if as_source {
        router.snap_source(c)
    } else {
        router.snap_target(c)
    };
    let snapped = snapped.ok_or_else(|| ApiError::invalid("the graph has no road"))?;
    if snapped.distance_m > max_m {
        return Err(ApiError {
            status: StatusCode::BAD_REQUEST,
            code: "TooFar",
            message: format!(
                "{name} is {:.0} m from the nearest road, more than the limit of {max_m:.0} m \
                 (positions are lon,lat)",
                snapped.distance_m
            ),
        });
    }
    Ok(snapped)
}

async fn page() -> Response {
    reply("text/html; charset=utf-8", PAGE, Duration::ZERO)
}

async fn info(State(service): State<Arc<Service>>) -> Response {
    let g = service.graph;
    let c = &service.config;
    let body = serde_json::json!({
        "nodes": g.graph().num_nodes(),
        "edges": g.graph().num_edges(),
        "states": g.turns().graph().num_nodes(),
        "ferry_links": g.ferry_links().len(),
        "bbox": service.bbox,
        "workers": c.workers,
        "isochrones": c.isochrones,
        "routers": service.pooled_routers(),
        "matrix_threads": c.matrix_threads,
        "max_matrix_cells": c.max_matrix_cells,
        "max_snap_m": c.max_snap_m,
        "max_isochrone_minutes": c.max_isochrone_minutes,
        "min_isochrone_cell_m": c.min_isochrone_cell_m,
        "phast_from_minutes": c.phast_from_minutes,
        "max_geocode_queries": c.max_geocode_queries,
        "geocoder": service.geocoder.map(|g| {
            let s = g.stats();
            serde_json::json!({
                "municipalities": s.municipalities,
                "streets": s.streets,
                "localities": s.localities,
                "housenumbers": s.numbers,
                "words": s.words,
            })
        }),
    });
    reply(JSON, body.to_string(), Duration::ZERO)
}

async fn snap(
    State(service): State<Arc<Service>>,
    query: Result<Query<Params>, QueryRejection>,
) -> Result<Response, ApiError> {
    let p = params(query)?;
    let point = parse_position(required(&p.point, "point")?, "point")?;
    let max_m = service.config.max_snap_m;
    let (body, compute) = service
        .run(move |router| {
            let source = snap_point(router, point, true, max_m, "point")?;
            let target = snap_point(router, point, false, max_m, "point")?;
            Ok(format!(
                r#"{{"source":{},"target":{}}}"#,
                output::snapped_point(&point, &source),
                output::snapped_point(&point, &target)
            ))
        })
        .await?;
    Ok(reply(JSON, body, compute))
}

/// How a route's geometry is given.
#[derive(Debug, Clone, Copy)]
enum Geometry {
    GeoJson,
    Polyline6,
    None,
}

async fn route(
    State(service): State<Arc<Service>>,
    query: Result<Query<Params>, QueryRejection>,
) -> Result<Response, ApiError> {
    let p = params(query)?;
    let from = parse_position(required(&p.from, "from")?, "from")?;
    let to = parse_position(required(&p.to, "to")?, "to")?;
    let geometry = match p.geometry.as_deref() {
        None | Some("geojson") => Geometry::GeoJson,
        Some("polyline6") => Geometry::Polyline6,
        Some("none") => Geometry::None,
        Some(other) => {
            return Err(ApiError::invalid(format!(
                "geometry: expected geojson, polyline6 or none, got {other:?}"
            )));
        }
    };
    let max_m = service.config.max_snap_m;
    let (body, compute) = service
        .run(move |router| {
            let source = snap_point(router, from, true, max_m, "from")?;
            let target = snap_point(router, to, false, max_m, "to")?;
            let route = router.route_between(source, target).ok_or(ApiError {
                status: StatusCode::NOT_FOUND,
                code: "NoRoute",
                message: "no route between these points".into(),
            })?;
            Ok(route_json(&route, from, to, geometry))
        })
        .await?;
    Ok(reply(JSON, body, compute))
}

/// `{"duration_ms":..,"distance_m":..,"source":..,"target":..,"geometry":..}`.
fn route_json(route: &Route, from: Coord, to: Coord, geometry: Geometry) -> String {
    let mut s = format!(
        r#"{{"duration_ms":{},"distance_m":{},"source":{},"target":{}"#,
        route.cost.time_ms,
        route.cost.distance_m,
        output::snapped_point(&from, &route.source),
        output::snapped_point(&to, &route.target)
    );
    let written = match geometry {
        Geometry::GeoJson => write!(s, r#","geometry":{}"#, output::line_string(&route.geometry)),
        Geometry::Polyline6 => {
            // The polyline alphabet has a backslash: escape it.
            let line = serde_json::Value::from(output::polyline6(&route.geometry));
            write!(s, r#","geometry":{line}"#)
        }
        Geometry::None => Ok(()),
    };
    written.expect("writing to a String");
    s.push('}');
    s
}

/// Body of `POST /matrix`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MatrixRequest {
    sources: Vec<[f64; 2]>,
    #[serde(default)]
    targets: Option<Vec<[f64; 2]>>,
}

fn positions(points: &[[f64; 2]], name: &str) -> Result<Vec<Coord>, ApiError> {
    points
        .iter()
        .enumerate()
        .map(|(i, &[lon, lat])| position(lon, lat, &format!("{name}[{i}]")))
        .collect()
}

async fn matrix(
    State(service): State<Arc<Service>>,
    headers: HeaderMap,
    body: Result<Json<MatrixRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(request) = body.map_err(|e| ApiError {
        status: e.status(),
        code: "InvalidInput",
        message: e.body_text(),
    })?;
    let binary = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.contains(BINARY));
    let source_points = positions(&request.sources, "sources")?;
    let target_points = match &request.targets {
        Some(targets) => positions(targets, "targets")?,
        None => source_points.clone(),
    };
    if source_points.is_empty() || target_points.is_empty() {
        return Err(ApiError::invalid("a matrix needs sources and targets"));
    }
    let cells = source_points.len().saturating_mul(target_points.len());
    let config = &service.config;
    if cells > config.max_matrix_cells {
        return Err(ApiError {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            code: "TooBig",
            message: format!(
                "{} x {} is {cells} cells, more than the limit of {}",
                source_points.len(),
                target_points.len(),
                config.max_matrix_cells
            ),
        });
    }
    let (max_m, threads) = (config.max_snap_m, config.matrix_threads);
    let (body, compute) = service
        .run(move |router| {
            let snap = |points: &[Coord], as_source: bool, name: &str| {
                points
                    .iter()
                    .enumerate()
                    .map(|(i, &c)| snap_point(router, c, as_source, max_m, &format!("{name}[{i}]")))
                    .collect::<Result<Vec<_>, _>>()
            };
            let sources = snap(&source_points, true, "sources")?;
            let targets = snap(&target_points, false, "targets")?;
            let m = router.matrix(&sources, &targets, threads);
            let mut out = Vec::new();
            let written = if binary {
                write_matrix(&m, &mut out)
            } else {
                output::write_matrix_json(
                    &mut out,
                    &m,
                    &source_points,
                    &sources,
                    &target_points,
                    &targets,
                )
            };
            written.map_err(|e| ApiError::internal(format!("writing the matrix: {e}")))?;
            Ok(out)
        })
        .await?;
    Ok(reply(if binary { BINARY } else { JSON }, body, compute))
}

async fn isochrone(
    State(service): State<Arc<Service>>,
    query: Result<Query<Params>, QueryRejection>,
) -> Result<Response, ApiError> {
    let p = params(query)?;
    let point = parse_position(required(&p.point, "point")?, "point")?;
    let config = &service.config;
    let mut minutes: Vec<u64> = match &p.minutes {
        None => DEFAULT_MINUTES.to_vec(),
        Some(list) => list
            .split(',')
            .map(|m| m.trim().parse::<u64>())
            .collect::<Result<_, _>>()
            .map_err(|_| ApiError::invalid(format!("minutes: expected m,m,..., got {list:?}")))?,
    };
    minutes.sort_unstable();
    minutes.dedup();
    let longest = match minutes.as_slice() {
        [] => return Err(ApiError::invalid("minutes: no limit")),
        [first, .., last] | [first @ last]
            if *first == 0 || *last > config.max_isochrone_minutes =>
        {
            return Err(ApiError::invalid(format!(
                "minutes: limits go from 1 to {}",
                config.max_isochrone_minutes
            )));
        }
        l if l.len() > MAX_LIMITS => {
            return Err(ApiError::invalid(format!(
                "minutes: at most {MAX_LIMITS} limits"
            )));
        }
        [.., last] => *last,
    };
    let cell_m = match &p.cell {
        None => DEFAULT_CELL_M,
        Some(c) => c
            .trim()
            .parse::<f64>()
            .map_err(|_| ApiError::invalid(format!("cell: expected meters, got {c:?}")))?,
    };
    if !(config.min_isochrone_cell_m..=MAX_CELL_M).contains(&cell_m) {
        return Err(ApiError::invalid(format!(
            "cell: from {} to {MAX_CELL_M} m",
            config.min_isochrone_cell_m
        )));
    }
    let search = match config.phast_from_minutes {
        Some(from) if longest >= from => ReachSearch::Phast,
        _ => ReachSearch::Dijkstra,
    };
    let max_m = config.max_snap_m;
    // Taken before a worker, so that waiting isochrones hold none.
    let _isochrone = service
        .isochrone_permits
        .acquire()
        .await
        .map_err(|_| ApiError::internal("the server is shutting down"))?;
    let (body, compute) = service
        .run(move |router| {
            let source = snap_point(router, point, true, max_m, "point")?;
            let limits: Vec<u64> = minutes.iter().map(|m| m * 60_000).collect();
            let reach = router.reach_with(source, longest * 60_000, search);
            let grid = ReachGrid::new(router.graph(), &reach, cell_m);
            let isochrones: Vec<_> = limits.iter().map(|&l| grid.isochrone(l)).collect();
            Ok(output::isochrone_geojson(&source, &isochrones))
        })
        .await?;
    let name = match search {
        ReachSearch::Dijkstra => "dijkstra",
        ReachSearch::Phast => "phast",
    };
    Ok(reply_with(
        GEOJSON,
        body,
        compute,
        &format!(", search;desc={name}"),
    ))
}

/// A geocoding result: the fields of the BAN API, `type` for the kind, the
/// position as `[lon, lat]`, and the distance for reverse geocoding.
fn place_json(g: &Geocoder, found: &Found, distance_m: Option<f64>) -> serde_json::Value {
    let p = g.place(found);
    let mut v = serde_json::json!({
        "type": p.kind.name(),
        "label": p.label,
        "score": (p.score * 1e4).round() / 1e4,
        "position": [p.lon, p.lat],
        "name": p.name,
        "postcode": p.postcode,
        "citycode": p.citycode,
        "city": p.city,
        "context": p.context,
        "id": p.id,
        "importance": (f64::from(p.importance) * 1e5).round() / 1e5,
    });
    let fields = v.as_object_mut().expect("an object");
    if let Some(h) = p.housenumber {
        fields.insert("housenumber".into(), h.into());
    }
    if let Some(street) = p.street {
        fields.insert("street".into(), street.into());
    }
    if let Some(old) = p.oldcity {
        fields.insert("oldcity".into(), old.into());
    }
    if let Some(d) = distance_m {
        fields.insert("distance_m".into(), ((d * 10.0).round() / 10.0).into());
    }
    v
}

/// `limit` from a query parameter: 1 to [`MAX_GEOCODE_RESULTS`].
fn parse_limit(value: Option<&str>, default: usize) -> Result<usize, ApiError> {
    let Some(value) = value else {
        return Ok(default);
    };
    match value.parse::<usize>() {
        Ok(n) if (1..=MAX_GEOCODE_RESULTS).contains(&n) => Ok(n),
        _ => Err(ApiError::invalid(format!(
            "limit: expected 1 to {MAX_GEOCODE_RESULTS}, got {value:?}"
        ))),
    }
}

fn parse_flag(value: Option<&str>, name: &str) -> Result<bool, ApiError> {
    match value {
        None | Some("false" | "0") => Ok(false),
        Some("true" | "1") => Ok(true),
        Some(other) => Err(ApiError::invalid(format!(
            "{name}: expected true or false, got {other:?}"
        ))),
    }
}

async fn geocode(
    State(service): State<Arc<Service>>,
    query: Result<Query<Params>, QueryRejection>,
) -> Result<Response, ApiError> {
    let p = params(query)?;
    let g = service.need_geocoder()?;
    let text =
        p.q.clone()
            .filter(|q| !q.trim().is_empty())
            .ok_or_else(|| ApiError::invalid("missing parameter q (the address)"))?;
    let limit = parse_limit(p.limit.as_deref(), 5)?;
    let autocomplete = parse_flag(p.autocomplete.as_deref(), "autocomplete")?;
    let (body, compute) = service
        .run_plain(move || {
            let results: Vec<_> = g
                .search(&text, limit, autocomplete)
                .iter()
                .map(|f| place_json(g, f, None))
                .collect();
            Ok(serde_json::json!({ "query": text, "results": results }).to_string())
        })
        .await?;
    Ok(reply(JSON, body, compute))
}

/// Body of `POST /geocode`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GeocodeRequest {
    queries: Vec<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    autocomplete: bool,
}

async fn geocode_many(
    State(service): State<Arc<Service>>,
    body: Result<Json<GeocodeRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(request) = body.map_err(|e| ApiError::invalid(e.body_text()))?;
    let g = service.need_geocoder()?;
    let max = service.config.max_geocode_queries;
    if request.queries.len() > max {
        return Err(ApiError::invalid(format!(
            "{} queries, more than the limit of {max}",
            request.queries.len()
        )));
    }
    let limit = parse_limit(request.limit.map(|l| l.to_string()).as_deref(), 1)?;
    let threads = service.config.matrix_threads.max(1);
    let (body, compute) = service
        .run_plain(move || {
            let queries = &request.queries;
            let chunk = queries.len().div_ceil(threads).max(1);
            let answers: Vec<Vec<serde_json::Value>> = std::thread::scope(|s| {
                let handles: Vec<_> = queries
                    .chunks(chunk)
                    .map(|part| {
                        s.spawn(move || {
                            part.iter()
                                .map(|q| {
                                    g.search(q, limit, request.autocomplete)
                                        .iter()
                                        .map(|f| place_json(g, f, None))
                                        .collect::<Vec<_>>()
                                })
                                .collect::<Vec<_>>()
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .flat_map(|h| h.join().expect("a geocoding thread panicked"))
                    .collect()
            });
            Ok(serde_json::json!({ "results": answers }).to_string())
        })
        .await?;
    Ok(reply(JSON, body, compute))
}

async fn reverse(
    State(service): State<Arc<Service>>,
    query: Result<Query<Params>, QueryRejection>,
) -> Result<Response, ApiError> {
    let p = params(query)?;
    let g = service.need_geocoder()?;
    let point = parse_position(required(&p.point, "point")?, "point")?;
    let limit = parse_limit(p.limit.as_deref(), 1)?;
    let (body, compute) = service
        .run_plain(move || {
            let results: Vec<_> = g
                .reverse(point.lon(), point.lat(), limit)
                .iter()
                .map(|(f, d)| place_json(g, f, Some(*d)))
                .collect();
            Ok(serde_json::json!({ "results": results }).to_string())
        })
        .await?;
    Ok(reply(JSON, body, compute))
}
