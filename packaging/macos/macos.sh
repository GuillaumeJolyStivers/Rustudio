#!/bin/sh
# Construit Rustudio.app et son image disque dans target/paquets, pour les Mac à
# puce Apple et Intel.
#   sh packaging/macos/macos.sh
set -eu
cd "$(dirname "$0")/../.."

export MACOSX_DEPLOYMENT_TARGET=11.0
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo build --release --locked -p daw-ui --target aarch64-apple-darwin --target x86_64-apple-darwin

out=target/paquets
folder=$out/dmg
contents=$folder/Rustudio.app/Contents
rm -rf "$folder"
mkdir -p "$contents/MacOS" "$contents/Resources"
lipo -create -output "$contents/MacOS/rustudio" \
    target/aarch64-apple-darwin/release/rustudio target/x86_64-apple-darwin/release/rustudio
sed "s/@VERSION@/$version/" packaging/macos/Info.plist > "$contents/Info.plist"
plutil -lint "$contents/Info.plist"
cp crates/daw-ui/assets/rustudio.icns LICENSE packaging/LICENCES-TIERCES.txt "$contents/Resources/"

# Signature locale, exigée par les puces Apple. Sans compte de développeur Apple,
# macOS demande encore à l'utilisateur d'autoriser la première ouverture.
codesign --force --sign - "$folder/Rustudio.app"
codesign --verify --strict "$folder/Rustudio.app"
ln -s /Applications "$folder/Applications"
hdiutil create -volname Rustudio -srcfolder "$folder" -ov -format UDZO \
    "$out/Rustudio-$version-macos.dmg"
rm -rf "$folder"
