# Données

routefr n'embarque aucune donnée : il lit des extraits d'OpenStreetMap
pour les routes et la Base Adresse Nationale pour les adresses, qu'on
télécharge soi-même dans `data/` (hors git). Ce document dit d'où elles
viennent, sous quelle licence, ce qu'elles pèsent, à quel rythme elles
changent et comment les mettre à jour.

## Sources

**Routes : OpenStreetMap.** routefr lit les extraits au format `.osm.pbf`.

| zone | source | URL |
|---|---|---|
| France (avec la Corse) | Geofabrik | `https://download.geofabrik.de/europe/france-latest.osm.pbf` |
| une région | Geofabrik | `https://download.geofabrik.de/europe/france/<région>-latest.osm.pbf` (par exemple `ile-de-france`) |
| un département | OpenStreetMap France | `https://download.openstreetmap.fr/extracts/europe/france/<région>/<département>-latest.osm.pbf` |
| Monaco (essais) | Geofabrik | `https://download.geofabrik.de/europe/monaco-latest.osm.pbf` |

Geofabrik publie à côté de chaque fichier son empreinte MD5
(`<fichier>.md5`) et des extraits datés (`france-261220.osm.pbf`), pour
refaire un import à l'identique. L'outre-mer n'est pas traité : l'import
ne garde que le réseau où l'on peut aller de partout à partout, ferries
compris (D15, D23).

**Adresses : Base Adresse Nationale (BAN).** routefr lit l'export au
format addok : une ligne JSON par voie, lieu-dit ou commune, avec les
numéros de la voie.

| zone | URL |
|---|---|
| France | `https://adresse.data.gouv.fr/data/ban/adresses/latest/addok/adresses-addok-france.ndjson.gz` |
| un département | `https://adresse.data.gouv.fr/data/ban/adresses/latest/addok/adresses-addok-<numéro>.ndjson.gz` (par exemple `06`) |

Télécharger et préparer Monaco et les adresses des Alpes-Maritimes :

```bash
mkdir -p data/osm data/ban data/graphs
curl -L -o data/osm/monaco-latest.osm.pbf https://download.geofabrik.de/europe/monaco-latest.osm.pbf
curl -L -o data/ban/adresses-addok-06.ndjson.gz https://adresse.data.gouv.fr/data/ban/adresses/latest/addok/adresses-addok-06.ndjson.gz
target/release/routefr-osm import data/osm/monaco-latest.osm.pbf data/graphs/monaco.graph
target/release/routefr-geocode import data/ban/adresses-addok-06.ndjson.gz data/ban/alpes-maritimes.geocode
```

[`data/README.md`](../data/README.md) tient le registre des fichiers
téléchargés pendant le développement : date, source, taille et empreinte.

## Licences et attribution

| données | licence | attribution à afficher |
|---|---|---|
| OpenStreetMap (extraits Geofabrik et OpenStreetMap France) | [ODbL 1.0](https://opendatacommons.org/licenses/odbl/1-0/) | « © les contributeurs d'OpenStreetMap », avec un lien vers <https://www.openstreetmap.org/copyright> |
| Base Adresse Nationale | [Licence Ouverte 2.0](https://www.etalab.gouv.fr/licence-ouverte-open-licence/) (Etalab) | « Base Adresse Nationale », avec la date de l'export utilisé |

Ce que cela veut dire en pratique (ce n'est pas un avis juridique) :

- **Les résultats** (temps, distances, trajets, isochrones montrés ou
  rendus à des utilisateurs) sont des « œuvres produites » au sens de
  l'ODbL : ils demandent l'attribution d'OpenStreetMap, sans plus. La page
  de contrôle du serveur l'affiche sur sa carte.
- **Les fichiers `.graph`** sont tirés de la base d'OpenStreetMap : les
  diffuser publiquement, c'est diffuser une base dérivée, sous ODbL elle
  aussi. Les garder sur son serveur pour répondre à des requêtes ne pose
  pas cette obligation.
- **Les index d'adresses** (`.geocode`) et les adresses rendues par
  `/geocode` et `/reverse` demandent de citer la BAN.
- Le code de routefr est sous licence MIT ou Apache 2.0, au choix ; ces
  licences ne s'étendent pas aux données.

**Les tuiles de la page de contrôle** viennent de `tile.openstreetmap.org`
et Leaflet de `unpkg.com`. Les serveurs de tuiles d'OpenStreetMap ont une
[politique d'usage](https://operations.osmfoundation.org/policies/tiles/)
qui convient à une page de contrôle, pas à un service public très
fréquenté : pour celui-là, il faut une autre source de tuiles.

**Les cartes du README** (`docs/images/*.webp`) sont dessinées sur ces
mêmes tuiles, passées en gris, et portent la mention « © OpenStreetMap
contributors » dans leur coin. Les refaire demande quelques dizaines de
tuiles par carte (`scripts/readme_visuals.py maps`).

## Tailles

Mesurées sur les fichiers de décembre 2026 (format de graphe 6).

| données | téléchargement | fichier préparé | import |
|---|---|---|---|
| Monaco | 0,7 Mo | 0,3 Mo | 0,1 s |
| Alpes-Maritimes | 69 Mo | 32 Mo | 1,6 s |
| Île-de-France | 342 Mo | 179 Mo | 15 s |
| France | 5,14 Go | 3,69 Go | 5 min 10 s à 5 min 30 s |
| France, filtrée par `filter_roads.py` | 716 Mo | le même graphe | |
| BAN, Alpes-Maritimes | 11,3 Mo | 7,5 Mo | 0,1 s |
| BAN, France | 1,32 Go | 804 Mo | 22 s |

Le graphe de la France compte 8,0 millions de nœuds, 18,0 millions
d'arêtes et 83 millions d'arêtes dans la hiérarchie de contraction ;
l'index d'adresses de la France, 34 791 communes, 2,16 millions de voies,
228 000 lieux-dits et 25,2 millions de numéros.

## Mises à jour

- **OpenStreetMap** change chaque minute. Geofabrik régénère ses extraits
  chaque jour ; les extraits par département d'OpenStreetMap France sont
  plus espacés (celui des Alpes-Maritimes téléchargé le 20/12/2026 datait
  du 13/12).
- **La BAN** est tenue à jour par les communes et ses exports sont
  régénérés régulièrement ; `latest` pointe vers le dernier.
- Pour un moteur de routage, le réseau change peu d'un mois à l'autre :
  une mise à jour mensuelle ou trimestrielle suffit en général, plus
  souvent si l'on suit des travaux ou une zone qui se construit.

## Mettre à jour

1. Télécharger le nouvel extrait à côté de l'ancien et vérifier son
   empreinte (`md5 -q` sur macOS, `md5sum` sous Linux, contre le `.md5`
   de Geofabrik).
2. Importer dans un nouveau fichier : `routefr-osm import <extrait>
   data/graphs/france-<date>.graph` (5 min 30 s environ, 13,6 Go au
   plus pour la France), et de même `routefr-geocode import` pour la BAN (22 s).
3. Vérifier le nouveau graphe : `routefr-osm route` sur quelques trajets
   connus, et le nombre de nœuds et d'arêtes, qui ne doit bouger que de
   quelques pour mille. Avec OSRM sous la main,
   `scripts/compare_osrm.sh` refait la comparaison (voir
   [`PERFORMANCES.md`](PERFORMANCES.md)).
4. Relancer le serveur sur les nouveaux fichiers, ou basculer sans
   coupure (voir [`GUIDE.md`](GUIDE.md#déploiement)).

Les fichiers d'une version précédente du format de graphe ou d'index
sont refusés au chargement, avec un message qui le dit : après une mise à
jour de routefr qui change le format, il faut refaire l'import.

## Filtrer un extrait

`scripts/filter_roads.py` ne garde d'un extrait que ce que les profils
voiture de routefr et d'OSRM lisent : les routes ouvertes aux voitures,
les chemins qui portent une autorisation d'accès, les ferries et navettes
ferroviaires, les interdictions de tourner, et leurs nœuds. La France
passe de 5,14 Go à 716 Mo (9 min 28 s).

routefr en tire **le même graphe, à l'octet**, que de l'extrait complet
(vérifié sur la France, Monaco et les Alpes-Maritimes) : le filtre ne lui
sert à rien. Il est là pour OSRM, dont l'extraction garde tout le fichier
et ne tient pas en 16 Go sur la France complète (D21). Il demande
pyosmium, installé à part :

```bash
python3 -m venv data/tools/pyosmium
data/tools/pyosmium/bin/pip install --no-deps --only-binary=:all: osmium==4.4.0
data/tools/pyosmium/bin/python -I scripts/filter_roads.py data/osm/france-latest.osm.pbf data/osm/france-roads.osm.pbf
```
