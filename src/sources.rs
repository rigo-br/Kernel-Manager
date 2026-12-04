//! De onde os kernels podem vir neste sistema: os repositórios configurados e as fontes
//! alternativas conhecidas (CachyOS, kernel upstream do Fedora Project, XanMod, Liquorix...).
//!
//! Só LÊ arquivos de configuração (`/etc/yum.repos.d`, `/etc/apt`, `/etc/pacman.conf`): não precisa
//! de root, não usa a rede e não chama o gerenciador de pacotes, então nunca trava. Nada é
//! habilitado ou desabilitado. Quando um arquivo existe mas não pode ser lido, o estado é
//! "não verificado", e nunca "ativo" por palpite.

use crate::distro::Backend;
use crate::logic::Fs;

/// Quão confiável é a origem, do ponto de vista de quem usa o sistema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trust {
    /// Repositório da própria distribuição.
    Official,
    /// Outra fonte (um espelho, um repositório de terceiros comum).
    Other,
    /// Fonte externa conhecida por trazer kernels ou pacotes não assinados pela distro (COPR, PPA, XanMod...).
    External,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Active,
    /// Configurado, mas desabilitado.
    Disabled,
    NotDetected,
    /// Não deu para verificar (arquivo ilegível), então nada é afirmado.
    NotVerified,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    pub name: String,
    pub location: String,
    pub trust: Trust,
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AltId {
    CachyOsCopr,
    VanillaCopr,
    XanMod,
    Liquorix,
    /// Repositório oficial `<codinome>-backports` do Debian (kernels mais novos, assinados pelo Debian).
    Backports,
    ArchZen,
    Aur,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alt {
    pub id: AltId,
    pub state: State,
    /// Detalhe curto (nome do auxiliar do AUR, por exemplo). Vazio quando não há.
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// `None` = a configuração de repositórios não pôde ser consultada neste sistema.
    pub repos: Option<Vec<Repo>>,
    /// Alguma configuração existia mas não pôde ser lida: o que não foi achado fica "não verificado".
    pub complete: bool,
    pub alts: Vec<Alt>,
}

impl Report {
    fn unavailable() -> Self {
        Self { repos: None, complete: false, alts: Vec::new() }
    }
}

// ------------------------------------------------------------ leitura

/// Lê todos os arquivos de `dir` que terminam em uma das `extensions`. Devolve (textos, incompleto).
fn read_dir_files(fs: &dyn Fs, dir: &str, extensions: &[&str]) -> (Vec<String>, bool) {
    let mut texts = Vec::new();
    let mut incomplete = false;
    for name in fs.list(dir) {
        if !extensions.iter().any(|e| name.ends_with(e)) {
            continue;
        }
        match fs.read(&format!("{dir}/{name}")) {
            Some(text) => texts.push(text),
            None => incomplete = true,
        }
    }
    (texts, incomplete)
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    let lower = haystack.to_lowercase();
    needles.iter().any(|n| lower.contains(n))
}

/// Oficiais primeiro, depois outras fontes, e as externas por último. A ordem entre repositórios
/// do mesmo tipo é a dos arquivos (a ordenação é estável).
fn sort_repos(repos: &mut [Repo]) {
    repos.sort_by_key(|r| match r.trust {
        Trust::Official => 0,
        Trust::Other => 1,
        Trust::External => 2,
    });
}

/// Estado de uma fonte alternativa a partir dos repositórios achados.
fn alt_state(repos: &[Repo], complete: bool, matches: impl Fn(&Repo) -> bool) -> State {
    if repos.iter().any(|r| r.enabled && matches(r)) {
        State::Active
    } else if repos.iter().any(|r| !r.enabled && matches(r)) {
        State::Disabled
    } else if complete {
        State::NotDetected
    } else {
        State::NotVerified
    }
}

// ------------------------------------------------------------ Fedora

/// Interpreta um arquivo `.repo` (formato ini do dnf).
pub fn parse_repo_file(text: &str) -> Vec<Repo> {
    struct Raw {
        id: String,
        name: String,
        location: String,
        enabled: bool,
    }
    let mut raws: Vec<Raw> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(id) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            raws.push(Raw { id: id.trim().to_owned(), name: String::new(), location: String::new(), enabled: true });
            continue;
        }
        let (Some(current), Some((key, value))) = (raws.last_mut(), line.split_once('=')) else { continue };
        let value = value.trim();
        match key.trim().to_lowercase().as_str() {
            "name" => current.name = value.to_owned(),
            // `enabled` ausente vale 1 no dnf.
            "enabled" => current.enabled = value != "0",
            "baseurl" | "metalink" | "mirrorlist" if current.location.is_empty() => {
                current.location = value.split_whitespace().next().unwrap_or("").to_owned();
            }
            _ => {}
        }
    }
    raws.into_iter()
        .map(|r| {
            let id = r.id.to_lowercase();
            let trust = if id.starts_with("copr:") || r.location.contains("copr.fedorainfracloud.org") {
                Trust::External
            } else if id == "fedora" || id.starts_with("fedora-") || id == "updates" || id.starts_with("updates-") {
                Trust::Official
            } else {
                Trust::Other
            };
            Repo { name: if r.name.is_empty() || r.name.contains('$') { r.id.clone() } else { r.name.clone() }, location: if r.location.is_empty() { r.id } else { r.location }, trust, enabled: r.enabled }
        })
        .collect()
}

fn scan_fedora(fs: &dyn Fs) -> Report {
    let dirs = ["/etc/yum.repos.d", "/etc/dnf/repos.d"];
    if !dirs.iter().any(|d| fs.is_dir(d)) {
        return Report::unavailable();
    }
    let mut repos = Vec::new();
    let mut complete = true;
    for dir in dirs {
        let (texts, incomplete) = read_dir_files(fs, dir, &[".repo"]);
        complete &= !incomplete;
        for text in texts {
            repos.extend(parse_repo_file(&text));
        }
    }
    let key = |r: &Repo| format!("{} {}", r.name, r.location);
    let alts = vec![
        Alt { id: AltId::CachyOsCopr, state: alt_state(&repos, complete, |r| contains_any(&key(r), &["kernel-cachyos"])), detail: String::new() },
        Alt {
            id: AltId::VanillaCopr,
            state: alt_state(&repos, complete, |r| contains_any(&key(r), &["kernel-vanilla"]) && contains_any(&key(r), &["stable"])),
            detail: String::new(),
        },
    ];
    sort_repos(&mut repos);
    Report { repos: Some(repos), complete, alts }
}

// ------------------------------------------------------------ Debian / Ubuntu

const DEBIAN_OFFICIAL_HOSTS: [&str; 6] = ["ubuntu.com", "debian.org", "linuxmint.com", "pop-os.org", "kali.org", "raspberrypi.com"];
const DEBIAN_EXTERNAL_HOSTS: [&str; 4] = ["launchpadcontent.net", "ppa.launchpad.net", "xanmod.org", "liquorix.net"];

fn host_of(uri: &str) -> String {
    let rest = uri.split_once("://").map(|(_, r)| r).unwrap_or(uri);
    rest.split('/').next().unwrap_or("").split('@').last().unwrap_or("").split(':').next().unwrap_or("").to_lowercase()
}

fn host_matches(host: &str, domains: &[&str]) -> bool {
    domains.iter().any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

fn debian_trust(uri: &str) -> Trust {
    let host = host_of(uri);
    if host_matches(&host, &DEBIAN_EXTERNAL_HOSTS) {
        Trust::External
    } else if host_matches(&host, &DEBIAN_OFFICIAL_HOSTS) {
        Trust::Official
    } else {
        Trust::Other
    }
}

fn debian_repo(uri: &str, detail: &str, enabled: bool) -> Repo {
    Repo { name: uri.trim_end_matches('/').to_owned(), location: detail.to_owned(), trust: debian_trust(uri), enabled }
}

/// Interpreta um `sources.list` / `*.list` (uma linha por repositório).
pub fn parse_apt_list(text: &str) -> Vec<Repo> {
    let mut repos = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || !line.starts_with("deb ") && !line.starts_with("deb\t") {
            continue; // `deb-src` não traz kernel
        }
        let mut rest = line[3..].trim_start().to_owned();
        if rest.starts_with('[') {
            match rest.find(']') {
                Some(end) => rest = rest[end + 1..].trim_start().to_owned(),
                None => continue,
            }
        }
        let parts: Vec<&str> = rest.split_whitespace().collect();
        if parts.len() < 2 {
            continue;
        }
        repos.push(debian_repo(parts[0], &parts[1..].join(" "), true));
    }
    repos
}

/// Interpreta um arquivo deb822 (`*.sources`): parágrafos separados por linha em branco.
pub fn parse_apt_sources(text: &str) -> Vec<Repo> {
    let mut repos = Vec::new();
    for paragraph in text.split("\n\n") {
        let (mut types, mut uris, mut suites, mut comps, mut enabled) = (String::new(), String::new(), String::new(), String::new(), true);
        for line in paragraph.lines() {
            if line.trim_start().starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once(':') else { continue };
            let value = value.trim().to_owned();
            match key.trim().to_lowercase().as_str() {
                "types" => types = value,
                "uris" => uris = value,
                "suites" => suites = value,
                "components" => comps = value,
                "enabled" => enabled = !matches!(value.to_lowercase().as_str(), "no" | "false" | "0"),
                _ => {}
            }
        }
        if !types.split_whitespace().any(|t| t == "deb") {
            continue;
        }
        let detail = format!("{suites} {comps}").trim().to_owned();
        for uri in uris.split_whitespace() {
            repos.push(debian_repo(uri, &detail, enabled));
        }
    }
    repos
}

fn scan_debian(fs: &dyn Fs, debian_proper: bool) -> Report {
    if !fs.is_dir("/etc/apt") {
        return Report::unavailable();
    }
    let mut repos = Vec::new();
    let mut complete = true;
    if fs.is_file("/etc/apt/sources.list") {
        match fs.read("/etc/apt/sources.list") {
            Some(text) => repos.extend(parse_apt_list(&text)),
            None => complete = false,
        }
    }
    let (lists, bad_lists) = read_dir_files(fs, "/etc/apt/sources.list.d", &[".list"]);
    let (sources, bad_sources) = read_dir_files(fs, "/etc/apt/sources.list.d", &[".sources"]);
    complete &= !bad_lists && !bad_sources;
    for text in lists {
        repos.extend(parse_apt_list(&text));
    }
    for text in sources {
        repos.extend(parse_apt_sources(&text));
    }
    let mut alts = Vec::new();
    // O backports só é uma fonte de kernel no Debian estável; no Ubuntu e derivadas não aparece.
    if debian_proper {
        alts.push(Alt {
            id: AltId::Backports,
            state: alt_state(&repos, complete, |r| host_matches(&host_of(&r.name), &["debian.org"]) && r.location.contains("-backports")),
            detail: String::new(),
        });
    }
    alts.extend(vec![
        Alt { id: AltId::XanMod, state: alt_state(&repos, complete, |r| host_matches(&host_of(&r.name), &["xanmod.org"])), detail: String::new() },
        Alt { id: AltId::Liquorix, state: alt_state(&repos, complete, |r| host_matches(&host_of(&r.name), &["liquorix.net"])), detail: String::new() },
    ]);
    sort_repos(&mut repos);
    Report { repos: Some(repos), complete, alts }
}

// ------------------------------------------------------------ Arch

const ARCH_OFFICIAL: [&str; 7] = ["core", "extra", "multilib", "core-testing", "extra-testing", "multilib-testing", "testing"];
const AUR_HELPERS: [&str; 5] = ["yay", "paru", "trizen", "pikaur", "aura"];

/// Interpreta o `pacman.conf`: cada seção (exceto `[options]`) é um repositório habilitado.
pub fn parse_pacman_conf(text: &str) -> Vec<Repo> {
    let mut repos: Vec<Repo> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(id) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let id = id.trim();
            if id.eq_ignore_ascii_case("options") {
                repos.push(Repo { name: String::new(), location: String::new(), trust: Trust::Other, enabled: false });
                continue;
            }
            let trust = if ARCH_OFFICIAL.contains(&id) { Trust::Official } else { Trust::Other };
            repos.push(Repo { name: id.to_owned(), location: String::new(), trust, enabled: true });
            continue;
        }
        let (Some(current), Some((key, value))) = (repos.last_mut(), line.split_once('=')) else { continue };
        if current.name.is_empty() {
            continue; // dentro de [options]
        }
        if matches!(key.trim(), "Server" | "Include") && current.location.is_empty() {
            current.location = value.trim().to_owned();
        }
    }
    repos.into_iter().filter(|r| !r.name.is_empty()).collect()
}

fn scan_arch(fs: &dyn Fs, has_binary: &dyn Fn(&str) -> bool) -> Report {
    if !fs.is_file("/etc/pacman.conf") {
        return Report::unavailable();
    }
    let Some(text) = fs.read("/etc/pacman.conf") else {
        // Existe mas não dá para ler: nada é afirmado.
        return Report {
            repos: None,
            complete: false,
            alts: vec![Alt { id: AltId::ArchZen, state: State::NotVerified, detail: String::new() }, aur_alt(has_binary)],
        };
    };
    let repos = parse_pacman_conf(&text);
    // linux-zen vem do repositório oficial [extra]; sem ele não há de onde instalar.
    let zen = alt_state(&repos, true, |r| r.name == "extra");
    Report { alts: vec![Alt { id: AltId::ArchZen, state: zen, detail: String::new() }, aur_alt(has_binary)], repos: Some(repos), complete: true }
}

/// O AUR não é um repositório do pacman (pacotes são compilados localmente), então só dá para
/// saber se existe um auxiliar instalado — e é só isso que é afirmado.
fn aur_alt(has_binary: &dyn Fn(&str) -> bool) -> Alt {
    match AUR_HELPERS.iter().find(|h| has_binary(h)) {
        Some(helper) => Alt { id: AltId::Aur, state: State::Active, detail: (*helper).to_owned() },
        None => Alt { id: AltId::Aur, state: State::NotDetected, detail: String::new() },
    }
}

// ------------------------------------------------------------ entrada

#[cfg(test)]
pub fn scan(backend: Backend, fs: &dyn Fs, has_binary: &dyn Fn(&str) -> bool) -> Report {
    scan_for(backend, fs, has_binary, false)
}

/// `debian_proper`: é o Debian estável (e não o Ubuntu ou derivada), então o backports conta como fonte.
pub fn scan_for(backend: Backend, fs: &dyn Fs, has_binary: &dyn Fn(&str) -> bool, debian_proper: bool) -> Report {
    match backend {
        Backend::Fedora => scan_fedora(fs),
        Backend::Debian => scan_debian(fs, debian_proper),
        Backend::Arch => scan_arch(fs, has_binary),
        // Imutável ou desconhecida: a interface explica por que não há o que listar.
        Backend::Atomic | Backend::Unknown => Report::unavailable(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logic::fake_fs::FakeFs;

    fn no_binaries(_: &str) -> bool {
        false
    }

    const FEDORA_MAIN: &str = "[fedora]\nname=Fedora $releasever - $basearch\nmetalink=https://mirrors.fedoraproject.org/metalink?repo=fedora-$releasever&arch=$basearch\nenabled=1\n\n[fedora-debuginfo]\nname=Fedora - Debug\nenabled=0\n\n[updates]\nname=Fedora Updates\nmetalink=https://mirrors.fedoraproject.org/metalink?repo=updates-released\n";
    const CACHY_COPR: &str = "[copr:copr.fedorainfracloud.org:bieszczaders:kernel-cachyos]\nname=Copr repo for kernel-cachyos owned by bieszczaders\nbaseurl=https://download.copr.fedorainfracloud.org/results/bieszczaders/kernel-cachyos/fedora-$releasever-$basearch/\nenabled=1\n";
    const VANILLA_COPR: &str = "[copr:copr.fedorainfracloud.org:group_kernel-vanilla:stable]\nname=Copr repo for stable owned by @kernel-vanilla\nbaseurl=https://download.copr.fedorainfracloud.org/results/@kernel-vanilla/stable/fedora-$releasever-$basearch/\nenabled=1\n";

    fn state_of(report: &Report, id: AltId) -> State {
        report.alts.iter().find(|a| a.id == id).map(|a| a.state).expect("alternativa")
    }

    // ---- Fedora

    #[test]
    fn fedora_repositorios_oficiais_e_desabilitados() {
        let repos = parse_repo_file(FEDORA_MAIN);
        assert_eq!(repos.len(), 3);
        assert!(repos.iter().find(|r| r.name == "fedora-debuginfo" || r.location == "fedora-debuginfo").map(|r| !r.enabled).unwrap());
        assert!(repos.iter().all(|r| r.trust == Trust::Official));
        assert_eq!(repos[0].enabled, true);
        assert!(repos[0].location.starts_with("https://mirrors.fedoraproject.org"));
    }

    #[test]
    fn repositorios_saem_com_os_oficiais_primeiro() {
        let fs = FakeFs::default()
            .with("/etc/yum.repos.d/_copr:a.repo", CACHY_COPR)
            .with("/etc/yum.repos.d/fedora.repo", FEDORA_MAIN)
            .with("/etc/yum.repos.d/rpmfusion.repo", "[rpmfusion-free]\nname=RPM Fusion\nbaseurl=http://rpmfusion/\n");
        let trusts: Vec<Trust> = scan(Backend::Fedora, &fs, &no_binaries).repos.unwrap().iter().map(|r| r.trust).collect();
        let first_other = trusts.iter().position(|t| *t == Trust::Other).unwrap();
        let first_external = trusts.iter().position(|t| *t == Trust::External).unwrap();
        assert!(trusts[..first_other].iter().all(|t| *t == Trust::Official));
        assert!(first_other < first_external);
    }

    #[test]
    fn fedora_sem_enabled_vale_habilitado() {
        let repos = parse_repo_file("[x]\nname=X\nbaseurl=http://exemplo/\n");
        assert!(repos[0].enabled);
    }

    #[test]
    fn fedora_copr_e_fonte_externa() {
        let repos = parse_repo_file(CACHY_COPR);
        assert_eq!(repos[0].trust, Trust::External);
    }

    #[test]
    fn fedora_detecta_os_dois_coprs_ativos() {
        let fs = FakeFs::default()
            .with("/etc/yum.repos.d/fedora.repo", FEDORA_MAIN)
            .with("/etc/yum.repos.d/_copr:copr.fedorainfracloud.org:bieszczaders:kernel-cachyos.repo", CACHY_COPR)
            .with("/etc/yum.repos.d/_copr:copr.fedorainfracloud.org:group_kernel-vanilla:stable.repo", VANILLA_COPR);
        let r = scan(Backend::Fedora, &fs, &no_binaries);
        assert_eq!(state_of(&r, AltId::CachyOsCopr), State::Active);
        assert_eq!(state_of(&r, AltId::VanillaCopr), State::Active);
        assert!(r.complete);
    }

    #[test]
    fn fedora_sem_copr_nao_detectado_e_copr_desabilitado_aparece_como_tal() {
        let fs = FakeFs::default().with("/etc/yum.repos.d/fedora.repo", FEDORA_MAIN);
        let r = scan(Backend::Fedora, &fs, &no_binaries);
        assert_eq!(state_of(&r, AltId::CachyOsCopr), State::NotDetected);
        let fs = fs.with("/etc/yum.repos.d/cachy.repo", &CACHY_COPR.replace("enabled=1", "enabled=0"));
        assert_eq!(state_of(&scan(Backend::Fedora, &fs, &no_binaries), AltId::CachyOsCopr), State::Disabled);
    }

    #[test]
    fn fedora_vanilla_mainline_nao_conta_como_stable() {
        let mainline = VANILLA_COPR.replace("stable", "mainline");
        let fs = FakeFs::default().with("/etc/yum.repos.d/v.repo", &mainline);
        assert_eq!(state_of(&scan(Backend::Fedora, &fs, &no_binaries), AltId::VanillaCopr), State::NotDetected);
    }

    #[test]
    fn fedora_arquivo_ilegivel_vira_nao_verificado_e_nunca_ativo() {
        let fs = FakeFs::default().with("/etc/yum.repos.d/fedora.repo", FEDORA_MAIN).with_unreadable("/etc/yum.repos.d/outro.repo");
        let r = scan(Backend::Fedora, &fs, &no_binaries);
        assert!(!r.complete);
        assert_eq!(state_of(&r, AltId::CachyOsCopr), State::NotVerified);
        assert_eq!(state_of(&r, AltId::VanillaCopr), State::NotVerified);
    }

    #[test]
    fn fedora_sem_diretorio_de_repositorios_nao_afirma_nada() {
        assert_eq!(scan(Backend::Fedora, &FakeFs::default(), &no_binaries).repos, None);
    }

    // ---- Debian / Ubuntu

    const UBUNTU_SOURCES: &str = "Types: deb\nURIs: http://br.archive.ubuntu.com/ubuntu/\nSuites: noble noble-updates\nComponents: main restricted\n\nTypes: deb\nURIs: http://security.ubuntu.com/ubuntu/\nSuites: noble-security\nComponents: main\nEnabled: no\n";

    #[test]
    fn apt_lista_com_opcoes_e_deb_src_ignorado() {
        let repos = parse_apt_list(
            "# comentário\ndeb http://deb.debian.org/debian trixie main\ndeb-src http://deb.debian.org/debian trixie main\ndeb [signed-by=/etc/apt/keyrings/x.gpg arch=amd64] https://liquorix.net/debian trixie main\n",
        );
        assert_eq!(repos.len(), 2);
        assert_eq!(repos[0].trust, Trust::Official);
        assert_eq!(repos[1].trust, Trust::External);
        assert_eq!(repos[1].name, "https://liquorix.net/debian");
        assert_eq!(repos[1].location, "trixie main");
    }

    #[test]
    fn apt_deb822_com_enabled_no() {
        let repos = parse_apt_sources(UBUNTU_SOURCES);
        assert_eq!(repos.len(), 2);
        assert!(repos[0].enabled && !repos[1].enabled);
        assert_eq!(repos[0].trust, Trust::Official);
        assert_eq!(repos[0].location, "noble noble-updates main restricted");
    }

    #[test]
    fn apt_host_e_comparado_por_dominio_e_nao_por_substring() {
        assert_eq!(debian_trust("http://deb.xanmod.org"), Trust::External);
        assert_eq!(debian_trust("https://ppa.launchpadcontent.net/user/ppa/ubuntu"), Trust::External);
        assert_eq!(debian_trust("http://archive.ubuntu.com/ubuntu"), Trust::Official);
        // um site que só CONTÉM o nome não é o domínio oficial
        assert_eq!(debian_trust("http://ubuntu.com.evil.example/ubuntu"), Trust::Other);
        assert_eq!(debian_trust("http://mirror.ufpr.br/debian"), Trust::Other);
        assert_eq!(host_of("https://user:senha@host.exemplo:8080/path"), "host.exemplo");
    }

    #[test]
    fn debian_detecta_xanmod_e_liquorix_e_so_se_configurados() {
        let fs = FakeFs::default()
            .with("/etc/apt/sources.list.d/ubuntu.sources", UBUNTU_SOURCES)
            .with("/etc/apt/sources.list.d/xanmod-release.list", "deb [signed-by=/etc/apt/keyrings/xanmod-archive-keyring.gpg] http://deb.xanmod.org resolute main\n");
        let r = scan(Backend::Debian, &fs, &no_binaries);
        assert_eq!(state_of(&r, AltId::XanMod), State::Active);
        assert_eq!(state_of(&r, AltId::Liquorix), State::NotDetected);
        assert!(r.complete);
    }

    #[test]
    fn debian_arquivo_ilegivel_nao_afirma_que_o_liquorix_esta_ausente() {
        let fs = FakeFs::default().with("/etc/apt/sources.list", "deb http://deb.debian.org/debian trixie main\n").with_unreadable("/etc/apt/sources.list.d/liquorix.list");
        let r = scan(Backend::Debian, &fs, &no_binaries);
        assert_eq!(state_of(&r, AltId::Liquorix), State::NotVerified);
    }

    #[test]
    fn debian_sem_etc_apt_nao_afirma_nada() {
        assert_eq!(scan(Backend::Debian, &FakeFs::default(), &no_binaries).repos, None);
    }

    #[test]
    fn debian_backports_ativo_e_nao_detectado() {
        let base = "Types: deb\nURIs: http://deb.debian.org/debian\nSuites: trixie trixie-updates\nComponents: main\n";
        let fs = FakeFs::default().with("/etc/apt/sources.list.d/debian.sources", base);
        let r = scan_for(Backend::Debian, &fs, &no_binaries, true);
        assert_eq!(state_of(&r, AltId::Backports), State::NotDetected);
        let ativo = format!("{base}\nTypes: deb\nURIs: http://deb.debian.org/debian\nSuites: trixie-backports\nComponents: main\n");
        let fs = FakeFs::default().with("/etc/apt/sources.list.d/debian.sources", &ativo);
        assert_eq!(state_of(&scan_for(Backend::Debian, &fs, &no_binaries, true), AltId::Backports), State::Active);
    }

    #[test]
    fn backports_so_aparece_no_debian_estavel_e_nunca_inventa_atividade() {
        let ativo = "deb http://deb.debian.org/debian trixie-backports main\n";
        let fs = FakeFs::default().with("/etc/apt/sources.list", ativo);
        assert!(scan_for(Backend::Debian, &fs, &no_binaries, false).alts.iter().all(|a| a.id != AltId::Backports), "no Ubuntu/derivadas não aparece");
        // um site que só CONTÉM o nome não conta
        let fs = FakeFs::default().with("/etc/apt/sources.list", "deb http://debian.org.evil.example/debian trixie-backports main\n");
        assert_eq!(state_of(&scan_for(Backend::Debian, &fs, &no_binaries, true), AltId::Backports), State::NotDetected);
        // arquivo ilegível: não verificado
        let fs = FakeFs::default().with_unreadable("/etc/apt/sources.list.d/x.list").with("/etc/apt/sources.list", "deb http://deb.debian.org/debian trixie main\n");
        assert_eq!(state_of(&scan_for(Backend::Debian, &fs, &no_binaries, true), AltId::Backports), State::NotVerified);
    }

    // ---- Arch

    const PACMAN_CONF: &str = "[options]\nHoldPkg = pacman glibc\nServer = http://nao-e-repo.example/\n\n[core]\nInclude = /etc/pacman.d/mirrorlist\n\n[extra]\nInclude = /etc/pacman.d/mirrorlist\n\n#[multilib]\n#Include = /etc/pacman.d/mirrorlist\n\n[chaotic-aur]\nInclude = /etc/pacman.d/chaotic-mirrorlist\n";

    #[test]
    fn pacman_conf_ignora_options_e_comentarios() {
        let repos = parse_pacman_conf(PACMAN_CONF);
        let names: Vec<&str> = repos.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["core", "extra", "chaotic-aur"]);
        assert_eq!(repos[0].trust, Trust::Official);
        assert_eq!(repos[2].trust, Trust::Other);
        assert_eq!(repos[0].location, "/etc/pacman.d/mirrorlist");
    }

    #[test]
    fn arch_zen_vem_do_extra_e_aur_so_com_auxiliar() {
        let fs = FakeFs::default().with("/etc/pacman.conf", PACMAN_CONF);
        let r = scan(Backend::Arch, &fs, &no_binaries);
        assert_eq!(state_of(&r, AltId::ArchZen), State::Active);
        assert_eq!(state_of(&r, AltId::Aur), State::NotDetected);
        let r = scan(Backend::Arch, &fs, &|b| b == "paru");
        let aur = r.alts.iter().find(|a| a.id == AltId::Aur).unwrap();
        assert_eq!((aur.state, aur.detail.as_str()), (State::Active, "paru"));
    }

    #[test]
    fn arch_sem_extra_zen_nao_detectado() {
        let fs = FakeFs::default().with("/etc/pacman.conf", "[core]\nInclude = x\n");
        assert_eq!(state_of(&scan(Backend::Arch, &fs, &no_binaries), AltId::ArchZen), State::NotDetected);
    }

    #[test]
    fn arch_pacman_conf_ilegivel_vira_nao_verificado() {
        let fs = FakeFs::default().with_unreadable("/etc/pacman.conf");
        let r = scan(Backend::Arch, &fs, &no_binaries);
        assert_eq!(r.repos, None);
        assert_eq!(state_of(&r, AltId::ArchZen), State::NotVerified);
    }

    // ---- sem suporte

    #[test]
    fn imutavel_e_desconhecida_nao_listam_nada() {
        for backend in [Backend::Atomic, Backend::Unknown] {
            let r = scan(backend, &FakeFs::default().with("/etc/pacman.conf", PACMAN_CONF), &no_binaries);
            assert_eq!(r, Report::unavailable());
        }
    }

    #[test]
    fn lixo_nunca_causa_panico() {
        let lixo = ["", "[", "]", "[]\n=\n", "Types:\n\n\n", "deb\n", "deb [\n", "deb [x] \n", "\u{0}\n[a]\nb", "Enabled: no\n\nURIs:"];
        for t in lixo {
            let _ = parse_repo_file(t);
            let _ = parse_apt_list(t);
            let _ = parse_apt_sources(t);
            let _ = parse_pacman_conf(t);
            let _ = host_of(t);
        }
    }
}
