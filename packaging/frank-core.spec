%global app_id io.github.rigobr.FrankCore

# Fallbacks para ambientes que não definem estes macros (Fedora define).
%{!?_metainfodir:%global _metainfodir %{_datadir}/metainfo}
%{!?_licensedir:%global _licensedir %{_datadir}/licenses}

Name:           frank-core
Version:        27.1.2
Release:        1%{?dist}
Summary:        Gerenciamento gráfico de kernels para FrankOS

License:        GPL-3.0-or-later
URL:            https://github.com/rigo-br/Frank-Core
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  pkgconf-pkg-config
BuildRequires:  gtk4-devel
BuildRequires:  libadwaita-devel
BuildRequires:  desktop-file-utils
Requires:       hicolor-icon-theme

%description
Frank Core é o módulo de gerenciamento de kernels do ecossistema FrankOS.

Ele lista os kernels instalados, mostra o kernel em execução e o padrão do
bootloader, procura e instala atualizações e permite instalar kernels
alternativos (XanMod, Liquorix, backports do Debian, CachyOS e linux-zen).

A remoção segue regras de segurança: nunca remove o kernel em execução, nem o
kernel padrão do bootloader, e sempre mantém pelo menos dois kernels.

Funciona em Fedora, Debian/Ubuntu e Arch (e derivadas).

%prep
%autosetup -n %{name}-%{version}

%build
unset CARGO_TARGET_DIR
cargo build --release --locked

%install
install -Dpm0755 target/release/%{name} %{buildroot}%{_bindir}/%{name}
install -Dpm0644 data/%{app_id}.desktop \
    %{buildroot}%{_datadir}/applications/%{app_id}.desktop
install -Dpm0644 data/%{app_id}.png \
    %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/%{app_id}.png
install -Dpm0644 data/%{app_id}.metainfo.xml \
    %{buildroot}%{_metainfodir}/%{app_id}.metainfo.xml
install -Dpm0644 LICENSE %{buildroot}%{_licensedir}/%{name}/LICENSE

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/%{app_id}.desktop
unset CARGO_TARGET_DIR
cargo test --release --locked

%files
%license %{_licensedir}/%{name}/LICENSE
%{_bindir}/%{name}
%{_datadir}/applications/%{app_id}.desktop
%{_datadir}/icons/hicolor/256x256/apps/%{app_id}.png
%{_metainfodir}/%{app_id}.metainfo.xml

%changelog
* Thu Dec 03 2026 Rigo <rigo-br@users.noreply.github.com> - 27.1.2-1
- A aba Instalar esconde kernels que já estão instalados (dnf5/apt/pacman).
- Remove widget duplicado de copiar detalhes.

* Thu Dec 03 2026 Rigo <rigo-br@users.noreply.github.com> - 27.1.1-1
- Remove a integração PsyCachy (build comunitário do CachyOS para Ubuntu).
- Revisão: remove código e traduções que ficaram sem uso.

* Thu Dec 03 2026 Rigo <rigo-br@users.noreply.github.com> - 27.1.0-1
- Primeiro empacotamento do Frank Core (adaptado do Monolito Core).
