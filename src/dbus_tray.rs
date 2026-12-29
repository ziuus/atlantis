//! Zero-dependency native Rust `org.kde.StatusNotifierWatcher` D-Bus daemon.
//! Replaces `scripts/atlantis-tray.py` completely so Atlantis runs as a single
//! standalone binary with zero Python child processes or orphan daemons.

use serde::Serialize;
use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use crate::dbus_notify::{
    authenticate, build_msg, connect_session_bus, push_aligned, push_sig, push_str, read_message,
    read_str, read_u32, DBUS_TYPE_METHOD_CALL, DBUS_TYPE_METHOD_RETURN, DBUS_TYPE_SIGNAL,
};

const WATCHER_BUS: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const WATCHER_IFACE: &str = "org.kde.StatusNotifierWatcher";
const ITEM_IFACE: &str = "org.kde.StatusNotifierItem";
const PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";

#[derive(Debug, Clone, Serialize)]
struct TrayMeta {
    id: String,
    title: String,
    service: String,
    path: String,
    icon_name: String,
    status: String,
}

fn state_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home)
        .join(".local")
        .join("state")
        .join("atlantis_tray.json")
}

pub(crate) fn parse_item_ref(raw: &str, sender: &str) -> (String, String) {
    if raw.starts_with('/') {
        return (sender.to_string(), raw.to_string());
    }
    if let Some(idx) = raw.find('/') {
        if !raw.starts_with(':') {
            return (raw[..idx].to_string(), raw[idx..].to_string());
        }
    }
    (raw.to_string(), "/StatusNotifierItem".to_string())
}

fn write_state(items: &BTreeMap<(String, String), TrayMeta>) {
    let path = state_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut list: Vec<&TrayMeta> = items.values().collect();
    list.sort_by_key(|a| a.title.to_lowercase());
    let Ok(json) = serde_json::to_string(&list) else {
        return;
    };
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, json.as_bytes()).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

fn push_variant_string(buf: &mut Vec<u8>, val: &str) {
    push_sig(buf, "s");
    push_str(buf, val);
}

fn push_string_array(buf: &mut Vec<u8>, items: &[String]) {
    push_aligned(buf, 4);
    let len_pos = buf.len();
    buf.extend_from_slice(&0u32.to_le_bytes());
    let start = buf.len();
    for s in items {
        push_str(buf, s);
    }
    let byte_len = (buf.len() - start) as u32;
    buf[len_pos..len_pos + 4].copy_from_slice(&byte_len.to_le_bytes());
}

fn open_authed_bus() -> Option<UnixStream> {
    let mut stream = connect_session_bus()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(600)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(600)));
    if !authenticate(&mut stream) {
        return None;
    }
    let hello = build_msg(
        DBUS_TYPE_METHOD_CALL,
        1,
        Some("/org/freedesktop/DBus"),
        Some("org.freedesktop.DBus"),
        Some("Hello"),
        Some("org.freedesktop.DBus"),
        None,
        None,
        &[],
    );
    stream.write_all(&hello).ok()?;
    let _ = read_message(&mut stream)?;
    Some(stream)
}

fn query_prop_string(
    stream: &mut UnixStream,
    serial: &mut u32,
    svc: &str,
    path: &str,
    prop: &str,
) -> Option<String> {
    *serial += 1;
    let s = *serial;
    let mut body = Vec::new();
    push_str(&mut body, ITEM_IFACE);
    push_str(&mut body, prop);
    let msg = build_msg(
        DBUS_TYPE_METHOD_CALL,
        s,
        Some(path),
        Some(PROPS_IFACE),
        Some("Get"),
        Some(svc),
        None,
        Some("ss"),
        &body,
    );
    stream.write_all(&msg).ok()?;
    for _ in 0..4 {
        let (hdr, rbody) = read_message(stream)?;
        if hdr.reply_serial == Some(s) {
            if hdr.msg_type != DBUS_TYPE_METHOD_RETURN || rbody.is_empty() {
                return None;
            }
            let sig_len = rbody[0] as usize;
            let mut pos = 1 + sig_len + 1;
            if pos <= rbody.len() && &rbody[1..1 + sig_len] == b"s" {
                return read_str(&rbody, &mut pos);
            }
            return None;
        }
    }
    None
}

fn query_item_meta(svc: &str, path: &str) -> Option<TrayMeta> {
    let mut stream = open_authed_bus()?;
    let mut serial = 1u32;
    let fallback = path
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .or_else(|| svc.split('.').next_back())
        .unwrap_or("Tray App")
        .to_string();

    let id = query_prop_string(&mut stream, &mut serial, svc, path, "Id")
        .unwrap_or_else(|| svc.to_string());
    let title = query_prop_string(&mut stream, &mut serial, svc, path, "Title")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| if !id.is_empty() { id.clone() } else { fallback });
    let icon_name =
        query_prop_string(&mut stream, &mut serial, svc, path, "IconName").unwrap_or_default();
    let status = query_prop_string(&mut stream, &mut serial, svc, path, "Status")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Active".to_string());

    Some(TrayMeta {
        id,
        title,
        service: svc.to_string(),
        path: path.to_string(),
        icon_name,
        status,
    })
}

/// Calls `Activate(x, y)` or `ContextMenu(x, y)` directly on a tray app over session D-Bus.
pub fn invoke_item(method: &str, service: &str, obj_path: &str, x: i32, y: i32) {
    let Some(mut stream) = open_authed_bus() else {
        return;
    };
    let mut body = Vec::new();
    body.extend_from_slice(&x.to_le_bytes());
    body.extend_from_slice(&y.to_le_bytes());
    let msg = build_msg(
        DBUS_TYPE_METHOD_CALL,
        2,
        Some(obj_path),
        Some(ITEM_IFACE),
        Some(method),
        Some(service),
        None,
        Some("ii"),
        &body,
    );
    let _ = stream.write_all(&msg);
    let _ = read_message(&mut stream);
}

pub fn start() {
    let _ = std::thread::Builder::new()
        .name("tray-dbus".into())
        .spawn(move || {
            let Some(mut stream) = connect_session_bus() else {
                return;
            };
            if !authenticate(&mut stream) {
                return;
            }

            let mut serial = 1u32;
            let mut next_serial = || {
                let s = serial;
                serial = serial.wrapping_add(1).max(1);
                s
            };

            let hello = build_msg(
                DBUS_TYPE_METHOD_CALL,
                next_serial(),
                Some("/org/freedesktop/DBus"),
                Some("org.freedesktop.DBus"),
                Some("Hello"),
                Some("org.freedesktop.DBus"),
                None,
                None,
                &[],
            );
            if stream.write_all(&hello).is_err() {
                return;
            }

            // Request org.kde.StatusNotifierWatcher (DO_NOT_QUEUE = 4).
            let req_serial = next_serial();
            let mut req_body = Vec::new();
            push_str(&mut req_body, WATCHER_BUS);
            push_aligned(&mut req_body, 4);
            req_body.extend_from_slice(&4u32.to_le_bytes());
            let req = build_msg(
                DBUS_TYPE_METHOD_CALL,
                req_serial,
                Some("/org/freedesktop/DBus"),
                Some("org.freedesktop.DBus"),
                Some("RequestName"),
                Some("org.freedesktop.DBus"),
                None,
                Some("su"),
                &req_body,
            );
            if stream.write_all(&req).is_err() {
                return;
            }

            let mut items: BTreeMap<(String, String), TrayMeta> = BTreeMap::new();
            let mut acquired = false;

            while let Some((hdr, body)) = read_message(&mut stream) {
                if hdr.msg_type == DBUS_TYPE_METHOD_RETURN && hdr.reply_serial == Some(req_serial) {
                    let mut pos = 0;
                    if read_u32(&body, &mut pos) != Some(1) {
                        // Another watcher owns the bus; stay quiet.
                        return;
                    }
                    acquired = true;
                    write_state(&items);

                    let mut match_body = Vec::new();
                    push_str(
                        &mut match_body,
                        "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged'",
                    );
                    let add_match = build_msg(
                        DBUS_TYPE_METHOD_CALL,
                        next_serial(),
                        Some("/org/freedesktop/DBus"),
                        Some("org.freedesktop.DBus"),
                        Some("AddMatch"),
                        Some("org.freedesktop.DBus"),
                        None,
                        Some("s"),
                        &match_body,
                    );
                    let _ = stream.write_all(&add_match);
                    continue;
                }

                if !acquired {
                    continue;
                }

                if hdr.msg_type == DBUS_TYPE_SIGNAL && hdr.member == "NameOwnerChanged" {
                    let mut pos = 0;
                    if let (Some(name), Some(old_owner), Some(new_owner)) = (
                        read_str(&body, &mut pos),
                        read_str(&body, &mut pos),
                        read_str(&body, &mut pos),
                    ) {
                        if !old_owner.is_empty() && new_owner.is_empty() {
                            let keys: Vec<(String, String)> = items
                                .keys()
                                .filter(|(s, _)| *s == name || *s == old_owner)
                                .cloned()
                                .collect();
                            if !keys.is_empty() {
                                for k in keys {
                                    items.remove(&k);
                                    let mut sig_body = Vec::new();
                                    push_str(&mut sig_body, &format!("{}{}", k.0, k.1));
                                    let sig = build_msg(
                                        DBUS_TYPE_SIGNAL,
                                        next_serial(),
                                        Some(WATCHER_PATH),
                                        Some(WATCHER_IFACE),
                                        Some("StatusNotifierItemUnregistered"),
                                        None,
                                        None,
                                        Some("s"),
                                        &sig_body,
                                    );
                                    let _ = stream.write_all(&sig);
                                }
                                write_state(&items);
                            }
                        }
                    }
                    continue;
                }

                if hdr.msg_type != DBUS_TYPE_METHOD_CALL {
                    continue;
                }

                let dest = (!hdr.sender.is_empty()).then_some(hdr.sender.as_str());
                match hdr.member.as_str() {
                    "RegisterStatusNotifierItem" => {
                        let mut pos = 0;
                        if let Some(raw) = read_str(&body, &mut pos) {
                            let (svc, obj_path) = parse_item_ref(&raw, &hdr.sender);
                            let fallback = obj_path
                                .rsplit('/')
                                .next()
                                .filter(|s| !s.is_empty())
                                .or_else(|| svc.split('.').next_back())
                                .unwrap_or("Tray App")
                                .to_string();
                            let meta = query_item_meta(&svc, &obj_path).unwrap_or_else(|| TrayMeta {
                                id: svc.clone(),
                                title: fallback,
                                service: svc.clone(),
                                path: obj_path.clone(),
                                icon_name: String::new(),
                                status: "Active".to_string(),
                            });
                            items.insert((svc.clone(), obj_path.clone()), meta);
                            write_state(&items);

                            let reply = build_msg(
                                DBUS_TYPE_METHOD_RETURN,
                                next_serial(),
                                None,
                                None,
                                None,
                                dest,
                                Some(hdr.serial),
                                None,
                                &[],
                            );
                            let _ = stream.write_all(&reply);

                            let mut sig_body = Vec::new();
                            push_str(&mut sig_body, &format!("{svc}{obj_path}"));
                            let sig = build_msg(
                                DBUS_TYPE_SIGNAL,
                                next_serial(),
                                Some(WATCHER_PATH),
                                Some(WATCHER_IFACE),
                                Some("StatusNotifierItemRegistered"),
                                None,
                                None,
                                Some("s"),
                                &sig_body,
                            );
                            let _ = stream.write_all(&sig);
                        }
                    }
                    "RegisterStatusNotifierHost" => {
                        let reply = build_msg(
                            DBUS_TYPE_METHOD_RETURN,
                            next_serial(),
                            None,
                            None,
                            None,
                            dest,
                            Some(hdr.serial),
                            None,
                            &[],
                        );
                        let _ = stream.write_all(&reply);
                        let sig = build_msg(
                            DBUS_TYPE_SIGNAL,
                            next_serial(),
                            Some(WATCHER_PATH),
                            Some(WATCHER_IFACE),
                            Some("StatusNotifierHostRegistered"),
                            None,
                            None,
                            None,
                            &[],
                        );
                        let _ = stream.write_all(&sig);
                    }
                    "Get" if hdr.interface == PROPS_IFACE => {
                        let mut pos = 0;
                        let iface = read_str(&body, &mut pos).unwrap_or_default();
                        let prop = read_str(&body, &mut pos).unwrap_or_default();
                        if iface == WATCHER_IFACE {
                            let mut rb = Vec::new();
                            match prop.as_str() {
                                "RegisteredStatusNotifierItems" => {
                                    let list: Vec<String> =
                                        items.keys().map(|(s, p)| format!("{s}{p}")).collect();
                                    push_sig(&mut rb, "as");
                                    push_string_array(&mut rb, &list);
                                }
                                "IsStatusNotifierHostRegistered" => {
                                    push_sig(&mut rb, "b");
                                    push_aligned(&mut rb, 4);
                                    rb.extend_from_slice(&1u32.to_le_bytes());
                                }
                                "ProtocolVersion" => {
                                    push_sig(&mut rb, "i");
                                    push_aligned(&mut rb, 4);
                                    rb.extend_from_slice(&0i32.to_le_bytes());
                                }
                                _ => {
                                    push_variant_string(&mut rb, "");
                                }
                            }
                            let reply = build_msg(
                                DBUS_TYPE_METHOD_RETURN,
                                next_serial(),
                                None,
                                None,
                                None,
                                dest,
                                Some(hdr.serial),
                                Some("v"),
                                &rb,
                            );
                            let _ = stream.write_all(&reply);
                        }
                    }
                    "GetAll" if hdr.interface == PROPS_IFACE => {
                        let mut pos = 0;
                        let iface = read_str(&body, &mut pos).unwrap_or_default();
                        let mut dict = Vec::new();
                        if iface == WATCHER_IFACE {
                            // Entry 1: RegisteredStatusNotifierItems (as)
                            push_aligned(&mut dict, 8);
                            push_str(&mut dict, "RegisteredStatusNotifierItems");
                            let list: Vec<String> =
                                items.keys().map(|(s, p)| format!("{s}{p}")).collect();
                            push_sig(&mut dict, "as");
                            push_string_array(&mut dict, &list);
                            // Entry 2: IsStatusNotifierHostRegistered (b)
                            push_aligned(&mut dict, 8);
                            push_str(&mut dict, "IsStatusNotifierHostRegistered");
                            push_sig(&mut dict, "b");
                            push_aligned(&mut dict, 4);
                            dict.extend_from_slice(&1u32.to_le_bytes());
                            // Entry 3: ProtocolVersion (i)
                            push_aligned(&mut dict, 8);
                            push_str(&mut dict, "ProtocolVersion");
                            push_sig(&mut dict, "i");
                            push_aligned(&mut dict, 4);
                            dict.extend_from_slice(&0i32.to_le_bytes());
                        }
                        let mut rb = Vec::new();
                        rb.extend_from_slice(&(dict.len() as u32).to_le_bytes());
                        push_aligned(&mut rb, 8);
                        rb.extend_from_slice(&dict);
                        let reply = build_msg(
                            DBUS_TYPE_METHOD_RETURN,
                            next_serial(),
                            None,
                            None,
                            None,
                            dest,
                            Some(hdr.serial),
                            Some("a{sv}"),
                            &rb,
                        );
                        let _ = stream.write_all(&reply);
                    }
                    _ => {}
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::parse_item_ref;

    #[test]
    fn parses_sni_item_references() {
        assert_eq!(
            parse_item_ref("/org/ayatana/NotificationItem/foo", ":1.42"),
            (
                ":1.42".to_string(),
                "/org/ayatana/NotificationItem/foo".to_string()
            )
        );
        assert_eq!(
            parse_item_ref(
                "org.kde.StatusNotifierItem-123-1/StatusNotifierItem",
                ":1.5"
            ),
            (
                "org.kde.StatusNotifierItem-123-1".to_string(),
                "/StatusNotifierItem".to_string()
            )
        );
        assert_eq!(
            parse_item_ref("org.example.Tray", ":1.9"),
            (
                "org.example.Tray".to_string(),
                "/StatusNotifierItem".to_string()
            )
        );
    }
}
