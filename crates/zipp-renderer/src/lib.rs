//! Renderer for the Zipp browser engine.
//!
//! Paints a [`zipp_dom::BaseDocument`] by pushing [`anyrender`] drawing commands into
//! an impl [`anyrender::PaintScene`].
//!
//! The renderer walks the laid-out DOM tree and emits paint commands for backgrounds, borders,
//! text, images, SVGs, canvases, and sub-documents. It also handles clipping layers, opacity,
//! CSS transforms, and debug overlays.

#![allow(clippy::collapsible_if)]

mod color;
mod debug_overlay;
mod gradient;
mod kurbo_css;
mod layers;
mod render;
mod sizing;
mod text;
pub mod tinyskia;

use anyrender::PaintScene;
use zipp_dom::{BaseDocument, util::Color};
use render::DocumentPainter;

/// Paint a [`zipp_dom::BaseDocument`] by pushing drawing commands into
/// an impl [`anyrender::PaintScene`].
///
/// This function assumes that the styles and layout in the [`BaseDocument`] are already
/// resolved. Please ensure that this is the case before trying to paint.
///
/// The implementation of [`PaintScene`] is responsible for handling the commands that are pushed into it.
/// Generally this will involve executing them to draw a rasterized image/texture. But in some cases it may choose to
/// transform them to a vector format (e.g. SVG/PDF) or serialize them in raw form for later use.
pub fn paint_scene(
    scene: &mut (impl PaintScene + crate::tinyskia::BlurLayer),
    dom: &BaseDocument,
    scale: f64,
    width: u32,
    height: u32,
    x_offset: u32,
    y_offset: u32,
) {
    let generator =
        DocumentPainter::new(dom, scale, width, height, x_offset as f64, y_offset as f64);
    generator.paint_scene(scene);
}

/// Damage classification for partial-frame `<canvas>` repaints.
#[derive(Clone, Copy, Debug)]
pub enum CanvasDamage {
    /// Fall back to a full repaint (transforms, opacity, filters, or oversized area).
    Full,
    /// All dirty canvases are scrolled outside the viewport; cached framebuffer is current.
    Offscreen,
    /// Dirty canvases have transparent pixels; clear & repaint only the bounded rect.
    Rect(f64, f64, f64, f64),
    /// Dirty canvases are opaque; preserve pixels and repaint from the first dirty node onward.
    OpaqueRect(f64, f64, f64, f64),
}

/// Compute the minimal device-pixel damage region for a set of updated `<canvas>` nodes.
pub fn compute_canvas_damage(
    dom: &BaseDocument,
    dirty_nodes: &[usize],
    scale: f64,
    width: u32,
    height: u32,
    x_offset: u32,
    y_offset: u32,
) -> CanvasDamage {
    use style::Zero;
    if dirty_nodes.is_empty() {
        return CanvasDamage::Offscreen;
    }
    let fw = width as f64;
    let fh = height as f64;
    let scroll = dom.viewport_scroll();
    let mut x0 = f64::INFINITY;
    let mut y0 = f64::INFINITY;
    let mut x1 = f64::NEG_INFINITY;
    let mut y1 = f64::NEG_INFINITY;
    // Only allow `OpaqueRect` (preserve-background skip-until repaint) for a single
    // dirty canvas so elements between two canvases are never double-blended.
    let mut allow_opaque = dirty_nodes.len() == 1;

    let root_id = dom.try_root_element().map(|r| r.id);
    for &node_id in dirty_nodes {
        let Some(node) = dom.get_node(node_id) else {
            return CanvasDamage::Full;
        };
        // Walk the layout parent chain (handles AnonymousBlock / reparented elements).
        let mut cur = Some(node_id);
        while let Some(cid) = cur {
            let Some(n) = dom.get_node(cid) else {
                break;
            };
            if root_id.is_some_and(|rid| n.is_viewport_fixed(rid)) {
                return CanvasDamage::Full;
            }
            if n.layout_parent.get() != n.parent {
                allow_opaque = false;
            }
            if let Some(st) = n.primary_styles() {
                let eff = st.get_effects();
                let box_s = st.get_box();
                let svg_s = st.get_svg();
                let has_mask = svg_s
                    .mask_image
                    .0
                    .iter()
                    .any(|img| !matches!(img, style::values::generics::image::GenericImage::None));
                let has_clip_path = !matches!(
                    svg_s.clip_path,
                    style::values::computed::basic_shape::ClipPath::None
                );
                let one_axis_overflow = (box_s.overflow_x != style::computed_values::overflow_x::T::Visible)
                    != (box_s.overflow_y != style::computed_values::overflow_y::T::Visible);
                if zipp_dom::has_2d_transform(box_s)
                    || eff.opacity < 1.0
                    || !eff.filter.0.is_empty()
                    || eff.mix_blend_mode != style::computed_values::mix_blend_mode::T::Normal
                    || has_mask
                    || matches!(st.clone_position(), style::computed_values::position::T::Sticky)
                    || (cid != node_id && (has_clip_path || one_axis_overflow))
                {
                    return CanvasDamage::Full;
                }
                if allow_opaque {
                    let pos = st.get_position();
                    if !matches!(pos.z_index, style::values::computed::ZIndex::Auto) {
                        allow_opaque = false;
                    }
                    let border = st.get_border();
                    let has_radius = !border.border_top_left_radius.0.width.0.is_zero()
                        || !border.border_top_right_radius.0.width.0.is_zero()
                        || !border.border_bottom_left_radius.0.width.0.is_zero()
                        || !border.border_bottom_right_radius.0.width.0.is_zero();
                    if has_radius {
                        allow_opaque = false;
                    }
                    if cid == node_id {
                        let outline = st.get_outline();
                        if !eff.box_shadow.0.is_empty()
                            || outline.outline_width.0.to_f32_px() > 0.0
                            || !matches!(
                                pos.object_fit,
                                style::computed_values::object_fit::T::Fill
                            )
                            || has_clip_path
                        {
                            allow_opaque = false;
                        }
                    }
                }
            }
            cur = n.layout_parent.get().or(n.parent);
        }
        if allow_opaque {
            let l = &node.final_layout;
            if l.border.left > 0.0
                || l.border.right > 0.0
                || l.border.top > 0.0
                || l.border.bottom > 0.0
                || l.padding.left > 0.0
                || l.padding.right > 0.0
                || l.padding.top > 0.0
                || l.padding.bottom > 0.0
            {
                allow_opaque = false;
            }
        }
        if allow_opaque {
            let is_opaque = node
                .element_data()
                .and_then(|e| e.raster_image_data())
                .map(|img| {
                    if img.is_opaque {
                        return true;
                    }
                    let bytes: &[u8] = img.data.as_ref();
                    if bytes.len() < 4 {
                        return false;
                    }
                    // Reject transparent canvases in O(1) via 5-point corner+center
                    // probe before falling back to a full alpha scan.
                    let n_px = bytes.len() / 4;
                    let w = (img.width as usize).max(1);
                    let probes = [
                        0,
                        w.saturating_sub(1),
                        n_px / 2,
                        n_px.saturating_sub(w),
                        n_px - 1,
                    ];
                    if !probes.iter().all(|&p| bytes.get(p * 4 + 3) == Some(&255)) {
                        return false;
                    }
                    bytes.chunks_exact(4).all(|px| px[3] == 255)
                })
                .unwrap_or(false);
            if !is_opaque {
                allow_opaque = false;
            }
        }
        let at = node.absolute_position(0.0, 0.0);
        let lx = at.x as f64 - scroll.x + x_offset as f64;
        let ly = at.y as f64 - scroll.y + y_offset as f64;
        let lw = node.final_layout.size.width as f64;
        let lh = node.final_layout.size.height as f64;
        if lw <= 0.0 || lh <= 0.0 {
            continue;
        }
        // On fractional HiDPI coordinates (e.g. 1.25x / 1.5x), shrinking OpaqueRect
        // inward via `.ceil()`/`.floor()` would leave a 1px frozen ring; fall back to
        // full-coverage `CanvasDamage::Rect` when device edges are not integer-aligned.
        let dev_x0 = lx * scale;
        let dev_y0 = ly * scale;
        let dev_x1 = (lx + lw) * scale;
        let dev_y1 = (ly + lh) * scale;
        let integer_aligned = (dev_x0 - dev_x0.round()).abs() < 1e-3
            && (dev_y0 - dev_y0.round()).abs() < 1e-3
            && (dev_x1 - dev_x1.round()).abs() < 1e-3
            && (dev_y1 - dev_y1.round()).abs() < 1e-3;
        if allow_opaque && !integer_aligned {
            allow_opaque = false;
        }
        if allow_opaque {
            x0 = x0.min(dev_x0.round());
            y0 = y0.min(dev_y0.round());
            x1 = x1.max(dev_x1.round());
            y1 = y1.max(dev_y1.round());
        } else {
            x0 = x0.min(dev_x0 - 2.0);
            y0 = y0.min(dev_y0 - 2.0);
            x1 = x1.max(dev_x1 + 2.0);
            y1 = y1.max(dev_y1 + 2.0);
        }
    }

    if !x0.is_finite() || !y0.is_finite() {
        return CanvasDamage::Offscreen;
    }
    let cx0 = x0.clamp(0.0, fw);
    let cy0 = y0.clamp(0.0, fh);
    let cx1 = x1.clamp(0.0, fw);
    let cy1 = y1.clamp(0.0, fh);
    if cx1 <= cx0 || cy1 <= cy0 {
        return CanvasDamage::Offscreen;
    }
    if allow_opaque {
        CanvasDamage::OpaqueRect(cx0, cy0, cx1, cy1)
    } else {
        CanvasDamage::Rect(cx0, cy0, cx1, cy1)
    }
}

/// Determine whether a pure vertical viewport scroll can safely shift pixels in
/// a contiguous full-width band `[band_top..band_bot]` (in device pixels) and
/// repaint only the newly exposed strip.
///
/// Returns `Some((band_top, band_bot))` when every visible viewport-fixed element
/// is a simple full-width opaque edge-anchored bar (such as browser chrome at the
/// top or a full-width fixed footer) and no sticky element, `backdrop-filter`, or
/// `background-attachment: fixed` layer would be corrupted by shifting pixels.
pub fn compute_scroll_blit_band(
    dom: &BaseDocument,
    scale: f64,
    width: u32,
    height: u32,
    x_offset: u32,
    y_offset: u32,
) -> Option<(u32, u32)> {
    if x_offset != 0
        || y_offset != 0
        || width == 0
        || height < 128
        || !scale.is_finite()
        || scale <= 0.0
    {
        return None;
    }
    let root_id = dom.try_root_element()?.id;
    let w_i = width as i32;
    let h_i = height as i32;
    let mut fixed_bars: Vec<(i32, i32)> = Vec::new();

    for (node_id, node) in dom.tree().iter() {
        if !node.flags.is_in_document() || !node.is_element() {
            continue;
        }
        let Some(st) = node.primary_styles() else {
            continue;
        };
        if st.clone_display().is_none() {
            continue;
        }
        let pos = st.clone_position();
        if matches!(pos, style::computed_values::position::T::Sticky) {
            return None;
        }
        let eff = st.get_effects();
        if !eff.backdrop_filter.0.is_empty() {
            return None;
        }
        let bg = st.get_background();
        if bg.background_attachment.0.iter().any(|a| {
            matches!(
                a,
                style::computed_values::background_attachment::single_value::T::Fixed
            )
        }) {
            return None;
        }
        if node_id != root_id && node.is_viewport_fixed(root_id) {
            let box_s = st.get_box();
            if eff.opacity < 1.0
                || !eff.box_shadow.0.is_empty()
                || !eff.filter.0.is_empty()
                || eff.mix_blend_mode != style::computed_values::mix_blend_mode::T::Normal
                || zipp_dom::has_2d_transform(box_s)
            {
                return None;
            }
            let layout = &node.final_layout;
            let raw_h = if box_s.overflow_y == style::computed_values::overflow_y::T::Visible {
                layout.size.height.max(layout.content_size.height)
            } else {
                layout.size.height
            };
            if layout.size.width <= 0.0 || raw_h <= 0.0 {
                continue;
            }
            let fx0 = (layout.location.x as f64 * scale).floor() as i32;
            let fx1 = ((layout.location.x as f64 + layout.size.width as f64) * scale).ceil() as i32;
            let fy0 = (layout.location.y as f64 * scale).floor() as i32;
            let fy1 = ((layout.location.y as f64 + raw_h as f64) * scale).ceil() as i32;
            if fy1 <= 0 || fy0 >= h_i || fx1 <= 0 || fx0 >= w_i {
                continue;
            }
            // Only full-width opaque fixed bars can cleanly partition the viewport vertically.
            if fx0 > 0 || fx1 < w_i {
                return None;
            }
            let is_browser_chrome = node
                .element_data()
                .and_then(|e| e.id.as_deref())
                .is_some_and(|id| id == "__zipp_chrome" || id == "__zipp_console");
            if !is_browser_chrome {
                let cur_color = st.clone_color();
                let bg_alpha = st
                    .clone_background_color()
                    .resolve_to_absolute(&cur_color)
                    .alpha;
                if bg_alpha < 0.999 {
                    return None;
                }
            }
            fixed_bars.push((fy0.max(0), fy1.min(h_i)));
        }
    }

    let mut band_top: i32 = 0;
    let mut band_bot: i32 = h_i;
    let mut remaining = fixed_bars;
    loop {
        let mut progressed = false;
        let mut next = Vec::new();
        for (fy0, fy1) in remaining {
            if fy0 <= band_top && fy1 <= h_i / 2 {
                if fy1 > band_top {
                    band_top = fy1;
                    progressed = true;
                }
            } else if fy1 >= band_bot && fy0 >= h_i / 2 {
                if fy0 < band_bot {
                    band_bot = fy0;
                    progressed = true;
                }
            } else {
                next.push((fy0, fy1));
            }
        }
        remaining = next;
        if !progressed {
            break;
        }
    }
    if !remaining.is_empty() || band_bot - band_top < 128 {
        return None;
    }
    Some((band_top as u32, band_bot as u32))
}

/// Partial-scene repaint starting from `target_nodes` (such as updated opaque `<canvas>`
/// elements): skips all painting prior to the first target node while preserving ancestor
/// clips/scroll offsets, then paints the target nodes and any subsequent overlays normally.
#[allow(clippy::too_many_arguments)]
pub fn paint_scene_from_nodes(
    scene: &mut (impl PaintScene + crate::tinyskia::BlurLayer),
    dom: &BaseDocument,
    scale: f64,
    width: u32,
    height: u32,
    x_offset: u32,
    y_offset: u32,
    target_nodes: &[usize],
) {
    let mut generator =
        DocumentPainter::new(dom, scale, width, height, x_offset as f64, y_offset as f64);
    generator.set_skip_until_nodes(target_nodes);
    generator.paint_scene(scene);
}

const SELECTION_COLOR: Color = Color::from_rgba8(51, 144, 255, 110);

/// Quick heuristic check for whether raw bytes may contain an SVG document.
#[cfg(feature = "svg")]
fn looks_like_svg(bytes: &[u8]) -> bool {
    let trimmed = bytes
        .strip_prefix(&[0xEF, 0xBB, 0xBF])
        .unwrap_or(bytes);
    let trimmed = match trimmed.iter().position(|b| !b.is_ascii_whitespace()) {
        Some(i) => &trimmed[i..],
        None => return false,
    };
    if !trimmed.starts_with(b"<") {
        return false;
    }
    let head = &trimmed[..trimmed.len().min(512)];
    head.windows(4).any(|w| w.eq_ignore_ascii_case(b"<svg"))
}

/// Intrinsic pixel size `(width, height)` of an SVG document, if `bytes` is valid SVG.
#[cfg(feature = "svg")]
pub fn svg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if !looks_like_svg(bytes) {
        return None;
    }
    let tree = zipp_dom::util::parse_svg(bytes).ok()?;
    let size = tree.size();
    let w = size.width().ceil().clamp(1.0, 4096.0) as u32;
    let h = size.height().ceil().clamp(1.0, 4096.0) as u32;
    Some((w, h))
}

/// Rasterize an SVG document into a premultiplied RGBA [`tiny_skia::Pixmap`].
#[cfg(feature = "svg")]
pub fn rasterize_svg(bytes: &[u8]) -> Option<tiny_skia::Pixmap> {
    if !looks_like_svg(bytes) {
        return None;
    }
    let tree = zipp_dom::util::parse_svg(bytes).ok()?;
    let size = tree.size();
    let w = size.width().ceil().clamp(1.0, 4096.0) as u32;
    let h = size.height().ceil().clamp(1.0, 4096.0) as u32;
    let mut painter = crate::tinyskia::TinySkiaPainter::new(w, h);
    let sx = w as f64 / f64::from(size.width().max(1.0));
    let sy = h as f64 / f64::from(size.height().max(1.0));
    anyrender_svg::render_svg_tree(&mut painter, &tree, kurbo::Affine::scale_non_uniform(sx, sy));
    Some(painter.pixmap)
}

#[cfg(all(test, feature = "svg"))]
mod tests {
    use super::{rasterize_svg, svg_size};

    #[test]
    fn svg_size_and_rasterize_handle_valid_svg_and_reject_non_svg() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="12" viewBox="0 0 16 12"><rect width="16" height="12" fill="#336699"/></svg>"##;
        assert_eq!(svg_size(svg), Some((16, 12)));
        let pixmap = rasterize_svg(svg).expect("should rasterize valid svg");
        assert_eq!((pixmap.width(), pixmap.height()), (16, 12));
        // Center pixel should be opaque #336699.
        let p = pixmap.pixel(8, 6).unwrap();
        assert_eq!((p.red(), p.green(), p.blue(), p.alpha()), (0x33, 0x66, 0x99, 0xff));

        let png_sig = b"\x89PNG\r\n\x1a\nnot-an-svg";
        assert_eq!(svg_size(png_sig), None);
        assert!(rasterize_svg(png_sig).is_none());
    }

    #[test]
    fn css_visual_parity_renders_padding_box_clip_filters_conic_clippath_blend_mask_svg() {
        use crate::tinyskia::TinySkiaPainter;
        use anyrender::PaintScene as _;
        use zipp_dom::{DocumentConfig, html_parser::HtmlDocument, traits_src::shell::Viewport};

        let html = r##"<!doctype html><html><body style="margin:0;background:#ffffff">
            <!-- 1. 16:9 padding-top wrapper with height:0 + overflow:hidden (previously culled!) -->
            <div style="position:absolute;left:0;top:0;width:80px;height:0;padding-top:50px;overflow:hidden">
                <div style="position:absolute;inset:0;background:#ff0000"></div>
            </div>
            <!-- 2. visibility:hidden parent with visibility:visible child -->
            <div style="position:absolute;left:100px;top:0;width:40px;height:40px;visibility:hidden;background:#ff0000">
                <div style="width:20px;height:20px;visibility:visible;background:#00ff00"></div>
            </div>
            <!-- 3. filter: invert(1) turns black into white and red into cyan -->
            <div style="position:absolute;left:160px;top:0;width:40px;height:40px;background:#ff0000;filter:invert(1)"></div>
            <!-- 4. clip-path: circle(50%) clips corners to white background -->
            <div style="position:absolute;left:220px;top:0;width:40px;height:40px;background:#0000ff;clip-path:circle(50%)"></div>
            <!-- 5. conic-gradient(red 0deg 180deg, blue 180deg 360deg): right=red, left=blue -->
            <div style="position:absolute;left:0;top:60px;width:60px;height:60px;background:conic-gradient(#ff0000 0deg 180deg, #0000ff 180deg 360deg)"></div>
            <!-- 6. mix-blend-mode: multiply of cyan over yellow = green -->
            <div style="position:absolute;left:80px;top:60px;width:40px;height:40px;background:#ffff00">
                <div style="width:40px;height:40px;background:#00ffff;mix-blend-mode:multiply"></div>
            </div>
            <!-- 7. mask-image: linear-gradient(to right, transparent, black) hides left edge, shows right -->
            <div style="position:absolute;left:140px;top:60px;width:60px;height:40px;background:#000000;mask-image:linear-gradient(to right, transparent, #000000)"></div>
            <!-- 8. SVG sprite <use href="#dot"> + ancestor fill:currentcolor -->
            <svg style="display:none"><defs><symbol id="dot" viewBox="0 0 20 20"><rect width="20" height="20"/></symbol></defs></svg>
            <div style="position:absolute;left:220px;top:60px;width:40px;height:40px;color:#0080ff;fill:currentcolor">
                <svg width="40" height="40" viewBox="0 0 20 20"><use href="#dot" width="20" height="20"/></svg>
            </div>
        </body></html>"##;

        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport::new(300, 140, 1.0, Default::default())),
                ..Default::default()
            },
        );
        doc.resolve(0.0);

        let mut painter = TinySkiaPainter::new(300, 140);
        painter.reset();
        super::paint_scene(&mut painter, &doc, 1.0, 300, 140, 0, 0);
        let pm = &painter.pixmap;

        // 1. 16:9 padding-top box must paint red at (40, 25).
        let p1 = pm.pixel(40, 25).unwrap();
        assert_eq!((p1.red(), p1.green(), p1.blue()), (255, 0, 0), "height:0 padding-top overflow:hidden box must paint");

        // 2. visibility:visible child inside visibility:hidden parent paints green; parent stays white.
        let p2_child = pm.pixel(110, 10).unwrap();
        let p2_parent = pm.pixel(130, 30).unwrap();
        assert_eq!((p2_child.red(), p2_child.green(), p2_child.blue()), (0, 255, 0), "visible child inside hidden parent must paint");
        assert_eq!((p2_parent.red(), p2_parent.green(), p2_parent.blue()), (255, 255, 255), "hidden parent background must not paint");

        // 3. filter: invert(1) on red -> cyan (0, 255, 255).
        let p3 = pm.pixel(180, 20).unwrap();
        assert_eq!((p3.red(), p3.green(), p3.blue()), (0, 255, 255), "filter: invert(1) on red should yield cyan");

        // 4. clip-path: circle(50%): center is blue, corner (221, 1) is clipped to white.
        let p4_center = pm.pixel(240, 20).unwrap();
        let p4_corner = pm.pixel(221, 1).unwrap();
        assert_eq!((p4_center.red(), p4_center.green(), p4_center.blue()), (0, 0, 255), "clip-path circle center must be blue");
        assert_eq!((p4_corner.red(), p4_corner.green(), p4_corner.blue()), (255, 255, 255), "clip-path circle corner must be clipped");

        // 5. conic-gradient: right half (45, 90) = red, left half (15, 90) = blue.
        let p5_r = pm.pixel(45, 90).unwrap();
        let p5_l = pm.pixel(15, 90).unwrap();
        assert_eq!((p5_r.red(), p5_r.green(), p5_r.blue()), (255, 0, 0), "conic-gradient right half should be red");
        assert_eq!((p5_l.red(), p5_l.green(), p5_l.blue()), (0, 0, 255), "conic-gradient left half should be blue");

        // 6. mix-blend-mode: multiply of cyan over yellow = green (0, 255, 0).
        let p6 = pm.pixel(100, 80).unwrap();
        assert_eq!((p6.red(), p6.green(), p6.blue()), (0, 255, 0), "mix-blend-mode:multiply cyan*yellow should yield green");

        // 7. mask-image linear-gradient: left edge near white, right edge near black.
        let p7_l = pm.pixel(141, 80).unwrap();
        let p7_r = pm.pixel(198, 80).unwrap();
        assert!(p7_l.red() > 230 && p7_r.red() < 25, "mask-image gradient should fade from transparent ({}) to opaque ({})", p7_l.red(), p7_r.red());

        // 8. SVG <use href="#dot"> with inherited fill:currentcolor -> #0080ff.
        let p8 = pm.pixel(240, 80).unwrap();
        assert_eq!((p8.red(), p8.green(), p8.blue()), (0, 0x80, 0xff), "inline SVG <use> + ancestor fill:currentcolor should render #0080ff");
    }

    #[test]
    fn round2_css_selectors_layout_and_paint_parity() {
        use crate::tinyskia::TinySkiaPainter;
        use anyrender::PaintScene as _;
        use zipp_dom::{DocumentConfig, html_parser::HtmlDocument, traits_src::shell::Viewport};

        let html = r##"<!doctype html><html><head>
            <style>
                * { box-sizing: border-box; }
                body { margin: 0; background: #ffffff; }
                /* 1. :has() selector */
                .card { position: absolute; left: 0; top: 0; width: 40px; height: 40px; background: #ff0000; }
                .card:has(.flag) { background: #00cc00; }
                /* 2. :nth-child(An+B of S) */
                .list-wrap { position: absolute; left: 50px; top: 0; width: 40px; height: 40px; }
                .list-wrap div { width: 40px; height: 12px; background: #cccccc; }
                .list-wrap div:nth-child(2 of .item) { background: #0000ff; }
                /* 3. flex margin:auto + justify-content:space-between must NOT double-shift */
                .flex-row { position: absolute; left: 100px; top: 0; width: 100px; height: 40px; display: flex; justify-content: space-between; background: #eeeeee; }
                .flex-auto { width: 20px; height: 40px; margin-left: auto; background: #ff00ff; }
                /* 4. abspos left:0; right:0; margin:auto with width >= 50% (previously stuck at x=0!) */
                .abs-host { position: absolute; left: 210px; top: 0; width: 100px; height: 40px; background: #eeeeee; }
                .abs-center { position: absolute; left: 0; right: 0; top: 0; height: 40px; width: 60px; margin: auto; background: #00aa88; }
                /* 5. display: flow-root BFC contains float height */
                .bfc-wrap { position: absolute; left: 0; top: 50px; width: 60px; display: flow-root; background: #ffaa00; }
                .bfc-float { float: left; width: 20px; height: 40px; background: #222222; }
                /* 6. table border-collapse with colspan must NOT draw vertical line through merged header */
                table.t { position: absolute; left: 70px; top: 50px; width: 80px; border-collapse: collapse; background: #ffffff; }
                table.t td { height: 20px; padding: 0; border: 2px solid #000000; background: #ffffcc; }
                /* 7. magic-corner linear-gradient(to top right) on 120x30 wide box */
                .grad-corner { position: absolute; left: 160px; top: 50px; width: 120px; height: 30px; background: linear-gradient(to top right, #ff0000, #0000ff); }
                /* 8. mask-mode: luminance (black half masks out, white half shows through) */
                .lum-mask { position: absolute; left: 0; top: 100px; width: 60px; height: 30px; background: #00cc44; mask-image: linear-gradient(to right, #000000 0% 50%, #ffffff 50% 100%); mask-mode: luminance; }
                /* 9. appearance: none suppresses native checkbox box */
                .bare-chk { position: absolute; left: 70px; top: 100px; width: 24px; height: 24px; margin: 0; padding: 0; border: 0; appearance: none; background: #cc00cc; }
                /* 10. inset box-shadow with sharp corners & non-zero blur */
                .inset-box { position: absolute; left: 110px; top: 100px; width: 50px; height: 30px; background: #ffffff; box-shadow: inset 0 0 0 4px #ff0000; }
                /* 11. -webkit-line-clamp clamps 4-line text block height */
                .clamp-box { position: absolute; left: 170px; top: 100px; width: 60px; font-size: 10px; line-height: 10px; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; overflow: hidden; }
            </style>
            <style media="print">
                /* Must NOT apply to screen viewport! */
                .card:has(.flag) { background: #111111 !important; }
            </style>
        </head><body>
            <div class="card"><span class="flag"></span></div>
            <div class="list-wrap"><div class="skip"></div><div class="item"></div><div class="item"></div></div>
            <div class="flex-row"><div class="flex-auto"></div></div>
            <div class="abs-host"><div class="abs-center"></div></div>
            <div class="bfc-wrap"><div class="bfc-float"></div></div>
            <table class="t">
                <tr><td colspan="2"></td></tr>
                <tr><td></td><td></td></tr>
            </table>
            <div class="grad-corner"></div>
            <div class="lum-mask"></div>
            <input type="checkbox" checked class="bare-chk">
            <div class="inset-box"></div>
            <div class="clamp-box">one two three four five six seven eight nine ten eleven twelve</div>
        </body></html>"##;

        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport::new(320, 150, 1.0, Default::default())),
                ..Default::default()
            },
        );
        doc.resolve(0.0);

        let mut painter = TinySkiaPainter::new(320, 150);
        painter.reset();
        super::paint_scene(&mut painter, &doc, 1.0, 320, 150, 0, 0);
        let pm = &painter.pixmap;

        // 1. :has(.flag) matched AND @media print was ignored -> green #00cc00 at (20, 20).
        let p1 = pm.pixel(20, 20).unwrap();
        assert_eq!((p1.red(), p1.green(), p1.blue()), (0, 0xcc, 0), ":has() should match and media='print' must not apply");

        // 2. :nth-child(2 of .item) matched the 3rd div (y=24..36), 2nd div (y=12..24) stays gray.
        let p2_first_item = pm.pixel(65, 18).unwrap();
        let p2_second_item = pm.pixel(65, 30).unwrap();
        assert_eq!((p2_first_item.red(), p2_first_item.green(), p2_first_item.blue()), (0xcc, 0xcc, 0xcc));
        assert_eq!((p2_second_item.red(), p2_second_item.green(), p2_second_item.blue()), (0, 0, 0xff), ":nth-child(2 of .item) should match 2nd .item");

        // 3. flex margin-left:auto pushes 20px child to right edge of 100px box -> x=180..200 is magenta, x=110 is gray.
        let p3_left = pm.pixel(110, 20).unwrap();
        let p3_right = pm.pixel(190, 20).unwrap();
        assert_eq!((p3_left.red(), p3_left.green(), p3_left.blue()), (0xee, 0xee, 0xee));
        assert_eq!((p3_right.red(), p3_right.green(), p3_right.blue()), (0xff, 0, 0xff), "flex margin-left:auto must align to right edge without double shift");

        // 4. abspos width:60px inside 100px host with left:0;right:0;margin:auto -> x=230..290 (centered at 260, margins at 215 & 305).
        let p4_margin = pm.pixel(215, 20).unwrap();
        let p4_center = pm.pixel(260, 20).unwrap();
        let p4_right_margin = pm.pixel(305, 20).unwrap();
        assert_eq!((p4_margin.red(), p4_margin.green(), p4_margin.blue()), (0xee, 0xee, 0xee), "abspos >=50% width should leave left margin");
        assert_eq!((p4_center.red(), p4_center.green(), p4_center.blue()), (0, 0xaa, 0x88), "abspos >=50% width should be centered");
        assert_eq!((p4_right_margin.red(), p4_right_margin.green(), p4_right_margin.blue()), (0xee, 0xee, 0xee), "abspos >=50% width should leave right margin");

        // 5. display:flow-root contains its 40px float -> orange background visible at (45, 75).
        let p5 = pm.pixel(45, 75).unwrap();
        assert_eq!((p5.red(), p5.green(), p5.blue()), (0xff, 0xaa, 0), "display:flow-root BFC must expand to contain float");

        // 6. Table colspan="2" top row center (x=110, y=60) must be cell bg #ffffcc (NO black vertical border cutting through it!),
        //    while row 2 center divider (x=110, y=80) MUST be black border #000000.
        let p6_merged = pm.pixel(110, 60).unwrap();
        let p6_split = pm.pixel(110, 80).unwrap();
        assert_eq!((p6_merged.red(), p6_merged.green(), p6_merged.blue()), (0xff, 0xff, 0xcc), "colspan cell must not have interior vertical border");
        assert_eq!((p6_split.red(), p6_split.green(), p6_split.blue()), (0, 0, 0), "second row must have collapsed center border");

        // 7. Magic-corner linear-gradient(to top right): bottom-left (162, 78) is reddish, top-right (278, 52) is bluish,
        //    and top-left (162, 52) is mid-blend (~purple, NOT pure red/blue).
        let p7_bl = pm.pixel(162, 78).unwrap();
        let p7_tr = pm.pixel(278, 52).unwrap();
        let p7_tl = pm.pixel(162, 52).unwrap();
        assert!(p7_bl.red() > 220 && p7_bl.blue() < 40, "gradient bottom-left should be red: {:?}", p7_bl);
        assert!(p7_tr.blue() > 220 && p7_tr.red() < 40, "gradient top-right should be blue: {:?}", p7_tr);
        assert!(p7_tl.red() > 80 && p7_tl.blue() > 80, "magic-corner top-left should be midpoint blend: {:?}", p7_tl);

        // 8. mask-mode: luminance -> left half (15, 115) masked out to white, right half (45, 115) shows green #00cc44.
        let p8_l = pm.pixel(15, 115).unwrap();
        let p8_r = pm.pixel(45, 115).unwrap();
        assert_eq!((p8_l.red(), p8_l.green(), p8_l.blue()), (255, 255, 255), "luminance mask black half must hide element");
        assert_eq!((p8_r.red(), p8_r.green(), p8_r.blue()), (0, 0xcc, 0x44), "luminance mask white half must reveal element");

        // 9. appearance: none checkbox keeps pure author background #cc00cc at center (82, 112) with no white checkmark.
        let p9 = pm.pixel(82, 112).unwrap();
        assert_eq!((p9.red(), p9.green(), p9.blue()), (0xcc, 0, 0xcc), "appearance:none checkbox must not draw native checkmark");

        // 10. inset box-shadow 4px spread red: edge (112, 115) is red, center (135, 115) stays white.
        let p10_edge = pm.pixel(112, 115).unwrap();
        let p10_center = pm.pixel(135, 115).unwrap();
        assert_eq!((p10_edge.red(), p10_edge.green(), p10_edge.blue()), (255, 0, 0), "inset box-shadow edge must be red");
        assert_eq!((p10_center.red(), p10_center.green(), p10_center.blue()), (255, 255, 255), "inset box-shadow center must be white");

        // 11. -webkit-line-clamp: 2 with 10px line-height must clamp layout height to <= 22px (not 40+ px).
        let clamp_node = doc
            .query_selector(".clamp-box")
            .expect("query_selector")
            .expect(".clamp-box node");
        let clamp_h = doc.get_node(clamp_node).unwrap().final_layout.size.height;
        assert!(clamp_h <= 24.0, "-webkit-line-clamp:2 should clamp height to ~20px, got {}", clamp_h);
    }

    #[test]
    fn round5_canvas_bg_propagation_and_hidden_placeholder_and_mask() {
        use crate::tinyskia::TinySkiaPainter;
        use anyrender::PaintScene as _;
        use zipp_dom::{DocumentConfig, html_parser::HtmlDocument, traits_src::shell::Viewport};

        let html = r##"<!doctype html><html><head>
            <style>
                body {
                    margin: 0;
                    height: 60px;
                    background: linear-gradient(180deg, #ff0000 0%, #0000ff 100%);
                }
                input.hidden-ph {
                    position: absolute; left: 10px; top: 10px; width: 120px; height: 28px;
                    padding: 0; border: 0; background: #ffffff; color: #000000;
                }
                input.hidden-ph::placeholder { opacity: 0; }
            </style>
        </head><body>
            <input class="hidden-ph" type="text" placeholder="MUST BE INVISIBLE">
        </body></html>"##;

        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport::new(200, 160, 1.0, Default::default())),
                ..Default::default()
            },
        );
        doc.resolve(0.0);

        let mut painter = TinySkiaPainter::new(200, 160);
        painter.reset();
        super::paint_scene(&mut painter, &doc, 1.0, 200, 160, 0, 0);
        let pm = &painter.pixmap;

        // 1. CSS Backgrounds Level 3 §2.11.2: `<body>`'s gradient propagates to the full
        //    160px viewport canvas even though `<body>` is only 60px tall -> bottom (100, 150)
        //    must be deep blue, NOT unstyled white!
        let bottom_px = pm.pixel(100, 150).unwrap();
        assert!(
            bottom_px.blue() > 210 && bottom_px.red() < 40,
            "propagated body gradient must fill full viewport below body (got {:?})",
            bottom_px
        );

        // 2. `input::placeholder { opacity: 0 }` must hide the placeholder completely:
        //    every pixel inside the white 120x28 input box stays pure #ffffff.
        for y in 12..36 {
            for x in 12..128 {
                let p = pm.pixel(x, y).unwrap();
                assert_eq!(
                    (p.red(), p.green(), p.blue()),
                    (255, 255, 255),
                    "opacity:0 placeholder must not draw text at ({x},{y}): got {:?}",
                    p
                );
            }
        }
    }

    #[test]
    fn audit_regression_meter_nan_utf8_color_wavy_cap_and_radial_outside_center() {
        use crate::tinyskia::TinySkiaPainter;
        use anyrender::PaintScene as _;
        use zipp_dom::{DocumentConfig, html_parser::HtmlDocument, traits_src::shell::Viewport};

        let html = r##"<!doctype html><html><head><style>
            body { margin: 0; background: #fff; }
            .rad { width: 80px; height: 80px; background: radial-gradient(circle at 200% 200%, #ff0000 0%, #0000ff 100%); }
            .wavy { font-size: 16px; text-decoration: underline wavy #ff0000; width: 400px; }
            .iso { isolation: isolate; width: 40px; height: 40px; background: #00ff00; }
        </style></head><body>
            <meter min="NaN" max="Infinity" value="0.5" low="NaN" high="NaN" optimum="NaN"></meter>
            <input type="color" value="#€€">
            <div class="rad"></div>
            <div class="wavy">Wavy underline stress test</div>
            <div class="iso"><div style="width:20px;height:20px;background:#0000ff;mix-blend-mode:multiply"></div></div>
        </body></html>"##;

        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport::new(300, 260, 1.0, Default::default())),
                ..Default::default()
            },
        );
        doc.resolve(0.0);
        let mut painter = TinySkiaPainter::new(300, 260);
        painter.reset();
        super::paint_scene(&mut painter, &doc, 1.0, 300, 260, 0, 0);
        assert_eq!(painter.pixmap.width(), 300);
        assert_eq!(painter.pixmap.height(), 260);
    }
}
