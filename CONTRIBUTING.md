# Contribuer

Merci de votre intérêt pour routefr. Les contributions sont bienvenues :
signalements de trajets faux, mesures sur d'autres machines, corrections,
nouvelles fonctions dans le périmètre du projet.

## Le périmètre

routefr calcule des trajets en voiture en France pour l'optimisation :
matrices de temps et de distances d'abord, trajets A → B, isochrones,
rattachement au réseau, géocodage sur la BAN, intégration dans un
solveur. Les instructions de guidage, le recalage de traces GPS, le trafic
en temps réel, les transports en commun et les profils modifiables à
chaque requête sont hors périmètre. Les extensions prévues (autres
profils, vitesses par tranche horaire…) sont dans
[`docs/FEUILLE_DE_ROUTE.md`](docs/FEUILLE_DE_ROUTE.md) : ouvrez une issue
pour en discuter avant de vous lancer.

## Préparer son poste

- Rust 1.100 ou plus récent, Python 3.10 ou plus récent (le module Python
  en a besoin pour compiler) ; [uv](https://docs.astral.sh/uv/) pour le
  module Python ; Docker pour les comparaisons avec OSRM.
- Les données se téléchargent dans `data/`, hors git
  ([`docs/DONNEES.md`](docs/DONNEES.md)). Monaco (0,7 Mo) suffit pour les
  tests sur données réelles ; les tests qui demandent un fichier absent
  sont sautés.

## Avant de proposer un changement

```bash
scripts/check.sh      # format, clippy (avertissements = erreurs), tests, documentation
scripts/check_py.sh   # si le module Python est touché (après scripts/setup_py.sh)
```

La CI lance les mêmes vérifications sur chaque pull request.

## Règles du projet

- **Référence d'abord.** `routefr_core::dijkstra` est l'implémentation de
  référence, simple et jamais optimisée. Tout algorithme rapide est testé
  contre elle sur des graphes aléatoires, puis sur des données réelles.
- **Comparaison externe.** Un changement du profil ou des algorithmes se
  compare à OSRM sur le même extrait (`scripts/compare_osrm.sh`) ; les
  écarts notables sont expliqués dans `docs/SUIVI.md`.
- **Unités.** Temps en millisecondes, distances en mètres, en `u32` sur les
  arêtes. Un coût se compare par temps, puis par distance en cas
  d'égalité ; tous les algorithmes suivent cet ordre.
- **Dépendances.** Chaque nouvelle dépendance est justifiée dans
  [`docs/DECISIONS.md`](docs/DECISIONS.md).
- **Documentation.** Tout élément public est documenté (`missing_docs`
  est un avertissement, donc une erreur dans `check.sh`).
- **Langue.** Code, commentaires et messages de commit en anglais ;
  documentation du projet en français, sauf le README d'accueil en
  anglais.
- **Mesures.** Une étape qui change les performances met à jour
  `docs/SUIVI.md` avec les chiffres mesurés, et
  [`docs/PERFORMANCES.md`](docs/PERFORMANCES.md) si les chiffres de
  référence changent, ainsi que les graphiques du README : les chiffres
  sont en tête de [`scripts/readme_visuals.py`](scripts/readme_visuals.py),
  puis `python3 -I scripts/readme_visuals.py charts`.

## Signaler un trajet faux

Ouvrez un [ticket](https://github.com/robincwlabbe/routefr/issues) en
donnant les deux points (`lon,lat`), le temps et la distance obtenus, ce
que vous attendiez (et d'où : OSRM, un autre service, le terrain), la
date de l'extrait OSM et la version de routefr. Si la carte est en cause,
la correction se fait dans OpenStreetMap, et routefr la prendra au
prochain import.

## Publier une version

1. Mettre la version dans `Cargo.toml` (`[workspace.package]`, que le
   module Python reprend) et dater sa section dans `CHANGELOG.md`.
2. Commiter sur `main`, puis poser et envoyer le tag :
   `git tag v0.1.0 && git push origin v0.1.0`.
3. Le workflow `.github/workflows/release.yml` vérifie que le tag est la
   version des crates, construit l'image pour linux/amd64 et linux/arm64,
   chacune sur une machine de son architecture, la publie sur
   `ghcr.io/robincwlabbe/routefr` (étiquettes `X.Y.Z`, `X.Y` et
   `latest`), puis la lance sur chaque plateforme.

## Licence des contributions

Sauf mention contraire de votre part, toute contribution proposée pour
être incluse dans routefr, au sens de la licence Apache 2.0, est placée
sous la double licence MIT ou Apache 2.0, sans autre condition.
