use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn setup() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "atlantis-pins-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        for dirs in ["bin", "user/applications", "system/applications"] {
            fs::create_dir_all(path.join(dirs)).unwrap();
        }
        Self(path)
    }

    fn entry(&self, scope: &str, file: &str, contents: &str) -> PathBuf {
        let path = self.0.join(scope).join("applications").join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents).unwrap();
        path
    }

    fn app(&self, scope: &str, file: &str, name: &str, class: &str) -> PathBuf {
        self.entry(scope,file,&format!(
            "[Desktop Entry]\nType=Application\nName={name}\nExec=/bin/true\nIcon=app\nStartupWMClass={class}\n"
        ))
    }

    fn tool(&self, name: &str, body: &str) {
        let path = self.0.join("bin").join(name);
        fs::write(
            &path,
            format!("#!/bin/sh\nprintf '%s %s\\n' '{name}' \"$*\" >> \"$HOME/calls\"\n{body}\n"),
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn cli(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_atlantis"))
            .env_clear()
            .env("HOME", &self.0)
            .env("PATH", self.0.join("bin"))
            .env("XDG_DATA_HOME", self.0.join("user"))
            .env("XDG_DATA_DIRS", self.0.join("system"))
            .envs(env.iter().copied())
            .arg("dock")
            .args(args)
            .output()
            .unwrap()
    }

    fn saved(&self, args: &[&str]) -> String {
        let out = self.cli(args, &[]);
        assert_eq!(out.status.code(), Some(0), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn config(&self) -> PathBuf {
        self.0.join(".config/atlantis/config.json")
    }

    fn state(&self) -> serde_json::Value {
        serde_json::from_slice(&fs::read(self.config()).unwrap()).unwrap()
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

fn fail(output: &Output, message: &str) {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(message),
        "{output:?}"
    );
}

#[test]
fn distinct_desktop_ids_move_undo_and_unpin_without_removing_legacy_fields() {
    let fixture = Fixture::setup();
    let primary = fixture.config();
    fs::create_dir_all(primary.parent().unwrap()).unwrap();
    fs::write(primary,r#"{"other":"keep","dock":{"style_mode":2,"apps":[{"name":"Legacy","icon":"terminal","command":"foot","custom":9}]}}"#).unwrap();
    fixture.app(
        "system",
        "org.example.A.desktop",
        "Same Display Name",
        "AppA",
    );
    fixture.app(
        "system",
        "org.example.B.desktop",
        "Same Display Name",
        "AppB",
    );
    assert!(fixture
        .saved(&["pin", "org.example.A.desktop"])
        .contains("Pinned"));
    assert!(fixture
        .saved(&["pin", "org.example.B.desktop"])
        .contains("Pinned"));
    let state = fixture.state();
    assert_eq!(state["dock"]["apps"].as_array().unwrap().len(), 3);
    assert_eq!(state["dock"]["apps"][0]["custom"], 9);
    assert_eq!(state["dock"]["apps"][1]["class"], "AppA");
    assert_eq!(state["other"], "keep");

    fail(
        &fixture.cli(&["pin", "org.example.A.desktop"], &[]),
        "already pinned",
    );
    fixture.saved(&["move", "org.example.B.desktop", "1"]);
    assert_eq!(
        fixture.state()["dock"]["apps"][0]["desktop_id"],
        "org.example.B.desktop"
    );
    fixture.saved(&["undo"]);
    assert_eq!(fixture.state()["dock"]["apps"][0]["name"], "Legacy");
    fixture.saved(&["unpin", "org.example.A.desktop"]);
    assert!(!fixture.saved(&["pins"]).contains("org.example.A.desktop"));
    assert!(fixture.saved(&["pins"]).contains("org.example.B.desktop"));
    fixture.saved(&["undo"]);
    assert!(fixture.saved(&["pins"]).contains("org.example.A.desktop"));
    assert_eq!(fixture.state()["dock"]["style_mode"], 2);
}

#[test]
fn user_override_and_hidden_entries_have_xdg_precedence_nested_ids_stay_stable() {
    let fixture = Fixture::setup();
    fixture.app("system", "org.example.A.desktop", "System A", "Sys");
    fixture.app("user", "org.example.A.desktop", "Local A", "Local");
    fixture.app(
        "system",
        "fantastic/Weaver.desktop",
        "Nested Weaver",
        "Weaver",
    );
    fixture.app(
        "system",
        "org.example.Hidden.desktop",
        "System Hidden",
        "Hide",
    );
    fixture.entry(
        "user",
        "org.example.Hidden.desktop",
        "[Desktop Entry]\nHidden=true\n",
    );
    fixture.saved(&["pin", "org.example.A.desktop"]);
    fixture.saved(&["pin", "fantastic-Weaver.desktop"]);
    let listed = fixture.saved(&["pins"]);
    assert!(listed.contains("Local A") && listed.contains("fantastic-Weaver.desktop"));
    assert!(!listed.contains("System A"));
    fail(
        &fixture.cli(&["pin", "org.example.Hidden.desktop"], &[]),
        "No launchable installed app",
    );
    fail(
        &fixture.cli(&["pin", "fantastic/Weaver.desktop"], &[]),
        "not a path",
    );
    assert!(!fixture.saved(&["pins"]).contains("Hidden"));
}

#[test]
fn undo_refuses_a_newer_external_edit_and_invalid_configs_are_kept() {
    let fixture = Fixture::setup();
    fixture.app("system", "org.example.A.desktop", "Installed", "Installed");
    fixture.saved(&["pin", "org.example.A.desktop"]);
    let mut state = fixture.state();
    state["dock"]["apps"][0]["name"] = serde_json::json!("changed manually");
    fs::write(fixture.config(), serde_json::to_vec(&state).unwrap()).unwrap();
    let after = fs::read(fixture.config()).unwrap();
    fail(&fixture.cli(&["undo"], &[]), "newer edit was kept");
    assert_eq!(fs::read(fixture.config()).unwrap(), after);
    fs::write(fixture.config(), "{ broken").unwrap();
    fail(
        &fixture.cli(&["unpin", "org.example.A.desktop"], &[]),
        "Invalid settings JSON",
    );
    assert_eq!(fs::read_to_string(fixture.config()).unwrap(), "{ broken");
}

#[test]
fn generic_open_dispatches_original_desktop_file_to_gio_without_a_shell_reparse() {
    let fixture = Fixture::setup();
    let app = fixture.app("user", "my apps/Studio.desktop", "Studio", "Studio");
    fixture.saved(&["pin", "my apps-Studio.desktop"]);
    fixture.tool(
        "gio",
        r#"test "$1" = launch && printf '%s' "$2" > "$HOME/entry-received""#,
    );
    assert!(fixture
        .saved(&["open", "my apps-Studio.desktop"])
        .contains("accepted the request"));
    assert_eq!(
        fs::read_to_string(fixture.0.join("entry-received")).unwrap(),
        app.to_string_lossy()
    );
    fs::remove_file(app).unwrap();
    fail(
        &fixture.cli(&["open", "my apps-Studio.desktop"], &[]),
        "pinned app is missing",
    );
}

#[test]
fn niri_open_focuses_exact_existing_window_id_and_never_starts_duplicate() {
    let fixture = Fixture::setup();
    fixture.app("system", "org.example.A.desktop", "App A", "StartupA");
    fixture.saved(&["pin", "org.example.A.desktop"]);
    fixture.tool("niri",r#"case "$*" in
        'msg --json windows')
            if [ -e "$HOME/activated" ]; then
                printf '[{"id":41,"app_id":"StartupA","is_focused":true}]'
            else
                printf '[{"id":2,"app_id":"StartupA-Else","is_focused":true},{"id":41,"app_id":"StartupA","is_focused":false}]'
            fi ;;
        'msg action focus-window --id 41') : > "$HOME/activated" ;;
        *) exit 2 ;;
    esac"#);
    fixture.tool("gio", "exit 19");
    let out = fixture.cli(
        &["open", "org.example.A.desktop"],
        &[("NIRI_SOCKET", "synthetic")],
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("Focused the existing window."));
    assert!(fixture.calls().contains("focus-window --id 41") && !fixture.calls().contains("gio"));
}

#[test]
fn sway_focuses_the_matching_x11_class_and_hyprland_uses_validated_exact_addresses() {
    let fixture = Fixture::setup();
    fixture.app("system", "org.example.A.desktop", "App A", "StartupA");
    fixture.saved(&["pin", "org.example.A.desktop"]);
    fixture.tool("swaymsg",r#"case "$*" in
        '-r -t get_tree')
            if [ -e "$HOME/activated" ]; then
                printf '{"nodes":[{"id":52,"focused":true,"window_properties":{"class":"StartupA"}}]}'
            else
                printf '{"nodes":[],"floating_nodes":[{"id":52,"focused":false,"window_properties":{"class":"StartupA"}}]}'
            fi ;;
        '-r [con_id=52] focus') : > "$HOME/activated"; printf '[{"success":true}]' ;;
        *) exit 2 ;;
    esac"#);
    let out = fixture.cli(
        &["open", "org.example.A.desktop"],
        &[("SWAYSOCK", "synthetic")],
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    fixture.tool(
        "hyprctl",
        r#"case "$*" in
        '-j clients') printf '[{"address":"0xcafe","class":"StartupA","mapped":true}]' ;;
        'dispatch hl.dsp.focus({ window = "address:0xcafe" })') printf 'ok' ;;
        '-j activewindow') printf '{"address":"0xcafe"}' ;;
        *) exit 2 ;;
    esac"#,
    );
    let out = fixture.cli(
        &["open", "org.example.A.desktop"],
        &[
            ("HYPRLAND_INSTANCE_SIGNATURE", "synthetic"),
            ("HYPRLAND_CONFIG", "test.lua"),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(!fixture.calls().contains("gio"));
}

#[test]
fn unconfirmed_focus_disconnected_ipc_and_invalid_window_id_do_not_launch_duplicates() {
    let fixture = Fixture::setup();
    fixture.app("system", "org.example.A.desktop", "App A", "StartupA");
    fixture.saved(&["pin", "org.example.A.desktop"]);
    fixture.tool("gio", "exit 19");
    fixture.tool(
        "niri",
        r#"case "$*" in
        'msg --json windows') printf '[{"id":41,"app_id":"StartupA","is_focused":false}]' ;;
        'msg action focus-window --id 41') exit 0 ;;
        *) exit 2 ;;
    esac"#,
    );
    fail(
        &fixture.cli(
            &["open", "org.example.A.desktop"],
            &[("NIRI_SOCKET", "synthetic")],
        ),
        "focus was not confirmed",
    );
    fixture.tool("niri", "exit 3");
    fail(
        &fixture.cli(
            &["open", "org.example.A.desktop"],
            &[("NIRI_SOCKET", "synthetic")],
        ),
        "Could not check open windows",
    );
    fixture.tool(
        "hyprctl",
        r#"printf '[{"address":"invalid-address","class":"StartupA","mapped":true}]'"#,
    );
    fail(
        &fixture.cli(
            &["open", "org.example.A.desktop"],
            &[("HYPRLAND_INSTANCE_SIGNATURE", "synthetic")],
        ),
        "no usable identity",
    );
    assert!(!fixture.calls().contains("gio"));
}

#[test]
fn supported_compositor_with_no_matching_window_launches_once_and_respects_exact_class() {
    let fixture = Fixture::setup();
    fixture.app("system", "org.example.A.desktop", "App A", "StartupA");
    fixture.saved(&["pin", "org.example.A.desktop"]);
    fixture.tool(
        "niri",
        r#"printf '[{"id":12,"app_id":"StartupA-Different","is_focused":true}]'"#,
    );
    fixture.tool("gio", r#"test "$1" = launch"#);
    let out = fixture.cli(
        &["open", "org.example.A.desktop"],
        &[("NIRI_SOCKET", "synthetic")],
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("accepted the request"));
    assert_eq!(
        fixture
            .calls()
            .lines()
            .filter(|line| line.starts_with("gio "))
            .count(),
        1
    );
}
