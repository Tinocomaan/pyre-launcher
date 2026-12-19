use crate::config::{Config, GcPreset};
use std::fs;
use std::path::Path;

/// Slugs of the Fabric performance bundle pulled from Modrinth.
pub const FPS_PACK: &[&str] = &[
    "sodium",
    "lithium",
    "ferrite-core",
    "immediatelyfast",
    "entityculling",
    "krypton",
    "dynamic-fps",
    "fabric-api",
];

/// JVM flags for the selected preset. ZGC silently falls back to Aikar flags on
/// Java versions that do not ship it.
pub fn jvm_args(cfg: &Config, java_major: Option<u32>) -> Vec<String> {
    let ram = cfg.ram_mb.clamp(512, 65_536);
    let mut args = vec![format!("-Xmx{ram}M"), format!("-Xms{ram}M")];

    let mut gc = cfg.gc;
    if gc == GcPreset::Zgc {
        if let Some(major) = java_major {
            if major < 21 {
                gc = GcPreset::Aikar;
            }
        }
    }

    let mut has_pretouch = false;
    match gc {
        GcPreset::Aikar => {
            for f in [
                "-XX:+UseG1GC",
                "-XX:+ParallelRefProcEnabled",
                "-XX:MaxGCPauseMillis=37",
                "-XX:+UnlockExperimentalVMOptions",
                "-XX:G1NewSizePercent=30",
                "-XX:G1MaxNewSizePercent=40",
                "-XX:G1HeapRegionSize=8M",
                "-XX:G1ReservePercent=20",
                "-XX:G1HeapWastePercent=5",
                "-XX:G1MixedGCCountTarget=4",
                "-XX:G1MixedGCLiveThresholdPercent=90",
                "-XX:G1RSetUpdatingPauseTimePercent=5",
                "-XX:InitiatingHeapOccupancyPercent=15",
                "-XX:SurvivorRatio=32",
                "-XX:MaxTenuringThreshold=1",
                "-XX:+PerfDisableSharedMem",
                "-XX:+AlwaysPreTouch",
            ] {
                args.push(f.to_string());
            }
            has_pretouch = true;
        }
        GcPreset::Tuned => {
            for f in [
                "-XX:+UseG1GC",
                "-XX:+ParallelRefProcEnabled",
                "-XX:MaxGCPauseMillis=50",
                "-XX:+UnlockExperimentalVMOptions",
                "-XX:+DisableExplicitGC",
                "-XX:+AlwaysPreTouch",
            ] {
                args.push(f.to_string());
            }
            has_pretouch = true;
        }
        GcPreset::Zgc => {
            args.push("-XX:+UseZGC".to_string());
            if let Some(major) = java_major {
                if (21..=22).contains(&major) {
                    args.push("-XX:+ZGenerational".to_string());
                }
            }
        }
        GcPreset::Off => {}
    }
    if cfg.always_pretouch && !has_pretouch {
        args.push("-XX:+AlwaysPreTouch".to_string());
    }
    if cfg.string_dedup && matches!(gc, GcPreset::Aikar | GcPreset::Tuned) {
        args.push("-XX:+UseStringDeduplication".to_string());
    }
    args
}

/// Key/value pairs merged into the instance `options.txt` before launch.
pub fn options_overrides(cfg: &Config) -> Vec<(&'static str, String)> {
    vec![
        ("renderDistance", cfg.render_distance.clamp(2, 32).to_string()),
        (
            "simulationDistance",
            cfg.simulation_distance.clamp(5, 32).to_string(),
        ),
        ("maxFps", cfg.max_fps.min(1000).to_string()),
        ("graphicsMode", if cfg.graphics_fast { "0" } else { "1" }.to_string()),
        ("particles", cfg.particles.min(2).to_string()),
        ("entityShadows", cfg.entity_shadows.to_string()),
        ("fullscreen", cfg.fullscreen.to_string()),
        ("enableVsync", cfg.enable_vsync.to_string()),
    ]
}

/// Merge-writes only the tuned keys into `options.txt`, preserving everything
/// else the player configured in-game.
pub fn apply_options_txt(game_dir: &Path, cfg: &Config) -> Result<(), String> {
    fs::create_dir_all(game_dir).map_err(|e| format!("mkdir game dir: {e}"))?;
    let path = game_dir.join("options.txt");
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let overrides = options_overrides(cfg);
    let mut seen = vec![false; overrides.len()];
    let mut lines: Vec<String> = Vec::new();
    for line in existing.lines() {
        let mut replaced = false;
        for (i, (key, value)) in overrides.iter().enumerate() {
            if let Some(rest) = line.strip_prefix(key) {
                if rest.starts_with(':') {
                    lines.push(format!("{key}:{value}"));
                    seen[i] = true;
                    replaced = true;
                    break;
                }
            }
        }
        if !replaced {
            lines.push(line.to_string());
        }
    }
    for (i, (key, value)) in overrides.iter().enumerate() {
        if !seen[i] {
            lines.push(format!("{key}:{value}"));
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    fs::write(&path, out).map_err(|e| format!("write options.txt: {e}"))?;
    Ok(())
}
