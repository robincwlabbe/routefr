"""Visuals of the README: benchmark charts (SVG) and maps of API answers (WebP).

    python3 -I scripts/readme_visuals.py charts
    python3 -I scripts/readme_visuals.py maps --server http://127.0.0.1:8080 \\
        --tours data/visuals/tournees.geojson

charts: draws docs/images/{matrices,routes,accuracy}-{en,fr}.svg, in English
for README.md and in French for README.fr.md. The timings are the figures of
docs/PERFORMANCES.md (copied below); the gaps come from the 1,000 France
routes of scripts/compare_osrm.sh (data/compare/france-roads/results.csv).

maps: asks a routefr-server that holds the France graph for a route (Paris to
Ajaccio, ferry included) and for isochrones (Paris, 15 to 60 min), takes the
delivery routes written by crates/routefr-py/examples/tournees.py --geojson,
draws each on OpenStreetMap tiles and saves it with headless Chrome into
docs/images/{route,isochrones,tours}.webp (made by cwebp, of libwebp: `brew
install webp` or `apt install webp`). The pages, the PNG screenshots and
Chrome's profile go to data/visuals/; the tiles come from
tile.openstreetmap.org (a few dozen per map, within its usage policy).

Python's standard library only.
"""

import argparse
import csv
import functools
import http.server
import json
import math
import shutil
import subprocess
import sys
import threading
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
IMAGES = ROOT / "docs" / "images"
WORK = ROOT / "data" / "visuals"

# Chart tokens (light surface): text inks, hairlines, series colors.
INK = "#191919"
INK_2 = "#666666"
GRID = "#e7e7e7"
AXIS = "#c2c2c2"
BORDER = "rgba(11,11,11,0.10)"
ROUTEFR = "#257de0"  # categorical slot 1
OSRM = "#f47230"  # categorical slot 2
FONT = "system-ui, -apple-system, 'Segoe UI', Helvetica, Arial, sans-serif"

# docs/PERFORMANCES.md, France: end-to-end HTTP matrices (best of 3), in ms.
MATRICES = [  # (size, routefr 8 threads JSON, OSRM table JSON)
    (100, 5, 153),
    (1000, 69, 2160),
    (5000, 988, 21900),
]
# docs/PERFORMANCES.md, France: one route at a time, median / p99, in ms.
ROUTES = [  # (kind, stat, routefr, OSRM)
    ("geometry", "median", 0.85, 5.16),
    ("geometry", "p99", 1.45, 9.57),
    ("plain", "median", 0.29, 2.35),
    ("plain", "p99", 0.39, 3.86),
]

TEXT = {
    "en": {
        "footer": "Apple M1 Pro (8 cores, 16 GB) · OSRM 26.11.0 (CH) · OpenStreetMap France,"
                  " 2026-12-20 · details in docs/PERFORMANCES.md",
        "matrices_title": "Travel time matrices across France, over HTTP",
        "matrices_sub": "End-to-end time of a request, JSON answer, best of 3; routefr on 8"
                        " threads. Lower is better; each panel has its own scale.",
        "faster": "{}× faster",
        "routefr_m": "routefr",
        "osrm_m": "OSRM table",
        "routes_title": "Route queries across France",
        "routes_sub": "1,000 random routes (539 km median), one client on a kept"
                      " connection. Lower is better.",
        "geometry": "With geometry (GeoJSON)",
        "plain": "Time and distance only",
        "median": "median",
        "p99": "99th percentile",
        "routefr_r": "routefr",
        "osrm_r": "OSRM route",
        "accuracy_title": "Travel time against OSRM, 1,000 routes across France",
        "accuracy_sub": "Gap (routefr − OSRM) / OSRM, in bins of 0.02 point. Median −0.01 %,"
                        " 95 % of routes within 0.07 %, largest 0.39 %.",
        "routes_axis": "routes",
        "ref": "same time as OSRM",
    },
    "fr": {
        "footer": "Apple M1 Pro (8 cœurs, 16 Go) · OSRM 26.11.0 (CH) · OpenStreetMap France,"
                  " 20/12/2026 · détail dans docs/PERFORMANCES.md",
        "matrices_title": "Matrices de temps sur la France, par HTTP",
        "matrices_sub": "Temps de bout en bout d'une requête, réponse JSON, meilleur de 3 ;"
                        " routefr sur 8 threads. Plus court est meilleur ; chaque panneau a son"
                        " échelle.",
        "faster": "{} × plus rapide",
        "routefr_m": "routefr",
        "osrm_m": "OSRM table",
        "routes_title": "Trajets sur la France",
        "routes_sub": "1 000 trajets au hasard (539 km en médiane), un client sur une"
                      " connexion gardée. Plus court est meilleur.",
        "geometry": "Avec géométrie (GeoJSON)",
        "plain": "Temps et distance seuls",
        "median": "médiane",
        "p99": "99e centile",
        "routefr_r": "routefr",
        "osrm_r": "OSRM route",
        "accuracy_title": "Temps de trajet face à OSRM, 1 000 trajets en France",
        "accuracy_sub": "Écart (routefr − OSRM) / OSRM, par tranches de 0,02 point. Médiane"
                        " −0,01 %, 95 % des trajets à moins de 0,07 %, au plus 0,39 %.",
        "routes_axis": "trajets",
        "ref": "même temps qu'OSRM",
    },
}


def number(value, lang, decimals=0):
    """A number with the language's separators (1,000.5 or 1 000,5)."""
    text = f"{value:,.{decimals}f}"
    if lang == "fr":
        text = text.replace(",", "\u202f").replace(".", ",")
    return text


def duration(ms, lang):
    """A duration in ms, or in s from one second."""
    if ms >= 1000:
        return number(ms / 1000, lang, 2 if ms < 10000 else 1) + " s"
    if ms >= 10 or isinstance(ms, int):
        return number(ms, lang) + " ms"
    return number(ms, lang, 2) + " ms"


def esc(text):
    return text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")


def text(x, y, content, size=13, fill=INK, weight=400, anchor="start", extra=""):
    return (f'<text x="{x:.1f}" y="{y:.1f}" font-size="{size}" fill="{fill}" '
            f'font-weight="{weight}" text-anchor="{anchor}"{extra}>{esc(content)}</text>')


def hbar(x, y, width, height, fill):
    """A horizontal bar from the baseline at x: square there, 4 px rounded at its end."""
    r = min(4.0, width / 2, height / 2)
    if width <= 0:
        return ""
    return (f'<path d="M{x:.1f},{y:.1f} h{width - r:.1f} a{r},{r} 0 0 1 {r},{r} '
            f'v{height - 2 * r:.1f} a{r},{r} 0 0 1 {-r},{r} h{-(width - r):.1f} z" fill="{fill}"/>')


def vbar(x, base, width, height, fill):
    """A column from the baseline: square at the bottom, 4 px rounded at the top."""
    if height <= 0:
        return ""
    r = min(4.0, width / 2, height / 2)
    return (f'<path d="M{x:.1f},{base:.1f} v{-(height - r):.1f} a{r},{r} 0 0 1 {r},{-r} '
            f'h{width - 2 * r:.1f} a{r},{r} 0 0 1 {r},{r} v{height - r:.1f} z" fill="{fill}"/>')


def legend(x, y, items):
    """Swatch and name for each series, in a row."""
    out = []
    for color, name in items:
        out.append(f'<rect x="{x}" y="{y - 10}" width="12" height="12" rx="3" fill="{color}"/>')
        out.append(text(x + 18, y, name, 13, INK))
        x += 18 + 7.5 * len(name) + 22
    return out


def svg(width, height, body, title):
    return "\n".join([
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" '
        f'viewBox="0 0 {width} {height}" font-family="{FONT}" role="img">',
        f"<title>{esc(title)}</title>",
        f'<rect x="0.5" y="0.5" width="{width - 1}" height="{height - 1}" rx="10" '
        f'fill="#ffffff" stroke="{BORDER}"/>',
        *body,
        "</svg>",
        "",
    ])


def wrap(content, width, size):
    """Lines of at most `width` px, by an average glyph width (0.5 em)."""
    lines, line = [], ""
    for word in content.split(" "):
        if line and len(line + " " + word) * size * 0.5 > width:
            lines.append(line)
            line = word
        else:
            line = (line + " " + word).strip()
    return lines + [line]


def finish(t, width, height, title, sub, body):
    """Title, subtitle (wrapped), the chart pushed down by the extra lines, the footer."""
    lines = wrap(t[sub].replace(" %", "\u00a0%"), width - 56, 13)
    dy = 18 * (len(lines) - 1)
    head = [text(28, 40, t[title], 18, INK, 600)]
    head += [text(28, 63 + 18 * k, line, 13, INK_2) for k, line in enumerate(lines)]
    return svg(width, height + dy, head + [f'<g transform="translate(0,{dy})">', *body, "</g>",
                                          text(28, height + dy - 18, t["footer"], 11, INK_2)],
               t[title])


def chart_matrices(lang):
    t = TEXT[lang]
    width, height = 820, 272
    body = legend(28, 98, [(ROUTEFR, t["routefr_m"]), (OSRM, t["osrm_m"])])
    gap = 28
    panel_w = (width - 56 - 2 * gap) / 3
    top = 132
    for k, (size, ours, theirs) in enumerate(MATRICES):
        x0 = 28 + k * (panel_w + gap)
        ratio = theirs / ours
        body.append(text(x0, top, f"{number(size, lang)} × {number(size, lang)}", 15, INK, 600))
        body.append(text(x0, top + 21, t["faster"].format(number(ratio, lang, 1 if ratio < 10 else 0)),
                         13, INK_2))
        scale = (panel_w - 70) / theirs
        base = top + 38
        body.append(f'<line x1="{x0}" y1="{base - 4}" x2="{x0}" y2="{base + 58}" stroke="{AXIS}"/>')
        for row, (value, color) in enumerate([(ours, ROUTEFR), (theirs, OSRM)]):
            y = base + row * 30
            w = max(value * scale, 2)
            body.append(hbar(x0, y, w, 22, color))
            body.append(text(x0 + w + 6, y + 16, duration(value, lang), 13, INK))
    return finish(t, width, height, "matrices_title", "matrices_sub", body)


def chart_routes(lang):
    t = TEXT[lang]
    width, height = 820, 440
    body = legend(28, 98, [(ROUTEFR, t["routefr_r"]), (OSRM, t["osrm_r"])])
    x0, x1, top = 200, 730, 124
    top_value = 10.0
    scale = (x1 - x0) / top_value
    rows_h = 2 * 30 + 4 * 38 + 14
    for tick in range(0, 11, 2):
        x = x0 + tick * scale
        body.append(f'<line x1="{x:.1f}" y1="{top - 6}" x2="{x:.1f}" y2="{top + rows_h}" '
                    f'stroke="{GRID if tick else AXIS}"/>')
        body.append(text(x, top + rows_h + 18, f"{tick} ms", 12, INK_2, anchor="middle"))
    y = top
    previous = None
    for kind, stat, ours, theirs in ROUTES:
        if kind != previous:
            if previous is not None:
                y += 14
            body.append(text(28, y + 16, t[kind], 13, INK, 600))
            y += 30
            previous = kind
        body.append(text(x0 - 12, y + 15, t[stat], 13, INK_2, anchor="end"))
        for row, (value, color) in enumerate([(ours, ROUTEFR), (theirs, OSRM)]):
            by = y + row * 16
            w = value * scale
            body.append(hbar(x0, by, w, 14, color))
            body.append(text(x0 + w + 6, by + 11.5, duration(value, lang), 12, INK))
        y += 38
    return finish(t, width, height, "routes_title", "routes_sub", body)


def gaps(path):
    rows = list(csv.DictReader(open(path, newline="")))
    return [(float(r["routefr_s"]) - float(r["aligned_s"])) / float(r["aligned_s"]) * 100
            for r in rows]


def chart_accuracy(lang, values):
    t = TEXT[lang]
    width, height = 820, 410
    body = []
    step = 0.02
    low, high = -0.40, 0.14
    nbins = round((high - low) / step)
    counts = [0] * nbins
    for v in values:
        counts[min(max(int(math.floor((v - low) / step)), 0), nbins - 1)] += 1
    x0, x1, base, top = 80, 792, 336, 112
    y_max = 400
    yscale = (base - top) / y_max
    slot = (x1 - x0) / nbins
    for tick in range(0, y_max + 1, 100):
        y = base - tick * yscale
        body.append(f'<line x1="{x0}" y1="{y:.1f}" x2="{x1}" y2="{y:.1f}" '
                    f'stroke="{GRID if tick else AXIS}"/>')
        body.append(text(x0 - 8, y + 4, number(tick, lang), 12, INK_2, anchor="end"))
    body.append(text(x0 - 8, top - 12, t["routes_axis"], 12, INK_2, anchor="end"))
    for k, count in enumerate(counts):
        h = count * yscale
        if count and h < 1.5:
            h = 1.5
        body.append(vbar(x0 + k * slot + 1, base, slot - 2, h, ROUTEFR))
    for tick in [-0.4, -0.3, -0.2, -0.1, 0.0, 0.1]:
        x = x0 + (tick - low) / step * slot
        label = ("+" if tick > 0 else "") + number(tick, lang, 1).replace("-", "−") + " %"
        if tick == 0:
            label = "0 %"
        body.append(f'<line x1="{x:.1f}" y1="{base}" x2="{x:.1f}" y2="{base + 5}" stroke="{AXIS}"/>')
        body.append(text(x, base + 20, label, 12, INK_2, anchor="middle"))
    zero = x0 + (0 - low) / step * slot
    body.append(f'<line x1="{zero:.1f}" y1="{top - 4}" x2="{zero:.1f}" y2="{base}" '
                f'stroke="{INK_2}" stroke-width="1.5" stroke-dasharray="6 4"/>')
    body.append(text(zero + 8, top + 8, t["ref"], 12, INK_2))
    return finish(t, width, height, "accuracy_title", "accuracy_sub", body)


def charts(args):
    IMAGES.mkdir(parents=True, exist_ok=True)
    values = gaps(args.results)
    for lang in ("en", "fr"):
        for name, content in [("matrices", chart_matrices(lang)), ("routes", chart_routes(lang)),
                              ("accuracy", chart_accuracy(lang, values))]:
            path = IMAGES / f"{name}-{lang}.svg"
            path.write_text(content, encoding="utf-8")
            print(f"written: {path.relative_to(ROOT)}")


# Maps ---------------------------------------------------------------------

PAGE = """<!doctype html>
<html><head><meta charset="utf-8">
<link rel="stylesheet" href="https://unpkg.com/leaflet@1.9.4/dist/leaflet.css">
<script src="https://unpkg.com/leaflet@1.9.4/dist/leaflet.js"></script>
<style>
html, body { margin: 0; }
#map { width: WIDTHpx; height: HEIGHTpx; background: #f2efe9; }
.leaflet-tile-pane { filter: grayscale(0.85) brightness(1.05) contrast(0.9); }
.leaflet-control-attribution { font: 12px FONT; }
.label { font: 600 15px FONT; color: #191919; white-space: nowrap;
  text-shadow: 0 0 2px #fff, 0 0 3px #fff, 0 0 5px #fff, 0 0 8px #fff; }
.label.italic { font-style: italic; font-weight: 500; }
.legend { position: absolute; z-index: 1000; left: 16px; bottom: 16px; background: #fff;
  border-radius: 8px; padding: 10px 14px; box-shadow: 0 1px 4px rgba(0,0,0,.18);
  font: 14px FONT; color: #191919; }
.legend div { display: flex; align-items: center; gap: 8px; margin: 3px 0; }
.legend span { display: inline-block; width: 22px; height: 14px; border-radius: 3px; }
</style></head>
<body><div id="map"></div>
<script>
const map = L.map("map", { zoomControl: false, zoomSnap: 1, fadeAnimation: false,
  zoomAnimation: false }).setView([46.6, 2.5], 6);  // layers need a view to be drawn
map.attributionControl.setPrefix("routefr · Leaflet");
L.tileLayer("https://tile.openstreetmap.org/{z}/{x}/{y}.png",
  { maxZoom: 19, attribution: "© OpenStreetMap contributors" }).addTo(map);
function fit(bounds, options) { map.fitBounds(bounds, options); }
function label(latlng, text, cls, dx, dy) {
  L.marker(latlng, { icon: L.divIcon({ className: "", iconSize: null,
    html: `<div class="label ${cls || ""}" style="transform: translate(${dx}px, ${dy}px)">${text}</div>` }),
    interactive: false }).addTo(map);
}
function dot(latlng, color, radius) {
  return L.circleMarker(latlng, { radius, color: "#fff", weight: 2, fillColor: color,
    fillOpacity: 1 }).addTo(map);
}
SCRIPT
</script></body></html>
"""

ROUTE_SCRIPT = """
const coords = DATA.geometry.coordinates.map(([lon, lat]) => [lat, lon]);
// Split at the ferry: the one jump of more than 50 km between two points.
const parts = [[coords[0]]];
const ferries = [];
for (let i = 1; i < coords.length; i++) {
  if (map.distance(coords[i - 1], coords[i]) > 50000) {
    ferries.push([coords[i - 1], coords[i]]);
    parts.push([]);
  }
  parts[parts.length - 1].push(coords[i]);
}
for (const p of parts) L.polyline(p, { color: "#fff", weight: 8, opacity: 0.9 }).addTo(map);
for (const f of ferries) L.polyline(f, { color: "#257de0", weight: 4, dashArray: "2 9",
  lineCap: "round" }).addTo(map);
for (const p of parts) L.polyline(p, { color: "#257de0", weight: 4.5 }).addTo(map);
const a = coords[0], b = coords[coords.length - 1];
dot(a, "#191919", 7); dot(b, "#191919", 7);
label(a, "Paris", "", 14, -10); label(b, "Ajaccio", "", 14, -10);
for (const f of ferries) {
  dot(f[0], "#257de0", 5);
  label(f[0], "Nice", "", 12, -8);
  const mid = [(f[0][0] + f[1][0]) / 2, (f[0][1] + f[1][1]) / 2];
  label(mid, "ferry", "italic", 10, -10);
}
fit(L.latLngBounds(coords), { padding: [48, 48] });
"""

ISOCHRONE_SCRIPT = """
const ramp = { 15: "#0f4a96", 30: "#2370cd", 45: "#519ced", 60: "#84b9f3" };
const polygons = DATA.features.filter(f => f.geometry.type === "MultiPolygon")
  .sort((x, y) => y.properties.minutes - x.properties.minutes);
let bounds = null;
for (const f of polygons) {
  const layer = L.geoJSON(f, { style: { stroke: false,
    fillColor: ramp[f.properties.minutes], fillOpacity: 0.55 } }).addTo(map);
  if (!bounds) bounds = layer.getBounds();
}
const point = DATA.features.find(f => f.geometry.type === "Point").geometry.coordinates;
dot([point[1], point[0]], "#191919", 6);
label([point[1], point[0]], "Paris", "", 12, -10);
const legend = document.createElement("div");
legend.className = "legend";
legend.innerHTML = [15, 30, 45, 60].map(m =>
  `<div><span style="background:${ramp[m]}"></span>${m} min</div>`).join("");
document.body.appendChild(legend);
fit(bounds, { padding: [24, 24] });
"""

TOURS_SCRIPT = """
const colors = ["#257de0", "#f47230", "#00b894"];
const lines = DATA.features.filter(f => f.geometry.type === "LineString");
const stops = DATA.features.filter(f => f.geometry.type === "Point");
for (const f of lines) L.geoJSON(f, { style: { color: "#fff", weight: 7, opacity: 0.9 } }).addTo(map);
for (const f of lines) L.geoJSON(f, { style: { color: colors[f.properties.tournee - 1],
  weight: 3.5 } }).addTo(map);
for (const f of stops) {
  const [lon, lat] = f.geometry.coordinates;
  dot([lat, lon], colors[f.properties.tournee - 1], 5);
}
const depot = DATA.depot;
L.circleMarker([depot[1], depot[0]], { radius: 8, color: "#fff", weight: 2.5,
  fillColor: "#191919", fillOpacity: 1 }).addTo(map);
label([depot[1], depot[0]], "Rungis", "", 14, -10);
const all = stops.map(f => [f.geometry.coordinates[1], f.geometry.coordinates[0]]);
all.push([depot[1], depot[0]]);
fit(L.latLngBounds(all), { padding: [36, 36] });
"""


def fetch(url):
    with urllib.request.urlopen(url, timeout=120) as answer:
        return json.load(answer)


def page(script, data, width, height):
    """The map has a fixed size: headless Chrome may size its window after the script ran."""
    return (PAGE.replace("FONT", FONT).replace("WIDTH", str(width)).replace("HEIGHT", str(height))
            .replace("SCRIPT", "const DATA = " + json.dumps(data) + ";\n" + script))


def chrome_path(given):
    if given:
        return given
    for candidate in ["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
                      shutil.which("google-chrome"), shutil.which("chromium"),
                      shutil.which("chromium-browser")]:
        if candidate and Path(candidate).exists():
            return candidate
    sys.exit("Chrome not found: give it with --chrome")


def maps(args):
    if not shutil.which("cwebp"):
        sys.exit("cwebp not found: brew install webp, or apt install webp")
    IMAGES.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    server = args.server.rstrip("/")
    pages = {
        "route": (ROUTE_SCRIPT, fetch(f"{server}/route?from=2.3499,48.8530&to=8.7369,41.9192")),
        "isochrones": (ISOCHRONE_SCRIPT,
                       fetch(f"{server}/isochrone?point=2.3499,48.8530&minutes=15,30,45,60&cell=200")),
    }
    if args.tours:
        tours = json.loads(Path(args.tours).read_text())
        tours["depot"] = [float(v) for v in args.depot.split(",")]
        pages["tours"] = (TOURS_SCRIPT, tours)
    for name, (script, data) in pages.items():
        (WORK / f"{name}.html").write_text(page(script, data, args.width, args.height),
                                           encoding="utf-8")

    # Served over HTTP: the tile servers want a Referer, which file:// pages lack.
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=str(WORK))
    httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    port = httpd.server_address[1]
    try:
        for name in pages:
            out = WORK / f"{name}.png"
            subprocess.run([
                chrome_path(args.chrome), "--headless=new", "--disable-gpu", "--hide-scrollbars",
                "--no-first-run", "--no-default-browser-check",
                f"--user-data-dir={WORK / 'chrome-profile'}",
                f"--window-size={args.width},{args.height}",
                f"--force-device-scale-factor={args.scale}",
                f"--virtual-time-budget={args.wait_ms}",
                f"--screenshot={out}", f"http://127.0.0.1:{port}/{name}.html",
            ], check=True, capture_output=True)
            final = IMAGES / f"{name}.webp"
            subprocess.run(["cwebp", "-quiet", "-m", "6", "-q", str(args.quality),
                            "-resize", str(args.image_width), "0", str(out), "-o", str(final)],
                           check=True)
            print(f"written: {final.relative_to(ROOT)}")
    finally:
        httpd.shutdown()


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    c = sub.add_parser("charts", help="benchmark charts, SVG")
    c.add_argument("--results", default=str(ROOT / "data/compare/france-roads/results.csv"))
    m = sub.add_parser("maps", help="maps of API answers, WebP")
    m.add_argument("--server", default="http://127.0.0.1:8080",
                   help="a routefr-server holding the France graph")
    m.add_argument("--tours", help="GeoJSON written by tournees.py --geojson")
    m.add_argument("--depot", default="2.3530,48.7520", help="the depot of --tours, lon,lat")
    m.add_argument("--chrome", help="path of Chrome or Chromium")
    m.add_argument("--width", type=int, default=1000)
    m.add_argument("--height", type=int, default=760)
    m.add_argument("--scale", type=float, default=2)
    m.add_argument("--wait-ms", type=int, default=20000, help="time given to load the tiles")
    m.add_argument("--quality", type=int, default=80, help="of the WebP files")
    m.add_argument("--image-width", type=int, default=1600, help="of the WebP files, in pixels")
    args = parser.parse_args()
    charts(args) if args.command == "charts" else maps(args)


if __name__ == "__main__":
    main()
