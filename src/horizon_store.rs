//! Horizon's official mod registry (`horizon-rust/horizon-mods` `index.json`):
//! cached index, search, version listing and verified installs into the
//! Horizon game folder (`<home>/horizon-mods/`, `resourcepacks/`, `shaderpacks/`).

use crate::horizon;
use crate::mods::{self, ModHit};
use crate::net;
use serde::Deserialize;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub const INDEX_URL: &str = "https://horizon-rust.github.io/horizon-mods/index.json";
const INDEX_FILE: &str = "horizon-mods-index.json";
const INDEX_LIMIT: u64 = 16 * 1024 * 1024;
const FILE_LIMIT: u64 = 64 * 1024 * 1024;
/// Age after which the cached index is refreshed before a search or install.
const INDEX_MAX_AGE: Duration = Duration::from_secs(6 * 60 * 60);
/// Folder holding `.hmod` files and carried folder mods, beside `options.txt`.
pub const MODS_DIR: &str = "horizon-mods";
/// The list the game reads to know which content mods are on.
pub const MODS_LIST: &str = "horizon-mods.txt";
/// Every release asset of the registry lives under this prefix.
const FILE_URL_PREFIX: &str = "https://github.com/horizon-rust/horizon-mods/releases/download/";
/// What Pyre can't do with a native mod, said once.
pub const NATIVE_NOTE: &str = "Native mod: the official Horizon launcher compiles it against its Mod SDK and builds a patched game. Pyre can install content mods, resource packs and shaders from the registry, not native mods.";

// ---------------------------------------------------------------------------
// Index schema
// ---------------------------------------------------------------------------

#[derive(Deserialize, Clone, Debug, Default)]
pub struct Index {
    #[serde(default)]
    #[allow(dead_code)]
    pub schema: u32,
    #[serde(default)]
    #[allow(dead_code)]
    pub generated: String,
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub revoked: Vec<Revoked>,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct Project {
    #[serde(default)]
    pub id: String,
    /// `mod`, `native-mod`, `resourcepack`, `shader`, `shaderpack` or `datapack`.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub owners: Vec<String>,
    #[serde(default)]
    #[allow(dead_code)]
    pub license: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub source: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub versions: Vec<RegistryVersion>,
    #[serde(default)]
    pub downloads: u64,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct RegistryVersion {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub published: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub changelog: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub api: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub side: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub capabilities: Vec<String>,
    /// The Minecraft version the release was built for, such as `26.3`.
    #[serde(default)]
    pub game: String,
    #[serde(default)]
    pub file: FileRef,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct FileRef {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub signature: Option<String>,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct Revoked {
    /// Project id the entry belongs to (or the withdrawn project's id).
    #[serde(default)]
    pub id: String,
    /// When present, only the file with this SHA-256 is withdrawn.
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub date: String,
}

impl Index {
    /// Whole project taken down (a revocation with no file hash).
    pub fn project_revoked(&self, id: &str) -> bool {
        self.revoked.iter().any(|r| {
            r.id == id && r.sha256.as_deref().map_or(true, |s| s.is_empty())
        })
    }

    pub fn revoke_reason(&self, id: &str) -> Option<&Revoked> {
        self.revoked.iter().find(|r| r.id == id)
    }

    /// One release withdrawn by its file hash; the project's other builds stay.
    pub fn version_revoked(&self, project_id: &str, file: &FileRef) -> bool {
        self.revoked.iter().any(|r| {
            r.id == project_id
                && r.sha256
                    .as_deref()
                    .map_or(false, |s| !s.is_empty() && s.eq_ignore_ascii_case(&file.sha256))
        })
    }
}

/// Releases of `project` that are still listed (not withdrawn).
pub fn live_versions<'a>(index: &Index, project: &'a Project) -> Vec<&'a RegistryVersion> {
    project
        .versions
        .iter()
        .filter(|v| !index.version_revoked(&project.id, &v.file))
        .collect()
}

// ---------------------------------------------------------------------------
// Cache + network
// ---------------------------------------------------------------------------

pub fn cache_file(cache_dir: &Path) -> PathBuf {
    cache_dir.join(INDEX_FILE)
}

pub fn parse_index(bytes: &[u8]) -> Result<Index, String> {
    let index: Index = serde_json::from_slice(bytes)
        .map_err(|e| format!("Horizon registry index is unreadable: {e}"))?;
    if index.schema != 1 {
        return Err(format!(
            "Horizon registry index schema {} is not supported (this Pyre reads schema 1).",
            index.schema
        ));
    }
    Ok(index)
}

fn cache_fresh(cache_dir: &Path) -> bool {
    fs::metadata(cache_file(cache_dir))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .map_or(false, |age| age < INDEX_MAX_AGE)
}

pub fn read_cache(cache_dir: &Path) -> Option<Index> {
    let bytes = fs::read(cache_file(cache_dir)).ok()?;
    parse_index(&bytes).ok()
}

/// The registry index, from the disk cache while it is fresh; on a miss or when
/// `refresh` is set, from the network with the stale cache as the fallback.
pub fn load_index(
    agent: &ureq::Agent,
    cache_dir: &Path,
    refresh: bool,
) -> Result<Index, String> {
    if !refresh && cache_fresh(cache_dir) {
        if let Some(index) = read_cache(cache_dir) {
            return Ok(index);
        }
    }
    match fetch_index(agent, cache_dir) {
        Ok(index) => Ok(index),
        Err(e) => read_cache(cache_dir).ok_or(e),
    }
}

pub fn fetch_index(agent: &ureq::Agent, cache_dir: &Path) -> Result<Index, String> {
    let resp = agent
        .get(INDEX_URL)
        .call()
        .map_err(|e| format!("Horizon registry unreachable: {}", net::describe_err(&e)))?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(INDEX_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Horizon registry download failed: {e}"))?;
    if bytes.len() as u64 > INDEX_LIMIT {
        return Err("Horizon registry index is larger than expected.".into());
    }
    let index = parse_index(&bytes)?;
    let _ = fs::create_dir_all(cache_dir);
    let dest = cache_file(cache_dir);
    let tmp = dest.with_extension("part");
    if fs::write(&tmp, &bytes).is_ok() {
        if dest.exists() {
            let _ = fs::remove_file(&dest);
        }
        let _ = fs::rename(&tmp, &dest);
    }
    Ok(index)
}

// ---------------------------------------------------------------------------
// Search + versions
// ---------------------------------------------------------------------------

fn kinds_for(kind: &str) -> &'static [&'static str] {
    match kind {
        "mod" => &["mod", "native-mod"],
        "resourcepack" => &["resourcepack"],
        "shader" => &["shader", "shaderpack"],
        _ => &[],
    }
}

fn project_type(kind: &str) -> &'static str {
    match kind {
        "resourcepack" => "resourcepack",
        "shader" | "shaderpack" => "shader",
        _ => "mod",
    }
}

fn hit_of(p: &Project, tab_kind: &str) -> ModHit {
    let author = if p.authors.is_empty() {
        p.owners.first().cloned().unwrap_or_default()
    } else {
        p.authors.join(", ")
    };
    ModHit {
        source: "Horizon".into(),
        id: p.id.clone(),
        title: if p.name.is_empty() {
            p.id.clone()
        } else {
            p.name.clone()
        },
        author,
        description: p.summary.clone(),
        downloads: p.downloads,
        project_type: if tab_kind.is_empty() {
            project_type(&p.kind).to_string()
        } else {
            project_type(&p.kind).to_string()
        },
        icon_url: p.icon.clone(),
        horizon_kind: p.kind.clone(),
    }
}

/// Projects of `kind` that have a live release for `game`, filtered by every
/// whitespace-separated token of `query` (case-insensitive) and ordered by
/// match quality then downloads.
pub fn search(index: &Index, query: &str, kind: &str, game: &str, limit: usize) -> Vec<ModHit> {
    let kinds = kinds_for(kind);
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|t| t.to_lowercase())
        .collect();
    let mut rows: Vec<(i64, &Project)> = Vec::new();
    for p in &index.projects {
        if !kinds.is_empty() && !kinds.contains(&p.kind.as_str()) {
            continue;
        }
        if index.project_revoked(&p.id) {
            continue;
        }
        let has_game = live_versions(index, p)
            .into_iter()
            .any(|v| game.is_empty() || v.game == game);
        if !has_game {
            continue;
        }
        let hay = format!(
            "{} {} {} {} {} {}",
            p.id,
            p.name,
            p.summary,
            p.authors.join(" "),
            p.tags.join(" "),
            p.categories.join(" ")
        )
        .to_lowercase();
        if !tokens.iter().all(|t| hay.contains(t)) {
            continue;
        }
        let id_l = p.id.to_lowercase();
        let name_l = p.name.to_lowercase();
        let mut score = 0i64;
        for t in &tokens {
            if id_l == *t || name_l == *t {
                score += 60;
            } else if id_l.starts_with(t.as_str()) {
                score += 25;
            } else if name_l.starts_with(t.as_str()) {
                score += 18;
            } else if id_l.contains(t.as_str()) || name_l.contains(t.as_str()) {
                score += 9;
            }
        }
        rows.push((score, p));
    }
    rows.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.downloads.cmp(&a.1.downloads))
            .then_with(|| a.1.id.cmp(&b.1.id))
    });
    rows.truncate(limit);
    rows.into_iter().map(|(_, p)| hit_of(p, kind)).collect()
}

/// Registry releases of `project_id` for the Horizon game version `game`, newest
/// first, shaped for the launcher's version chooser.
pub fn versions(
    agent: &ureq::Agent,
    cache_dir: &Path,
    project_id: &str,
    game: &str,
) -> Result<Vec<mods::ModVersion>, String> {
    let index = load_index(agent, cache_dir, false)?;
    let project = index
        .projects
        .iter()
        .find(|p| p.id == project_id)
        .ok_or_else(|| format!("{project_id} is not in the Horizon registry index."))?;
    if index.project_revoked(&project.id) {
        let reason = index
            .revoke_reason(&project.id)
            .map(|r| r.reason.as_str())
            .unwrap_or("taken down");
        return Err(format!("{} was withdrawn from the Horizon registry: {reason}", project.name));
    }
    if project.kind == "native-mod" {
        return Err(NATIVE_NOTE.into());
    }
    if !matches!(
        project.kind.as_str(),
        "mod" | "resourcepack" | "shader" | "shaderpack"
    ) {
        return Err(format!(
            "{} is a {} project — Pyre doesn't install that kind.",
            project.name, project.kind
        ));
    }
    let mut list: Vec<mods::ModVersion> = project
        .versions
        .iter()
        .filter(|v| !index.version_revoked(&project.id, &v.file))
        .map(|v| mods::ModVersion {
            id: v.version.clone(),
            name: v.version.clone(),
            file_name: v.file.name.clone(),
            mc_versions: vec![v.game.clone()],
            loaders: Vec::new(),
            channel: "release".to_string(),
            downloads: 0,
            date: v.published.clone(),
            compatible: game.is_empty() || v.game == game,
            horizon_kind: Some(project.kind.clone()),
        })
        .collect();
    list.sort_by(|a, b| b.date.cmp(&a.date));
    Ok(list)
}

// ---------------------------------------------------------------------------
// Verified downloads
// ---------------------------------------------------------------------------

pub fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn safe_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && name != ".."
        && !name.contains(['/', '\\', ':', '\0'])
}

/// The registry file address must be a plain release asset of `horizon-mods`.
pub fn check_file_url(url: &str, name: &str) -> Result<(), String> {
    if !url.starts_with(FILE_URL_PREFIX) {
        return Err("the registry lists a download outside the Horizon mods release host".into());
    }
    let rest = &url[FILE_URL_PREFIX.len()..];
    if rest.is_empty()
        || rest.contains("..")
        || rest.contains('?')
        || rest.contains('#')
        || rest.contains('\\')
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("the registry lists a download address in an unexpected shape".into());
    }
    let last = rest.rsplit('/').next().unwrap_or("");
    if !name.is_empty() && last != name {
        return Err(format!(
            "the registry lists {name} at an address naming a different file"
        ));
    }
    Ok(())
}

pub fn verify_sha256(path: &Path, want: &str) -> Result<u64, String> {
    let mut file = fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        ctx.update(&buf[..n]);
    }
    let got = hex::encode(ctx.finish().as_ref());
    if !got.eq_ignore_ascii_case(want) {
        return Err("SHA-256 mismatch".into());
    }
    Ok(total)
}

fn download_verified(
    agent: &ureq::Agent,
    url: &str,
    dest: &Path,
    sha256: &str,
    size: u64,
) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    if dest.is_file() {
        if let Ok(n) = verify_sha256(dest, sha256) {
            if n == size {
                return Ok(());
            }
        }
    }
    let tmp = dest.with_extension("pyrepart");
    let resp = agent
        .get(url)
        .call()
        .map_err(|e| format!("download failed: {}", net::describe_err(&e)))?;
    {
        let mut out =
            fs::File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
        let mut reader = resp.into_reader().take(size.saturating_add(1));
        let mut buf = [0u8; 64 * 1024];
        let mut written = 0u64;
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("download failed: {e}"))?;
            if n == 0 {
                break;
            }
            written += n as u64;
            if written > size {
                let _ = fs::remove_file(&tmp);
                return Err(format!(
                    "download is larger than the {size} bytes the registry lists"
                ));
            }
            out.write_all(&buf[..n])
                .map_err(|e| format!("write {}: {e}", tmp.display()))?;
        }
    }
    match verify_sha256(&tmp, sha256) {
        Ok(n) if n == size => {}
        Ok(n) => {
            let _ = fs::remove_file(&tmp);
            return Err(format!(
                "download is {n} bytes; the registry lists {size}"
            ));
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
    }
    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    fs::rename(&tmp, dest).map_err(|e| format!("rename {}: {e}", dest.display()))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Horizon game folder: mods list, installs, installed panel
// ---------------------------------------------------------------------------

pub fn folder_for_kind(kind: &str) -> &'static str {
    match kind {
        "resourcepack" => "resourcepacks",
        "shader" | "shaderpack" => "shaderpacks",
        _ => MODS_DIR,
    }
}

/// The Minecraft version the installed Horizon build was made for (the pinned
/// pick when installed, else the newest installed build, else `26.3`).
pub fn game_version(horizon_root: &Path, pinned: &str) -> String {
    let builds = horizon::installed(horizon_root);
    let pick = horizon::pinned_version(pinned)
        .and_then(|want| builds.iter().find(|b| b.version == want))
        .or_else(|| builds.first());
    pick.and_then(|b| b.pins().ok())
        .map(|p| p.version)
        .unwrap_or_else(|| "26.3".to_string())
}

/// Whether mod `id` is `mod.<id>:true` in `horizon-mods.txt`.
#[cfg(test)]
pub fn is_mod_enabled(home: &Path, id: &str) -> bool {
    let key = format!("mod.{id}");
    fs::read_to_string(home.join(MODS_LIST))
        .map(|text| {
            text.lines()
                .filter_map(|l| l.split_once(':'))
                .any(|(k, v)| k.trim() == key && v.trim() == "true")
        })
        .unwrap_or(false)
}

/// Turns mod `id` on (or off) in `horizon-mods.txt`, keeping every other line.
pub fn set_mod_enabled(home: &Path, id: &str, on: bool) -> Result<(), String> {
    if !safe_id(id) {
        return Err(format!("unexpected mod id {id:?}"));
    }
    fs::create_dir_all(home).map_err(|e| format!("mkdir {}: {e}", home.display()))?;
    let path = home.join(MODS_LIST);
    let key = format!("mod.{id}");
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let mut kept: Vec<String> = existing
        .lines()
        .filter(|l| {
            l.split_once(':')
                .map(|(k, _)| k.trim() != key)
                .unwrap_or(true)
        })
        .map(str::to_string)
        .collect();
    if on {
        kept.push(format!("{key}:true"));
    }
    let mut out = kept.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    let tmp = home.join(format!(".{MODS_LIST}.part"));
    fs::write(&tmp, out.as_bytes()).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    fs::rename(&tmp, &path).map_err(|e| format!("rename {}: {e}", path.display()))?;
    Ok(())
}

/// Installs one registry release into `home`. Returns a log line.
pub fn install(
    agent: &ureq::Agent,
    cache_dir: &Path,
    home: &Path,
    project_id: &str,
    version: &str,
    game: &str,
    log: &dyn Fn(String),
) -> Result<String, String> {
    let index = load_index(agent, cache_dir, false)?;
    let project = index
        .projects
        .iter()
        .find(|p| p.id == project_id)
        .ok_or_else(|| format!("{project_id} is not in the Horizon registry index."))?;
    if index.project_revoked(&project.id) {
        let reason = index
            .revoke_reason(&project.id)
            .map(|r| r.reason.as_str())
            .unwrap_or("taken down");
        return Err(format!(
            "{} was withdrawn from the Horizon registry: {reason}",
            project.name
        ));
    }
    if project.kind == "native-mod" {
        return Err(NATIVE_NOTE.into());
    }
    if !matches!(
        project.kind.as_str(),
        "mod" | "resourcepack" | "shader" | "shaderpack"
    ) {
        return Err(format!(
            "{} is a {} project — Pyre doesn't install that kind.",
            project.name, project.kind
        ));
    }
    if !safe_id(&project.id) {
        return Err("the registry lists an id Pyre won't use as a file name".into());
    }
    let v = project
        .versions
        .iter()
        .find(|v| v.version == version && (game.is_empty() || v.game == game))
        .ok_or_else(|| format!("{} {version} is not in the Horizon registry index.", project.name))?;
    if index.version_revoked(&project.id, &v.file) {
        return Err(format!(
            "{} {version} is withdrawn from the Horizon registry.",
            project.name
        ));
    }
    let file = &v.file;
    check_file_url(&file.url, &file.name)?;
    if file.sha256.len() != 64 || !file.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("the registry lists no usable SHA-256 for this file".into());
    }
    if file.size == 0 || file.size > FILE_LIMIT {
        return Err(format!(
            "{} is {} bytes; the file limit is {} MiB.",
            file.name,
            file.size,
            FILE_LIMIT / (1024 * 1024)
        ));
    }
    let dir = home.join(folder_for_kind(&project.kind));
    let dest = if project.kind == "mod" {
        dir.join(format!("{}.hmod", project.id))
    } else {
        if !safe_file_name(&file.name) {
            return Err("the registry lists an unsafe file name".into());
        }
        dir.join(&file.name)
    };
    download_verified(agent, &file.url, &dest, &file.sha256, file.size)?;
    log(format!(
        "Downloaded {} ({}) and matched the registry SHA-256.",
        file.name,
        mods::count_label(file.size)
    ));
    if project.kind == "mod" {
        set_mod_enabled(home, &project.id, true)?;
    }
    let rel = dest
        .strip_prefix(home)
        .map(|p| p.display().to_string().replace('\\', "/"))
        .unwrap_or_else(|_| dest.display().to_string());
    Ok(format!(
        "Installed {} {} from the Horizon registry → {rel}",
        project.name, v.version
    ))
}

const HMOD_MANIFEST: &str = "horizon-mod.toml";
const HMOD_MANIFEST_LIMIT: u64 = 1 << 20;
const HMOD_ENTRY_LIMIT: u64 = 16 << 20;
const HMOD_TOTAL_LIMIT: u64 = 512 << 20;
const HMOD_MAX_ENTRIES: usize = 1 << 18;
const HMOD_RESERVED_NAMESPACES: [&str; 3] = ["minecraft", "c", "horizon"];
const HMOD_LEGACY_PATHS: [&str; 4] = ["horizon-native.json", "horizon-mixin.toml", "native", "rust"];

fn hmod_reserved_device(stem: &str) -> bool {
    let stem = stem.to_ascii_lowercase();
    matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && matches!(stem.as_bytes()[3], b'1'..=b'9'))
}

fn hmod_part_problem(part: &str) -> Option<&'static str> {
    let stem = part.split('.').next().unwrap_or(part).trim_end_matches(' ');
    let superscript = ["com", "lpt"].iter().any(|device| {
        stem.to_ascii_lowercase()
            .strip_prefix(device)
            .is_some_and(|n| ["1", "2", "3", "\u{00b9}", "\u{00b2}", "\u{00b3}"].contains(&n))
    });
    if part.ends_with(['.', ' ']) {
        Some("no part of an entry name may end in a dot or space")
    } else if part.contains('~') {
        Some("entry names may not hold `~`")
    } else if hmod_reserved_device(stem) || superscript {
        Some("no part of an entry name may be a Windows device name")
    } else if part.len() > 255 {
        Some("no part of an entry name may be longer than 255 bytes")
    } else {
        None
    }
}

fn hmod_plain_path(name: &str) -> Result<(), String> {
    if !name.is_ascii() {
        return Err(format!("invalid package path {name:?}: entry names must be ASCII"));
    }
    if name.starts_with('/') || name.contains(['\\', ':']) {
        return Err(format!("invalid package path {name:?}: relative `/` paths only"));
    }
    for part in name.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(format!("invalid package path {name:?}: empty, `.` or `..` part"));
        }
        if let Some(why) = hmod_part_problem(part) {
            return Err(format!("invalid package path {name:?}: {why}"));
        }
    }
    Ok(())
}

fn hmod_content_path(name: &str) -> Result<(), String> {
    let mut parts = name.split('/');
    if !matches!(parts.next(), Some("assets" | "data")) {
        return Err(format!("{name:?} is not a plain assets/ or data/ path"));
    }
    let mut count = 0usize;
    for part in parts {
        count += 1;
        let chars_ok = part
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b));
        if part.is_empty() || part.ends_with('.') || !chars_ok {
            return Err(format!("{name:?} is not a plain assets/ or data/ path"));
        }
        if let Some(why) = hmod_part_problem(part) {
            return Err(format!("{name:?}: {why}"));
        }
    }
    if count < 2 {
        return Err(format!("{name:?} is not a plain assets/ or data/ path"));
    }
    Ok(())
}

fn hmod_namespace_allowed(name: &str, id: &str, namespaces: &[String]) -> bool {
    let mut parts = name.splitn(3, '/');
    let (top, ns, rest) = (
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
    );
    let owned = ns == id || namespaces.iter().any(|n| n == ns);
    let shared_tag = top == "data" && matches!(ns, "minecraft" | "c") && rest.starts_with("tags/");
    let atlas = top == "assets" && ns == "minecraft" && rest.starts_with("atlases/") && rest.ends_with(".json");
    let item_def = top == "assets"
        && ns == "minecraft"
        && rest
            .strip_prefix("items/")
            .and_then(|f| f.strip_suffix(".json"))
            .is_some_and(|item| {
                !item.is_empty()
                    && item
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            });
    let villager = top == "data"
        && ns == "horizon"
        && rest
            .strip_prefix("tags/block/villager_secondary_poi/")
            .and_then(|f| f.strip_suffix(".json"))
            .is_some_and(|job| {
                !job.is_empty()
                    && job
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            });
    let golem = top == "data" && ns == "horizon" && rest == "tags/block/golem_heads.json";
    owned || shared_tag || atlas || item_def || villager || golem
}

fn hmod_executable(name: &str, header: &[u8]) -> bool {
    let extension = name
        .rsplit(['/', '\\'])
        .next()
        .and_then(|n| n.rsplit_once('.'))
        .map(|(_, ext)| ext);
    let by_ext = extension.is_some_and(|ext| {
        [
            "wasm", "exe", "dll", "so", "dylib", "class", "jar", "com", "bat", "cmd", "ps1",
        ]
        .iter()
        .any(|kind| ext.eq_ignore_ascii_case(kind))
    });
    let by_magic = matches!(
        header.get(..4),
        Some(
            b"\0asm"
                | b"\x7fELF"
                | b"\xfe\xed\xfa\xce"
                | b"\xce\xfa\xed\xfe"
                | b"\xfe\xed\xfa\xcf"
                | b"\xcf\xfa\xed\xfe"
                | b"\xca\xfe\xba\xbe"
                | b"\xbe\xba\xfe\xca"
        )
    ) || header.starts_with(b"MZ")
        || (header.starts_with(b"#!") && header.get(2) != Some(&b'['));
    by_ext || by_magic
}

fn hmod_toml_string(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            '"' => out.push('"'),
            '\\' => out.push('\\'),
            other => out.push(other),
        }
    }
    Some(out)
}

fn hmod_toml_array(raw: &str) -> Option<Vec<String>> {
    let inner = raw.trim().strip_prefix('[')?.strip_suffix(']')?;
    let mut out = Vec::new();
    let mut chars = inner.chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_whitespace() || *c == ',') {
            chars.next();
        }
        let Some(c) = chars.peek().copied() else {
            break;
        };
        if c != '"' {
            return None;
        }
        let mut token = String::from("\"");
        chars.next();
        let mut escaped = false;
        loop {
            let ch = chars.next()?;
            token.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                break;
            }
        }
        out.push(hmod_toml_string(&token)?);
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        if chars.peek().is_some_and(|c| *c == ',') {
            chars.next();
        } else if chars.peek().is_some() {
            return None;
        }
    }
    Some(out)
}

fn hmod_manifest_basics(
    text: &str,
) -> Result<(String, String, Vec<String>, Vec<String>), String> {
    let mut id = None;
    let mut api = None;
    let mut capabilities = None;
    let mut namespaces = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        match key {
            "id" => id = hmod_toml_string(value),
            "api" => api = hmod_toml_string(value),
            "capabilities" => capabilities = hmod_toml_array(value),
            "namespaces" => namespaces = hmod_toml_array(value),
            _ => {}
        }
    }
    let id = id.ok_or("horizon-mod.toml has no string id")?;
    let api = api.ok_or("horizon-mod.toml has no string api")?;
    let capabilities = capabilities.unwrap_or_default();
    if api != "0.2" {
        return Err(format!("unsupported content API {api:?}; Horizon reads 0.2"));
    }
    if capabilities != ["registries"] {
        return Err("a content mod has capabilities = [\"registries\"]".into());
    }
    let namespaces = namespaces.unwrap_or_default();
    for (i, ns) in namespaces.iter().enumerate() {
        let chars_ok = (1..=64).contains(&ns.len())
            && ns
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b));
        if !chars_ok || ns.starts_with('.') || ns.ends_with('.') {
            return Err(format!("namespace {ns:?} is not a valid mod namespace"));
        }
        if HMOD_RESERVED_NAMESPACES.contains(&ns.as_str()) {
            return Err(format!("namespace {ns} is not a mod's to claim"));
        }
        if *ns == id || namespaces[..i].contains(ns) {
            return Err(format!("namespace {ns} is listed twice"));
        }
    }
    Ok((id, api, capabilities, namespaces))
}

fn validate_hmod(archive: &Path, mod_id: &str) -> Result<(), String> {
    let file = fs::File::open(archive).map_err(|e| format!("open {}: {e}", archive.display()))?;
    let mut zip =
        zip::ZipArchive::new(file).map_err(|e| format!("{} is not a readable .hmod: {e}", archive.display()))?;
    if zip.len() > HMOD_MAX_ENTRIES {
        return Err(format!("{} has too many entries", archive.display()));
    }
    let mut folded = std::collections::BTreeSet::new();
    let mut manifest = None;
    let mut total = 0u64;
    let mut entries: Vec<(String, bool)> = Vec::new();
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| format!("read .hmod entry {i}: {e}"))?;
        let raw = entry.name().to_string();
        let is_dir = entry.is_dir() || raw.ends_with('/');
        let name = raw.strip_suffix('/').unwrap_or(&raw).to_string();
        if name.is_empty() {
            return Err("invalid package path: empty entry name".into());
        }
        hmod_plain_path(&name)?;
        if !folded.insert(name.to_ascii_lowercase()) {
            return Err(format!("duplicate package path, ignoring case: {raw}"));
        }
        if HMOD_LEGACY_PATHS.contains(&name.split('/').next().unwrap_or("")) {
            return Err(format!("{name}: unsupported package path"));
        }
        let mode = entry.unix_mode().unwrap_or_default();
        if !matches!(mode & 0o170000, 0 | 0o100000) || mode & 0o111 != 0 {
            return Err(format!("{name}: executable or unsupported file type in .hmod"));
        }
        if is_dir {
            entries.push((name, true));
            continue;
        }
        if entry.size() > HMOD_MANIFEST_LIMIT {
            return Err(format!("{name} exceeds the manifest size limit"));
        }
        total = total
            .checked_add(entry.size())
            .ok_or_else(|| "content too large".to_string())?;
        if total > HMOD_TOTAL_LIMIT {
            return Err("content exceeds its size limit".into());
        }
        if name.starts_with("assets/") || name.starts_with("data/") {
            hmod_content_path(&name)?;
            if entry.size() > HMOD_ENTRY_LIMIT {
                return Err(format!("{name} exceeds the content file size limit"));
            }
        }
        let mut header = [0u8; 4];
        let mut read = 0usize;
        while read < header.len() {
            match entry.read(&mut header[read..]) {
                Ok(0) => break,
                Ok(n) => read += n,
                Err(e) => return Err(format!("{name}: {e}")),
            }
        }
        if hmod_executable(&name, &header[..read]) {
            return Err(format!("{name}: executable content is not allowed in a .hmod"));
        }
        if name == HMOD_MANIFEST {
            let mut bytes = header[..read].to_vec();
            let remaining_cap = HMOD_MANIFEST_LIMIT.saturating_sub(read as u64) + 1;
            entry
                .take(remaining_cap)
                .read_to_end(&mut bytes)
                .map_err(|e| format!("{HMOD_MANIFEST}: {e}"))?;
            if bytes.len() as u64 > HMOD_MANIFEST_LIMIT {
                return Err(format!("{HMOD_MANIFEST} exceeds its size limit"));
            }
            let text = String::from_utf8(bytes)
                .map_err(|_| format!("{HMOD_MANIFEST} is not UTF-8"))?;
            manifest = Some(text);
        }
        entries.push((name, false));
    }
    let manifest = manifest.ok_or("archive has no horizon-mod.toml")?;
    let (id, _api, _caps, namespaces) = hmod_manifest_basics(&manifest)?;
    if id != mod_id {
        return Err(format!(
            "horizon-mod.toml id {id:?} does not match the requested mod id {mod_id:?}"
        ));
    }
    for (name, is_dir) in &entries {
        if *is_dir || name == HMOD_MANIFEST {
            continue;
        }
        if name.starts_with("assets/") || name.starts_with("data/") {
            if !hmod_namespace_allowed(name, &id, &namespaces) {
                return Err(format!(
                    "{name}: outside the mod's own namespaces and the shared vanilla files a content mod may add"
                ));
            }
        }
    }
    Ok(())
}

/// Installs a ported or built content mod archive as `horizon-mods/<mod_id>.hmod`,
/// validates it the way Horizon reads `.hmod` packages, removes any older carried
/// folder mod of the same id, and turns the mod on in `horizon-mods.txt`.
pub fn install_hmod(home: &Path, archive: &Path, mod_id: &str) -> Result<PathBuf, String> {
    let id_ok = (1..=64).contains(&mod_id.len())
        && mod_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if !id_ok
        || HMOD_RESERVED_NAMESPACES.contains(&mod_id)
        || hmod_reserved_device(mod_id)
    {
        return Err(format!("unexpected mod id {mod_id:?}"));
    }
    validate_hmod(archive, mod_id)?;
    let root = home.join(MODS_DIR);
    fs::create_dir_all(&root).map_err(|e| format!("mkdir {}: {e}", root.display()))?;
    let dest = root.join(format!("{mod_id}.hmod"));
    let staging = root.join(format!(".{mod_id}.hmod.pyre-new"));
    if staging.exists() {
        let _ = fs::remove_file(&staging);
    }
    fs::copy(archive, &staging)
        .map_err(|e| format!("stage {}: {e}", staging.display()))?;
    if dest.exists() {
        fs::remove_file(&dest).map_err(|e| format!("replace {}: {e}", dest.display()))?;
    }
    if let Err(e) = fs::rename(&staging, &dest) {
        let _ = fs::remove_file(&staging);
        return Err(format!("rename {}: {e}", dest.display()));
    }
    let legacy = root.join(mod_id);
    if legacy.is_dir() {
        let _ = fs::remove_dir_all(&legacy);
    }
    set_mod_enabled(home, mod_id, true)?;
    Ok(dest)
}

#[allow(dead_code)]
pub fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("mkdir {}: {e}", to.display()))?;
    for e in fs::read_dir(from)
        .map_err(|e| format!("read {}: {e}", from.display()))?
        .flatten()
    {
        let name = e.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let src = e.path();
        let dst = to.join(&name);
        if src.is_dir() {
            copy_dir(&src, &dst)?;
        } else if src.is_file() {
            fs::copy(&src, &dst).map_err(|e| format!("copy {}: {e}", src.display()))?;
        }
    }
    Ok(())
}

/// Horizon content mods installed in `home` for the Mods page: `.hmod` files
/// and carried folder mods (shown with a trailing `/`).
pub fn list_installed(home: &Path, kind: &str) -> Vec<String> {
    let dir = home.join(folder_for_kind(kind));
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(&dir) else {
        return out;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let path = e.path();
        if path.is_file() {
            let lower = name.to_lowercase();
            let ok = match kind {
                "mod" => lower.ends_with(".hmod"),
                "resourcepack" => lower.ends_with(".zip"),
                _ => lower.ends_with(".hshader") || lower.ends_with(".zip"),
            };
            if ok {
                out.push(name);
            }
        } else if path.is_dir() && kind == "mod" && path.join("horizon-mod.toml").is_file() {
            out.push(format!("{name}/"));
        }
    }
    out.sort_by_key(|s| s.to_lowercase());
    out
}

/// Removes one entry listed by [`list_installed`]; `.hmod` files are also
/// switched off in `horizon-mods.txt`.
pub fn remove_installed(home: &Path, kind: &str, name: &str) -> Result<String, String> {
    let dir = home.join(folder_for_kind(kind));
    let (file_name, is_folder) = match name.strip_suffix('/') {
        Some(n) => (n, true),
        None => (name, false),
    };
    if !safe_file_name(file_name) {
        return Err("refusing an unexpected file name".into());
    }
    let path = dir.join(file_name);
    if is_folder {
        fs::remove_dir_all(&path).map_err(|e| format!("remove {}: {e}", path.display()))?;
    } else {
        fs::remove_file(&path).map_err(|e| format!("remove {}: {e}", path.display()))?;
        if kind == "mod" {
            if let Some(id) = file_name.strip_suffix(".hmod") {
                let _ = set_mod_enabled(home, id, false);
            }
        }
    }
    Ok(name.to_string())
}

// ---------------------------------------------------------------------------
// Registry cross-reference for mods that can't be ported
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct AltMatch {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub version: String,
    pub note: String,
}

fn norm_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn alt_of(index: &Index, p: &Project) -> AltMatch {
    let version = live_versions(index, p)
        .first()
        .map(|v| v.version.clone())
        .unwrap_or_default();
    let ver = if version.is_empty() {
        String::new()
    } else {
        format!(" {version}")
    };
    let note = match p.kind.as_str() {
        "native-mod" => format!(
            "The Horizon registry lists {} ({}) as a native mod{ver}. Native mods are compiled by the official Horizon launcher against its Mod SDK, so Pyre can't install this one — use the official launcher's mod browser for it, or look for a content-mod version.",
            p.id, p.name
        ),
        "mod" => format!(
            "The Horizon registry lists a content-mod port: {} ({}){ver}. Switch the source picker to the Horizon registry to install it.",
            p.name, p.id
        ),
        other => format!(
            "The Horizon registry lists {} ({}) as a {other}{ver}.",
            p.name, p.id
        ),
    };
    AltMatch {
        id: p.id.clone(),
        name: if p.name.is_empty() {
            p.id.clone()
        } else {
            p.name.clone()
        },
        kind: p.kind.clone(),
        version,
        note,
    }
}

/// Looks for a Horizon registry project matching one of `terms` (the Java
/// project's id/title): exact normalized id/name first, then partial id/name,
/// then mentions in summary/description.
pub fn find_alternative(index: &Index, terms: &[String]) -> Option<AltMatch> {
    let keys: Vec<String> = terms
        .iter()
        .map(|t| norm_key(t))
        .filter(|k| k.len() >= 4)
        .collect();
    if keys.is_empty() {
        return None;
    }
    let mut best: Option<(i64, &Project)> = None;
    for p in &index.projects {
        if index.project_revoked(&p.id) {
            continue;
        }
        let pid = norm_key(&p.id);
        let pname = norm_key(&p.name);
        let psummary = norm_key(&p.summary);
        let pdesc = norm_key(&p.description);
        let mut score = 0i64;
        for k in &keys {
            if pid == *k || pname == *k {
                score = score.max(100);
            } else if pid.contains(k.as_str()) || pname.contains(k.as_str()) {
                score = score.max(70);
            } else if k.len() >= 6 && k.contains(pid.as_str()) {
                score = score.max(55);
            } else if psummary.contains(k.as_str()) || pdesc.contains(k.as_str()) {
                score = score.max(30);
            }
        }
        if score > 0 && best.as_ref().map_or(true, |(s, _)| score > *s) {
            best = Some((score, p));
        }
    }
    best.map(|(_, p)| alt_of(index, p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_index() -> Index {
        let json = r#"{
          "schema": 1,
          "projects": [
            {"id":"alpha","kind":"mod","name":"Alpha Mod","summary":"adds alpha blocks","authors":["Ann"],"downloads":50,
             "versions":[{"version":"1.0.0","published":"2026-11-09","game":"26.3","api":"0.2",
               "file":{"name":"alpha.hmod","url":"https://github.com/horizon-rust/horizon-mods/releases/download/alpha-1.0.0/alpha.hmod","size":1234,"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}]},
            {"id":"beta","kind":"native-mod","name":"Beta Native","summary":"beta hud","authors":["Bob"],"downloads":900,
             "versions":[{"version":"0.1.0","published":"2026-11-20","game":"26.3","api":"native-1/x/y",
               "file":{"name":"beta.hmod","url":"https://github.com/horizon-rust/horizon-mods/releases/download/beta-0.1.0/beta.hmod","size":4321,"sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}]},
            {"id":"gamma","kind":"resourcepack","name":"Gamma Pack","summary":"textures","downloads":10,
             "versions":[{"version":"2.0.0","published":"2026-11-21","game":"26.3",
               "file":{"name":"gamma.zip","url":"https://github.com/horizon-rust/horizon-mods/releases/download/gamma-2.0.0/gamma.zip","size":99,"sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}]},
            {"id":"gone","kind":"mod","name":"Gone Mod","summary":"removed","downloads":5000,
             "versions":[{"version":"1.0.0","published":"2026-11-01","game":"26.3",
               "file":{"name":"gone.hmod","url":"https://github.com/horizon-rust/horizon-mods/releases/download/gone-1.0.0/gone.hmod","size":10,"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}]},
            {"id":"partial","kind":"mod","name":"Partial Mod","summary":"one bad build","downloads":20,
             "versions":[
               {"version":"1.0.0","published":"2026-11-01","game":"26.3","file":{"name":"partial.hmod","url":"https://github.com/horizon-rust/horizon-mods/releases/download/partial-1.0.0/partial.hmod","size":10,"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}},
               {"version":"1.1.0","published":"2026-11-02","game":"26.3","file":{"name":"partial.hmod","url":"https://github.com/horizon-rust/horizon-mods/releases/download/partial-1.1.0/partial.hmod","size":10,"sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}
             ]}
          ],
          "revoked": [
            {"id":"gone","reason":"taken down"},
            {"id":"partial","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","reason":"bad build"}
          ]
        }"#;
        parse_index(json.as_bytes()).expect("sample index parses")
    }

    #[test]
    fn parses_and_searches_by_kind() {
        let index = sample_index();
        let mods = search(&index, "", "mod", "26.3", 24);
        let ids: Vec<&str> = mods.iter().map(|h| h.id.as_str()).collect();
        assert!(ids.contains(&"alpha"));
        assert!(ids.contains(&"beta"));
        assert!(ids.contains(&"partial"));
        assert!(!ids.contains(&"gone"), "whole-project revoke hides it");
        assert!(mods.iter().all(|h| h.source == "Horizon"));
        assert_eq!(mods.iter().find(|h| h.id == "beta").unwrap().horizon_kind, "native-mod");

        let packs = search(&index, "", "resourcepack", "26.3", 24);
        let pack_ids: Vec<&str> = packs.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(pack_ids, vec!["gamma"]);

        let empty = search(&index, "textures", "resourcepack", "26.3", 24);
        assert_eq!(empty.len(), 1);
        let none = search(&index, "alpha", "resourcepack", "26.3", 24);
        assert!(none.is_empty());
    }

    #[test]
    fn sha_revokes_only_one_build() {
        let index = sample_index();
        let partial = index.projects.iter().find(|p| p.id == "partial").unwrap();
        let live = live_versions(&index, partial);
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].version, "1.1.0");
        assert!(index.project_revoked("gone"));
        assert!(!index.project_revoked("partial"));
    }

    #[test]
    fn version_listing_uses_fresh_cache_without_network() {
        let dir = std::env::temp_dir().join(format!("pyre-horizon-store-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(cache_file(&dir), r#"{"schema":1,"projects":[],"revoked":[]}"#).unwrap();
        // Re-write a real index into the cache so the fresh cache is used.
        let src = r#"{"schema":1,"projects":[{"id":"alpha","kind":"mod","name":"Alpha","versions":[{"version":"1.0.0","published":"2026-11-09","game":"26.3","file":{"name":"alpha.hmod","url":"https://github.com/horizon-rust/horizon-mods/releases/download/alpha-1.0.0/alpha.hmod","size":10,"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}},{"version":"1.1.0","published":"2026-12-01","game":"26.4","file":{"name":"alpha-1.1.hmod","url":"https://github.com/horizon-rust/horizon-mods/releases/download/alpha-1.1.0/alpha-1.1.hmod","size":10,"sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}]}],"revoked":[]}"#;
        fs::write(cache_file(&dir), src).unwrap();
        let agent = ureq::agent();
        let list = versions(&agent, &dir, "alpha", "26.3").unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "1.1.0");
        assert!(!list[0].compatible);
        assert_eq!(list[1].name, "1.0.0");
        assert!(list[1].compatible);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mods_list_keeps_other_lines_and_toggles() {
        let dir = std::env::temp_dir().join(format!("pyre-horizon-list-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let home = dir.join("home");
        fs::create_dir_all(&home).unwrap();
        fs::write(
            home.join(MODS_LIST),
            "mod.other:true\nfov:0.5\n",
        )
        .unwrap();
        set_mod_enabled(&home, "alpha", true).unwrap();
        let text = fs::read_to_string(home.join(MODS_LIST)).unwrap();
        assert_eq!(text, "mod.other:true\nfov:0.5\nmod.alpha:true\n");
        assert!(is_mod_enabled(&home, "alpha"));
        set_mod_enabled(&home, "alpha", false).unwrap();
        let text = fs::read_to_string(home.join(MODS_LIST)).unwrap();
        assert_eq!(text, "mod.other:true\nfov:0.5\n");
        assert!(!is_mod_enabled(&home, "alpha"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_urls_must_be_registry_release_assets() {
        assert!(check_file_url(
            "https://github.com/horizon-rust/horizon-mods/releases/download/alpha-1.0.0/alpha.hmod",
            "alpha.hmod"
        )
        .is_ok());
        assert!(check_file_url(
            "https://evil.example/alpha.hmod",
            "alpha.hmod"
        )
        .is_err());
        assert!(check_file_url(
            "https://github.com/horizon-rust/horizon-mods/releases/download/../../other/alpha.hmod",
            "alpha.hmod"
        )
        .is_err());
        assert!(check_file_url(
            "https://github.com/horizon-rust/horizon-mods/releases/download/alpha-1.0.0/other.hmod",
            "alpha.hmod"
        )
        .is_err());
    }

    #[test]
    fn matches_alternative_by_normalized_id() {
        let json = r#"{"schema":1,"projects":[{"id":"ukus_armor_hud","kind":"native-mod","name":"ukus_armor_hud","versions":[{"version":"1.0.0","published":"2026-11-19","game":"26.3","file":{"name":"ukus_armor_hud-1.0.0.hmod","url":"https://github.com/horizon-rust/horizon-mods/releases/download/ukus_armor_hud-1.0.0/ukus_armor_hud-1.0.0.hmod","size":9006,"sha256":"c2ef74551525acf702f1b712a0f59821558192fa2e1f2ccef8419e75a9dd27c4"}}]}],"revoked":[]}"#;
        let index = parse_index(json.as_bytes()).unwrap();
        let alt = find_alternative(&index, &["wF189hn9".into(), "uku's Armor HUD".into()])
            .expect("title normalizes to the registry id");
        assert_eq!(alt.id, "ukus_armor_hud");
        assert_eq!(alt.kind, "native-mod");
        assert_eq!(alt.version, "1.0.0");
        assert!(alt.note.contains("native mod"));
    }

    fn write_hmod(path: &Path, entries: &[(&str, &[u8], Option<u32>)]) {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for (name, bytes, mode) in entries {
            let opts = match mode {
                Some(m) => zip::write::SimpleFileOptions::default().unix_permissions(*m),
                None => zip::write::SimpleFileOptions::default(),
            };
            zip.start_file(*name, opts).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    const HMOD_TOML: &[u8] = b"id = \"ruby\"\nname = \"Ruby\"\nversion = \"1.0.0\"\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n";

    #[test]
    fn install_hmod_stages_replaces_and_enables() {
        let dir = std::env::temp_dir().join(format!("pyre-hmod-install-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let home = dir.join("home");
        let archive = dir.join("ruby.hmod");
        write_hmod(
            &archive,
            &[
                ("horizon-mod.toml", HMOD_TOML, Some(0o644)),
                ("assets/ruby/lang/en_us.json", b"{}", Some(0o644)),
                ("data/minecraft/tags/block/logs.json", b"{}", Some(0o644)),
                ("assets/minecraft/atlases/blocks.json", b"{}", Some(0o644)),
                ("assets/minecraft/items/stick.json", b"{}", Some(0o644)),
                ("data/horizon/tags/block/golem_heads.json", b"{}", Some(0o644)),
                ("data/horizon/tags/block/villager_secondary_poi/farmer.json", b"{}", Some(0o644)),
            ],
        );
        // An older carried folder mod of the same id is removed by the install.
        let legacy = home.join(MODS_DIR).join("ruby").join("assets");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("old.txt"), b"old").unwrap();
        let dest = install_hmod(&home, &archive, "ruby").unwrap();
        assert_eq!(dest, home.join(MODS_DIR).join("ruby.hmod"));
        assert!(dest.is_file());
        assert!(!home.join(MODS_DIR).join("ruby").exists());
        assert!(is_mod_enabled(&home, "ruby"));
        // Reinstalling replaces the archive cleanly.
        let next = dir.join("ruby2.hmod");
        write_hmod(
            &next,
            &[
                ("horizon-mod.toml", HMOD_TOML, Some(0o644)),
                ("assets/ruby/lang/en_us.json", b"{\"a\":1}", Some(0o644)),
            ],
        );
        install_hmod(&home, &next, "ruby").unwrap();
        let installed = fs::read(&dest).unwrap();
        assert_eq!(installed, fs::read(&next).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_hmod_rejects_bad_packages() {
        let dir = std::env::temp_dir().join(format!("pyre-hmod-reject-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let home = dir.join("home");
        let bad = |name: &str, entries: &[(&str, &[u8], Option<u32>)]| {
            let path = dir.join(format!("{name}.hmod"));
            write_hmod(&path, entries);
            install_hmod(&home, &path, "ruby").unwrap_err()
        };
        let wrong_id = bad(
            "id",
            &[("horizon-mod.toml", b"id = \"other\"\napi = \"0.2\"\ncapabilities = [\"registries\"]\n", Some(0o644))],
        );
        assert!(wrong_id.contains("does not match"), "{wrong_id}");
        let bad_api = bad(
            "api",
            &[("horizon-mod.toml", b"id = \"ruby\"\napi = \"0.1\"\ncapabilities = [\"registries\"]\n", Some(0o644))],
        );
        assert!(bad_api.contains("0.2"), "{bad_api}");
        let executable = bad(
            "exe",
            &[("horizon-mod.toml", HMOD_TOML, Some(0o644)), ("assets/ruby/run.sh", b"#!/bin/sh\n", Some(0o644))],
        );
        assert!(executable.contains("executable"), "{executable}");
        let dup_case = bad(
            "dup",
            &[
                ("horizon-mod.toml", HMOD_TOML, Some(0o644)),
                ("assets/ruby/a.json", b"{}", Some(0o644)),
                ("assets/ruby/A.json", b"{}", Some(0o644)),
            ],
        );
        assert!(dup_case.contains("duplicate"), "{dup_case}");
        let wrong_ns = bad(
            "ns",
            &[("horizon-mod.toml", HMOD_TOML, Some(0o644)), ("assets/other/a.json", b"{}", Some(0o644))],
        );
        assert!(wrong_ns.contains("outside"), "{wrong_ns}");
        let traversal = bad(
            "trav",
            &[("horizon-mod.toml", HMOD_TOML, Some(0o644)), ("assets/ruby/../evil.json", b"{}", Some(0o644))],
        );
        assert!(traversal.contains(".."), "{traversal}");
        let device = bad(
            "dev",
            &[("horizon-mod.toml", HMOD_TOML, Some(0o644)), ("assets/ruby/con.json", b"{}", Some(0o644))],
        );
        assert!(device.contains("device"), "{device}");
        assert!(install_hmod(&home, &dir.join("id.hmod"), "Bad-Id").is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
