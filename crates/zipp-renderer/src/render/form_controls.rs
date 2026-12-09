//! Native form control rendering: checkboxes, radio buttons, range sliders,
//! color swatches, `<progress>`, `<meter>`, and `<select>` dropdowns.
use super::ElementCx;
use crate::color::{Color, ToColorColor as _};
use anyrender::PaintScene;
use kurbo::{Affine, BezPath, Cap, Circle, Join, Point, Rect, RoundedRect, Stroke};
use peniko::Fill;
use style::dom::TElement as _;
use style::values::computed::Appearance;
use style::values::generics::color::ColorOrAuto;
use zipp_dom::local_name;

impl ElementCx<'_> {
    /// Resolve CSS `accent-color`, defaulting to browser accent blue (`#0075ff` in light
    /// mode, `#60a5fa` in dark mode) or neutral gray when disabled.
    fn resolve_accent_color(&self, disabled: bool) -> Color {
        if disabled {
            return Color::from_rgba8(180, 184, 192, 255);
        }
        let current_color = self.style.clone_color();
        match &self.style.get_inherited_ui().accent_color {
            ColorOrAuto::Color(c) => c.resolve_to_absolute(&current_color).as_srgb_color(),
            ColorOrAuto::Auto => {
                // Adapt auto accent blue for dark vs light text color context.
                let tc = current_color.as_srgb_color().to_rgba8();
                let text_lum = 0.2126 * (tc.r as f32 / 255.0)
                    + 0.7152 * (tc.g as f32 / 255.0)
                    + 0.0722 * (tc.b as f32 / 255.0);
                if text_lum > 0.55 {
                    Color::from_rgba8(96, 165, 250, 255)
                } else {
                    Color::from_rgba8(0, 117, 255, 255)
                }
            }
        }
    }

    /// A select's arrow, at its right, in its text colour -- suppressed when the
    /// author sets `appearance: none` or paints their own `background-image`.
    pub(super) fn draw_select_arrow(&self, scene: &mut impl PaintScene) {
        use style::values::generics::image::GenericImage;
        if self.node.local_name() != "select" {
            return;
        }
        if self.style.get_box().appearance == Appearance::None {
            return;
        }
        let background = self.style.get_background();
        if background
            .background_image
            .0
            .iter()
            .any(|image| !matches!(image, GenericImage::None))
        {
            return;
        }
        let color = self.style.clone_color().as_srgb_color();
        let frame = self.frame.border_box;
        let s = self.scale;
        if frame.width() < 24.0 * s || frame.height() < 8.0 * s {
            return;
        }
        let (cx, cy) = (frame.x1 - 13.0 * s, frame.center().y);
        let (w, h) = (4.0 * s, 2.4 * s);
        let mut path = BezPath::new();
        path.move_to((cx - w, cy - h));
        path.line_to((cx, cy + h));
        path.line_to((cx + w, cy - h));
        let stroke = Stroke::new(1.6 * s).with_caps(Cap::Round).with_join(Join::Round);
        scene.stroke(&stroke, self.transform, color, None, &path);
    }

    pub(super) fn draw_input(&self, scene: &mut impl PaintScene) {
        let local = self.node.local_name();
        let appearance_none = self.style.get_box().appearance == Appearance::None;

        if local == "input"
            && self
                .node
                .attr(local_name!("type"))
                .is_some_and(|t| t.eq_ignore_ascii_case("color"))
        {
            // Like Chrome/Firefox (`::-webkit-color-swatch` / `::-moz-color-swatch`),
            // `<input type="color">` still renders its inner color swatch inside the
            // content box when `appearance: none` strips only the outer chrome.
            self.draw_color_input(scene);
            return;
        }
        if appearance_none {
            return;
        }

        if local == "progress" {
            self.draw_progress(scene);
            return;
        }
        if local == "meter" {
            self.draw_meter(scene);
            return;
        }
        if local != "input" {
            return;
        }

        let type_attr = self
            .node
            .attr(local_name!("type"))
            .map(|s| s.to_ascii_lowercase());
        let disabled = self
            .node
            .element_state
            .contains(zipp_dom::ElementState::DISABLED)
            || self.node.attr(local_name!("disabled")).is_some();
        let accent_color = self.resolve_accent_color(disabled);

        match type_attr.as_deref() {
            Some("checkbox") => {
                let checked = self.element.checkbox_input_checked().unwrap_or(false);
                let indeterminate = self
                    .node
                    .element_state
                    .contains(zipp_dom::ElementState::INDETERMINATE);
                draw_checkbox(
                    scene,
                    checked,
                    indeterminate,
                    self.frame.border_box,
                    self.transform,
                    accent_color,
                    self.scale,
                );
            }
            Some("radio") => {
                let checked = self.element.checkbox_input_checked().unwrap_or(false);
                draw_radio_button(
                    scene,
                    checked,
                    self.frame.border_box,
                    self.transform,
                    accent_color,
                    self.scale,
                );
            }
            Some("range") => {
                self.draw_range_slider(scene, accent_color, disabled);
            }
            _ => {}
        }
    }

    fn draw_range_slider(&self, scene: &mut impl PaintScene, accent_color: Color, disabled: bool) {
        let box_rect = self.frame.content_box;
        if box_rect.width() <= 4.0 || box_rect.height() <= 2.0 {
            return;
        }
        let min = self
            .node
            .attr(local_name!("min"))
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
        let max = self
            .node
            .attr(local_name!("max"))
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(100.0);
        let max = if max < min { min } else { max };
        let val = self
            .node
            .attr(local_name!("value"))
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or((min + max) * 0.5)
            .clamp(min, max);
        let frac = if (max - min).abs() > 1e-9 {
            ((val - min) / (max - min)).clamp(0.0, 1.0)
        } else {
            0.5
        };

        let s = self.scale;
        let thumb_r = (6.5 * s).min(box_rect.height() * 0.48).max(3.0);
        let track_h = (4.0 * s).min(box_rect.height() * 0.4).max(2.0);
        let cy = box_rect.center().y;
        let track_x0 = box_rect.x0 + thumb_r;
        let track_x1 = (box_rect.x1 - thumb_r).max(track_x0);
        let track_rect = Rect::new(track_x0, cy - track_h * 0.5, track_x1, cy + track_h * 0.5);
        let track_rr = track_rect.to_rounded_rect(track_h * 0.5);
        let track_bg = Color::from_rgba8(205, 210, 218, 255);
        scene.fill(Fill::NonZero, self.transform, track_bg, None, &track_rr);

        let thumb_cx = track_x0 + (track_x1 - track_x0) * frac;
        if thumb_cx > track_x0 + 0.5 {
            let fill_rect = Rect::new(track_x0, cy - track_h * 0.5, thumb_cx, cy + track_h * 0.5);
            let fill_rr = fill_rect.to_rounded_rect(track_h * 0.5);
            scene.fill(Fill::NonZero, self.transform, accent_color, None, &fill_rr);
        }

        let thumb = Circle::new(Point::new(thumb_cx, cy), thumb_r);
        let thumb_fill = if disabled {
            Color::from_rgba8(180, 184, 192, 255)
        } else {
            accent_color
        };
        scene.fill(Fill::NonZero, self.transform, thumb_fill, None, &thumb);
        scene.stroke(
            &Stroke::new(1.0 * s),
            self.transform,
            Color::from_rgba8(255, 255, 255, 220),
            None,
            &thumb,
        );
    }

    fn draw_color_input(&self, scene: &mut impl PaintScene) {
        let swatch_rect = self.frame.content_box;
        if swatch_rect.width() <= 1.0 || swatch_rect.height() <= 1.0 {
            return;
        }
        let color = self
            .node
            .attr(local_name!("value"))
            .and_then(parse_hex_color)
            .unwrap_or(Color::BLACK);
        let radius = (4.0 * self.scale).min(swatch_rect.width().min(swatch_rect.height()) * 0.25);
        let rr = swatch_rect.to_rounded_rect(radius);
        scene.fill(Fill::NonZero, self.transform, color, None, &rr);
    }

    fn draw_progress(&self, scene: &mut impl PaintScene) {
        let r = self.frame.content_box;
        if r.width() <= 2.0 || r.height() <= 2.0 {
            return;
        }
        let max = self
            .node
            .attr(local_name!("max"))
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(1.0);
        let val_opt = self
            .node
            .attr(local_name!("value"))
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0);
        let radius = (r.height() * 0.5).min(6.0 * self.scale);
        let track = r.to_rounded_rect(radius);
        scene.fill(
            Fill::NonZero,
            self.transform,
            Color::from_rgba8(226, 232, 240, 255),
            None,
            &track,
        );
        let accent = self.resolve_accent_color(false);
        if let Some(val) = val_opt {
            let frac = (val / max).clamp(0.0, 1.0);
            let fw = r.width() * frac;
            if fw > 0.5 {
                let fill = Rect::new(r.x0, r.y0, r.x0 + fw, r.y1).to_rounded_rect(radius);
                scene.fill(Fill::NonZero, self.transform, accent, None, &fill);
            }
        } else {
            // Indeterminate progress: centered 30% bar.
            let fw = r.width() * 0.3;
            let fx = r.x0 + (r.width() - fw) * 0.5;
            let fill = Rect::new(fx, r.y0, fx + fw, r.y1).to_rounded_rect(radius);
            scene.fill(Fill::NonZero, self.transform, accent, None, &fill);
        }
    }

    fn draw_meter(&self, scene: &mut impl PaintScene) {
        let r = self.frame.content_box;
        if r.width() <= 2.0 || r.height() <= 2.0 {
            return;
        }
        let min = self
            .node
            .attr(local_name!("min"))
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
        let max = self
            .node
            .attr(local_name!("max"))
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(1.0)
            .max(min);
        let val = self
            .node
            .attr(local_name!("value"))
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
            .clamp(min, max);
        let low = self
            .node
            .attr(local_name!("low"))
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(min)
            .clamp(min, max);
        let high = self
            .node
            .attr(local_name!("high"))
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(max)
            .clamp(low, max);
        let optimum = self
            .node
            .attr(local_name!("optimum"))
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or((min + max) * 0.5)
            .clamp(min, max);

        // HTML §4.10.14 meter region color (green = optimum, amber = suboptimal, red = far).
        let region = |v: f64| -> i32 {
            if v < low {
                0
            } else if v > high {
                2
            } else {
                1
            }
        };
        let dist = (region(val) - region(optimum)).abs();
        let bar_color = match dist {
            0 => Color::from_rgba8(22, 163, 74, 255),
            1 => Color::from_rgba8(234, 179, 8, 255),
            _ => Color::from_rgba8(220, 38, 38, 255),
        };
        let radius = (r.height() * 0.5).min(6.0 * self.scale);
        let track = r.to_rounded_rect(radius);
        scene.fill(
            Fill::NonZero,
            self.transform,
            Color::from_rgba8(226, 232, 240, 255),
            None,
            &track,
        );
        let frac = if (max - min).abs() > 1e-9 {
            ((val - min) / (max - min)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let fw = r.width() * frac;
        if fw > 0.5 {
            let fill = Rect::new(r.x0, r.y0, r.x0 + fw, r.y1).to_rounded_rect(radius);
            scene.fill(Fill::NonZero, self.transform, bar_color, None, &fill);
        }
    }
}

fn parse_hex_color(s: &str) -> Option<Color> {
    let hex = s.trim().strip_prefix('#')?;
    if !hex.is_ascii() {
        return None;
    }
    if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(Color::from_rgba8(r, g, b, 255))
    } else if hex.len() == 3 {
        let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
        let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
        let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
        Some(Color::from_rgba8(r, g, b, 255))
    } else {
        None
    }
}

fn draw_checkbox(
    scene: &mut impl PaintScene,
    checked: bool,
    indeterminate: bool,
    border_box: Rect,
    transform: Affine,
    accent_color: Color,
    dpr: f64,
) {
    let side = border_box.width().min(border_box.height());
    if side <= 1.0 {
        return;
    }
    let center = border_box.center();
    let square = Rect::from_center_size(center, (side, side));
    let frame = RoundedRect::from_rect(square, (side * 0.18).max(1.5 * dpr));

    let c = accent_color.to_rgba8();
    let lum = 0.2126 * (c.r as f32 / 255.0)
        + 0.7152 * (c.g as f32 / 255.0)
        + 0.0722 * (c.b as f32 / 255.0);
    let fg_color = if lum > 0.7 {
        Color::from_rgba8(15, 23, 42, 255)
    } else {
        Color::WHITE
    };

    if indeterminate {
        scene.fill(Fill::NonZero, transform, accent_color, None, &frame);
        let mut path = BezPath::new();
        path.move_to((square.x0 + side * 0.24, center.y));
        path.line_to((square.x1 - side * 0.24, center.y));
        let stroke = Stroke::new((side * 0.15).max(1.5 * dpr)).with_caps(Cap::Round);
        scene.stroke(&stroke, transform, fg_color, None, &path);
    } else if checked {
        scene.fill(Fill::NonZero, transform, accent_color, None, &frame);
        // Properly centered checkmark scaled relative to the checkbox square at any DPR.
        let mut path = BezPath::new();
        path.move_to((square.x0 + side * 0.22, square.y0 + side * 0.52));
        path.line_to((square.x0 + side * 0.42, square.y0 + side * 0.72));
        path.line_to((square.x0 + side * 0.78, square.y0 + side * 0.28));
        let stroke = Stroke::new((side * 0.15).max(1.5 * dpr))
            .with_caps(Cap::Round)
            .with_join(Join::Round);
        scene.stroke(&stroke, transform, fg_color, None, &path);
    } else {
        let border_color = Color::from_rgba8(118, 118, 118, 255);
        scene.fill(Fill::NonZero, transform, Color::WHITE, None, &frame);
        let stroke_w = (1.0 * dpr).max(1.0);
        let inset = RoundedRect::from_rect(
            square.inset(stroke_w * 0.5),
            (side * 0.18 - stroke_w * 0.5).max(1.0),
        );
        scene.stroke(&Stroke::new(stroke_w), transform, border_color, None, &inset);
    }
}

fn draw_radio_button(
    scene: &mut impl PaintScene,
    checked: bool,
    border_box: Rect,
    transform: Affine,
    accent_color: Color,
    dpr: f64,
) {
    let side = border_box.width().min(border_box.height());
    if side <= 1.0 {
        return;
    }
    let center = border_box.center();
    let r_outer = side * 0.5;
    let ring_w = (1.5 * dpr).min(r_outer * 0.3);
    let outer_circle = Circle::new(center, r_outer);
    let inner_bg = Circle::new(center, (r_outer - ring_w).max(0.5));
    let inner_dot = Circle::new(center, r_outer * 0.5);
    if checked {
        scene.fill(Fill::NonZero, transform, accent_color, None, &outer_circle);
        scene.fill(Fill::NonZero, transform, Color::WHITE, None, &inner_bg);
        scene.fill(Fill::NonZero, transform, accent_color, None, &inner_dot);
    } else {
        let border_color = Color::from_rgba8(118, 118, 118, 255);
        scene.fill(Fill::NonZero, transform, border_color, None, &outer_circle);
        scene.fill(Fill::NonZero, transform, Color::WHITE, None, &inner_bg);
    }
}
