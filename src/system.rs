//! Camada de sistema: log, sessão privilegiada (`pkexec`), consultas e as ações
//! que mudam o sistema, para Fedora, Debian/Ubuntu e Arch. Nada aqui toca em GTK.
//!
//! Funções bloqueantes: chame sempre de uma thread de segundo plano.

use crate::distro::{binary_in_path, Backend, Distro};
use crate::i18n::{tr, trf};
use crate::logic::{self, Capabilities, CommandResult, DefaultRead, ExtraId, Fs, KernelEntry, RemovalVerdict};
use crate::psycachy;
use crate::scripts;
use std::fs;
use std::path::PathBuf;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Prazo de um comando comum na sessão root (aplicado DENTRO da sessão, por
/// `timeout`, que roda como root e por isso consegue matar o comando travado).
pub const COMMAND_TIMEOUT: u64 = 150;
/// Operações do gerenciador de pacotes: baixam centenas de MB, geram initramfs
/// e atualizam o GRUB. 150 s não bastam, e matar o dnf/dpkg no meio deixa pacote
/// pela metade.
pub const PACKAGE_TIMEOUT: u64 = 3600;
/// Tempo de graça entre o SIGTERM e o SIGKILL do `timeout`, para o dpkg encerrar.
pub const PACKAGE_KILL_GRACE: u64 = 120;
/// Quanto esperar o usuário digitar a senha no polkit.
const AUTH_TIMEOUT: Duration = Duration::from_secs(300);
/// Prazo das consultas de leitura (rpm, dnf repoquery, dpkg-query, uname): sem
/// rede o gerenciador pode esperar para sempre e o botão ficaria travado.
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(45);

// ------------------------------------------------------------------ utilidades

/// Marcador de fim de comando: 128 bits aleatórios, único por comando. Com um
/// marcador previsível, um comando que imprimisse a linha do marcador faria o
/// app devolver sucesso falso numa ação root.
fn new_marker(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut bytes = [0u8; 16];
    let random_ok = fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes)).is_ok();
    if !random_ok {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default();
        let count = COUNTER.fetch_add(1, Ordering::SeqCst) as u128;
        bytes = (nanos ^ (count << 64) ^ u128::from(std::process::id())).to_le_bytes();
    }
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("__MONOLITO_{prefix}_{hex}__")
}

/// `Path::is_dir()` que devolve false em vez de falhar quando o caminho não pode
/// ser inspecionado (`/boot/efi` é `drwx------ root` numa UEFI padrão).
fn path_is_dir(path: &str) -> bool {
    fs::metadata(path).map(|m| m.is_dir()).unwrap_or(false)
}

fn kill_group(pid: u32) {
    // O grupo foi criado com `process_group(0)`, então pgid == pid. Se o alvo for
    // root, o kill de usuário comum falha — é por isso que o prazo real é
    // aplicado dentro da sessão pelo `timeout`; isto é só o melhor esforço.
    let _ = Command::new("kill").arg("-KILL").arg("--").arg(format!("-{pid}")).status();
}

/// Se há `pkexec` no PATH.
pub fn pkexec_available() -> bool {
    binary_in_path("pkexec")
}

/// Leitura de arquivos do sistema real, para o bootloader do Arch e para a aba Fontes.
/// `MONOLITO_CORE_FS_ROOT` (gancho de teste) aponta uma árvore falsa no lugar de `/`.
pub struct RealFs {
    root: Option<PathBuf>,
}

impl RealFs {
    pub fn new() -> Self {
        Self { root: std::env::var_os("MONOLITO_CORE_FS_ROOT").map(PathBuf::from) }
    }

    fn path(&self, path: &str) -> PathBuf {
        match &self.root {
            Some(root) => root.join(path.trim_start_matches('/')),
            None => PathBuf::from(path),
        }
    }
}

impl Fs for RealFs {
    fn read(&self, path: &str) -> Option<String> {
        fs::read(self.path(path)).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
    }
    fn is_file(&self, path: &str) -> bool {
        fs::metadata(self.path(path)).map(|m| m.is_file()).unwrap_or(false)
    }
    fn is_dir(&self, path: &str) -> bool {
        fs::metadata(self.path(path)).map(|m| m.is_dir()).unwrap_or(false)
    }
    fn list(&self, dir: &str) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.path(dir))
            .map(|rd| rd.filter_map(|e| e.ok()).filter_map(|e| e.file_name().into_string().ok()).collect())
            .unwrap_or_default();
        names.sort();
        names
    }
}

/// Fontes de kernel deste sistema. Só lê arquivos de configuração: roda sem root, sem rede e
/// sem chamar o gerenciador de pacotes.
pub fn scan_sources(backend: Backend, debian_proper: bool) -> crate::sources::Report {
    crate::sources::scan_for(backend, &RealFs::new(), &binary_in_path, debian_proper)
}

// ------------------------------------------------------------------ sessão root

/// Mantém UM processo `bash` elevado (via pkexec) vivo durante a execução. A
/// primeira ação privilegiada pede a senha (popup do polkit); as seguintes
/// reaproveitam a mesma sessão.
///
/// Cada comando roda como `timeout -k G T bash -c '...' </dev/null`:
///  * o `timeout` (que é root) derruba o comando se travar — o usuário comum não
///    consegue mandar sinal para um processo do pkexec;
///  * `</dev/null` impede o comando de comer as linhas seguintes do stdin da
///    sessão, onde vem o marcador de fim de comando.
///
/// `run` é bloqueante e deve ser chamado de uma thread de segundo plano.
#[derive(Clone)]
pub struct RootSession {
    inner: Arc<Mutex<Option<SessionInner>>>,
    /// Pid da sessão atual (0 = nenhuma), fora do Mutex para o `shutdown`
    /// conseguir matar a sessão mesmo com um comando em andamento.
    pid: Arc<AtomicU32>,
    /// Comando que abre a sessão elevada (`pkexec bash ...`); os testes trocam por um `bash` comum.
    argv: Vec<String>,
}

struct SessionInner {
    child: Child,
    stdin: ChildStdin,
    /// Linhas lidas do stdout do root; `None` = fim do fluxo.
    lines: Receiver<Option<String>>,
}

impl RootSession {
    pub fn new() -> Self {
        let argv = ["pkexec", "bash", "--noprofile", "--norc"].map(String::from).to_vec();
        Self::with_argv(argv)
    }

    fn with_argv(argv: Vec<String>) -> Self {
        Self { inner: Arc::new(Mutex::new(None)), pid: Arc::new(AtomicU32::new(0)), argv }
    }

    fn lock(&self) -> MutexGuard<'_, Option<SessionInner>> {
        match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn spawn(&self) -> Result<SessionInner, CommandResult> {
        let mut child = Command::new(&self.argv[0])
            .args(&self.argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // Grupo de processos próprio (pgid = pid): dá para derrubar a sessão
            // inteira, não só o bash.
            .process_group(0)
            .spawn()
            .map_err(|e| CommandResult::new(126, trf("Could not start the privileged session (pkexec): %s", &[&e])))?;
        let pid = child.id();
        let stdout = child.stdout.take().expect("stdout piped");
        let mut stdin = child.stdin.take().expect("stdin piped");

        // Thread leitora: assim a espera por uma resposta tem prazo de verdade
        // (recv_timeout), inclusive enquanto o polkit espera a senha.
        let (sender, lines) = mpsc::channel::<Option<String>>();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut raw = Vec::new();
                match reader.read_until(b'\n', &mut raw) {
                    Ok(0) | Err(_) => {
                        let _ = sender.send(None);
                        break;
                    }
                    Ok(_) => {
                        if raw.last() == Some(&b'\n') {
                            raw.pop();
                        }
                        if sender.send(Some(String::from_utf8_lossy(&raw).into_owned())).is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let ready = new_marker("READY");
        // Junta stderr no stdout dali em diante e sinaliza que autenticou.
        if writeln!(stdin, "exec 2>&1\necho {ready}:0").and_then(|_| stdin.flush()).is_err() {
            Self::discard(Some(child), pid);
            return Err(CommandResult::new(126, tr("Authentication cancelled or pkexec unavailable.")));
        }
        let session = SessionInner { child, stdin, lines };
        let (_, status, _) = read_until(&session.lines, &ready, Instant::now() + AUTH_TIMEOUT);
        if status.is_none() {
            Self::discard(Some(session.child), pid);
            return Err(CommandResult::new(126, tr("Authentication cancelled or expired.")));
        }
        self.pid.store(pid, Ordering::SeqCst);
        Ok(session)
    }

    fn discard(child: Option<Child>, pid: u32) {
        kill_group(pid);
        if let Some(mut child) = child {
            let _ = child.kill();
            thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }

    fn drop_session(&self, guard: &mut Option<SessionInner>) {
        self.pid.store(0, Ordering::SeqCst);
        if let Some(session) = guard.take() {
            let pid = session.child.id();
            drop(session.stdin);
            Self::discard(Some(session.child), pid);
        }
    }

    /// Roda `command` (uma linha de shell) como root. Devolve (status, saída com
    /// stdout e stderr juntos).
    pub fn run(&self, command: &str, timeout: u64, kill_after: u64) -> CommandResult {
        let mut guard = self.lock();
        if guard.is_none() {
            match self.spawn() {
                Ok(session) => *guard = Some(session),
                Err(failure) => return failure,
            }
        }
        let timeout = timeout.max(1);
        let kill_after = kill_after.max(1);
        let marker = new_marker("END");
        let command = logic::with_apt_lock_wait(command);
        let line = format!("timeout -k {kill_after} {timeout} bash -c {} </dev/null\necho {marker}:$?\n", logic::shell_quote(&command));
        let session = guard.as_mut().expect("sessão recém-criada");
        if session.stdin.write_all(line.as_bytes()).and_then(|_| session.stdin.flush()).is_err() {
            // A sessão morreu (ex.: usuário cancelou a senha). Descarta e deixa a
            // próxima chamada recriar do zero.
            self.drop_session(&mut guard);
            return CommandResult::new(126, tr("Privileged session ended (password cancelled?)."));
        }

        // Margem além do `timeout` interno, que é quem realmente mata o comando.
        let deadline = Instant::now() + Duration::from_secs(timeout + kill_after + 30);
        let (mut lines, status, why) = read_until(&session.lines, &marker, deadline);
        match status {
            None => {
                self.drop_session(&mut guard);
                lines.push(if why == "timeout" {
                    trf("(timed out after %ss with no response — command cancelled)", &[&timeout])
                } else {
                    tr("(privileged session ended unexpectedly)")
                });
                CommandResult::new(126, lines.join("\n"))
            }
            Some(code) => {
                if code == 124 {
                    lines.push(trf("(timed out after %ss — command cancelled)", &[&timeout]));
                }
                CommandResult::new(code, lines.join("\n"))
            }
        }
    }

    /// Comando comum (consulta, ação curta).
    pub fn run_quick(&self, command: &str) -> CommandResult {
        self.run(command, COMMAND_TIMEOUT, 5)
    }

    /// Operação do gerenciador de pacotes, com prazo longo.
    pub fn run_pkg(&self, command: &str) -> CommandResult {
        self.run(command, PACKAGE_TIMEOUT, PACKAGE_KILL_GRACE)
    }

    /// Encerra a sessão. Não pode travar a janela: se um comando root está em
    /// andamento (o lock não vem), a sessão é morta em vez de esperada.
    pub fn shutdown(&self) {
        let start = Instant::now();
        loop {
            match self.inner.try_lock() {
                Ok(mut guard) => {
                    if let Some(session) = guard.as_mut() {
                        let _ = writeln!(session.stdin, "exit");
                    }
                    self.drop_session(&mut guard);
                    return;
                }
                Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                    let mut guard = poisoned.into_inner();
                    self.drop_session(&mut guard);
                    return;
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    if start.elapsed() > Duration::from_secs(2) {
                        let pid = self.pid.swap(0, Ordering::SeqCst);
                        // Comando root em andamento: a sessão é morta para não ficar rodando sem janela.
                        if pid != 0 {
                            kill_group(pid);
                        }
                        return;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
}

/// Lê linhas até achar `marker:CÓDIGO`. Devolve (linhas, código, motivo). O
/// marcador precisa ter a forma exata e ser o DESTE comando; texto à esquerda
/// dele (saída sem `\n` final) é preservado.
fn read_until(lines: &Receiver<Option<String>>, marker: &str, deadline: Instant) -> (Vec<String>, Option<i32>, &'static str) {
    let mut out = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return (out, None, "timeout");
        }
        match lines.recv_timeout(remaining) {
            Ok(Some(text)) => {
                if let Some(at) = text.find(marker) {
                    let after = &text[at + marker.len()..];
                    if let Some(code) = after.strip_prefix(':').and_then(|c| c.trim().parse::<i32>().ok()) {
                        let pre = &text[..at];
                        if !pre.is_empty() {
                            out.push(pre.to_owned());
                        }
                        return (out, Some(code), "");
                    }
                }
                out.push(text);
            }
            Ok(None) | Err(RecvTimeoutError::Disconnected) => return (out, None, "eof"),
            Err(RecvTimeoutError::Timeout) => return (out, None, "timeout"),
        }
    }
}

// ------------------------------------------------------------------ comandos comuns

/// Roda um comando sem privilégio, com prazo. Junta stdout e stderr.
fn run_split(program: &str, args: &[&str], timeout: Duration) -> (CommandResult, String) {
    let mut child = match Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
    {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (CommandResult::new(-1, trf("Failed to start %s: command not found.", &[&program])), String::new());
        }
        Err(error) => return (CommandResult::new(-1, trf("Failed to start %s: %s", &[&program, &error])), String::new()),
    };
    let pid = child.id();
    let mut stdout = child.stdout.take().expect("stdout piped");
    let mut stderr = child.stderr.take().expect("stderr piped");
    let out_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let err_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        buf
    });

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(-1),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    kill_group(pid);
                    let _ = child.kill();
                    let _ = child.wait();
                    break -1;
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(_) => break -1,
        }
    };
    let out = out_thread.join().unwrap_or_default();
    let err = err_thread.join().unwrap_or_default();
    let stdout = String::from_utf8_lossy(&out).into_owned();
    let stderr = String::from_utf8_lossy(&err).into_owned();
    // `CommandResult.output` junta as duas saídas (para mostrar ao usuário); a segunda devolvida é só a saída normal.
    let mut combined = stdout.clone();
    if !stderr.trim().is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(stderr.trim());
    }
    if timed_out {
        combined.push('\n');
        combined.push_str(&trf("(timed out after %ss — command cancelled)", &[&timeout.as_secs()]));
        return (CommandResult::new(124, combined.trim().to_owned()), stdout);
    }
    (CommandResult::new(status, combined), stdout)
}

/// Roda um comando sem privilégio, com prazo. A saída é a normal e a de erro juntas.
pub fn run_command(program: &str, args: &[&str], timeout: Duration) -> CommandResult {
    run_split(program, args, timeout).0
}

/// Falha de uma consulta de leitura (rpm, dpkg-query, dnf repoquery...). `message` é o que a tela
/// mostra (só a primeira linha); `status` e `output` ficam para o diagnóstico que a pessoa pode
/// copiar, para o relatório não perder o código de saída nem a saída completa.
#[derive(Clone, Debug)]
pub struct QueryError {
    pub message: String,
    pub status: i32,
    pub output: String,
}

impl std::fmt::Display for QueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

fn query_error(what: &str, result: &CommandResult) -> QueryError {
    let first = result.output.trim().lines().next().map(str::to_owned).unwrap_or_else(|| tr("unknown error"));
    QueryError { message: trf("%s failed (%d): %s", &[&what, &result.status, &first]), status: result.status, output: result.output.clone() }
}

/// Versão do kernel em execução, ou "" se não deu para saber.
///
/// O "" é parte do contrato: devolver a mensagem de erro no lugar da versão faria
/// nenhum kernel casar com ela e a interface habilitaria o botão de remover
/// justamente para o kernel em execução. Tenta duas vezes porque `uname -r` é das
/// coisas mais rápidas do sistema: se falhou uma vez, quase sempre foi um `fork()`
/// sem memória momentânea. Quem falhou DUAS vezes é tratado como desconhecido, e a
/// regra 2 de `check_kernel_removal` trava tudo.
pub fn running_kernel() -> String {
    for attempt in 0..2 {
        let result = run_command("uname", &["-r"], QUERY_TIMEOUT);
        if result.success() && !result.output.trim().is_empty() {
            return result.output.trim().to_owned();
        }
        if attempt == 0 {
            thread::sleep(Duration::from_millis(200));
        }
    }
    String::new()
}

// ------------------------------------------------------------------ o sistema

/// Tudo o que o gerenciador faz, para a distro em que está rodando.
#[derive(Clone)]
pub struct System {
    pub distro: Distro,
    pub backend: Backend,
    pub root: RootSession,
}

impl System {
    pub fn new() -> Self {
        let distro = Distro::detect();
        let backend = distro.backend(binary_in_path);
        let root = RootSession::new();
        Self { distro, backend, root }
    }

    pub fn capabilities(&self) -> Capabilities {
        let mut caps = logic::capabilities(self.backend, pkexec_available());
        // O PsyCachy só tem releases para Ubuntu (e derivadas); no Debian puro não é oferecido.
        if !self.distro.is_ubuntu_family() {
            caps.extra_kernels.retain(|e| e.id != ExtraId::PsyCachy);
        }
        // O backports é do Debian estável (bookworm, trixie): não existe para testing/sid nem para derivadas.
        if !self.distro.is_debian_stable() {
            caps.extra_kernels.retain(|e| e.id != ExtraId::DebianBackports);
        }
        caps
    }

    /// Kernels instalados. `Err` quando a consulta falha: "o gerenciador deu erro"
    /// não é "não há kernels", e a tela afirmava "0 kernels" sem aviso.
    pub fn installed_kernels(&self) -> Result<Vec<KernelEntry>, QueryError> {
        match self.backend {
            Backend::Fedora => {
                let r = run_command("rpm", &["-qa", "--qf", "%{NAME}\\t%{VERSION}-%{RELEASE}.%{ARCH}\\n"], QUERY_TIMEOUT);
                if !r.success() {
                    return Err(query_error(&tr("the package manager"), &r));
                }
                Ok(logic::parse_rpm_kernels(&r.output))
            }
            Backend::Debian => {
                let r = run_command("dpkg-query", &["-W", "-f=${Package}\\t${Status}\\n", "linux-image-*"], QUERY_TIMEOUT);
                if !r.success() {
                    return Err(query_error(&tr("the package manager"), &r));
                }
                Ok(logic::parse_dpkg_kernels(&r.output))
            }
            Backend::Arch => {
                let r = run_command("pacman", &["-Q"], QUERY_TIMEOUT);
                if !r.success() {
                    return Err(query_error(&tr("the package manager"), &r));
                }
                Ok(logic::parse_pacman_kernels(&r.output))
            }
            _ => Ok(Vec::new()),
        }
    }

    /// Metapacotes que acompanham um kernel (só Debian/Ubuntu). Consulta sem privilégio; se falhar, volta
    /// vazio (a remoção em si já falha fechado se não der para listar os kernels).
    pub fn kernel_metapackages(&self) -> Vec<logic::Meta> {
        if self.backend != Backend::Debian {
            return Vec::new();
        }
        let r = run_command("dpkg-query", &["-W", "-f=${Package}\\t${Status}\\t${Depends}\\n", "linux-image-*"], QUERY_TIMEOUT);
        if r.success() { logic::parse_dpkg_metapackages(&r.output) } else { Vec::new() }
    }

    /// Pacotes de kernel disponíveis. Roda sem privilégio: consultar o que existe
    /// não precisa de root nem de senha.
    pub fn available_kernel_packages(&self) -> Result<Vec<String>, QueryError> {
        let (result, packages) = match self.backend {
            Backend::Fedora => {
                let qf = "%{name}-%{version}-%{release}.%{arch}\n";
                let mut args = vec!["repoquery", "-C", "--available", "--qf", qf];
                args.extend(logic::FEDORA_KERNEL_NAMES);
                // Primeiro só o cache local (quase instantâneo); só vai à rede se
                // o cache não tiver nada aproveitável.
                let cached = run_command("dnf", &args, QUERY_TIMEOUT);
                let result = if cached.success() && !cached.output.trim().is_empty() {
                    cached
                } else {
                    let mut args = vec!["repoquery", "--available", "--qf", qf];
                    args.extend(logic::FEDORA_KERNEL_NAMES);
                    run_command("dnf", &args, QUERY_TIMEOUT)
                };
                let packages = logic::parse_available_fedora(&result.output);
                (result, packages)
            }
            Backend::Debian => {
                let result = run_command("apt-cache", &["search", "--names-only", "^linux-image-[0-9]"], QUERY_TIMEOUT);
                let packages = logic::parse_available_debian(&result.output);
                (result, packages)
            }
            Backend::Arch => {
                let pattern = format!("^{}$", logic::ARCH_SEARCH_BODY);
                let result = run_command("pacman", &["-Ss", &pattern], QUERY_TIMEOUT);
                let packages = logic::parse_available_arch(&result.output);
                (result, packages)
            }
            _ => return Ok(Vec::new()),
        };
        if packages.is_empty() && !result.success() {
            return Err(query_error(&tr("the package manager"), &result));
        }
        let mut packages = packages;
        logic::sort_packages(self.backend, &mut packages);
        Ok(packages)
    }

    // ---------------------------------------------------------- kernel padrão

    /// Lê o kernel padrão do bootloader. Fedora e Debian precisam de root
    /// (`grubby`/`grub-editenv`); no Arch é leitura de arquivo, sem senha.
    pub fn read_default_kernel(&self) -> DefaultRead {
        match self.backend {
            Backend::Fedora => {
                let r = self.root.run_quick("grubby --default-kernel");
                if !r.success() {
                    return self.unavailable_or_none(&r);
                }
                DefaultRead::Known(logic::parse_default_fedora(&r.output))
            }
            Backend::Debian => {
                // Sem GRUB_DEFAULT=saved o padrão é implicitamente "o mais novo",
                // escolhido pelo GRUB em tempo de boot; só reportamos o que dá para
                // ler do `grubenv` sem alterar nada.
                let r = self.root.run_quick(
                    "grub-editenv /boot/grub/grubenv list 2>/dev/null || grub-editenv /boot/efi/EFI/*/grubenv list 2>/dev/null || true",
                );
                if !r.success() {
                    return self.unavailable_or_none(&r);
                }
                DefaultRead::Known(logic::parse_default_debian(&r.output))
            }
            Backend::Arch => {
                // O Monolito Core não DEFINE o padrão no Arch (quem define é o
                // bootloader), mas precisa saber QUAL é para não deixar remover
                // esse.
                let (_, default) = logic::default_arch(&RealFs::new());
                DefaultRead::Known(default)
            }
            _ => DefaultRead::Known(None),
        }
    }

    fn unavailable_or_none(&self, r: &CommandResult) -> DefaultRead {
        if logic::AUTH_DEAD_STATUSES.contains(&r.status) {
            return DefaultRead::Unavailable(trf(
                "The privileged session ended before the bootloader's choice could be read (%s), so there is no way to tell which kernel the machine boots.",
                &[&r.output.trim()],
            ));
        }
        DefaultRead::Known(None)
    }

    pub fn set_default_kernel(&self, entry: &KernelEntry) -> CommandResult {
        match self.backend {
            Backend::Fedora => {
                if !logic::fedora_uses_grub(path_is_dir) {
                    return CommandResult::new(
                        1,
                        tr("This system seems to use systemd-boot instead of GRUB2 — grubby does not apply here. Change the default kernel with the systemd-boot tool (`bootctl set-default` or the boot menu) instead of this app."),
                    );
                }
                let target = format!("/boot/vmlinuz-{}", entry.version);
                self.root.run_quick(&format!("grubby --set-default {}", logic::shell_quote(&target)))
            }
            Backend::Debian => self.root.run_quick(&scripts::set_default_debian_script(&entry.version)),
            _ => CommandResult::new(1, tr("Setting the default kernel is not supported on this distribution.")),
        }
    }

    // ---------------------------------------------------------- remoção

    /// Remove um kernel. Toda a regra vive em `check_kernel_removal` e é reavaliada
    /// AQUI, no instante exato do comando destrutivo, lendo o estado do sistema de
    /// novo: a interface também consulta, mas o estado muda entre ver o botão e
    /// clicar nele.
    pub fn remove_kernel(&self, entry: &KernelEntry) -> CommandResult {
        let verdict = self.authoritative_removal_check(entry);
        if !verdict.allowed {
            return CommandResult::new(1, verdict.reason);
        }
        let (result, targeted) = match self.backend {
            Backend::Fedora => self.remove_fedora(&entry.version),
            Backend::Debian => self.remove_debian(&entry.version),
            Backend::Arch => self.remove_arch(&entry.package),
            _ => return CommandResult::new(1, tr("Removing kernels is not supported on this distribution.")),
        };
        if result.success() {
            return logic::confirm_removal(entry, &targeted, self.installed_kernels().map_err(|e| e.message), result);
        }
        result
    }

    fn authoritative_removal_check(&self, entry: &KernelEntry) -> RemovalVerdict {
        let running = running_kernel();
        let installed = match self.installed_kernels() {
            Ok(list) => list,
            Err(error) => {
                return RemovalVerdict {
                    allowed: false,
                    reason: trf(
                        "Could not list the installed kernels (%s); refusing to remove one so the machine is never left without a fallback.",
                        &[&error.message],
                    ),
                };
            }
        };
        let default = match self.read_default_kernel() {
            DefaultRead::Known(version) => version,
            // Falha FECHADO: sem saber o que o bootloader aponta, não dá para
            // afirmar que a remoção é segura.
            DefaultRead::Unavailable(why) => {
                return RemovalVerdict {
                    allowed: false,
                    reason: trf(
                        "Could not read the bootloader's kernel choice (%s); refusing to remove, because it may be the one the machine boots next time.",
                        &[&why],
                    ),
                };
            }
        };
        logic::check_kernel_removal_full(entry, &running, default.as_deref(), &installed, &self.kernel_metapackages())
    }

    fn remove_fedora(&self, version: &str) -> (CommandResult, Vec<String>) {
        let listed = run_command("rpm", &["-qa", "--qf", "%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\\n"], QUERY_TIMEOUT);
        if !listed.success() {
            return (CommandResult::new(1, tr("Could not list the installed rpm packages.")), vec![]);
        }
        let candidates = logic::removal_candidates(&listed.output, version);
        if candidates.is_empty() {
            return (CommandResult::new(1, trf("No rpm package matching version %s was found.", &[&version])), vec![]);
        }
        let quoted = candidates.iter().map(|p| logic::shell_quote(p)).collect::<Vec<_>>().join(" ");
        (self.root.run_pkg(&format!("dnf remove -y {quoted}")), candidates)
    }

    fn remove_debian(&self, version: &str) -> (CommandResult, Vec<String>) {
        let listed = run_command("dpkg-query", &["-W", "-f=${Package}\\n"], QUERY_TIMEOUT);
        if !listed.success() {
            return (CommandResult::new(1, tr("Could not list the installed packages (dpkg).")), vec![]);
        }
        let names: Vec<String> = listed.output.lines().map(|l| l.trim().to_owned()).filter(|l| !l.is_empty()).collect();
        let candidates = logic::debian_packages_of(version, &names);
        if candidates.is_empty() {
            return (CommandResult::new(1, trf("No package matching version %s was found.", &[&version])), vec![]);
        }
        // SEM `&& apt-get autoremove -y`: remover um kernel não pode cascatear em
        // remover OUTRO. O autoremove decide sozinho o que é órfão e, sem o
        // metapacote `linux-generic` segurando, o kernel de retorno entra na lista
        // — ignorando todas as garantias de `check_kernel_removal`.
        let quoted = candidates.iter().map(|p| logic::shell_quote(p)).collect::<Vec<_>>().join(" ");
        (self.root.run_pkg(&format!("apt-get purge -y {quoted}")), candidates)
    }

    fn remove_arch(&self, package: &str) -> (CommandResult, Vec<String>) {
        if package.is_empty() {
            return (CommandResult::new(1, tr("Unknown package name.")), vec![]);
        }
        (self.root.run_pkg(&format!("pacman -R --noconfirm {}", logic::shell_quote(package))), vec![package.to_owned()])
    }

    // ---------------------------------------------------------- atualizações

    pub fn check_kernel_updates(&self) -> CommandResult {
        match scripts::check_updates_script(self.backend) {
            Some(script) => self.root.run_pkg(&script),
            None => CommandResult::new(1, tr("Checking for updates is not supported on this distribution.")),
        }
    }

    /// Fedora e Debian só baixam para o cache; no Arch o efeito é o de instalar.
    pub fn download_kernel_updates(&self) -> CommandResult {
        match scripts::download_updates_script(self.backend) {
            Some(script) => self.root.run_pkg(&script),
            None => CommandResult::new(1, tr("Downloading updates is not supported on this distribution.")),
        }
    }

    // ---------------------------------------------------------- instalar

    pub fn install_kernel_package(&self, package: &str) -> CommandResult {
        let quoted = logic::shell_quote(package);
        match self.backend {
            Backend::Fedora => self.root.run_pkg(&format!("dnf install -y {quoted}")),
            Backend::Debian => self.root.run_pkg(&format!("apt-get install -y {quoted}")),
            // -Syu e não -S: instalar um kernel específico sem sincronizar o resto do
            // sistema é partial update.
            Backend::Arch => self.root.run_pkg(&format!("pacman -Syu --noconfirm {quoted}")),
            _ => CommandResult::new(1, tr("Installing kernel packages is not supported on this distribution.")),
        }
    }

    /// Texto de confirmação de um kernel modificado: diz exatamente o que vai rodar como
    /// root e o que muda com o Secure Boot dessa máquina (lido do firmware).
    pub fn install_extra_kernel_description(&self, id: ExtraId) -> String {
        // O kernel do backports é do próprio Debian, assinado para o Secure Boot: sem o aviso de "não assinado".
        if let (Backend::Debian, ExtraId::DebianBackports) = (self.backend, id) {
            return trf(
                "It will enable the official Debian backports repository (%s-backports, from deb.debian.org) if it is not enabled yet, and install the newer kernel (linux-image-amd64 and its headers) from it. Backports are official Debian packages, signed with the Debian archive key, and installed backports keep receiving updates from it. If any step fails, what this enabled is undone. The current kernel is not removed.",
                &[&self.distro.codename.trim()],
            );
        }
        let what = match (self.backend, id) {
            (Backend::Fedora, ExtraId::CachyOs) => tr("It will enable the third-party COPR repository bieszczaders/kernel-cachyos (not maintained by Fedora) and install kernel-cachyos from it."),
            (Backend::Fedora, ExtraId::VanillaStable) => tr("It will enable the official Fedora Project COPR @kernel-vanilla/stable (upstream kernels built like Fedora's, without changes) and upgrade the kernel packages from it. The Fedora kernel you have now is not removed."),
            (Backend::Arch, ExtraId::Zen) => tr("It will install linux-zen and linux-zen-headers from the official Arch repository."),
            (Backend::Debian, ExtraId::XanMod) => tr("It will download the signing key from dl.xanmod.org, check its fingerprint, add the official XanMod repository for your distribution's codename and install linux-xanmod-x64v3 from it. If any step fails, the repository is undone. The current kernel is not removed."),
            (Backend::Debian, ExtraId::Liquorix) => tr("It will download the signing key from liquorix.net, check its fingerprint, trust only that one key, add the Liquorix repository for your distribution's codename and install linux-image-liquorix-amd64 and its headers from it. If any step fails, the repository is undone. The current kernel is not removed."),
            _ => return tr("Installing is not supported on this distribution."),
        };
        format!("{what}\n\n{}", logic::secure_boot_note(secure_boot_state()))
    }

    pub fn install_extra_kernel(&self, id: ExtraId) -> CommandResult {
        match (self.backend, id) {
            (Backend::Fedora, ExtraId::CachyOs) => self.root.run_pkg("dnf copr enable -y bieszczaders/kernel-cachyos && dnf install -y kernel-cachyos"),
            // Comando da página oficial do Fedora Project para o COPR @kernel-vanilla: habilita o COPR
            // e ATUALIZA os pacotes de kernel a partir dele (não é um `dnf install` de pacote novo).
            (Backend::Fedora, ExtraId::VanillaStable) => self.root.run_pkg(logic::VANILLA_STABLE_COMMAND),
            (Backend::Arch, ExtraId::Zen) => self.root.run_pkg("pacman -Syu --noconfirm linux-zen linux-zen-headers"),
            (Backend::Debian, ExtraId::DebianBackports) => {
                match scripts::debian_backports_script(self.distro.codename.trim(), "/etc/apt", scripts::DEBIAN_KEYRING) {
                    Ok(script) => self.root.run_pkg(&script),
                    Err(_) => CommandResult::new(1, tr("Could not detect the distribution codename (VERSION_CODENAME in /etc/os-release). The backports repository is named after it and there is no way to guess it. Nothing was changed.")),
                }
            }
            (Backend::Debian, ExtraId::XanMod) => {
                let codename = self.distro.codename.trim();
                match scripts::xanmod_install_script(codename, &self.distro.pretty, scripts::XANMOD_KEYRING_DIR, scripts::XANMOD_LIST_PATH) {
                    Ok(script) => self.root.run_pkg(&script),
                    Err(_) => CommandResult::new(
                        1,
                        tr("Could not detect the distribution codename (VERSION_CODENAME in /etc/os-release). The XanMod repository uses the codename as its suite and there is no way to guess it. Nothing was changed."),
                    ),
                }
            }
            (Backend::Debian, ExtraId::Liquorix) => {
                let codename = self.distro.codename.trim();
                match scripts::liquorix_install_script(codename, &self.distro.pretty, scripts::XANMOD_KEYRING_DIR, scripts::LIQUORIX_LIST_PATH) {
                    Ok(script) => self.root.run_pkg(&script),
                    Err(_) => CommandResult::new(
                        1,
                        tr("Could not detect the distribution codename (VERSION_CODENAME in /etc/os-release). The Liquorix repository uses the codename as its suite and there is no way to guess it. Nothing was changed."),
                    ),
                }
            }
            _ => CommandResult::new(1, tr("No install shortcut is available on this distribution.")),
        }
    }
}

/// Baixa um texto por HTTPS, sem privilégio, com prazo.
fn http_get(url: &str) -> Result<String, String> {
    let (result, stdout) = if binary_in_path("curl") {
        run_split(
            "curl",
            &["-4", "-fsSL", "--connect-timeout", "15", "--max-time", "30", "-H", "Accept: application/vnd.github+json", "-H", "User-Agent: monolito-core", url],
            QUERY_TIMEOUT,
        )
    } else if binary_in_path("wget") {
        run_split("wget", &["-4", "-q", "-T", "30", "-O", "-", "--header=Accept: application/vnd.github+json", "--header=User-Agent: monolito-core", url], QUERY_TIMEOUT)
    } else {
        return Err(tr("Neither curl nor wget is installed, so the latest release cannot be checked."));
    };
    if !result.success() {
        return Err(query_error(&tr("the download"), &result).to_string());
    }
    // Só a saída normal: um aviso na saída de erro (idioma, proxy, wget) não pode corromper o JSON.
    Ok(stdout)
}

/// Consulta a última release do PsyCachy (sem root) e valida tudo o que vai para o script de root.
pub fn fetch_psycachy_plan() -> Result<psycachy::Plan, String> {
    psycachy::parse_release(&http_get(psycachy::API_URL)?, psycachy::today_days())
}

impl System {
    /// Instala a release já validada (e já confirmada pela pessoa): baixa, confere o SHA-256 e usa o apt.
    pub fn install_psycachy(&self, plan: &psycachy::Plan) -> CommandResult {
        self.root.run_pkg(&psycachy::install_script(plan))
    }
}

/// Estado do Secure Boot lido do firmware (`None` = BIOS, ou sem como saber).
pub fn secure_boot_state() -> Option<bool> {
    fs::read(logic::SECURE_BOOT_VAR).ok().and_then(|data| logic::parse_secure_boot(&data))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sessão de teste: um `bash` comum no lugar do `pkexec bash`. Exercita o
    /// protocolo inteiro (marcador, timeout, stderr junto) sem tocar no sistema.
    fn session() -> RootSession {
        RootSession::with_argv(["bash", "--noprofile", "--norc"].map(String::from).to_vec())
    }

    #[test]
    fn comando_simples_devolve_saida_e_status() {
        let s = session();
        let r = s.run_quick("echo ola; echo erro >&2; exit 3");
        assert_eq!(r.status, 3);
        assert_eq!(r.output, "ola\nerro");
        let r = s.run_quick("echo outra");
        assert!(r.success());
        assert_eq!(r.output, "outra");
        s.shutdown();
    }

    #[test]
    fn saida_sem_quebra_de_linha_final_nao_se_perde() {
        let s = session();
        let r = s.run_quick("printf sem-newline");
        assert!(r.success());
        assert_eq!(r.output, "sem-newline");
        s.shutdown();
    }

    #[test]
    fn linha_forjada_no_formato_do_marcador_nao_engana() {
        let s = session();
        let r = s.run_quick("echo __MONOLITO_END_00000000000000000000000000000000__:0; exit 7");
        assert_eq!(r.status, 7, "o status real tem que valer, não o da linha impressa");
        assert!(r.output.contains("__MONOLITO_END_"));
        s.shutdown();
    }

    #[test]
    fn comando_travado_e_cortado_pelo_timeout_de_dentro_da_sessao() {
        let s = session();
        let start = Instant::now();
        let r = s.run("sleep 30", 1, 1);
        assert!(start.elapsed() < Duration::from_secs(10), "demorou {:?}", start.elapsed());
        assert_eq!(r.status, 124);
        assert!(r.output.contains("timed out"));
        let r = s.run_quick("echo vivo");
        assert_eq!(r.output, "vivo");
        s.shutdown();
    }

    #[test]
    fn comando_nao_come_o_stdin_da_sessao() {
        let s = session();
        let r = s.run_quick("cat; echo depois");
        assert!(r.success());
        assert_eq!(r.output, "depois");
        s.shutdown();
    }

    #[test]
    fn apt_get_que_escreve_ganha_espera_pelo_lock_dentro_da_sessao() {
        let s = session();
        // `apt-get` falso no PATH da sessão de teste: mostra com que argumentos foi chamado.
        let dir = std::env::temp_dir().join(format!("nxc-apt-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let stub = dir.join("apt-get");
        fs::write(&stub, "#!/bin/bash\necho \"apt-get $*\"\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        let r = s.run_quick(&format!("PATH={}:$PATH apt-get purge -y x", dir.display()));
        assert!(r.output.contains("DPkg::Lock::Timeout=45"), "{}", r.output);
        s.shutdown();
    }

    #[test]
    fn sessao_que_morre_na_autenticacao_devolve_126_sem_travar() {
        let s = RootSession::with_argv(vec!["bash".into(), "-c".into(), "exit 1".into()]);
        let start = Instant::now();
        let r = s.run_quick("echo nunca");
        assert_eq!(r.status, 126);
        assert!(start.elapsed() < Duration::from_secs(5), "girou até o prazo: {:?}", start.elapsed());
    }

    #[test]
    fn binario_ausente_devolve_126_com_mensagem() {
        let s = RootSession::with_argv(vec!["/nao/existe/pkexec".into()]);
        let r = s.run_quick("true");
        assert_eq!(r.status, 126);
        assert!(r.output.contains("pkexec"));
    }

    #[test]
    fn shutdown_com_comando_em_andamento_nao_trava() {
        let s = session();
        let worker = s.clone();
        let handle = thread::spawn(move || worker.run("sleep 4", 30, 1));
        thread::sleep(Duration::from_millis(500));
        let start = Instant::now();
        s.shutdown();
        assert!(start.elapsed() < Duration::from_secs(5), "shutdown demorou {:?}", start.elapsed());
        assert!(!handle.join().unwrap().success());
    }

    #[test]
    fn run_command_respeita_o_prazo_e_distingue_ausente() {
        let start = Instant::now();
        let r = run_command("sleep", &["10"], Duration::from_millis(300));
        assert_eq!(r.status, 124);
        assert!(start.elapsed() < Duration::from_secs(5));
        let r = run_command("echo", &["oi"], Duration::from_secs(5));
        assert!(r.success());
        assert_eq!(r.output.trim(), "oi");
        let r = run_command("/nao/existe", &[], Duration::from_secs(5));
        assert_eq!(r.status, -1);
        assert!(r.output.contains("command not found"));
    }

    #[test]
    fn saida_normal_nao_se_mistura_com_a_de_erro() {
        let (result, stdout) = run_split("sh", &["-c", "echo '{\"a\":1}'; echo AVISO >&2"], Duration::from_secs(5));
        assert!(result.success());
        assert_eq!(stdout.trim(), "{\"a\":1}", "o JSON não pode vir com o aviso junto");
        assert!(result.output.contains("AVISO"), "para o usuário a saída junta continua valendo");
    }

    #[test]
    fn marcadores_sao_unicos() {
        assert_ne!(new_marker("END"), new_marker("END"));
    }

    #[test]
    fn running_kernel_nunca_devolve_mensagem_de_erro() {
        let r = running_kernel();
        assert!(r.is_empty() || r.chars().next().unwrap().is_ascii_digit(), "{r:?}");
    }
}
