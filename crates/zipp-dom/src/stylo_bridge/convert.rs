//! Conversion functions from Stylo computed style types to Taffy equivalents

/// Private module of type aliases so we can refer to stylo types with nicer names
pub(crate) mod stylo {
    pub(crate) use style::Atom;
    pub(crate) use style::properties::ComputedValues;
    pub(crate) use style::properties::generated::longhands::box_sizing::computed_value::T as BoxSizing;
    pub(crate) use style::properties::generated::longhands::direction::computed_value::T as Direction;
    pub(crate) use style::properties::longhands::aspect_ratio::computed_value::T as AspectRatio;
    pub(crate) use style::properties::longhands::position::computed_value::T as Position;
    pub(crate) use style::values::computed::length_percentage::CalcLengthPercentage;
    pub(crate) use style::values::computed::length_percentage::Unpacked as UnpackedLengthPercentage;
    pub(crate) use style::values::computed::{BorderSideWidth, LengthPercentage, Percentage};
    pub(crate) use style::values::generics::NonNegative;
    pub(crate) use style::values::generics::length::{
        GenericLengthPercentageOrNormal, GenericMargin, GenericMaxSize, GenericSize,
    };
    pub(crate) use style::values::generics::position::{Inset as GenericInset, PreferredRatio};
    pub(crate) use style::values::specified::align::{AlignFlags, ContentDistribution};
    pub(crate) use style::values::specified::border::BorderStyle;
    pub(crate) use style::values::specified::box_::{
        Display, DisplayInside, DisplayOutside, Overflow,
    };
    #[cfg(feature = "grid")]
    pub(crate) use style::values::specified::position::GridTemplateAreas;
    #[cfg(feature = "grid")]
    pub(crate) use style::values::specified::position::NamedArea;
    #[cfg(feature = "grid")]
    pub(crate) use style_atoms::atom;
    pub(crate) type MarginVal = GenericMargin<LengthPercentage>;
    pub(crate) type InsetVal = GenericInset<Percentage, LengthPercentage>;
    pub(crate) type Size = GenericSize<NonNegative<LengthPercentage>>;
    pub(crate) type MaxSize = GenericMaxSize<NonNegative<LengthPercentage>>;

    pub(crate) type Gap = GenericLengthPercentageOrNormal<NonNegative<LengthPercentage>>;

    #[cfg(feature = "floats")]
    pub(crate) use style::values::computed::{Clear, Float};

    #[cfg(feature = "flexbox")]
    pub(crate) use style::{
        computed_values::{flex_direction::T as FlexDirection, flex_wrap::T as FlexWrap},
        values::generics::flex::GenericFlexBasis,
    };
    #[cfg(feature = "flexbox")]
    pub(crate) type FlexBasis = GenericFlexBasis<Size>;

    #[cfg(feature = "block")]
    pub(crate) use style::values::computed::text::TextAlign;
    #[cfg(feature = "grid")]
    pub(crate) use style::{
        computed_values::grid_auto_flow::T as GridAutoFlow,
        values::{
            computed::{GridLine, GridTemplateComponent, ImplicitGridTracks},
            generics::grid::{RepeatCount, TrackBreadth, TrackListValue, TrackSize},
            specified::GenericGridTemplateComponent,
        },
    };
}

use stylo::Atom;
use taffy::CompactLength;
use taffy::style_helpers::*;

#[inline]
pub fn length_percentage(val: &stylo::LengthPercentage) -> taffy::LengthPercentage {
    match val.unpack() {
        stylo::UnpackedLengthPercentage::Calc(calc_ptr) => {
            let val =
                CompactLength::calc(calc_ptr as *const stylo::CalcLengthPercentage as *const ());
            // SAFETY: calc is a valid value for LengthPercentage
            unsafe { taffy::LengthPercentage::from_raw(val) }
        }
        stylo::UnpackedLengthPercentage::Length(len) => length(len.px()),
        stylo::UnpackedLengthPercentage::Percentage(percentage) => percent(percentage.0),
    }
}

#[inline]
pub fn dimension(val: &stylo::Size) -> taffy::Dimension {
    match val {
        stylo::Size::LengthPercentage(val) => length_percentage(&val.0).into(),
        stylo::Size::Auto => taffy::Dimension::AUTO,

        // TODO: implement other values in Taffy
        stylo::Size::MaxContent => taffy::Dimension::AUTO,
        stylo::Size::MinContent => taffy::Dimension::AUTO,
        stylo::Size::FitContent => taffy::Dimension::AUTO,
        stylo::Size::FitContentFunction(_) => taffy::Dimension::AUTO,
        stylo::Size::Stretch => taffy::Dimension::AUTO,
        stylo::Size::WebkitFillAvailable => taffy::Dimension::AUTO,

        // Anchor positioning will be flagged off for time being
        stylo::Size::AnchorSizeFunction(_) => unreachable!(),
        stylo::Size::AnchorContainingCalcFunction(_) => unreachable!(),
    }
}

#[inline]
pub fn max_size_dimension(val: &stylo::MaxSize) -> taffy::Dimension {
    match val {
        stylo::MaxSize::LengthPercentage(val) => length_percentage(&val.0).into(),
        stylo::MaxSize::None => taffy::Dimension::AUTO,

        // TODO: implement other values in Taffy
        stylo::MaxSize::MaxContent => taffy::Dimension::AUTO,
        stylo::MaxSize::MinContent => taffy::Dimension::AUTO,
        stylo::MaxSize::FitContent => taffy::Dimension::AUTO,
        stylo::MaxSize::FitContentFunction(_) => taffy::Dimension::AUTO,
        stylo::MaxSize::Stretch => taffy::Dimension::AUTO,
        stylo::MaxSize::WebkitFillAvailable => taffy::Dimension::AUTO,

        // Anchor positioning will be flagged off for time being
        stylo::MaxSize::AnchorSizeFunction(_) => unreachable!(),
        stylo::MaxSize::AnchorContainingCalcFunction(_) => unreachable!(),
    }
}

#[inline]
pub fn margin(val: &stylo::MarginVal) -> taffy::LengthPercentageAuto {
    match val {
        stylo::MarginVal::Auto => taffy::LengthPercentageAuto::AUTO,
        stylo::MarginVal::LengthPercentage(val) => length_percentage(val).into(),

        // Anchor positioning will be flagged off for time being
        stylo::MarginVal::AnchorSizeFunction(_) => unreachable!(),
        stylo::MarginVal::AnchorContainingCalcFunction(_) => unreachable!(),
    }
}

#[inline]
pub fn border(
    width: &stylo::BorderSideWidth,
    style: stylo::BorderStyle,
) -> taffy::LengthPercentage {
    if style.none_or_hidden() {
        return taffy::style_helpers::zero();
    }
    taffy::style_helpers::length(width.0.to_f32_px())
}

#[inline]
pub fn inset(val: &stylo::InsetVal) -> taffy::LengthPercentageAuto {
    match val {
        stylo::InsetVal::Auto => taffy::LengthPercentageAuto::AUTO,
        stylo::InsetVal::LengthPercentage(val) => length_percentage(val).into(),

        // Anchor positioning will be flagged off for time being
        stylo::InsetVal::AnchorSizeFunction(_) => unreachable!(),
        stylo::InsetVal::AnchorFunction(_) => unreachable!(),
        stylo::InsetVal::AnchorContainingCalcFunction(_) => unreachable!(),
    }
}

#[inline]
pub fn is_block(input: stylo::Display) -> bool {
    matches!(input.outside(), stylo::DisplayOutside::Block)
        && matches!(
            input.inside(),
            stylo::DisplayInside::Flow | stylo::DisplayInside::FlowRoot
        )
}

#[inline]
pub fn is_table(input: stylo::Display) -> bool {
    matches!(input.inside(), stylo::DisplayInside::Table)
}

#[inline]
pub fn display(input: stylo::Display) -> taffy::Display {
    let mut display = match input.inside() {
        stylo::DisplayInside::None => taffy::Display::None,
        #[cfg(feature = "flexbox")]
        stylo::DisplayInside::Flex => taffy::Display::Flex,
        #[cfg(feature = "flexbox")]
        stylo::DisplayInside::WebkitBox => taffy::Display::Flex,
        #[cfg(feature = "grid")]
        stylo::DisplayInside::Grid => taffy::Display::Grid,
        #[cfg(feature = "block")]
        stylo::DisplayInside::Flow => taffy::Display::Block,
        #[cfg(feature = "block")]
        stylo::DisplayInside::FlowRoot => taffy::Display::Block,
        #[cfg(feature = "block")]
        stylo::DisplayInside::TableCell => taffy::Display::Block,
        // TODO: Support display:contents in Taffy
        // TODO: Support table layout in Taffy
        #[cfg(feature = "grid")]
        stylo::DisplayInside::Table => taffy::Display::Grid,
        _ => {
            // println!("FALLBACK {:?} {:?}", input.inside(), input.outside());
            taffy::Display::DEFAULT
        }
    };

    match input.outside() {
        // This is probably redundant as I suspect display.inside() is always None
        // when display.outside() is None.
        stylo::DisplayOutside::None => display = taffy::Display::None,

        // TODO: Support flow and table layout
        stylo::DisplayOutside::Inline => {}
        stylo::DisplayOutside::Block => {}
        stylo::DisplayOutside::TableCaption => {}
        stylo::DisplayOutside::InternalTable => {}
    };

    display
}

#[inline]
pub fn box_generation_mode(input: stylo::Display) -> taffy::BoxGenerationMode {
    match input.inside() {
        stylo::DisplayInside::None => taffy::BoxGenerationMode::None,
        // stylo::DisplayInside::Contents => display = taffy::BoxGenerationMode::Contents,
        _ => taffy::BoxGenerationMode::Normal,
    }
}

#[inline]
pub fn box_sizing(input: stylo::BoxSizing) -> taffy::BoxSizing {
    match input {
        stylo::BoxSizing::BorderBox => taffy::BoxSizing::BorderBox,
        stylo::BoxSizing::ContentBox => taffy::BoxSizing::ContentBox,
    }
}

#[inline]
pub fn position(input: stylo::Position) -> taffy::Position {
    match input {
        // TODO: support position:static
        stylo::Position::Relative => taffy::Position::Relative,
        stylo::Position::Static => taffy::Position::Relative,

        // TODO: support position:fixed and sticky
        stylo::Position::Absolute => taffy::Position::Absolute,
        stylo::Position::Fixed => taffy::Position::Absolute,
        stylo::Position::Sticky => taffy::Position::Relative,
    }
}

#[inline]
pub fn overflow(input: stylo::Overflow) -> taffy::Overflow {
    match input {
        stylo::Overflow::Visible => taffy::Overflow::Visible,
        stylo::Overflow::Clip => taffy::Overflow::Clip,
        stylo::Overflow::Hidden => taffy::Overflow::Hidden,
        stylo::Overflow::Scroll => taffy::Overflow::Scroll,
        // TODO: Support Overflow::Auto in Taffy
        stylo::Overflow::Auto => taffy::Overflow::Scroll,
    }
}

#[inline]
pub fn direction(input: stylo::Direction) -> taffy::Direction {
    match input {
        stylo::Direction::Ltr => taffy::Direction::Ltr,
        stylo::Direction::Rtl => taffy::Direction::Rtl,
    }
}

#[inline]
pub fn aspect_ratio(input: stylo::AspectRatio) -> Option<f32> {
    match input.ratio {
        stylo::PreferredRatio::None => None,
        stylo::PreferredRatio::Ratio(val) => {
            if val.0.0 > 0.0 && val.1.0 > 0.0 {
                let ratio = val.0.0 / val.1.0;
                ratio.is_finite().then_some(ratio)
            } else {
                None
            }
        }
    }
}

#[inline]
pub fn content_alignment(input: stylo::ContentDistribution) -> Option<taffy::AlignContent> {
    match input.primary().value() {
        stylo::AlignFlags::NORMAL => None,
        stylo::AlignFlags::AUTO => None,
        stylo::AlignFlags::START => Some(taffy::AlignContent::START),
        stylo::AlignFlags::END => Some(taffy::AlignContent::END),
        stylo::AlignFlags::LEFT => Some(taffy::AlignContent::START),
        stylo::AlignFlags::RIGHT => Some(taffy::AlignContent::END),
        stylo::AlignFlags::FLEX_START => Some(taffy::AlignContent::FLEX_START),
        stylo::AlignFlags::STRETCH => Some(taffy::AlignContent::STRETCH),
        stylo::AlignFlags::FLEX_END => Some(taffy::AlignContent::FLEX_END),
        stylo::AlignFlags::CENTER => Some(taffy::AlignContent::CENTER),
        stylo::AlignFlags::SPACE_BETWEEN => Some(taffy::AlignContent::SPACE_BETWEEN),
        stylo::AlignFlags::SPACE_AROUND => Some(taffy::AlignContent::SPACE_AROUND),
        stylo::AlignFlags::SPACE_EVENLY => Some(taffy::AlignContent::SPACE_EVENLY),
        // Should never be hit. But no real reason to panic here.
        _ => None,
    }
}

#[inline]
pub fn item_alignment(input: stylo::AlignFlags) -> Option<taffy::AlignItems> {
    match input.value() {
        stylo::AlignFlags::AUTO => None,
        // CSS Box Alignment §6: `normal` is `None` so Grid uses `start` for
        // replaced / aspect-ratio items and `stretch` for non-replaced items,
        // while Flexbox defaults `None` to `stretch`.
        stylo::AlignFlags::NORMAL => None,
        stylo::AlignFlags::STRETCH => Some(taffy::AlignItems::STRETCH),
        stylo::AlignFlags::FLEX_START => Some(taffy::AlignItems::FLEX_START),
        stylo::AlignFlags::FLEX_END => Some(taffy::AlignItems::FLEX_END),
        stylo::AlignFlags::SELF_START => Some(taffy::AlignItems::START),
        stylo::AlignFlags::SELF_END => Some(taffy::AlignItems::END),
        stylo::AlignFlags::START => Some(taffy::AlignItems::START),
        stylo::AlignFlags::END => Some(taffy::AlignItems::END),
        stylo::AlignFlags::LEFT => Some(taffy::AlignItems::START),
        stylo::AlignFlags::RIGHT => Some(taffy::AlignItems::END),
        stylo::AlignFlags::CENTER => Some(taffy::AlignItems::CENTER),
        stylo::AlignFlags::BASELINE => Some(taffy::AlignItems::BASELINE),
        // Should never be hit. But no real reason to panic here.
        _ => None,
    }
}

#[inline]
pub fn gap(input: &stylo::Gap) -> taffy::LengthPercentage {
    match input {
        // For Flexbox and CSS Grid the "normal" value is 0px. This may need to be updated
        // if we ever implement multi-column layout.
        stylo::Gap::Normal => taffy::LengthPercentage::ZERO,
        stylo::Gap::LengthPercentage(val) => length_percentage(&val.0),
    }
}

#[inline]
#[cfg(feature = "block")]
pub(crate) fn text_align(input: stylo::TextAlign) -> taffy::TextAlign {
    match input {
        stylo::TextAlign::MozLeft => taffy::TextAlign::LegacyLeft,
        stylo::TextAlign::MozRight => taffy::TextAlign::LegacyRight,
        stylo::TextAlign::MozCenter => taffy::TextAlign::LegacyCenter,
        _ => taffy::TextAlign::Auto,
    }
}

#[inline]
#[cfg(feature = "flexbox")]
pub fn flex_basis(input: &stylo::FlexBasis) -> taffy::Dimension {
    // TODO: Support flex-basis: content in Taffy
    match input {
        stylo::FlexBasis::Content => taffy::Dimension::AUTO,
        stylo::FlexBasis::Size(size) => dimension(size),
    }
}

#[inline]
#[cfg(feature = "flexbox")]
pub fn flex_direction(input: stylo::FlexDirection) -> taffy::FlexDirection {
    match input {
        stylo::FlexDirection::Row => taffy::FlexDirection::Row,
        stylo::FlexDirection::RowReverse => taffy::FlexDirection::RowReverse,
        stylo::FlexDirection::Column => taffy::FlexDirection::Column,
        stylo::FlexDirection::ColumnReverse => taffy::FlexDirection::ColumnReverse,
    }
}

#[inline]
#[cfg(feature = "flexbox")]
pub fn flex_wrap(input: stylo::FlexWrap) -> taffy::FlexWrap {
    match input {
        stylo::FlexWrap::Wrap => taffy::FlexWrap::Wrap,
        stylo::FlexWrap::WrapReverse => taffy::FlexWrap::WrapReverse,
        stylo::FlexWrap::Nowrap => taffy::FlexWrap::NoWrap,
    }
}

#[inline]
#[cfg(feature = "floats")]
pub fn float_with_direction(input: stylo::Float, is_ltr: bool) -> taffy::Float {
    match input {
        stylo::Float::Left => taffy::Float::Left,
        stylo::Float::Right => taffy::Float::Right,
        stylo::Float::None => taffy::Float::None,
        stylo::Float::InlineStart => if is_ltr { taffy::Float::Left } else { taffy::Float::Right },
        stylo::Float::InlineEnd => if is_ltr { taffy::Float::Right } else { taffy::Float::Left },
    }
}

#[inline]
#[cfg(feature = "floats")]
pub fn float(input: stylo::Float) -> taffy::Float {
    float_with_direction(input, true)
}

#[inline]
#[cfg(feature = "floats")]
pub fn clear_with_direction(input: stylo::Clear, is_ltr: bool) -> taffy::Clear {
    match input {
        stylo::Clear::Left => taffy::Clear::Left,
        stylo::Clear::Right => taffy::Clear::Right,
        stylo::Clear::Both => taffy::Clear::Both,
        stylo::Clear::None => taffy::Clear::None,
        stylo::Clear::InlineStart => if is_ltr { taffy::Clear::Left } else { taffy::Clear::Right },
        stylo::Clear::InlineEnd => if is_ltr { taffy::Clear::Right } else { taffy::Clear::Left },
    }
}

#[inline]
#[cfg(feature = "floats")]
pub fn clear(input: stylo::Clear) -> taffy::Clear {
    clear_with_direction(input, true)
}

#[inline]
pub fn establishes_bfc(style: &stylo::ComputedValues) -> bool {
    let display = style.clone_display();
    if matches!(display.inside(), stylo::DisplayInside::FlowRoot) {
        return true;
    }
    if matches!(
        style.clone_position(),
        stylo::Position::Absolute | stylo::Position::Fixed
    ) {
        return true;
    }
    let ox = style.clone_overflow_x();
    let oy = style.clone_overflow_y();
    if !matches!(ox, stylo::Overflow::Visible | stylo::Overflow::Clip)
        || !matches!(oy, stylo::Overflow::Visible | stylo::Overflow::Clip)
    {
        return true;
    }
    let contain = style.clone_contain();
    contain.contains(style::values::specified::Contain::LAYOUT)
        || contain.contains(style::values::specified::Contain::PAINT)
}

// CSS Grid styles
// ===============

#[inline]
#[cfg(feature = "grid")]
pub fn grid_auto_flow(input: stylo::GridAutoFlow) -> taffy::GridAutoFlow {
    let is_row = input.contains(stylo::GridAutoFlow::ROW);
    let is_dense = input.contains(stylo::GridAutoFlow::DENSE);

    match (is_row, is_dense) {
        (true, false) => taffy::GridAutoFlow::Row,
        (true, true) => taffy::GridAutoFlow::RowDense,
        (false, false) => taffy::GridAutoFlow::Column,
        (false, true) => taffy::GridAutoFlow::ColumnDense,
    }
}

#[inline]
#[cfg(feature = "grid")]
pub fn grid_line(input: &stylo::GridLine) -> taffy::GridPlacement<Atom> {
    if input.is_auto() {
        taffy::GridPlacement::Auto
    } else if input.is_span {
        if input.ident.0 != stylo::atom!("") {
            taffy::GridPlacement::NamedSpan(
                input.ident.0.clone(),
                input.line_num.clamp(1, u16::MAX as i32) as u16,
            )
        } else {
            taffy::GridPlacement::Span(input.line_num.clamp(1, u16::MAX as i32) as u16)
        }
    } else if input.ident.0 != stylo::atom!("") {
        taffy::GridPlacement::NamedLine(
            input.ident.0.clone(),
            input.line_num.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
        )
    } else if input.line_num != 0 {
        taffy::style_helpers::line(input.line_num.clamp(i16::MIN as i32, i16::MAX as i32) as i16)
    } else {
        taffy::GridPlacement::Auto
    }
}

#[inline]
#[cfg(feature = "grid")]
pub fn grid_template_tracks(
    input: &stylo::GridTemplateComponent,
) -> Vec<taffy::GridTemplateComponent<Atom>> {
    match input {
        stylo::GenericGridTemplateComponent::None => Vec::new(),
        stylo::GenericGridTemplateComponent::TrackList(list) => list
            .values
            .iter()
            .map(|track| match track {
                stylo::TrackListValue::TrackSize(size) => {
                    taffy::GridTemplateComponent::Single(track_size(size))
                }
                stylo::TrackListValue::TrackRepeat(repeat) => {
                    let map_track = if matches!(
                        repeat.count,
                        stylo::RepeatCount::AutoFill | stylo::RepeatCount::AutoFit
                    ) {
                        auto_repeat_track_size
                    } else {
                        track_size
                    };
                    taffy::GridTemplateComponent::Repeat(taffy::GridTemplateRepetition {
                        count: track_repeat(repeat.count),
                        tracks: repeat.track_sizes.iter().map(map_track).collect(),
                        line_names: repeat
                            .line_names
                            .iter()
                            .map(|line_name_set| {
                                line_name_set
                                    .iter()
                                    .map(|ident| ident.0.clone())
                                    .collect::<Vec<_>>()
                            })
                            .collect::<Vec<_>>(),
                    })
                }
            })
            .collect(),

        // TODO: Implement subgrid and masonry
        stylo::GenericGridTemplateComponent::Subgrid(_) => Vec::new(),
        stylo::GenericGridTemplateComponent::Masonry => Vec::new(),
    }
}

#[inline]
#[cfg(feature = "grid")]
pub fn grid_template_line_names(
    input: &stylo::GridTemplateComponent,
) -> Option<super::wrapper::StyloLineNameIter<'_>> {
    match input {
        stylo::GenericGridTemplateComponent::None => None,
        stylo::GenericGridTemplateComponent::TrackList(list) => {
            Some(super::wrapper::StyloLineNameIter::new(&list.line_names))
        }

        // TODO: Implement subgrid and masonry
        stylo::GenericGridTemplateComponent::Subgrid(_) => None,
        stylo::GenericGridTemplateComponent::Masonry => None,
    }
}

#[inline]
#[cfg(feature = "grid")]
pub fn grid_template_area(input: &stylo::NamedArea) -> taffy::GridTemplateArea<Atom> {
    taffy::GridTemplateArea {
        name: input.name.clone(),
        row_start: input.rows.start as u16,
        row_end: input.rows.end as u16,
        column_start: input.columns.start as u16,
        column_end: input.columns.end as u16,
    }
}

#[inline]
#[cfg(feature = "grid")]
fn grid_template_areas(input: &stylo::GridTemplateAreas) -> Vec<taffy::GridTemplateArea<Atom>> {
    match input {
        stylo::GridTemplateAreas::None => Vec::new(),
        stylo::GridTemplateAreas::Areas(template_areas_arc) => {
            super::wrapper::GridAreaWrapper(&template_areas_arc.0.areas)
                .into_iter()
                .collect()
        }
    }
}

#[inline]
#[cfg(feature = "grid")]
pub fn grid_auto_tracks(input: &stylo::ImplicitGridTracks) -> Vec<taffy::TrackSizingFunction> {
    input.0.iter().map(track_size).collect()
}

#[inline]
#[cfg(feature = "grid")]
pub fn track_repeat(input: stylo::RepeatCount<i32>) -> taffy::RepetitionCount {
    match input {
        stylo::RepeatCount::Number(val) => {
            taffy::RepetitionCount::Count(val.clamp(1, u16::MAX as i32) as u16)
        }
        stylo::RepeatCount::AutoFill => taffy::RepetitionCount::AutoFill,
        stylo::RepeatCount::AutoFit => taffy::RepetitionCount::AutoFit,
    }
}

#[inline]
#[cfg(feature = "grid")]
fn auto_repeat_length_percentage(val: &stylo::LengthPercentage) -> taffy::LengthPercentage {
    use style::values::computed::CSSPixelLength;
    match val.unpack() {
        stylo::UnpackedLengthPercentage::Calc(calc_ptr) => {
            // Taffy's `TrackSizingFunction::has_fixed_component()` only accepts
            // `LENGTH_TAG` or `PERCENT_TAG` (not `CALC_TAG`) inside `repeat(auto-fill/auto-fit, ...)`.
            // Modern CSS/Tailwind routinely uses `minmax(min(100%, 17rem), 1fr)` or
            // `minmax(calc(...), 1fr)`. Resolve bounded/constant expressions to a concrete
            // length (and linear percentage expressions to a percentage) so Taffy keeps the
            // responsive multi-column grid instead of discarding `grid-template-columns`.
            let v1 = calc_ptr.resolve(CSSPixelLength::new(4096.0)).px();
            let v2 = calc_ptr.resolve(CSSPixelLength::new(16384.0)).px();
            let v3 = calc_ptr.resolve(CSSPixelLength::new(65536.0)).px();
            if v1.is_finite()
                && v2.is_finite()
                && v3.is_finite()
                && (v2 - v1).abs() < 0.01
                && (v3 - v2).abs() < 0.01
                && v2 >= 0.0
            {
                let v_mid = calc_ptr.resolve(CSSPixelLength::new(1024.0)).px();
                if (v_mid - v2).abs() < 0.01 {
                    return length(v2);
                }
                let v_zero = calc_ptr.resolve(CSSPixelLength::new(0.0)).px();
                if v_zero.abs() < 0.01 {
                    return length(v2);
                }
                if v_mid.is_finite() && v_mid >= 0.0 {
                    return length(v_mid);
                }
                return length(v2);
            }
            let s12 = (v2 - v1) / (16384.0 - 4096.0);
            let s23 = (v3 - v2) / (65536.0 - 16384.0);
            if s12.is_finite()
                && s23.is_finite()
                && (s12 - s23).abs() < 1e-4
                && s12 > 0.0
                && s12 <= 1.0
            {
                return percent(s12);
            }
            length_percentage(val)
        }
        stylo::UnpackedLengthPercentage::Length(len) => length(len.px()),
        stylo::UnpackedLengthPercentage::Percentage(percentage) => percent(percentage.0),
    }
}

#[inline]
#[cfg(feature = "grid")]
pub fn auto_repeat_track_size(
    input: &stylo::TrackSize<stylo::LengthPercentage>,
) -> taffy::TrackSizingFunction {
    use taffy::MaxTrackSizingFunction;

    let min_auto = |breadth: &stylo::TrackBreadth<stylo::LengthPercentage>| match breadth {
        stylo::TrackBreadth::Breadth(lp) => {
            taffy::MinTrackSizingFunction::from(auto_repeat_length_percentage(lp))
        }
        _ => min_track(breadth),
    };
    let max_auto = |breadth: &stylo::TrackBreadth<stylo::LengthPercentage>| match breadth {
        stylo::TrackBreadth::Breadth(lp) => {
            taffy::MaxTrackSizingFunction::from(auto_repeat_length_percentage(lp))
        }
        _ => max_track(breadth),
    };

    match input {
        stylo::TrackSize::Breadth(breadth) => taffy::MinMax {
            min: min_auto(breadth),
            max: max_auto(breadth),
        },
        stylo::TrackSize::Minmax(min, max) => taffy::MinMax {
            min: min_auto(min),
            max: max_auto(max),
        },
        stylo::TrackSize::FitContent(limit) => taffy::MinMax {
            min: taffy::MinTrackSizingFunction::AUTO,
            max: match limit {
                stylo::TrackBreadth::Breadth(lp) => {
                    MaxTrackSizingFunction::fit_content(auto_repeat_length_percentage(lp))
                }
                stylo::TrackBreadth::Fr(_) => unreachable!(),
                stylo::TrackBreadth::Auto => unreachable!(),
                stylo::TrackBreadth::MinContent => unreachable!(),
                stylo::TrackBreadth::MaxContent => unreachable!(),
            },
        },
    }
}

#[inline]
#[cfg(feature = "grid")]
pub fn track_size(input: &stylo::TrackSize<stylo::LengthPercentage>) -> taffy::TrackSizingFunction {
    use taffy::MaxTrackSizingFunction;

    match input {
        stylo::TrackSize::Breadth(breadth) => taffy::MinMax {
            min: min_track(breadth),
            max: max_track(breadth),
        },
        stylo::TrackSize::Minmax(min, max) => taffy::MinMax {
            min: min_track(min),
            max: max_track(max),
        },
        stylo::TrackSize::FitContent(limit) => taffy::MinMax {
            min: taffy::MinTrackSizingFunction::AUTO,
            max: match limit {
                stylo::TrackBreadth::Breadth(lp) => {
                    MaxTrackSizingFunction::fit_content(length_percentage(lp))
                }

                // Are these valid? Taffy doesn't support this in any case
                stylo::TrackBreadth::Fr(_) => unreachable!(),
                stylo::TrackBreadth::Auto => unreachable!(),
                stylo::TrackBreadth::MinContent => unreachable!(),
                stylo::TrackBreadth::MaxContent => unreachable!(),
            },
        },
    }
}

#[inline]
#[cfg(feature = "grid")]
pub fn min_track(
    input: &stylo::TrackBreadth<stylo::LengthPercentage>,
) -> taffy::MinTrackSizingFunction {
    use taffy::prelude::*;
    match input {
        stylo::TrackBreadth::Breadth(lp) => {
            taffy::MinTrackSizingFunction::from(length_percentage(lp))
        }
        stylo::TrackBreadth::Fr(_) => taffy::MinTrackSizingFunction::AUTO,
        stylo::TrackBreadth::Auto => taffy::MinTrackSizingFunction::AUTO,
        stylo::TrackBreadth::MinContent => taffy::MinTrackSizingFunction::MIN_CONTENT,
        stylo::TrackBreadth::MaxContent => taffy::MinTrackSizingFunction::MAX_CONTENT,
    }
}

#[inline]
#[cfg(feature = "grid")]
pub fn max_track(
    input: &stylo::TrackBreadth<stylo::LengthPercentage>,
) -> taffy::MaxTrackSizingFunction {
    use taffy::prelude::*;

    match input {
        stylo::TrackBreadth::Breadth(lp) => {
            taffy::MaxTrackSizingFunction::from(length_percentage(lp))
        }
        stylo::TrackBreadth::Fr(val) => taffy::MaxTrackSizingFunction::from_fr(*val),
        stylo::TrackBreadth::Auto => taffy::MaxTrackSizingFunction::AUTO,
        stylo::TrackBreadth::MinContent => taffy::MaxTrackSizingFunction::MIN_CONTENT,
        stylo::TrackBreadth::MaxContent => taffy::MaxTrackSizingFunction::MAX_CONTENT,
    }
}

/// Eagerly convert an entire [`stylo::ComputedValues`] into a [`taffy::Style`]
pub fn to_taffy_style(style: &stylo::ComputedValues) -> taffy::Style<Atom> {
    let display = style.clone_display();
    let pos = style.get_position();
    let margin = style.get_margin();
    let padding = style.get_padding();
    let border = style.get_border();

    let raw_overflow_y = style.clone_overflow_y();
    let taffy_overflow_y = if matches!(raw_overflow_y, stylo::Overflow::Hidden)
        && matches!(pos.height, stylo::Size::Auto)
        && matches!(pos.max_height, stylo::MaxSize::None)
    {
        // Taffy treats `Overflow::Hidden` as a scroll container with automatic
        // minimum size 0, which collapses auto-height `overflow-hidden` cards
        // inside CSS Grid tracks to 0px. Mapping auto-height `overflow-y: hidden`
        // to `Clip` preserves intrinsic height in layout while paint still clips
        // using Stylo's `overflow_y`.
        taffy::Overflow::Clip
    } else {
        self::overflow(raw_overflow_y)
    };

    #[allow(clippy::needless_update)]
    taffy::Style {
        dummy: core::marker::PhantomData,
        display: self::display(display),
        box_sizing: self::box_sizing(style.clone_box_sizing()),
        item_is_table: display.inside() == stylo::DisplayInside::Table,
        item_intrinsic_width: match pos.width {
            stylo::Size::MinContent => Some(taffy::IntrinsicWidth::MinContent),
            stylo::Size::MaxContent => Some(taffy::IntrinsicWidth::MaxContent),
            stylo::Size::FitContent => Some(taffy::IntrinsicWidth::FitContent),
            _ => None,
        },
        item_is_replaced: false,
        establishes_bfc: self::establishes_bfc(style),
        position: self::position(style.clone_position()),
        overflow: taffy::Point {
            x: self::overflow(style.clone_overflow_x()),
            y: taffy_overflow_y,
        },
        direction: self::direction(style.clone_direction()),
        scrollbar_width: 0.0,

        #[cfg(feature = "floats")]
        float: self::float_with_direction(style.clone_float(), style.writing_mode.is_bidi_ltr()),
        #[cfg(feature = "floats")]
        clear: self::clear_with_direction(style.clone_clear(), style.writing_mode.is_bidi_ltr()),

        size: taffy::Size {
            width: self::dimension(&pos.width),
            height: self::dimension(&pos.height),
        },
        min_size: taffy::Size {
            width: self::dimension(&pos.min_width),
            height: self::dimension(&pos.min_height),
        },
        max_size: taffy::Size {
            width: self::max_size_dimension(&pos.max_width),
            height: self::max_size_dimension(&pos.max_height),
        },
        aspect_ratio: self::aspect_ratio(pos.aspect_ratio),

        // Taffy has no `Static` or `Sticky`, so `position()` maps both to
        // `Relative` -- and Taffy applies a relative box's inset as an
        // unconditional layout displacement. CSS says `static` ignores insets
        // outright, and `sticky` lays out in normal flow and only shifts
        // dynamically against its scrollport during paint/hit-testing. Drop the
        // Taffy inset for both.
        inset: if matches!(
            style.clone_position(),
            stylo::Position::Static | stylo::Position::Sticky
        ) {
            taffy::Rect::auto()
        } else {
            taffy::Rect {
                left: self::inset(&pos.left),
                right: self::inset(&pos.right),
                top: self::inset(&pos.top),
                bottom: self::inset(&pos.bottom),
            }
        },
        margin: taffy::Rect {
            left: self::margin(&margin.margin_left),
            right: self::margin(&margin.margin_right),
            top: self::margin(&margin.margin_top),
            bottom: self::margin(&margin.margin_bottom),
        },
        padding: taffy::Rect {
            left: self::length_percentage(&padding.padding_left.0),
            right: self::length_percentage(&padding.padding_right.0),
            top: self::length_percentage(&padding.padding_top.0),
            bottom: self::length_percentage(&padding.padding_bottom.0),
        },
        border: taffy::Rect {
            left: self::border(&border.border_left_width, border.border_left_style),
            right: self::border(&border.border_right_width, border.border_right_style),
            top: self::border(&border.border_top_width, border.border_top_style),
            bottom: self::border(&border.border_bottom_width, border.border_bottom_style),
        },

        // Gap
        #[cfg(any(feature = "flexbox", feature = "grid"))]
        gap: taffy::Size {
            width: self::gap(&pos.column_gap),
            height: self::gap(&pos.row_gap),
        },

        // Alignment
        #[cfg(any(feature = "flexbox", feature = "grid"))]
        align_content: self::content_alignment(pos.align_content),
        #[cfg(any(feature = "flexbox", feature = "grid"))]
        justify_content: self::content_alignment(pos.justify_content),
        #[cfg(any(feature = "flexbox", feature = "grid"))]
        align_items: self::item_alignment(pos.align_items.0),
        #[cfg(any(feature = "flexbox", feature = "grid"))]
        align_self: self::item_alignment(pos.align_self.0),
        #[cfg(feature = "grid")]
        justify_items: self::item_alignment((pos.justify_items.computed.0).0),
        #[cfg(feature = "grid")]
        justify_self: self::item_alignment(pos.justify_self.0),
        #[cfg(feature = "block")]
        text_align: self::text_align(style.clone_text_align()),

        // Flexbox
        #[cfg(feature = "flexbox")]
        flex_direction: self::flex_direction(pos.flex_direction),
        #[cfg(feature = "flexbox")]
        flex_wrap: self::flex_wrap(pos.flex_wrap),
        #[cfg(feature = "flexbox")]
        flex_grow: pos.flex_grow.0,
        #[cfg(feature = "flexbox")]
        flex_shrink: pos.flex_shrink.0,
        #[cfg(feature = "flexbox")]
        flex_basis: self::flex_basis(&pos.flex_basis),

        // Grid
        #[cfg(feature = "grid")]
        grid_auto_flow: self::grid_auto_flow(pos.grid_auto_flow),
        #[cfg(feature = "grid")]
        grid_template_rows: self::grid_template_tracks(&pos.grid_template_rows),
        #[cfg(feature = "grid")]
        grid_template_columns: self::grid_template_tracks(&pos.grid_template_columns),
        #[cfg(feature = "grid")]
        grid_template_row_names: match self::grid_template_line_names(&pos.grid_template_rows) {
            Some(iter) => iter
                .map(|line_name_set| line_name_set.cloned().collect::<Vec<_>>())
                .collect::<Vec<_>>(),
            None => Vec::new(),
        },
        #[cfg(feature = "grid")]
        grid_template_column_names: match self::grid_template_line_names(&pos.grid_template_columns)
        {
            Some(iter) => iter
                .map(|line_name_set| line_name_set.cloned().collect::<Vec<_>>())
                .collect::<Vec<_>>(),
            None => Vec::new(),
        },
        #[cfg(feature = "grid")]
        grid_template_areas: self::grid_template_areas(&pos.grid_template_areas),
        #[cfg(feature = "grid")]
        grid_auto_rows: self::grid_auto_tracks(&pos.grid_auto_rows),
        #[cfg(feature = "grid")]
        grid_auto_columns: self::grid_auto_tracks(&pos.grid_auto_columns),
        #[cfg(feature = "grid")]
        grid_row: taffy::Line {
            start: self::grid_line(&pos.grid_row_start),
            end: self::grid_line(&pos.grid_row_end),
        },
        #[cfg(feature = "grid")]
        grid_column: taffy::Line {
            start: self::grid_line(&pos.grid_column_start),
            end: self::grid_line(&pos.grid_column_end),
        },
        ..taffy::Style::default()
    }
}
