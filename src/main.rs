use adw::prelude::*;
use adw::{ActionRow, Application, ApplicationWindow, HeaderBar, PreferencesGroup, StatusPage, ViewStack};
use gtk::glib;
use gtk::{AlertDialog, Align, Box, Button, Label, ListBox, ListBoxRow, Orientation, ScrolledWindow, SelectionMode, TextView, WrapMode};
use std::cell::RefCell;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Tempo máximo de espera por qualquer comando rodado na sessão privilegiada.
/// Sem isso, um comando que trava (rede lenta, dnf esperando algo, etc.) deixa
/// o app parado pra sempre sem chance de recuperação.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(150);

const APP_ID: &str = "io.github.rigo.FedoraKernelManager";

#[derive(Clone, Debug)]
struct KernelEntry {
    version: String,
    kind: String,
}

struct CommandResult {
    success: bool,
    status: i32,
    output: String,
}

#[derive(Clone)]
struct Logger {
    path: PathBuf,
}

impl Logger {
    fn new() -> Self {
        let directory = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
            .unwrap_or_else(std::env::temp_dir)
            .join("fedora-kernel-manager");
        let _ = fs::create_dir_all(&directory);
        let path = directory.join("kernel-manager.log");
        let previous = directory.join("kernel-manager.previous.log");
        if fs::metadata(&path).map(|metadata| metadata.len() > 512 * 1024).unwrap_or(false) {
            let _ = fs::remove_file(&previous);
            let _ = fs::rename(&path, &previous);
        }
        Self { path }
    }

    fn event(&self, message: impl AsRef<str>) {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|time| time.as_secs())
            .unwrap_or_default();
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = writeln!(file, "[{timestamp}] {}", message.as_ref());
        }
    }

    fn directory(&self) -> PathBuf {
        self.path.parent().unwrap_or_else(|| std::path::Path::new(".")).to_path_buf()
    }
}

/// Mantém um único processo `bash` elevado (via pkexec) vivo durante toda a
/// sessão do aplicativo. A primeira ação privilegiada pede a senha (popup
/// gráfico do polkit); todas as ações seguintes reaproveitam essa mesma
/// sessão sem pedir senha de novo, até o app ser fechado.
///
/// `run` é bloqueante e deve sempre ser chamado a partir de uma thread de
/// background (via `run_in_background`) — nunca diretamente na thread
/// principal do GTK, para não travar a interface enquanto o polkit aguarda
/// a senha do usuário.
#[derive(Clone)]
struct RootSession {
    inner: Arc<Mutex<Option<RootSessionInner>>>,
}

struct RootSessionInner {
    child: Child,
    stdout: BufReader<std::process::ChildStdout>,
}

impl RootSession {
    fn new() -> Self {
        Self { inner: Arc::new(Mutex::new(None)) }
    }

    fn spawn() -> std::io::Result<RootSessionInner> {
        let mut child = Command::new("pkexec")
            .args(["bash", "--noprofile", "--norc"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // Cria um grupo de processos próprio (pgid = pid) para que, se
            // precisarmos matar por timeout, consigamos derrubar também os
            // filhos (ex.: um `dnf` travado), não só o bash em si.
            .process_group(0)
            .spawn()?;
        let stdout = BufReader::new(child.stdout.take().expect("stdout piped"));
        // Faz o shell redirecionar seu próprio stderr para o stdout a partir
        // de agora, assim os comandos seguintes têm saída e erro combinados
        // (equivalente ao `stderr=subprocess.STDOUT` do protótipo Python).
        if let Some(stdin) = child.stdin.as_mut() {
            let _ = writeln!(stdin, "exec 2>&1");
        }
        Ok(RootSessionInner { child, stdout })
    }

    /// Executa `cmd_str` (uma linha de shell) na sessão root persistente.
    /// Retorna (código de saída, saída completa combinada).
    fn run(&self, cmd_str: &str) -> CommandResult {
        let mut guard = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };

        if guard.is_none() {
            match Self::spawn() {
                Ok(session) => *guard = Some(session),
                Err(error) => {
                    return CommandResult {
                        success: false,
                        status: 126,
                        output: format!("Não foi possível iniciar a sessão privilegiada (pkexec): {error}"),
                    };
                }
            }
        }

        let marker = format!(
            "__KMGR_{}__",
            SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default()
        );

        let session = guard.as_mut().expect("sessão root recém-criada");
        let pid = session.child.id();
        let write_result = session
            .child
            .stdin
            .as_mut()
            .ok_or_else(|| std::io::Error::other("stdin da sessão root indisponível"))
            .and_then(|stdin| writeln!(stdin, "{cmd_str}\necho {marker}:$?"));

        if write_result.is_err() {
            // A sessão morreu (ex.: usuário cancelou a senha). Descarta e
            // deixa a próxima chamada tentar recriar do zero.
            *guard = None;
            return CommandResult {
                success: false,
                status: 126,
                output: "Sessão privilegiada encerrada (senha cancelada?).".to_owned(),
            };
        }

        // Watchdog: se o comando não terminar dentro do prazo, mata o grupo
        // de processos por PID (sem depender do Mutex, que fica ocupado por
        // este método até o fim). Isso garante que a leitura abaixo nunca
        // fica bloqueada para sempre.
        let timed_out = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let timed_out_for_watchdog = timed_out.clone();
        let finished_for_watchdog = finished.clone();
        thread::spawn(move || {
            thread::sleep(COMMAND_TIMEOUT);
            if !finished_for_watchdog.load(Ordering::SeqCst) {
                timed_out_for_watchdog.store(true, Ordering::SeqCst);
                // pid negativo = mata o grupo de processos inteiro (bash + filhos, ex.: dnf)
                let _ = Command::new("kill").arg("-KILL").arg(format!("-{pid}")).status();
            }
        });

        let mut lines = Vec::new();
        let status: i32;
        loop {
            let mut line = String::new();
            match session.stdout.read_line(&mut line) {
                Ok(0) => {
                    status = 126;
                    if timed_out.load(Ordering::SeqCst) {
                        lines.push(format!(
                            "(tempo esgotado após {}s sem resposta — comando cancelado)",
                            COMMAND_TIMEOUT.as_secs()
                        ));
                    } else {
                        lines.push("(sessão privilegiada encerrou inesperadamente)".to_owned());
                    }
                    *guard = None;
                    break;
                }
                Ok(_) => {
                    let trimmed = line.trim_end_matches('\n');
                    if let Some(rest) = trimmed.strip_prefix(&marker) {
                        status = rest.trim_start_matches(':').trim().parse().unwrap_or(1);
                        break;
                    }
                    lines.push(trimmed.to_owned());
                }
                Err(_) => {
                    status = 124;
                    break;
                }
            }
        }
        finished.store(true, Ordering::SeqCst);

        CommandResult { success: status == 0, status, output: lines.join("\n") }
    }

    /// Encerra a sessão root, se houver uma aberta. Chamado ao fechar a janela.
    fn shutdown(&self) {
        let mut guard = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(mut session) = guard.take() {
            if let Some(stdin) = session.child.stdin.as_mut() {
                let _ = writeln!(stdin, "exit");
            }
            let _ = session.child.kill();
            let _ = session.child.wait();
        }
    }
}

fn main() {
    let app = Application::builder().application_id(APP_ID).build();
    app.connect_activate(build_ui);
    app.run();
}

fn build_ui(app: &Application) {
    let logger = Logger::new();
    logger.event("Aplicação iniciada.");
    let root = RootSession::new();
    let window = ApplicationWindow::builder()
        .application(app)
        .title("Kernel Manager")
        .default_width(920)
        .default_height(650)
        .build();

    let root_for_close = root.clone();
    let logger_for_close = logger.clone();
    window.connect_close_request(move |_| {
        logger_for_close.event("Encerrando aplicação, finalizando sessão privilegiada se houver.");
        root_for_close.shutdown();
        glib::Propagation::Proceed
    });

    populate_window(&window, &logger, &root);
    window.present();
}

fn populate_window(window: &ApplicationWindow, logger: &Logger, root: &RootSession) {
    logger.event("Atualizando informações exibidas na interface.");

    let header = HeaderBar::new();
    header.set_title_widget(Some(&Label::new(Some("Kernel Manager"))));

    let refresh = Button::builder().icon_name("view-refresh-symbolic").tooltip_text("Atualizar informações").build();
    let window_for_refresh = window.clone();
    let logger_for_refresh = logger.clone();
    let root_for_refresh = root.clone();
    refresh.connect_clicked(move |_| populate_window(&window_for_refresh, &logger_for_refresh, &root_for_refresh));
    header.pack_end(&refresh);

    let stack = ViewStack::new();
    stack.set_vexpand(true);
    let kernels = installed_kernels(logger);
    let default_kernel = configured_default_kernel(logger, root);
    stack.add_titled_with_icon(&overview(&kernels, default_kernel.as_deref()), Some("overview"), "Visão geral", "view-grid-symbolic");
    stack.add_titled_with_icon(&kernels_page(window, &kernels, default_kernel.as_deref(), logger, root), Some("kernels"), "Kernels instalados", "drive-harddisk-symbolic");
    stack.add_titled_with_icon(&updates_page(logger, root), Some("updates"), "Atualizações", "software-update-available-symbolic");
    stack.add_titled_with_icon(&install_page(logger, root), Some("install"), "Instalar Kernel", "list-add-symbolic");
    stack.add_titled_with_icon(&sources(logger), Some("sources"), "Fontes", "network-server-symbolic");

    let switcher = adw::ViewSwitcherBar::builder().stack(&stack).reveal(true).build();
    let content = Box::new(Orientation::Vertical, 0);
    content.append(&stack);
    content.append(&switcher);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&content));
    window.set_content(Some(&toolbar));
}

fn page() -> (ScrolledWindow, Box) {
    let scroll = ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    let content = Box::new(Orientation::Vertical, 0);
    scroll.set_child(Some(&content));
    (scroll, content)
}

fn overview(kernels: &[KernelEntry], default_kernel: Option<&str>) -> ScrolledWindow {
    let (scroll, content) = page();
    content.set_margin_top(32);
    content.set_margin_bottom(32);
    content.set_margin_start(72);
    content.set_margin_end(72);
    content.set_spacing(24);

    let title = Label::new(Some("Seu sistema de inicialização"));
    title.add_css_class("title-1");
    title.set_halign(Align::Start);
    content.append(&title);

    let subtitle = Label::new(Some("Acompanhe o kernel ativo e mantenha uma opção segura para voltar caso algo dê errado."));
    subtitle.add_css_class("dim-label");
    subtitle.set_wrap(true);
    subtitle.set_halign(Align::Start);
    content.append(&subtitle);

    let running = PreferencesGroup::builder().title("Em execução").build();
    let active_version = running_kernel();
    let active = ActionRow::builder()
        .title(&active_version)
        .subtitle("Kernel em uso agora")
        .build();
    active.add_prefix(&status_icon("emblem-ok-symbolic", "success"));
    active.add_suffix(&badge("Ativo"));
    running.add(&active);

    let (default_title, default_subtitle) = match default_kernel {
        Some(version) => (version, "Kernel escolhido para a próxima inicialização"),
        None => ("Não foi possível ler o padrão", "Use Atualizar após autenticar ou defina uma versão na aba de kernels."),
    };
    let default = ActionRow::builder()
        .title(default_title)
        .subtitle(default_subtitle)
        .build();
    default.add_prefix(&status_icon("starred-symbolic", "accent"));
    default.add_suffix(&badge("Padrão"));
    running.add(&default);
    content.append(&running);

    let safety = PreferencesGroup::builder().title("Proteção").build();
    let fallback = ActionRow::builder()
        .title("Kernel de recuperação disponível")
        .subtitle("O gerenciador nunca remove o kernel em uso nem a última opção de retorno.")
        .build();
    fallback.add_prefix(&status_icon("security-high-symbolic", "success"));
    safety.add(&fallback);
    content.append(&safety);

    let notice = Label::new(Some(&format!("{} kernel(s) instalado(s) detectado(s). A única ação disponível é definir explicitamente o kernel padrão.", kernels.len())));
    notice.add_css_class("dim-label");
    notice.set_wrap(true);
    notice.set_halign(Align::Start);
    content.append(&notice);
    scroll
}

fn kernels_page(
    window: &ApplicationWindow,
    kernels: &[KernelEntry],
    default_kernel: Option<&str>,
    logger: &Logger,
    root: &RootSession,
) -> ScrolledWindow {
    let (scroll, content) = page();
    content.set_margin_top(32);
    content.set_margin_bottom(32);
    content.set_margin_start(72);
    content.set_margin_end(72);
    content.set_spacing(20);

    let title = Label::new(Some("Kernels instalados"));
    title.add_css_class("title-1");
    title.set_halign(Align::Start);
    content.append(&title);

    let list = ListBox::new();
    list.add_css_class("boxed-list");
    list.set_selection_mode(SelectionMode::Single);
    let running = running_kernel();
    for kernel in kernels {
        let state = if kernel.version == running {
            "Em execução"
        } else if Some(kernel.version.as_str()) == default_kernel {
            "Padrão"
        } else {
            "Instalado"
        };
        list.append(&kernel_row(&kernel.version, &kernel.kind, state));
    }
    content.append(&list);

    let actions = Box::new(Orientation::Horizontal, 12);
    let set_default = Button::with_label("Definir como padrão");
    set_default.set_sensitive(false);
    set_default.set_tooltip_text(Some("Escolha primeiro um kernel na lista"));
    let remove = Button::with_label("Remover selecionado");
    remove.add_css_class("destructive-action");
    remove.set_sensitive(false);
    actions.append(&set_default);
    actions.append(&remove);
    content.append(&actions);

    let feedback = Label::new(None);
    feedback.set_halign(Align::Start);
    feedback.set_wrap(true);
    feedback.add_css_class("dim-label");
    content.append(&feedback);

    let selected = Rc::new(RefCell::new(None::<KernelEntry>));
    let entries = Rc::new(kernels.to_vec());
    let selected_for_list = selected.clone();
    let set_default_for_list = set_default.clone();
    let remove_for_list = remove.clone();
    let default_for_list = default_kernel.map(str::to_owned);
    let running_for_list = running.clone();
    let logger_for_list = logger.clone();
    list.connect_row_selected(move |_, row| {
        let choice = row.and_then(|row| entries.get(row.index() as usize)).cloned();
        let is_default = choice
            .as_ref()
            .map(|kernel| Some(kernel.version.as_str()) == default_for_list.as_deref())
            .unwrap_or(false);
        let is_running = choice
            .as_ref()
            .map(|kernel| kernel.version == running_for_list)
            .unwrap_or(false);
        logger_for_list.event(format!(
            "Linha selecionada: {:?} | padrão={is_default} rodando={is_running} | remove_habilitado={}",
            choice.as_ref().map(|k| &k.version),
            choice.is_some() && !is_default && !is_running
        ));
        set_default_for_list.set_sensitive(choice.is_some() && !is_default);
        set_default_for_list.set_tooltip_text(if is_default {
            Some("Este já é o kernel padrão")
        } else {
            Some("Definir o kernel selecionado para a próxima inicialização")
        });
        remove_for_list.set_sensitive(choice.is_some() && !is_default && !is_running);
        remove_for_list.set_tooltip_text(if is_running {
            Some("Não é possível remover o kernel em execução agora")
        } else if is_default {
            Some("Defina outro kernel como padrão antes de remover este")
        } else {
            Some("Remove este kernel permanentemente do sistema")
        });
        *selected_for_list.borrow_mut() = choice;
    });

    let selected_for_button = selected.clone();
    let window_for_button = window.clone();
    let logger_for_button = logger.clone();
    let root_for_button = root.clone();
    let window_for_refresh_after = window.clone();
    let logger_for_refresh_after = logger.clone();
    let root_for_refresh_after = root.clone();
    let feedback_for_default = feedback.clone();
    set_default.connect_clicked(move |_| {
        if let Some(kernel) = selected_for_button.borrow().clone() {
            confirm_default_change(
                &window_for_button,
                &kernel,
                &feedback_for_default,
                &logger_for_button,
                &root_for_button,
                {
                    let window = window_for_refresh_after.clone();
                    let logger = logger_for_refresh_after.clone();
                    let root = root_for_refresh_after.clone();
                    move || populate_window(&window, &logger, &root)
                },
            );
        }
    });
    let selected_for_remove = selected.clone();
    let window_for_remove = window.clone();
    let logger_for_remove = logger.clone();
    let root_for_remove = root.clone();
    let window_for_remove_refresh = window.clone();
    let logger_for_remove_refresh = logger.clone();
    let root_for_remove_refresh = root.clone();
    let feedback_for_remove = feedback.clone();
    remove.connect_clicked(move |_| {
        logger_for_remove.event("Clique em \"Remover selecionado\" recebido.");
        if let Some(kernel) = selected_for_remove.borrow().clone() {
            confirm_kernel_removal(
                &window_for_remove,
                &kernel,
                &feedback_for_remove,
                &logger_for_remove,
                &root_for_remove,
                {
                    let window = window_for_remove_refresh.clone();
                    let logger = logger_for_remove_refresh.clone();
                    let root = root_for_remove_refresh.clone();
                    move || populate_window(&window, &logger, &root)
                },
            );
        }
    });
    scroll
}

/// Encontra os pacotes RPM correspondentes a uma versão de kernel e remove
/// todos eles junto (ex.: `kernel-cachyos-core`, `kernel-cachyos-modules`,
/// etc. da mesma versão) — em vez de um `*versão*` cego, que poderia pegar
/// pacotes de outra coisa que só coincidentemente contém a mesma string.
fn remove_kernel_package(root: &RootSession, version: &str) -> CommandResult {
    let listed = run_command_result("rpm", &["-qa", "--qf", "%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n"]);
    if !listed.success {
        return CommandResult {
            success: false,
            status: 1,
            output: "Não foi possível listar os pacotes rpm instalados.".to_owned(),
        };
    }
    let candidates: Vec<&str> = listed
        .output
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("kernel") && line.contains(version))
        .collect();
    if candidates.is_empty() {
        return CommandResult {
            success: false,
            status: 1,
            output: format!("Nenhum pacote rpm correspondente à versão {version} foi encontrado."),
        };
    }
    let quoted = candidates.iter().map(|pkg| shell_quote(pkg)).collect::<Vec<_>>().join(" ");
    root.run(&format!("dnf remove -y {quoted}"))
}

fn confirm_kernel_removal(
    window: &ApplicationWindow,
    kernel: &KernelEntry,
    feedback: &Label,
    logger: &Logger,
    root: &RootSession,
    on_success: impl Fn() + 'static,
) {
    let dialog = AlertDialog::builder()
        .message("Remover este kernel?")
        .detail(&format!(
            "{} será removido permanentemente do sistema. Essa ação não pode ser desfeita.",
            kernel.version
        ))
        .modal(true)
        .buttons(["Cancelar", "Remover"])
        .cancel_button(0)
        .default_button(0)
        .build();

    let version = kernel.version.clone();
    let feedback = feedback.clone();
    let logger = logger.clone();
    let root = root.clone();
    dialog.choose(Some(window), None::<&gtk::gio::Cancellable>, move |result| {
        if let Ok(1) = result {
            logger.event(format!("Usuário solicitou remover o kernel {version}."));
            feedback.set_label("Removendo kernel…");

            let logger_for_result = logger.clone();
            let feedback_for_result = feedback.clone();
            let version_for_result = version.clone();
            run_in_background(
                move || remove_kernel_package(&root, &version),
                move |result| {
                    if result.success {
                        logger_for_result.event(format!("Kernel {version_for_result} removido com sucesso."));
                        feedback_for_result.set_label(&format!("Kernel {version_for_result} removido com sucesso."));
                        on_success();
                    } else {
                        logger_for_result.event(format!(
                            "Falha ao remover o kernel {version_for_result}: {}",
                            result.output
                        ));
                        feedback_for_result.set_label(&format!(
                            "Não foi possível remover o kernel (código {}). Veja os registros para detalhes.",
                            result.status
                        ));
                    }
                },
            );
        } else {
            logger.event("Usuário cancelou a remoção do kernel.");
        }
    });
}

fn sources(logger: &Logger) -> ScrolledWindow {
    let (scroll, content) = page();
    content.set_valign(Align::Center);
    content.set_halign(Align::Center);

    let status = StatusPage::builder()
        .icon_name("network-server-symbolic")
        .title("Fontes de kernel")
        .description("Na primeira versão, somente os repositórios oficiais do Fedora estarão habilitados. Fontes como CachyOS e Nobara serão opções avançadas, sempre desativadas por padrão.")
        .build();
    content.append(&status);
    let open_logs = Button::with_label("Abrir pasta de registros");
    open_logs.set_halign(Align::Center);
    let log_directory = logger.directory();
    open_logs.connect_clicked(move |_| {
        let _ = Command::new("xdg-open").arg(&log_directory).spawn();
    });
    content.append(&open_logs);

    let credit = Label::new(Some("Feito por Rigo"));
    credit.add_css_class("dim-label");
    credit.set_halign(Align::Center);
    credit.set_margin_top(24);
    content.append(&credit);

    scroll
}

fn updates_page(logger: &Logger, root: &RootSession) -> ScrolledWindow {
    let (scroll, content) = page();
    content.set_margin_top(32);
    content.set_margin_bottom(32);
    content.set_margin_start(72);
    content.set_margin_end(72);
    content.set_spacing(16);

    let title = Label::new(Some("Atualizações de kernel"));
    title.add_css_class("title-1");
    title.set_halign(Align::Start);
    content.append(&title);
    let description = Label::new(Some("A busca e o download usam somente os repositórios já configurados no Fedora. Baixar não instala pacotes nem muda o kernel padrão."));
    description.set_wrap(true);
    description.set_halign(Align::Start);
    description.add_css_class("dim-label");
    content.append(&description);

    let controls = Box::new(Orientation::Horizontal, 12);
    let check = Button::with_label("Procurar atualizações");
    let download = Button::with_label("Baixar atualizações");
    download.set_sensitive(false);
    controls.append(&check);
    controls.append(&download);
    content.append(&controls);

    let feedback = Label::new(Some("Ainda não foi feita uma consulta."));
    feedback.set_halign(Align::Start);
    feedback.set_wrap(true);
    content.append(&feedback);

    let output = TextView::new();
    output.set_editable(false);
    output.set_monospace(true);
    output.set_wrap_mode(WrapMode::WordChar);
    output.set_vexpand(true);
    let output_scroll = ScrolledWindow::new();
    output_scroll.set_min_content_height(220);
    output_scroll.set_child(Some(&output));
    content.append(&output_scroll);

    let logger_for_check = logger.clone();
    let feedback_for_check = feedback.clone();
    let output_for_check = output.clone();
    let download_for_check = download.clone();
    let root_for_check = root.clone();
    check.connect_clicked(move |_| {
        feedback_for_check.set_label("Consultando repositórios…");
        download_for_check.set_sensitive(false);
        logger_for_check.event("Consulta de atualizações de kernel iniciada.");
        let logger_for_result = logger_for_check.clone();
        let feedback_for_result = feedback_for_check.clone();
        let output_for_result = output_for_check.clone();
        let download_for_result = download_for_check.clone();
        let root_for_work = root_for_check.clone();
        run_in_background(move || check_kernel_updates(&root_for_work), move |result| {
            output_for_result.buffer().set_text(&result.output);
            if result.status == 100 {
                feedback_for_result.set_label("Atualizações disponíveis. Você pode baixá-las para o cache local.");
                download_for_result.set_sensitive(true);
                logger_for_result.event("Atualizações de kernel disponíveis.");
            } else if result.success {
                feedback_for_result.set_label("Nenhuma atualização de kernel disponível.");
                logger_for_result.event("Nenhuma atualização de kernel disponível.");
            } else {
                feedback_for_result.set_label("Não foi possível consultar atualizações. Veja os detalhes abaixo e os registros.");
                logger_for_result.event(format!("Consulta de atualizações falhou: código {}.", result.status));
            }
        });
    });

    let logger_for_download = logger.clone();
    let feedback_for_download = feedback.clone();
    let output_for_download = output.clone();
    let root_for_download = root.clone();
    download.connect_clicked(move |_| {
        confirm_download(&logger_for_download, &feedback_for_download, &output_for_download, &root_for_download);
    });
    scroll
}

/// Lista pacotes de kernel disponíveis nos repositórios habilitados (incluindo
/// COPRs já ativados, como o do CachyOS) que ainda não estão instalados.
///
/// Não usa a sessão privilegiada: consultar o que está disponível nos
/// repositórios é uma operação de leitura que não precisa de root, e usar
/// `pkexec` aqui só adicionaria lentidão sem necessidade. Tenta primeiro
/// somente com o cache local (quase instantâneo); só faz uma consulta "ao
/// vivo" (mais lenta, bate na rede) se o cache não tiver nada aproveitável.
fn available_kernel_packages() -> Vec<String> {
    let cached = run_command_result(
        "dnf",
        &[
            "repoquery",
            "-C",
            "--available",
            "--qf",
            "%{name}-%{version}-%{release}.%{arch}\n",
            "kernel",
            "kernel-core",
            "kernel-cachyos",
            "kernel-longterm",
            "kernel-vanilla*",
        ],
    );

    let result = if cached.success && !cached.output.trim().is_empty() {
        cached
    } else {
        run_command_result(
            "dnf",
            &[
                "repoquery",
                "--available",
                "--qf",
                "%{name}-%{version}-%{release}.%{arch}\n",
                "kernel",
                "kernel-core",
                "kernel-cachyos",
            ],
        )
    };

    let mut seen = HashSet::new();
    let mut packages = Vec::new();
    for line in result.output.lines() {
        let line = line.trim();
        // Só aceita linhas que realmente parecem um pacote de kernel — isso
        // também descarta mensagens de progresso do próprio dnf (ex.:
        // "Atualizando e carregando repositórios...") que às vezes acabam
        // misturadas na saída combinada de stdout+stderr.
        if !line.starts_with("kernel") || line.ends_with(".src") {
            continue;
        }
        let blocked = ["rescue", "debug", "devel", "modules", "headers", "tools"];
        if blocked.iter().any(|word| line.contains(word)) {
            continue;
        }
        if seen.insert(line.to_owned()) {
            packages.push(line.to_owned());
        }
    }
    packages.sort();
    packages
}

fn install_kernel_package(root: &RootSession, package: &str) -> CommandResult {
    root.run(&format!("dnf install -y {}", shell_quote(package)))
}

/// Habilita o COPR do kernel CachyOS e instala o pacote, num único comando
/// (assim se o `copr enable` falhar, o `install` nem chega a rodar).
fn install_cachyos_kernel(root: &RootSession) -> CommandResult {
    root.run("dnf copr enable -y bieszczaders/kernel-cachyos && dnf install -y kernel-cachyos")
}

fn install_page(logger: &Logger, root: &RootSession) -> ScrolledWindow {
    let (scroll, content) = page();
    content.set_margin_top(32);
    content.set_margin_bottom(32);
    content.set_margin_start(72);
    content.set_margin_end(72);
    content.set_spacing(16);

    let title = Label::new(Some("Instalar um kernel"));
    title.add_css_class("title-1");
    title.set_halign(Align::Start);
    content.append(&title);
    let description = Label::new(Some(
        "Procura pacotes de kernel disponíveis nos repositórios habilitados (Fedora e COPRs ativos) \
         que ainda não estão instalados. Instalar não remove nem altera o kernel padrão atual.",
    ));
    description.set_wrap(true);
    description.set_halign(Align::Start);
    description.add_css_class("dim-label");
    content.append(&description);

    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Filtrar pacotes…"));
    content.append(&search);

    let list = ListBox::new();
    list.set_selection_mode(SelectionMode::Single);
    list.add_css_class("boxed-list");
    let list_scroll = ScrolledWindow::new();
    list_scroll.set_min_content_height(200);
    list_scroll.set_child(Some(&list));
    content.append(&list_scroll);

    let all_packages: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let selected_package: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

    let controls = Box::new(Orientation::Horizontal, 12);
    let refresh_list = Button::with_label("Buscar pacotes disponíveis");
    let install = Button::with_label("Instalar selecionado");
    install.add_css_class("suggested-action");
    install.set_sensitive(false);
    let install_cachy = Button::with_label("Baixar Kernel CachyOS");
    controls.append(&refresh_list);
    controls.append(&install);
    controls.append(&install_cachy);
    content.append(&controls);

    let feedback = Label::new(Some("Clique em \"Buscar pacotes disponíveis\" para começar."));
    feedback.set_halign(Align::Start);
    feedback.set_wrap(true);
    content.append(&feedback);

    let output = TextView::new();
    output.set_editable(false);
    output.set_monospace(true);
    output.set_wrap_mode(WrapMode::WordChar);
    output.set_vexpand(true);
    let output_scroll = ScrolledWindow::new();
    output_scroll.set_min_content_height(160);
    output_scroll.set_child(Some(&output));
    content.append(&output_scroll);

    fn rebuild_list(list: &ListBox, packages: &[String], query: &str) {
        while let Some(row) = list.row_at_index(0) {
            list.remove(&row);
        }
        let query = query.to_lowercase();
        for pkg in packages {
            if !query.is_empty() && !pkg.to_lowercase().contains(&query) {
                continue;
            }
            let row = ListBoxRow::new();
            let label = Label::new(Some(pkg));
            label.set_halign(Align::Start);
            label.set_margin_top(6);
            label.set_margin_bottom(6);
            label.set_margin_start(10);
            label.set_margin_end(10);
            row.set_child(Some(&label));
            list.append(&row);
        }
    }

    let logger_for_refresh = logger.clone();
    let feedback_for_refresh = feedback.clone();
    let list_for_refresh = list.clone();
    let all_packages_for_refresh = all_packages.clone();
    let install_for_refresh = install.clone();
    let refresh_list_for_click = refresh_list.clone();
    refresh_list.connect_clicked(move |_| {
        feedback_for_refresh.set_label("Consultando pacotes disponíveis…");
        install_for_refresh.set_sensitive(false);
        refresh_list_for_click.set_sensitive(false);
        logger_for_refresh.event("Busca de pacotes de kernel disponíveis iniciada.");
        let logger_for_result = logger_for_refresh.clone();
        let feedback_for_result = feedback_for_refresh.clone();
        let list_for_result = list_for_refresh.clone();
        let all_packages_for_result = all_packages_for_refresh.clone();
        let refresh_list_for_result = refresh_list_for_click.clone();
        run_in_background(
            available_kernel_packages,
            move |packages| {
                refresh_list_for_result.set_sensitive(true);
                let count = packages.len();
                *all_packages_for_result.borrow_mut() = packages.clone();
                rebuild_list(&list_for_result, &packages, "");
                if count == 0 {
                    feedback_for_result.set_label("Nenhum pacote de kernel disponível encontrado (além dos já instalados).");
                } else {
                    feedback_for_result.set_label(&format!("{count} pacote(s) encontrado(s). Selecione um na lista."));
                }
                logger_for_result.event(format!("{count} pacote(s) de kernel disponível(is) encontrado(s)."));
            },
        );
    });

    let all_packages_for_search = all_packages.clone();
    let list_for_search = list.clone();
    search.connect_search_changed(move |entry| {
        rebuild_list(&list_for_search, &all_packages_for_search.borrow(), &entry.text());
    });

    let all_packages_for_select = all_packages.clone();
    let selected_for_select = selected_package.clone();
    let install_for_select = install.clone();
    list.connect_row_selected(move |_, row| {
        let choice = row.and_then(|row| {
            let index = row.index();
            all_packages_for_select.borrow().get(index as usize).cloned()
        });
        install_for_select.set_sensitive(choice.is_some());
        *selected_for_select.borrow_mut() = choice;
    });

    let logger_for_install = logger.clone();
    let feedback_for_install = feedback.clone();
    let output_for_install = output.clone();
    let selected_for_install = selected_package.clone();
    let root_for_install = root.clone();
    install.connect_clicked(move |_| {
        let Some(package) = selected_for_install.borrow().clone() else { return };
        feedback_for_install.set_label(&format!("Instalando {package}…"));
        logger_for_install.event(format!("Usuário solicitou instalar o pacote {package}."));
        let logger_for_result = logger_for_install.clone();
        let feedback_for_result = feedback_for_install.clone();
        let output_for_result = output_for_install.clone();
        let package_for_result = package.clone();
        let root_for_work = root_for_install.clone();
        run_in_background(
            move || install_kernel_package(&root_for_work, &package),
            move |result| {
                output_for_result.buffer().set_text(&result.output);
                if result.success {
                    feedback_for_result.set_label(&format!("{package_for_result} instalado com sucesso. Ele vai aparecer na aba \"Kernels instalados\" após atualizar."));
                    logger_for_result.event(format!("Pacote {package_for_result} instalado com sucesso."));
                } else {
                    feedback_for_result.set_label("Falha na instalação. Veja os detalhes abaixo.");
                    logger_for_result.event(format!("Falha ao instalar {package_for_result}: código {}.", result.status));
                }
            },
        );
    });

    let logger_for_cachy = logger.clone();
    let feedback_for_cachy = feedback.clone();
    let output_for_cachy = output.clone();
    let root_for_cachy = root.clone();
    install_cachy.connect_clicked(move |_| {
        feedback_for_cachy.set_label("Habilitando o repositório COPR do CachyOS e instalando o kernel…");
        logger_for_cachy.event("Usuário solicitou instalar o Kernel CachyOS via COPR.");
        let logger_for_result = logger_for_cachy.clone();
        let feedback_for_result = feedback_for_cachy.clone();
        let output_for_result = output_for_cachy.clone();
        let root_for_work = root_for_cachy.clone();
        run_in_background(
            move || install_cachyos_kernel(&root_for_work),
            move |result| {
                output_for_result.buffer().set_text(&result.output);
                if result.success {
                    feedback_for_result.set_label("Kernel CachyOS instalado com sucesso. Ele vai aparecer na aba \"Kernels instalados\" após atualizar.");
                    logger_for_result.event("Kernel CachyOS instalado com sucesso via COPR.");
                } else {
                    feedback_for_result.set_label("Falha ao instalar o Kernel CachyOS. Veja os detalhes abaixo.");
                    logger_for_result.event(format!("Falha ao instalar Kernel CachyOS: código {}.", result.status));
                }
            },
        );
    });

    scroll
}

fn kernel_row(version: &str, subtitle: &str, state: &str) -> ListBoxRow {
    let row = ListBoxRow::new();
    let item = ActionRow::builder().title(version).subtitle(subtitle).build();
    item.add_suffix(&badge(state));
    row.set_child(Some(&item));
    row
}

fn badge(text: &str) -> Label {
    let badge = Label::new(Some(text));
    badge.add_css_class("caption");
    badge.add_css_class("accent");
    badge
}

fn status_icon(icon: &str, class: &str) -> gtk::Image {
    let image = gtk::Image::from_icon_name(icon);
    image.add_css_class(class);
    image
}

fn running_kernel() -> String {
    Command::new("uname")
        .arg("-r")
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "Não foi possível identificar".to_owned())
}

/// Executa `work` numa thread separada (não trava a UI) e entrega o resultado
/// de volta na thread principal do GTK via `glib::idle_add_local`, chamando
/// `callback` exatamente uma vez quando o resultado chegar. Genérico sobre o
/// tipo do resultado (`CommandResult`, `Vec<String>`, etc.).
fn run_in_background<T, F, C>(work: F, callback: C)
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
    C: FnOnce(T) + 'static,
{
    let (sender, receiver) = mpsc::channel::<T>();
    thread::spawn(move || {
        let result = work();
        let _ = sender.send(result);
    });

    let callback = RefCell::new(Some(callback));
    glib::source::idle_add_local(move || match receiver.try_recv() {
        Ok(result) => {
            if let Some(callback) = callback.borrow_mut().take() {
                callback(result);
            }
            glib::ControlFlow::Break
        }
        Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
        Err(mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
    });
}

/// Roda um comando e empacota stdout+stderr num único `CommandResult`,
/// nunca registrando a saída completa no log (só o código de status).
fn run_command_result(program: &str, args: &[&str]) -> CommandResult {
    match Command::new(program).args(args).output() {
        Ok(output) => {
            let status = output.status.code().unwrap_or(-1);
            let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !stderr.trim().is_empty() {
                if !combined.is_empty() {
                    combined.push('\n');
                }
                combined.push_str(stderr.trim());
            }
            CommandResult { success: output.status.success(), status, output: combined }
        }
        Err(error) => CommandResult {
            success: false,
            status: -1,
            output: format!("Falha ao iniciar {program}: {error}"),
        },
    }
}

/// `dnf check-update` sai com 100 quando há atualizações disponíveis, 0 quando
/// não há nada novo, e outro código em caso de erro real.
fn check_kernel_updates(root: &RootSession) -> CommandResult {
    root.run("dnf check-update kernel* kernel-cachyos*")
}

/// Só baixa os pacotes para o cache local do dnf — não instala nem altera
/// o kernel padrão, conforme os princípios do projeto.
fn download_kernel_updates(root: &RootSession) -> CommandResult {
    root.run("dnf upgrade --downloadonly -y kernel* kernel-cachyos*")
}

fn confirm_download(logger: &Logger, feedback: &Label, output: &TextView, root: &RootSession) {
    logger.event("Usuário solicitou baixar atualizações de kernel.");
    feedback.set_label("Baixando atualizações de kernel (isso não instala nada)…");
    let logger_for_result = logger.clone();
    let feedback_for_result = feedback.clone();
    let output_for_result = output.clone();
    let root = root.clone();
    run_in_background(move || download_kernel_updates(&root), move |result| {
        output_for_result.buffer().set_text(&result.output);
        if result.success {
            feedback_for_result.set_label(
                "Atualizações baixadas com sucesso. A instalação ainda não é feita por este aplicativo.",
            );
            logger_for_result.event("Download de atualizações de kernel concluído.");
        } else {
            feedback_for_result.set_label("Não foi possível baixar as atualizações. Veja os detalhes abaixo.");
            logger_for_result.event(format!("Falha ao baixar atualizações: código {}.", result.status));
        }
    });
}

fn installed_kernels(logger: &Logger) -> Vec<KernelEntry> {
    let output = match Command::new("rpm")
        .args(["-qa", "--qf", "%{NAME}\\t%{VERSION}-%{RELEASE}.%{ARCH}\\n"])
        .output()
    {
        Ok(output) if output.status.success() => output,
        _ => {
            logger.event("Falha ao consultar os kernels instalados pelo RPM.");
            return Vec::new();
        }
    };

    let mut seen = HashSet::new();
    let mut kernels = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let (name, version) = line.split_once('\t')?;
            let is_kernel_core = name == "kernel-core"
                || (name.starts_with("kernel-")
                    && name.ends_with("-core")
                    && !name.contains("modules"));
            if !is_kernel_core || !seen.insert(version.to_owned()) {
                return None;
            }
            let kind = if name.contains("cachyos") {
                "CachyOS"
            } else if name.contains("longterm") || name.contains("-lt") {
                "LongTerm"
            } else if name.contains("vanilla") {
                "Vanilla"
            } else if name == "kernel-core" {
                "Fedora"
            } else {
                "Kernel adicional"
            };
            Some(KernelEntry { version: version.to_owned(), kind: kind.to_owned() })
        })
        .collect::<Vec<_>>();
    kernels.sort_by(|left, right| right.version.cmp(&left.version));
    logger.event(format!("{} kernel(s) RPM detectado(s).", kernels.len()));
    kernels
}

fn configured_default_kernel(logger: &Logger, root: &RootSession) -> Option<String> {
    let result = root.run("grubby --default-kernel");
    if !result.success {
        logger.event(format!(
            "Não foi possível consultar o kernel padrão (código {}): {}",
            result.status, result.output
        ));
        return None;
    }
    // Procura, entre todas as linhas de saída, a que de fato contém o caminho do
    // kernel — em vez de exigir que a saída INTEIRA comece com o prefixo. Isso
    // evita falhas quando o grubby (ou algo no ambiente do shell root) imprime
    // avisos ou linhas extras antes do caminho de verdade.
    let version = result
        .output
        .lines()
        .rev()
        .find_map(|line| line.trim().strip_prefix("/boot/vmlinuz-"))
        .filter(|version| !version.is_empty());

    match version {
        Some(version) => {
            logger.event("Kernel padrão consultado com sucesso.");
            Some(version.to_owned())
        }
        None => {
            logger.event(format!(
                "grubby não retornou um caminho padrão reconhecível. Saída completa: {:?}",
                result.output
            ));
            None
        }
    }
}

/// Coloca aspas simples em `value` de forma segura para uso dentro de uma
/// linha de shell (equivalente ao `shlex.quote` do protótipo Python).
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn confirm_default_change(
    window: &ApplicationWindow,
    kernel: &KernelEntry,
    feedback: &Label,
    logger: &Logger,
    root: &RootSession,
    on_success: impl Fn() + 'static,
) {
    let dialog = AlertDialog::builder()
        .message("Definir kernel padrão?")
        .detail(&format!(
            "{} será usado na próxima inicialização. O kernel atual não será removido.",
            kernel.version
        ))
        .modal(true)
        .buttons(["Cancelar", "Definir como padrão"])
        .cancel_button(0)
        .default_button(1)
        .build();

    let version = kernel.version.clone();
    let feedback = feedback.clone();
    let logger = logger.clone();
    let root = root.clone();
    dialog.choose(Some(window), None::<&gtk::gio::Cancellable>, move |result| {
        if let Ok(1) = result {
            logger.event(format!("Usuário solicitou alterar o kernel padrão para {version}."));
            let target = format!("/boot/vmlinuz-{version}");
            let cmd = format!("grubby --set-default {}", shell_quote(&target));

            feedback.set_label("Autenticando e aplicando a alteração…");

            let logger_for_result = logger.clone();
            let feedback_for_result = feedback.clone();
            let version_for_result = version.clone();
            run_in_background(
                move || root.run(&cmd),
                move |result| {
                    if result.success {
                        logger_for_result.event(format!("Kernel padrão alterado com sucesso para {version_for_result}."));
                        feedback_for_result.set_label(&format!(
                            "Kernel padrão alterado para {version_for_result}. Ele será usado na próxima inicialização."
                        ));
                        on_success();
                    } else {
                        logger_for_result.event(format!(
                            "Falha ao alterar o kernel padrão (código {}).",
                            result.status
                        ));
                        feedback_for_result.set_label(&format!(
                            "Não foi possível aplicar a alteração (código {}). Veja os registros para detalhes.",
                            result.status
                        ));
                    }
                },
            );
        } else {
            logger.event("Usuário cancelou a confirmação de alteração do kernel padrão.");
        }
    });
}
