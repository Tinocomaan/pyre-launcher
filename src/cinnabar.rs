//! Minecraft: Bedrock Edition through Cinnabar (https://github.com/cinnabar-mc/cinnabar):
//! a Bedrock Edition client written in Rust. Cinnabar does most things itself: Microsoft
//! sign-in, account switching, the EULA prompt, vanilla assets and its own updates. So Pyre:
//!
//! 1. finds an existing install (Windows: `Program Files\Cinnabar\` or
//!    `%LOCALAPPDATA%\Programs\Cinnabar\`; macOS: `~/Applications/Cinnabar.app` or
//!    `/Applications/Cinnabar.app`), or installs the official release from its per-machine MSI
//!    on Windows / its DMG on macOS so Cinnabar's own updater keeps working;
//! 2. starts `cinnabar.exe` on Windows or `Cinnabar.app/Contents/MacOS/cinnabar` on macOS,
//!    and watches for it to exit.
//!
//! Cinnabar is licensed under PolyForm Noncommercial 1.0.0. Pyre downloads the official
//! release from GitHub and never bundles or modifies it.

use crate::rust_common::{self, Ctx, Release};
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

pub const REPO: &str = "cinnabar-mc/cinnabar";
const SUMS: &str = "SHA256SUMS.txt";

/// The release track. `beta` is the newest tagged `vX.Y.Z` release (GitHub's latest);
/// `nightly` is the rolling pre-release rebuilt daily.
pub fn channel_path(channel: &str) -> &'static str {
    if channel.eq_ignore_ascii_case("nightly") {
        "tags/nightly"
    } else {
        "latest"
    }
}

/// The installer for this computer, or `None` where Cinnabar publishes none we support.
/// Windows uses the per-user MSI; macOS uses the DMG (Apple silicon or Intel).
pub fn asset_name() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("Cinnabar-x64.msi"),
        ("windows", "aarch64") => Some("Cinnabar-arm64.msi"),
        ("macos", "aarch64") => Some("Cinnabar-arm64.dmg"),
        ("macos", "x86_64") => Some("Cinnabar-x86_64.dmg"),
        _ => None,
    }
}

/// An installed copy of Cinnabar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Install {
    /// What to run to start the game.
    pub executable: PathBuf,
    /// The folder the game is installed in.
    pub folder: PathBuf,
}

/// What an installed game reports about itself (`cinnabar --update-build-info`).
#[derive(Clone, Debug, Deserialize)]
pub struct BuildInfo {
    pub version: String,
    #[allow(dead_code)]
    #[serde(default)]
    pub number: Option<u64>,
    #[serde(default)]
    pub channel: Option<String>,
}

impl BuildInfo {
    pub fn describe(&self) -> String {
        match &self.channel {
            Some(channel) if !channel.trim().is_empty() => {
                format!("{} ({})", self.version, channel.trim())
            }
            _ => self.version.clone(),
        }
    }
}

/// Folders the official installer uses. On Windows the MSI installs into
/// `Program Files\Cinnabar` for an all-users install, or `%LOCALAPPDATA%\Programs\Cinnabar`
/// when Windows Installer picks the per-user location. On macOS the app bundle lives in
/// `~/Applications/Cinnabar.app` (where Pyre installs it) or `/Applications/Cinnabar.app`.
fn candidate_folders() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if cfg!(target_os = "macos") {
        if let Some(home) = dirs::home_dir() {
            out.push(home.join("Applications").join("Cinnabar.app"));
        }
        out.push(PathBuf::from("/Applications").join("Cinnabar.app"));
        return out;
    }
    let mut add = |p: PathBuf| {
        if !out.contains(&p) {
            out.push(p);
        }
    };
    let mut push = |base: Option<std::ffi::OsString>, tail: &[&str]| {
        let Some(base) = base else { return };
        let mut p = PathBuf::from(base);
        for part in tail {
            p.push(part);
        }
        add(p);
    };
    // A 32-bit process sees the x86 folder as ProgramFiles; the MSI installs into the 64-bit one.
    push(std::env::var_os("ProgramW6432"), &["Cinnabar"]);
    push(std::env::var_os("ProgramFiles"), &["Cinnabar"]);
    push(std::env::var_os("ProgramFiles(x86)"), &["Cinnabar"]);
    push(std::env::var_os("LOCALAPPDATA"), &["Programs", "Cinnabar"]);
    out
}

/// Turns an install folder into a runnable copy, or `None` when the folder has no game.
fn install_from_folder(folder: PathBuf) -> Option<Install> {
    install_from_folder_for(cfg!(target_os = "macos"), folder)
}

fn install_from_folder_for(macos: bool, folder: PathBuf) -> Option<Install> {
    if macos {
        // Cinnabar.app is a regular macOS bundle: Contents/MacOS/cinnabar.
        let macos_dir = folder.join("Contents").join("MacOS");
        for name in ["cinnabar", "Cinnabar"] {
            let executable = macos_dir.join(name);
            if executable.is_file() {
                return Some(Install { executable, folder });
            }
        }
        let mut candidates: Vec<PathBuf> = fs::read_dir(&macos_dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();
        candidates.sort();
        let executable = candidates.into_iter().next()?;
        return Some(Install { executable, folder });
    }
    let executable = folder.join(if cfg!(windows) { "cinnabar.exe" } else { "cinnabar" });
    executable
        .is_file()
        .then_some(Install { executable, folder })
}

/// The installed game, if there is one.
pub fn find_installed() -> Option<Install> {
    for folder in candidate_folders() {
        if let Some(install) = install_from_folder(folder) {
            return Some(install);
        }
    }
    None
}

/// Looks for the installed game right after the installer exits, giving the files a
/// moment to settle before calling it missing.
fn find_installed_settled() -> Option<Install> {
    for attempt in 0..6 {
        if let Some(install) = find_installed() {
            return Some(install);
        }
        if attempt < 5 {
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
    }
    None
}

/// The newest release on `channel`.
pub fn latest(agent: &ureq::Agent, channel: &str) -> Result<Release, String> {
    rust_common::github_release(agent, REPO, channel_path(channel))
}

/// Release tags become file names, so they must be plain.
fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag != "."
        && tag != ".."
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Where Cinnabar keeps worlds, logs, packs and sign-in (not the program):
/// `%LOCALAPPDATA%\Cinnabar` on Windows, `~/Library/Application Support/Cinnabar` on macOS.
pub fn data_dir() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Cinnabar"))
    } else {
        dirs::data_dir().map(|d| d.join("Cinnabar"))
    }
}

/// Asks the installed game for its version. It answers before opening any window.
pub fn build_info(install: &Install) -> Result<BuildInfo, String> {
    let mut cmd = Command::new(&install.executable);
    cmd.current_dir(&install.folder);
    rust_common::quiet(&mut cmd);
    let output = cmd
        .arg("--update-build-info")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("could not run the installed game: {e}"))?;
    if !output.status.success() {
        return Err("the installed game did not report its version".into());
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|_| "the installed game reported an unknown version".to_string())
}

/// Downloads `release`, checks it against the release's `SHA256SUMS.txt`, and installs it
/// with the official installer (MSI on Windows, DMG on macOS).
pub fn ensure_installed(
    agent: &ureq::Agent,
    release: &Release,
    cache_dir: &Path,
    ctx: &Ctx,
) -> Result<Install, String> {
    if let Some(existing) = find_installed() {
        return Ok(existing);
    }
    let Some(name) = asset_name() else {
        return Err("Cinnabar has no release for this computer.".into());
    };
    if !valid_tag(&release.tag_name) {
        return Err(format!("unexpected Cinnabar release tag {:?}", release.tag_name));
    }
    let asset = release
        .asset(name)
        .ok_or_else(|| format!("Cinnabar release {} has no {name}", release.tag_name))?;
    let sums_asset = release
        .asset(SUMS)
        .ok_or_else(|| format!("Cinnabar release {} has no {SUMS}", release.tag_name))?;

    ctx.status("Checking the Cinnabar release");
    let sums = rust_common::get_text(agent, &sums_asset.browser_download_url)?;
    let sha256 = rust_common::expected_sha256(&sums, name)?;

    let dir = cache_dir.join("cinnabar");
    fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let ext = name.rsplit('.').next().unwrap_or("bin");
    let package = dir.join(format!("Cinnabar-{}.{ext}", release.tag_name));
    let mb = asset.size as f64 / (1024.0 * 1024.0);
    ctx.status(format!(
        "Downloading Cinnabar {} ({mb:.0} MB)",
        release.title()
    ));
    rust_common::download_verified(
        agent,
        &asset.browser_download_url,
        &package,
        &sha256,
        &|done, total| {
            if let Some(total) = total.filter(|t| *t > 0) {
                let frac = (done as f32 / total as f32).min(1.0);
                ctx.progress(0.02 + 0.55 * frac);
            }
        },
    )?;

    let result = if cfg!(target_os = "macos") {
        install_dmg(&package, ctx)
    } else {
        install_msi(&package, ctx)
    };
    let _ = fs::remove_file(&package);
    result?;
    find_installed_settled().ok_or_else(|| {
        if cfg!(target_os = "macos") {
            "The installer finished, but Cinnabar.app was not found in ~/Applications or \
             /Applications. Install it from the official DMG and press Launch again."
                .to_string()
        } else {
            "The installer finished, but Cinnabar was not found in Program Files or \
             LocalAppData\\Programs. Install it from the official release and press Launch again."
                .to_string()
        }
    })
}

/// Runs the official MSI installer. Windows asks for permission when needed.
fn install_msi(msi: &Path, ctx: &Ctx) -> Result<(), String> {
    ctx.status("Installing Cinnabar. Windows will ask for permission.");
    ctx.progress(0.62);
    let status = Command::new("msiexec")
        .arg("/i")
        .arg(msi)
        .args(["/passive", "/norestart"])
        .status()
        .map_err(|e| format!("Could not start the Windows Installer: {e}"))?;
    match status.code() {
        // 3010: installed, a restart is needed to finish.
        Some(0) | Some(3010) => Ok(()),
        Some(1602) => Err("The Cinnabar installation was cancelled.".into()),
        Some(code) => Err(format!("The Windows Installer failed (error {code}).")),
        None => Err("The Windows Installer stopped unexpectedly.".into()),
    }
}

/// Mounts the official DMG read-only, copies `Cinnabar.app` into `~/Applications`, detaches
/// the image, and makes sure the bundle's executable keeps its mode. Works on both Intel
/// and Apple silicon Macs (the DMG is matched to the CPU in [`asset_name`]).
fn install_dmg(dmg: &Path, ctx: &Ctx) -> Result<(), String> {
    let Some(home) = dirs::home_dir() else {
        return Err("Could not find your home folder to install Cinnabar.".into());
    };
    ctx.status("Installing Cinnabar into ~/Applications.");
    ctx.progress(0.62);
    let parent = dmg
        .parent()
        .ok_or_else(|| format!("bad DMG path: {}", dmg.display()))?;
    let mount = parent.join(format!("cinnabar-mount-{}", std::process::id()));
    let _ = fs::remove_dir_all(&mount);
    fs::create_dir_all(&mount).map_err(|e| format!("create {}: {e}", mount.display()))?;

    let attached = Command::new("hdiutil")
        .args([
            "attach",
            "-nobrowse",
            "-readonly",
            "-noautoopen",
            "-mountpoint",
        ])
        .arg(&mount)
        .arg(dmg)
        .stdin(Stdio::null())
        .output();
    let attached = match attached {
        Ok(o) if o.status.success() => o,
        Ok(o) => {
            let _ = fs::remove_dir_all(&mount);
            let err = String::from_utf8_lossy(&o.stderr);
            return Err(format!(
                "Could not open the Cinnabar disk image: {}",
                short_detail(&err)
            ));
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&mount);
            return Err(format!(
                "Could not run hdiutil to open the Cinnabar disk image: {e}"
            ));
        }
    };
    let _ = attached;

    let outcome = copy_bundle_from_mount(&mount, &home);
    detach_image(&mount);
    let _ = fs::remove_dir_all(&mount);
    outcome
}

fn copy_bundle_from_mount(mount: &Path, home: &Path) -> Result<(), String> {
    let app = find_dmg_app(mount)?;
    let apps = home.join("Applications");
    fs::create_dir_all(&apps).map_err(|e| format!("create {}: {e}", apps.display()))?;
    let target = apps.join("Cinnabar.app");
    if target.exists() {
        fs::remove_dir_all(&target).map_err(|e| format!("replace {}: {e}", target.display()))?;
    }
    let stage = apps.join(format!(".Cinnabar.app.installing-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage);
    if let Err(e) = copy_dir_all(&app, &stage) {
        let _ = fs::remove_dir_all(&stage);
        return Err(e);
    }
    if let Err(e) = fs::rename(&stage, &target) {
        let _ = fs::remove_dir_all(&stage);
        return Err(format!("move Cinnabar.app into ~/Applications: {e}"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let exe = target.join("Contents").join("MacOS").join("cinnabar");
        if exe.is_file() {
            let _ = fs::set_permissions(&exe, fs::Permissions::from_mode(0o755));
        }
    }
    Ok(())
}

fn find_dmg_app(mount: &Path) -> Result<PathBuf, String> {
    fn is_bundle(path: &Path) -> bool {
        path.extension()
            .map(|ext| ext.eq_ignore_ascii_case("app"))
            .unwrap_or(false)
            && path.join("Contents").join("MacOS").is_dir()
    }
    fn walk(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
        if depth == 0 {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_dir = fs::symlink_metadata(&path)
                .map(|m| m.is_dir())
                .unwrap_or(false);
            if !is_dir {
                continue;
            }
            if is_bundle(&path) {
                found.push(path);
            } else {
                walk(&path, depth - 1, found);
            }
        }
    }
    let direct = mount.join("Cinnabar.app");
    if is_bundle(&direct) {
        return Ok(direct);
    }
    let mut found: Vec<PathBuf> = Vec::new();
    walk(mount, 3, &mut found);
    found.sort();
    found
        .into_iter()
        .next()
        .ok_or_else(|| "The Cinnabar disk image did not contain Cinnabar.app.".to_string())
}

fn detach_image(mount: &Path) {
    let detach = |force: bool| {
        let mut cmd = Command::new("hdiutil");
        cmd.arg("detach");
        if force {
            cmd.arg("-force");
        }
        cmd.arg(mount)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };
    if !detach(false) {
        let _ = detach(true);
    }
}

fn short_detail(text: &str) -> String {
    let line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("unknown error");
    if line.chars().count() <= 180 {
        line.to_string()
    } else {
        let mut out: String = line.chars().take(180).collect();
        out.push_str("...");
        out
    }
}

/// Recursively copies a folder (used to move `Cinnabar.app` out of the DMG), recreating
/// symlinks on Unix and keeping every file's permission bits.
fn copy_dir_all(src: &Path, dest: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(src).map_err(|e| format!("read {}: {e}", src.display()))?;
    if meta.is_dir() {
        fs::create_dir_all(dest).map_err(|e| format!("create {}: {e}", dest.display()))?;
        let _ = fs::set_permissions(dest, meta.permissions());
        let entries = fs::read_dir(src).map_err(|e| format!("read {}: {e}", src.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("read {}: {e}", src.display()))?;
            copy_entry(&entry.path(), &dest.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        copy_entry(src, dest)
    }
}

fn copy_entry(src: &Path, dest: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(src).map_err(|e| format!("read {}: {e}", src.display()))?;
    if meta.file_type().is_symlink() {
        #[cfg(unix)]
        {
            let target =
                fs::read_link(src).map_err(|e| format!("read link {}: {e}", src.display()))?;
            let _ = fs::remove_file(dest);
            std::os::unix::fs::symlink(&target, dest)
                .map_err(|e| format!("link {}: {e}", dest.display()))?;
        }
        return Ok(());
    }
    if meta.is_dir() {
        return copy_dir_all(src, dest);
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    fs::copy(src, dest).map_err(|e| format!("copy {}: {e}", dest.display()))?;
    Ok(())
}

/// Starts the game's home menu, where the player signs in and picks a world or server.
/// `server` (`host:port`) joins that server directly.
pub fn launch(install: &Install, server: Option<&str>) -> Result<Child, String> {
    let mut cmd = Command::new(&install.executable);
    cmd.current_dir(&install.folder);
    rust_common::quiet(&mut cmd);
    if let Some(server) = server {
        cmd.arg("--address").arg(server);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not start Cinnabar: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_must_be_plain() {
        assert!(valid_tag("v0.3.5"));
        assert!(valid_tag("nightly"));
        assert!(!valid_tag(""));
        assert!(!valid_tag(".."));
        assert!(!valid_tag("a/b"));
        assert!(!valid_tag("a b"));
    }

    #[test]
    fn reads_build_info_with_and_without_channel() {
        let a: BuildInfo =
            serde_json::from_str(r#"{"version":"0.3.5","number":42}"#).unwrap();
        assert_eq!(a.describe(), "0.3.5");
        let b: BuildInfo = serde_json::from_str(
            r#"{"version":"0.3.6","number":43,"channel":"nightly"}"#,
        )
        .unwrap();
        assert_eq!(b.describe(), "0.3.6 (nightly)");
    }

    #[test]
    fn channels_pick_the_right_github_endpoint() {
        assert_eq!(channel_path("beta"), "latest");
        assert_eq!(channel_path("nightly"), "tags/nightly");
    }

    #[test]
    fn install_candidates_include_program_files_and_local_programs() {
        let dirs = candidate_folders();
        if cfg!(target_os = "macos") {
            if let Some(home) = dirs::home_dir() {
                assert!(dirs.contains(&home.join("Applications").join("Cinnabar.app")));
            }
            assert!(dirs.contains(&PathBuf::from("/Applications").join("Cinnabar.app")));
            return;
        }
        if let Some(pf) = std::env::var_os("ProgramW6432").or_else(|| std::env::var_os("ProgramFiles")) {
            assert!(dirs.contains(&PathBuf::from(pf).join("Cinnabar")));
        }
        if let Some(la) = std::env::var_os("LOCALAPPDATA") {
            assert!(dirs.contains(&PathBuf::from(la).join("Programs").join("Cinnabar")));
        }
    }

    #[test]
    fn macos_install_finds_executable_inside_the_app_bundle() {
        let bundle = std::env::temp_dir().join(format!("pyre-cinnabar-test-{}", std::process::id()));
        let macos = bundle.join("Contents").join("MacOS");
        let _ = fs::remove_dir_all(&bundle);
        fs::create_dir_all(&macos).unwrap();
        fs::write(macos.join("cinnabar"), b"#!/bin/sh\n").unwrap();
        let found = install_from_folder_for(true, bundle.clone()).expect("bundle is installed");
        assert_eq!(found.executable, macos.join("cinnabar"));
        assert_eq!(found.folder, bundle);
        fs::write(macos.join("helper"), b"x").unwrap();
        fs::remove_file(macos.join("cinnabar")).unwrap();
        let found = install_from_folder_for(true, bundle.clone()).expect("fallback executable");
        assert_eq!(found.executable, macos.join("helper"));
        let _ = fs::remove_dir_all(&bundle);
    }

    #[test]
    fn dmg_app_finder_accepts_bundle_in_mount_root_or_subfolder() {
        let root = std::env::temp_dir().join(format!("pyre-dmg-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let sub = root.join("nested");
        let app = sub.join("Cinnabar.app");
        fs::create_dir_all(app.join("Contents").join("MacOS")).unwrap();
        assert_eq!(find_dmg_app(&root).unwrap(), app);
        let _ = fs::remove_dir_all(&root);
    }
}
