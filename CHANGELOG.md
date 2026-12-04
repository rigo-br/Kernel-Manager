# Changelog

Versionamento do FrankOS: **AA.VV.CC** (ano . versão . correção); a cada dez correções sobe a versão.
O Frank Core é a adaptação do Monolito Core (antes Nexus Core); as entradas abaixo de 27.1.0
são o histórico herdado e mantêm os nomes antigos.

## 27.1.2 — kernels já instalados na aba Instalar

- A aba **Instalar um kernel** agora **esconde os pacotes que já estão instalados**, em vez de
  listá-los como se fossem novos. A introdução já prometia isso, mas o filtro não existia.
- O motivo é que as ferramentas não filtram sozinhas: o `dnf repoquery --available` do dnf5
  lista até a versão instalada, o `apt-cache search` também, e o `pacman -Ss` mostra o pacote
  instalado igual aos outros. No Fedora/Debian a comparação é pela versão; no Arch, pelo nome.
- No Arch isso também evitava uma reinstalação de verdade: `pacman -Syu linux-zen` com o pacote
  já instalado baixa e reinstala o mesmo kernel. Agora ele nem aparece na lista.
- Removido um widget de "copiar detalhes" duplicado na aba Instalar.
- Versão 27.1.2.

## 27.1.1 — remoção do PsyCachy e revisão

- **Removida a integração PsyCachy** (build comunitário do kernel CachyOS para Ubuntu).
  Saíram o módulo `psycachy.rs`, o fixture da release, o botão "CachyOS (community build)",
  a consulta de release, a instalação via apt, a detecção `psycachy` e as traduções
  correspondentes. O kernel CachyOS do Fedora (COPR) continua disponível.
- Removido código que ficou sem uso após a remoção (`is_ubuntu_family`, `http_get`).
- `po/pt_BR.json` e `src/i18n_pt.rs` limpos (35 entradas a menos).
- README e tabela de arquivos atualizados.
- Versão 27.1.1.

## 27.1.0 — Frank Core

- **Renomeado para Frank Core.** O app passa a fazer parte do ecossistema FrankOS, com o
  nome previsto no `FrankAPPS` para gerenciamento de kernels, manutenção e diagnóstico.
- Binário `frank-core` e ID de aplicativo `io.github.rigobr.FrankCore`; `.desktop`, ícone,
  metainfo AppStream, janela, aba Sobre, diagnóstico e mensagens traduzidas atualizados.
- Ganchos de teste e variáveis internas renomeados (`FRANK_CORE_OS_RELEASE`,
  `FRANK_CORE_FS_ROOT`, `FRANK_YES`, `FRANK_CACHE`), assim como os diretórios temporários.
- **Empacotamento RPM inicial** em `packaging/`: spec para Fedora (Rust + GTK 4 +
  libadwaita), script `build-rpm.sh`, metainfo AppStream e `LICENSE` GPL-3.0.
- README reescrito para o FrankOS, incluindo a seção de pacote RPM.
- Versão reiniciada em 27.1.0 para começar a linha Frank.

*Histórico herdado do Monolito Core; os nomes antigos são mantidos.*

## 26.6.0 — suporte melhor ao Debian

- **Metapacote protegido.** No Debian/Ubuntu, remover o kernel que o metapacote acompanha
  (`linux-image-amd64`, `linux-image-generic`...) derrubava o metapacote junto, e o sistema deixava
  de receber kernels novos. Agora o botão de remover fica desabilitado nesse kernel, com o motivo
  escrito, e o comando de remoção confere de novo na hora. Kernels antigos continuam removíveis.
- **Kernel mais novo do próprio Debian (backports).** Novo botão, o primeiro da lista, só no Debian
  estável (bookworm e trixie). Usa o repositório OFICIAL `<codinome>-backports` (deb.debian.org),
  assinado com a chave que o Debian já tem (nenhuma chave de terceiros), habilita só se ainda não
  estiver, simula antes de instalar e desfaz o que criou se algo falhar. O kernel é assinado para
  Secure Boot, então não há aviso de "não assinado".
- Kernels do Debian aparecem como "Debian" (e os rt como "Realtime") na lista de instalados.
- Aba Fontes: linha "Debian backports" (ativo, desativado ou não detectado), só no Debian estável.
- A busca no Debian continua separada do Ubuntu: o PsyCachy (CachyOS) aparece só no Ubuntu e
  derivadas; o backports só no Debian.

## 26.5.1

Rodada rápida de correções.

- Correção: no script de instalação do CachyOS (PsyCachy), se a pasta temporária não pudesse ser
  criada, a mensagem de erro saía **vazia** (era usada antes de ser definida). Agora aparece o
  texto, com teste que força essa falha.
- Teste novo com 1500 respostas do GitHub corrompidas (cortadas, trocadas, com pedaços removidos):
  nenhuma causa pânico.
- Conferido: toda mensagem com `%s`/`%d` recebe a quantidade certa de argumentos, e nenhuma
  tradução em português tem marcadores diferentes do original.

## 26.5.0

- **CachyOS no Ubuntu (e derivadas):** novo botão "Instalar o kernel CachyOS (build da comunidade)".
  Não existe repositório oficial do CachyOS para Ubuntu/Debian; o que existe é o **PsyCachy**, de um
  mantenedor da comunidade (psygreg), distribuído como `.deb` nas Releases do GitHub. O app:
  consulta a última release antes de perguntar e mostra versão, data, **idade** (avisa se passar de
  90 dias), tamanhos e que NÃO é feito nem assinado pelo CachyOS; confere o SHA-256 de cada arquivo
  contra o valor que o GitHub publica; checa espaço livre em `/` e `/boot` antes de baixar; instala
  imagem e headers com o apt (o `linux-libc-dev` não, para não substituir um pacote do sistema).
  Só aparece em Ubuntu/Mint/Pop!_OS, não no Debian puro (as releases são de Ubuntu).
- A resposta do GitHub é validada com rigor (pré-lançamento, endereço fora do repositório, hash
  ausente, versões diferentes entre imagem e headers, tag estranha são recusados).
- Kernels XanMod, Liquorix e PsyCachy agora aparecem com o tipo certo na lista de instalados
  (antes todos eram "Kernel").
- Correção: a consulta de rede usa só a saída normal do comando; um aviso na saída de erro
  corrompia o JSON.
- `monolito-appimage.sh`: modo **fino** (`--thin`, usa o GTK do sistema, ~2 MB, 13 s) e fallback
  automático quando o empacotamento completo falha; o log completo é gravado e o fim dele aparece
  no erro.

## 26.4.0 — Monolito Core

- **Renomeado para Monolito Core** (antes Nexus Core), módulo do ecossistema Monolito. O Nexus
  26.8.0 (Python) fica congelado como base.
- Binário `monolito-core`; ID do app `io.github.rigobr.MonolitoCore` (mesmo padrão dos outros
  módulos); desktop e ícone com o nome do ID, em `data/`.
- `monolito-core --version` imprime a versão (o launcher Monolito usa isso para mostrar o que está instalado).
- Textos que citavam o Nexus (aviso de falta do `pkexec`, descrição da aba Sobre) reescritos;
  o aviso não promete mais "app store" e "ajustes", que o Core não tem.
- Ganchos de teste renomeados: `MONOLITO_CORE_OS_RELEASE` e `MONOLITO_CORE_FS_ROOT`.

## 26.3.7

- Versões alinhadas com o Ajustes e o Extensões: `gtk4 0.10` e `libadwaita 0.8` (os módulos
  passam a compartilhar a compilação do GTK, que é a parte lenta). Mudança no código: só o
  argumento de `choose` nos diálogos.
- `run.sh` usa uma pasta de compilação fixa e compartilhada (`~/.cache/monolito/target`).
- `./run.sh --appimage`: gera o AppImage com um comando (baixa as ferramentas sozinho, sem FUSE,
  e mantém o visual moderno e o tema escuro). Substitui o `make-appimage.sh`.

## 26.3.6

- **Log persistente removido de verdade**, da arquitetura: saíram a estrutura de registro, a
  gravação e a rotação de arquivos, o método auxiliar de registro, todas as chamadas que gravavam
  eventos, o uso de pastas de estado do usuário e o campo de registro da sessão root e do sistema.
  O app não cria mais nenhum arquivo.
- **Copiar detalhes do erro**: botão opcional (componente reutilizável) que aparece só quando há
  uma falha, em consulta, instalação, remoção, atualização e definição do kernel padrão. Copia
  para a área de transferência versão, distro/backend, operação, código, mensagem e saída, sem
  senhas, tokens, credenciais em URL nem a pasta pessoal. Mostra "Detalhes copiados" por 3 s.
  Nada é gravado em disco.
- **Aba Fontes recuperada** (Sources), ao lado de Sobre: repositórios configurados e fontes
  alternativas por distro (COPR CachyOS e COPR Vanilla no Fedora; XanMod e Liquorix no
  Debian/Ubuntu; repositório oficial e AUR no Arch) com os estados Ativo, Desativado, Não
  detectado e Não verificado. Só lê arquivos de configuração (sem root, sem rede, em segundo
  plano); botão "Verificar fontes" para reler. Em distros imutáveis ou desconhecidas, a aba
  explica por que não há o que listar.
- Corrigido um vazamento na redação do diagnóstico: em `Authorization: Bearer <token>` o token
  passava. Achado pelo teste novo.

## 26.3.5

Aba "Instalar um kernel" com muitas opções:

- A lista ocupa todo o espaço livre da janela (com 24 pacotes só 4 linhas apareciam).
- A saída do comando só aparece quando há o que mostrar (antes era uma caixa vazia enorme).
- Cada pacote vira uma linha legível: versão em destaque, nome e arquitetura embaixo, e o tipo
  (Vanilla, CachyOS, LongTerm, Zen...) como selo; os kernels próprios da distro ficam discretos.
- Ordem do mais novo para o mais velho, comparando versão como número (7.3.10 antes de 7.3.9).
  Antes era alfabética: 7.2.11 aparecia antes de 7.3.3.
- O filtro também acha pelo tipo (digite "vanilla" ou "cachyos").

## 26.3.4

- Aba Sobre refeita: ícone, descrição, e linhas de versão, sistema e licença (valores
  selecionáveis para copiar), com "Feito por Rigo".
- Removido o botão "Abrir pasta de registros".

## 26.3.3

- `run.sh`: um comando só para testar. Confere Rust, GTK 4 e libadwaita (1.5+), oferece instalar o
  que faltar na sua distro, compila e abre. Também tem `--test` e `--no-run`. Substitui o
  `build-and-run.sh`.

## 26.3.2

Rodada de consistência visual (conferida em tema claro, escuro e janela de 640 px).

- A Visão geral agora tem título e subtítulo como as outras abas.
- Selos de estado com significado de cor: verde = em uso, azul = padrão do bootloader, discreto = só instalado.
- Áreas de saída (Atualizações e Instalar) com contorno, margem interna e a mesma altura.
- Cabeçalho no padrão do GNOME (título em negrito) e botão de atualizar com dica.
- Mensagens de status com o mesmo estilo em todas as abas (a de Kernels instalados estava esmaecida).
- "Ler" como botão padrão de linha; "Tentar novamente" como ação principal; carregamento com indicador.
- Português: os atalhos de instalação seguem o mesmo padrão ("Instalar o kernel X").

## 26.3.1

Rodada rápida de busca de bugs.

- Idioma: `LC_ALL=C` (ou `POSIX`) agora força inglês mesmo com `LANG=pt_BR`, e a ordem das
  variáveis é a do gettext/Nexus (`LANGUAGE`, `LC_ALL`, `LC_MESSAGES`, `LANG`).
- Arch: o selo "Padrão" não aparecia na lista de kernels, embora o app leia o padrão do
  bootloader (a checagem dependia de uma capacidade que o Arch não tem).
- Novo teste com 3000 entradas aleatórias em 28 funções que leem texto: nenhum pânico.

## 26.3.0 (antes 1.2.0, foco em Fedora)

- Novo atalho no Fedora: **kernel upstream do Fedora Project** (COPR oficial
  `@kernel-vanilla/stable`), com o comando da página oficial e o aviso de Secure Boot.
- Correção: kernels do COPR `@kernel-vanilla` agora aparecem como "Vanilla". Eles se chamam
  `kernel-core`, então o rótulo (que olhava só o nome do pacote, como no Nexus) nunca aparecia.
  Passa a olhar também a versão, e o mesmo vale para o CachyOS.

## 26.2.0 (antes 1.1.0)

- Liquorix no Debian/Ubuntu, ao lado do XanMod (catálogo com um botão por kernel).
  A chave foi conferida numa instalação real do Debian 13: o arquivo traz duas
  chaves principais e só a RSA 4096 (`C5ADB4F3…F8024D`) é confiada e exportada.
- Aviso de Secure Boot nas confirmações dos kernels modificados, com o estado
  lido do firmware (ligado / desligado / desconhecido).
- Debian recém-instalado sem `curl` nem `wget`: o script instala o `curl` antes
  de baixar a chave (XanMod e Liquorix).

## 26.1.0 (antes 1.0.0) — Nexus Core

Renomeado de "Kernel Manager" (0.2) e levado ao mesmo nível do gerenciador de
kernels do Nexus.

- Suporte a Debian/Ubuntu (dpkg/apt, GRUB via `grub-editenv`/`grub-set-default`,
  kernels mainline `linux-image-unsigned-*`, `purge` só dos pacotes da versão) e
  Arch (pacman, kernels de repositório e AUR, leitura do padrão em GRUB,
  systemd-boot, rEFInd e Limine).
- Atalho de XanMod no Debian/Ubuntu: chave com impressão digital conferida,
  repositório pelo codinome da distro e rollback em qualquer falha.
- Sistemas imutáveis e distros sem suporte: a janela explica em vez de falhar.
- `apt-get` com espera pelo lock do dpkg.
- Falha dentro de uma thread de segundo plano chega à tela (antes o app ficava
  preso em "Removendo…").
- Tradução pt-BR/en com o mesmo catálogo do Nexus.
- Nome do binário e ID do app: `nexus-core`.

## 0.2.0 (Kernel Manager, versão antiga)

Proteções de remoção, conferência pós-remoção, ordem natural de versões, senha
só sob demanda, sessão root com timeout dentro da sessão, confirmações, e
correção do filtro da aba Instalar.
