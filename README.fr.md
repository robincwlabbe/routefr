# routefr

[![CI](https://github.com/robincwlabbe/routefr/actions/workflows/ci.yml/badge.svg)](https://github.com/robincwlabbe/routefr/actions/workflows/ci.yml)

*[English](README.md)*

Moteur de routage en Rust sur OpenStreetMap, pour la France, conçu pour
alimenter des problèmes d'optimisation : matrices distance/temps, routage A→B,
isochrones, géocodage sur la Base Adresse Nationale (BAN).

- Installer, servir, déployer : [`docs/GUIDE.md`](docs/GUIDE.md)
- Les données, leurs licences et leur mise à jour : [`docs/DONNEES.md`](docs/DONNEES.md)
- Les performances, contre OSRM : [`docs/PERFORMANCES.md`](docs/PERFORMANCES.md)
- Où on en est : [`docs/SUIVI.md`](docs/SUIVI.md)
- Les étapes : [`docs/FEUILLE_DE_ROUTE.md`](docs/FEUILLE_DE_ROUTE.md)
- Les choix d'architecture : [`docs/DECISIONS.md`](docs/DECISIONS.md)
- Contribuer : [`CONTRIBUTING.md`](CONTRIBUTING.md) ; les versions : [`CHANGELOG.md`](CHANGELOG.md)

## En images

<table>
<tr>
<td width="50%"><img src="docs/images/route.webp" alt="Trajet de Paris à Ajaccio sur une carte, par la vallée du Rhône jusqu'à Nice, puis en ferry jusqu'en Corse"></td>
<td width="50%"><img src="docs/images/isochrones.webp" alt="Zones atteintes en voiture depuis Paris en 15, 30, 45 et 60 minutes"></td>
</tr>
<tr>
<td>Paris → Ajaccio : 16 h 25 min et 1 189 km, ferry depuis Nice compris (<code>GET /route</code>).</td>
<td>Ce que Paris atteint en voiture en 15, 30, 45 et 60 min (<code>GET /isochrone</code>).</td>
</tr>
</table>

![Trois tournées de livraison depuis Rungis dans le sud de Paris](docs/images/tours.webp)

*45 adresses de la BAN autour de Rungis, leur matrice de temps 46 × 46
calculée dans le processus en 2 ms, et les tournées de trois camionnettes
résolues par PyVRP en 10 s
([`tournees.py`](crates/routefr-py/examples/tournees.py)).*

![Matrices : routefr 5 ms contre 153 ms pour OSRM en 100 × 100, 69 ms contre 2,16 s en 1 000 × 1 000, 988 ms contre 21,9 s en 5 000 × 5 000](docs/images/matrices-fr.svg)

![Écart de temps avec OSRM sur 1 000 trajets en France : médiane −0,01 %, 95 % à moins de 0,07 %, au plus 0,39 %](docs/images/accuracy-fr.svg)

![Trajets : avec géométrie, médiane 0,85 ms contre 5,16 ms pour OSRM ; temps et distance seuls, 0,29 ms contre 2,35 ms](docs/images/routes-fr.svg)

Conditions, commandes et tous les chiffres :
[`docs/PERFORMANCES.md`](docs/PERFORMANCES.md). Les images sont faites par
[`scripts/readme_visuals.py`](scripts/readme_visuals.py).

```bash
git clone https://github.com/robincwlabbe/routefr.git
cd routefr
scripts/check.sh
```

Les commandes ci-dessous supposent l'extrait de Monaco dans `data/osm/`
(voir [`docs/DONNEES.md`](docs/DONNEES.md) pour le télécharger).

Importer un extrait OSM et calculer un trajet :

```bash
cargo run --release -p routefr-osm -- import data/osm/monaco-latest.osm.pbf data/graphs/monaco.graph
cargo run --release -p routefr-osm -- route data/graphs/monaco.graph 43.7397,7.4280 43.7275,7.4155
```

Sur la France entière (extrait Geofabrik de 5,1 Go), l'import tient sur
une machine de 16 Go (voir `docs/SUIVI.md` pour le temps et la mémoire).
L'extrait couvre la métropole et la Corse, reliée par les ferries, comme
les îles sans pont et les bacs (D23) ; pas l'outre-mer. Un graphe d'une
version précédente du format est refusé : il faut réimporter l'extrait.

Une matrice entre des points (CSV `lat,lon`) et des isochrones à 15, 30 et
60 min, avec une page de contrôle autonome :

```bash
cargo run --release -p routefr-osm -- points data/graphs/monaco.graph 100 > data/points.csv
cargo run --release -p routefr-osm -- matrix data/graphs/monaco.graph data/points.csv --out data/matrix.json
cargo run --release -p routefr-osm -- isochrone data/graphs/monaco.graph 43.7397,7.4280 --out data/iso.geojson --html data/iso.html
```

Construire l'index d'adresses à partir de la BAN au format addok (voir
`data/README.md` pour le téléchargement), et chercher une adresse.
L'index ne dépend pas du graphe : celui de la France sert avec n'importe
quel graphe.

```bash
cargo run --release -p routefr-geocode -- import data/ban/adresses-addok-06.ndjson.gz data/ban/alpes-maritimes.geocode
cargo run --release -p routefr-geocode -- search data/ban/alpes-maritimes.geocode "12 av Jean Médecin Nice"
cargo run --release -p routefr-geocode -- check data/ban/alpes-maritimes.geocode --count 1000
```

Servir un graphe par HTTP (API et page de contrôle sur
<http://127.0.0.1:8080/>). Dans l'API, les positions sont **longitude
d'abord** (`lon,lat`), comme en GeoJSON et dans OSRM :

```bash
cargo run --release -p routefr-server -- data/graphs/monaco.graph --geocode data/ban/alpes-maritimes.geocode
curl 'http://127.0.0.1:8080/route?from=7.4280,43.7397&to=7.4155,43.7275'
curl -X POST -H 'Content-Type: application/json' -d '{"sources":[[7.4280,43.7397],[7.4155,43.7275]]}' http://127.0.0.1:8080/matrix
curl 'http://127.0.0.1:8080/isochrone?point=7.4280,43.7397&minutes=5,10'
curl 'http://127.0.0.1:8080/geocode?q=12+av+Jean+M%C3%A9decin+Nice&limit=2'
```

| point d'entrée | paramètres | réponse |
|---|---|---|
| `GET /route` | `from`, `to` (`lon,lat`), `geometry` (`geojson` par défaut, `polyline6`, `none`) | `duration_ms`, `distance_m`, points donnés et rattachés, géométrie |
| `POST /matrix` | JSON `{"sources": [[lon, lat], …], "targets": […]}` (cibles = sources si absentes) | JSON (`durations_ms`, `distances_m`, `null` si inaccessible), ou binaire (D6) avec `Accept: application/octet-stream` |
| `GET /isochrone` | `point`, `minutes` (`15,30,60` par défaut), `cell` (maille en m, 100 par défaut) | GeoJSON : une `MultiPolygon` par limite, puis le point rattaché |
| `GET /snap` | `point` | rattachement comme départ et comme arrivée |
| `GET /geocode` | `q` (l'adresse), `limit` (5), `autocomplete` | adresses de la BAN, la meilleure d'abord, avec `score`, `label` et `position` `[lon, lat]` |
| `POST /geocode` | JSON `{"queries": ["…", …], "limit": 1}` | les résultats de chaque adresse, dans l'ordre |
| `GET /reverse` | `point`, `limit` (1) | numéros les plus proches, avec leur distance |
| `GET /info` | | taille du graphe, emprise, limites du serveur |

La description complète de l'API, au format OpenAPI 3.1 (paramètres,
réponses, erreurs, format binaire des matrices) :
[`docs/openapi.yaml`](docs/openapi.yaml).

Les erreurs sont en JSON (`{"code": …, "message": …}`), et l'en-tête
`Server-Timing` donne le temps de calcul. `routefr-server --help` liste les
limites réglables (taille des matrices, distance de rattachement, durée des
isochrones, nombre d'isochrones calculées à la fois…) ; les décisions D20
et D22 expliquent les choix.

Avec Docker, l'image publiée pour chaque version
([`ghcr.io/robincwlabbe/routefr`](https://github.com/robincwlabbe/routefr/pkgs/container/routefr), linux/amd64 et
linux/arm64 ; elle contient les programmes, les données viennent d'un
volume) :

```bash
docker run --rm -v "$PWD/data:/data" --entrypoint routefr-osm ghcr.io/robincwlabbe/routefr \
    import /data/osm/monaco-latest.osm.pbf /data/graphs/monaco.graph
docker run --rm -p 8080:8080 -v "$PWD/data:/data" ghcr.io/robincwlabbe/routefr /data/graphs/monaco.graph
```

`docker build -t routefr .` construit la même image depuis les sources.

## Depuis Python

Le module `routefr` charge un graphe et un index d'adresses dans le
processus Python, et rend les matrices en tableaux numpy, sans HTTP ni
JSON (D10). Construire et installer le module (Rust, `uv` et Python ≥ 3.10
requis), dans un environnement `data/tools/py` qui a aussi PyVRP pour les
tournées :

```bash
scripts/setup_py.sh
scripts/check_py.sh
```

```python
import numpy as np
import routefr

graph = routefr.Graph("data/graphs/ile-de-france-latest.graph")
geocoder = routefr.Geocoder("data/ban/france.geocode")

points, scores = geocoder.positions(["8 rue de Rivoli Paris", "1 place de la Concorde Paris"])
times_ms, distances_m = graph.matrix(points)       # uint32, routefr.UNREACHABLE sans trajet
route = graph.route(tuple(points[0]), tuple(points[1]))  # time_ms, distance_m, geometry
```

Les positions sont `(lon, lat)`. `matrix` accepte aussi des cibles
distinctes (`graph.matrix(sources, targets)`), le nombre de threads
(`threads=`, tous les cœurs par défaut) et la distance de rattachement
(`max_snap_m=`, 5 km par défaut, `ValueError` au-delà) ; les calculs
laissent les autres threads Python tourner. Les signatures et la
documentation sont dans [`crates/routefr-py/routefr.pyi`](crates/routefr-py/routefr.pyi).

De la liste d'adresses aux tournées de livraison, avec PyVRP (D9) :

```bash
data/tools/py/bin/python -I crates/routefr-py/examples/tournees.py --random 1000 --windows --seconds 60 --geojson data/tournees.geojson
```

## Licence

Le code est sous licence MIT ou Apache 2.0, au choix
([`LICENSE-MIT`](LICENSE-MIT), [`LICENSE-APACHE`](LICENSE-APACHE)). Les
données ont leurs propres licences : OpenStreetMap sous ODbL
(« © les contributeurs d'OpenStreetMap »), la BAN sous Licence Ouverte
2.0 ; voir [`docs/DONNEES.md`](docs/DONNEES.md#licences-et-attribution).
