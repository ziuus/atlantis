//! Custom Widget Plugin API (`~/.config/atlantis/widgets/*.json`).
//!
//! Lets users and pack authors drop declarative JSON widget manifests that run
//! on a non-blocking background worker when the Hub is open and render as sleek
//! interactive telemetry/action pills inside Hub Overview (`src/clock.rs`).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const MAX_PLUGIN_SLOTS: usize = 3;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WidgetPlugin {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub static_value: Option<String>,
    #[serde(default)]
    pub on_click: Option<String>,
    #[serde(default = "default_interval")]
    pub interval_secs: u64,
    #[serde(default = "default_max_chars")]
    pub max_chars: usize,
}

fn default_interval() -> u64 {
    10
}

fn default_max_chars() -> usize {
    16
}

pub fn is_valid_widget_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

pub fn widget_dirs() -> Vec<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_default();
    let xdg_conf = std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| format!("{home}/.config"));
    let xdg_data =
        std::env::var("XDG_DATA_HOME").unwrap_or_else(|_| format!("{home}/.local/share"));
    vec![
        PathBuf::from(xdg_conf).join("atlantis").join("widgets"),
        PathBuf::from(xdg_data).join("atlantis").join("widgets"),
    ]
}

pub fn parse_manifest(raw: &str) -> Result<WidgetPlugin, String> {
    let mut p: WidgetPlugin =
        serde_json::from_str(raw).map_err(|e| format!("invalid widget manifest: {e}"))?;
    if !is_valid_widget_id(&p.id) {
        return Err(format!("invalid widget id: {}", p.id));
    }
    if p.title.trim().is_empty() {
        p.title = p.id.clone();
    }
    p.interval_secs = p.interval_secs.clamp(2, 3600);
    p.max_chars = p.max_chars.clamp(4, 32);
    Ok(p)
}

pub fn load_plugins_from_dir(dir: &Path) -> Vec<WidgetPlugin> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
        .collect();
    paths.sort();

    let mut out = Vec::new();
    for path in paths {
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(p) = parse_manifest(&raw) {
                out.push(p);
            }
        }
    }
    out
}

pub fn discover_plugins() -> Vec<WidgetPlugin> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for dir in widget_dirs() {
        for p in load_plugins_from_dir(&dir) {
            if seen.insert(p.id.clone()) {
                out.push(p);
            }
        }
    }
    out
}

pub fn truncate_value(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.lines().next().unwrap_or("").trim();
    if trimmed.is_empty() {
        return "--".to_string();
    }
    let count = trimmed.chars().count();
    if count <= max_chars {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

pub fn run_command_once(cmd: &str, max_chars: usize) -> String {
    match Command::new("sh").args(["-c", cmd]).output() {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            truncate_value(&text, max_chars)
        }
        _ => "--".to_string(),
    }
}

pub struct PluginHost {
    pub plugins: Vec<WidgetPlugin>,
    pub values: HashMap<String, String>,
    last_run: HashMap<String, Instant>,
    rx: Option<Receiver<(String, String)>>,
}

impl Default for PluginHost {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginHost {
    pub fn new() -> Self {
        let plugins: Vec<WidgetPlugin> = discover_plugins()
            .into_iter()
            .take(MAX_PLUGIN_SLOTS)
            .collect();
        let mut values = HashMap::new();
        for p in &plugins {
            if let Some(sv) = &p.static_value {
                values.insert(p.id.clone(), truncate_value(sv, p.max_chars));
            }
        }
        Self {
            plugins,
            values,
            last_run: HashMap::new(),
            rx: None,
        }
    }

    pub fn reload(&mut self) {
        *self = Self::new();
    }

    pub fn value_for(&self, id: &str) -> &str {
        self.values.get(id).map(String::as_str).unwrap_or("--")
    }

    /// Polls completed async command results and spawns at most one background refresh
    /// batch when any plugin's `interval_secs` has elapsed. Never blocks the render thread.
    pub fn poll(&mut self) -> bool {
        if self.plugins.is_empty() {
            return false;
        }
        let mut changed = false;
        if let Some(rx) = &self.rx {
            while let Ok((id, val)) = rx.try_recv() {
                if self.values.get(&id).map(String::as_str) != Some(val.as_str()) {
                    self.values.insert(id, val);
                    changed = true;
                }
            }
        }

        let now = Instant::now();
        let due: Vec<WidgetPlugin> = self
            .plugins
            .iter()
            .filter(|p| {
                p.command.is_some()
                    && self.last_run.get(&p.id).is_none_or(|t| {
                        now.duration_since(*t) >= Duration::from_secs(p.interval_secs)
                    })
            })
            .cloned()
            .collect();

        if !due.is_empty() {
            for p in &due {
                self.last_run.insert(p.id.clone(), now);
            }
            let (tx, rx) = mpsc::channel();
            self.rx = Some(rx);
            let _ = std::thread::Builder::new()
                .name("plugin-poll".into())
                .spawn(move || {
                    for p in due {
                        if let Some(cmd) = p.command.as_deref() {
                            let val = run_command_once(cmd, p.max_chars);
                            let _ = tx.send((p.id, val));
                        }
                    }
                });
        }
        changed
    }

    pub fn trigger_click(&self, idx: usize) {
        if let Some(cmd) = self.plugins.get(idx).and_then(|p| p.on_click.as_deref()) {
            let cmd_owned = cmd.to_string();
            if let Ok(mut child) = Command::new("sh").args(["-c", &cmd_owned]).spawn() {
                let _ = std::thread::Builder::new()
                    .name("plugin-click-reap".into())
                    .spawn(move || {
                        let _ = child.wait();
                    });
            }
        }
    }
}

pub fn handle_widget_cli(args: &[String]) -> i32 {
    let sub = args.first().map(String::as_str).unwrap_or("list");
    match sub {
        "list" | "ls" => {
            let found = discover_plugins();
            if found.is_empty() {
                println!(
                    "No custom widget plugins installed in {:?}. Run `atlantis widget new <id>` to create one.",
                    widget_dirs()[0]
                );
            } else {
                for p in found {
                    let kind = if p.command.is_some() {
                        format!("every {}s", p.interval_secs)
                    } else {
                        "static".to_string()
                    };
                    println!("{:<18} {:<16} [{}]", p.id, p.title, kind);
                }
            }
            0
        }
        "test" => {
            let Some(id) = args.get(1) else {
                eprintln!("Usage: atlantis widget test <id>");
                return 2;
            };
            let found = discover_plugins();
            let Some(p) = found.into_iter().find(|w| w.id == *id) else {
                eprintln!("Widget plugin not found: {id}");
                return 1;
            };
            let out = if let Some(cmd) = p.command.as_deref() {
                run_command_once(cmd, p.max_chars)
            } else {
                truncate_value(p.static_value.as_deref().unwrap_or("--"), p.max_chars)
            };
            println!("{}: {}", p.title, out);
            0
        }
        "new" => {
            let id = args.get(1).map(String::as_str).unwrap_or("sample-stat");
            if !is_valid_widget_id(id) {
                eprintln!("Invalid widget id (use lowercase [a-z0-9_-]): {id}");
                return 2;
            }
            let dir = widget_dirs().into_iter().next().unwrap();
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join(format!("{id}.json"));
            if path.exists() {
                eprintln!("Widget already exists: {}", path.display());
                return 1;
            }
            let sample = serde_json::json!({
                "id": id,
                "title": id,
                "command": "uname -r | cut -d- -f1",
                "interval_secs": 30,
                "on_click": "foot",
                "max_chars": 16
            });
            if let Ok(pretty) = serde_json::to_string_pretty(&sample) {
                if std::fs::write(&path, pretty).is_ok() {
                    println!("Created custom widget manifest: {}", path.display());
                    return 0;
                }
            }
            1
        }
        _ => {
            eprintln!("Usage: atlantis widget [list | test <id> | new <id>]");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_widget_ids_and_clamps_bounds() {
        assert!(is_valid_widget_id("gpu-temp_1"));
        assert!(!is_valid_widget_id("../evil"));
        assert!(!is_valid_widget_id("BadCase"));

        let raw = r#"{
            "id": "disk-free",
            "title": "SSD",
            "command": "df -h /",
            "interval_secs": 0,
            "max_chars": 200
        }"#;
        let p = parse_manifest(raw).expect("valid plugin");
        assert_eq!(p.interval_secs, 2);
        assert_eq!(p.max_chars, 32);
    }

    #[test]
    fn truncates_multiline_values_safely() {
        assert_eq!(truncate_value("  48°C \nignored", 16), "48°C");
        assert_eq!(truncate_value("", 16), "--");
        assert_eq!(truncate_value("123456789", 6), "12345…");
    }
}
