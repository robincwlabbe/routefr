# data/

Données téléchargées (extraits OSM, BAN) et graphes prétraités. Tout ce
dossier est hors git, sauf ce fichier.

Chaque téléchargement est noté ici avec sa source et sa date, pour pouvoir le
refaire.

## Téléchargements

| date | fichier ou image | source | taille | contrôle |
|---|---|---|---|---|
| 2026-12-20 | `osm/monaco-latest.osm.pbf` (extrait du 20/12/2026) | https://download.geofabrik.de/europe/monaco/monaco-latest.osm.pbf | 708 856 octets | MD5 `f426845977c629d7d047205935389a63` (publié par Geofabrik) |
| 2026-12-20 | `osm/alpes_maritimes-latest.osm.pbf` (extrait du 13/12/2026) | https://download.openstreetmap.fr/extracts/europe/france/provence_alpes_cote_d_azur/alpes_maritimes-latest.osm.pbf | 69 309 585 octets | MD5 `2423300ddf5da8e31a2ef50303182319` (calculé, aucun publié) |
| 2026-12-20 | `osm/ile-de-france-latest.osm.pbf` (extrait du 20/12/2026) | https://download.geofabrik.de/europe/france/ile-de-france-latest.osm.pbf | 341 762 237 octets | MD5 `a3b58a2a29153c4dc6fde21a25e9b271` (calculé) |
| 2026-12-21 | `osm/france-latest.osm.pbf` (extrait daté `france-261220.osm.pbf`) | https://download.geofabrik.de/europe/france-261220.osm.pbf | 5 138 643 192 octets | MD5 `7aba955a60a3947e2d606cd8611a89aa` (publié par Geofabrik) |
| 2026-12-21 | `ban/adresses-addok-06.ndjson.gz` (BAN du 21/12/2026, format addok, Alpes-Maritimes) | https://adresse.data.gouv.fr/data/ban/adresses/latest/addok/adresses-addok-06.ndjson.gz | 11 254 816 octets | MD5 `a5912b976fdef95306c34be6d34d1f7d` (calculé, aucun publié) |
| 2026-12-21 | `ban/adresses-addok-france.ndjson.gz` (BAN du 21/12/2026, format addok, France) | https://adresse.data.gouv.fr/data/ban/adresses/latest/addok/adresses-addok-france.ndjson.gz | 1 320 836 510 octets | MD5 `a40295c5d1216dbc9c9b8344f6f2a155` (calculé, aucun publié) |
| 2026-12-21 | `tools/py/` : environnement Python 3.14 (uv), numpy 2.5.5, PyVRP 0.14.1 et ses dépendances (matplotlib…), maturin 1.16.0 ; versions dans `scripts/requirements-py.txt` | PyPI | 15 paquets, 42,8 Mo de wheels macOS arm64, 131 Mo installés | empreintes vérifiées par uv |
| 2026-12-21 | `tools/vrp-cli/` : vrp-cli 1.25.0 (reinterpretcat), compilé | crates.io (`cargo install vrp-cli --version 1.25.0 --locked`) | sources : quelques Mo | sommes de contrôle de crates.io |
| 2026-12-20 | image Docker `ghcr.io/project-osrm/osrm-backend:v26.11.0-debian` (arm64) | GitHub Container Registry | 123 Mo compressés, 272 Mo installés | digest `sha256:e1929ae28182…` (index multi-architecture), image locale `sha256:5bdc470b5a9e…` |
| 2026-12-21 | OSRM 26.11.0 natif (`brew install osrm-backend`), pour la France (`OSRM_NATIVE=1`) | Homebrew | quelques dizaines de Mo | bouteille vérifiée par Homebrew |
| 2026-12-21 | images Docker `rust:1.100-slim-bookworm` et `debian:bookworm-slim` (arm64), pour construire l'image de routefr | Docker Hub | 283 + 28 Mo compressés | digests vérifiés par Docker |

Pour refaire :

```bash
mkdir -p data/osm
curl -L -o data/osm/monaco-latest.osm.pbf https://download.geofabrik.de/europe/monaco/monaco-latest.osm.pbf
curl -L -o data/osm/alpes_maritimes-latest.osm.pbf https://download.openstreetmap.fr/extracts/europe/france/provence_alpes_cote_d_azur/alpes_maritimes-latest.osm.pbf
```

La Base Adresse Nationale (Licence Ouverte 2.0), au format addok : une
ligne JSON par commune, rue ou lieu-dit, les numéros dans leur rue.

```bash
mkdir -p data/ban
curl -L -o data/ban/adresses-addok-06.ndjson.gz https://adresse.data.gouv.fr/data/ban/adresses/latest/addok/adresses-addok-06.ndjson.gz
curl -L -o data/ban/adresses-addok-france.ndjson.gz https://adresse.data.gouv.fr/data/ban/adresses/latest/addok/adresses-addok-france.ndjson.gz
```

Les extraits par département viennent d'OpenStreetMap France
(download.openstreetmap.fr) ; Geofabrik s'arrête aux régions.

```bash
docker pull ghcr.io/project-osrm/osrm-backend:v26.11.0-debian
```

Outils de P8 (module Python, comparaison des solveurs de tournées) :

```bash
scripts/setup_py.sh
cargo install vrp-cli --version 1.25.0 --locked --root data/tools/vrp-cli
```

## Fichiers produits

- `osm/france-roads.osm.pbf` : la France filtrée par
  `scripts/filter_roads.py` (716 Mo, MD5 `16ffbcc6281a7dad45ec091883756372`).
- `graphs/<extrait>.graph` : graphes importés par `routefr-osm import`.
- `osrm/<extrait>/<variante>/` : données OSRM préparées par
  `scripts/compare_osrm.sh`, une par variante de profil.
- `compare/<extrait>/` : résultats des comparaisons avec OSRM
  (`summary.txt`, `results.csv`, `pairs.csv`, `import.log`).
- `compare/vrp/` : vrp contre PyVRP (`scripts/compare_vrp.py`) : les
  instances au format de vrp, les solutions, `results.csv` et
  `results.md`.
