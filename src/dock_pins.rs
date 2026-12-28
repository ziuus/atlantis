//! User-managed Dock pins, stored as FreeDesktop IDs rather than shell commands.
#![allow(dead_code)]
use crate::{config_store, desktop_index, dock::DockItem, launcher::LauncherWidget};
use serde_json::{json, Value};

pub const MAX_SLOTS: usize = 12;
const UNDO: &str = "atlantis_pin_undo_v1";

#[derive(Clone, Copy)]
pub enum Edit<'a> {
    Pin(&'a str),
    Remove(&'a str),
    Move(&'a str, usize),
    Toggle(&'a str),
    Undo,
}

fn defaults() -> Vec<Value> {
    serde_json::to_value(DockItem::defaults())
        .unwrap_or(Value::Null)
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn slots(raw: Option<&Value>) -> Result<Vec<Value>, String> {
    match raw {
        None => Ok(defaults()),
        Some(Value::Array(items))
            if serde_json::from_value::<Vec<DockItem>>(Value::Array(items.clone())).is_ok() =>
        {
            Ok(items.clone())
        }
        Some(_) => {
            Err("The dock.apps setting must be an array of app objects. No pins changed.".into())
        }
    }
}

fn manage(edit: Edit<'_>, active: &mut config_store::Object) -> Result<&'static str, String> {
    let dock = config_store::object(active, "dock")?;
    let previous = dock.get("apps").cloned();
    if matches!(edit, Edit::Undo) {
        let receipt = dock
            .get(UNDO)
            .and_then(Value::as_object)
            .ok_or("No Atlantis pin change to undo.")?;
        if receipt.get("expected") != previous.as_ref() {
            return Err(
                "Your Dock was edited after the last pin change. The newer edit was kept.".into(),
            );
        }
        match receipt
            .get("previous")
            .ok_or("The undo record is incomplete; nothing changed.")?
            .clone()
        {
            Value::Null => {
                dock.remove("apps");
            }
            saved @ Value::Array(_) => {
                dock.insert("apps".into(), saved);
            }
            _ => return Err("The undo record is invalid; nothing changed.".into()),
        }
        dock.remove(UNDO);
        return Ok("Last Dock edit undone.");
    }

    let id = match edit {
        Edit::Pin(id) | Edit::Remove(id) | Edit::Move(id, _) | Edit::Toggle(id) => id,
        Edit::Undo => unreachable!(),
    };
    if !desktop_index::valid(id) {
        return Err("Use a desktop-file ID such as org.example.App.desktop, not a path.".into());
    }

    let mut apps = slots(previous.as_ref())?;
    let already = apps
        .iter()
        .position(|item| item["desktop_id"].as_str() == Some(id));
    let message = match (edit, already) {
        (Edit::Pin(_), Some(_)) => return Err("That app is already pinned.".into()),
        (Edit::Remove(_) | Edit::Toggle(_), Some(index)) => {
            apps.remove(index);
            "Removed from Dock."
        }
        (Edit::Remove(_) | Edit::Move(_, _), None) => {
            return Err("No managed pin has that desktop-file ID.".into())
        }
        (Edit::Move(_, position), Some(index)) => {
            if position == 0 || position > apps.len() {
                return Err(format!(
                    "Choose a Dock position between 1 and {}.",
                    apps.len()
                ));
            }
            if position - 1 == index {
                return Err("That pin is already in that position.".into());
            }
            let app = apps.remove(index);
            apps.insert(position - 1, app);
            "Dock order saved."
        }
        (Edit::Pin(_) | Edit::Toggle(_), None) => {
            if apps.len() >= MAX_SLOTS {
                return Err(format!(
                    "The Dock supports {MAX_SLOTS} readable shortcut slots. Remove a pin first."
                ));
            }
            let app = LauncherWidget::desktop_by_id(id)
                .ok_or("No launchable installed app has that desktop-file ID.")?;
            let class = app
                .startup_class
                .unwrap_or_else(|| id.trim_end_matches(".desktop").into());
            apps.push(json!({
                "desktop_id":id,
                "name":app.name,
                "icon":app.icon,
                "class":class,
                "command":""
            }));
            "Pinned to Dock."
        }
        (Edit::Undo, _) => unreachable!(),
    };
    dock.insert(
        UNDO.into(),
        json!({"previous": previous, "expected": &apps}),
    );
    dock.insert("apps".into(), Value::Array(apps));
    Ok(message)
}

pub fn store(edit: Edit<'_>) -> Result<&'static str, String> {
    config_store::update_current(|prefs| manage(edit, prefs))
}

fn list() -> Result<(), String> {
    let prefs = config_store::read_current()?;
    let dock = match prefs.get("dock") {
        None => None,
        Some(value) => Some(
            value
                .as_object()
                .ok_or("The dock section is not a JSON object.")?,
        ),
    };
    let apps = slots(dock.and_then(|dock| dock.get("apps")))?;
    if apps.is_empty() {
        println!("No Dock shortcuts.");
    }
    for (index, app) in apps.iter().enumerate() {
        let name = app["name"].as_str().unwrap_or("App");
        let clean: String = name.chars().filter(|c| !c.is_control()).collect();
        if let Some(id) = app["desktop_id"]
            .as_str()
            .filter(|id| desktop_index::valid(id))
        {
            println!("{}  {} ({})", index + 1, clean, id);
        } else {
            println!("{}  {} (legacy shortcut)", index + 1, clean);
        }
    }
    Ok(())
}

fn open(id: &str) -> Result<(), String> {
    let prefs = config_store::read_current()?;
    let entries = slots(prefs.get("dock").and_then(|value| value.get("apps")))?;
    let pin = entries
        .iter()
        .find(|item| item["desktop_id"].as_str() == Some(id))
        .ok_or("That desktop application is not pinned to the Dock.")?;
    match crate::dock_activation::open(id, pin["class"].as_str())? {
        crate::dock_activation::Outcome::Focused => println!("Focused the existing window."),
        crate::dock_activation::Outcome::LaunchAccepted => {
            println!("Desktop launcher accepted the request.")
        }
    }
    Ok(())
}

pub fn run_cli(args: &[String]) -> i32 {
    let result = match args {
        [verb] if verb == "pins" => list(),
        [verb, id] if verb == "open" => open(id),
        [verb, id] if verb == "pin" => store(Edit::Pin(id)).map(|message| println!("{message}")),
        [verb, id] if verb == "unpin" => {
            store(Edit::Remove(id)).map(|message| println!("{message}"))
        }
        [verb, id, position] if verb == "move" => match position.parse() {
            Ok(position) => store(Edit::Move(id, position)).map(|message| println!("{message}")),
            Err(_) => Err("Enter a numbered Dock position starting at 1.".into()),
        },
        [verb] if verb == "undo" => store(Edit::Undo).map(|message| println!("{message}")),
        _ => {
            eprintln!("Usage: atlantis dock <pins|pin ID|unpin ID|move ID POSITION|undo|open ID>");
            return 2;
        }
    };
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}
