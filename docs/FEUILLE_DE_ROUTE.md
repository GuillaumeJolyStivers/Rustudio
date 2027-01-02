# Feuille de route de Rustudio

## Fait

| Étape | Contenu |
|---|---|
| 1. Lecture | Décodage WAV/MP3/FLAC hors temps réel, lecture, pause, volume, vumètres |
| 2. Timeline et mixage | 16 pistes, formes d'onde, gain, panoramique, muet, solo, vumètre par piste |
| 3. Projet | Fichier `.rustudio` (JSON), chemins relatifs, protection contre la perte de modifications |
| 4. Annulation | 200 étapes ; un geste complet compte pour une étape |
| 5. Édition | Plusieurs clips par piste : déplacer, changer de piste, rogner, couper, dupliquer, supprimer |
| 6. Export | WAV stéréo 24 bits, rendu hors ligne par le moteur de lecture |
| 7. Confort d'édition | Sélection multiple (Ctrl+clic, rectangle), copier-coller, renommage des pistes, fondus réglables à puissance constante |
| 8. Boucle et métronome | Région de boucle exacte à l'échantillon près, raccord sans clic, métronome calé sur le tempo |
| 9. Enregistrement | Micro par défaut, armement de piste, WAV 24 bits à côté du projet, latence mesurée puis compensée. Reste à valider : une vraie prise d'une heure |
| 10. Longs fichiers | Au-delà de 30 s, lecture depuis le disque : WAV au taux du moteur lu sur place, autres formats décodés dans un fichier temporaire supprimé par le système |
| 11. Effets et bus | Égaliseur et compresseur par piste et par bus, 4 bus, départs après le volume, anticipation de 5 ms compensée partout |
| 12. Pistes MIDI | Notes dans des clips, éditeur de notes, synthétiseur intégré à 16 voix ; les clips MIDI suivent le tempo |
| 13. Plugins CLAP | Recherche dans un processus à part, instruments et effets (4 par tranche), fenêtre du plugin sous Windows, liste de réglages ailleurs, état enregistré, retard compensé. Reste à valider : des plugins du commerce |
| 14. Entrées MIDI | Claviers branchés à chaud, joués en direct sur la piste armée ou ouverte dans l'éditeur, notes enregistrées à l'instant entendu, pédale de maintien, import de fichiers `.mid` (formats 0 et 1). Reste à valider : un vrai clavier |
| 15. Fiabilité | Copie de secours du projet modifié toutes les 5 s, proposée après un arrêt brutal ; enregistrement à l'abri d'une coupure de courant ; Clippy et tests sous Windows, Linux et macOS |
| 16. Périphériques audio | Choix de la sortie, de l'entrée, de ses canaux et du tampon, sans redémarrer ; latence retenue par couple de périphériques ; écoute du micro à travers la piste armée |
| 17. MIDI expressif | Molette de hauteur, modulation et autres contrôleurs : joués en direct, enregistrés, importés des `.mid`, dessinés sous les notes, transmis aux plugins CLAP ; quantification ; décompte d'une mesure avant une prise |
| 18. Automation | Volume, panoramique, départs, effets et réglages de plugins suivent des courbes dessinées sur la timeline, par piste et par bus ; même son en lecture, en boucle et à l'export, retards des plugins compensés |
| 19. Effets d'espace et limiteur | Écho et réverbération par piste et par bus, calés sur le tempo ; limiteur sur le mixage général, actif dans un nouveau projet ; l'export garde la fin entière des effets |
| 20. Mesures et tempo | Toutes les mesures, changements de tempo et de mesure en cours de route, repris des fichiers `.mid` et réglés sur la règle ; grille, métronome, décompte, clips MIDI, échos et plugins les suivent |
| 21. Échantillonneur | Un fichier audio par touche, ou transposé sur une étendue ; dépôt sur la touche voulue, groupes qui se coupent, batterie intégrée calculée et choisie d'office pour les percussions des `.mid`. Reste à valider : un vrai dépôt à la souris |
| 22. Grands projets | 128 pistes et 16 bus ; pistes déplacées en tirant leur nom ; gel d'une piste, remplacée par son rendu audio et dégelée dès qu'on la modifie. 64 pistes égalisées et compressées, dont 40 lues sur le disque, jouent sans coupure |
| 23. Distribution | Installateur Windows sans droits d'administrateur, projets ouverts par un double-clic ; paquet Debian et archive Linux (glibc 2.35) ; image disque macOS pour puces Apple et Intel ; icône et licences des dépendances. Paquets non signés |
| 24. Confort quotidien | Dix projets récents ; repères nommés au-dessus de la règle, qui suivent les mesures ; gain, normalisation à -1 dB et inversion par clip ; fichiers rassemblés à côté du projet, sons des kits et rendus gelés compris. Un projet rassemblé, déplacé sans ses originaux, s'ouvre complet |
| 25. Export complet | Tout, la boucle ou les clips choisis ; un fichier par piste, ou par piste directe et par bus ; WAV 16, 24 et 32 bits flottants, FLAC 16 et 24 bits ; niveau visé en LUFS, crêtes sous -1 dB ; notes en `.mid`. Les fichiers de pistes directes et de bus, additionnés, redonnent le mixage sans limiteur |
| 26. Prises | Chaque passage d'une boucle devient une prise calée, au micro comme au clavier ; montage en glissant sur les prises, joints fondus sur 10 ms ; région à enregistrer (« Punch ») ; plusieurs pistes à la fois, chacune avec son entrée. Reste à valider : une interface à plus de deux entrées, et un vrai clavier en boucle |
| 27. Étirement et hauteur | Durée de 25 à 400 % sans changer la hauteur, hauteur de ±12 demi-tons sans changer la durée, par le menu du clip ou avec Ctrl en tirant sa fin ; clips audio qui suivent le tempo, d'après celui du fichier. Une boucle amenée de 90 à 120 BPM garde ses coups à moins d'une milliseconde de la grille |
| 28. Mixage avancé | Effets, plugins et courbes sur le mixage général ; compresseur d'une piste, d'un bus ou du mixage piloté par une autre piste, même muette ; saturation et porte de bruit ; niveau de la sortie en LUFS pendant la lecture. Une basse s'efface sous la grosse caisse, avec le même son en lecture et à l'export |
| 29. Écriture MIDI | Les autres clips en transparence dans l'éditeur, et le clip suivant de la piste ouvert d'un clic ; gamme du projet, accords posés d'un geste, transposition par degré, demi-ton ou octave, renversements, humanisation ; saisie pas à pas depuis un clavier MIDI, l'écran ou les lettres. Un accompagnement s'écrit sans quitter l'éditeur |
| 30. Plugins partout | Fenêtre du plugin sous Windows, Linux (X11 ou XWayland) et macOS ; préréglages annoncés par les plugins, cherchés dans un processus à part ; sorties d'un instrument envoyées chacune dans un bus, à l'heure avec la piste ; recherche par nom et favoris. Fenêtre macOS essayée avec le plugin de test |
| 31. Distribution suivante | Double-clic sur un projet sous macOS, application fermée ou déjà ouverte ; avis de nouvelle version, une recherche par jour au plus, sans téléchargement ; mise à jour par-dessus l'ancienne version sans perte de réglage ; réglages lus champ par champ et écrits sans risque de coupure. Paquets toujours non signés, faute de certificats |
| 32. Pistes organisées | Douze couleurs, reprises par les clips ; piste dupliquée avec ses clips, ses effets, ses plugins et leurs réglages ; dossiers à replier, à déplacer en bloc, à rendre muets ou solo d'un clic, dont les clips restent visibles en réduction ; modèles de piste, avec leurs bus, et de projet, dont deux fournis. Un projet de 40 pistes repliées tient dans la fenêtre d'origine, et un morceau part d'un modèle en deux clics |
| 33. Boîte à rythme | Un même motif en grille ou en cercle : une ligne ou un anneau par son, chacun avec son nombre de pas ; frappes posées d'un clic ou en glissant, réparties régulièrement, décalées en tournant. Force, chance et roulement par frappe, swing, plusieurs motifs par piste et leurs variantes, retouche pendant la lecture. Le clip se cale sur le cycle complet, se répète en s'allongeant et peut redevenir un clip de notes. Faite avant l'étape 32 |
| 34. Arrangement | Mesures insérées ou retirées depuis la règle ; partie entre deux repères, ou région tracée, à répéter, copier, déplacer ou retirer d'un clic droit ; clip répété en tirant son coin ; fondu enchaîné entre deux clips audio voisins, réglable en tirant. Doubler un refrain déplace clips, courbes, tempo et repères ensemble, et s'annule en une fois |
| 35. Sons et rythme | Volet de fichiers avec dossiers favoris et recherche dans les sous-dossiers ; un clic fait entendre un fichier, en mesure et au tempo du projet si c'est une boucle, et le glisser le dépose sur une piste, dans un kit ou sur une nouvelle piste. Tempo d'une boucle lu dans son nom ou déduit de sa durée, à corriger au besoin. Swing dans la quantification, avec la même échelle que la boîte à rythme ; tempo battu au clavier ou à la souris |
| 36. Effets à la carte | Effets intégrés et plugins dans l'ordre voulu, en les tirant par leur poignée ; égaliseur à huit bandes de six types, réglé en tirant ses points sur le spectre du son ; chorus, phaser et trémolo, libres ou calés sur le tempo ; préréglages fournis et personnels par effet. Un projet d'avant sonne à l'identique, et déplacer un effet pendant la lecture passe par un fondu de 5 ms. Corrige aussi un claquement en tournant un bouton quand « Anticiper les attaques » était coché |
| 37. Moteur de sons | Nouvel instrument, au choix dans une piste MIDI : trois sources mélangées (table d'ondes déformable, onde classique à voix superposées, FM à quatre opérateurs, corde pincée, enregistrement lu normalement ou en grains, bruit), deux filtres en série ou en parallèle, quatre enveloppes, quatre LFO libres ou calés sur le tempo, 32 liaisons d'un mouvement vers un réglage, jeu en accords ou à une voix avec glissé. Les 80 sons de l'éditeur de Piano Rythme sont fournis, avec leurs effets, et leur niveau est comparé à celui de l'original à chaque test. Un son très chargé, à 16 notes et à côté de 40 pistes, prend 28 % d'un cœur. La pression des touches s'enregistre et se dessine comme les molettes. Le panneau d'une piste montre l'essentiel, le créateur de sons tout le reste |
| 38. Créateur de sons | Une fenêtre, deux niveaux : 18 réglages aux noms parlants, ou le détail complet. 197 sons en treize familles, dont les 80 de Piano Rythme, avec recherche et favoris ; sons personnels, partagés en fichier avec leurs enregistrements ou importés de Piano Rythme. Onde dessinée à la souris ou tirée d'un fichier audio, table en relief, onde et spectre en direct ; un mouvement se relie en le tirant sur un bouton. Mélange de deux sons, « Surprise » dosable, comparaison avant/après. Chaque réglage du son s'automatise, et une note s'envoie sur une case de la boîte à rythme. Le niveau de tous les sons fournis est vérifié à chaque test |
| 39. Échantillonneur et arpégiateur | Couches selon la force, boucle à bords tirés sur le dessin du son, enveloppe et nuance par son ; un dossier de notes devient un instrument d'après le nom des fichiers. 64 voix, contre 32. Arpégiateur calé sur la mesure pour tout instrument, plugins compris : sept ordres, quatre octaves, swing, accents dessinés, touches retenues ; il égrène le clavier comme les clips, et s'y écrit note par note |
| 40. Mixage et finition | Bus envoyés dans d'autres bus, en sortie comme en départ, jusqu'à quatre à la suite ; un choix qui formerait un cercle est grisé. Limiteur en crête vraie. Fenêtre « Analyse » : spectre du centre et des côtés, corrélation stéréo, et morceau de référence écouté à la place du mixage, au même niveau. Export en MP3, AAC, Ogg Vorbis et Opus en plus de WAV et FLAC : chaque fichier est relu une fois écrit, et refait plus bas s'il dépasse -1 dB en crête vraie. ffmpeg, qui mesure à part, confirme ce plafond pour les neuf formats |
| Mise à jour en un clic | Avant l'étape 41 : la nouvelle version se télécharge et s'installe depuis Rustudio, sans repasser par l'installateur, puis se rouvre sur le même projet. Empreinte vérifiée, annulation possible, ancienne version remise en cas d'échec. Essayé en entier sous Windows ; reste à valider : un vrai Mac et un vrai paquet Debian |
| 41. Clips audio en détail | Lecture à l'envers. Attaques repérées au chargement, avec une sensibilité au choix : le clip se cale sur la grille, plus ou moins fort, se scinde ou devient un kit avec les notes qui refont son rythme. Points d'ancrage à poser et à tirer sur le clip : le son s'étire entre eux, les bords ne bougent pas. Une batterie jouée à la main, avec jusqu'à 35 ms d'écart, garde ses huit coups, chacun à moins d'une milliseconde de la grille |
| 42. Voix | Double-clic sur un clip audio : ses notes chantées, leur hauteur et son mouvement. Une note se tire à la main ou va à la hauteur juste la plus proche, gamme du projet ou demi-ton, avec une force et une stabilité au choix ; elle se scinde, et reprend sa hauteur d'origine. Le timbre ne change pas. Sur une phrase parlée de synthèse, les notes corrigées arrivent presque toutes à moins de 5 centièmes de demi-ton, et les autres sont identiques échantillon par échantillon. Volume dessiné sur le clip. Accordeur sur l'entrée, de la basse à cinq cordes à la voix |
| 43. Plusieurs cœurs | Un projet de 128 pistes, avec 40 instruments chargés et autant de réverbérations, demandait 171 % du temps disponible sur un cœur ; réparti sur huit threads, il en prend 29 %. Sur une vraie sortie son, la lecture avance de 21 s en 21 s, contre 11 s sur un seul cœur. Même son à l'échantillon près quel que soit le nombre de threads, et l'export en profite. Charge totale en bas de la fenêtre ; un clic montre celle de chaque piste |
| 44. Contrôleurs et synchronisation | Clic droit sur un volume ou un panoramique, ou bouton A pour tout autre réglage, plugins compris : « Lier à un bouton du contrôleur », puis le tourner. Le réglage attend que le bouton passe par sa valeur, donc sans saut. « Écrire » (touche W) : pendant la lecture, chaque réglage bougé dessine sa courbe, datée par ce qui s'entendait ; une prise de volume se relit à moins de 0,15 dB, ou d'un cran de contrôleur. Une piste MIDI joue un appareil extérieur, au clavier comme dans les clips. Horloge MIDI envoyée, avec départ, arrêt et position : sur une vraie sortie son, 99 % des battements partent à moins de 2 ms de ce qui s'entend, et rien ne dérive en dix minutes, même avec une carte son qui va plus vite que l'ordinateur |
| 45. Interface pour tous | Anglais en plus du français, d'après la langue du système ou au choix : environ 1 450 textes, et les noms des sons fournis. Fenêtre « Préférences » : langue, thème clair ou sombre, taille de 75 à 200 %, raccourcis à changer un par un. Menu « Aide » : neuf pages, des premiers pas aux pannes courantes. Au clavier seul : pistes, clips, notes, frappes, réglages, menus du clic droit et export ; les courbes et la retouche d'une voix restent à la souris. Un test parcourt toutes les fenêtres et refuse un bouton sans nom pour un lecteur d'écran, un autre un mot français resté dans l'interface anglaise |
| 46. Solidité | Un plugin qui fait planter Rustudio est nommé au lancement suivant et laissé de côté, avec ses réglages ; « Réessayer » le reprend. Le projet est mis à l'abri juste avant de charger un plugin ou d'ouvrir sa fenêtre, et toutes les 5 s sinon. Chaque enregistrement garde la version précédente, comparée piste par piste au projet ouvert. Fichiers déplacés retrouvés par leur nom. Format figé ([FORMAT.md](FORMAT.md)) : des projets écrits par les vraies versions 0.1 à 0.7 s'ouvrent. Essai continu : des gestes au hasard sur la vraie sortie audio, le projet relu et comparé toutes les 30 s ; il a fait corriger deux écarts à la relecture d'un projet, et une sortie son qui ne se rouvrait plus |
| 47. Pilotage par un agent | Serveur MCP intégré, coupé par défaut, ouvert à cet ordinateur seulement et protégé par une clé. 30 commandes : lire le projet, écrire des notes et des rythmes, mixer, automatiser, écouter un extrait avec ses niveaux mesurés, exporter. Trois niveaux de droits, journal, accord demandé pour enregistrer, remplacer un fichier ou sortir du dossier du projet. Les mêmes commandes servent dans un terminal. Par le vrai serveur, un agent simulé compose huit mesures avec batterie, basse et mixage, et une seule annulation rend le projet d'avant. Reste à valider : un vrai agent |

## À valider avec du vrai matériel

À faire dès que possible, sans attendre une étape :

- une phrase jouée et enregistrée avec un vrai clavier MIDI, molettes comprises (étapes 14
  et 17) ;
- quelques plugins CLAP du commerce, instruments et effets (étape 13), avec leurs fenêtres,
  leurs préréglages et leurs sorties séparées (étape 30) ;
- une prise micro d'une heure (étape 9) ;
- un vrai contrôleur, ses boutons liés et une prise d'automation ; un synthétiseur et une
  boîte à rythme extérieurs, calés dix minutes sur l'horloge (étape 44) ;
- l'accordeur avec un micro ou une guitare, et la correction d'une vraie voix chantée (étape 42) ;
- deux micros ou plus sur une interface audio, une piste chacun (étape 26) ;
- l'interface avec un vrai lecteur d'écran (Narrateur, NVDA, VoiceOver ou Orca), et un premier
  morceau enregistré et exporté en anglais par une personne qui ne parle pas français (étape 45) ;
- l'installateur sur un autre PC Windows, le paquet Debian installé par `apt` sur un vrai
  Linux avec du son, et l'application avec du son et un micro sur un vrai Mac (étape 23) ;
- un plantage d'un vrai plugin du commerce, puis sa reprise (étape 46) ;
- un vrai agent, relié par MCP, qui compose à partir d'une phrase (étape 47) ;
- la mise à jour en un clic, avec les deux versions publiées après la 0.6.0, sous Windows,
  sur un vrai Mac et avec le paquet Debian.

Un défaut trouvé pendant ces essais passe avant les étapes ci-dessous, et sort en version
0.8.x.

## À venir

Les étapes 24 à 26 ont donné la version 0.2, les étapes 27 à 29 la version 0.3, les étapes 30
et 31 la version 0.4, les étapes 32 à 35 la version 0.5, les étapes 36 à 39 la
version 0.6, les étapes 40 à 43 la version 0.7, les étapes 44 à 46 la version 0.8. La suite est
l'intelligence artificielle.

| Étape | Contenu | Terminé quand |
|---|---|---|
| **Version 0.9 : intelligence artificielle** | | |
| 48. Génération d'audio par IA | Catalogue de modèles à télécharger depuis le logiciel, avec taille, licence et matériel conseillé, reprise du téléchargement et vérification du fichier ; calcul sur cet ordinateur, processeur ou carte graphique. Boucle, bruitage ou accompagnement tiré d'un texte, au tempo et dans la gamme du projet ; variante ou suite d'un clip choisi. Plusieurs propositions à écouter dans le volet de fichiers avant dépôt. Un agent peut aussi s'en servir | Sans connexion une fois le modèle installé, une boucle demandée par écrit se dépose calée sur le projet, sans coupure de la lecture pendant le calcul |
| 49. Services de génération en ligne | Connexion aux services payants de musique, de voix et de bruitages (du type Suno, ElevenLabs ou Stable Audio), chacun avec le compte et la clé de la personne. Même fenêtre et mêmes demandes qu'à l'étape 48 : modèle local ou service au choix. Prix estimé et crédits restants quand le service les donne, plafond de dépense par mois, liste des demandes passées ; morceau reçu entier ou en pistes séparées si le service le permet | Un morceau demandé à un service arrive sur la timeline, calé sur le tempo, sans qu'aucune dépense ait eu lieu sans accord |
| 50. Voix chantée | Piste de chant, dans l'esprit de Vocaloid : paroles posées sous les notes de l'éditeur, une syllabe par note, découpées en sons et corrigeables ; hauteur, vibrato, souffle, force et timbre dessinés sous les notes ; modèles de voix à installer depuis le catalogue de l'étape 48, filtrés par langue et par usage ; chœurs tirés de la gamme du projet. Avec l'IA : paroles proposées sur un thème, chant complet tiré d'un texte et d'une mélodie, interprétation à refaire phrase par phrase, voix enregistrée rechantée par une autre | Une personne qui ne chante pas écrit un couplet et l'entend chanté en français, puis change un mot sans refaire le reste |

### Points délicats

- **Étapes 37 et 38** : le synthétiseur actuel (une onde, une enveloppe, un filtre) reste tel
  quel pour les anciens projets. Le créateur part de l'éditeur de sons de
  [Piano Rythme](https://github.com/GuillaumeJolyStivers/Piano-app), sous licence MIT :
  tables, réglages et banque se reprennent, mais son moteur est celui du navigateur et tout
  est à réécrire. Il a une table, un modulateur FM, un filtre, une enveloppe et des
  mouvements fixes : c'est là que Rustudio va plus loin. Les tables sont calculées hors du
  callback, avec une version par octave pour ne pas siffler dans l'aigu.
- **Étape 48** : elle commence par un choix de modèles, sur la qualité, la taille et la licence : la
  licence d'un modèle peut interdire un usage commercial, et s'affiche avant le téléchargement. Rien ne se
  télécharge sans un clic. Le calcul tourne dans un processus à part, comme l'examen des plugins : il peut
  manquer de mémoire sans emporter le projet. Un modèle n'est accepté que dans un format sans code
  exécutable. Le résultat est un fichier audio ordinaire du projet, avec sa demande et son modèle
  en mémoire pour le refaire.
- **Étape 49** : seuls les services qui offrent une API officielle sont branchés, jamais un accès
  détourné ; à vérifier pour chacun au moment de commencer, Suno compris. Un connecteur par service, derrière
  une interface commune avec l'étape 48. Les clés vont dans le coffre du système, jamais dans le
  projet, les réglages ou un journal. Rien ne part sans un clic : la fenêtre montre ce qui est
  envoyé, texte ou extrait audio. Un agent ne dépense rien sans accord. Les droits sur le morceau
  obtenu dépendent du service et de l'abonnement : ils sont notés avec le fichier.
- **Étape 50** : elle s'appuie sur l'étape 42 pour les courbes de hauteur et sur l'étape 48 pour le
  calcul et le catalogue. Le chant n'est pas calculé dans le callback : chaque phrase est préparée à
  part, gardée, et refaite seulement si elle change. Le catalogue dit ce que chaque modèle permet
  (langues, chant d'après des notes ou chanson entière, changement de voix, licence) et ne juge pas
  le rendu : il progressera avec les modèles. Paroles, notes et courbes restent dans le projet,
  indépendantes du modèle : en changer refait le chant sans rien réécrire. Imiter la voix
  d'une personne réelle demande son accord : Rustudio n'installe que des voix dont l'origine est
  déclarée, et le rappelle avant d'en créer une.

  Modèles candidats, d'après leurs pages officielles lues le 28 décembre 2026 (à relire au moment
  de commencer) :

  | Modèle | Ce qu'il permet | Langues annoncées | Licence |
  |---|---|---|---|
  | Voix DiffSinger | Chant d'après notes et paroles, une voix par fichier | Selon la voix. OpenUtau sait découper les paroles en français, anglais, allemand, espagnol, italien, portugais, russe, ukrainien, finnois, japonais, coréen, chinois, cantonais, thaï et filipino | Propre à chaque voix |
  | SoulX-Singer | Chant d'après notes ou mélodie, imitation d'un timbre, changement de voix | Mandarin, anglais, cantonais ; changement de voix sans limite de langue | Apache 2.0 |
  | ACE-Step 1.5 | Chanson entière d'après paroles et style, reprise d'un passage | 50 codes de langue, dont français, anglais, espagnol, allemand, italien, portugais, japonais, coréen, chinois et arabe | MIT |
  | HeartMuLa | Chanson entière d'après paroles et style | « Presque toutes les langues », sans liste | Apache 2.0 |
  | YuE2 | Chanson entière d'après paroles et style | Liste à vérifier | Poids non commerciaux (CC BY-NC 4.0 et permission ajoutée) |

### Hors étapes

- Paquets signés : dès que des certificats Windows et Apple sont achetés. Terminé quand
  Windows et macOS ouvrent Rustudio sans avertissement.
- Écartés jusqu'à la version 0.9 : le format VST3, dont l'hôte demande beaucoup de travail ; la
  vidéo ; le travail à plusieurs en ligne.

## Règles à conserver

- Un agent passe par `Project`, comme l'interface, jamais par le moteur. Ses commandes
  (`agent/edit.rs`) travaillent sur une copie : refusées, elles n'ont rien changé.
  `Document::commit_agent` réunit celles d'une même tâche en une étape, séparée des gestes de la
  personne ; elles attendent qu'elle lâche la souris.
- Un texte lu dans un projet, un nom de fichier ou un argument d'agent est une donnée : il ne donne
  aucun droit. Enregistrer, écraser un fichier ou sortir du dossier du projet passe par
  `Question`, et l'absence de réponse vaut refus. Aucune commande n'ouvre le micro.
- Le serveur des agents n'écoute que cet ordinateur, exige sa clé et refuse toute page web
  (en-tête `Origin`). Une nouvelle commande se déclare dans `daw-agent/tools.rs`, avec son droit
  et la forme de ses arguments, vérifiée avant d'arriver à la fenêtre.
- Le thread audio n'envoie aucun message MIDI : il date ses tampons dans une file, et
  `midi_out.rs` envoie quand la position s'entend. Un saut de lecture se reconnaît à la
  position, jamais aux dates, que le pilote peut corriger.
- L'automation écrite (`writer.rs`) compare les réglages au début et à la fin d'une image :
  un nouveau réglage de `Target` s'écrit sans code de plus. Une action qui change l'ordre des
  pistes passe après `Writer::end`.
- Le callback audio n'alloue pas, ne libère pas et ne verrouille pas. En debug,
  `assert_no_alloc` arrête le programme si une règle est enfreinte.
- L'interface modifie seulement `Project`. L'historique (`document.rs`) et le moteur
  (`sync.rs`) suivent en comparant les états : une nouvelle fonction d'édition n'a
  donc ni commande moteur ni code d'annulation à écrire.
- Un clip sur disque n'est jamais attendu par le callback : si une page manque, la
  lecture s'éteint en fondu et reprend sur place. Pendant une prise, elle continue et
  le passage est muet.
- Toutes les pistes ont le même retard, tous les bus aussi : un effet qui retarde le son
  passe par `Effects::set_latency`, et le reste du mixeur s'aligne. Ce retard ne change
  que dans le silence.
- L'ordre d'une tranche (`Order`) contient toujours toutes ses étapes, même coupées ou sans
  plugin. Déplacer un plugin change son étape, jamais son rang dans la liste. Un nouvel effet
  entre dans `EffectKind::ALL` : les anciens projets le reçoivent à sa place habituelle.
- L'attente qui aligne les tranches suit leur dernier plugin ; l'anticipation reste à l'étape du
  compresseur. Limite connue : un plugin à retard placé après un compresseur piloté fait agir
  celui-ci en retard d'autant.
- `tests/old_chain.rs` compare le son d'un ancien projet à celui relevé dans la version 0.5 : il
  ne se corrige pas pour faire passer un changement.
- Les filtres de l'égaliseur sont à variables d'état : la forme directe, prise dans les versions
  0.1 à 0.5, ajoutait une forte bosse de grave quand la fréquence d'un coupe-bas sautait. À réglage
  fixe, le son est le même ; sous une courbe rapide, il diffère d'au moins 50 dB sous la crête.
- Afficher un réglage ne doit pas le modifier : un curseur au nombre de décimales fixe arrondit
  la valeur qu'on lui montre.
- Une piste porte de l'audio ou des notes, jamais les deux (`Track::accepts`). Tout est
  en secondes dans `Project` ; changer le tempo passe par `Project::set_tempo_at`, qui
  déplace les clips MIDI et les courbes de leur piste.
- Les 128 pistes et les 16 bus sont construits au démarrage : en ajouter une n'alloue rien
  dans le moteur. Une piste vide ne coûte presque rien.
- Une piste gelée garde tout son contenu ; `Track::played` donne au moteur ce qu'il joue à
  la place. `Project::thaw_changed` la dégèle si son rendu ne vaut plus : un nouveau
  réglage placé avant le volume doit entrer dans `Track::renders_like`.
- Rassembler (`collect.rs`) ne touche jamais aux originaux. Le projet n'adopte les copies
  qu'une fois chargées, et `Document::relocate` les adopte aussi dans l'historique. Tout
  nouveau type de fichier doit figurer dans `Project::files` et `files_mut`.
- Un kit joue des sons entièrement en mémoire (30 secondes au plus). Changer un `Bank` ne
  coupe pas les sons communs aux deux ; l'ancien revient à l'interface une fois muet.
- Pendant un dépôt, seul Windows donne la place de la souris (`cursor.rs`) ; ailleurs, les
  fichiers vont au kit ouvert.
- Sous Windows, « la sortie du système » s'ouvre sur un thread de service que n'importe quel
  composant peut dérégler : `devices.rs` passe alors par l'appareil nommé (`tests/reopening.rs`).
- Seule `TempoMap` (`daw-core/tempo.rs`) convertit les secondes en mesures. Le moteur coupe
  ses blocs aux changements : tempo et mesure sont constants dans chacun.
- Les courbes sont lues tous les 64 échantillons de la timeline, jamais du bloc reçu
  (`Clock`, dans `daw-core/automation.rs`) : la lecture et l'export tombent sur les mêmes
  instants. Chaque valeur passe par le lissage habituel du réglage. Celles d'un plugin sont
  rangées dans son `PluginSlot` et le suivent quand on le déplace.
- L'écho et la réverbération occupent quelques mégaoctets par tranche : `EngineSync` les
  alloue (`Space`) au premier usage et les confie au moteur. Un effet qui résonne le dit par
  `is_ringing` : c'est ce qui garde la tranche éveillée, et ce qui prolonge l'export.
- Le limiteur est le dernier maillon, métronome compris. Son avance de 1,5 ms compte dans
  `AudioProcessor::latency`.
- Le processeur audio traverse la pile du thread principal, d'un mégaoctet sous Windows :
  ses gros tampons vont sur le tas.
- Le moteur ne connaît que le trait `daw_core::Plugin`. Tout ce qui est propre à CLAP est
  dans `daw-plugins`, où `Rack` rapproche les plugins chargés de ceux du projet. Un plugin
  n'est désactivé ou détruit qu'une fois sa moitié audio rendue par le moteur.
- Lire un fichier `.clap` exécute son code : la recherche passe toujours par
  `probe_in_child`. Un plugin chargé dans un projet tourne en revanche dans Rustudio.
- La fenêtre d'un plugin a une version par système (`window_*.rs`), à la même interface ;
  ce qui est propre à CLAP est dans `gui.rs`. Sous Linux, elle a sa propre connexion X11, et
  le plugin vit des minuteries et descripteurs confiés à l'hôte (`events.rs`), servis par
  `Rack::update` : `Rack::wait` dit quand le rappeler.
- Une sortie séparée évite les effets et le volume de sa piste, mais suit le mute et le solo.
  Elle attend le retard de la piste (`side.rs`). Une piste qui en a ne se gèle pas.
- La police de l'interface n'a pas de symboles : une icône se dessine.
- Les notes d'un clavier vont du thread du pilote au thread audio par `LiveInput`, sans
  passer par l'interface. Le verrou de `daw-io/midi.rs` n'est partagé qu'entre claviers et
  interface. Une note commencée a toujours une fin (`Keys`), même clavier débranché.
- L'écoute du micro relie deux threads audio par une file (`daw-core/monitor.rs`), dont la
  lecture accélère ou ralentit un peu pour garder un retard court. Changer de sortie recrée
  le moteur : l'entrée est alors rouverte aussi. La latence d'une prise dépend du couple
  entrée et sortie, et du tampon.
- La copie de secours (`recovery.rs`) appartient à une session par un fichier verrou que le
  système libère si Rustudio s'arrête. Elle n'est effacée que si le projet est enregistré,
  abandonné par l'utilisateur, ou repris par une autre session.
- Mise en forme, Clippy et tests passent sous Windows et sous Linux (Ubuntu dans WSL) avant
  toute fusion dans `main`. GitHub ne teste que macOS, pour une version à publier.
- Après un changement de dépendances, relancer `node packaging/licences.mjs`. Le paquet
  Linux ne doit pas demander plus que la glibc 2.35 : `linux.sh` le vérifie, et
  `glibc.c` ramène à leur version d'origine les fonctions trop récentes.
- L'application macOS reçoit les projets du Finder par un événement (`opened.rs`), à
  écouter avant la fin du lancement. `packaging/macos/essai.sh` l'essaie sur GitHub.
- Un nouveau réglage a une valeur par défaut : un réglage incompris ne fait pas perdre les
  autres (`settings.rs`).
- L'`AppId` de l'installateur Windows ne change jamais : il reconnaît la version installée.
- Les noms des paquets publiés ne changent jamais : les versions installées les cherchent
  (`Installation::package`). Une mise à jour ne s'installe que sur un clic, après vérification
  de l'empreinte donnée par GitHub, et une version qui n'arrive pas laisse l'ancienne revenir.
- `RUSTUDIO_ESSAI_MAJ` donne l'adresse d'un serveur d'essai, en version de développement
  seulement.
- `clap-essai` est un plugin de test qui compte les fautes de l'hôte ; il n'est pas livré.
- L'export et la lecture partagent le même moteur. L'export utilise ses propres copies des
  plugins.
- Un passage exporté est rendu depuis le début du projet, et le début est jeté : c'est ce qui
  garde les échos et les notes tenues.
- Un fichier par piste emporte sa part des effets de bus. Un compresseur de bus réagit
  pourtant à la somme : seule la répartition par piste directe et par bus redonne alors
  exactement le mixage. Les fichiers séparés ignorent toujours
  le limiteur et les effets du mixage général.
- Le niveau visé passe par un rendu intermédiaire en virgule flottante, à côté du fichier
  demandé ; un fichier plafonné, compressé ou à un autre taux aussi. Le plafond est en crête
  vraie (`true_peak.rs`), avec 0,05 dB de marge dans le limiteur.
- Un encodeur avec perte déplace les crêtes. Chacun (`compressed.rs`) décode donc ce qu'il vient
  d'écrire, et l'export recommence avec un plafond plus bas tant que le résultat dépasse. Un
  nouveau format doit rendre la même mesure.
- Une prise écrit un seul fichier par piste, tous passages bout à bout, et tous les fichiers
  ont le même nombre d'échantillons : rien ne se passe au retour de la boucle.
  `takes::passes` les découpe après coup, d'après les repères de lecture.
- Un clip garde toutes ses prises (`Clip::takes`), et son propre contenu est la copie à jour
  de la prise choisie : on ne change de prise que par `Clip::choose_take`. Un montage, ce
  sont des clips jointifs qui ont chacun leur choix.
- `Track::regions` fond les joints entre deux prises avec le son enregistré au-delà du
  joint : c'est la seule source des régions, en lecture, au gel et à l'export.
- Rustudio n'efface jamais un fichier de prise, même oubliée : l'annulation peut la rappeler.
- Pendant une prise, `EngineSync::mute_part` tait ce qu'elle remplace. Le moteur peut alors
  se croire vide : les boutons d'arrêt ne dépendent pas de lui.
- L'écoute du micro ne passe que par la dernière piste audio armée.
- L'étirement (`daw-io/stretch.rs`) est calculé par le thread qui décode, jamais dans le
  callback. Il n'est pas enregistré : le projet ne garde que les réglages et le fichier
  d'origine, et `Media` recalcule à l'ouverture. Un clip se lit par `Media::of_clip`, pas par
  `Media::get`, qui rend le fichier tel quel.
- Dans un clip, `offset`, `length` et les fondus se comptent en secondes étirées. Tout
  changement de durée passe donc par `Clip::reshape`, qui recale aussi les prises.
- Pendant le calcul, `EngineSync::update` garde les clips déjà envoyés : l'ancien son joue.
- Un clip audio qui suit le tempo prend celui de son début. S'il enjambe un changement de
  tempo, il faut le scinder à cet endroit.
- Une attaque est recopiée sans étirement autour de son premier échantillon : c'est ce qui
  garde les batteries nettes. Toutes les voies d'un fichier tournent de la même phase.
- Le mixeur a six étages : pistes, quatre rangs de bus (`MAX_BUS_CHAIN`), mixage général. Les
  tranches d'un étage ont le même retard ; `AudioProcessor::latency` les additionne. Un son qui
  saute un étage attend dans `Waiting` (`buses.rs`). L'interface refuse un cercle ou une chaîne
  trop longue avec la même fonction que le moteur, `bus_links_fit`.
- Un compresseur piloté (`sidechain.rs`) désigne sa piste par son rang : tout ce qui déplace,
  supprime ou extrait des pistes passe par `Project::move_track`, `remove_track` ou
  `keep_tracks`, qui renumérotent. `possible_drivers` et l'ouverture d'un projet écartent les
  cercles ; le moteur en coupe un qui passerait quand même.
- Un pilote est écouté après ses effets et avant son volume. Une piste muette doit donc rester
  calculée. Vers un bus ou le mixage général, son signal attend autant que le leur.
- Un compresseur piloté n'anticipe pas : le son du pilote n'est connu qu'à la fin de l'étage.
- Geler une piste ou l'exporter seule emporte ses pilotes, muets. Modifier un pilote dégèle ce
  qui le suit. Un export limité à des clips choisis n'entend que ceux-là, pilotes compris.
- Le moteur ne publie que l'énergie de chaque dixième de seconde (`Weighting`). L'historique et
  le calcul des LUFS (`LoudnessHistory`) restent côté interface.
- L'éditeur de notes ne modifie qu'un clip à la fois ; les autres sont seulement dessinés. Les
  calculs sur les notes (`harmony.rs`) ne connaissent ni l'écran ni le projet.
- Un clip lié à un motif (`Clip::pattern`) garde de vraies notes, récrites par
  `Project::follow_patterns` dès que le projet change : lecture, export et fichier `.mid` n'en
  savent rien, et le moteur n'a pas changé. Ces notes ne se retouchent donc pas une à une ; y
  enregistrer, ajouter des prises ou supprimer le motif détache le clip, notes comprises.
- Le motif part du début du contenu du clip, pas de la tête de mesure : scinder ou rogner ne
  décale rien. La chance se tire de la touche, du tirage choisi et de la place dans le morceau
  (`Pattern::draw`) : deux copies du clip diffèrent, mais chaque lecture et l'export sont
  identiques.
- Des lignes de longueurs différentes ne repartent ensemble qu'au bout d'un cycle, proposé
  comme longueur du clip jusqu'à 64 mesures. Un motif a 32 lignes de 64 pas au plus.
- Un dossier n'a pas de rang : sa place est celle de sa première piste, et ses pistes se
  suivent toujours. Tout déplacement passe par `place_track`, `place_folder` ou
  `add_folder`, qui renvoient des `Moves` : ce qui désigne une piste par son rang les suit.
- Le moteur ne connaît pas les dossiers. `Project::heard` donne le muet et le solo d'une piste,
  dossier compris ; l'export et le gel passent par `dissolve_folders`.
- Replier un dossier s'enregistre avec le projet, mais n'est pas une étape d'annulation
  (`copy_folds`).
- Une piste copiée reçoit des clips, des plugins et des motifs aux identifiants neufs. Gelée,
  elle partage le rendu de l'original jusqu'à ce que l'une des deux change.
- Un modèle de piste est un projet d'une piste, avec les bus qu'elle utilise. À l'ajout, un bus
  de même nom sert tel quel, sinon il est créé. Un modèle ne copie pas les fichiers audio :
  les déplacer le casse.
- Toute opération sur le morceau entier (`arrange.rs`) est une suite de tranches de l'ancien
  morceau, remises bout à bout. Une tranche garde son tempo et sa mesure : elle bouge d'un
  bloc en secondes. Ce qui est daté dans `Project` doit être déplacé là aussi.
- Les parties sont arrondies aux mesures : la suite reste ainsi sur la grille.
- Un fondu enchaîné n'est pas enregistré à part : deux clips se chevauchent, et leurs fondus
  durent autant (`joints.rs`). Il prend le son au-delà de la jonction, d'un seul côté s'il
  le faut. Deux moitiés d'un clip coupé n'en reçoivent pas : le niveau y ferait une bosse.
- Les attaques viennent toujours du fichier tel quel (`LoadedAudio::attacks`), puis sont
  placées par `Stretch::place` : étirer un clip ne change pas ce qui est repéré.
- Un son est ancré, étiré, transposé, puis retourné (`Shape`). Retourner d'abord abîmerait les
  attaques. Les points d'ancrage sont donc comptés à l'endroit ; `Clip::forward` remet un clip
  à l'endroit le temps d'un calcul.
- Caler un clip fixe ses deux bords : ce qui l'entoure, et les autres clips du même fichier,
  ne bougent pas. Une seule attaque par trait de grille, sinon deux coups n'en feraient qu'un.
- Une coupe sur une attaque passe 3 ms avant elle : le court fondu d'un bord l'adoucirait.
- Une voix est corrigée avant tout le reste (`Shape`, `tuning.rs`) : ses notes se comptent dans le
  fichier. Chaque période est déplacée, jamais étirée : le timbre reste. Un nombre entier de
  périodes remplace la note, pour se raccorder aux voisines sans y toucher.
- Seules les notes corrigées sont dans le projet. Les autres sont relues dans le fichier à
  l'ouverture de l'éditeur (`voice.rs`) : améliorer le découpage ne change aucun ancien projet.
- Le volume dessiné se compte comme le début du clip (`offset`) : rogner ou couper le laisse en
  place. Ce qui déplace le contenu sans déplacer le son (`start_content_at`) décale aussi ses points.
- `snapshot.rs` dessine l'interface sans carte graphique pendant les tests, si
  `RUSTUDIO_IMAGES` donne un dossier : utile quand l'écran est en veille, où la vraie fenêtre
  reste blanche.
- Une piste se calcule en deux temps : `render`, sur n'importe quel thread et dans son propre
  tampon, puis `mix`, sur le thread audio et toujours dans le même ordre. Une somme d'arrondis
  dépend de l'ordre : c'est ce qui garde le son identique.
- `team.rs` tient tout le partage entre threads. Le thread audio prend des tâches lui aussi, et
  n'attend que celles déjà commencées, jamais un réveil. Les pilotes de compresseurs passent
  dans une vague précédente ; les bus, étage par étage.
- Un petit projet reste sur un thread : réveiller les autres coûterait plus. `load.rs` en décide
  d'après le travail récent.
- Windows ne signale pas un calcul trop lent comme une coupure : le moteur compte lui-même ses
  blocs en retard (`late_blocks`). `cargo run --release -p daw-core --example charge` mesure des
  projets types.
- L'écoute du volet de fichiers est une voix du moteur hors du projet (`daw-core/preview.rs`) :
  toujours en mémoire, après les effets du mixage général, avant son volume et le limiteur.
  L'export ne la connaît pas. Une boucle déduit sa place de l'instant du projet, à chaque bloc : elle
  reste en mesure quand la lecture saute. À l'arrêt, elle tourne seule.
- Le morceau de référence (`daw-core/reference.rs`) remplace la sortie après toutes les mesures :
  vumètres, LUFS et crête vraie restent ceux du mixage. Seule la fenêtre d'analyse montre ce qui
  s'entend. Il n'est pas dans `Project::files` : le projet joue, s'exporte et se rassemble sans lui.
- `audition.rs` prépare ce son à part de `Media`, avec le même étirement que le clip une fois
  déposé. Il devine les boucles : un nom ou une durée ne suffit que si le son compte un nombre
  entier de temps. Le choix fait à la main l'emporte, et vaut jusqu'à la fermeture.
- Une boucle déposée suit le tempo et dure un nombre entier de temps ; un fichier ajouté par
  « Importer » ou depuis l'explorateur reste tel quel.
- Une série de coups pour battre le tempo ne fait qu'une étape d'annulation (`Taps::is_running`).
- La gamme est enregistrée avec le projet, mais ne change rien au son : seul l'éditeur la lit.
- Le pas à pas (`steps.rs`) a son propre curseur : la tête de lecture ne dépasse pas la fin du
  projet. Un accord se pose au relâchement de sa dernière touche : une seule annulation, et
  le moteur n'est pas réglé pendant qu'il sonne.
- Les lettres du pas à pas comptent par leur place, pas par leur nom : la même disposition
  sert en AZERTY et en QWERTY. `PianoRoll::keys` passe donc avant les raccourcis.
- Un texte montré passe toujours par `tr!`, `trf!` ou `Text` (`daw-core/lang.rs`), français puis
  anglais. Un nom écrit dans un fichier ou qui sert de clé reste en français : seul son affichage
  change (`sounds::shown`).
- Un raccourci est un `Gesture` (`shortcuts.rs`), jamais une touche lue ailleurs ; menus, bulles et
  aide affichent le sien. Font exception les touches d'un éditeur qui a le focus.
- Flèches et Entrée vont d'abord à ce qui a le focus ; les raccourcis ne les prennent que sur une
  piste, un clip, ou quand rien n'a le focus (`Timeline::owns`).
- Un réglage prend son nom, pour un lecteur d'écran, dans le texte à sa gauche (`names.rs`). Un
  bouton qui ne montre qu'un signe utilise `says`, une zone dessinée `region`.
- `App::with` ouvre la fenêtre entière sans son ni plugins : `app/trial.rs` la conduit au clavier.
- Tout appel à un plugin passe par `Watch` (`daw-plugins/crash.rs`) : `enter` dans le callback,
  sans allocation ni attente ; `attempt`, qui écrit une note sur le disque, pour le charger ou ouvrir
  sa fenêtre. C'est ce qui nomme le coupable après un plantage.
- Ce qui risque de tout faire planter est précédé de `Recovery::secure`.
- Un nouveau champ de `Project` doit se voir dans `compare.rs`, et suit les règles de
  [FORMAT.md](FORMAT.md). Les projets de `crates/daw-ui/tests/projets/` ne se modifient pas.
- `endurance` (`app/trial.rs`) travaille au hasard sur la vraie sortie audio, et relit ce qu'il
  enregistre : à relancer avant une version. `RUSTUDIO_ESSAI_MINUTES` en donne la durée.
