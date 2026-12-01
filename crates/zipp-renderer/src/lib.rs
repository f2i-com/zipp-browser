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
            if n.layout_parent.get() != n.parent {
                allow_opaque = false;
            }
            if let Some(st) = n.primary_styles() {
                let eff = st.get_effects();
                if zipp_dom::has_2d_transform(st.get_box())
                    || eff.opacity < 1.0
                    || !eff.filter.0.is_empty()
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
                    !bytes.is_empty() && bytes.chunks_exact(4).all(|px| px[3] == 255)
                })
                .unwrap_or(false);
            if !is_opaque {
                allow_opaque = false;
            }
        }
        let at = node.absolute_position(0.0, 0.0);
        let lx = (at.x + node.scroll_offset.x as f32) as f64 - scroll.x + x_offset as f64;
        let ly = (at.y + node.scroll_offset.y as f32) as f64 - scroll.y + y_offset as f64;
        let lw = node.final_layout.size.width as f64;
        let lh = node.final_layout.size.height as f64;
        if lw <= 0.0 || lh <= 0.0 {
            continue;
        }
        if allow_opaque {
            // Clamp strictly inside the exact integer content box (no ±2px inflation!)
            // so every preserved pixel in `OpaqueRect` is 100% overwritten by the canvas.
            x0 = x0.min((lx * scale).ceil());
            y0 = y0.min((ly * scale).ceil());
            x1 = x1.max(((lx + lw) * scale).floor());
            y1 = y1.max(((ly + lh) * scale).floor());
        } else {
            x0 = x0.min(lx * scale - 2.0);
            y0 = y0.min(ly * scale - 2.0);
            x1 = x1.max((lx + lw) * scale + 2.0);
            y1 = y1.max((ly + lh) * scale + 2.0);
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

const SELECTION_COLOR: Color = Color::from_rgb8(180, 213, 255);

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
}
