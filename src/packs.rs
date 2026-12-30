//! Living Desktop Pack (`.atlpack` / folder manifest) loader, validator, exporter, and applier.
//!
//! Packs bundle a curated optical glass preset (safe allowlisted `config.json` keys) with an
//! optional relative wallpaper file so users can install complete themes with one command:
//! `atlantis pack list` / `atlantis pack apply <id-or-path>` / `atlantis pack export <id> <name>`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Component, Path, PathBuf};

/// Only these config keys may be patched by an imported pack (covers optical design,
/// layout geometry, and per-widget configuration without allowing arbitrary keys).
const ALLOWED_SETTINGS_KEYS: &[&str] = &[
    "style_mode",
    "theme_mode",
    "color_theme",
    "pure_bw",
    "accent_color",
    "blur_radius",
    "panel_layout",
    "sub_glass",
    "radius_preset",
    "radius_px",
    "hover_effects",
    "app_backdrop_solid",
    "center_hero",
    "dock",
    "dock_icon_style",
    "dock_mode",
    "edge_position",
    "font_scale",
    "island",
    "clock",
    "todo",
    "tray",
    "launcher",
    "control_center",
    "power_save",
    "snowfall",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LivingPack {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub tagline: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub price_tier: String,
    #[serde(default = "default_min_version")]
    pub min_atlantis_version: String,
    #[serde(default = "default_platforms")]
    pub platforms: Vec<String>,
    #[serde(default)]
    pub supported_compositors: Vec<String>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wallpaper: Option<String>,
    #[serde(default)]
    pub settings: Map<String, Value>,
}

fn default_schema_version() -> u32 {
    1
}

fn default_min_version() -> String {
    "0.1.0".into()
}

fn default_platforms() -> Vec<String> {
    vec!["linux".into(), "windows".into()]
}

/// Deep-merges allowlisted pack settings into `target` so nested sections like
/// `center_hero`, `island`, `dock`, and `clock` override only specified layout fields
/// without wiping unrelated user keys (e.g. pinned apps or custom shortcuts).
pub fn merge_settings_into(target: &mut Map<String, Value>, patch: &Map<String, Value>) {
    for (k, v) in patch {
        if !ALLOWED_SETTINGS_KEYS.contains(&k.as_str()) {
            continue;
        }
        match (target.get_mut(k), v) {
            (Some(Value::Object(dst)), Value::Object(src)) => {
                for (sk, sv) in src {
                    dst.insert(sk.clone(), sv.clone());
                }
            }
            _ => {
                target.insert(k.clone(), v.clone());
            }
        }
    }
}

/// Validates a pack ID (`[a-z0-9_-]+`, max 48 chars).
pub fn is_valid_pack_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// Ensures an optional relative asset path (like `wallpaper.jpg`) cannot traverse outside the pack dir.
pub fn validate_relative_asset(rel: &str) -> Result<PathBuf, String> {
    let p = Path::new(rel);
    if p.is_absolute() || rel.is_empty() {
        return Err(format!("invalid asset path: {rel}"));
    }
    for comp in p.components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(format!("asset path escapes pack directory: {rel}"));
        }
    }
    Ok(p.to_path_buf())
}

/// Filters pack settings strictly to `ALLOWED_SETTINGS_KEYS`.
pub fn filter_allowed_settings(raw: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in raw {
        if ALLOWED_SETTINGS_KEYS.contains(&k.as_str()) {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

pub fn user_packs_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    let xdg = std::env::var("XDG_DATA_HOME").unwrap_or_else(|_| format!("{home}/.local/share"));
    PathBuf::from(xdg).join("atlantis").join("packs")
}

pub fn search_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![user_packs_dir()];
    let home = std::env::var("HOME").unwrap_or_default();
    dirs.push(PathBuf::from(&home).join("Projects/atlantis/packs"));
    dirs.push(PathBuf::from("/usr/share/atlantis/packs"));
    dirs
}

pub fn parse_manifest(raw: &str) -> Result<LivingPack, String> {
    let mut pack: LivingPack =
        serde_json::from_str(raw).map_err(|e| format!("invalid pack.json: {e}"))?;
    if !is_valid_pack_id(&pack.id) {
        return Err(format!("invalid pack id: {}", pack.id));
    }
    if let Some(wp) = &pack.wallpaper {
        validate_relative_asset(wp)?;
    }
    pack.settings = filter_allowed_settings(&pack.settings);
    Ok(pack)
}

pub fn load_pack_from_dir(dir: &Path) -> Result<(LivingPack, Option<PathBuf>), String> {
    let manifest = dir.join("pack.json");
    let raw = std::fs::read_to_string(&manifest)
        .map_err(|e| format!("failed to read {}: {e}", manifest.display()))?;
    let pack = parse_manifest(&raw)?;
    let wp_path = match &pack.wallpaper {
        Some(rel) => {
            let safe = validate_relative_asset(rel)?;
            let candidate = dir.join(safe);
            candidate.exists().then_some(candidate)
        }
        None => None,
    };
    Ok((pack, wp_path))
}

pub fn resolve_pack(id_or_path: &str) -> Result<(LivingPack, Option<PathBuf>), String> {
    let as_path = Path::new(id_or_path);
    if as_path.is_dir() {
        return load_pack_from_dir(as_path);
    }
    if as_path.is_file() {
        let dir = as_path
            .parent()
            .ok_or_else(|| "pack manifest has no parent directory".to_string())?;
        let raw = std::fs::read_to_string(as_path)
            .map_err(|e| format!("failed to read {}: {e}", as_path.display()))?;
        let pack = parse_manifest(&raw)?;
        let wp = pack
            .wallpaper
            .as_deref()
            .and_then(|rel| validate_relative_asset(rel).ok())
            .map(|r| dir.join(r))
            .filter(|p| p.exists());
        return Ok((pack, wp));
    }
    if !is_valid_pack_id(id_or_path) {
        return Err(format!("pack not found or invalid id: {id_or_path}"));
    }
    for dir in search_dirs() {
        let candidate = dir.join(id_or_path);
        if candidate.join("pack.json").exists() {
            return load_pack_from_dir(&candidate);
        }
    }
    Err(format!("pack not found: {id_or_path}"))
}

pub fn list_available_packs() -> Vec<(LivingPack, PathBuf)> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for root in search_dirs() {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() || !dir.join("pack.json").exists() {
                continue;
            }
            if let Ok((pack, _)) = load_pack_from_dir(&dir) {
                if seen.insert(pack.id.clone()) {
                    out.push((pack, dir));
                }
            }
        }
    }
    out.sort_by(|a, b| a.0.name.cmp(&b.0.name));
    out
}

pub fn export_current_pack(id: &str, name: &str, tagline: &str) -> Result<PathBuf, String> {
    if !is_valid_pack_id(id) {
        return Err(format!(
            "invalid pack id '{id}' (use lowercase letters, digits, '-' or '_')"
        ));
    }
    let current = crate::config_store::read_current()?;
    let settings = filter_allowed_settings(&current);
    let pack = LivingPack {
        schema_version: 1,
        id: id.to_string(),
        name: name.to_string(),
        tagline: tagline.to_string(),
        author: std::env::var("USER").unwrap_or_else(|_| "Atlantis Creator".into()),
        price_tier: "custom".into(),
        min_atlantis_version: default_min_version(),
        platforms: default_platforms(),
        supported_compositors: vec![
            "hyprland".into(),
            "sway".into(),
            "niri".into(),
            "wlroots".into(),
        ],
        features: Vec::new(),
        wallpaper: None,
        settings,
    };
    let dir = user_packs_dir().join(id);
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
    let manifest_path = dir.join("pack.json");
    let json = serde_json::to_string_pretty(&pack)
        .map_err(|e| format!("failed to serialize pack.json: {e}"))?;
    std::fs::write(&manifest_path, json)
        .map_err(|e| format!("failed to write {}: {e}", manifest_path.display()))?;
    Ok(manifest_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_pack_ids_and_rejects_traversal() {
        assert!(is_valid_pack_id("obsidian-ember"));
        assert!(is_valid_pack_id("fuji_dawn_01"));
        assert!(!is_valid_pack_id("../escape"));
        assert!(!is_valid_pack_id("Bad Caps"));
        assert!(validate_relative_asset("wallpaper.jpg").is_ok());
        assert!(validate_relative_asset("../secret.png").is_err());
        assert!(validate_relative_asset("/etc/passwd").is_err());
    }

    #[test]
    fn parse_manifest_filters_to_allowlisted_keys() {
        let raw = r#"{
            "id": "obsidian-ember",
            "name": "Obsidian Ember",
            "wallpaper": "wallpaper.jpg",
            "settings": {
                "style_mode": 2.0,
                "color_theme": "wallpaper",
                "exec_cmd": "rm -rf /"
            }
        }"#;
        let pack = parse_manifest(raw).expect("valid pack");
        assert_eq!(pack.id, "obsidian-ember");
        assert!(pack.settings.contains_key("style_mode"));
        assert!(pack.settings.contains_key("color_theme"));
        assert!(!pack.settings.contains_key("exec_cmd"));
    }

    #[test]
    fn bundled_repo_packs_parse_cleanly() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("packs");
        let mut count = 0usize;
        for entry in std::fs::read_dir(&root).expect("packs dir") {
            let dir = entry.expect("entry").path();
            if dir.join("pack.json").exists() {
                let (pack, _) = load_pack_from_dir(&dir).expect("valid bundled pack");
                assert!(is_valid_pack_id(&pack.id));
                count += 1;
            }
        }
        assert!(count >= 4, "expected >=4 bundled packs, found {count}");
    }

    #[test]
    fn deep_merge_preserves_unrelated_nested_user_fields() {
        let mut target: Map<String, Value> = serde_json::from_value(serde_json::json!({
            "dock": { "apps": ["kitty", "brave"], "mode": "floating" },
            "custom_user_key": 42
        }))
        .unwrap();
        let patch: Map<String, Value> = serde_json::from_value(serde_json::json!({
            "dock": { "mode": "edge" },
            "panel_layout": "fragmented",
            "exec_cmd": "blocked"
        }))
        .unwrap();
        merge_settings_into(&mut target, &patch);
        assert_eq!(
            target["dock"]["apps"],
            serde_json::json!(["kitty", "brave"])
        );
        assert_eq!(target["dock"]["mode"], serde_json::json!("edge"));
        assert_eq!(target["panel_layout"], serde_json::json!("fragmented"));
        assert_eq!(target["custom_user_key"], serde_json::json!(42));
        assert!(!target.contains_key("exec_cmd"));
    }

    #[test]
    fn bundled_packs_have_distinct_architecture_keys() {
        use crate::appearance::{BarStyle, CcLayout, ClockLayout, RadiusPreset};
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("packs");
        let mut signatures = std::collections::HashSet::new();
        for entry in std::fs::read_dir(&root).expect("packs dir") {
            let dir = entry.expect("entry").path();
            if !dir.join("pack.json").exists() {
                continue;
            }
            let (pack, _) = load_pack_from_dir(&dir).expect("valid pack");
            let rp = RadiusPreset::from_str(
                pack.settings
                    .get("radius_preset")
                    .and_then(|v| v.as_str())
                    .expect("radius_preset"),
            );
            let bs = BarStyle::from_str(
                pack.settings
                    .get("island")
                    .and_then(|i| i.get("bar_style"))
                    .and_then(|v| v.as_str())
                    .expect("island.bar_style"),
            );
            let cl = ClockLayout::from_str(
                pack.settings
                    .get("center_hero")
                    .and_then(|c| c.get("layout"))
                    .and_then(|v| v.as_str())
                    .expect("center_hero.layout"),
            );
            let cc = CcLayout::from_str(
                pack.settings
                    .get("control_center")
                    .and_then(|c| c.get("layout"))
                    .and_then(|v| v.as_str())
                    .expect("control_center.layout"),
            );
            assert_eq!(RadiusPreset::from_str(rp.as_str()), rp);
            assert_eq!(BarStyle::from_str(bs.as_str()), bs);
            assert_eq!(ClockLayout::from_str(cl.as_str()), cl);
            assert_eq!(CcLayout::from_str(cc.as_str()), cc);
            let show_clock = pack
                .settings
                .get("island")
                .and_then(|i| i.get("show_clock"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let sig = format!(
                "{}|{}|{}|{}|{}|{}",
                rp.as_str(),
                bs.as_str(),
                cl.as_str(),
                cc.as_str(),
                pack.settings
                    .get("panel_layout")
                    .and_then(|v| v.as_str())
                    .unwrap_or(""),
                show_clock
            );
            assert!(
                signatures.insert(sig.clone()),
                "duplicate pack architecture signature: {sig}"
            );
        }
        assert_eq!(signatures.len(), 6);
    }

    #[test]
    fn dynamic_sections_and_numeric_radius_resolve_cleanly() {
        use crate::appearance::{
            resolve_outer_radius, resolve_scaled_radius, CcSection, HubBox, RadiusPreset,
        };
        let rows = serde_json::json!(["sliders", "unknown", "wifi", "sliders", "footer"]);
        let parsed = CcSection::parse_list(rows.as_array().unwrap()).expect("valid rows");
        assert_eq!(
            parsed,
            vec![
                CcSection::Sliders,
                CcSection::Connectivity,
                CcSection::Footer
            ]
        );
        assert!(CcSection::parse_list(&[serde_json::json!("bogus")]).is_none());

        let boxes = serde_json::json!(["greeting", "calendar", "invalid", "apps"]);
        let parsed_b = HubBox::parse_list(boxes.as_array().unwrap()).expect("valid boxes");
        assert_eq!(
            parsed_b,
            vec![HubBox::Greeting, HubBox::Calendar, HubBox::QuickApps]
        );

        assert_eq!(resolve_outer_radius(RadiusPreset::Soft, None), 20.0);
        assert_eq!(resolve_outer_radius(RadiusPreset::Soft, Some(14.0)), 14.0);
        assert_eq!(resolve_outer_radius(RadiusPreset::Pill, Some(99.0)), 36.0);
        assert_eq!(
            resolve_scaled_radius(RadiusPreset::Pill, Some(0.0), 18.0),
            0.0
        );
        assert!(resolve_scaled_radius(RadiusPreset::Pill, Some(14.0), 20.0) < 12.0);
    }
}
