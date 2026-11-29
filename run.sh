#!/bin/bash
# Monolito Core — confere as dependências, compila (se precisar) e abre o app.
#
#   ./run.sh              compila e abre
#   ./run.sh --test       roda os testes (cargo test) em vez de abrir
#   ./run.sh --no-run     só compila
#   ./run.sh --appimage   gera o AppImage (baixa as ferramentas sozinho)
#   ./run.sh --yes        instala as dependências que faltarem sem perguntar
set -e
cd "$(dirname "$0")"

MODE=run
ASSUME_YES=0
for arg in "$@"; do
    case "$arg" in
        --test) MODE=test ;;
        --no-run) MODE=build ;;
        --appimage) MODE=appimage ;;
        --yes|-y) ASSUME_YES=1 ;;
        -h|--help) sed -n 2,8p "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "Opção desconhecida: $arg (use --help)"; exit 2 ;;
    esac
done

have() { command -v "$1" >/dev/null 2>&1; }

# ---------------------------------------------------------------- família da distro
ID=""; ID_LIKE=""
[ -r /etc/os-release ] && . /etc/os-release
FAMILY=""
for item in $ID $ID_LIKE; do
    case "$item" in
        fedora|rhel|centos|rocky|almalinux|nobara) FAMILY=fedora; break ;;
        debian|ubuntu|linuxmint|pop|elementary|zorin|kali) FAMILY=debian; break ;;
        arch|manjaro|endeavouros|cachyos|garuda) FAMILY=arch; break ;;
    esac
done

# ---------------------------------------------------------------- o que falta
missing=()
have cargo && have rustc || missing+=("rust/cargo")
have pkg-config || missing+=("pkg-config")
have cc || have gcc || missing+=("compilador C (gcc)")
if have pkg-config; then
    pkg-config --exists gtk4 2>/dev/null || missing+=("GTK 4 (desenvolvimento)")
    pkg-config --exists libadwaita-1 2>/dev/null || missing+=("libadwaita (desenvolvimento)")
fi

if [ ${#missing[@]} -gt 0 ]; then
    echo "Faltam dependências: ${missing[*]}"
    case "$FAMILY" in
        fedora) CMD="sudo dnf install -y gtk4-devel libadwaita-devel gcc pkgconf-pkg-config rust cargo" ;;
        debian) CMD="sudo apt install -y libgtk-4-dev libadwaita-1-dev build-essential pkg-config rustc cargo" ;;
        arch)   CMD="sudo pacman -S --needed --noconfirm gtk4 libadwaita base-devel rust" ;;
        *)      CMD="" ;;
    esac
    if [ -z "$CMD" ]; then
        echo "Não reconheci a sua distro. Instale: Rust (cargo), pkg-config, gcc e os pacotes de"
        echo "desenvolvimento do GTK 4 e da libadwaita (1.5 ou mais nova)."
        exit 1
    fi
    echo "Comando: $CMD"
    if [ "$ASSUME_YES" = 1 ]; then
        answer=s
    else
        read -r -p "Instalar agora? [S/n] " answer || answer=n
    fi
    case "${answer:-s}" in
        [sSyY]*|"") $CMD ;;
        *) echo "Cancelado. Instale as dependências e rode de novo."; exit 1 ;;
    esac
fi

# ---------------------------------------------------------------- versões mínimas
if ! pkg-config --atleast-version=1.5 libadwaita-1 2>/dev/null; then
    echo "A libadwaita instalada é antiga ($(pkg-config --modversion libadwaita-1 2>/dev/null || echo '?')); o Monolito Core precisa da 1.5 ou mais nova."
    echo "(Debian 12 e Ubuntu 22.04 não servem; Debian 13, Ubuntu 24.04, Mint 22 e Fedora servem.)"
    exit 1
fi
cargo_minor=$(cargo --version | sed -E 's/^cargo 1\.([0-9]+).*/\1/')
if [ "${cargo_minor:-0}" -lt 78 ] 2>/dev/null; then
    echo "O cargo é antigo ($(cargo --version)); o projeto precisa do 1.78 ou mais novo (Cargo.lock v4)."
    echo "Atualize o Rust (por exemplo com rustup, ou o pacote rustc-1.8x da sua distro)."
    exit 1
fi

if [ "$MODE" = appimage ]; then
    [ "$ASSUME_YES" = 1 ] && export MONOLITO_YES=1
    exec ./monolito-appimage.sh .
fi

# ---------------------------------------------------------------- compilar e rodar
# Pasta de compilação FIXA e compartilhada com os outros módulos Monolito: o GTK 4 e a libadwaita
# (a parte lenta) compilam uma vez só. Não mude HOME/RUSTFLAGS entre compilações: o cargo trata
# como "mudou tudo" e recompila as dependências inteiras.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/monolito/target}"
if [ "$MODE" = test ]; then
    exec cargo test --release
fi
echo "Compilando (a primeira vez baixa as dependências e leva alguns minutos)..."
cargo build --release
if [ "$MODE" = build ]; then
    echo "Pronto: $CARGO_TARGET_DIR/release/monolito-core"
    exit 0
fi
echo "Abrindo o Monolito Core."
exec "$CARGO_TARGET_DIR/release/monolito-core"
