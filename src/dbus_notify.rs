//! Zero-dependency native Rust `org.freedesktop.Notifications` D-Bus server.
//! Replaces the ~30 MB Python/GLib notification child process with a <200 KB thread.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::Sender;
use std::time::Instant;

use crate::island::{IslandIpcEvent, NotificationData};

pub(crate) const DBUS_TYPE_METHOD_CALL: u8 = 1;
pub(crate) const DBUS_TYPE_METHOD_RETURN: u8 = 2;
pub(crate) const DBUS_TYPE_SIGNAL: u8 = 4;

#[derive(Debug, PartialEq, Eq)]
enum BusAddr {
    Path(String),
    Abstract(String),
}

fn parse_unix_bus_address(addr: &str) -> Option<BusAddr> {
    for part in addr.split(';') {
        let Some(rest) = part.strip_prefix("unix:") else {
            continue;
        };
        for kv in rest.split(',') {
            if let Some(p) = kv.strip_prefix("path=") {
                return Some(BusAddr::Path(p.to_string()));
            }
            if let Some(a) = kv.strip_prefix("abstract=") {
                return Some(BusAddr::Abstract(a.to_string()));
            }
        }
    }
    None
}

pub(crate) fn connect_session_bus() -> Option<UnixStream> {
    let addr = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok()?;
    match parse_unix_bus_address(&addr)? {
        BusAddr::Path(p) => UnixStream::connect(p).ok(),
        BusAddr::Abstract(a) => {
            #[cfg(target_os = "linux")]
            {
                use std::os::linux::net::SocketAddrExt;
                let sa = std::os::unix::net::SocketAddr::from_abstract_name(a.as_bytes()).ok()?;
                UnixStream::connect_addr(&sa).ok()
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = a;
                None
            }
        }
    }
}

pub(crate) fn align_up(pos: usize, align: usize) -> usize {
    (pos + align - 1) & !(align - 1)
}

pub(crate) fn push_aligned(buf: &mut Vec<u8>, align: usize) {
    let pad = align_up(buf.len(), align) - buf.len();
    buf.resize(buf.len() + pad, 0);
}

pub(crate) fn push_str(buf: &mut Vec<u8>, s: &str) {
    push_aligned(buf, 4);
    let bytes = s.as_bytes();
    buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    buf.extend_from_slice(bytes);
    buf.push(0);
}

pub(crate) fn push_sig(buf: &mut Vec<u8>, sig: &str) {
    let bytes = sig.as_bytes();
    buf.push(bytes.len() as u8);
    buf.extend_from_slice(bytes);
    buf.push(0);
}

fn push_field_str(fields: &mut Vec<u8>, code: u8, sig: &str, val: &str) {
    push_aligned(fields, 8);
    fields.push(code);
    push_sig(fields, sig);
    push_str(fields, val);
}

fn push_field_u32(fields: &mut Vec<u8>, code: u8, val: u32) {
    push_aligned(fields, 8);
    fields.push(code);
    push_sig(fields, "u");
    push_aligned(fields, 4);
    fields.extend_from_slice(&val.to_le_bytes());
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_msg(
    msg_type: u8,
    serial: u32,
    path: Option<&str>,
    iface: Option<&str>,
    member: Option<&str>,
    dest: Option<&str>,
    reply_serial: Option<u32>,
    body_sig: Option<&str>,
    body: &[u8],
) -> Vec<u8> {
    let mut fields = Vec::new();
    if let Some(p) = path {
        push_field_str(&mut fields, 1, "o", p);
    }
    if let Some(i) = iface {
        push_field_str(&mut fields, 2, "s", i);
    }
    if let Some(m) = member {
        push_field_str(&mut fields, 3, "s", m);
    }
    if let Some(rs) = reply_serial {
        push_field_u32(&mut fields, 5, rs);
    }
    if let Some(d) = dest {
        push_field_str(&mut fields, 6, "s", d);
    }
    if let Some(sig) = body_sig {
        push_aligned(&mut fields, 8);
        fields.push(8);
        push_sig(&mut fields, "g");
        push_sig(&mut fields, sig);
    }

    let mut msg = Vec::with_capacity(16 + fields.len() + 8 + body.len());
    msg.extend_from_slice(&[b'l', msg_type, 0, 1]);
    msg.extend_from_slice(&(body.len() as u32).to_le_bytes());
    msg.extend_from_slice(&serial.to_le_bytes());
    msg.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    msg.extend_from_slice(&fields);
    push_aligned(&mut msg, 8);
    msg.extend_from_slice(body);
    msg
}

pub(crate) fn read_str(buf: &[u8], pos: &mut usize) -> Option<String> {
    *pos = align_up(*pos, 4);
    if *pos + 4 > buf.len() {
        return None;
    }
    let len = u32::from_le_bytes(buf[*pos..*pos + 4].try_into().ok()?) as usize;
    *pos += 4;
    if *pos + len + 1 > buf.len() {
        return None;
    }
    let s = String::from_utf8_lossy(&buf[*pos..*pos + len]).into_owned();
    *pos += len + 1;
    Some(s)
}

pub(crate) fn read_u32(buf: &[u8], pos: &mut usize) -> Option<u32> {
    *pos = align_up(*pos, 4);
    if *pos + 4 > buf.len() {
        return None;
    }
    let v = u32::from_le_bytes(buf[*pos..*pos + 4].try_into().ok()?);
    *pos += 4;
    Some(v)
}

/// Extract `(app_name, replaces_id, summary, body)` from a `Notify(susssasa{sv}i)` body.
fn parse_notify_body(body: &[u8]) -> Option<(String, u32, String, String)> {
    let mut pos = 0usize;
    let app = read_str(body, &mut pos)?;
    let replaces_id = read_u32(body, &mut pos)?;
    let _app_icon = read_str(body, &mut pos)?;
    let summary = read_str(body, &mut pos)?;
    let text = read_str(body, &mut pos)?;
    Some((app, replaces_id, summary, text))
}

pub(crate) struct ParsedHeader {
    pub(crate) msg_type: u8,
    pub(crate) serial: u32,
    pub(crate) interface: String,
    pub(crate) member: String,
    pub(crate) sender: String,
    pub(crate) reply_serial: Option<u32>,
}

fn parse_header_fields(fields: &[u8], msg_type: u8, serial: u32) -> ParsedHeader {
    let mut hdr = ParsedHeader {
        msg_type,
        serial,
        interface: String::new(),
        member: String::new(),
        sender: String::new(),
        reply_serial: None,
    };
    let mut pos = 0usize;
    while pos < fields.len() {
        pos = align_up(pos, 8);
        if pos + 2 > fields.len() {
            break;
        }
        let code = fields[pos];
        pos += 1;
        let sig_len = fields[pos] as usize;
        pos += 1;
        if pos + sig_len + 1 > fields.len() {
            break;
        }
        let sig = &fields[pos..pos + sig_len];
        pos += sig_len + 1;
        match sig {
            b"s" | b"o" => {
                let Some(val) = read_str(fields, &mut pos) else {
                    break;
                };
                match code {
                    2 => hdr.interface = val,
                    3 => hdr.member = val,
                    7 => hdr.sender = val,
                    _ => {}
                }
            }
            b"u" => {
                let Some(val) = read_u32(fields, &mut pos) else {
                    break;
                };
                if code == 5 {
                    hdr.reply_serial = Some(val);
                }
            }
            b"g" => {
                if pos >= fields.len() {
                    break;
                }
                let g_len = fields[pos] as usize;
                pos += 1 + g_len + 1;
            }
            _ => break,
        }
    }
    hdr
}

pub(crate) fn read_message(stream: &mut UnixStream) -> Option<(ParsedHeader, Vec<u8>)> {
    let mut fixed = [0u8; 16];
    stream.read_exact(&mut fixed).ok()?;
    if fixed[0] != b'l' {
        return None;
    }
    let msg_type = fixed[1];
    let body_len = u32::from_le_bytes(fixed[4..8].try_into().ok()?) as usize;
    let serial = u32::from_le_bytes(fixed[8..12].try_into().ok()?);
    let fields_len = u32::from_le_bytes(fixed[12..16].try_into().ok()?) as usize;
    let padded_fields = align_up(fields_len, 8);
    if padded_fields > 64 * 1024 || body_len > 1024 * 1024 {
        return None;
    }
    let mut rest = vec![0u8; padded_fields + body_len];
    stream.read_exact(&mut rest).ok()?;
    let hdr = parse_header_fields(&rest[..fields_len], msg_type, serial);
    let body = rest[padded_fields..].to_vec();
    Some((hdr, body))
}

pub(crate) fn authenticate(stream: &mut UnixStream) -> bool {
    let uid = unsafe { libc::getuid() }.to_string();
    let uid_hex: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
    let auth = format!("\0AUTH EXTERNAL {uid_hex}\r\n");
    if stream.write_all(auth.as_bytes()).is_err() {
        return false;
    }
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while stream.read_exact(&mut byte).is_ok() {
        line.push(byte[0]);
        if line.ends_with(b"\r\n") {
            break;
        }
        if line.len() > 256 {
            return false;
        }
    }
    if !line.starts_with(b"OK ") {
        return false;
    }
    stream.write_all(b"BEGIN\r\n").is_ok()
}

fn wake_loop(wakeup_fd: i32) {
    if wakeup_fd >= 0 {
        let b = [1u8; 1];
        unsafe {
            libc::write(wakeup_fd, b.as_ptr() as *const libc::c_void, 1);
        }
    }
}

pub fn start(ipc_tx: Sender<IslandIpcEvent>, wakeup_fd: i32) {
    let _ = std::thread::Builder::new()
        .name("island-dbus".into())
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

            // 1. Hello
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

            // 2. RequestName("org.freedesktop.Notifications", DO_NOT_QUEUE = 4)
            let req_serial = next_serial();
            let mut req_body = Vec::new();
            push_str(&mut req_body, "org.freedesktop.Notifications");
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

            let mut next_nid = 1u32;
            while let Some((hdr, body)) = read_message(&mut stream) {
                if hdr.msg_type == DBUS_TYPE_METHOD_RETURN && hdr.reply_serial == Some(req_serial) {
                    let mut pos = 0;
                    if read_u32(&body, &mut pos) != Some(1) {
                        // Another daemon owns the name; switch to passive BecomeMonitor.
                        let mut mon_body = Vec::new();
                        let rule = "interface='org.freedesktop.Notifications'";
                        let mut arr_bytes = Vec::new();
                        push_str(&mut arr_bytes, rule);
                        mon_body.extend_from_slice(&(arr_bytes.len() as u32).to_le_bytes());
                        mon_body.extend_from_slice(&arr_bytes);
                        push_aligned(&mut mon_body, 4);
                        mon_body.extend_from_slice(&0u32.to_le_bytes());
                        let mon = build_msg(
                            DBUS_TYPE_METHOD_CALL,
                            next_serial(),
                            Some("/org/freedesktop/DBus"),
                            Some("org.freedesktop.DBus.Monitoring"),
                            Some("BecomeMonitor"),
                            Some("org.freedesktop.DBus"),
                            None,
                            Some("asu"),
                            &mon_body,
                        );
                        let _ = stream.write_all(&mon);
                    }
                    continue;
                }

                if hdr.msg_type != DBUS_TYPE_METHOD_CALL {
                    continue;
                }

                let dest = (!hdr.sender.is_empty()).then_some(hdr.sender.as_str());
                match hdr.member.as_str() {
                    "Notify" => {
                        if let Some((raw_app, replaces_id, summary, text)) =
                            parse_notify_body(&body)
                        {
                            let nid = if replaces_id > 0 {
                                replaces_id
                            } else {
                                let id = next_nid;
                                next_nid = next_nid.wrapping_add(1).max(1);
                                id
                            };
                            let app = if raw_app.trim().is_empty() {
                                "System".to_string()
                            } else {
                                raw_app.trim().to_string()
                            };
                            let _ = ipc_tx.send(IslandIpcEvent::Notification(NotificationData {
                                app,
                                summary,
                                body: text,
                                timestamp: Instant::now(),
                            }));
                            wake_loop(wakeup_fd);

                            let reply = build_msg(
                                DBUS_TYPE_METHOD_RETURN,
                                next_serial(),
                                None,
                                None,
                                None,
                                dest,
                                Some(hdr.serial),
                                Some("u"),
                                &nid.to_le_bytes(),
                            );
                            let _ = stream.write_all(&reply);
                        }
                    }
                    "GetServerInformation" => {
                        let mut b = Vec::new();
                        push_str(&mut b, "LiquidIsland");
                        push_str(&mut b, "LiquidGlass");
                        push_str(&mut b, "1.0");
                        push_str(&mut b, "1.2");
                        let reply = build_msg(
                            DBUS_TYPE_METHOD_RETURN,
                            next_serial(),
                            None,
                            None,
                            None,
                            dest,
                            Some(hdr.serial),
                            Some("ssss"),
                            &b,
                        );
                        let _ = stream.write_all(&reply);
                    }
                    "GetCapabilities" => {
                        let mut arr = Vec::new();
                        push_str(&mut arr, "body");
                        let mut b = Vec::new();
                        b.extend_from_slice(&(arr.len() as u32).to_le_bytes());
                        b.extend_from_slice(&arr);
                        let reply = build_msg(
                            DBUS_TYPE_METHOD_RETURN,
                            next_serial(),
                            None,
                            None,
                            None,
                            dest,
                            Some(hdr.serial),
                            Some("as"),
                            &b,
                        );
                        let _ = stream.write_all(&reply);
                    }
                    "CloseNotification" => {
                        let mut pos = 0;
                        let nid = read_u32(&body, &mut pos).unwrap_or(0);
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
                        if nid > 0 {
                            let mut sig_b = Vec::new();
                            sig_b.extend_from_slice(&nid.to_le_bytes());
                            sig_b.extend_from_slice(&3u32.to_le_bytes());
                            let sig = build_msg(
                                DBUS_TYPE_SIGNAL,
                                next_serial(),
                                Some("/org/freedesktop/Notifications"),
                                Some("org.freedesktop.Notifications"),
                                Some("NotificationClosed"),
                                None,
                                None,
                                Some("uu"),
                                &sig_b,
                            );
                            let _ = stream.write_all(&sig);
                        }
                    }
                    _ => {}
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unix_session_bus_addresses() {
        assert_eq!(
            parse_unix_bus_address("unix:path=/run/user/1000/bus"),
            Some(BusAddr::Path("/run/user/1000/bus".into()))
        );
        assert_eq!(
            parse_unix_bus_address("unix:abstract=/tmp/dbus-abc,guid=123"),
            Some(BusAddr::Abstract("/tmp/dbus-abc".into()))
        );
        assert_eq!(parse_unix_bus_address("tcp:host=127.0.0.1"), None);
    }

    #[test]
    fn parses_notify_wire_body() {
        let mut b = Vec::new();
        push_str(&mut b, "Spotify");
        push_aligned(&mut b, 4);
        b.extend_from_slice(&42u32.to_le_bytes());
        push_str(&mut b, "spotify");
        push_str(&mut b, "Now Playing");
        push_str(&mut b, "Track Title");
        assert_eq!(
            parse_notify_body(&b),
            Some((
                "Spotify".into(),
                42,
                "Now Playing".into(),
                "Track Title".into(),
            ))
        );
    }
}
