use crate::net::{describe_err, download_to};
use eframe::egui;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const MODRINTH_API: &str = "https://api.modrinth.com/v2";
pub const CF_API: &str = "https://api.curseforge.com/v1";

/// Biggest project icon accepted from a CDN, in bytes.
const ICON_LIMIT: u64 = 4 * 1024 * 1024;
/// Icons are scaled down to this many pixels on the long edge.
const ICON_MAX_DIM: u32 = 128;
/// Modrinth hash lookups are batched and bounded so one check never floods the API.
const MAX_UPDATE_HASHES_PER_REQUEST: usize = 60;
const MAX_UPDATE_BATCHES: usize = 4;
const MAX_CF_UPDATE_PROJECTS: usize = 40;

/// Persisted install metadata for one file, stored in `<instance>/.pyre/installed.json`.
/// Lets Pyre recognize manually copied Modrinth jars by SHA-512 and know the
/// source project/version of launcher-installed files.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledFile {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub version_id: String,
    #[serde(default)]
    pub version_name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub sha512: String,
}

/// One installed mod file with a newer compatible build available.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModUpdate {
    pub kind: String,
    pub file_name: String,
    pub title: String,
    pub source: String,
    pub project_id: String,
    pub current_version: String,
    pub latest_version_id: String,
    pub latest_version_name: String,
    pub latest_file_name: String,
    pub latest_channel: String,
    pub download_url: String,
    pub sha1: Option<String>,
}

pub fn index_file(instance_dir: &Path) -> PathBuf {
    instance_dir.join(".pyre").join("installed.json")
}

pub fn index_key(kind: &str, file_name: &str) -> String {
    format!("{kind}:{file_name}")
}

pub fn load_index(instance_dir: &Path) -> BTreeMap<String, InstalledFile> {
    fs::read_to_string(index_file(instance_dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_index(
    instance_dir: &Path,
    index: &BTreeMap<String, InstalledFile>,
) -> Result<(), String> {
    let path = index_file(instance_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(index).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    fs::rename(&tmp, &path).map_err(|e| format!("replace {}: {e}", path.display()))
}

pub fn record_installed(instance_dir: &Path, entry: &InstalledFile) -> Result<(), String> {
    let mut index = load_index(instance_dir);
    index.insert(index_key(&entry.kind, &entry.file_name), entry.clone());
    save_index(instance_dir, &index)
}

pub fn forget_installed(instance_dir: &Path, kind: &str, file_name: &str) -> Result<bool, String> {
    let mut index = load_index(instance_dir);
    if index.remove(&index_key(kind, file_name)).is_none() {
        return Ok(false);
    }
    save_index(instance_dir, &index)?;
    Ok(true)
}

pub fn sha512_file(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA512);
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Some(hex::encode(ctx.finish().as_ref()))
}

#[derive(Clone, Debug)]
pub struct CfFile {
    pub id: u64,
    pub display_name: String,
    pub file_name: String,
    pub download_url: Option<String>,
    pub game_versions: Vec<String>,
    /// 1 = release, 2 = beta, 3 = alpha.
    pub release_type: u32,
    pub file_date: String,
    pub downloads: u64,
    /// SHA-1 reported by CurseForge, when present.
    pub sha1: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ModHit {
    pub source: String,
    pub id: String,
    pub title: String,
    pub author: String,
    pub description: String,
    pub downloads: u64,
    pub project_type: String,
    /// Project icon URL (Modrinth `icon_url` / CurseForge logo), empty when none.
    pub icon_url: String,
    /// Horizon registry project kind (`mod`, `native-mod`, `resourcepack`, ...),
    /// empty for projects from other sources.
    pub horizon_kind: String,
}

/// One downloadable build of a project, as listed in the version chooser.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModVersion {
    /// Modrinth version id or CurseForge file id.
    pub id: String,
    /// Version number or display name.
    pub name: String,
    pub file_name: String,
    /// Minecraft versions this build supports.
    pub mc_versions: Vec<String>,
    /// Loaders this build supports (for mods: fabric, forge, ...).
    pub loaders: Vec<String>,
    /// "release", "beta" or "alpha".
    pub channel: String,
    pub downloads: u64,
    /// RFC 3339 publication time, or empty when unknown.
    pub date: String,
    /// Whether the build matches the selected Minecraft version and loader.
    pub compatible: bool,
    /// Horizon registry project kind, when this build comes from the Horizon registry.
    pub horizon_kind: Option<String>,
}

pub fn content_folder(kind: &str) -> &'static str {
    match kind {
        "resourcepack" => "resourcepacks",
        "shader" => "shaderpacks",
        _ => "mods",
    }
}

pub fn count_label(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

// ---------------------------------------------------------------------------
// Modrinth
// ---------------------------------------------------------------------------

pub fn search_modrinth(
    agent: &ureq::Agent,
    query: &str,
    kind: &str,
    mc_version: &str,
    loader: Option<&str>,
    limit: u32,
) -> Result<Vec<ModHit>, String> {
    let mut facets = vec![format!("[\"project_type:{kind}\"]")];
    if !mc_version.is_empty() {
        facets.push(format!("[\"versions:{mc_version}\"]"));
    }
    if let Some(l) = loader {
        facets.push(format!("[\"categories:{l}\"]"));
    }
    let facets_str = format!("[{}]", facets.join(","));
    let index = if query.trim().is_empty() {
        "downloads"
    } else {
        "relevance"
    };
    let limit_s = limit.to_string();
    let req = agent
        .get(&format!("{MODRINTH_API}/search"))
        .query("query", query)
        .query("facets", &facets_str)
        .query("index", index)
        .query("limit", &limit_s);
    let resp = req
        .call()
        .map_err(|e| format!("Modrinth search failed: {}", describe_err(&e)))?;
    let v: Value = resp.into_json().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    if let Some(hits) = v["hits"].as_array() {
        for h in hits {
            out.push(ModHit {
                source: "Modrinth".into(),
                id: h["project_id"]
                    .as_str()
                    .or_else(|| h["slug"].as_str())
                    .unwrap_or("")
                    .to_string(),
                title: h["title"].as_str().unwrap_or("?").to_string(),
                author: h["author"].as_str().unwrap_or("").to_string(),
                description: h["description"].as_str().unwrap_or("").to_string(),
                downloads: h["downloads"].as_u64().unwrap_or(0),
                project_type: kind.to_string(),
                icon_url: h["icon_url"].as_str().unwrap_or("").to_string(),
                horizon_kind: String::new(),
            });
        }
    }
    Ok(out)
}

#[derive(Deserialize, Debug, Clone, Default)]
struct MrVersion {
    #[serde(default)]
    id: String,
    #[serde(default)]
    project_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    version_number: String,
    #[serde(default)]
    version_type: String,
    #[serde(default)]
    date_published: String,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    loaders: Vec<String>,
    #[serde(default)]
    files: Vec<MrFile>,
    #[serde(default)]
    dependencies: Vec<MrDep>,
}

#[derive(Deserialize, Debug, Clone)]
struct MrFile {
    url: String,
    filename: String,
    #[serde(default)]
    primary: bool,
    #[serde(default)]
    hashes: HashMap<String, String>,
}

impl MrVersion {
    fn primary_file(&self) -> Option<&MrFile> {
        self.files
            .iter()
            .find(|f| f.primary)
            .or_else(|| self.files.first())
    }
}

/// Whether a build fits the selected Minecraft version and, for mods, the loader.
fn version_compatible(
    mc_version: &str,
    loader: Option<&str>,
    game_versions: &[String],
    loaders: &[String],
) -> bool {
    if mc_version.is_empty() {
        return true;
    }
    let mc_ok = game_versions
        .iter()
        .any(|g| g.eq_ignore_ascii_case(mc_version));
    let loader_ok = loader.map_or(true, |l| loaders.iter().any(|x| x.eq_ignore_ascii_case(l)));
    mc_ok && loader_ok
}

fn mr_mod_version(v: &MrVersion, mc_version: &str, loader: Option<&str>) -> ModVersion {
    let file = v.primary_file();
    let channel = match v.version_type.as_str() {
        "beta" => "beta",
        "alpha" => "alpha",
        _ => "release",
    };
    let name = if !v.version_number.is_empty() {
        v.version_number.clone()
    } else if !v.name.is_empty() {
        v.name.clone()
    } else {
        file.map(|f| f.filename.clone()).unwrap_or_default()
    };
    ModVersion {
        id: v.id.clone(),
        name,
        file_name: file.map(|f| f.filename.clone()).unwrap_or_default(),
        mc_versions: v.game_versions.clone(),
        loaders: v.loaders.clone(),
        channel: channel.to_string(),
        downloads: v.downloads,
        date: v.date_published.clone(),
        compatible: version_compatible(mc_version, loader, &v.game_versions, &v.loaders),
        horizon_kind: None,
    }
}

/// Builds of a Modrinth project that match `mc_version` (and `loader` for mods),
/// newest first. With an empty `mc_version` every build is returned.
pub fn modrinth_versions(
    agent: &ureq::Agent,
    project: &str,
    mc_version: &str,
    loader: Option<&str>,
) -> Result<Vec<ModVersion>, String> {
    let mut req = agent.get(&format!("{MODRINTH_API}/project/{project}/version"));
    if let Some(l) = loader {
        req = req.query("loaders", &format!("[\"{l}\"]"));
    }
    if !mc_version.is_empty() {
        req = req.query("game_versions", &format!("[\"{mc_version}\"]"));
    }
    let vers: Vec<MrVersion> = req
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(404, _) => "Modrinth has no versions for this project.".to_string(),
            other => format!("Modrinth versions failed: {}", describe_err(&other)),
        })?
        .into_json()
        .map_err(|e| e.to_string())?;
    let mut out: Vec<ModVersion> = vers
        .iter()
        .map(|v| mr_mod_version(v, mc_version, loader))
        .collect();
    // The API normally returns newest first; sort by the full timestamp anyway so a
    // chosen build and the recommendation never depend on response ordering.
    out.sort_by(|a, b| b.date.cmp(&a.date));
    Ok(out)
}

/// The build to preselect in the chooser: the newest release-channel build that
/// fits, else the newest compatible build, else the newest build listed. The list
/// is expected newest first.
pub fn recommended_version(versions: &[ModVersion]) -> Option<usize> {
    if versions.is_empty() {
        return None;
    }
    versions
        .iter()
        .position(|v| v.compatible && v.channel == "release")
        .or_else(|| versions.iter().position(|v| v.compatible))
        .or(Some(0))
}

#[derive(Deserialize, Debug, Clone)]
struct MrDep {
    #[serde(default)]
    version_id: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    dependency_type: String,
}

pub struct Ctx<'a> {
    pub agent: &'a ureq::Agent,
    pub instance_dir: &'a Path,
    pub mc_version: &'a str,
    pub loader: Option<&'a str>,
    pub kind: &'a str,
    pub log: &'a dyn Fn(String),
}

impl<'a> Ctx<'a> {
    fn nested(&'a self) -> Ctx<'a> {
        Ctx {
            agent: self.agent,
            instance_dir: self.instance_dir,
            mc_version: self.mc_version,
            loader: self.loader,
            kind: self.kind,
            log: self.log,
        }
    }
}

pub fn install_modrinth(ctx: &Ctx, project: &str) -> Result<usize, String> {
    let mut visited = HashSet::new();
    install_mr_project(ctx, project, 0, &mut visited)
}

/// Installs one specific Modrinth version (the build picked in the version chooser)
/// together with its required dependencies. Returns how many files were installed.
pub fn install_modrinth_version(ctx: &Ctx, version_id: &str) -> Result<usize, String> {
    let ver: MrVersion = ctx
        .agent
        .get(&format!("{MODRINTH_API}/version/{version_id}"))
        .call()
        .map_err(|e| format!("Modrinth version lookup failed: {}", describe_err(&e)))?
        .into_json()
        .map_err(|e| e.to_string())?;
    let mut visited = HashSet::new();
    visited.insert(version_id.to_string());
    let installed = install_mr_version(ctx, &ver, &mut visited, 0)?;
    Ok(installed + 1)
}

/// File name of a downloaded mod jar: last path segment only, ending in `.jar`.
fn safe_jar_name(name: &str) -> Result<String, String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("").trim();
    if base.is_empty() || base == "." || base == ".." || base.len() > 200 || base.contains('\0') {
        return Err("the project lists a jar without a usable file name".into());
    }
    Ok(if base.to_ascii_lowercase().ends_with(".jar") {
        base.to_string()
    } else {
        format!("{base}.jar")
    })
}

/// Downloads the primary jar of a Modrinth version into `dest_dir`, for porting to
/// Horizon. Returns the local path and the file name.
pub fn fetch_modrinth_jar(
    agent: &ureq::Agent,
    version_id: &str,
    dest_dir: &Path,
) -> Result<(PathBuf, String), String> {
    let ver: MrVersion = agent
        .get(&format!("{MODRINTH_API}/version/{version_id}"))
        .call()
        .map_err(|e| format!("Modrinth version lookup failed: {}", describe_err(&e)))?
        .into_json()
        .map_err(|e| e.to_string())?;
    let file = ver.primary_file().ok_or("This Modrinth version has no files.")?;
    if !file.url.starts_with("https://") {
        return Err("Modrinth listed a download that is not HTTPS.".into());
    }
    let name = safe_jar_name(&file.filename)?;
    fs::create_dir_all(dest_dir).map_err(|e| format!("mkdir {}: {e}", dest_dir.display()))?;
    let dest = dest_dir.join(&name);
    let sha = file.hashes.get("sha1").map(|s| s.as_str());
    download_to(agent, &file.url, &dest, sha, None)?;
    Ok((dest, name))
}

fn install_mr_project(
    ctx: &Ctx,
    project: &str,
    depth: u8,
    visited: &mut HashSet<String>,
) -> Result<usize, String> {
    if depth > 3 || !visited.insert(project.to_string()) {
        return Ok(0);
    }
    let mut req = ctx
        .agent
        .get(&format!("{MODRINTH_API}/project/{project}/version"));
    if let Some(l) = ctx.loader {
        req = req.query("loaders", &format!("[\"{l}\"]"));
    }
    if !ctx.mc_version.is_empty() {
        req = req.query("game_versions", &format!("[\"{}\"]", ctx.mc_version));
    }
    let mut vers: Vec<MrVersion> = req
        .call()
        .map_err(|e| format!("Modrinth versions failed: {}", describe_err(&e)))?
        .into_json()
        .map_err(|e| e.to_string())?;
    vers.sort_by(|a, b| b.date_published.cmp(&a.date_published));
    let ver = vers.first().ok_or_else(|| {
        format!(
            "No build of {project} for Minecraft {}{}.",
            ctx.mc_version,
            ctx.loader
                .map(|l| format!(" ({l})"))
                .unwrap_or_default()
        )
    })?;
    let installed = install_mr_version(ctx, ver, visited, depth)?;
    Ok(installed + 1)
}

fn install_mr_version(
    ctx: &Ctx,
    ver: &MrVersion,
    visited: &mut HashSet<String>,
    depth: u8,
) -> Result<usize, String> {
    let file = ver
        .files
        .iter()
        .find(|f| f.primary)
        .or_else(|| ver.files.first())
        .ok_or("version has no files")?;
    let dir = ctx.instance_dir.join(content_folder(ctx.kind));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = dir.join(&file.filename);
    let sha = file.hashes.get("sha1").map(|s| s.as_str());
    download_to(ctx.agent, &file.url, &dest, sha, None)?;
    let sha512 = file
        .hashes
        .get("sha512")
        .cloned()
        .filter(|s| !s.is_empty())
        .or_else(|| sha512_file(&dest))
        .unwrap_or_default();
    let entry = InstalledFile {
        kind: ctx.kind.to_string(),
        file_name: file.filename.clone(),
        source: "Modrinth".into(),
        project_id: ver.project_id.clone(),
        version_id: ver.id.clone(),
        version_name: if !ver.version_number.is_empty() {
            ver.version_number.clone()
        } else {
            ver.name.clone()
        },
        title: String::new(),
        channel: match ver.version_type.as_str() {
            "beta" | "alpha" => ver.version_type.clone(),
            _ => "release".into(),
        },
        sha512,
    };
    if let Err(e) = record_installed(ctx.instance_dir, &entry) {
        (ctx.log)(format!("[mods] metadata not saved for {}: {e}", file.filename));
    }
    (ctx.log)(format!("Installed {} ({})", file.filename, ver.version_number));
    let mut count = 0;
    if ctx.kind == "mod" && depth < 3 {
        for dep in &ver.dependencies {
            if dep.dependency_type != "required" {
                continue;
            }
            if let Some(vid) = &dep.version_id {
                if !visited.insert(vid.clone()) {
                    continue;
                }
                let fetched: Result<MrVersion, String> = ctx
                    .agent
                    .get(&format!("{MODRINTH_API}/version/{vid}"))
                    .call()
                    .map_err(|e| describe_err(&e))
                    .and_then(|r| r.into_json::<MrVersion>().map_err(|e| e.to_string()));
                if let Ok(v) = fetched {
                    let nested = ctx.nested();
                    count += install_mr_version(&nested, &v, visited, depth + 1)? + 1;
                }
            } else if let Some(pid) = &dep.project_id {
                let nested = ctx.nested();
                count += install_mr_project(&nested, pid, depth + 1, visited)?;
            }
        }
    }
    Ok(count)
}

/// Install every slug in `slugs`; a slug with no matching build is logged and
/// skipped so one missing version never sinks the whole bundle.
pub fn install_fps_pack(ctx: &Ctx, slugs: &[&str]) -> usize {
    let mut total = 0;
    for slug in slugs {
        match install_modrinth(ctx, slug) {
            Ok(n) => total += n,
            Err(e) => (ctx.log)(format!("Skipped {slug}: {e}")),
        }
    }
    total
}

// ---------------------------------------------------------------------------
// CurseForge (API key required; proxy-free, calls api.curseforge.com directly)
// ---------------------------------------------------------------------------

pub fn search_curseforge(
    agent: &ureq::Agent,
    api_key: &str,
    query: &str,
    class_id: u32,
    kind: &str,
    mc_version: &str,
    loader: Option<&str>,
    limit: u32,
) -> Result<Vec<ModHit>, String> {
    let key = api_key.trim();
    if key.is_empty() {
        return Err("Add your CurseForge API key in Settings to search CurseForge.".into());
    }
    let mut req = agent
        .get(&format!("{CF_API}/mods/search"))
        .set("x-api-key", key)
        .set("Accept", "application/json")
        .query("gameId", "432")
        .query("classId", &class_id.to_string())
        .query("sortField", "2")
        .query("sortOrder", "desc")
        .query("pageSize", &limit.to_string());
    if !query.trim().is_empty() {
        req = req.query("searchFilter", query.trim());
    }
    if !mc_version.is_empty() {
        req = req.query("gameVersion", mc_version);
    }
    if let Some(l) = loader {
        let t = if l == "fabric" { "4" } else { "1" };
        req = req.query("modLoaderType", t);
    }
    let resp = req.call().map_err(|e| match e {
        ureq::Error::Status(403, _) => "CurseForge rejected the API key (403).".to_string(),
        ureq::Error::Status(400, _) => "CurseForge did not accept the request (400).".to_string(),
        other => format!("CurseForge search failed: {}", describe_err(&other)),
    })?;
    let v: Value = resp.into_json().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    if let Some(arr) = v["data"].as_array() {
        for m in arr {
            out.push(ModHit {
                source: "CurseForge".into(),
                id: m["id"].as_u64().map(|n| n.to_string()).unwrap_or_default(),
                title: m["name"].as_str().unwrap_or("?").to_string(),
                author: m["authors"]
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(|a| a["name"].as_str())
                    .unwrap_or("")
                    .to_string(),
                description: m["summary"].as_str().unwrap_or("").to_string(),
                downloads: m["downloadCount"].as_f64().unwrap_or(0.0) as u64,
                project_type: kind.to_string(),
                icon_url: m["logo"]["thumbnailUrl"]
                    .as_str()
                    .or_else(|| m["logo"]["url"].as_str())
                    .unwrap_or("")
                    .to_string(),
                horizon_kind: String::new(),
            });
        }
    }
    Ok(out)
}

fn parse_cf_file(f: &Value) -> CfFile {
    CfFile {
        id: f["id"].as_u64().unwrap_or(0),
        display_name: f["displayName"].as_str().unwrap_or("").to_string(),
        file_name: f["fileName"].as_str().unwrap_or("download.jar").to_string(),
        download_url: f["downloadUrl"].as_str().map(String::from),
        game_versions: f["gameVersions"]
            .as_array()
            .map(|g| {
                g.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
        release_type: f["releaseType"].as_u64().unwrap_or(1) as u32,
        file_date: f["fileDate"].as_str().unwrap_or("").to_string(),
        downloads: f["downloadCount"].as_u64().unwrap_or(0),
        sha1: f["hashes"].as_array().and_then(|arr| {
            arr.iter()
                .find(|h| h["algo"].as_u64() == Some(1))
                .and_then(|h| h["value"].as_str())
                .map(String::from)
        }),
    }
}

fn parse_cf_files(value: &Value) -> Vec<CfFile> {
    value.as_array().map(|a| a.iter().map(parse_cf_file).collect()).unwrap_or_default()
}

/// CurseForge `gameVersions` mixes Minecraft versions with loader names
/// (`["26.4.1", "Fabric"]`). These are the loader entries.
fn is_loader_token(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    lower.starts_with("java ")
        || matches!(
            lower.as_str(),
            "fabric"
                | "forge"
                | "neoforge"
                | "quilt"
                | "rift"
                | "liteloader"
                | "cauldron"
                | "iris"
                | "optifine"
                | "optifabric"
                | "canvas"
                | "vanilla"
                | "minecraft"
                | "client"
                | "server"
                | "datapack"
        )
}

fn cf_mod_version(f: &CfFile, mc_version: &str, loader: Option<&str>) -> ModVersion {
    let loaders: Vec<String> = f
        .game_versions
        .iter()
        .filter(|g| is_loader_token(g))
        .cloned()
        .collect();
    let mc_versions: Vec<String> = f
        .game_versions
        .iter()
        .filter(|g| !is_loader_token(g))
        .cloned()
        .collect();
    let name = if !f.display_name.is_empty() {
        f.display_name.clone()
    } else {
        f.file_name.clone()
    };
    let compatible = version_compatible(mc_version, loader, &f.game_versions, &loaders);
    ModVersion {
        id: f.id.to_string(),
        name,
        file_name: f.file_name.clone(),
        mc_versions,
        loaders,
        channel: match f.release_type {
            2 => "beta",
            3 => "alpha",
            _ => "release",
        }
        .to_string(),
        downloads: f.downloads,
        date: f.file_date.clone(),
        compatible,
        horizon_kind: None,
    }
}

/// CurseForge files for `project_id` that match the selected Minecraft version and
/// loader, newest first. Requires the free API key.
pub fn curseforge_versions(
    agent: &ureq::Agent,
    api_key: &str,
    project_id: &str,
    kind: &str,
    mc_version: &str,
    loader: Option<&str>,
) -> Result<Vec<ModVersion>, String> {
    let key = api_key.trim();
    if key.is_empty() {
        return Err("Add your CurseForge API key in Settings to list versions.".into());
    }
    let mod_loader = if kind == "mod" { loader } else { None };
    let mut req = agent
        .get(&format!("{CF_API}/mods/{project_id}/files"))
        .set("x-api-key", key)
        .set("Accept", "application/json")
        .query("pageSize", "50");
    if !mc_version.is_empty() {
        req = req.query("gameVersion", mc_version);
    }
    if let Some(l) = mod_loader {
        let t = if l.eq_ignore_ascii_case("fabric") { "4" } else { "1" };
        req = req.query("modLoaderType", t);
    }
    let resp = req.call().map_err(|e| match e {
        ureq::Error::Status(403, _) => "CurseForge rejected the API key (403).".to_string(),
        other => format!("CurseForge versions failed: {}", describe_err(&other)),
    })?;
    let v: Value = resp.into_json().map_err(|e| e.to_string())?;
    let files = parse_cf_files(&v["data"]);
    let mut out: Vec<ModVersion> = files
        .iter()
        .map(|f| cf_mod_version(f, mc_version, mod_loader))
        .collect();
    out.sort_by(|a, b| b.date.cmp(&a.date));
    out.sort_by(|a, b| b.compatible.cmp(&a.compatible));
    Ok(out)
}

/// Installs a specific CurseForge file (the build picked in the version chooser).
pub fn install_curseforge_file(
    ctx: &Ctx,
    api_key: &str,
    project_id: &str,
    file_id: &str,
) -> Result<String, String> {
    let key = api_key.trim();
    if key.is_empty() {
        return Err("Add your CurseForge API key in Settings first.".into());
    }
    let resp = ctx
        .agent
        .get(&format!("{CF_API}/mods/{project_id}/files/{file_id}"))
        .set("x-api-key", key)
        .set("Accept", "application/json")
        .call()
        .map_err(|e| format!("CurseForge file lookup failed: {}", describe_err(&e)))?;
    let v: Value = resp.into_json().map_err(|e| e.to_string())?;
    let file = parse_cf_file(&v["data"]);
    if file.id == 0 {
        return Err("CurseForge sent a file we could not read.".into());
    }
    let url = cf_file_url(&file).ok_or("This CurseForge file has no public download URL.")?;
    let dir = ctx.instance_dir.join(content_folder(ctx.kind));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = dir.join(&file.file_name);
    download_to(ctx.agent, &url, &dest, file.sha1.as_deref(), None)?;
    let entry = InstalledFile {
        kind: ctx.kind.to_string(),
        file_name: file.file_name.clone(),
        source: "CurseForge".into(),
        project_id: project_id.to_string(),
        version_id: file.id.to_string(),
        version_name: if !file.display_name.is_empty() {
            file.display_name.clone()
        } else {
            file.file_name.clone()
        },
        title: String::new(),
        channel: match file.release_type {
            2 => "beta",
            3 => "alpha",
            _ => "release",
        }
        .to_string(),
        sha512: sha512_file(&dest).unwrap_or_default(),
    };
    if let Err(e) = record_installed(ctx.instance_dir, &entry) {
        (ctx.log)(format!("[mods] metadata not saved for {}: {e}", file.file_name));
    }
    (ctx.log)(format!("Installed {}", file.file_name));
    Ok(file.file_name.clone())
}

/// Downloads one CurseForge file into `dest_dir`, for porting to Horizon.
/// Returns the local path and the file name.
pub fn fetch_curseforge_jar(
    agent: &ureq::Agent,
    api_key: &str,
    project_id: &str,
    file_id: &str,
    dest_dir: &Path,
) -> Result<(PathBuf, String), String> {
    let key = api_key.trim();
    if key.is_empty() {
        return Err("Add your CurseForge API key in Settings first.".into());
    }
    let resp = agent
        .get(&format!("{CF_API}/mods/{project_id}/files/{file_id}"))
        .set("x-api-key", key)
        .set("Accept", "application/json")
        .call()
        .map_err(|e| format!("CurseForge file lookup failed: {}", describe_err(&e)))?;
    let v: Value = resp.into_json().map_err(|e| e.to_string())?;
    let file = parse_cf_file(&v["data"]);
    if file.id == 0 {
        return Err("CurseForge sent a file we could not read.".into());
    }
    let url = cf_file_url(&file).ok_or("This CurseForge file has no public download URL.")?;
    let name = safe_jar_name(&file.file_name)?;
    fs::create_dir_all(dest_dir).map_err(|e| format!("mkdir {}: {e}", dest_dir.display()))?;
    let dest = dest_dir.join(&name);
    download_to(agent, &url, &dest, None, None)?;
    Ok((dest, name))
}

pub fn cf_file_url(f: &CfFile) -> Option<String> {
    if let Some(u) = &f.download_url {
        if !u.is_empty() {
            return Some(u.clone());
        }
    }
    if f.id == 0 {
        return None;
    }
    let encoded: String = f
        .file_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-._~()".contains(c) {
                c.to_string()
            } else {
                let mut buf = [0u8; 4];
                c.encode_utf8(&mut buf)
                    .bytes()
                    .map(|b| format!("%{b:02X}"))
                    .collect()
            }
        })
        .collect();
    Some(format!(
        "https://edge.forgecdn.net/files/{}/{}/{}",
        f.id / 1000,
        f.id % 1000,
        encoded
    ))
}

// ---------------------------------------------------------------------------
// Installed mod update detection + in-place updates
// ---------------------------------------------------------------------------

fn modrinth_update_lookup(
    agent: &ureq::Agent,
    hashes: &[String],
    mc_version: &str,
    loader: Option<&str>,
) -> Result<HashMap<String, MrVersion>, String> {
    if hashes.is_empty() {
        return Ok(HashMap::new());
    }
    let loaders: Vec<&str> = loader.into_iter().collect();
    let game_versions: Vec<&str> = if mc_version.is_empty() {
        Vec::new()
    } else {
        vec![mc_version]
    };
    let body = json!({
        "hashes": hashes,
        "algorithm": "sha512",
        "loaders": loaders,
        "game_versions": game_versions,
        "version_types": ["release", "beta", "alpha"],
    });
    let resp = agent
        .post(&format!("{MODRINTH_API}/version_files/update"))
        .set("Accept", "application/json")
        .send_json(body)
        .map_err(|e| format!("Modrinth update check failed: {}", describe_err(&e)))?;
    resp.into_json::<HashMap<String, MrVersion>>()
        .map_err(|e| format!("Modrinth sent an update reply Pyre could not read: {e}"))
}

fn mod_update_from_mr(
    file_name: &str,
    current_hash: &str,
    entry: Option<&InstalledFile>,
    latest: &MrVersion,
) -> Option<ModUpdate> {
    let is_current = latest.files.iter().any(|f| {
        f.hashes
            .get("sha512")
            .map(|h| h.eq_ignore_ascii_case(current_hash))
            .unwrap_or(false)
    });
    if is_current {
        return None;
    }
    let file = latest.primary_file()?;
    if !file.url.starts_with("https://") {
        return None;
    }
    let title = entry
        .map(|e| e.title.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| file_name.to_string());
    let current_version = entry
        .map(|e| {
            if !e.version_name.is_empty() {
                e.version_name.clone()
            } else if !e.version_id.is_empty() {
                e.version_id.clone()
            } else {
                String::new()
            }
        })
        .unwrap_or_default();
    let project_id = entry
        .map(|e| e.project_id.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| latest.project_id.clone());
    let latest_version_name = if !latest.version_number.is_empty() {
        latest.version_number.clone()
    } else if !latest.name.is_empty() {
        latest.name.clone()
    } else {
        file.filename.clone()
    };
    Some(ModUpdate {
        kind: "mod".into(),
        file_name: file_name.to_string(),
        title,
        source: "Modrinth".into(),
        project_id,
        current_version,
        latest_version_id: latest.id.clone(),
        latest_version_name,
        latest_file_name: file.filename.clone(),
        latest_channel: match latest.version_type.as_str() {
            "beta" | "alpha" => latest.version_type.clone(),
            _ => "release".into(),
        },
        download_url: file.url.clone(),
        sha1: file.hashes.get("sha1").cloned(),
    })
}

fn cf_latest_compatible_file(
    agent: &ureq::Agent,
    api_key: &str,
    project_id: &str,
    mc_version: &str,
    loader: Option<&str>,
) -> Result<Option<CfFile>, String> {
    let key = api_key.trim();
    if key.is_empty() {
        return Ok(None);
    }
    let mut req = agent
        .get(&format!("{CF_API}/mods/{project_id}/files"))
        .set("x-api-key", key)
        .set("Accept", "application/json")
        .query("pageSize", "50");
    if !mc_version.is_empty() {
        req = req.query("gameVersion", mc_version);
    }
    if let Some(l) = loader {
        let t = if l.eq_ignore_ascii_case("fabric") { "4" } else { "1" };
        req = req.query("modLoaderType", t);
    }
    let resp = req.call().map_err(|e| match e {
        ureq::Error::Status(403, _) => "CurseForge rejected the API key (403).".to_string(),
        other => format!("CurseForge update check failed: {}", describe_err(&other)),
    })?;
    let v: Value = resp.into_json().map_err(|e| e.to_string())?;
    let mut files = parse_cf_files(&v["data"]);
    files.sort_by(|a, b| b.file_date.cmp(&a.file_date));
    Ok(files
        .into_iter()
        .find(|f| cf_mod_version(f, mc_version, loader).compatible))
}

fn cf_update_from_file(
    entry: &InstalledFile,
    file: &CfFile,
    file_name: &str,
) -> Option<ModUpdate> {
    if entry.version_id == file.id.to_string() {
        return None;
    }
    let url = cf_file_url(file)?;
    let title = if !entry.title.trim().is_empty() {
        entry.title.clone()
    } else if !file.display_name.is_empty() {
        file.display_name.clone()
    } else {
        file_name.to_string()
    };
    let latest_version_name = if !file.display_name.is_empty() {
        file.display_name.clone()
    } else {
        file.file_name.clone()
    };
    Some(ModUpdate {
        kind: "mod".into(),
        file_name: file_name.to_string(),
        title,
        source: "CurseForge".into(),
        project_id: entry.project_id.clone(),
        current_version: if !entry.version_name.is_empty() {
            entry.version_name.clone()
        } else {
            entry.version_id.clone()
        },
        latest_version_id: file.id.to_string(),
        latest_version_name,
        latest_file_name: file.file_name.clone(),
        latest_channel: match file.release_type {
            2 => "beta",
            3 => "alpha",
            _ => "release",
        }
        .to_string(),
        download_url: url,
        sha1: file.sha1.clone(),
    })
}

/// Checks installed mod jars in `instance_dir/mods` for newer compatible builds.
/// Modrinth-known jars (launcher-installed or manually copied) are matched by
/// SHA-512; CurseForge-installed jars use their stored project/file ids and the
/// configured API key. Never writes files.
pub fn scan_mod_updates(
    agent: &ureq::Agent,
    api_key: &str,
    instance_dir: &Path,
    mc_version: &str,
    loader: Option<&str>,
    log: &dyn Fn(String),
) -> Result<Vec<ModUpdate>, String> {
    let dir = instance_dir.join(content_folder("mod"));
    let files = list_installed(&dir, &[".jar"]);
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let index = load_index(instance_dir);
    let mut hashes: Vec<String> = Vec::new();
    let mut hash_to_file: HashMap<String, String> = HashMap::new();
    let mut cf_entries: Vec<(String, InstalledFile)> = Vec::new();

    for file_name in &files {
        let Some(hash) = sha512_file(&dir.join(file_name)) else {
            continue;
        };
        let key = index_key("mod", file_name);
        let entry = index.get(&key).filter(|e| {
            e.sha512.is_empty() || e.sha512.eq_ignore_ascii_case(&hash)
        });
        let indexed_hash = entry.is_some();
        if let Some(e) = entry {
            if e.source == "CurseForge" && !e.project_id.is_empty() {
                cf_entries.push((file_name.clone(), e.clone()));
                continue;
            }
        }
        // Modrinth entries and manual/legacy/changed jars are identified by hash.
        if indexed_hash && entry.map(|e| e.source != "Modrinth").unwrap_or(false) {
            continue;
        }
        if !hashes.iter().any(|h| h.eq_ignore_ascii_case(&hash)) {
            hashes.push(hash.clone());
        }
        hash_to_file.insert(hash.to_ascii_lowercase(), file_name.clone());
    }

    let mut updates: Vec<ModUpdate> = Vec::new();
    if !hashes.is_empty() {
        let total = hashes.len();
        for chunk in hashes
            .chunks(MAX_UPDATE_HASHES_PER_REQUEST)
            .take(MAX_UPDATE_BATCHES)
        {
            let latest_map = modrinth_update_lookup(agent, chunk, mc_version, loader)?;
            let latest_by_hash: HashMap<String, &MrVersion> = latest_map
                .iter()
                .map(|(k, v)| (k.to_ascii_lowercase(), v))
                .collect();
            for hash in chunk {
                let Some(latest) = latest_by_hash.get(&hash.to_ascii_lowercase()) else {
                    continue;
                };
                let Some(file_name) = hash_to_file.get(&hash.to_ascii_lowercase()) else {
                    continue;
                };
                let key = index_key("mod", file_name);
                let entry = index
                    .get(&key)
                    .filter(|e| e.sha512.is_empty() || e.sha512.eq_ignore_ascii_case(hash));
                if let Some(u) = mod_update_from_mr(file_name, hash, entry, latest) {
                    if entry.map_or(true, |e| e.version_id != u.latest_version_id) {
                        updates.push(u);
                    }
                }
            }
        }
        if total > MAX_UPDATE_HASHES_PER_REQUEST * MAX_UPDATE_BATCHES {
            log(format!(
                "[mods] update check covered the first {} of {} mods.",
                MAX_UPDATE_HASHES_PER_REQUEST * MAX_UPDATE_BATCHES,
                total
            ));
        }
    }

    let key = api_key.trim();
    if !cf_entries.is_empty() && !key.is_empty() {
        for (file_name, entry) in cf_entries.into_iter().take(MAX_CF_UPDATE_PROJECTS) {
            match cf_latest_compatible_file(agent, key, &entry.project_id, mc_version, loader) {
                Ok(Some(file)) => {
                    if let Some(u) = cf_update_from_file(&entry, &file, &file_name) {
                        updates.push(u);
                    }
                }
                Ok(None) => {}
                Err(e) => log(format!(
                    "[mods] CurseForge update check failed for {file_name}: {e}"
                )),
            }
        }
    }

    updates.sort_by(|a, b| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase()));
    Ok(updates)
}

/// Downloads and installs the newer build described by `upd`, atomically replaces
/// the old file (removing it when the file name changed) and refreshes the index.
pub fn apply_mod_update(
    agent: &ureq::Agent,
    instance_dir: &Path,
    upd: &ModUpdate,
    log: &dyn Fn(String),
) -> Result<String, String> {
    let dir = instance_dir.join(content_folder(&upd.kind));
    fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
    let new_name = safe_jar_name(&upd.latest_file_name)?;
    let stage = dir.join(format!(".pyre-update-{new_name}"));
    if stage.exists() {
        let _ = fs::remove_file(&stage);
    }
    if let Err(e) = download_to(agent, &upd.download_url, &stage, upd.sha1.as_deref(), None) {
        let _ = fs::remove_file(&stage);
        return Err(format!("Could not update {}: {e}", upd.file_name));
    }
    let dest = dir.join(&new_name);
    let backup = dir.join(format!(".pyre-old-{new_name}"));
    if backup.exists() {
        let _ = fs::remove_file(&backup);
    }
    let had_dest = dest.is_file();
    if had_dest {
        if let Err(e) = fs::rename(&dest, &backup) {
            let _ = fs::remove_file(&stage);
            return Err(format!("Could not replace {}: {e}", dest.display()));
        }
    }
    if let Err(e) = fs::rename(&stage, &dest) {
        if had_dest {
            let _ = fs::rename(&backup, &dest);
        }
        let _ = fs::remove_file(&stage);
        return Err(format!("Could not install {}: {e}", dest.display()));
    }
    if had_dest {
        let _ = fs::remove_file(&backup);
    }
    if new_name != upd.file_name {
        let old = dir.join(&upd.file_name);
        if old.is_file() {
            if let Err(e) = fs::remove_file(&old) {
                log(format!(
                    "[mods] old file {} could not be removed: {e}",
                    old.display()
                ));
            }
        }
    }
    let entry = InstalledFile {
        kind: upd.kind.clone(),
        file_name: new_name.clone(),
        source: upd.source.clone(),
        project_id: upd.project_id.clone(),
        version_id: upd.latest_version_id.clone(),
        version_name: upd.latest_version_name.clone(),
        title: if upd.title == upd.file_name {
            String::new()
        } else {
            upd.title.clone()
        },
        channel: upd.latest_channel.clone(),
        sha512: sha512_file(&dest).unwrap_or_default(),
    };
    let mut index = load_index(instance_dir);
    index.remove(&index_key(&upd.kind, &upd.file_name));
    index.insert(index_key(&upd.kind, &new_name), entry);
    if let Err(e) = save_index(instance_dir, &index) {
        log(format!("[mods] metadata not saved for {new_name}: {e}"));
    }
    Ok(format!(
        "Updated {} to {} ({new_name})",
        upd.title, upd.latest_version_name
    ))
}

/// Downloads and decodes a project icon into RGBA. Oversized icons are scaled down
/// so a grid of results stays light on texture memory.
pub fn fetch_icon(agent: &ureq::Agent, url: &str) -> Result<egui::ColorImage, String> {
    if !url.starts_with("https://") {
        return Err("icon URL is not HTTPS".into());
    }
    let resp = agent.get(url).call().map_err(|e| describe_err(&e))?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(ICON_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > ICON_LIMIT {
        return Err("icon is too large".into());
    }
    let img = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
    let img = if img.width() > ICON_MAX_DIM || img.height() > ICON_MAX_DIM {
        img.thumbnail(ICON_MAX_DIM, ICON_MAX_DIM)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width() as usize, rgba.height() as usize);
    Ok(egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba.into_raw()))
}

/// Local files in a content folder (mods / resourcepacks / shaderpacks).
pub fn list_installed(dir: &Path, exts: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            if !e.path().is_file() {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with(".pyre-") {
                continue;
            }
            let lower = name.to_lowercase();
            if exts.iter().any(|x| lower.ends_with(x)) {
                out.push(name);
            }
        }
    }
    out.sort_by_key(|s| s.to_lowercase());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ver(name: &str, channel: &str, compatible: bool) -> ModVersion {
        ModVersion {
            id: name.to_string(),
            name: name.to_string(),
            channel: channel.to_string(),
            compatible,
            ..Default::default()
        }
    }

    #[test]
    fn recommends_newest_compatible_release() {
        let list = vec![
            ver("newest-beta", "beta", true),
            ver("newer-release", "release", true),
            ver("older-release", "release", true),
        ];
        assert_eq!(recommended_version(&list), Some(1));
    }

    #[test]
    fn falls_back_when_no_release_fits() {
        let list = vec![
            ver("incompatible-release", "release", false),
            ver("compatible-beta", "beta", true),
            ver("compatible-alpha", "alpha", true),
        ];
        assert_eq!(recommended_version(&list), Some(1));
        let none_compatible = vec![ver("a", "alpha", false), ver("b", "beta", false)];
        assert_eq!(recommended_version(&none_compatible), Some(0));
        assert_eq!(recommended_version(&[]), None);
    }

    #[test]
    fn compatibility_checks_version_and_loader() {
        let mc = vec!["26.4".to_string(), "26.4.1".to_string()];
        let loaders = vec!["fabric".to_string()];
        assert!(version_compatible("26.4.1", Some("fabric"), &mc, &loaders));
        assert!(version_compatible("26.4.1", None, &mc, &loaders));
        assert!(!version_compatible("26.3", Some("fabric"), &mc, &loaders));
        assert!(!version_compatible("26.4.1", Some("forge"), &mc, &loaders));
        // An empty selection accepts any build.
        assert!(version_compatible("", Some("fabric"), &[], &[]));
    }

    #[test]
    fn reads_modrinth_version_json() {
        let v: MrVersion = serde_json::from_str(
            r#"{
                "id": "abc123",
                "version_number": "mc26.4-0.9.4-fabric",
                "version_type": "release",
                "date_published": "2026-12-08T17:00:48.347208Z",
                "downloads": 1200,
                "game_versions": ["26.4", "26.4.1"],
                "loaders": ["fabric"],
                "files": [
                    {"url": "https://cdn.modrinth.com/a.jar", "filename": "sodium-fabric-0.9.4+mc26.4.jar", "primary": true, "size": 10}
                ]
            }"#,
        )
        .unwrap();
        let mv = mr_mod_version(&v, "26.4.1", Some("fabric"));
        assert_eq!(mv.id, "abc123");
        assert_eq!(mv.name, "mc26.4-0.9.4-fabric");
        assert_eq!(mv.file_name, "sodium-fabric-0.9.4+mc26.4.jar");
        assert_eq!(mv.channel, "release");
        assert!(mv.compatible);
        assert!(!mr_mod_version(&v, "26.4.1", Some("forge")).compatible);
    }

    #[test]
    fn parses_curseforge_files_and_loaders() {
        let v: Value = serde_json::from_str(
            r#"[{
                "id": 5551234,
                "displayName": "Sodium 0.9.4",
                "fileName": "sodium-0.9.4.jar",
                "releaseType": 2,
                "fileDate": "2026-12-08T17:00:48Z",
                "downloadCount": 42,
                "downloadUrl": null,
                "gameVersions": ["26.4.1", "Fabric", "Java 21"]
            }]"#,
        )
        .unwrap();
        let files = parse_cf_files(&v);
        assert_eq!(files.len(), 1);
        let f = &files[0];
        let mv = cf_mod_version(f, "26.4.1", Some("fabric"));
        assert_eq!(mv.id, "5551234");
        assert_eq!(mv.name, "Sodium 0.9.4");
        assert_eq!(mv.channel, "beta");
        assert_eq!(mv.mc_versions, vec!["26.4.1".to_string()]);
        assert!(mv.loaders.iter().any(|l| l == "Fabric"));
        assert!(mv.compatible);
        assert!(!cf_mod_version(f, "26.3", Some("fabric")).compatible);
        assert!(!cf_mod_version(f, "26.4.1", Some("forge")).compatible);
        assert_eq!(
            cf_file_url(f).unwrap(),
            "https://edge.forgecdn.net/files/5551/234/sodium-0.9.4.jar"
        );
    }

    #[test]
    fn sha512_and_installed_index_round_trip() {
        let dir = std::env::temp_dir().join(format!("pyre-mods-index-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("sample.jar");
        fs::write(&jar, b"abc").unwrap();
        assert_eq!(
            sha512_file(&jar).unwrap(),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
        let entry = InstalledFile {
            kind: "mod".into(),
            file_name: "sample.jar".into(),
            source: "Modrinth".into(),
            project_id: "AANobbMI".into(),
            version_id: "ver1".into(),
            version_name: "1.0".into(),
            title: "Sodium".into(),
            channel: "release".into(),
            sha512: sha512_file(&jar).unwrap(),
        };
        record_installed(&dir, &entry).unwrap();
        let loaded = load_index(&dir);
        assert_eq!(loaded.get("mod:sample.jar"), Some(&entry));
        assert!(forget_installed(&dir, "mod", "sample.jar").unwrap());
        assert!(load_index(&dir).is_empty());
        assert!(!forget_installed(&dir, "mod", "sample.jar").unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn modrinth_update_detects_older_and_skips_current_hash() {
        let latest: MrVersion = serde_json::from_str(
            r#"{
                "id": "new-ver",
                "project_id": "AANobbMI",
                "name": "Sodium 0.9.4",
                "version_number": "0.9.4+mc26.4",
                "version_type": "release",
                "files": [
                    {
                        "url": "https://cdn.modrinth.com/new.jar",
                        "filename": "sodium-0.9.4.jar",
                        "primary": true,
                        "hashes": {
                            "sha1": "1111",
                            "sha512": "newhash"
                        }
                    }
                ]
            }"#,
        )
        .unwrap();
        let entry = InstalledFile {
            kind: "mod".into(),
            file_name: "sodium-0.9.3.jar".into(),
            source: "Modrinth".into(),
            project_id: "AANobbMI".into(),
            version_id: "old-ver".into(),
            version_name: "0.9.3+mc26.4".into(),
            title: "Sodium".into(),
            sha512: "oldhash".into(),
            ..Default::default()
        };
        assert!(mod_update_from_mr("sodium-0.9.3.jar", "newhash", Some(&entry), &latest).is_none());
        let upd = mod_update_from_mr("sodium-0.9.3.jar", "oldhash", Some(&entry), &latest).unwrap();
        assert_eq!(upd.file_name, "sodium-0.9.3.jar");
        assert_eq!(upd.title, "Sodium");
        assert_eq!(upd.latest_version_id, "new-ver");
        assert_eq!(upd.latest_file_name, "sodium-0.9.4.jar");
        assert_eq!(upd.download_url, "https://cdn.modrinth.com/new.jar");
        assert_eq!(upd.sha1.as_deref(), Some("1111"));
        // A manually copied jar with no metadata still maps to a Modrinth update.
        let manual = mod_update_from_mr("manual.jar", "manualhash", None, &latest).unwrap();
        assert_eq!(manual.project_id, "AANobbMI");
        assert_eq!(manual.title, "manual.jar");
        assert!(manual.current_version.is_empty());
        assert_eq!(manual.latest_version_name, "0.9.4+mc26.4");
    }

    #[test]
    fn apply_update_replaces_old_jar_and_refreshes_index() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let payload = b"new-mod-jar-bytes".to_vec();
        let expected_sha1 = {
            let mut h = sha1::Sha1::new();
            use sha1::Digest as _;
            h.update(&payload);
            hex::encode(h.finalize())
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let served = payload.clone();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    served.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&served);
            }
        });

        let dir = std::env::temp_dir().join(format!("pyre-mod-apply-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mods_dir = dir.join("mods");
        fs::create_dir_all(&mods_dir).unwrap();
        fs::write(mods_dir.join("old.jar"), b"old-mod-jar-bytes").unwrap();
        let old_entry = InstalledFile {
            kind: "mod".into(),
            file_name: "old.jar".into(),
            source: "Modrinth".into(),
            project_id: "AANobbMI".into(),
            version_id: "old-ver".into(),
            version_name: "0.9.3".into(),
            title: "Sodium".into(),
            channel: "release".into(),
            sha512: sha512_file(&mods_dir.join("old.jar")).unwrap(),
        };
        record_installed(&dir, &old_entry).unwrap();
        let upd = ModUpdate {
            kind: "mod".into(),
            file_name: "old.jar".into(),
            title: "Sodium".into(),
            source: "Modrinth".into(),
            project_id: "AANobbMI".into(),
            current_version: "0.9.3".into(),
            latest_version_id: "new-ver".into(),
            latest_version_name: "0.9.4".into(),
            latest_file_name: "new.jar".into(),
            latest_channel: "release".into(),
            download_url: format!("http://{addr}/new.jar"),
            sha1: Some(expected_sha1),
        };
        let agent = ureq::AgentBuilder::new().build();
        let logs = std::cell::RefCell::new(Vec::new());
        let log = |s: String| logs.borrow_mut().push(s);
        let msg = apply_mod_update(&agent, &dir, &upd, &log).unwrap();
        assert!(msg.contains("Sodium"));
        assert!(!mods_dir.join("old.jar").exists());
        assert_eq!(fs::read(mods_dir.join("new.jar")).unwrap(), payload);
        let index = load_index(&dir);
        assert!(!index.contains_key("mod:old.jar"));
        let entry = index.get("mod:new.jar").unwrap();
        assert_eq!(entry.version_id, "new-ver");
        assert_eq!(entry.sha512, sha512_file(&mods_dir.join("new.jar")).unwrap());
        assert_eq!(list_installed(&mods_dir, &[".jar"]), vec!["new.jar".to_string()]);
        // A leftover temp file from an interrupted update is ignored.
        fs::write(mods_dir.join(".pyre-update-stale.jar"), b"stale").unwrap();
        assert_eq!(list_installed(&mods_dir, &[".jar"]), vec!["new.jar".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn curseforge_update_detects_newer_file() {
        let file: CfFile = parse_cf_file(
            &serde_json::from_str::<Value>(
                r#"{
                    "id": 6000001,
                    "displayName": "Sodium 0.9.4",
                    "fileName": "sodium-0.9.4.jar",
                    "releaseType": 1,
                    "fileDate": "2026-12-08T17:00:48Z",
                    "downloadCount": 99,
                    "gameVersions": ["26.4.1", "Fabric"],
                    "hashes": [{"value": "abc123", "algo": 1}]
                }"#,
            )
            .unwrap(),
        );
        let entry = InstalledFile {
            kind: "mod".into(),
            file_name: "sodium-0.9.3.jar".into(),
            source: "CurseForge".into(),
            project_id: "394".into(),
            version_id: "6000000".into(),
            version_name: "Sodium 0.9.3".into(),
            title: "Sodium".into(),
            ..Default::default()
        };
        assert!(cf_update_from_file(&entry, &file, "sodium-0.9.3.jar").is_some());
        let same = InstalledFile {
            version_id: "6000001".into(),
            ..entry.clone()
        };
        assert!(cf_update_from_file(&same, &file, "sodium-0.9.3.jar").is_none());
        assert_eq!(file.sha1.as_deref(), Some("abc123"));
    }
}
