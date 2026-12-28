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

## À valider avec du vrai matériel

À faire dès que possible, sans attendre une étape :

- une phrase jouée et enregistrée avec un vrai clavier MIDI, molettes comprises (étapes 14
  et 17) ;
- quelques plugins CLAP du commerce, instruments et effets (étape 13) ;
- une prise micro d'une heure (étape 9) ;
- l'installateur sur un autre PC Windows, le paquet Debian installé par `apt` sur un vrai
  Linux avec du son, et l'application sur un Mac (étape 23).

## Règles à conserver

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
- Une piste porte de l'audio ou des notes, jamais les deux (`Track::accepts`). Tout est
  en secondes dans `Project` ; changer le tempo passe par `Project::set_tempo_at`, qui
  déplace les clips MIDI et les courbes de leur piste.
- Les 128 pistes et les 16 bus sont construits au démarrage : en ajouter une n'alloue rien
  dans le moteur. Une piste vide ne coûte presque rien.
- Une piste gelée garde tout son contenu ; `Track::played` donne au moteur ce qu'il joue à
  la place. `Project::thaw_changed` la dégèle si son rendu ne vaut plus : un nouveau
  réglage placé avant le volume doit entrer dans `Track::renders_like`.
- Un kit joue des sons entièrement en mémoire (30 secondes au plus). Changer un `Bank` ne
  coupe pas les sons communs aux deux ; l'ancien revient à l'interface une fois muet.
- Pendant un dépôt, seul Windows donne la place de la souris (`cursor.rs`) ; ailleurs, les
  fichiers vont au kit ouvert.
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
- L'`AppId` de l'installateur Windows ne change jamais : il reconnaît la version installée.
- `clap-essai` est un plugin de test qui compte les fautes de l'hôte ; il n'est pas livré.
- L'export et la lecture partagent le même moteur. L'export utilise ses propres copies des
  plugins.
