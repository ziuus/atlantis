//! Draw each surface when the compositor asks for a frame, so motion follows the
//! monitor's refresh rate instead of a timer that drifts against it.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use wayland_client::backend::ObjectId;
use wayland_client::protocol::{wl_callback, wl_surface::WlSurface};
use wayland_client::{Dispatch, Proxy, QueueHandle};

/// Hidden surfaces get no frame callback, so never wait longer than this.
const FALLBACK: Duration = Duration::from_millis(100);

static PENDING: LazyLock<Mutex<HashMap<ObjectId, Instant>>> = LazyLock::new(Default::default);

pub fn waiting(surface: &WlSurface) -> bool {
    PENDING
        .lock()
        .is_ok_and(|p| p.get(&surface.id()).is_some_and(|t| t.elapsed() < FALLBACK))
}

/// Call right before the commit that presents the frame.
pub fn request<D>(surface: &WlSurface, qh: &QueueHandle<D>)
where
    D: Dispatch<wl_callback::WlCallback, WlSurface> + 'static,
{
    surface.frame(qh, surface.clone());
    if let Ok(mut p) = PENDING.lock() {
        p.insert(surface.id(), Instant::now());
    }
}

pub fn done(surface: &WlSurface) {
    if let Ok(mut p) = PENDING.lock() {
        p.remove(&surface.id());
    }
}
