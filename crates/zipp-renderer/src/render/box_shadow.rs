//! Box shadow rendering (inset and outset).
use super::ElementCx;
use crate::color::ToColorColor as _;
use crate::tinyskia::BlurLayer;
use anyrender::PaintScene;
use kurbo::{Rect, RoundedRect, RoundedRectRadii, Shape as _, Vec2};
use peniko::Fill;

/// CSS Backgrounds & Borders 3 §7.1.1 spread adjustment for a single corner radius.
#[inline]
fn adjust_spread_radius(base: f64, spread: f64) -> f64 {
    if base <= 0.0 {
        0.0
    } else if spread >= 0.0 || base >= -spread {
        (base + spread).max(0.0)
    } else {
        let ratio = base / (-spread);
        (base + spread * (1.0 - (1.0 - ratio).powi(3))).max(0.0)
    }
}

/// Build an exact `BezPath` for a rectangle with per-corner non-uniform radii
/// (using `RoundedRect` with exact `(tl, tr, br, bl)` radii).
fn rounded_rect_path(rect: Rect, tl: f64, tr: f64, br: f64, bl: f64) -> kurbo::BezPath {
    let radii = RoundedRectRadii::new(tl.max(0.0), tr.max(0.0), br.max(0.0), bl.max(0.0));
    RoundedRect::from_rect(rect, radii).to_path(0.1)
}

impl ElementCx<'_> {
    pub(super) fn draw_outset_box_shadow(&self, scene: &mut (impl PaintScene + BlurLayer)) {
        let box_shadow = &self.style.get_effects().box_shadow.0;

        let has_outset_shadow = box_shadow.iter().any(|s| !s.inset);
        if !has_outset_shadow {
            return;
        }

        let current_color = self.style.clone_color();
        // When the element paints an opaque solid background covering its full border-box
        // right after the shadow, the interior cutout clip mask is completely overwritten
        // and we can skip rasterizing a full-framebuffer mask per shadowed box.
        let bg_styles = self.style.get_background();
        let bg_color = bg_styles
            .background_color
            .resolve_to_absolute(&current_color)
            .as_srgb_color();
        let bg_clips_border = bg_styles
            .background_clip
            .0
            .last()
            .copied()
            .unwrap_or(
                style::properties::generated::longhands::background_clip::single_value::computed_value::T::BorderBox,
            )
            == style::properties::generated::longhands::background_clip::single_value::computed_value::T::BorderBox;
        let needs_shadow_clip = !(bg_color.components[3] >= 0.999 && bg_clips_border);

        let max_shadow_rect = if needs_shadow_clip {
            box_shadow.iter().fold(Rect::ZERO, |prev, shadow| {
                let x = shadow.base.horizontal.px() as f64 * self.scale;
                let y = shadow.base.vertical.px() as f64 * self.scale;
                let blur = shadow.base.blur.px() as f64 * self.scale;
                let spread = shadow.spread.px() as f64 * self.scale;
                let offset = spread + blur * 2.5;

                let rect = self.frame.border_box.inflate(offset, offset) + Vec2::new(x, y);

                prev.union(rect)
            })
        } else {
            Rect::ZERO
        };

        let r = self.frame.border_radii;
        let tl_base = (r.top_left.x + r.top_left.y) * 0.5;
        let tr_base = (r.top_right.x + r.top_right.y) * 0.5;
        let br_base = (r.bottom_right.x + r.bottom_right.y) * 0.5;
        let bl_base = (r.bottom_left.x + r.bottom_left.y) * 0.5;
        let uniform_radii = (tl_base - tr_base).abs() < 0.25
            && (tl_base - br_base).abs() < 0.25
            && (tl_base - bl_base).abs() < 0.25;

        self.context.layer_manager.maybe_with_layer(
            scene,
            needs_shadow_clip,
            1.0,
            self.transform,
            &if needs_shadow_clip {
                self.frame.shadow_clip(max_shadow_rect)
            } else {
                kurbo::BezPath::new()
            },
            |scene| {
                for shadow in box_shadow.iter().filter(|s| !s.inset).rev() {
                    let shadow_color = shadow
                        .base
                        .color
                        .resolve_to_absolute(&current_color)
                        .as_srgb_color();

                    let alpha = shadow_color.components[3];
                    if alpha == 0.0 {
                        continue;
                    }
                    // Use `pre_translate` so offset is applied in element-local space
                    // under CSS `transform: rotate(...)` / `scale(...)`.
                    let transform = self.transform.pre_translate(Vec2 {
                        x: shadow.base.horizontal.px() as f64 * self.scale,
                        y: shadow.base.vertical.px() as f64 * self.scale,
                    });

                    let spread = shadow.spread.px() as f64 * self.scale;
                    if self.frame.border_box.width() + spread * 2.0 <= 0.0
                        || self.frame.border_box.height() + spread * 2.0 <= 0.0
                    {
                        continue;
                    }
                    let rect = self.frame.border_box.inflate(spread, spread);
                    let blur_px = shadow.base.blur.px() as f64 * self.scale;

                    if uniform_radii {
                        let radius = adjust_spread_radius(tl_base, spread);
                        scene.draw_box_shadow(transform, rect, shadow_color, radius, blur_px);
                    } else {
                        let tl = adjust_spread_radius(tl_base, spread);
                        let tr = adjust_spread_radius(tr_base, spread);
                        let br = adjust_spread_radius(br_base, spread);
                        let bl = adjust_spread_radius(bl_base, spread);
                        let path = rounded_rect_path(rect, tl, tr, br, bl);
                        scene.draw_path_box_shadow(transform, &path, shadow_color, blur_px);
                    }
                }
            },
        )
    }

    /// Inset shadows inside the padding box using true Gaussian blur with exact
    /// per-corner radii (no banded rings, no accidental rounding of `0px` corners).
    pub(super) fn draw_inset_box_shadow(&self, scene: &mut (impl PaintScene + BlurLayer)) {
        let current_color = self.style.clone_color();
        let box_shadow = &self.style.get_effects().box_shadow.0;
        if !box_shadow.iter().any(|s| s.inset) {
            return;
        }

        let padding_box_path = self.frame.padding_box_path();
        let bw = self.frame.border_width;
        let r = self.frame.border_radii;
        // Per-corner inner padding-box radii (outer radius minus adjacent border width).
        let tl_pad = ((r.top_left.x - bw.x0).max(0.0) + (r.top_left.y - bw.y0).max(0.0)) * 0.5;
        let tr_pad = ((r.top_right.x - bw.x1).max(0.0) + (r.top_right.y - bw.y0).max(0.0)) * 0.5;
        let br_pad = ((r.bottom_right.x - bw.x1).max(0.0) + (r.bottom_right.y - bw.y1).max(0.0)) * 0.5;
        let bl_pad = ((r.bottom_left.x - bw.x0).max(0.0) + (r.bottom_left.y - bw.y1).max(0.0)) * 0.5;

        // Paint from bottom-most to top-most (CSS order: first shadow is on top).
        for shadow in box_shadow.iter().filter(|s| s.inset).rev() {
            let color = shadow.base.color.resolve_to_absolute(&current_color).as_srgb_color();
            if color.components[3] <= 0.0 {
                continue;
            }
            let x = shadow.base.horizontal.px() as f64 * self.scale;
            let y = shadow.base.vertical.px() as f64 * self.scale;
            let blur_px = (shadow.base.blur.px() as f64 * self.scale).max(0.0);
            let spread = shadow.spread.px() as f64 * self.scale;

            let hole_rect = (self.frame.padding_box + Vec2::new(x, y)).inflate(-spread, -spread);
            let hole_path = if hole_rect.width() > 0.0 && hole_rect.height() > 0.0 {
                // CSS Backgrounds 3 §7.1.1: inset spread shrinks inner corner radii
                // (never turning a sharp 0px corner into a rounded corner!).
                let tl = adjust_spread_radius(tl_pad, -spread);
                let tr = adjust_spread_radius(tr_pad, -spread);
                let br = adjust_spread_radius(br_pad, -spread);
                let bl = adjust_spread_radius(bl_pad, -spread);
                Some(rounded_rect_path(hole_rect, tl, tr, br, bl))
            } else {
                None
            };

            if blur_px < 0.5 {
                // Fast sharp-inset path (e.g. Tailwind `ring-inset` / 1px inner highlights).
                let reach = x.abs() + y.abs() + spread.abs() + 2.0;
                let mut combined = self.frame.padding_box.inflate(reach, reach).to_path(0.1);
                if let Some(ref hp) = hole_path {
                    combined.extend(hp.elements().iter().copied());
                }
                scene.push_clip_layer(self.transform, &padding_box_path);
                scene.fill(Fill::EvenOdd, self.transform, color, None, &combined);
                scene.pop_layer();
            } else {
                scene.draw_inset_box_shadow(
                    self.transform,
                    &padding_box_path,
                    hole_path.as_ref(),
                    color,
                    blur_px,
                );
            }
        }
    }
}
