"""Delivery routes from a list of addresses, end to end, in one process:
geocoding with the BAN, travel times with routefr, routes with PyVRP.

    data/tools/py/bin/python -I crates/routefr-py/examples/tournees.py \\
        --graph data/graphs/ile-de-france-latest.graph \\
        --geocode data/ban/france.geocode \\
        --addresses clients.csv --depot "2.3530,48.7520" --seconds 30 \\
        --geojson tournees.geojson

The CSV file has a header and a column `adresse`, and optionally
`quantite` (1 by default), `debut` and `fin` (a window, `HH:MM`). Without
`--addresses`, `--random N` draws N addresses from the BAN around the
depot, with random quantities and, with `--windows`, random 2 h windows.

The vans (`--vans`, 20 % more than the loads need by default, and
`--capacity`) leave the depot at `--start` and are back
by `--end`; each stop takes `--service` minutes. The routes minimize the
vans' total time out (driving, service and waiting); every client is
served if it can be. Prints the time of each step and the routes; with
`--geojson`, writes them for a map (geojson.io, QGIS, the routefr page).
"""

import argparse
import csv
import json
import sys
import time
from pathlib import Path

import numpy as np
from pyvrp import Client, Depot, Location, ProblemData, VehicleType, solve
from pyvrp.stop import MaxRuntime

import routefr

#: Below this score, a geocoded address is probably wrong: it is left out.
MIN_SCORE = 0.6


def minutes(hhmm):
    h, m = hhmm.split(":")
    return int(h) * 60 + int(m)


def clock(seconds):
    m = int(round(seconds / 60))
    return f"{m // 60:02d}:{m % 60:02d}"


class Steps:
    """Wall time of each step."""

    def __init__(self):
        self.times = []

    def run(self, name, f, *args, **kwargs):
        start = time.perf_counter()
        result = f(*args, **kwargs)
        self.times.append((name, time.perf_counter() - start))
        print(f"{name}: {self.times[-1][1] * 1000:.0f} ms", flush=True)
        return result


def read_clients(path):
    with open(path, newline="", encoding="utf-8") as f:
        rows = list(csv.DictReader(f))
    if not rows or "adresse" not in rows[0]:
        sys.exit(f"{path}: expected a header with a column 'adresse'")
    return [
        {
            "adresse": r["adresse"],
            "quantite": int(r.get("quantite") or 1),
            "fenetre": (minutes(r["debut"]) * 60, minutes(r["fin"]) * 60)
            if r.get("debut") and r.get("fin")
            else None,
        }
        for r in rows
    ]


def random_clients(geocoder, depot, n, windows, seed=1):
    """n distinct house numbers within about 12 km of the depot."""
    rng = np.random.default_rng(seed)
    clients, seen = [], set()
    while len(clients) < n:
        lon = depot[0] + rng.uniform(-0.16, 0.16)
        lat = depot[1] + rng.uniform(-0.11, 0.11)
        found = geocoder.reverse(lon, lat)
        if not found or found[0]["type"] != "housenumber" or found[0]["label"] in seen:
            continue
        seen.add(found[0]["label"])
        start = 8 * 3600 + int(rng.integers(0, 17)) * 1800
        clients.append({
            "adresse": found[0]["label"],
            "quantite": int(rng.integers(1, 11)),
            "fenetre": (start, start + 7200) if windows else None,
        })
    return clients


def problem(depot, points, times_s, distances_m, clients, args):
    """PyVRP's data: the depot at location 0, client i at location i + 1."""
    locations = [Location(*depot)] + [Location(*p) for p in points]
    start, end = minutes(args.start) * 60, minutes(args.end) * 60
    service = int(args.service * 60)
    pyvrp_clients = []
    for i, c in enumerate(clients):
        window = {}
        if c["fenetre"]:
            window = {"tw_early": c["fenetre"][0], "tw_late": c["fenetre"][1]}
        pyvrp_clients.append(Client(i + 1, delivery=[c["quantite"]], service_duration=service,
                                    required=False, prize=10**9, name=c["adresse"], **window))
    vans = VehicleType(args.vans, capacity=[args.capacity], tw_early=start, tw_late=end,
                       unit_distance_cost=0, unit_duration_cost=1)
    return ProblemData(locations, pyvrp_clients, [Depot(0, tw_early=start, tw_late=end)], [vans],
                       [distances_m.astype(np.int64)], [times_s.astype(np.int64)])


def geojson(graph, depot, points, routes):
    """Each route as a line along the roads, and its stops."""
    features = []
    for k, route in enumerate(routes):
        stops = [depot] + [tuple(points[c - 1]) for c in route["clients"]] + [depot]
        line = []
        for a, b in zip(stops, stops[1:]):
            leg = graph.route(a, b)
            if leg is not None:
                line.extend(leg["geometry"].tolist())
        features.append({
            "type": "Feature",
            "geometry": {"type": "LineString", "coordinates": line},
            "properties": {"tournee": k + 1, "arrets": len(route["clients"]),
                           "depart": clock(route["start"]), "retour": clock(route["end"])},
        })
        for rank, (c, arrival) in enumerate(zip(route["clients"], route["arrivals"]), 1):
            features.append({
                "type": "Feature",
                "geometry": {"type": "Point", "coordinates": list(points[c - 1])},
                "properties": {"tournee": k + 1, "rang": rank, "arrivee": clock(arrival)},
            })
    return {"type": "FeatureCollection", "features": features}


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--graph", default="data/graphs/ile-de-france-latest.graph")
    parser.add_argument("--geocode", default="data/ban/france.geocode")
    parser.add_argument("--addresses", help="CSV file with a column 'adresse'")
    parser.add_argument("--random", type=int, default=200, help="without --addresses")
    parser.add_argument("--windows", action="store_true", help="with --random: 2 h windows")
    parser.add_argument("--depot", default="2.3530,48.7520", help="lon,lat or an address")
    parser.add_argument("--vans", type=int, help="by default, 20 %% more than the loads need")
    parser.add_argument("--capacity", type=int, default=100)
    parser.add_argument("--start", default="07:00")
    parser.add_argument("--end", default="19:00")
    parser.add_argument("--service", type=float, default=5.0, help="minutes a stop")
    parser.add_argument("--seconds", type=float, default=30.0, help="time given to PyVRP")
    parser.add_argument("--geojson", help="write the routes there")
    args = parser.parse_args()

    steps = Steps()
    graph = steps.run("chargement du graphe", routefr.Graph, args.graph)
    geocoder = steps.run("chargement des adresses", routefr.Geocoder, args.geocode)

    try:
        depot = tuple(float(v) for v in args.depot.split(","))
        assert len(depot) == 2
    except (ValueError, AssertionError):
        found = geocoder.search(args.depot, 1)
        if not found:
            sys.exit(f"depot not found: {args.depot}")
        depot = tuple(found[0]["position"])
        print(f"dépôt : {found[0]['label']} (score {found[0]['score']:.2f})")
        if found[0]["score"] < MIN_SCORE:
            sys.exit("the depot's address is probably wrong: give it as lon,lat")

    if args.addresses:
        clients = read_clients(args.addresses)
    else:
        clients = steps.run("tirage des adresses", random_clients, geocoder, depot, args.random,
                            args.windows)
    t0 = time.perf_counter()
    points, scores = steps.run("géocodage", geocoder.positions, [c["adresse"] for c in clients])
    kept = [i for i in range(len(clients)) if scores[i] >= MIN_SCORE]
    for i in sorted(set(range(len(clients))) - set(kept)):
        print(f"  écartée (score {scores[i]:.2f}) : {clients[i]['adresse']}")
    clients = [clients[i] for i in kept]
    points = points[kept]
    on_road, distances = graph.snap(points)
    far = [i for i in range(len(clients)) if distances[i] > 5000]
    if far:
        sys.exit(f"{len(far)} addresses more than 5 km from the graph's roads, e.g. "
                 f"{clients[far[0]]['adresse']}: wrong graph?")

    if args.vans is None:
        load = sum(c["quantite"] for c in clients)
        args.vans = int(np.ceil(1.2 * load / args.capacity)) + 1
        print(f"{args.vans} camionnettes de {args.capacity} pour {load} à livrer")
    times_ms, distances_m = steps.run("matrice", graph.matrix, np.vstack([depot, points]))
    times_s = np.rint(times_ms / 1000).astype(np.int64)
    data = problem(depot, points, times_s, distances_m, clients, args)
    result = steps.run("tournées (PyVRP)", solve, data, stop=MaxRuntime(args.seconds), seed=1)
    total = time.perf_counter() - t0

    routes = []
    for r in result.best.routes():
        visits = [a for a in r.schedule() if a.is_client()]
        routes.append({
            "clients": [a.idx + 1 for a in visits],
            "arrivals": [a.start_time for a in visits],
            "start": r.start_time(),
            "end": r.end_time(),
            "duration": r.duration(),
            "distance": int(sum(distances_m[a, b] for a, b in zip(
                [0] + [a.idx + 1 for a in visits], [a.idx + 1 for a in visits] + [0]))),
            "load": sum(clients[a.idx]["quantite"] for a in visits),
        })
    served = sum(len(r["clients"]) for r in routes)
    print(f"\n{served} clients servis sur {len(clients)}, {len(routes)} tournées")
    if not result.best.is_feasible():
        print("ATTENTION : pas de solution respectant capacités et horaires ; "
              "plus de camionnettes (--vans) ou plus de temps (--seconds) ?")
    for k, r in enumerate(routes, 1):
        print(f"  tournée {k:3d} : {len(r['clients']):3d} arrêts, charge {r['load']:4d}, "
              f"{clock(r['start'])} → {clock(r['end'])}, {r['distance'] / 1000:6.1f} km")
    hours = sum(r["duration"] for r in routes) / 3600
    km = sum(r["distance"] for r in routes) / 1000
    print(f"total : {hours:.1f} h de tournée, {km:.0f} km")
    print(f"\nde la liste d'adresses aux tournées : {total:.1f} s, dont {args.seconds:g} s "
          f"donnés à PyVRP")
    if args.geojson:
        out = steps.run("tracés", geojson, graph, depot, points, routes)
        Path(args.geojson).write_text(json.dumps(out))
        print(f"écrit : {args.geojson}")


if __name__ == "__main__":
    main()
