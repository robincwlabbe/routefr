//! routefr-load: latency of a routefr server under load. Several clients,
//! each on its own keep-alive connection, send requests between random
//! points of a file one after the other; the latency of each request is
//! measured from its first byte sent to the last byte of its answer.
//! Standard library only: a minimal HTTP/1.1 client.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::ExitCode;
use std::time::{Duration, Instant};

const USAGE: &str = "\
usage: routefr-load <host:port> <points.csv> [--kind <kind>] [--clients <n>]
                    [--requests <n>] [--minutes <m>] [--seed <n>]

Sends --requests requests (default 2000) from --clients clients at once
(default 8), each on its own connection, to the routefr server at
<host:port>, between random points of the CSV file (lat,lon lines, as
`routefr-osm points` writes them). Kinds: route (default, GeoJSON geometry),
route-cost (no geometry), snap, isochrone (one limit of --minutes, default
15). Prints the throughput, the latency percentiles and the server's own
computing time (Server-Timing).";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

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

struct Options {
    addr: String,
    points: String,
    kind: String,
    clients: usize,
    requests: usize,
    minutes: u64,
    seed: u64,
}

fn options(args: &[String]) -> Result<Options> {
    let mut positional = Vec::new();
    let mut o = Options {
        addr: String::new(),
        points: String::new(),
        kind: "route".into(),
        clients: 8,
        requests: 2000,
        minutes: 15,
        seed: 1,
    };
    let mut rest = args;
    while let Some((first, tail)) = rest.split_first() {
        let value = || -> Result<&String> {
            tail.first()
                .ok_or_else(|| format!("{first} needs a value\n{USAGE}").into())
        };
        match first.as_str() {
            "--kind" => o.kind = value()?.clone(),
            "--clients" => o.clients = value()?.parse()?,
            "--requests" => o.requests = value()?.parse()?,
            "--minutes" => o.minutes = value()?.parse()?,
            "--seed" => o.seed = value()?.parse()?,
            arg if !arg.starts_with("--") => {
                positional.push(arg.to_owned());
                rest = tail;
                continue;
            }
            _ => return Err(format!("unexpected argument {first:?}\n{USAGE}").into()),
        }
        rest = &tail[1..];
    }
    let [addr, points] = <[String; 2]>::try_from(positional).map_err(|_| USAGE)?;
    if o.clients == 0 || o.requests == 0 {
        return Err("--clients and --requests must be at least 1".into());
    }
    if !matches!(
        o.kind.as_str(),
        "route" | "route-cost" | "snap" | "isochrone"
    ) {
        return Err(format!("unknown kind {:?}\n{USAGE}", o.kind).into());
    }
    Ok(Options { addr, points, ..o })
}

/// `lon,lat` of each `lat,lon` line; other lines (a header) are skipped.
fn read_points(path: &str) -> Result<Vec<String>> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let points: Vec<String> = text
        .lines()
        .filter_map(|line| {
            let (lat, lon) = line.split_once(',')?;
            let (lat, lon): (f64, f64) = (lat.trim().parse().ok()?, lon.trim().parse().ok()?);
            Some(format!("{lon:.7},{lat:.7}"))
        })
        .collect();
    if points.len() < 2 {
        return Err(format!("{path}: fewer than 2 points").into());
    }
    Ok(points)
}

/// The paths to request, between random points (xorshift64*).
fn paths(o: &Options, points: &[String]) -> Vec<String> {
    let mut state = o.seed.max(1);
    let mut pick = || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        let r = state.wrapping_mul(0x2545_f491_4f6c_dd1d);
        &points[(r % points.len() as u64) as usize]
    };
    (0..o.requests)
        .map(|_| match o.kind.as_str() {
            "route" => format!("/route?from={}&to={}", pick(), pick()),
            "route-cost" => format!("/route?from={}&to={}&geometry=none", pick(), pick()),
            "snap" => format!("/snap?point={}", pick()),
            _ => format!("/isochrone?point={}&minutes={}", pick(), o.minutes),
        })
        .collect()
}

/// One request's latency, server time, answer size and status.
struct Sample {
    latency: Duration,
    server_ms: Option<f64>,
    bytes: usize,
    ok: bool,
}

/// A keep-alive HTTP/1.1 connection.
struct Connection {
    host: String,
    reader: BufReader<TcpStream>,
}

impl Connection {
    fn open(addr: &str) -> Result<Self> {
        let stream = TcpStream::connect(addr).map_err(|e| format!("{addr}: {e}"))?;
        stream.set_nodelay(true)?;
        Ok(Self {
            host: addr.to_owned(),
            reader: BufReader::new(stream),
        })
    }

    fn get(&mut self, path: &str) -> Result<Sample> {
        let start = Instant::now();
        let request = format!("GET {path} HTTP/1.1\r\nHost: {}\r\n\r\n", self.host);
        self.reader.get_mut().write_all(request.as_bytes())?;
        let mut line = String::new();
        self.reader.read_line(&mut line)?;
        let ok = line.split_whitespace().nth(1) == Some("200");
        let (mut length, mut server_ms) = (None, None);
        loop {
            line.clear();
            if self.reader.read_line(&mut line)? == 0 {
                return Err("connection closed".into());
            }
            let header = line.trim_end();
            if header.is_empty() {
                break;
            }
            let Some((name, value)) = header.split_once(':') else {
                continue;
            };
            let value = value.trim();
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.parse::<usize>()?);
            } else if name.eq_ignore_ascii_case("server-timing") {
                server_ms = value
                    .split(',')
                    .find_map(|m| m.trim().strip_prefix("compute;dur="))
                    .and_then(|d| d.parse().ok());
            }
        }
        let length = length.ok_or("an answer without Content-Length")?;
        let mut body = vec![0; length];
        self.reader.read_exact(&mut body)?;
        Ok(Sample {
            latency: start.elapsed(),
            server_ms,
            bytes: length,
            ok,
        })
    }
}

fn run(args: &[String]) -> Result<()> {
    let o = options(args)?;
    let points = read_points(&o.points)?;
    let paths = paths(&o, &points);
    // Request i goes to client i % clients.
    let per_client: Vec<Vec<&str>> = (0..o.clients)
        .map(|c| {
            paths
                .iter()
                .skip(c)
                .step_by(o.clients)
                .map(String::as_str)
                .collect()
        })
        .collect();
    // One request per client first, not measured: the server makes its
    // routers then.
    let mut connections = Vec::new();
    for client in &per_client {
        let mut connection = Connection::open(&o.addr)?;
        if let Some(path) = client.first() {
            connection.get(path)?;
        }
        connections.push(connection);
    }

    let start = Instant::now();
    let results: Vec<Result<Vec<Sample>>> = std::thread::scope(|scope| {
        let handles: Vec<_> = connections
            .into_iter()
            .zip(&per_client)
            .map(|(mut connection, client)| {
                scope.spawn(move || -> Result<Vec<Sample>> {
                    client.iter().map(|path| connection.get(path)).collect()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|_| Err("a client panicked".into())))
            .collect()
    });
    let elapsed = start.elapsed();
    let mut samples = Vec::new();
    for r in results {
        samples.extend(r?);
    }

    let failed = samples.iter().filter(|s| !s.ok).count();
    let mut latencies: Vec<f64> = samples
        .iter()
        .map(|s| s.latency.as_secs_f64() * 1000.0)
        .collect();
    let mut server: Vec<f64> = samples.iter().filter_map(|s| s.server_ms).collect();
    let bytes: usize = samples.iter().map(|s| s.bytes).sum();
    println!(
        "{} {} requests from {} clients in {:.2} s: {:.0} requests/s, {} failed, {:.1} kB per answer",
        samples.len(),
        o.kind,
        o.clients,
        elapsed.as_secs_f64(),
        samples.len() as f64 / elapsed.as_secs_f64(),
        failed,
        bytes as f64 / samples.len() as f64 / 1000.0
    );
    println!("  latency (ms)  {}", percentiles(&mut latencies));
    println!("  server (ms)   {}", percentiles(&mut server));
    Ok(())
}

fn percentiles(values: &mut [f64]) -> String {
    if values.is_empty() {
        return "none".into();
    }
    values.sort_by(f64::total_cmp);
    let at = |q: f64| values[((values.len() - 1) as f64 * q).round() as usize];
    format!(
        "median {:7.2}  p90 {:7.2}  p99 {:7.2}  max {:7.2}",
        at(0.5),
        at(0.9),
        at(0.99),
        at(1.0)
    )
}
