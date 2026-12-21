//! Per-Minecraft-version Java instances with shared settings and resource packs.
//!
//! Selecting a different Java version keeps the old version's `mods/`, `saves/`,
//! `config/`, world data, etc. in `instances/versions/<version>/` and creates a
//! new instance for the newly selected version. `options.txt`, `servers.dat` and
//! `resourcepacks/` are mirrored through `shared/` across all managed Java
//! instances (version instances and modpack instances): the newest edit wins and
//! everything else converges to it.

use crate::config::Paths;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_TREE_DEPTH: usize = 12;
const MAX_TREE_FILES: usize = 4096;
/// Instance-root files kept in sync across all Java instances.
pub const SYNC_FILES: &[&str] = &["options.txt", "servers.dat"];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub resourcepacks_pulled: usize,
    pub resourcepacks_pushed: usize,
    pub settings_pulled: usize,
    pub settings_pushed: usize,
}

#[derive(Clone, Debug)]
pub struct SetupOutcome {
    pub dir: PathBuf,
    pub created: bool,
    pub migrated: bool,
}

/// Filesystem-safe directory name for a Minecraft version id.
pub fn safe_version_key(version: &str) -> String {
    let mut out = String::new();
    for c in version.trim().chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            out.push(c);
        } else {
            out.push('_');
        }
        if out.len() >= 80 {
            break;
        }
    }
    let out = out.trim_matches(|c| c == '.' || c == ' ').to_string();
    if out.is_empty() {
        "default".to_string()
    } else {
        out
    }
}

/// Instance name relative to `instances/`.
pub fn version_instance_name(version: &str) -> String {
    format!("versions/{}", safe_version_key(version))
}

/// Whether `dir` contains at least one entry.
fn has_entries(dir: &Path) -> bool {
    fs::read_dir(dir)
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false)
}

fn is_temp_name(name: &str) -> bool {
    name.contains(".pyre-tmp-")
}

/// Custom copy that preserves the source mtime so "newest edit wins" stays stable.
fn copy_file(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let mtime = fs::metadata(src).and_then(|m| m.modified()).ok();
    let name = dst
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let tmp = dst.with_file_name(format!(".{name}.pyre-tmp-{}", std::process::id()));
    if let Err(e) = fs::copy(src, &tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("copy {} -> {}: {e}", src.display(), dst.display()));
    }
    if let Some(t) = mtime {
        let set = fs::OpenOptions::new()
            .write(true)
            .open(&tmp)
            .and_then(|f| f.set_modified(t));
        if let Err(e) = set {
            let _ = fs::remove_file(&tmp);
            return Err(format!("preserve mtime for {}: {e}", dst.display()));
        }
    }
    if fs::rename(&tmp, dst).is_err() {
        let _ = fs::remove_file(dst);
        if let Err(e) = fs::rename(&tmp, dst) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("replace {}: {e}", dst.display()));
        }
    }
    Ok(())
}

fn copy_tree(src: &Path, dst: &Path, depth: usize, count: &mut usize) -> Result<(), String> {
    if depth > MAX_TREE_DEPTH {
        return Err(format!("folder nesting too deep at {}", src.display()));
    }
    fs::create_dir_all(dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
    let rd = fs::read_dir(src).map_err(|e| format!("read {}: {e}", src.display()))?;
    for entry in rd.flatten() {
        if *count >= MAX_TREE_FILES {
            return Err(format!("too many files under {}", src.display()));
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let s = entry.path();
        let d = dst.join(entry.file_name());
        if ft.is_dir() {
            copy_tree(&s, &d, depth + 1, count)?;
        } else if ft.is_file() {
            copy_file(&s, &d)?;
            *count += 1;
        }
    }
    Ok(())
}

/// Moves entries missing from `dst` out of `src`; conflicts stay in `src`.
fn merge_into(src: &Path, dst: &Path, depth: usize) -> Result<usize, String> {
    if depth > MAX_TREE_DEPTH {
        return Err(format!("folder nesting too deep at {}", src.display()));
    }
    fs::create_dir_all(dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
    let mut moved = 0;
    let rd = fs::read_dir(src).map_err(|e| format!("read {}: {e}", src.display()))?;
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let s = entry.path();
        let d = dst.join(entry.file_name());
        if !d.exists() {
            if fs::rename(&s, &d).is_ok() {
                moved += 1;
            } else if ft.is_dir() {
                let mut count = 0;
                copy_tree(&s, &d, depth + 1, &mut count)?;
                let _ = fs::remove_dir_all(&s);
                moved += 1;
            } else if ft.is_file() {
                copy_file(&s, &d)?;
                let _ = fs::remove_file(&s);
                moved += 1;
            }
        } else if ft.is_dir() && d.is_dir() {
            moved += merge_into(&s, &d, depth + 1)?;
        }
    }
    Ok(moved)
}

/// Moves the old single `instances/java` folder into the version instance so an
/// existing installation is never lost or mixed with another Minecraft version.
pub fn migrate_legacy_instance(paths: &Paths, version: &str) -> Result<bool, String> {
    if version.trim().is_empty() {
        return Ok(false);
    }
    let legacy = paths.instance("java");
    if !legacy.is_dir() || !has_entries(&legacy) {
        return Ok(false);
    }
    let target = paths.version_instance(version);
    if !target.exists() {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        if fs::rename(&legacy, &target).is_ok() {
            return Ok(true);
        }
        let mut count = 0;
        copy_tree(&legacy, &target, 0, &mut count)?;
        let _ = fs::remove_dir_all(&legacy);
        return Ok(true);
    }
    let moved = merge_into(&legacy, &target, 0)?;
    if !has_entries(&legacy) {
        let _ = fs::remove_dir_all(&legacy);
    }
    Ok(moved > 0)
}

/// All Java instance folders that take part in settings/resource-pack sync.
pub fn managed_instance_dirs(paths: &Paths) -> Vec<PathBuf> {
    let mut out = Vec::new();
    collect_instance_children(&paths.versions_root(), false, &mut out);
    collect_instance_children(&paths.packs_root(), true, &mut out);
    out.sort();
    out.dedup();
    out
}

fn collect_instance_children(root: &Path, require_pack_json: bool, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(root) else {
        return;
    };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || is_temp_name(&name) {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() || ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if require_pack_json && !path.join("pack.json").is_file() {
            continue;
        }
        out.push(path);
    }
}

fn collect_files(
    root: &Path,
    rel: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
) -> Result<(), String> {
    if depth > MAX_TREE_DEPTH || out.len() >= MAX_TREE_FILES {
        return Ok(());
    }
    let dir = root.join(rel);
    let rd = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("read {}: {e}", dir.display())),
    };
    let mut entries: Vec<_> = rd
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("read {}: {e}", dir.display()))?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if out.len() >= MAX_TREE_FILES {
            break;
        }
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        if name_s == ".DS_Store" || is_temp_name(&name_s) {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let child = rel.join(&name);
        if ft.is_dir() {
            collect_files(root, &child, depth + 1, out)?;
        } else if ft.is_file() {
            out.push(child);
        }
    }
    Ok(())
}

fn should_copy(src: &Path, dst: &Path) -> bool {
    let Ok(sm) = fs::metadata(src) else {
        return false;
    };
    if !sm.is_file() {
        return false;
    }
    let Ok(dm) = fs::metadata(dst) else {
        return true;
    };
    if !dm.is_file() {
        return true;
    }
    match (sm.modified().ok(), dm.modified().ok()) {
        (Some(st), Some(dt)) => {
            if st > dt {
                true
            } else if st < dt {
                false
            } else {
                sm.len() != dm.len()
            }
        }
        _ => sm.len() != dm.len(),
    }
}

fn sync_resourcepacks(paths: &Paths, instances: &[PathBuf], report: &mut SyncReport) -> Result<(), String> {
    let shared = paths.shared_resourcepacks();
    fs::create_dir_all(&shared)
        .map_err(|e| format!("mkdir {}: {e}", shared.display()))?;

    // Pull every instance's packs into the shared library (newest file wins).
    for inst in instances {
        let rp = inst.join("resourcepacks");
        let mut files = Vec::new();
        collect_files(&rp, Path::new(""), 0, &mut files)?;
        for rel in files {
            let src = rp.join(&rel);
            let dst = shared.join(&rel);
            if should_copy(&src, &dst) {
                copy_file(&src, &dst)?;
                report.resourcepacks_pulled += 1;
            }
        }
    }

    // Mirror the shared library into every instance.
    let mut shared_files = Vec::new();
    collect_files(&shared, Path::new(""), 0, &mut shared_files)?;
    for inst in instances {
        let rp = inst.join("resourcepacks");
        for rel in &shared_files {
            let src = shared.join(rel);
            let dst = rp.join(rel);
            if should_copy(&src, &dst) {
                copy_file(&src, &dst)?;
                report.resourcepacks_pushed += 1;
            }
        }
    }
    Ok(())
}

fn sync_settings_files(paths: &Paths, instances: &[PathBuf], report: &mut SyncReport) -> Result<(), String> {
    let shared_root = paths.shared_root();
    fs::create_dir_all(&shared_root)
        .map_err(|e| format!("mkdir {}: {e}", shared_root.display()))?;
    for name in SYNC_FILES {
        let shared_file = shared_root.join(name);
        for inst in instances {
            let src = inst.join(name);
            if src.is_file() && should_copy(&src, &shared_file) {
                copy_file(&src, &shared_file)?;
                report.settings_pulled += 1;
            }
        }
        if shared_file.is_file() {
            for inst in instances {
                let dst = inst.join(name);
                if should_copy(&shared_file, &dst) {
                    copy_file(&shared_file, &dst)?;
                    report.settings_pushed += 1;
                }
            }
        }
    }
    Ok(())
}

/// Pulls the newest settings and resource packs from all Java instances into
/// `shared/`, then pushes the shared state back to every instance.
pub fn sync_java_state(paths: &Paths) -> Result<SyncReport, String> {
    let instances = managed_instance_dirs(paths);
    let mut report = SyncReport::default();
    sync_resourcepacks(paths, &instances, &mut report)?;
    sync_settings_files(paths, &instances, &mut report)?;
    Ok(report)
}

fn seed_shared_into(paths: &Paths, dir: &Path) -> Result<(), String> {
    let shared_rp = paths.shared_resourcepacks();
    let mut files = Vec::new();
    collect_files(&shared_rp, Path::new(""), 0, &mut files)?;
    for rel in files {
        copy_file(
            &shared_rp.join(&rel),
            &dir.join("resourcepacks").join(&rel),
        )?;
    }
    for name in SYNC_FILES {
        let src = paths.shared_root().join(name);
        if src.is_file() {
            copy_file(&src, &dir.join(name))?;
        }
    }
    Ok(())
}

/// Creates (or finds) the instance for `version`, seeding a new instance with
/// the shared settings and resource packs but none of another version's mods,
/// saves or configs.
pub fn ensure_version_instance(paths: &Paths, version: &str) -> Result<SetupOutcome, String> {
    if version.trim().is_empty() {
        return Err("No Minecraft version is selected for the Java instance.".into());
    }
    let dir = paths.version_instance(version);
    let existed_before = dir.is_dir();
    let migrated = migrate_legacy_instance(paths, version)?;
    let created = !existed_before && !migrated;
    if created {
        sync_java_state(paths)?;
    }
    fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
    for sub in ["mods", "resourcepacks", "shaderpacks", "saves"] {
        let p = dir.join(sub);
        fs::create_dir_all(&p).map_err(|e| format!("mkdir {}: {e}", p.display()))?;
    }
    if created {
        seed_shared_into(paths, &dir)?;
    }
    Ok(SetupOutcome {
        dir,
        created,
        migrated,
    })
}

/// Pushes the active instance's `options.txt` to `shared/` and every other
/// managed Java instance, preserving its mtime.
pub fn publish_options(paths: &Paths, source_instance: &Path) -> Result<(), String> {
    let src = source_instance.join("options.txt");
    if !src.is_file() {
        return Ok(());
    }
    let shared = paths.shared_root();
    fs::create_dir_all(&shared).map_err(|e| format!("mkdir {}: {e}", shared.display()))?;
    copy_file(&src, &shared.join("options.txt"))?;
    for inst in managed_instance_dirs(paths) {
        if inst != source_instance {
            copy_file(&src, &inst.join("options.txt"))?;
        }
    }
    Ok(())
}

/// Removes a resource pack from the shared library and every managed instance.
pub fn remove_resourcepack(paths: &Paths, file: &str) -> Result<usize, String> {
    if file.is_empty()
        || file == "."
        || file == ".."
        || file.contains('/')
        || file.contains('\\')
        || file.contains('\0')
    {
        return Err("Invalid resource pack file name.".into());
    }
    let mut targets = vec![paths.shared_resourcepacks().join(file)];
    for inst in managed_instance_dirs(paths) {
        targets.push(inst.join("resourcepacks").join(file));
    }
    let mut removed = 0;
    for path in targets {
        match fs::remove_file(&path) {
            Ok(()) => removed += 1,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("remove {}: {e}", path.display())),
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn temp_paths(tag: &str) -> Paths {
        let root = std::env::temp_dir().join(format!(
            "pyre-instances-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("instances")).unwrap();
        Paths { root }
    }

    fn set_mtime(path: &Path, secs: u64) {
        let f = fs::OpenOptions::new().write(true).open(path).unwrap();
        f.set_modified(UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    }

    #[test]
    fn version_keys_stay_inside_versions_dir() {
        assert_eq!(version_instance_name("1.21.11"), "versions/1.21.11");
        assert_eq!(safe_version_key("26.4.1"), "26.4.1");
        assert_eq!(safe_version_key(""), "default");
        assert_eq!(safe_version_key(".."), "default");
        assert!(!safe_version_key("../../evil").contains('/'));
        assert!(!safe_version_key("../../evil").contains('\\'));
        assert!(!safe_version_key("a/b:c").contains('/'));
        assert!(!safe_version_key("a/b:c").contains(':'));
    }

    #[test]
    fn migrates_legacy_java_instance_without_losing_files() {
        let paths = temp_paths("legacy");
        let legacy = paths.instance("java");
        fs::create_dir_all(legacy.join("mods")).unwrap();
        fs::create_dir_all(legacy.join("resourcepacks")).unwrap();
        fs::create_dir_all(legacy.join("saves/world")).unwrap();
        fs::write(legacy.join("mods/old.jar"), b"jar").unwrap();
        fs::write(legacy.join("resourcepacks/pack.zip"), b"zip").unwrap();
        fs::write(legacy.join("saves/world/level.dat"), b"level").unwrap();
        fs::write(legacy.join("options.txt"), b"renderDistance:12\n").unwrap();

        let out = ensure_version_instance(&paths, "26.4.1").unwrap();
        assert!(out.migrated);
        assert!(!out.created);
        let target = paths.version_instance("26.4.1");
        assert_eq!(target, out.dir);
        assert_eq!(fs::read(target.join("mods/old.jar")).unwrap(), b"jar");
        assert_eq!(
            fs::read(target.join("resourcepacks/pack.zip")).unwrap(),
            b"zip"
        );
        assert!(target.join("saves/world/level.dat").is_file());
        assert!(target.join("options.txt").is_file());
        assert!(!legacy.exists());
        let _ = fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn new_version_instance_inherits_settings_and_packs_not_mods() {
        let paths = temp_paths("newver");
        let old = paths.version_instance("26.4.1");
        fs::create_dir_all(old.join("mods")).unwrap();
        fs::create_dir_all(old.join("resourcepacks")).unwrap();
        fs::create_dir_all(old.join("saves/world")).unwrap();
        fs::write(old.join("mods/old.jar"), b"jar").unwrap();
        fs::write(old.join("resourcepacks/pack.zip"), b"zip").unwrap();
        fs::write(old.join("saves/world/level.dat"), b"level").unwrap();
        fs::write(old.join("options.txt"), b"renderDistance:10\n").unwrap();
        fs::create_dir_all(paths.shared_resourcepacks()).unwrap();

        let out = ensure_version_instance(&paths, "1.21.11").unwrap();
        assert!(out.created);
        let new = paths.version_instance("1.21.11");
        assert!(new.join("resourcepacks/pack.zip").is_file());
        assert_eq!(
            fs::read_to_string(new.join("options.txt")).unwrap(),
            "renderDistance:10\n"
        );
        assert!(!new.join("mods/old.jar").exists());
        assert!(!new.join("saves/world").exists());
        assert!(old.join("mods/old.jar").is_file());
        assert!(paths.shared_resourcepacks().join("pack.zip").is_file());
        let _ = fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn sync_converges_newest_settings_and_resourcepacks_both_ways() {
        let paths = temp_paths("sync");
        let a = paths.version_instance("26.4.1");
        let b = paths.version_instance("1.21.11");
        for inst in [&a, &b] {
            fs::create_dir_all(inst.join("resourcepacks")).unwrap();
        }
        fs::write(a.join("resourcepacks/from-a.zip"), b"pack-a").unwrap();
        fs::write(a.join("options.txt"), b"renderDistance:8\n").unwrap();
        set_mtime(&a.join("options.txt"), 1_000);

        fs::write(b.join("resourcepacks/from-b.zip"), b"pack-b").unwrap();
        fs::write(b.join("options.txt"), b"renderDistance:16\n").unwrap();
        set_mtime(&b.join("options.txt"), 2_000);

        let report = sync_java_state(&paths).unwrap();
        assert!(report.resourcepacks_pulled >= 2);
        for inst in [&a, &b] {
            assert!(inst.join("resourcepacks/from-a.zip").is_file());
            assert!(inst.join("resourcepacks/from-b.zip").is_file());
        }
        assert!(paths.shared_resourcepacks().join("from-a.zip").is_file());
        assert!(paths.shared_resourcepacks().join("from-b.zip").is_file());
        for inst in [&a, &b] {
            assert_eq!(
                fs::read_to_string(inst.join("options.txt")).unwrap(),
                "renderDistance:16\n"
            );
        }
        assert_eq!(
            fs::read_to_string(paths.shared_root().join("options.txt")).unwrap(),
            "renderDistance:16\n"
        );

        fs::write(a.join("options.txt"), b"renderDistance:24\n").unwrap();
        set_mtime(&a.join("options.txt"), 3_000);
        sync_java_state(&paths).unwrap();
        for inst in [&a, &b] {
            assert_eq!(
                fs::read_to_string(inst.join("options.txt")).unwrap(),
                "renderDistance:24\n"
            );
        }

        let _ = fs::write(&a.join("options.txt"), b"renderDistance:4\n").unwrap();
        set_mtime(&a.join("options.txt"), 4_000);
        publish_options(&paths, &a).unwrap();
        assert_eq!(
            fs::read_to_string(b.join("options.txt")).unwrap(),
            "renderDistance:4\n"
        );
        let _ = fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn removing_a_resourcepack_removes_it_from_shared_and_all_instances() {
        let paths = temp_paths("removepack");
        for version in ["26.4.1", "1.21.11"] {
            let inst = paths.version_instance(version);
            fs::create_dir_all(inst.join("resourcepacks")).unwrap();
        }
        fs::write(
            paths.version_instance("26.4.1").join("resourcepacks/shared.zip"),
            b"zip",
        )
        .unwrap();
        sync_java_state(&paths).unwrap();
        assert!(paths
            .version_instance("1.21.11")
            .join("resourcepacks/shared.zip")
            .is_file());

        let removed = remove_resourcepack(&paths, "shared.zip").unwrap();
        assert_eq!(removed, 3);
        for version in ["26.4.1", "1.21.11"] {
            assert!(!paths
                .version_instance(version)
                .join("resourcepacks/shared.zip")
                .exists());
        }
        assert!(!paths.shared_resourcepacks().join("shared.zip").exists());

        sync_java_state(&paths).unwrap();
        assert!(!paths
            .version_instance("1.21.11")
            .join("resourcepacks/shared.zip")
            .exists());
        assert!(remove_resourcepack(&paths, "../escape").is_err());
        let _ = fs::remove_dir_all(&paths.root);
    }
}
