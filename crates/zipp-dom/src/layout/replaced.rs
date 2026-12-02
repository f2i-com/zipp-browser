use style::Atom;
use taffy::{
    AvailableSpace, BoxSizing, CoreStyle as _, MaybeMath, MaybeResolve, ResolveOrZero as _, Size,
};

use crate::layout::resolve_calc_value;

#[derive(Debug, Clone, Copy)]
pub struct ReplacedContext {
    pub inherent_size: taffy::Size<f32>,
    pub attr_size: taffy::Size<Option<f32>>,
}

/// Whether a height/width value is violating it's min- and max- constraints
/// The min- and max- constraints cannot both be violated because the max
/// constraint if floored by the min constraint (min constraint takes priority)
enum Violation {
    /// Constraints are not violated
    None,
    /// Min constraint is violated
    Min,
    /// Max constraint is violated
    Max,
}

#[inline]
pub fn replaced_measure_function(
    known_dimensions: taffy::Size<Option<f32>>,
    parent_size: taffy::Size<Option<f32>>,
    available_space: taffy::Size<AvailableSpace>,
    image_context: &ReplacedContext,
    style: &taffy::Style<Atom>,
    _debug: bool,
) -> taffy::Size<f32> {
    let inherent_size = image_context.inherent_size;

    let padding = style
        .padding()
        .resolve_or_zero(parent_size.width, resolve_calc_value);
    let border = style
        .border()
        .resolve_or_zero(parent_size.width, resolve_calc_value);
    let padding_border = padding + border;
    let pb_sum = Size {
        width: padding_border.left + padding_border.right,
        height: padding_border.top + padding_border.bottom,
    };
    let box_sizing_adjustment = if style.box_sizing() == BoxSizing::BorderBox {
        pb_sum
    } else {
        Size::ZERO
    };

    // Use aspect_ratio from style, fall back to inherent aspect ratio, and if the
    // image has not decoded yet (`inherent_size == 0x0`), fall back to HTML
    // `width`/`height` attributes (prevents CLS on `<img width=800 height=600 style="width:100%;height:auto">`).
    let s_aspect_ratio = style.aspect_ratio;
    let inherent_ratio = (inherent_size.width > 0.0 && inherent_size.height > 0.0)
        .then(|| inherent_size.width / inherent_size.height)
        .or_else(|| match (image_context.attr_size.width, image_context.attr_size.height) {
            (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some(w / h),
            _ => None,
        });
    let aspect_ratio = s_aspect_ratio.or(inherent_ratio);
    let inv_aspect_ratio = aspect_ratio.map(|r| 1.0 / r);

    // See https://www.w3.org/TR/css-sizing-3/#replaced-percentage-min-contribution
    let basis_for_max_and_preferred = Size {
        width: if available_space.width == AvailableSpace::MinContent {
            Some(0.0)
        } else {
            parent_size.width
        },
        height: if available_space.height == AvailableSpace::MinContent {
            Some(0.0)
        } else {
            parent_size.height
        },
    };

    // Resolve sizes
    let style_size = style
        .size
        .maybe_resolve(basis_for_max_and_preferred, resolve_calc_value)
        .maybe_apply_aspect_ratio(aspect_ratio)
        .maybe_sub(box_sizing_adjustment);
    let min_size = style
        .min_size
        .maybe_resolve(parent_size, resolve_calc_value)
        .maybe_sub(box_sizing_adjustment);
    // The space available caps auto-width replaced elements only (and never to
    // 0px during a zero-width probe); an explicit `width` overflows unless
    // `max-width` caps it. Available HEIGHT is never a limit on a replaced element.
    let available_width = taffy::Size {
        width: if style.size.width.is_auto() {
            available_space.width.into_option().filter(|&w| w > 0.0)
        } else {
            None
        },
        height: None,
    };
    let max_size = style
        .max_size
        .maybe_resolve(basis_for_max_and_preferred, resolve_calc_value)
        .or(available_width)
        .maybe_min(available_width)
        .maybe_sub(box_sizing_adjustment)
        .maybe_max(min_size);
    let attr_size = image_context.attr_size;

    let unclamped_size = 'size: {
        if known_dimensions.width.is_some() | known_dimensions.height.is_some() {
            let content_box_known_dimensions = known_dimensions.maybe_sub(pb_sum);
            let resolved = content_box_known_dimensions.maybe_apply_aspect_ratio(aspect_ratio);
            break 'size Size {
                width: resolved.width.unwrap_or(inherent_size.width),
                height: resolved.height.unwrap_or(inherent_size.height),
            };
        }

        if style_size.width.is_some() | style_size.height.is_some() {
            let resolved = style_size.maybe_apply_aspect_ratio(aspect_ratio);
            break 'size Size {
                width: resolved.width.unwrap_or(inherent_size.width),
                height: resolved.height.unwrap_or(inherent_size.height),
            };
        }

        if attr_size.width.is_some() | attr_size.height.is_some() {
            let resolved = attr_size.maybe_apply_aspect_ratio(aspect_ratio);
            break 'size Size {
                width: resolved.width.unwrap_or(inherent_size.width),
                height: resolved.height.unwrap_or(inherent_size.height),
            };
        }

        inherent_size
    };

    // Floor size at zero
    let size = unclamped_size.map(|s| if s.is_finite() { s.max(0.0) } else { 0.0 });

    // Violations
    let width_violation = if size.width < min_size.width.unwrap_or(0.0) {
        Violation::Min
    } else if size.width > max_size.width.unwrap_or(f32::INFINITY) {
        Violation::Max
    } else {
        Violation::None
    };

    let height_violation = if size.height < min_size.height.unwrap_or(0.0) {
        Violation::Min
    } else if size.height > max_size.height.unwrap_or(f32::INFINITY) {
        Violation::Max
    } else {
        Violation::None
    };

    // Clamp following rules in table at
    // https://www.w3.org/TR/CSS22/visudet.html#min-max-widths
    let size = match (width_violation, height_violation) {
        // No constraint violation
        (Violation::None, Violation::None) => size,
        // w > max-width
        (Violation::Max, Violation::None) => {
            let max_width = max_size.width.unwrap();
            Size {
                width: max_width,
                height: match inv_aspect_ratio {
                    Some(inv) => (max_width * inv).maybe_max(min_size.height),
                    None => size.height,
                },
            }
        }
        // w < min-width
        (Violation::Min, Violation::None) => {
            let min_width = min_size.width.unwrap();
            Size {
                width: min_width,
                height: match inv_aspect_ratio {
                    Some(inv) => (min_width * inv).maybe_min(max_size.height),
                    None => size.height,
                },
            }
        }
        // h > max-height
        (Violation::None, Violation::Max) => {
            let max_height = max_size.height.unwrap();
            Size {
                width: match aspect_ratio {
                    Some(ar) => (max_height * ar).maybe_max(min_size.width),
                    None => size.width,
                },
                height: max_height,
            }
        }
        // h < min-height
        (Violation::None, Violation::Min) => {
            let min_height = min_size.height.unwrap();
            Size {
                width: match aspect_ratio {
                    Some(ar) => (min_height * ar).maybe_min(max_size.width),
                    None => size.width,
                },
                height: min_height,
            }
        }
        // (w > max-width) and (h > max-height)
        (Violation::Max, Violation::Max) => {
            let max_width = max_size.width.unwrap();
            let max_height = max_size.height.unwrap();
            match (aspect_ratio, inv_aspect_ratio) {
                (Some(ar), Some(inv)) if size.width > 0.0 && size.height > 0.0 => {
                    if max_width / size.width <= max_height / size.height {
                        Size {
                            width: max_width,
                            height: (max_width * inv).maybe_max(min_size.height),
                        }
                    } else {
                        Size {
                            width: (max_height * ar).maybe_max(min_size.width),
                            height: max_height,
                        }
                    }
                }
                _ => Size { width: max_width, height: max_height },
            }
        }
        // (w < min-width) and (h < min-height)
        (Violation::Min, Violation::Min) => {
            let min_width = min_size.width.unwrap();
            let min_height = min_size.height.unwrap();
            match (aspect_ratio, inv_aspect_ratio) {
                (Some(ar), Some(inv)) if size.width > 0.0 && size.height > 0.0 => {
                    if min_width / size.width <= min_height / size.height {
                        Size {
                            width: (min_height * ar).maybe_min(max_size.width),
                            height: min_height,
                        }
                    } else {
                        Size {
                            width: min_width,
                            height: (min_width * inv).maybe_min(max_size.height),
                        }
                    }
                }
                _ => Size { width: min_width, height: min_height },
            }
        }
        // (w < min-width) and (h > max-height)
        (Violation::Min, Violation::Max) => {
            let min_width = min_size.width.unwrap();
            let max_height = max_size.height.unwrap();
            Size {
                width: min_width,
                height: max_height,
            }
        }
        // (w < min-width) and (h > max-height)
        (Violation::Max, Violation::Min) => {
            let max_width = max_size.width.unwrap();
            let min_height = min_size.height.unwrap();
            Size {
                width: max_width,
                height: min_height,
            }
        }
    };

    size + pb_sum
}
