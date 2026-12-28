//! Test the built CLI against a small, isolated Wayland registry fixture.
//! This is not a compositor or rendering test; it serves registry and seat
//! events only, over a unique temporary Unix socket.
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "atlantis-doc-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir(root.join("bin")).unwrap();
        Self(root)
    }

    fn doctor(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_atlantis"));
        cmd.arg("doctor")
            .env_clear()
            .env("HOME", &self.0)
            .env("PATH", self.0.join("bin"))
            .env("XDG_RUNTIME_DIR", &self.0);
        cmd
    }

    fn listener(&self) -> UnixListener {
        UnixListener::bind(self.0.join("wayland-doctor")).unwrap()
    }

    fn display(&self) -> Command {
        let mut cmd = self.doctor();
        cmd.env("WAYLAND_DISPLAY", "wayland-doctor");
        cmd
    }

    fn config(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.0.join(".config").join(name).join("config.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents).unwrap();
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn event(stream: &mut UnixStream, id: u32, opcode: u32, words: &[u32]) -> io::Result<()> {
    let length = 8 + 4 * words.len() as u32;
    stream.write_all(&id.to_ne_bytes())?;
    stream.write_all(&(length << 16 | opcode).to_ne_bytes())?;
    words
        .iter()
        .try_for_each(|word| stream.write_all(&word.to_ne_bytes()))
}

fn global(
    stream: &mut UnixStream,
    registry: u32,
    name: u32,
    iface: &str,
    version: u32,
) -> io::Result<()> {
    let mut bytes = iface.as_bytes().to_vec();
    bytes.push(0);
    let size = bytes.len() as u32;
    bytes.resize(bytes.len().div_ceil(4) * 4, 0);
    let mut words = vec![name, size];
    words.extend(
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|ch| u32::from_ne_bytes(*ch)),
    );
    words.push(version);
    event(stream, registry, 0, &words)
}

fn registry(listener: UnixListener, layer_shell: bool) -> thread::JoinHandle<io::Result<()>> {
    thread::spawn(move || {
        listener.set_nonblocking(true)?;
        let deadline = Instant::now() + Duration::from_secs(4);
        let (mut stream, _) = loop {
            match listener.accept() {
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                response => break response?,
            }
        };
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(4)))?;
        loop {
            let mut hdr = [0; 8];
            match stream.read_exact(&mut hdr) {
                Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                other => other?,
            }
            let id = u32::from_ne_bytes(hdr[..4].try_into().unwrap());
            let op = u32::from_ne_bytes(hdr[4..].try_into().unwrap());
            let mut payload = vec![0; (op >> 16) as usize - 8];
            stream.read_exact(&mut payload)?;
            let new_id = u32::from_ne_bytes(payload[payload.len() - 4..].try_into().unwrap());
            match (id, op & 0xffff) {
                (1, 1) => {
                    global(&mut stream, new_id, 1, "wl_compositor", 4)?;
                    global(&mut stream, new_id, 2, "wl_shm", 1)?;
                    global(&mut stream, new_id, 3, "wl_output", 2)?;
                    global(&mut stream, new_id, 4, "wl_seat", 1)?;
                    if layer_shell {
                        global(&mut stream, new_id, 5, "zwlr_layer_shell_v1", 4)?;
                    }
                }
                (1, 0) => {
                    event(&mut stream, new_id, 0, &[0])?; // wl_callback.done
                    event(&mut stream, 1, 1, &[new_id])?; // wl_display.delete_id
                }
                _ => {
                    // The only globally bound object is wl_seat.
                    assert_eq!(u32::from_ne_bytes(payload[..4].try_into().unwrap()), 4);
                    event(&mut stream, new_id, 0, &[7])?; // keyboard + pointer + touch
                }
            }
        }
    })
}

fn fake_helper(path: &Path) {
    // No diagnostics may run a helper, including executables found in PATH.
    fs::write(path, "#!/bin/sh\n: > \"$HOME/helper-was-started\"\n").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn recognizes_working_registry_seat_legacy_config_and_missing_helpers_without_mutation() {
    let fixture = Fixture::new();
    let server = registry(fixture.listener(), true);
    let config = fixture.config("liquid-glass", r#"{"private_value": "do-not-print"}"#);
    fake_helper(&fixture.0.join("bin/gio"));
    fake_helper(&fixture.0.join("bin/hyprctl"));
    let output = fixture
        .display()
        .env("HYPRLAND_INSTANCE_SIGNATURE", "test-only")
        .output()
        .unwrap();
    server.join().unwrap().unwrap();
    let report = text(&output);
    assert_eq!(output.status.code(), Some(0), "{report}");
    for expected in [
        "Layer shell (advertised v4)",
        "1 output(s) advertised",
        "1 seat(s); keyboard: yes, pointer: yes, touch: yes",
        "selected by environment: Hyprland",
        "hyprctl found on PATH",
        "gio found on PATH",
        "wpctl missing",
        "Config is a valid JSON object",
        ".config/liquid-glass/config.json",
        "GPU rendering, compositor IPC, physical devices, permissions and active services were not tested.",
    ] {
        assert!(report.contains(expected), "{expected}: {report}");
    }
    assert!(!report.contains("do-not-print"));
    assert_eq!(
        fs::read_to_string(config).unwrap(),
        r#"{"private_value": "do-not-print"}"#
    );
    assert!(!fixture.0.join(".config/atlantis").exists());
    assert!(!fixture.0.join("helper-was-started").exists());
}

#[test]
fn missing_layer_shell_fails_without_claiming_generic_workspace_support() {
    let fixture = Fixture::new();
    let server = registry(fixture.listener(), false);
    let output = fixture.display().output().unwrap();
    server.join().unwrap().unwrap();
    let report = text(&output);
    assert_eq!(output.status.code(), Some(1), "{report}");
    assert!(
        report.contains("zwlr_layer_shell_v1 was not advertised"),
        "{report}"
    );
    assert!(report.contains("Generic adapter: compositor-specific workspace controls"));
    assert!(report.contains("the shell uses its built-in defaults"));
    assert!(!fixture.0.join(".config").exists());
}

#[test]
fn invalid_primary_config_is_not_hidden_by_valid_legacy_config_or_changed() {
    let fixture = Fixture::new();
    let server = registry(fixture.listener(), true);
    let primary = fixture.config("atlantis", "{ broken");
    let legacy = fixture.config("liquid-glass", "{}");
    let output = fixture.display().output().unwrap();
    server.join().unwrap().unwrap();
    let report = text(&output);
    assert_eq!(output.status.code(), Some(1));
    assert!(report.contains("Invalid JSON"), "{report}");
    assert!(
        !report.contains("Config is a valid JSON object"),
        "{report}"
    );
    assert_eq!(fs::read_to_string(primary).unwrap(), "{ broken");
    assert_eq!(fs::read_to_string(legacy).unwrap(), "{}");
}

#[test]
fn nonresponsive_wayland_endpoint_returns_without_waiting_for_server() {
    let fixture = Fixture::new();
    let _listener = fixture.listener(); // listens, but does not accept or answer.
    let start = Instant::now();
    let output = fixture.display().output().unwrap();
    let report = text(&output);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        report.contains("did not respond within 1.5 seconds"),
        "{report}"
    );
    assert!(start.elapsed() < Duration::from_secs(4), "{report}");
}

#[test]
fn distinguishes_no_display_inherited_descriptor_and_missing_named_socket() {
    let fixture = Fixture::new();
    for (output, expected) in [
        (fixture.doctor().output().unwrap(), "No WAYLAND_DISPLAY"),
        (
            fixture
                .doctor()
                .env("WAYLAND_SOCKET", "99999")
                .output()
                .unwrap(),
            "Doctor does not reuse it",
        ),
        (
            fixture.display().output().unwrap(),
            "Cannot connect to WAYLAND_DISPLAY",
        ),
    ] {
        let report = text(&output);
        assert_eq!(output.status.code(), Some(1), "{report}");
        assert!(report.contains(expected), "{report}");
    }
}

#[test]
fn checks_named_config_and_helpers_offline_without_starting_or_writing() {
    let fixture = Fixture::new();
    let legacy = fixture.config("liquid-glass", r#"{"synthetic":"do-not-print"}"#);
    fake_helper(&fixture.0.join("bin/gio"));
    let report = text(&fixture.doctor().output().unwrap());
    assert!(report.contains("No WAYLAND_DISPLAY"), "{report}");
    assert!(report.contains("gio found on PATH"), "{report}");
    assert!(report.contains("wpctl missing"), "{report}");
    assert!(report.contains("Config is a valid JSON object"), "{report}");
    assert!(
        report.contains(".config/liquid-glass/config.json"),
        "{report}"
    );
    assert!(!report.contains("do-not-print"), "{report}");
    assert!(!fixture.0.join(".config/atlantis").exists());

    let primary = fixture.config("atlantis", "{ broken");
    let report = text(&fixture.doctor().output().unwrap());
    assert!(report.contains("Invalid JSON"), "{report}");
    assert!(
        !report.contains("Config is a valid JSON object"),
        "{report}"
    );
    assert_eq!(fs::read_to_string(primary).unwrap(), "{ broken");
    assert_eq!(
        fs::read_to_string(legacy).unwrap(),
        r#"{"synthetic":"do-not-print"}"#
    );
    assert!(!fixture.0.join("helper-was-started").exists());
}

#[test]
fn treats_an_existing_nonregular_config_as_a_blocker_without_reading_it() {
    let fixture = Fixture::new();
    let path = fixture.0.join(".config/atlantis/config.json");
    fs::create_dir_all(&path).unwrap();
    let out = fixture.doctor().output().unwrap();
    let report = text(&out);
    assert_eq!(out.status.code(), Some(1), "{report}");
    assert!(report.contains("not a regular file"), "{report}");
    assert!(path.is_dir());
}
