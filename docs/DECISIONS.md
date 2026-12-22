# Décisions d'architecture

Chaque décision a un statut : **adoptée**, **à trancher** (avec la phase où on
tranchera) ou **remplacée** (avec un lien vers celle qui la remplace).

## D1 — Rust, édition 2024, workspace multi-crates — adoptée

Toolchain stable récente (1.100 au démarrage). Un crate par grande brique pour
garder des temps de compilation raisonnables et des dépendances séparées :
le cœur algorithmique n'embarque ni serveur HTTP ni parseur OSM.

## D2 — Périmètre : France, profils fixes, sans guidage — adoptée

Les profils fixes permettent d'utiliser les Contraction Hierarchies
classiques. Sans guidage, on évite la partie la plus coûteuse en cas
particuliers. La France tient sur une machine et la BAN couvre le géocodage.

## D3 — Graphe CSR, `u32`, coût lexicographique (temps, distance) — adoptée

- Identifiants de nœuds en `u32` ; `u32::MAX` est réservé comme valeur
  sentinelle.
- Temps en millisecondes et distances en mètres, en `u32` sur les arêtes
  (une arête dépasse au plus quelques heures).
- On minimise le temps ; à temps égal, la distance. Le résultat est donc
  déterministe et comparable entre algorithmes.

## D4 — Contraction Hierarchies : implémentation maison — adoptée (P2 ; rangement revu en D28)

**Choix.** Implémentation maison dans `routefr-core` (`ch.rs`, 690 lignes
hors tests), plutôt que `fast_paths` :

- le cœur reste sans dépendance (D11) ;
- les matrices à seaux (P3) ont besoin des recherches montantes séparées et
  des listes d'arêtes montantes et descendantes : on les a directement ;
- le coût lexicographique, la sérialisation dans le fichier de graphe (D14)
  et la vérification des parties au chargement sont sous notre contrôle ;
- la règle « référence d'abord » suffit à la valider : `fast_paths` comme
  seconde référence n'apporterait rien de plus que le Dijkstra de référence.

**Construction.** *Depuis P6, contraction par tours en parallèle (D21) ;
la priorité et les recherches de témoins sont les mêmes.* Ordre de
contraction par priorité paresseuse
(`2 × (raccourcis ajoutés − arêtes retirées) + voisins déjà contractés +
niveau`). Recherches de témoins limitées (500 nœuds fixés pendant la
contraction, 100 pendant la simulation) : une limite ne peut qu'ajouter des
raccourcis inutiles, jamais fausser un coût. Le coût (temps, distance) est
comparé comme un entier de 64 bits `temps << 32 | distance`, ce qui donne
exactement l'ordre lexicographique. Chaque arête est stockée une fois, au
nœud de plus bas rang ; un raccourci référence ses deux moitiés, dépliées
récursivement pour retrouver le chemin.

**Requête.** Dijkstra montant dans les deux sens, plusieurs sources et
plusieurs cibles avec un coût initial chacune (les points accrochés au
milieu d'un tronçon, voir D16), arrêt quand les deux tas ne peuvent plus
améliorer le meilleur coût.

**Mesures** (graphe des virages des Alpes-Maritimes : 149 118 états, 262 949
arcs) : contraction en 2,6 s, 590 401 arêtes dont 328 279 raccourcis ;
requêtes et validation dans `docs/SUIVI.md`. Le fichier de graphe porte la
CH (D14) : l'import la calcule une fois.

## D5 — Coûts et restrictions de virage : graphe par arêtes — adoptée

**Historique.** P1 a commencé sans virages (graphe par nœuds), pour mesurer
ce qu'ils changent. Mesures P1 (1 000 paires par extrait, OSRM v26.11) :

| | Monaco (trajet médian 2 km, 3 min) | Alpes-Maritimes (31 km, 35 min) |
|---|---|---|
| écart médian, graphe par nœuds contre OSRM standard | 8,2 % | 1,8 % |
| le même contre OSRM sans coûts ni restrictions de virage | 0,19 % | 0,04 % (max 0,3 %) |
| paires dont les restrictions changent la durée OSRM | 79 (max +153 %) | 144 (max +44 %) |

Tout l'écart venait des virages. Les tournées urbaines étant un cas d'usage
central, l'utilisateur a choisi de les modéliser dès la fin de P1, avant
P2, plutôt que d'attendre l'Île-de-France.

**Modèle** (`routefr-osm/src/turns.rs`) :

- **Graphe des virages** construit sur le graphe compacté : un *état* par
  arête orientée, un arc par virage permis. Un arc coûte l'arête où il
  entre plus le temps perdu à tourner ; la distance est celle de l'arête.
  Le graphe par nœuds reste dans le fichier pour la géométrie et le
  rattachement.
- **Coût d'un virage** : la formule du `car.lua` d'OSRM v26 (sigmoïde
  plafonnée à 7,5 s, biais 1,075 qui rend les virages à gauche plus chers,
  2 s de plus en coupant la circulation d'en face hors giratoire, 20 s pour
  un demi-tour), appliquée aux intersections de plus de deux routes et aux
  demi-tours, puis **tronquée au dixième de seconde**, comme OSRM, qui
  range ses pénalités de virage en entiers de 100 ms. Un passage
  presque tout droit (moins de 0,1 s : tout virage à droite de moins de
  40°) ne coûte donc rien. Voir l'historique ci-dessous. Les pénalités de nœud (feux, stops, portails) restent comptées
  en entrant dans le nœud (D12).
- **Angle** : direction de chaque route prise 10 m après le nœud, le long de
  la voie OSM (2 m sur un giratoire, dont l'anneau tourne trop serré : à
  10 m, chaque entrée de giratoire coûtait jusqu'à 5 s de trop).
- **Demi-tours** : seulement là où il n'y a pas d'autre sortie (cul-de-sac),
  comme OSRM.
- **Restrictions** : relations `type=restriction`, clé
  `restriction:motorcar`, `restriction:motor_vehicle`,
  `restriction:vehicle` puis `restriction` ; ignorées si `except` cite les
  voitures. `no_*` et `only_*`, par un nœud ou par une ou plusieurs voies.
  Une restriction par voies interdit un parcours entier : ses arêtes ont des
  copies, atteintes seulement depuis la première, et le dernier virage n'est
  retiré que là (automate d'Aho–Corasick sur les parcours interdits). Les
  nœuds où s'appuie une restriction restent des nœuds du graphe compacté.
- **Composante** : on garde la plus grande composante fortement connexe des
  états (le cœur), plus les états qui y mènent sans en venir (départ
  seulement : une rue à double sens qu'on ne peut prendre qu'en démarrant
  dessus, faute de demi-tour permis) et ceux qui en viennent sans y mener
  (arrivée seulement). Garantie : de tout état de départ à tout état
  d'arrivée, il existe un trajet. Chaque état porte son rôle dans le
  fichier.

**Coût** (Alpes-Maritimes) : 149 118 états et 262 949 virages, pour 71 806
nœuds et 149 099 arêtes, soit 2,1 fois plus de sommets et 1,8 fois plus
d'arcs ; fichier de 12,0 Mo au lieu de 7,5 ; import 0,8 s, 197 Mo de RSS
max. Le Dijkstra de référence passe de 3,0 à 7,8 ms par requête.

**Validation** : sur 3 000 réseaux aléatoires avec restrictions et
giratoires, le graphe compacté donne exactement les coûts d'un graphe des
virages construit sans compaction. Contre OSRM avec les mêmes règles (durée
pure, nos règles d'accès, son modèle de virage) :

| | Monaco | Alpes-Maritimes |
|---|---|---|
| écart médian (avant : graphe par nœuds contre OSRM standard) | 0,65 % (8,2 %) | 0,15 % (1,8 %) |
| p95, max | 5,8 %, 39 % | 0,5 %, 3,7 % |
| même itinéraire qu'OSRM | 874 / 1 000 | 908 / 1 000 |

Les écarts de plus de 15 % qui restent à Monaco viennent du rattachement au
nœud le plus proche (fin sur un portail, départ ou arrivée au pivot d'une
restriction) et disparaîtront avec le rattachement aux segments en P2. Le
détail est dans `SUIVI.md`.

**Différences avec OSRM** : OSRM corrige la direction des routes courbes
par des heuristiques (bretelles en boucle, routes à voies multiples) que
nous ne reprenons pas ; l'effet est de quelques secondes sur certains
virages. OSRM rattache un point à un segment et non à un nœud.

**Troncature au dixième (après P6).** Arrondies à la milliseconde, nos
pénalités coûtaient en moyenne 0,04 s de plus que celles d'OSRM à chaque
intersection traversée (régression sur 960 morceaux de trajets France,
sans effet par kilomètre). Une nationale en traverse 150 à 250 par
heure, une autoroute une quarantaine : à temps presque égal, routefr
penchait vers l'autoroute, plus longue. C'était le biais des
« itinéraires plus longs » (296 cas divergents sur 305 en France, 86 %
en Île-de-France). Écarté d'abord : l'angle. Prendre la direction à 3,
4, 5, 20, 30 ou 40 m au lieu de 10 éloigne les itinéraires de ceux
d'OSRM en Île-de-France ; 10 m reste le meilleur réglage. Avec la
troncature, en Île-de-France (1 000 trajets) :

| | arrondi à la ms | tronqué au dixième |
|---|---|---|
| écart médian de temps | 0,15 % | **0,05 %** |
| écart médian signé | +0,14 % | −0,02 % |
| p95 | 0,39 % | 0,29 % |
| même itinéraire qu'OSRM (≥ 99,9 % partagé) | 864 | 808 |

Les 65 trajets qui ne sont plus identiques diffèrent d'OSRM de moins de
1 s en médiane et de 4 m : des quasi-égalités, que la marche de 0,1 s
fait basculer d'un côté ou de l'autre selon l'angle exact de chaque
moteur. Arrondir au dixième au lieu de tronquer ne corrige pas le biais
(+0,12 %).

**Conséquences pour P2** : la CH et les matrices travaillent sur le graphe
des virages. Rattacher un point, c'est trouver le segment le plus proche
puis les états qui le parcourent : un départ part des états du segment qui
peuvent commencer un trajet, une arrivée vise ceux qui peuvent en finir un.

## D6 — Format des matrices : binaire — adoptée (mise en œuvre en P3)

JSON seulement pour les petites matrices. Au-delà : en-tête puis tableaux
`u32` little-endian, lisibles directement par numpy. Arrow à envisager si un
consommateur le demande.

Fichier (`routefr-osm/src/matrix_file.rs`) : signature `RFMATRIX` (8
octets), version (`u32`, 1), lignes, colonnes (`u32`), soit 20 octets
d'en-tête ; puis les temps en millisecondes, ligne par ligne, puis les
distances en mètres, dans le même ordre. `u32::MAX` marque une cible
injoignable. Les unités sont fixées par le format (D3), d'où l'absence de
champ d'unité. En Python :
`np.fromfile(f, dtype="<u4", offset=20).reshape(2, lignes, colonnes)`.
Une matrice 5 000 × 5 000 pèse 200 Mo (366 Mo en JSON chez OSRM).

## D7 — Référence externe : OSRM dans Docker — adoptée

Même extrait OSM, profil voiture, comparaisons automatisées. Le but n'est pas
d'avoir les mêmes chiffres, mais d'expliquer chaque écart notable.

## D8 — Géocodage : BAN + `tantivy` — adoptée (moteur remplacé par D24)

La BAN est ouverte, propre et nationale. Elle évite de déployer Nominatim.
`tantivy` a finalement laissé la place à un index écrit pour les adresses
(D24).

## D9 — Solveur de tournées : PyVRP, avec les matrices numpy de routefr — adoptée (P8)

Le choix était à faire entre `vrp` (reinterpretcat, en Rust, dans le même
processus que routefr) et PyVRP (Python, cœur en C++), sur nos propres
instances. routefr ne contient pas de solveur : il fournit les matrices,
PyVRP les prend dans le même processus Python, sans copie ni HTTP.

**Banc** (`scripts/compare_vrp.py`, résultats dans `data/compare/vrp/`) :

- Instances : 100 à 1 000 adresses de la BAN tirées au hasard dans Paris
  et la petite couronne, un dépôt près de Rungis, temps de trajet par
  routefr (graphe Île-de-France), arrondis à la seconde.
  - `cvrp` : quantités de 1 à 10, camionnettes de 100 ;
  - `vrptw` : en plus, 5 min par arrêt et un créneau de 2 h entre 8 h et
    18 h par client, camionnettes de 7 h à 19 h.
- Même objectif pour les deux : le temps de trajet total, tous les
  clients servis.
- Même temps de calcul (10 s et 60 s) et même machine (M1 Pro, 8 cœurs) :
  `vrp` (vrp-cli 1.25.0, réglages par défaut) sur ses 8 threads, deux
  essais ; PyVRP 0.14.1 sur un cœur, 8 graines à la fois.
- Chaque solution est revérifiée par le banc : chaque client une fois,
  capacités, créneaux.

**Résultats** (temps de trajet total, meilleur de chaque côté) :

| famille | clients | 10 s : `vrp` | 10 s : PyVRP | écart | 60 s : `vrp` | 60 s : PyVRP | écart |
|---|---|---|---|---|---|---|---|
| cvrp | 100 | 10,79 h | 10,35 h | +4,2 % | 10,44 h | 10,35 h | +0,9 % |
| cvrp | 200 | 19,05 h | 18,55 h | +2,7 % | 19,09 h | 18,55 h | +2,9 % |
| cvrp | 500 | 41,46 h | 38,84 h | +6,8 % | 40,04 h | 38,55 h | +3,9 % |
| cvrp | 1 000 | 74,06 h | 70,19 h | +5,5 % | 72,22 h | 68,50 h | +5,4 % |
| vrptw | 100 | 13,83 h | 13,20 h | +4,8 % | 13,60 h | 13,14 h | +3,5 % |
| vrptw | 200 | 25,06 h | 23,29 h | +7,6 % | 24,79 h | 23,28 h | +6,5 % |
| vrptw | 500 | 50,48 h | 46,66 h | +8,2 % | 50,82 h | 45,92 h | +10,7 % |
| vrptw | 1 000 | 95,03 h | 84,44 h | +12,5 % | 91,55 h | 81,50 h | +12,3 % |

- PyVRP gagne partout, d'autant plus que l'instance est grande et a des
  créneaux.
- Même une seule graine de PyVRP, sur un cœur (la médiane des 8), fait
  mieux que le meilleur essai de `vrp` sur 8 cœurs : de 0,8 à 10,8 %.
- `vrp` progresse peu entre 10 et 60 s (parfois pas du tout), PyVRP
  continue de gagner.
- Les deux utilisent à peu près autant de tournées (PyVRP une de plus à
  500 et 1 000 clients : sans coût fixe, rien ne l'en empêche).

**Pourquoi PyVRP :**

- La qualité, mesurée ci-dessus, sur nos instances et nos matrices.
- Il est vivant (version 0.14.1 en octobre 2026) ; `vrp` n'a pas eu de
  version depuis novembre 2024.
- Il couvre ce qu'il faut pour les tournées courantes : capacités à
  plusieurs dimensions, créneaux, flotte hétérogène, plusieurs dépôts,
  retours au dépôt pour recharger, enlèvement puis livraison d'un même
  envoi, clients facultatifs, durée et distance maximales.
- Les utilisateurs visés travaillent en Python (P8) : le module routefr et
  PyVRP échangent des tableaux numpy dans le même processus.

**Ce qu'on perd :**

- `vrp` lit des contraintes que PyVRP n'a pas : pauses des chauffeurs,
  compétences (tel client, tel véhicule), tournées imposées en partie.
  Un utilisateur qui en a besoin peut toujours lui passer nos matrices
  (au format pragmatique, comme le banc).
- Pas de solveur côté Rust : un programme Rust qui veut des tournées
  appelle `vrp-core` lui-même avec la `CostMatrix` de routefr.

**Pas de dépendance** dans les crates : PyVRP n'est utilisé que par
l'exemple (`crates/routefr-py/examples/tournees.py`) et le banc, dans
l'environnement `data/tools/py` (`scripts/setup_py.sh`). Le module
`routefr` ne dépend que de numpy.

## D10 — Python via PyO3 + maturin — adoptée (P8)

Les matrices sont remises directement à numpy, sans JSON ni HTTP.

**Le module `routefr`** (crate `routefr-py`) :

- `Graph(path)` : `matrix(sources, targets=None, *, threads, max_snap_m)`,
  `route(origin, destination)`, `snap(points)`, et `nodes`, `edges`,
  `states`, `bbox` ;
- `Geocoder(path)` : `search`, `search_many`, `positions` (la meilleure
  position et son score pour chaque adresse, prêtes pour une matrice) et
  `reverse`.

**Choix :**

- Mêmes conventions que l'API HTTP : positions `(lon, lat)`, temps en ms,
  distances en m, rattachement à 5 km au plus (`ValueError` au-delà, qui
  nomme le point), mêmes champs pour les adresses.
- Matrices en `uint32`, comme le format binaire (D6), avec
  `UNREACHABLE` = 2³² − 1 sans trajet. Le tableau Rust est remis à numpy
  sans copie.
- Les points sont tout ce que numpy lit comme un tableau `(n, 2)` : liste
  de couples, tableau de n'importe quel type numérique.
- Les calculs rendent la main à l'interpréteur : d'autres threads Python
  tournent pendant une matrice (testé : quatre matrices à la fois donnent
  les mêmes résultats).
- La logique est dans des fonctions Rust ordinaires, testées sans Python
  (matrice = trajets un par un, ordre du géocodage par lots) ; les tests
  Python (`crates/routefr-py/tests`, par `scripts/check_py.sh`) tournent
  sur les données réelles quand elles sont là.
- Une roue par version de Python (0,5 Mo), pas d'ABI stable pour
  l'instant.

**Dépendances** (seulement pour ce crate) :

- `pyo3` 0.30 (MIT ou Apache 2.0) : la liaison avec Python, le standard
  en Rust ;
- `numpy` 0.30 (BSD-2), la crate : remettre un tableau Rust à numpy sans
  copie ;
- pour construire, maturin ≥ 1.9.4, qui signale la construction d'un
  module à PyO3 ; sans lui, `cargo test` lie `libpython` comme un
  programme ordinaire. Le workspace demande donc un Python ≥ 3.10 pour
  compiler, comme le module pour tourner (numpy 2).

**Mesuré** (Île-de-France, M1 Pro 8 cœurs) : graphe chargé en 0,31 s ;
matrice 100 × 100 en 3,3 ms, 1 000 × 1 000 en 33 ms (34 ms de calcul par
HTTP, plus la réponse), 5 000 × 5 000 en 0,34 s ; 1,0 Go de mémoire pour
le processus après ces matrices.

## D11 — Pas de dépendance externe dans le cœur pour l'instant — adoptée

Les tests aléatoires utilisent un petit générateur maison. On ajoutera
`proptest` ou `criterion` quand leur apport le justifiera.

## D12 — Profil voiture : les règles d'OSRM, sauf exceptions voulues — adoptée

Le profil (`routefr-osm/src/profile.rs`) reprend le `car.lua` d'OSRM v26.11 :
vitesses par type de route, `maxspeed` × 0,8 quand il existe (clés
`maxspeed:advisory`, `maxspeed`, `source:maxspeed`, `maxspeed:type`, avec
leurs variantes `:forward`/`:backward`), plafonds selon `surface`,
`tracktype` et `smoothness`, sens uniques (dont implicites : autoroutes et
giratoires), hiérarchie d'accès `motorcar` > `motor_vehicle` > `vehicle` >
`access`, barrières bloquantes, et pénalités de passage aux nœuds : feux 2 s,
stop 2 s, cédez-le-passage 1 s, portail ou barrière levante 60 s. Ponts
mobiles (`bridge=movable`) à 5 km/h, pour le temps perdu aux ouvertures,
sauf si un `maxspeed` dit autre chose (depuis P6 : 189 en France, dont 95
sans `maxspeed` ; c'était 81 s d'écart sur le pont Chaban-Delmas). Garder
les mêmes règles rend la comparaison avec OSRM lisible. Les coûts de virage
suivent aussi OSRM (D5).

Différences voulues :

- **Accès réservés exclus** : `private`, `delivery`, `customers`,
  `residents`, `permit`… ferment la voie. OSRM les autorise en début et fin
  de trajet (« restricted »). Chez nous, un point sur une voie privée sera
  rattaché à la voie publique la plus proche (P2). À revoir pour un profil
  « livraison ».
- **`destination` ouvert** : c'est la desserte locale (« sauf riverains »),
  très fréquente en France ; l'exclure couperait des quartiers entiers. OSRM
  le traite comme réservé aux extrémités.
- **Limites françaises** : `FR:zone30` et `FR:zone20` sont comprises
  (OSRM les ignore et prend la vitesse par défaut du type de route).
- **Types de route inconnus** : il faut une autorisation explicite pour les
  voitures (`motorcar` ou `motor_vehicle`) ; OSRM accepte aussi `access=yes`,
  ce qui ouvre par exemple des chemins piétons. Même règle pour les ferries
  (D23).
- **Pénalités de nœud** : payées en entrant dans le nœud, sauf aux culs-de-sac
  du graphe final, qu'on ne peut pas traverser. Limite connue : un trajet qui
  *finit* exactement sur un nœud à pénalité (un portail traversable, un feu)
  la paie, alors qu'OSRM ne la compte qu'à la traversée. Cela n'arrive qu'avec
  le rattachement au nœud le plus proche de P1.
- **Ponts mobiles à sens unique** : OSRM y ouvre les deux sens (son
  traitement des ponts mobiles remet les deux sens en circulation, après
  celui des sens uniques) ; nous gardons le sens unique. 30 chemins en
  France ; vérifié sur OSRM : il en franchit 28 à contresens (les deux
  autres n'ont pas pu être testés, le point ne se rattachant pas au
  pont), dont le pont levant de l'A 29 au Havre.
- **Non gérés pour l'instant** : `stop=minor` (OSRM ne le compte
  qu'en venant de la route secondaire ; le graphe des virages le permettrait
  désormais), et la durée (`duration`) d'un pont mobile, qu'aucun ne porte
  en France.

Gabarit du véhicule, comme dans OSRM : 2,0 m de haut, 1,9 m de large, 4,8 m
de long, 2 t. Une voie dont `maxheight` ou `maxlength` est inférieur, ou
dont `maxwidth`/`width` est inférieur ou égal, est fermée dans le sens
concerné, comme un portique (`barrier=height_restrictor`) trop bas. Un
profil utilitaire n'aura qu'à changer ces constantes.

Temps et distances sont arrondis sur les valeurs cumulées le long de chaque
voie : la somme des segments d'une voie reste à moins d'une unité (ms, m) de
la valeur exacte, au lieu d'accumuler une erreur d'arrondi par segment.

Distances entre nœuds OSM : sur l'ellipsoïde WGS84, par l'approximation
plane locale à la latitude moyenne (la « cheap ruler » qu'utilise OSRM).
Elle est exacte au centimètre sur un segment de route. Un haversine sur une
sphère de rayon moyen sous-estime en France les distances est-ouest de
0,27 % (à 44° N) : c'était l'écart systématique de 0,1 % en distance et en
temps qu'on voyait contre OSRM.

## D13 — Lecture OSM : `osmpbf` — adoptée

`osmpbf` (0.3, MIT/Apache-2.0) lit les `.osm.pbf` en Rust pur, décode les
blocs en parallèle (`par_map_reduce`, via `rayon`) et génère son code
protobuf sans `protoc`. Il est maintenu et utilisé largement. Il apporte une
trentaine de crates transitives (`protobuf`, `rayon`, `flate2`, `memmap2`…),
seulement dans `routefr-osm` : le cœur reste sans dépendance (D11).
Alternatives : `osmpbfreader`, équivalent pour notre usage (rien de décisif
ne les départage), et `fast-osmpbf`, trop récent pour s'y fier. L'import lit le
fichier deux fois (voies, puis nœuds utiles) ; le résultat ne dépend pas de
l'ordre de décodage (voies triées par identifiant OSM).

## D14 — Fichier de graphe : format binaire maison — adoptée

Un fichier `.graph` contient le graphe CSR par nœuds, les coordonnées des
nœuds (entiers en 1e-7 degré, la précision d'OSM), la géométrie des arêtes,
stockée une fois par tronçon et partagée par ses deux sens, et depuis la
version 2 le graphe des virages (CSR des états et des virages, arête et
rôle de chaque état, voir D5). La version 3 ajoute ce qu'il faut pour
accrocher un point au milieu d'un tronçon (temps, pénalités et distance à
chaque point de géométrie, pénalités aux extrémités, voir D16) et la
contraction hierarchy (rang de chaque état, arêtes et raccourcis, voir D4).
Pour les Alpes-Maritimes, le fichier passe de 12 à 37 Mo (10 Mo de coûts
le long des tronçons, 15 Mo de CH). Tout est en
little-endian, précédé d'un en-tête (signature, version) et suivi d'une
somme de contrôle FNV-1a 64 bits. Le format est décrit dans
`routefr-osm/src/road_graph.rs`. Pas de dépendance de sérialisation : le
format est simple, stable, lisible depuis d'autres langages, et se charge en
une lecture. Toute évolution incrémente la version ; un fichier d'une autre
version est refusé, on réimporte. La version 4 (P6, D21) ajoute l'index de
rattachement et remplace FNV-1a par une somme de contrôle plus rapide, la
version 5 les ferries (D23). La version 6 (0.2.0, D28) range les mêmes
données plus serré.

## D15 — Plus grande composante fortement connexe — adoptée

L'import ne garde que la plus grande composante fortement connexe, mesurée
en nœuds routiers (intersections et points de géométrie). Le reste (sens
uniques qui sortent de l'extrait, zones derrière une barrière ou une voie
privée) ne permet pas de faire l'aller et le retour. Ainsi tout trajet entre
deux nœuds du graphe existe, ce que les matrices supposent.

Le graphe des virages (D5) applique la même règle à ses états, après le
filtrage des nœuds : un virage interdit peut encore isoler un tronçon. Il
garde en plus, avec leur rôle, les états qui mènent à sa plus grande
composante sans en venir (départ seulement) et ceux qui en viennent sans y
mener (arrivée seulement). La garantie devient : de tout point de départ
possible à tout point d'arrivée possible, il existe un trajet.

## D16 — Accrochage au réseau : `rstar`, segments, projection conforme — adoptée (index remplacé par D21, puis D28)

**Index.** *Remplacé en P6 par un R-tree compact maison, rangé dans le
fichier du graphe (D21) ; la géométrie, les coûts partiels et les points sur
un nœud ci-dessous restent valables.* `rstar` (0.14, MIT/Apache-2.0) : R-tree chargé en bloc, avec un
itérateur des plus proches voisins dans l'ordre, qui permet de passer les
tronçons inutilisables pour le rôle demandé (départ ou arrivée, D15). Il
apporte quatre petites crates (`heapless`, `num-traits`, `ordered-float`,
`smallvec`) et leurs dépendances, seulement dans `routefr-osm`. Alternatives
écartées : `kiddo` indexe des points, pas des segments ; une grille maison
demande un réglage selon la densité (Paris contre la Lozère). L'index est
reconstruit au chargement, pas stocké : 0,4 s pour les Alpes-Maritimes,
avec l'état des requêtes.

**Géométrie.** On indexe chaque segment de chaque tronçon en Mercator
sphérique : la projection est conforme, donc autour d'un point les distances
sont dilatées du même facteur dans toutes les directions, et le segment le
plus proche en projection est le plus proche sur le terrain. La position le
long du segment est mesurée au sol (les temps et distances lui sont
proportionnels).

**Coûts partiels.** Un point accroché coupe une arête en deux parties dont
les coûts s'additionnent exactement. Le temps est interpolé sur le segment,
mais les pénalités de nœud (feux, barrières…) restent là où sont les nœuds :
un point juste avant une barrière la paie s'il part vers elle, pas s'il
arrive de l'autre côté. Pour cela le fichier stocke, à chaque point de
géométrie, le temps depuis le début du tronçon dans chaque sens et la
pénalité payée en le franchissant (D14). Un trajet part des états des deux
sens du tronçon de départ (s'ils existent) et arrive sur ceux du tronçon
d'arrivée ; départ et arrivée sur la même arête sont traités à part (voir
`routefr-osm/src/route.rs`). Une pénalité située exactement au point
accroché est payée par la partie d'avant : comme sur le graphe des virages,
un trajet paie le nœud où il arrive, pas celui d'où il part.

**Points sur un nœud.** Un point accroché à moins de 1 m d'une intersection
ou d'un cul-de-sac est déplacé dessus : le trajet part alors de toutes les
arêtes qui quittent ce nœud, ou arrive par toutes celles qui y entrent, sans
virage à payer là. Sans cela, un point posé sur un giratoire ou au bout d'un
sens unique était rattaché à l'un des tronçons qui s'y touchent, au gré de
l'index, et le trajet devait passer par ce tronçon (à Monaco, 178 s au lieu
de 78 s pour une paire ; OSRM : 77 s). Les points de géométrie
intermédiaires ne sont pas concernés : un seul tronçon y passe.

## D17 — Matrices : algorithme à seaux sur la CH du graphe des virages — adoptée (seaux revus en D28, recherches en D29)

**Algorithme** (`routefr-core/src/matrix.rs`). Chaque cible lance une
recherche montante arrière et dépose, à chaque nœud atteint, une entrée
(cible, coût) dans le *seau* de ce nœud ; chaque source lance ensuite une
recherche montante avant et, à chaque nœud atteint, lit son seau. C'est la
méthode classique sur les CH (celle de la `table` d'OSRM) : le coût d'une
matrice n × m est celui de n + m demi-recherches, plus la lecture des
seaux. Les recherches vont jusqu'au bout (les espaces de recherche montants
sont petits) et pratiquent le *stall-on-demand* : un nœud qu'une arête
venue d'un nœud de rang supérieur atteint strictement moins cher n'est ni
étendu ni utilisé. L'inégalité stricte garantit qu'un nœud atteint à son
vrai coût n'est jamais arrêté, donc que les égalités de coût (fréquentes en
temps, puis distance) ne changent rien. Les sources et les cibles sont
réparties par blocs de 16 entre les threads de la bibliothèque standard
(`std::thread::scope`), sans dépendance (D11).

**Points rattachés** (`Router::matrix`). Chaque source entre avec ses états
de départ et leur coût initial, chaque cible avec ses états d'arrivée et
leur coût final, exactement comme dans une requête A→B (D16) ; le décalage
propre à chaque cible est retiré de sa colonne. Seules les paires dont la
recherche A→B est montée autrement sont recalculées une par une : même
point (coût nul), points sur une même arête (arrivée devant ou derrière le
départ). Il y en a peu (la diagonale et les points voisins), et la matrice
est ainsi identique, cellule par cellule, aux requêtes A→B.

**Mémoire.** Chaque thread garde un tableau des coûts de la taille du
graphe des virages (8 octets par état), et les seaux tiennent environ 12
octets par nœud atteint par cible. Pour la France entière, le tableau par
thread sera à revoir (table de hachage ou marquage par génération), avec la
mémoire de l'import (P6).

## D18 — Isochrones : Dijkstra borné, temps sur une grille, contours — adoptée (calcul revu en D28)

**Ce qui est atteint** (`Router::reach`). Un Dijkstra sur le graphe des
virages (pas sur la CH), lancé depuis les états de départ du point rattaché
comme une requête A→B (D16) et arrêté dès que le plus petit coût en file
dépasse la limite. Le coût d'un état est le temps jusqu'au bout de son
arête ; chaque état atteint donne, par ses virages, l'heure d'entrée dans
les arêtes suivantes, même celles qu'on ne finit pas avant la limite. On en
tire, pour chaque arête atteinte, la partie atteinte et le temps à son
début, d'où le temps en n'importe quel point de route (`Router::time_at`) :
c'est celui du trajet A→B vers ce point, vérifié sur réseaux aléatoires et
sur données réelles. Le Dijkstra borné reste rapide à l'échelle d'un
département (voir `SUIVI.md`). PHAST, essayé ensuite, donne le même
résultat et allait plus vite pour les limites longues (D19) ; il a été
retiré en 0.2.0, comme la file à tas de ce Dijkstra (D28).

**Polygones** (`isochrone.rs`, `contour.rs`). La feuille de route prévoyait
une enveloppe concave des nœuds atteints. On fait autrement :

- les routes atteintes sont échantillonnées tous les demi-carreaux d'une
  grille (100 m par défaut), sur une carte plane autour du point ;
- chaque sommet de la grille prend le temps du plus rapide échantillon à
  moins de deux carreaux ;
- les polygones d'une limite entourent les sommets dont le temps est dans
  la limite (*marching squares*, frontières interpolées entre sommets,
  trous et morceaux séparés compris).

Raisons :

- **Garanties vérifiables.** Tout point de route atteint dans la limite est
  dans le polygone, et tout point du polygone est à moins de 2 + √2
  carreaux (340 m par défaut) d'une route atteinte dans la limite. Les deux
  sont testés sur des réseaux aléatoires. Une enveloppe concave dépend d'un
  paramètre de longueur sans garantie de ce genre : elle peut englober une
  vallée non atteinte, ou couper une route atteinte.
- **Une recherche, plusieurs limites.** La grille sert à toutes les limites
  (15, 30 et 60 min se tracent depuis une seule recherche à 60 min).
- **Sans dépendance.** Une enveloppe concave correcte demande une
  triangulation de Delaunay (une crate de plus ou du code délicat) ; la
  grille et les contours tiennent en 300 lignes simples.
- **Pratique courante.** Valhalla trace ses isochrones de la même façon
  (grille de temps puis contours) ; GraphHopper aussi, sur une
  triangulation.

Conséquence assumée : les polygones suivent les routes. Entre des routes
distantes de plus de 500 m environ (forêts, montagne), ils laissent des
trous ; en ville, ils sont pleins. C'est fidèle à ce qui est atteint en
voiture. Pour l'optimisation (savoir si un client est à moins de 15 min),
il vaut mieux rattacher le client au réseau et lire son temps
(`time_at`) que tester son appartenance au polygone. Si un rendu plus lisse
est demandé (API, P5), on pourra boucher les petits trous ou élargir le
rayon, sans toucher au calcul des temps.

## D19 — PHAST : essayé, gardé en option pour les isochrones longues — retirée en 0.2.0 (D28)

*Le Dijkstra borné de la 0.2.0 va plus vite que PHAST à toutes les durées,
sur le graphe qui lui était le plus favorable ; PHAST et son option ont été
retirés (D28). Le texte ci-dessous est celui de la 0.1.0.*

**Ce que c'est** (`routefr-core/src/phast.rs`). PHAST (Delling, Goldberg,
Nowatzyk et Werneck, 2011) donne le coût d'une source vers tous les nœuds
sur la CH : une recherche montante depuis la source, puis un seul passage
sur tous les nœuds, du rang le plus haut au plus bas, où chaque nœud prend
le meilleur de son coût et de ceux des nœuds plus hauts reliés à lui. Les
nœuds sont renumérotés dans l'ordre du passage et les arêtes descendantes
rangées dans le même ordre, pour lire la mémoire à la suite : 12 octets
par arête descendante et 28 par nœud (recherche montante comprise). Testé
contre le Dijkstra de référence sur 1 000 graphes aléatoires ;
`Router::reach_with` donne exactement le même résultat avec PHAST qu'avec
le Dijkstra borné.

**Mesures** (recherche seule, depuis le tronçon de chaque point ; médiane,
en ms ; détail dans `SUIVI.md`)

| | 15 min | 30 min | 60 min |
|---|---|---|---|
| Alpes-Maritimes (149 000 états) : Dijkstra borné / PHAST | 0,4 / 0,9 | 2,8 / 0,9 | 11,2 / 0,9 |
| Île-de-France (948 000 états) : Dijkstra borné / PHAST | 2,4 / 6,6 | 20,5 / 6,4 | 82 / 6,4 |

PHAST balaie tout le graphe à chaque fois, en 6 à 7 ns par état : son
temps ne dépend ni de la source ni de la limite. Le Dijkstra borné ne
traite que la zone atteinte, mais environ 15 fois plus cher par état (tas,
accès dispersés : 90 à 120 ns). PHAST gagne dès que la zone dépasse 5 à
7 % du graphe : dès 30 min en Île-de-France (3 fois plus rapide), 13 fois
plus rapide à 60 min ; il perd sur les petites zones (15 min : 2,7 fois
plus lent en Île-de-France).

**Décision.** PHAST est gardé comme option (`ReachSearch::Phast`), le
Dijkstra borné reste la méthode par défaut :

- **Le gain se dilue dans l'isochrone.** À 60 min en Île-de-France,
  l'isochrone complète prend environ 630 ms, dont 475 ms de grille ; PHAST
  en retire 67 ms (10 %). Il ne vaudra vraiment le coup qu'une fois la
  grille accélérée.
- **Il ne passe pas à l'échelle de la France tel quel.** Son coût suit la
  taille de tout le graphe, et sa mémoire aussi (environ 50 Mo de plus en
  Île-de-France) : sur un graphe dix fois plus grand,
  chaque isochrone paierait de l'ordre de 65 ms même à 5 min, alors que le
  Dijkstra borné reste local. Pour la France, il faudrait le restreindre à
  la zone utile (RPHAST, ou un découpage du graphe comme isoPHAST) : à
  reconsidérer en P6 si les isochrones longues comptent.
- **Choix automatique possible plus tard.** L'API (P5) pourra choisir PHAST
  pour les limites longues sur un graphe régional, les deux méthodes
  donnant exactement le même résultat.

## D20 — API HTTP : axum, un graphe par processus, une réserve de routeurs — adoptée (écritures sous macOS en D30)

**Dépendances** (crate `routefr-server` seulement ; le cœur et
`routefr-osm` n'en ont pas de nouvelle, D11 tient) :

- `axum` 0.8, sans ses fonctions par défaut (HTTP/1, JSON, paramètres de
  requête) : prévu par la feuille de route, c'est le cadre HTTP le plus
  répandu sur tokio, maintenu par l'équipe de tokio, et ses gestionnaires
  sont de simples fonctions `async` ;
- `tokio` : exécuteur multi-thread, réseau, signaux (arrêt propre par
  Ctrl-C) ;
- `serde` et `serde_json` : lecture des corps JSON et des paramètres, petites
  réponses. Les grandes réponses (matrices, isochrones) sont écrites à la
  main, comme dans la commande ;
- `tower`, pour les tests seulement : appel direct de l'application, sans
  réseau.

`Cargo.lock` passe de 72 à 114 crates.

**Forme de l'API.**

- **Positions longitude d'abord partout** : `lon,lat` dans les URL,
  `[lon, lat]` en JSON, comme GeoJSON (que les sorties suivent déjà) et
  OSRM. Une seule règle dans toute l'API ; seule la ligne de commande
  garde `lat,lon`, l'ordre d'une position copiée d'une carte. Contre les
  inversions, un point à plus de `--max-snap-m` d'une route (5 km par
  défaut) est refusé (`TooFar`) : une position française inversée tombe à
  des milliers de kilomètres.
- Unités du projet, en entiers : `duration_ms`, `distance_m`.
- **Mêmes sorties que la commande, à l'octet près** : le module
  `routefr_osm::output` est partagé (JSON des matrices, GeoJSON des
  isochrones, polyline6), et `Accept: application/octet-stream` donne le
  format binaire des matrices (D6).
- Erreurs en JSON, `{"code", "message"}` : `InvalidInput` (400 ; 415 ou
  422 pour un corps JSON illisible), `TooFar` (400), `NoRoute` (404),
  `TooBig` (413), `Internal` (500).
- `Server-Timing: compute;dur=<ms>` sur chaque réponse : le temps de calcul
  seul, sans le réseau ni l'attente. (La 0.1.0 y ajoutait la recherche
  utilisée par les isochrones.)
- Limites réglables au lancement : taille des matrices (25 millions de
  cellules), distance de rattachement (5 km), durée des isochrones
  (120 min), maille minimale (50 m, qui borne la taille de la grille).

**Concurrence.** Un `Router` garde son espace de recherche (des tableaux
de la taille du graphe ; depuis D22, des tables qui grandissent selon la
recherche) d'une requête à l'autre, et ne sert qu'une requête à la fois. Ce qui ne change jamais est donc sorti dans un `RouterIndex`
partagé : index de rattachement, graphe des virages inversé, arêtes
entrantes de chaque nœud. Il est construit une fois (1,4 s en
Île-de-France). Les calculs tournent hors des threads asynchrones
(`spawn_blocking`), sur une réserve de routeurs : au plus `--workers`
requêtes à la fois (un sémaphore, un par cœur par défaut), chaque routeur
étant créé à la première demande puis réutilisé. Les isochrones ont en
plus leur propre limite (`--isochrones`, D22). Une matrice utilise en
plus ses propres threads (`--matrix-threads`). Le graphe est chargé une
fois et gardé jusqu'à la fin du processus (`&'static`), ce qui épargne des
durées de vie dans tout le serveur.

Écarté : un routeur par requête (allouer des tableaux de la taille du
graphe à chaque fois) ; un seul routeur derrière un verrou (les requêtes
attendraient en file) ; un routeur par thread (`thread_local`), les
threads bloquants de tokio étant nombreux et éphémères.

**Page de contrôle** (`GET /`, incluse dans le binaire) : Leaflet 1.9.4
chargé depuis unpkg, vérifié par ses empreintes SRI, et tuiles de
tile.openstreetmap.org. C'est le choix de l'utilisateur : rien n'est
téléchargé dans le projet, l'usage est léger (débogage) et l'attribution
est affichée. Trois modes : trajet, isochrone, rattachement, avec des
points que l'on déplace à la souris.

## D21 — France entière : import économe, contraction parallèle, démarrage rapide — adoptée (P6 ; index et chargement revus en D28)

**Mémoire de l'import.** La première mesure en Île-de-France donnait
1,3 Go de pic : extrapolé à la France (19 fois plus d'états), environ
20 Go, pour une machine de 16 Go. Ce qui a été changé, du plus rentable
au moins rentable (mesures en Île-de-France, tas vivant relevé avec
`heap`, car sous macOS la mémoire résidente garde les blocs libérés) :

- **Tronçons en arène** : une tête de taille fixe par tronçon et deux
  tableaux à plat pour les points intermédiaires et leurs coûts, au lieu
  de deux `Vec` par tronçon. Tas vivant à la compaction : 456 → 247 Mo.
- **Lecture du PBF** : les positions des nœuds sont rangées directement
  à leur place (tableau d'`AtomicU64`, rempli en parallèle) ; seuls les
  nœuds porteurs d'une règle (barrière, feu…) sont gardés à part.
- **Construction par étapes** : `prepare_road_graph`, puis les données
  OSM sont libérées avant la contraction (`Prepared::contract`) ; chaque
  structure intermédiaire est libérée dès qu'elle ne sert plus.
- **Contraction** : listes d'arcs à la taille exacte, pas de liste globale
  des arêtes, place réservée d'avance pour les raccourcis.
- **Écriture et lecture du fichier en flux**, sans copie complète en
  mémoire.

Pic de mémoire résidente en Île-de-France : 1 290 → 744 Mo (664 Mo avec
la contraction parallèle). France : 6,9 Go au pire, à la première minute
(compaction), puis 3 à 5 Go pendant la contraction, sans swap.

**Contraction parallèle** (`routefr-core/src/ch.rs`). Par tours : chaque
tour prend les nœuds dont la clé (priorité, puis identifiant mélangé par
une bijection, pour que les égalités ne suivent pas la numérotation) est
plus petite que celle de tous les nœuds à deux arcs ou moins. Deux nœuds
d'un même tour ne sont donc jamais voisins. Leurs raccourcis sont
calculés en parallèle sur le graphe tel que le tour le trouve, chaque
recherche de témoin évitant **tous** les nœuds du tour : un témoin vit
alors dans le graphe tel qu'il sera après le tour, et le résultat est
juste sans autre précaution. Les raccourcis sont ajoutés dans un ordre
fixe, puis les priorités des voisins recalculées en parallèle. Le
résultat ne dépend pas du nombre de threads (testé : 1 et 4 threads sur
une grille, 1 et 8 sur l'Île-de-France, fichiers identiques à l'octet).
Threads de la bibliothèque standard (`std::thread::scope`), sans
dépendance (D11).

- Les coûts provisoires des recherches de témoins sont dans une petite
  table de hachage par thread, vidée en temps constant : un tableau de la
  taille du graphe coûterait 143 Mo par thread en France, et il est même
  un peu plus lent (import de l'Île-de-France en 16,3 s contre 15,0 s).
- Qualité : en Île-de-France, 4 194 883 arêtes contre 4 187 574 en
  séquentiel (+0,17 %) ; en France, 83 000 327 contre 82 883 688
  (+0,14 %). Matrices 1 500 × 1 500 identiques à l'octet, trajets France
  de test identiques.
- Temps de contraction : Île-de-France 43,5 → 14,1 s ; France 14 min
  53 s → 5 min 35 s (import complet : 16 min 25 s → 7 min 10 s). Sur
  8 cœurs, environ 3 fois plus vite : les derniers tours ne portent que
  quelques nœuds, très connectés.

**Démarrage du serveur** (format de fichier 4, D14) :

- **Somme de contrôle** : quatre voies indépendantes qui mélangent chacune
  un mot de 8 octets par bloc de 32 (multiplication et rotation,
  bijectives : un mot changé change toujours sa voie), au lieu de FNV-1a
  octet par octet (1 Go/s au mieux). Elle détecte un fichier abîmé, pas
  une falsification.
- **Index de rattachement rangé dans le fichier** : construit à l'import
  (segments dans l'ordre de l'arbre et boîtes des nœuds), relu et vérifié
  au chargement (chaque segment une fois, nombre et validité des boîtes ;
  que chaque boîte contienne bien son contenu n'est pas revérifié, ce qui
  coûterait autant que de reconstruire l'index). Fichier de
  l'Île-de-France : 205 → 234 Mo ; France : 4,32 → 5,03 Go.
- **Listes montantes et descendantes de la CH par comptage**, au lieu
  d'un `Vec` par nœud (36 millions de petites allocations en France).

Île-de-France : chargement 0,66 → 0,26 s, index 0,36 → 0,03 s. France :
24,5 s → 10 s (chargement 8,8 s, index 1 s), et 6,5 Go en mémoire au
repos au lieu de 6,8.

**Index de rattachement maison** (remplace `rstar`, D16) : R-tree compact
et figé, segments triés le long d'une courbe de Hilbert, 4 entrées par
nœud, boîtes en `f32` arrondies vers l'extérieur (une distance à une
boîte reste un minorant, la recherche reste exacte). Environ 13 octets par
segment, contre environ 200 Mo pour `rstar` en Île-de-France. Rattacher
3 000 points prend 12,4 ms au lieu de 9,0 ms. Les matrices sont
identiques à l'octet sur 1 500 points tirés au hasard hors des routes et
1 000 sur les routes. Le retrait de `rstar` enlève 8 crates de
`Cargo.lock` (114 → 106).

**Comparaison avec OSRM sur la France.** `osrm-extract` garde tous les
chemins et nœuds du fichier : sur l'extrait France complet (5,1 Go), il
dépasse les 12,5 Go donnés à Docker, et même avec toutes les routes et
seulement elles (chemins piétons compris), il s'enlise à la limite.
`scripts/filter_roads.py` ne garde que ce que les deux profils voiture
peuvent lire : types de route de leurs tables de vitesses, toute autre
route portant une étiquette d'accès, ferries, navettes ferroviaires,
interdictions de tourner, et les nœuds de tout cela avec leurs
étiquettes (France : 5,14 Go → 716 Mo). Vérifié : même graphe routefr à
l'octet sur Monaco, les Alpes-Maritimes et la France, mêmes trajets OSRM
(temps et distance) sur les 1 000 paires des Alpes-Maritimes. Il utilise
**pyosmium** (paquet PyPI `osmium` 4.4.0, licence BSD-2, sans autre
dépendance Python), installé à part dans `data/tools/pyosmium` (hors
git) : un outil de comparaison, pas une dépendance du projet. Écartés :
`osmium-tool` par Homebrew, qui aurait mis à jour `boost` sur la machine
(accepté ensuite pour OSRM, voir plus bas) ; un filtre en Rust, qui
demanderait d'écrire du PBF.

Même filtré, l'extrait France ne passe pas dans Docker : `osrm-extract`
s'enlise à 90 % de son graphe des virages (swap de la machine virtuelle
plein, 853 Go relus du disque). Le passage à MLD
n'y aurait rien changé, l'étape étant avant la contraction. **OSRM tourne
donc hors de Docker** pour la France, installé par Homebrew
(`osrm-backend` 26.11.0, la version de l'image, profils standard
identiques ; choix de l'utilisateur, qui accepte la mise à jour de
`boost`, l'ancienne version restant installée à côté). Avec
`OSRM_NATIVE=1`, `compare_osrm.sh` et `bench_table.sh` l'utilisent après
avoir vérifié sa version ; nos profils trouvent les profils standard par
`OSRM_PROFILES`. Natif et Docker donnent les mêmes valeurs sur les 1 000
paires des Alpes-Maritimes (deux temps diffèrent de 0,1 s, un arrondi).
Sur la France, sans machine virtuelle, l'extraction prend 15 min 27 s
avec 10,1 Go au plus (macOS compresse et pagine le reste).

## D22 — État des recherches clairsemé, isochrones bornées en nombre — adoptée (après P6 ; isochrones revues en D28)

**Problème** (mesuré en P6 sur la France). Les recherches gardaient leur
état dans des tableaux à la taille du graphe (17,9 millions d'états) :
environ 390 Mo par routeur du serveur, 550 Mo de plus par isochrone
longue (Dijkstra borné), soit 14,0 Go d'empreinte au pire sur une
machine de 16 Go (8 routeurs, 8 isochrones de 60 min à la fois). Les
matrices allouaient en plus cet état à chaque appel et pour chaque
thread : 0,34 s pour 100 × 100 sur 8 threads, presque tout en
allocation.

**Choix.** `routefr_core::IdMap` : une table de hachage à adressage
ouvert (sondage linéaire, au plus à moitié pleine, hachage de
Fibonacci), vidée en temps constant en changeant le numéro qui marque
ses cases vivantes, et qui reprend sa taille initiale (1 024 cases)
quand on la vide après une recherche qui l'a fait grandir au-delà d'un
million de cases. Elle porte l'état de la recherche CH (les deux sens),
des recherches montantes des matrices et de PHAST, du Dijkstra borné des
isochrones et des témoins de la contraction (qui avaient déjà la leur,
D21). Le routeur ne garde plus rien d'une isochrone : son état est créé
à chaque appel et rendu à la fin. Sans dépendance (D11).

**Isochrones à la fois** : `--isochrones` (par défaut la moitié des
cœurs, 4 sur 8 ; au plus `--workers`). C'est un second sémaphore, pris
avant celui des routeurs : une isochrone qui attend son tour n'occupe
pas un routeur, et les trajets et matrices passent pendant ce temps.
Avec l'état clairsemé, la mémoire n'impose plus la limite (8 isochrones
de 120 min à la fois : 9,9 Go d'empreinte en France, graphe compris) ;
elle sert à garder des routeurs pour les trajets et les matrices. Le
quart des cœurs, essayé d'abord, divisait par deux le débit des
isochrones longues ; la moitié en garde 80 % (mesures dans `SUIVI.md`).

**Mesures** (commandes `check`, `matrix` et `isochrone`, les deux
binaires l'un après l'autre sur le même graphe ; médianes)

| | Île-de-France, avant | après | France, avant | après |
|---|---|---|---|---|
| CH, coût seul | 0,335 ms | 0,385 ms | 3,39 ms (p99 40) | **1,84 ms (p99 3,8)** |
| CH, trajet complet | 0,223 ms | 0,265 ms | 1,90 ms | 2,32 ms |
| matrice 100 × 100, 1 thread | 9,1 ms | 11,8 ms | 186 ms | **105 ms** |
| matrice 100 × 100, 8 threads | 5,1 ms | **3,3 ms** | 343 ms | **43 ms** |
| matrice 1 000 × 1 000, 1 thread | 92,7 ms | 132,9 ms | 579 ms | **408 ms** |
| matrice 1 000 × 1 000, 8 threads | 21,3 ms | 24,4 ms | 458 ms | **120 ms** |
| isochrone 60 min, Dijkstra borné | 143 ms | 284 ms | 97 ms | 157 ms |
| isochrone 60 min, au total | 658 ms | 798 ms | 588 ms | 648 ms |

- Sur la France, la cible du projet, les matrices et le coût seul (ce
  dont se sert l'optimisation) gagnent nettement, et la mémoire ne suit
  plus la taille du graphe (voir `SUIVI.md`).
- **Contrepartie** : sur un graphe régional, où les tableaux tenaient
  en cache, le hachage disperse des états voisins dans le graphe, que
  les tableaux rangeaient côte à côte. Le Dijkstra borné va deux fois
  moins vite, une matrice sur un thread perd 40 %, la CH 15 %.
- **Essayé et écarté** : hacher par blocs de 16 identifiants consécutifs
  (plus lent encore : Dijkstra borné à 434 ms) ; dimensionner la table
  d'avance (3 % de gain : ce n'est pas la croissance qui coûte) ; une
  table directe, indexée par identifiant, pour les graphes de moins de
  2 millions d'états (Dijkstra borné à 235 ms seulement, et une petite
  matrice trois fois plus lente à cause du remplissage à chaque appel).

## D23 — Ferries et navettes ferroviaires : comme OSRM, avec autorisation explicite pour les voitures — adoptée (avant P7)

**Problème.** Sans ferries, la Corse et les îles sans pont ne tiennent pas
au reste du réseau : la plus grande composante les écartait (97,73 % des
nœuds routiers gardés en France). Sur le continent même, les bacs
manquaient (Le Verdon – Royan, Blaye – Lamarque, bacs de Seine, de Loire,
du Rhône, du Rhin) : c'était le plus gros des écarts avec OSRM sur la
France (5,37 % sur un trajet, 1 049 cellules sur 1 000 000 d'une matrice
autour d'un seul point).

**Profil.** `route=ferry` et `route=shuttle_train` (y compris sur un
chemin qui porte aussi `highway`), comme OSRM :

- **Durée** : l'étiquette `duration` donne le temps de traversée, sous les
  formes que lit OSRM : minutes (`25`), `hh:mm`, `hh:mm:ss` ou ISO 8601
  (`PT1H30M`) ; au moins 1 s. Sans durée lisible : 5 km/h pour un ferry,
  10 km/h pour une navette ferroviaire. La durée est répartie le long du
  chemin selon la longueur ; OSRM la répartit à parts égales entre les
  segments, ce qui donne le même total pour une traversée entière, la
  seule possible puisqu'on ne part pas d'un ferry.
- **Sens uniques et gabarit** comme pour une route.
- **Accès : autorisation explicite** (`motorcar` ou `motor_vehicle`), comme
  pour les types de route inconnus (D12). OSRM prend tout ferry qui n'est
  pas fermé aux voitures. Dans l'extrait France, sur 484 ferries : 88
  ouverts explicitement aux voitures (73 avec une durée), 281 fermés, 113
  sans indication, 2 ouverts par `access=yes` seulement. Les 113 sont
  presque tous des bateaux de passagers (navettes de Disneyland,
  Île-aux-Moines, Porquerolles, lac d'Annecy, Port-Navalo – Locmariaquer),
  les deux `access=yes` aussi (Port-Navalo – Belle-Île, bac à chaîne de
  Mansle). Ce qu'on perd : quelques lignes pour voitures non étiquetées
  (Marseille – Propriano, Marseille – L'Île-Rousse), que d'autres lignes
  vers les mêmes ports remplacent. Le profil OSRM `aligned` des
  comparaisons applique la même règle.

**Graphe.**

- **Virages** : monter sur un ferry ou en descendre est un virage, coûté
  selon l'angle même là où deux routes seulement se rencontrent, comme le
  changement de mode d'OSRM ; sans le surcoût de la circulation en sens
  inverse, réservé aux vrais carrefours.
- Un tronçon de ferry n'est jamais fusionné avec une route. Le fichier
  (version 5) garde la liste triée des tronçons de ferry : 78 en France.
- **Rattachement** : jamais sur un ferry (OSRM : `is_startpoint` faux) ;
  l'index de rattachement ne les contient pas.
- **Isochrones** : un ferry atteint son débarcadère, pas l'eau qu'il
  traverse.
- **Ports étrangers** : une ligne aller-retour vers un port sans route
  (Portsmouth, Rosslare, Livorno, Santa Teresa…) est une impasse à double
  sens, gardée par la composante comme toute impasse. Ces ports ne
  donnent aucun raccourci (le détour est toujours plus long que la
  route), on ne s'y rattache pas, et l'emprise annoncée par le serveur
  (`bbox` de `/info`) ne compte que les routes.

**Résultat** (France, 1 000 trajets contre OSRM `aligned` préparé avec
la même règle d'accès) : écart de temps maximal 5,37 → 0,39 %, aucun
trajet au-delà de 5 % ; 890 trajets identiques (880 avant). Les 7
trajets qui partent de Corse ou y arrivent (11,7 à 19,3 h, traversée
comprise) sont à moins de 0,03 % d'OSRM, par le même itinéraire. La plus
grande composante garde 98,66 % des nœuds routiers ; le fichier passe de
5,03 à 5,06 Go.

Limites : pas d'horaires ni d'attente au port (OSRM non plus) ; une
traversée de nuit compte la durée affichée (Marseille – Bastia, 13 h).

## D24 — Géocodage : un index d'adresses maison sur la BAN — adoptée (P7)

**Données.** La BAN au format addok d'adresse.data.gouv.fr (Licence
Ouverte 2.0) : une ligne JSON par commune, voie ou lieu-dit, les numéros
dans leur voie, avec l'importance que la BAN calcule. C'est la forme que
sert l'API de la BAN : voies et numéros déjà regroupés. L'outre-mer est
laissé de côté, comme dans le graphe (codes INSEE en 97 et 98).
2,42 millions d'entrées et 25,2 millions de numéros pour la France.

**Pourquoi pas `tantivy`** (D8). Un moteur généraliste traite des
documents longs et un vocabulaire ouvert. Ici les « documents » font une
dizaine de mots, le vocabulaire en compte 376 000, et ce qui compte est
propre aux adresses : lire le numéro en tête, le trouver dans la voie,
préférer le nom entier, la commune nommée, l'ordre des mots. Il aurait
fallu greffer ce classement sur le sien, avec plusieurs dizaines de
crates et un index en répertoire de segments. L'index maison tient en
un fichier chargé en 0,4 s, comme le graphe (D14).

**Index** (`routefr-geocode`).

- Les entrées sont rangées par importance décroissante, si bien que le
  début de la liste d'un mot donne ses entrées les plus importantes.
- Mots sans accents ni majuscules, abréviations développées des deux
  côtés (`av`, `bd`, `St`…).
- Pour chaque mot, la liste des entrées qui le contiennent ; pour chaque
  entrée, ses mots : ceux du nom, tous, puis une fois chacun ceux de la
  commune, de la commune déléguée et des codes postaux. Les mots du
  département sont exclus : `Haut-Rhin` faisait d'un « Traubach-le-Haut »
  un « Traubach-le-Bas ».
- Fautes de frappe : des clés de suppression (le mot, et le mot privé de
  chacune de ses lettres, hachés et triés). Une faute à partir de 4
  lettres, deux à partir de 8 (en partie), vérifiées par distance
  d'édition. Les codes postaux et les nombres doivent être exacts.
- Une grille de cellules de 0,01° range les numéros (et les voies et
  lieux-dits sans numéro) pour le géocodage inverse, cherché par anneaux
  jusqu'à 5 km. Il est testé contre un parcours de tous les points.

**Recherche.**

- Le numéro est lu en tête, suffixe compris (`12bis`, `12 b`,
  numérotation métrique `164216`). Une lecture ambiguë est essayée dans
  les deux sens : cinq chiffres (numéro ou code postal), une lettre
  isolée (suffixe, ou article de la voie : `15 A Loghja`, `1 l'Auseraie`).
- On part de la liste du mot le plus rare et on garde les entrées qui ont
  les mots suivants, tant qu'il en reste plus de 128. Les trois mots les
  plus rares servent tour à tour de départ.
- D'abord sans fautes ; avec fautes seulement si aucune entrée n'a tous
  les mots exacts et le numéro demandé.
- Score de 0 à 1 :
  - 0,6 × la part de la requête trouvée dans l'entrée, chaque mot pesé
    par sa rareté et par la qualité de sa correspondance (1 exact, 0,8
    à une faute, 0,6 à deux), chaque mot de la requête prenant son
    propre mot de l'entrée (« Route de Castellar, Castellar ») ;
  - 0,2 × la part du nom trouvée dans la requête, pour moitié ses mots
    voisins restés voisins (« route de Nice, Colomars ») ;
  - 0,1 × l'importance de la BAN ;
  - 0,1 si le numéro est dans la voie (0,9 pour `b` au lieu de `bis`, la
    moitié pour un autre suffixe), ou si aucun n'est demandé.
- Un numéro absent de la voie donne la voie, avec un score plus bas.

**Dépendances** (D11 concerne le cœur, pas ce crate) :

- `flate2`, pour lire la BAN compressée (1,3 Go au lieu de 6). Elle était
  déjà là par `osmpbf`, avec un décodeur en Rust pur.
- `serde` et `serde_json`, pour les lignes de la BAN. Le serveur s'en
  servait déjà.

**Résultats** (France, 5 000 numéros tirés au hasard, chacun écrit de
sept façons ; `routefr-geocode check`) :

- adresse retrouvée telle quelle dans 99,5 à 100 % des cas, avec fautes
  de frappe comprises ;
- 97,5 % sans commune : un code postal couvre souvent plusieurs communes
  qui ont chacune leur « Rue Principale » ;
- une recherche prend 0,02 ms en médiane, 13 ms au 99e centile (les
  fautes), 70 ms au plus ;
- l'index se construit en 22 s (3,4 Go au plus), pèse 804 Mo et se
  charge en 0,4 s.

**Limites.**

- Pas de lieux d'intérêt (gare, aéroport, mairie) : la BAN n'en a pas.
- Une adresse introuvable donne souvent un résultat de score bas plutôt
  qu'aucun : c'est à l'appelant de filtrer sur le score.
- Les fautes sur des mots courts qui en forment un autre (`Moulir` pour
  `Moulin`), les mots collés et les suffixes rares (`194local1`) restent
  mal lus.
- Le score n'est pas celui de l'API de la BAN : mêmes champs, autre
  classement.

## D25 — Publication : double licence, README anglais, image Docker — adoptée (P9 ; image revue en D28)

**Licence du code : MIT ou Apache 2.0, au choix** (choix de
l'utilisateur). C'est la convention de l'écosystème Rust : la plupart
des crates dont routefr dépend sont sous cette double licence, et
Apache 2.0 ajoute une clause de brevets. Les données gardent leurs
licences (ODbL pour OpenStreetMap, Licence Ouverte 2.0 pour la BAN),
décrites dans `docs/DONNEES.md` ; un graphe diffusé publiquement est une
base dérivée sous ODbL.

**Langue.** Le README d'accueil est en anglais, pour être lu au-delà de
la France ; il renvoie à `README.fr.md`. Le reste de la documentation
(guides, décisions, suivi) reste en français, comme le projet ; le code
et ses commentaires restent en anglais.

**Documentation du code.** `missing_docs` est un avertissement du
workspace, donc une erreur dans `scripts/check.sh`, qui construit aussi
la documentation avec `-D warnings` (liens cassés ou vers des éléments
privés). Aucune dépendance ajoutée.

**Image Docker.** Construction en deux étapes : `rust:1.100-slim-bookworm`
compile les binaires, `debian:bookworm-slim` les porte (126 Mo, dont
97 Mo pour Debian), sous un utilisateur sans droits, les données dans un
volume. *(Remplacé en 0.2.0 par une image `scratch`, D28.)* Une image `distroless` ou `scratch` gagnerait une centaine de
Mo, mais sans shell pour déboguer ni pour les commandes d'import ; la
taille des graphes (5 Go pour la France) rend ce gain négligeable. Le
serveur y écoute sur `0.0.0.0:8080` ; hors conteneur, il garde
`127.0.0.1` par défaut.

**Historique.** Le dépôt public (<https://github.com/robincwlabbe/routefr>)
part d'un seul commit, signé Robin LABBÉ avec l'adresse masquée que
fournit GitHub (`…@users.noreply.github.com`), plutôt que de
l'historique de développement, dont les commits portent une adresse
personnelle. Ce commit a été construit à part, sur une branche
orpheline, sans toucher aux branches de développement ; le `main` local
le suit depuis, et ces branches restent locales.


## D26 — Image publiée sur ghcr.io, sans données, pour amd64 et arm64 — adoptée (après P9)

**Registre : GitHub Container Registry** (`ghcr.io/robincwlabbe/routefr`).
Le dépôt est sur GitHub : la CI publie avec le jeton qu'elle reçoit
(`GITHUB_TOKEN`), sans compte ni secret à créer, l'image est rattachée au
dépôt, et une image publique se télécharge sans connexion. Docker Hub
demanderait un compte de plus et un jeton rangé dans les secrets du
dépôt.

**Quand : à chaque tag `vX.Y.Z`** (`.github/workflows/release.yml`),
après avoir vérifié que le tag est la version des crates ; étiquettes
`X.Y.Z`, `X.Y` et `latest`. Rien n'est publié à chaque envoi sur
`main` : la CI y construit et teste déjà l'image, sans la publier.

**Deux plateformes, chacune sur sa machine.** linux/amd64, la plupart
des serveurs, et linux/arm64 (serveurs ARM, Mac). Chaque image est
compilée sur une machine GitHub de son architecture, gratuite pour un
dépôt public : compiler du Rust sous émulation (QEMU) serait beaucoup
plus lent. Les deux sont réunies sous les mêmes étiquettes, puis lancées
chacune sur sa plateforme. Actions utilisées : celles de Docker
(`setup-buildx`, `login`, `build-push`, `metadata`), et
`upload-artifact` / `download-artifact` pour passer les empreintes d'un
job à l'autre.

**Sans données.** Le graphe et l'index restent dans un volume. Les
fichiers sont les mêmes sur x86-64 et ARM (écrits en petit-boutiste) :
on peut préparer le graphe sur une machine qui tient l'import et le
copier sur le serveur. Une image « France prête à l'emploi » est
possible (environ 6 Go, 3 Go compressés d'après un échantillon), mais
ses données seraient figées à la date de l'extrait, le graphe y serait
diffusé sous ODbL, et une machine gratuite de la CI ne peut pas la
construire (14 Go de disque, quand l'extrait, le graphe, la BAN et
l'index en prennent déjà plus de 12). Elle reste une option de la
feuille de route.

## D27 — Visuels du README : SVG écrits à la main, cartes par Chrome sans fenêtre — adoptée

**Graphiques des bancs en SVG**, écrits par `scripts/readme_visuals.py`
avec la seule bibliothèque standard de Python, plutôt qu'avec matplotlib :
aucune dépendance de plus, des fichiers de quelques Ko que GitHub affiche
nets à toute taille, et la main sur chaque trait (barres fines, valeurs
au bout, grille discrète, couleurs vérifiées pour les daltoniens). Une
version anglaise et une française, pour les deux README. Les temps sont
recopiés de `docs/PERFORMANCES.md` ; les écarts avec OSRM viennent des
1 000 trajets de `compare_osrm.sh`.

**Cartes des réponses de l'API** : une page Leaflet par carte, avec la
réponse du serveur dedans, photographiée par Chrome sans fenêtre
(`--headless`), sur les tuiles d'OpenStreetMap passées en gris pour que
le tracé ressorte. Ce sont de vraies réponses (`/route`, `/isochrone`,
et les tournées de `tournees.py`), sur le graphe de la France. Les
tuiles ont leur mention dans l'image. WebP de 1 600 pixels de large,
qualité 80 (0,17 à 0,20 Mo par carte), plutôt que le JPEG d'abord choisi
(0,64 à 0,75 Mo) ou le PNG (3 Mo), par `cwebp` (libwebp). Chrome et
`cwebp` ne sont pas des dépendances du projet : seulement de ce script, à
lancer à la main.

## D28 — Version 0.2.0 : mêmes réponses, moins de mémoire, plus vite — adoptée

**Démarche.** Une relecture critique de la 0.1.0 (temps, mémoire, taille
des fichiers et de l'image) a donné trois lots, chacun mis au point dans
une copie du projet et accepté seulement si toutes les réponses restaient
identiques à l'octet près : 1 000 trajets avec et sans géométrie, matrices
de 1 × 1 à 5 000 × 5 000, 12 isochrones, en Île-de-France et sur la
France. Les chiffres avant et après sont dans le
[`CHANGELOG`](../CHANGELOG.md), le détail dans `SUIVI.md`. Aucune
dépendance ajoutée.

**Hiérarchie de contraction** (`routefr-core/src/ch.rs`). La 0.1.0 gardait
une table d'arêtes et, à part, des listes de numéros d'arêtes par nœud :
chaque arête lue coûtait deux accès dispersés. Les nœuds sont maintenant
renumérotés par *position* (le rang le plus haut d'abord) et chaque arête
est rangée une fois, dans la liste de son extrémité la plus basse, en 16
octets : l'autre extrémité, le temps, la distance et le nœud qu'un
raccourci enjambe. Les deux moitiés d'un raccourci se retrouvent dans les
listes de ce nœud. Trajets et matrices lisent les mêmes listes. Elles sont
vérifiées au chargement, sur tous les cœurs.

**Trajets.** *Stall-on-demand* dans la recherche bidirectionnelle, comme
dans les matrices (D17), avec la même inégalité stricte.
`geometry=none` s'arrête au coût, que la recherche donne déjà : le chemin
n'est plus déplié. Le graphe des virages inversé, gardé par chaque serveur
pour trouver les virages qui entrent dans un état, est remplacé par la
liste des arêtes entrantes de chaque nœud.

**Matrices.** Les seaux étaient indexés par nœud du graphe : 144 Mo et
8 ms par matrice sur la France, même pour 1 × 1. Ils ne contiennent plus
que les positions atteintes, dans une table (D22), partagée en autant de
parts que de threads (position modulo le nombre de threads) pour être
construite en parallèle.

**Coûts le long des tronçons** (`routefr-osm/src/costs.rs`). La plupart
des tronçons n'ont aucune pénalité de nœud : un temps et une distance par
point suffisent. Les autres ont une entrée dans une table à part, trouvée
par un vecteur de bits. France : 0,43 Go au lieu de 0,87.

**Rattachement** (`snap.rs`). Les feuilles de l'index sont des suites de 8
segments au plus d'un même tronçon, au lieu d'un segment ; leurs extrémités
sont relues dans la géométrie. Un test compare désormais l'index à un
parcours de tous les segments.

**Isochrones**, en trois étapes :

- *Recherche* (`routefr-core/src/isochrone.rs`). Seuls les coûts finaux
  comptent, pas l'ordre des nœuds : la file à tas est remplacée par des
  tranches de 1 024 ms, vidées l'une après l'autre. Les coûts sont rangés
  par pages de 1 024 nœuds voisins (`PageMap`) au lieu d'une table de
  hachage. Cela suppose que des nœuds voisins sur le terrain aient des
  numéros voisins : **l'import les numérote le long d'une courbe de
  Hilbert**, et range les tronçons dans le même ordre. Paris à 60 min :
  112 ms, puis 76 avec la numérotation, puis 28 avec les pages, et 7 Mo
  d'état au lieu de 127.
- *Grille*. Les échantillons sont écrits au fil du parcours de chaque
  route ; les arêtes sont partagées en blocs, chacun rempli par un thread
  dans une petite grille à lui, puis réunies. Le résultat ne dépend pas du
  découpage (testé). Les threads sont ceux de `--matrix-threads` : à 60 min
  en Île-de-France, 128 ms sur un thread, 57 sur huit. Sous charge, à 8
  clients, huit threads restent meilleurs qu'un seul (179 ms contre 255 en
  médiane, 4 isochrones à la fois) : pas de réglage de plus.
- *Contours* (`contour.rs`). Les anneaux sont suivis sur des lignes de bits
  au lieu d'une table de hachage de segments ; un trou appartient au
  contour qui le précède sur sa ligne.

**PHAST retiré** (D19). Il ne gagnait que sur les longues durées d'un
graphe régional. La nouvelle recherche y va deux fois plus vite que lui
(Île-de-France : 39 ms contre 72 à 60 min, 54 contre 107 à 120 min), sans
mémoire de plus. Le garder aurait coûté une option, un module et un second
chemin à tester. La vérification reste double : le Dijkstra de référence,
et les trajets vers les points atteints.

**Bibliothèque.** Plusieurs signatures changent (liste dans le
`CHANGELOG`) et le format de fichier passe à 6 : d'où 0.2.0 et non 0.1.1.

**Image Docker sans système** (remplace le choix de D25). L'image ne porte
plus que les quatre programmes, sans leurs informations de débogage, les
bibliothèques C qu'ils chargent (celles de l'étape de compilation, avec
leurs licences) et un utilisateur : 8,6 Mo au lieu de 126, 3,6 au lieu de
35 à télécharger. Moins de paquets, c'est aussi moins de failles à suivre.
D25 jugeait ce gain négligeable devant la taille des graphes ; il compte
pour les mises à jour, où seul le programme change. Contrepartie acceptée :
pas de shell dans le conteneur (`docker debug`, `docker cp` et `docker
logs` restent). Une compilation statique avec musl n'a pas été essayée :
elle ôterait les bibliothèques C, mais changerait d'allocateur.

**Compromis et limites.**

- La numérotation de Hilbert semble coûter jusqu'à 4 % aux plus grandes
  matrices (5 000 × 5 000 en binaire : 473 ms avant elle, 489 à 493
  après), sans cause trouvée ; elles restent 13 % plus rapides qu'en 0.1.0.
- Le pic de l'import ne bouge pas (9,4 à 13,6 Go) : il vient du début de
  la contraction, que ces lots n'ont pas changé.
- Essayé et écarté : simplifier les contours à 10 m près, qui diviserait
  par deux le GeoJSON mais pourrait laisser dehors un point atteint (D18).
  Rangé dans les options de la feuille de route.

## D29 — Matrices : une recherche pour plusieurs points voisins — adoptée

**Constat.** Dans une matrice, deux points voisins montent dans la
hiérarchie par presque les mêmes nœuds, et la 0.2.0 refaisait le parcours
pour chacun, puis relisait les mêmes seaux.

**Choix** (`routefr-core/src/matrix.rs`). Le principe des seaux (D17) ne
change pas. Les points sont triés par lieu, puis pris par paquets ; une
seule recherche porte un coût par point du paquet et lit chaque seau une
seule fois pour tous.

- *Tri* : par plus petit numéro de nœud de départ. L'import donne des
  numéros voisins aux lieux voisins (D28). Avec une autre numérotation, la
  matrice serait la même, seulement plus lente. Lignes et colonnes sont
  rendues dans l'ordre demandé.
- *Ordre de la recherche* : par rang croissant, et non par coût. Une arête
  montante mène toujours à un rang plus haut : quand vient le tour d'un
  nœud, ses coûts sont définitifs pour tout le paquet, et il n'est traité
  qu'une fois. L'arrêt des nœuds mal atteints (*stall-on-demand*, inégalité
  stricte) se fait point par point.
- *Taille des paquets* : 4 points jusqu'à 49, 8 jusqu'à 499, 16 au-delà,
  décidée séparément pour les sources et pour les cibles. Peu de points
  sont plus éloignés les uns des autres, et de grands paquets
  laisseraient des threads sans travail. 32 était moins bon partout.

**Mesuré** dans le processus, sur la France, 8 threads (essais ; les
mesures de référence sont dans [`PERFORMANCES.md`](PERFORMANCES.md)) :

| points | 0.2.0 | nouvelle méthode |
|---|---|---|
| 10 × 10, toute la France | 1,30 ms | 0,87 ms |
| 100 × 100, toute la France | 3,1 ms | 3,0 ms |
| 1 000 × 1 000, toute la France | 35 ms | 20 ms |
| 5 000 × 5 000, toute la France | 296 ms | 112 ms |
| 200 × 200, autour de Rungis | 5,5 ms | 3,0 ms |
| 1 000 × 1 000, autour de Rungis | 30 ms | 11 ms |
| 5 000 × 5 000, Paris | 326 ms | 101 ms |

**Essayé et écarté.**

- *RPHAST* (un sous-graphe des cibles, balayé pour chaque source) : le plus
  rapide pour des milliers de points d'une même ville (Paris,
  5 000 × 5 000 : 59 ms), mais très lent dès que les points sont
  dispersés (1 000 × 1 000 sur la France : 192 ms). Il faudrait garder
  les deux méthodes et savoir choisir.
- *Seconde passe d'élagage*, une fois tous les coûts connus : elle vide un
  peu mieux les seaux, mais coûte plus qu'elle ne rapporte, sauf sur le cas
  le plus dense (Paris, 5 000 × 5 000 : 95 ms au lieu de 101).

**Compromis.** Sur un seul thread, les très petites matrices de points
dispersés sont un peu plus lentes : 1,7 ms au lieu de 1,3 en 10 × 10, 0,17
au lieu de 0,11 en 1 × 1 ; l'équilibre est vers 50 points. Garder aussi
l'ancienne recherche pour ces cas aurait coûté un second chemin à tester,
pour une fraction de milliseconde. Les calculs par paquets profitent des
instructions vectorielles du processeur ; compilé sans elles, le programme
garde une partie du gain (France, 1 000 × 1 000 sur un thread : 205 →
187 ms avant le retrait de la seconde passe). Pas de mesure sur un
processeur x86-64.

**Vérification.** Sur 1 000 graphes aléatoires, chaque matrice est comparée
au Dijkstra de référence, et recalculée avec d'autres tailles de paquets.

## D30 — Réponses coupées sous macOS : attendre et réécrire, sans rien doubler — adoptée

**Constat.** Une grosse réponse s'arrêtait parfois en route (P5, P6, essais
de la 0.2.0 et de D29 ; au plus fort, 3 réponses de 200 Mo sur 80, avec 4
clients à la fois). macOS refuse une écriture sur une connexion quand il
ne trouve pas, à cet instant, de mémoire où la copier (`ENOBUFS`). hyper
prend toute écriture ratée pour la fin de la connexion et la ferme. Le
client le voit, la taille étant annoncée d'avance, mais doit redemander.

**Le piège.** Attendre puis réécrire ne suffit pas. macOS copie une longue
écriture en plusieurs morceaux ; si la mémoire manque au deuxième, le
premier est déjà parti, mais l'appel répond seulement `ENOBUFS`. Réécrire
le tout enverrait ce morceau deux fois : la réponse aurait la bonne taille
et un contenu faux, ce qui est pire qu'une coupure.

**Choix** (`routefr-server/src/patient.rs`). Sous macOS, le serveur n'écrit
jamais plus que ce que le noyau prend en entier ou pas du tout ; une
écriture refusée est alors refaite 2 ms plus tard sans risque. Après 30 s
de refus continus, la connexion est abandonnée. La longueur sûre vient de
deux règles lues dans le code publié du noyau (`sosend`, dans XNU) :

- une écriture ne commence que si le tampon a de la place pour elle
  entière, ou pour `SO_SNDLOWAT` octets (2 048 par défaut) ;
- un morceau fait 64 Ko, ou toute la place libre.

Le serveur relève donc `SO_SNDLOWAT` à 64 Ko et écrit par 64 Ko au plus.
Si le système accorde moins, il écrit moins à la fois.

Linux signale un manque de mémoire comme un tampon plein, ce que tokio
attend déjà : rien ne change sous Linux, ni dans l'image Docker.

**Dépendance et `unsafe`.** Aucune bibliothèque sûre ne règle
`SO_SNDLOWAT`. `libc`, déjà compilée par tokio, devient une dépendance
directe, sous macOS seulement, et la fonction qui règle l'option contient
les deux seuls appels `unsafe` du projet (`setsockopt`, `getsockopt`) ; la
règle `unsafe_code = "deny"` reste en place partout ailleurs. tokio reçoit
sa fonction `time`, et `test-util` pour les tests.

**Mesuré** (Île-de-France, écritures refusées exprès, une sur 60, sur le
modèle du noyau ; matrices 5 000 × 5 000, 4 clients) :

| | complètes | coupées | fausses |
|---|---|---|---|
| avant | 26 | 17 | 0 |
| attendre et réécrire, sans limite de taille | 16 | 5 | 22 |
| choix retenu | 36 | 0 | 0 |

**Écarté.** Des écritures de 2 048 octets, sûres sans aucun réglage : la
boucle locale tombe de 6 à 1,1 Go/s, soit environ 0,15 s de plus sur une
réponse de 200 Mo (5 Go/s par 64 Ko).

**Compromis et limites.**

- Sous macOS, une matrice 5 000 × 5 000 prend environ 2 % de plus (618 →
  632 ms en JSON, 247 → 254 ms en binaire). Pas d'effet mesurable sur les
  trajets ni sur les matrices jusqu'à 100 × 100.
- Le vrai refus du noyau n'a pas pu être provoqué le jour du correctif (0
  sur 343 grosses réponses avec l'ancien serveur) : la preuve repose sur
  des refus simulés et sur la lecture du code du noyau, dont la version
  publiée peut différer de celle de la machine.
