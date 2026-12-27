//! Lightweight Java-mod → Horizon content-mod porter.
//!
//! Reads a Java mod jar and emits a Horizon content mod archive
//! (`<out_dir>/<mod_id>.hmod`): upgraded assets and data, generated block and
//! item declarations from the jar's own models, and an honest report of what
//! still needs Java (classes, mixins) and was left out.

use crate::horizon_store::AltMatch;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

const MAX_META: u64 = 1024 * 1024;
const MAX_FILE: u64 = 16 * 1024 * 1024;
const MAX_TOTAL: u64 = 256 * 1024 * 1024;
const MAX_ENTRIES: usize = 20_000;
const MAX_DESC: usize = 280;
const MAX_JSON_SCAN: usize = 4 * 1024 * 1024;
const RESERVED_NAMESPACES: [&str; 3] = ["minecraft", "c", "horizon"];
const NOT_CLAIMED: [&str; 6] = ["minecraft", "c", "horizon", "forge", "neoforge", "fabric"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Works,
    Partly,
    No,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Verdict::Works => "Works",
            Verdict::Partly => "Partly",
            Verdict::No => "Doesn't run",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PortReport {
    /// Mod id and `horizon-mods.txt` settings key.
    pub mod_id: String,
    /// The emitted `.hmod` archive path.
    pub archive: PathBuf,
    #[allow(dead_code)]
    pub name: String,
    #[allow(dead_code)]
    pub version: String,
    /// `fabric`, `neoforge`, `forge`, `quilt` or empty for a plain jar.
    pub loader: String,
    pub license: String,
    pub verdict: Verdict,
    /// One line: why this verdict.
    pub summary: String,
    /// What was carried: "12 items", "4 recipes"...
    pub ports: Vec<String>,
    /// What wasn't, with why.
    pub skipped: Vec<String>,
    /// Required mod ids the jar declares.
    pub depends: Vec<String>,
    /// File namespaces found under assets/ and data/.
    pub namespaces: Vec<String>,
    pub classes: usize,
    pub mixins: usize,
    /// Filled in by the launcher after the port job installs the carry.
    pub installed: bool,
    pub install_rel: String,
    pub registry_alt: Option<AltMatch>,
}

/// Safe folder slug for work directories and fallback names.
pub fn slug_safe(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "mod".to_string()
    } else {
        trimmed
    }
}

/// Windows device names no package id or path part may be.
fn reserved_device(stem: &str) -> bool {
    let stem = stem.to_ascii_lowercase();
    matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && matches!(stem.as_bytes()[3], b'1'..=b'9'))
}

/// Folder mod id for a jar's mod id: `[a-z0-9_]{1,64}`, never a reserved
/// Horizon namespace or Windows device name.
pub fn folder_id(raw: &str) -> String {
    let mut out = String::new();
    for c in raw.chars() {
        let lc = c.to_ascii_lowercase();
        if lc.is_ascii_lowercase() || lc.is_ascii_digit() || lc == '_' {
            out.push(lc);
        } else {
            out.push('_');
        }
        if out.len() >= 64 {
            break;
        }
    }
    if out.is_empty() {
        out = "ported_mod".to_string();
    }
    if RESERVED_NAMESPACES.contains(&out.as_str()) || reserved_device(&out) {
        out.truncate(60);
        out.push_str("_mod");
    }
    out
}

#[derive(Default, Debug, Clone)]
struct Meta {
    id: String,
    name: String,
    version: String,
    description: String,
    authors: Vec<String>,
    license: String,
    depends: Vec<String>,
    mixin_configs: Vec<String>,
}

#[derive(Clone, Debug)]
struct EntryInfo {
    index: usize,
    name: String,
    is_dir: bool,
}

fn clean_text(s: &str) -> String {
    let flat: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > MAX_DESC {
        let mut cut: String = collapsed.chars().take(MAX_DESC).collect();
        cut.push_str("...");
        cut
    } else {
        collapsed
    }
}

fn toml_q(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' | '\r' | '\t' => out.push(' '),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn read_entry(zip: &mut ZipArchive<fs::File>, idx: usize, cap: u64) -> Result<Vec<u8>, String> {
    let mut e = zip
        .by_index(idx)
        .map_err(|e| format!("read jar entry {idx}: {e}"))?;
    let name = e.name().to_string();
    if e.size() > cap {
        return Err(format!("{name} unpacks past the {} KiB cap", cap / 1024));
    }
    let mut buf = Vec::with_capacity(e.size().min(cap) as usize);
    e.by_ref()
        .take(cap + 1)
        .read_to_end(&mut buf)
        .map_err(|err| format!("unpack {name}: {err}"))?;
    if buf.len() as u64 > cap {
        return Err(format!("{name} unpacks past the cap"));
    }
    Ok(buf)
}

// ---------------------------------------------------------------------------
// Metadata
// ---------------------------------------------------------------------------

fn parse_fabric_like(text: &str, meta: &mut Meta, quilt: bool) {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return;
    };
    if quilt {
        let ql = &v["quilt_loader"];
        if meta.id.is_empty() {
            meta.id = ql["id"].as_str().unwrap_or("").trim().to_string();
        }
        if meta.version.is_empty() {
            meta.version = ql["version"].as_str().unwrap_or("").trim().to_string();
        }
        let md = &ql["metadata"];
        if meta.name.is_empty() {
            meta.name = md["name"].as_str().unwrap_or("").trim().to_string();
        }
        if meta.description.is_empty() {
            meta.description = clean_text(md["description"].as_str().unwrap_or(""));
        }
        if meta.license.is_empty() {
            meta.license = md["license"].as_str().unwrap_or("").trim().to_string();
        }
        if meta.authors.is_empty() {
            if let Some(obj) = md["contributors"].as_object() {
                for name in obj.keys().take(8) {
                    meta.authors.push(name.clone());
                }
            }
        }
        if let Some(arr) = ql["depends"].as_array() {
            for d in arr {
                let id = d["id"].as_str().unwrap_or("").trim();
                let optional = d["optional"].as_bool().unwrap_or(false);
                let l = id.to_ascii_lowercase();
                if !optional
                    && !id.is_empty()
                    && !matches!(l.as_str(), "minecraft" | "quilt_loader" | "quilt-loader" | "java")
                    && !meta.depends.contains(&id.to_string())
                {
                    meta.depends.push(id.to_string());
                }
            }
        }
        return;
    }
    if meta.id.is_empty() {
        meta.id = v["id"].as_str().unwrap_or("").trim().to_string();
    }
    if meta.name.is_empty() {
        meta.name = v["name"].as_str().unwrap_or("").trim().to_string();
    }
    if meta.version.is_empty() {
        meta.version = v["version"].as_str().unwrap_or("").trim().to_string();
    }
    if meta.description.is_empty() {
        meta.description = clean_text(v["description"].as_str().unwrap_or(""));
    }
    if meta.license.is_empty() {
        meta.license = match &v["license"] {
            Value::String(s) => s.trim().to_string(),
            Value::Array(a) => a
                .iter()
                .filter_map(|x| x.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            _ => String::new(),
        };
    }
    if meta.authors.is_empty() {
        if let Some(arr) = v["authors"].as_array() {
            for a in arr {
                match a {
                    Value::String(s) => meta.authors.push(s.clone()),
                    Value::Object(o) => {
                        if let Some(n) = o["name"].as_str() {
                            meta.authors.push(n.to_string());
                        }
                    }
                    _ => {}
                }
            }
            meta.authors.truncate(8);
        }
    }
    if let Some(dep) = v["depends"].as_object() {
        for k in dep.keys() {
            let l = k.to_ascii_lowercase();
            if matches!(
                l.as_str(),
                "minecraft" | "fabricloader" | "fabric-loader" | "java"
            ) {
                continue;
            }
            if !meta.depends.contains(k) {
                meta.depends.push(k.clone());
            }
        }
    }
    let mx = &v["mixins"];
    if !mx.is_null() {
        if let Some(arr) = mx.as_array() {
            for m in arr {
                match m {
                    Value::String(s) => meta.mixin_configs.push(s.clone()),
                    Value::Object(o) => {
                        if let Some(c) = o["config"].as_str() {
                            meta.mixin_configs.push(c.to_string());
                        }
                    }
                    _ => {}
                }
            }
        } else if let Some(c) = mx["config"].as_str() {
            meta.mixin_configs.push(c.to_string());
        }
    }
}

fn read_toml_value(rest: &str, lines: &mut std::str::Lines<'_>) -> String {
    for delim in ["\"\"\"", "'''"] {
        if let Some(after) = rest.strip_prefix(delim) {
            let mut acc = String::new();
            if let Some(end) = after.find(delim) {
                acc.push_str(&after[..end]);
                return acc;
            }
            acc.push_str(after);
            for l in lines.by_ref() {
                acc.push('\n');
                if let Some(end) = l.find(delim) {
                    acc.push_str(&l[..end]);
                    return acc;
                }
                acc.push_str(l);
            }
            return acc;
        }
    }
    if let Some(after) = rest.strip_prefix('"') {
        let mut esc = false;
        let mut out = String::new();
        for ch in after.chars() {
            if esc {
                out.push(match ch {
                    'n' => '\n',
                    't' => '\t',
                    '"' => '"',
                    '\\' => '\\',
                    other => other,
                });
                esc = false;
                continue;
            }
            if ch == '\\' {
                esc = true;
                continue;
            }
            if ch == '"' {
                return out;
            }
            out.push(ch);
        }
        return out;
    }
    if let Some(after) = rest.strip_prefix('\'') {
        if let Some(end) = after.find('\'') {
            return after[..end].to_string();
        }
        return after.to_string();
    }
    match rest.find(" #") {
        Some(i) => rest[..i].trim().to_string(),
        None => rest.trim().to_string(),
    }
}

fn parse_toml(text: &str) -> Vec<(String, usize, String, String)> {
    let mut out = Vec::new();
    let mut section = String::new();
    let mut table = 0usize;
    let mut lines = text.lines();
    while let Some(raw) = lines.next() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with("[[") {
            if let Some(end) = line.find("]]") {
                section = line[2..end].trim().to_string();
                table += 1;
                continue;
            }
        }
        if line.starts_with('[') {
            if let Some(end) = line.find(']') {
                section = line[1..end].trim().to_string();
                table += 1;
                continue;
            }
        }
        let Some(eq) = line.find('=') else {
            continue;
        };
        let key = line[..eq].trim().to_string();
        let val = read_toml_value(line[eq + 1..].trim(), &mut lines);
        out.push((section.clone(), table, key, val));
    }
    out
}

fn parse_forge_toml(text: &str, meta: &mut Meta) {
    let rows = parse_toml(text);
    let mut mods: Vec<(usize, BTreeMap<String, String>)> = Vec::new();
    let mut deps: Vec<(usize, BTreeMap<String, String>)> = Vec::new();
    let mut license_top = String::new();
    for (sec, table, key, val) in rows {
        if sec == "mods" {
            if !mods.iter().any(|(t, _)| *t == table) {
                mods.push((table, BTreeMap::new()));
            }
            if let Some((_, m)) = mods.iter_mut().find(|(t, _)| *t == table) {
                m.insert(key, val);
            }
        } else if sec == "mixins" {
            if key == "config" && !val.trim().is_empty() {
                meta.mixin_configs.push(val.trim().to_string());
            }
        } else if sec.starts_with("dependencies") {
            if !deps.iter().any(|(t, _)| *t == table) {
                deps.push((table, BTreeMap::new()));
            }
            if let Some((_, d)) = deps.iter_mut().find(|(t, _)| *t == table) {
                d.insert(key, val);
            }
        } else if sec.is_empty() && key == "license" {
            license_top = val;
        }
    }
    if let Some((_, m)) = mods.first() {
        if meta.id.is_empty() {
            if let Some(v) = m.get("modId") {
                meta.id = v.trim().to_string();
            }
        }
        if meta.name.is_empty() {
            if let Some(v) = m.get("displayName") {
                meta.name = v.trim().to_string();
            }
        }
        if meta.version.is_empty() {
            if let Some(v) = m.get("version") {
                meta.version = v.trim().to_string();
            }
        }
        if meta.description.is_empty() {
            if let Some(v) = m.get("description") {
                meta.description = clean_text(v);
            }
        }
        if meta.authors.is_empty() {
            if let Some(v) = m.get("authors") {
                meta.authors = v
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .take(8)
                    .collect();
            }
        }
        if meta.license.is_empty() {
            if let Some(v) = m.get("license") {
                meta.license = v.trim().to_string();
            }
        }
    }
    if meta.license.is_empty() && !license_top.trim().is_empty() {
        meta.license = license_top.trim().to_string();
    }
    for (_, d) in &deps {
        let Some(id) = d.get("modId") else {
            continue;
        };
        let ty = d.get("type").map(|s| s.trim()).unwrap_or("required");
        let l = id.trim().to_ascii_lowercase();
        if ty.eq_ignore_ascii_case("required")
            && !matches!(
                l.as_str(),
                "minecraft" | "neoforge" | "forge" | "java" | "fabricloader"
            )
            && !meta.depends.contains(&id.trim().to_string())
        {
            meta.depends.push(id.trim().to_string());
        }
    }
}

fn fallback_id(jar_label: &str) -> String {
    let stem = jar_label
        .rsplit('/')
        .next()
        .unwrap_or(jar_label)
        .trim_end_matches(".jar")
        .trim_end_matches(".zip");
    let head = stem.split('-').next().unwrap_or(stem);
    if head.is_empty() {
        stem.to_string()
    } else {
        head.to_string()
    }
}
// ---------------------------------------------------------------------------
// Manifest, version, path and namespace rules (mirroring horizon-mod-package)
// ---------------------------------------------------------------------------

fn semver_ok(version: &str) -> bool {
    let split = version.find(['-', '+']).unwrap_or(version.len());
    let (core, suffix) = version.split_at(split);
    let padded = match core.matches('.').count() {
        0 => format!("{core}.0.0{suffix}"),
        1 => format!("{core}.0{suffix}"),
        _ => version.to_owned(),
    };
    let (rest, build) = match padded.find('+') {
        Some(i) => (&padded[..i], Some(&padded[i + 1..])),
        None => (padded.as_str(), None),
    };
    let (core, pre) = match rest.find('-') {
        Some(i) => (&rest[..i], Some(&rest[i + 1..])),
        None => (rest, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3
        || parts.iter().any(|p| {
            p.is_empty()
                || !p.bytes().all(|b| b.is_ascii_digit())
                || (p.len() > 1 && p.starts_with('0'))
                || p.parse::<u64>().is_err()
        })
    {
        return false;
    }
    if let Some(pre) = pre {
        if pre.is_empty() {
            return false;
        }
        for ident in pre.split('.') {
            if ident.is_empty()
                || !ident
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                || (ident.bytes().all(|b| b.is_ascii_digit())
                    && ident.len() > 1
                    && ident.starts_with('0'))
            {
                return false;
            }
        }
    }
    if let Some(build) = build {
        if build.is_empty() {
            return false;
        }
        for ident in build.split('.') {
            if ident.is_empty()
                || !ident
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return false;
            }
        }
    }
    true
}

fn manifest_version(version: &str) -> String {
    if semver_ok(version) {
        return version.to_owned();
    }
    let numbers = version
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .map_or(version, |end| &version[..end]);
    let mut core: Vec<&str> = numbers
        .split('.')
        .filter(|n| !n.is_empty())
        .take(3)
        .collect();
    core.resize(3, "0");
    let core = core
        .iter()
        .map(|n| (*n).trim_start_matches('0'))
        .map(|n| if n.is_empty() { "0" } else { n })
        .collect::<Vec<_>>()
        .join(".");
    let core = if semver_ok(&core) {
        core
    } else {
        "0.0.0".to_owned()
    };
    let build: String = version
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    if build.is_empty() {
        core
    } else {
        format!("{core}+{build}")
    }
}

fn valid_namespace(ns: &str) -> bool {
    (1..=64).contains(&ns.len())
        && ns
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b))
        && !ns.starts_with('.')
        && !ns.ends_with('.')
        && !RESERVED_NAMESPACES.contains(&ns)
}

fn part_problem(part: &str) -> Option<&'static str> {
    let stem = part.split('.').next().unwrap_or(part).trim_end_matches(' ');
    let superscript = ["com", "lpt"].iter().any(|device| {
        stem.to_ascii_lowercase()
            .strip_prefix(device)
            .is_some_and(|n| ["1", "\u{00b9}", "\u{00b2}", "\u{00b3}"].contains(&n))
    });
    if part.ends_with(['.', ' ']) {
        Some("ends in a dot or space")
    } else if part.contains('~') {
        Some("holds `~`")
    } else if reserved_device(stem) || superscript {
        Some("is a Windows device name")
    } else if part.len() > 255 {
        Some("is longer than 255 bytes")
    } else {
        None
    }
}

/// A content path Horizon accepts: ASCII, `assets/` or `data/` plus at least
/// one lowercase `[a-z0-9_.-]` part, no unsafe or Windows-ambiguous part.
fn content_path_ok(name: &str) -> bool {
    if !name.is_ascii() {
        return false;
    }
    let mut parts = name.split('/');
    if !matches!(parts.next(), Some("assets" | "data")) {
        return false;
    }
    let mut count = 0usize;
    for part in parts {
        count += 1;
        let chars_ok = part
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b));
        if part.is_empty() || part.ends_with('.') || !chars_ok || part_problem(part).is_some() {
            return false;
        }
    }
    count >= 2
}

fn executable_name(name: &str) -> bool {
    name.rsplit(['/', '\\'])
        .next()
        .and_then(|n| n.rsplit_once('.'))
        .is_some_and(|(_, ext)| {
            [
                "wasm", "exe", "dll", "so", "dylib", "class", "jar", "com", "bat", "cmd",
                "ps1",
            ]
            .iter()
            .any(|kind| ext.eq_ignore_ascii_case(kind))
        })
}

fn executable_header(bytes: &[u8]) -> bool {
    if bytes.starts_with(b"\0asm")
        || bytes.starts_with(b"\x7fELF")
        || bytes.starts_with(b"\xfe\xed\xfa\xce")
        || bytes.starts_with(b"\xce\xfa\xed\xfe")
        || bytes.starts_with(b"\xfe\xed\xfa\xcf")
        || bytes.starts_with(b"\xcf\xfa\xed\xfe")
        || bytes.starts_with(b"\xca\xfe\xba\xbe")
        || bytes.starts_with(b"\xbe\xba\xfe\xca")
        || bytes.starts_with(b"MZ")
    {
        return true;
    }
    bytes.starts_with(b"#!") && bytes.get(2) != Some(&b'[')
}

fn valid_stem(file: &str) -> Option<String> {
    let stem = file.strip_suffix(".json")?;
    if stem.is_empty() || stem.len() > 96 || stem.starts_with('.') {
        return None;
    }
    if stem
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b))
        && !stem.ends_with('.')
        && !stem.contains('/')
        && part_problem(stem).is_none()
    {
        Some(stem.to_string())
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Declarations: vanilla templates guessed from blockstates and item names
// ---------------------------------------------------------------------------

const TEMPLATES: &[(&str, &str)] = &[
    ("", "minecraft:stone"),
    ("axis", "minecraft:oak_log"),
    ("type,waterlogged", "minecraft:oak_slab"),
    ("facing,half,shape,waterlogged", "minecraft:oak_stairs"),
    ("facing,half,hinge,open,powered", "minecraft:oak_door"),
    (
        "facing,half,open,powered,waterlogged",
        "minecraft:oak_trapdoor",
    ),
    ("east,north,south,waterlogged,west", "minecraft:oak_fence"),
    ("east,north,south,waterlogged,west", "minecraft:glass_pane"),
    (
        "east,north,south,up,waterlogged,west",
        "minecraft:cobblestone_wall",
    ),
    ("facing,in_wall,open,powered", "minecraft:oak_fence_gate"),
    ("face,facing,powered", "minecraft:oak_button"),
    ("powered", "minecraft:oak_pressure_plate"),
    ("facing", "minecraft:carved_pumpkin"),
    ("facing,lit", "minecraft:furnace"),
    ("lit", "minecraft:redstone_lamp"),
    ("waterlogged", "minecraft:iron_chain"),
    ("age", "minecraft:wheat"),
    ("distance,persistent,waterlogged", "minecraft:oak_leaves"),
    ("stage", "minecraft:oak_sapling"),
];

fn blockstate_values(blockstate: &Value, property: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for key in blockstate["variants"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, _)| k)
    {
        for pair in key.split(',') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == property {
                    out.insert(v.to_owned());
                }
            }
        }
    }
    for part in blockstate["multipart"].as_array().into_iter().flatten() {
        let when = &part["when"];
        let mut conditions: Vec<&Value> = vec![when];
        for or in ["OR", "AND"] {
            conditions.extend(when[or].as_array().into_iter().flatten());
        }
        for v in conditions.iter().filter_map(|c| c[property].as_str()) {
            out.extend(v.trim_start_matches('!').split('|').map(str::to_owned));
        }
    }
    out
}

fn blockstate_properties(blockstate: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut add = |pairs: &str| {
        for pair in pairs.split(',').filter(|p| !p.is_empty()) {
            out.insert(pair.split('=').next().unwrap_or(pair).to_owned());
        }
    };
    for key in blockstate["variants"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, _)| k)
    {
        add(key);
    }
    for part in blockstate["multipart"].as_array().into_iter().flatten() {
        let when = &part["when"];
        let mut conditions: Vec<&Value> = vec![when];
        for or in ["OR", "AND"] {
            conditions.extend(when[or].as_array().into_iter().flatten());
        }
        for c in conditions {
            for (k, _) in c.as_object().into_iter().flatten() {
                if k != "OR" && k != "AND" {
                    out.insert(k.clone());
                }
            }
        }
    }
    out
}

fn block_template(name: &str, blockstate: &Value) -> Option<&'static str> {
    let properties = blockstate_properties(blockstate);
    let fits = TEMPLATES.iter().filter_map(|(k, t)| {
        let have: BTreeSet<&str> = k.split(',').filter(|p| !p.is_empty()).collect();
        properties
            .iter()
            .all(|p| have.contains(p.as_str()))
            .then(|| (have.len() - properties.len(), *t))
    });
    let hint = |t: &str| {
        let kind = t.rsplit('_').next().unwrap_or(t);
        !name.ends_with(&format!("_{kind}"))
    };
    let guessed = fits.min_by_key(|&(extra, t)| (extra, hint(t))).map(|(_, t)| t)?;
    let boolean = ["north", "east", "south", "west"]
        .iter()
        .flat_map(|side| blockstate_values(blockstate, side))
        .any(|v| v == "true" || v == "false");
    Some(if guessed == "minecraft:cobblestone_wall" && boolean {
        "minecraft:vine"
    } else {
        guessed
    })
}

fn stone_template(template: &'static str) -> &'static str {
    match template {
        "minecraft:oak_slab" => "minecraft:stone_slab",
        "minecraft:oak_stairs" => "minecraft:stone_stairs",
        "minecraft:oak_button" => "minecraft:stone_button",
        "minecraft:oak_pressure_plate" => "minecraft:stone_pressure_plate",
        other => other,
    }
}

fn item_template(name: &str) -> &'static str {
    let n = name.to_ascii_lowercase();
    let has = |s: &str| n.ends_with(s);
    if has("_sword") {
        "minecraft:diamond_sword"
    } else if has("_pickaxe") {
        "minecraft:diamond_pickaxe"
    } else if has("_axe") {
        "minecraft:diamond_axe"
    } else if has("_shovel") {
        "minecraft:diamond_shovel"
    } else if has("_hoe") {
        "minecraft:diamond_hoe"
    } else if has("_helmet") {
        "minecraft:diamond_helmet"
    } else if has("_chestplate") {
        "minecraft:diamond_chestplate"
    } else if has("_leggings") {
        "minecraft:diamond_leggings"
    } else if has("_boots") {
        "minecraft:diamond_boots"
    } else if has("_bow") {
        "minecraft:bow"
    } else if has("_arrow") {
        "minecraft:arrow"
    } else {
        "minecraft:paper"
    }
}

// ---------------------------------------------------------------------------
// Data and asset transforms, mirroring horizon-port-pack's carry
// ---------------------------------------------------------------------------

/// JSON text without the comments Gson's lenient reader skips: `//` and `#`
/// to the end of the line, and `/* ... */`, outside strings.
fn without_comments(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut string = false;
    while i < bytes.len() {
        let b = bytes[i];
        if string {
            out.push(b);
            if b == b'\\' {
                out.extend(bytes.get(i + 1));
                i += 1;
            } else if b == b'"' {
                string = false;
            }
            i += 1;
            continue;
        }
        match (b, bytes.get(i + 1)) {
            (b'"', _) => {
                string = true;
                out.push(b);
                i += 1;
            }
            (b'/', Some(b'/')) | (b'#', _) => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            (b'/', Some(b'*')) => {
                i += 2;
                while i < bytes.len() && !bytes[i..].starts_with(b"*/") {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                out.push(b' ');
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

const RENAMED_IDS: [(&str, &str); 1] = [("minecraft:chain", "minecraft:iron_chain")];

/// Every string of a data file that is a renamed id set to the new one.
fn renamed_ids(v: &mut Value) -> bool {
    match v {
        Value::String(s) => match RENAMED_IDS.iter().find(|(old, _)| s == old) {
            Some((_, new)) => {
                *s = (*new).to_owned();
                true
            }
            None => false,
        },
        Value::Array(a) => a.iter_mut().fold(false, |c, x| renamed_ids(x) | c),
        Value::Object(o) => o.values_mut().fold(false, |c, x| renamed_ids(x) | c),
        _ => false,
    }
}

fn recipe_parts(o: &serde_json::Map<String, Value>) -> &'static [&'static str] {
    let kind = o.get("neoforge:ingredient_type").or_else(|| o.get("type"));
    match kind.and_then(Value::as_str) {
        Some("neoforge:compound" | "neoforge:intersection") if o.contains_key("children") => {
            &["children"]
        }
        Some("neoforge:compound" | "neoforge:intersection") => &["ingredients"],
        Some("neoforge:difference") => &["base", "subtracted"],
        _ => &[],
    }
}

/// A 1.21.1 ingredient as 26.3's plain id / `#tag` / id list; NeoForge's
/// combined ingredients keep their kind with upgraded parts. `None` for
/// forms with no 26.3 equivalent.
fn ingredient(v: &Value) -> Option<Value> {
    match v {
        Value::String(_) => Some(v.clone()),
        Value::Object(o) if !recipe_parts(o).is_empty() => {
            let mut out = o.clone();
            let parts = recipe_parts(o);
            for (field, part) in out
                .iter_mut()
                .filter(|(k, _)| parts.contains(&k.as_str()))
            {
                *part = match part.as_array() {
                    Some(all) if matches!(field.as_str(), "children" | "ingredients") => {
                        all.iter().map(ingredient).collect::<Option<_>>()?
                    }
                    _ => ingredient(part)?,
                };
            }
            Some(Value::Object(out))
        }
        Value::Object(o) if o.len() == 1 => {
            if let Some(Value::String(id)) = o.get("item") {
                Some(json!(id))
            } else if let Some(Value::String(tag)) = o.get("tag") {
                Some(json!(format!("#{tag}")))
            } else {
                None
            }
        }
        Value::Array(list) => {
            let ids: Option<Vec<Value>> = list
                .iter()
                .map(|x| match x {
                    Value::String(id) if !id.starts_with('#') => Some(x.clone()),
                    _ => x
                        .get("item")
                        .filter(|_| x.as_object().is_some_and(|o| o.len() == 1))
                        .cloned(),
                })
                .collect();
            match ids? {
                ids if ids.len() == 1 => ids.into_iter().next(),
                ids => Some(Value::Array(ids)),
            }
        }
        _ => None,
    }
}

/// Upgrades a vanilla recipe's ingredients in place; `false` when it is not
/// a `minecraft:` type or one of its ingredients has no 26.3 form.
fn upgrade_recipe(recipe: &mut Value) -> bool {
    let kind = recipe["type"].as_str().unwrap_or("");
    if !kind.starts_with("minecraft:") || recipe.get("neoforge:conditions").is_some() {
        return false;
    }
    let mut out = recipe.clone();
    if let Some(key) = out.get_mut("key").and_then(Value::as_object_mut) {
        for v in key.values_mut() {
            let Some(new) = ingredient(v) else {
                return false;
            };
            *v = new;
        }
    }
    if let Some(list) = out.get_mut("ingredients").and_then(Value::as_array_mut) {
        for v in list.iter_mut() {
            let Some(new) = ingredient(v) else {
                return false;
            };
            *v = new;
        }
    }
    for field in ["ingredient", "base", "addition", "template"] {
        if let Some(v) = out.get_mut(field) {
            let Some(new) = ingredient(v) else {
                return false;
            };
            *v = new;
        }
    }
    *recipe = out;
    true
}

/// 1.21's recipe result named its item in `item`; 26.3 reads `id`.
fn rename_result_item(recipe: &mut Value) -> bool {
    let Some(result) = recipe.get_mut("result").and_then(Value::as_object_mut) else {
        return false;
    };
    if result.contains_key("id") {
        return false;
    }
    if let Some(item) = result.remove("item") {
        result.insert("id".to_owned(), item);
        return true;
    }
    false
}

/// Drops the conditions of a kept recipe that only a mod's own code can
/// answer; NeoForge's own stay. True when the recipe changed.
fn drop_unanswered_conditions(recipe: &mut Value) -> bool {
    fn known(condition: &Value) -> bool {
        condition["type"]
            .as_str()
            .is_some_and(|t| t.starts_with("neoforge:"))
            && (condition["values"].as_array().into_iter().flatten())
                .chain(condition.get("value").filter(|v| v.is_object()))
                .all(known)
    }
    let Some(list) = recipe
        .get_mut("neoforge:conditions")
        .and_then(Value::as_array_mut)
    else {
        return false;
    };
    let before = list.len();
    list.retain(known);
    let (after, empty) = (list.len(), list.is_empty());
    if empty {
        recipe
            .as_object_mut()
            .map(|o| o.remove("neoforge:conditions"));
    }
    after != before
}

/// Renamed model/texture references, the 1.21.1 farmland template, and
/// stringly typed blockstate fields, in place. Whether anything changed.
fn renamed_assets(v: &mut Value) -> bool {
    match v {
        Value::String(s) => {
            let path = s.strip_prefix("minecraft:").unwrap_or(s);
            let renamed = RENAMED_IDS.iter().find_map(|(old, new)| {
                let (old, new) = (
                    old.strip_prefix("minecraft:")?,
                    new.strip_prefix("minecraft:")?,
                );
                ["block/", "item/"].iter().find_map(|kind| {
                    (path.strip_prefix(kind)? == old).then(|| format!("minecraft:{kind}{new}"))
                })
            });
            renamed.map(|new| *s = new).is_some()
        }
        Value::Array(a) => a.iter_mut().fold(false, |c, x| renamed_assets(x) | c),
        Value::Object(o) => {
            let farmland = o.get("parent").and_then(Value::as_str).is_some_and(|p| {
                p.strip_prefix("minecraft:").unwrap_or(p) == "block/template_farmland"
            });
            if farmland {
                o.insert(
                    "parent".into(),
                    json!("minecraft:block/template_cube_bottom_top_indented"),
                );
                if let Some(t) = o.get_mut("textures").and_then(Value::as_object_mut) {
                    if let Some(dirt) = t.get("dirt").cloned() {
                        t.entry("side").or_insert(dirt.clone());
                        t.entry("bottom").or_insert(dirt);
                    }
                }
            }
            let mut typed = false;
            if o.contains_key("model") {
                for (key, v) in o.iter_mut() {
                    let new = match (key.as_str(), v.as_str()) {
                        ("uvlock", Some(s)) => s.parse::<bool>().ok().map(Value::from),
                        ("x" | "y" | "weight", Some(s)) => s.parse::<i64>().ok().map(Value::from),
                        _ => None,
                    };
                    typed |= new.map(|new| *v = new).is_some();
                }
            }
            o.values_mut()
                .fold(farmland | typed, |c, x| renamed_assets(x) | c)
        }
        _ => false,
    }
}

/// `{"<key>": kind, ...}` as `{"type": kind, ...}`.
fn rename_kind(v: &mut Value, key: &str) {
    if let Some(o) = v.as_object_mut() {
        if !o.contains_key("type") {
            if let Some(kind) = o.remove(key) {
                o.insert("type".to_owned(), kind);
            }
        }
    }
}

const CONTEXT_FIELDS: [&str; 12] = [
    "player",
    "entity",
    "source",
    "lightning",
    "bystander",
    "zombie",
    "villager",
    "parent",
    "partner",
    "child",
    "projectile",
    "cause",
];

const LOOT_CONDITIONS: [&str; 23] = [
    "all_of",
    "any_of",
    "damage_source_properties",
    "enchantment_active_check",
    "entity_properties",
    "entity_scores",
    "environment_attribute_check",
    "float_value_check",
    "int_value_check",
    "inverted",
    "killed_by_player",
    "location_check",
    "match_block",
    "match_tool",
    "random_chance",
    "random_chance_with_enchanted_bonus",
    "survives_explosion",
    "table_bonus",
    "time_check",
    "weather_check",
    "block_state_property",
    "value_check",
    "reference",
];

fn loot_condition(kind: &str) -> bool {
    LOOT_CONDITIONS.contains(&kind.strip_prefix("minecraft:").unwrap_or(kind))
}

fn condition_list(v: &Value) -> bool {
    v.as_array()
        .is_some_and(|l| !l.is_empty() && l.iter().all(|c| c.get("condition").is_some()))
}

fn upgrade_advancement(v: &mut Value) -> bool {
    let before = v.clone();
    renamed_ids(v);
    let criteria = v.get_mut("criteria").and_then(Value::as_object_mut);
    for c in criteria.into_iter().flat_map(|o| o.values_mut()) {
        let trigger = c.get("trigger").and_then(Value::as_str);
        let enter_block = matches!(trigger, Some("minecraft:enter_block" | "enter_block"));
        let Some(conditions) = c.get_mut("conditions").and_then(Value::as_object_mut) else {
            continue;
        };
        if enter_block && !conditions.contains_key("blocks") {
            if let Some(block) = conditions.remove("block") {
                conditions.insert("blocks".into(), block);
            }
        }
        for (key, field) in conditions.iter_mut() {
            if key == "victims" {
                if let Value::Array(victims) = field {
                    victims.iter_mut().for_each(context_predicate);
                }
            } else if CONTEXT_FIELDS.contains(&key.as_str()) || condition_list(field) {
                context_predicate(field);
            }
        }
    }
    *v != before
}

fn context_predicate(p: &mut Value) {
    match p {
        Value::Array(_) => upgrade_predicate(p),
        Value::Object(o) if o.contains_key("condition") => upgrade_condition(p),
        Value::Object(o)
            if !["predicate", "term", "terms"]
                .iter()
                .any(|k| o.contains_key(*k))
                && !o
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(loot_condition) =>
        {
            let mut entity = std::mem::take(p);
            upgrade_entity_predicate(&mut entity);
            *p = json!({
                "type": "minecraft:entity_properties",
                "entity": "this",
                "predicate": entity
            });
        }
        _ => {}
    }
}

const ENTITY_FIELDS: [&str; 15] = [
    "distance",
    "movement",
    "location",
    "stepping_on",
    "movement_affected_by",
    "effects",
    "nbt",
    "flags",
    "equipment",
    "periodic_tick",
    "team",
    "slots",
    "components",
    "predicates",
    "type_specific",
];

const ENTITY_NESTED: [&str; 3] = ["vehicle", "passenger", "targeted_entity"];

const VARIANT_KINDS: [&str; 14] = [
    "axolotl",
    "cat",
    "chicken",
    "cow",
    "fox",
    "frog",
    "horse",
    "llama",
    "mooshroom",
    "painting",
    "parrot",
    "pig",
    "rabbit",
    "wolf",
];

fn upgrade_entity_predicate(p: &mut Value) {
    let Some(o) = p.as_object_mut() else {
        return;
    };
    let key = |f: &str| format!("minecraft:{f}");
    if let Some(t) = o.remove("type") {
        o.insert(key("entity_type"), t);
    }
    for f in ENTITY_NESTED {
        if let Some(mut inner) = o.remove(f) {
            upgrade_entity_predicate(&mut inner);
            o.insert(key(f), inner);
        }
    }
    for f in ENTITY_FIELDS {
        if let Some(v) = o.remove(f) {
            o.insert(key(f), v);
        }
    }
    let Some(Value::Object(mut ts)) = o.remove("minecraft:type_specific") else {
        return;
    };
    let kind_value = ts.remove("type");
    let kind_raw = kind_value.as_ref().and_then(Value::as_str).unwrap_or("any");
    let kind = match kind_raw.trim_start_matches("minecraft:") {
        "slime" => "cube_mob",
        k => k,
    };
    let component = match kind {
        k if VARIANT_KINDS.contains(&k) => {
            ts.remove("variant").map(|v| (format!("{k}/variant"), v))
        }
        "sheep" => ts.remove("color").map(|v| ("sheep/color".to_owned(), v)),
        _ => None,
    };
    if let Some((name, v)) = component {
        let components = o.entry(key("components")).or_insert_with(|| json!({}));
        if let Some(c) = components.as_object_mut() {
            c.insert(key(&name), v);
        }
    }
    for f in ["looking_at", "entity_struck"] {
        if let Some(v) = ts.get_mut(f) {
            upgrade_entity_predicate(v);
        }
    }
    if !ts.is_empty() || !(kind == "any" || VARIANT_KINDS.contains(&kind)) {
        o.insert(key(&format!("type_specific/{kind}")), Value::Object(ts));
    }
}

fn named_tool_condition(predicate: &Value) -> Option<&'static str> {
    let keys: Vec<&str> = predicate.as_object()?.keys().map(String::as_str).collect();
    match keys.as_slice() {
        ["predicates"] => {
            let list = predicate["predicates"]["minecraft:enchantments"].as_array()?;
            let [e] = list.as_slice() else {
                return None;
            };
            let silk = e["enchantments"] == "minecraft:silk_touch"
                && e["levels"]["min"].as_u64().unwrap_or(1) <= 1
                && e["levels"].get("max").is_none()
                && predicate["predicates"].as_object()?.len() == 1;
            silk.then_some("minecraft:tool/can_silk_touch")
        }
        ["items"] => {
            let items = &predicate["items"];
            let shears = items == "minecraft:shears" || *items == json!(["minecraft:shears"]);
            shears.then_some("minecraft:tool/can_shear")
        }
        _ => None,
    }
}

fn upgrade_predicate(v: &mut Value) {
    if let Value::Array(list) = v {
        let mut list = std::mem::take(list);
        list.iter_mut().for_each(upgrade_condition);
        *v = match <[Value; 1]>::try_from(list) {
            Ok([c]) => c,
            Err(list) => json!({"type": "minecraft:all_of", "terms": list}),
        };
    } else {
        upgrade_condition(v);
    }
}

fn upgrade_condition(c: &mut Value) {
    rename_kind(c, "condition");
    if let Some(Value::String(kind)) = c.get_mut("type") {
        if !kind.contains(':') {
            let namespaced = format!("minecraft:{kind}");
            *kind = namespaced;
        }
    }
    if c["type"] == "minecraft:reference" {
        if let Some(name) = c.get("name").filter(|n| n.is_string()) {
            *c = name.clone();
            return;
        }
    }
    if c["type"] == "minecraft:block_state_property" {
        if let Some(o) = c.as_object_mut() {
            o.insert("type".to_owned(), json!("minecraft:match_block"));
            for (old, new) in [("block", "blocks"), ("properties", "state")] {
                if let Some(v) = o.remove(old) {
                    o.insert(new.to_owned(), v);
                }
            }
        }
    }
    if let Some(term) = c.get_mut("term") {
        upgrade_condition(term);
    }
    if let Some(Value::Array(terms)) = c.get_mut("terms") {
        terms.iter_mut().for_each(upgrade_condition);
    }
    if c["type"] == "minecraft:match_tool" {
        if let Some(named) = named_tool_condition(&c["predicate"]) {
            *c = json!(named);
        }
    }
    match c["type"].as_str() {
        Some("minecraft:entity_properties") => {
            if let Some(p) = c.get_mut("predicate") {
                upgrade_entity_predicate(p);
            }
        }
        Some("minecraft:damage_source_properties") => {
            for key in ["direct_entity", "source_entity"] {
                if let Some(p) = c["predicate"].get_mut(key) {
                    upgrade_entity_predicate(p);
                }
            }
        }
        _ => {}
    }
}

fn upgrade_loot(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(upgrade_loot),
        Value::Object(o) => {
            if o.get("type").and_then(Value::as_str) == Some("minecraft:loot_table")
                && o.get("value").and_then(Value::as_str) == Some("minecraft:empty")
            {
                o.remove("value");
                o.insert("type".to_owned(), json!("minecraft:empty"));
            }
            if let Some(Value::Array(pools)) = o.get_mut("pools") {
                for pool in pools {
                    for key in ["rolls", "bonus_rolls"] {
                        if let Some(n) = pool.get_mut(key) {
                            type_number(n);
                        }
                    }
                    upgrade_tag_entries(pool.get_mut("entries"));
                }
            }
            if let Some(Value::Array(mut list)) = o.remove("conditions") {
                list.iter_mut().for_each(upgrade_condition);
                let one = match <[Value; 1]>::try_from(list) {
                    Ok([c]) => c,
                    Err(list) => json!({"type": "minecraft:all_of", "terms": list}),
                };
                o.insert("condition".to_owned(), one);
            }
            if let Some(Value::Array(mut list)) = o.remove("functions") {
                list.iter_mut().for_each(upgrade_function);
                o.insert("modifier".to_owned(), Value::Array(list));
            }
            for (k, x) in o.iter_mut() {
                if !matches!(
                    k.as_str(),
                    "condition" | "modifier" | "components" | "tag" | "item_filter"
                ) {
                    upgrade_loot(x);
                }
            }
        }
        _ => {}
    }
}

fn upgrade_tag_entries(entries: Option<&mut Value>) {
    for entry in entries
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object_mut)
    {
        if matches!(
            entry.get("type").and_then(Value::as_str),
            Some("minecraft:tag" | "tag")
        ) {
            if let Some(Value::String(tag)) = entry.remove("name") {
                entry
                    .entry("items")
                    .or_insert_with(|| json!(format!("#{tag}")));
            }
        }
        upgrade_tag_entries(entry.get_mut("children"));
    }
}

fn upgrade_function(f: &mut Value) {
    rename_kind(f, "function");
    let kind = f["type"].as_str().unwrap_or_default().to_owned();
    match kind.strip_prefix("minecraft:").unwrap_or(&kind) {
        "reference" if f.get("conditions").is_none() => {
            if let Some(name) = f.get("name").filter(|n| n.is_string()) {
                *f = name.clone();
                return;
            }
        }
        "set_contents" => upgrade_tag_entries(f.get_mut("entries")),
        "sequence" => {
            if let Some(Value::Array(mut steps)) =
                f.as_object_mut().and_then(|o| o.remove("functions"))
            {
                steps.iter_mut().for_each(upgrade_function);
                upgrade_loot(f);
                f["functions"] = Value::Array(steps);
                return;
            }
        }
        _ => {}
    }
    type_function_numbers(f);
    upgrade_loot(f);
}

fn type_number(v: &mut Value) {
    let Some(o) = v.as_object_mut() else {
        return;
    };
    if !o.contains_key("type") && o.contains_key("min") && o.contains_key("max") {
        o.insert("type".to_owned(), json!("minecraft:uniform"));
    }
    let kind = o.get("type").and_then(Value::as_str).unwrap_or_default().to_owned();
    let bounds: &[&str] = match kind.strip_prefix("minecraft:").unwrap_or(&kind) {
        "uniform" => &["min", "max"],
        "binomial" => &["n", "p"],
        _ => &[],
    };
    for key in bounds {
        if let Some(b) = o.get_mut(*key) {
            type_number(b);
        }
    }
}

fn each_function_number(map: &mut serde_json::Map<String, Value>, list: &str, key: &str) {
    for x in map
        .get_mut(list)
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(n) = x.get_mut(key) {
            type_number(n);
        }
    }
}

fn type_function_numbers(f: &mut Value) {
    let kind = f["type"].as_str().unwrap_or_default().to_owned();
    let Some(map) = f.as_object_mut() else {
        return;
    };
    match kind.strip_prefix("minecraft:").unwrap_or(&kind) {
        "set_stew_effect" => each_function_number(map, "effects", "duration"),
        "set_attributes" => each_function_number(map, "modifiers", "amount"),
        "set_enchantments" => {
            for level in map
                .get_mut("enchantments")
                .and_then(Value::as_object_mut)
                .into_iter()
                .flatten()
            {
                type_number(level.1);
            }
        }
        "limit_count" => {
            if let Some(limit) = map.get_mut("limit") {
                for key in ["min", "max"] {
                    if let Some(n) = limit.get_mut(key) {
                        type_number(n);
                    }
                }
            }
        }
        k => {
            let key = match k {
                "set_count" | "enchanted_count_increase" => "count",
                "set_damage" => "damage",
                "enchant_with_levels" => "levels",
                "set_ominous_bottle_amplifier" => "amplifier",
                _ => return,
            };
            if let Some(n) = map.get_mut(key) {
                type_number(n);
            }
        }
    }
}

fn mod_item_predicate(v: &Value) -> Option<String> {
    match v {
        Value::Object(o) => ["components", "predicates"]
            .iter()
            .filter_map(|key| o.get(*key)?.as_object())
            .flat_map(|m| m.keys())
            .find(|k| k.split_once(':').is_some_and(|(ns, _)| ns != "minecraft"))
            .cloned()
            .or_else(|| o.values().find_map(mod_item_predicate)),
        Value::Array(a) => a.iter().find_map(mod_item_predicate),
        _ => None,
    }
}

fn mod_trigger(criteria: &Value) -> Option<&str> {
    criteria
        .as_object()?
        .values()
        .filter_map(|c| c["trigger"].as_str())
        .find(|t| t.split_once(':').is_some_and(|(ns, _)| ns != "minecraft"))
}

fn recipe_results(recipe: &Value) -> Vec<&str> {
    ["result", "output", "results", "outputs"]
        .iter()
        .filter_map(|key| recipe.get(*key))
        .flat_map(|v| match v {
            Value::Array(list) => list.iter().collect::<Vec<&Value>>(),
            one => vec![one],
        })
        .filter_map(|v| {
            v.as_str()
                .or_else(|| v["id"].as_str())
                .or_else(|| v["item"].as_str())
        })
        .collect()
}

fn recipe_ingredients(recipe: &Value) -> Vec<&str> {
    fn items<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
        match v {
            Value::String(item) if !item.starts_with('#') => out.push(item),
            Value::Array(list) => list.iter().for_each(|v| items(v, out)),
            Value::Object(map) if !recipe_parts(map).is_empty() => recipe_parts(map)
                .iter()
                .filter_map(|field| map.get(*field))
                .for_each(|v| items(v, out)),
            Value::Object(map) => {
                out.extend(map.get("item").and_then(Value::as_str));
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for key in ["ingredient", "ingredients", "base", "addition", "template"] {
        items(&recipe[key], &mut out);
    }
    for symbol in recipe["key"]
        .as_object()
        .into_iter()
        .flat_map(|key| key.values())
    {
        items(symbol, &mut out);
    }
    out
}

fn loot_names<'a>(table: &'a Value, items: &mut Vec<&'a str>, tables: &mut Vec<&'a str>) {
    fn names<'a>(v: Option<&'a Value>, out: &mut Vec<&'a str>) {
        match v {
            Some(Value::String(name)) => out.push(name),
            Some(Value::Array(names)) => out.extend(names.iter().filter_map(Value::as_str)),
            _ => {}
        }
    }
    match table {
        Value::Array(list) => list.iter().for_each(|v| loot_names(v, items, tables)),
        Value::Object(map) => {
            let is = |key: &str, kind: &str| {
                map.get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|v| v.strip_prefix("minecraft:").unwrap_or(v) == kind)
            };
            if is("type", "item") {
                items.extend(map.get("name").and_then(Value::as_str));
            }
            if is("type", "set_item") || is("function", "set_item") {
                items.extend(map.get("item").and_then(Value::as_str));
            }
            names(map.get("items"), items);
            if is("type", "loot_table") {
                names(map.get("value"), tables);
            }
            if is("type", "set_loot_table") || is("function", "set_loot_table") {
                tables.extend(map.get("loot_table_id").and_then(Value::as_str));
            }
            let sets_data = is("type", "set_custom_data") || is("function", "set_custom_data");
            for (key, v) in map {
                let custom = key.strip_prefix("minecraft:").unwrap_or(key) == "custom_data";
                if !custom && !(sets_data && key == "tag") {
                    loot_names(v, items, tables);
                }
            }
        }
        _ => {}
    }
}

fn own_components(v: &Value, owned: &[String]) -> bool {
    match v {
        Value::Array(list) => list.iter().any(|v| own_components(v, owned)),
        Value::Object(map) => map.iter().any(|(key, v)| {
            let sets_data = ["function", "type"].iter().any(|k| {
                map.get(*k)
                    .and_then(Value::as_str)
                    .is_some_and(|f| f.strip_prefix("minecraft:").unwrap_or(f) == "set_custom_data")
            });
            if key.strip_prefix("minecraft:").unwrap_or(key) == "custom_data"
                || (sets_data && key == "tag")
            {
                return false;
            }
            let own = key.strip_prefix("minecraft:").unwrap_or(key) == "components"
                && v.as_object().is_some_and(|patch| {
                    patch.keys().any(|id| {
                        id.trim_start_matches('!')
                            .split_once(':')
                            .is_some_and(|(ns, _)| owned.iter().any(|o| o == ns))
                    })
                });
            own || own_components(v, owned)
        }),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Carry rules: paths, namespaces, folder renames
// ---------------------------------------------------------------------------

const RENAMED_IN_1_21: [(&str, &str); 13] = [
    ("recipes", "recipe"),
    ("loot_tables", "loot_table"),
    ("structures", "structure"),
    ("advancements", "advancement"),
    ("predicates", "predicate"),
    ("item_modifiers", "item_modifier"),
    ("functions", "function"),
    ("tags/blocks", "tags/block"),
    ("tags/items", "tags/item"),
    ("tags/entity_types", "tags/entity_type"),
    ("tags/fluids", "tags/fluid"),
    ("tags/game_events", "tags/game_event"),
    ("tags/functions", "tags/function"),
];

const RENAMED_WORLDGEN: [(&str, &str); 2] = [
    ("configured_carver", "carver"),
    ("configured_feature", "feature"),
];

fn renamed_path(name: &str, present: &BTreeSet<String>) -> Option<String> {
    let (ns, rest) = name.strip_prefix("data/")?.split_once('/')?;
    let renamed = RENAMED_IN_1_21
        .iter()
        .find_map(|(before, after)| {
            let file = rest.strip_prefix(before)?.strip_prefix('/')?;
            (!file.is_empty() && !file.ends_with('/')).then(|| format!("data/{ns}/{after}/{file}"))
        })
        .or_else(|| {
            let worldgen = rest.strip_prefix("worldgen/")?;
            RENAMED_WORLDGEN.iter().find_map(|(before, after)| {
                let file = worldgen.strip_prefix(before)?.strip_prefix('/')?;
                (!file.is_empty() && !file.ends_with('/'))
                    .then(|| format!("data/{ns}/worldgen/{after}/{file}"))
            })
        })?;
    (!present.contains(&renamed)).then_some(renamed)
}

fn split_name(name: &str) -> Option<(&str, &str, &str)> {
    let mut parts = name.splitn(3, '/');
    let (root, ns, rest) = (parts.next()?, parts.next()?, parts.next()?);
    let carried = (root == "assets" || root == "data") && !rest.is_empty() && !name.ends_with('/');
    carried.then_some((root, ns, rest))
}

fn shared_tag(root: &str, ns: &str, rest: &str) -> bool {
    root == "data" && (ns == "minecraft" || ns == "c") && rest.starts_with("tags/")
}

fn shared_item_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn shared_allowed(root: &str, ns: &str, rest: &str) -> bool {
    if shared_tag(root, ns, rest) {
        return true;
    }
    if root == "assets" && ns == "minecraft" {
        if rest.starts_with("atlases/") && rest.ends_with(".json") {
            return true;
        }
        if let Some(item) = rest
            .strip_prefix("items/")
            .and_then(|f| f.strip_suffix(".json"))
        {
            return shared_item_name(item);
        }
    }
    if root == "data" && ns == "horizon" {
        if rest == "tags/block/golem_heads.json" {
            return true;
        }
        if let Some(job) = rest
            .strip_prefix("tags/block/villager_secondary_poi/")
            .and_then(|f| f.strip_suffix(".json"))
        {
            return shared_item_name(job);
        }
    }
    false
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

fn claim_extra_namespaces(
    zip: &mut ZipArchive<fs::File>,
    entries: &[EntryInfo],
    base: &BTreeSet<String>,
) -> Vec<String> {
    let mut candidates: BTreeSet<String> = BTreeSet::new();
    for e in entries {
        if e.is_dir {
            continue;
        }
        let Some((root, ns, rest)) = split_name(&e.name) else {
            continue;
        };
        if base.contains(ns)
            || NOT_CLAIMED.contains(&ns)
            || !valid_namespace(ns)
            || (root == "data" && rest.starts_with("tags/"))
        {
            continue;
        }
        candidates.insert(ns.to_owned());
    }
    if candidates.is_empty() {
        return Vec::new();
    }
    let mut texts: Vec<(String, Vec<u8>)> = Vec::new();
    for e in entries {
        if e.is_dir {
            continue;
        }
        let Some((root, ns, rest)) = split_name(&e.name) else {
            continue;
        };
        let owner = if shared_tag(root, ns, rest) {
            String::new()
        } else if base.contains(ns) || candidates.contains(ns) {
            ns.to_owned()
        } else {
            continue;
        };
        if !e.name.ends_with(".json") {
            continue;
        }
        if let Ok(bytes) = read_entry(zip, e.index, MAX_JSON_SCAN as u64) {
            texts.push((owner, bytes));
        }
    }
    let mut owned: BTreeSet<String> = BTreeSet::new();
    owned.insert(String::new());
    for ns in base {
        owned.insert(ns.clone());
    }
    let mut claimed = Vec::new();
    loop {
        let found = candidates
            .iter()
            .find(|ns| {
                let id = format!("\"{ns}:");
                let tag = format!("\"#{ns}:");
                texts.iter().any(|(owner, text)| {
                    owned.contains(owner)
                        && (contains_bytes(text, id.as_bytes())
                            || contains_bytes(text, tag.as_bytes()))
                })
            })
            .cloned();
        let Some(ns) = found else {
            break;
        };
        candidates.remove(&ns);
        owned.insert(ns.clone());
        claimed.push(ns);
    }
    claimed.sort();
    claimed
}

/// Item models another item's overrides reach: looks, not items.
fn variant_models(overrides: &BTreeMap<String, BTreeSet<String>>) -> BTreeSet<String> {
    let targets: BTreeSet<&String> = overrides.values().flatten().collect();
    let mut todo: Vec<&String> = overrides.keys().filter(|m| !targets.contains(m)).collect();
    let mut variants = BTreeSet::new();
    while let Some(m) = todo.pop() {
        for target in overrides.get(m).into_iter().flatten() {
            if variants.insert(target.clone()) {
                todo.push(target);
            }
        }
    }
    variants
}

/// Blocks the carried `minecraft:mineable/pickaxe` tag names (own
/// `tags/block` or old `tags/blocks`, `#tag`s followed).
fn tagged_pickaxe(parsed: &BTreeMap<String, Value>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut todo = vec!["minecraft:mineable/pickaxe".to_owned()];
    while let Some(tag) = todo.pop() {
        if !seen.insert(tag.clone()) {
            continue;
        }
        let (ns, path) = tag.split_once(':').unwrap_or(("minecraft", &tag));
        let value = ["block", "blocks"].iter().find_map(|folder| {
            parsed.get(&format!("data/{ns}/tags/{folder}/{path}.json"))
        });
        let Some(value) = value else {
            continue;
        };
        for e in value["values"].as_array().into_iter().flatten() {
            let id = e.as_str().or_else(|| e["id"].as_str()).unwrap_or_default();
            match id.strip_prefix('#') {
                Some(t) if t.contains(':') => todo.push(t.to_owned()),
                Some(t) => todo.push(format!("minecraft:{t}")),
                None => {
                    out.insert(id.to_owned());
                }
            }
        }
    }
    out
}

fn write_hmod_atomic(archive: &Path, manifest: &[u8], files: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let dir = archive
        .parent()
        .ok_or_else(|| format!("archive path {} has no folder", archive.display()))?;
    fs::create_dir_all(dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
    let name = archive
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("bad archive name {}", archive.display()))?;
    let tmp = dir.join(format!(".{name}.pyre-new"));
    if tmp.exists() {
        let _ = fs::remove_file(&tmp);
    }
    let result = (|| -> Result<(), String> {
        let out = fs::File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
        let mut zip = ZipWriter::new(out);
        let options = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(0o644);
        zip.start_file("horizon-mod.toml", options)
            .map_err(|e| format!("write horizon-mod.toml: {e}"))?;
        zip.write_all(manifest)
            .map_err(|e| format!("write horizon-mod.toml: {e}"))?;
        for (path, bytes) in files {
            zip.start_file(path.as_str(), options)
                .map_err(|e| format!("write {path}: {e}"))?;
            zip.write_all(bytes)
                .map_err(|e| format!("write {path}: {e}"))?;
        }
        zip.finish()
            .map_err(|e| format!("finish {}: {e}", tmp.display()))?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if archive.exists() {
        fs::remove_file(archive).map_err(|e| format!("replace {}: {e}", archive.display()))?;
    }
    if let Err(e) = fs::rename(&tmp, archive) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("rename {}: {e}", archive.display()));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Port
// ---------------------------------------------------------------------------

/// Reads `jar_path`, emits `<out_dir>/<mod_id>.hmod`, and returns what Horizon
/// can run from it and what still needs Java.
#[allow(dead_code)]
pub fn port_jar(jar_path: &Path, out_dir: &Path, jar_label: &str) -> Result<PortReport, String> {
    port_jar_with_origin(jar_path, out_dir, jar_label, None)
}

/// Like [`port_jar`], optionally recording the Java mod's page as
/// `ported_from.url` when the origin metadata is complete and valid.
pub fn port_jar_with_origin(
    jar_path: &Path,
    out_dir: &Path,
    jar_label: &str,
    origin: Option<&str>,
) -> Result<PortReport, String> {
    let file = fs::File::open(jar_path).map_err(|e| format!("open {}: {e}", jar_path.display()))?;
    let mut zip = ZipArchive::new(file)
        .map_err(|e| format!("{} is not a readable jar: {e}", jar_path.display()))?;
    if zip.len() > MAX_ENTRIES {
        return Err(format!(
            "{} has {} entries - more than the {MAX_ENTRIES} a mod jar may have.",
            jar_path.display(),
            zip.len()
        ));
    }
    let mut entries: Vec<EntryInfo> = Vec::with_capacity(zip.len());
    for i in 0..zip.len() {
        let e = zip
            .by_index_raw(i)
            .map_err(|e| format!("read jar entry {i}: {e}"))?;
        entries.push(EntryInfo {
            index: i,
            name: e.name().to_string(),
            is_dir: e.is_dir(),
        });
    }
    let find = |name: &str| entries.iter().find(|e| e.name == name).map(|e| e.index);

    let neoforge = find("META-INF/neoforge.mods.toml");
    let forge = find("META-INF/mods.toml");
    let fabric = find("fabric.mod.json");
    let quilt = find("quilt.mod.json");
    let loader = if neoforge.is_some() {
        "neoforge"
    } else if forge.is_some() {
        "forge"
    } else if fabric.is_some() {
        "fabric"
    } else if quilt.is_some() {
        "quilt"
    } else {
        ""
    };

    let mut meta = Meta::default();
    if let Some(i) = neoforge {
        if let Ok(bytes) = read_entry(&mut zip, i, MAX_META) {
            parse_forge_toml(&String::from_utf8_lossy(&bytes), &mut meta);
        }
    }
    if let Some(i) = forge {
        if meta.id.is_empty() {
            if let Ok(bytes) = read_entry(&mut zip, i, MAX_META) {
                parse_forge_toml(&String::from_utf8_lossy(&bytes), &mut meta);
            }
        }
    }
    if let Some(i) = fabric {
        if let Ok(bytes) = read_entry(&mut zip, i, MAX_META) {
            parse_fabric_like(&String::from_utf8_lossy(&bytes), &mut meta, false);
        }
    }
    if let Some(i) = quilt {
        if meta.id.is_empty() {
            if let Ok(bytes) = read_entry(&mut zip, i, MAX_META) {
                parse_fabric_like(&String::from_utf8_lossy(&bytes), &mut meta, true);
            }
        }
    }
    if meta.id.trim().is_empty() {
        meta.id = fallback_id(jar_label);
    }
    meta.id = meta.id.trim().to_string();
    if meta.version.contains("${") {
        meta.version = String::new();
    }
    meta.version = meta.version.trim().to_string();
    let folder = folder_id(&meta.id);
    let decl_ns = if meta.id != folder && valid_namespace(&meta.id) {
        meta.id.clone()
    } else {
        folder.clone()
    };

    let present: BTreeSet<String> = entries
        .iter()
        .filter(|e| !e.is_dir)
        .map(|e| e.name.clone())
        .collect();
    let mut base: BTreeSet<String> = BTreeSet::new();
    base.insert(folder.clone());
    if decl_ns != folder {
        base.insert(decl_ns.clone());
    }
    let claimed = claim_extra_namespaces(&mut zip, &entries, &base);
    let mut manifest_namespaces: Vec<String> = Vec::new();
    if decl_ns != folder {
        manifest_namespaces.push(decl_ns.clone());
    }
    for ns in claimed {
        if ns != folder
            && valid_namespace(&ns)
            && !manifest_namespaces.contains(&ns)
        {
            manifest_namespaces.push(ns);
        }
    }
    manifest_namespaces.sort();
    manifest_namespaces.dedup();
    let mut owned: Vec<String> = vec![folder.clone()];
    for ns in &manifest_namespaces {
        if ns != &folder {
            owned.push(ns.clone());
        }
    }

    // Mixin configs: declared ones plus any `*.mixins.json` shipped in the jar.
    let mut mixin_candidates: Vec<String> = meta.mixin_configs.clone();
    for e in &entries {
        if !e.is_dir && e.name.ends_with(".mixins.json") && !mixin_candidates.contains(&e.name) {
            mixin_candidates.push(e.name.clone());
        }
    }
    let mut mixin_count = 0usize;
    let mut mixin_names: Vec<String> = Vec::new();
    let mut seen_configs: BTreeSet<String> = BTreeSet::new();
    for want in &mixin_candidates {
        let found = entries.iter().find(|e| {
            !e.is_dir && (e.name == *want || e.name.ends_with(&format!("/{want}")))
        });
        let Some(e) = found else { continue };
        if !seen_configs.insert(e.name.clone()) {
            continue;
        }
        let label = e
            .name
            .rsplit('/')
            .next()
            .unwrap_or(&e.name)
            .trim_end_matches(".json")
            .trim_end_matches(".mixins")
            .to_string();
        if !label.is_empty() {
            mixin_names.push(label);
        }
        if let Ok(bytes) = read_entry(&mut zip, e.index, MAX_META) {
            if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                for key in ["mixins", "client", "server"] {
                    if let Some(arr) = v[key].as_array() {
                        mixin_count += arr.len();
                    }
                }
            }
        }
    }
    if mixin_count == 0 && !mixin_names.is_empty() {
        mixin_count = mixin_names.len();
    }

    let mut seen_namespaces: BTreeSet<String> = BTreeSet::new();
    for e in &entries {
        if e.is_dir {
            continue;
        }
        if let Some((_, ns, _)) = split_name(&e.name) {
            if ns != "minecraft" {
                seen_namespaces.insert(ns.to_owned());
            }
        }
    }

    // ---- load every file a content mod may hold, inside the size caps
    let mut class_count = 0usize;
    let mut skipped_mc = 0usize;
    let mut skipped_ns = 0usize;
    let mut skipped_horizon = 0usize;
    let mut invalid_paths = 0usize;
    let mut executables = 0usize;
    let mut duplicates = 0usize;
    let mut oversize = 0usize;
    let mut over_budget = 0usize;
    let mut unreadable = 0usize;
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut occupied: BTreeSet<String> = BTreeSet::new();
    let mut total_bytes = 0u64;
    for e in &entries {
        if e.is_dir {
            continue;
        }
        if e.name.ends_with(".class") {
            class_count += 1;
            continue;
        }
        let renamed = renamed_path(&e.name, &present).unwrap_or_else(|| e.name.clone());
        let Some((root, ns, rest)) = split_name(&renamed) else {
            continue;
        };
        if !owned.iter().any(|o| o == ns) && !shared_allowed(root, ns, rest) {
            if ns == "minecraft" {
                skipped_mc += 1;
            } else if ns == "horizon" {
                skipped_horizon += 1;
            } else {
                skipped_ns += 1;
            }
            continue;
        }
        if !content_path_ok(&renamed) {
            invalid_paths += 1;
            continue;
        }
        if executable_name(&renamed) {
            executables += 1;
            continue;
        }
        let folded = renamed.to_ascii_lowercase();
        if occupied.contains(&folded) {
            duplicates += 1;
            continue;
        }
        let declared = match zip.by_index_raw(e.index) {
            Ok(entry) => entry.size(),
            Err(_) => {
                unreadable += 1;
                continue;
            }
        };
        if declared > MAX_FILE {
            oversize += 1;
            continue;
        }
        let bytes = match read_entry(&mut zip, e.index, MAX_FILE) {
            Ok(bytes) => bytes,
            Err(_) => {
                unreadable += 1;
                continue;
            }
        };
        if bytes.len() as u64 > MAX_FILE {
            oversize += 1;
            continue;
        }
        if executable_header(&bytes) {
            executables += 1;
            continue;
        }
        if total_bytes + bytes.len() as u64 > MAX_TOTAL {
            over_budget += 1;
            continue;
        }
        total_bytes += bytes.len() as u64;
        occupied.insert(folded);
        files.insert(renamed, bytes);
    }

    // ---- JSON cleanup: BOM, comments, invalid JSON/.mcmeta
    let mut parsed: BTreeMap<String, Value> = BTreeMap::new();
    let mut dirty: BTreeSet<String> = BTreeSet::new();
    let mut invalid_json = 0usize;
    let json_names: Vec<String> = files
        .keys()
        .filter(|n| n.ends_with(".json") || n.ends_with(".mcmeta"))
        .cloned()
        .collect();
    for name in json_names {
        let Some(mut bytes) = files.get(&name).cloned() else {
            continue;
        };
        let mut changed = false;
        if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
            bytes.drain(..3);
            changed = true;
        }
        let value = match serde_json::from_slice::<Value>(&bytes) {
            Ok(v) => v,
            Err(_) => {
                let cleaned = without_comments(&bytes);
                match serde_json::from_slice::<Value>(&cleaned) {
                    Ok(v) => {
                        changed = true;
                        v
                    }
                    Err(_) => {
                        invalid_json += 1;
                        files.remove(&name);
                        continue;
                    }
                }
            }
        };
        if changed {
            bytes = serde_json::to_vec_pretty(&value).unwrap_or(bytes);
        }
        files.insert(name.clone(), bytes);
        if name.ends_with(".json") {
            parsed.insert(name, value);
        }
    }

    // Advancements whose criteria depend on Java-only triggers or item
    // components/predicates: the game refuses the whole data load for them.
    let mut advancements_skipped = 0usize;
    let adv_names: Vec<String> = parsed
        .keys()
        .filter(|name| {
            split_name(name)
                .is_some_and(|(root, _, rest)| root == "data" && rest.starts_with("advancement/"))
        })
        .cloned()
        .collect();
    for name in adv_names {
        let Some(v) = parsed.get(&name) else {
            continue;
        };
        let criteria = &v["criteria"];
        if mod_item_predicate(criteria).is_some() || mod_trigger(criteria).is_some() {
            parsed.remove(&name);
            files.remove(&name);
            dirty.remove(&name);
            advancements_skipped += 1;
        }
    }

    // ---- carry and upgrade each kept JSON file
    let mut recipes = 0usize;
    let mut loot = 0usize;
    let mut worldgen = 0usize;
    let mut unsupported_recipes = 0usize;
    let names: Vec<String> = parsed.keys().cloned().collect();
    for name in names {
        let Some((root, ns, rest)) = split_name(&name) else {
            continue;
        };
        let owned_ns = owned.iter().any(|o| o == ns);
        let shared = shared_tag(root, ns, rest);
        let Some(v) = parsed.get_mut(&name) else {
            continue;
        };
        let before = v.clone();
        if root == "assets" && owned_ns {
            if (rest.starts_with("models/") || rest.starts_with("blockstates/"))
                && name.ends_with(".json")
            {
                renamed_assets(v);
            }
        } else if root == "data" {
            if !shared && rest.contains("tags/") {
                if let Some(o) = v.as_object_mut() {
                    o.remove("replace");
                }
            }
            if owned_ns {
                renamed_ids(v);
                if rest.starts_with("worldgen/") || rest.starts_with("structure/") {
                    if name.ends_with(".json") {
                        worldgen += 1;
                    }
                }
                if rest.starts_with("recipe/") && name.ends_with(".json") {
                    recipes += 1;
                    let kind = v["type"].as_str().unwrap_or("").to_owned();
                    let vanilla = kind.starts_with("minecraft:");
                    if vanilla {
                        if let Some(o) = v.as_object_mut() {
                            o.remove("neoforge:conditions");
                        }
                        rename_result_item(v);
                        if !upgrade_recipe(v) {
                            unsupported_recipes += 1;
                        }
                    } else {
                        drop_unanswered_conditions(v);
                        unsupported_recipes += 1;
                    }
                } else if rest.starts_with("loot_table/") && name.ends_with(".json") {
                    loot += 1;
                    upgrade_loot(v);
                    renamed_ids(v);
                } else if rest.starts_with("predicate/") && name.ends_with(".json") {
                    upgrade_predicate(v);
                    renamed_ids(v);
                } else if rest.starts_with("advancement/") && name.ends_with(".json") {
                    upgrade_advancement(v);
                }
            }
        }
        if *v != before {
            dirty.insert(name);
        }
    }
    for name in &dirty {
        if let Some(v) = parsed.get(name) {
            if let Ok(bytes) = serde_json::to_vec_pretty(v) {
                files.insert(name.clone(), bytes);
            }
        }
    }

    // ---- declarations from the jar's own blockstates and item models
    let mut blockstates: BTreeMap<String, Value> = BTreeMap::new();
    let mut item_models: BTreeSet<String> = BTreeSet::new();
    let mut item_definitions_present: BTreeSet<String> = BTreeSet::new();
    let mut model_overrides: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (name, v) in &parsed {
        let Some((root, ns, rest)) = split_name(name) else {
            continue;
        };
        if root != "assets" || ns != decl_ns {
            continue;
        }
        if let Some(b) = rest.strip_prefix("blockstates/").and_then(valid_stem) {
            blockstates.insert(b, v.clone());
        } else if let Some(m) = rest.strip_prefix("models/item/").and_then(valid_stem) {
            item_models.insert(m.clone());
            for o in v["overrides"].as_array().into_iter().flatten() {
                if let Some((tns, path)) = o["model"].as_str().and_then(|t| t.split_once(':')) {
                    if tns == decl_ns {
                        if let Some(target) = path.strip_prefix("item/") {
                            if target != m {
                                model_overrides
                                    .entry(m.clone())
                                    .or_default()
                                    .insert(target.to_owned());
                            }
                        }
                    }
                }
            }
        } else if let Some(m) = rest.strip_prefix("items/").and_then(valid_stem) {
            item_definitions_present.insert(m);
        }
    }

    // Declarations that already ship in the jar count as declared.
    let mut declared_block_ids: BTreeSet<String> = BTreeSet::new();
    let mut declared_item_ids: BTreeSet<String> = BTreeSet::new();
    for (name, v) in &parsed {
        let Some((root, ns, rest)) = split_name(name) else {
            continue;
        };
        if root != "data" || !owned.iter().any(|o| o == ns) {
            continue;
        }
        if let Some(b) = rest.strip_prefix("horizon/block/").and_then(valid_stem) {
            let id = format!("{ns}:{b}");
            declared_block_ids.insert(id.clone());
            if v.get("item").and_then(Value::as_bool).unwrap_or(true) {
                declared_item_ids.insert(id);
            }
        } else if let Some(i) = rest.strip_prefix("horizon/item/").and_then(valid_stem) {
            declared_item_ids.insert(format!("{ns}:{i}"));
        }
    }

    let variants = variant_models(&model_overrides);
    for m in &item_models {
        if variants.contains(m) {
            continue;
        }
        let def_path = format!("assets/{decl_ns}/items/{m}.json");
        if files.contains_key(&def_path) {
            continue;
        }
        let def = json!({"model": {"type": "minecraft:model", "model": format!("{decl_ns}:item/{m}")}});
        if let Ok(bytes) = serde_json::to_vec_pretty(&def) {
            files.insert(def_path.clone(), bytes);
            parsed.insert(def_path, def);
        }
    }

    let pickaxe = tagged_pickaxe(&parsed);
    let mut declared_blocks = 0usize;
    let mut blocks_without_template = 0usize;
    for (b, state) in &blockstates {
        let template = block_template(b, state).map(|t| {
            if pickaxe.contains(&format!("{decl_ns}:{b}")) {
                stone_template(t)
            } else {
                t
            }
        });
        let Some(t) = template else {
            blocks_without_template += 1;
            continue;
        };
        let path = format!("data/{decl_ns}/horizon/block/{b}.json");
        if !files.contains_key(&path) {
            let decl = json!({"template": t});
            if let Ok(bytes) = serde_json::to_vec_pretty(&decl) {
                files.insert(path.clone(), bytes);
                parsed.insert(path, decl);
                let id = format!("{decl_ns}:{b}");
                declared_block_ids.insert(id.clone());
                declared_item_ids.insert(id);
            }
        }
        declared_blocks += 1;
    }

    let mut item_names: BTreeSet<String> = item_models.clone();
    item_names.extend(item_definitions_present.iter().cloned());
    let mut declared_items = 0usize;
    for m in &item_names {
        if variants.contains(m) || blockstates.contains_key(m) {
            continue;
        }
        let path = format!("data/{decl_ns}/horizon/item/{m}.json");
        if !files.contains_key(&path) {
            let decl = json!({"template": item_template(m)});
            if let Ok(bytes) = serde_json::to_vec_pretty(&decl) {
                files.insert(path.clone(), bytes);
                parsed.insert(path, decl);
                declared_item_ids.insert(format!("{decl_ns}:{m}"));
            }
        }
        declared_items += 1;
    }

    // ---- drop recipes and loot tables naming undeclared own items,
    // own data components, or own loot tables that aren't carried
    let own_undeclared = |id: &str| -> bool {
        if id.starts_with('#') {
            return false;
        }
        id.split_once(':').is_some_and(|(ns, _)| {
            owned.iter().any(|o| o == ns) && !declared_item_ids.contains(id)
        })
    };
    let mut dropped_recipes = 0usize;
    let mut recipe_drops: Vec<String> = Vec::new();
    for (name, v) in &parsed {
        let Some((root, ns, rest)) = split_name(name) else {
            continue;
        };
        if root != "data" || !owned.iter().any(|o| o == ns) {
            continue;
        }
        if rest.starts_with("recipe/") && name.ends_with(".json") {
            let bad_item = recipe_results(v)
                .into_iter()
                .chain(recipe_ingredients(v))
                .any(|id| own_undeclared(id));
            if bad_item || own_components(v, &owned) {
                recipe_drops.push(name.clone());
            }
        }
    }
    for name in &recipe_drops {
        if parsed.remove(name).is_some() {
            dropped_recipes += 1;
        }
        files.remove(name);
    }

    let mut dropped_loot = 0usize;
    let mut loot_files: BTreeMap<String, String> = BTreeMap::new();
    for name in files.keys() {
        let Some((root, ns, rest)) = split_name(name) else {
            continue;
        };
        if root != "data" || !owned.iter().any(|o| o == ns) {
            continue;
        }
        if let Some(rel) = rest
            .strip_prefix("loot_table/")
            .and_then(|r| r.strip_suffix(".json"))
        {
            if file_stem_ok(rel) {
                loot_files.insert(format!("{ns}:{rel}"), name.clone());
            }
        }
    }
    let mut loot_drops: Vec<String> = Vec::new();
    for path in loot_files.values() {
        let Some(v) = parsed.get(path) else {
            continue;
        };
        let mut items: Vec<&str> = Vec::new();
        let mut tables: Vec<&str> = Vec::new();
        loot_names(v, &mut items, &mut tables);
        if items.iter().any(|id| own_undeclared(id)) || own_components(v, &owned) {
            loot_drops.push(path.clone());
        }
    }
    for path in &loot_drops {
        if parsed.remove(path).is_some() {
            dropped_loot += 1;
        }
        files.remove(path);
    }
    let mut kept_loot: BTreeMap<String, String> = loot_files
        .into_iter()
        .filter(|(_, path)| files.contains_key(path))
        .collect();
    loop {
        let ids: BTreeSet<String> = kept_loot.keys().cloned().collect();
        let mut remove: Vec<String> = Vec::new();
        for (id, path) in &kept_loot {
            let Some(v) = parsed.get(path) else {
                continue;
            };
            let mut items: Vec<&str> = Vec::new();
            let mut tables: Vec<&str> = Vec::new();
            loot_names(v, &mut items, &mut tables);
            let missing = tables.iter().any(|t| {
                if t.starts_with('#') || t.starts_with("minecraft:") {
                    return false;
                }
                match t.split_once(':') {
                    Some((ns, _)) => owned.iter().any(|o| o == ns) && !ids.contains(*t),
                    None => false,
                }
            });
            if missing {
                remove.push(id.clone());
            }
        }
        if remove.is_empty() {
            break;
        }
        for id in remove {
            if let Some(path) = kept_loot.remove(&id) {
                files.remove(&path);
                parsed.remove(&path);
                dropped_loot += 1;
            }
        }
    }
    let recipes = recipes.saturating_sub(dropped_recipes);
    let loot = loot.saturating_sub(dropped_loot);
    let textures = files
        .keys()
        .filter(|name| {
            split_name(name).is_some_and(|(root, ns, rest)| {
                root == "assets"
                    && owned.iter().any(|o| o == ns)
                    && rest.starts_with("textures/")
            })
        })
        .count();

    // ---- manifest
    let manifest_version = manifest_version(&meta.version);
    let display_name = if meta.name.trim().is_empty() {
        meta.id.clone()
    } else {
        meta.name.trim().to_string()
    };
    let mut manifest = String::new();
    manifest.push_str(&format!("id = {}\n", toml_q(&folder)));
    manifest.push_str(&format!("name = {}\n", toml_q(&display_name)));
    manifest.push_str(&format!("version = {}\n", toml_q(&manifest_version)));
    if !meta.description.is_empty() {
        manifest.push_str(&format!("description = {}\n", toml_q(&meta.description)));
    }
    if !meta.authors.is_empty() {
        let list = meta
            .authors
            .iter()
            .map(|a| toml_q(a))
            .collect::<Vec<_>>()
            .join(", ");
        manifest.push_str(&format!("authors = [{list}]\n"));
    }
    if !meta.license.is_empty() {
        manifest.push_str(&format!("license = {}\n", toml_q(&meta.license)));
    }
    manifest.push_str("api = \"0.2\"\n");
    manifest.push_str("side = \"both\"\n");
    manifest.push_str("capabilities = [\"registries\"]\n");
    if !manifest_namespaces.is_empty() {
        let list = manifest_namespaces
            .iter()
            .map(|n| toml_q(n))
            .collect::<Vec<_>>()
            .join(", ");
        manifest.push_str(&format!("namespaces = [{list}]\n"));
    }
    let origin_url = origin.map(str::trim).filter(|u| {
        (u.starts_with("https://") || u.starts_with("http://"))
            && u.chars().count() <= 2048
            && !u.chars().any(|c| c.is_control() || c.is_whitespace())
    });
    let orig_version = meta.version.trim();
    let orig_license = meta.license.trim();
    if let Some(url) = origin_url {
        if !meta.id.trim().is_empty()
            && meta.id.trim().len() <= 256
            && !orig_version.is_empty()
            && orig_version.len() <= 256
            && !orig_license.is_empty()
            && orig_license.len() <= 256
        {
            manifest.push_str(&format!(
                "ported_from = {{ id = {}, version = {}, license = {}, url = {} }}\n",
                toml_q(meta.id.trim()),
                toml_q(orig_version),
                toml_q(orig_license),
                toml_q(url),
            ));
        }
    }

    let archive = out_dir.join(format!("{folder}.hmod"));
    write_hmod_atomic(&archive, manifest.as_bytes(), &files)?;

    // ---- report
    let has_code = class_count > 0 || mixin_count > 0;
    let content = declared_blocks + declared_items + recipes + loot + worldgen;
    let faults = dropped_recipes > 0
        || dropped_loot > 0
        || invalid_json > 0
        || blocks_without_template > 0
        || unsupported_recipes > 0;
    let verdict = if content == 0 {
        Verdict::No
    } else if has_code || faults {
        Verdict::Partly
    } else {
        Verdict::Works
    };

    let mut ports: Vec<String> = Vec::new();
    if declared_blocks > 0 {
        ports.push(plural(declared_blocks, "block declared", "blocks declared"));
    }
    if declared_items > 0 {
        ports.push(plural(declared_items, "item declared", "items declared"));
    }
    if recipes > 0 {
        ports.push(plural(recipes, "recipe", "recipes"));
    }
    if loot > 0 {
        ports.push(plural(loot, "loot table", "loot tables"));
    }
    if worldgen > 0 {
        ports.push(plural(worldgen, "worldgen file", "worldgen files"));
    }
    if textures > 0 {
        ports.push(plural(textures, "texture", "textures"));
    }

    let mut skipped: Vec<String> = Vec::new();
    if mixin_count > 0 {
        let names = if mixin_names.is_empty() {
            String::new()
        } else {
            format!(" ({})", mixin_names.join(", "))
        };
        skipped.push(format!(
            "{}{names} - inject into game code; not carried",
            plural(mixin_count, "mixin", "mixins")
        ));
    }
    if class_count > 0 {
        skipped.push(format!(
            "{} - game logic, events and rendering don't run on Horizon",
            plural(class_count, "Java class file", "Java class files")
        ));
    }
    if skipped_mc > 0 {
        skipped.push(format!(
            "{} - files in the minecraft namespace (vanilla overrides) are left out",
            plural(skipped_mc, "file", "files")
        ));
    }
    if skipped_horizon > 0 {
        skipped.push(format!(
            "{} - files in the horizon namespace are left out",
            plural(skipped_horizon, "file", "files")
        ));
    }
    if skipped_ns > 0 {
        skipped.push(format!(
            "{} - files in other namespaces are left out",
            plural(skipped_ns, "file", "files")
        ));
    }
    if invalid_paths > 0 {
        skipped.push(format!(
            "{} - unsafe paths are left out",
            plural(invalid_paths, "file with", "files with")
        ));
    }
    if executables > 0 {
        skipped.push(format!(
            "{} - executables and scripts are left out",
            plural(executables, "file", "files")
        ));
    }
    if duplicates > 0 {
        skipped.push(format!(
            "{} - duplicate paths (ignoring case) are left out",
            plural(duplicates, "file", "files")
        ));
    }
    if oversize > 0 {
        skipped.push(plural(
            oversize,
            "file too large to carry",
            "files too large to carry",
        ));
    }
    if over_budget > 0 {
        skipped.push(format!(
            "{} - past the port's size budget",
            plural(over_budget, "file", "files")
        ));
    }
    if unreadable > 0 {
        skipped.push(plural(
            unreadable,
            "unreadable file left out",
            "unreadable files left out",
        ));
    }
    if invalid_json > 0 {
        skipped.push(format!(
            "{} that do not parse",
            plural(invalid_json, "JSON file", "JSON files")
        ));
    }
    if blocks_without_template > 0 {
        skipped.push(format!(
            "{} with no matching vanilla template (left undeclared)",
            plural(blocks_without_template, "blockstate", "blockstates")
        ));
    }
    if unsupported_recipes > 0 {
        skipped.push(format!(
            "{} of custom or unsupported types kept unupgraded",
            plural(unsupported_recipes, "recipe", "recipes")
        ));
    }
    if advancements_skipped > 0 {
        skipped.push(format!(
            "{} needing Java-only triggers or item components left out",
            plural(advancements_skipped, "advancement", "advancements")
        ));
    }
    if dropped_recipes > 0 {
        skipped.push(format!(
            "{} naming undeclared own items or components left out",
            plural(dropped_recipes, "recipe", "recipes")
        ));
    }
    if dropped_loot > 0 {
        skipped.push(format!(
            "{} naming undeclared own items, components or missing tables left out",
            plural(dropped_loot, "loot table", "loot tables")
        ));
    }

    let summary = match verdict {
        Verdict::Works => format!("Content carried as a Horizon .hmod ({}).", ports.join(", ")),
        Verdict::Partly if content > 0 => format!(
            "Part of the mod carried as a Horizon .hmod ({}); the rest needs Java.",
            ports.join(", ")
        ),
        Verdict::Partly | Verdict::No if has_code => {
            "Its behaviour lives in Java classes or mixins, which Horizon doesn't run; no blocks or items were declared.".to_string()
        }
        Verdict::Partly | Verdict::No if !ports.is_empty() => format!(
            "Only assets were carried ({}); no blocks, items, recipes, loot or worldgen were declared.",
            ports.join(", ")
        ),
        Verdict::Partly | Verdict::No => "No Horizon content was found in the jar.".to_string(),
    };

    Ok(PortReport {
        mod_id: folder,
        archive,
        name: display_name,
        version: manifest_version,
        loader: loader.to_string(),
        license: meta.license.clone(),
        verdict,
        summary,
        ports,
        skipped,
        depends: meta.depends.clone(),
        namespaces: seen_namespaces.iter().cloned().collect(),
        classes: class_count,
        mixins: mixin_count,
        installed: false,
        install_rel: String::new(),
        registry_alt: None,
    })
}

/// A relative loot-table path stem: non-empty parts of `[a-z0-9_./-]`, no
/// empty or dot parts.
fn file_stem_ok(rel: &str) -> bool {
    !rel.is_empty()
        && rel.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-' | b'/')
        })
        && rel
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn jar(dir: &Path, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let path = dir.join(name);
        let mut zip = ZipWriter::new(fs::File::create(&path).unwrap());
        for (n, bytes) in files {
            zip.start_file(*n, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pyre-porter-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn read_hmod(path: &Path) -> (Vec<String>, BTreeMap<String, Vec<u8>>) {
        let file = fs::File::open(path).unwrap();
        let mut zip = ZipArchive::new(file).unwrap();
        let mut order = Vec::new();
        let mut entries = BTreeMap::new();
        for i in 0..zip.len() {
            let mut e = zip.by_index(i).unwrap();
            let name = e.name().to_string();
            let mode = e.unix_mode().unwrap_or(0);
            assert_eq!(mode & 0o111, 0, "{name} must not be executable");
            let mut bytes = Vec::new();
            e.read_to_end(&mut bytes).unwrap();
            order.push(name.clone());
            entries.insert(name, bytes);
        }
        (order, entries)
    }

    fn json_entry(entries: &BTreeMap<String, Vec<u8>>, name: &str) -> Value {
        serde_json::from_slice(&entries[name]).unwrap()
    }

    const FABRIC: &[u8] = br#"{"schemaVersion":1,"id":"ruby","name":"Ruby Mod","version":"1.2.3","description":"Adds ruby things","license":"MIT","authors":[{"name":"Ann"}],"depends":{"fabricloader":">=0.16","minecraft":"~26.3","fabric-api":"*"}}"#;

    #[test]
    fn content_only_jar_emits_installable_hmod() {
        let dir = temp("works");
        let path = jar(
            &dir,
            "ruby.jar",
            &[
                ("fabric.mod.json", FABRIC),
                ("assets/ruby/items/ruby.json", b"{}"),
                ("assets/ruby/models/item/ruby.json", br#"{"parent":"minecraft:item/generated","textures":{"layer0":"ruby:item/ruby"}}"#),
                (
                    "assets/ruby/blockstates/ruby_slab.json",
                    br#"{"variants":{"type=bottom":{"model":"ruby:block/ruby_slab"},"type=top":{"model":"ruby:block/ruby_slab_top"}}}"#,
                ),
                ("assets/ruby/models/item/ruby_slab.json", b"{}"),
                ("assets/ruby/textures/item/ruby.png", b"png"),
                ("data/ruby/recipe/ruby.json", br#"{"type":"minecraft:crafting_shapeless","ingredients":[{"item":"ruby:ruby_slab"}],"result":{"item":"ruby:ruby"}}"#),
                (
                    "data/minecraft/tags/block/mineable/pickaxe.json",
                    br#"{"values":["ruby:ruby_slab"]}"#,
                ),
                ("data/ruby/loot_table/blocks/ruby_slab.json", br#"{"pools":[]}"#),
            ],
        );
        let out = dir.join("out");
        let rep = port_jar_with_origin(
            &path,
            &out,
            "ruby.jar",
            Some("https://modrinth.com/mod/ruby"),
        )
        .unwrap();
        assert_eq!(rep.verdict, Verdict::Works, "{rep:?}");
        assert_eq!(rep.mod_id, "ruby");
        assert_eq!(rep.archive, out.join("ruby.hmod"));
        assert!(rep.archive.is_file());
        assert_eq!(rep.loader, "fabric");
        assert_eq!(rep.name, "Ruby Mod");
        assert_eq!(rep.version, "1.2.3");
        assert!(rep.ports.iter().any(|p| p == "1 block declared"));
        assert!(rep.ports.iter().any(|p| p == "1 item declared"));
        assert!(rep.ports.iter().any(|p| p == "1 recipe"));
        assert!(rep.ports.iter().any(|p| p == "1 loot table"));
        assert!(rep.ports.iter().any(|p| p == "1 texture"));
        assert!(rep.depends.iter().any(|d| d == "fabric-api"));
        assert!(!rep.depends.iter().any(|d| d == "minecraft"));
        assert!(!out.join("carry").exists());

        let (order, entries) = read_hmod(&rep.archive);
        assert_eq!(order[0], "horizon-mod.toml");
        let mut sorted = order[1..].to_vec();
        sorted.sort();
        assert_eq!(&order[1..], &sorted[..]);
        let manifest = String::from_utf8(entries["horizon-mod.toml"].clone()).unwrap();
        assert!(manifest.contains("id = \"ruby\""));
        assert!(manifest.contains("api = \"0.2\""));
        assert!(manifest.contains("capabilities = [\"registries\"]"));
        assert!(manifest.contains("ported_from = { id = \"ruby\", version = \"1.2.3\", license = \"MIT\", url = \"https://modrinth.com/mod/ruby\" }"));
        assert_eq!(
            json_entry(&entries, "data/ruby/horizon/block/ruby_slab.json")["template"],
            "minecraft:stone_slab"
        );
        assert_eq!(
            json_entry(&entries, "assets/ruby/items/ruby.json"),
            json!({})
        );
        assert_eq!(
            json_entry(&entries, "assets/ruby/items/ruby_slab.json")["model"]["model"],
            "ruby:item/ruby_slab"
        );
        let recipe = json_entry(&entries, "data/ruby/recipe/ruby.json");
        assert_eq!(recipe["ingredients"][0], "ruby:ruby_slab");
        assert_eq!(recipe["result"]["id"], "ruby:ruby");
        assert!(recipe["result"].get("item").is_none());
        assert!(!entries.contains_key("data/ruby/horizon/item/ruby_slab.json"));
        assert!(entries.contains_key("data/ruby/horizon/item/ruby.json"));
        assert!(entries.contains_key("data/ruby/horizon/block/ruby_slab.json"));
        // The whole archive passes the launcher's own .hmod validation.
        let home = dir.join("home");
        let installed = crate::horizon_store::install_hmod(&home, &rep.archive, &rep.mod_id).unwrap();
        assert!(installed.is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn code_only_hud_does_not_run() {
        let dir = temp("hud");
        let mixins = br#"{"required":true,"package":"x.mixin","mixins":["MixinA","MixinB"],"client":["MixinC"]}"#;
        let path = jar(
            &dir,
            "armor_hud.jar",
            &[
                (
                    "fabric.mod.json",
                    br#"{"schemaVersion":1,"id":"uku-armor-hud","name":"uku's Armor HUD","version":"0.14.1","mixins":["uku-armor-hud.mixins.json"]}"#,
                ),
                ("uku-armor-hud.mixins.json", mixins),
                ("x/MixinA.class", b"\xca\xfe\xba\xbe"),
                ("x/MixinB.class", b"\xca\xfe\xba\xbe"),
                ("x/MixinC.class", b"\xca\xfe\xba\xbe"),
                ("assets/uku-armor-hud/lang/en_us.json", b"{}"),
                ("assets/uku-armor-hud/sounds.json", b"{}"),
                ("assets/uku-armor-hud/sounds/break.ogg", b"ogg"),
            ],
        );
        let out = dir.join("out");
        let rep = port_jar(&path, &out, "armor_hud.jar").unwrap();
        assert_eq!(rep.verdict, Verdict::No, "{rep:?}");
        assert_eq!(rep.mod_id, "uku_armor_hud");
        assert_eq!(rep.classes, 3);
        assert_eq!(rep.mixins, 3);
        assert!(rep.summary.contains("Java"));
        assert!(rep.ports.is_empty());
        assert!(rep.skipped.iter().any(|s| s.contains("3 mixins")));
        assert!(rep.skipped.iter().any(|s| s.contains("3 Java class files")));
        let (_, entries) = read_hmod(&rep.archive);
        assert!(entries.contains_key("assets/uku-armor-hud/lang/en_us.json"));
        assert!(!entries.keys().any(|k| k.starts_with("data/")));
        let manifest = String::from_utf8(entries["horizon-mod.toml"].clone()).unwrap();
        assert!(manifest.contains("namespaces = [\"uku-armor-hud\"]"));
        assert!(manifest.contains("version = \"0.14.1\""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn content_with_code_is_partly_and_forge_toml_parses() {
        let dir = temp("partly");
        let toml = br#"modLoader = "javafml"
license = "MIT"

[[mods]]
modId = "ruby"
version = "2.0.0"
displayName = "Ruby Forge"
description = '''A multiline description.'''

[[dependencies.ruby]]
modId = "neoforge"
type = "required"

[[dependencies.ruby]]
modId = "other_lib"
type = "required"
"#;
        let path = jar(
            &dir,
            "ruby-forge.jar",
            &[
                ("META-INF/neoforge.mods.toml", toml),
                ("assets/ruby/models/item/ruby_sword.json", b"{}"),
                ("data/ruby/loot_table/blocks/ruby_ore.json", b"{}"),
                ("net/example/Tile.class", b"\xca\xfe\xba\xbe"),
                ("assets/minecraft/textures/block/stone.png", b"png"),
            ],
        );
        let out = dir.join("out");
        let rep = port_jar(&path, &out, "ruby-forge.jar").unwrap();
        assert_eq!(rep.verdict, Verdict::Partly, "{rep:?}");
        assert_eq!(rep.loader, "neoforge");
        assert_eq!(rep.name, "Ruby Forge");
        assert_eq!(rep.version, "2.0.0");
        assert!(rep.depends.iter().any(|d| d == "other_lib"));
        assert!(!rep.depends.iter().any(|d| d == "neoforge"));
        assert!(rep.skipped.iter().any(|s| s.contains("1 file")));
        let (_, entries) = read_hmod(&rep.archive);
        assert_eq!(
            json_entry(&entries, "data/ruby/horizon/item/ruby_sword.json")["template"],
            "minecraft:diamond_sword"
        );
        assert_eq!(
            json_entry(&entries, "assets/ruby/items/ruby_sword.json")["model"]["model"],
            "ruby:item/ruby_sword"
        );
        assert!(entries.contains_key("data/ruby/loot_table/blocks/ruby_ore.json"));
        assert!(!entries.keys().any(|k| k.starts_with("assets/minecraft")));
        let manifest = String::from_utf8(entries["horizon-mod.toml"].clone()).unwrap();
        assert!(!manifest.contains("ported_from"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsafe_paths_and_bad_zips_are_handled() {
        let dir = temp("unsafe");
        let path = jar(
            &dir,
            "odd.jar",
            &[
                ("assets/odd/items/ok.json", b"{}"),
                ("assets/odd/../../evil.txt", b"evil"),
            ],
        );
        let out = dir.join("out");
        let rep = port_jar(&path, &out, "odd.jar").unwrap();
        assert_eq!(rep.mod_id, "odd");
        assert!(rep.skipped.iter().any(|s| s.contains("unsafe paths")));
        let (_, entries) = read_hmod(&rep.archive);
        assert!(entries.contains_key("assets/odd/items/ok.json"));
        assert!(!entries.keys().any(|k| k.contains("evil")));
        assert!(!dir.join("evil.txt").exists());
        let not_zip = dir.join("plain.jar");
        fs::write(&not_zip, b"not a zip").unwrap();
        assert!(port_jar(&not_zip, &out, "plain.jar").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn upgrades_claims_namespaces_and_drops_invalid_content() {
        let dir = temp("upgrades");
        let path = jar(
            &dir,
            "my-mod.jar",
            &[
                (
                    "fabric.mod.json",
                    br#"{"schemaVersion":1,"id":"my-mod","name":"My Mod","version":"1.2","license":"MIT"}"#,
                ),
                // Hyphenated mod id is a valid namespace: declarations live there.
                ("assets/my-mod/models/item/gear.json", br#"{"parent":"minecraft:item/generated","textures":{"layer0":"othermod:item/gear"}}"#),
                // Another namespace the mod's own JSON references is claimed.
                ("assets/othermod/lang/en_us.json", b"{}"),
                // Old plural folder is renamed, comments and BOM cleaned.
                (
                    "data/my-mod/recipes/gear_recipe.json",
                    "// comment\n{\"type\":\"minecraft:crafting_shapeless\",\"ingredients\":[{\"item\":\"my-mod:gear\"}],\"result\":{\"item\":\"my-mod:gear\"}}".as_bytes(),
                ),
                // A recipe naming an undeclared own item is dropped.
                (
                    "data/my-mod/recipe/bad.json",
                    br#"{"type":"minecraft:crafting_shapeless","ingredients":["my-mod:missing"],"result":{"id":"my-mod:gear"}}"#,
                ),
                // A loot table naming an undeclared own item is dropped.
                (
                    "data/my-mod/loot_table/blocks/bad.json",
                    br#"{"pools":[{"entries":[{"type":"minecraft:item","name":"my-mod:missing"}]}]}"#,
                ),
                // A carried loot table that references a missing own table is dropped.
                (
                    "data/my-mod/loot_table/other.json",
                    br#"{"pools":[{"entries":[{"type":"minecraft:loot_table","value":"my-mod:gone"}]}]}"#,
                ),
                // Advancements with Java-only triggers or components are left out.
                (
                    "data/my-mod/advancement/java_trigger.json",
                    br#"{"criteria":{"a":{"trigger":"my-mod:custom"}}}"#,
                ),
                // Invalid JSON and executables are left out.
                ("data/my-mod/recipe/broken.json", b"{ not json"),
                ("assets/my-mod/run.sh", b"#!/bin/sh\n"),
                // The own tag keeps no replace flag.
                (
                    "data/my-mod/tags/block/mineable/pickaxe.json",
                    br#"{"replace":true,"values":["my-mod:gear"]}"#,
                ),
            ],
        );
        let out = dir.join("out");
        let rep = port_jar(&path, &out, "my-mod.jar").unwrap();
        assert_eq!(rep.mod_id, "my_mod");
        assert_eq!(rep.version, "1.2");
        assert_eq!(rep.verdict, Verdict::Partly, "{rep:?}");
        assert!(rep.skipped.iter().any(|s| s.contains("1 JSON file")));
        assert!(rep.skipped.iter().any(|s| s.contains("executables")));
        assert!(rep.skipped.iter().any(|s| s.contains("1 advancement")));
        assert!(rep.skipped.iter().any(|s| s.contains("1 recipe")));
        assert!(rep.skipped.iter().any(|s| s.contains("2 loot tables")));
        let (_, entries) = read_hmod(&rep.archive);
        let manifest = String::from_utf8(entries["horizon-mod.toml"].clone()).unwrap();
        assert!(manifest.contains("id = \"my_mod\""));
        assert!(manifest.contains("version = \"1.2\""));
        assert!(manifest.contains("namespaces = [\"my-mod\", \"othermod\"]"), "{manifest}");
        assert!(entries.contains_key("data/my-mod/recipe/gear_recipe.json"));
        assert!(!entries.contains_key("data/my-mod/recipe/bad.json"));
        assert!(!entries.contains_key("data/my-mod/recipes/gear_recipe.json"));
        assert!(!entries.contains_key("data/my-mod/loot_table/other.json"));
        assert!(!entries.contains_key("data/my-mod/advancement/java_trigger.json"));
        assert!(!entries.contains_key("assets/my-mod/run.sh"));
        assert!(!entries.contains_key("data/my-mod/recipe/broken.json"));
        assert_eq!(
            json_entry(&entries, "data/my-mod/tags/block/mineable/pickaxe.json"),
            json!({"values": ["my-mod:gear"]})
        );
        assert!(entries.contains_key("data/my-mod/horizon/item/gear.json"));
        assert!(entries.contains_key("assets/my-mod/items/gear.json"));
        assert!(entries.contains_key("assets/othermod/lang/en_us.json"));
        let home = dir.join("home");
        crate::horizon_store::install_hmod(&home, &rep.archive, &rep.mod_id).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_versions_and_folder_ids_follow_horizon_rules() {
        assert_eq!(manifest_version("1.2.3"), "1.2.3");
        assert_eq!(manifest_version("1.2"), "1.2");
        assert_eq!(manifest_version("7"), "7");
        assert_eq!(manifest_version("2.0.0-beta+meta"), "2.0.0-beta+meta");
        assert_eq!(manifest_version("v1.2.3"), "0.0.0+v1-2-3");
        assert_eq!(manifest_version("1.2.3.4"), "1.2.3+1-2-3-4");
        assert_eq!(manifest_version("${file.jarVersion}"), "0.0.0+--file-jarVersion-");
        assert_eq!(folder_id("ruby"), "ruby");
        assert_eq!(folder_id("My-Mod!"), "my_mod_");
        assert_eq!(folder_id("minecraft"), "minecraft_mod");
        assert_eq!(folder_id("c"), "c_mod");
        assert_eq!(folder_id("horizon"), "horizon_mod");
        assert_eq!(folder_id("con"), "con_mod");
        assert!(semver_ok("1.2.3"));
        assert!(semver_ok("1.2"));
        assert!(!semver_ok("01.2.3"));
        assert!(!semver_ok("1.2.3-"));
        assert!(!semver_ok("1.2.3+bad_build"));
        assert!(valid_namespace("my-mod"));
        assert!(!valid_namespace("minecraft"));
        assert!(!valid_namespace("has space"));
        assert!(!valid_namespace(".dot"));
        assert!(content_path_ok("assets/ruby/models/item/a.json"));
        assert!(!content_path_ok("assets/ruby/models/item/A.json"));
        assert!(!content_path_ok("assets/ruby/con.json"));
        assert!(!content_path_ok("assets/ruby/bad~name.json"));
        assert!(executable_name("assets/ruby/run.exe"));
        assert!(executable_header(b"#!/bin/sh\n"));
        assert!(!executable_header(b"#![allow]\n"));
        assert!(executable_header(b"MZ\x90\x00"));
    }
}
