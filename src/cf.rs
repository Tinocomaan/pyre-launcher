//! Keyless reads of CurseForge metadata through the public `api.curse.tools`
//! mirror of the CurseForge v1 API. Used by the Bedrock store (game 78022) and
//! for resolving files inside CurseForge modpack zips.

use crate::net::describe_err;
use serde_json::Value;

pub const MIRROR: &str = "https://api.curse.tools/v1/cf";

#[derive(Clone, Debug, Default)]
pub struct MirrorFile {
    pub id: u64,
    pub file_name: String,
    pub display_name: String,
    pub download_url: Option<String>,
    pub sha1: Option<String>,
    pub file_date: String,
    pub release_type: u32,
    pub downloads: u64,
    pub game_versions: Vec<String>,
}

pub fn get_json(agent: &ureq::Agent, path: &str) -> Result<Value, String> {
    let url = format!("{MIRROR}{path}");
    let resp = agent
        .get(&url)
        .set("Accept", "application/json")
        .call()
        .map_err(|e| format!("CurseForge mirror request failed: {}", describe_err(&e)))?;
    resp.into_json::<Value>()
        .map_err(|e| format!("CurseForge mirror sent JSON Pyre could not read: {e}"))
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn parse_file(f: &Value) -> MirrorFile {
    let sha1 = f["hashes"].as_array().and_then(|arr| {
        arr.iter()
            .find(|h| h["algorithm"].as_u64() == Some(2))
            .and_then(|h| h["value"].as_str())
            .filter(|s| s.len() == 40)
            .map(String::from)
    });
    MirrorFile {
        id: f["id"].as_u64().unwrap_or(0),
        file_name: f["fileName"].as_str().unwrap_or("").to_string(),
        display_name: f["displayName"].as_str().unwrap_or("").to_string(),
        download_url: f["downloadUrl"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(String::from),
        sha1,
        file_date: f["fileDate"].as_str().unwrap_or("").to_string(),
        release_type: f["releaseType"].as_u64().unwrap_or(1) as u32,
        downloads: f["downloadCount"].as_u64().unwrap_or(0),
        game_versions: f["gameVersions"]
            .as_array()
            .map(|g| {
                g.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
    }
}

pub fn file_info(agent: &ureq::Agent, project_id: &str, file_id: &str) -> Result<MirrorFile, String> {
    let v = get_json(agent, &format!("/mods/{project_id}/files/{file_id}"))?;
    let f = parse_file(&v["data"]);
    if f.id == 0 && f.file_name.is_empty() {
        return Err(format!(
            "The CurseForge mirror has no file {file_id} for project {project_id}."
        ));
    }
    Ok(f)
}

pub fn edge_url(id: u64, file_name: &str) -> String {
    format!(
        "https://edge.forgecdn.net/files/{}/{}/{}",
        id / 1000,
        id % 1000,
        url_encode(file_name).replace("%2F", "/")
    )
}

/// Resolves the download URL for a mirror file: the file's own `downloadUrl`,
/// then the mirror's `/download-url` route, then the forgecdn edge pattern.
pub fn file_url(agent: &ureq::Agent, project_id: &str, file: &MirrorFile) -> Result<String, String> {
    if let Some(u) = &file.download_url {
        if u.starts_with("https://") {
            return Ok(u.clone());
        }
    }
    if file.id != 0 {
        if let Ok(v) = get_json(
            agent,
            &format!("/mods/{project_id}/files/{}/download-url", file.id),
        ) {
            if let Some(u) = v["data"].as_str() {
                if u.starts_with("https://") {
                    return Ok(u.to_string());
                }
            }
        }
    }
    if file.id == 0 || file.file_name.is_empty() {
        return Err("This CurseForge file has no download URL.".into());
    }
    Ok(edge_url(file.id, &file.file_name))
}

/// CurseForge class id of a project (`6` mods, `12` resource packs, `6552` shaders, ...).
pub fn project_class_id(agent: &ureq::Agent, project_id: &str) -> Result<u32, String> {
    let v = get_json(agent, &format!("/mods/{project_id}"))?;
    v["data"]["classId"]
        .as_u64()
        .map(|n| n as u32)
        .ok_or_else(|| format!("CurseForge mirror has no class for project {project_id}."))
}

/// A plain file name with no folder components or characters Windows rejects.
pub fn safe_file_name(name: &str) -> Result<String, String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("").trim();
    if base.is_empty()
        || base.len() > 200
        || base == "."
        || base == ".."
        || base.contains('\0')
        || base
            .chars()
            .any(|c| (c as u32) < 0x20 || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return Err("CurseForge listed a file with an unusable name.".into());
    }
    Ok(base.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mirror_file() {
        let v: Value = serde_json::from_str(
            r#"{
                "id": 10299027,
                "displayName": "Verity 4.0.0",
                "fileName": "ThatMob-s-Verity-4.0.0.mcaddon",
                "downloadUrl": "https://edge.forgecdn.net/files/10299/27/x.mcaddon",
                "releaseType": 1,
                "fileDate": "2026-12-18T00:00:00Z",
                "downloadCount": 77,
                "gameVersions": ["26.70"],
                "hashes": [{"value": "abc", "algorithm": 1}, {"value": "0123456789abcdef0123456789abcdef01234567", "algorithm": 2}]
            }"#,
        )
        .unwrap();
        let f = parse_file(&v);
        assert_eq!(f.id, 10299027);
        assert_eq!(f.file_name, "ThatMob-s-Verity-4.0.0.mcaddon");
        assert_eq!(f.sha1.as_deref(), Some("0123456789abcdef0123456789abcdef01234567"));
        assert_eq!(f.game_versions, vec!["26.70".to_string()]);
        assert_eq!(f.release_type, 1);
    }

    #[test]
    fn validates_names_and_builds_edge_urls() {
        assert!(safe_file_name("a.mrpack").is_ok());
        assert!(safe_file_name("../../escape.jar").is_ok()); // base name only
        assert!(safe_file_name("").is_err());
        assert!(safe_file_name("bad:name.jar").is_err());
        assert_eq!(
            edge_url(10299027, "A b.mcaddon"),
            "https://edge.forgecdn.net/files/10299/27/A%20b.mcaddon"
        );
    }
}
