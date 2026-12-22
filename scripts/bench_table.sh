#!/usr/bin/env bash
# Benchmarks routefr's matrices against OSRM's table service, end to end, on
# the same random points of the roads, and compares their values.
#
#   scripts/bench_table.sh <extract.osm.pbf> [sizes="100 1000 5000"] [seed=1]
#
# Needs the graph and the OSRM data (variant aligned) that
# scripts/compare_osrm.sh prepares. For each size n, n random points on the
# roads are both the sources and the targets:
#   - routefr: the matrix command, on one thread and on every core, output in
#     the binary format (D6) and in JSON;
#   - routefr-server: one POST /matrix, JSON and binary over HTTP, on a server
#     whose matrices use one thread and on one using every core (the binary
#     answer must equal the command's file);
#   - OSRM: one table request (CH, durations and distances) to osrm-routed
#     in Docker, JSON over HTTP.
# Each timing is the best of 3 runs. Results in data/compare/<extract>/table/.
# One service runs at a time (on France, each holds gigabytes): the matrix
# command, then each server, then OSRM; the report comes last.
#
# Needs Docker and python3 (standard library only). OSRM_NATIVE=1 runs the
# OSRM installed on the machine instead (see compare_osrm.sh).
set -euo pipefail
cd "$(dirname "$0")/.."

IMAGE=ghcr.io/project-osrm/osrm-backend:v26.11.0-debian
PORT=5200
# routefr-server: one thread per matrix, and every core.
SERVER_PORTS=(5211 5212)

pbf=${1:?usage: scripts/bench_table.sh <extract.osm.pbf> [sizes] [seed]}
sizes=${2:-100 1000 5000}
seed=${3:-1}
name=$(basename "$pbf" .osm.pbf)
graph=data/graphs/$name.graph
osrm=data/osrm/$name/aligned
out=data/compare/$name/table
if [[ ! -f $graph || ! -f $osrm/prepared.stamp ]]; then
    echo "missing graph or OSRM data: run scripts/compare_osrm.sh $pbf first" >&2
    exit 1
fi
mkdir -p "$out"
cargo build --release --quiet -p routefr-osm -p routefr-server

native=${OSRM_NATIVE:-}
if [[ -n $native ]]; then
    source scripts/osrm/native.sh
fi
container=routefr-osrm-table
server=
cleanup() {
    docker rm -f "$container" > /dev/null 2>&1 || true
    if [[ -n $server ]]; then kill "$server" 2> /dev/null || true; fi
}
docker rm -f "$container" > /dev/null 2>&1 || true
trap cleanup EXIT
bench() {
    # shellcheck disable=SC2086 # sizes is a list
    python3 -I scripts/bench_table.py "$@" --graph "$graph" --out "$out" --seed "$seed" $sizes
}
# Waits up to 10 minutes for a server to answer the given URL.
wait_for() {
    for _ in $(seq 1 1200); do
        curl -s "$1" 2> /dev/null | grep -q "$2" && return 0
        sleep 0.5
    done
    echo "no answer from $1 within 10 minutes" >&2
    exit 1
}

bench points
bench command
cores=$(sysctl -n hw.ncpu 2> /dev/null || nproc)
for k in 0 1; do
    threads=$([[ $k == 0 ]] && echo 1 || echo "$cores")
    label=$([[ $k == 0 ]] && echo "1 thread" || echo "$cores threads")
    target/release/routefr-server "$graph" --addr "127.0.0.1:${SERVER_PORTS[k]}" \
        --matrix-threads "$threads" --max-matrix-cells 100000000 2> "$out/server-$k.log" &
    server=$!
    wait_for "http://127.0.0.1:${SERVER_PORTS[k]}/info" nodes
    bench server --url "http://127.0.0.1:${SERVER_PORTS[k]}" --label "$label" --index "$k"
    kill "$server"
    wait "$server" 2> /dev/null || true
    server=
done
if [[ -n $native ]]; then
    osrm-routed --algorithm ch --max-table-size 10000 -i 127.0.0.1 -p "$PORT" \
        "$osrm/$name.osrm" > "$out/osrm.log" 2>&1 &
    server=$!
else
    docker run -d --rm --name "$container" -p "127.0.0.1:$PORT:5000" \
        -v "$PWD/$osrm:/data:ro" "$IMAGE" \
        osrm-routed --algorithm ch --max-table-size 10000 "/data/$name.osrm" > /dev/null
fi
wait_for "http://127.0.0.1:$PORT/nearest/v1/driving/0,0" '"code"'
bench osrm --url "http://127.0.0.1:$PORT" --label "$([[ -n $native ]] && echo native || echo Docker)"
docker rm -f "$container" > /dev/null 2>&1 || true
if [[ -n $server ]]; then
    kill "$server"
    wait "$server" 2> /dev/null || true
    server=
fi
bench report | tee "$out/summary.txt"
