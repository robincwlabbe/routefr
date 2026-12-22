"""Compares the two candidate route solvers of D9 on our own instances.

vrp (reinterpretcat, the vrp-cli binary in data/tools/vrp-cli) and PyVRP
solve the same delivery problems, built from real addresses with routefr:
the same travel times, the same time budget, the same objective (the total
travel time, every client served). Two families:

- cvrp: demands of 1 to 10, vans of 100, no time window;
- vrptw: the same, plus 5 min of service and a 2 h window between 8:00
  and 18:00 for each client, vans out from 7:00 to 19:00.

vrp runs on all cores (its default); PyVRP runs on one core, 8 seeds at
once, so that both use the machine for the same time: the table gives
PyVRP's best of 8 and its median run.

Usage, with the module installed (scripts/check_py.sh):

    data/tools/py/bin/python -I scripts/compare_vrp.py [--sizes 100,200,500,1000]
        [--budgets 10,60] [--vrp-runs 2] [--out data/compare/vrp]

Needs data/graphs/ile-de-france-latest.graph and data/ban/france.geocode.
"""

import argparse
import csv
import json
import math
import multiprocessing
import os
import statistics
import subprocess
import sys
import time
from pathlib import Path

import numpy as np

import routefr

ROOT = Path(__file__).resolve().parents[1]
GRAPH = ROOT / "data/graphs/ile-de-france-latest.graph"
GEOCODE = ROOT / "data/ban/france.geocode"
VRP_CLI = ROOT / "data/tools/vrp-cli/bin/vrp-cli"

#: Paris and its inner suburbs.
AREA = (2.22, 48.78, 2.47, 48.92)
#: Near the Rungis market.
DEPOT = (2.3530, 48.7520)
CAPACITY = 100
DAY = "2026-12-22T00:00:00Z"
HOUR = 3600


def rfc3339(seconds):
    h, rest = divmod(int(seconds), HOUR)
    d, h = divmod(h, 24)
    return f"2026-12-{22 + d:02d}T{h:02d}:{rest // 60:02d}:{rest % 60:02d}Z"


def addresses(geocoder, n, seed):
    """`n` distinct house numbers of the area, by their labels."""
    rng = np.random.default_rng(seed)
    labels = []
    seen = set()
    while len(labels) < n:
        lon, lat = rng.uniform(AREA[0], AREA[2]), rng.uniform(AREA[1], AREA[3])
        found = geocoder.reverse(lon, lat)
        if found and found[0]["type"] == "housenumber" and found[0]["label"] not in seen:
            seen.add(found[0]["label"])
            labels.append(found[0]["label"])
    return labels


def instance(graph, geocoder, n, family, seed):
    """A problem: travel times in seconds between the depot (0) and the
    clients (1 to n), demands, windows and service times."""
    labels = addresses(geocoder, n, seed)
    positions, scores = geocoder.positions(labels)
    assert (scores > 0.9).all(), "addresses found by reverse geocoding are found again"
    points = np.vstack([DEPOT, positions])
    times_ms, _ = graph.matrix(points)
    assert (times_ms != routefr.UNREACHABLE).all()
    times = np.rint(times_ms / 1000).astype(np.int64)
    rng = np.random.default_rng(seed + 1)
    demands = rng.integers(1, 11, n)
    if family == "vrptw":
        starts = HOUR * 8 + rng.integers(0, 17, n) * HOUR // 2  # 8:00 to 16:00
        windows = np.column_stack([starts, starts + 2 * HOUR])
        service = 300
        shift = (7 * HOUR, 19 * HOUR)
    else:
        windows = None
        service = 0
        shift = (7 * HOUR, 31 * HOUR)
    vehicles = math.ceil(0.12 * n) + 5
    return {
        "n": n,
        "family": family,
        "seed": seed,
        "labels": labels,
        "points": points.tolist(),
        "times": times,
        "demands": demands,
        "windows": windows,
        "service": service,
        "shift": shift,
        "vehicles": vehicles,
    }


def pragmatic(inst):
    """The problem and matrix in vrp's pragmatic format."""
    jobs = []
    for i in range(inst["n"]):
        place = {"location": {"index": i + 1}, "duration": inst["service"]}
        if inst["windows"] is not None:
            a, b = inst["windows"][i]
            place["times"] = [[rfc3339(a), rfc3339(b)]]
        jobs.append({"id": f"c{i + 1}", "deliveries": [{"places": [place], "demand": [int(inst["demands"][i])]}]})
    start, end = inst["shift"]
    problem = {
        "plan": {"jobs": jobs},
        "fleet": {
            "vehicles": [
                {
                    "typeId": "van",
                    "vehicleIds": [f"van{k + 1}" for k in range(inst["vehicles"])],
                    "profile": {"matrix": "car"},
                    "costs": {"fixed": 0, "distance": 1, "time": 0},
                    "shifts": [
                        {
                            "start": {"earliest": rfc3339(start), "location": {"index": 0}},
                            "end": {"latest": rfc3339(end), "location": {"index": 0}},
                        }
                    ],
                    "capacity": [CAPACITY],
                }
            ],
            "profiles": [{"name": "car"}],
        },
        "objectives": [{"type": "minimize-unassigned"}, {"type": "minimize-cost"}],
    }
    flat = inst["times"].ravel().tolist()
    # The cost is the "distance": here, the travel time.
    matrix = {"profile": "car", "travelTimes": flat, "distances": flat}
    return problem, matrix


def travel(times, routes):
    """Total travel time of routes given as lists of client locations."""
    return int(sum(times[a, b] for r in routes for a, b in zip([0] + r, r + [0])))


def check(inst, routes):
    """Every client once, loads within capacity, windows kept (arriving
    early means waiting): the solvers' own checks, once more."""
    visited = sorted(c for r in routes for c in r)
    assert visited == list(range(1, inst["n"] + 1)), "every client exactly once"
    times = inst["times"]
    for r in routes:
        assert sum(inst["demands"][c - 1] for c in r) <= CAPACITY
        if inst["windows"] is None:
            continue
        t, here = inst["shift"][0], 0
        for c in r:
            t += times[here, c]
            a, b = inst["windows"][c - 1]
            t = max(t, a)
            assert t <= b, "window kept"
            t += inst["service"]
            here = c
        assert t + times[here, 0] <= inst["shift"][1]


def solve_vrp(problem_file, matrix_file, budget, out_file):
    start = time.perf_counter()
    subprocess.run(
        [str(VRP_CLI), "solve", "pragmatic", str(problem_file), "-m", str(matrix_file),
         "-o", str(out_file), "--max-time", str(int(budget)), "--max-generations", "100000000",
         "--check"],
        check=True, capture_output=True,
    )
    wall = time.perf_counter() - start
    solution = json.loads(out_file.read_text())
    assert not solution.get("unassigned"), "vrp left clients out"
    routes = []
    for tour in solution["tours"]:
        stops = [s["location"]["index"] for s in tour["stops"]]
        routes.append([i for i in stops if i != 0])
    return routes, wall


def pyvrp_data(inst):
    from pyvrp import Client, Depot, Location, ProblemData, VehicleType

    locations = [Location(lon, lat) for lon, lat in inst["points"]]
    clients = []
    for i in range(inst["n"]):
        window = {}
        if inst["windows"] is not None:
            a, b = inst["windows"][i]
            window = {"tw_early": int(a), "tw_late": int(b)}
        clients.append(Client(i + 1, delivery=[int(inst["demands"][i])],
                              service_duration=inst["service"], **window))
    start, end = inst["shift"]
    depot = Depot(0, tw_early=start, tw_late=end)
    van = VehicleType(inst["vehicles"], capacity=[CAPACITY], tw_early=start, tw_late=end,
                      unit_distance_cost=1, unit_duration_cost=0)
    t = inst["times"]
    return ProblemData(locations, clients, [depot], [van], [t], [t])


def pyvrp_run(args):
    """One PyVRP run, in its own process: (routes, wall time)."""
    inst, budget, seed = args
    from pyvrp import solve
    from pyvrp.stop import MaxRuntime

    data = pyvrp_data(inst)
    start = time.perf_counter()
    result = solve(data, stop=MaxRuntime(budget), seed=seed, display=False)
    wall = time.perf_counter() - start
    assert result.best.is_feasible(), "PyVRP found no feasible solution"
    # Clients are numbered from 0, their locations from 1.
    routes = [[a.idx + 1 for a in r.schedule() if a.is_client()] for r in result.best.routes()]
    assert travel(inst["times"], routes) == result.cost(), "the cost is the travel time"
    return routes, wall


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--sizes", default="100,200,500,1000")
    parser.add_argument("--families", default="cvrp,vrptw")
    parser.add_argument("--budgets", default="10,60")
    parser.add_argument("--vrp-runs", type=int, default=2)
    parser.add_argument("--seeds", type=int, default=8, help="PyVRP runs at once")
    parser.add_argument("--out", default=str(ROOT / "data/compare/vrp"))
    args = parser.parse_args()
    out = Path(args.out)
    (out / "runs").mkdir(parents=True, exist_ok=True)

    graph, geocoder = routefr.Graph(GRAPH), routefr.Geocoder(GEOCODE)
    rows = []
    results = out / "results.csv"
    with open(results, "w", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(["family", "clients", "budget_s", "solver", "run", "travel_s", "routes", "wall_s"])
        for family in args.families.split(","):
            for n in map(int, args.sizes.split(",")):
                inst = instance(graph, geocoder, n, family, seed=n)
                problem, matrix = pragmatic(inst)
                name = f"{family}-{n}"
                problem_file, matrix_file = out / f"{name}.problem.json", out / f"{name}.matrix.json"
                problem_file.write_text(json.dumps(problem))
                matrix_file.write_text(json.dumps(matrix))
                for budget in map(int, args.budgets.split(",")):
                    for run in range(args.vrp_runs):
                        routes, wall = solve_vrp(problem_file, matrix_file, budget,
                                                 out / "runs" / f"{name}-{budget}s-vrp{run}.json")
                        check(inst, routes)
                        row = [family, n, budget, "vrp", run, travel(inst["times"], routes), len(routes), round(wall, 2)]
                        writer.writerow(row)
                        rows.append(row)
                        print(*row, flush=True)
                    ctx = multiprocessing.get_context("spawn")
                    with ctx.Pool(args.seeds) as pool:
                        runs = pool.map(pyvrp_run, [(inst, budget, s + 1) for s in range(args.seeds)])
                    for seed, (routes, wall) in enumerate(runs, 1):
                        check(inst, routes)
                        row = [family, n, budget, "pyvrp", seed, travel(inst["times"], routes), len(routes), round(wall, 2)]
                        writer.writerow(row)
                        rows.append(row)
                        print(*row, flush=True)
                    f.flush()
    summary(rows, out / "results.md", args.seeds)


def summary(rows, path, seeds):
    """Per instance and budget: vrp's best and mean, PyVRP's best and
    median, and the gap of each to the best found."""
    lines = [
        f"| famille | clients | budget | vrp, meilleur | vrp, moyenne | PyVRP, meilleur des {seeds} | PyVRP, médiane | écart vrp / PyVRP (meilleurs) |",
        "|---|---|---|---|---|---|---|---|",
    ]
    keys = sorted({(r[0], r[1], r[2]) for r in rows}, key=lambda k: (k[0], k[1], k[2]))
    for family, n, budget in keys:
        vrp = [r[5] for r in rows if (r[0], r[1], r[2], r[3]) == (family, n, budget, "vrp")]
        py = [r[5] for r in rows if (r[0], r[1], r[2], r[3]) == (family, n, budget, "pyvrp")]
        gap = (min(vrp) - min(py)) / min(py) * 100
        h = lambda s: f"{s / HOUR:.2f} h"
        lines.append(f"| {family} | {n} | {budget} s | {h(min(vrp))} | {h(statistics.mean(vrp))} | "
                     f"{h(min(py))} | {h(statistics.median(py))} | {gap:+.1f} % |")
    path.write_text("\n".join(lines) + "\n")
    print("\n".join(lines))


if __name__ == "__main__":
    sys.exit(main())
