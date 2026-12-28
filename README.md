# Rustudio

Un studio audio (DAW) léger et modulaire, écrit en Rust : pistes audio et MIDI,
mixage, effets, plugins CLAP et enregistrement.

> Projet jeune, en version 0.1. Il est développé et essayé sous Windows 11. Les tests
> automatiques passent aussi sous Linux et macOS, mais l'application n'y a pas encore été
> essayée.

## Fonctions

- **Timeline** : 128 pistes à réordonner ou à geler, déplacer, rogner, couper, dupliquer, fondus, boucle,
  annulation sur 200 étapes.
- **Audio** : import WAV, MP3 et FLAC. Les longs fichiers sont lus depuis le disque.
- **Enregistrement** : micro, avec mesure et compensation de la latence, écoute à travers
  la piste armée, et décompte d'une mesure.
- **Périphériques** : choix de la sortie, de l'entrée, de ses canaux et du tampon, sans
  redémarrer.
- **MIDI** : éditeur de notes, synthétiseur intégré à 16 voix, jeu et enregistrement au
  clavier, import de fichiers `.mid`. Molette de hauteur, modulation et contrôleurs
  enregistrés, puis dessinés sous les notes. Quantification.
- **Tempo** : toutes les mesures, changements de tempo et de mesure en cours de route, avec
  un clic droit sur la règle.
- **Échantillonneur** : un son par touche ou transposé, par glisser-déposer ; batterie
  intégrée.
- **Mixage** : volume, panoramique, muet, solo, 16 bus et leurs départs. Égaliseur,
  compresseur, écho et réverbération par tranche ; limiteur sur le mixage général.
- **Automation** : volume, panoramique, départs, effets et réglages de plugins suivent une
  courbe dessinée sur la timeline, avec le bouton A de la piste ou du bus.
- **Plugins** : instruments et effets au format CLAP, retard compensé. La fenêtre du
  plugin ne s'ouvre que sous Windows ; ailleurs, Rustudio affiche une liste de réglages.
- **Export** : WAV stéréo 24 bits.
- **Récupération** : après un arrêt brutal, Rustudio propose de reprendre le projet modifié,
  à quelques secondes près.

### Reste à valider

- Une prise micro d'une heure.
- Des plugins CLAP du commerce : seuls des plugins de test ont été essayés.
- Un vrai clavier MIDI : les tests utilisent un clavier simulé.

## Compiler et lancer

Il faut [Rust](https://rustup.rs) 1.95 ou plus récent, et un éditeur de liens : les outils
de compilation C++ de Visual Studio, ou MinGW-w64 avec la version GNU de Rust.

```sh
cargo run --release
```

Des fichiers peuvent être donnés en argument. Un projet `.rustudio` s'ouvre, les autres
fichiers sont importés :

```sh
cargo run --release -- voix.wav batterie.mid
```

Sous Linux, les en-têtes de développement d'ALSA sont aussi nécessaires (paquet
`libasound2-dev` sous Debian et Ubuntu).

## Raccourcis

| Touche | Action |
|---|---|
| Espace | Lecture, pause |
| R | Enregistrer sur la piste armée |
| L / Ctrl+L | Activer la boucle / boucler sur la sélection |
| M | Métronome |
| Q | Quantifier les notes sur la grille |
| S | Scinder à la tête de lecture |
| Ctrl+D | Dupliquer |
| Suppr | Supprimer |
| Ctrl+Z / Ctrl+Y | Annuler / rétablir |
| Ctrl+S / Ctrl+O / Ctrl+N | Enregistrer / ouvrir / nouveau projet |

## Architecture

| Crate | Rôle |
|---|---|
| `daw-core` | Moteur temps réel : transport, pistes, mixage, effets, synthétiseur. Aucun périphérique |
| `daw-io` | Entrées et sorties audio, claviers MIDI, décodage, export |
| `daw-plugins` | Hôte de plugins CLAP |
| `daw-ui` | Interface et application `rustudio` |
| `clap-essai` | Plugins de test, non livrés |

Le thread audio n'alloue rien, ne libère rien et ne prend aucun verrou. L'interface lui
parle par des files sans verrou et des atomiques. Dans les versions de développement, une
allocation dans le callback arrête aussitôt le programme.

Les règles à respecter et l'historique des étapes sont dans la
[feuille de route](docs/FEUILLE_DE_ROUTE.md).

## Tests

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## Licence

Copyright (C) 2026 GuillaumeJolyStivers

Rustudio est un logiciel libre : vous pouvez le redistribuer et le modifier selon les
termes de la licence publique générale GNU (GPL), version 3 ou, à votre choix, toute
version ultérieure. Il est distribué sans aucune garantie. Le texte complet est dans
[LICENSE](LICENSE).

Les dépendances gardent leurs propres licences.
