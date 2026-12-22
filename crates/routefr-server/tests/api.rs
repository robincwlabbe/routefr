//! The HTTP API against the library: every answer must be what the library
//! computes for the same points, on a small town built in memory.

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use routefr_osm::{
    Coord, NodeRules, OsmRoads, ReachGrid, ReachSearch, RestrictionKind, RoadGraph, RoadWay,
    TurnRestriction, WayRules, build_road_graph, output, write_matrix,
};
use routefr_server::{Config, Service, app};
use tower::ServiceExt;

/// Rows and columns of the town's grid.
const N: usize = 9;

/// xorshift64*: reproducible points.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// In `[0, 1)`.
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// A grid of streets about 100 m apart: two-way rows and columns at various
/// speeds, some one-way, a diagonal avenue, a blocked node and a no-left
/// turn. In the block between rows 6 and 7, columns 7 and 8, a one-way
/// lane goes from node (6, 7) to a node in the middle, then on to node
/// (7, 8), but turning from one part to the other is forbidden: the first
/// part is a dead end (routes can end there, not start), the second can
/// only be started on ([`LANE`]). A two-way ferry crosses in an hour from
/// the north-east corner to a port 40 km east, with no road.
fn town_roads() -> OsmRoads {
    let mut rng = Rng(7);
    let node = |r: usize, c: usize| (r * N + c) as u32;
    let mut coords: Vec<Option<Coord>> = (0..N * N)
        .map(|v| {
            let (r, c) = (v / N, v % N);
            let jitter = (rng.unit() - 0.5) * 2e-4;
            Some(Coord::from_degrees(
                45.0 + r as f64 * 0.0009 + jitter,
                5.0 + c as f64 * 0.0013 - jitter,
            ))
        })
        .collect();
    let corner = |r: usize, c: usize, coords: &[Option<Coord>]| coords[r * N + c].unwrap();
    let (a, b) = (corner(6, 7, &coords), corner(7, 8, &coords));
    coords.push(Some(Coord::from_degrees(
        (a.lat() + b.lat()) / 2.0,
        (a.lon() + b.lon()) / 2.0,
    )));
    let mut node_rules = vec![NodeRules::default(); N * N];
    node_rules[node(4, 6) as usize].blocked = true;
    // The middle of the lane.
    let middle = (N * N) as u32;
    node_rules.push(NodeRules::default());
    node_rules[node(2, 2) as usize].penalty_forward_ms = 5_000;
    let mut ways = Vec::new();
    for r in 0..N {
        let one_way = r % 3 == 1;
        ways.push(RoadWay {
            nodes: (0..N).map(|c| node(r, c)).collect(),
            rules: WayRules {
                forward_kmh: Some(if r == 4 { 50.0 } else { 30.0 }),
                backward_kmh: (!one_way).then_some(30.0),
                roundabout: false,
                ..WayRules::default()
            },
        });
    }
    for c in 0..N {
        let one_way = c % 4 == 2;
        ways.push(RoadWay {
            nodes: (0..N).map(|r| node(r, c)).collect(),
            rules: WayRules {
                forward_kmh: (!one_way).then_some(25.0),
                backward_kmh: Some(25.0),
                roundabout: false,
                ..WayRules::default()
            },
        });
    }
    ways.push(RoadWay {
        nodes: (0..N).map(|i| node(i, i)).collect(),
        rules: WayRules {
            forward_kmh: Some(70.0),
            backward_kmh: Some(70.0),
            roundabout: false,
            ..WayRules::default()
        },
    });
    let one_way = WayRules {
        forward_kmh: Some(20.0),
        backward_kmh: None,
        roundabout: false,
        ..WayRules::default()
    };
    ways.push(RoadWay {
        nodes: vec![node(6, 7), middle],
        rules: one_way,
    });
    ways.push(RoadWay {
        nodes: vec![middle, node(7, 8)],
        rules: one_way,
    });
    let port = coords.len() as u32;
    coords.push(Some(Coord::from_degrees(45.0, 5.5)));
    node_rules.push(NodeRules::default());
    ways.push(RoadWay {
        nodes: vec![node(N - 1, N - 1), port],
        rules: WayRules {
            forward_kmh: Some(5.0),
            backward_kmh: Some(5.0),
            ferry: true,
            duration_s: Some(3600.0),
            ..WayRules::default()
        },
    });
    let restrictions = vec![
        TurnRestriction {
            kind: RestrictionKind::No,
            nodes: vec![node(4, 3), node(4, 4), node(5, 4)],
        },
        TurnRestriction {
            kind: RestrictionKind::No,
            nodes: vec![node(6, 7), middle, node(7, 8)],
        },
    ];
    OsmRoads {
        coords,
        node_rules,
        ways,
        restrictions,
        skipped_restrictions: 0,
    }
}

fn town() -> RoadGraph {
    build_road_graph(&town_roads())
        .expect("the town builds")
        .graph
}

/// A point on the second part of the lane: snapped there as a start, but
/// elsewhere as an end.
fn lane() -> Coord {
    let coords = town_roads().coords;
    let (middle, end) = (coords[N * N].unwrap(), coords[7 * N + 8].unwrap());
    Coord::from_degrees(
        (3.0 * middle.lat() + end.lat()) / 4.0,
        (3.0 * middle.lon() + end.lon()) / 4.0,
    )
}

fn service(config: Config) -> Arc<Service> {
    Service::new(
        town(),
        Config {
            min_isochrone_cell_m: 10.0,
            ..config
        },
    )
}

/// Random points over the town, a little beyond its edges.
fn points(rng: &mut Rng, n: usize) -> Vec<Coord> {
    (0..n)
        .map(|_| {
            Coord::from_degrees(
                45.0 - 0.0005 + rng.unit() * 0.0083,
                5.0 - 0.0005 + rng.unit() * 0.0114,
            )
        })
        .collect()
}

fn lon_lat(c: &Coord) -> String {
    format!("{:.7},{:.7}", c.lon(), c.lat())
}

async fn send(service: &Arc<Service>, request: Request<Body>) -> (StatusCode, HeaderMap, Bytes) {
    let response = app(Arc::clone(service))
        .oneshot(request)
        .await
        .expect("the app answers");
    let (parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX)
        .await
        .expect("the body is read");
    (parts.status, parts.headers, bytes)
}

async fn get(service: &Arc<Service>, uri: &str) -> (StatusCode, HeaderMap, Bytes) {
    send(service, Request::get(uri).body(Body::empty()).unwrap()).await
}

async fn post_json(
    service: &Arc<Service>,
    uri: &str,
    body: &str,
    accept: Option<&str>,
) -> (StatusCode, HeaderMap, Bytes) {
    let mut request = Request::post(uri).header(header::CONTENT_TYPE, "application/json");
    if let Some(accept) = accept {
        request = request.header(header::ACCEPT, accept);
    }
    send(service, request.body(Body::from(body.to_owned())).unwrap()).await
}

fn text(bytes: &Bytes) -> &str {
    std::str::from_utf8(bytes).expect("UTF-8")
}

fn ok(status: StatusCode, headers: &HeaderMap, bytes: &Bytes) {
    assert_eq!(status, StatusCode::OK, "{}", text(bytes));
    let timing = headers["server-timing"].to_str().unwrap();
    assert!(timing.starts_with("compute;dur="), "{timing}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn routes_are_the_routers() {
    let service = service(Config {
        workers: 2,
        ..Config::default()
    });
    let mut router = service.router();
    let mut rng = Rng(1);
    let (mut from, mut to) = (points(&mut rng, 150), points(&mut rng, 150));
    // Both ways round the lane.
    let lane = lane();
    from.push(lane);
    to.push(from[0]);
    from.push(to[0]);
    to.push(lane);
    let mut found = 0;
    for (a, b) in from.iter().zip(&to) {
        let uri = format!("/route?from={}&to={}", lon_lat(a), lon_lat(b));
        let (status, headers, body) = get(&service, &uri).await;
        let Some(route) = router.route(*a, *b) else {
            assert_eq!(status, StatusCode::NOT_FOUND, "{}", text(&body));
            continue;
        };
        found += 1;
        ok(status, &headers, &body);
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
        let expected = format!(
            r#"{{"duration_ms":{},"distance_m":{},"source":{},"target":{}"#,
            route.cost.time_ms,
            route.cost.distance_m,
            output::snapped_point(a, &route.source),
            output::snapped_point(b, &route.target)
        );
        let geojson = format!(r#","geometry":{}}}"#, output::line_string(&route.geometry));
        assert_eq!(text(&body), expected.clone() + &geojson);

        let (status, headers, body) = get(&service, &format!("{uri}&geometry=none")).await;
        ok(status, &headers, &body);
        assert_eq!(text(&body), expected.clone() + "}");

        let (status, headers, body) = get(&service, &format!("{uri}&geometry=polyline6")).await;
        ok(status, &headers, &body);
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["geometry"], output::polyline6(&route.geometry));
        assert_eq!(json["duration_ms"], route.cost.time_ms);
    }
    assert!(found > 140, "only {found} routes found");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn matrices_are_the_routers() {
    let service = service(Config {
        matrix_threads: 3,
        ..Config::default()
    });
    let mut router = service.router();
    let mut rng = Rng(2);
    for round in 0..20 {
        let mut source_points = points(&mut rng, 1 + round % 9);
        if round % 2 == 0 {
            source_points.push(lane());
        }
        // Some targets are sources: same points, same edges.
        let mut target_points = points(&mut rng, 1 + (round * 7) % 11);
        target_points.extend(source_points.iter().take(round % 3));
        let sources: Vec<_> = source_points
            .iter()
            .map(|&c| router.snap_source(c).unwrap())
            .collect();
        let targets: Vec<_> = target_points
            .iter()
            .map(|&c| router.snap_target(c).unwrap())
            .collect();
        let m = router.matrix(&sources, &targets, 1);
        let mut json = Vec::new();
        output::write_matrix_json(
            &mut json,
            &m,
            &source_points,
            &sources,
            &target_points,
            &targets,
        )
        .unwrap();
        let mut binary = Vec::new();
        write_matrix(&m, &mut binary).unwrap();

        let list = |points: &[Coord]| {
            let items: Vec<String> = points.iter().map(|c| format!("[{}]", lon_lat(c))).collect();
            format!("[{}]", items.join(","))
        };
        let body = format!(
            r#"{{"sources":{},"targets":{}}}"#,
            list(&source_points),
            list(&target_points)
        );
        let (status, headers, answer) = post_json(&service, "/matrix", &body, None).await;
        ok(status, &headers, &answer);
        assert_eq!(answer.as_ref(), json.as_slice());

        let accept = Some("application/octet-stream");
        let (status, headers, answer) = post_json(&service, "/matrix", &body, accept).await;
        ok(status, &headers, &answer);
        assert_eq!(headers[header::CONTENT_TYPE], "application/octet-stream");
        assert_eq!(answer.as_ref(), binary.as_slice());

        // Without targets, the sources are the targets.
        let body = format!(r#"{{"sources":{}}}"#, list(&source_points));
        let targets: Vec<_> = source_points
            .iter()
            .map(|&c| router.snap_target(c).unwrap())
            .collect();
        let m = router.matrix(&sources, &targets, 2);
        let mut square = Vec::new();
        write_matrix(&m, &mut square).unwrap();
        let (status, headers, answer) = post_json(&service, "/matrix", &body, accept).await;
        ok(status, &headers, &answer);
        assert_eq!(answer.as_ref(), square.as_slice());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn isochrones_are_the_librarys() {
    let dijkstra = service(Config::default());
    let phast = service(Config {
        phast_from_minutes: Some(1),
        ..Config::default()
    });
    let mut router = dijkstra.router();
    let mut rng = Rng(3);
    for (round, point) in points(&mut rng, 30).iter().enumerate() {
        let minutes: &[u64] = [&[1, 2][..], &[1], &[3, 1, 2]][round % 3];
        let cell = [20.0, 35.0, 50.0][round % 3];
        let mut sorted = minutes.to_vec();
        sorted.sort_unstable();
        let source = router.snap_source(*point).unwrap();
        let longest = *sorted.last().unwrap();
        let reach = router.reach_with(source, longest * 60_000, ReachSearch::Dijkstra);
        let grid = ReachGrid::new(dijkstra.graph(), &reach, cell);
        let isochrones: Vec<_> = sorted.iter().map(|&m| grid.isochrone(m * 60_000)).collect();
        let expected = output::isochrone_geojson(&source, &isochrones);

        let list: Vec<String> = minutes.iter().map(u64::to_string).collect();
        let uri = format!(
            "/isochrone?point={}&minutes={}&cell={cell}",
            lon_lat(point),
            list.join(",")
        );
        for (service, search) in [(&dijkstra, "dijkstra"), (&phast, "phast")] {
            let (status, headers, body) = get(service, &uri).await;
            ok(status, &headers, &body);
            assert_eq!(headers[header::CONTENT_TYPE], "application/geo+json");
            let timing = headers["server-timing"].to_str().unwrap();
            assert!(
                timing.ends_with(&format!(", search;desc={search}")),
                "{timing}"
            );
            assert_eq!(text(&body), expected);
        }
    }
    // The default limits.
    let point = points(&mut rng, 1)[0];
    let (status, headers, body) =
        get(&dijkstra, &format!("/isochrone?point={}", lon_lat(&point))).await;
    ok(status, &headers, &body);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let minutes: Vec<f64> = json["features"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["properties"]["minutes"].as_f64())
        .collect();
    assert_eq!(minutes, [60.0, 30.0, 15.0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn snapping_gives_both_ends() {
    let service = service(Config::default());
    let router = service.router();
    let mut rng = Rng(4);
    let lane = lane();
    let (source, target) = (
        router.snap_source(lane).unwrap(),
        router.snap_target(lane).unwrap(),
    );
    assert!(source.distance_m < 1.0, "{source:?}");
    assert!(target.distance_m > 10.0, "{target:?}");
    for point in points(&mut rng, 50).into_iter().chain([lane]) {
        let (status, headers, body) =
            get(&service, &format!("/snap?point={}", lon_lat(&point))).await;
        ok(status, &headers, &body);
        let expected = format!(
            r#"{{"source":{},"target":{}}}"#,
            output::snapped_point(&point, &router.snap_source(point).unwrap()),
            output::snapped_point(&point, &router.snap_target(point).unwrap())
        );
        assert_eq!(text(&body), expected);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn errors_are_json_with_a_code() {
    let service = service(Config {
        max_matrix_cells: 20,
        max_snap_m: 500.0,
        max_isochrone_minutes: 30,
        ..Config::default()
    });
    let here = "5.004,45.003";
    // 2 km north of the town.
    let far = "5.004,45.03";
    let cases: &[(&str, Option<&str>, StatusCode, &str)] = &[
        (
            "/route?from=5.004,45.003",
            None,
            StatusCode::BAD_REQUEST,
            "InvalidInput",
        ),
        (
            "/route?from=5.004&to=5.004,45.003",
            None,
            StatusCode::BAD_REQUEST,
            "InvalidInput",
        ),
        (
            "/route?from=x,45&to=5.004,45.003",
            None,
            StatusCode::BAD_REQUEST,
            "InvalidInput",
        ),
        (
            "/route?from=5.004,95&to=5.004,45.003",
            None,
            StatusCode::BAD_REQUEST,
            "InvalidInput",
        ),
        (
            "/route?from=5.004,45.003&to=5.004,45.003&geometry=wkt",
            None,
            StatusCode::BAD_REQUEST,
            "InvalidInput",
        ),
        (
            "/route?from=5.004,45.03&to=5.004,45.003",
            None,
            StatusCode::BAD_REQUEST,
            "TooFar",
        ),
        // Latitude and longitude swapped.
        (
            "/route?from=45.003,5.004&to=5.004,45.003",
            None,
            StatusCode::BAD_REQUEST,
            "TooFar",
        ),
        ("/snap", None, StatusCode::BAD_REQUEST, "InvalidInput"),
        (
            "/isochrone?point=5.004,45.003&minutes=0",
            None,
            StatusCode::BAD_REQUEST,
            "InvalidInput",
        ),
        (
            "/isochrone?point=5.004,45.003&minutes=31",
            None,
            StatusCode::BAD_REQUEST,
            "InvalidInput",
        ),
        (
            "/isochrone?point=5.004,45.003&minutes=1,2,3,4,5,6,7,8,9,10,11",
            None,
            StatusCode::BAD_REQUEST,
            "InvalidInput",
        ),
        (
            "/isochrone?point=5.004,45.003&minutes=5,x",
            None,
            StatusCode::BAD_REQUEST,
            "InvalidInput",
        ),
        (
            "/isochrone?point=5.004,45.003&cell=5",
            None,
            StatusCode::BAD_REQUEST,
            "InvalidInput",
        ),
        (
            "/isochrone?point=5.004,45.003&cell=NaN",
            None,
            StatusCode::BAD_REQUEST,
            "InvalidInput",
        ),
        (
            "/matrix",
            Some("{"),
            StatusCode::BAD_REQUEST,
            "InvalidInput",
        ),
        (
            "/matrix",
            Some(r#"{"sources":[]}"#),
            StatusCode::BAD_REQUEST,
            "InvalidInput",
        ),
        (
            "/matrix",
            Some(r#"{"sources":[[5.004]]}"#),
            StatusCode::UNPROCESSABLE_ENTITY,
            "InvalidInput",
        ),
        (
            "/matrix",
            Some(r#"{"sources":[[5.004,45.003]],"sinks":[]}"#),
            StatusCode::UNPROCESSABLE_ENTITY,
            "InvalidInput",
        ),
        (
            "/matrix",
            Some(r#"{"sources":[[5.004,45.003],[5.004,45.03]]}"#),
            StatusCode::BAD_REQUEST,
            "TooFar",
        ),
        (
            "/matrix",
            Some(
                r#"{"sources":[[5.004,45.003],[5.004,45.004],[5.005,45.003],[5.005,45.004],[5.006,45.003]]}"#,
            ),
            StatusCode::PAYLOAD_TOO_LARGE,
            "TooBig",
        ),
    ];
    for &(uri, body, status, code) in cases {
        let (got, headers, answer) = match body {
            None => get(&service, uri).await,
            Some(body) => post_json(&service, uri, body, None).await,
        };
        assert_eq!(got, status, "{uri} {body:?}: {}", text(&answer));
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
        let json: serde_json::Value = serde_json::from_slice(&answer).unwrap();
        assert_eq!(json["code"], code, "{uri} {body:?}: {json}");
        assert!(json["message"].as_str().is_some_and(|m| !m.is_empty()));
    }
    // No content type.
    let request = Request::post("/matrix")
        .body(Body::from(r#"{"sources":[[5.004,45.003]]}"#))
        .unwrap();
    let (status, _, answer) = send(&service, request).await;
    assert_eq!(
        status,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "{}",
        text(&answer)
    );
    // The points of these cases are fine.
    let (status, headers, body) = get(&service, &format!("/route?from={here}&to={here}")).await;
    ok(status, &headers, &body);
    let (status, _, _) = get(&service, &format!("/snap?point={far}")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn info_and_page() {
    let service = service(Config {
        workers: 3,
        isochrones: 10,
        ..Config::default()
    });
    let (status, _, body) = get(&service, "/info").await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let g = service.graph();
    assert_eq!(json["nodes"], g.graph().num_nodes());
    assert_eq!(json["edges"], g.graph().num_edges());
    assert_eq!(json["workers"], 3);
    // No more isochrones at a time than workers.
    assert_eq!(json["isochrones"], 3);
    let bbox: Vec<f64> = serde_json::from_value(json["bbox"].clone()).unwrap();
    assert!(bbox[0] < bbox[2] && bbox[1] < bbox[3], "{bbox:?}");
    assert!((4.99..5.02).contains(&bbox[0]) && (44.99..45.01).contains(&bbox[1]));
    // The ferry is counted; the port it alone reaches is not in the bbox.
    assert_eq!(json["ferry_links"], 1);
    assert!(bbox[2] < 5.1, "{bbox:?}");

    let (status, headers, body) = get(&service, "/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert!(text(&body).contains("leaflet"));
    let (status, _, _) = get(&service, "/nothing").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_requests_share_a_bounded_pool() {
    let service = service(Config {
        workers: 2,
        ..Config::default()
    });
    let mut router = service.router();
    let mut rng = Rng(5);
    let (from, to) = (points(&mut rng, 64), points(&mut rng, 64));
    let mut tasks = Vec::new();
    for (a, b) in from.iter().zip(&to) {
        let service = Arc::clone(&service);
        let uri = format!("/route?from={}&to={}&geometry=none", lon_lat(a), lon_lat(b));
        tasks.push(tokio::spawn(async move { get(&service, &uri).await }));
    }
    for ((task, a), b) in tasks.into_iter().zip(&from).zip(&to) {
        let (status, _, body) = task.await.unwrap();
        match router.route(*a, *b) {
            Some(route) => {
                assert_eq!(status, StatusCode::OK);
                let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(json["duration_ms"], route.cost.time_ms);
                assert_eq!(json["distance_m"], route.cost.distance_m);
            }
            None => assert_eq!(status, StatusCode::NOT_FOUND),
        }
    }
    let pooled = service.pooled_routers();
    assert!(
        (1..=2).contains(&pooled),
        "{pooled} routers made for 2 workers"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn isochrones_wait_for_their_own_permits() {
    let service = service(Config {
        workers: 3,
        isochrones: 1,
        ..Config::default()
    });
    let mut rng = Rng(11);
    let centers = points(&mut rng, 12);
    let uri = |c: &Coord| format!("/isochrone?point={}&minutes=1,2&cell=20", lon_lat(c));
    let mut expected = Vec::new();
    for c in &centers {
        expected.push(get(&service, &uri(c)).await);
    }
    // At the same time as routes, which keep the other workers.
    let mut tasks = Vec::new();
    for (i, c) in centers.iter().enumerate() {
        let service = Arc::clone(&service);
        let isochrone = uri(c);
        let route = format!(
            "/route?from={}&to={}&geometry=none",
            lon_lat(c),
            lon_lat(&centers[(i + 1) % centers.len()])
        );
        tasks.push(tokio::spawn(async move {
            let (a, b) = tokio::join!(get(&service, &isochrone), get(&service, &route));
            (a, b.0)
        }));
    }
    for (task, (status, _, body)) in tasks.into_iter().zip(expected) {
        let ((got_status, _, got_body), route_status) = task.await.unwrap();
        assert_eq!(got_status, status);
        assert_eq!(got_body, body);
        assert!(matches!(
            route_status,
            StatusCode::OK | StatusCode::NOT_FOUND
        ));
    }
    assert!(service.pooled_routers() <= 3);
}

/// An address index of the town: a municipality and two streets.
fn town_addresses() -> routefr_geocode::Geocoder {
    use routefr_geocode::{DocKind, Entry, Geocoder, Number};
    let entry = |kind, id: &str, name: &str, importance, lon, lat, numbers: Vec<Number>| Entry {
        kind,
        id: id.to_owned(),
        name: name.to_owned(),
        postcodes: vec!["38000".to_owned()],
        citycode: "38185".to_owned(),
        city: "Grenoble".to_owned(),
        other_cities: Vec::new(),
        oldcity: None,
        context: "38, Isère, Auvergne-Rhône-Alpes".to_owned(),
        importance,
        lon,
        lat,
        numbers,
    };
    let number = |n, lon, lat| Number {
        number: n,
        suffix: String::new(),
        lon,
        lat,
    };
    Geocoder::build(vec![
        entry(
            DocKind::Municipality,
            "38185",
            "Grenoble",
            0.9,
            5.005,
            45.004,
            Vec::new(),
        ),
        entry(
            DocKind::Street,
            "38185_0001",
            "Rue Félix Poulat",
            0.5,
            5.002,
            45.002,
            vec![number(1, 5.0021, 45.0021), number(3, 5.0031, 45.0031)],
        ),
        entry(
            DocKind::Street,
            "38185_0002",
            "Avenue Alsace-Lorraine",
            0.5,
            5.008,
            45.006,
            vec![number(12, 5.0081, 45.0061)],
        ),
    ])
    .expect("the index builds")
}

fn geocoding_service() -> Arc<Service> {
    Service::with_geocoder(town(), Some(town_addresses()), Config::default())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn geocoding_is_the_librarys() {
    let service = geocoding_service();
    let g = service.geocoder().unwrap();
    for (q, limit) in [
        ("3 rue felix poulat grenoble", 5),
        ("12 av alsace lorraine 38000", 1),
        ("grenoble", 2),
        ("rue felx poulat", 5),
    ] {
        let uri = format!("/geocode?q={}&limit={limit}", q.replace(' ', "+"));
        let (status, headers, body) = get(&service, &uri).await;
        ok(status, &headers, &body);
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["query"], q);
        let expected = g.search(q, limit, false);
        let results = json["results"].as_array().unwrap();
        assert_eq!(results.len(), expected.len(), "{q}");
        for (r, f) in results.iter().zip(&expected) {
            let p = g.place(f);
            assert_eq!(r["label"], p.label);
            assert_eq!(r["type"], p.kind.name());
            assert_eq!(r["position"], serde_json::json!([p.lon, p.lat]));
            assert_eq!(r["citycode"], "38185");
        }
    }
    let (_, _, body) = get(&service, "/geocode?q=3+rue+felix+poulat+grenoble").await;
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let best = &json["results"][0];
    assert_eq!(best["type"], "housenumber");
    assert_eq!(best["housenumber"], "3");
    assert_eq!(best["street"], "Rue Félix Poulat");
    assert_eq!(best["label"], "3 Rue Félix Poulat 38000 Grenoble");
    assert!(best.get("distance_m").is_none());

    // Autocompletion, on request.
    let (_, _, body) = get(&service, "/geocode?q=avenue+alsace+lorr&autocomplete=true").await;
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["results"][0]["street"], "Avenue Alsace-Lorraine");

    // Many at once, in order, one result each by default.
    let body = r#"{"queries": ["1 rue felix poulat", "nowhere at all", "12 avenue alsace lorraine grenoble"]}"#;
    let (status, headers, body) = post_json(&service, "/geocode", body, None).await;
    ok(status, &headers, &body);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let results = json["results"].as_array().unwrap();
    assert_eq!(results.len(), 3);
    assert_eq!(results[0][0]["label"], "1 Rue Félix Poulat 38000 Grenoble");
    assert_eq!(results[1].as_array().unwrap().len(), 0);
    assert_eq!(
        results[2][0]["label"],
        "12 Avenue Alsace-Lorraine 38000 Grenoble"
    );
    assert_eq!(results[2].as_array().unwrap().len(), 1);

    // Reverse geocoding: the nearest house numbers, with their distance.
    let (status, headers, body) = get(&service, "/reverse?point=5.00312,45.00309&limit=2").await;
    ok(status, &headers, &body);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let results = json["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["label"], "3 Rue Félix Poulat 38000 Grenoble");
    assert!(results[0]["distance_m"].as_f64().unwrap() < 3.0);
    assert!(results[0]["distance_m"].as_f64() < results[1]["distance_m"].as_f64());

    let (_, _, body) = get(&service, "/info").await;
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["geocoder"]["streets"], 2);
    assert_eq!(json["geocoder"]["housenumbers"], 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn geocoding_errors() {
    let geocoding = Service::with_geocoder(
        town(),
        Some(town_addresses()),
        Config {
            max_geocode_queries: 2,
            ..Config::default()
        },
    );
    let code = |body: &Bytes| -> String {
        let json: serde_json::Value = serde_json::from_slice(body).unwrap();
        json["code"].as_str().unwrap().to_owned()
    };
    for uri in [
        "/geocode",
        "/geocode?q=",
        "/geocode?q=grenoble&limit=0",
        "/geocode?q=grenoble&limit=51",
        "/geocode?q=grenoble&autocomplete=maybe",
        "/reverse",
        "/reverse?point=200,45",
        "/reverse?point=5,45&limit=x",
    ] {
        let (status, _, body) = get(&geocoding, uri).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {}", text(&body));
        assert_eq!(code(&body), "InvalidInput", "{uri}");
    }
    for body in [
        r#"{"queries": ["a", "b", "c"]}"#,
        r#"{"queries": ["a"], "limit": 0}"#,
        r#"{"queries": "a"}"#,
        r#"{"queries": ["a"], "extra": 1}"#,
    ] {
        let (status, _, answer) = post_json(&geocoding, "/geocode", body, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {}", text(&answer));
        assert_eq!(code(&answer), "InvalidInput", "{body}");
    }
    // Far from every address: nothing.
    let (status, _, body) = get(&geocoding, "/reverse?point=2.35,48.85").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(text(&body), r#"{"results":[]}"#);

    // Without an address index.
    let plain = service(Config::default());
    for request in [
        Request::get("/geocode?q=grenoble")
            .body(Body::empty())
            .unwrap(),
        Request::get("/reverse?point=5,45")
            .body(Body::empty())
            .unwrap(),
        Request::post("/geocode")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"queries": ["grenoble"]}"#))
            .unwrap(),
    ] {
        let (status, _, body) = send(&plain, request).await;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
        assert_eq!(code(&body), "NoGeocoder");
    }
    let (_, _, body) = get(&plain, "/info").await;
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["geocoder"].is_null());
}
