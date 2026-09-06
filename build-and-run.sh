#!/bin/bash
# Compila e roda o Kernel Manager. Uso: ./build-and-run.sh
set -e
cd "$(dirname "$0")"
echo "Compilando (isso baixa as dependências na primeira vez)..."
CARGO_TARGET_DIR=.build cargo build --release
echo "Pronto! Executável em: .build/release/fedora-kernel-manager"
echo "Iniciando..."
exec ./.build/release/fedora-kernel-manager
