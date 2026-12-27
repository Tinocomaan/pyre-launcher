//! Minecraft: Java Edition through Horizon (https://horizon-rust.github.io / horizon-rust/horizon):
//! Minecraft Java 26.3 rewritten in Rust. The launcher does what Horizon's own launcher does:
//!
//! 1. Install a build (the rolling nightly, or a pinned tagged release when one is
//!    selected): download it, verify it against Horizon's signed `SHA256SUMS` (Ed25519),
//!    and unpack it into `versions/<version>/`.
//! 2. Prepare the game's resources from the player's own Minecraft files with the build's
//!    `horizon-prepare`. Files come from the official launcher's folder, or are downloaded
//!    from Mojang only for a signed-in Microsoft account.
//! 3. Launch `horizon-client` through Horizon's Launch API, handing the signed-in account
//!    over on standard input.
//!
//! Everything lives under `<Pyre data>/horizon/`:
//!
//! ```text
//! versions/<version>/   unpacked builds (the newest two and any pinned build are kept),
//!                       each with `prepared/`
//! minecraft/            Minecraft downloaded from Mojang, in the official layout
//! server-jars/<mc>.jar  the server jar the preparer needs once
//! runtime/              Mojang's Java runtime, when no matching system Java is found
//! home/                 the game folder: saves, options, logs and crash reports
//! ```

use crate::net;
use crate::rust_common::{self, Ctx, Release};
use base64::Engine as _;
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::collections::HashSet;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

pub const REPO: &str = "horizon-rust/horizon";

const NIGHTLY: &str = "nightly";
const SUMS: &str = "SHA256SUMS";
const SIGNATURE: &str = "SHA256SUMS.sig";
/// Horizon's release key, from `crates/horizon-release-sign/release-keys.txt` upstream.
const RELEASE_KEY: &str = "MU4oiIQcCxkZvbwSjjXs7SySCuM6ywRQ3nGaJYZG0gw=";
const INSTALLED: &str = ".installed";
/// Builds kept installed, newest first, so the one before stays a rollback.
const KEEP: usize = 2;
const FILES_AT_ONCE: usize = 8;
/// How long the GitHub release list is trusted before Pyre asks again.
const RELEASES_TTL: Duration = Duration::from_secs(6 * 60 * 60);
const RELEASES_CACHE: &str = "horizon-builds.json";
/// GitHub's release list pages of 100; the Horizon repo has well under five pages.
const RELEASE_PAGES: usize = 5;

const VERSIONS_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const OBJECTS_URL: &str = "https://resources.download.minecraft.net";
const JAVA_RUNTIMES_URL: &str = "https://launchermeta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json";

/// The stderr line Horizon prints when it saved a crash report.
pub const CRASH_LINE: &str = "Horizon: crash report saved to ";

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// The option names a prepared-resources executable may accept. Older Horizon builds (the
/// tagged releases and early nightlies) have a smaller command line than the newest nightly.
const PREPARER_FLAGS: &[&str] = &[
    "--prepare",
    "--check",
    "--complete",
    "--progress",
    "--java-home",
    "--minecraft-dir",
    "--server-jar",
    "--output",
    "--root",
];

/// The option names a game executable may accept, for the Launch API or the direct form.
const CLIENT_FLAGS: &[&str] = &[
    "--launch-api",
    "--resources",
    "--session-stdin",
    "--session-file",
    "--game-dir",
    "--home",
    "--fullscreen",
    "--width",
    "--height",
];

/// Which of `wanted` appear as literal option names in an executable. Command-line parsers
/// keep their flags as plain strings in the binary, so one read tells what a build takes
/// without running it. Unreadable executables report none.
fn exe_flags(path: &Path, wanted: &[&str]) -> Vec<String> {
    let mut found = vec![false; wanted.len()];
    let overlap = wanted.iter().map(|w| w.len()).max().unwrap_or(1).saturating_sub(1);
    let Ok(mut file) = fs::File::open(path) else {
        return Vec::new();
    };
    let mut tail: Vec<u8> = Vec::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = match file.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let mut window = Vec::with_capacity(tail.len() + n);
        window.extend_from_slice(&tail);
        window.extend_from_slice(&buf[..n]);
        for (i, want) in wanted.iter().enumerate() {
            if !found[i]
                && window
                    .windows(want.len())
                    .any(|w| w == want.as_bytes())
            {
                found[i] = true;
            }
        }
        if found.iter().all(|f| *f) {
            break;
        }
        let keep = overlap.min(window.len());
        tail = window[window.len() - keep..].to_vec();
    }
    wanted
        .iter()
        .zip(found)
        .filter_map(|(w, has)| has.then(|| w.to_string()))
        .collect()
}

fn has_flag(flags: &[String], name: &str) -> bool {
    flags.iter().any(|f| f == name)
}

// ---------------------------------------------------------------------------
// Per-build boot cache
// ---------------------------------------------------------------------------

/// Saved under `<build>/.pyre-boot.json`: what the build's executables accept and proof
/// that its prepared resources passed `horizon-prepare --check`, so a warm boot does not
/// re-read the 200 MB client binary or spawn the preparer and Launch API probes again.
const BOOT_CACHE: &str = ".pyre-boot.json";
const BOOT_CACHE_VERSION: u32 = 1;
const BUILT_IN_PACKS: [&str; 2] = [
    "prepared/assets/minecraft/resourcepacks/programmer_art.zip",
    "prepared/assets/minecraft/resourcepacks/high_contrast.zip",
];
const PANORAMA_DIR: &str = "prepared/assets/minecraft/textures/gui/title/background";

/// Identity of an executable or file: size and modification time in nanoseconds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ExeId {
    len: u64,
    mtime_ns: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ToolCache {
    exe: ExeId,
    flags: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct LaunchCache {
    exe: ExeId,
    options: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct FileSig {
    path: String,
    present: bool,
    len: u64,
    mtime_ns: u64,
}

/// Positive `horizon-prepare --check` result, tied to the inputs that could invalidate it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PreparedProof {
    preparer: ExeId,
    lock_sha1: String,
    sentinels: Vec<FileSig>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct BootCache {
    version: u32,
    #[serde(default)]
    preparer_flags: Option<ToolCache>,
    #[serde(default)]
    client_flags: Option<ToolCache>,
    #[serde(default)]
    launch_options: Option<LaunchCache>,
    #[serde(default)]
    prepared: Option<PreparedProof>,
}

impl Default for BootCache {
    fn default() -> Self {
        Self {
            version: BOOT_CACHE_VERSION,
            preparer_flags: None,
            client_flags: None,
            launch_options: None,
            prepared: None,
        }
    }
}

fn mtime_ns(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

fn file_identity(path: &Path) -> Option<ExeId> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    Some(ExeId {
        len: meta.len(),
        mtime_ns: mtime_ns(&meta),
    })
}

fn file_sig(build: &Build, rel: &str) -> FileSig {
    match fs::metadata(build.dir.join(rel)) {
        Ok(meta) if meta.is_file() => FileSig {
            path: rel.to_string(),
            present: true,
            len: meta.len(),
            mtime_ns: mtime_ns(&meta),
        },
        _ => FileSig {
            path: rel.to_string(),
            present: false,
            len: 0,
            mtime_ns: 0,
        },
    }
}

fn load_boot_cache(build: &Build) -> Option<BootCache> {
    let bytes = fs::read(build.dir.join(BOOT_CACHE)).ok()?;
    let cache: BootCache = serde_json::from_slice(&bytes).ok()?;
    (cache.version == BOOT_CACHE_VERSION).then_some(cache)
}

fn write_boot_cache(build: &Build, cache: &BootCache) {
    let Ok(bytes) = serde_json::to_vec(cache) else {
        return;
    };
    let path = build.dir.join(BOOT_CACHE);
    let tmp = build
        .dir
        .join(format!("{BOOT_CACHE}.{}.tmp", std::process::id()));
    if fs::write(&tmp, &bytes).is_err() {
        let _ = fs::remove_file(&tmp);
        return;
    }
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    if fs::rename(&tmp, &path).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

fn update_boot_cache(build: &Build, change: impl FnOnce(&mut BootCache)) {
    let mut cache = load_boot_cache(build).unwrap_or_default();
    change(&mut cache);
    write_boot_cache(build, &cache);
}

fn cached_exe_flags(build: &Build, path: &Path, wanted: &[&str], client: bool) -> Vec<String> {
    let Some(exe) = file_identity(path) else {
        return Vec::new();
    };
    if let Some(cache) = load_boot_cache(build) {
        let hit = if client {
            &cache.client_flags
        } else {
            &cache.preparer_flags
        };
        if let Some(tool) = hit {
            if tool.exe == exe {
                return tool.flags.clone();
            }
        }
    }
    let flags = exe_flags(path, wanted);
    let entry = ToolCache {
        exe,
        flags: flags.clone(),
    };
    update_boot_cache(build, |cache| {
        if client {
            cache.client_flags = Some(entry);
        } else {
            cache.preparer_flags = Some(entry);
        }
    });
    flags
}

fn preparer_flags(build: &Build) -> Vec<String> {
    cached_exe_flags(build, &build.preparer(), PREPARER_FLAGS, false)
}

fn client_flags(build: &Build) -> Vec<String> {
    cached_exe_flags(build, &build.client(), CLIENT_FLAGS, true)
}

fn sentinel_paths() -> Vec<String> {
    let mut paths = vec![
        "prepared/horizon-resources.json".to_string(),
        "prepared/horizon-prepare.json".to_string(),
    ];
    paths.extend(BUILT_IN_PACKS.iter().map(|p| (*p).to_string()));
    for face in 0..6 {
        paths.push(format!("{PANORAMA_DIR}/panorama_{face}.png"));
    }
    paths.extend([
        format!("{PANORAMA_DIR}/panorama_overlay.png"),
        "prepared/assets/minecraft/font/unifont.zip".to_string(),
        "prepared/assets/pack.mcmeta".to_string(),
        "prepared/assets/minecraft/sounds.json".to_string(),
    ]);
    paths
}

fn sentinel_sigs(build: &Build) -> Vec<FileSig> {
    sentinel_paths()
        .into_iter()
        .map(|rel| file_sig(build, &rel))
        .collect()
}

fn hex_sha1(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn lock_sha1(build: &Build) -> Option<String> {
    let bytes = fs::read(build.dir.join("research-lock.json")).ok()?;
    Some(hex_sha1(&bytes))
}

/// The same panorama condition `horizon-prepare --check` applies: six non-placeholder,
/// equally sized square PNG faces and an overlay.
fn panorama_ok(prepared: &Path) -> bool {
    let background = prepared.join("assets/minecraft/textures/gui/title/background");
    let mut expected: Option<u32> = None;
    for face in 0..6 {
        let Ok(mut file) = fs::File::open(background.join(format!("panorama_{face}.png"))) else {
            return false;
        };
        let mut png = [0u8; 24];
        if file.read_exact(&mut png).is_err() {
            return false;
        }
        if png[..16] != b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR"[..] {
            return false;
        }
        let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        if width <= 1 || width != height || expected.is_some_and(|size| size != width) {
            return false;
        }
        expected = Some(width);
    }
    background.join("panorama_overlay.png").is_file()
}

fn proof_current(build: &Build, proof: &PreparedProof) -> bool {
    let Some(preparer) = file_identity(&build.preparer()) else {
        return false;
    };
    if proof.preparer != preparer {
        return false;
    }
    if lock_sha1(build).as_deref() != Some(proof.lock_sha1.as_str()) {
        return false;
    }
    if sentinel_sigs(build) != proof.sentinels {
        return false;
    }
    panorama_ok(&build.prepared_dir())
}

fn record_prepared_proof(build: &Build) {
    let Some(preparer) = file_identity(&build.preparer()) else {
        return;
    };
    let Some(lock_sha1) = lock_sha1(build) else {
        return;
    };
    let proof = PreparedProof {
        preparer,
        lock_sha1,
        sentinels: sentinel_sigs(build),
    };
    update_boot_cache(build, |cache| cache.prepared = Some(proof));
}

fn clear_prepared_proof(build: &Build) {
    let Some(mut cache) = load_boot_cache(build) else {
        return;
    };
    if cache.prepared.take().is_some() {
        write_boot_cache(build, &cache);
    }
}

/// Where older Horizon builds keep their prepared resources
/// (`<build>/.local/horizon-client/<minecraft version>`).
fn legacy_resources_dir(build: &Build) -> Result<PathBuf, String> {
    let pins = build.pins()?;
    Ok(build
        .dir
        .join(".local")
        .join("horizon-client")
        .join(pins.version))
}

/// The release file for this computer, or `None` where Horizon publishes none we support.
/// Nightlies carry x64 and arm64 archives for both Windows and macOS; tagged builds
/// currently ship `horizon-macos-arm64.zip` and `horizon-windows-x64.zip` only, and the
/// build list skips releases without the archive this computer needs.
pub fn asset_name() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("horizon-windows-x64.zip"),
        ("windows", "aarch64") => Some("horizon-windows-arm64.zip"),
        ("macos", "aarch64") => Some("horizon-macos-arm64.zip"),
        ("macos", "x86_64") => Some("horizon-macos-x64.zip"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Builds on disk
// ---------------------------------------------------------------------------

/// An installed Horizon build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    pub version: String,
    pub dir: PathBuf,
}

impl Build {
    pub fn client(&self) -> PathBuf {
        self.dir.join(exe("horizon-client"))
    }

    pub fn preparer(&self) -> PathBuf {
        self.dir.join(exe("horizon-prepare"))
    }

    /// The build's prepared resources.
    pub fn prepared_dir(&self) -> PathBuf {
        self.dir.join("prepared")
    }

    /// The Minecraft version and files this build was made for.
    pub fn pins(&self) -> Result<Pins, String> {
        Pins::read(&self.dir.join("research-lock.json"))
    }
}

/// Installed builds, newest installed first.
pub fn installed(horizon_root: &Path) -> Vec<Build> {
    installed_in(&horizon_root.join("versions"))
}

fn installed_in(versions: &Path) -> Vec<Build> {
    let mut rows: Vec<(u64, Build)> = fs::read_dir(versions)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join(INSTALLED).is_file())
        .map(|e| {
            let build = Build {
                version: e.file_name().to_string_lossy().into_owned(),
                dir: e.path(),
            };
            let at = installed_at(&build);
            (at, build)
        })
        .collect();
    // Newest install first; the version name breaks ties, so `nightly-<date>-<commit>`
    // still sorts by date.
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.version.cmp(&a.1.version)));
    rows.into_iter().map(|(_, build)| build).collect()
}

/// When a build was marked installed (milliseconds since the Unix epoch).
fn installed_at(build: &Build) -> u64 {
    fs::metadata(build.dir.join(INSTALLED))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The newest nightly build on GitHub.
pub fn latest(agent: &ureq::Agent) -> Result<Release, String> {
    rust_common::github_release(agent, REPO, &format!("tags/{NIGHTLY}"))
}

/// The name a release installs as. Rolling nightlies become `nightly-<date>-<commit>`
/// from their release title (`Nightly 2026-12-13 · 7ec3f5b`); tagged releases (such as
/// `v0.2.97`) install under their tag.
pub fn version_of(release: &Release) -> String {
    if release.tag_name == NIGHTLY || release.tag_name.starts_with("nightly-") {
        nightly_version(release.title(), release.published_at.as_deref().unwrap_or(""))
    } else {
        release.tag_name.clone()
    }
}

/// The Horizon build the user picked, or `None` for the latest nightly. Empty, `latest`
/// and `nightly` all mean the rolling nightly.
pub fn pinned_version(choice: &str) -> Option<&str> {
    let choice = choice.trim();
    if choice.is_empty()
        || choice.eq_ignore_ascii_case("latest")
        || choice.eq_ignore_ascii_case("nightly")
    {
        None
    } else {
        Some(choice)
    }
}

/// A version name that is safe as a folder name under `versions/`.
fn is_safe_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 96
        && !version.starts_with('.')
        && !version.contains("..")
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
}

/// A tagged Horizon release such as `v0.2.97` (not the rolling nightly or an internal tag).
fn is_version_tag(tag: &str) -> bool {
    tag.starts_with('v')
        && tag[1..].chars().next().map_or(false, |c| c.is_ascii_digit())
        && is_safe_version(tag)
}

/// One tagged Horizon game release offered on GitHub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Available {
    /// The GitHub tag, also the folder name and the value stored in the config.
    pub tag: String,
    /// The release title, such as `Horizon 0.2.97: ...`.
    pub title: String,
    /// ISO-8601 publish time, or empty when GitHub gave none.
    pub published: String,
}

impl Available {
    /// The publish date as `YYYY-MM-DD` for menus.
    pub fn date(&self) -> &str {
        self.published.get(..10).unwrap_or(&self.published)
    }
}

/// Looks up one tagged Horizon release so it can be installed when selected.
pub fn release_for(agent: &ureq::Agent, tag: &str) -> Result<Release, String> {
    if !is_version_tag(tag) {
        return Err(format!("{tag} is not a tagged Horizon release."));
    }
    rust_common::github_release(agent, REPO, &format!("tags/{tag}"))
}

/// Tagged Horizon game builds on GitHub, newest first, cached on disk for a few hours.
/// When GitHub cannot be reached, a stale cached list is used if there is one.
pub fn available_builds(agent: &ureq::Agent, cache_dir: &Path) -> Result<Vec<Available>, String> {
    load_available(agent, cache_dir, false)
}

/// Re-asks GitHub for the build list even when the cache is still fresh.
pub fn refresh_builds(agent: &ureq::Agent, cache_dir: &Path) -> Result<Vec<Available>, String> {
    load_available(agent, cache_dir, true)
}

fn load_available(
    agent: &ureq::Agent,
    cache_dir: &Path,
    force: bool,
) -> Result<Vec<Available>, String> {
    let cache = cache_dir.join(RELEASES_CACHE);
    let cached = read_cache(&cache);
    if !force {
        if let Some((list, true)) = &cached {
            return Ok(list.clone());
        }
    }
    match fetch_releases(agent) {
        Ok(releases) => {
            let builds = select_available(&releases, asset_name());
            write_cache(&cache, &builds);
            Ok(builds)
        }
        Err(e) => match cached {
            Some((list, _)) if !list.is_empty() => Ok(list),
            _ => Err(e),
        },
    }
}

/// `(builds, fresh)` from the disk cache, or `None` when it is missing or unreadable.
fn read_cache(path: &Path) -> Option<(Vec<Available>, bool)> {
    let bytes = fs::read(path).ok()?;
    let list: Vec<Available> = serde_json::from_slice(&bytes).ok()?;
    let fresh = fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map_or(false, |age| age < RELEASES_TTL);
    Some((list, fresh))
}

fn write_cache(path: &Path, list: &[Available]) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_vec(list) {
        let _ = fs::write(path, json);
    }
}

fn fetch_releases(agent: &ureq::Agent) -> Result<Vec<Release>, String> {
    let mut all = Vec::new();
    for page in 1..=RELEASE_PAGES {
        let url = format!(
            "https://api.github.com/repos/{REPO}/releases?per_page=100&page={page}"
        );
        let resp = agent
            .get(&url)
            .set("Accept", "application/vnd.github+json")
            .set("X-GitHub-Api-Version", "2022-11-28")
            .call()
            .map_err(|e| format!("GitHub release list failed: {}", net::describe_err(&e)))?;
        let batch = resp
            .into_json::<Vec<Release>>()
            .map_err(|e| format!("GitHub sent a release list we could not read: {e}"))?;
        let last = batch.len() < 100;
        all.extend(batch);
        if last {
            break;
        }
    }
    Ok(all)
}

/// Whether a GitHub release is a game build this computer can install: a version tag
/// with the platform archive, `SHA256SUMS` and its signature. Nightlies, launcher and
/// SDK releases, and tags whose binaries were removed are skipped.
fn is_game_release(release: &Release, platform_asset: Option<&str>) -> bool {
    let tag = release.tag_name.as_str();
    if !is_version_tag(tag) {
        return false;
    }
    if let Some(name) = platform_asset {
        if release.asset(name).is_none() {
            return false;
        }
    }
    release.asset(SUMS).is_some() && release.asset(SIGNATURE).is_some()
}

/// The installable game builds among `releases`, newest published first.
fn select_available(releases: &[Release], platform_asset: Option<&str>) -> Vec<Available> {
    let mut seen = HashSet::new();
    let mut out: Vec<Available> = releases
        .iter()
        .filter(|r| is_game_release(r, platform_asset))
        .filter(|r| seen.insert(r.tag_name.clone()))
        .map(|r| Available {
            tag: r.tag_name.clone(),
            title: r.title().to_string(),
            published: r.published_at.clone().unwrap_or_default(),
        })
        .collect();
    out.sort_by(|a, b| b.published.cmp(&a.published).then_with(|| b.tag.cmp(&a.tag)));
    out
}

fn nightly_version(title: &str, published: &str) -> String {
    let mut words = title
        .strip_prefix("Nightly ")
        .unwrap_or_default()
        .split(" · ");
    let date = words
        .next()
        .filter(|d| is_date(d))
        .unwrap_or_else(|| published.get(..10).unwrap_or(published));
    let commit = words
        .next()
        .filter(|c| !c.is_empty() && c.chars().all(|c| c.is_ascii_hexdigit()));
    match commit {
        Some(commit) => format!("{NIGHTLY}-{date}-{commit}"),
        None => format!("{NIGHTLY}-{date}"),
    }
}

fn is_date(text: &str) -> bool {
    text.len() == 10
        && text.chars().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                c == '-'
            } else {
                c.is_ascii_digit()
            }
        })
}

// ---------------------------------------------------------------------------
// Signature and checksum checks
// ---------------------------------------------------------------------------

/// What a Horizon release signature covers: the tag, then the checksum list.
pub fn signature_message(tag: &str, sums: &[u8]) -> Vec<u8> {
    let signed_for = if tag == NIGHTLY || tag.starts_with("nightly-") {
        NIGHTLY
    } else {
        tag
    };
    let mut message = format!("horizon release {signed_for}\n").into_bytes();
    message.extend_from_slice(sums);
    message
}

/// Checks that Horizon's key signed `sums` for `tag`. `signature` holds one base64
/// Ed25519 signature per line.
pub fn verify_signature(tag: &str, sums: &[u8], signature: &str) -> Result<(), String> {
    let key = base64::engine::general_purpose::STANDARD
        .decode(RELEASE_KEY)
        .map_err(|_| "the built-in Horizon key is unreadable".to_string())?;
    let key = UnparsedPublicKey::new(&ED25519, &key[..]);
    let message = signature_message(tag, sums);
    for line in signature.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(sig) = base64::engine::general_purpose::STANDARD.decode(line) else {
            continue;
        };
        if key.verify(&message, &sig).is_ok() {
            return Ok(());
        }
    }
    Err(
        "This Horizon build's signature doesn't match Horizon's release key, so it was not \
         installed. The download may have been tampered with."
            .into(),
    )
}

/// Downloads `release` for this computer, checks its signature and installs it. `pinned`
/// is the build the user selected in the launcher, if any; pruning keeps it on disk.
pub fn ensure_installed(
    agent: &ureq::Agent,
    release: &Release,
    horizon_root: &Path,
    pinned: Option<&str>,
    ctx: &Ctx,
) -> Result<Build, String> {
    let name = asset_name().ok_or_else(|| "Horizon has no build for this computer.".to_string())?;
    let version = version_of(release);
    if !is_safe_version(&version) {
        return Err(format!("unexpected Horizon version {version:?}"));
    }
    let versions = horizon_root.join("versions");
    let target = versions.join(&version);
    if target.join(INSTALLED).is_file() {
        return Ok(Build {
            version,
            dir: target,
        });
    }

    let url_of = |file: &str| -> Result<String, String> {
        release
            .asset(file)
            .map(|a| a.browser_download_url.clone())
            .ok_or_else(|| format!("the Horizon release has no {file}"))
    };

    ctx.status("Checking the Horizon release signature");
    let sums = rust_common::get_text(agent, &url_of(SUMS)?)?;
    let signature = rust_common::get_text(agent, &url_of(SIGNATURE)?)?;
    verify_signature(&release.tag_name, sums.as_bytes(), &signature)?;
    let sha256 = rust_common::expected_sha256(&sums, name)?;
    let url = url_of(name)?;

    fs::create_dir_all(&versions).map_err(|e| format!("create {}: {e}", versions.display()))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let stage = versions.join(format!(".install-{}-{stamp}", std::process::id()));
    fs::create_dir_all(&stage).map_err(|e| format!("create {}: {e}", stage.display()))?;

    let result = (|| -> Result<(), String> {
        let archive = stage.join(name);
        ctx.status(format!("Downloading Horizon {version}"));
        rust_common::download_verified(agent, &url, &archive, &sha256, &|done, total| {
            if let Some(total) = total.filter(|t| *t > 0) {
                let frac = (done as f32 / total as f32).min(1.0);
                ctx.progress(0.02 + 0.52 * frac);
            }
        })?;
        ctx.status("Unpacking Horizon");
        ctx.progress(0.56);
        let unpacked = stage.join("build");
        unpack_zip(&archive, &unpacked)?;
        if !unpacked.join(exe("horizon-client")).is_file() {
            return Err("the Horizon download has no game in it.".into());
        }
        fs::write(unpacked.join(INSTALLED), b"")
            .map_err(|e| format!("mark the Horizon build installed: {e}"))?;
        if target.exists() {
            // A half-finished earlier install.
            fs::remove_dir_all(&target)
                .map_err(|e| format!("replace {}: {e}", target.display()))?;
        }
        fs::rename(&unpacked, &target).map_err(|e| format!("move Horizon into place: {e}"))?;
        Ok(())
    })();
    let _ = fs::remove_dir_all(&stage);
    result?;

    prune(&versions, &version, pinned);
    ctx.progress(0.6);
    ctx.log(format!("Installed Horizon {version}."));
    Ok(Build {
        version,
        dir: target,
    })
}

/// Keeps the newest [`KEEP`] builds, the one just installed and any pinned build.
fn prune(versions: &Path, keep: &str, pinned: Option<&str>) {
    for build in installed_in(versions).iter().skip(KEEP) {
        if build.version != keep && Some(build.version.as_str()) != pinned {
            let _ = fs::remove_dir_all(&build.dir);
        }
    }
}

/// Unpacks the build archive, dropping the single top folder (`horizon-windows-x64/…`).
/// On Unix the archive's mode bits are kept, and `horizon-client` / `horizon-prepare`
/// are always marked executable so macOS and Linux can run them directly.
fn unpack_zip(archive: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|e| format!("create {}: {e}", dest.display()))?;
    let file = fs::File::open(archive).map_err(|e| format!("open {}: {e}", archive.display()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("unreadable archive: {e}"))?;
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|e| format!("unreadable archive entry: {e}"))?;
        let Some(name) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            return Err(format!("unsafe path in the archive: {}", entry.name()));
        };
        let Some(path) = strip_top(dest, &name)? else {
            continue;
        };
        if entry.is_dir() {
            fs::create_dir_all(&path).map_err(|e| format!("create {}: {e}", path.display()))?;
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
        let mut out = fs::File::create(&path).map_err(|e| format!("create {}: {e}", path.display()))?;
        io::copy(&mut entry, &mut out).map_err(|e| format!("unpack {}: {e}", path.display()))?;
        drop(out);
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(mode & 0o777));
        }
    }
    for name in [exe("horizon-client"), exe("horizon-prepare")] {
        mark_executable(&dest.join(name));
    }
    Ok(())
}

/// Adds execute bits to `path` on Unix without clearing the read/write bits it has.
#[cfg(unix)]
fn mark_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        let mode = perms.mode();
        let want = mode | 0o755;
        if want != mode {
            perms.set_mode(want);
            let _ = fs::set_permissions(path, perms);
        }
    }
}

#[cfg(not(unix))]
fn mark_executable(_path: &Path) {}

/// The path inside `dest` for an archive entry without its top folder. `None` for the
/// top folder itself; an error for anything else that is not a plain relative path.
fn strip_top(dest: &Path, entry: &Path) -> Result<Option<PathBuf>, String> {
    let mut parts = Vec::new();
    for component in entry.components() {
        match component {
            Component::Normal(part) => parts.push(part),
            Component::CurDir => {}
            _ => return Err(format!("unsafe path in the archive: {}", entry.display())),
        }
    }
    if parts.len() < 2 {
        return Ok(None);
    }
    Ok(Some(
        parts[1..]
            .iter()
            .fold(dest.to_path_buf(), |p, part| p.join(part)),
    ))
}

// ---------------------------------------------------------------------------
// What a build was made for (`research-lock.json`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pins {
    /// The Minecraft version, such as `26.3`.
    pub version: String,
    /// The version file's pin and the republished SHA-1s the build accepts.
    pub manifest_sha1s: Vec<String>,
    /// The asset index SHA-1s the build's lock lists as known.
    pub asset_index_sha1s: Vec<String>,
    pub client_sha1: String,
    pub server_sha1: String,
    pub java_major: u32,
}

impl Pins {
    pub fn read(path: &Path) -> Result<Pins, String> {
        let bytes = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let lock: Value = serde_json::from_slice(&bytes)
            .map_err(|_| "the Horizon build's research-lock.json is unreadable.".to_string())?;
        Self::from_lock(&lock)
    }

    fn from_lock(lock: &Value) -> Result<Pins, String> {
        let mc = &lock["minecraft"];
        let text = |key: &str| -> Result<String, String> {
            mc[key].as_str().map(str::to_string).ok_or_else(|| {
                format!("research-lock.json has no minecraft.{key}")
            })
        };
        let mut manifest_sha1s = vec![text("manifest_sha1")?];
        if let Some(more) = mc["accepted_manifest_sha1"].as_array() {
            manifest_sha1s.extend(more.iter().filter_map(|v| v.as_str()).map(str::to_string));
        }
        let mut asset_index_sha1s = Vec::new();
        if let Some(more) = mc["accepted_asset_index_sha1"].as_array() {
            asset_index_sha1s
                .extend(more.iter().filter_map(|v| v.as_str()).map(str::to_string));
        }
        let java_major = mc["java_major"]
            .as_u64()
            .ok_or_else(|| "research-lock.json has no minecraft.java_major".to_string())?
            as u32;
        Ok(Pins {
            version: text("version")?,
            manifest_sha1s,
            asset_index_sha1s,
            client_sha1: text("client_sha1")?,
            server_sha1: text("server_sha1")?,
            java_major,
        })
    }
}

// ---------------------------------------------------------------------------
// Minecraft's own files (official layout, checked against Mojang's SHA-1s)
// ---------------------------------------------------------------------------

struct FileJob {
    url: String,
    sha1: String,
    path: PathBuf,
}

/// The official launcher's folder, where an existing Minecraft install would be:
/// `%APPDATA%\.minecraft` on Windows, `~/Library/Application Support/minecraft` on
/// macOS, and `~/.minecraft` on Linux.
pub fn official_minecraft_dir() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        dirs::config_dir().map(|d| d.join(".minecraft"))
    } else if cfg!(target_os = "macos") {
        dirs::data_dir().map(|d| d.join("minecraft"))
    } else {
        dirs::home_dir().map(|d| d.join(".minecraft"))
    }
}

/// Whether `dir` holds the pinned version's game: a version file this build accepts (Mojang
/// republishes some versions, so the newest one on disk may not be) and an untouched client jar.
fn has_game(dir: &Path, pins: &Pins) -> bool {
    let versions = dir.join("versions").join(&pins.version);
    let json = versions.join(format!("{}.json", pins.version));
    let accepted = net::sha1_file(&json)
        .map(|got| {
            pins.manifest_sha1s
                .iter()
                .any(|h| h.eq_ignore_ascii_case(&got))
        })
        .unwrap_or(false);
    accepted && sha1_matches(&versions.join(format!("{}.jar", pins.version)), &pins.client_sha1)
}

/// Whether `manifest` describes the pinned Minecraft version: same id, client and server jars.
/// Republished version files differ only in their asset index, so the jars must match.
fn manifest_is_pinned(pins: &Pins, manifest: &Value) -> bool {
    let same = |side: &str, want: &str| {
        manifest["downloads"][side]["sha1"]
            .as_str()
            .map_or(false, |got| got.eq_ignore_ascii_case(want))
    };
    manifest["id"].as_str() == Some(pins.version.as_str())
        && same("client", &pins.client_sha1)
        && same("server", &pins.server_sha1)
}

/// Whether `path` exists as a regular file with the expected size (when Mojang lists one).
fn sized_file_ok(path: &Path, info: &Value) -> bool {
    let Ok(md) = fs::metadata(path) else {
        return false;
    };
    if !md.is_file() {
        return false;
    }
    match info["size"].as_u64() {
        Some(want) if want > 0 => md.len() == want,
        _ => md.len() > 0,
    }
}

/// Full check that `dir` holds everything `horizon-prepare` reads: the pinned version
/// file and client jar, every allowed library / native, the asset index and every
/// asset object it lists. A partially downloaded copy must not count as ready,
/// otherwise the preparer fails later on a missing object and the files are never
/// repaired.
fn game_files_complete(dir: &Path, pins: &Pins) -> bool {
    if !has_game(dir, pins) {
        return false;
    }
    let Ok(manifest) = version_json(dir, pins) else {
        return false;
    };
    if !manifest_is_pinned(pins, &manifest) {
        return false;
    }
    let os = os_name();
    let Some(libraries) = manifest["libraries"].as_array() else {
        return false;
    };
    for library in libraries.iter().filter(|l| allowed(l, os)) {
        let native = native_classifier(library, os)
            .map(|key| &library["downloads"]["classifiers"][key.as_str()]);
        for artifact in [Some(&library["downloads"]["artifact"]), native]
            .into_iter()
            .flatten()
            .filter(|a| !a.is_null())
        {
            let Some(rel) = text(artifact, "path").ok().and_then(|p| relative(&p).ok()) else {
                return false;
            };
            if !sized_file_ok(&dir.join("libraries").join(rel), artifact) {
                return false;
            }
        }
    }
    let index_ref = &manifest["assetIndex"];
    let Some(index_id) = index_ref["id"].as_str() else {
        return false;
    };
    let Some(index_sha1) = index_ref["sha1"].as_str() else {
        return false;
    };
    let Ok(index_rel) = relative(&format!("{index_id}.json")) else {
        return false;
    };
    let index_path = dir.join("assets/indexes").join(index_rel);
    if !sha1_matches(&index_path, index_sha1) {
        return false;
    }
    let Ok(bytes) = fs::read(&index_path) else {
        return false;
    };
    let Ok(index) = serde_json::from_slice::<Value>(&bytes) else {
        return false;
    };
    let Some(objects) = index["objects"].as_object() else {
        return false;
    };
    for object in objects.values() {
        let Some(hash) = object["hash"].as_str() else {
            return false;
        };
        if hash.len() < 2 {
            return false;
        }
        let want = object["size"].as_u64().unwrap_or(0);
        let path = dir
            .join("assets/objects")
            .join(&hash[..2])
            .join(hash);
        let Ok(meta) = fs::metadata(&path) else {
            return false;
        };
        if !meta.is_file() || (want > 0 && meta.len() != want) {
            return false;
        }
    }
    let logging = &manifest["logging"]["client"]["file"];
    if !logging.is_null() {
        if let Some(rel) = text(logging, "id").ok().and_then(|p| relative(&p).ok()) {
            if !sized_file_ok(&dir.join("assets/log_configs").join(rel), logging) {
                return false;
            }
        }
    }
    true
}

/// Whether Horizon's preparer knows the asset index `manifest` names.
fn asset_index_known(pins: &Pins, manifest: &Value) -> bool {
    manifest["assetIndex"]["sha1"]
        .as_str()
        .map_or(false, |got| {
            pins.asset_index_sha1s
                .iter()
                .any(|h| h.eq_ignore_ascii_case(got))
        })
}

/// Version files to try, in order: Mojang's current one when this build accepts it, then each
/// republished one the build's lock lists, still served under its own checksummed URL.
/// `(sha1, url)` pairs.
fn manifest_candidates(
    pins: &Pins,
    current_sha1: &str,
    current_url: &str,
) -> Vec<(String, String)> {
    let known = |h: &str| {
        pins.manifest_sha1s
            .iter()
            .any(|pin| pin.eq_ignore_ascii_case(h))
    };
    let mut out = Vec::new();
    if known(current_sha1) {
        out.push((current_sha1.to_ascii_lowercase(), current_url.to_string()));
    }
    for sha in &pins.manifest_sha1s {
        if !sha.eq_ignore_ascii_case(current_sha1) {
            out.push((
                sha.to_ascii_lowercase(),
                format!(
                    "https://piston-meta.mojang.com/v1/packages/{sha}/{}.json",
                    pins.version
                ),
            ));
        }
    }
    out
}

fn version_json(dir: &Path, pins: &Pins) -> Result<Value, String> {
    let path = dir
        .join("versions")
        .join(&pins.version)
        .join(format!("{}.json", pins.version));
    let bytes = fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|_| "Minecraft's version file is unreadable.".into())
}

fn sha1_matches(path: &Path, want: &str) -> bool {
    fs::metadata(path).map(|m| m.is_file()).unwrap_or(false)
        && net::sha1_file(path)
            .map(|got| got.eq_ignore_ascii_case(want))
            .unwrap_or(false)
}

fn text(value: &Value, key: &str) -> Result<String, String> {
    value[key]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| format!("Mojang's files are missing {key:?}"))
}

/// A relative path from Mojang's files, refused if it could leave its folder.
fn relative(path: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(path);
    if path
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        Ok(path)
    } else {
        Err(format!("unsafe path in Mojang's files: {}", path.display()))
    }
}

fn os_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "osx"
    } else {
        "linux"
    }
}

/// Whether a library's rules let this system use it: the last rule that matches decides;
/// with no rules, every system does.
fn allowed(library: &Value, os: &str) -> bool {
    let Some(rules) = library["rules"].as_array() else {
        return true;
    };
    rules
        .iter()
        .rev()
        .find(|rule| rule["os"]["name"].as_str().map_or(true, |name| name == os))
        .map(|rule| rule["action"] == "allow")
        .unwrap_or(false)
}

/// The classifier holding a library's natives for `os`, for versions before 1.19.
fn native_classifier(library: &Value, os: &str) -> Option<String> {
    library["natives"][os]
        .as_str()
        .map(|key| key.replace("${arch}", "64"))
}

/// Downloads the pinned Minecraft version into `dir` (the official layout). Files already
/// there and whole are kept, so a stopped download goes on where it stopped.
fn download_game(
    agent: &ureq::Agent,
    pins: &Pins,
    dir: &Path,
    ctx: &Ctx,
    lo: f32,
    hi: f32,
) -> Result<(), String> {
    let span = hi - lo;
    let at = |fraction: f32| lo + span * fraction.clamp(0.0, 1.0);
    let v = &pins.version;
    ctx.status(format!("Downloading Minecraft {v} from Mojang"));
    ctx.progress(at(0.0));
    let list: Value = agent
        .get(VERSIONS_URL)
        .call()
        .map_err(|e| format!("could not reach Mojang: {}", net::describe_err(&e)))?
        .into_json()
        .map_err(|e| format!("Mojang's version list is unreadable: {e}"))?;
    let entry = list["versions"]
        .as_array()
        .and_then(|vs| vs.iter().find(|e| e["id"] == v.as_str()))
        .ok_or_else(|| format!("Mojang's version list has no Minecraft {v}."))?;
    let current_sha1 = text(entry, "sha1")?;
    let versions = dir.join("versions").join(v);
    let manifest_path = versions.join(format!("{v}.json"));
    let mut chosen: Option<(String, Value)> = None;
    for (sha1, url) in manifest_candidates(pins, &current_sha1, &text(entry, "url")?) {
        let file = FileJob {
            url,
            sha1: sha1.clone(),
            path: manifest_path.clone(),
        };
        if let Err(e) = fetch(agent, &file, None) {
            ctx.log(format!(
                "Horizon: Minecraft {v}'s version file {sha1} could not be fetched: {e}"
            ));
            continue;
        }
        let Ok(manifest) = version_json(dir, pins) else {
            continue;
        };
        if !manifest_is_pinned(pins, &manifest) {
            ctx.log(format!(
                "Horizon: Minecraft {v}'s version file {sha1} does not match the jars this build was made for."
            ));
            continue;
        }
        if !asset_index_known(pins, &manifest) {
            ctx.log(format!(
                "Horizon: Minecraft {v}'s version file {sha1} names an asset index this build does not know."
            ));
            continue;
        }
        chosen = Some((sha1, manifest));
        break;
    }
    let Some((manifest_sha1, manifest)) = chosen else {
        return Err(format!(
            "Mojang's Minecraft {v} is not the one this Horizon build was made for, and none of \
             the version files the build accepts could be fetched from Mojang."
        ));
    };
    if !manifest_sha1.eq_ignore_ascii_case(&current_sha1) {
        ctx.log(format!(
            "Mojang republished Minecraft {v}'s version file; Horizon uses the accepted one ({manifest_sha1})."
        ));
    }

    let client = &manifest["downloads"]["client"];
    let mut files = vec![FileJob {
        url: text(client, "url")?,
        sha1: pins.client_sha1.clone(),
        path: versions.join(format!("{v}.jar")),
    }];
    let os = os_name();
    for library in manifest["libraries"]
        .as_array()
        .ok_or_else(|| "Minecraft's version file lists no libraries.".to_string())?
        .iter()
        .filter(|l| allowed(l, os))
    {
        let native = native_classifier(library, os)
            .map(|key| &library["downloads"]["classifiers"][key.as_str()]);
        for artifact in [Some(&library["downloads"]["artifact"]), native]
            .into_iter()
            .flatten()
            .filter(|a| !a.is_null())
        {
            files.push(FileJob {
                url: text(artifact, "url")?,
                sha1: text(artifact, "sha1")?,
                path: dir
                    .join("libraries")
                    .join(relative(&text(artifact, "path")?)?),
            });
        }
    }
    let logging = &manifest["logging"]["client"]["file"];
    if !logging.is_null() {
        files.push(FileJob {
            url: text(logging, "url")?,
            sha1: text(logging, "sha1")?,
            path: dir
                .join("assets/log_configs")
                .join(relative(&text(logging, "id")?)?),
        });
    }
    ctx.progress(at(0.02));
    fetch_all(agent, files, ctx, at(0.02), at(0.4))?;

    ctx.status("Downloading Minecraft's sounds and languages");
    let index_ref = &manifest["assetIndex"];
    let index_file = FileJob {
        url: text(index_ref, "url")?,
        sha1: text(index_ref, "sha1")?,
        path: dir
            .join("assets/indexes")
            .join(relative(&format!("{}.json", text(index_ref, "id")?))?),
    };
    fetch(agent, &index_file, None)?;
    let index: Value = serde_json::from_slice(
        &fs::read(&index_file.path).map_err(|e| format!("read asset index: {e}"))?,
    )
    .map_err(|_| "Minecraft's asset index is unreadable.".to_string())?;
    let objects = index["objects"]
        .as_object()
        .ok_or_else(|| "Minecraft's asset index lists no files.".to_string())?
        .values()
        .map(|object| {
            let hash = text(object, "hash")?;
            if hash.len() != 40 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("Minecraft's asset index has a bad hash.".to_string());
            }
            let hash = hash.to_ascii_lowercase();
            Ok(FileJob {
                url: format!("{OBJECTS_URL}/{}/{}", &hash[..2], hash),
                path: dir.join("assets/objects").join(&hash[..2]).join(&hash),
                sha1: hash,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    ctx.progress(at(0.42));
    fetch_all(agent, objects, ctx, at(0.42), at(1.0))
}

/// Downloads the pinned server jar to `dest`. Horizon's preparer needs it once.
fn download_server(
    agent: &ureq::Agent,
    manifest: &Value,
    pins: &Pins,
    dest: &Path,
    ctx: &Ctx,
    lo: f32,
    hi: f32,
) -> Result<(), String> {
    if sha1_matches(dest, &pins.server_sha1) {
        return Ok(());
    }
    let server = &manifest["downloads"]["server"];
    if server.is_null() {
        return Err(format!(
            "Minecraft {} lists no server download in its version file.",
            pins.version
        ));
    }
    ctx.status(format!("Downloading the Minecraft {} server", pins.version));
    let span = hi - lo;
    fetch(
        agent,
        &FileJob {
            url: text(server, "url")?,
            sha1: pins.server_sha1.clone(),
            path: dest.to_path_buf(),
        },
        Some(&|done, total| {
            if let Some(total) = total.filter(|t| *t > 0) {
                ctx.progress(lo + span * (done as f32 / total as f32).min(1.0));
            }
        }),
    )
}

/// A Java home of the pinned major version for Horizon's preparer: a matching local Java
/// (`JAVA_HOME`, `PATH`, or one of the usual install folders), else `None` when Mojang's
/// runtime has to be downloaded instead.
fn find_java_home(major: u32) -> Option<PathBuf> {
    for candidate in crate::mc::detect_java_candidates() {
        if crate::mc::java_major(&candidate) == Some(major) {
            if let Some(home) = candidate.parent().and_then(|bin| bin.parent()) {
                return Some(home.to_path_buf());
            }
        }
    }
    None
}

fn java_platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("windows-x64"),
        ("windows", "aarch64") => Some("windows-arm64"),
        ("linux", "x86_64") => Some("linux"),
        ("macos", "aarch64") => Some("mac-os-arm64"),
        ("macos", "x86_64") => Some("mac-os"),
        _ => None,
    }
}

/// Mojang's Java runtime for the preparer, downloaded into `runtimes` as the official
/// launcher lays it out.
fn mojang_java_home(
    agent: &ureq::Agent,
    manifest: &Value,
    major: u32,
    runtimes: &Path,
    ctx: &Ctx,
    lo: f32,
    hi: f32,
) -> Result<Option<PathBuf>, String> {
    if let Some(home) = find_java_home(major) {
        ctx.log(format!(
            "Using the system's Java {major} at {} for Horizon's preparer.",
            home.display()
        ));
        return Ok(Some(home));
    }
    let component = text(&manifest["javaVersion"], "component")?;
    let platform = java_platform().ok_or_else(|| {
        "Mojang has no Java runtime for this computer; install a matching JDK.".to_string()
    })?;
    ctx.status(format!("Downloading Java {major} from Mojang"));
    ctx.progress(lo);
    let index: Value = agent
        .get(JAVA_RUNTIMES_URL)
        .call()
        .map_err(|e| format!("could not reach Mojang: {}", net::describe_err(&e)))?
        .into_json()
        .map_err(|e| format!("Mojang's Java list is unreadable: {e}"))?;
    let entry = &index[platform][component.as_str()][0];
    if entry.is_null() {
        return Err(format!("Mojang has no {component} for {platform}."));
    }
    let manifest_ref = &entry["manifest"];
    let list_path = runtimes.join(format!("{component}-{platform}.json"));
    fetch(
        agent,
        &FileJob {
            url: text(manifest_ref, "url")?,
            sha1: text(manifest_ref, "sha1")?,
            path: list_path.clone(),
        },
        None,
    )?;
    let list: Value = serde_json::from_slice(
        &fs::read(&list_path).map_err(|e| format!("read Java runtime list: {e}"))?,
    )
    .map_err(|_| "Mojang's Java runtime list is unreadable.".to_string())?;
    let root = runtimes.join(component.as_str()).join(platform).join(component.as_str());
    let home = mojang_runtime_home(&root, platform);
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    let mut links: Vec<(PathBuf, String)> = Vec::new();
    let mut executables = Vec::new();
    for (name, file) in list["files"]
        .as_object()
        .ok_or_else(|| "Mojang's Java runtime lists no files.".to_string())?
    {
        let kind = file["type"].as_str().unwrap_or("file");
        let dest = root.join(relative(name)?);
        match kind {
            "directory" => dirs.push(dest),
            "link" => {
                if let Some(target) = file["target"].as_str() {
                    links.push((dest, target.to_string()));
                }
            }
            _ => {
                let raw = &file["downloads"]["raw"];
                files.push(FileJob {
                    url: text(raw, "url")?,
                    sha1: text(raw, "sha1")?,
                    path: dest.clone(),
                });
                if file["executable"].as_bool() == Some(true) {
                    executables.push(dest);
                }
            }
        }
    }
    for dir in dirs {
        fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    fetch_all(agent, files, ctx, lo, hi)?;
    for (path, target) in links {
        make_symlink(&target, &path);
    }
    for path in executables {
        mark_executable(&path);
    }
    mark_executable(&home.join("bin").join(exe("java")));
    mark_executable(&home.join("lib").join("jspawnhelper"));
    Ok(Some(home))
}

/// Where a Mojang Java runtime manifest puts its `bin/` folder. macOS runtimes are
/// bundled as `jre.bundle/Contents/Home/…`; Windows and Linux use the runtime root.
fn mojang_runtime_home(root: &Path, platform: &str) -> PathBuf {
    if platform.starts_with("mac-os") {
        root.join("jre.bundle").join("Contents").join("Home")
    } else {
        root.to_path_buf()
    }
}

#[cfg(unix)]
fn make_symlink(target: &str, link: &Path) {
    if let Some(parent) = link.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::remove_file(link);
    let _ = std::os::unix::fs::symlink(target, link);
}

#[cfg(not(unix))]
fn make_symlink(_target: &str, _link: &Path) {}

// ---------------------------------------------------------------------------
// Downloading with SHA-1 verification
// ---------------------------------------------------------------------------

fn fetch(
    agent: &ureq::Agent,
    file: &FileJob,
    progress: Option<&dyn Fn(u64, Option<u64>)>,
) -> Result<(), String> {
    if sha1_matches(&file.path, &file.sha1) {
        return Ok(());
    }
    if !file.url.starts_with("https://") {
        return Err(format!("refusing a download that is not HTTPS: {}", file.url));
    }
    let mut last = String::new();
    for _ in 0..3 {
        match fetch_once(agent, file, progress) {
            Ok(()) => return Ok(()),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn fetch_once(
    agent: &ureq::Agent,
    file: &FileJob,
    progress: Option<&dyn Fn(u64, Option<u64>)>,
) -> Result<(), String> {
    let parent = file
        .path
        .parent()
        .ok_or_else(|| "bad download path".to_string())?;
    fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    let resp = agent
        .get(&file.url)
        .call()
        .map_err(|e| format!("GET {} failed: {}", file.url, net::describe_err(&e)))?;
    let total = resp
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok());
    let mut reader = resp.into_reader();
    let tmp = file.path.with_extension("part");
    let mut out = fs::File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
    let mut hasher = Sha1::new();
    let mut buf = vec![0u8; 128 * 1024];
    let mut done = 0u64;
    let copy = (|| -> Result<(), String> {
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("download interrupted: {e}"))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])
                .map_err(|e| format!("write {}: {e}", tmp.display()))?;
            done += n as u64;
            if let Some(cb) = progress {
                cb(done, total);
            }
        }
        Ok(())
    })();
    drop(out);
    if let Err(e) = copy {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let got = hex::encode(hasher.finalize());
    if !got.eq_ignore_ascii_case(&file.sha1) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "a file from Mojang failed its SHA-1 check: {}",
            file.url
        ));
    }
    if file.path.exists() {
        let _ = fs::remove_file(&file.path);
    }
    fs::rename(&tmp, &file.path).map_err(|e| format!("rename {}: {e}", file.path.display()))?;
    Ok(())
}

/// Downloads `files` a few at a time, counting finished files into `progress`.
fn fetch_all(
    agent: &ureq::Agent,
    files: Vec<FileJob>,
    ctx: &Ctx,
    lo: f32,
    hi: f32,
) -> Result<(), String> {
    let pending: Vec<&FileJob> = files
        .iter()
        .filter(|f| !sha1_matches(&f.path, &f.sha1))
        .collect();
    if pending.is_empty() {
        return Ok(());
    }
    let total = pending.len();
    let next = AtomicUsize::new(0);
    let error: Mutex<Option<String>> = Mutex::new(None);
    let (tx, rx) = mpsc::channel::<()>();
    let workers = FILES_AT_ONCE.min(total);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let tx = tx.clone();
            let agent = agent.clone();
            let pending = &pending;
            let next = &next;
            let error = &error;
            scope.spawn(move || loop {
                if error.lock().map(|g| g.is_some()).unwrap_or(true) {
                    break;
                }
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(file) = pending.get(index) else {
                    break;
                };
                if let Err(e) = fetch(&agent, file, None) {
                    if let Ok(mut slot) = error.lock() {
                        slot.get_or_insert(e);
                    }
                    break;
                }
                let _ = tx.send(());
            });
        }
        drop(tx);
        let mut done = 0usize;
        while rx.recv().is_ok() {
            done += 1;
            ctx.progress(lo + (hi - lo) * (done as f32 / total as f32));
        }
    });
    match error.into_inner().unwrap_or(None) {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

// ---------------------------------------------------------------------------
// Preparing the build's resources with `horizon-prepare`
// ---------------------------------------------------------------------------

/// Whether the build's resources are complete and current. Newer builds answer with
/// `horizon-prepare --check`; older ones have no such option and are recognised by the
/// resource manifest their prepare step writes.
pub fn is_prepared(build: &Build) -> bool {
    let flags = preparer_flags(build);
    if !has_flag(&flags, "--check") {
        return legacy_resources_dir(build)
            .map(|dir| dir.join("horizon-resources.json").is_file())
            .unwrap_or(false);
    }
    is_prepared_with(build, run_prepare_check)
}

fn run_prepare_check(build: &Build) -> bool {
    let mut cmd = Command::new(build.preparer());
    // The preparer keeps its scratch files in `.local/` beside itself.
    cmd.current_dir(&build.dir);
    rust_common::quiet(&mut cmd);
    cmd.arg("--check")
        .arg("--output")
        .arg(build.prepared_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn is_prepared_with(build: &Build, check: impl FnOnce(&Build) -> bool) -> bool {
    if let Some(proof) = load_boot_cache(build).and_then(|cache| cache.prepared) {
        if proof_current(build, &proof) {
            return true;
        }
    }
    let ready = check(build);
    if ready {
        record_prepared_proof(build);
    } else {
        clear_prepared_proof(build);
    }
    ready
}

fn missing_game_message(pins: &Pins) -> String {
    format!(
        "Horizon builds its resources from Minecraft {v}. Launch Minecraft {v} once in the official \
         launcher, or sign in with Microsoft in Pyre so it can download the {v} files from Mojang.",
        v = pins.version
    )
}

/// Makes the build's resources ready, getting Minecraft's files first if needed. Downloads
/// from Mojang happen only when `allow_download` is true (a signed-in Microsoft account),
/// matching how Horizon's own launcher gates them.
pub fn ensure_prepared(
    agent: &ureq::Agent,
    build: &Build,
    horizon_root: &Path,
    allow_download: bool,
    ctx: &Ctx,
) -> Result<(), String> {
    ctx.status("Checking Horizon's game files");
    if is_prepared(build) {
        ctx.progress(0.95);
        ctx.log("Horizon's prepared resources are up to date.");
        return Ok(());
    }
    let pins = build.pins()?;
    let own = horizon_root.join("minecraft");
    let official = official_minecraft_dir().filter(|d| game_files_complete(d, &pins));
    let (minecraft, freshly_downloaded) = if game_files_complete(&own, &pins) {
        (own.clone(), false)
    } else if let Some(official) = official {
        ctx.log(format!(
            "Using Minecraft {} files from {}",
            pins.version,
            official.display()
        ));
        (official, false)
    } else if allow_download {
        ctx.status(format!(
            "Downloading Minecraft {} files from Mojang",
            pins.version
        ));
        download_game(agent, &pins, &own, ctx, 0.02, 0.28)?;
        (own.clone(), true)
    } else {
        return Err(missing_game_message(&pins));
    };
    let from_official = minecraft != own;
    match prepare_from(agent, build, &pins, &minecraft, horizon_root, ctx, 0.3, 0.97) {
        Ok(()) => Ok(()),
        // The local copy or the official launcher's folder may lack some libraries,
        // assets or sounds: complete our own copy from Mojang (signed-in accounts only)
        // and try once more.
        Err(e) if allow_download && !freshly_downloaded => {
            ctx.log(format!(
                "Preparing Horizon's resources failed ({e}); repairing Pyre's Minecraft {} files from Mojang.",
                pins.version
            ));
            download_game(agent, &pins, &own, ctx, 0.02, 0.28)?;
            prepare_from(agent, build, &pins, &own, horizon_root, ctx, 0.3, 0.97)
        }
        Err(e) if from_official => Err(format!(
            "{e} Sign in with Microsoft in Pyre (or launch Minecraft {} once in the official \
             launcher) and try again.",
            pins.version
        )),
        other => other,
    }
}

fn prepare_from(
    agent: &ureq::Agent,
    build: &Build,
    pins: &Pins,
    minecraft: &Path,
    horizon_root: &Path,
    ctx: &Ctx,
    lo: f32,
    hi: f32,
) -> Result<(), String> {
    let span = hi - lo;
    let manifest = version_json(minecraft, pins)?;
    let server = horizon_root
        .join("server-jars")
        .join(format!("{}.jar", pins.version));
    download_server(agent, &manifest, pins, &server, ctx, lo, lo + span * 0.08)?;
    ctx.status(format!("Checking for Java {}", pins.java_major));
    let java = mojang_java_home(
        agent,
        &manifest,
        pins.java_major,
        &horizon_root.join("runtime"),
        ctx,
        lo + span * 0.08,
        lo + span * 0.25,
    )?;
    run_prepare(
        build,
        minecraft,
        &server,
        java.as_deref(),
        ctx,
        lo + span * 0.27,
        hi,
    )
}

fn short(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(max).collect();
        out.push_str("...");
        out
    }
}

/// Runs `horizon-prepare --prepare`, following its `--progress json` lines.
fn run_prepare(
    build: &Build,
    minecraft: &Path,
    server_jar: &Path,
    java_home: Option<&Path>,
    ctx: &Ctx,
    lo: f32,
    hi: f32,
) -> Result<(), String> {
    ctx.status("Preparing Horizon's game files. This takes a minute or two.");
    let flags = preparer_flags(build);
    let supports = |name: &str| has_flag(&flags, name);
    let mut cmd = Command::new(build.preparer());
    cmd.current_dir(&build.dir);
    rust_common::quiet(&mut cmd);
    cmd.arg("--prepare");
    if supports("--output") {
        cmd.arg("--output").arg(build.prepared_dir());
    }
    if supports("--complete") {
        cmd.arg("--complete");
    }
    if supports("--progress") {
        cmd.args(["--progress", "json"]);
    }
    if supports("--server-jar") {
        cmd.arg("--server-jar").arg(server_jar);
    }
    if supports("--minecraft-dir") {
        cmd.arg("--minecraft-dir").arg(minecraft);
    }
    if supports("--root") {
        cmd.arg("--root").arg(&build.dir);
    }
    if let Some(java) = java_home {
        if supports("--java-home") {
            cmd.arg("--java-home").arg(java);
        }
        // Older preparers find Java themselves through JAVA_HOME and PATH.
        cmd.env("JAVA_HOME", java);
        let existing = std::env::var_os("PATH").unwrap_or_default();
        let paths = std::iter::once(java.join("bin"))
            .chain(std::env::split_paths(&existing));
        if let Ok(joined) = std::env::join_paths(paths) {
            cmd.env("PATH", joined);
        }
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start Horizon's preparer: {e}"))?;

    // Keep the end of stderr for the error message, without letting the pipe fill up.
    let stderr = child.stderr.take();
    let tail = Arc::new(Mutex::new(Vec::<String>::new()));
    let reader = {
        let tail = tail.clone();
        std::thread::spawn(move || {
            if let Some(stderr) = stderr {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    let mut tail = tail.lock().unwrap();
                    tail.push(line);
                    if tail.len() > 20 {
                        tail.remove(0);
                    }
                }
            }
        })
    };

    let mut error: Option<String> = None;
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                if !line.trim().is_empty() {
                    ctx.log(format!("horizon-prepare: {line}"));
                }
                continue;
            };
            if let Some(e) = value["error"].as_str() {
                error = Some(e.to_string());
            } else if let Some(f) = value["fraction"].as_f64() {
                let f = (f as f32).clamp(0.0, 1.0);
                ctx.progress(lo + (hi - lo) * f);
            } else if let Some(m) = value["message"].as_str() {
                ctx.status(m.to_string());
                ctx.log(format!("horizon-prepare: {m}"));
            }
        }
    }
    let status = child
        .wait()
        .map_err(|e| format!("Horizon's preparer could not be waited on: {e}"))?;
    let _ = reader.join();
    if status.success() {
        if supports("--check") {
            if run_prepare_check(build) {
                record_prepared_proof(build);
            } else {
                clear_prepared_proof(build);
            }
        }
        return Ok(());
    }
    let detail = error
        .or_else(|| tail.lock().ok().and_then(|t| t.last().cloned()))
        .unwrap_or_else(|| format!("exit code {:?}", status.code()));
    Err(format!(
        "Horizon could not prepare its game files: {}",
        short(&detail, 240)
    ))
}

// ---------------------------------------------------------------------------
// Launching `horizon-client` through Horizon's Launch API
// ---------------------------------------------------------------------------

/// The options this build's `horizon-client` takes.
fn launch_options(build: &Build) -> Result<Vec<String>, String> {
    let mut cmd = Command::new(build.client());
    rust_common::quiet(&mut cmd);
    let output = cmd
        .arg("--launch-api")
        .current_dir(&build.dir)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("could not run Horizon: {e}"))?;
    if !output.status.success() {
        return Err("this Horizon build has no Launch API, so Pyre cannot start it.".into());
    }
    let reply: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| "Horizon's Launch API reply is unreadable.".to_string())?;
    Ok(reply["options"]
        .as_array()
        .ok_or_else(|| "Horizon's Launch API lists no options.".to_string())?
        .iter()
        .filter_map(|o| o["name"].as_str().map(str::to_string))
        .collect())
}

fn cached_launch_options(build: &Build) -> Result<Vec<String>, String> {
    cached_launch_options_with(build, launch_options)
}

fn cached_launch_options_with(
    build: &Build,
    probe: impl FnOnce(&Build) -> Result<Vec<String>, String>,
) -> Result<Vec<String>, String> {
    let exe = file_identity(&build.client());
    if let Some(exe) = &exe {
        if let Some(cache) = load_boot_cache(build) {
            if let Some(saved) = cache.launch_options {
                if saved.exe == *exe {
                    return Ok(saved.options);
                }
            }
        }
    }
    let options = probe(build)?;
    if let Some(exe) = exe {
        let entry = LaunchCache {
            exe,
            options: options.clone(),
        };
        update_boot_cache(build, |cache| cache.launch_options = Some(entry));
    }
    Ok(options)
}

/// The arguments for a start, from the options the build takes.
fn launch_args(
    options: &[String],
    resources: &Path,
    home: &Path,
    online: bool,
    fullscreen: bool,
) -> Result<Vec<String>, String> {
    let has = |name: &str| options.iter().any(|o| o == name);
    if !has("--resources") {
        return Err(
            "this Horizon build doesn't take --resources, so Pyre cannot start it.".into(),
        );
    }
    let mut args = vec!["--resources".to_string(), resources.display().to_string()];
    for name in ["--game-dir", "--home"] {
        if has(name) {
            args.push(name.to_string());
            args.push(home.display().to_string());
        }
    }
    if online {
        if !has("--session-stdin") {
            return Err(
                "this Horizon build can't receive a sign-in safely (no --session-stdin).".into(),
            );
        }
        args.push("--session-stdin".into());
    }
    if fullscreen && has("--fullscreen") {
        args.push("--fullscreen".into());
    }
    Ok(args)
}

/// The arguments for builds that take the direct form rather than the Launch API. Older
/// Horizon builds read a session file instead of standard input and take a window size.
fn legacy_launch_args(
    flags: &[String],
    resources: &Path,
    session_file: Option<&Path>,
    size: Option<(u32, u32)>,
) -> Result<Vec<String>, String> {
    if !has_flag(flags, "--resources") {
        return Err("this Horizon build doesn't take --resources, so Pyre cannot start it.".into());
    }
    let mut args = vec![
        "--resources".to_string(),
        resources.display().to_string(),
    ];
    if let Some(file) = session_file {
        if !has_flag(flags, "--session-file") {
            return Err(
                "this Horizon build can't receive a sign-in (no --session-file).".into(),
            );
        }
        args.push("--session-file".into());
        args.push(file.display().to_string());
    }
    if let Some((width, height)) = size {
        if has_flag(flags, "--width") && has_flag(flags, "--height") {
            args.push("--width".into());
            args.push(width.to_string());
            args.push("--height".into());
            args.push(height.to_string());
        }
    }
    Ok(args)
}

/// Writes the signed-in account where an older Horizon build reads it once and deletes it.
fn write_session_file(
    dir: &Path,
    session: &crate::config::Session,
) -> Result<PathBuf, String> {
    #[derive(serde::Serialize)]
    struct FileSession<'a> {
        name: &'a str,
        uuid: &'a str,
        access_token: &'a str,
        user_type: &'static str,
        xuid: &'a str,
    }
    fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = dir.join(format!("session-{}-{stamp}.json", std::process::id()));
    let payload = FileSession {
        name: &session.name,
        uuid: &session.uuid,
        access_token: &session.access_token,
        user_type: "msa",
        xuid: &session.xuid,
    };
    let json = serde_json::to_vec(&payload)
        .map_err(|e| format!("encode the Horizon session: {e}"))?;
    fs::write(&path, json).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path)
}

/// The account handed to Horizon on standard input. Only the fields Horizon's Launch API
/// expects; nothing else from Pyre's config is sent.
#[derive(serde::Serialize)]
struct HorizonSession<'a> {
    name: &'a str,
    uuid: &'a str,
    access_token: &'a str,
    user_type: &'static str,
}

/// Starts the game. With `session`, the player can join online-mode servers; without, the
/// game runs offline. Newer builds start through the Launch API; older builds (the tagged
/// releases) take `--resources` directly, a one-shot session file, and an optional window
/// size. The returned child has piped stdout and stderr for the caller to watch (Horizon
/// prints crash report paths to stderr).
pub fn launch(
    build: &Build,
    session: Option<&crate::config::Session>,
    home: &Path,
    fullscreen: bool,
    size: Option<(u32, u32)>,
) -> Result<Child, String> {
    fs::create_dir_all(home).map_err(|e| format!("create {}: {e}", home.display()))?;
    let flags = client_flags(build);
    if has_flag(&flags, "--launch-api") {
        let options = cached_launch_options(build)?;
        let online = session.is_some();
        let args = launch_args(&options, &build.prepared_dir(), home, online, fullscreen)?;
        let mut cmd = Command::new(build.client());
        rust_common::quiet(&mut cmd);
        cmd.args(&args)
            .current_dir(home)
            .stdin(if online { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Could not start Horizon: {e}"))?;
        if let Some(session) = session {
            let payload = HorizonSession {
                name: &session.name,
                uuid: &session.uuid,
                access_token: &session.access_token,
                user_type: "msa",
            };
            let json = serde_json::to_vec(&payload)
                .map_err(|e| format!("encode the Horizon session: {e}"))?;
            let mut stdin = child.stdin.take().expect("stdin is piped");
            // Closing stdin (by dropping it) tells the game the session is complete.
            if let Err(e) = stdin.write_all(&json) {
                let _ = child.kill();
                return Err(format!("could not hand the account to Horizon: {e}"));
            }
        }
        return Ok(child);
    }

    // Tagged releases and early nightlies: prepare wrote `.local/horizon-client/<mc>/`.
    let resources = legacy_resources_dir(build)?;
    let session_file = match session {
        Some(session) => {
            let dir = std::env::temp_dir().join("pyre-horizon");
            Some(write_session_file(&dir, session)?)
        }
        None => None,
    };
    let args = match legacy_launch_args(&flags, &resources, session_file.as_deref(), size) {
        Ok(args) => args,
        Err(e) => {
            if let Some(file) = &session_file {
                let _ = fs::remove_file(file);
            }
            return Err(e);
        }
    };
    let mut cmd = Command::new(build.client());
    rust_common::quiet(&mut cmd);
    cmd.args(&args)
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match cmd.spawn() {
        Ok(child) => Ok(child),
        Err(e) => {
            if let Some(file) = &session_file {
                let _ = fs::remove_file(file);
            }
            Err(format!("Could not start Horizon: {e}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_pins() {
        let pins = Pins::from_lock(&json!({"minecraft": {
            "version": "26.3", "manifest_sha1": "a", "accepted_manifest_sha1": ["b", "c"],
            "accepted_asset_index_sha1": ["i1", "i2"],
            "client_sha1": "cl", "server_sha1": "sv", "java_major": 25
        }}))
        .unwrap();
        assert_eq!(pins.version, "26.3");
        assert_eq!(pins.manifest_sha1s, ["a", "b", "c"]);
        assert_eq!(pins.asset_index_sha1s, ["i1", "i2"]);
        assert_eq!(pins.java_major, 25);
        assert!(Pins::from_lock(&json!({})).is_err());
    }

    #[test]
    fn macos_java_runtime_home_sits_in_the_bundle() {
        let root = Path::new("/r/java-runtime-epsilon/mac-os-arm64/java-runtime-epsilon");
        assert_eq!(
            mojang_runtime_home(root, "mac-os-arm64"),
            root.join("jre.bundle").join("Contents").join("Home")
        );
        assert_eq!(mojang_runtime_home(root, "windows-x64"), root);
    }

    fn pins_for_version_files() -> Pins {
        Pins::from_lock(&json!({"minecraft": {
            "version": "26.3",
            "manifest_sha1": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "accepted_manifest_sha1": [
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "cccccccccccccccccccccccccccccccccccccccc"
            ],
            "accepted_asset_index_sha1": ["1111111111111111111111111111111111111111"],
            "client_sha1": "d1", "server_sha1": "d2", "java_major": 25
        }}))
        .unwrap()
    }

    #[test]
    fn tries_republished_version_files_when_mojang_ships_a_new_one() {
        let pins = pins_for_version_files();
        let current = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
        let candidates = manifest_candidates(&pins, current, "https://example.invalid/26.3.json");
        let shas: Vec<&str> = candidates.iter().map(|(sha, _)| sha.as_str()).collect();
        assert_eq!(
            shas,
            [
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "cccccccccccccccccccccccccccccccccccccccc"
            ]
        );
        assert_eq!(
            candidates[1].1,
            "https://piston-meta.mojang.com/v1/packages/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb/26.3.json"
        );
        // When Mojang's current file is one the build accepts, it is tried first.
        let current = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let candidates = manifest_candidates(&pins, current, "https://example.invalid/26.3.json");
        assert_eq!(candidates[0].0, current);
        assert_eq!(candidates[0].1, "https://example.invalid/26.3.json");
        assert_eq!(candidates.len(), 3);
    }

    #[test]
    fn a_version_file_fits_when_the_jars_match_and_the_index_is_known() {
        let pins = pins_for_version_files();
        let manifest = |index: &str| {
            json!({
                "id": "26.3",
                "downloads": {"client": {"sha1": "d1"}, "server": {"sha1": "d2"}},
                "assetIndex": {"id": "34", "sha1": index}
            })
        };
        let good = manifest("1111111111111111111111111111111111111111");
        assert!(manifest_is_pinned(&pins, &good));
        assert!(asset_index_known(&pins, &good));
        let republished = manifest("2222222222222222222222222222222222222222");
        assert!(manifest_is_pinned(&pins, &republished));
        assert!(!asset_index_known(&pins, &republished));
        let mut wrong_jar = good.clone();
        wrong_jar["downloads"]["client"]["sha1"] = json!("d9");
        assert!(!manifest_is_pinned(&pins, &wrong_jar));
        let mut wrong_id = good.clone();
        wrong_id["id"] = json!("26.4");
        assert!(!manifest_is_pinned(&pins, &wrong_id));
    }

    #[test]
    fn names_nightlies_like_horizon() {
        assert_eq!(
            nightly_version("Nightly 2026-12-13 \u{00b7} 7ec3f5b", "2026-12-14T01:08:56Z"),
            "nightly-2026-12-13-7ec3f5b"
        );
        assert_eq!(
            nightly_version("Nightly", "2026-12-14T01:08:56Z"),
            "nightly-2026-12-14"
        );
    }

    #[test]
    fn library_rules_follow_the_last_match() {
        let any = json!({});
        let linux_only = json!({"rules": [{"action": "allow", "os": {"name": "linux"}}]});
        let not_osx = json!({"rules": [
            {"action": "allow"},
            {"action": "disallow", "os": {"name": "osx"}}
        ]});
        assert!(allowed(&any, "windows"));
        assert!(allowed(&linux_only, "linux"));
        assert!(!allowed(&linux_only, "windows"));
        assert!(allowed(&not_osx, "windows"));
        assert!(!allowed(&not_osx, "osx"));
    }

    #[test]
    fn old_natives_use_this_systems_classifier() {
        let lib = json!({"natives": {"windows": "natives-windows-${arch}"}});
        assert_eq!(
            native_classifier(&lib, "windows").as_deref(),
            Some("natives-windows-64")
        );
        assert_eq!(native_classifier(&lib, "linux"), None);
    }

    #[test]
    fn strips_the_top_folder_and_refuses_escapes() {
        let dest = Path::new("D:/d");
        assert!(strip_top(dest, Path::new("top/../../x")).is_err());
        assert_eq!(strip_top(dest, Path::new("top")).unwrap(), None);
        assert_eq!(
            strip_top(dest, Path::new("top/a/b")).unwrap(),
            Some(PathBuf::from("D:/d").join("a").join("b"))
        );
    }

    #[test]
    fn launch_arguments_only_use_supported_options() {
        let options: Vec<String> = [
            "--resources",
            "--game-dir",
            "--home",
            "--session-stdin",
            "--fullscreen",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let args = launch_args(
            &options,
            Path::new("p"),
            Path::new("h"),
            true,
            true,
        )
        .unwrap();
        assert_eq!(
            args,
            [
                "--resources",
                "p",
                "--game-dir",
                "h",
                "--home",
                "h",
                "--session-stdin",
                "--fullscreen"
            ]
        );
        let offline = launch_args(&options, Path::new("p"), Path::new("h"), false, false).unwrap();
        assert!(!offline.contains(&"--session-stdin".to_string()));
        assert!(launch_args(&[], Path::new("p"), Path::new("h"), false, false).is_err());
    }

    #[test]
    fn reads_progress_lines() {
        let line = r#"{"fraction": 0.5}"#;
        let value: Value = serde_json::from_str(line).unwrap();
        assert_eq!(value["fraction"].as_f64(), Some(0.5));
    }

    fn rel(tag: &str, name: &str, published: &str, assets: &[&str]) -> Release {
        Release {
            tag_name: tag.to_string(),
            name: Some(name.to_string()),
            published_at: Some(published.to_string()),
            assets: assets
                .iter()
                .map(|a| rust_common::Asset {
                    name: a.to_string(),
                    browser_download_url: format!("https://example.invalid/{a}"),
                    size: 0,
                })
                .collect(),
        }
    }

    #[test]
    fn tagged_releases_keep_their_tag() {
        let tagged = rel(
            "v0.2.97",
            "Horizon 0.2.97: Prepare, signs and 16 more fixes",
            "2026-10-28T20:57:32Z",
            &[],
        );
        assert_eq!(version_of(&tagged), "v0.2.97");
        let nightly = rel(
            "nightly",
            "Nightly 2026-12-13 \u{00b7} 7ec3f5b",
            "2026-12-14T01:08:56Z",
            &[],
        );
        assert_eq!(version_of(&nightly), "nightly-2026-12-13-7ec3f5b");
    }

    #[test]
    fn lists_only_tagged_game_builds() {
        let zip = "horizon-windows-x64.zip";
        let sums = ["SHA256SUMS", "SHA256SUMS.sig"];
        let full: Vec<&str> = [zip, sums[0], sums[1]].to_vec();
        let releases = vec![
            rel("nightly", "Nightly 2026-12-13 \u{00b7} 7ec3f5b", "2026-12-14T01:08:56Z", &full),
            rel("v0.2.97", "Horizon 0.2.97", "2026-10-28T20:57:32Z", &full),
            rel("launcher@0.2.110", "Horizon launcher 0.2.110", "2026-12-14T20:51:36Z", &full),
            rel("sdk-abc123", "Mod SDK", "2026-12-14T01:05:33Z", &full),
            rel(
                "v2026.10.23",
                "Horizon 2026.10.23",
                "2026-10-23T00:26:11Z",
                &["SHA256SUMS", "SHA256SUMS.sig", "smoke-test.json"],
            ),
            rel("v0.2.96", "Horizon 0.2.96", "2026-10-28T19:49:53Z", &full),
            rel("v0.2.97", "duplicate", "2026-10-29T00:00:00Z", &full),
        ];
        let builds = select_available(&releases, Some(zip));
        let tags: Vec<&str> = builds.iter().map(|b| b.tag.as_str()).collect();
        assert_eq!(tags, ["v0.2.97", "v0.2.96"]);
        assert_eq!(builds[0].date(), "2026-10-28");
    }

    #[test]
    fn pinned_choice_distinguishes_latest_from_tags() {
        assert_eq!(pinned_version(""), None);
        assert_eq!(pinned_version("  latest "), None);
        assert_eq!(pinned_version("NIGHTLY"), None);
        assert_eq!(pinned_version("v0.2.97"), Some("v0.2.97"));
        assert_eq!(
            pinned_version("nightly-2026-12-13-7ec3f5b"),
            Some("nightly-2026-12-13-7ec3f5b")
        );
        assert!(is_safe_version("v0.2.97"));
        assert!(!is_safe_version("../evil"));
        assert!(!is_safe_version("v1..2"));
        assert!(!is_safe_version(""));
        assert!(is_version_tag("v0.2.97"));
        assert!(!is_version_tag("nightly"));
        assert!(!is_version_tag("vnightly"));
    }

    #[test]
    fn pruning_keeps_the_pinned_build() {
        let dir = std::env::temp_dir().join(format!("pyre-horizon-prune-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for (i, name) in [
            "v0.2.90",
            "v0.2.95",
            "v0.2.97",
            "nightly-2026-12-13-7ec3f5b",
        ]
        .iter()
        .enumerate()
        {
            let build = dir.join(name);
            fs::create_dir_all(&build).unwrap();
            fs::write(build.join(INSTALLED), b"").unwrap();
            std::thread::sleep(Duration::from_millis(25 * (i as u64 + 1)));
        }
        prune(&dir, "nightly-2026-12-13-7ec3f5b", Some("v0.2.90"));
        let left: Vec<String> = installed_in(&dir).into_iter().map(|b| b.version).collect();
        assert!(left.contains(&"v0.2.90".to_string()));
        assert!(left.contains(&"nightly-2026-12-13-7ec3f5b".to_string()));
        assert!(left.contains(&"v0.2.97".to_string()));
        assert!(!left.contains(&"v0.2.95".to_string()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_option_names_in_an_executable() {
        let dir = std::env::temp_dir().join(format!("pyre-horizon-flags-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let exe_path = dir.join("build.exe");
        fs::write(
            &exe_path,
            b"junk--resources PATH junk--session-file PATH junk--width N junk--height N",
        )
        .unwrap();
        let wanted = ["--launch-api", "--resources", "--session-file", "--width", "--height"];
        let flags = exe_flags(&exe_path, &wanted);
        assert_eq!(flags, ["--resources", "--session-file", "--width", "--height"]);
        assert!(has_flag(&flags, "--resources"));
        assert!(!has_flag(&flags, "--launch-api"));
        assert!(exe_flags(&dir.join("missing.exe"), &wanted).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_launch_uses_only_supported_options() {
        let flags: Vec<String> = ["--resources", "--session-file", "--width", "--height"]
            .into_iter()
            .map(String::from)
            .collect();
        let resources = Path::new("C:/h/build/.local/horizon-client/26.3");
        let session = Path::new("C:/tmp/session.json");

        let bare = legacy_launch_args(&flags, resources, None, None).unwrap();
        assert_eq!(bare, ["--resources", "C:/h/build/.local/horizon-client/26.3"]);

        let full = legacy_launch_args(&flags, resources, Some(session), Some((1600, 900))).unwrap();
        assert_eq!(
            full,
            [
                "--resources",
                "C:/h/build/.local/horizon-client/26.3",
                "--session-file",
                "C:/tmp/session.json",
                "--width",
                "1600",
                "--height",
                "900",
            ]
        );

        // A build with no window size options ignores the size instead of failing.
        let narrow: Vec<String> = ["--resources", "--session-file"]
            .into_iter()
            .map(String::from)
            .collect();
        let no_size = legacy_launch_args(&narrow, resources, Some(session), Some((1280, 720))).unwrap();
        assert_eq!(no_size.len(), 4);
        assert!(!no_size.iter().any(|a| a == "--width"));

        // A build with no session support reports it clearly.
        let offline_only: Vec<String> = vec!["--resources".to_string()];
        let err = legacy_launch_args(&offline_only, resources, Some(session), None).unwrap_err();
        assert!(err.contains("session-file"), "{err}");

        // A build with no --resources cannot be started this way.
        let err = legacy_launch_args(&[], resources, None, None).unwrap_err();
        assert!(err.contains("--resources"), "{err}");
    }

    #[test]
    fn writes_the_session_file_legacy_builds_read() {
        let dir = std::env::temp_dir().join(format!("pyre-horizon-session-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let session = crate::config::Session {
            name: "Steve".into(),
            uuid: "00000000-0000-0000-0000-000000000001".into(),
            access_token: "token".into(),
            refresh_token: "refresh".into(),
            user_type: "msa".into(),
            xuid: "2535412345678901".into(),
        };
        let path = write_session_file(&dir, &session).unwrap();
        let read: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(read["name"], "Steve");
        assert_eq!(read["uuid"], "00000000-0000-0000-0000-000000000001");
        assert_eq!(read["access_token"], "token");
        assert_eq!(read["user_type"], "msa");
        assert_eq!(read["xuid"], "2535412345678901");
        assert!(read.get("refresh_token").is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_builds_are_prepared_when_the_resource_manifest_exists() {
        let root = std::env::temp_dir().join(format!("pyre-horizon-legacy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let build = Build {
            version: "v0.2.47".into(),
            dir: root.join("v0.2.47"),
        };
        fs::create_dir_all(&build.dir).unwrap();
        fs::write(
            build.dir.join("research-lock.json"),
            json!({"minecraft": {
                "version": "26.3", "manifest_sha1": "a", "accepted_manifest_sha1": [],
                "accepted_asset_index_sha1": [], "client_sha1": "c", "server_sha1": "s",
                "java_major": 25
            }})
            .to_string(),
        )
        .unwrap();
        let client = build.client();
        let prep = build.preparer();
        fs::write(&client, b"--resources PATH --session-file PATH").unwrap();
        fs::write(&prep, b"--prepare --minecraft-dir PATH").unwrap();
        assert!(!is_prepared(&build));
        let resources = build.dir.join(".local").join("horizon-client").join("26.3");
        fs::create_dir_all(&resources).unwrap();
        fs::write(resources.join("horizon-resources.json"), b"{}").unwrap();
        assert!(is_prepared(&build));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn incomplete_asset_objects_do_not_count_as_game_files() {
        use sha1::Digest as _;
        let sha1_hex = |b: &[u8]| {
            let mut h = Sha1::new();
            h.update(b);
            hex::encode(h.finalize())
        };
        let root = std::env::temp_dir().join(format!(
            "pyre-horizon-complete-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let v = "26.3";
        let client = b"client-jar";
        let server = b"server-jar";
        let index_bytes = br#"{"objects":{"a":{"hash":"8dd6dc9f77b4236bbc6756414783f1b2cfa792f0","size":3}}}"#;
        let index_sha = sha1_hex(index_bytes);
        let manifest = serde_json::json!({
            "id": v,
            "downloads": {
                "client": {"sha1": sha1_hex(client)},
                "server": {"sha1": sha1_hex(server)}
            },
            "assetIndex": {"id": "26", "sha1": index_sha},
            "libraries": []
        });
        let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
        let dir = root.join("minecraft");
        let versions = dir.join("versions").join(v);
        fs::create_dir_all(&versions).unwrap();
        fs::write(versions.join(format!("{v}.jar")), client).unwrap();
        fs::write(versions.join(format!("{v}.json")), &manifest_bytes).unwrap();
        let indexes = dir.join("assets/indexes");
        fs::create_dir_all(&indexes).unwrap();
        fs::write(indexes.join("26.json"), index_bytes).unwrap();
        let pins = Pins {
            version: v.into(),
            manifest_sha1s: vec![sha1_hex(&manifest_bytes)],
            asset_index_sha1s: vec![],
            client_sha1: sha1_hex(client),
            server_sha1: sha1_hex(server),
            java_major: 25,
        };
        assert!(has_game(&dir, &pins));
        assert!(!game_files_complete(&dir, &pins));
        let object = dir.join("assets/objects/8d/8dd6dc9f77b4236bbc6756414783f1b2cfa792f0");
        fs::create_dir_all(object.parent().unwrap()).unwrap();
        fs::write(&object, b"abc").unwrap();
        assert!(game_files_complete(&dir, &pins));
        fs::write(&object, b"ab").unwrap();
        assert!(!game_files_complete(&dir, &pins));
        let _ = fs::remove_dir_all(&root);
    }

    fn boot_test_build(name: &str) -> (Build, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "pyre-horizon-boot-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let build = Build {
            version: "nightly-test".into(),
            dir: root.join("build"),
        };
        fs::create_dir_all(&build.dir).unwrap();
        fs::write(
            build.dir.join("research-lock.json"),
            json!({"minecraft": {
                "version": "26.3", "manifest_sha1": "a", "accepted_manifest_sha1": [],
                "accepted_asset_index_sha1": [], "client_sha1": "c", "server_sha1": "s",
                "java_major": 25
            }})
            .to_string(),
        )
        .unwrap();
        (build, root)
    }

    fn test_png_header(width: u32, height: u32) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend(width.to_be_bytes());
        png.extend(height.to_be_bytes());
        png
    }

    fn write_sentinels(build: &Build) {
        let write = |rel: &str, bytes: &[u8]| {
            let path = build.dir.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        };
        write(
            "prepared/horizon-resources.json",
            br#"{"schema":7,"minecraft":"26.3"}"#,
        );
        write("prepared/horizon-prepare.json", br#"{"output_version":6}"#);
        write(
            "prepared/assets/minecraft/resourcepacks/programmer_art.zip",
            b"zip",
        );
        write(
            "prepared/assets/minecraft/resourcepacks/high_contrast.zip",
            b"zip",
        );
        for face in 0..6 {
            write(
                &format!("{PANORAMA_DIR}/panorama_{face}.png"),
                &test_png_header(64, 64),
            );
        }
        write(&format!("{PANORAMA_DIR}/panorama_overlay.png"), b"overlay");
        write("prepared/assets/minecraft/font/unifont.zip", b"zip");
        write("prepared/assets/pack.mcmeta", b"{}");
        write("prepared/assets/minecraft/sounds.json", b"{}");
    }

    #[test]
    fn boot_cache_caches_flags_and_launch_options_by_exe_identity() {
        let (build, root) = boot_test_build("flags");
        let prep = build.preparer();
        fs::write(&prep, b"junk--check PATH--prepare PATH").unwrap();
        let first = cached_exe_flags(&build, &prep, PREPARER_FLAGS, false);
        assert_eq!(first, ["--prepare", "--check"]);
        // A pure cache hit keeps the file byte-for-byte untouched.
        let cache_path = build.dir.join(BOOT_CACHE);
        let pretty = serde_json::to_vec_pretty(&load_boot_cache(&build).unwrap()).unwrap();
        fs::write(&cache_path, &pretty).unwrap();
        assert_eq!(cached_exe_flags(&build, &prep, PREPARER_FLAGS, false), first);
        assert_eq!(fs::read(&cache_path).unwrap(), pretty);
        // A different executable invalidates the cached flags.
        fs::write(&prep, b"junk--check PATH--prepare PATH--output PATH").unwrap();
        let second = cached_exe_flags(&build, &prep, PREPARER_FLAGS, false);
        assert_eq!(second, ["--prepare", "--check", "--output"]);

        let client = build.client();
        fs::write(&client, b"junk--launch-api PATH").unwrap();
        let options = vec!["--resources".to_string(), "--game-dir".to_string()];
        let calls = std::cell::Cell::new(0);
        let run = |build: &Build| {
            cached_launch_options_with(build, |_| {
                calls.set(calls.get() + 1);
                Ok(options.clone())
            })
        };
        assert_eq!(run(&build).unwrap(), options);
        assert_eq!(run(&build).unwrap(), options);
        assert_eq!(calls.get(), 1);
        // A corrupt cache is ignored and repaired.
        fs::write(&cache_path, b"{ not json").unwrap();
        assert_eq!(run(&build).unwrap(), options);
        assert_eq!(calls.get(), 2);
        assert!(load_boot_cache(&build).is_some());
        // Failed probes are not cached.
        fs::write(&client, b"junk--launch-api PATH changed").unwrap();
        assert!(cached_launch_options_with(&build, |_| Err("no api".into())).is_err());
        assert_eq!(run(&build).unwrap(), options);
        assert_eq!(calls.get(), 3);
        let leftovers: Vec<_> = fs::read_dir(&build.dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn prepared_proof_skips_check_until_an_input_changes() {
        let (build, root) = boot_test_build("proof");
        fs::write(build.preparer(), b"junk--check PATH--prepare PATH").unwrap();
        write_sentinels(&build);
        let checks = std::cell::Cell::new(0);
        let check = |b: &Build| -> bool {
            checks.set(checks.get() + 1);
            panorama_ok(&b.prepared_dir()) && sentinel_sigs(b).iter().all(|s| s.present)
        };
        let cache_path = build.dir.join(BOOT_CACHE);

        assert!(is_prepared_with(&build, &check));
        assert_eq!(checks.get(), 1);
        // Pure cache hit: no check and no rewrite of the cache file.
        let pretty = serde_json::to_vec_pretty(&load_boot_cache(&build).unwrap()).unwrap();
        fs::write(&cache_path, &pretty).unwrap();
        assert!(is_prepared_with(&build, &check));
        assert_eq!(checks.get(), 1);
        assert_eq!(fs::read(&cache_path).unwrap(), pretty);

        // A changed research-lock.json invalidates the proof.
        fs::write(build.dir.join("research-lock.json"), b"{\"minecraft\":{}}").unwrap();
        assert!(is_prepared_with(&build, &check));
        assert_eq!(checks.get(), 2);

        // A missing sentinel fails the check and clears the proof.
        fs::remove_file(build.dir.join("prepared/assets/minecraft/sounds.json")).unwrap();
        assert!(!is_prepared_with(&build, &check));
        assert_eq!(checks.get(), 3);
        assert!(load_boot_cache(&build).unwrap().prepared.is_none());
        assert!(!is_prepared_with(&build, &check));
        assert_eq!(checks.get(), 4);
        write_sentinels(&build);
        assert!(is_prepared_with(&build, &check));
        assert_eq!(checks.get(), 5);

        // A corrupt panorama face fails the check and clears the proof.
        let face = build.dir.join(PANORAMA_DIR).join("panorama_3.png");
        fs::write(&face, test_png_header(1, 1)).unwrap();
        assert!(!panorama_ok(&build.prepared_dir()));
        assert!(!is_prepared_with(&build, &check));
        assert_eq!(checks.get(), 6);
        assert!(load_boot_cache(&build).unwrap().prepared.is_none());
        fs::write(&face, test_png_header(64, 64)).unwrap();
        assert!(panorama_ok(&build.prepared_dir()));
        assert!(is_prepared_with(&build, &check));
        assert_eq!(checks.get(), 7);

        // A different preparer invalidates the proof even with the same resources.
        fs::write(
            build.preparer(),
            b"junk--check PATH--prepare PATH--output PATH--root PATH",
        )
        .unwrap();
        assert!(is_prepared_with(&build, &check));
        assert_eq!(checks.get(), 8);
        let leftovers: Vec<_> = fs::read_dir(&build.dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        let _ = fs::remove_dir_all(&root);
    }
}
