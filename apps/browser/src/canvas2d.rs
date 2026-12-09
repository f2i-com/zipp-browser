//! Canvas 2D (`getContext("2d")`), drawn on the CPU with tiny-skia.
//!
//! The page side is `canvas2d_shim.js`: a `CanvasRenderingContext2D` that
//! records its calls into a batch, sent with the `c2d` host call at the end of
//! each frame and whenever a call needs an answer (`getImageData`,
//! `measureText`, `toDataURL`). Here each canvas is a pixmap with the drawing
//! state the spec gives it -- transform, styles, clip, the current path, the
//! save/restore stack -- and `present` hands its picture to the canvas element
//! (`canvas::push_frame`), as WebGL's frames are.
//!
//! Paths are kept in device space, each point transformed as it is added, as
//! the spec has it; strokes are made in the user space of the moment, so line
//! widths scale with the transform. Text comes from the embedded Liberation
//! faces (zipp-dom's), its glyph outlines filled as paths, without shaping or
//! kerning. Shadows and filters are not drawn.

use std::cell::RefCell;
use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::sync::Arc;

use serde_json::Value as Json;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, MetadataProvider};
use tiny_skia::{
    BlendMode, Color, FillRule, FilterQuality, GradientStop, IntRect, IntSize, LineCap, LineJoin, LinearGradient, Mask,
    Paint, Path, PathBuilder, Pattern, Pixmap, Point, RadialGradient, Shader, SpreadMode, Stroke, StrokeDash,
    Transform,
};
use zipp_vm::embed::HostCtx;

use crate::canvas::Frame;

/// A path, in device space: tiny-skia's builder cannot be read back or
/// reused, and a canvas fills and strokes the same path.
#[derive(Clone, Default)]
struct SegPath {
    segs: Vec<Seg>,
    /// The current point, and where the current subpath began.
    current: Option<Point>,
    start: Option<Point>,
}

#[derive(Clone, Copy)]
enum Seg {
    Move(Point),
    Line(Point),
    Quad(Point, Point),
    Cubic(Point, Point, Point),
    Close,
}

fn map(t: &Transform, x: f32, y: f32) -> Point {
    Point::from_xy(t.sx * x + t.kx * y + t.tx, t.ky * x + t.sy * y + t.ty)
}

impl SegPath {
    fn clear(&mut self) {
        self.segs.clear();
        self.current = None;
        self.start = None;
    }
    fn move_to(&mut self, p: Point) {
        self.segs.push(Seg::Move(p));
        self.current = Some(p);
        self.start = Some(p);
    }
    /// A line, or (with no current point) the start of a subpath.
    fn line_to(&mut self, p: Point) {
        if self.current.is_none() {
            return self.move_to(p);
        }
        self.segs.push(Seg::Line(p));
        self.current = Some(p);
    }
    fn quad_to(&mut self, c: Point, p: Point) {
        if self.current.is_none() {
            self.move_to(c);
        }
        self.segs.push(Seg::Quad(c, p));
        self.current = Some(p);
    }
    fn cubic_to(&mut self, c1: Point, c2: Point, p: Point) {
        if self.current.is_none() {
            self.move_to(c1);
        }
        self.segs.push(Seg::Cubic(c1, c2, p));
        self.current = Some(p);
    }
    fn close(&mut self) {
        if self.current.is_some() {
            self.segs.push(Seg::Close);
            self.current = self.start;
        }
    }

    fn to_path(&self) -> Option<Path> {
        let mut b = PathBuilder::new();
        let ok = |p: Point| p.x.is_finite() && p.y.is_finite();
        for seg in &self.segs {
            match *seg {
                Seg::Move(p) => {
                    if !ok(p) { return None; }
                    b.move_to(p.x, p.y);
                }
                Seg::Line(p) => {
                    if !ok(p) { return None; }
                    b.line_to(p.x, p.y);
                }
                Seg::Quad(c, p) => {
                    if !ok(c) || !ok(p) { return None; }
                    b.quad_to(c.x, c.y, p.x, p.y);
                }
                Seg::Cubic(c1, c2, p) => {
                    if !ok(c1) || !ok(c2) || !ok(p) { return None; }
                    b.cubic_to(c1.x, c1.y, c2.x, c2.y, p.x, p.y);
                }
                Seg::Close => b.close(),
            }
        }
        b.finish()
    }

    /// An arc of the ellipse at (cx, cy), in user space under `t`, from
    /// angle `a0` round to `a1`, joined to the path by a line.
    #[allow(clippy::too_many_arguments)]
    fn ellipse(&mut self, t: &Transform, cx: f32, cy: f32, rx: f32, ry: f32, rotation: f32, a0: f32, a1: f32, ccw: bool) {
        if !(cx.is_finite() && cy.is_finite() && rx.is_finite() && ry.is_finite()
            && rotation.is_finite() && a0.is_finite() && a1.is_finite())
        {
            return;
        }
        let mut sweep = a1 - a0;
        if !sweep.is_finite() {
            sweep = if ccw { -TAU } else { TAU };
        } else if !ccw {
            sweep = if sweep >= TAU { TAU } else { sweep.rem_euclid(TAU) };
        } else {
            sweep = if -sweep >= TAU { -TAU } else { -(-sweep).rem_euclid(TAU) };
        }
        if !sweep.is_finite() {
            return;
        }
        let (rs, rc) = rotation.sin_cos();
        let point = |a: f32| {
            let (s, c) = a.sin_cos();
            let (x, y) = (rx * c, ry * s);
            map(t, cx + x * rc - y * rs, cy + x * rs + y * rc)
        };
        let tangent = |a: f32, k: f32| {
            let (s, c) = a.sin_cos();
            let (x, y) = (-rx * s * k, ry * c * k);
            (x * rc - y * rs, x * rs + y * rc)
        };
        let first = point(a0);
        if self.current.is_some() {
            self.line_to(first);
        } else {
            self.move_to(first);
        }
        if sweep == 0.0 {
            return;
        }
        let n = (sweep.abs() / FRAC_PI_2).ceil().max(1.0) as usize;
        let step = sweep / n as f32;
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        let mut a = a0;
        for _ in 0..n {
            let b = a + step;
            let (s0, c0) = a.sin_cos();
            let (s1, c1) = b.sin_cos();
            let (x0, y0) = (rx * c0, ry * s0);
            let (x1, y1) = (rx * c1, ry * s1);
            let (d0x, d0y) = tangent(a, k);
            let (d1x, d1y) = tangent(b, k);
            let p0 = (cx + x0 * rc - y0 * rs, cy + x0 * rs + y0 * rc);
            let p1 = (cx + x1 * rc - y1 * rs, cy + x1 * rs + y1 * rc);
            self.cubic_to(map(t, p0.0 + d0x, p0.1 + d0y), map(t, p1.0 - d1x, p1.1 - d1y), map(t, p1.0, p1.1));
            a = b;
        }
    }
}

#[derive(Clone)]
enum Style {
    Color(Color),
    Gradient(u32),
    Pattern(u32),
}

#[derive(Clone, Copy, PartialEq)]
enum Align {
    Left,
    Right,
    Center,
}

#[derive(Clone)]
struct Font {
    size: f32,
    bold: bool,
    italic: bool,
    family: String,
}

impl Font {
    /// A CSS `font` shorthand: `italic bold 16px/1.2 "Fira Code", monospace`.
    fn parse(css: &str) -> Option<Font> {
        let mut font = Font { size: 10.0, bold: false, italic: false, family: "sans-serif".into() };
        let mut rest = css.trim();
        loop {
            let (word, after) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            let lower = word.to_ascii_lowercase();
            let size = lower.split('/').next().unwrap_or("");
            if let Some(px) = size.strip_suffix("px") {
                font.size = px.parse().ok()?;
            } else if let Some(pt) = size.strip_suffix("pt") {
                font.size = pt.parse::<f32>().ok()? * 4.0 / 3.0;
            } else if let Some(em) = size.strip_suffix("em").or_else(|| size.strip_suffix("rem")) {
                font.size = em.parse::<f32>().ok()? * 16.0;
            } else if let Some(pc) = size.strip_suffix('%') {
                font.size = pc.parse::<f32>().ok()? * 0.16;
            } else {
                match lower.as_str() {
                    "italic" | "oblique" => font.italic = true,
                    "bold" | "bolder" | "600" | "700" | "800" | "900" => font.bold = true,
                    "normal" | "lighter" | "100" | "200" | "300" | "400" | "500" | "small-caps" => {}
                    _ => return None,
                }
                rest = after.trim_start();
                continue;
            }
            if !font.size.is_finite() || font.size <= 0.0 {
                return None;
            }
            font.size = font.size.min(10_000.0);
            font.family = after.trim().to_string();
            return Some(font);
        }
    }
}

#[derive(Clone, Copy)]
enum Baseline {
    Alphabetic,
    Top,
    Hanging,
    Middle,
    Bottom,
}

#[derive(Clone)]
struct State {
    transform: Transform,
    fill: Style,
    stroke: Style,
    line_width: f32,
    line_cap: LineCap,
    line_join: LineJoin,
    miter_limit: f32,
    dash: Vec<f32>,
    dash_offset: f32,
    alpha: f32,
    blend: BlendMode,
    font: Font,
    align: Align,
    baseline: Baseline,
    smoothing: bool,
    clip: Option<Arc<Mask>>,
}

impl Default for State {
    fn default() -> Self {
        State {
            transform: Transform::identity(),
            fill: Style::Color(Color::BLACK),
            stroke: Style::Color(Color::BLACK),
            line_width: 1.0,
            line_cap: LineCap::Butt,
            line_join: LineJoin::Miter,
            miter_limit: 10.0,
            dash: Vec::new(),
            dash_offset: 0.0,
            alpha: 1.0,
            blend: BlendMode::SourceOver,
            font: Font { size: 10.0, bold: false, italic: false, family: "sans-serif".into() },
            align: Align::Left,
            baseline: Baseline::Alphabetic,
            smoothing: true,
            clip: None,
        }
    }
}

struct Canvas2D {
    flid: u32,
    pixmap: Pixmap,
    opaque: bool,
    state: State,
    stack: Vec<State>,
    path: SegPath,
}

enum GradientKind {
    Linear(f32, f32, f32, f32),
    Radial(f32, f32, f32, f32, f32, f32),
    Conic,
}

struct Gradient {
    kind: GradientKind,
    stops: Vec<(f32, Color)>,
}

struct PatternSource {
    pixmap: Arc<Pixmap>,
    repeat: bool,
}

thread_local! {
    static CANVASES: RefCell<HashMap<(u64, u32), Canvas2D>> = RefCell::new(HashMap::new());
    static GRADIENTS: RefCell<HashMap<(u64, u32), Gradient>> = RefCell::new(HashMap::new());
    static PATTERNS: RefCell<HashMap<(u64, u32), PatternSource>> = RefCell::new(HashMap::new());
    /// Decoded images, by `(scope, url)`, for `drawImage` and patterns.
    static IMAGES: RefCell<HashMap<(u64, String), Arc<Pixmap>>> = RefCell::new(HashMap::new());
}

/// Drop cached decoded images on the current thread (used on Clear Cache).
pub(crate) fn clear_image_cache() {
    IMAGES.with(|i| i.borrow_mut().clear());
}

/// Release all Canvas 2D host resources owned by a document scope.
pub(crate) fn drop_scope(scope: u64) {
    if scope == 0 {
        return;
    }
    CANVASES.with(|c| c.borrow_mut().retain(|(s, _), _| *s != scope));
    GRADIENTS.with(|g| g.borrow_mut().retain(|(s, _), _| *s != scope));
    PATTERNS.with(|p| p.borrow_mut().retain(|(s, _), _| *s != scope));
    IMAGES.with(|i| i.borrow_mut().retain(|(s, _), _| *s != scope));
}

#[derive(Default)]
struct Reply {
    result: String,
    bytes: Option<Vec<u8>>,
    error: Option<String>,
}

/// `__zippHostCall("c2d", context, batch, payloadLength)`.
pub(crate) fn host_call(ctx: &mut dyn HostCtx, args: &[String]) -> Result<String, String> {
    let context: u32 = args.first().and_then(|a| a.parse().ok()).ok_or("Error: c2d: no context")?;
    let cmds: Vec<Json> = match serde_json::from_str(args.get(1).map(String::as_str).unwrap_or("[]")) {
        Ok(Json::Array(c)) => c,
        _ => return Err("Error: c2d: malformed batch".into()),
    };
    let len: usize = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(0);
    let payload: &[u8] = if len > 0 {
        let (addr, count, kind) = ctx.typed_array_region("__zippHostBytes")?;
        if kind != 1 || count < len || addr == 0 {
            return Err("Error: c2d: __zippHostBytes is not the batch's bytes".into());
        }
        // SAFETY: the engine pinned `count` bytes at `addr` for this synchronous call;
        // `run()` only reads `payload` before any write-back below.
        unsafe { std::slice::from_raw_parts(addr as *const u8, len) }
    } else {
        &[]
    };
    let mut reply = Reply::default();
    let scope = crate::async_fetch::current_scope();
    let mut i = 0;
    while i < cmds.len() {
        let op = cmds[i].get(0).and_then(Json::as_str).unwrap_or("");
        if matches!(op, "reset" | "create" | "gradient" | "stop" | "pattern" | "drawImage") {
            if let Err(e) = run(context, &cmds[i], payload, &mut reply) {
                reply.error = Some(format!("{op}: {e}"));
            }
            i += 1;
            continue;
        }
        // Hoist the `CANVASES` RefCell borrow + HashMap lookup across runs of
        // standard drawing commands so 100-command frames do 1 lookup, not 100.
        CANVASES.with(|c| {
            let mut canvases = c.borrow_mut();
            while i < cmds.len() {
                let cmd = &cmds[i];
                let op = cmd.get(0).and_then(Json::as_str).unwrap_or("");
                if matches!(op, "reset" | "create" | "gradient" | "stop" | "pattern" | "drawImage") {
                    break;
                }
                match canvases.get_mut(&(scope, context)) {
                    Some(canvas) => {
                        if let Err(e) = run_on_canvas(canvas, op, cmd, payload, None, &mut reply) {
                            reply.error = Some(format!("{op}: {e}"));
                        }
                    }
                    None => {
                        reply.error = Some(format!("{op}: no such canvas"));
                    }
                }
                i += 1;
            }
        });
    }
    if let Some(error) = reply.error {
        crate::blog!("[CANVAS] {error}");
        crate::console::push(crate::console::Level::Error, format!("Canvas 2D: {error}"));
    }
    if let Some(bytes) = reply.bytes {
        let (addr, count, kind) = ctx.typed_array_region("__zippHostBytes")?;
        let copy_len = bytes.len().min(count);
        if kind == 1 && copy_len > 0 && addr != 0 {
            // SAFETY: as above; never more than the array holds.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, copy_len) };
        }
    }
    Ok(reply.result)
}

fn new_pixmap(w: f64, h: f64) -> Pixmap {
    Pixmap::new((w.max(1.0) as u32).min(16384), (h.max(1.0) as u32).min(16384))
        .unwrap_or_else(|| Pixmap::new(1, 1).unwrap())
}

thread_local! {
    static COLOR_CACHE: RefCell<HashMap<String, Option<Color>>> = RefCell::new(HashMap::new());
}

fn parse_color(css: &str) -> Option<Color> {
    let trimmed = css.trim();
    COLOR_CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        if let Some(&hit) = map.get(trimmed) {
            return hit;
        }
        let res = color::parse_color(trimmed).ok().map(|parsed| {
            let c = parsed.to_alpha_color::<color::Srgb>().to_rgba8();
            Color::from_rgba8(c.r, c.g, c.b, c.a)
        });
        if map.len() >= 1024 {
            map.clear();
        }
        map.insert(trimmed.to_string(), res);
        res
    })
}

fn blend_mode(name: &str) -> Option<BlendMode> {
    Some(match name {
        "source-over" => BlendMode::SourceOver,
        "source-in" => BlendMode::SourceIn,
        "source-out" => BlendMode::SourceOut,
        "source-atop" => BlendMode::SourceAtop,
        "destination-over" => BlendMode::DestinationOver,
        "destination-in" => BlendMode::DestinationIn,
        "destination-out" => BlendMode::DestinationOut,
        "destination-atop" => BlendMode::DestinationAtop,
        "lighter" => BlendMode::Plus,
        "copy" => BlendMode::Source,
        "xor" => BlendMode::Xor,
        "multiply" => BlendMode::Multiply,
        "screen" => BlendMode::Screen,
        "overlay" => BlendMode::Overlay,
        "darken" => BlendMode::Darken,
        "lighten" => BlendMode::Lighten,
        "color-dodge" => BlendMode::ColorDodge,
        "color-burn" => BlendMode::ColorBurn,
        "hard-light" => BlendMode::HardLight,
        "soft-light" => BlendMode::SoftLight,
        "difference" => BlendMode::Difference,
        "exclusion" => BlendMode::Exclusion,
        "hue" => BlendMode::Hue,
        "saturation" => BlendMode::Saturation,
        "color" => BlendMode::Color,
        "luminosity" => BlendMode::Luminosity,
        _ => return None,
    })
}

/// An image's pixels from its URL, decoded once per document scope and kept.
fn image(scope: u64, url: &str) -> Result<Arc<Pixmap>, String> {
    let key = (scope, url.to_string());
    if let Some(found) = IMAGES.with(|i| i.borrow().get(&key).cloned()) {
        return Ok(found);
    }
    let (_, raw) = crate::fetch_bytes_for_page(url)?;
    let pixmap = if let Ok(img) = image::load_from_memory(&raw) {
        let rgba = img.to_rgba8();
        let (w, h) = (rgba.width(), rgba.height());
        let mut data = rgba.into_raw();
        for px in data.chunks_exact_mut(4) {
            let a = px[3] as u32;
            for c in &mut px[..3] {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
        Arc::new(
            Pixmap::from_vec(data, IntSize::from_wh(w.max(1), h.max(1)).ok_or("empty image")?).ok_or("bad image")?,
        )
    } else {
        #[cfg(feature = "svg")]
        if let Some(svg_pixmap) = zipp_renderer::rasterize_svg(&raw) {
            Arc::new(svg_pixmap)
        } else {
            return Err(format!("image {url}: unsupported image format"));
        }
        #[cfg(not(feature = "svg"))]
        return Err(format!("image {url}: unsupported image format"));
    };
    IMAGES.with(|i| {
        let mut map = i.borrow_mut();
        if map.len() >= 256
            && let Some(evict) = map.keys().next().cloned()
        {
            map.remove(&evict);
        }
        map.insert(key, pixmap.clone());
    });
    Ok(pixmap)
}

/// What a `drawImage` or `createPattern` source names: an image's URL, or
/// another canvas in the same document scope.
fn source(scope: u64, src: &Json) -> Result<Arc<Pixmap>, String> {
    if let Some(url) = src.get("url").and_then(Json::as_str) {
        return image(scope, url);
    }
    if let Some(id) = src.get("canvas").and_then(Json::as_f64) {
        return CANVASES.with(|c| c.borrow().get(&(scope, id as u32)).map(|c| Arc::new(c.pixmap.clone())))
            .ok_or_else(|| "no such canvas".to_string());
    }
    Err("unsupported image source".into())
}

fn premultiply_into(out: &mut [u8], straight: &[u8]) {
    for (o, s) in out.chunks_exact_mut(4).zip(straight.chunks_exact(4)) {
        let a = s[3] as u32;
        o[0] = ((s[0] as u32 * a + 127) / 255) as u8;
        o[1] = ((s[1] as u32 * a + 127) / 255) as u8;
        o[2] = ((s[2] as u32 * a + 127) / 255) as u8;
        o[3] = s[3];
    }
}

fn demultiply(px: &[u8]) -> [u8; 4] {
    match px[3] {
        0 => [0, 0, 0, 0],
        255 => [px[0], px[1], px[2], 255],
        a => {
            let un = |c: u8| ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8;
            [un(px[0]), un(px[1]), un(px[2]), a]
        }
    }
}

/// Maximum single `getImageData` allocation (256 MiB, matching WebGL `MAX_READ_BYTES`).
const MAX_READ_BYTES: usize = 256 * 1024 * 1024;

/// The pixmap's pixels, straight alpha, `x, y, w, h` of them (outside is
/// transparent).
fn read_pixels(pixmap: &Pixmap, x: i32, y: i32, w: i32, h: i32) -> Result<Vec<u8>, String> {
    let (pw, ph) = (pixmap.width() as i32, pixmap.height() as i32);
    let data = pixmap.data();
    let (w, h) = (w.max(0), h.max(0));
    let byte_len = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "getImageData: size overflow".to_string())?;
    if byte_len > MAX_READ_BYTES {
        return Err("getImageData: requested region too large".into());
    }
    let mut out = vec![0u8; byte_len];
    if w == 0 || h == 0 {
        return Ok(out);
    }
    // Precomputed fixed-point reciprocals for fast division-free unpremultiplication:
    // `(c * UNPREMUL_RECIP[a] + (1 << 15)) >> 16` matches `(c * 255 + a / 2) / a` across 0..=255.
    const UNPREMUL_RECIP: [u32; 256] = {
        let mut t = [0u32; 256];
        let mut a = 1usize;
        while a < 256 {
            t[a] = ((255u32 << 16) + (a as u32 / 2)) / (a as u32);
            a += 1;
        }
        t
    };
    // Fast path for in-bounds rectangles (including full-canvas `present()`).
    if x >= 0
        && y >= 0
        && x.checked_add(w).is_some_and(|e| e <= pw)
        && y.checked_add(h).is_some_and(|e| e <= ph)
    {
        let src_stride = (pw as usize) * 4;
        let dst_stride = (w as usize) * 4;
        let x_off = (x as usize) * 4;
        for row in 0..h as usize {
            let src_row = &data[(y as usize + row) * src_stride + x_off..][..dst_stride];
            let dst_row = &mut out[row * dst_stride..][..dst_stride];
            // Opaque rows (common in full-canvas games/charts) are already identical in straight RGBA.
            if src_row.chunks_exact(4).all(|s| s[3] == 255) {
                dst_row.copy_from_slice(src_row);
                continue;
            }
            for (d, s) in dst_row.chunks_exact_mut(4).zip(src_row.chunks_exact(4)) {
                match s[3] {
                    255 => d.copy_from_slice(s),
                    0 => {}
                    a => {
                        let recip = UNPREMUL_RECIP[a as usize];
                        d[0] = (((s[0] as u32 * recip + 0x8000) >> 16).min(255)) as u8;
                        d[1] = (((s[1] as u32 * recip + 0x8000) >> 16).min(255)) as u8;
                        d[2] = (((s[2] as u32 * recip + 0x8000) >> 16).min(255)) as u8;
                        d[3] = a;
                    }
                }
            }
        }
        return Ok(out);
    }
    for row in 0..h {
        let Some(sy) = y.checked_add(row) else {
            continue;
        };
        if sy < 0 || sy >= ph {
            continue;
        }
        for col in 0..w {
            let Some(sx) = x.checked_add(col) else {
                continue;
            };
            if sx < 0 || sx >= pw {
                continue;
            }
            let at = ((sy as usize) * (pw as usize) + (sx as usize)) * 4;
            let to = ((row as usize) * (w as usize) + (col as usize)) * 4;
            out[to..to + 4].copy_from_slice(&demultiply(&data[at..at + 4]));
        }
    }
    Ok(out)
}

struct GlyphPen<'a> {
    path: &'a mut SegPath,
    t: Transform,
}

impl OutlinePen for GlyphPen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path.move_to(map(&self.t, x, y));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.path.line_to(map(&self.t, x, y));
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.path.quad_to(map(&self.t, cx0, cy0), map(&self.t, x, y));
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.path.cubic_to(map(&self.t, cx0, cy0), map(&self.t, cx1, cy1), map(&self.t, x, y));
    }
    fn close(&mut self) {
        self.path.close();
    }
}

/// Text laid out in a line: its advance, ascent and descent (both positive),
/// and its outline in user space with its origin at (`x`, `y`) per the
/// state's alignment and baseline, squeezed to `max_width` if given.
fn text(state: &State, s: &str, x: f32, y: f32, max_width: Option<f32>) -> (f32, f32, f32, SegPath) {
    let bytes = zipp_dom::fonts::embedded_face(&state.font.family, state.font.bold, state.font.italic);
    let mut path = SegPath::default();
    let Ok(font) = FontRef::new(bytes) else {
        return (0.0, 0.0, 0.0, path);
    };
    let size = Size::new(state.font.size);
    let location = LocationRef::default();
    let metrics = font.metrics(size, location);
    let (ascent, descent) = (metrics.ascent, -metrics.descent);
    let charmap = font.charmap();
    let glyph_metrics = font.glyph_metrics(size, location);
    let glyphs: Vec<_> = s
        .chars()
        .map(|c| {
            let gid = charmap.map(c).unwrap_or_default();
            (gid, glyph_metrics.advance_width(gid).unwrap_or(0.0))
        })
        .collect();
    let width: f32 = glyphs.iter().map(|(_, a)| a).sum();
    let squeeze = match max_width {
        Some(max) if max > 0.0 && width > max => max / width,
        _ => 1.0,
    };
    let shown = width * squeeze;
    let x0 = x - match state.align {
        Align::Left => 0.0,
        Align::Right => shown,
        Align::Center => shown / 2.0,
    };
    let y0 = y + match state.baseline {
        Baseline::Top => ascent,
        Baseline::Hanging => ascent * 0.8,
        Baseline::Middle => (ascent - descent) / 2.0,
        Baseline::Bottom => -descent,
        Baseline::Alphabetic => 0.0,
    };
    let outlines = font.outline_glyphs();
    let mut pen_x = 0.0;
    for (gid, advance) in glyphs {
        if let Some(glyph) = outlines.get(gid) {
            // Font units are y-up; the canvas is y-down.
            let t = Transform::from_row(squeeze, 0.0, 0.0, -1.0, x0 + pen_x * squeeze, y0);
            let mut pen = GlyphPen { path: &mut path, t };
            let _ = glyph.draw(DrawSettings::unhinted(size, location), &mut pen);
            path.current = None;
        }
        pen_x += advance;
    }
    (shown, ascent, descent, path)
}

impl Canvas2D {
    fn new(flid: u32, w: f64, h: f64, opaque: bool) -> Self {
        let mut pixmap = new_pixmap(w, h);
        if opaque {
            pixmap.fill(Color::BLACK);
        }
        Canvas2D { flid, pixmap, opaque, state: State::default(), stack: Vec::new(), path: SegPath::default() }
    }

    /// Run `draw` with a paint for `style` under the current state.
    fn with_paint(&mut self, style: &Style, draw: impl FnOnce(&mut Pixmap, &Paint, Option<&Mask>)) {
        let scope = crate::async_fetch::current_scope();
        let state = &self.state;
        let alpha = state.alpha;
        let pattern = match style {
            Style::Pattern(id) => PATTERNS.with(|p| p.borrow().get(&(scope, *id)).map(|p| (p.pixmap.clone(), p.repeat))),
            _ => None,
        };
        let quality = if state.smoothing { FilterQuality::Bilinear } else { FilterQuality::Nearest };
        let shader = match style {
            Style::Color(c) => {
                let mut c = *c;
                c.apply_opacity(alpha);
                Some(Shader::SolidColor(c))
            }
            Style::Gradient(id) => GRADIENTS.with(|g| {
                let g = g.borrow();
                let gradient = g.get(&(scope, *id))?;
                let stops: Vec<GradientStop> = gradient
                    .stops
                    .iter()
                    .map(|&(at, mut c)| {
                        c.apply_opacity(alpha);
                        GradientStop::new(at, c)
                    })
                    .collect();
                if stops.is_empty() {
                    return None;
                }
                if stops.len() == 1 {
                    let mut c = gradient.stops[0].1;
                    c.apply_opacity(alpha);
                    return Some(Shader::SolidColor(c));
                }
                match gradient.kind {
                    GradientKind::Linear(x0, y0, x1, y1) => LinearGradient::new(
                        Point::from_xy(x0, y0),
                        Point::from_xy(x1, y1),
                        stops,
                        SpreadMode::Pad,
                        state.transform,
                    ),
                    GradientKind::Radial(x0, y0, r0, x1, y1, r1) => {
                        // tiny-skia's radial gradient starts at a point: fold a
                        // start radius into the stops.
                        let inner = if r1 > 0.0 { (r0 / r1).clamp(0.0, 1.0) } else { 0.0 };
                        let stops = stops
                            .into_iter()
                            .zip(gradient.stops.iter())
                            .map(|(_, &(at, mut c))| {
                                c.apply_opacity(alpha);
                                GradientStop::new(inner + at * (1.0 - inner), c)
                            })
                            .collect();
                        RadialGradient::new(Point::from_xy(x0, y0), Point::from_xy(x1, y1), r1, stops, SpreadMode::Pad, state.transform)
                    }
                    // No sweep shader: the first stop's colour, as for a page's
                    // conic gradients.
                    GradientKind::Conic => {
                        let mut c = gradient.stops[0].1;
                        c.apply_opacity(alpha);
                        Some(Shader::SolidColor(c))
                    }
                }
            }),
            Style::Pattern(_) => pattern.as_ref().map(|(pixmap, repeat)| {
                let spread = if *repeat { SpreadMode::Repeat } else { SpreadMode::Pad };
                Pattern::new(pixmap.as_ref().as_ref(), spread, quality, alpha, state.transform)
            }),
        };
        let Some(shader) = shader else {
            return;
        };
        let paint = Paint { shader, blend_mode: state.blend, anti_alias: true, force_hq_pipeline: false };
        let clip = state.clip.clone();
        draw(&mut self.pixmap, &paint, clip.as_deref());
    }

    fn fill_skia_path(&mut self, path: &Path, rule: FillRule) {
        let style = self.state.fill.clone();
        self.with_paint(&style, |pixmap, paint, clip| {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pixmap.fill_path(path, paint, rule, Transform::identity(), clip);
            }));
        });
    }

    fn stroke(&self) -> Stroke {
        let s = &self.state;
        Stroke {
            width: s.line_width,
            miter_limit: s.miter_limit,
            line_cap: s.line_cap,
            line_join: s.line_join,
            dash: if s.dash.is_empty() { None } else { StrokeDash::new(s.dash.clone(), s.dash_offset) },
        }
    }

    /// Stroke a device-space path in the user space of the moment.
    fn stroke_skia_path(&mut self, path: &Path) {
        let t = self.state.transform;
        let stroke = self.stroke();
        let style = self.state.stroke.clone();
        if t.is_identity() {
            self.with_paint(&style, |pixmap, paint, clip| {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    pixmap.stroke_path(path, paint, &stroke, t, clip);
                }));
            });
            return;
        }
        let Some(inverse) = t.invert() else {
            return;
        };
        let Some(user) = path.clone().transform(inverse) else {
            return;
        };
        self.with_paint(&style, |pixmap, paint, clip| {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pixmap.stroke_path(&user, paint, &stroke, t, clip);
            }));
        });
    }

    fn axis_aligned_rect(&self, x: f32, y: f32, w: f32, h: f32) -> Option<tiny_skia::Rect> {
        if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite()) {
            return None;
        }
        let t = &self.state.transform;
        if t.kx != 0.0 || t.ky != 0.0 {
            return None;
        }
        let x0 = t.sx * x + t.tx;
        let x1 = t.sx * (x + w) + t.tx;
        let y0 = t.sy * y + t.ty;
        let y1 = t.sy * (y + h) + t.ty;
        if !(x0.is_finite() && x1.is_finite() && y0.is_finite() && y1.is_finite()) {
            return None;
        }
        tiny_skia::Rect::from_ltrb(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1))
    }

    fn rect_path(&self, x: f32, y: f32, w: f32, h: f32) -> SegPath {
        let t = &self.state.transform;
        let mut p = SegPath::default();
        p.move_to(map(t, x, y));
        p.line_to(map(t, x + w, y));
        p.line_to(map(t, x + w, y + h));
        p.line_to(map(t, x, y + h));
        p.close();
        p
    }

    /// Convert a `Path2D` argument — or borrow `self.path` directly without cloning —
    /// into a finished tiny-skia `Path`.
    fn path_arg_to_path(&self, cmd: Option<&Json>) -> Option<Path> {
        match cmd.and_then(Json::as_array) {
            Some(cmds) => {
                let mut path = SegPath::default();
                for c in cmds {
                    path_command(&mut path, &self.state.transform, c);
                }
                path.to_path()
            }
            None => self.path.to_path(),
        }
    }

    fn clip_skia_path(&mut self, path: Option<Path>, rule: FillRule) {
        let Some(path) = path else {
            // Clipping to nothing leaves nothing drawable.
            self.state.clip = Mask::new(self.pixmap.width(), self.pixmap.height()).map(Arc::new);
            return;
        };
        let mask = match self.state.clip.as_deref() {
            Some(existing) => {
                let mut mask = existing.clone();
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    mask.intersect_path(&path, rule, true, Transform::identity());
                }));
                mask
            }
            None => {
                let Some(mut mask) = Mask::new(self.pixmap.width(), self.pixmap.height()) else { return };
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    mask.fill_path(&path, rule, true, Transform::identity());
                }));
                mask
            }
        };
        self.state.clip = Some(Arc::new(mask));
    }

    fn draw_image(&mut self, src: Arc<Pixmap>, n: &[f32]) {
        if n.iter().any(|v| !v.is_finite()) {
            return;
        }
        let (iw, ih) = (src.width() as f32, src.height() as f32);
        let (sx, sy, sw, sh, dx, dy, dw, dh) = match n.len() {
            2 => (0.0, 0.0, iw, ih, n[0], n[1], iw, ih),
            4 => (0.0, 0.0, iw, ih, n[0], n[1], n[2], n[3]),
            8 => (n[0], n[1], n[2], n[3], n[4], n[5], n[6], n[7]),
            _ => return,
        };
        if sw == 0.0 || sh == 0.0 || dw == 0.0 || dh == 0.0 {
            return;
        }
        let (scale_x, scale_y) = (dw / sw, dh / sh);
        if !scale_x.is_finite() || !scale_y.is_finite() {
            return;
        }
        // A part of the image is taken out first, so its edges do not bleed.
        let (src, sx, sy) = if sx != 0.0 || sy != 0.0 || sw != iw || sh != ih {
            match IntRect::from_xywh(sx.floor() as i32, sy.floor() as i32, sw.ceil().max(1.0) as u32, sh.ceil().max(1.0) as u32)
                .and_then(|r| src.clone_rect(r))
            {
                Some(part) => (Arc::new(part), sx - sx.floor(), sy - sy.floor()),
                None => (src, sx, sy),
            }
        } else {
            (src, sx, sy)
        };
        let t = self.state.transform;
        let shader_t = t
            .pre_concat(Transform::from_translate(dx, dy))
            .pre_concat(Transform::from_scale(scale_x, scale_y))
            .pre_concat(Transform::from_translate(-sx, -sy));
        if !(shader_t.sx.is_finite() && shader_t.sy.is_finite() && shader_t.kx.is_finite()
            && shader_t.ky.is_finite() && shader_t.tx.is_finite() && shader_t.ty.is_finite())
        {
            return;
        }
        let Some(path) = self.rect_path(dx, dy, dw, dh).to_path() else { return };
        let quality = if self.state.smoothing { FilterQuality::Bilinear } else { FilterQuality::Nearest };
        let paint = Paint {
            shader: Pattern::new(src.as_ref().as_ref(), SpreadMode::Pad, quality, self.state.alpha, shader_t),
            blend_mode: self.state.blend,
            anti_alias: true,
            force_hq_pipeline: false,
        };
        let clip = self.state.clip.clone();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), clip.as_deref());
        }));
    }

    /// Whether (x, y), in canvas pixels, is in `path`.
    fn contains(&self, path: &Path, rule: FillRule, x: f32, y: f32) -> bool {
        if !x.is_finite() || !y.is_finite() {
            return false;
        }
        let Some(mut mask) = Mask::new(1, 1) else { return false };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            mask.fill_path(path, rule, false, Transform::from_translate(-x.floor(), -y.floor()));
        }));
        mask.data()[0] > 0
    }

    fn frame(&self) -> Result<Frame, String> {
        let src = self.pixmap.data();
        let mut rgba = crate::canvas::take_buffer(src.len());
        rgba.copy_from_slice(src);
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
        Ok(Frame {
            flid: self.flid,
            width: self.pixmap.width(),
            height: self.pixmap.height(),
            rgba,
            is_opaque: self.opaque,
            is_premultiplied: true,
            flip_y: false,
        })
    }
}

/// Add one path command (a canvas's or a `Path2D`'s) in user space under `t`.
fn path_command(path: &mut SegPath, t: &Transform, cmd: &Json) {
    let n = |i: usize| cmd.get(i).and_then(Json::as_f64).unwrap_or(0.0) as f32;
    let flag = |i: usize| cmd.get(i).and_then(Json::as_bool).unwrap_or(false);
    match cmd.get(0).and_then(Json::as_str).unwrap_or("") {
        "moveTo" => path.move_to(map(t, n(1), n(2))),
        "lineTo" => path.line_to(map(t, n(1), n(2))),
        "quadraticCurveTo" => path.quad_to(map(t, n(1), n(2)), map(t, n(3), n(4))),
        "bezierCurveTo" => path.cubic_to(map(t, n(1), n(2)), map(t, n(3), n(4)), map(t, n(5), n(6))),
        "closePath" => path.close(),
        "arc" => {
            let r = n(3).max(0.0);
            path.ellipse(t, n(1), n(2), r, r, 0.0, n(4), n(5), flag(6));
        }
        "ellipse" => path.ellipse(t, n(1), n(2), n(3).max(0.0), n(4).max(0.0), n(5), n(6), n(7), flag(8)),
        "rect" => {
            let (x, y, w, h) = (n(1), n(2), n(3), n(4));
            path.move_to(map(t, x, y));
            path.line_to(map(t, x + w, y));
            path.line_to(map(t, x + w, y + h));
            path.line_to(map(t, x, y + h));
            path.close();
            path.move_to(map(t, x, y));
        }
        "roundRect" => {
            let (mut x, mut y, mut w, mut h) = (n(1), n(2), n(3), n(4));
            if w < 0.0 {
                x += w;
                w = -w;
            }
            if h < 0.0 {
                y += h;
                h = -h;
            }
            let radii: Vec<f32> = cmd.get(5).and_then(Json::as_array).map_or_else(Vec::new, |a| {
                a.iter().filter_map(Json::as_f64).map(|r| r as f32).collect()
            });
            // 1 to 4 radii, as CSS border-radius: tl, tr, br, bl.
            let [tl, tr, br, bl] = match radii.as_slice() {
                [] => [0.0; 4],
                [a] => [*a; 4],
                [a, b] => [*a, *b, *a, *b],
                [a, b, c] => [*a, *b, *c, *b],
                [a, b, c, d, ..] => [*a, *b, *c, *d],
            };
            let scale = [(tl + tr) / w, (bl + br) / w, (tl + bl) / h, (tr + br) / h]
                .into_iter()
                .fold(1.0f32, |s, f| if f > 1.0 { s.min(1.0 / f) } else { s });
            let [tl, tr, br, bl] = [tl * scale, tr * scale, br * scale, bl * scale];
            path.move_to(map(t, x + tl, y));
            path.line_to(map(t, x + w - tr, y));
            path.ellipse(t, x + w - tr, y + tr, tr, tr, 0.0, -FRAC_PI_2, 0.0, false);
            path.line_to(map(t, x + w, y + h - br));
            path.ellipse(t, x + w - br, y + h - br, br, br, 0.0, 0.0, FRAC_PI_2, false);
            path.line_to(map(t, x + bl, y + h));
            path.ellipse(t, x + bl, y + h - bl, bl, bl, 0.0, FRAC_PI_2, std::f32::consts::PI, false);
            path.line_to(map(t, x, y + tl));
            path.ellipse(t, x + tl, y + tl, tl, tl, 0.0, std::f32::consts::PI, 1.5 * std::f32::consts::PI, false);
            path.close();
            path.move_to(map(t, x, y));
        }
        "arcTo" => {
            let (x1, y1, x2, y2, r) = (n(1), n(2), n(3), n(4), n(5).max(0.0));
            if !(x1.is_finite() && y1.is_finite() && x2.is_finite() && y2.is_finite() && r.is_finite()) {
                return;
            }
            let Some(inverse) = t.invert() else { return };
            let Some(current) = path.current else {
                return path.move_to(map(t, x1, y1));
            };
            let p0 = map(&inverse, current.x, current.y);
            // Compute tangent geometry in f64 to prevent f32 overflow (`1e20^2 -> inf -> NaN`).
            let (x1d, y1d, x2d, y2d, rd) = (x1 as f64, y1 as f64, x2 as f64, y2 as f64, r as f64);
            let (v0x, v0y) = (p0.x as f64 - x1d, p0.y as f64 - y1d);
            let (v2x, v2y) = (x2d - x1d, y2d - y1d);
            let (l0, l2) = (v0x.hypot(v0y), v2x.hypot(v2y));
            let cross = v0x * v2y - v0y * v2x;
            if rd == 0.0 || l0 == 0.0 || l2 == 0.0 || !l0.is_finite() || !l2.is_finite() || !cross.is_finite() || cross.abs() < 1e-6 {
                return path.line_to(map(t, x1, y1));
            }
            let (u0x, u0y, u2x, u2y) = (v0x / l0, v0y / l0, v2x / l2, v2y / l2);
            let angle = (u0x * u2x + u0y * u2y).clamp(-1.0, 1.0).acos();
            let d = rd / (angle / 2.0).tan();
            let (t1x, t1y) = (x1d + u0x * d, y1d + u0y * d);
            let (t2x, t2y) = (x1d + u2x * d, y1d + u2y * d);
            let (bx, by) = (u0x + u2x, u0y + u2y);
            let bl = bx.hypot(by);
            let h = rd / (angle / 2.0).sin();
            if bl == 0.0 || !d.is_finite() || !h.is_finite() {
                return path.line_to(map(t, x1, y1));
            }
            let (cx, cy) = (x1d + bx / bl * h, y1d + by / bl * h);
            if !(cx.is_finite() && cy.is_finite() && t1x.is_finite() && t1y.is_finite()) {
                return path.line_to(map(t, x1, y1));
            }
            let a0 = (t1y - cy).atan2(t1x - cx) as f32;
            let a1 = (t2y - cy).atan2(t2x - cx) as f32;
            path.line_to(map(t, t1x as f32, t1y as f32));
            path.ellipse(t, cx as f32, cy as f32, r, r, 0.0, a0, a1, cross > 0.0);
        }
        "svg" => {
            let data = cmd.get(1).and_then(Json::as_str).unwrap_or("");
            for seg in svgtypes::SimplifyingPathParser::from(data).flatten() {
                use svgtypes::SimplePathSegment as S;
                match seg {
                    S::MoveTo { x, y } => path.move_to(map(t, x as f32, y as f32)),
                    S::LineTo { x, y } => path.line_to(map(t, x as f32, y as f32)),
                    S::Quadratic { x1, y1, x, y } => path.quad_to(map(t, x1 as f32, y1 as f32), map(t, x as f32, y as f32)),
                    S::CurveTo { x1, y1, x2, y2, x, y } => path.cubic_to(
                        map(t, x1 as f32, y1 as f32),
                        map(t, x2 as f32, y2 as f32),
                        map(t, x as f32, y as f32),
                    ),
                    S::ClosePath => path.close(),
                }
            }
        }
        "addPath" => {
            // Another Path2D's commands, under its own matrix as well.
            let m = cmd.get(2).and_then(Json::as_array);
            let m: Vec<f32> = m.map_or_else(Vec::new, |a| a.iter().filter_map(Json::as_f64).map(|v| v as f32).collect());
            let inner = if m.len() == 6 { t.pre_concat(Transform::from_row(m[0], m[1], m[2], m[3], m[4], m[5])) } else { *t };
            for c in cmd.get(1).and_then(Json::as_array).into_iter().flatten() {
                path_command(path, &inner, c);
            }
        }
        _ => {}
    }
}

fn fill_rule(v: Option<&Json>) -> FillRule {
    if v.and_then(Json::as_str) == Some("evenodd") { FillRule::EvenOdd } else { FillRule::Winding }
}

/// Run one command for canvas `context`.
fn run(context: u32, cmd: &Json, payload: &[u8], reply: &mut Reply) -> Result<(), String> {
    let scope = crate::async_fetch::current_scope();
    let op = cmd.get(0).and_then(Json::as_str).unwrap_or("");
    let num = |i: usize| cmd.get(i).and_then(Json::as_f64).unwrap_or(0.0);
    let n = |i: usize| num(i) as f32;
    let str_arg = |i: usize| cmd.get(i).and_then(Json::as_str).unwrap_or("");
    match op {
        "reset" => {
            CANVASES.with(|c| c.borrow_mut().retain(|(s, _), _| *s != scope));
            GRADIENTS.with(|g| g.borrow_mut().retain(|(s, _), _| *s != scope));
            PATTERNS.with(|p| p.borrow_mut().retain(|(s, _), _| *s != scope));
            IMAGES.with(|i| i.borrow_mut().retain(|(s, _), _| *s != scope));
            return Ok(());
        }
        "create" => {
            let opaque = cmd.get(4).and_then(Json::as_bool).unwrap_or(false);
            let canvas = Canvas2D::new(num(1) as u32, num(2), num(3), opaque);
            CANVASES.with(|c| c.borrow_mut().insert((scope, context), canvas));
            return Ok(());
        }
        "gradient" => {
            let id = num(1) as u32;
            let kind = match str_arg(2) {
                "linear" => GradientKind::Linear(n(3), n(4), n(5), n(6)),
                "radial" => GradientKind::Radial(n(3), n(4), n(5), n(6), n(7), n(8)),
                _ => GradientKind::Conic,
            };
            GRADIENTS.with(|g| {
                let mut map = g.borrow_mut();
                if map.len() >= 512 {
                    let cutoff = id.saturating_sub(256);
                    map.retain(|&(s, gid), _| s != scope || gid >= cutoff);
                }
                map.insert((scope, id), Gradient { kind, stops: Vec::new() });
            });
            return Ok(());
        }
        "stop" => {
            let color = parse_color(str_arg(3)).ok_or("not a colour")?;
            GRADIENTS.with(|g| {
                if let Some(g) = g.borrow_mut().get_mut(&(scope, num(1) as u32)) {
                    let at = n(2).clamp(0.0, 1.0);
                    let i = g.stops.partition_point(|&(o, _)| o <= at);
                    g.stops.insert(i, (at, color));
                }
            });
            return Ok(());
        }
        "pattern" => {
            let id = num(1) as u32;
            let pixmap = source(scope, cmd.get(2).unwrap_or(&Json::Null))?;
            let repeat = str_arg(3) != "no-repeat";
            PATTERNS.with(|p| {
                let mut map = p.borrow_mut();
                if map.len() >= 512 {
                    let cutoff = id.saturating_sub(256);
                    map.retain(|&(s, pid), _| s != scope || pid >= cutoff);
                }
                map.insert((scope, id), PatternSource { pixmap, repeat });
            });
            return Ok(());
        }
        _ => {}
    }
    // An image to draw is found before the canvas is borrowed: it may be one.
    let image = match op {
        "drawImage" => Some(source(scope, cmd.get(1).unwrap_or(&Json::Null))?),
        _ => None,
    };
    CANVASES.with(|c| {
        let mut canvases = c.borrow_mut();
        let canvas = canvases.get_mut(&(scope, context)).ok_or("no such canvas")?;
        run_on_canvas(canvas, op, cmd, payload, image, reply)
    })
}

fn run_on_canvas(
    canvas: &mut Canvas2D,
    op: &str,
    cmd: &Json,
    payload: &[u8],
    image: Option<Arc<Pixmap>>,
    reply: &mut Reply,
) -> Result<(), String> {
    let num = |i: usize| cmd.get(i).and_then(Json::as_f64).unwrap_or(0.0);
    let n = |i: usize| num(i) as f32;
    let str_arg = |i: usize| cmd.get(i).and_then(Json::as_str).unwrap_or("");
    let state = &mut canvas.state;
    match op {
            "resize" => {
                let opaque = canvas.opaque;
                *canvas = Canvas2D::new(canvas.flid, num(1), num(2), opaque);
            }
            "save" => {
                if canvas.stack.len() < 1024 {
                    canvas.stack.push(state.clone());
                }
            }
            "restore" => {
                if let Some(saved) = canvas.stack.pop() {
                    *state = saved;
                }
            }
            "resetContext" => {
                let (w, h, opaque) = (canvas.pixmap.width(), canvas.pixmap.height(), canvas.opaque);
                *canvas = Canvas2D::new(canvas.flid, w as f64, h as f64, opaque);
            }
            "setTransform" => {
                let (a, b, c, d, e, f) = (n(1), n(2), n(3), n(4), n(5), n(6));
                if a.is_finite() && b.is_finite() && c.is_finite() && d.is_finite() && e.is_finite() && f.is_finite() {
                    state.transform = Transform::from_row(a, b, c, d, e, f);
                }
            }
            "transform" => {
                let (a, b, c, d, e, f) = (n(1), n(2), n(3), n(4), n(5), n(6));
                if a.is_finite() && b.is_finite() && c.is_finite() && d.is_finite() && e.is_finite() && f.is_finite() {
                    let next = state.transform.pre_concat(Transform::from_row(a, b, c, d, e, f));
                    if next.sx.is_finite() && next.sy.is_finite() && next.kx.is_finite()
                        && next.ky.is_finite() && next.tx.is_finite() && next.ty.is_finite()
                    {
                        state.transform = next;
                    }
                }
            }
            "set" => {
                let value = cmd.get(2).unwrap_or(&Json::Null);
                let s = value.as_str().unwrap_or("");
                let v = value.as_f64().unwrap_or(0.0) as f32;
                let style = || -> Option<Style> {
                    if let Some(id) = value.get("g").and_then(Json::as_f64) {
                        return Some(Style::Gradient(id as u32));
                    }
                    if let Some(id) = value.get("p").and_then(Json::as_f64) {
                        return Some(Style::Pattern(id as u32));
                    }
                    parse_color(s).map(Style::Color)
                };
                match str_arg(1) {
                    "fillStyle" => {
                        if let Some(style) = style() {
                            state.fill = style;
                        }
                    }
                    "strokeStyle" => {
                        if let Some(style) = style() {
                            state.stroke = style;
                        }
                    }
                    "lineWidth" if v > 0.0 && v.is_finite() => state.line_width = v,
                    "miterLimit" if v > 0.0 && v.is_finite() => state.miter_limit = v,
                    "lineDashOffset" if v.is_finite() => state.dash_offset = v,
                    "globalAlpha" if (0.0..=1.0).contains(&v) => state.alpha = v,
                    "lineCap" => {
                        state.line_cap = match s {
                            "round" => LineCap::Round,
                            "square" => LineCap::Square,
                            _ => LineCap::Butt,
                        }
                    }
                    "lineJoin" => {
                        state.line_join = match s {
                            "round" => LineJoin::Round,
                            "bevel" => LineJoin::Bevel,
                            _ => LineJoin::Miter,
                        }
                    }
                    "globalCompositeOperation" => {
                        if let Some(mode) = blend_mode(s) {
                            state.blend = mode;
                        }
                    }
                    "font" => {
                        if let Some(font) = Font::parse(s) {
                            state.font = font;
                        }
                    }
                    "textAlign" => {
                        state.align = match s {
                            "right" | "end" => Align::Right,
                            "center" => Align::Center,
                            _ => Align::Left,
                        }
                    }
                    "textBaseline" => {
                        state.baseline = match s {
                            "top" => Baseline::Top,
                            "hanging" => Baseline::Hanging,
                            "middle" => Baseline::Middle,
                            "ideographic" | "bottom" => Baseline::Bottom,
                            _ => Baseline::Alphabetic,
                        }
                    }
                    "imageSmoothingEnabled" => state.smoothing = value.as_bool().unwrap_or(true),
                    _ => {}
                }
            }
            "dash" => {
                let mut dash: Vec<f32> = cmd.get(1).and_then(Json::as_array).map_or_else(Vec::new, |a| {
                    a.iter().filter_map(Json::as_f64).map(|v| v as f32).collect()
                });
                if dash.len() % 2 == 1 {
                    dash.extend(dash.clone());
                }
                state.dash = if dash.iter().all(|d| *d >= 0.0) && dash.iter().any(|d| *d > 0.0) { dash } else { Vec::new() };
            }
            "beginPath" => canvas.path.clear(),
            "moveTo" | "lineTo" | "quadraticCurveTo" | "bezierCurveTo" | "closePath" | "arc" | "ellipse" | "rect"
            | "roundRect" | "arcTo" => {
                let t = state.transform;
                path_command(&mut canvas.path, &t, cmd);
            }
            "fill" => {
                if let Some(path) = canvas.path_arg_to_path(cmd.get(2)) {
                    canvas.fill_skia_path(&path, fill_rule(cmd.get(1)));
                }
            }
            "stroke" => {
                if let Some(path) = canvas.path_arg_to_path(cmd.get(1)) {
                    canvas.stroke_skia_path(&path);
                }
            }
            "clip" => {
                let path = canvas.path_arg_to_path(cmd.get(2));
                canvas.clip_skia_path(path, fill_rule(cmd.get(1)));
            }
            "fillRect" => {
                let (x, y, w, h) = (n(1), n(2), n(3), n(4));
                if let Some(rect) = canvas.axis_aligned_rect(x, y, w, h) {
                    let style = canvas.state.fill.clone();
                    canvas.with_paint(&style, |pixmap, paint, clip| {
                        pixmap.fill_rect(rect, paint, Transform::identity(), clip);
                    });
                } else if let Some(path) = canvas.rect_path(x, y, w, h).to_path() {
                    canvas.fill_skia_path(&path, FillRule::Winding);
                }
            }
            "strokeRect" => {
                if let Some(path) = canvas.rect_path(n(1), n(2), n(3), n(4)).to_path() {
                    canvas.stroke_skia_path(&path);
                }
            }
            "clearRect" => {
                let (x, y, w, h) = (n(1), n(2), n(3), n(4));
                let paint = if canvas.opaque {
                    Paint { shader: Shader::SolidColor(Color::BLACK), blend_mode: BlendMode::Source, ..Paint::default() }
                } else {
                    Paint { blend_mode: BlendMode::Clear, ..Paint::default() }
                };
                let clip = canvas.state.clip.clone();
                if let Some(rect) = canvas.axis_aligned_rect(x, y, w, h) {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        canvas.pixmap.fill_rect(rect, &paint, Transform::identity(), clip.as_deref());
                    }));
                } else if let Some(path) = canvas.rect_path(x, y, w, h).to_path() {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        canvas.pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), clip.as_deref());
                    }));
                }
            }
            "fillText" | "strokeText" => {
                let max = cmd.get(4).and_then(Json::as_f64).map(|m| m as f32);
                let (_, _, _, user) = text(state, str_arg(1), n(2), n(3), max);
                if op == "fillText" {
                    let t = state.transform;
                    if let Some(p) = user.to_path().and_then(|p| p.transform(t)) {
                        canvas.fill_skia_path(&p, FillRule::Winding);
                    }
                } else if let Some(p) = user.to_path() {
                    let (t, stroke) = (state.transform, canvas.stroke());
                    let style = canvas.state.stroke.clone();
                    canvas.with_paint(&style, |pixmap, paint, clip| {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            pixmap.stroke_path(&p, paint, &stroke, t, clip);
                        }));
                    });
                }
            }
            "measureText" => {
                let (width, ascent, descent, path) = text(state, str_arg(1), 0.0, 0.0, None);
                let ink = path.to_path().map(|p| p.bounds());
                reply.result = serde_json::json!({
                    "width": width,
                    "actualBoundingBoxLeft": ink.map_or(0.0, |b| -b.left()),
                    "actualBoundingBoxRight": ink.map_or(width, |b| b.right()),
                    "actualBoundingBoxAscent": ink.map_or(ascent, |b| -b.top()),
                    "actualBoundingBoxDescent": ink.map_or(0.0, |b| b.bottom()),
                    "fontBoundingBoxAscent": ascent,
                    "fontBoundingBoxDescent": descent,
                    "emHeightAscent": ascent,
                    "emHeightDescent": descent,
                    "alphabeticBaseline": 0.0,
                })
                .to_string();
            }
            "drawImage" => {
                let nums: Vec<f32> = (2..cmd.as_array().map_or(2, Vec::len)).map(n).collect();
                if let Some(image) = image {
                    canvas.draw_image(image, &nums);
                }
            }
            "getImageData" | "pixels" => {
                let (x, y, w, h) = if op == "pixels" {
                    (0, 0, canvas.pixmap.width() as i32, canvas.pixmap.height() as i32)
                } else {
                    (num(1) as i32, num(2) as i32, num(3) as i32, num(4) as i32)
                };
                let bytes = read_pixels(&canvas.pixmap, x, y, w, h)?;
                reply.result = serde_json::json!([w.max(0), h.max(0), bytes.len()]).to_string();
                reply.bytes = Some(bytes);
            }
            "putImageData" => {
                let (at, len, w, h) = (num(1) as usize, num(2) as usize, num(3) as i32, num(4) as i32);
                let (dx, dy) = (num(5) as i32, num(6) as i32);
                let (rx, ry, rw, rh) = (num(7) as i32, num(8) as i32, num(9) as i32, num(10) as i32);
                if w <= 0 || h <= 0 || rw <= 0 || rh <= 0 {
                    return Ok(());
                }
                let src_end = at.checked_add(len).ok_or("bytes out of range")?;
                let src = payload.get(at..src_end).ok_or("bytes out of range")?;
                let (pw, ph) = (canvas.pixmap.width() as i32, canvas.pixmap.height() as i32);
                let opaque = canvas.opaque;
                let data = canvas.pixmap.data_mut();
                let row_start = (ry as i64).max(0).max(-(dy as i64));
                let row_end = (ry as i64 + rh as i64).min(h as i64).min(ph as i64 - dy as i64);
                let col_start = (rx as i64).max(0).max(-(dx as i64));
                let col_end = (rx as i64 + rw as i64).min(w as i64).min(pw as i64 - dx as i64);
                if row_start < row_end && col_start < col_end {
                    let src_stride = (w as usize).saturating_mul(4);
                    let dst_stride = (pw as usize).saturating_mul(4);
                    let max_cols = (col_end - col_start) as usize;
                    for row in row_start..row_end {
                        let Some(src_row_start) = (row as usize)
                            .checked_mul(src_stride)
                            .and_then(|n| n.checked_add((col_start as usize).saturating_mul(4)))
                        else {
                            break;
                        };
                        if src_row_start + 4 > src.len() {
                            break;
                        }
                        let avail_cols = ((src.len() - src_row_start) / 4).min(max_cols);
                        if avail_cols == 0 {
                            continue;
                        }
                        let copy_bytes = avail_cols * 4;
                        let dst_row_start =
                            ((dy as i64 + row) as usize) * dst_stride + ((dx as i64 + col_start) as usize) * 4;
                        let src_slice = &src[src_row_start..src_row_start + copy_bytes];
                        let dst_slice = &mut data[dst_row_start..dst_row_start + copy_bytes];
                        if opaque {
                            for (o, s) in dst_slice.chunks_exact_mut(4).zip(src_slice.chunks_exact(4)) {
                                o[0] = s[0];
                                o[1] = s[1];
                                o[2] = s[2];
                                o[3] = 255;
                            }
                        } else {
                            premultiply_into(dst_slice, src_slice);
                        }
                    }
                }
            }
            "toDataURL" => {
                use base64::Engine;
                let png = canvas.pixmap.encode_png().map_err(|e| e.to_string())?;
                let url = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png));
                reply.result = Json::String(url).to_string();
            }
            "isPointInPath" | "isPointInStroke" => {
                let inside = canvas.path_arg_to_path(cmd.get(4)).is_some_and(|p| {
                    if op == "isPointInPath" {
                        canvas.contains(&p, fill_rule(cmd.get(3)), n(1), n(2))
                    } else {
                        let t = canvas.state.transform;
                        let stroked = t.invert().and_then(|i| p.transform(i)).and_then(|u| u.stroke(&canvas.stroke(), 1.0)).and_then(|s| s.transform(t));
                        stroked.is_some_and(|s| canvas.contains(&s, FillRule::Winding, n(1), n(2)))
                    }
                });
                reply.result = inside.to_string();
            }
            "present" => crate::canvas::push_frame(canvas.frame()?),
            _ => return Err("unsupported".to_string()),
    }
    Ok(())
}

/// A 2D canvas's whole picture, straight alpha: `[width, height, bytes]`.
#[cfg(test)]
fn canvas_pixels(context: u32) -> Option<(u32, u32, Vec<u8>)> {
    let scope = crate::async_fetch::current_scope();
    CANVASES.with(|c| {
        c.borrow().get(&(scope, context)).map(|c| {
            let (w, h) = (c.pixmap.width(), c.pixmap.height());
            (w, h, read_pixels(&c.pixmap, 0, 0, w as i32, h as i32).unwrap())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fonts_parse_as_css_says() {
        let f = Font::parse("italic bold 16px/1.2 \"Fira Code\", monospace").unwrap();
        assert_eq!((f.size, f.bold, f.italic), (16.0, true, true));
        assert_eq!(f.family, "\"Fira Code\", monospace");
        assert_eq!(Font::parse("12pt serif").unwrap().size, 16.0);
        assert!(Font::parse("nonsense").is_none());
    }

    #[test]
    fn draws_paths_text_and_reads_back() {
        run(1, &serde_json::json!(["create", 7, 40, 20, false]), &[], &mut Reply::default()).unwrap();
        let cmds = serde_json::json!([
            ["set", "fillStyle", "rgb(255, 0, 0)"],
            ["fillRect", 0, 0, 10, 10],
            ["beginPath"], ["arc", 30, 10, 5, 0, 6.3, false], ["set", "fillStyle", "#00ff00"], ["fill", "nonzero", null],
            ["set", "font", "bold 12px sans-serif"], ["fillText", "Hi", 0, 19],
        ]);
        for c in cmds.as_array().unwrap() {
            run(1, c, &[], &mut Reply::default()).unwrap();
        }
        let (w, h, px) = canvas_pixels(1).unwrap();
        assert_eq!((w, h), (40, 20));
        let at = |x: usize, y: usize| &px[(y * 40 + x) * 4..(y * 40 + x) * 4 + 4];
        assert_eq!(at(5, 5), [255, 0, 0, 255]);
        assert_eq!(at(30, 10), [0, 255, 0, 255]);
        assert_eq!(at(20, 2)[3], 0, "untouched stays transparent");
        let mut reply = Reply::default();
        run(1, &serde_json::json!(["measureText", "Hi"]), &[], &mut reply).unwrap();
        let m: Json = serde_json::from_str(&reply.result).unwrap();
        assert!(m["width"].as_f64().unwrap() > 8.0, "{m}");
    }

    #[test]
    fn scopes_isolate_canvases_and_put_image_data_bounds_checked() {
        use crate::async_fetch::ScopeGuard;
        {
            let _g = ScopeGuard::enter(701);
            run(1, &serde_json::json!(["create", 1, 4, 4, false]), &[], &mut Reply::default()).unwrap();
            run(1, &serde_json::json!(["set", "fillStyle", "#ff0000"]), &[], &mut Reply::default()).unwrap();
            run(1, &serde_json::json!(["fillRect", 0, 0, 4, 4]), &[], &mut Reply::default()).unwrap();
        }
        {
            let _g = ScopeGuard::enter(702);
            // Iframe reset must NOT wipe scope 701's canvas!
            run(1, &serde_json::json!(["reset"]), &[], &mut Reply::default()).unwrap();
            run(1, &serde_json::json!(["create", 1, 4, 4, false]), &[], &mut Reply::default()).unwrap();
            run(1, &serde_json::json!(["set", "fillStyle", "#0000ff"]), &[], &mut Reply::default()).unwrap();
            run(1, &serde_json::json!(["fillRect", 0, 0, 4, 4]), &[], &mut Reply::default()).unwrap();
            // Short payload for putImageData must not panic.
            run(1, &serde_json::json!(["putImageData", 0, 4, 10, 10, 0, 0, 0, 0, 10, 10]), &[1, 2, 3, 4], &mut Reply::default()).unwrap();
        }
        {
            let _g = ScopeGuard::enter(701);
            let (_, _, px) = canvas_pixels(1).expect("scope 701 canvas survived scope 702 reset");
            assert_eq!(&px[0..4], [255, 0, 0, 255]);
        }
        drop_scope(701);
        drop_scope(702);
    }
}
