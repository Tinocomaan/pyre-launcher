use crate::net::{describe_err, download_to};
use eframe::egui;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const MODRINTH_API: &str = "https://api.modrinth.com/v2";
pub const CF_API: &str = "https://api.curseforge.com/v1";

/// Biggest project icon accepted from a CDN, in bytes.
const ICON_LIMIT: u64 = 4 * 1024 * 1024;
/// Icons are scaled down to this many pixels on the long edge.
const ICON_MAX_DIM: u32 = 128;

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
    download_to(ctx.agent, &url, &dest, None, None)?;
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
}
