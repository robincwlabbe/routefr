//! Python module `routefr`: cost matrices as numpy arrays, routes and
//! geocoding, in the caller's process (D10).
//!
//! The Python classes are thin: [`Graph`] wraps a [`RoadGraph`] and its
//! [`RouterIndex`], [`Geocoder`] an address index. The work is done by
//! plain Rust functions ([`snap_all`], [`matrix`], [`search_all`]), tested
//! without Python, and runs with the interpreter released, so that other
//! Python threads keep running.
//!
//! Positions are `(lon, lat)` in degrees, as in the HTTP API; times are in
//! milliseconds and distances in meters, as `uint32`, with
//! [`UNREACHABLE`] where there is no route.

use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;

use numpy::ndarray::Array2;
use numpy::{PyArray1, PyArray2, PyReadonlyArray2};
use pyo3::exceptions::{PyOSError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};
use routefr_core::dijkstra::Cost;
use routefr_geocode::{Found, Geocoder as AddressIndex};
use routefr_osm::{Coord, RoadGraph, Router, RouterIndex, Snapped};

/// Positions, shape `(n, 2)`, and one value each, shape `(n,)`.
type PointsAndValues<'py> = (Bound<'py, PyArray2<f64>>, Bound<'py, PyArray1<f64>>);

/// Times and distances, each of shape `(sources, targets)`.
type TimesAndDistances<'py> = (Bound<'py, PyArray2<u32>>, Bound<'py, PyArray2<u32>>);

/// Matrix cells with no route, in both the times and the distances.
pub const UNREACHABLE: u32 = u32::MAX;

/// Default for `max_snap_m`, as in the HTTP API.
pub const DEFAULT_MAX_SNAP_M: f64 = 5000.0;

/// Most results asked of one geocoding, as in the HTTP API.
pub const MAX_RESULTS: usize = 50;

/// A point too far from the roads: its index and distance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TooFar {
    /// Index of the point in its list.
    pub index: usize,
    /// Its distance to the nearest road, in meters.
    pub distance_m: f64,
}

/// Snaps `points` as sources (or targets), all of them or the first that is
/// more than `max_snap_m` from the roads. A graph without road is none too
/// far (it has no links, and [`RoadGraph::load`] refuses it).
pub fn snap_all(
    router: &Router,
    points: &[Coord],
    as_source: bool,
    max_snap_m: f64,
) -> Result<Vec<Snapped>, TooFar> {
    points
        .iter()
        .enumerate()
        .map(|(index, &c)| {
            let snapped = if as_source {
                router.snap_source(c)
            } else {
                router.snap_target(c)
            }
            .ok_or(TooFar {
                index,
                distance_m: f64::INFINITY,
            })?;
            if snapped.distance_m > max_snap_m {
                return Err(TooFar {
                    index,
                    distance_m: snapped.distance_m,
                });
            }
            Ok(snapped)
        })
        .collect()
}

/// A cost in `u32`: [`UNREACHABLE`] for none, and just under it for a cost
/// that does not fit (49 days, 4.3 million km: none on a road graph).
fn cells(cost: Option<Cost>) -> (u32, u32) {
    let fit = |v: u64| {
        u32::try_from(v)
            .unwrap_or(UNREACHABLE - 1)
            .min(UNREACHABLE - 1)
    };
    cost.map_or((UNREACHABLE, UNREACHABLE), |c| {
        (fit(c.time_ms), fit(c.distance_m))
    })
}

/// Times (ms) and distances (m) from every source to every target, row
/// by row, as [`Router::matrix`] computes them.
pub fn matrix(
    router: &mut Router,
    sources: &[Snapped],
    targets: &[Snapped],
    threads: usize,
) -> (Vec<u32>, Vec<u32>) {
    let m = router.matrix(sources, targets, threads);
    let n = sources.len() * targets.len();
    let (mut times, mut distances) = (Vec::with_capacity(n), Vec::with_capacity(n));
    for i in 0..sources.len() {
        for j in 0..targets.len() {
            let (t, d) = cells(m.get(i, j));
            times.push(t);
            distances.push(d);
        }
    }
    (times, distances)
}

/// The results of every query, in order, on `threads` threads.
pub fn search_all(
    g: &AddressIndex,
    queries: &[String],
    limit: usize,
    autocomplete: bool,
    threads: usize,
) -> Vec<Vec<Found>> {
    let chunk = queries.len().div_ceil(threads.max(1)).max(1);
    thread::scope(|s| {
        let handles: Vec<_> = queries
            .chunks(chunk)
            .map(|part| {
                s.spawn(move || {
                    part.iter()
                        .map(|q| g.search(q, limit, autocomplete))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("a geocoding thread panicked"))
            .collect()
    })
}

fn default_threads() -> usize {
    thread::available_parallelism().map_or(1, NonZeroUsize::get)
}

fn threads_or_default(threads: Option<usize>) -> PyResult<usize> {
    match threads {
        None => Ok(default_threads()),
        Some(0) => Err(PyValueError::new_err("threads: expected at least 1")),
        Some(n) => Ok(n),
    }
}

fn check_limit(limit: usize) -> PyResult<usize> {
    if (1..=MAX_RESULTS).contains(&limit) {
        Ok(limit)
    } else {
        Err(PyValueError::new_err(format!(
            "limit: expected 1 to {MAX_RESULTS}, got {limit}"
        )))
    }
}

/// Positions from anything numpy reads as an `(n, 2)` array of
/// `(lon, lat)`: a list of pairs, an array of any number type.
fn positions(points: &Bound<'_, PyAny>, name: &str) -> PyResult<Vec<Coord>> {
    let np = points.py().import("numpy")?;
    let array = np.call_method1("asarray", (points, "float64"))?;
    let array: PyReadonlyArray2<'_, f64> = array.extract().map_err(|_| {
        PyValueError::new_err(format!(
            "{name}: expected (lon, lat) pairs, an array of shape (n, 2)"
        ))
    })?;
    let view = array.as_array();
    if view.ncols() != 2 {
        return Err(PyValueError::new_err(format!(
            "{name}: expected (lon, lat) pairs, got shape {:?}",
            view.shape()
        )));
    }
    view.rows()
        .into_iter()
        .enumerate()
        .map(|(i, row)| position(row[0], row[1], &format!("{name}[{i}]")))
        .collect()
}

fn position(lon: f64, lat: f64, name: &str) -> PyResult<Coord> {
    if lon.is_finite()
        && lat.is_finite()
        && (-180.0..=180.0).contains(&lon)
        && (-90.0..=90.0).contains(&lat)
    {
        Ok(Coord::from_degrees(lat, lon))
    } else {
        Err(PyValueError::new_err(format!(
            "{name}: ({lon}, {lat}) is not a (lon, lat) position"
        )))
    }
}

fn too_far(e: TooFar, name: &str, max_snap_m: f64) -> PyErr {
    PyValueError::new_err(format!(
        "{name}[{}] is {:.0} m from the nearest road, more than max_snap_m={max_snap_m:.0} \
         (positions are lon, lat)",
        e.index, e.distance_m
    ))
}

fn check_max_snap(max_snap_m: f64) -> PyResult<f64> {
    if max_snap_m.is_nan() || max_snap_m < 0.0 {
        Err(PyValueError::new_err(
            "max_snap_m: expected a distance >= 0",
        ))
    } else {
        Ok(max_snap_m)
    }
}

/// A road graph prepared by `routefr-osm import`, for matrices and routes.
///
/// Loading takes a few seconds for the whole of France and holds the graph
/// in memory (about 6 GB for France); every method may be called from
/// several Python threads at once.
#[pyclass(frozen, module = "routefr")]
pub struct Graph {
    graph: RoadGraph,
    index: Arc<RouterIndex>,
    path: PathBuf,
    bbox: (f64, f64, f64, f64),
}

impl Graph {
    fn router(&self) -> Router<'_> {
        Router::with_index(&self.graph, Arc::clone(&self.index))
    }
}

/// The box `(min lon, min lat, max lon, max lat)` of the roads, ferries
/// left out.
fn road_bbox(graph: &RoadGraph) -> (f64, f64, f64, f64) {
    let mut b = (f64::INFINITY, f64::INFINITY, -f64::INFINITY, -f64::INFINITY);
    for link in 0..graph.num_links() as u32 {
        if graph.is_ferry(link) {
            continue;
        }
        let (u, v) = graph.link_nodes(link);
        for c in [graph.coord(u), graph.coord(v)] {
            let (lon, lat) = (f64::from(c.lon_e7) / 1e7, f64::from(c.lat_e7) / 1e7);
            b = (b.0.min(lon), b.1.min(lat), b.2.max(lon), b.3.max(lat));
        }
    }
    b
}

#[pymethods]
impl Graph {
    /// Loads a `.graph` file.
    #[new]
    fn new(py: Python<'_>, path: PathBuf) -> PyResult<Self> {
        let (graph, index, bbox) = py
            .detach(|| {
                let graph = RoadGraph::load(&path)?;
                let index = Arc::new(RouterIndex::new(&graph));
                let bbox = road_bbox(&graph);
                Ok::<_, routefr_osm::FormatError>((graph, index, bbox))
            })
            .map_err(|e| match e {
                routefr_osm::FormatError::Io(e) => {
                    PyOSError::new_err(format!("{}: {e}", path.display()))
                }
                e => PyValueError::new_err(format!("{}: {e}", path.display())),
            })?;
        Ok(Self {
            graph,
            index,
            path,
            bbox,
        })
    }

    /// Nodes of the road graph (crossings and dead ends).
    #[getter]
    fn nodes(&self) -> usize {
        self.graph.graph().num_nodes()
    }

    /// Directed edges of the road graph.
    #[getter]
    fn edges(&self) -> usize {
        self.graph.graph().num_edges()
    }

    /// States of the turn graph, the graph the searches run on.
    #[getter]
    fn states(&self) -> usize {
        self.graph.turns().graph().num_nodes()
    }

    /// `(min lon, min lat, max lon, max lat)` of the roads.
    #[getter]
    fn bbox(&self) -> (f64, f64, f64, f64) {
        self.bbox
    }

    fn __repr__(&self) -> String {
        format!(
            "Graph({:?}, nodes={}, edges={})",
            self.path.display().to_string(),
            self.nodes(),
            self.edges()
        )
    }

    /// Where each point joins the roads as a departure: the positions on
    /// the road, shape `(n, 2)`, and the distances to them in meters,
    /// shape `(n,)`.
    #[pyo3(signature = (points))]
    fn snap<'py>(
        &self,
        py: Python<'py>,
        points: &Bound<'py, PyAny>,
    ) -> PyResult<PointsAndValues<'py>> {
        let points = positions(points, "points")?;
        let (on_road, distances) = py.detach(|| {
            let router = self.router();
            let snapped =
                snap_all(&router, &points, true, f64::INFINITY).expect("a loaded graph has roads");
            let on_road: Vec<f64> = snapped
                .iter()
                .flat_map(|s| [s.coord.lon(), s.coord.lat()])
                .collect();
            let distances: Vec<f64> = snapped.iter().map(|s| s.distance_m).collect();
            (on_road, distances)
        });
        let n = distances.len();
        let on_road = Array2::from_shape_vec((n, 2), on_road).expect("two values a point");
        Ok((
            PyArray2::from_owned_array(py, on_road),
            PyArray1::from_vec(py, distances),
        ))
    }

    /// Travel times (ms) and distances (m) from every source to every
    /// target, each an array of shape `(len(sources), len(targets))` and
    /// type `uint32`, `UNREACHABLE` where there is no route. Without
    /// targets, from the sources to themselves.
    ///
    /// Each cell is the cost of `route(source, target)`. Points more than
    /// `max_snap_m` meters from the roads raise `ValueError`; `snap` tells
    /// how far they are. `threads` defaults to the number of cores.
    #[pyo3(signature = (sources, targets=None, *, threads=None, max_snap_m=DEFAULT_MAX_SNAP_M))]
    fn matrix<'py>(
        &self,
        py: Python<'py>,
        sources: &Bound<'py, PyAny>,
        targets: Option<&Bound<'py, PyAny>>,
        threads: Option<usize>,
        max_snap_m: f64,
    ) -> PyResult<TimesAndDistances<'py>> {
        let source_points = positions(sources, "sources")?;
        let target_points = match targets {
            Some(t) => positions(t, "targets")?,
            None => source_points.clone(),
        };
        if source_points.is_empty() || target_points.is_empty() {
            return Err(PyValueError::new_err("a matrix needs sources and targets"));
        }
        let threads = threads_or_default(threads)?;
        let max_snap_m = check_max_snap(max_snap_m)?;
        let (rows, cols) = (source_points.len(), target_points.len());
        let (times, distances) = py
            .detach(|| {
                let mut router = self.router();
                let sources = snap_all(&router, &source_points, true, max_snap_m)
                    .map_err(|e| ("sources", e))?;
                let targets = snap_all(&router, &target_points, false, max_snap_m)
                    .map_err(|e| ("targets", e))?;
                Ok(matrix(&mut router, &sources, &targets, threads))
            })
            .map_err(|(name, e)| too_far(e, name, max_snap_m))?;
        let shape = |v| Array2::from_shape_vec((rows, cols), v).expect("a cell a pair");
        Ok((
            PyArray2::from_owned_array(py, shape(times)),
            PyArray2::from_owned_array(py, shape(distances)),
        ))
    }

    /// The fastest route from `origin` to `destination`, two `(lon, lat)`
    /// positions: a dict with `time_ms`, `distance_m` and `geometry`, the
    /// road positions of its shape, shape `(k, 2)`. None if there is no
    /// route.
    #[pyo3(signature = (origin, destination, *, max_snap_m=DEFAULT_MAX_SNAP_M))]
    fn route<'py>(
        &self,
        py: Python<'py>,
        origin: [f64; 2],
        destination: [f64; 2],
        max_snap_m: f64,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        let from = position(origin[0], origin[1], "origin")?;
        let to = position(destination[0], destination[1], "destination")?;
        let max_snap_m = check_max_snap(max_snap_m)?;
        let route = py
            .detach(|| {
                let mut router = self.router();
                let source =
                    snap_all(&router, &[from], true, max_snap_m).map_err(|e| ("origin", e))?[0];
                let target =
                    snap_all(&router, &[to], false, max_snap_m).map_err(|e| ("destination", e))?[0];
                Ok(router.route_between(source, target))
            })
            .map_err(|(name, e): (&str, TooFar)| {
                PyValueError::new_err(format!(
                    "{name} is {:.0} m from the nearest road, more than max_snap_m={max_snap_m:.0} \
                     (positions are lon, lat)",
                    e.distance_m
                ))
            })?;
        let Some(route) = route else {
            return Ok(None);
        };
        let (time_ms, distance_m) = cells(Some(route.cost));
        let shape: Vec<f64> = route
            .geometry
            .iter()
            .flat_map(|c| [c.lon(), c.lat()])
            .collect();
        let k = route.geometry.len();
        let geometry = Array2::from_shape_vec((k, 2), shape).expect("two values a point");
        let out = PyDict::new(py);
        out.set_item("time_ms", time_ms)?;
        out.set_item("distance_m", distance_m)?;
        out.set_item("geometry", PyArray2::from_owned_array(py, geometry))?;
        Ok(Some(out))
    }
}

/// An address index built by `routefr-geocode import` from the Base
/// Adresse Nationale.
///
/// Results are dicts with the fields of the HTTP API: `type`
/// (`housenumber`, `street`, `locality` or `municipality`), `label`,
/// `score` (0 to 1), `position` `(lon, lat)`, `name`, `postcode`,
/// `citycode`, `city`, `context`, `id`, `importance`, and `housenumber`,
/// `street`, `oldcity` when they apply.
#[pyclass(frozen, module = "routefr")]
pub struct Geocoder {
    index: AddressIndex,
    path: PathBuf,
}

fn place<'py>(
    py: Python<'py>,
    g: &AddressIndex,
    found: &Found,
    distance_m: Option<f64>,
) -> PyResult<Bound<'py, PyDict>> {
    let p = g.place(found);
    let d = PyDict::new(py);
    d.set_item("type", p.kind.name())?;
    d.set_item("label", &p.label)?;
    d.set_item("score", (p.score * 1e4).round() / 1e4)?;
    d.set_item("position", (p.lon, p.lat))?;
    d.set_item("name", &p.name)?;
    d.set_item("postcode", &p.postcode)?;
    d.set_item("citycode", p.citycode)?;
    d.set_item("city", p.city)?;
    d.set_item("context", p.context)?;
    d.set_item("id", p.id)?;
    d.set_item("importance", (f64::from(p.importance) * 1e5).round() / 1e5)?;
    if let Some(h) = &p.housenumber {
        d.set_item("housenumber", h)?;
    }
    if let Some(street) = p.street {
        d.set_item("street", street)?;
    }
    if let Some(old) = p.oldcity {
        d.set_item("oldcity", old)?;
    }
    if let Some(m) = distance_m {
        d.set_item("distance_m", (m * 10.0).round() / 10.0)?;
    }
    Ok(d)
}

#[pymethods]
impl Geocoder {
    /// Loads a `.geocode` file.
    #[new]
    fn new(py: Python<'_>, path: PathBuf) -> PyResult<Self> {
        let index = py
            .detach(|| AddressIndex::load(&path))
            .map_err(|e| match e {
                routefr_geocode::FormatError::Io(e) => {
                    PyOSError::new_err(format!("{}: {e}", path.display()))
                }
                e => PyValueError::new_err(format!("{}: {e}", path.display())),
            })?;
        Ok(Self { index, path })
    }

    /// Entries of the index: `municipalities`, `streets`, `localities`,
    /// `housenumbers`, `words`.
    #[getter]
    fn stats<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let s = self.index.stats();
        let d = PyDict::new(py);
        d.set_item("municipalities", s.municipalities)?;
        d.set_item("streets", s.streets)?;
        d.set_item("localities", s.localities)?;
        d.set_item("housenumbers", s.numbers)?;
        d.set_item("words", s.words)?;
        Ok(d)
    }

    fn __repr__(&self) -> String {
        format!(
            "Geocoder({:?}, housenumbers={})",
            self.path.display().to_string(),
            self.index.stats().numbers
        )
    }

    /// Addresses matching `query`, the best first. With `autocomplete`,
    /// the last word may be the start of a word.
    #[pyo3(signature = (query, limit=5, *, autocomplete=false))]
    fn search<'py>(
        &self,
        py: Python<'py>,
        query: &str,
        limit: usize,
        autocomplete: bool,
    ) -> PyResult<Bound<'py, PyList>> {
        let limit = check_limit(limit)?;
        let found = py.detach(|| self.index.search(query, limit, autocomplete));
        let places = found
            .iter()
            .map(|f| place(py, &self.index, f, None))
            .collect::<PyResult<Vec<_>>>()?;
        PyList::new(py, places)
    }

    /// `search` for each query, on `threads` threads (the number of cores
    /// by default): a list of result lists, in the order of the queries.
    #[pyo3(signature = (queries, limit=1, *, threads=None))]
    fn search_many<'py>(
        &self,
        py: Python<'py>,
        queries: Vec<String>,
        limit: usize,
        threads: Option<usize>,
    ) -> PyResult<Bound<'py, PyList>> {
        let limit = check_limit(limit)?;
        let threads = threads_or_default(threads)?;
        let found = py.detach(|| search_all(&self.index, &queries, limit, false, threads));
        let lists = found
            .iter()
            .map(|results| {
                let places = results
                    .iter()
                    .map(|f| place(py, &self.index, f, None))
                    .collect::<PyResult<Vec<_>>>()?;
                PyList::new(py, places)
            })
            .collect::<PyResult<Vec<_>>>()?;
        PyList::new(py, lists)
    }

    /// The best position of each query, for a matrix: positions `(lon,
    /// lat)`, shape `(n, 2)`, NaN where nothing is found, and scores,
    /// shape `(n,)`, 0 where nothing is found. A low score (below 0.5 or
    /// so) usually means a wrong address.
    #[pyo3(signature = (queries, *, threads=None))]
    fn positions<'py>(
        &self,
        py: Python<'py>,
        queries: Vec<String>,
        threads: Option<usize>,
    ) -> PyResult<PointsAndValues<'py>> {
        let threads = threads_or_default(threads)?;
        let (points, scores) = py.detach(|| {
            let found = search_all(&self.index, &queries, 1, false, threads);
            let mut points = Vec::with_capacity(2 * found.len());
            let mut scores = Vec::with_capacity(found.len());
            for results in &found {
                match results.first() {
                    Some(f) => {
                        let p = self.index.place(f);
                        points.extend([p.lon, p.lat]);
                        scores.push(p.score);
                    }
                    None => {
                        points.extend([f64::NAN, f64::NAN]);
                        scores.push(0.0);
                    }
                }
            }
            (points, scores)
        });
        let n = scores.len();
        let points = Array2::from_shape_vec((n, 2), points).expect("two values a query");
        Ok((
            PyArray2::from_owned_array(py, points),
            PyArray1::from_vec(py, scores),
        ))
    }

    /// The addresses nearest to `(lon, lat)`, within 5 km, the nearest
    /// first, each with its `distance_m`.
    #[pyo3(signature = (lon, lat, limit=1))]
    fn reverse<'py>(
        &self,
        py: Python<'py>,
        lon: f64,
        lat: f64,
        limit: usize,
    ) -> PyResult<Bound<'py, PyList>> {
        let limit = check_limit(limit)?;
        position(lon, lat, "(lon, lat)")?;
        let found = py.detach(|| self.index.reverse(lon, lat, limit));
        let places = found
            .iter()
            .map(|(f, d)| place(py, &self.index, f, Some(*d)))
            .collect::<PyResult<Vec<_>>>()?;
        PyList::new(py, places)
    }
}

/// Road graphs and addresses of France for optimization: cost matrices as
/// numpy arrays, routes, geocoding on the Base Adresse Nationale.
#[pymodule]
fn routefr(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<Graph>()?;
    m.add_class::<Geocoder>()?;
    m.add("UNREACHABLE", UNREACHABLE)?;
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use routefr_osm::{NodeRules, OsmRoads, RoadWay, WayRules, build_road_graph};

    /// A 5 x 5 grid of two-way streets about 100 m apart, and a one-way
    /// street on the last row.
    fn grid() -> RoadGraph {
        const N: usize = 5;
        let node = |r: usize, c: usize| (r * N + c) as u32;
        let coords = (0..N * N)
            .map(|v| {
                Some(Coord::from_degrees(
                    45.0 + (v / N) as f64 * 0.0009,
                    5.0 + (v % N) as f64 * 0.0013,
                ))
            })
            .collect();
        let street = |nodes: Vec<u32>, two_way: bool| RoadWay {
            nodes,
            rules: WayRules {
                forward_kmh: Some(30.0),
                backward_kmh: two_way.then_some(30.0),
                ..WayRules::default()
            },
        };
        let mut ways: Vec<RoadWay> = (0..N)
            .map(|r| street((0..N).map(|c| node(r, c)).collect(), r != N - 1))
            .collect();
        ways.extend((0..N).map(|c| street((0..N).map(|r| node(r, c)).collect(), true)));
        let roads = OsmRoads {
            coords,
            node_rules: vec![NodeRules::default(); N * N],
            ways,
            restrictions: Vec::new(),
            skipped_restrictions: 0,
        };
        build_road_graph(&roads).expect("the grid builds").graph
    }

    fn at(lon: f64, lat: f64) -> Coord {
        Coord::from_degrees(lat, lon)
    }

    #[test]
    fn matrix_cells_are_the_routes() {
        let graph = grid();
        let mut router = Router::new(&graph);
        let points = [
            at(5.0002, 45.0001),
            at(5.0031, 45.0019),
            at(5.0049, 45.0035),
            at(5.0013, 45.0036),
            at(5.0031, 45.0019),
        ];
        let sources = snap_all(&router, &points, true, 1000.0).unwrap();
        let targets = snap_all(&router, &points, false, 1000.0).unwrap();
        let (times, distances) = matrix(&mut router, &sources, &targets, 2);
        assert_eq!(times.len(), points.len() * points.len());
        for (i, &s) in sources.iter().enumerate() {
            for (j, &t) in targets.iter().enumerate() {
                let route = router.route_between(s, t);
                let k = i * points.len() + j;
                assert_eq!(
                    (times[k], distances[k]),
                    cells(route.map(|r| r.cost)),
                    "{i} -> {j}"
                );
            }
        }
        // The same point twice: no time between them.
        assert_eq!(times[points.len() + 4], 0);
    }

    #[test]
    fn points_too_far_are_named() {
        let graph = grid();
        let router = Router::new(&graph);
        let points = [at(5.001, 45.001), at(5.2, 45.001)];
        let err = snap_all(&router, &points, true, 500.0).unwrap_err();
        assert_eq!(err.index, 1);
        assert!(err.distance_m > 10_000.0, "{err:?}");
        assert!(snap_all(&router, &points, true, f64::INFINITY).is_ok());
    }

    #[test]
    fn cells_mark_unreachable_and_clamp() {
        assert_eq!(cells(None), (UNREACHABLE, UNREACHABLE));
        let c = |time_ms, distance_m| {
            Some(Cost {
                time_ms,
                distance_m,
            })
        };
        assert_eq!(cells(c(12, 34)), (12, 34));
        assert_eq!(cells(c(u64::MAX, 5)), (UNREACHABLE - 1, 5));
    }

    /// Streets named after their number, in one town.
    fn streets(n: usize) -> AddressIndex {
        use routefr_geocode::{DocKind, Entry, Number};
        let names = [
            "Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf",
        ];
        let entries = (0..n)
            .map(|i| Entry {
                kind: DocKind::Street,
                id: format!("38185_{i:04}"),
                name: format!("Rue {} {}", names[i % names.len()], names[i / names.len()]),
                postcodes: vec!["38000".into()],
                citycode: "38185".into(),
                city: "Grenoble".into(),
                other_cities: Vec::new(),
                oldcity: None,
                context: "38, Isère, Auvergne-Rhône-Alpes".into(),
                importance: 0.5,
                lon: 5.7 + i as f64 * 1e-3,
                lat: 45.18,
                numbers: vec![Number {
                    number: 1,
                    suffix: String::new(),
                    lon: 5.7 + i as f64 * 1e-3,
                    lat: 45.1801,
                }],
            })
            .collect();
        AddressIndex::build(entries).expect("the streets build")
    }

    #[test]
    fn batch_geocoding_keeps_the_order() {
        let names = [
            "Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf",
        ];
        let g = streets(names.len() * names.len());
        let queries: Vec<String> = (0..names.len() * names.len())
            .map(|i| {
                format!(
                    "1 rue {} {} grenoble",
                    names[i % names.len()],
                    names[i / names.len()]
                )
            })
            .collect();
        for threads in [1, 3, 8, 64] {
            let found = search_all(&g, &queries, 1, false, threads);
            assert_eq!(found.len(), queries.len());
            for (q, results) in queries.iter().zip(&found) {
                let label = g.place(&results[0]).label.to_lowercase();
                assert_eq!(
                    label,
                    q.replace(" grenoble", " 38000 grenoble").to_lowercase(),
                    "{threads} threads"
                );
            }
        }
        assert!(search_all(&g, &[], 1, false, 4).is_empty());
    }
}
