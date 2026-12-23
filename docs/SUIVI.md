# Suivi

## État actuel

- **Phase en cours :** P1 à P9 terminées (P9 : publié le 2026-12-22
  sur <https://github.com/robincwlabbe/routefr>, image
  `ghcr.io/robincwlabbe/routefr` pour amd64 et arm64, D26), avec les correctifs qui ont suivi P6 (état clairsemé D22, virages tronqués comme OSRM, ponts
  mobiles) et les ferries (D23 : Corse, îles, bacs). **Version
  actuelle : 0.2.1** (2026-12-23, tag `v0.2.1`, D29 et D30) : mêmes
  réponses que la 0.1.0 et la 0.2.0, matrices plus rapides, plus de grosses
  réponses coupées sous macOS ; les graphes de la 0.2.0 restent valables.
  routefr tourne sur la France entière : import en 5 min 10 s à 5 min 30 s, serveur prêt en 3 s (3,9 Go,
  4 à 6,8 Go sous charge), un trajet en 0,85 ms avec sa géométrie, matrice
  1 000 × 1 000 en 0,04 à 0,05 s par HTTP sur 8 threads (OSRM : 2,1 s),
  isochrone d'une heure en 31 ms.
  Contre OSRM sur 1 000 trajets France, 0,02 % d'écart de temps en
  médiane, 0,39 % au plus. Géocodage BAN (D24) : 99,5 à 100 % des
  adresses retrouvées, fautes comprises, en 0,02 ms (médiane) ; index
  de 804 Mo chargé en 0,4 s. Module Python `routefr` (D10) : matrices
  numpy dans le processus (1 000 × 1 000 en 16 ms), tournées avec PyVRP,
  retenu face à `vrp` (D9) ; de 1 000 adresses aux tournées, 41 ms pour
  routefr, puis le temps donné au solveur.
- **Toolchain :** Rust 1.100.1 stable.
- **Machine de dev :** macOS, Apple Silicon, 8 cœurs, 16 Go de RAM, Docker
  disponible.
- **Référence externe :** OSRM v26.11.0 (`ghcr.io/project-osrm/osrm-backend:v26.11.0-debian`,
  et pour la France la même version installée par Homebrew,
  `OSRM_NATIVE=1`, D21).

## Prochaine étape

1. Aucune phase prévue : choisir parmi les options de la feuille de
   route (« Options, selon le besoin ») et les points ouverts
   ci-dessous, en commençant par Monaco, plus rapide qu'OSRM depuis la
   troncature des virages. Le travail repart de `main`, le commit
   publié ; les branches de développement (p1 à p9) restent locales
   (D25).

Points ouverts, sans urgence :

- **Profil, contre OSRM :** l'angle des routes courbes (épingles,
  sorties incurvées) reste mesuré plus simplement que par OSRM ; à
  temps presque égal, les deux moteurs départagent différemment les
  quasi-égalités (Île-de-France : 808 trajets identiques sur 1 000).
  OSRM ouvre à contresens les ponts mobiles à sens unique ; nous non,
  volontairement (D12).
- **Pic de mémoire de l'import** (9,4 à 13,6 Go sur la France), au début de
  la contraction : la piste est la croissance des listes d'arcs de chaque
  nœud (`ch.rs`), à vérifier.
- **Arrêt du serveur** : il n'écoute que Ctrl-C (SIGINT). `docker stop`
  envoie SIGTERM, que le premier processus d'un conteneur ignore par
  défaut : Docker attend 10 s puis le tue (déjà le cas en 0.1.0).
- **Rattachement à un carrefour** : un point à quelques centimètres d'un
  nœud part de ce nœud par n'importe quelle route ; OSRM le rattache à
  une seule rue et fait parfois le tour d'un pâté de maisons (France :
  2 min 20 s de plus au départ d'un point de Liévin, 5 des 7 cellules à
  plus de 5 % d'écart de la matrice 1 000 × 1 000).
- **Isochrones :** les polygones laissent des trous entre les routes
  éloignées (D18), à boucher si l'API le demande ; leur JSON est lourd
  (2,5 Mo pour Paris à 60 min), à simplifier en option si besoin.
- **Géocodage :** pas de lieux d'intérêt (la BAN n'en a pas) ; une
  adresse introuvable donne un résultat de score bas plutôt qu'aucun ;
  fautes sur des mots courts qui en forment un autre mal lues (D24).
- **Monaco plus rapide qu'OSRM depuis la troncature des virages** :
  refait en P9, l'écart signé médian y est de −0,76 % (−0,68 % sur les
  682 trajets au même itinéraire), contre −0,21 % en P2. OSRM donne
  exactement les mêmes valeurs qu'en P2 ; routefr compte 1,24 s de moins
  par trajet (médiane, trajets de 4 min), ce que la troncature au
  dixième des coûts de virage explique en ordre de grandeur. En
  Île-de-France et en France, la même troncature a ramené l'écart signé
  à −0,02 et −0,01 %. Monaco a beaucoup de virages serrés et de routes
  courbes : à relier au point sur l'angle des routes courbes ci-dessus.
- **Module Python :** une roue par version de Python (pas d'ABI
  stable) ; ses tests tournent sur Monaco et la BAN des Alpes-Maritimes,
  que la CI télécharge (au plus une fois par semaine).

## Journal

### 2026-12-23 — Réponses coupées sous macOS (D30)

**Fait** : quand macOS manque un instant de mémoire pour le réseau, le
serveur attend et réécrit au lieu de fermer la connexion
(`routefr-server/src/patient.rs`). Rien ne change sous Linux ni dans
l'image Docker.

**Mesuré** (Île-de-France, matrices 5 000 × 5 000, 4 clients, une écriture
sur 60 refusée exprès) : 17 réponses coupées sur 43 avant, aucune sur 36
après, toutes au contenu exact. Réécrire sans limiter la taille des
écritures donnait 22 réponses fausses sur 43, à la bonne taille : D30
explique pourquoi. Coût sans refus : environ 2 % sur les matrices
5 000 × 5 000, rien de mesurable sur les trajets et les petites matrices.

**Limite** : le vrai refus de macOS n'est pas réapparu pendant ces essais
(343 grosses réponses de l'ancien serveur, aucune coupée). Si une réponse
coupée se présente encore, partir de D30.

### 2026-12-22 — Matrices : une recherche pour plusieurs points voisins (D29)

**Fait** : la matrice trie ses points par lieu et lance une recherche pour
4 à 16 points voisins (`routefr-core/src/matrix.rs`). Ni l'API, ni le
format des fichiers, ni la bibliothèque ne changent.

**Mesuré** (France, 8 threads, un client HTTP, mêmes points que la 0.2.0)

| | 0.2.0 | D29 |
|---|---|---|
| 1 × 1, JSON | 0,27 ms | 0,31 ms |
| 10 × 10, JSON | 1,61 ms | 1,07 ms |
| 100 × 100, JSON | 4,86 ms | 5,01 ms |
| 1 000 × 1 000, JSON / binaire | 69 / 50 ms | 56 / 39 ms |
| 5 000 × 5 000, JSON / binaire | 859 / 491 ms | 651 / 292 ms |

- Île-de-France, binaire : 1 000 × 1 000 en 21 ms (31), 5 000 × 5 000 en
  239 ms (341). Module Python : 100² en 1,7 ms, 1 000² en 16,3 ms, 5 000²
  en 166 ms (2,2, 25,5 et 287).
- Trajets, isochrones, chargement et mémoire : inchangés, aux variations
  d'un passage à l'autre près.
- Les bancs contre OSRM (`bench_table.py`, meilleur de 3) sont dans
  `PERFORMANCES.md` ; OSRM n'a pas été mesuré de nouveau.

**Validation**

- Réponses identiques à celles de la 0.2.0, à l'octet près, sur la France et
  en Île-de-France : 1 000 trajets, matrices de 1 à 5 000 points en JSON et
  en binaire, 12 isochrones.
- 1 000 graphes aléatoires contre le Dijkstra de référence, avec toutes les
  tailles de paquets ; `scripts/check.sh` ; 11 tests du module Python.
- Pas de mesure sur un processeur x86-64.

**Trouvé en chemin** : la cause des réponses coupées, corrigée par D30. Au
premier passage sur la France, une réponse de 200 Mo s'est arrêtée à 100 Mo ;
le passage suivant était complet.

**Étudié aussi** : les données de trafic aux heures de pointe, sujet mis de
côté à la demande de l'utilisateur. Les sources et la méthode possible
restent dans la feuille de route, « Vitesses par tranche horaire ».

### 2026-12-22 — Version 0.2.0 : mêmes réponses, plus vite, moins de mémoire (D28)

**Fait**, en trois lots mis au point dans des copies du projet, puis
reportés dans le dépôt :

- **Lot 1** : *stall-on-demand* dans les trajets, seaux des matrices à la
  taille de ce qui est atteint, plus de graphe des virages inversé,
  écriture directe des nombres, `geometry=none` sans dépliage du chemin.
- **Lot 2** : hiérarchie rangée une fois, dans l'ordre des rangs ; coûts
  courts le long des tronçons ; index de rattachement par suites de
  segments ; vérification du fichier sur tous les cœurs. Format 6.
- **Lot 3** : isochrones (recherche par tranches de temps, état par pages,
  nœuds numérotés le long d'une courbe de Hilbert, grille sur plusieurs
  threads, contours sans table de hachage).
- PHAST et `--phast-from-minutes` retirés ; image Docker sans système ;
  cartes du README en WebP ; vérification de publication adaptée à une
  image sans shell.

**Mesuré** (France, mêmes points, un client ; médianes en ms, sauf
5 000 × 5 000 : meilleur de 2)

| | 0.1.0 | lot 1 + 2 | 0.2.0 |
|---|---|---|---|
| trajet sans géométrie (p99) | 2,10 (8,37) | 0,36 (0,55) | 0,29 (0,39) |
| trajet avec géométrie (p99) | 2,86 (5,41) | 1,18 (2,27) | 0,85 (1,45) |
| matrice 10 × 10, JSON | 12,0 | 1,7 | 1,6 |
| matrice 100 × 100, JSON | 16,0 | 4,9 | 4,9 |
| matrice 1 000 × 1 000, JSON / binaire | 123 / 86 | 67 / 53 | 69 / 50 |
| matrice 5 000 × 5 000, JSON / binaire | 1 799 / 562 | 844 / 473 | 859 / 491 |
| isochrones 15 et 60 min | 458 | 448 | 39 |
| serveur prêt | 11,0 s | 4,9 s | 2,8 s |
| empreinte au repos | 6,7 Go | 3,9 Go | 3,9 Go |
| fichier | 5,06 Go | 3,69 Go | 3,69 Go |

- D'un passage à l'autre, un trajet varie de 15 à 20 % (0,29 à 0,35 ms sans
  géométrie, 0,85 à 1,00 ms avec) ; la machine n'était pas au repos complet
  (indexation de Spotlight pendant une partie des mesures).
- **Île-de-France** : trajet 0,37 → 0,17 ms, avec géométrie 0,51 → 0,26,
  matrice 1 000 × 1 000 en JSON 81 → 49, isochrones 15 et 60 min 636 → 55 ;
  fichier 234 → 179 Mo, repos 320 → 196 Mo.
- **Sous charge** (France, `bench_server.sh`, la 0.1.0 recompilée et
  repassée sur les mêmes points) : trajets 2 515 → 6 822 par seconde à 32
  clients, isochrones de 60 min 9 → 85 par seconde à 8 clients ; 8
  isochrones de 120 min à la fois : 12 → 6,8 Go au pire.
- **Import** : France 311 à 330 s (365 à 422 s avec les lots 1 et 2),
  Île-de-France 15,3 s. Pic d'empreinte 9,4 à 13,6 Go : la courbe de
  mémoire du lot 2 et celle du lot 3 sont les mêmes, à 13 Go vers la 45e
  seconde.
- **Module Python**, Île-de-France : 100² en 2,2 ms, 1 000² en 25,5 ms,
  5 000² en 287 ms.
- **Image Docker** : 126 → 8,6 Mo, 35 → 3,6 Mo à télécharger.

**Trouvé en chemin**

- Un point de départ d'où ne partent que des ferries pouvait être hors de
  sa propre isochrone : corrigé, le point lui-même compte toujours.
- Le test des isochrones ne comptait pas les arrivées de ferry d'où aucune
  route ne repart à temps ; il passait par chance avec sa graine (25 graines
  sur 96 échouaient). Corrigé, puis essayé avec 192 graines : 188 passent,
  4 tirent trop peu de points pour les seuils du test.
- Le serveur n'écoute pas SIGTERM (points ouverts).

**Validation**

- Réponses de la 0.2.0 et de la 0.1.0 identiques à l'octet près, sur la
  France et en Île-de-France : 1 000 trajets avec et sans géométrie,
  matrices de 1 à 5 000 points en JSON et en binaire, 12 isochrones.
- Matrices France contre la `table` d'OSRM : mêmes écarts qu'en 0.1.0
  (0,02 % en médiane, 7 cellules sur 999 000 au-delà de 5 %).
- Isochrones contre trajets, Île-de-France, 100 points, 15, 30 et 60 min :
  29 700 comparaisons, aucune différence.
- Import France identique à l'octet près sur quatre passages ; Monaco
  identique sous macOS et dans l'image Linux.
- `scripts/check.sh`, 11 tests du module Python, scénario Docker de la CI
  rejoué en local (linux/arm64) avec la nouvelle image. L'image amd64
  n'est construite et lancée que par la CI et par le workflow de
  publication.

### 2026-12-22 — Visuels du README (D27)

**Fait**

- `scripts/readme_visuals.py` : `charts` écrit trois graphiques SVG en
  anglais et en français (matrices France contre la `table` d'OSRM,
  écart de temps sur 1 000 trajets, latence des trajets) ; `maps`
  demande au serveur un trajet Paris → Ajaccio et les isochrones de
  Paris, reprend les tournées de `tournees.py`, et photographie chaque
  carte avec Chrome sans fenêtre (`docs/images/*.jpg`).
- Section « In pictures » / « En images » dans les deux README ;
  mentions des tuiles dans `DONNEES.md`, commandes dans `CLAUDE.md` et
  `CONTRIBUTING.md`.

**Mesuré** (graphe `france-roads`, serveur local)

- Paris → Ajaccio : 16 h 25 min, 1 189 km, ferry Nice → Ajaccio
  compris ; isochrones de Paris à 15, 30, 45 et 60 min (maille de
  200 m) en 1,1 s ; 45 adresses autour de Rungis, matrice 46 × 46 en
  6 ms, trois tournées de 14 à 17 arrêts par PyVRP en 10 s.
- Images : 6 SVG de 4 à 6 Ko, 3 JPEG de 0,55 à 0,77 Mo.

**Validation** : chaque image regardée après rendu (libellés, débords,
tuiles chargées) ; palette vérifiée par le validateur de couleurs
(catégorielle à trois teintes pour les tournées, rampe ordonnée pour les
isochrones).

### 2026-12-22 — Image Docker publiée sur ghcr.io (D26)

**Fait**

- `.github/workflows/release.yml` : à chaque tag `vX.Y.Z`, vérifie que le
  tag est la version des crates, construit l'image pour linux/amd64 et
  linux/arm64, chacune sur une machine GitHub de son architecture, la
  publie sur `ghcr.io/robincwlabbe/routefr` (`X.Y.Z`, `X.Y`, `latest`),
  puis la télécharge et la lance sur chaque plateforme.
- Étiquettes OCI dans le `Dockerfile` (titre, description, source,
  licence) ; README, guide (image publiée, données préparées ailleurs
  puis copiées, version de l'image à fixer), procédure de version dans
  `CONTRIBUTING.md`, CHANGELOG daté.
- L'image « France prête à l'emploi » est écartée pour l'instant et
  rangée dans les options (D26).

**Validation**

- Syntaxe du workflow vérifiée ; ses commandes shell (comparaison du tag
  et de la version, réunion des empreintes sous les étiquettes) jouées à
  blanc.
- Image construite en local (linux/arm64, 126 Mo), étiquettes présentes,
  `--help` et les quatre programmes trouvés, comme le fait le job de
  vérification.

**Publication de la version 0.1.0**

- Tag `v0.1.0` (annoté, sur `05b69e2`) : `release.yml` passe ses six
  jobs (version, une image par plateforme, étiquettes, lancement sur
  chaque plateforme) ; la CI du même commit passe aussi.
- `ghcr.io/robincwlabbe/routefr` : `0.1.0`, `0.1` et `latest` pointent
  sur un index linux/amd64 et linux/arm64 (plus les attestations de
  construction de buildx), avec la description et la licence. Le paquet
  est public d'emblée : son manifeste se lit sans connexion, sans
  réglage à faire sur GitHub.

### 2026-12-22 — P9 : préparation de la publication sur GitHub

**Fait** (D25)

- **Choix de l'utilisateur** : licence MIT ou Apache 2.0 au choix ;
  README d'accueil en anglais (`README.md`), le reste en français
  (`README.fr.md` reprend l'ancien README) ; historique public réduit à
  un seul commit neuf, signé Robin LABBÉ avec l'adresse masquée que
  fournit GitHub ; dépôt <https://github.com/robincwlabbe/routefr>
  (`repository` des manifestes, badge de la CI, commande `git clone`) ;
  image Docker construite et testée.
- **Code** : les 185 éléments publics sans documentation le sont
  (`missing_docs` est un avertissement du workspace, donc une erreur
  dans `check.sh`) ; `check.sh` construit aussi la documentation avec
  `-D warnings` (trois liens vers des éléments privés corrigés).
  Licence dans les `Cargo.toml` et le `pyproject.toml`. Exemple Rust
  exécutable : `crates/routefr-osm/examples/matrice.rs` (trajet et
  matrice depuis la bibliothèque).
- **Guides** :
  - `docs/GUIDE.md` : installer, préparer les données, options du
    serveur, machine selon la zone, Docker, systemd, mise à jour sans
    coupure, usages ;
  - `docs/DONNEES.md` : sources, licences et attributions (ODbL, Licence
    Ouverte 2.0, politique des tuiles d'OpenStreetMap), tailles,
    rythme de mise à jour, procédure, filtrage ;
  - `docs/PERFORMANCES.md` : la machine, les versions et images (digest
    de l'image OSRM), les extraits datés avec leur MD5, les commandes, et
    tous les chiffres de référence (import, mémoire, démarrage, trajets,
    charge, matrices, écarts, isochrones, géocodage).
- **Dépôt** : `LICENSE-MIT` et `LICENSE-APACHE` (textes canoniques
  copiés de crates locales, pas téléchargés), `CONTRIBUTING.md`,
  `CHANGELOG.md`, `.github/workflows/ci.yml` (format, clippy, tests et
  documentation ; tests du module Python sur Monaco et la BAN des
  Alpes-Maritimes, téléchargés par la CI et gardés une semaine en
  cache ; image Docker importée et interrogée sur Monaco).
  `data/README.md` complété (Île-de-France, France, OSRM Homebrew,
  images de base Docker).
- **Docker** : `Dockerfile` en deux étapes (`rust:1.100-slim-bookworm`,
  `debian:bookworm-slim`, téléchargées avec l'accord de l'utilisateur :
  311 Mo), utilisateur sans droits, données dans `/data`, serveur sur
  `0.0.0.0:8080` ; `.dockerignore`. `deploy/routefr-server.service`
  (systemd, fichiers en lecture seule, `MemoryHigh`).
- **Vérification de confidentialité** : aucun chemin local ni donnée
  personnelle dans les 86 fichiers à publier. L'historique actuel porte
  l'adresse de l'auteur dans chaque commit : il ne sera pas publié
  (commit neuf, D25).

**Mesuré**

- **Image Docker** : 126 Mo (dont 97 Mo de Debian) ; les 92 crates
  compilées en 23 s dans Docker, 25 s pour toute l'image. Dans le
  conteneur : import de Monaco en 0,05 s, serveur prêt aussitôt, `/info`
  et `/route` justes (Casino → Fontvieille : 4 min 59, 3 051 m, comme
  hors conteneur).
- **Imports refaits** pour le guide : Île-de-France en 18,0 s (lecture
  2,4 s, construction 15,2 s), 0,91 Go d'empreinte au plus, fichier
  identique à l'octet au graphe gardé ; Alpes-Maritimes en 1,8 s,
  0,20 Go.
- **Serveur au repos** : 62 Mo (Alpes-Maritimes, prêt en 0,04 s),
  0,32 Go (Île-de-France, 0,27 s).

**Validation depuis une copie neuve** (fichiers suivis et nouveaux,
sans `data/` ni `target/`, dans un dossier temporaire ; Monaco et la BAN
des Alpes-Maritimes copiés plutôt que retéléchargés)

- README : compilation, import de Monaco, serveur, `/route`, `/matrix`
  et `/isochrone` justes ; exemple Rust du guide ; index d'adresses et
  recherche (« 12 av Jean Médecin Nice » en premier, score 0,98).
- `scripts/check.sh` passe : format, clippy, 122 tests (60 dans
  `routefr-osm`, 29 dans le cœur, 17 dans le géocodage, 10 dans le
  serveur, 4 dans le module Python, 2 sur Monaco), documentation.
- Module Python : `setup_py.sh` hors ligne échoue, le cache d'uv n'ayant
  plus tous les paquets (sans réseau, rien à redire au script) ;
  l'environnement existant, relié à la copie, construit la roue et
  passe les 11 tests.
- **Banc reproduit** : `OSRM_VARIANTS=aligned scripts/compare_osrm.sh`
  sur Monaco, 1 000 paires. OSRM donne exactement les valeurs de P2
  (aucune sur 1 000 ne change) ; routefr 1,24 s de moins en médiane
  (troncature des virages, voir les points ouverts) : écart médian
  0,82 %, médiane signée −0,76 %, 682 trajets au même itinéraire.

**Publication**

- Dépôt <https://github.com/robincwlabbe/routefr>, compte de
  l'utilisateur : un seul commit (`abbb4c9`), signé Robin LABBÉ avec
  l'adresse masquée de GitHub, envoyé comme `main`. Son contenu est
  celui de la branche locale `p9`, à l'octet près.
- La première exécution de la CI passe ses quatre étapes : données de
  test, Rust (format, clippy, tests, documentation), module Python,
  image Docker.
- En local, `main` suit `origin/main`, et ce dépôt signe ses commits
  avec la même adresse masquée.

### 2026-12-21 — P8 : intégration aux solveurs

**Fait** (D9 tranchée : PyVRP ; D10 mise en œuvre)

- **Téléchargements**, avec l'accord de l'utilisateur
  (`data/README.md`) : environnement Python `data/tools/py` (numpy 2.5.5,
  PyVRP 0.14.1, maturin 1.16.0 : 42,8 Mo), crates pyo3 0.30.1 et numpy
  0.30.0, et vrp-cli 1.25.0 compilé dans `data/tools/vrp-cli` (5,1 Mo de
  sources en tout).
- **Crate `routefr-py`**, module Python `routefr` :
  - `Graph` : `matrix` (temps et distances en `uint32`, sans copie),
    `route`, `snap` ;
  - `Geocoder` : `search`, `search_many`, `positions`, `reverse` ;
  - calculs sans le verrou de l'interpréteur, annotations de types
    (`routefr.pyi`) ;
  - scripts `setup_py.sh` (environnement) et `check_py.sh` (construit la
    roue, l'installe, lance les tests).
- **Banc des solveurs** `scripts/compare_vrp.py` : les deux sur les mêmes
  instances franciliennes, au même objectif et au même temps.
- **Exemple de bout en bout** `crates/routefr-py/examples/tournees.py` :
  un CSV d'adresses (ou des adresses tirées de la BAN), un dépôt,
  géocodage, matrice, tournées PyVRP, GeoJSON des tracés.
- Graphes de Monaco et des Alpes-Maritimes réimportés au format actuel
  (version 5) : 0,2 s et 1,8 s.

**Mesuré** (M1 Pro, 8 cœurs, 16 Go)

- **Module, Île-de-France** : graphe chargé en 0,31 s ; matrice
  100 × 100 en 3,3 ms, 1 000 × 1 000 en 33 ms (par HTTP : 34 ms de
  calcul, 37 ms aller-retour), 5 000 × 5 000 en 0,34 s ; 1,0 Go de
  mémoire.
- **Tests** : 4 en Rust, 11 en Python (matrice = trajets un par un,
  cibles distinctes, threads, appels simultanés de quatre threads Python,
  erreurs, géocodage inverse puis direct de 50 adresses).
- **`vrp` contre PyVRP** (tableau complet dans D9) : PyVRP gagne sur les
  16 cas, de 0,9 à 12,5 % de temps de trajet en moins. L'écart grandit
  avec la taille et les créneaux : sur 1 000 clients avec créneaux,
  81,5 h contre 91,6 h à 60 s. Une seule graine de PyVRP, sur un cœur,
  fait mieux que le meilleur essai de `vrp` sur 8 cœurs, partout.
- **De bout en bout** (1 000 adresses tirées de la BAN autour de Rungis,
  créneaux de 2 h, 5 min par arrêt, graphe Île-de-France, index France) :
  chargements 0,3 s (graphe) et 0,4 s (adresses) ; géocodage 7 ms ;
  matrice 34 ms ; PyVRP 60 s → 1 000 clients servis, 59 tournées,
  174,8 h, 3 090 km ; tracés en GeoJSON en 60 ms. Mémoire du processus
  1,25 Go. Hors solveur, routefr prend 41 ms.

**Écarts avec la feuille de route** : la feuille de route prévoyait `vrp`
dans le même processus ; la comparaison prévue par D9 a donné PyVRP,
branché dans le même processus Python par les tableaux numpy. Le module
a aussi le géocodage et les trajets, en plus des matrices.

### 2026-12-21 — P7 : géocodage BAN

**Fait** (D24 ; D8 révisée : un index maison plutôt que `tantivy`)

- **Données** : la BAN au format addok du 21/12/2026, Alpes-Maritimes
  (11,3 Mo) puis France (1,32 Go), téléchargées avec l'accord de
  l'utilisateur (`data/README.md`). L'outre-mer est laissé de côté,
  comme dans le graphe.
- **Crate `routefr-geocode`** : lecture de la BAN sur tous les cœurs,
  index (mots, entrées par mot, clés de suppression pour les fautes,
  numéros par voie, grille pour le géocodage inverse), fichier binaire
  vérifié par somme de contrôle (déplacée dans `routefr-core` pour servir
  aux deux formats). Binaire `routefr-geocode` : `import`, `search`,
  `reverse` et `check`, qui tire des numéros au hasard, écrit chaque
  adresse de sept façons et compte celles retrouvées.
- **Serveur** : `GET /geocode`, `POST /geocode` par lots (sur
  `--matrix-threads` threads, au plus `--max-geocode-queries` adresses,
  10 000 par défaut), `GET /reverse` ; `--geocode <index>` le charge en
  même temps que le graphe. Sans index, ces services répondent `501
  NoGeocoder`. `/info` décrit l'index. La page de contrôle cherche les
  adresses en cours de frappe et a un mode « adresse » (géocodage
  inverse au clic).
- OpenAPI, README à jour ; 17 tests dans le crate (dont le géocodage
  inverse contre un parcours de tous les points), 2 de plus côté
  serveur.

**Mesuré**

- **Import** : Alpes-Maritimes en 0,1 s (7,5 Mo) ; France en 22 s
  (lecture 13 s, construction 7 à 8 s), 3,4 Go au plus, fichier de
  804 Mo, chargé en 0,4 s (860 Mo en mémoire). 34 791 communes,
  2,16 millions de voies, 228 000 lieux-dits, 25,2 millions de numéros,
  376 000 mots.
- **Taux de réussite, France** (5 000 numéros tirés au hasard ; trouvée =
  même voie et même numéro en premier résultat) :

| requête | essais | trouvée | à moins de 50 m |
|---|---|---|---|
| libellé BAN | 5 000 | 99,9 % | 100,0 % |
| minuscules, sans accents ni code postal | 5 000 | 99,8 % | 99,8 % |
| abrégée (av, bd, St…) | 5 000 | 99,9 % | 100,0 % |
| sans commune (numéro, voie, code postal) | 5 000 | 97,5 % | 97,5 % |
| une faute dans la voie | 4 840 | 99,9 % | 99,9 % |
| une faute dans la voie, une dans la commune | 4 642 | 99,5 % | 99,5 % |
| voie seule, sans numéro | 5 000 | 99,9 % | 99,9 % |

  Sans commune, les échecs sont presque tous des homonymes réels : un
  code postal couvre plusieurs communes qui ont chacune leur « Rue
  Principale ». Les autres : suffixes rares (`194local1`), fautes qui
  forment un autre mot (`Moulir`), doublons de la BAN.
- **Ce que les mesures ont corrigé** (Alpes-Maritimes puis France) :
  numérotation métrique à cinq chiffres prise pour un code postal,
  `France` retiré des noms de rues (« Route de France »), ordre des mots
  ignoré (« route de Nice, Colomars »), commune nommée deux fois, mots
  répétés d'un nom (« Rue du Moulin du Pont »), mot du département
  (`Haut-Rhin`), lettre isolée prise pour un suffixe (`15 A Loghja`) :
  de 99,3 à 99,6 % au premier essai à 99,5 à 100 %.
- **Temps** : 0,02 ms par recherche en médiane, 13 ms au 99e centile, 70
  ms au plus (les fautes de frappe, qui essaient trois mots de départ
  sur de grandes listes).
- **Par HTTP** (graphe Île-de-France, index France) : 1 000 adresses
  écrites en minuscules sans accents ni code postal, en un `POST
  /geocode`, en 9 à 11 ms de calcul (12 ms aller-retour), 999 retrouvées ;
  puis la matrice 1 000 × 1 000 de ces adresses en 34 ms (binaire).
- L'OpenAPI a été revérifiée contre le serveur, avec et sans index :
  39 exemples et 34 appels réels conformes.

**Écarts avec la feuille de route** : `tantivy` remplacé par un index
écrit pour les adresses (D24), avec l'accord de l'utilisateur ; points
d'entrée HTTP et page de contrôle en plus.

### 2026-12-21 — Ferries : Corse, îles et bacs

**Fait** (D23)

- **Profil** : `route=ferry` et `route=shuttle_train`, avec une
  autorisation explicite pour les voitures (`motorcar` ou
  `motor_vehicle`) ; durée de traversée lue dans `duration` (minutes,
  `hh:mm`, `hh:mm:ss`, ISO 8601), sinon 5 km/h (10 km/h en navette
  ferroviaire), comme OSRM.
- **Graphe** : un ferry n'est jamais fusionné avec une route ; monter à
  bord ou en descendre est un virage (changement de mode d'OSRM) ; aucun
  point n'est rattaché à un ferry ; une isochrone atteint le
  débarcadère sans couvrir l'eau. Fichier en version 5 (liste des
  tronçons de ferry) : les graphes existants sont à réimporter.
- **Serveur** : `/info` donne `ferry_links`, et son emprise ne compte
  que les routes (pas les ports étrangers reliés par ferry seulement).
- **OSRM `aligned`** : même règle d'accès aux ferries, pour comparer à
  règles égales. `compare_osrm.sh` repréparait toutes les variantes dès
  qu'un profil changeait ; chaque variante ne dépend plus que de son
  propre profil.
- OpenAPI et README à jour ; tests : profil (règles d'accès, durées),
  virages (changement de mode), réseau (durée, non-fusion, rattachement),
  fichier (liste des ferries), ferries aléatoires dans les tests de
  référence, et un ferry vers un port sans route côté serveur.

**Mesuré**

- **Extrait France** : 484 ferries et 2 navettes ferroviaires (Le
  Shuttle) ; 88 ferries ouverts explicitement aux voitures (73 avec une
  durée), 281 fermés, 113 sans indication (des bateaux de passagers pour
  la plupart). La Corse pèse 0,85 % des nœuds routiers.
- **Import** : 6 min 46 s (lecture 15,6 s, construction 6 min 27 s),
  pic d'empreinte 13,1 Go ; la plus grande composante garde 98,66 % des
  nœuds routiers (97,73 % avant) ; 8,00 millions de nœuds, 18,01
  millions d'arêtes (+0,6 %), 78 tronçons de ferry ; 83,41 millions
  d'arêtes dans la CH ; fichier de 5,06 Go (5,03).
- **OSRM `aligned` repréparé** : 31 min (extraction 16,5 min à 10,1 Go,
  contraction 14 min à 7,9 Go).
- **1 000 trajets contre OSRM** :

| | avant | après |
|---|---|---|
| écart de temps : médiane, p95 | 0,02 %, 0,06 % | 0,02 %, 0,07 % |
| écart de temps maximal | 5,37 % (bac Le Verdon – Royan) | 0,39 % |
| trajets à plus de 5 % | 1 | 0 |
| trajets identiques à OSRM | 880 | 890 |
| distance à plus de 5 % | 3 | 3 |

  Les 7 trajets qui partent de Corse ou y arrivent (11,7 à 19,3 h) sont
  à moins de 0,03 % d'OSRM, par le même itinéraire.
- **Matrice 1 000 × 1 000 contre OSRM** (nouveaux points tirés : le
  réseau a changé) :

| | avant | après |
|---|---|---|
| écart de temps : médiane, p99 | 0,02 %, 0,13 % | 0,02 %, 0,15 % |
| écart de temps maximal | 104 % | 14,4 % |
| cellules à plus de 5 % | 1 052 (dont 1 049 autour d'un bac) | 7 |
| distance à plus de 15 % | 1 131 | 228 |

  5 des 7 cellules partent d'un point de Liévin posé sur un carrefour :
  OSRM le rattache à une rue qu'il quitte par un tour de pâté de
  maisons (2 min 20 s), nous au carrefour même (points ouverts).
  Temps : serveur sur 8 threads 85 ms en binaire, 135 ms en JSON ;
  OSRM 2,12 s.
- **Par HTTP** : Ajaccio → Marseille 9 h 47 (via Toulon), Bastia →
  Nice 6 h 29 (par L'Île-Rousse), Royan → Le Verdon 34 min ; isochrone
  de 120 min depuis Bastia en 0,26 s.

### 2026-12-21 — Correctifs après P6 : mémoire du serveur, virages, ponts mobiles

**Fait**

- **État des recherches clairsemé** (D22) : `routefr_core::IdMap`, table
  de hachage vidée en temps constant, remplace les tableaux à la taille du
  graphe dans la recherche CH, les matrices, PHAST, les isochrones et les
  témoins de la contraction. L'état d'une isochrone est créé à chaque
  appel et rendu à la fin.
- **Isochrones à la fois** : `--isochrones` (par défaut la moitié des
  cœurs, 4 sur 8), un second sémaphore pris avant celui des routeurs ;
  `/info` le donne.
- **Coûts de virage tronqués au dixième de seconde**, comme OSRM (D5).
  C'était la cause des « itinéraires plus longs » (voir plus bas).
- **Ponts mobiles** (`bridge=movable`) à 5 km/h sauf `maxspeed`, comme
  OSRM (D12). Vérifié au passage : OSRM franchit à contresens 28 des 30
  ponts mobiles à sens unique de France (dont le pont levant de l'A 29) ;
  nous gardons le sens unique.
- `bench_server.sh` donne l'empreinte physique (`vmmap`) en plus de la
  mémoire résidente.

**Tests** (`scripts/check.sh` passe : 28 tests dans le cœur, 58 dans
`routefr-osm`, 2 sur Monaco, 8 dans `routefr-server`)

- `IdMap` comparée à une `HashMap` sur 40 tours d'insertions, de mises à
  jour et de vidages, dont deux de 2 millions d'opérations qui la font
  grandir puis rétrécir ; numéros de génération qui reviennent à zéro.
- Serveur : 12 isochrones lancées ensemble avec une seule permise à la
  fois, et des trajets en même temps ; réponses identiques aux appels un
  par un.
- Ponts mobiles : 5 km/h sans `maxspeed`, la limite sinon.
- Virages : valeurs tronquées (un virage à droite de moins de 40° ne
  coûte rien, une légère bifurcation à gauche 0,1 s). Le test qui compare
  les trajets entre points rattachés à un graphe où ces points sont des
  nœuds tolère 0,1 s de plus : l'angle vers un nœud inséré (coordonnée
  arrondie) peut tomber de l'autre côté d'une marche.
- Toutes les vérifications de performance (Île-de-France et France)
  donnent 0 écart avec le Dijkstra de référence, et PHAST 0 résultat
  différent.

**Itinéraires plus longs : la cause**

À temps presque égal, notre itinéraire était le plus long dans 97 % des
cas divergents en France (86 % en Île-de-France). Trente trajets
divergents découpés en morceaux, chronométrés par les deux moteurs :
routefr comptait en moyenne **0,04 s de plus par intersection
traversée**, et rien par kilomètre. Une nationale en traverse 150 à 250
par heure (6 s/h de trop), une autoroute une quarantaine (moins d'1 s/h) :
routefr penchait donc vers l'autoroute, plus longue.

- La formule de virage était la même. L'angle d'abord soupçonné n'y est
  pour rien : prendre la direction des routes à 3, 4, 5, 20, 30 ou 40 m
  au lieu de 10 éloigne les trajets de ceux d'OSRM en Île-de-France.
- OSRM range ses pénalités de virage en entiers de 100 ms
  (`TurnPenalty`), et la conversion tronque : un passage presque tout
  droit (sous 0,1 s) ne lui coûte rien, alors que nous comptions ces
  quelques centièmes. Arrondir au dixième au lieu de tronquer laisse le
  biais (+0,12 % en Île-de-France).

**Contre OSRM `aligned`, 1 000 trajets**

| | Île-de-France, avant | après | France, avant | après |
|---|---|---|---|---|
| écart médian de temps | 0,15 % | **0,05 %** | 0,07 % | **0,02 %** |
| écart médian signé | +0,14 % | −0,02 % | +0,07 % | −0,01 % |
| p95 | 0,39 % | 0,29 % | 0,16 % | **0,06 %** |
| distance > 5 % | 8 | 6 | 5 | 3 |
| même itinéraire (≥ 99,9 % partagé) | 864 | 808 | 878 | 880 |
| part partagée, moyenne | 99,41 % | 99,31 % | 99,6 % | 99,75 % |

- En Île-de-France, 65 trajets identiques avant ne le sont plus : ils
  diffèrent d'OSRM de moins de 1 s en médiane et de 4 m, des
  quasi-égalités que la marche de 0,1 s fait basculer d'un côté ou de
  l'autre selon l'angle exact de chaque moteur. Exemple : au nord-ouest
  de Paris, deux traversées de 12 km (Asnières – Boulogne) à une seconde
  près sur 80 minutes.
- France : le seul trajet au-delà de 5 % en temps reste le bac Le
  Verdon – Royan (+5,4 %).

**Matrice France 1 000 × 1 000 contre OSRM `aligned`** (sans la
diagonale ; entre parenthèses, P6)

| | médiane | médiane signée | p95 | p99 | > 5 % | > 15 % |
|---|---|---|---|---|---|---|
| temps | 0,02 % (0,07) | −0,01 % (+0,07) | 0,07 % (0,17) | 0,13 % (0,27) | 1 052 (1 054) | 718 (723) |
| distance | 0,00 % (0,00) | 0,00 % (0,00) | 0,01 % (0,02) | 0,63 % (0,99) | 1 945 (2 720) | 1 131 (1 296) |

- Au-delà de 5 % en temps : 1 049 cellules du point 645 (bac du
  Médoc), 2 du même bac (801 ↔ 970), et le demi-tour d'OSRM avant
  l'arrivée à Toulon (292 → 525). **Le pont Chaban-Delmas (0 ↔ 75)
  coïncide maintenant.**
- Distance au-delà de 15 %, hors point 645 : **138 cellules au lieu de
  303, et la nôtre n'est plus la plus longue que dans 24 cas** (294 en
  P6). L'écart médian de temps de ces cellules est de 0,02 % : des
  itinéraires différents mais également rapides.

**Temps des matrices, France** (HTTP, meilleur de 3 ; entre parenthèses,
P6)

| | 100 × 100 | 1 000 × 1 000 | 5 000 × 5 000 |
|---|---|---|---|
| serveur, 1 thread, JSON | 37 ms (38) | 379 ms (312) | 3,67 s (3,11) |
| serveur, 1 thread, binaire | 37 ms (35) | 334 ms (275) | 2,60 s (2,10) |
| serveur, 8 threads, JSON | **16 ms** (35) | **125 ms** (140) | **1,94 s** (2,22) |
| serveur, 8 threads, binaire | **15 ms** (34) | **76 ms** (90) | 0,60 s (0,61) |
| OSRM `table`, JSON | 153 ms (178) | 2,16 s (2,22) | 21,9 s (22,3) |

- Sur 8 threads, les petites et moyennes matrices gagnent : en P6, chaque
  thread effaçait un état à la taille du graphe. Sur un thread, la table
  de hachage coûte 20 % : en P6 l'allocateur du serveur réutilisait les
  pages des tableaux d'un appel à l'autre, ce que `SUIVI` attribuait à
  tort au serveur (« le serveur garde cet état d'une requête à
  l'autre »).
- Commande `matrix` : 100 × 100 en 33 ms de calcul sur 8 threads, au
  lieu de 0,33 s.

**Serveur France sous charge** (`scripts/bench_server.sh`, les mêmes
1 000 points qu'en P6, au plus 2 isochrones à la fois ; latence mesurée
par le client, en ms, médiane / 99e centile ; entre parenthèses, P6)

| | latence | débit |
|---|---|---|
| trajet (GeoJSON, 182 ko), 1 client | 2,90 / 4,84 (2,55 / 4,61) | 352/s (397) |
| trajet, 8 clients | 3,29 / 6,10 (3,32 / 6,58) | 2 394/s (2 228) |
| trajet, 32 clients | 13,0 / 16,9 (12,7 / 16,4) | 2 455/s (2 497) |
| trajet sans géométrie, 8 clients | 2,15 / 3,82 (2,10 / 3,59) | 3 691/s (3 774) |
| rattachement, 8 clients | 0,14 / 0,25 (0,14 / 0,28) | 55 341/s (53 785) |
| isochrone 15 min, 1 client | 9,2 / 44,2 (8,7 / 39,0) | 87/s (94) |
| isochrone 15 min, 8 clients | 41 / 72 (16,5 / 802) | 180/s (147) |
| isochrone 60 min, 8 clients | 1 461 / 2 284 (484 / 1 270) | 5/s (11) |

**Mémoire du serveur France** (empreinte physique, `vmmap`)

| | P6 | maintenant |
|---|---|---|
| graphe chargé | 6,5 Go | 6,5 Go |
| après des trajets sur les 8 routeurs | 9,6 Go | **6,5 Go** |
| après des isochrones de 60 min, 8 clients | 14,0 Go | **7,2 Go** |

**Combien d'isochrones à la fois** (8 clients, un serveur neuf par
limite ; empreinte relevée après la série)

| limite | 60 min : débit, latence médiane, empreinte | 120 min : débit, latence médiane, empreinte |
|---|---|---|
| 2 | 5/s, 1 461 ms, 7,2 Go (après tout le banc) | 0,8/s, 8 986 ms, 9,1 Go |
| **4 (par défaut)** | 8/s, 754 ms, 7,3 Go | 1,5/s, 4 552 ms, 8,3 Go |
| 8 | 11/s, 448 à 485 ms, 7,1 Go | 1,9/s, 3 420 ms, 9,9 Go |

- **Un routeur ne coûte plus rien de visible**, et une isochrone de
  60 min quelques dizaines de Mo au lieu de 550 : la mémoire suit ce que
  les recherches touchent. Le pire cas mesuré, 8 isochrones de 120 min à
  la fois, laisse 6 Go au système sur 16 (contre 2 Go en P6 avec des
  isochrones de 60 min).
- La limite ne sert donc plus d'abord à la mémoire mais à laisser des
  routeurs aux trajets et aux matrices quand les isochrones affluent.
  D'abord fixée au quart des cœurs (2 sur 8), qui divise par deux le
  débit des isochrones longues, elle est passée à la moitié (4 sur 8,
  80 % du débit maximal) après ces mesures.
- Un trajet seul prend 2,90 ms au lieu de 2,55 (la table de hachage,
  D22) ; à 8 et 32 clients, rien ne change. Le 99e centile des
  isochrones de 15 min à 8 clients tombe de 802 à 72 ms : en P6, c'était
  la première isochrone de chaque routeur, qui allouait son état.
- L'empreinte relevée après une série dépend aussi de ce que
  l'allocateur garde : 2 et 4 isochrones à la fois ne s'ordonnent pas
  comme attendu sur 120 min.

**Trajet seul contre OSRM, France** (1 000 paires, un client Python sur
une connexion gardée, un serveur à la fois ; médiane / 99e centile)

| | routefr | OSRM |
|---|---|---|
| avec géométrie (GeoJSON) | 3,07 / 5,12 ms | 5,16 / 9,57 ms |
| temps et distance seuls | 1,82 / 3,04 ms | 2,35 / 3,86 ms |
| prêt après le lancement | 9,7 s | 2,5 s |
| empreinte au démarrage, puis après 2 000 trajets | 6,5 Go, 6,5 Go | 5,0 Go, 5,0 Go (4,6 Go résidents) |

OSRM projette ses 8,4 Go de fichiers en mémoire (`mmap`) et les lit à
la demande ; routefr charge ses 5,0 Go d'un bloc.

**Import de la France** : 6 min 8 s (lecture 12,6 s, le PBF étant en
cache ; construction et contraction 5 min 51 s ; écriture 3 s), contre
6 min 20 s pour P6 dans les mêmes conditions. Le pic d'empreinte relevé par `time -l` varie avec l'état de la
machine : 9,7 Go à la mesure de P6, 15,2 Go en relançant le binaire P6
juste avant le nouveau (15,4 Go) ; le pic de mémoire résidente, de 7,1 à
8,7 Go. Le changement n'y est pour rien. 82,97 millions d'arêtes dans la
CH (83,00 en P6).

**Écarts avec la feuille de route** : ces correctifs n'étaient pas
prévus ; ils viennent des mesures de P6 et des choix de l'utilisateur
(mémoire du serveur, alignement sur OSRM des ponts mobiles et des
itinéraires plus longs).

### 2026-12-21 — P6 : France entière

**Fait**

- Extrait Geofabrik `france-261220.osm.pbf` (5,14 Go, md5 vérifié) dans
  `data/osm/france-latest.osm.pbf`. Le téléchargement, à environ
  1,5 Mo/s, est limité côté Geofabrik (une connexion par client).
- Import économe en mémoire (D21) : tronçons en arène, positions des nœuds
  rangées en place pendant la lecture, construction par étapes
  (`prepare_road_graph` puis `Prepared::contract`, les données OSM sont
  libérées avant la contraction), écriture et lecture du fichier en flux.
- Contraction parallèle par tours (D21), au résultat identique quel que
  soit le nombre de threads.
- Format de fichier 4 (D14, D21) : index de rattachement rangé dans le
  fichier, somme de contrôle rapide, listes de la CH par comptage. Les
  fichiers de version 3 sont refusés : il faut réimporter.
- Index de rattachement maison (R-tree compact, D21) à la place de
  `rstar` ; 8 crates de moins dans `Cargo.lock`.
- Scripts :
  - `filter_roads.py` (pyosmium, installé dans `data/tools`, D21) : garde
    d'un extrait ce que les profils voiture lisent, pour qu'OSRM tienne
    en mémoire sur la France ;
  - `compare_osrm.sh` attend OSRM jusqu'à 10 minutes (au lieu de 30 s, et
    échoue s'il ne répond pas) ;
  - `bench_table.sh` fait tourner un service à la fois (commande, chaque
    serveur, puis OSRM) : deux serveurs France et OSRM ne tiennent pas
    ensemble en 16 Go. Il lit les réponses par morceaux, vérifie leur
    taille, et redemande une réponse coupée en le notant dans le rapport ;
  - `OSRM_NATIVE=1` (`compare_osrm.sh`, `bench_table.sh`) fait tourner
    l'OSRM installé sur la machine au lieu de Docker, après avoir vérifié
    que c'est la version de l'image (`scripts/osrm/native.sh`) ; nos
    profils OSRM trouvent les profils standard par `OSRM_PROFILES`.
- Feuille de route : contraction parallèle et démarrage rapide ajoutés à
  P6 ; profils piéton, vélo et poids lourd, vitesses par tranche horaire
  (CCH), matrices au fil de l'eau et choix de PHAST par requête rangés
  dans les options.

**Tests** (`scripts/check.sh` passe : 26 tests dans le cœur, 57 dans
`routefr-osm`, 2 sur Monaco, 7 dans `routefr-server`)

- Contraction : un test sur une grille de 3 600 nœuds vérifie que 1 et
  4 threads donnent la même hiérarchie, et 300 trajets contre Dijkstra.
- Fichier : somme de contrôle indépendante du découpage des lectures et
  sensible à chaque octet ; index de rattachement relu à l'identique, et
  refusé s'il manque un segment, en a un en double ou inconnu, ou si une
  boîte est vide ou de trop.
- Vérifié à l'octet à chaque étape : graphe de l'Île-de-France identique
  avant et après chaque changement de l'import (jusqu'à la contraction
  parallèle, qui change l'ordre) ; matrices 1 500 × 1 500 identiques entre
  `rstar` et le nouvel index (points hors des routes et sur les routes) et
  entre la contraction séquentielle et parallèle ; fichiers identiques
  avec 1 et 8 threads.

**Import de la France** (`france-latest.osm.pbf`, 5,14 Go ; 8 cœurs)

| | P6 au départ (séquentiel) | fin de P6 |
|---|---|---|
| lecture du PBF | 41 s | 41 s |
| construction avant contraction | 43 s | 42 s |
| contraction | 14 min 53 s | 5 min 35 s |
| écriture | 8 s | 3 s |
| **total** | **16 min 25 s** | **7 min 10 s** |
| pic de mémoire résidente | 6,9 Go (première minute) | 4,9 Go mesurés, sous pression |
| fichier | 4,32 Go (version 3) | 5,03 Go (version 4, avec l'index) |

- Graphe : 6,7 millions de chemins retenus, 52 millions de nœuds OSM ;
  7,95 millions de nœuds et 17,9 millions d'arêtes, 43 millions de points
  de géométrie ; 17,9 millions d'états et 33,2 millions de virages ;
  92 672 interdictions de tourner appliquées sur 94 297 lues. La plus
  grande composante tient 97,7 % des nœuds routiers.
- CH : 83,0 millions d'arêtes, dont 49,9 millions de raccourcis (+0,14 %
  par rapport à la contraction séquentielle).
- Mémoire : avant les changements de l'import, l'extrapolation depuis
  l'Île-de-France donnait environ 20 Go. Le pic est à la première minute
  (compaction des tronçons), la contraction tourne entre 3,6 et 4,8 Go.
  Le second import a été mesuré alors que le système avait déjà 5 Go en
  swap (l'essai d'OSRM dans Docker) : sa mémoire résidente (4,9 Go) sous-
  estime sans doute le pic ; la mesure fiable reste 6,9 Go, sur une partie
  de l'import qui n'a pas changé depuis. Sans swap de l'import lui-même
  dans les deux cas.
- **La Corse et les îles sans pont ne sont pas dans le graphe** : les
  ferries ne sont pas gérés (D12), et seule la plus grande composante
  fortement connexe est gardée (D15). Un point à Ajaccio est refusé
  (`TooFar`, à 221 km de la route la plus proche).

**Serveur sur la France**

| | début de P6 | fin de P6 |
|---|---|---|
| prêt à répondre | 24,5 s | 10,0 s |
| dont chargement du fichier | 15,1 s | 8,8 s |
| dont index (rattachement, graphe inversé…) | 9,1 s | 1,0 s |
| mémoire au repos (empreinte) | 6,8 Go | 6,5 Go |

Paris → Marseille : 8 h 14, 774,7 km, calculé en 2,4 ms ; Brest →
Strasbourg : 11 h 28, 1 075 km ; mêmes valeurs avant et après.

**Comparaison avec OSRM `aligned` sur la France** (1 000 paires au hasard
sur les routes, graine 1 ; trajets de 6 h et 539 km en médiane, jusqu'à
15 h 27 et 1 395 km)

OSRM ne tient pas dans Docker sur la France : `osrm-extract` garde tous
les chemins et nœuds du fichier, dépasse les 12,5 Go de la machine
virtuelle sur l'extrait complet, et s'enlise encore à 90 % de son graphe
des virages sur un extrait réduit aux routes (853 Go relus du disque,
arrêté). Deux changements :

- l'extrait est filtré par `scripts/filter_roads.py` (5,14 Go → 716 Mo,
  9 min 28 s). routefr en tire le même graphe, à l'octet, que de
  l'extrait complet (vérifié sur la France, Monaco et les
  Alpes-Maritimes), et OSRM les mêmes trajets (1 000 paires des
  Alpes-Maritimes) ;
- OSRM tourne hors de Docker, installé par Homebrew dans la même version
  (26.11.0, profils identiques), avec `OSRM_NATIVE=1`. Sur les 1 000
  paires des Alpes-Maritimes, il donne les mêmes valeurs que dans Docker
  (deux temps diffèrent de 0,1 s, un arrondi).

OSRM sur la France : extraction 15 min 27 s (10,1 Go au plus),
contraction 13 min 9 s (7,9 Go), 8,4 Go de données ; prêt à répondre en
3 s (fichiers projetés en mémoire). La comparaison complète, import
routefr compris, a pris 35 min 35 s.

| contre OSRM `aligned` | Alpes-Maritimes | Île-de-France | France |
|---|---|---|---|
| temps : médiane, médiane signée, p95, max | 0,12 %, +0,08 %, 0,45 %, 3,25 % | 0,15 %, +0,14 %, 0,39 %, 16,2 % | **0,07 %**, +0,07 %, 0,16 %, 5,44 % |
| paires au-delà de 5 % / 15 % en temps | 0 / 0 | 1 / 1 | 1 / 0 |
| distance : paires au-delà de 5 % / 15 % | 2 / 1 | 8 / 1 | 5 / 1 |
| part de notre itinéraire suivie par OSRM : moyenne | 99,6 % | 99,4 % | 99,6 % |
| même itinéraire (≥ 99,9 %) | 885 | 864 | 878 |

- Sur de longs trajets, les petits écarts de virages se diluent : l'écart
  médian tombe à 0,07 %, le 95e centile à 0,16 %.
- **La seule paire au-delà de 5 % en temps** (500, Essonne → nord du
  Médoc, +5,4 %, +83 km) : OSRM traverse l'estuaire de la Gironde par le
  bac Le Verdon – Royan (25 min, 6,4 km), routefr, qui ignore les
  ferries, fait le tour par Bordeaux.
- Les quatre autres paires au-delà de 5 % en distance (+7,8 à +14 %) ont
  le même temps à 0,2 % près : deux itinéraires presque aussi rapides,
  départagés autrement ; la nôtre est la plus longue, comme en
  Île-de-France (point ouvert).

**Matrices contre OSRM sur la France** (`OSRM_NATIVE=1
scripts/bench_table.sh data/osm/france-roads.osm.pbf` ; points au hasard
sur les routes, sources = cibles ; requête HTTP jusqu'à réception de
toute la réponse ; meilleur de 3 essais ; un seul service à la fois ;
entre parenthèses, l'Île-de-France de P5)

| | 100 × 100 | 1 000 × 1 000 | 5 000 × 5 000 |
|---|---|---|---|
| serveur, 1 thread, JSON | 38 ms (8) | 312 ms (148) | 3,11 s (2,20) |
| serveur, 1 thread, binaire | 35 ms (8) | 275 ms (100) | 2,10 s (1,22) |
| serveur, 8 threads, JSON | 35 ms (4) | 140 ms (79) | 2,22 s (1,43) |
| serveur, 8 threads, binaire | 34 ms (4) | 90 ms (31) | 0,61 s (0,36) |
| OSRM `table`, JSON | 178 ms (64) | 2,22 s (1,11) | 22,3 s (18,1) |

- routefr reste 5 à 7 fois plus rapide qu'OSRM à sortie comparable (JSON,
  un thread), et de 5 à 37 fois en binaire sur 8 threads.
- Sur la France, une petite matrice coûte plus cher qu'en Île-de-France
  (35 ms pour 100 × 100, contre 8) : des points éloignés montent plus
  haut dans la hiérarchie, et les recherches sont plus larges.
- La commande `matrix` n'est plus représentative sur la France : en plus
  des 8,5 s de chargement, chaque thread y alloue son état à la taille
  du graphe (17,9 millions d'états) ; une matrice 100 × 100 y prend
  0,15 s sur un thread et 0,33 s sur huit. (Le serveur ne garde pas cet
  état, contrairement à ce qui était écrit ici : son allocateur en
  réutilise les pages d'un appel à l'autre. Corrigé depuis, D22.)
- Les réponses binaires du serveur sont identiques au fichier de la
  commande.

**Valeurs contre OSRM `aligned`** (1 000 × 1 000 sans la diagonale ;
entre parenthèses, l'Île-de-France)

| | médiane | médiane signée | p95 | p99 | > 5 % | > 15 % |
|---|---|---|---|---|---|---|
| temps | 0,07 % (0,15) | +0,07 % (+0,14) | 0,17 % (0,39) | 0,27 % (0,79) | 1 054 (274) | 723 (29) |
| distance | 0,00 % (0,01) | 0,00 % (0,00) | 0,02 % (0,05) | 0,99 % (2,01) | 2 720 (5 313) | 1 296 (1 326) |

- **Les 1 054 cellules au-delà de 5 % en temps sont expliquées** :
  - 1 049 touchent le point 645, à la pointe du Médoc : OSRM y prend le
    bac Le Verdon – Royan, routefr fait le tour par Bordeaux (jusqu'à
    +104 %) ; les 723 cellules au-delà de 15 % en sont toutes ;
  - 2 (801 ↔ 970) : le même bac, pour un point du Médoc et un autre au
    nord de Royan ;
  - 2 (0 ↔ 75, Bordeaux, −5,7 %, nous plus rapides) : même itinéraire au
    mètre près (16,62 km), mais le profil voiture d'OSRM roule à 5 km/h
    sur les ponts mobiles (`bridge=movable`), ici le pont levant
    Jacques-Chaban-Delmas : 81 s de plus. routefr ne fait pas cette
    distinction ;
  - 1 (292 → 525, Toulon, −6,5 %, 30 s) : OSRM fait un demi-tour sur un
    rond-point juste avant l'arrivée, routefr arrive par l'autre côté
    (27 m de moins).
- Distance au-delà de 15 % : 990 cellules touchent le point 645 ; les
  quelque 300 autres sont des trajets longs (4 h 34 en médiane) où les
  deux moteurs ont presque le même temps (0,08 % d'écart médian) mais
  pas la même route (82 km d'écart médian). **La nôtre est la plus longue
  dans 296 cas sur 305**, comme en Île-de-France (86 %) : à temps presque
  égal, routefr penche vers l'itinéraire le plus long. C'est le point
  ouvert de P3, plus net à cette échelle ; cause à chercher.

**Serveur France sous charge** (`scripts/bench_server.sh`, 1 000 points
au hasard sur les routes, serveur par défaut : 8 requêtes en parallèle ;
latence mesurée par le client, en ms, médiane / 99e centile ; entre
parenthèses, l'Île-de-France de P5)

| | latence | débit |
|---|---|---|
| trajet (GeoJSON, 182 ko), 1 client | 2,55 / 4,61 (0,46 / 0,74) | 397/s (2 170) |
| trajet, 8 clients | 3,32 / 6,58 (0,58 / 1,60) | 2 228/s (12 360) |
| trajet, 32 clients | 12,7 / 16,4 (2,35 / 3,62) | 2 497/s (13 090) |
| trajet sans géométrie, 8 clients | 2,10 / 3,59 (0,40 / 1,08) | 3 774/s (18 120) |
| rattachement, 8 clients | 0,14 / 0,28 (0,13 / 0,24) | 53 785/s (58 840) |
| isochrone 15 min, 1 client | 8,7 / 39,0 (17,4 / 61,1) | 94/s (45) |
| isochrone 15 min, 8 clients | 16,5 / 802 (24,9 / 82,4) | 147/s (231) |
| isochrone 60 min, 8 clients | 484 / 1 270 (942 / 1 217) | 11/s (9) |

- Les trajets France font 539 km en médiane : la recherche dans la
  hiérarchie est plus large (2,4 ms de calcul, contre 0,4 ms en
  Île-de-France), la géométrie plus lourde. Le débit plafonne à environ
  2 500 trajets par seconde sur 8 cœurs.
- Les isochrones sont plus rapides qu'en Île-de-France : la plupart des
  points tirés au hasard sont à la campagne, où une heure de route
  couvre moins de routes. Le 99e centile à 8 clients (0,8 s) est la
  première isochrone de chaque routeur, qui alloue son état.

**Mémoire du serveur France** (empreinte physique, `vmmap`, qui compte
aussi la mémoire compressée par macOS ; la mémoire résidente, elle,
retombe sous pression et trompe)

| | empreinte |
|---|---|
| graphe chargé | 6,5 Go |
| après des trajets sur les 8 routeurs | 9,6 Go |
| après des isochrones de 60 min, 8 à la fois | **14,0 Go** |

- **Chaque routeur coûte environ 390 Mo** (20 Mo en Île-de-France) : la
  recherche dans la CH garde, pour chaque sens, des tableaux à la taille
  du graphe (17,9 millions d'états), alors qu'un trajet n'en touche que
  quelques milliers.
- **Chaque isochrone longue en cours coûte environ 550 Mo de plus** :
  Dijkstra borné, lui aussi avec des tableaux à la taille du graphe
  (coûts, états fixés, entrée dans chaque arête), puis la grille.
- Sur la machine de 16 Go, 8 isochrones de 60 min en parallèle laissent
  donc à peine 2 Go au système. C'était le risque noté en P5 ; il est
  maintenant chiffré.

**Réponse coupée** (vue une fois en P5) : deux fois de plus au premier
passage du banc France, une réponse JSON de 398 Mo s'est arrêtée en
route chez le client Python (`IncompleteRead`, à 78 puis 339 Mo), le
serveur restant en vie et sans message. Le système avait alors 5 à 7 Go
en swap. Non reproduit ensuite : 12 requêtes avec curl, 30 sur un socket
brut (bloquant ou avec délai), une vingtaine avec `urllib`, et tout le
banc relancé, sans une coupure. On ne sait toujours pas qui ferme la
connexion. Le banc lit maintenant par morceaux, vérifie la taille
annoncée, redemande et le signale dans son rapport.

**Écarts avec la feuille de route**

- La validation de P6 est atteinte : prétraitement France en local
  (7 min 10 s), mémoire en service mesurée, comparaison avec OSRM refaite
  sur 1 000 trajets et une matrice 1 000 × 1 000.
- Sont venus en plus : le filtre des extraits et OSRM hors de Docker,
  sans lesquels OSRM ne passait pas sur la France.
- La mémoire en service est mesurée mais pas encore maîtrisée : 14 Go au
  pire sur 16 (voir la prochaine étape).

### 2026-12-20 — P5 : API HTTP et page de contrôle

**Fait**

- `routefr-osm` :
  - `RouterIndex` regroupe ce qu'un routeur lit sans jamais le changer
    (index de rattachement, graphe des virages inversé, arêtes entrantes).
    Il est construit une fois et partagé (`Router::with_index`,
    `Router::fork`) ; `Router::new` ne change pas pour la commande ;
  - module `output` : les sorties texte communes à la commande et au
    serveur (GeoJSON, polyline6, matrices en JSON, isochrones). Les
    sorties de la commande sont restées identiques à l'octet (trajet,
    matrice et isochrone vérifiés).
- Nouveau crate `routefr-server` (D20) :
  - `GET /route`, `POST /matrix` (JSON ou binaire D6), `GET /isochrone`,
    `GET /snap`, `GET /info`, et la page de contrôle sur `/` ;
  - binaire `routefr-server`, avec l'adresse, le nombre de requêtes
    simultanées, les threads des matrices, les limites et PHAST en
    options ;
  - binaire `routefr-load`, outil de charge (bibliothèque standard
    seulement) : des clients sur des connexions persistantes, latence
    mesurée par le client, temps de calcul lu dans `Server-Timing` ;
  - page Leaflet : trajet, isochrone, rattachement, points que l'on
    déplace à la souris, temps de calcul du serveur et de l'aller-retour.
- Scripts : `bench_server.sh` (latence sous charge) ; `bench_table.sh`
  mesure aussi le serveur par HTTP, et vérifie que sa matrice binaire est
  exactement celle de la commande.

**Tests** (`scripts/check.sh` passe : 25 tests dans le cœur, 55 dans
`routefr-osm`, 2 sur Monaco, 7 dans `routefr-server`)

Sept tests d'intégration, sur un quartier en grille construit en mémoire :
sens uniques, vitesses différentes, une avenue en diagonale, un nœud
bloqué, un nœud qui coûte 5 s à franchir, une interdiction de tourner, et une voie sur
laquelle on peut partir mais pas arriver (rattachée ailleurs comme
arrivée). Chaque réponse est comparée, à l'octet près, à ce que la
bibliothèque donne pour les mêmes points :

- 152 trajets, dont deux partent de la voie ou y arrivent, en GeoJSON,
  sans géométrie et en polyline6 ;
- 20 matrices (jusqu'à 10 × 13, avec des sources parmi les cibles et la
  voie parmi les sources), en JSON et en binaire, avec et sans cibles ;
- 30 isochrones (1 à 3 limites, mailles de 20 à 50 m), par Dijkstra et par
  PHAST ; l'en-tête dit quelle recherche a servi ;
- le rattachement de 51 points ;
- 21 cas d'erreur (code HTTP, réponse JSON, code d'erreur) ;
- 64 requêtes simultanées avec 2 requêtes en parallèle au plus : toutes
  justes, et au plus 2 routeurs créés.

Mutations vérifiées, chacune fait échouer un test : cibles de la matrice
ignorées, maille ignorée, arrivée rattachée comme un départ (trajet,
matrice, rattachement), plus de limite au nombre de requêtes
simultanées, plus de limite de rattachement, PHAST jamais utilisé.

Contrôle dans le navigateur, sur les Alpes-Maritimes : trajet Nice →
Cannes (35 min, 33 km, 0,8 ms de calcul), isochrones de 15, 30 et 60 min
depuis Nice, rattachement, déplacement d'un point à la souris.

**Latence sous charge** (`scripts/bench_server.sh` ; 1 000 points au
hasard sur les routes ; chaque client a sa connexion et enchaîne ses
requêtes ; serveur par défaut, 8 requêtes en parallèle ; latence mesurée
par le client, en ms, médiane / 99e centile)

| | Alpes-Maritimes : latence | débit | Île-de-France : latence | débit |
|---|---|---|---|---|
| trajet (GeoJSON), 1 client | 0,38 / 1,01 | 2 310/s | 0,46 / 0,74 | 2 170/s |
| trajet, 8 clients | 0,51 / 1,79 | 13 030/s | 0,58 / 1,60 | 12 360/s |
| trajet, 32 clients | 2,21 / 3,70 | 13 950/s | 2,35 / 3,62 | 13 090/s |
| trajet sans géométrie, 8 clients | 0,27 / 0,73 | 26 170/s | 0,40 / 1,08 | 18 120/s |
| rattachement, 8 clients | 0,12 / 0,24 | 60 630/s | 0,13 / 0,24 | 58 840/s |
| isochrone 15 min, 1 client | 7,4 / 23,2 | 116/s | 17,4 / 61,1 | 45/s |
| isochrone 15 min, 8 clients | 11,0 / 32,5 | 575/s | 24,9 / 82,4 | 231/s |
| isochrone 60 min, 8 clients | 185 / 246 | 42/s | 942 / 1 217 | 9/s |
| mémoire du serveur, chargé puis à la fin | 181 Mo, 930 Mo | | 845 Mo, 3,08 Go | |

- HTTP ajoute environ 0,1 ms par requête : c'est l'écart entre la latence
  et le temps de calcul avec un seul client.
- Le serveur occupe les 8 cœurs dès 8 clients. À 32 clients, le débit ne
  monte plus et l'attente s'ajoute : 2,3 ms de latence pour 0,5 ms de
  calcul.
- Un trajet en Île-de-France coûte à peine plus que sur le département,
  pour un graphe six fois plus grand.
- Chaque routeur coûte environ 20 Mo en Île-de-France (845 → 1 014 Mo
  après les trajets sur 8 routeurs).
- **Isochrones longues en parallèle** : chacune ralentit (942 ms à 60 min
  en Île-de-France, contre 635 ms seule), et la mémoire monte de 1,2 à
  3,1 Go, soit environ 230 Mo par isochrone en cours, surtout la grille et
  ses échantillons. Pour un serveur régional, c'est acceptable. Pour la
  France (P6), il faudra borner le nombre d'isochrones calculées à la fois,
  ou rendre la grille plus économe.

**Matrices par HTTP contre OSRM** (`scripts/bench_table.sh` ; mêmes points
qu'en P3 ; sources = cibles ; requête HTTP jusqu'à réception de toute la
réponse, des deux côtés ; meilleur de 3 essais)

| | 100 × 100 | 1 000 × 1 000 | 5 000 × 5 000 |
|---|---|---|---|
| **Alpes-Maritimes** | | | |
| serveur, 1 thread, JSON | 3 ms | 90 ms | 1,67 s |
| serveur, 1 thread, binaire | 2 ms | 43 ms | 0,64 s |
| serveur, 8 threads, JSON | 2 ms | 63 ms | 1,34 s |
| serveur, 8 threads, binaire | 1 ms | 19 ms | 0,27 s |
| OSRM `table`, JSON | 21 ms | 521 ms | 10,1 s |
| **Île-de-France** | | | |
| serveur, 1 thread, JSON | 8 ms | 148 ms | 2,20 s |
| serveur, 1 thread, binaire | 8 ms | 100 ms | 1,22 s |
| serveur, 8 threads, JSON | 4 ms | 79 ms | 1,43 s |
| serveur, 8 threads, binaire | 4 ms | 31 ms | 0,36 s |
| OSRM `table`, JSON | 64 ms | 1,11 s | 18,1 s |

- La comparaison est enfin équitable : HTTP et JSON des deux côtés, un
  thread par requête comme `osrm-routed`. routefr est 6 à 8 fois plus
  rapide ; en binaire sur 8 threads, de 16 à 50 fois.
- Par rapport à la commande (« service » de P3), HTTP n'ajoute presque
  rien : 90 ms contre 83 ms pour 1 000 × 1 000 en JSON sur le
  département. Le JSON reste le gros du temps des grandes matrices (en
  Île-de-France, 2,2 s en JSON contre 1,2 s en binaire à 5 000 × 5 000).
- Chaque réponse binaire du serveur est vérifiée identique au fichier de
  la commande.
- Une fois, au premier passage du banc en Île-de-France, la réponse JSON
  de 5 000 × 5 000 (352 Mo) s'est arrêtée à 211 Mo, la connexion fermée,
  sans message du serveur ni trace d'arrêt dans le journal du système. Ce
  n'est pas reproduit : le banc a été relancé en entier, et quinze
  requêtes identiques sont passées seules. Cause inconnue, à surveiller.

**Écarts avec la feuille de route**

- La page de contrôle charge Leaflet et les tuiles depuis Internet (choix
  de l'utilisateur, D20) ; le reste du serveur fonctionne hors ligne.
- Sont venus en plus : `/info`, le format binaire des matrices, l'en-tête
  `Server-Timing`, l'outil de charge `routefr-load`, et la refonte du
  routeur en un index partagé et des routeurs légers.

### 2026-12-20 — Île-de-France (clôture de P2) et essai de PHAST

**Données.** Extrait Geofabrik `ile-de-france-latest.osm.pbf` du
20 décembre 2026, 342 Mo (téléchargement accordé par l'utilisateur).

**Fait**

- `routefr-core` : `phast::Phast`, les coûts d'une source vers tous les
  nœuds par PHAST. C'est la recherche montante des matrices, avec
  *stall-on-demand*, suivie d'un seul balayage de tous les nœuds par rang
  décroissant, sur les arêtes descendantes rangées à la suite (D19).
- `routefr-osm` :
  - `Router::reach_with(source, limite, ReachSearch::Dijkstra | Phast)` ;
    `reach` garde le Dijkstra borné ;
  - post-traitement de `reach` accéléré : au lieu de trier toutes les
    entrées dans les arêtes, l'entrée la plus précoce de chaque arête est
    gardée dans un tableau de la taille du graphe. À 60 min en
    Île-de-France, ce poste passe d'environ 90 à 40 ms, avec une sortie
    identique à l'octet ;
  - commande `isochrone --points` : mesure aussi PHAST, compare sa zone
    atteinte à celle du Dijkstra borné et chronomètre les deux recherches
    seules.
- `scripts/compare_osrm.sh` : avec `OSRM_VARIANTS="aligned"`, seules les
  variantes nommées sont préparées (toutes par défaut).

**Tests** (`scripts/check.sh` passe : 25 tests dans le cœur, 55 dans
`routefr-osm`, 2 sur Monaco)

- PHAST contre le Dijkstra de référence : 1 000 graphes aléatoires, trois
  recherches par graphe sur le même état, plus de 20 000 nœuds. Les coûts
  sont identiques sur tous les nœuds, et `within` donne exactement ceux
  qui sont dans la limite. Sans le balayage, ou avec un balayage par rang
  croissant, le test échoue.
- `reach_with(…, Phast)` est identique à `reach` sur les réseaux
  aléatoires du test des zones atteintes.
- **Données réelles** : PHAST et le Dijkstra borné donnent exactement la
  même zone atteinte pour 100 points × 3 limites en Île-de-France et
  200 × 3 dans les Alpes-Maritimes. En Île-de-France, les temps lus dans
  la zone sont comparés aux trajets A→B : **0 différence sur 29 700**.

**Import**

| | Alpes-Maritimes | Île-de-France |
|---|---|---|
| graphe : nœuds, arêtes | 71 806, 149 099 | 438 285, 947 784 |
| graphe des virages : états, virages | 149 118, 262 949 | 947 952, 1 705 689 |
| CH : arêtes (dont raccourcis) | 590 401 (328 279) | 4 187 574 (2 488 678) |
| import complet | 3,4 à 4,1 s | 48 s (lecture 3,0 s, construction et contraction 44,5 s) |
| mémoire maximale | 351 Mo | 1,31 Go |
| fichier | 37,2 Mo | 205 Mo |
| chargement, puis index et état des requêtes | 0,09 s, 0,32 s | 0,59 s, 1,36 s |

Six fois plus d'états, douze fois plus de temps d'import : la contraction
croît plus vite que le graphe (2,6 raccourcis par état contre 2,2). La
mémoire reste raisonnable pour une région ; la France (P6) demandera
l'import en flux prévu.

**Temps de requête (clôture de P2)** (`routefr-osm check`, paires de
points au hasard sur les routes : 2 000 en Île-de-France, graine 1 ;
10 000 sur le département, en P2)

| | Alpes-Maritimes | Île-de-France |
|---|---|---|
| différences avec le Dijkstra de référence | 0 sur 10 000 | 0 sur 2 000 |
| rattachement des deux points | 0,007 ms | 0,009 ms |
| CH, coût seul : moyenne, p99, max | 0,053, 0,098, 0,333 ms | 0,311, 0,510, 0,607 ms |
| CH, trajet complet : moyenne, p99 | 0,139, 0,308 ms | 0,233, 0,398 ms |
| Dijkstra de référence : moyenne, p99, max | 8,5, 15,2, 65,2 ms | 66,5, 134,7, 220,4 ms |

La CH donne un coût 200 fois plus vite que le Dijkstra de référence sur la
région. Le trajet complet est mesuré juste après le coût seul, sur la même
paire : les données sont alors en cache, d'où un temps plus court que le
coût seul en Île-de-France ; le chiffre utile est le coût seul, 0,3 ms.

**Comparaison avec OSRM `aligned`** (1 000 paires au hasard sur les
routes, graine 1 ; seule la variante `aligned` a été préparée :
`OSRM_VARIANTS=aligned`, 721 Mo de données, 2 min 42 s en tout)

| contre OSRM `aligned` | Alpes-Maritimes (P2) | Île-de-France |
|---|---|---|
| temps : médiane, médiane signée, p95, max | 0,12 %, +0,08 %, 0,45 %, 3,25 % | 0,15 %, +0,14 %, 0,39 %, 16,2 % |
| paires au-delà de 5 % en temps | 0 | 1 |
| part de notre itinéraire suivie par OSRM : moyenne | 99,6 % | 99,4 % |
| même itinéraire (≥ 99,9 %) | 885 | 864 |

- En distance : médiane 0,01 %, p95 0,04 %, 8 paires au-delà de 5 %.
- **La seule paire au-delà de 5 %** (54, −16 %, nous plus rapides) arrive
  sur le bout de la rue Claude-Lorrain, à 0,3 m d'un nœud de la rue
  Boileau : nous arrivons par ce nœud (D16), OSRM par la rue
  Claude-Lorrain, à sens unique, au prix d'un détour de 500 m. C'est le
  cas, déjà vu à Monaco, d'un point à moins de 1 m d'une intersection.

**Banc des matrices contre OSRM** (Île-de-France ; mêmes conditions qu'en
P3 ; entre parenthèses, les Alpes-Maritimes ; 2 min 32 s en tout)

| | 100 × 100 | 1 000 × 1 000 | 5 000 × 5 000 |
|---|---|---|---|
| routefr, 1 thread, binaire | 13 ms (3) | 114 ms (39) | 1,06 s (0,60) |
| routefr, 1 thread, JSON | 16 ms (4) | 150 ms (87) | 2,20 s (1,67) |
| routefr, 8 threads, binaire | 7 ms (3) | 32 ms (15) | 0,27 s (0,20) |
| routefr, 8 threads, JSON | 8 ms (3) | 78 ms (63) | 1,41 s (1,32) |
| dont la matrice seule, 1 thread / 8 threads | 12 / 6 ms | 103 / 23 ms | 0,97 / 0,19 s |
| OSRM `table`, JSON par HTTP | 64 ms (21) | 1,09 s (0,51) | 18,1 s (12,6) |

- Le graphe est six fois plus grand, la matrice seule deux à trois fois
  plus lente sur un thread ; OSRM ralentit dans les mêmes proportions.
  routefr reste 4 à 13 fois plus rapide à sortie comparable (JSON, un
  thread), et de 9 à 67 fois en binaire sur 8 threads, avec la même
  réserve qu'en P3 sur le passage par HTTP.
- Le processus complet ajoute 1,95 s de chargement (graphe 0,6 s, index de
  rattachement et état des requêtes 1,4 s), contre 0,4 s sur le
  département : un serveur le paie une fois.

**Valeurs contre OSRM `aligned`** (1 000 × 1 000 sans la diagonale ;
entre parenthèses, les Alpes-Maritimes)

| | médiane | médiane signée | p95 | p99 | max | > 5 % | > 15 % |
|---|---|---|---|---|---|---|---|
| temps | 0,15 % (0,12) | +0,14 % (+0,07) | 0,39 % (0,47) | 0,79 % (0,88) | 46,2 % (34,8) | 274 (263) | 29 (10) |
| distance | 0,01 % (0,01) | 0,00 % (0,00) | 0,05 % (0,10) | 2,01 % (1,60) | 76 % (164) | 5 313 (3 629) | 1 326 (909) |

- **Les 29 cellules au-delà de 15 % en temps sont expliquées** :
  - 22 touchent deux points, qui font à eux seuls 155 des 274 cellules
    au-delà de 5 % (79 chacun) :
    - le point 903 est exactement au croisement (0 m) de l'A1 et d'une
      bretelle de l'A104 qui passe au-dessus. Nous arrivons par le pont,
      OSRM par l'A1, les deux étant à la même distance : jusqu'à +46 %,
      nous plus lents ;
    - le point 105, boulevard Sérurier, est à 0 m d'une chaussée à sens
      unique et à 0,15 m d'un nœud de la voie voisine. Nous arrivons par
      ce nœud (D16), OSRM par la chaussée, qui l'oblige à aller faire
      demi-tour plus loin : jusqu'à −23 %, nous plus rapides ;
  - 5 vers trois points à moins de 0,5 m d'un carrefour (dont celui de la
    paire 54 ci-dessus) : même cas (D16) ; OSRM y arrive par un
    demi-tour ;
  - 2 (729 ↔ 686, +19,6 %, nous plus lents) : même itinéraire, à 1 m
    près, mais la rue de la Butte aux Loups (D 148) est en
    `maxspeed=FR:zone30`. Nous lisons 30 km/h (D12) ; OSRM ne comprend pas
    cette valeur et applique la vitesse par défaut d'une route secondaire.
- Rien de nouveau donc par rapport au département : les deux grandes
  causes sont des points qui touchent deux routes à quelques centimètres
  près, où chaque moteur en choisit une, et l'écart de lecture des zones
  30.
- Les 1 326 cellules au-delà de 15 % en distance sont, comme sur le
  département, des itinéraires différents de durée presque égale (écart
  de temps médian 0,24 % ; trajets de 41 min en médiane ; 8,1 km d'écart
  médian). Notre itinéraire est le plus long dans 1 134 cas sur 1 326
  (86 %, contre 73 % sur le département) : une préférence systématique,
  peut-être due aux zones 30 que nous lisons et qu'OSRM ignore, ce qui
  nous ferait contourner les centres-villes. Non vérifié.

**Isochrones en Île-de-France** (947 952 états ; 100 points au hasard sur
les routes ; grille de 100 m ; en ms, médiane / 90e centile / max)

| | 15 min | 30 min | 60 min |
|---|---|---|---|
| recherche, Dijkstra borné | 4,3 / 8,7 / 16,6 | 32,5 / 53,6 / 70,9 | 123 / 153 / 170 |
| recherche, PHAST | 9,4 / 11,5 / 15,7 | 21,1 / 28,3 / 32,8 | 55,3 / 65,5 / 73,9 |
| grille (échantillons et temps) | 19,0 / 34,5 / 60,0 | 130 / 188 / 241 | 474 / 581 / 621 |
| polygones | 0,7 / 1,2 / 1,7 | 5,0 / 7,9 / 11,0 | 38,8 / 65,2 / 73,9 |
| **total, avec le Dijkstra borné** | **24,1 / 43,8 / 77,7** | **168 / 246 / 318** | **635 / 799 / 864** |
| états atteints (médiane) | 25 432 | 179 323 | 685 994 |
| points des polygones (médiane) | 3 118 | 18 306 | 94 930 |

- À 60 min, la zone couvre 72 % des états de la région (83 % sur le
  département) : 0,6 s en médiane pour une isochrone, dont les trois
  quarts pour la grille. C'est elle qu'il faudra accélérer si l'API (P5)
  doit servir des isochrones longues en série (échantillonnage plus
  lâche loin du point, ou en parallèle).

**PHAST contre le Dijkstra borné** (recherche seule, depuis l'état du
tronçon de chaque point, à coût nul ; en ms, médiane / 90e centile / max)

| | 15 min | 30 min | 60 min |
|---|---|---|---|
| Alpes-Maritimes, Dijkstra borné | 0,4 / 2,1 / 3,5 | 2,8 / 8,1 / 11,0 | 11,2 / 12,3 / 14,0 |
| Alpes-Maritimes, PHAST | 0,9 / 0,9 / 1,0 | 0,9 / 0,9 / 1,1 | 0,9 / 0,9 / 1,0 |
| Île-de-France, Dijkstra borné | 2,4 / 5,4 / 10,8 | 20,5 / 36,5 / 43,9 | 82,0 / 101 / 124 |
| Île-de-France, PHAST | 6,6 / 7,2 / 8,1 | 6,4 / 6,7 / 7,8 | 6,4 / 6,6 / 7,6 |

- PHAST ne dépend ni du point ni de la limite : 6 à 7 ns par état, sur
  tout le graphe. Il gagne dès que la zone dépasse 5 à 7 % du graphe : de
  30 min en Île-de-France (3 fois plus rapide), 13 fois plus rapide à
  60 min ; il perd à 15 min.
- Recherche complète de `reach` (post-traitement compris), en médiane :
  Alpes-Maritimes 0,7 / 4,4 / 16,4 ms contre 1,2 / 2,6 / 6,1 avec PHAST ;
  Île-de-France 4,3 / 32,5 / 123 ms contre 9,4 / 21,1 / 55,3.
- Mise en forme pour PHAST, une fois par graphe : 5,7 ms (Alpes-Maritimes)
  et 63 à 69 ms (Île-de-France), environ 50 Mo de mémoire en Île-de-France.
- **Verdict** (D19) : gardé en option, le Dijkstra borné reste la méthode
  par défaut. À 60 min en Île-de-France, PHAST retire 67 ms d'une
  isochrone de 635 ms (10 %), la grille dominant. Son coût suit la taille
  de tout le graphe : il ne passera pas tel quel à la France.

### 2026-12-20 — P4 : isochrones

**Fait**

- `routefr-core` : `isochrone::BoundedSearch`, un Dijkstra arrêté à une
  limite de temps, qui garde ses tableaux d'une recherche à l'autre et ne
  remet à zéro que ce qu'il a touché.
- `routefr-osm` :
  - `Router::reach` : tout ce qui est atteint depuis un point rattaché dans
    une limite de temps, sur le graphe des virages (D18) ; pour chaque
    arête atteinte, la partie atteinte et le temps à son début.
    `Router::time_at` en tire le temps vers n'importe quel point de route ;
  - `contour.rs` : polygones (avec trous) autour des sommets d'une grille
    dont la valeur est sous un seuil (*marching squares*) ;
  - `isochrone.rs` : les routes atteintes sont échantillonnées sur une
    carte plane autour du point (`LocalPlane`), leurs temps reportés sur une
    grille (100 m par défaut), puis les contours tracés pour chaque limite ;
  - commande `isochrone` : GeoJSON (une `MultiPolygon` par limite, anneaux
    dans le sens de la RFC 7946) ; `--html` dessine les zones et les routes
    atteintes, colorées par temps, dans une page autonome (canvas, sans
    tuiles ni script extérieur) ; `--points` mesure chaque étape depuis
    chaque point d'un fichier, et `--check` compare les temps aux trajets
    A→B.

**Tests** (`scripts/check.sh` passe : 24 tests dans le cœur, 55 dans
`routefr-osm`, 2 sur Monaco)

- Dijkstra borné contre le Dijkstra de référence : 2 000 graphes
  aléatoires, trois recherches par graphe sur le même état (pour vérifier
  sa remise à zéro), plus de 20 000 nœuds atteints ; chaque nœud a son coût
  de référence s'il est dans la limite, aucun sinon.
- `time_at` contre `route_between` sur 150 réseaux aléatoires (sources le
  long des tronçons et sur des nœuds, cibles partout le long des routes) :
  plus de 10 000 temps dans la limite et 10 000 au-delà, identiques ou
  absents ensemble.
- Cas construit à la main : un point sur une boucle à sens unique qu'une
  interdiction de tourner empêche d'emprunter depuis ailleurs atteint la
  partie de sa rue derrière lui en faisant le tour.
- Contours : 3 000 grilles aléatoires (valeurs infinies comprises) ; chaque
  sommet est du bon côté, les trous sont dans leur polygone.
- Polygones sur 60 réseaux aléatoires, cellules de 10 à 60 m : tout point
  de route atteint dans la limite est dedans (et les quatre coins de sa
  cellule ont un temps dans la limite, ce qui le garantit), tout point
  dedans est à moins de 2 + √2 cellules d'une route atteinte.
- Mutations vérifiées : sans le filtre des états d'arrivée, sans le temps
  des virages, sans l'exception de la boucle, avec un rayon trop petit,
  des échantillons trop espacés ou arrêtés trop tôt, un test échoue.
- **Données réelles** : 200 points au hasard dans les Alpes-Maritimes, pour
  15, 30 et 60 min, temps vers chacun des 199 autres points lu dans la zone
  atteinte et comparé au trajet A→B : **0 différence sur 119 400**.

**Temps de calcul** (Alpes-Maritimes : 149 118 états ; 200 points au
hasard sur les routes ; une recherche par point et par limite ; grille de
100 m ; en ms, médiane / 90e centile / max)

| | 15 min | 30 min | 60 min |
|---|---|---|---|
| Dijkstra borné | 0,8 / 3,9 / 6,0 | 5,4 / 15,0 / 19,2 | 22,1 / 24,1 / 25,2 |
| grille (échantillons et temps) | 4,4 / 15,8 / 23,3 | 27,8 / 59,5 / 79,3 | 105 / 118 / 129 |
| polygones | 0,2 / 0,4 / 0,6 | 1,0 / 1,7 / 2,7 | 5,0 / 6,8 / 8,1 |
| **total** | **5,4 / 20,2 / 29,8** | **34,0 / 76,0 / 101** | **133 / 148 / 160** |
| états atteints (médiane) | 5 106 | 31 835 | 124 195 |
| points des polygones (médiane) | 1 084 | 4 280 | 16 522 |

- À 60 min, la recherche couvre 83 % du graphe du département : les
  chiffres plafonnent avec l'extrait. Sur une région, le Dijkstra à 60 min
  traitera bien plus d'états ; il restera linéaire en leur nombre (≈ 0,2 µs
  par état ici). PHAST ne servirait que si ce temps devenait gênant.
- La grille coûte plus que la recherche : l'échantillonnage tous les 50 m
  (un million d'échantillons à 60 min depuis Nice, 80 ms) et le report sur
  les sommets voisins (40 ms). Calculer chaque échantillon une seule fois a
  déjà ramené ce poste de 200 à 120 ms, avec une sortie identique à l'octet.
- Les trois limites tirées d'une seule recherche à 60 min (cas de la
  commande pour un point) coûtent la recherche et la grille une fois :
  150 ms depuis le centre de Nice.
- Mémoire maximale de la commande pour un point à 60 min : 236 Mo, contre
  191 Mo pour un simple trajet (le graphe chargé et son index).

**Contrôle visuel** (`data/compare/alpes_maritimes-latest/isochrone/`,
pages `nice-15.html`, `nice-15-30-60.html`). Depuis le centre de Nice, les
zones ont la forme attendue, et les temps des trajets vers quelques lieux
les recoupent : l'aéroport (14 min) est dans la zone de 15 min,
Villefranche (16 min) dans celle de 30 min, Menton (33 min), Cannes
(34 min) et Grasse (43 min) dans celle de 60 min ; Saint-Martin-Vésubie
(75 min) est dehors, la zone de 60 min ne remontant que le bas des vallées.
Les polygones couvrent les routes atteintes et laissent dehors les routes
non atteintes et la mer ; entre les routes de montagne, ils forment des
couloirs le long des routes (D18). Les pages tiennent en 0,6 Mo (15 min) et 3,8 Mo (60 min) : lignes
simplifiées à un dixième de cellule et coordonnées en écarts.

**Écarts avec la feuille de route**

- Dijkstra sur le graphe des virages plutôt que sur le graphe d'origine :
  les temps sont ainsi ceux des trajets A→B (virages et interdictions
  compris).
- Polygones par grille et contours plutôt que par enveloppe concave (D18).
- Pas de comparaison avec OSRM, qui ne calcule pas d'isochrones (ses
  services : route, table, nearest, match, trip, tile). La référence est
  celle de nos trajets A→B, eux-mêmes comparés à OSRM en P1 et P2.

### 2026-12-20 — P3 : matrices many-to-many

**Fait**

- `routefr-core` : `matrix::many_to_many`, l'algorithme à seaux sur la CH
  (D17) : recherches montantes avec *stall-on-demand*, sources et cibles
  réparties sur plusieurs threads de la bibliothèque standard ;
  `CostMatrix` (coûts compactés en `u64`, lus en temps et distance `u32`).
- `routefr-osm` :
  - `Router::matrix` : chaque point entre avec ses états et ses coûts comme
    dans une requête A→B ; les paires qui partagent une arête, ou un même
    point, sont recalculées une par une (D17). `Router::search` est découpé
    en départs et arrivées pour servir aux deux ;
  - fichier binaire de matrice (D6 : en-tête de 20 octets, temps puis
    distances en `u32`) : `write_matrix`, `read_matrix` ;
  - commandes `points` (points au hasard sur les routes, en CSV) et
    `matrix` (CSV de points → JSON, ou binaire avec `--out x.bin` ;
    `--threads` ; `--check` compare chaque cellule au trajet calculé seul).
- `scripts/bench_table.sh` : banc d'essai contre la `table` d'OSRM
  (variante `aligned`, `--max-table-size 10000`), de bout en bout, avec la
  comparaison des valeurs ; résultats dans `data/compare/<extrait>/table/`.

**Tests** (`scripts/check.sh` passe : 23 tests dans le cœur, 49 dans
`routefr-osm`, 2 sur Monaco)

- Matrices contre le Dijkstra de référence sur 1 000 graphes aléatoires
  (jusqu'à 39 × 39 ; chaque source et chaque cible a de 1 à 3 nœuds avec un
  coût initial ; de 1 à 4 threads) : plus de 300 000 cellules. Une règle de
  *stall* fausse fait bien échouer le test (vérifié en la cassant).
- `Router::matrix` contre `route_between` sur 150 réseaux aléatoires
  (points le long des tronçons, sur des nœuds, plusieurs sur un même
  tronçon, répétés) : plus de 5 000 cellules, dont plus de 500 sur un même
  tronçon. Sans le recalcul des paires particulières, le test échoue.
- Fichier binaire : aller-retour, fichiers tronqués, trop longs ou d'une
  autre version refusés.
- **Données réelles** : 1 000 × 1 000 points au hasard dans les
  Alpes-Maritimes, chaque cellule comparée au trajet calculé seul :
  **0 différence sur 1 000 000** (86 s pour les trajets un par un, 32 ms
  pour la matrice) ; Monaco, 300 × 300 : 0 différence sur 90 000.

**Banc d'essai contre OSRM** (Alpes-Maritimes, n points au hasard sur les
routes, sources = cibles ; meilleur de 3 essais). « Service » : rattachement,
matrice et écriture du résultat, ce que dépensera un serveur dont le graphe
est chargé ; le processus complet ajoute 0,4 s de chargement (graphe et
index). OSRM : requête HTTP jusqu'à réception de tout le JSON, `osrm-routed`
en CH dans Docker (image arm64 native, 8 cœurs).

| | 100 × 100 | 1 000 × 1 000 | 5 000 × 5 000 |
|---|---|---|---|
| routefr, 1 thread, binaire | 3 ms | 39 ms | 0,60 s |
| routefr, 1 thread, JSON | 4 ms | 87 ms | 1,67 s |
| routefr, 8 threads, binaire | 3 ms | 15 ms | 0,20 s |
| routefr, 8 threads, JSON | 3 ms | 63 ms | 1,32 s |
| dont la matrice seule, 1 thread / 8 threads | 2 ms / 2 ms | 32 ms / 9 ms | 0,51 s / 0,12 s |
| OSRM `table`, JSON par HTTP | 21 ms | 509 ms | 12,6 s |
| taille : binaire / JSON routefr / JSON OSRM | 0,1 / 0,2 / 0,2 Mo | 8 / 14 / 15 Mo | 200 / 350 / 366 Mo |

- À sortie comparable (JSON, un thread), routefr est 5 à 8 fois plus
  rapide qu'OSRM ; en binaire sur 8 threads, de 7 fois (100 × 100) à 63
  fois (5 000 × 5 000). Réserve : le
  temps d'OSRM inclut le passage par HTTP et par le réseau de Docker sur
  macOS, que notre mesure n'a pas encore (l'API HTTP vient en P5) ; il ne
  sépare pas non plus le calcul de la production du JSON.
- Mémoire maximale de la commande : 205 Mo pour 1 000 × 1 000, 407 Mo pour
  5 000 × 5 000 (dont 200 Mo de matrice).
- Corrigé grâce au banc : le retrait du décalage de chaque colonne prenait
  121 ms sur un seul thread pour 5 000 × 5 000, plus que la matrice sur 8
  threads ; il est fait maintenant dans le cœur, en une passe directe sur
  les coûts compactés (5 000 × 5 000 sur 8 threads : de 0,22 à 0,12 s).

**Valeurs contre OSRM `aligned`** (1 000 × 1 000 sans la diagonale, soit
999 000 cellules ; écart = (routefr − OSRM) / OSRM)

| | médiane | médiane signée | p95 | p99 | max | > 5 % | > 15 % |
|---|---|---|---|---|---|---|---|
| temps | 0,12 % | +0,07 % | 0,47 % | 0,88 % | 34,8 % | 263 | 10 |
| distance | 0,01 % | 0,00 % | 0,10 % | 1,60 % | 164 % | 3 629 | 909 |

- Mêmes ordres de grandeur que les 1 000 paires de P2 (temps : médiane
  0,12 %, max 3,25 %) ; sur un million de cellules, la queue est plus
  longue. **Les 10 cellules au-delà de 15 % en temps sont expliquées** :
  - 3 (262 ↔ 790, 720 → 790 ; +16 à +33 %, nous plus lents) : OSRM fait
    passer la voiture par un sentier de randonnée (way 467306872 :
    `highway=path`, `access=yes`, `sac_scale=mountain_hiking`), au bout
    d'une voie de service. Nous exigeons une autorisation explicite pour
    les voitures sur un type de route inconnu (D12) ;
  - 7 (de −15 à −35 %, nous plus rapides, trajets de 19 à 108 s) : OSRM
    compte un demi-tour ou un virage serré dans une épingle (étapes
    « continue uturn » ou « sharp left ») là où nous comptons un virage
    plus doux ; c'est la mesure des angles sur routes courbes déjà notée à
    Monaco.
- Les 909 cellules au-delà de 15 % en distance sont des itinéraires
  différents de durée presque égale : sur ces cellules, l'écart de temps
  médian est de 0,36 % ; ce sont surtout de longs trajets (32 min en
  médiane) où l'un des moteurs prend une route plus longue mais à peine
  plus rapide (5,4 km d'écart médian ; la nôtre est la plus longue dans
  663 cas sur 909). Rien d'anormal pour une recherche qui minimise le
  temps, mais à garder en tête pour les tournées qui optimisent la
  distance.

### 2026-12-20 — P2 : rattachement au réseau et routage rapide (CH)

**Fait**

- `routefr-core` : contraction hierarchy maison (D4), sans dépendance
  (D11) : contraction dans l'ordre d'une priorité recalculée à la demande,
  recherche de témoins bornée, poids comparés par temps puis distance ;
  requête bidirectionnelle multi-sources et multi-cibles, avec un coût
  initial par source et un coût final par cible, qui rend le coût seul ou le
  chemin déroulé sur le graphe d'origine.
- `routefr-osm` :
  - coûts le long des tronçons : à chaque point de géométrie, le temps
    cumulé dans chaque sens, la pénalité payée en le franchissant et la
    distance ; une arête se coupe en un point quelconque en deux parties
    dont les coûts s'additionnent exactement (D16) ;
  - index spatial des segments (`rstar`, Mercator sphérique, D16) ; un
    point à moins de 1 m d'une intersection est placé sur elle ;
  - `Router` : rattachement du départ et de l'arrivée (selon le rôle des
    états, D15), recherche sur la CH, départ et arrivée sur la même arête
    (arrivée devant ou derrière le départ), géométrie du trajet d'un point à
    l'autre ;
  - fichier `.graph` version 3 : coûts le long des tronçons et CH (D14) ;
  - `route` passe par le `Router` ; `pairs` tire ses points au hasard le
    long des routes (uniformément), et non plus parmi les nœuds ; nouvelle
    commande `check` : CH contre Dijkstra de référence sur des paires
    aléatoires, avec les temps de chaque étape.
- Corrigé : l'angle d'une route était mesuré vers un point arrondi au
  1e-7 degré, soit jusqu'à 0,3° d'erreur à 2 m (sur un giratoire) et 27 ms
  sur un virage. Trouvé par le test des points rattachés.

**Tests** (`scripts/check.sh` passe : 19 tests dans le cœur, 46 dans
`routefr-osm`, 2 sur Monaco)

- CH contre Dijkstra de référence sur 1 000 graphes aléatoires : toutes les
  paires de nœuds, plus 20 recherches multi-sources et multi-cibles par
  graphe ; chaque chemin déroulé est vérifié arête par arête.
- CH du graphe des virages contre Dijkstra sur 150 réseaux routiers
  aléatoires (sens uniques, giratoires, barrières, restrictions).
- Coûts le long des tronçons : sur 4 000 réseaux aléatoires, les cumuls à
  chaque point (temps, distance, pénalités) sont ceux des segments.
- Trajets entre points rattachés : sur 200 réseaux aléatoires, les deux
  points sont aussi insérés comme nœuds dans le réseau, que l'on reconstruit,
  et le trajet est comparé au Dijkstra sur ce réseau. 2 720 trajets, dont
  1 736 sur un même tronçon et 308 avec l'arrivée derrière le départ :
  écart d'arrondi au plus 12 ms ; 10 trajets plus chers, tous dans des
  réseaux où le filtre de composante a retiré des états (D15).
- Points sur une intersection : sur 150 réseaux, plus de 2 000 trajets
  identiques au Dijkstra qui part de toutes les arêtes du nœud.

**CH contre Dijkstra de référence, données réelles** (10 000 paires de points
aléatoires sur les routes, `routefr-osm check`)

| | Monaco | Alpes-Maritimes |
|---|---|---|
| différences de coût ou de trajet | 0 | 0 |
| rattachement des deux points | 0,002 ms | 0,007 ms |
| CH, coût seul : moyenne, p99, max | 0,002 ms, 0,005, 0,044 | 0,053 ms, 0,098, 0,333 |
| CH, trajet complet : moyenne, p99 | 0,009 ms, 0,019 | 0,139 ms, 0,308 |
| Dijkstra de référence : moyenne, p99, max | 0,048 ms, 0,092, 0,193 | 8,5 ms, 15,2, 65,2 |

Sur le département, la CH donne un coût 160 fois plus vite que le Dijkstra
de référence, et un trajet complet (déroulé et géométrie compris) 60 fois
plus vite. Au chargement, le fichier se lit en 0,09 s ; l'index et l'état
des requêtes se construisent en 0,32 s.

**Imports**

| | Monaco | Alpes-Maritimes |
|---|---|---|
| CH : arêtes (dont raccourcis) | 4 526 (2 287) | 590 401 (328 279) |
| import complet | 0,09 s | 3,4 à 4,1 s, dont 2,6 s de contraction (0,82 s avant) |
| mémoire maximale | 15 Mo | 351 Mo (197 Mo avant) |
| fichier | 0,3 Mo | 37,2 Mo (12,0 Mo avant) |

La mémoire de l'import a presque doublé : à surveiller pour P6.

**Comparaison avec OSRM** (1 000 paires par extrait, graine 1 ; les points
sont maintenant tirés le long des routes, les paires ne sont donc pas celles
de l'entrée précédente)

| contre OSRM… | Monaco : médiane, médiane signée, p95, > 15 % | Alpes-Maritimes : médiane, médiane signée, p95, max |
|---|---|---|
| `default` | 0,79 %, −0,41 %, 6,7 %, 17 | 0,13 %, +0,04 %, 1,0 %, 69 % |
| `duration-weight` | 0,77 %, −0,40 %, 6,7 %, 17 | 0,12 %, +0,06 %, 0,5 %, 69 % |
| `aligned` | **0,66 %**, −0,21 %, 5,5 %, 16 | **0,12 %**, +0,08 %, 0,45 %, **3,25 %** |
| `duration-only` (sans virages) | 7,43 %, +7,37 %, 25,7 %, 144 | 1,44 %, +1,44 %, 4,2 %, 17 % |

| part de notre itinéraire suivie par OSRM `aligned` | Monaco | Alpes-Maritimes |
|---|---|---|
| moyenne | 96,8 % | 99,6 % |
| même itinéraire (≥ 99,9 %) | 682 | 885 |

- Sur le département, aucune paire ne dépasse 5 % contre `aligned`. La
  seule paire au-delà de 15 % contre OSRM standard (69 %) relève des règles
  d'accès (D12) et disparaît avec `aligned`.
- **Les 16 écarts de plus de 15 % contre `aligned` à Monaco sont
  expliqués** (contre OSRM standard, s'y ajoute une paire due au poids de
  « routabilité ») :
  - **5 points à moins de 1 m d'une intersection** (288, 406, 797, 875,
    890 : de −21 à −49 %) : nous partons, ou arrivons, par toutes les
    arêtes du nœud ; OSRM, par un seul des segments qui le touchent, le
    premier que donne son index parmi ceux qui sont à la même distance.
    Lancé à 3 m de chaque bout, sur les premières et dernières arêtes de
    notre trajet, OSRM retrouve nos temps à environ 5 % près. Sans cette règle,
    l'inverse arrivait : paire 779, +132 %, arrivée à 3 cm d'un giratoire
    par le seul sens unique qui y entre (178 s contre 77 s chez OSRM, 78 s
    maintenant) ;
  - **1 point au croisement de deux routes superposées** (864, +26 %) : le
    départ est là où le tunnel Pasteur croise l'avenue Pasteur ; en 2D les
    deux routes passent au même endroit, et chaque moteur prend l'une
    d'elles. Partant de la nôtre, OSRM compte 228,5 s (nous : 225,0 s) ;
  - **10 angles de virage mesurés autrement**. Nous prenons la direction
    d'une route 10 m après le nœud (2 m sur un giratoire) ; OSRM la corrige
    par des heuristiques sur les routes courbes. Dans les épingles des
    tunnels (Rocher, Fontvieille), OSRM voit un demi-tour (20 s de plus) là
    où nous voyons un virage serré : 183, 324, 361, 591, 639 (de −16 à
    −36 %, même itinéraire, étape « continue uturn » chez OSRM), et 87
    (−15 %), où OSRM évite pour cette raison notre itinéraire : forcé à le
    suivre par des points de passage, il compte 117,6 s (nous : 97,9 s).
    61, 640, 900 (de −19 à −42 %, même itinéraire) : OSRM compte de 4 à
    16 s de virage de plus que nous ; pour 640, deux virages à gauche qu'il
    mesure à 90° et 104°, et que nous trouvons plus doux (0,5 s chacun). À
    l'inverse, 849 (+24 %, même itinéraire) : à une jonction dont la route
    de sortie s'incurve juste après le nœud, nous mesurons un virage de 78°
    à gauche (7,2 s), qu'OSRM ne compte presque pas.
- Les écarts de rattachement relevés en P1 (arrivée sur un nœud portail,
  nœud pivot d'une restriction) n'apparaissent plus : les points tirés le
  long des routes tombent rarement sur un nœud, et un point rattaché à un
  segment ne paie un portail que s'il le franchit.

### 2026-12-20 — Coûts et restrictions de virage (graphe par arêtes)

À la demande de l'utilisateur, avant P2 : les virages sont modélisés (D5).

**Fait**

- `routefr-osm` :
  - lecture des relations de restriction (`no_*`, `only_*`, par un nœud ou
    par des voies, clés `restriction:motorcar` etc., `except`) ;
  - graphe des virages construit sur le graphe compacté : coûts de virage
    d'OSRM v26, demi-tours seulement aux culs-de-sac, restrictions par voies
    via des copies d'états (automate d'Aho–Corasick) ;
  - composante : cœur fortement connexe plus états de départ seul et
    d'arrivée seule, avec leur rôle (D15) ;
  - fichier `.graph` version 2 (graphe des virages et rôles, D14) ;
  - `route` et `pairs` routent sur le graphe des virages ; `pairs
    --geometry` ajoute la forme du trajet (polyline6).
- `routefr-core` : Dijkstra de référence multi-sources et multi-cibles, avec
  un coût initial par source et un coût final par cible ; `Graph::edge_tail`.
- Comparaison avec OSRM : nouvelle variante `aligned` (durée pure, nos
  règles d'accès, modèle de virage d'OSRM), qui est la comparaison à
  l'identique ; `no-restrictions` retirée. Nouvelle mesure : part de notre
  itinéraire qu'OSRM emprunte aussi (mêmes segments, même sens).

**Tests** (`scripts/check.sh` passe : 15 tests dans le cœur, 40 dans
`routefr-osm`, 2 sur Monaco)

- Dijkstra multi-sources et multi-cibles contre Floyd–Warshall sur 500
  graphes aléatoires.
- Coûts de virage contre les valeurs de la formule d'OSRM ; angles ;
  chemins de restriction ; l'automate interdit exactement les parcours
  voulus.
- Sur 3 000 réseaux aléatoires (sens uniques, giratoires, barrières,
  pénalités, jusqu'à 3 restrictions par réseau), le graphe compacté donne
  exactement les coûts du graphe des virages non compacté ; après le filtre
  de composante, tout état de départ atteint tout état d'arrivée.
- Cas écrits : coûts aux intersections, demi-tours, restrictions par nœud et
  par voie, départ sur une rue qu'on ne peut prendre qu'en démarrant dessus.
- Monaco : coûts jamais inférieurs à la référence non compactée et égaux
  pour plus de 99 % des paires (le filtre de composante peut allonger
  quelques trajets).

**Imports**

| | Monaco | Alpes-Maritimes |
|---|---|---|
| graphe par nœuds | 801 nœuds, 1 475 arêtes | 71 806 nœuds, 149 099 arêtes |
| restrictions appliquées / lues | 41 / 42 | 837 / 852 (OSRM en garde 851) |
| graphe des virages | 1 475 états, 2 249 virages | 149 118 états (dont 19 copies), 262 949 virages |
| cœur, départ seul, arrivée seule | 99,1 %, 9, 4 | 99,8 %, 234, 8 |
| import, mémoire, fichier | 0,08 s, 15 Mo, 0,1 Mo | 0,82 s (lecture 0,49 s, construction 0,26 s), 197 Mo, 12,0 Mo |
| Dijkstra de référence par requête | 0,1 ms | 7,8 ms (3,0 ms sur le graphe par nœuds) |

Les nœuds du graphe par nœuds sont un peu plus nombreux qu'en P1 (71 806
contre 71 547, 801 contre 769 à Monaco) : les nœuds où s'appuie une
restriction ne sont plus compactés, et le graphe n'est plus recompacté après
le filtre de composante, pour que chaque intersection garde son nombre de
routes d'origine dans le coût des virages.

**Comparaison avec OSRM** (1 000 paires par extrait, graine 1 ; écart de
temps = (routefr − OSRM) / OSRM)

| contre OSRM… | Monaco : médiane, médiane signée, p95, > 15 % | Alpes-Maritimes : médiane, médiane signée, p95, max |
|---|---|---|
| `default` | 0,78 %, −0,30 %, 7,3 %, 10 | 0,15 %, +0,06 %, 1,4 %, 14 % |
| `duration-weight` | 0,75 %, −0,28 %, 7,1 %, 10 | 0,14 %, +0,08 %, 0,7 %, 13 % |
| `aligned` | **0,65 %**, −0,11 %, 5,8 %, 6 | **0,15 %**, +0,10 %, 0,5 %, **3,7 %** |
| `duration-only` (sans virages) | 7,31 %, +7,31 %, 20,7 %, 138 | 1,75 %, +1,75 %, 5,1 %, 26 % |

| part de notre itinéraire suivie par OSRM `aligned` | Monaco | Alpes-Maritimes |
|---|---|---|
| moyenne | 96,9 % | 99,4 % |
| même itinéraire (≥ 99,9 %) | 874 | 908 |

- Le graphe par nœuds faisait 8,2 % d'écart médian à Monaco et 1,8 % sur
  le département contre OSRM standard ; c'est maintenant 0,78 % et 0,15 %.
  La réserve de P1 sur Monaco est levée.
- Sur le département, aucune paire ne dépasse 5 % contre `aligned`, ni
  15 % contre OSRM standard. Les deux plus grands écarts : paire 515
  (+3,5 %, même itinéraire) finit sur un portail, dont nous comptons les
  60 s (D12) ; paire 589 (−3,7 %) prend un autre itinéraire presque aussi
  rapide.
- **Les 6 écarts de plus de 15 % contre `aligned` à Monaco sont
  expliqués**, tous par le rattachement au nœud le plus proche :
  - 546, 764, 782 (+26 à +36 %, même itinéraire) : arrivée sur un nœud
    portail, nous payons les 60 s (déjà vu en P1) ;
  - 760 (−39 %) : l'arrivée est le nœud pivot d'une interdiction de tourner
    (relation 14364726, entrée du parking des Agaves) ; OSRM la rattache au
    segment situé après le virage interdit et fait 650 m de détour ;
  - 692 (−15 %) : au départ, OSRM se rattache à un segment orienté dans le
    mauvais sens et fait demi-tour (27 s) ; nous partons de toutes les
    arêtes du nœud ;
  - 659 (−15 %, 1,8 s sur 12 s) : entrée de giratoire qu'OSRM mesure plus
    serrée que nous.
- Corrigé grâce à cette comparaison :
  - **angles dans les giratoires** : mesurés à 10 m, ils faisaient payer
    jusqu'à 5 s à chaque entrée d'un petit giratoire, contre 0,1 s chez
    OSRM. À 2 m sur l'anneau (D5), l'écart médian à Monaco est passé de
    1,48 % à 0,65 % et le biais sur le département de +0,20 % à +0,10 % ;
  - **départs impossibles** : le filtre de composante retirait les rues
    qu'on ne peut prendre qu'en démarrant dessus (paire 567 : +129 %, demi-
    tour interdit au bout d'une rue à double sens). Elles restent, comme
    états de départ seul ;
  - **nœuds de restriction compactés** : un nœud pivot de degré 2 pouvait
    disparaître à la compaction, et la restriction avec lui. Trouvé par le
    test sur réseaux aléatoires.
- Ce qui reste entre OSRM et nous, en dehors du rattachement : OSRM corrige
  par des heuristiques la direction des routes courbes (bretelles en
  boucle : jusqu'à 17 s de plus que nous sur une paire d'un tirage
  précédent), et la variante `duration-weight` d'OSRM ouvre les voies privées
  que nous fermons (D12).

### 2026-12-20 — P1 : import OSM, profil voiture, comparaison avec OSRM

**Fait**

- Crate `routefr-osm` :
  - profil voiture calqué sur OSRM avec quelques écarts voulus (D12) ;
  - lecture `.osm.pbf` en deux passes avec `osmpbf` (D13) ;
  - graphe compacté : seuls les intersections et les culs-de-sac restent des
    nœuds, la géométrie intermédiaire est gardée par tronçon ;
  - plus grande composante fortement connexe (D15) ;
  - fichier `.graph` binaire avec somme de contrôle (D14) ;
  - distances sur l'ellipsoïde WGS84, comme OSRM (D12) ;
  - binaire `routefr-osm` : `import`, `info`, `route` (nœud le plus proche
    puis Dijkstra de référence, sortie GeoJSON possible), `pairs` (paires
    aléatoires pour les comparaisons).
- `routefr-core` : composantes fortement connexes (Tarjan itératif),
  construction et lecture du CSR (`Graph::from_csr`, accesseurs).
- `scripts/compare_osrm.sh` (+ `compare_osrm.py`, `scripts/osrm/*.lua`) :
  prépare OSRM dans Docker avec quatre profils et compare les mêmes paires.
  Les variantes servent à attribuer chaque écart :
  - `default` : profil voiture d'OSRM tel quel ;
  - `duration-weight` : plus rapide en durée au lieu de la pondération
    « routability » ;
  - `no-restrictions` : restrictions de virage ignorées ;
  - `duration-only` : sans coûts ni restrictions de virage, accès comme chez
    nous, c'est-à-dire notre modèle.

**Tests** (`scripts/check.sh` passe : 14 tests dans le cœur, 32 dans
`routefr-osm`)

- Profil : vitesses par type, `maxspeed` et ses variantes, surfaces, sens
  uniques (explicites et implicites), accès par direction et par
  hiérarchie, gabarits, barrières, pénalités de nœud.
- Compaction : sur 2 000 réseaux aléatoires (sens uniques, nœuds manquants,
  barrières, pénalités), les coûts entre nœuds gardés sont identiques au
  Dijkstra de référence sur le graphe non compacté, le graphe est fortement
  connexe et couvre exactement la plus grande composante.
- Données réelles : sur Monaco, les 769 × 769 coûts du graphe compacté sont
  identiques à ceux du graphe non compacté (6 893 nœuds). Import
  déterministe, aller-retour du fichier.
- SCC contre la fermeture transitive sur 500 graphes aléatoires.

**Import de Monaco** (`monaco-latest.osm.pbf`, 709 Ko)

| | |
|---|---|
| voies retenues par le profil | 1 145 |
| nœuds OSM sur ces voies | 6 893 (dont 11 barrières bloquantes) |
| nœuds avant filtrage par composante | 901 (65 composantes) |
| part gardée (plus grande composante) | 88,5 % des nœuds routiers |
| graphe final | 769 nœuds, 1 434 arêtes, 5 320 points de géométrie |
| temps, mémoire | 0,18 s, 14 Mo de RSS max, fichier de 0,1 Mo |

Ce qui part avec le filtrage : des bouts de sens unique qui sortent de
l'extrait, et des zones isolées derrière une barrière ou une voie privée. La
deuxième composante (167 nœuds, vers 43,7347 N, 7,4126 E) est isolée aussi
pour OSRM, qui rattache ce point à 99 m de là, sur sa grande composante.

**Comparaison avec OSRM** (1 000 paires de nœuds tirées au hasard, graine 1 ;
écart = (routefr − OSRM) / OSRM)

| contre OSRM… | temps : médiane des écarts absolus | médiane signée | p95 | > 15 % | distance : médiane |
|---|---|---|---|---|---|
| `default` | **8,17 %** | −8,10 % | 20,4 % | 171 | 0,09 % |
| `duration-weight` | 8,15 % | −8,03 % | 20,5 % | 167 | 0,09 % |
| `no-restrictions` | 8,05 % | −7,97 % | 19,6 % | 156 | 0,08 % |
| `duration-only` | **0,19 %** | −0,10 % | 0,8 % | 4 | 0,05 % |

- **Critère P1 (écart médian < 5 %) non atteint contre le profil OSRM
  standard** : nos temps sont 8,1 % plus courts en médiane. L'écart vient
  entièrement des coûts de virage d'OSRM, que notre graphe par nœuds ne
  modélise pas : contre OSRM sans ces coûts, l'écart médian tombe à 0,19 %
  (p95 0,8 %). Les données et le profil sont donc validés ; le modèle de
  virage est la question de D5.
- Monaco est le pire cas pour les virages (trajets de 1 à 4 km, très
  urbains). Entre OSRM `default` et `duration-only`, l'écart médian est de
  8,7 %.
- **Les 171 écarts de plus de 15 % contre `default` sont expliqués**, par
  la variante qui les fait disparaître :
  - 148 : coûts de virage (écart ≤ 15 % contre `duration-only`) ;
  - 15 : restrictions de virage (≤ 15 % contre `no-restrictions`) ;
  - 7 : pondération « routability » d'OSRM, qui préfère des routes plus
    lentes mais plus « praticables » (≤ 15 % contre `duration-weight`) ;
  - 1 (paire 450, +27 %) : itinéraire qui finit exactement sur une barrière
    levante (nœud OSM 1702432056). Nous comptons les 60 s en entrant dans le
    nœud, OSRM seulement à la traversée. Les 3 autres paires à plus de 15 %
    contre `duration-only` (129, 218, 776) ont la même cause, avec une
    distance identique à 5 m près. C'est un artefact du rattachement au nœud
    le plus proche (D12) qui disparaîtra avec le rattachement aux segments
    en P2.
- Corrigé en cours de route : les pénalités de nœud étaient aussi comptées
  aux culs-de-sac (portail fermant une route, portail devant une zone
  retirée par le filtrage). Elles n'y sont plus comptées (4 nœuds à
  Monaco), ce qui a résolu 3 des 7 écarts restants contre `duration-only`.

**Département : Alpes-Maritimes** (`alpes_maritimes-latest.osm.pbf` d'OSM
France, 69 Mo)

| | |
|---|---|
| voies retenues par le profil | 65 682 |
| nœuds OSM sur ces voies | 583 592 (dont 938 barrières bloquantes) |
| nœuds avant filtrage par composante | 75 550 (1 669 composantes) |
| part gardée (plus grande composante) | 96,2 % des nœuds routiers |
| graphe final | 71 547 nœuds, 148 744 arêtes, 488 612 points de géométrie |
| pénalités de nœud retirées (culs-de-sac) | 661 |
| temps, mémoire | 0,78 s (lecture 0,54 s, construction 0,16 s), 192 Mo de RSS max, fichier de 7,5 Mo |

Trajet médian des 1 000 paires : 31 km, 35 min (Monaco : 2 km, 3 min).

| contre OSRM… | temps : médiane des écarts absolus | médiane signée | p95 | max | > 15 % | distance : médiane |
|---|---|---|---|---|---|---|
| `default` | **1,82 %** | −1,81 % | 5,3 % | 33,3 % | 2 | 0,02 % |
| `duration-weight` | 1,74 % | −1,71 % | 4,7 % | 33,3 % | 2 | 0,02 % |
| `no-restrictions` | 1,76 % | −1,74 % | 5,1 % | 16,1 % | 1 | 0,02 % |
| `duration-only` | **0,04 %** | −0,01 % | 0,1 % | **0,3 %** | 0 | 0,01 % |

- **Critère P1 atteint** : écart médian de 1,82 % contre OSRM standard.
- Contre OSRM sans coûts de virage, toutes les paires sont à moins de 0,3 %
  en temps : données et profil coïncident. En distance, 8 paires diffèrent
  de plus de 1 %, au plus de 5,9 % (paire 261 : 4,10 km contre 4,36 km),
  pour un temps égal à 4 s près : des itinéraires presque aussi rapides, où
  un écart d'arrondi suffit à faire choisir l'autre.
- Corrigé grâce à cette comparaison : nos distances étaient 0,1 % plus
  courtes que celles d'OSRM, et nos temps d'autant. Nous calculions un
  haversine sur une sphère, OSRM mesure sur l'ellipsoïde WGS84 ; en France
  la sphère sous-estime les distances est-ouest de 0,27 %. Avec la même
  formule (D12), l'écart médian de distance passe de 0,13 % à 0,02 %, et le
  biais en temps contre `duration-only` de −0,11 % à −0,01 %. À Monaco, il
  reste −0,1 % en temps, soit 0,2 s sur un trajet de 3 min ; probablement
  les arrondis d'OSRM (durées au dixième de seconde par segment), non
  vérifié.
- **Les 2 écarts de plus de 15 % sont expliqués** :
  - paire 284 (−33 %) : une restriction de virage impose à OSRM un détour de
    4 km (10,3 km au lieu de 6,1 km) ;
  - paire 158 (−16 %) : la pondération « routability » fait choisir à OSRM
    une route plus longue (5,3 km au lieu de 4,5 km) ; en durée pure, OSRM
    trouve notre trajet.
- Corrigé grâce à ce département : le profil ignorait les gabarits. Trois
  écarts de 13 à 30 % venaient de la D 209 (`maxwidth=1.9`, Pégomas –
  Mouans-Sartoux) et d'un portique `maxheight=1.9` (avenue Georges Bizet),
  qu'OSRM ferme à sa voiture type de 1,90 × 2,00 m. Le profil applique
  maintenant les mêmes gabarits (D12) : 116 voies fermées et 96 portiques
  bloquants de plus, et l'écart maximal contre `duration-only` est passé de
  27 % à 0,4 % (0,3 % avec la formule de distance ci-dessus).

**D5** : les coûts de virage font 1,8 % de durée en médiane sur le
département (p95 5,5 %), 8,7 % à Monaco. Les restrictions changent 144
trajets sur 1 000 (p95 0,5 %, max +44 %). Graphe par nœuds conservé pour P2,
à retrancher sur l'Île-de-France (voir `DECISIONS.md`).

**Réserve sur Monaco** : le critère de 5 % n'y est pas atteint (8,2 %), à
cause des coûts de virage, inévitables avec un graphe par nœuds dans un
tissu aussi dense. C'est le signal à surveiller pour les tournées urbaines.

### 2026-12-20 — P0 terminée

- Workspace créé, `routefr-core` avec graphe CSR et Dijkstra de référence.
- Tests : Dijkstra identique à Floyd–Warshall sur 500 graphes aléatoires
  (jusqu'à 12 nœuds, poids petits pour forcer les égalités), chemins
  reconstruits cohérents avec leur coût.
- Rust mis à jour de 1.85.1 à 1.100.1.
