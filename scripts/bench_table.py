"""Times routefr's matrix command, routefr-server and OSRM's table service
on the same points, and compares their durations and distances.

Run by scripts/bench_table.sh in phases, one service at a time (each holds
a whole graph in memory: on France, two would not fit in 16 GB): points,
command, each server, OSRM, then the report, which reads what the phases
recorded in the output folder. Standard library only.
"""

import argparse
import array
import collections
import http.client
import json
import os
import re
import statistics
import subprocess
import sys
import time
import urllib.request

ROUTEFR = "target/release/routefr-osm"
RUNS = 3
# A response cut short is asked again, at most this many times per run.
RETRIES = 2
# Responses cut short and asked again, noted in the report.
incomplete = 0
# Values are compared on matrices up to this size: parsing OSRM's JSON for
# 5000 x 5000 points would need gigabytes in Python.
COMPARE_MAX = 1000
TIMINGS = re.compile(
    r"snapped in ([\d.]+) ms, matrix in ([\d.]+) ms \((\d+) threads\), written in ([\d.]+) ms"
)


def run_routefr(graph, points, out, threads):
    """Best of RUNS: (process seconds, snapping + matrix + output seconds,
    matrix seconds)."""
    best = None
    for _ in range(RUNS):
        start = time.perf_counter()
        done = subprocess.run(
            [ROUTEFR, "matrix", graph, points, "--out", out, "--threads", str(threads)],
            capture_output=True,
            text=True,
            check=True,
        )
        wall = time.perf_counter() - start
        m = TIMINGS.search(done.stderr)
        if not m:
            sys.exit(f"unexpected output of the matrix command:\n{done.stderr}")
        snap, matrix, _, write = (float(x) / 1000 for x in m.groups())
        result = (wall, snap + matrix + write, matrix)
        best = result if best is None else min(best, result)
    return best


def osrm_url(base, points):
    coords = ";".join(f"{lon},{lat}" for lat, lon in points)
    return f"{base}/table/v1/driving/{coords}?annotations=duration,distance"


def fetch(request):
    """(seconds until the whole response is received, body), read by
    pieces. On France, one 400 MB response in some twenty came cut short
    (http.client.IncompleteRead) while the server stayed up and curl never
    saw it; such a response is asked again and counted in `incomplete`."""
    global incomplete
    for attempt in range(RETRIES + 1):
        start = time.perf_counter()
        try:
            with urllib.request.urlopen(request, timeout=3600) as response:
                expected = response.headers.get("Content-Length")
                parts = []
                while part := response.read(1 << 20):
                    parts.append(part)
            data = b"".join(parts)
            if expected is None or len(data) == int(expected):
                return time.perf_counter() - start, data
            got = f"{len(data)} bytes of {expected}"
        except http.client.IncompleteRead as e:
            got = f"{len(e.partial)} bytes, {e.expected} missing"
        incomplete += 1
        print(f"  response cut short ({got}), attempt {attempt + 1}", file=sys.stderr)
    sys.exit(f"no whole response in {RETRIES + 1} attempts")


def best_of(request):
    """Best of RUNS fetches: (seconds, body)."""
    return min((fetch(request) for _ in range(RUNS)), key=lambda run: run[0])


def run_osrm(url):
    """Best of RUNS: (seconds until the whole response is received, body)."""
    return best_of(url)


def run_server(base, points, binary):
    """Best of RUNS: (seconds until the whole response is received, body)
    of routefr-server's POST /matrix, the targets being the sources."""
    body = json.dumps({"sources": [[lon, lat] for lat, lon in points]}).encode()
    headers = {"Content-Type": "application/json"}
    if binary:
        headers["Accept"] = "application/octet-stream"
    return best_of(urllib.request.Request(f"{base}/matrix", data=body, headers=headers))


def read_points(path):
    with open(path) as f:
        lines = f.read().split()[1:]
    return [tuple(map(float, line.split(",")[:2])) for line in lines]


def read_matrix(path):
    with open(path, "rb") as f:
        data = f.read()
    if data[:8] != b"RFMATRIX":
        sys.exit(f"{path} is not a routefr matrix")
    words = array.array("I")
    words.frombytes(data[8:])
    if sys.byteorder != "little":
        words.byteswap()
    rows, cols = words[1], words[2]
    cells = rows * cols
    return rows, cols, words[3 : 3 + cells], words[3 + cells : 3 + 2 * cells]


def gaps(ours, theirs):
    """Relative gaps (ours - theirs) / theirs, in %, where theirs > 0."""
    return [100.0 * (a - b) / b for a, b in zip(ours, theirs) if b > 0]


def describe(values):
    if not values:
        return "no cell"
    absolute = sorted(abs(v) for v in values)

    def at(q):
        return absolute[round((len(absolute) - 1) * q)]

    return (
        f"n={len(values)}  median |gap| {at(0.5):6.2f} %  median {statistics.median(values):+6.2f} %"
        f"  p95 {at(0.95):6.2f} %  p99 {at(0.99):6.2f} %  max {absolute[-1]:7.2f} %"
        f"  >5 %: {sum(v > 5 for v in absolute)}  >15 %: {sum(v > 15 for v in absolute)}"
    )


def save_lines(out, phase, lines):
    """Records the timing lines of one phase, by size, for the report."""
    if incomplete:
        last = str(max(int(n) for n in lines))
        lines[last].append(f"  ({incomplete} response(s) cut short and asked again in this phase)")
    with open(f"{out}/phase-{phase}.json", "w") as f:
        json.dump(lines, f)


def phase_points(args):
    for n in args.sizes:
        with open(f"{args.out}/points-{n}.csv", "w") as f:
            subprocess.run(
                [ROUTEFR, "points", args.graph, str(n), "--seed", args.seed], stdout=f, check=True
            )


def phase_command(args):
    cores = os.cpu_count() or 1
    lines = {}
    for n in args.sizes:
        points_file = f"{args.out}/points-{n}.csv"
        lines[n] = []
        for threads in sorted({1, cores}):
            for label, out in (("binary", f"{args.out}/routefr-{n}.bin"), ("JSON", f"{args.out}/routefr-{n}.json")):
                wall, service, matrix = run_routefr(args.graph, points_file, out, threads)
                size = os.path.getsize(out) / 1e6
                lines[n].append(
                    f"  routefr, {threads} thread(s), {label:<6}: process {wall:7.3f} s,"
                    f" service {service:7.3f} s (matrix {matrix:7.3f} s), {size:7.1f} MB"
                )
        print(f"{n} x {n}: command done", flush=True)
    save_lines(args.out, "command", lines)


def phase_server(args):
    label, url = args.label, args.url
    lines = {}
    for n in args.sizes:
        points = read_points(f"{args.out}/points-{n}.csv")
        with open(f"{args.out}/routefr-{n}.bin", "rb") as f:
            command_matrix = f.read()
        lines[n] = []
        for kind, binary in (("JSON", False), ("binary", True)):
            wall, body = run_server(url, points, binary)
            if binary and body != command_matrix:
                sys.exit(f"routefr-server ({label}) and the matrix command differ")
            lines[n].append(
                f"  routefr server, {label}, {kind:<6} over HTTP: {wall:7.3f} s,"
                f" {len(body) / 1e6:7.1f} MB"
            )
        print(f"{n} x {n}: server {label} done", flush=True)
    save_lines(args.out, f"server-{args.index}", lines)


def phase_osrm(args):
    lines = {}
    for n in args.sizes:
        points = read_points(f"{args.out}/points-{n}.csv")
        wall, body = run_osrm(osrm_url(args.url, points))
        lines[n] = [f"  OSRM table, {args.label}, JSON over HTTP: {wall:7.3f} s, {len(body) / 1e6:7.1f} MB"]
        if n <= COMPARE_MAX:
            with open(f"{args.out}/osrm-{n}.json", "wb") as f:
                f.write(body)
        print(f"{n} x {n}: OSRM done", flush=True)
    save_lines(args.out, "osrm", lines)


def phase_report(args):
    print(f"routefr matrix command vs OSRM table (osrm-routed, CH); best of {RUNS} runs")
    print("routefr process: whole command, graph loading included;")
    print("routefr service: snapping + matrix + output, what a server with the graph")
    print("loaded spends; routefr server and OSRM: HTTP request until the whole")
    print("response is received. One of them runs at a time.\n")
    phases = sorted(
        (name for name in os.listdir(args.out) if name.startswith("phase-")),
        key=lambda name: (
            ["command", "server", "osrm"].index(name[6:-5].split("-")[0]),
            name,
        ),
    )
    recorded = []
    for name in phases:
        with open(f"{args.out}/{name}") as f:
            recorded.append(json.load(f))
    comparisons = []
    for n in args.sizes:
        print(f"{n} x {n}")
        for lines in recorded:
            print("\n".join(lines.get(str(n), [])))
        osrm_file = f"{args.out}/osrm-{n}.json"
        if n > COMPARE_MAX or not os.path.exists(osrm_file):
            continue
        points = read_points(f"{args.out}/points-{n}.csv")
        with open(osrm_file, "rb") as f:
            table = json.loads(f.read())
        if table.get("code") != "Ok":
            sys.exit(f"OSRM: {table.get('code')}: {table.get('message')}")
        rows, cols, times, distances = read_matrix(f"{args.out}/routefr-{n}.bin")
        assert (rows, cols) == (n, n)
        ours_t, theirs_t, ours_d, theirs_d = [], [], [], []
        unreachable = 0
        notable = []
        for i in range(n):
            for j in range(n):
                if i == j:
                    continue
                t, d = times[i * n + j], distances[i * n + j]
                ot, od = table["durations"][i][j], table["distances"][i][j]
                if t == 0xFFFFFFFF or ot is None:
                    unreachable += 1
                    continue
                ours_t.append(t / 1000)
                theirs_t.append(ot)
                ours_d.append(d)
                theirs_d.append(od)
                gt = 100 * (t / 1000 - ot) / ot if ot > 0 else 0.0
                gd = 100 * (d - od) / od if od > 0 else 0.0
                if abs(gt) > 5 or abs(gd) > 15:
                    notable.append((i, j, t / 1000, ot, gt, d, od, gd))
        # Cells with a time gap over 5 % or a distance gap over 15 %.
        with open(f"{args.out}/gaps-{n}.csv", "w") as f:
            f.write("source,target,src_lat,src_lon,dst_lat,dst_lon,")
            f.write("routefr_s,osrm_s,time_gap_pct,routefr_m,osrm_m,distance_gap_pct\n")
            for i, j, t, ot, gt, d, od, gd in sorted(notable, key=lambda c: -abs(c[4])):
                (a, b), (c, e) = points[i], points[j]
                f.write(f"{i},{j},{a},{b},{c},{e},{t:.1f},{ot:.1f},{gt:.2f},{d},{od:.1f},{gd:.2f}\n")
        comparisons.append((n, unreachable, gaps(ours_t, theirs_t), gaps(ours_d, theirs_d), notable))

    for n, unreachable, time_gaps, distance_gaps, notable in comparisons:
        print(f"\nvalues, {n} x {n} without the diagonal (gap = (routefr - OSRM) / OSRM),")
        print(f"unreachable on one side: {unreachable}")
        print(f"  time      {describe(time_gaps)}")
        print(f"  distance  {describe(distance_gaps)}")
        print(f"  cells with a time gap > 5 % or a distance gap > 15 %: gaps-{n}.csv")
        for label, keep in (
            ("time gap > 5 %", lambda c: abs(c[4]) > 5),
            ("distance gap > 15 %", lambda c: abs(c[7]) > 15),
        ):
            cells = [c for c in notable if keep(c)]
            points_seen = collections.Counter()
            for c in cells:
                points_seen[c[0]] += 1
                points_seen[c[1]] += 1
            top = ", ".join(f"{p} ({k})" for p, k in points_seen.most_common(5))
            print(f"  points in most cells with a {label} (point, cells): {top or 'none'}")
        print("  largest time gaps (source, target, routefr s, OSRM s, gap):")
        for i, j, t, ot, gt, *_ in sorted(notable, key=lambda c: -abs(c[4]))[:10]:
            print(f"    {i:5} {j:5} {t:8.1f} {ot:8.1f} {gt:+7.2f} %")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("phase", choices=["points", "command", "server", "osrm", "report"])
    parser.add_argument("--graph")
    parser.add_argument("--out", required=True)
    parser.add_argument("--seed", default="1")
    parser.add_argument("--url", help="server or OSRM base URL (server and osrm phases)")
    parser.add_argument("--label", help="name of the server in the report (server and osrm phases)")
    parser.add_argument("--index", default="0", help="order of the server in the report")
    parser.add_argument("sizes", nargs="+", type=int)
    args = parser.parse_args()
    {
        "points": phase_points,
        "command": phase_command,
        "server": phase_server,
        "osrm": phase_osrm,
        "report": phase_report,
    }[args.phase](args)


if __name__ == "__main__":
    main()
