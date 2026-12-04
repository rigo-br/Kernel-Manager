# Empacotamento RPM — Frank Core

Esta pasta contém o empacotamento inicial do Frank Core para o FrankOS
(base Fedora). O objetivo é distribuir o app pelo repositório Frank sem
depender do código-fonte no computador do usuário.

## Arquivos

| Arquivo | O que é |
| --- | --- |
| `frank-core.spec` | Spec RPM (Fedora, Rust + GTK 4 + libadwaita) |
| `build-rpm.sh` | Cria o tarball limpo e chama o `rpmbuild` |
| `dist/` | Saída dos pacotes (gerada, não versionar) |
| `.rpmbuild/` | Árvore temporária do `rpmbuild` (gerada, não versionar) |

## Dependências de build

```bash
sudo dnf install rpm-build cargo rust gcc pkgconf-pkg-config \
    gtk4-devel libadwaita-devel desktop-file-utils
```

## Gerar os pacotes

```bash
./packaging/build-rpm.sh          # RPM binário + SRPM
./packaging/build-rpm.sh --srpm   # só o SRPM
```

Os arquivos saem em `packaging/dist/`:

```
frank-core-27.1.2-1.fcXX.x86_64.rpm
frank-core-27.1.2-1.fcXX.src.rpm
```

Instalar/testar localmente:

```bash
sudo dnf install ./packaging/dist/frank-core-27.1.2-1.*.x86_64.rpm
frank-core --version
```

Remover:

```bash
sudo dnf remove frank-core
```

## O que o pacote instala

| Caminho | Conteúdo |
| --- | --- |
| `%{_bindir}/frank-core` | Binário |
| `%{_datadir}/applications/io.github.rigobr.FrankCore.desktop` | Entrada de menu |
| `%{_datadir}/icons/hicolor/256x256/apps/io.github.rigobr.FrankCore.png` | Ícone |
| `%{_metainfodir}/io.github.rigobr.FrankCore.metainfo.xml` | Metadados AppStream |
| `%{_licensedir}/frank-core/LICENSE` | Licença GPL-3.0 |

## Antes de publicar no repositório Frank

1. Ajuste `URL:` no spec para o endereço real do repositório.
2. Ajuste o e-mail do `%changelog` se necessário.
3. Para builds no Koji/mock (sem rede), o `cargo build` precisa de crates
   vendorizados. O caminho recomendado é migrar o spec para os macros do
   Fedora (`%cargo_generate_buildrequires`, `%cargo_build`, `%cargo_install`)
   e publicar as crates como pacotes `rust-*`, ou usar `cargo vendor` no
   `%prep` com o vendor incluído no tarball.
4. Assine o RPM com a chave do repositório Frank antes de publicar.

## Versão

A versão vem de `Cargo.toml` e aparece em dois lugares no spec (`Version:` e
no `%changelog`). Ao subir a versão, atualize também:

- `Cargo.toml` e `Cargo.lock`;
- `packaging/frank-core.spec` (Version + entrada de changelog);
- `data/io.github.rigobr.FrankCore.metainfo.xml` (`<release>`);
- o título de versão em `CHANGELOG.md`.
