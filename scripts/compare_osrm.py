#!/usr/bin/env python3
"""Compares routefr route times and distances with OSRM servers.

Reads the pairs written by `routefr-osm pairs`, asks each OSRM server for the
same origin and destination, and reports relative gaps
(routefr - OSRM) / OSRM. If the pairs carry their route shape
(`pairs --geometry`), also reports how much of each routefr route OSRM
follows too: the share of its length made of the same segments, in the same
direction. Called by scripts/compare_osrm.sh.

routefr models turn costs and restrictions like OSRM, minimizes duration
and has its own access rules: the like-for-like variant is `aligned`. Gaps
above 15 % against the stock OSRM profile are attributed: a gap that
disappears with the duration weight comes from OSRM's "routability"
weighting, one that disappears with the routefr access rules comes from
them; what remains needs a look. The largest gaps against `aligned` are
listed too.

Standard library only.
"""

import argparse
import csv
import http.client
import json
import math
import statistics
import sys
import urllib.parse
from pathlib import Path

THRESHOLD = 0.15


def parse_args():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--pairs", required=True, type=Path)
    p.add_argument(
        "--osrm",
        action="append",
        required=True,
        metavar="NAME=URL",
        help="OSRM server, e.g. default=http://127.0.0.1:5001 (repeatable)",
    )
    p.add_argument("--out", required=True, type=Path)
    return p.parse_args()


class Osrm:
    def __init__(self, url):
        u = urllib.parse.urlsplit(url)
        self.host, self.port = u.hostname, u.port or 80
        self.conn = http.client.HTTPConnection(self.host, self.port, timeout=30)

    def route(self, a, b, geometry=False):
        """Duration (s), distance (m) and shape (polyline6 or None) from a to
        b, each (lat, lon); None if no route."""
        overview = "full&geometries=polyline6" if geometry else "false"
        path = (
            f"/route/v1/driving/{a[1]:.7f},{a[0]:.7f};{b[1]:.7f},{b[0]:.7f}"
            f"?overview={overview}&alternatives=false&steps=false"
        )
        for attempt in range(2):
            try:
                self.conn.request("GET", path)
                body = json.loads(self.conn.getresponse().read())
                break
            except (http.client.HTTPException, ConnectionError):
                if attempt:
                    raise
                self.conn = http.client.HTTPConnection(self.host, self.port, timeout=30)
        if body.get("code") != "Ok" or not body.get("routes"):
            return None
        r = body["routes"][0]
        return r["duration"], r["distance"], r.get("geometry")


def decode_polyline6(s):
    """Points (lat, lon) in 1e-6 degree of an encoded polyline."""
    points, i, lat, lon = [], 0, 0, 0
    while i < len(s):
        delta = []
        for _ in range(2):
            shift = result = 0
            while True:
                b = ord(s[i]) - 63
                i += 1
                result |= (b & 0x1F) << shift
                shift += 5
                if b < 0x20:
                    break
            delta.append(~(result >> 1) if result & 1 else result >> 1)
        lat += delta[0]
        lon += delta[1]
        points.append((lat, lon))
    return points


def segment_m(a, b):
    """Approximate length in meters between two points in 1e-6 degree."""
    lat = math.radians((a[0] + b[0]) / 2e6)
    dy = (a[0] - b[0]) * 0.111_32
    dx = (a[1] - b[1]) * 0.111_32 * math.cos(lat)
    return math.hypot(dx, dy)


def overlap(ours, theirs):
    """Share of the length of route `ours` made of segments of `theirs`,
    travelled in the same direction."""
    segments = set(zip(theirs, theirs[1:]))
    total = shared = 0.0
    for a, b in zip(ours, ours[1:]):
        d = segment_m(a, b)
        total += d
        if (a, b) in segments:
            shared += d
    return shared / total if total > 0 else 1.0


def quantile(sorted_values, q):
    if not sorted_values:
        return float("nan")
    i = min(len(sorted_values) - 1, max(0, round(q * (len(sorted_values) - 1))))
    return sorted_values[i]


def stats(gaps):
    if not gaps:
        return None
    a = sorted(abs(g) for g in gaps)
    return {
        "n": len(gaps),
        "median_abs": statistics.median(a),
        "median_signed": statistics.median(gaps),
        "mean_signed": statistics.fmean(gaps),
        "p90_abs": quantile(a, 0.90),
        "p95_abs": quantile(a, 0.95),
        "max_abs": a[-1],
        "over_5": sum(1 for g in a if g > 0.05),
        "over_15": sum(1 for g in a if g > THRESHOLD),
    }


def fmt_stats(label, s):
    if s is None:
        return f"{label:<34} (no data)"
    pct = lambda x: f"{100 * x:6.2f} %"
    return (
        f"{label:<34} n={s['n']:<5} median |gap| {pct(s['median_abs'])}"
        f"  median {pct(s['median_signed'])}  p90 {pct(s['p90_abs'])}"
        f"  p95 {pct(s['p95_abs'])}  max {pct(s['max_abs'])}"
        f"  >5 %: {s['over_5']:<4} >15 %: {s['over_15']}"
    )


def rel(ours, theirs):
    return (ours - theirs) / theirs if theirs > 0 else float("inf")


def main():
    args = parse_args()
    servers = {}
    for spec in args.osrm:
        name, _, url = spec.partition("=")
        servers[name] = Osrm(url)
    names = list(servers)
    base = names[0]

    with args.pairs.open() as f:
        pairs = list(csv.DictReader(f))
    with_shapes = bool(pairs) and "geometry" in pairs[0]

    rows = []
    for p in pairs:
        a = (float(p["src_lat"]), float(p["src_lon"]))
        b = (float(p["dst_lat"]), float(p["dst_lon"]))
        row = {
            "id": p["id"],
            "src": f"{a[0]:.7f},{a[1]:.7f}",
            "dst": f"{b[0]:.7f},{b[1]:.7f}",
            "routefr_s": int(p["time_ms"]) / 1000,
            "routefr_m": int(p["distance_m"]),
        }
        ours = decode_polyline6(p["geometry"]) if with_shapes else None
        for name in names:
            r = servers[name].route(a, b, geometry=with_shapes)
            row[f"{name}_s"], row[f"{name}_m"], shape = r if r else (None, None, None)
            if with_shapes:
                row[f"{name}_overlap"] = (
                    None if shape is None else round(overlap(ours, decode_polyline6(shape)), 4)
                )
        rows.append(row)

    out = []
    out.append(f"pairs: {len(rows)}  (gap = (routefr - OSRM) / OSRM)")
    out.append("")
    summary = {}
    for name in names:
        ok = [r for r in rows if r[f"{name}_s"] is not None]
        t = stats([rel(r["routefr_s"], r[f"{name}_s"]) for r in ok])
        d = stats([rel(r["routefr_m"], r[f"{name}_m"]) for r in ok])
        summary[name] = {"failed": len(rows) - len(ok), "time": t, "distance": d}
        out.append(f"routefr vs OSRM {name} ({len(rows) - len(ok)} OSRM failures)")
        out.append(fmt_stats("  time", t))
        out.append(fmt_stats("  distance", d))
        if with_shapes:
            shares = sorted(r[f"{name}_overlap"] for r in ok)
            o = {
                "median": statistics.median(shares),
                "mean": statistics.fmean(shares),
                "p10": quantile(shares, 0.10),
                "identical": sum(1 for x in shares if x >= 0.999),
            }
            summary[name]["overlap"] = o
            out.append(
                f"  {'route shared with OSRM':<32} median {100 * o['median']:6.2f} %"
                f"  mean {100 * o['mean']:6.2f} %  p10 {100 * o['p10']:6.2f} %"
                f"  same route (>= 99.9 %): {o['identical']}"
            )
    out.append("")

    # OSRM against itself: what restrictions and turn penalties change.
    for other in names[1:]:
        ok = [r for r in rows if r[f"{base}_s"] is not None and r[f"{other}_s"] is not None]
        t = stats([rel(r[f"{base}_s"], r[f"{other}_s"]) for r in ok])
        changed = sum(1 for r in ok if abs(r[f"{base}_s"] - r[f"{other}_s"]) > 0.05)
        summary[f"{base} vs {other}"] = {"time": t, "changed": changed}
        out.append(f"OSRM {base} vs OSRM {other}: {changed} pairs with a different duration")
        out.append(fmt_stats("  time", t))
    out.append("")

    # Attribution of the large gaps against the stock profile.
    def gap(r, name):
        s = r[f"{name}_s"]
        return None if s is None else rel(r["routefr_s"], s)

    big = [r for r in rows if gap(r, base) is not None and abs(gap(r, base)) > THRESHOLD]
    categories = {}
    for r in big:
        def close(name):
            g = gap(r, name) if name in names else None
            return g is not None and abs(g) <= THRESHOLD

        if close("duration-weight"):
            cat = "routability weight"
        elif close("aligned"):
            cat = "access rules"
        else:
            cat = "to examine"
        r["category"] = cat
        categories[cat] = categories.get(cat, 0) + 1
    out.append(f"time gaps > {100 * THRESHOLD:.0f} % against OSRM {base}: {len(big)}")
    for cat, n in sorted(categories.items(), key=lambda kv: -kv[1]):
        out.append(f"  {n:5}  {cat}")
    to_examine = [r for r in big if r["category"] == "to examine"]
    if to_examine:
        out.append("")
        out.append("to examine (id, src, dst, routefr s, " + ", ".join(f"{n} s" for n in names) + "):")
        for r in sorted(to_examine, key=lambda r: -abs(gap(r, base))):
            vals = ", ".join("-" if r[f"{n}_s"] is None else f"{r[f'{n}_s']:.1f}" for n in names)
            out.append(f"  {r['id']:>5} {r['src']} -> {r['dst']}: {r['routefr_s']:.1f}, {vals}")

    # Like for like: the largest gaps against the aligned variant.
    like = "aligned"
    if like in names:
        ranked = sorted(
            (r for r in rows if gap(r, like) is not None),
            key=lambda r: -abs(gap(r, like)),
        )
        out.append("")
        out.append(f"largest time gaps against OSRM {like} (id, src, dst, routefr s, OSRM s, gap"
                   + (", route shared" if with_shapes else "") + "):")
        for r in ranked[:15]:
            shared = f", {100 * r[f'{like}_overlap']:.0f} %" if with_shapes else ""
            out.append(
                f"  {r['id']:>5} {r['src']} -> {r['dst']}: {r['routefr_s']:.1f}, "
                f"{r[f'{like}_s']:.1f}, {100 * gap(r, like):+.2f} %{shared}"
            )

    text = "\n".join(out) + "\n"
    sys.stdout.write(text)
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / "summary.txt").write_text(text)
    (args.out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    fields = list(rows[0].keys()) + ["category"] if rows else []
    with (args.out / "results.csv").open("w", newline="") as f:
        w = csv.DictWriter(f, fieldnames=fields, restval="")
        w.writeheader()
        w.writerows(rows)


if __name__ == "__main__":
    main()
