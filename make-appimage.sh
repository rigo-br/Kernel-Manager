#!/bin/bash
# Gera um AppImage do Kernel Manager. Rode isso NO FEDORA (não funciona em
# outra distro/sandbox, pois empacota as bibliotecas do sistema atual).
#
# Uso: ./make-appimage.sh
set -e
cd "$(dirname "$0")"

echo "==> Compilando em modo release..."
CARGO_TARGET_DIR=.build cargo build --release
BIN=".build/release/fedora-kernel-manager"
if [ ! -f "$BIN" ]; then
    echo "Erro: binário não encontrado em $BIN"
    exit 1
fi

echo "==> Preparando AppDir..."
rm -rf AppDir
mkdir -p AppDir/usr/bin AppDir/usr/share/applications AppDir/usr/share/icons/hicolor/256x256/apps
cp "$BIN" AppDir/usr/bin/fedora-kernel-manager

cat > AppDir/usr/share/applications/fedora-kernel-manager.desktop << 'EOF'
[Desktop Entry]
Type=Application
Name=Kernel Manager
Comment=Gerencia kernels instalados no Fedora (padrão de boot, atualizações, instalação)
Exec=fedora-kernel-manager
Icon=fedora-kernel-manager
Terminal=false
Categories=System;Settings;
EOF
cp AppDir/usr/share/applications/fedora-kernel-manager.desktop AppDir/

# Ícone: gera um PNG simples se não houver um em icon.png ao lado deste script
if [ -f icon.png ]; then
    cp icon.png AppDir/usr/share/icons/hicolor/256x256/apps/fedora-kernel-manager.png
    cp icon.png AppDir/fedora-kernel-manager.png
elif command -v convert &>/dev/null; then
    convert -size 256x256 xc:'#1e1e26' -fill '#78dc96' -gravity center \
        -pointsize 140 -annotate 0 'K' AppDir/fedora-kernel-manager.png
    cp AppDir/fedora-kernel-manager.png AppDir/usr/share/icons/hicolor/256x256/apps/fedora-kernel-manager.png
else
    echo "Aviso: sem icon.png e sem ImageMagick (convert) — o AppImage vai usar um ícone genérico."
    touch AppDir/fedora-kernel-manager.png
fi

echo "==> Baixando linuxdeploy e o plugin GTK..."
mkdir -p tools
if [ ! -f tools/linuxdeploy-x86_64.AppImage ]; then
    curl -L -o tools/linuxdeploy-x86_64.AppImage \
        https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-x86_64.AppImage
    chmod +x tools/linuxdeploy-x86_64.AppImage
fi
if [ ! -f tools/linuxdeploy-plugin-gtk.sh ]; then
    curl -L -o tools/linuxdeploy-plugin-gtk.sh \
        https://raw.githubusercontent.com/linuxdeploy/linuxdeploy-plugin-gtk/master/linuxdeploy-plugin-gtk.sh
    chmod +x tools/linuxdeploy-plugin-gtk.sh
fi

echo "==> Empacotando (isso pode demorar e pode precisar de ajustes)..."
export PATH="$(pwd)/tools:$PATH"
export DEPLOY_GTK_VERSION=4
./tools/linuxdeploy-x86_64.AppImage \
    --appdir AppDir \
    --plugin gtk \
    --output appimage \
    --desktop-file AppDir/fedora-kernel-manager.desktop \
    --icon-file AppDir/fedora-kernel-manager.png \
    --executable AppDir/usr/bin/fedora-kernel-manager

echo "==> Pronto (se não deu erro acima). Procure o arquivo Kernel*.AppImage nesta pasta."
