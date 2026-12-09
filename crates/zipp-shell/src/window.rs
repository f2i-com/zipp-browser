//! Per-window state and event handling.
//!
//! [`View`] owns a document, a renderer, and a winit window. It processes
//! winit events (keyboard, pointer, scroll, resize, etc.) and drives the
//! render loop.

use crate::WindowShellProvider;
use crate::convert_events::{
    button_source_to_dom, color_scheme_to_theme, pointer_source_to_dom,
    pointer_source_to_dom_details, theme_to_color_scheme, winit_ime_to_dom,
    winit_key_event_to_dom, winit_modifiers_to_kbt_modifiers,
};
use crate::event::{ShellProxy, create_waker};
use anyrender::WindowRenderer;
use zipp_dom::Document;
use zipp_renderer::{
    CanvasDamage, compute_canvas_damage, compute_scroll_blit_band, paint_scene,
    paint_scene_from_nodes,
};
use zipp_renderer::tinyskia::CachedFramePresenter;
use zipp_dom::traits_src::events::{
    PointerEvent, PointerId, WheelDelta, WheelEvent, MouseEventButton,
    MouseEventButtons, PointerCoords, PointerDetails, UiEvent,
};
use zipp_dom::traits_src::navigation::NavigationOptions;
use zipp_dom::traits_src::shell::Viewport;
use winit::dpi::{LogicalPosition, PhysicalInsets, PhysicalPosition};
use winit::keyboard::PhysicalKey;

use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Waker;
use std::time::Instant;
use winit::event::{ButtonSource, ElementState, MouseButton};
use winit::event_loop::ActiveEventLoop;
use winit::window::{CursorGrabMode, Theme, WindowAttributes, WindowId};
use winit::{event::Modifiers, event::WindowEvent, keyboard::KeyCode, window::Window};

#[cfg(feature = "accessibility")]
use crate::accessibility::AccessibilityState;

pub struct WindowConfig<Rend: WindowRenderer> {
    doc: Box<dyn Document>,
    attributes: WindowAttributes,
    renderer: Rend,
}

impl<Rend: WindowRenderer> WindowConfig<Rend> {
    pub fn new(doc: Box<dyn Document>, renderer: Rend) -> Self {
        Self::with_attributes(doc, renderer, WindowAttributes::default())
    }

    /// A window that opens at `size` (logical pixels) rather than the
    /// platform's default — 800x600 on Windows.
    pub fn with_size(doc: Box<dyn Document>, renderer: Rend, size: (u32, u32)) -> Self {
        let attributes = WindowAttributes::default()
            .with_surface_size(winit::dpi::LogicalSize::new(size.0, size.1));
        Self::with_attributes(doc, renderer, attributes)
    }

    pub fn with_attributes(
        doc: Box<dyn Document>,
        renderer: Rend,
        attributes: WindowAttributes,
    ) -> Self {
        WindowConfig {
            doc,
            attributes,
            renderer,
        }
    }
}

pub struct View<Rend: WindowRenderer> {
    pub doc: Box<dyn Document>,

    pub renderer: Rend,
    pub waker: Option<Waker>,

    pub proxy: ShellProxy,
    pub window: Arc<dyn Window>,

    /// The state of the keyboard modifiers (ctrl, shift, etc). Winit/Tao don't track these for us so we
    /// need to store them in order to have access to them when processing keypress events
    pub theme_override: Option<Theme>,
    pub keyboard_modifiers: Modifiers,
    pub buttons: MouseEventButtons,
    pub pointer_pos: PhysicalPosition<f64>,
    /// Previous logical pointer position (for unlocked `movementX`/`movementY` deltas).
    last_pointer_logical: Option<(f32, f32)>,
    /// Shared with [`WindowShellProvider`]: true while OS pointer lock is active.
    pub pointer_locked: Arc<AtomicBool>,
    /// Shared with [`WindowShellProvider`]: true while `redraw()` is running.
    pub in_redraw: Arc<AtomicBool>,
    /// Whether this OS window currently has input focus.
    pub is_focused: bool,
    pub animation_timer: Option<Instant>,
    pub is_visible: bool,
    pub safe_area_insets: PhysicalInsets<u32>,
    /// Whether the next redraw must restyle and lay out the document first.
    /// Set by every redraw request except a paint-only one (see `redraw`).
    pub needs_resolve: Arc<AtomicBool>,
    /// Whether the next redraw must re-rasterize the scene. Cleared after
    /// painting so pure OS move/expose `WM_PAINT` events can blit the cached
    /// framebuffer in under a millisecond.
    pub needs_paint: Arc<AtomicBool>,
    /// When the page's next animation frame is due, while it wants frames.
    pub next_animation_frame: Option<Instant>,
    /// Whether the scheduled `next_animation_frame` requires a full Stylo/Taffy
    /// resolve (e.g. active CSS animations) rather than a paint-only frame.
    pub next_frame_needs_resolve: bool,
    /// Last painted viewport scroll offset (for verifying canvas-only partial repaints
    /// and vertical scroll-blit deltas).
    last_viewport_scroll: (f64, f64),
    /// Cached vertical scroll-blit band, invalidated whenever layout/style resolves
    /// or the document/viewport changes.
    cached_scroll_band: Option<CachedScrollBand>,
    /// Latest coalesced pointer move waiting to be flushed (collapses high-Hz mouse bursts).
    pending_pointer_move: Option<PointerEvent>,
    /// Coalesced wheel scroll delta waiting to be flushed before paint/interaction.
    pending_wheel: Option<WheelEvent>,
    /// True when `flush_pending_input` delivered queued pointer/wheel input during
    /// `redraw()` so `about_to_wait()` still runs document tasks (e.g. React
    /// `IntersectionObserver` commits triggered by scrolling).
    had_input_since_tasks: bool,

    #[cfg(feature = "accessibility")]
    /// Accessibility adapter for `accesskit`.
    pub accessibility: AccessibilityState,

    // Calling request_redraw within a WindowEvent doesn't work on iOS. So on iOS we track the state
    // with a boolean and call request_redraw in about_to_wait
    //
    // See https://github.com/rust-windowing/winit/issues/3406
    #[cfg(target_os = "ios")]
    pub ios_request_redraw: std::cell::Cell<bool>,
}

#[derive(Clone, Copy)]
struct CachedScrollBand {
    width: u32,
    height: u32,
    scale_bits: u64,
    band: Option<(u32, u32)>,
}

pub(crate) fn format_window_title(title: &str) -> String {
    if crate::profile::is_incognito() {
        if title.is_empty() {
            "[Incognito] Zipp Browser".to_string()
        } else {
            format!("[Incognito] {title}")
        }
    } else {
        title.to_string()
    }
}

impl<Rend: WindowRenderer + CachedFramePresenter> View<Rend> 
where
    for<'a> Rend::ScenePainter<'a>: zipp_renderer::tinyskia::BlurLayer,
{
    pub fn init(
        config: WindowConfig<Rend>,
        event_loop: &dyn ActiveEventLoop,
        proxy: &ShellProxy,
    ) -> Self {
        // We create window as invisble and then later make window visible
        // after AccessKit has initialised to avoid AccessKit panics
        let is_visible = config.attributes.visible;
        let attrs = config.attributes.with_visible(false);

        let winit_window: Arc<dyn Window> = Arc::from(event_loop.create_window(attrs).unwrap());
        #[cfg(feature = "accessibility")]
        let accessibility = AccessibilityState::new(&*winit_window, proxy.clone());

        if is_visible {
            winit_window.set_visible(true);
        }

        // Create viewport (subtract safe-area insets on boot, matching SurfaceResized)
        let size = winit_window.surface_size();
        let scale = winit_window.scale_factor() as f32;
        let safe_area_insets = winit_window.safe_area();
        let theme = winit_window.theme().unwrap_or(Theme::Light);
        let color_scheme = theme_to_color_scheme(theme);
        let view_w = size.width.saturating_sub(safe_area_insets.left + safe_area_insets.right);
        let view_h = size.height.saturating_sub(safe_area_insets.top + safe_area_insets.bottom);
        let viewport = Viewport::new(view_w, view_h, scale, color_scheme);

        // Create shell provider
        let needs_resolve = Arc::new(AtomicBool::new(true));
        let needs_paint = Arc::new(AtomicBool::new(true));
        let pointer_locked = Arc::new(AtomicBool::new(false));
        let in_redraw = Arc::new(AtomicBool::new(false));
        let shell_provider = WindowShellProvider::with_flags(
            winit_window.clone(),
            needs_resolve.clone(),
            needs_paint.clone(),
            pointer_locked.clone(),
            in_redraw.clone(),
        );

        let mut doc = config.doc;
        let mut inner = doc.inner_mut();
        inner.set_viewport(viewport);
        inner.set_shell_provider(Arc::new(shell_provider));
        let has_focused_input = inner
            .get_focussed_node_id()
            .and_then(|id| inner.get_node(id))
            .and_then(|n| n.element_data())
            .is_some_and(|el| el.text_input_data().is_some());
        inner.shell_provider.set_ime_enabled(has_focused_input);

        // If the document title is set prior to the window being created then it will
        // have been sent to a dummy ShellProvider and won't get picked up.
        // So we look for it here and set it if present.
        let title = inner.find_title_node().map(|node| node.text_content());
        if let Some(title) = title {
            let formatted = format_window_title(title.trim());
            winit_window.set_title(&formatted);
        } else if crate::profile::is_incognito() {
            winit_window.set_title("[Incognito] Zipp Browser");
        }

        drop(inner);

        Self {
            renderer: config.renderer,
            waker: None,
            animation_timer: None,
            keyboard_modifiers: Default::default(),
            proxy: proxy.clone(),
            window: winit_window.clone(),
            doc,
            theme_override: None,
            buttons: MouseEventButtons::None,
            safe_area_insets,
            needs_resolve,
            needs_paint,
            next_animation_frame: None,
            next_frame_needs_resolve: false,
            last_viewport_scroll: (f64::NAN, f64::NAN),
            cached_scroll_band: None,
            pending_pointer_move: None,
            pending_wheel: None,
            had_input_since_tasks: false,
            pointer_pos: Default::default(),
            last_pointer_logical: None,
            pointer_locked,
            in_redraw,
            is_focused: winit_window.has_focus(),
            is_visible: winit_window.is_visible().unwrap_or(true),
            #[cfg(feature = "accessibility")]
            accessibility,

            #[cfg(target_os = "ios")]
            ios_request_redraw: std::cell::Cell::new(false),
        }
    }

    pub fn replace_document(&mut self, new_doc: Box<dyn Document>, retain_scroll_position: bool) {
        if self.pointer_locked.swap(false, Ordering::AcqRel) {
            let _ = self.window.set_cursor_grab(CursorGrabMode::None);
            self.window.set_cursor_visible(true);
            self.pending_pointer_move = None;
        }
        let inner = self.doc.inner();
        let scroll = inner.viewport_scroll();
        let viewport = inner.viewport().clone();
        let shell_provider = inner.shell_provider.clone();
        drop(inner);

        self.doc = new_doc;

        let mut inner = self.doc.inner_mut();
        inner.set_viewport(viewport);
        inner.set_shell_provider(shell_provider);
        let has_focused_input = inner
            .get_focussed_node_id()
            .and_then(|id| inner.get_node(id))
            .and_then(|n| n.element_data())
            .is_some_and(|el| el.text_input_data().is_some());
        inner.shell_provider.set_ime_enabled(has_focused_input);
        // The new document set its title while it was parsed, before it had this
        // window's shell provider -- so, as in `init`, find it and set it here, or
        // the window keeps the first page's title for good.
        let title = inner.find_title_node().map(|node| node.text_content());
        drop(inner);
        let formatted = format_window_title(title.as_deref().map(str::trim).unwrap_or_default());
        self.window.set_title(&formatted);

        self.last_viewport_scroll = (f64::NAN, f64::NAN);
        self.cached_scroll_band = None;
        self.poll();
        self.request_redraw();

        if retain_scroll_position {
            self.doc.inner_mut().set_viewport_scroll(scroll);
        }
    }

    #[inline]
    pub fn is_pointer_locked(&self) -> bool {
        self.pointer_locked.load(Ordering::Acquire)
    }

    /// Release OS cursor lock, show the cursor, and inform the active document.
    pub fn release_pointer_lock(&mut self) {
        if self.pointer_locked.swap(false, Ordering::AcqRel) {
            let _ = self.window.set_cursor_grab(CursorGrabMode::None);
            self.window.set_cursor_visible(true);
            self.pending_pointer_move = None;
            self.last_pointer_logical = None;
            self.doc.handle_ui_event(UiEvent::PointerLockLost);
            self.request_redraw();
        }
    }

    /// Accumulate raw OS mouse motion deltas (`DeviceEvent::PointerMotion`) while
    /// pointer lock is active so camera look stays smooth across high-Hz mice.
    pub fn handle_raw_pointer_motion(&mut self, dx: f64, dy: f64) {
        self.last_pointer_logical = None;
        let dx = if dx.is_finite() { dx as f32 } else { 0.0 };
        let dy = if dy.is_finite() { dy as f32 } else { 0.0 };
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        if let Some(prev) = self.pending_pointer_move.as_mut() {
            prev.movement_x += dx;
            prev.movement_y += dy;
            prev.buttons = self.buttons;
            prev.mods = winit_modifiers_to_kbt_modifiers(self.keyboard_modifiers.state());
        } else {
            self.pending_pointer_move = Some(PointerEvent {
                id: PointerId::Mouse,
                is_primary: true,
                coords: self.pointer_coords(self.pointer_pos),
                button: Default::default(),
                buttons: self.buttons,
                mods: winit_modifiers_to_kbt_modifiers(self.keyboard_modifiers.state()),
                details: PointerDetails::default(),
                movement_x: dx,
                movement_y: dy,
            });
        }
    }

    #[inline]
    pub fn theme_override(&self) -> Option<Theme> {
        self.theme_override
    }

    #[inline]
    pub fn current_theme(&self) -> Theme {
        color_scheme_to_theme(self.doc.inner().viewport().color_scheme)
    }

    pub fn set_theme_override(&mut self, theme: Option<Theme>) {
        self.theme_override = theme;
        let theme = theme.or(self.window.theme()).unwrap_or(Theme::Light);
        self.with_viewport(|v| v.color_scheme = theme_to_color_scheme(theme));
    }

    pub fn downcast_doc_mut<T: 'static>(&mut self) -> &mut T {
        (&mut *self.doc as &mut dyn Any)
            .downcast_mut::<T>()
            .unwrap()
    }

    #[inline]
    pub fn current_animation_time(&mut self) -> f64 {
        match &self.animation_timer {
            Some(start) => Instant::now().duration_since(*start).as_secs_f64(),
            None => {
                self.animation_timer = Some(Instant::now());
                0.0
            }
        }
    }
}

// `paint_scene` needs a painter that can blur (`filter: blur()`), which is a
// capability beyond `PaintScene`.
impl<Rend: WindowRenderer + CachedFramePresenter> View<Rend>
where
    for<'a> Rend::ScenePainter<'a>: zipp_renderer::tinyskia::BlurLayer,
{
    pub fn resume(&mut self) {
        let window_id = self.window_id();
        let animation_time = self.current_animation_time();

        let mut inner = self.doc.inner_mut();

        // Resolve dom
        inner.resolve(animation_time);

        // Resume renderer (include physical safe-area insets to match `with_viewport` and `Resized`)
        let (width, height) = inner.viewport().window_size;
        let scale = inner.viewport().scale_f64();
        let full_w = width + self.safe_area_insets.left + self.safe_area_insets.right;
        let full_h = height + self.safe_area_insets.top + self.safe_area_insets.bottom;
        self.renderer
            .resume(Arc::new(self.window.clone()), full_w, full_h);
        if !self.renderer.is_active() {
            crate::log_line("[shell] Renderer failed to resume");
            return;
        }

        // Render
        let insets = self.safe_area_insets.to_logical(scale);
        self.renderer.render(|scene| {
            paint_scene(scene, &inner, scale, width, height, insets.left, insets.top)
        });
        self.needs_resolve.store(false, Ordering::Release);
        self.needs_paint.store(false, Ordering::Release);

        // Set waker
        self.waker = Some(create_waker(&self.proxy, window_id));
    }

    pub fn suspend(&mut self) {
        self.waker = None;
        self.renderer.suspend();
    }

    pub fn poll(&mut self) -> bool {
        if let Some(waker) = &self.waker {
            let cx = std::task::Context::from_waker(waker);
            if self.doc.poll(Some(cx)) {
                #[cfg(feature = "accessibility")]
                {
                    let inner = self.doc.inner();
                    if inner.has_changes() {
                        self.accessibility.update_tree(&inner);
                    }
                }

                self.request_redraw();
                return true;
            }
        }

        false
    }

    #[inline]
    pub fn request_redraw(&self) {
        self.needs_resolve.store(true, Ordering::Release);
        self.needs_paint.store(true, Ordering::Release);
        if self.renderer.is_active() {
            self.window.request_redraw();
            #[cfg(target_os = "ios")]
            self.ios_request_redraw.set(true);
        }
    }

    /// Ask for a repaint without forcing a full Stylo/Taffy layout resolve.
    #[inline]
    pub fn request_paint_only(&self) {
        self.needs_paint.store(true, Ordering::Release);
        if self.renderer.is_active() {
            self.window.request_redraw();
            #[cfg(target_os = "ios")]
            self.ios_request_redraw.set(true);
        }
    }

    /// Wake the window for a paced animation tick WITHOUT setting `needs_paint`,
    /// so pure `<canvas>` frames qualify for desktop partial-damage repaints and
    /// no-op ticks hit zero-copy `present_cached()`.
    #[inline]
    pub fn request_animation_tick(&self) {
        if self.renderer.is_active() {
            self.window.request_redraw();
            #[cfg(target_os = "ios")]
            self.ios_request_redraw.set(true);
        }
    }

    /// Flush any coalesced high-frequency pointer moves or wheel deltas into the document.
    /// Returns `true` if any queued input was delivered.
    pub fn flush_pending_input(&mut self) -> bool {
        let mut flushed = false;
        if let Some(ev) = self.pending_pointer_move.take() {
            self.doc.handle_ui_event(UiEvent::PointerMove(ev));
            flushed = true;
        }
        if let Some(ev) = self.pending_wheel.take() {
            self.doc.handle_ui_event(UiEvent::Wheel(ev));
            self.request_paint_only();
            flushed = true;
        }
        if flushed {
            self.had_input_since_tasks = true;
        }
        flushed
    }

    /// Take whether queued pointer/wheel input was flushed since the last task pass.
    pub fn take_had_input_since_tasks(&mut self) -> bool {
        std::mem::replace(&mut self.had_input_since_tasks, false)
    }

    pub fn redraw(&mut self) {
        struct RedrawGuard(Arc<AtomicBool>);
        impl Drop for RedrawGuard {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        self.in_redraw.store(true, Ordering::Release);
        let _redraw_guard = RedrawGuard(self.in_redraw.clone());
        let pre_input_paint_req = self.needs_paint.swap(false, Ordering::AcqRel);
        let had_pointer_move = self.pending_pointer_move.is_some();
        let had_wheel_input = self.pending_wheel.is_some();
        self.flush_pending_input();
        #[cfg(target_os = "ios")]
        self.ios_request_redraw.set(false);
        let animation_time = self.current_animation_time();
        let is_visible = self.is_visible;

        // Capture any paint requests raised during input flush (wheel scroll,
        // pointer hover/active repaint) or prior to input (video frames, resize).
        let input_paint_req = self.needs_paint.swap(false, Ordering::AcqRel);
        let external_paint_req = pre_input_paint_req || input_paint_req;
        let non_scroll_paint_req = pre_input_paint_req || (input_paint_req && !had_wheel_input);

        // A page drawing frame by frame (a WebGL canvas) gets its next frame
        // when one is due, about every 16ms, whatever else asked for this
        // redraw. Its new pictures need only a repaint; a DOM change it made
        // asks for a full redraw itself.
        const FRAME: std::time::Duration = std::time::Duration::from_millis(16);
        let now = Instant::now();
        let animating = match self.next_animation_frame {
            Some(due) if now < due => true,
            _ => {
                let wants_more = self.doc.animation_frame();
                self.next_animation_frame = wants_more.then(|| now + FRAME);
                wants_more
            }
        };
        let anim_paint_req = self.needs_paint.swap(false, Ordering::AcqRel);

        let mut inner = self.doc.inner_mut();
        // Restyle and lay out only when something asked for it, or when CSS
        // animations / animating subdocuments need style ticks. Pure `<canvas>`
        // or scroll-fling animations skip full Stylo+Taffy resolve and only repaint.
        let need_resolve = self.needs_resolve.swap(false, Ordering::AcqRel) || inner.needs_style_resolve();
        let mut stepped_scroll = false;
        if need_resolve {
            inner.resolve(animation_time);
            self.cached_scroll_band = None;
        } else {
            stepped_scroll = inner.step_scroll_animation();
        }
        let dirty_canvases = inner.take_dirty_canvas_nodes();
        let need_paint = external_paint_req
            || anim_paint_req
            || need_resolve
            || stepped_scroll
            || !dirty_canvases.is_empty();

        let (width, height) = inner.viewport().window_size;
        let scale = inner.viewport().scale_f64();
        let scroll = inner.viewport_scroll();
        let scroll_pair = (scroll.x, scroll.y);
        let needs_style_anim = inner.needs_style_resolve();
        let is_animating = inner.is_animating();
        let is_blocked = inner.has_pending_critical_resources();
        let insets = self.safe_area_insets.to_logical(scale);

        if !is_blocked && is_visible {
            let pure_canvas_update = !external_paint_req
                && !anim_paint_req
                && !need_resolve
                && !stepped_scroll
                && !dirty_canvases.is_empty()
                && scroll_pair == self.last_viewport_scroll;
            if !need_paint && self.renderer.present_cached() {
                // Fast cached framebuffer blit for OS expose / window-move repaints.
            } else if pure_canvas_update {
                let presented = match compute_canvas_damage(
                    &inner,
                    &dirty_canvases,
                    scale,
                    width,
                    height,
                    insets.left,
                    insets.top,
                ) {
                    CanvasDamage::Offscreen => self.renderer.present_cached(),
                    CanvasDamage::OpaqueRect(x0, y0, x1, y1) => self.renderer.render_damage(
                        (x0, y0, x1, y1),
                        true,
                        |scene| {
                            paint_scene_from_nodes(
                                scene,
                                &inner,
                                scale,
                                width,
                                height,
                                insets.left,
                                insets.top,
                                &dirty_canvases,
                            )
                        },
                    ),
                    CanvasDamage::Rect(x0, y0, x1, y1) => self.renderer.render_damage(
                        (x0, y0, x1, y1),
                        false,
                        |scene| {
                            paint_scene(scene, &inner, scale, width, height, insets.left, insets.top)
                        },
                    ),
                    CanvasDamage::Full => false,
                };
                if !presented {
                    self.renderer.render(|scene| {
                        paint_scene(scene, &inner, scale, width, height, insets.left, insets.top)
                    });
                }
                self.last_viewport_scroll = scroll_pair;
            } else {
                let mut scroll_blitted = false;
                let pure_vertical_scroll = !non_scroll_paint_req
                    && !had_pointer_move
                    && !anim_paint_req
                    && !need_resolve
                    && dirty_canvases.is_empty()
                    && self.last_viewport_scroll.0.is_finite()
                    && self.last_viewport_scroll.1.is_finite()
                    && (scroll_pair.0 - self.last_viewport_scroll.0).abs() < 1e-6
                    && (scroll_pair.1 - self.last_viewport_scroll.1).abs() > 1e-6;
                if pure_vertical_scroll {
                    let prev_y_px = self.last_viewport_scroll.1 * scale;
                    let cur_y_px = scroll_pair.1 * scale;
                    // Only shift cached pixels on integer device-pixel scroll positions
                    // so subpixel glyph hinting never accumulates drift.
                    if (prev_y_px - prev_y_px.round()).abs() < 0.02
                        && (cur_y_px - cur_y_px.round()).abs() < 0.02
                    {
                        let dy_px = (cur_y_px.round() - prev_y_px.round()) as i32;
                        let scale_bits = scale.to_bits();
                        let band = match self.cached_scroll_band {
                            Some(c)
                                if c.width == width
                                    && c.height == height
                                    && c.scale_bits == scale_bits =>
                            {
                                c.band
                            }
                            _ => {
                                let computed = compute_scroll_blit_band(
                                    &inner,
                                    scale,
                                    width,
                                    height,
                                    insets.left,
                                    insets.top,
                                );
                                self.cached_scroll_band = Some(CachedScrollBand {
                                    width,
                                    height,
                                    scale_bits,
                                    band: computed,
                                });
                                computed
                            }
                        };
                        if let Some((band_top, band_bot)) = band {
                            scroll_blitted = self.renderer.render_scroll_blit_y(
                                band_top,
                                band_bot,
                                dy_px,
                                |scene| {
                                    paint_scene(
                                        scene,
                                        &inner,
                                        scale,
                                        width,
                                        height,
                                        insets.left,
                                        insets.top,
                                    )
                                },
                            );
                        }
                    }
                }
                if !scroll_blitted {
                    self.renderer.render(|scene| {
                        paint_scene(scene, &inner, scale, width, height, insets.left, insets.top)
                    });
                }
                self.last_viewport_scroll = scroll_pair;
            }
        }

        drop(inner);

        // Pace continuous CSS/canvas/scroll-fling animation frames at ~60fps via
        // `about_to_wait` (`ControlFlow::WaitUntil`) instead of firing immediate
        // back-to-back redraws at 100% CPU.
        if !is_blocked && is_visible && is_animating {
            let due = now + FRAME;
            self.next_animation_frame = Some(self.next_animation_frame.map_or(due, |prev| prev.min(due)));
            if needs_style_anim {
                self.next_frame_needs_resolve = true;
            }
        } else if !animating {
            self.next_animation_frame = None;
            self.next_frame_needs_resolve = false;
        }
    }

    #[inline]
    pub fn pointer_coords(&self, position: PhysicalPosition<f64>) -> PointerCoords {
        let inner = self.doc.inner();
        let scale = inner.viewport().scale_f64();
        let LogicalPosition::<f32> {
            x: screen_x,
            y: screen_y,
        } = position.to_logical(scale);
        let viewport_scroll_offset = inner.viewport_scroll();
        let client_x = screen_x - (self.safe_area_insets.left as f64 / scale) as f32;
        let client_y = screen_y - (self.safe_area_insets.top as f64 / scale) as f32;
        let page_x = client_x + viewport_scroll_offset.x as f32;
        let page_y = client_y + viewport_scroll_offset.y as f32;

        PointerCoords {
            screen_x,
            screen_y,
            client_x,
            client_y,
            page_x,
            page_y,
        }
    }

    #[inline]
    pub fn window_id(&self) -> WindowId {
        self.window.id()
    }

    #[inline]
    pub fn with_viewport(&mut self, cb: impl FnOnce(&mut Viewport)) {
        let mut inner = self.doc.inner_mut();
        let mut viewport = inner.viewport_mut();
        cb(&mut viewport);
        let (width, height) = viewport.window_size;
        drop(viewport);
        drop(inner);
        if width > 0 && height > 0 {
            let insets = self.safe_area_insets;
            self.cached_scroll_band = None;
            self.last_viewport_scroll = (f64::NAN, f64::NAN);
            self.renderer.set_size(
                width + insets.left + insets.right,
                height + insets.top + insets.bottom,
            );
            self.request_redraw();
        }
    }

    #[cfg(feature = "accessibility")]
    pub fn build_accessibility_tree(&mut self) {
        let inner = self.doc.inner();
        self.accessibility.update_tree(&inner);
    }

    /// Ask the embedder to go `back`, `forward` or `reload`: a navigation to
    /// `zipp-nav:<command>`, the same request the browser toolbar's buttons
    /// make. An embedder without history simply has nothing to do with it.
    fn navigate_command(&self, command: &str) {
        let Ok(url) = url::Url::parse(&format!("zipp-nav:{command}")) else {
            return;
        };
        let inner = self.doc.inner();
        let options = NavigationOptions::new(url, "application/x-zipp-shortcut".to_string(), inner.id());
        let provider = inner.navigation_provider.clone();
        drop(inner);
        provider.navigate_to(options);
    }

    pub fn handle_winit_event(&mut self, event: WindowEvent) {
        // Update accessibility focus and window size state in response to a Winit WindowEvent
        #[cfg(feature = "accessibility")]
        self.accessibility
            .process_window_event(&*self.window, &event);

        match event {
            WindowEvent::Destroyed => {}
            WindowEvent::ActivationTokenDone { .. } => {},
            WindowEvent::CloseRequested => {
                // Currently handled at the level above in application.rs
            }
            WindowEvent::RedrawRequested => {
                self.redraw();
            }
            WindowEvent::Moved(_) => {}
            WindowEvent::Occluded(is_occluded) => {
                self.is_visible = !is_occluded;
                if self.is_visible {
                    self.request_redraw();
                }
            },
            WindowEvent::SurfaceResized(physical_size) => {
                self.safe_area_insets = self.window.safe_area();
                let insets = self.safe_area_insets;
                let width = physical_size.width.saturating_sub(insets.left + insets.right);
                let height = physical_size.height.saturating_sub(insets.top + insets.bottom);
                let unchanged = self.doc.inner().viewport().window_size == (width, height);
                if !unchanged {
                    self.with_viewport(|v| v.window_size = (width, height));
                } else if width > 0 && height > 0 {
                    // 0°<->180° / 90°<->270° rotation keeps viewport dimensions equal,
                    // but still requires renderer surface/cache invalidation.
                    self.renderer.set_size(
                        width + insets.left + insets.right,
                        height + insets.top + insets.bottom,
                    );
                    self.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.with_viewport(|v| v.set_hidpi_scale(scale_factor as f32));
                self.request_redraw();
            }
            WindowEvent::ThemeChanged(theme) => {
                let color_scheme = theme_to_color_scheme(self.theme_override.unwrap_or(theme));
                let mut inner = self.doc.inner_mut();
                inner.viewport_mut().color_scheme = color_scheme;
                drop(inner);
                self.request_redraw();
            }
            WindowEvent::Ime(ime_event) => {
                self.doc.handle_ui_event(UiEvent::Ime(winit_ime_to_dom(ime_event)));
                self.request_redraw();
            },
            WindowEvent::ModifiersChanged(new_state) => {
                // Store new keyboard modifier (ctrl, shift, etc) state for later use
                self.keyboard_modifiers = new_state;
            }
            WindowEvent::KeyboardInput { event, .. } => {

                if let PhysicalKey::Code(key_code) = event.physical_key && event.state.is_pressed() {
                        // Escape exits active OS Pointer Lock (matching Chrome/Firefox:
                        // consumes the unlock Escape so the game detects unlock via
                        // `pointerlockchange` without double-toggling pause).
                        if key_code == KeyCode::Escape && self.is_pointer_locked() {
                            self.release_pointer_lock();
                            return;
                        }
                        let ctrl = self.keyboard_modifiers.state().control_key();
                        let meta = self.keyboard_modifiers.state().meta_key();
                        let alt = self.keyboard_modifiers.state().alt_key();
                        let shift = self.keyboard_modifiers.state().shift_key();
                        // A kiosk's or an app's page is the whole program:
                        // the keys of a browser around it are its own (Ctrl+R
                        // in vim, in a terminal on ZIPP OS, reloaded the
                        // desktop and every window with it). Also suppress
                        // browser shortcuts (like Ctrl+W crouch+forward!) while
                        // pointer lock is active in a game.
                        let browser = crate::browser_keys() && !self.is_pointer_locked();

                        // History, reload and cache clear, as in any browser.
                        // Consumed here: the page does not also see them.
                        let command = match key_code {
                            KeyCode::ArrowLeft if browser && alt => Some("back"),
                            KeyCode::ArrowRight if browser && alt => Some("forward"),
                            KeyCode::Home if browser && alt => Some("home"),
                            KeyCode::BrowserHome if browser => Some("home"),
                            KeyCode::BrowserBack if browser => Some("back"),
                            KeyCode::BrowserForward if browser => Some("forward"),
                            KeyCode::F5 | KeyCode::BrowserRefresh if browser && (ctrl | meta | shift) => Some("hard-reload"),
                            KeyCode::F5 | KeyCode::BrowserRefresh if browser => Some("reload"),
                            KeyCode::KeyR if browser && (ctrl | meta) && shift => Some("hard-reload"),
                            KeyCode::KeyR if browser && (ctrl | meta) => Some("reload"),
                            KeyCode::Delete if browser && (ctrl | meta) && shift => Some("clear-cache"),
                            KeyCode::KeyN if browser && (ctrl | meta) && shift => Some("incognito"),
                            KeyCode::Comma if browser && (ctrl | meta) && !shift => Some("settings"),
                            KeyCode::KeyH if browser && (ctrl | meta) && !shift => Some("history"),
                            KeyCode::KeyT if browser && (ctrl | meta) && shift => Some("reopen-tab"),
                            KeyCode::KeyT if browser && (ctrl | meta) && !shift => Some("new-tab"),
                            KeyCode::KeyW if browser && (ctrl | meta) && !shift => Some("close-tab"),
                            KeyCode::Tab if browser && ctrl && shift => Some("prev-tab"),
                            KeyCode::Tab if browser && ctrl && !shift => Some("next-tab"),
                            KeyCode::PageDown if browser && ctrl && !shift => Some("next-tab"),
                            KeyCode::PageUp if browser && ctrl && !shift => Some("prev-tab"),
                            KeyCode::Digit1 if browser && (ctrl | meta) && !shift => Some("tab-1"),
                            KeyCode::Digit2 if browser && (ctrl | meta) && !shift => Some("tab-2"),
                            KeyCode::Digit3 if browser && (ctrl | meta) && !shift => Some("tab-3"),
                            KeyCode::Digit4 if browser && (ctrl | meta) && !shift => Some("tab-4"),
                            KeyCode::Digit5 if browser && (ctrl | meta) && !shift => Some("tab-5"),
                            KeyCode::Digit6 if browser && (ctrl | meta) && !shift => Some("tab-6"),
                            KeyCode::Digit7 if browser && (ctrl | meta) && !shift => Some("tab-7"),
                            KeyCode::Digit8 if browser && (ctrl | meta) && !shift => Some("tab-8"),
                            KeyCode::Digit9 if browser && (ctrl | meta) && !shift => Some("tab-9"),
                            _ => None,
                        };
                        if let Some(command) = command {
                            self.navigate_command(command);
                            return;
                        }

                        // Ctrl+L / F6: into the address bar, its text selected. The
                        // browser's address bar is `#__zipp_url_input` (with fallback to
                        // `input[name=__nav_url]`), avoiding any page search box.
                        if browser && ((key_code == KeyCode::KeyL && (ctrl | meta)) || key_code == KeyCode::F6) {
                            let mut inner = self.doc.inner_mut();
                            let address_bar = inner
                                .query_selector_all("input#__zipp_url_input")
                                .ok()
                                .and_then(|v| v.into_iter().next_back())
                                .or_else(|| {
                                    inner
                                        .query_selector_all("input[name=__nav_url]")
                                        .ok()
                                        .and_then(|v| v.into_iter().next_back())
                                });
                            if let Some(address_bar) = address_bar {
                                inner.focus_and_select_all(address_bar);
                            }
                            drop(inner);
                            self.request_redraw();
                            return;
                        }

                        // Ctrl/Super keyboard shortcuts
                        if browser && (ctrl | meta) {
                            match key_code {
                                KeyCode::Equal => {
                                    self.doc.inner_mut().viewport_mut().zoom_by(0.1);
                                    self.request_redraw();
                                    return;
                                }
                                KeyCode::Minus => {
                                    self.doc.inner_mut().viewport_mut().zoom_by(-0.1);
                                    self.request_redraw();
                                    return;
                                }
                                KeyCode::Digit0 => {
                                    self.doc.inner_mut().viewport_mut().set_zoom(1.0);
                                    self.request_redraw();
                                    return;
                                }
                                _ => {}
                            };
                        }

                        // Alt keyboard shortcuts
                        if browser && alt {
                            match key_code {
                                KeyCode::KeyD => {
                                    let mut inner = self.doc.inner_mut();
                                    inner.devtools_mut().toggle_show_layout();
                                    drop(inner);
                                    self.request_redraw();
                                }
                                KeyCode::KeyH => {
                                    let mut inner = self.doc.inner_mut();
                                    inner.devtools_mut().toggle_highlight_hover();
                                    drop(inner);
                                    self.request_redraw();
                                }
                                KeyCode::KeyT => self.doc.inner().print_taffy_tree(),
                                _ => {}
                            };
                        }

                }

                // Flush pending pointer/wheel input so keyboard events see current state.
                self.flush_pending_input();

                // Unmodified keypresses
                let key_event_data = winit_key_event_to_dom(&event, self.keyboard_modifiers.state());
                let event = if event.state.is_pressed() {
                    UiEvent::KeyDown(key_event_data)
                } else {
                    UiEvent::KeyUp(key_event_data)
                };

                self.doc.handle_ui_event(event);
            }
            WindowEvent::PointerEntered { /*device_id*/.. } => {}
            WindowEvent::PointerLeft { /*device_id*/.. } => {
                self.last_pointer_logical = None;
            }
            WindowEvent::PointerMoved { position, source, primary, .. } => {
                // While pointer lock is active, OS cursor warping emits synthetic
                // PointerMoved events; relative motion comes cleanly from
                // `DeviceEvent::PointerMotion` instead.
                if self.is_pointer_locked() {
                    return;
                }
                self.pointer_pos = position;
                let coords = self.pointer_coords(position);
                let (dx, dy) = match self.last_pointer_logical {
                    Some((lx, ly)) => (coords.screen_x - lx, coords.screen_y - ly),
                    None => (0.0, 0.0),
                };
                self.last_pointer_logical = Some((coords.screen_x, coords.screen_y));
                let mods = winit_modifiers_to_kbt_modifiers(self.keyboard_modifiers.state());
                let details = pointer_source_to_dom_details(&source);
                let id = pointer_source_to_dom(&source);
                // Coalesce rapid OS pointer packets (125-1000Hz) while accumulating
                // `movement_x`/`movement_y` so drag-to-look never loses deltas.
                if let Some(prev) = self.pending_pointer_move.as_mut()
                    && prev.id == id
                    && prev.is_primary == primary
                {
                    prev.coords = coords;
                    prev.buttons = self.buttons;
                    prev.mods = mods;
                    prev.details = details;
                    prev.movement_x += dx;
                    prev.movement_y += dy;
                } else {
                    self.pending_pointer_move = Some(PointerEvent {
                        id,
                        is_primary: primary,
                        coords,
                        button: Default::default(),
                        buttons: self.buttons,
                        mods,
                        details,
                        movement_x: dx,
                        movement_y: dy,
                    });
                }
            }
            WindowEvent::PointerButton { button, state, primary, position, .. } => {
                self.flush_pending_input();
                // The mouse's own back/forward buttons.
                if crate::browser_keys() && !self.is_pointer_locked() && state == ElementState::Pressed {
                    let command = match &button {
                        ButtonSource::Mouse(MouseButton::Back) => Some("back"),
                        ButtonSource::Mouse(MouseButton::Forward) => Some("forward"),
                        _ => None,
                    };
                    if let Some(command) = command {
                        self.navigate_command(command);
                        return;
                    }
                }
                let id = button_source_to_dom(&button);
                let effective_pos = if self.is_pointer_locked() { self.pointer_pos } else { position };
                let coords = self.pointer_coords(effective_pos);
                if !self.is_pointer_locked() {
                    self.pointer_pos = position;
                }
                let button = match &button {
                    ButtonSource::Mouse(mouse_button) => match mouse_button {
                        MouseButton::Left => MouseEventButton::Main,
                        MouseButton::Right => MouseEventButton::Secondary,
                        MouseButton::Middle => MouseEventButton::Auxiliary,
                        // TODO: handle other button types
                        _ => MouseEventButton::Auxiliary,
                    }
                    _ => MouseEventButton::Main,
                };

                // Clear on release rather than toggle. A press that never reached
                // us (the click that activates the window, say) made XOR turn the
                // button ON at release and leave it held, so every later mouse
                // move read as a drag and swallowed the next click.
                match state {
                    ElementState::Pressed => self.buttons.insert(button.into()),
                    ElementState::Released => self.buttons.remove(button.into()),
                }

                if id != PointerId::Mouse {
                    let event = UiEvent::PointerMove(PointerEvent {
                        id,
                        is_primary: primary,
                        coords,
                        button: Default::default(),
                        buttons: self.buttons,
                        mods: winit_modifiers_to_kbt_modifiers(self.keyboard_modifiers.state()),
                        details: PointerDetails::default(),
                        movement_x: 0.0,
                        movement_y: 0.0,
                    });
                    self.doc.handle_ui_event(event);
                }

                let event = PointerEvent {
                    id,
                    is_primary: primary,
                    coords,
                    button,
                    buttons: self.buttons,
                    mods: winit_modifiers_to_kbt_modifiers(self.keyboard_modifiers.state()),

                    // TODO: details for pointer up/down events
                    details: PointerDetails::default(),
                    movement_x: 0.0,
                    movement_y: 0.0,
                };

                let event = match state {
                    ElementState::Pressed => UiEvent::PointerDown(event),
                    ElementState::Released => UiEvent::PointerUp(event),
                };

                let focused_before = self.doc.inner().get_focussed_node_id();
                self.doc.handle_ui_event(event);
                // A click into the address bar from elsewhere selects all of
                // it, as browsers do: what is typed then replaces the address
                // (a search, another site) rather than going on the end of it.
                let mut inner = self.doc.inner_mut();
                let focused = inner.get_focussed_node_id();
                if focused != focused_before
                    && let Some(node) = focused
                {
                    let is_address_bar = inner.get_element_by_id("__zipp_url_input") == Some(node)
                        || inner
                            .get_node(node)
                            .and_then(|n| n.element_data())
                            .is_some_and(|el| {
                                el.name.local.as_ref() == "input"
                                    && el.attr(zipp_dom::local_name!("name")) == Some("__nav_url")
                            });
                    if is_address_bar {
                        inner.focus_and_select_all(node);
                    }
                }
                drop(inner);
                self.request_redraw();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let wheel_delta = match delta {
                    winit::event::MouseScrollDelta::LineDelta(x, y) => WheelDelta::Lines(x as f64, y as f64),
                    winit::event::MouseScrollDelta::PixelDelta(pos) => WheelDelta::Pixels(pos.x, pos.y),
                };

                let coords = self.pointer_coords(self.pointer_pos);
                let mods = winit_modifiers_to_kbt_modifiers(self.keyboard_modifiers.state());
                let buttons = self.buttons;
                // Coalesce consecutive scroll events of the same delta unit/modifiers
                // before flushing so rapid trackpad/wheel bursts repaint once per frame.
                let merged = match (&mut self.pending_wheel, &wheel_delta) {
                    (
                        Some(prev),
                        &WheelDelta::Lines(dx, dy),
                    ) if prev.mods == mods && prev.buttons == buttons => {
                        if let WheelDelta::Lines(px, py) = &mut prev.delta {
                            *px += dx;
                            *py += dy;
                            prev.coords = coords;
                            true
                        } else {
                            false
                        }
                    }
                    (
                        Some(prev),
                        &WheelDelta::Pixels(dx, dy),
                    ) if prev.mods == mods && prev.buttons == buttons => {
                        if let WheelDelta::Pixels(px, py) = &mut prev.delta {
                            *px += dx;
                            *py += dy;
                            prev.coords = coords;
                            true
                        } else {
                            false
                        }
                    }
                    _ => false,
                };
                if !merged {
                    if let Some(prev) = self.pending_wheel.take() {
                        self.doc.handle_ui_event(UiEvent::Wheel(prev));
                        self.request_paint_only();
                    }
                    self.pending_wheel = Some(WheelEvent {
                        delta: wheel_delta,
                        coords,
                        buttons,
                        mods,
                    });
                }
            }
            WindowEvent::Focused(focused) => {
                self.is_focused = focused;
                if !focused {
                    self.buttons = MouseEventButtons::None;
                    self.last_pointer_logical = None;
                    self.release_pointer_lock();
                    self.doc.handle_ui_event(UiEvent::WindowBlur);
                }
            }
            WindowEvent::TouchpadPressure { .. } => {}
            WindowEvent::PinchGesture { .. } => {},
            WindowEvent::PanGesture { .. } => {},
            WindowEvent::DoubleTapGesture { .. } => {},
            WindowEvent::RotationGesture { .. } => {},
            WindowEvent::DragEntered { .. } => {},
            WindowEvent::DragMoved { .. } => {},
            WindowEvent::DragDropped { .. } => {},
            WindowEvent::DragLeft { .. } => {},
        }
    }
}
