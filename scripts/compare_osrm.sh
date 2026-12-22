#!/usr/bin/env bash
# Compares routefr with OSRM (car profile) on the same OSM extract.
#
#   scripts/compare_osrm.sh <extract.osm.pbf> [pairs=1000] [seed=1]
#
# 1. Imports the extract with routefr and draws random pairs of points on
#    the roads (uniformly along them), with routefr's time, distance and
#    shape for each (points snapped to the roads, contraction hierarchy).
# 2. Prepares OSRM (CH) in Docker with four profiles:
#      default          stock car profile
#      duration-weight  stock profile, fastest route by duration instead of
#                       the "routability" weight
#      aligned          duration weight and routefr access rules (private
#                       closed, destination open), stock turn model: like
#                       for like with routefr
#      duration-only    aligned without turn penalties or restrictions
#                       (routefr's model before turns)
#    Prepared data is reused while the extract and the variant's own
#    profile are unchanged: editing one profile re-prepares that variant
#    only (half an hour on France).
#    OSRM_VARIANTS="aligned" (for instance) prepares and queries only those:
#    each variant takes about as much disk as the extract takes in memory.
# 3. Queries each OSRM variant for the same pairs and writes the comparison
#    to data/compare/<extract>/ (summary.txt, results.csv): time and
#    distance gaps, and the share of each route OSRM follows too.
#
# Needs Docker with the image below, and python3 (standard library only).
# OSRM_NATIVE=1 runs OSRM installed on the machine instead (the same
# version, for instance `brew install osrm-backend`): on France,
# osrm-extract needs more memory than Docker's virtual machine has.
set -euo pipefail
cd "$(dirname "$0")/.."

IMAGE=ghcr.io/project-osrm/osrm-backend:v26.11.0-debian
read -r -a VARIANTS <<< "${OSRM_VARIANTS:-default duration-weight aligned duration-only}"
native=${OSRM_NATIVE:-}
if [[ -n $native ]]; then
    source scripts/osrm/native.sh
fi

pbf=${1:?usage: scripts/compare_osrm.sh <extract.osm.pbf> [pairs] [seed]}
pairs=${2:-1000}
seed=${3:-1}
name=$(basename "$pbf" .osm.pbf)
out=data/compare/$name
mkdir -p "$out" data/graphs

echo "== routefr: import and $pairs random pairs (seed $seed)"
cargo build --release --quiet -p routefr-osm
/usr/bin/time -l target/release/routefr-osm import "$pbf" "data/graphs/$name.graph" \
    2> "$out/import.log"
grep -vE '^ +[0-9]+  ' "$out/import.log" | grep -v '^$' || true
target/release/routefr-osm pairs "data/graphs/$name.graph" "$pairs" --seed "$seed" --geometry \
    > "$out/pairs.csv"

profile_path() {
    local stock=/opt ours=/profiles
    if [[ -n $native ]]; then
        stock=$OSRM_PROFILES
        ours=scripts/osrm
    fi
    case $1 in
        default) echo "$stock/car.lua" ;;
        *) echo "$ours/car-$1.lua" ;;
    esac
}

# What a variant's prepared data depends on besides the extract: its own
# profile (ours read the stock car.lua, which the image fixes).
profile_stamp() {
    case $1 in
        default) echo stock ;;
        *) shasum "scripts/osrm/car-$1.lua" | cut -d' ' -f1 ;;
    esac
}

containers=()
servers=()
cleanup() {
    if ((${#containers[@]})); then
        docker rm -f "${containers[@]}" > /dev/null 2>&1 || true
    fi
    if ((${#servers[@]})); then
        kill "${servers[@]}" 2> /dev/null || true
    fi
}
trap cleanup EXIT

osrm_args=()
port=5001
for variant in "${VARIANTS[@]}"; do
    dir=data/osrm/$name/$variant
    mkdir -p "$dir"
    profile=$(profile_path "$variant")
    stamp="$IMAGE $(shasum "$pbf" | cut -d' ' -f1) $(profile_stamp "$variant")"
    if [[ ! -f $dir/prepared.stamp || $(cat "$dir/prepared.stamp") != "$stamp" ]]; then
        echo "== OSRM $variant: extract and contract"
        ln -f "$pbf" "$dir/$name.osm.pbf"
        if [[ -n $native ]]; then
            data=$dir
            run=()
        else
            data=/data
            run=(docker run --rm -v "$PWD/$dir:/data" -v "$PWD/scripts/osrm:/profiles:ro" "$IMAGE")
        fi
        ${run[@]+"${run[@]}"} osrm-extract -p "$profile" "$data/$name.osm.pbf" > "$dir/extract.log" 2>&1
        ${run[@]+"${run[@]}"} osrm-contract "$data/$name.osrm" > "$dir/contract.log" 2>&1
        echo "$stamp" > "$dir/prepared.stamp"
    else
        echo "== OSRM $variant: prepared data is up to date"
    fi

    if [[ -n $native ]]; then
        osrm-routed --algorithm ch -i 127.0.0.1 -p "$port" "$dir/$name.osrm" \
            > "$dir/routed.log" 2>&1 &
        servers+=($!)
    else
        container=routefr-osrm-$variant
        docker rm -f "$container" > /dev/null 2>&1 || true
        docker run -d --rm --name "$container" -p "127.0.0.1:$port:5000" \
            -v "$PWD/$dir:/data:ro" "$IMAGE" \
            osrm-routed --algorithm ch "/data/$name.osrm" > /dev/null
        containers+=("$container")
    fi
    osrm_args+=(--osrm "$variant=http://127.0.0.1:$port")
    port=$((port + 1))
done

# A server answers once its data is loaded: seconds for a region, a few
# minutes for France.
echo "== waiting for the OSRM servers"
for arg in "${osrm_args[@]}"; do
    [[ $arg == --osrm ]] && continue
    url=${arg#*=}
    ready=
    for _ in $(seq 1 1200); do
        if curl -sf "$url/nearest/v1/driving/0,0" > /dev/null 2>&1 ||
            curl -s "$url/nearest/v1/driving/0,0" 2> /dev/null | grep -q '"code"'; then
            ready=1
            break
        fi
        sleep 0.5
    done
    if [[ -z $ready ]]; then
        echo "OSRM at $url did not answer within 10 minutes" >&2
        exit 1
    fi
done

echo "== comparing"
python3 -I scripts/compare_osrm.py --pairs "$out/pairs.csv" "${osrm_args[@]}" --out "$out"
