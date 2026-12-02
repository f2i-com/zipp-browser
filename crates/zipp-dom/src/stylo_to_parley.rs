//! Conversion functions from Stylo types to Parley types
use std::borrow::Cow;

use style::values::computed::Length;

use crate::node::TextBrush;

// Module of type aliases so we can refer to stylo types with nicer names
pub(crate) mod stylo {
    pub(crate) use style::computed_values::text_wrap_mode::T as TextWrapMode;
    pub(crate) use style::computed_values::white_space_collapse::T as WhiteSpaceCollapse;
    pub(crate) use style::properties::ComputedValues;
    pub(crate) use style::values::computed::OverflowWrap;
    pub(crate) use style::values::computed::WordBreak;
    pub(crate) use style::values::computed::font::FontStretch;
    pub(crate) use style::values::computed::font::FontStyle;
    pub(crate) use style::values::computed::font::FontVariationSettings;
    pub(crate) use style::values::computed::font::FontWeight;
    pub(crate) use style::values::computed::font::GenericFontFamily;
    pub(crate) use style::values::computed::font::LineHeight;
    pub(crate) use style::values::computed::font::SingleFontFamily;
}

pub(crate) mod parley {
    pub(crate) use parley::FontVariation;
    pub(crate) use parley::fontique::QueryFamily;
    pub(crate) use parley::setting::*;
    pub(crate) use parley::style::*;
}

#[inline]
pub(crate) fn generic_font_family(input: stylo::GenericFontFamily) -> parley::GenericFamily {
    match input {
        stylo::GenericFontFamily::None => parley::GenericFamily::SansSerif,
        stylo::GenericFontFamily::Serif => parley::GenericFamily::Serif,
        stylo::GenericFontFamily::SansSerif => parley::GenericFamily::SansSerif,
        stylo::GenericFontFamily::Monospace => parley::GenericFamily::Monospace,
        stylo::GenericFontFamily::Cursive => parley::GenericFamily::Cursive,
        stylo::GenericFontFamily::Fantasy => parley::GenericFamily::Fantasy,
        stylo::GenericFontFamily::SystemUi => parley::GenericFamily::SystemUi,
    }
}

#[inline]
pub(crate) fn query_font_family(input: &stylo::SingleFontFamily) -> parley::QueryFamily<'_> {
    match input {
        stylo::SingleFontFamily::FamilyName(name) => {
            'ret: {
                let name = name.name.as_ref();

                // Legacy web compatibility
                #[cfg(target_vendor = "apple")]
                if name == "-apple-system" {
                    break 'ret parley::QueryFamily::Generic(parley::GenericFamily::SystemUi);
                }
                #[cfg(target_os = "macos")]
                if name == "BlinkMacSystemFont" {
                    break 'ret parley::QueryFamily::Generic(parley::GenericFamily::SystemUi);
                }

                break 'ret parley::QueryFamily::Named(name);
            }
        }
        stylo::SingleFontFamily::Generic(generic) => {
            parley::QueryFamily::Generic(self::generic_font_family(*generic))
        }
    }
}

#[inline]
pub(crate) fn font_weight(input: stylo::FontWeight) -> parley::FontWeight {
    parley::FontWeight::new(input.value())
}

#[inline]
pub(crate) fn font_width(input: stylo::FontStretch) -> parley::FontWidth {
    parley::FontWidth::from_percentage(input.0.to_float())
}

#[inline]
pub(crate) fn font_style(input: stylo::FontStyle) -> parley::FontStyle {
    match input {
        stylo::FontStyle::NORMAL => parley::FontStyle::Normal,
        stylo::FontStyle::ITALIC => parley::FontStyle::Italic,
        val => parley::FontStyle::Oblique(Some(val.oblique_degrees())),
    }
}

pub(crate) fn font_variations(input: &stylo::FontVariationSettings) -> Vec<parley::FontVariation> {
    input
        .0
        .iter()
        .map(|v| parley::FontVariation {
            tag: parley::Tag::from_bytes(v.tag.0.to_be_bytes()),
            value: v.value,
        })
        .collect()
}

#[inline]
pub(crate) fn white_space_collapse(input: stylo::WhiteSpaceCollapse) -> parley::WhiteSpaceCollapse {
    match input {
        stylo::WhiteSpaceCollapse::Collapse => parley::WhiteSpaceCollapse::Collapse,
        stylo::WhiteSpaceCollapse::Preserve => parley::WhiteSpaceCollapse::Preserve,

        // TODO: Implement PreserveBreaks and BreakSpaces modes
        stylo::WhiteSpaceCollapse::PreserveBreaks => parley::WhiteSpaceCollapse::Preserve,
        stylo::WhiteSpaceCollapse::BreakSpaces => parley::WhiteSpaceCollapse::Preserve,
    }
}

pub(crate) fn style(
    span_id: usize,
    style: &stylo::ComputedValues,
) -> parley::TextStyle<'static, 'static, TextBrush> {
    let font_styles = style.get_font();
    let itext_styles = style.get_inherited_text();

    // Convert font size and line height
    let font_size = font_styles.font_size.used_size.0.px();
    let line_height = match font_styles.line_height {
        // CSS `line-height: normal` is the FONT's own line height — ascent +
        // descent + line gap — not a fixed multiple of the font size. Parley
        // models exactly that as `MetricsRelative`. Hardcoding 1.2 here gave
        // every `normal` line box the same height regardless of the face, which
        // drifts from a real browser on any font whose metrics are not ~1.2
        // (most display and monospace faces), and compounds down a long page.
        stylo::LineHeight::Normal => parley::LineHeight::MetricsRelative(1.0),
        stylo::LineHeight::Number(num) => parley::LineHeight::FontSizeRelative(num.0),
        stylo::LineHeight::Length(value) => parley::LineHeight::Absolute(value.0.px()),
    };

    let letter_spacing = itext_styles
        .letter_spacing
        .0
        .resolve(Length::new(font_size))
        .px();

    let word_spacing = itext_styles
        .word_spacing
        .resolve(Length::new(font_size))
        .px();

    // Convert Bold/Italic
    let font_weight = self::font_weight(font_styles.font_weight);
    let font_style = self::font_style(font_styles.font_style);
    let font_width = self::font_width(font_styles.font_stretch);
    let font_variations = self::font_variations(&font_styles.font_variation_settings);

    // Convert font family (cached per-thread so repeated Tailwind/system stacks
    // allocate ~10 times per page instead of ~20,000 times per layout).
    let families: Vec<parley::FontFamilyName<'static>> = {
        use std::cell::RefCell;
        use std::collections::HashMap;
        use std::hash::{Hash, Hasher};

        thread_local! {
            static STACK_CACHE: RefCell<HashMap<u64, Vec<parley::FontFamilyName<'static>>>> =
                RefCell::new(HashMap::with_capacity(32));
        }

        let list = &font_styles.font_family.families.list;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        list.len().hash(&mut h);
        for f in list.iter() {
            match f {
                stylo::SingleFontFamily::FamilyName(name) => {
                    1u8.hash(&mut h);
                    name.name.as_ref().hash(&mut h);
                }
                stylo::SingleFontFamily::Generic(g) => {
                    2u8.hash(&mut h);
                    (*g as u8).hash(&mut h);
                }
            }
        }
        let key = h.finish();
        STACK_CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            if let Some(hit) = cache.get(&key) {
                return hit.clone();
            }
            let built: Vec<_> = list
                .iter()
                .map(|family| match family {
                    stylo::SingleFontFamily::FamilyName(name) => {
                        'ret: {
                            let name = name.name.as_ref();

                            #[cfg(target_vendor = "apple")]
                            if name == "-apple-system" {
                                break 'ret parley::FontFamilyName::Generic(
                                    parley::GenericFamily::SystemUi,
                                );
                            }
                            #[cfg(target_os = "macos")]
                            if name == "BlinkMacSystemFont" {
                                break 'ret parley::FontFamilyName::Generic(
                                    parley::GenericFamily::SystemUi,
                                );
                            }

                            break 'ret parley::FontFamilyName::Named(Cow::Owned(name.to_string()));
                        }
                    }
                    stylo::SingleFontFamily::Generic(generic) => {
                        parley::FontFamilyName::Generic(self::generic_font_family(*generic))
                    }
                })
                .collect();
            if cache.len() >= 128 {
                cache.clear();
            }
            cache.insert(key, built.clone());
            built
        })
    };

    // Wrapping and breaking
    let (word_break, word_break_implies_anywhere) = match itext_styles.word_break {
        stylo::WordBreak::Normal => (parley::WordBreak::Normal, false),
        stylo::WordBreak::BreakAll => (parley::WordBreak::BreakAll, false),
        stylo::WordBreak::KeepAll => (parley::WordBreak::KeepAll, false),
        stylo::WordBreak::BreakWord => (parley::WordBreak::Normal, true),
    };
    let overflow_wrap = if word_break_implies_anywhere {
        parley::OverflowWrap::Anywhere
    } else {
        match itext_styles.overflow_wrap {
            stylo::OverflowWrap::Normal => parley::OverflowWrap::Normal,
            stylo::OverflowWrap::BreakWord => parley::OverflowWrap::BreakWord,
            stylo::OverflowWrap::Anywhere => parley::OverflowWrap::Anywhere,
        }
    };
    let text_wrap_mode = match itext_styles.text_wrap_mode {
        stylo::TextWrapMode::Wrap => parley::TextWrapMode::Wrap,
        stylo::TextWrapMode::Nowrap => parley::TextWrapMode::NoWrap,
    };

    // Font OpenType features: `font-variant-numeric`, `font-variant-caps`, `font-feature-settings`, `text-rendering`
    let mut font_features: Vec<parley::FontFeature> = Vec::new();
    let fvn = font_styles.font_variant_numeric;
    if !fvn.is_empty() {
        use style::values::specified::font::FontVariantNumeric as FVN;
        let mut push_feat = |tag: [u8; 4]| {
            font_features.push(parley::FontFeature {
                tag: parley::Tag::from_bytes(tag),
                value: 1,
            });
        };
        if fvn.contains(FVN::LINING_NUMS) { push_feat(*b"lnum"); }
        if fvn.contains(FVN::OLDSTYLE_NUMS) { push_feat(*b"onum"); }
        if fvn.contains(FVN::PROPORTIONAL_NUMS) { push_feat(*b"pnum"); }
        if fvn.contains(FVN::TABULAR_NUMS) { push_feat(*b"tnum"); }
        if fvn.contains(FVN::DIAGONAL_FRACTIONS) { push_feat(*b"frac"); }
        if fvn.contains(FVN::STACKED_FRACTIONS) { push_feat(*b"afrc"); }
        if fvn.contains(FVN::ORDINAL) { push_feat(*b"ordn"); }
        if fvn.contains(FVN::SLASHED_ZERO) { push_feat(*b"zero"); }
    }
    if matches!(
        font_styles.font_variant_caps,
        style::computed_values::font_variant_caps::T::SmallCaps
    ) {
        font_features.push(parley::FontFeature {
            tag: parley::Tag::from_bytes(*b"smcp"),
            value: 1,
        });
    }
    if !font_styles.font_feature_settings.0.is_empty() {
        for f in font_styles.font_feature_settings.0.iter() {
            font_features.push(parley::FontFeature {
                tag: parley::Tag::from_bytes(f.tag.0.to_be_bytes()),
                value: f.value.clamp(0, u16::MAX as i32) as u16,
            });
        }
    }
    match itext_styles.text_rendering {
        style::computed_values::text_rendering::T::Optimizelegibility => {
            font_features.push(parley::FontFeature { tag: parley::Tag::from_bytes(*b"liga"), value: 1 });
            font_features.push(parley::FontFeature { tag: parley::Tag::from_bytes(*b"clig"), value: 1 });
            font_features.push(parley::FontFeature { tag: parley::Tag::from_bytes(*b"kern"), value: 1 });
        }
        style::computed_values::text_rendering::T::Optimizespeed => {
            font_features.push(parley::FontFeature { tag: parley::Tag::from_bytes(*b"liga"), value: 0 });
        }
        _ => {}
    }

    parley::TextStyle {
        // font_family: parley::FontFamily::Single(FontFamilyName::Generic(GenericFamily::SystemUi)),
        font_family: parley::FontFamily::List(Cow::Owned(families)),
        font_size,
        font_width,
        font_style,
        font_weight,
        font_variations: parley::FontVariations::List(Cow::Owned(font_variations)),
        font_features: if font_features.is_empty() {
            parley::FontFeatures::List(Cow::Borrowed(&[]))
        } else {
            parley::FontFeatures::List(Cow::Owned(font_features))
        },
        locale: Default::default(),
        line_height,
        word_spacing,
        letter_spacing,
        text_wrap_mode,
        overflow_wrap,
        word_break,

        // Contains NodeId
        brush: TextBrush::from_id(span_id),

        // We avoid sending these styles through Parley because they don't affect layout
        // and handling them separately allows us to update them without rebuilding the Parley layout.
        //
        // Instead of setting them here we pass the NodeId in the `brush` field and use that to read these
        // styles lazily when rendering.
        has_underline: Default::default(),
        underline_offset: Default::default(),
        underline_size: Default::default(),
        underline_brush: Default::default(),
        has_strikethrough: Default::default(),
        strikethrough_offset: Default::default(),
        strikethrough_size: Default::default(),
        strikethrough_brush: Default::default(),
    }
}
