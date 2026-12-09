//! TinySkia software renderer for the Zipp browser.
//!
//! This module provides a CPU-only rendering backend built on [`tiny_skia`] for
//! path rasterization and [`softbuffer`] for window presentation. It is designed
//! to work in environments without GPU access, such as Windows RDP sessions.
//!
//! ## Architecture
//!
//! The renderer is split into two main types:
//!
//! - [`TinySkiaPainter`] -- implements the [`PaintScene`] trait. It owns a
//!   `Pixmap` framebuffer and provides fill, stroke, glyph, image, and box-shadow
//!   drawing operations. Clip regions are tracked via a push/pop stack so that
//!   child layers can be clipped to rounded rectangles.
//!
//! - [`TinySkiaWindowRenderer`] -- implements the [`WindowRenderer`] trait. It
//!   manages the softbuffer surface lifecycle (resume / suspend / resize) and
//!   converts the RGBA pixel data produced by the painter into the BGR0 format
//!   expected by the OS framebuffer.
//!
//! Glyph outlines are extracted from OpenType fonts via [`skrifa`] and converted
//! to tiny-skia paths through the [`GlyphOutlinePen`] adapter.

use std::cell::RefCell;
#[cfg(feature = "window-renderer")]
use std::num::NonZeroU32;
use std::sync::Arc;

use anyrender::{Glyph, NormalizedCoord, PaintScene};
#[cfg(feature = "window-renderer")]
use anyrender::{WindowHandle, WindowRenderer};
use kurbo::{Affine, Rect, Shape, Stroke};
use peniko::{
    color::{AlphaColor, Srgb},
    BlendMode, Fill, FontData,
};
use rustc_hash::FxHashMap;
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

use skrifa::MetadataProvider;

/// Cache key for pre-blurred CSS box-shadow pixmaps (position-independent).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ShadowCacheKey {
    w: u32,
    h: u32,
    radius_q: u32,
    sigma_q: u32,
    r: u8,
    g: u8,
    b: u8,
}

/// Cached pre-blurred box-shadow pixmap and its downscale factor (`1`, `2`, or `4`).
#[derive(Clone)]
struct CachedShadow {
    pixmap: Arc<Pixmap>,
    ds: u32,
    pad_px: i32,
}

/// Reusable full-framebuffer clip mask that tracks its non-zero row span so
/// recycling only clears the touched rows instead of reallocating megabytes.
struct PooledMask {
    mask: tiny_skia::Mask,
    dirty_rows: (usize, usize),
}

/// Cache key for pre-rasterized anti-aliased glyph alpha masks (supports variable fonts & italic skew).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphCacheKey {
    font_id: u64,
    font_index: u32,
    glyph_id: u32,
    size_q: u16,
    coords_hash: u64,
    skew_q: i16,
}

/// Tightly-cropped 1-byte-per-pixel anti-aliased coverage mask for a glyph
/// (stores `tiny_skia::Mask` directly to avoid copying the rasterized buffer).
struct CachedGlyph {
    ox: i32,
    oy: i32,
    w: u32,
    h: u32,
    mask: Option<tiny_skia::Mask>,
}

/// Exact integer division by 255 for `0 <= x <= 65025` (avoids hardware `div`).
#[inline(always)]
fn div255(x: u32) -> u32 {
    ((x + 128) * 257) >> 16
}

/// Fast FNV-1a hash of variable-font normalized coordinates.
#[inline]
fn hash_coords(coords: &[NormalizedCoord]) -> u64 {
    if coords.is_empty() {
        return 0;
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &c in coords {
        h ^= c as u16 as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

// ============================================================================
// Color and paint helpers
// ============================================================================

/// Convenience alias -- all color values in this module use sRGB with alpha.
type Color = AlphaColor<Srgb>;

/// Decompose a [`Color`] into its (R, G, B, A) byte components.
#[inline]
fn color_to_rgba(color: Color) -> (u8, u8, u8, u8) {
    let c = color.to_rgba8();
    (c.r, c.g, c.b, c.a)
}

/// Extract RGBA bytes from an `anyrender::PaintRef`. Non-solid paints default
/// to opaque black.
#[inline]
fn extract_rgba(paint: &anyrender::PaintRef<'_>) -> (u8, u8, u8, u8) {
    match paint {
        anyrender::PaintRef::Solid(c) => color_to_rgba(*c),
        _ => (0, 0, 0, 255),
    }
}

/// Create an anti-aliased [`Paint`] with the given RGBA color.
#[inline]
fn make_paint(r: u8, g: u8, b: u8, a: u8) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(r, g, b, a);
    paint.anti_alias = true;
    paint
}

/// Build a tiny-skia paint for any [`anyrender::PaintRef`], using a real
/// gradient shader when the brush is a gradient.
///
/// Falling back to a flat colour for gradients is what made every
/// `linear-gradient(...)` on the web paint as an opaque black box: gradients are
/// built correctly all the way through `gradient::to_peniko_gradient`, and were
/// then discarded here.
///
/// `transform` is the shape's transform: tiny-skia resolves gradient geometry in
/// the shader's own space, so the same transform has to be handed to the shader
/// for the gradient to line up with the shape it fills.
fn make_brush_paint<'a>(
    paint_ref: &anyrender::PaintRef<'a>,
    transform: Transform,
) -> Paint<'static> {
    let anyrender::PaintRef::Gradient(gradient) = paint_ref else {
        let (r, g, b, a) = extract_rgba(paint_ref);
        return make_paint(r, g, b, a);
    };

    let stops: Vec<tiny_skia::GradientStop> = gradient
        .stops
        .iter()
        .map(|stop| {
            let c = stop.color.to_alpha_color::<Srgb>().to_rgba8();
            tiny_skia::GradientStop::new(
                stop.offset,
                tiny_skia::Color::from_rgba8(c.r, c.g, c.b, c.a),
            )
        })
        .collect();

    // A shader needs at least two stops; with fewer, paint the single colour.
    if stops.len() < 2 {
        let (r, g, b, a) = gradient
            .stops
            .first()
            .map(|s| color_to_rgba(s.color.to_alpha_color::<Srgb>()))
            .unwrap_or((0, 0, 0, 255));
        return make_paint(r, g, b, a);
    }

    let mode = match gradient.extend {
        peniko::Extend::Pad => tiny_skia::SpreadMode::Pad,
        peniko::Extend::Repeat => tiny_skia::SpreadMode::Repeat,
        peniko::Extend::Reflect => tiny_skia::SpreadMode::Reflect,
    };

    let shader = match gradient.kind {
        peniko::GradientKind::Linear(pos) => tiny_skia::LinearGradient::new(
            tiny_skia::Point::from_xy(pos.start.x as f32, pos.start.y as f32),
            tiny_skia::Point::from_xy(pos.end.x as f32, pos.end.y as f32),
            stops,
            mode,
            transform,
        ),
        // tiny-skia's radial shader is single-circle, so the two-circle (focal)
        // form collapses to the end circle — exact for the overwhelmingly common
        // `radial-gradient(...)`, which has a zero-radius start circle.
        peniko::GradientKind::Radial(pos) => tiny_skia::RadialGradient::new(
            tiny_skia::Point::from_xy(pos.start_center.x as f32, pos.start_center.y as f32),
            tiny_skia::Point::from_xy(pos.end_center.x as f32, pos.end_center.y as f32),
            pos.end_radius.max(f32::EPSILON),
            stops,
            mode,
            transform,
        ),
        // tiny-skia has no sweep/conic shader, and faking one with a linear
        // sweep looks plainly wrong. Fall through to the mid-stop colour below.
        peniko::GradientKind::Sweep(_) => None,
    };

    match shader {
        Some(shader) => Paint {
            shader,
            anti_alias: true,
            ..Default::default()
        },
        None => {
            // Shader construction failed (degenerate geometry, or conic above):
            // fall back to the middle stop rather than black.
            let (r, g, b, a) = gradient
                .stops
                .get(gradient.stops.len() / 2)
                .map(|s| color_to_rgba(s.color.to_alpha_color::<Srgb>()))
                .unwrap_or((0, 0, 0, 255));
            make_paint(r, g, b, a)
        }
    }
}

// ============================================================================
// Coordinate and path conversion helpers
// ============================================================================

/// A shape's bounding box in device space.
#[inline]
fn device_bounds(shape: &impl Shape, transform: Affine) -> Rect {
    let b = shape.bounding_box();
    let corners = [
        transform * kurbo::Point::new(b.x0, b.y0),
        transform * kurbo::Point::new(b.x1, b.y0),
        transform * kurbo::Point::new(b.x0, b.y1),
        transform * kurbo::Point::new(b.x1, b.y1),
    ];
    let (mut x0, mut y0, mut x1, mut y1) =
        (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for p in corners {
        x0 = x0.min(p.x);
        y0 = y0.min(p.y);
        x1 = x1.max(p.x);
        y1 = y1.max(p.y);
    }
    Rect::new(x0, y0, x1, y1)
}

/// The transform a gradient shader should carry: the BRUSH transform only.
///
/// Gradient geometry is expressed in brush space (peniko emits a unit circle /
/// unit line and puts the sizing in this transform), and `brush_transform` maps
/// that into user space.
///
/// It must NOT be pre-composed with the shape transform: tiny-skia's
/// `fill_path`/`stroke_path` already apply their own `transform` argument to the
/// shader as well as the path (`painter.rs`: `paint.shader.transform(ts)`, which
/// `post_concat`s it). Composing here too applied the shape transform twice —
/// a unit-circle radial ended up scaled and translated far off-screen, which is
/// why radial gradients painted nothing at all.
#[inline]
fn brush_space(brush_transform: Option<Affine>) -> Transform {
    affine_to_transform(brush_transform.unwrap_or(Affine::IDENTITY))
}

/// Convert a kurbo [`Affine`] transform to a tiny-skia [`Transform`].
#[inline]
fn affine_to_transform(affine: Affine) -> Transform {
    let c = affine.as_coeffs();
    Transform::from_row(
        c[0] as f32,
        c[1] as f32,
        c[2] as f32,
        c[3] as f32,
        c[4] as f32,
        c[5] as f32,
    )
}

/// Convert any kurbo [`Shape`] to a tiny-skia [`Path`], flattening curves to a
/// tolerance of 0.1 device pixels.
fn shape_to_path(shape: &impl Shape) -> Option<tiny_skia::Path> {
    let mut builder = PathBuilder::new();
    for element in shape.path_elements(0.1) {
        // tiny-skia does not validate points: a NaN passes `finish()` (the
        // bounds skip it) and then panics the anti-aliased rasteriser. A
        // shape with a non-finite point cannot be drawn anyway, so skip it.
        if !element.is_finite() {
            return None;
        }
        match element {
            kurbo::PathEl::MoveTo(p) => builder.move_to(p.x as f32, p.y as f32),
            kurbo::PathEl::LineTo(p) => builder.line_to(p.x as f32, p.y as f32),
            kurbo::PathEl::QuadTo(ctrl, end) => {
                builder.quad_to(ctrl.x as f32, ctrl.y as f32, end.x as f32, end.y as f32)
            }
            kurbo::PathEl::CurveTo(c1, c2, end) => builder.cubic_to(
                c1.x as f32,
                c1.y as f32,
                c2.x as f32,
                c2.y as f32,
                end.x as f32,
                end.y as f32,
            ),
            kurbo::PathEl::ClosePath => builder.close(),
        }
    }
    builder.finish()
}

// ============================================================================
// Pixel blending
// ============================================================================

/// Alpha-composite a single source pixel onto a destination pixel in a
/// premultiplied RGBA buffer.
///
/// `dest` must point to a 4-byte slice `[R, G, B, A]` at the target position.
/// The source color is given by `(src_r, src_g, src_b, src_a)`.
///
/// When `src_a == 255` the source overwrites the destination. When `src_a == 0`
/// the destination is left untouched. Otherwise standard "source over"
/// compositing is applied.
#[inline]
fn blend_pixel(dest: &mut [u8], src_r: u8, src_g: u8, src_b: u8, src_a: u8) {
    if src_a == 255 {
        dest[0] = src_r;
        dest[1] = src_g;
        dest[2] = src_b;
        dest[3] = 255;
    } else if src_a > 0 {
        // Fixed-point integer Porter-Duff source-over preserving destination alpha
        // (essential for transparent offscreen blur layers as well as opaque screens).
        let sa = src_a as u32;
        let inv_sa = 255 - sa;
        dest[0] = div255(dest[0] as u32 * inv_sa + src_r as u32 * sa) as u8;
        dest[1] = div255(dest[1] as u32 * inv_sa + src_g as u32 * sa) as u8;
        dest[2] = div255(dest[2] as u32 * inv_sa + src_b as u32 * sa) as u8;
        dest[3] = (sa + div255(dest[3] as u32 * inv_sa)).min(255) as u8;
    }
}

/// Source-over composite a PREMULTIPLIED RGBA pixel `(pr, pg, pb, sa)` onto
/// premultiplied framebuffer pixel `dest`.
#[inline(always)]
fn blend_premul_pixel(dest: &mut [u8], pr: u8, pg: u8, pb: u8, sa: u8) {
    if sa == 255 {
        dest[0] = pr;
        dest[1] = pg;
        dest[2] = pb;
        dest[3] = 255;
    } else if sa > 0 {
        let inv_sa = 255 - sa as u32;
        dest[0] = (pr as u32 + div255(dest[0] as u32 * inv_sa)).min(255) as u8;
        dest[1] = (pg as u32 + div255(dest[1] as u32 * inv_sa)).min(255) as u8;
        dest[2] = (pb as u32 + div255(dest[2] as u32 * inv_sa)).min(255) as u8;
        dest[3] = (sa as u32 + div255(dest[3] as u32 * inv_sa)).min(255) as u8;
    } else if (pr | pg | pb) != 0 {
        // Additive premultiplied pixel (`sa == 0` with non-zero RGB).
        dest[0] = (dest[0] as u32 + pr as u32).min(255) as u8;
        dest[1] = (dest[1] as u32 + pg as u32).min(255) as u8;
        dest[2] = (dest[2] as u32 + pb as u32).min(255) as u8;
    }
}

/// Source-over composite a premultiplied pixel modulated by mask/sampler coverage `cov` (0..=255).
#[inline(always)]
fn blend_premul_pixel_cov(dest: &mut [u8], pr: u8, pg: u8, pb: u8, sa: u8, cov: u32) {
    if cov == 255 {
        blend_premul_pixel(dest, pr, pg, pb, sa);
    } else if cov > 0 {
        let mr = div255(pr as u32 * cov) as u8;
        let mg = div255(pg as u32 * cov) as u8;
        let mb = div255(pb as u32 * cov) as u8;
        let ma = div255(sa as u32 * cov) as u8;
        blend_premul_pixel(dest, mr, mg, mb, ma);
    }
}

/// Cache key for pre-rendered path & inset CSS box shadows (position-independent
/// across scrolls and animation frames).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct PathShadowKey {
    geom_hash: u64,
    w: u32,
    h: u32,
    sigma_q: u32,
    r: u8,
    g: u8,
    b: u8,
    is_inset: bool,
}

#[cfg(feature = "svg")]
struct CachedSvg {
    _tree: Arc<usvg::Tree>,
    pixmap: Pixmap,
    pad_l: i32,
    pad_t: i32,
}

#[derive(Clone)]
struct CachedPathShadow {
    pixmap: Option<Arc<Pixmap>>,
    ds: u32,
    off_x: i32,
    off_y: i32,
}

/// Hash a `BezPath` in device space relative to `(origin_x, origin_y)` quantized
/// to 1/4 pixel so identical shapes at scrolled positions share a cache entry.
fn hash_bezpath_relative(
    path: &kurbo::BezPath,
    transform: Affine,
    origin_x: f64,
    origin_y: f64,
    h: &mut impl std::hash::Hasher,
) {
    use std::hash::Hash;
    let q = |p: kurbo::Point| -> (i32, i32) {
        let tp = transform * p;
        (
            ((tp.x - origin_x) * 4.0).round() as i32,
            ((tp.y - origin_y) * 4.0).round() as i32,
        )
    };
    for el in path.elements() {
        match *el {
            kurbo::PathEl::MoveTo(p) => {
                0u8.hash(h);
                q(p).hash(h);
            }
            kurbo::PathEl::LineTo(p) => {
                1u8.hash(h);
                q(p).hash(h);
            }
            kurbo::PathEl::QuadTo(a, b) => {
                2u8.hash(h);
                q(a).hash(h);
                q(b).hash(h);
            }
            kurbo::PathEl::CurveTo(a, b, c) => {
                3u8.hash(h);
                q(a).hash(h);
                q(b).hash(h);
                q(c).hash(h);
            }
            kurbo::PathEl::ClosePath => {
                4u8.hash(h);
            }
        }
    }
}

// ============================================================================
// Clip region -- supports both axis-aligned rects and arbitrary (rounded) paths
// ============================================================================

/// A clip region used to restrict drawing to a sub-area of the framebuffer.
///
/// Clips are maintained as a stack inside [`TinySkiaPainter`]. When a layer is
/// pushed, its clip shape (typically a rounded rectangle) is transformed to
/// screen coordinates and stored here. The two variants provide an optimization:
///
/// - [`Rect`](ClipRegion::Rect) -- fast axis-aligned bounding-box test.
/// - [`Path`](ClipRegion::RoundedPath) -- rasterized to a 1-bit mask for
///   pixel-accurate clipping of rounded corners and arbitrary shapes.
#[derive(Clone)]
#[allow(dead_code)]
enum ClipRegion {
    /// Axis-aligned rectangular clip.
    Rect(Rect),

    /// Arbitrary path clip (e.g. a rounded rectangle). The path is stored as a
    /// `BezPath` to allow zero-allocation winding-number tests.  The bounding
    /// box is cached for a quick rejection test before the more expensive check.
    RoundedPath {
        bounding_box: Rect,
        path: kurbo::BezPath,
    },

    /// A clip nested inside another: a pixel must be inside BOTH.
    ///
    /// CSS clips nest, so a clipped box inside a rounded `overflow:hidden`
    /// ancestor must be confined to the intersection. Only built when at least
    /// one side has curves — rectangle-on-rectangle nesting (the common case)
    /// collapses to a single `Rect` in `ClipRegion::intersect`.
    Intersection(Box<ClipRegion>, Box<ClipRegion>),
}

impl ClipRegion {
    /// Test whether the pixel at `(x, y)` lies inside this clip region.
    #[allow(dead_code)]
    fn contains(&self, x: f64, y: f64) -> bool {
        match self {
            ClipRegion::Rect(r) => x >= r.x0 && x <= r.x1 && y >= r.y0 && y <= r.y1,
            ClipRegion::RoundedPath {
                bounding_box,
                path,
            } => {
                // Quick bounding-box rejection (with 1px tolerance)
                if x < bounding_box.x0 - 1.0
                    || x > bounding_box.x1 + 1.0
                    || y < bounding_box.y0 - 1.0
                    || y > bounding_box.y1 + 1.0
                {
                    return false;
                }
                // Full winding-number test at the pixel center (no allocation)
                path.winding(kurbo::Point::new(x + 0.5, y + 0.5)) != 0
            }
            ClipRegion::Intersection(a, b) => a.contains(x, y) && b.contains(x, y),
        }
    }

    /// Combine two clips, collapsing to a plain rectangle whenever possible.
    ///
    /// Rect-on-rect is exact and free, and it is what almost all nesting is:
    /// most clipped boxes are ordinary `overflow:hidden` rectangles. Keeping
    /// those out of the `Intersection`/mask path is what makes correct nesting
    /// affordable — a mask costs a full-framebuffer rasterization.
    fn intersect(outer: ClipRegion, inner: ClipRegion) -> ClipRegion {
        if let (ClipRegion::Rect(a), ClipRegion::Rect(b)) = (&outer, &inner) {
            return ClipRegion::Rect(a.intersect(*b));
        }
        // A side whose bounding box already contains the other's constrains
        // nothing when it is a plain rectangle, so it can be dropped.
        let (obox, ibox) = (outer.bounding_box(), inner.bounding_box());
        if matches!(inner, ClipRegion::Rect(_)) && contains_box(ibox, obox) {
            return outer;
        }
        if matches!(outer, ClipRegion::Rect(_)) && contains_box(obox, ibox) {
            return inner;
        }
        ClipRegion::Intersection(Box::new(outer), Box::new(inner))
    }

    /// Return the axis-aligned bounding box of this clip region.
    #[inline]
    fn bounding_box(&self) -> Rect {
        match self {
            ClipRegion::Rect(r) => *r,
            ClipRegion::RoundedPath { bounding_box, .. } => *bounding_box,
            ClipRegion::Intersection(a, b) => a.bounding_box().intersect(b.bounding_box()),
        }
    }

    /// Rasterize this clip region into an existing zeroed `mask`, returning the
    /// inclusive-exclusive row range `(y0, y1)` that may contain non-zero bytes.
    fn rasterize_into(&self, mask: &mut tiny_skia::Mask) -> Option<(usize, usize)> {
        let width = mask.width();
        let height = mask.height();
        let bbox = self.bounding_box();
        let by0 = (bbox.y0.floor() as i32 - 1).clamp(0, height as i32) as usize;
        let by1 = (bbox.y1.ceil() as i32 + 1).clamp(0, height as i32) as usize;
        if by1 <= by0 {
            return Some((0, 0));
        }
        match self {
            ClipRegion::Rect(r) => {
                let x0 = (r.x0.round() as i32).clamp(0, width as i32) as usize;
                let y0 = (r.y0.round() as i32).clamp(0, height as i32) as usize;
                let x1 = (r.x1.round() as i32).clamp(0, width as i32) as usize;
                let y1 = (r.y1.round() as i32).clamp(0, height as i32) as usize;
                if x1 > x0 && y1 > y0 {
                    let stride = width as usize;
                    let data = mask.data_mut();
                    for y in y0..y1 {
                        let base = y * stride;
                        data[base + x0..base + x1].fill(255);
                    }
                    Some((y0, y1))
                } else {
                    Some((0, 0))
                }
            }
            ClipRegion::RoundedPath { path, .. } => {
                let clip_path = shape_to_path(path)?;
                mask.fill_path(&clip_path, FillRule::EvenOdd, true, Transform::identity());
                Some((by0, by1))
            }
            ClipRegion::Intersection(a, b) => {
                // Seed with the intersected bounding box via direct row fill, then
                // cut each curved side out of it.
                let x0 = (bbox.x0.floor() as i32).clamp(0, width as i32) as usize;
                let y0 = (bbox.y0.floor() as i32).clamp(0, height as i32) as usize;
                let x1 = (bbox.x1.ceil() as i32).clamp(0, width as i32) as usize;
                let y1 = (bbox.y1.ceil() as i32).clamp(0, height as i32) as usize;
                if x1 <= x0 || y1 <= y0 {
                    return Some((0, 0));
                }
                let stride = width as usize;
                {
                    let data = mask.data_mut();
                    for y in y0..y1 {
                        let base = y * stride;
                        data[base + x0..base + x1].fill(255);
                    }
                }
                a.intersect_into(mask);
                b.intersect_into(mask);
                Some((y0, y1))
            }
        }
    }

    /// Rasterize this clip region into a fresh [`tiny_skia::Mask`].
    #[allow(dead_code)]
    fn to_mask(&self, width: u32, height: u32) -> Option<tiny_skia::Mask> {
        let mut mask = tiny_skia::Mask::new(width, height)?;
        self.rasterize_into(&mut mask)?;
        Some(mask)
    }

    /// Cut this region out of `mask`. Rectangles are already covered by the
    /// seeded bounding box, so only curved sides do work.
    fn intersect_into(&self, mask: &mut tiny_skia::Mask) {
        match self {
            ClipRegion::Rect(_) => {}
            ClipRegion::RoundedPath { path, .. } => {
                if let Some(path) = shape_to_path(path) {
                    mask.intersect_path(&path, FillRule::EvenOdd, true, Transform::identity());
                }
            }
            ClipRegion::Intersection(a, b) => {
                a.intersect_into(mask);
                b.intersect_into(mask);
            }
        }
    }
}

/// Transform a clip shape from local coordinates to screen coordinates.
///
/// Every path element is mapped through `transform`, and the result is returned
/// as a `RoundedPath` clip with a pre-computed bounding box. The bounding box
/// is tracked incrementally during the transform pass to avoid a second traversal.
fn transform_clip_shape(transform: Affine, shape: &impl Shape) -> ClipRegion {
    // Zero-allocation fast path for axis-aligned rectangle clips (95%+ of all clips:
    // sharp `overflow: hidden` panes, `unclipped` opacity layers, damage rects).
    if let Some(r) = shape.as_rect() {
        let c = transform.as_coeffs();
        if c[1].abs() < 1e-6 && c[2].abs() < 1e-6 {
            let x0 = c[0] * r.x0 + c[4];
            let y0 = c[3] * r.y0 + c[5];
            let x1 = c[0] * r.x1 + c[4];
            let y1 = c[3] * r.y1 + c[5];
            return ClipRegion::Rect(Rect::new(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)));
        }
    }

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    let mut track_point = |p: kurbo::Point| {
        if p.x < min_x { min_x = p.x; }
        if p.y < min_y { min_y = p.y; }
        if p.x > max_x { max_x = p.x; }
        if p.y > max_y { max_y = p.y; }
    };

    let screen_elements: Vec<kurbo::PathEl> = shape
        .path_elements(0.1)
        .map(|el| match el {
            kurbo::PathEl::MoveTo(p) => {
                let tp = transform * p;
                track_point(tp);
                kurbo::PathEl::MoveTo(tp)
            }
            kurbo::PathEl::LineTo(p) => {
                let tp = transform * p;
                track_point(tp);
                kurbo::PathEl::LineTo(tp)
            }
            kurbo::PathEl::QuadTo(a, b) => {
                let ta = transform * a;
                let tb = transform * b;
                track_point(ta);
                track_point(tb);
                kurbo::PathEl::QuadTo(ta, tb)
            }
            kurbo::PathEl::CurveTo(a, b, c) => {
                let ta = transform * a;
                let tb = transform * b;
                let tc = transform * c;
                track_point(ta);
                track_point(tb);
                track_point(tc);
                kurbo::PathEl::CurveTo(ta, tb, tc)
            }
            kurbo::PathEl::ClosePath => kurbo::PathEl::ClosePath,
        })
        .collect();

    let bounding_box = Rect::new(min_x, min_y, max_x, max_y);

    // An axis-aligned rectangle becomes a `Rect`, not a path.
    //
    // This matters far beyond tidiness: a `RoundedPath` clip forces a
    // full-framebuffer `tiny_skia::Mask` to be rasterized, while a `Rect` is a
    // handful of comparisons. Almost every clip on a real page is a plain
    // `overflow:hidden` rectangle, and returning `RoundedPath` unconditionally
    // meant every one of them paid for a mask — and made nesting them
    // prohibitively expensive.
    if is_axis_aligned_rect(&screen_elements, bounding_box) {
        return ClipRegion::Rect(bounding_box);
    }

    ClipRegion::RoundedPath {
        bounding_box,
        path: kurbo::BezPath::from_vec(screen_elements),
    }
}

/// Whether a transformed path is exactly its own axis-aligned bounding box.
///
/// True when the path has no curves and every vertex sits on a corner of the
/// bounding box — i.e. it is the rectangle itself, possibly closed.
fn is_axis_aligned_rect(elements: &[kurbo::PathEl], bbox: Rect) -> bool {
    // Sub-pixel tolerance: transforms introduce rounding, and a clip that is a
    // rectangle to within a hundredth of a pixel is a rectangle.
    const EPS: f64 = 0.01;
    let mut corners = 0usize;
    for el in elements {
        let p = match el {
            kurbo::PathEl::MoveTo(p) | kurbo::PathEl::LineTo(p) => *p,
            kurbo::PathEl::ClosePath => continue,
            // Any curve means real geometry (a rounded corner, an ellipse).
            _ => return false,
        };
        let on_x = (p.x - bbox.x0).abs() < EPS || (p.x - bbox.x1).abs() < EPS;
        let on_y = (p.y - bbox.y0).abs() < EPS || (p.y - bbox.y1).abs() < EPS;
        if !on_x || !on_y {
            return false;
        }
        corners += 1;
    }
    // 4 corners, or 5 when the path repeats its start point to close.
    (4..=5).contains(&corners)
}

/// Whether `outer` fully contains `inner`, within the same sub-pixel tolerance.
#[inline]
fn contains_box(outer: Rect, inner: Rect) -> bool {
    outer.x0 <= inner.x0 + 0.01
        && outer.y0 <= inner.y0 + 0.01
        && outer.x1 >= inner.x1 - 0.01
        && outer.y1 >= inner.y1 - 0.01
}

// ============================================================================
// TinySkiaPainter -- the PaintScene implementation
// ============================================================================

/// CPU-based scene painter backed by a [`Pixmap`] framebuffer.
///
/// Supports fill, stroke, glyph rendering, image blitting, and box shadows.
/// Clip regions are managed via a push/pop stack that mirrors the layer
/// hierarchy produced by the layout engine.
/// Saved state for a compositing layer. Opacity layers snapshot the pixmap so
/// that newly drawn content can be blended at the requested alpha when popped.
/// Non-normal `mix-blend-mode` layers capture into an isolated offscreen pixmap
/// and composite with `tiny_skia::BlendMode` on pop.
struct LayerEntry {
    /// Previous clip region to restore on pop.
    saved_clip: Option<ClipRegion>,
    /// The previous clip's rasterized mask, restored with it.
    saved_mask: Option<Arc<tiny_skia::Mask>>,
    /// The non-zero row span of `saved_mask` (for fast pool recycling).
    saved_mask_rows: (usize, usize),
    /// If this is a normal-blend opacity layer (alpha < 1.0), what the surface
    /// looked like before the layer drew anything, plus the alpha.
    opacity: Option<OpacityGroup>,
    /// If this layer uses a non-normal `mix-blend-mode`, the saved surface,
    /// tiny-skia blend mode, layer opacity, and chronological surface push sequence.
    blend_offscreen: Option<(Pixmap, tiny_skia::BlendMode, f32, u64)>,
    /// The enclosing group's dirty region, restored (and re-unioned) on pop so
    /// that the layer's own region can be measured in isolation.
    saved_dirty: Option<DirtyRect>,
    /// Unified offscreen surface depth (`blur_stack` + active `blend_offscreen` swaps)
    /// when this layer was pushed — i.e. which surface it composites against.
    surface_depth: usize,
}

/// The surface underneath an `opacity` group, kept one row at a time.
///
/// Group opacity is applied by re-blending the group's result against what was
/// there before, so the "before" has to survive the group. Snapshotting the
/// WHOLE framebuffer to do it costs several megabytes of memcpy for an element
/// that usually covers a sliver of the page — and the composite only ever reads
/// back the rows the group actually wrote. So rows are saved lazily, the first
/// time something draws into them, from the same place that records the group's
/// dirty region: the set of saved rows and the set of blended rows are
/// therefore the same set by construction, and cannot drift apart.
struct OpacityGroup {
    alpha: f32,
    /// Where in `rows` each surface row was saved, or `-1` for "untouched".
    slot: Vec<i32>,
    /// The saved rows, back to back.
    rows: Vec<u8>,
}

impl OpacityGroup {
    fn new(alpha: f32, height: usize) -> Self {
        Self {
            alpha,
            slot: vec![-1; height],
            rows: Vec::new(),
        }
    }

    #[inline]
    fn save_row(&mut self, y: usize, row: &[u8]) {
        if self.slot[y] >= 0 {
            return;
        }
        self.slot[y] = (self.rows.len() / row.len()) as i32;
        self.rows.extend_from_slice(row);
    }

    #[inline]
    fn row(&self, y: usize, stride: usize) -> Option<&[u8]> {
        let slot = *self.slot.get(y)?;
        if slot < 0 {
            return None;
        }
        let start = slot as usize * stride;
        Some(&self.rows[start..start + stride])
    }
}

/// A single CSS Filter Effects operation in device pixels.
#[derive(Debug, Clone)]
pub enum FilterOp {
    Blur(f32),
    Brightness(f32),
    Contrast(f32),
    Grayscale(f32),
    HueRotate(f32),
    Invert(f32),
    Opacity(f32),
    Saturate(f32),
    Sepia(f32),
    DropShadow {
        dx: f32,
        dy: f32,
        blur: f32,
        color: [u8; 4],
    },
}

/// Offscreen surface captured for CSS `filter`, `mask-image`, or `isolation: isolate`.
struct BlurEntry {
    /// The surface the element is being painted *over*.
    saved: Pixmap,
    ops: Vec<FilterOp>,
    saved_dirty: Option<DirtyRect>,
    /// `true` for an element's own `mask-image` or `isolation: isolate` wrapper
    /// pushed *before* `backdrop-filter`; `false` for ancestor CSS `filter` roots.
    transparent_for_backdrop: bool,
    /// Chronological surface push sequence for resolving `backdrop-filter` backdrop.
    seq: u64,
}

/// Device-space `[x0, y0, x1, y1]` with an exclusive maximum, always clamped to
/// the framebuffer.
type DirtyRect = [i32; 4];

/// Cache key for prescaled smooth axis-aligned raster images.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ScaledImageKey {
    blob_id: u64,
    dst_w: u32,
    dst_h: u32,
    flip_y: bool,
    is_premul: bool,
}

/// Cached prescaled RGBA8 raster buffer (4 bytes/pixel, row-major).
struct CachedScaledImage {
    pixels: Vec<u8>,
    last_used: u64,
}

const MAX_SCALED_IMAGE_CACHE_BYTES: usize = 48 * 1024 * 1024;
const MAX_SCALED_IMAGE_ENTRY_BYTES: usize = 8 * 1024 * 1024;
const MAX_SCALED_IMAGE_ENTRIES: usize = 256;
const MAX_SEEN_SCALED_KEYS: usize = 512;

/// Fast 1:1 axis-aligned RGBA8 blit into `framebuffer` (both unmasked and masked).
/// Skips 4-pixel transparent and zero-mask runs in 1 check and copies opaque
/// 4-pixel runs at near-memcpy speed.
#[allow(clippy::too_many_arguments)]
fn blit_1to1_axis_aligned(
    framebuffer: &mut [u8],
    fb_w: usize,
    fb_row_stride: usize,
    source_pixels: &[u8],
    src_row_stride: usize,
    src_h: usize,
    dest_x_i: i32,
    dest_y_i: i32,
    min_px_x: i32,
    min_px_y: i32,
    max_px_x: i32,
    max_px_y: i32,
    mask_data: Option<&[u8]>,
    flip_y: bool,
    is_premul: bool,
) {
    let span_cols = (max_px_x - min_px_x) as usize;
    let src_x0 = (min_px_x - dest_x_i) as usize * 4;
    let row_bytes = span_cols * 4;
    if let Some(mdata) = mask_data {
        for py in min_px_y..max_px_y {
            let dy = (py - dest_y_i) as usize;
            let sy = if flip_y { src_h - 1 - dy } else { dy };
            let src_row =
                &source_pixels[sy * src_row_stride + src_x0..sy * src_row_stride + src_x0 + row_bytes];
            let dst_start = (py as usize) * fb_row_stride + (min_px_x as usize) * 4;
            let dst_row = &mut framebuffer[dst_start..dst_start + row_bytes];
            let m_start = (py as usize) * fb_w + (min_px_x as usize);
            let m_row = &mdata[m_start..m_start + span_cols];

            let mut col = 0usize;
            while col + 4 <= span_cols {
                let m4 = u32::from_ne_bytes([
                    m_row[col],
                    m_row[col + 1],
                    m_row[col + 2],
                    m_row[col + 3],
                ]);
                if m4 == 0 {
                    col += 4;
                    continue;
                }
                let i = col * 4;
                let s = &src_row[i..i + 16];
                if u128::from_ne_bytes(s.try_into().unwrap()) == 0 {
                    col += 4;
                    continue;
                }
                if m4 == u32::MAX {
                    if s[3] == 255 && s[7] == 255 && s[11] == 255 && s[15] == 255 {
                        dst_row[i..i + 16].copy_from_slice(s);
                    } else {
                        for p in 0..4 {
                            let k = p * 4;
                            let sa = s[k + 3];
                            if sa == 255 {
                                dst_row[i + k..i + k + 4].copy_from_slice(&s[k..k + 4]);
                            } else if is_premul {
                                blend_premul_pixel(
                                    &mut dst_row[i + k..i + k + 4],
                                    s[k],
                                    s[k + 1],
                                    s[k + 2],
                                    sa,
                                );
                            } else if sa > 0 {
                                blend_pixel(
                                    &mut dst_row[i + k..i + k + 4],
                                    s[k],
                                    s[k + 1],
                                    s[k + 2],
                                    sa,
                                );
                            }
                        }
                    }
                } else {
                    for p in 0..4 {
                        let mc = m_row[col + p] as u32;
                        if mc == 0 {
                            continue;
                        }
                        let k = p * 4;
                        let sa = s[k + 3];
                        if mc == 255 && sa == 255 {
                            dst_row[i + k..i + k + 4].copy_from_slice(&s[k..k + 4]);
                        } else if is_premul {
                            blend_premul_pixel_cov(
                                &mut dst_row[i + k..i + k + 4],
                                s[k],
                                s[k + 1],
                                s[k + 2],
                                sa,
                                mc,
                            );
                        } else if sa > 0 {
                            let eff_a = if mc == 255 {
                                sa as u32
                            } else {
                                div255(sa as u32 * mc)
                            };
                            if eff_a > 0 {
                                blend_pixel(
                                    &mut dst_row[i + k..i + k + 4],
                                    s[k],
                                    s[k + 1],
                                    s[k + 2],
                                    eff_a as u8,
                                );
                            }
                        }
                    }
                }
                col += 4;
            }
            while col < span_cols {
                let mc = m_row[col] as u32;
                if mc > 0 {
                    let i = col * 4;
                    let sa = src_row[i + 3];
                    if mc == 255 && sa == 255 {
                        dst_row[i..i + 4].copy_from_slice(&src_row[i..i + 4]);
                    } else if is_premul {
                        blend_premul_pixel_cov(
                            &mut dst_row[i..i + 4],
                            src_row[i],
                            src_row[i + 1],
                            src_row[i + 2],
                            sa,
                            mc,
                        );
                    } else if sa > 0 {
                        let eff_a = if mc == 255 {
                            sa as u32
                        } else {
                            div255(sa as u32 * mc)
                        };
                        if eff_a > 0 {
                            blend_pixel(
                                &mut dst_row[i..i + 4],
                                src_row[i],
                                src_row[i + 1],
                                src_row[i + 2],
                                eff_a as u8,
                            );
                        }
                    }
                }
                col += 1;
            }
        }
    } else {
        for py in min_px_y..max_px_y {
            let dy = (py - dest_y_i) as usize;
            let sy = if flip_y { src_h - 1 - dy } else { dy };
            let src_row =
                &source_pixels[sy * src_row_stride + src_x0..sy * src_row_stride + src_x0 + row_bytes];
            let dst_start = (py as usize) * fb_row_stride + (min_px_x as usize) * 4;
            let dst_row = &mut framebuffer[dst_start..dst_start + row_bytes];
            let mut i = 0;
            while i + 16 <= row_bytes {
                let s = &src_row[i..i + 16];
                if s[3] == 255 && s[7] == 255 && s[11] == 255 && s[15] == 255 {
                    dst_row[i..i + 16].copy_from_slice(s);
                } else if u128::from_ne_bytes(s.try_into().unwrap()) != 0 {
                    for k in (0..16).step_by(4) {
                        let sa = s[k + 3];
                        if sa == 255 {
                            dst_row[i + k..i + k + 4].copy_from_slice(&s[k..k + 4]);
                        } else if is_premul {
                            blend_premul_pixel(
                                &mut dst_row[i + k..i + k + 4],
                                s[k],
                                s[k + 1],
                                s[k + 2],
                                sa,
                            );
                        } else if sa > 0 {
                            blend_pixel(
                                &mut dst_row[i + k..i + k + 4],
                                s[k],
                                s[k + 1],
                                s[k + 2],
                                sa,
                            );
                        }
                    }
                }
                i += 16;
            }
            while i + 4 <= row_bytes {
                let sa = src_row[i + 3];
                if sa == 255 {
                    dst_row[i..i + 4].copy_from_slice(&src_row[i..i + 4]);
                } else if is_premul {
                    blend_premul_pixel(
                        &mut dst_row[i..i + 4],
                        src_row[i],
                        src_row[i + 1],
                        src_row[i + 2],
                        sa,
                    );
                } else if sa > 0 {
                    blend_pixel(
                        &mut dst_row[i..i + 4],
                        src_row[i],
                        src_row[i + 1],
                        src_row[i + 2],
                        sa,
                    );
                }
                i += 4;
            }
        }
    }
}

/// Prescale an RGBA8 image into an exact `(dst_w, dst_h)` buffer using the same
/// box-average (> 2x downscale) or 8.8 bilinear filter as the direct draw path.
#[allow(clippy::too_many_arguments)]
fn prescale_rgba_image(
    source_pixels: &[u8],
    iw: usize,
    ih: usize,
    dst_w: usize,
    dst_h: usize,
    flip_y: bool,
    scratch_box_x: &mut Vec<[usize; 4]>,
    scratch_x_taps: &mut Vec<(usize, usize, u32)>,
) -> Vec<u8> {
    let mut out = vec![0u8; dst_w * dst_h * 4];
    let src_row_stride = iw * 4;
    let dst_row_stride = dst_w * 4;
    let sample_ratio_x = iw as f32 / dst_w as f32;
    let sample_ratio_y = ih as f32 / dst_h as f32;
    let use_box_downscale = sample_ratio_x > 2.0 || sample_ratio_y > 2.0;

    if use_box_downscale {
        let taps_x = (sample_ratio_x.ceil() as usize).clamp(2, 4);
        let taps_y = (sample_ratio_y.ceil() as usize).clamp(2, 4);
        let step_x = sample_ratio_x / taps_x as f32;
        let step_y = sample_ratio_y / taps_y as f32;
        let tap_count = (taps_x * taps_y) as u32;
        let half_taps = tap_count >> 1;
        let recip = (1u32 << 20).div_ceil(tap_count);

        scratch_box_x.clear();
        scratch_box_x.reserve(dst_w);
        for dx in 0..dst_w {
            let col_f = dx as f32 * sample_ratio_x;
            let mut sx_arr = [0usize; 4];
            for (tx, slot) in sx_arr.iter_mut().enumerate().take(taps_x) {
                *slot = ((col_f + (tx as f32 + 0.5) * step_x) as usize).min(iw - 1) * 4;
            }
            scratch_box_x.push(sx_arr);
        }

        for dy in 0..dst_h {
            let row_f = dy as f32 * sample_ratio_y;
            let mut sy_offsets = [0usize; 4];
            for (ty, slot) in sy_offsets.iter_mut().enumerate().take(taps_y) {
                let sy_raw = ((row_f + (ty as f32 + 0.5) * step_y) as usize).min(ih - 1);
                let sy = if flip_y { ih - 1 - sy_raw } else { sy_raw };
                *slot = sy * src_row_stride;
            }
            let dst_row = &mut out[dy * dst_row_stride..(dy + 1) * dst_row_stride];
            for (dx, sx_arr) in scratch_box_x.iter().enumerate() {
                let (mut sr, mut sg, mut sb, mut sa) = (0u32, 0u32, 0u32, 0u32);
                for &rbase in sy_offsets.iter().take(taps_y) {
                    for &sx in sx_arr.iter().take(taps_x) {
                        let si = rbase + sx;
                        unsafe {
                            sr += *source_pixels.get_unchecked(si) as u32;
                            sg += *source_pixels.get_unchecked(si + 1) as u32;
                            sb += *source_pixels.get_unchecked(si + 2) as u32;
                            sa += *source_pixels.get_unchecked(si + 3) as u32;
                        }
                    }
                }
                let di = dx * 4;
                dst_row[di] = (((sr + half_taps) * recip) >> 20) as u8;
                dst_row[di + 1] = (((sg + half_taps) * recip) >> 20) as u8;
                dst_row[di + 2] = (((sb + half_taps) * recip) >> 20) as u8;
                dst_row[di + 3] = (((sa + half_taps) * recip) >> 20) as u8;
            }
        }
    } else {
        let max_src_col = (iw - 1) as f32;
        let max_src_row = (ih - 1) as f32;
        let dst_h_f = dst_h as f32;
        scratch_x_taps.clear();
        scratch_x_taps.reserve(dst_w);
        for dx in 0..dst_w {
            let u = (dx as f32 + 0.5) * sample_ratio_x - 0.5;
            let u_clamped = u.clamp(0.0, max_src_col);
            let x0 = u_clamped.floor() as usize;
            let x1 = (x0 + 1).min(iw - 1);
            let fx = ((u_clamped - x0 as f32) * 256.0).round() as u32;
            scratch_x_taps.push((x0 * 4, x1 * 4, fx));
        }

        for dy in 0..dst_h {
            let row = dy as f32;
            let v = if flip_y {
                (dst_h_f - (row + 0.5)) * sample_ratio_y - 0.5
            } else {
                (row + 0.5) * sample_ratio_y - 0.5
            };
            let v_clamped = v.clamp(0.0, max_src_row);
            let y0 = v_clamped.floor() as usize;
            let y1 = (y0 + 1).min(ih - 1);
            let fy = ((v_clamped - y0 as f32) * 256.0).round() as u32;
            let inv_fy = 256 - fy;
            let row0 = y0 * src_row_stride;
            let row1 = y1 * src_row_stride;
            let dst_row = &mut out[dy * dst_row_stride..(dy + 1) * dst_row_stride];
            for (dx, &(x0b, x1b, fx)) in scratch_x_taps.iter().enumerate() {
                let inv_fx = 256 - fx;
                let w00 = inv_fx * inv_fy;
                let w10 = fx * inv_fy;
                let w01 = inv_fx * fy;
                let w11 = fx * fy;
                let i00 = row0 + x0b;
                let i10 = row0 + x1b;
                let i01 = row1 + x0b;
                let i11 = row1 + x1b;
                let di = dx * 4;
                unsafe {
                    dst_row[di] = ((*source_pixels.get_unchecked(i00) as u32 * w00
                        + *source_pixels.get_unchecked(i10) as u32 * w10
                        + *source_pixels.get_unchecked(i01) as u32 * w01
                        + *source_pixels.get_unchecked(i11) as u32 * w11
                        + 32768)
                        >> 16) as u8;
                    dst_row[di + 1] = ((*source_pixels.get_unchecked(i00 + 1) as u32 * w00
                        + *source_pixels.get_unchecked(i10 + 1) as u32 * w10
                        + *source_pixels.get_unchecked(i01 + 1) as u32 * w01
                        + *source_pixels.get_unchecked(i11 + 1) as u32 * w11
                        + 32768)
                        >> 16) as u8;
                    dst_row[di + 2] = ((*source_pixels.get_unchecked(i00 + 2) as u32 * w00
                        + *source_pixels.get_unchecked(i10 + 2) as u32 * w10
                        + *source_pixels.get_unchecked(i01 + 2) as u32 * w01
                        + *source_pixels.get_unchecked(i11 + 2) as u32 * w11
                        + 32768)
                        >> 16) as u8;
                    dst_row[di + 3] = ((*source_pixels.get_unchecked(i00 + 3) as u32 * w00
                        + *source_pixels.get_unchecked(i10 + 3) as u32 * w10
                        + *source_pixels.get_unchecked(i01 + 3) as u32 * w01
                        + *source_pixels.get_unchecked(i11 + 3) as u32 * w11
                        + 32768)
                        >> 16) as u8;
                }
            }
        }
    }
    out
}

pub struct TinySkiaPainter {
    /// The RGBA pixel buffer that accumulates all drawing operations.
    pub pixmap: Pixmap,

    /// Stack of saved layer states, pushed/popped alongside layers.
    layer_stack: Vec<LayerEntry>,
    /// Offscreen surfaces captured for `filter: blur()`, `mask-image`, or `isolation: isolate`.
    blur_stack: Vec<BlurEntry>,
    /// Unified count of active offscreen surface swaps (`blur_stack` + `blend_offscreen`).
    surface_depth: usize,
    /// Monotonic sequence counter for chronological offscreen surface ordering.
    surface_seq: u64,

    /// Bounding box of every pixel written since the current group was pushed.
    ///
    /// Group operations — the opacity composite and the `filter: blur()`
    /// composite — are whole-surface by nature: they have to touch every pixel
    /// the group could have changed. Tracking what the group ACTUALLY changed
    /// turns both from O(surface) into O(the element), which is what they cost
    /// on a real page. Every primitive unions its device-space bounds in here,
    /// padded a pixel for anti-aliasing spill and intersected with the clip
    /// (which is what actually bounds the write).
    dirty: Option<DirtyRect>,

    /// The currently active clip region, if any. Drawing operations outside this
    /// region are discarded or masked.
    active_clip: Option<ClipRegion>,

    /// `active_clip` rasterized, or `None` when the clip is rectangular and
    /// needs no mask.
    ///
    /// Cached because every fill, stroke and glyph run consults it; rasterizing
    /// per draw call made painting a real page take seconds. `Arc` so a draw
    /// site can hold it while `&mut self.pixmap` is borrowed without copying a
    /// full-framebuffer mask.
    clip_mask: Option<Arc<tiny_skia::Mask>>,
    clip_mask_rows: (usize, usize),
    mask_pool: Vec<PooledMask>,
    blur_pool: Vec<(Pixmap, Option<DirtyRect>)>,
    glyph_scratch: Vec<Glyph>,

    /// Cache of pre-blurred CSS box-shadow pixmaps keyed by quantized geometry
    /// and RGB color (position-independent across scrolls and repaints).
    shadow_cache: FxHashMap<ShadowCacheKey, CachedShadow>,
    shadow_cache_bytes: usize,
    /// Cache of pre-rendered arbitrary-path & inset CSS box-shadow pixmaps.
    path_shadow_cache: FxHashMap<PathShadowKey, CachedPathShadow>,
    path_shadow_cache_bytes: usize,

    /// Cache of pre-rasterized glyph alpha coverage masks keyed by font, glyph ID,
    /// variable-font coords, skew, and quantized pixel size (stored by value to avoid
    /// per-glyph `Arc` refcount atomic traffic).
    glyph_cache: FxHashMap<GlyphCacheKey, CachedGlyph>,

    /// Cache of pre-rasterized SVG pixmaps keyed by `(Arc::as_ptr(tree), w_px, h_px)`.
    /// Stores `(tree_keepalive, pixmap, pad_left_px, pad_top_px)` so overhanging
    /// strokes remain cached without ABA collisions.
    #[cfg(feature = "svg")]
    svg_cache: FxHashMap<(usize, u32, u32), CachedSvg>,
    #[cfg(feature = "svg")]
    svg_cache_bytes: usize,

    /// Bounded LRU cache of prescaled smooth raster images keyed by
    /// `(blob_id, dst_w, dst_h, flip_y, is_premul)` with 2-hit admission so
    /// per-frame animated `<canvas>` / `<video>` buffers do not evict static images.
    scaled_image_cache: FxHashMap<ScaledImageKey, CachedScaledImage>,
    scaled_image_cache_bytes: usize,
    scaled_image_clock: u64,
    seen_scaled_images: FxHashMap<ScaledImageKey, u64>,

    /// Reusable column-lookup scratch buffer for scaled image / background blits.
    scratch_src_x: Vec<usize>,
    /// Reusable bilinear X-tap scratch buffer (`(x0_bytes, x1_bytes, frac_256)`).
    scratch_x_taps: Vec<(usize, usize, u32)>,
    /// Reusable box-downscale X-tap byte-offset scratch buffer (`[x0..x3]`).
    scratch_box_x: Vec<[usize; 4]>,
}

impl TinySkiaPainter {
    /// Create a new painter with the given framebuffer dimensions (minimum 1x1).
    pub fn new(width: u32, height: u32) -> Self {
        let pixmap = Pixmap::new(width.clamp(1, 16384), height.clamp(1, 16384))
            .or_else(|| Pixmap::new(1, 1))
            .expect("1x1 Pixmap allocation failed");
        Self {
            pixmap,
            layer_stack: Vec::new(),
            blur_stack: Vec::new(),
            surface_depth: 0,
            surface_seq: 0,
            active_clip: None,
            clip_mask: None,
            clip_mask_rows: (0, 0),
            mask_pool: Vec::new(),
            blur_pool: Vec::new(),
            glyph_scratch: Vec::new(),
            dirty: None,
            shadow_cache: FxHashMap::default(),
            shadow_cache_bytes: 0,
            path_shadow_cache: FxHashMap::default(),
            path_shadow_cache_bytes: 0,
            glyph_cache: FxHashMap::default(),
            #[cfg(feature = "svg")]
            svg_cache: FxHashMap::default(),
            #[cfg(feature = "svg")]
            svg_cache_bytes: 0,
            scaled_image_cache: FxHashMap::default(),
            scaled_image_cache_bytes: 0,
            scaled_image_clock: 0,
            seen_scaled_images: FxHashMap::default(),
            scratch_src_x: Vec::new(),
            scratch_x_taps: Vec::new(),
            scratch_box_x: Vec::new(),
        }
    }

    fn recycle_mask(&mut self, mask_opt: Option<Arc<tiny_skia::Mask>>, dirty_rows: (usize, usize)) {
        if let Some(arc) = mask_opt {
            if self.mask_pool.len() < 4 {
                if let Ok(mask) = Arc::try_unwrap(arc) {
                    if mask.width() == self.pixmap.width() && mask.height() == self.pixmap.height() {
                        self.mask_pool.push(PooledMask { mask, dirty_rows });
                    }
                }
            }
        }
    }

    fn take_zeroed_mask(&mut self, width: u32, height: u32) -> Option<tiny_skia::Mask> {
        while let Some(mut pooled) = self.mask_pool.pop() {
            if pooled.mask.width() == width && pooled.mask.height() == height {
                let (y0, y1) = pooled.dirty_rows;
                let y0 = y0.min(height as usize);
                let y1 = y1.min(height as usize);
                if y1 > y0 {
                    let stride = width as usize;
                    pooled.mask.data_mut()[y0 * stride..y1 * stride].fill(0);
                }
                return Some(pooled.mask);
            }
        }
        tiny_skia::Mask::new(width, height)
    }

    /// Prepare for a partial-damage repaint: preserves every pixel outside `(x0, y0, x1, y1)`,
    /// clears only the damage rectangle, and installs it as the root clip so all draw
    /// operations outside the damage region are culled in O(1).
    pub fn reset_damage(&mut self, x0: f64, y0: f64, x1: f64, y1: f64) {
        self.reset_damage_inner(x0, y0, x1, y1, true);
    }

    /// Partial-damage repaint that keeps existing framebuffer pixels intact inside
    /// `(x0, y0, x1, y1)` as well (for opaque `<canvas>` + overlay repaints where the
    /// canvas overwrites its own pixels and background layers are skipped).
    pub fn reset_damage_preserve(&mut self, x0: f64, y0: f64, x1: f64, y1: f64) {
        self.reset_damage_inner(x0, y0, x1, y1, false);
    }

    /// Shift rows inside `[band_top..band_bot]` vertically by `-dy_px` in-place
    /// (`dy_px > 0` scrolls content upward for downward page scroll).
    /// Returns the newly exposed horizontal strip `(strip_y0, strip_y1)` to repaint.
    pub fn scroll_band_y(&mut self, band_top: u32, band_bot: u32, dy_px: i32) -> Option<(f64, f64)> {
        if dy_px == 0 {
            return None;
        }
        let h = self.pixmap.height();
        let top = band_top.min(h);
        let bot = band_bot.min(h);
        if bot <= top {
            return None;
        }
        let band_h = bot - top;
        let shift = dy_px.unsigned_abs();
        if band_h < 32 || shift >= band_h || shift.saturating_mul(2) >= band_h {
            return None;
        }
        let stride = (self.pixmap.width() as usize) * 4;
        let top_u = top as usize;
        let bot_u = bot as usize;
        let s = shift as usize;
        let data = self.pixmap.data_mut();
        if dy_px > 0 {
            data.copy_within((top_u + s) * stride..bot_u * stride, top_u * stride);
            let strip_y0 = (bot_u - s).saturating_sub(1).max(top_u) as f64;
            Some((strip_y0, bot_u as f64))
        } else {
            data.copy_within(top_u * stride..(bot_u - s) * stride, (top_u + s) * stride);
            let strip_y1 = (top_u + s + 1).min(bot_u) as f64;
            Some((top_u as f64, strip_y1))
        }
    }

    fn reset_damage_inner(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, clear_damage: bool) {
        let w = self.pixmap.width() as i32;
        let h = self.pixmap.height() as i32;
        let ix0 = (x0.floor() as i32).clamp(0, w);
        let iy0 = (y0.floor() as i32).clamp(0, h);
        let ix1 = (x1.ceil() as i32).clamp(0, w);
        let iy1 = (y1.ceil() as i32).clamp(0, h);
        let clamped = Rect::new(ix0 as f64, iy0 as f64, ix1 as f64, iy1 as f64);

        if clear_damage && ix1 > ix0 && iy1 > iy0 {
            let stride = (w as usize) * 4;
            let lo = (ix0 as usize) * 4;
            let hi = (ix1 as usize) * 4;
            let data = self.pixmap.data_mut();
            for y in iy0 as usize..iy1 as usize {
                let row = y * stride;
                data[row + lo..row + hi].fill(255);
            }
        }
        let prev_mask = self.clip_mask.take();
        let prev_rows = self.clip_mask_rows;
        self.recycle_mask(prev_mask, prev_rows);
        self.clip_mask_rows = (0, 0);
        self.layer_stack.clear();
        self.blur_stack.clear();
        self.active_clip = Some(ClipRegion::Rect(clamped));
        self.dirty = None;
    }

    /// Whether a device-space bounding box is completely outside the framebuffer
    /// or outside the currently active clip region's bounding box.
    #[inline]
    fn is_culled(&self, bounds: Rect) -> bool {
        if !bounds.x0.is_finite()
            || !bounds.y0.is_finite()
            || !bounds.x1.is_finite()
            || !bounds.y1.is_finite()
            || bounds.x1 <= 0.0
            || bounds.y1 <= 0.0
            || bounds.x0 >= self.pixmap.width() as f64
            || bounds.y0 >= self.pixmap.height() as f64
        {
            return true;
        }
        if let Some(ref clip) = self.active_clip {
            let cb = clip.bounding_box();
            if bounds.x1 <= cb.x0 || bounds.y1 <= cb.y0 || bounds.x0 >= cb.x1 || bounds.y0 >= cb.y1 {
                return true;
            }
        }
        false
    }

    /// Union `bounds` (device space) into the current group's dirty region,
    /// first intersecting it with the active clip.
    ///
    /// Only sound for primitives that honour the clip — every one of them does
    /// except the group composites, which use [`mark_dirty_device`].
    #[inline]
    fn mark_dirty(&mut self, bounds: Rect) {
        let bounds = match &self.active_clip {
            Some(clip) => bounds.intersect(clip.bounding_box()),
            None => bounds,
        };
        self.mark_dirty_device(bounds);
    }

    /// Union `bounds` into the current group's dirty region without consulting
    /// the clip.
    ///
    /// MUST be called before the pixels are written: it is also where any
    /// enclosing `opacity` group saves the rows about to change.
    fn mark_dirty_device(&mut self, bounds: Rect) {
        let (w, h) = (self.pixmap.width() as i64, self.pixmap.height() as i64);
        // One pixel of slack on every side: a rasterizer writes anti-aliased
        // coverage just outside a shape's geometric bounds, and this region has
        // to be a superset of what was touched or the group composite would
        // leave a sliver of the element uncomposited. Float-to-int casts
        // saturate in Rust, so infinities and NaN land inside the clamp.
        let x0 = ((bounds.x0.floor() as i64) - 1).clamp(0, w) as i32;
        let y0 = ((bounds.y0.floor() as i64) - 1).clamp(0, h) as i32;
        let x1 = ((bounds.x1.ceil() as i64) + 1).clamp(0, w) as i32;
        let y1 = ((bounds.y1.ceil() as i64) + 1).clamp(0, h) as i32;
        if x1 <= x0 || y1 <= y0 {
            return;
        }

        // Preserve what any enclosing opacity group is about to lose.
        //
        // Only groups sitting on the CURRENT surface: `filter: blur()` swaps
        // `pixmap` for an offscreen one, so a group pushed outside that blur
        // composites against a surface these pixels are not part of, and must
        // not sample them. Its turn comes when `pop_blur_layer` records the
        // composite back onto the real surface.
        if !self.layer_stack.is_empty() {
            let depth = self.surface_depth;
            let stride = self.pixmap.width() as usize * 4;
            // Disjoint fields: the surface is read while the stack is updated.
            let data = self.pixmap.data();
            for entry in self.layer_stack.iter_mut() {
                if entry.surface_depth != depth {
                    continue;
                }
                let Some(group) = entry.opacity.as_mut() else {
                    continue;
                };
                for y in y0 as usize..y1 as usize {
                    let start = y * stride;
                    group.save_row(y, &data[start..start + stride]);
                }
            }
        }

        self.union_dirty([x0, y0, x1, y1]);
    }

    #[inline]
    fn union_dirty(&mut self, r: DirtyRect) {
        match &mut self.dirty {
            Some(d) => {
                d[0] = d[0].min(r[0]);
                d[1] = d[1].min(r[1]);
                d[2] = d[2].max(r[2]);
                d[3] = d[3].max(r[3]);
            }
            None => self.dirty = Some(r),
        }
    }

    /// Resize the framebuffer. Ignored if either dimension is zero or allocation fails.
    pub fn resize(&mut self, width: u32, height: u32) {
        if width > 0 && height > 0
            && let Some(pm) = Pixmap::new(width.min(16384), height.min(16384))
        {
            self.pixmap = pm;
            self.mask_pool.clear();
            self.blur_pool.clear();
            self.clip_mask = None;
            self.clip_mask_rows = (0, 0);
        }
    }

    /// Blit a pixmap clipped to this painter's active clip region (used by `rasterize_css_mask`).
    pub(crate) fn draw_pixmap_clipped(
        &mut self,
        pm: tiny_skia::PixmapRef<'_>,
        paint: &tiny_skia::PixmapPaint,
        ts_tf: tiny_skia::Transform,
    ) {
        let w = pm.width() as f64;
        let h = pm.height() as f64;
        let af = Affine::new([
            ts_tf.sx as f64,
            ts_tf.ky as f64,
            ts_tf.kx as f64,
            ts_tf.sy as f64,
            ts_tf.tx as f64,
            ts_tf.ty as f64,
        ]);
        let bounds = device_bounds(&Rect::new(0.0, 0.0, w, h), af);
        if self.is_culled(bounds) {
            return;
        }
        self.mark_dirty(bounds);
        let clip_mask = self.clip_mask_for(bounds);
        self.pixmap
            .draw_pixmap(0, 0, pm, paint, ts_tf, clip_mask.as_deref());
    }

    /// Raw premultiplied RGBA8 framebuffer bytes (4 bytes per pixel, row-major).
    #[inline]
    pub fn rgba_data(&self) -> &[u8] {
        self.pixmap.data()
    }

    /// Current framebuffer width in physical pixels.
    #[inline]
    pub fn width(&self) -> u32 {
        self.pixmap.width()
    }

    /// Current framebuffer height in physical pixels.
    #[inline]
    pub fn height(&self) -> u32 {
        self.pixmap.height()
    }

    /// Build a clip mask from the active clip region, sized to the current pixmap.
    /// The clip mask to pass to a draw whose device-space bounds are `bounds`.
    ///
    /// Returns `None` — meaning "no clipping needed" — when the shape lies
    /// wholly inside the clip, which is the usual case for content drawn inside
    /// its own clipped box. That matters because a mask is a full-framebuffer
    /// allocation: building one per draw made painting a real page take
    /// seconds, and building one per clipped BOX is still wasteful when nothing
    /// ever crosses the boundary.
    ///
    /// The mask is memoized per clip, so a page where many draws do cross pays
    /// for one rasterization per clip rather than one per draw.
    fn clip_mask_for(&mut self, bounds: Rect) -> Option<Arc<tiny_skia::Mask>> {
        let clip = self.active_clip.as_ref()?;
        // A rectangular clip that fully contains the shape constrains nothing.
        // (Only sound for rectangles: a rounded clip can cut a shape that sits
        // inside its bounding box.)
        if matches!(clip, ClipRegion::Rect(_)) && contains_box(clip.bounding_box(), bounds) {
            return None;
        }
        if self.clip_mask.is_none() {
            let (w, h) = (self.pixmap.width(), self.pixmap.height());
            if let Some(mut mask) = self.take_zeroed_mask(w, h) {
                let rows = self
                    .active_clip
                    .as_ref()
                    .and_then(|c| c.rasterize_into(&mut mask));
                if let Some(r) = rows {
                    self.clip_mask = Some(Arc::new(mask));
                    self.clip_mask_rows = r;
                } else {
                    self.mask_pool.push(PooledMask { mask, dirty_rows: (0, 0) });
                }
            }
        }
        self.clip_mask.clone()
    }

    /// Make `new_clip` active, INTERSECTED with whatever is already active, and
    /// return the previous `(clip, mask, mask_rows)` so `pop_layer` can restore them.
    fn push_clip(
        &mut self,
        new_clip: ClipRegion,
    ) -> (Option<ClipRegion>, Option<Arc<tiny_skia::Mask>>, (usize, usize)) {
        let old_clip = self.active_clip.take();
        let old_mask = self.clip_mask.take();
        let old_rows = self.clip_mask_rows;
        self.clip_mask_rows = (0, 0);
        let combined = match old_clip.clone() {
            Some(existing) => ClipRegion::intersect(existing, new_clip),
            None => new_clip,
        };
        // Left unrasterized: `clip_mask_for` builds it on first genuine need.
        self.clip_mask = None;
        self.active_clip = Some(combined);
        (old_clip, old_mask, old_rows)
    }
}

// ---------------------------------------------------------------------------
// PaintScene trait implementation
// ---------------------------------------------------------------------------

/// Painting an element through a blur.
///
/// `anyrender`'s `PaintScene` has no notion of a filter, so this cannot be
/// threaded through `push_layer`. It is a separate capability the renderer
/// requires of its painter instead.
pub trait BlurLayer {
    /// Begin capturing into an offscreen surface to be blurred on pop.
    fn push_blur_layer(&mut self, radius_px: f32) {
        self.push_filter_layer(vec![FilterOp::Blur(radius_px)]);
    }
    /// Blur what was captured and composite it over the surface below.
    fn pop_blur_layer(&mut self) {
        self.pop_filter_layer();
    }
    /// Begin capturing into an offscreen surface for a CSS `filter` chain.
    fn push_filter_layer(&mut self, ops: Vec<FilterOp>);
    /// Apply the captured CSS `filter` chain and composite over the surface below.
    fn pop_filter_layer(&mut self);
    /// Begin capturing into an offscreen surface to be alpha-masked on pop.
    fn push_mask_layer(&mut self) {
        self.push_filter_layer(Vec::new());
    }
    /// Begin capturing into an isolated offscreen surface for `isolation: isolate`.
    fn push_isolated_layer(&mut self) {
        self.push_filter_layer(Vec::new());
    }
    /// Composite an `isolation: isolate` offscreen surface back onto the surface below.
    fn pop_isolated_layer(&mut self) {
        self.pop_filter_layer();
    }
    /// Multiply the captured layer by `mask`'s alpha (or luminance when `luminance == true`)
    /// at `(dst_x, dst_y)` and composite onto the surface below.
    fn pop_mask_layer(&mut self, mask: &Pixmap, dst_x: i32, dst_y: i32, luminance: bool);
    /// Draw an outset box shadow from an arbitrary transformed path (preserving
    /// non-uniform corner radii) with true Gaussian `box_blur`.
    fn draw_path_box_shadow(
        &mut self,
        transform: Affine,
        path: &kurbo::BezPath,
        color: Color,
        blur_px: f64,
    );
    /// Draw a smooth blurred inset box shadow clipped to `padding_clip` with an
    /// optional inner cutout `hole_path` (preserving exact non-uniform/sharp corners).
    fn draw_inset_box_shadow(
        &mut self,
        transform: Affine,
        padding_clip: &kurbo::BezPath,
        hole_path: Option<&kurbo::BezPath>,
        color: Color,
        blur_px: f64,
    );
    /// Blur what is ALREADY painted within `rect` — legacy rect `backdrop-filter`.
    fn apply_backdrop_blur(&mut self, radius_px: f32, rect: (f32, f32, f32, f32));
    /// Apply CSS `backdrop-filter` ops clipped to an arbitrary transformed `shape`
    /// (preserving `border-radius` and CSS transforms on frosted-glass surfaces).
    fn apply_backdrop_filter(
        &mut self,
        ops: &[FilterOp],
        transform: Affine,
        shape: &kurbo::BezPath,
    );
    /// Active vertical clip range in device pixels `(y0, y1)` for O(1) line culling.
    fn viewport_clip_y(&self) -> (f64, f64) {
        (0.0, f64::INFINITY)
    }
    /// Active clip bounding box in device pixels `(x0, y0, x1, y1)`, if any.
    fn clip_bounds(&self) -> Option<(f64, f64, f64, f64)> {
        None
    }
    /// Swap this painter's glyph alpha-mask cache with a temporary mask painter
    /// (e.g. for `background-clip: text`) in O(1) so glyphs are never re-rasterized.
    fn swap_glyph_cache(&mut self, _other: &mut TinySkiaPainter) {}
    /// Draw an SVG tree, using a cached rasterized pixmap when supported by the painter.
    #[cfg(feature = "svg")]
    fn draw_cached_svg(
        &mut self,
        svg: &Arc<usvg::Tree>,
        transform: Affine,
    ) where
        Self: PaintScene + Sized,
    {
        anyrender_svg::render_svg_tree(self, svg, transform);
    }
}

/// Upper bound on blur standard deviation (`sigma` in device pixels).
/// Prevents integer overflow, `Reciprocal::new(0)` divide-by-zero panics, and
/// CPU/OOM DoS from untrusted CSS `filter: blur(1e9px)` or `box-shadow`.
const MAX_BLUR_SIGMA: f32 = 256.0;

#[inline]
fn clamp_blur_sigma(sigma: f32) -> f32 {
    if sigma.is_finite() && sigma >= 0.5 {
        sigma.min(MAX_BLUR_SIGMA)
    } else {
        0.0
    }
}

/// Half-width of the box window used for each of [`box_blur`]'s three passes,
/// for a Gaussian of standard deviation `sigma`.
#[inline]
fn box_blur_half_width(sigma: f32) -> usize {
    let sigma = clamp_blur_sigma(sigma);
    let box_w = ((sigma * 3.0 * (2.0 * std::f32::consts::PI).sqrt() / 4.0) + 0.5) as usize;
    (box_w / 2).clamp(1, 1024)
}

/// How far [`box_blur`] can carry a pixel's colour: three passes of half-width
/// `r` each, plus a pixel of slack.
///
/// A blur confined to a region is identical to a blur of the whole surface as
/// long as the region extends this far past the last non-transparent pixel —
/// beyond it the window sees only transparent pixels, and the edge-clamping the
/// passes do at the region border clamps transparent onto transparent.
#[inline]
fn box_blur_reach(sigma: f32) -> i32 {
    let sigma = clamp_blur_sigma(sigma);
    if sigma < 0.5 {
        return 0;
    }
    (box_blur_half_width(sigma) * 3) as i32 + 1
}

/// Blur `pixmap` in place with three box passes.
///
/// Three successive box blurs approximate a Gaussian closely enough that the
/// difference is invisible for the decorative glows this exists to serve, and
/// each pass is a running sum — O(pixels), independent of radius, where a true
/// Gaussian would be O(pixels x radius).
///
/// Operates on PREMULTIPLIED RGBA, which is what tiny-skia stores. That matters:
/// averaging un-premultiplied colour would drag the colour of fully transparent
/// pixels into its neighbours and fringe the edges.
fn box_blur(pixmap: &mut tiny_skia::Pixmap, radius: f32) {
    let w = pixmap.width() as usize;
    let h = pixmap.height() as usize;
    let radius = clamp_blur_sigma(radius);
    if w == 0 || h == 0 || radius < 0.5 {
        return;
    }
    let r = box_blur_half_width(radius);
    let recip = Reciprocal::new((2 * r + 1) as u32);

    let data = pixmap.data_mut();
    // Operate directly on `pixmap`'s RGBA pixels as `&mut [[u8; 4]]` using a single
    // thread-local scratch buffer: each iteration runs rows (`pixels -> scratch`) then
    // cols (`scratch -> pixels`), leaving the final result in-place with zero copies
    // and zero allocations after warmup.
    let (pixels, _) = data.as_chunks_mut::<4>();
    let n = w * h;
    if pixels.len() < n {
        return;
    }
    let pixels = &mut pixels[..n];

    thread_local! {
        static BLUR_SCRATCH: RefCell<Vec<[u8; 4]>> = const { RefCell::new(Vec::new()) };
    }
    BLUR_SCRATCH.with(|cell| {
        let mut dst = cell.borrow_mut();
        if dst.len() < n {
            dst.resize(n, [0u8; 4]);
        }
        let scratch = &mut dst[..n];
        for _ in 0..3 {
            blur_rows(pixels, scratch, w, h, r, recip);
            blur_cols(scratch, pixels, w, h, r, recip);
        }
        // Cap retained thread-local scratch to 16 MiB so a one-off huge blur doesn't stick around.
        if dst.capacity() > 4 * 1024 * 1024 {
            dst.clear();
            dst.shrink_to_fit();
        }
    });
}

/// Division by a fixed box width, as a multiply.
///
/// The box passes divide by the window width once per channel per pixel — four
/// integer divisions per pixel per pass, twenty-four per pixel per blur, and an
/// integer division is an order of magnitude slower than a multiply. This
/// reproduces `n / d` EXACTLY (not approximately) for every `n` the passes can
/// produce, so the blurred output is unchanged bit for bit.
#[derive(Clone, Copy)]
struct Reciprocal(u64);

impl Reciprocal {
    /// `m = floor(2^55 / d) + 1` gives `floor(n*m / 2^55) == floor(n / d)` for
    /// all `0 <= n <= 255*d` provided `256*d^2 < 2^55` — true for any `d` up to
    /// eleven million, where the largest a box window can be here is a few
    /// thousand. `n*m` stays under `255 * 2^55`, well inside `u64`.
    #[inline]
    fn new(d: u32) -> Self {
        Self((1u64 << 55) / d as u64 + 1)
    }

    #[inline(always)]
    fn apply(self, n: u32) -> u8 {
        ((n as u64 * self.0) >> 55) as u8
    }
}

/// One horizontal box pass: `dst[x] = mean(src[x-r ..= x+r])`, with the row's
/// end pixels replicated past its edges.
fn blur_rows(src: &[[u8; 4]], dst: &mut [[u8; 4]], w: usize, h: usize, r: usize, recip: Reciprocal) {
    for y in 0..h {
        let s = &src[y * w..y * w + w];
        let d = &mut dst[y * w..y * w + w];
        let mut acc = [0u32; 4];
        // Prime the window with the clamped left edge.
        for i in 0..=r {
            let p = s[i.min(w - 1)];
            for c in 0..4 {
                acc[c] += p[c] as u32;
            }
        }
        let first = s[0];
        for c in 0..4 {
            acc[c] += first[c] as u32 * r as u32;
        }
        for x in 0..w {
            let mut out = [0u8; 4];
            for c in 0..4 {
                out[c] = recip.apply(acc[c]);
            }
            d[x] = out;
            let add = s[(x + r + 1).min(w - 1)];
            let sub = s[x.saturating_sub(r)];
            for c in 0..4 {
                acc[c] = acc[c] + add[c] as u32 - sub[c] as u32;
            }
        }
    }
}

/// One vertical box pass.
///
/// Walked in strips of columns rather than one column at a time: a single
/// column steps through memory by a whole row per pixel, so every read is a
/// cache miss that fetches 64 bytes to use 4. A strip that wide uses the entire
/// line it pulls in.
fn blur_cols(src: &[[u8; 4]], dst: &mut [[u8; 4]], w: usize, h: usize, r: usize, recip: Reciprocal) {
    const STRIP: usize = 16;
    let mut x0 = 0;
    while x0 < w {
        let x1 = (x0 + STRIP).min(w);
        let bw = x1 - x0;
        let mut acc = [[0u32; 4]; STRIP];

        for i in 0..=r {
            let row = &src[i.min(h - 1) * w + x0..i.min(h - 1) * w + x1];
            for k in 0..bw {
                for c in 0..4 {
                    acc[k][c] += row[k][c] as u32;
                }
            }
        }
        let top = &src[x0..x1];
        for k in 0..bw {
            for c in 0..4 {
                acc[k][c] += top[k][c] as u32 * r as u32;
            }
        }

        for y in 0..h {
            let out = &mut dst[y * w + x0..y * w + x1];
            for k in 0..bw {
                for c in 0..4 {
                    out[k][c] = recip.apply(acc[k][c]);
                }
            }
            let ya = (y + r + 1).min(h - 1);
            let ys = y.saturating_sub(r);
            let add = &src[ya * w + x0..ya * w + x1];
            let sub = &src[ys * w + x0..ys * w + x1];
            for k in 0..bw {
                for c in 0..4 {
                    acc[k][c] = acc[k][c] + add[k][c] as u32 - sub[k][c] as u32;
                }
            }
        }
        x0 = x1;
    }
}

/// Apply a single CSS Filter Effects color/pixel operation (excluding blur &
/// drop-shadow) in-place on premultiplied RGBA8 pixels.
fn apply_pixel_color_op(pixmap: &mut Pixmap, op: &FilterOp) {
    let data = pixmap.data_mut();
    match *op {
        FilterOp::Brightness(amount) => {
            let k = amount.max(0.0);
            let mut lut = [0u8; 256];
            for (i, slot) in lut.iter_mut().enumerate() {
                *slot = (i as f32 * k).clamp(0.0, 255.0).round() as u8;
            }
            if k <= 1.0 {
                for px in data.chunks_exact_mut(4) {
                    if px[3] == 0 {
                        continue;
                    }
                    px[0] = lut[px[0] as usize];
                    px[1] = lut[px[1] as usize];
                    px[2] = lut[px[2] as usize];
                }
            } else {
                for px in data.chunks_exact_mut(4) {
                    let a = px[3];
                    if a == 0 {
                        continue;
                    }
                    px[0] = lut[px[0] as usize].min(a);
                    px[1] = lut[px[1] as usize].min(a);
                    px[2] = lut[px[2] as usize].min(a);
                }
            }
        }
        FilterOp::Contrast(amount) => {
            let k = amount.max(0.0);
            let bias = 0.5 * (1.0 - k);
            let mut lut = [0u8; 256];
            for (i, slot) in lut.iter_mut().enumerate() {
                let s = i as f32 / 255.0;
                *slot = ((s * k + bias).clamp(0.0, 1.0) * 255.0).round() as u8;
            }
            for px in data.chunks_exact_mut(4) {
                let a = px[3];
                if a == 255 {
                    px[0] = lut[px[0] as usize];
                    px[1] = lut[px[1] as usize];
                    px[2] = lut[px[2] as usize];
                    continue;
                }
                if a == 0 {
                    continue;
                }
                let af = a as f32;
                let inv_a = 1.0 / af;
                for c in px.iter_mut().take(3) {
                    let s = *c as f32 * inv_a;
                    let out = (s * k + bias).clamp(0.0, 1.0);
                    *c = (out * af).round() as u8;
                }
            }
        }
        FilterOp::Invert(amount) => {
            let p = amount.clamp(0.0, 1.0);
            let slope = 1.0 - 2.0 * p;
            let mut lut = [0u8; 256];
            for (i, slot) in lut.iter_mut().enumerate() {
                let s = i as f32 / 255.0;
                *slot = ((s * slope + p).clamp(0.0, 1.0) * 255.0).round() as u8;
            }
            for px in data.chunks_exact_mut(4) {
                let a = px[3];
                if a == 255 {
                    px[0] = lut[px[0] as usize];
                    px[1] = lut[px[1] as usize];
                    px[2] = lut[px[2] as usize];
                    continue;
                }
                if a == 0 {
                    continue;
                }
                let af = a as f32;
                let inv_a = 1.0 / af;
                for c in px.iter_mut().take(3) {
                    let s = *c as f32 * inv_a;
                    let out = (s * slope + p).clamp(0.0, 1.0);
                    *c = (out * af).round() as u8;
                }
            }
        }
        FilterOp::Opacity(amount) => {
            let p = amount.clamp(0.0, 1.0);
            let mut lut = [0u8; 256];
            for (i, slot) in lut.iter_mut().enumerate() {
                *slot = (i as f32 * p).round() as u8;
            }
            for px in data.chunks_exact_mut(4) {
                if px[3] == 0 {
                    continue;
                }
                px[0] = lut[px[0] as usize];
                px[1] = lut[px[1] as usize];
                px[2] = lut[px[2] as usize];
                px[3] = lut[px[3] as usize];
            }
        }
        FilterOp::Grayscale(amount) => {
            let p = amount.clamp(0.0, 1.0);
            let inv = 1.0 - p;
            // CSS Filter Effects 1 §9.1 grayscale matrix
            let m00 = 0.2126 + 0.7874 * inv;
            let m01 = 0.7152 - 0.7152 * inv;
            let m02 = 0.0722 - 0.0722 * inv;
            let m10 = 0.2126 - 0.2126 * inv;
            let m11 = 0.7152 + 0.2848 * inv;
            let m12 = 0.0722 - 0.0722 * inv;
            let m20 = 0.2126 - 0.2126 * inv;
            let m21 = 0.7152 - 0.7152 * inv;
            let m22 = 0.0722 + 0.9278 * inv;
            apply_rgb_matrix(data, [m00, m01, m02, m10, m11, m12, m20, m21, m22]);
        }
        FilterOp::Sepia(amount) => {
            let p = amount.clamp(0.0, 1.0);
            let inv = 1.0 - p;
            // CSS Filter Effects 1 §9.1 sepia matrix
            let m00 = 0.393 + 0.607 * inv;
            let m01 = 0.769 - 0.769 * inv;
            let m02 = 0.189 - 0.189 * inv;
            let m10 = 0.349 - 0.349 * inv;
            let m11 = 0.686 + 0.314 * inv;
            let m12 = 0.168 - 0.168 * inv;
            let m20 = 0.272 - 0.272 * inv;
            let m21 = 0.534 - 0.534 * inv;
            let m22 = 0.131 + 0.869 * inv;
            apply_rgb_matrix(data, [m00, m01, m02, m10, m11, m12, m20, m21, m22]);
        }
        FilterOp::Saturate(amount) => {
            let s = amount.max(0.0);
            // CSS Filter Effects 1 §9.1 saturate matrix
            let m00 = 0.213 + 0.787 * s;
            let m01 = 0.715 - 0.715 * s;
            let m02 = 0.072 - 0.072 * s;
            let m10 = 0.213 - 0.213 * s;
            let m11 = 0.715 + 0.285 * s;
            let m12 = 0.072 - 0.072 * s;
            let m20 = 0.213 - 0.213 * s;
            let m21 = 0.715 - 0.715 * s;
            let m22 = 0.072 + 0.928 * s;
            apply_rgb_matrix(data, [m00, m01, m02, m10, m11, m12, m20, m21, m22]);
        }
        FilterOp::HueRotate(rad) => {
            let c = rad.cos();
            let s = rad.sin();
            // CSS Filter Effects 1 §9.1 hue-rotate matrix
            let m00 = 0.213 + 0.787 * c - 0.213 * s;
            let m01 = 0.715 - 0.715 * c - 0.715 * s;
            let m02 = 0.072 - 0.072 * c + 0.928 * s;
            let m10 = 0.213 - 0.213 * c + 0.143 * s;
            let m11 = 0.715 + 0.285 * c + 0.140 * s;
            let m12 = 0.072 - 0.072 * c - 0.283 * s;
            let m20 = 0.213 - 0.213 * c - 0.787 * s;
            let m21 = 0.715 - 0.715 * c + 0.715 * s;
            let m22 = 0.072 + 0.928 * c + 0.072 * s;
            apply_rgb_matrix(data, [m00, m01, m02, m10, m11, m12, m20, m21, m22]);
        }
        FilterOp::Blur(_) | FilterOp::DropShadow { .. } => {}
    }
}

#[inline]
fn apply_rgb_matrix(data: &mut [u8], m: [f32; 9]) {
    for px in data.chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            continue;
        }
        let af = a as f32;
        let r = px[0] as f32;
        let g = px[1] as f32;
        let b = px[2] as f32;
        let nr = (m[0] * r + m[1] * g + m[2] * b).clamp(0.0, af);
        let ng = (m[3] * r + m[4] * g + m[5] * b).clamp(0.0, af);
        let nb = (m[6] * r + m[7] * g + m[8] * b).clamp(0.0, af);
        px[0] = nr.round() as u8;
        px[1] = ng.round() as u8;
        px[2] = nb.round() as u8;
    }
}

/// Downsample a premultiplied RGBA8 pixmap by 2x using a 2x2 box average (clamping
/// odd right/bottom edges instead of zero-padding, preventing dark edge artifacts
/// on frosted-glass `backdrop-filter` and preventing thin-line aliasing dropout).
fn downsample_2x_box(src: &Pixmap) -> Option<Pixmap> {
    let sw = src.width() as usize;
    let sh = src.height() as usize;
    let dw = sw.div_ceil(2).max(1);
    let dh = sh.div_ceil(2).max(1);
    let mut dst = Pixmap::new(dw as u32, dh as u32)?;
    let s = src.data();
    let d = dst.data_mut();
    for y in 0..dh {
        let sy0 = (y * 2).min(sh - 1);
        let sy1 = (y * 2 + 1).min(sh - 1);
        let row0 = sy0 * sw * 4;
        let row1 = sy1 * sw * 4;
        let drow = y * dw * 4;
        for x in 0..dw {
            let sx0 = (x * 2).min(sw - 1) * 4;
            let sx1 = (x * 2 + 1).min(sw - 1) * 4;
            let di = drow + x * 4;
            for c in 0..4 {
                let sum = s[row0 + sx0 + c] as u32
                    + s[row0 + sx1 + c] as u32
                    + s[row1 + sx0 + c] as u32
                    + s[row1 + sx1 + c] as u32;
                d[di + c] = ((sum + 2) >> 2) as u8;
            }
        }
    }
    Some(dst)
}

/// Apply blur with automatic 2x2 box-filter downscaling for large radii.
fn blur_pixmap_adaptive(pixmap: &mut Pixmap, radius: f32) {
    if radius < 0.5 {
        return;
    }
    let w = pixmap.width();
    let h = pixmap.height();
    let ds: u32 = if radius >= 20.0 && w >= 16 && h >= 16 {
        4
    } else if radius >= 6.0 && w >= 8 && h >= 8 {
        2
    } else {
        1
    };
    if ds == 1 {
        box_blur(pixmap, radius);
    } else {
        let small = if ds == 4 {
            downsample_2x_box(pixmap).and_then(|mid| downsample_2x_box(&mid))
        } else {
            downsample_2x_box(pixmap)
        };
        if let Some(mut small) = small {
            let inv_ds = 1.0 / ds as f32;
            box_blur(&mut small, radius * inv_ds);
            let paint = tiny_skia::PixmapPaint {
                quality: tiny_skia::FilterQuality::Bilinear,
                ..Default::default()
            };
            let sx = w as f32 / small.width() as f32;
            let sy = h as f32 / small.height() as f32;
            pixmap.data_mut().fill(0);
            pixmap.draw_pixmap(
                0,
                0,
                small.as_ref(),
                &paint,
                tiny_skia::Transform::from_scale(sx, sy),
                None,
            );
        }
    }
}

/// Apply a complete sequence of CSS `FilterOp`s onto `pixmap` in CSS order.
fn apply_filter_ops(pixmap: &mut Pixmap, ops: &[FilterOp]) {
    for op in ops {
        match *op {
            FilterOp::Blur(r) => blur_pixmap_adaptive(pixmap, r),
            FilterOp::DropShadow { dx, dy, blur, color } => {
                let (w, h) = (pixmap.width(), pixmap.height());
                let Some(mut shadow) = Pixmap::new(w, h) else {
                    continue;
                };
                // Tint the source alpha channel with the shadow color.
                let [sr, sg, sb, sa] = color;
                let sa_u = sa as u32;
                let src = pixmap.data();
                let dst = shadow.data_mut();
                for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                    let a = div255(s[3] as u32 * sa_u);
                    if a == 0 {
                        continue;
                    }
                    d[0] = div255(sr as u32 * a) as u8;
                    d[1] = div255(sg as u32 * a) as u8;
                    d[2] = div255(sb as u32 * a) as u8;
                    d[3] = a as u8;
                }
                if blur >= 0.5 {
                    blur_pixmap_adaptive(&mut shadow, blur);
                }
                let Some(mut combined) = Pixmap::new(w, h) else {
                    continue;
                };
                combined.draw_pixmap(
                    dx.round() as i32,
                    dy.round() as i32,
                    shadow.as_ref(),
                    &tiny_skia::PixmapPaint::default(),
                    tiny_skia::Transform::identity(),
                    None,
                );
                combined.draw_pixmap(
                    0,
                    0,
                    pixmap.as_ref(),
                    &tiny_skia::PixmapPaint::default(),
                    tiny_skia::Transform::identity(),
                    None,
                );
                *pixmap = combined;
            }
            _ => apply_pixel_color_op(pixmap, op),
        }
    }
}

fn filter_ops_pad(ops: &[FilterOp]) -> (i32, i32, i32, i32) {
    let (mut left, mut top, mut right, mut bottom) = (0i32, 0i32, 0i32, 0i32);
    for op in ops {
        match *op {
            FilterOp::Blur(r) => {
                let p = box_blur_reach(r);
                left = left.saturating_add(p);
                top = top.saturating_add(p);
                right = right.saturating_add(p);
                bottom = bottom.saturating_add(p);
            }
            FilterOp::DropShadow { dx, dy, blur, .. } => {
                let p = box_blur_reach(blur);
                let l = p + (-dx).max(0.0).ceil() as i32;
                let r = p + dx.max(0.0).ceil() as i32;
                let t = p + (-dy).max(0.0).ceil() as i32;
                let b = p + dy.max(0.0).ceil() as i32;
                left = left.saturating_add(l);
                right = right.saturating_add(r);
                top = top.saturating_add(t);
                bottom = bottom.saturating_add(b);
            }
            _ => {}
        }
    }
    (left, top, right, bottom)
}

impl TinySkiaPainter {
    fn take_offscreen_pixmap(&mut self, w: u32, h: u32) -> Pixmap {
        while let Some((mut pm, prev_dirty)) = self.blur_pool.pop() {
            if pm.width() == w && pm.height() == h {
                if let Some(d) = prev_dirty {
                    let y0 = (d[1].max(0) as usize).min(h as usize);
                    let y1 = (d[3].max(0) as usize).min(h as usize);
                    if y1 > y0 {
                        let stride = w as usize * 4;
                        pm.data_mut()[y0 * stride..y1 * stride].fill(0);
                    }
                }
                return pm;
            }
        }
        Pixmap::new(w.clamp(1, 16384), h.clamp(1, 16384))
            .or_else(|| Pixmap::new(1, 1))
            .expect("1x1 Pixmap allocation failed")
    }

    /// Software rasterizer for CSS `conic-gradient()` / `repeating-conic-gradient()`.
    fn fill_conic_gradient(
        &mut self,
        grad: &peniko::Gradient,
        sweep: peniko::SweepGradientPosition,
        transform: Affine,
        brush_transform: Option<Affine>,
        style: Fill,
        shape: &impl Shape,
    ) {
        if grad.stops.is_empty() {
            return;
        }
        let bounds = device_bounds(shape, transform);
        if self.is_culled(bounds) {
            return;
        }
        let (fw, fh) = (self.pixmap.width() as i32, self.pixmap.height() as i32);
        let mut vis = bounds.intersect(Rect::new(0.0, 0.0, fw as f64, fh as f64));
        if let Some(ref clip) = self.active_clip {
            vis = vis.intersect(clip.bounding_box());
        }
        let x0 = (vis.x0.floor() as i32).clamp(0, fw);
        let y0 = (vis.y0.floor() as i32).clamp(0, fh);
        let x1 = (vis.x1.ceil() as i32).clamp(0, fw);
        let y1 = (vis.y1.ceil() as i32).clamp(0, fh);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let (rw, rh) = ((x1 - x0) as u32, (y1 - y0) as u32);
        let Some(mut out) = Pixmap::new(rw, rh) else {
            return;
        };

        // Precompute a 1024-entry premultiplied RGBA8 color stop LUT.
        // Interpolate in premultiplied space (CSS Images 4 §4.2) to avoid dark
        // gray fringing on `conic-gradient(white, transparent)`.
        let mut stops: Vec<(f32, [f32; 4])> = grad
            .stops
            .iter()
            .map(|s| {
                let (r, g, b, a) = color_to_rgba(s.color.to_alpha_color::<Srgb>());
                let af = a as f32 / 255.0;
                (
                    s.offset.clamp(0.0, 1.0),
                    [r as f32 * af, g as f32 * af, b as f32 * af, a as f32],
                )
            })
            .collect();
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        const LUT_LEN: usize = 1024;
        let mut lut = vec![[0u8; 4]; LUT_LEN];
        for (i, slot) in lut.iter_mut().enumerate() {
            let t = i as f32 / (LUT_LEN - 1) as f32;
            let premul = if t <= stops[0].0 {
                stops[0].1
            } else if t >= stops.last().unwrap().0 {
                stops.last().unwrap().1
            } else {
                let mut res = stops[0].1;
                for pair in stops.windows(2) {
                    if t >= pair[0].0 && t <= pair[1].0 {
                        let span = (pair[1].0 - pair[0].0).max(1e-6);
                        let f = (t - pair[0].0) / span;
                        res = [
                            pair[0].1[0] + (pair[1].1[0] - pair[0].1[0]) * f,
                            pair[0].1[1] + (pair[1].1[1] - pair[0].1[1]) * f,
                            pair[0].1[2] + (pair[1].1[2] - pair[0].1[2]) * f,
                            pair[0].1[3] + (pair[1].1[3] - pair[0].1[3]) * f,
                        ];
                        break;
                    }
                }
                res
            };
            let a = premul[3].clamp(0.0, 255.0).round() as u8;
            *slot = [
                premul[0].clamp(0.0, a as f32).round() as u8,
                premul[1].clamp(0.0, a as f32).round() as u8,
                premul[2].clamp(0.0, a as f32).round() as u8,
                a,
            ];
        }

        // Rasterize the shape into a local coverage mask unless it's an axis-aligned rect.
        let coeffs = transform.as_coeffs();
        let is_aligned_rect =
            shape.as_rect().is_some() && coeffs[1].abs() < 1e-5 && coeffs[2].abs() < 1e-5;
        let shape_mask = if is_aligned_rect {
            None
        } else if let Some(path) = shape_to_path(shape) {
            let local_ts =
                affine_to_transform(Affine::translate((-x0 as f64, -y0 as f64)) * transform);
            let rule = match style {
                Fill::NonZero => FillRule::Winding,
                Fill::EvenOdd => FillRule::EvenOdd,
            };
            tiny_skia::Mask::new(rw, rh).map(|mut m| {
                m.fill_path(&path, rule, true, local_ts);
                m
            })
        } else {
            return;
        };

        let combined = transform * brush_transform.unwrap_or(Affine::IDENTITY);
        let c = combined.as_coeffs();
        if (c[0] * c[3] - c[1] * c[2]).abs() < 1e-12 {
            return;
        }
        let inv = combined.inverse();
        let start = sweep.start_angle as f64;
        let span = (sweep.end_angle - sweep.start_angle) as f64;
        if span.abs() < 1e-9 {
            return;
        }
        let two_pi = std::f64::consts::TAU;
        let cx = sweep.center.x;
        let cy = sweep.center.y;
        let extend = grad.extend;

        let out_data = out.data_mut();
        let mask_data = shape_mask.as_ref().map(|m| m.data());
        for py in 0..rh as usize {
            let dev_y = y0 as f64 + py as f64 + 0.5;
            let row_off = py * rw as usize;
            for px in 0..rw as usize {
                let cov = mask_data.map_or(255u8, |m| m[row_off + px]);
                if cov == 0 {
                    continue;
                }
                let dev_x = x0 as f64 + px as f64 + 0.5;
                let g = inv * kurbo::Point::new(dev_x, dev_y);
                let mut angle = (g.y - cy).atan2(g.x - cx);
                if angle < 0.0 {
                    angle += two_pi;
                }
                let mut t = (angle - start) / span;
                t = match extend {
                    peniko::Extend::Pad => t.clamp(0.0, 1.0),
                    peniko::Extend::Repeat => t.rem_euclid(1.0),
                    peniko::Extend::Reflect => {
                        let r = t.rem_euclid(2.0);
                        if r > 1.0 { 2.0 - r } else { r }
                    }
                };
                let idx = (t * (LUT_LEN - 1) as f64).round().clamp(0.0, (LUT_LEN - 1) as f64) as usize;
                let mut color = lut[idx];
                if cov < 255 {
                    let cv = cov as u32;
                    color[0] = div255(color[0] as u32 * cv) as u8;
                    color[1] = div255(color[1] as u32 * cv) as u8;
                    color[2] = div255(color[2] as u32 * cv) as u8;
                    color[3] = div255(color[3] as u32 * cv) as u8;
                }
                let dst = &mut out_data[(row_off + px) * 4..(row_off + px) * 4 + 4];
                dst.copy_from_slice(&color);
            }
        }

        let draw_rect = Rect::new(x0 as f64, y0 as f64, x1 as f64, y1 as f64);
        self.mark_dirty(draw_rect);
        let clip_mask = self.clip_mask_for(draw_rect);
        self.pixmap.draw_pixmap(
            x0,
            y0,
            out.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            tiny_skia::Transform::identity(),
            clip_mask.as_deref(),
        );
    }
}

/// Returns `true` when `path` transformed by `transform` is an axis-aligned
/// rectangle whose edges align with the integer bounds `(cx0, cy0, cx1, cy1)`
/// (allowing `apply_backdrop_filter` / `draw_inset_box_shadow` to skip allocating
/// a full per-pixel `tiny_skia::Mask` for sharp-cornered boxes).
fn bezpath_is_axis_aligned_rect(
    path: &kurbo::BezPath,
    transform: Affine,
    cx0: i32,
    cy0: i32,
    cx1: i32,
    cy1: i32,
) -> bool {
    let c = transform.as_coeffs();
    if c[1].abs() > 1e-4 || c[2].abs() > 1e-4 {
        return false;
    }
    let mut pts = [kurbo::Point::ZERO; 5];
    let mut n = 0usize;
    for el in path.elements() {
        match *el {
            kurbo::PathEl::MoveTo(p) => {
                if n != 0 {
                    return false;
                }
                pts[0] = transform * p;
                n = 1;
            }
            kurbo::PathEl::LineTo(p) => {
                if n == 0 || n >= 5 {
                    return false;
                }
                pts[n] = transform * p;
                n += 1;
            }
            kurbo::PathEl::ClosePath => {}
            _ => return false,
        }
    }
    // 4 vertices (MoveTo + 3 LineTo + ClosePath) or 5 when the last LineTo closes back to pts[0].
    if n == 5 {
        if (pts[4].x - pts[0].x).abs() > 1e-3 || (pts[4].y - pts[0].y).abs() > 1e-3 {
            return false;
        }
        n = 4;
    }
    if n != 4 {
        return false;
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for p in &pts[..4] {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }
    if min_x > cx0 as f64 + 1e-3
        || min_y > cy0 as f64 + 1e-3
        || max_x < cx1 as f64 - 1e-3
        || max_y < cy1 as f64 - 1e-3
    {
        return false;
    }
    // Verify each consecutive edge is strictly horizontal or vertical.
    for i in 0..4 {
        let a = pts[i];
        let b = pts[(i + 1) & 3];
        let horiz = (a.y - b.y).abs() <= 1e-3 && (a.x - b.x).abs() > 1e-3;
        let vert = (a.x - b.x).abs() <= 1e-3 && (a.y - b.y).abs() > 1e-3;
        if !(horiz || vert) {
            return false;
        }
    }
    true
}

impl BlurLayer for TinySkiaPainter {
    fn push_filter_layer(&mut self, ops: Vec<FilterOp>) {
        let (w, h) = (self.pixmap.width().max(1), self.pixmap.height().max(1));
        let offscreen = self.take_offscreen_pixmap(w, h);
        let saved = std::mem::replace(&mut self.pixmap, offscreen);
        self.surface_depth += 1;
        self.surface_seq += 1;
        self.blur_stack.push(BlurEntry {
            saved,
            ops,
            saved_dirty: self.dirty.take(),
            transparent_for_backdrop: false,
            seq: self.surface_seq,
        });
    }

    fn push_mask_layer(&mut self) {
        self.push_filter_layer(Vec::new());
        if let Some(last) = self.blur_stack.last_mut() {
            last.transparent_for_backdrop = true;
        }
    }

    fn push_isolated_layer(&mut self) {
        self.push_filter_layer(Vec::new());
        if let Some(last) = self.blur_stack.last_mut() {
            last.transparent_for_backdrop = true;
        }
    }

    fn apply_backdrop_blur(&mut self, radius_px: f32, rect: (f32, f32, f32, f32)) {
        let (x0, y0, x1, y1) = rect;
        let path = kurbo::Shape::to_path(&Rect::new(x0 as f64, y0 as f64, x1 as f64, y1 as f64), 0.1);
        self.apply_backdrop_filter(&[FilterOp::Blur(radius_px)], Affine::IDENTITY, &path);
    }

    fn apply_backdrop_filter(
        &mut self,
        ops: &[FilterOp],
        transform: Affine,
        shape: &kurbo::BezPath,
    ) {
        if ops.is_empty() {
            return;
        }
        let (fb_w, fb_h) = (self.pixmap.width() as i32, self.pixmap.height() as i32);
        let elem_bounds = device_bounds(shape, transform);
        if self.is_culled(elem_bounds) {
            return;
        }
        let mut cx0 = (elem_bounds.x0.floor() as i32).clamp(0, fb_w);
        let mut cy0 = (elem_bounds.y0.floor() as i32).clamp(0, fb_h);
        let mut cx1 = (elem_bounds.x1.ceil() as i32).clamp(0, fb_w);
        let mut cy1 = (elem_bounds.y1.ceil() as i32).clamp(0, fb_h);
        if let Some(ref clip) = self.active_clip {
            let cb = clip.bounding_box();
            cx0 = cx0.max(cb.x0.floor() as i32);
            cy0 = cy0.max(cb.y0.floor() as i32);
            cx1 = cx1.min(cb.x1.ceil() as i32);
            cy1 = cy1.min(cb.y1.ceil() as i32);
        }
        if cx1 <= cx0 || cy1 <= cy0 {
            return;
        }
        let (pl, pt, pr, pb) = filter_ops_pad(ops);
        let pad_l = pl.max(1);
        let pad_t = pt.max(1);
        let pad_r = pr.max(1);
        let pad_b = pb.max(1);
        let px0 = (cx0 - pad_l).max(0);
        let py0 = (cy0 - pad_t).max(0);
        let px1 = (cx1 + pad_r).min(fb_w);
        let py1 = (cy1 + pad_b).min(fb_h);
        let (w, h) = ((px1 - px0).max(0) as u32, (py1 - py0).max(0) as u32);
        if w == 0 || h == 0 {
            return;
        }
        let is_offscreen = !self.blur_stack.is_empty()
            || self
                .layer_stack
                .iter()
                .any(|e| e.blend_offscreen.is_some());

        let cw = (cx1 - cx0) as u32;
        let ch = (cy1 - cy0) as u32;
        let off_x = (cx0 - px0) as usize;
        let off_y = (cy0 - py0) as usize;

        // Clip filtered backdrop to the element's exact rounded/transformed shape
        // (skip mask allocation when the shape is already an integer-aligned rect).
        let shape_mask = if bezpath_is_axis_aligned_rect(shape, transform, cx0, cy0, cx1, cy1) {
            None
        } else if let Some(local_path) = shape_to_path(shape) {
            let local_ts = affine_to_transform(
                Affine::translate((-cx0 as f64, -cy0 as f64)) * transform,
            );
            tiny_skia::Mask::new(cw, ch).map(|mut m| {
                m.fill_path(&local_path, FillRule::Winding, true, local_ts);
                m
            })
        } else {
            None
        };

        let clipped_bounds = Rect::new(cx0 as f64, cy0 as f64, cx1 as f64, cy1 as f64);
        self.mark_dirty(clipped_bounds);
        let clip_mask = if matches!(self.active_clip, Some(ClipRegion::Rect(_))) {
            None
        } else {
            self.clip_mask_for(clipped_bounds)
        };

        // Fast path for live-canvas `backdrop-filter: blur(>= 6px)` (optionally
        // combined with color filters like `saturate()` / `brightness()`): downsample
        // directly from `self.pixmap` into a 1/2x or 1/4x pixmap, run the blur & color
        // ops at reduced resolution (4x-16x fewer pixels, zero full-res copy Pixmap),
        // and bilinearly upsample directly back onto `self.pixmap` in one pass.
        let max_blur = ops
            .iter()
            .filter_map(|op| match *op {
                FilterOp::Blur(r) => Some(r),
                _ => None,
            })
            .fold(0.0f32, f32::max);
        let has_drop_shadow = ops
            .iter()
            .any(|op| matches!(op, FilterOp::DropShadow { .. }));
        if !is_offscreen && !has_drop_shadow && max_blur >= 6.0 && w >= 16 && h >= 16 {
            let ds: usize = if max_blur >= 20.0 && w >= 32 && h >= 32 { 4 } else { 2 };
            let sw = (w as usize).div_ceil(ds) as u32;
            let sh = (h as usize).div_ceil(ds) as u32;
            if let Some(mut small) = Pixmap::new(sw, sh) {
                let bdata = self.pixmap.data();
                let bw = self.pixmap.width() as usize;
                let bh = self.pixmap.height() as usize;
                let sdata = small.data_mut();
                let sw_u = sw as usize;
                let sh_u = sh as usize;
                let shift = if ds == 4 { 4u32 } else { 2u32 };
                let half = 1u32 << (shift - 1);
                for sy in 0..sh_u {
                    let by0 = (py0 as usize) + sy * ds;
                    for sx in 0..sw_u {
                        let bx0 = (px0 as usize) + sx * ds;
                        let (mut ar, mut ag, mut ab, mut aa) = (0u32, 0u32, 0u32, 0u32);
                        for dy in 0..ds {
                            let y = (by0 + dy).min(bh - 1);
                            let row = y * bw * 4;
                            for dx in 0..ds {
                                let x = (bx0 + dx).min(bw - 1);
                                let i = row + x * 4;
                                unsafe {
                                    ar += *bdata.get_unchecked(i) as u32;
                                    ag += *bdata.get_unchecked(i + 1) as u32;
                                    ab += *bdata.get_unchecked(i + 2) as u32;
                                    aa += *bdata.get_unchecked(i + 3) as u32;
                                }
                            }
                        }
                        let di = (sy * sw_u + sx) * 4;
                        sdata[di] = ((ar + half) >> shift) as u8;
                        sdata[di + 1] = ((ag + half) >> shift) as u8;
                        sdata[di + 2] = ((ab + half) >> shift) as u8;
                        sdata[di + 3] = ((aa + half) >> shift) as u8;
                    }
                }
                let inv_ds = 1.0 / ds as f32;
                for op in ops {
                    match *op {
                        FilterOp::Blur(r) => box_blur(&mut small, r * inv_ds),
                        _ => apply_pixel_color_op(&mut small, op),
                    }
                }
                // Bilinear upsample from `small` directly into `self.pixmap[cy0..cy1, cx0..cx1]`.
                let rw = cw as usize;
                let rh = ch as usize;
                let mut x_taps = std::mem::take(&mut self.scratch_x_taps);
                x_taps.clear();
                x_taps.reserve(rw);
                let max_sx = (sw_u - 1) as f32;
                let max_sy = (sh_u - 1) as f32;
                for col in 0..rw {
                    let u = ((off_x + col) as f32 + 0.5) * inv_ds - 0.5;
                    let uc = u.clamp(0.0, max_sx);
                    let x0 = uc.floor() as usize;
                    let x1 = (x0 + 1).min(sw_u - 1);
                    let fx = ((uc - x0 as f32) * 256.0).round() as u32;
                    x_taps.push((x0 * 4, x1 * 4, fx));
                }
                let src = small.data();
                let src_stride = sw_u * 4;
                let fb_w = self.pixmap.width() as usize;
                let dst = self.pixmap.data_mut();
                let sm_data = shape_mask.as_ref().map(|m| m.data());
                let cm_data = clip_mask.as_deref().map(|m| m.data());
                for row in 0..rh {
                    let v = ((off_y + row) as f32 + 0.5) * inv_ds - 0.5;
                    let vc = v.clamp(0.0, max_sy);
                    let y0 = vc.floor() as usize;
                    let y1 = (y0 + 1).min(sh_u - 1);
                    let fy = ((vc - y0 as f32) * 256.0).round() as u32;
                    let inv_fy = 256 - fy;
                    let r0 = y0 * src_stride;
                    let r1 = y1 * src_stride;
                    let py = (cy0 as usize) + row;
                    let dst_row = py * fb_w * 4;
                    let sm_row = row * rw;
                    let cm_row = py * fb_w;
                    for (col, &(x0b, x1b, fx)) in x_taps.iter().enumerate() {
                        let px_x = (cx0 as usize) + col;
                        let sm_a = sm_data.map_or(255u32, |m| unsafe { *m.get_unchecked(sm_row + col) as u32 });
                        if sm_a == 0 {
                            continue;
                        }
                        let cm_a = cm_data.map_or(255u32, |m| unsafe { *m.get_unchecked(cm_row + px_x) as u32 });
                        if cm_a == 0 {
                            continue;
                        }
                        let inv_fx = 256 - fx;
                        let w00 = inv_fx * inv_fy;
                        let w10 = fx * inv_fy;
                        let w01 = inv_fx * fy;
                        let w11 = fx * fy;
                        let i00 = r0 + x0b;
                        let i10 = r0 + x1b;
                        let i01 = r1 + x0b;
                        let i11 = r1 + x1b;
                        unsafe {
                            let fr = ((*src.get_unchecked(i00) as u32 * w00
                                + *src.get_unchecked(i10) as u32 * w10
                                + *src.get_unchecked(i01) as u32 * w01
                                + *src.get_unchecked(i11) as u32 * w11
                                + 32768) >> 16) as u8;
                            let fg = ((*src.get_unchecked(i00 + 1) as u32 * w00
                                + *src.get_unchecked(i10 + 1) as u32 * w10
                                + *src.get_unchecked(i01 + 1) as u32 * w01
                                + *src.get_unchecked(i11 + 1) as u32 * w11
                                + 32768) >> 16) as u8;
                            let fb = ((*src.get_unchecked(i00 + 2) as u32 * w00
                                + *src.get_unchecked(i10 + 2) as u32 * w10
                                + *src.get_unchecked(i01 + 2) as u32 * w01
                                + *src.get_unchecked(i11 + 2) as u32 * w11
                                + 32768) >> 16) as u8;
                            let fa = ((*src.get_unchecked(i00 + 3) as u32 * w00
                                + *src.get_unchecked(i10 + 3) as u32 * w10
                                + *src.get_unchecked(i01 + 3) as u32 * w01
                                + *src.get_unchecked(i11 + 3) as u32 * w11
                                + 32768) >> 16) as u8;
                            let di = dst_row + px_x * 4;
                            let cov = if sm_a == 255 {
                                cm_a
                            } else if cm_a == 255 {
                                sm_a
                            } else {
                                div255(sm_a * cm_a)
                            };
                            if cov == 255 {
                                *dst.get_unchecked_mut(di) = fr;
                                *dst.get_unchecked_mut(di + 1) = fg;
                                *dst.get_unchecked_mut(di + 2) = fb;
                                *dst.get_unchecked_mut(di + 3) = fa;
                            } else if cov > 0 {
                                let inv = 255 - cov;
                                *dst.get_unchecked_mut(di) =
                                    div255(fr as u32 * cov + *dst.get_unchecked(di) as u32 * inv) as u8;
                                *dst.get_unchecked_mut(di + 1) =
                                    div255(fg as u32 * cov + *dst.get_unchecked(di + 1) as u32 * inv) as u8;
                                *dst.get_unchecked_mut(di + 2) =
                                    div255(fb as u32 * cov + *dst.get_unchecked(di + 2) as u32 * inv) as u8;
                                *dst.get_unchecked_mut(di + 3) =
                                    div255(fa as u32 * cov + *dst.get_unchecked(di + 3) as u32 * inv) as u8;
                            }
                        }
                    }
                }
                self.scratch_x_taps = x_taps;
                return;
            }
        }

        let Some(mut region) = Pixmap::new(w, h) else {
            return;
        };
        // Resolve the true backdrop surface in chronological push order:
        // peel back only the current element's own pre-backdrop wrappers
        // (`mask-image` / `isolation: isolate` / empty `mix-blend-mode`), while
        // stopping at any ancestor backdrop root (e.g. ancestor `filter` or
        // non-empty `mix-blend-mode`) so we never sample a blank offscreen buffer
        // or pierce an ancestor's backdrop root.
        let mut backdrop_ref = self.pixmap.as_ref();
        let mut blur_idx = self.blur_stack.len();
        let mut blend_indices: Vec<usize> = self
            .layer_stack
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.blend_offscreen.as_ref().map(|_| i))
            .collect();
        let mut cur_dirty = self.dirty;
        loop {
            let top_blur_seq = blur_idx.checked_sub(1).map(|i| self.blur_stack[i].seq);
            let top_blend_seq = blend_indices
                .last()
                .and_then(|&i| self.layer_stack[i].blend_offscreen.as_ref().map(|b| b.3));
            match (top_blur_seq, top_blend_seq) {
                (Some(bs), ls) if ls.is_none_or(|s| bs >= s) => {
                    let entry = &self.blur_stack[blur_idx - 1];
                    if entry.transparent_for_backdrop && cur_dirty.is_none() {
                        backdrop_ref = entry.saved.as_ref();
                        cur_dirty = entry.saved_dirty;
                        blur_idx -= 1;
                        continue;
                    }
                    break;
                }
                (_, Some(_)) => {
                    let li = *blend_indices.last().unwrap();
                    let layer = &self.layer_stack[li];
                    if cur_dirty.is_none()
                        && let Some((ref saved, _, _, _)) = layer.blend_offscreen
                    {
                        backdrop_ref = saved.as_ref();
                        cur_dirty = layer.saved_dirty;
                        blend_indices.pop();
                        continue;
                    }
                    break;
                }
                _ => break,
            }
        }
        region.draw_pixmap(
            -px0,
            -py0,
            backdrop_ref,
            &tiny_skia::PixmapPaint::default(),
            tiny_skia::Transform::identity(),
            None,
        );
        apply_filter_ops(&mut region, ops);

        if is_offscreen {
            // Inside an offscreen mask/blend group: write filtered backdrop masked by
            // `shape_mask` so outer `mask-image` / `clip-path` / `opacity` apply to it.
            let Some(keep) = tiny_skia::IntRect::from_ltrb(
                cx0 - px0,
                cy0 - py0,
                cx1 - px0,
                cy1 - py0,
            ) else {
                return;
            };
            let Some(mut cropped) = region.clone_rect(keep) else {
                return;
            };
            if let Some(ref sm) = shape_mask {
                let mdata = sm.data();
                let cdata = cropped.data_mut();
                for (px, &ma) in cdata.chunks_exact_mut(4).zip(mdata.iter()) {
                    if ma == 255 {
                        continue;
                    }
                    if ma == 0 {
                        px.fill(0);
                    } else {
                        let m = ma as u32;
                        px[0] = div255(px[0] as u32 * m) as u8;
                        px[1] = div255(px[1] as u32 * m) as u8;
                        px[2] = div255(px[2] as u32 * m) as u8;
                        px[3] = div255(px[3] as u32 * m) as u8;
                    }
                }
            }
            self.pixmap.draw_pixmap(
                cx0,
                cy0,
                cropped.as_ref(),
                &tiny_skia::PixmapPaint::default(),
                tiny_skia::Transform::identity(),
                clip_mask.as_deref(),
            );
        } else {
            // Directly on live canvas: read straight from `region` at `(off_x, off_y)`
            // without allocating an intermediate `clone_rect` copy.
            let fb_w = self.pixmap.width() as usize;
            let dst = self.pixmap.data_mut();
            let src = region.data();
            let reg_w = region.width() as usize;
            let sm_data = shape_mask.as_ref().map(|m| m.data());
            let cm_data = clip_mask.as_deref().map(|m| m.data());
            let rw = cw as usize;
            let rh = ch as usize;
            if sm_data.is_none() && cm_data.is_none() {
                let row_bytes = rw * 4;
                let dst_x_off = (cx0 as usize) * 4;
                let src_x_off = off_x * 4;
                for row in 0..rh {
                    let dst_i = ((cy0 as usize) + row) * fb_w * 4 + dst_x_off;
                    let src_i = (off_y + row) * reg_w * 4 + src_x_off;
                    dst[dst_i..dst_i + row_bytes]
                        .copy_from_slice(&src[src_i..src_i + row_bytes]);
                }
            } else {
                for row in 0..rh {
                    let py = (cy0 as usize) + row;
                    let dst_row = py * fb_w * 4;
                    let src_row = (off_y + row) * reg_w * 4 + off_x * 4;
                    let sm_row = row * rw;
                    let cm_row = py * fb_w;
                    for col in 0..rw {
                        let px_x = (cx0 as usize) + col;
                        let sm_a = sm_data.map_or(255u32, |m| m[sm_row + col] as u32);
                        if sm_a == 0 {
                            continue;
                        }
                        let cm_a = cm_data.map_or(255u32, |m| m[cm_row + px_x] as u32);
                        if cm_a == 0 {
                            continue;
                        }
                        let cov = if sm_a == 255 {
                            cm_a
                        } else if cm_a == 255 {
                            sm_a
                        } else {
                            div255(sm_a * cm_a)
                        };
                        if cov == 0 {
                            continue;
                        }
                        let di = dst_row + px_x * 4;
                        let si = src_row + col * 4;
                        if cov == 255 {
                            dst[di..di + 4].copy_from_slice(&src[si..si + 4]);
                        } else {
                            let inv = 255 - cov;
                            dst[di] = div255(src[si] as u32 * cov + dst[di] as u32 * inv) as u8;
                            dst[di + 1] =
                                div255(src[si + 1] as u32 * cov + dst[di + 1] as u32 * inv) as u8;
                            dst[di + 2] =
                                div255(src[si + 2] as u32 * cov + dst[di + 2] as u32 * inv) as u8;
                            dst[di + 3] =
                                div255(src[si + 3] as u32 * cov + dst[di + 3] as u32 * inv) as u8;
                        }
                    }
                }
            }
        }
    }

    #[inline]
    fn swap_glyph_cache(&mut self, other: &mut TinySkiaPainter) {
        std::mem::swap(&mut self.glyph_cache, &mut other.glyph_cache);
    }

    #[inline]
    fn viewport_clip_y(&self) -> (f64, f64) {
        let fh = self.pixmap.height() as f64;
        if let Some(ref clip) = self.active_clip {
            let cb = clip.bounding_box();
            (cb.y0.max(0.0), cb.y1.min(fh))
        } else {
            (0.0, fh)
        }
    }

    #[inline]
    fn clip_bounds(&self) -> Option<(f64, f64, f64, f64)> {
        let cb = self.active_clip.as_ref()?.bounding_box();
        Some((cb.x0, cb.y0, cb.x1, cb.y1))
    }

    #[cfg(feature = "svg")]
    fn draw_cached_svg(&mut self, svg: &Arc<usvg::Tree>, transform: Affine) {
        const MAX_CACHED_SVG_DIM: u32 = 512;
        const MAX_SVG_CACHE_ENTRIES: usize = 192;
        const MAX_SVG_CACHE_BYTES: usize = 16 * 1024 * 1024;

        let coeffs = transform.as_coeffs();
        let axis_aligned = coeffs[1].abs() < 1e-4
            && coeffs[2].abs() < 1e-4
            && coeffs[0] > 0.0
            && coeffs[3] > 0.0;
        let svg_size = svg.size();
        let svg_w = svg_size.width() as f64;
        let svg_h = svg_size.height() as f64;
        if !axis_aligned || svg_w <= 0.0 || svg_h <= 0.0 {
            anyrender_svg::render_svg_tree(self, svg, transform);
            return;
        }
        let w_px = (svg_w * coeffs[0]).round() as u32;
        let h_px = (svg_h * coeffs[3]).round() as u32;
        if w_px == 0 || h_px == 0 {
            return;
        }
        let tx = coeffs[4];
        let ty = coeffs[5];
        // Pad the cached pixmap when `overflow: visible` strokes/shapes extend outside
        // `0..svg_w, 0..svg_h` so stroked icons still hit the SVG cache without clipping.
        let sx = w_px as f64 / svg_w;
        let sy = h_px as f64 / svg_h;
        let ab = svg.root().abs_bounding_box();
        let pad_l = ((-ab.left() as f64 * sx).ceil().clamp(0.0, MAX_CACHED_SVG_DIM as f64 + 1.0)) as i32;
        let pad_t = ((-ab.top() as f64 * sy).ceil().clamp(0.0, MAX_CACHED_SVG_DIM as f64 + 1.0)) as i32;
        let pad_r = (((ab.right() as f64 - svg_w) * sx).ceil().clamp(0.0, MAX_CACHED_SVG_DIM as f64 + 1.0)) as i32;
        let pad_b = (((ab.bottom() as f64 - svg_h) * sy).ceil().clamp(0.0, MAX_CACHED_SVG_DIM as f64 + 1.0)) as i32;
        let cw = w_px.saturating_add(pad_l.saturating_add(pad_r) as u32);
        let ch = h_px.saturating_add(pad_t.saturating_add(pad_b) as u32);
        let bounds = Rect::new(
            tx - pad_l as f64,
            ty - pad_t as f64,
            tx - pad_l as f64 + cw as f64,
            ty - pad_t as f64 + ch as f64,
        );
        if self.is_culled(bounds) {
            return;
        }
        if cw > MAX_CACHED_SVG_DIM || ch > MAX_CACHED_SVG_DIM {
            anyrender_svg::render_svg_tree(self, svg, transform);
            return;
        }

        let key = (Arc::as_ptr(svg) as usize, w_px, h_px);
        self.mark_dirty(bounds);
        let mask = self.clip_mask_for(bounds);
        let tx_i = tx.round() as i32;
        let ty_i = ty.round() as i32;
        if let Some(cached) = self.svg_cache.get(&key) {
            self.pixmap.draw_pixmap(
                tx_i - cached.pad_l,
                ty_i - cached.pad_t,
                cached.pixmap.as_ref(),
                &tiny_skia::PixmapPaint::default(),
                tiny_skia::Transform::identity(),
                mask.as_deref(),
            );
            return;
        }
        let mut sub = TinySkiaPainter::new(cw, ch);
        let local_xform = Affine::translate((pad_l as f64, pad_t as f64))
            * Affine::scale_non_uniform(sx, sy);
        anyrender_svg::render_svg_tree(&mut sub, svg, local_xform);
        self.pixmap.draw_pixmap(
            tx_i - pad_l,
            ty_i - pad_t,
            sub.pixmap.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            tiny_skia::Transform::identity(),
            mask.as_deref(),
        );
        let entry_bytes = (cw as usize) * (ch as usize) * 4;
        if self.svg_cache.len() >= MAX_SVG_CACHE_ENTRIES
            || self.svg_cache_bytes + entry_bytes > MAX_SVG_CACHE_BYTES
        {
            self.svg_cache.clear();
            self.svg_cache_bytes = 0;
        }
        self.svg_cache_bytes += entry_bytes;
        self.svg_cache.insert(
            key,
            CachedSvg {
                _tree: Arc::clone(svg),
                pixmap: sub.pixmap,
                pad_l,
                pad_t,
            },
        );
    }

    fn pop_filter_layer(&mut self) {
        let Some(entry) = self.blur_stack.pop() else {
            return;
        };
        self.surface_depth = self.surface_depth.saturating_sub(1);
        let layer = std::mem::replace(&mut self.pixmap, entry.saved);

        // What the element actually painted into the offscreen surface.
        let content = self.dirty;
        self.dirty = entry.saved_dirty;

        // Nothing was drawn: recycle the clean surface immediately.
        let Some(d) = content else {
            if self.blur_pool.len() < 2 {
                self.blur_pool.push((layer, None));
            }
            return;
        };

        let (pl, pt, pr, pb) = filter_ops_pad(&entry.ops);
        let (w, h) = (self.pixmap.width() as i32, self.pixmap.height() as i32);
        let x0 = d[0].saturating_sub(pl).max(0);
        let y0 = d[1].saturating_sub(pt).max(0);
        let x1 = d[2].saturating_add(pr).min(w);
        let y1 = d[3].saturating_add(pb).min(h);
        if let (Some(rect), true) = (tiny_skia::IntRect::from_ltrb(x0, y0, x1, y1), x1 > x0 && y1 > y0)
        {
            let region_rect = Rect::new(x0 as f64, y0 as f64, x1 as f64, y1 as f64);
            self.mark_dirty_device(region_rect);
            let mask = self.clip_mask_for(region_rect);
            if let Some(mut region) = layer.clone_rect(rect) {
                apply_filter_ops(&mut region, &entry.ops);
                self.pixmap.draw_pixmap(
                    x0,
                    y0,
                    region.as_ref(),
                    &tiny_skia::PixmapPaint::default(),
                    tiny_skia::Transform::identity(),
                    mask.as_deref(),
                );
            }
        }
        if self.blur_pool.len() < 2 {
            self.blur_pool.push((layer, Some(d)));
        }
    }

    fn pop_mask_layer(&mut self, mask_pm: &Pixmap, dst_x: i32, dst_y: i32, luminance: bool) {
        let Some(entry) = self.blur_stack.pop() else {
            return;
        };
        self.surface_depth = self.surface_depth.saturating_sub(1);
        let layer = std::mem::replace(&mut self.pixmap, entry.saved);
        let content = self.dirty;
        self.dirty = entry.saved_dirty;

        let Some(d) = content else {
            if self.blur_pool.len() < 2 {
                self.blur_pool.push((layer, None));
            }
            return;
        };

        let (fw, fh) = (self.pixmap.width() as i32, self.pixmap.height() as i32);
        let (mw, mh) = (mask_pm.width() as i32, mask_pm.height() as i32);
        let x0 = d[0].max(dst_x).max(0);
        let y0 = d[1].max(dst_y).max(0);
        let x1 = d[2].min(dst_x + mw).min(fw);
        let y1 = d[3].min(dst_y + mh).min(fh);
        if let (Some(rect), true) = (tiny_skia::IntRect::from_ltrb(x0, y0, x1, y1), x1 > x0 && y1 > y0)
        {
            if let Some(mut region) = layer.clone_rect(rect) {
                let rw = (x1 - x0) as usize;
                let rh = (y1 - y0) as usize;
                let m_stride = mw as usize * 4;
                let m_data = mask_pm.data();
                let r_data = region.data_mut();
                let ox = (x0 - dst_x) as usize;
                let oy = (y0 - dst_y) as usize;
                for row in 0..rh {
                    let m_row = &m_data[(oy + row) * m_stride + ox * 4..];
                    let r_row = &mut r_data[row * rw * 4..(row + 1) * rw * 4];
                    for col in 0..rw {
                        let ma = if luminance {
                            // CSS Masking 1 §7.4: luminance mask uses Rec.709 luma * alpha.
                            // Since `mask_pm` is premultiplied RGBA8, `(0.2126*R + 0.7152*G + 0.0722*B)`
                            // already equals `luma * alpha`.
                            let r = m_row[col * 4] as u32;
                            let g = m_row[col * 4 + 1] as u32;
                            let b = m_row[col * 4 + 2] as u32;
                            ((54 * r + 183 * g + 19 * b + 128) >> 8).min(255)
                        } else {
                            m_row[col * 4 + 3] as u32
                        };
                        let px = &mut r_row[col * 4..col * 4 + 4];
                        if ma == 0 || px[3] == 0 {
                            px.fill(0);
                        } else if ma < 255 {
                            px[0] = div255(px[0] as u32 * ma) as u8;
                            px[1] = div255(px[1] as u32 * ma) as u8;
                            px[2] = div255(px[2] as u32 * ma) as u8;
                            px[3] = div255(px[3] as u32 * ma) as u8;
                        }
                    }
                }
                let region_rect = Rect::new(x0 as f64, y0 as f64, x1 as f64, y1 as f64);
                self.mark_dirty_device(region_rect);
                let clip_mask = self.clip_mask_for(region_rect);
                self.pixmap.draw_pixmap(
                    x0,
                    y0,
                    region.as_ref(),
                    &tiny_skia::PixmapPaint::default(),
                    tiny_skia::Transform::identity(),
                    clip_mask.as_deref(),
                );
            }
        }
        if self.blur_pool.len() < 2 {
            self.blur_pool.push((layer, Some(d)));
        }
    }

    fn draw_path_box_shadow(
        &mut self,
        transform: Affine,
        path: &kurbo::BezPath,
        color: Color,
        blur_px: f64,
    ) {
        let (r, g, b, a) = color_to_rgba(color);
        if a == 0 {
            return;
        }
        let coeffs = transform.as_coeffs();
        let scale_factor = (coeffs[0].hypot(coeffs[1])).max(1e-3);
        let sigma = if blur_px.is_finite() && blur_px > 0.0 {
            (((blur_px * scale_factor) / 2.0) as f32).min(MAX_BLUR_SIGMA)
        } else {
            0.0
        };
        if sigma < 0.5 {
            self.fill(Fill::NonZero, transform, color, None, path);
            return;
        }
        let pad = (sigma * 3.0).ceil() as i32 + 1;
        let dev = device_bounds(path, transform);
        if !dev.x0.is_finite() || !dev.y0.is_finite() || !dev.x1.is_finite() || !dev.y1.is_finite() {
            return;
        }
        let raw_x0 = (dev.x0.floor() as i32).saturating_sub(pad);
        let raw_y0 = (dev.y0.floor() as i32).saturating_sub(pad);
        let raw_x1 = (dev.x1.ceil() as i32).saturating_add(pad);
        let raw_y1 = (dev.y1.ceil() as i32).saturating_add(pad);
        let raw_bounds = Rect::new(raw_x0 as f64, raw_y0 as f64, raw_x1 as f64, raw_y1 as f64);
        if self.is_culled(raw_bounds) {
            return;
        }

        // Position-independent shadow cache for reasonably sized path shadows
        // (non-uniform border-radius cards/pills/buttons): avoids re-blurring on
        // every frame & scroll step.
        let full_w = raw_x1.saturating_sub(raw_x0);
        let full_h = raw_y1.saturating_sub(raw_y0);
        if full_w > 0 && full_h > 0 && full_w <= 2048 && full_h <= 2048 {
            use std::hash::Hasher;
            let origin_x = dev.x0.floor();
            let origin_y = dev.y0.floor();
            let mut hasher = rustc_hash::FxHasher::default();
            hash_bezpath_relative(path, transform, origin_x, origin_y, &mut hasher);
            let key = PathShadowKey {
                geom_hash: hasher.finish(),
                w: full_w as u32,
                h: full_h as u32,
                sigma_q: (sigma * 4.0).round() as u32,
                r,
                g,
                b,
                is_inset: false,
            };
            let entry = if let Some(cached) = self.path_shadow_cache.get(&key) {
                cached.clone()
            } else {
                let dw = dev.width().round().max(1.0) as u32;
                let dh = dev.height().round().max(1.0) as u32;
                let ds: u32 = if sigma >= 10.0 && dw >= 32 && dh >= 32 {
                    4
                } else if sigma >= 3.0 && dw >= 16 && dh >= 16 {
                    2
                } else {
                    1
                };
                let pad_ds = (pad as u32).div_ceil(ds);
                let pad_px = (pad_ds * ds) as i32;
                let cw = (full_w as u32).div_ceil(ds).max(1);
                let ch = (full_h as u32).div_ceil(ds).max(1);
                let cached = if let (Some(mut layer), Some(ts_path)) = (Pixmap::new(cw, ch), shape_to_path(path)) {
                    let inv_ds = 1.0 / ds as f64;
                    let local_ts = affine_to_transform(
                        Affine::scale(inv_ds)
                            * Affine::translate((pad_px as f64 - origin_x, pad_px as f64 - origin_y))
                            * transform,
                    );
                    layer.fill_path(
                        &ts_path,
                        &make_paint(r, g, b, 255),
                        FillRule::Winding,
                        local_ts,
                        None,
                    );
                    box_blur(&mut layer, sigma / ds as f32);
                    let bytes = (cw as usize) * (ch as usize) * 4;
                    if self.path_shadow_cache.len() >= 96
                        || self.path_shadow_cache_bytes.saturating_add(bytes) > 24 * 1024 * 1024
                    {
                        self.path_shadow_cache.clear();
                        self.path_shadow_cache_bytes = 0;
                    }
                    self.path_shadow_cache_bytes += bytes;
                    CachedPathShadow {
                        pixmap: Some(Arc::new(layer)),
                        ds,
                        off_x: -pad_px,
                        off_y: -pad_px,
                    }
                } else {
                    CachedPathShadow { pixmap: None, ds: 1, off_x: 0, off_y: 0 }
                };
                self.path_shadow_cache.insert(key, cached.clone());
                cached
            };
            if let Some(ref pm) = entry.pixmap {
                let draw_x0 = origin_x as i32 + entry.off_x;
                let draw_y0 = origin_y as i32 + entry.off_y;
                let draw_bounds = Rect::new(
                    draw_x0 as f64,
                    draw_y0 as f64,
                    (draw_x0 + (pm.width() * entry.ds) as i32) as f64,
                    (draw_y0 + (pm.height() * entry.ds) as i32) as f64,
                );
                self.mark_dirty(draw_bounds);
                let mask = self.clip_mask_for(draw_bounds);
                let paint = tiny_skia::PixmapPaint {
                    opacity: a as f32 / 255.0,
                    quality: if entry.ds > 1 {
                        tiny_skia::FilterQuality::Bilinear
                    } else {
                        tiny_skia::FilterQuality::Nearest
                    },
                    ..Default::default()
                };
                if entry.ds > 1 {
                    let ts = Transform::from_scale(entry.ds as f32, entry.ds as f32)
                        .post_translate(draw_x0 as f32, draw_y0 as f32);
                    self.pixmap.draw_pixmap(0, 0, pm.as_ref().as_ref(), &paint, ts, mask.as_deref());
                } else {
                    self.pixmap.draw_pixmap(
                        draw_x0,
                        draw_y0,
                        pm.as_ref().as_ref(),
                        &paint,
                        Transform::identity(),
                        mask.as_deref(),
                    );
                }
            }
            return;
        }
        // Clamp blur surface to visible clip + `pad` so tall/wide shadows never
        // allocate and blur off-screen pixels while keeping edge pixels exact.
        let (fb_w, fb_h) = (self.pixmap.width() as i32, self.pixmap.height() as i32);
        let (mut vis_x0, mut vis_y0, mut vis_x1, mut vis_y1) = (0, 0, fb_w, fb_h);
        if let Some(ref clip) = self.active_clip {
            let cb = clip.bounding_box();
            vis_x0 = vis_x0.max(cb.x0.floor() as i32);
            vis_y0 = vis_y0.max(cb.y0.floor() as i32);
            vis_x1 = vis_x1.min(cb.x1.ceil() as i32);
            vis_y1 = vis_y1.min(cb.y1.ceil() as i32);
        }
        let x0 = raw_x0.max(vis_x0 - pad);
        let y0 = raw_y0.max(vis_y0 - pad);
        let x1 = raw_x1.min(vis_x1 + pad);
        let y1 = raw_y1.min(vis_y1 + pad);
        let w = x1.saturating_sub(x0);
        let h = y1.saturating_sub(y0);
        if w <= 0 || h <= 0 || w > 8192 || h > 8192 {
            return;
        }
        let bounds = Rect::new(x0 as f64, y0 as f64, x1 as f64, y1 as f64);
        let (Some(mut layer), Some(ts_path)) = (Pixmap::new(w as u32, h as u32), shape_to_path(path))
        else {
            return;
        };
        let local_ts = affine_to_transform(Affine::translate((-x0 as f64, -y0 as f64)) * transform);
        layer.fill_path(
            &ts_path,
            &make_paint(r, g, b, 255),
            FillRule::Winding,
            local_ts,
            None,
        );
        blur_pixmap_adaptive(&mut layer, sigma);
        self.mark_dirty(bounds);
        let mask = self.clip_mask_for(bounds);
        let paint = tiny_skia::PixmapPaint {
            opacity: a as f32 / 255.0,
            ..Default::default()
        };
        self.pixmap.draw_pixmap(
            x0,
            y0,
            layer.as_ref(),
            &paint,
            Transform::identity(),
            mask.as_deref(),
        );
    }

    fn draw_inset_box_shadow(
        &mut self,
        transform: Affine,
        padding_clip: &kurbo::BezPath,
        hole_path: Option<&kurbo::BezPath>,
        color: Color,
        blur_px: f64,
    ) {
        let (r, g, b, a) = color_to_rgba(color);
        if a == 0 {
            return;
        }
        let dev = device_bounds(padding_clip, transform);
        if !dev.x0.is_finite() || !dev.y0.is_finite() || !dev.x1.is_finite() || !dev.y1.is_finite() {
            return;
        }
        let (fb_w, fb_h) = (self.pixmap.width() as i32, self.pixmap.height() as i32);
        let mut cx0 = (dev.x0.floor() as i32).clamp(0, fb_w);
        let mut cy0 = (dev.y0.floor() as i32).clamp(0, fb_h);
        let mut cx1 = (dev.x1.ceil() as i32).clamp(0, fb_w);
        let mut cy1 = (dev.y1.ceil() as i32).clamp(0, fb_h);
        if let Some(ref clip) = self.active_clip {
            let cb = clip.bounding_box();
            cx0 = cx0.max(cb.x0.floor() as i32);
            cy0 = cy0.max(cb.y0.floor() as i32);
            cx1 = cx1.min(cb.x1.ceil() as i32);
            cy1 = cy1.min(cb.y1.ceil() as i32);
        }
        if cx1 <= cx0 || cy1 <= cy0 {
            return;
        }
        let bounds = Rect::new(cx0 as f64, cy0 as f64, cx1 as f64, cy1 as f64);
        if self.is_culled(bounds) {
            return;
        }
        let coeffs = transform.as_coeffs();
        let scale_factor = (coeffs[0].hypot(coeffs[1])).max(1e-3);
        let sigma = if blur_px.is_finite() && blur_px > 0.0 {
            (((blur_px * scale_factor) / 2.0) as f32).min(MAX_BLUR_SIGMA)
        } else {
            0.0
        };
        let pad = (sigma * 3.0).ceil() as i32 + 2;

        // Position-independent cache for inset box shadows (including crisp 1px
        // glass highlights like `inset 0 1px 0 rgba(...)`): renders once with
        // `padding_clip` baked into alpha and tightly crops to non-zero pixels so
        // 1px highlights cache as ~2px-tall strips and blit in microseconds.
        let full_x0 = dev.x0.floor() as i32;
        let full_y0 = dev.y0.floor() as i32;
        let full_x1 = dev.x1.ceil() as i32;
        let full_y1 = dev.y1.ceil() as i32;
        let full_w = full_x1.saturating_sub(full_x0);
        let full_h = full_y1.saturating_sub(full_y0);
        if full_w > 0 && full_h > 0 && full_w <= 2048 && full_h <= 2048 {
            use std::hash::{Hash, Hasher};
            let ox = full_x0 as f64;
            let oy = full_y0 as f64;
            let mut hasher = rustc_hash::FxHasher::default();
            hash_bezpath_relative(padding_clip, transform, ox, oy, &mut hasher);
            if let Some(hp) = hole_path {
                1u8.hash(&mut hasher);
                hash_bezpath_relative(hp, transform, ox, oy, &mut hasher);
            } else {
                0u8.hash(&mut hasher);
            }
            let key = PathShadowKey {
                geom_hash: hasher.finish(),
                w: full_w as u32,
                h: full_h as u32,
                sigma_q: (sigma * 4.0).round() as u32,
                r,
                g,
                b,
                is_inset: true,
            };
            let entry = if let Some(cached) = self.path_shadow_cache.get(&key) {
                cached.clone()
            } else {
                let lw = (full_w.saturating_add(pad.saturating_mul(2))) as u32;
                let lh = (full_h.saturating_add(pad.saturating_mul(2))) as u32;
                let cached = if let Some(mut layer) = Pixmap::new(lw, lh) {
                    let mut combined = Rect::new(0.0, 0.0, lw as f64, lh as f64).to_path(0.1);
                    let local_aff = Affine::translate((pad as f64 - ox, pad as f64 - oy)) * transform;
                    if let Some(hp) = hole_path {
                        let mut transformed_hole = hp.clone();
                        transformed_hole.apply_affine(local_aff);
                        combined.extend(transformed_hole.elements().iter().copied());
                    }
                    if let Some(ts_path) = shape_to_path(&combined) {
                        layer.fill_path(
                            &ts_path,
                            &make_paint(r, g, b, 255),
                            FillRule::EvenOdd,
                            Transform::identity(),
                            None,
                        );
                    }
                    if sigma >= 0.5 {
                        blur_pixmap_adaptive(&mut layer, sigma);
                    }
                    let fw_u = full_w as u32;
                    let fh_u = full_h as u32;
                    let pmask = if bezpath_is_axis_aligned_rect(padding_clip, transform, full_x0, full_y0, full_x1, full_y1) {
                        None
                    } else if let Some(clip_ts_path) = shape_to_path(padding_clip) {
                        let clip_ts = affine_to_transform(Affine::translate((-ox, -oy)) * transform);
                        tiny_skia::Mask::new(fw_u, fh_u).map(|mut m| {
                            m.fill_path(&clip_ts_path, FillRule::Winding, true, clip_ts);
                            m
                        })
                    } else {
                        None
                    };
                    // Find tight non-zero alpha bounding box inside `0..full_w, 0..full_h`.
                    let src = layer.data();
                    let layer_w = lw as usize;
                    let pad_u = pad as usize;
                    let pm_data = pmask.as_ref().map(|m| m.data());
                    let (mut nz_x0, mut nz_y0, mut nz_x1, mut nz_y1) = (full_w as usize, full_h as usize, 0usize, 0usize);
                    for row in 0..full_h as usize {
                        let src_row = (pad_u + row) * layer_w * 4 + pad_u * 4;
                        let pm_row = row * (full_w as usize);
                        for col in 0..full_w as usize {
                            let la = src[src_row + col * 4 + 3];
                            if la == 0 {
                                continue;
                            }
                            if let Some(pm) = pm_data
                                && pm[pm_row + col] == 0
                            {
                                continue;
                            }
                            nz_x0 = nz_x0.min(col);
                            nz_y0 = nz_y0.min(row);
                            nz_x1 = nz_x1.max(col + 1);
                            nz_y1 = nz_y1.max(row + 1);
                        }
                    }
                    if nz_x1 > nz_x0 && nz_y1 > nz_y0 {
                        let tw = (nz_x1 - nz_x0) as u32;
                        let th = (nz_y1 - nz_y0) as u32;
                        if let Some(mut tight) = Pixmap::new(tw, th) {
                            let dst = tight.data_mut();
                            let tw_u = tw as usize;
                            for row in 0..th as usize {
                                let sr = (pad_u + nz_y0 + row) * layer_w * 4 + (pad_u + nz_x0) * 4;
                                let pr = (nz_y0 + row) * (full_w as usize) + nz_x0;
                                let dr = row * tw_u * 4;
                                for col in 0..tw_u {
                                    let la = src[sr + col * 4 + 3] as u32;
                                    if la == 0 {
                                        continue;
                                    }
                                    let pm_a = pm_data.map_or(255u32, |m| m[pr + col] as u32);
                                    let cov = if pm_a == 255 { la } else { div255(la * pm_a) };
                                    if cov == 0 {
                                        continue;
                                    }
                                    let di = dr + col * 4;
                                    dst[di] = div255(r as u32 * cov) as u8;
                                    dst[di + 1] = div255(g as u32 * cov) as u8;
                                    dst[di + 2] = div255(b as u32 * cov) as u8;
                                    dst[di + 3] = cov as u8;
                                }
                            }
                            let bytes = (tw as usize) * (th as usize) * 4;
                            if self.path_shadow_cache.len() >= 96
                                || self.path_shadow_cache_bytes.saturating_add(bytes) > 24 * 1024 * 1024
                            {
                                self.path_shadow_cache.clear();
                                self.path_shadow_cache_bytes = 0;
                            }
                            self.path_shadow_cache_bytes += bytes;
                            CachedPathShadow {
                                pixmap: Some(Arc::new(tight)),
                                ds: 1,
                                off_x: nz_x0 as i32,
                                off_y: nz_y0 as i32,
                            }
                        } else {
                            CachedPathShadow { pixmap: None, ds: 1, off_x: 0, off_y: 0 }
                        }
                    } else {
                        CachedPathShadow { pixmap: None, ds: 1, off_x: 0, off_y: 0 }
                    }
                } else {
                    CachedPathShadow { pixmap: None, ds: 1, off_x: 0, off_y: 0 }
                };
                self.path_shadow_cache.insert(key, cached.clone());
                cached
            };
            if let Some(ref pm) = entry.pixmap {
                let draw_x0 = full_x0 + entry.off_x;
                let draw_y0 = full_y0 + entry.off_y;
                let draw_bounds = Rect::new(
                    draw_x0 as f64,
                    draw_y0 as f64,
                    (draw_x0 + pm.width() as i32) as f64,
                    (draw_y0 + pm.height() as i32) as f64,
                );
                if !self.is_culled(draw_bounds) {
                    self.mark_dirty(draw_bounds);
                    let mask = self.clip_mask_for(draw_bounds);
                    let paint = tiny_skia::PixmapPaint {
                        opacity: a as f32 / 255.0,
                        ..Default::default()
                    };
                    self.pixmap.draw_pixmap(
                        draw_x0,
                        draw_y0,
                        pm.as_ref().as_ref(),
                        &paint,
                        Transform::identity(),
                        mask.as_deref(),
                    );
                }
            }
            return;
        }

        let lx0 = cx0 - pad;
        let ly0 = cy0 - pad;
        let raw_lw = (cx1 - cx0).saturating_add(pad.saturating_mul(2));
        let raw_lh = (cy1 - cy0).saturating_add(pad.saturating_mul(2));
        if raw_lw <= 0 || raw_lh <= 0 || raw_lw > 8192 || raw_lh > 8192 {
            return;
        }
        let lw = raw_lw as u32;
        let lh = raw_lh as u32;
        let Some(mut layer) = Pixmap::new(lw, lh) else {
            return;
        };
        // Fill entire padded surface with opaque shadow color, then punch out the
        // inner hole (leaving a clean solid shadow everywhere outside the hole),
        // blur smoothly, and clip to `padding_clip` when compositing!
        let mut combined = Rect::new(0.0, 0.0, lw as f64, lh as f64).to_path(0.1);
        let local_aff = Affine::translate((-lx0 as f64, -ly0 as f64)) * transform;
        if let Some(hp) = hole_path {
            let mut transformed_hole = hp.clone();
            transformed_hole.apply_affine(local_aff);
            combined.extend(transformed_hole.elements().iter().copied());
        }
        if let Some(ts_path) = shape_to_path(&combined) {
            layer.fill_path(
                &ts_path,
                &make_paint(r, g, b, 255),
                FillRule::EvenOdd,
                Transform::identity(),
                None,
            );
        }
        if sigma >= 0.5 {
            blur_pixmap_adaptive(&mut layer, sigma);
        }
        let cw = (cx1 - cx0) as u32;
        let ch = (cy1 - cy0) as u32;
        let pmask = if bezpath_is_axis_aligned_rect(padding_clip, transform, cx0, cy0, cx1, cy1) {
            None
        } else if let Some(clip_ts_path) = shape_to_path(padding_clip) {
            let clip_ts =
                affine_to_transform(Affine::translate((-cx0 as f64, -cy0 as f64)) * transform);
            tiny_skia::Mask::new(cw, ch).map(|mut m| {
                m.fill_path(&clip_ts_path, FillRule::Winding, true, clip_ts);
                m
            })
        } else {
            None
        };
        self.mark_dirty(bounds);
        let clip_mask = self.clip_mask_for(bounds);
        // Composite directly from `(cx0 - lx0, cy0 - ly0)` in `layer` onto `self.pixmap`
        // without allocating an intermediate `layer.clone_rect(keep)` buffer.
        let off_x = (cx0 - lx0) as usize;
        let off_y = (cy0 - ly0) as usize;
        let layer_w = layer.width() as usize;
        let fb_w = self.pixmap.width() as usize;
        let rw = cw as usize;
        let rh = ch as usize;
        let src = layer.data();
        let dst = self.pixmap.data_mut();
        let pm_data = pmask.as_ref().map(|m| m.data());
        let cm_data = clip_mask.as_deref().map(|m| m.data());
        let alpha_u32 = a as u32;
        for row in 0..rh {
            let py = (cy0 as usize) + row;
            let dst_row = py * fb_w * 4;
            let src_row = (off_y + row) * layer_w * 4 + off_x * 4;
            let pm_row = row * rw;
            let cm_row = py * fb_w;
            for col in 0..rw {
                let si = src_row + col * 4;
                let la = src[si + 3] as u32;
                if la == 0 {
                    continue;
                }
                let px_x = (cx0 as usize) + col;
                let pm_a = pm_data.map_or(255u32, |m| m[pm_row + col] as u32);
                if pm_a == 0 {
                    continue;
                }
                let cm_a = cm_data.map_or(255u32, |m| m[cm_row + px_x] as u32);
                if cm_a == 0 {
                    continue;
                }
                let mut cov = if alpha_u32 == 255 {
                    la
                } else {
                    div255(la * alpha_u32)
                };
                if pm_a < 255 {
                    cov = div255(cov * pm_a);
                }
                if cm_a < 255 {
                    cov = div255(cov * cm_a);
                }
                if cov == 0 {
                    continue;
                }
                let di = dst_row + px_x * 4;
                // `layer` contains uniform RGB `(r, g, b)` premultiplied by `la`, so
                // `blend_pixel` with straight `(r, g, b)` and effective alpha `cov` is exact.
                blend_pixel(&mut dst[di..di + 4], r, g, b, cov as u8);
            }
        }
    }
}

fn mix_to_tiny_skia_blend(mix: peniko::Mix) -> Option<tiny_skia::BlendMode> {
    use peniko::Mix;
    use tiny_skia::BlendMode as B;
    match mix {
        Mix::Normal => None,
        Mix::Multiply => Some(B::Multiply),
        Mix::Screen => Some(B::Screen),
        Mix::Overlay => Some(B::Overlay),
        Mix::Darken => Some(B::Darken),
        Mix::Lighten => Some(B::Lighten),
        Mix::ColorDodge => Some(B::ColorDodge),
        Mix::ColorBurn => Some(B::ColorBurn),
        Mix::HardLight => Some(B::HardLight),
        Mix::SoftLight => Some(B::SoftLight),
        Mix::Difference => Some(B::Difference),
        Mix::Exclusion => Some(B::Exclusion),
        Mix::Hue => Some(B::Hue),
        Mix::Saturation => Some(B::Saturation),
        Mix::Color => Some(B::Color),
        Mix::Luminosity => Some(B::Luminosity),
    }
}

impl PaintScene for TinySkiaPainter {
    /// Clear the framebuffer to white and reset the clip stack.
    fn reset(&mut self) {
        self.pixmap.fill(tiny_skia::Color::WHITE);
        let prev_mask = self.clip_mask.take();
        let prev_rows = self.clip_mask_rows;
        self.recycle_mask(prev_mask, prev_rows);
        self.clip_mask_rows = (0, 0);
        self.layer_stack.clear();
        self.blur_stack.clear();
        self.surface_depth = 0;
        self.surface_seq = 0;
        self.active_clip = None;
        self.dirty = None;
    }

    /// Push a compositing layer with a clip shape, optional opacity, and optional
    /// CSS `mix-blend-mode`.
    fn push_layer(
        &mut self,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
    ) {
        let shape = transform_clip_shape(transform, clip);
        let (old_clip, old_mask, old_rows) = self.push_clip(shape);
        let ts_blend = mix_to_tiny_skia_blend(blend.into().mix);
        let outer_depth = self.surface_depth;

        let (opacity, blend_offscreen) = if let Some(bm) = ts_blend {
            let (w, h) = (self.pixmap.width().max(1), self.pixmap.height().max(1));
            let offscreen = self.take_offscreen_pixmap(w, h);
            let saved = std::mem::replace(&mut self.pixmap, offscreen);
            self.surface_depth += 1;
            self.surface_seq += 1;
            (None, Some((saved, bm, alpha, self.surface_seq)))
        } else {
            (
                (alpha < 1.0).then(|| OpacityGroup::new(alpha, self.pixmap.height() as usize)),
                None,
            )
        };

        self.layer_stack.push(LayerEntry {
            saved_clip: old_clip,
            saved_mask: old_mask,
            saved_mask_rows: old_rows,
            opacity,
            blend_offscreen,
            saved_dirty: self.dirty.take(),
            surface_depth: outer_depth,
        });
    }

    /// Push a clip-only layer (no blend mode, full opacity).
    fn push_clip_layer(&mut self, transform: Affine, clip: &impl Shape) {
        let shape = transform_clip_shape(transform, clip);
        let (old_clip, old_mask, old_rows) = self.push_clip(shape);
        self.layer_stack.push(LayerEntry {
            saved_clip: old_clip,
            saved_mask: old_mask,
            saved_mask_rows: old_rows,
            opacity: None,
            blend_offscreen: None,
            saved_dirty: self.dirty.take(),
            surface_depth: self.surface_depth,
        });
    }

    /// Pop the most recent layer, restoring the previous clip region and
    /// compositing any opacity or `mix-blend-mode` group.
    fn pop_layer(&mut self) {
        if let Some(entry) = self.layer_stack.pop() {
            let cur_mask = self.clip_mask.take();
            let cur_rows = self.clip_mask_rows;
            self.recycle_mask(cur_mask, cur_rows);
            self.active_clip = entry.saved_clip;
            self.clip_mask = entry.saved_mask;
            self.clip_mask_rows = entry.saved_mask_rows;

            let content = self.dirty;
            self.dirty = entry.saved_dirty;

            if let Some((saved, bm, alpha, _)) = entry.blend_offscreen {
                self.surface_depth = self.surface_depth.saturating_sub(1);
                let layer = std::mem::replace(&mut self.pixmap, saved);
                if let Some(d) = content {
                    let (w, h) = (self.pixmap.width() as i32, self.pixmap.height() as i32);
                    let x0 = d[0].clamp(0, w);
                    let y0 = d[1].clamp(0, h);
                    let x1 = d[2].clamp(0, w);
                    let y1 = d[3].clamp(0, h);
                    if let (Some(rect), true) =
                        (tiny_skia::IntRect::from_ltrb(x0, y0, x1, y1), x1 > x0 && y1 > y0)
                    {
                        if let Some(region) = layer.clone_rect(rect) {
                            let region_rect =
                                Rect::new(x0 as f64, y0 as f64, x1 as f64, y1 as f64);
                            self.mark_dirty_device(region_rect);
                            let clip_mask = self.clip_mask_for(region_rect);
                            let paint = tiny_skia::PixmapPaint {
                                opacity: alpha,
                                blend_mode: bm,
                                quality: tiny_skia::FilterQuality::Nearest,
                            };
                            self.pixmap.draw_pixmap(
                                x0,
                                y0,
                                region.as_ref(),
                                &paint,
                                tiny_skia::Transform::identity(),
                                clip_mask.as_deref(),
                            );
                        }
                    }
                }
                if self.blur_pool.len() < 2 {
                    self.blur_pool.push((layer, content));
                }
                return;
            }

            if let Some(c) = content {
                self.union_dirty(c);
            }

            if let Some(group) = entry.opacity {
                // Only the region the layer actually painted can differ from
                // what was underneath, so it is the only region worth blending
                // — walking the whole framebuffer per opacity group is what
                // made a page with a dozen of them spend more time compositing
                // than drawing.
                let Some([x0, y0, x1, y1]) = content else {
                    return;
                };
                // Blend: for each pixel, result = under + (current - under) * alpha
                //
                // `current - under` is SIGNED — the layer darkens a pixel as
                // often as it lightens one. Computed in u16 the negative case
                // wraps to ~65535 and the following multiply overflows, which
                // panicked on the first frame of any page using opacity. i32 is
                // wide enough that no intermediate can overflow: the difference
                // is within ±255 and the product within ±65025.
                let alpha = (group.alpha * 255.0).round().clamp(0.0, 255.0) as u32;
                let inv_alpha = 255 - alpha;
                let stride = self.pixmap.width() as usize * 4;
                let (lo, hi) = (x0 as usize * 4, x1 as usize * 4);
                // Disjoint fields: the saved rows are read while the surface is
                // written.
                let dst = self.pixmap.data_mut();
                for y in y0 as usize..y1 as usize {
                    // A row inside the group's bounding box that it never
                    // actually wrote is unchanged, and blending it would be a
                    // no-op.
                    let Some(under) = group.row(y, stride) else {
                        continue;
                    };
                    let base = y * stride;
                    for (d, s) in dst[base + lo..base + hi]
                        .iter_mut()
                        .zip(under[lo..hi].iter())
                    {
                        *d = div255(u32::from(*s) * inv_alpha + u32::from(*d) * alpha) as u8;
                    }
                }
            }
        }
    }

    /// Fill a shape with a brush (solid color or image).
    ///
    /// For image brushes, pixels are sampled from the source image and
    /// alpha-composited directly into the framebuffer. For solid colors, the
    /// shape is rasterized through tiny-skia with the active clip mask applied.
    fn fill<'a>(
        &mut self,
        style: Fill,
        transform: Affine,
        brush: impl Into<anyrender::PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
    ) {
        let paint_ref = brush.into();

        match &paint_ref {
            anyrender::PaintRef::Image(img) => {
                self.fill_with_image(img, transform, shape);
            }
            _ => {
                let bounds = device_bounds(shape, transform);
                if self.is_culled(bounds) {
                    return;
                }

                // Fast path for solid axis-aligned rectangles when there is no curved clip:
                // skips path tessellation, tiny-skia scanline setup, and clip-mask allocation.
                if let anyrender::PaintRef::Solid(color) = paint_ref {
                    let (r, g, b, a) = color_to_rgba(color);
                    if a == 0 {
                        return;
                    }
                    let coeffs = transform.as_coeffs();
                    let axis_aligned = coeffs[1].abs() < 1e-5 && coeffs[2].abs() < 1e-5;
                    let rect_clip_ok = match &self.active_clip {
                        None | Some(ClipRegion::Rect(_)) => true,
                        Some(_) => false,
                    };
                    if axis_aligned
                        && rect_clip_ok
                        && shape.as_rect().is_some()
                        && bounds.width() >= 2.0
                        && bounds.height() >= 2.0
                    {
                        self.mark_dirty(bounds);
                        let (fw, fh) = (self.pixmap.width() as i32, self.pixmap.height() as i32);
                        let mut x0 = (bounds.x0.round() as i32).clamp(0, fw);
                        let mut y0 = (bounds.y0.round() as i32).clamp(0, fh);
                        let mut x1 = (bounds.x1.round() as i32).clamp(0, fw);
                        let mut y1 = (bounds.y1.round() as i32).clamp(0, fh);
                        if let Some(ClipRegion::Rect(cb)) = &self.active_clip {
                            x0 = x0.max(cb.x0.ceil() as i32);
                            y0 = y0.max(cb.y0.ceil() as i32);
                            x1 = x1.min(cb.x1.floor() as i32);
                            y1 = y1.min(cb.y1.floor() as i32);
                        }
                        if x1 > x0 && y1 > y0 {
                            let stride = (fw as usize) * 4;
                            let data = self.pixmap.data_mut();
                            if a == 255 {
                                let px = [r, g, b, 255u8];
                                for y in y0 as usize..y1 as usize {
                                    let row = &mut data[y * stride + (x0 as usize) * 4
                                        ..y * stride + (x1 as usize) * 4];
                                    let (pixels, _) = row.as_chunks_mut::<4>();
                                    pixels.fill(px);
                                }
                            } else {
                                let sa = a as u32;
                                let sr = div255(r as u32 * sa);
                                let sg = div255(g as u32 * sa);
                                let sb = div255(b as u32 * sa);
                                let inv = 255 - sa;
                                for y in y0 as usize..y1 as usize {
                                    let row = &mut data[y * stride + (x0 as usize) * 4
                                        ..y * stride + (x1 as usize) * 4];
                                    for dst in row.chunks_exact_mut(4) {
                                        dst[0] = (sr + div255(dst[0] as u32 * inv)).min(255) as u8;
                                        dst[1] = (sg + div255(dst[1] as u32 * inv)).min(255) as u8;
                                        dst[2] = (sb + div255(dst[2] as u32 * inv)).min(255) as u8;
                                        dst[3] = (sa + div255(dst[3] as u32 * inv)).min(255) as u8;
                                    }
                                }
                            }
                        }
                        return;
                    }
                }

                // Conic (`GradientKind::Sweep`) rasterization: tiny-skia has no
                // native sweep shader, so rasterize directly with a 256-entry LUT.
                if let anyrender::PaintRef::Gradient(grad) = paint_ref
                    && let peniko::GradientKind::Sweep(sweep) = grad.kind
                {
                    self.fill_conic_gradient(grad, sweep, transform, brush_transform, style, shape);
                    return;
                }

                // Clamp axis-aligned gradient rectangle fills to the visible framebuffer &
                // active clip so full-screen/tall-page radial gradients never evaluate their
                // shader on off-screen or off-damage pixels.
                if matches!(paint_ref, anyrender::PaintRef::Gradient(_)) && shape.as_rect().is_some() {
                    let coeffs = transform.as_coeffs();
                    if coeffs[1].abs() < 1e-5 && coeffs[2].abs() < 1e-5 {
                        let mut vis = bounds.intersect(Rect::new(
                            0.0,
                            0.0,
                            self.pixmap.width() as f64,
                            self.pixmap.height() as f64,
                        ));
                        if let Some(ref clip) = self.active_clip {
                            vis = vis.intersect(clip.bounding_box());
                        }
                        if vis.width() <= 0.0 || vis.height() <= 0.0 {
                            return;
                        }
                        if let Some(path) = shape_to_path(&vis) {
                            let ts = affine_to_transform(transform);
                            let shader_ts = brush_space(brush_transform).post_concat(ts);
                            let paint = make_brush_paint(&paint_ref, shader_ts);
                            self.mark_dirty(vis);
                            let mask = self.clip_mask_for(vis);
                            let rule = match style {
                                Fill::NonZero => FillRule::Winding,
                                Fill::EvenOdd => FillRule::EvenOdd,
                            };
                            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                self.pixmap.fill_path(
                                    &path,
                                    &paint,
                                    rule,
                                    Transform::identity(),
                                    mask.as_deref(),
                                );
                            }));
                            return;
                        }
                    }
                }

                if let Some(path) = shape_to_path(shape) {
                    let ts = affine_to_transform(transform);
                    // A gradient's geometry is expressed in BRUSH space, which
                    // `brush_transform` maps into user space; the shape transform
                    // then maps user space to the device. The shader therefore
                    // needs both composed. Dropping the brush transform left
                    // radial gradients with a ~1px radius at the origin — they
                    // rendered as nothing at all.
                    let paint = make_brush_paint(&paint_ref, brush_space(brush_transform));
                    self.mark_dirty(bounds);
                    let mask = self.clip_mask_for(bounds);
                    // The fill rule was ignored -- everything filled as nonzero --
                    // so an `fill-rule="evenodd"` SVG lost its holes: rust-lang.org's
                    // logo drew as a solid disc, and many icon sets are evenodd.
                    let rule = match style {
                        Fill::NonZero => FillRule::Winding,
                        Fill::EvenOdd => FillRule::EvenOdd,
                    };
                    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        self.pixmap
                            .fill_path(&path, &paint, rule, ts, mask.as_deref());
                    }));
                    if res.is_err() {
                        let mut fallback_paint = paint.clone();
                        fallback_paint.anti_alias = false;
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            self.pixmap.fill_path(
                                &path,
                                &fallback_paint,
                                rule,
                                ts,
                                mask.as_deref(),
                            );
                        }));
                    }
                }
            }
        }
    }

    /// Stroke a shape outline.
    fn stroke<'a>(
        &mut self,
        style: &Stroke,
        transform: Affine,
        brush: impl Into<anyrender::PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
    ) {
        let bounds = device_bounds(shape, transform).inflate(style.width, style.width);
        if self.is_culled(bounds) {
            return;
        }
        let paint_ref = brush.into();
        if let Some(path) = shape_to_path(shape) {
            // The stroke's own caps, join and dashes. These were fixed at round
            // and solid, so an SVG's `stroke-linecap="butt"`, mitred corners and
            // `stroke-dasharray` all drew the same rounded, unbroken line.
            // (kurbo's defaults are round, so a plain `Stroke::new` is unchanged.)
            let cap = |cap: kurbo::Cap| match cap {
                kurbo::Cap::Butt => tiny_skia::LineCap::Butt,
                kurbo::Cap::Square => tiny_skia::LineCap::Square,
                kurbo::Cap::Round => tiny_skia::LineCap::Round,
            };
            let dash = if style.dash_pattern.is_empty() {
                None
            } else {
                tiny_skia::StrokeDash::new(
                    style.dash_pattern.iter().map(|d| *d as f32).collect(),
                    style.dash_offset as f32,
                )
            };
            let stroke = tiny_skia::Stroke {
                width: style.width as f32,
                miter_limit: style.miter_limit as f32,
                line_cap: cap(style.start_cap),
                line_join: match style.join {
                    kurbo::Join::Bevel => tiny_skia::LineJoin::Bevel,
                    kurbo::Join::Miter => tiny_skia::LineJoin::Miter,
                    kurbo::Join::Round => tiny_skia::LineJoin::Round,
                },
                dash,
            };
            let ts = affine_to_transform(transform);
            let paint = make_brush_paint(&paint_ref, brush_space(brush_transform));
            self.mark_dirty(bounds);
            let mask = self.clip_mask_for(bounds);
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.pixmap
                    .stroke_path(&path, &paint, &stroke, ts, mask.as_deref());
            }));
            if res.is_err() {
                let mut fallback_paint = paint.clone();
                fallback_paint.anti_alias = false;
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.pixmap.stroke_path(
                        &path,
                        &fallback_paint,
                        &stroke,
                        ts,
                        mask.as_deref(),
                    );
                }));
            }
        }
    }

    /// Draw a sequence of font glyphs using a cached anti-aliased alpha-mask fast path
    /// (falling back to skrifa outline extraction for variable fonts or rotated/skewed text).
    fn draw_glyphs<'a, 's: 'a>(
        &'s mut self,
        font: &'a FontData,
        font_size: f32,
        _hint: bool,
        normalized_coords: &'a [NormalizedCoord],
        style: impl Into<peniko::StyleRef<'a>>,
        brush: impl Into<anyrender::PaintRef<'a>>,
        alpha: f32,
        transform: Affine,
        glyph_transform: Option<Affine>,
        glyphs: impl Iterator<Item = Glyph>,
    ) {
        let (r, g, b, mut a) = extract_rgba(&brush.into());
        if (alpha - 1.0).abs() > 1e-4 {
            a = ((a as f32 * alpha.clamp(0.0, 1.0)).round()) as u8;
        }
        if a == 0 {
            return;
        }

        let mut glyph_buf = std::mem::take(&mut self.glyph_scratch);
        glyph_buf.clear();
        glyph_buf.extend(glyphs);
        if glyph_buf.is_empty() {
            self.glyph_scratch = glyph_buf;
            return;
        }

        let run_bounds = {
            let (mut x0, mut y0, mut x1, mut y1) = (
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            );
            for gl in &glyph_buf {
                x0 = x0.min(gl.x as f64);
                y0 = y0.min(gl.y as f64);
                x1 = x1.max(gl.x as f64);
                y1 = y1.max(gl.y as f64);
            }
            if x0.is_finite() {
                let pad = font_size as f64;
                device_bounds(
                    &Rect::new(x0 - pad, y0 - pad, x1 + pad, y1 + pad),
                    transform,
                )
            } else {
                Rect::new(0.0, 0.0, 0.0, 0.0)
            }
        };

        // Viewport & active-clip culling BEFORE font parsing or glyph rasterization.
        // (`run_bounds` already includes `pad = font_size` on all four sides.)
        if self.is_culled(run_bounds) {
            self.glyph_scratch = glyph_buf;
            return;
        }

        let font_bytes: &[u8] = font.data.as_ref();
        self.mark_dirty(run_bounds);
        let clip_bbox = self.active_clip.as_ref().map(|c| c.bounding_box());
        let is_rect_clip = matches!(self.active_clip, Some(ClipRegion::Rect(_)));

        // Fast cached alpha-coverage path for axis-aligned uniform-scale text,
        // including variable fonts and synthesized-italic glyph skews.
        let coeffs = transform.as_coeffs();
        let (skew_ok, skew_x, skew_q) = match glyph_transform {
            None => (true, 0.0f32, 0i16),
            Some(gt) => {
                let gc = gt.as_coeffs();
                if (gc[0] - 1.0).abs() < 1e-3
                    && (gc[3] - 1.0).abs() < 1e-3
                    && gc[1].abs() < 1e-4
                    && gc[4].abs() < 1e-4
                    && gc[5].abs() < 1e-4
                {
                    let sx = gc[2] as f32;
                    let sq = (sx * 256.0).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
                    (true, sx, sq)
                } else {
                    (false, 0.0, 0)
                }
            }
        };
        let style_ref = style.into();
        let can_cache = !matches!(style_ref, peniko::StyleRef::Stroke(_))
            && skew_ok
            && coeffs[1].abs() < 1e-4
            && coeffs[2].abs() < 1e-4
            && coeffs[0] > 0.0
            && (coeffs[0] - coeffs[3]).abs() < 1e-3
            && (font_size * coeffs[0] as f32) <= 256.0;

        // Cached text clips directly against `(clip_x0, clip_y0, clip_x1, clip_y1)`
        // so rectangular clips never need a 1 MB full-framebuffer `tiny_skia::Mask`.
        let clip_mask = if can_cache && is_rect_clip {
            None
        } else {
            self.clip_mask_for(run_bounds)
        };

        if can_cache {
            let scale = coeffs[0] as f32;
            let tx = coeffs[4] as f32;
            let ty = coeffs[5] as f32;
            let dev_size = (font_size * scale).max(1.0);
            let size_q = (dev_size * 4.0).round().clamp(1.0, u16::MAX as f32) as u16;
            let font_id = font.data.id();
            let coords_hash = hash_coords(normalized_coords);

            // Lazily parse the FontRef & variation coords only if at least one glyph misses.
            let mut parsed_font: Option<skrifa::FontRef<'_>> = None;
            let mut var_coords_buf: Vec<skrifa::instance::NormalizedCoord> = Vec::new();

            let fw = self.pixmap.width() as i32;
            let fh = self.pixmap.height() as i32;
            let (clip_x0, clip_y0, clip_x1, clip_y1) = if let Some(ref cb) = clip_bbox {
                if is_rect_clip {
                    (
                        (cb.x0.round() as i32).clamp(0, fw),
                        (cb.y0.round() as i32).clamp(0, fh),
                        (cb.x1.round() as i32).clamp(0, fw),
                        (cb.y1.round() as i32).clamp(0, fh),
                    )
                } else {
                    (
                        (cb.x0.floor() as i32).clamp(0, fw),
                        (cb.y0.floor() as i32).clamp(0, fh),
                        (cb.x1.ceil() as i32).clamp(0, fw),
                        (cb.y1.ceil() as i32).clamp(0, fh),
                    )
                }
            } else {
                (0, 0, fw, fh)
            };

            let mask_data = clip_mask.as_deref().map(|m| m.data());
            let fb_w = fw as usize;
            let fb_stride = fb_w * 4;

            for glyph in &glyph_buf {
                let key = GlyphCacheKey {
                    font_id,
                    font_index: font.index,
                    glyph_id: glyph.id,
                    size_q,
                    coords_hash,
                    skew_q,
                };
                let cached = if let Some(hit) = self.glyph_cache.get(&key) {
                    hit
                } else {
                    if parsed_font.is_none() {
                        parsed_font = skrifa::FontRef::from_index(font_bytes, font.index).ok();
                        if !normalized_coords.is_empty() {
                            var_coords_buf = normalized_coords
                                .iter()
                                .map(|&c| skrifa::instance::NormalizedCoord::from_bits(c))
                                .collect();
                        }
                    }
                    let Some(ref fref) = parsed_font else {
                        self.glyph_scratch = glyph_buf;
                        return;
                    };
                    let location = if var_coords_buf.is_empty() {
                        skrifa::instance::LocationRef::default()
                    } else {
                        skrifa::instance::LocationRef::new(&var_coords_buf)
                    };
                    let outlines = fref.outline_glyphs();
                    let entry = if let Some(outline) = outlines.get(skrifa::GlyphId::new(glyph.id))
                    {
                        let mut pb = PathBuilder::new();
                        let mut pen = GlyphOutlinePen {
                            builder: &mut pb,
                            scale: 1.0,
                            glyph_x: 0.0,
                            glyph_y: 0.0,
                        };
                        let settings = skrifa::outline::DrawSettings::unhinted(
                            skrifa::instance::Size::new(dev_size),
                            location,
                        );
                        if outline.draw(settings, &mut pen).is_ok() {
                            let path_opt = pb.finish().and_then(|p| {
                                if skew_q != 0 {
                                    // Synthesized italic: skew X by Y in screen space (Y-down).
                                    p.transform(Transform::from_row(1.0, 0.0, -skew_x, 1.0, 0.0, 0.0))
                                } else {
                                    Some(p)
                                }
                            });
                            if let Some(path) = path_opt {
                                let b = path.bounds();
                                let ox = (b.left().floor() as i32).saturating_sub(1);
                                let oy = (b.top().floor() as i32).saturating_sub(1);
                                let gw = (b.right().ceil() as i32).saturating_add(1).saturating_sub(ox).max(1) as u32;
                                let gh = (b.bottom().ceil() as i32).saturating_add(1).saturating_sub(oy).max(1) as u32;
                                if gw <= 512 && gh <= 512 {
                                    if let Some(mut mask) = tiny_skia::Mask::new(gw, gh) {
                                        mask.fill_path(
                                            &path,
                                            FillRule::Winding,
                                            true,
                                            Transform::from_translate(-ox as f32, -oy as f32),
                                        );
                                        CachedGlyph {
                                            ox,
                                            oy,
                                            w: gw,
                                            h: gh,
                                            mask: Some(mask),
                                        }
                                    } else {
                                        CachedGlyph { ox: 0, oy: 0, w: 0, h: 0, mask: None }
                                    }
                                } else {
                                    CachedGlyph { ox: 0, oy: 0, w: 0, h: 0, mask: None }
                                }
                            } else {
                                CachedGlyph { ox: 0, oy: 0, w: 0, h: 0, mask: None }
                            }
                        } else {
                            CachedGlyph { ox: 0, oy: 0, w: 0, h: 0, mask: None }
                        }
                    } else {
                        CachedGlyph { ox: 0, oy: 0, w: 0, h: 0, mask: None }
                    };
                    if self.glyph_cache.len() >= 8192 {
                        self.glyph_cache.clear();
                    }
                    self.glyph_cache.entry(key).or_insert(entry)
                };

                let Some(ref glyph_mask) = cached.mask else {
                    continue;
                };
                if cached.w == 0 || cached.h == 0 {
                    continue;
                }
                let cached_alpha = glyph_mask.data();
                let gx = ((glyph.x * scale + tx).round() as i32).saturating_add(cached.ox);
                let gy = ((glyph.y * scale + ty).round() as i32).saturating_add(cached.oy);
                let gw = cached.w as i32;
                let gh = cached.h as i32;

                let dx0 = gx.max(clip_x0);
                let dy0 = gy.max(clip_y0);
                let dx1 = gx.saturating_add(gw).min(clip_x1);
                let dy1 = gy.saturating_add(gh).min(clip_y1);
                if dx0 >= dx1 || dy0 >= dy1 {
                    continue;
                }

                let dst_buf = self.pixmap.data_mut();
                let r32 = r as u32;
                let g32 = g as u32;
                let b32 = b as u32;
                let a32 = a as u32;
                let src_w = cached.w as usize;

                if mask_data.is_none() && a32 == 255 {
                    // Hot path (95%+ of page text): opaque color, no rounded clip mask.
                    for py in dy0..dy1 {
                        let sy = (py - gy) as usize;
                        let src_row = sy * src_w;
                        let dst_row = (py as usize) * fb_stride;
                        for px in dx0..dx1 {
                            let sx = (px - gx) as usize;
                            // SAFETY: sy < cached.h, sx < cached.w, py < fh, px < fw
                            unsafe {
                                let cov = *cached_alpha.get_unchecked(src_row + sx) as u32;
                                if cov == 0 {
                                    continue;
                                }
                                let di = dst_row + (px as usize) * 4;
                                let d = dst_buf.get_unchecked_mut(di..di + 4);
                                if cov == 255 {
                                    d[0] = r;
                                    d[1] = g;
                                    d[2] = b;
                                    d[3] = 255;
                                } else {
                                    let sr = div255(r32 * cov);
                                    let sg = div255(g32 * cov);
                                    let sb = div255(b32 * cov);
                                    let inv = 255 - cov;
                                    d[0] = (sr + div255(d[0] as u32 * inv)).min(255) as u8;
                                    d[1] = (sg + div255(d[1] as u32 * inv)).min(255) as u8;
                                    d[2] = (sb + div255(d[2] as u32 * inv)).min(255) as u8;
                                    d[3] = (cov + div255(d[3] as u32 * inv)).min(255) as u8;
                                }
                            }
                        }
                    }
                } else {
                    for py in dy0..dy1 {
                        let sy = (py - gy) as usize;
                        let src_row = sy * src_w;
                        let dst_row = (py as usize) * fb_stride;
                        let mask_row = (py as usize) * fb_w;
                        for px in dx0..dx1 {
                            let sx = (px - gx) as usize;
                            // SAFETY: sy < cached.h, sx < cached.w, py < fh, px < fw
                            unsafe {
                                let mut cov = *cached_alpha.get_unchecked(src_row + sx) as u32;
                                if cov == 0 {
                                    continue;
                                }
                                if let Some(mdata) = mask_data {
                                    let mi = mask_row + (px as usize);
                                    let mc = *mdata.get_unchecked(mi) as u32;
                                    if mc == 0 {
                                        continue;
                                    }
                                    if mc < 255 {
                                        cov = div255(cov * mc);
                                        if cov == 0 {
                                            continue;
                                        }
                                    }
                                }
                                let eff_a = if a32 == 255 { cov } else { div255(cov * a32) };
                                if eff_a == 0 {
                                    continue;
                                }
                                let di = dst_row + (px as usize) * 4;
                                let d = dst_buf.get_unchecked_mut(di..di + 4);
                                if eff_a == 255 {
                                    d[0] = r;
                                    d[1] = g;
                                    d[2] = b;
                                    d[3] = 255;
                                } else {
                                    let sr = div255(r32 * eff_a);
                                    let sg = div255(g32 * eff_a);
                                    let sb = div255(b32 * eff_a);
                                    let inv = 255 - eff_a;
                                    d[0] = (sr + div255(d[0] as u32 * inv)).min(255) as u8;
                                    d[1] = (sg + div255(d[1] as u32 * inv)).min(255) as u8;
                                    d[2] = (sb + div255(d[2] as u32 * inv)).min(255) as u8;
                                    d[3] = (eff_a + div255(d[3] as u32 * inv)).min(255) as u8;
                                }
                            }
                        }
                    }
                }
            }
            self.glyph_scratch = glyph_buf;
            return;
        }

        // Fallback path for non-uniform / rotated / skewed transforms.
        let paint = make_paint(r, g, b, a);
        let Ok(font_ref) = skrifa::FontRef::from_index(font_bytes, font.index) else {
            self.glyph_scratch = glyph_buf;
            return;
        };
        let variation_coords: Vec<skrifa::instance::NormalizedCoord> = normalized_coords
            .iter()
            .map(|&c| skrifa::instance::NormalizedCoord::from_bits(c))
            .collect();
        let size = skrifa::instance::Size::new(font_size);
        let location = skrifa::instance::LocationRef::new(&variation_coords);
        let outlines = font_ref.outline_glyphs();
        let skia_transform = affine_to_transform(transform);
        let stroke_opt = match style_ref {
            peniko::StyleRef::Stroke(s) => Some(tiny_skia::Stroke {
                width: s.width as f32,
                miter_limit: s.miter_limit as f32,
                line_cap: match s.start_cap {
                    kurbo::Cap::Butt => tiny_skia::LineCap::Butt,
                    kurbo::Cap::Round => tiny_skia::LineCap::Round,
                    kurbo::Cap::Square => tiny_skia::LineCap::Square,
                },
                line_join: match s.join {
                    kurbo::Join::Bevel => tiny_skia::LineJoin::Bevel,
                    kurbo::Join::Miter => tiny_skia::LineJoin::Miter,
                    kurbo::Join::Round => tiny_skia::LineJoin::Round,
                },
                dash: None,
            }),
            peniko::StyleRef::Fill(_) => None,
        };

        for glyph in &glyph_buf {
            let glyph_id = skrifa::GlyphId::new(glyph.id);
            let Some(outline) = outlines.get(glyph_id) else {
                continue;
            };
            let mut path_builder = PathBuilder::new();
            let mut pen = GlyphOutlinePen {
                builder: &mut path_builder,
                scale: 1.0,
                glyph_x: if glyph_transform.is_some() { 0.0 } else { glyph.x },
                glyph_y: if glyph_transform.is_some() { 0.0 } else { glyph.y },
            };
            let settings = skrifa::outline::DrawSettings::unhinted(size, location);
            if outline.draw(settings, &mut pen).is_ok() {
                if let Some(path) = path_builder.finish() {
                    let final_tf = if let Some(gx) = glyph_transform {
                        // Parley/skrifa synthesized italic passes positive skew in Y-up space;
                        // negate `c[2]` for screen Y-down coordinates so italics slant right.
                        let gc = gx.as_coeffs();
                        let y_down_gx = Affine::new([gc[0], gc[1], -gc[2], gc[3], gc[4], gc[5]]);
                        affine_to_transform(
                            transform * Affine::translate((glyph.x as f64, glyph.y as f64)) * y_down_gx,
                        )
                    } else {
                        skia_transform
                    };
                    if let Some(ref ts_stroke) = stroke_opt {
                        self.pixmap.stroke_path(
                            &path,
                            &paint,
                            ts_stroke,
                            final_tf,
                            clip_mask.as_deref(),
                        );
                    } else {
                        self.pixmap.fill_path(
                            &path,
                            &paint,
                            FillRule::Winding,
                            final_tf,
                            clip_mask.as_deref(),
                        );
                    }
                }
            }
        }
        self.glyph_scratch = glyph_buf;
    }

    /// Draw a standalone image, applying the affine transform for positioning
    /// and scaling, with clip mask support for rounded containers.
    ///
    /// The transform is interpreted as:
    /// - `coeffs[0]` (sx): horizontal scale factor
    /// - `coeffs[3]` (sy): vertical scale factor
    /// - `coeffs[4]` (tx): destination X offset in pixels
    /// - `coeffs[5]` (ty): destination Y offset in pixels
    fn draw_image(&mut self, image: peniko::ImageBrushRef, transform: Affine) {
        let image_width = image.image.width;
        let image_height = image.image.height;
        if image_width == 0 || image_height == 0 {
            return;
        }
        let source_pixels: &[u8] = image.image.data.as_ref();
        if source_pixels.len() < (image_width as usize) * (image_height as usize) * 4 {
            return;
        }

        // Extract scale and translation from the transform matrix
        let coeffs = transform.as_coeffs();
        let scale_x = coeffs[0] as f32;
        let scale_y = coeffs[3] as f32;
        let dest_x = coeffs[4] as f32;
        let dest_y = coeffs[5] as f32;
        let is_premul = matches!(
            image.image.alpha_type,
            peniko::ImageAlphaType::AlphaPremultiplied
        );

        let sampler_alpha = (image.sampler.alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
        if sampler_alpha == 0 {
            return;
        }
        // Rotated, skewed, or horizontally flipped images: delegate to
        // tiny-skia's affine Pixmap blitter. Vertical flips (`scale_y < 0`, e.g.
        // OpenGL WebGL readPixels buffers) stay on the zero-alloc fast path below.
        let flip_y = scale_y < 0.0;
        let abs_scale_y = scale_y.abs();
        let is_non_axis_aligned = coeffs[1].abs() > 1e-4
            || coeffs[2].abs() > 1e-4
            || scale_x <= 0.0
            || abs_scale_y <= 0.0;
        if is_non_axis_aligned {
            let src_rect = Rect::new(0.0, 0.0, image_width as f64, image_height as f64);
            let p0 = transform * kurbo::Point::new(src_rect.x0, src_rect.y0);
            let p1 = transform * kurbo::Point::new(src_rect.x1, src_rect.y0);
            let p2 = transform * kurbo::Point::new(src_rect.x0, src_rect.y1);
            let p3 = transform * kurbo::Point::new(src_rect.x1, src_rect.y1);
            let bounds = Rect::new(
                p0.x.min(p1.x).min(p2.x).min(p3.x),
                p0.y.min(p1.y).min(p2.y).min(p3.y),
                p0.x.max(p1.x).max(p2.x).max(p3.x),
                p0.y.max(p1.y).max(p2.y).max(p3.y),
            );
            if self.is_culled(bounds) {
                return;
            }
            self.mark_dirty(bounds);
            let clip_mask = self.clip_mask_for(bounds);
            let byte_len = (image_width as usize) * (image_height as usize) * 4;
            let premul = if is_premul {
                source_pixels[..byte_len].to_vec()
            } else {
                let mut buf = vec![0u8; byte_len];
                for (dst, src) in buf
                    .chunks_exact_mut(4)
                    .zip(source_pixels[..byte_len].chunks_exact(4))
                {
                    let a = src[3] as u32;
                    if a == 255 {
                        dst.copy_from_slice(src);
                    } else if a > 0 {
                        dst[0] = div255(src[0] as u32 * a) as u8;
                        dst[1] = div255(src[1] as u32 * a) as u8;
                        dst[2] = div255(src[2] as u32 * a) as u8;
                        dst[3] = src[3];
                    }
                }
                buf
            };
            if let Some(size) = tiny_skia::IntSize::from_wh(image_width, image_height)
                && let Some(pm) = Pixmap::from_vec(premul, size)
            {
                let paint = tiny_skia::PixmapPaint {
                    opacity: image.sampler.alpha.clamp(0.0, 1.0),
                    quality: match image.sampler.quality {
                        peniko::ImageQuality::Low => tiny_skia::FilterQuality::Nearest,
                        _ => tiny_skia::FilterQuality::Bilinear,
                    },
                    ..Default::default()
                };
                self.pixmap.draw_pixmap(
                    0,
                    0,
                    pm.as_ref(),
                    &paint,
                    affine_to_transform(transform),
                    clip_mask.as_deref(),
                );
            }
            return;
        }

        // Destination rectangle dimensions (the scaled image size on screen)
        let dest_width = (image_width as f32 * scale_x).max(1.0);
        let dest_height = (image_height as f32 * abs_scale_y).max(1.0);
        let top_y = if flip_y { dest_y - dest_height } else { dest_y };

        let framebuffer_width = self.pixmap.width() as i32;
        let framebuffer_height = self.pixmap.height() as i32;
        let dest_x_i = dest_x.floor() as i32;
        let dest_y_i = top_y.floor() as i32;
        let dest_w_i = dest_width.round() as i32;
        let dest_h_i = dest_height.round() as i32;

        let bounds = Rect::new(
            dest_x as f64,
            top_y as f64,
            (dest_x + dest_width) as f64,
            (top_y + dest_height) as f64,
        );
        if self.is_culled(bounds) {
            return;
        }

        self.mark_dirty(bounds);

        // Rectangular clips are enforced directly by `(min_px_x..max_px_x, min_px_y..max_px_y)`,
        // avoiding a 1 MB full-framebuffer clip mask allocation.
        let is_rect_clip = matches!(self.active_clip, Some(ClipRegion::Rect(_)));
        let clip_mask = if is_rect_clip {
            None
        } else {
            self.clip_mask_for(bounds)
        };
        let clip_bbox = self.active_clip.as_ref().map(|c| c.bounding_box());

        let (mut min_px_x, mut min_px_y, mut max_px_x, mut max_px_y) = (
            dest_x_i.max(0),
            dest_y_i.max(0),
            dest_x_i.saturating_add(dest_w_i).min(framebuffer_width),
            dest_y_i.saturating_add(dest_h_i).min(framebuffer_height),
        );
        if let Some(ref bbox) = clip_bbox {
            if is_rect_clip {
                min_px_x = min_px_x.max(bbox.x0.round() as i32);
                min_px_y = min_px_y.max(bbox.y0.round() as i32);
                max_px_x = max_px_x.min(bbox.x1.round() as i32);
                max_px_y = max_px_y.min(bbox.y1.round() as i32);
            } else {
                min_px_x = min_px_x.max(bbox.x0.floor() as i32);
                min_px_y = min_px_y.max(bbox.y0.floor() as i32);
                max_px_x = max_px_x.min(bbox.x1.ceil() as i32);
                max_px_y = max_px_y.min(bbox.y1.ceil() as i32);
            }
        }
        if min_px_x >= max_px_x || min_px_y >= max_px_y {
            return;
        }

        let src_row_stride = (image_width as usize) * 4;
        let fb_w = framebuffer_width as usize;
        let fb_row_stride = fb_w * 4;
        let span_cols = (max_px_x - min_px_x) as usize;
        let mask_data = clip_mask.as_deref().map(|m| m.data());
        let iw = image_width as usize;
        let ih = image_height as usize;

        // Fast 1:1 unscaled opaque-sampler axis-aligned blit (Wayland windows, WebGL/2D
        // canvases — BOTH unmasked and rounded-clip/clip-path masked!): skips 4-pixel
        // transparent and zero-mask runs in 1 instruction and copies opaque 4-pixel runs
        // at near-memcpy speed, avoiding the 4-tap bilinear fallback on clipped canvases.
        if sampler_alpha == 255
            && (scale_x - 1.0).abs() < 1e-4
            && (abs_scale_y - 1.0).abs() < 1e-4
            && min_px_x >= dest_x_i
            && min_px_y >= dest_y_i
            && (max_px_x - dest_x_i) <= image_width as i32
            && (max_px_y - dest_y_i) <= image_height as i32
        {
            blit_1to1_axis_aligned(
                self.pixmap.data_mut(),
                fb_w,
                fb_row_stride,
                source_pixels,
                src_row_stride,
                ih,
                dest_x_i,
                dest_y_i,
                min_px_x,
                min_px_y,
                max_px_x,
                max_px_y,
                mask_data,
                flip_y,
                is_premul,
            );
            return;
        }

        let sample_ratio_x = image_width as f32 / dest_width;
        let sample_ratio_y = image_height as f32 / dest_height;
        let max_src_col = image_width - 1;
        let max_src_row = image_height - 1;
        let use_nearest = matches!(image.sampler.quality, peniko::ImageQuality::Low);

        // Prescaled raster image LRU cache for smooth axis-aligned scaled images
        // (avoids re-running 16-tap box downscaling or 4-tap bilinear filtering on
        // every scroll / animation frame). Uses 2-hit admission so one-shot static
        // renders and per-frame animated `<canvas>`/`<video>` buffers skip caching.
        if !use_nearest
            && sampler_alpha == 255
            && dest_w_i > 0
            && dest_h_i > 0
            && dest_w_i <= 2048
            && dest_h_i <= 2048
            && min_px_x >= dest_x_i
            && min_px_y >= dest_y_i
            && (max_px_x - dest_x_i) <= dest_w_i
            && (max_px_y - dest_y_i) <= dest_h_i
        {
            let dst_w = dest_w_i as u32;
            let dst_h = dest_h_i as u32;
            let entry_bytes = (dst_w as usize)
                .saturating_mul(dst_h as usize)
                .saturating_mul(4);
            if entry_bytes <= MAX_SCALED_IMAGE_ENTRY_BYTES {
                let key = ScaledImageKey {
                    blob_id: image.image.data.id(),
                    dst_w,
                    dst_h,
                    flip_y,
                    is_premul,
                };
                self.scaled_image_clock = self.scaled_image_clock.wrapping_add(1);
                let clock = self.scaled_image_clock;
                if let Some(entry) = self.scaled_image_cache.get_mut(&key) {
                    entry.last_used = clock;
                    blit_1to1_axis_aligned(
                        self.pixmap.data_mut(),
                        fb_w,
                        fb_row_stride,
                        &entry.pixels,
                        (dst_w as usize) * 4,
                        dst_h as usize,
                        dest_x_i,
                        dest_y_i,
                        min_px_x,
                        min_px_y,
                        max_px_x,
                        max_px_y,
                        mask_data,
                        false,
                        is_premul,
                    );
                    return;
                }
                if self.seen_scaled_images.contains_key(&key) {
                    let pixels = prescale_rgba_image(
                        source_pixels,
                        iw,
                        ih,
                        dst_w as usize,
                        dst_h as usize,
                        flip_y,
                        &mut self.scratch_box_x,
                        &mut self.scratch_x_taps,
                    );
                    while self.scaled_image_cache_bytes.saturating_add(entry_bytes)
                        > MAX_SCALED_IMAGE_CACHE_BYTES
                        || self.scaled_image_cache.len() >= MAX_SCALED_IMAGE_ENTRIES
                    {
                        let Some((&oldest_key, _)) = self
                            .scaled_image_cache
                            .iter()
                            .min_by_key(|(_, v)| v.last_used)
                        else {
                            break;
                        };
                        if let Some(evicted) = self.scaled_image_cache.remove(&oldest_key) {
                            self.scaled_image_cache_bytes =
                                self.scaled_image_cache_bytes.saturating_sub(evicted.pixels.len());
                        }
                    }
                    self.scaled_image_cache_bytes += pixels.len();
                    self.scaled_image_cache.insert(
                        key,
                        CachedScaledImage {
                            pixels,
                            last_used: clock,
                        },
                    );
                    if let Some(entry) = self.scaled_image_cache.get(&key) {
                        blit_1to1_axis_aligned(
                            self.pixmap.data_mut(),
                            fb_w,
                            fb_row_stride,
                            &entry.pixels,
                            (dst_w as usize) * 4,
                            dst_h as usize,
                            dest_x_i,
                            dest_y_i,
                            min_px_x,
                            min_px_y,
                            max_px_x,
                            max_px_y,
                            mask_data,
                            false,
                            is_premul,
                        );
                        return;
                    }
                } else {
                    if self.seen_scaled_images.len() >= MAX_SEEN_SCALED_KEYS {
                        self.seen_scaled_images.clear();
                    }
                    self.seen_scaled_images.insert(key, clock);
                }
            }
        }

        let framebuffer = self.pixmap.data_mut();

        if use_nearest {
            // Crisp nearest-neighbor for `image-rendering: pixelated | crisp-edges`.
            let mut src_x_bytes = std::mem::take(&mut self.scratch_src_x);
            src_x_bytes.clear();
            src_x_bytes.reserve(span_cols);
            for px in min_px_x..max_px_x {
                let col = (px - dest_x_i) as f32;
                let src_col = ((col * sample_ratio_x) as u32).min(max_src_col) as usize;
                src_x_bytes.push(src_col * 4);
            }

            for py in min_px_y..max_px_y {
                let row = (py - dest_y_i) as f32;
                let raw_row = ((row * sample_ratio_y) as u32).min(max_src_row) as usize;
                let src_row = if flip_y { ih - 1 - raw_row } else { raw_row };
                let src_row_base = src_row * src_row_stride;
                let dst_row_base = (py as usize) * fb_row_stride + (min_px_x as usize) * 4;

                if mask_data.is_some() || sampler_alpha < 255 {
                    let mask_row_base = (py as usize) * fb_w + (min_px_x as usize);
                    for (i, &sx) in src_x_bytes.iter().enumerate() {
                        let mc = mask_data.map_or(255u32, |mdata| {
                            unsafe { *mdata.get_unchecked(mask_row_base + i) as u32 }
                        });
                        if mc == 0 {
                            continue;
                        }
                        let si = src_row_base + sx;
                        let di = dst_row_base + i * 4;
                        unsafe {
                            let sr = *source_pixels.get_unchecked(si);
                            let sg = *source_pixels.get_unchecked(si + 1);
                            let sb = *source_pixels.get_unchecked(si + 2);
                            let sa = *source_pixels.get_unchecked(si + 3) as u32;
                            if is_premul {
                                if sa == 0 && (sr | sg | sb) == 0 {
                                    continue;
                                }
                                let cov = if sampler_alpha == 255 { mc } else { div255(mc * sampler_alpha) };
                                if cov == 255 && sa == 255 {
                                    framebuffer
                                        .get_unchecked_mut(di..di + 4)
                                        .copy_from_slice(source_pixels.get_unchecked(si..si + 4));
                                } else {
                                    blend_premul_pixel_cov(framebuffer.get_unchecked_mut(di..di + 4), sr, sg, sb, sa as u8, cov);
                                }
                            } else {
                                if sa == 0 {
                                    continue;
                                }
                                let mut eff_a = if mc == 255 { sa } else { div255(sa * mc) };
                                if sampler_alpha < 255 {
                                    eff_a = div255(eff_a * sampler_alpha);
                                }
                                if eff_a == 0 {
                                    continue;
                                }
                                if eff_a == 255 {
                                    framebuffer
                                        .get_unchecked_mut(di..di + 4)
                                        .copy_from_slice(source_pixels.get_unchecked(si..si + 4));
                                } else {
                                    blend_pixel(framebuffer.get_unchecked_mut(di..di + 4), sr, sg, sb, eff_a as u8);
                                }
                            }
                        }
                    }
                } else {
                    for (i, &sx) in src_x_bytes.iter().enumerate() {
                        let si = src_row_base + sx;
                        let di = dst_row_base + i * 4;
                        unsafe {
                            let sa = *source_pixels.get_unchecked(si + 3);
                            if sa == 255 {
                                framebuffer
                                    .get_unchecked_mut(di..di + 4)
                                    .copy_from_slice(source_pixels.get_unchecked(si..si + 4));
                            } else if is_premul {
                                blend_premul_pixel(
                                    framebuffer.get_unchecked_mut(di..di + 4),
                                    *source_pixels.get_unchecked(si),
                                    *source_pixels.get_unchecked(si + 1),
                                    *source_pixels.get_unchecked(si + 2),
                                    sa,
                                );
                            } else if sa > 0 {
                                blend_pixel(
                                    framebuffer.get_unchecked_mut(di..di + 4),
                                    *source_pixels.get_unchecked(si),
                                    *source_pixels.get_unchecked(si + 1),
                                    *source_pixels.get_unchecked(si + 2),
                                    sa,
                                );
                            }
                        }
                    }
                }
            }
            self.scratch_src_x = src_x_bytes;
            return;
        }

        // Smooth filtering for `image-rendering: auto` (bilinear for upscaling / mild
        // downscaling, area box-average when downscaling > 2x so high-res photos &
        // retina avatars look crisp and alias-free like Chrome/Firefox).
        let use_box_downscale = sample_ratio_x > 2.0 || sample_ratio_y > 2.0;

        if use_box_downscale {
            // Fast 2x2..4x4 area box filter with precomputed X taps and bit-exact
            // fixed-point reciprocal (zero float math or integer divides per pixel).
            let taps_x = (sample_ratio_x.ceil() as usize).clamp(2, 4);
            let taps_y = (sample_ratio_y.ceil() as usize).clamp(2, 4);
            let step_x = sample_ratio_x / taps_x as f32;
            let step_y = sample_ratio_y / taps_y as f32;
            let tap_count = (taps_x * taps_y) as u32;
            let half_taps = tap_count >> 1;
            let recip = (1u32 << 20).div_ceil(tap_count);

            let mut box_x = std::mem::take(&mut self.scratch_box_x);
            box_x.clear();
            box_x.reserve(span_cols);
            for px in min_px_x..max_px_x {
                let col_f = (px - dest_x_i) as f32 * sample_ratio_x;
                let mut sx_arr = [0usize; 4];
                for (tx, slot) in sx_arr.iter_mut().enumerate().take(taps_x) {
                    *slot = ((col_f + (tx as f32 + 0.5) * step_x) as usize).min(iw - 1) * 4;
                }
                box_x.push(sx_arr);
            }

            if let Some(mdata) = mask_data {
                for py in min_px_y..max_px_y {
                    let row_f = (py - dest_y_i) as f32 * sample_ratio_y;
                    let mut sy_offsets = [0usize; 4];
                    for (ty, slot) in sy_offsets.iter_mut().enumerate().take(taps_y) {
                        let sy_raw = ((row_f + (ty as f32 + 0.5) * step_y) as usize).min(ih - 1);
                        let sy = if flip_y { ih - 1 - sy_raw } else { sy_raw };
                        *slot = sy * src_row_stride;
                    }
                    let dst_row_base = (py as usize) * fb_row_stride + (min_px_x as usize) * 4;
                    let mask_row_base = (py as usize) * fb_w + (min_px_x as usize);

                    for (i, sx_arr) in box_x.iter().enumerate() {
                        let mc = unsafe { *mdata.get_unchecked(mask_row_base + i) } as u32;
                        if mc == 0 {
                            continue;
                        }
                        let (mut sr, mut sg, mut sb, mut sa) = (0u32, 0u32, 0u32, 0u32);
                        for &rbase in sy_offsets.iter().take(taps_y) {
                            for &sx in sx_arr.iter().take(taps_x) {
                                let si = rbase + sx;
                                unsafe {
                                    sr += *source_pixels.get_unchecked(si) as u32;
                                    sg += *source_pixels.get_unchecked(si + 1) as u32;
                                    sb += *source_pixels.get_unchecked(si + 2) as u32;
                                    sa += *source_pixels.get_unchecked(si + 3) as u32;
                                }
                            }
                        }
                        let a = ((sa + half_taps) * recip) >> 20;
                        let r = (((sr + half_taps) * recip) >> 20) as u8;
                        let g = (((sg + half_taps) * recip) >> 20) as u8;
                        let b = (((sb + half_taps) * recip) >> 20) as u8;
                        let di = dst_row_base + i * 4;
                        if is_premul {
                            if a == 0 && (r | g | b) == 0 {
                                continue;
                            }
                            let cov = if sampler_alpha == 255 { mc } else { div255(mc * sampler_alpha) };
                            unsafe {
                                blend_premul_pixel_cov(framebuffer.get_unchecked_mut(di..di + 4), r, g, b, a as u8, cov);
                            }
                        } else {
                            if a == 0 {
                                continue;
                            }
                            let mut eff_a = if mc == 255 { a } else { div255(a * mc) };
                            if sampler_alpha < 255 {
                                eff_a = div255(eff_a * sampler_alpha);
                            }
                            if eff_a == 0 {
                                continue;
                            }
                            unsafe {
                                if eff_a == 255 {
                                    let d = framebuffer.get_unchecked_mut(di..di + 4);
                                    d[0] = r;
                                    d[1] = g;
                                    d[2] = b;
                                    d[3] = 255;
                                } else {
                                    blend_pixel(framebuffer.get_unchecked_mut(di..di + 4), r, g, b, eff_a as u8);
                                }
                            }
                        }
                    }
                }
            } else {
                for py in min_px_y..max_px_y {
                    let row_f = (py - dest_y_i) as f32 * sample_ratio_y;
                    let mut sy_offsets = [0usize; 4];
                    for (ty, slot) in sy_offsets.iter_mut().enumerate().take(taps_y) {
                        let sy_raw = ((row_f + (ty as f32 + 0.5) * step_y) as usize).min(ih - 1);
                        let sy = if flip_y { ih - 1 - sy_raw } else { sy_raw };
                        *slot = sy * src_row_stride;
                    }
                    let dst_row_base = (py as usize) * fb_row_stride + (min_px_x as usize) * 4;

                    for (i, sx_arr) in box_x.iter().enumerate() {
                        let (mut sr, mut sg, mut sb, mut sa) = (0u32, 0u32, 0u32, 0u32);
                        for &rbase in sy_offsets.iter().take(taps_y) {
                            for &sx in sx_arr.iter().take(taps_x) {
                                let si = rbase + sx;
                                unsafe {
                                    sr += *source_pixels.get_unchecked(si) as u32;
                                    sg += *source_pixels.get_unchecked(si + 1) as u32;
                                    sb += *source_pixels.get_unchecked(si + 2) as u32;
                                    sa += *source_pixels.get_unchecked(si + 3) as u32;
                                }
                            }
                        }
                        let a = ((sa + half_taps) * recip) >> 20;
                        let r = (((sr + half_taps) * recip) >> 20) as u8;
                        let g = (((sg + half_taps) * recip) >> 20) as u8;
                        let b = (((sb + half_taps) * recip) >> 20) as u8;
                        let di = dst_row_base + i * 4;
                        if is_premul {
                            if a == 0 && (r | g | b) == 0 {
                                continue;
                            }
                            unsafe {
                                blend_premul_pixel_cov(framebuffer.get_unchecked_mut(di..di + 4), r, g, b, a as u8, sampler_alpha);
                            }
                        } else {
                            if a == 0 {
                                continue;
                            }
                            let eff_a = if sampler_alpha == 255 {
                                a
                            } else {
                                div255(a * sampler_alpha)
                            };
                            if eff_a == 0 {
                                continue;
                            }
                            unsafe {
                                if eff_a == 255 {
                                    let d = framebuffer.get_unchecked_mut(di..di + 4);
                                    d[0] = r;
                                    d[1] = g;
                                    d[2] = b;
                                    d[3] = 255;
                                } else {
                                    blend_pixel(framebuffer.get_unchecked_mut(di..di + 4), r, g, b, eff_a as u8);
                                }
                            }
                        }
                    }
                }
            }
            self.scratch_box_x = box_x;
        } else {
            // Fixed-point 8.8 bilinear interpolation reusing `scratch_x_taps` across draws.
            let mut x_taps = std::mem::take(&mut self.scratch_x_taps);
            x_taps.clear();
            x_taps.reserve(span_cols);
            for px in min_px_x..max_px_x {
                let u = ((px - dest_x_i) as f32 + 0.5) * sample_ratio_x - 0.5;
                let u_clamped = u.clamp(0.0, max_src_col as f32);
                let x0 = u_clamped.floor() as usize;
                let x1 = (x0 + 1).min(iw - 1);
                let fx = ((u_clamped - x0 as f32) * 256.0).round() as u32;
                x_taps.push((x0 * 4, x1 * 4, fx));
            }

            if let Some(mdata) = mask_data {
                for py in min_px_y..max_px_y {
                    let row = (py - dest_y_i) as f32;
                    let v = if flip_y {
                        (dest_height - (row + 0.5)) * sample_ratio_y - 0.5
                    } else {
                        (row + 0.5) * sample_ratio_y - 0.5
                    };
                    let v_clamped = v.clamp(0.0, max_src_row as f32);
                    let y0 = v_clamped.floor() as usize;
                    let y1 = (y0 + 1).min(ih - 1);
                    let fy = ((v_clamped - y0 as f32) * 256.0).round() as u32;
                    let inv_fy = 256 - fy;
                    let row0 = y0 * src_row_stride;
                    let row1 = y1 * src_row_stride;
                    let dst_row_base = (py as usize) * fb_row_stride + (min_px_x as usize) * 4;
                    let mask_row_base = (py as usize) * fb_w + (min_px_x as usize);

                    for (i, &(x0b, x1b, fx)) in x_taps.iter().enumerate() {
                        let mc = unsafe { *mdata.get_unchecked(mask_row_base + i) } as u32;
                        if mc == 0 {
                            continue;
                        }
                        let inv_fx = 256 - fx;
                        let w00 = inv_fx * inv_fy;
                        let w10 = fx * inv_fy;
                        let w01 = inv_fx * fy;
                        let w11 = fx * fy;
                        let i00 = row0 + x0b;
                        let i10 = row0 + x1b;
                        let i01 = row1 + x0b;
                        let i11 = row1 + x1b;
                        unsafe {
                            let a = (*source_pixels.get_unchecked(i00 + 3) as u32 * w00
                                + *source_pixels.get_unchecked(i10 + 3) as u32 * w10
                                + *source_pixels.get_unchecked(i01 + 3) as u32 * w01
                                + *source_pixels.get_unchecked(i11 + 3) as u32 * w11
                                + 32768) >> 16;
                            if !is_premul && a == 0 {
                                continue;
                            }
                            let r = ((*source_pixels.get_unchecked(i00) as u32 * w00
                                + *source_pixels.get_unchecked(i10) as u32 * w10
                                + *source_pixels.get_unchecked(i01) as u32 * w01
                                + *source_pixels.get_unchecked(i11) as u32 * w11
                                + 32768) >> 16) as u8;
                            let g = ((*source_pixels.get_unchecked(i00 + 1) as u32 * w00
                                + *source_pixels.get_unchecked(i10 + 1) as u32 * w10
                                + *source_pixels.get_unchecked(i01 + 1) as u32 * w01
                                + *source_pixels.get_unchecked(i11 + 1) as u32 * w11
                                + 32768) >> 16) as u8;
                            let b = ((*source_pixels.get_unchecked(i00 + 2) as u32 * w00
                                + *source_pixels.get_unchecked(i10 + 2) as u32 * w10
                                + *source_pixels.get_unchecked(i01 + 2) as u32 * w01
                                + *source_pixels.get_unchecked(i11 + 2) as u32 * w11
                                + 32768) >> 16) as u8;
                            let di = dst_row_base + i * 4;
                            if is_premul {
                                if a == 0 && (r | g | b) == 0 {
                                    continue;
                                }
                                let cov = if sampler_alpha == 255 { mc } else { div255(mc * sampler_alpha) };
                                blend_premul_pixel_cov(framebuffer.get_unchecked_mut(di..di + 4), r, g, b, a as u8, cov);
                            } else {
                                let mut eff_a = if mc == 255 { a } else { div255(a * mc) };
                                if sampler_alpha < 255 {
                                    eff_a = div255(eff_a * sampler_alpha);
                                }
                                if eff_a == 0 {
                                    continue;
                                }
                                if eff_a == 255 {
                                    let d = framebuffer.get_unchecked_mut(di..di + 4);
                                    d[0] = r;
                                    d[1] = g;
                                    d[2] = b;
                                    d[3] = 255;
                                } else {
                                    blend_pixel(framebuffer.get_unchecked_mut(di..di + 4), r, g, b, eff_a as u8);
                                }
                            }
                        }
                    }
                }
            } else {
                for py in min_px_y..max_px_y {
                    let row = (py - dest_y_i) as f32;
                    let v = if flip_y {
                        (dest_height - (row + 0.5)) * sample_ratio_y - 0.5
                    } else {
                        (row + 0.5) * sample_ratio_y - 0.5
                    };
                    let v_clamped = v.clamp(0.0, max_src_row as f32);
                    let y0 = v_clamped.floor() as usize;
                    let y1 = (y0 + 1).min(ih - 1);
                    let fy = ((v_clamped - y0 as f32) * 256.0).round() as u32;
                    let inv_fy = 256 - fy;
                    let row0 = y0 * src_row_stride;
                    let row1 = y1 * src_row_stride;
                    let dst_row_base = (py as usize) * fb_row_stride + (min_px_x as usize) * 4;

                    for (i, &(x0b, x1b, fx)) in x_taps.iter().enumerate() {
                        let inv_fx = 256 - fx;
                        let w00 = inv_fx * inv_fy;
                        let w10 = fx * inv_fy;
                        let w01 = inv_fx * fy;
                        let w11 = fx * fy;
                        let i00 = row0 + x0b;
                        let i10 = row0 + x1b;
                        let i01 = row1 + x0b;
                        let i11 = row1 + x1b;
                        unsafe {
                            let a = (*source_pixels.get_unchecked(i00 + 3) as u32 * w00
                                + *source_pixels.get_unchecked(i10 + 3) as u32 * w10
                                + *source_pixels.get_unchecked(i01 + 3) as u32 * w01
                                + *source_pixels.get_unchecked(i11 + 3) as u32 * w11
                                + 32768) >> 16;
                            if !is_premul && a == 0 {
                                continue;
                            }
                            let r = ((*source_pixels.get_unchecked(i00) as u32 * w00
                                + *source_pixels.get_unchecked(i10) as u32 * w10
                                + *source_pixels.get_unchecked(i01) as u32 * w01
                                + *source_pixels.get_unchecked(i11) as u32 * w11
                                + 32768) >> 16) as u8;
                            let g = ((*source_pixels.get_unchecked(i00 + 1) as u32 * w00
                                + *source_pixels.get_unchecked(i10 + 1) as u32 * w10
                                + *source_pixels.get_unchecked(i01 + 1) as u32 * w01
                                + *source_pixels.get_unchecked(i11 + 1) as u32 * w11
                                + 32768) >> 16) as u8;
                            let b = ((*source_pixels.get_unchecked(i00 + 2) as u32 * w00
                                + *source_pixels.get_unchecked(i10 + 2) as u32 * w10
                                + *source_pixels.get_unchecked(i01 + 2) as u32 * w01
                                + *source_pixels.get_unchecked(i11 + 2) as u32 * w11
                                + 32768) >> 16) as u8;
                            let di = dst_row_base + i * 4;
                            if is_premul {
                                if a == 0 && (r | g | b) == 0 {
                                    continue;
                                }
                                blend_premul_pixel_cov(framebuffer.get_unchecked_mut(di..di + 4), r, g, b, a as u8, sampler_alpha);
                            } else {
                                let eff_a = if sampler_alpha == 255 {
                                    a
                                } else {
                                    div255(a * sampler_alpha)
                                };
                                if eff_a == 0 {
                                    continue;
                                }
                                if eff_a == 255 {
                                    let d = framebuffer.get_unchecked_mut(di..di + 4);
                                    d[0] = r;
                                    d[1] = g;
                                    d[2] = b;
                                    d[3] = 255;
                                } else {
                                    blend_pixel(framebuffer.get_unchecked_mut(di..di + 4), r, g, b, eff_a as u8);
                                }
                            }
                        }
                    }
                }
            }
            self.scratch_x_taps = x_taps;
        }
    }

    /// Draw a box shadow: the (rounded) box filled with the shadow colour and
    /// blurred by the CSS blur radius, using a position-independent blur cache.
    fn draw_box_shadow(
        &mut self,
        transform: Affine,
        rect: Rect,
        color: Color,
        radius: f64,
        std_dev: f64,
    ) {
        let (r, g, b, a) = color_to_rgba(color);
        if a == 0 {
            return;
        }

        let sigma = if std_dev.is_finite() && std_dev > 0.0 {
            ((std_dev / 2.0) as f32).min(MAX_BLUR_SIGMA)
        } else {
            0.0
        };
        // Three box passes reach ~3 sigma; past that the tail is rounding noise.
        let pad = (sigma * 3.0).ceil() as i32 + 1;

        let dev = transform.transform_rect_bbox(rect);
        if !dev.x0.is_finite() || !dev.y0.is_finite() || !dev.x1.is_finite() || !dev.y1.is_finite() {
            return;
        }
        let x0 = (dev.x0.floor() as i32).saturating_sub(pad);
        let y0 = (dev.y0.floor() as i32).saturating_sub(pad);
        let w = (dev.width().ceil() as i32).saturating_add(pad.saturating_mul(2)).max(1);
        let h = (dev.height().ceil() as i32).saturating_add(pad.saturating_mul(2)).max(1);

        // Refuse absurd allocations rather than trying to blur them.
        if w > 8192 || h > 8192 {
            return;
        }

        let bounds = Rect::new(x0 as f64, y0 as f64, (x0 + w) as f64, (y0 + h) as f64);
        if self.is_culled(bounds) {
            return;
        }

        let coeffs = transform.as_coeffs();
        let axis_aligned = coeffs[1].abs() < 1e-4 && coeffs[2].abs() < 1e-4;
        if axis_aligned {
            let rw = dev.width().round().max(1.0) as u32;
            let rh = dev.height().round().max(1.0) as u32;
            let sx = coeffs[0].abs().max(1e-3);
            let sigma = (sigma * sx as f32).min(MAX_BLUR_SIGMA);
            let pad = (sigma * 3.0).ceil() as i32 + 1;
            let radius_px = (radius.max(0.0) * sx).min((rw.min(rh) as f64) * 0.5);
            let key = ShadowCacheKey {
                w: rw,
                h: rh,
                radius_q: (radius_px * 2.0).round() as u32,
                sigma_q: (sigma * 4.0).round() as u32,
                r,
                g,
                b,
            };
            let entry = if let Some(cached) = self.shadow_cache.get(&key) {
                cached.clone()
            } else {
                // Downscale large Gaussian blurs (2x for sigma >= 3, 4x for sigma >= 10):
                // visually indistinguishable with bilinear upscaling, up to 16x faster
                // on cold frames and 16x smaller in cache so full pages never thrash.
                let ds: u32 = if sigma >= 10.0 && rw >= 32 && rh >= 32 {
                    4
                } else if sigma >= 3.0 && rw >= 16 && rh >= 16 {
                    2
                } else {
                    1
                };
                let pad_ds = (pad as u32).div_ceil(ds);
                let rw_ds = rw.div_ceil(ds);
                let rh_ds = rh.div_ceil(ds);
                let cw = (rw_ds + pad_ds * 2).max(1);
                let ch = (rh_ds + pad_ds * 2).max(1);
                let shape = kurbo::RoundedRect::from_rect(
                    Rect::from_origin_size(
                        (pad_ds as f64, pad_ds as f64),
                        (rw as f64 / ds as f64, rh as f64 / ds as f64),
                    ),
                    radius_px / ds as f64,
                );
                let (Some(mut layer), Some(path)) = (Pixmap::new(cw, ch), shape_to_path(&shape))
                else {
                    return;
                };
                layer.fill_path(
                    &path,
                    &make_paint(r, g, b, 255),
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
                box_blur(&mut layer, sigma / ds as f32);
                let cached = CachedShadow {
                    pixmap: Arc::new(layer),
                    ds,
                    pad_px: (pad_ds * ds) as i32,
                };
                let bytes = (cw as usize) * (ch as usize) * 4;
                if self.shadow_cache.len() >= 128
                    || self.shadow_cache_bytes.saturating_add(bytes) > 32 * 1024 * 1024
                {
                    self.shadow_cache.clear();
                    self.shadow_cache_bytes = 0;
                }
                self.shadow_cache_bytes += bytes;
                self.shadow_cache.insert(key, cached.clone());
                cached
            };

            let draw_x0 = dev.x0.floor() as i32 - entry.pad_px;
            let draw_y0 = dev.y0.floor() as i32 - entry.pad_px;
            let draw_bounds = Rect::new(
                draw_x0 as f64,
                draw_y0 as f64,
                (draw_x0 + (entry.pixmap.width() * entry.ds) as i32) as f64,
                (draw_y0 + (entry.pixmap.height() * entry.ds) as i32) as f64,
            );
            self.mark_dirty(draw_bounds);
            let mask = self.clip_mask_for(draw_bounds);
            let paint = tiny_skia::PixmapPaint {
                opacity: a as f32 / 255.0,
                quality: if entry.ds > 1 {
                    tiny_skia::FilterQuality::Bilinear
                } else {
                    tiny_skia::FilterQuality::Nearest
                },
                ..Default::default()
            };
            if entry.ds > 1 {
                let ts = Transform::from_scale(entry.ds as f32, entry.ds as f32)
                    .post_translate(draw_x0 as f32, draw_y0 as f32);
                self.pixmap.draw_pixmap(
                    0,
                    0,
                    entry.pixmap.as_ref().as_ref(),
                    &paint,
                    ts,
                    mask.as_deref(),
                );
            } else {
                self.pixmap.draw_pixmap(
                    draw_x0,
                    draw_y0,
                    entry.pixmap.as_ref().as_ref(),
                    &paint,
                    Transform::identity(),
                    mask.as_deref(),
                );
            }
            return;
        }

        let shape = kurbo::RoundedRect::from_rect(rect, radius.max(0.0));
        let (Some(mut layer), Some(path)) = (Pixmap::new(w as u32, h as u32), shape_to_path(&shape))
        else {
            return;
        };
        layer.fill_path(
            &path,
            &make_paint(r, g, b, 255),
            FillRule::Winding,
            affine_to_transform(transform).post_translate(-x0 as f32, -y0 as f32),
            None,
        );
        box_blur(&mut layer, sigma);

        self.mark_dirty(bounds);
        let mask = self.clip_mask_for(bounds);
        let paint = tiny_skia::PixmapPaint {
            opacity: a as f32 / 255.0,
            ..Default::default()
        };
        self.pixmap.draw_pixmap(
            x0,
            y0,
            layer.as_ref(),
            &paint,
            Transform::identity(),
            mask.as_deref(),
        );
    }
}

// ---------------------------------------------------------------------------
// Image fill helper (used by the fill() method for image brushes)
// ---------------------------------------------------------------------------

impl TinySkiaPainter {
    /// Blit an image brush into the framebuffer, scaling it to fit the bounding
    /// box of the target shape.
    fn fill_with_image(
        &mut self,
        img: &peniko::ImageBrushRef,
        transform: Affine,
        shape: &impl Shape,
    ) {
        let image_width = img.image.width;
        let image_height = img.image.height;
        if image_width == 0 || image_height == 0 {
            return;
        }
        let source_pixels: &[u8] = img.image.data.as_ref();
        if source_pixels.len() < (image_width as usize) * (image_height as usize) * 4 {
            return;
        }

        let bounds = shape.bounding_box();
        let coeffs = transform.as_coeffs();
        // Rotated / skewed / flipped `background-image`: use `tiny_skia::Pattern` shader.
        let is_non_axis_aligned =
            coeffs[1].abs() > 1e-4 || coeffs[2].abs() > 1e-4 || coeffs[0] < 0.0 || coeffs[3] < 0.0;
        if is_non_axis_aligned {
            // `source_pixels` is straight RGBA while `tiny_skia::PixmapRef` requires
            // premultiplied RGBA; premultiply when any pixel is non-opaque.
            let pixel_bytes = (image_width as usize) * (image_height as usize) * 4;
            let src_slice = &source_pixels[..pixel_bytes];
            let premul_owned: Option<Vec<u8>> = if src_slice.chunks_exact(4).any(|p| p[3] < 255) {
                let mut buf = Vec::with_capacity(pixel_bytes);
                for px in src_slice.chunks_exact(4) {
                    let a = px[3] as u32;
                    if a == 255 {
                        buf.extend_from_slice(px);
                    } else if a == 0 {
                        buf.extend_from_slice(&[0, 0, 0, 0]);
                    } else {
                        buf.push(div255(px[0] as u32 * a) as u8);
                        buf.push(div255(px[1] as u32 * a) as u8);
                        buf.push(div255(px[2] as u32 * a) as u8);
                        buf.push(px[3]);
                    }
                }
                Some(buf)
            } else {
                None
            };
            let premul_slice = premul_owned.as_deref().unwrap_or(src_slice);
            if let Some(src_pm) = tiny_skia::PixmapRef::from_bytes(premul_slice, image_width, image_height) {
                if let Some(path) = shape_to_path(shape) {
                    let dev_bounds = device_bounds(shape, transform);
                    if self.is_culled(dev_bounds) {
                        return;
                    }
                    self.mark_dirty(dev_bounds);
                    let clip_mask = self.clip_mask_for(dev_bounds);
                    let spread = if matches!(img.sampler.x_extend, peniko::Extend::Repeat)
                        || matches!(img.sampler.y_extend, peniko::Extend::Repeat)
                    {
                        tiny_skia::SpreadMode::Repeat
                    } else {
                        tiny_skia::SpreadMode::Pad
                    };
                    let filter = if matches!(img.sampler.quality, peniko::ImageQuality::Low) {
                        tiny_skia::FilterQuality::Nearest
                    } else {
                        tiny_skia::FilterQuality::Bilinear
                    };
                    let pat = tiny_skia::Pattern::new(
                        src_pm,
                        spread,
                        filter,
                        img.sampler.alpha,
                        tiny_skia::Transform::from_translate(bounds.x0 as f32, bounds.y0 as f32),
                    );
                    let paint = tiny_skia::Paint {
                        shader: pat,
                        anti_alias: true,
                        ..Default::default()
                    };
                    self.pixmap.fill_path(
                        &path,
                        &paint,
                        FillRule::Winding,
                        affine_to_transform(transform),
                        clip_mask.as_deref(),
                    );
                }
            }
            return;
        }
        let scale_x = coeffs[0] as f32;
        let scale_y = coeffs[3] as f32;
        if scale_x.abs() < 1.0e-6 || scale_y.abs() < 1.0e-6 {
            return;
        }
        let dest_x = (coeffs[0] * bounds.x0 + coeffs[2] * bounds.y0 + coeffs[4]) as f32;
        let dest_y = (coeffs[1] * bounds.x0 + coeffs[3] * bounds.y0 + coeffs[5]) as f32;
        let dest_width = (bounds.width() * coeffs[0]).abs() as f32;
        let dest_height = (bounds.height() * coeffs[3]).abs() as f32;
        let dest_bounds = Rect::new(
            dest_x as f64,
            dest_y as f64,
            (dest_x + dest_width) as f64,
            (dest_y + dest_height) as f64,
        );
        if self.is_culled(dest_bounds) {
            return;
        }

        let framebuffer_width = self.pixmap.width() as i32;
        let framebuffer_height = self.pixmap.height() as i32;

        let wrap_x = matches!(img.sampler.x_extend, peniko::Extend::Repeat);
        let wrap_y = matches!(img.sampler.y_extend, peniko::Extend::Repeat);
        let use_nearest = matches!(img.sampler.quality, peniko::ImageQuality::Low);

        self.mark_dirty(dest_bounds);

        // Memoized pooled clip mask (avoids allocating a fresh full-screen Mask per background-image).
        let clip_mask = self.clip_mask_for(dest_bounds);
        let clip_bbox = self.active_clip.as_ref().map(|c| c.bounding_box());

        let dest_x_i = dest_x.floor() as i32;
        let dest_y_i = dest_y.floor() as i32;
        let mut min_px_x = dest_x_i.max(0);
        let mut min_px_y = dest_y_i.max(0);
        let mut max_px_x = (dest_x + dest_width).ceil() as i32;
        let mut max_px_y = (dest_y + dest_height).ceil() as i32;
        max_px_x = max_px_x.min(framebuffer_width);
        max_px_y = max_px_y.min(framebuffer_height);
        if let Some(ref bbox) = clip_bbox {
            min_px_x = min_px_x.max(bbox.x0.floor() as i32);
            min_px_y = min_px_y.max(bbox.y0.floor() as i32);
            max_px_x = max_px_x.min(bbox.x1.ceil() as i32);
            max_px_y = max_px_y.min(bbox.y1.ceil() as i32);
        }
        if min_px_x >= max_px_x || min_px_y >= max_px_y {
            return;
        }

        let inv_sx = 1.0 / scale_x.abs();
        let inv_sy = 1.0 / scale_y.abs();
        let max_src_col = image_width - 1;
        let max_src_row = image_height - 1;
        let iw = image_width as usize;
        let ih = image_height as usize;
        let src_row_stride = iw * 4;
        let fb_w = framebuffer_width as usize;
        let fb_row_stride = fb_w * 4;

        let sampler_alpha = (img.sampler.alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
        if sampler_alpha == 0 {
            return;
        }
        let span_cols = (max_px_x - min_px_x) as usize;
        let framebuffer = self.pixmap.data_mut();
        let mask_data = clip_mask.as_deref().map(|m| m.data());

        if use_nearest || ((inv_sx - 1.0).abs() < 1e-3 && (inv_sy - 1.0).abs() < 1e-3 && (dest_x - dest_x.round()).abs() < 1e-3 && (dest_y - dest_y.round()).abs() < 1e-3) {
            let mut src_x_bytes = std::mem::take(&mut self.scratch_src_x);
            src_x_bytes.clear();
            src_x_bytes.reserve(span_cols);
            for px in min_px_x..max_px_x {
                let u = (px as f32 + 0.5 - dest_x) * inv_sx;
                let src_col = if wrap_x {
                    (u.floor() as i64).rem_euclid(image_width as i64) as usize
                } else {
                    (u.floor().max(0.0) as u32).min(max_src_col) as usize
                };
                src_x_bytes.push(src_col * 4);
            }

            for py in min_px_y..max_px_y {
                let v = (py as f32 + 0.5 - dest_y) * inv_sy;
                let src_row = if wrap_y {
                    (v.floor() as i64).rem_euclid(image_height as i64) as usize
                } else {
                    (v.floor().max(0.0) as u32).min(max_src_row) as usize
                };
                let src_row_base = src_row * src_row_stride;
                let dst_row_base = (py as usize) * fb_row_stride + (min_px_x as usize) * 4;
                let mask_row_base = (py as usize) * fb_w + (min_px_x as usize);

                for (i, &sx) in src_x_bytes.iter().enumerate() {
                    let mc = mask_data.map_or(255u32, |m| unsafe { *m.get_unchecked(mask_row_base + i) } as u32);
                    if mc == 0 {
                        continue;
                    }
                    let si = src_row_base + sx;
                    let di = dst_row_base + i * 4;
                    unsafe {
                        let sa = *source_pixels.get_unchecked(si + 3) as u32;
                        if sa == 0 {
                            continue;
                        }
                        let mut eff_a = if mc == 255 { sa } else { div255(sa * mc) };
                        if sampler_alpha < 255 {
                            eff_a = div255(eff_a * sampler_alpha);
                        }
                        if eff_a == 0 {
                            continue;
                        }
                        if eff_a == 255 {
                            framebuffer
                                .get_unchecked_mut(di..di + 4)
                                .copy_from_slice(source_pixels.get_unchecked(si..si + 4));
                        } else {
                            let sr = *source_pixels.get_unchecked(si);
                            let sg = *source_pixels.get_unchecked(si + 1);
                            let sb = *source_pixels.get_unchecked(si + 2);
                            blend_pixel(framebuffer.get_unchecked_mut(di..di + 4), sr, sg, sb, eff_a as u8);
                        }
                    }
                }
            }
            self.scratch_src_x = src_x_bytes;
        } else {
            // Smooth bilinear background-image filtering reusing `scratch_x_taps`.
            let mut x_taps = std::mem::take(&mut self.scratch_x_taps);
            x_taps.clear();
            x_taps.reserve(span_cols);
            for px in min_px_x..max_px_x {
                let u = (px as f32 + 0.5 - dest_x) * inv_sx - 0.5;
                let (x0, x1, fx) = if wrap_x {
                    let uf = u.floor();
                    let frac = ((u - uf) * 256.0).round() as u32;
                    let i0 = (uf as i64).rem_euclid(image_width as i64) as usize;
                    let i1 = (i0 + 1) % iw;
                    (i0, i1, frac)
                } else {
                    let uc = u.clamp(0.0, max_src_col as f32);
                    let i0 = uc.floor() as usize;
                    let i1 = (i0 + 1).min(iw - 1);
                    let frac = ((uc - i0 as f32) * 256.0).round() as u32;
                    (i0, i1, frac)
                };
                x_taps.push((x0 * 4, x1 * 4, fx));
            }

            if let Some(mdata) = mask_data {
                for py in min_px_y..max_px_y {
                    let v = (py as f32 + 0.5 - dest_y) * inv_sy - 0.5;
                    let (y0, y1, fy) = if wrap_y {
                        let vf = v.floor();
                        let frac = ((v - vf) * 256.0).round() as u32;
                        let j0 = (vf as i64).rem_euclid(image_height as i64) as usize;
                        let j1 = (j0 + 1) % ih;
                        (j0, j1, frac)
                    } else {
                        let vc = v.clamp(0.0, max_src_row as f32);
                        let j0 = vc.floor() as usize;
                        let j1 = (j0 + 1).min(ih - 1);
                        let frac = ((vc - j0 as f32) * 256.0).round() as u32;
                        (j0, j1, frac)
                    };
                    let inv_fy = 256 - fy;
                    let row0 = y0 * src_row_stride;
                    let row1 = y1 * src_row_stride;
                    let dst_row_base = (py as usize) * fb_row_stride + (min_px_x as usize) * 4;
                    let mask_row_base = (py as usize) * fb_w + (min_px_x as usize);

                    for (i, &(x0b, x1b, fx)) in x_taps.iter().enumerate() {
                        let mc = unsafe { *mdata.get_unchecked(mask_row_base + i) } as u32;
                        if mc == 0 {
                            continue;
                        }
                        let inv_fx = 256 - fx;
                        let w00 = inv_fx * inv_fy;
                        let w10 = fx * inv_fy;
                        let w01 = inv_fx * fy;
                        let w11 = fx * fy;
                        let i00 = row0 + x0b;
                        let i10 = row0 + x1b;
                        let i01 = row1 + x0b;
                        let i11 = row1 + x1b;
                        unsafe {
                            let a = (*source_pixels.get_unchecked(i00 + 3) as u32 * w00
                                + *source_pixels.get_unchecked(i10 + 3) as u32 * w10
                                + *source_pixels.get_unchecked(i01 + 3) as u32 * w01
                                + *source_pixels.get_unchecked(i11 + 3) as u32 * w11
                                + 32768) >> 16;
                            if a == 0 {
                                continue;
                            }
                            let mut eff_a = if mc == 255 { a } else { div255(a * mc) };
                            if sampler_alpha < 255 {
                                eff_a = div255(eff_a * sampler_alpha);
                            }
                            if eff_a == 0 {
                                continue;
                            }
                            let r = ((*source_pixels.get_unchecked(i00) as u32 * w00
                                + *source_pixels.get_unchecked(i10) as u32 * w10
                                + *source_pixels.get_unchecked(i01) as u32 * w01
                                + *source_pixels.get_unchecked(i11) as u32 * w11
                                + 32768) >> 16) as u8;
                            let g = ((*source_pixels.get_unchecked(i00 + 1) as u32 * w00
                                + *source_pixels.get_unchecked(i10 + 1) as u32 * w10
                                + *source_pixels.get_unchecked(i01 + 1) as u32 * w01
                                + *source_pixels.get_unchecked(i11 + 1) as u32 * w11
                                + 32768) >> 16) as u8;
                            let b = ((*source_pixels.get_unchecked(i00 + 2) as u32 * w00
                                + *source_pixels.get_unchecked(i10 + 2) as u32 * w10
                                + *source_pixels.get_unchecked(i01 + 2) as u32 * w01
                                + *source_pixels.get_unchecked(i11 + 2) as u32 * w11
                                + 32768) >> 16) as u8;
                            let di = dst_row_base + i * 4;
                            if eff_a == 255 {
                                let d = framebuffer.get_unchecked_mut(di..di + 4);
                                d[0] = r;
                                d[1] = g;
                                d[2] = b;
                                d[3] = 255;
                            } else {
                                blend_pixel(framebuffer.get_unchecked_mut(di..di + 4), r, g, b, eff_a as u8);
                            }
                        }
                    }
                }
            } else {
                for py in min_px_y..max_px_y {
                    let v = (py as f32 + 0.5 - dest_y) * inv_sy - 0.5;
                    let (y0, y1, fy) = if wrap_y {
                        let vf = v.floor();
                        let frac = ((v - vf) * 256.0).round() as u32;
                        let j0 = (vf as i64).rem_euclid(image_height as i64) as usize;
                        let j1 = (j0 + 1) % ih;
                        (j0, j1, frac)
                    } else {
                        let vc = v.clamp(0.0, max_src_row as f32);
                        let j0 = vc.floor() as usize;
                        let j1 = (j0 + 1).min(ih - 1);
                        let frac = ((vc - j0 as f32) * 256.0).round() as u32;
                        (j0, j1, frac)
                    };
                    let inv_fy = 256 - fy;
                    let row0 = y0 * src_row_stride;
                    let row1 = y1 * src_row_stride;
                    let dst_row_base = (py as usize) * fb_row_stride + (min_px_x as usize) * 4;

                    for (i, &(x0b, x1b, fx)) in x_taps.iter().enumerate() {
                        let inv_fx = 256 - fx;
                        let w00 = inv_fx * inv_fy;
                        let w10 = fx * inv_fy;
                        let w01 = inv_fx * fy;
                        let w11 = fx * fy;
                        let i00 = row0 + x0b;
                        let i10 = row0 + x1b;
                        let i01 = row1 + x0b;
                        let i11 = row1 + x1b;
                        unsafe {
                            let a = (*source_pixels.get_unchecked(i00 + 3) as u32 * w00
                                + *source_pixels.get_unchecked(i10 + 3) as u32 * w10
                                + *source_pixels.get_unchecked(i01 + 3) as u32 * w01
                                + *source_pixels.get_unchecked(i11 + 3) as u32 * w11
                                + 32768) >> 16;
                            if a == 0 {
                                continue;
                            }
                            let eff_a = if sampler_alpha == 255 { a } else { div255(a * sampler_alpha) };
                            if eff_a == 0 {
                                continue;
                            }
                            let r = ((*source_pixels.get_unchecked(i00) as u32 * w00
                                + *source_pixels.get_unchecked(i10) as u32 * w10
                                + *source_pixels.get_unchecked(i01) as u32 * w01
                                + *source_pixels.get_unchecked(i11) as u32 * w11
                                + 32768) >> 16) as u8;
                            let g = ((*source_pixels.get_unchecked(i00 + 1) as u32 * w00
                                + *source_pixels.get_unchecked(i10 + 1) as u32 * w10
                                + *source_pixels.get_unchecked(i01 + 1) as u32 * w01
                                + *source_pixels.get_unchecked(i11 + 1) as u32 * w11
                                + 32768) >> 16) as u8;
                            let b = ((*source_pixels.get_unchecked(i00 + 2) as u32 * w00
                                + *source_pixels.get_unchecked(i10 + 2) as u32 * w10
                                + *source_pixels.get_unchecked(i01 + 2) as u32 * w01
                                + *source_pixels.get_unchecked(i11 + 2) as u32 * w11
                                + 32768) >> 16) as u8;
                            let di = dst_row_base + i * 4;
                            if eff_a == 255 {
                                let d = framebuffer.get_unchecked_mut(di..di + 4);
                                d[0] = r;
                                d[1] = g;
                                d[2] = b;
                                d[3] = 255;
                            } else {
                                blend_pixel(framebuffer.get_unchecked_mut(di..di + 4), r, g, b, eff_a as u8);
                            }
                        }
                    }
                }
            }
            self.scratch_x_taps = x_taps;
        }
    }
}

// ============================================================================
// GlyphOutlinePen -- converts skrifa glyph outlines to tiny-skia paths
// ============================================================================

/// Adapter that receives glyph outline drawing commands from skrifa and appends
/// them to a tiny-skia [`PathBuilder`].
///
/// Each coordinate is translated by `(glyph_x, glyph_y)` -- the glyph's
/// on-screen baseline position -- and optionally scaled by `scale` (though in
/// practice this is 1.0 because skrifa's `DrawSettings` with a `Size` already
/// handles the units-to-pixels conversion).
///
/// The Y axis is flipped (`y` is subtracted) because font outlines use an
/// upward Y axis while screen coordinates go downward.
struct GlyphOutlinePen<'a> {
    builder: &'a mut PathBuilder,
    scale: f32,
    glyph_x: f32,
    glyph_y: f32,
}

impl skrifa::outline::OutlinePen for GlyphOutlinePen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.builder.move_to(
            self.glyph_x + x * self.scale,
            self.glyph_y - y * self.scale,
        );
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.builder.line_to(
            self.glyph_x + x * self.scale,
            self.glyph_y - y * self.scale,
        );
    }

    fn quad_to(&mut self, ctrl_x: f32, ctrl_y: f32, end_x: f32, end_y: f32) {
        self.builder.quad_to(
            self.glyph_x + ctrl_x * self.scale,
            self.glyph_y - ctrl_y * self.scale,
            self.glyph_x + end_x * self.scale,
            self.glyph_y - end_y * self.scale,
        );
    }

    fn curve_to(
        &mut self,
        ctrl1_x: f32,
        ctrl1_y: f32,
        ctrl2_x: f32,
        ctrl2_y: f32,
        end_x: f32,
        end_y: f32,
    ) {
        self.builder.cubic_to(
            self.glyph_x + ctrl1_x * self.scale,
            self.glyph_y - ctrl1_y * self.scale,
            self.glyph_x + ctrl2_x * self.scale,
            self.glyph_y - ctrl2_y * self.scale,
            self.glyph_x + end_x * self.scale,
            self.glyph_y - end_y * self.scale,
        );
    }

    fn close(&mut self) {
        self.builder.close();
    }
}

// ============================================================================
// TinySkiaWindowRenderer -- softbuffer presentation (works without GPU / on RDP)
// ============================================================================

#[cfg(feature = "window-renderer")]
mod window_renderer {
use super::*;

/// How the picture goes onto the screen: the quarter turns clockwise it is
/// turned by (a panel mounted on its side, as a GPD Win Max's is), and the
/// size of the screen's buffers then -- the picture's turned, or wider where
/// a driver pads its rows. (0, 0, 0) for a picture shown as it is.
static SCREEN_TRANSFORM: std::sync::Mutex<(u8, u32, u32)> = std::sync::Mutex::new((0, 0, 0));

/// Turn what windows draw by `rotation` quarter turns clockwise onto buffers
/// of `width` x `height` (zipp-kms says both). The window's own size, which
/// the page is laid out at, is the picture's.
pub fn set_screen_transform(rotation: u8, width: u32, height: u32) {
    *SCREEN_TRANSFORM.lock().unwrap_or_else(|e| e.into_inner()) = (rotation % 4, width, height);
}

fn screen_transform() -> (u8, u32, u32) {
    *SCREEN_TRANSFORM.lock().unwrap_or_else(|e| e.into_inner())
}

/// The surface's size for a picture of `width` x `height`: the screen's
/// buffers' when the picture is turned.
fn surface_size(width: u32, height: u32) -> (NonZeroU32, NonZeroU32) {
    let (rotation, bw, bh) = screen_transform();
    let (w, h) = if rotation != 0 && bw > 0 && bh > 0 { (bw, bh) } else { (width, height) };
    (NonZeroU32::new(w.max(1)).unwrap(), NonZeroU32::new(h.max(1)).unwrap())
}

/// Fast cached-frame presentation for renderers that retain their last rendered
/// framebuffer, allowing OS expose/move repaints to blit without re-running
/// scene rasterization.
pub trait CachedFramePresenter {
    /// Re-present the last rasterized frame if one is cached for the current
    /// surface size. Returns `true` if presented, `false` if a full render is needed.
    fn present_cached(&mut self) -> bool {
        false
    }

    /// Partial-damage repaint preserving pixels outside `damage = (x0, y0, x1, y1)`.
    /// When `preserve` is `true`, existing pixels inside `damage` are also kept (for
    /// opaque `<canvas>` + overlay repaints). Returns `false` if no cached frame is
    /// available and the caller should perform a full `render` instead.
    fn render_damage<F: FnOnce(&mut <Self as WindowRenderer>::ScenePainter<'_>)>(
        &mut self,
        _damage: (f64, f64, f64, f64),
        _preserve: bool,
        _draw_fn: F,
    ) -> bool
    where
        Self: WindowRenderer,
    {
        false
    }

    /// Vertical scroll-blit fast path: shifts pixels inside `[band_top..band_bot]`
    /// vertically by `-dy_px`, then clears and repaints only the newly exposed
    /// horizontal strip via `draw_fn`. Returns `false` if no cached frame is
    /// available or the shift is too large, so the caller falls back to full `render`.
    fn render_scroll_blit_y<F: FnOnce(&mut <Self as WindowRenderer>::ScenePainter<'_>)>(
        &mut self,
        _band_top: u32,
        _band_bot: u32,
        _dy_px: i32,
        _draw_fn: F,
    ) -> bool
    where
        Self: WindowRenderer,
    {
        false
    }
}

/// Window renderer that uses [`TinySkiaPainter`] for CPU rasterization and
/// [`softbuffer`] for presenting the framebuffer to the OS window surface.
///
/// The lifecycle is:
/// 1. [`resume`](WindowRenderer::resume) -- creates the softbuffer context and
///    surface from the window handle.
/// 2. [`render`](WindowRenderer::render) -- clears the painter, invokes the
///    draw callback, then copies pixels from the RGBA pixmap to the surface
///    buffer (converting RGBA to BGR0 format).
/// 3. [`suspend`](WindowRenderer::suspend) -- releases the surface and context.
pub struct TinySkiaWindowRenderer {
    painter: TinySkiaPainter,
    context: Option<softbuffer::Context<Arc<dyn WindowHandle>>>,
    surface: Option<softbuffer::Surface<Arc<dyn WindowHandle>, Arc<dyn WindowHandle>>>,
    width: u32,
    height: u32,
    last_rotation: u8,
    has_cached_frame: bool,
}

/// Convert RGBA8 (`tiny-skia`) straight into softbuffer's `0x00RRGGBB` (`u32`) buffer,
#[inline(always)]
fn pack_rgba_to_bgr0(p: &[u8]) -> u32 {
    let w = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
    ((w & 0x00FF_00FF).rotate_left(16)) | (w & 0x0000_FF00)
}

/// Fast single-pass RGBA8 -> BGR0 (softbuffer 0RGB) blitter for all 4 display rotations,
/// eliminating the intermediate `cached_bgr0` full-frame copy and using 16x16 cache-blocked
/// tiling for 90°/270° rotated panels.
fn blit_rgba_to_bgr0(
    rgba_pixels: &[u8],
    lw: usize,
    lh: usize,
    dst: &mut [u32],
    stride: usize,
    rotation: u8,
) {
    let len = dst.len();
    match rotation {
        0 => {
            if stride == lw {
                let pixel_count = len.min(lw * lh);
                let (src_px, _) = rgba_pixels[..pixel_count * 4].as_chunks::<4>();
                for (out, p) in dst[..pixel_count].iter_mut().zip(src_px.iter()) {
                    *out = pack_rgba_to_bgr0(p);
                }
            } else {
                for y in 0..lh {
                    let dst_row_start = y * stride;
                    if dst_row_start + lw > len {
                        break;
                    }
                    let src_row = &rgba_pixels[y * lw * 4..(y + 1) * lw * 4];
                    let (src_px, _) = src_row.as_chunks::<4>();
                    let dst_row = &mut dst[dst_row_start..dst_row_start + lw];
                    for (out, p) in dst_row.iter_mut().zip(src_px.iter()) {
                        *out = pack_rgba_to_bgr0(p);
                    }
                }
            }
        }
        2 => {
            // 180°: reverse every row into sequential destination rows.
            for y in 0..lh {
                let dst_y = lh - 1 - y;
                let dst_row_start = dst_y * stride;
                if dst_row_start + lw > len {
                    continue;
                }
                let src_row = &rgba_pixels[y * lw * 4..(y + 1) * lw * 4];
                let dst_row = &mut dst[dst_row_start..dst_row_start + lw];
                for (x, chunk) in src_row.chunks_exact(4).enumerate() {
                    dst_row[lw - 1 - x] = pack_rgba_to_bgr0(chunk);
                }
            }
        }
        1 => {
            // 90° CW: (x, y) -> (lh - 1 - y, x), cache-blocked in 16x16 tiles.
            const TILE: usize = 16;
            let mut y0 = 0;
            while y0 < lh {
                let y1 = (y0 + TILE).min(lh);
                let mut x0 = 0;
                while x0 < lw {
                    let x1 = (x0 + TILE).min(lw);
                    for y in y0..y1 {
                        let px = lh - 1 - y;
                        let src_row = &rgba_pixels[(y * lw + x0) * 4..(y * lw + x1) * 4];
                        for (dx, chunk) in src_row.chunks_exact(4).enumerate() {
                            let at = (x0 + dx) * stride + px;
                            if at < len {
                                dst[at] = pack_rgba_to_bgr0(chunk);
                            }
                        }
                    }
                    x0 = x1;
                }
                y0 = y1;
            }
        }
        _ => {
            // 270° CW: (x, y) -> (y, lw - 1 - x), cache-blocked in 16x16 tiles.
            const TILE: usize = 16;
            let mut y0 = 0;
            while y0 < lh {
                let y1 = (y0 + TILE).min(lh);
                let mut x0 = 0;
                while x0 < lw {
                    let x1 = (x0 + TILE).min(lw);
                    for y in y0..y1 {
                        let px = y;
                        let src_row = &rgba_pixels[(y * lw + x0) * 4..(y * lw + x1) * 4];
                        for (dx, chunk) in src_row.chunks_exact(4).enumerate() {
                            let py = lw - 1 - (x0 + dx);
                            let at = py * stride + px;
                            if at < len {
                                dst[at] = pack_rgba_to_bgr0(chunk);
                            }
                        }
                    }
                    x0 = x1;
                }
                y0 = y1;
            }
        }
    }
}

/// Swizzle only the damaged rectangle `[x0..x1, y0..y1]` into an unrotated softbuffer.
#[allow(clippy::too_many_arguments)]
fn blit_rgba_to_bgr0_rect(
    rgba_pixels: &[u8],
    lw: usize,
    dst: &mut [u32],
    stride: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) {
    let cols = x1.saturating_sub(x0);
    if cols == 0 {
        return;
    }
    let len = dst.len();
    for y in y0..y1 {
        let dst_start = y * stride + x0;
        if dst_start + cols > len {
            break;
        }
        let src_start = (y * lw + x0) * 4;
        let (src_px, _) = rgba_pixels[src_start..src_start + cols * 4].as_chunks::<4>();
        let dst_row = &mut dst[dst_start..dst_start + cols];
        for (out, p) in dst_row.iter_mut().zip(src_px.iter()) {
            *out = pack_rgba_to_bgr0(p);
        }
    }
}

impl Default for TinySkiaWindowRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl TinySkiaWindowRenderer {
    pub fn new() -> Self {
        Self {
            painter: TinySkiaPainter::new(1, 1),
            context: None,
            surface: None,
            width: 1,
            height: 1,
            last_rotation: 0,
            has_cached_frame: false,
        }
    }
}

impl CachedFramePresenter for TinySkiaWindowRenderer {
    fn present_cached(&mut self) -> bool {
        if !self.has_cached_frame {
            return false;
        }
        let Some(ref mut surface) = self.surface else {
            return false;
        };
        let Ok(mut buffer) = surface.buffer_mut() else {
            return false;
        };
        let (rotation, _, _) = screen_transform();
        // When the OS retained the previous backbuffer (`age() == 1`) and rotation
        // hasn't changed, skip re-swizzling the entire framebuffer (0 bytes touched).
        if buffer.age() != 1 || rotation != self.last_rotation {
            let (surf_w, _) = surface_size(self.width, self.height);
            blit_rgba_to_bgr0(
                self.painter.pixmap.data(),
                self.width as usize,
                self.height as usize,
                &mut buffer,
                surf_w.get() as usize,
                rotation,
            );
            self.last_rotation = rotation;
        }
        let _ = buffer.present();
        true
    }

    fn render_damage<F: FnOnce(&mut <Self as WindowRenderer>::ScenePainter<'_>)>(
        &mut self,
        damage: (f64, f64, f64, f64),
        preserve: bool,
        draw_fn: F,
    ) -> bool
    where
        Self: WindowRenderer,
    {
        if !self.has_cached_frame {
            return false;
        }
        if preserve {
            self.painter.reset_damage_preserve(damage.0, damage.1, damage.2, damage.3);
        } else {
            self.painter.reset_damage(damage.0, damage.1, damage.2, damage.3);
        }
        draw_fn(&mut self.painter);

        let Some(ref mut surface) = self.surface else {
            return true;
        };
        let Ok(mut buffer) = surface.buffer_mut() else {
            return true;
        };
        let (rotation, _, _) = screen_transform();
        let prev_rotation = self.last_rotation;
        let (surf_w, _) = surface_size(self.width, self.height);
        let ix0 = (damage.0.floor() as i32).clamp(0, self.width as i32) as usize;
        let iy0 = (damage.1.floor() as i32).clamp(0, self.height as i32) as usize;
        let ix1 = (damage.2.ceil() as i32).clamp(0, self.width as i32) as usize;
        let iy1 = (damage.3.ceil() as i32).clamp(0, self.height as i32) as usize;

        if rotation == 0
            && rotation == prev_rotation
            && buffer.age() == 1
            && ix1 > ix0
            && iy1 > iy0
            && let Some(dw) = NonZeroU32::new((ix1 - ix0) as u32)
            && let Some(dh) = NonZeroU32::new((iy1 - iy0) as u32)
        {
            blit_rgba_to_bgr0_rect(
                self.painter.pixmap.data(),
                self.width as usize,
                &mut buffer,
                surf_w.get() as usize,
                ix0,
                iy0,
                ix1,
                iy1,
            );
            let rect = softbuffer::Rect {
                x: ix0 as u32,
                y: iy0 as u32,
                width: dw,
                height: dh,
            };
            self.last_rotation = rotation;
            let _ = buffer.present_with_damage(&[rect]);
        } else {
            blit_rgba_to_bgr0(
                self.painter.pixmap.data(),
                self.width as usize,
                self.height as usize,
                &mut buffer,
                surf_w.get() as usize,
                rotation,
            );
            self.last_rotation = rotation;
            let _ = buffer.present();
        }
        true
    }

    fn render_scroll_blit_y<F: FnOnce(&mut <Self as WindowRenderer>::ScenePainter<'_>)>(
        &mut self,
        band_top: u32,
        band_bot: u32,
        dy_px: i32,
        draw_fn: F,
    ) -> bool
    where
        Self: WindowRenderer,
    {
        if !self.has_cached_frame || self.width == 0 || self.height == 0 {
            return false;
        }
        let Some((strip_y0, strip_y1)) = self.painter.scroll_band_y(band_top, band_bot, dy_px)
        else {
            return false;
        };
        self.painter
            .reset_damage(0.0, strip_y0, self.width as f64, strip_y1);
        draw_fn(&mut self.painter);

        let Some(ref mut surface) = self.surface else {
            return true;
        };
        let Ok(mut buffer) = surface.buffer_mut() else {
            return true;
        };
        let (rotation, _, _) = screen_transform();
        let prev_rotation = self.last_rotation;
        let (surf_w, _) = surface_size(self.width, self.height);
        let top = band_top.min(self.height) as usize;
        let bot = band_bot.min(self.height) as usize;
        let sy0 = (strip_y0.floor() as i32).clamp(0, self.height as i32) as usize;
        let sy1 = (strip_y1.ceil() as i32).clamp(0, self.height as i32) as usize;

        if rotation == 0
            && rotation == prev_rotation
            && buffer.age() == 1
            && bot > top
            && let Some(dw) = NonZeroU32::new(self.width)
            && let Some(dh) = NonZeroU32::new((bot - top) as u32)
        {
            let stride = surf_w.get() as usize;
            let s = dy_px.unsigned_abs() as usize;
            if stride == self.width as usize && bot.saturating_mul(stride) <= buffer.len() {
                if dy_px > 0 {
                    buffer.copy_within((top + s) * stride..bot * stride, top * stride);
                } else {
                    buffer.copy_within(top * stride..(bot - s) * stride, (top + s) * stride);
                }
                if sy1 > sy0 {
                    blit_rgba_to_bgr0_rect(
                        self.painter.pixmap.data(),
                        self.width as usize,
                        &mut buffer,
                        stride,
                        0,
                        sy0,
                        self.width as usize,
                        sy1,
                    );
                }
            } else {
                blit_rgba_to_bgr0_rect(
                    self.painter.pixmap.data(),
                    self.width as usize,
                    &mut buffer,
                    stride,
                    0,
                    top,
                    self.width as usize,
                    bot,
                );
            }
            let rect = softbuffer::Rect {
                x: 0,
                y: top as u32,
                width: dw,
                height: dh,
            };
            self.last_rotation = rotation;
            let _ = buffer.present_with_damage(&[rect]);
        } else {
            blit_rgba_to_bgr0(
                self.painter.pixmap.data(),
                self.width as usize,
                self.height as usize,
                &mut buffer,
                surf_w.get() as usize,
                rotation,
            );
            self.last_rotation = rotation;
            let _ = buffer.present();
        }
        true
    }
}

impl WindowRenderer for TinySkiaWindowRenderer {
    type ScenePainter<'a> = TinySkiaPainter;

    /// Initialize the softbuffer surface for the given window.
    fn resume(&mut self, window: Arc<dyn WindowHandle>, width: u32, height: u32) {
        let (rotation, _, _) = screen_transform();
        self.width = width;
        self.height = height;
        self.last_rotation = rotation;
        self.has_cached_frame = false;
        self.painter.resize(width, height);

        let Ok(ctx) = softbuffer::Context::new(window.clone()) else {
            self.surface = None;
            self.context = None;
            return;
        };
        let Ok(mut surface) = softbuffer::Surface::new(&ctx, window) else {
            self.surface = None;
            self.context = None;
            return;
        };
        let (w, h) = surface_size(width, height);
        let _ = surface.resize(w, h);

        self.context = Some(ctx);
        self.surface = Some(surface);
    }

    /// Release the softbuffer surface and context.
    fn suspend(&mut self) {
        self.surface = None;
        self.context = None;
        self.has_cached_frame = false;
    }

    /// Returns `true` if the renderer has an active surface.
    fn is_active(&self) -> bool {
        self.surface.is_some()
    }

    /// Resize the framebuffer and surface to new dimensions (or rotation change).
    fn set_size(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        let (rotation, _, _) = screen_transform();
        if self.width == width && self.height == height && self.last_rotation == rotation {
            return;
        }
        self.width = width;
        self.height = height;
        self.last_rotation = rotation;
        self.has_cached_frame = false;
        self.painter.resize(width, height);

        if let Some(ref mut surface) = self.surface {
            let (w, h) = surface_size(width, height);
            let _ = surface.resize(w, h);
        }
    }

    /// Execute the draw callback on the painter, then present the result directly
    /// from the RGBA pixmap into the softbuffer surface (single-pass BGR0 swizzle).
    fn render<F: FnOnce(&mut Self::ScenePainter<'_>)>(&mut self, draw_fn: F) {
        self.painter.reset();
        draw_fn(&mut self.painter);

        let Some(ref mut surface) = self.surface else {
            return;
        };
        let Ok(mut buffer) = surface.buffer_mut() else {
            return;
        };

        let (rotation, _, _) = screen_transform();
        self.last_rotation = rotation;
        let (surf_w, _) = surface_size(self.width, self.height);
        blit_rgba_to_bgr0(
            self.painter.pixmap.data(),
            self.width as usize,
            self.height as usize,
            &mut buffer,
            surf_w.get() as usize,
            rotation,
        );
        self.has_cached_frame = true;

        let _ = buffer.present();
    }
}
}

#[cfg(feature = "window-renderer")]
pub use window_renderer::{CachedFramePresenter, TinySkiaWindowRenderer, set_screen_transform};

#[cfg(test)]
mod perf_fast_path_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn draw_image_masked_1to1_flip_y_and_premultiplied() {
        let mut painter = TinySkiaPainter::new(16, 16);
        // Clear to opaque dark blue background.
        painter.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            Color::from_rgba8(10, 20, 40, 255),
            None,
            &Rect::new(0.0, 0.0, 16.0, 16.0),
        );
        // Build a 16x16 bottom-up (OpenGL-style) premultiplied RGBA image:
        // row 0 (bottom in screen space) = opaque red (255,0,0,255),
        // row 15 (top in screen space) = 50% premul green (0,128,0,128),
        // middle rows = transparent (0,0,0,0).
        let mut rgba = vec![0u8; 16 * 16 * 4];
        for x in 0..16 {
            let b = x * 4;
            rgba[b..b + 4].copy_from_slice(&[255, 0, 0, 255]);
            let t = (15 * 16 + x) * 4;
            rgba[t..t + 4].copy_from_slice(&[0, 128, 0, 128]);
        }
        let img = peniko::ImageBrush {
            image: peniko::ImageData {
                data: peniko::Blob::new(Arc::new(rgba)),
                format: peniko::ImageFormat::Rgba8,
                width: 16,
                height: 16,
                alpha_type: peniko::ImageAlphaType::AlphaPremultiplied,
            },
            sampler: peniko::ImageSampler::default(),
        };
        // Push a rounded clip so `mask_data.is_some()` hits the masked 1:1 fast path!
        let rrect = kurbo::RoundedRect::new(0.0, 0.0, 16.0, 16.0, 4.0);
        painter.push_layer(peniko::Mix::Normal, 1.0, Affine::IDENTITY, &rrect);
        // Vertical flip matching `render.rs` `image.flip_y` transform.
        let flip = Affine::new([1.0, 0.0, 0.0, -1.0, 0.0, 16.0]);
        painter.draw_image(img.as_ref(), flip);
        painter.pop_layer();

        let px = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * 16 + x) * 4;
            let d = painter.pixmap.data();
            [d[i], d[i + 1], d[i + 2], d[i + 3]]
        };
        // Top-center (8, 0) comes from GL row 15 (premul 50% green over dark blue).
        let top = px(8, 0);
        assert!(top[1] > 130 && top[0] < 10 && top[3] == 255, "top premul green: {top:?}");
        // Bottom-center (8, 15) comes from GL row 0 (opaque red).
        assert_eq!(px(8, 15), [255, 0, 0, 255]);
        // Middle (8, 8) was transparent -> preserved dark blue background.
        assert_eq!(px(8, 8), [10, 20, 40, 255]);
        // Corner (0, 0) was outside the 4px rounded clip -> preserved dark blue background.
        assert_eq!(px(0, 0), [10, 20, 40, 255]);
    }

    #[test]
    fn inset_box_shadow_cache_matches_cold_and_warm_frames() {
        let mut painter = TinySkiaPainter::new(64, 64);
        let pad_clip = kurbo::RoundedRect::new(8.0, 8.0, 56.0, 56.0, 6.0).to_path(0.1);
        let hole = kurbo::RoundedRect::new(8.0, 10.0, 56.0, 56.0, 6.0).to_path(0.1);

        painter.draw_inset_box_shadow(
            Affine::IDENTITY,
            &pad_clip,
            Some(&hole),
            Color::from_rgba8(255, 255, 255, 180),
            0.0,
        );
        let cold = painter.pixmap.data().to_vec();
        assert!(cold.iter().any(|&b| b > 0), "inset highlight must paint top pixels");
        assert!(!painter.path_shadow_cache.is_empty(), "inset shadow should populate cache");

        // Second frame (warm cache hit) must match bit-for-bit.
        painter.pixmap.data_mut().fill(0);
        painter.draw_inset_box_shadow(
            Affine::IDENTITY,
            &pad_clip,
            Some(&hole),
            Color::from_rgba8(255, 255, 255, 180),
            0.0,
        );
        assert_eq!(painter.pixmap.data(), cold.as_slice());
    }

    #[test]
    fn prescaled_image_cache_two_hit_admission_matches_direct() {
        // 32x32 checkerboard source downscaled >2x to 8x8 (exercises box filter).
        let mut rgba = vec![0u8; 32 * 32 * 4];
        for y in 0..32 {
            for x in 0..32 {
                let i = (y * 32 + x) * 4;
                if (x + y) % 2 == 0 {
                    rgba[i..i + 4].copy_from_slice(&[240, 60, 20, 255]);
                } else {
                    rgba[i..i + 4].copy_from_slice(&[20, 80, 220, 255]);
                }
            }
        }
        let img = peniko::ImageBrush {
            image: peniko::ImageData {
                data: peniko::Blob::new(Arc::new(rgba)),
                format: peniko::ImageFormat::Rgba8,
                width: 32,
                height: 32,
                alpha_type: peniko::ImageAlphaType::Alpha,
            },
            sampler: peniko::ImageSampler {
                quality: peniko::ImageQuality::Medium,
                ..Default::default()
            },
        };
        let tf = Affine::new([0.25, 0.0, 0.0, 0.25, 4.0, 4.0]);

        let mut painter = TinySkiaPainter::new(24, 24);
        // 1st draw: seen once (not yet cached -> avoids caching one-shot/video frames).
        painter.draw_image(img.as_ref(), tf);
        assert!(painter.scaled_image_cache.is_empty());
        let first_frame = painter.pixmap.data().to_vec();

        // 2nd draw: admitted to cache and blitted via prescaled 1:1 path.
        painter.pixmap.data_mut().fill(0);
        painter.draw_image(img.as_ref(), tf);
        assert_eq!(painter.scaled_image_cache.len(), 1);
        let second_frame = painter.pixmap.data().to_vec();
        assert_eq!(second_frame, first_frame, "prescaled cache must match direct draw bit-for-bit");

        // 3rd draw at a scrolled position: cache HIT (still 1 entry) and identical pixels shifted.
        painter.pixmap.data_mut().fill(0);
        let scrolled = Affine::new([0.25, 0.0, 0.0, 0.25, 4.0, 10.0]);
        painter.draw_image(img.as_ref(), scrolled);
        assert_eq!(painter.scaled_image_cache.len(), 1);
        for y in 0..8 {
            let src_row = &first_frame[((4 + y) * 24 + 4) * 4..((4 + y) * 24 + 12) * 4];
            let dst_row = &painter.pixmap.data()[((10 + y) * 24 + 4) * 4..((10 + y) * 24 + 12) * 4];
            assert_eq!(dst_row, src_row);
        }
    }

    #[test]
    fn scroll_band_y_shifts_rows_without_touching_fixed_chrome() {
        let mut painter = TinySkiaPainter::new(8, 100);
        // Paint each row with its row index in R so we can verify exact shifts.
        let data = painter.pixmap.data_mut();
        for y in 0..100usize {
            for x in 0..8usize {
                let i = (y * 8 + x) * 4;
                data[i] = y as u8;
                data[i + 3] = 255;
            }
        }
        // Chrome occupies rows 0..20, scroll band is 20..100, scroll down by 10px.
        let strip = painter.scroll_band_y(20, 100, 10).expect("valid downward shift");
        assert!(strip.0 <= 90.0 && strip.1 == 100.0);
        // Chrome row 5 untouched; row 20 now holds old row 30.
        assert_eq!(painter.pixmap.data()[5 * 8 * 4], 5);
        assert_eq!(painter.pixmap.data()[20 * 8 * 4], 30);
        assert_eq!(painter.pixmap.data()[89 * 8 * 4], 99);

        // Scroll back up by 10px inside 20..100.
        let strip_up = painter.scroll_band_y(20, 100, -10).expect("valid upward shift");
        assert!(strip_up.0 == 20.0 && strip_up.1 >= 30.0);
        assert_eq!(painter.pixmap.data()[5 * 8 * 4], 5);
        assert_eq!(painter.pixmap.data()[30 * 8 * 4], 30);
    }
}
