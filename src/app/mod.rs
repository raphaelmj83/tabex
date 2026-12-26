use crate::fs::cloud::{self, CloudFolder};
use crate::fs::drives::DriveService;
use crate::fs::entry::FileEntry;
use crate::fs::ops::Decision;
use crate::fs::ops::{self, Clipboard, ConflictPolicy, OpJob, QueuedOp, Stack, UndoEntry};
use crate::fs::sysclip;
use crate::fs::thumbs::ThumbService;
use crate::model::color::GroupColor;
use crate::model::session::Session;
use crate::model::tab::{ColumnId, GroupBy, SortKey, Tab};
use crate::platform::{self, MenuExtra};
use crate::shortcuts;
use crate::ui;
use crate::ui::dialogs::Dialog;
use crate::ui::dnd::FileDrag;
use crate::update::{UpdateState, Updater};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::path::PathBuf;
use std::time::{Duration, Instant};

mod actions;
mod apply;
mod jobs;
mod render;

pub use actions::Action;

pub struct TabexApp {
    pub session: Session,
    pub clipboard: Option<Clipboard>,
    pub dialog: Dialog,
    pub ops: Vec<OpJob>,
    pub address_edit: Option<String>,
    pub focus_address: bool,
    pub focus_search: bool,
    pub pending: Vec<Action>,
    pub closed_tabs: Vec<Tab>,
    pub toast: Option<(String, Instant)>,
    pub drives: DriveService,
    pub clouds: Vec<CloudFolder>,
    pub updater: Updater,
    pub hwnd: Option<isize>,
    pub pending_copy_text: Option<String>,
    pub undo_stack: Vec<UndoEntry>,
    pub redo_stack: Vec<UndoEntry>,
    pub op_queue: std::collections::VecDeque<QueuedOp>,
    pub thumbs: Option<ThumbService>,
    pub preview_cache: crate::ui::preview::PreviewCache,
    /// Pasta sob o ponteiro durante um arrasto vindo de fora (para o aviso visual).
    pub hovering_external: bool,
    /// Autocompletar da barra de endereços: (texto consultado, sugestões) e item realçado.
    pub addr_suggest: (String, Vec<PathBuf>),
    pub addr_sel: usize,
    /// Devolver o foco ao campo de endereço com o cursor no fim.
    pub addr_refocus: bool,
    /// Renderizando uma janela separada (viewport) neste momento.
    pub in_detached: bool,
    /// Viewport a focar no próximo quadro (clique numa janela separada).
    focus_viewport: Option<egui::ViewportId>,
    /// Salvar sessão em disco (desligado em testes).
    persist: bool,
    watcher: Option<notify::RecommendedWatcher>,
    watch_rx: Option<std::sync::mpsc::Receiver<PathBuf>>,
    watched: Option<PathBuf>,
    /// Há arquivos na área de transferência do sistema (atualizado uma vez por quadro).
    pub sys_clip_has_files: bool,
    /// Sequência da área de transferência quando o Tabex a escreveu pela última vez.
    clip_seq: Option<u32>,
    drives_at: Instant,
    clouds_at: Instant,
    restart_requested: bool,
    dirty: bool,
    last_save: Instant,
    theme_applied: Option<bool>,
    last_title: String,
}

impl TabexApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let session = Session::load();
        ui::theme::apply(&cc.egui_ctx, session.dark_theme);
        crate::log::info(format!(
            "Tabex {} iniciado ({} janelas)",
            env!("CARGO_PKG_VERSION"),
            session.windows.len()
        ));
        let dialog = match crate::log::take_last_crash() {
            Some(text) => Dialog::CrashReport { text },
            None => Dialog::None,
        };
        TabexApp {
            theme_applied: Some(session.dark_theme),
            session,
            clipboard: None,
            dialog,
            ops: Vec::new(),
            address_edit: None,
            focus_address: false,
            focus_search: false,
            pending: Vec::new(),
            closed_tabs: Vec::new(),
            toast: None,
            drives: DriveService::new(),
            clouds: cloud::detect(),
            updater: Updater::new(),
            hwnd: None,
            pending_copy_text: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            op_queue: std::collections::VecDeque::new(),
            thumbs: Some(ThumbService::new()),
            preview_cache: Default::default(),
            hovering_external: false,
            addr_suggest: (String::new(), Vec::new()),
            addr_sel: 0,
            addr_refocus: false,
            in_detached: false,
            focus_viewport: None,
            persist: true,
            watcher: None,
            watch_rx: None,
            watched: None,
            sys_clip_has_files: false,
            clip_seq: None,
            drives_at: Instant::now(),
            clouds_at: Instant::now(),
            restart_requested: false,
            dirty: false,
            last_save: Instant::now(),
            last_title: String::new(),
        }
    }

    /// Instância para testes: sessão nova apontando para `root`, sem rede nem gravação em disco.
    pub fn for_test(root: PathBuf) -> Self {
        let mut session = Session::fresh();
        session.auto_update = false;
        session.use_native_menu = false;
        session.active_tab_mut().navigate(root);
        TabexApp {
            theme_applied: None,
            session,
            clipboard: None,
            dialog: Dialog::None,
            ops: Vec::new(),
            address_edit: None,
            focus_address: false,
            focus_search: false,
            pending: Vec::new(),
            closed_tabs: Vec::new(),
            toast: None,
            drives: DriveService::new(),
            clouds: Vec::new(),
            updater: Updater::new(),
            hwnd: None,
            pending_copy_text: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            sys_clip_has_files: false,
            clip_seq: None,
            op_queue: std::collections::VecDeque::new(),
            thumbs: None,
            preview_cache: Default::default(),
            hovering_external: false,
            addr_suggest: (String::new(), Vec::new()),
            addr_sel: 0,
            addr_refocus: false,
            in_detached: false,
            focus_viewport: None,
            persist: false,
            watcher: None,
            watch_rx: None,
            watched: None,
            drives_at: Instant::now(),
            clouds_at: Instant::now(),
            restart_requested: false,
            dirty: false,
            last_save: Instant::now(),
            last_title: String::new(),
        }
    }

    /// Um quadro completo sem `eframe::Frame` (usado pelos testes de interface).
    pub fn frame_for_test(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // Sem fontes do sistema nos testes: glifos ausentes viram "tofu" em vez de pânico.
        ctx.set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
        self.logic_ctx(&ctx);
        self.render_root(ui);
        self.frame_end(&ctx);
    }

    pub fn toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    pub fn error(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        crate::log::warn(&msg);
        self.dialog = Dialog::Error {
            title: "Tabex".to_owned(),
            message: msg,
        };
    }
}

/// Expande `~`, `%VAR%` (Windows) e `$VAR` no início de um caminho digitado.
pub fn expand_path(p: &std::path::Path) -> PathBuf {
    let s = p.to_string_lossy().trim().to_owned();
    let s = s.trim_matches('"').to_owned();
    if s.is_empty() {
        return p.to_path_buf();
    }
    if let Some(rest) = s.strip_prefix('~') {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest.trim_start_matches(['/', '\\']));
        }
    }
    if let Some(rest) = s.strip_prefix('%') {
        if let Some(end) = rest.find('%') {
            if let Ok(val) = std::env::var(&rest[..end]) {
                return PathBuf::from(format!("{}{}", val, &rest[end + 1..]));
            }
        }
    }
    if let Some(rest) = s.strip_prefix('$') {
        let end = rest.find(['/', '\\']).unwrap_or(rest.len());
        if let Ok(val) = std::env::var(&rest[..end]) {
            return PathBuf::from(format!("{}{}", val, &rest[end..]));
        }
    }
    PathBuf::from(s)
}

pub fn plural<'a>(n: usize, one: &'a str, many: &'a str) -> &'a str {
    if n == 1 {
        one
    } else {
        many
    }
}

impl eframe::App for TabexApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.logic_ctx(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.hwnd.is_none() {
            if let Ok(h) = frame.window_handle() {
                if let RawWindowHandle::Win32(w) = h.as_raw() {
                    self.hwnd = Some(w.hwnd.get());
                }
            }
        }
        self.render_root(ui);
        self.render_detached(&ctx);
        self.frame_end(&ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.persist {
            if let Err(e) = self.session.save() {
                eprintln!("falha ao salvar sessão: {e}");
            }
        }
    }
}
