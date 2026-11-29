#!/usr/bin/env bash
# Monolito — gera o AppImage de UM módulo com um comando só.
#
#   ./monolito-appimage.sh [PASTA_DO_MÓDULO] [--thin | --bundle]     (padrão: a pasta atual)
#
# Dois modos (o padrão tenta o completo e, se falhar, faz o fino sozinho):
#   completo (--bundle)  leva o GTK 4 e a libadwaita dentro (~35 MB); roda em distro sem eles.
#   fino     (--thin)    só o programa, usando o GTK do sistema (~5 MB); não depende do linuxdeploy,
#                        então funciona mesmo quando o empacotamento completo quebra. Serve para quem
#                        gera e usa na mesma distro (o próprio build já exige GTK 4 e libadwaita).
#
# O que ele resolve sozinho:
#   - baixa linuxdeploy, o plugin GTK e o appimagetool (nada para instalar à mão);
#   - não precisa de FUSE (o Fedora e o Ubuntu novos não trazem);
#   - desliga o `strip` do linuxdeploy, que quebra com bibliotecas novas (Fedora/Arch);
#   - usa uma pasta de compilação FIXA, compartilhada entre os módulos: o GTK 4 e a libadwaita
#     (a parte lenta) compilam uma vez só e são reaproveitados;
#   - confere as dependências e mostra o comando de instalação da sua distro.
#
# Variáveis: MONOLITO_YES=1 (instala dependências sem perguntar), OUTPUT=/caminho/arquivo.AppImage,
#            MONOLITO_CACHE=pasta (padrão ~/.cache/monolito), CARGO_TARGET_DIR=pasta.
set -Eeuo pipefail

die() { printf '\nERRO: %s\n' "$*" >&2; exit 1; }
say() { printf '==> %s\n' "$*"; }

MODE="${MONOLITO_MODE:-auto}"; ARG_MODULE=""
for arg in "$@"; do
  case "$arg" in
    --thin) MODE=thin ;;
    --bundle) MODE=bundle ;;
    -*) die "opção desconhecida: $arg (use --thin ou --bundle)" ;;
    *) ARG_MODULE="$arg" ;;
  esac
done
MODULE="$(cd -- "${ARG_MODULE:-.}" 2>/dev/null && pwd)" || die "pasta não encontrada: ${ARG_MODULE:-.}"
cd "$MODULE"
[[ -f Cargo.toml ]] || die "não achei Cargo.toml em $MODULE (passe a pasta do módulo)."
[[ "$(uname -m)" == "x86_64" ]] || die "este script gera AppImage x86_64; esta máquina é $(uname -m)."

CACHE="${MONOLITO_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/monolito}"
TOOLS="$CACHE/tools"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$CACHE/target}"
export APPIMAGE_EXTRACT_AND_RUN=1   # AppImages das ferramentas rodam sem FUSE
export NO_STRIP=1                   # o strip embutido não entende bibliotecas novas (RELR)
export DEPLOY_GTK_VERSION=4         # os módulos são GTK 4
export ARCH=x86_64

# ----------------------------------------------------------------- dados do módulo
NAME="$(awk -F'"' '/^name *=/ {print $2; exit}' Cargo.toml)"
VERSION="$(awk -F'"' '/^version *=/ {print $2; exit}' Cargo.toml)"
EDITION="$(awk -F'"' '/^edition *=/ {print $2; exit}' Cargo.toml)"
LICENSE_ID="$(awk -F'"' '/^license *=/ {print $2; exit}' Cargo.toml)"
[[ -n "$NAME" && -n "$VERSION" ]] || die "não consegui ler nome e versão do Cargo.toml."

DESKTOP="$(ls data/*.desktop 2>/dev/null | head -n1 || true)"
[[ -n "$DESKTOP" ]] || die "faltou o arquivo .desktop em $MODULE/data/."
APP_ID="$(basename "$DESKTOP" .desktop)"
APP_TITLE="$(sed -n 's/^Name=//p' "$DESKTOP" | head -n1)"
APP_SUMMARY="$(sed -n 's/^Comment=//p' "$DESKTOP" | head -n1)"
ICON_KEY="$(sed -n 's/^Icon=//p' "$DESKTOP" | head -n1)"
[[ -n "$ICON_KEY" ]] || die "o .desktop não tem a linha Icon=."

# ----------------------------------------------------------------- dependências
have() { command -v "$1" >/dev/null 2>&1; }

# Lido num subshell: o os-release define NAME e VERSION, que sobrescreveriam os do pacote.
OS_IDS=""
[[ -r /etc/os-release ]] && OS_IDS="$(. /etc/os-release; echo "${ID:-} ${ID_LIKE:-}")"
FAMILY=""
for item in $OS_IDS; do
  case "$item" in
    fedora|rhel|centos|rocky|almalinux|nobara) FAMILY=fedora; break ;;
    debian|ubuntu|linuxmint|pop|elementary|zorin|kali) FAMILY=debian; break ;;
    arch|manjaro|endeavouros|cachyos|garuda) FAMILY=arch; break ;;
  esac
done

missing=()
have cargo && have rustc || missing+=("rust/cargo")
have cc || have gcc || missing+=("gcc")
have pkg-config || missing+=("pkg-config")
if have pkg-config; then
  pkg-config --exists gtk4 2>/dev/null || missing+=("GTK 4 (devel)")
  pkg-config --exists libadwaita-1 2>/dev/null || missing+=("libadwaita (devel)")
fi
have patchelf || missing+=("patchelf")
have file || missing+=("file")
have curl || have wget || missing+=("curl")

if ((${#missing[@]})); then
  echo "Faltam dependências: ${missing[*]}"
  case "$FAMILY" in
    fedora) CMD="sudo dnf install -y rust cargo gcc pkgconf-pkg-config gtk4-devel libadwaita-devel patchelf file curl" ;;
    debian) CMD="sudo apt install -y cargo rustc build-essential pkg-config libgtk-4-dev libadwaita-1-dev patchelf file curl desktop-file-utils" ;;
    arch)   CMD="sudo pacman -S --needed --noconfirm rust base-devel gtk4 libadwaita patchelf file curl" ;;
    *)      CMD="" ;;
  esac
  [[ -n "$CMD" ]] || die "não reconheci a distro; instale: ${missing[*]}"
  echo "Comando: $CMD"
  if [[ "${MONOLITO_YES:-0}" == 1 ]]; then answer=s; else read -r -p "Instalar agora? [S/n] " answer || answer=n; fi
  case "${answer:-s}" in [sSyY]*|"") $CMD ;; *) die "cancelado." ;; esac
fi

pkg-config --atleast-version=1.5 libadwaita-1 2>/dev/null \
  || die "libadwaita $(pkg-config --modversion libadwaita-1 2>/dev/null || echo '?') é antiga; precisa da 1.5 ou mais nova."
if [[ "$EDITION" == "2024" ]]; then
  minor="$(rustc --version | sed -E 's/^rustc 1\.([0-9]+).*/\1/')"
  (( minor >= 85 )) || die "o módulo usa a edição 2024 e precisa do Rust 1.85+ (você tem $(rustc --version))."
fi

# ----------------------------------------------------------------- ferramentas do AppImage
fetch() {   # fetch URL DESTINO
  local url="$1" dest="$2"
  if have curl; then curl -fL --retry 3 --connect-timeout 20 -o "$dest.part" "$url"
  else wget -q --tries=3 -O "$dest.part" "$url"; fi
  mv "$dest.part" "$dest"
}

mkdir -p "$TOOLS"
get_tool() {  # get_tool ARQUIVO URL
  [[ -s "$TOOLS/$1" ]] && return 0
  say "Baixando $1 (só na primeira vez)..."
  fetch "$2" "$TOOLS/$1" || die "falha ao baixar $1 de $2 (sem internet? tente de novo)."
  chmod +x "$TOOLS/$1"
}
get_tool linuxdeploy-x86_64.AppImage "https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-x86_64.AppImage"
get_tool appimagetool-x86_64.AppImage "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage"
get_tool linuxdeploy-plugin-gtk.sh "https://raw.githubusercontent.com/linuxdeploy/linuxdeploy-plugin-gtk/master/linuxdeploy-plugin-gtk.sh"
ln -sf "$TOOLS/linuxdeploy-x86_64.AppImage" "$TOOLS/linuxdeploy"
ln -sf "$TOOLS/appimagetool-x86_64.AppImage" "$TOOLS/appimagetool"
export PATH="$TOOLS:$PATH"

# ----------------------------------------------------------------- compilar
say "Compilando $NAME $VERSION (pasta fixa: $CARGO_TARGET_DIR)"
echo "    A primeira vez compila o GTK 4 e a libadwaita (alguns minutos). Depois fica rápido."
LOCKED=(); [[ -f Cargo.lock ]] && LOCKED=(--locked)
cargo build --release "${LOCKED[@]}"
BIN="$CARGO_TARGET_DIR/release/$NAME"
[[ -x "$BIN" ]] || die "o binário '$NAME' não foi gerado em $CARGO_TARGET_DIR/release/ (o nome do pacote deve ser igual ao do binário)."

# ----------------------------------------------------------------- AppDir
BUILD="$CACHE/build/$NAME"
APPDIR="$BUILD/AppDir"
rm -rf "$BUILD"; mkdir -p "$BUILD"

ICON_FILE=""
for cand in "data/$ICON_KEY.svg" "data/$ICON_KEY.png" data/*.svg data/*.png; do
  [[ -f "$cand" ]] && { ICON_FILE="$cand"; break; }
done
if [[ -z "$ICON_FILE" ]]; then
  # Sem ícone no projeto: gera um simples com o nome que o .desktop pede, para o AppImage nunca falhar por isso.
  ICON_FILE="$BUILD/$ICON_KEY.svg"
  cat > "$ICON_FILE" <<SVG
<svg xmlns="http://www.w3.org/2000/svg" width="128" height="128" viewBox="0 0 128 128"><rect width="128" height="128" rx="28" fill="#3584e4"/><path d="M40 90V38h12l24 34V38h12v52H76L52 56v34z" fill="#fff"/></svg>
SVG
  say "O projeto não tem ícone em data/; usei um provisório ($ICON_KEY.svg)."
fi
# O nome do arquivo do ícone TEM de ser igual ao Icon= do .desktop.
if [[ "$(basename "${ICON_FILE%.*}")" != "$ICON_KEY" ]]; then
  cp "$ICON_FILE" "$BUILD/$ICON_KEY.${ICON_FILE##*.}"
  ICON_FILE="$BUILD/$ICON_KEY.${ICON_FILE##*.}"
fi

LOG="$BUILD/linuxdeploy.log"
LD_CMD="${MONOLITO_LINUXDEPLOY:-linuxdeploy}"   # (variável de teste: aponte para um comando que falha)

write_metainfo() {   # metainfo correto (o do script antigo usava <n>, que não é AppStream válido)
  mkdir -p "$APPDIR/usr/share/metainfo"
  cat > "$APPDIR/usr/share/metainfo/$APP_ID.metainfo.xml" <<XML
<?xml version="1.0" encoding="UTF-8"?>
<component type="desktop-application">
  <id>$APP_ID</id>
  <name>$APP_TITLE</name>
  <summary>$APP_SUMMARY</summary>
  <metadata_license>CC0-1.0</metadata_license>
  <project_license>${LICENSE_ID:-GPL-3.0-or-later}</project_license>
  <launchable type="desktop-id">$APP_ID.desktop</launchable>
  <releases><release version="$VERSION"/></releases>
</component>
XML
}

build_bundle() {   # leva o GTK 4 junto (linuxdeploy + plugin GTK)
  say "Montando o AppDir completo (linuxdeploy + GTK 4)..."
  rm -rf "$APPDIR"
  "$LD_CMD" --appdir "$APPDIR" --executable "$BIN" --desktop-file "$DESKTOP" --icon-file "$ICON_FILE" --plugin gtk >"$LOG" 2>&1 || return 1
  # O plugin GTK força GTK_THEME=Adwaita:light. Em app libadwaita isso desliga o estilo moderno
  # (visual antigo) e ignora o tema escuro do sistema. Sem essa linha, o app segue o tema do usuário.
  sed -i '/^export GTK_THEME=/d' "$APPDIR"/apprun-hooks/linuxdeploy-plugin-gtk.sh 2>/dev/null || true
  write_metainfo
}

build_thin() {   # só o programa; usa o GTK 4 e a libadwaita do sistema
  say "Montando o AppDir fino (usa o GTK 4 do sistema)..."
  rm -rf "$APPDIR"
  mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/applications"
  cp "$BIN" "$APPDIR/usr/bin/$NAME"
  cp "$DESKTOP" "$APPDIR/$APP_ID.desktop"
  cp "$DESKTOP" "$APPDIR/usr/share/applications/$APP_ID.desktop"
  cp "$ICON_FILE" "$APPDIR/$(basename "$ICON_FILE")"
  ln -sf "$(basename "$ICON_FILE")" "$APPDIR/.DirIcon"
  mkdir -p "$APPDIR/usr/share/icons/hicolor/scalable/apps"
  cp "$ICON_FILE" "$APPDIR/usr/share/icons/hicolor/scalable/apps/" 2>/dev/null || true
  cat > "$APPDIR/AppRun" <<RUN
#!/bin/sh
HERE="\$(dirname "\$(readlink -f "\$0")")"
BIN="\$HERE/usr/bin/$NAME"
# Este AppImage usa o GTK 4 e a libadwaita do sistema: avisa com clareza se faltarem.
MISSING="\$(ldd "\$BIN" 2>/dev/null | grep 'not found')"
if [ -n "\$MISSING" ]; then
  echo "$APP_TITLE: faltam bibliotecas neste sistema:" >&2
  echo "\$MISSING" >&2
  echo "Instale o GTK 4 e a libadwaita (1.5 ou mais nova) e tente de novo." >&2
  exit 1
fi
exec "\$BIN" "\$@"
RUN
  chmod +x "$APPDIR/AppRun"
  write_metainfo
}

case "$MODE" in
  thin) build_thin ;;
  bundle)
    MODE=completo; build_bundle || { tail -n 25 "$LOG" >&2; die "o linuxdeploy falhou (log completo: $LOG). Tente --thin, que não usa o linuxdeploy." ;} ;;
  auto)
    if build_bundle; then MODE=completo; else
      echo >&2; echo "AVISO: o empacotamento completo falhou. Fim do log ($LOG):" >&2
      tail -n 15 "$LOG" >&2
      echo >&2; say "Fazendo o AppImage FINO (usa o GTK 4 do sistema, sem linuxdeploy)..."
      MODE=thin; build_thin
    fi ;;
  *) die "modo desconhecido: $MODE" ;;
esac

# ----------------------------------------------------------------- AppImage
OUT="${OUTPUT:-$MODULE/dist/$NAME-$VERSION-x86_64.AppImage}"
mkdir -p "$(dirname "$OUT")"
say "Gerando o AppImage..."
appimagetool --no-appstream "$APPDIR" "$OUT" >"$BUILD/appimagetool.log" 2>&1 \
  || { tail -20 "$BUILD/appimagetool.log" >&2; die "o appimagetool falhou (log: $BUILD/appimagetool.log)."; }
chmod +x "$OUT"

echo
echo "Pronto ($MODE): $OUT ($(du -h "$OUT" | cut -f1))"
[[ "$MODE" == thin ]] && echo "AppImage fino: usa o GTK 4 e a libadwaita do sistema (os mesmos que você usou para compilar)."
echo "Se ao abrir aparecer erro de 'libfuse.so.2': instale fuse-libs (Fedora) ou libfuse2 (Ubuntu), ou rode com --appimage-extract-and-run."
if [[ -f install-appimage-helper.sh ]]; then
  echo "Este módulo tem operações administrativas: rode uma vez ./install-appimage-helper.sh"
fi
