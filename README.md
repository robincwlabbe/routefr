# routefr

[![CI](https://github.com/robincwlabbe/routefr/actions/workflows/ci.yml/badge.svg)](https://github.com/robincwlabbe/routefr/actions/workflows/ci.yml)

*[Français](README.fr.md)*

A road routing engine in Rust on OpenStreetMap, for France (mainland and
Corsica), built to feed optimisation problems: travel time and distance
matrices first, then A → B routes, isochrones and geocoding on the French
national address database (Base Adresse Nationale, BAN).

- **Matrices**: 1,000 × 1,000 over all of France in 0.04 to 0.05 s over
  HTTP on 8 cores, 26 to 42 times faster than OSRM's `table`, with a
  median time gap of 0.02 % to OSRM. From Python, matrices come back as
  numpy arrays, computed in process.
- **Routes**: under 1 ms (median) with geometry across France; turn costs
  and turn restrictions, barriers, ferries to Corsica and the islands.
- **Isochrones**: GeoJSON polygons, one hour of driving in about 30 ms.
- **Geocoding**: 99.5 to 100 % of BAN addresses found, typos included, in
  0.02 ms (median); batch and reverse geocoding.
- **One profile**: car, fixed at import. No turn-by-turn instructions, map
  matching, live traffic or public transport.

## In pictures

<table>
<tr>
<td width="50%"><img src="docs/images/route.webp" alt="Route from Paris to Ajaccio on a map, through the Rhône valley to Nice, then by ferry to Corsica"></td>
<td width="50%"><img src="docs/images/isochrones.webp" alt="Areas reached by car from Paris in 15, 30, 45 and 60 minutes"></td>
</tr>
<tr>
<td>Paris → Ajaccio: 16 h 25 min and 1,189 km, the ferry from Nice included (<code>GET /route</code>).</td>
<td>What Paris reaches by car in 15, 30, 45 and 60 min (<code>GET /isochrone</code>).</td>
</tr>
</table>

![Three delivery routes from Rungis across the south of Paris](docs/images/tours.webp)

*45 addresses of the BAN around Rungis, their 46 × 46 time matrix computed
in process in 2 ms, and the routes of three vans solved by PyVRP in 10 s
([`tournees.py`](crates/routefr-py/examples/tournees.py)).*

![Matrices: routefr 5 ms against 153 ms for OSRM at 100 × 100, 52 ms against 2.16 s at 1,000 × 1,000, 830 ms against 21.9 s at 5,000 × 5,000](docs/images/matrices-en.svg)

![Travel time gap to OSRM on 1,000 routes across France: median −0.01 %, 95 % within 0.07 %, largest 0.39 %](docs/images/accuracy-en.svg)

![Route latency: with geometry, median 0.85 ms against 5.16 ms for OSRM; time and distance only, 0.29 ms against 2.35 ms](docs/images/routes-en.svg)

Conditions, commands and every figure:
[`docs/PERFORMANCES.md`](docs/PERFORMANCES.md). The images are made by
[`scripts/readme_visuals.py`](scripts/readme_visuals.py).

The project documentation is in French; this page is the English entry
point.

## Quick start

Needs Rust 1.100 or newer and, to build the whole workspace, Python 3.10
or newer.

```bash
git clone https://github.com/robincwlabbe/routefr.git
cd routefr
mkdir -p data/osm data/graphs
curl -L -o data/osm/monaco-latest.osm.pbf https://download.geofabrik.de/europe/monaco-latest.osm.pbf
cargo build --release -p routefr-osm -p routefr-server
target/release/routefr-osm import data/osm/monaco-latest.osm.pbf data/graphs/monaco.graph
target/release/routefr-server data/graphs/monaco.graph
```

Then open <http://127.0.0.1:8080/> for the control page, or call the API.
Positions are **longitude first** (`lon,lat`), as in GeoJSON and OSRM;
times are in milliseconds and distances in meters.

```bash
curl 'http://127.0.0.1:8080/route?from=7.4280,43.7397&to=7.4155,43.7275'
curl -X POST -H 'Content-Type: application/json' \
    -d '{"sources": [[7.4280, 43.7397], [7.4155, 43.7275]]}' http://127.0.0.1:8080/matrix
curl 'http://127.0.0.1:8080/isochrone?point=7.4280,43.7397&minutes=5,10'
```

With Docker, from the image published for each version
([`ghcr.io/robincwlabbe/routefr`](https://github.com/robincwlabbe/routefr/pkgs/container/routefr), linux/amd64 and
linux/arm64; it holds the binaries, the data comes from a volume):

```bash
docker run --rm -v "$PWD/data:/data" --entrypoint routefr-osm ghcr.io/robincwlabbe/routefr \
    import /data/osm/monaco-latest.osm.pbf /data/graphs/monaco.graph
docker run --rm -p 8080:8080 -v "$PWD/data:/data" ghcr.io/robincwlabbe/routefr /data/graphs/monaco.graph
```

`docker build -t routefr .` builds the same image from the sources.

From Python (`scripts/setup_py.sh` then `scripts/check_py.sh` build and
install the module; [uv](https://docs.astral.sh/uv/) needed):

```python
import routefr

graph = routefr.Graph("data/graphs/monaco.graph")
times_ms, distances_m = graph.matrix([(7.4280, 43.7397), (7.4155, 43.7275)])
```

## Documentation (in French)

| | |
|---|---|
| [`docs/GUIDE.md`](docs/GUIDE.md) | install, prepare data, server options, sizing, Docker and systemd deployment, use cases |
| [`docs/DONNEES.md`](docs/DONNEES.md) | data sources, licences and attribution, sizes, updates |
| [`docs/PERFORMANCES.md`](docs/PERFORMANCES.md) | benchmarks against OSRM 26.11.0: machine, versions, commands, results |
| [`docs/openapi.yaml`](docs/openapi.yaml) | the HTTP API, OpenAPI 3.1 |
| [`docs/DECISIONS.md`](docs/DECISIONS.md) | architecture decisions and their reasons |
| [`docs/SUIVI.md`](docs/SUIVI.md), [`docs/FEUILLE_DE_ROUTE.md`](docs/FEUILLE_DE_ROUTE.md) | progress log with every measurement, roadmap |
| [`crates/routefr-py/routefr.pyi`](crates/routefr-py/routefr.pyi) | the Python module's API |

The Rust API documentation builds with `cargo doc --workspace --no-deps
--open`.

## Workspace

| crate | |
|---|---|
| `routefr-core` | CSR graph, reference Dijkstra, contraction hierarchies, matrices, isochrones |
| `routefr-osm` | OSM import, car profile, graph file, router; `routefr-osm` binary |
| `routefr-server` | HTTP API (axum) and control page; `routefr-server`, `routefr-load` binaries |
| `routefr-geocode` | BAN geocoding: address index, reverse geocoding; `routefr-geocode` binary |
| `routefr-py` | Python module `routefr` (PyO3): numpy matrices, routes, geocoding |

## Contributing

See [`CONTRIBUTING.md`](CONTRIBUTING.md). `scripts/check.sh` runs the
format check, clippy (warnings are errors), the tests and the
documentation build.

## License

The code is licensed under either of [MIT](LICENSE-MIT) or
[Apache-2.0](LICENSE-APACHE), at your option. The data it reads has its
own licences: OpenStreetMap is under the ODbL ("© OpenStreetMap
contributors"), the BAN under the Licence Ouverte 2.0; see
[`docs/DONNEES.md`](docs/DONNEES.md#licences-et-attribution).

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in the work by you, as defined in the Apache-2.0
license, shall be dual licensed as above, without any additional terms or
conditions.
