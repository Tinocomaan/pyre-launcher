use crate::app::{Profile, PyreApp, Tab, UpdateState};
use crate::config::{Config, GcPreset, Loader};
use crate::perf;
use crate::theme;
use crate::updater;
use eframe::egui::{
    self, Align, Align2, Color32, FontId, Frame, Layout, Margin, Pos2, Rect, RichText, Rounding,
    ScrollArea, Sense, Stroke, Ui, Vec2,
};

const ACCENT_PRESETS: [[u8; 3]; 8] = [
    [255, 98, 38],
    [255, 64, 129],
    [168, 85, 247],
    [59, 130, 246],
    [34, 197, 94],
    [234, 179, 8],
    [239, 68, 68],
    [20, 184, 166],
];

// The overlay is always dark so it reads cleanly over any game.
const OV_TEXT: Color32 = Color32::from_rgb(244, 241, 249);
const OV_DIM: Color32 = Color32::from_rgb(176, 172, 194);
const OV_FAINT: Color32 = Color32::from_rgb(124, 120, 144);

fn ov_card() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, 13)
}
fn ov_card2() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, 24)
}
fn ov_stroke() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, 26)
}

fn gc_short_ov(g: GcPreset) -> &'static str {
    match g {
        GcPreset::Aikar => "Aikar G1",
        GcPreset::Zgc => "ZGC",
        GcPreset::Tuned => "Tuned G1",
        GcPreset::Off => "Default",
    }
}

fn open_url(url: &str) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

#[allow(clippy::too_many_arguments)]
fn section(
    ui: &mut Ui,
    title: &str,
    accent: Color32,
    card_bg: Color32,
    stroke: Color32,
    add_contents: impl FnOnce(&mut Ui),
) {
    Frame::none()
        .fill(card_bg)
        .stroke(Stroke::new(1.0_f32, stroke))
        .rounding(Rounding::same(18.0))
        .inner_margin(Margin::same(18.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                let (r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 3.0, accent);
                ui.label(RichText::new(title).font(theme::semi(11.5)).color(accent));
            });
            ui.add_space(6.0);
            add_contents(ui);
        });
    ui.add_space(12.0);
}

impl PyreApp {
    // ----- Settings --------------------------------------------------------

    pub fn settings_tab(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let acc = self.accent();
        let card = self.card_bg();
        let stroke = self.stroke();
        let dim = self.text_dim();
        let faint = self.text_faint();
        let text = self.text_col();

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let max_w = 940.0_f32.min(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(max_w, 0.0),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.label(RichText::new("Settings").font(theme::bold(26.0)).color(text));
                            ui.label(
                                RichText::new("Every knob in one place. Changes save instantly and apply on next launch.")
                                    .size(13.0)
                                    .color(dim),
                            );
                            ui.add_space(12.0);

                            // ---------------- Game & Java ----------------
                            section(ui, "GAME & JAVA", acc, card, stroke, |ui| {
                                let show_snapshots = self.cfg.show_snapshots;
                                let version_options: Vec<String> = self
                                    .versions
                                    .iter()
                                    .filter(|(_, k)| k == "release" || show_snapshots)
                                    .map(|(id, _)| id.clone())
                                    .collect();
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Minecraft version").size(13.0));
                                    if self.versions_loaded && !version_options.is_empty() {
                                        let current = if self.cfg.selected_version.is_empty() {
                                            "Pick a version".to_string()
                                        } else {
                                            self.cfg.selected_version.clone()
                                        };
                                        let mut picked_version: Option<String> = None;
                                        egui::ComboBox::from_id_salt("settings_version_combo")
                                            .selected_text(current)
                                            .width(180.0)
                                            .show_ui(ui, |ui| {
                                                for id in &version_options {
                                                    if ui
                                                        .selectable_label(
                                                            self.cfg.selected_version == *id,
                                                            id,
                                                        )
                                                        .clicked()
                                                    {
                                                        picked_version = Some(id.clone());
                                                    }
                                                }
                                            });
                                        if let Some(v) = picked_version {
                                            self.select_java_version(&v);
                                        }
                                        ui.checkbox(&mut self.cfg.show_snapshots, "Show snapshots");
                                    } else {
                                        ui.spinner();
                                        ui.label(RichText::new("Loading versions...").size(12.5).color(dim));
                                    }
                                });
                                ui.label(
                                    RichText::new("Each Minecraft version keeps its own instance under instances/versions/<version> (mods, saves, configs). Settings and resource packs stay synced across all Java instances.")
                                        .size(11.5)
                                        .color(faint),
                                );
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Java Edition loader").size(13.0));
                                    for l in Loader::ALL {
                                        ui.selectable_value(&mut self.cfg.loader, l, l.label());
                                    }
                                });
                                ui.label(
                                    RichText::new("Rust Edition (Horizon) and Rust Bedrock (Cinnabar) are separate Rust games and ignore this switch.")
                                        .size(11.5)
                                        .color(faint),
                                );
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Cinnabar channel (Rust Bedrock)").size(13.0));
                                    for (key, label) in [("beta", "Beta (latest release)"), ("nightly", "Nightly")] {
                                        ui.selectable_value(&mut self.cfg.cinnabar_channel, key.to_string(), label);
                                    }
                                });
                                ui.label(
                                    RichText::new("Beta installs the newest tagged Cinnabar release; Nightly installs the rolling pre-release. Horizon's build (Latest nightly, an installed build, or a pinned tagged release) is chosen in the Horizon build picker on the Play tab.")
                                        .size(11.5)
                                        .color(faint),
                                );
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Java executable").size(13.0));
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.cfg.java_path)
                                            .hint_text("Auto-detect (leave empty)")
                                            .desired_width(330.0)
                                            .margin(Margin::symmetric(10.0, 7.0)),
                                    );
                                    if ui.button(RichText::new("Use detected").size(13.0)).clicked() {
                                        if let Some((p, _)) = self.java_best.clone() {
                                            self.cfg.java_path = p.to_string_lossy().to_string();
                                        }
                                    }
                                    if ui.button(RichText::new("Clear").size(13.0)).clicked() {
                                        self.cfg.java_path.clear();
                                    }
                                });
                                let java_info = match (&self.java_best, self.java_candidates.len()) {
                                    (Some((p, m)), n) => format!(
                                        "Best detected: Java {m} at {} ({n} candidate{} scanned)",
                                        p.display(),
                                        if n == 1 { "" } else { "s" }
                                    ),
                                    (None, _) => "No Java runtime detected yet. Install a JDK or paste a path above.".to_string(),
                                };
                                ui.label(RichText::new(java_info).size(11.5).color(faint));
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut self.cfg.custom_res, "Custom resolution");
                                    if self.cfg.custom_res {
                                        ui.add(
                                            egui::DragValue::new(&mut self.cfg.res_w)
                                                .range(320..=7680)
                                                .prefix("W "),
                                        );
                                        ui.add(
                                            egui::DragValue::new(&mut self.cfg.res_h)
                                                .range(240..=4320)
                                                .prefix("H "),
                                        );
                                    }
                                    ui.checkbox(&mut self.cfg.fullscreen, "Fullscreen");
                                });
                            });

                            // ---------------- Performance ----------------
                            section(ui, "PERFORMANCE", acc, card, stroke, |ui| {
                                ui.add(
                                    egui::Slider::new(&mut self.cfg.ram_mb, 512..=32768)
                                        .step_by(256.0)
                                        .text("RAM heap (MB)"),
                                );
                                let ram_note = if self.cfg.ram_mb > 12288 {
                                    "Over 12 GB rarely helps and can hurt GC pauses. 4-8 GB is the sweet spot for most packs."
                                } else if cfg!(target_os = "macos") {
                                    "Keep a couple of GB free for macOS. Xms = Xmx and AlwaysPreTouch are applied."
                                } else if cfg!(windows) {
                                    "Keep a couple of GB free for Windows. Xms = Xmx and AlwaysPreTouch are applied."
                                } else {
                                    "Keep a couple of GB free for the system. Xms = Xmx and AlwaysPreTouch are applied."
                                };
                                ui.label(RichText::new(ram_note).size(11.5).color(faint));
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("GC preset").size(13.0));
                                    egui::ComboBox::from_id_salt("settings_gc_combo")
                                        .selected_text(self.cfg.gc.label())
                                        .width(230.0)
                                        .show_ui(ui, |ui| {
                                            for g in GcPreset::ALL {
                                                ui.selectable_value(&mut self.cfg.gc, g, g.label());
                                            }
                                        });
                                });
                                ui.horizontal_wrapped(|ui| {
                                    ui.checkbox(&mut self.cfg.always_pretouch, "AlwaysPreTouch");
                                    ui.checkbox(&mut self.cfg.string_dedup, "String dedup");
                                    ui.checkbox(&mut self.cfg.auto_perf_pack, "Auto-install FPS pack on first Fabric launch");
                                });
                                ui.add_space(4.0);
                                ui.add(
                                    egui::Slider::new(&mut self.cfg.render_distance, 2..=32)
                                        .text("Render distance (chunks)"),
                                );
                                ui.add(
                                    egui::Slider::new(&mut self.cfg.simulation_distance, 5..=32)
                                        .text("Simulation distance (chunks)"),
                                );
                                ui.add(
                                    egui::Slider::new(&mut self.cfg.max_fps, 0..=480)
                                        .text("Max FPS (0 = unlimited)"),
                                );
                                ui.horizontal_wrapped(|ui| {
                                    ui.checkbox(&mut self.cfg.graphics_fast, "Graphics: Fast");
                                    ui.checkbox(&mut self.cfg.entity_shadows, "Entity shadows");
                                    ui.checkbox(&mut self.cfg.enable_vsync, "VSync");
                                    ui.checkbox(&mut self.cfg.apply_options, "Merge perf options.txt on launch");
                                });
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Particles").size(13.0));
                                    ui.selectable_value(&mut self.cfg.particles, 0, "Minimal");
                                    ui.selectable_value(&mut self.cfg.particles, 1, "Decreased");
                                    ui.selectable_value(&mut self.cfg.particles, 2, "All");
                                });
                                ui.add_space(6.0);
                                ui.horizontal_wrapped(|ui| {
                                    if ui
                                        .add_enabled(
                                            self.busy.is_none(),
                                            egui::Button::new(RichText::new("Install FPS Pack").font(theme::semi(13.0))),
                                        )
                                        .clicked()
                                    {
                                        self.install_fps_pack_action(ctx);
                                    }
                                    if ui.button(RichText::new("Write options.txt now").size(13.0)).clicked() {
                                        let d = self.paths.instance(&self.java_instance());
                                        if let Err(e) = perf::apply_options_txt(&d, &self.cfg) {
                                            self.error = Some(e);
                                        } else {
                                            if let Err(e) = crate::instances::publish_options(&self.paths, &d) {
                                                self.logs.push(format!("[instances] publish options failed: {e}"));
                                            }
                                            self.status = format!(
                                                "Performance options merged into instance {} and synced to all instances.",
                                                self.java_instance()
                                            );
                                        }
                                    }
                                });
                                ui.label(
                                    RichText::new("FPS pack: Sodium, Lithium, FerriteCore, ImmediatelyFast, EntityCulling, Krypton, Dynamic FPS, Fabric API.")
                                        .size(11.5)
                                        .color(faint),
                                );
                            });

                            // ---------------- Appearance ----------------
                            section(ui, "APPEARANCE", acc, card, stroke, |ui| {
                                ui.checkbox(&mut self.cfg.dark, "Dark theme");
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Accent").size(13.0));
                                    for rgb in ACCENT_PRESETS {
                                        let col = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                                        let selected = self.cfg.accent == rgb;
                                        let (rect, resp) =
                                            ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
                                        if ui.is_rect_visible(rect) {
                                            ui.painter().rect_filled(rect, Rounding::same(7.0), col);
                                            if selected {
                                                ui.painter().rect_stroke(
                                                    rect.expand(2.0),
                                                    Rounding::same(9.0),
                                                    Stroke::new(2.0_f32, self.text_col()),
                                                );
                                            }
                                        }
                                        if resp.clicked() {
                                            self.cfg.accent = rgb;
                                        }
                                        if resp.hovered() {
                                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                        }
                                    }
                                    ui.color_edit_button_srgb(&mut self.cfg.accent);
                                });
                                ui.add(egui::Slider::new(&mut self.cfg.font_scale, 0.8..=1.35).text("UI scale"));
                                ui.horizontal_wrapped(|ui| {
                                    ui.checkbox(&mut self.cfg.compact, "Compact layout");
                                    ui.checkbox(&mut self.cfg.open_overlay_on_start, "Open overlay on start");
                                });
                            });

                            // ---------------- Sources ----------------
                            section(ui, "MOD & PACK SOURCES", acc, card, stroke, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new("Modrinth — active, no key needed. Mods, resource packs and shaders are fetched from api.modrinth.com.")
                                            .size(12.0)
                                            .color(dim),
                                    )
                                    .wrap(),
                                );
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("CurseForge API key").size(13.0));
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.cfg.cf_api_key)
                                            .password(true)
                                            .hint_text("Paste your CurseForge API key")
                                            .desired_width(330.0)
                                            .margin(Margin::symmetric(10.0, 7.0)),
                                    );
                                });
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("CurseForge needs a free API key from console.curseforge.com to search and download.")
                                            .size(11.5)
                                            .color(faint),
                                    );
                                    if ui.small_button("Open console.curseforge.com").clicked() {
                                        open_url("https://console.curseforge.com/");
                                    }
                                });
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Microsoft OAuth client id").size(13.0));
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.cfg.ms_client_id)
                                            .desired_width(330.0)
                                            .margin(Margin::symmetric(10.0, 7.0)),
                                    );
                                    if ui.small_button("Reset to default").clicked() {
                                        self.cfg.ms_client_id = crate::auth::DEFAULT_CLIENT_ID.to_string();
                                    }
                                });
                                ui.label(
                                    RichText::new("Public client id used for the device-code sign-in flow. Swap in your own Azure app id if you prefer.")
                                        .size(11.5)
                                        .color(faint),
                                );
                                ui.add_space(8.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new("Bedrock Store — CurseForge's Minecraft Bedrock catalog (add-ons, texture packs, maps, skins, scripts) through the keyless api.curse.tools mirror; packages save to Pyre's Bedrock library. Modpacks — Modrinth .mrpack and CurseForge pack zips, searched keylessly and installed as Fabric-only instances; Forge, NeoForge and Quilt packs are rejected.")
                                            .size(11.5)
                                            .color(faint),
                                    )
                                    .wrap(),
                                );
                            });

                            // ---------------- Updates ----------------
                            section(ui, "LAUNCHER UPDATES", acc, card, stroke, |ui| {
                                let cur = updater::current_version().to_string();
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    ui.label(
                                        RichText::new(format!("Pyre v{cur}"))
                                            .font(theme::semi(14.0))
                                            .color(text),
                                    );
                                    ui.label(
                                        RichText::new(format!(
                                            "{} build · updates replace the installed app in place and restart Pyre",
                                            if cfg!(target_os = "macos") { "macOS universal" } else { "Windows x64" }
                                        ))
                                        .size(12.0)
                                        .color(dim),
                                    );
                                });
                                ui.add_space(3.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new("Checks GitHub Releases for this OS, downloads the release asset over HTTPS, verifies its SHA-256 against the release's SHA256SUMS.txt, then stages a helper that swaps the executable (Windows) or Pyre.app bundle (macOS) after Pyre exits and relaunches it.")
                                            .size(11.5)
                                            .color(faint),
                                    )
                                    .wrap(),
                                );
                                ui.add_space(6.0);
                                ui.checkbox(
                                    &mut self.cfg.auto_update_check,
                                    "Check for launcher updates on startup",
                                );

                                let state = self.update_state.clone();
                                let busy_checking = matches!(
                                    state,
                                    UpdateState::Checking | UpdateState::Downloading { .. }
                                );
                                ui.add_space(6.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                                    if ui
                                        .add_enabled(
                                            !busy_checking && self.busy.is_none(),
                                            egui::Button::new(
                                                RichText::new("Check now").font(theme::semi(13.0)),
                                            )
                                            .min_size(Vec2::new(110.0, 34.0)),
                                        )
                                        .clicked()
                                    {
                                        self.check_updates(ctx);
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Open releases page").size(13.0),
                                            )
                                            .min_size(Vec2::new(150.0, 34.0)),
                                        )
                                        .clicked()
                                    {
                                        open_url(&format!(
                                            "https://github.com/{}/releases/latest",
                                            updater::REPO
                                        ));
                                    }
                                    match &state {
                                        UpdateState::Checking => {
                                            ui.spinner();
                                            ui.label(
                                                RichText::new("Checking GitHub Releases...")
                                                    .size(12.5)
                                                    .color(dim),
                                            );
                                        }
                                        UpdateState::UpToDate(v) => {
                                            ui.label(
                                                RichText::new(format!("You're on the latest version ({v})."))
                                                    .size(12.5)
                                                    .color(self.ok_col()),
                                            );
                                        }
                                        UpdateState::Error(e) => {
                                            ui.label(
                                                RichText::new(format!("Update check failed: {e}"))
                                                    .size(12.5)
                                                    .color(self.warn_col()),
                                            );
                                        }
                                        _ => {}
                                    }
                                });

                                if let Some(info) = state.available().cloned() {
                                    ui.add_space(8.0);
                                    Frame::none()
                                        .fill(theme::with_alpha(acc, 22))
                                        .stroke(Stroke::new(1.0_f32, theme::with_alpha(acc, 130)))
                                        .rounding(Rounding::same(12.0))
                                        .inner_margin(Margin::same(12.0))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.label(
                                                RichText::new(format!(
                                                    "Pyre {} is available — {} ({:.1} MB)",
                                                    info.version,
                                                    info.asset_name,
                                                    info.size as f64 / (1024.0 * 1024.0)
                                                ))
                                                .font(theme::semi(13.5))
                                                .color(text),
                                            );
                                            if !info.notes.is_empty() {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&info.notes)
                                                            .size(11.5)
                                                            .color(dim),
                                                    )
                                                    .wrap(),
                                                );
                                            }
                                            ui.add_space(6.0);
                                            let st = theme::ButtonStyle {
                                                top: self.accent_hi(),
                                                bottom: acc,
                                                text: theme::text_on(acc),
                                                radius: 10.0,
                                                height: 38.0,
                                                width: 230.0,
                                                glow: true,
                                            };
                                            if theme::gradient_button(
                                                ui,
                                                &format!("Update to {} & restart", info.version),
                                                !busy_checking && self.busy.is_none(),
                                                &st,
                                                self.card_bg2(),
                                                faint,
                                            )
                                            .clicked()
                                            {
                                                self.begin_update(ctx);
                                            }
                                        });
                                }

                                if let UpdateState::Downloading { version, progress } = &state {
                                    ui.add_space(8.0);
                                    ui.label(
                                        RichText::new(format!(
                                            "Downloading Pyre {version} and staging the swap helper..."
                                        ))
                                        .size(12.5)
                                        .color(dim),
                                    );
                                    ui.add(
                                        egui::ProgressBar::new(*progress as f32)
                                            .show_percentage()
                                            .desired_width(ui.available_width().min(520.0)),
                                    );
                                    ui.label(
                                        RichText::new("Pyre closes as soon as the helper is ready, swaps the app, and relaunches into the new version.")
                                            .size(11.5)
                                            .color(faint),
                                    );
                                }
                                if let UpdateState::Error(e) = &state {
                                    if self.logs.iter().any(|l| l.contains("[update]")) {
                                        ui.add_space(4.0);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!(
                                                    "Last update attempt: {e}. Pyre keeps running on v{cur}."
                                                ))
                                                .size(11.5)
                                                .color(faint),
                                            )
                                            .wrap(),
                                        );
                                    }
                                }
                                if self.relaunching {
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new("Update helper is ready — closing Pyre so it can swap the app and relaunch...")
                                            .size(12.5)
                                            .color(acc),
                                    );
                                }
                            });

                            // ---------------- Discord Rich Presence ----------------
                            section(ui, "DISCORD RICH PRESENCE", acc, card, stroke, |ui| {
                                ui.checkbox(
                                    &mut self.cfg.discord_rpc,
                                    "Show Pyre activity in Discord",
                                );
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new("Discord application id").size(13.0));
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.cfg.discord_client_id)
                                            .hint_text("Paste your Discord Application ID")
                                            .desired_width(300.0)
                                            .margin(Margin::symmetric(10.0, 7.0)),
                                    );
                                    if ui.small_button("Open Discord Developer Portal").clicked() {
                                        open_url("https://discord.com/developers/applications");
                                    }
                                });
                                ui.add_space(2.0);
                                let id = self.cfg.discord_client_id.trim();
                                let valid_id = !id.is_empty() && id.chars().all(|c| c.is_ascii_digit());
                                let (line, col) = if !self.cfg.discord_rpc {
                                    ("Off — Pyre does not open Discord's local IPC socket.".to_string(), faint)
                                } else if id.is_empty() {
                                    ("Create a Discord application (any name, no bot needed), copy its Application ID here, and keep the Discord desktop app running. You can also set PYRE_DISCORD_CLIENT_ID in the environment.".to_string(), self.warn_col())
                                } else if !valid_id {
                                    ("That Application ID has non-digit characters — copy the numeric Application ID from General Information.".to_string(), self.warn_col())
                                } else {
                                    ("On — talks only to Discord's local IPC socket (named pipe on Windows, Unix socket on macOS). Shows the selected edition, current tab/launch, active modpack and elapsed time; reconnects when Discord opens.".to_string(), faint)
                                };
                                ui.add(egui::Label::new(RichText::new(line).size(11.5).color(col)).wrap());
                            });

                            // ---------------- Maintenance ----------------
                            section(ui, "DATA & MAINTENANCE", acc, card, stroke, |ui| {
                                ui.label(
                                    RichText::new(format!("Data folder: {}", self.paths.root.display()))
                                        .font(FontId::monospace(12.0))
                                        .color(dim),
                                );
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    if ui.button(RichText::new("Open data folder").size(13.0)).clicked() {
                                        let root = self.paths.root.clone();
                                        self.open_folder(&root);
                                    }
                                    if ui.button(RichText::new("Open logs folder").size(13.0)).clicked() {
                                        let logs = self.paths.logs();
                                        self.open_folder(&logs);
                                    }
                                    if ui.button(RichText::new("Reset settings (keep session)").size(13.0)).clicked() {
                                        let version = self.cfg.selected_version.clone();
                                        let refresh = self.cfg.refresh_token.clone();
                                        let player = self.cfg.player_name.clone();
                                        let mut fresh = Config::default();
                                        fresh.selected_version = version;
                                        fresh.refresh_token = refresh;
                                        if self.session.user_type != "msa" {
                                            fresh.player_name = player;
                                        }
                                        self.cfg = fresh;
                                        self.status = "Settings reset to defaults.".into();
                                    }
                                });
                            });

                            ui.label(
                                RichText::new("Pyre is ad-free by construction: no ad SDKs, no analytics, no sponsored placements.")
                                    .size(11.5)
                                    .color(faint),
                            );
                            ui.add_space(10.0);
                        },
                    );
                });
            });
    }

    // ----- Logs ------------------------------------------------------------

    pub fn logs_tab(&mut self, ui: &mut Ui) {
        let text = self.text_col();
        let dim = self.text_dim();
        let faint = self.text_faint();
        let acc = self.accent();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Logs").font(theme::bold(26.0)).color(text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(format!("{} lines", self.logs.len())).font(theme::semi(11.5)).color(faint));
                if ui.button(RichText::new("Open log file").size(13.0)).clicked() {
                    let file = self.paths.logs().join("pyre.log");
                    self.open_folder(&file);
                }
                if ui.button(RichText::new("Clear").size(13.0)).clicked() {
                    self.logs.clear();
                }
                if ui.button(RichText::new("Copy all").size(13.0)).clicked() {
                    ui.ctx().copy_text(self.logs.join("\n"));
                }
            });
        });
        ui.add_space(10.0);
        Frame::none()
            .fill(self.card_bg())
            .stroke(Stroke::new(1.0_f32, self.stroke()))
            .rounding(Rounding::same(16.0))
            .inner_margin(Margin::same(14.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_height((ui.available_height() - 4.0).max(200.0));
                ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.logs.is_empty() {
                            ui.label(RichText::new("Nothing logged yet. Launch something.").size(13.0).color(dim));
                        }
                        let err = self.err_col();
                        for line in &self.logs {
                            let col = if line.starts_with("[error]") {
                                err
                            } else if line.starts_with('[') {
                                acc
                            } else {
                                text
                            };
                            ui.label(RichText::new(line).font(FontId::monospace(12.0)).color(col));
                        }
                    });
            });
    }

    // ----- In-game overlay --------------------------------------------------

    fn overlay_visuals(&self) -> egui::Visuals {
        let acc = self.accent();
        let mut v = egui::Visuals::dark();
        v.dark_mode = true;
        v.override_text_color = Some(OV_TEXT);
        v.panel_fill = Color32::TRANSPARENT;
        v.window_fill = Color32::from_rgb(16, 14, 22);
        v.extreme_bg_color = Color32::from_rgba_unmultiplied(255, 255, 255, 18);
        v.faint_bg_color = ov_card2();
        v.selection.bg_fill = theme::with_alpha(acc, 80);
        v.selection.stroke = Stroke::new(1.0_f32, acc);
        v.hyperlink_color = acc;
        v.widgets.inactive.bg_fill = ov_card2();
        v.widgets.inactive.weak_bg_fill = ov_card2();
        v.widgets.inactive.rounding = Rounding::same(9.0);
        v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, ov_stroke());
        v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, OV_TEXT);
        v.widgets.hovered.bg_fill = theme::mix(ov_card2(), acc, 0.30);
        v.widgets.hovered.weak_bg_fill = theme::mix(ov_card2(), acc, 0.24);
        v.widgets.hovered.rounding = Rounding::same(9.0);
        v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, theme::with_alpha(acc, 170));
        v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, OV_TEXT);
        v.widgets.active.bg_fill = acc;
        v.widgets.active.weak_bg_fill = theme::with_alpha(acc, 210);
        v.widgets.active.rounding = Rounding::same(9.0);
        v.widgets.active.bg_stroke = Stroke::new(1.0_f32, acc);
        v.widgets.active.fg_stroke = Stroke::new(1.0_f32, theme::text_on(acc));
        v.widgets.open.bg_fill = theme::with_alpha(acc, 200);
        v.widgets.open.weak_bg_fill = theme::with_alpha(acc, 140);
        v.widgets.open.rounding = Rounding::same(9.0);
        v.slider_trailing_fill = true;
        v
    }

    /// Floating, always-on-top overlay viewport that sits above the game.
    pub fn show_overlay(&mut self, ctx: &egui::Context) {
        let vp_id = egui::ViewportId::from_hash_of("pyre_overlay");
        let (w, h) = (860.0_f32, 630.0_f32);
        let mut builder = egui::ViewportBuilder::default()
            .with_title("Pyre Overlay")
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false)
            .with_inner_size([w, h])
            .with_min_inner_size([w, h])
            .with_max_inner_size([w, h])
            .with_icon(std::sync::Arc::new(theme::icon_data()));
        if let Some(r) = ctx.input(|i| i.viewport().inner_rect) {
            let c = r.center();
            builder = builder.with_position([(c.x - w * 0.5).max(0.0), (c.y - h * 0.5).max(0.0)]);
        }
        let mut keep_open = true;
        ctx.show_viewport_immediate(vp_id, builder, |vctx, class| {
            if class == egui::ViewportClass::Embedded {
                return;
            }
            if vctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                keep_open = false;
            }
            if vctx.input(|i| i.viewport().close_requested()) {
                keep_open = false;
            }
            vctx.set_visuals(self.overlay_visuals());
            {
                let mut style = (*vctx.style()).clone();
                style.spacing.item_spacing = Vec2::new(8.0, 6.0);
                style.spacing.button_padding = Vec2::new(10.0, 5.0);
                style.spacing.interact_size.y = 24.0;
                style.spacing.window_margin = Margin::same(0.0);
                vctx.set_style(style);
            }
            egui::CentralPanel::default()
                .frame(Frame::none())
                .show(vctx, |ui| {
                    self.overlay_body(ui, vctx, &mut keep_open);
                });
        });
        if !keep_open {
            self.overlay_open = false;
        }
    }

    fn overlay_body(&mut self, ui: &mut Ui, vctx: &egui::Context, keep_open: &mut bool) {
        let acc = self.accent();
        let acc_hi = self.accent_hi();
        let full = ui.max_rect();
        let p = ui.painter().clone();

        // Rounded dark glass panel painted on the transparent viewport.
        p.rect_filled(full, Rounding::same(20.0), Color32::from_rgba_unmultiplied(13, 12, 19, 246));
        let flare = Rect::from_min_size(full.min + Vec2::new(24.0, 1.0), Vec2::new(full.width() * 0.42, 2.5));
        theme::paint_gradient_h(&p, flare, theme::with_alpha(acc_hi, 220), Color32::TRANSPARENT);
        p.rect_stroke(
            full.shrink(0.75),
            Rounding::same(20.0),
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 30)),
        );

        // Drag anywhere on the background to move the overlay.
        let drag = ui.interact(full, egui::Id::new("pyre_overlay_drag"), Sense::click_and_drag());
        if drag.drag_started() {
            vctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }

        Frame::none().inner_margin(Margin::same(20.0)).show(ui, |ui| {
            // ---- header
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (ir, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                theme::paint_texture(ui.painter(), ir, &self.art.icon);
                ui.label(RichText::new("PYRE").font(theme::bold(22.0)).color(Color32::WHITE));
                Frame::none()
                    .fill(theme::with_alpha(acc, 46))
                    .stroke(Stroke::new(1.0_f32, theme::with_alpha(acc, 145)))
                    .rounding(Rounding::same(9.0))
                    .inner_margin(Margin::symmetric(8.0, 4.0))
                    .show(ui, |ui| {
                        ui.label(RichText::new("IN-GAME OVERLAY").font(theme::semi(10.0)).color(acc_hi));
                    });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new(RichText::new("Close").font(theme::semi(12.0))))
                        .clicked()
                    {
                        *keep_open = false;
                    }
                    ui.add_space(4.0);
                    ui.label(RichText::new("Right Shift or Esc").font(theme::semi(11.0)).color(OV_FAINT));
                });
            });
            ui.add_space(12.0);

            // ---- HUD tiles
            let avail = ui.available_width();
            let gap = 8.0;
            let tile_w = ((avail - gap * 5.0) / 6.0).max(60.0);
            let (hud_rect, _) = ui.allocate_exact_size(Vec2::new(avail, 60.0), Sense::hover());
            let hp = ui.painter().clone();
            let fps_val = if self.cfg.max_fps == 0 {
                "Unlimited".to_string()
            } else {
                self.cfg.max_fps.to_string()
            };
            let stats: [(&str, String); 5] = [
                ("HEAP", format!("{} MB", self.cfg.ram_mb)),
                ("GC", gc_short_ov(self.cfg.gc).to_string()),
                ("RENDER", format!("{} chunks", self.cfg.render_distance)),
                ("FPS CAP", fps_val),
                ("MODS", format!("{}", self.installed("mod").len())),
            ];
            for (i, (label, value)) in stats.iter().enumerate() {
                let tr = Rect::from_min_size(
                    Pos2::new(hud_rect.left() + i as f32 * (tile_w + gap), hud_rect.top()),
                    Vec2::new(tile_w, 60.0),
                );
                hp.rect_filled(tr, Rounding::same(12.0), ov_card());
                hp.rect_stroke(tr.shrink(0.5), Rounding::same(12.0), Stroke::new(1.0_f32, ov_stroke()));
                hp.text(Pos2::new(tr.left() + 12.0, tr.top() + 10.0), Align2::LEFT_TOP, *label, theme::semi(9.5), OV_FAINT);
                hp.text(Pos2::new(tr.left() + 12.0, tr.bottom() - 11.0), Align2::LEFT_BOTTOM, value, theme::semi(15.5), Color32::WHITE);
            }
            let pr = Rect::from_min_size(
                Pos2::new(hud_rect.left() + 5.0 * (tile_w + gap), hud_rect.top()),
                Vec2::new(tile_w, 60.0),
            );
            let presp = ui.interact(pr, egui::Id::new("pyre_ov_profile"), Sense::click());
            if presp.hovered() {
                hp.rect_filled(pr, Rounding::same(12.0), theme::with_alpha(acc, 46));
                hp.rect_stroke(pr.shrink(0.5), Rounding::same(12.0), Stroke::new(1.0_f32, theme::with_alpha(acc, 170)));
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            } else {
                hp.rect_filled(pr, Rounding::same(12.0), ov_card());
                hp.rect_stroke(pr.shrink(0.5), Rounding::same(12.0), Stroke::new(1.0_f32, ov_stroke()));
            }
            hp.text(Pos2::new(pr.left() + 12.0, pr.top() + 10.0), Align2::LEFT_TOP, "PROFILE · CLICK", theme::semi(9.5), OV_FAINT);
            hp.text(Pos2::new(pr.left() + 12.0, pr.bottom() - 11.0), Align2::LEFT_BOTTOM, self.profile.label(), theme::semi(15.5), Color32::WHITE);
            if presp.clicked() {
                let next = match self.profile {
                    Profile::Java => Profile::Rust,
                    Profile::Rust => Profile::Bedrock,
                    Profile::Bedrock => Profile::RustBedrock,
                    Profile::RustBedrock => Profile::Java,
                };
                self.profile = next;
                self.cfg.last_profile = next.key().to_string();
            }

            // ---- controls
            ui.add_space(12.0);
            ui.columns(2, |cols| {
                cols[0].spacing_mut().item_spacing.y = 6.0;
                cols[1].spacing_mut().item_spacing.y = 6.0;

                Frame::none()
                    .fill(ov_card())
                    .stroke(Stroke::new(1.0_f32, ov_stroke()))
                    .rounding(Rounding::same(16.0))
                    .inner_margin(Margin::same(14.0))
                    .show(&mut cols[0], |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("PERFORMANCE").font(theme::semi(10.5)).color(acc_hi));
                        ui.add_space(2.0);
                        ui.add(
                            egui::Slider::new(&mut self.cfg.ram_mb, 512..=32768)
                                .step_by(256.0)
                                .text("Heap (MB)"),
                        );
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("GC preset").size(13.0).color(OV_DIM));
                            egui::ComboBox::from_id_salt("ov_gc")
                                .selected_text(self.cfg.gc.label())
                                .width(210.0)
                                .show_ui(ui, |ui| {
                                    for g in GcPreset::ALL {
                                        ui.selectable_value(&mut self.cfg.gc, g, g.label());
                                    }
                                });
                        });
                        ui.add(egui::Slider::new(&mut self.cfg.render_distance, 2..=32).text("Render distance"));
                        ui.add(egui::Slider::new(&mut self.cfg.simulation_distance, 5..=32).text("Simulation distance"));
                        ui.add(egui::Slider::new(&mut self.cfg.max_fps, 0..=480).text("Max FPS (0 = unlimited)"));
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Particles").size(13.0).color(OV_DIM));
                            ui.selectable_value(&mut self.cfg.particles, 0, "Minimal");
                            ui.selectable_value(&mut self.cfg.particles, 1, "Decreased");
                            ui.selectable_value(&mut self.cfg.particles, 2, "All");
                        });
                        ui.checkbox(&mut self.cfg.graphics_fast, RichText::new("Graphics: Fast").size(13.0));
                        ui.checkbox(&mut self.cfg.entity_shadows, RichText::new("Entity shadows").size(13.0));
                        ui.checkbox(&mut self.cfg.enable_vsync, RichText::new("VSync").size(13.0));
                        ui.checkbox(&mut self.cfg.apply_options, RichText::new("Merge options.txt on launch").size(13.0));
                    });

                Frame::none()
                    .fill(ov_card())
                    .stroke(Stroke::new(1.0_f32, ov_stroke()))
                    .rounding(Rounding::same(16.0))
                    .inner_margin(Margin::same(14.0))
                    .show(&mut cols[1], |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("TUNING & LOOK").font(theme::semi(10.5)).color(acc_hi));
                        ui.add_space(2.0);
                        ui.checkbox(&mut self.cfg.always_pretouch, RichText::new("AlwaysPreTouch").size(13.0));
                        ui.checkbox(&mut self.cfg.string_dedup, RichText::new("String dedup").size(13.0));
                        ui.checkbox(&mut self.cfg.auto_perf_pack, RichText::new("Auto-install FPS pack on first Fabric launch").size(13.0));
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut self.cfg.dark, RichText::new("Dark theme").size(13.0));
                            ui.checkbox(&mut self.cfg.compact, RichText::new("Compact").size(13.0));
                        });
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut self.cfg.custom_res, RichText::new("Custom resolution").size(13.0));
                            if self.cfg.custom_res {
                                ui.add(egui::DragValue::new(&mut self.cfg.res_w).range(320..=7680).prefix("W "));
                                ui.add(egui::DragValue::new(&mut self.cfg.res_h).range(240..=4320).prefix("H "));
                            }
                        });
                        ui.add(egui::Slider::new(&mut self.cfg.font_scale, 0.8..=1.35).text("UI scale"));
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Accent").size(13.0).color(OV_DIM));
                            for rgb in ACCENT_PRESETS {
                                let col = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                                let (rect, resp) = ui.allocate_exact_size(Vec2::splat(19.0), Sense::click());
                                ui.painter().rect_filled(rect, Rounding::same(6.0), col);
                                if self.cfg.accent == rgb {
                                    ui.painter().rect_stroke(
                                        rect.expand(2.0),
                                        Rounding::same(8.0),
                                        Stroke::new(1.8_f32, Color32::WHITE),
                                    );
                                }
                                if resp.clicked() {
                                    self.cfg.accent = rgb;
                                }
                                if resp.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                            }
                            ui.color_edit_button_srgb(&mut self.cfg.accent);
                        });
                        ui.add_space(4.0);
                        let st = theme::ButtonStyle {
                            top: acc_hi,
                            bottom: acc,
                            text: theme::text_on(acc),
                            radius: 10.0,
                            height: 36.0,
                            width: 0.0,
                            glow: false,
                        };
                        if theme::gradient_button(ui, "Install FPS Pack", self.busy.is_none(), &st, ov_card2(), OV_FAINT)
                            .clicked()
                        {
                            self.install_fps_pack_action(vctx);
                        }
                    });
            });

            // ---- footer
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Toggles above windowed / borderless Minecraft · Changes apply on next launch")
                        .font(theme::semi(11.0))
                        .color(OV_FAINT),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let st = theme::ButtonStyle {
                        top: acc_hi,
                        bottom: acc,
                        text: theme::text_on(acc),
                        radius: 11.0,
                        height: 36.0,
                        width: 168.0,
                        glow: true,
                    };
                    if theme::gradient_button(ui, "Back to game", true, &st, ov_card2(), OV_FAINT).clicked() {
                        *keep_open = false;
                    }
                });
            });
        });
    }

    // ----- Microsoft sign-in modal ------------------------------------------

    pub fn ui_auth_modal(&mut self, ctx: &egui::Context) {
        let acc = self.accent();
        let dim = self.text_dim();
        let mut close = false;
        egui::Window::new("Microsoft sign-in")
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .collapsible(false)
            .resizable(false)
            .default_width(460.0)
            .show(ctx, |ui| {
                if let Some((code, url)) = self.auth_code.clone() {
                    ui.label(RichText::new("1. Open this page in your browser:").size(13.0));
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&url).font(theme::semi(14.0)).color(acc));
                        if ui.small_button("Open browser").clicked() {
                            open_url(&url);
                        }
                    });
                    ui.add_space(8.0);
                    ui.label(RichText::new("2. Enter this code:").size(13.0));
                    ui.label(
                        RichText::new(&code)
                            .font(FontId::monospace(30.0))
                            .strong()
                            .color(acc),
                    );
                    if ui.button("Copy code").clicked() {
                        ui.ctx().copy_text(code);
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Waiting for you to finish signing in...").size(13.0).color(dim));
                    });
                } else {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Requesting a Microsoft sign-in code...").size(13.0));
                    });
                }
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Pyre never sees your password. The token stays on this PC.")
                        .size(11.5)
                        .color(dim),
                );
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        if close {
            self.auth_open = false;
        }
    }

    pub fn ui_error_toast(&mut self, ctx: &egui::Context) {
        let Some(msg) = self.error.clone() else {
            return;
        };
        let dim = self.text_dim();
        let mut dismiss = false;
        let mut go_logs = false;
        egui::Window::new("Pyre hit a snag")
            .anchor(Align2::CENTER_TOP, [0.0, 74.0])
            .collapsible(false)
            .resizable(false)
            .default_width(540.0)
            .show(ctx, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(&msg).font(theme::semi(14.0)).color(self.text_col()),
                    )
                    .wrap(),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Dismiss").clicked() {
                        dismiss = true;
                    }
                    if ui.button("Copy message").clicked() {
                        ui.ctx().copy_text(msg.clone());
                    }
                    if ui.button("Open Logs").clicked() {
                        go_logs = true;
                    }
                });
                ui.label(
                    RichText::new("Details are in the Logs tab and logs/pyre.log.")
                        .size(11.5)
                        .color(dim),
                );
            });
        if dismiss {
            self.error = None;
        }
        if go_logs {
            self.error = None;
            self.tab = Tab::Logs;
        }
    }
}
