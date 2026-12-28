//! Open or reliably focus a managed Dock pin without blocking the shell.
#![allow(dead_code)]
use crate::{
    app_launch,
    compositor::{self, CompositorBackend as Backend},
    launcher::LauncherWidget,
    workspace_control,
};
use serde_json::Value;
use std::{path::Path, process::Command, sync::mpsc, thread, time::Duration};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Focused,
    LaunchAccepted,
}

#[derive(Debug, Eq, PartialEq)]
enum Window {
    Id(u64),
    Address(String),
}

fn exact(data: Option<&Value>, app_id: &str, startup_class: &str) -> bool {
    data.and_then(Value::as_str).is_some_and(|name| {
        !name.is_empty()
            && (name.eq_ignore_ascii_case(app_id) || name.eq_ignore_ascii_case(startup_class))
    })
}

fn sway_windows<'a>(node: &'a Value, depth: u8, output: &mut Vec<&'a Value>) {
    if depth > 64 {
        return;
    }
    if node.get("app_id").and_then(Value::as_str).is_some()
        || node
            .get("window_properties")
            .and_then(|v| v.get("class"))
            .and_then(Value::as_str)
            .is_some()
    {
        output.push(node);
    }
    for name in ["nodes", "floating_nodes"] {
        if let Some(children) = node.get(name).and_then(Value::as_array) {
            for child in children {
                sway_windows(child, depth + 1, output);
            }
        }
    }
}

fn pin_target(
    backend: Backend,
    data: &Value,
    app_id: &str,
    class: &str,
) -> Result<Option<Window>, &'static str> {
    let bad = "Could not read open windows. Nothing was launched.";
    let mut matching = Vec::new();
    let result = match backend {
        Backend::Hyprland => {
            let windows = data.as_array().ok_or(bad)?;
            if windows.iter().any(|node| !node.is_object()) {
                return Err(bad);
            }
            matching.extend(windows.iter().filter(|node| {
                node.get("mapped") != Some(&Value::Bool(false))
                    && (exact(node.get("class"), app_id, class)
                        || exact(node.get("initialClass"), app_id, class))
            }));
            matching
                .iter()
                .filter_map(|node| {
                    let address = node.get("address")?.as_str()?;
                    let hexadecimal = address.strip_prefix("0x")?;
                    if hexadecimal.is_empty()
                        || hexadecimal.len() > 16
                        || !hexadecimal.bytes().all(|b| b.is_ascii_hexdigit())
                    {
                        return None;
                    }
                    Some((
                        node.get("focusHistoryID")
                            .and_then(Value::as_u64)
                            .unwrap_or(u64::MAX),
                        address,
                    ))
                })
                .min_by_key(|(order, addr)| (*order, *addr))
                .map(|(_, address)| Window::Address(address.to_string()))
        }
        Backend::Sway => {
            if !data.is_object() || data.get("nodes").and_then(Value::as_array).is_none() {
                return Err(bad);
            }
            let mut windows = Vec::new();
            sway_windows(data, 0, &mut windows);
            matching.extend(windows.into_iter().filter(|node| {
                exact(node.get("app_id"), app_id, class)
                    || exact(
                        node.get("window_properties").and_then(|v| v.get("class")),
                        app_id,
                        class,
                    )
            }));
            sorted_numeric(&matching, "focused")
        }
        Backend::Niri => {
            let windows = data.as_array().ok_or(bad)?;
            if windows.iter().any(|node| !node.is_object()) {
                return Err(bad);
            }
            matching.extend(
                windows
                    .iter()
                    .filter(|node| exact(node.get("app_id"), app_id, class)),
            );
            sorted_numeric(&matching, "is_focused")
        }
        Backend::Generic => None,
    };
    if result.is_none() && !matching.is_empty() {
        Err("A matching window had no usable identity. No duplicate was opened.")
    } else {
        Ok(result)
    }
}

fn sorted_numeric(windows: &[&Value], focused_flag: &str) -> Option<Window> {
    windows
        .iter()
        .filter_map(|node| {
            let id = node.get("id")?.as_u64()?;
            (id > 0).then_some((
                !node
                    .get(focused_flag)
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                id,
            ))
        })
        .min()
        .map(|(_, id)| Window::Id(id))
}

fn control_command(backend: Backend, target: &Window, hypr_lua: bool) -> Option<Command> {
    let (tool, args): (&str, Vec<String>) = match (backend, target) {
        (Backend::Hyprland, Window::Address(address)) if hypr_lua => (
            "hyprctl",
            vec![
                "dispatch".into(),
                format!(r#"hl.dsp.focus({{ window = "address:{address}" }})"#),
            ],
        ),
        (Backend::Hyprland, Window::Address(address)) => (
            "hyprctl",
            vec![
                "dispatch".into(),
                "focuswindow".into(),
                format!("address:{address}"),
            ],
        ),
        (Backend::Sway, Window::Id(id)) => {
            ("swaymsg", vec!["-r".into(), format!("[con_id={id}] focus")])
        }
        (Backend::Niri, Window::Id(id)) => (
            "niri",
            vec![
                "msg".into(),
                "action".into(),
                "focus-window".into(),
                "--id".into(),
                id.to_string(),
            ],
        ),
        _ => return None,
    };
    let mut command = Command::new(tool);
    command.args(args);
    Some(command)
}

fn window_list(backend: Backend, read_focus: bool) -> Option<Value> {
    let (tool, args): (&str, &[&str]) = match backend {
        Backend::Hyprland if read_focus => ("hyprctl", &["-j", "activewindow"]),
        Backend::Hyprland => ("hyprctl", &["-j", "clients"]),
        Backend::Sway => ("swaymsg", &["-r", "-t", "get_tree"]),
        Backend::Niri => ("niri", &["msg", "--json", "windows"]),
        Backend::Generic => return None,
    };
    let mut command = Command::new(tool);
    command.args(args);
    let (status, data) = workspace_control::helper_reply(command)?;
    if status.success() {
        serde_json::from_slice(&data).ok()
    } else {
        None
    }
}

fn confirmed(backend: Backend, requested: &Window, snapshot: &Value) -> bool {
    match (backend, requested) {
        (Backend::Hyprland, Window::Address(address)) => snapshot
            .get("address")
            .and_then(Value::as_str)
            .is_some_and(|v| v.eq_ignore_ascii_case(address)),
        (Backend::Sway, Window::Id(id)) => {
            let mut windows = Vec::new();
            sway_windows(snapshot, 0, &mut windows);
            windows.iter().any(|node| {
                node.get("id").and_then(Value::as_u64) == Some(*id) && node["focused"] == true
            })
        }
        (Backend::Niri, Window::Id(id)) => snapshot.as_array().is_some_and(|items| {
            items.iter().any(|node| {
                node.get("id").and_then(Value::as_u64) == Some(*id) && node["is_focused"] == true
            })
        }),
        _ => false,
    }
}

fn focus(backend: Backend, target: &Window) -> Result<Outcome, &'static str> {
    let lua = std::env::var("HYPRLAND_CONFIG").is_ok_and(|p| p.ends_with(".lua"));
    let submit = |use_lua| {
        control_command(backend, target, use_lua).and_then(workspace_control::helper_reply)
    };
    let reply = submit(lua);
    let accepted = |r: &(std::process::ExitStatus, Vec<u8>)| {
        r.0.success() && workspace_control::accepted(backend, &r.1)
    };
    let accepted = reply.as_ref().is_some_and(accepted)
        || (backend == Backend::Hyprland
            && reply
                .as_ref()
                .is_some_and(|(_, body)| workspace_control::explicit_hypr_dispatch_mismatch(body))
            && submit(!lua).as_ref().is_some_and(accepted));
    if !accepted {
        return Err("Could not focus the existing window. No duplicate was opened.");
    }
    match window_list(backend, true) {
        Some(data) if confirmed(backend, target, &data) => Ok(Outcome::Focused),
        _ => Err("Window focus was not confirmed. No duplicate was opened."),
    }
}

pub fn open(id: &str, pin_class: Option<&str>) -> Result<Outcome, &'static str> {
    let app = LauncherWidget::desktop_by_id(id)
        .ok_or("This pinned app is missing. Remove the pin or reinstall the app.")?;
    let backend = compositor::detect();
    let app_id = id.trim_end_matches(".desktop");
    let class = pin_class.or(app.startup_class.as_deref()).unwrap_or(app_id);
    if backend != Backend::Generic {
        let current = window_list(backend, false)
            .ok_or("Could not check open windows. Nothing was launched.")?;
        if let Some(window) = pin_target(backend, &current, app_id, class)? {
            return focus(backend, &window);
        }
    }
    let desktop = app
        .desktop_file
        .ok_or("This pin has no installed desktop entry.")?;
    app_launch::request_launch(Path::new("gio"), &desktop, Duration::from_secs(5))
        .map_err(app_launch::LaunchError::message)?;
    Ok(Outcome::LaunchAccepted)
}

type Receipt = Result<Outcome, &'static str>;
pub struct Activation(mpsc::Receiver<Receipt>);

impl Activation {
    pub fn start(id: String, class: String) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("atlantis-dock-open".into())
            .spawn(move || {
                let _ = tx.send(open(&id, Some(&class)));
            })?;
        Ok(Self(rx))
    }

    pub fn poll(&self) -> Option<Receipt> {
        match self.0.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err("Dock activation was not confirmed."))
            }
        }
    }
}
