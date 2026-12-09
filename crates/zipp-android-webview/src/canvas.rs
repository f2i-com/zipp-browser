//! Frames that canvases drew with WebGL (webgl.rs) or WebGPU (webgpu.rs),
//! waiting to become their elements' images (`apply_canvas_frames`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

/// A frame read back from a canvas: its element's `data-flid`, size, RGBA, and
/// alpha/orientation flags so TinySkia avoids double-premultiplying WebGL pixels.
pub(crate) struct Frame {
    pub flid: u32,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub is_opaque: bool,
    pub is_premultiplied: bool,
    pub flip_y: bool,
}

/// A frame a canvas is showing: its size, pixels, and compositing flags.
#[derive(Clone)]
pub(crate) struct Shown {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
    pub is_opaque: bool,
    pub is_premultiplied: bool,
    pub flip_y: bool,
}

thread_local! {
    static FRAMES: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
    /// What each canvas of the page is showing, by `data-flid`. A re-render
    /// rebuilds the body, canvases included, and their new nodes get these
    /// back; otherwise a page that changes its DOM every frame (an FPS
    /// readout) would never show its canvas.
    static SHOWN: RefCell<HashMap<u32, Shown>> = RefCell::new(HashMap::new());
}

/// A canvas's newest frame (replacing one it presented earlier).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn push_frame(frame: Frame) {
    FRAMES.with(|f| {
        let mut frames = f.borrow_mut();
        frames.retain(|old| old.flid != frame.flid);
        frames.push(frame);
    });
}

/// The frames presented since the last call, now what their canvases show.
pub(crate) fn take_frames() -> Vec<(u32, Shown)> {
    let frames = FRAMES.with(|f| std::mem::take(&mut *f.borrow_mut()));
    SHOWN.with(|s| {
        let mut shown = s.borrow_mut();
        frames
            .into_iter()
            .map(|f| {
                let frame = Shown {
                    width: f.width,
                    height: f.height,
                    rgba: Arc::new(f.rgba),
                    is_opaque: f.is_opaque,
                    is_premultiplied: f.is_premultiplied,
                    flip_y: f.flip_y,
                };
                shown.insert(f.flid, frame.clone());
                (f.flid, frame)
            })
            .collect()
    })
}

/// Every frame the page's canvases are showing.
pub(crate) fn shown_frames() -> Vec<(u32, Shown)> {
    SHOWN.with(|s| s.borrow().iter().map(|(&flid, frame)| (flid, frame.clone())).collect())
}

/// A new page: clear both pending and shown canvas frames on this thread.
pub(crate) fn forget_shown() {
    FRAMES.with(|f| f.borrow_mut().clear());
    SHOWN.with(|s| s.borrow_mut().clear());
}
