# Feuille de route

Chaque phase se termine par ses critères de validation, mesurés et notés dans
`SUIVI.md`. On travaille sur des données de plus en plus grandes : Monaco pour
mettre au point, puis un département, une région (Île-de-France), et enfin la
France entière.

## P0 — Squelette ✅

- Workspace Rust, graphe CSR, Dijkstra de référence (temps, puis distance).
- **Validation :** Dijkstra identique à Floyd–Warshall sur 500 graphes
  aléatoires ; `scripts/check.sh` passe.

## P1 — Import OSM et profil voiture ✅

- Crate `routefr-osm` : lecture `.osm.pbf` (`osmpbf`), filtrage des routes
  carrossables, sens uniques, `access`, `maxspeed` et vitesses par défaut
  selon le type de route.
- Coordonnées des nœuds ; graphe compacté (seules les intersections deviennent
  des nœuds, la géométrie intermédiaire est conservée à part).
- Conservation de la plus grande composante fortement connexe.
- Coûts et restrictions de virage : graphe par arêtes construit sur le
  graphe compacté (D5, ajouté après la première validation).
- Sauvegarde et chargement du graphe sur disque (format binaire maison).
- **Validation :** sur Monaco puis un département, 1 000 trajets aléatoires
  comparés à OSRM : écart médian de temps < 5 %, chaque écart > 15 % expliqué.

## P2 — Rattachement au réseau et routage A→B rapide ✅

- Index spatial (`rstar`) : un point GPS est rattaché au segment le plus
  proche, puis aux états du graphe des virages qui le parcourent.
- Contraction Hierarchies (voir D4) sur le graphe des virages, et requête
  bidirectionnelle.
- Reconstruction de la géométrie (polyline) du trajet.
- **Validation :** CH identique à Dijkstra sur graphes aléatoires et sur
  10 000 paires réelles ; temps de requête mesuré sur une région.
- **État :** fait et validé sur Monaco, les Alpes-Maritimes et
  l'Île-de-France (voir `SUIVI.md`).

## P3 — Matrices many-to-many ✅

- Algorithme à seaux (bucket) sur les CH ; variantes one-to-many et
  many-to-one (une ligne ou une colonne, voir D17).
- Sortie binaire (voir D6) en plus du JSON pour les petites matrices.
- **Validation :** identique à N×N requêtes A→B ; benchmark 100×100,
  1 000×1 000, 5 000×5 000 comparé au service `table` d'OSRM, de bout en bout.
  Fait sur les Alpes-Maritimes (voir `SUIVI.md`).

## P4 — Isochrones ✅

- Dijkstra borné sur le graphe des virages ; PHAST essayé, gardé un temps
  en option, puis retiré en 0.2.0 (D19, D28).
- Polygones : temps des routes atteintes reportés sur une grille, puis
  contours, au lieu d'une enveloppe concave des nœuds atteints (D18).
- **Validation :** tout nœud atteint a un temps ≤ la limite ; contrôle visuel
  sur carte ; temps de calcul pour 15, 30 et 60 min.
- Fait sur les Alpes-Maritimes (voir `SUIVI.md`).

## P5 — API HTTP et page de contrôle ✅

- Crate `routefr-server` (axum) : `/route`, `/matrix`, `/isochrone`,
  `/snap`.
- Page Leaflet de débogage : trajets, isochrones, points rattachés.
- **Validation :** tests d'intégration de l'API ; latence sous charge
  modérée.
- **État :** fait (D20) ; mesures sur les Alpes-Maritimes et
  l'Île-de-France dans `SUIVI.md`.

## P6 — Passage à la France entière ✅

- Import en flux, graphe compact, mémoire maîtrisée (machine de dev :
  16 Go de RAM).
- Contraction parallèle (ensembles de nœuds indépendants contractés
  ensemble) : la contraction séquentielle prend 90 % des 16 min de l'import
  France.
- Démarrage rapide du serveur : somme de contrôle moins coûteuse, index de
  rattachement rangé dans le fichier du graphe.
- **Validation :** prétraitement France réussi en local (ou plan documenté
  pour le faire ailleurs) ; mémoire en service mesurée ; comparaison OSRM
  refaite à l'échelle nationale.

## P7 — Géocodage BAN ✅

- Crate `routefr-geocode` : index d'adresses sur la BAN, écrit pour elle
  plutôt que `tantivy` (D24), géocodage inverse par une grille.
- Dans le serveur : `GET` et `POST /geocode`, `GET /reverse`.
- **Validation :** jeu d'adresses de test (dont des fautes de frappe) avec
  taux de réussite mesuré. Fait sur la France (voir `SUIVI.md`).

## P8 — Intégration aux solveurs ✅

- Crate `routefr-py` (PyO3 + maturin) : matrices directement en tableaux
  numpy, trajets, géocodage.
- Solveur de tournées : PyVRP, retenu face à `vrp` (reinterpretcat) sur
  nos instances (D9), avec les matrices numpy dans le même processus.
- **Validation :** exemple de bout en bout (adresses → matrice → tournées)
  avec mesure du temps total. Fait (voir `SUIVI.md`).

## P9 — Publication sur GitHub ✅

- **Documentation du code :** rustdoc de chaque crate (`cargo doc` sans
  avertissement, éléments publics tous documentés), docstrings et
  annotations de types (`.pyi`) du module Python, exemples exécutables.
- **Usage et déploiement :** installer (Rust, module Python), préparer un
  graphe et un index d'adresses, lancer le serveur (options, machine
  conseillée selon la zone, image Docker et service systemd), exemples
  par usage : matrice pour une tournée, isochrones, géocodage par lots.
- **Données :** sources (OpenStreetMap par Geofabrik, BAN), licences
  (ODbL, Licence Ouverte 2.0) et mentions à afficher, tailles, rythme
  de mise à jour, filtrage, procédure pour rafraîchir graphe et index.
- **Performances :** rapport de bancs reproductibles contre OSRM, avec
  la machine (modèle, CPU, mémoire, système), les versions et images
  (OSRM, Docker, Homebrew), les extraits datés et les commandes exactes :
  import, mémoire, chargement, latences, matrices, écarts de résultats.
- **Dépôt :** licence du code (au choix de l'utilisateur), README
  d'accueil, CONTRIBUTING, CHANGELOG, intégration continue GitHub Actions
  (format, clippy, tests), et vérification qu'aucun chemin local ni
  donnée personnelle ne reste dans le dépôt ni dans son historique.
- **Validation :** depuis un clone neuf, en suivant seulement la
  documentation, construire Monaco, lancer le serveur, appeler le module
  Python et reproduire un banc ; la CI passe. Fait en local depuis une
  copie neuve (voir `SUIVI.md`) ; la CI passe sur GitHub depuis le
  premier envoi.

## Options, selon le besoin

À faire plus tard, ou seulement si un usage le demande.

### Profils

- Prérequis : rendre `profile.rs` générique. Il ne connaît aujourd'hui que
  la voiture ; un profil doit décrire les routes autorisées, les sens
  uniques, les vitesses et les coûts de virage.
- Un graphe par profil (D2) : son import, sa contraction, son fichier, et
  un processus serveur par profil.
- Poids lourd : réseau voiture moins les voies interdites ou trop basses,
  étroites ou légères pour un gabarit fixe (par exemple 44 t, 4 m), avec
  des vitesses plus basses. Mémoire proche de la voiture.
- Vélo : autre réseau (pistes, sens uniques ouverts aux vélos), vitesses
  selon le revêtement, sans relief. Réseau estimé 1,5 à 2 fois plus grand.
- Piéton : réseau le plus grand, mais ni sens unique ni coût de virage, donc
  sans graphe des virages (qui double la taille pour la voiture). Mémoire
  estimée comparable à la voiture.
- Comparaison avec les profils standard vélo et piéton d'OSRM.

### Vitesses par tranche horaire

Mis de côté le 2026-12-22 ; la recherche de données est gardée ici.

- Il faut une source de vitesses : OSM n'en a pas. Recherche du 2026-12-22 :
  aucun jeu ouvert ne donne la vitesse aux heures de pointe, route par
  route, sur toute la France, et le distancier de l'Insee (Metric-OSRM)
  calcule des temps sans congestion. Les données ci-dessous permettent de
  l'estimer (tailles et licences lues sur les fiches, rien n'est encore
  téléchargé).

  | source | contenu | taille, licence |
  |---|---|---|
  | [enquête mobilité des personnes 2018-2019](https://www.data.gouv.fr/datasets/donnees-detaillees-de-lenquete-mobilite-des-personnes-2018-2019) | 45 169 déplacements du quotidien : heures de départ et d'arrivée, distance, mode, type de commune, vacances scolaires | 5,9 Mo (version de 2024 sur le [site du SDES](https://www.statistiques.developpement-durable.gouv.fr/resultats-detailles-de-lenquete-mobilite-des-personnes-de-2019) : 6,6 Mo), Licence Ouverte |
  | [trafic en temps réel de Rennes Métropole](https://www.data.gouv.fr/datasets/etat-du-trafic-en-temps-reel) | vitesse moyenne mesurée sur 2 859 tronçons, avec leur classe et leur vitesse limite ; pas d'historique public | à relever, ODbL |
  | [réseau routier national non concédé](https://www.data.gouv.fr/datasets/etat-de-circulation-en-temps-reel-sur-le-reseau-national-routier-non-concede) | vitesses et débits par station de comptage, toutes les 6 minutes | à relever, Licence Ouverte |
  | [trafic moyen journalier du réseau national](https://www.data.gouv.fr/datasets/trafic-moyen-journalier-annuel-sur-le-reseau-routier-national) | véhicules par jour et part de poids lourds, par section, 2024 | 2,3 Mo, Licence Ouverte |
  | [recensement 2022, mobilités professionnelles](https://www.insee.fr/fr/statistiques/8589904) | un actif par ligne : communes de résidence et de travail, mode de transport, poids | 66 Mo |

- Trois étapes, chacune utile seule : (1) un coefficient de pointe par type
  de territoire, tiré de l'enquête ; (2) sa répartition par classe de
  route, calée sur les vitesses mesurées à Rennes et sur le réseau
  national, hors vacances scolaires ; (3) si l'écart reste trop fort, un
  modèle de trafic : les actifs qui prennent la voiture, répartis sur les
  routes par routefr, ralentissent celles qui saturent, et les comptages
  servent à le caler. Des temps mesurés ailleurs (Bordeaux, Nantes)
  servent à vérifier, jamais à caler.
- Une contraction par tranche multiplie le temps d'import et le fichier par
  le nombre de tranches : tenable pour 4 à 6 tranches, pas pour 24 sur la
  France avec 16 Go.
- La bonne approche est la contraction personnalisable (CCH) : une
  structure commune, puis un recalcul des poids en quelques secondes par
  tranche, qui ne stocke que les poids. Elle demande un découpage du graphe
  en parties (nested dissection), et ses requêtes sont 2 à 3 fois plus
  lentes que la CH actuelle.
- Pour les tournées, une matrice par tranche horaire suffit en pratique. Un
  temps qui varie continûment avec l'heure de départ (time-dependent) est
  bien plus lourd et n'est pas visé.

### Serveur

- Matrices au fil de l'eau : envoyer la réponse pendant sa sérialisation
  (supprime la copie JSON en mémoire), puis calculer et envoyer ligne par
  ligne (l'algorithme à seaux le permet une fois les cibles préparées).
  Demande un format rangé par lignes (nouvelle version du binaire D6, JSON
  ligne par ligne) ; la limite de 25 millions de cases pourrait alors
  monter nettement.
- Contours d'isochrone simplifiés, en option : à 10 m près, le JSON de Paris
  à 60 min passe de 2,5 à 1,2 Mo pour 12 ms de calcul de plus. Un point
  atteint pourrait alors sortir du polygone de quelques mètres, ce que D18
  exclut aujourd'hui.

### Distribution

- Image Docker « France prête à l'emploi » : l'image publiée plus le
  graphe et l'index d'adresses (environ 6 Go, 3 Go à télécharger
  d'après un échantillon), en deux couches. À construire sur une machine
  qui tient l'import (pas une machine gratuite de la CI : 14 Go de
  disque), avec les mentions ODbL et BAN dans l'image, et à refaire à
  chaque nouvel extrait (D26).
