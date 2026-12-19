//! Shared plumbing for the two Rust Edition integrations (Horizon and Cinnabar):
//! GitHub release lookup, SHA-256 checks, verified downloads, progress feedback
//! and quiet child processes.

use crate::net::describe_err;
use ring::digest::{Context as Sha256, SHA256};
use serde::Deserialize;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A GitHub release, reduced to the fields the launcher uses.
#[derive(Clone, Debug, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

impl Release {
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.name == name)
    }

    /// The release title, or the tag when it has none.
    pub fn title(&self) -> &str {
        self.name
            .as_deref()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or(&self.tag_name)
    }
}

/// Callbacks from a background launch job back to the launcher UI. None of them
/// need to be `Sync`: helpers report progress from the job thread only.
pub struct Ctx<'a> {
    on_status: &'a dyn Fn(String),
    on_progress: &'a dyn Fn(f32),
    on_log: &'a dyn Fn(String),
}

impl<'a> Ctx<'a> {
    pub fn new(
        on_status: &'a dyn Fn(String),
        on_progress: &'a dyn Fn(f32),
        on_log: &'a dyn Fn(String),
    ) -> Self {
        Self {
            on_status,
            on_progress,
            on_log,
        }
    }

    pub fn status(&self, s: impl Into<String>) {
        (self.on_status)(s.into());
    }

    pub fn progress(&self, p: f32) {
        (self.on_progress)(p.clamp(0.0, 1.0));
    }

    pub fn log(&self, s: impl Into<String>) {
        (self.on_log)(s.into());
    }
}

/// An HTTP agent for large downloads: the read timeout is generous because a
/// single socket read may wait while the connection is throttled.
pub fn big_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(300))
        .timeout_write(Duration::from_secs(60))
        .user_agent(concat!(
            "Pyre/",
            env!("CARGO_PKG_VERSION"),
            " (Rust Minecraft launcher)"
        ))
        .build()
}

/// `which` is `latest` (GitHub's newest non-prerelease) or `tags/<tag>`.
pub fn github_release(agent: &ureq::Agent, repo: &str, which: &str) -> Result<Release, String> {
    let url = format!("https://api.github.com/repos/{repo}/releases/{which}");
    let resp = agent
        .get(&url)
        .set("Accept", "application/vnd.github+json")
        .set("X-GitHub-Api-Version", "2022-11-28")
        .call()
        .map_err(|e| format!("GitHub release lookup failed: {}", describe_err(&e)))?;
    resp.into_json::<Release>()
        .map_err(|e| format!("GitHub sent a release we could not read: {e}"))
}

/// A small text file, such as `SHA256SUMS`.
pub fn get_text(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    let resp = agent
        .get(url)
        .call()
        .map_err(|e| format!("GET {url} failed: {}", describe_err(&e)))?;
    let mut body = String::new();
    resp.into_reader()
        .take(1 << 20)
        .read_to_string(&mut body)
        .map_err(|e| format!("read {url}: {e}"))?;
    Ok(body)
}

/// The hash for `name` in a `sha256sum`-style file (`<hex>  <name>` or `<hex> *<name>`),
/// in lowercase. Needs exactly one valid line for the name.
pub fn expected_sha256(sums: &str, name: &str) -> Result<String, String> {
    let mut found = None;
    let mut count = 0usize;
    for line in sums.lines() {
        let mut parts = line.split_whitespace();
        let (Some(hash), Some(file), None) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        if file.strip_prefix('*').unwrap_or(file) == name {
            count += 1;
            found = Some(hash);
        }
    }
    match (count, found) {
        (1, Some(hash)) if is_sha256(hash) => Ok(hash.to_ascii_lowercase()),
        (0, _) => Err(format!("the release lists no checksum for {name}")),
        _ => Err(format!("the release has no single valid checksum for {name}")),
    }
}

fn is_sha256(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Streams `url` to `dest` and checks the result against `sha256` before the file
/// takes its final name. Unverified data is removed.
pub fn download_verified(
    agent: &ureq::Agent,
    url: &str,
    dest: &Path,
    sha256: &str,
    on_bytes: &dyn Fn(u64, Option<u64>),
) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err(format!("refusing a download that is not HTTPS: {url}"));
    }
    let parent = dest
        .parent()
        .ok_or_else(|| format!("bad download path: {}", dest.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    let resp = agent
        .get(url)
        .call()
        .map_err(|e| format!("GET {url} failed: {}", describe_err(&e)))?;
    let total = resp
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok());
    let mut reader = resp.into_reader();
    let tmp = dest.with_extension("part");
    let mut file = fs::File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
    let mut hasher = Sha256::new(&SHA256);
    let mut buf = vec![0u8; 256 * 1024];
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
            file.write_all(&buf[..n])
                .map_err(|e| format!("write {}: {e}", tmp.display()))?;
            done += n as u64;
            on_bytes(done, total);
        }
        Ok(())
    })();
    drop(file);
    if let Err(e) = copy {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let actual = hex::encode(hasher.finish().as_ref());
    if actual != sha256 {
        let _ = fs::remove_file(&tmp);
        return Err(
            "The download failed its SHA-256 check, so nothing was installed. Please try again."
                .into(),
        );
    }
    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    fs::rename(&tmp, dest).map_err(|e| format!("rename {}: {e}", dest.display()))?;
    Ok(())
}

/// No console window on Windows, and none of a launcher's AppImage variables in the child.
pub fn quiet(cmd: &mut Command) {
    for name in ["APPIMAGE", "APPDIR", "ARGV0", "OWD"] {
        cmd.env_remove(name);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";

    #[test]
    fn reads_checksums() {
        let sums = format!("{A}  Cinnabar-x64.msi\n{B} *horizon-windows-x64.zip\n");
        assert_eq!(expected_sha256(&sums, "Cinnabar-x64.msi").unwrap(), A);
        assert_eq!(
            expected_sha256(&sums, "horizon-windows-x64.zip").unwrap(),
            B.to_ascii_lowercase()
        );
        assert!(expected_sha256(&format!("{A}  other\n"), "x").is_err());
        assert!(expected_sha256(&format!("{A}  x\n{A}  x\n"), "x").is_err());
        assert!(expected_sha256("abc  x\n", "x").is_err());
    }
}
