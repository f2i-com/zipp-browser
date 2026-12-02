#![cfg_attr(docsrs, feature(doc_cfg))]

//! Event loop, windowing and system integration.
//!
//! ## Feature flags
//!  - `default`: Enables the features listed below.
//!  - `accessibility`: Enables [`accesskit`] accessibility support.
//!  - `hot-reload`: Enables hot-reloading of Dioxus RSX.
//!  - `tracing`: Enables tracing support.

mod application;
mod convert_events;
mod event;
pub mod cache;
pub mod net;
pub mod profile;
#[cfg(feature = "cookies")]
pub mod cookies;
mod window;

#[cfg(feature = "accessibility")]
mod accessibility;

pub use crate::application::{DocumentBuilder, ZippApp};
pub use crate::event::{ShellEvent, ShellProxy};
pub use crate::window::{View, WindowConfig};

#[cfg(feature = "data-uri")]
pub use crate::net::DataUriNetProvider;

#[cfg(all(
    feature = "file_dialog",
    any(
        target_os = "windows",
        target_os = "macos",
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd"
    )
))]
use zipp_dom::traits_src::shell::FileDialogFilter;
use zipp_dom::traits_src::shell::ShellProvider;
use std::sync::Arc;
use winit::cursor::{Cursor, CursorIcon};
use winit::dpi::{LogicalPosition, LogicalSize};
pub use winit::event_loop::{ControlFlow, EventLoop, EventLoopProxy};
pub use winit::window::Window;
use winit::window::{CursorGrabMode, ImeCapabilities, ImeEnableRequest, ImeRequest, ImeRequestData};

#[derive(Default)]
pub struct Config {
    pub stylesheets: Vec<String>,
    pub base_url: Option<String>,
}

/// Build an event loop for the application
pub fn create_default_event_loop() -> EventLoop {
    let mut ev_builder = EventLoop::builder();
    #[cfg(target_os = "android")]
    {
        use winit::platform::android::EventLoopBuilderExtAndroid;
        ev_builder.with_android_app(current_android_app());
    }

    let event_loop = ev_builder.build().unwrap();
    event_loop.set_control_flow(ControlFlow::Wait);

    event_loop
}

#[cfg(target_os = "android")]
static ANDROID_APP: std::sync::OnceLock<android_activity::AndroidApp> = std::sync::OnceLock::new();

#[cfg(target_os = "android")]
#[cfg_attr(docsrs, doc(cfg(target_os = "android")))]
/// Set the current [`AndroidApp`](android_activity::AndroidApp).
pub fn set_android_app(app: android_activity::AndroidApp) {
    ANDROID_APP.set(app).unwrap()
}

#[cfg(target_os = "android")]
#[cfg_attr(docsrs, doc(cfg(target_os = "android")))]
/// Get the current [`AndroidApp`](android_activity::AndroidApp).
/// This will panic if the android activity has not been setup with [`set_android_app`].
pub fn current_android_app() -> android_activity::AndroidApp {
    ANDROID_APP.get().unwrap().clone()
}

/// [`ShellProvider`] implementation backed by a winit [`Window`].
///
/// Delegates redraw requests, cursor changes, window title updates, IME
/// control, clipboard access, and file dialogs to the underlying window.
pub struct WindowShellProvider {
    window: Arc<dyn Window>,
    /// Shared with the window's [`View`]: set by every request that needs the
    /// document restyled and laid out before it is painted again.
    needs_resolve: Arc<std::sync::atomic::AtomicBool>,
    /// Shared with the window's [`View`]: set by any request that changes
    /// pixels on screen (full redraw or paint-only frame update).
    needs_paint: Arc<std::sync::atomic::AtomicBool>,
    /// Shared with the window's [`View`]: true while OS pointer lock is active.
    pointer_locked: Arc<std::sync::atomic::AtomicBool>,
    /// Shared with the window's [`View`]: true while `View::redraw()` is executing
    /// so in-frame requests update `needs_resolve`/`needs_paint` without queuing a
    /// redundant back-to-back OS `RedrawRequested`.
    in_redraw: Arc<std::sync::atomic::AtomicBool>,
}
/// What was last copied in this program: the clipboard where the machine has
/// none of its own.
static COPIED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// What this program last copied.
pub fn clipboard_text() -> String {
    COPIED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Keep this as what was last copied.
pub fn set_clipboard_text(text: String) {
    *COPIED.lock().unwrap_or_else(|e| e.into_inner()) = text;
}

/// Whether a browser's own keys act (F5, Ctrl+R, Ctrl+L, zoom, the layout
/// overlays): not where the page is the whole program.
static BROWSER_KEYS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn browser_keys() -> bool {
    BROWSER_KEYS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Give those keys to the page.
pub fn give_keys_to_page() {
    BROWSER_KEYS.store(false, std::sync::atomic::Ordering::Relaxed);
}

/// Optional embedder log sink (e.g. the browser's embedded Output panel).
static LOG_SINK: std::sync::OnceLock<fn(&str)> = std::sync::OnceLock::new();

/// Register a process-wide sink that receives diagnostic lines emitted by `zipp-shell`.
pub fn set_log_sink(sink: fn(&str)) {
    let _ = LOG_SINK.set(sink);
}

/// Emit a diagnostic line to the registered embedder sink, or `stderr` if none is set.
#[inline]
pub(crate) fn log_line(msg: &str) {
    if let Some(sink) = LOG_SINK.get() {
        sink(msg);
    } else {
        eprintln!("{msg}");
    }
}

impl WindowShellProvider {
    /// Wraps an existing window handle.
    pub fn new(window: Arc<dyn Window>) -> Self {
        Self::with_flags(
            window,
            Arc::new(std::sync::atomic::AtomicBool::new(true)),
            Arc::new(std::sync::atomic::AtomicBool::new(true)),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
    }

    /// Wraps a window handle, sharing the view's resolve, paint, pointer-lock, and redraw flags.
    pub fn with_flags(
        window: Arc<dyn Window>,
        needs_resolve: Arc<std::sync::atomic::AtomicBool>,
        needs_paint: Arc<std::sync::atomic::AtomicBool>,
        pointer_locked: Arc<std::sync::atomic::AtomicBool>,
        in_redraw: Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self { window, needs_resolve, needs_paint, pointer_locked, in_redraw }
    }
}

impl ShellProvider for WindowShellProvider {
    fn request_redraw(&self) {
        self.needs_resolve.store(true, std::sync::atomic::Ordering::Release);
        self.needs_paint.store(true, std::sync::atomic::Ordering::Release);
        if !self.in_redraw.load(std::sync::atomic::Ordering::Acquire) {
            self.window.request_redraw();
        }
    }
    fn request_paint(&self) {
        self.needs_paint.store(true, std::sync::atomic::Ordering::Release);
        if !self.in_redraw.load(std::sync::atomic::Ordering::Acquire) {
            self.window.request_redraw();
        }
    }
    fn request_animation_tick(&self) {
        if !self.in_redraw.load(std::sync::atomic::Ordering::Acquire) {
            self.window.request_redraw();
        }
    }
    fn set_cursor(&self, icon: CursorIcon) {
        self.window.set_cursor(Cursor::Icon(icon));
    }
    fn set_window_title(&self, title: String) {
        let formatted = crate::window::format_window_title(&title);
        self.window.set_title(&formatted);
    }
    fn set_fullscreen(&self, on: bool) {
        self.window.set_fullscreen(on.then_some(winit::monitor::Fullscreen::Borderless(None)));
    }
    fn set_pointer_lock(&self, locked: bool) -> bool {
        if locked {
            let grabbed = self
                .window
                .set_cursor_grab(CursorGrabMode::Locked)
                .or_else(|_| self.window.set_cursor_grab(CursorGrabMode::Confined))
                .is_ok();
            if grabbed {
                self.window.set_cursor_visible(false);
                self.pointer_locked.store(true, std::sync::atomic::Ordering::Release);
                true
            } else {
                self.pointer_locked.store(false, std::sync::atomic::Ordering::Release);
                false
            }
        } else {
            let _ = self.window.set_cursor_grab(CursorGrabMode::None);
            self.window.set_cursor_visible(true);
            self.pointer_locked.store(false, std::sync::atomic::Ordering::Release);
            true
        }
    }
    fn set_ime_enabled(&self, is_enabled: bool) {
        if is_enabled {
            let _ = self.window.request_ime_update(ImeRequest::Enable(
                ImeEnableRequest::new(ImeCapabilities::new(), ImeRequestData::default()).unwrap(),
            ));
        } else {
            let _ = self.window.request_ime_update(ImeRequest::Disable);
        }
    }
    fn set_ime_cursor_area(&self, x: f32, y: f32, width: f32, height: f32) {
        let _ = self.window.request_ime_update(ImeRequest::Update(
            ImeRequestData::default().with_cursor_area(
                LogicalPosition::new(x, y).into(),
                LogicalSize::new(width, height).into(),
            ),
        ));
    }

    #[cfg(all(
        feature = "clipboard",
        any(
            target_os = "windows",
            target_os = "macos",
            target_os = "linux",
            target_os = "dragonfly",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd"
        )
    ))]
    fn get_clipboard_text(&self) -> Result<String, zipp_dom::traits_src::shell::ClipboardError> {
        // The system's where it has one. A machine with no X server has none
        // (a kiosk, a window on ZIPP OS): `new()` fails there, and unwrapping
        // it took Ctrl+V for a crash of the whole desktop.
        if let Ok(text) = arboard::Clipboard::new().and_then(|mut cb| cb.get_text()) {
            return Ok(text);
        }
        Ok(clipboard_text())
    }

    #[cfg(all(
        feature = "clipboard",
        any(
            target_os = "windows",
            target_os = "macos",
            target_os = "linux",
            target_os = "dragonfly",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd"
        )
    ))]
    fn set_clipboard_text(&self, text: String) -> Result<(), zipp_dom::traits_src::shell::ClipboardError> {
        set_clipboard_text(text.clone());
        if let Ok(mut cb) = arboard::Clipboard::new() {
            let _ = cb.set_text(text);
        }
        Ok(())
    }

    #[cfg(all(
        feature = "file_dialog",
        any(
            target_os = "windows",
            target_os = "macos",
            target_os = "linux",
            target_os = "dragonfly",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd"
        )
    ))]
    fn open_file_dialog(
        &self,
        multiple: bool,
        filter: Option<FileDialogFilter>,
    ) -> Vec<std::path::PathBuf> {
        let mut dialog = rfd::FileDialog::new();
        if let Some(FileDialogFilter { name, extensions }) = filter {
            dialog = dialog.add_filter(&name, &extensions);
        }
        let files = if multiple {
            dialog.pick_files()
        } else {
            dialog.pick_file().map(|file| vec![file])
        };
        files.unwrap_or_default()
    }

    #[cfg(all(
        feature = "file_dialog",
        any(
            target_os = "windows",
            target_os = "macos",
            target_os = "linux",
            target_os = "dragonfly",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd"
        )
    ))]
    fn open_folder_dialog(&self) -> Option<std::path::PathBuf> {
        rfd::FileDialog::new().pick_folder()
    }
}
