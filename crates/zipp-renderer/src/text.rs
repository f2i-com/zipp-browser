//! Text rendering: glyph drawing, underlines, strikethroughs, and selection highlights.

use anyrender::PaintScene;
use zipp_dom::{BaseDocument, node::TextBrush, util::ToColorColor};
use kurbo::{Affine, Circle, Stroke};
use parley::{Affinity, Cursor, Layout, Line, PositionedLayoutItem, Selection};
use peniko::Fill;
use style::values::computed::TextDecorationLine;
use style::values::specified::box_::{DisplayInside, DisplayOutside};
use crate::color::ToColorColor as _;
use crate::tinyskia::BlurLayer;

use crate::SELECTION_COLOR;

/// Paint the background of non-replaced INLINE elements.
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
///
/// Padding and borders are not applied: inline layout reserves no space for
/// either, so honouring them would overlap the neighbouring text rather than
/// displace it. The background covers the content area — the font's ascent to
/// its descent — which is where a browser puts it.
pub(crate) fn draw_inline_backgrounds<'a>(
    scene: &mut (impl PaintScene + BlurLayer),
    lines: impl Iterator<Item = Line<'a, TextBrush>>,
    doc: &BaseDocument,
    transform: Affine,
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
            let metrics = glyph_run.run().metrics();
            let id = glyph_run.style().brush.id;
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

        let mut last_bg_id: Option<usize> = None;
        let mut last_bg_color: Option<peniko::Color> = None;
        for &(id, x0, x1, top, bottom) in frags.iter() {
            if x1 - x0 <= 0.0 {
                continue;
            }
            let bg = if last_bg_id == Some(id) {
                last_bg_color
            } else {
                last_bg_id = Some(id);
                let resolved = doc.get_node(id).and_then(|n| n.primary_styles()).and_then(|styles| {
                    let display = styles.clone_display();
                    if display.outside() != DisplayOutside::Inline
                        || display.inside() != DisplayInside::Flow
                    {
                        return None;
                    }
                    let current_color = styles.clone_color();
                    let bg = styles
                        .clone_background_color()
                        .resolve_to_absolute(&current_color)
                        .as_srgb_color();
                    (bg.components[3] > 0.0).then_some(bg)
                });
                last_bg_color = resolved;
                resolved
            };
            let Some(bg) = bg else {
                continue;
            };
            let rect = kurbo::Rect::new(x0, top, x1, bottom);
            scene.fill(Fill::NonZero, transform, bg, None, &rect);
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
) {
    draw_text_runs_faded(scene, lines, doc, transform, 1.0);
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

/// As [`draw_text_runs`], in the text's colour at `alpha` of its own: a
/// field's placeholder is the field's colour, fainter (as Chrome's grey is on
/// black text), which stays legible on a dark field as on a light one.
pub(crate) fn draw_text_runs_faded<'a>(
    scene: &mut (impl PaintScene + BlurLayer),
    lines: impl Iterator<Item = Line<'a, TextBrush>>,
    doc: &BaseDocument,
    transform: Affine,
    alpha: f32,
) {
    let coeffs = transform.as_coeffs();
    let can_cull_y = coeffs[1] == 0.0 && coeffs[2] == 0.0 && coeffs[3] > 0.0;
    let (clip_y0, clip_y1) = scene.viewport_clip_y();
    let mut decorations: Vec<(TextDecorationLine, anyrender::Paint)> = Vec::new();
    let mut last_deco_brush_id: Option<usize> = None;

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
        for item in line.items() {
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

                // Styles
                let Some(styles) = doc
                    .get_node(style.brush.id)
                    .and_then(|n| n.primary_styles())
                else {
                    continue;
                };
                let itext_styles = styles.get_inherited_text();
                let text_color = itext_styles.color.as_color_color().multiply_alpha(alpha);

                // `text-decoration` does NOT inherit — it PROPAGATES from the
                // box that declares it down through that box's inline
                // descendants, and is painted in the declaring box's own colour.
                // Cache across consecutive runs sharing the same `brush.id` to
                // avoid repeated ancestor walks and per-run Vec allocations.
                if last_deco_brush_id != Some(style.brush.id) {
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
                        let line = atext.text_decoration_line;
                        if !line.is_empty() {
                            let color = atext
                                .text_decoration_color
                                .as_absolute()
                                .map(ToColorColor::as_color_color)
                                .unwrap_or_else(|| {
                                    astyles.get_inherited_text().color.as_color_color()
                                });
                            decorations.push((line, anyrender::Paint::from(color)));
                        }
                        // The block container ends the propagation chain.
                        if astyles.clone_display().outside() != DisplayOutside::Inline {
                            break;
                        }
                        cursor = ancestor.parent;
                    }
                }

                // `text-shadow`, painted behind the glyphs. Only resolve `current_color`
                // when `text-shadow` is non-empty (skips work on 99.9% of glyph runs).
                if !itext_styles.text_shadow.0.is_empty() {
                    let current_color = styles.clone_color();
                    for shadow in itext_styles.text_shadow.0.iter().rev() {
                        let color = shadow
                            .color
                            .resolve_to_absolute(&current_color)
                            .as_srgb_color();
                        if color.components[3] <= 0.0 {
                            continue;
                        }
                        let offset = Affine::translate((
                            shadow.horizontal.px() as f64,
                            shadow.vertical.px() as f64,
                        ));
                        // CSS blur radius spans the ramp; a Gaussian of half that
                        // sigma matches, the same convention box-shadow uses.
                        let sigma = shadow.blur.px() / 2.0;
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
                            offset * transform,
                            glyph_xform,
                            glyph_run.positioned_glyphs().map(|glyph| anyrender::Glyph {
                                id: glyph.id as _,
                                x: glyph.x,
                                y: glyph.y,
                            }),
                        );
                        if blurred {
                            scene.pop_blur_layer();
                        }
                    }
                }

                scene.draw_glyphs(
                    font,
                    font_size,
                    true, // hint
                    run.normalized_coords(),
                    Fill::NonZero,
                    &anyrender::Paint::from(text_color),
                    1.0, // alpha
                    transform,
                    glyph_xform,
                    glyph_run.positioned_glyphs().map(|glyph| anyrender::Glyph {
                        id: glyph.id as _,
                        x: glyph.x,
                        y: glyph.y,
                    }),
                );

                let mut draw_decoration_line =
                    |offset: f32, size: f32, brush: &anyrender::Paint| {
                        let x = glyph_run.offset() as f64;
                        let w = glyph_run.advance() as f64;
                        let y = (glyph_run.baseline() - offset + size / 2.0) as f64;
                        let line = kurbo::Line::new((x, y), (x + w, y));
                        scene.stroke(&Stroke::new(size as f64), transform, brush, None, &line)
                    };

                for (line, brush) in &decorations {
                    if line.contains(TextDecorationLine::UNDERLINE) {
                        // TODO: intercept line when crossing a descending character like "gqy"
                        draw_decoration_line(
                            metrics.underline_offset,
                            metrics.underline_size,
                            brush,
                        );
                    }
                    if line.contains(TextDecorationLine::LINE_THROUGH) {
                        draw_decoration_line(
                            metrics.strikethrough_offset,
                            metrics.strikethrough_size,
                            brush,
                        );
                    }
                    if line.contains(TextDecorationLine::OVERLINE) {
                        // Never drawn before. Measured from the baseline like
                        // the others, so the offset is the font's ascent.
                        draw_decoration_line(metrics.ascent, metrics.underline_size, brush);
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
) {
    let anchor = Cursor::from_byte_index(layout, selection_start, Affinity::Downstream);
    let focus = Cursor::from_byte_index(layout, selection_end, Affinity::Downstream);
    let selection = Selection::new(anchor, focus);

    selection.geometry_with(layout, |rect, _line_idx| {
        let rect = kurbo::Rect::new(rect.x0, rect.y0, rect.x1, rect.y1);
        scene.fill(Fill::NonZero, transform, SELECTION_COLOR, None, &rect);
    });
}
