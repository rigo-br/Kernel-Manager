//! Monolito Core — gerenciamento de kernels (módulo do ecossistema Monolito).

mod distro;
mod i18n;
mod i18n_pt;
mod logic;
mod psycachy;
mod scripts;
mod sources;
mod system;

use adw::prelude::*;
use adw::{ActionRow, AlertDialog, Application, ApplicationWindow, HeaderBar, PreferencesGroup, ResponseAppearance, StatusPage, ViewStack};
use distro::Backend;
use gtk::glib;
use gtk::{Align, Box, Button, Label, ListBox, Orientation, ScrolledWindow, SelectionMode, TextView, WrapMode};
use i18n::{tr, trf};
use logic::{Capabilities, CommandResult, DefaultRead, ExtraKernel, KernelEntry};
use std::cell::RefCell;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use system::System;

const APP_ID: &str = "io.github.rigobr.MonolitoCore";

// ------------------------------------------------------------------ estado

#[derive(Default)]
struct AppState {
    /// Metapacotes que acompanham um kernel (Debian/Ubuntu): protegem o kernel mais novo da remoção.
    metas: Vec<logic::Meta>,
    kernels: Vec<KernelEntry>,
    /// Mensagem quando a consulta dos kernels instalados FALHOU (diferente de "não há kernels").
    load_error: Option<system::QueryError>,
    /// Versão em execução; "" quando não deu para identificar.
    running: String,
    /// `None` = ainda não lido; `Some(None)` = lido, sem padrão reconhecido.
    /// No Fedora/Debian ler o padrão pede senha, por isso só acontece quando a pessoa pede.
    default: Option<Option<String>>,
}

impl AppState {
    fn default_version(&self) -> Option<&str> {
        self.default.as_ref().and_then(|d| d.as_deref())
    }

    /// A MESMA regra pinta o selo "Padrão" e habilita o botão "Definir como padrão".
    ///
    /// Não depende de `caps.default_kernel`: no Arch o app não DEFINE o padrão, mas LÊ do
    /// bootloader, e o selo tem que aparecer mesmo assim.
    fn is_default(&self, entry: &KernelEntry) -> bool {
        match self.default_version() {
            Some(default) => entry.version == default || logic::kernel_matches_running(&entry.version, default),
            None => false,
        }
    }
}

struct KernelsView {
    list: ListBox,
    set_default: Button,
    remove: Button,
    hint: Label,
    feedback: Label,
    copy: CopyDetails,
    selected: RefCell<Option<KernelEntry>>,
}

#[derive(Clone)]
struct Ctx {
    window: ApplicationWindow,
    sys: System,
    caps: Rc<Capabilities>,
    state: Rc<RefCell<AppState>>,
    overview: Box,
    kview: Rc<KernelsView>,
}


fn main() {
    // `--version` responde antes de iniciar o GTK (o launcher Monolito usa isto para mostrar a versão instalada).
    if std::env::args().skip(1).any(|a| a == "--version" || a == "-V") {
        println!("Monolito Core {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    i18n::set(i18n::detect());
    let app = Application::builder().application_id(APP_ID).build();
    app.connect_activate(build_ui);
    app.run();
}

fn build_ui(app: &Application) {
    let sys = System::new();
    let caps = sys.capabilities();

    let window = ApplicationWindow::builder().application(app).title("Monolito Core").default_width(920).default_height(650).build();
    let sys_for_close = sys.clone();
    window.connect_close_request(move |_| {
        sys_for_close.root.shutdown();
        glib::Propagation::Proceed
    });

    // Mesma estrutura das outras abas (título + subtítulo fixos); só o corpo é refeito a cada atualização.
    let (overview_scroll, overview_page) = scaffold(&tr("Overview"), &tr("Track the running kernel and keep a safe way back if something goes wrong."));
    let overview = Box::new(Orientation::Vertical, 24);
    overview_page.append(&overview);
    let kview = Rc::new(KernelsView {
        list: ListBox::new(),
        set_default: Button::with_label(&tr("Set as default")),
        remove: Button::with_label(&tr("Remove selected")),
        hint: Label::new(None),
        feedback: Label::new(None),
        copy: CopyDetails::new(),
        selected: RefCell::new(None),
    });
    let ctx = Ctx {
        window: window.clone(),
        sys,
        caps: Rc::new(caps),
        state: Rc::new(RefCell::new(AppState::default())),
        overview,
        kview,
    };

    // Distro sem suporte (imutável ou desconhecida): sem abas de ação, só Fontes e Sobre, e a
    // aba Fontes explica por que não há o que listar.
    let supported = ctx.caps.installed_list;

    let header = HeaderBar::new();
    header.set_title_widget(Some(&adw::WindowTitle::new("Monolito Core", "")));
    if supported {
        let refresh = Button::builder().icon_name("view-refresh-symbolic").tooltip_text(tr("Refresh")).build();
        refresh.connect_clicked(glib::clone!(
            #[strong]
            ctx,
            move |_| reload(&ctx)
        ));
        header.pack_end(&refresh);
    }

    let stack = ViewStack::new();
    stack.set_vexpand(true);
    if supported {
        stack.add_titled_with_icon(&overview_scroll, Some("overview"), &tr("Overview"), "view-grid-symbolic");
        stack.add_titled_with_icon(&kernels_page(&ctx), Some("kernels"), &tr("Installed kernels"), "drive-harddisk-symbolic");
        stack.add_titled_with_icon(&updates_page(&ctx), Some("updates"), &tr("Updates"), "software-update-available-symbolic");
        stack.add_titled_with_icon(&install_page(&ctx), Some("install"), &tr("Install a kernel"), "list-add-symbolic");
    }
    stack.add_titled_with_icon(&sources_page(&ctx), Some("sources"), &tr("Sources"), "network-server-symbolic");
    stack.add_titled_with_icon(&about_page(&ctx), Some("about"), &tr("About"), "help-about-symbolic");

    let switcher = adw::ViewSwitcherBar::builder().stack(&stack).reveal(true).build();
    let content = Box::new(Orientation::Vertical, 0);
    content.append(&stack);
    content.append(&switcher);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&content));
    window.set_content(Some(&toolbar));
    window.present();

    if supported {
        reload(&ctx);
    }
}

// ------------------------------------------------------------------ utilidades de UI

fn page(spacing: i32) -> (ScrolledWindow, Box) {
    let scroll = ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    let content = Box::new(Orientation::Vertical, spacing);
    content.set_margin_top(32);
    content.set_margin_bottom(32);
    content.set_margin_start(72);
    content.set_margin_end(72);
    scroll.set_child(Some(&content));
    (scroll, content)
}

fn scaffold(title: &str, subtitle: &str) -> (ScrolledWindow, Box) {
    let (scroll, content) = page(16);
    let title_label = Label::new(Some(title));
    title_label.add_css_class("title-1");
    title_label.set_halign(Align::Start);
    content.append(&title_label);
    if !subtitle.is_empty() {
        content.append(&dim_label(subtitle));
    }
    (scroll, content)
}

fn dim_label(text: &str) -> Label {
    let label = Label::new(Some(text));
    label.add_css_class("dim-label");
    label.set_wrap(true);
    label.set_halign(Align::Start);
    label
}

/// Selo de estado numa linha. A cor diz o que ele é: `success` = em uso agora, `accent` = o que o
/// bootloader inicia, `dim-label` = só instalado. Antes todos eram azuis e nada se destacava.
fn badge(text: &str, class: &str) -> Label {
    let badge = Label::new(Some(text));
    badge.add_css_class("caption");
    badge.add_css_class(class);
    badge
}

fn status_icon(icon: &str, class: &str) -> gtk::Image {
    let image = gtk::Image::from_icon_name(icon);
    image.add_css_class(class);
    image
}

fn output_view(min_height: i32) -> (TextView, ScrolledWindow) {
    let view = TextView::new();
    view.set_editable(false);
    view.set_monospace(true);
    view.set_wrap_mode(WrapMode::WordChar);
    view.set_vexpand(true);
    for set in [TextView::set_left_margin, TextView::set_right_margin, TextView::set_top_margin, TextView::set_bottom_margin] {
        set(&view, 10);
    }
    let scroll = ScrolledWindow::new();
    // `card`: contorno e cantos arredondados como as listas; sem isso a área branca se perdia no fundo.
    scroll.add_css_class("card");
    scroll.set_min_content_height(min_height);
    scroll.set_child(Some(&view));
    (view, scroll)
}

fn clear(container: &Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn clear_list(list: &ListBox) {
    while let Some(row) = list.row_at_index(0) {
        list.remove(&row);
    }
}

fn panic_text(payload: std::boxed::Box<dyn std::any::Any + Send>) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "internal error".to_owned())
}

/// Executa `work` numa thread separada (não trava a UI) e entrega o resultado
/// na thread principal do GTK, chamando `callback` exatamente uma vez.
///
/// Um pânico dentro de `work` chega como `Err(texto)`: sem isso o callback nunca
/// rodava, o feedback ficava congelado em "Removendo…" e os botões desabilitados
/// para sempre.
fn run_in_background<T, F, C>(work: F, callback: C)
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
    C: FnOnce(Result<T, String>) + 'static,
{
    let (sender, receiver) = mpsc::channel::<Result<T, String>>();
    thread::spawn(move || {
        let result = std::panic::catch_unwind(AssertUnwindSafe(work)).map_err(panic_text);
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

/// Diálogo de confirmação. A natureza destrutiva vem do chamador, nunca do texto.
fn confirm(ctx: &Ctx, heading: &str, body: &str, action: &str, destructive: bool, on_confirm: impl FnOnce() + 'static) {
    let dialog = AlertDialog::new(Some(heading), Some(body));
    dialog.add_response("cancel", &tr("Cancel"));
    dialog.add_response("confirm", action);
    dialog.set_response_appearance("confirm", if destructive { ResponseAppearance::Destructive } else { ResponseAppearance::Suggested });
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.choose(Some(&ctx.window), None::<&gtk::gio::Cancellable>, move |response| {
        if response == "confirm" {
            on_confirm();
        }
    });
}

fn inform(ctx: &Ctx, heading: &str, body: &str) {
    let dialog = AlertDialog::new(Some(heading), Some(body));
    dialog.add_response("ok", &tr("OK"));
    dialog.choose(Some(&ctx.window), None::<&gtk::gio::Cancellable>, |_| {});
}

/// Botão opcional "Copiar detalhes do erro", reutilizado em todas as telas. Fica escondido até
/// haver uma falha com detalhes; ao clicar, copia o diagnóstico para a área de transferência e
/// mostra "Detalhes copiados" por alguns segundos. Nada é gravado em disco.
#[derive(Clone)]
struct CopyDetails {
    root: Box,
    text: Rc<RefCell<String>>,
    note: Label,
}

impl CopyDetails {
    fn new() -> Self {
        let root = Box::new(Orientation::Horizontal, 12);
        root.set_visible(false);
        root.set_halign(Align::Start);
        let button = Button::with_label(&tr("Copy error details"));
        button.set_tooltip_text(Some(&tr("Copies the technical details of this error, to send in a report. Nothing is saved.")));
        let note = Label::new(None);
        note.add_css_class("dim-label");
        note.set_visible(false);
        root.append(&button);
        root.append(&note);
        let text = Rc::new(RefCell::new(String::new()));
        button.connect_clicked(glib::clone!(
            #[strong]
            text,
            #[strong]
            note,
            move |button| {
                button.clipboard().set_text(&text.borrow());
                note.set_label(&tr("Details copied"));
                note.set_visible(true);
                glib::timeout_add_seconds_local_once(
                    3,
                    glib::clone!(
                        #[weak]
                        note,
                        move || note.set_visible(false)
                    ),
                );
            }
        ));
        Self { root, text, note }
    }

    fn widget(&self) -> &Box {
        &self.root
    }

    fn show(&self, diagnostic: String) {
        *self.text.borrow_mut() = diagnostic;
        self.note.set_visible(false);
        self.root.set_visible(true);
    }

    fn hide(&self) {
        self.text.borrow_mut().clear();
        self.note.set_visible(false);
        self.root.set_visible(false);
    }
}

/// Diagnóstico de uma operação que falhou. `result` é o que o comando devolveu (ou o texto do
/// pânico); `message` é o que a tela mostrou. Credenciais e a pasta pessoal são retiradas.
fn diagnostic_text(ctx: &Ctx, operation: &str, result: Option<&Result<CommandResult, String>>, message: &str) -> String {
    let (status, output) = match result {
        Some(Ok(r)) => (Some(r.status), r.output.as_str()),
        Some(Err(panic)) => (None, panic.as_str()),
        None => (None, ""),
    };
    let home = std::env::var("HOME").ok();
    let system = format!("{} [{}]", ctx.sys.distro.pretty, ctx.sys.distro.id);
    logic::build_diagnostic(&logic::Diagnostic {
        operation,
        app_version: env!("CARGO_PKG_VERSION"),
        system: &system,
        backend: &format!("{:?}", ctx.sys.backend),
        status,
        message,
        output,
        home: home.as_deref(),
    })
}

/// Texto de saída de uma operação: a saída do comando, ou a mensagem do pânico.
fn output_text(result: &Result<CommandResult, String>) -> String {
    match result {
        Ok(r) => r.output.clone(),
        Err(e) => e.clone(),
    }
}

/// Qual ação falhou: cada uma tem DOIS msgids, um para a exceção e outro para
/// código+saída (a ordem das palavras muda de idioma para idioma).
#[derive(Clone, Copy)]
enum Fail {
    SetDefault,
    Remove,
    CheckUpdates,
    InstallPackage,
    InstallExtra,
}

fn failure_text(kind: Fail, result: &Result<CommandResult, String>) -> String {
    match result {
        Err(e) => match kind {
            Fail::SetDefault => trf("Failed to set the default kernel: %s", &[e]),
            Fail::Remove => trf("Failed to remove the kernel: %s", &[e]),
            Fail::CheckUpdates => trf("Failed to query for updates: %s", &[e]),
            Fail::InstallPackage => trf("Failed to install the package: %s", &[e]),
            Fail::InstallExtra => trf("Failed to install the extra kernel: %s", &[e]),
        },
        Ok(r) => {
            let template = match kind {
                Fail::SetDefault => tr("Could not set the default kernel (code %d)%s"),
                Fail::Remove => tr("Could not remove the kernel (code %d)%s"),
                Fail::CheckUpdates => tr("Could not query for updates (code %d)%s"),
                Fail::InstallPackage => tr("Could not install the package (code %d)%s"),
                Fail::InstallExtra => tr("Could not install the extra kernel (code %d)%s"),
            };
            logic::format_failure(&template, r)
        }
    }
}

// ------------------------------------------------------------------ carregar / renderizar

fn reload(ctx: &Ctx) {
    clear(&ctx.overview);
    let spinner = gtk::Spinner::builder().spinning(true).halign(Align::Center).width_request(32).height_request(32).margin_top(48).build();
    let loading = dim_label(&tr("Reading the installed kernels…"));
    loading.set_halign(Align::Center);
    ctx.overview.append(&spinner);
    ctx.overview.append(&loading);

    let sys = ctx.sys.clone();
    let ctx = ctx.clone();
    // Tudo é lido numa thread: `rpm -qa` tem prazo de 45 s e nunca roda na thread da interface.
    run_in_background(
        move || {
            let kernels = sys.installed_kernels();
            let running = system::running_kernel();
            // No Arch o padrão sai de arquivos (sem senha), então já entra no estado
            // e a interface sabe qual kernel não pode ser removido.
            let default = if sys.backend == Backend::Arch { Some(sys.read_default_kernel()) } else { None };
            let metas = sys.kernel_metapackages();
            (kernels, running, default, metas)
        },
        move |result| match result {
            Err(error) => show_refresh_error(&ctx, &error, None),
            Ok((kernels, running, default, metas)) => {
                {
                    let mut state = ctx.state.borrow_mut();
                    match kernels {
                        Ok(list) => {
                            state.kernels = list;
                            state.load_error = None;
                        }
                        Err(error) => {
                            state.kernels.clear();
                            state.load_error = Some(error);
                        }
                    }
                    if running.is_empty() {
                    }
                    state.running = running;
                    state.metas = metas;
                    if let Some(DefaultRead::Known(version)) = default {
                        state.default = Some(version);
                    }
                }
                render(&ctx);
            }
        },
    );
}

fn show_refresh_error(ctx: &Ctx, message: &str, query: Option<&system::QueryError>) {
    ctx.kview.feedback.set_label(&trf("Error while updating: %s", &[&message]));
    let content = &ctx.overview;
    clear(content);
    let status = StatusPage::builder().icon_name("dialog-error-symbolic").title(tr("Could not read the kernel state")).description(message).build();
    content.append(&status);
    let retry = Button::with_label(&tr("Try again"));
    retry.add_css_class("pill");
    retry.add_css_class("suggested-action");
    retry.set_halign(Align::Center);
    retry.connect_clicked(glib::clone!(
        #[strong]
        ctx,
        move |_| reload(&ctx)
    ));
    content.append(&retry);
    // Erro de consulta: o mesmo botão opcional de copiar os detalhes.
    let copy = CopyDetails::new();
    copy.widget().set_halign(Align::Center);
    // Com a falha da consulta em mãos, o relatório leva o código de saída e a saída completa.
    let detail = query.map(|q| Ok(CommandResult::new(q.status, q.output.clone())));
    copy.show(diagnostic_text(ctx, "read installed kernels", detail.as_ref(), message));
    content.append(copy.widget());
}

fn render(ctx: &Ctx) {
    if let Some(error) = ctx.state.borrow().load_error.clone() {
        show_refresh_error(ctx, &error.message, Some(&error));
        fill_kernels(ctx);
        return;
    }
    fill_overview(ctx);
    fill_kernels(ctx);
}

/// Lê o kernel padrão do bootloader — a ÚNICA consulta que precisa de root, e por
/// isso só roda quando a pessoa pede (um popup de senha ao abrir o app, sem ninguém
/// ter clicado em nada, é um mau começo).
fn read_default(ctx: &Ctx) {
    if !ctx.caps.default_kernel {
        return;
    }
    ctx.kview.feedback.set_label(&tr("Authenticating to read the default kernel…"));
    let sys = ctx.sys.clone();
    let ctx = ctx.clone();
    run_in_background(
        move || sys.read_default_kernel(),
        move |result| {
            match result {
                Ok(DefaultRead::Known(version)) => {
                    ctx.kview.feedback.set_label("");
                    ctx.state.borrow_mut().default = Some(version);
                }
                Ok(DefaultRead::Unavailable(why)) => ctx.kview.feedback.set_label(&why),
                Err(error) => ctx.kview.feedback.set_label(&trf("Error while updating: %s", &[&error])),
            }
            render(&ctx);
        },
    );
}

fn fill_overview(ctx: &Ctx) {
    let content = &ctx.overview;
    clear(content);
    let state = ctx.state.borrow();
    let caps = &ctx.caps;

    let running_group = PreferencesGroup::builder().title(tr("Running")).build();
    let active_title = if state.running.is_empty() { tr("Could not identify") } else { state.running.clone() };
    let active = ActionRow::builder().title(active_title).subtitle(tr("Kernel in use right now")).build();
    active.add_prefix(&status_icon("emblem-ok-symbolic", "success"));
    active.add_suffix(&badge(&tr("Active"), "success"));
    running_group.add(&active);

    if caps.default_kernel {
        let known = state.default_version().map(str::to_owned);
        let (title, subtitle) = match &known {
            Some(version) => (version.clone(), tr("Kernel chosen for the next boot")),
            None => (
                tr("Could not read the default"),
                tr("Reading the bootloader asks for your password. Do it now, or set a version in the Installed kernels tab."),
            ),
        };
        let default = ActionRow::builder().title(title).subtitle(subtitle).build();
        default.set_subtitle_lines(0);
        default.add_prefix(&status_icon("starred-symbolic", "accent"));
        default.add_suffix(&badge(&tr("Default"), "accent"));
        if known.is_none() {
            // Botão explícito em vez de consulta automática: o app só pede a senha no
            // momento em que a pessoa decide que quer saber.
            let read = Button::with_label(&tr("Read it"));
            read.set_valign(Align::Center);
            read.connect_clicked(glib::clone!(
                #[strong]
                ctx,
                move |_| read_default(&ctx)
            ));
            default.add_suffix(&read);
        }
        running_group.add(&default);
    } else {
        // Duas razões caem aqui: a distro não deixa o app escolher o kernel (Arch) e
        // falta `pkexec`. O título distingue as duas — dizer "definido pelo
        // bootloader" num Fedora sem polkit afirmaria um fato que ninguém verificou.
        let title = if caps.privileged_reason.is_empty() { tr("Default set by the bootloader") } else { tr("The default kernel cannot be read") };
        let subtitle = if !caps.privileged_reason.is_empty() {
            caps.privileged_reason.clone()
        } else if !caps.unsupported_reason.is_empty() {
            caps.unsupported_reason.clone()
        } else {
            tr("This app does not change the default kernel on this distribution.")
        };
        let info = ActionRow::builder().title(title).subtitle(subtitle).build();
        info.set_subtitle_lines(0);
        info.add_prefix(&status_icon("dialog-information-symbolic", "accent"));
        running_group.add(&info);
    }
    content.append(&running_group);

    let safety = PreferencesGroup::builder().title(tr("Protection")).build();
    // O texto não pode afirmar um kernel de reserva que não existe: com um kernel só,
    // a máquina não tem para onde voltar, e a proteção de remoção não cria um.
    let fallback = if state.kernels.len() >= logic::MIN_KERNELS_AFTER_REMOVAL {
        let row = ActionRow::builder().title(tr("Fallback kernel available")).subtitle(tr("The manager never removes the kernel in use nor the last way back.")).build();
        row.add_prefix(&status_icon("security-high-symbolic", "success"));
        row
    } else {
        let row = ActionRow::builder()
            .title(tr("No fallback kernel"))
            .subtitle(tr("Only one kernel is installed. If it fails to boot there is no other to go back to. Install a second one in the Install a kernel tab."))
            .build();
        row.set_subtitle_lines(0);
        row.add_prefix(&status_icon("dialog-warning-symbolic", "warning"));
        row
    };
    safety.add(&fallback);
    content.append(&safety);

    // O texto diz QUAL é a ação disponível, e ela muda por distro: no Fedora/Debian o
    // app define o kernel padrão; no Arch o padrão é do bootloader e a única ação que
    // sobra é REMOVER.
    let notice = if caps.set_default {
        trf("Installed kernels detected: %d. The only action available is to explicitly set the default kernel.", &[&state.kernels.len()])
    } else {
        trf("Installed kernels detected: %d. The bootloader decides which one boots by default, so the action available here is to remove one of them.", &[&state.kernels.len()])
    };
    content.append(&dim_label(&notice));
}

// ------------------------------------------------------------------ aba Kernels instalados

fn kernels_page(ctx: &Ctx) -> ScrolledWindow {
    let (scroll, content) = scaffold(&tr("Installed kernels"), "");
    let view = &ctx.kview;

    view.list.add_css_class("boxed-list");
    view.list.set_selection_mode(SelectionMode::Single);
    content.append(&view.list);

    let actions = Box::new(Orientation::Horizontal, 12);
    view.remove.add_css_class("destructive-action");
    view.set_default.set_sensitive(false);
    view.remove.set_sensitive(false);
    actions.append(&view.set_default);
    actions.append(&view.remove);
    content.append(&actions);

    view.hint.add_css_class("dim-label");
    view.hint.set_wrap(true);
    view.hint.set_halign(Align::Start);
    view.hint.set_visible(false);
    content.append(&view.hint);

    view.feedback.set_halign(Align::Start);
    view.feedback.set_wrap(true);
    if !ctx.caps.privileged_reason.is_empty() {
        view.feedback.set_label(&ctx.caps.privileged_reason);
    }
    content.append(&view.feedback);
    content.append(view.copy.widget());

    view.list.connect_row_selected(glib::clone!(
        #[strong]
        ctx,
        move |_, row| {
            // `row.index()` pode ser -1; indexar com isso pegaria o ÚLTIMO kernel, que a
            // pessoa não escolheu — e o botão de remover age nele.
            let choice = row.and_then(|row| usize::try_from(row.index()).ok()).and_then(|i| ctx.state.borrow().kernels.get(i).cloned());
            *ctx.kview.selected.borrow_mut() = choice;
            sync_actions(&ctx);
        }
    ));
    view.set_default.connect_clicked(glib::clone!(
        #[strong]
        ctx,
        move |_| on_set_default(&ctx)
    ));
    view.remove.connect_clicked(glib::clone!(
        #[strong]
        ctx,
        move |_| on_remove(&ctx)
    ));
    scroll
}

fn fill_kernels(ctx: &Ctx) {
    let view = &ctx.kview;
    clear_list(&view.list);
    {
        let state = ctx.state.borrow();
        for entry in &state.kernels {
            let (label, class) = if logic::kernel_matches_running(&entry.version, &state.running) {
                (tr("Running"), "success")
            } else if state.is_default(entry) {
                (tr("Default"), "accent")
            } else {
                (tr("Installed"), "dim-label")
            };
            // ActionRow já é uma ListBoxRow: embrulhar numa segunda quebra foco e seleção.
            let row = ActionRow::builder().title(entry.version.as_str()).subtitle(logic::kind_label(&entry.kind)).build();
            row.add_suffix(&badge(&label, class));
            view.list.append(&row);
        }
        if let Some(error) = &state.load_error {
            view.feedback.set_label(&trf("Error while updating: %s", &[error]));
        }
    }
    // As linhas são NOVAS: a seleção antiga não aponta para nada que exista na tela.
    view.list.unselect_all();
    *view.selected.borrow_mut() = None;
    sync_actions(ctx);
}

/// Recalcula os dois botões. A decisão de remover NÃO é refeita aqui com regra
/// própria: é `logic::check_kernel_removal`, a mesma função que o comando destrutivo
/// consulta de novo no instante da remoção.
fn sync_actions(ctx: &Ctx) {
    let view = &ctx.kview;
    let state = ctx.state.borrow();
    let caps = &ctx.caps;
    let entry = view.selected.borrow().clone();

    view.set_default.set_visible(caps.set_default);
    view.remove.set_visible(caps.remove);

    let is_default = entry.as_ref().map(|e| state.is_default(e)).unwrap_or(false);
    view.set_default.set_sensitive(caps.set_default && entry.is_some() && !is_default);

    let mut allowed = false;
    let mut reason = String::new();
    if let (Some(entry), true) = (&entry, caps.remove) {
        if state.running.is_empty() {
            reason = tr("Could not identify the running kernel, so there is no way to check whether this one is safe to remove.");
        } else {
            // O padrão em cache pode não ter sido lido ainda (`None`): a regra 3 só se
            // aplica quando se sabe. O comando de remoção relê do bootloader.
            let verdict = logic::check_kernel_removal_full(entry, &state.running, state.default_version(), &state.kernels, &state.metas);
            allowed = verdict.allowed;
            reason = verdict.reason;
        }
    }
    view.remove.set_sensitive(allowed);
    // Botão cinza sem explicação é um beco sem saída: o motivo fica visível.
    view.hint.set_visible(!reason.is_empty());
    view.hint.set_label(&reason);
}

fn on_set_default(ctx: &Ctx) {
    let Some(entry) = ctx.kview.selected.borrow().clone() else { return };
    let body = trf("%s will be used on the next boot. The current kernel will not be removed.", &[&entry.version]);
    let ctx = ctx.clone();
    confirm(&ctx.clone(), &tr("Set the default kernel?"), &body, &tr("Set as default"), false, move || {
        ctx.kview.set_default.set_sensitive(false);
        ctx.kview.remove.set_sensitive(false);
        ctx.kview.feedback.set_label(&tr("Authenticating and applying the change…"));
        ctx.kview.copy.hide();

        let (sys, target) = (ctx.sys.clone(), entry.clone());
        run_in_background(move || sys.set_default_kernel(&target), move |result| {
            if matches!(&result, Ok(r) if r.success()) {
                ctx.kview.feedback.set_label(&trf("Default kernel changed to %s.", &[&entry.version]));
                // A consulta autenticada acabou de acontecer: o valor novo já é conhecido.
                ctx.state.borrow_mut().default = Some(Some(entry.version.clone()));
                reload(&ctx);
            } else {
                let message = failure_text(Fail::SetDefault, &result);
                ctx.kview.feedback.set_label(&message);
                ctx.kview.copy.show(diagnostic_text(&ctx, "set default kernel", Some(&result), &message));
                // As regras de segurança continuam valendo: rederiva os botões, não os religa na mão.
                sync_actions(&ctx);
            }
        });
    });
}

fn on_remove(ctx: &Ctx) {
    let Some(entry) = ctx.kview.selected.borrow().clone() else { return };
    // Botão desabilitado não explica nada: se chegar aqui por teclado, o motivo aparece.
    if ctx.kview.hint.is_visible() {
        inform(ctx, &tr("This kernel cannot be removed"), &ctx.kview.hint.label());
        return;
    }
    let body = trf("%s will be permanently removed from the system. This cannot be undone. At least one other kernel will stay installed as a fallback.", &[&entry.version]);
    let ctx = ctx.clone();
    confirm(&ctx.clone(), &tr("Remove this kernel?"), &body, &tr("Remove"), true, move || {
        ctx.kview.set_default.set_sensitive(false);
        ctx.kview.remove.set_sensitive(false);
        ctx.kview.feedback.set_label(&tr("Removing kernel…"));
        ctx.kview.copy.hide();

        let (sys, target) = (ctx.sys.clone(), entry.clone());
        run_in_background(move || sys.remove_kernel(&target), move |result| {
            if matches!(&result, Ok(r) if r.success()) {
                ctx.kview.feedback.set_label(&trf("Kernel %s removed successfully.", &[&entry.version]));
                reload(&ctx);
            } else {
                let message = failure_text(Fail::Remove, &result);
                ctx.kview.feedback.set_label(&message);
                ctx.kview.copy.show(diagnostic_text(&ctx, "remove kernel", Some(&result), &message));
                sync_actions(&ctx);
            }
        });
    });
}

// ------------------------------------------------------------------ aba Atualizações

fn updates_page(ctx: &Ctx) -> ScrolledWindow {
    let installs_too = logic::download_installs_too(ctx.sys.backend);
    // Sem `pkexec`, as duas ações desta aba vão para a sessão root. Elas são desligadas —
    // e o motivo fica escrito, em vez de um botão cinza sem explicação.
    let subtitle = if installs_too {
        tr("No Arch there is no “download only”: syncing the repositories and installing happen together, because syncing on its own leaves the system in a partial-update state. The button below updates the whole system and may restart the machine.")
    } else {
        tr("Searching and downloading use only the repositories already configured. Downloading installs no packages and does not change the default kernel.")
    };
    let (scroll, content) = scaffold(&tr("Kernel updates"), &subtitle);

    let controls = Box::new(Orientation::Horizontal, 12);
    let check = Button::with_label(&tr("Look for updates"));
    let download = Button::with_label(&if installs_too { tr("Update system") } else { tr("Download updates") });
    download.set_sensitive(false);
    check.set_sensitive(ctx.caps.check_updates);
    controls.append(&check);
    controls.append(&download);
    content.append(&controls);

    let feedback = Label::new(Some(&if ctx.caps.privileged_reason.is_empty() { tr("No query has been made yet.") } else { ctx.caps.privileged_reason.clone() }));
    feedback.set_halign(Align::Start);
    feedback.set_wrap(true);
    content.append(&feedback);

    let copy = CopyDetails::new();
    content.append(copy.widget());

    let (output, output_scroll) = output_view(200);
    content.append(&output_scroll);

    check.connect_clicked(glib::clone!(
        #[strong]
        ctx,
        #[strong]
        feedback,
        #[strong]
        output,
        #[strong]
        download,
        #[strong]
        copy,
        move |_| {
            feedback.set_label(&tr("Querying repositories…"));
            download.set_sensitive(false);
            copy.hide();
            let sys = ctx.sys.clone();
            let (ctx, feedback, output, download, copy) = (ctx.clone(), feedback.clone(), output.clone(), download.clone(), copy.clone());
            run_in_background(move || sys.check_kernel_updates(), move |result| {
                output.buffer().set_text(&output_text(&result));
                let failure = match &result {
                    Err(_) => Some(failure_text(Fail::CheckUpdates, &result)),
                    Ok(r) if r.status == 100 => {
                        feedback.set_label(&tr("Updates available. You can download them to the local cache."));
                        download.set_sensitive(true);
                        None
                    }
                    Ok(r) if r.success() => {
                        feedback.set_label(&tr("No kernel update available."));
                        None
                    }
                    Ok(_) => Some(tr("Could not query for updates. See the details below.")),
                };
                if let Some(message) = failure {
                    feedback.set_label(&message);
                    copy.show(diagnostic_text(&ctx, "check kernel updates", Some(&result), &message));
                }
            });
        }
    ));

    download.connect_clicked(glib::clone!(
        #[strong]
        ctx,
        #[strong]
        feedback,
        #[strong]
        output,
        #[strong]
        copy,
        move |_| {
            feedback.set_label(&if installs_too { tr("Updating the system (sync and install together)…") } else { tr("Downloading kernel updates (this installs nothing)…") });
            copy.hide();
            let sys = ctx.sys.clone();
            let (ctx, feedback, output, copy) = (ctx.clone(), feedback.clone(), output.clone(), copy.clone());
            run_in_background(move || sys.download_kernel_updates(), move |result| {
                output.buffer().set_text(&output_text(&result));
                if matches!(&result, Ok(r) if r.success()) {
                    feedback.set_label(&if installs_too {
                        tr("System updated. Check whether there is a new kernel to set as default in the Overview tab.")
                    } else {
                        tr("Updates downloaded successfully. This app does not do the installation.")
                    });
                } else {
                    let message = tr("Could not download the updates. See the details below.");
                    feedback.set_label(&message);
                    copy.show(diagnostic_text(&ctx, "download kernel updates", Some(&result), &message));
                }
            });
        }
    ));
    scroll
}

// ------------------------------------------------------------------ aba Instalar Kernel

/// Uma linha legível por pacote: a VERSÃO em destaque, o nome do pacote e a arquitetura embaixo,
/// e o tipo (Vanilla, CachyOS...) como selo. Antes era a string inteira do rpm, igual para todos.
fn package_row(backend: Backend, package: &str) -> ActionRow {
    let info = logic::describe_package(backend, package);
    let (title, subtitle) = if info.version.is_empty() {
        (info.name.clone(), String::new())
    } else if info.arch.is_empty() {
        (info.version.clone(), info.name.clone())
    } else {
        (info.version.clone(), format!("{} · {}", info.name, info.arch))
    };
    let row = ActionRow::builder().title(glib::markup_escape_text(&title)).build();
    if !subtitle.is_empty() {
        row.set_subtitle(&glib::markup_escape_text(&subtitle));
    }
    // Kernel do próprio repositório da distro fica discreto; modificados (Vanilla, CachyOS, Zen...) chamam atenção.
    let plain = matches!(info.kind.as_str(), "Fedora" | "Generic" | "Kernel" | "Additional kernel");
    row.add_suffix(&badge(&logic::kind_label(&info.kind), if plain { "dim-label" } else { "accent" }));
    row
}

fn install_page(ctx: &Ctx) -> ScrolledWindow {
    // O texto fala em COPRs só no Fedora: no Ubuntu/Debian e no Arch ele descrevia uma
    // coisa que a distro não tem.
    let intro = if ctx.sys.backend == Backend::Fedora {
        tr("Looks for available kernel packages (Fedora and enabled COPRs) that are not installed yet. Installing does not remove or change the current default kernel.")
    } else {
        tr("Looks for available kernel packages in the enabled repositories that are not installed yet. Installing does not remove or change the current default kernel.")
    };
    let (scroll, content) = scaffold(&tr("Install a kernel"), &intro);

    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some(&tr("Filter packages…")));
    content.append(&search);

    let list = ListBox::new();
    list.set_selection_mode(SelectionMode::Single);
    list.add_css_class("boxed-list");
    let list_scroll = ScrolledWindow::new();
    // A lista é a protagonista da aba: ocupa todo o espaço livre (com 24 pacotes, 4 linhas
    // visíveis obrigavam a rolar o tempo todo), e rola por dentro quando passa disso.
    list_scroll.set_min_content_height(240);
    list_scroll.set_vexpand(true);
    list_scroll.set_child(Some(&list));
    content.set_vexpand(true);
    content.append(&list_scroll);

    // `all` é o resultado da busca; `shown` é o que está NA TELA agora. A seleção por
    // índice tem que olhar `shown`: com o filtro ligado, o índice da linha não é o
    // índice na lista completa, e instalaria outro pacote.
    let all: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let shown: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let selected: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

    let controls = Box::new(Orientation::Horizontal, 12);
    let search_button = Button::with_label(&tr("Search available packages"));
    let install = Button::with_label(&tr("Install selected"));
    install.add_css_class("suggested-action");
    install.set_sensitive(false);
    controls.append(&search_button);
    controls.append(&install);
    // Um botão por kernel modificado que esta distro oferece (Debian: XanMod e Liquorix).
    let extras: Vec<(ExtraKernel, Button)> = ctx.caps.extra_kernels.iter().map(|e| (e.clone(), Button::with_label(&e.label))).collect();
    let extras_box = Box::new(Orientation::Horizontal, 12);
    for (_, button) in &extras {
        extras_box.append(button);
    }
    content.append(&controls);
    if !extras.is_empty() {
        content.append(&extras_box);
    }

    let feedback = Label::new(Some(&if ctx.caps.privileged_reason.is_empty() {
        tr("Click \"Search available packages\" to start.")
    } else {
        ctx.caps.privileged_reason.clone()
    }));
    feedback.set_halign(Align::Start);
    feedback.set_wrap(true);
    content.append(&feedback);

    let copy = CopyDetails::new();
    content.append(copy.widget());

    let copy = CopyDetails::new();
    content.append(copy.widget());

    // A saída do comando só ocupa espaço quando há o que mostrar (antes era uma caixa vazia
    // enorme embaixo da lista).
    let (output, output_scroll) = output_view(140);
    output_scroll.set_vexpand(false);
    let revealer = gtk::Revealer::builder().child(&output_scroll).reveal_child(false).transition_type(gtk::RevealerTransitionType::SlideDown).build();
    content.append(&revealer);

    let can_install = ctx.caps.privileged_reason.is_empty();
    let backend = ctx.sys.backend;
    let rebuild = {
        let (list, all, shown, install) = (list.clone(), all.clone(), shown.clone(), install.clone());
        Rc::new(move |query: &str| {
            clear_list(&list);
            install.set_sensitive(false);
            let query = query.to_lowercase();
            let mut visible = Vec::new();
            for package in all.borrow().iter() {
                if !query.is_empty() && !package.to_lowercase().contains(&query) {
                    continue;
                }
                list.append(&package_row(backend, package));
                visible.push(package.clone());
            }
            *shown.borrow_mut() = visible;
        })
    };

    search_button.connect_clicked(glib::clone!(
        #[strong]
        ctx,
        #[strong]
        feedback,
        #[strong]
        all,
        #[strong]
        search,
        #[strong]
        rebuild,
        #[strong]
        copy,
        move |button| {
            feedback.set_label(&tr("Querying available packages…"));
            button.set_sensitive(false);
            copy.hide();
            let sys = ctx.sys.clone();
            let (ctx, feedback, all, search, rebuild, button, copy) = (ctx.clone(), feedback.clone(), all.clone(), search.clone(), rebuild.clone(), button.clone(), copy.clone());
            run_in_background(move || sys.available_kernel_packages(), move |result| {
                button.set_sensitive(true);
                match result {
                    Ok(Ok(packages)) => {
                        let count = packages.len();
                        *all.borrow_mut() = packages;
                        rebuild(&search.text());
                        feedback.set_label(&if count == 0 {
                            tr("No available kernel package found (beyond the ones already installed).")
                        } else {
                            trf("Packages found: %d. Select one in the list.", &[&count])
                        });
                    }
                    Ok(Err(error)) => {
                        let message = trf("Search error: %s", &[&error]);
                        feedback.set_label(&message);
                        let detail: Result<CommandResult, String> = Ok(CommandResult::new(error.status, error.output.clone()));
                        copy.show(diagnostic_text(&ctx, "search available packages", Some(&detail), &message));
                    }
                    Err(panic) => {
                        let message = trf("Search error: %s", &[&panic]);
                        feedback.set_label(&message);
                        copy.show(diagnostic_text(&ctx, "search available packages", Some(&Err(panic)), &message));
                    }
                }
            });
        }
    ));

    search.connect_search_changed(glib::clone!(
        #[strong]
        rebuild,
        move |entry| rebuild(&entry.text())
    ));

    list.connect_row_selected(glib::clone!(
        #[strong]
        shown,
        #[strong]
        selected,
        #[strong]
        install,
        move |_, row| {
            let choice = row.and_then(|row| usize::try_from(row.index()).ok()).and_then(|i| shown.borrow().get(i).cloned());
            install.set_sensitive(choice.is_some() && can_install);
            *selected.borrow_mut() = choice;
        }
    ));

    install.connect_clicked(glib::clone!(
        #[strong]
        ctx,
        #[strong]
        feedback,
        #[strong]
        output,
        #[strong]
        revealer,
        #[strong]
        copy,
        #[strong]
        selected,
        move |_| {
            let Some(package) = selected.borrow().clone() else { return };
            let body = tr("This installs a kernel package straight from your distribution's package manager (the same trusted source as any other package on the system) and may require a reboot to use it.");
            let (ctx, feedback, output, revealer, copy) = (ctx.clone(), feedback.clone(), output.clone(), revealer.clone(), copy.clone());
            confirm(&ctx.clone(), &trf("Install %s?", &[&package]), &body, &tr("Install"), false, move || {
                feedback.set_label(&trf("Installing %s…", &[&package]));
                copy.hide();
                let (sys, target) = (ctx.sys.clone(), package.clone());
                run_in_background(move || sys.install_kernel_package(&target), move |result| {
                        output.buffer().set_text(&output_text(&result));
                        revealer.set_reveal_child(true);
                    if matches!(&result, Ok(r) if r.success()) {
                        feedback.set_label(&trf("%s installed successfully. Refreshing \"Installed kernels\"…", &[&package]));
                        reload(&ctx);
                    } else {
                        let message = format!("{} {}", failure_text(Fail::InstallPackage, &result), tr("See the details below."));
                        feedback.set_label(&message);
                        copy.show(diagnostic_text(&ctx, "install kernel package", Some(&result), &message));
                    }
                });
            });
        }
    ));

    for (extra, button) in extras {
        let (id, label) = (extra.id, extra.label);
        button.connect_clicked(glib::clone!(
            #[strong]
            ctx,
            #[strong]
            feedback,
            #[strong]
            output,
            #[strong]
            revealer,
            #[strong]
            copy,
            move |button| {
                let (ctx, feedback, output, revealer, copy, label) = (ctx.clone(), feedback.clone(), output.clone(), revealer.clone(), copy.clone(), label.clone());
                let heading = trf("%s?", &[&label]);

                // Confirma e instala. Quem chama já sabe o texto da confirmação e o que executar.
                let launch = {
                    let (ctx, feedback, output, revealer, copy, label) = (ctx.clone(), feedback.clone(), output.clone(), revealer.clone(), copy.clone(), label.clone());
                    move |description: String, work: std::boxed::Box<dyn FnOnce() -> CommandResult + Send + 'static>| {
                        let action = label.clone();
                        confirm(&ctx.clone(), &heading, &description, &action, false, move || {
                            feedback.set_label(&trf("Installing %s…", &[&label]));
                            copy.hide();
                            run_in_background(work, move |result| {
                                output.buffer().set_text(&output_text(&result));
                                revealer.set_reveal_child(true);
                                if matches!(&result, Ok(r) if r.success()) {
                                    feedback.set_label(&tr("Installed successfully. Refreshing \"Installed kernels\"…"));
                                    reload(&ctx);
                                } else {
                                    let message = format!("{} {}", failure_text(Fail::InstallExtra, &result), tr("See the details below."));
                                    feedback.set_label(&message);
                                    copy.show(diagnostic_text(&ctx, "install extra kernel", Some(&result), &message));
                                }
                            });
                        });
                    }
                };

                if id == logic::ExtraId::PsyCachy {
                    // Build de comunidade: consulta a release ANTES, para a confirmação mostrar a versão,
                    // a data e a idade reais (a consulta não usa root e roda em segundo plano).
                    feedback.set_label(&tr("Checking the latest release…"));
                    copy.hide();
                    button.set_sensitive(false);
                    let button = button.clone();
                    run_in_background(system::fetch_psycachy_plan, move |result| {
                        button.set_sensitive(true);
                        match result {
                            Ok(Ok(plan)) => {
                                feedback.set_label("");
                                let description = format!("{}\n\n{}", psycachy::describe(&plan), logic::secure_boot_note(system::secure_boot_state()));
                                let sys = ctx.sys.clone();
                                launch(description, std::boxed::Box::new(move || sys.install_psycachy(&plan)));
                            }
                            Ok(Err(error)) | Err(error) => {
                                let message = trf("Could not check the latest release: %s", &[&error]);
                                feedback.set_label(&message);
                                copy.show(diagnostic_text(&ctx, "check community kernel release", None, &message));
                            }
                        }
                    });
                } else {
                    let description = ctx.sys.install_extra_kernel_description(id);
                    let sys = ctx.sys.clone();
                    launch(description, std::boxed::Box::new(move || sys.install_extra_kernel(id)));
                }
            }
        ));
    }
    scroll
}

// ------------------------------------------------------------------ aba Fontes

fn sources_subtitle(backend: Backend) -> String {
    match backend {
        Backend::Fedora => tr("The normal search uses the repositories configured on the system. The kernels from the alternative sources below do not come from the regular Fedora repositories."),
        Backend::Debian => tr("The normal search uses the APT sources configured on the system. External repositories (XanMod, Liquorix) are only added after you confirm, in the Install a kernel tab."),
        Backend::Arch => tr("The normal search uses the pacman repositories enabled on the system. linux-zen comes from the official Arch repository; AUR packages are not repositories and are built locally."),
        _ => String::new(),
    }
}

fn state_badge(state: sources::State) -> Label {
    match state {
        sources::State::Active => badge(&tr("Active"), "success"),
        sources::State::Disabled => badge(&tr("Disabled"), "dim-label"),
        sources::State::NotDetected => badge(&tr("Not detected"), "dim-label"),
        sources::State::NotVerified => badge(&tr("Not verified"), "warning"),
    }
}

fn trust_badge(trust: sources::Trust) -> Label {
    match trust {
        sources::Trust::Official => badge(&tr("Official"), "success"),
        sources::Trust::Other => badge(&tr("Other source"), "dim-label"),
        sources::Trust::External => badge(&tr("External"), "warning"),
    }
}

/// Título e subtítulo de cada fonte alternativa conhecida.
fn alt_texts(alt: &sources::Alt) -> (String, String) {
    use sources::AltId;
    match alt.id {
        AltId::CachyOsCopr => (tr("CachyOS kernel (COPR)"), tr("COPR bieszczaders/kernel-cachyos · external source, not maintained by Fedora")),
        AltId::VanillaCopr => (tr("Upstream kernel (Fedora Project COPR)"), tr("COPR @kernel-vanilla/stable · outside the regular repositories, not signed for Secure Boot")),
        AltId::XanMod => (tr("XanMod kernel"), tr("deb.xanmod.org · external repository, added only after your confirmation")),
        AltId::Liquorix => (tr("Liquorix kernel"), tr("liquorix.net · external repository, added only after your confirmation")),
        AltId::Backports => (
            tr("Debian backports"),
            tr("Official Debian repository (deb.debian.org) with newer kernels, signed by Debian. Enabled only after you confirm in the Install a kernel tab."),
        ),
        AltId::ArchZen => ("linux-zen".to_owned(), tr("Official Arch repository (extra)")),
        AltId::Aur => {
            let base = tr("User repository: packages are built locally. It is not a pacman repository, so only an installed helper can be detected.");
            let subtitle = if alt.detail.is_empty() { base } else { format!("{base} {}", trf("Helper detected: %s", &[&alt.detail])) };
            ("AUR".to_owned(), subtitle)
        }
    }
}

fn fill_sources(body: &Box, report: &sources::Report) {
    clear(body);

    if !report.alts.is_empty() {
        let group = PreferencesGroup::builder().title(tr("Alternative kernels")).build();
        for alt in &report.alts {
            let (title, subtitle) = alt_texts(alt);
            let row = ActionRow::builder().title(glib::markup_escape_text(&title)).subtitle(glib::markup_escape_text(&subtitle)).build();
            row.set_subtitle_lines(0);
            row.add_suffix(&state_badge(alt.state));
            group.add(&row);
        }
        body.append(&group);
    }

    match &report.repos {
        None => body.append(&dim_label(&tr("The repository configuration could not be read on this system."))),
        Some(repos) => {
            let enabled: Vec<&sources::Repo> = repos.iter().filter(|r| r.enabled).collect();
            let group = PreferencesGroup::builder().title(tr("Configured repositories")).description(trf("%d enabled.", &[&enabled.len()])).build();
            for repo in &enabled {
                let row = ActionRow::builder().title(glib::markup_escape_text(&repo.name)).build();
                if !repo.location.is_empty() {
                    row.set_subtitle(&glib::markup_escape_text(&repo.location));
                }
                row.add_suffix(&trust_badge(repo.trust));
                group.add(&row);
            }
            body.append(&group);
            if enabled.is_empty() {
                body.append(&dim_label(&tr("No enabled repositories found.")));
            }
            if !report.complete {
                body.append(&dim_label(&tr("Some configuration files could not be read, so the sources not found above are shown as Not verified.")));
            }
        }
    }
}

fn sources_page(ctx: &Ctx) -> ScrolledWindow {
    let backend = ctx.sys.backend;
    let debian_proper = ctx.sys.distro.is_debian_stable();
    if matches!(backend, Backend::Atomic | Backend::Unknown) {
        // Sem o que listar: a aba diz por quê, em vez de ficar vazia ou inventar fontes.
        let scroll = ScrolledWindow::new();
        let status = StatusPage::builder()
            .icon_name("network-server-symbolic")
            .title(tr("Unsupported distribution"))
            .description(format!("{}\n\n{}", ctx.caps.unsupported_reason, tr("This tab cannot list the kernel sources on this system.")))
            .build();
        scroll.set_child(Some(&status));
        return scroll;
    }

    let (scroll, content) = scaffold(&tr("Sources"), &sources_subtitle(backend));
    let controls = Box::new(Orientation::Horizontal, 12);
    let check = Button::with_label(&tr("Check sources"));
    let feedback = Label::new(None);
    feedback.add_css_class("dim-label");
    controls.append(&check);
    controls.append(&feedback);
    content.append(&controls);
    let body = Box::new(Orientation::Vertical, 24);
    content.append(&body);

    // Só lê arquivos de configuração (sem root, sem rede), numa thread: nunca trava a janela.
    let check_now = {
        let (check, feedback, body) = (check.clone(), feedback.clone(), body.clone());
        Rc::new(move || {
            check.set_sensitive(false);
            feedback.set_label(&tr("Checking sources…"));
            let (check, feedback, body) = (check.clone(), feedback.clone(), body.clone());
            run_in_background(move || system::scan_sources(backend, debian_proper), move |result| {
                check.set_sensitive(true);
                match result {
                    Ok(report) => {
                        fill_sources(&body, &report);
                        feedback.set_label(&tr("Sources checked."));
                    }
                    Err(error) => feedback.set_label(&trf("Error while updating: %s", &[&error])),
                }
            });
        })
    };
    check.connect_clicked(glib::clone!(
        #[strong]
        check_now,
        move |_| check_now()
    ));
    check_now();
    scroll
}

// ------------------------------------------------------------------ aba Sobre

fn about_page(ctx: &Ctx) -> ScrolledWindow {
    let scroll = ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);

    let status = StatusPage::builder()
        .icon_name("drive-harddisk-symbolic")
        .title("Monolito Core")
        .description(tr("Kernel management."))
        .build();

    // Informações no mesmo formato de linha das outras abas (valor selecionável, para copiar).
    let group = PreferencesGroup::new();
    for (title, value) in [
        (tr("Version"), env!("CARGO_PKG_VERSION").to_owned()),
        (tr("System"), ctx.sys.distro.pretty.clone()),
        (tr("License"), "GPL-3.0-or-later".to_owned()),
    ] {
        let row = ActionRow::builder().title(title).subtitle(value).subtitle_selectable(true).build();
        row.add_css_class("property");
        group.add(&row);
    }

    let author = Label::new(Some(&tr("Made by Rigo")));
    author.add_css_class("dim-label");
    author.set_margin_top(18);

    let content = Box::new(Orientation::Vertical, 0);
    content.append(&adw::Clamp::builder().maximum_size(460).child(&group).build());
    content.append(&author);
    status.set_child(Some(&content));
    scroll.set_child(Some(&status));
    scroll
}
