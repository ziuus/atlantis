//! Cross-compositor 1-shot live backdrop capture via `zwlr_screencopy_manager_v1`.
//!
//! Captures strictly the bounding rectangle behind an opening menu/panel into
//! a `memfd`-backed `wl_shm` buffer and converts it to tightly packed RGBA8.
//! Zero plugins, zero subprocesses, zero PNG encode/decode, and zero idle cost.

use std::os::fd::{AsFd, OwnedFd};
use std::time::{Duration, Instant};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{
    wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool,
};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, Flags},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

#[derive(Default)]
struct CaptureState {
    format: Option<wl_shm::Format>,
    width: u32,
    height: u32,
    stride: u32,
    flags: u32,
    buffer_done: bool,
    ready: bool,
    failed: bool,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for CaptureState {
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

impl Dispatch<wl_output::WlOutput, ()> for CaptureState {
    fn event(
        _: &mut Self,
        _: &wl_output::WlOutput,
        _: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm::WlShm, ()> for CaptureState {
    fn event(
        _: &mut Self,
        _: &wl_shm::WlShm,
        _: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for CaptureState {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for CaptureState {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrScreencopyManagerV1, ()> for CaptureState {
    fn event(
        _: &mut Self,
        _: &ZwlrScreencopyManagerV1,
        _: wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1, ()> for CaptureState {
    fn event(
        state: &mut Self,
        _: &zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format: WEnum::Value(fmt),
                width,
                height,
                stride,
            } => {
                // Prefer standard 32-bit packed formats supported directly by wgpu.
                if state.format.is_none()
                    && matches!(
                        fmt,
                        wl_shm::Format::Argb8888
                            | wl_shm::Format::Xrgb8888
                            | wl_shm::Format::Abgr8888
                            | wl_shm::Format::Xbgr8888
                    )
                {
                    state.format = Some(fmt);
                    state.width = width;
                    state.height = height;
                    state.stride = stride;
                }
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => {
                state.buffer_done = true;
            }
            zwlr_screencopy_frame_v1::Event::Flags {
                flags: WEnum::Value(flags),
            } => {
                state.flags = flags.bits();
            }
            zwlr_screencopy_frame_v1::Event::Ready { .. } => {
                state.ready = true;
            }
            zwlr_screencopy_frame_v1::Event::Failed => {
                state.failed = true;
            }
            _ => {}
        }
    }
}

pub struct LiveBackdrop {
    enabled: bool,
    unavailable: bool,
    conn: Option<Connection>,
}

impl LiveBackdrop {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            unavailable: false,
            conn: None,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if enabled {
            self.unavailable = false;
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled && !self.unavailable
    }

    /// Capture `(x, y, w, h)` from the primary output as packed RGBA8.
    /// Returns `None` if disabled, unsupported by the compositor, or timed out.
    pub fn capture_region(&mut self, x: i32, y: i32, w: u32, h: u32) -> Option<Vec<u8>> {
        if !self.enabled || self.unavailable || w == 0 || h == 0 {
            return None;
        }
        let (mw, mh) = crate::compositor::monitor_size();
        let x0 = x.max(0);
        let y0 = y.max(0);
        let rw = (x + w as i32).min(mw) - x0;
        let rh = (y + h as i32).min(mh) - y0;
        if rw <= 0 || rh <= 0 {
            return None;
        }
        if self.conn.is_none() {
            match Connection::connect_to_env() {
                Ok(c) => self.conn = Some(c),
                Err(_) => {
                    self.unavailable = true;
                    return None;
                }
            }
        }
        let conn = self.conn.as_ref()?;
        let (globals, mut queue) = match registry_queue_init::<CaptureState>(conn) {
            Ok(g) => g,
            Err(_) => {
                self.conn = None;
                return None;
            }
        };
        let qh = queue.handle();
        let manager: ZwlrScreencopyManagerV1 = match globals.bind(&qh, 1..=3, ()) {
            Ok(m) => m,
            Err(err) => {
                // Compositor lacks wlr-screencopy; fall back cleanly to wallpaper.
                log::warn!("live_backdrop disabled (wlr-screencopy unavailable): {err}");
                self.unavailable = true;
                return None;
            }
        };
        let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).ok()?;
        let output: wl_output::WlOutput = globals.bind(&qh, 1..=4, ()).ok()?;

        let mut state = CaptureState::default();
        let frame = manager.capture_output_region(0, &output, x0, y0, rw, rh, &qh, ());

        let deadline = Instant::now() + Duration::from_millis(200);
        while !state.buffer_done && !state.failed {
            if Instant::now() >= deadline {
                frame.destroy();
                output.release();
                manager.destroy();
                return None;
            }
            if queue.roundtrip(&mut state).is_err() {
                frame.destroy();
                output.release();
                manager.destroy();
                self.conn = None;
                return None;
            }
        }
        let fmt = state.format?;
        let bw = state.width;
        let bh = state.height;
        let stride = state.stride as usize;
        let size = stride.checked_mul(bh as usize)?;
        if state.failed || bw == 0 || bh == 0 || size == 0 {
            frame.destroy();
            output.release();
            manager.destroy();
            return None;
        }

        let fd = create_memfd(size)?;
        let pool = shm.create_pool(fd.as_fd(), size as i32, &qh, ());
        let buffer = pool.create_buffer(0, bw as i32, bh as i32, state.stride as i32, fmt, &qh, ());
        frame.copy(&buffer);

        while !state.ready && !state.failed {
            if Instant::now() >= deadline {
                buffer.destroy();
                pool.destroy();
                frame.destroy();
                output.release();
                manager.destroy();
                return None;
            }
            if queue.roundtrip(&mut state).is_err() {
                buffer.destroy();
                pool.destroy();
                frame.destroy();
                output.release();
                manager.destroy();
                self.conn = None;
                return None;
            }
        }

        let out = if state.ready {
            read_and_convert(&fd, bw, bh, stride, fmt, state.flags, w, h, x0 - x, y0 - y)
        } else {
            None
        };

        buffer.destroy();
        pool.destroy();
        frame.destroy();
        output.release();
        manager.destroy();
        let _ = queue.flush();
        out
    }
}

fn create_memfd(size: usize) -> Option<OwnedFd> {
    use std::os::fd::FromRawFd;
    let name = b"atlantis-backdrop\0";
    let raw = unsafe {
        libc::syscall(
            libc::SYS_memfd_create,
            name.as_ptr() as *const libc::c_char,
            libc::MFD_CLOEXEC,
        ) as i32
    };
    if raw < 0 {
        return None;
    }
    let rc = unsafe { libc::ftruncate(raw, size as libc::off_t) };
    if rc != 0 {
        unsafe { libc::close(raw) };
        return None;
    }
    Some(unsafe { OwnedFd::from_raw_fd(raw) })
}

#[allow(clippy::too_many_arguments)]
fn read_and_convert(
    fd: &OwnedFd,
    bw: u32,
    bh: u32,
    stride: usize,
    fmt: wl_shm::Format,
    flags: u32,
    out_w: u32,
    out_h: u32,
    dst_x0: i32,
    dst_y0: i32,
) -> Option<Vec<u8>> {
    use std::os::fd::AsRawFd;
    let map_len = stride.checked_mul(bh as usize)?;
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            map_len,
            libc::PROT_READ,
            libc::MAP_SHARED,
            fd.as_raw_fd(),
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return None;
    }
    let src = unsafe { std::slice::from_raw_parts(ptr as *const u8, map_len) };
    let y_invert = (flags & Flags::YInvert.bits()) != 0;
    let bgra = matches!(fmt, wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888);

    let mut dst = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
    for sy in 0..bh as usize {
        let dy = dst_y0 + sy as i32;
        if dy < 0 || dy >= out_h as i32 {
            continue;
        }
        let src_row = if y_invert {
            (bh as usize - 1 - sy) * stride
        } else {
            sy * stride
        };
        let dst_row = (dy as usize) * (out_w as usize) * 4;
        for sx in 0..bw as usize {
            let dx = dst_x0 + sx as i32;
            if dx < 0 || dx >= out_w as i32 {
                continue;
            }
            let s = src_row + sx * 4;
            let d = dst_row + (dx as usize) * 4;
            if bgra {
                dst[d] = src[s + 2];
                dst[d + 1] = src[s + 1];
                dst[d + 2] = src[s];
                dst[d + 3] = 255;
            } else {
                dst[d] = src[s];
                dst[d + 1] = src[s + 1];
                dst[d + 2] = src[s + 2];
                dst[d + 3] = 255;
            }
        }
    }
    unsafe {
        libc::munmap(ptr, map_len);
    }
    Some(dst)
}
