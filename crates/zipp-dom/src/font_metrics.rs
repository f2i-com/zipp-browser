//! Font metrics provider for Stylo CSS resolution.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use crate::stylo_to_parley;
use app_units::Au;
use parley::{FontContext, FontVariation};
use skrifa::MetadataProvider as _;
use skrifa::charmap::Charmap;
use style::properties::style_structs::Font as FontStyles;
use style::{
    device::servo::FontMetricsProvider,
    font_metrics::FontMetrics,
    values::computed::{CSSPixelLength, font::QueryFontMetricsFlags},
};

static FONT_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Invalidate cached font metrics whenever new `@font-face` fonts are registered.
pub(crate) fn bump_font_generation() {
    FONT_GENERATION.fetch_add(1, Ordering::Release);
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct MetricsCacheKey {
    generation: u64,
    family_hash: u64,
    weight_bits: u32,
    stretch_bits: u32,
    style_tag: u8,
    style_bits: u32,
    size_bits: u32,
    needs_ic: bool,
}

fn metrics_cache() -> &'static RwLock<HashMap<MetricsCacheKey, FontMetrics>> {
    static CACHE: OnceLock<RwLock<HashMap<MetricsCacheKey, FontMetrics>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

const MAX_METRICS_CACHE: usize = 512;

#[derive(Clone)]
pub(crate) struct DomFontMetricsImpl {
    pub(crate) font_ctx: Arc<Mutex<FontContext>>,
}

impl core::fmt::Debug for DomFontMetricsImpl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DomFontMetricsImpl")
    }
}

impl FontMetricsProvider for DomFontMetricsImpl {
    fn query_font_metrics(
        &self,
        _vertical: bool,
        font_styles: &FontStyles,
        font_size: CSSPixelLength,
        flags: QueryFontMetricsFlags,
    ) -> FontMetrics {
        use parley::fontique::{Attributes, Query, QueryFont, QueryStatus};
        use skrifa::instance::{LocationRef, Size};
        use skrifa::metrics::{GlyphMetrics, Metrics};

        let needs_ic = flags.contains(QueryFontMetricsFlags::NEEDS_IC);
        let variations = stylo_to_parley::font_variations(&font_styles.font_variation_settings);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for f in font_styles.font_family.families.iter() {
            match stylo_to_parley::query_font_family(f) {
                parley::fontique::QueryFamily::Named(name) => {
                    0u8.hash(&mut h);
                    name.hash(&mut h);
                }
                parley::fontique::QueryFamily::Generic(g) => {
                    1u8.hash(&mut h);
                    (g as u8).hash(&mut h);
                }
                parley::fontique::QueryFamily::Id(id) => {
                    2u8.hash(&mut h);
                    id.hash(&mut h);
                }
            }
        }
        for v in &variations {
            v.tag.to_bytes().hash(&mut h);
            v.value.to_bits().hash(&mut h);
        }
        let (style_tag, style_bits) = match stylo_to_parley::font_style(font_styles.font_style) {
            parley::style::FontStyle::Normal => (0u8, 0u32),
            parley::style::FontStyle::Italic => (1u8, 0u32),
            parley::style::FontStyle::Oblique(deg) => (2u8, deg.unwrap_or(0.0).to_bits()),
        };
        let key = MetricsCacheKey {
            generation: FONT_GENERATION.load(Ordering::Acquire),
            family_hash: h.finish(),
            weight_bits: font_styles.font_weight.value().to_bits(),
            stretch_bits: font_styles.font_stretch.0.to_float().to_bits(),
            style_tag,
            style_bits,
            size_bits: font_size.px().to_bits(),
            needs_ic,
        };

        if let Ok(cache) = metrics_cache().read() {
            if let Some(hit) = cache.get(&key) {
                return hit.clone();
            }
        }

        // Lock font_ctx. Explicit reborrow required for borrow checker.
        let mut font_ctx_guard = self.font_ctx.lock().unwrap();
        let font_ctx = &mut *font_ctx_guard;

        // Query fontique for the font that matches the font styles
        let mut query = font_ctx.collection.query(&mut font_ctx.source_cache);
        let families = font_styles
            .font_family
            .families
            .iter()
            .map(stylo_to_parley::query_font_family);
        query.set_families(families);
        query.set_attributes(Attributes {
            width: stylo_to_parley::font_width(font_styles.font_stretch),
            weight: stylo_to_parley::font_weight(font_styles.font_weight),
            style: stylo_to_parley::font_style(font_styles.font_style),
        });

        fn find_font_for(query: &mut Query, ch: char) -> Option<QueryFont> {
            let mut font = None;
            query.matches_with(|q_font: &QueryFont| {
                use skrifa::MetadataProvider;

                let Ok(font_ref) = skrifa::FontRef::from_index(q_font.blob.as_ref(), q_font.index)
                else {
                    return QueryStatus::Continue;
                };

                let charmap = font_ref.charmap();
                if charmap.map(ch).is_some() {
                    font = Some(q_font.clone());
                    QueryStatus::Stop
                } else {
                    QueryStatus::Continue
                }
            });
            font
        }

        fn advance_of(
            query: &mut Query,
            ch: char,
            font_size: Size,
            variations: &[FontVariation],
        ) -> Option<f32> {
            let font = find_font_for(query, ch)?;
            let font_ref = skrifa::FontRef::from_index(font.blob.as_ref(), font.index).ok()?;
            let location = font_ref.axes().location(
                variations
                    .iter()
                    .map(|v| (skrifa::Tag::from_be_bytes(v.tag.to_bytes()), v.value)),
            );
            let location_ref = LocationRef::from(&location);
            let glyph_metrics = GlyphMetrics::new(&font_ref, font_size, location_ref);
            let char_map = Charmap::new(&font_ref);
            let glyph_id = char_map.map(ch)?;
            glyph_metrics.advance_width(glyph_id)
        }

        fn metrics_of(
            query: &mut Query,
            ch: char,
            font_size: Size,
            variations: &[FontVariation],
        ) -> Option<(f32, Option<f32>, Option<f32>)> {
            let font = find_font_for(query, ch)?;
            let font_ref = skrifa::FontRef::from_index(font.blob.as_ref(), font.index).ok()?;
            let location = font_ref.axes().location(
                variations
                    .iter()
                    .map(|v| (skrifa::Tag::from_be_bytes(v.tag.to_bytes()), v.value)),
            );
            let location_ref = LocationRef::from(&location);
            let metrics = Metrics::new(&font_ref, font_size, location_ref);
            Some((metrics.ascent, metrics.x_height, metrics.cap_height))
        }

        let font_size = Size::new(font_size.px());
        // Resolve both `'0'` advance and `' '` font metrics in one `FontRef` + `Location`
        // pass whenever the primary font covers both characters (99.9% of fonts).
        let (zero_advance, (ascent, x_height, cap_height)) =
            if let Some(font) = find_font_for(&mut query, '0')
                && let Ok(font_ref) = skrifa::FontRef::from_index(font.blob.as_ref(), font.index)
            {
                let location = font_ref.axes().location(
                    variations
                        .iter()
                        .map(|v| (skrifa::Tag::from_be_bytes(v.tag.to_bytes()), v.value)),
                );
                let location_ref = LocationRef::from(&location);
                let char_map = Charmap::new(&font_ref);
                let glyph_metrics = GlyphMetrics::new(&font_ref, font_size, location_ref);
                let zero_adv = char_map.map('0').and_then(|gid| glyph_metrics.advance_width(gid));
                let m = if char_map.map(' ').is_some() {
                    let metrics = Metrics::new(&font_ref, font_size, location_ref);
                    (metrics.ascent, metrics.x_height, metrics.cap_height)
                } else {
                    metrics_of(&mut query, ' ', font_size, &variations).unwrap_or((0.0, None, None))
                };
                (zero_adv, m)
            } else {
                (
                    None,
                    metrics_of(&mut query, ' ', font_size, &variations).unwrap_or((0.0, None, None)),
                )
            };
        // Only walk fallback fonts for CJK '水' (U+6C34) when an `ic` unit actually needs it.
        let ic_advance = if needs_ic {
            advance_of(&mut query, '\u{6C34}', font_size, &variations)
        } else {
            None
        };

        let result = FontMetrics {
            ascent: CSSPixelLength::new(ascent),
            x_height: x_height.filter(|xh| *xh != 0.0).map(CSSPixelLength::new),
            cap_height: cap_height.map(CSSPixelLength::new),
            zero_advance_measure: zero_advance.map(CSSPixelLength::new),
            ic_width: ic_advance.map(CSSPixelLength::new),
            script_percent_scale_down: None,
            script_script_percent_scale_down: None,
        };
        drop(query);
        drop(font_ctx_guard);

        if let Ok(mut cache) = metrics_cache().write() {
            if cache.len() >= MAX_METRICS_CACHE {
                cache.clear();
            }
            cache.insert(key, result.clone());
        }
        result
    }

    fn base_size_for_generic(
        &self,
        generic: style::values::computed::font::GenericFontFamily,
    ) -> style::values::computed::Length {
        let size = match generic {
            style::values::computed::font::GenericFontFamily::Monospace => 13.0,
            _ => 16.0,
        };
        style::values::computed::Length::from(Au::from_f32_px(size))
    }
}
