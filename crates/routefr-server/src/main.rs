//! routefr-server: serves a graph over HTTP (see the library's docs).

use std::net::SocketAddr;
use std::process::ExitCode;
use std::time::Instant;

use routefr_geocode::Geocoder;
use routefr_osm::RoadGraph;
#[cfg(target_os = "macos")]
use routefr_server::patient::PatientListener;
use routefr_server::{Config, Service, app};

const USAGE: &str = "\
usage: routefr-server <graph> [--addr <host:port>] [--workers <n>]
                      [--isochrones <n>] [--matrix-threads <n>]
                      [--max-matrix-cells <n>]
                      [--max-snap-m <m>] [--max-isochrone-minutes <m>]
                      [--min-isochrone-cell-m <m>]
                      [--geocode <index>] [--max-geocode-queries <n>]

Serves the graph on http://<addr>/ (default 127.0.0.1:8080): GET /route,
POST /matrix, GET /isochrone, GET /snap, GET /info, and a debug page at /;
with --geocode, an address index built by routefr-geocode, GET and POST
/geocode and GET /reverse (POST /geocode takes at most
--max-geocode-queries addresses, default 10000).
Positions are lon,lat. --workers requests are computed at the same time
(default: one per core), of which at most --isochrones isochrones (default:
half the cores, leaving the other workers to routes and matrices); each
matrix, and the grid of each isochrone, uses --matrix-threads threads
(default: one per core). Matrices are limited to --max-matrix-cells cells
(default 25000000), points to --max-snap-m meters from a road (default
5000), isochrones to --max-isochrone-minutes (default 120) and to cells of
at least --min-isochrone-cell-m meters (default 50).";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<()> {
    let mut config = Config::default();
    let mut addr: SocketAddr = "127.0.0.1:8080".parse()?;
    let mut graph_path = None;
    let mut geocode_path = None;
    let mut rest = args;
    while let Some((first, tail)) = rest.split_first() {
        let value = |name: &str| -> Result<&String> {
            tail.first()
                .ok_or_else(|| format!("{name} needs a value\n{USAGE}").into())
        };
        let mut takes_value = true;
        match first.as_str() {
            "--addr" => addr = value(first)?.parse()?,
            "--workers" => config.workers = value(first)?.parse()?,
            "--isochrones" => config.isochrones = value(first)?.parse()?,
            "--matrix-threads" => config.matrix_threads = value(first)?.parse()?,
            "--max-matrix-cells" => config.max_matrix_cells = value(first)?.parse()?,
            "--max-snap-m" => config.max_snap_m = value(first)?.parse()?,
            "--max-isochrone-minutes" => config.max_isochrone_minutes = value(first)?.parse()?,
            "--min-isochrone-cell-m" => config.min_isochrone_cell_m = value(first)?.parse()?,
            "--geocode" => geocode_path = Some(value(first)?.as_str()),
            "--max-geocode-queries" => config.max_geocode_queries = value(first)?.parse()?,
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            path if !path.starts_with("--") && graph_path.is_none() => {
                graph_path = Some(path);
                takes_value = false;
            }
            _ => return Err(format!("unexpected argument {first:?}\n{USAGE}").into()),
        }
        rest = if takes_value { &tail[1..] } else { tail };
    }
    let path = graph_path.ok_or(USAGE)?;
    if config.workers == 0 || config.isochrones == 0 || config.matrix_threads == 0 {
        return Err("--workers, --isochrones and --matrix-threads must be at least 1".into());
    }
    if config.min_isochrone_cell_m.is_nan() || config.min_isochrone_cell_m < 1.0 {
        return Err("--min-isochrone-cell-m must be at least 1".into());
    }

    // The address index loads while the graph does.
    let (graph, load_time, geocoder) = std::thread::scope(|s| -> Result<_> {
        let geocoder = s.spawn(|| -> std::result::Result<Option<Geocoder>, String> {
            let Some(index) = geocode_path else {
                return Ok(None);
            };
            let start = Instant::now();
            let g = Geocoder::load(index).map_err(|e| format!("{index}: {e}"))?;
            let s = g.stats();
            eprintln!(
                "address index {index} loaded in {:.2} s: {} streets, {} localities, {} house numbers",
                start.elapsed().as_secs_f64(),
                s.streets,
                s.localities,
                s.numbers
            );
            Ok(Some(g))
        });
        let start = Instant::now();
        let graph = RoadGraph::load(path).map_err(|e| format!("{path}: {e}"));
        let load_time = start.elapsed();
        let geocoder = geocoder
            .join()
            .expect("the address index thread panicked")?;
        let graph = graph?;
        Ok((graph, load_time, geocoder))
    })?;
    let start = Instant::now();
    let service = Service::with_geocoder(graph, geocoder, config);
    eprintln!(
        "graph {path} loaded in {:.2} s, index built in {:.2} s; {} workers, {} threads per matrix",
        load_time.as_secs_f64(),
        start.elapsed().as_secs_f64(),
        service.config().workers,
        service.config().matrix_threads
    );

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind(addr).await?;
        eprintln!("listening on http://{}/", listener.local_addr()?);
        #[cfg(target_os = "macos")]
        let listener = PatientListener(listener);
        axum::serve(listener, app(service))
            .with_graceful_shutdown(async {
                // Without a signal handler, stop at once (Ctrl-C).
                tokio::signal::ctrl_c().await.ok();
            })
            .await?;
        eprintln!("stopped");
        Ok(())
    })
}
