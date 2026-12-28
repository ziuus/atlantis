//! Workspace status is based only on compositor readback, never a clicked tile.
//! These short, bounded helpers do not wait on IPC on the drawing thread.
#![allow(dead_code)]
use crate::compositor::CompositorBackend;
use serde_json::Value;
use std::{
    io::{ErrorKind, Read},
    os::fd::AsRawFd,
    process::{Child, ChildStdout, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

const SAMPLE_EVERY: Duration = Duration::from_secs(1);
const RETRY_EVERY: Duration = Duration::from_secs(4);
const TOOL_TIMEOUT: Duration = Duration::from_millis(650);
const MAX_REPLY: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum View {
    Unsupported,
    Checking,
    Unavailable,
    Ready(Option<i32>),
}

impl View {
    pub fn ready(self) -> bool {
        matches!(self, Self::Ready(_))
    }

    pub fn active_slot(self) -> Option<usize> {
        match self {
            Self::Ready(Some(id @ 1..=5)) => Some(id as usize),
            _ => None,
        }
    }

    pub fn overview_hint(self) -> Option<&'static str> {
        match self {
            Self::Unsupported => Some("Workspace controls unavailable"),
            Self::Checking => Some("Reading workspaces"),
            Self::Unavailable => Some("Workspace status unavailable"),
            Self::Ready(_) => None,
        }
    }
}

fn active_workspace(backend: CompositorBackend, data: &[u8]) -> Option<Option<i32>> {
    let json: Value = serde_json::from_slice(data).ok()?;
    let number = |value: &Value| value.as_i64().and_then(|v| i32::try_from(v).ok());
    match backend {
        CompositorBackend::Hyprland => {
            let id = number(json.get("id")?)?;
            Some((id > 0).then_some(id))
        }
        CompositorBackend::Sway | CompositorBackend::Niri => {
            let (focus, id) = if backend == CompositorBackend::Sway {
                ("focused", "num")
            } else {
                ("is_focused", "idx")
            };
            let list = json.as_array()?;
            if list.is_empty() {
                return Some(None);
            }
            if !list
                .iter()
                .all(|entry| entry.get(focus).and_then(Value::as_bool).is_some())
            {
                return None;
            }
            let mut focused = list.iter().filter(|entry| entry[focus] == true);
            let Some(entry) = focused.next() else {
                return Some(None);
            };
            if focused.next().is_some() {
                return None;
            }
            let id = number(entry.get(id)?)?;
            Some((id > 0).then_some(id))
        }
        CompositorBackend::Generic => None,
    }
}

fn query(backend: CompositorBackend) -> Option<Command> {
    let (exe, args): (&str, &[&str]) = match backend {
        CompositorBackend::Hyprland => ("hyprctl", &["-j", "activeworkspace"]),
        CompositorBackend::Sway => ("swaymsg", &["-r", "-t", "get_workspaces"]),
        CompositorBackend::Niri => ("niri", &["msg", "--json", "workspaces"]),
        CompositorBackend::Generic => return None,
    };
    let mut cmd = Command::new(exe);
    cmd.args(args);
    Some(cmd)
}

fn switch(backend: CompositorBackend, target: usize, hypr_lua: bool) -> Option<Command> {
    if !(1..=5).contains(&target) {
        return None;
    }
    let target = target.to_string();
    let mut cmd = match backend {
        CompositorBackend::Hyprland => Command::new("hyprctl"),
        CompositorBackend::Sway => Command::new("swaymsg"),
        CompositorBackend::Niri => Command::new("niri"),
        CompositorBackend::Generic => return None,
    };
    match backend {
        CompositorBackend::Hyprland if hypr_lua => {
            cmd.args([
                "dispatch",
                &format!(r#"hl.dsp.focus({{ workspace = "{target}" }})"#),
            ]);
        }
        CompositorBackend::Hyprland => {
            cmd.args(["dispatch", "workspace", &target]);
        }
        CompositorBackend::Sway => {
            cmd.args(["-r", "workspace", "number", &target]);
        }
        CompositorBackend::Niri => {
            cmd.args(["msg", "action", "focus-workspace", &target]);
        }
        CompositorBackend::Generic => unreachable!(),
    }
    Some(cmd)
}

pub(crate) fn accepted(backend: CompositorBackend, data: &[u8]) -> bool {
    match backend {
        CompositorBackend::Hyprland => data.trim_ascii().eq_ignore_ascii_case(b"ok"),
        CompositorBackend::Sway => {
            serde_json::from_slice::<Vec<Value>>(data).is_ok_and(|reports| {
                !reports.is_empty() && reports.iter().all(|report| report["success"] == true)
            })
        }
        // The actual child exit status is checked separately; the CLI
        // reports action errors as failed exits. All successful switches
        // still require a fresh state query before the UI changes.
        CompositorBackend::Niri => true,
        CompositorBackend::Generic => false,
    }
}

pub(crate) fn explicit_hypr_dispatch_mismatch(data: &[u8]) -> bool {
    let readable = String::from_utf8_lossy(data);
    let text = readable.trim_start().to_ascii_lowercase();
    text.starts_with("unknown")
        || text.starts_with("invalid dispatcher")
        || text.starts_with("error: invalid dispatcher")
        || text.starts_with("error: unknown")
}

struct Probe {
    child: Option<Child>,
    stdout: Option<ChildStdout>,
    data: Vec<u8>,
    by: Instant,
}

impl Probe {
    fn start(mut command: Command) -> std::io::Result<Self> {
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut probe = Self {
            child: Some(child),
            stdout: None,
            data: Vec::new(),
            by: Instant::now() + TOOL_TIMEOUT,
        };
        let stdout = probe
            .child
            .as_mut()
            .and_then(|child| child.stdout.take())
            .ok_or(std::io::ErrorKind::BrokenPipe)?;
        let fd = stdout.as_raw_fd();
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        probe.stdout = Some(stdout);
        Ok(probe)
    }

    fn advance(&mut self, now: Instant) -> Option<Result<(ExitStatus, Vec<u8>), ()>> {
        if let Some(pipe) = &mut self.stdout {
            let mut buf = [0; 4096];
            loop {
                match pipe.read(&mut buf) {
                    Ok(0) => {
                        self.stdout = None;
                        break;
                    }
                    Ok(n) if self.data.len() + n <= MAX_REPLY => {
                        self.data.extend_from_slice(&buf[..n])
                    }
                    Ok(_) => return Some(Err(())),
                    Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                    Err(err) if err.kind() == ErrorKind::Interrupted && now < self.by => break,
                    Err(_) => return Some(Err(())),
                }
            }
        }
        match self.child.as_mut()?.try_wait() {
            Ok(Some(status)) => {
                self.child = None;
                // A child can complete just after the first nonblocking
                // read, leaving buffered output that hasn't been collected.
                if let Some(pipe) = &mut self.stdout {
                    let mut tail = Vec::new();
                    match pipe
                        .take((MAX_REPLY + 1 - self.data.len()) as u64)
                        .read_to_end(&mut tail)
                    {
                        Ok(_) => {}
                        Err(err) if err.kind() == ErrorKind::WouldBlock => {}
                        Err(_) => return Some(Err(())),
                    }
                    if self.data.len() + tail.len() > MAX_REPLY {
                        return Some(Err(()));
                    }
                    self.data.extend_from_slice(&tail);
                }
                Some(Ok((status, std::mem::take(&mut self.data))))
            }
            Ok(None) if now < self.by => None,
            _ => Some(Err(())),
        }
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = child.kill();
                // A failed helper can't delay the compositor loop on wait.
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Job {
    Read,
    Switch { target: usize, alternate: bool },
}

pub struct WorkspaceControl {
    backend: CompositorBackend,
    hypr_lua: bool,
    next: Instant,
    inflight: Option<(Job, Probe)>,
    pub view: View,
}

impl WorkspaceControl {
    pub fn new(backend: CompositorBackend) -> Self {
        Self {
            backend,
            hypr_lua: std::env::var("HYPRLAND_CONFIG").is_ok_and(|p| p.ends_with(".lua")),
            next: Instant::now(),
            inflight: None,
            view: if backend == CompositorBackend::Generic {
                View::Unsupported
            } else {
                View::Checking
            },
        }
    }

    pub fn invalidate(&mut self) {
        if self.view.ready() {
            let event_delay = Instant::now() + Duration::from_millis(100);
            self.next = self.next.min(event_delay);
        }
    }

    pub fn pending(&self) -> bool {
        self.inflight.is_some()
    }

    // Returns true only for a failed user-initiated switch.
    pub fn update(&mut self, visible: bool) -> bool {
        let now = Instant::now();
        let mut action_finished = false;
        let mut action_failed = false;
        if let Some((job, probe)) = &mut self.inflight {
            let Some(result) = probe.advance(now) else {
                return false;
            };
            let job = *job;
            self.inflight = None;
            let reply = result.ok();
            let data = reply
                .as_ref()
                .and_then(|(status, data)| status.success().then_some(data.as_slice()));
            match job {
                Job::Switch { target, alternate } => {
                    let accepted = data.is_some_and(|out| accepted(self.backend, out));
                    if !accepted
                        && !alternate
                        && self.backend == CompositorBackend::Hyprland
                        && reply
                            .as_ref()
                            .is_some_and(|(_, out)| explicit_hypr_dispatch_mismatch(out))
                    {
                        if let Some(probe) = switch(self.backend, target, !self.hypr_lua)
                            .and_then(|cmd| Probe::start(cmd).ok())
                        {
                            self.inflight = Some((
                                Job::Switch {
                                    target,
                                    alternate: true,
                                },
                                probe,
                            ));
                            return false;
                        }
                    }
                    self.next = now;
                    action_finished = true;
                    action_failed = !accepted;
                }
                Job::Read => {
                    let observation = data.and_then(|d| active_workspace(self.backend, d));
                    self.view = observation.map_or(View::Unavailable, View::Ready);
                    self.next = now
                        + if observation.is_some() {
                            SAMPLE_EVERY
                        } else {
                            RETRY_EVERY
                        };
                }
            }
        }
        if (visible || action_finished) && self.inflight.is_none() && now >= self.next {
            if let Some(cmd) = query(self.backend) {
                match Probe::start(cmd) {
                    Ok(probe) => self.inflight = Some((Job::Read, probe)),
                    Err(_) => {
                        self.view = View::Unavailable;
                        self.next = now + RETRY_EVERY;
                    }
                }
            }
        }
        action_failed
    }

    /// Return an error only when this was an eligible click but the helper
    /// could not be started. Keep one switching action outstanding.
    pub fn request(&mut self, target: usize) -> Result<(), ()> {
        if !self.view.ready()
            || self.view.active_slot() == Some(target)
            || self
                .inflight
                .as_ref()
                .is_some_and(|(job, _)| matches!(job, Job::Switch { .. }))
        {
            return Ok(());
        }
        let Some(cmd) = switch(self.backend, target, self.hypr_lua) else {
            return Ok(());
        };
        self.inflight = None; // replace a read so click stays responsive
        self.inflight = Some((
            Job::Switch {
                target,
                alternate: false,
            },
            Probe::start(cmd).map_err(|_| ())?,
        ));
        Ok(())
    }
}

pub(crate) fn helper_reply(cmd: Command) -> Option<(ExitStatus, Vec<u8>)> {
    let mut probe = Probe::start(cmd).ok()?;
    loop {
        if let Some(outcome) = probe.advance(Instant::now()) {
            let (status, data) = outcome.ok()?;
            return Some((status, data));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn run_cli(target: usize) -> i32 {
    let backend = crate::compositor::detect();
    let hypr_lua = std::env::var("HYPRLAND_CONFIG").is_ok_and(|p| p.ends_with(".lua"));
    let Some(command) = switch(backend, target, hypr_lua) else {
        eprintln!("Workspace commands are unavailable for this compositor. Run atlantis doctor.");
        return 1;
    };
    let reply = helper_reply(command);
    let accepted_reply = |r: &(ExitStatus, Vec<u8>)| r.0.success() && accepted(backend, &r.1);
    let accepted_request = reply.as_ref().is_some_and(accepted_reply)
        || (backend == CompositorBackend::Hyprland
            && reply
                .as_ref()
                .is_some_and(|(_, out)| explicit_hypr_dispatch_mismatch(out))
            && switch(backend, target, !hypr_lua)
                .and_then(helper_reply)
                .as_ref()
                .is_some_and(accepted_reply));
    if !accepted_request {
        eprintln!("The compositor did not accept the workspace request.");
        return 1;
    }
    let focused = query(backend)
        .and_then(helper_reply)
        .and_then(|(status, data)| status.success().then_some(data))
        .and_then(|d| active_workspace(backend, &d).flatten());
    if focused == Some(target as i32) {
        println!("Workspace {target} is focused.");
        0
    } else {
        eprintln!("Workspace request accepted, but focus on workspace {target} was not confirmed.");
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_focus_or_with_named_and_high_workspaces_no_fake_first_or_last_tile_highlight() {
        use CompositorBackend::{Hyprland, Niri, Sway};
        for (backend, data, expected) in [
            (Hyprland, br#"{"id":8}"#.as_slice(), Some(8)),
            (Hyprland, br#"{"id":-99,"name":"special:scratch"}"#, None),
            (Sway, br#"[{"num":-1,"focused":true}]"#, None),
            (
                Niri,
                br#"[{"idx":1,"is_focused":false},{"idx":10,"is_focused":true}]"#,
                Some(10),
            ),
            (Sway, br#"[{"num":1,"focused":false}]"#, None),
        ] {
            let observation = active_workspace(backend, data);
            assert_eq!(observation, Some(expected));
            assert_eq!(View::Ready(expected).active_slot(), None);
        }
        assert_eq!(View::Ready(Some(3)).active_slot(), Some(3));
        assert!(!View::Unavailable.ready());
        assert!(!View::Unsupported.ready());
    }

    #[test]
    fn malformed_and_ambiguous_responses_are_unknown_not_workspace_one() {
        assert_eq!(
            active_workspace(CompositorBackend::Hyprland, br#"{"id":"1"}"#),
            None
        );
        assert_eq!(
            active_workspace(CompositorBackend::Sway, br#"[{"num":1}]"#),
            None
        );
        assert_eq!(
            active_workspace(
                CompositorBackend::Sway,
                br#"[{"num":1,"focused":true},{"num":2,"focused":true}]"#
            ),
            None
        );
        assert_eq!(
            active_workspace(CompositorBackend::Niri, br#"[{"id":1,"is_focused":true}]"#),
            None
        );
        assert_eq!(active_workspace(CompositorBackend::Generic, b"[]"), None);
    }
}
