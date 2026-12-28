//! Read-only diagnostics. The short-lived child isolates the potentially
//! blocking Wayland connection and roundtrip from the public command.
use crate::compositor::{self, CompositorBackend};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::Read,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use wayland_client::{
    globals::{registry_queue_init, GlobalListContents},
    protocol::{wl_registry, wl_seat},
    Connection, Dispatch, QueueHandle, WEnum,
};

const CONFIG_LIMIT: u64 = crate::config_store::LIMIT;
const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Default)]
struct Registry {
    keyboard: bool,
    pointer: bool,
    touch: bool,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Registry {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Registry {
    fn event(
        state: &mut Self,
        _: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            state.keyboard |= caps.contains(wl_seat::Capability::Keyboard);
            state.pointer |= caps.contains(wl_seat::Capability::Pointer);
            state.touch |= caps.contains(wl_seat::Capability::Touch);
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Protocols {
    compositor: u32,
    shm: u32,
    layer_shell: u32,
    outputs: usize,
    seats: usize,
    keyboard: bool,
    pointer: bool,
    touch: bool,
}

#[derive(Serialize, Deserialize)]
enum Probe {
    NoDisplay,
    Connection,
    Registry,
    Protocols(Protocols),
}

pub fn run_probe_child() -> i32 {
    // Do not use a possibly shared inherited descriptor, even if this
    // internal command is entered directly. Open our own Wayland client.
    std::env::remove_var("WAYLAND_SOCKET");
    let report = probe();
    match serde_json::to_writer(std::io::stdout().lock(), &report) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

fn probe() -> Probe {
    if std::env::var_os("WAYLAND_DISPLAY").is_none_or(|s| s.is_empty()) {
        return Probe::NoDisplay;
    }
    let conn = match Connection::connect_to_env() {
        Ok(conn) => conn,
        Err(_) => return Probe::Connection,
    };
    let (globals, mut queue) = match registry_queue_init::<Registry>(&conn) {
        Ok(result) => result,
        Err(_) => return Probe::Registry,
    };
    let list = globals.contents().clone_list();
    let version = |name: &str| {
        list.iter()
            .find(|g| g.interface == name)
            .map_or(0, |g| g.version)
    };
    let outputs = list
        .iter()
        .filter(|g| g.interface == "wl_output" && g.version >= 1)
        .count();
    let mut state = Registry::default();
    let mut seats = Vec::<wl_seat::WlSeat>::new();
    let qh = queue.handle();
    for seat in list
        .iter()
        .filter(|g| g.interface == "wl_seat" && g.version >= 1)
    {
        seats.push(globals.registry().bind(seat.name, 1, &qh, ()));
    }
    if !seats.is_empty() && queue.roundtrip(&mut state).is_err() {
        return Probe::Registry;
    }
    Probe::Protocols(Protocols {
        compositor: version("wl_compositor"),
        shm: version("wl_shm"),
        layer_shell: version("zwlr_layer_shell_v1"),
        outputs,
        seats: seats.len(),
        keyboard: state.keyboard,
        pointer: state.pointer,
        touch: state.touch,
    })
}

fn isolated_probe() -> Result<Probe, &'static str> {
    let exe = std::env::current_exe().map_err(|_| "Cannot find the Atlantis executable.")?;
    let child = Command::new(exe)
        .args(["doctor", "--probe-wayland"])
        .env_remove("WAYLAND_SOCKET")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Cannot start the Wayland diagnostic process.")?;
    wait_for_probe(child, PROBE_TIMEOUT)
}

fn wait_for_probe(mut child: Child, timeout: Duration) -> Result<Probe, &'static str> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                // The child writes one small fixed-schema record, no raw
                // compositor data. A compositor never writes to this pipe.
                let stdout = child.stdout.take().ok_or("Missing diagnostic output.")?;
                return serde_json::from_reader(stdout)
                    .map_err(|_| "The Wayland diagnostic returned unreadable data.");
            }
            Ok(Some(_)) => return Err("The Wayland diagnostic process did not complete."),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(15)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(if result.is_ok() {
                    "Wayland did not respond within 1.5 seconds. Check the session and try again."
                } else {
                    "Cannot wait for the Wayland diagnostic process."
                });
            }
        }
    }
}

fn config_syntax(path: &Path) -> Result<bool, &'static str> {
    // Reject special files before opening them; stay nonblocking and check
    // the opened handle too, in case the path changes after this check.
    match fs::metadata(path) {
        Ok(meta) if !meta.is_file() => return Err("The configuration path is not a regular file."),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err("Cannot read the configuration; check its permissions."),
    }
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err("Cannot read the configuration; check its permissions."),
    };
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Err("The configuration path is not a regular file.");
    }
    let mut bytes = Vec::new();
    file.take(CONFIG_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Cannot read the configuration; check its permissions.")?;
    if bytes.len() as u64 > CONFIG_LIMIT {
        return Err("Configuration exceeds the 1 MiB diagnostic limit.");
    }
    match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(value) if value.is_object() => Ok(true),
        Ok(_) => Err("Configuration must be a JSON object, not a list or scalar."),
        Err(_) => Err("Invalid JSON. Fix the syntax or restore a backup before making changes."),
    }
}

fn helper_available(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|search| {
        std::env::split_paths(&search).any(|dir| {
            fs::metadata(dir.join(name))
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
    })
}

impl Protocols {
    fn required(&self) -> [(&'static str, u32, &'static str); 3] {
        [
                ("Wayland compositor", self.compositor, "wl_compositor was not advertised."),
                ("Shared-memory buffers", self.shm, "wl_shm was not advertised."),
                (
                    "Layer shell",
                    self.layer_shell,
                    "zwlr_layer_shell_v1 was not advertised. Use a compositor that exposes wlr-layer-shell.",
                ),
            ]
    }
}

pub fn run() -> i32 {
    println!("Atlantis doctor — read-only session check");
    let mut failures = 0;

    match isolated_probe() {
        Ok(Probe::Protocols(p)) => {
            for (label, version, fix) in p.required() {
                if version == 0 {
                    failures += 1;
                    println!("  FAIL  {label}: {fix}");
                } else {
                    println!("  OK    {label} (advertised v{version})");
                }
            }
            let mark = if p.outputs == 0 { "WARN" } else { "INFO" };
            println!("  {mark:<5} {} output(s) advertised", p.outputs);
            let mark = if p.keyboard && p.pointer {
                "INFO"
            } else {
                "WARN"
            };
            println!(
                "  {mark:<5} {} seat(s); keyboard: {}, pointer: {}, touch: {} (advertised)",
                p.seats,
                if p.keyboard { "yes" } else { "no" },
                if p.pointer { "yes" } else { "no" },
                if p.touch { "yes" } else { "no" },
            );
        }
        result => {
            failures += 1;
            let message = match result {
                Ok(Probe::NoDisplay) if std::env::var_os("WAYLAND_SOCKET").is_some() => {
                    "Only an inherited WAYLAND_SOCKET is available. Doctor does not reuse it; run with WAYLAND_DISPLAY from a terminal inside the session."
                }
                Ok(Probe::NoDisplay) => "No WAYLAND_DISPLAY. Run from a terminal inside a Linux Wayland session, not a TTY, X11 session, or SSH shell without it.",
                Ok(Probe::Connection) => "Cannot connect to WAYLAND_DISPLAY. For a relative display name, check XDG_RUNTIME_DIR in the session terminal.",
                Ok(Probe::Registry) => "The Wayland connection did not provide a usable registry/seat response.",
                Err(message) => message,
                Ok(Probe::Protocols(_)) => unreachable!(),
            };
            println!("  FAIL  {message}");
        }
    }

    let (backend, bridge) = match compositor::detect() {
        CompositorBackend::Hyprland => ("Hyprland", Some("hyprctl")),
        CompositorBackend::Sway => ("Sway", Some("swaymsg")),
        CompositorBackend::Niri => ("Niri", Some("niri")),
        CompositorBackend::Generic => ("generic", None),
    };
    println!("  INFO  Compositor adapter selected by environment: {backend}");
    if bridge.is_none() {
        println!("  INFO  Generic adapter: compositor-specific workspace controls and running-app dots are unavailable.");
    }
    let show_helper = |label, tool| {
        if helper_available(tool) {
            println!("  INFO  {label}: {tool} found on PATH");
        } else {
            println!("  WARN  {label}: {tool} missing; this feature may be unavailable");
        }
    };
    if let Some(tool) = bridge {
        show_helper("Workspace and running-app integration", tool);
    }
    for (label, tool) in [
        ("Application launching", "gio"),
        ("Volume and audio output", "wpctl"),
        ("Display brightness", "brightnessctl"),
        ("Media playback", "playerctl"),
    ] {
        show_helper(label, tool);
    }
    if std::env::var_os("HOME").is_some_and(|home| Path::new(&home).is_absolute()) {
        let path = crate::atlantis_config_path();
        match config_syntax(&path) {
            Ok(true) => println!("  OK    Config is a valid JSON object: {}", path.display()),
            Ok(false) => println!(
                "  INFO  No user config at {}; the shell uses its built-in defaults.",
                path.display()
            ),
            Err(message) => {
                failures += 1;
                println!("  FAIL  {}: {message}", path.display());
            }
        }
    } else {
        failures += 1;
        println!(
            "  FAIL  HOME must be an absolute path to locate the installed user configuration."
        );
    }
    println!("GPU rendering, compositor IPC, physical devices, permissions and active services were not tested.");
    if failures == 0 {
        println!("No blocking issue found in these checks.");
        0
    } else {
        println!("{failures} issue(s) to fix; no changes made.");
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_requires_compositor_shm_and_layer_shell_but_not_any_optional_output() {
        let mut p = Protocols {
            compositor: 4,
            shm: 1,
            layer_shell: 1,
            outputs: 0,
            seats: 0,
            keyboard: false,
            pointer: false,
            touch: false,
        };
        assert!(p.required().iter().all(|(_, version, _)| *version > 0));
        p.layer_shell = 0;
        assert!(p
            .required()
            .iter()
            .any(|(label, version, hint)| *label == "Layer shell"
                && *version == 0
                && hint.contains("zwlr_layer_shell_v1")));
    }

    #[test]
    fn diagnostic_wait_reaps_a_nonresponsive_child_within_its_budget() {
        let executable = ["/bin/sleep", "/usr/bin/sleep"]
            .iter()
            .find(|exe| Path::new(exe).is_file())
            .expect("sleep command");
        let mut command = Command::new(executable);
        let child = command
            .arg("20")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let started = Instant::now();
        let outcome = wait_for_probe(child, Duration::from_millis(40));
        assert!(matches!(outcome, Err(msg) if msg.contains("did not respond")));
        assert!(started.elapsed() < Duration::from_secs(2));
        // The only child in this test was reaped, not left running or as a zombie.
        let mut status = 0;
        assert_eq!(
            unsafe { libc::waitpid(pid as libc::pid_t, &mut status, libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }
}
