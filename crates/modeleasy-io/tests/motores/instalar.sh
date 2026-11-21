#!/bin/sh
# Prepara los importadores de verdad para los tests opcionales de
# `crates/modeleasy-io/tests/motores.rs`: gltf-validator de Khronos y three.js
# (en Node) y Godot sin interfaz. Uso:
#   sh crates/modeleasy-io/tests/motores/instalar.sh [carpeta]
#   MODELEASY_ENGINES=carpeta cargo test -p modeleasy-io --test motores
# Por defecto la carpeta es ~/.cache/modeleasy-engines.
set -eu
DIR="${1:-${MODELEASY_ENGINES:-$HOME/.cache/modeleasy-engines}}"
GODOT_VERSION="4.7.2-stable"
mkdir -p "$DIR"
cd "$DIR"

command -v node >/dev/null || { echo "falta node (Node.js 18 o más)"; exit 1; }
[ -f package.json ] || echo '{"private": true}' > package.json
npm install --no-audit --no-fund three@0.170.0 gltf-validator@2.0.0-dev.3.10

if [ ! -x godot ]; then
    zip="Godot_v${GODOT_VERSION}_linux.x86_64.zip"
    curl -fL -o "$zip" "https://github.com/godotengine/godot/releases/download/${GODOT_VERSION}/$zip"
    unzip -o "$zip"
    mv "Godot_v${GODOT_VERSION}_linux.x86_64" godot
    rm "$zip"
fi
./godot --version
echo "Listo. Ejecuta: MODELEASY_ENGINES=$DIR cargo test -p modeleasy-io --test motores"
