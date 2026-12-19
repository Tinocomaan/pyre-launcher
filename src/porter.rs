//! Lightweight Java-mod → Horizon content-mod porter.
//!
//! Reads a Java mod jar, carries its `assets/` and `data/` into a Horizon folder
//! content mod (`horizon-mod.toml` + files), declares items and blocks Horizon's
//! registry can provide from the jar's own models, and reports honestly what
//! still needs Java code (classes, mixins) and doesn't run on Horizon.

use crate::horizon_store::AltMatch;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::Path;
use zip::ZipArchive;

const MAX_META: u64 = 1024 * 1024;
const MAX_FILE: u64 = 32 * 1024 * 1024;
const MAX_TOTAL: u64 = 256 * 1024 * 1024;
const MAX_ENTRIES: usize = 20_000;
const MAX_DESC: usize = 280;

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
    /// Folder mod id and `horizon-mods.txt` settings key.
    pub mod_id: String,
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

/// Folder mod id for a jar's mod id: `[a-z0-9_]{1,64}`.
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
        "ported_mod".to_string()
    } else {
        out
    }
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

fn is_safe_rel_path(p: &str) -> bool {
    if p.is_empty()
        || p.len() > 1024
        || p.starts_with('/')
        || p.contains('\\')
        || p.contains(':')
        || p.contains('\0')
    {
        return false;
    }
    p.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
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
// Templates for generated declarations
// ---------------------------------------------------------------------------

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

fn block_template(name: &str) -> &'static str {
    let n = name.to_ascii_lowercase();
    let has = |s: &str| n.ends_with(s);
    if has("_hanging_sign") {
        "minecraft:oak_hanging_sign"
    } else if has("_wall_sign") {
        "minecraft:oak_sign"
    } else if has("_sign") {
        "minecraft:oak_sign"
    } else if has("_fence_gate") {
        "minecraft:oak_fence_gate"
    } else if has("_fence") {
        "minecraft:oak_fence"
    } else if has("_trapdoor") {
        "minecraft:oak_trapdoor"
    } else if has("_door") {
        "minecraft:oak_door"
    } else if has("_pressure_plate") {
        "minecraft:stone_pressure_plate"
    } else if has("_button") {
        "minecraft:stone_button"
    } else if has("_slab") {
        "minecraft:stone_slab"
    } else if has("_stairs") {
        "minecraft:stone_stairs"
    } else if has("_wall") {
        "minecraft:cobblestone_wall"
    } else if has("_leaves") {
        "minecraft:oak_leaves"
    } else if has("_planks") {
        "minecraft:oak_planks"
    } else if has("_log") || has("_wood") || has("_stem") {
        "minecraft:oak_log"
    } else if has("_glass") {
        "minecraft:glass"
    } else if has("_ore") {
        "minecraft:iron_ore"
    } else if has("_lamp") {
        "minecraft:redstone_lamp"
    } else if has("_chest") {
        "minecraft:chest"
    } else if has("_barrel") {
        "minecraft:barrel"
    } else {
        "minecraft:stone"
    }
}

fn valid_stem(file: &str) -> Option<String> {
    let stem = file.strip_suffix(".json")?;
    if stem.is_empty() || stem.len() > 96 || stem.starts_with('.') {
        return None;
    }
    if stem
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' || c == '.')
    {
        Some(stem.to_string())
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Port
// ---------------------------------------------------------------------------

/// Reads `jar_path`, carries its content into `out_dir/carry/`, and returns what
/// Horizon can run from it and what still needs Java.
pub fn port_jar(jar_path: &Path, out_dir: &Path, jar_label: &str) -> Result<PortReport, String> {
    let file = fs::File::open(jar_path).map_err(|e| format!("open {}: {e}", jar_path.display()))?;
    let mut zip = ZipArchive::new(file)
        .map_err(|e| format!("{} is not a readable jar: {e}", jar_path.display()))?;
    if zip.len() > MAX_ENTRIES {
        return Err(format!(
            "{} has {} entries — more than the {MAX_ENTRIES} a mod jar may have.",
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
    if meta.version.contains("${") {
        meta.version = String::new();
    }
    let folder = folder_id(&meta.id);

    // Census of files.
    let mut class_count = 0usize;
    let mut carry_files: BTreeMap<String, usize> = BTreeMap::new();
    let mut skipped_mc = 0usize;
    let mut namespaces: BTreeSet<String> = BTreeSet::new();
    let mut blocks: BTreeSet<(String, String)> = BTreeSet::new();
    let mut items: BTreeSet<(String, String)> = BTreeSet::new();
    let mut recipes = 0usize;
    let mut loot = 0usize;
    let mut worldgen = 0usize;
    let mut textures = 0usize;

    for e in &entries {
        if e.is_dir {
            continue;
        }
        let name = e.name.as_str();
        if name.ends_with(".class") {
            class_count += 1;
            continue;
        }
        if !is_safe_rel_path(name) {
            continue;
        }
        let parts: Vec<&str> = name.split('/').collect();
        if parts.len() < 3 || (parts[0] != "assets" && parts[0] != "data") {
            continue;
        }
        let ns = parts[1];
        if ns == "minecraft" {
            skipped_mc += 1;
            continue;
        }
        namespaces.insert(ns.to_string());
        carry_files.insert(name.to_string(), e.index);
        let rest = &parts[2..];
        match parts[0] {
            "assets" => {
                if rest.len() == 2 && rest[0] == "blockstates" {
                    if let Some(stem) = valid_stem(rest[1]) {
                        blocks.insert((ns.to_string(), stem));
                    }
                } else if rest.len() == 2 && rest[0] == "items" {
                    if let Some(stem) = valid_stem(rest[1]) {
                        items.insert((ns.to_string(), stem));
                    }
                } else if rest.len() == 3 && rest[0] == "models" && rest[1] == "item" {
                    if let Some(stem) = valid_stem(rest[2]) {
                        items.insert((ns.to_string(), stem));
                    }
                } else if rest.first() == Some(&"textures")
                    && rest.last().map_or(false, |f| f.ends_with(".png"))
                {
                    textures += 1;
                }
            }
            "data" => {
                if rest.last().map_or(false, |f| f.ends_with(".json")) {
                    match rest[0] {
                        "recipe" | "recipes" => recipes += 1,
                        "loot_table" | "loot_tables" => loot += 1,
                        "worldgen" | "structure" | "structures" => worldgen += 1,
                        _ => {}
                    }
                }
            }
            _ => {}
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

    // ---- carry: extract assets/ and data/ into the folder mod
    let carry = out_dir.join("carry");
    if carry.exists() {
        fs::remove_dir_all(&carry).map_err(|e| format!("clear {}: {e}", carry.display()))?;
    }
    fs::create_dir_all(&carry).map_err(|e| format!("mkdir {}: {e}", carry.display()))?;

    let mut carried_bytes = 0u64;
    let mut oversize = 0usize;
    let mut unreadable = 0usize;
    for (rel, idx) in &carry_files {
        let bytes = match read_entry(&mut zip, *idx, MAX_FILE) {
            Ok(b) => b,
            Err(_) => {
                oversize += 1;
                continue;
            }
        };
        if carried_bytes + bytes.len() as u64 > MAX_TOTAL {
            oversize += 1;
            continue;
        }
        let out_path = carry.join(rel);
        if let Some(parent) = out_path.parent() {
            if fs::create_dir_all(parent).is_err() {
                unreadable += 1;
                continue;
            }
        }
        if fs::write(&out_path, &bytes).is_err() {
            unreadable += 1;
            continue;
        }
        carried_bytes += bytes.len() as u64;
    }

    // ---- declarations for the mod's own namespace: items and blocks
    let blocks_owned: Vec<String> = blocks
        .iter()
        .filter(|(ns, _)| *ns == folder)
        .map(|(_, n)| n.clone())
        .collect();
    let items_owned: Vec<String> = items
        .iter()
        .filter(|(ns, n)| *ns == folder && !blocks.contains(&(ns.clone(), n.clone())))
        .map(|(_, n)| n.clone())
        .collect();
    let mut declared_blocks = 0usize;
    let mut declared_items = 0usize;
    for name in &blocks_owned {
        let rel = format!("data/{folder}/horizon/block/{name}.json");
        if carry.join(&rel).exists() {
            continue;
        }
        let body = format!(
            "{{\n  \"template\": \"{}\",\n  \"item\": true\n}}\n",
            block_template(name)
        );
        let out_path = carry.join(&rel);
        if let Some(parent) = out_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::write(&out_path, body).is_ok() {
            declared_blocks += 1;
        }
    }
    for name in &items_owned {
        let rel = format!("data/{folder}/horizon/item/{name}.json");
        if carry.join(&rel).exists() {
            continue;
        }
        let body = format!("{{\n  \"template\": \"{}\"\n}}\n", item_template(name));
        let out_path = carry.join(&rel);
        if let Some(parent) = out_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::write(&out_path, body).is_ok() {
            declared_items += 1;
        }
    }

    // ---- manifest
    let name = if meta.name.trim().is_empty() {
        folder.clone()
    } else {
        meta.name.trim().to_string()
    };
    let version = if meta.version.trim().is_empty() {
        "0.0.0".to_string()
    } else {
        meta.version.trim().to_string()
    };
    let label_clean: String = jar_label
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut manifest = String::new();
    manifest.push_str(&format!(
        "# Carried over from {label_clean} by Pyre's mod porter, for local use only.\n"
    ));
    manifest.push_str(&format!(
        "# Licence: {}\n",
        if meta.license.trim().is_empty() {
            "not stated"
        } else {
            meta.license.trim()
        }
    ));
    manifest.push_str(&format!("id = {}\n", toml_q(&folder)));
    manifest.push_str(&format!("name = {}\n", toml_q(&name)));
    manifest.push_str(&format!("version = {}\n", toml_q(&version)));
    if !meta.description.trim().is_empty() {
        manifest.push_str(&format!(
            "description = {}\n",
            toml_q(&clean_text(&meta.description))
        ));
    }
    if !meta.authors.is_empty() {
        let list: Vec<String> = meta
            .authors
            .iter()
            .take(8)
            .map(|a| toml_q(&clean_text(a)))
            .collect();
        manifest.push_str(&format!("authors = [{}]\n", list.join(", ")));
    }
    if !meta.license.trim().is_empty() {
        manifest.push_str(&format!("license = {}\n", toml_q(&meta.license)));
    }
    manifest.push_str("api = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n");
    let extra_ns: Vec<String> = namespaces
        .iter()
        .filter(|n| **n != folder)
        .cloned()
        .collect();
    if !extra_ns.is_empty() {
        let list: Vec<String> = extra_ns.iter().map(|n| toml_q(n)).collect();
        manifest.push_str(&format!("namespaces = [{}]\n", list.join(", ")));
    }
    fs::write(carry.join("horizon-mod.toml"), manifest.as_bytes())
        .map_err(|e| format!("write horizon-mod.toml: {e}"))?;

    // ---- verdict
    let mut ports: Vec<String> = Vec::new();
    for (n, one, many) in [
        (declared_blocks, "block", "blocks"),
        (declared_items, "item", "items"),
        (recipes, "recipe", "recipes"),
        (loot, "loot table", "loot tables"),
        (worldgen, "worldgen file", "worldgen files"),
        (textures, "texture", "textures"),
    ] {
        if n > 0 {
            ports.push(plural(n, one, many));
        }
    }
    let content = declared_blocks + declared_items + recipes + loot + worldgen;

    let mut skipped: Vec<String> = Vec::new();
    if mixin_count > 0 {
        let names = if mixin_names.is_empty() {
            String::new()
        } else {
            format!(" ({})", mixin_names.join(", "))
        };
        skipped.push(format!(
            "{}{names} — inject into game code; not carried",
            plural(mixin_count, "mixin", "mixins")
        ));
    }
    if class_count > 0 {
        skipped.push(format!(
            "{} — game logic, events and rendering don't run on Horizon",
            plural(class_count, "Java class file", "Java class files")
        ));
    }
    if skipped_mc > 0 {
        skipped.push(format!(
            "{} — files in the minecraft namespace (vanilla overrides) are left out",
            plural(skipped_mc, "file", "files")
        ));
    }
    if oversize > 0 {
        skipped.push(plural(
            oversize,
            "file too large to carry",
            "files too large to carry",
        ));
    }
    if unreadable > 0 {
        skipped.push(plural(
            unreadable,
            "file that could not be written",
            "files that could not be written",
        ));
    }

    let code_feature = class_count > 0 || mixin_count > 0;
    let left_out = skipped_mc > 0 || oversize > 0 || unreadable > 0;
    let (verdict, summary) = if content == 0 {
        let what = if code_feature {
            "everything it does is Java code, which Horizon doesn't run"
        } else {
            "it has no blocks, items, recipes or worldgen"
        };
        (Verdict::No, format!("Nothing to port: {what}."))
    } else if !code_feature && !left_out {
        let top = ports.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
        (Verdict::Works, format!("Content only: {top} port."))
    } else {
        let top = ports.iter().take(2).cloned().collect::<Vec<_>>().join(", ");
        let mut bits: Vec<String> = Vec::new();
        if class_count > 0 {
            bits.push(plural(class_count, "Java class", "Java classes"));
        }
        if mixin_count > 0 {
            bits.push(plural(mixin_count, "mixin", "mixins"));
        }
        if bits.is_empty() {
            (
                Verdict::Partly,
                format!("Content carried ({top}); some files were left out."),
            )
        } else {
            (
                Verdict::Partly,
                format!(
                    "Content carried ({top}); Java code doesn't run ({}).",
                    bits.join(", ")
                ),
            )
        }
    };

    Ok(PortReport {
        mod_id: folder,
        name,
        version,
        loader: loader.to_string(),
        license: meta.license,
        verdict,
        summary,
        ports,
        skipped,
        depends: meta.depends,
        namespaces: namespaces.into_iter().collect(),
        classes: class_count,
        mixins: mixin_count,
        installed: false,
        install_rel: String::new(),
        registry_alt: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn jar(dir: &Path, name: &str, files: &[(&str, &[u8])]) -> std::path::PathBuf {
        let path = dir.join(name);
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        for (n, bytes) in files {
            zip.start_file(*n, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("pyre-porter-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    const FABRIC: &[u8] = br#"{"schemaVersion":1,"id":"ruby","name":"Ruby Mod","version":"1.2.3","description":"Adds ruby things","license":"MIT","authors":[{"name":"Ann"}],"depends":{"fabricloader":">=0.16","minecraft":"~26.3","fabric-api":"*"}}"#;

    #[test]
    fn content_only_jar_works_and_declares_items_blocks() {
        let dir = temp("works");
        let path = jar(
            &dir,
            "ruby.jar",
            &[
                ("fabric.mod.json", FABRIC),
                ("assets/ruby/items/ruby.json", b"{}"),
                ("assets/ruby/models/item/ruby.json", b"{}"),
                ("assets/ruby/blockstates/ruby_block.json", b"{}"),
                ("assets/ruby/models/item/ruby_block.json", b"{}"),
                ("assets/ruby/textures/item/ruby.png", b"png"),
                ("data/ruby/recipe/ruby.json", b"{}"),
            ],
        );
        let out = dir.join("out");
        let rep = port_jar(&path, &out, "ruby.jar").unwrap();
        assert_eq!(rep.verdict, Verdict::Works, "{rep:?}");
        assert_eq!(rep.mod_id, "ruby");
        assert_eq!(rep.loader, "fabric");
        assert_eq!(rep.name, "Ruby Mod");
        assert_eq!(rep.version, "1.2.3");
        assert!(rep.ports.iter().any(|p| p == "1 block"));
        assert!(rep.ports.iter().any(|p| p == "1 item"));
        assert!(rep.ports.iter().any(|p| p == "1 recipe"));
        assert!(rep.depends.iter().any(|d| d == "fabric-api"));
        assert!(!rep.depends.iter().any(|d| d == "minecraft"));
        let carry = out.join("carry");
        assert!(carry.join("horizon-mod.toml").is_file());
        assert!(carry.join("data/ruby/recipe/ruby.json").is_file());
        assert!(carry.join("data/ruby/horizon/item/ruby.json").is_file());
        assert!(carry.join("data/ruby/horizon/block/ruby_block.json").is_file());
        let manifest = fs::read_to_string(carry.join("horizon-mod.toml")).unwrap();
        assert!(manifest.contains("id = \"ruby\""));
        assert!(manifest.contains("api = \"0.2\""));
        let block_decl = fs::read_to_string(carry.join("data/ruby/horizon/block/ruby_block.json")).unwrap();
        assert!(block_decl.contains("minecraft:stone"));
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
        assert!(rep.summary.starts_with("Nothing to port"));
        assert!(rep.summary.contains("Java code"));
        assert!(rep.ports.is_empty());
        assert!(rep.skipped.iter().any(|s| s.contains("3 mixins")));
        assert!(rep.skipped.iter().any(|s| s.contains("3 Java class files")));
        let carry = out.join("carry");
        assert!(carry.join("horizon-mod.toml").is_file());
        assert!(carry.join("assets/uku-armor-hud/lang/en_us.json").is_file());
        assert!(!carry.join("data").exists());
        let manifest = fs::read_to_string(carry.join("horizon-mod.toml")).unwrap();
        assert!(manifest.contains("namespaces = [\"uku-armor-hud\"]"));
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
        let decl = fs::read_to_string(out.join("carry/data/ruby/horizon/item/ruby_sword.json")).unwrap();
        assert!(decl.contains("diamond_sword"));
        assert!(!out.join("carry/assets/minecraft").exists());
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
        assert!(!out.join("carry/evil.txt").exists());
        assert!(!dir.join("evil.txt").exists());
        let not_zip = dir.join("plain.jar");
        fs::write(&not_zip, b"not a zip").unwrap();
        assert!(port_jar(&not_zip, &out, "plain.jar").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

}
