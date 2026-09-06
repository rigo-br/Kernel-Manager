# Fedora Kernel Manager

Protótipo de interface para um gerenciador de kernels seguro e integrado ao GNOME, feito em Rust, GTK 4 e libadwaita.

Nesta etapa, a aplicação detecta os kernels RPM instalados e permite definir qual deles será usado na próxima inicialização. Ela não instala nem remove kernels.

## Registros

O aplicativo grava eventos técnicos em `~/.local/state/fedora-kernel-manager/kernel-manager.log` (ou no diretório definido por `XDG_STATE_HOME`). O arquivo é rotacionado ao atingir 512 KiB e mantém uma cópia anterior. Senhas, tokens e a saída completa de comandos não são registrados.

## Dependências de desenvolvimento no Fedora

```bash
sudo dnf install rust cargo gcc pkgconf-pkg-config gtk4-devel libadwaita-devel
```

## Executar

```bash
CARGO_TARGET_DIR=.build cargo run
```

O binário de desenvolvimento permanece em `.build/`, dentro do projeto. Nada é instalado no sistema.

## Princípios do projeto

- Kernels oficiais do Fedora primeiro.
- Nunca remover o kernel em execução ou a última opção de recuperação.
- Trocar o kernel padrão é uma ação explícita e confirmada.
- Fontes externas são recursos avançados e ficam desligadas por padrão.
