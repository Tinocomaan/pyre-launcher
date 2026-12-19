use sha1::{Digest, Sha1};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

pub fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .timeout_write(Duration::from_secs(60))
        .user_agent(concat!(
            "Pyre/",
            env!("CARGO_PKG_VERSION"),
            " (Rust Minecraft launcher)"
        ))
        .build()
}

pub fn describe_err(e: &ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, resp) => format!("HTTP {code} from {}", resp.get_url()),
        ureq::Error::Transport(t) => format!("connection problem: {t}"),
    }
}

pub fn sha1_file(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let mut hasher = Sha1::new();
    io::copy(&mut file, &mut hasher).ok()?;
    Some(hex::encode(hasher.finalize()))
}

#[derive(Clone, Debug)]
pub struct Dl {
    pub url: String,
    pub dest: PathBuf,
    pub sha1: Option<String>,
    pub size: Option<u64>,
}

/// Downloads `url` to `dest` atomically. Skips the transfer when the existing
/// file already matches the expected hash (or size when no hash is known).
pub fn download_to(
    agent: &ureq::Agent,
    url: &str,
    dest: &Path,
    sha1: Option<&str>,
    size: Option<u64>,
) -> Result<(), String> {
    if dest.exists() {
        let meta = fs::metadata(dest).map_err(|e| e.to_string())?;
        if meta.is_file() {
            if let Some(want) = sha1 {
                if sha1_file(dest).as_deref() == Some(want) {
                    return Ok(());
                }
            } else if let Some(want_size) = size {
                if meta.len() == want_size {
                    return Ok(());
                }
            } else {
                return Ok(());
            }
        }
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let resp = agent
        .get(url)
        .call()
        .map_err(|e| format!("GET {url} failed: {}", describe_err(&e)))?;
    let tmp = dest.with_extension("pyrepart");
    {
        let mut file = fs::File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
        let mut reader = resp.into_reader();
        io::copy(&mut reader, &mut file).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    }
    if let Some(want) = sha1 {
        let got = sha1_file(&tmp).unwrap_or_default();
        if got != want {
            let _ = fs::remove_file(&tmp);
            return Err(format!("hash mismatch for {}", dest.display()));
        }
    }
    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    fs::rename(&tmp, dest).map_err(|e| format!("rename {}: {e}", dest.display()))?;
    Ok(())
}

/// Downloads all jobs with a small scoped thread pool. Stops starting new work
/// as soon as a job fails; reports `(done, total)` through `progress`.
pub fn parallel_download(
    agent: &ureq::Agent,
    jobs: Vec<Dl>,
    threads: usize,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<(), String> {
    let total = jobs.len();
    if total == 0 {
        return Ok(());
    }
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let errors: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let step = (total / 100).max(1);
    let workers = threads.max(1).min(total);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                if !errors.lock().map(|v| v.is_empty()).unwrap_or(false) {
                    break;
                }
                let idx = next.fetch_add(1, Ordering::Relaxed);
                if idx >= total {
                    break;
                }
                let job = &jobs[idx];
                if let Err(e) = download_to(
                    agent,
                    &job.url,
                    &job.dest,
                    job.sha1.as_deref(),
                    job.size,
                ) {
                    if let Ok(mut list) = errors.lock() {
                        list.push(e);
                    }
                }
                let finished = done.fetch_add(1, Ordering::Relaxed) + 1;
                if finished == total || finished % step == 0 {
                    progress(finished, total);
                }
            });
        }
    });
    let errs = errors.into_inner().unwrap_or_default();
    if errs.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} download(s) failed, first: {}",
            errs.len(),
            errs[0]
        ))
    }
}
