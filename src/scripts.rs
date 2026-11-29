//! Scripts bash que rodam como root. Não têm frase fixa: o texto é traduzido
//! aqui, na hora de montar o script, e entregue como formato de `printf`; o
//! script só preenche os `%s`. Assim o log sai no idioma da interface.

use crate::distro::Backend;
use crate::i18n::tr;
use crate::logic::{self, shell_quote};
use regex::Regex;

pub const XANMOD_KEY_URL: &str = "https://dl.xanmod.org/archive.key";
/// Impressão digital da chave de assinatura do XanMod. Se o XanMod trocar a
/// chave, a instalação falha fechada com mensagem clara em vez de confiar em
/// qualquer chave que chegue pela rede.
pub const XANMOD_KEY_FPR: &str = "D38D7D1DA1349567ADED882D86F7D09EE734E623";
/// XanMod MAIN x86-64-v3 (desktop). Não é o `linux-xanmod-rt-x64v3` (tempo real).
pub const XANMOD_PACKAGE: &str = "linux-xanmod-x64v3";
pub const XANMOD_KEYRING_DIR: &str = "/etc/apt/keyrings";
pub const XANMOD_LIST_PATH: &str = "/etc/apt/sources.list.d/xanmod-release.list";

// ------------------------------------------------------------ atualizações

/// Script que consulta atualizações de kernel. Sai com 100 quando há, 0 quando não.
pub fn check_updates_script(backend: Backend) -> Option<String> {
    match backend {
        // Aspas em volta de `kernel*`: o comando vai para `bash -c`, e sem aspas
        // o SHELL expandiria o glob contra o diretório do bash root.
        Backend::Fedora => Some("dnf check-update 'kernel*' 'kernel-cachyos*'".to_owned()),
        // `|| exit 1` depois do update: com `&&`, uma falha dos índices (sem
        // rede, lock, disco cheio) fazia curto-circuito e o script imprimia
        // "nenhuma atualização" saindo com 0 — a resposta de sucesso mascarando
        // o erro.
        Backend::Debian => Some(format!(
            "apt-get update -qq || exit 1; \
             out=$(apt list --upgradable 2>/dev/null | grep -E '^linux-(image|modules|headers)'); \
             if [ -n \"$out\" ]; then echo \"$out\"; exit 100; else echo {}; exit 0; fi",
            shell_quote(&tr("No kernel update available."))
        )),
        // `pacman -Qu` só responde depois de sincronizar o banco, e sincronizar
        // já é mexer no sistema. A saída honesta é o `checkupdates`
        // (pacman-contrib), que sincroniza num banco temporário e SÓ consulta.
        // Sem ele, o script diz isso e aponta para o botão que atualiza, em vez
        // de atualizar escondido. `|| exit 1` pelo mesmo motivo do Debian.
        Backend::Arch => {
            let not_kernel = logic::ARCH_NOT_KERNEL.iter().map(|m| m.trim_start_matches('-')).collect::<Vec<_>>().join("|");
            Some(format!(
                "if command -v checkupdates >/dev/null 2>&1; then \
                 out=$(checkupdates 2>/dev/null | grep -E '^{body} ' | grep -vE -- '({not_kernel})'); \
                 if [ -n \"$out\" ]; then echo \"$out\"; exit 100; else echo {none}; exit 0; fi; \
                 fi; \
                 echo {missing} >&2; exit 1",
                body = logic::ARCH_SEARCH_BODY,
                none = shell_quote(&tr("No kernel update available.")),
                missing = shell_quote(&tr(
                    "On Arch, checking for kernel updates requires syncing the package database, and the 'checkupdates' helper (from pacman-contrib) is not installed. Use the 'Update system' button below, which syncs and installs together."
                )),
            ))
        }
        _ => None,
    }
}

pub fn download_updates_script(backend: Backend) -> Option<String> {
    match backend {
        Backend::Fedora => Some("dnf upgrade --downloadonly -y 'kernel*' 'kernel-cachyos*'".to_owned()),
        Backend::Debian => Some(format!(
            "pkgs=$(apt list --upgradable 2>/dev/null | grep -E '^linux-(image|modules|headers)' | cut -d/ -f1 | tr '\\n' ' '); \
             if [ -z \"$pkgs\" ]; then echo {}; exit 0; fi; \
             apt-get install --download-only -y --only-upgrade $pkgs",
            shell_quote(&tr("Nothing to download."))
        )),
        // `-Sw` sozinho deixa a máquina em partial update, e instalar o kernel
        // novo sobre um sistema dessincronizado é justamente o que quebra.
        // Usa `-Syu`: o botão diz "baixar", mas o efeito é o de instalar — é o
        // tradeoff entre segurança e o rótulo, e a interface avisa.
        Backend::Arch => Some("pacman -Syu --noconfirm".to_owned()),
        _ => None,
    }
}

// ------------------------------------------------------------ GRUB (Debian/Ubuntu)

/// Define o kernel padrão no Debian/Ubuntu.
///
/// 1) acha o título do menuentry que contém a versão ANTES de mexer em
///    `/etc/default/grub` (na ordem antiga, uma versão sem entrada deixava
///    `GRUB_DEFAULT=saved` gravado e o grub.cfg regerado, apesar do erro);
/// 2) garante `GRUB_DEFAULT=saved` (senão `grub-set-default` não tem efeito);
/// 3) `grub-set-default` aceita o título e resolve o índice sozinho, mesmo
///    dentro do submenu "Opções avançadas".
///
/// A versão entra por `shell_quote` e `grep -F` (string fixa), nunca colada numa
/// regex.
pub fn set_default_debian_script(version: &str) -> String {
    format!(
        r#"
set -e
version={version}
msg_no_entry={no_entry}
msg_set={done}
title=$(grep "menuentry '" /boot/grub/grub.cfg | grep -F -- "$version" | head -n1 | sed "s/menuentry '\([^']*\)'.*/\1/")
if [ -z "$title" ]; then
    printf "$msg_no_entry\n" "$version" >&2
    exit 1
fi
grub_default_file=/etc/default/grub
if ! grep -q '^GRUB_DEFAULT=saved$' "$grub_default_file"; then
    if grep -q '^GRUB_DEFAULT=' "$grub_default_file"; then
        sed -i 's/^GRUB_DEFAULT=.*/GRUB_DEFAULT=saved/' "$grub_default_file"
    else
        echo 'GRUB_DEFAULT=saved' >> "$grub_default_file"
    fi
    update-grub
fi
grub-set-default "$title"
printf "$msg_set\n" "$title"
"#,
        version = shell_quote(version),
        no_entry = shell_quote(&tr("No GRUB entry found for version %s.")),
        done = shell_quote(&tr("Default set: %s")),
    )
}

// ------------------------------------------------------------ XanMod

const XANMOD_SCRIPT: &str = r#"
exec 2>&1
CODENAME=@CODENAME@
DISTRO=@DISTRO@
KEYRING_DIR=@KEYRING_DIR@
KEYRING="$KEYRING_DIR/xanmod-archive-keyring.gpg"
LIST=@LIST@
KEY_URL=@KEY_URL@
KEY_FPR=@KEY_FPR@
PKG=@PKG@

M_TMP=@M_TMP@
M_SAVE_LIST=@M_SAVE_LIST@
M_NO_DL=@M_NO_DL@
M_PREPARE=@M_PREPARE@
M_DETECT=@M_DETECT@
M_KEY_DL=@M_KEY_DL@
M_MKDIR=@M_MKDIR@
M_DL_FAIL=@M_DL_FAIL@
M_KEY_OK=@M_KEY_OK@
M_FPR_CHECK=@M_FPR_CHECK@
M_EMPTY=@M_EMPTY@
M_FPR_BAD=@M_FPR_BAD@
M_DEARMOR=@M_DEARMOR@
M_KEY_INSTALLED=@M_KEY_INSTALLED@
M_REPO_CONF=@M_REPO_CONF@
M_WRITE_LIST=@M_WRITE_LIST@
M_REPO_OK=@M_REPO_OK@
M_APT_UPDATE=@M_APT_UPDATE@
M_APT_UPDATE_FAIL=@M_APT_UPDATE_FAIL@
M_INDEX_OK=@M_INDEX_OK@
M_CHECK_PKG=@M_CHECK_PKG@
M_NO_PKG=@M_NO_PKG@
M_PKG_OK=@M_PKG_OK@
M_INSTALLING=@M_INSTALLING@
M_INSTALL_FAIL=@M_INSTALL_FAIL@
M_DONE=@M_DONE@
M_NEED_CURL=@M_NEED_CURL@
M_CURL_FAIL=@M_CURL_FAIL@

fail() { echo "✗ $1"; exit 1; }

KEYTMP=$(mktemp) || fail "$M_TMP"
# O `trap` entra logo depois do PRIMEIRO mktemp: registrá-lo só depois dos dois
# deixava o `KEYTMP` órfão em /tmp (como root, para sempre) quando o segundo
# falhava. `${VAR:-}` porque o `trap` também roda no caminho do primeiro `fail`.
trap 'rm -f "${KEYTMP:-}" "${PREV:-}"' EXIT
PREV=$(mktemp) || fail "$M_TMP"
HAD_LIST=0
if [ -f "$LIST" ]; then
  # Falha aqui é FALHA, e não "não existia": com `&&` silencioso, `HAD_LIST`
  # ficava 0 e o `undo_list` de qualquer erro posterior apagava o arquivo que
  # existia ANTES, sem backup.
  cp -p "$LIST" "$PREV" || fail "$(printf "$M_SAVE_LIST" "$LIST")"
  HAD_LIST=1
fi
undo_list() { if [ "$HAD_LIST" = 1 ]; then cp -p "$PREV" "$LIST"; else rm -f "$LIST"; fi; }

# Um Debian recém-instalado não traz curl nem wget. Em vez de falhar, instala o curl
# (a única coisa que muda antes do repositório; o resto continua sem tocar no sistema).
ensure_downloader() {
  if command -v curl >/dev/null 2>&1 || command -v wget >/dev/null 2>&1; then
    return 0
  fi
  echo "$M_NEED_CURL"
  DEBIAN_FRONTEND=noninteractive apt-get install -y curl ca-certificates
}

download_key() {
  if command -v curl >/dev/null 2>&1; then
    curl -4 -fsSL --connect-timeout 15 --max-time 60 "$KEY_URL" -o "$KEYTMP"
  elif command -v wget >/dev/null 2>&1; then
    wget -4 -nv -T 60 -O "$KEYTMP" "$KEY_URL"
  else
    echo "$M_NO_DL"
    return 127
  fi
}

echo "$M_PREPARE"
echo "$M_DETECT"
echo "✓ $DISTRO ($CODENAME)"

echo "$M_KEY_DL"
install -d -m 0755 "$KEYRING_DIR" || fail "$(printf "$M_MKDIR" "$KEYRING_DIR")"
ensure_downloader || fail "$M_CURL_FAIL"
download_key || fail "$(printf "$M_DL_FAIL" "$KEY_URL" "$?")"
echo "$M_KEY_OK"

echo "$M_FPR_CHECK"
FPR=$(gpg --batch --show-keys --with-colons "$KEYTMP" 2>/dev/null | awk -F: '$1=="fpr"{print $10; exit}')
[ "$FPR" = "$KEY_FPR" ] || fail "$(printf "$M_FPR_BAD" "${FPR:-$M_EMPTY}" "$KEY_FPR")"
# --batch --yes: sem isso o gpg pergunta "sobrescrever?" em /dev/tty quando o
# keyring já existe, e o processo fica parado (estado T).
gpg --batch --yes --dearmor -o "$KEYRING" "$KEYTMP" || fail "$(printf "$M_DEARMOR" "$KEYRING")"
chmod 0644 "$KEYRING"
printf "$M_KEY_INSTALLED\n" "$KEYRING"

echo "$M_REPO_CONF"
printf 'deb [signed-by=%s] http://deb.xanmod.org %s main\n' "$KEYRING" "$CODENAME" > "$LIST" || fail "$(printf "$M_WRITE_LIST" "$LIST")"
printf "$M_REPO_OK\n" "$CODENAME"

echo "$M_APT_UPDATE"
if ! timeout 180 apt-get update; then
  undo_list
  fail "$M_APT_UPDATE_FAIL"
fi
echo "$M_INDEX_OK"

printf "$M_CHECK_PKG\n" "$PKG"
CAND=$(LC_ALL=C apt-cache policy "$PKG" 2>/dev/null | awk '/^ *Candidate:/ {print $2; exit}')
if [ -z "$CAND" ] || [ "$CAND" = "(none)" ]; then
  undo_list
  fail "$(printf "$M_NO_PKG" "$PKG" "$CODENAME")"
fi
printf "$M_PKG_OK\n" "$CAND"

echo "$M_INSTALLING"
# O rollback vai JUNTO da falha de instalação, e não só nos dois passos
# anteriores: o diálogo promete que, se algum passo falhar, o repositório é
# desfeito, e o último passo é o único que falha de verdade (disco cheio,
# conflito de dependência). `rc` guarda o código ANTES do `undo_list`: dentro
# de `if ! cmd`, `$?` já é o da negação, e depois do `undo_list` é o do cp/rm.
DEBIAN_FRONTEND=noninteractive apt-get install -y "$PKG"
rc=$?
if [ "$rc" -ne 0 ]; then
  undo_list
  fail "$(printf "$M_INSTALL_FAIL" "$PKG" "$rc")"
fi
echo "$M_DONE"
"#;

/// Script (bash) que instala o XanMod no Debian/Ubuntu, com etapas visíveis e
/// desfazendo o repositório se algo falhar. O codinome vem do `os-release` e é
/// validado antes de entrar no script. `keyring_dir` e `list_path` existem para
/// os testes rodarem o script num diretório temporário.
pub fn xanmod_install_script(codename: &str, distro_name: &str, keyring_dir: &str, list_path: &str) -> Result<String, String> {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[a-z][a-z0-9-]{1,30}$").expect("regex"));
    if !re.is_match(codename) {
        return Err(format!("codinome inválido: {codename:?}"));
    }
    let values: Vec<(&str, String)> = vec![
        ("@CODENAME@", codename.to_owned()),
        ("@DISTRO@", distro_name.to_owned()),
        ("@KEYRING_DIR@", keyring_dir.to_owned()),
        ("@LIST@", list_path.to_owned()),
        ("@KEY_URL@", XANMOD_KEY_URL.to_owned()),
        ("@KEY_FPR@", XANMOD_KEY_FPR.to_owned()),
        ("@PKG@", XANMOD_PACKAGE.to_owned()),
        ("@M_TMP@", tr("Could not create a temporary file.")),
        ("@M_SAVE_LIST@", tr("Could not save a copy of %s before changing it. Nothing was changed.")),
        ("@M_NO_DL@", tr("neither curl nor wget is installed")),
        ("@M_PREPARE@", tr("Preparing the XanMod installation...")),
        ("@M_DETECT@", tr("Detecting the distribution...")),
        ("@M_KEY_DL@", tr("Downloading the XanMod repository key...")),
        ("@M_MKDIR@", tr("Could not create %s.")),
        ("@M_DL_FAIL@", tr("Could not download the key from %s (code %s). Nothing was changed.")),
        ("@M_KEY_OK@", tr("✓ Key downloaded")),
        ("@M_FPR_CHECK@", tr("Checking the key fingerprint...")),
        ("@M_EMPTY@", tr("empty")),
        ("@M_FPR_BAD@", tr("The downloaded key does not have the expected fingerprint (got '%s', expected %s). Nothing was changed.")),
        ("@M_DEARMOR@", tr("Could not convert the key to %s.")),
        ("@M_KEY_INSTALLED@", tr("✓ Key verified and installed at %s")),
        ("@M_REPO_CONF@", tr("Configuring the XanMod repository...")),
        ("@M_WRITE_LIST@", tr("Could not write %s.")),
        ("@M_REPO_OK@", tr("✓ Repository configured (%s)")),
        ("@M_APT_UPDATE@", tr("Updating the package lists...")),
        ("@M_APT_UPDATE_FAIL@", tr("apt update failed. The XanMod repository was undone and the system is as it was.")),
        ("@M_INDEX_OK@", tr("✓ Indexes updated")),
        ("@M_CHECK_PKG@", tr("Checking package %s...")),
        ("@M_NO_PKG@", tr("The XanMod repository does not have package %s for '%s'. The repository was undone and nothing was installed.")),
        ("@M_PKG_OK@", tr("✓ Package found (%s)")),
        ("@M_INSTALLING@", tr("Installing XanMod...")),
        ("@M_INSTALL_FAIL@", tr("Installing %s failed (apt-get, code %s). The XanMod repository was undone; no kernel was installed. See the messages above.")),
        ("@M_DONE@", tr("✓ XanMod installed successfully. Reboot and choose the kernel in GRUB. The current kernel was not removed.")),
        ("@M_NEED_CURL@", tr("Neither curl nor wget is installed; installing curl to download the key...")),
        ("@M_CURL_FAIL@", tr("Could not install curl, which is needed to download the key. Nothing was changed.")),
    ];
    let mut script = XANMOD_SCRIPT.to_owned();
    for (marker, value) in values {
        script = script.replace(marker, &shell_quote(&value));
    }
    Ok(script)
}

// ------------------------------------------------------------ Liquorix

pub const LIQUORIX_KEY_URL: &str = "https://liquorix.net/liquorix-keyring.gpg";
/// Impressão digital da chave PRINCIPAL (RSA 4096, 2016) de `steven@liquorix.net`.
/// O arquivo de chaves do Liquorix traz DUAS chaves principais: esta e uma DSA de
/// 1024 bits de 2009. Só esta é confiada: o script exporta apenas ela para o
/// chaveiro do apt, então a chave antiga e fraca nunca fica valendo para o repositório.
pub const LIQUORIX_KEY_FPR: &str = "C5ADB4F3FEBBCE27A3E54D7D9AE4078033F8024D";
/// Metapacotes do Liquorix (imagem + headers, estes para o DKMS dos drivers).
pub const LIQUORIX_PACKAGES: &str = "linux-image-liquorix-amd64 linux-headers-liquorix-amd64";
pub const LIQUORIX_LIST_PATH: &str = "/etc/apt/sources.list.d/liquorix.list";

const LIQUORIX_SCRIPT: &str = r#"
exec 2>&1
CODENAME=@CODENAME@
DISTRO=@DISTRO@
KEYRING_DIR=@KEYRING_DIR@
KEYRING="$KEYRING_DIR/liquorix-archive-keyring.gpg"
LIST=@LIST@
KEY_URL=@KEY_URL@
KEY_FPR=@KEY_FPR@
PKGS=@PKGS@

M_TMP=@M_TMP@
M_SAVE_LIST=@M_SAVE_LIST@
M_NO_DL=@M_NO_DL@
M_NEED_CURL=@M_NEED_CURL@
M_CURL_FAIL=@M_CURL_FAIL@
M_PREPARE=@M_PREPARE@
M_DETECT=@M_DETECT@
M_KEY_DL=@M_KEY_DL@
M_MKDIR=@M_MKDIR@
M_DL_FAIL=@M_DL_FAIL@
M_KEY_OK=@M_KEY_OK@
M_FPR_CHECK=@M_FPR_CHECK@
M_FPR_MISSING=@M_FPR_MISSING@
M_IMPORT_FAIL=@M_IMPORT_FAIL@
M_EXTRACT_FAIL=@M_EXTRACT_FAIL@
M_KEY_INSTALLED=@M_KEY_INSTALLED@
M_REPO_CONF=@M_REPO_CONF@
M_WRITE_LIST=@M_WRITE_LIST@
M_REPO_OK=@M_REPO_OK@
M_APT_UPDATE=@M_APT_UPDATE@
M_APT_UPDATE_FAIL=@M_APT_UPDATE_FAIL@
M_INDEX_OK=@M_INDEX_OK@
M_CHECK_PKG=@M_CHECK_PKG@
M_NO_PKG=@M_NO_PKG@
M_PKG_OK=@M_PKG_OK@
M_INSTALLING=@M_INSTALLING@
M_INSTALL_FAIL=@M_INSTALL_FAIL@
M_DONE=@M_DONE@

fail() { echo "✗ $1"; exit 1; }

KEYTMP=$(mktemp) || fail "$M_TMP"
trap 'rm -rf "${KEYTMP:-}" "${PREV:-}" "${GNUPGTMP:-}"' EXIT
PREV=$(mktemp) || fail "$M_TMP"
GNUPGTMP=$(mktemp -d) || fail "$M_TMP"
HAD_LIST=0
if [ -f "$LIST" ]; then
  cp -p "$LIST" "$PREV" || fail "$(printf "$M_SAVE_LIST" "$LIST")"
  HAD_LIST=1
fi
undo_list() { if [ "$HAD_LIST" = 1 ]; then cp -p "$PREV" "$LIST"; else rm -f "$LIST"; fi; }

ensure_downloader() {
  if command -v curl >/dev/null 2>&1 || command -v wget >/dev/null 2>&1; then
    return 0
  fi
  echo "$M_NEED_CURL"
  DEBIAN_FRONTEND=noninteractive apt-get install -y curl ca-certificates
}

download_key() {
  if command -v curl >/dev/null 2>&1; then
    curl -4 -fsSL --connect-timeout 15 --max-time 60 "$KEY_URL" -o "$KEYTMP"
  elif command -v wget >/dev/null 2>&1; then
    wget -4 -nv -T 60 -O "$KEYTMP" "$KEY_URL"
  else
    echo "$M_NO_DL"
    return 127
  fi
}

echo "$M_PREPARE"
echo "$M_DETECT"
echo "✓ $DISTRO ($CODENAME)"

echo "$M_KEY_DL"
install -d -m 0755 "$KEYRING_DIR" || fail "$(printf "$M_MKDIR" "$KEYRING_DIR")"
ensure_downloader || fail "$M_CURL_FAIL"
download_key || fail "$(printf "$M_DL_FAIL" "$KEY_URL" "$?")"
echo "$M_KEY_OK"

# O arquivo traz mais de uma chave principal (uma delas, antiga e fraca). A conferência
# é pela impressão digital da chave PRINCIPAL ("pub"): uma subchave com a mesma
# impressão não vale.
echo "$M_FPR_CHECK"
PRIMARIES=$(gpg --batch --show-keys --with-colons "$KEYTMP" 2>/dev/null | awk -F: '$1=="pub"{p=1} $1=="fpr"&&p{print $10; p=0}')
echo "$PRIMARIES" | grep -qx "$KEY_FPR" || fail "$(printf "$M_FPR_MISSING" "$KEY_FPR")"
# Importa tudo num chaveiro descartável e exporta SÓ a chave conferida: o chaveiro que o
# apt vai confiar tem uma chave, não duas.
GNUPGHOME="$GNUPGTMP" gpg --batch --import "$KEYTMP" >/dev/null 2>&1 || fail "$M_IMPORT_FAIL"
GNUPGHOME="$GNUPGTMP" gpg --batch --export "$KEY_FPR" > "$KEYRING" 2>/dev/null
GNUPGHOME="$GNUPGTMP" gpgconf --kill gpg-agent >/dev/null 2>&1 || true
if [ ! -s "$KEYRING" ]; then
  rm -f "$KEYRING"
  fail "$(printf "$M_EXTRACT_FAIL" "$KEY_FPR")"
fi
chmod 0644 "$KEYRING"
printf "$M_KEY_INSTALLED\n" "$KEYRING"

echo "$M_REPO_CONF"
printf 'deb [signed-by=%s] https://liquorix.net/debian %s main\n' "$KEYRING" "$CODENAME" > "$LIST" || fail "$(printf "$M_WRITE_LIST" "$LIST")"
printf "$M_REPO_OK\n" "$CODENAME"

echo "$M_APT_UPDATE"
if ! timeout 180 apt-get update; then
  undo_list
  fail "$M_APT_UPDATE_FAIL"
fi
echo "$M_INDEX_OK"

for PKG in $PKGS; do
  printf "$M_CHECK_PKG\n" "$PKG"
  CAND=$(LC_ALL=C apt-cache policy "$PKG" 2>/dev/null | awk '/^ *Candidate:/ {print $2; exit}')
  if [ -z "$CAND" ] || [ "$CAND" = "(none)" ]; then
    undo_list
    fail "$(printf "$M_NO_PKG" "$PKG" "$CODENAME")"
  fi
  printf "$M_PKG_OK\n" "$CAND"
done

echo "$M_INSTALLING"
# `rc` guarda o código ANTES do `undo_list` (que sobrescreveria o `$?`).
DEBIAN_FRONTEND=noninteractive apt-get install -y $PKGS
rc=$?
if [ "$rc" -ne 0 ]; then
  undo_list
  fail "$(printf "$M_INSTALL_FAIL" "$PKGS" "$rc")"
fi
echo "$M_DONE"
"#;

/// Script (bash) que instala o Liquorix no Debian/Ubuntu, no mesmo molde do XanMod:
/// etapas visíveis, chave conferida pela impressão digital da chave PRINCIPAL e
/// exportada sozinha para o chaveiro, e o repositório desfeito se qualquer passo falhar.
pub fn liquorix_install_script(codename: &str, distro_name: &str, keyring_dir: &str, list_path: &str) -> Result<String, String> {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[a-z][a-z0-9-]{1,30}$").expect("regex"));
    if !re.is_match(codename) {
        return Err(format!("codinome inválido: {codename:?}"));
    }
    let values: Vec<(&str, String)> = vec![
        ("@CODENAME@", codename.to_owned()),
        ("@DISTRO@", distro_name.to_owned()),
        ("@KEYRING_DIR@", keyring_dir.to_owned()),
        ("@LIST@", list_path.to_owned()),
        ("@KEY_URL@", LIQUORIX_KEY_URL.to_owned()),
        ("@KEY_FPR@", LIQUORIX_KEY_FPR.to_owned()),
        ("@PKGS@", LIQUORIX_PACKAGES.to_owned()),
        ("@M_TMP@", tr("Could not create a temporary file.")),
        ("@M_SAVE_LIST@", tr("Could not save a copy of %s before changing it. Nothing was changed.")),
        ("@M_NO_DL@", tr("neither curl nor wget is installed")),
        ("@M_NEED_CURL@", tr("Neither curl nor wget is installed; installing curl to download the key...")),
        ("@M_CURL_FAIL@", tr("Could not install curl, which is needed to download the key. Nothing was changed.")),
        ("@M_PREPARE@", tr("Preparing the Liquorix installation...")),
        ("@M_DETECT@", tr("Detecting the distribution...")),
        ("@M_KEY_DL@", tr("Downloading the Liquorix repository key...")),
        ("@M_MKDIR@", tr("Could not create %s.")),
        ("@M_DL_FAIL@", tr("Could not download the key from %s (code %s). Nothing was changed.")),
        ("@M_KEY_OK@", tr("✓ Key downloaded")),
        ("@M_FPR_CHECK@", tr("Checking the key fingerprint...")),
        ("@M_FPR_MISSING@", tr("The downloaded file does not contain the expected key (%s). Nothing was changed.")),
        ("@M_IMPORT_FAIL@", tr("Could not read the downloaded key. Nothing was changed.")),
        ("@M_EXTRACT_FAIL@", tr("Could not extract the verified key (%s). Nothing was changed.")),
        ("@M_KEY_INSTALLED@", tr("✓ Key verified and installed at %s")),
        ("@M_REPO_CONF@", tr("Configuring the Liquorix repository...")),
        ("@M_WRITE_LIST@", tr("Could not write %s.")),
        ("@M_REPO_OK@", tr("✓ Repository configured (%s)")),
        ("@M_APT_UPDATE@", tr("Updating the package lists...")),
        ("@M_APT_UPDATE_FAIL@", tr("apt update failed. The Liquorix repository was undone and the system is as it was.")),
        ("@M_INDEX_OK@", tr("✓ Indexes updated")),
        ("@M_CHECK_PKG@", tr("Checking package %s...")),
        ("@M_NO_PKG@", tr("The Liquorix repository does not have package %s for '%s'. The repository was undone and nothing was installed.")),
        ("@M_PKG_OK@", tr("✓ Package found (%s)")),
        ("@M_INSTALLING@", tr("Installing Liquorix...")),
        ("@M_INSTALL_FAIL@", tr("Installing %s failed (apt-get, code %s). The Liquorix repository was undone; no kernel was installed. See the messages above.")),
        ("@M_DONE@", tr("✓ Liquorix installed successfully. Reboot and choose the kernel in GRUB. The current kernel was not removed.")),
    ];
    let mut script = LIQUORIX_SCRIPT.to_owned();
    for (marker, value) in values {
        script = script.replace(marker, &shell_quote(&value));
    }
    Ok(script)
}

// ------------------------------------------------------------ Debian backports

pub const DEBIAN_KEYRING: &str = "/usr/share/keyrings/debian-archive-keyring.gpg";

const BACKPORTS_SCRIPT: &str = r#"
exec 2>&1
fail() { echo "✗ $1"; exit 1; }

CODENAME=@CODENAME@
APT_DIR=@APT_DIR@
KEYRING=@KEYRING@
SUITE="$CODENAME-backports"
LIST="$APT_DIR/sources.list.d/$SUITE.sources"

M_NO_KEYRING=@M_NO_KEYRING@
M_PREPARE=@M_PREPARE@
M_ALREADY=@M_ALREADY@
M_ENABLED=@M_ENABLED@
M_WRITE_FAIL=@M_WRITE_FAIL@
M_UPDATE=@M_UPDATE@
M_UPDATE_FAIL=@M_UPDATE_FAIL@
M_CHECK=@M_CHECK@
M_SIM_FAIL=@M_SIM_FAIL@
M_NOTHING_NEWER=@M_NOTHING_NEWER@
M_INSTALLING=@M_INSTALLING@
M_INSTALL_FAIL=@M_INSTALL_FAIL@
M_DONE=@M_DONE@

[ -f "$KEYRING" ] || fail "$(printf "$M_NO_KEYRING" "$KEYRING")"
echo "$M_PREPARE"

# Só desfaz o que ESTE script criou: um backports que já estava configurado nunca é tocado.
CREATED=0
undo() { if [ "$CREATED" = 1 ]; then rm -f "$LIST"; fi; }

# Já está configurado (em qualquer arquivo, ignorando comentários)?
if cat "$APT_DIR/sources.list" "$APT_DIR"/sources.list.d/*.list "$APT_DIR"/sources.list.d/*.sources 2>/dev/null \
     | grep -v '^[[:space:]]*#' | grep -qE "[[:space:]]$SUITE([[:space:]]|\$)"; then
  echo "$M_ALREADY"
else
  mkdir -p "$APT_DIR/sources.list.d"
  cat > "$LIST" <<SRC || fail "$(printf "$M_WRITE_FAIL" "$LIST")"
Types: deb
URIs: http://deb.debian.org/debian
Suites: $SUITE
Components: main
Signed-By: $KEYRING
SRC
  CREATED=1
  printf "$M_ENABLED\n" "$SUITE"
fi

echo "$M_UPDATE"
if ! timeout 180 apt-get update; then
  undo
  fail "$M_UPDATE_FAIL"
fi

# Simula antes de instalar: se o backports não traz nada mais novo, avisa e desfaz.
echo "$M_CHECK"
SIM=$(LC_ALL=C apt-get -s -t "$SUITE" install linux-image-amd64 linux-headers-amd64 2>&1) || {
  undo
  fail "$(printf "$M_SIM_FAIL" "$(printf '%s\n' "$SIM" | tail -n 1)")"
}
if ! printf '%s\n' "$SIM" | grep -q '^Inst linux-image-'; then
  undo
  fail "$M_NOTHING_NEWER"
fi

echo "$M_INSTALLING"
DEBIAN_FRONTEND=noninteractive apt-get install -y -t "$SUITE" linux-image-amd64 linux-headers-amd64
rc=$?
if [ "$rc" -ne 0 ]; then
  undo
  fail "$(printf "$M_INSTALL_FAIL" "$rc")"
fi
echo "$M_DONE"
"#;

/// Script (bash, como root) que instala o kernel mais novo do próprio Debian pelo `<codinome>-backports`
/// (repositório OFICIAL, assinado com a chave do Debian: não entra chave de terceiros). Habilita o
/// repositório só se ainda não estiver, simula antes de instalar, e desfaz o que criou se algo falhar.
pub fn debian_backports_script(codename: &str, apt_dir: &str, keyring: &str) -> Result<String, String> {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[a-z][a-z0-9-]{1,30}$").expect("regex"));
    if !re.is_match(codename) {
        return Err(format!("codinome inválido: {codename:?}"));
    }
    let values: Vec<(&str, String)> = vec![
        ("@CODENAME@", codename.to_owned()),
        ("@APT_DIR@", apt_dir.to_owned()),
        ("@KEYRING@", keyring.to_owned()),
        ("@M_NO_KEYRING@", tr("The Debian archive keyring (%s) is missing; install the debian-archive-keyring package. Nothing was changed.")),
        ("@M_PREPARE@", tr("Preparing the Debian backports kernel installation...")),
        ("@M_ALREADY@", tr("✓ The backports repository is already enabled")),
        ("@M_ENABLED@", tr("✓ Enabled the official repository %s")),
        ("@M_WRITE_FAIL@", tr("Could not write %s. Nothing was changed.")),
        ("@M_UPDATE@", tr("Updating the package lists...")),
        ("@M_UPDATE_FAIL@", tr("apt update failed. What this script enabled was undone.")),
        ("@M_CHECK@", tr("Checking what backports offers...")),
        ("@M_SIM_FAIL@", tr("apt could not plan the installation (%s). What this script enabled was undone.")),
        ("@M_NOTHING_NEWER@", tr("Backports has no newer kernel than the one you already have. What this script enabled was undone.")),
        ("@M_INSTALLING@", tr("Installing the newer Debian kernel and its headers...")),
        ("@M_INSTALL_FAIL@", tr("Installing the kernel failed (apt-get, code %s). What this script enabled was undone; see the messages above.")),
        ("@M_DONE@", tr("✓ Newer Debian kernel installed. Reboot and choose it in GRUB. The current kernel was not removed.")),
    ];
    let mut script = BACKPORTS_SCRIPT.to_owned();
    for (marker, value) in values {
        script = script.replace(marker, &shell_quote(&value));
    }
    Ok(script)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU32, Ordering};

    // ---- scripts de atualização e GRUB

    fn bash_ok(script: &str) {
        let out = Command::new("bash").arg("-n").arg("-c").arg(script).output().expect("bash");
        assert!(out.status.success(), "sintaxe inválida:\n{script}\n{}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn todos_os_scripts_tem_sintaxe_valida() {
        for backend in [Backend::Fedora, Backend::Debian, Backend::Arch] {
            bash_ok(&check_updates_script(backend).unwrap());
            bash_ok(&download_updates_script(backend).unwrap());
        }
        bash_ok(&set_default_debian_script("6.8.0-31-generic"));
        bash_ok(&xanmod_install_script("noble", "Ubuntu 24.04", XANMOD_KEYRING_DIR, XANMOD_LIST_PATH).unwrap());
    }

    #[test]
    fn backends_sem_suporte_nao_tem_script() {
        assert!(check_updates_script(Backend::Atomic).is_none());
        assert!(download_updates_script(Backend::Unknown).is_none());
    }

    #[test]
    fn fedora_usa_aspas_nos_globs() {
        assert!(check_updates_script(Backend::Fedora).unwrap().contains("'kernel*'"));
        assert!(download_updates_script(Backend::Fedora).unwrap().contains("--downloadonly"));
    }

    #[test]
    fn debian_nao_mascara_a_falha_do_update_como_nenhuma_atualizacao() {
        // Com `&&`, falha dos índices virava "nenhuma atualização" saindo com 0.
        let script = check_updates_script(Backend::Debian).unwrap();
        assert!(script.starts_with("apt-get update -qq || exit 1;"));
        let dir = scratch("dbg");
        write_stub(&dir, "apt-get", "#!/bin/bash\necho 'E: sem rede'; exit 100\n");
        write_stub(&dir, "apt", "#!/bin/bash\necho 'linux-image-x/noble 1 amd64'\n");
        let out = run_with_path(&script, &dir, &[]);
        assert_eq!(out.0, 1, "a falha tem que aparecer como falha");
    }

    #[test]
    fn debian_com_atualizacao_sai_100_e_sem_atualizacao_sai_0() {
        let script = check_updates_script(Backend::Debian).unwrap();
        let dir = scratch("dbu");
        write_stub(&dir, "apt-get", "#!/bin/bash\nexit 0\n");
        write_stub(&dir, "apt", "#!/bin/bash\nprintf 'linux-image-6.8.0-40-generic/noble 6.8.0-40 amd64 [upgradable]\\nbash/noble 1 amd64\\n'\n");
        let (code, out) = run_with_path(&script, &dir, &[]);
        assert_eq!(code, 100);
        assert!(out.contains("linux-image-6.8.0-40"));
        assert!(!out.contains("bash/"));
        write_stub(&dir, "apt", "#!/bin/bash\nprintf 'bash/noble 1 amd64\\n'\n");
        let (code, out) = run_with_path(&script, &dir, &[]);
        assert_eq!(code, 0);
        assert!(out.contains("No kernel update available."));
    }

    #[test]
    fn arch_nao_atualiza_o_sistema_para_consultar() {
        let script = check_updates_script(Backend::Arch).unwrap();
        assert!(!script.contains("pacman -Sy"), "consultar não pode sincronizar nem atualizar");
        // Sem `checkupdates`: diz como proceder e sai com erro.
        let dir = scratch("arch1");
        let (code, out) = run_with_path(&script, &dir, &["sem-checkupdates"]);
        assert_eq!(code, 1);
        assert!(out.contains("checkupdates"));
        // Com `checkupdates`: só linhas de kernel, nunca linux-firmware.
        write_stub(&dir, "checkupdates", "#!/bin/bash\nprintf 'linux-zen 6.9-1 -> 6.10-1\\nlinux-firmware 1 -> 2\\nbash 5 -> 6\\n'\n");
        let (code, out) = run_with_path(&script, &dir, &[]);
        assert_eq!(code, 100);
        assert!(out.contains("linux-zen") && !out.contains("linux-firmware") && !out.contains("bash"));
    }

    #[test]
    fn arch_atualiza_aur_e_variantes_que_a_lista_enumerada_perdia() {
        let script = check_updates_script(Backend::Arch).unwrap();
        let dir = scratch("arch2");
        write_stub(&dir, "checkupdates", "#!/bin/bash\nprintf 'linux-zen-lts 1 -> 2\\nlinux-cachyos 1 -> 2\\n'\n");
        let (code, out) = run_with_path(&script, &dir, &[]);
        assert_eq!(code, 100);
        assert!(out.contains("linux-zen-lts") && out.contains("linux-cachyos"));
    }

    #[test]
    fn arch_baixar_e_atualizar_o_sistema_inteiro() {
        assert_eq!(download_updates_script(Backend::Arch).unwrap(), "pacman -Syu --noconfirm");
    }

    #[test]
    fn grub_nao_mexe_no_etc_se_a_versao_nao_tem_entrada() {
        // O script de verdade, em cópia isolada do /etc e do /boot.
        let dir = scratch("grub");
        let root = dir.join("root");
        fs::create_dir_all(root.join("boot/grub")).unwrap();
        fs::create_dir_all(root.join("etc/default")).unwrap();
        fs::write(root.join("boot/grub/grub.cfg"), "menuentry 'Ubuntu, with Linux 6.8.0-31-generic' {\n}\n").unwrap();
        fs::write(root.join("etc/default/grub"), "GRUB_DEFAULT=0\n").unwrap();
        let script = set_default_debian_script("9.9.9-1-nao-existe")
            .replace("/boot/grub/grub.cfg", &root.join("boot/grub/grub.cfg").display().to_string())
            .replace("/etc/default/grub", &root.join("etc/default/grub").display().to_string());
        write_stub(&dir, "update-grub", "#!/bin/bash\necho update-grub >> \"$CALLS\"\n");
        write_stub(&dir, "grub-set-default", "#!/bin/bash\necho \"grub-set-default $*\" >> \"$CALLS\"\n");
        let (code, out) = run_with_path(&script, &dir, &[]);
        assert_eq!(code, 1);
        assert!(out.contains("No GRUB entry found for version 9.9.9-1-nao-existe."), "{out}");
        assert_eq!(fs::read_to_string(root.join("etc/default/grub")).unwrap(), "GRUB_DEFAULT=0\n", "o /etc não pode ser tocado");
        assert!(!dir.join("calls.txt").exists());
    }

    #[test]
    fn grub_define_pelo_titulo_e_liga_o_saved() {
        let dir = scratch("grub2");
        let root = dir.join("root");
        fs::create_dir_all(root.join("boot/grub")).unwrap();
        fs::create_dir_all(root.join("etc/default")).unwrap();
        fs::write(root.join("boot/grub/grub.cfg"), "menuentry 'Ubuntu, with Linux 6.8.0-31-generic' --class ubuntu {\n}\nmenuentry 'Ubuntu, with Linux 6.8.0-40-generic' {\n}\n").unwrap();
        fs::write(root.join("etc/default/grub"), "GRUB_DEFAULT=0\n").unwrap();
        let script = set_default_debian_script("6.8.0-31-generic")
            .replace("/boot/grub/grub.cfg", &root.join("boot/grub/grub.cfg").display().to_string())
            .replace("/etc/default/grub", &root.join("etc/default/grub").display().to_string());
        write_stub(&dir, "update-grub", "#!/bin/bash\necho update-grub >> \"$CALLS\"\n");
        write_stub(&dir, "grub-set-default", "#!/bin/bash\necho \"grub-set-default $*\" >> \"$CALLS\"\n");
        let (code, out) = run_with_path(&script, &dir, &[]);
        assert_eq!(code, 0, "{out}");
        assert_eq!(fs::read_to_string(root.join("etc/default/grub")).unwrap(), "GRUB_DEFAULT=saved\n");
        let calls = fs::read_to_string(dir.join("calls.txt")).unwrap();
        assert!(calls.contains("grub-set-default Ubuntu, with Linux 6.8.0-31-generic"), "{calls}");
        assert!(calls.contains("update-grub"));
        assert!(out.contains("Default set: Ubuntu, with Linux 6.8.0-31-generic"));
    }

    #[test]
    fn grub_versao_com_caracteres_de_regex_e_tratada_como_texto() {
        // `grep -F`: o `+` de uma versão não pode virar operador de repetição.
        let script = set_default_debian_script("6.12.1+rc1-1.x");
        assert!(script.contains("version='6.12.1+rc1-1.x'") || script.contains("version=6.12.1+rc1-1.x") || script.contains("version='6.12.1+rc1-1.x'"));
        assert!(script.contains("grep -F --"));
    }

    // ---- XanMod: roda o script de verdade, com comandos falsos

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("monolito-core-{tag}-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_stub(dir: &Path, name: &str, body: &str) {
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let path = bin.join(name);
        fs::write(&path, body).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Roda `script` com o `bin` falso na frente do PATH. Devolve (status, stdout+stderr).
    fn run_with_path(script: &str, dir: &Path, flags: &[&str]) -> (i32, String) {
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        // Esconde os binários reais que o script consultaria, para o teste não depender da máquina.
        let mut path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
        if flags.contains(&"sem-checkupdates") {
            path = format!("{}:/usr/bin:/bin", bin.display());
        }
        let out = Command::new("bash")
            .arg("-c")
            .arg(script)
            .env("PATH", path)
            .env("CALLS", dir.join("calls.txt"))
            .output()
            .expect("bash");
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        (out.status.code().unwrap_or(-1), text)
    }

    const CURL: &str = r#"#!/bin/bash
echo "curl $*" >> "$CALLS"
[ "$STUB_CURL_FAIL" = 1 ] && { echo "curl: (6) Could not resolve host: dl.xanmod.org" >&2; exit 6; }
while [ $# -gt 0 ]; do [ "$1" = "-o" ] && out="$2"; shift; done
echo "-----BEGIN PGP PUBLIC KEY BLOCK-----" > "$out"
"#;
    const GPG: &str = r#"#!/bin/bash
echo "gpg $*" >> "$CALLS"
case "$*" in
  *--show-keys*) printf 'pub:-:2048:1:86F7D09EE734E623:1483753200:::-:::scSC::::::23::0:\nfpr:::::::::%s:\n' "${STUB_FPR:-D38D7D1DA1349567ADED882D86F7D09EE734E623}" ;;
  *--dearmor*)
    case "$*" in *--batch*--yes*|*--yes*--batch*) ;; *) echo "gpg: arquivo já existe. Sobrescrever? (s/N)" >&2; exit 2;; esac
    while [ $# -gt 0 ]; do [ "$1" = "-o" ] && out="$2"; shift; done
    echo "KEYRING" > "$out" ;;
esac
"#;
    const APT_GET: &str = r#"#!/bin/bash
echo "apt-get $*" >> "$CALLS"
case "$1" in
  update) [ "$STUB_UPDATE_FAIL" = 1 ] && { echo "E: O repositório 'http://deb.xanmod.org releases Release' não tem um arquivo Release."; exit 100; }; echo "Hit:1 http://archive.ubuntu.com resolute InRelease" ;;
  install) [ "$STUB_INSTALL_FAIL" = 1 ] && { echo "E: Não foi possível instalar."; exit 100; }; echo "Setting up $3" ;;
esac
"#;
    const APT_CACHE: &str = r#"#!/bin/bash
echo "apt-cache LC_ALL=$LC_ALL $*" >> "$CALLS"
cand="${STUB_CAND:-6.12.1-0xanmod1}"
if [ "$LC_ALL" = C ]; then
  [ "$cand" = none ] && cand="(none)"
  printf '%s:\n  Installed: (none)\n  Candidate: %s\n' "$3" "$cand"
else
  printf '%s:\n  Instalado: (nenhum)\n  Candidato: %s\n' "$3" "$cand"
fi
"#;

    struct Xan {
        dir: PathBuf,
        keyring_dir: PathBuf,
        list: PathBuf,
    }

    impl Xan {
        fn new() -> Self {
            let dir = scratch("xan");
            for (name, body) in [("curl", CURL), ("gpg", GPG), ("apt-get", APT_GET), ("apt-cache", APT_CACHE)] {
                write_stub(&dir, name, body);
            }
            fs::write(dir.join("calls.txt"), "").unwrap();
            Self { keyring_dir: dir.join("keyrings"), list: dir.join("xanmod-release.list"), dir }
        }

        fn run(&self, codename: &str, env: &[(&str, &str)]) -> (i32, String) {
            let script = xanmod_install_script(codename, "Ubuntu 26.04.1 LTS", self.keyring_dir.to_str().unwrap(), self.list.to_str().unwrap()).unwrap();
            let mut cmd = Command::new("bash");
            cmd.arg("-c").arg(script)
                .env("PATH", format!("{}:{}", self.dir.join("bin").display(), std::env::var("PATH").unwrap()))
                .env("CALLS", self.dir.join("calls.txt"))
                .env("LANG", "pt_BR.UTF-8")
                .env_remove("LC_ALL");
            for (k, v) in env {
                cmd.env(k, v);
            }
            let out = cmd.output().unwrap();
            (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
        }

        fn calls(&self) -> Vec<String> {
            fs::read_to_string(self.dir.join("calls.txt")).unwrap().lines().map(str::to_owned).collect()
        }

        fn called(&self, prefix: &str) -> bool {
            self.calls().iter().any(|c| c.starts_with(prefix))
        }
    }

    #[test]
    fn xanmod_ubuntu_resolute_instala_com_o_codinome() {
        let x = Xan::new();
        let (code, out) = x.run("resolute", &[]);
        assert_eq!(code, 0, "{out}");
        let list = fs::read_to_string(&x.list).unwrap();
        assert_eq!(list, format!("deb [signed-by={}/xanmod-archive-keyring.gpg] http://deb.xanmod.org resolute main\n", x.keyring_dir.display()));
        assert!(!list.contains("releases"));
        assert!(x.keyring_dir.join("xanmod-archive-keyring.gpg").is_file());
        assert!(out.contains("✓ Ubuntu 26.04.1 LTS (resolute)"));
        assert!(out.contains("✓ XanMod installed successfully"));
    }

    #[test]
    fn xanmod_ordem_das_etapas_e_pacote_certo() {
        let x = Xan::new();
        x.run("resolute", &[]);
        let apt: Vec<String> = x.calls().into_iter().filter(|c| c.starts_with("apt-get")).collect();
        assert_eq!(apt[0], "apt-get update");
        assert_eq!(apt[1], "apt-get install -y linux-xanmod-x64v3");
        assert!(x.calls()[0].starts_with("curl"));
        assert!(x.called("apt-cache"));
    }

    #[test]
    fn xanmod_etapas_aparecem_no_log() {
        let (_, out) = Xan::new().run("resolute", &[]);
        for etapa in ["Detecting the distribution", "Downloading the XanMod repository key", "Checking the key fingerprint", "Configuring the XanMod repository", "Updating the package lists", "Checking package linux-xanmod-x64v3", "Installing XanMod"] {
            assert!(out.contains(etapa), "faltou: {etapa}");
        }
    }

    #[test]
    fn xanmod_download_com_timeouts_e_sem_silenciar_erros() {
        let x = Xan::new();
        x.run("resolute", &[]);
        let curl = x.calls().into_iter().find(|c| c.starts_with("curl")).unwrap();
        for trecho in ["-4", "-fsSL", "--connect-timeout 15", "--max-time 60", "https://dl.xanmod.org/archive.key"] {
            assert!(curl.contains(trecho), "{curl}");
        }
    }

    #[test]
    fn xanmod_falha_de_rede_nao_altera_nada_e_mostra_o_motivo() {
        let x = Xan::new();
        let (code, out) = x.run("resolute", &[("STUB_CURL_FAIL", "1")]);
        assert_eq!(code, 1);
        assert!(out.contains("Could not download the key"));
        assert!(out.contains("Could not resolve host"));
        assert!(!x.list.exists());
        assert!(!x.called("apt-get"));
    }

    #[test]
    fn xanmod_chave_com_impressao_digital_errada_e_recusada() {
        let x = Xan::new();
        let (code, out) = x.run("resolute", &[("STUB_FPR", &"AAAA".repeat(10))]);
        assert_eq!(code, 1);
        assert!(out.contains("expected fingerprint"));
        assert!(!x.keyring_dir.join("xanmod-archive-keyring.gpg").exists());
        assert!(!x.list.exists());
        assert!(!x.called("apt-get"));
    }

    #[test]
    fn xanmod_gpg_nunca_pergunta_se_pode_sobrescrever() {
        let x = Xan::new();
        fs::create_dir_all(&x.keyring_dir).unwrap();
        fs::write(x.keyring_dir.join("xanmod-archive-keyring.gpg"), "antigo").unwrap();
        let (code, out) = x.run("resolute", &[]);
        assert_eq!(code, 0, "{out}");
        let dearmor = x.calls().into_iter().find(|c| c.contains("--dearmor")).unwrap();
        assert!(dearmor.contains("--batch") && dearmor.contains("--yes"));
    }

    #[test]
    fn xanmod_apt_update_falhando_desfaz_e_restaura_o_arquivo_anterior() {
        let x = Xan::new();
        let (code, out) = x.run("resolute", &[("STUB_UPDATE_FAIL", "1")]);
        assert_eq!(code, 1);
        assert!(out.contains("não tem um arquivo Release") && out.contains("apt update failed"));
        assert!(!x.list.exists());
        assert!(!x.calls().iter().any(|c| c.starts_with("apt-get install")));

        let anterior = "deb [signed-by=/x] http://deb.xanmod.org antigo main\n";
        fs::write(&x.list, anterior).unwrap();
        let (code, _) = x.run("resolute", &[("STUB_UPDATE_FAIL", "1")]);
        assert_eq!(code, 1);
        assert_eq!(fs::read_to_string(&x.list).unwrap(), anterior);
    }

    #[test]
    fn xanmod_pacote_inexistente_para_o_codinome() {
        let x = Xan::new();
        let (code, out) = x.run("resolute", &[("STUB_CAND", "none")]);
        assert_eq!(code, 1);
        assert!(out.contains("does not have package linux-xanmod-x64v3 for 'resolute'"));
        assert!(!x.list.exists());
        assert!(!x.calls().iter().any(|c| c.starts_with("apt-get install")));
    }

    #[test]
    fn xanmod_consulta_do_pacote_nao_depende_do_idioma() {
        let x = Xan::new();
        x.run("resolute", &[]);
        let consulta = x.calls().into_iter().find(|c| c.starts_with("apt-cache")).unwrap();
        assert!(consulta.contains("LC_ALL=C"));
    }

    #[test]
    fn xanmod_falha_na_instalacao_desfaz_o_repositorio_e_mostra_o_codigo_real() {
        let x = Xan::new();
        let (code, out) = x.run("resolute", &[("STUB_INSTALL_FAIL", "1")]);
        assert_eq!(code, 1);
        assert!(out.contains("Installing linux-xanmod-x64v3 failed"));
        assert!(!out.contains("✓ XanMod installed"));
        assert!(!x.list.exists(), "o repositório ficou em disco apesar da falha");
        assert!(out.contains("The XanMod repository was undone"));
        assert!(out.contains("(apt-get, code 100)"), "o código real, não o da negação: {out}");

        let anterior = "deb [signed-by=/x] http://deb.xanmod.org antigo main\n";
        fs::write(&x.list, anterior).unwrap();
        x.run("resolute", &[("STUB_INSTALL_FAIL", "1")]);
        assert_eq!(fs::read_to_string(&x.list).unwrap(), anterior);
    }

    #[test]
    fn xanmod_todo_caminho_de_falha_desfaz_o_repositorio() {
        for (nome, env) in [("update", ("STUB_UPDATE_FAIL", "1")), ("pacote", ("STUB_CAND", "none")), ("instalacao", ("STUB_INSTALL_FAIL", "1"))] {
            let x = Xan::new();
            let (code, _) = x.run("resolute", &[env]);
            assert_eq!(code, 1, "{nome}");
            assert!(!x.list.exists(), "{nome} deixou o repositório no disco");
        }
    }

    #[test]
    fn xanmod_nao_troca_para_realtime_nem_remove_kernel() {
        let script = xanmod_install_script("resolute", "Ubuntu", XANMOD_KEYRING_DIR, XANMOD_LIST_PATH).unwrap();
        assert!(script.contains("PKG=linux-xanmod-x64v3"));
        assert!(!script.contains("xanmod-rt"));
        for proibido in ["purge", "autoremove", "remove ", "rm -rf", "dpkg -r", "releases"] {
            assert!(!script.contains(proibido), "{proibido}");
        }
    }

    #[test]
    fn xanmod_codinome_malicioso_e_recusado() {
        for ruim in ["", "a", "x; rm -rf /", "UPPER", "noble\nfoo", "../x", "a b"] {
            assert!(xanmod_install_script(ruim, "D", XANMOD_KEYRING_DIR, XANMOD_LIST_PATH).is_err(), "{ruim:?}");
        }
    }

    // ---- Liquorix

    /// gpg falso. O arquivo "baixado" tem DUAS chaves principais (a DSA antiga e a RSA);
    /// STUB_ONLY_OLD deixa só a antiga; STUB_SUBKEY põe a impressão esperada só como SUBCHAVE.
    const LQX_GPG: &str = r#"#!/bin/bash
echo "gpg GNUPGHOME=${GNUPGHOME:-} $*" >> "$CALLS"
case "$*" in
  *--show-keys*)
    if [ "$STUB_ONLY_OLD" = 1 ]; then
      printf 'pub:-:1024:17:3EFF4F272FB2CD80:::-:::scESC::::::23::0:\nfpr:::::::::70C4F178C4AC36D29A3B52F03EFF4F272FB2CD80:\nsub:-:2048:16:X:::::e::::::23:\nfpr:::::::::6EE1737F98C64E5970649D4C62CD28E1AF06A3FF:\n'
    elif [ "$STUB_SUBKEY" = 1 ]; then
      printf 'pub:-:4096:1:AAAAAAAAAAAAAAAA:::-:::scESC::::::23::0:\nfpr:::::::::AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA:\nsub:-:4096:1:BBBB:::::e::::::23:\nfpr:::::::::C5ADB4F3FEBBCE27A3E54D7D9AE4078033F8024D:\n'
    else
      printf 'pub:-:1024:17:3EFF4F272FB2CD80:::-:::scESC::::::23::0:\nfpr:::::::::70C4F178C4AC36D29A3B52F03EFF4F272FB2CD80:\nsub:-:2048:16:X:::::e::::::23:\nfpr:::::::::6EE1737F98C64E5970649D4C62CD28E1AF06A3FF:\npub:-:4096:1:9AE4078033F8024D:::-:::scESC::::::23::0:\nfpr:::::::::C5ADB4F3FEBBCE27A3E54D7D9AE4078033F8024D:\nsub:-:4096:1:Y:::::e::::::23:\nfpr:::::::::BF6C6B377F866F4F8AD48FB8F619DE13626330BF:\n'
    fi ;;
  *--import*) [ "$STUB_IMPORT_FAIL" = 1 ] && exit 2; echo imported > "$GNUPGHOME/imported" ;;
  *--export*)
    [ "$STUB_EXPORT_EMPTY" = 1 ] && exit 0
    case "$*" in *C5ADB4F3FEBBCE27A3E54D7D9AE4078033F8024D*) printf 'ONLY-THE-RSA-KEY' ;; *) printf 'EVERYTHING' ;; esac ;;
esac
"#;
    const LQX_APT_CACHE: &str = r#"#!/bin/bash
echo "apt-cache LC_ALL=$LC_ALL $*" >> "$CALLS"
pkg="$2"
if [ "$LC_ALL" = C ] && [ "$STUB_MISSING_PKG" = "$pkg" ]; then
  printf '%s:\n  Installed: (none)\n  Candidate: (none)\n' "$pkg"
else
  printf '%s:\n  Installed: (none)\n  Candidate: 6.17.5-1~trixie\n' "$pkg"
fi
"#;

    struct Lqx {
        dir: PathBuf,
        keyring_dir: PathBuf,
        list: PathBuf,
    }

    impl Lqx {
        fn new() -> Self {
            let dir = scratch("lqx");
            for (name, body) in [("curl", CURL), ("gpg", LQX_GPG), ("apt-get", APT_GET), ("apt-cache", LQX_APT_CACHE)] {
                write_stub(&dir, name, body);
            }
            write_stub(&dir, "gpgconf", "#!/bin/bash\nexit 0\n");
            fs::write(dir.join("calls.txt"), "").unwrap();
            Self { keyring_dir: dir.join("keyrings"), list: dir.join("liquorix.list"), dir }
        }

        fn script(&self) -> String {
            liquorix_install_script("trixie", "Debian GNU/Linux 13 (trixie)", self.keyring_dir.to_str().unwrap(), self.list.to_str().unwrap()).unwrap()
        }

        fn run_with(&self, path: String, env: &[(&str, &str)]) -> (i32, String) {
            let mut cmd = Command::new("bash");
            cmd.arg("-c").arg(self.script()).env("PATH", path).env("CALLS", self.dir.join("calls.txt")).env("LANG", "pt_BR.UTF-8").env_remove("LC_ALL");
            for (k, v) in env {
                cmd.env(k, v);
            }
            let out = cmd.output().unwrap();
            (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
        }

        fn run(&self, env: &[(&str, &str)]) -> (i32, String) {
            self.run_with(format!("{}:{}", self.dir.join("bin").display(), std::env::var("PATH").unwrap()), env)
        }

        fn calls(&self) -> Vec<String> {
            fs::read_to_string(self.dir.join("calls.txt")).unwrap().lines().map(str::to_owned).collect()
        }
    }

    #[test]
    fn liquorix_instala_com_a_chave_certa_e_so_ela() {
        let l = Lqx::new();
        let (code, out) = l.run(&[]);
        assert_eq!(code, 0, "{out}");
        // O chaveiro do apt tem SÓ a chave RSA conferida, nunca o arquivo inteiro (que traz a DSA fraca).
        assert_eq!(fs::read_to_string(l.keyring_dir.join("liquorix-archive-keyring.gpg")).unwrap(), "ONLY-THE-RSA-KEY");
        assert_eq!(
            fs::read_to_string(&l.list).unwrap(),
            format!("deb [signed-by={}/liquorix-archive-keyring.gpg] https://liquorix.net/debian trixie main\n", l.keyring_dir.display())
        );
        assert!(out.contains("✓ Liquorix installed successfully"));
        let apt: Vec<String> = l.calls().into_iter().filter(|c| c.starts_with("apt-get")).collect();
        assert_eq!(apt[0], "apt-get update");
        assert_eq!(apt[1], "apt-get install -y linux-image-liquorix-amd64 linux-headers-liquorix-amd64");
    }

    #[test]
    fn liquorix_o_chaveiro_temporario_nao_e_o_do_usuario() {
        let l = Lqx::new();
        l.run(&[]);
        let import = l.calls().into_iter().find(|c| c.contains("--import")).unwrap();
        assert!(!import.contains("GNUPGHOME= "), "o import tem que usar um GNUPGHOME descartável: {import}");
    }

    #[test]
    fn liquorix_so_a_chave_antiga_e_recusada() {
        let l = Lqx::new();
        let (code, out) = l.run(&[("STUB_ONLY_OLD", "1")]);
        assert_eq!(code, 1);
        assert!(out.contains("does not contain the expected key"));
        assert!(!l.keyring_dir.join("liquorix-archive-keyring.gpg").exists());
        assert!(!l.list.exists());
        assert!(!l.calls().iter().any(|c| c.starts_with("apt-get")));
    }

    #[test]
    fn liquorix_impressao_digital_so_como_subchave_nao_vale() {
        let l = Lqx::new();
        let (code, out) = l.run(&[("STUB_SUBKEY", "1")]);
        assert_eq!(code, 1, "{out}");
        assert!(!l.list.exists());
        assert!(!l.calls().iter().any(|c| c.contains("--import")));
    }

    #[test]
    fn liquorix_falha_ao_extrair_nao_deixa_chaveiro_vazio() {
        let l = Lqx::new();
        let (code, out) = l.run(&[("STUB_EXPORT_EMPTY", "1")]);
        assert_eq!(code, 1);
        assert!(out.contains("Could not extract the verified key"));
        assert!(!l.keyring_dir.join("liquorix-archive-keyring.gpg").exists());
        assert!(!l.list.exists());
    }

    #[test]
    fn liquorix_toda_falha_desfaz_o_repositorio() {
        for (nome, env) in [("update", ("STUB_UPDATE_FAIL", "1")), ("imagem", ("STUB_MISSING_PKG", "linux-image-liquorix-amd64")), ("headers", ("STUB_MISSING_PKG", "linux-headers-liquorix-amd64")), ("instalacao", ("STUB_INSTALL_FAIL", "1"))] {
            let l = Lqx::new();
            let (code, out) = l.run(&[env]);
            assert_eq!(code, 1, "{nome}: {out}");
            assert!(!l.list.exists(), "{nome} deixou o repositório no disco");
        }
    }

    #[test]
    fn liquorix_restaura_o_arquivo_anterior_se_a_instalacao_falhar() {
        let l = Lqx::new();
        let anterior = "deb https://liquorix.net/debian trixie main # meu\n";
        fs::write(&l.list, anterior).unwrap();
        let (code, out) = l.run(&[("STUB_INSTALL_FAIL", "1")]);
        assert_eq!(code, 1);
        assert!(out.contains("(apt-get, code 100)"), "{out}");
        assert_eq!(fs::read_to_string(&l.list).unwrap(), anterior);
    }

    #[test]
    fn liquorix_falha_de_rede_nao_altera_nada() {
        let l = Lqx::new();
        let (code, out) = l.run(&[("STUB_CURL_FAIL", "1")]);
        assert_eq!(code, 1);
        assert!(out.contains("Could not download the key"));
        assert!(!l.list.exists() && !l.calls().iter().any(|c| c.starts_with("apt-get")));
    }

    #[test]
    fn liquorix_nao_remove_nada_nem_usa_script_remoto() {
        let script = liquorix_install_script("trixie", "Debian", XANMOD_KEYRING_DIR, LIQUORIX_LIST_PATH).unwrap();
        for proibido in ["purge", "autoremove", "remove ", "rm -rf /", "| bash", "| sudo", "install-liquorix.sh"] {
            assert!(!script.contains(proibido), "{proibido}");
        }
    }

    #[test]
    fn liquorix_codinome_malicioso_e_recusado() {
        for ruim in ["", "a", "x; rm -rf /", "UPPER", "noble\nfoo", "../x", "a b"] {
            assert!(liquorix_install_script(ruim, "D", XANMOD_KEYRING_DIR, LIQUORIX_LIST_PATH).is_err(), "{ruim:?}");
        }
    }

    // ---- sem curl nem wget (instalação nova do Debian 13)

    /// PATH com só o essencial (sem curl nem wget) + os stubs.
    fn path_without_downloaders(dir: &Path) -> String {
        let tools = dir.join("coreutils");
        fs::create_dir_all(&tools).unwrap();
        for name in ["bash", "awk", "grep", "mktemp", "install", "cp", "rm", "chmod", "timeout", "cat", "sleep", "env", "sed", "head", "tr", "cut", "sh", "dirname"] {
            if let Ok(out) = Command::new("which").arg(name).output() {
                let found = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if !found.is_empty() {
                    let _ = std::os::unix::fs::symlink(found, tools.join(name));
                }
            }
        }
        format!("{}:{}", dir.join("bin").display(), tools.display())
    }

    const APT_GET_INSTALLS_CURL: &str = r#"#!/bin/bash
echo "apt-get $*" >> "$CALLS"
case "$1" in
  update) echo "Hit:1 http://deb.debian.org trixie InRelease" ;;
  install)
    case "$*" in
      *curl*) [ "$STUB_CURL_INSTALL_FAIL" = 1 ] && { echo "E: sem rede"; exit 100; }; cp "$(dirname "$0")/curl.real" "$(dirname "$0")/curl"; echo "Setting up curl" ;;
      *) echo "Setting up $3" ;;
    esac ;;
esac
"#;

    fn setup_without_curl(l: &Lqx) {
        let bin = l.dir.join("bin");
        fs::rename(bin.join("curl"), bin.join("curl.real")).unwrap();
        write_stub(&l.dir, "apt-get", APT_GET_INSTALLS_CURL);
    }

    #[test]
    fn liquorix_sem_curl_instala_o_curl_antes_de_baixar_a_chave() {
        let l = Lqx::new();
        setup_without_curl(&l);
        let (code, out) = l.run_with(path_without_downloaders(&l.dir), &[]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("installing curl"), "{out}");
        let calls = l.calls();
        let install_curl = calls.iter().position(|c| c == "apt-get install -y curl ca-certificates").expect("instalou o curl");
        let download = calls.iter().position(|c| c.starts_with("curl ")).expect("baixou a chave");
        assert!(install_curl < download);
    }

    #[test]
    fn liquorix_se_o_curl_nao_instalar_nada_muda() {
        let l = Lqx::new();
        setup_without_curl(&l);
        let (code, out) = l.run_with(path_without_downloaders(&l.dir), &[("STUB_CURL_INSTALL_FAIL", "1")]);
        assert_eq!(code, 1);
        assert!(out.contains("Could not install curl"));
        assert!(!l.list.exists());
    }

    #[test]
    fn xanmod_sem_curl_tambem_instala_o_curl() {
        let x = Xan::new();
        let bin = x.dir.join("bin");
        fs::rename(bin.join("curl"), bin.join("curl.real")).unwrap();
        write_stub(&x.dir, "apt-get", APT_GET_INSTALLS_CURL);
        let script = xanmod_install_script("trixie", "Debian", x.keyring_dir.to_str().unwrap(), x.list.to_str().unwrap()).unwrap();
        let out = Command::new("bash")
            .arg("-c").arg(script)
            .env("PATH", path_without_downloaders(&x.dir))
            .env("CALLS", x.dir.join("calls.txt"))
            .env_remove("LC_ALL")
            .output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(out.status.code(), Some(0), "{text}");
        assert!(x.calls().iter().any(|c| c == "apt-get install -y curl ca-certificates"));
    }

    #[test]
    fn todos_os_scripts_continuam_com_sintaxe_valida_com_liquorix() {
        bash_ok(&liquorix_install_script("trixie", "Debian 13", XANMOD_KEYRING_DIR, LIQUORIX_LIST_PATH).unwrap());
    }

    // ---- Debian backports

    const APT_BP: &str = r#"#!/bin/bash
echo "apt-get $*" >> "$CALLS"
case "$1" in
  update) [ "$STUB_UPDATE_FAIL" = 1 ] && { echo "E: falha de rede"; exit 100; }; echo "Get:1 backports InRelease" ;;
  -s) [ "$STUB_SIM_FAIL" = 1 ] && { echo "E: Unable to locate package"; exit 100; }
      if [ "$STUB_NOTHING_NEWER" = 1 ]; then echo "0 upgraded, 0 newly installed"; else echo "Inst linux-image-6.17.8+deb13-amd64 (6.17.8-1~bpo13+1 Debian Backports:trixie-backports [amd64])"; fi ;;
  install) [ "$STUB_INSTALL_FAIL" = 1 ] && { echo "E: dpkg falhou"; exit 100; }; echo "Setting up linux-image" ;;
esac
"#;

    struct Bp {
        dir: PathBuf,
        apt: PathBuf,
        keyring: PathBuf,
    }

    impl Bp {
        fn new() -> Self {
            let dir = scratch("bp");
            write_stub(&dir, "apt-get", APT_BP);
            fs::write(dir.join("calls.txt"), "").unwrap();
            let apt = dir.join("etc-apt");
            fs::create_dir_all(apt.join("sources.list.d")).unwrap();
            fs::write(apt.join("sources.list"), "# nada\n").unwrap();
            let keyring = dir.join("debian-archive-keyring.gpg");
            fs::write(&keyring, "KEY").unwrap();
            Self { dir, apt, keyring }
        }

        fn run(&self, env: &[(&str, &str)]) -> (i32, String) {
            let script = debian_backports_script("trixie", self.apt.to_str().unwrap(), self.keyring.to_str().unwrap()).unwrap();
            let mut cmd = Command::new("bash");
            cmd.arg("-c").arg(script).env("PATH", format!("{}:{}", self.dir.join("bin").display(), std::env::var("PATH").unwrap())).env("CALLS", self.dir.join("calls.txt"));
            for (k, v) in env {
                cmd.env(k, v);
            }
            let out = cmd.output().unwrap();
            (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
        }

        fn calls(&self) -> Vec<String> {
            fs::read_to_string(self.dir.join("calls.txt")).unwrap().lines().map(str::to_owned).collect()
        }

        fn list(&self) -> PathBuf {
            self.apt.join("sources.list.d/trixie-backports.sources")
        }
    }

    #[test]
    fn backports_habilita_o_repositorio_oficial_e_instala_do_backports() {
        let b = Bp::new();
        let (code, out) = b.run(&[]);
        assert_eq!(code, 0, "{out}");
        assert_eq!(
            fs::read_to_string(b.list()).unwrap(),
            format!("Types: deb\nURIs: http://deb.debian.org/debian\nSuites: trixie-backports\nComponents: main\nSigned-By: {}\n", b.keyring.display()),
            "só o repositório oficial, assinado com a chave do próprio Debian"
        );
        let calls = b.calls();
        assert_eq!(calls[0], "apt-get update");
        assert!(calls[1].starts_with("apt-get -s -t trixie-backports install linux-image-amd64 linux-headers-amd64"));
        assert_eq!(calls[2], "apt-get install -y -t trixie-backports linux-image-amd64 linux-headers-amd64");
        assert!(out.contains("✓ Newer Debian kernel installed"));
    }

    #[test]
    fn backports_ja_configurado_nao_e_tocado_nem_apagado_em_falha() {
        let b = Bp::new();
        let existente = "deb http://deb.debian.org/debian trixie-backports main\n";
        fs::write(b.apt.join("sources.list.d/meu.list"), existente).unwrap();
        let (code, out) = b.run(&[("STUB_INSTALL_FAIL", "1")]);
        assert_eq!(code, 1);
        assert!(out.contains("already enabled"), "{out}");
        assert!(!b.list().exists(), "não pode criar um segundo arquivo");
        assert_eq!(fs::read_to_string(b.apt.join("sources.list.d/meu.list")).unwrap(), existente, "o do usuário fica como estava");
    }

    #[test]
    fn backports_comentado_nao_conta_como_configurado() {
        let b = Bp::new();
        fs::write(b.apt.join("sources.list"), "# deb http://deb.debian.org/debian trixie-backports main\n").unwrap();
        let (code, _) = b.run(&[]);
        assert_eq!(code, 0);
        assert!(b.list().exists());
    }

    #[test]
    fn backports_toda_falha_desfaz_o_que_criou() {
        for (nome, env) in [("update", ("STUB_UPDATE_FAIL", "1")), ("simulacao", ("STUB_SIM_FAIL", "1")), ("nada-mais-novo", ("STUB_NOTHING_NEWER", "1")), ("instalacao", ("STUB_INSTALL_FAIL", "1"))] {
            let b = Bp::new();
            let (code, out) = b.run(&[env]);
            assert_eq!(code, 1, "{nome}: {out}");
            assert!(!b.list().exists(), "{nome} deixou o repositório criado");
            if nome != "instalacao" {
                assert!(!b.calls().iter().any(|c| c.starts_with("apt-get install")), "{nome}: não pode instalar");
            }
        }
    }

    #[test]
    fn backports_sem_chaveiro_do_debian_nao_altera_nada() {
        let b = Bp::new();
        fs::remove_file(&b.keyring).unwrap();
        let (code, out) = b.run(&[]);
        assert_eq!(code, 1);
        assert!(out.contains("debian-archive-keyring"));
        assert!(!b.list().exists() && b.calls().is_empty());
    }

    #[test]
    fn backports_script_valido_e_codinome_malicioso_recusado() {
        bash_ok(&debian_backports_script("trixie", "/etc/apt", DEBIAN_KEYRING).unwrap());
        for ruim in ["", "x; rm -rf /", "UPPER", "a b", "../x"] {
            assert!(debian_backports_script(ruim, "/etc/apt", DEBIAN_KEYRING).is_err(), "{ruim:?}");
        }
        let script = debian_backports_script("trixie", "/etc/apt", DEBIAN_KEYRING).unwrap();
        for proibido in ["purge", "autoremove", "apt-key", "--dearmor", "curl", "wget"] {
            assert!(!script.contains(proibido), "{proibido}: o backports usa a chave que já existe no Debian");
        }
    }
}
