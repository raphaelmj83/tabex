use super::*;

impl TabexApp {
    /// Marca para recarregar todas as abas que mostram alguma das pastas.
    pub(super) fn refresh_dirs(&mut self, dirs: &[PathBuf]) {
        for g in &mut self.session.groups {
            for t in &mut g.tabs {
                if dirs.contains(&t.path) {
                    t.needs_reload = true;
                }
            }
        }
    }

    pub(super) fn poll_jobs(&mut self, ctx: &egui::Context) {
        // Operações de arquivo.
        let mut finished = Vec::new();
        self.ops.retain(|op| {
            if op.is_finished() {
                let (err, cancelled) = op
                    .progress
                    .lock()
                    .map(|p| (p.error.clone(), p.cancelled))
                    .unwrap_or((None, false));
                let entry = if err.is_none() && !cancelled {
                    op.undo_entry()
                } else {
                    None
                };
                let failures = op.progress.lock().map(|p| p.failures.clone()).unwrap_or_default();
                finished.push((op.refresh.clone(), err, entry, op.push_to, cancelled, failures));
                false
            } else {
                true
            }
        });
        for (dirs, err, entry, stack, cancelled, failures) in finished {
            self.refresh_dirs(&dirs);
            if cancelled {
                self.toast("Operação cancelada");
            }
            if !failures.is_empty() && err.is_none() {
                crate::log::warn(format!("operação concluída com {} item(ns) pulado(s)", failures.len()));
                self.dialog = Dialog::OpSummary { failures };
            }
            if let Some(e) = err {
                self.error(e);
            } else if let Some(entry) = entry {
                match stack {
                    Stack::Undo => {
                        self.toast(format!("Concluído: {} (Ctrl+Z desfaz)", entry.label));
                        self.undo_stack.push(entry);
                        self.undo_stack.truncate(50);
                        self.redo_stack.clear();
                    }
                    Stack::Redo => {
                        self.toast(format!("Desfeito: {} (Ctrl+Y refaz)", entry.label));
                        self.redo_stack.push(entry);
                    }
                }
            }
        }
        self.sys_clip_has_files = sysclip::has_files();
        // Erro aguardando decisão do usuário?
        if matches!(self.dialog, Dialog::None) {
            if let Some((path, msg)) = self.ops.iter().find_map(|op| op.pending_error()) {
                self.dialog = Dialog::OpError { path, message: msg };
            }
        }
        // Fila: uma operação por vez.
        if self.ops.is_empty() {
            if let Some(next) = self.op_queue.pop_front() {
                self.ops.push(next.start());
            }
        }
        if !self.ops.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }

        // Monitoramento da pasta ativa (notify) com polling de segurança.
        self.update_watcher(ctx);
        let mut changed_dirs: Vec<PathBuf> = Vec::new();
        if let Some(rx) = &self.watch_rx {
            while let Ok(p) = rx.try_recv() {
                changed_dirs.push(p);
            }
        }
        if !changed_dirs.is_empty() {
            changed_dirs.sort();
            changed_dirs.dedup();
            self.refresh_dirs(&changed_dirs);
        }

        // Pesquisa, recarregamento e detecção de mudanças no disco.
        let show_hidden = self.session.show_hidden;
        let (ag, at) = self.session.active_pos();
        let mut busy = false;
        for (gi, g) in self.session.groups.iter_mut().enumerate() {
            for (ti, t) in g.tabs.iter_mut().enumerate() {
                let visible = gi == ag && ti == at;
                if t.poll_search() {
                    busy = true;
                }
                if t.poll_loading() {
                    busy = true;
                }
                if visible {
                    t.check_fs_changed();
                    if t.needs_reload || t.loaded_hidden != show_hidden {
                        // Agrupa rajadas de eventos: no máximo uma releitura a cada 250 ms.
                        let recent = t
                            .last_reload
                            .map(|r| r.elapsed() < Duration::from_millis(250))
                            .unwrap_or(false);
                        if recent && t.loaded_hidden == show_hidden {
                            busy = true;
                        } else {
                            t.reload(show_hidden);
                            busy = true;
                        }
                    }
                    if t.is_loading() {
                        busy = true;
                    }
                }
            }
        }
        if busy {
            ctx.request_repaint_after(Duration::from_millis(60));
        } else if self.session.active_tab().search.is_none() {
            // Verificação periódica da pasta ativa (fallback do notify).
            ctx.request_repaint_after(Duration::from_millis(5000));
        }

        if self.drives.poll() {
            ctx.request_repaint();
        }
        let _ = self.drives_at;
        if self.clouds_at.elapsed() > Duration::from_secs(30) {
            self.clouds = cloud::detect();
            self.clouds_at = Instant::now();
        }
        if let Some(t) = &self.thumbs {
            if t.poll(ctx) {
                ctx.request_repaint();
            }
        }

        // Arquivos soltos de fora (Explorer etc.) vão para a pasta ativa.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        self.hovering_external = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if !dropped.is_empty() {
            let dest = self.session.active_tab().path.clone();
            let cut = ctx.input(|i| i.modifiers.shift);
            self.pending.push(Action::DropFiles {
                paths: dropped,
                dest,
                cut,
            });
        }

        // Arrasto interno que saiu da janela: entrega ao sistema (Windows), para soltar no
        // Explorer, navegador, WhatsApp etc. Enquanto o botão está pressionado a janela mantém a
        // captura do mouse e o winit não avisa que o cursor saiu; por isso a posição é conferida
        // contra o retângulo da janela (egui e, como garantia, a posição real do cursor).
        if platform::drag_out_supported() {
            if let Some(p) = egui::DragAndDrop::payload::<FileDrag>(ctx) {
                ctx.request_repaint_after(Duration::from_millis(30));
                let (down, egui_outside) = ctx.input(|i| {
                    let rect = i.viewport_rect();
                    let pos = i.pointer.latest_pos();
                    let out =
                        i.pointer.hover_pos().is_none() || pos.map(|p| !rect.shrink(1.0).contains(p)).unwrap_or(true);
                    (i.pointer.primary_down(), out)
                });
                if down && (egui_outside || platform::cursor_outside_window(self.hwnd)) {
                    egui::DragAndDrop::clear_payload(ctx);
                    ctx.stop_dragging();
                    crate::log::info(format!("arrastar para fora: {} item(ns)", p.paths.len()));
                    let result = platform::drag_out(&p.paths);
                    // O botão foi solto dentro do laço do OLE; o egui não viu esse evento.
                    ctx.input_mut(|i| i.pointer = Default::default());
                    match result {
                        Ok(moved) => {
                            crate::log::info(format!("arrastar para fora concluído (movido: {moved})"));
                            let dirs: Vec<PathBuf> = p
                                .paths
                                .iter()
                                .filter_map(|x| x.parent().map(|d| d.to_path_buf()))
                                .collect();
                            self.refresh_dirs(&dirs);
                        }
                        Err(e) => {
                            crate::log::warn(format!("arrastar para fora falhou: {e}"));
                            self.toast(format!("Arrastar para fora: {e}"));
                        }
                    }
                }
            }
        }

        // Atualizações: verificação automática (uma vez por dia) e aviso quando houver versão nova.
        if self.session.auto_update {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            if now.saturating_sub(self.session.last_update_check) > 24 * 3600 {
                self.session.last_update_check = now;
                self.dirty = true;
                self.updater.check();
            }
        }
        if self.updater.is_busy() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        if !self.updater.notified {
            if let UpdateState::Available(info) = self.updater.state() {
                self.updater.notified = true;
                self.toast(format!(
                    "Nova versão {} disponível — veja em ⋯ › Atualizações",
                    info.tag
                ));
            }
        }
    }

    /// Mantém o `notify` observando a pasta da aba ativa.
    pub(super) fn update_watcher(&mut self, ctx: &egui::Context) {
        use notify::Watcher;
        let want = self.session.active_tab().path.clone();
        if self.watched.as_ref() == Some(&want) {
            return;
        }
        if self.watcher.is_none() {
            let (tx, rx) = std::sync::mpsc::channel::<PathBuf>();
            let ctx2 = ctx.clone();
            let watcher = notify::recommended_watcher(move |res: Result<notify::Event, notify::Error>| {
                if let Ok(ev) = res {
                    for p in ev.paths {
                        // O evento traz o arquivo; a pasta a recarregar é a pai (e a própria, se for pasta).
                        if let Some(parent) = p.parent() {
                            let _ = tx.send(parent.to_path_buf());
                        }
                        let _ = tx.send(p);
                    }
                    ctx2.request_repaint();
                }
            });
            match watcher {
                Ok(w) => {
                    self.watcher = Some(w);
                    self.watch_rx = Some(rx);
                }
                Err(e) => {
                    eprintln!("notify indisponível, usando polling: {e}");
                    self.watched = Some(want);
                    return;
                }
            }
        }
        if let Some(w) = self.watcher.as_mut() {
            if let Some(old) = self.watched.take() {
                let _ = w.unwatch(&old);
            }
            if let Err(e) = w.watch(&want, notify::RecursiveMode::NonRecursive) {
                eprintln!("não foi possível observar {}: {e}", want.display());
            }
        }
        self.watched = Some(want);
    }

    /// Inicia (ou enfileira) uma colagem, perguntando sobre conflitos quando houver.
    pub(super) fn paste_clip(&mut self, clip: Clipboard, dest: PathBuf) {
        // Itens copiados de dentro de um .zip: colar é extrair.
        if let Some((zip, _)) = clip.paths.first().and_then(|p| crate::fs::archive::split(p)) {
            let inner: Vec<String> = clip
                .paths
                .iter()
                .filter_map(|p| crate::fs::archive::split(p).map(|(_, i)| i))
                .collect();
            let strip = inner
                .first()
                .and_then(|i| i.rsplit_once('/').map(|(p, _)| p.to_owned()))
                .unwrap_or_default();
            self.enqueue(QueuedOp::Extract {
                zip,
                inner,
                strip,
                dest,
            });
            return;
        }
        let conflicts = ops::find_conflicts(&clip.paths, &dest, clip.cut);
        if conflicts.is_empty() {
            self.enqueue(QueuedOp::Paste {
                clip,
                dest,
                policy: ConflictPolicy::KeepBoth,
            });
        } else {
            self.dialog = Dialog::Conflict { clip, dest, conflicts };
        }
    }

    pub(super) fn enqueue(&mut self, op: QueuedOp) {
        if self.ops.is_empty() && self.op_queue.is_empty() {
            self.ops.push(op.start());
        } else {
            self.toast(format!("Na fila: {}", op.label()));
            self.op_queue.push_back(op);
        }
    }
}
