use crate::color::{Color, ToColorColor};
use color::DynamicColor;
use kurbo::{self, Affine, Point, Rect, Vec2};
use peniko::{self, ColorStop, Gradient, LinearGradientPosition, SweepGradientPosition};
use style::color::AbsoluteColor;
use style::{
    OwnedSlice,
    values::{
        computed::{
            Angle, AngleOrPercentage, CSSPixelLength, Gradient as StyloGradient, LengthPercentage,
            LineDirection, Percentage,
        },
        generics::{
            NonNegative,
            color::GenericColor,
            image::{
                EndingShape, GenericCircle, GenericEllipse, GenericEndingShape, GenericGradient,
                GenericGradientItem, GradientFlags, ShapeExtent,
            },
            position::GenericPosition,
        },
        specified::{
            percentage::ToPercentage,
            position::{HorizontalPositionKeyword, VerticalPositionKeyword},
        },
    },
};

type GradientItem<T> = GenericGradientItem<GenericColor<Percentage>, T>;
type LinearGradient<'a> = (
    &'a LineDirection,
    &'a [GradientItem<LengthPercentage>],
    GradientFlags,
);
type RadialGradient<'a> = (
    &'a EndingShape<NonNegative<CSSPixelLength>, NonNegative<LengthPercentage>>,
    &'a GenericPosition<LengthPercentage, LengthPercentage>,
    &'a OwnedSlice<GenericGradientItem<GenericColor<Percentage>, LengthPercentage>>,
    GradientFlags,
);
type ConicGradient<'a> = (
    &'a Angle,
    &'a GenericPosition<LengthPercentage, LengthPercentage>,
    &'a OwnedSlice<GenericGradientItem<GenericColor<Percentage>, AngleOrPercentage>>,
    GradientFlags,
);

#[inline]
pub(crate) fn to_peniko_gradient(
    gradient: &StyloGradient,
    origin_rect: Rect,
    bounding_box: Rect,
    scale: f64,
    current_color: &AbsoluteColor,
) -> (peniko::Gradient, Option<Affine>) {
    let (mut gradient, transform) = match gradient {
        // https://developer.mozilla.org/en-US/docs/Web/CSS/gradient/linear-gradient
        GenericGradient::Linear {
            direction,
            color_interpolation_method,
            items,
            flags,
            ..
        } => {
            let mut res = linear_gradient(
                (direction, items, *flags),
                origin_rect,
                bounding_box,
                scale,
                current_color,
            );
            subdivide_color_space_stops(&mut res.0, *color_interpolation_method);
            res
        }
        GenericGradient::Radial {
            shape,
            position,
            color_interpolation_method,
            items,
            flags,
            ..
        } => {
            let mut res = radial_gradient(
                (shape, position, items, *flags),
                origin_rect,
                scale,
                current_color,
            );
            subdivide_color_space_stops(&mut res.0, *color_interpolation_method);
            res
        }
        GenericGradient::Conic {
            angle,
            position,
            color_interpolation_method,
            items,
            flags,
            ..
        } => {
            let mut res = conic_gradient(
                (angle, position, items, *flags),
                origin_rect,
                scale,
                current_color,
            );
            subdivide_color_space_stops(&mut res.0, *color_interpolation_method);
            res
        }
    };
    clamp_and_normalize_non_repeating_stops(&mut gradient);
    (gradient, transform)
}

/// Subdivide gradient stops in perceptual/polar CSS color spaces (`in oklab`, `in oklch`,
/// `in hsl`, `in hwb`, `in lab`, `in lch`, `in srgb-linear`, `in display-p3`) so TinySkia's
/// sRGB shader renders Tailwind v4 and CSS Color 4 gradients accurately.
fn subdivide_color_space_stops(
    gradient: &mut peniko::Gradient,
    method: style::color::mix::ColorInterpolationMethod,
) {
    use style::color::ColorSpace as SC;
    use style::color::mix::HueInterpolationMethod as SH;

    if matches!(method.space, SC::Srgb) || gradient.stops.len() < 2 {
        return;
    }

    let cs = match method.space {
        SC::Srgb => return,
        SC::SrgbLinear => color::ColorSpaceTag::LinearSrgb,
        SC::Lab => color::ColorSpaceTag::Lab,
        SC::Lch => color::ColorSpaceTag::Lch,
        SC::Oklab => color::ColorSpaceTag::Oklab,
        SC::Oklch => color::ColorSpaceTag::Oklch,
        SC::Hsl => color::ColorSpaceTag::Hsl,
        SC::Hwb => color::ColorSpaceTag::Hwb,
        SC::DisplayP3 => color::ColorSpaceTag::DisplayP3,
        SC::A98Rgb => color::ColorSpaceTag::A98Rgb,
        SC::ProphotoRgb => color::ColorSpaceTag::ProphotoRgb,
        SC::Rec2020 => color::ColorSpaceTag::Rec2020,
        SC::XyzD50 => color::ColorSpaceTag::XyzD50,
        SC::XyzD65 => color::ColorSpaceTag::XyzD65,
        _ => color::ColorSpaceTag::Oklab,
    };
    let hue = match method.hue {
        SH::Shorter => color::HueDirection::Shorter,
        SH::Longer => color::HueDirection::Longer,
        SH::Increasing => color::HueDirection::Increasing,
        SH::Decreasing => color::HueDirection::Decreasing,
        SH::Specified => color::HueDirection::Shorter,
    };

    const SUBSTEPS: usize = 8;
    let orig = gradient.stops.clone();
    let mut out: Vec<peniko::ColorStop> = Vec::with_capacity(orig.len() * SUBSTEPS);
    for (idx, pair) in orig.windows(2).enumerate() {
        let a = pair[0];
        let b = pair[1];
        if idx == 0 {
            out.push(a);
        }
        let span = b.offset - a.offset;
        if span > 1e-4 && a.color != b.color {
            let interp = a.color.interpolate(b.color, cs, hue);
            for step in 1..SUBSTEPS {
                let t = step as f32 / SUBSTEPS as f32;
                let c = interp.eval(t).convert(color::ColorSpaceTag::Srgb);
                out.push(peniko::ColorStop {
                    color: c,
                    offset: a.offset + span * t,
                });
            }
        }
        out.push(b);
    }
    gradient.stops = out.as_slice().into();
}

/// For non-repeating gradients containing stops outside `[0.0, 1.0]` (e.g.
/// `linear-gradient(red -50%, blue 150%)`), interpolate exact boundary colors at
/// `0.0` and `1.0` instead of letting `tiny-skia` blindly clamp them to the ends.
fn clamp_and_normalize_non_repeating_stops(gradient: &mut peniko::Gradient) {
    if gradient.extend == peniko::Extend::Repeat || gradient.stops.len() < 2 {
        return;
    }
    let has_oob = gradient
        .stops
        .iter()
        .any(|s| s.offset < 0.0 || s.offset > 1.0);
    if !has_oob {
        return;
    }

    let lerp_color = |a: DynamicColor, b: DynamicColor, t: f32| -> DynamicColor {
        let ca = a.to_alpha_color::<color::Srgb>().components;
        let cb = b.to_alpha_color::<color::Srgb>().components;
        // Premultiplied sRGB interpolation
        let pa = [ca[0] * ca[3], ca[1] * ca[3], ca[2] * ca[3], ca[3]];
        let pb = [cb[0] * cb[3], cb[1] * cb[3], cb[2] * cb[3], cb[3]];
        let p = [
            pa[0] + (pb[0] - pa[0]) * t,
            pa[1] + (pb[1] - pa[1]) * t,
            pa[2] + (pb[2] - pa[2]) * t,
            pa[3] + (pb[3] - pa[3]) * t,
        ];
        let alpha = p[3].clamp(0.0, 1.0);
        let rgba = if alpha > 1e-6 {
            [p[0] / alpha, p[1] / alpha, p[2] / alpha, alpha]
        } else {
            [0.0, 0.0, 0.0, 0.0]
        };
        DynamicColor::from_alpha_color(Color::new(rgba))
    };

    let sample_at = |stops: &[peniko::ColorStop], pos: f32| -> DynamicColor {
        if pos <= stops[0].offset {
            return stops[0].color;
        }
        if pos >= stops.last().unwrap().offset {
            return stops.last().unwrap().color;
        }
        for pair in stops.windows(2) {
            if pos >= pair[0].offset && pos <= pair[1].offset {
                let d = pair[1].offset - pair[0].offset;
                if d <= 1e-6 {
                    return pair[1].color;
                }
                return lerp_color(pair[0].color, pair[1].color, (pos - pair[0].offset) / d);
            }
        }
        stops.last().unwrap().color
    };

    let orig = gradient.stops.clone();
    let mut clipped: Vec<peniko::ColorStop> = Vec::with_capacity(orig.len() + 2);
    clipped.push(peniko::ColorStop {
        color: sample_at(&orig, 0.0),
        offset: 0.0,
    });
    for stop in orig.iter() {
        if stop.offset > 0.0 && stop.offset < 1.0 {
            clipped.push(*stop);
        }
    }
    clipped.push(peniko::ColorStop {
        color: sample_at(&orig, 1.0),
        offset: 1.0,
    });
    gradient.stops = clipped.as_slice().into();
}

#[inline]
fn linear_gradient(
    gradient: LinearGradient,
    rect: Rect,
    _bounding_box: Rect,
    scale: f64,
    current_color: &AbsoluteColor,
) -> (peniko::Gradient, Option<Affine>) {
    let (direction, items, flags) = gradient;

    let center = rect.center();
    let (start, end) = match direction {
        LineDirection::Angle(angle) => {
            let angle = -angle.radians64() + std::f64::consts::PI;
            let offset_length =
                rect.width() / 2.0 * angle.sin().abs() + rect.height() / 2.0 * angle.cos().abs();
            let offset_vec = Vec2::new(angle.sin(), angle.cos()) * offset_length;
            (center - offset_vec, center + offset_vec)
        }
        LineDirection::Horizontal(horizontal) => {
            let start = Point::new(rect.x0, rect.y0 + rect.height() / 2.0);
            let end = Point::new(rect.x1, rect.y0 + rect.height() / 2.0);
            match horizontal {
                HorizontalPositionKeyword::Right => (start, end),
                HorizontalPositionKeyword::Left => (end, start),
            }
        }
        LineDirection::Vertical(vertical) => {
            let start = Point::new(rect.x0 + rect.width() / 2.0, rect.y0);
            let end = Point::new(rect.x0 + rect.width() / 2.0, rect.y1);
            match vertical {
                VerticalPositionKeyword::Top => (end, start),
                VerticalPositionKeyword::Bottom => (start, end),
            }
        }
        LineDirection::Corner(horizontal, vertical) => {
            // CSS Images 3 §3.2.1 ("magic corners"): the gradient line is perpendicular
            // to the diagonal connecting the two adjacent corners, NOT the corner-to-corner
            // line itself (`angle = atan2(h, w)` rather than `atan2(w, h)`).
            let sx = match horizontal {
                HorizontalPositionKeyword::Right => 1.0,
                HorizontalPositionKeyword::Left => -1.0,
            };
            let sy = match vertical {
                VerticalPositionKeyword::Top => -1.0,
                VerticalPositionKeyword::Bottom => 1.0,
            };
            let dir = Vec2::new(sx * rect.height(), sy * rect.width());
            let len = dir.hypot();
            if len > 1e-6 {
                let unit = dir / len;
                let offset_length =
                    rect.width() / 2.0 * unit.x.abs() + rect.height() / 2.0 * unit.y.abs();
                let offset_vec = unit * offset_length;
                (center - offset_vec, center + offset_vec)
            } else {
                (center, center)
            }
        }
    };

    let gradient_length = CSSPixelLength::new((start.distance(end) / scale) as f32);
    let repeating = flags.contains(GradientFlags::REPEATING);

    let mut gradient = peniko::Gradient::new_linear(start, end).with_extend(if repeating {
        peniko::Extend::Repeat
    } else {
        peniko::Extend::Pad
    });

    let (first_offset, last_offset) = resolve_length_color_stops(
        current_color,
        items,
        gradient_length,
        &mut gradient,
        repeating,
    );
    if repeating && gradient.stops.len() > 1 {
        gradient.kind = peniko::GradientKind::Linear(LinearGradientPosition {
            start: start + (end - start) * first_offset as f64,
            end: end + (start - end) * (1.0 - last_offset) as f64,
        });
    }

    (gradient, None)
}

#[inline]
fn radial_gradient(
    gradient: RadialGradient,
    rect: Rect,
    scale: f64,
    current_color: &AbsoluteColor,
) -> (peniko::Gradient, Option<Affine>) {
    let (shape, position, items, flags) = gradient;
    let repeating = flags.contains(GradientFlags::REPEATING);

    let mut gradient = peniko::Gradient::new_radial((0.0, 0.0), 1.0).with_extend(if repeating {
        peniko::Extend::Repeat
    } else {
        peniko::Extend::Pad
    });

    let inv_scale = if scale > 0.0 { 1.0 / scale } else { 1.0 };
    let (width_px, height_px) = (
        position
            .horizontal
            .resolve(CSSPixelLength::new((rect.width() * inv_scale) as f32))
            .px() as f64
            * scale,
        position
            .vertical
            .resolve(CSSPixelLength::new((rect.height() * inv_scale) as f32))
            .px() as f64
            * scale,
    );

    let dx_near = width_px.abs().min((rect.width() - width_px).abs());
    let dx_far = width_px.abs().max((rect.width() - width_px).abs());
    let dy_near = height_px.abs().min((rect.height() - height_px).abs());
    let dy_far = height_px.abs().max((rect.height() - height_px).abs());

    let gradient_scale: Option<Vec2> = match shape {
        GenericEndingShape::Circle(circle) => {
            let radius_px = match circle {
                GenericCircle::Extent(extent) => match extent {
                    ShapeExtent::FarthestSide => dx_far.max(dy_far),
                    ShapeExtent::ClosestSide => dx_near.min(dy_near),
                    ShapeExtent::FarthestCorner => dx_far.hypot(dy_far),
                    ShapeExtent::ClosestCorner => dx_near.hypot(dy_near),
                    _ => 0.0,
                },
                GenericCircle::Radius(radius) => radius.0.px() as f64 * scale,
            };
            Some(Vec2::new(radius_px, radius_px))
        }
        GenericEndingShape::Ellipse(ellipse) => match ellipse {
            GenericEllipse::Extent(extent) => match extent {
                ShapeExtent::FarthestCorner | ShapeExtent::FarthestSide => {
                    let mut radii = Vec2::new(dx_far, dy_far);
                    if *extent == ShapeExtent::FarthestCorner {
                        radii *= 2.0_f64.sqrt();
                    }
                    Some(radii)
                }
                ShapeExtent::ClosestCorner | ShapeExtent::ClosestSide => {
                    let mut radii = Vec2::new(dx_near, dy_near);
                    if *extent == ShapeExtent::ClosestCorner {
                        radii *= 2.0_f64.sqrt();
                    }
                    Some(radii)
                }
                _ => None,
            },
            GenericEllipse::Radii(x, y) => Some(Vec2::new(
                x.0.resolve(CSSPixelLength::new((rect.width() * inv_scale) as f32))
                    .px() as f64
                    * scale,
                y.0.resolve(CSSPixelLength::new((rect.height() * inv_scale) as f32))
                    .px() as f64
                    * scale,
            )),
        },
    };

    let gradient_transform = {
        // If the gradient has no valid scale, we don't need to calculate the color stops
        if let Some(gradient_scale) = gradient_scale {
            let (first_offset, last_offset) = resolve_length_color_stops(
                current_color,
                items,
                CSSPixelLength::new((gradient_scale.x * inv_scale) as f32),
                &mut gradient,
                repeating,
            );
            let rep_scale = if repeating && gradient.stops.len() >= 2 {
                let span = (last_offset - first_offset).max(1e-6);
                // `resolve_length_color_stops` already normalized stops to `[0, 1]` over `span`.
                // When `first_offset != 0`, rotate periodic stops by `phase = (first_offset / span) mod 1`
                // so `r = first_offset` samples stop 0.0 and `r = last_offset` samples stop 1.0.
                let phase = (first_offset / span).rem_euclid(1.0);
                if phase > 1e-4 && (1.0 - phase) > 1e-4 {
                    let orig = gradient.stops.clone();
                    let cut = 1.0 - phase;
                    let sample_orig = |u: f32| -> DynamicColor {
                        if u <= orig[0].offset {
                            return orig[0].color;
                        }
                        if u >= orig.last().unwrap().offset {
                            return orig.last().unwrap().color;
                        }
                        for pair in orig.windows(2) {
                            if u >= pair[0].offset && u <= pair[1].offset {
                                let d = pair[1].offset - pair[0].offset;
                                if d <= 1e-6 {
                                    return pair[1].color;
                                }
                                let t = (u - pair[0].offset) / d;
                                let a = pair[0].color.to_alpha_color::<color::Srgb>().components;
                                let b = pair[1].color.to_alpha_color::<color::Srgb>().components;
                                let pa = [a[0] * a[3], a[1] * a[3], a[2] * a[3], a[3]];
                                let pb = [b[0] * b[3], b[1] * b[3], b[2] * b[3], b[3]];
                                let p = [
                                    pa[0] + (pb[0] - pa[0]) * t,
                                    pa[1] + (pb[1] - pa[1]) * t,
                                    pa[2] + (pb[2] - pa[2]) * t,
                                    pa[3] + (pb[3] - pa[3]) * t,
                                ];
                                let al = p[3].clamp(0.0, 1.0);
                                let rgba = if al > 1e-6 {
                                    [p[0] / al, p[1] / al, p[2] / al, al]
                                } else {
                                    [0.0; 4]
                                };
                                return DynamicColor::from_alpha_color(Color::new(rgba));
                            }
                        }
                        orig.last().unwrap().color
                    };
                    let seam_color = sample_orig(cut);
                    let mut rotated: Vec<peniko::ColorStop> = Vec::with_capacity(orig.len() + 2);
                    rotated.push(peniko::ColorStop { color: seam_color, offset: 0.0 });
                    for s in orig.iter() {
                        if s.offset > cut && s.offset <= 1.0 {
                            rotated.push(peniko::ColorStop {
                                color: s.color,
                                offset: (s.offset - cut).clamp(0.0, 1.0),
                            });
                        }
                    }
                    for s in orig.iter() {
                        if s.offset >= 0.0 && s.offset < cut {
                            rotated.push(peniko::ColorStop {
                                color: s.color,
                                offset: (s.offset + phase).clamp(0.0, 1.0),
                            });
                        }
                    }
                    rotated.push(peniko::ColorStop { color: seam_color, offset: 1.0 });
                    gradient.stops = rotated.as_slice().into();
                }
                span as f64
            } else {
                1.0
            };
            Some(
                Affine::scale_non_uniform(
                    gradient_scale.x * rep_scale,
                    gradient_scale.y * rep_scale,
                )
                .then_translate(get_translation(position, rect, scale)),
            )
        } else {
            None
        }
    };

    (gradient, gradient_transform)
}

#[inline]
fn conic_gradient(
    gradient: ConicGradient,
    rect: Rect,
    scale: f64,
    current_color: &AbsoluteColor,
) -> (peniko::Gradient, Option<Affine>) {
    let (angle, position, items, flags) = gradient;

    let repeating = flags.contains(GradientFlags::REPEATING);
    let mut gradient = peniko::Gradient::new_sweep((0.0, 0.0), 0.0, std::f32::consts::PI * 2.0)
        .with_extend(if repeating {
            peniko::Extend::Repeat
        } else {
            peniko::Extend::Pad
        });

    let (first_offset, last_offset) = resolve_angle_color_stops(
        current_color,
        items,
        CSSPixelLength::new(1.0),
        &mut gradient,
        repeating,
    );
    if repeating && gradient.stops.len() >= 2 {
        gradient.kind = peniko::GradientKind::Sweep(SweepGradientPosition {
            center: Point::new(0.0, 0.0),
            start_angle: std::f32::consts::PI * 2.0 * first_offset,
            end_angle: std::f32::consts::PI * 2.0 * last_offset,
        });
    }

    let gradient_transform = Some(
        Affine::rotate(angle.radians() as f64 - std::f64::consts::PI / 2.0)
            .then_translate(get_translation(position, rect, scale)),
    );

    (gradient, gradient_transform)
}

#[inline]
fn resolve_length_color_stops(
    current_color: &AbsoluteColor,
    items: &[GradientItem<LengthPercentage>],
    gradient_length: CSSPixelLength,
    gradient: &mut Gradient,
    repeating: bool,
) -> (f32, f32) {
    resolve_color_stops(
        current_color,
        items,
        gradient_length,
        gradient,
        repeating,
        |gradient_length: CSSPixelLength, position: &LengthPercentage| -> Option<f32> {
            position
                .to_percentage_of(gradient_length)
                .map(|percentage| percentage.to_percentage())
        },
    )
}

#[inline]
fn resolve_color_stops<T>(
    current_color: &AbsoluteColor,
    items: &[GradientItem<T>],
    gradient_length: CSSPixelLength,
    gradient: &mut Gradient,
    repeating: bool,
    item_resolver: impl Fn(CSSPixelLength, &T) -> Option<f32>,
) -> (f32, f32) {
    // CSS Images 3 §3.4.3 color stop fixup:
    // 1. Collect stops with optional explicit positions + preceding interpolation hints.
    // 2. Default first stop to 0.0 and last stop to 1.0 if omitted.
    // 3. Clamp each explicit stop so positions are monotonically non-decreasing.
    // 4. Evenly distribute any contiguous run of omitted stops between their
    //    nearest positioned neighbors.
    struct RawStop {
        color: DynamicColor,
        offset: Option<f32>,
        hint: Option<f32>,
    }

    let mut raw: Vec<RawStop> = Vec::with_capacity(items.len());
    let mut pending_hint: Option<f32> = None;

    for item in items.iter() {
        match item {
            GenericGradientItem::SimpleColorStop(color) => {
                raw.push(RawStop {
                    color: color.resolve_to_absolute(current_color).as_dynamic_color(),
                    offset: None,
                    hint: pending_hint.take(),
                });
            }
            GenericGradientItem::ComplexColorStop { color, position } => {
                let offset = item_resolver(gradient_length, position);
                raw.push(RawStop {
                    color: color.resolve_to_absolute(current_color).as_dynamic_color(),
                    offset,
                    hint: pending_hint.take(),
                });
            }
            GenericGradientItem::InterpolationHint(position) => {
                pending_hint = item_resolver(gradient_length, position);
            }
        }
    }

    if raw.is_empty() {
        return (0.0, 1.0);
    }
    if raw[0].offset.is_none() {
        raw[0].offset = Some(0.0);
    }
    if raw.len() > 1 && raw.last().unwrap().offset.is_none() {
        raw.last_mut().unwrap().offset = Some(1.0);
    }

    // Step 3: enforce monotonic non-decreasing explicit positions.
    let mut max_pos = raw[0].offset.unwrap_or(0.0);
    for stop in raw.iter_mut().skip(1) {
        if let Some(pos) = stop.offset {
            if pos < max_pos {
                stop.offset = Some(max_pos);
            } else {
                max_pos = pos;
            }
        }
    }

    // Step 4: evenly distribute runs of unpositioned stops.
    let mut i = 0;
    while i < raw.len() {
        if raw[i].offset.is_none() {
            let start_idx = i - 1;
            let start_pos = raw[start_idx].offset.unwrap_or(0.0);
            let mut end_idx = i + 1;
            while end_idx < raw.len() && raw[end_idx].offset.is_none() {
                end_idx += 1;
            }
            let end_pos = raw[end_idx].offset.unwrap_or(1.0);
            let count = (end_idx - start_idx) as f32;
            for (k, stop) in raw[i..end_idx].iter_mut().enumerate() {
                stop.offset = Some(start_pos + (end_pos - start_pos) * ((k + 1) as f32 / count));
            }
            i = end_idx;
        } else {
            i += 1;
        }
    }

    for (idx, stop) in raw.into_iter().enumerate() {
        let color = stop.color;
        let offset = stop.offset.unwrap_or(0.0);
        let hint = stop.hint;

        if idx == 0 && !repeating && offset > 0.0 {
            gradient
                .stops
                .push(peniko::ColorStop { color, offset: 0.0 });
        }

        match hint {
            None => gradient.stops.push(peniko::ColorStop { color, offset }),
            Some(hint) => {
                let Some(&last_stop) = gradient.stops.last() else {
                    gradient.stops.push(peniko::ColorStop { color, offset });
                    continue;
                };

                if hint <= last_stop.offset {
                    match gradient.stops.len() {
                        0 => (),
                        1 => {
                            gradient.stops.pop();
                        }
                        _ => {
                            let prev_stop = gradient.stops[gradient.stops.len() - 2];
                            if prev_stop.offset == hint {
                                gradient.stops.pop();
                            }
                        }
                    }
                    gradient.stops.push(peniko::ColorStop {
                        color,
                        offset: hint,
                    });
                } else if hint >= offset {
                    gradient.stops.push(peniko::ColorStop {
                        color: last_stop.color,
                        offset,
                    });
                    gradient.stops.push(peniko::ColorStop {
                        color,
                        offset,
                    });
                } else if hint == (last_stop.offset + offset) / 2.0 {
                    gradient.stops.push(peniko::ColorStop { color, offset });
                } else {
                    let mid_point = (hint - last_stop.offset) / (offset - last_stop.offset);
                    let mut interpolate_stop = |cur_offset: f32| {
                        let relative_offset =
                            (cur_offset - last_stop.offset) / (offset - last_stop.offset);
                        let multiplier = relative_offset.powf(0.5f32.log(mid_point));
                        let [last_r, last_g, last_b, last_a] = last_stop.color.components;
                        let [r, g, b, a] = color.components;

                        let color = Color::new([
                            (last_r + multiplier * (r - last_r)),
                            (last_g + multiplier * (g - last_g)),
                            (last_b + multiplier * (b - last_b)),
                            (last_a + multiplier * (a - last_a)),
                        ]);
                        gradient.stops.push(peniko::ColorStop {
                            color: DynamicColor::from_alpha_color(color),
                            offset: cur_offset,
                        });
                    };
                    if mid_point > 0.5 {
                        for i in 0..7 {
                            interpolate_stop(
                                last_stop.offset
                                    + (hint - last_stop.offset) * (7.0 + i as f32) / 13.0,
                            );
                        }
                        interpolate_stop(hint + (offset - hint) / 3.0);
                        interpolate_stop(hint + (offset - hint) * 2.0 / 3.0);
                    } else {
                        interpolate_stop(last_stop.offset + (hint - last_stop.offset) / 3.0);
                        interpolate_stop(last_stop.offset + (hint - last_stop.offset) * 2.0 / 3.0);
                        for i in 0..7 {
                            interpolate_stop(hint + (offset - hint) * (i as f32) / 13.0);
                        }
                    }
                    gradient.stops.push(peniko::ColorStop { color, offset });
                }
            }
        }
    }

    // Post-process the stops for repeating gradients
    if repeating && gradient.stops.len() > 1 {
        let first_offset = gradient.stops.first().unwrap().offset;
        let last_offset = gradient.stops.last().unwrap().offset;
        let span = last_offset - first_offset;
        if span <= 0.0 || !span.is_finite() {
            let last_color = gradient.stops.last().unwrap().color;
            gradient.stops.clear();
            gradient.stops.push(peniko::ColorStop { color: last_color, offset: 0.0 });
            gradient.stops.push(peniko::ColorStop { color: last_color, offset: 1.0 });
            return (0.0, 1.0);
        }
        if first_offset != 0.0 || last_offset != 1.0 {
            let scale_inv = 1e-7_f32.max(1.0 / span);
            for stop in &mut *gradient.stops {
                stop.offset = (stop.offset - first_offset) * scale_inv;
            }
        }
        (first_offset, last_offset)
    } else {
        // Ensure that the gradient ends at offset 1.0
        if gradient.stops.len() > 1 {
            let last_stop = &gradient.stops.last().unwrap();
            if last_stop.offset < 1.0 {
                let last_stop = ColorStop {
                    offset: 1.0,
                    ..(**last_stop)
                };
                gradient.stops.push(last_stop);
            }
        }
        (0.0, 1.0)
    }
}

#[inline]
fn resolve_angle_color_stops(
    current_color: &AbsoluteColor,
    items: &[GradientItem<AngleOrPercentage>],
    gradient_length: CSSPixelLength,
    gradient: &mut Gradient,
    repeating: bool,
) -> (f32, f32) {
    resolve_color_stops(
        current_color,
        items,
        gradient_length,
        gradient,
        repeating,
        |_gradient_length: CSSPixelLength, position: &AngleOrPercentage| -> Option<f32> {
            match position {
                AngleOrPercentage::Angle(angle) => {
                    Some(angle.radians() / (std::f64::consts::PI * 2.0) as f32)
                }
                AngleOrPercentage::Percentage(percentage) => Some(percentage.to_percentage()),
            }
        },
    )
}

#[inline]
fn get_translation(
    position: &GenericPosition<LengthPercentage, LengthPercentage>,
    rect: Rect,
    scale: f64,
) -> Vec2 {
    let inv_scale = if scale > 0.0 { 1.0 / scale } else { 1.0 };
    Vec2::new(
        rect.x0
            + position
                .horizontal
                .resolve(CSSPixelLength::new((rect.width() * inv_scale) as f32))
                .px() as f64
                * scale,
        rect.y0
            + position
                .vertical
                .resolve(CSSPixelLength::new((rect.height() * inv_scale) as f32))
                .px() as f64
                * scale,
    )
}
