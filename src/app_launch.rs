//! Confirm desktop-entry activation without blocking the Wayland event loop.
#![allow(dead_code)]

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

const LAUNCH_TIMEOUT: Duration = Duration::from_secs(5);
const CHECK_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LaunchError {
    HelperMissing,
    Rejected,
    Unconfirmed,
}

impl LaunchError {
    pub fn message(self) -> &'static str {
        match self {
            Self::HelperMissing => "App launcher unavailable. Install the GLib gio tool.",
            Self::Rejected => "Couldn't open the app. Check that it is installed.",
            Self::Unconfirmed => "Launch not confirmed. Check the app before trying again.",
        }
    }
}

pub struct DesktopLaunch {
    result: Receiver<Result<(), LaunchError>>,
}

impl DesktopLaunch {
    pub fn start(desktop_file: PathBuf) -> Result<Self, LaunchError> {
        let (send, result) = mpsc::channel();
        thread::Builder::new()
            .name("atlantis-app-launch".into())
            .spawn(move || {
                let receipt = request_launch(Path::new("gio"), &desktop_file, LAUNCH_TIMEOUT);
                let _ = send.send(receipt);
            })
            .map_err(|_| LaunchError::Unconfirmed)?;
        Ok(Self { result })
    }

    pub fn poll(&self) -> Option<Result<(), LaunchError>> {
        match self.result.try_recv() {
            Ok(receipt) => Some(receipt),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(LaunchError::Unconfirmed)),
        }
    }
}

pub(crate) fn request_launch(
    helper: &Path,
    desktop_file: &Path,
    timeout: Duration,
) -> Result<(), LaunchError> {
    // Let GIO handle the desktop-entry specification and activation. A zero
    // exit status confirms receipt of the request, not an application's window.
    let mut child = Command::new(helper)
        .arg("launch")
        .arg(desktop_file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                LaunchError::HelperMissing
            } else {
                LaunchError::Unconfirmed
            }
        })?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err(LaunchError::Rejected)
                };
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(CHECK_INTERVAL),
            _ => {
                // This handle belongs only to the short-lived GIO request, not
                // to an app that may already have been activated.
                let _ = child.kill();
                let _ = child.wait();
                return Err(LaunchError::Unconfirmed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let p = std::env::temp_dir().join(format!(
                "atlantis-launch-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn verifies_exit_status_and_missing_helper() {
        let f = Fixture::new();
        let input = f.0.join("Fixture app.desktop");
        assert_eq!(
            request_launch(Path::new("/bin/true"), &input, LAUNCH_TIMEOUT),
            Ok(())
        );
        assert_eq!(
            request_launch(Path::new("/bin/false"), &input, LAUNCH_TIMEOUT),
            Err(LaunchError::Rejected)
        );
        assert_eq!(
            request_launch(&f.0.join("missing-gio"), &input, LAUNCH_TIMEOUT),
            Err(LaunchError::HelperMissing)
        );
    }

    #[test]
    fn unresponsive_helper_is_reaped_and_not_counted() {
        let f = Fixture::new();
        let helper = f.0.join("slow-gio");
        fs::write(&helper, "#!/bin/sh\nexec /bin/sleep 10\n").unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let start = Instant::now();
        assert_eq!(
            request_launch(&helper, &f.0.join("app.desktop"), Duration::from_millis(55)),
            Err(LaunchError::Unconfirmed)
        );
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    #[ignore = "requires the real GIO tool; run in a disposable login environment"]
    fn real_gio_keeps_quoted_and_expanded_desktop_arguments() {
        let f = Fixture::new();
        let helper = f.0.join("record arguments");
        let args_log = f.0.join("arguments");
        fs::write(
            &helper,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n",
                args_log.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let app = f.0.join("fixture application.desktop");
        fs::write(
            &app,
            format!(
                "[Desktop Entry]\nType=Application\nName=Fixture App\nExec=\"{}\" \"quoted argument\" %c %% %U\n",
                helper.display()
            ),
        )
        .unwrap();
        let request = DesktopLaunch::start(app.clone()).unwrap();
        let start = Instant::now();
        loop {
            if let Some(outcome) = request.poll() {
                assert_eq!(outcome, Ok(()));
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(3));
            thread::sleep(CHECK_INTERVAL);
        }
        let expected = "quoted argument\nFixture App\n%\n";
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            if fs::read_to_string(&args_log).ok().as_deref() == Some(expected) {
                break;
            }
            assert!(
                Instant::now() < until,
                "desktop file arguments did not match"
            );
            thread::sleep(CHECK_INTERVAL);
        }
        fs::write(
            &app,
            format!(
                "[Desktop Entry]\nType=Application\nName=Missing App\nExec={}\n",
                f.0.join("absent-executable").display()
            ),
        )
        .unwrap();
        assert_eq!(
            request_launch(Path::new("gio"), &app, LAUNCH_TIMEOUT),
            Err(LaunchError::Rejected)
        );
    }
}
