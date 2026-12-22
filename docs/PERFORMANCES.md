# Performances et comparaison avec OSRM

Ce rapport rassemble les mesures de routefr et sa comparaison avec OSRM,
le moteur de routage libre de référence, sur les mêmes extraits
d'OpenStreetMap. Chaque mesure se refait avec les scripts du dépôt ; le
détail, étape par étape, est dans le journal de [`SUIVI.md`](SUIVI.md).

**En bref, sur la France entière :**

| | routefr | OSRM 26.11.0 (CH) |
|---|---|---|
| préparation | 6 à 7 min, 13 Go au plus | 28 à 31 min (extraction et contraction), 10,1 Go au plus, sur un extrait filtré |
| données préparées | 5,1 Go | 8,4 Go |
| prêt à répondre | 9,7 s | 2,5 s (fichiers projetés en mémoire) |
| mémoire en service | 6,5 Go au repos, 7 à 10 Go sous charge | 5,0 Go |
| trajet avec géométrie, médiane / p99 | 3,07 / 5,12 ms | 5,16 / 9,57 ms |
| trajet sans géométrie, médiane / p99 | 1,82 / 3,04 ms | 2,35 / 3,86 ms |
| matrice 1 000 × 1 000 par HTTP (JSON) | 125 ms (76 ms en binaire) | 2,16 s |
| matrice 5 000 × 5 000 par HTTP (JSON) | 1,94 s (0,60 s en binaire) | 21,9 s |
| écart de temps sur 1 000 trajets : médiane, p95, max | 0,02 %, 0,07 %, 0,39 % | (référence) |
| trajets au même itinéraire (≥ 99,9 % partagé) | 890 sur 1 000 | |

routefr calcule les matrices 9 à 17 fois plus vite qu'OSRM en JSON, plus
encore en binaire, et trouve presque partout les mêmes temps. OSRM
démarre plus vite et tient avec moins de mémoire, parce qu'il lit ses
fichiers à la demande au lieu de les charger.

## Conditions

**Machine.** Toutes les mesures sont faites sur la même machine.

| | |
|---|---|
| modèle | MacBook Pro 16 pouces 2021 (`MacBookPro18,3`) |
| processeur | Apple M1 Pro, 8 cœurs (6 performance, 2 efficacité) |
| mémoire | 16 Go |
| disque | SSD interne |
| système | macOS 27.3 (26C62) |
| Docker | Docker Desktop 27.4.0, machine virtuelle linux/arm64, 8 processeurs, 12,5 Go |

**Logiciels.**

| | version |
|---|---|
| Rust | 1.100.1 (`cargo build --release`, réglages du `Cargo.toml` : `lto = "thin"`, `codegen-units = 1`) |
| OSRM, Docker | `ghcr.io/project-osrm/osrm-backend:v26.11.0-debian`, digest `sha256:e1929ae2818226284d7ef007329098a30851c11528ab3712bc9c8d68da78278b` (arm64) |
| OSRM, natif | 26.11.0 installé par Homebrew (`brew install osrm-backend`), pour la France : son extraction ne tient pas dans la machine virtuelle de Docker |
| Python | 3.14.0 (clients des bancs, bibliothèque standard seulement) |

Sur les 1 000 trajets des Alpes-Maritimes, OSRM natif et OSRM dans Docker
donnent les mêmes valeurs (deux temps diffèrent de 0,1 s, un arrondi).

**Données.**

| extrait | source | date | taille | MD5 |
|---|---|---|---|---|
| Monaco | Geofabrik | 20/12/2026 | 0,7 Mo | `f426845977c629d7d047205935389a63` |
| Alpes-Maritimes | OpenStreetMap France | 13/12/2026 | 69 Mo | `2423300ddf5da8e31a2ef50303182319` |
| Île-de-France | Geofabrik | 20/12/2026 | 342 Mo | `a3b58a2a29153c4dc6fde21a25e9b271` |
| France | Geofabrik, `france-261220.osm.pbf` | 20/12/2026 | 5,14 Go | `7aba955a60a3947e2d606cd8611a89aa` |
| France, filtrée par `scripts/filter_roads.py` | | | 716 Mo | `16ffbcc6281a7dad45ec091883756372` |
| BAN, France (format addok) | adresse.data.gouv.fr | 21/12/2026 | 1,32 Go | `a40295c5d1216dbc9c9b8344f6f2a155` |

**Profils comparés.** OSRM tourne avec son profil voiture standard
(`car.lua`) et trois variantes (`scripts/osrm/`), qui servent à attribuer
chaque écart. La comparaison principale se fait contre la variante
**`aligned`** : itinéraire le plus rapide en durée (au lieu de la
pondération « routability »), et les mêmes règles d'accès que routefr
(voies privées fermées, accès riverains ouverts, ferries ouverts aux
voitures), avec le modèle de virages standard d'OSRM. Les écarts voulus
entre les deux profils sont décrits dans [`DECISIONS.md`](DECISIONS.md)
(D5, D12).

## Refaire les mesures

```bash
# Comparaison de 1 000 trajets, et import routefr (Docker et l'image OSRM)
scripts/compare_osrm.sh data/osm/ile-de-france-latest.osm.pbf

# France : OSRM natif, extrait filtré, variante aligned seulement
OSRM_NATIVE=1 OSRM_VARIANTS=aligned scripts/compare_osrm.sh data/osm/france-roads.osm.pbf

# Matrices contre la table d'OSRM (après compare_osrm.sh sur le même extrait)
OSRM_NATIVE=1 scripts/bench_table.sh data/osm/france-roads.osm.pbf

# Serveur sous charge, sur 1 000 points tirés au hasard le long des routes
target/release/routefr-osm points data/graphs/france-roads.graph 1000 > data/compare/points-france.csv
scripts/bench_server.sh data/graphs/france-roads.graph data/compare/points-france.csv
```

- `compare_osrm.sh` tire des paires de points au hasard le long des routes
  (graine 1), les fait calculer par les deux moteurs et écrit, dans
  `data/compare/<extrait>/`, `summary.txt` (écarts de temps et de
  distance, part de chaque itinéraire suivie par l'autre moteur) et
  `results.csv` (paire par paire).
- `bench_table.sh` fait tourner un service à la fois (la commande, chaque
  serveur, puis OSRM), mesure chaque matrice de bout en bout par HTTP
  (meilleur de 3), et compare les valeurs cellule par cellule.
- `bench_server.sh` lance `routefr-load` : des clients sur des connexions
  gardées, la latence mesurée côté client, le temps de calcul lu dans
  l'en-tête `Server-Timing`, et l'empreinte mémoire du serveur
  (`vmmap`).
- Un import se mesure avec `/usr/bin/time -l target/release/routefr-osm
  import <extrait> <graphe>` (pic d'empreinte : `peak memory footprint`).

Sur macOS, l'empreinte physique (`vmmap`, `peak memory footprint`) compte
aussi la mémoire compressée par le système ; la mémoire résidente, elle,
baisse sous pression et sous-estime le besoin. Les chiffres de mémoire
ci-dessous sont des empreintes, sauf mention contraire.

## Import

| | Monaco | Alpes-Maritimes | Île-de-France | France |
|---|---|---|---|---|
| nœuds, arêtes du graphe | 801, 1 475 | | 438 285, 947 784 | 8,0 M, 18,0 M |
| temps | 0,1 s | 1,8 s | 18 s | 6 min 8 s à 6 min 46 s |
| pic de mémoire | | 0,2 Go | 0,9 Go | 13 Go (empreinte), 7 à 9 Go résidents |
| fichier | 0,4 Mo | 45 Mo | 234 Mo | 5,06 Go |
| OSRM `aligned` : préparation, données | | | 2 min 42 s, 721 Mo | 28 à 31 min, 8,4 Go |

- Sur la France, l'import se partage en lecture du PBF (13 à 16 s quand
  il est en cache disque, 41 s sinon), construction (environ 40 s) et
  contraction parallèle sur 8 cœurs (5 à 6 min). L'empreinte de pointe
  varie d'un passage à l'autre avec l'état de la machine (9,7 à 15,4 Go
  mesurés) ; la mémoire résidente culmine entre 7,1 et 8,7 Go.
- OSRM ne passe pas sur la France complète dans Docker : son extraction
  garde tout le fichier et dépasse les 12,5 Go de la machine virtuelle.
  Il tourne natif, sur l'extrait filtré : extraction 15 à 16,5 min
  (10,1 Go), contraction 13 à 14 min (7,9 Go).
- L'index d'adresses de la France se construit en 22 s (3,4 Go au plus)
  et pèse 804 Mo.

## Démarrage et mémoire du serveur

| | Alpes-Maritimes | Île-de-France | France |
|---|---|---|---|
| prêt à répondre | 0,04 s | 0,3 s | 9,7 à 10 s |
| empreinte au repos | 62 Mo | 0,3 Go | 6,5 Go |
| après des trajets sur les 8 routeurs | | | 6,5 Go |
| après des isochrones de 60 min, 8 clients | | | 7,1 à 7,3 Go |
| pire cas mesuré : 8 isochrones de 120 min à la fois | | | 9,9 Go |
| OSRM : prêt, empreinte | | | 2,5 à 3 s, 5,0 Go (4,6 Go résidents) |

L'index d'adresses de la France ajoute 0,4 s au démarrage et 0,86 Go.

## Trajets

**Trajet seul, France** (1 000 paires, un client Python sur une
connexion gardée, un serveur à la fois ; médiane / 99e centile)

| | routefr | OSRM |
|---|---|---|
| avec géométrie (GeoJSON) | 3,07 / 5,12 ms | 5,16 / 9,57 ms |
| temps et distance seuls | 1,82 / 3,04 ms | 2,35 / 3,86 ms |

**Sous charge, France** (`bench_server.sh`, 1 000 points au hasard sur
les routes, trajets de 539 km en médiane ; latence côté client en ms,
médiane / 99e centile)

| | latence | débit |
|---|---|---|
| trajet (GeoJSON, 182 ko), 1 client | 2,90 / 4,84 | 352/s |
| trajet, 8 clients | 3,29 / 6,10 | 2 394/s |
| trajet, 32 clients | 13,0 / 16,9 | 2 455/s |
| trajet sans géométrie, 8 clients | 2,15 / 3,82 | 3 691/s |
| rattachement d'un point, 8 clients | 0,14 / 0,25 | 55 341/s |
| isochrone 15 min, 1 client | 9,2 / 44,2 | 87/s |
| isochrone 15 min, 8 clients | 41 / 72 | 180/s |
| isochrone 60 min, 8 clients (4 à la fois, par défaut) | 754 (médiane) | 8/s |

En Île-de-France (P5, avant l'état de recherche clairsemé de D22), un
trajet avec géométrie prend 0,46 ms et le serveur en sert 13 000 par
seconde à 32 clients.

## Matrices

**Temps de bout en bout par HTTP** (`bench_table.sh` ; points au hasard
sur les routes, sources = cibles ; requête jusqu'à réception de toute la
réponse ; meilleur de 3)

| France | 100 × 100 | 1 000 × 1 000 | 5 000 × 5 000 |
|---|---|---|---|
| routefr, 1 thread, JSON | 37 ms | 379 ms | 3,67 s |
| routefr, 1 thread, binaire | 37 ms | 334 ms | 2,60 s |
| routefr, 8 threads, JSON | 16 ms | 125 ms | 1,94 s |
| routefr, 8 threads, binaire | 15 ms | 76 ms | 0,60 s |
| OSRM `table`, JSON | 153 ms | 2,16 s | 21,9 s |

| Île-de-France (P2) | 100 × 100 | 1 000 × 1 000 | 5 000 × 5 000 |
|---|---|---|---|
| routefr, 1 thread, JSON | 16 ms | 150 ms | 2,20 s |
| routefr, 8 threads, binaire | 7 ms | 32 ms | 0,27 s |
| OSRM `table`, JSON | 64 ms | 1,09 s | 18,1 s |

- Le JSON coûte cher sur les grandes matrices (5 000 × 5 000 : 398 Mo de
  réponse) ; le format binaire (D6) donne deux tableaux de `u32`.
- **Depuis Python**, le module calcule la matrice dans le processus, sans
  HTTP : en Île-de-France, 100² en 3,3 ms, 1 000² en 32,6 ms, 5 000² en
  344 ms, rendus en tableaux numpy sans copie.

**Valeurs contre OSRM `aligned`** (France, 1 000 × 1 000 sans la
diagonale)

| | médiane | médiane signée | p95 | p99 | > 5 % | > 15 % |
|---|---|---|---|---|---|---|
| temps | 0,02 % | −0,01 % | 0,07 % | 0,15 % | 7 cellules | 0 |
| distance | 0,00 % | 0,00 % | 0,01 % | | | 228 cellules |

- 5 des 7 cellules au-delà de 5 % partent d'un point posé sur un
  carrefour : OSRM le rattache à une rue qu'il quitte par un tour de pâté
  de maisons (2 min 20 s), routefr au carrefour même.
- Les cellules au-delà de 15 % en distance sont des itinéraires
  différents de durée presque égale (0,02 % d'écart de temps médian).

## Écarts avec OSRM sur les trajets

1 000 paires au hasard sur les routes (graine 1) ; trajets de 6 h et
539 km en médiane en France.

| contre OSRM `aligned` | Alpes-Maritimes (P2) | Île-de-France | France |
|---|---|---|---|
| temps : écart médian | 0,12 % | 0,05 % | 0,02 % |
| temps : médiane signée | +0,08 % | −0,02 % | −0,01 % |
| temps : p95 | 0,45 % | 0,29 % | 0,07 % |
| temps : écart maximal | 3,25 % | 16,2 %¹ | 0,39 % |
| trajets à plus de 5 % en temps | 0 | 1¹ | 0 |
| distance : trajets à plus de 5 % | 2 | 6 | 3 |
| même itinéraire (≥ 99,9 % partagé) | 885 | 808 | 890 |
| part de l'itinéraire partagée, moyenne | 99,6 % | 99,3 % | 99,75 % |

Monaco, refait le 22/12/2026 depuis une copie neuve du dépôt
(`OSRM_VARIANTS=aligned scripts/compare_osrm.sh
data/osm/monaco-latest.osm.pbf`, 1 000 paires, trajets de 4 min en
médiane) : écart de temps médian 0,82 %, médiane signée −0,76 %, p95
6,3 % ; 682 trajets au même itinéraire. Sur des trajets si courts, une
seconde fait 0,4 % ; routefr y est un peu plus rapide qu'OSRM (point
ouvert de `SUIVI.md`).

¹ Mesuré avant les correctifs qui ont suivi P6 (virages tronqués au
dixième de seconde comme OSRM) ; les autres valeurs de la colonne sont
celles d'après. Les Alpes-Maritimes datent de P2, avant ces correctifs
et les ferries.

Les écarts qui restent ont des causes connues, décrites dans
[`SUIVI.md`](SUIVI.md) :

- **un point à quelques centimètres d'un carrefour** : routefr part ou
  arrive par ce carrefour, OSRM par une seule des rues, parfois au prix
  d'un détour (le trajet à 16,2 % en Île-de-France) ;
- **les zones 30** (`maxspeed=FR:zone30`) : routefr lit 30 km/h, OSRM ne
  comprend pas cette valeur et prend la vitesse par défaut ;
- **les quasi-égalités** : deux itinéraires à une seconde près sur une
  heure, que les deux moteurs départagent différemment selon l'angle
  exact de chaque virage ;
- **les ponts mobiles à sens unique** : OSRM les franchit à contresens,
  routefr non (D12).

## Isochrones

Île-de-France, 100 points au hasard, grille de 100 m (médiane / 90e
centile) : 15 min en 24 / 44 ms, 30 min en 168 / 246 ms, 60 min en
635 / 799 ms, dont les trois quarts pour la grille (P4 ; 0,8 s à 60 min
depuis D22).
En France, sous charge, voir le tableau des trajets plus haut. OSRM n'a
pas d'isochrones ; elles sont vérifiées contre le Dijkstra de référence
de routefr.

## Géocodage

Index de la France, 5 000 numéros tirés au hasard dans la BAN, chacun
écrit de sept façons : 97,5 % (sans commune, à cause des homonymes réels)
à 99,9 % retrouvés au premier résultat ; 0,02 ms par recherche en
médiane, 13 ms au 99e centile. Par HTTP, 1 000 adresses en un `POST
/geocode` en 9 à 11 ms.
