//! Text rendering: glyph drawing, underlines, strikethroughs, and selection highlights.

use anyrender::PaintScene;
use zipp_dom::{BaseDocument, node::TextBrush, util::ToColorColor};
use kurbo::{Affine, BezPath, Cap, Circle, RoundedRectRadii, Stroke};
use parley::{Affinity, Cursor, Layout, Line, PositionedLayoutItem, Selection};
use peniko::Fill;
use skrifa::{MetadataProvider as _, prelude::{LocationRef, Size as SkrifaSize}};
use style::{
    computed_values::{
        text_decoration_style::T as TextDecorationStyle,
        visibility::T as StyloVisibility,
    },
    values::{
        computed::{CSSPixelLength, LengthPercentageOrAuto, TextDecorationLength, TextDecorationLine},
        specified::box_::{DisplayInside, DisplayOutside},
    },
};
use crate::color::ToColorColor as _;
use crate::tinyskia::BlurLayer;

use crate::SELECTION_COLOR;

/// Paint the background (plus `border-radius` and `border`) of non-replaced INLINE elements.
///
/// An inline element never becomes a Taffy node — `build_inline_layout_recursive`
/// turns it into a parley style span carrying font and colour only — so the
/// ordinary box-painting path never runs for it. `<span style="background:…">`,
/// a highlighted `<code>`, a coloured `<mark>` and every "badge" span painted
/// nothing at all.
///
/// The element's node id rides on every glyph run via [`TextBrush`], so the run
/// geometry parley has already computed is enough to rebuild the fragment
/// boxes. Runs belonging to the same element on the same line are merged, so a
/// fragment split across several runs — a font fallback, a bidi boundary — does
/// not show seams between them.
///
/// Only elements whose own display is inline-flow are painted. Text sitting
/// directly in a block carries that BLOCK's id in its brush, and the block has
/// already drawn its own background through the normal path; painting it again
/// here would double it up.
pub(crate) fn draw_inline_backgrounds<'a>(
    scene: &mut (impl PaintScene + BlurLayer),
    lines: impl Iterator<Item = Line<'a, TextBrush>>,
    doc: &BaseDocument,
    root_id: usize,
    transform: Affine,
    scale: f64,
) {
    // (node id, x0, x1, top, bottom)
    let mut frags: Vec<(usize, f64, f64, f64, f64)> = Vec::new();
    let coeffs = transform.as_coeffs();
    let can_cull_y = coeffs[1] == 0.0 && coeffs[2] == 0.0 && coeffs[3] > 0.0;
    let (clip_y0, clip_y1) = scene.viewport_clip_y();

    for line in lines {
        if can_cull_y {
            let lm = line.metrics();
            let pad = lm.leading.max(0.0);
            let line_top = coeffs[5] + (lm.baseline - lm.ascent - pad) as f64 * coeffs[3];
            let line_bot = coeffs[5] + (lm.baseline + lm.descent + pad) as f64 * coeffs[3];
            if line_bot < clip_y0 - 8.0 {
                continue;
            }
            if line_top > clip_y1 + 8.0 {
                break;
            }
        }
        frags.clear();
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                continue;
            };
            let id = glyph_run.style().brush.id;
            if id == root_id {
                continue;
            }
            let metrics = glyph_run.run().metrics();
            let x0 = glyph_run.offset() as f64;
            let x1 = x0 + glyph_run.advance() as f64;
            let baseline = glyph_run.baseline() as f64;
            let top = baseline - metrics.ascent as f64;
            let bottom = baseline + metrics.descent as f64;

            match frags.last_mut() {
                // Same element, and this run starts where the last one ended.
                Some(last) if last.0 == id && (x0 - last.2).abs() < 0.5 => {
                    last.2 = x1;
                    last.3 = last.3.min(top);
                    last.4 = last.4.max(bottom);
                }
                _ => frags.push((id, x0, x1, top, bottom)),
            }
        }
        if frags.is_empty() {
            continue;
        }

        let mut last_id: Option<usize> = None;
        let mut last_eligible = false;
        let inv_scale = if scale > 0.0 { 1.0 / scale } else { 1.0 };
        for &(id, x0, x1, top, bottom) in frags.iter() {
            if x1 - x0 <= 0.0 {
                continue;
            }
            if last_id != Some(id) {
                last_id = Some(id);
                last_eligible = doc
                    .get_node(id)
                    .and_then(|n| n.primary_styles())
                    .is_some_and(|styles| {
                        if styles.get_inherited_box().visibility != StyloVisibility::Visible {
                            return false;
                        }
                        let display = styles.clone_display();
                        if display.outside() != DisplayOutside::Inline
                            || display.inside() != DisplayInside::Flow
                        {
                            return false;
                        }
                        let current_color = styles.clone_color();
                        let has_bg = styles
                            .clone_background_color()
                            .resolve_to_absolute(&current_color)
                            .as_srgb_color()
                            .components[3]
                            > 0.0;
                        let b = styles.get_border();
                        let has_border = (!b.border_top_style.none_or_hidden()
                            && b.border_top_width.0.to_f32_px() > 0.0)
                            || (!b.border_right_style.none_or_hidden()
                                && b.border_right_width.0.to_f32_px() > 0.0)
                            || (!b.border_bottom_style.none_or_hidden()
                                && b.border_bottom_width.0.to_f32_px() > 0.0)
                            || (!b.border_left_style.none_or_hidden()
                                && b.border_left_width.0.to_f32_px() > 0.0);
                        has_bg || has_border
                    });
            }
            if !last_eligible {
                continue;
            }
            let Some(styles) = doc.get_node(id).and_then(|n| n.primary_styles()) else {
                continue;
            };
            let current_color = styles.clone_color();
            let rect = kurbo::Rect::new(x0, top, x1, bottom);

            let b = styles.get_border();
            let w_css = CSSPixelLength::new((rect.width() * inv_scale) as f32);
            let h_css = CSSPixelLength::new((rect.height() * inv_scale) as f32);
            let resolve_r = |cr: &style::values::computed::BorderCornerRadius| -> f64 {
                let rx = cr.0.width.0.resolve(w_css).px() as f64 * scale;
                let ry = cr.0.height.0.resolve(h_css).px() as f64 * scale;
                rx.min(ry)
                    .min(rect.width() * 0.5)
                    .min(rect.height() * 0.5)
                    .max(0.0)
            };
            let radii = RoundedRectRadii::new(
                resolve_r(&b.border_top_left_radius),
                resolve_r(&b.border_top_right_radius),
                resolve_r(&b.border_bottom_right_radius),
                resolve_r(&b.border_bottom_left_radius),
            );
            let has_radius = radii.top_left > 0.0
                || radii.top_right > 0.0
                || radii.bottom_right > 0.0
                || radii.bottom_left > 0.0;

            let bg = styles
                .clone_background_color()
                .resolve_to_absolute(&current_color)
                .as_srgb_color();
            if bg.components[3] > 0.0 {
                if has_radius {
                    let rrect = kurbo::RoundedRect::from_rect(rect, radii);
                    scene.fill(Fill::NonZero, transform, bg, None, &rrect);
                } else {
                    scene.fill(Fill::NonZero, transform, bg, None, &rect);
                }
            }

            // Paint inline borders (`<code>`, `<kbd>`, pills/badges).
            let tw = if b.border_top_style.none_or_hidden() {
                0.0
            } else {
                b.border_top_width.0.to_f64_px() * scale
            };
            let rw = if b.border_right_style.none_or_hidden() {
                0.0
            } else {
                b.border_right_width.0.to_f64_px() * scale
            };
            let bw = if b.border_bottom_style.none_or_hidden() {
                0.0
            } else {
                b.border_bottom_width.0.to_f64_px() * scale
            };
            let lw = if b.border_left_style.none_or_hidden() {
                0.0
            } else {
                b.border_left_width.0.to_f64_px() * scale
            };
            if tw > 0.0 || rw > 0.0 || bw > 0.0 || lw > 0.0 {
                let tc = b.border_top_color.resolve_to_absolute(&current_color).as_srgb_color();
                let rc = b.border_right_color.resolve_to_absolute(&current_color).as_srgb_color();
                let bc = b.border_bottom_color.resolve_to_absolute(&current_color).as_srgb_color();
                let lc = b.border_left_color.resolve_to_absolute(&current_color).as_srgb_color();
                if tw > 0.0
                    && (tw - rw).abs() < 0.01
                    && (tw - bw).abs() < 0.01
                    && (tw - lw).abs() < 0.01
                    && tc == rc
                    && tc == bc
                    && tc == lc
                    && tc.components[3] > 0.0
                {
                    let stroke = Stroke::new(tw);
                    if has_radius {
                        let rrect = kurbo::RoundedRect::from_rect(rect, radii);
                        scene.stroke(&stroke, transform, tc, None, &rrect);
                    } else {
                        scene.stroke(&stroke, transform, tc, None, &rect);
                    }
                } else {
                    if tw > 0.0 && tc.components[3] > 0.0 {
                        let l = kurbo::Line::new((x0, top + tw * 0.5), (x1, top + tw * 0.5));
                        scene.stroke(&Stroke::new(tw), transform, tc, None, &l);
                    }
                    if bw > 0.0 && bc.components[3] > 0.0 {
                        let l = kurbo::Line::new((x0, bottom - bw * 0.5), (x1, bottom - bw * 0.5));
                        scene.stroke(&Stroke::new(bw), transform, bc, None, &l);
                    }
                    if lw > 0.0 && lc.components[3] > 0.0 {
                        let l = kurbo::Line::new((x0 + lw * 0.5, top), (x0 + lw * 0.5, bottom));
                        scene.stroke(&Stroke::new(lw), transform, lc, None, &l);
                    }
                    if rw > 0.0 && rc.components[3] > 0.0 {
                        let l = kurbo::Line::new((x1 - rw * 0.5, top), (x1 - rw * 0.5, bottom));
                        scene.stroke(&Stroke::new(rw), transform, rc, None, &l);
                    }
                }
            }
        }
    }
}

/// Draws the glyph runs for every line in the provided iterator, including
/// underline and strikethrough decorations when the computed style requests them.
pub(crate) fn draw_text_runs<'a>(
    scene: &mut (impl PaintScene + BlurLayer),
    lines: impl Iterator<Item = Line<'a, TextBrush>>,
    doc: &BaseDocument,
    transform: Affine,
    scale: f64,
) {
    draw_text_runs_with_options(scene, lines, doc, transform, 1.0, scale, None, None, None);
}

pub(crate) fn draw_text_runs_clamped<'a>(
    scene: &mut (impl PaintScene + BlurLayer),
    lines: impl Iterator<Item = Line<'a, TextBrush>>,
    doc: &BaseDocument,
    transform: Affine,
    scale: f64,
    ellipsis_max_x: Option<f32>,
    line_clamp: Option<(usize, f32)>,
) {
    draw_text_runs_with_options(
        scene,
        lines,
        doc,
        transform,
        1.0,
        scale,
        ellipsis_max_x,
        line_clamp,
        None,
    );
}

/// Draw text runs as solid opaque white glyphs for `background-clip: text` masking.
pub(crate) fn draw_text_runs_mask<'a>(
    scene: &mut (impl PaintScene + BlurLayer),
    lines: impl Iterator<Item = Line<'a, TextBrush>>,
    doc: &BaseDocument,
    transform: Affine,
    scale: f64,
    ellipsis_max_x: Option<f32>,
    line_clamp: Option<(usize, f32)>,
) {
    draw_text_runs_with_options(
        scene,
        lines,
        doc,
        transform,
        1.0,
        scale,
        ellipsis_max_x,
        line_clamp,
        Some(peniko::Color::WHITE),
    );
}

/// How a password field is drawn: one dot per character, evenly spaced, as
/// browsers draw it. Drawn where the letters were, dots would show which are
/// narrow and which wide, and where the spaces are.
pub(crate) struct PasswordMask {
    /// Where the first dot's cell starts, and each cell's width.
    pub x0: f64,
    pub pitch: f64,
    /// The text's baseline, and its line's top and bottom (for the caret).
    pub baseline: f64,
    pub top: f64,
    pub bottom: f64,
    size: f64,
    color: peniko::Color,
}

impl PasswordMask {
    /// From the field's laid-out text: its first run's font, place and colour.
    pub(crate) fn new<'a>(mut lines: impl Iterator<Item = Line<'a, TextBrush>>, doc: &BaseDocument) -> Option<PasswordMask> {
        let line = lines.next()?;
        for item in line.items() {
            if let PositionedLayoutItem::GlyphRun(glyph_run) = item {
                let run = glyph_run.run();
                let size = run.font_size() as f64;
                let styles = doc.get_node(glyph_run.style().brush.id).and_then(|n| n.primary_styles())?;
                let baseline = glyph_run.baseline() as f64;
                let metrics = run.metrics();
                return Some(PasswordMask {
                    x0: glyph_run.offset() as f64,
                    pitch: (size * 0.6).max(4.0),
                    baseline,
                    top: baseline - metrics.ascent as f64,
                    bottom: baseline + metrics.descent as f64,
                    size,
                    color: styles.get_inherited_text().color.as_color_color(),
                });
            }
        }
        None
    }

    /// The left edge of character `n`'s cell.
    pub(crate) fn x(&self, n: usize) -> f64 {
        self.x0 + n as f64 * self.pitch
    }

    pub(crate) fn draw(&self, scene: &mut (impl PaintScene + BlurLayer), transform: Affine, count: usize) {
        let y = self.baseline - self.size * 0.32;
        for n in 0..count {
            let centre = (self.x(n) + self.pitch / 2.0, y);
            scene.fill(Fill::NonZero, transform, self.color, None, &Circle::new(centre, self.size * 0.18));
        }
    }
}

/// As [`draw_text_runs`], in the text's colour at `alpha` of its own (or an
/// explicit `::placeholder` colour when provided): a field's placeholder is the
/// field's colour, fainter (as Chrome's grey is on black text), which stays
/// legible on a dark field as on a light one.
pub(crate) fn draw_text_runs_faded<'a>(
    scene: &mut (impl PaintScene + BlurLayer),
    lines: impl Iterator<Item = Line<'a, TextBrush>>,
    doc: &BaseDocument,
    transform: Affine,
    alpha: f32,
    scale: f64,
    override_color: Option<peniko::Color>,
) {
    draw_text_runs_with_options(
        scene,
        lines,
        doc,
        transform,
        alpha,
        scale,
        None,
        None,
        override_color,
    );
}

fn measure_ellipsis_glyph_with_ref(
    font_ref: &skrifa::FontRef<'_>,
    font_size: f32,
) -> Option<(u32, f32)> {
    let gid = font_ref.charmap().map('\u{2026}')?;
    let advance = font_ref
        .glyph_metrics(SkrifaSize::new(font_size), LocationRef::default())
        .advance_width(gid)
        .unwrap_or(font_size * 0.72);
    Some((gid.to_u32(), advance))
}

fn measure_ellipsis_glyph(font: &parley::FontData, font_size: f32) -> Option<(u32, f32)> {
    let font_ref = skrifa::FontRef::from_index(font.data.as_ref(), font.index).ok()?;
    measure_ellipsis_glyph_with_ref(&font_ref, font_size)
}

fn draw_decoration_segment(
    scene: &mut (impl PaintScene + BlurLayer),
    transform: Affine,
    span: (f64, f64, f64),
    size: f64,
    deco_style: TextDecorationStyle,
    brush: &anyrender::Paint,
) {
    let (x, w, y) = span;
    if w <= 0.0 || size <= 0.0 {
        return;
    }
    match deco_style {
        TextDecorationStyle::Solid => {
            let line = kurbo::Line::new((x, y), (x + w, y));
            scene.stroke(&Stroke::new(size), transform, brush, None, &line);
        }
        TextDecorationStyle::Double => {
            // Center-to-center spacing of 2 * size leaves a clear 1 * size gap
            // between the two parallel strokes.
            let gap = (size * 2.0).max(2.0);
            let line1 = kurbo::Line::new((x, y - gap * 0.5), (x + w, y - gap * 0.5));
            let line2 = kurbo::Line::new((x, y + gap * 0.5), (x + w, y + gap * 0.5));
            let stroke = Stroke::new(size);
            scene.stroke(&stroke, transform, brush, None, &line1);
            scene.stroke(&stroke, transform, brush, None, &line2);
        }
        TextDecorationStyle::Dotted => {
            let line = kurbo::Line::new((x, y), (x + w, y));
            let stroke = Stroke::new(size)
                .with_caps(Cap::Round)
                .with_dashes(0.0, [0.0, (size * 2.0).max(2.0)]);
            scene.stroke(&stroke, transform, brush, None, &line);
        }
        TextDecorationStyle::Dashed => {
            let line = kurbo::Line::new((x, y), (x + w, y));
            let stroke = Stroke::new(size).with_dashes(0.0, [size * 3.0, size * 2.0]);
            scene.stroke(&stroke, transform, brush, None, &line);
        }
        TextDecorationStyle::Wavy => {
            const MAX_WAVES: usize = 4096;
            let amp = (size * 1.1).max(1.25);
            let half_period = (size * 2.4).max(3.0);
            if !x.is_finite() || !y.is_finite() || !w.is_finite() || w <= 0.0 {
                return;
            }
            let end_x = x + w;
            let mut path = BezPath::new();
            path.move_to((x, y));
            let mut cx = x;
            let mut dir = 1.0;
            let mut waves = 0usize;
            while cx < end_x && waves < MAX_WAVES {
                let next_x = (cx + half_period).min(end_x);
                if next_x <= cx {
                    break;
                }
                let mid_x = (cx + next_x) * 0.5;
                path.quad_to((mid_x, y + amp * dir), (next_x, y));
                cx = next_x;
                dir = -dir;
                waves += 1;
            }
            scene.stroke(&Stroke::new(size), transform, brush, None, &path);
        }
        TextDecorationStyle::MozNone => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text_runs_with_options<'a>(
    scene: &mut (impl PaintScene + BlurLayer),
    lines: impl Iterator<Item = Line<'a, TextBrush>>,
    doc: &BaseDocument,
    transform: Affine,
    alpha: f32,
    scale: f64,
    ellipsis_max_x: Option<f32>,
    line_clamp: Option<(usize, f32)>,
    override_color: Option<peniko::Color>,
) {
    let coeffs = transform.as_coeffs();
    let can_cull_y = coeffs[1] == 0.0 && coeffs[2] == 0.0 && coeffs[3] > 0.0;
    let (clip_y0, clip_y1) = scene.viewport_clip_y();
    let mut decorations: Vec<(
        TextDecorationLine,
        TextDecorationStyle,
        anyrender::Paint,
        TextDecorationLength,
        LengthPercentageOrAuto,
    )> = Vec::new();
    let mut last_deco_brush_id: Option<usize> = None;
    let mut glyphs: Vec<anyrender::Glyph> = Vec::new();
    let is_mask_pass = override_color == Some(peniko::Color::WHITE) && alpha == 1.0;

    let mut lines = lines.peekable();
    let mut line_idx: usize = 0;

    while let Some(line) = lines.next() {
        let current_line_idx = line_idx;
        line_idx += 1;

        if let Some((max_lines, _)) = line_clamp {
            if current_line_idx >= max_lines {
                break;
            }
        }

        let lm = line.metrics();
        if can_cull_y {
            let pad = lm.leading.max(0.0);
            let line_top = coeffs[5] + (lm.baseline - lm.ascent - pad) as f64 * coeffs[3];
            let line_bot = coeffs[5] + (lm.baseline + lm.descent + pad) as f64 * coeffs[3];
            if line_bot < clip_y0 - 8.0 {
                continue;
            }
            if line_top > clip_y1 + 8.0 {
                break;
            }
        }

        let is_clamped_last =
            line_clamp.is_some_and(|(ml, _)| current_line_idx + 1 == ml && lines.peek().is_some());
        let effective_max_x = if is_clamped_last {
            Some(line_clamp.unwrap().1)
        } else if ellipsis_max_x.is_some_and(|max_x| lm.advance > max_x + 0.5) {
            ellipsis_max_x
        } else {
            None
        };
        let needs_ellipsis = effective_max_x.is_some();
        let mut line_truncated = false;
        // Track last drawn run metadata so a clamped last line that didn't hit
        // `cutoff` still gets a trailing ellipsis.
        let mut clamp_tail: Option<(parley::FontData, f32, f32, f32, peniko::Color, Option<Affine>)> =
            None;

        for item in line.items() {
            if line_truncated {
                break;
            }
            if let PositionedLayoutItem::GlyphRun(glyph_run) = item {
                let run = glyph_run.run();
                let font = run.font();
                let font_size = run.font_size();
                let metrics = run.metrics();
                let style = glyph_run.style();
                let synthesis = run.synthesis();
                let glyph_xform = synthesis
                    .skew()
                    .map(|angle| Affine::skew(angle.to_radians().tan() as f64, 0.0));
                let embolden = synthesis.embolden();

                // Styles
                let Some(styles) = doc
                    .get_node(style.brush.id)
                    .and_then(|n| n.primary_styles())
                else {
                    continue;
                };
                if styles.get_inherited_box().visibility != StyloVisibility::Visible {
                    continue;
                }
                let current_color = styles.clone_color();
                let itext_styles = styles.get_inherited_text();
                let text_color = if let Some(ov) = override_color {
                    ov.multiply_alpha(alpha)
                } else {
                    itext_styles
                        ._webkit_text_fill_color
                        .resolve_to_absolute(&current_color)
                        .as_srgb_color()
                        .multiply_alpha(alpha)
                };

                let stroke_width = if override_color.is_none() {
                    itext_styles._webkit_text_stroke_width.to_f64_px() * scale
                } else {
                    0.0
                };
                let stroke_color = if stroke_width > 0.0 {
                    let c = itext_styles
                        ._webkit_text_stroke_color
                        .resolve_to_absolute(&current_color)
                        .as_srgb_color()
                        .multiply_alpha(alpha);
                    (c.components[3] > 0.0).then_some(c)
                } else {
                    None
                };

                // `text-decoration` does NOT inherit — it PROPAGATES from the
                // box that declares it down through that box's inline
                // descendants, and is painted in the declaring box's own colour.
                if !is_mask_pass && last_deco_brush_id != Some(style.brush.id) {
                    decorations.clear();
                    last_deco_brush_id = Some(style.brush.id);
                    let mut cursor = Some(style.brush.id);
                    while let Some(id) = cursor {
                        let Some(ancestor) = doc.get_node(id) else {
                            break;
                        };
                        let Some(astyles) = ancestor.primary_styles() else {
                            break;
                        };
                        let atext = astyles.get_text();
                        let deco_line = atext.text_decoration_line;
                        if !deco_line.is_empty() {
                            let color = atext
                                .text_decoration_color
                                .as_absolute()
                                .map(ToColorColor::as_color_color)
                                .unwrap_or_else(|| {
                                    astyles.get_inherited_text().color.as_color_color()
                                })
                                .multiply_alpha(alpha);
                            decorations.push((
                                deco_line,
                                atext.text_decoration_style,
                                anyrender::Paint::from(color),
                                atext.text_decoration_thickness.clone(),
                                astyles.get_inherited_text().text_underline_offset.clone(),
                            ));
                        }
                        // The block container ends the propagation chain.
                        if astyles.clone_display().outside() != DisplayOutside::Inline {
                            break;
                        }
                        cursor = ancestor.parent;
                    }
                }

                // Collect glyphs (and apply `text-overflow: ellipsis` / `-webkit-line-clamp` truncation).
                glyphs.clear();
                let mut run_paint_width = glyph_run.advance() as f64;
                if needs_ellipsis {
                    let max_x = effective_max_x.unwrap();
                    let font_ref = skrifa::FontRef::from_index(font.data.as_ref(), font.index).ok();
                    let ell = font_ref
                        .as_ref()
                        .and_then(|fr| measure_ellipsis_glyph_with_ref(fr, font_size));
                    let ell_w = ell.map_or(font_size * 0.72, |(_, w)| w);
                    let cutoff = (max_x - ell_w).max(0.0);
                    let glyph_metrics = font_ref.as_ref().map(|fr| {
                        fr.glyph_metrics(SkrifaSize::new(font_size), LocationRef::default())
                    });
                    let mut pen_x = glyph_run.offset();
                    let mut hit_cutoff = false;
                    for glyph in glyph_run.positioned_glyphs() {
                        let adv = glyph_metrics
                            .as_ref()
                            .and_then(|gm| gm.advance_width(skrifa::GlyphId::from(glyph.id)))
                            .unwrap_or(font_size * 0.5);
                        if glyph.x > cutoff || (glyph.x + adv > cutoff + 0.5 && !glyphs.is_empty())
                        {
                            hit_cutoff = true;
                            break;
                        }
                        glyphs.push(anyrender::Glyph {
                            id: glyph.id as _,
                            x: glyph.x,
                            y: glyph.y,
                        });
                        pen_x = glyph.x + adv;
                    }
                    if hit_cutoff || glyph_run.offset() + glyph_run.advance() > cutoff + 0.5 {
                        let ell_x = if glyphs.is_empty() {
                            glyph_run.offset().min(cutoff)
                        } else {
                            pen_x.min(cutoff)
                        };
                        if let Some((gid, _)) = ell {
                            glyphs.push(anyrender::Glyph {
                                id: gid,
                                x: ell_x,
                                y: glyph_run.baseline(),
                            });
                        } else {
                            // Fallback: draw three small dots if font lacks U+2026.
                            let r = (font_size as f64 * 0.08).max(1.0);
                            let dy = glyph_run.baseline() as f64 - r;
                            for k in 0..3 {
                                let cx = ell_x as f64 + r + k as f64 * (r * 3.2);
                                scene.fill(
                                    Fill::NonZero,
                                    transform,
                                    text_color,
                                    None,
                                    &Circle::new((cx, dy), r),
                                );
                            }
                        }
                        run_paint_width =
                            ((ell_x + ell_w) - glyph_run.offset()).max(0.0) as f64;
                        line_truncated = true;
                    } else if is_clamped_last {
                        clamp_tail = Some((
                            font.clone(),
                            font_size,
                            pen_x,
                            glyph_run.baseline(),
                            text_color,
                            glyph_xform,
                        ));
                    }
                } else {
                    glyphs.extend(glyph_run.positioned_glyphs().map(|glyph| anyrender::Glyph {
                        id: glyph.id as _,
                        x: glyph.x,
                        y: glyph.y,
                    }));
                }

                // `text-shadow`, painted behind the glyphs (scaled for HiDPI,
                // applied in the element's local coordinate system).
                if !is_mask_pass && !itext_styles.text_shadow.0.is_empty() && !glyphs.is_empty() {
                    for shadow in itext_styles.text_shadow.0.iter().rev() {
                        let color = shadow
                            .color
                            .resolve_to_absolute(&current_color)
                            .as_srgb_color()
                            .multiply_alpha(alpha);
                        if color.components[3] <= 0.0 {
                            continue;
                        }
                        let offset = Affine::translate((
                            shadow.horizontal.px() as f64 * scale,
                            shadow.vertical.px() as f64 * scale,
                        ));
                        let sigma = (shadow.blur.px() as f64 * scale) as f32 / 2.0;
                        let blurred = sigma >= 0.5;
                        if blurred {
                            scene.push_blur_layer(sigma);
                        }
                        scene.draw_glyphs(
                            font,
                            font_size,
                            true,
                            run.normalized_coords(),
                            Fill::NonZero,
                            &anyrender::Paint::from(color),
                            1.0,
                            transform * offset,
                            glyph_xform,
                            glyphs.iter().copied(),
                        );
                        if blurred {
                            scene.pop_blur_layer();
                        }
                    }
                }

                if !glyphs.is_empty() && text_color.components[3] > 0.0 {
                    let paint = anyrender::Paint::from(text_color);
                    scene.draw_glyphs(
                        font,
                        font_size,
                        true, // hint
                        run.normalized_coords(),
                        Fill::NonZero,
                        &paint,
                        1.0, // alpha
                        transform,
                        glyph_xform,
                        glyphs.iter().copied(),
                    );
                    if embolden {
                        let bold_dx = (font_size as f64 * 0.032).max(0.5);
                        scene.draw_glyphs(
                            font,
                            font_size,
                            true,
                            run.normalized_coords(),
                            Fill::NonZero,
                            &paint,
                            1.0,
                            transform.pre_translate(kurbo::Vec2::new(bold_dx, 0.0)),
                            glyph_xform,
                            glyphs.iter().copied(),
                        );
                    }
                }

                if !glyphs.is_empty()
                    && let Some(sc) = stroke_color
                {
                    let stroke = Stroke::new(stroke_width);
                    scene.draw_glyphs(
                        font,
                        font_size,
                        true,
                        run.normalized_coords(),
                        &stroke,
                        &anyrender::Paint::from(sc),
                        1.0,
                        transform,
                        glyph_xform,
                        glyphs.iter().copied(),
                    );
                }

                if !is_mask_pass {
                    let run_x = glyph_run.offset() as f64;
                    let baseline = glyph_run.baseline();
                    let em_css = CSSPixelLength::new((font_size as f64 / scale.max(1e-6)) as f32);
                    for (deco_line, deco_style, brush, deco_thickness, underline_offset) in
                        &decorations
                    {
                        let resolve_thick = |default_px: f32| -> f64 {
                            match deco_thickness {
                                TextDecorationLength::Auto | TextDecorationLength::FromFont => {
                                    default_px as f64
                                }
                                TextDecorationLength::LengthPercentage(lp) => {
                                    (lp.resolve(em_css).px() as f64 * scale).max(0.5)
                                }
                            }
                        };
                        if deco_line.contains(TextDecorationLine::UNDERLINE) {
                            let thick = resolve_thick(metrics.underline_size);
                            let y = match underline_offset {
                                LengthPercentageOrAuto::Auto => {
                                    (baseline - metrics.underline_offset) as f64 + thick * 0.5
                                }
                                LengthPercentageOrAuto::LengthPercentage(lp) => {
                                    let off = lp.resolve(em_css).px() as f64 * scale;
                                    baseline as f64 + off + thick * 0.5
                                }
                            };
                            draw_decoration_segment(
                                scene,
                                transform,
                                (run_x, run_paint_width, y),
                                thick,
                                *deco_style,
                                brush,
                            );
                        }
                        if deco_line.contains(TextDecorationLine::LINE_THROUGH) {
                            let thick = resolve_thick(metrics.strikethrough_size);
                            let y =
                                (baseline - metrics.strikethrough_offset) as f64 + thick * 0.5;
                            draw_decoration_segment(
                                scene,
                                transform,
                                (run_x, run_paint_width, y),
                                thick,
                                *deco_style,
                                brush,
                            );
                        }
                        if deco_line.contains(TextDecorationLine::OVERLINE) {
                            let thick = resolve_thick(metrics.underline_size);
                            let y = (baseline - metrics.ascent) as f64 + thick * 0.5;
                            draw_decoration_segment(
                                scene,
                                transform,
                                (run_x, run_paint_width, y),
                                thick,
                                *deco_style,
                                brush,
                            );
                        }
                    }
                }
            }
        }

        // If this was the clamped final line and every run fit before `cutoff`,
        // still append an ellipsis at the end of the line so the user sees truncation.
        if is_clamped_last && !line_truncated {
            if let Some((font, font_size, pen_x, baseline, color, glyph_xform)) = clamp_tail {
                if color.components[3] > 0.0 {
                    if let Some((gid, _)) = measure_ellipsis_glyph(&font, font_size) {
                        let g = [anyrender::Glyph {
                            id: gid,
                            x: pen_x,
                            y: baseline,
                        }];
                        scene.draw_glyphs(
                            &font,
                            font_size,
                            true,
                            &[],
                            Fill::NonZero,
                            &anyrender::Paint::from(color),
                            1.0,
                            transform,
                            glyph_xform,
                            g.into_iter(),
                        );
                    }
                }
            }
        }
    }
}

/// Draw selection highlight rectangles for the given byte range in a layout.
/// Uses Parley's Selection type for accurate geometry calculation.
pub(crate) fn draw_text_selection(
    scene: &mut impl PaintScene,
    layout: &Layout<TextBrush>,
    transform: Affine,
    selection_start: usize,
    selection_end: usize,
    custom_color: Option<peniko::Color>,
) {
    let anchor = Cursor::from_byte_index(layout, selection_start, Affinity::Downstream);
    let focus = Cursor::from_byte_index(layout, selection_end, Affinity::Downstream);
    let selection = Selection::new(anchor, focus);
    let color = custom_color.unwrap_or(SELECTION_COLOR);

    selection.geometry_with(layout, |rect, _line_idx| {
        let rect = kurbo::Rect::new(rect.x0, rect.y0, rect.x1, rect.y1);
        scene.fill(Fill::NonZero, transform, color, None, &rect);
    });
}
