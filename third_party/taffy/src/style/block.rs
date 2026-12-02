//! Style types for Block layout
use crate::style::AlignContent;
use crate::{CoreStyle, Style};

/// The set of styles required for a Block layout container
pub trait BlockContainerStyle: CoreStyle {
    /// Defines which row in the grid the item should start and end at
    #[inline(always)]
    fn text_align(&self) -> TextAlign {
        Style::<Self::CustomIdent>::DEFAULT.text_align
    }

    /// How children of this block container are aligned in the block (cross) axis
    #[inline(always)]
    fn align_content(&self) -> Option<AlignContent> {
        Style::<Self::CustomIdent>::DEFAULT.align_content
    }

    /// Whether this block container explicitly establishes a new Block Formatting Context
    /// (e.g. `display: flow-root`, `overflow: hidden` rewritten to `clip`, or `contain: layout|paint`).
    #[inline(always)]
    fn establishes_bfc(&self) -> bool {
        false
    }
}

/// The set of styles required for a Block layout item (child of a Block container)
pub trait BlockItemStyle: CoreStyle {
    /// Whether the item is a table. Table children are handled specially in block layout.
    #[inline(always)]
    fn is_table(&self) -> bool {
        false
    }

    /// Whether this block item establishes its own Block Formatting Context.
    #[inline(always)]
    fn establishes_bfc(&self) -> bool {
        false
    }

    /// Whether the item is a floated
    #[cfg(feature = "float_layout")]
    #[inline(always)]
    fn float(&self) -> super::Float {
        super::Float::None
    }

    /// Whether the item is a floated
    #[cfg(feature = "float_layout")]
    #[inline(always)]
    fn clear(&self) -> super::Clear {
        super::Clear::None
    }

    /// The intrinsic sizing keyword the item's `width` is, if it is one.
    /// `Dimension` cannot say `max-content`, `min-content` or `fit-content`,
    /// so `size().width` is `auto` for them and this says which it is.
    #[inline(always)]
    fn intrinsic_width(&self) -> Option<IntrinsicWidth> {
        None
    }
}

/// An intrinsic sizing keyword for a block item's `width`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum IntrinsicWidth {
    /// `width: min-content`
    MinContent,
    /// `width: max-content`
    MaxContent,
    /// `width: fit-content`: the max-content width, but no wider than the
    /// space available, and no narrower than the min-content width
    FitContent,
}

/// Used by block layout to implement the legacy behaviour of `<center>` and `<div align="left | right | center">`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum TextAlign {
    /// No special legacy text align behaviour.
    #[default]
    Auto,
    /// Corresponds to `-webkit-left` or `-moz-left` in browsers
    LegacyLeft,
    /// Corresponds to `-webkit-right` or `-moz-right` in browsers
    LegacyRight,
    /// Corresponds to `-webkit-center` or `-moz-center` in browsers
    LegacyCenter,
}

#[cfg(feature = "parse")]
crate::util::parse::impl_parse_for_keyword_enum!(TextAlign,
    "auto" => Auto,
    "-webkit-left" => LegacyLeft,
    "-webkit-right" => LegacyRight,
    "-webkit-center" => LegacyCenter,
);
