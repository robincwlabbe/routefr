# Journal des versions

Les changements notables de routefr. Le format suit
[Keep a Changelog](https://keepachangelog.com/fr/1.1.0/) ; les versions
suivent le [versionnage sémantique](https://semver.org/lang/fr/). Le
journal détaillé, avec les mesures de chaque étape, est dans
[`docs/SUIVI.md`](docs/SUIVI.md).

## [0.2.1] - 2026-12-23

Matrices plus rapides, mêmes réponses à l'octet près, et plus de grosses
réponses coupées sous macOS. Les graphes de la 0.2.0 restent valables :
rien à réimporter. Les choix sont expliqués dans les décisions D29 et D30
de [`docs/DECISIONS.md`](docs/DECISIONS.md).

### Performances

France, mêmes points et même machine que pour la 0.2.0, 8 threads, un
client, par HTTP ; médianes, sauf 5 000 × 5 000 (meilleur de 2) :

| | 0.2.0 | 0.2.1 | gain |
|---|---|---|---|
| matrice 10 × 10, JSON | 1,6 ms | 1,1 ms | × 1,5 |
| matrice 100 × 100, JSON | 4,9 ms | 5,0 ms | aucun |
| matrice 1 000 × 1 000, JSON / binaire | 69 / 50 ms | 56 / 39 ms | × 1,2 / × 1,3 |
| matrice 5 000 × 5 000, JSON / binaire | 0,86 / 0,49 s | 0,65 / 0,29 s | × 1,3 / × 1,7 |

En Île-de-France : 1 000 × 1 000 en binaire, 31 → 21 ms ; 5 000 × 5 000,
341 → 239 ms. Depuis Python, 5 000 × 5 000 : 287 → 166 ms. Le gain est plus
fort quand les points sont proches les uns des autres. La mémoire du
serveur et la taille des fichiers ne changent pas.

### Changé

- **Matrices** : les points sont triés par lieu, puis une même recherche
  sert 4 à 16 points voisins, au lieu d'une recherche par point.

### Corrigé

- **Serveur sous macOS** : une grosse réponse pouvait s'arrêter en route
  quand le système manquait un instant de mémoire pour le réseau. Le
  serveur attend maintenant et reprend. Rien ne change sous Linux ni dans
  l'image Docker.

### Compromis connus

- Sous macOS, cette correction coûte environ 2 % sur les très grandes
  matrices (5 000 × 5 000 : 6 à 14 ms) ; le tableau ci-dessus a été mesuré
  avant elle.
- Avec un seul thread (`--matrix-threads 1`), une très petite matrice de
  points dispersés est un peu plus lente : 1,7 ms au lieu de 1,3 en
  10 × 10. L'équilibre est vers 50 points.

## [0.2.0] - 2026-12-22

Version de performance : les mêmes réponses, plus vite et avec moins de
mémoire. **Les graphes sont à réimporter** (format de fichier 6) ; les
index d'adresses ne changent pas.

Sur la France, trajets, matrices et isochrones rendent les mêmes réponses
que la 0.1.0, à l'octet près (1 000 trajets, matrices jusqu'à
5 000 × 5 000, 12 isochrones). Le détail des choix est dans la décision
D28 de [`docs/DECISIONS.md`](docs/DECISIONS.md), les mesures de référence
dans [`docs/PERFORMANCES.md`](docs/PERFORMANCES.md).

### Performances

France, mêmes points et même machine (Apple M1 Pro, 8 cœurs, 16 Go), un
client sauf mention ; médianes, sauf 5 000 × 5 000 (meilleur de 2) :

| | 0.1.0 | 0.2.0 | gain |
|---|---|---|---|
| trajet sans géométrie, médiane / p99 | 2,10 / 8,37 ms | 0,29 / 0,39 ms | × 7 / × 21 |
| trajet avec géométrie, médiane / p99 | 2,86 / 5,41 ms | 0,85 / 1,45 ms | × 3,4 / × 3,7 |
| matrice 10 × 10, JSON | 12,0 ms | 1,6 ms | × 7,5 |
| matrice 100 × 100, JSON | 16,0 ms | 4,9 ms | × 3,3 |
| matrice 1 000 × 1 000, JSON / binaire | 123 / 86 ms | 69 / 50 ms | × 1,8 / × 1,7 |
| matrice 5 000 × 5 000, JSON / binaire | 1,80 / 0,56 s | 0,86 / 0,49 s | × 2,1 / × 1,1 |
| isochrones 15 et 60 min | 458 ms | 39 ms | × 12 |
| trajets par seconde, 32 clients | 2 515 | 6 822 | × 2,7 |
| isochrones de 60 min par seconde, 8 clients | 9 | 85 | × 9 |
| serveur prêt à répondre | 11,0 s | 2,8 s | × 3,9 |
| import de la France | 6 min 8 s à 6 min 46 s | 5 min 10 s à 5 min 30 s | − 17 % environ |

### Tailles et mémoire

| | 0.1.0 | 0.2.0 |
|---|---|---|
| fichier `.graph`, France | 5,06 Go | 3,69 Go |
| fichier `.graph`, Île-de-France | 234 Mo | 179 Mo |
| serveur au repos, France | 6,7 Go | 3,9 Go |
| serveur au pire mesuré (8 isochrones de 120 min à la fois) | 12 Go | 6,8 Go |
| pic de l'import, France | 9,7 à 15,4 Go | 9,4 à 13,6 Go (inchangé en pratique) |
| image Docker, sur disque / à télécharger | 126 / 35 Mo | 8,6 / 3,6 Mo |
| cartes du README | 2,13 Mo (JPEG) | 0,56 Mo (WebP) |

### Changé

- **Hiérarchie de contraction** : chaque arête est rangée une seule fois,
  dans la liste de son nœud, et les nœuds suivent leur rang ; une
  recherche lit les arêtes d'un nœud d'un trait. Trajets et matrices
  partagent ces listes.
- **Trajets** : les recherches s'arrêtent aux nœuds mal atteints
  (*stall-on-demand*, déjà utilisé par les matrices) ; `geometry=none` ne
  reconstruit plus l'itinéraire. Le graphe des virages inversé, que le
  serveur gardait en mémoire, a disparu.
- **Matrices** : les seaux ne prennent de place que pour les nœuds
  atteints (et non pour tout le graphe) et sont construits en parallèle.
- **Isochrones** : recherche par tranches d'une seconde environ au lieu
  d'une file à tas ; état rangé par pages de nœuds voisins ; grille
  remplie par plusieurs threads (`--matrix-threads`) ; contours suivis
  sans table de hachage.
- **Numérotation des nœuds** : l'import donne des numéros voisins aux
  lieux voisins (courbe de Hilbert). `routefr-osm points` et `pairs`
  tirent donc d'autres points qu'avant pour une même graine.
- **Rattachement** : l'index regroupe jusqu'à huit segments consécutifs.
- **Coûts le long des tronçons** : une forme courte pour les tronçons sans
  pénalité, une table à part pour les autres.
- **Chargement** : la hiérarchie est vérifiée sur tous les cœurs.
- **Écriture des nombres** dans les réponses JSON et GeoJSON, sans le
  formatage général de Rust.
- **Image Docker** : elle ne contient plus que les programmes et les
  bibliothèques système qu'ils chargent, **sans shell** : `docker exec …
  sh` ne marche plus (`docker debug`, `docker cp` et `docker logs`, si).
- **Bibliothèque Rust**, signatures changées : `ReachGrid::new` prend un
  nombre de threads ; `Router::reach` prend `&self` ; `contour` et
  `Grid::values` sont en `u32` (`UNREACHED` pour un sommet non atteint) ;
  `BoundedSearch::run` ne rend plus rien, `touched` remplace `reached` ;
  `RoadGraph::link_points` ne rend que les points, `via_cost` donne les
  coûts ; `ContractionHierarchy::from_parts` et `parts` travaillent sur
  des `EdgeLists` de `HalfEdge` (`ChEdge`, `rank` et `edges` ont disparu).

### Corrigé

- Un point de départ d'où ne partent que des ferries pouvait se retrouver
  hors de sa propre isochrone.

### Retiré

- **PHAST** : l'option `--phast-from-minutes`, le champ
  `phast_from_minutes` de `/info`, l'entrée `search` de l'en-tête
  `Server-Timing` des isochrones, et dans la bibliothèque `Phast`,
  `ReachSearch` et `Router::reach_with`. La nouvelle recherche va plus
  vite à toutes les durées (Île-de-France, 60 min : 39 ms contre 72).

### Compromis connus

- L'image Docker n'a plus de shell pour déboguer sur place.
- Le pic de mémoire de l'import n'a pas baissé : il faut toujours 16 Go
  pour importer la France.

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

[0.2.1]: https://github.com/robincwlabbe/routefr/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/robincwlabbe/routefr/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/robincwlabbe/routefr/releases/tag/v0.1.0
