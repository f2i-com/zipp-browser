//! WebGL 1 and 2 for `<canvas>`, on desktop OpenGL: through WGL on Windows,
//! and through EGL on Linux, where Mesa provides it -- on the GPU where it
//! has a driver for one, and on the CPU (llvmpipe) anywhere else.
//!
//! The page side is `webgl_shim.js`: a `WebGLRenderingContext` (or
//! `WebGL2RenderingContext`) that records its calls into a batch of
//! `[op, ...args]` and sends it here with the `gl` host call, bytes beside it
//! in `__zippHostBytes`. A GL thread replays batches: one OpenGL context per
//! canvas (made current on a hidden window with WGL, on no surface at all
//! with EGL), each drawing into an offscreen framebuffer that
//! stands in for the canvas's default one (`bindFramebuffer(null)` binds it;
//! multisampled when the context is antialiased, as WebGL's are by default).
//! A `present` at the end of a frame reads that framebuffer back; the frame
//! goes to `canvas::take_frames`, and the page's canvas element gets it as its
//! image (`apply_canvas_frames` in main.rs).
//!
//! The GL thread keeps OpenGL off the window's thread, which never has a GL
//! context of its own. Each batch is synchronous: the page waits for the
//! answer to its last command (a query, or nothing).
//!
//! Shaders are translated one by one, since a WebGL 2 context takes both
//! kinds: GLSL ES 3.00 (`#version 300 es`) compiles as GLSL 3.30, and GLSL ES
//! 1.00 as GLSL 1.20, which has no precision qualifiers, so there
//! `lowp`/`mediump`/`highp` become nothing. `precision` statements go in both.
//! The context is a compatibility one, which runs both.
//!
//! What OpenGL ES always does and desktop OpenGL leaves to a switch is
//! switched on: point sprites and shader-set point sizes, seamless cube maps,
//! sRGB encoding when drawing into sRGB textures, and (WebGL 2) primitive
//! restart at the largest index.
//!
//! Where desktop OpenGL is older than 3.3 (a Raspberry Pi 4's GPU has 3.1)
//! the contexts are OpenGL ES 3 ones instead, which is what WebGL is made
//! from: shaders go to them as the page wrote them, and none of the switches
//! above is needed. `ZIPP_WEBGL_API=es` (or `gl`) chooses either way.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};

use glow::HasContext;
use serde_json::Value as Json;
use zipp_vm::embed::HostCtx;

#[cfg(target_os = "linux")]
use egl::{Platform, RawContext};
#[cfg(windows)]
use wgl::{Platform, RawContext};

use crate::canvas::Frame;

struct Batch {
    scope: u64,
    page_url: String,
    context: u32,
    cmds: String,
    payload: Vec<u8>,
}

enum Msg {
    Batch(Batch),
    DropScope(u64),
}

#[derive(Default)]
struct Reply {
    /// The answer to the batch's last command, as JSON ("" for none).
    result: String,
    error: Option<String>,
    /// `readPixels`' bytes, for `__zippHostBytes`.
    bytes: Option<Vec<u8>>,
    frame: Option<Frame>,
    /// Returned `Batch::payload` buffer for zero-alloc reuse across frames.
    payload: Vec<u8>,
}

struct GlClient {
    tx: Sender<Msg>,
    reply_rx: Receiver<Reply>,
    payload_buf: Vec<u8>,
}

thread_local! {
    static GL_THREAD: RefCell<Option<GlClient>> = const { RefCell::new(None) };
}

/// Destroy all WebGL contexts owned by a document scope when it unmounts or navigates.
pub(crate) fn drop_scope(scope: u64) {
    if scope == 0 {
        return;
    }
    GL_THREAD.with(|t| {
        if let Some(client) = t.borrow().as_ref() {
            let _ = client.tx.send(Msg::DropScope(scope));
        }
    });
}

/// `__zippHostCall("gl", context, batch, payloadLength)`.
pub(crate) fn host_call(ctx: &mut dyn HostCtx, args: &[String]) -> Result<String, String> {
    let scope = crate::async_fetch::current_scope();
    let page_url = crate::page_url();
    let context: u32 = args.first().and_then(|a| a.parse().ok()).ok_or("Error: gl: no context")?;
    let cmds = args.get(1).cloned().unwrap_or_default();
    let len: usize = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(0);
    let mut payload = GL_THREAD.with(|t| {
        t.borrow_mut()
            .as_mut()
            .map(|c| std::mem::take(&mut c.payload_buf))
            .unwrap_or_default()
    });
    payload.clear();
    if len > 0 {
        let (addr, count, kind) = ctx.typed_array_region("__zippHostBytes")?;
        if kind != 1 || count < len || addr == 0 {
            return Err("Error: gl: __zippHostBytes is not the batch's bytes".into());
        }
        // SAFETY: the engine pinned `count` bytes at `addr` for this call.
        payload.extend_from_slice(unsafe { std::slice::from_raw_parts(addr as *const u8, len) });
    }
    let reply = GL_THREAD.with(|t| -> Result<Reply, String> {
        let mut slot = t.borrow_mut();
        let client = slot.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            let (reply_tx, reply_rx) = mpsc::channel();
            std::thread::Builder::new()
                .name("zipp-webgl".into())
                .spawn(move || gl_thread(rx, reply_tx))
                .expect("WebGL thread");
            GlClient { tx, reply_rx, payload_buf: Vec::new() }
        });
        if client
            .tx
            .send(Msg::Batch(Batch { scope, page_url, context, cmds, payload }))
            .is_err()
        {
            *slot = None;
            return Err("Error: WebGL is unavailable".to_string());
        }
        // A draw the GL thread is still on after half a minute (a hung driver, or
        // a huge one on the CPU) gives the page an error rather than freezing it.
        let mut reply = match client.reply_rx.recv_timeout(std::time::Duration::from_secs(30)) {
            Ok(reply) => reply,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                *slot = None;
                return Err("Error: WebGL did not answer in 30 seconds".to_string());
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                *slot = None;
                return Err("Error: WebGL stopped".to_string());
            }
        };
        // Recycle the payload buffer (capped to avoid pinning huge one-off uploads).
        let mut recycled = std::mem::take(&mut reply.payload);
        if recycled.capacity() <= 4 * 1024 * 1024 {
            recycled.clear();
            client.payload_buf = recycled;
        }
        Ok(reply)
    })?;
    if let Some(error) = reply.error {
        crate::blog!("[WEBGL] {error}");
        crate::console::push(crate::console::Level::Error, format!("WebGL: {error}"));
    }
    if let Some(bytes) = reply.bytes {
        let (addr, count, kind) = ctx.typed_array_region("__zippHostBytes")?;
        let copy_len = bytes.len().min(count);
        if kind == 1 && copy_len > 0 && addr != 0 {
            // SAFETY: as above; never more than the array holds.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, copy_len) };
        }
    }
    if let Some(frame) = reply.frame {
        crate::canvas::push_frame(frame);
    }
    Ok(reply.result)
}

fn gl_thread(msgs: Receiver<Msg>, reply_tx: Sender<Reply>) {
    let mut host = match Platform::new() {
        Ok(platform) => Some(Host { platform, current: None, contexts: HashMap::new() }),
        Err(e) => {
            crate::blog!("[WEBGL] no OpenGL: {e}");
            None
        }
    };
    for msg in msgs {
        match msg {
            Msg::DropScope(scope) => {
                if let Some(host) = host.as_mut() {
                    host.drop_scope(scope);
                }
            }
            Msg::Batch(batch) => {
                let _page = crate::ThreadPageGuard::enter(&batch.page_url);
                let mut reply = match host.as_mut() {
                    Some(host) => host.run(batch.scope, batch.context, &batch.cmds, &batch.payload),
                    None => Reply { error: Some("OpenGL is unavailable".into()), ..Default::default() },
                };
                reply.payload = batch.payload;
                let _ = reply_tx.send(reply);
            }
        }
    }
}

/// The platform's way of making GL contexts, and the contexts keyed by `(scope, id)`.
struct Host {
    platform: Platform,
    current: Option<(u64, u32)>,
    contexts: HashMap<(u64, u32), Context>,
}

impl Drop for Host {
    fn drop(&mut self) {
        let keys: Vec<(u64, u32)> = self.contexts.keys().copied().collect();
        for key in keys {
            self.delete(key);
        }
    }
}

/// One canvas's GL context and the WebGL objects in it, by the page's numbers.
struct Context {
    raw: RawContext,
    gl: glow::Context,
    /// OpenGL ES rather than desktop OpenGL.
    es: bool,
    flid: u32,
    width: i32,
    height: i32,
    /// The canvas: multisampled (`samples` > 0) when antialiased, and then
    /// resolved into `resolve` to be read.
    fbo: glow::Framebuffer,
    color: glow::Renderbuffer,
    depth: glow::Renderbuffer,
    samples: i32,
    resolve: Option<(glow::Framebuffer, glow::Renderbuffer)>,
    /// `alpha: false`: the canvas is opaque whatever is drawn.
    opaque: bool,
    /// `premultipliedAlpha: true` (WebGL default): drawing buffer holds premultiplied RGBA.
    premultiplied_alpha: bool,
    buffers: HashMap<u32, glow::Buffer>,
    textures: HashMap<u32, glow::Texture>,
    shaders: HashMap<u32, glow::Shader>,
    programs: HashMap<u32, glow::Program>,
    framebuffers: HashMap<u32, glow::Framebuffer>,
    renderbuffers: HashMap<u32, glow::Renderbuffer>,
    vaos: HashMap<u32, glow::VertexArray>,
    samplers: HashMap<u32, glow::Sampler>,
    queries: HashMap<u32, glow::Query>,
    feedbacks: HashMap<u32, glow::TransformFeedback>,
    uniforms: HashMap<u32, HashMap<String, Option<glow::UniformLocation>>>,
    /// Integer-indexed uniform locations (`1`-based IDs returned by `getUniformLocation`)
    /// so hot `uniform*` commands avoid per-call string hashing.
    uniform_locs: Vec<Option<glow::UniformLocation>>,
    /// Deduplication map `(program, name) -> uniform_locs index` + free-list so repeated
    /// `getUniformLocation` calls never leak unbounded slots.
    uniform_loc_ids: HashMap<(u32, String), usize>,
    uniform_loc_free: Vec<usize>,
    flip_y: bool,
    premultiply: bool,
    /// State the page set that resizing and reading back the canvas have to
    /// put back as they found it.
    state: PageState,
}

struct PageState {
    draw_fb: Option<glow::Framebuffer>,
    read_fb: Option<glow::Framebuffer>,
    canvas_read_buffer: u32,
    renderbuffer: Option<glow::Renderbuffer>,
    pack_buffer: Option<glow::Buffer>,
    unpack_buffer: Option<glow::Buffer>,
    /// `pixelStorei` values other than WebGL's own flags.
    pixel_store: HashMap<u32, i32>,
    scissor_test: bool,
    clear_color: [f32; 4],
    clear_depth: f64,
    clear_stencil: i32,
    color_mask: [bool; 4],
    depth_mask: bool,
    stencil_mask: [u32; 2],
}

impl PageState {
    fn new(canvas: glow::Framebuffer) -> Self {
        PageState {
            draw_fb: Some(canvas),
            read_fb: Some(canvas),
            canvas_read_buffer: glow::COLOR_ATTACHMENT0,
            renderbuffer: None,
            pack_buffer: None,
            unpack_buffer: None,
            pixel_store: HashMap::new(),
            scissor_test: false,
            clear_color: [0.0; 4],
            clear_depth: 1.0,
            clear_stencil: 0,
            color_mask: [true; 4],
            depth_mask: true,
            stencil_mask: [u32::MAX; 2],
        }
    }

    fn pixel_store(&self, name: u32) -> i32 {
        let default = if matches!(name, glow::UNPACK_ALIGNMENT | glow::PACK_ALIGNMENT) { 4 } else { 0 };
        self.pixel_store.get(&name).copied().unwrap_or(default)
    }
}

impl Host {
    fn make_current(&mut self, key: (u64, u32)) -> bool {
        if self.current == Some(key) {
            return true;
        }
        let Some(ctx) = self.contexts.get(&key) else {
            return false;
        };
        let ok = unsafe { self.platform.make_current(Some(ctx.raw)) };
        self.current = ok.then_some(key);
        ok
    }

    /// Delete a context and everything in it.
    fn delete(&mut self, key: (u64, u32)) {
        if let Some(ctx) = self.contexts.remove(&key) {
            unsafe {
                if self.current == Some(key) {
                    self.platform.make_current(None);
                    self.current = None;
                }
                self.platform.destroy(ctx.raw);
            }
        }
    }

    /// Destroy all contexts belonging to `scope`.
    fn drop_scope(&mut self, scope: u64) {
        let keys: Vec<(u64, u32)> = self.contexts.keys().copied().filter(|(s, _)| *s == scope).collect();
        for key in keys {
            self.delete(key);
        }
    }

    fn create(&mut self, key: (u64, u32), cmd: &Json) -> Result<(), String> {
        let n = |i: usize| cmd.get(i).and_then(Json::as_f64).unwrap_or(0.0);
        let flag = |i: usize| cmd.get(i).and_then(Json::as_bool).unwrap_or(false);
        let (flid, width, height, version, antialias, alpha) =
            (n(1) as u32, n(2) as i32, n(3) as i32, n(4) as u32, flag(5), flag(6));
        let premultiplied_alpha = cmd.get(7).and_then(Json::as_bool).unwrap_or(true);
        self.delete(key);
        unsafe {
            let raw = self.platform.create()?;
            let init_res: Result<Context, String> = (|| {
                let platform = &self.platform;
                let gl = glow::Context::from_loader_function(|name| platform.proc_address(name));
                static FIRST: std::sync::Once = std::sync::Once::new();
                FIRST.call_once(|| {
                    crate::blog!(
                        "[WEBGL] {} / OpenGL {}",
                        gl.get_parameter_string(glow::RENDERER),
                        gl.get_parameter_string(glow::VERSION)
                    )
                });
                let fbo = gl.create_framebuffer()?;
                let color = gl.create_renderbuffer()?;
                let depth = gl.create_renderbuffer()?;
                let resolve = if antialias { Some((gl.create_framebuffer()?, gl.create_renderbuffer()?)) } else { None };
                let es = platform.es();
                if !es {
                    for cap in [0x8861 /* POINT_SPRITE */, glow::PROGRAM_POINT_SIZE, glow::TEXTURE_CUBE_MAP_SEAMLESS, glow::FRAMEBUFFER_SRGB] {
                        gl.enable(cap);
                    }
                    if version >= 2 {
                        gl.enable(glow::PRIMITIVE_RESTART_FIXED_INDEX);
                    }
                }
                let mut ctx = Context {
                    raw,
                    gl,
                    es,
                    flid,
                    width: 0,
                    height: 0,
                    fbo,
                    color,
                    depth,
                    samples: if antialias { 4 } else { 0 },
                    resolve,
                    opaque: !alpha,
                    premultiplied_alpha,
                    buffers: HashMap::new(),
                    textures: HashMap::new(),
                    shaders: HashMap::new(),
                    programs: HashMap::new(),
                    framebuffers: HashMap::new(),
                    renderbuffers: HashMap::new(),
                    vaos: HashMap::new(),
                    samplers: HashMap::new(),
                    queries: HashMap::new(),
                    feedbacks: HashMap::new(),
                    uniforms: HashMap::new(),
                    uniform_locs: vec![None],
                    uniform_loc_ids: HashMap::new(),
                    uniform_loc_free: Vec::new(),
                    flip_y: false,
                    premultiply: false,
                    state: PageState::new(fbo),
                };
                ctx.resize(width, height);
                ctx.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
                ctx.gl.viewport(0, 0, ctx.width, ctx.height);
                // Nothing the setup did is the page's error.
                while ctx.gl.get_error() != glow::NO_ERROR {}
                Ok(ctx)
            })();
            match init_res {
                Ok(ctx) => {
                    self.contexts.insert(key, ctx);
                    self.current = Some(key);
                }
                Err(e) => {
                    self.platform.make_current(None);
                    self.platform.destroy(raw);
                    self.current = None;
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    fn run(&mut self, scope: u64, context: u32, cmds: &str, payload: &[u8]) -> Reply {
        let mut reply = Reply::default();
        let key = (scope, context);
        let cmds: Vec<Json> = match serde_json::from_str(cmds) {
            Ok(Json::Array(c)) => c,
            _ => {
                reply.error = Some("malformed batch".into());
                return reply;
            }
        };
        for cmd in &cmds {
            let Some(op) = cmd.get(0).and_then(Json::as_str) else {
                continue;
            };
            if op == "reset" {
                // Scoped to this document so an iframe never destroys parent/sibling contexts.
                self.drop_scope(scope);
                continue;
            }
            if op == "create" {
                if let Err(e) = self.create(key, cmd) {
                    reply.error = Some(format!("cannot create a context: {e}"));
                }
                continue;
            }
            if !self.make_current(key) {
                reply.error = Some("no such context".into());
                return reply;
            }
            let Some(ctx) = self.contexts.get_mut(&key) else {
                self.current = None;
                reply.error = Some("no such context".into());
                return reply;
            };
            match unsafe { ctx.exec(op, cmd, payload, &mut reply) } {
                Ok(result) => reply.result = result,
                Err(e) => reply.error = Some(format!("{op}: {e}")),
            }
        }
        reply
    }
}

/// A WebGL shader as desktop GLSL (see the module docs).
fn translate_shader(source: &str) -> String {
    let es3 = source.lines().any(|l| {
        let l = l.trim_start();
        l.starts_with("#version") && l.contains("300")
    });
    let mut body = String::with_capacity(source.len() + 256);
    for line in source.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("#version") {
            continue;
        }
        // Built into desktop GLSL, or provided by the prelude below.
        if trimmed.starts_with("#extension")
            && ["GL_OES_standard_derivatives", "GL_EXT_frag_depth", "GL_EXT_shader_texture_lod", "GL_EXT_draw_buffers"]
                .iter()
                .any(|e| trimmed.contains(e))
        {
            continue;
        }
        let mut line = line.to_string();
        // `precision mediump float;`, anywhere on the line.
        while let Some(at) = line.find("precision ") {
            match line[at..].find(';') {
                Some(end) => line.replace_range(at..at + end + 1, ""),
                None => break,
            }
        }
        body.push_str(&line);
        body.push('\n');
    }
    if es3 {
        return format!("#version 330\n{body}");
    }
    let mut prelude = String::from("#version 120\n");
    if source.contains("GL_EXT_shader_texture_lod") {
        prelude.push_str(
            "#extension GL_ARB_shader_texture_lod : enable\n\
             #define texture2DLodEXT texture2DLod\n#define texture2DProjLodEXT texture2DProjLod\n\
             #define textureCubeLodEXT textureCubeLod\n#define texture2DGradEXT texture2DGradARB\n\
             #define texture2DProjGradEXT texture2DProjGradARB\n#define textureCubeGradEXT textureCubeGradARB\n",
        );
    }
    prelude.push_str("#define lowp\n#define mediump\n#define highp\n#define gl_FragDepthEXT gl_FragDepth\n");
    format!("{prelude}{body}")
}

/// Turn rows `stride` bytes apart upside down (GL reads the bottom row first).
fn flip_rows(data: &mut [u8], stride: usize, height: usize) {
    if stride == 0 {
        return;
    }
    for y in 0..height / 2 {
        let (top, bottom) = data.split_at_mut((height - 1 - y) * stride);
        top[y * stride..y * stride + stride].swap_with_slice(&mut bottom[..stride]);
    }
}

fn pixel_bytes(format: u32, ty: u32) -> Option<usize> {
    let channels = match format {
        glow::RGBA | glow::RGBA_INTEGER => 4,
        glow::RGB | glow::RGB_INTEGER => 3,
        glow::RG | glow::RG_INTEGER | glow::LUMINANCE_ALPHA => 2,
        glow::RED | glow::RED_INTEGER | glow::ALPHA | glow::LUMINANCE | glow::DEPTH_COMPONENT | glow::DEPTH_STENCIL => 1,
        _ => return None,
    };
    Some(match ty {
        glow::UNSIGNED_BYTE | glow::BYTE => channels,
        glow::FLOAT | glow::INT | glow::UNSIGNED_INT => channels * 4,
        glow::HALF_FLOAT | glow::SHORT | glow::UNSIGNED_SHORT => channels * 2,
        glow::UNSIGNED_SHORT_5_6_5 | glow::UNSIGNED_SHORT_4_4_4_4 | glow::UNSIGNED_SHORT_5_5_5_1 => 2,
        glow::UNSIGNED_INT_2_10_10_10_REV
        | glow::UNSIGNED_INT_10F_11F_11F_REV
        | glow::UNSIGNED_INT_5_9_9_9_REV
        | glow::UNSIGNED_INT_24_8 => 4,
        glow::FLOAT_32_UNSIGNED_INT_24_8_REV => 8,
        _ => return None,
    })
}

/// The most one read back may take. A page asking for more is refused, not
/// answered by trying to allocate it.
const MAX_READ_BYTES: usize = 1 << 30;

/// The page's name for the canvas's color buffer, as the offscreen one's.
fn canvas_buffer(buffer: u32) -> u32 {
    if buffer == glow::BACK { glow::COLOR_ATTACHMENT0 } else { buffer }
}

impl Context {
    /// glClearDepth on desktop OpenGL; OpenGL ES has only glClearDepthf.
    unsafe fn set_clear_depth(&self, depth: f64) {
        unsafe {
            if self.es {
                self.gl.clear_depth_f32(depth as f32);
            } else {
                self.gl.clear_depth_f64(depth);
            }
        }
    }

    /// Bytes between rows of a `width`-pixel image under the page's
    /// alignment and row length (`pack`: for reading, else for uploading).
    fn row_stride(&self, width: i32, format: u32, ty: u32, pack: bool) -> usize {
        let (align, length) = if pack {
            (glow::PACK_ALIGNMENT, glow::PACK_ROW_LENGTH)
        } else {
            (glow::UNPACK_ALIGNMENT, glow::UNPACK_ROW_LENGTH)
        };
        let pixels = match self.state.pixel_store(length) {
            0 => width,
            n => n,
        };
        let align = self.state.pixel_store(align).max(1) as usize;
        // The largest pixel for what is not known: callers have refused it
        // already (`image_bytes`).
        (pixels.max(0) as usize).saturating_mul(pixel_bytes(format, ty).unwrap_or(16)).div_ceil(align).saturating_mul(align)
    }

    /// How many bytes the driver will touch reading or writing a `w`x`h`x`d`
    /// image under the page's pixel store: rows, padding, and what the skips
    /// step over. None for a format and type WebGL does not have, a negative
    /// size, or a total that does not fit.
    ///
    /// This is what stands between a page and the heap: OpenGL takes a pointer
    /// and no length. `readPixels` sized its buffer without the skips, and
    /// counted a format it did not know as one channel, so
    /// `pixelStorei(PACK_SKIP_ROWS, 100000)` had the driver write pixels the
    /// page chose past the end of it; an upload was never compared with its
    /// dimensions, so the driver read past the page's bytes, and the page could
    /// read what it found back.
    fn image_bytes(&self, w: i32, h: i32, d: i32, format: u32, ty: u32, pack: bool) -> Option<usize> {
        if w < 0 || h < 0 || d < 0 {
            return None;
        }
        let pixel = pixel_bytes(format, ty)?;
        if w == 0 || h == 0 || d == 0 {
            return Some(0);
        }
        let store = |name: u32| self.state.pixel_store(name).max(0) as usize;
        let (skip_rows, skip_pixels, skip_images, image_height) = if pack {
            (store(glow::PACK_SKIP_ROWS), store(glow::PACK_SKIP_PIXELS), 0, 0)
        } else {
            (
                store(glow::UNPACK_SKIP_ROWS),
                store(glow::UNPACK_SKIP_PIXELS),
                store(glow::UNPACK_SKIP_IMAGES),
                store(glow::UNPACK_IMAGE_HEIGHT),
            )
        };
        let (w, h, d) = (w as usize, h as usize, d as usize);
        let image_rows = if image_height == 0 { h } else { image_height };
        let rows = skip_images.checked_add(d - 1)?.checked_mul(image_rows)?.checked_add(skip_rows)?.checked_add(h - 1)?;
        let stride = self.row_stride(w.min(i32::MAX as usize) as i32, format, ty, pack);
        rows.checked_mul(stride)?.checked_add(skip_pixels.checked_add(w)?.checked_mul(pixel)?)
    }

    /// `len` bytes of the page's are enough for this upload, or it is refused.
    fn check_upload(&self, len: usize, w: i32, h: i32, d: i32, format: u32, ty: u32) -> Result<(), String> {
        let need = self
            .image_bytes(w, h, d, format, ty, false)
            .ok_or_else(|| format!("InvalidEnumError: no such pixels: format {format:#x}, type {ty:#x}, {w}x{h}x{d}"))?;
        if len < need {
            return Err(format!("InvalidOperationError: {len} bytes of pixels for an image of {need}"));
        }
        Ok(())
    }

    /// Page bytes for a `width`x`height` upload, flipped if UNPACK_FLIP_Y
    /// is set (padded out to whole rows first). Borrows zero-copy when no flip is needed.
    fn unpack_bytes<'a>(
        &self,
        data: &'a [u8],
        width: i32,
        height: i32,
        format: u32,
        ty: u32,
    ) -> Result<std::borrow::Cow<'a, [u8]>, String> {
        if !self.flip_y || height <= 1 {
            return Ok(std::borrow::Cow::Borrowed(data));
        }
        let stride = self.row_stride(width, format, ty, false);
        let rows = height as usize;
        let skip_rows = self.state.pixel_store(glow::UNPACK_SKIP_ROWS).max(0) as usize;
        let skip_bytes = skip_rows
            .checked_mul(stride)
            .filter(|&n| n <= MAX_READ_BYTES)
            .ok_or_else(|| "InvalidOperationError: texture unpack skip exceeds limit".to_string())?;
        let slice_bytes = stride
            .checked_mul(rows)
            .filter(|&n| n <= MAX_READ_BYTES)
            .ok_or_else(|| "InvalidOperationError: texture unpack size exceeds limit".to_string())?;
        let end_bytes = skip_bytes
            .checked_add(slice_bytes)
            .filter(|&n| n <= MAX_READ_BYTES)
            .ok_or_else(|| "InvalidOperationError: texture unpack size exceeds limit".to_string())?;
        let mut out = Vec::with_capacity(data.len().max(end_bytes));
        out.extend_from_slice(data);
        if out.len() < end_bytes {
            out.resize(end_bytes, 0);
        }
        flip_rows(&mut out[skip_bytes..end_bytes], stride, rows);
        Ok(std::borrow::Cow::Owned(out))
    }

    unsafe fn resize(&mut self, width: i32, height: i32) {
        let (width, height) = (width.clamp(1, 16384), height.clamp(1, 16384));
        if width == self.width && height == self.height {
            return;
        }
        self.width = width;
        self.height = height;
        unsafe {
            let gl = &self.gl;
            let storage = |rb, format| {
                gl.bind_renderbuffer(glow::RENDERBUFFER, Some(rb));
                if self.samples > 0 {
                    gl.renderbuffer_storage_multisample(glow::RENDERBUFFER, self.samples, format, width, height);
                } else {
                    gl.renderbuffer_storage(glow::RENDERBUFFER, format, width, height);
                }
            };
            storage(self.color, glow::RGBA8);
            storage(self.depth, glow::DEPTH24_STENCIL8);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::RENDERBUFFER, Some(self.color));
            gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, glow::DEPTH_STENCIL_ATTACHMENT, glow::RENDERBUFFER, Some(self.depth));
            if let Some((fb, rb)) = self.resolve {
                gl.bind_renderbuffer(glow::RENDERBUFFER, Some(rb));
                gl.renderbuffer_storage(glow::RENDERBUFFER, glow::RGBA8, width, height);
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fb));
                gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::RENDERBUFFER, Some(rb));
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            }
            // A new canvas is transparent black, whatever the page's clear
            // state, masks and scissor; those are put back after.
            gl.disable(glow::SCISSOR_TEST);
            gl.color_mask(true, true, true, true);
            gl.depth_mask(true);
            gl.stencil_mask(u32::MAX);
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            self.set_clear_depth(1.0);
            gl.clear_stencil(0);
            gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT | glow::STENCIL_BUFFER_BIT);
            self.restore_state();
        }
    }

    /// Put back what the page had bound and set.
    unsafe fn restore_state(&self) {
        let (gl, s) = (&self.gl, &self.state);
        unsafe {
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, s.draw_fb);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, s.read_fb);
            gl.bind_renderbuffer(glow::RENDERBUFFER, s.renderbuffer);
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, s.pack_buffer);
            gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, s.unpack_buffer);
            for name in [
                glow::PACK_ALIGNMENT,
                glow::UNPACK_ALIGNMENT,
                glow::PACK_ROW_LENGTH,
                glow::UNPACK_ROW_LENGTH,
                glow::PACK_SKIP_ROWS,
                glow::PACK_SKIP_PIXELS,
            ] {
                gl.pixel_store_i32(name, s.pixel_store(name));
            }
            if s.scissor_test {
                gl.enable(glow::SCISSOR_TEST);
            }
            let [r, g, b, a] = s.color_mask;
            gl.color_mask(r, g, b, a);
            gl.depth_mask(s.depth_mask);
            gl.stencil_mask_separate(glow::FRONT, s.stencil_mask[0]);
            gl.stencil_mask_separate(glow::BACK, s.stencil_mask[1]);
            let [r, g, b, a] = s.clear_color;
            gl.clear_color(r, g, b, a);
            self.set_clear_depth(s.clear_depth);
            gl.clear_stencil(s.clear_stencil);
        }
    }

    /// When the page reads from the canvas and it is multisampled, resolve it
    /// and read from that instead. True when it did (`end_resolved_read`
    /// puts the read binding back).
    unsafe fn begin_resolved_read(&self) -> bool {
        let Some((resolve, _)) = self.resolve else {
            return false;
        };
        if self.state.read_fb != Some(self.fbo) {
            return false;
        }
        unsafe {
            self.resolve_canvas(resolve);
            self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(resolve));
        }
        true
    }

    unsafe fn end_resolved_read(&self, resolved: bool) {
        if resolved {
            unsafe { self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, self.state.read_fb) };
        }
    }

    /// Blit the multisampled canvas into `resolve`, leaving the page's draw
    /// binding and scissor as they were.
    ///
    /// Note: OpenGL 3.3–4.6 (§18.3.1) and OpenGL ES 3.0 (§4.3.2) forbid
    /// flipping coordinates during a multisampled `glBlitFramebuffer` resolve
    /// (`GL_INVALID_OPERATION` on Mesa/Intel/AMD/GLES), so we always resolve
    /// upright here and flip rows on the CPU after readback.
    unsafe fn resolve_canvas(&self, resolve: glow::Framebuffer) {
        let gl = &self.gl;
        unsafe {
            gl.disable(glow::SCISSOR_TEST);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.fbo));
            if self.state.canvas_read_buffer != glow::COLOR_ATTACHMENT0 {
                gl.read_buffer(glow::COLOR_ATTACHMENT0);
            }
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(resolve));
            let (w, h) = (self.width, self.height);
            gl.blit_framebuffer(0, 0, w, h, 0, 0, w, h, glow::COLOR_BUFFER_BIT, glow::NEAREST);
            if self.state.canvas_read_buffer != glow::COLOR_ATTACHMENT0 {
                gl.read_buffer(self.state.canvas_read_buffer);
            }
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, self.state.draw_fb);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, self.state.read_fb);
            if self.state.scissor_test {
                gl.enable(glow::SCISSOR_TEST);
            }
        }
    }

    fn uniform_location(&mut self, program: u32, name: &str) -> Option<glow::UniformLocation> {
        if let Some(found) = self.uniforms.get(&program).and_then(|m| m.get(name)) {
            return *found;
        }
        let p = *self.programs.get(&program)?;
        let found = unsafe { self.gl.get_uniform_location(p, name) };
        self.uniforms.entry(program).or_default().insert(name.to_string(), found);
        found
    }

    /// A program's attributes as WebGL lists them: without built-ins
    /// (`gl_VertexID`), which some drivers count.
    unsafe fn active_attributes(&self, p: glow::Program) -> Vec<glow::ActiveAttribute> {
        unsafe {
            (0..self.gl.get_active_attributes(p))
                .filter_map(|i| self.gl.get_active_attribute(p, i))
                .filter(|a| !a.name.starts_with("gl_"))
                .collect()
        }
    }

    /// An image's pixels from its URL, as RGBA8 with the unpack flags applied.
    fn decode_image(&self, url: &str) -> Result<(i32, i32, Vec<u8>), String> {
        let (_, raw) = crate::fetch_bytes_for_page(url).map_err(|e| e.to_string())?;
        let (w, h, mut rgba) = crate::viewers::decode_image_rgba(&raw, url)?;
        let (w, h) = (w as i32, h as i32);
        if self.flip_y {
            flip_rows(&mut rgba, w as usize * 4, h as usize);
        }
        if self.premultiply {
            for px in rgba.chunks_exact_mut(4) {
                let a = px[3] as u32;
                for c in &mut px[..3] {
                    *c = ((*c as u32 * a + 127) / 255) as u8;
                }
            }
        }
        Ok((w, h, rgba))
    }

    /// Upload decoded RGBA8 rows, tightly packed, from client memory whatever
    /// the page set for its own uploads.
    unsafe fn with_tight_unpack(&self, upload: impl FnOnce(&glow::Context)) {
        let gl = &self.gl;
        unsafe {
            gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
            for name in [glow::UNPACK_ROW_LENGTH, glow::UNPACK_SKIP_ROWS, glow::UNPACK_SKIP_PIXELS] {
                gl.pixel_store_i32(name, 0);
            }
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            upload(gl);
            gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, self.state.unpack_buffer);
            for name in [glow::UNPACK_ROW_LENGTH, glow::UNPACK_SKIP_ROWS, glow::UNPACK_SKIP_PIXELS, glow::UNPACK_ALIGNMENT] {
                gl.pixel_store_i32(name, self.state.pixel_store(name));
            }
        }
    }

    /// Ensure `PIXEL_UNPACK_BUFFER` is unbound while uploading from a Rust client
    /// slice so OpenGL does not interpret the slice pointer as a GPU buffer offset.
    unsafe fn with_client_unpack(&self, upload: impl FnOnce(&glow::Context)) {
        let gl = &self.gl;
        let had_pbo = self.state.unpack_buffer.is_some();
        unsafe {
            if had_pbo {
                gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
            }
            upload(gl);
            if had_pbo {
                gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, self.state.unpack_buffer);
            }
        }
    }

    /// Run one command; its answer as JSON, or "".
    unsafe fn exec(&mut self, op: &str, cmd: &Json, payload: &[u8], reply: &mut Reply) -> Result<String, String> {
        let num = |i: usize| cmd.get(i).and_then(Json::as_f64).unwrap_or(0.0);
        let u = |i: usize| num(i) as u32;
        let int = |i: usize| num(i) as i32;
        let f = |i: usize| num(i) as f32;
        let flag = |i: usize| cmd.get(i).and_then(Json::as_bool).unwrap_or(false);
        let text = |i: usize| cmd.get(i).and_then(Json::as_str).unwrap_or("").to_string();
        let list = |i: usize| cmd.get(i).and_then(Json::as_array).cloned().unwrap_or_default();
        let nums = |i: usize| -> Vec<f64> { list(i).iter().filter_map(Json::as_f64).collect() };
        let texts = |i: usize| -> Vec<String> { list(i).iter().filter_map(|v| v.as_str().map(String::from)).collect() };
        let bytes = |off: usize, len: usize| -> Result<&[u8], String> {
            let end = off.checked_add(len).ok_or_else(|| "bytes out of range".to_string())?;
            payload.get(off..end).ok_or_else(|| "bytes out of range".to_string())
        };
        let mut out = String::new();
        unsafe {
            match op {
                "resize" => {
                    let (w, h) = (int(1), int(2));
                    self.resize(w, h);
                }
                "createBuffer" => { let b = self.gl.create_buffer()?; self.buffers.insert(u(1), b); }
                "deleteBuffer" => { if let Some(b) = self.buffers.remove(&u(1)) { self.gl.delete_buffer(b); } }
                "bindBuffer" => {
                    let b = self.buffers.get(&u(2)).copied();
                    match u(1) {
                        glow::PIXEL_PACK_BUFFER => self.state.pack_buffer = b,
                        glow::PIXEL_UNPACK_BUFFER => self.state.unpack_buffer = b,
                        _ => {}
                    }
                    self.gl.bind_buffer(u(1), b);
                }
                "bindBufferBase" => self.gl.bind_buffer_base(u(1), u(2), self.buffers.get(&u(3)).copied()),
                "bindBufferRange" => {
                    self.gl.bind_buffer_range(u(1), u(2), self.buffers.get(&u(3)).copied(), int(4), int(5));
                }
                "bufferData" => self.gl.buffer_data_u8_slice(u(1), bytes(u(2) as usize, u(3) as usize)?, u(4)),
                "bufferSize" => self.gl.buffer_data_size(u(1), int(2), u(3)),
                "bufferSubData" => self.gl.buffer_sub_data_u8_slice(u(1), int(2), bytes(u(3) as usize, u(4) as usize)?),
                "copyBufferSubData" => self.gl.copy_buffer_sub_data(u(1), u(2), int(3), int(4), int(5)),
                "getBufferSubData" => {
                    let size = u(3) as usize;
                    if size > MAX_READ_BYTES {
                        return Err("getBufferSubData size exceeds limit".into());
                    }
                    let mut buf = vec![0u8; size];
                    if !self.es {
                        self.gl.get_buffer_sub_data(u(1), int(2), &mut buf);
                    } else if !buf.is_empty() {
                        // OpenGL ES reads a buffer back by mapping it.
                        let mapped = self.gl.map_buffer_range(u(1), int(2), buf.len() as i32, glow::MAP_READ_BIT);
                        if !mapped.is_null() {
                            std::ptr::copy_nonoverlapping(mapped, buf.as_mut_ptr(), buf.len());
                            self.gl.unmap_buffer(u(1));
                        }
                    }
                    reply.bytes = Some(buf);
                }
                "createShader" => { let s = self.gl.create_shader(u(2))?; self.shaders.insert(u(1), s); }
                "deleteShader" => { if let Some(s) = self.shaders.remove(&u(1)) { self.gl.delete_shader(s); } }
                "shaderSource" => {
                    if let Some(&s) = self.shaders.get(&u(1)) {
                        let source = text(2);
                        self.gl.shader_source(s, &if self.es { source } else { translate_shader(&source) });
                    }
                }
                "compileShader" => { if let Some(&s) = self.shaders.get(&u(1)) { self.gl.compile_shader(s); } }
                "getShaderParameter" => {
                    let s = self.shaders.get(&u(1)).copied();
                    out = match (s, u(2)) {
                        (Some(s), glow::COMPILE_STATUS) => self.gl.get_shader_compile_status(s).to_string(),
                        (_, glow::DELETE_STATUS) => "false".into(),
                        _ => "null".into(),
                    };
                }
                // A driver's warnings about a shader that compiled are not
                // WebGL's to report (Chrome's translator has none), and pages
                // print a non-empty log: only failures keep theirs.
                "getShaderInfoLog" => {
                    let log = match self.shaders.get(&u(1)) {
                        Some(&s) if !self.gl.get_shader_compile_status(s) => self.gl.get_shader_info_log(s),
                        _ => String::new(),
                    };
                    out = Json::String(log).to_string();
                }
                "createProgram" => { let p = self.gl.create_program()?; self.programs.insert(u(1), p); }
                "deleteProgram" => {
                    let program = u(1);
                    self.uniforms.remove(&program);
                    self.uniform_loc_ids.retain(|&(p, _), &mut id| {
                        if p == program {
                            if let Some(slot) = self.uniform_locs.get_mut(id) {
                                *slot = None;
                                self.uniform_loc_free.push(id);
                            }
                            false
                        } else {
                            true
                        }
                    });
                    if let Some(p) = self.programs.remove(&program) {
                        self.gl.delete_program(p);
                    }
                }
                "attachShader" | "detachShader" => {
                    if let (Some(&p), Some(&s)) = (self.programs.get(&u(1)), self.shaders.get(&u(2))) {
                        if op == "attachShader" { self.gl.attach_shader(p, s) } else { self.gl.detach_shader(p, s) }
                    }
                }
                "linkProgram" => {
                    let program = u(1);
                    if let Some(&p) = self.programs.get(&program) {
                        self.gl.link_program(p);
                        self.uniforms.remove(&program);
                        self.uniform_loc_ids.retain(|&(pr, _), &mut id| {
                            if pr == program {
                                if let Some(slot) = self.uniform_locs.get_mut(id) {
                                    *slot = None;
                                    self.uniform_loc_free.push(id);
                                }
                                false
                            } else {
                                true
                            }
                        });
                    }
                }
                "validateProgram" => {}
                "getProgramParameter" => {
                    let p = self.programs.get(&u(1)).copied();
                    out = match (p, u(2)) {
                        (Some(p), glow::LINK_STATUS) => self.gl.get_program_link_status(p).to_string(),
                        (Some(p), glow::ACTIVE_ATTRIBUTES) => self.active_attributes(p).len().to_string(),
                        (Some(p), glow::ACTIVE_UNIFORMS) => self.gl.get_active_uniforms(p).to_string(),
                        (Some(p), pname @ (glow::ACTIVE_UNIFORM_BLOCKS | glow::TRANSFORM_FEEDBACK_VARYINGS
                            | glow::TRANSFORM_FEEDBACK_BUFFER_MODE)) => {
                            self.gl.get_program_parameter_i32(p, pname).to_string()
                        }
                        (Some(_), glow::VALIDATE_STATUS) => "true".into(),
                        (_, glow::DELETE_STATUS) => "false".into(),
                        (Some(_), glow::ATTACHED_SHADERS) => "2".into(),
                        _ => "null".into(),
                    };
                }
                "getProgramInfoLog" => {
                    let log = match self.programs.get(&u(1)) {
                        Some(&p) if !self.gl.get_program_link_status(p) => self.gl.get_program_info_log(p),
                        _ => String::new(),
                    };
                    out = Json::String(log).to_string();
                }
                "useProgram" => self.gl.use_program(self.programs.get(&u(1)).copied()),
                "getAttribLocation" => {
                    let at = self.programs.get(&u(1)).and_then(|&p| self.gl.get_attrib_location(p, &text(2)));
                    out = at.map(|a| a as i64).unwrap_or(-1).to_string();
                }
                "bindAttribLocation" => {
                    if let Some(&p) = self.programs.get(&u(1)) {
                        self.gl.bind_attrib_location(p, u(2), &text(3));
                    }
                }
                "getUniformLocation" => {
                    let (program, name) = (u(1), text(2));
                    if let Some(&existing_id) = self.uniform_loc_ids.get(&(program, name.clone())) {
                        out = existing_id.to_string();
                    } else if let Some(loc) = self.uniform_location(program, &name) {
                        let id = if let Some(free_id) = self.uniform_loc_free.pop() {
                            self.uniform_locs[free_id] = Some(loc);
                            free_id
                        } else {
                            let idx = self.uniform_locs.len();
                            self.uniform_locs.push(Some(loc));
                            idx
                        };
                        self.uniform_loc_ids.insert((program, name), id);
                        out = id.to_string();
                    } else {
                        out = "0".into();
                    }
                }
                "getActiveAttrib" | "getActiveUniform" => {
                    let p = self.programs.get(&u(1)).copied();
                    let info = p.and_then(|p| {
                        if op == "getActiveAttrib" {
                            self.active_attributes(p).into_iter().nth(u(2) as usize).map(|a| (a.name, a.size, a.atype))
                        } else {
                            self.gl.get_active_uniform(p, u(2)).map(|a| (a.name, a.size, a.utype))
                        }
                    });
                    out = match info {
                        Some((name, size, ty)) => serde_json::json!([name, size, ty]).to_string(),
                        None => "null".into(),
                    };
                }
                "getFragDataLocation" => {
                    let at = self.programs.get(&u(1)).map(|&p| self.gl.get_frag_data_location(p, &text(2)));
                    out = at.unwrap_or(-1).to_string();
                }
                "getUniformBlockIndex" => {
                    let index = self.programs.get(&u(1)).and_then(|&p| self.gl.get_uniform_block_index(p, &text(2)));
                    out = index.unwrap_or(u32::MAX).to_string();
                }
                "uniformBlockBinding" => {
                    if let Some(&p) = self.programs.get(&u(1)) {
                        self.gl.uniform_block_binding(p, u(2), u(3));
                    }
                }
                "getActiveUniformBlockParameter" => {
                    let Some(&p) = self.programs.get(&u(1)) else { return Ok("null".into()) };
                    let (index, pname) = (u(2), u(3));
                    out = match pname {
                        glow::UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES => {
                            let n = self.gl.get_active_uniform_block_parameter_i32(p, index, glow::UNIFORM_BLOCK_ACTIVE_UNIFORMS);
                            let mut indices = vec![0i32; n.max(0) as usize];
                            self.gl.get_active_uniform_block_parameter_i32_slice(p, index, pname, &mut indices);
                            serde_json::json!(indices).to_string()
                        }
                        glow::UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER | glow::UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER => {
                            (self.gl.get_active_uniform_block_parameter_i32(p, index, pname) != 0).to_string()
                        }
                        _ => self.gl.get_active_uniform_block_parameter_i32(p, index, pname).to_string(),
                    };
                }
                "getActiveUniformBlockName" => {
                    let name = self.programs.get(&u(1)).map(|&p| self.gl.get_active_uniform_block_name(p, u(2)));
                    out = name.map(|n| Json::String(n).to_string()).unwrap_or_else(|| "null".into());
                }
                "getUniformIndices" => {
                    let names = texts(2);
                    let names: Vec<&str> = names.iter().map(String::as_str).collect();
                    let indices = self.programs.get(&u(1)).map(|&p| self.gl.get_uniform_indices(p, &names));
                    out = match indices {
                        Some(i) => serde_json::json!(i.iter().map(|i| i.unwrap_or(u32::MAX)).collect::<Vec<_>>()).to_string(),
                        None => "null".into(),
                    };
                }
                "getActiveUniforms" => {
                    let indices: Vec<u32> = nums(2).iter().map(|&i| i as u32).collect();
                    let pname = u(3);
                    let values = self.programs.get(&u(1)).map(|&p| self.gl.get_active_uniforms_parameter(p, &indices, pname));
                    out = match values {
                        Some(v) if pname == glow::UNIFORM_IS_ROW_MAJOR => {
                            serde_json::json!(v.iter().map(|&x| x != 0).collect::<Vec<_>>()).to_string()
                        }
                        Some(v) => serde_json::json!(v).to_string(),
                        None => "null".into(),
                    };
                }
                "enableVertexAttribArray" => self.gl.enable_vertex_attrib_array(u(1)),
                "disableVertexAttribArray" => self.gl.disable_vertex_attrib_array(u(1)),
                "vertexAttribPointer" => self.gl.vertex_attrib_pointer_f32(u(1), int(2), u(3), flag(4), int(5), int(6)),
                "vertexAttribIPointer" => self.gl.vertex_attrib_pointer_i32(u(1), int(2), u(3), int(4), int(5)),
                "vertexAttrib" => self.gl.vertex_attrib_4_f32(u(1), f(2), f(3), f(4), f(5)),
                "vertexAttribI" => {
                    if flag(6) {
                        self.gl.vertex_attrib_4_u32(u(1), u(2), u(3), u(4), u(5));
                    } else {
                        self.gl.vertex_attrib_4_i32(u(1), int(2), int(3), int(4), int(5));
                    }
                }
                "vertexAttribDivisor" => self.gl.vertex_attrib_divisor(u(1), u(2)),
                "uniform" => {
                    // The values are bytes beside the batch, of the kind's type.
                    // Fast path: `["uniform", locId, kind, offset, len, transpose]`
                    // (O(1) Vec lookup, no per-call uniform name string hashing).
                    let (loc, kind, raw, transpose) = if let Some(kind_str) = cmd.get(2).and_then(Json::as_str)
                        && cmd.get(3).and_then(Json::as_u64).is_some()
                    {
                        let loc_id = u(1) as usize;
                        let loc = self.uniform_locs.get(loc_id).copied().flatten();
                        (loc, kind_str, bytes(u(3) as usize, u(4) as usize)?, flag(5))
                    } else {
                        let program = u(1);
                        let name = cmd.get(2).and_then(Json::as_str).unwrap_or("");
                        let kind = cmd.get(3).and_then(Json::as_str).unwrap_or("");
                        (self.uniform_location(program, name), kind, bytes(u(4) as usize, u(5) as usize)?, flag(6))
                    };
                    if let Some(loc) = loc {
                        let count = raw.len() / 4;
                        let (gl, loc) = (&self.gl, Some(&loc));
                        if kind.ends_with('i') {
                            let mut stack = [0i32; 16];
                            let mut heap = Vec::new();
                            let slice: &[i32] = if count <= stack.len() {
                                for (dst, w) in stack.iter_mut().zip(raw.chunks_exact(4)) {
                                    *dst = i32::from_le_bytes([w[0], w[1], w[2], w[3]]);
                                }
                                &stack[..count]
                            } else {
                                heap.extend(raw.chunks_exact(4).map(|w| i32::from_le_bytes([w[0], w[1], w[2], w[3]])));
                                &heap
                            };
                            match kind {
                                "1i" => gl.uniform_1_i32_slice(loc, slice),
                                "2i" => gl.uniform_2_i32_slice(loc, slice),
                                "3i" => gl.uniform_3_i32_slice(loc, slice),
                                "4i" => gl.uniform_4_i32_slice(loc, slice),
                                _ => {}
                            }
                        } else if kind.ends_with('u') {
                            let mut stack = [0u32; 16];
                            let mut heap = Vec::new();
                            let slice: &[u32] = if count <= stack.len() {
                                for (dst, w) in stack.iter_mut().zip(raw.chunks_exact(4)) {
                                    *dst = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
                                }
                                &stack[..count]
                            } else {
                                heap.extend(raw.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])));
                                &heap
                            };
                            match kind {
                                "1u" => gl.uniform_1_u32_slice(loc, slice),
                                "2u" => gl.uniform_2_u32_slice(loc, slice),
                                "3u" => gl.uniform_3_u32_slice(loc, slice),
                                "4u" => gl.uniform_4_u32_slice(loc, slice),
                                _ => {}
                            }
                        } else {
                            let mut stack = [0.0f32; 16];
                            let mut heap = Vec::new();
                            let slice: &[f32] = if count <= stack.len() {
                                for (dst, w) in stack.iter_mut().zip(raw.chunks_exact(4)) {
                                    *dst = f32::from_le_bytes([w[0], w[1], w[2], w[3]]);
                                }
                                &stack[..count]
                            } else {
                                heap.extend(raw.chunks_exact(4).map(|w| f32::from_le_bytes([w[0], w[1], w[2], w[3]])));
                                &heap
                            };
                            match kind {
                                "1f" => gl.uniform_1_f32_slice(loc, slice),
                                "2f" => gl.uniform_2_f32_slice(loc, slice),
                                "3f" => gl.uniform_3_f32_slice(loc, slice),
                                "4f" => gl.uniform_4_f32_slice(loc, slice),
                                "m2" => gl.uniform_matrix_2_f32_slice(loc, transpose, slice),
                                "m3" => gl.uniform_matrix_3_f32_slice(loc, transpose, slice),
                                "m4" => gl.uniform_matrix_4_f32_slice(loc, transpose, slice),
                                "m23" => gl.uniform_matrix_2x3_f32_slice(loc, transpose, slice),
                                "m24" => gl.uniform_matrix_2x4_f32_slice(loc, transpose, slice),
                                "m32" => gl.uniform_matrix_3x2_f32_slice(loc, transpose, slice),
                                "m34" => gl.uniform_matrix_3x4_f32_slice(loc, transpose, slice),
                                "m42" => gl.uniform_matrix_4x2_f32_slice(loc, transpose, slice),
                                "m43" => gl.uniform_matrix_4x3_f32_slice(loc, transpose, slice),
                                _ => {}
                            }
                        }
                    }
                }
                "createTexture" => { let t = self.gl.create_texture()?; self.textures.insert(u(1), t); }
                "deleteTexture" => { if let Some(t) = self.textures.remove(&u(1)) { self.gl.delete_texture(t); } }
                "bindTexture" => self.gl.bind_texture(u(1), self.textures.get(&u(2)).copied()),
                "activeTexture" => self.gl.active_texture(u(1)),
                "texParameteri" => self.gl.tex_parameter_i32(u(1), u(2), int(3)),
                "texParameterf" => self.gl.tex_parameter_f32(u(1), u(2), f(3)),
                "pixelStorei" => match u(1) {
                    0x9240 => self.flip_y = num(2) != 0.0,
                    0x9241 => self.premultiply = num(2) != 0.0,
                    0x9243 => {}
                    name @ (glow::PACK_ALIGNMENT | glow::UNPACK_ALIGNMENT) => {
                        let v = int(2);
                        if !matches!(v, 1 | 2 | 4 | 8) {
                            return Err(format!("InvalidValueError: invalid alignment {v}"));
                        }
                        self.state.pixel_store.insert(name, v);
                        self.gl.pixel_store_i32(name, v);
                    }
                    name @ (glow::PACK_ROW_LENGTH
                        | glow::UNPACK_ROW_LENGTH
                        | glow::PACK_SKIP_ROWS
                        | glow::PACK_SKIP_PIXELS
                        | glow::UNPACK_SKIP_ROWS
                        | glow::UNPACK_SKIP_PIXELS
                        | glow::UNPACK_SKIP_IMAGES
                        | glow::UNPACK_IMAGE_HEIGHT) => {
                        let v = int(2);
                        if v < 0 {
                            return Err(format!("InvalidValueError: negative pixelStorei value {v}"));
                        }
                        self.state.pixel_store.insert(name, v);
                        self.gl.pixel_store_i32(name, v);
                    }
                    other => {
                        return Err(format!("InvalidEnumError: unsupported pixelStorei parameter {other:#x}"));
                    }
                },
                "generateMipmap" => self.gl.generate_mipmap(u(1)),
                "texStorage2D" => self.gl.tex_storage_2d(u(1), int(2), u(3), int(4), int(5)),
                "texStorage3D" => self.gl.tex_storage_3d(u(1), int(2), u(3), int(4), int(5), int(6)),
                "texImage2D" => {
                    let (target, level, internal, w, h, format, ty) = (u(1), int(2), int(3), int(4), int(5), u(6), u(7));
                    let at = num(8);
                    if at < 0.0 {
                        self.with_client_unpack(|gl| {
                            gl.tex_image_2d(target, level, internal, w, h, 0, format, ty, glow::PixelUnpackData::Slice(None));
                        });
                    } else {
                        let page = bytes(at as usize, u(9) as usize)?;
                        self.check_upload(page.len(), w, h, 1, format, ty)?;
                        let data = self.unpack_bytes(page, w, h, format, ty)?;
                        self.with_client_unpack(|gl| {
                            gl.tex_image_2d(target, level, internal, w, h, 0, format, ty, glow::PixelUnpackData::Slice(Some(&data)));
                        });
                    }
                }
                "texImage2DPbo" => {
                    if self.state.unpack_buffer.is_none() {
                        return Err("InvalidOperationError: texImage2DPbo requires a bound PIXEL_UNPACK_BUFFER".into());
                    }
                    let pixels = glow::PixelUnpackData::BufferOffset(u(8));
                    self.gl.tex_image_2d(u(1), int(2), int(3), int(4), int(5), 0, u(6), u(7), pixels);
                }
                "texImage2DUrl" => {
                    let (target, level, internal, url) = (u(1), int(2), int(3), text(6));
                    let (w, h, rgba) = self.decode_image(&url)?;
                    self.with_tight_unpack(|gl| {
                        let pixels = glow::PixelUnpackData::Slice(Some(&rgba));
                        gl.tex_image_2d(target, level, internal, w, h, 0, glow::RGBA, glow::UNSIGNED_BYTE, pixels);
                    });
                }
                "texSubImage2D" => {
                    let (target, level, x, y, w, h, format, ty) = (u(1), int(2), int(3), int(4), int(5), int(6), u(7), u(8));
                    let page = bytes(u(9) as usize, u(10) as usize)?;
                    self.check_upload(page.len(), w, h, 1, format, ty)?;
                    let data = self.unpack_bytes(page, w, h, format, ty)?;
                    self.with_client_unpack(|gl| {
                        gl.tex_sub_image_2d(target, level, x, y, w, h, format, ty, glow::PixelUnpackData::Slice(Some(&data)));
                    });
                }
                "texSubImage2DPbo" => {
                    if self.state.unpack_buffer.is_none() {
                        return Err("InvalidOperationError: texSubImage2DPbo requires a bound PIXEL_UNPACK_BUFFER".into());
                    }
                    let pixels = glow::PixelUnpackData::BufferOffset(u(9));
                    self.gl.tex_sub_image_2d(u(1), int(2), int(3), int(4), int(5), int(6), u(7), u(8), pixels);
                }
                "texSubImage2DUrl" => {
                    let (target, level, x, y, url) = (u(1), int(2), int(3), int(4), text(7));
                    let (w, h, rgba) = self.decode_image(&url)?;
                    self.with_tight_unpack(|gl| {
                        let pixels = glow::PixelUnpackData::Slice(Some(&rgba));
                        gl.tex_sub_image_2d(target, level, x, y, w, h, glow::RGBA, glow::UNSIGNED_BYTE, pixels);
                    });
                }
                "texImage3D" => {
                    let (target, level, internal, w, h, d, format, ty) = (u(1), int(2), int(3), int(4), int(5), int(6), u(7), u(8));
                    let at = num(9);
                    let data = if at < 0.0 { None } else { Some(bytes(at as usize, u(10) as usize)?) };
                    if let Some(data) = data {
                        self.check_upload(data.len(), w, h, d, format, ty)?;
                    }
                    self.with_client_unpack(|gl| {
                        gl.tex_image_3d(target, level, internal, w, h, d, 0, format, ty, glow::PixelUnpackData::Slice(data));
                    });
                }
                "texImage3DPbo" => {
                    if self.state.unpack_buffer.is_none() {
                        return Err("InvalidOperationError: texImage3DPbo requires a bound PIXEL_UNPACK_BUFFER".into());
                    }
                    let pixels = glow::PixelUnpackData::BufferOffset(u(9));
                    self.gl.tex_image_3d(u(1), int(2), int(3), int(4), int(5), int(6), 0, u(7), u(8), pixels);
                }
                "texSubImage3D" => {
                    let data = bytes(u(11) as usize, u(12) as usize)?;
                    self.check_upload(data.len(), int(6), int(7), int(8), u(9), u(10))?;
                    let pixels = glow::PixelUnpackData::Slice(Some(data));
                    self.with_client_unpack(|gl| {
                        gl.tex_sub_image_3d(u(1), int(2), int(3), int(4), int(5), int(6), int(7), int(8), u(9), u(10), pixels);
                    });
                }
                "texSubImage3DPbo" => {
                    if self.state.unpack_buffer.is_none() {
                        return Err("InvalidOperationError: texSubImage3DPbo requires a bound PIXEL_UNPACK_BUFFER".into());
                    }
                    let pixels = glow::PixelUnpackData::BufferOffset(u(11));
                    self.gl.tex_sub_image_3d(u(1), int(2), int(3), int(4), int(5), int(6), int(7), int(8), u(9), u(10), pixels);
                }
                "copyTexImage2D" => {
                    let resolved = self.begin_resolved_read();
                    self.gl.copy_tex_image_2d(u(1), int(2), u(3), int(4), int(5), int(6), int(7), 0);
                    self.end_resolved_read(resolved);
                }
                "copyTexSubImage2D" => {
                    let resolved = self.begin_resolved_read();
                    self.gl.copy_tex_sub_image_2d(u(1), int(2), int(3), int(4), int(5), int(6), int(7), int(8));
                    self.end_resolved_read(resolved);
                }
                "copyTexSubImage3D" => {
                    let resolved = self.begin_resolved_read();
                    self.gl.copy_tex_sub_image_3d(u(1), int(2), int(3), int(4), int(5), int(6), int(7), int(8), int(9));
                    self.end_resolved_read(resolved);
                }
                "createSampler" => { let s = self.gl.create_sampler()?; self.samplers.insert(u(1), s); }
                "deleteSampler" => { if let Some(s) = self.samplers.remove(&u(1)) { self.gl.delete_sampler(s); } }
                "bindSampler" => self.gl.bind_sampler(u(1), self.samplers.get(&u(2)).copied()),
                "samplerParameteri" => {
                    if let Some(&s) = self.samplers.get(&u(1)) { self.gl.sampler_parameter_i32(s, u(2), int(3)); }
                }
                "samplerParameterf" => {
                    if let Some(&s) = self.samplers.get(&u(1)) { self.gl.sampler_parameter_f32(s, u(2), f(3)); }
                }
                "createFramebuffer" => { let fb = self.gl.create_framebuffer()?; self.framebuffers.insert(u(1), fb); }
                "deleteFramebuffer" => {
                    if let Some(fb) = self.framebuffers.remove(&u(1)) {
                        self.gl.delete_framebuffer(fb);
                        // Deleting a bound framebuffer binds the canvas's.
                        let canvas = Some(self.fbo);
                        for bound in [&mut self.state.draw_fb, &mut self.state.read_fb] {
                            if *bound == Some(fb) {
                                *bound = canvas;
                            }
                        }
                        self.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, self.state.draw_fb);
                        self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, self.state.read_fb);
                    }
                }
                "bindFramebuffer" => {
                    // Null is the canvas: its offscreen framebuffer.
                    let fb = if u(2) == 0 { Some(self.fbo) } else { self.framebuffers.get(&u(2)).copied() };
                    let target = u(1);
                    if target != glow::READ_FRAMEBUFFER {
                        self.state.draw_fb = fb;
                    }
                    if target != glow::DRAW_FRAMEBUFFER {
                        self.state.read_fb = fb;
                    }
                    self.gl.bind_framebuffer(target, fb);
                }
                "framebufferTexture2D" => {
                    self.gl.framebuffer_texture_2d(u(1), u(2), u(3), self.textures.get(&u(4)).copied(), int(5));
                }
                "framebufferTextureLayer" => {
                    self.gl.framebuffer_texture_layer(u(1), u(2), self.textures.get(&u(3)).copied(), int(4), int(5));
                }
                "framebufferRenderbuffer" => {
                    self.gl.framebuffer_renderbuffer(u(1), u(2), u(3), self.renderbuffers.get(&u(4)).copied());
                }
                "checkFramebufferStatus" => out = self.gl.check_framebuffer_status(u(1)).to_string(),
                "drawBuffers" => {
                    let buffers: Vec<u32> = nums(1).iter().map(|&b| canvas_buffer(b as u32)).collect();
                    self.gl.draw_buffers(&buffers);
                }
                "readBuffer" => {
                    let buf = canvas_buffer(u(1));
                    if self.state.read_fb == Some(self.fbo) {
                        self.state.canvas_read_buffer = buf;
                    }
                    self.gl.read_buffer(buf);
                }
                "blitFramebuffer" => {
                    let resolved = self.begin_resolved_read();
                    self.gl.blit_framebuffer(int(1), int(2), int(3), int(4), int(5), int(6), int(7), int(8), u(9), u(10));
                    self.end_resolved_read(resolved);
                }
                "createRenderbuffer" => { let rb = self.gl.create_renderbuffer()?; self.renderbuffers.insert(u(1), rb); }
                "deleteRenderbuffer" => {
                    if let Some(rb) = self.renderbuffers.remove(&u(1)) {
                        self.gl.delete_renderbuffer(rb);
                        if self.state.renderbuffer == Some(rb) {
                            self.state.renderbuffer = None;
                        }
                    }
                }
                "bindRenderbuffer" => {
                    let rb = self.renderbuffers.get(&u(2)).copied();
                    self.state.renderbuffer = rb;
                    self.gl.bind_renderbuffer(u(1), rb);
                }
                "renderbufferStorage" => {
                    // WebGL's DEPTH_STENCIL is a sized format on the desktop.
                    let format = if u(2) == 0x84f9 { glow::DEPTH24_STENCIL8 } else { u(2) };
                    self.gl.renderbuffer_storage(u(1), format, int(3), int(4));
                }
                "renderbufferStorageMultisample" => {
                    let format = if u(3) == 0x84f9 { glow::DEPTH24_STENCIL8 } else { u(3) };
                    self.gl.renderbuffer_storage_multisample(u(1), int(2), format, int(4), int(5));
                }
                "createVertexArray" => { let v = self.gl.create_vertex_array()?; self.vaos.insert(u(1), v); }
                "deleteVertexArray" => { if let Some(v) = self.vaos.remove(&u(1)) { self.gl.delete_vertex_array(v); } }
                "bindVertexArray" => self.gl.bind_vertex_array(self.vaos.get(&u(1)).copied()),
                "createQuery" => { let q = self.gl.create_query()?; self.queries.insert(u(1), q); }
                "deleteQuery" => { if let Some(q) = self.queries.remove(&u(1)) { self.gl.delete_query(q); } }
                "beginQuery" => {
                    if let Some(&q) = self.queries.get(&u(2)) { self.gl.begin_query(u(1), q); }
                }
                "endQuery" => self.gl.end_query(u(1)),
                "getQueryParameter" => {
                    let Some(&q) = self.queries.get(&u(1)) else { return Ok("null".into()) };
                    let value = self.gl.get_query_parameter_u32(q, u(2));
                    out = if u(2) == glow::QUERY_RESULT_AVAILABLE { (value != 0).to_string() } else { value.to_string() };
                }
                "createTransformFeedback" => {
                    let t = self.gl.create_transform_feedback()?;
                    self.feedbacks.insert(u(1), t);
                }
                "deleteTransformFeedback" => {
                    if let Some(t) = self.feedbacks.remove(&u(1)) { self.gl.delete_transform_feedback(t); }
                }
                "bindTransformFeedback" => self.gl.bind_transform_feedback(u(1), self.feedbacks.get(&u(2)).copied()),
                "beginTransformFeedback" => self.gl.begin_transform_feedback(u(1)),
                "endTransformFeedback" => self.gl.end_transform_feedback(),
                "pauseTransformFeedback" => self.gl.pause_transform_feedback(),
                "resumeTransformFeedback" => self.gl.resume_transform_feedback(),
                "transformFeedbackVaryings" => {
                    if let Some(&p) = self.programs.get(&u(1)) {
                        let names = texts(2);
                        let names: Vec<&str> = names.iter().map(String::as_str).collect();
                        self.gl.transform_feedback_varyings(p, &names, u(3));
                    }
                }
                "getTransformFeedbackVarying" => {
                    let info = self.programs.get(&u(1)).and_then(|&p| self.gl.get_transform_feedback_varying(p, u(2)));
                    out = match info {
                        Some(v) => serde_json::json!([v.name, v.size, v.tftype]).to_string(),
                        None => "null".into(),
                    };
                }
                "enable" | "disable" => {
                    let on = op == "enable";
                    if u(1) == glow::SCISSOR_TEST {
                        self.state.scissor_test = on;
                    }
                    if on { self.gl.enable(u(1)) } else { self.gl.disable(u(1)) }
                }
                "viewport" => self.gl.viewport(int(1), int(2), int(3), int(4)),
                "scissor" => self.gl.scissor(int(1), int(2), int(3), int(4)),
                "clearColor" => {
                    self.state.clear_color = [f(1), f(2), f(3), f(4)];
                    self.gl.clear_color(f(1), f(2), f(3), f(4));
                }
                "clearDepth" => {
                    self.state.clear_depth = num(1);
                    self.set_clear_depth(num(1));
                }
                "clearStencil" => {
                    self.state.clear_stencil = int(1);
                    self.gl.clear_stencil(int(1));
                }
                "clear" => self.gl.clear(u(1)),
                "clearBufferfv" => {
                    let buf = u(1);
                    let need = if buf == glow::COLOR { 4 } else { 1 };
                    let v: Vec<f32> = nums(3).iter().map(|&x| x as f32).collect();
                    if v.len() < need {
                        return Err("InvalidValueError: clearBufferfv requires enough components".into());
                    }
                    self.gl.clear_buffer_f32_slice(buf, u(2), &v);
                }
                "clearBufferiv" => {
                    let buf = u(1);
                    let need = if buf == glow::COLOR { 4 } else { 1 };
                    let v: Vec<i32> = nums(3).iter().map(|&x| x as i32).collect();
                    if v.len() < need {
                        return Err("InvalidValueError: clearBufferiv requires enough components".into());
                    }
                    self.gl.clear_buffer_i32_slice(buf, u(2), &v);
                }
                "clearBufferuiv" => {
                    let buf = u(1);
                    let need = if buf == glow::COLOR { 4 } else { 1 };
                    let v: Vec<u32> = nums(3).iter().map(|&x| x as u32).collect();
                    if v.len() < need {
                        return Err("InvalidValueError: clearBufferuiv requires enough components".into());
                    }
                    self.gl.clear_buffer_u32_slice(buf, u(2), &v);
                }
                "clearBufferfi" => self.gl.clear_buffer_depth_stencil(u(1), u(2), f(3), int(4)),
                "colorMask" => {
                    self.state.color_mask = [flag(1), flag(2), flag(3), flag(4)];
                    self.gl.color_mask(flag(1), flag(2), flag(3), flag(4));
                }
                "depthMask" => {
                    self.state.depth_mask = flag(1);
                    self.gl.depth_mask(flag(1));
                }
                "depthFunc" => self.gl.depth_func(u(1)),
                "depthRange" => {
                    if self.es {
                        self.gl.depth_range_f32(f(1), f(2));
                    } else {
                        self.gl.depth_range_f64(num(1), num(2));
                    }
                }
                "blendFuncSeparate" => self.gl.blend_func_separate(u(1), u(2), u(3), u(4)),
                "blendEquationSeparate" => self.gl.blend_equation_separate(u(1), u(2)),
                "blendColor" => self.gl.blend_color(f(1), f(2), f(3), f(4)),
                "cullFace" => self.gl.cull_face(u(1)),
                "frontFace" => self.gl.front_face(u(1)),
                "lineWidth" => self.gl.line_width(f(1)),
                "polygonOffset" => self.gl.polygon_offset(f(1), f(2)),
                "stencilFuncSeparate" => self.gl.stencil_func_separate(u(1), u(2), int(3), u(4)),
                "stencilOpSeparate" => self.gl.stencil_op_separate(u(1), u(2), u(3), u(4)),
                "stencilMaskSeparate" => {
                    let (face, mask) = (u(1), u(2));
                    if face != glow::BACK {
                        self.state.stencil_mask[0] = mask;
                    }
                    if face != glow::FRONT {
                        self.state.stencil_mask[1] = mask;
                    }
                    self.gl.stencil_mask_separate(face, mask);
                }
                "drawArrays" => self.gl.draw_arrays(u(1), int(2), int(3)),
                "drawElements" => self.gl.draw_elements(u(1), int(2), u(3), int(4)),
                "drawArraysInstanced" => self.gl.draw_arrays_instanced(u(1), int(2), int(3), int(4)),
                "drawElementsInstanced" => self.gl.draw_elements_instanced(u(1), int(2), u(3), int(4), int(5)),
                "readPixels" => {
                    let (x, y, w, h, format, ty) = (int(1), int(2), int(3), int(4), u(5), u(6));
                    let resolved = self.begin_resolved_read();
                    if num(7) >= 0.0 {
                        if self.state.pack_buffer.is_none() {
                            self.end_resolved_read(resolved);
                            return Err("InvalidOperationError: readPixels PBO path requires a bound PIXEL_PACK_BUFFER".into());
                        }
                        let pixels = glow::PixelPackData::BufferOffset(u(7));
                        self.gl.read_pixels(x, y, w, h, format, ty, pixels);
                    } else {
                        let len = match self
                            .image_bytes(w, h, 1, format, ty, true)
                            .filter(|&len| len <= MAX_READ_BYTES)
                        {
                            Some(len) => len,
                            None => {
                                self.end_resolved_read(resolved);
                                return Err(format!("InvalidOperationError: readPixels: format {format:#x}, type {ty:#x}, {w}x{h}"));
                            }
                        };
                        let mut buf = vec![0u8; len];
                        self.gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
                        self.gl.read_pixels(x, y, w, h, format, ty, glow::PixelPackData::Slice(Some(&mut buf)));
                        self.gl.bind_buffer(glow::PIXEL_PACK_BUFFER, self.state.pack_buffer);
                        if self.opaque
                            && self.state.read_fb == Some(self.fbo)
                            && format == glow::RGBA
                            && ty == glow::UNSIGNED_BYTE
                        {
                            for px in buf.chunks_exact_mut(4) {
                                px[3] = 255;
                            }
                        }
                        out = len.to_string();
                        reply.bytes = Some(buf);
                    }
                    self.end_resolved_read(resolved);
                }
                "finish" => self.gl.finish(),
                "getError" => out = self.gl.get_error().to_string(),
                "present" => {
                    let (w, h) = (int(1), int(2));
                    self.resize(w, h);
                    let source = match self.resolve {
                        Some((resolve, _)) => {
                            self.resolve_canvas(resolve);
                            resolve
                        }
                        None => self.fbo,
                    };
                    let byte_len = (self.width as usize)
                        .checked_mul(self.height as usize)
                        .and_then(|n| n.checked_mul(4))
                        .filter(|&n| n <= MAX_READ_BYTES)
                        .ok_or_else(|| "canvas size exceeds limit".to_string())?;
                    let mut rgba = crate::canvas::take_buffer(byte_len);
                    let gl = &self.gl;
                    let need_read_fb = self.state.read_fb != Some(source);
                    if need_read_fb {
                        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(source));
                    }
                    let need_read_buf = source == self.fbo && self.state.canvas_read_buffer != glow::COLOR_ATTACHMENT0;
                    if need_read_buf {
                        gl.read_buffer(glow::COLOR_ATTACHMENT0);
                    }
                    let need_pack_buf = self.state.pack_buffer.is_some();
                    if need_pack_buf {
                        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
                    }
                    // RGBA/UNSIGNED_BYTE rows are always 4-byte aligned, so PACK_ALIGNMENT <= 4
                    // needs no override (saves 6+ redundant glPixelStorei driver calls per frame).
                    let pa = self.state.pixel_store(glow::PACK_ALIGNMENT);
                    let prl = self.state.pixel_store(glow::PACK_ROW_LENGTH);
                    let psr = self.state.pixel_store(glow::PACK_SKIP_ROWS);
                    let psp = self.state.pixel_store(glow::PACK_SKIP_PIXELS);
                    if pa > 4 {
                        gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
                    }
                    if prl != 0 {
                        gl.pixel_store_i32(glow::PACK_ROW_LENGTH, 0);
                    }
                    if psr != 0 {
                        gl.pixel_store_i32(glow::PACK_SKIP_ROWS, 0);
                    }
                    if psp != 0 {
                        gl.pixel_store_i32(glow::PACK_SKIP_PIXELS, 0);
                    }
                    gl.read_pixels(0, 0, self.width, self.height, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut rgba)));
                    if need_read_buf {
                        gl.read_buffer(self.state.canvas_read_buffer);
                    }
                    if pa > 4 {
                        gl.pixel_store_i32(glow::PACK_ALIGNMENT, pa);
                    }
                    if prl != 0 {
                        gl.pixel_store_i32(glow::PACK_ROW_LENGTH, prl);
                    }
                    if psr != 0 {
                        gl.pixel_store_i32(glow::PACK_SKIP_ROWS, psr);
                    }
                    if psp != 0 {
                        gl.pixel_store_i32(glow::PACK_SKIP_PIXELS, psp);
                    }
                    if need_pack_buf {
                        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, self.state.pack_buffer);
                    }
                    if need_read_fb {
                        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, self.state.read_fb);
                    }
                    if self.opaque {
                        let (chunks, rem) = rgba.as_chunks_mut::<16>();
                        for chunk in chunks {
                            chunk[3] = 255;
                            chunk[7] = 255;
                            chunk[11] = 255;
                            chunk[15] = 255;
                        }
                        for px in rem.chunks_exact_mut(4) {
                            px[3] = 255;
                        }
                    }
                    reply.frame = Some(Frame {
                        flid: self.flid,
                        width: self.width as u32,
                        height: self.height as u32,
                        rgba,
                        is_opaque: self.opaque,
                        is_premultiplied: !self.opaque && self.premultiplied_alpha,
                        flip_y: true,
                    });
                }
                _ => return Err("unsupported".into()),
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::translate_shader;

    #[test]
    fn es3_shaders_compile_as_glsl_330() {
        let out = translate_shader("#version 300 es\nprecision highp float;\nout highp vec4 c;\nvoid main(){ c = vec4(1); }");
        assert!(out.starts_with("#version 330\n"), "{out}");
        assert!(!out.contains("precision highp float;"), "{out}");
        assert!(out.contains("out highp vec4 c;"), "qualifiers on declarations stay: {out}");
        assert!(!out.contains("#define highp"), "{out}");
    }

    #[test]
    fn es1_shaders_compile_as_glsl_120() {
        let out = translate_shader("#extension GL_OES_standard_derivatives : enable\nprecision mediump float;\nvoid main(){}");
        assert!(out.starts_with("#version 120\n"), "{out}");
        assert!(out.contains("#define mediump\n"), "{out}");
        assert!(!out.contains("GL_OES_standard_derivatives"), "{out}");
        assert!(!out.contains("precision mediump float;"), "{out}");
    }
}

/// Contexts through WGL, all drawing through one hidden window.
#[cfg(windows)]
mod wgl {
    use std::ffi::{CString, c_void};

    use windows::Win32::Foundation::{FreeLibrary, HMODULE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{GetDC, HDC, ReleaseDC};
    use windows::Win32::Graphics::OpenGL::{
        ChoosePixelFormat, HGLRC, PFD_DOUBLEBUFFER, PFD_DRAW_TO_WINDOW, PFD_MAIN_PLANE, PFD_SUPPORT_OPENGL,
        PFD_TYPE_RGBA, PIXELFORMATDESCRIPTOR, SetPixelFormat, wglCreateContext, wglDeleteContext, wglGetProcAddress,
        wglMakeCurrent,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryA};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WINDOW_EX_STYLE, WNDCLASSW, WS_OVERLAPPEDWINDOW,
    };
    use windows::core::{PCSTR, s, w};

    pub(super) type RawContext = HGLRC;

    /// The hidden window's procedure: it handles nothing itself.
    unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    /// The hidden window every context draws through.
    pub(super) struct Platform {
        hwnd: HWND,
        dc: HDC,
        opengl32: HMODULE,
    }

    impl Drop for Platform {
        fn drop(&mut self) {
            unsafe {
                let _ = wglMakeCurrent(self.dc, HGLRC::default());
                if !self.dc.is_invalid() {
                    let _ = ReleaseDC(Some(self.hwnd), self.dc);
                }
                if !self.hwnd.is_invalid() {
                    let _ = DestroyWindow(self.hwnd);
                }
                if !self.opengl32.is_invalid() {
                    let _ = FreeLibrary(self.opengl32);
                }
            }
        }
    }

    impl Platform {
        /// Always desktop OpenGL.
        pub(super) fn es(&self) -> bool {
            false
        }

        pub(super) fn new() -> Result<Self, String> {
            unsafe {
                let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
                let class = WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance.into(),
                    lpszClassName: w!("ZippWebGL"),
                    ..Default::default()
                };
                RegisterClassW(&class);
                let hwnd: HWND = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("ZippWebGL"),
                    w!("Zipp WebGL"),
                    WS_OVERLAPPEDWINDOW,
                    0,
                    0,
                    16,
                    16,
                    None,
                    None,
                    Some(instance.into()),
                    None,
                )
                .map_err(|e| e.to_string())?;
                let dc = GetDC(Some(hwnd));
                if dc.is_invalid() {
                    let _ = DestroyWindow(hwnd);
                    return Err("GetDC failed".into());
                }
                let pfd = PIXELFORMATDESCRIPTOR {
                    nSize: std::mem::size_of::<PIXELFORMATDESCRIPTOR>() as u16,
                    nVersion: 1,
                    dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
                    iPixelType: PFD_TYPE_RGBA,
                    cColorBits: 32,
                    cDepthBits: 24,
                    cStencilBits: 8,
                    iLayerType: PFD_MAIN_PLANE.0 as u8,
                    ..Default::default()
                };
                let format = ChoosePixelFormat(dc, &pfd);
                if format == 0 {
                    let _ = ReleaseDC(Some(hwnd), dc);
                    let _ = DestroyWindow(hwnd);
                    return Err("no pixel format".into());
                }
                if let Err(e) = SetPixelFormat(dc, format, &pfd) {
                    let _ = ReleaseDC(Some(hwnd), dc);
                    let _ = DestroyWindow(hwnd);
                    return Err(e.to_string());
                }
                let opengl32 = match LoadLibraryA(s!("opengl32.dll")) {
                    Ok(m) => m,
                    Err(e) => {
                        let _ = ReleaseDC(Some(hwnd), dc);
                        let _ = DestroyWindow(hwnd);
                        return Err(e.to_string());
                    }
                };
                Ok(Platform { hwnd, dc, opengl32 })
            }
        }

        pub(super) fn proc_address(&self, name: &str) -> *const c_void {
            let opengl32 = self.opengl32;
            let Ok(c) = CString::new(name) else {
                return std::ptr::null();
            };
            unsafe {
                let p = wglGetProcAddress(PCSTR(c.as_ptr() as *const u8)).map(|f| f as usize).unwrap_or(0);
                // wglGetProcAddress answers 1, 2, 3 or -1 for "not mine": the
                // OpenGL 1.1 entry points live in opengl32.dll itself.
                if p > 3 && p != usize::MAX {
                    return p as *const c_void;
                }
                GetProcAddress(opengl32, PCSTR(c.as_ptr() as *const u8)).map(|f| f as usize).unwrap_or(0) as *const c_void
            }
        }

        /// A new context, current.
        pub(super) unsafe fn create(&self) -> Result<RawContext, String> {
            unsafe {
                let hglrc = wglCreateContext(self.dc).map_err(|e| e.to_string())?;
                wglMakeCurrent(self.dc, hglrc).map_err(|e| e.to_string())?;
                Ok(hglrc)
            }
        }

        /// Make `raw` current, or none.
        pub(super) unsafe fn make_current(&self, raw: Option<RawContext>) -> bool {
            unsafe { wglMakeCurrent(self.dc, raw.unwrap_or_default()) }.is_ok()
        }

        pub(super) unsafe fn destroy(&self, raw: RawContext) {
            let _ = unsafe { wglDeleteContext(raw) };
        }
    }
}

/// Contexts through EGL on no surface at all (`EGL_MESA_platform_surfaceless`):
/// every canvas draws into framebuffers of its own, so none needs a window or
/// a display server. libEGL is opened when the first context is asked for, so
/// a machine without it still shows every page that does not use WebGL.
#[cfg(target_os = "linux")]
mod egl {
    use std::ffi::{CStr, CString, c_char, c_void};

    pub(super) type RawContext = *mut c_void;
    type Display = *mut c_void;
    type Config = *mut c_void;

    const EGL_NONE: i32 = 0x3038;
    const EGL_PLATFORM_SURFACELESS_MESA: u32 = 0x31DD;
    const EGL_OPENGL_API: u32 = 0x30A2;
    const EGL_OPENGL_ES_API: u32 = 0x30A0;
    const EGL_OPENGL_ES3_BIT: i32 = 0x0040;
    const EGL_CONTEXT_MAJOR_VERSION: i32 = 0x3098;
    const EGL_SURFACE_TYPE: i32 = 0x3033;
    const EGL_PBUFFER_BIT: i32 = 0x0001;
    const EGL_RENDERABLE_TYPE: i32 = 0x3040;
    const EGL_OPENGL_BIT: i32 = 0x0008;
    const EGL_RED_SIZE: i32 = 0x3024;
    const EGL_GREEN_SIZE: i32 = 0x3023;
    const EGL_BLUE_SIZE: i32 = 0x3022;
    const EGL_ALPHA_SIZE: i32 = 0x3021;
    const EGL_DEPTH_SIZE: i32 = 0x3025;
    const EGL_STENCIL_SIZE: i32 = 0x3026;
    const EGL_VENDOR: i32 = 0x3053;

    /// libEGL's display, and the entry points used after it is set up.
    pub(super) struct Platform {
        _lib: libloading::Library,
        display: Display,
        config: Config,
        get_proc_address: unsafe extern "C" fn(*const c_char) -> *const c_void,
        create_context: unsafe extern "C" fn(Display, Config, RawContext, *const i32) -> RawContext,
        make_current: unsafe extern "C" fn(Display, *mut c_void, *mut c_void, RawContext) -> u32,
        destroy_context: unsafe extern "C" fn(Display, RawContext) -> u32,
        get_error: unsafe extern "C" fn() -> i32,
        /// OpenGL ES 3 contexts, not desktop OpenGL ones.
        es: bool,
    }

    impl Platform {
        pub(super) fn new() -> Result<Self, String> {
            unsafe {
                let lib = libloading::Library::new("libEGL.so.1").map_err(|e| e.to_string())?;
                macro_rules! sym {
                    ($name:literal) => {
                        *lib.get(concat!($name, "\0").as_bytes()).map_err(|e| format!("{}: {e}", $name))?
                    };
                }
                let get_platform_display: unsafe extern "C" fn(u32, *mut c_void, *const isize) -> Display =
                    sym!("eglGetPlatformDisplay");
                let initialize: unsafe extern "C" fn(Display, *mut i32, *mut i32) -> u32 = sym!("eglInitialize");
                let bind_api: unsafe extern "C" fn(u32) -> u32 = sym!("eglBindAPI");
                let choose_config: unsafe extern "C" fn(Display, *const i32, *mut Config, i32, *mut i32) -> u32 =
                    sym!("eglChooseConfig");
                let query_string: unsafe extern "C" fn(Display, i32) -> *const c_char = sym!("eglQueryString");
                let get_error: unsafe extern "C" fn() -> i32 = sym!("eglGetError");

                let display = get_platform_display(EGL_PLATFORM_SURFACELESS_MESA, std::ptr::null_mut(), [EGL_NONE as isize].as_ptr());
                if display.is_null() {
                    return Err(format!("no surfaceless EGL display (0x{:x})", get_error()));
                }
                let (mut major, mut minor) = (0, 0);
                if initialize(display, &mut major, &mut minor) == 0 {
                    return Err(format!("eglInitialize: 0x{:x}", get_error()));
                }
                let choose = |renderable: i32| {
                    let attributes = [
                        EGL_RENDERABLE_TYPE, renderable,
                        EGL_SURFACE_TYPE, EGL_PBUFFER_BIT,
                        EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_ALPHA_SIZE, 8,
                        EGL_DEPTH_SIZE, 24, EGL_STENCIL_SIZE, 8,
                        EGL_NONE,
                    ];
                    let (mut config, mut count) = (std::ptr::null_mut(), 0);
                    if choose_config(display, attributes.as_ptr(), &mut config, 1, &mut count) == 0 || count < 1 {
                        // Mesa takes a context with no config (EGL_KHR_no_config_context);
                        // the canvases never draw to a surface that would need one.
                        config = std::ptr::null_mut();
                    }
                    config
                };
                let mut platform = Platform {
                    get_proc_address: sym!("eglGetProcAddress"),
                    create_context: sym!("eglCreateContext"),
                    make_current: sym!("eglMakeCurrent"),
                    destroy_context: sym!("eglDestroyContext"),
                    get_error,
                    display,
                    config: std::ptr::null_mut(),
                    es: false,
                    _lib: lib,
                };
                let wanted = std::env::var("ZIPP_WEBGL_API").unwrap_or_default();
                if wanted != "es" && bind_api(EGL_OPENGL_API) != 0 {
                    platform.config = choose(EGL_OPENGL_BIT);
                    // Desktop OpenGL older than 3.3 cannot compile WebGL 2's
                    // shaders as GLSL 3.30: OpenGL ES, then, unless asked not to.
                    let version = platform.probe_version();
                    match version {
                        Some((major, minor)) if (major, minor) < (3, 3) && wanted != "gl" => {
                            crate::blog!("[WEBGL] desktop OpenGL is {major}.{minor}, older than 3.3: OpenGL ES instead");
                            platform.es = true;
                        }
                        None if wanted != "gl" => {
                            crate::blog!("[WEBGL] no desktop OpenGL context: OpenGL ES instead");
                            platform.es = true;
                        }
                        _ => {}
                    }
                } else if wanted == "gl" {
                    return Err("this EGL has no desktop OpenGL".into());
                } else {
                    platform.es = true;
                }
                if platform.es {
                    if bind_api(EGL_OPENGL_ES_API) == 0 {
                        return Err("this EGL has neither desktop OpenGL 3.3 nor OpenGL ES".into());
                    }
                    platform.config = choose(EGL_OPENGL_ES3_BIT);
                }
                let vendor = query_string(display, EGL_VENDOR);
                let vendor = if vendor.is_null() { "?".into() } else { CStr::from_ptr(vendor).to_string_lossy() };
                let api = if platform.es { "OpenGL ES" } else { "OpenGL" };
                crate::blog!("[WEBGL] EGL {major}.{minor} ({vendor}), surfaceless, {api}");
                Ok(platform)
            }
        }

        pub(super) fn es(&self) -> bool {
            self.es
        }

        /// The desktop OpenGL version a context would have, from one made
        /// and thrown away.
        unsafe fn probe_version(&self) -> Option<(u32, u32)> {
            use glow::HasContext as _;
            unsafe {
                let raw = self.create().ok()?;
                let gl = glow::Context::from_loader_function(|name| self.proc_address(name));
                let version = gl.version();
                let found = (version.major, version.minor);
                drop(gl);
                self.make_current(None);
                self.destroy(raw);
                Some(found)
            }
        }

        pub(super) fn proc_address(&self, name: &str) -> *const c_void {
            let Ok(c) = CString::new(name) else {
                return std::ptr::null();
            };
            unsafe { (self.get_proc_address)(c.as_ptr()) }
        }

        /// A new context, current. With no version asked for, Mesa gives the
        /// newest compatibility profile it has, as WGL's legacy contexts do;
        /// OpenGL ES is asked for as 3, and comes as the newest it has.
        pub(super) unsafe fn create(&self) -> Result<RawContext, String> {
            unsafe {
                let attributes: &[i32] = if self.es { &[EGL_CONTEXT_MAJOR_VERSION, 3, EGL_NONE] } else { &[EGL_NONE] };
                let raw = (self.create_context)(self.display, self.config, std::ptr::null_mut(), attributes.as_ptr());
                if raw.is_null() {
                    return Err(format!("eglCreateContext: 0x{:x}", (self.get_error)()));
                }
                if !self.make_current(Some(raw)) {
                    let error = (self.get_error)();
                    self.destroy(raw);
                    return Err(format!("eglMakeCurrent: 0x{error:x}"));
                }
                Ok(raw)
            }
        }

        /// Make `raw` current, or none; there is never a surface.
        pub(super) unsafe fn make_current(&self, raw: Option<RawContext>) -> bool {
            let none = std::ptr::null_mut();
            unsafe { (self.make_current)(self.display, none, none, raw.unwrap_or(none)) != 0 }
        }

        pub(super) unsafe fn destroy(&self, raw: RawContext) {
            unsafe { (self.destroy_context)(self.display, raw) };
        }
    }
}
