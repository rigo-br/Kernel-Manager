//! Lógica pura do Frank Core: sem GTK, sem subprocessos, sem root.
//!
//! Tudo aqui é determinístico e testável com `cargo test`. As regras de
//! segurança (quando um kernel pode ser removido, como reconhecer o kernel em
//! execução, o que conta como pacote de kernel) vivem neste arquivo e só
//! neste arquivo — a interface e o código que roda comandos só chamam estas
//! funções, para que não existam duas cópias da regra.
//!
//! É o porte do gerenciador de kernels da base original do ecossistema.

use crate::distro::Backend;
use crate::i18n::{tr, trf};
use regex::Regex;
use std::collections::{BTreeSet, HashSet};
use std::sync::OnceLock;

/// Quantos kernels precisam sobrar depois de uma remoção: um é o novo, o outro
/// é a única forma de voltar se o novo não inicializar (driver de vídeo novo,
/// initramfs que não monta o root encriptado...). Um só kernel não é fallback.
pub const MIN_KERNELS_AFTER_REMOVAL: usize = 2;

/// Códigos que significam "a sessão privilegiada não existe mais" (senha
/// cancelada, pkexec ausente), e não "o comando falhou".
pub const AUTH_DEAD_STATUSES: [i32; 2] = [126, 127];

/// Palavras que, como TOKEN INTEIRO no nome do pacote, indicam que ele não é
/// um kernel instalável. Por token, nunca por substring: `kernel-rt` e
/// `linux-lts` são kernels válidos, e `linux-rapid` não cai por conter `api`.
pub const BLOCKED_WORDS: [&str; 13] = [
    "rescue", "debug", "devel", "modules", "headers", "tools", "doc", "docs", "firmware", "dbg",
    "dbgsym", "perf", "api",
];

/// Pacotes de kernel que as consultas do dnf pedem. UMA lista para a consulta
/// principal e para a de reserva: com listas diferentes, `kernel-longterm` e
/// `kernel-vanilla*` sumiam da aba toda vez que o cache do dnf estava vazio.
pub const FEDORA_KERNEL_NAMES: [&str; 5] =
    ["kernel", "kernel-core", "kernel-cachyos", "kernel-longterm", "kernel-vanilla*"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KernelEntry {
    /// Versão como o gerenciador informa (o formato varia por distro).
    pub version: String,
    /// Rótulo em inglês (msgid): "Fedora", "LongTerm", "LTS"... Use `kind_label`.
    pub kind: String,
    /// Nome exato do pacote.
    pub package: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandResult {
    pub status: i32,
    pub output: String,
}

impl CommandResult {
    pub fn new(status: i32, output: impl Into<String>) -> Self {
        Self { status, output: output.into() }
    }

    pub fn success(&self) -> bool {
        self.status == 0
    }
}

/// Resultado de ler o kernel padrão do bootloader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DefaultRead {
    /// `None` = o bootloader não informou um padrão reconhecível.
    Known(Option<String>),
    /// A sessão privilegiada morreu antes de ler. NÃO é "sem padrão": quem
    /// decide uma remoção precisa FALHAR FECHADO nesse caso.
    Unavailable(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemovalVerdict {
    pub allowed: bool,
    pub reason: String,
}

impl RemovalVerdict {
    fn yes() -> Self {
        Self { allowed: true, reason: String::new() }
    }

    fn no(reason: impl Into<String>) -> Self {
        Self { allowed: false, reason: reason.into() }
    }
}

// ------------------------------------------------------------ capacidades

/// Kernels modificados que o app instala com um clique.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtraId {
    CachyOs,
    XanMod,
    Liquorix,
    Zen,
    /// Kernels upstream sem alteração, do COPR oficial `@kernel-vanilla/stable` do Fedora Project.
    VanillaStable,
    /// Kernel mais novo do próprio Debian, pelo repositório oficial `<codinome>-backports`.
    DebianBackports,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtraKernel {
    pub id: ExtraId,
    /// Texto do botão (já traduzido).
    pub label: String,
}

fn extra(id: ExtraId, label: String) -> ExtraKernel {
    ExtraKernel { id, label }
}

/// O que este backend consegue fazer. A interface usa isto para decidir o que
/// mostrar e habilitar — nunca tenta uma ação fora do que está aqui.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub installed_list: bool,
    pub default_kernel: bool,
    pub set_default: bool,
    pub remove: bool,
    pub check_updates: bool,
    pub download_updates: bool,
    pub search_install: bool,
    /// Kernels modificados que dá para instalar com um clique nesta distro.
    pub extra_kernels: Vec<ExtraKernel>,
    pub unsupported_reason: String,
    /// Por que as ações privilegiadas estão desligadas (sem pkexec). Vazio no
    /// caso normal. Separado de `unsupported_reason` porque o motivo é outro: o
    /// backend é suportado, só falta poder pedir senha.
    pub privileged_reason: String,
}

/// O que cada backend consegue, ignorando se há elevação disponível.
pub fn backend_capabilities(backend: Backend) -> Capabilities {
    match backend {
        Backend::Fedora => Capabilities {
            installed_list: true,
            default_kernel: true,
            set_default: true,
            remove: true,
            check_updates: true,
            download_updates: true,
            search_install: true,
            extra_kernels: vec![extra(ExtraId::CachyOs, tr("Install the CachyOS kernel")), extra(ExtraId::VanillaStable, tr("Install the upstream kernel (Fedora Project)"))],
            ..Default::default()
        },
        Backend::Debian => Capabilities {
            installed_list: true,
            default_kernel: true,
            set_default: true,
            remove: true,
            check_updates: true,
            download_updates: true,
            search_install: true,
            extra_kernels: vec![extra(ExtraId::DebianBackports, tr("Install the newest Debian kernel (backports)")), extra(ExtraId::XanMod, tr("Install the XanMod kernel")), extra(ExtraId::Liquorix, tr("Install the Liquorix kernel"))],
            ..Default::default()
        },
        Backend::Arch => Capabilities {
            installed_list: true,
            default_kernel: false,
            set_default: false,
            remove: true,
            check_updates: true,
            download_updates: true,
            search_install: true,
            extra_kernels: vec![extra(ExtraId::Zen, tr("Install linux-zen"))],
            unsupported_reason: tr(
                "On Arch-based distributions each kernel variant is a separate package and the one that boots by default is chosen by the bootloader (GRUB, systemd-boot, Limine or rEFInd). This app does not change that choice — but it does read it, and refuses to remove the kernel your machine is set to boot.",
            ),
            ..Default::default()
        },
        Backend::Atomic => Capabilities {
            installed_list: false,
            unsupported_reason: tr(
                "This is an immutable system based on rpm-ostree (Silverblue, Bazzite, Kinoite...). The kernel is managed per deployment, not by dnf/grubby — use `rpm-ostree status` and `rpm-ostree kernel-args` in a terminal.",
            ),
            ..Default::default()
        },
        Backend::Unknown => Capabilities {
            installed_list: false,
            unsupported_reason: tr("No compatible package manager (dnf, apt or pacman) was found."),
            ..Default::default()
        },
    }
}

/// O que dá para fazer aqui — e o que NÃO dá porque falta o `pkexec`.
///
/// O corte é só sobre as operações que passam pela sessão root. Listar os
/// kernels instalados roda como usuário comum; no Arch, ler o kernel padrão é
/// leitura de arquivo, também sem senha. Desligar isso junto transformaria
/// "sem polkit" em "sem gerenciador de kernels".
pub fn capabilities(backend: Backend, has_pkexec: bool) -> Capabilities {
    let mut caps = backend_capabilities(backend);
    if !caps.installed_list || has_pkexec {
        return caps;
    }
    caps.set_default = false;
    caps.remove = false;
    caps.check_updates = false;
    caps.download_updates = false;
    caps.extra_kernels.clear();
    if backend != Backend::Arch {
        // Fedora e Debian leem o padrão com `grubby`/`grub-editenv`, que é root.
        caps.default_kernel = false;
    }
    caps.privileged_reason = tr(
        "This system has no pkexec (polkit), so Frank Core cannot ask for your password. Actions that change the system — installing, removing or choosing a kernel — are unavailable. Reading the installed kernels and the kernel sources still works.",
    );
    caps
}

/// No Arch não existe "apenas baixar": `-Sw` deixa a máquina em estado de
/// partial update, então o botão atualiza o sistema de verdade e a interface
/// precisa dizer isso, senão o rótulo mente.
pub fn download_installs_too(backend: Backend) -> bool {
    backend == Backend::Arch
}

/// Texto do rótulo de um tipo de kernel (o `kind` é o msgid em inglês).
pub fn kind_label(kind: &str) -> String {
    match kind {
        "Fedora" => tr("Fedora"),
        "LongTerm" => tr("Long Term"),
        "Vanilla" => tr("Vanilla"),
        "CachyOS" => tr("CachyOS"),
        "Debian" => tr("Debian"),
        "XanMod" => tr("XanMod"),
        "Liquorix" => tr("Liquorix"),
        "Generic" => tr("Generic"),
        "Cloud" => tr("Cloud"),
        "Low Latency" => tr("Low Latency"),
        "Kernel" => tr("Kernel"),
        "Additional kernel" => tr("Additional kernel"),
        "Arch (default)" => tr("Arch (default)"),
        "LTS" => tr("LTS"),
        "Zen" => tr("Zen"),
        "Hardened" => tr("Hardened"),
        "Realtime" => tr("Realtime"),
        "Realtime LTS" => tr("Realtime LTS"),
        other => other.to_owned(),
    }
}

// ------------------------------------------------------------ versões

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum VersionPart {
    Number(u64),
    Text(String),
}

/// Quebra em trechos de dígitos e trechos de letras; o resto são separadores.
fn tokens(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut current_is_digit = false;
    for ch in value.chars() {
        let class = if ch.is_ascii_digit() {
            Some(true)
        } else if ch.is_ascii_alphabetic() {
            Some(false)
        } else {
            None
        };
        match class {
            Some(is_digit) => {
                if !current.is_empty() && is_digit != current_is_digit {
                    out.push(std::mem::take(&mut current));
                }
                current_is_digit = is_digit;
                current.push(ch.to_ascii_lowercase());
            }
            None => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Chave de ordenação "natural" (Fedora e Debian): cada trecho numérico
/// compara como número. Ordenar como TEXTO punha `6.12.10` antes de `6.12.9`
/// e `-100` antes de `-45`: o kernel mais novo saía listado como o mais velho.
pub fn natural_key(version: &str) -> Vec<VersionPart> {
    tokens(version)
        .into_iter()
        .map(|part| {
            if part.chars().all(|c| c.is_ascii_digit()) {
                VersionPart::Number(part.parse().unwrap_or(u64::MAX))
            } else {
                VersionPart::Text(part)
            }
        })
        .collect()
}

fn re_version() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(\d+)\.(\d+)\.(\d+)").expect("regex"))
}

/// Chave de ordenação do Arch: só `x.y.z`. O resto (`.arch1-1`, `-xanmod1`)
/// não é comparável como texto — `6.9.10` ordenaria antes de `6.9.9`.
pub fn version_for_order(version: &str) -> Vec<u64> {
    match re_version().captures(version) {
        Some(c) => (1..=3).map(|i| c[i].parse().unwrap_or(u64::MAX)).collect(),
        None => vec![0],
    }
}

/// Compara a versão de uma entrada com o `uname -r` (ou com o padrão do
/// bootloader), por COMPONENTES.
///
/// No Arch o pacman mostra `6.11.3.arch1-1` e o `uname -r` mostra
/// `6.11.3-arch1-1`: a igualdade não serve. A tolerância é de separador e de
/// sufixo omitido (`.x86_64`, `.fc40`), mas por componente — comparar a
/// string normalizada errava `-1` contra `-10` e marcava dois kernels como "em
/// execução" ao mesmo tempo.
pub fn kernel_matches_running(entry_version: &str, running: &str) -> bool {
    if entry_version == running {
        return true;
    }
    let a = tokens(entry_version);
    let b = tokens(running);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a.len() == b.len() {
        return a == b;
    }
    let (menor, maior) = if a.len() < b.len() { (&a, &b) } else { (&b, &a) };
    if maior[..menor.len()] != menor[..] {
        return false;
    }
    // "-1" é prefixo de texto de "-10", mas são kernels diferentes.
    let cauda = &menor[menor.len() - 1];
    if cauda.chars().all(|c| c.is_ascii_digit()) && maior[menor.len()].starts_with(cauda.as_str()) {
        return false;
    }
    true
}

// ------------------------------------------------------------ listas de instalados

/// Fedora: `rpm -qa --qf '%{NAME}\t%{VERSION}-%{RELEASE}.%{ARCH}\n'`.
pub fn parse_rpm_kernels(text: &str) -> Vec<KernelEntry> {
    let mut seen = HashSet::new();
    let mut kernels = Vec::new();
    for line in text.lines() {
        let Some((name, version)) = line.split_once('\t') else { continue };
        let is_kernel_core = name == "kernel-core"
            || (name.starts_with("kernel-") && name.ends_with("-core") && !name.contains("modules"));
        if !is_kernel_core || !seen.insert(version.to_owned()) {
            continue;
        }
        // Os kernels do COPR @kernel-vanilla do Fedora Project se chamam `kernel-core`: só a
        // RELEASE (`7.1.0-0.rc3...vanilla.fc44`) os distingue. Olhar só o nome nunca
        // achava "Vanilla" num Fedora real.
        let kind = if name.contains("cachyos") || version.contains("cachyos") {
            "CachyOS"
        } else if name.contains("longterm") || name.contains("-lt") {
            "LongTerm"
        } else if name.contains("vanilla") || version.contains(".vanilla.") {
            "Vanilla"
        } else if name == "kernel-core" {
            "Fedora"
        } else {
            "Additional kernel"
        };
        kernels.push(KernelEntry { version: version.to_owned(), kind: kind.to_owned(), package: name.to_owned() });
    }
    kernels.sort_by(|l, r| (natural_key(&r.version), &r.package).cmp(&(natural_key(&l.version), &l.package)));
    kernels
}

fn re_deb_image() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // `unsigned-` opcional: os kernels mainline do Ubuntu se chamam
    // `linux-image-unsigned-7.2.6-070206-generic`. Exigir o número logo depois
    // de `linux-image-` deixava de fora justamente o kernel em uso.
    RE.get_or_init(|| Regex::new(r"^linux-image-(?:unsigned-)?(\d\S*)$").expect("regex"))
}

/// Debian/Ubuntu: linhas `pacote\tstatus` de `dpkg-query -W -f='${Package}\t${Status}\n'`.
pub fn parse_dpkg_kernels(text: &str) -> Vec<KernelEntry> {
    let mut kernels = Vec::new();
    for line in text.lines() {
        let Some((name, status)) = line.split_once('\t') else { continue };
        // O 3º campo do status é `installed`, `not-installed`, `config-files`...
        // Filtrar por substring pegava `not-installed`, que CONTÉM "installed".
        if status.split_whitespace().nth(2) != Some("installed") {
            continue;
        }
        let name = name.trim();
        let Some(m) = re_deb_image().captures(name) else { continue }; // metapacotes não têm versão
        kernels.push(KernelEntry { version: m[1].to_owned(), kind: deb_kind(name).to_owned(), package: name.to_owned() });
    }
    kernels.sort_by(|l, r| (natural_key(&r.version), &r.package).cmp(&(natural_key(&l.version), &l.package)));
    kernels
}

// ------------------------------------------------------------ metapacotes (Debian/Ubuntu)

/// Metapacote que ACOMPANHA um kernel (`linux-image-amd64` no Debian, `linux-image-generic` no
/// Ubuntu): depende da versão mais nova, e é ele que traz os kernels novos nas atualizações.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meta {
    pub name: String,
    /// Pacotes de imagem versionados dos quais ele depende hoje.
    pub targets: Vec<String>,
}

/// Interpreta `dpkg-query -W -f='${Package}\t${Status}\t${Depends}\n'`.
pub fn parse_dpkg_metapackages(text: &str) -> Vec<Meta> {
    let mut metas = Vec::new();
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(name), Some(status), Some(depends)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let name = name.trim();
        if status.split_whitespace().nth(2) != Some("installed") || !name.starts_with("linux-image-") || re_deb_image().is_match(name) {
            continue; // só os NÃO versionados
        }
        let targets: Vec<String> = depends
            .split([',', '|'])
            .map(|d| d.split('(').next().unwrap_or("").trim())
            .filter(|d| re_deb_image().is_match(d))
            .map(str::to_owned)
            .collect();
        if !targets.is_empty() {
            metas.push(Meta { name: name.to_owned(), targets });
        }
    }
    metas
}

/// Se `entry` é o kernel que um metapacote acompanha, remover o pacote derruba o metapacote junto
/// (o apt remove o que depende dele) e o sistema deixa de receber kernels novos.
pub fn metapackage_blocker(entry: &KernelEntry, metas: &[Meta]) -> Option<String> {
    let owners: Vec<&str> = metas.iter().filter(|m| m.targets.iter().any(|t| *t == entry.package)).map(|m| m.name.as_str()).collect();
    if owners.is_empty() {
        return None;
    }
    let names = owners.join(", ");
    Some(trf(
        "This is the kernel that the metapackage %s follows. Removing it would also remove that metapackage, and the system would stop receiving new kernels. To roll back on purpose, remove the metapackage yourself first (apt remove %s in a terminal).",
        &[&names, &names],
    ))
}

/// A regra de remoção COMPLETA: as quatro regras gerais e a dos metapacotes. A interface e o comando
/// destrutivo chamam esta.
pub fn check_kernel_removal_full(entry: &KernelEntry, running: &str, default: Option<&str>, installed: &[KernelEntry], metas: &[Meta]) -> RemovalVerdict {
    let verdict = check_kernel_removal(entry, running, default, installed);
    if !verdict.allowed {
        return verdict;
    }
    match metapackage_blocker(entry, metas) {
        Some(reason) => RemovalVerdict::no(reason),
        None => verdict,
    }
}

/// Marcadores que, dentro do nome, indicam pacote que começa com `linux` mas
/// NÃO é kernel bootável (`linux-firmware` entra em toda atualização).
pub const ARCH_NOT_KERNEL: [&str; 11] = [
    "-headers", "-api-headers", "-docs", "-doc", "-firmware", "-modules", "-dbg", "-debug", "-tools", "-perf",
    "-userspace",
];

/// Corpo do padrão de nome de kernel do Arch, compartilhado pelos três usos
/// (busca no pacman, verificação de atualização e teste) para não divergirem.
pub const ARCH_SEARCH_BODY: &str = "linux([-+.][a-z0-9][a-z0-9.+-]*)?";

fn re_arch_name() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(&format!("^{ARCH_SEARCH_BODY}$")).expect("regex"))
}

/// Este pacote do Arch é um kernel bootável?
pub fn is_arch_kernel_package(name: &str) -> bool {
    if !re_arch_name().is_match(name) {
        return false;
    }
    let lower = name.to_lowercase();
    !ARCH_NOT_KERNEL.iter().any(|m| lower.contains(m))
}

pub fn arch_kind(name: &str) -> &'static str {
    match name {
        "linux" => return "Arch (default)",
        "linux-lts" => return "LTS",
        "linux-zen" => return "Zen",
        "linux-hardened" => return "Hardened",
        "linux-rt" => return "Realtime",
        "linux-rt-lts" => return "Realtime LTS",
        _ => {}
    }
    if name.contains("cachyos") {
        "CachyOS"
    } else if name.contains("-lts") {
        "LTS"
    } else if name.contains("zen") {
        "Zen"
    } else if name.split('-').any(|p| p == "rt") {
        "Realtime"
    } else {
        "Additional kernel"
    }
}

/// Arch: linhas `pacote versão` de `pacman -Q`.
pub fn parse_pacman_kernels(text: &str) -> Vec<KernelEntry> {
    let mut kernels = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() != 2 || !is_arch_kernel_package(parts[0]) {
            continue;
        }
        kernels.push(KernelEntry {
            version: parts[1].to_owned(),
            kind: arch_kind(parts[0]).to_owned(),
            package: parts[0].to_owned(),
        });
    }
    kernels.sort_by(|l, r| {
        (version_for_order(&r.version), &r.package).cmp(&(version_for_order(&l.version), &l.package))
    });
    kernels
}

// ------------------------------------------------------------ remoção: pacotes alvo

/// Fedora: pacotes rpm (NVRA) que pertencem à versão, em vez de um `*versão*`
/// cego no dnf, que pegaria pacote de outra coisa que só coincide na string.
pub fn removal_candidates(rpm_list: &str, version: &str) -> Vec<String> {
    rpm_list
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("kernel") && line.contains(version))
        .map(str::to_owned)
        .collect()
}

/// Debian/Ubuntu: pacotes `linux-*` que pertencem a ESTA versão, e só a ela.
///
/// A escolha por `version in nome` levava o kernel vizinho junto: remover
/// `6.12.1-x64v3-xanmod1` apagava também o `...xanmod10`, e `7.0.0-38-generic`
/// pegava o `-generic-64k`. Os pacotes de um kernel terminam com `-<versão>`.
/// Leva também o pacote "comum" de headers, que depois travaria a limpeza de
/// órfãos — mas só quando nenhum outro sabor da mesma base ainda depende dele.
pub fn debian_packages_of(version: &str, names: &[String]) -> Vec<String> {
    let suffix = format!("-{version}");
    let mut dele: Vec<String> = names.iter().filter(|n| n.starts_with("linux-") && n.ends_with(&suffix)).cloned().collect();
    if !dele.is_empty() {
        if let Some((base, _)) = version.rsplit_once('-') {
            let comuns = [format!("linux-headers-{base}"), format!("linux-headers-{base}-common")];
            let prefix = format!("linux-headers-{base}-");
            let outros = names.iter().any(|n| n.starts_with(&prefix) && !dele.contains(n) && !comuns.contains(n));
            if !outros {
                for c in comuns {
                    if names.contains(&c) && !dele.contains(&c) {
                        dele.push(c);
                    }
                }
            }
        }
    }
    dele
}

// ------------------------------------------------------------ pacotes disponíveis

/// Remove da lista os pacotes AUXILIARES (headers, tools, firmware, símbolos),
/// por TOKEN inteiro, sem duplicatas e ordenado.
pub fn filter_blocked(names: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for name in names {
        let lowered = name.to_lowercase();
        let blocked = lowered.split(['-', '_', '.']).any(|token| BLOCKED_WORDS.contains(&token));
        if blocked {
            continue;
        }
        if seen.insert(name.clone()) {
            out.push(name.clone());
        }
    }
    out.sort();
    out
}

/// Fedora: saída do `dnf repoquery` — só linhas que parecem pacote de kernel
/// (isso também descarta mensagens de progresso do próprio dnf).
pub fn parse_available_fedora(output: &str) -> Vec<String> {
    let lines: Vec<String> = output
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("kernel") && !l.ends_with(".src"))
        .map(str::to_owned)
        .collect();
    filter_blocked(&lines)
}

/// Debian: saída de `apt-cache search --names-only ^linux-image-[0-9]`.
pub fn parse_available_debian(output: &str) -> Vec<String> {
    let names: Vec<String> = output
        .lines()
        .filter_map(|l| l.split_once(" - ").map(|(name, _)| name.trim().to_owned()))
        .collect();
    filter_blocked(&names)
}

/// Arch: saída de `pacman -Ss` (linhas de descrição começam com espaço).
pub fn parse_available_arch(output: &str) -> Vec<String> {
    let names: Vec<String> = output
        .lines()
        .filter(|l| !l.starts_with(' '))
        .filter_map(|l| l.split(' ').next())
        .map(|first| first.rsplit('/').next().unwrap_or(first).to_owned())
        .collect();
    filter_blocked(&names).into_iter().filter(|n| is_arch_kernel_package(n)).collect()
}

// ------------------------------------------------------------ apresentação dos pacotes

/// Remove da lista de disponíveis o que já está instalado.
///
/// O `dnf repoquery --available` do dnf5 lista ATÉ a versão instalada (ao contrário do
/// dnf4), o `apt-cache search` também não filtra, e o `pacman -Ss` mostra o pacote
/// instalado igual aos outros. No Fedora/Debian a comparação é pela versão, porque o
/// mesmo build aparece com mais de um nome (`kernel`/`kernel-core`,
/// `linux-image-...`/`linux-image-unsigned-...`); no Arch, pelo nome do pacote.
pub fn hide_installed(backend: Backend, available: Vec<String>, installed: &[KernelEntry]) -> Vec<String> {
    match backend {
        Backend::Arch => {
            let names: HashSet<&str> = installed.iter().map(|k| k.package.as_str()).collect();
            available.into_iter().filter(|package| !names.contains(package.as_str())).collect()
        }
        Backend::Fedora | Backend::Debian => {
            let versions: HashSet<&str> = installed
                .iter()
                .map(|k| if backend == Backend::Fedora { rpm_version_without_arch(&k.version) } else { k.version.as_str() })
                .collect();
            available
                .into_iter()
                .filter(|package| !versions.contains(describe_package(backend, package).version.as_str()))
                .collect()
        }
        _ => available,
    }
}

/// Versão do RPM sem o sufixo de arquitetura: `7.3.6-300.fc45.x86_64` → `7.3.6-300.fc45`.
fn rpm_version_without_arch(version: &str) -> &str {
    match version.rsplit_once('.') {
        Some((rest, arch)) if RPM_ARCHES.contains(&arch) => rest,
        _ => version,
    }
}

/// Um pacote disponível, separado em partes legíveis para a lista da aba Instalar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageInfo {
    /// Nome do pacote (`kernel`, `kernel-cachyos`, `linux-image`, `linux-zen`).
    pub name: String,
    /// Versão (com release), sem nome nem arquitetura: `7.3.4-400.vanilla.fc45`.
    pub version: String,
    pub arch: String,
    /// Rótulo em inglês (msgid), como em `KernelEntry::kind`.
    pub kind: String,
}

const RPM_ARCHES: [&str; 8] = ["x86_64", "aarch64", "noarch", "i686", "ppc64le", "s390x", "armv7hl", "riscv64"];

/// Tipo do kernel pelo nome do pacote do Debian/Ubuntu. Os kernels modificados (XanMod, Liquorix,
/// CachyOS) se reconhecem pelo sabor no nome; antes todos apareciam como "Kernel".
pub fn deb_kind(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    if lower.contains("xanmod") {
        "XanMod"
    } else if lower.contains("liquorix") {
        "Liquorix"
    } else if lower.contains("cachyos") {
        "CachyOS"
    } else if lower.contains("-rt-") {
        "Realtime"
    } else if lower.contains("cloud") {
        "Cloud"
    } else if lower.contains("+deb") {
        // `6.12.57+deb13-amd64`: o kernel do próprio Debian (os sabores rt e cloud já saíram acima).
        "Debian"
    } else if lower.contains("lowlatency") {
        "Low Latency"
    } else if lower.contains("generic") {
        "Generic"
    } else {
        "Kernel"
    }
}

/// Separa um pacote como o gerenciador o informa. Fedora: `nome-versão-release.arch`; Debian:
/// `linux-image-<versão>`; Arch: só o nome. Nunca falha: o que não der para separar volta inteiro.
pub fn describe_package(backend: Backend, package: &str) -> PackageInfo {
    match backend {
        Backend::Fedora => {
            let (rest, arch) = match package.rsplit_once('.') {
                Some((rest, arch)) if RPM_ARCHES.contains(&arch) => (rest, arch),
                _ => (package, ""),
            };
            let mut parts = rest.rsplitn(3, '-');
            let (release, version, name) = (parts.next(), parts.next(), parts.next());
            let (name, version) = match (name, version, release) {
                (Some(n), Some(v), Some(r)) => (n.to_owned(), format!("{v}-{r}")),
                _ => (rest.to_owned(), String::new()),
            };
            let kind = if package.contains("cachyos") {
                "CachyOS"
            } else if package.contains(".vanilla.") || name.contains("vanilla") {
                "Vanilla"
            } else if name.contains("longterm") || name.contains("-lt") {
                "LongTerm"
            } else {
                "Fedora"
            };
            PackageInfo { name, version, arch: arch.to_owned(), kind: kind.to_owned() }
        }
        Backend::Debian => {
            let version = package
                .strip_prefix("linux-image-unsigned-")
                .or_else(|| package.strip_prefix("linux-image-"))
                .unwrap_or("");
            let name = package.strip_suffix(version).map(|n| n.trim_end_matches('-')).filter(|_| !version.is_empty()).unwrap_or(package);
            PackageInfo { name: name.to_owned(), version: version.to_owned(), arch: String::new(), kind: deb_kind(package).to_owned() }
        }
        _ => PackageInfo { name: package.to_owned(), version: String::new(), arch: String::new(), kind: arch_kind(package).to_owned() },
    }
}

/// Mais novo primeiro (comparando a versão como número, não como texto: `7.3.10` vem antes de
/// `7.3.9`). Sem versão no nome (Arch), a ordem alfabética é mantida.
pub fn sort_packages(backend: Backend, packages: &mut [String]) {
    if backend == Backend::Arch {
        return;
    }
    packages.sort_by(|a, b| {
        let (ia, ib) = (describe_package(backend, a), describe_package(backend, b));
        (natural_key(&ib.version), &ia.name).cmp(&(natural_key(&ia.version), &ib.name))
    });
}

// ------------------------------------------------------------ kernel padrão

/// Fedora: versão na saída de `grubby --default-kernel`, procurando entre
/// TODAS as linhas a que contém o caminho (avisos antes dele não atrapalham).
pub fn parse_default_fedora(output: &str) -> Option<String> {
    output
        .lines()
        .rev()
        .find_map(|line| line.trim().strip_prefix("/boot/vmlinuz-"))
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

fn re_deb_default() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(\d+\.\d+\.\d+-\S+)").expect("regex"))
}

/// Debian: `saved_entry=` na saída do `grub-editenv list`. Sem `saved_entry`
/// o padrão é "o mais novo", decidido pelo GRUB em tempo de boot.
pub fn parse_default_debian(output: &str) -> Option<String> {
    for line in output.lines() {
        if let Some(entry) = line.strip_prefix("saved_entry=") {
            let entry = entry.trim();
            return match re_deb_default().captures(entry) {
                Some(c) => Some(c[1].to_owned()),
                None if entry.is_empty() => None,
                None => Some(entry.to_owned()),
            };
        }
    }
    None
}

/// `grubby` só faz sentido com GRUB2. Instalações com systemd-boot puro não
/// têm os arquivos do GRUB, e rodar grubby ali não tem efeito previsível.
pub fn fedora_uses_grub(is_dir: impl Fn(&str) -> bool) -> bool {
    let has_grub = is_dir("/boot/grub2") || is_dir("/boot/efi/EFI/fedora");
    let looks_like_systemd_boot_only = is_dir("/boot/loader/entries") && !has_grub;
    has_grub && !looks_like_systemd_boot_only
}

// ------------------------------------------------------------ kernel padrão no Arch

/// Acesso a arquivos, injetado para a leitura do bootloader do Arch poder ser
/// testada sem uma máquina Arch.
pub trait Fs {
    fn read(&self, path: &str) -> Option<String>;
    fn is_file(&self, path: &str) -> bool;
    fn is_dir(&self, path: &str) -> bool;
    /// Nomes (não caminhos) dos arquivos do diretório, ordenados.
    fn list(&self, dir: &str) -> Vec<String>;
}

/// Onde cada bootloader guarda a escolha. A ORDEM importa: systemd-boot é o
/// padrão do Arch, e uma máquina com `/boot/loader/loader.conf` sobrando de uma
/// configuração anterior também tem GRUB — pegar o primeiro arquivo achado
/// seria adivinhar.
const ARCH_BOOTLOADER_FILES: [(&str, &[&str]); 4] = [
    ("systemd-boot", &["/boot/loader/loader.conf", "/etc/kernel/cmdline"]),
    ("grub", &["/etc/default/grub"]),
    ("refind", &["/boot/efi/loader.conf", "/boot/loader.conf"]),
    ("limine", &["/boot/limine/limine.conf", "/boot/limine.cfg", "/boot/limine.conf"]),
];

fn re_boot_version() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // Versões que o bootloader escreve no nome da entrada: `6.11.3-arch1-1`,
    // `6.12.1-1`, `6.11.3.arch1-1`. O nome do menuentry é livre; a única parte
    // comparável é o número da versão.
    RE.get_or_init(|| Regex::new(r"(\d+\.\d+\.\d+(?:[-_.][\w.+-]+)*)").expect("regex"))
}

pub fn detect_bootloader(fs: &dyn Fs) -> Option<&'static str> {
    for (name, files) in ARCH_BOOTLOADER_FILES {
        if files.iter().any(|f| fs.is_file(f)) {
            return Some(name);
        }
    }
    None
}

fn lines_of(fs: &dyn Fs, path: &str) -> Vec<String> {
    fs.read(path).map(|t| t.lines().map(str::to_owned).collect()).unwrap_or_default()
}

/// `default arch-*` / `default=arch-*` / `default_path: boot():...` → valor.
/// Cada bootloader usa um separador; `startswith` exige que a chave venha
/// seguida dele, então `timeout: 5` não casa com a chave `default`.
pub fn value_of_config(lines: &[String], key: &str) -> Option<String> {
    for line in lines {
        let stripped = line.trim();
        if stripped.is_empty() || stripped.starts_with('#') {
            continue;
        }
        for sep in ['=', ':', ' '] {
            let prefix = format!("{key}{sep}");
            if let Some(rest) = stripped.strip_prefix(&prefix) {
                return Some(rest.trim().trim_matches(|c| c == '\'' || c == '"').to_owned());
            }
        }
    }
    None
}

/// `fnmatch` mínimo: `*` e `?`. É o que os `default` do systemd-boot usam.
pub fn fnmatch(name: &str, pattern: &str) -> bool {
    let n: Vec<char> = name.chars().collect();
    let p: Vec<char> = pattern.chars().collect();
    let (mut i, mut j) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while i < n.len() {
        if j < p.len() && (p[j] == '?' || p[j] == n[i]) {
            i += 1;
            j += 1;
        } else if j < p.len() && p[j] == '*' {
            star = Some(j);
            mark = i;
            j += 1;
        } else if let Some(s) = star {
            j = s + 1;
            mark += 1;
            i = mark;
        } else {
            return false;
        }
    }
    while j < p.len() && p[j] == '*' {
        j += 1;
    }
    j == p.len()
}

fn systemd_boot_entry_versions(fs: &dyn Fs, default: &str) -> Vec<String> {
    let dir = "/boot/loader/entries";
    let mut versions = Vec::new();
    if !fs.is_dir(dir) {
        return versions;
    }
    for name in fs.list(dir) {
        if !name.ends_with(".conf") || !(fnmatch(&name, default) || fnmatch(default, &name)) {
            continue;
        }
        let lines = lines_of(fs, &format!("{dir}/{name}"));
        let mut version = value_of_config(&lines, "version");
        if version.as_deref().map(str::is_empty).unwrap_or(true) {
            // Entrada escrita à mão: `<machine-id>-<versão>-<n>.conf`.
            let stem = name.trim_end_matches(".conf");
            version = stem.split_once('-').and_then(|(_, rest)| rest.rsplit_once('-').map(|(v, _)| v.to_owned()));
        }
        if let Some(v) = version.filter(|v| !v.is_empty()) {
            versions.push(v);
        }
    }
    versions
}

/// A entrada que o systemd-boot vai usar. Quando o `default` é um GLOB que casa
/// com mais de uma entrada, quem vence depende da ordenação do systemd —
/// adivinhar seria exatamente o erro que a regra 3 existe para evitar, então
/// devolve `None` (nada é bloqueado).
fn default_systemd_boot(fs: &dyn Fs) -> Option<String> {
    let entry = value_of_config(&lines_of(fs, "/etc/kernel/cmdline"), "default")
        .or_else(|| value_of_config(&lines_of(fs, "/boot/loader/loader.conf"), "default"))
        .filter(|e| !e.is_empty())?;
    let versions = systemd_boot_entry_versions(fs, &entry);
    if versions.len() == 1 { versions.into_iter().next() } else { None }
}

/// `GRUB_DEFAULT` do `/etc/default/grub`. `saved` não é resolvido aqui: a
/// escolha está no `grubenv`, que é root, e lê-lo abriria um pedido de senha
/// dentro do handler de seleção de linha.
fn default_grub(fs: &dyn Fs) -> Option<String> {
    let default = value_of_config(&lines_of(fs, "/etc/default/grub"), "GRUB_DEFAULT")?;
    if default.is_empty() || default.eq_ignore_ascii_case("saved") {
        return None;
    }
    re_boot_version().captures(&default).map(|c| c[1].to_owned())
}

fn default_refind(fs: &dyn Fs) -> Option<String> {
    let default = value_of_config(&lines_of(fs, "/boot/efi/loader.conf"), "default")
        .or_else(|| value_of_config(&lines_of(fs, "/boot/loader.conf"), "default"))
        .filter(|d| !d.is_empty())?;
    re_boot_version().captures(&default).map(|c| c[1].to_owned())
}

fn default_limine(fs: &dyn Fs) -> Option<String> {
    let mut lines = lines_of(fs, "/boot/limine/limine.conf");
    if lines.is_empty() {
        lines = lines_of(fs, "/boot/limine.cfg");
    }
    static EFI: OnceLock<Regex> = OnceLock::new();
    let efi = EFI.get_or_init(|| Regex::new(r"\.[Ee][Ff][Ii]\b").expect("regex"));
    for key in ["default_path", "default_entry"] {
        let Some(value) = value_of_config(&lines, key).filter(|v| !v.is_empty()) else { continue };
        // `default_path` aponta para um ARQUIVO (`limine-6.11.3.efi`), e o
        // `.efi` entraria na versão. Tira a extensão antes de extrair.
        let cleaned = efi.replace_all(&value, "");
        if let Some(c) = re_boot_version().captures(&cleaned) {
            return Some(c[1].to_owned());
        }
    }
    None
}

/// Kernel padrão do bootloader, no Arch, ou `None` se não der para saber.
/// `None` é o estado honesto: a regra 3 simplesmente não se aplica.
pub fn default_arch(fs: &dyn Fs) -> (Option<&'static str>, Option<String>) {
    let Some(bootloader) = detect_bootloader(fs) else { return (None, None) };
    let default = match bootloader {
        "systemd-boot" => default_systemd_boot(fs),
        "grub" => default_grub(fs),
        "refind" => default_refind(fs),
        _ => default_limine(fs),
    };
    (Some(bootloader), default)
}

// ------------------------------------------------------------ remoção

/// Diz se `entry` pode ser removido sem deixar a máquina sem boot.
///
/// Fonte única da regra: a interface usa para desabilitar o botão e o comando
/// destrutivo usa DE NOVO no instante da remoção, porque entre a tela e o
/// clique o estado muda.
///
/// `default`: `None` = não consultado ou desconhecido (a regra 3 não se
/// aplica); `Some(v)` = o kernel que o bootloader aponta.
///
/// Regras, na ordem:
/// 1. O kernel em execução não é removível.
/// 2. Se nem ele foi identificado, NADA é removível (falha fechado: sem isso a
///    regra 1 vira decorativa).
/// 3. O kernel que o bootloader aponta não é removível.
/// 4. Precisam sobrar ao menos `MIN_KERNELS_AFTER_REMOVAL` kernels.
pub fn check_kernel_removal(
    entry: &KernelEntry,
    running: &str,
    default: Option<&str>,
    installed: &[KernelEntry],
) -> RemovalVerdict {
    if running.is_empty() {
        return RemovalVerdict::no(tr(
            "Could not identify the running kernel; refusing to remove anything, because there is no way to tell what is needed for the next boot.",
        ));
    }
    if kernel_matches_running(&entry.version, running) {
        return RemovalVerdict::no(trf("This is the kernel that is running right now (%s).", &[&running]));
    }
    if let Some(default) = default {
        if !default.is_empty() && kernel_matches_running(&entry.version, default) {
            return RemovalVerdict::no(tr(
                "This is the kernel the bootloader is set to boot. Changing that first, or leaving it installed, keeps the machine bootable.",
            ));
        }
    }
    // Compara por VERSÃO, não por nome: no Fedora todos são `kernel-core`. E se
    // a entrada não está na varredura, conta como sobrevivente (lado que preserva).
    let present = installed.iter().any(|k| k.version == entry.version);
    let mut remaining = installed.iter().filter(|k| k.version != entry.version).count();
    if !present {
        remaining += 1;
    }
    if remaining < MIN_KERNELS_AFTER_REMOVAL {
        return RemovalVerdict::no(trf(
            "Removing this would leave the machine with only %d kernel, and there is no second one to fall back to if the newest fails to boot. Keep at least %d.",
            &[&remaining, &MIN_KERNELS_AFTER_REMOVAL],
        ));
    }
    RemovalVerdict::yes()
}

/// Confere que o que foi VISADO saiu, em vez de acreditar no status.
///
/// `dnf remove`/`apt-get purge` de um pacote já removido responde com status 0
/// ("No packages marked for removal."). Sem esta conferência a tela escreveria
/// "removido com sucesso" para uma remoção que não removeu nada. A conferência
/// é pelos NOMES visados (duas variantes do mesmo kernel têm a MESMA versão).
pub fn confirm_removal(
    entry: &KernelEntry,
    targeted: &[String],
    remaining: Result<Vec<KernelEntry>, String>,
    result: CommandResult,
) -> CommandResult {
    let remaining = match remaining {
        Ok(list) => list,
        Err(_) => {
            let warning = tr("The command succeeded, but I could not re-read the installed kernels to confirm the removal.");
            return CommandResult::new(result.status, format!("{}\n{warning}", result.output).trim());
        }
    };
    let packages: HashSet<&str> = remaining.iter().map(|k| k.package.as_str()).collect();
    let still_there: BTreeSet<&str> =
        targeted.iter().filter(|p| !p.is_empty() && packages.contains(p.as_str())).map(String::as_str).collect();
    if !still_there.is_empty() {
        let names = still_there.into_iter().collect::<Vec<_>>().join(", ");
        return CommandResult::new(
            1,
            format!(
                "{}\n{}",
                trf("The package manager reported success, but these packages are still installed: %s. Nothing was removed.", &[&names]),
                result.output
            ),
        );
    }
    // No Fedora o nome não discrimina; a VERSÃO é o único resto de informação.
    if !entry.package.is_empty() && remaining.iter().any(|k| k.package == entry.package && k.version == entry.version) {
        return CommandResult::new(
            1,
            format!(
                "{}\n{}",
                trf("The package manager reported success, but %s is still installed. Nothing was removed.", &[&entry.version]),
                result.output
            ),
        );
    }
    result
}

// ------------------------------------------------------------ apt: espera pelo lock

/// Quanto o apt espera, em segundos, por um lock que outro processo segura.
/// Num sistema recém-instalado o atualizador costuma segurar o lock do dpkg nos
/// primeiros minutos. O valor é curto de propósito: a espera consome o prazo do
/// comando, e estourá-lo no meio do dpkg deixa pacote pela metade.
pub const APT_LOCK_WAIT: u32 = 45;

const APT_ONLY_SIMULATES: [&str; 6] = ["-s", "--simulate", "--just-print", "--dry-run", "--recon", "--no-act"];

/// Acrescenta `-o DPkg::Lock::Timeout=N` aos `apt-get` que escrevem. Não vale
/// para `apt-get update` (ele trava no lock de `/var/lib/apt/lists` e ignora a
/// opção) nem para simulações.
pub fn with_apt_lock_wait(command: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"\bapt-get((?:\s+-\S+)*)\s+(install|remove|purge|upgrade|dist-upgrade|autoremove)\b").expect("regex")
    });
    re.replace_all(command, |caps: &regex::Captures| {
        let opts = &caps[1];
        if command.contains("Lock::Timeout") || opts.split_whitespace().any(|f| APT_ONLY_SIMULATES.contains(&f)) {
            return caps[0].to_owned();
        }
        format!("apt-get -o DPkg::Lock::Timeout={APT_LOCK_WAIT}{opts} {}", &caps[2])
    })
    .into_owned()
}

/// Kernel upstream do Fedora Project: habilita o COPR e atualiza os pacotes de kernel (e os
/// que andam junto) a partir dele, como na página oficial. `allow_vendor_change` é necessário
/// porque os pacotes mudam de "fornecedor" (Fedora → COPR).
pub const VANILLA_STABLE_COMMAND: &str = "dnf -y copr enable @kernel-vanilla/stable && dnf -y --setopt=allow_vendor_change=1 upgrade $(rpm -qa --qf '%{name}\\n' 'kernel*' 'libperf*' perf python3-perf rtla rv | sort -u)";

// ------------------------------------------------------------ Secure Boot

/// Variável EFI que guarda o estado do Secure Boot. Legível por usuário comum.
pub const SECURE_BOOT_VAR: &str = "/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";

/// A variável tem 4 bytes de atributos e 1 byte de valor (1 = ligado).
pub fn parse_secure_boot(data: &[u8]) -> Option<bool> {
    if data.len() < 5 {
        return None;
    }
    match data[4] {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    }
}

/// Aviso sobre Secure Boot para a confirmação de kernels que NÃO são assinados
/// pela distribuição (XanMod, Liquorix, CachyOS, zen). `None` = não deu para
/// saber (sistema BIOS, sem permissão): o aviso fica genérico, nunca omitido.
pub fn secure_boot_note(state: Option<bool>) -> String {
    match state {
        Some(true) => tr("Secure Boot is ON on this machine and this kernel is not signed for it: the machine will probably refuse to start with it. Turn Secure Boot off in the firmware first, or keep using the signed distribution kernel. The current kernel stays installed as a way back."),
        Some(false) => tr("Secure Boot is off, so this unsigned kernel can start. If you turn Secure Boot on later, this kernel will stop booting; the current kernel stays installed as a way back."),
        None => tr("This kernel is not signed for Secure Boot. If Secure Boot is on, the machine may refuse to start with it; the current kernel stays installed as a way back."),
    }
}

// ------------------------------------------------------------ diagnóstico

/// Tudo o que vale copiar para um relatório de erro. Montado só na hora, na memória; o app
/// não grava isto em disco.
pub struct Diagnostic<'a> {
    /// Nome técnico da operação (`remove kernel`, `check updates`...). Fica em inglês: é para
    /// quem recebe o relatório, não para a interface.
    pub operation: &'a str,
    pub app_version: &'a str,
    /// Distribuição como o os-release informa.
    pub system: &'a str,
    pub backend: &'a str,
    pub status: Option<i32>,
    /// A mensagem que a interface mostrou.
    pub message: &'a str,
    /// A saída do comando, quando existe.
    pub output: &'a str,
    pub home: Option<&'a str>,
}

/// Máximo de caracteres da saída no relatório (fica o FINAL, onde o erro costuma estar).
const DIAGNOSTIC_MAX_OUTPUT: usize = 20_000;

/// Tira do texto o que não deve sair do computador por engano: credenciais em URL, valores de
/// `password=`/`token=`/`secret=`/`api_key=`, cabeçalhos `Authorization`/`Bearer`, e a pasta da
/// pessoa (vira `~`). Não é uma garantia de anonimato, é uma rede de segurança.
pub fn redact(text: &str, home: Option<&str>) -> String {
    static URL_CREDS: OnceLock<Regex> = OnceLock::new();
    static SECRET_KV: OnceLock<Regex> = OnceLock::new();
    static BEARER: OnceLock<Regex> = OnceLock::new();
    let url_creds = URL_CREDS.get_or_init(|| Regex::new(r"(?i)([a-z][a-z0-9+.-]*://)[^/\s:@]+:[^/\s@]+@").expect("regex"));
    let secret_kv = SECRET_KV.get_or_init(|| {
        Regex::new(r"(?i)\b(password|passwd|passphrase|pwd|token|secret|api[_-]?key|access[_-]?key|authorization)\b(\s*[=:]\s*)\S+").expect("regex")
    });
    let bearer = BEARER.get_or_init(|| Regex::new(r"(?i)\b(bearer|basic)\s+[A-Za-z0-9._~+/=-]{8,}").expect("regex"));

    let mut out = text.to_owned();
    if let Some(home) = home.filter(|h| h.len() > 1) {
        out = out.replace(home, "~");
    }
    out = url_creds.replace_all(&out, "${1}***@").into_owned();
    // `Bearer`/`Basic` primeiro: em `Authorization: Bearer <token>`, a regra de chave=valor
    // levaria só a palavra "Bearer" e deixaria o token passar.
    out = bearer.replace_all(&out, "${1} ***").into_owned();
    out = secret_kv.replace_all(&out, "${1}${2}***").into_owned();
    out
}

pub fn build_diagnostic(d: &Diagnostic) -> String {
    let clean = |t: &str| redact(t, d.home);
    let mut output = clean(d.output.trim());
    if output.chars().count() > DIAGNOSTIC_MAX_OUTPUT {
        let skip = output.chars().count() - DIAGNOSTIC_MAX_OUTPUT;
        output = format!("[...cut...]\n{}", output.chars().skip(skip).collect::<String>());
    }
    let status = d.status.map(|c| c.to_string()).unwrap_or_else(|| "not available".to_owned());
    let mut report = format!(
        "Frank Core diagnostic\nVersion: {}\nSystem: {} (backend: {})\nOperation: {}\nExit code: {}\nMessage shown: {}\n",
        d.app_version,
        clean(d.system),
        d.backend,
        d.operation,
        status,
        clean(d.message.trim()),
    );
    if !output.is_empty() {
        report.push_str("\nCommand output:\n");
        report.push_str(&output);
        report.push('\n');
    }
    report
}

// ------------------------------------------------------------ texto

/// Aspas simples seguras para uma linha de shell (equivalente a `shlex.quote`).
pub fn shell_quote(value: &str) -> String {
    if !value.is_empty()
        && value.chars().all(|c| c.is_ascii_alphanumeric() || "@%+=:,./-_".contains(c))
    {
        return value.to_owned();
    }
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

/// Mensagem de falha com o que o comando realmente disse, não só o código.
/// `template` já vem TRADUZIDO e tem `(code %d)%s`.
pub fn format_failure(template: &str, result: &CommandResult) -> String {
    let output = result.output.trim();
    let mut shown: String = output.chars().take(200).collect();
    if output.chars().count() > 200 {
        shown.push('…');
    }
    let detail = if shown.is_empty() { String::new() } else { format!(": {shown}") };
    crate::i18n::fill(template, &[result.status.to_string(), detail])
}

#[cfg(test)]
mod tests {
    use super::*;
    use fake_fs::FakeFs;

    fn entry(version: &str) -> KernelEntry {
        KernelEntry { version: version.into(), kind: "Fedora".into(), package: "kernel-core".into() }
    }

    fn many(versions: &[&str]) -> Vec<KernelEntry> {
        versions.iter().map(|v| entry(v)).collect()
    }

    fn strs(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    // ---- ordem dos kernels instalados

    fn rpm_order(lines: &[&str]) -> Vec<String> {
        parse_rpm_kernels(&lines.join("\n")).into_iter().map(|k| k.version).collect()
    }

    fn deb_order(versions: &[&str]) -> Vec<String> {
        let text: Vec<String> = versions.iter().map(|v| format!("linux-image-{v}\tinstall ok installed")).collect();
        parse_dpkg_kernels(&text.join("\n")).into_iter().map(|k| k.version).collect()
    }

    #[test]
    fn fedora_patch_de_dois_digitos_vem_antes_do_de_um() {
        let o = rpm_order(&[
            "kernel-core\t6.12.8-200.fc41.x86_64",
            "kernel-core\t6.12.10-300.fc41.x86_64",
            "kernel-core\t6.12.9-300.fc41.x86_64",
        ]);
        assert_eq!(o, ["6.12.10-300.fc41.x86_64", "6.12.9-300.fc41.x86_64", "6.12.8-200.fc41.x86_64"]);
    }

    #[test]
    fn fedora_minor_e_build() {
        assert_eq!(rpm_order(&["kernel-core\t6.9.12-200.fc40.x86_64", "kernel-core\t6.10.3-200.fc40.x86_64"])[0], "6.10.3-200.fc40.x86_64");
        assert_eq!(rpm_order(&["kernel-core\t6.12.9-99.fc41.x86_64", "kernel-core\t6.12.9-300.fc41.x86_64"])[0], "6.12.9-300.fc41.x86_64");
    }

    #[test]
    fn fedora_cachyos_na_frente_de_um_6_x() {
        let kernels = parse_rpm_kernels("kernel-core\t6.18.9-200.fc45.x86_64\nkernel-cachyos-core\t7.3.1-1.cachyos1.fc45.x86_64\n");
        let kinds: Vec<&str> = kernels.iter().map(|k| k.kind.as_str()).collect();
        assert_eq!(kinds, ["CachyOS", "Fedora"]);
    }

    #[test]
    fn debian_abi_compara_como_numero() {
        assert_eq!(deb_order(&["6.8.0-9-generic", "6.8.0-100-generic", "6.8.0-45-generic"]), ["6.8.0-100-generic", "6.8.0-45-generic", "6.8.0-9-generic"]);
        assert_eq!(deb_order(&["6.8.0-45-generic", "7.2.6-070206-generic"])[0], "7.2.6-070206-generic");
    }

    #[test]
    fn ordem_nao_depende_da_ordem_de_entrada() {
        let a = ["kernel-core\t6.12.8-200.fc41.x86_64", "kernel-core\t6.12.10-300.fc41.x86_64", "kernel-core\t6.12.9-300.fc41.x86_64"];
        let mut b = a;
        b.reverse();
        assert_eq!(rpm_order(&a), rpm_order(&b));
    }

    #[test]
    fn chave_natural_nao_estoura_com_texto_estranho() {
        for v in ["", "---", "ç.ã", "6..", "x86_64", "\0", "99999999999999999999999"] {
            let _ = natural_key(v);
        }
    }

    #[test]
    fn rpm_ignora_modulos_duplicatas_e_linhas_sem_tab() {
        let k = parse_rpm_kernels(
            "kernel-core\t6.12.9-1.fc41.x86_64\nkernel-core\t6.12.9-1.fc41.x86_64\nkernel-modules-core\t6.12.9-1.fc41.x86_64\nkernel-devel\t6.12.9-1.fc41.x86_64\nlinha sem tab\n",
        );
        assert_eq!(k.len(), 1);
        assert_eq!(k[0].package, "kernel-core");
    }

    #[test]
    fn rpm_kernel_vanilla_do_fedora_project_e_reconhecido_pela_versao() {
        let k = parse_rpm_kernels(
            "kernel-core\t6.12.9-300.fc41.x86_64\nkernel-core\t7.1.0-0.rc3.260516.6916d570.326.vanilla.fc44.x86_64\nkernel-core\t6.18.9-1.cachyos1.fc44.x86_64\n",
        );
        let kind = |v: &str| k.iter().find(|e| e.version.contains(v)).unwrap().kind.clone();
        assert_eq!(kind("vanilla"), "Vanilla");
        assert_eq!(kind("6.12.9"), "Fedora");
        assert_eq!(kind("cachyos"), "CachyOS");
    }

    #[test]
    fn rpm_tipos() {
        let k = parse_rpm_kernels("kernel-longterm-core\t6.6.1-1.x86_64\nkernel-vanilla-core\t7.0.0-1.x86_64\nkernel-rt-core\t6.1.1-1.x86_64\n");
        let find = |p: &str| k.iter().find(|k| k.package == p).unwrap().kind.clone();
        assert_eq!(find("kernel-longterm-core"), "LongTerm");
        assert_eq!(find("kernel-vanilla-core"), "Vanilla");
        assert_eq!(find("kernel-rt-core"), "Additional kernel");
    }

    // ---- dpkg

    #[test]
    fn dpkg_so_aceita_status_installed_e_nao_not_installed() {
        let k = parse_dpkg_kernels(
            "linux-image-6.8.0-31-generic\tinstall ok installed\n\
             linux-image-6.8.0-30-generic\tunknown ok not-installed\n\
             linux-image-6.8.0-29-generic\tdeinstall ok config-files\n",
        );
        assert_eq!(k.len(), 1);
        assert_eq!(k[0].version, "6.8.0-31-generic");
    }

    #[test]
    fn dpkg_ignora_metapacotes_e_aceita_mainline_unsigned() {
        let k = parse_dpkg_kernels(
            "linux-image-generic\tinstall ok installed\n\
             linux-image-unsigned-generic\tinstall ok installed\n\
             linux-image-unsigned-7.2.6-070206-generic\tinstall ok installed\n",
        );
        assert_eq!(k.len(), 1);
        assert_eq!(k[0].version, "7.2.6-070206-generic");
        assert_eq!(k[0].package, "linux-image-unsigned-7.2.6-070206-generic");
    }

    #[test]
    fn dpkg_reconhece_os_kernels_modificados_pelo_nome() {
        let k = parse_dpkg_kernels(
            "linux-image-6.12.1-x64v3-xanmod1\tinstall ok installed\nlinux-image-6.17.5-1-liquorix-amd64\tinstall ok installed\n",
        );
        let kind = |p: &str| k.iter().find(|e| e.package.contains(p)).unwrap().kind.clone();
        assert_eq!(kind("xanmod"), "XanMod");
        assert_eq!(kind("liquorix"), "Liquorix");
    }

    #[test]
    fn dpkg_kernel_do_proprio_debian_e_rt() {
        let k = parse_dpkg_kernels(
            "linux-image-6.12.57+deb13-amd64\tinstall ok installed\nlinux-image-6.12.57+deb13-rt-amd64\tinstall ok installed\nlinux-image-6.12.57+deb13-cloud-amd64\tinstall ok installed\n",
        );
        let kind = |p: &str| k.iter().find(|e| e.package.ends_with(p)).unwrap().kind.clone();
        assert_eq!(kind("deb13-amd64"), "Debian");
        assert_eq!(kind("rt-amd64"), "Realtime");
        assert_eq!(kind("cloud-amd64"), "Cloud");
    }

    #[test]
    fn dpkg_tipos() {
        let k = parse_dpkg_kernels(
            "linux-image-6.8.0-31-generic\tinstall ok installed\nlinux-image-6.8.0-31-lowlatency\tinstall ok installed\n\
             linux-image-6.8.0-31-azure\tinstall ok installed\nlinux-image-6.8.0-31-cloud-amd64\tinstall ok installed\n",
        );
        let kind = |v: &str| k.iter().find(|e| e.package.ends_with(v)).unwrap().kind.clone();
        assert_eq!(kind("generic"), "Generic");
        assert_eq!(kind("lowlatency"), "Low Latency");
        assert_eq!(kind("azure"), "Kernel");
        assert_eq!(kind("cloud-amd64"), "Cloud");
    }

    #[test]
    fn debian_pacotes_da_versao_so_dela() {
        let names = strs(&[
            "linux-image-7.0.0-38-generic", "linux-modules-7.0.0-38-generic", "linux-headers-7.0.0-38-generic",
            "linux-headers-7.0.0-38", "linux-image-7.0.0-38-generic-64k", "linux-image-7.0.0-34-generic",
        ]);
        let got = debian_packages_of("7.0.0-38-generic", &names);
        assert!(got.contains(&"linux-image-7.0.0-38-generic".to_string()));
        assert!(got.contains(&"linux-headers-7.0.0-38".to_string()), "leva o headers comum");
        assert!(!got.contains(&"linux-image-7.0.0-38-generic-64k".to_string()), "não leva o vizinho");
        assert!(!got.contains(&"linux-image-7.0.0-34-generic".to_string()));
    }

    #[test]
    fn debian_prefixo_de_outra_versao_nao_leva_o_vizinho() {
        let names = strs(&["linux-image-6.12.1-x64v3-xanmod1", "linux-image-6.12.1-x64v3-xanmod10"]);
        assert_eq!(debian_packages_of("6.12.1-x64v3-xanmod1", &names), ["linux-image-6.12.1-x64v3-xanmod1"]);
    }

    #[test]
    fn debian_headers_comum_fica_se_outro_sabor_depende() {
        let names = strs(&[
            "linux-image-7.0.0-38-generic", "linux-image-7.0.0-38-lowlatency", "linux-headers-7.0.0-38",
            "linux-headers-7.0.0-38-lowlatency",
        ]);
        let got = debian_packages_of("7.0.0-38-generic", &names);
        assert!(!got.contains(&"linux-headers-7.0.0-38".to_string()));
    }

    #[test]
    fn debian_sem_pacote_da_versao_devolve_vazio() {
        assert!(debian_packages_of("1.2.3-4-x", &strs(&["bash", "linux-image-9.9.9-1-y"])).is_empty());
    }

    // ---- arch

    #[test]
    fn arch_reconhece_kernels_de_repositorio_e_de_aur() {
        for ok in ["linux", "linux-lts", "linux-zen", "linux-hardened", "linux-rt", "linux-rt-lts", "linux-zen-lts", "linux-xanmod", "linux-cachyos", "linux-pika", "linux-clear"] {
            assert!(is_arch_kernel_package(ok), "{ok}");
        }
    }

    #[test]
    fn arch_rejeita_o_que_nao_e_kernel() {
        for no in ["linux-firmware", "linux-firmware-nvidia", "linux-headers", "linux-zen-headers", "linux-api-headers", "linux-docs", "linux-tools", "linux-perf", "bash", "linuxptp", "linux-"] {
            assert!(!is_arch_kernel_package(no), "{no}");
        }
    }

    #[test]
    fn arch_lista_ordenada_por_versao_e_com_tipos() {
        let k = parse_pacman_kernels("linux 6.9.9.arch1-1\nlinux-lts 6.6.30-1\nlinux-zen 6.9.10.zen1-1\nlinux-firmware 20240101-1\nbash 5.2-1\n");
        let pk: Vec<&str> = k.iter().map(|e| e.package.as_str()).collect();
        assert_eq!(pk, ["linux-zen", "linux", "linux-lts"], "6.9.10 vem antes de 6.9.9");
        assert_eq!(k[0].kind, "Zen");
        assert_eq!(k[1].kind, "Arch (default)");
        assert_eq!(k[2].kind, "LTS");
    }

    #[test]
    fn arch_linhas_malformadas_nao_estouram() {
        assert!(parse_pacman_kernels("linux\nlinux 1 2\n\n").is_empty());
    }

    #[test]
    fn arch_running_com_ponto_ou_hifen() {
        assert!(kernel_matches_running("6.11.3.arch1-1", "6.11.3-arch1-1"));
        assert!(!kernel_matches_running("6.11.5.arch1-1", "6.11.5-arch1-10"));
        assert!(!kernel_matches_running("6.11.5.arch1-10", "6.11.5-arch1-1"));
    }

    #[test]
    fn arch_busca_aceita_nomes_de_aur() {
        let out = "extra/linux-zen 6.9-1\n    The Linux ZEN kernel\nextra/linux-firmware 2024-1\n    Firmware\naur/linux-cachyos 6.9-1\n    x\ncore/linux-headers 6.9-1\n";
        assert_eq!(parse_available_arch(out), ["linux-cachyos", "linux-zen"]);
    }

    #[test]
    fn debian_busca() {
        let out = "linux-image-6.8.0-31-generic - Signed kernel image generic\nlinux-image-6.8.0-31-generic-dbgsym - x\nlinux-image-unsigned-6.8.0-31-generic - y\n";
        let got = parse_available_debian(out);
        assert!(got.contains(&"linux-image-6.8.0-31-generic".to_string()));
        assert!(!got.iter().any(|n| n.contains("dbgsym")));
    }

    fn kernel(package: &str, version: &str) -> KernelEntry {
        KernelEntry { package: package.to_owned(), version: version.to_owned(), kind: "Kernel".to_owned() }
    }

    #[test]
    fn instalar_esconde_kernel_ja_instalado_no_fedora() {
        // O dnf5 lista até a versão instalada como "available"; `kernel` e `kernel-core`
        // são o mesmo build e os dois têm que sair.
        let installed = [kernel("kernel-core", "7.3.6-300.fc45.x86_64")];
        let available = vec![
            "kernel-7.3.6-300.fc45.x86_64".to_string(),
            "kernel-core-7.3.6-300.fc45.x86_64".to_string(),
            "kernel-core-7.2.11-300.fc45.x86_64".to_string(),
        ];
        assert_eq!(hide_installed(Backend::Fedora, available, &installed), ["kernel-core-7.2.11-300.fc45.x86_64"]);
    }

    #[test]
    fn instalar_esconde_kernel_ja_instalado_no_debian() {
        let installed = [kernel("linux-image-6.8.0-31-generic", "6.8.0-31-generic")];
        let available = vec![
            "linux-image-6.8.0-31-generic".to_string(),
            "linux-image-unsigned-6.8.0-31-generic".to_string(),
            "linux-image-6.8.0-32-generic".to_string(),
        ];
        assert_eq!(hide_installed(Backend::Debian, available, &installed), ["linux-image-6.8.0-32-generic"]);
    }

    #[test]
    fn instalar_esconde_kernel_ja_instalado_no_arch() {
        let installed = [kernel("linux-zen", "6.17.9.arch1-1")];
        let available = vec!["linux".to_string(), "linux-zen".to_string(), "linux-lts".to_string()];
        assert_eq!(hide_installed(Backend::Arch, available, &installed), ["linux", "linux-lts"]);
    }

    // ---- kernel em execução

    #[test]
    fn running_igual_e_diferente() {
        assert!(kernel_matches_running("6.12.9-300.fc41.x86_64", "6.12.9-300.fc41.x86_64"));
        assert!(!kernel_matches_running("6.12.9-300.fc41.x86_64", "6.12.10-300.fc41.x86_64"));
        assert!(!kernel_matches_running("6.11.5-1", "6.11.5-10"));
        assert!(kernel_matches_running("6.12.9-300.fc41", "6.12.9-300.fc41.x86_64"));
        assert!(!kernel_matches_running("6.12.9-300.fc41.x86_64", ""));
    }

    // ---- regras de remoção

    #[test]
    fn nao_remove_o_kernel_em_execucao() {
        let all = many(&["6.12.9-1.fc41.x86_64", "6.11.1-1.fc41.x86_64", "6.10.1-1.fc41.x86_64"]);
        let v = check_kernel_removal(&all[0], "6.12.9-1.fc41.x86_64", None, &all);
        assert!(!v.allowed);
        assert!(v.reason.contains("running right now"));
    }

    #[test]
    fn running_desconhecido_bloqueia_tudo() {
        let all = many(&["6.12.9-1.fc41.x86_64", "6.11.1-1.fc41.x86_64", "6.10.1-1.fc41.x86_64"]);
        for e in &all {
            assert!(!check_kernel_removal(e, "", None, &all).allowed);
        }
    }

    #[test]
    fn nao_remove_o_padrao_do_bootloader() {
        let all = many(&["6.12.9-1.fc41.x86_64", "6.11.1-1.fc41.x86_64", "6.10.1-1.fc41.x86_64"]);
        let v = check_kernel_removal(&all[1], "6.12.9-1.fc41.x86_64", Some("6.11.1-1.fc41.x86_64"), &all);
        assert!(!v.allowed);
        assert!(v.reason.contains("bootloader"));
        assert!(check_kernel_removal(&all[1], "6.12.9-1.fc41.x86_64", None, &all).allowed);
    }

    #[test]
    fn precisa_sobrar_ao_menos_dois() {
        let two = many(&["6.12.9-1.fc41.x86_64", "6.11.1-1.fc41.x86_64"]);
        assert!(!check_kernel_removal(&two[1], "6.12.9-1.fc41.x86_64", None, &two).allowed);
        let three = many(&["6.12.9-1.fc41.x86_64", "6.11.1-1.fc41.x86_64", "6.10.1-1.fc41.x86_64"]);
        assert!(check_kernel_removal(&three[2], "6.12.9-1.fc41.x86_64", None, &three).allowed);
    }

    #[test]
    fn entrada_fora_da_varredura_conta_como_sobrevivente() {
        let installed = many(&["6.12.9-1.fc41.x86_64", "6.11.1-1.fc41.x86_64"]);
        assert!(check_kernel_removal(&entry("6.9.1-1.fc41.x86_64"), "6.12.9-1.fc41.x86_64", None, &installed).allowed);
    }

    #[test]
    fn arch_nao_remove_o_padrao_mesmo_com_formato_diferente() {
        let mk = |p: &str, v: &str| KernelEntry { version: v.into(), kind: "Zen".into(), package: p.into() };
        let all = vec![mk("linux", "6.11.3.arch1-1"), mk("linux-zen", "6.11.3.zen1-1"), mk("linux-lts", "6.6.30-1")];
        let v = check_kernel_removal(&all[2], "6.11.3-arch1-1", Some("6.6.30-1"), &all);
        assert!(!v.allowed);
    }

    // ---- conferência pós-remoção

    #[test]
    fn remocao_confirmada_quando_o_kernel_saiu() {
        let r = confirm_removal(&entry("6.10.1-1.fc41.x86_64"), &strs(&["kernel-core-6.10.1-1.fc41.x86_64"]), Ok(many(&["6.12.9-1.fc41.x86_64"])), CommandResult::new(0, "feito"));
        assert!(r.success());
    }

    #[test]
    fn sucesso_falso_do_dnf_e_pego_pela_versao() {
        let r = confirm_removal(&entry("6.10.1-1.fc41.x86_64"), &[], Ok(many(&["6.12.9-1.fc41.x86_64", "6.10.1-1.fc41.x86_64"])), CommandResult::new(0, "No packages marked for removal."));
        assert!(!r.success());
        assert!(r.output.contains("is still installed"));
    }

    #[test]
    fn debian_sucesso_falso_e_pego_pelo_nome_do_pacote() {
        let alvo = KernelEntry { version: "6.8.0-31-generic".into(), kind: "Generic".into(), package: "linux-image-6.8.0-31-generic".into() };
        let r = confirm_removal(&alvo, &strs(&["linux-image-6.8.0-31-generic"]), Ok(vec![alvo.clone()]), CommandResult::new(0, ""));
        assert!(!r.success());
        assert!(r.output.contains("still installed: linux-image-6.8.0-31-generic"));
    }

    #[test]
    fn debian_variantes_da_mesma_versao_nao_dao_falso_positivo() {
        let alvo = KernelEntry { version: "6.1.0-13".into(), kind: "Generic".into(), package: "linux-image-6.1.0-13-generic".into() };
        let outra = KernelEntry { version: "6.1.0-13".into(), kind: "Low Latency".into(), package: "linux-image-6.1.0-13-lowlatency".into() };
        let r = confirm_removal(&alvo, &strs(&["linux-image-6.1.0-13-generic"]), Ok(vec![outra]), CommandResult::new(0, ""));
        assert!(r.success());
    }

    #[test]
    fn outro_kernel_do_fedora_nao_acusa_falso_positivo() {
        assert!(confirm_removal(&entry("6.10.1-1.fc41.x86_64"), &[], Ok(many(&["6.12.9-1.fc41.x86_64"])), CommandResult::new(0, "")).success());
    }

    #[test]
    fn releitura_falha_mantem_sucesso_e_avisa() {
        let r = confirm_removal(&entry("6.10.1-1.fc41.x86_64"), &[], Err("rpm falhou".into()), CommandResult::new(0, "ok"));
        assert!(r.success());
        assert!(r.output.contains("could not re-read"));
    }

    #[test]
    fn candidatos_fedora() {
        let rpm = "kernel-core-6.12.9-1.fc41.x86_64\nkernel-modules-6.12.9-1.fc41.x86_64\nkernel-core-6.11.1-1.fc41.x86_64\nbash-6.12.9-1.fc41.x86_64\n";
        assert_eq!(removal_candidates(rpm, "6.12.9-1.fc41.x86_64"), ["kernel-core-6.12.9-1.fc41.x86_64", "kernel-modules-6.12.9-1.fc41.x86_64"]);
    }

    // ---- filtro

    fn blocked(names: &[&str]) -> Vec<String> {
        let owned = strs(names);
        let kept = filter_blocked(&owned);
        names.iter().filter(|n| !kept.iter().any(|k| k.as_str() == **n)).map(|s| s.to_string()).collect()
    }

    #[test]
    fn kernels_validos_passam() {
        let validos = [
            "linux", "linux-lts", "linux-zen", "linux-hardened", "linux-rt", "linux-rt-lts", "linux-zen-lts", "linux-xanmod",
            "linux-cachyos", "kernel", "kernel-core", "kernel-rt", "kernel-uek", "kernel-lt", "kernel-cachyos", "kernel-longterm",
            "linux-image-6.8.0-31-generic", "linux-image-6.8.0-31-rt", "linux-image-6.8.0-31-oem", "linux-image-7.3.0-1003-azure-fde",
            "linux-image-unsigned-6.8.0-31-generic",
        ];
        assert!(blocked(&validos).is_empty());
    }

    #[test]
    fn auxiliares_sao_bloqueados() {
        for name in [
            "kernel-devel", "kernel-headers", "kernel-tools", "kernel-debug", "kernel-modules", "kernel-modules-extra", "kernel-rescue",
            "kernel-doc", "kernel-dbg", "kernel-firmware", "kernel-cross-headers", "linux-headers-generic", "linux-tools-common",
            "linux-firmware", "linux-docs", "linux-image-6.8.0-31-generic-dbgsym", "linux-perf", "linux-api-headers", "linux-lts-docs",
        ] {
            assert_eq!(blocked(&[name]), [name], "{name} devia ser bloqueado");
        }
    }

    #[test]
    fn palavra_bloqueada_so_vale_como_token_inteiro() {
        assert!(blocked(&["linux-rapid", "linux-docker", "linux-docview", "kernel-apix"]).is_empty());
        assert!(blocked(&["kernel-core-6.12.10-300.fc41.x86_64"]).is_empty());
        assert_eq!(blocked(&["kernel-devel-6.12.10-300.fc41.x86_64"]).len(), 1);
    }

    #[test]
    fn filtro_remove_duplicatas_e_ordena() {
        assert_eq!(filter_blocked(&strs(&["kernel-b", "kernel-a", "kernel-b"])), ["kernel-a", "kernel-b"]);
        assert!(filter_blocked(&[]).is_empty());
    }

    #[test]
    fn fedora_busca_descarta_progresso_do_dnf_e_src() {
        let saida = "Atualizando e carregando repositórios...\nkernel-core-6.12.9-1.fc41.x86_64\nkernel-6.12.9-1.fc41.src\nkernel-devel-6.12.9-1.fc41.x86_64\nkernel-core-6.12.9-1.fc41.x86_64\n";
        assert_eq!(parse_available_fedora(saida), ["kernel-core-6.12.9-1.fc41.x86_64"]);
        assert!(FEDORA_KERNEL_NAMES.contains(&"kernel-longterm") && FEDORA_KERNEL_NAMES.contains(&"kernel-vanilla*"));
    }

    // ---- kernel padrão: Fedora e Debian

    #[test]
    fn fedora_default_ignora_avisos() {
        assert_eq!(parse_default_fedora("aviso\n/boot/vmlinuz-6.12.9-300.fc41.x86_64\n").as_deref(), Some("6.12.9-300.fc41.x86_64"));
        assert_eq!(parse_default_fedora("nada"), None);
        assert_eq!(parse_default_fedora("/boot/vmlinuz-"), None);
    }

    #[test]
    fn debian_default_do_grubenv() {
        assert_eq!(parse_default_debian("saved_entry=Advanced options for Ubuntu>Ubuntu, with Linux 6.8.0-31-generic\n").as_deref(), Some("6.8.0-31-generic"));
        assert_eq!(parse_default_debian("saved_entry=Ubuntu\n").as_deref(), Some("Ubuntu"));
        assert_eq!(parse_default_debian("outra=coisa\n"), None);
        assert_eq!(parse_default_debian("saved_entry=\n"), None);
    }

    #[test]
    fn grub_x_systemd_boot_no_fedora() {
        let so_grub = |p: &str| p == "/boot/grub2";
        let so_sd = |p: &str| p == "/boot/loader/entries";
        let efi = |p: &str| p == "/boot/efi/EFI/fedora" || p == "/boot/loader/entries";
        assert!(fedora_uses_grub(so_grub));
        assert!(!fedora_uses_grub(so_sd));
        assert!(!fedora_uses_grub(|_| false));
        assert!(fedora_uses_grub(efi), "BLS do Fedora tem entries E GRUB: continua sendo GRUB");
    }

    // ---- kernel padrão: bootloaders do Arch

    #[test]
    fn arch_grub_com_versao_fixa() {
        let fs = FakeFs::default().with("/etc/default/grub", "GRUB_TIMEOUT=5\nGRUB_DEFAULT=\"Arch Linux, with Linux 6.11.3-arch1-1\"\n");
        assert_eq!(default_arch(&fs), (Some("grub"), Some("6.11.3-arch1-1".into())));
    }

    #[test]
    fn arch_grub_saved_nao_e_resolvido() {
        let fs = FakeFs::default().with("/etc/default/grub", "GRUB_DEFAULT=saved\n");
        assert_eq!(default_arch(&fs), (Some("grub"), None));
    }

    #[test]
    fn arch_systemd_boot_com_uma_entrada() {
        let fs = FakeFs::default()
            .with("/boot/loader/loader.conf", "timeout 3\ndefault arch-linux.conf\n")
            .with("/boot/loader/entries/arch-linux.conf", "title Arch\nversion 6.11.3-arch1-1\n")
            .with("/boot/loader/entries/arch-lts.conf", "title LTS\nversion 6.6.30-1\n");
        assert_eq!(default_arch(&fs), (Some("systemd-boot"), Some("6.11.3-arch1-1".into())));
    }

    #[test]
    fn arch_systemd_boot_glob_ambiguo_nao_adivinha() {
        let fs = FakeFs::default()
            .with("/boot/loader/loader.conf", "default arch-*\n")
            .with("/boot/loader/entries/arch-a.conf", "version 6.11.3-arch1-1\n")
            .with("/boot/loader/entries/arch-b.conf", "version 6.6.30-1\n");
        assert_eq!(default_arch(&fs), (Some("systemd-boot"), None));
    }

    #[test]
    fn arch_systemd_boot_entrada_sem_version_usa_o_nome_do_arquivo() {
        let fs = FakeFs::default()
            .with("/boot/loader/loader.conf", "default abc123-6.11.3-arch1-1-1.conf\n")
            .with("/boot/loader/entries/abc123-6.11.3-arch1-1-1.conf", "title Arch\n");
        assert_eq!(default_arch(&fs).1.as_deref(), Some("6.11.3-arch1-1"));
    }

    #[test]
    fn arch_limine_tira_a_extensao_efi() {
        let fs = FakeFs::default().with("/boot/limine/limine.conf", "timeout: 5\ndefault_path: boot():/limine-6.11.3.efi\n");
        assert_eq!(default_arch(&fs), (Some("limine"), Some("6.11.3".into())));
    }

    #[test]
    fn arch_refind() {
        let fs = FakeFs::default().with("/boot/efi/loader.conf", "default 6.11.3-arch1-1\n");
        assert_eq!(default_arch(&fs), (Some("refind"), Some("6.11.3-arch1-1".into())));
    }

    #[test]
    fn arch_sem_bootloader_reconhecido() {
        assert_eq!(default_arch(&FakeFs::default()), (None, None));
    }

    #[test]
    fn arch_systemd_boot_ganha_de_grub_sobrando() {
        let fs = FakeFs::default().with("/boot/loader/loader.conf", "default x.conf\n").with("/etc/default/grub", "GRUB_DEFAULT=0\n");
        assert_eq!(detect_bootloader(&fs), Some("systemd-boot"));
    }

    #[test]
    fn config_chave_com_tres_separadores_e_sem_falso_casamento() {
        let l = strs(&["# default nao", "timeout: 5", "default=arch.conf"]);
        assert_eq!(value_of_config(&l, "default").as_deref(), Some("arch.conf"));
        assert_eq!(value_of_config(&strs(&["timeout: 5"]), "default"), None);
        assert_eq!(value_of_config(&strs(&["default_path: 'x y'"]), "default_path").as_deref(), Some("x y"));
    }

    #[test]
    fn fnmatch_basico() {
        assert!(fnmatch("arch-linux.conf", "arch-*"));
        assert!(fnmatch("arch-linux.conf", "arch-linux.conf"));
        assert!(fnmatch("a.conf", "?.conf"));
        assert!(!fnmatch("b-linux.conf", "arch-*"));
        assert!(fnmatch("x", "*"));
    }

    // ---- capacidades

    #[test]
    fn capacidades_por_backend() {
        assert!(backend_capabilities(Backend::Fedora).set_default);
        assert!(backend_capabilities(Backend::Debian).set_default);
        let arch = backend_capabilities(Backend::Arch);
        assert!(!arch.set_default && !arch.default_kernel && arch.remove);
        assert!(!backend_capabilities(Backend::Atomic).installed_list);
        assert!(!backend_capabilities(Backend::Unknown).unsupported_reason.is_empty());
    }

    #[test]
    fn sem_pkexec_desliga_so_o_privilegiado() {
        let fedora = capabilities(Backend::Fedora, false);
        assert!(fedora.installed_list && fedora.search_install);
        assert!(!fedora.set_default && !fedora.remove && !fedora.check_updates && !fedora.download_updates);
        assert!(!fedora.default_kernel && fedora.extra_kernels.is_empty());
        assert!(!fedora.privileged_reason.is_empty());
        // No Arch a leitura do padrão é por arquivo e continua valendo.
        assert!(capabilities(Backend::Arch, false).default_kernel == backend_capabilities(Backend::Arch).default_kernel);
        // Com pkexec nada muda.
        assert_eq!(capabilities(Backend::Debian, true), backend_capabilities(Backend::Debian));
        // Sem backend suportado, a falta de pkexec não vira o motivo.
        assert!(capabilities(Backend::Atomic, false).privileged_reason.is_empty());
    }

    #[test]
    fn so_o_arch_atualiza_junto() {
        assert!(download_installs_too(Backend::Arch));
        assert!(!download_installs_too(Backend::Fedora) && !download_installs_too(Backend::Debian));
    }

    // ---- apt: lock

    #[test]
    fn apt_ganha_espera_pelo_lock_so_quando_escreve() {
        assert_eq!(with_apt_lock_wait("apt-get install -y x"), "apt-get -o DPkg::Lock::Timeout=45 install -y x");
        assert_eq!(with_apt_lock_wait("apt-get -y purge a b"), "apt-get -o DPkg::Lock::Timeout=45 -y purge a b");
        assert_eq!(with_apt_lock_wait("apt-get update"), "apt-get update");
        assert_eq!(with_apt_lock_wait("apt-get -s install x"), "apt-get -s install x");
        assert_eq!(with_apt_lock_wait("apt-get -o DPkg::Lock::Timeout=5 install x"), "apt-get -o DPkg::Lock::Timeout=5 install x");
        assert_eq!(with_apt_lock_wait("dnf install -y x"), "dnf install -y x");
    }

    // ---- robustez: nenhuma função que lê texto pode entrar em pânico

    /// Gerador pseudoaleatório simples (determinístico): o teste é reproduzível.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            self.0 >> 33
        }
        fn text(&mut self, max: usize) -> String {
            const PIECES: [&str; 28] = [
                "6", ".", "12", "-", "300", "fc41", "x86_64", "kernel-core", "linux-image-", "\t", "\n", " ", "installed",
                "saved_entry=", "default", "=", ":", "/boot/vmlinuz-", "ç", "ã", "\u{0}", "'", "\"", "%s", "%", "apt-get install",
                "pub", "fpr",
            ];
            let len = (self.next() as usize) % max;
            (0..len).map(|_| PIECES[(self.next() as usize) % PIECES.len()]).collect()
        }
    }

    #[test]
    fn lixo_aleatorio_nunca_causa_panico() {
        let mut rng = Lcg(42);
        for _ in 0..3000 {
            let (a, b) = (rng.text(12), rng.text(12));
            let _ = natural_key(&a);
            let _ = version_for_order(&a);
            let _ = kernel_matches_running(&a, &b);
            let _ = parse_rpm_kernels(&a);
            let _ = parse_dpkg_kernels(&a);
            let _ = parse_pacman_kernels(&a);
            let _ = parse_available_fedora(&a);
            let _ = parse_available_debian(&a);
            let _ = parse_available_arch(&a);
            let _ = parse_default_fedora(&a);
            let _ = parse_default_debian(&a);
            let _ = removal_candidates(&a, &b);
            let _ = is_arch_kernel_package(&a);
            let _ = fnmatch(&a, &b);
            let _ = with_apt_lock_wait(&a);
            let _ = shell_quote(&a);
            let _ = crate::i18n::fill(&a, &[b.clone()]);
            let _ = crate::distro::parse_os_release(&a);
            let _ = crate::distro::Distro::from_os_release(&a, false);
            let _ = value_of_config(&[a.clone(), b.clone()], "default");
            let _ = filter_blocked(&[a.clone(), b.clone()]);
            let _ = format_failure("x (code %d)%s", &CommandResult::new(1, a.clone()));
            let bytes: Vec<u8> = a.bytes().collect();
            let _ = parse_secure_boot(&bytes);
            let _ = parse_dpkg_metapackages(&a);
            let _ = metapackage_blocker(&KernelEntry { version: a.clone(), kind: String::new(), package: b.clone() }, &parse_dpkg_metapackages(&b));
            let _ = redact(&a, Some(&b));
            for backend in [Backend::Fedora, Backend::Debian, Backend::Arch] {
                let _ = describe_package(backend, &a);
                let mut list = vec![a.clone(), b.clone()];
                sort_packages(backend, &mut list);
            }
            let entry = KernelEntry { version: a.clone(), kind: "Kernel".into(), package: b.clone() };
            let installed = vec![entry.clone(), KernelEntry { version: b.clone(), kind: "Kernel".into(), package: a.clone() }];
            let _ = check_kernel_removal(&entry, &b, Some(&a), &installed);
            let _ = confirm_removal(&entry, &[a.clone()], Ok(installed.clone()), CommandResult::new(0, ""));
            let _ = debian_packages_of(&a, &[b.clone(), format!("linux-{a}")]);
            let _ = default_arch(&FakeFs::default().with_cfg(&a, &b));
        }
    }

    // ---- diagnóstico

    #[test]
    fn redacao_tira_credenciais_e_a_pasta_pessoal() {
        let home = Some("/home/rigo");
        assert_eq!(redact("falhou em /home/rigo/.cache/x", home), "falhou em ~/.cache/x");
        assert_eq!(redact("baixando https://usuario:senha123@repo.exemplo/x", home), "baixando https://***@repo.exemplo/x");
        assert!(!redact("password=abc123 e token: xyz789", None).contains("abc123"));
        assert!(!redact("password=abc123 e token: xyz789", None).contains("xyz789"));
        assert!(!redact("Authorization: Bearer abcdefghijklmnop", None).contains("abcdefghij"));
        assert!(!redact("API_KEY=chave-secreta", None).contains("chave-secreta"));
        assert!(!redact("Bearer abcdefghijklmnop", None).contains("abcdefghij"));
        // texto comum não é alterado
        assert_eq!(redact("Erro 404: pacote não encontrado", home), "Erro 404: pacote não encontrado");
        // home vazio ou "/" não pode apagar todas as barras
        assert_eq!(redact("/usr/bin", Some("/")), "/usr/bin");
    }

    #[test]
    fn diagnostico_traz_os_detalhes_da_operacao() {
        let d = build_diagnostic(&Diagnostic {
            operation: "remove kernel",
            app_version: "1.2.3",
            system: "Fedora Linux 45 [fedora]",
            backend: "Fedora",
            status: Some(1),
            message: "Could not remove the kernel (code 1): x",
            output: "Error: sem rede\ntoken=SEGREDO",
            home: None,
        });
        for trecho in ["Frank Core diagnostic", "Version: 1.2.3", "Fedora Linux 45 [fedora] (backend: Fedora)", "Operation: remove kernel", "Exit code: 1", "Could not remove the kernel", "Command output:", "Error: sem rede"] {
            assert!(d.contains(trecho), "faltou {trecho:?}\n{d}");
        }
        assert!(!d.contains("SEGREDO"), "o segredo vazou:\n{d}");
    }

    #[test]
    fn diagnostico_sem_codigo_nem_saida_nao_inventa_nada() {
        let d = build_diagnostic(&Diagnostic { operation: "read installed kernels", app_version: "1", system: "X", backend: "Arch", status: None, message: "falhou", output: "  ", home: None });
        assert!(d.contains("Exit code: not available"));
        assert!(!d.contains("Command output:"));
    }

    #[test]
    fn diagnostico_corta_saida_enorme_mantendo_o_final() {
        let saida = format!("{}FIM-DO-ERRO", "x".repeat(50_000));
        let d = build_diagnostic(&Diagnostic { operation: "o", app_version: "1", system: "X", backend: "Arch", status: Some(2), message: "m", output: &saida, home: None });
        assert!(d.contains("FIM-DO-ERRO") && d.contains("[...cut...]"));
        assert!(d.chars().count() < 21_000);
    }

    // ---- metapacotes

    const DEBIAN_METAS: &str = "linux-image-amd64\tinstall ok installed\tlinux-image-6.12.57+deb13-amd64 (= 6.12.57-1)\n\
        linux-image-6.12.57+deb13-amd64\tinstall ok installed\t\n\
        linux-image-6.12.48+deb13-amd64\tinstall ok installed\t\n\
        linux-image-generic\tinstall ok installed\tlinux-image-6.8.0-31-generic | linux-image-unsigned-6.8.0-31-generic, linux-modules-extra-6.8.0-31-generic\n\
        linux-image-rt-amd64\tdeinstall ok config-files\tlinux-image-6.12.57+deb13-rt-amd64\n";

    fn deb_entry(version: &str) -> KernelEntry {
        KernelEntry { version: version.into(), kind: "Debian".into(), package: format!("linux-image-{version}") }
    }

    #[test]
    fn metapacotes_do_debian_e_do_ubuntu_sao_lidos() {
        let metas = parse_dpkg_metapackages(DEBIAN_METAS);
        let names: Vec<&str> = metas.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["linux-image-amd64", "linux-image-generic"], "versionados e desinstalados ficam de fora");
        assert_eq!(metas[0].targets, ["linux-image-6.12.57+deb13-amd64"]);
        assert_eq!(metas[1].targets, ["linux-image-6.8.0-31-generic", "linux-image-unsigned-6.8.0-31-generic"]);
    }

    #[test]
    fn so_o_kernel_que_o_metapacote_acompanha_e_protegido() {
        let metas = parse_dpkg_metapackages(DEBIAN_METAS);
        let newest = deb_entry("6.12.57+deb13-amd64");
        let older = deb_entry("6.12.48+deb13-amd64");
        let why = metapackage_blocker(&newest, &metas).expect("o mais novo é acompanhado");
        assert!(why.contains("linux-image-amd64") && why.contains("stop receiving new kernels"));
        assert_eq!(metapackage_blocker(&older, &metas), None, "kernel antigo pode sair");
        assert_eq!(metapackage_blocker(&newest, &[]), None);
    }

    #[test]
    fn regra_completa_junta_as_gerais_e_a_dos_metapacotes() {
        let metas = parse_dpkg_metapackages(DEBIAN_METAS);
        let installed = vec![deb_entry("6.12.57+deb13-amd64"), deb_entry("6.12.48+deb13-amd64"), deb_entry("6.1.0-13-amd64")];
        // O mais novo NÃO está em execução: as regras gerais deixam, mas o metapacote bloqueia.
        let v = check_kernel_removal_full(&installed[0], "6.12.48+deb13-amd64", None, &installed, &metas);
        assert!(!v.allowed && v.reason.contains("metapackage"));
        // O mais antigo pode.
        assert!(check_kernel_removal_full(&installed[2], "6.12.48+deb13-amd64", None, &installed, &metas).allowed);
        // A regra geral continua mandando primeiro (kernel em execução).
        let v = check_kernel_removal_full(&installed[1], "6.12.48+deb13-amd64", None, &installed, &metas);
        assert!(!v.allowed && v.reason.contains("running"), "{}", v.reason);
    }

    // ---- Secure Boot e catálogo

    #[test]
    fn secure_boot_le_o_byte_de_valor() {
        assert_eq!(parse_secure_boot(&[7, 0, 0, 0, 1]), Some(true));
        assert_eq!(parse_secure_boot(&[7, 0, 0, 0, 0]), Some(false));
        assert_eq!(parse_secure_boot(&[7, 0, 0, 0, 9]), None);
        assert_eq!(parse_secure_boot(&[1, 2]), None);
        assert_eq!(parse_secure_boot(&[]), None);
    }

    #[test]
    fn aviso_de_secure_boot_nunca_some() {
        for state in [Some(true), Some(false), None] {
            assert!(secure_boot_note(state).contains("Secure Boot"));
        }
        assert!(secure_boot_note(Some(true)).contains("is ON"));
        assert!(secure_boot_note(Some(false)).contains("is off"));
    }

    #[test]
    fn comando_do_kernel_vanilla_e_o_da_pagina_oficial() {
        assert!(VANILLA_STABLE_COMMAND.contains("copr enable @kernel-vanilla/stable"));
        assert!(VANILLA_STABLE_COMMAND.contains("allow_vendor_change=1 upgrade"));
        // O rpm precisa receber `\n` (barra + n), exatamente como na página oficial, e não `\\n`.
        assert!(VANILLA_STABLE_COMMAND.contains("--qf '%{name}\\n'"), "{VANILLA_STABLE_COMMAND}");
        assert!(!VANILLA_STABLE_COMMAND.contains("\\\\n"));
        let ok = std::process::Command::new("bash").arg("-n").arg("-c").arg(VANILLA_STABLE_COMMAND).output().unwrap();
        assert!(ok.status.success());
        // Nunca remove nada.
        assert!(!VANILLA_STABLE_COMMAND.contains("remove"));
    }

    #[test]
    fn catalogo_por_distro() {
        let ids = |b| backend_capabilities(b).extra_kernels.iter().map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(ids(Backend::Debian), [ExtraId::DebianBackports, ExtraId::XanMod, ExtraId::Liquorix]);
        assert_eq!(ids(Backend::Fedora), [ExtraId::CachyOs, ExtraId::VanillaStable]);
        assert_eq!(ids(Backend::Arch), [ExtraId::Zen]);
        assert!(ids(Backend::Atomic).is_empty() && ids(Backend::Unknown).is_empty());
    }

    // ---- texto

    #[test]
    fn aspas_de_shell_como_shlex() {
        assert_eq!(shell_quote("abc-1.2_3"), "abc-1.2_3");
        assert_eq!(shell_quote("kernel*"), "'kernel*'");
        assert_eq!(shell_quote("a'b"), "'a'\"'\"'b'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn falha_corta_a_saida_longa() {
        let r = CommandResult::new(1, "x".repeat(500));
        let msg = format_failure("Could not remove the kernel (code %d)%s", &r);
        assert!(msg.contains("code 1") && msg.ends_with('…') && msg.chars().count() < 260);
        assert_eq!(format_failure("Could not remove the kernel (code %d)%s", &CommandResult::new(2, "")), "Could not remove the kernel (code 2)");
    }
}

/// Sistema de arquivos falso, para testar leituras de /etc sem depender da máquina.
#[cfg(test)]
pub mod fake_fs {
    use super::Fs;
    use std::collections::HashMap;

    #[derive(Default)]
    pub struct FakeFs {
        pub files: HashMap<String, String>,
        pub dirs: Vec<String>,
        /// Arquivos que existem mas não podem ser lidos (permissão).
        pub unreadable: Vec<String>,
    }

    impl FakeFs {
        pub fn with(mut self, path: &str, text: &str) -> Self {
            self.files.insert(path.into(), text.into());
            self
        }

        pub fn with_unreadable(mut self, path: &str) -> Self {
            self.unreadable.push(path.into());
            self
        }

        pub fn with_cfg(mut self, a: &str, b: &str) -> Self {
            for path in ["/etc/default/grub", "/boot/loader/loader.conf", "/boot/efi/loader.conf", "/boot/limine/limine.conf"] {
                self.files.insert(path.into(), format!("{a}\n{b}"));
            }
            self
        }
    }

    impl Fs for FakeFs {
        fn read(&self, path: &str) -> Option<String> {
            self.files.get(path).cloned()
        }
        fn is_file(&self, path: &str) -> bool {
            self.files.contains_key(path) || self.unreadable.iter().any(|p| p == path)
        }
        fn is_dir(&self, path: &str) -> bool {
            self.dirs.iter().any(|d| d == path)
                || self.files.keys().chain(self.unreadable.iter()).any(|f| f.starts_with(&format!("{path}/")))
        }
        fn list(&self, dir: &str) -> Vec<String> {
            let mut out: Vec<String> = self
                .files
                .keys()
                .chain(self.unreadable.iter())
                .filter_map(|f| f.strip_prefix(&format!("{dir}/")).map(str::to_owned))
                .filter(|n| !n.contains('/'))
                .collect();
            out.sort();
            out
        }
    }
}
