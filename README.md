# Rustudio

*[Read this page in English](README.en.md)*

Un studio audio (DAW) léger et modulaire, écrit en Rust : pistes audio et MIDI,
mixage, effets, plugins CLAP et enregistrement.

> Projet jeune, en version 0.8. Il est développé et essayé sous Windows 11. Les tests
> automatiques passent aussi sous Linux et macOS. Sur ces deux systèmes, seule l'ouverture
> de l'application et d'un projet a été essayée.

## Fonctions

- **Timeline** : 128 pistes à réordonner ou à geler, déplacer, rogner, couper, dupliquer, fondus, boucle,
  annulation sur 200 étapes. Clic droit sur un clip audio : gain, normalisation, phase.
- **Durée et hauteur** : dans le même menu, étirer un clip sans changer sa hauteur, ou le
  transposer sans changer sa durée. « Suivre le tempo » le garde calé sur les mesures ;
  indiquez le tempo d'une boucle, elle s'ajuste au projet.
- **Clips audio en détail** : toujours dans ce menu, « Attaques, ancrage, à l'envers ».
  Rustudio repère les coups et les débuts de notes, puis les cale sur la grille, scinde le
  clip ou l'envoie en morceaux dans un kit. Un point d'ancrage, tiré en bas du clip, étire le
  son autour de lui seulement.
- **Voix** : double-clic sur un clip audio pour voir ses notes chantées. Tirez une note, ou amenez-les
  toutes vers la gamme, plus ou moins fort ; le vibrato reste, ou s'efface. Les notes que vous ne
  touchez pas restent telles quelles. Le même menu dessine le volume sur le clip. L'accordeur
  est dans le menu Fichier.
- **Organisation** : clic droit sur le nom d'une piste pour choisir sa couleur, la dupliquer
  avec ses effets et ses plugins, ou la ranger dans un dossier. Un dossier se replie, se
  déplace d'un bloc, et a son muet et son solo.
- **Modèles** : Fichier, « Nouveau depuis un modèle » ; deux sont fournis, et tout projet ou
  toute piste peut en devenir un.
- **Repères** : endroits nommés au-dessus de la règle, à cliquer, tirer ou renommer.
- **Arrangement** : clic droit sur un repère pour répéter, copier, déplacer ou retirer la
  partie qui va jusqu'au suivant ; de même sur une région tracée au-dessus de la règle. Clic
  droit sur la règle pour insérer ou retirer des mesures. Clips, courbes, tempo et repères
  suivent ensemble.
- **Répéter et enchaîner** : tirez le coin en bas à droite d'un clip pour le répéter. X fond
  l'un dans l'autre deux clips audio qui se touchent.
- **Projet** : projets récents ; « Rassembler les fichiers » copie à côté du projet tous les
  sons qu'il utilise, puis l'enregistre : son dossier peut alors changer d'ordinateur.
- **Audio** : import WAV, MP3 et FLAC. Les longs fichiers sont lus depuis le disque.
- **Volet de fichiers** : F montre vos dossiers de sons favoris. Un clic fait entendre un
  fichier, à l'arrêt ou pendant la lecture ; une boucle joue alors en mesure, au tempo du
  projet. Glissez-la sur une piste, dans un kit, ou dessous pour en faire une piste.
- **Enregistrement** : micro, avec mesure et compensation de la latence, écoute à travers
  la dernière piste armée, et décompte d'une mesure. Plusieurs pistes à la fois : clic droit
  sur R pour choisir l'entrée de chacune.
- **Prises** : en boucle, chaque passage est gardé. Sous la piste, glissez sur une prise pour
  la choisir à cet endroit ; les joints sont fondus. Enregistrer sur un clip audio garde
  l'ancien comme prise. « Punch » n'enregistre que dans la région de la règle.
- **Périphériques** : choix de la sortie, de l'entrée, de ses canaux et du tampon, sans
  redémarrer.
- **MIDI** : éditeur de notes, synthétiseur intégré à 16 voix, jeu et enregistrement au
  clavier, import de fichiers `.mid`. Molette de hauteur, modulation et contrôleurs
  enregistrés, puis dessinés sous les notes. Quantification, avec swing.
- **Créateur de sons** : Édition, « Créateur de sons… ». 197 sons à choisir par famille ou
  par nom, puis à façonner avec quelques réglages simples ou dans le détail : tables
  d'ondes, ondes classiques, FM, cordes pincées, enregistrements et bruit, filtres,
  enveloppes et LFO. L'onde se dessine à la souris, un mouvement se relie en le tirant sur un
  bouton. Mélange de deux sons, « Surprise », avant/après, sons personnels à partager, et
  envoi sur une case de la boîte à rythme.
- **Écriture** : gammes, accords, transposition, renversements et humanisation dans l'éditeur
  de notes, avec les autres clips en transparence. « Pas à pas » entre les notes une à une,
  au clavier MIDI ou avec les lettres du clavier.
- **Boîte à rythme** : Édition, « Nouvelle boîte à rythme ». Le même motif se dessine en
  grille ou en cercle, un anneau par son. Chaque ligne a son nombre de pas ; force, chance et
  roulement se règlent par frappe, avec du swing. Plusieurs motifs par piste, retouchés
  pendant la lecture ; allonger le clip les répète. « En boîte à rythme », dans l'éditeur de
  notes, fait un motif d'un clip existant.
- **Tempo** : toutes les mesures, changements de tempo et de mesure en cours de route, avec
  un clic droit sur la règle. « Battre », ou la touche T, règle le tempo à la main.
- **Échantillonneur** : un son par touche ou transposé, par glisser-déposer ; batterie
  intégrée. « Instrument… » monte un piano ou un violon à partir de ses fichiers, dont le nom
  donne la note et la force : `Piano C4 mf.wav`, `A0v12.flac`. Chaque son a ses couches selon
  la force, sa boucle et son enveloppe.
- **Arpégiateur** : sous chaque instrument, plugins compris. Il égrène les accords joués ou
  posés dans les clips, en mesure ; « Écrire dans les clips » en fait des notes à retoucher.
- **Mixage** : volume, panoramique, muet, solo, 16 bus et leurs départs, qui se rejoignent
  entre eux jusqu'à quatre à la suite. Porte de
  bruit, égaliseur, compresseur, saturation, chorus, phaser, trémolo, écho et réverbération
  par tranche, mixage général compris ; limiteur, niveau en LUFS et crête vraie à la sortie.
- **Analyse** : spectre, corrélation stéréo, et un morceau de référence à écouter à la place
  du vôtre, au même niveau.
- **Effets** (bouton FX) : tirez un effet ou un plugin par sa poignée pour changer l'ordre.
  L'égaliseur a huit bandes : tirez un point sur le spectre, la molette règle sa finesse, un
  double-clic le remet à zéro. « Préréglages » propose des réglages prêts et garde les vôtres.
- **Compresseur piloté** : dans les effets d'une piste (bouton FX), « Piloté par » fait
  reculer une basse à chaque coup de grosse caisse. La piste pilote agit même muette.
- **Automation** : volume, panoramique, départs, effets et réglages de plugins suivent une
  courbe dessinée sur la timeline, avec le bouton A de la piste, du bus ou du
  mixage général.
- **Contrôleurs** : clic droit sur un curseur, « Lier à un bouton du contrôleur », et tournez-le.
  « Écrire », ou la touche W, enregistre en courbe tout réglage bougé pendant la lecture.
- **Appareils MIDI** : une piste peut jouer un synthétiseur extérieur, et Fichier, « Appareils
  MIDI… », envoie l'horloge à une boîte à rythme.
- **Plugins** : instruments et effets au format CLAP, retard compensé. Le plugin
  s'ouvre avec sa fenêtre, ou une liste de réglages s'il n'en a pas. Préréglages, favoris,
  recherche par nom, et sorties d'un instrument envoyées chacune dans un bus.
- **Export** : tout le projet, la boucle ou les clips choisis, en WAV, FLAC, MP3, AAC (M4A), Ogg
  Vorbis ou Opus. Le fichier est relu pour que sa crête vraie reste sous -1 dB ; un niveau en
  LUFS se vise si on le souhaite. Un seul fichier, un par piste ou un par bus. Les notes
  s'exportent aussi en `.mid`.
- **Votre façon de travailler** : Fichier, « Préférences… » : français ou anglais, thème clair ou
  sombre, taille de l'interface, et tous les raccourcis. Tout se fait au clavier, sauf dessiner
  des courbes et retoucher une voix ; chaque bouton, piste et clip porte un nom pour les lecteurs
  d'écran. Le menu « Aide » (F1) montre les premiers pas.
- **Agents** : Fichier, « Agents… », laisse un assistant par IA lire le projet, composer, mixer,
  écouter et exporter. Coupé tant que vous ne l'ouvrez pas ; une annulation défait toute sa
  tâche ([détails](#piloter-rustudio-avec-un-agent)).
- **Récupération** : après un arrêt brutal, Rustudio propose de reprendre le projet modifié,
  à quelques secondes près. Si un plugin est en cause, il reste de côté, avec ses réglages,
  jusqu'à ce que vous cliquiez sur « Réessayer ».
- **Versions précédentes** : chaque enregistrement garde la version qu'il remplace, dans le dossier
  `<nom>.versions`. Le menu Fichier montre ce qui a changé depuis, piste par piste, et y revient ;
  « Annuler » ramène au présent.
- **Fichiers manquants** : si des sons ont été déplacés, Rustudio les cherche et propose de les
  reprendre. Tous les projets depuis la version 0.1 s'ouvrent ([format](docs/FORMAT.md)).

### Reste à valider

- Une prise micro d'une heure, et une interface audio à plus de deux entrées.
- Des plugins CLAP du commerce : seuls des plugins de test ont été essayés.
- Un vrai clavier MIDI, un contrôleur et un synthétiseur extérieur : les tests les simulent.

## Installer

| Système | Fichier | Installation |
|---|---|---|
| Windows 10 et 11 | `Rustudio-…-windows-x64.exe` | L'ouvrir. Sans droits d'administrateur |
| Ubuntu 22.04, Debian 12 et suivants | `rustudio_…_amd64.deb` | `sudo apt install ./rustudio_…_amd64.deb` |
| Autres Linux (glibc 2.35) | `rustudio-…-linux-x86_64.tar.gz` | `tar -xzf rustudio-….tar.gz -C ~/.local` |
| macOS 11 et suivants | `Rustudio-…-macos.dmg` | Glisser Rustudio dans Applications |

Ces fichiers ne sont pas signés par un éditeur reconnu. Windows peut afficher « Windows a
protégé votre ordinateur » : choisir « Informations complémentaires », puis « Exécuter quand
même ». macOS bloque la première ouverture : l'autoriser dans Réglages Système,
« Confidentialité et sécurité ».

Une fois installé, un double-clic sur un projet `.rustudio` l'ouvre.

**Mettre à jour** : quand une nouvelle version existe, un bouton l'annonce dans la barre de
menus. « Mettre à jour » la télécharge, vérifie son empreinte et l'installe pendant que vous
travaillez ; « Redémarrer Rustudio » l'ouvre ensuite sur le même projet. Rien ne se télécharge
sans ce clic, et en cas d'échec l'ancienne version reste en place. Sous Linux, le paquet
`.deb` demande votre mot de passe, l'archive non. Les versions 0.6.0 et précédentes ne savent
pas encore le faire : installer une dernière fois la nouvelle par-dessus, les réglages sont
gardés.

Rustudio cherche une version une fois par jour au plus, sur GitHub, et n'envoie rien d'autre.
Cette recherche se coupe dans « Aide », « À propos de Rustudio… ». Elle utilise `curl`.

## Piloter Rustudio avec un agent

Dans Fichier, « Agents… », cochez « Laisser un agent piloter Rustudio », choisissez ce qu'il peut
faire, puis « Copier la commande ». C'est celle d'un serveur MCP, à ajouter à votre agent :

| Système | Commande |
|---|---|
| Windows | `"…\Rustudio\rustudio-agent.exe" mcp` |
| Linux | `rustudio agent mcp` |
| macOS | `/Applications/Rustudio.app/Contents/MacOS/rustudio agent mcp` |

Rustudio doit rester ouvert. Les mêmes commandes servent dans un terminal et dans les scripts ;
sous Windows, remplacer `rustudio agent` par `rustudio-agent` :

```sh
rustudio agent tools
rustudio agent call get_project
rustudio agent call set_project '{"tempo": 92}'
```

- **Droits** : lire et écouter, modifier le projet, ou aussi enregistrer et exporter.
- **Votre accord** est demandé pour enregistrer, remplacer un fichier, ou sortir du dossier du
  projet. Sans réponse, c'est non. Un agent ne peut pas ouvrir le micro.
- **Annulation** : tout ce qu'il fait pour une demande compte pour une étape.
- **Accès** : cet ordinateur seulement, avec une clé. Un agent en ligne transmet ce qu'il lit du
  projet à son propre service.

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

Les principaux. « Aide », « Raccourcis clavier… » les montre tous, et « Préférences… » les change.

| Touche | Action |
|---|---|
| Espace | Lecture, pause |
| Début | Arrêter et revenir au début |
| ← / → | Reculer, avancer d'un temps ; d'une mesure avec Maj |
| R | Enregistrer sur les pistes armées |
| ↑ / ↓ | Changer de piste ; avec Maj, son volume |
| Maj+R / Ctrl+M / Maj+S / E | Armer la piste, la rendre muette, en solo, ouvrir ses effets |
| Alt+← / Alt+→ | Clip précédent / suivant ; avec Maj, le déplacer d'un temps |
| Alt+↑ / Alt+↓ | Passer le clip sur la piste voisine |
| Entrée | Ouvrir le clip choisi |
| Maj+F10 | Menu du clic droit |
| L / Ctrl+L | Activer la boucle / boucler sur la sélection |
| P | N'enregistrer que dans la région de la boucle |
| M | Métronome |
| T | Battre le tempo, un coup par temps |
| F | Volet de fichiers |
| Maj+M | Poser un repère à la tête de lecture |
| Ctrl+← / Ctrl+→ | Repère précédent / suivant |
| Q | Quantifier les notes sur la grille |
| Dans les notes : ← / → / Entrée | Note voisine, ou la déplacer avec Maj, ou changer sa durée avec Alt / en ajouter une |
| Dans la boîte à rythme : flèches / Entrée | Changer de pas ou de son / poser ou retirer une frappe |
| Dans les notes : ↑ / ↓ | Transposer les notes choisies ; d'une octave avec Maj. Voix : d'un demi-ton, ou de 5 centièmes avec Alt |
| → / ← / Retour arrière | Pas à pas : silence ou note plus longue / reculer / effacer le dernier pas |
| S | Scinder à la tête de lecture |
| X | Fondu enchaîné entre les clips audio voisins |
| Ctrl+D | Dupliquer |
| Ctrl en tirant la fin d'un clip audio | L'étirer au lieu de le rogner |
| Alt en tirant un clip ou un point d'ancrage | Sans la grille |
| Suppr | Supprimer |
| Ctrl+Z / Ctrl+Y | Annuler / rétablir |
| Ctrl+S / Ctrl+O / Ctrl+N | Enregistrer / ouvrir / nouveau projet |
| Ctrl+I / Ctrl+E | Importer / exporter |
| Ctrl et + ou - | Taille de toute l'interface |
| F1 | Aide |

## Architecture

| Crate | Rôle |
|---|---|
| `daw-core` | Moteur temps réel : transport, pistes, mixage, effets, synthétiseur. Aucun périphérique |
| `daw-io` | Entrées et sorties audio, claviers MIDI, décodage, export |
| `daw-plugins` | Hôte de plugins CLAP |
| `daw-agent` | Porte d'entrée des agents : protocole MCP, serveur local, ligne de commande |
| `daw-ui` | Interface et application `rustudio` |
| `clap-essai` | Plugins de test, non livrés |

Le thread audio n'alloue rien, ne libère rien et ne prend aucun verrou. Quand un projet est
lourd, jusqu'à sept autres threads calculent des pistes et des bus avec lui, sous les mêmes
règles ; le son est identique, à l'échantillon près, quel que soit leur nombre. L'interface lui
parle par des files sans verrou et des atomiques. Dans les versions de développement, une
allocation dans le callback arrête aussitôt le programme.

Les règles à respecter et l'historique des étapes sont dans la
[feuille de route](docs/FEUILLE_DE_ROUTE.md).

## Tests

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## Construire les paquets

Chaque commande se lance sur le système visé et écrit dans `target/paquets` :

```sh
powershell -ExecutionPolicy Bypass -File packaging/windows/windows.ps1   # avec Inno Setup 6
sh packaging/linux/linux.sh
sh packaging/macos/macos.sh
```

Après un changement de dépendances, `node packaging/licences.mjs` refait la liste de leurs
licences. `node packaging/icone.mjs` redessine l'icône.

## Licence

Copyright (C) 2026 GuillaumeJolyStivers

Rustudio est un logiciel libre : vous pouvez le redistribuer et le modifier selon les
termes de la licence publique générale GNU (GPL), version 3 ou, à votre choix, toute
version ultérieure. Il est distribué sans aucune garantie. Le texte complet est dans
[LICENSE](LICENSE).

80 des sons fournis viennent de [Piano Rythme](https://github.com/GuillaumeJolyStivers/Piano-app),
du même auteur, sous licence MIT.

Les dépendances gardent leurs propres licences, réunies dans
[LICENCES-TIERCES.txt](packaging/LICENCES-TIERCES.txt) et livrées avec chaque paquet.
