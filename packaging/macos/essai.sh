#!/bin/sh
# Essaie l'image disque sur un Mac de test : installe Rustudio dans Applications, ouvre
# un projet comme le Finder, puis un second dans l'application déjà ouverte.
#   sh packaging/macos/essai.sh target/paquets/Rustudio-….dmg dossier-des-captures
# Remplace l'application et les réglages : refuse de tourner ailleurs que sur GitHub.
set -eu
[ -n "${GITHUB_ACTIONS:-}" ] || { echo "Réservé aux tests de GitHub." >&2; exit 1; }
image=$1
captures=$2
settings="$HOME/Library/Application Support/Rustudio/reglages.json"
mkdir -p "$captures"
folder=$(mktemp -d)

volume=$(hdiutil attach -nobrowse "$image" | sed -n 's|.*\(/Volumes/.*\)|\1|p')
rm -rf /Applications/Rustudio.app
cp -R "$volume/Rustudio.app" /Applications/
hdiutil detach "$volume" > /dev/null
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister \
    -f /Applications/Rustudio.app

for name in Premier Second; do
    cat > "$folder/$name projet.rustudio" <<FIN
{"version":1,"project":{"tempo":120,"master_db":0,"tracks":[]}}
FIN
done

# Un réglage d'une version précédente, à retrouver après la mise à jour.
mkdir -p "$(dirname "$settings")"
echo '{"plugin_folders":["/Dossier/garde"],"updates":{"automatic":false}}' > "$settings"

# Attend que le projet « $1 » soit en tête des projets récents.
wait_for() {
    for _ in $(seq 40); do
        if grep -A1 '"recent"' "$settings" | grep -q "$1 projet.rustudio"; then
            return 0
        fi
        sleep 1
    done
    echo "« $1 projet » ne s'est pas ouvert." >&2
    screencapture -x "$captures/echec.png" || true
    cat "$settings" >&2
    return 1
}

# Sans nommer l'application : c'est l'association du fichier qui compte.
open "$folder/Premier projet.rustudio"
wait_for Premier
echo "Projet ouvert au lancement."
first=$(pgrep -x rustudio)
sleep 3
screencapture -x "$captures/premier.png" || true
open "$folder/Second projet.rustudio"
wait_for Second
if [ "$(pgrep -x rustudio)" != "$first" ]; then
    echo "Le second projet a relancé l'application." >&2
    exit 1
fi
echo "Projet ouvert dans l'application déjà lancée."
sleep 2
screencapture -x "$captures/second.png" || true
grep -q /Dossier/garde "$settings"
echo "Réglages gardés."
kill "$first"
rm -rf "$folder"
