//! In-place self-updater driven by GitHub Releases on the public Pyre repo.
//!
//! A release publishes `Pyre-<version>-windows-x64.exe`,
//! `Pyre-<version>-macos-universal.zip` and a `SHA256SUMS.txt` asset. The update
//! downloads the asset for this OS, checks its SHA-256, stages a small helper
//! script, then asks the app to exit; the helper waits for the process to end,
//! swaps the executable or `Pyre.app` bundle in place, cleans up and relaunches.

use crate::config::Paths;
use crate::net::describe_err;
use crate::rust_common::{self, download_verified};
use serde::Deserialize;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

pub const REPO: &str = "Tinocomaan/pyre-launcher";

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub tag: String,
    pub asset_name: String,
    pub asset_url: String,
    pub sha256: String,
    pub size: u64,
    pub notes: String,
}

#[derive(Deserialize, Debug, Default)]
struct LatestRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<rust_common::Asset>,
}

pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let t = s.trim().trim_start_matches(['v', 'V']);
    let core = t.split(['-', '+']).next()?;
    let mut it = core.split('.');
    let major = it.next()?.parse().ok()?;
    let minor = it.next().unwrap_or("0").parse().ok()?;
    let patch = it.next().unwrap_or("0").parse().ok()?;
    if it.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(c), Some(cur)) => c > cur,
        _ => false,
    }
}

pub fn asset_name_for(os: &str, version: &str) -> String {
    if os == "macos" {
        format!("Pyre-{version}-macos-universal.zip")
    } else {
        format!("Pyre-{version}-windows-x64.exe")
    }
}

fn target_os() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else {
        "windows"
    }
}

fn evaluate(
    rel: &LatestRelease,
    current: &str,
    sums: Option<&str>,
    os: &str,
) -> Result<Option<UpdateInfo>, String> {
    let tag = rel.tag_name.trim();
    if tag.is_empty() {
        return Err("The latest GitHub release has no tag.".into());
    }
    if !is_newer(tag, current) {
        return Ok(None);
    }
    let version = tag.trim_start_matches(['v', 'V']).to_string();
    let name = asset_name_for(os, &version);
    let asset = rel
        .assets
        .iter()
        .find(|a| a.name == name)
        .ok_or_else(|| format!("Release {tag} does not include {name}."))?;
    let sums = sums.ok_or_else(|| format!("Release {tag} has no SHA256SUMS.txt asset."))?;
    let sha256 = rust_common::expected_sha256(sums, &name)?;
    if !asset.browser_download_url.starts_with("https://") {
        return Err("The release asset URL is not HTTPS.".into());
    }
    let notes: String = rel
        .body
        .as_deref()
        .unwrap_or("")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(240)
        .collect();
    Ok(Some(UpdateInfo {
        version,
        tag: tag.to_string(),
        asset_name: name,
        asset_url: asset.browser_download_url.clone(),
        sha256,
        size: asset.size,
        notes,
    }))
}

/// Asks GitHub for the newest release. `Ok(None)` means Pyre is already current.
pub fn check(agent: &ureq::Agent) -> Result<Option<UpdateInfo>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let rel: LatestRelease = agent
        .get(&url)
        .set("Accept", "application/vnd.github+json")
        .set("X-GitHub-Api-Version", "2022-11-28")
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(404, _) => "No Pyre release has been published yet.".to_string(),
            other => format!("Update check failed: {}", describe_err(&other)),
        })?
        .into_json()
        .map_err(|e| format!("GitHub sent a release Pyre could not read: {e}"))?;
    if !is_newer(&rel.tag_name, current_version()) {
        return Ok(None);
    }
    let sums = match rel.assets.iter().find(|a| a.name == "SHA256SUMS.txt") {
        Some(asset) if asset.browser_download_url.starts_with("https://") => {
            Some(rust_common::get_text(agent, &asset.browser_download_url)?)
        }
        _ => None,
    };
    evaluate(&rel, current_version(), sums.as_deref(), target_os())
}

/// Downloads the release asset, verifies its SHA-256, then hands the swap to a
/// detached helper that relaunches Pyre once this process has exited.
pub fn download_and_apply(
    agent: &ureq::Agent,
    paths: &Paths,
    info: &UpdateInfo,
    on_bytes: &dyn Fn(u64, Option<u64>),
    log: &dyn Fn(String),
) -> Result<(), String> {
    let dir = paths.updates_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let asset = dir.join(&info.asset_name);
    let fallback_total = (info.size > 0).then_some(info.size);
    let cb = |done: u64, total: Option<u64>| on_bytes(done, total.or(fallback_total));
    download_verified(agent, &info.asset_url, &asset, &info.sha256, &cb)?;
    log(format!(
        "Downloaded {} and matched its SHA-256.",
        info.asset_name
    ));
    apply(paths, &asset, &info.version, log)
}

fn apply(paths: &Paths, asset: &Path, version: &str, log: &dyn Fn(String)) -> Result<(), String> {
    #[cfg(windows)]
    {
        apply_windows(paths, asset, version, log)
    }
    #[cfg(target_os = "macos")]
    {
        apply_macos(paths, asset, version, log)
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        let _ = (paths, asset, version, log);
        Err("In-place updates are supported on Windows and macOS.".into())
    }
}

#[cfg(windows)]
fn apply_windows(
    paths: &Paths,
    asset: &Path,
    version: &str,
    log: &dyn Fn(String),
) -> Result<(), String> {
    let current = std::env::current_exe().map_err(|e| format!("locate running Pyre.exe: {e}"))?;
    let parent = current
        .parent()
        .ok_or("The running Pyre.exe has no parent folder.")?;
    probe_writable(parent, "Move Pyre.exe somewhere your user account can update.")?;
    let dir = paths.updates_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let staged = dir.join(format!("Pyre-{version}.exe"));
    if staged != asset {
        let _ = fs::remove_file(&staged);
        fs::copy(asset, &staged).map_err(|e| format!("stage downloaded exe: {e}"))?;
    }
    let old = current.with_extension("exe.old");
    let script = dir.join(format!("apply-{version}.cmd"));
    let text = format!(
        concat!(
            "@echo off\r\n",
            "setlocal\r\n",
            "powershell -NoProfile -ExecutionPolicy Bypass -Command \"Wait-Process -Id {pid} -Timeout 90 -ErrorAction SilentlyContinue\" >nul 2>&1\r\n",
            ":swap\r\n",
            "move /y \"{cur}\" \"{old}\" >nul 2>&1\r\n",
            "if errorlevel 1 (\r\n",
            "  ping -n 2 127.0.0.1 >nul\r\n",
            "  goto swap\r\n",
            ")\r\n",
            ":place\r\n",
            "move /y \"{staged}\" \"{cur}\" >nul 2>&1\r\n",
            "if errorlevel 1 (\r\n",
            "  ping -n 2 127.0.0.1 >nul\r\n",
            "  goto place\r\n",
            ")\r\n",
            "start \"\" \"{cur}\"\r\n",
            "del /f /q \"{old}\" >nul 2>&1\r\n",
            "(goto) 2>nul & del \"%~f0\"\r\n"
        ),
        pid = std::process::id(),
        cur = current.display(),
        old = old.display(),
        staged = staged.display(),
    );
    fs::write(&script, text).map_err(|e| format!("write update helper: {e}"))?;
    let mut cmd = Command::new("cmd.exe");
    cmd.arg("/C")
        .arg(&script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    rust_common::quiet(&mut cmd);
    cmd.spawn()
        .map_err(|e| format!("start update helper: {e}"))?;
    log(format!(
        "Update helper started; Pyre will swap the exe and restart as v{version}."
    ));
    Ok(())
}

#[cfg(target_os = "macos")]
fn apply_macos(
    paths: &Paths,
    asset: &Path,
    version: &str,
    log: &dyn Fn(String),
) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let current = std::env::current_exe().map_err(|e| format!("locate running Pyre: {e}"))?;
    let app = current
        .ancestors()
        .find(|p| p.extension().and_then(|e| e.to_str()) == Some("app"))
        .ok_or("Pyre is not running from a Pyre.app bundle, so it cannot update itself. Use the packaged Pyre.app.")?
        .to_path_buf();
    let parent = app.parent().ok_or("Pyre.app has no parent folder.")?;
    probe_writable(
        parent,
        "Move Pyre.app to ~/Applications or /Applications so it can update itself.",
    )?;
    let work = paths.updates_dir().join(format!("macos-{version}"));
    if work.exists() {
        let _ = fs::remove_dir_all(&work);
    }
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let status = Command::new("ditto")
        .arg("-x")
        .arg("-k")
        .arg(asset)
        .arg(&work)
        .status()
        .map_err(|e| format!("run ditto: {e}"))?;
    if !status.success() {
        return Err("ditto could not unpack the downloaded update zip.".into());
    }
    let new_app = work.join("Pyre.app");
    if !new_app.join("Contents/MacOS/pyre").is_file() {
        return Err("The update zip does not contain Pyre.app/Contents/MacOS/pyre.".into());
    }
    let old = parent.join(format!(
        "{}.old",
        app.file_name().and_then(|s| s.to_str()).unwrap_or("Pyre.app")
    ));
    let script = paths.updates_dir().join(format!("apply-{version}.sh"));
    let q = |p: &Path| format!("'{}'", p.display().to_string().replace('\'', "'\\''"));
    let text = format!(
        concat!(
            "#!/bin/sh\n",
            "PID={pid}\n",
            "while kill -0 \"$PID\" 2>/dev/null; do sleep 0.2; done\n",
            "rm -rf {old}\n",
            "mv {app} {old} || exit 1\n",
            "mv {new} {app} || {{ mv {old} {app}; exit 1; }}\n",
            "xattr -dr com.apple.quarantine {app} 2>/dev/null || true\n",
            "open {app}\n",
            "rm -rf {old} {work}\n",
            "rm -f \"$0\" 2>/dev/null || true\n"
        ),
        pid = std::process::id(),
        old = q(&old),
        app = q(&app),
        new = q(&new_app),
        work = q(&work),
    );
    fs::write(&script, text).map_err(|e| format!("write update helper: {e}"))?;
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("chmod update helper: {e}"))?;
    let mut cmd = Command::new("/bin/sh");
    cmd.arg(&script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn()
        .map_err(|e| format!("start update helper: {e}"))?;
    log(format!(
        "Update helper started; Pyre will replace Pyre.app and reopen as v{version}."
    ));
    Ok(())
}

fn probe_writable(dir: &Path, hint: &str) -> Result<(), String> {
    let probe = dir.join(format!(".pyre-update-probe-{}.tmp", std::process::id()));
    fs::write(&probe, b"ok").map_err(|e| {
        format!(
            "Cannot write to {} ({e}). {hint}",
            dir.display()
        )
    })?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUM: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn release(tag: &str, assets: &[(&str, u64)]) -> LatestRelease {
        LatestRelease {
            tag_name: tag.into(),
            body: Some("Faster installs\nBetter packs\n".into()),
            assets: assets
                .iter()
                .map(|(n, s)| rust_common::Asset {
                    name: n.to_string(),
                    browser_download_url: format!("https://github.com/x/y/releases/download/{tag}/{n}"),
                    size: *s,
                })
                .collect(),
        }
    }

    #[test]
    fn compares_versions() {
        assert_eq!(parse_version("v0.3.0"), Some((0, 3, 0)));
        assert_eq!(parse_version("1.2"), Some((1, 2, 0)));
        assert_eq!(parse_version("0.10.0-beta"), Some((0, 10, 0)));
        assert!(parse_version("nope").is_none());
        assert!(is_newer("v0.3.0", "0.2.0"));
        assert!(!is_newer("v0.2.0", "0.2.0"));
        assert!(!is_newer("v0.1.9", "0.2.0"));
    }

    #[test]
    fn picks_asset_for_each_os() {
        assert_eq!(asset_name_for("windows", "0.3.0"), "Pyre-0.3.0-windows-x64.exe");
        assert_eq!(
            asset_name_for("macos", "0.3.0"),
            "Pyre-0.3.0-macos-universal.zip"
        );
    }

    #[test]
    fn evaluates_newer_release_with_checksum() {
        let rel = release(
            "v0.3.0",
            &[
                ("Pyre-0.3.0-windows-x64.exe", 1234),
                ("Pyre-0.3.0-macos-universal.zip", 5678),
            ],
        );
        let sums = format!("{SUM}  Pyre-0.3.0-windows-x64.exe\n");
        let info = evaluate(&rel, "0.2.0", Some(&sums), "windows")
            .unwrap()
            .unwrap();
        assert_eq!(info.version, "0.3.0");
        assert_eq!(info.asset_name, "Pyre-0.3.0-windows-x64.exe");
        assert_eq!(info.sha256, SUM);
        assert_eq!(info.notes, "Faster installs Better packs");
        assert!(evaluate(&rel, "0.3.0", Some(&sums), "windows")
            .unwrap()
            .is_none());
        assert!(evaluate(&rel, "0.2.0", Some(&sums), "macos").is_err());
        assert!(evaluate(&rel, "0.2.0", None, "windows").is_err());
    }
}
