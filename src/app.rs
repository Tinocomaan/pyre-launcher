use crate::auth;
use crate::bedrock_store;
use crate::cinnabar;
use crate::config::{Config, Paths, Session};
use crate::horizon;
use crate::horizon_store;
use crate::mc;
use crate::modpacks;
use crate::mods::{self, ModHit};
use crate::net;
use crate::perf;
use crate::porter;
use crate::rust_common::{self, Ctx};
use crate::theme;
use crate::updater;

use eframe::egui::{self, Color32, Rounding, Stroke, Vec2};
use std::collections::HashMap;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Profile {
    Java,
    Rust,
    Bedrock,
    RustBedrock,
}

impl Profile {
    pub fn label(self) -> &'static str {
        match self {
            Profile::Java => "Java Edition",
            Profile::Rust => "Rust Edition",
            Profile::Bedrock => "Bedrock Edition",
            Profile::RustBedrock => "Rust Bedrock",
        }
    }

    pub fn sub(self) -> &'static str {
        match self {
            Profile::Java => "Official Java game. Vanilla or Fabric.",
            Profile::Rust => "Horizon: Minecraft Java 26.3 rebuilt in Rust. No Java at runtime.",
            Profile::Bedrock => {
                if cfg!(target_os = "macos") {
                    "Official Bedrock app - Microsoft Store only (Windows). Use Rust Bedrock here."
                } else {
                    "Official Bedrock app from the Microsoft Store."
                }
            }
            Profile::RustBedrock => "Cinnabar: Bedrock rebuilt in Rust. Signs in inside the game.",
        }
    }

    pub fn is_java(self) -> bool {
        matches!(self, Profile::Java)
    }

    pub fn is_rust(self) -> bool {
        matches!(self, Profile::Rust | Profile::RustBedrock)
    }

    pub fn key(self) -> &'static str {
        match self {
            Profile::Java => "java",
            Profile::Rust => "rust",
            Profile::Bedrock => "bedrock",
            Profile::RustBedrock => "rust_bedrock",
        }
    }

    pub fn from_key(k: &str) -> Self {
        match k {
            "java" => Profile::Java,
            "bedrock" => Profile::Bedrock,
            "rust_bedrock" => Profile::RustBedrock,
            _ => Profile::Rust,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Play,
    Mods,
    Packs,
    Shaders,
    Modpacks,
    Bedrock,
    Settings,
    Logs,
}

impl Tab {
    pub const ALL: [Tab; 8] = [
        Tab::Play,
        Tab::Mods,
        Tab::Packs,
        Tab::Shaders,
        Tab::Modpacks,
        Tab::Bedrock,
        Tab::Settings,
        Tab::Logs,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Tab::Play => "Play",
            Tab::Mods => "Mods",
            Tab::Packs => "Resource Packs",
            Tab::Shaders => "Shaders",
            Tab::Modpacks => "Modpacks",
            Tab::Bedrock => "Bedrock Store",
            Tab::Settings => "Settings",
            Tab::Logs => "Logs",
        }
    }

    /// Compact label used in the top navigation bar.
    pub fn nav_title(self) -> &'static str {
        match self {
            Tab::Packs => "Packs",
            Tab::Bedrock => "Bedrock",
            other => other.title(),
        }
    }

    pub fn content_kind(self) -> Option<&'static str> {
        match self {
            Tab::Mods => Some("mod"),
            Tab::Packs => Some("resourcepack"),
            Tab::Shaders => Some("shader"),
            Tab::Modpacks => Some("modpack"),
            Tab::Bedrock => Some("bedrock"),
            _ => None,
        }
    }
}

/// State of the in-app self-updater.
#[derive(Clone, Debug)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate(String),
    Available(updater::UpdateInfo),
    Downloading { version: String, progress: f64 },
    Error(String),
}

impl UpdateState {
    pub fn available(&self) -> Option<&updater::UpdateInfo> {
        match self {
            UpdateState::Available(info) => Some(info),
            _ => None,
        }
    }
}

/// State of one project icon fetched for a search result.
pub enum IconSlot {
    Loading,
    Ready(egui::TextureHandle),
    Failed,
}

/// The version chooser shown when Install is pressed on a search result.
pub struct VersionPicker {
    pub hit: ModHit,
    pub versions: Vec<mods::ModVersion>,
    pub selected: Option<usize>,
    pub recommended: Option<usize>,
    pub loading: bool,
    pub error: Option<String>,
    pub mc_version: String,
    pub loader: Option<String>,
    /// Port mode: the picked Java build is carried into a Horizon content mod
    /// instead of being installed into the Java instance.
    pub port_mode: bool,
}

/// Result of a Java-mod-to-Horizon port attempt, shown on the Mods page.
#[derive(Clone, Debug)]
pub struct PortOutcome {
    pub title: String,
    pub version_name: String,
    pub report: Option<porter::PortReport>,
    pub error: Option<String>,
}

pub enum Ev {
    Log(String),
    Status(String),
    Progress(Option<f32>),
    Error(String),
    JobDone(String),
    Versions(Vec<(String, String)>),
    SearchDone {
        hits: Vec<ModHit>,
        error: Option<String>,
    },
    /// Compatible builds for the version chooser arrived.
    VersionsLoaded {
        source: String,
        project: String,
        result: Result<Vec<mods::ModVersion>, String>,
    },
    /// A search-result icon finished downloading and decoding.
    IconLoaded {
        url: String,
        image: Result<egui::ColorImage, String>,
    },
    AuthCode {
        user_code: String,
        url: String,
    },
    AuthDone(Session),
    AuthFailed(String),
    JavaScan {
        candidates: Vec<PathBuf>,
        best: Option<(PathBuf, u32)>,
    },
    BedrockCheck(bool),
    /// Installed Horizon build versions, newest installed first.
    HorizonScan(Vec<String>),
    /// Tagged Horizon game builds offered on GitHub (or why they could not be listed).
    HorizonReleases(Result<Vec<horizon::Available>, String>),
    /// Installed Cinnabar version description (`None` when not installed).
    CinnabarScan(Option<String>),
    /// A Java mod was examined/ported to Horizon.
    PortDone(Box<PortOutcome>),
    /// Result of checking GitHub releases for a newer Pyre.
    UpdateChecked(Result<Option<updater::UpdateInfo>, String>),
    /// Bytes downloaded for the pending update.
    UpdateProgress {
        version: String,
        done: u64,
        total: Option<u64>,
    },
    /// Downloading or staging the update failed; Pyre keeps running as-is.
    UpdateFailed(String),
    /// The update helper was started; close the window so it can swap the app.
    Relaunch,
    /// A modpack was installed into its own instance.
    PackInstalled(Box<modpacks::PackInfo>),
    /// Installed mod update scan finished for a Java instance.
    ModUpdatesChecked {
        instance: String,
        result: Result<Vec<mods::ModUpdate>, String>,
    },
}

#[derive(Clone)]
pub struct Reporter {
    pub tx: Sender<Ev>,
    pub ctx: egui::Context,
}

impl Reporter {
    pub fn send(&self, ev: Ev) {
        let _ = self.tx.send(ev);
        self.ctx.request_repaint();
    }
    pub fn log(&self, s: impl Into<String>) {
        self.send(Ev::Log(s.into()));
    }
    pub fn status(&self, s: impl Into<String>) {
        self.send(Ev::Status(s.into()));
    }
    pub fn progress(&self, p: f32) {
        self.send(Ev::Progress(Some(p.clamp(0.0, 1.0))));
    }
}

pub struct PyreApp {
    pub cfg: Config,
    pub paths: Paths,
    pub art: theme::Art,
    pub session: Session,
    pub profile: Profile,
    pub tab: Tab,
    pub tx: Sender<Ev>,
    pub rx: Receiver<Ev>,
    pub logs: Vec<String>,
    pub status: String,
    pub progress: Option<f32>,
    pub busy: Option<String>,
    pub error: Option<String>,
    pub versions: Vec<(String, String)>,
    pub versions_loaded: bool,
    pub search_query: String,
    pub searching: bool,
    pub results: Vec<ModHit>,
    pub results_tab: Option<Tab>,
    pub search_error: Option<String>,
    pub icon_cache: HashMap<String, IconSlot>,
    pub version_picker: Option<VersionPicker>,
    pub port_outcome: Option<PortOutcome>,
    pub auth_polling: bool,
    pub auth_open: bool,
    pub auth_code: Option<(String, String)>,
    pub java_candidates: Vec<PathBuf>,
    pub java_best: Option<(PathBuf, u32)>,
    pub bedrock_installed: Option<bool>,
    pub horizon_installed: Vec<String>,
    pub horizon_releases: Vec<horizon::Available>,
    pub horizon_releases_loaded: bool,
    pub cinnabar_version: Option<String>,
    pub last_cfg_json: String,
    /// Selected Bedrock store class slug (`addons`, `texture-packs`, ...).
    pub bedrock_class: String,
    /// Installed modpack instances.
    pub packs: Vec<modpacks::PackInfo>,
    /// Local pack path typed into the Modpacks tab.
    pub pack_path_input: String,
    /// Pack id armed for deletion (second click confirms).
    pub confirm_delete_pack: Option<String>,
    pub update_state: UpdateState,
    /// Latest update info found by GitHub check; kept across a failed download so
    /// the user can retry without re-checking.
    pub pending_update: Option<updater::UpdateInfo>,
    pub relaunching: bool,
    /// Newer compatible builds for the active Java instance's mods.
    pub mod_updates: Vec<mods::ModUpdate>,
    /// Java instance id the current `mod_updates` list belongs to.
    pub mod_updates_instance: String,
    pub mod_checking: bool,
    pub mod_check_error: Option<String>,
    pub discord: crate::discord_rpc::DiscordRpc,
    pub discord_last_config: (bool, String),
    pub discord_last_presence: Option<crate::discord_rpc::Presence>,
}

fn append_log_file(paths: &Paths, line: &str) {
    let _ = std::fs::create_dir_all(paths.logs());
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.logs().join("pyre.log"))
    {
        let _ = writeln!(f, "{line}");
    }
}

impl PyreApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        theme::install_fonts(&ctx);
        let art = theme::load_art(&ctx);
        let paths = Paths::new();
        paths.ensure();
        let cfg = paths.load_config();
        let profile = Profile::from_key(&cfg.last_profile);
        let session = auth::offline_session(&cfg.player_name);
        let (tx, rx) = channel();
        let last_cfg_json = serde_json::to_string_pretty(&cfg).unwrap_or_default();
        let packs = modpacks::list_packs(&paths);
        let auto_update = cfg.auto_update_check;
        let discord_cfg = (cfg.discord_rpc, cfg.effective_discord_client_id());
        let discord = crate::discord_rpc::DiscordRpc::spawn();
        discord.configure(discord_cfg.0, &discord_cfg.1);
        let mut app = Self {
            cfg,
            paths,
            art,
            session,
            profile,
            tab: Tab::Play,
            tx,
            rx,
            logs: Vec::new(),
            status: "Ready.".to_string(),
            progress: None,
            busy: None,
            error: None,
            versions: Vec::new(),
            versions_loaded: false,
            search_query: String::new(),
            searching: false,
            results: Vec::new(),
            results_tab: None,
            search_error: None,
            icon_cache: HashMap::new(),
            version_picker: None,
            port_outcome: None,
            auth_polling: false,
            auth_open: false,
            auth_code: None,
            java_candidates: Vec::new(),
            java_best: None,
            bedrock_installed: None,
            horizon_installed: Vec::new(),
            horizon_releases: Vec::new(),
            horizon_releases_loaded: false,
            cinnabar_version: None,
            last_cfg_json,
            bedrock_class: "addons".to_string(),
            packs,
            pack_path_input: String::new(),
            confirm_delete_pack: None,
            update_state: UpdateState::Idle,
            pending_update: None,
            relaunching: false,
            mod_updates: Vec::new(),
            mod_updates_instance: String::new(),
            mod_checking: false,
            mod_check_error: None,
            discord,
            discord_last_config: discord_cfg,
            discord_last_presence: None,
        };
        app.init_java_instances();
        app.sync_discord_presence();
        app.startup_tasks(&ctx);
        app.spawn_mod_update_check(&ctx);
        if auto_update {
            app.spawn_update_check(&ctx);
        }
        app
    }

    pub fn reporter(&self, ctx: &egui::Context) -> Reporter {
        Reporter {
            tx: self.tx.clone(),
            ctx: ctx.clone(),
        }
    }

    pub fn client_id(&self) -> String {
        let c = self.cfg.ms_client_id.trim();
        if c.is_empty() {
            auth::DEFAULT_CLIENT_ID.to_string()
        } else {
            c.to_string()
        }
    }

    fn startup_tasks(&self, ctx: &egui::Context) {
        // Mojang version manifest
        {
            let rep = self.reporter(ctx);
            let paths = self.paths.clone();
            std::thread::spawn(move || {
                let agent = net::agent();
                match mc::fetch_manifest(&agent, &paths.cache_dir()) {
                    Ok(m) => rep.send(Ev::Versions(
                        m.versions
                            .into_iter()
                            .map(|e| (e.id, e.kind))
                            .collect(),
                    )),
                    Err(e) => rep.log(format!("Version list unavailable: {e}")),
                }
            });
        }
        // Java scan
        {
            let rep = self.reporter(ctx);
            std::thread::spawn(move || {
                let candidates = mc::detect_java_candidates();
                let mut best: Option<(PathBuf, u32)> = None;
                for c in &candidates {
                    if let Some(major) = mc::java_major(c) {
                        if best.as_ref().map_or(true, |(_, m)| major > *m) {
                            best = Some((c.clone(), major));
                        }
                    }
                }
                if let Some((p, m)) = &best {
                    rep.log(format!("Detected Java {m} at {}", p.display()));
                }
                rep.send(Ev::JavaScan { candidates, best });
            });
        }
        // Bedrock presence
        {
            let rep = self.reporter(ctx);
            std::thread::spawn(move || rep.send(Ev::BedrockCheck(mc::bedrock_installed())));
        }
        // Horizon installed builds and the release list offered in the build picker
        {
            let rep = self.reporter(ctx);
            let paths = self.paths.clone();
            std::thread::spawn(move || {
                rep.send(Ev::HorizonScan(horizon_versions(&paths.horizon_root())));
                let agent = net::agent();
                let result = horizon::available_builds(&agent, &paths.cache_dir());
                rep.send(Ev::HorizonReleases(result));
            });
        }
        // Cinnabar install presence
        {
            let rep = self.reporter(ctx);
            std::thread::spawn(move || {
                let version = cinnabar::find_installed().map(|install| {
                    cinnabar::build_info(&install)
                        .map(|b| b.describe())
                        .unwrap_or_else(|_| install.folder.display().to_string())
                });
                rep.send(Ev::CinnabarScan(version));
            });
        }
        // Saved Microsoft session
        if !self.cfg.refresh_token.is_empty() {
            let rep = self.reporter(ctx);
            let token = self.cfg.refresh_token.clone();
            let client_id = self.client_id();
            std::thread::spawn(move || {
                let agent = net::agent();
                match auth::refresh_ms_login(&agent, &client_id, &token) {
                    Ok(s) => rep.send(Ev::AuthDone(s)),
                    Err(e) => rep.log(format!("Saved Microsoft session could not be refreshed: {e}")),
                }
            });
        }
    }

    pub fn handle_event(&mut self, ev: Ev, ctx: &egui::Context) {
        match ev {
            Ev::Log(line) => {
                self.logs.push(line.clone());
                if self.logs.len() > 2000 {
                    let excess = self.logs.len() - 1500;
                    self.logs.drain(0..excess);
                }
                append_log_file(&self.paths, &line);
            }
            Ev::Status(s) => self.status = s,
            Ev::Progress(p) => self.progress = p,
            Ev::Error(e) => {
                self.logs.push(format!("[error] {e}"));
                self.status = e.clone();
                self.error = Some(e);
            }
            Ev::JobDone(_label) => {
                self.busy = None;
                self.progress = None;
                if let Err(e) = crate::instances::sync_java_state(&self.paths) {
                    self.logs.push(format!("[instances] sync failed: {e}"));
                }
                self.refresh_packs();
                self.spawn_mod_update_check(ctx);
            }
            Ev::Versions(list) => {
                self.versions = list;
                self.versions_loaded = true;
                let fallback = if self.versions.iter().any(|(id, _)| *id == self.cfg.selected_version) {
                    None
                } else {
                    self.versions
                        .iter()
                        .find(|(_, k)| k == "release")
                        .or_else(|| self.versions.first())
                        .map(|(id, _)| id.clone())
                };
                if let Some(id) = fallback {
                    self.select_java_version(&id);
                }
                if let Some(_kind) = self.tab.content_kind() {
                    if self.results_tab != Some(self.tab) && !self.searching {
                        self.start_search(ctx);
                    }
                }
            }
            Ev::SearchDone { hits, error } => {
                self.results = hits;
                self.search_error = error;
                self.searching = false;
            }
            Ev::VersionsLoaded {
                source,
                project,
                result,
            } => {
                if let Some(p) = self.version_picker.as_mut() {
                    if p.hit.source == source && p.hit.id == project {
                        p.loading = false;
                        match result {
                            Ok(versions) => {
                                p.recommended = mods::recommended_version(&versions);
                                p.selected = p.recommended;
                                p.versions = versions;
                            }
                            Err(e) => p.error = Some(e),
                        }
                    }
                }
            }
            Ev::IconLoaded { url, image } => match image {
                Ok(img) => {
                    if self.icon_cache.len() >= 512 {
                        self.icon_cache.clear();
                    }
                    let handle = ctx.load_texture(
                        format!("modicon:{url}"),
                        img,
                        egui::TextureOptions::LINEAR,
                    );
                    self.icon_cache.insert(url, IconSlot::Ready(handle));
                }
                Err(_) => {
                    self.icon_cache.insert(url, IconSlot::Failed);
                }
            },
            Ev::AuthCode { user_code, url } => {
                self.auth_code = Some((user_code, url));
                self.auth_open = true;
                self.auth_polling = true;
                self.status = "Waiting for Microsoft sign-in in your browser...".into();
            }
            Ev::AuthDone(s) => {
                let refresh = s.refresh_token.clone();
                let name = s.name.clone();
                self.session = s;
                self.cfg.refresh_token = refresh;
                self.cfg.player_name = name.clone();
                self.auth_polling = false;
                self.auth_open = false;
                self.auth_code = None;
                self.status = format!("Signed in as {name} (Microsoft)");
                self.logs.push(format!("Signed in as {name} with Microsoft."));
            }
            Ev::AuthFailed(e) => {
                let was_open = self.auth_open || self.auth_polling;
                self.auth_polling = false;
                self.auth_open = false;
                self.auth_code = None;
                self.logs.push(format!("[auth] {e}"));
                if was_open {
                    self.error = Some(e);
                }
            }
            Ev::JavaScan { candidates, best } => {
                self.java_candidates = candidates;
                self.java_best = best;
            }
            Ev::BedrockCheck(ok) => self.bedrock_installed = Some(ok),
            Ev::HorizonScan(versions) => self.horizon_installed = versions,
            Ev::HorizonReleases(result) => {
                self.horizon_releases_loaded = true;
                match result {
                    Ok(list) => self.horizon_releases = list,
                    Err(e) => self
                        .logs
                        .push(format!("Horizon release list unavailable: {e}")),
                }
            }
            Ev::CinnabarScan(version) => self.cinnabar_version = version,
            Ev::PortDone(outcome) => {
                let line = match (&outcome.report, &outcome.error) {
                    (Some(r), Some(e)) if r.installed => format!(
                        "Ported {} {} to Horizon ({}) → {} (note: {e})",
                        outcome.title, outcome.version_name, r.verdict.label(), r.install_rel
                    ),
                    (Some(_), Some(e)) => format!(
                        "Porting {} {} failed after analysis: {e}",
                        outcome.title, outcome.version_name
                    ),
                    (Some(r), None) if r.installed => format!(
                        "Ported {} {} to Horizon ({}) → {}",
                        outcome.title, outcome.version_name, r.verdict.label(), r.install_rel
                    ),
                    (Some(r), None) => format!(
                        "{} {} wasn't installed on Horizon ({}) — {}",
                        outcome.title, outcome.version_name, r.verdict.label(), r.summary
                    ),
                    (None, Some(e)) => format!("Porting {} failed: {e}", outcome.title),
                    (None, None) => format!("Porting {} finished.", outcome.title),
                };
                self.logs.push(line);
                self.port_outcome = Some(*outcome);
            }
            Ev::UpdateChecked(result) => match result {
                Ok(Some(info)) => {
                    let line = format!(
                        "Pyre {} is available (you're on {}).",
                        info.version,
                        updater::current_version()
                    );
                    self.logs.push(line.clone());
                    self.status = line;
                    self.pending_update = Some(info.clone());
                    self.update_state = UpdateState::Available(info);
                }
                Ok(None) => {
                    self.status = format!(
                        "Pyre {} is up to date.",
                        updater::current_version()
                    );
                    self.pending_update = None;
                    self.update_state =
                        UpdateState::UpToDate(updater::current_version().to_string());
                }
                Err(e) => {
                    self.logs.push(format!("[update] {e}"));
                    if let Some(info) = self.pending_update.clone() {
                        self.update_state = UpdateState::Available(info);
                    } else {
                        self.update_state = UpdateState::Error(e);
                    }
                }
            },
            Ev::UpdateProgress {
                version,
                done,
                total,
            } => {
                let progress = match total {
                    Some(t) if t > 0 => (done as f64 / t as f64).clamp(0.0, 1.0),
                    _ => 0.0,
                };
                self.update_state = UpdateState::Downloading { version, progress };
            }
            Ev::UpdateFailed(e) => {
                self.logs.push(format!("[update] {e}"));
                self.status = format!("Update failed: {e}");
                self.update_state = UpdateState::Error(e);
            }
            Ev::ModUpdatesChecked { instance, result } => {
                self.mod_checking = false;
                if instance != self.java_instance() {
                    return;
                }
                let had = if self.mod_updates_instance == instance {
                    self.mod_updates.len()
                } else {
                    0
                };
                self.mod_updates_instance = instance;
                match result {
                    Ok(list) => {
                        let count = list.len();
                        self.mod_check_error = None;
                        if count > 0 && count != had {
                            self.logs.push(format!(
                                "{count} mod update{} available.",
                                if count == 1 { "" } else { "s" }
                            ));
                        }
                        self.mod_updates = list;
                    }
                    Err(e) => {
                        self.logs.push(format!("[mods] update check failed: {e}"));
                        self.mod_check_error = Some(e);
                        if had == 0 {
                            self.mod_updates.clear();
                        }
                    }
                }
            }
            Ev::Relaunch => {
                self.relaunching = true;
                self.status = "Restarting Pyre into the new version...".into();
                self.logs
                    .push("Update helper is swapping Pyre and relaunching it.".into());
            }
            Ev::PackInstalled(info) => {
                self.confirm_delete_pack = None;
                if let Err(e) = crate::instances::sync_java_state(&self.paths) {
                    self.logs.push(format!("[instances] sync failed: {e}"));
                }
                self.refresh_packs();
                self.logs.push(format!(
                    "Modpack {} {} is ready as instance packs/{}.",
                    info.name, info.version, info.id
                ));
                self.spawn_mod_update_check(ctx);
            }
        }
    }

    pub fn spawn_job<F>(&mut self, ctx: &egui::Context, label: &str, f: F)
    where
        F: FnOnce(Reporter) -> Result<String, String> + Send + 'static,
    {
        if self.busy.is_some() {
            return;
        }
        let rep = self.reporter(ctx);
        let label_owned = label.to_string();
        self.busy = Some(label_owned.clone());
        self.progress = None;
        self.error = None;
        std::thread::spawn(move || {
            let result = f(rep.clone());
            match result {
                Ok(msg) => {
                    rep.log(msg.clone());
                    rep.status(msg);
                }
                Err(e) => rep.send(Ev::Error(e)),
            }
            rep.send(Ev::JobDone(label_owned));
        });
    }

    /// Pushes the current profile + activity to Discord Rich Presence when it changes.
    pub fn sync_discord_presence(&mut self) {
        let cfg_now = (self.cfg.discord_rpc, self.cfg.effective_discord_client_id());
        if cfg_now != self.discord_last_config {
            self.discord.configure(cfg_now.0, &cfg_now.1);
            self.discord_last_config = cfg_now;
        }
        let presence = if !self.cfg.discord_rpc {
            None
        } else {
            let details = match self.profile {
                Profile::Java => "Minecraft Java Edition",
                Profile::Rust => "Minecraft · Horizon (Rust Edition)",
                Profile::Bedrock => "Minecraft Bedrock Edition",
                Profile::RustBedrock => "Minecraft · Cinnabar (Rust Bedrock)",
            }
            .to_string();
            let state = if let Some(busy) = &self.busy {
                format!("{busy}...")
            } else {
                match self.tab {
                    Tab::Play => {
                        if let Some(pack) =
                            modpacks::load_pack(&self.paths, self.cfg.active_modpack.trim())
                        {
                            format!("Modpack: {} {}", pack.name, pack.version)
                        } else if self.cfg.selected_version.is_empty() {
                            "Ready to launch".to_string()
                        } else {
                            format!("Minecraft {}", self.cfg.selected_version)
                        }
                    }
                    Tab::Mods => "Browsing mods".to_string(),
                    Tab::Packs => "Browsing resource packs".to_string(),
                    Tab::Shaders => "Browsing shaders".to_string(),
                    Tab::Modpacks => "Browsing modpacks".to_string(),
                    Tab::Bedrock => "Browsing Bedrock Store".to_string(),
                    Tab::Settings => "Tuning settings".to_string(),
                    Tab::Logs => "Reading logs".to_string(),
                }
            };
            Some(crate::discord_rpc::Presence { details, state })
        };
        if presence != self.discord_last_presence {
            self.discord.set_presence(presence.clone());
            self.discord_last_presence = presence;
        }
    }

    /// Asks GitHub Releases for a newer Pyre in the background.
    pub fn spawn_update_check(&mut self, ctx: &egui::Context) {
        if matches!(
            self.update_state,
            UpdateState::Checking | UpdateState::Downloading { .. }
        ) {
            return;
        }
        self.update_state = UpdateState::Checking;
        let rep = self.reporter(ctx);
        std::thread::spawn(move || {
            let agent = net::agent();
            let result = updater::check(&agent);
            rep.send(Ev::UpdateChecked(result));
        });
    }

    /// Manual "Check now" from Settings.
    pub fn check_updates(&mut self, ctx: &egui::Context) {
        self.spawn_update_check(ctx);
    }

    /// Downloads the pending update, verifies its SHA-256 and starts the
    /// detached swap helper. `Ev::Relaunch` closes the window when it is ready.
    pub fn begin_update(&mut self, ctx: &egui::Context) {
        let Some(info) = self
            .pending_update
            .clone()
            .or_else(|| self.update_state.available().cloned())
        else {
            return;
        };
        if matches!(self.update_state, UpdateState::Downloading { .. }) || self.relaunching {
            return;
        }
        let rep = self.reporter(ctx);
        let paths = self.paths.clone();
        self.error = None;
        self.status = format!(
            "Downloading Pyre {} ({:.1} MB)...",
            info.version,
            info.size as f64 / (1024.0 * 1024.0)
        );
        self.update_state = UpdateState::Downloading {
            version: info.version.clone(),
            progress: 0.0,
        };
        std::thread::spawn(move || {
            let agent = net::agent();
            let version = info.version.clone();
            let on_bytes = |done: u64, total: Option<u64>| {
                rep.send(Ev::UpdateProgress {
                    version: version.clone(),
                    done,
                    total,
                });
            };
            let log = |s: String| rep.log(s);
            match updater::download_and_apply(&agent, &paths, &info, &on_bytes, &log) {
                Ok(()) => rep.send(Ev::Relaunch),
                Err(e) => rep.send(Ev::UpdateFailed(e)),
            }
        });
    }

    /// Minecraft version used by the active Java launch (modpack's pinned
    /// version when one is active, otherwise the selected version).
    pub fn java_mc_version(&self) -> String {
        let id = self.cfg.active_modpack.trim();
        if modpacks::valid_pack_id(id) {
            if let Some(pack) = modpacks::load_pack(&self.paths, id) {
                if !pack.mc_version.is_empty() {
                    return pack.mc_version;
                }
            }
        }
        self.cfg.selected_version.clone()
    }

    /// Scans the active Java instance's mods for newer compatible builds.
    pub fn spawn_mod_update_check(&mut self, ctx: &egui::Context) {
        if self.mod_checking || self.horizon_view() {
            return;
        }
        let mc_version = self.java_mc_version();
        if mc_version.trim().is_empty() {
            return;
        }
        let instance = self.java_instance();
        let instance_dir = self.paths.instance(&instance);
        let loader = Some("fabric".to_string());
        let cf_key = self.cfg.cf_api_key.clone();
        self.mod_checking = true;
        self.mod_check_error = None;
        let rep = self.reporter(ctx);
        std::thread::spawn(move || {
            let agent = net::agent();
            let log = |s: String| rep.log(s);
            let result = mods::scan_mod_updates(
                &agent,
                &cf_key,
                &instance_dir,
                &mc_version,
                loader.as_deref(),
                &log,
            );
            rep.send(Ev::ModUpdatesChecked { instance, result });
        });
    }

    /// Mod updates that belong to the currently active Java instance.
    pub fn current_mod_updates(&self) -> &[mods::ModUpdate] {
        if self.mod_updates_instance == self.java_instance() {
            &self.mod_updates
        } else {
            &[]
        }
    }

    pub fn mod_update_for(&self, file_name: &str) -> Option<&mods::ModUpdate> {
        self.current_mod_updates()
            .iter()
            .find(|u| u.file_name == file_name)
    }

    /// Updates one installed mod file to the newer build found by the scan.
    pub fn update_single_mod(&mut self, ctx: &egui::Context, file_name: &str) {
        if self.busy.is_some() || self.horizon_view() {
            return;
        }
        let Some(upd) = self.mod_update_for(file_name).cloned() else {
            return;
        };
        let instance_dir = self.paths.instance(&self.java_instance());
        self.mod_updates.retain(|u| u.file_name != file_name);
        let title = upd.title.clone();
        let label = format!("Updating {title}");
        self.status = if upd.current_version.trim().is_empty() {
            format!("Updating {title} to {}...", upd.latest_version_name)
        } else {
            format!(
                "Updating {title} {} -> {}...",
                upd.current_version, upd.latest_version_name
            )
        };
        self.spawn_job(ctx, &label, move |rep| {
            let agent = net::agent();
            let log = |s: String| rep.log(s);
            mods::apply_mod_update(&agent, &instance_dir, &upd, &log)
        });
    }

    /// Updates every mod in the active Java instance that has a newer build.
    pub fn update_all_mods(&mut self, ctx: &egui::Context) {
        if self.busy.is_some() || self.horizon_view() {
            return;
        }
        let updates = self.current_mod_updates().to_vec();
        if updates.is_empty() {
            return;
        }
        let instance_dir = self.paths.instance(&self.java_instance());
        self.mod_updates.clear();
        let total = updates.len();
        let label = format!(
            "Updating {total} mod{}",
            if total == 1 { "" } else { "s" }
        );
        self.status = format!("Updating {total} mods...");
        self.spawn_job(ctx, &label, move |rep| {
            let agent = net::agent();
            let log = |s: String| rep.log(s);
            let mut ok = 0usize;
            let mut failures: Vec<String> = Vec::new();
            for (i, upd) in updates.iter().enumerate() {
                rep.status(format!(
                    "Updating {} ({} of {total})...",
                    upd.title,
                    i + 1
                ));
                match mods::apply_mod_update(&agent, &instance_dir, upd, &log) {
                    Ok(msg) => {
                        ok += 1;
                        rep.log(msg);
                    }
                    Err(e) => {
                        rep.log(format!("[mods] {}", e));
                        failures.push(e);
                    }
                }
                rep.progress((i + 1) as f32 / total as f32);
            }
            if ok == 0 {
                Err(failures
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| "No mods could be updated.".into()))
            } else if failures.is_empty() {
                Ok(format!("Updated {ok} mod{}.", if ok == 1 { "" } else { "s" }))
            } else {
                Ok(format!(
                    "Updated {ok} of {total} mods; {} failed (see Logs).",
                    failures.len()
                ))
            }
        });
    }

    /// Asks GitHub for the Horizon release list again, bypassing the disk cache.
    pub fn refresh_horizon_releases(&mut self, ctx: &egui::Context) {
        let rep = self.reporter(ctx);
        let cache_dir = self.paths.cache_dir();
        std::thread::spawn(move || {
            let agent = net::agent();
            let result = horizon::refresh_builds(&agent, &cache_dir);
            rep.send(Ev::HorizonReleases(result));
        });
    }

    pub fn start_search(&mut self, ctx: &egui::Context) {
        let Some(kind) = self.tab.content_kind() else {
            return;
        };
        if self.searching {
            return;
        }
        let tab = self.tab;
        let query = self.search_query.trim().to_string();
        let mc_version = self.cfg.selected_version.clone();
        let loader: Option<String> = if kind == "mod" {
            Some("fabric".to_string())
        } else {
            None
        };
        let source = self.cfg.search_source.clone();
        let cf_key = self.cfg.cf_api_key.clone();
        let cache_dir = self.paths.cache_dir();
        let horizon_root = self.paths.horizon_root();
        let horizon_pinned = self.cfg.horizon_version.clone();
        let bedrock_class = self.bedrock_class.clone();
        let rep = self.reporter(ctx);
        self.searching = true;
        self.results_tab = Some(tab);
        self.search_error = None;
        self.results.clear();
        std::thread::spawn(move || {
            let agent = net::agent();
            let mut all: Vec<ModHit> = Vec::new();
            let mut errs: Vec<String> = Vec::new();
            if kind == "bedrock" {
                // The Bedrock store is self-contained: one keyless CurseForge mirror,
                // one selected class (Add-ons, Texture Packs, Maps, Skins, Scripts).
                match bedrock_store::search(&agent, &query, &bedrock_class, 24) {
                    Ok(mut r) => all.append(&mut r),
                    Err(e) => errs.push(e),
                }
            } else if source == "horizon" && kind != "modpack" {
                let game = horizon_store::game_version(&horizon_root, &horizon_pinned);
                match horizon_store::load_index(&agent, &cache_dir, false) {
                    Ok(index) => {
                        all = horizon_store::search(&index, &query, kind, &game, 24);
                    }
                    Err(e) => errs.push(e),
                }
            } else {
                if source != "curseforge" || kind == "modpack" {
                    let (search_mc, search_loader, search_kind) = if kind == "modpack" {
                        // Modpacks pin their own game version and loader.
                        ("", None, "modpack")
                    } else {
                        (mc_version.as_str(), loader.as_deref(), kind)
                    };
                    match mods::search_modrinth(
                        &agent,
                        &query,
                        search_kind,
                        search_mc,
                        search_loader,
                        24,
                    ) {
                        Ok(mut r) => all.append(&mut r),
                        Err(e) => errs.push(e),
                    }
                }
                if source != "modrinth" || kind == "modpack" {
                    if kind == "modpack" {
                        match modpacks::search_curseforge(&agent, &query, 24) {
                            Ok(mut r) => all.append(&mut r),
                            Err(e) => errs.push(e),
                        }
                    } else {
                        let class_id = match kind {
                            "resourcepack" => 12,
                            "shader" => 6552,
                            _ => 6,
                        };
                        match mods::search_curseforge(
                            &agent,
                            &cf_key,
                            &query,
                            class_id,
                            kind,
                            &mc_version,
                            loader.as_deref(),
                            24,
                        ) {
                            Ok(mut r) => all.append(&mut r),
                            Err(e) => errs.push(e),
                        }
                    }
                }
            }
            all.sort_by(|a, b| b.downloads.cmp(&a.downloads));
            let error = if errs.is_empty() {
                None
            } else {
                Some(errs.join("  |  "))
            };
            rep.send(Ev::SearchDone { hits: all, error });
        });
    }

    /// Opens the version chooser for a search result and fetches the builds that
    /// fit the selected Minecraft version (and the Fabric loader for mods).
    pub fn open_version_picker(&mut self, ctx: &egui::Context, hit: ModHit) {
        self.open_chooser(ctx, hit, false);
    }

    /// Opens the version chooser in port mode: the picked Java build is
    /// downloaded, carried into a Horizon content mod, and installed into
    /// Horizon's game folder when its verdict is not "Doesn't run".
    pub fn open_port_picker(&mut self, ctx: &egui::Context, hit: ModHit) {
        self.open_chooser(ctx, hit, true);
    }

    fn open_chooser(&mut self, ctx: &egui::Context, hit: ModHit, port_mode: bool) {
        if self.busy.is_some() {
            return;
        }
        let kind = hit.project_type.clone();
        let source = hit.source.clone();
        let id = hit.id.clone();
        let is_horizon = source == "Horizon";
        // Horizon picks and ports target Horizon's game version: the port carries the
        // Java build into a content mod that Horizon itself has to run, so the source
        // build should match Horizon's Minecraft version (any Java loader is fine).
        let horizon_game = (is_horizon || port_mode).then(|| {
            horizon_store::game_version(&self.paths.horizon_root(), &self.cfg.horizon_version)
        });
        let mc_version = match &horizon_game {
            Some(v) => v.clone(),
            None => self.cfg.selected_version.clone(),
        };
        let loader: Option<String> =
            if kind == "mod" && !is_horizon && !port_mode {
                Some("fabric".to_string())
            } else {
                None
            };
        let cf_key = self.cfg.cf_api_key.clone();
        let cache_dir = self.paths.cache_dir();
        // Modpacks and Bedrock packages list every build regardless of the selected
        // Java version: a modpack pins its own game version/loader.
        let versions_mc = if is_horizon {
            mc_version.clone()
        } else if kind == "modpack" || kind == "bedrock" || source == "Bedrock" {
            String::new()
        } else {
            mc_version.clone()
        };
        self.version_picker = Some(VersionPicker {
            hit,
            versions: Vec::new(),
            selected: None,
            recommended: None,
            loading: true,
            error: None,
            mc_version: mc_version.clone(),
            loader: loader.clone(),
            port_mode,
        });
        let rep = self.reporter(ctx);
        std::thread::spawn(move || {
            let agent = net::agent();
            let result = if is_horizon {
                horizon_store::versions(&agent, &cache_dir, &id, &versions_mc)
            } else if source == "Bedrock" {
                bedrock_store::versions(&agent, &id)
            } else if source == "Modrinth" {
                mods::modrinth_versions(&agent, &id, &versions_mc, loader.as_deref())
            } else if kind == "modpack" {
                modpacks::curseforge_versions(&agent, &id)
            } else {
                mods::curseforge_versions(
                    &agent,
                    &cf_key,
                    &id,
                    &kind,
                    &versions_mc,
                    loader.as_deref(),
                )
            };
            rep.send(Ev::VersionsLoaded {
                source,
                project: id,
                result,
            });
        });
    }

    /// Installs the build picked in the version chooser and closes the modal.
    pub fn confirm_version_pick(&mut self, ctx: &egui::Context) {
        let Some(picker) = self.version_picker.take() else {
            return;
        };
        let (Some(idx), true) = (picker.selected, self.busy.is_none()) else {
            self.version_picker = Some(picker);
            return;
        };
        let Some(ver) = picker.versions.get(idx).cloned() else {
            self.version_picker = Some(picker);
            return;
        };
        let kind = picker.hit.project_type.clone();
        let source = picker.hit.source.clone();
        let project = picker.hit.id.clone();
        let title = picker.hit.title.clone();
        let version_name = ver.name.clone();
        let version_id = ver.id.clone();
        let cf_key = self.cfg.cf_api_key.clone();
        let mc_version = picker.mc_version.clone();

        // Horizon registry installs go straight into the Horizon game folder.
        if source == "Horizon" {
            let cache_dir = self.paths.cache_dir();
            let home = self.paths.horizon_home();
            let game = mc_version.clone();
            let label = format!("Installing {title}");
            self.status = format!("Installing {title} {version_name} from the Horizon registry...");
            self.spawn_job(ctx, &label, move |rep| {
                let agent = net::agent();
                let log = |s: String| rep.log(s);
                horizon_store::install(
                    &agent, &cache_dir, &home, &project, &version_id, &game, &log,
                )
            });
            return;
        }

        // Bedrock store packages download into the add-on library; opening the
        // saved file hands it to Minecraft's own importer.
        if source == "Bedrock" || kind == "bedrock" {
            let dest = self.paths.bedrock_library();
            let label = format!("Installing {title}");
            self.status = format!("Downloading {title} {version_name} from the Bedrock store...");
            self.spawn_job(ctx, &label, move |rep| {
                let agent = net::agent();
                let log = |s: String| rep.log(s);
                let name =
                    bedrock_store::install_file(&agent, &project, &version_id, &dest, &log)?;
                Ok(format!(
                    "Saved Bedrock package {name} to {} — press Open to import it into Minecraft.",
                    dest.display()
                ))
            });
            return;
        }

        // Modpacks become their own Fabric instances under instances/packs/<id>/.
        if kind == "modpack" {
            let paths = self.paths.clone();
            let label = format!("Installing {title}");
            self.status = format!("Installing modpack {title} {version_name}...");
            self.spawn_job(ctx, &label, move |rep| {
                let agent = net::agent();
                let log = |s: String| rep.log(s);
                let progress = |p: f32| rep.progress(p);
                let info = modpacks::install_from_source(
                    &agent,
                    &paths,
                    &source,
                    &project,
                    &version_id,
                    &log,
                    &progress,
                )?;
                rep.send(Ev::PackInstalled(Box::new(info.clone())));
                Ok(format!(
                    "Installed modpack {} {} as instance packs/{}",
                    info.name, info.version, info.id
                ))
            });
            return;
        }

        // Port mode: download the Java build, carry it into a Horizon content
        // mod, and install only when Horizon can run it.
        if picker.port_mode {
            let cache_dir = self.paths.cache_dir();
            let home = self.paths.horizon_home();
            let label = format!("Porting {title} to Horizon");
            self.status = format!("Downloading {title} {version_name} to port to Horizon...");
            self.spawn_job(ctx, &label, move |rep| {
                let agent = net::agent();
                let log = |s: String| rep.log(s);
                let slug = format!(
                    "{}-{}",
                    porter::slug_safe(&project),
                    porter::slug_safe(&version_id)
                );
                let dl_dir = cache_dir.join("port").join(&slug);
                let work_dir = cache_dir.join("port-work").join(&slug);
                let downloaded = if source == "Modrinth" {
                    mods::fetch_modrinth_jar(&agent, &version_id, &dl_dir)
                } else {
                    mods::fetch_curseforge_jar(&agent, &cf_key, &project, &version_id, &dl_dir)
                };
                let (jar_path, file_name) = match downloaded {
                    Ok(v) => v,
                    Err(e) => {
                        rep.send(Ev::PortDone(Box::new(PortOutcome {
                            title: title.clone(),
                            version_name: version_name.clone(),
                            report: None,
                            error: Some(e.clone()),
                        })));
                        return Err(e);
                    }
                };
                log(format!("Downloaded {file_name}. Reading its assets and data for Horizon..."));
                let origin = (source == "Modrinth"
                    && !project.is_empty()
                    && project
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
                .then(|| format!("https://modrinth.com/mod/{project}"));
                let mut report = match porter::port_jar_with_origin(
                    &jar_path,
                    &work_dir,
                    &file_name,
                    origin.as_deref(),
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        rep.send(Ev::PortDone(Box::new(PortOutcome {
                            title: title.clone(),
                            version_name: version_name.clone(),
                            report: None,
                            error: Some(e.clone()),
                        })));
                        return Err(e);
                    }
                };
                log(format!("Built {} for Horizon.", report.archive.display()));
                let msg;
                if report.verdict != porter::Verdict::No {
                    match horizon_store::install_hmod(&home, &report.archive, &report.mod_id) {
                        Ok(dest) => {
                            report.installed = true;
                            report.install_rel = dest
                                .strip_prefix(&home)
                                .map(|p| p.display().to_string().replace('\\', "/"))
                                .unwrap_or_else(|_| dest.display().to_string());
                            msg = format!(
                                "Ported {title} {version_name} to Horizon ({}) → {}",
                                report.verdict.label(),
                                report.install_rel
                            );
                        }
                        Err(e) => {
                            rep.send(Ev::PortDone(Box::new(PortOutcome {
                                title: title.clone(),
                                version_name: version_name.clone(),
                                report: Some(report),
                                error: Some(e.clone()),
                            })));
                            return Err(e);
                        }
                    }
                } else {
                    if let Ok(index) = horizon_store::load_index(&agent, &cache_dir, false) {
                        report.registry_alt =
                            horizon_store::find_alternative(&index, &[project.clone(), title.clone()]);
                    }
                    let mut line = format!(
                        "{} {version_name} doesn't run on Horizon as-is: {}",
                        title, report.summary
                    );
                    if let Some(alt) = &report.registry_alt {
                        if alt.kind == "native-mod" {
                            line.push_str(&format!(
                                " Horizon's registry lists a native mod: {} {}.",
                                alt.id, alt.version
                            ));
                        }
                    }
                    msg = line;
                }
                rep.send(Ev::PortDone(Box::new(PortOutcome {
                    title: title.clone(),
                    version_name: version_name.clone(),
                    report: Some(report),
                    error: None,
                })));
                Ok(msg)
            });
            return;
        }

        let loader: Option<String> = if kind == "mod" {
            Some("fabric".to_string())
        } else {
            None
        };
        let instance = self.java_instance();
        let instance_dir = self.paths.instance(&instance);
        let label = format!("Installing {title}");
        self.status = format!("Installing {title} {version_name}...");
        self.spawn_job(ctx, &label, move |rep| {
            let agent = net::agent();
            let log = |s: String| rep.log(s);
            let inner = mods::Ctx {
                agent: &agent,
                instance_dir: &instance_dir,
                mc_version: &mc_version,
                loader: loader.as_deref(),
                kind: &kind,
                log: &log,
            };
            if source == "Modrinth" {
                let n = mods::install_modrinth_version(&inner, &version_id)?;
                Ok(format!(
                    "Installed {title} {version_name} ({n} file{})",
                    if n == 1 { "" } else { "s" }
                ))
            } else {
                let file =
                    mods::install_curseforge_file(&inner, &cf_key, &project, &version_id)?;
                Ok(format!("Installed {title} {version_name} ({file})"))
            }
        });
    }

    /// Returns the cached texture for a project icon, starting a background
    /// download the first time the URL is seen. `None` while loading or when the
    /// project has no icon.
    pub fn ensure_icon(&mut self, ctx: &egui::Context, url: &str) -> Option<egui::TextureHandle> {
        if url.is_empty() {
            return None;
        }
        if let Some(slot) = self.icon_cache.get(url) {
            return match slot {
                IconSlot::Ready(tex) => Some(tex.clone()),
                _ => None,
            };
        }
        self.icon_cache.insert(url.to_string(), IconSlot::Loading);
        let owned = url.to_string();
        let rep = self.reporter(ctx);
        std::thread::spawn(move || {
            let agent = net::agent();
            let image = mods::fetch_icon(&agent, &owned);
            rep.send(Ev::IconLoaded { url: owned, image });
        });
        None
    }

    pub fn install_fps_pack_action(&mut self, ctx: &egui::Context) {
        let mc_version = self.cfg.selected_version.clone();
        if mc_version.is_empty() {
            self.error = Some("Version list is still loading. Try again in a second.".into());
            return;
        }
        let instance = self.java_instance();
        let instance_dir = self.paths.instance(&instance);
        let where_dir = format!("{instance}/mods");
        let label = "Installing FPS pack".to_string();
        self.status = "Installing FPS performance pack from Modrinth...".into();
        self.spawn_job(ctx, &label, move |rep| {
            let agent = net::agent();
            let log = |s: String| rep.log(s);
            let inner = mods::Ctx {
                agent: &agent,
                instance_dir: &instance_dir,
                mc_version: &mc_version,
                loader: Some("fabric"),
                kind: "mod",
                log: &log,
            };
            let _ = std::fs::create_dir_all(instance_dir.join("mods"));
            let n = mods::install_fps_pack(&inner, perf::FPS_PACK);
            if n == 0 {
                Err("No FPS pack files could be installed for this version.".into())
            } else {
                Ok(format!("FPS pack ready: {n} files in {where_dir}"))
            }
        });
    }

    /// Moves legacy data into a version instance, creates the active version's
    /// instance and syncs shared settings/resource packs on startup.
    pub fn init_java_instances(&mut self) {
        let version = self.cfg.selected_version.trim().to_string();
        if version.is_empty() {
            return;
        }
        match crate::instances::ensure_version_instance(&self.paths, &version) {
            Ok(out) => {
                if out.migrated {
                    self.logs.push(format!(
                        "Moved existing Java content into instance {}.",
                        crate::instances::version_instance_name(&version)
                    ));
                } else if out.created {
                    self.logs.push(format!(
                        "Created Minecraft {version} instance {} with synced settings and resource packs.",
                        crate::instances::version_instance_name(&version)
                    ));
                }
            }
            Err(e) => self.logs.push(format!("[instances] {e}")),
        }
        if let Err(e) = crate::instances::sync_java_state(&self.paths) {
            self.logs.push(format!("[instances] sync failed: {e}"));
        }
        if self.cfg.apply_options {
            let dir = self.paths.version_instance(&version);
            match perf::apply_options_txt(&dir, &self.cfg) {
                Ok(()) => {
                    if let Err(e) = crate::instances::publish_options(&self.paths, &dir) {
                        self.logs.push(format!("[instances] publish options failed: {e}"));
                    }
                }
                Err(e) => self.logs.push(format!("[instances] options sync failed: {e}")),
            }
        }
    }

    /// Switches the Java version, preserving the old version's files in its own
    /// instance and creating/seeding the new version's instance.
    pub fn select_java_version(&mut self, version: &str) {
        let version = version.trim();
        if version.is_empty() || version == self.cfg.selected_version.trim() {
            return;
        }
        let old = self.cfg.selected_version.trim().to_string();
        if !old.is_empty() {
            if let Err(e) = crate::instances::ensure_version_instance(&self.paths, &old) {
                self.logs.push(format!("[instances] {e}"));
            }
        }
        if let Err(e) = crate::instances::sync_java_state(&self.paths) {
            self.logs.push(format!("[instances] sync failed: {e}"));
        }
        self.cfg.selected_version = version.to_string();
        match crate::instances::ensure_version_instance(&self.paths, version) {
            Ok(out) => {
                self.error = None;
                let old_label = if old.is_empty() {
                    "Previous version".to_string()
                } else {
                    format!("Minecraft {old}")
                };
                let old_path = if old.is_empty() {
                    "instances".to_string()
                } else {
                    format!("instances/{}", crate::instances::version_instance_name(&old))
                };
                if out.created {
                    self.logs.push(format!(
                        "{old_label} files stay in {old_path}; created Minecraft {version} instance {} with synced settings and resource packs.",
                        crate::instances::version_instance_name(version)
                    ));
                    self.status = format!(
                        "Created Minecraft {version} instance with synced settings and resource packs; previous version files stay saved."
                    );
                } else if out.migrated {
                    self.logs.push(format!(
                        "Moved existing Java content into instance {}.",
                        crate::instances::version_instance_name(version)
                    ));
                    self.status = format!(
                        "Minecraft {version} uses your existing files in instance {}.",
                        crate::instances::version_instance_name(version)
                    );
                } else {
                    self.status = format!(
                        "Minecraft {version} uses instance {}; settings and resource packs stay synced.",
                        crate::instances::version_instance_name(version)
                    );
                }
                if self.cfg.apply_options {
                    match perf::apply_options_txt(&out.dir, &self.cfg) {
                        Ok(()) => {
                            if let Err(e) = crate::instances::publish_options(&self.paths, &out.dir) {
                                self.logs.push(format!("[instances] publish options failed: {e}"));
                            }
                        }
                        Err(e) => self.logs.push(format!("[instances] options sync failed: {e}")),
                    }
                } else if let Err(e) = crate::instances::sync_java_state(&self.paths) {
                    self.logs.push(format!("[instances] sync failed: {e}"));
                }
            }
            Err(e) => {
                self.error = Some(format!(
                    "Could not prepare instance for Minecraft {version}: {e}"
                ));
                self.logs.push(format!("[instances] {e}"));
            }
        }
        self.persist_if_changed();
    }

    pub fn on_launch(&mut self, ctx: &egui::Context) {
        if self.busy.is_some() {
            return;
        }
        if self.session.user_type == "legacy" {
            self.session = auth::offline_session(&self.cfg.player_name);
        }
        let profile = self.profile;
        if profile.is_rust() {
            let cfg = self.cfg.clone();
            let session = self.session.clone();
            let paths = self.paths.clone();
            let label = format!("Launching {}", profile.label());
            self.error = None;
            self.progress = Some(0.0);
            self.spawn_job(ctx, &label, move |rep| {
                let status = |s: String| rep.status(s);
                let progress = |p: f32| rep.progress(p);
                let log = |s: String| rep.log(s);
                let fb = Ctx::new(&status, &progress, &log);
                let agent = rust_common::big_agent();
                if profile == Profile::Rust {
                    launch_horizon(&agent, &paths, &cfg, &session, &rep, &fb)
                } else {
                    launch_cinnabar(&agent, &paths, &cfg, &rep, &fb)
                }
            });
            return;
        }
        if !profile.is_java() {
            let rep = self.reporter(ctx);
            self.busy = Some("Launching Bedrock".to_string());
            self.progress = None;
            self.error = None;
            self.status = "Opening Minecraft Bedrock...".into();
            std::thread::spawn(move || {
                match mc::launch_bedrock() {
                    Ok(()) => rep.status("Bedrock launch requested."),
                    Err(e) => rep.send(Ev::Error(e)),
                }
                rep.send(Ev::JobDone("launch_bedrock".into()));
            });
            return;
        }
        // A selected modpack pins its own Minecraft version and Fabric loader and
        // runs in its own instance; otherwise launch the selected version's instance.
        let pack = modpacks::load_pack(&self.paths, self.cfg.active_modpack.trim());
        if pack.is_none() {
            let version = self.cfg.selected_version.trim().to_string();
            if !version.is_empty() {
                if let Err(e) = crate::instances::ensure_version_instance(&self.paths, &version) {
                    self.error = Some(format!(
                        "Could not prepare instance for Minecraft {version}: {e}"
                    ));
                    return;
                }
            }
            if let Err(e) = crate::instances::sync_java_state(&self.paths) {
                self.logs.push(format!("[instances] sync failed: {e}"));
            }
        }
        let launch_mc = match &pack {
            Some(p) => p.mc_version.clone(),
            None => self.cfg.selected_version.clone(),
        };
        if launch_mc.is_empty() {
            self.error = Some("Version list is still loading. Give it a second and try again.".into());
            return;
        }
        let cfg = self.cfg.clone();
        let session = self.session.clone();
        let paths = self.paths.clone();
        self.progress = Some(0.0);
        self.spawn_job(ctx, "Launching Minecraft", move |rep| {
            let agent = net::agent();
            let log = |s: String| rep.log(s);
            let allow_fps_pack;
            let (instance, mc_version, ver_id) = if let Some(pack) = &pack {
                rep.status(format!("Preparing modpack {}...", pack.name));
                let mc_version = pack.mc_version.clone();
                let ver_id = mc::ensure_fabric_exact(
                    &agent,
                    &paths,
                    &mc_version,
                    &pack.loader,
                    &log,
                )?;
                allow_fps_pack = false;
                (format!("packs/{}", pack.id), mc_version, ver_id)
            } else {
                rep.status("Resolving version...");
                let mc_version = cfg.selected_version.clone();
                crate::instances::ensure_version_instance(&paths, &mc_version)?;
                let need_fabric = cfg.loader == crate::config::Loader::Fabric;
                let mut ver_id = mc_version.clone();
                if need_fabric {
                    rep.status("Preparing Fabric loader...");
                    ver_id = mc::ensure_fabric(&agent, &paths, &mc_version, &log)?;
                }
                allow_fps_pack = need_fabric;
                (
                    crate::instances::version_instance_name(&mc_version),
                    mc_version,
                    ver_id,
                )
            };
            let instance_dir = paths.instance(&instance);
            if allow_fps_pack && cfg.auto_perf_pack {
                let mods_dir = instance_dir.join("mods");
                let have = mods::list_installed(&mods_dir, &[".jar"]);
                if have.is_empty() {
                    rep.status("First Fabric run: installing the FPS pack...");
                    let _ = std::fs::create_dir_all(&mods_dir);
                    let mod_ctx = mods::Ctx {
                        agent: &agent,
                        instance_dir: &instance_dir,
                        mc_version: &mc_version,
                        loader: Some("fabric"),
                        kind: "mod",
                        log: &log,
                    };
                    let _ = mods::install_fps_pack(&mod_ctx, perf::FPS_PACK);
                }
            }
            if cfg.apply_options {
                perf::apply_options_txt(&instance_dir, &cfg)?;
                if let Err(e) = crate::instances::publish_options(&paths, &instance_dir) {
                    rep.log(format!("[instances] publish options failed: {e}"));
                }
            } else if let Err(e) = crate::instances::sync_java_state(&paths) {
                rep.log(format!("[instances] sync failed: {e}"));
            }
            rep.status("Preparing game files...");
            let (child, name) = mc::launch_java(
                &agent,
                &paths,
                &cfg,
                &session,
                &ver_id,
                &instance,
                &|p| rep.progress(p),
                &|s| rep.log(s),
            )?;
            let pid = child.id();
            let rep2 = rep.clone();
            std::thread::spawn(move || {
                let mut child = child;
                let stdout = child.stdout.take();
                let stderr = child.stderr.take();
                let t_out = {
                    let rep = rep2.clone();
                    std::thread::spawn(move || {
                        use std::io::BufRead;
                        if let Some(out) = stdout {
                            for line in std::io::BufReader::new(out).lines().map_while(|l| l.ok()) {
                                rep.log(line);
                            }
                        }
                    })
                };
                let t_err = {
                    let rep = rep2.clone();
                    std::thread::spawn(move || {
                        use std::io::BufRead;
                        if let Some(err) = stderr {
                            for line in std::io::BufReader::new(err).lines().map_while(|l| l.ok()) {
                                rep.log(line);
                            }
                        }
                    })
                };
                let status = child.wait();
                let _ = t_out.join();
                let _ = t_err.join();
                match status {
                    Ok(s) => rep2.log(format!("Minecraft exited ({s}).")),
                    Err(e) => rep2.log(format!("Minecraft process wait failed: {e}")),
                }
            });
            Ok(format!("Launched {name} (PID {pid})"))
        });
    }

    pub fn begin_ms_login(&mut self, ctx: &egui::Context) {
        if self.auth_polling {
            return;
        }
        let client_id = self.client_id();
        let rep = self.reporter(ctx);
        self.auth_polling = true;
        self.auth_open = true;
        self.auth_code = None;
        self.error = None;
        self.status = "Requesting a Microsoft sign-in code...".into();
        std::thread::spawn(move || {
            let agent = net::agent();
            match auth::start_device_code(&agent, &client_id) {
                Ok(dc) => {
                    rep.send(Ev::AuthCode {
                        user_code: dc.user_code.clone(),
                        url: dc.verification_uri.clone(),
                    });
                    match auth::wait_for_login(&agent, &client_id, &dc) {
                        Ok(session) => rep.send(Ev::AuthDone(session)),
                        Err(e) => rep.send(Ev::AuthFailed(e)),
                    }
                }
                Err(e) => rep.send(Ev::AuthFailed(e)),
            }
        });
    }

    pub fn sign_out(&mut self) {
        self.cfg.refresh_token.clear();
        self.session = auth::offline_session(&self.cfg.player_name);
        self.status = format!("Signed out. Using offline name {}.", self.session.name);
    }

    /// Whether the Mods page is looking at Horizon's registry and game folder.
    pub fn horizon_view(&self) -> bool {
        self.cfg.search_source == "horizon"
    }

    /// Instance folder used for Java content and launches: the active modpack's
    /// own instance when it still exists, else the selected Minecraft version's
    /// own instance (`instances/versions/<version>/`).
    pub fn java_instance(&self) -> String {
        let id = self.cfg.active_modpack.trim();
        if modpacks::valid_pack_id(id) && modpacks::load_pack(&self.paths, id).is_some() {
            format!("packs/{id}")
        } else {
            let version = self.cfg.selected_version.trim();
            if version.is_empty() {
                "java".to_string()
            } else {
                crate::instances::version_instance_name(version)
            }
        }
    }

    pub fn content_dir(&self, kind: &str) -> PathBuf {
        if self.horizon_view() {
            return self
                .paths
                .horizon_home()
                .join(horizon_store::folder_for_kind(kind));
        }
        let instance = self.java_instance();
        self.paths
            .instance(&instance)
            .join(mods::content_folder(kind))
    }

    pub fn installed(&self, kind: &str) -> Vec<String> {
        if kind == "bedrock" {
            return bedrock_store::list_library(&self.paths.bedrock_library());
        }
        if self.horizon_view() {
            return horizon_store::list_installed(&self.paths.horizon_home(), kind);
        }
        let exts: &[&str] = if kind == "mod" { &[".jar"] } else { &[".zip"] };
        mods::list_installed(&self.content_dir(kind), exts)
    }

    pub fn remove_installed(&mut self, kind: &str, file: &str) {
        if kind == "bedrock" {
            let name = std::path::Path::new(file)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("");
            if name.is_empty() {
                self.error = Some("That Bedrock file name is not valid.".into());
                return;
            }
            let path = self.paths.bedrock_library().join(name);
            match std::fs::remove_file(&path) {
                Ok(()) => {
                    self.status = format!("Removed {name}");
                    self.logs.push(format!("Removed {}", path.display()));
                }
                Err(e) => self.error = Some(format!("Could not remove {file}: {e}")),
            }
            return;
        }
        if self.horizon_view() {
            let home = self.paths.horizon_home();
            match horizon_store::remove_installed(&home, kind, file) {
                Ok(name) => {
                    self.status = format!("Removed {name}");
                    self.logs.push(format!(
                        "Removed {} from Horizon {}",
                        name,
                        home.join(horizon_store::folder_for_kind(kind)).display()
                    ));
                }
                Err(e) => self.error = Some(format!("Could not remove {file}: {e}")),
            }
            return;
        }
        if !self.horizon_view() && kind == "resourcepack" {
            match crate::instances::remove_resourcepack(&self.paths, file) {
                Ok(n) => {
                    let current = self.paths.instance(&self.java_instance());
                    let _ = mods::forget_installed(&current, kind, file);
                    for dir in crate::instances::managed_instance_dirs(&self.paths) {
                        let _ = mods::forget_installed(&dir, kind, file);
                    }
                    self.status = if n > 0 {
                        format!("Removed {file}")
                    } else {
                        format!("{file} was already gone")
                    };
                    self.logs.push(format!(
                        "Removed resource pack {file} from shared library and {n} instance copy/copies."
                    ));
                }
                Err(e) => self.error = Some(format!("Could not remove {file}: {e}")),
            }
            return;
        }
        let instance_dir = self.paths.instance(&self.java_instance());
        let path = self.content_dir(kind).join(file);
        match std::fs::remove_file(&path) {
            Ok(()) => {
                if let Err(e) = mods::forget_installed(&instance_dir, kind, file) {
                    self.logs.push(format!(
                        "[mods] metadata cleanup failed for {file}: {e}"
                    ));
                }
                if kind == "mod" {
                    self.mod_updates.retain(|u| u.file_name != file);
                }
                self.status = format!("Removed {file}");
                self.logs.push(format!("Removed {}", path.display()));
            }
            Err(e) => self.error = Some(format!("Could not remove {file}: {e}")),
        }
    }

    pub fn open_folder(&self, dir: &std::path::Path) {
        let _ = std::fs::create_dir_all(dir);
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("explorer.exe").arg(dir).spawn();
        }
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("open").arg(dir).spawn();
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
        }
    }

    /// Opens a file with the OS default handler.
    pub fn open_file(&self, path: &std::path::Path) {
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("explorer.exe").arg(path).spawn();
        }
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("open").arg(path).spawn();
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let _ = std::process::Command::new("xdg-open").arg(path).spawn();
        }
    }

    /// Hands a saved Bedrock package (`.mcaddon`, `.mcpack`, `.mcworld`, ...) to
    /// the OS default handler so Minecraft imports it.
    pub fn open_bedrock_package(&mut self, name: &str) {
        let path = self.paths.bedrock_library().join(name);
        if !path.is_file() {
            self.error = Some(format!("{name} is no longer in the Bedrock library."));
            return;
        }
        self.open_file(&path);
        self.status = format!("Opened {name} for Minecraft to import.");
        self.logs.push(format!("Opened {}", path.display()));
    }

    // ----- Modpacks ---------------------------------------------------------

    /// Reloads installed modpacks from disk.
    pub fn refresh_packs(&mut self) {
        self.packs = modpacks::list_packs(&self.paths);
    }

    /// Makes a modpack the active Java launch instance (or deactivates it when
    /// it is already active).
    pub fn activate_pack(&mut self, id: &str) {
        if self.cfg.active_modpack.trim() == id {
            self.cfg.active_modpack.clear();
            let version = self.cfg.selected_version.trim();
            self.status = if version.is_empty() {
                "Modpack deactivated — Java launches use the selected version's instance.".into()
            } else {
                format!(
                    "Modpack deactivated — Java launches use Minecraft {version} instance {}.",
                    crate::instances::version_instance_name(version)
                )
            };
            self.logs.push("Modpack deactivated.".into());
            let _ = crate::instances::sync_java_state(&self.paths);
            return;
        }
        match modpacks::load_pack(&self.paths, id) {
            Some(info) => {
                self.cfg.active_modpack = info.id.clone();
                self.status = format!(
                    "Active modpack: {} {} (Minecraft {}, Fabric {})",
                    info.name, info.version, info.mc_version, info.loader
                );
                self.logs.push(format!(
                    "Activated modpack {} as instance packs/{}.",
                    info.name, info.id
                ));
                if let Err(e) = crate::instances::sync_java_state(&self.paths) {
                    self.logs.push(format!("[instances] sync failed: {e}"));
                }
            }
            None => self.error = Some("That modpack is no longer installed.".into()),
        }
    }

    /// First click arms deletion; the second removes the pack instance.
    pub fn delete_pack_action(&mut self, id: &str) {
        if self.confirm_delete_pack.as_deref() != Some(id) {
            self.confirm_delete_pack = Some(id.to_string());
            return;
        }
        self.confirm_delete_pack = None;
        match modpacks::delete_pack(&self.paths, id) {
            Ok(id) => {
                if self.cfg.active_modpack.trim() == id {
                    self.cfg.active_modpack.clear();
                }
                self.refresh_packs();
                self.status = format!("Deleted modpack {id}");
                self.logs.push(format!("Deleted modpack instance packs/{id}."));
            }
            Err(e) => self.error = Some(format!("Could not delete modpack {id}: {e}")),
        }
    }

    fn import_pack_file(&mut self, ctx: &egui::Context, path: &std::path::Path) {
        if self.busy.is_some() {
            self.error = Some("Finish the current job before importing a modpack.".into());
            return;
        }
        let path = path.to_path_buf();
        let paths = self.paths.clone();
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("modpack")
            .to_string();
        let label = format!("Importing {name}");
        self.status = format!("Importing {name}...");
        self.spawn_job(ctx, &label, move |rep| {
            let agent = net::agent();
            let log = |s: String| rep.log(s);
            let progress = |p: f32| rep.progress(p);
            let info = modpacks::import_file(&agent, &paths, &path, &log, &progress)?;
            rep.send(Ev::PackInstalled(Box::new(info.clone())));
            Ok(format!(
                "Imported modpack {} {} as instance packs/{}",
                info.name, info.version, info.id
            ))
        });
    }

    pub fn import_pack_path(&mut self, ctx: &egui::Context, raw: &str) {
        let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
        if trimmed.is_empty() {
            self.error = Some(
                "Type the path to a .mrpack or CurseForge modpack .zip first.".into(),
            );
            return;
        }
        let path = std::path::PathBuf::from(trimmed);
        if !path.is_file() {
            self.error = Some(format!("{} is not a file.", path.display()));
            return;
        }
        self.import_pack_file(ctx, &path);
        self.pack_path_input.clear();
    }

    pub fn on_tab_click(&mut self, tab: Tab, ctx: &egui::Context) {
        self.tab = tab;
        if tab.content_kind().is_some() {
            if self.results_tab != Some(tab) && !self.searching {
                self.start_search(ctx);
            }
        }
    }

    // ----- theming ---------------------------------------------------------

    pub fn accent(&self) -> Color32 {
        Color32::from_rgb(self.cfg.accent[0], self.cfg.accent[1], self.cfg.accent[2])
    }
    /// Lighter tint used at the top of gradient fills.
    pub fn accent_hi(&self) -> Color32 {
        theme::mix(self.accent(), Color32::from_rgb(255, 240, 214), 0.42)
    }
    /// Deeper tint used at the bottom of gradient fills.
    pub fn accent_lo(&self) -> Color32 {
        theme::mix(self.accent(), Color32::from_rgb(120, 24, 10), 0.22)
    }
    pub fn bg(&self) -> Color32 {
        if self.cfg.dark {
            Color32::from_rgb(11, 10, 16)
        } else {
            Color32::from_rgb(244, 241, 236)
        }
    }
    pub fn nav_bg(&self) -> Color32 {
        if self.cfg.dark {
            Color32::from_rgb(16, 14, 22)
        } else {
            Color32::from_rgb(252, 250, 247)
        }
    }
    pub fn card_bg(&self) -> Color32 {
        if self.cfg.dark {
            Color32::from_rgb(21, 19, 28)
        } else {
            Color32::from_rgb(255, 255, 255)
        }
    }
    pub fn card_bg2(&self) -> Color32 {
        if self.cfg.dark {
            Color32::from_rgb(31, 28, 41)
        } else {
            Color32::from_rgb(235, 230, 223)
        }
    }
    pub fn stroke(&self) -> Color32 {
        if self.cfg.dark {
            Color32::from_rgb(42, 38, 55)
        } else {
            Color32::from_rgb(224, 218, 208)
        }
    }
    pub fn text_dim(&self) -> Color32 {
        if self.cfg.dark {
            Color32::from_rgb(162, 158, 178)
        } else {
            Color32::from_rgb(96, 93, 104)
        }
    }
    pub fn text_faint(&self) -> Color32 {
        if self.cfg.dark {
            Color32::from_rgb(112, 108, 130)
        } else {
            Color32::from_rgb(142, 138, 148)
        }
    }
    pub fn text_col(&self) -> Color32 {
        if self.cfg.dark {
            Color32::from_rgb(243, 240, 248)
        } else {
            Color32::from_rgb(24, 22, 30)
        }
    }
    pub fn ok_col(&self) -> Color32 {
        Color32::from_rgb(92, 200, 130)
    }
    pub fn warn_col(&self) -> Color32 {
        Color32::from_rgb(240, 170, 70)
    }
    pub fn err_col(&self) -> Color32 {
        Color32::from_rgb(240, 110, 110)
    }

    pub fn apply_theme(&self, ctx: &egui::Context) {
        let dark = self.cfg.dark;
        let acc = self.accent();
        let stroke = self.stroke();
        let mut v = if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        v.dark_mode = dark;
        v.override_text_color = Some(self.text_col());
        v.window_fill = self.card_bg();
        v.panel_fill = self.bg();
        v.extreme_bg_color = if dark {
            Color32::from_rgb(13, 12, 19)
        } else {
            Color32::from_rgb(233, 229, 222)
        };
        v.faint_bg_color = self.card_bg2();
        v.window_rounding = Rounding::same(16.0);
        v.menu_rounding = Rounding::same(12.0);
        v.window_stroke = Stroke::new(1.0_f32, stroke);
        v.window_shadow = egui::epaint::Shadow {
            offset: Vec2::new(0.0, 12.0),
            blur: 32.0,
            spread: 2.0,
            color: Color32::from_black_alpha(if dark { 130 } else { 36 }),
        };
        v.popup_shadow = egui::epaint::Shadow {
            offset: Vec2::new(0.0, 6.0),
            blur: 18.0,
            spread: 0.0,
            color: Color32::from_black_alpha(if dark { 110 } else { 32 }),
        };
        v.slider_trailing_fill = true;
        v.selection.bg_fill = theme::with_alpha(acc, 64);
        v.selection.stroke = Stroke::new(1.0_f32, acc);
        v.hyperlink_color = acc;
        v.widgets.inactive.bg_fill = self.card_bg2();
        v.widgets.inactive.weak_bg_fill = self.card_bg2();
        v.widgets.inactive.rounding = Rounding::same(10.0);
        v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, stroke);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, self.text_col());
        v.widgets.hovered.bg_fill = theme::mix(self.card_bg2(), acc, 0.22);
        v.widgets.hovered.weak_bg_fill = theme::mix(self.card_bg2(), acc, 0.18);
        v.widgets.hovered.rounding = Rounding::same(10.0);
        v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, theme::with_alpha(acc, 150));
        v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, self.text_col());
        v.widgets.active.bg_fill = acc;
        v.widgets.active.weak_bg_fill = theme::with_alpha(acc, 210);
        v.widgets.active.rounding = Rounding::same(10.0);
        v.widgets.active.bg_stroke = Stroke::new(1.0_f32, acc);
        v.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(18, 12, 10));
        v.widgets.open.bg_fill = acc;
        v.widgets.open.weak_bg_fill = theme::with_alpha(acc, 170);
        v.widgets.open.rounding = Rounding::same(10.0);
        ctx.set_visuals(v);
        ctx.set_zoom_factor(self.cfg.font_scale.clamp(0.8, 1.35));
        let mut style = (*ctx.style()).clone();
        style.spacing.item_spacing = if self.cfg.compact {
            Vec2::new(8.0, 5.0)
        } else {
            Vec2::new(11.0, 8.0)
        };
        style.spacing.button_padding = if self.cfg.compact {
            Vec2::new(10.0, 4.0)
        } else {
            Vec2::new(14.0, 7.0)
        };
        style.spacing.interact_size.y = if self.cfg.compact { 22.0 } else { 30.0 };
        style.spacing.window_margin = egui::Margin::same(16.0);
        ctx.set_style(style);
    }

    pub fn persist_if_changed(&mut self) {
        if let Ok(js) = serde_json::to_string_pretty(&self.cfg) {
            if js != self.last_cfg_json {
                let _ = std::fs::create_dir_all(&self.paths.root);
                let _ = std::fs::write(self.paths.config_file(), &js);
                self.last_cfg_json = js;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Rust Edition launches: Horizon (Java 26.3 rewritten in Rust) and
// Cinnabar (Bedrock rewritten in Rust). Both run as background jobs.
// ---------------------------------------------------------------------------

/// Installed Horizon build versions, newest installed first.
fn horizon_versions(root: &std::path::Path) -> Vec<String> {
    horizon::installed(root)
        .into_iter()
        .map(|b| b.version)
        .collect()
}

/// Rust Edition = Horizon. Uses the Horizon build picked in the launcher (or the newest
/// nightly when the picker is on "Latest nightly"; falls back to the newest installed
/// build when GitHub is unreachable), prepares its resources, then launches it through
/// its Launch API with the signed-in Microsoft account when there is one.
fn launch_horizon(
    agent: &ureq::Agent,
    paths: &Paths,
    cfg: &Config,
    session: &Session,
    rep: &Reporter,
    fb: &Ctx,
) -> Result<String, String> {
    let root = paths.horizon_root();
    let online = session.user_type == "msa";

    let pinned = horizon::pinned_version(&cfg.horizon_version).map(str::to_string);
    let build = match pinned.as_deref() {
        Some(want) => {
            if let Some(build) = horizon::installed(&root)
                .into_iter()
                .find(|b| b.version == want)
            {
                fb.log(format!("Using the selected Horizon build {want}."));
                build
            } else if want.starts_with('v') {
                fb.status(format!("Looking up Horizon {want}"));
                let release = horizon::release_for(agent, want)?;
                fb.status(format!("Installing Horizon {want}"));
                let build =
                    horizon::ensure_installed(agent, &release, &root, Some(want), fb)?;
                let _ = rep.send(Ev::HorizonScan(horizon_versions(&root)));
                build
            } else {
                return Err(format!(
                    "Horizon {want} is no longer installed. Pick it again in the Horizon \
                     build list, or choose Latest nightly."
                ));
            }
        }
        None => {
            fb.status("Checking the latest Horizon nightly");
            match horizon::latest(agent) {
                Ok(release) => {
                    let version = horizon::version_of(&release);
                    if let Some(build) = horizon::installed(&root)
                        .into_iter()
                        .find(|b| b.version == version)
                    {
                        fb.log(format!("Horizon {version} is already installed."));
                        build
                    } else {
                        fb.status(format!("Installing Horizon {version}"));
                        let build = horizon::ensure_installed(agent, &release, &root, None, fb)?;
                        let _ = rep.send(Ev::HorizonScan(horizon_versions(&root)));
                        build
                    }
                }
                Err(e) => match horizon::installed(&root).into_iter().next() {
                    Some(build) => {
                        fb.log(format!(
                            "Could not check for a newer Horizon ({e}); using installed {}.",
                            build.version
                        ));
                        build
                    }
                    None => return Err(format!("Could not reach GitHub for Horizon: {e}")),
                },
            }
        }
    };

    if online {
        fb.log(format!(
            "Signed in as {}: Horizon can join online-mode servers.",
            session.name
        ));
    } else {
        fb.log("No Microsoft account signed in: Horizon will run in offline mode.");
    }
    horizon::ensure_prepared(agent, &build, &root, online, fb)?;

    fb.status("Starting Horizon...");
    fb.progress(0.98);
    let home = paths.horizon_home();
    let child = horizon::launch(
        &build,
        if online { Some(session) } else { None },
        &home,
        cfg.fullscreen,
        cfg.custom_res.then_some((cfg.res_w, cfg.res_h)),
    )?;
    let pid = child.id();
    fb.progress(1.0);
    monitor_horizon(child, rep.clone());
    let mode = if online { "online" } else { "offline" };
    Ok(format!(
        "Horizon {} launched ({mode}, PID {pid}).",
        build.version
    ))
}

/// Watches a running Horizon process: logs its output and reports a crash report path
/// when it exits with one.
fn monitor_horizon(mut child: std::process::Child, rep: Reporter) {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_rep = rep.clone();
    let t_out = std::thread::spawn(move || {
        use std::io::BufRead;
        if let Some(out) = stdout {
            for line in std::io::BufReader::new(out).lines().map_while(|l| l.ok()) {
                out_rep.log(line);
            }
        }
    });
    let err_rep = rep.clone();
    let t_err = std::thread::spawn(move || {
        use std::io::BufRead;
        let mut crash: Option<String> = None;
        if let Some(err) = stderr {
            for line in std::io::BufReader::new(err).lines().map_while(|l| l.ok()) {
                if let Some(path) = line.strip_prefix(horizon::CRASH_LINE) {
                    crash = Some(path.trim().to_string());
                }
                err_rep.log(line);
            }
        }
        crash
    });
    let status = child.wait();
    let _ = t_out.join();
    let crash = t_err.join().ok().flatten();
    match status {
        Ok(s) if s.success() && crash.is_none() => rep.log(format!("Horizon exited ({s}).")),
        Ok(s) => {
            let msg = match crash {
                Some(path) => format!("Horizon exited ({s}). Crash report saved to {path}"),
                None => format!("Horizon exited ({s})."),
            };
            rep.log(msg.clone());
            rep.status(msg);
        }
        Err(e) => rep.log(format!("Horizon process wait failed: {e}")),
    }
}

/// Rust Bedrock = Cinnabar. Finds the installed copy (Windows: MSI in Program Files or
/// LocalAppData\Programs; macOS: Cinnabar.app in ~/Applications or /Applications) or installs
/// the official release from GitHub (MSI on Windows, DMG on macOS), then starts the game
/// executable (`cinnabar.exe` or `Cinnabar.app/Contents/MacOS/cinnabar`); it signs in inside
/// the game.
fn launch_cinnabar(
    agent: &ureq::Agent,
    paths: &Paths,
    cfg: &Config,
    rep: &Reporter,
    fb: &Ctx,
) -> Result<String, String> {
    let install = match cinnabar::find_installed() {
        Some(install) => install,
        None => {
            fb.status("Checking the latest Cinnabar release");
            let release = cinnabar::latest(agent, &cfg.cinnabar_channel)?;
            fb.log(format!(
                "Installing Cinnabar {} from GitHub.",
                release.title()
            ));
            let install = cinnabar::ensure_installed(agent, &release, &paths.cache_dir(), fb)?;
            install
        }
    };
    let version = cinnabar::build_info(&install)
        .map(|b| b.describe())
        .unwrap_or_else(|_| "installed".to_string());
    let _ = rep.send(Ev::CinnabarScan(Some(version.clone())));
    fb.status("Starting Cinnabar...");
    fb.progress(0.98);
    let mut child = cinnabar::launch(&install, None)?;
    let pid = child.id();
    fb.progress(1.0);
    let rep2 = rep.clone();
    std::thread::spawn(move || match child.wait() {
        Ok(s) => rep2.log(format!("Cinnabar exited ({s}).")),
        Err(e) => rep2.log(format!("Cinnabar process wait failed: {e}")),
    });
    Ok(format!("Cinnabar {version} launched (PID {pid})."))
}

impl eframe::App for PyreApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(ev) = self.rx.try_recv() {
            self.handle_event(ev, ctx);
        }
        // Version switches, modpack activations and deletion change the active
        // Java instance; scan its mods as soon as the switch is visible.
        let active_instance = self.java_instance();
        if !self.horizon_view()
            && self.mod_updates_instance != active_instance
            && !self.mod_checking
            && !self.java_mc_version().trim().is_empty()
        {
            self.spawn_mod_update_check(ctx);
        }
        // Dropping a .mrpack or CurseForge pack zip on the window imports it.
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .filter(|p| {
                    p.extension()
                        .and_then(|e| e.to_str())
                        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "mrpack" | "zip"))
                        .unwrap_or(false)
                })
                .collect()
        });
        if let Some(path) = dropped.into_iter().next() {
            self.tab = Tab::Modpacks;
            self.import_pack_file(ctx, &path);
        }
        if self.session.user_type == "legacy" {
            let fresh = auth::offline_session(&self.cfg.player_name);
            if fresh.name != self.session.name || fresh.uuid != self.session.uuid {
                self.session = fresh;
            }
        }
        self.apply_theme(ctx);
        self.ui_top(ctx);
        self.ui_status_bar(ctx);
        self.ui_center(ctx);
        if self.version_picker.is_some() {
            self.ui_version_picker(ctx);
        }
        if self.auth_open {
            self.ui_auth_modal(ctx);
        }
        if self.error.is_some() {
            self.ui_error_toast(ctx);
        }
        self.persist_if_changed();
        self.sync_discord_presence();
        if self.relaunching {
            // The detached helper is waiting for this PID to exit before it swaps
            // Pyre.exe / Pyre.app in place and relaunches.
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_millis(70));
    }
}
