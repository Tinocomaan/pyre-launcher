//! Managed Fabric modpack instances.
//!
//! Supported inputs:
//! - Modrinth `.mrpack` (format 1): `modrinth.index.json` + `overrides/` + `client-overrides/`
//! - CurseForge pack zip: `manifest.json` + `<overrides>/`
//! - Local files with the same layouts (drag-and-drop or typed path)
//!
//! Each pack becomes its own instance under `<Pyre data>/instances/packs/<id>/`
//! with `mods/`, `resourcepacks/`, `shaderpacks/`, `saves/` and `pack.json`.
//! Packs must target Fabric; Forge/NeoForge/Quilt packs are rejected up front.

use crate::cf;
use crate::config::Paths;
use crate::mods::{ModHit, ModVersion, MODRINTH_API};
use crate::net::{describe_err, download_to, sha1_file};
use ring::digest::{Context as Sha512Ctx, SHA512};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use zip::ZipArchive;

const MAX_PACK_FILE: u64 = 512 * 1024 * 1024;
const MAX_EXTRACT_TOTAL: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct PackInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub version_id: String,
    pub mc_version: String,
    /// Fabric loader version the pack pins (e.g. "0.16.10").
    pub loader: String,
    #[serde(default)]
    pub installed_at: u64,
    #[serde(default)]
    pub file_count: usize,
}

fn default_overrides() -> String {
    "overrides".into()
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct MrIndex {
    #[serde(default)]
    pub format_version: u32,
    #[serde(default)]
    pub game: String,
    #[serde(default)]
    pub version_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub files: Vec<MrIndexFile>,
    #[serde(default)]
    pub dependencies: HashMap<String, String>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct MrIndexFile {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub hashes: HashMap<String, String>,
    #[serde(default)]
    pub env: Option<MrEnv>,
    #[serde(default)]
    pub downloads: Vec<String>,
    #[serde(default)]
    pub file_size: u64,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct MrEnv {
    #[serde(default)]
    pub client: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFile {
    pub path: String,
    pub url: String,
    pub sha1: Option<String>,
    pub sha512: Option<String>,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackPlan {
    pub name: String,
    pub version: String,
    pub mc_version: String,
    pub loader: String,
    pub files: Vec<PlannedFile>,
    pub skipped: usize,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct CfManifest {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub minecraft: CfMinecraft,
    #[serde(default)]
    pub files: Vec<CfManifestFile>,
    #[serde(default = "default_overrides")]
    pub overrides: String,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct CfMinecraft {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub mod_loaders: Vec<CfLoader>,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct CfLoader {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub primary: bool,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct CfManifestFile {
    #[serde(default, rename = "projectID", alias = "projectId")]
    pub project_id: u64,
    #[serde(default, rename = "fileID", alias = "fileId")]
    pub file_id: u64,
    #[serde(default = "default_true")]
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CfPlan {
    pub name: String,
    pub version: String,
    pub mc_version: String,
    pub loader: String,
    pub required: Vec<(u64, u64)>,
    pub optional: usize,
}

fn check_token(s: &str, what: &str) -> Result<(), String> {
    if s.is_empty() || s.len() > 60 {
        return Err(format!("The pack's {what} value is empty or too long."));
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
    {
        return Err(format!("The pack's {what} value '{s}' has unexpected characters."));
    }
    Ok(())
}

/// Relative path inside a pack instance: forward slashes, no traversal, no
/// absolute or drive-prefixed paths, and nothing Windows refuses to create.
pub fn safe_rel_path(raw: &str) -> Result<String, String> {
    let s = raw.trim().replace('\\', "/");
    if s.is_empty() || s.len() > 300 {
        return Err("A pack file path is empty or too long.".into());
    }
    if s.starts_with('/') || s.contains(':') || s.contains('\0') {
        return Err(format!(
            "Pack file path '{raw}' is absolute or has a drive prefix."
        ));
    }
    let mut parts = Vec::new();
    for comp in s.split('/') {
        if comp.is_empty() {
            continue;
        }
        if comp == "." || comp == ".." {
            return Err(format!(
                "Pack file path '{raw}' climbs out of the instance folder."
            ));
        }
        if comp
            .chars()
            .any(|c| (c as u32) < 0x20 || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
        {
            return Err(format!(
                "Pack file path '{raw}' has characters Windows rejects."
            ));
        }
        parts.push(comp);
    }
    if parts.is_empty() {
        return Err("A pack file path is empty.".into());
    }
    Ok(parts.join("/"))
}

/// Stable folder id from a pack name plus a seed (project/version or file hash).
pub fn make_pack_id(name: &str, seed: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 28 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    let base = if slug.is_empty() { "pack" } else { slug };
    let mut h = Sha1::new();
    h.update(seed.as_bytes());
    let hex = hex::encode(h.finalize());
    format!("{base}-{}", &hex[..8])
}

fn safe_token(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect()
}

pub fn valid_pack_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 72
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn packs_root(paths: &Paths) -> PathBuf {
    paths.instances().join("packs")
}

fn staging_dir(paths: &Paths, id: &str) -> PathBuf {
    packs_root(paths).join(format!(".staging-{id}"))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Installed modpacks, sorted by name.
pub fn list_packs(paths: &Paths) -> Vec<PackInfo> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(packs_root(paths)) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || !e.path().is_dir() {
                continue;
            }
            if let Ok(text) = fs::read_to_string(e.path().join("pack.json")) {
                if let Ok(info) = serde_json::from_str::<PackInfo>(&text) {
                    if valid_pack_id(&info.id) && info.id == name {
                        out.push(info);
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.id.cmp(&b.id))
    });
    out
}

pub fn load_pack(paths: &Paths, id: &str) -> Option<PackInfo> {
    let id = id.trim();
    if !valid_pack_id(id) {
        return None;
    }
    let text = fs::read_to_string(packs_root(paths).join(id).join("pack.json")).ok()?;
    let info: PackInfo = serde_json::from_str(&text).ok()?;
    (info.id == id).then_some(info)
}

pub fn delete_pack(paths: &Paths, id: &str) -> Result<String, String> {
    let id = id.trim();
    if !valid_pack_id(id) {
        return Err("That is not a valid modpack id.".into());
    }
    let dir = packs_root(paths).join(id);
    if !dir.exists() {
        return Err(format!("Modpack {id} is not installed."));
    }
    fs::remove_dir_all(&dir).map_err(|e| format!("remove {}: {e}", dir.display()))?;
    let _ = fs::remove_dir_all(staging_dir(paths, id));
    Ok(id.to_string())
}

fn plan_mrpack(index: &MrIndex) -> Result<PackPlan, String> {
    if !index.game.is_empty() && index.game != "minecraft" {
        return Err(format!(
            "This pack targets {} instead of Minecraft.",
            index.game
        ));
    }
    if index.format_version != 0 && index.format_version != 1 {
        return Err(format!(
            "Unsupported .mrpack format version {} (Pyre reads version 1).",
            index.format_version
        ));
    }
    let mc = index
        .dependencies
        .get("minecraft")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or("This .mrpack does not name a Minecraft version.")?;
    check_token(mc, "Minecraft version")?;
    let loader = match index
        .dependencies
        .get("fabric-loader")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        Some(l) => l,
        None => {
            let others: Vec<&str> = index
                .dependencies
                .keys()
                .filter(|k| matches!(k.as_str(), "forge" | "neoforge" | "quilt-loader"))
                .map(String::as_str)
                .collect();
            if others.is_empty() {
                return Err(
                    "This .mrpack has no fabric-loader dependency, so Pyre cannot launch it."
                        .into(),
                );
            }
            return Err(format!(
                "This pack is built for {} — Pyre's modpacks run on Fabric only.",
                others.join(", ")
            ));
        }
    };
    check_token(loader, "Fabric loader version")?;
    let mut files = Vec::new();
    let mut skipped = 0usize;
    for f in &index.files {
        if let Some(env) = &f.env {
            if env.client.eq_ignore_ascii_case("unsupported") {
                skipped += 1;
                continue;
            }
        }
        let path = safe_rel_path(&f.path)?;
        let url = f
            .downloads
            .iter()
            .find(|u| u.starts_with("https://"))
            .ok_or_else(|| format!("{path} has no HTTPS download URL in the pack index."))?
            .clone();
        if f.file_size > MAX_PACK_FILE {
            return Err(format!(
                "{path} is larger than Pyre's 512 MB per-file pack limit."
            ));
        }
        let sha1 = f
            .hashes
            .get("sha1")
            .filter(|s| s.len() == 40)
            .cloned();
        let sha512 = f
            .hashes
            .get("sha512")
            .filter(|s| s.len() == 128)
            .cloned();
        if sha1.is_none() && sha512.is_none() {
            return Err(format!("{path} has no SHA-1 or SHA-512 hash in the pack index."));
        }
        files.push(PlannedFile {
            path,
            url,
            sha1,
            sha512,
            size: f.file_size,
        });
    }
    Ok(PackPlan {
        name: index.name.trim().to_string(),
        version: index.version_id.trim().to_string(),
        mc_version: mc.to_string(),
        loader: loader.to_string(),
        files,
        skipped,
    })
}

fn plan_cf_manifest(m: &CfManifest) -> Result<CfPlan, String> {
    let mc = m.minecraft.version.trim();
    if mc.is_empty() {
        return Err("This CurseForge pack manifest does not name a Minecraft version.".into());
    }
    check_token(mc, "Minecraft version")?;
    let mut loader: Option<&str> = None;
    for l in &m.minecraft.mod_loaders {
        let id = l.id.trim();
        if let Some(rest) = id.strip_prefix("fabric-") {
            if !rest.is_empty() {
                loader = Some(rest);
                if l.primary {
                    break;
                }
            }
        }
    }
    let loader = match loader {
        Some(l) => l,
        None => {
            let others: Vec<String> = m
                .minecraft
                .mod_loaders
                .iter()
                .map(|l| l.id.split('-').next().unwrap_or("").to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if others.is_empty() {
                return Err("This CurseForge pack manifest does not name a mod loader.".into());
            }
            return Err(format!(
                "This pack is built for {} — Pyre's modpacks run on Fabric only.",
                others.join(", ")
            ));
        }
    };
    check_token(loader, "Fabric loader version")?;
    let mut required = Vec::new();
    let mut optional = 0usize;
    for f in &m.files {
        if f.project_id == 0 || f.file_id == 0 {
            continue;
        }
        if f.required {
            required.push((f.project_id, f.file_id));
        } else {
            optional += 1;
        }
    }
    Ok(CfPlan {
        name: m.name.trim().to_string(),
        version: m.version.trim().to_string(),
        mc_version: mc.to_string(),
        loader: loader.to_string(),
        required,
        optional,
    })
}

fn sha512_file(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut ctx = Sha512Ctx::new(&SHA512);
    let mut buf = vec![0u8; 128 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(hex::encode(ctx.finish().as_ref()))
}

fn extract_prefixes(
    archive: &mut ZipArchive<fs::File>,
    prefixes: &[String],
    dest: &Path,
) -> Result<usize, String> {
    let mut files = 0usize;
    let mut total = 0u64;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("read pack archive: {e}"))?;
        let raw_name = entry.name().replace('\\', "/");
        let mut rel: Option<String> = None;
        for p in prefixes {
            if let Some(rest) = raw_name.strip_prefix(p.as_str()) {
                if !rest.is_empty() {
                    rel = Some(rest.to_string());
                    break;
                }
            }
        }
        let Some(rel) = rel else {
            continue;
        };
        if entry.is_dir() {
            continue;
        }
        let rel = safe_rel_path(&rel)?;
        let size = entry.size();
        if total.saturating_add(size) > MAX_EXTRACT_TOTAL {
            return Err("The pack's override files exceed Pyre's 2 GB extraction limit.".into());
        }
        let out_path = dest.join(&rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
        let mut buf = Vec::with_capacity(size.min(1 << 20) as usize);
        entry
            .read_to_end(&mut buf)
            .map_err(|e| format!("read override {rel}: {e}"))?;
        fs::write(&out_path, &buf).map_err(|e| format!("write {}: {e}", out_path.display()))?;
        total += buf.len() as u64;
        files += 1;
    }
    Ok(files)
}

fn download_plan_files(
    agent: &ureq::Agent,
    plan: &PackPlan,
    staging: &Path,
    log: &dyn Fn(String),
    progress: &dyn Fn(f32),
) -> Result<usize, String> {
    let total = plan.files.len().max(1);
    let mut done = 0usize;
    for (i, f) in plan.files.iter().enumerate() {
        let dest = staging.join(&f.path);
        log(format!(
            "Downloading {}/{}: {}",
            i + 1,
            plan.files.len(),
            f.path
        ));
        let size_hint = if f.sha1.is_none() && f.size > 0 {
            Some(f.size)
        } else {
            None
        };
        download_to(agent, &f.url, &dest, f.sha1.as_deref(), size_hint)
            .map_err(|e| format!("{}: {e}", f.path))?;
        if let Some(want) = &f.sha512 {
            let got = sha512_file(&dest)?;
            if &got != want {
                let _ = fs::remove_file(&dest);
                return Err(format!("{} failed its SHA-512 check.", f.path));
            }
        }
        done += 1;
        progress(0.05 + 0.82 * (i as f32 + 1.0) / (total as f32));
    }
    Ok(done)
}

fn finalize_pack(paths: &Paths, id: &str, staging: &Path, info: &PackInfo) -> Result<(), String> {
    fs::create_dir_all(staging.join("mods")).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(info).map_err(|e| e.to_string())?;
    fs::write(staging.join("pack.json"), text).map_err(|e| e.to_string())?;
    let root = packs_root(paths);
    fs::create_dir_all(&root).map_err(|e| format!("create {}: {e}", root.display()))?;
    let target = root.join(id);
    let old = root.join(format!(".old-{id}"));
    if old.exists() {
        let _ = fs::remove_dir_all(&old);
    }
    if target.exists() {
        fs::rename(&target, &old).map_err(|e| format!("move old pack aside: {e}"))?;
    }
    match fs::rename(staging, &target) {
        Ok(()) => {
            let _ = fs::remove_dir_all(&old);
            Ok(())
        }
        Err(e) => {
            if old.exists() && !target.exists() {
                let _ = fs::rename(&old, &target);
            }
            Err(format!("activate pack folder: {e}"))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn install_mrpack_zip(
    agent: &ureq::Agent,
    paths: &Paths,
    zip_path: &Path,
    seed: &str,
    source: &str,
    project_id: &str,
    version_id: &str,
    fallback_name: Option<&str>,
    log: &dyn Fn(String),
    progress: &dyn Fn(f32),
) -> Result<PackInfo, String> {
    let file = fs::File::open(zip_path).map_err(|e| format!("open {}: {e}", zip_path.display()))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| format!("{} is not a readable zip: {e}", zip_path.display()))?;
    let mut index_text = String::new();
    {
        let mut entry = archive
            .by_name("modrinth.index.json")
            .map_err(|_| "This .mrpack has no modrinth.index.json at its root.".to_string())?;
        entry
            .read_to_string(&mut index_text)
            .map_err(|e| format!("read modrinth.index.json: {e}"))?;
    }
    let index: MrIndex = serde_json::from_str(&index_text)
        .map_err(|e| format!("modrinth.index.json is not valid: {e}"))?;
    let plan = plan_mrpack(&index)?;
    let name = if plan.name.is_empty() {
        fallback_name.unwrap_or("Modpack").to_string()
    } else {
        plan.name.clone()
    };
    let id = make_pack_id(&name, seed);
    let mut info = PackInfo {
        id: id.clone(),
        name: name.clone(),
        version: if plan.version.is_empty() {
            version_id.to_string()
        } else {
            plan.version.clone()
        },
        source: source.to_string(),
        project_id: project_id.to_string(),
        version_id: version_id.to_string(),
        mc_version: plan.mc_version.clone(),
        loader: plan.loader.clone(),
        installed_at: now_secs(),
        file_count: 0,
    };
    let staging = staging_dir(paths, &id);
    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    fs::create_dir_all(&staging).map_err(|e| format!("create staging folder: {e}"))?;
    progress(0.02);
    let outcome = (|| -> Result<PackInfo, String> {
        log(format!(
            "Installing {name} (Minecraft {}, Fabric loader {}) — {} file(s){}",
            plan.mc_version,
            plan.loader,
            plan.files.len(),
            if plan.skipped > 0 {
                format!(", {} server-only skipped", plan.skipped)
            } else {
                String::new()
            }
        ));
        info.file_count = download_plan_files(agent, &plan, &staging, log, progress)?;
        let overrides = extract_prefixes(
            &mut archive,
            &["overrides/".to_string(), "client-overrides/".to_string()],
            &staging,
        )?;
        log(format!("Applied {overrides} override file(s) from the pack."));
        for d in ["resourcepacks", "shaderpacks", "saves"] {
            let _ = fs::create_dir_all(staging.join(d));
        }
        progress(0.92);
        finalize_pack(paths, &id, &staging, &info)?;
        Ok(info)
    })();
    match outcome {
        Ok(info) => {
            progress(1.0);
            log(format!("Modpack {name} installed as instance packs/{id}."));
            Ok(info)
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            Err(e)
        }
    }
}

/// Installs a Modrinth modpack version by id.
pub fn install_modrinth_version(
    agent: &ureq::Agent,
    paths: &Paths,
    project_id: &str,
    version_id: &str,
    log: &dyn Fn(String),
    progress: &dyn Fn(f32),
) -> Result<PackInfo, String> {
    log(format!("Looking up Modrinth pack version {version_id}..."));
    let v: Value = agent
        .get(&format!("{MODRINTH_API}/version/{version_id}"))
        .call()
        .map_err(|e| format!("Modrinth version lookup failed: {}", describe_err(&e)))?
        .into_json()
        .map_err(|e| e.to_string())?;
    let files = v["files"]
        .as_array()
        .ok_or("Modrinth sent a pack version without files.")?;
    let file = files
        .iter()
        .find(|f| f["primary"].as_bool() == Some(true))
        .or_else(|| files.first())
        .ok_or("This Modrinth version has no pack file.")?;
    let url = file["url"]
        .as_str()
        .filter(|u| u.starts_with("https://"))
        .ok_or("Modrinth listed a non-HTTPS pack download.")?;
    let fname = file["filename"].as_str().unwrap_or("pack.mrpack");
    let safe = safe_token(fname).chars().rev().take(12).collect::<String>().chars().rev().collect::<String>();
    let safe = if safe.is_empty() {
        "pack.mrpack".to_string()
    } else {
        safe
    };
    let sha1 = file["hashes"]["sha1"]
        .as_str()
        .filter(|s| s.len() == 40);
    let cache = paths.cache_dir().join("packs");
    fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    let zip = cache.join(format!("mr-{}-{safe}", safe_token(version_id)));
    log(format!("Downloading {fname}..."));
    progress(0.01);
    download_to(agent, url, &zip, sha1, None)?;
    let seed = format!("Modrinth:{project_id}:{version_id}");
    install_mrpack_zip(
        agent,
        paths,
        &zip,
        &seed,
        "Modrinth",
        project_id,
        version_id,
        None,
        log,
        progress,
    )
}

#[allow(clippy::too_many_arguments)]
fn install_cf_zip(
    agent: &ureq::Agent,
    paths: &Paths,
    zip_path: &Path,
    seed: &str,
    source: &str,
    project_id: &str,
    version_id: &str,
    fallback_name: Option<&str>,
    log: &dyn Fn(String),
    progress: &dyn Fn(f32),
) -> Result<PackInfo, String> {
    let file = fs::File::open(zip_path).map_err(|e| format!("open {}: {e}", zip_path.display()))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| format!("{} is not a readable zip: {e}", zip_path.display()))?;
    let mut text = String::new();
    {
        let mut entry = archive
            .by_name("manifest.json")
            .map_err(|_| "This zip has no CurseForge manifest.json at its root.".to_string())?;
        entry
            .read_to_string(&mut text)
            .map_err(|e| format!("read manifest.json: {e}"))?;
    }
    let manifest: CfManifest = serde_json::from_str(&text)
        .map_err(|e| format!("manifest.json is not a CurseForge pack manifest: {e}"))?;
    let plan = plan_cf_manifest(&manifest)?;
    let name = if plan.name.is_empty() {
        fallback_name.unwrap_or("Modpack").to_string()
    } else {
        plan.name.clone()
    };
    let id = make_pack_id(&name, seed);
    let mut info = PackInfo {
        id: id.clone(),
        name: name.clone(),
        version: plan.version.clone(),
        source: source.to_string(),
        project_id: project_id.to_string(),
        version_id: version_id.to_string(),
        mc_version: plan.mc_version.clone(),
        loader: plan.loader.clone(),
        installed_at: now_secs(),
        file_count: 0,
    };
    let staging = staging_dir(paths, &id);
    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    fs::create_dir_all(&staging).map_err(|e| format!("create staging folder: {e}"))?;
    progress(0.02);
    let outcome = (|| -> Result<PackInfo, String> {
        log(format!(
            "Installing {name} (Minecraft {}, Fabric loader {}) — {} file(s), {} optional skipped",
            plan.mc_version,
            plan.loader,
            plan.required.len(),
            plan.optional
        ));
        let total = plan.required.len().max(1);
        let mut classes: HashMap<u64, u32> = HashMap::new();
        let mut count = 0usize;
        for (i, (pid, fid)) in plan.required.iter().enumerate() {
            let ps = pid.to_string();
            let fs_id = fid.to_string();
            let f = cf::file_info(agent, &ps, &fs_id)?;
            let url = cf::file_url(agent, &ps, &f)?;
            let fname = cf::safe_file_name(&f.file_name)?;
            let class_id = match classes.get(pid) {
                Some(c) => *c,
                None => {
                    let c = cf::project_class_id(agent, &ps).unwrap_or(6);
                    classes.insert(*pid, c);
                    c
                }
            };
            let folder = match class_id {
                12 => "resourcepacks",
                6552 => "shaderpacks",
                _ => "mods",
            };
            let dest = staging.join(folder).join(&fname);
            log(format!("Downloading {}/{}: {fname}", i + 1, plan.required.len()));
            download_to(agent, &url, &dest, f.sha1.as_deref(), None)
                .map_err(|e| format!("{fname}: {e}"))?;
            count += 1;
            progress(0.05 + 0.8 * (i as f32 + 1.0) / (total as f32));
        }
        let overrides = manifest.overrides.trim().replace('\\', "/");
        let overrides = overrides.trim_matches('/');
        let prefix = format!(
            "{}/",
            if overrides.is_empty() { "overrides" } else { overrides }
        );
        let extracted = extract_prefixes(&mut archive, &[prefix], &staging)?;
        log(format!("Applied {extracted} override file(s) from the pack."));
        for d in ["mods", "resourcepacks", "shaderpacks", "saves"] {
            let _ = fs::create_dir_all(staging.join(d));
        }
        info.file_count = count;
        progress(0.92);
        finalize_pack(paths, &id, &staging, &info)?;
        Ok(info)
    })();
    match outcome {
        Ok(info) => {
            progress(1.0);
            log(format!("Modpack {name} installed as instance packs/{id}."));
            Ok(info)
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            Err(e)
        }
    }
}

/// Installs a CurseForge modpack file (a `.zip` referenced by project + file id).
pub fn install_cf_version(
    agent: &ureq::Agent,
    paths: &Paths,
    project_id: &str,
    file_id: &str,
    log: &dyn Fn(String),
    progress: &dyn Fn(f32),
) -> Result<PackInfo, String> {
    log(format!("Looking up CurseForge pack file {file_id}..."));
    let f = cf::file_info(agent, project_id, file_id)?;
    let url = cf::file_url(agent, project_id, &f)?;
    let fname = cf::safe_file_name(&f.file_name).unwrap_or_else(|_| format!("pack-{file_id}.zip"));
    let lower = fname.to_ascii_lowercase();
    if !(lower.ends_with(".zip") || lower.ends_with(".mrpack")) {
        return Err(format!("{fname} is not a modpack archive."));
    }
    let cache = paths.cache_dir().join("packs");
    fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    let zip = cache.join(format!("cf-{}-{fname}", safe_token(project_id)));
    log(format!("Downloading {fname}..."));
    progress(0.01);
    download_to(agent, &url, &zip, f.sha1.as_deref(), None)?;
    let seed = format!("CurseForge:{project_id}:{file_id}");
    install_cf_zip(
        agent,
        paths,
        &zip,
        &seed,
        "CurseForge",
        project_id,
        file_id,
        None,
        log,
        progress,
    )
}

pub fn install_from_source(
    agent: &ureq::Agent,
    paths: &Paths,
    source: &str,
    project_id: &str,
    version_id: &str,
    log: &dyn Fn(String),
    progress: &dyn Fn(f32),
) -> Result<PackInfo, String> {
    if source == "Modrinth" {
        install_modrinth_version(agent, paths, project_id, version_id, log, progress)
    } else {
        install_cf_version(agent, paths, project_id, version_id, log, progress)
    }
}

/// Imports a local `.mrpack` or CurseForge modpack `.zip`.
pub fn import_file(
    agent: &ureq::Agent,
    paths: &Paths,
    path: &Path,
    log: &dyn Fn(String),
    progress: &dyn Fn(f32),
) -> Result<PackInfo, String> {
    if !path.is_file() {
        return Err(format!("{} is not a file.", path.display()));
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext != "mrpack" && ext != "zip" {
        return Err("Pick a Modrinth .mrpack or a CurseForge modpack .zip.".into());
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Modpack")
        .to_string();
    let seed = format!(
        "Local:{}",
        sha1_file(path).unwrap_or_else(|| format!(
            "{}:{}",
            path.display(),
            fs::metadata(path).map(|m| m.len()).unwrap_or(0)
        ))
    );
    let file = fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| format!("{} is not a readable zip: {e}", path.display()))?;
    let has_mrpack = archive.by_name("modrinth.index.json").is_ok();
    let has_cf = !has_mrpack && archive.by_name("manifest.json").is_ok();
    drop(archive);
    if has_mrpack {
        return install_mrpack_zip(
            agent,
            paths,
            path,
            &seed,
            "Local .mrpack",
            "",
            "",
            Some(&stem),
            log,
            progress,
        );
    }
    if has_cf {
        return install_cf_zip(
            agent,
            paths,
            path,
            &seed,
            "Local CurseForge zip",
            "",
            "",
            Some(&stem),
            log,
            progress,
        );
    }
    Err("That zip is neither a Modrinth .mrpack (no modrinth.index.json) nor a CurseForge pack (no manifest.json).".into())
}

/// Keyless CurseForge modpack search through the public mirror
/// (game 432 = Minecraft Java, class 4471 = Modpacks).
pub fn search_curseforge(
    agent: &ureq::Agent,
    query: &str,
    limit: u32,
) -> Result<Vec<ModHit>, String> {
    let mut path =
        format!("/mods/search?gameId=432&classId=4471&pageSize={limit}&sortField=2&sortOrder=desc");
    let q = query.trim();
    if !q.is_empty() {
        path.push_str(&format!("&searchFilter={}", cf::url_encode(q)));
    }
    let v = cf::get_json(agent, &path)?;
    let mut out = Vec::new();
    if let Some(arr) = v["data"].as_array() {
        for m in arr {
            let Some(id) = m["id"].as_u64() else {
                continue;
            };
            out.push(ModHit {
                source: "CurseForge".into(),
                id: id.to_string(),
                title: m["name"].as_str().unwrap_or("?").to_string(),
                author: m["authors"]
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(|a| a["name"].as_str())
                    .unwrap_or("")
                    .to_string(),
                description: m["summary"].as_str().unwrap_or("").to_string(),
                downloads: m["downloadCount"].as_u64().unwrap_or(0),
                project_type: "modpack".into(),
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

/// Modpack files for a CurseForge project through the mirror, newest first.
pub fn curseforge_versions(
    agent: &ureq::Agent,
    project_id: &str,
) -> Result<Vec<ModVersion>, String> {
    let v = cf::get_json(agent, &format!("/mods/{project_id}/files?pageSize=50"))?;
    let mut out = Vec::new();
    if let Some(arr) = v["data"].as_array() {
        for raw in arr {
            let f = cf::parse_file(raw);
            if f.id == 0 || f.file_name.is_empty() {
                continue;
            }
            let lname = f.file_name.to_ascii_lowercase();
            if !(lname.ends_with(".zip") || lname.ends_with(".mrpack")) {
                continue;
            }
            let name = if f.display_name.is_empty() {
                f.file_name.clone()
            } else {
                f.display_name.clone()
            };
            out.push(ModVersion {
                id: f.id.to_string(),
                name,
                file_name: f.file_name.clone(),
                mc_versions: f.game_versions.clone(),
                loaders: vec!["fabric".into()],
                channel: match f.release_type {
                    2 => "beta",
                    3 => "alpha",
                    _ => "release",
                }
                .into(),
                downloads: f.downloads,
                date: f.file_date.clone(),
                compatible: true,
                horizon_kind: None,
            });
        }
    }
    if out.is_empty() {
        return Err(format!(
            "CurseForge lists no modpack files for project {project_id}."
        ));
    }
    out.sort_by(|a, b| b.date.cmp(&a.date));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_relative_paths() {
        assert_eq!(safe_rel_path("mods/sodium.jar").unwrap(), "mods/sodium.jar");
        assert_eq!(safe_rel_path("overrides\\config\\a.toml").unwrap(), "overrides/config/a.toml");
        assert!(safe_rel_path("../escape.jar").is_err());
        assert!(safe_rel_path("mods/../../escape.jar").is_err());
        assert!(safe_rel_path("/abs/path.jar").is_err());
        assert!(safe_rel_path("C:/windows/system32/x.jar").is_err());
        assert!(safe_rel_path("mods/bad:name.jar").is_err());
        assert!(safe_rel_path("").is_err());
    }

    #[test]
    fn builds_stable_pack_ids() {
        let a = make_pack_id("Fabulously Optimized!", "Modrinth:abc:def");
        let b = make_pack_id("Fabulously Optimized!", "Modrinth:abc:def");
        let c = make_pack_id("Fabulously Optimized!", "Modrinth:abc:xyz");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(valid_pack_id(&a));
        assert!(a.starts_with("fabulously-optimized-"));
        assert!(valid_pack_id(&make_pack_id("!!!", "seed")));
    }

    #[test]
    fn plans_modrinth_index_and_skips_server_only_files() {
        let idx: MrIndex = serde_json::from_str(
            r#"{
                "formatVersion": 1,
                "game": "minecraft",
                "versionId": "1.2.0",
                "name": "Test Pack",
                "files": [
                    {
                        "path": "mods/sodium.jar",
                        "hashes": {"sha1": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "sha512": "bbbb"},
                        "env": {"client": "required", "server": "required"},
                        "downloads": ["https://cdn.modrinth.com/data/sodium.jar"],
                        "fileSize": 1234
                    },
                    {
                        "path": "mods/serveronly.jar",
                        "hashes": {"sha1": "cccccccccccccccccccccccccccccccccccccccc"},
                        "env": {"client": "unsupported", "server": "required"},
                        "downloads": ["https://cdn.modrinth.com/data/serveronly.jar"],
                        "fileSize": 99
                    }
                ],
                "dependencies": {"minecraft": "26.4.1", "fabric-loader": "0.16.10"}
            }"#,
        )
        .unwrap();
        let plan = plan_mrpack(&idx).unwrap();
        assert_eq!(plan.mc_version, "26.4.1");
        assert_eq!(plan.loader, "0.16.10");
        assert_eq!(plan.name, "Test Pack");
        assert_eq!(plan.files.len(), 1);
        assert_eq!(plan.files[0].path, "mods/sodium.jar");
        assert_eq!(plan.skipped, 1);
    }

    #[test]
    fn rejects_non_fabric_and_unsafe_modrinth_packs() {
        let base = |deps: &str, path: &str| {
            format!(
                r#"{{"formatVersion":1,"game":"minecraft","name":"X","files":[{{"path":"{path}","hashes":{{"sha1":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}},"downloads":["https://x/y.jar"],"fileSize":1}}],"dependencies":{deps}}}"#
            )
        };
        let forge: MrIndex = serde_json::from_str(&base(
            r#"{"minecraft":"1.21.1","forge":"47.0.0"}"#,
            "mods/a.jar",
        ))
        .unwrap();
        let err = plan_mrpack(&forge).unwrap_err();
        assert!(err.contains("Fabric only"), "{err}");
        let traversal: MrIndex = serde_json::from_str(&base(
            r#"{"minecraft":"1.21.1","fabric-loader":"0.16.10"}"#,
            "../../evil.jar",
        ))
        .unwrap();
        assert!(plan_mrpack(&traversal).is_err());
        let no_hash: MrIndex = serde_json::from_str(
            r#"{"formatVersion":1,"game":"minecraft","name":"X","files":[{"path":"mods/a.jar","hashes":{},"downloads":["https://x/y.jar"]}],"dependencies":{"minecraft":"1.21.1","fabric-loader":"0.16.10"}}"#,
        )
        .unwrap();
        assert!(plan_mrpack(&no_hash).is_err());
    }

    #[test]
    fn plans_curseforge_manifest() {
        let m: CfManifest = serde_json::from_str(
            r#"{
                "minecraft": {
                    "version": "1.21.1",
                    "modLoaders": [{"id": "fabric-0.16.10", "primary": true}]
                },
                "manifestType": "minecraftModpack",
                "manifestVersion": 1,
                "name": "CF Pack",
                "version": "2.0",
                "author": "Someone",
                "files": [
                    {"projectID": 111, "fileID": 222, "required": true},
                    {"projectID": 333, "fileID": 444, "required": false}
                ],
                "overrides": "overrides"
            }"#,
        )
        .unwrap();
        let plan = plan_cf_manifest(&m).unwrap();
        assert_eq!(plan.mc_version, "1.21.1");
        assert_eq!(plan.loader, "0.16.10");
        assert_eq!(plan.required, vec![(111, 222)]);
        assert_eq!(plan.optional, 1);

        let forge: CfManifest = serde_json::from_str(
            r#"{"minecraft":{"version":"1.21.1","modLoaders":[{"id":"neoforge-21.1.0","primary":true}]},"name":"F","files":[]}"#,
        )
        .unwrap();
        assert!(plan_cf_manifest(&forge).unwrap_err().contains("Fabric only"));
    }
}
