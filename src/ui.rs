use crate::app::{Profile, PyreApp, Tab, UpdateState};
use crate::bedrock_store;
use crate::cinnabar;
use crate::config::GcPreset;
use crate::horizon;
use crate::horizon_store;
use crate::modpacks;
use crate::mods;
use crate::theme;
use crate::updater;
use eframe::egui::{
    self, Align, Align2, Color32, FontId, Frame, Layout, Margin, Pos2, Rect, RichText, Rounding,
    ScrollArea, Sense, Stroke, Ui, Vec2,
};

fn short_uuid(u: &str) -> String {
    if u.len() >= 8 {
        format!("{}...", &u[..8])
    } else {
        u.to_string()
    }
}

fn gc_short(g: GcPreset) -> &'static str {
    match g {
        GcPreset::Aikar => "Aikar G1",
        GcPreset::Zgc => "ZGC",
        GcPreset::Tuned => "Tuned G1",
        GcPreset::Off => "Default",
    }
}

fn profile_gradient(p: Profile, app: &PyreApp) -> (Color32, Color32) {
    match p {
        Profile::Java => (Color32::from_rgb(116, 154, 255), Color32::from_rgb(62, 92, 232)),
        Profile::Rust => (app.accent_hi(), app.accent_lo()),
        Profile::Bedrock => (Color32::from_rgb(72, 214, 180), Color32::from_rgb(26, 140, 128)),
        Profile::RustBedrock => (Color32::from_rgb(255, 118, 142), Color32::from_rgb(214, 52, 92)),
    }
}

fn profile_monogram(p: Profile) -> &'static str {
    match p {
        Profile::Java => "J",
        Profile::Rust => "R",
        Profile::Bedrock => "B",
        Profile::RustBedrock => "RB",
    }
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "mod" => "Mod",
        "resourcepack" => "Resource pack",
        "shader" => "Shader",
        "modpack" => "Modpack",
        "bedrock" => "Bedrock package",
        _ => "Project",
    }
}

impl PyreApp {
    fn hairline(&self, ui: &mut Ui) {
        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(r, Rounding::same(0.0), self.stroke());
    }

    fn nav_pill(&self, ui: &mut Ui, label: &str, selected: bool) -> bool {
        let acc = self.accent();
        let dim = self.text_dim();
        let text_col = self.text_col();
        let nowrap = theme::semi(13.5);
        let galley = ui.painter().layout_no_wrap(label.to_string(), nowrap.clone(), text_col);
        let size = Vec2::new(galley.size().x + 20.0, 32.0);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
        let hovered = resp.hovered();
        let p = ui.painter();
        if selected {
            p.rect_filled(rect, Rounding::same(10.0), theme::with_alpha(acc, if self.cfg.dark { 42 } else { 30 }));
            p.rect_stroke(rect.shrink(0.5), Rounding::same(10.0), Stroke::new(1.0_f32, theme::with_alpha(acc, 120)));
        } else if hovered {
            p.rect_filled(rect, Rounding::same(10.0), self.card_bg2());
        }
        let color = if selected { acc } else if hovered { text_col } else { dim };
        let g = ui.painter().layout_no_wrap(label.to_string(), nowrap, color);
        ui.painter().galley(rect.center() - g.size() * 0.5, g, color);
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        resp.clicked()
    }

    pub fn ui_top(&mut self, ctx: &egui::Context) {
        let nav_bg = self.nav_bg();
        let stroke = self.stroke();
        let text = self.text_col();
        let mut clicked: Option<Tab> = None;
        let mut start_update = false;
        let current = self.tab;
        let online = self.session.user_type == "msa";
        let update_info = self.pending_update.clone();
        let update_progress = match &self.update_state {
            UpdateState::Downloading { progress, .. } => Some(*progress),
            _ => None,
        };
        let relaunching = self.relaunching;
        let session_label = if online {
            format!("MS · {}", self.session.name)
        } else {
            format!("Offline · {}", self.session.name)
        };
        egui::TopBottomPanel::top("pyre_nav")
            .frame(
                Frame::none()
                    .fill(nav_bg)
                    .inner_margin(Margin::symmetric(20.0, 12.0)),
            )
            .show(ctx, |ui| {
                let content_bottom = ui.max_rect().bottom();
                ui.horizontal(|ui| {
                    let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                    theme::paint_texture(ui.painter(), icon_rect, &self.art.icon);
                    ui.add_space(3.0);
                    ui.label(RichText::new("PYRE").font(theme::bold(23.0)).color(text));
                    ui.add_space(6.0);
                    Frame::none()
                        .fill(theme::with_alpha(self.accent(), 30))
                        .stroke(Stroke::new(1.0_f32, theme::with_alpha(self.accent(), 110)))
                        .rounding(Rounding::same(7.0))
                        .inner_margin(Margin::symmetric(6.0, 2.0))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("RUST")
                                    .font(theme::semi(9.5))
                                    .color(self.accent()),
                            );
                        });
                    ui.add_space(14.0);
                    for t in Tab::ALL {
                        if self.nav_pill(ui, t.nav_title(), t == current) {
                            clicked = Some(t);
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        Frame::none()
                            .fill(self.card_bg2())
                            .stroke(Stroke::new(1.0_f32, stroke))
                            .rounding(Rounding::same(15.0))
                            .inner_margin(Margin::symmetric(11.0, 5.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let (r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                                    ui.painter().circle_filled(
                                        r.center(),
                                        3.4,
                                        if online { self.ok_col() } else { self.warn_col() },
                                    );
                                    ui.label(
                                        RichText::new(&session_label)
                                            .font(theme::semi(12.0))
                                            .color(text),
                                    );
                                });
                            });
                        if let Some(info) = &update_info {
                            ui.add_space(6.0);
                            let label = if relaunching {
                                "Restarting...".to_string()
                            } else if let Some(p) = update_progress {
                                format!("Updating {}%", (p * 100.0).round() as i32)
                            } else {
                                format!("Update {}", info.version)
                            };
                            let galley = ui.painter().layout_no_wrap(
                                label,
                                theme::semi(11.5),
                                text,
                            );
                            let w = galley.size().x + 30.0;
                            let (rect, resp) =
                                ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
                            let hovered = resp.hovered();
                            let p = ui.painter();
                            p.rect_filled(
                                rect,
                                Rounding::same(14.0),
                                theme::with_alpha(self.accent(), if hovered { 68 } else { 38 }),
                            );
                            p.rect_stroke(
                                rect.shrink(0.5),
                                Rounding::same(14.0),
                                Stroke::new(1.0_f32, theme::with_alpha(self.accent(), 160)),
                            );
                            p.circle_filled(
                                Pos2::new(rect.left() + 12.0, rect.center().y),
                                3.2,
                                self.accent(),
                            );
                            p.galley(
                                Pos2::new(
                                    rect.left() + 21.0,
                                    rect.center().y - galley.size().y * 0.5,
                                ),
                                galley,
                                self.accent(),
                            );
                            if hovered {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            let resp = resp.on_hover_text(if update_progress.is_some() {
                                "Downloading and staging the update; Pyre restarts automatically."
                            } else {
                                "Download Pyre, verify it, and restart into the new version."
                            });
                            if resp.clicked() && update_progress.is_none() && !relaunching {
                                start_update = true;
                            }
                        }
                    });
                });
                ui.painter().hline(
                    ui.max_rect().x_range().expand(20.0),
                    content_bottom + 12.0 - 0.5,
                    Stroke::new(1.0_f32, stroke),
                );
            });
        if start_update {
            self.begin_update(ctx);
        }
        if let Some(t) = clicked {
            self.on_tab_click(t, ctx);
        }
    }

    pub fn ui_status_bar(&mut self, ctx: &egui::Context) {
        let bg = self.nav_bg();
        let dim = self.text_dim();
        let acc = self.accent();
        let stroke = self.stroke();
        let busy = self.busy.clone();
        let status = self.status.clone();
        let progress = self.progress;
        egui::TopBottomPanel::bottom("pyre_status")
            .frame(
                Frame::none()
                    .fill(bg)
                    .inner_margin(Margin::symmetric(20.0, 8.0)),
            )
            .show(ctx, |ui| {
                let line_y = ui.max_rect().top() - 7.5;
                ui.painter().hline(
                    ui.max_rect().x_range().expand(20.0),
                    line_y,
                    Stroke::new(1.0_f32, stroke),
                );
                ui.horizontal(|ui| {
                    if let Some(label) = &busy {
                        ui.spinner();
                        if let Some(p) = progress {
                            ui.add(
                                egui::ProgressBar::new(p)
                                    .desired_width(130.0)
                                    .desired_height(6.0)
                                    .fill(acc),
                            );
                        }
                        ui.label(
                            RichText::new(format!("{label} · {status}"))
                                .font(theme::semi(12.0))
                                .color(dim),
                        );
                    } else {
                        ui.label(
                            RichText::new(if status.is_empty() {
                                "Ready."
                            } else {
                                status.as_str()
                            })
                            .font(theme::semi(12.0))
                            .color(dim),
                        );
                    }
                });
            });
    }

    pub fn ui_center(&mut self, ctx: &egui::Context) {
        let bg = self.bg();
        let acc = self.accent();
        let dark = self.cfg.dark;
        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(bg)
                    .inner_margin(Margin::symmetric(20.0, 16.0)),
            )
            .show(ctx, |ui| {
                // Ambient accent wash in the top-right corner.
                {
                    let r = ui.max_rect();
                    let p = ui.painter();
                    p.circle_filled(
                        Pos2::new(r.right() - 70.0, r.top() - 60.0),
                        r.width() * 0.30,
                        theme::with_alpha(acc, if dark { 16 } else { 10 }),
                    );
                    p.circle_filled(
                        Pos2::new(r.right() - 110.0, r.top() - 40.0),
                        r.width() * 0.15,
                        theme::with_alpha(acc, if dark { 14 } else { 8 }),
                    );
                }
                match self.tab {
                    Tab::Play => self.play_tab(ui, ctx),
                    Tab::Mods => self.content_tab(ui, ctx, "mod"),
                    Tab::Packs => self.content_tab(ui, ctx, "resourcepack"),
                    Tab::Shaders => self.content_tab(ui, ctx, "shader"),
                    Tab::Modpacks => self.modpacks_tab(ui, ctx),
                    Tab::Bedrock => self.content_tab(ui, ctx, "bedrock"),
                    Tab::Settings => self.settings_tab(ui, ctx),
                    Tab::Logs => self.logs_tab(ui),
                }
            });
    }

    // ----- Play tab --------------------------------------------------------

    fn play_tab(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let faint = self.text_faint();
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.update_banner(ui, ctx);
                self.hero_banner(ui);

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("CHOOSE YOUR EDITION")
                            .font(theme::semi(11.5))
                            .color(faint),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new("4 launch modes · one Rust binary")
                                .font(theme::semi(11.5))
                                .color(faint),
                        );
                    });
                });
                ui.add_space(2.0);

                let mut picked: Option<Profile> = None;
                let card_w = ((ui.available_width() - 36.0) / 4.0).max(150.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    for p in [Profile::Java, Profile::Rust, Profile::Bedrock, Profile::RustBedrock] {
                        if self.edition_card(ui, p, self.profile == p, card_w).clicked() {
                            picked = Some(p);
                        }
                    }
                });
                if let Some(p) = picked {
                    self.profile = p;
                    self.cfg.last_profile = p.key().to_string();
                }
                ui.add_space(10.0);

                ui.horizontal_top(|ui| {
                    let total = ui.available_width();
                    let right_w = 348.0_f32.min(total * 0.38);
                    let left_w = (total - right_w - 16.0).max(320.0);
                    ui.vertical(|ui| {
                        ui.set_width(left_w);
                        self.launch_card(ui, ctx);
                    });
                    ui.add_space(2.0);
                    ui.vertical(|ui| {
                        ui.set_width(right_w);
                        self.account_card(ui, ctx);
                        ui.add_space(12.0);
                        self.tips_card(ui);
                    });
                });
                ui.add_space(10.0);
            });
    }

    /// Prominent one-click launcher update card above the Play hero.
    fn update_banner(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let Some(info) = self.pending_update.clone() else {
            return;
        };
        let downloading = match &self.update_state {
            UpdateState::Downloading { progress, .. } => Some(*progress),
            _ => None,
        };
        let failure = match &self.update_state {
            UpdateState::Error(e) => Some(e.clone()),
            _ => None,
        };
        let acc = self.accent();
        let dark = self.cfg.dark;
        let text = self.text_col();
        let dim = self.text_dim();
        let faint = self.text_faint();
        let relaunching = self.relaunching;
        let mut start_update = false;
        Frame::none()
            .fill(theme::with_alpha(acc, if dark { 26 } else { 16 }))
            .stroke(Stroke::new(
                1.2_f32,
                theme::with_alpha(acc, if dark { 150 } else { 120 }),
            ))
            .rounding(Rounding::same(16.0))
            .inner_margin(Margin::symmetric(16.0, 12.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    Frame::none()
                        .fill(theme::with_alpha(acc, 36))
                        .stroke(Stroke::new(1.0_f32, theme::with_alpha(acc, 120)))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(Margin::symmetric(8.0, 3.0))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("LAUNCHER UPDATE")
                                    .font(theme::semi(9.5))
                                    .color(acc),
                            );
                        });
                    ui.label(
                        RichText::new(format!(
                            "Pyre {} is ready — you're on v{}",
                            info.version,
                            updater::current_version()
                        ))
                        .font(theme::semi(14.5))
                        .color(text),
                    );
                });
                ui.add_space(3.0);
                if let Some(p) = downloading {
                    ui.label(
                        RichText::new(if relaunching {
                            format!(
                                "Restarting Pyre into v{}... the window closes while the update helper swaps the app.",
                                info.version
                            )
                        } else {
                            format!(
                                "Downloading Pyre {} ({:.1} MB) and verifying its SHA-256... Pyre restarts automatically when ready.",
                                info.version,
                                info.size as f64 / (1024.0 * 1024.0)
                            )
                        })
                        .size(12.0)
                        .color(dim),
                    );
                    ui.add_space(6.0);
                    ui.add(
                        egui::ProgressBar::new(p as f32)
                            .animate(true)
                            .desired_height(6.0)
                            .fill(acc),
                    );
                } else {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(10.0, 6.0);
                        let st = theme::ButtonStyle {
                            top: self.accent_hi(),
                            bottom: acc,
                            text: theme::text_on(acc),
                            radius: 10.0,
                            height: 36.0,
                            width: 190.0,
                            glow: true,
                        };
                        let label = if failure.is_some() {
                            format!("Retry update to {} & restart", info.version)
                        } else {
                            format!("Update to {} & restart", info.version)
                        };
                        if theme::gradient_button(
                            ui,
                            &label,
                            !relaunching,
                            &st,
                            self.card_bg2(),
                            faint,
                        )
                        .clicked()
                        {
                            start_update = true;
                        }
                        if let Some(e) = &failure {
                            ui.label(
                                RichText::new(format!(
                                    "Last attempt failed: {e}. Pyre keeps running on v{}.",
                                    updater::current_version()
                                ))
                                .size(12.0)
                                .color(self.err_col()),
                            );
                        } else {
                            let mut note = format!(
                                "{} · {:.1} MB · one click installs it in place",
                                info.asset_name,
                                info.size as f64 / (1024.0 * 1024.0)
                            );
                            if !info.notes.is_empty() {
                                let short: String = info.notes.chars().take(96).collect();
                                note.push_str(&format!(" · {short}"));
                            }
                            ui.add(
                                egui::Label::new(RichText::new(note).size(11.5).color(dim))
                                    .wrap(),
                            );
                        }
                    });
                }
            });
        if start_update {
            self.begin_update(ctx);
        }
        ui.add_space(10.0);
    }

    fn hero_banner(&mut self, ui: &mut Ui) {
        let w = ui.available_width();
        let h = 160.0_f32;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
        let radius = 20.0;
        let p = ui.painter().clone();
        theme::paint_cover_image(&p, rect, &self.art.hero, radius, self.bg());
        p.rect_stroke(
            rect.shrink(0.5),
            Rounding::same(radius),
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 24)),
        );

        let x = rect.left() + 36.0;
        let top = rect.top();
        let chip_y = top + 22.0;
        theme::paint_pill(
            &p,
            Pos2::new(x, chip_y),
            "RUST-POWERED LAUNCHER",
            theme::semi(10.5),
            Color32::from_rgb(255, 238, 224),
            Color32::from_rgba_unmultiplied(255, 255, 255, 20),
            Some(Color32::from_rgba_unmultiplied(255, 255, 255, 38)),
            Some(self.accent_hi()),
        );
        p.text(
            Pos2::new(x - 2.0, chip_y + 28.0),
            Align2::LEFT_TOP,
            "Light it up.",
            theme::bold(36.0),
            Color32::WHITE,
        );
        p.text(
            Pos2::new(x, chip_y + 74.0),
            Align2::LEFT_TOP,
            "Java, Bedrock, Horizon (Java in Rust) and Cinnabar (Bedrock in Rust). Zero ads, zero telemetry.",
            theme::semi(14.0),
            Color32::from_rgba_unmultiplied(230, 226, 240, 235),
        );

        let mut cx = x;
        let cy = chip_y + 102.0;
        let chip_font = theme::semi(11.5);
        let version_chip = if self.cfg.selected_version.is_empty() {
            "Minecraft · loading versions".to_string()
        } else {
            format!("Minecraft {}", self.cfg.selected_version)
        };
        let chips: [(String, Option<Color32>); 3] = [
            (format!("{} selected", self.profile.label()), Some(self.accent_hi())),
            (version_chip, None),
            (if self.cfg.dark { "Dark theme".into() } else { "Light theme".into() }, None),
        ];
        for (label, dot) in chips {
            let pw = theme::paint_pill(
                &p,
                Pos2::new(cx, cy),
                &label,
                chip_font.clone(),
                Color32::from_rgb(242, 239, 248),
                Color32::from_rgba_unmultiplied(18, 14, 26, 155),
                Some(Color32::from_rgba_unmultiplied(255, 255, 255, 32)),
                dot,
            );
            cx += pw + 8.0;
        }
    }

    fn edition_card(&self, ui: &mut Ui, p: Profile, selected: bool, width: f32) -> egui::Response {
        let acc = self.accent();
        let dark = self.cfg.dark;
        let h = 104.0;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, h), Sense::click());
        let hovered = resp.hovered();
        let r = Rounding::same(16.0);
        let painter = ui.painter();
        if selected {
            let top = theme::mix(self.card_bg(), acc, if dark { 0.20 } else { 0.11 });
            let bot = theme::mix(self.card_bg(), acc, if dark { 0.07 } else { 0.04 });
            theme::paint_gradient_rounded(painter, rect, 16.0, top, bot);
            painter.rect_stroke(rect.shrink(0.75), r, Stroke::new(1.6_f32, acc));
        } else {
            let fill = if hovered { self.card_bg2() } else { self.card_bg() };
            painter.rect_filled(rect, r, fill);
            painter.rect_stroke(
                rect.shrink(0.5),
                r,
                Stroke::new(
                    1.0_f32,
                    if hovered { theme::with_alpha(acc, 130) } else { self.stroke() },
                ),
            );
        }
        let (g1, g2) = profile_gradient(p, self);
        let tile = Rect::from_min_size(Pos2::new(rect.left() + 14.0, rect.top() + 12.0), Vec2::splat(38.0));
        theme::paint_gradient_rounded(painter, tile, 11.0, g1, g2);
        let mono = profile_monogram(p);
        painter.text(
            tile.center(),
            Align2::CENTER_CENTER,
            mono,
            theme::bold(if mono.len() > 1 { 13.0 } else { 16.0 }),
            Color32::WHITE,
        );
        let tx = tile.right() + 11.0;
        painter.text(
            Pos2::new(tx, tile.top() + 1.0),
            Align2::LEFT_TOP,
            p.label(),
            theme::semi(15.0),
            self.text_col(),
        );
        let badge = match p {
            Profile::Java => "VANILLA + FABRIC",
            Profile::Bedrock => "OFFICIAL APP",
            Profile::Rust => "HORIZON · RUST",
            Profile::RustBedrock => "CINNABAR · RUST",
        };
        painter.text(
            Pos2::new(tx, tile.top() + 21.0),
            Align2::LEFT_TOP,
            badge,
            theme::semi(9.5),
            if p.is_rust() { acc } else { self.text_faint() },
        );
        let galley = painter.layout(
            p.sub().to_string(),
            FontId::proportional(11.5),
            self.text_dim(),
            (width - 28.0).max(80.0),
        );
        painter.galley(Pos2::new(rect.left() + 14.0, rect.top() + 55.0), galley, self.text_dim());
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        resp
    }

    fn chip(&self, ui: &mut Ui, label: &str, value: &str) {
        Frame::none()
            .fill(self.card_bg2())
            .stroke(Stroke::new(1.0_f32, self.stroke()))
            .rounding(Rounding::same(10.0))
            .inner_margin(Margin::symmetric(10.0, 6.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(
                        RichText::new(label)
                            .font(theme::semi(9.5))
                            .color(self.text_faint()),
                    );
                    ui.label(
                        RichText::new(value)
                            .font(theme::semi(12.5))
                            .color(self.text_col()),
                    );
                });
            });
    }

    /// Build picker shown on the Play tab for Rust Edition (Horizon): latest nightly,
    /// installed builds kept on disk, and tagged releases from GitHub.
    fn horizon_build_combo(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let faint = self.text_faint();
        let acc = self.accent();
        let current =
            horizon::pinned_version(&self.cfg.horizon_version).unwrap_or("").to_string();
        let selected_text = if current.is_empty() {
            "Latest nightly".to_string()
        } else {
            current
        };
        let installed = self.horizon_installed.clone();
        let releases: Vec<(String, String)> = self
            .horizon_releases
            .iter()
            .filter(|a| !installed.iter().any(|v| v == &a.tag))
            .map(|a| (a.tag.clone(), a.date().to_string()))
            .collect();
        let loaded = self.horizon_releases_loaded;
        let mut want_refresh = false;
        egui::ComboBox::from_id_salt("pyre_horizon_combo")
            .selected_text(selected_text)
            .width(210.0)
            .height(380.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut self.cfg.horizon_version,
                    String::new(),
                    "Latest nightly (auto-update)",
                );
                if !installed.is_empty() {
                    ui.separator();
                    ui.label(
                        RichText::new("INSTALLED BUILDS")
                            .font(theme::semi(9.5))
                            .color(faint),
                    );
                    for v in &installed {
                        let label = format!("{v}  · installed");
                        ui.selectable_value(&mut self.cfg.horizon_version, v.clone(), label);
                    }
                }
                if !releases.is_empty() {
                    ui.separator();
                    ui.label(
                        RichText::new("RELEASES")
                            .font(theme::semi(9.5))
                            .color(faint),
                    );
                    for (tag, date) in &releases {
                        let label = if date.is_empty() {
                            tag.clone()
                        } else {
                            format!("{tag}  · {date}")
                        };
                        ui.selectable_value(&mut self.cfg.horizon_version, tag.clone(), label);
                    }
                } else if !loaded {
                    ui.separator();
                    ui.label(RichText::new("Loading releases...").size(11.5).color(faint));
                }
                ui.separator();
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Refresh release list").size(11.5).color(acc),
                        )
                        .frame(false),
                    )
                    .clicked()
                {
                    want_refresh = true;
                }
            });
        if want_refresh {
            self.refresh_horizon_releases(ctx);
        }
    }

    fn launch_card(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let acc = self.accent();
        let dim = self.text_dim();
        let faint = self.text_faint();
        let text = self.text_col();
        let profile = self.profile;
        let busy = self.busy.is_some();
        let show_snapshots = self.cfg.show_snapshots;
        let version_options: Vec<String> = self
            .versions
            .iter()
            .filter(|(_, k)| k == "release" || show_snapshots)
            .map(|(id, _)| id.clone())
            .collect();
        let mod_count = self.installed("mod").len();
        let pack_count = self.installed("resourcepack").len();
        let shader_count = self.installed("shader").len();
        let active_pack = modpacks::load_pack(&self.paths, self.cfg.active_modpack.trim());
        let java_folder = self.paths.instance(&self.java_instance());

        Frame::none()
            .fill(self.card_bg())
            .stroke(Stroke::new(1.0_f32, self.stroke()))
            .rounding(Rounding::same(18.0))
            .inner_margin(Margin::same(18.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("LAUNCH").font(theme::semi(11.0)).color(acc));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if profile.is_rust() {
                            let engine = match profile {
                                Profile::Rust => "HORIZON · RUST",
                                _ => "CINNABAR · RUST",
                            };
                            Frame::none()
                                .fill(theme::with_alpha(acc, 30))
                                .stroke(Stroke::new(1.0_f32, theme::with_alpha(acc, 110)))
                                .rounding(Rounding::same(9.0))
                                .inner_margin(Margin::symmetric(8.0, 3.0))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(engine)
                                            .font(theme::semi(10.0))
                                            .color(acc),
                                    );
                                });
                            ui.add_space(4.0);
                            if profile == Profile::Rust {
                                self.horizon_build_combo(ui, ctx);
                            }
                        }
                        if !profile.is_rust()
                            && self.versions_loaded
                            && !version_options.is_empty()
                        {
                            let current = if self.cfg.selected_version.is_empty() {
                                "Pick a version".to_string()
                            } else {
                                self.cfg.selected_version.clone()
                            };
                            let mut picked_version: Option<String> = None;
                            egui::ComboBox::from_id_salt("pyre_version_combo")
                                .selected_text(current)
                                .width(118.0)
                                .height(320.0)
                                .show_ui(ui, |ui| {
                                    for id in &version_options {
                                        if ui
                                            .selectable_label(self.cfg.selected_version == *id, id)
                                            .clicked()
                                        {
                                            picked_version = Some(id.clone());
                                        }
                                    }
                                });
                            if let Some(v) = picked_version {
                                self.select_java_version(&v);
                            }
                        }
                    });
                });
                ui.label(RichText::new(profile.label()).font(theme::bold(25.0)).color(text));
                ui.add(
                    egui::Label::new(RichText::new(profile.sub()).size(13.0).color(dim)).wrap(),
                );
                ui.add_space(10.0);
                let btn_text = if busy {
                    "WORKING...".to_string()
                } else {
                    format!("LAUNCH {}", profile.label().to_uppercase())
                };
                let st = theme::ButtonStyle {
                    top: self.accent_hi(),
                    bottom: acc,
                    text: theme::text_on(acc),
                    radius: 14.0,
                    height: 52.0,
                    width: 0.0,
                    glow: true,
                };
                if theme::gradient_button(ui, &btn_text, !busy, &st, self.card_bg2(), faint).clicked() {
                    self.on_launch(ctx);
                }

                ui.add_space(8.0);
                if busy {
                    if let Some(pg) = self.progress {
                        ui.add(
                            egui::ProgressBar::new(pg)
                                .animate(true)
                                .desired_height(6.0)
                                .fill(acc),
                        );
                    }
                    ui.add_space(2.0);
                    ui.label(RichText::new(&self.status).size(12.0).color(dim));
                } else if !self.status.is_empty() {
                    ui.label(RichText::new(&self.status).size(12.0).color(dim));
                }

                ui.add_space(8.0);
                self.hairline(ui);
                ui.add_space(8.0);

                if profile.is_rust() {
                    // Rust editions bring their own build: Horizon's picked version, or the Cinnabar channel.
                    let (tag, value) = if profile == Profile::Rust {
                        let value = match horizon::pinned_version(&self.cfg.horizon_version) {
                            None => "Latest nightly · Minecraft Java 26.3".to_string(),
                            Some(v)
                                if self.horizon_installed.iter().any(|i| i == v) =>
                            {
                                format!("{v} · pinned, installed · Minecraft Java 26.3")
                            }
                            Some(v) => {
                                format!("{v} · pinned, downloads on launch · Minecraft Java 26.3")
                            }
                        };
                        ("HORIZON BUILD", value)
                    } else {
                        (
                            "CINNABAR CHANNEL",
                            if self.cfg.cinnabar_channel.eq_ignore_ascii_case("nightly") {
                                "Nightly".to_string()
                            } else {
                                "Beta (latest release)".to_string()
                            },
                        )
                    };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tag).font(theme::semi(10.0)).color(faint));
                        ui.label(RichText::new(value).font(theme::semi(12.0)).color(text));
                    });
                } else if self.versions_loaded && !version_options.is_empty() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Version").font(theme::semi(12.0)).color(faint));
                        ui.label(
                            RichText::new(if self.cfg.selected_version.is_empty() {
                                "not picked".to_string()
                            } else {
                                self.cfg.selected_version.clone()
                            })
                            .font(theme::semi(12.0))
                            .color(text),
                        );
                        ui.checkbox(
                            &mut self.cfg.show_snapshots,
                            RichText::new("include snapshots").size(12.0),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let (java_txt, jc) = if !self.cfg.java_path.trim().is_empty() {
                                ("Custom Java".to_string(), self.ok_col())
                            } else if let Some((_, m)) = &self.java_best {
                                (format!("Java {m} ready"), self.ok_col())
                            } else {
                                ("Scanning Java...".to_string(), self.warn_col())
                            };
                            ui.label(RichText::new(java_txt).font(theme::semi(12.0)).color(dim));
                            let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                            ui.painter().circle_filled(dot.center(), 3.2, jc);
                        });
                    });
                } else {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Loading Mojang versions...").size(12.5).color(dim));
                    });
                }

                ui.add_space(2.0);
                let loader_line = match profile {
                    Profile::Java => format!(
                        "Loader: {}{}",
                        self.cfg.loader.label(),
                        if self.cfg.loader == crate::config::Loader::Fabric {
                            " · mods are filtered to Fabric builds"
                        } else {
                            " · mods need Fabric; switch in Settings"
                        }
                    ),
                    Profile::Rust => match horizon::pinned_version(&self.cfg.horizon_version) {
                        Some(v) if self.horizon_installed.iter().any(|i| i == v) => format!(
                            "Horizon {v} selected · installed · Minecraft Java 26.3 rewritten in Rust · runs without Java. Sign in with Microsoft for online servers; offline works too."
                        ),
                        Some(v) => format!(
                            "Horizon {v} selected · Pyre downloads and verifies this build when you launch, prepares its resources, then runs it without Java."
                        ),
                        None => match self.horizon_installed.first() {
                            Some(v) => format!(
                                "Latest nightly (installed: Horizon {v}) · Minecraft Java 26.3 rewritten in Rust · runs without Java. Sign in with Microsoft for online servers; offline works too."
                            ),
                            None => "Horizon: Minecraft Java 26.3 rewritten in Rust. Pyre downloads and verifies the latest nightly build, prepares its resources, then launches it without Java.".to_string(),
                        },
                    },
                    Profile::Bedrock => {
                        if cfg!(target_os = "macos") {
                            "Microsoft Store Bedrock is Windows-only. Use Rust Bedrock (Cinnabar) on macOS.".to_string()
                        } else {
                            match self.bedrock_installed {
                                Some(true) => "Microsoft Store Bedrock detected on this PC.".to_string(),
                                Some(false) => "Bedrock was not detected. Install it from the Microsoft Store.".to_string(),
                                None => "Checking for Microsoft Store Bedrock...".to_string(),
                            }
                        }
                    }
                    Profile::RustBedrock => match &self.cinnabar_version {
                        Some(v) => format!(
                            "Cinnabar {v} installed · Minecraft Bedrock rebuilt in Rust · Microsoft sign-in happens inside the game."
                        ),
                        None => if cfg!(target_os = "macos") {
                            "Cinnabar: Minecraft Bedrock rebuilt in Rust. Pyre downloads the official DMG from GitHub (Apple silicon or Intel), installs Cinnabar.app into ~/Applications, then launches it.".to_string()
                        } else {
                            "Cinnabar: Minecraft Bedrock rebuilt in Rust. Pyre installs the official MSI from GitHub (Program Files or LocalAppData\\Programs), then launches it.".to_string()
                        },
                    },
                };
                ui.add(egui::Label::new(RichText::new(loader_line).size(12.5).color(dim)).wrap());
                if profile.is_java() {
                    if let Some(p) = &active_pack {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!(
                                "Active modpack: {} {} · launches Minecraft {} with Fabric loader {} from instance packs/{}",
                                p.name, p.version, p.mc_version, p.loader, p.id
                            ))
                            .size(12.0)
                            .color(acc),
                        );
                    }
                }

                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                    if profile == Profile::Rust {
                        self.chip(ui, "ENGINE", "Horizon");
                        self.chip(ui, "MINECRAFT", "Java 26.3");
                        self.chip(ui, "RUNTIME", "Native Rust");
                        self.chip(ui, "JAVA AT PLAY", "None");
                    } else if profile == Profile::RustBedrock {
                        self.chip(ui, "ENGINE", "Cinnabar");
                        self.chip(ui, "MINECRAFT", "Bedrock");
                        self.chip(ui, "RUNTIME", "Native Rust");
                        self.chip(
                            ui,
                            "CHANNEL",
                            if self.cfg.cinnabar_channel.eq_ignore_ascii_case("nightly") {
                                "Nightly"
                            } else {
                                "Beta"
                            },
                        );
                    } else {
                        self.chip(ui, "HEAP", &format!("{} MB", self.cfg.ram_mb));
                        self.chip(ui, "GC", gc_short(self.cfg.gc));
                        self.chip(ui, "RENDER", &format!("{} chunks", self.cfg.render_distance));
                        self.chip(
                            ui,
                            "FPS CAP",
                            &if self.cfg.max_fps == 0 {
                                "Unlimited".to_string()
                            } else {
                                self.cfg.max_fps.to_string()
                            },
                        );
                        if profile.is_java() {
                            self.chip(ui, "MODS", &mod_count.to_string());
                            self.chip(ui, "PACKS", &pack_count.to_string());
                            self.chip(ui, "SHADERS", &shader_count.to_string());
                        }
                    }
                });

                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(egui::Button::new(
                            RichText::new("Open game folder").font(theme::semi(12.5)),
                        ))
                        .clicked()
                    {
                        let dir = match self.profile {
                            Profile::Rust => self.paths.horizon_home(),
                            Profile::RustBedrock => cinnabar::data_dir()
                                .unwrap_or_else(|| self.paths.root.clone()),
                            _ => java_folder.clone(),
                        };
                        self.open_folder(&dir);
                    }
                    if profile.is_java()
                        && ui
                            .add_enabled(
                                !busy,
                                egui::Button::new(
                                    RichText::new("Install FPS Pack").font(theme::semi(12.5)),
                                ),
                            )
                            .on_hover_text(
                                "Downloads Sodium, Lithium, FerriteCore, ImmediatelyFast, EntityCulling, Krypton, Dynamic FPS and Fabric API from Modrinth into the active instance's mods folder.",
                            )
                            .clicked()
                    {
                        self.install_fps_pack_action(ctx);
                    }
                });
            });
    }

    fn account_card(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let acc = self.accent();
        let dim = self.text_dim();
        let faint = self.text_faint();
        let text = self.text_col();
        Frame::none()
            .fill(self.card_bg())
            .stroke(Stroke::new(1.0_f32, self.stroke()))
            .rounding(Rounding::same(18.0))
            .inner_margin(Margin::same(18.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("ACCOUNT").font(theme::semi(11.0)).color(acc));
                ui.add_space(8.0);
                let online = self.session.user_type == "msa";
                let initial = self
                    .session
                    .name
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "?".into());
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(42.0), Sense::hover());
                    let p = ui.painter();
                    theme::paint_gradient_rounded(p, rect, 13.0, self.accent_hi(), acc);
                    p.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        &initial,
                        theme::bold(19.0),
                        theme::text_on(acc),
                    );
                    ui.add_space(2.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&self.session.name).font(theme::semi(16.5)).color(text));
                        let subtitle = if online {
                            format!("Microsoft account · {}", short_uuid(&self.session.uuid))
                        } else {
                            "Offline account · singleplayer & LAN".to_string()
                        };
                        ui.label(RichText::new(subtitle).size(11.5).color(dim));
                    });
                });
                ui.add_space(10.0);
                if online {
                    if ui
                        .button(RichText::new("Sign out").font(theme::semi(12.5)))
                        .clicked()
                    {
                        self.sign_out();
                    }
                } else {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.cfg.player_name)
                            .hint_text("Username (3-16 chars)")
                            .desired_width(f32::INFINITY)
                            .margin(Margin::symmetric(10.0, 8.0)),
                    );
                    ui.add_space(8.0);
                    if self.auth_polling {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new("Waiting for Microsoft sign-in...")
                                    .size(12.5)
                                    .color(dim),
                            );
                        });
                    } else {
                        let st = theme::ButtonStyle {
                            top: self.accent_hi(),
                            bottom: acc,
                            text: theme::text_on(acc),
                            radius: 11.0,
                            height: 40.0,
                            width: 0.0,
                            glow: false,
                        };
                        if theme::gradient_button(ui, "Sign in with Microsoft", true, &st, self.card_bg2(), dim)
                            .clicked()
                        {
                            self.begin_ms_login(ctx);
                        }
                    }
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new("Unlocks online servers in Java Edition and Horizon, and lets Pyre fetch Minecraft 26.3 for Horizon. The offline name is for singleplayer and LAN.")
                                .size(11.5)
                                .color(faint),
                        )
                        .wrap(),
                    );
                }
            });
    }

    fn tips_card(&mut self, ui: &mut Ui) {
        let acc = self.accent();
        let dim = self.text_dim();
        Frame::none()
            .fill(self.card_bg())
            .stroke(Stroke::new(1.0_f32, self.stroke()))
            .rounding(Rounding::same(18.0))
            .inner_margin(Margin::same(18.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("TWO RUST EDITIONS, BUILT IN").font(theme::semi(11.0)).color(acc));
                ui.add_space(4.0);
                for line in [
                    "Rust Edition runs Horizon: Minecraft Java 26.3 rewritten in Rust",
                    "No Java at runtime — Pyre downloads, verifies and prepares it for you",
                    "Uses your Minecraft 26.3 files, or Microsoft sign-in to fetch them",
                    "Rust Bedrock runs Cinnabar: a Bedrock client written in Rust",
                    "Cinnabar installs from its official GitHub release; sign-in happens in-game",
                ] {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 7.0;
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 2.6, acc);
                        ui.add(egui::Label::new(RichText::new(line).size(12.5).color(dim)).wrap());
                    });
                }
            });
    }

    // ----- Mods / Packs / Shaders tab ---------------------------------------

    /// Banner on the Mods tab showing what a "Port to Horizon" run carried,
    /// skipped, installed, or found in the Horizon registry instead.
    fn port_outcome_ui(&mut self, ui: &mut Ui) {
        let Some(outcome) = self.port_outcome.clone() else {
            return;
        };
        let text = self.text_col();
        let dim = self.text_dim();
        let faint = self.text_faint();
        let err = self.err_col();
        let ok = self.ok_col();
        let warn = self.warn_col();
        let acc = self.accent();
        let card_bg = self.card_bg();
        let stroke = self.stroke();
        let (badge_col, badge_label) = match (&outcome.report, &outcome.error) {
            (Some(r), _) if r.installed => (ok, "PORTED TO HORIZON"),
            (_, Some(_)) => (err, "PORT FAILED"),
            (Some(_), _) => (warn, "NOT INSTALLED — DOESN'T RUN ON HORIZON"),
            _ => (warn, "PORT RESULT"),
        };
        let mut dismiss = false;
        ui.add_space(8.0);
        Frame::none()
            .fill(card_bg)
            .stroke(Stroke::new(1.0_f32, stroke))
            .rounding(Rounding::same(16.0))
            .inner_margin(Margin::same(14.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(badge_label)
                            .font(theme::semi(11.0))
                            .color(badge_col),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new(RichText::new("Dismiss").size(11.5)))
                            .clicked()
                        {
                            dismiss = true;
                        }
                    });
                });
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!("{} {}", outcome.title, outcome.version_name))
                        .font(theme::semi(14.5))
                        .color(text),
                );
                if let Some(r) = &outcome.report {
                    ui.add_space(2.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "Verdict: {} — {}",
                                r.verdict.label(),
                                r.summary
                            ))
                            .size(12.5)
                            .color(dim),
                        )
                        .wrap(),
                    );
                    let mut meta: Vec<String> = Vec::new();
                    if !r.loader.is_empty() {
                        meta.push(format!("{} mod", r.loader));
                    }
                    if !r.license.is_empty() {
                        meta.push(format!("license {}", r.license));
                    }
                    meta.push(format!(
                        "{} Java class{}",
                        r.classes,
                        if r.classes == 1 { "" } else { "es" }
                    ));
                    if r.mixins > 0 {
                        meta.push(format!(
                            "{} mixin{}",
                            r.mixins,
                            if r.mixins == 1 { "" } else { "s" }
                        ));
                    }
                    meta.push(format!("id {}", r.mod_id));
                    if !r.namespaces.is_empty() {
                        meta.push(format!("namespaces {}", r.namespaces.join(", ")));
                    }
                    ui.label(
                        RichText::new(meta.join(" · "))
                            .font(theme::semi(11.0))
                            .color(faint),
                    );
                    if r.installed {
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(format!(
                                "Installed into Horizon home: {}",
                                r.install_rel
                            ))
                            .font(FontId::monospace(11.5))
                            .color(ok),
                        );
                    }
                    if !r.ports.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("Carried: {}", r.ports.join(" · ")))
                                    .size(12.0)
                                    .color(dim),
                            )
                            .wrap(),
                        );
                    }
                    if !r.skipped.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("Not carried: {}", r.skipped.join(" · ")))
                                    .size(12.0)
                                    .color(dim),
                            )
                            .wrap(),
                        );
                    }
                    if !r.depends.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "Needs in Java: {}",
                                    r.depends.join(", ")
                                ))
                                .size(11.5)
                                .color(faint),
                            )
                            .wrap(),
                        );
                    }
                    if let Some(alt) = &r.registry_alt {
                        let alt_col = if alt.kind == "native-mod" { warn } else { acc };
                        ui.add_space(4.0);
                        Frame::none()
                            .fill(theme::with_alpha(alt_col, 20))
                            .stroke(Stroke::new(1.0_f32, theme::with_alpha(alt_col, 90)))
                            .rounding(Rounding::same(10.0))
                            .inner_margin(Margin::same(10.0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!(
                                            "Horizon registry match: {} ({}, {}) — {}",
                                            alt.name, alt.id, alt.kind, alt.note
                                        ))
                                        .size(12.0)
                                        .color(text),
                                    )
                                    .wrap(),
                                );
                            });
                    }
                }
                if let Some(e) = &outcome.error {
                    ui.add_space(2.0);
                    ui.add(
                        egui::Label::new(RichText::new(e).size(12.0).color(err)).wrap(),
                    );
                }
            });
        if dismiss {
            self.port_outcome = None;
        }
        ui.add_space(12.0);
    }

    fn content_tab(&mut self, ui: &mut Ui, ctx: &egui::Context, kind: &str) {
        let horizon_mode = kind != "bedrock" && self.cfg.search_source == "horizon";
        let (title, blurb) = match kind {
            "resourcepack" => (
                "Resource Packs",
                "Fetch packs from Modrinth and CurseForge straight into resourcepacks/, or Horizon resource packs from the Horizon registry (switch Source). Enable Java packs in-game under Options -> Resource Packs.",
            ),
            "shader" => (
                "Shaders",
                "Shader packs land in shaderpacks/ for Java (pair with Iris or OptiFine on Fabric), or in Horizon's shaderpacks/ from the Horizon registry.",
            ),
            "bedrock" => (
                "Bedrock Store",
                "Add-ons, texture packs, maps, skins and scripts from CurseForge's Minecraft Bedrock catalog (keyless). Packages land in Pyre's Bedrock library; press Open to hand .mcaddon / .mcpack / .mcworld files to Minecraft's importer.",
            ),
            _ => (
                "Mods",
                "Fabric mods from Modrinth and CurseForge (Java Edition needs Loader = Fabric), plus Horizon content mods and native-mod listings from the Horizon registry. Use Port to Horizon to carry a Java mod's assets and data into a Horizon content mod when possible. Cinnabar (Rust Bedrock) is a separate game and doesn't load these.",
            ),
        };
        let text = self.text_col();
        let dim = self.text_dim();
        let faint = self.text_faint();
        let acc = self.accent();

        ui.label(RichText::new(title).font(theme::bold(26.0)).color(text));
        ui.add(egui::Label::new(RichText::new(blurb).size(13.0).color(dim)).wrap());
        ui.add_space(10.0);

                // ---- search toolbar
                Frame::none()
                    .fill(self.card_bg())
                    .stroke(Stroke::new(1.0_f32, self.stroke()))
                    .rounding(Rounding::same(16.0))
                    .inner_margin(Margin::same(14.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let mut do_search = false;
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                            let hint = match kind {
                                "bedrock" => "Search Bedrock add-ons, packs, maps...",
                                "resourcepack" => "Search resource packs...",
                                "shader" => "Search shaders...",
                                _ => "Search mods...",
                            };
                            let te = egui::TextEdit::singleline(&mut self.search_query)
                                .hint_text(hint)
                                .desired_width(320.0)
                                .margin(Margin::symmetric(10.0, 7.0));
                            let resp = ui.add(te);
                            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                do_search = true;
                            }
                            let st = theme::ButtonStyle {
                                top: self.accent_hi(),
                                bottom: acc,
                                text: theme::text_on(acc),
                                radius: 10.0,
                                height: 34.0,
                                width: 112.0,
                                glow: false,
                            };
                            if theme::gradient_button(
                                ui,
                                if self.searching { "Searching..." } else { "Search" },
                                !self.searching,
                                &st,
                                self.card_bg2(),
                                faint,
                            )
                            .clicked()
                            {
                                do_search = true;
                            }
                            if kind == "bedrock" {
                                let prev = self.bedrock_class.clone();
                                egui::ComboBox::from_id_salt("pyre_bedrock_class")
                                    .selected_text(bedrock_store::class_label(&self.bedrock_class))
                                    .width(170.0)
                                    .show_ui(ui, |ui| {
                                        for (slug, label, _) in bedrock_store::CLASSES {
                                            ui.selectable_value(
                                                &mut self.bedrock_class,
                                                slug.to_string(),
                                                label,
                                            );
                                        }
                                    });
                                if self.bedrock_class != prev {
                                    do_search = true;
                                }
                            } else {
                                let src_label = match self.cfg.search_source.as_str() {
                                    "modrinth" => "Modrinth (keyless)",
                                    "curseforge" => "CurseForge (API key)",
                                    "horizon" => "Horizon registry (Rust)",
                                    _ => "Modrinth + CurseForge",
                                };
                                egui::ComboBox::from_id_salt(format!("pyre_src_{kind}"))
                                    .selected_text(src_label)
                                    .width(205.0)
                                    .show_ui(ui, |ui| {
                                        for (val, label) in [
                                            ("modrinth", "Modrinth (keyless)"),
                                            ("curseforge", "CurseForge (API key)"),
                                            ("both", "Modrinth + CurseForge"),
                                            ("horizon", "Horizon registry (Rust Edition)"),
                                        ] {
                                            if ui
                                                .selectable_value(
                                                    &mut self.cfg.search_source,
                                                    val.to_string(),
                                                    label,
                                                )
                                                .clicked()
                                            {
                                                do_search = true;
                                            }
                                        }
                                    });
                            }
                            if self.searching {
                                ui.spinner();
                            }
                        });
                        if do_search && !self.searching {
                            self.start_search(ctx);
                        }
                        let ver_txt = if horizon_mode {
                            horizon_store::game_version(
                                &self.paths.horizon_root(),
                                &self.cfg.horizon_version,
                            )
                        } else if self.cfg.selected_version.is_empty() {
                            "...".to_string()
                        } else {
                            self.cfg.selected_version.clone()
                        };
                        let detail = if horizon_mode {
                            "Horizon registry · installs go to Horizon's home folder (horizon-mods/, resourcepacks/, shaderpacks/)"
                        } else if kind == "mod" {
                            "Fabric loader · saved to the active instance"
                        } else if kind == "bedrock" {
                            "add-ons, packs, maps, skins and scripts · saved to Pyre's Bedrock library"
                        } else if kind == "resourcepack" {
                            "all versions · saved to the active instance and synced across instances"
                        } else {
                            "all versions · saved to the active instance"
                        };
                        ui.add_space(2.0);
                        let line = if kind == "bedrock" {
                            format!(
                                "{} catalog · {detail} · press Install to pick a package file",
                                bedrock_store::class_label(&self.bedrock_class)
                            )
                        } else {
                            format!(
                                "Builds for Minecraft {ver_txt} · {detail} · press Install to choose a compatible version"
                            )
                        };
                        ui.label(RichText::new(line).font(theme::semi(11.5)).color(faint));
                    });
                if let Some(err) = self.search_error.clone() {
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(RichText::new(err).size(12.5).color(self.warn_col()))
                            .wrap(),
                    );
                }
                if kind == "mod" {
                    self.port_outcome_ui(ui);
                }
                ui.add_space(12.0);

                // ---- two columns: search results on the left, installed sidebar right
                let avail = ui.available_size();
                let gap = 12.0;
                let sidebar_w = if horizon_mode || kind == "bedrock" {
                    300.0
                } else if kind == "mod" {
                    336.0
                } else {
                    280.0
                };
                let results_w = (avail.x - sidebar_w - gap).max(320.0);
                let results_h = avail.y.max(240.0);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    ui.allocate_ui_with_layout(
                        Vec2::new(results_w, results_h),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(results_w);
                            ScrollArea::vertical()
                                .id_salt(format!("pyre_results_{kind}"))
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());

                // ---- results
                if self.results.is_empty() && !self.searching {
                    ui.add(
                        egui::Label::new(
                            RichText::new("No results yet. Type a query and press Enter — or search with an empty box to list the most downloaded.")
                                .size(13.0)
                                .color(dim),
                        )
                        .wrap(),
                    );
                    ui.add_space(8.0);
                }
                let mut install: Option<usize> = None;
                let mut port: Option<usize> = None;
                for i in 0..self.results.len() {
                    let hit = self.results[i].clone();
                    let icon_tex = self.ensure_icon(ctx, &hit.icon_url);
                    let card_bg = self.card_bg();
                    let card_stroke = self.stroke();
                    Frame::none()
                        .fill(card_bg)
                        .stroke(Stroke::new(1.0_f32, card_stroke))
                        .rounding(Rounding::same(16.0))
                        .inner_margin(Margin::same(14.0))
                        .show(ui, |ui| {
                            let inner_w = ui.available_width();
                            ui.set_width(inner_w);
                            let right_w = if hit.project_type == "mod" && hit.source != "Horizon" {
                                236.0
                            } else {
                                114.0
                            };
                            ui.horizontal(|ui| {
                                let (tile, _) =
                                    ui.allocate_exact_size(Vec2::splat(46.0), Sense::hover());
                                let p = ui.painter();
                                match &icon_tex {
                                    Some(tex) => {
                                        theme::paint_rounded_image(p, tile, tex, 12.0, card_bg);
                                        p.rect_stroke(
                                            tile.shrink(0.5),
                                            Rounding::same(12.0),
                                            Stroke::new(1.0_f32, card_stroke),
                                        );
                                    }
                                    None => {
                                        let (g1, g2) = match hit.source.as_str() {
                                            "Modrinth" => (
                                                Color32::from_rgb(84, 220, 160),
                                                Color32::from_rgb(28, 150, 110),
                                            ),
                                            "Horizon" => (
                                                Color32::from_rgb(150, 132, 255),
                                                Color32::from_rgb(84, 62, 220),
                                            ),
                                            "Bedrock" => (
                                                Color32::from_rgb(72, 214, 180),
                                                Color32::from_rgb(26, 140, 128),
                                            ),
                                            _ => (
                                                Color32::from_rgb(255, 158, 88),
                                                Color32::from_rgb(226, 84, 32),
                                            ),
                                        };
                                        theme::paint_gradient_rounded(p, tile, 12.0, g1, g2);
                                        let letter = hit
                                            .title
                                            .chars()
                                            .next()
                                            .map(|c| c.to_uppercase().to_string())
                                            .unwrap_or_else(|| "?".into());
                                        p.text(
                                            tile.center(),
                                            Align2::CENTER_CENTER,
                                            &letter,
                                            theme::bold(19.0),
                                            Color32::WHITE,
                                        );
                                    }
                                }
                                ui.add_space(2.0);
                                ui.vertical(|ui| {
                                    ui.set_width((inner_w - 46.0 - right_w - 16.0).max(150.0));
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        ui.label(
                                            RichText::new(&hit.title)
                                                .font(theme::semi(15.5))
                                                .color(text),
                                        );
                                        let src_col = match hit.source.as_str() {
                                            "Modrinth" => self.ok_col(),
                                            "Horizon" => acc,
                                            "Bedrock" => Color32::from_rgb(72, 214, 180),
                                            _ => self.warn_col(),
                                        };
                                        ui.label(
                                            RichText::new(format!(
                                                "{} · {} downloads",
                                                hit.source,
                                                mods::count_label(hit.downloads)
                                            ))
                                            .font(theme::semi(11.0))
                                            .color(src_col),
                                        );
                                        if !hit.author.is_empty() {
                                            ui.label(
                                                RichText::new(format!("· by {}", hit.author))
                                                    .size(11.5)
                                                    .color(faint),
                                            );
                                        }
                                        if hit.source == "Bedrock" && !hit.horizon_kind.is_empty() {
                                            ui.label(
                                                RichText::new(format!("· {}", hit.horizon_kind))
                                                    .size(11.5)
                                                    .color(faint),
                                            );
                                        }
                                        if hit.source == "Horizon" && !hit.horizon_kind.is_empty() {
                                            let hk = match hit.horizon_kind.as_str() {
                                                "native-mod" => "native mod (official launcher only)",
                                                "mod" => "content mod",
                                                "resourcepack" => "resource pack",
                                                "shader" | "shaderpack" => "shader",
                                                other => other,
                                            };
                                            ui.label(
                                                RichText::new(format!("· {hk}"))
                                                    .size(11.5)
                                                    .color(faint),
                                            );
                                        }
                                    });
                                    ui.add_space(2.0);
                                    let desc: String = if hit.description.chars().count() > 220 {
                                        format!(
                                            "{}...",
                                            hit.description.chars().take(220).collect::<String>()
                                        )
                                    } else {
                                        hit.description.clone()
                                    };
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(desc).size(12.5).color(dim),
                                        )
                                        .wrap(),
                                    );
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let st = theme::ButtonStyle {
                                        top: self.accent_hi(),
                                        bottom: acc,
                                        text: theme::text_on(acc),
                                        radius: 10.0,
                                        height: 36.0,
                                        width: 96.0,
                                        glow: false,
                                    };
                                    if theme::gradient_button(
                                        ui,
                                        "Install",
                                        self.busy.is_none(),
                                        &st,
                                        self.card_bg2(),
                                        faint,
                                    )
                                    .clicked()
                                    {
                                        install = Some(i);
                                    }
                                    if hit.project_type == "mod" && hit.source != "Horizon" {
                                        if ui
                                            .add_enabled(
                                                self.busy.is_none(),
                                                egui::Button::new(
                                                    RichText::new("Port to Horizon").size(12.0),
                                                )
                                                .min_size(Vec2::new(120.0, 36.0)),
                                            )
                                            .on_hover_text(
                                                "Download the Java jar, carry its assets and data into a Horizon content mod, and install it only if Horizon can run it.",
                                            )
                                            .clicked()
                                        {
                                            port = Some(i);
                                        }
                                    }
                                });
                            });
                        });
                    if hit.source == "CurseForge" && self.cfg.cf_api_key.trim().is_empty() {
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("CurseForge needs a free API key from console.curseforge.com — add it in Settings.")
                                    .size(11.5)
                                    .color(self.warn_col()),
                            );
                        });
                    }
                    ui.add_space(8.0);
                }
                if let Some(i) = port {
                    if let Some(hit) = self.results.get(i).cloned() {
                        self.open_port_picker(ctx, hit);
                    }
                } else if let Some(i) = install {
                    if let Some(hit) = self.results.get(i).cloned() {
                        self.open_version_picker(ctx, hit);
                    }
                }
                ui.add_space(8.0);
                let footer = if kind == "bedrock" {
                    "Source: CurseForge Bedrock catalog via the public api.curse.tools mirror (no API key) · press Install to pick a package · press Open on a library file to import it into Minecraft"
                } else {
                    "Sources: Modrinth (keyless) · CurseForge (free API key in Settings) · Horizon registry for Rust Edition · press Install to pick a compatible build"
                };
                ui.label(
                    RichText::new(footer)
                        .font(theme::semi(11.0))
                        .color(faint),
                );
                                });
                        },
                    );
                    ui.allocate_ui_with_layout(
                        Vec2::new(sidebar_w, results_h),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(sidebar_w);
                            ScrollArea::vertical()
                                .id_salt(format!("pyre_installed_{kind}"))
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    self.installed_sidebar(ui, ctx, kind, horizon_mode);
                                });
                        },
                    );
                });
    }

    /// Right-hand installed-files card beside search results. For Java mods it
    /// carries update detection results, Update all and per-mod Update buttons.
    fn installed_sidebar(
        &mut self,
        ui: &mut Ui,
        ctx: &egui::Context,
        kind: &str,
        horizon_mode: bool,
    ) {
        let installed = self.installed(kind);
        let mod_mode = kind == "mod" && !horizon_mode;
        let updates = if mod_mode {
            self.current_mod_updates().to_vec()
        } else {
            Vec::new()
        };
        let update_names: Vec<String> = updates.iter().map(|u| u.file_name.clone()).collect();
        let acc = self.accent();
        let acc_hi = self.accent_hi();
        let text = self.text_col();
        let dim = self.text_dim();
        let faint = self.text_faint();
        let ok = self.ok_col();
        let warn = self.warn_col();
        let busy = self.busy.is_some();
        let checking = self.mod_checking;
        let check_error = self.mod_check_error.clone();
        let mc_version = self.java_mc_version();
        let mut to_remove: Option<String> = None;
        let mut to_open: Option<String> = None;
        let mut to_update: Option<String> = None;
        let mut update_all = false;
        let mut recheck = false;
        let mut open_folder = false;

        Frame::none()
            .fill(self.card_bg())
            .stroke(Stroke::new(1.0_f32, self.stroke()))
            .rounding(Rounding::same(16.0))
            .inner_margin(Margin::same(14.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let heading = if kind == "bedrock" {
                        "BEDROCK LIBRARY"
                    } else if horizon_mode {
                        "INSTALLED IN HORIZON HOME"
                    } else {
                        "INSTALLED"
                    };
                    ui.label(
                        RichText::new(format!("{heading} ({})", installed.len()))
                            .font(theme::semi(11.0))
                            .color(acc),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new(
                                RichText::new("Open folder").font(theme::semi(11.5)),
                            ))
                            .clicked()
                        {
                            open_folder = true;
                        }
                    });
                });
                ui.add_space(6.0);

                if mod_mode {
                    if !updates.is_empty() {
                        Frame::none()
                            .fill(theme::with_alpha(acc, 22))
                            .stroke(Stroke::new(1.0_f32, theme::with_alpha(acc, 120)))
                            .rounding(Rounding::same(12.0))
                            .inner_margin(Margin::same(10.0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new(format!(
                                        "{} UPDATE{} AVAILABLE",
                                        updates.len(),
                                        if updates.len() == 1 { "" } else { "S" }
                                    ))
                                    .font(theme::semi(10.5))
                                    .color(ok),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "Newer compatible builds for Minecraft {mc_version}."
                                    ))
                                    .size(11.5)
                                    .color(dim),
                                );
                                ui.add_space(6.0);
                                let st = theme::ButtonStyle {
                                    top: acc_hi,
                                    bottom: acc,
                                    text: theme::text_on(acc),
                                    radius: 9.0,
                                    height: 32.0,
                                    width: 0.0,
                                    glow: false,
                                };
                                if theme::gradient_button(
                                    ui,
                                    &format!("Update all ({})", updates.len()),
                                    !busy,
                                    &st,
                                    self.card_bg2(),
                                    faint,
                                )
                                .clicked()
                                {
                                    update_all = true;
                                }
                            });
                        ui.add_space(6.0);
                    } else if checking {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new("Checking installed mods for updates...")
                                    .size(11.5)
                                    .color(dim),
                            );
                        });
                    } else if let Some(err) = &check_error {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("Update check failed: {err}"))
                                    .size(11.5)
                                    .color(warn),
                            )
                            .wrap(),
                        );
                    } else if !mc_version.trim().is_empty() {
                        ui.label(
                            RichText::new(format!(
                                "All mods match the latest builds for Minecraft {mc_version}."
                            ))
                            .size(11.5)
                            .color(dim),
                        );
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !checking,
                                egui::Button::new(RichText::new("Check again").size(11.5)),
                            )
                            .on_hover_text(
                                "Re-scan installed jars against Modrinth and CurseForge",
                            )
                            .clicked()
                        {
                            recheck = true;
                        }
                        if checking {
                            ui.label(RichText::new("checking...").size(11.0).color(faint));
                        }
                    });
                    ui.add_space(6.0);
                }

                if installed.is_empty() {
                    let empty = if kind == "bedrock" {
                        "The Bedrock library is empty. Search the catalog and press Install."
                    } else {
                        "Nothing installed yet. Grab something from the results."
                    };
                    ui.add(
                        egui::Label::new(RichText::new(empty).size(12.0).color(dim)).wrap(),
                    );
                } else {
                    for (i, f) in installed.iter().enumerate() {
                        if i > 0 {
                            ui.add_space(6.0);
                            self.hairline(ui);
                            ui.add_space(6.0);
                        }
                        let upd = if mod_mode && update_names.iter().any(|n| n == f) {
                            updates.iter().find(|u| &u.file_name == f)
                        } else {
                            None
                        };
                        let inline_remove = !mod_mode || upd.is_none();
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let (r, _) =
                                ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                            ui.painter().circle_filled(
                                r.center(),
                                2.6,
                                if upd.is_some() { ok } else { acc },
                            );
                            let name_label = egui::Label::new(
                                RichText::new(f)
                                    .font(FontId::monospace(11.5))
                                    .color(text),
                            )
                            .truncate();
                            if inline_remove {
                                let btn_w = if kind == "bedrock" { 104.0 } else { 62.0 };
                                let label_w =
                                    (ui.available_width() - btn_w).max(72.0);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(label_w, 20.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.add(name_label);
                                    },
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    if ui
                                        .add_enabled(
                                            !busy || !mod_mode,
                                            egui::Button::new(
                                                RichText::new("Remove").size(11.0),
                                            ),
                                        )
                                        .clicked()
                                    {
                                        to_remove = Some(f.clone());
                                    }
                                    if kind == "bedrock"
                                        && ui
                                            .add(egui::Button::new(
                                                RichText::new("Open").size(11.0),
                                            ))
                                            .on_hover_text(
                                                "Hand this package to Minecraft's importer",
                                            )
                                            .clicked()
                                    {
                                        to_open = Some(f.clone());
                                    }
                                });
                            } else {
                                ui.add(name_label);
                            }
                        });
                        if mod_mode {
                            if let Some(u) = upd {
                                let change = if u.current_version.trim().is_empty() {
                                    format!("New build: {}", u.latest_version_name)
                                } else {
                                    format!(
                                        "{} -> {}",
                                        u.current_version, u.latest_version_name
                                    )
                                };
                                ui.add_space(1.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&change)
                                            .font(theme::semi(11.0))
                                            .color(ok),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(format!("{} · {change}", u.title));
                                ui.add_space(3.0);
                                ui.horizontal(|ui| {
                                    let btn = egui::Button::new(
                                        RichText::new("Update")
                                            .font(theme::semi(11.5))
                                            .color(theme::text_on(acc)),
                                    )
                                    .fill(acc)
                                    .rounding(Rounding::same(7.0))
                                    .min_size(Vec2::new(66.0, 24.0));
                                    if ui
                                        .add_enabled(!busy, btn)
                                        .on_hover_text(format!(
                                            "Replace with {} ({})",
                                            u.latest_version_name, u.latest_channel
                                        ))
                                        .clicked()
                                    {
                                        to_update = Some(f.clone());
                                    }
                                    if ui
                                        .add_enabled(
                                            !busy,
                                            egui::Button::new(
                                                RichText::new("Remove").size(11.0),
                                            ),
                                        )
                                        .clicked()
                                    {
                                        to_remove = Some(f.clone());
                                    }
                                });
                            }
                        }
                    }
                }
            });
        if let Some(f) = to_open {
            self.open_bedrock_package(&f);
        }
        if let Some(f) = to_update {
            self.update_single_mod(ctx, &f);
        }
        if update_all {
            self.update_all_mods(ctx);
        }
        if recheck {
            self.spawn_mod_update_check(ctx);
        }
        if let Some(f) = to_remove {
            self.remove_installed(kind, &f);
        }
        if open_folder {
            let dir = if kind == "bedrock" {
                self.paths.bedrock_library()
            } else {
                self.content_dir(kind)
            };
            self.open_folder(&dir);
        }
    }

    // ----- Modpacks tab ----------------------------------------------------

    fn modpacks_tab(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let text = self.text_col();
        let dim = self.text_dim();
        let faint = self.text_faint();
        let acc = self.accent();

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Modpacks")
                        .font(theme::bold(26.0))
                        .color(text),
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "Fabric modpacks from Modrinth (.mrpack) and CurseForge, plus local packs you drag in or import by path. Each pack becomes its own instance under instances/packs/ and pins the Minecraft version and exact Fabric loader it needs. Forge, NeoForge and Quilt packs are rejected.",
                        )
                        .size(13.0)
                        .color(dim),
                    )
                    .wrap(),
                );
                ui.add_space(10.0);

                // Active pack banner.
                if let Some(active) = modpacks::load_pack(&self.paths, self.cfg.active_modpack.trim())
                {
                    Frame::none()
                        .fill(theme::with_alpha(acc, 24))
                        .stroke(Stroke::new(1.2_f32, theme::with_alpha(acc, 150)))
                        .rounding(Rounding::same(14.0))
                        .inner_margin(Margin::same(14.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let (r, _) =
                                    ui.allocate_exact_size(Vec2::splat(9.0), Sense::hover());
                                ui.painter().circle_filled(r.center(), 3.6, acc);
                                ui.label(
                                    RichText::new(format!(
                                        "Active modpack: {} {}",
                                        active.name, active.version
                                    ))
                                    .font(theme::semi(14.0))
                                    .color(text),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "Minecraft {} · Fabric {} · instance packs/{}",
                                        active.mc_version, active.loader, active.id
                                    ))
                                    .size(12.0)
                                    .color(dim),
                                );
                                if ui
                                    .small_button(RichText::new("Deactivate").size(12.0))
                                    .on_hover_text(
                                        "Java launches and installs go back to the selected Minecraft version's instance",
                                    )
                                    .clicked()
                                {
                                    let id = active.id.clone();
                                    self.activate_pack(&id);
                                }
                            });
                        });
                    ui.add_space(10.0);
                }

                // Local import.
                Frame::none()
                    .fill(self.card_bg())
                    .stroke(Stroke::new(1.0_f32, self.stroke()))
                    .rounding(Rounding::same(16.0))
                    .inner_margin(Margin::same(14.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new("IMPORT A LOCAL PACK")
                                .font(theme::semi(11.0))
                                .color(acc),
                        );
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                            let te = egui::TextEdit::singleline(&mut self.pack_path_input)
                                .hint_text("Path to a .mrpack or CurseForge modpack .zip")
                                .desired_width(420.0)
                                .margin(Margin::symmetric(10.0, 7.0));
                            let resp = ui.add(te);
                            let enter = resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            let st = theme::ButtonStyle {
                                top: self.accent_hi(),
                                bottom: acc,
                                text: theme::text_on(acc),
                                radius: 10.0,
                                height: 34.0,
                                width: 118.0,
                                glow: false,
                            };
                            let clicked = theme::gradient_button(
                                ui,
                                "Import pack",
                                self.busy.is_none(),
                                &st,
                                self.card_bg2(),
                                faint,
                            )
                            .clicked();
                            if (clicked || enter) && self.busy.is_none() {
                                let raw = self.pack_path_input.clone();
                                self.import_pack_path(ctx, &raw);
                            }
                        });
                        ui.add_space(3.0);
                        ui.label(
                            RichText::new(
                                "Tip: you can also drag a .mrpack or modpack .zip anywhere onto the Pyre window.",
                            )
                            .size(11.5)
                            .color(faint),
                        );
                    });
                ui.add_space(12.0);

                // Installed packs.
                let packs = self.packs.clone();
                Frame::none()
                    .fill(self.card_bg())
                    .stroke(Stroke::new(1.0_f32, self.stroke()))
                    .rounding(Rounding::same(16.0))
                    .inner_margin(Margin::same(14.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("INSTALLED MODPACKS ({})", packs.len()))
                                    .font(theme::semi(11.0))
                                    .color(acc),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(egui::Button::new(
                                        RichText::new("Open packs folder").font(theme::semi(12.0)),
                                    ))
                                    .clicked()
                                {
                                    let dir = modpacks::packs_root(&self.paths);
                                    self.open_folder(&dir);
                                }
                            });
                        });
                        ui.add_space(4.0);
                        if packs.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(
                                        "No modpacks installed yet. Search below or import a local pack.",
                                    )
                                    .size(12.5)
                                    .color(dim),
                                )
                                .wrap(),
                            );
                        } else {
                            let active_id = self.cfg.active_modpack.trim().to_string();
                            let mut activate: Option<String> = None;
                            let mut remove: Option<String> = None;
                            for (i, p) in packs.iter().enumerate() {
                                if i > 0 {
                                    ui.add_space(6.0);
                                    self.hairline(ui);
                                    ui.add_space(6.0);
                                }
                                let is_active = active_id == p.id;
                                let armed = self.confirm_delete_pack.as_deref() == Some(&p.id);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let (dot, _) = ui.allocate_exact_size(
                                        Vec2::splat(8.0),
                                        Sense::hover(),
                                    );
                                    ui.painter().circle_filled(
                                        dot.center(),
                                        3.0,
                                        if is_active { acc } else { faint },
                                    );
                                    ui.label(
                                        RichText::new(format!("{} {}", p.name, p.version))
                                            .font(theme::semi(14.0))
                                            .color(text),
                                    );
                                    if is_active {
                                        ui.label(
                                            RichText::new("ACTIVE")
                                                .font(theme::semi(9.5))
                                                .color(acc),
                                        );
                                    }
                                    ui.label(
                                        RichText::new(format!(
                                            "Minecraft {} · Fabric {} · {}",
                                            p.mc_version, p.loader, p.source
                                        ))
                                        .size(11.5)
                                        .color(dim),
                                    );
                                });
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if ui
                                        .add_enabled(
                                            self.busy.is_none(),
                                            egui::Button::new(
                                                RichText::new(if is_active {
                                                    "Active — click to switch off"
                                                } else {
                                                    "Use this pack"
                                                })
                                                .size(12.0),
                                            )
                                            .min_size(Vec2::new(120.0, 28.0)),
                                        )
                                        .on_hover_text(
                                            "Java launches run this pack's Minecraft version and Fabric loader in its own instance",
                                        )
                                        .clicked()
                                    {
                                        activate = Some(p.id.clone());
                                    }
                                    if ui
                                        .small_button(RichText::new("Open folder").size(12.0))
                                        .clicked()
                                    {
                                        let dir = self
                                            .paths
                                            .instance(&format!("packs/{}", p.id));
                                        self.open_folder(&dir);
                                    }
                                    if ui
                                        .small_button(
                                            RichText::new(if armed {
                                                "Click again to delete"
                                            } else {
                                                "Delete"
                                            })
                                            .size(12.0),
                                        )
                                        .clicked()
                                    {
                                        remove = Some(p.id.clone());
                                    }
                                    ui.label(
                                        RichText::new(format!(
                                            "instance packs/{} · {} files",
                                            p.id, p.file_count
                                        ))
                                        .size(11.0)
                                        .color(faint),
                                    );
                                });
                            }
                            if let Some(id) = activate {
                                self.activate_pack(&id);
                            } else if let Some(id) = remove {
                                self.delete_pack_action(&id);
                            }
                        }
                    });
                ui.add_space(12.0);

                // Search toolbar.
                Frame::none()
                    .fill(self.card_bg())
                    .stroke(Stroke::new(1.0_f32, self.stroke()))
                    .rounding(Rounding::same(16.0))
                    .inner_margin(Margin::same(14.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let mut do_search = false;
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                            let te = egui::TextEdit::singleline(&mut self.search_query)
                                .hint_text("Search modpacks...")
                                .desired_width(360.0)
                                .margin(Margin::symmetric(10.0, 7.0));
                            let resp = ui.add(te);
                            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                do_search = true;
                            }
                            let st = theme::ButtonStyle {
                                top: self.accent_hi(),
                                bottom: acc,
                                text: theme::text_on(acc),
                                radius: 10.0,
                                height: 34.0,
                                width: 112.0,
                                glow: false,
                            };
                            if theme::gradient_button(
                                ui,
                                if self.searching { "Searching..." } else { "Search" },
                                !self.searching,
                                &st,
                                self.card_bg2(),
                                faint,
                            )
                            .clicked()
                            {
                                do_search = true;
                            }
                            if self.searching {
                                ui.spinner();
                            }
                        });
                        if do_search && !self.searching {
                            self.start_search(ctx);
                        }
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(
                                "Modrinth + CurseForge modpack index (keyless mirror) · no Minecraft version filter · press Install to pick a pack version",
                            )
                            .font(theme::semi(11.5))
                            .color(faint),
                        );
                    });
                if let Some(err) = self.search_error.clone() {
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(RichText::new(err).size(12.5).color(self.warn_col()))
                            .wrap(),
                    );
                }
                ui.add_space(12.0);

                // Results.
                if self.results.is_empty() && !self.searching {
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "No modpack results yet. Search by name, or search with an empty box to list the most downloaded packs.",
                            )
                            .size(13.0)
                            .color(dim),
                        )
                        .wrap(),
                    );
                }
                let mut install: Option<usize> = None;
                for i in 0..self.results.len() {
                    let hit = self.results[i].clone();
                    let icon_tex = self.ensure_icon(ctx, &hit.icon_url);
                    let card_bg = self.card_bg();
                    let card_stroke = self.stroke();
                    Frame::none()
                        .fill(card_bg)
                        .stroke(Stroke::new(1.0_f32, card_stroke))
                        .rounding(Rounding::same(16.0))
                        .inner_margin(Margin::same(14.0))
                        .show(ui, |ui| {
                            let inner_w = ui.available_width();
                            ui.set_width(inner_w);
                            ui.horizontal(|ui| {
                                let (tile, _) =
                                    ui.allocate_exact_size(Vec2::splat(46.0), Sense::hover());
                                let p = ui.painter();
                                match &icon_tex {
                                    Some(tex) => {
                                        theme::paint_rounded_image(p, tile, tex, 12.0, card_bg);
                                        p.rect_stroke(
                                            tile.shrink(0.5),
                                            Rounding::same(12.0),
                                            Stroke::new(1.0_f32, card_stroke),
                                        );
                                    }
                                    None => {
                                        let (g1, g2) = if hit.source == "Modrinth" {
                                            (
                                                Color32::from_rgb(84, 220, 160),
                                                Color32::from_rgb(28, 150, 110),
                                            )
                                        } else {
                                            (
                                                Color32::from_rgb(255, 158, 88),
                                                Color32::from_rgb(226, 84, 32),
                                            )
                                        };
                                        theme::paint_gradient_rounded(p, tile, 12.0, g1, g2);
                                        let letter = hit
                                            .title
                                            .chars()
                                            .next()
                                            .map(|c| c.to_uppercase().to_string())
                                            .unwrap_or_else(|| "?".into());
                                        p.text(
                                            tile.center(),
                                            Align2::CENTER_CENTER,
                                            &letter,
                                            theme::bold(19.0),
                                            Color32::WHITE,
                                        );
                                    }
                                }
                                ui.add_space(2.0);
                                ui.vertical(|ui| {
                                    ui.set_width((inner_w - 46.0 - 114.0 - 16.0).max(150.0));
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        ui.label(
                                            RichText::new(&hit.title)
                                                .font(theme::semi(15.5))
                                                .color(text),
                                        );
                                        let src_col = if hit.source == "Modrinth" {
                                            self.ok_col()
                                        } else {
                                            self.warn_col()
                                        };
                                        ui.label(
                                            RichText::new(format!(
                                                "{} · {} downloads",
                                                hit.source,
                                                mods::count_label(hit.downloads)
                                            ))
                                            .font(theme::semi(11.0))
                                            .color(src_col),
                                        );
                                        if !hit.author.is_empty() {
                                            ui.label(
                                                RichText::new(format!("· by {}", hit.author))
                                                    .size(11.5)
                                                    .color(faint),
                                            );
                                        }
                                    });
                                    ui.add_space(2.0);
                                    let desc: String = if hit.description.chars().count() > 220 {
                                        format!(
                                            "{}...",
                                            hit.description.chars().take(220).collect::<String>()
                                        )
                                    } else {
                                        hit.description.clone()
                                    };
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(desc).size(12.5).color(dim),
                                        )
                                        .wrap(),
                                    );
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let st = theme::ButtonStyle {
                                        top: self.accent_hi(),
                                        bottom: acc,
                                        text: theme::text_on(acc),
                                        radius: 10.0,
                                        height: 36.0,
                                        width: 96.0,
                                        glow: false,
                                    };
                                    if theme::gradient_button(
                                        ui,
                                        "Install",
                                        self.busy.is_none(),
                                        &st,
                                        self.card_bg2(),
                                        faint,
                                    )
                                    .clicked()
                                    {
                                        install = Some(i);
                                    }
                                });
                            });
                        });
                    ui.add_space(8.0);
                }
                if let Some(i) = install {
                    if let Some(hit) = self.results.get(i).cloned() {
                        self.open_version_picker(ctx, hit);
                    }
                }
                ui.add_space(8.0);
                ui.label(
                    RichText::new(
                        "Fabric only · Modrinth .mrpack and CurseForge pack zips (via api.curse.tools mirror) · active pack overrides the Java launch version and loader",
                    )
                    .font(theme::semi(11.0))
                    .color(faint),
                );
            });
    }

    // ----- Version chooser modal -------------------------------------------

    pub fn ui_version_picker(&mut self, ctx: &egui::Context) {
        let Some(picker) = self.version_picker.as_ref() else {
            return;
        };
        let hit = picker.hit.clone();
        let versions = picker.versions.clone();
        let loading = picker.loading;
        let error = picker.error.clone();
        let recommended = picker.recommended;
        let mc_version = picker.mc_version.clone();
        let loader = picker.loader.clone();
        let port_mode = picker.port_mode;
        let mut selected = picker.selected;
        let icon_tex = self.ensure_icon(ctx, &hit.icon_url);

        let acc = self.accent();
        let text = self.text_col();
        let dim = self.text_dim();
        let faint = self.text_faint();
        let card_bg = self.card_bg();
        let card_bg2 = self.card_bg2();
        let stroke = self.stroke();
        let ok = self.ok_col();
        let warn = self.warn_col();
        let err = self.err_col();
        let can_install = !loading && error.is_none() && selected.is_some() && self.busy.is_none();

        let target = if hit.project_type == "modpack" {
            "any Minecraft version (the pack pins Fabric)".to_string()
        } else if hit.source == "Bedrock" || hit.project_type == "bedrock" {
            "any Bedrock Edition platform".to_string()
        } else {
            match (&loader, mc_version.is_empty()) {
                (Some(_), false) => format!("Minecraft {mc_version} · Fabric loader"),
                (Some(_), true) => "Any Minecraft version · Fabric loader".to_string(),
                (None, false) => format!("Minecraft {mc_version}"),
                (None, true) => "Any Minecraft version".to_string(),
            }
        };

        let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut confirm = false;

        egui::Window::new(if port_mode { "Port to Horizon" } else { "Choose a version" })
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .collapsible(false)
            .resizable(false)
            .title_bar(false)
            .default_width(680.0)
            .show(ctx, |ui| {
                ui.set_width(668.0);

                // Header: icon, title, source and what we're matching against.
                ui.horizontal(|ui| {
                    let (tile, _) = ui.allocate_exact_size(Vec2::splat(54.0), Sense::hover());
                    let p = ui.painter();
                    match &icon_tex {
                        Some(tex) => {
                            theme::paint_rounded_image(p, tile, tex, 13.0, card_bg);
                            p.rect_stroke(
                                tile.shrink(0.5),
                                Rounding::same(13.0),
                                Stroke::new(1.0_f32, stroke),
                            );
                        }
                        None => {
                            let (g1, g2) = match hit.source.as_str() {
                                "Modrinth" => (
                                    Color32::from_rgb(84, 220, 160),
                                    Color32::from_rgb(28, 150, 110),
                                ),
                                "Horizon" => (
                                    Color32::from_rgb(150, 132, 255),
                                    Color32::from_rgb(84, 62, 220),
                                ),
                                "Bedrock" => (
                                    Color32::from_rgb(72, 214, 180),
                                    Color32::from_rgb(26, 140, 128),
                                ),
                                _ => (
                                    Color32::from_rgb(255, 158, 88),
                                    Color32::from_rgb(226, 84, 32),
                                ),
                            };
                            theme::paint_gradient_rounded(p, tile, 13.0, g1, g2);
                            let letter = hit
                                .title
                                .chars()
                                .next()
                                .map(|c| c.to_uppercase().to_string())
                                .unwrap_or_else(|| "?".into());
                            p.text(
                                tile.center(),
                                Align2::CENTER_CENTER,
                                &letter,
                                theme::bold(22.0),
                                Color32::WHITE,
                            );
                        }
                    }
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(if port_mode {
                                "PORT TO HORIZON"
                            } else {
                                "CHOOSE A VERSION"
                            })
                            .font(theme::semi(10.5))
                            .color(acc),
                        );
                        ui.add_space(1.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(&hit.title)
                                    .font(theme::semi(19.0))
                                    .color(text),
                            )
                            .truncate(),
                        );
                        ui.add_space(1.0);
                        ui.label(
                            RichText::new(if port_mode {
                                format!(
                                    "{} · {} · Java build for a Horizon content-mod port",
                                    hit.source,
                                    kind_label(&hit.project_type)
                                )
                            } else {
                                format!(
                                    "{} · {} · {} downloads",
                                    hit.source,
                                    kind_label(&hit.project_type),
                                    mods::count_label(hit.downloads)
                                )
                            })
                            .font(theme::semi(11.0))
                            .color(faint),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Close").size(12.5))
                                    .min_size(Vec2::new(64.0, 28.0)),
                            )
                            .clicked()
                        {
                            close = true;
                        }
                    });
                });

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (dot, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 3.2, acc);
                    ui.label(
                        RichText::new(format!(
                            "{} for {target}",
                            if port_mode {
                                "Java builds to carry over"
                            } else {
                                "Compatible builds for"
                            }
                        ))
                        .font(theme::semi(12.5))
                        .color(text),
                    );
                });
                ui.add_space(8.0);

                if loading {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        ui.spinner();
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!("Looking up builds that fit {target}..."))
                                .size(13.0)
                                .color(dim),
                        );
                    });
                    ui.add_space(24.0);
                } else if let Some(e) = &error {
                    Frame::none()
                        .fill(theme::with_alpha(err, 22))
                        .stroke(Stroke::new(1.0_f32, theme::with_alpha(err, 90)))
                        .rounding(Rounding::same(12.0))
                        .inner_margin(Margin::same(12.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.add(egui::Label::new(RichText::new(e).size(13.0).color(text)).wrap());
                        });
                } else if versions.is_empty() {
                    Frame::none()
                        .fill(card_bg2)
                        .stroke(Stroke::new(1.0_f32, stroke))
                        .rounding(Rounding::same(12.0))
                        .inner_margin(Margin::same(14.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new(format!(
                                    "No build of {} matches {target}.",
                                    hit.title
                                ))
                                .font(theme::semi(13.5))
                                .color(text),
                            );
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new(
                                    "Pick a different Minecraft version and search again, or install another project.",
                                )
                                .size(12.5)
                                .color(dim),
                            );
                        });
                } else {
                    ScrollArea::vertical()
                        .id_salt("pyre_version_rows")
                        .max_height(326.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 8.0;
                            for (i, v) in versions.iter().enumerate() {
                                let is_sel = selected == Some(i);
                                let is_best = recommended == Some(i);
                                let fill = if is_sel {
                                    theme::mix(card_bg2, acc, 0.10)
                                } else {
                                    card_bg2
                                };
                                let row = Frame::none()
                                    .fill(fill)
                                    .stroke(Stroke::new(
                                        if is_sel { 1.6_f32 } else { 1.0_f32 },
                                        if is_sel {
                                            theme::with_alpha(acc, 220)
                                        } else {
                                            stroke
                                        },
                                    ))
                                    .rounding(Rounding::same(12.0))
                                    .inner_margin(Margin::symmetric(12.0, 9.0))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 10.0;
                                            let (r, _) = ui.allocate_exact_size(
                                                Vec2::splat(18.0),
                                                Sense::hover(),
                                            );
                                            let c = r.center();
                                            let p = ui.painter();
                                            if is_sel {
                                                p.circle_filled(c, 8.5, theme::with_alpha(acc, 46));
                                                p.circle_stroke(c, 7.5, Stroke::new(1.8_f32, acc));
                                                p.circle_filled(c, 3.6, acc);
                                            } else {
                                                p.circle_stroke(c, 7.5, Stroke::new(1.4_f32, faint));
                                            }
                                            ui.vertical(|ui| {
                                                ui.spacing_mut().item_spacing.y = 3.0;
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.spacing_mut().item_spacing.x = 6.0;
                                                    ui.spacing_mut().item_spacing.y = 4.0;
                                                    ui.label(
                                                        RichText::new(&v.name)
                                                            .font(theme::semi(14.5))
                                                            .color(text),
                                                    );
                                                    let (ch_col, ch_label, ch_fill) =
                                                        match v.channel.as_str() {
                                                            "release" => (ok, "RELEASE", 26),
                                                            "beta" => (warn, "BETA", 26),
                                                            _ => (err, "ALPHA", 22),
                                                        };
                                                    Frame::none()
                                                        .fill(theme::with_alpha(ch_col, ch_fill))
                                                        .rounding(Rounding::same(6.0))
                                                        .inner_margin(Margin::symmetric(6.0, 2.0))
                                                        .show(ui, |ui| {
                                                            ui.label(
                                                                RichText::new(ch_label)
                                                                    .font(theme::semi(9.5))
                                                                    .color(ch_col),
                                                            );
                                                        });
                                                    if is_best {
                                                        Frame::none()
                                                            .fill(theme::with_alpha(acc, 34))
                                                            .stroke(Stroke::new(
                                                                1.0_f32,
                                                                theme::with_alpha(acc, 140),
                                                            ))
                                                            .rounding(Rounding::same(6.0))
                                                            .inner_margin(Margin::symmetric(6.0, 2.0))
                                                            .show(ui, |ui| {
                                                                ui.label(
                                                                    RichText::new("BEST MATCH")
                                                                        .font(theme::semi(9.5))
                                                                        .color(acc),
                                                                );
                                                            });
                                                    }
                                                    if !v.compatible {
                                                        Frame::none()
                                                            .fill(theme::with_alpha(faint, 22))
                                                            .rounding(Rounding::same(6.0))
                                                            .inner_margin(Margin::symmetric(6.0, 2.0))
                                                            .show(ui, |ui| {
                                                                ui.label(
                                                                    RichText::new("OTHER VERSION")
                                                                        .font(theme::semi(9.5))
                                                                        .color(faint),
                                                                );
                                                            });
                                                    }
                                                });
                                                let mut meta: Vec<String> = Vec::new();
                                                if !v.file_name.is_empty() {
                                                    meta.push(v.file_name.clone());
                                                }
                                                if !v.mc_versions.is_empty() {
                                                    let shown: Vec<&str> = v
                                                        .mc_versions
                                                        .iter()
                                                        .take(5)
                                                        .map(|s| s.as_str())
                                                        .collect();
                                                    let extra = v.mc_versions.len().saturating_sub(5);
                                                    meta.push(if extra > 0 {
                                                        format!(
                                                            "MC {} +{extra}",
                                                            shown.join(", ")
                                                        )
                                                    } else {
                                                        format!("MC {}", shown.join(", "))
                                                    });
                                                }
                                                if v.date.len() >= 10 {
                                                    meta.push(v.date[..10].to_string());
                                                }
                                                if v.downloads > 0 {
                                                    meta.push(format!(
                                                        "{} downloads",
                                                        mods::count_label(v.downloads)
                                                    ));
                                                }
                                                if !meta.is_empty() {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(meta.join("  ·  "))
                                                                .size(11.5)
                                                                .color(dim),
                                                        )
                                                        .wrap(),
                                                    );
                                                }
                                            });
                                        });
                                    });
                                let resp = row.response.interact(Sense::click());
                                if resp.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                if resp.clicked() {
                                    selected = Some(i);
                                }
                            }
                        });
                }

                ui.add_space(8.0);
                let (hr, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
                ui.painter().rect_filled(hr, Rounding::same(0.0), stroke);
                ui.add_space(8.0);

                if !loading && error.is_none() && !versions.is_empty() {
                    let preview = match selected.and_then(|i| versions.get(i)) {
                        Some(v) => {
                            if v.file_name.is_empty() {
                                v.name.clone()
                            } else {
                                v.file_name.clone()
                            }
                        }
                        None => "Pick a build above".to_string(),
                    };
                    ui.label(
                        RichText::new("SELECTED BUILD")
                            .font(theme::semi(10.0))
                            .color(faint),
                    );
                    ui.add_space(1.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("-> {preview}"))
                                .font(FontId::monospace(12.0))
                                .color(dim),
                        )
                        .truncate(),
                    );
                    ui.add_space(8.0);
                }

                if port_mode {
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "Pyre downloads the jar, carries its assets and data into a Horizon content mod, and installs it only if Horizon can run it. Otherwise it lists what didn't port and any matching project in the Horizon registry.",
                            )
                            .size(11.5)
                            .color(faint),
                        )
                        .wrap(),
                    );
                    ui.add_space(8.0);
                }

                ui.horizontal(|ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Cancel").size(14.0))
                                .min_size(Vec2::new(96.0, 38.0)),
                        )
                        .clicked()
                    {
                        close = true;
                    }
                    ui.add_space(2.0);
                    let st = theme::ButtonStyle {
                        top: self.accent_hi(),
                        bottom: acc,
                        text: theme::text_on(acc),
                        radius: 10.0,
                        height: 38.0,
                        width: 220.0,
                        glow: can_install,
                    };
                    if theme::gradient_button(
                        ui,
                        if port_mode {
                            "Download + port"
                        } else {
                            "Install selected"
                        },
                        can_install,
                        &st,
                        card_bg2,
                        faint,
                    )
                    .clicked()
                    {
                        confirm = true;
                    }
                    if self.busy.is_some() {
                        ui.label(
                            RichText::new("Another install is still running...")
                                .size(11.5)
                                .color(faint),
                        );
                    }
                });
            });

        if let Some(p) = self.version_picker.as_mut() {
            p.selected = selected;
        }
        if close {
            self.version_picker = None;
            return;
        }
        if confirm && can_install {
            self.confirm_version_pick(ctx);
        }
    }
}
