use super::*;
use crate::fs::archive;

/// O caminho interno é uma pasta do .zip ("" é a raiz)?
fn archive_is_dir(zip: &std::path::Path, inner: &str) -> bool {
    if inner.is_empty() {
        return true;
    }
    let (parent, name) = inner.rsplit_once('/').unwrap_or(("", inner));
    archive::list(zip, parent)
        .map(|l| l.iter().any(|e| e.name == name && e.is_dir))
        .unwrap_or(false)
}

impl TabexApp {
    pub(super) fn open_paths(&mut self, paths: Vec<PathBuf>) {
        // Pasta real, pasta dentro de um .zip ou o próprio .zip: navegar.
        let navigable = |p: &PathBuf| {
            p.is_dir()
                || archive::is_zip_file(p)
                || archive::split(p)
                    .map(|(z, inner)| archive_is_dir(&z, &inner))
                    .unwrap_or(false)
        };
        if paths.len() == 1 && navigable(&paths[0]) {
            self.session.active_tab_mut().navigate(paths[0].clone());
            self.dirty = true;
            return;
        }
        let (g, _) = self.session.active_pos();
        for p in paths.iter().take(10) {
            if p.is_dir() {
                self.session.open_tab(g, p.clone());
                self.dirty = true;
            } else if let Some((zip, inner)) = archive::split(p).filter(|(_, inner)| !inner.is_empty()) {
                // Arquivo dentro de um .zip: extrai para uma pasta temporária e abre.
                match archive::extract_to_temp(&zip, &inner) {
                    Ok(tmp) => {
                        if let Err(e) = open::that_detached(&tmp) {
                            self.error(format!("Não foi possível abrir \"{}\": {e}", tmp.display()));
                        }
                    }
                    Err(e) => self.error(format!("Não foi possível extrair \"{inner}\": {e}")),
                }
            } else if let Err(e) = open::that_detached(p) {
                self.error(format!("Não foi possível abrir \"{}\": {e}", p.display()));
            }
        }
    }

    /// A ação mexeria em algo travado? Devolve a mensagem de aviso.
    pub(super) fn blocked_by_lock(&self, a: &Action) -> Option<&'static str> {
        use Action::*;
        let s = &self.session;
        const TAB: &str = "Aba travada — destrave para fechar ou mover (Ctrl+Shift+L)";
        const GROUP: &str = "Grupo travado — destrave para fechar ou mover";
        match a {
            CloseTab(g, t) | MoveTabToNewWindow(g, t) if s.is_tab_locked(*g, *t) => Some(TAB),
            MoveTabToWindow { g, t, .. } if s.is_tab_locked(*g, *t) => Some(TAB),
            MoveTabTo { g, t, target, .. } => {
                if s.is_tab_locked(*g, *t) {
                    Some(TAB)
                } else if target
                    .map(|tg| tg != *g && s.groups.get(tg).map(|x| x.locked).unwrap_or(false))
                    .unwrap_or(false)
                {
                    Some(GROUP)
                } else {
                    None
                }
            }
            MoveTab(_) => {
                let (g, t) = s.active_pos();
                s.is_tab_locked(g, t).then_some(TAB)
            }
            CloseGroup(g) | MoveGroupToWindow { g, .. } if s.group_has_locked(*g) => Some(GROUP),
            MoveGroup(g, _) if s.groups.get(*g).map(|x| x.locked).unwrap_or(false) => Some(GROUP),
            CloseWindow(w) if s.window_has_locked(*w) => {
                Some("Esta janela tem abas ou grupos travados — destrave antes de fechar")
            }
            _ => None,
        }
    }

    pub(super) fn apply(&mut self, a: Action) {
        use Action::*;
        if let Some(msg) = self.blocked_by_lock(&a) {
            self.toast(msg);
            return;
        }
        // Dentro de um .zip a aba é somente leitura.
        if self.session.active_tab().in_archive()
            && matches!(
                a,
                Paste | Cut | Delete { .. } | Rename | NewFolder | NewFile | CompressSelected
            )
        {
            self.toast("Dentro de um .zip é somente leitura — use Extrair ou copie para outra pasta");
            return;
        }
        if let PasteInto(d) | DropFiles { dest: d, .. } = &a {
            if archive::split(d).is_some() {
                self.toast("Não é possível gravar dentro de um .zip");
                return;
            }
        }
        match a {
            Navigate(p) => {
                self.address_edit = None;
                let p = expand_path(&p);
                let in_zip = archive::split(&p)
                    .map(|(z, inner)| archive_is_dir(&z, &inner))
                    .unwrap_or(false);
                if p.is_dir() || in_zip {
                    self.session.push_recent(&p);
                    self.session.active_tab_mut().navigate(p);
                    self.dirty = true;
                } else if p.is_file() {
                    if let Err(e) = open::that_detached(&p) {
                        self.error(e.to_string());
                    }
                } else {
                    self.error(format!(
                        "O Tabex não encontrou \"{}\". Verifique a ortografia e tente novamente.",
                        p.display()
                    ));
                }
            }
            OpenInNewTab(p) => {
                let (g, _) = self.session.active_pos();
                self.session.open_tab(g, p);
                self.dirty = true;
            }
            OpenInNewGroup(p) => {
                let g = self.session.new_group(None);
                self.session.open_tab(g, p);
                self.dirty = true;
            }
            Back => {
                self.session.active_tab_mut().back();
                self.dirty = true;
            }
            Forward => {
                self.session.active_tab_mut().forward();
                self.dirty = true;
            }
            Up => {
                self.session.active_tab_mut().up();
                self.dirty = true;
            }
            Refresh => {
                let t = self.session.active_tab_mut();
                t.needs_reload = true;
                if t.search.is_some() {
                    let hidden = self.session.show_hidden;
                    self.session.active_tab_mut().start_search(hidden);
                }
            }

            NewTab => {
                let (g, _) = self.session.active_pos();
                let p = self.session.active_tab().path.clone();
                self.session.open_tab(g, p);
                self.dirty = true;
            }
            CloseTab(g, t) => {
                if let Some(tab) = self.session.close_tab(g, t) {
                    self.closed_tabs.push(tab);
                    self.closed_tabs.truncate(20);
                }
                self.dirty = true;
            }
            CloseActiveTab => {
                let (g, t) = self.session.active_pos();
                self.apply(CloseTab(g, t));
            }
            CloseOtherTabs(g, t) => {
                let n = self.session.groups[g].tabs.len();
                let keep_id = self.session.groups[g].tabs[t].id;
                for i in (0..n).rev() {
                    if i != t {
                        if let Some(tab) = self.session.close_tab(g, i) {
                            self.closed_tabs.push(tab);
                        }
                    }
                }
                // Abas travadas permanecem; reativa a aba de origem pelo id.
                let pos = self
                    .session
                    .groups
                    .get(g)
                    .and_then(|grp| grp.tabs.iter().position(|x| x.id == keep_id))
                    .unwrap_or(0);
                self.session.activate(g, pos);
                self.dirty = true;
            }
            CloseTabsRight(g, t) => {
                let n = self.session.groups[g].tabs.len();
                for i in (t + 1..n).rev() {
                    if let Some(tab) = self.session.close_tab(g, i) {
                        self.closed_tabs.push(tab);
                    }
                }
                self.session.activate(g, t);
                self.dirty = true;
            }
            DuplicateTab(g, t) => {
                let id = self.session.alloc_id();
                let dup = self.session.groups[g].tabs[t].duplicate(id);
                self.session.groups[g].tabs.insert(t + 1, dup);
                self.session.activate(g, t + 1);
                self.dirty = true;
            }
            ReopenClosedTab => {
                if let Some(mut tab) = self.closed_tabs.pop() {
                    tab.needs_reload = true;
                    let (g, t) = self.session.active_pos();
                    let pos = t + 1;
                    self.session.groups[g].tabs.insert(pos, tab);
                    self.session.activate(g, pos);
                    self.dirty = true;
                }
            }
            ActivateTab(g, t) => {
                self.session.activate(g, t);
                self.dirty = true;
            }
            ActivateTabIndex(i) => {
                let g = self.session.active_group;
                let n = self.session.groups[g].tabs.len();
                let t = if i == usize::MAX { n - 1 } else { i.min(n - 1) };
                self.session.activate(g, t);
            }
            CycleTab(d) => {
                self.session.cycle_tab(d);
                self.dirty = true;
            }
            CycleGroup(d) => {
                self.session.cycle_group(d);
                self.dirty = true;
            }
            MoveTab(d) => {
                self.session.move_tab_within_group(d);
                self.dirty = true;
            }
            MoveTabTo { g, t, target, at } => {
                self.session.move_tab(g, t, target, at);
                self.dirty = true;
            }

            NewGroup => {
                let n = self.session.groups_created + 1;
                self.dialog = Dialog::Group {
                    index: None,
                    name: format!("Grupo {n}"),
                    color: GroupColor::nth(n.saturating_sub(1)),
                    first: true,
                };
            }
            EditGroup(g) => {
                if let Some(group) = self.session.groups.get(g) {
                    self.dialog = Dialog::Group {
                        index: Some(g),
                        name: group.name.clone(),
                        color: group.color,
                        first: true,
                    };
                }
            }
            EditActiveGroup => {
                let g = self.session.active_group;
                self.apply(EditGroup(g));
            }
            SetGroupColor(g, c) => {
                if let Some(group) = self.session.groups.get_mut(g) {
                    group.color = c;
                    self.dirty = true;
                }
            }
            ToggleCollapse(g) => {
                if let Some(group) = self.session.groups.get_mut(g) {
                    group.collapsed = !group.collapsed;
                    self.dirty = true;
                }
            }
            MoveGroup(g, d) => {
                self.session.move_group(g, d);
                self.dirty = true;
            }
            CloseGroup(g) => {
                if g < self.session.groups.len() {
                    let n = self.session.groups[g].tabs.len();
                    for i in (0..n).rev() {
                        if let Some(tab) = self.session.close_tab(g, i) {
                            self.closed_tabs.push(tab);
                        }
                        // close_tab remove o grupo quando esvazia; se ele sumiu, paramos.
                        if g >= self.session.groups.len() || self.session.groups[g].tabs.len() < i.max(1) {
                            break;
                        }
                    }
                    self.closed_tabs.truncate(20);
                    self.dirty = true;
                }
            }
            ActivateGroup(g) => {
                if g < self.session.groups.len() {
                    self.session.active_group = g;
                    self.session.groups[g].collapsed = false;
                    self.dirty = true;
                }
            }

            OpenInNewWindow(p) => {
                self.session.new_window(None, None, p);
                self.dirty = true;
            }
            NewWindow => {
                let n = self.session.windows_created + 1;
                self.dialog = Dialog::Window {
                    index: None,
                    name: format!("Janela {n}"),
                    color: GroupColor::nth(n.saturating_sub(1)),
                    first: true,
                };
            }
            EditWindow(w) => {
                if let Some(win) = self.session.windows.get(w) {
                    self.dialog = Dialog::Window {
                        index: Some(w),
                        name: win.name.clone(),
                        color: win.color,
                        first: true,
                    };
                }
            }
            EditActiveWindow => {
                let w = self.session.active_window;
                self.apply(EditWindow(w));
            }
            SetWindowColor(w, c) => {
                if let Some(win) = self.session.windows.get_mut(w) {
                    win.color = c;
                    self.dirty = true;
                }
            }
            SwitchWindow(w) => {
                if self.session.windows.get(w).map(|x| x.detached).unwrap_or(false) && !self.in_detached {
                    let id = self.session.windows[w].id;
                    self.focus_viewport = Some(egui::ViewportId::from_hash_of(("tabex-window", id)));
                } else {
                    self.session.switch_window(w);
                    self.dirty = true;
                }
            }
            DetachWindow(w) => {
                if w >= self.session.windows.len() {
                    return;
                }
                if self.session.windows.len() < 2 {
                    self.toast("Crie outra janela antes de separar esta (Ctrl+Alt+T)");
                    return;
                }
                if w == self.session.active_window {
                    let other = if w + 1 < self.session.windows.len() {
                        w + 1
                    } else {
                        w - 1
                    };
                    let other = (0..self.session.windows.len())
                        .find(|&i| i != w && !self.session.windows[i].detached)
                        .unwrap_or(other);
                    if other == w {
                        self.toast("Traga outra janela de volta antes de separar esta");
                        return;
                    }
                    self.session.switch_window(other);
                }
                self.session.windows[w].detached = true;
                self.dirty = true;
            }
            AttachWindow(id) => {
                if let Some(w) = self.session.windows.iter_mut().find(|x| x.id == id) {
                    w.detached = false;
                    self.dirty = true;
                }
            }
            CycleWindow(d) => {
                self.session.cycle_window(d);
                self.dirty = true;
            }
            CloseWindow(w) => {
                let tabs = self.session.close_window(w);
                self.closed_tabs.extend(tabs);
                self.closed_tabs.truncate(20);
                self.dirty = true;
            }
            CloseActiveWindow => {
                let w = self.session.active_window;
                self.apply(CloseWindow(w));
            }
            MoveWindow(w, d) => {
                self.session.move_window(w, d);
                self.dirty = true;
            }
            MoveGroupToWindow { g, w } => {
                self.session.move_group_to_window(g, w);
                self.dirty = true;
            }
            MoveTabToWindow { g, t, w } => {
                self.session.move_tab_to_window(g, t, w);
                self.dirty = true;
            }
            ToggleLockTab(g, t) => {
                if let Some(tab) = self.session.groups.get_mut(g).and_then(|grp| grp.tabs.get_mut(t)) {
                    tab.locked = !tab.locked;
                    let msg = if tab.locked { "Aba travada" } else { "Aba destravada" };
                    self.toast(msg);
                    self.dirty = true;
                }
            }
            ToggleLockActiveTab => {
                let (g, t) = self.session.active_pos();
                self.apply(ToggleLockTab(g, t));
            }
            ToggleLockGroup(g) => {
                if let Some(grp) = self.session.groups.get_mut(g) {
                    grp.locked = !grp.locked;
                    let msg = if grp.locked {
                        "Grupo travado"
                    } else {
                        "Grupo destravado"
                    };
                    self.toast(msg);
                    self.dirty = true;
                }
            }
            MoveTabToNewWindow(g, t) => {
                let path = match self.session.groups.get(g).and_then(|grp| grp.tabs.get(t)) {
                    Some(tab) => tab.path.clone(),
                    None => return,
                };
                // Fecha a aba na janela atual e abre uma janela nova nessa pasta.
                self.session.close_tab(g, t);
                self.session.new_window(None, None, path);
                self.dirty = true;
            }

            NativeMenu { paths, folder } => self.native_menu(paths, folder),
            CheckUpdates { manual } => {
                self.updater.check();
                if manual {
                    self.dialog = Dialog::Update;
                }
            }
            ShowUpdateDialog => self.dialog = Dialog::Update,
            InstallUpdate => {
                if let UpdateState::Available(info) = self.updater.state() {
                    self.updater.install(info);
                }
                self.dialog = Dialog::Update;
            }
            RestartApp => match crate::update::spawn_new_instance() {
                Ok(()) => self.restart_requested = true,
                Err(e) => self.error(format!("Não foi possível reiniciar: {e}")),
            },
            ToggleAutoUpdate => {
                self.session.auto_update = !self.session.auto_update;
                self.dirty = true;
            }

            Open(paths) => self.open_paths(paths),
            OpenSelected => {
                let paths = self.session.active_tab().selected_paths();
                if !paths.is_empty() {
                    self.open_paths(paths);
                }
            }
            Copy | Cut => {
                let paths = self.session.active_tab().selected_paths();
                if !paths.is_empty() {
                    let n = paths.len();
                    let cut = matches!(a, Cut);
                    // Área de transferência do sistema (CF_HDROP no Windows) + cópia interna.
                    match sysclip::write(&paths, cut) {
                        Ok(()) => self.clip_seq = sysclip::sequence(),
                        Err(_) => {
                            let text = paths
                                .iter()
                                .map(|p| p.to_string_lossy().into_owned())
                                .collect::<Vec<_>>()
                                .join("\n");
                            self.pending_copy_text = Some(text);
                        }
                    }
                    self.clipboard = Some(Clipboard { paths, cut });
                    self.toast(format!(
                        "{n} {} {}",
                        plural(n, "item", "itens"),
                        if cut { "recortado(s)" } else { "copiado(s)" }
                    ));
                }
            }
            Paste => {
                let dest = self.session.active_tab().path.clone();
                self.apply(PasteInto(dest));
            }
            PasteInto(dest) => {
                // Se a área de transferência do sistema mudou desde que o Tabex a escreveu
                // (ex.: copiado no Explorador), ela tem prioridade sobre a cópia interna.
                let system_newer = self.clipboard.is_none() || sysclip::sequence() != self.clip_seq;
                if system_newer {
                    if let Some(sys) = sysclip::read() {
                        self.clipboard = Some(Clipboard {
                            paths: sys.paths,
                            cut: sys.cut,
                        });
                        self.clip_seq = sysclip::sequence();
                    }
                }
                if let Some(clip) = self.clipboard.clone() {
                    if clip.cut {
                        self.clipboard = None;
                        self.clip_seq = None;
                    }
                    self.paste_clip(clip, dest);
                }
            }
            PasteWith { clip, dest, policy } => {
                self.enqueue(QueuedOp::Paste { clip, dest, policy });
            }
            Enqueue(op) => self.enqueue(op),
            CancelCurrentOp => {
                for op in &self.ops {
                    op.request_cancel();
                }
            }
            TogglePauseOp => {
                for op in &self.ops {
                    op.toggle_pause();
                }
            }
            OpDecision(d) => {
                for op in &self.ops {
                    if op.pending_error().is_some() {
                        op.decide(d);
                    }
                }
                self.dialog = Dialog::None;
            }
            OpenLogFile => {
                let p = crate::log::log_path();
                if p.exists() {
                    if let Err(e) = open::that_detached(&p) {
                        self.toast(format!("Não foi possível abrir o log: {e}"));
                    }
                } else {
                    self.toast("Ainda não há arquivo de log");
                }
            }
            ClearQueue => {
                let n = self.op_queue.len();
                self.op_queue.clear();
                if n > 0 {
                    self.toast(format!("{n} operação(ões) removida(s) da fila"));
                }
            }
            DropFiles { paths, dest, cut } => {
                if !paths.is_empty() && dest.is_dir() {
                    // Soltar na própria pasta de origem não faz nada.
                    let all_same = paths.iter().all(|p| p.parent() == Some(dest.as_path()));
                    if !all_same {
                        self.paste_clip(Clipboard { paths, cut }, dest);
                    }
                }
            }
            Undo => {
                if let Some(entry) = self.undo_stack.pop() {
                    self.enqueue(QueuedOp::UndoRedo { entry, undo: true });
                } else {
                    self.toast("Nada para desfazer");
                }
            }
            Redo => {
                if let Some(entry) = self.redo_stack.pop() {
                    self.enqueue(QueuedOp::UndoRedo { entry, undo: false });
                } else {
                    self.toast("Nada para refazer");
                }
            }
            PushUndo(entry) => {
                self.undo_stack.push(entry);
                self.undo_stack.truncate(50);
                self.redo_stack.clear();
            }
            RollbackUpdate => {
                self.updater.rollback();
                self.dialog = Dialog::Update;
            }
            Delete { permanent } => {
                let paths = self.session.active_tab().selected_paths();
                if !paths.is_empty() {
                    self.dialog = Dialog::ConfirmDelete { paths, permanent };
                }
            }
            Rename => {
                let sel = self.session.active_tab().selected_entries();
                if let Some(e) = sel.first() {
                    self.dialog = Dialog::Rename {
                        path: e.path.clone(),
                        name: e.name.clone(),
                        is_dir: e.is_dir,
                        first: true,
                    };
                }
            }
            NewFolder => {
                let dir = self.session.active_tab().path.clone();
                self.dialog = Dialog::NewFolder {
                    dir,
                    name: "Nova pasta".to_owned(),
                    first: true,
                };
            }
            NewFile => {
                let dir = self.session.active_tab().path.clone();
                self.dialog = Dialog::NewFile {
                    dir,
                    name: "Novo Documento de Texto.txt".to_owned(),
                    first: true,
                };
            }
            SelectAll => self.session.active_tab_mut().select_all(),
            InvertSelection => self.session.active_tab_mut().invert_selection(),
            ClearSelection => self.session.active_tab_mut().clear_selection(),
            CopyPath => {
                let mut paths = self.session.active_tab().selected_paths();
                if paths.is_empty() {
                    paths.push(self.session.active_tab().path.clone());
                }
                let text = paths
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("\n");
                self.pending_copy_text = Some(text);
                self.toast("Caminho copiado");
            }
            Properties => {
                let sel = self.session.active_tab().selected_entries();
                if sel.is_empty() {
                    self.apply(PropertiesOfFolder);
                } else {
                    self.show_properties(sel);
                }
            }
            PropertiesOfFolder => {
                let p = self.session.active_tab().path.clone();
                if let Some(e) = FileEntry::from_path(&p) {
                    self.show_properties(vec![e]);
                }
            }
            TogglePinCurrent => {
                let p = self.session.active_tab().path.clone();
                self.apply(TogglePin(p));
            }
            TogglePin(p) => {
                let pinned = self.session.is_pinned(&p);
                self.session.toggle_pin(p);
                self.toast(if pinned {
                    "Pasta desafixada do Acesso rápido"
                } else {
                    "Pasta fixada no Acesso rápido"
                });
                self.dirty = true;
            }

            MoveCursor(d, ext) => self.session.active_tab_mut().move_cursor(d, ext),
            CursorHome(ext) => self.session.active_tab_mut().move_cursor_home(ext),
            CursorEnd(ext) => self.session.active_tab_mut().move_cursor_end(ext),
            TypeAhead(s) => self.session.active_tab_mut().type_ahead(&s),

            ToggleColumn(c) => {
                self.session.toggle_column(c);
                self.dirty = true;
            }
            SetColumnWidths(w) => {
                for (c, width) in w {
                    match self.session.col_widths.iter_mut().find(|(x, _)| *x == c) {
                        Some(slot) => slot.1 = width,
                        None => self.session.col_widths.push((c, width)),
                    }
                }
                self.dirty = true;
            }
            ExtractHere(zip) => {
                if let Some(dest) = zip.parent().map(|d| d.to_path_buf()) {
                    self.enqueue(QueuedOp::Extract {
                        zip,
                        inner: Vec::new(),
                        strip: String::new(),
                        dest,
                    });
                }
            }
            ExtractToFolder(zip) => {
                if let (Some(dir), Some(stem)) = (zip.parent(), zip.file_stem()) {
                    let dest = ops::unique_path(dir, &stem.to_string_lossy());
                    self.enqueue(QueuedOp::Extract {
                        zip,
                        inner: Vec::new(),
                        strip: String::new(),
                        dest,
                    });
                }
            }
            ExtractSelected => {
                let tab = self.session.active_tab();
                if let Some((zip, here)) = archive::split(&tab.path) {
                    let inner: Vec<String> = tab
                        .selected_paths()
                        .iter()
                        .filter_map(|p| archive::split(p).map(|(_, i)| i))
                        .collect();
                    if let Some(dest) = zip.parent().map(|d| d.to_path_buf()) {
                        self.enqueue(QueuedOp::Extract {
                            zip,
                            inner,
                            strip: here,
                            dest,
                        });
                    }
                }
            }
            CompressSelected => {
                let tab = self.session.active_tab();
                let paths = tab.selected_paths();
                if let Some(first) = paths.first() {
                    let base = if paths.len() == 1 {
                        first
                            .file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "Arquivos".into())
                    } else {
                        tab.title()
                    };
                    let dest_zip = ops::unique_path(&tab.path, &format!("{base}.zip"));
                    self.enqueue(QueuedOp::Compress { paths, dest_zip });
                }
            }
            OpenWith(p) => {
                if let Err(e) = platform::open_with(&p) {
                    self.toast(format!("Abrir com: {e}"));
                }
            }
            SetSort(k) => {
                self.session.active_tab_mut().set_sort(k);
                self.dirty = true;
            }
            SetSortAsc(asc) => {
                let t = self.session.active_tab_mut();
                t.sort_asc = asc;
                t.rebuild_rows();
                self.dirty = true;
            }
            SetGroupBy(g) => {
                let t = self.session.active_tab_mut();
                t.group_by = g;
                t.rebuild_rows();
                self.dirty = true;
            }
            ToggleHidden => {
                self.session.show_hidden = !self.session.show_hidden;
                self.dirty = true;
            }
            ToggleTheme => {
                self.session.dark_theme = !self.session.dark_theme;
                self.dirty = true;
            }
            ToggleSidebar => {
                self.session.sidebar_visible = !self.session.sidebar_visible;
                self.dirty = true;
            }
            SetViewIcons(v) => {
                self.session.view_icons = v;
                self.dirty = true;
            }
            TogglePreview => {
                self.session.preview_visible = !self.session.preview_visible;
                self.dirty = true;
            }
            ToggleUseIndex => {
                self.session.use_index = !self.session.use_index;
                self.dirty = true;
            }
            ToggleSearchContent => {
                self.session.search_content = !self.session.search_content;
                self.dirty = true;
            }
            FocusAddress => {
                let p = self.session.active_tab().path.to_string_lossy().into_owned();
                self.address_edit = Some(p);
                self.focus_address = true;
            }
            FocusSearch => self.focus_search = true,
            ClearSearch => self.session.active_tab_mut().clear_search(),
            ClearFilters => {
                let t = self.session.active_tab_mut();
                t.quick_filter.clear();
                t.rebuild_rows();
            }
            Escape => {
                let t = self.session.active_tab_mut();
                if t.search.is_some() || !t.search_text.is_empty() {
                    t.clear_search();
                } else if t.quick_filter.is_active() {
                    t.quick_filter.clear();
                    t.rebuild_rows();
                } else {
                    t.clear_selection();
                }
            }

            ShowShortcuts => self.dialog = Dialog::Shortcuts,
            Toast(msg) => self.toast(msg),
        }
    }

    /// Usa o menu de contexto do Windows? (preferência + plataforma)
    pub fn native_menu_enabled(&self) -> bool {
        platform::native_menu_supported()
    }

    pub(super) fn native_menu(&mut self, paths: Vec<PathBuf>, folder: PathBuf) {
        const OPEN_TAB: u32 = 1;
        const OPEN_GROUP: u32 = 2;
        const OPEN_WINDOW: u32 = 3;
        const PIN: u32 = 4;
        const BG_REFRESH: u32 = 11;
        const BG_PIN: u32 = 12;
        const BG_NEW_TAB: u32 = 13;
        let single_dir = paths.len() == 1 && paths[0].is_dir();
        let mut extras = Vec::new();
        if paths.is_empty() {
            extras.push(MenuExtra {
                id: BG_NEW_TAB,
                label: "Abrir esta pasta em nova aba".into(),
            });
            let pinned = self.session.is_pinned(&folder);
            extras.push(MenuExtra {
                id: BG_PIN,
                label: if pinned {
                    "Desafixar do Acesso rápido".into()
                } else {
                    "Fixar no Acesso rápido".into()
                },
            });
            extras.push(MenuExtra {
                id: BG_REFRESH,
                label: "Atualizar\tF5".into(),
            });
        } else if single_dir {
            extras.push(MenuExtra {
                id: OPEN_TAB,
                label: "Abrir em nova aba".into(),
            });
            extras.push(MenuExtra {
                id: OPEN_GROUP,
                label: "Abrir em novo grupo".into(),
            });
            extras.push(MenuExtra {
                id: OPEN_WINDOW,
                label: "Abrir em nova janela".into(),
            });
            let pinned = self.session.is_pinned(&paths[0]);
            extras.push(MenuExtra {
                id: PIN,
                label: if pinned {
                    "Desafixar do Acesso rápido".into()
                } else {
                    "Fixar no Acesso rápido".into()
                },
            });
        }
        let hwnd = if self.in_detached { None } else { self.hwnd };
        match platform::show_native_menu(hwnd, &paths, &folder, &extras) {
            Ok(r) => {
                match r.extra {
                    Some(OPEN_TAB) => self.apply(Action::OpenInNewTab(paths[0].clone())),
                    Some(OPEN_GROUP) => self.apply(Action::OpenInNewGroup(paths[0].clone())),
                    Some(OPEN_WINDOW) => self.apply(Action::OpenInNewWindow(paths[0].clone())),
                    Some(PIN) => self.apply(Action::TogglePin(paths[0].clone())),
                    Some(BG_REFRESH) => self.apply(Action::Refresh),
                    Some(BG_PIN) => self.apply(Action::TogglePin(folder.clone())),
                    Some(BG_NEW_TAB) => self.apply(Action::OpenInNewTab(folder.clone())),
                    _ => {}
                }
                // O comando do shell pode ter alterado a pasta.
                self.session.active_tab_mut().needs_reload = true;
            }
            Err(e) => self.toast(format!("Menu nativo indisponível: {e}")),
        }
    }

    pub(super) fn show_properties(&mut self, entries: Vec<FileEntry>) {
        let paths: Vec<PathBuf> = entries.iter().map(|e| e.path.clone()).collect();
        let info = ops::compute_properties(paths.clone());
        let entry = if entries.len() == 1 {
            entries.into_iter().next()
        } else {
            None
        };
        self.dialog = Dialog::Properties { paths, entry, info };
    }
}
