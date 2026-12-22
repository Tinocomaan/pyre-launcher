use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

/// Public Discord application id registered as "Pyre"; used for Rich Presence
/// when the user has not configured their own application id.
pub const DEFAULT_DISCORD_CLIENT_ID: &str = "476907979069849620";

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum GcPreset {
    Aikar,
    Zgc,
    Tuned,
    Off,
}

impl GcPreset {
    pub const ALL: [GcPreset; 4] = [GcPreset::Aikar, GcPreset::Zgc, GcPreset::Tuned, GcPreset::Off];

    pub fn label(self) -> &'static str {
        match self {
            GcPreset::Aikar => "Aikar G1 (max FPS)",
            GcPreset::Zgc => "ZGC generational (Java 21+)",
            GcPreset::Tuned => "Tuned G1 (light)",
            GcPreset::Off => "Off (default JVM)",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Loader {
    Vanilla,
    Fabric,
}

impl Loader {
    pub const ALL: [Loader; 2] = [Loader::Vanilla, Loader::Fabric];

    pub fn label(self) -> &'static str {
        match self {
            Loader::Vanilla => "Vanilla",
            Loader::Fabric => "Fabric (mods + FPS pack)",
        }
    }
}

fn default_player_name() -> String {
    let raw = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "Player".to_string());
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .take(16)
        .collect();
    if cleaned.len() >= 3 {
        cleaned
    } else {
        "Player".to_string()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    pub player_name: String,
    pub java_path: String,
    pub selected_version: String,
    pub loader: Loader,
    pub ram_mb: u32,
    pub gc: GcPreset,
    pub always_pretouch: bool,
    pub string_dedup: bool,
    pub auto_perf_pack: bool,
    pub apply_options: bool,
    pub render_distance: u8,
    pub simulation_distance: u8,
    pub max_fps: u16,
    pub graphics_fast: bool,
    pub entity_shadows: bool,
    pub particles: u8,
    pub enable_vsync: bool,
    pub custom_res: bool,
    pub res_w: u32,
    pub res_h: u32,
    pub fullscreen: bool,
    pub dark: bool,
    pub accent: [u8; 3],
    pub font_scale: f32,
    pub compact: bool,
    pub show_snapshots: bool,
    pub cf_api_key: String,
    pub ms_client_id: String,
    pub refresh_token: String,
    pub last_profile: String,
    pub search_source: String,
    /// Cinnabar release track for "Rust Bedrock": "beta" (latest tagged release) or "nightly".
    pub cinnabar_channel: String,
    /// Horizon build for "Rust Edition": empty means the latest nightly; otherwise a pinned
    /// version such as "v0.2.97" or an installed nightly such as "nightly-2026-12-13-7ec3f5b".
    pub horizon_version: String,
    /// Check GitHub releases for a newer Pyre on startup.
    pub auto_update_check: bool,
    /// Installed modpack id used by Java launches; empty means the selected
    /// Minecraft version's instance (`instances/versions/<version>/`).
    pub active_modpack: String,
    /// Show Pyre's activity in Discord Rich Presence (local Discord IPC).
    pub discord_rpc: bool,
    /// Optional Discord application id override. Empty uses [`DEFAULT_DISCORD_CLIENT_ID`].
    pub discord_client_id: String,
}

impl Config {
    /// Discord application id actually used for Rich Presence: the user's
    /// override when it is a numeric snowflake, otherwise the built-in Pyre id.
    pub fn effective_discord_client_id(&self) -> String {
        let id = self.discord_client_id.trim();
        if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
            id.to_string()
        } else {
            DEFAULT_DISCORD_CLIENT_ID.to_string()
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            player_name: default_player_name(),
            java_path: String::new(),
            selected_version: String::new(),
            loader: Loader::Fabric,
            ram_mb: 4096,
            gc: GcPreset::Aikar,
            always_pretouch: true,
            string_dedup: true,
            auto_perf_pack: true,
            apply_options: true,
            render_distance: 12,
            simulation_distance: 8,
            max_fps: 144,
            graphics_fast: false,
            entity_shadows: true,
            particles: 2,
            enable_vsync: false,
            custom_res: false,
            res_w: 1280,
            res_h: 720,
            fullscreen: false,
            dark: true,
            accent: [255, 98, 38],
            font_scale: 1.0,
            compact: false,
            show_snapshots: false,
            cf_api_key: String::new(),
            ms_client_id: crate::auth::DEFAULT_CLIENT_ID.to_string(),
            refresh_token: String::new(),
            last_profile: "rust".to_string(),
            search_source: "modrinth".to_string(),
            cinnabar_channel: "beta".to_string(),
            horizon_version: String::new(),
            auto_update_check: true,
            active_modpack: String::new(),
            discord_rpc: true,
            discord_client_id: std::env::var("PYRE_DISCORD_CLIENT_ID").unwrap_or_default(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Session {
    pub name: String,
    pub uuid: String,
    pub access_token: String,
    pub refresh_token: String,
    pub user_type: String,
    /// Xbox Live account id (XUID), for Horizon builds that read it from a session file.
    pub xuid: String,
}

#[derive(Clone, Debug)]
pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    pub fn new() -> Self {
        let root = std::env::var_os("PYRE_DATA_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                dirs::data_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join("Pyre")
            });
        Self { root }
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }
    pub fn versions(&self) -> PathBuf {
        self.root.join("versions")
    }
    pub fn libraries(&self) -> PathBuf {
        self.root.join("libraries")
    }
    pub fn assets(&self) -> PathBuf {
        self.root.join("assets")
    }
    pub fn natives(&self) -> PathBuf {
        self.root.join("natives")
    }
    pub fn instances(&self) -> PathBuf {
        self.root.join("instances")
    }
    pub fn instance(&self, name: &str) -> PathBuf {
        self.instances().join(name)
    }
    /// Per-Minecraft-version Java instances (`instances/versions/<version>/`).
    pub fn versions_root(&self) -> PathBuf {
        self.instances().join("versions")
    }
    pub fn version_instance(&self, version: &str) -> PathBuf {
        self.instance(&crate::instances::version_instance_name(version))
    }
    /// Shared Java settings and resource packs mirrored across all instances.
    pub fn shared_root(&self) -> PathBuf {
        self.root.join("shared")
    }
    pub fn shared_resourcepacks(&self) -> PathBuf {
        self.shared_root().join("resourcepacks")
    }
    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.json")
    }
    /// Horizon's own tree: installed builds, prepared resources, game folder, runtime.
    pub fn horizon_root(&self) -> PathBuf {
        self.root.join("horizon")
    }
    /// The game folder Horizon runs in (saves, options, logs, crash reports).
    pub fn horizon_home(&self) -> PathBuf {
        self.horizon_root().join("home")
    }
    /// Modpack instances live under `instances/packs/`.
    pub fn packs_root(&self) -> PathBuf {
        self.instances().join("packs")
    }
    /// Root for Bedrock store content (game 78022).
    pub fn bedrock_root(&self) -> PathBuf {
        self.root.join("bedrock")
    }
    /// Downloaded Bedrock `.mcaddon` / `.mcpack` / `.mcworld` packages.
    pub fn bedrock_library(&self) -> PathBuf {
        self.bedrock_root().join("addons")
    }
    /// Downloaded launcher updates and their swap helpers.
    pub fn updates_dir(&self) -> PathBuf {
        self.cache_dir().join("updates")
    }

    pub fn ensure(&self) {
        for dir in [
            self.root.clone(),
            self.cache_dir(),
            self.versions(),
            self.libraries(),
            self.assets(),
            self.natives(),
            self.instances(),
            self.logs(),
            self.versions_root(),
            self.shared_root(),
            self.shared_resourcepacks(),
            self.packs_root(),
            self.bedrock_library(),
            self.updates_dir(),
        ] {
            let _ = fs::create_dir_all(dir);
        }
    }

    pub fn load_config(&self) -> Config {
        fs::read_to_string(self.config_file())
            .ok()
            .and_then(|s| serde_json::from_str::<Config>(&s).ok())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discord_id_falls_back_to_builtin_when_blank_or_invalid() {
        let mut cfg = Config::default();
        cfg.discord_client_id = String::new();
        assert_eq!(cfg.effective_discord_client_id(), DEFAULT_DISCORD_CLIENT_ID);
        cfg.discord_client_id = "  not-a-number  ".into();
        assert_eq!(cfg.effective_discord_client_id(), DEFAULT_DISCORD_CLIENT_ID);
        cfg.discord_client_id = " 123456789012345678 ".into();
        assert_eq!(cfg.effective_discord_client_id(), "123456789012345678");
    }
}
