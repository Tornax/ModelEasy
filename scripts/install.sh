#!/bin/sh
# Instala ModelEasy para el usuario actual: binarios en ~/.local/bin y un
# lanzador con icono en el menú de aplicaciones. Con --desinstalar lo quita.
set -eu
cd "$(dirname "$0")/.."

# El servidor MCP no: Claude lo lanza desde target/release (ver .mcp.json).
bins="modeleasy modeleasy-gui"
apps="$HOME/.local/share/applications"
icons="$HOME/.local/share/icons/hicolor"

refresh() {
    # Sin esto GNOME puede seguir mostrando un icono genérico hasta reiniciar la sesión.
    if command -v gtk-update-icon-cache >/dev/null; then
        [ -f "$icons/index.theme" ] || cp /usr/share/icons/hicolor/index.theme "$icons/" 2>/dev/null || true
        gtk-update-icon-cache -f -t "$icons" >/dev/null 2>&1 || true
    fi
    command -v update-desktop-database >/dev/null && update-desktop-database "$apps" || true
}

if [ "${1:-}" = "--desinstalar" ]; then
    for bin in $bins; do rm -f "$HOME/.local/bin/$bin"; done
    rm -f "$apps/modeleasy.desktop" "$icons/scalable/apps/modeleasy.svg"
    for size in 16 24 32 48 64 128 256 512; do rm -f "$icons/${size}x${size}/apps/modeleasy.png"; done
    refresh
    echo "ModelEasy desinstalado (las escenas y ~/.local/state/modeleasy no se tocan)."
    exit 0
fi

cargo build --release -p modeleasy-cli -p modeleasy-gui
mkdir -p "$HOME/.local/bin" "$apps" "$icons/scalable/apps"
# Copias, no enlaces: target/ apunta a una caché que se puede limpiar.
for bin in $bins; do
    install -m 755 "target/release/$bin" "$HOME/.local/bin/$bin"
done
install -m 644 assets/modeleasy.svg "$icons/scalable/apps/modeleasy.svg"
for size in 16 24 32 48 64 128 256 512; do
    mkdir -p "$icons/${size}x${size}/apps"
    install -m 644 "assets/icons/modeleasy-$size.png" "$icons/${size}x${size}/apps/modeleasy.png"
done
# Sin argumento, la interfaz reabre la última escena; «Abrir…» (Ctrl+O) elige otra.
# Sin MimeType: las escenas son .json corrientes y GNOME la haría la aplicación por
# defecto de todos los JSON si no hay otra (se puede elegir con «Abrir con»).
cat > "$apps/modeleasy.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=ModelEasy
GenericName=Modelador 3D
Comment=Modelador 3D poligonal controlado por IA
Exec="$HOME/.local/bin/modeleasy-gui" %f
Icon=modeleasy
Terminal=false
Categories=Graphics;3DGraphics;
Keywords=3D;modelo;malla;glb;gltf;obj;stl;
StartupWMClass=modeleasy
DESKTOP
refresh
echo "Instalado. Busca «ModelEasy» en el menú de aplicaciones."
