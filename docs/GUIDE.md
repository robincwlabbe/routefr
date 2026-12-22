# Guide d'utilisation et de déploiement

routefr calcule des trajets en voiture sur les routes d'OpenStreetMap, en
France métropolitaine et en Corse : surtout des matrices de temps et de
distances pour l'optimisation (tournées, affectation, localisation), mais
aussi des trajets A → B, des isochrones et le géocodage des adresses de la
Base Adresse Nationale (BAN).

Il ne fait pas de guidage (instructions de navigation), ni de recalage de
traces GPS, ni de trafic en temps réel, ni de transports en commun. Le
profil est celui d'une voiture, fixé à l'import (D2).

- [Installer](#installer)
- [Préparer les données](#préparer-les-données)
- [Servir l'API HTTP](#servir-lapi-http)
- [Quelle machine ?](#quelle-machine-)
- [Déploiement](#déploiement)
- [Usages](#usages)
- [Depuis Rust](#depuis-rust)

Les données (sources, licences, mises à jour) sont décrites dans
[`DONNEES.md`](DONNEES.md), les mesures dans
[`PERFORMANCES.md`](PERFORMANCES.md), l'API dans
[`openapi.yaml`](openapi.yaml).

## Installer

**Programmes.** Il faut Rust 1.100 ou plus récent
([rustup](https://rustup.rs)) :

```bash
cargo build --release -p routefr-osm -p routefr-geocode -p routefr-server
```

Cela donne, dans `target/release/` :

| programme | rôle |
|---|---|
| `routefr-osm` | importe un extrait OSM en graphe (`import`) ; trajets, matrices et isochrones en ligne de commande |
| `routefr-geocode` | construit l'index d'adresses depuis la BAN (`import`) ; `search`, `reverse`, `check` |
| `routefr-server` | sert un graphe, et un index d'adresses, par HTTP |
| `routefr-load` | banc de charge du serveur (`scripts/bench_server.sh`) |

Construire tout le workspace (`cargo build --workspace`, `scripts/check.sh`)
demande aussi un Python 3.10 ou plus récent : le module Python en a besoin
pour compiler.

**Module Python.** Il faut en plus [uv](https://docs.astral.sh/uv/) :

```bash
scripts/setup_py.sh     # environnement data/tools/py : numpy, maturin, PyVRP
scripts/check_py.sh     # construit la roue, l'installe, lance les tests
```

Dans un autre environnement Python :

```bash
pip install maturin
cd crates/routefr-py && maturin build --release
pip install ../../target/wheels/routefr-*.whl
```

**Docker.** L'image contient les quatre programmes, sans données ; le
serveur en est le point d'entrée et écoute sur le port 8080. Elle est
publiée pour chaque version sur
[`ghcr.io/robincwlabbe/routefr`](https://github.com/robincwlabbe/routefr/pkgs/container/routefr) (étiquettes `0.2.0`, `0.2`
et `latest`), pour linux/amd64 et linux/arm64. Les exemples de ce guide
l'appellent `routefr` :

```bash
docker pull ghcr.io/robincwlabbe/routefr:0.2.0
docker tag ghcr.io/robincwlabbe/routefr:0.2.0 routefr
```

ou la construisent depuis le dépôt : `docker build -t routefr .`

## Préparer les données

Un graphe se construit depuis un extrait OSM au format `.osm.pbf`, un index
d'adresses depuis l'export de la BAN au format addok. Les sources, les
licences et les commandes de téléchargement sont dans
[`DONNEES.md`](DONNEES.md).

```bash
target/release/routefr-osm import data/osm/monaco-latest.osm.pbf data/graphs/monaco.graph
target/release/routefr-geocode import data/ban/adresses-addok-06.ndjson.gz data/ban/alpes-maritimes.geocode
```

Avec Docker, les mêmes commandes, le dossier `data` monté dans `/data` :

```bash
docker run --rm -v "$PWD/data:/data" --entrypoint routefr-osm routefr \
    import /data/osm/monaco-latest.osm.pbf /data/graphs/monaco.graph
```

- L'import garde les routes ouvertes aux voitures, avec leurs sens
  uniques, vitesses, interdictions de tourner, barrières et ferries
  ouverts aux voitures (D12, D23). Il ne garde que la plus grande partie
  du réseau où l'on peut aller de partout à partout (D15).
- L'index d'adresses ne dépend pas du graphe : celui de la France sert
  avec le graphe d'une région.
- `routefr-geocode check <index>` tire des adresses au hasard et mesure
  combien sont retrouvées, écrites de sept façons (fautes comprises).
- Un fichier d'une autre version du format est refusé au chargement, avec
  un message qui le dit : il faut refaire l'import.

## Servir l'API HTTP

```bash
target/release/routefr-server data/graphs/monaco.graph --geocode data/ban/alpes-maritimes.geocode
```

ou, avec Docker :

```bash
docker run --rm -p 8080:8080 -v "$PWD/data:/data" routefr \
    /data/graphs/monaco.graph --geocode /data/ban/alpes-maritimes.geocode
```

La page de contrôle est sur <http://127.0.0.1:8080/> (trajets,
isochrones, rattachement, recherche d'adresses sur une carte). Les points
d'entrée sont résumés dans le [README](../README.fr.md) et décrits en
entier dans [`openapi.yaml`](openapi.yaml). Les positions sont **longitude
d'abord** (`lon,lat`).

Options de `routefr-server` :

| option | par défaut | rôle |
|---|---|---|
| `--addr <hôte:port>` | `127.0.0.1:8080` (`0.0.0.0:8080` dans l'image) | adresse d'écoute |
| `--geocode <index>` | aucun | index d'adresses : active `/geocode` et `/reverse` |
| `--workers <n>` | un par cœur | requêtes calculées à la fois ; les autres attendent |
| `--isochrones <n>` | la moitié des cœurs | isochrones calculées à la fois, parmi les `workers` |
| `--matrix-threads <n>` | un par cœur | threads d'une matrice, de la grille d'une isochrone et du géocodage par lots |
| `--max-matrix-cells <n>` | 25 000 000 | cases d'une matrice au plus (5 000 × 5 000) |
| `--max-snap-m <m>` | 5 000 | distance au plus entre un point et la route |
| `--max-isochrone-minutes <m>` | 120 | durée d'une isochrone au plus |
| `--min-isochrone-cell-m <m>` | 50 | maille d'une isochrone au moins |
| `--max-geocode-queries <n>` | 10 000 | adresses d'un `POST /geocode` au plus |

Le serveur n'a ni authentification, ni TLS, ni limite de débit par
client : exposé hors d'un réseau de confiance, il se place derrière un
mandataire (nginx, Caddy, Traefik) qui s'en charge. Il charge ses fichiers
au démarrage et ne les relit plus : pour changer de données, on le
relance.

## Quelle machine ?

Mesuré sur un Apple M1 Pro (8 cœurs, 16 Go) ; le détail est dans
[`PERFORMANCES.md`](PERFORMANCES.md).

| zone | import du graphe | fichier | serveur au repos | serveur sous charge |
|---|---|---|---|---|
| département (Alpes-Maritimes) | 1,6 s, 0,2 Go | 32 Mo | 38 Mo | quelques centaines de Mo |
| région (Île-de-France) | 15 s, 0,8 Go | 179 Mo | 0,2 Go | 0,4 à 1,8 Go |
| France (avec la Corse) | 5 min 10 s à 5 min 30 s, 13,6 Go au plus | 3,7 Go | 3,9 Go | 4 à 6,8 Go |
| index d'adresses France | 22 s, 3,4 Go | 804 Mo | + 0,9 Go | |

- **Pour servir la France** : 16 Go de mémoire suffisent, avec l'index
  d'adresses et des isochrones longues en nombre. 8 Go devraient convenir
  à un usage plus léger (4,8 Go au repos avec l'index), ce qui n'a pas été
  essayé. 8 cœurs donnent environ 6 800 trajets par seconde et une matrice
  1 000 × 1 000 en 0,05 s. Les matrices et le géocodage par lots profitent
  de chaque cœur de plus.
- **Pour importer la France** : 16 Go suffisent (13,6 Go au plus mesurés,
  dont une partie compressée par macOS). L'import peut se faire sur une
  autre machine que le service : les fichiers sont les mêmes sur x86-64 et
  ARM (petit-boutistes).
- Une région ou un département tiennent sur n'importe quelle machine
  récente.

## Déploiement

**Docker.** L'image ne contient que les programmes et les bibliothèques
système qu'ils chargent (8,6 Mo), sans shell : pour regarder dans un
conteneur, `docker debug`, `docker logs` ou `docker cp`. Les données
viennent d'un volume. Elles peuvent être préparées sur une autre machine,
qui tient l'import (16 Go pour la France), puis copiées sur le serveur :
les fichiers sont les mêmes sur x86-64 et ARM.

```bash
scp data/graphs/france.graph data/ban/france.geocode serveur:/srv/routefr/
docker run -d --name routefr --restart unless-stopped -p 8080:8080 \
    -v /srv/routefr:/data:ro ghcr.io/robincwlabbe/routefr:0.2.0 \
    /data/france.graph --geocode /data/france.geocode
```

Fixer la version de l'image (`0.2.0` plutôt que `latest`) : une version
qui change le format des fichiers refuse les anciens, et la mise à jour du
programme se fait alors avec celle des données.

**systemd.** [`deploy/routefr-server.service`](../deploy/routefr-server.service)
lance le serveur sous un utilisateur dédié, avec ses fichiers dans
`/var/lib/routefr` en lecture seule ; les commandes d'installation sont en
tête du fichier.

**Mettre à jour les données sans coupure.** Le serveur France met environ
3 s à démarrer. Pour ne pas couper le service : importer le nouveau
graphe à côté de l'ancien, lancer un second serveur sur un autre port,
vérifier qu'il répond (`GET /info`), basculer le mandataire, puis arrêter
l'ancien. La procédure de mise à jour des données est dans
[`DONNEES.md`](DONNEES.md#mettre-à-jour).

## Usages

**Matrice pour une tournée, par HTTP.** Les sources servent de cibles si
`targets` manque ; les temps sont en millisecondes, les distances en
mètres, `null` sans trajet. Pour une grande matrice, le format binaire
(D6) évite le JSON :

```bash
curl -X POST -H 'Content-Type: application/json' \
    -d '{"sources": [[7.4280, 43.7397], [7.4155, 43.7275], [7.4223, 43.7350]]}' \
    http://127.0.0.1:8080/matrix
curl -X POST -H 'Content-Type: application/json' -H 'Accept: application/octet-stream' \
    -d @points.json -o matrice.bin http://127.0.0.1:8080/matrix
```

**Matrice depuis Python**, dans le même processus, en tableaux numpy :

```python
import routefr

graph = routefr.Graph("data/graphs/monaco.graph")
times_ms, distances_m = graph.matrix([(7.4280, 43.7397), (7.4155, 43.7275)])
```

**Isochrones.** Les zones atteintes en 5, 10 et 15 minutes, en GeoJSON :

```bash
curl 'http://127.0.0.1:8080/isochrone?point=7.4280,43.7397&minutes=5,10,15'
```

**Géocodage par lots.** Jusqu'à `--max-geocode-queries` adresses par
requête, réparties sur les cœurs ; un score bas (sous 0,6 environ) signale
une adresse probablement fausse :

```bash
curl -X POST -H 'Content-Type: application/json' \
    -d '{"queries": ["12 av Jean Médecin Nice", "1 place Masséna 06000 Nice"]}' \
    http://127.0.0.1:8080/geocode
```

En Python : `routefr.Geocoder(path).positions(adresses)` rend directement
les positions et les scores, prêts pour une matrice.

**De la liste d'adresses aux tournées.** L'exemple
[`tournees.py`](../crates/routefr-py/examples/tournees.py) géocode un
fichier CSV d'adresses, calcule la matrice et cherche les tournées avec
PyVRP (D9), puis écrit les tracés en GeoJSON :

```bash
data/tools/py/bin/python -I crates/routefr-py/examples/tournees.py \
    --graph data/graphs/ile-de-france-latest.graph --geocode data/ban/france.geocode \
    --addresses clients.csv --depot 2.3530,48.7520 --seconds 30 --geojson tournees.geojson
```

## Depuis Rust

Les crates ne sont pas publiées sur crates.io ; elles s'utilisent depuis
le dépôt git (`routefr-osm = { git = "…" }`). Le `Router` de
`routefr-osm` rattache des points, calcule des trajets et des matrices ;
un exemple complet est dans
[`crates/routefr-osm/examples/matrice.rs`](../crates/routefr-osm/examples/matrice.rs) :

```bash
cargo run --release -p routefr-osm --example matrice -- data/graphs/monaco.graph
```

La documentation des crates se construit avec
`cargo doc --workspace --no-deps --open`.
