# routefr

Moteur de routage en Rust sur OpenStreetMap, limité à la France et conçu pour
alimenter des problèmes d'optimisation (tournées, affectation, localisation).

**Dans le périmètre :** matrices distance/temps (le cœur du produit), routage
A→B (distance, temps, géométrie), isochrones, rattachement des points au
réseau, géocodage via la Base Adresse Nationale (BAN), intégration directe
dans un solveur (bibliothèque Rust ou module Python).

**Hors périmètre :** instructions de guidage, map-matching, trafic temps réel,
transports en commun, profils modifiables à chaque requête.

## À lire en début de session

1. `docs/SUIVI.md` : où on en est, ce qui a été mesuré, la prochaine étape.
2. `docs/FEUILLE_DE_ROUTE.md` : les phases et leurs critères de validation.
3. `docs/DECISIONS.md` : les choix d'architecture et leurs raisons.

## Commandes

- `scripts/check.sh` : format, clippy (warnings = erreurs, éléments
  publics tous documentés), tests et `cargo doc` sans avertissement. À
  faire passer avant de déclarer une étape terminée ; la CI
  (`.github/workflows/ci.yml`) le lance aussi, avec les tests du module
  Python et l'image Docker.
- `docker build -t routefr .` : image des binaires (serveur en point
  d'entrée, sur `0.0.0.0:8080`), voir `docs/GUIDE.md`. Un tag `vX.Y.Z`
  envoyé sur GitHub la publie sur `ghcr.io/robincwlabbe/routefr`, pour
  amd64 et arm64 (`.github/workflows/release.yml`, procédure dans
  `CONTRIBUTING.md`).
- `cargo test -p routefr-core` : tests du cœur seul.
- `scripts/compare_osrm.sh <extrait.osm.pbf>` : comparaison avec OSRM
  (Docker), résultats dans `data/compare/`. Avec `OSRM_NATIVE=1`, l'OSRM
  installé par Homebrew, de même version (obligatoire pour la France).
- `scripts/bench_table.sh <extrait.osm.pbf>` : matrices contre la `table`
  d'OSRM (temps de bout en bout et valeurs), après `compare_osrm.sh`.
- `scripts/bench_server.sh <graphe> <points.csv>` : latence de
  `routefr-server` sous charge.
- `routefr-geocode import <ban.ndjson.gz> <index>` puis `routefr-geocode
  check <index>` : index d'adresses et taux de réussite du géocodage.
- `python3 -I scripts/readme_visuals.py charts` : graphiques des bancs
  du README (SVG, anglais et français) ; `maps --server <url> --tours
  <geojson>` : cartes des réponses de l'API (Chrome sans fenêtre et
  `cwebp`, tuiles OSM), avec un serveur sur la France et les tournées de `tournees.py`.
- `scripts/setup_py.sh` (une fois) puis `scripts/check_py.sh` : construit
  le module Python, l'installe dans `data/tools/py` et lance ses tests.
- `data/tools/py/bin/python -I scripts/compare_vrp.py` : vrp contre
  PyVRP sur des tournées franciliennes (D9), résultats dans
  `data/compare/vrp/`.
- `data/tools/pyosmium/bin/python -I scripts/filter_roads.py <in> <out>` :
  ne garde d'un extrait que ce que les profils voiture lisent, pour
  qu'OSRM tienne en mémoire sur la France (installation dans le script).

## Règles de travail

- **Référence d'abord.** `routefr_core::dijkstra` est l'implémentation de
  référence, simple et jamais optimisée. Tout algorithme rapide (CH, matrices,
  isochrones) est testé contre elle sur des graphes aléatoires, puis sur des
  données OSM réelles.
- **Comparaison externe.** Sur données réelles, on compare à OSRM (Docker) sur
  le même extrait. Les écarts notables sont expliqués dans `docs/SUIVI.md`.
- **Unités.** Temps en millisecondes, distances en mètres, en `u32` sur les
  arêtes. Un coût se compare par temps, puis par distance en cas d'égalité.
  Tous les algorithmes doivent suivre cet ordre, sinon ils divergent de la
  référence.
- **Dépendances.** Chaque nouvelle dépendance est justifiée dans
  `docs/DECISIONS.md`.
- **Données.** Tout ce qui est téléchargé va dans `data/`, hors git. Demander
  l'accord de l'utilisateur avant chaque téléchargement (extrait OSM, BAN,
  image Docker) en donnant la source et la taille.
- **Opérations longues** (prétraitement, comparaisons massives, benchmarks) :
  en arrière-plan.
- **Fin d'étape.** Mettre à jour `docs/SUIVI.md` : ce qui est fait, les
  chiffres mesurés (temps, mémoire, écarts avec OSRM), la prochaine étape.
- **Langue.** Code, commentaires et messages de commit en anglais ;
  documentation du projet en français, sauf `README.md` (page d'accueil
  en anglais, qui renvoie à `README.fr.md`). Les deux README restent
  d'accord.
- **Publication.** Les chiffres de référence sont dans
  `docs/PERFORMANCES.md` (machine, versions, commandes) : le mettre à
  jour quand une mesure de référence change, avec les graphiques du
  README (`scripts/readme_visuals.py`, qui en reprend les chiffres).
  Aucun chemin local ni
  donnée personnelle dans les fichiers suivis.

## Organisation

```
crates/
  routefr-core/   graphe CSR, Dijkstra de référence, SCC, CH, matrices, isochrones
  routefr-osm/    import OSM, profil voiture, fichier .graph, routeur, binaire routefr-osm ;
                  exemple de la bibliothèque dans examples/
  routefr-server/ API HTTP (axum), page de contrôle ; binaires routefr-server, routefr-load
  routefr-geocode/ géocodage BAN : index d'adresses, géocodage inverse ; binaire routefr-geocode
  routefr-py/     module Python `routefr` (PyO3, maturin) : matrices numpy, trajets, géocodage ;
                  exemple de tournées avec PyVRP dans examples/
data/             données téléchargées et graphes prétraités (hors git)
deploy/           service systemd de routefr-server
docs/             guide d'usage et de déploiement, données, performances, OpenAPI,
                  suivi, feuille de route, décisions
scripts/          vérification, téléchargements, comparaisons
Dockerfile        image des binaires (deux étapes, image finale minimale, sans shell)
```
