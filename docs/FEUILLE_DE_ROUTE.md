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

## À venir

Rien de planifié.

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
  en secondes dans `Project` ; changer le tempo passe par `Project::set_tempo`.
- Le moteur ne connaît que le trait `daw_core::Plugin`. Tout ce qui est propre à CLAP est
  dans `daw-plugins`, où `Rack` rapproche les plugins chargés de ceux du projet. Un plugin
  n'est désactivé ou détruit qu'une fois sa moitié audio rendue par le moteur.
- Lire un fichier `.clap` exécute son code : la recherche passe toujours par
  `probe_in_child`. Un plugin chargé dans un projet tourne en revanche dans Rustudio.
- Les notes d'un clavier vont du thread du pilote au thread audio par `LiveInput`, sans
  passer par l'interface. Le verrou de `daw-io/midi.rs` n'est partagé qu'entre claviers et
  interface. Une note commencée a toujours une fin (`Keys`), même clavier débranché.
- `clap-essai` est un plugin de test qui compte les fautes de l'hôte ; il n'est pas livré.
- L'export et la lecture partagent le même moteur. L'export utilise ses propres copies des
  plugins.
