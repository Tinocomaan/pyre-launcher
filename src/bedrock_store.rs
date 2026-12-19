//! Bedrock Edition add-on store backed by CurseForge's Bedrock game (id 78022)
//! through the keyless `api.curse.tools` mirror. Downloaded packages
//! (`.mcaddon`, `.mcpack`, `.mcworld`, ...) are kept in `<Pyre data>/bedrock/addons/`
//! and can be handed to Minecraft's importer with one click.

use crate::cf;
use crate::mods::{ModHit, ModVersion};
use crate::net::download_to;
use serde_json::Value;
use std::fs;
use std::path::Path;

pub const GAME_ID: u32 = 78022;

/// (slug, label, CurseForge class id) for Minecraft Bedrock on CurseForge.
pub const CLASSES: [(&str, &str, u32); 5] = [
    ("addons", "Add-ons", 4984),
    ("texture-packs", "Texture Packs", 6929),
    ("maps", "Maps", 6913),
    ("skins", "Skins", 6925),
    ("scripts", "Scripts", 6940),
];

pub fn class_id(slug: &str) -> u32 {
    CLASSES
        .iter()
        .find(|(s, _, _)| *s == slug)
        .map(|(_, _, id)| *id)
        .unwrap_or(4984)
}

pub fn class_label(slug: &str) -> &'static str {
    CLASSES
        .iter()
        .find(|(s, _, _)| *s == slug)
        .map(|(_, label, _)| *label)
        .unwrap_or("Add-ons")
}

pub fn is_bedrock_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        ".mcaddon",
        ".mcpack",
        ".mcworld",
        ".mctemplate",
        ".mcstructure",
        ".mcskin",
    ]
    .iter()
    .any(|x| lower.ends_with(x))
}

/// Keeps an archive name to a single safe file name ending in a Bedrock extension.
pub fn safe_archive_name(name: &str) -> Result<String, String> {
    let base = cf::safe_file_name(name)?;
    if base.len() > 180 {
        return Err("The store listed a file name that is too long.".into());
    }
    if !is_bedrock_file(&base) {
        return Err(format!(
            "{base} is not a Bedrock add-on, texture pack, map or skin package."
        ));
    }
    Ok(base)
}

fn parse_hits(v: &Value, cid: u32, class_slug: &str) -> Vec<ModHit> {
    let mut out = Vec::new();
    let Some(arr) = v["data"].as_array() else {
        return out;
    };
    for m in arr {
        let Some(id) = m["id"].as_u64() else {
            continue;
        };
        // The mirror occasionally ignores classId; keep results inside the class.
        if let Some(c) = m["classId"].as_u64() {
            if c != cid as u64 {
                continue;
            }
        }
        let author = m["authors"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|a| a["name"].as_str())
            .unwrap_or("")
            .to_string();
        let icon = m["logo"]["thumbnailUrl"]
            .as_str()
            .or_else(|| m["logo"]["url"].as_str())
            .unwrap_or("")
            .to_string();
        out.push(ModHit {
            source: "Bedrock".into(),
            id: id.to_string(),
            title: m["name"].as_str().unwrap_or("?").to_string(),
            author,
            description: m["summary"].as_str().unwrap_or("").to_string(),
            downloads: m["downloadCount"].as_u64().unwrap_or(0),
            project_type: "bedrock".into(),
            icon_url: icon,
            horizon_kind: class_label(class_slug).to_string(),
        });
    }
    out
}

pub fn search(
    agent: &ureq::Agent,
    query: &str,
    class_slug: &str,
    limit: u32,
) -> Result<Vec<ModHit>, String> {
    let cid = class_id(class_slug);
    let mut path = format!(
        "/mods/search?gameId={GAME_ID}&classId={cid}&pageSize={limit}&sortField=2&sortOrder=desc"
    );
    let q = query.trim();
    if !q.is_empty() {
        path.push_str(&format!("&searchFilter={}", cf::url_encode(q)));
    }
    let v = cf::get_json(agent, &path)?;
    Ok(parse_hits(&v, cid, class_slug))
}

pub fn versions(agent: &ureq::Agent, project_id: &str) -> Result<Vec<ModVersion>, String> {
    let v = cf::get_json(agent, &format!("/mods/{project_id}/files?pageSize=50"))?;
    let mut out = Vec::new();
    if let Some(arr) = v["data"].as_array() {
        for raw in arr {
            let f = cf::parse_file(raw);
            if f.id == 0 {
                continue;
            }
            let fname = if f.file_name.is_empty() {
                format!("{}.mcaddon", f.id)
            } else {
                f.file_name.clone()
            };
            if !is_bedrock_file(&fname) {
                continue;
            }
            let name = if f.display_name.is_empty() {
                fname.clone()
            } else {
                f.display_name.clone()
            };
            out.push(ModVersion {
                id: f.id.to_string(),
                name,
                file_name: fname,
                mc_versions: f.game_versions.clone(),
                loaders: vec!["bedrock".into()],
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
            "CurseForge lists no Bedrock packages for project {project_id}."
        ));
    }
    out.sort_by(|a, b| b.date.cmp(&a.date));
    Ok(out)
}

/// Downloads one Bedrock package into the add-ons library. Returns its file name.
pub fn install_file(
    agent: &ureq::Agent,
    project_id: &str,
    file_id: &str,
    dest_dir: &Path,
    log: &dyn Fn(String),
) -> Result<String, String> {
    let file = cf::file_info(agent, project_id, file_id)?;
    let name = safe_archive_name(&file.file_name)?;
    let url = cf::file_url(agent, project_id, &file)?;
    fs::create_dir_all(dest_dir).map_err(|e| format!("create {}: {e}", dest_dir.display()))?;
    let dest = dest_dir.join(&name);
    download_to(agent, &url, &dest, file.sha1.as_deref(), None)?;
    log(format!("Saved Bedrock package {name}"));
    Ok(name)
}

/// Files in the Bedrock add-ons library, sorted by name.
pub fn list_library(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            if !e.path().is_file() {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            if is_bedrock_file(&name) {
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

    #[test]
    fn classes_map_to_curseforge_ids() {
        assert_eq!(class_id("addons"), 4984);
        assert_eq!(class_id("texture-packs"), 6929);
        assert_eq!(class_id("maps"), 6913);
        assert_eq!(class_id("skins"), 6925);
        assert_eq!(class_id("scripts"), 6940);
        assert_eq!(class_id("unknown"), 4984);
        assert_eq!(class_label("maps"), "Maps");
    }

    #[test]
    fn accepts_only_bedrock_packages() {
        assert_eq!(
            safe_archive_name("dir/ThatMob-s-Verity.mcaddon").unwrap(),
            "ThatMob-s-Verity.mcaddon"
        );
        assert!(safe_archive_name("Verity.MCPACK").is_ok());
        assert!(safe_archive_name("world.mcworld").is_ok());
        assert!(safe_archive_name("sodium.jar").is_err());
        assert!(safe_archive_name("").is_err());
        assert!(safe_archive_name("bad:name.mcpack").is_err());
    }

    #[test]
    fn parses_search_hits_and_skips_other_classes() {
        let v: Value = serde_json::from_str(
            r#"{"data": [
                {"id": 1575941, "name": "Verity - Bedrock Edition", "slug": "verity-bedrock-edition",
                 "summary": "Addon", "downloadCount": 18105792, "classId": 4984,
                 "authors": [{"name": "PnTMC"}],
                 "logo": {"thumbnailUrl": "https://media.forgecdn.net/x.png"}},
                {"id": 5, "name": "Wrong class", "classId": 6929}
            ]}"#,
        )
        .unwrap();
        let hits = parse_hits(&v, 4984, "addons");
        assert_eq!(hits.len(), 1);
        let h = &hits[0];
        assert_eq!(h.source, "Bedrock");
        assert_eq!(h.id, "1575941");
        assert_eq!(h.author, "PnTMC");
        assert_eq!(h.downloads, 18105792);
        assert_eq!(h.icon_url, "https://media.forgecdn.net/x.png");
        assert_eq!(h.project_type, "bedrock");
    }
}
