//! Stable FreeDesktop desktop-file IDs and precedence for launcher and Dock.
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

const ENTRY_LIMIT: u64 = 1024 * 1024;
const FILE_LIMIT: usize = 8192;

pub fn roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(path) = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".local/share"))
        })
    {
        roots.push(path.join("applications"));
    }
    let explicit = std::env::var_os("XDG_DATA_DIRS").filter(|value| !value.is_empty());
    if let Some(list) = explicit.as_ref() {
        roots.extend(
            std::env::split_paths(list)
                .filter(|p| p.is_absolute())
                .map(|p| p.join("applications")),
        );
    } else {
        roots.extend(
            ["/usr/local/share/applications", "/usr/share/applications"]
                .into_iter()
                .map(PathBuf::from),
        );
        // Compatibility for sessions that haven't exported their app stores.
        // Never escape an explicitly supplied desktop data-directory scope.
        if let Some(home) = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            roots.push(home.join(".local/share/flatpak/exports/share/applications"));
            roots.push(home.join(".nix-profile/share/applications"));
        }
        roots.extend(
            [
                "/var/lib/flatpak/exports/share/applications",
                "/var/lib/snapd/desktop/applications",
                "/run/current-system/sw/share/applications",
            ]
            .into_iter()
            .map(PathBuf::from),
        );
    }
    roots
}

pub fn valid(id: &str) -> bool {
    id.len() > ".desktop".len()
        && id.len() <= 255
        && id.ends_with(".desktop")
        && !id.chars().any(|c| c.is_control() || c == '/' || c == '\\')
}

fn walk(dir: &Path, depth: u8, remaining: &mut usize, files: &mut Vec<PathBuf>) {
    if depth > 8 || *remaining == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries = entries.flatten().take(*remaining).collect::<Vec<_>>();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if *remaining == 0 {
            break;
        }
        *remaining -= 1;
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            walk(&path, depth + 1, remaining, files);
        } else if (kind.is_file() || kind.is_symlink())
            && path.extension().is_some_and(|x| x == "desktop")
        {
            files.push(path);
        }
    }
}

pub fn index(search: &[PathBuf]) -> BTreeMap<String, PathBuf> {
    let mut indexed = BTreeMap::new();
    let mut visited = HashSet::new();
    let mut remaining = FILE_LIMIT;
    for root in search {
        if !root.is_absolute()
            || !visited.insert(root.canonicalize().unwrap_or_else(|_| root.clone()))
        {
            continue;
        }
        let mut paths = Vec::new();
        walk(root, 0, &mut remaining, &mut paths);
        for file in paths {
            if let Some(id) = file
                .strip_prefix(root)
                .ok()
                .and_then(Path::to_str)
                .map(|p| p.replace('/', "-"))
                .filter(|id| valid(id))
            {
                // Preserve the first path even when Hidden=true; a user
                // deletion/override must not reveal the lower-priority app.
                indexed.entry(id).or_insert(file);
            }
        }
    }
    indexed
}

pub fn read(path: &Path) -> Option<String> {
    use std::os::unix::fs::OpenOptionsExt;
    if !fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= ENTRY_LIMIT) {
        return None;
    }
    let file: File = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= ENTRY_LIMIT)
    {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(ENTRY_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= ENTRY_LIMIT)
        .then(|| String::from_utf8(bytes).ok())
        .flatten()
}
