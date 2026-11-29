//! PsyCachy: build de comunidade do kernel CachyOS para Ubuntu e derivadas (projeto
//! `psygreg/linux-psycachy`). NÃO é feito pelo CachyOS, não é um repositório APT e não tem
//! assinatura: são arquivos `.deb` nas Releases do GitHub, cada um com o SHA-256 publicado pelo
//! próprio GitHub. O app consulta a release, mostra tudo na confirmação (versão, data, idade) e o
//! script confere cada hash antes de instalar.
//!
//! Tudo aqui é puro e testável; a rede e o root ficam em `system.rs`.

use crate::i18n::{tr, trf};
use crate::logic::shell_quote;
use regex::Regex;
use std::sync::OnceLock;

pub const API_URL: &str = "https://api.github.com/repos/psygreg/linux-psycachy/releases/latest";
const DOWNLOAD_PREFIX: &str = "https://github.com/psygreg/linux-psycachy/releases/download/";

/// A partir de quantos dias a release é considerada velha (o aviso aparece na confirmação).
pub const STALE_AFTER_DAYS: i64 = 90;

/// Espaço mínimo livre: o pacote de imagem expande para ~700 MB, mais o initramfs e os downloads.
const ROOT_MIN_KB: u64 = 2 * 1024 * 1024;
const BOOT_MIN_KB: u64 = 300 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// 64 caracteres hexadecimais minúsculos.
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub tag: String,
    /// Nome da release (`Ubuntu-6.17.13`).
    pub release_name: String,
    /// `AAAA-MM-DD`.
    pub date: String,
    pub age_days: Option<i64>,
    /// Imagem e headers, nessa ordem. O `linux-libc-dev` da release NÃO entra: ele substituiria um
    /// pacote do sistema (`linux-libc-dev`) sem ser necessário para o kernel funcionar.
    pub assets: Vec<Asset>,
}

fn re_tag() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9][0-9A-Za-z._-]{0,30}$").expect("regex"))
}

fn re_image() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^linux-image-psycachy_([0-9][0-9A-Za-z.+~-]*)_amd64\.deb$").expect("regex"))
}

fn re_headers() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^linux-headers-psycachy_([0-9][0-9A-Za-z.+~-]*)_amd64\.deb$").expect("regex"))
}

fn re_sha256() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9a-f]{64}$").expect("regex"))
}

// ------------------------------------------------------------ datas

/// Dias desde 1970-01-01 para uma data civil (algoritmo de Howard Hinnant).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `2026-03-12T19:10:57Z` (ou só `2026-03-12`) → dias desde 1970.
pub fn days_from_iso(text: &str) -> Option<i64> {
    let date = text.get(..10)?;
    // Depois da data só pode vir nada ou a hora (`T19:10:57Z`): o resto é lixo.
    if !matches!(text.get(10..), Some("") | None) && !text[10..].starts_with('T') {
        return None;
    }
    let mut parts = date.split('-');
    let (y, m, d) = (parts.next()?.parse::<i64>().ok()?, parts.next()?.parse::<i64>().ok()?, parts.next()?.parse::<i64>().ok()?);
    ((1..=12).contains(&m) && (1..=31).contains(&d) && parts.next().is_none()).then(|| days_from_civil(y, m, d))
}

// ------------------------------------------------------------ release

/// Interpreta a resposta de `GET /repos/psygreg/linux-psycachy/releases/latest`.
///
/// Rejeita (com mensagem) tudo o que não é exatamente o esperado: pré-lançamento, nome de arquivo
/// fora do padrão, endereço que não seja o do próprio repositório, ou hash ausente. O que vai para o
/// script de root passa por aqui.
pub fn parse_release(json: &str, today_days: Option<i64>) -> Result<Plan, String> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| trf("The release information is not valid (%s).", &[&e]))?;
    if let Some(message) = value.get("message").and_then(|m| m.as_str()) {
        // Resposta de erro da API (limite de consultas, repositório sumiu...).
        return Err(trf("GitHub answered: %s", &[&message]));
    }
    let text = |key: &str| value.get(key).and_then(|v| v.as_str()).unwrap_or("").to_owned();
    if value.get("draft").and_then(|v| v.as_bool()).unwrap_or(false) || value.get("prerelease").and_then(|v| v.as_bool()).unwrap_or(false) {
        return Err(tr("The latest release is marked as a draft or pre-release; refusing to use it."));
    }
    let tag = text("tag_name");
    if !re_tag().is_match(&tag) {
        return Err(tr("The release has an unexpected version tag; refusing to use it."));
    }
    let published = text("published_at");
    let date = published.get(..10).unwrap_or("").to_owned();
    let published_days = days_from_iso(&published);

    let assets = value.get("assets").and_then(|a| a.as_array()).ok_or_else(|| tr("The release has no files."))?;
    let find = |re: &Regex| -> Result<Asset, String> {
        let matching: Vec<Asset> = assets
            .iter()
            .filter_map(|a| {
                let name = a.get("name")?.as_str()?;
                re.is_match(name).then(|| {
                    let digest = a.get("digest").and_then(|d| d.as_str()).unwrap_or("");
                    Asset {
                        name: name.to_owned(),
                        url: a.get("browser_download_url").and_then(|u| u.as_str()).unwrap_or("").to_owned(),
                        size: a.get("size").and_then(|s| s.as_u64()).unwrap_or(0),
                        sha256: digest.strip_prefix("sha256:").unwrap_or("").to_owned(),
                    }
                })
            })
            .collect();
        match matching.as_slice() {
            [one] => Ok(one.clone()),
            [] => Err(tr("The release does not have the expected kernel packages (image and headers).")),
            _ => Err(tr("The release has more than one file for the same package; refusing to guess.")),
        }
    };
    let image = find(re_image())?;
    let headers = find(re_headers())?;

    for asset in [&image, &headers] {
        if asset.url != format!("{DOWNLOAD_PREFIX}{tag}/{}", asset.name) {
            return Err(tr("A file points outside the project's releases; refusing to use it."));
        }
        if !re_sha256().is_match(&asset.sha256) {
            return Err(trf("GitHub did not publish a SHA-256 for %s, so it cannot be verified.", &[&asset.name]));
        }
        if asset.size == 0 {
            return Err(trf("%s has no size information.", &[&asset.name]));
        }
    }
    // Imagem e headers têm de ser da MESMA versão (`6.17.13-3`).
    let version_of = |re: &Regex, name: &str| re.captures(name).map(|c| c[1].to_owned());
    if version_of(re_image(), &image.name) != version_of(re_headers(), &headers.name) {
        return Err(tr("The image and headers packages are from different versions; refusing to use them."));
    }

    Ok(Plan {
        release_name: text("name"),
        age_days: match (today_days, published_days) {
            (Some(today), Some(then)) if today >= then => Some(today - then),
            _ => None,
        },
        tag,
        date,
        assets: vec![image, headers],
    })
}

pub fn today_days() -> Option<i64> {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().map(|d| (d.as_secs() / 86_400) as i64)
}

fn megabytes(bytes: u64) -> u64 {
    bytes.div_ceil(1024 * 1024)
}

/// Texto da confirmação: diz o que é, de quem é, que versão e quão velha, e o que vai acontecer.
pub fn describe(plan: &Plan) -> String {
    let age = match plan.age_days {
        Some(days) => trf("%d days ago", &[&days]),
        None => tr("age unknown"),
    };
    let files = plan.assets.iter().map(|a| format!("{} ({} MB)", a.name, megabytes(a.size))).collect::<Vec<_>>().join(", ");
    let mut text = trf(
        "PsyCachy is a community build of the CachyOS kernel for Ubuntu, made by one maintainer (psygreg). It is NOT made or signed by CachyOS, and it is not an APT repository, so there are no automatic updates.\n\nLatest release: %s (%s), published on %s (%s).\nFiles: %s.\n\nThe app checks each file's SHA-256 against the value GitHub publishes for the release, then installs the kernel and its headers with apt (linux-libc-dev is not installed). If any step fails, nothing is installed. The current kernel is not removed. Check that the release matches your Ubuntu version.",
        &[&plan.tag, &plan.release_name, &plan.date, &age, &files],
    );
    if plan.age_days.map(|d| d > STALE_AFTER_DAYS).unwrap_or(false) {
        text.push_str("\n\n");
        text.push_str(&tr("Warning: this release is old, so it may be missing recent kernel security fixes."));
    }
    text
}

// ------------------------------------------------------------ script de root

const SCRIPT: &str = r#"
exec 2>&1
fail() { echo "✗ $1"; exit 1; }

M_TMP=@M_TMP@
M_PREPARE=@M_PREPARE@
M_SPACE=@M_SPACE@
M_NEED_CURL=@M_NEED_CURL@
M_CURL_FAIL=@M_CURL_FAIL@
M_DOWNLOADING=@M_DOWNLOADING@
M_DL_FAIL=@M_DL_FAIL@
M_CHECKING=@M_CHECKING@
M_HASH_BAD=@M_HASH_BAD@
M_HASH_OK=@M_HASH_OK@
M_INSTALLING=@M_INSTALLING@
M_INSTALL_FAIL=@M_INSTALL_FAIL@
M_DONE=@M_DONE@

# As mensagens já existem aqui: se o mktemp falhar, o erro tem texto (antes saía vazio).
TMPROOT=$(mktemp -d) || fail "$M_TMP"
trap 'rm -rf "$TMPROOT"' EXIT
chmod 755 "$TMPROOT"

echo "$M_PREPARE"

# Espaço livre ANTES de baixar: /boot pequeno é a causa mais comum de instalação de kernel que falha no meio.
check_space() {   # check_space CAMINHO KB_MÍNIMOS
  avail=$(df -Pk "$1" 2>/dev/null | awk 'NR==2 {print $4}')
  [ -n "$avail" ] || return 0
  if [ "$avail" -lt "$2" ]; then
    fail "$(printf "$M_SPACE" "$1" "$(( $2 / 1024 ))" "$(( avail / 1024 ))")"
  fi
}
check_space "$TMPROOT" @ROOT_MIN_KB@
[ -d /boot ] && check_space /boot @BOOT_MIN_KB@

if ! command -v curl >/dev/null 2>&1 && ! command -v wget >/dev/null 2>&1; then
  echo "$M_NEED_CURL"
  DEBIAN_FRONTEND=noninteractive apt-get install -y curl ca-certificates || fail "$M_CURL_FAIL"
fi

download() {   # download URL DESTINO
  if command -v curl >/dev/null 2>&1; then
    curl -4 -fsSL --connect-timeout 20 --max-time 1200 --retry 3 -o "$2" "$1"
  else
    wget -4 -q -T 60 --tries=3 -O "$2" "$1"
  fi
}

@DOWNLOADS@
echo "$M_CHECKING"
cd "$TMPROOT"
cat > SHA256SUMS <<'SUMS'
@SUMS@
SUMS
sha256sum -c SHA256SUMS >/dev/null 2>&1 || fail "$(printf "$M_HASH_BAD" "$(sha256sum -c SHA256SUMS 2>&1 | grep -v ': OK' | head -n1)")"
echo "$M_HASH_OK"

echo "$M_INSTALLING"
DEBIAN_FRONTEND=noninteractive apt-get install -y @DEBS@
rc=$?
[ "$rc" -eq 0 ] || fail "$(printf "$M_INSTALL_FAIL" "$rc")"
echo "$M_DONE"
"#;

/// Script (bash, como root) que baixa, confere e instala a release. Os nomes, endereços e hashes
/// vêm de `parse_release`, que só aceita os formatos esperados; mesmo assim entram com aspas.
pub fn install_script(plan: &Plan) -> String {
    let downloads: String = plan
        .assets
        .iter()
        .map(|a| {
            format!(
                "printf \"$M_DOWNLOADING\\n\" {name}\ndownload {url} \"$TMPROOT\"/{name} || fail \"$(printf \"$M_DL_FAIL\" {name} \"$?\")\"\n",
                name = shell_quote(&a.name),
                url = shell_quote(&a.url)
            )
        })
        .collect();
    let sums: String = plan.assets.iter().map(|a| format!("{}  {}\n", a.sha256, a.name)).collect::<String>().trim_end().to_owned();
    let debs: String = plan.assets.iter().map(|a| format!("\"$TMPROOT\"/{}", shell_quote(&a.name))).collect::<Vec<_>>().join(" ");

    let mut script = SCRIPT
        .replace("@DOWNLOADS@", &downloads)
        .replace("@SUMS@", &sums)
        .replace("@DEBS@", &debs)
        .replace("@ROOT_MIN_KB@", &ROOT_MIN_KB.to_string())
        .replace("@BOOT_MIN_KB@", &BOOT_MIN_KB.to_string());
    let messages: Vec<(&str, String)> = vec![
        ("@M_TMP@", tr("Could not create a temporary file.")),
        ("@M_PREPARE@", tr("Preparing the CachyOS (community build) installation...")),
        ("@M_SPACE@", tr("Not enough free space on %s: it needs at least %s MB free and has %s MB. Nothing was changed.")),
        ("@M_NEED_CURL@", tr("Neither curl nor wget is installed; installing curl...")),
        ("@M_CURL_FAIL@", tr("Could not install curl, which is needed to download the kernel. Nothing was changed.")),
        ("@M_DOWNLOADING@", tr("Downloading %s...")),
        ("@M_DL_FAIL@", tr("Could not download %s (code %s). Nothing was changed.")),
        ("@M_CHECKING@", tr("Checking the SHA-256 of the downloaded files...")),
        ("@M_HASH_BAD@", tr("A downloaded file does not match the checksum published by GitHub (%s). Nothing was installed.")),
        ("@M_HASH_OK@", tr("✓ Checksums match")),
        ("@M_INSTALLING@", tr("Installing the kernel and its headers...")),
        ("@M_INSTALL_FAIL@", tr("Installing the kernel failed (apt-get, code %s). See the messages above.")),
        ("@M_DONE@", tr("✓ CachyOS kernel (community build) installed. Reboot and choose the kernel in GRUB. The current kernel was not removed.")),
    ];
    for (marker, value) in messages {
        script = script.replace(marker, &shell_quote(&value));
    }
    script
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Resposta REAL da API do GitHub (12/03/2026), guardada como dado de teste.
    const REAL: &str = include_str!("fixtures/psycachy_latest.json");

    fn today() -> Option<i64> {
        days_from_iso("2026-11-18")
    }

    #[test]
    fn data_civil_para_dias() {
        assert_eq!(days_from_iso("1970-01-01"), Some(0));
        assert_eq!(days_from_iso("1970-01-02T00:00:00Z"), Some(1));
        assert_eq!(days_from_iso("2000-03-01"), Some(11_017));
        assert_eq!(days_from_iso("2026-11-18").unwrap() - days_from_iso("2026-03-12").unwrap(), 251);
        for ruim in ["", "2026", "2026-13-01", "2026-00-10", "xxxx-xx-xx", "2026-03-12-1"] {
            assert_eq!(days_from_iso(ruim), None, "{ruim:?}");
        }
    }

    #[test]
    fn release_real_e_aceita_e_so_imagem_e_headers_entram() {
        let plan = parse_release(REAL, today()).expect("release real");
        assert_eq!(plan.tag, "6.17.13");
        assert_eq!(plan.release_name, "Ubuntu-6.17.13");
        assert_eq!(plan.date, "2026-03-12");
        assert_eq!(plan.age_days, Some(251));
        let names: Vec<&str> = plan.assets.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["linux-image-psycachy_6.17.13-3_amd64.deb", "linux-headers-psycachy_6.17.13-3_amd64.deb"]);
        assert!(!names.iter().any(|n| n.contains("libc-dev")), "o linux-libc-dev não deve ser instalado");
        assert_eq!(plan.assets[0].sha256, "a8cb3fcc0b654ef62ec1fb89e7e0c34bd13d4ceff755ebb6b983a2a948dcdd43");
    }

    fn mutate(edit: impl FnOnce(&mut serde_json::Value)) -> String {
        let mut v: serde_json::Value = serde_json::from_str(REAL).unwrap();
        edit(&mut v);
        v.to_string()
    }

    #[test]
    fn pre_lancamento_e_rascunho_sao_recusados() {
        assert!(parse_release(&mutate(|v| v["prerelease"] = true.into()), today()).unwrap_err().contains("pre-release"));
        assert!(parse_release(&mutate(|v| v["draft"] = true.into()), today()).is_err());
    }

    #[test]
    fn endereco_fora_do_projeto_e_recusado() {
        let json = mutate(|v| {
            v["assets"][1]["browser_download_url"] = "https://exemplo.invalido/linux-headers-psycachy_6.17.13-3_amd64.deb".into();
        });
        assert!(parse_release(&json, today()).unwrap_err().contains("outside"));
        // mesmo host, mas outro repositório
        let json = mutate(|v| {
            v["assets"][1]["browser_download_url"] = "https://github.com/outro/repo/releases/download/6.17.13/linux-headers-psycachy_6.17.13-3_amd64.deb".into();
        });
        assert!(parse_release(&json, today()).is_err());
    }

    #[test]
    fn sem_hash_ou_hash_estranho_nao_pode_ser_verificado() {
        for digest in [serde_json::Value::Null, "md5:abc".into(), "sha256:XYZ".into(), "sha256:".into(), format!("sha256:{}", "A".repeat(64)).into()] {
            let json = mutate(|v| v["assets"][2]["digest"] = digest.clone());
            assert!(parse_release(&json, today()).is_err(), "{digest:?}");
        }
    }

    #[test]
    fn versoes_diferentes_entre_imagem_e_headers_sao_recusadas() {
        let json = mutate(|v| {
            v["assets"][1]["name"] = "linux-headers-psycachy_6.16.0-1_amd64.deb".into();
            v["assets"][1]["browser_download_url"] = "https://github.com/psygreg/linux-psycachy/releases/download/6.17.13/linux-headers-psycachy_6.16.0-1_amd64.deb".into();
        });
        assert!(parse_release(&json, today()).unwrap_err().contains("different versions"));
    }

    #[test]
    fn pacote_ausente_ou_duplicado_e_recusado() {
        let sem_imagem = mutate(|v| {
            let assets = v["assets"].as_array_mut().unwrap();
            assets.retain(|a| !a["name"].as_str().unwrap().contains("image"));
        });
        assert!(parse_release(&sem_imagem, today()).unwrap_err().contains("expected kernel packages"));
        let duplicado = mutate(|v| {
            let copia = v["assets"][2].clone();
            v["assets"].as_array_mut().unwrap().push(copia);
        });
        assert!(parse_release(&duplicado, today()).unwrap_err().contains("more than one"));
    }

    #[test]
    fn tag_estranha_e_resposta_de_erro_da_api() {
        assert!(parse_release(&mutate(|v| v["tag_name"] = "../x; rm -rf /".into()), today()).is_err());
        let limite = r#"{"message":"API rate limit exceeded for 1.2.3.4.","documentation_url":"x"}"#;
        assert!(parse_release(limite, today()).unwrap_err().contains("rate limit"));
        assert!(parse_release("isto não é json", today()).is_err());
        assert!(parse_release("{}", today()).is_err());
    }

    #[test]
    fn confirmacao_diz_de_quem_e_idade_e_avisa_quando_velha() {
        let velha = describe(&parse_release(REAL, today()).unwrap());
        for trecho in ["NOT made or signed by CachyOS", "psygreg", "6.17.13", "2026-03-12", "251 days ago", "SHA-256", "linux-libc-dev is not installed", "old"] {
            assert!(velha.contains(trecho), "faltou {trecho:?}:\n{velha}");
        }
        let recente = describe(&parse_release(REAL, days_from_iso("2026-03-20")).unwrap());
        assert!(recente.contains("8 days ago") && !recente.contains("Warning: this release is old"));
    }

    #[test]
    fn idade_desconhecida_nao_e_inventada() {
        let plan = parse_release(REAL, None).unwrap();
        assert_eq!(plan.age_days, None);
        assert!(describe(&plan).contains("age unknown"));
    }

    // ---- script de root: roda o bash de verdade com comandos falsos

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("monolito-psy-{tag}-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("bin")).unwrap();
        dir
    }

    fn stub(dir: &Path, name: &str, body: &str) {
        let path = dir.join("bin").join(name);
        fs::write(&path, body).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn sha256_of(text: &str) -> String {
        let out = Command::new("sh").arg("-c").arg(format!("printf %s {} | sha256sum | cut -c1-64", shell_quote(text))).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// Plano com conteúdo falso conhecido: o `curl` falso serve o texto "CONTEUDO-<nome>".
    fn fake_plan() -> Plan {
        let mk = |kind: &str| {
            let name = format!("linux-{kind}-psycachy_9.9.9-1_amd64.deb");
            Asset { url: format!("{DOWNLOAD_PREFIX}9.9.9/{name}"), size: 10, sha256: sha256_of(&format!("CONTEUDO-{name}")), name }
        };
        Plan { tag: "9.9.9".into(), release_name: "Ubuntu-9.9.9".into(), date: "2026-01-01".into(), age_days: Some(10), assets: vec![mk("image"), mk("headers")] }
    }

    const CURL: &str = r#"#!/bin/bash
echo "curl $*" >> "$CALLS"
[ "$STUB_CURL_FAIL" = 1 ] && exit 22
while [ $# -gt 0 ]; do case "$1" in -o) out="$2"; shift ;; http*) url="$1" ;; esac; shift; done
name=$(basename "$url")
if [ "$STUB_CORRUPT" = 1 ] && [[ "$name" == *headers* ]]; then printf 'ADULTERADO' > "$out"; else printf 'CONTEUDO-%s' "$name" > "$out"; fi
"#;
    const APT: &str = r#"#!/bin/bash
echo "apt-get $*" >> "$CALLS"
[ "$STUB_INSTALL_FAIL" = 1 ] && exit 100
exit 0
"#;
    const DF: &str = r#"#!/bin/bash
# df -Pk CAMINHO -> linha de cabeçalho + linha com o disponível
printf 'Filesystem 1024-blocks Used Available Capacity Mounted\nx 100 0 %s 0%% /\n' "${STUB_AVAIL_KB:-9999999}"
"#;

    fn run(plan: &Plan, env: &[(&str, &str)]) -> (i32, String, Vec<String>, PathBuf) {
        let dir = scratch("run");
        stub(&dir, "curl", CURL);
        stub(&dir, "apt-get", APT);
        stub(&dir, "df", DF);
        fs::write(dir.join("calls.txt"), "").unwrap();
        let mut cmd = Command::new("bash");
        cmd.arg("-c").arg(install_script(plan)).env("PATH", format!("{}:{}", dir.join("bin").display(), std::env::var("PATH").unwrap())).env("CALLS", dir.join("calls.txt"));
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        let calls = fs::read_to_string(dir.join("calls.txt")).unwrap().lines().map(str::to_owned).collect();
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), calls, dir)
    }

    #[test]
    fn script_tem_sintaxe_valida_para_a_release_real() {
        let script = install_script(&parse_release(REAL, today()).unwrap());
        let ok = Command::new("bash").arg("-n").arg("-c").arg(&script).output().unwrap();
        assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));
        assert!(script.contains("a8cb3fcc0b654ef62ec1fb89e7e0c34bd13d4ceff755ebb6b983a2a948dcdd43  linux-image-psycachy_6.17.13-3_amd64.deb"));
        assert!(!script.contains("libc-dev"));
    }

    #[test]
    fn script_baixa_confere_e_instala_so_imagem_e_headers() {
        let (code, out, calls, _) = run(&fake_plan(), &[]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("✓ Checksums match") && out.contains("installed. Reboot"));
        assert_eq!(calls.iter().filter(|c| c.starts_with("curl")).count(), 2);
        let apt: Vec<&String> = calls.iter().filter(|c| c.starts_with("apt-get")).collect();
        assert_eq!(apt.len(), 1);
        assert!(apt[0].starts_with("apt-get install -y ") && apt[0].contains("linux-image-psycachy_9.9.9-1_amd64.deb") && apt[0].contains("linux-headers-psycachy_9.9.9-1_amd64.deb"));
    }

    #[test]
    fn arquivo_adulterado_aborta_antes_do_apt() {
        let (code, out, calls, _) = run(&fake_plan(), &[("STUB_CORRUPT", "1")]);
        assert_eq!(code, 1);
        assert!(out.contains("does not match the checksum"), "{out}");
        assert!(!calls.iter().any(|c| c.starts_with("apt-get")), "o apt NÃO pode rodar com hash errado");
    }

    #[test]
    fn falha_de_download_aborta_sem_instalar() {
        let (code, out, calls, _) = run(&fake_plan(), &[("STUB_CURL_FAIL", "1")]);
        assert_eq!(code, 1);
        assert!(out.contains("Could not download"));
        assert!(!calls.iter().any(|c| c.starts_with("apt-get")));
    }

    #[test]
    fn pouco_espaco_aborta_antes_de_baixar() {
        let (code, out, calls, _) = run(&fake_plan(), &[("STUB_AVAIL_KB", "1000")]);
        assert_eq!(code, 1);
        assert!(out.contains("Not enough free space"), "{out}");
        assert!(calls.is_empty(), "nem o download pode começar: {calls:?}");
    }

    #[test]
    fn falha_do_apt_mostra_o_codigo_real() {
        let (code, out, _, _) = run(&fake_plan(), &[("STUB_INSTALL_FAIL", "1")]);
        assert_eq!(code, 1);
        assert!(out.contains("failed (apt-get, code 100)"), "{out}");
        assert!(!out.contains("installed. Reboot"));
    }

    #[test]
    fn falha_do_mktemp_mostra_a_mensagem_e_nao_baixa_nada() {
        let dir = scratch("mktemp");
        stub(&dir, "curl", CURL);
        stub(&dir, "apt-get", APT);
        stub(&dir, "df", DF);
        stub(&dir, "mktemp", "#!/bin/bash\nexit 1\n");
        fs::write(dir.join("calls.txt"), "").unwrap();
        let out = Command::new("bash")
            .arg("-c")
            .arg(install_script(&fake_plan()))
            .env("PATH", format!("{}:{}", dir.join("bin").display(), std::env::var("PATH").unwrap()))
            .env("CALLS", dir.join("calls.txt"))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(out.status.code(), Some(1));
        assert!(text.contains("Could not create a temporary file."), "a mensagem saía vazia: {text:?}");
        assert!(fs::read_to_string(dir.join("calls.txt")).unwrap().is_empty());
    }

    #[test]
    fn resposta_corrompida_nunca_causa_panico() {
        // Corta e adultera a resposta REAL de muitas formas: só pode dar Ok ou Err, nunca pânico.
        let mut seed: u64 = 7;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };
        let bytes = REAL.as_bytes();
        for _ in 0..1500 {
            let mut copy = bytes.to_vec();
            match next() % 3 {
                0 => copy.truncate(next() % bytes.len()),
                1 => {
                    let at = next() % copy.len();
                    copy[at] = b"{}[]\",:\\x\xC3"[next() % 10];
                }
                _ => {
                    let at = next() % copy.len();
                    copy.drain(at..(at + next() % 40).min(copy.len()));
                }
            }
            let text = String::from_utf8_lossy(&copy).into_owned();
            let _ = parse_release(&text, today());
        }
    }

    #[test]
    fn script_nao_remove_nem_mexe_em_repositorios() {
        let script = install_script(&fake_plan());
        for proibido in ["purge", "autoremove", "remove ", "sources.list", "apt-key", "add-apt-repository", "| bash", "| sh", "dpkg -i"] {
            assert!(!script.contains(proibido), "{proibido}");
        }
    }
}
