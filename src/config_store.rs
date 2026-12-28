//! Preserve the user's settings while applying a single targeted edit.
#![allow(dead_code)]
use serde_json::{Map, Value};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

pub const LIMIT: u64 = 1024 * 1024;

#[derive(Clone, Copy)]
pub enum WidgetArea {
    Root,
    Island,
    ShellAndIsland,
    Wallpaper,
    Dock,
    Clock,
    Todo,
}

pub fn apply_widget_fields(
    root: &mut Object,
    area: WidgetArea,
    fields: &[(&str, Value)],
) -> Result<(), String> {
    let assign = |target: &mut Object| {
        for &(key, ref value) in fields {
            target.insert(key.to_string(), value.clone());
        }
    };
    match area {
        WidgetArea::Root => assign(root),
        WidgetArea::Island => assign(object(root, "island")?),
        WidgetArea::ShellAndIsland => {
            assign(object(root, "island")?);
            assign(root);
        }
        WidgetArea::Wallpaper => assign(object(root, "wallpaper")?),
        WidgetArea::Dock => assign(object(root, "dock")?),
        WidgetArea::Clock => assign(object(root, "clock")?),
        WidgetArea::Todo => assign(object(root, "todo")?),
    }
    Ok(())
}

pub fn save_widget_fields(area: WidgetArea, fields: &[(&str, Value)]) -> Result<(), String> {
    update_current(|root| apply_widget_fields(root, area, fields))
}

pub type Object = Map<String, Value>;

pub fn location(home: &Path) -> PathBuf {
    let primary = home.join(".config/atlantis/config.json");
    let legacy = home.join(".config/liquid-glass/config.json");
    // A broken link or unreadable primary must not redirect edits into
    // another profile. Preserve it and explain the error instead.
    let present = |path: &Path| match fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    };
    if !present(&primary) && present(&legacy) {
        legacy
    } else {
        primary
    }
}

pub fn current() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or("HOME must be an absolute path to save Atlantis preferences.")?;
    Ok(location(&home))
}

pub fn object<'a>(root: &'a mut Object, key: &str) -> Result<&'a mut Object, String> {
    root.entry(key)
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| {
            format!("The '{key}' section must be a JSON object; no settings were changed.")
        })
}

fn io_error(action: &str, error: io::Error) -> String {
    format!("{action}: {error}")
}

pub fn update_current<T>(edit: impl FnOnce(&mut Object) -> Result<T, String>) -> Result<T, String> {
    let path = current()?;
    update(&path, edit).map_err(|error| format!("{}: {error}", path.display()))
}

pub fn read_current() -> Result<Object, String> {
    read_object_at(&current()?).map(Option::unwrap_or_default)
}

pub(crate) fn read_object_at(path: &Path) -> Result<Option<Object>, String> {
    let resolved = resolve(path)?;
    snapshot(path, resolved.as_deref()).map(|(state, metadata)| metadata.map(|_| state))
}

struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn resolve(path: &Path) -> Result<Option<PathBuf>, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => fs::canonicalize(path)
            .map(Some)
            .map_err(|e| io_error("Cannot resolve settings", e)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(io_error("Cannot check settings", err)),
    }
}

fn same_version(first: &fs::Metadata, last: &fs::Metadata) -> bool {
    (
        first.dev(),
        first.ino(),
        first.size(),
        first.mtime(),
        first.mtime_nsec(),
        first.ctime(),
        first.ctime_nsec(),
    ) == (
        last.dev(),
        last.ino(),
        last.size(),
        last.mtime(),
        last.mtime_nsec(),
        last.ctime(),
        last.ctime_nsec(),
    )
}

fn snapshot(path: &Path, target: Option<&Path>) -> Result<(Object, Option<fs::Metadata>), String> {
    let Some(target) = target else {
        return Ok((Object::new(), None));
    };
    let meta = fs::metadata(target).map_err(|e| io_error("Cannot check settings", e))?;
    if !meta.is_file() || meta.nlink() > 1 {
        return Err("Settings must be a regular file without multiple hard links; the existing file was kept.".into());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(target)
        .map_err(|e| io_error("Cannot open settings", e))?;
    let opened = file
        .metadata()
        .map_err(|e| io_error("Cannot inspect settings", e))?;
    if resolve(path)?.as_deref() != Some(target) || !same_version(&meta, &opened) {
        return Err("Settings changed while being opened; try again.".into());
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| io_error("Cannot read settings", e))?;
    if bytes.len() as u64 > LIMIT {
        return Err("Settings exceed the 1 MiB limit; the existing file was kept.".into());
    }
    let user_json: Value = serde_json::from_slice(&bytes).map_err(|err| {
        format!(
            "Invalid settings JSON at line {}, column {}. The original file was kept.",
            err.line(),
            err.column()
        )
    })?;
    match user_json {
        Value::Object(obj) => Ok((obj, Some(opened))),
        _ => Err("Settings must contain a JSON object. The original file was kept.".into()),
    }
}

pub fn update<T>(
    requested: &Path,
    edit: impl FnOnce(&mut Object) -> Result<T, String>,
) -> Result<T, String> {
    update_with_existing(requested, |data, _| edit(data))
}

pub(crate) fn update_with_existing<T>(
    requested: &Path,
    edit: impl FnOnce(&mut Object, bool) -> Result<T, String>,
) -> Result<T, String> {
    let resolved = resolve(requested)?;
    let path = resolved.as_deref().unwrap_or(requested);
    let parent = path
        .parent()
        .filter(|p| p.is_absolute())
        .ok_or("Settings require an absolute path.")?;
    fs::create_dir_all(parent).map_err(|e| io_error("Cannot create settings folder", e))?;
    // Lock our writers using a stable inode. Renaming config.json itself must
    // not silently detach the lock. Editors outside Atlantis need not use it;
    // their concurrent updates are also detected before committing where possible.
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(parent.join(".atlantis-settings.lock"))
        .map_err(|e| io_error("Cannot open settings lock", e))?;
    if !lock.metadata().is_ok_and(|meta| meta.is_file()) {
        return Err("Settings lock is not a regular file.".into());
    }
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let err = io::Error::last_os_error();
        return Err(if err.kind() == io::ErrorKind::WouldBlock {
            "Another Atlantis settings edit is in progress. Try again.".into()
        } else {
            io_error("Cannot lock settings", err)
        });
    }
    if resolve(requested)? != resolved {
        return Err("Settings changed before editing; try again.".into());
    }
    let (mut preferences, before) = snapshot(requested, resolved.as_deref())?;
    let result = edit(&mut preferences, before.is_some())?;
    let mut bytes = serde_json::to_vec_pretty(&preferences)
        .map_err(|e| format!("Cannot encode settings: {e}"))?;
    bytes.push(b'\n');
    if bytes.len() as u64 > LIMIT {
        return Err("This edit would exceed the 1 MiB settings limit; nothing was saved.".into());
    }
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let mut pending = None;
    for _ in 0..64 {
        let index = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(".atlantis-settings-{}-{index}", std::process::id()));
        match OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temp)
        {
            Ok(file) => {
                pending = Some((file, Temporary(temp)));
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(io_error("Cannot create temporary settings file", error)),
        }
    }
    let (mut file, temporary) =
        pending.ok_or("Cannot reserve a temporary settings file. Try again.")?;
    if let Some(meta) = &before {
        file.set_permissions(fs::Permissions::from_mode(
            meta.permissions().mode() & 0o777,
        ))
        .map_err(|e| io_error("Cannot preserve settings permissions", e))?;
    }
    file.write_all(&bytes)
        .map_err(|e| io_error("Cannot write settings", e))?;
    file.sync_all()
        .map_err(|e| io_error("Cannot flush settings", e))?;
    if resolve(requested)? != resolved
        || before
            .as_ref()
            .is_some_and(|meta| !fs::metadata(path).is_ok_and(|end| same_version(meta, &end)))
    {
        return Err(
            "Settings were edited elsewhere. Your newer version was kept; try again.".into(),
        );
    }
    fs::rename(&temporary.0, path).map_err(|e| io_error("Cannot replace settings", e))?;
    // Replacement succeeded; sync directory metadata where supported.
    let _ = File::open(parent).and_then(|dir| dir.sync_all());
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let id = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("atlantis-store-{}-{id}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn refuses_a_second_atlantis_writer_instead_of_losing_a_setting() {
        let fixture = Fixture::new();
        let path = fixture.0.join("config.json");
        fs::write(&path, "{}").unwrap();
        update(&path, |root| {
            let err = update(&path, |_| Ok(())).unwrap_err();
            assert!(err.contains("Another Atlantis settings edit"));
            root.insert("first".into(), Value::Bool(true));
            Ok(())
        })
        .unwrap();
        let out = fs::read_to_string(path).unwrap();
        assert!(out.contains("\"first\": true"));
    }

    #[test]
    fn external_edit_after_read_is_kept_and_temporary_file_removed() {
        let fixture = Fixture::new();
        let path = fixture.0.join("config.json");
        fs::write(&path, "{}").unwrap();
        let update = update(&path, |root| {
            root.insert("ours".into(), Value::Bool(true));
            fs::write(&path, r#"{"from_external_editor":"keep this newer value"}"#).unwrap();
            Ok(())
        });
        assert!(update.unwrap_err().contains("newer version was kept"));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            r#"{"from_external_editor":"keep this newer value"}"#
        );
        assert_eq!(fs::read_dir(&fixture.0).unwrap().count(), 2); // existing config and lock, not tmp.
    }

    #[test]
    fn oversized_input_and_hard_links_are_rejected_without_modification() {
        let fixture = Fixture::new();
        let path = fixture.0.join("config.json");
        fs::write(&path, vec![b' '; LIMIT as usize + 1]).unwrap();
        assert!(update(&path, |_| Ok(())).unwrap_err().contains("exceed"));
        assert_eq!(fs::metadata(&path).unwrap().len(), LIMIT + 1);
        fs::write(&path, "{}").unwrap();
        let alias = fixture.0.join("alias.json");
        fs::hard_link(&path, &alias).unwrap();
        assert!(update(&path, |_| Ok(()))
            .unwrap_err()
            .contains("multiple hard links"));
        assert_eq!(fs::read_to_string(alias).unwrap(), "{}");
    }
}

#[cfg(test)]
mod widget_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn widget_changes_are_scoped_and_do_not_rewrite_other_widgets_or_legacy_keys() {
        let mut root = json!({
            "edge_style":"legacy-fallback",
            "dock":{"mode":"curved","apps":[{"name":"legacy","command":"fixture"}]},
            "clock":{"edge_style":"floating","font_custom":"keep"},
            "todo":{"edge_style":"curved","sync_unchanged":true},
            "wallpaper":{"volume":30,"path":"fixture-public-wallpaper"},
            "luminance":"keep"
        })
        .as_object()
        .unwrap()
        .clone();
        for (area, field, value) in [
            (WidgetArea::Dock, "mode", json!("straight")),
            (
                WidgetArea::Clock,
                "boxes",
                json!([{"id":"calendar","enabled":true}]),
            ),
            (WidgetArea::Todo, "edge_style", json!("floating")),
            (WidgetArea::Wallpaper, "music_enabled", json!(false)),
        ] {
            apply_widget_fields(&mut root, area, &[(field, value)]).unwrap();
        }
        assert_eq!(root["dock"]["mode"], "straight");
        assert_eq!(root["dock"]["apps"][0]["name"], "legacy");
        assert_eq!(root["clock"]["edge_style"], "floating");
        assert_eq!(root["clock"]["font_custom"], "keep");
        assert_eq!(root["clock"]["boxes"][0]["id"], "calendar");
        assert_eq!(root["todo"]["edge_style"], "floating");
        assert_eq!(root["todo"]["sync_unchanged"], true);
        assert_eq!(root["wallpaper"]["volume"], 30);
        assert_eq!(root["wallpaper"]["path"], "fixture-public-wallpaper");
        assert_eq!(root["edge_style"], "legacy-fallback");
        assert_eq!(root["luminance"], "keep");
    }

    #[test]
    fn rejected_shared_island_edit_never_changes_the_outer_root_or_other_widgets() {
        let mut root = json!({"style_mode":2,"island":["user-edited-invalid-shape"],"dock":{"mode":"floating"}})
            .as_object().unwrap().clone();
        let original = root.clone();
        let outcome = apply_widget_fields(
            &mut root,
            WidgetArea::ShellAndIsland,
            &[("style_mode", json!(1))],
        );
        assert!(outcome.unwrap_err().contains("island"));
        assert_eq!(root, original);

        root.insert("island".into(), json!({"keys":"keep","style_mode":2}));
        apply_widget_fields(
            &mut root,
            WidgetArea::ShellAndIsland,
            &[("style_mode", json!(1))],
        )
        .unwrap();
        assert_eq!(root["style_mode"], 1);
        assert_eq!(root["island"]["style_mode"], 1);
        assert_eq!(root["island"]["keys"], "keep");
        assert_eq!(root["dock"]["mode"], "floating");
    }
}
