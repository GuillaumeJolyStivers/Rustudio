#!/bin/sh
# Construit le paquet Debian et l'archive Linux dans target/paquets.
#   sh packaging/linux/linux.sh
set -eu
cd "$(dirname "$0")/../.."

mkdir -p target
cc -O2 -c -o target/glibc.o packaging/linux/glibc.c
cargo rustc --release --locked -p daw-ui --bin rustudio -- \
    -C "link-arg=$PWD/target/glibc.o" \
    -C link-arg=-Wl,--wrap=atan2f -C link-arg=-Wl,--wrap=log10f \
    -C link-arg=-Wl,--wrap=asinf

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
architecture=$(dpkg --print-architecture)
program=target/release/rustudio
# Le paquet demande au moins la glibc dont le programme utilise des fonctions.
glibc=$(objdump -T "$program" | grep -v ' w ' | sed -n 's/.*(\{0,1\}GLIBC_\([0-9.]*\).*/\1/p' | sort -Vu | tail -1)
oldest=2.35 # Ubuntu 22.04, Debian 12
if [ "$(printf '%s\n' "$glibc" "$oldest" | sort -V | tail -1)" != "$oldest" ]; then
    echo "Le programme demande la glibc $glibc : compléter glibc.c." >&2
    exit 1
fi

out=target/paquets
root=$out/deb
rm -rf "$root"
mkdir -p "$out"
install -Dm755 "$program" "$root/usr/bin/rustudio"
install -Dm644 packaging/linux/rustudio.desktop "$root/usr/share/applications/rustudio.desktop"
install -Dm644 packaging/linux/rustudio.xml "$root/usr/share/mime/packages/rustudio.xml"
install -Dm644 crates/daw-ui/assets/rustudio.png "$root/usr/share/icons/hicolor/256x256/apps/rustudio.png"
install -Dm644 crates/daw-ui/assets/rustudio.svg "$root/usr/share/icons/hicolor/scalable/apps/rustudio.svg"
install -Dm644 LICENSE "$root/usr/share/doc/rustudio/copyright"
install -Dm644 packaging/LICENCES-TIERCES.txt "$root/usr/share/doc/rustudio/LICENCES-TIERCES.txt"

# L'archive se décompresse dans ~/.local ou /usr/local.
tar -C "$root/usr" --owner=0 --group=0 -czf "$out/rustudio-$version-linux-$(uname -m).tar.gz" bin share

mkdir "$root/DEBIAN"
cat > "$root/DEBIAN/control" <<FIN
Package: rustudio
Version: $version
Architecture: $architecture
Maintainer: GuillaumeJolyStivers <GuillaumeJolyStivers@users.noreply.github.com>
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: libc6 (>= $glibc), libgcc-s1, libasound2t64 | libasound2, libegl1, libgl1, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libwayland-cursor0, libwayland-egl1
Recommends: xdg-desktop-portal, curl
Section: sound
Priority: optional
Homepage: https://github.com/GuillaumeJolyStivers/Rustudio
Description: Station de travail audio légère
 Enregistrement, pistes MIDI, effets, automation et plugins CLAP.
FIN
dpkg-deb --root-owner-group --build "$root" "$out/rustudio_${version}_$architecture.deb"
rm -rf "$root"
echo "glibc $glibc ou plus récente"
