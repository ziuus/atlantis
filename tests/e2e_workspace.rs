use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "atlantis-ws-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
        Self(p)
    }

    fn tool(&self, name: &str, body: &str) {
        let path = self.0.join(name);
        fs::write(
            &path,
            format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$HOME/calls\"\n{body}\n"),
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn cli(&self, env: &[(&str, &str)], n: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_atlantis"))
            .env_clear()
            .env("HOME", &self.0)
            .env("PATH", &self.0)
            .envs(env.iter().copied())
            .args(["workspace", n])
            .output()
            .unwrap()
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.0.join("calls")).unwrap_or_default()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn switch_reports_sways_and_niris_actual_focused_number() {
    let fixture = Fixture::new();
    fixture.tool(
        "swaymsg",
        r#"case "$*" in
        '-r workspace number 3') printf '[{"success":true}]' ;;
        '-r -t get_workspaces') printf '[{"num":5,"focused":false},{"num":3,"focused":true}]' ;;
        *) exit 2 ;;
    esac"#,
    );
    let sway = fixture.cli(&[("SWAYSOCK", "isolated-fake")], "3");
    assert_eq!(sway.status.code(), Some(0), "{:?}", sway);
    assert!(String::from_utf8_lossy(&sway.stdout).contains("Workspace 3 is focused."));
    fixture.tool("niri", r#"case "$*" in
        'msg action focus-workspace 4') ;;
        'msg --json workspaces') printf '[{"idx":2,"id":900,"is_active":true,"is_focused":false},{"idx":4,"id":1289,"is_focused":true}]' ;;
        *) exit 2 ;;
    esac"#);
    let niri = fixture.cli(&[("NIRI_SOCKET", "isolated-fake")], "4");
    assert_eq!(niri.status.code(), Some(0), "{:?}", niri);
    assert!(String::from_utf8_lossy(&niri.stdout).contains("Workspace 4 is focused."));
    assert_eq!(fixture.calls(), "-r workspace number 3\n-r -t get_workspaces\nmsg action focus-workspace 4\nmsg --json workspaces\n");
}

#[test]
fn accepted_action_is_not_confirmation_when_readback_still_differs() {
    let fixture = Fixture::new();
    fixture.tool(
        "hyprctl",
        r#"case "$*" in
        'dispatch workspace 3') printf 'ok\n' ;;
        '-j activeworkspace') printf '{"id":2,"name":"2"}' ;;
        *) exit 2 ;;
    esac"#,
    );
    let out = fixture.cli(&[("HYPRLAND_INSTANCE_SIGNATURE", "isolated-fake")], "3");
    assert_eq!(out.status.code(), Some(1), "{:?}", out);
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("focus on workspace 3 was not confirmed"));
}

#[test]
fn recognizes_hyprland_lua_and_does_not_require_numeric_workspace_name() {
    let fixture = Fixture::new();
    fixture.tool(
        "hyprctl",
        r#"case "$*" in
        'dispatch hl.dsp.focus({ workspace = "3" })') printf 'ok\n' ;;
        '-j activeworkspace') printf '{"id":3,"name":"work"}' ;;
        *) exit 2 ;;
    esac"#,
    );
    let out = fixture.cli(
        &[
            ("HYPRLAND_INSTANCE_SIGNATURE", "isolated-fake"),
            ("HYPRLAND_CONFIG", "test.lua"),
        ],
        "3",
    );
    assert_eq!(out.status.code(), Some(0), "{:?}", out);
    assert!(String::from_utf8_lossy(&out.stdout).contains("Workspace 3 is focused."));
}

#[test]
fn distinguishes_bad_arguments_no_adapter_rejection_and_timeout() {
    let fixture = Fixture::new();
    fixture.tool(
        "swaymsg",
        r#"printf '[{"success":false,"error":"rejected"}]'"#,
    );
    let invalid = fixture.cli(&[("SWAYSOCK", "isolated-fake")], "6");
    let generic = fixture.cli(&[], "2");
    assert_eq!(invalid.status.code(), Some(2));
    assert_eq!(generic.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&generic.stderr).contains("unavailable"));
    assert!(fixture.calls().is_empty());
    let rejected = fixture.cli(&[("SWAYSOCK", "isolated-fake")], "2");
    assert_eq!(rejected.status.code(), Some(1));
    assert!(rejected.stdout.is_empty());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("did not accept"));
    assert_eq!(fixture.calls(), "-r workspace number 2\n");

    fixture.tool("niri", "exec /bin/sleep 20");
    let began = Instant::now();
    let delayed = fixture.cli(&[("NIRI_SOCKET", "isolated-fake")], "2");
    assert_eq!(delayed.status.code(), Some(1));
    assert!(delayed.stdout.is_empty());
    assert!(began.elapsed() < Duration::from_secs(2), "{:?}", delayed);
}

#[test]
fn tries_other_hyprland_dispatch_syntax_only_after_an_explicit_mismatch() {
    let fixture = Fixture::new();
    fixture.tool(
        "hyprctl",
        r#"case "$*" in
        'dispatch workspace 3') printf 'Invalid dispatcher
'; exit 1 ;;
        'dispatch hl.dsp.focus({ workspace = "3" })') printf 'ok
' ;;
        '-j activeworkspace') printf '{"id":3}' ;;
        *) exit 2 ;;
    esac"#,
    );
    let out = fixture.cli(&[("HYPRLAND_INSTANCE_SIGNATURE", "isolated-fake")], "3");
    assert_eq!(out.status.code(), Some(0), "{:?}", out);
    assert_eq!(fixture.calls().lines().count(), 3);

    let fixture = Fixture::new();
    fixture.tool("hyprctl", "printf 'ambiguous reply'; exit 1");
    let out = fixture.cli(&[("HYPRLAND_INSTANCE_SIGNATURE", "isolated-fake")], "3");
    assert_eq!(out.status.code(), Some(1), "{:?}", out);
    assert_eq!(fixture.calls().lines().count(), 1);
}
