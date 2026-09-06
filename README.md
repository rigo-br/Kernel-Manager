# Kernel Manager

Gerenciador gráfico de kernels para Fedora, feito em Rust, GTK 4 e libadwaita

## O que ele faz

- **Visão geral**: mostra o kernel em execução, o kernel padrão de boot, e
  confirma que existe uma opção de recuperação disponível.
- **Kernels instalados**: lista todos os kernels detectados via `grubby`,
  com tipo (Fedora, CachyOS, LongTerm, Vanilla), permite definir um deles
  como padrão de boot e remover um kernel que não seja o padrão nem o que
  está em execução.
- **Atualizações**: consulta atualizações de kernel disponíveis
  (`dnf check-update`) e permite baixá-las para o cache local sem instalar
  nem trocar o kernel padrão.
- **Instalar Kernel**: busca pacotes de kernel disponíveis nos repositórios
  habilitados (com filtro de busca) para instalar uma versão que ainda não
  está no sistema, e inclui um atalho para habilitar o COPR do kernel
  CachyOS e instalá-lo num clique.
- **Fontes**: mostra quais fontes de pacotes estão habilitadas (por ora,
  somente os repositórios oficiais do Fedora — COPRs externos ficam
  desligados por padrão).

## Segurança e privilégios

Toda ação que precisa de root (ler o kernel padrão configurado, definir um
novo padrão, instalar, atualizar ou remover pacotes) roda através de uma
única sessão privilegiada (`pkexec`) mantida viva durante a execução do
app — a senha só é pedida uma vez por sessão, não a cada ação. Operações
somente leitura que não precisam de privilégio (buscar pacotes disponíveis,
por exemplo) rodam sem pedir senha.

Um "watchdog" interno cancela qualquer comando que trave por mais de 150
segundos, para que o aplicativo nunca fique preso indefinidamente esperando
uma resposta que não vai chegar.

## Registros

O aplicativo grava eventos técnicos em
`~/.local/state/fedora-kernel-manager/kernel-manager.log` (ou no diretório
definido por `XDG_STATE_HOME`). O arquivo é rotacionado ao atingir 512 KiB e
mantém uma cópia anterior. Senhas, tokens e a saída completa de comandos
sensíveis não são registrados — só o essencial pra diagnosticar problemas.

## Dependências de desenvolvimento no Fedora

```bash
sudo dnf install rust cargo gcc pkgconf-pkg-config gtk4-devel libadwaita-devel
```

## Compilar e rodar

```bash
./build-and-run.sh
```

ou manualmente:

```bash
CARGO_TARGET_DIR=.build cargo run --release
```

O binário fica em `.build/`, dentro do projeto — nada é instalado no
sistema.

## Gerar um AppImage

```bash
./make-appimage.sh
```

Baixa o `linuxdeploy` e o plugin GTK (na primeira vez), compila em modo
release e empacota tudo num `.AppImage` que roda em qualquer máquina Linux
com FUSE, sem precisar instalar Rust nem bibliotecas de desenvolvimento.
Precisa ser rodado no Fedora (ou distro equivalente), já que empacota as
bibliotecas do próprio sistema.

OU BAIXAR O APPIMAGE PRONTO vai da preferencia ;) 

## Princípios do projeto

- Kernels oficiais do Fedora primeiro; fontes externas (COPRs como o do
  CachyOS) são recursos avançados, sempre desligados por padrão até o
  usuário habilitar explicitamente.
- Nunca remover o kernel em execução ou o kernel padrão atual — é preciso
  trocar o padrão antes de poder remover um kernel.
- Trocar o kernel padrão, instalar ou remover pacotes são sempre ações
  explícitas e confirmadas numa caixa de diálogo antes de rodar.
- Consultas que não precisam de privilégio (buscar pacotes disponíveis)
  nunca pedem senha à toa.

---

Feito por Rigo.
