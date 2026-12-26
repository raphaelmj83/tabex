use super::*;

impl TabexApp {
    pub(super) fn update_title(&mut self, ctx: &egui::Context) {
        let title = format!(
            "{} · {} - Tabex",
            self.session.active_tab().title(),
            self.session.active_workspace().name
        );
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
    }
}

impl TabexApp {
    /// Lógica de um quadro: tema, trabalhos em segundo plano e atalhos da janela principal.
    pub fn logic_ctx(&mut self, ctx: &egui::Context) {
        if self.theme_applied != Some(self.session.dark_theme) {
            ui::theme::apply(ctx, self.session.dark_theme);
            self.theme_applied = Some(self.session.dark_theme);
        }
        self.poll_jobs(ctx);
        if matches!(self.dialog, Dialog::None) {
            let acts = shortcuts::collect(ctx, self.address_edit.is_some());
            self.pending.extend(acts);
        }
    }

    /// Conteúdo da janela principal: barra de janelas + espaço de trabalho ativo + diálogos.
    pub fn render_root(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.render_workspace(ui, true);
        ui::dnd::ghost(&ctx);
        ui::dialogs::show(&ctx, self);
        self.drain_actions(&ctx);
        if let Some(v) = self.focus_viewport.take() {
            ctx.send_viewport_cmd_to(v, egui::ViewportCommand::Focus);
        }
    }

    /// Painéis de um espaço de trabalho (o ativo em `session`). `main` mostra a barra de janelas;
    /// caso contrário mostra o cabeçalho de janela separada.
    pub fn render_workspace(&mut self, ui: &mut egui::Ui, main: bool) {
        let ctx = ui.ctx().clone();
        let visuals = ctx.global_style().visuals.clone();
        let vid = ctx.viewport_id();

        if main {
            egui::Panel::top(("windowbar", vid))
                .exact_size(ui::windowbar::HEIGHT)
                .frame(egui::Frame::new().fill(visuals.panel_fill).inner_margin(egui::Margin {
                    left: 8,
                    right: 4,
                    top: 3,
                    bottom: 0,
                }))
                .show(ui, |ui| ui::windowbar::show(ui, self));
        } else {
            egui::Panel::top(("detached_header", vid))
                .exact_size(ui::windowbar::HEIGHT)
                .frame(egui::Frame::new().fill(visuals.panel_fill).inner_margin(egui::Margin {
                    left: 8,
                    right: 4,
                    top: 3,
                    bottom: 0,
                }))
                .show(ui, |ui| ui::windowbar::show_detached_header(ui, self));
        }

        egui::Panel::top(("tabstrip", vid))
            .exact_size(36.0)
            .frame(egui::Frame::new().fill(visuals.panel_fill).inner_margin(egui::Margin {
                left: 4,
                right: 4,
                top: 4,
                bottom: 0,
            }))
            .show(ui, |ui| ui::tabstrip::show(ui, self));

        egui::Panel::top(("toolbar", vid))
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(visuals.window_fill)
                    .inner_margin(egui::Margin::symmetric(8, 6)),
            )
            .show(ui, |ui| ui::toolbar::show(ui, self));

        egui::Panel::bottom(("status", vid))
            .exact_size(26.0)
            .frame(
                egui::Frame::new()
                    .fill(visuals.panel_fill)
                    .inner_margin(egui::Margin::symmetric(10, 4)),
            )
            .show(ui, |ui| ui::statusbar::show(ui, self));

        if self.session.sidebar_visible {
            egui::Panel::left(("sidebar", vid))
                .resizable(true)
                .default_size(230.0)
                .size_range(160.0..=420.0)
                .frame(
                    egui::Frame::new()
                        .fill(visuals.panel_fill)
                        .inner_margin(egui::Margin::symmetric(6, 6)),
                )
                .show(ui, |ui| ui::sidebar::show(ui, self));
        }

        if self.session.preview_visible {
            egui::Panel::right(("preview", vid))
                .resizable(true)
                .default_size(300.0)
                .size_range(200.0..=700.0)
                .frame(
                    egui::Frame::new()
                        .fill(visuals.panel_fill)
                        .inner_margin(egui::Margin::symmetric(8, 6)),
                )
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| ui::preview::show(ui, self));
                });
        }

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(visuals.extreme_bg_color)
                    .inner_margin(egui::Margin::same(0)),
            )
            .show(ui, |ui| {
                ui::filelist::show(ui, self);
                if self.hovering_external {
                    let r = ui.max_rect();
                    ui.painter().rect(
                        r.shrink(4.0),
                        6,
                        egui::Color32::from_rgba_unmultiplied(0x1A, 0x73, 0xE8, 18),
                        egui::Stroke::new(2.0, visuals.hyperlink_color),
                        egui::StrokeKind::Inside,
                    );
                    ui.painter().text(
                        r.center(),
                        egui::Align2::CENTER_CENTER,
                        format!(
                            "Solte para copiar em \"{}\" (Shift: mover)",
                            self.session.active_tab().title()
                        ),
                        egui::FontId::proportional(16.0),
                        visuals.hyperlink_color,
                    );
                }
            });
    }

    /// Aplica as ações enfileiradas (ações podem gerar novas ações).
    pub fn drain_actions(&mut self, ctx: &egui::Context) {
        let mut guard = 0;
        while !self.pending.is_empty() && guard < 50 {
            let batch = std::mem::take(&mut self.pending);
            for a in batch {
                self.apply(a);
            }
            guard += 1;
        }
        if let Some(text) = self.pending_copy_text.take() {
            ctx.copy_text(text);
        }
    }

    /// Janelas separadas (viewports imediatos): cada uma renderiza seu espaço de trabalho.
    pub(super) fn render_detached(&mut self, ctx: &egui::Context) {
        let ids: Vec<u64> = self
            .session
            .windows
            .iter()
            .filter(|w| w.detached)
            .map(|w| w.id)
            .collect();
        if ids.is_empty() {
            return;
        }
        let main_id = self.session.active_workspace().id;
        for id in ids {
            let Some(idx) = self.session.windows.iter().position(|w| w.id == id && w.detached) else {
                continue;
            };
            if idx == self.session.active_window {
                continue;
            }
            let name = self.session.windows[idx].name.clone();
            self.session.switch_window(idx);
            self.in_detached = true;
            let vid = egui::ViewportId::from_hash_of(("tabex-window", id));
            let builder = egui::ViewportBuilder::default()
                .with_title(format!("{name} - Tabex"))
                .with_inner_size([1100.0, 720.0])
                .with_min_inner_size([640.0, 400.0]);
            let mut reattach = false;
            ctx.show_viewport_immediate(vid, builder, |ui, class| {
                if class == egui::ViewportClass::EmbeddedWindow {
                    ui.centered_and_justified(|ui| {
                        ui.label("Janelas separadas não são suportadas neste sistema.");
                    });
                    reattach = true;
                    return;
                }
                let vctx = ui.ctx().clone();
                if matches!(self.dialog, Dialog::None) {
                    let acts = shortcuts::collect(&vctx, self.address_edit.is_some());
                    self.pending.extend(acts);
                }
                self.render_workspace(ui, false);
                ui::dnd::ghost(&vctx);
                self.drain_actions(&vctx);
                if vctx.input(|i| i.viewport().close_requested()) {
                    reattach = true;
                }
            });
            self.in_detached = false;
            if reattach {
                if let Some(w) = self.session.windows.iter_mut().find(|w| w.id == id) {
                    w.detached = false;
                }
                self.dirty = true;
            }
            // Volta para a janela principal (pelo id, pois índices podem ter mudado).
            if let Some(back) = self.session.windows.iter().position(|w| w.id == main_id) {
                self.session.switch_window(back);
            } else if let Some(back) = self.session.windows.iter().position(|w| !w.detached) {
                self.session.switch_window(back);
            }
        }
    }

    /// Fim do quadro: título, reinício, salvamento e expiração do aviso.
    pub fn frame_end(&mut self, ctx: &egui::Context) {
        self.update_title(ctx);

        if self.restart_requested {
            let _ = self.session.save();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        if self.persist && self.dirty && self.last_save.elapsed() > Duration::from_secs(2) {
            if let Err(e) = self.session.save() {
                eprintln!("falha ao salvar sessão: {e}");
            }
            self.dirty = false;
            self.last_save = Instant::now();
        }
        if let Some((_, at)) = self.toast {
            if at.elapsed() > Duration::from_secs(4) {
                self.toast = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }
    }
}
