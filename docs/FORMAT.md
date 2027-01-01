# Format d'un projet `.rustudio`

Un projet est un fichier JSON : `{"version": 27, "project": { … }}`. À partir de la version 0.8,
ce format est figé pour la 1.0 : tout projet enregistré depuis la 0.1 s'ouvre, et s'ouvrira.

## Ce qui est promis

- Un projet enregistré par une version publiée s'ouvre dans toutes les suivantes.
- Un projet plus récent que le logiciel est refusé avec un message, jamais ouvert à moitié.
- Relire un projet puis l'enregistrer redonne le même fichier, à l'octet près, y compris pour les
  positions (`float_roundtrip` de `serde_json`).

| Rustudio | 0.1 | 0.2 | 0.3 | 0.4 | 0.5 | 0.6 | 0.7 | 0.8 |
|---|---|---|---|---|---|---|---|---|
| `version` | 11 | 13 | 16 | 17 | 19 | 23 | 26 | 27 |

## Chemins

Les fichiers audio sont désignés par un chemin relatif au dossier du projet quand ils s'y trouvent,
absolu sinon. Dans une version précédente (`<nom>.versions/<instant>.rustudio`), ils se comptent
depuis le dossier du projet lui-même.

## Changer le format

1. Un nouveau champ a une valeur par défaut, celle qui laisse le son d'un ancien projet inchangé.
2. `FILE_VERSION`, dans `crates/daw-ui/src/project.rs`, augmente d'un : une ancienne version refuse
   alors le fichier au lieu d'en perdre une partie.
3. Un champ n'est jamais retiré, renommé ni réinterprété sans une conversion à l'ouverture.
4. À chaque version publiée qui change le format, un projet qui utilise ses nouveautés rejoint
   `crates/daw-ui/tests/projets/`. Ceux qui y sont ne se modifient plus : ils ont été écrits par
   les vraies versions.

Trois essais le vérifient : `projects_of_every_release_still_open`, `the_format_is_frozen`, et celui
de `compare.rs` qui exige que chaque champ soit visible dans la comparaison de deux versions.
