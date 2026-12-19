use crate::config::{Config, Paths, Session};
use crate::net::{describe_err, download_to, parallel_download, Dl};
use crate::perf;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

pub const MANIFEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const RESOURCES_URL: &str = "https://resources.download.minecraft.net";
const MOJANG_LIBS: &str = "https://libraries.minecraft.net/";
const FABRIC_META: &str = "https://meta.fabricmc.net/v2";

#[derive(Deserialize, Debug, Clone)]
pub struct VersionManifest {
    #[allow(dead_code)]
    pub latest: Latest,
    pub versions: Vec<ManifestEntry>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Latest {
    #[allow(dead_code)]
    pub release: String,
    #[allow(dead_code)]
    pub snapshot: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct ManifestEntry {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub url: String,
}

/// Fetch the Mojang version manifest; falls back to the cached copy offline.
pub fn fetch_manifest(agent: &ureq::Agent, cache_dir: &Path) -> Result<VersionManifest, String> {
    let cache = cache_dir.join("version_manifest_v2.json");
    match agent.get(MANIFEST_URL).call() {
        Ok(resp) => {
            let text = resp.into_string().map_err(|e| e.to_string())?;
            let m: VersionManifest =
                serde_json::from_str(&text).map_err(|e| format!("manifest parse: {e}"))?;
            let _ = fs::create_dir_all(cache_dir);
            let _ = fs::write(&cache, &text);
            Ok(m)
        }
        Err(e) => {
            let text = fs::read_to_string(&cache)
                .map_err(|_| format!("version list failed: {}", describe_err(&e)))?;
            serde_json::from_str(&text).map_err(|e| format!("cached manifest parse: {e}"))
        }
    }
}

// ---------------------------------------------------------------------------
// Version JSON model
// ---------------------------------------------------------------------------

#[derive(Deserialize, Debug, Clone, Default)]
pub struct VersionJson {
    #[serde(default)]
    pub id: String,
    #[serde(rename = "mainClass", default)]
    pub main_class: Option<String>,
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    #[serde(rename = "inheritsFrom", default)]
    pub inherits_from: Option<String>,
    #[serde(default)]
    pub libraries: Vec<Library>,
    #[serde(default)]
    pub arguments: Option<Arguments>,
    #[serde(rename = "minecraftArguments", default)]
    pub minecraft_arguments: Option<String>,
    #[serde(rename = "assetIndex", default)]
    pub asset_index: Option<AssetIndexRef>,
    #[serde(default)]
    pub downloads: Option<Downloads>,
    #[serde(rename = "javaVersion", default)]
    pub java_version: Option<JavaVersion>,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct Arguments {
    #[serde(default)]
    pub game: Vec<Value>,
    #[serde(default)]
    pub jvm: Vec<Value>,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct AssetIndexRef {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub sha1: Option<String>,
    #[serde(default)]
    pub size: Option<u64>,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct Downloads {
    #[serde(default)]
    pub client: Option<Artifact>,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct JavaVersion {
    #[serde(rename = "majorVersion", default)]
    pub major_version: u32,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct Artifact {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub sha1: Option<String>,
    #[serde(default)]
    pub size: Option<u64>,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct LibDownloads {
    #[serde(default)]
    pub artifact: Option<Artifact>,
    #[serde(default)]
    pub classifiers: HashMap<String, Artifact>,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct Library {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub downloads: Option<LibDownloads>,
    #[serde(default)]
    pub natives: Option<HashMap<String, String>>,
    #[serde(default)]
    pub rules: Option<Vec<Rule>>,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct Rule {
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub os: Option<OsRule>,
    #[serde(default)]
    pub features: Option<HashMap<String, bool>>,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct OsRule {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub arch: Option<String>,
}

fn current_os() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "osx"
    } else {
        "linux"
    }
}

fn norm_arch(a: &str) -> &str {
    match a {
        "amd64" | "x64" | "x86_64" => "x86_64",
        "aarch64" | "arm64" => "aarch64",
        "x86" | "i386" | "i686" => "x86",
        other => other,
    }
}

fn rules_allow(rules: &Option<Vec<Rule>>, features: &HashMap<String, bool>) -> bool {
    let Some(rules) = rules else {
        return true;
    };
    if rules.is_empty() {
        return true;
    }
    let mut allow = false;
    for r in rules {
        let mut matched = true;
        if let Some(os) = &r.os {
            if let Some(n) = &os.name {
                if n != current_os() {
                    matched = false;
                }
            }
            if let Some(a) = &os.arch {
                if norm_arch(a) != norm_arch(std::env::consts::ARCH) {
                    matched = false;
                }
            }
        }
        if let Some(feats) = &r.features {
            for (k, v) in feats {
                if features.get(k).copied().unwrap_or(false) != *v {
                    matched = false;
                }
            }
        }
        if matched {
            allow = r.action == "allow";
        }
    }
    allow
}

/// Turn a rule-guarded argument entry into plain strings.
fn arg_strings(v: &Value, features: &HashMap<String, bool>) -> Vec<String> {
    match v {
        Value::String(s) => vec![s.clone()],
        Value::Object(map) => {
            if let Some(rules_val) = map.get("rules") {
                let rules: Vec<Rule> =
                    serde_json::from_value(rules_val.clone()).unwrap_or_default();
                if !rules_allow(&Some(rules), features) {
                    return Vec::new();
                }
            }
            match map.get("value") {
                Some(Value::String(s)) => vec![s.clone()],
                Some(Value::Array(arr)) => arr
                    .iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect(),
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, Default)]
pub struct MergedVersion {
    pub id: String,
    pub kind: String,
    pub main_class: String,
    pub libraries: Vec<Library>,
    pub jvm_args: Vec<Value>,
    pub game_args: Vec<Value>,
    pub legacy_args: Option<String>,
    pub asset_index: Option<AssetIndexRef>,
    pub client: Option<Artifact>,
    pub java_major: Option<u32>,
}

fn version_json_path(paths: &Paths, id: &str) -> PathBuf {
    paths.versions().join(id).join(format!("{id}.json"))
}

fn read_version_json(
    agent: &ureq::Agent,
    paths: &Paths,
    id: &str,
) -> Result<VersionJson, String> {
    let p = version_json_path(paths, id);
    if let Ok(text) = fs::read_to_string(&p) {
        if let Ok(v) = serde_json::from_str::<VersionJson>(&text) {
            return Ok(v);
        }
    }
    let manifest = fetch_manifest(agent, &paths.cache_dir())?;
    let entry = manifest
        .versions
        .iter()
        .find(|e| e.id == id)
        .ok_or_else(|| format!("Version {id} was not found in the Mojang manifest."))?;
    let text = agent
        .get(&entry.url)
        .call()
        .map_err(|e| format!("version json download failed: {}", describe_err(&e)))?
        .into_string()
        .map_err(|e| e.to_string())?;
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&p, &text).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| format!("version json parse: {e}"))
}

pub fn load_merged(
    agent: &ureq::Agent,
    paths: &Paths,
    id: &str,
    depth: u8,
) -> Result<MergedVersion, String> {
    if depth > 4 {
        return Err("Version inheritance is too deep.".into());
    }
    let v = read_version_json(agent, paths, id)?;
    if let Some(parent_id) = &v.inherits_from {
        let mut base = load_merged(agent, paths, parent_id, depth + 1)?;
        if !v.id.is_empty() {
            base.id = v.id.clone();
        }
        if let Some(mc) = &v.main_class {
            base.main_class = mc.clone();
        }
        if let Some(k) = &v.kind {
            base.kind = k.clone();
        }
        base.libraries.extend(v.libraries.clone());
        if let Some(args) = &v.arguments {
            base.jvm_args.extend(args.jvm.clone());
            base.game_args.extend(args.game.clone());
        }
        if v.arguments.is_none() && v.minecraft_arguments.is_some() {
            base.legacy_args = v.minecraft_arguments.clone();
        }
        if v.asset_index.is_some() {
            base.asset_index = v.asset_index.clone();
        }
        if let Some(client) = v.downloads.and_then(|d| d.client) {
            base.client = Some(client);
        }
        if let Some(jv) = v.java_version {
            base.java_major = Some(jv.major_version);
        }
        Ok(base)
    } else {
        Ok(MergedVersion {
            id: v.id.clone(),
            kind: v.kind.clone().unwrap_or_else(|| "release".into()),
            main_class: v.main_class.clone().unwrap_or_default(),
            libraries: v.libraries,
            jvm_args: v
                .arguments
                .as_ref()
                .map(|a| a.jvm.clone())
                .unwrap_or_default(),
            game_args: v
                .arguments
                .as_ref()
                .map(|a| a.game.clone())
                .unwrap_or_default(),
            legacy_args: v.minecraft_arguments,
            asset_index: v.asset_index,
            client: v.downloads.and_then(|d| d.client),
            java_major: v.java_version.map(|j| j.major_version),
        })
    }
}

/// Install (or reuse) the Fabric loader profile for a Minecraft version and
/// return the generated profile id.
pub fn ensure_fabric(
    agent: &ureq::Agent,
    paths: &Paths,
    mc_id: &str,
    log: &dyn Fn(String),
) -> Result<String, String> {
    let list_url = format!("{FABRIC_META}/versions/loader/{mc_id}");
    let list: Vec<Value> = agent
        .get(&list_url)
        .call()
        .map_err(|e| format!("Fabric Meta request failed: {}", describe_err(&e)))?
        .into_json()
        .map_err(|e| e.to_string())?;
    let loader = list
        .iter()
        .find(|v| v["loader"]["stable"].as_bool().unwrap_or(false))
        .or_else(|| list.first())
        .and_then(|v| v["loader"]["version"].as_str())
        .ok_or_else(|| format!("No Fabric loader build exists for Minecraft {mc_id}."))?
        .to_string();
    let profile_id = format!("fabric-loader-{loader}-{mc_id}");
    let path = version_json_path(paths, &profile_id);
    if !path.exists() {
        let url = format!("{FABRIC_META}/versions/loader/{mc_id}/{loader}/profile/json");
        let text = agent
            .get(&url)
            .call()
            .map_err(|e| format!("Fabric profile download failed: {}", describe_err(&e)))?
            .into_string()
            .map_err(|e| e.to_string())?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&path, text).map_err(|e| e.to_string())?;
        log(format!("Installed Fabric {loader} profile for {mc_id}."));
    }
    Ok(profile_id)
}

/// Installs a Fabric profile for an exact loader version, e.g. the one a modpack pins.
pub fn ensure_fabric_exact(
    agent: &ureq::Agent,
    paths: &Paths,
    mc_id: &str,
    loader: &str,
    log: &dyn Fn(String),
) -> Result<String, String> {
    let profile_id = format!("fabric-loader-{loader}-{mc_id}");
    let path = version_json_path(paths, &profile_id);
    if !path.exists() {
        let url = format!("{FABRIC_META}/versions/loader/{mc_id}/{loader}/profile/json");
        let text = agent
            .get(&url)
            .call()
            .map_err(|e| {
                format!(
                    "Fabric loader {loader} for Minecraft {mc_id} is not available from Fabric Meta: {}",
                    describe_err(&e)
                )
            })?
            .into_string()
            .map_err(|e| e.to_string())?;
        let v: Value = serde_json::from_str(&text)
            .map_err(|e| format!("Fabric profile for {loader} was not valid JSON: {e}"))?;
        if v["libraries"]
            .as_array()
            .map_or(true, |a| a.is_empty())
        {
            return Err(format!(
                "Fabric Meta returned an empty profile for loader {loader} / Minecraft {mc_id}."
            ));
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&path, text).map_err(|e| e.to_string())?;
        log(format!(
            "Installed Fabric {loader} profile for {mc_id} (modpack pin)."
        ));
    }
    Ok(profile_id)
}

// ---------------------------------------------------------------------------
// Java detection
// ---------------------------------------------------------------------------

pub fn java_major(path: &Path) -> Option<u32> {
    let out = Command::new(path).arg("-version").output().ok()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let line = text.lines().find(|l| l.contains("version \""))?;
    let start = line.find("version \"")? + 9;
    let rest = &line[start..];
    let end = rest.find('"')?;
    let ver = &rest[..end];
    let mut parts = ver.split('.');
    let first = parts.next()?;
    if first == "1" {
        parts.next()?.trim_end_matches(|c: char| !c.is_ascii_digit()).parse().ok()
    } else {
        first
            .trim_end_matches(|c: char| !c.is_ascii_digit())
            .parse()
            .ok()
    }
}

pub fn detect_java_candidates() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if p.is_file() && !out.contains(&p) {
            out.push(p);
        }
    };
    if let Ok(jh) = std::env::var("JAVA_HOME") {
        let base = PathBuf::from(jh);
        push(base.join("bin").join(if cfg!(windows) { "java.exe" } else { "java" }));
    }
    if cfg!(windows) {
        if let Ok(o) = Command::new("where").arg("java").output() {
            for line in String::from_utf8_lossy(&o.stdout).lines() {
                let p = PathBuf::from(line.trim());
                push(p);
            }
        }
        let mut roots: Vec<PathBuf> = Vec::new();
        for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            if let Ok(v) = std::env::var(var) {
                roots.push(PathBuf::from(&v));
                roots.push(PathBuf::from(&v).join("Programs"));
            }
        }
        let vendors = [
            "Java",
            "Eclipse Adoptium",
            "Eclipse Foundation",
            "AdoptOpenJDK",
            "Microsoft",
            "Zulu",
            "BellSoft",
            "Amazon Corretto",
            "Semeru",
            "OpenJDK",
            "JetBrains\\Runtime",
            "Amazon Corretto",
        ];
        for root in roots {
            for vendor in vendors {
                let dir = root.join(vendor);
                if let Ok(entries) = fs::read_dir(&dir) {
                    for e in entries.flatten() {
                        let p = e.path();
                        for cand in [
                            p.join("bin").join("java.exe"),
                            p.join("Contents").join("Home").join("bin").join("java.exe"),
                        ] {
                            push(cand);
                        }
                    }
                }
            }
        }
    } else if cfg!(target_os = "macos") {
        // macOS JDKs are app-style bundles: <name>.jdk/Contents/Home/bin/java.
        let mut bundles: Vec<PathBuf> = Vec::new();
        for dir in [
            "/Library/Java/JavaVirtualMachines",
            "/System/Library/Java/JavaVirtualMachines",
        ] {
            if let Ok(entries) = fs::read_dir(dir) {
                for e in entries.flatten() {
                    bundles.push(e.path());
                }
            }
        }
        if let Some(home) = dirs::home_dir() {
            for dir in [
                home.join("Library").join("Java").join("JavaVirtualMachines"),
                home.join(".jdks"),
                home.join(".gradle").join("jdks"),
            ] {
                if let Ok(entries) = fs::read_dir(dir) {
                    for e in entries.flatten() {
                        bundles.push(e.path());
                    }
                }
            }
            push(home
                .join(".sdkman")
                .join("candidates")
                .join("java")
                .join("current")
                .join("bin")
                .join("java"));
        }
        for bundle in bundles {
            push(bundle.join("Contents").join("Home").join("bin").join("java"));
            push(bundle.join("bin").join("java"));
        }
        // Homebrew installs versioned formulae such as openjdk@21 alongside `openjdk`.
        for prefix in ["/opt/homebrew/opt", "/usr/local/opt"] {
            if let Ok(entries) = fs::read_dir(prefix) {
                for e in entries.flatten() {
                    let name = e.file_name();
                    if name.to_string_lossy().starts_with("openjdk") {
                        push(e.path().join("bin").join("java"));
                    }
                }
            }
        }
        for bin in [
            "/opt/homebrew/bin/java",
            "/usr/local/bin/java",
            "/opt/homebrew/opt/openjdk/bin/java",
            "/usr/local/opt/openjdk/bin/java",
        ] {
            push(PathBuf::from(bin));
        }
        // `/usr/bin/java` is only a stub that offers to install a JDK, so it is skipped.
    } else {
        for dir in ["/usr/lib/jvm", "/usr/lib64/jvm", "/opt/java"] {
            if let Ok(entries) = fs::read_dir(dir) {
                for e in entries.flatten() {
                    push(e.path().join("bin").join("java"));
                }
            }
        }
    }
    out.sort_by(|a, b| b.cmp(a));
    out
}

/// Highest-major Java installation found on the machine.
pub fn detect_java() -> Option<(PathBuf, u32)> {
    let mut best: Option<(PathBuf, u32)> = None;
    for c in detect_java_candidates() {
        if let Some(major) = java_major(&c) {
            if best.as_ref().map_or(true, |(_, m)| major > *m) {
                best = Some((c, major));
            }
        }
    }
    best
}

fn resolve_java(cfg: &Config) -> Result<(PathBuf, Option<u32>), String> {
    let custom = cfg.java_path.trim();
    if !custom.is_empty() {
        let p = PathBuf::from(custom);
        if !p.is_file() {
            return Err(format!(
                "Configured Java path does not exist: {}. Fix it in Settings -> Game.",
                p.display()
            ));
        }
        let major = java_major(&p);
        return Ok((p, major));
    }
    match detect_java() {
        Some((p, m)) => Ok((p, Some(m))),
        None => {
            let java_name = if cfg!(windows) { "java.exe" } else { "java" };
            Err(format!(
                "No Java runtime found. Install a JDK (Temurin 21 is a safe pick for modern Minecraft) or point Pyre at {java_name} in Settings -> Game."
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// Launch pipeline
// ---------------------------------------------------------------------------

fn maven_path(name: &str) -> String {
    let (name, ext) = match name.split_once('@') {
        Some((n, e)) => (n, e),
        None => (name, "jar"),
    };
    let mut parts = name.split(':');
    let group = parts.next().unwrap_or("");
    let artifact = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("");
    let classifier = parts.next();
    let mut file = format!("{artifact}-{version}");
    if let Some(c) = classifier {
        if !c.is_empty() {
            file.push('-');
            file.push_str(c);
        }
    }
    format!(
        "{}/{}/{}/{}.{}",
        group.replace('.', "/"),
        artifact,
        version,
        file,
        ext
    )
}

fn classifier_of(name: &str) -> Option<String> {
    let parts: Vec<&str> = name.split(':').collect();
    if parts.len() >= 4 {
        Some(parts[3].split('@').next().unwrap_or(parts[3]).to_string())
    } else {
        None
    }
}

fn extract_natives(jar: &Path, out: &Path) -> io::Result<()> {
    let file = fs::File::open(jar)?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().replace('\\', "/");
        if name.starts_with("META-INF/") {
            continue;
        }
        let lower = name.to_lowercase();
        let is_lib = lower.ends_with(".dll")
            || lower.ends_with(".so")
            || lower.ends_with(".dylib")
            || lower.ends_with(".jnilib");
        if !is_lib {
            continue;
        }
        // Skip 32-bit and foreign-OS payloads when a jar carries several.
        if lower.contains("x86/") && !lower.contains("x64") && !lower.contains("x86_64") {
            continue;
        }
        if lower.contains("arm/") && !lower.contains("arm64") && !lower.contains("aarch64") {
            continue;
        }
        let foreign = if cfg!(windows) {
            lower.ends_with(".so") || lower.ends_with(".dylib") || lower.ends_with(".jnilib")
        } else if cfg!(target_os = "macos") {
            lower.ends_with(".dll") || lower.ends_with(".so")
        } else {
            false
        };
        if foreign {
            continue;
        }
        let file_name = name.rsplit('/').next().unwrap_or(&name);
        if file_name.is_empty() || file_name == "." || file_name == ".." {
            continue;
        }
        let dest = out.join(file_name);
        let mut f = fs::File::create(&dest)?;
        io::copy(&mut entry, &mut f)?;
    }
    Ok(())
}

fn hide_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

/// Full prepare-and-spawn for Java Edition / Fabric profiles.
/// Returns the spawned child plus the merged version id.
pub fn launch_java(
    agent: &ureq::Agent,
    paths: &Paths,
    cfg: &Config,
    session: &Session,
    version_id: &str,
    instance: &str,
    progress: &(dyn Fn(f32) + Sync),
    log: &(dyn Fn(String) + Sync),
) -> Result<(Child, String), String> {
    let merged = load_merged(agent, paths, version_id, 0)?;
    if merged.main_class.is_empty() {
        return Err(format!("Version {version_id} JSON has no mainClass."));
    }
    let instance_dir = paths.instance(instance);
    fs::create_dir_all(&instance_dir).map_err(|e| e.to_string())?;

    let need_java = merged.java_major.unwrap_or(8);
    let (java, have) = resolve_java(cfg)?;
    if let (Some(have), true) = (have, have.unwrap_or(0) < need_java) {
        return Err(format!(
            "Minecraft {} needs Java {need_java}+, but {} is Java {have}. Install a newer JDK or set the Java path in Settings -> Game.",
            merged.id,
            java.display()
        ));
    }
    log(format!(
        "Java {} (major {}) for {}",
        if cfg.java_path.trim().is_empty() { "auto" } else { "custom" },
        have.map(|n| n.to_string()).unwrap_or_else(|| "?".into()),
        merged.id
    ));

    // Feature flags drive rule-guarded arguments and libraries.
    let mut features: HashMap<String, bool> = HashMap::new();
    for k in [
        "is_demo_user",
        "has_quick_plays_support",
        "is_quick_play_singleplayer",
        "is_quick_play_multiplayer",
        "is_quick_play_realms",
    ] {
        features.insert(k.to_string(), false);
    }
    features.insert("has_custom_resolution".to_string(), cfg.custom_res);

    let mut jobs: Vec<Dl> = Vec::new();
    let mut classpath: Vec<PathBuf> = Vec::new();
    let mut native_jars: Vec<PathBuf> = Vec::new();
    let os_key = current_os();

    for lib in &merged.libraries {
        if !rules_allow(&lib.rules, &features) {
            continue;
        }
        let mut handled = false;
        if let Some(dl) = &lib.downloads {
            if let Some(art) = &dl.artifact {
                if !art.url.is_empty() {
                    let rel = art.path.clone().unwrap_or_else(|| maven_path(&lib.name));
                    let dest = paths.libraries().join(&rel);
                    let modern_native = classifier_of(&lib.name)
                        .map(|c| c.starts_with("natives-"))
                        .unwrap_or(false);
                    jobs.push(Dl {
                        url: art.url.clone(),
                        dest: dest.clone(),
                        sha1: art.sha1.clone(),
                        size: art.size,
                    });
                    if modern_native {
                        classpath.push(dest.clone());
                        native_jars.push(dest);
                    } else {
                        classpath.push(dest);
                    }
                    handled = true;
                }
            }
            if let Some(native_key) = lib.natives.as_ref().and_then(|n| n.get(os_key)) {
                if let Some(art) = dl.classifiers.get(native_key) {
                    let rel = art
                        .path
                        .clone()
                        .unwrap_or_else(|| maven_path(&lib.name));
                    let dest = paths.libraries().join(&rel);
                    jobs.push(Dl {
                        url: art.url.clone(),
                        dest: dest.clone(),
                        sha1: art.sha1.clone(),
                        size: art.size,
                    });
                    native_jars.push(dest);
                    handled = true;
                }
            }
        }
        if !handled {
            // Maven-coordinate-only libraries (Fabric and friends).
            let rel = maven_path(&lib.name);
            let base = lib.url.clone().unwrap_or_else(|| MOJANG_LIBS.to_string());
            let url = format!(
                "{}{}",
                if base.ends_with('/') {
                    base
                } else {
                    format!("{base}/")
                },
                rel
            );
            let dest = paths.libraries().join(&rel);
            jobs.push(Dl {
                url,
                dest: dest.clone(),
                sha1: None,
                size: None,
            });
            let modern_native = classifier_of(&lib.name)
                .map(|c| c.starts_with("natives-"))
                .unwrap_or(false);
            if modern_native {
                classpath.push(dest.clone());
                native_jars.push(dest);
            } else {
                classpath.push(dest);
            }
        }
    }

    progress(0.02);
    if !jobs.is_empty() {
        let count = jobs.len();
        log(format!("Checking {count} libraries..."));
        parallel_download(agent, jobs, 8, &|done, total| {
            progress(0.02 + 0.26 * (done as f32 / total as f32));
        })?;
    }

    // Client jar
    let client_jar = paths
        .versions()
        .join(&merged.id)
        .join(format!("{}.jar", merged.id));
    if let Some(client) = &merged.client {
        if !client.url.is_empty() {
            download_to(
                agent,
                &client.url,
                &client_jar,
                client.sha1.as_deref(),
                client.size,
            )?;
        }
    }
    if !client_jar.exists() {
        return Err(format!(
            "Client jar for {} is missing and no download URL was listed.",
            merged.id
        ));
    }
    progress(0.30);

    // Assets
    let mut asset_index_name = "legacy".to_string();
    if let Some(asset) = &merged.asset_index {
        asset_index_name = asset.id.clone();
        if let Some(url) = &asset.url {
            let idx_path = paths
                .assets()
                .join("indexes")
                .join(format!("{}.json", asset.id));
            download_to(agent, url, &idx_path, asset.sha1.as_deref(), asset.size)?;
            let text = fs::read_to_string(&idx_path).map_err(|e| e.to_string())?;
            let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            let mut asset_jobs: Vec<Dl> = Vec::new();
            if let Some(objs) = v["objects"].as_object() {
                for obj in objs.values() {
                    let hash = obj["hash"].as_str().unwrap_or("");
                    let size = obj["size"].as_u64().unwrap_or(0);
                    if hash.len() < 2 {
                        continue;
                    }
                    let dest = paths
                        .assets()
                        .join("objects")
                        .join(&hash[0..2])
                        .join(hash);
                    if let Ok(meta) = fs::metadata(&dest) {
                        if meta.is_file() && meta.len() == size {
                            continue;
                        }
                    }
                    asset_jobs.push(Dl {
                        url: format!("{RESOURCES_URL}/{}/{}", &hash[0..2], hash),
                        dest,
                        sha1: Some(hash.to_string()),
                        size: Some(size),
                    });
                }
            }
            if !asset_jobs.is_empty() {
                log(format!("Fetching {} assets...", asset_jobs.len()));
            }
            parallel_download(agent, asset_jobs, 12, &|done, total| {
                progress(0.30 + 0.58 * (done as f32 / total as f32));
            })?;
        }
    }
    progress(0.90);

    // Natives
    let natives_dir = paths.natives().join(&merged.id);
    if natives_dir.exists() {
        let _ = fs::remove_dir_all(&natives_dir);
    }
    fs::create_dir_all(&natives_dir).map_err(|e| e.to_string())?;
    for jar in &native_jars {
        extract_natives(jar, &natives_dir)
            .map_err(|e| format!("native extraction failed for {}: {e}", jar.display()))?;
    }
    progress(0.94);

    // Classpath + substitutions
    let sep = if cfg!(windows) { ";" } else { ":" };
    let mut cp: Vec<PathBuf> = vec![client_jar];
    cp.extend(classpath);
    let classpath_str = cp
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join(sep);

    let abs = |p: &Path| -> PathBuf {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir().unwrap_or_default().join(p)
        }
    };
    let instance_abs = abs(&instance_dir);
    let natives_abs = abs(&natives_dir);
    let libs_abs = abs(&paths.libraries());
    let assets_abs = abs(&paths.assets());

    let access = if session.access_token.is_empty() {
        "0"
    } else {
        &session.access_token
    };
    let subs: Vec<(String, String)> = vec![
        ("${natives_directory}".into(), natives_abs.to_string_lossy().to_string()),
        ("${launcher_name}".into(), "Pyre".into()),
        ("${launcher_version}".into(), env!("CARGO_PKG_VERSION").into()),
        ("${classpath}".into(), classpath_str.clone()),
        ("${classpath_separator}".into(), sep.into()),
        ("${library_directory}".into(), libs_abs.to_string_lossy().to_string()),
        ("${version_name}".into(), merged.id.clone()),
        ("${auth_player_name}".into(), session.name.clone()),
        ("${auth_uuid}".into(), session.uuid.clone()),
        ("${auth_access_token}".into(), access.to_string()),
        ("${auth_session}".into(), access.to_string()),
        ("${game_directory}".into(), instance_abs.to_string_lossy().to_string()),
        ("${assets_root}".into(), assets_abs.to_string_lossy().to_string()),
        ("${game_assets}".into(), assets_abs.to_string_lossy().to_string()),
        ("${assets_index_name}".into(), asset_index_name),
        ("${version_type}".into(), merged.kind.clone()),
        ("${user_type}".into(), session.user_type.clone()),
        ("${user_properties}".into(), "{}".into()),
        ("${clientid}".into(), cfg.ms_client_id.clone()),
        ("${auth_xuid}".into(), String::new()),
        ("${resolution_width}".into(), cfg.res_w.to_string()),
        ("${resolution_height}".into(), cfg.res_h.to_string()),
    ];
    let subst = |s: &str| -> String {
        let mut out = s.to_string();
        for (k, v) in &subs {
            if out.contains(k.as_str()) {
                out = out.replace(k.as_str(), v);
            }
        }
        out
    };

    let mut jvm: Vec<String> = perf::jvm_args(cfg, have);
    jvm.push("-Dminecraft.launcher.brand=Pyre".into());
    jvm.push(format!(
        "-Dminecraft.launcher.version={}",
        env!("CARGO_PKG_VERSION")
    ));
    let mut has_libpath = false;
    if merged.legacy_args.is_some() || merged.jvm_args.is_empty() {
        jvm.push(format!(
            "-Djava.library.path={}",
            natives_abs.to_string_lossy()
        ));
        jvm.push("-cp".into());
        jvm.push(classpath_str);
    } else {
        for a in &merged.jvm_args {
            for s in arg_strings(a, &features) {
                let s = subst(&s);
                if s.starts_with("-Djava.library.path=") {
                    has_libpath = true;
                }
                jvm.push(s);
            }
        }
        if !has_libpath {
            jvm.push(format!(
                "-Djava.library.path={}",
                natives_abs.to_string_lossy()
            ));
        }
        if !jvm.iter().any(|s| s == "-cp" || s == "-classpath") {
            jvm.push("-cp".into());
            jvm.push(classpath_str);
        }
    }

    let mut game: Vec<String> = Vec::new();
    if let Some(legacy) = &merged.legacy_args {
        for s in legacy.split_whitespace() {
            game.push(subst(s));
        }
    } else {
        for a in &merged.game_args {
            for s in arg_strings(a, &features) {
                game.push(subst(&s));
            }
        }
    }

    // LWJGL 3 / GLFW on macOS must own the first thread of the process.
    if cfg!(target_os = "macos") && !jvm.iter().any(|s| s == "-XstartOnFirstThread") {
        jvm.push("-XstartOnFirstThread".into());
    }

    let mut cmd = Command::new(&java);
    cmd.args(&jvm)
        .arg(&merged.main_class)
        .args(&game)
        .current_dir(&instance_abs)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_window(&mut cmd);
    let child = cmd
        .spawn()
        .map_err(|e| format!("Could not start Java ({}): {e}", java.display()))?;
    log(format!(
        "Launching {} with {} MB heap, GC {:?}, {} classpath entries, {} game args.",
        merged.id,
        cfg.ram_mb,
        cfg.gc,
        cp.len(),
        game.len()
    ));
    progress(1.0);
    Ok((child, merged.id))
}

// ---------------------------------------------------------------------------
// Bedrock Edition helpers (Microsoft Store build; Windows only)
// ---------------------------------------------------------------------------

const BEDROCK_AUMID: &str = "shell:AppsFolder\\Microsoft.MinecraftUWP_8wekyb3d8bbwe!App";

pub fn bedrock_installed() -> bool {
    if !cfg!(windows) {
        return false;
    }
    let mut cmd = Command::new("powershell");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "if (Get-AppxPackage -Name Microsoft.MinecraftUWP) { 'yes' } else { 'no' }",
    ]);
    hide_window(&mut cmd);
    cmd.output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("yes"))
        .unwrap_or(false)
}

pub fn launch_bedrock() -> Result<(), String> {
    if !cfg!(windows) {
        return Err(
            "Microsoft Store Minecraft Bedrock is Windows-only. Use Rust Bedrock (Cinnabar) on macOS."
                .into(),
        );
    }
    Command::new("explorer.exe")
        .arg(BEDROCK_AUMID)
        .spawn()
        .map_err(|e| format!("Could not ask Explorer to open Bedrock Edition: {e}"))?;
    Ok(())
}
