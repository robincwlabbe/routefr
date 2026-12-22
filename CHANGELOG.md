# Journal des versions

Les changements notables de routefr. Le format suit
[Keep a Changelog](https://keepachangelog.com/fr/1.1.0/) ; les versions
suivent le [versionnage sémantique](https://semver.org/lang/fr/). Le
journal détaillé, avec les mesures de chaque étape, est dans
[`docs/SUIVI.md`](docs/SUIVI.md).

## [0.1.0] - 2026-12-22

Première version publique.

### Ajouté

- **Import OpenStreetMap** (`routefr-osm import`) : profil voiture calqué
  sur celui d'OSRM (vitesses, sens uniques, accès, barrières, zones 30),
  coûts et interdictions de tourner sur un graphe par arêtes, ferries et
  bacs ouverts aux voitures (Corse, îles), plus grande composante
  fortement connexe, hiérarchie de contraction parallèle, fichier binaire
  vérifié par somme de contrôle. La France s'importe en 6 à 7 min sur 8
  cœurs.
- **Routage** : rattachement des points au réseau (au milieu d'une
  route, sens uniques compris), trajets A → B par hiérarchie de
  contraction, géométrie en GeoJSON ou polyline6.
- **Matrices** many-to-many par l'algorithme des seaux, sur plusieurs
  threads, en JSON ou dans un format binaire.
- **Isochrones** par Dijkstra borné ou PHAST, en polygones GeoJSON.
- **Géocodage** sur la Base Adresse Nationale (`routefr-geocode`) :
  recherche tolérante aux fautes et aux abréviations, par lots,
  autocomplétion, géocodage inverse.
- **API HTTP** (`routefr-server`) : `/route`, `/matrix`, `/isochrone`,
  `/snap`, `/geocode`, `/reverse`, `/info`, page de contrôle, description
  OpenAPI 3.1 ; outil de charge `routefr-load`.
- **Module Python** `routefr` : matrices numpy dans le processus, trajets,
  géocodage ; exemple de tournées avec PyVRP.
- **Comparaison avec OSRM** et bancs reproductibles (`scripts/`), rapport
  dans `docs/PERFORMANCES.md`.
- Image Docker, service systemd, guides d'utilisation, de déploiement et
  des données, CI GitHub Actions.
- Image publiée sur `ghcr.io/robincwlabbe/routefr` pour linux/amd64 et
  linux/arm64, à chaque tag de version.

[0.1.0]: https://github.com/robincwlabbe/routefr/releases/tag/v0.1.0
