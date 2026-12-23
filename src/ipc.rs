//! Location of the control FIFO: private to the logged-in user.

pub fn fifo_path() -> String {
    let dir = std::env::var("XDG_RUNTIME_DIR")
        .unwrap_or_else(|_| format!("/run/user/{}", unsafe { libc::getuid() }));
    format!("{dir}/atlantis.fifo")
}
