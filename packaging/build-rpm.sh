#!/usr/bin/env bash
# Frank Core — gera o RPM (e o SRPM) a partir da árvore do projeto.
#
#   ./packaging/build-rpm.sh           # RPM binário + SRPM
#   ./packaging/build-rpm.sh --srpm    # só SRPM
#
# A árvore temporária (packaging/.rpmbuild) e a pasta de saída
# (packaging/dist) são recriadas do zero a cada execução.
#
# Requer: rpm-build, cargo, rust, gcc, pkgconf-pkg-config,
#         gtk4-devel, libadwaita-devel e desktop-file-utils.
set -Eeuo pipefail

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

MODE=binary
for arg in "$@"; do
    case "$arg" in
        --srpm) MODE=srpm ;;
        -h|--help) sed -n '2,11p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "Opção desconhecida: $arg (use --help)" >&2; exit 2 ;;
    esac
done

have() { command -v "$1" >/dev/null 2>&1; }
have rpmbuild || { echo "Falta o rpmbuild. Instale: sudo dnf install rpm-build" >&2; exit 1; }
have cargo || { echo "Falta o cargo. Instale: sudo dnf install cargo rust" >&2; exit 1; }

NAME="$(awk -F'"' '/^name *=/ {print $2; exit}' Cargo.toml)"
VERSION="$(awk -F'"' '/^version *=/ {print $2; exit}' Cargo.toml)"
SPEC="$ROOT/packaging/$NAME.spec"

[[ -n "$NAME" && -n "$VERSION" ]] || { echo "Não consegui ler nome/versão do Cargo.toml" >&2; exit 1; }
[[ -f "$SPEC" ]] || { echo "Spec não encontrado: $SPEC" >&2; exit 1; }

TOPDIR="$ROOT/packaging/.rpmbuild"
DIST="$ROOT/packaging/dist"
SRC_TAR="$TOPDIR/SOURCES/$NAME-$VERSION.tar.gz"

rm -rf "$TOPDIR" "$DIST"
mkdir -p "$TOPDIR"/{SOURCES,SPECS,BUILD,BUILDROOT,RPMS,SRPMS} "$DIST"

# Tarball limpo: sem target/, dist/, .git/ e sem a própria árvore de build.
STAGE="$TOPDIR/stage/$NAME-$VERSION"
mkdir -p "$STAGE"
tar -C "$ROOT" \
    --exclude='./target' --exclude='./dist' --exclude='./.git' \
    --exclude='./packaging/.rpmbuild' --exclude='./packaging/dist' \
    -cf - . | tar -C "$STAGE" -xf -
tar -C "$STAGE/.." -czf "$SRC_TAR" "$NAME-$VERSION"
rm -rf "$TOPDIR/stage"

echo "==> Fonte: $SRC_TAR"

if [[ "$MODE" == srpm ]]; then
    rpmbuild -bs --define "_topdir $TOPDIR" "$SPEC"
else
    rpmbuild -ba --define "_topdir $TOPDIR" "$SPEC"
fi

find "$TOPDIR/RPMS" "$TOPDIR/SRPMS" -type f -name '*.rpm' -exec cp -v {} "$DIST/" \;

echo
echo "==> Pacotes gerados em $DIST:"
ls -1 "$DIST"
echo
echo "Instalar com: sudo dnf install $DIST/$NAME-$VERSION-*.rpm"
