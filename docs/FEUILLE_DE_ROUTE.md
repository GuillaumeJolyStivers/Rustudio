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

## À venir

| Étape | Contenu | Terminé quand |
|---|---|---|
| 7. Confort d'édition | Sélection multiple, copier-coller, renommage des pistes, fondus réglables | Un montage de voix se fait entièrement à la souris et au clavier |
| 8. Boucle et métronome | Région de boucle, clic calé sur le tempo | La boucle tourne sans clic ni décalage |
| 9. Enregistrement | Entrée audio cpal, armement de piste, compensation de latence, écriture disque par file SPSC | Une prise d'une heure n'a aucune coupure et retombe en place |
| 10. Longs fichiers | Lecture depuis le disque au lieu de tout garder en mémoire | Dix fichiers d'une heure s'ouvrent sans saturer la mémoire |
| 11. Effets et bus | Égaliseur, compresseur, départs, groupes, compensation de latence | Volontairement reporté : hors du périmètre demandé pour l'instant |
| 12. MIDI et plugins | Pistes MIDI, puis hébergement CLAP | Un instrument CLAP joue une piste MIDI |

## Règles à conserver

- Le callback audio n'alloue pas, ne libère pas et ne verrouille pas. En debug,
  `assert_no_alloc` arrête le programme si une règle est enfreinte.
- L'interface modifie seulement `Project`. L'historique (`document.rs`) et le moteur
  (`sync.rs`) suivent en comparant les états : une nouvelle fonction d'édition n'a
  donc ni commande moteur ni code d'annulation à écrire.
- L'export et la lecture partagent le même moteur.
