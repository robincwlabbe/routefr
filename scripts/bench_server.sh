#!/usr/bin/env bash
# Latency of routefr-server under load, with routefr-load: routes, snapping
# and isochrones between random points, from 1 to 32 clients at once.
#
#   scripts/bench_server.sh <graph> <points.csv>
#
# The points are lat,lon lines (routefr-osm points). The server runs with
# its defaults (one worker per core) on port 5220; its memory is read after
# loading and after each run: on macOS the physical footprint (vmmap), which
# counts compressed memory, as well as the resident set, which drops under
# memory pressure. Results go to the standard output.
set -euo pipefail
cd "$(dirname "$0")/.."

PORT=5220
graph=${1:?usage: scripts/bench_server.sh <graph> <points.csv>}
points=${2:?usage: scripts/bench_server.sh <graph> <points.csv>}
cargo build --release --quiet -p routefr-server

target/release/routefr-server "$graph" --addr "127.0.0.1:$PORT" 2>&1 | sed 's/^/  server: /' &
sleep 0.2
pid=$(pgrep -f "routefr-server $graph --addr 127.0.0.1:$PORT" | head -1)
trap 'kill "$pid" 2> /dev/null || true' EXIT
for _ in $(seq 1 120); do
    curl -s "http://127.0.0.1:$PORT/info" > /dev/null 2>&1 && break
    sleep 0.5
done

memory() {
    local rss
    rss=$(ps -o rss= -p "$pid" | awk '{ printf "%.0f MB", $1 / 1024 }')
    if command -v vmmap > /dev/null; then
        echo "footprint $(vmmap --summary "$pid" 2> /dev/null | awk '/^Physical footprint:/ { print $3 }'), resident $rss"
    else
        echo "resident $rss"
    fi
}
load() {
    target/release/routefr-load "127.0.0.1:$PORT" "$points" "$@"
    echo "  server memory: $(memory)"
}
echo "graph $graph, points $points"
echo "server memory after loading: $(memory)"
for clients in 1 8 32; do load --kind route --clients "$clients" --requests 5000; done
load --kind route-cost --clients 8 --requests 5000
load --kind snap --clients 8 --requests 5000
for clients in 1 8; do load --kind isochrone --minutes 15 --clients "$clients" --requests 200; done
load --kind isochrone --minutes 60 --clients 8 --requests 40
