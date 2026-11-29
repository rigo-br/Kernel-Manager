//! Detecção da distribuição (família de pacotes) a partir do `os-release`.
//! Porte de `Distro` / `read_os_release` do Nexus (a base).

use std::fs;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Distro {
    pub id: String,
    pub like: Vec<String>,
    pub pretty: String,
    /// Sistema imutável (rpm-ostree): dnf/grubby não mexem no sistema.
    pub atomic: bool,
    /// `VERSION_CODENAME` — o XanMod usa o codinome como suíte do APT.
    pub codename: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Fedora,
    Debian,
    Arch,
    Atomic,
    Unknown,
}

/// ID / ID_LIKE do os-release → família de pacotes. É a fonte PRIMÁRIA: o
/// binário do gerenciador só serve de reserva, para não dar falso positivo num
/// container com vários gerenciadores instalados juntos.
fn family_of(id: &str) -> Option<&'static str> {
    Some(match id {
        "fedora" | "rhel" | "centos" | "rocky" | "almalinux" | "bazzite" | "nobara" => "fedora",
        "debian" | "ubuntu" | "linuxmint" | "pop" | "elementary" | "zorin" => "debian",
        "arch" | "archlinux" | "manjaro" | "endeavouros" | "cachyos" | "steamos" | "garuda" | "artix"
        | "archarm" | "blendos" | "manjaro-arm" => "arch",
        "opensuse" | "opensuse-leap" | "opensuse-tumbleweed" | "sles" => "suse",
        _ => return None,
    })
}

/// Lê o conteúdo de um os-release. Aspas só saem quando formam o par
/// delimitador, e comentário inline é descartado (`ID=fedora # x`).
pub fn parse_os_release(raw: &str) -> std::collections::HashMap<String, String> {
    let mut data = std::collections::HashMap::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let value = value.split('#').next().unwrap_or("").trim();
        let bytes = value.as_bytes();
        let value = if bytes.len() >= 2 && bytes[0] == bytes[bytes.len() - 1] && (bytes[0] == b'"' || bytes[0] == b'\'') {
            &value[1..value.len() - 1]
        } else {
            value
        };
        data.insert(key.trim().to_owned(), value.to_owned());
    }
    data
}

impl Distro {
    pub fn from_os_release(raw: &str, atomic: bool) -> Self {
        let info = parse_os_release(raw);
        let get = |k: &str| info.get(k).map(|v| v.trim().to_owned()).unwrap_or_default();
        let pretty = [get("PRETTY_NAME"), get("NAME")].into_iter().find(|v| !v.is_empty()).unwrap_or_else(|| "Linux".into());
        let id = if get("ID").is_empty() { "linux".to_owned() } else { get("ID") };
        let codename = [get("VERSION_CODENAME"), get("UBUNTU_CODENAME")].into_iter().find(|v| !v.is_empty()).unwrap_or_default();
        Self { id, like: get("ID_LIKE").split_whitespace().map(str::to_owned).collect(), pretty, atomic, codename }
    }

    /// Ubuntu e derivadas (Mint, Pop!_OS...): o `os-release` delas diz `ID=ubuntu` ou `ID_LIKE=ubuntu`.
    pub fn is_ubuntu_family(&self) -> bool {
        self.id.eq_ignore_ascii_case("ubuntu") || self.like.iter().any(|l| l.eq_ignore_ascii_case("ubuntu"))
    }

    /// Debian estável ou antigo-estável (os que têm `<codinome>-backports`): bookworm e trixie.
    /// Não vale para testing/sid nem para derivadas (Kali, Mint...), que usam outro esquema.
    pub fn is_debian_stable(&self) -> bool {
        self.id.eq_ignore_ascii_case("debian") && matches!(self.codename.as_str(), "bookworm" | "trixie")
    }

    pub fn detect() -> Self {
        // `MONOLITO_CORE_OS_RELEASE`: gancho de teste para simular outra distro.
        let path = std::env::var("MONOLITO_CORE_OS_RELEASE").unwrap_or_else(|_| "/etc/os-release".to_owned());
        let raw = fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        Self::from_os_release(&raw, std::path::Path::new("/run/ostree-booted").exists())
    }

    /// Família pelo os-release; só cai no binário presente quando o os-release
    /// não bate com nada conhecido.
    pub fn family(&self, has_binary: impl Fn(&str) -> bool) -> &'static str {
        for candidate in std::iter::once(&self.id).chain(self.like.iter()) {
            if let Some(family) = family_of(candidate.trim().to_lowercase().as_str()) {
                return family;
            }
        }
        for (binary, family) in [("dnf", "fedora"), ("apt-get", "debian"), ("pacman", "arch"), ("zypper", "suse")] {
            if has_binary(binary) {
                return family;
            }
        }
        "unknown"
    }

    pub fn backend(&self, has_binary: impl Fn(&str) -> bool) -> Backend {
        if self.atomic {
            return Backend::Atomic;
        }
        match self.family(has_binary) {
            "fedora" => Backend::Fedora,
            "debian" => Backend::Debian,
            "arch" => Backend::Arch,
            _ => Backend::Unknown,
        }
    }
}

pub fn binary_in_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(raw: &str) -> Distro {
        Distro::from_os_release(raw, false)
    }
    fn none(_: &str) -> bool {
        false
    }

    #[test]
    fn fedora_ubuntu_arch() {
        assert_eq!(d("ID=fedora\nPRETTY_NAME=\"Fedora Linux 45\"").backend(none), Backend::Fedora);
        assert_eq!(d("ID=ubuntu\nID_LIKE=debian\nVERSION_CODENAME=noble").backend(none), Backend::Debian);
        assert_eq!(d("ID=cachyos\nID_LIKE=arch").backend(none), Backend::Arch);
        assert_eq!(d("ID=steamos").backend(none), Backend::Arch);
    }

    #[test]
    fn derivadas_pelo_id_like() {
        assert_eq!(d("ID=linuxmint\nID_LIKE=\"ubuntu debian\"").backend(none), Backend::Debian);
        assert_eq!(d("ID=nobara\nID_LIKE=\"rhel centos fedora\"").backend(none), Backend::Fedora);
    }

    #[test]
    fn maiusculas_e_comentario_inline() {
        assert_eq!(d("ID=\"Fedora\"").backend(|b| b == "apt-get"), Backend::Fedora);
        assert_eq!(d("ID=fedora # x").backend(|b| b == "apt-get"), Backend::Fedora);
    }

    #[test]
    fn familia_ubuntu() {
        assert!(d("ID=ubuntu").is_ubuntu_family());
        assert!(d("ID=linuxmint\nID_LIKE=\"ubuntu debian\"").is_ubuntu_family());
        assert!(d("ID=pop\nID_LIKE=\"ubuntu debian\"").is_ubuntu_family());
        assert!(!d("ID=debian").is_ubuntu_family());
        assert!(!d("ID=kali\nID_LIKE=debian").is_ubuntu_family());
        assert!(!d("ID=fedora").is_ubuntu_family());
    }

    #[test]
    fn debian_estavel_so_com_backports() {
        assert!(d("ID=debian\nVERSION_CODENAME=trixie").is_debian_stable());
        assert!(d("ID=debian\nVERSION_CODENAME=bookworm").is_debian_stable());
        assert!(!d("ID=debian\nVERSION_CODENAME=forky").is_debian_stable(), "testing não tem backports");
        assert!(!d("ID=debian").is_debian_stable(), "sem codinome não dá para saber");
        assert!(!d("ID=ubuntu\nVERSION_CODENAME=noble").is_debian_stable());
        assert!(!d("ID=kali\nID_LIKE=debian\nVERSION_CODENAME=trixie").is_debian_stable());
    }

    #[test]
    fn imutavel_ganha_de_tudo() {
        assert_eq!(Distro::from_os_release("ID=fedora", true).backend(none), Backend::Atomic);
    }

    #[test]
    fn desconhecida_cai_no_binario_e_depois_em_unknown() {
        assert_eq!(d("ID=algo").backend(|b| b == "pacman"), Backend::Arch);
        assert_eq!(d("ID=algo").backend(none), Backend::Unknown);
        assert_eq!(d("ID=opensuse-tumbleweed").backend(|b| b == "dnf"), Backend::Unknown);
    }

    #[test]
    fn codinome_e_nome() {
        let x = d("ID=ubuntu\nUBUNTU_CODENAME=noble\nNAME=Ubuntu");
        assert_eq!(x.codename, "noble");
        assert_eq!(x.pretty, "Ubuntu");
        assert_eq!(d("").pretty, "Linux");
    }

    #[test]
    fn aspas_literais_nao_somem() {
        let m = parse_os_release("PRETTY_NAME=\"Rocky'\"");
        assert_eq!(m["PRETTY_NAME"], "Rocky'");
    }
}
