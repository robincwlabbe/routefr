# Performances et comparaison avec OSRM

Ce rapport rassemble les mesures de routefr et sa comparaison avec OSRM,
le moteur de routage libre de référence, sur les mêmes extraits
d'OpenStreetMap. Chaque mesure se refait avec les scripts du dépôt ; le
détail, étape par étape, est dans le journal de [`SUIVI.md`](SUIVI.md).
Les matrices sont mesurées avec la méthode de la version 0.2.1 (décision
[D29](DECISIONS.md)) ; les autres chiffres de routefr datent de la 0.2.0,
dont la 0.2.1 ne modifie que les matrices et l'envoi des grosses réponses
sous macOS (D30). Les écarts d'une version à l'autre sont dans le
[`CHANGELOG`](../CHANGELOG.md).

**En bref, sur la France entière :**

| | routefr | OSRM 26.11.0 (CH) |
|---|---|---|
| préparation | 5 min 10 s à 5 min 30 s, 13,6 Go au plus | 28 à 31 min (extraction et contraction), 10,1 Go au plus, sur un extrait filtré |
| données préparées | 3,7 Go | 8,4 Go |
| prêt à répondre | 2,8 s | 2,5 s (fichiers projetés en mémoire) |
| mémoire en service | 3,9 Go au repos, 4 à 6,8 Go sous charge | 5,0 Go |
| trajet avec géométrie, médiane / p99 | 0,85 / 1,45 ms | 5,16 / 9,57 ms |
| trajet sans géométrie, médiane / p99 | 0,29 / 0,39 ms | 2,35 / 3,86 ms |
| matrice 1 000 × 1 000 par HTTP (JSON) | 52 ms (37 ms en binaire) | 2,16 s |
| matrice 5 000 × 5 000 par HTTP (JSON) | 0,83 s (0,43 s en binaire) | 21,9 s |
| écart de temps sur 1 000 trajets : médiane, p95, max | 0,02 %, 0,07 %, 0,39 % | (référence) |
| trajets au même itinéraire (≥ 99,9 % partagé) | 890 sur 1 000 | |

routefr calcule les matrices 26 à 42 fois plus vite qu'OSRM en JSON, plus
encore en binaire, répond aux trajets 6 à 8 fois plus vite (médianes), et
trouve presque partout les mêmes temps. Les deux démarrent en 3 s
environ ; routefr tient au repos avec moins de mémoire.

Les mesures d'OSRM, et les écarts de valeurs avec lui, datent de la
0.1.0 : la 0.2.0 rend les mêmes réponses à l'octet près sur les mêmes
points, et les matrices ont été comparées de nouveau à celles d'OSRM.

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
- Depuis la 0.2.0, les nœuds sont numérotés autrement : pour une même
  graine, `points` et `pairs` tirent d'autres points qu'en 0.1.0. Les
  chiffres ci-dessous reprennent les points tirés en 0.1.0, pour rester
  comparables à ceux d'OSRM.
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
| temps | 0,1 s | 1,6 s | 15 s | 5 min 10 s à 5 min 30 s |
| pic de mémoire | | 0,2 Go | 0,8 Go | 9,4 à 13,6 Go (empreinte), 6,3 à 6,8 Go résidents |
| fichier | 0,3 Mo | 32 Mo | 179 Mo | 3,69 Go |
| OSRM `aligned` : préparation, données | | | 2 min 42 s, 721 Mo | 28 à 31 min, 8,4 Go |

- Sur la France, l'import se partage en lecture du PBF (13 à 16 s quand
  il est en cache disque, 41 s sinon), puis construction et contraction
  parallèle sur 8 cœurs (4 min 55 s à 5 min 15 s). L'empreinte culmine
  vers la 45e seconde, au début de la contraction, et varie d'un passage à
  l'autre avec l'état de la machine (9,4 à 13,6 Go mesurés) ; elle repasse
  sous 9 Go après une minute environ. L'import donne le même fichier, à l'octet près, à
  chaque passage.
- OSRM ne passe pas sur la France complète dans Docker : son extraction
  garde tout le fichier et dépasse les 12,5 Go de la machine virtuelle.
  Il tourne natif, sur l'extrait filtré : extraction 15 à 16,5 min
  (10,1 Go), contraction 13 à 14 min (7,9 Go).
- L'index d'adresses de la France se construit en 22 s (3,4 Go au plus)
  et pèse 804 Mo.

## Démarrage et mémoire du serveur

| | Alpes-Maritimes | Île-de-France | France |
|---|---|---|---|
| prêt à répondre | 0,02 s | 0,13 s | 2,6 à 2,9 s |
| empreinte au repos | 38 Mo | 0,2 Go | 3,9 Go |
| après des trajets sur les 8 routeurs | | | 3,9 Go |
| après des isochrones de 60 min, 8 clients | | | 4,1 Go |
| pire cas mesuré : 8 isochrones de 120 min à la fois | | | 6,8 Go |
| OSRM : prêt, empreinte | | | 2,5 à 3 s, 5,0 Go (4,6 Go résidents) |

L'index d'adresses de la France ajoute 0,4 s au démarrage et 0,86 Go.

Quand la mémoire ne manque pas, macOS garde en réserve les grands blocs
que le serveur a libérés, et l'empreinte les compte : en Île-de-France,
après des matrices 5 000 × 5 000, elle monte à 1,6 Go alors que le serveur
n'utilise que 0,2 Go. Sur la France, qui laisse moins de mémoire libre,
les mêmes matrices n'ont pas fait monter l'empreinte (3,9 Go).

## Trajets

**Trajet seul, France** (1 000 paires, un client Python sur une
connexion gardée, un serveur à la fois ; médiane / 99e centile)

| | routefr | OSRM |
|---|---|---|
| avec géométrie (GeoJSON) | 0,85 / 1,45 ms | 5,16 / 9,57 ms |
| temps et distance seuls | 0,29 / 0,39 ms | 2,35 / 3,86 ms |

**Sous charge, France** (`bench_server.sh`, 1 000 points au hasard sur
les routes, trajets de 539 km en médiane ; latence côté client en ms,
médiane / 99e centile)

| | latence | débit |
|---|---|---|
| trajet (GeoJSON, 178 ko), 1 client | 0,79 / 1,39 | 1 249/s |
| trajet, 8 clients | 1,17 / 2,14 | 6 607/s |
| trajet, 32 clients | 4,61 / 6,40 | 6 822/s |
| trajet sans géométrie, 8 clients | 0,30 / 0,60 | 24 851/s |
| rattachement d'un point, 8 clients | 0,14 / 0,33 | 54 086/s |
| isochrone 15 min, 1 client | 1,9 / 5,3 | 488/s |
| isochrone 15 min, 8 clients | 4,2 / 8,1 | 1 766/s |
| isochrone 60 min, 1 client | 31 / 81 | 30/s |
| isochrone 60 min, 8 clients (4 à la fois, par défaut) | 81 / 168 | 85/s |
| isochrone 120 min, 8 clients (8 à la fois) | 415 / 953 | 18/s |

En Île-de-France, un trajet avec géométrie prend 0,26 ms en médiane, et
0,17 ms sans (un client Python).

## Matrices

**Temps de bout en bout par HTTP** (`bench_table.sh` ; points au hasard
sur les routes, sources = cibles ; requête jusqu'à réception de toute la
réponse ; meilleur de 3)

| France | 100 × 100 | 1 000 × 1 000 | 5 000 × 5 000 |
|---|---|---|---|
| routefr, 1 thread, JSON | 16 ms | 164 ms | 1,31 s |
| routefr, 1 thread, binaire | 15 ms | 143 ms | 0,91 s |
| routefr, 8 threads, JSON | 5 ms | 52 ms | 0,83 s |
| routefr, 8 threads, binaire | 5 ms | 37 ms | 0,43 s |
| OSRM `table`, JSON | 153 ms | 2,16 s | 21,9 s |

| Île-de-France | 100 × 100 | 1 000 × 1 000 | 5 000 × 5 000 |
|---|---|---|---|
| routefr, 1 thread, JSON | 6 ms | 66 ms | 0,90 s |
| routefr, 8 threads, JSON | 3 ms | 37 ms | 0,62 s |
| routefr, 8 threads, binaire | 2 ms | 22 ms | 0,25 s |
| OSRM `table`, JSON | 64 ms | 1,09 s | 18,1 s |

- Le JSON coûte cher sur les grandes matrices (5 000 × 5 000 : 398 Mo de
  réponse) ; le format binaire (D6) donne deux tableaux de `u32`.
- **Depuis Python**, le module calcule la matrice dans le processus, sans
  HTTP : en Île-de-France, 100² en 1,7 ms, 1 000² en 16,3 ms, 5 000² en
  166 ms (meilleurs temps), rendus en tableaux numpy sans copie.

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

Île-de-France, 100 points au hasard, grille de 100 m, un seul thread
(`routefr-osm isochrone --points`, médiane / 90e centile) :

| | 15 min | 30 min | 60 min |
|---|---|---|---|
| recherche | 1,5 / 2,8 ms | 10 / 15 ms | 39 / 47 ms |
| grille | 3,6 / 6,7 ms | 24 / 35 ms | 94 / 115 ms |
| contours | 0,1 / 0,1 ms | 0,4 / 0,6 ms | 2,2 / 3,0 ms |
| total | 5,1 / 9,6 ms | 35 / 50 ms | 135 / 164 ms |

Le serveur remplit la grille sur plusieurs threads (`--matrix-threads`) :
deux limites, 15 et 60 min, y prennent 55 ms en Île-de-France et 39 ms sur
la France, réponse comprise (médianes de 12 points). Les temps lus dans la
zone atteinte sont ceux des trajets vers les mêmes points (29 700
comparaisons, aucune différence).
En France, sous charge, voir le tableau des trajets plus haut. OSRM n'a
pas d'isochrones ; elles sont vérifiées contre le Dijkstra de référence
de routefr.

## Géocodage

Index de la France, 5 000 numéros tirés au hasard dans la BAN, chacun
écrit de sept façons : 97,5 % (sans commune, à cause des homonymes réels)
à 99,9 % retrouvés au premier résultat ; 0,02 ms par recherche en
médiane, 13 ms au 99e centile. Par HTTP, 1 000 adresses en un `POST
/geocode` en 9 à 11 ms.
