# Frank Core

O módulo de **gerenciamento de kernels** do ecossistema **FrankOS**, em Rust
(GTK 4 + libadwaita). É a adaptação do Monolito Core (herdado do Nexus 26.8.0)
para a identidade Frank, com as mesmas regras de segurança e as mesmas
mensagens.

O Frank Core é o app previsto no `FrankAPPS` para:

- gerenciamento de kernels;
- manutenção e diagnóstico do sistema;
- suporte a diferentes distribuições Linux, quando tecnicamente viável.

Funciona em **Fedora**, **Debian/Ubuntu** (e derivadas) e **Arch** (e
derivadas). Em sistemas imutáveis (Silverblue, Bazzite) e em distros sem dnf,
apt ou pacman, o app explica por que não se aplica em vez de tentar.

## O que ele faz

- **Visão geral**: kernel em execução, kernel padrão do bootloader, e se há um kernel de reserva (só afirma "reserva disponível" quando há mesmo 2 ou mais).

- **Kernels instalados**: lista (do mais novo ao mais velho), define o padrão (Fedora e Debian/Ubuntu) e remove um kernel, com as proteções abaixo.

- **Atualizações**: procura e baixa atualizações de kernel. No Arch não existe "só baixar", então o botão atualiza o sistema e o texto diz isso.

- **Instalar um kernel**: busca pacotes nos repositórios habilitados (com filtro), **escondendo os que já estão instalados**, e tem atalhos de um clique para kernels modificados: **XanMod e Liquorix** (Debian/Ubuntu, com chave verificada e rollback), o kernel mais novo do próprio Debian (**backports**, repositório oficial), **CachyOS** e o kernel upstream oficial do Fedora Project (Fedora, via COPR) e linux-zen (Arch). Cada um pede confirmação e avisa sobre o Secure Boot, lendo o estado real do firmware (esses kernels não são assinados).

- **Fontes**: de onde os kernels podem vir neste sistema (repositórios configurados e fontes alternativas: COPRs no Fedora, XanMod e Liquorix no Debian/Ubuntu, repositório oficial e AUR no Arch), com o estado de cada uma: Ativo, Desativado, Não detectado ou Não verificado. É só informativa: lê os arquivos de configuração, sem root e sem rede, e não habilita nada.

- **Sobre**: versão, distro detectada e licença. Feito por Rigo.

Português e inglês, pelo idioma do sistema (`LANG`), com o catálogo de
traduções herdado da base.

## Proteções (herdadas da base)

Remover um kernel só é permitido se:

1. não é o kernel em execução;

2. dá para identificar o kernel em execução (senão nada é removível);

3. não é o kernel que o bootloader vai iniciar;

4. sobram pelo menos 2 kernels.

A regra é uma só (`logic::check_kernel_removal`): a tela a usa para desabilitar o botão e mostrar o motivo, e o comando de remoção a usa **de novo**, lendo o sistema, no instante exato da remoção. Se não der para listar os kernels ou ler o bootloader, ele recusa. Depois do `dnf remove`/`apt-get purge`/`pacman -R` o app relê os kernels e só diz "removido" se o pacote realmente saiu.

No Arch o app não define o padrão (quem define é o bootloader), mas **lê** a escolha do GRUB, systemd-boot, rEFInd ou Limine para não deixar remover esse kernel.

No Debian/Ubuntu, o kernel acompanhado pelo metapacote (`linux-image-amd64`,
`linux-image-generic`...) também não pode ser removido: isso derrubaria o
metapacote e o sistema deixaria de receber kernels novos.

## Privilégios

Toda ação que muda o sistema roda numa única sessão `pkexec bash` (uma senha por execução). Cada comando é executado com `timeout` por dentro da sessão (150 s nas consultas, 1 h nas operações de pacote), o marcador de fim de comando é aleatório e a senha tem prazo de 5 min. A leitura do kernel padrão no Fedora/Debian pede senha, por isso só acontece quando você clica em "Ler". Sem `pkexec`, as ações de root ficam desligadas, com explicação, e listar continua funcionando.

Nos repositórios de terceiros (XanMod, Liquorix) o script confere a impressão digital da chave **principal** antes de confiar nela; no Liquorix, que publica duas chaves principais (uma DSA de 1024 bits de 2009 e uma RSA de 4096), só a RSA vai para o chaveiro do apt. Se algo falhar, o repositório é desfeito. Numa instalação nova do Debian, que não traz `curl` nem `wget`, o script instala o `curl` antes de baixar a chave.

O `apt-get` que escreve recebe `-o DPkg::Lock::Timeout=45`, para esperar o atualizador do sistema em vez de falhar na primeira tentativa.

## Compilando

Se preferir instalar à mão, as dependências de desenvolvimento são:

- Fedora: `sudo dnf install gtk4-devel libadwaita-devel gcc pkgconf-pkg-config rust cargo`

- Debian/Ubuntu: `sudo apt install libgtk-4-dev libadwaita-1-dev build-essential pkg-config rustc cargo`

- Arch: `sudo pacman -S gtk4 libadwaita base-devel rust`

(Precisa de libadwaita 1.5 ou mais nova.) Depois:

```
./run.sh                # confere as dependências (oferece instalar), compila e abre
./run.sh --test         # roda os testes (inclusive os que executam os scripts de root)
./run.sh --no-run       # só compila
./run.sh --appimage     # gera o AppImage (baixa as ferramentas sozinho; sai em dist/)
```

O `run.sh` reconhece Fedora, Debian/Ubuntu e Arch (e derivadas), mostra o comando de instalação e só o executa se você confirmar (`--yes` confirma sozinho).

## Pacote RPM

O empacotamento inicial está em `packaging/`:

```
./packaging/build-rpm.sh          # gera o RPM em packaging/dist/
./packaging/build-rpm.sh --srpm   # gera só o SRPM
```

O resultado é `frank-core-27.1.2-1.<dist>.x86_64.rpm`, instalável com
`sudo dnf install ./frank-core-*.rpm`. O spec segue o padrão do Fedora (Rust +
GTK 4 + libadwaita) e instala binário, `.desktop`, ícone e metainfo AppStream.
Veja `packaging/README.md` para os detalhes e para o caminho de build no Koji.

## Código

| Arquivo | O que tem |
| --- | --- |
| `src/logic.rs` | Regras puras (testadas): remoção, ordem de versões, parsers, bootloaders do Arch, capacidades |
| `src/scripts.rs` | Scripts bash de root (atualizações, GRUB do Debian, XanMod), testados rodando o bash de verdade |
| `src/system.rs` | Sessão root, consultas e ações por distro |
| `src/distro.rs` | Detecção de distro pelo `os-release` |
| `src/i18n.rs` | Tradução; `po/pt_BR.json` + `tools/gen_i18n.py` geram `src/i18n_pt.rs` |
| `src/sources.rs` | Fontes de kernel por distro (só lê configuração; testado) |
| `src/main.rs` | Interface |

Para traduzir um texto novo: use `tr("English text")` no código, adicione a tradução em `po/pt_BR.json` e rode `python3 tools/gen_i18n.py` (ele falha se faltar alguma).

## Erros e privacidade

O app **não grava nenhum arquivo de registro**. Quando uma operação falha, a mensagem e a saída do comando aparecem na tela, e um botão opcional **Copiar detalhes do erro** copia para a área de transferência o diagnóstico (versão, distro e backend, operação, código de saída, mensagem e saída do comando) para você colar num relatório. Senhas, tokens, credenciais em URLs e a sua pasta pessoal são retirados do texto. Nada é salvo em disco e nada é enviado sozinho.

## Versões

Padrão do FrankOS: **AA.VV.CC** (ano . versão . correção; a cada dez correções sobe a versão). No `Cargo.toml` e nos nomes de arquivo aparece sem zeros à esquerda (27.1.2 = 27.01.02). A versão aparece na aba Sobre e em `frank-core --version`.

## Licença

GPL-3.0-or-later.
