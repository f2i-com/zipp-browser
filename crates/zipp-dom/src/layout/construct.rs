use core::str;
use std::sync::Arc;

use markup5ever::{QualName, local_name, ns};
use parley::{
    FontContext, InlineBox, InlineBoxKind, LayoutContext, StyleProperty, TreeBuilder,
    WhiteSpaceCollapse,
};
use slab::Slab;
use style::{
    computed_values::position::T as PositionProperty,
    data::ElementData as StyloElementData,
    shared_lock::StylesheetGuards,
    values::{
        computed::{Content, ContentItem, Display, Float, TextTransform},
        specified::box_::{DisplayInside, DisplayOutside},
    },
};

use crate::{
    BaseDocument, ElementData, Node, NodeData,
    layout::damage::{CONSTRUCT_BOX, CONSTRUCT_DESCENDENT, CONSTRUCT_FC},
    node::{
        ListItemLayout, ListItemLayoutPosition, Marker, NodeFlags, NodeKind, SpecialElementData,
        TextBrush, TextInputData, TextLayout,
    },
    qual_name, stylo_to_parley,
    traversal::{iter_children, iter_children_and_pseudos},
};

use super::{damage::ALL_DAMAGE, list::collect_list_item_children, table::build_table_context};

const DUMMY_NAME: QualName = qual_name!("div", html);

#[derive(Clone)]
pub(crate) struct ConstructionTask {
    pub(crate) node_id: usize,
    pub(crate) data: ConstructionTaskData,
}

pub(crate) struct ConstructionTaskResult {
    pub(crate) node_id: usize,
    pub(crate) data: ConstructionTaskResultData,
}

#[derive(Clone)]
pub(crate) enum ConstructionTaskData {
    InlineLayout(Box<TextLayout>),
}

pub(crate) enum ConstructionTaskResultData {
    InlineLayout(Box<TextLayout>),
}

/// Returns `true` when `node_id` is a non-replaced, static, visually transparent
/// `display: inline` element whose only in-flow children are block-level boxes
/// (e.g. `<span class="telemetry"><div class="card" style="height:100%">`).
/// Per CSS 2.1 §9.2.1.1, an inline element split around block children does not
/// establish a height-sizing containing block for those blocks — flattening it
/// like `display: contents` inside a block formatting context lets percentage
/// heights (`height: 100%`) resolve against the real enclosing block container.
fn is_transparent_inline_block_wrapper(doc: &BaseDocument, node_id: usize) -> bool {
    is_transparent_inline_block_wrapper_inner(doc, node_id, 0)
}

fn is_transparent_inline_block_wrapper_inner(
    doc: &BaseDocument,
    node_id: usize,
    depth: usize,
) -> bool {
    if depth > 8 {
        return false;
    }
    let node = &doc.nodes[node_id];
    if node.before.is_some() || node.after.is_some() || node.children.is_empty() {
        return false;
    }
    let Some(el) = node.element_data() else {
        return false;
    };
    if matches!(
        el.name.local,
        local_name!("img")
            | local_name!("video")
            | local_name!("audio")
            | local_name!("canvas")
            | local_name!("svg")
            | local_name!("iframe")
            | local_name!("object")
            | local_name!("embed")
            | local_name!("input")
            | local_name!("textarea")
            | local_name!("select")
            | local_name!("button")
            | local_name!("hr")
            | local_name!("br")
    ) {
        return false;
    }
    let Some(style) = node.primary_styles() else {
        return false;
    };
    let display = style.clone_display();
    if display.outside() != DisplayOutside::Inline || display.inside() != DisplayInside::Flow {
        return false;
    }
    if style.clone_position() != PositionProperty::Static || style.clone_float() != Float::None {
        return false;
    }
    let bg = style.get_background();
    if bg
        .background_color
        .resolve_to_absolute(&style.clone_color())
        .alpha
        > 0.0
        || bg
            .background_image
            .0
            .iter()
            .any(|img| !matches!(img, style::values::computed::Image::None))
    {
        return false;
    }
    let border = style.get_border();
    if (!border.border_top_style.none_or_hidden() && border.border_top_width.0.0 > 0)
        || (!border.border_right_style.none_or_hidden() && border.border_right_width.0.0 > 0)
        || (!border.border_bottom_style.none_or_hidden() && border.border_bottom_width.0.0 > 0)
        || (!border.border_left_style.none_or_hidden() && border.border_left_width.0.0 > 0)
    {
        return false;
    }
    let lp_is_zero = |lp: &style::values::computed::LengthPercentage| -> bool {
        use style::values::computed::length_percentage::Unpacked;
        match lp.unpack() {
            Unpacked::Length(len) => len.px() == 0.0,
            Unpacked::Percentage(pct) => pct.0 == 0.0,
            Unpacked::Calc(_) => false,
        }
    };
    let padding = style.get_padding();
    if !lp_is_zero(&padding.padding_top.0)
        || !lp_is_zero(&padding.padding_right.0)
        || !lp_is_zero(&padding.padding_bottom.0)
        || !lp_is_zero(&padding.padding_left.0)
    {
        return false;
    }
    let effects = style.get_effects();
    let box_s = style.get_box();
    if effects.opacity < 1.0
        || !effects.filter.0.is_empty()
        || !effects.backdrop_filter.0.is_empty()
        || !effects.box_shadow.0.is_empty()
        || crate::stylo_to_kurbo::has_2d_transform(box_s)
        || box_s.contain.intersects(
            style::values::specified::box_::Contain::LAYOUT
                | style::values::specified::box_::Contain::PAINT
                | style::values::specified::box_::Contain::SIZE,
        )
    {
        return false;
    }
    let outline = style.get_outline();
    if !matches!(
        outline.outline_style,
        style::values::specified::OutlineStyle::BorderStyle(
            style::values::specified::BorderStyle::None
                | style::values::specified::BorderStyle::Hidden
        )
    ) && outline.outline_width.0.0 > 0
    {
        return false;
    }

    let mut has_block = false;
    if !children_are_only_blocks(doc, node_id, depth + 1, &mut has_block) {
        return false;
    }
    has_block
}

fn children_are_only_blocks(
    doc: &BaseDocument,
    parent_id: usize,
    depth: usize,
    has_block: &mut bool,
) -> bool {
    if depth > 10 {
        return false;
    }
    for &cid in &doc.nodes[parent_id].children {
        let child = &doc.nodes[cid];
        if child.data.kind() == NodeKind::Comment || child.is_whitespace_node() {
            continue;
        }
        let Some(cs) = child.primary_styles() else {
            return false;
        };
        let cdisp = cs.clone_display();
        if cdisp.outside() == DisplayOutside::None {
            continue;
        }
        let is_in_flow = matches!(
            cs.clone_position(),
            PositionProperty::Static | PositionProperty::Relative | PositionProperty::Sticky
        ) && matches!(cs.clone_float(), Float::None);
        if !is_in_flow {
            continue;
        }
        if cdisp.inside() == DisplayInside::Contents {
            if !children_are_only_blocks(doc, cid, depth + 1, has_block) {
                return false;
            }
            continue;
        }
        match cdisp.outside() {
            DisplayOutside::Block
            | DisplayOutside::TableCaption
            | DisplayOutside::InternalTable => {
                *has_block = true;
            }
            DisplayOutside::Inline => {
                if is_transparent_inline_block_wrapper_inner(doc, cid, depth) {
                    *has_block = true;
                } else {
                    return false;
                }
            }
            DisplayOutside::None => {}
        }
    }
    true
}

#[inline]
fn is_flattenable_in_flow(doc: &BaseDocument, child_id: usize) -> bool {
    doc.nodes[child_id]
        .primary_styles()
        .is_some_and(|s| matches!(s.clone_display().inside(), DisplayInside::Contents))
        || is_transparent_inline_block_wrapper(doc, child_id)
}

#[inline]
fn push_children_and_pseudos(layout_children: &mut Vec<usize>, node: &Node) {
    if let Some(before) = node.before {
        layout_children.push(before);
    }
    layout_children.extend(node.children.iter().copied().filter(|child_id| {
        let child_node = node.with(*child_id);
        child_node.data.kind() != NodeKind::Comment
    }));
    if let Some(after) = node.after {
        layout_children.push(after);
    }
}

#[inline]
fn push_non_whitespace_children_and_pseudos(layout_children: &mut Vec<usize>, node: &Node) {
    if let Some(before) = node.before {
        layout_children.push(before);
    }
    layout_children.extend(node.children.iter().copied().filter(|child_id| {
        let child_node = node.with(*child_id);
        !child_node.is_whitespace_node() && child_node.data.kind() != NodeKind::Comment
    }));
    if let Some(after) = node.after {
        layout_children.push(after);
    }
}

/// Convert a relative line height to an absolute one
#[inline]
fn resolve_line_height(line_height: parley::LineHeight, font_size: f32) -> f32 {
    match line_height {
        parley::LineHeight::FontSizeRelative(relative) => relative * font_size,
        parley::LineHeight::Absolute(absolute) => absolute,
        parley::LineHeight::MetricsRelative(relative) => relative * font_size, //unreachable!(),
    }
}

pub(crate) fn collect_layout_children(
    doc: &mut BaseDocument,
    container_node_id: usize,
    layout_children: &mut Vec<usize>,
    anonymous_block_id: &mut Option<usize>,
) {
    // Reset construction flags; hold onto any existing inline TextLayout so
    // `all_inline` can reuse its allocated Parley buffers without reallocating.
    // If this element is no longer an inline root, the taken Box drops on return.
    doc.nodes[container_node_id]
        .flags
        .reset_construction_flags();
    let existing_inline_layout = doc.nodes[container_node_id]
        .element_data_mut()
        .and_then(|el| el.take_inline_layout());

    flush_pseudo_elements(doc, container_node_id);

    if let Some(el) = doc.nodes[container_node_id].data.downcast_element() {
        // Handle text inputs and iframes (iframes render their sub-document, not fallback children)
        let tag_name = el.name.local.as_ref();
        if tag_name == "iframe" {
            return;
        }
        if matches!(tag_name, "input" | "textarea") {
            let type_attr: Option<&str> = doc.nodes[container_node_id]
                .data
                .downcast_element()
                .and_then(|el| el.attr(local_name!("type")));
            if tag_name == "textarea" {
                create_text_editor(doc, container_node_id, true);
                return;
            } else if matches!(
                type_attr,
                None | Some("text" | "password" | "email" | "number" | "search" | "tel" | "url")
            ) {
                create_text_editor(doc, container_node_id, false);
                return;
            } else if matches!(type_attr, Some("checkbox" | "radio")) {
                create_checkbox_input(doc, container_node_id);
                return;
            }
        }

        #[cfg(feature = "svg")]
        if matches!(tag_name, "svg") {
            let mut outer_html = doc.get_node(container_node_id).unwrap().outer_html();

            // HACK: usvg fails to parse SVGs that don't have the SVG xmlns set. So inject it
            // if the generated source doesn't have it.
            if !outer_html.contains("xmlns") {
                outer_html =
                    outer_html.replace("<svg", "<svg xmlns=\"http://www.w3.org/2000/svg\"");
            }
            if outer_html.contains("xlink:") && !outer_html.contains("xmlns:xlink") {
                outer_html = outer_html.replace(
                    "<svg",
                    "<svg xmlns:xlink=\"http://www.w3.org/1999/xlink\"",
                );
            }

            // Forward document-level `<symbol>` / `<defs>` targets referenced by
            // `<use href="#...">` / `<use xlink:href="#...">` into an inline `<defs>`
            // block so SVG icon sprites render cleanly inside `usvg`.
            if outer_html.contains("<use") && outer_html.contains('#') {
                let mut injected_defs = String::new();
                let mut seen_refs: Vec<String> = Vec::new();
                let bytes = outer_html.as_bytes();
                let mut pos = 0usize;
                while let Some(rel) = outer_html[pos..].find("href=\"#") {
                    let id_start = pos + rel + "href=\"#".len();
                    if let Some(id_end_rel) = outer_html[id_start..].find('"') {
                        let ref_id = &outer_html[id_start..id_start + id_end_rel];
                        if !ref_id.is_empty()
                            && !seen_refs.iter().any(|s| s == ref_id)
                            && !outer_html.contains(&format!("id=\"{ref_id}\""))
                        {
                            seen_refs.push(ref_id.to_string());
                            if let Some(target_id) = doc.get_element_by_id(ref_id)
                                && target_id != container_node_id
                                && let Some(target_node) = doc.get_node(target_id)
                            {
                                injected_defs.push_str(&target_node.outer_html());
                            }
                        }
                        pos = id_start + id_end_rel + 1;
                    } else {
                        break;
                    }
                    if pos >= bytes.len() {
                        break;
                    }
                }
                if !injected_defs.is_empty()
                    && let Some(gt) = outer_html.find('>')
                {
                    let mut with_defs =
                        String::with_capacity(outer_html.len() + injected_defs.len() + 15);
                    with_defs.push_str(&outer_html[..=gt]);
                    with_defs.push_str("<defs>");
                    with_defs.push_str(&injected_defs);
                    with_defs.push_str("</defs>");
                    with_defs.push_str(&outer_html[gt + 1..]);
                    outer_html = with_defs;
                }
            }

            // Collect inherited `fill` / `stroke` declarations from this `<svg>`
            // or its ancestor wrappers — checking both inline `style` attributes
            // (e.g. `<div style="fill: currentcolor"><svg>`) AND simple tag/class/id
            // rules in document SVG CSS (e.g. `.icon-wrap { fill: currentcolor; }`).
            let svg_css = doc.combined_svg_css();
            let mut inherited_svg_css = String::new();
            {
                let mut found_fill: Option<String> = None;
                let mut found_stroke: Option<String> = None;
                fn extract_decls(
                    found_fill: &mut Option<String>,
                    found_stroke: &mut Option<String>,
                    decls: &str,
                ) {
                    for decl in decls.split(';') {
                        if let Some((k, v)) = decl.split_once(':') {
                            let kl = k.trim().to_ascii_lowercase();
                            let val = v
                                .trim()
                                .strip_suffix("!important")
                                .unwrap_or(v.trim())
                                .trim();
                            if val.is_empty() {
                                continue;
                            }
                            if kl == "fill" && found_fill.is_none() {
                                *found_fill = Some(val.to_string());
                            } else if kl == "stroke" && found_stroke.is_none() {
                                *found_stroke = Some(val.to_string());
                            }
                        }
                    }
                }

                let mut cur_id = Some(container_node_id);
                let mut hops = 0usize;
                while let Some(id) = cur_id {
                    if hops >= 8 || (found_fill.is_some() && found_stroke.is_some()) {
                        break;
                    }
                    hops += 1;
                    let Some(n) = doc.get_node(id) else { break };
                    if let Some(style_attr) = n.attr(local_name!("style")) {
                        extract_decls(&mut found_fill, &mut found_stroke, style_attr);
                    }
                    if !svg_css.is_empty()
                        && (found_fill.is_none() || found_stroke.is_none())
                        && let Some(el_data) = n.element_data()
                    {
                        let n_tag = el_data.name.local.as_ref();
                        let n_id = n.attr(local_name!("id"));
                        let n_classes = n.attr(local_name!("class"));
                        let matches_simple_sel = |sel: &str| -> bool {
                            let s = sel.trim();
                            if s.is_empty() || s.contains(' ') || s.contains('>') || s.contains('+') || s.contains('~') {
                                return false;
                            }
                            if let Some(cls) = s.strip_prefix('.') {
                                return n_classes.is_some_and(|c| c.split_whitespace().any(|tok| tok == cls));
                            }
                            if let Some(want_id) = s.strip_prefix('#') {
                                return n_id == Some(want_id);
                            }
                            s.eq_ignore_ascii_case(n_tag)
                        };
                        let mut rest = svg_css;
                        while let Some(open) = rest.find('{') {
                            let prelude = &rest[..open];
                            let after_open = &rest[open + 1..];
                            let Some(close) = after_open.find('}') else { break };
                            let body = &after_open[..close];
                            if prelude.split(',').any(matches_simple_sel) {
                                extract_decls(&mut found_fill, &mut found_stroke, body);
                            }
                            rest = &after_open[close + 1..];
                        }
                    }
                    cur_id = n.parent;
                }
                if found_fill.is_some() || found_stroke.is_some() {
                    inherited_svg_css.push_str("svg{");
                    if let Some(f) = found_fill {
                        inherited_svg_css.push_str("fill:");
                        inherited_svg_css.push_str(&f);
                        inherited_svg_css.push(';');
                    }
                    if let Some(s) = found_stroke {
                        inherited_svg_css.push_str("stroke:");
                        inherited_svg_css.push_str(&s);
                        inherited_svg_css.push(';');
                    }
                    inherited_svg_css.push('}');
                }
            }

            // Filter document SVG CSS rules down to only rules whose selector can
            // match something inside `outer_html` before resolving `var(--...)` and
            // handing the `<style>` block to `usvg`. On CSS-heavy pages with dozens
            // of inline SVG icons this avoids resolving and parsing unrelated rules
            // once per `<svg>`.
            let filtered_svg_css = if svg_css.is_empty() {
                String::new()
            } else {
                let mut kept = String::new();
                let mut rest = svg_css;
                while let Some(open) = rest.find('{') {
                    let prelude = &rest[..open];
                    let after_open = &rest[open + 1..];
                    let Some(close) = after_open.find('}') else { break };
                    let body = &after_open[..close];
                    let relevant = prelude.split(',').any(|sel| {
                        let s = sel.trim();
                        if s.is_empty() || s.contains('*') || s.eq_ignore_ascii_case("svg") {
                            return true;
                        }
                        // Check the last compound selector segment (what targets the SVG node).
                        let tail = s
                            .rsplit(|c: char| c.is_ascii_whitespace() || matches!(c, '>' | '+' | '~'))
                            .next()
                            .unwrap_or(s);
                        let mut matched_token = false;
                        // Check `.class` and `#id` tokens in the tail against `outer_html`.
                        let bytes = tail.as_bytes();
                        let mut i = 0;
                        while i < bytes.len() {
                            if bytes[i] == b'.' || bytes[i] == b'#' {
                                matched_token = true;
                                let start = i + 1;
                                let mut end = start;
                                while end < bytes.len()
                                    && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'-' || bytes[end] == b'_')
                                {
                                    end += 1;
                                }
                                let ident = &tail[start..end];
                                if !ident.is_empty() && outer_html.contains(ident) {
                                    return true;
                                }
                                i = end;
                            } else {
                                i += 1;
                            }
                        }
                        if matched_token {
                            return false;
                        }
                        // Plain tag selector (e.g. `path`, `circle`, `g`): check `<tag` in `outer_html`.
                        let tag_end = tail
                            .find([':', '[', '.', '#'])
                            .unwrap_or(tail.len());
                        let tag = &tail[..tag_end];
                        if tag.is_empty() {
                            return true;
                        }
                        // Fast case-sensitive check for lowercase SVG tags.
                        let mut needle = [0u8; 32];
                        if tag.len() < needle.len() {
                            needle[0] = b'<';
                            for (dst, &b) in needle[1..1 + tag.len()].iter_mut().zip(tag.as_bytes()) {
                                *dst = b.to_ascii_lowercase();
                            }
                            if let Ok(pat) = std::str::from_utf8(&needle[..1 + tag.len()]) {
                                return outer_html.contains(pat);
                            }
                        }
                        true
                    });
                    if relevant {
                        kept.push_str(prelude);
                        kept.push('{');
                        kept.push_str(body);
                        kept.push('}');
                    }
                    rest = &after_open[close + 1..];
                }
                kept
            };

            // Inject matching document SVG presentation CSS rules and inherited
            // ancestor `fill`/`stroke` rules with `var(--...)` and `currentColor`
            // resolved against this `<svg>`'s Stylo computed styles.
            if !filtered_svg_css.is_empty() || !inherited_svg_css.is_empty() {
                let raw_css = if inherited_svg_css.is_empty() {
                    filtered_svg_css
                } else if filtered_svg_css.is_empty() {
                    inherited_svg_css
                } else {
                    format!("{inherited_svg_css}\n{filtered_svg_css}")
                };
                let resolved_css = if let Some(styles) = doc.get_node(container_node_id).and_then(|n| n.primary_styles()) {
                    let mut css = crate::node::resolve_css_vars_in_attr(&raw_css, &styles, 0);
                    if css.contains("currentColor")
                        || css.contains("currentcolor")
                        || css.contains("CURRENTCOLOR")
                    {
                        let color = crate::node::color_to_svg_rgb(&styles.clone_color());
                        css = css
                            .replace("currentColor", &color)
                            .replace("currentcolor", &color)
                            .replace("CURRENTCOLOR", &color);
                    }
                    css
                } else {
                    raw_css
                };
                if let Some(gt) = outer_html.find('>') {
                    let mut injected = String::with_capacity(outer_html.len() + resolved_css.len() + 15);
                    injected.push_str(&outer_html[..=gt]);
                    injected.push_str("<style>");
                    injected.push_str(&resolved_css);
                    injected.push_str("</style>");
                    injected.push_str(&outer_html[gt + 1..]);
                    outer_html = injected;
                }
            }

            // Remove contruction damage from subtree
            doc.iter_subtree_mut(container_node_id, |id: usize, doc: &mut BaseDocument| {
                doc.nodes[id].remove_damage(CONSTRUCT_BOX | CONSTRUCT_DESCENDENT | CONSTRUCT_FC);
            });

            // Skip re-parsing unchanged inline `<svg>` trees across resolves (huge win on icon-heavy UIs).
            let svg_hash = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                outer_html.hash(&mut h);
                h.finish().max(1)
            };
            if let Some(el) = doc.get_node(container_node_id).and_then(|n| n.element_data())
                && el.svg_hash == svg_hash
                && matches!(el.special_data, SpecialElementData::Image(ref img) if matches!(**img, crate::node::ImageData::Svg(_)))
            {
                return;
            }

            // Opt-in (`ZIPP_DEBUG_SVG=1`). Construction reruns on every restyle
            // that damages the box, so on an icon-heavy page these lines ran to
            // ~170k a minute — a real cost on a Windows console, not just noise.
            static DEBUG_SVG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            let debug_svg = *DEBUG_SVG.get_or_init(|| std::env::var_os("ZIPP_DEBUG_SVG").is_some());
            if debug_svg {
                eprintln!("[SVG] Parsing: {}", &outer_html[..outer_html.floor_char_boundary(200)]);
            }
            match crate::util::parse_svg_cached(outer_html.as_bytes()) {
                Ok(svg) => {
                    if debug_svg {
                        eprintln!("[SVG] OK: {}x{}", svg.size().width(), svg.size().height());
                    }
                    let el = doc
                        .get_node_mut(container_node_id)
                        .unwrap()
                        .element_data_mut()
                        .unwrap();
                    el.special_data = SpecialElementData::Image(Box::new(crate::node::ImageData::Svg(svg)));
                    el.svg_hash = svg_hash;
                }
                Err(err) => {
                    if debug_svg {
                        eprintln!("[SVG] Parse error: {err}");
                    }
                    #[cfg(feature = "tracing")]
                    tracing::warn!(
                        node_id = container_node_id,
                        html = outer_html,
                        error = ?err,
                        "SVG parse failed",
                    );
                    #[cfg(not(feature = "tracing"))]
                    let _ = err;
                }
            };
            return;
        }

        // Only `<ol>` has `start` and `reversed` attributes (HTML §4.4.5).
        // `reversed` is an HTML boolean attribute (presence enables it); when `start`
        // is omitted on a reversed `<ol>`, the starting ordinal equals the number of
        // list-item children.
        let (mut index, reversed) = if tag_name == "ol" {
            let is_reversed = el.has_attr(local_name!("reversed"));
            let explicit_start = el
                .attr(local_name!("start"))
                .and_then(|s| s.trim().parse::<i64>().ok());
            let start_val = match explicit_start {
                Some(s) => s,
                None if is_reversed => {
                    let count = doc.nodes[container_node_id]
                        .children
                        .iter()
                        .filter(|&&cid| {
                            doc.nodes[cid]
                                .primary_styles()
                                .is_some_and(|s| s.get_box().display.is_list_item())
                        })
                        .count();
                    count.max(1) as i64
                }
                None => 1,
            };
            (start_val, is_reversed)
        } else {
            (1, false)
        };
        collect_list_item_children(doc, &mut index, reversed, container_node_id);
    }

    // Skip further construction if the node has no children or psuedo-children
    {
        let node = &doc.nodes[container_node_id];
        if node.children.is_empty() && node.before.is_none() && node.after.is_none() {
            return;
        }
    }

    let container_display = doc.nodes[container_node_id].display_style().unwrap_or(
        match doc.nodes[container_node_id].data.kind() {
            NodeKind::AnonymousBlock => Display::Block,
            _ => Display::Inline,
        },
    );

    // A table with no rows or cells is one anonymous cell: build it as a block
    // (see `has_table_parts`).
    let container_inside = match container_display.inside() {
        DisplayInside::Table if !super::table::has_table_parts(doc, container_node_id) => DisplayInside::Flow,
        inside => inside,
    };

    match container_inside {
        DisplayInside::None => {}
        DisplayInside::Contents => {
            doc.nodes[container_node_id]
                .remove_damage(CONSTRUCT_BOX | CONSTRUCT_DESCENDENT | CONSTRUCT_FC);
            // Take children array from node to avoid borrow checker issues.
            let children = std::mem::take(&mut doc.nodes[container_node_id].children);

            for child_id in children.iter().copied() {
                collect_layout_children(doc, child_id, layout_children, anonymous_block_id)
            }

            // Put children array back
            doc.nodes[container_node_id].children = children;
        }
        DisplayInside::Flow | DisplayInside::FlowRoot | DisplayInside::TableCell => {
            let mut all_block = true;
            let mut all_inline = true;
            let mut all_out_of_flow = true;
            let mut has_contents = false;
            // The children as boxes: a `display:contents` child stands for its
            // own children, recursively. It used to count as nothing, so a
            // block whose only child was `contents` around block children took
            // them all to be inline and laid them out as an inline formatting
            // context: a `height:100%` among them resolved to nothing, and an
            // Zero-alloc fast path when no child has `display: contents` (99%+ of boxes).
            let mut contents_boxes: Option<Vec<usize>> = None;
            for (idx, &child_id) in doc.nodes[container_node_id].children.iter().enumerate() {
                if is_flattenable_in_flow(doc, child_id) {
                    has_contents = true;
                    let mut boxes = Vec::with_capacity(doc.nodes[container_node_id].children.len());
                    boxes.extend_from_slice(&doc.nodes[container_node_id].children[..idx]);
                    fn collect_contents(doc: &BaseDocument, node_id: usize, out: &mut Vec<usize>) {
                        for &cid in &doc.nodes[node_id].children {
                            if is_flattenable_in_flow(doc, cid) {
                                collect_contents(doc, cid, out);
                            } else {
                                out.push(cid);
                            }
                        }
                    }
                    collect_contents(doc, child_id, &mut boxes);
                    for &rest_id in &doc.nodes[container_node_id].children[idx + 1..] {
                        if is_flattenable_in_flow(doc, rest_id) {
                            collect_contents(doc, rest_id, &mut boxes);
                        } else {
                            boxes.push(rest_id);
                        }
                    }
                    contents_boxes = Some(boxes);
                    break;
                }
            }
            let child_slice: &[usize] = match contents_boxes.as_deref() {
                Some(v) => v,
                None => &doc.nodes[container_node_id].children,
            };
            for child in child_slice.iter().copied().map(|child_id| &doc.nodes[child_id]) {
                // Unwraps on Text and SVG nodes
                let style = child.primary_styles();
                let style = style.as_ref();
                let display = style
                    .map(|s| s.clone_display())
                    .unwrap_or(Display::inline());
                {
                    let position = style
                        .map(|s| s.clone_position())
                        .unwrap_or(PositionProperty::Static);
                    let float = style.map(|s| s.clone_float()).unwrap_or(Float::None);

                    // Ignore nodes that are entirely whitespace
                    if child.is_whitespace_node() {
                        continue;
                    }

                    let is_in_flow = matches!(
                        position,
                        PositionProperty::Static
                            | PositionProperty::Relative
                            | PositionProperty::Sticky
                    ) && matches!(float, Float::None);

                    if !is_in_flow {
                        continue;
                    }

                    all_out_of_flow = false;
                    match display.outside() {
                        DisplayOutside::None => {}
                        DisplayOutside::Block
                        | DisplayOutside::TableCaption
                        | DisplayOutside::InternalTable => all_inline = false,
                        DisplayOutside::Inline => {
                            all_block = false;

                            // We need the "complex" tree fixing when an inline contains a block
                            if child.is_or_contains_block() {
                                all_inline = false;
                            }
                        }
                    }
                }
            }

            // (Not with a `contents` child: these push the children as they are,
            // and a `contents` node is no box.)
            if all_out_of_flow && !has_contents {
                return push_non_whitespace_children_and_pseudos(
                    layout_children,
                    &doc.nodes[container_node_id],
                );
            }

            // TODO: fix display:contents
            if all_inline {
                let layout = existing_inline_layout.unwrap_or_else(|| Box::new(TextLayout::new()));

                // Queue node for inline layout construction. Deferring construction of inline layouts to a
                // dedicated phase allows us to multithread the expensive text shaping step.
                doc.deferred_construction_nodes.push(ConstructionTask {
                    node_id: container_node_id,
                    data: ConstructionTaskData::InlineLayout(layout),
                });
                doc.nodes[container_node_id]
                    .flags
                    .insert(NodeFlags::IS_INLINE_ROOT);

                find_inline_layout_embedded_boxes(doc, container_node_id, layout_children);
                return;
            }

            // If the children are either all inline or all block then simply return the regular children
            // as the layout children
            if all_block & !has_contents {
                return push_non_whitespace_children_and_pseudos(
                    layout_children,
                    &doc.nodes[container_node_id],
                );
            } else if all_inline & !has_contents {
                return push_children_and_pseudos(layout_children, &doc.nodes[container_node_id]);
            }

            #[inline]
            fn block_item_needs_wrap(
                child_node_kind: NodeKind,
                display_outside: DisplayOutside,
            ) -> bool {
                child_node_kind == NodeKind::Text || display_outside == DisplayOutside::Inline
            }
            collect_complex_layout_children(
                doc,
                container_node_id,
                layout_children,
                anonymous_block_id,
                false,
                block_item_needs_wrap,
            );
        }
        DisplayInside::Flex | DisplayInside::Grid => {
            let has_text_node_or_contents = doc.nodes[container_node_id]
                .children
                .iter()
                .copied()
                .map(|child_id| &doc.nodes[child_id])
                .any(|child| {
                    let display = child.display_style().unwrap_or(Display::inline());
                    let node_kind = child.data.kind();
                    display.inside() == DisplayInside::Contents || node_kind == NodeKind::Text
                });

            if !has_text_node_or_contents {
                return push_non_whitespace_children_and_pseudos(
                    layout_children,
                    &doc.nodes[container_node_id],
                );
            }

            #[inline]
            fn flex_or_grid_item_needs_wrap(
                child_node_kind: NodeKind,
                _display_outside: DisplayOutside,
            ) -> bool {
                child_node_kind == NodeKind::Text
            }
            collect_complex_layout_children(
                doc,
                container_node_id,
                layout_children,
                anonymous_block_id,
                true,
                flex_or_grid_item_needs_wrap,
            );
        }

        DisplayInside::Table => {
            // Replaced elements (`img`/`video`/`canvas`/`svg`) are laid out by the
            // replaced-element path, never as tables — overwriting their `special_data`
            // with `TableRoot` breaks image/canvas/video layout and panics.
            let is_replaced = doc
                .nodes
                .get(container_node_id)
                .and_then(|n| n.element_data())
                .is_some_and(|el| {
                    matches!(
                        el.name.local,
                        local_name!("img") | local_name!("video") | local_name!("canvas")
                    ) || (cfg!(feature = "svg") && el.name.local == local_name!("svg"))
                });
            if is_replaced {
                return;
            }
            let (table_context, tlayout_children) = build_table_context(doc, container_node_id);
            #[allow(clippy::arc_with_non_send_sync)]
            let data = SpecialElementData::TableRoot(Arc::new(table_context));
            doc.nodes[container_node_id]
                .flags
                .insert(NodeFlags::IS_TABLE_ROOT);
            doc.nodes[container_node_id]
                .data
                .downcast_element_mut()
                .unwrap()
                .special_data = data;
            if let Some(before) = doc.nodes[container_node_id].before {
                layout_children.push(before);
            }
            layout_children.extend_from_slice(&tlayout_children);
            if let Some(after) = doc.nodes[container_node_id].after {
                layout_children.push(after);
            }
        }

        _ => {
            push_non_whitespace_children_and_pseudos(
                layout_children,
                &doc.nodes[container_node_id],
            );
        }
    }
}

fn flush_pseudo_elements(doc: &mut BaseDocument, node_id: usize) {
    let (before_style, after_style, before_node_id, after_node_id) = {
        let node = &doc.nodes[node_id];

        let before_node_id = node.before;
        let after_node_id = node.after;

        // Note: yes these are kinda backwards
        let style_data = node.stylo_element_data.get();
        let before_style = style_data
            .as_ref()
            .and_then(|d| d.styles.pseudos.as_array()[1].clone());
        let after_style = style_data
            .as_ref()
            .and_then(|d| d.styles.pseudos.as_array()[0].clone());

        (before_style, after_style, before_node_id, after_node_id)
    };

    // Sync pseudo element
    // TODO: Make incremental
    for (idx, pe_style, pe_node_id) in [
        (1, before_style, before_node_id),
        (0, after_style, after_node_id),
    ] {
        // Delete psuedo element if it exists but shouldn't
        if let (Some(pe_node_id), None) = (pe_node_id, &pe_style) {
            doc.remove_and_drop_pe(pe_node_id);
            let node = &mut doc.nodes[node_id];
            node.set_pe_by_index(idx, None);
            node.insert_damage(ALL_DAMAGE);
        }

        // Create pseudo element if it should exist but doesn't
        if let (None, Some(pe_style)) = (pe_node_id, &pe_style) {
            let new_node_id = doc.create_node(NodeData::AnonymousBlock(ElementData::new(
                DUMMY_NAME,
                Vec::new(),
            )));
            doc.nodes[new_node_id].parent = Some(node_id);
            doc.nodes[new_node_id].layout_parent.set(Some(node_id));
            if doc.nodes[node_id].flags.contains(NodeFlags::IS_IN_DOCUMENT) {
                doc.nodes[new_node_id]
                    .flags
                    .insert(NodeFlags::IS_IN_DOCUMENT);
            }

            let resolved_text = resolve_pseudo_content(doc, node_id, pe_style);
            if !resolved_text.is_empty() {
                let text_node_id = doc.create_text_node(&resolved_text);
                doc.nodes[new_node_id].children.push(text_node_id);
            }

            let mut element_data = StyloElementData::default();
            element_data.styles.primary = Some(pe_style.clone());
            element_data.set_restyled();
            element_data.damage = ALL_DAMAGE;
            *doc.nodes[new_node_id].stylo_element_data.ensure_init_mut() = element_data;

            let node = &mut doc.nodes[node_id];
            node.set_pe_by_index(idx, Some(new_node_id));
            node.insert_damage(ALL_DAMAGE);
        }

        // Else: Update pseudo-element styles AND dynamic generated content
        if let (Some(pe_node_id), Some(pe_style)) = (pe_node_id, pe_style) {
            let resolved_text = resolve_pseudo_content(doc, node_id, &pe_style);
            let existing_child = doc.nodes[pe_node_id].children.first().copied();
            match existing_child {
                Some(child_id) if !resolved_text.is_empty() => {
                    if let Some(td) = doc.nodes[child_id].text_data_mut() {
                        if td.content != resolved_text {
                            td.content = resolved_text;
                            doc.nodes[node_id].insert_damage(ALL_DAMAGE);
                        }
                    }
                }
                Some(_) if resolved_text.is_empty() => {
                    doc.nodes[pe_node_id].children.clear();
                    doc.nodes[node_id].insert_damage(ALL_DAMAGE);
                }
                None if !resolved_text.is_empty() => {
                    let text_node_id = doc.create_text_node(&resolved_text);
                    doc.nodes[pe_node_id].children.push(text_node_id);
                    doc.nodes[node_id].insert_damage(ALL_DAMAGE);
                }
                _ => {}
            }

            let mut node_styles = doc.nodes[pe_node_id].stylo_element_data.get_mut();
            let node_styles = &mut node_styles.as_mut().unwrap();
            node_styles.damage.insert(ALL_DAMAGE);
            let primary_styles = &mut node_styles.styles.primary;

            if !std::ptr::eq(&**primary_styles.as_ref().unwrap(), &*pe_style) {
                *primary_styles = Some(pe_style);
                node_styles.set_restyled();
            }
        }
    }
}

/// Evaluate all `ContentItem`s in a `::before`/`::after` `content` property
/// (`String`, `Attr(...)`, `OpenQuote`, `CloseQuote`, multi-item lists).
fn resolve_pseudo_content(
    doc: &BaseDocument,
    owner_node_id: usize,
    pe_style: &style::properties::ComputedValues,
) -> String {
    let content = &pe_style.get_counters().content;
    let Content::Items(item_data) = content else {
        return String::new();
    };
    let items = &item_data.items[0..item_data.alt_start.min(item_data.items.len())];
    let mut out = String::new();
    for item in items {
        match item {
            ContentItem::String(owned_str) => out.push_str(owned_str.as_ref()),
            ContentItem::Attr(attr) => {
                if let Some(elem) = doc.nodes[owner_node_id].element_data() {
                    if let Some(val) = elem
                        .attrs()
                        .iter()
                        .find(|a| a.name.local.as_ref() == attr.attribute.as_ref())
                    {
                        out.push_str(&val.value);
                    }
                }
            }
            ContentItem::OpenQuote => {
                // Count enclosing `<q>` ancestors to pick primary vs secondary quote pair.
                let mut depth = 0usize;
                let mut p = doc.nodes[owner_node_id].parent;
                while let Some(pid) = p {
                    if doc.nodes[pid].data.is_element_with_tag_name(&local_name!("q")) {
                        depth += 1;
                    }
                    p = doc.nodes[pid].parent;
                }
                out.push(if depth.is_multiple_of(2) { '“' } else { '‘' });
            }
            ContentItem::CloseQuote => {
                let mut depth = 0usize;
                let mut p = doc.nodes[owner_node_id].parent;
                while let Some(pid) = p {
                    if doc.nodes[pid].data.is_element_with_tag_name(&local_name!("q")) {
                        depth += 1;
                    }
                    p = doc.nodes[pid].parent;
                }
                out.push(if depth.is_multiple_of(2) { '”' } else { '’' });
            }
            _ => {}
        }
    }
    out
}

/// Handles the cases where there are text nodes or inline nodes that need to be wrapped in an anonymous block node
fn collect_complex_layout_children(
    doc: &mut BaseDocument,
    container_node_id: usize,
    layout_children: &mut Vec<usize>,
    anonymous_block_id: &mut Option<usize>,
    hide_whitespace: bool,
    needs_wrap: fn(NodeKind, DisplayOutside) -> bool,
) {
    fn block_is_only_whitespace(doc: &BaseDocument, node_id: usize) -> bool {
        for child_id in doc.nodes[node_id].children.iter().copied() {
            let child = &doc.nodes[child_id];
            if !child.is_whitespace_node() {
                return false;
            }
        }

        true
    }

    doc.iter_children_and_pseudos_mut(container_node_id, |child_id, doc| {
        // Get node kind (text, element, comment, etc)
        let child_node_kind = doc.nodes[child_id].data.kind();

        // Get Display style. Default to inline because nodes without styles are probably text nodes
        let contains_block = doc.nodes[child_id].is_or_contains_block();
        let child_display = &doc.nodes[child_id]
            .display_style()
            .unwrap_or(Display::inline());
        let display_inside = child_display.inside();
        let display_outside = if contains_block {
            DisplayOutside::Block
        } else {
            child_display.outside()
        };

        let is_whitespace_node = doc.nodes[child_id].is_whitespace_node();

        // Skip comment nodes. Note that we do *not* skip `Display::None` nodes as they may need to be hidden.
        // Taffy knows how to deal with `Display::None` children.
        //
        // Also hide all-whitespace flexbox children as these should be ignored
        if child_node_kind == NodeKind::Comment || (hide_whitespace && is_whitespace_node) {
            // return;
        }
        // A `display:contents` node has no box: its children take its place, as
        // children of THIS container, under this container's rules. It used to be
        // handed to `collect_layout_children`, which treats each of those children
        // as a container and collects *their* children -- one level too deep. On
        // MDN, `main{display:contents}` in the page grid took the grid item inside
        // it (`.layout__header`, `grid-area:header`) away too, and its heading and
        // article became auto-placed grid items, the article in a 32px column.
        else if display_inside == DisplayInside::Contents
            || (!hide_whitespace && is_transparent_inline_block_wrapper(doc, child_id))
        {
            doc.nodes[child_id]
                .remove_damage(CONSTRUCT_BOX | CONSTRUCT_DESCENDENT | CONSTRUCT_FC);
            collect_complex_layout_children(
                doc,
                child_id,
                layout_children,
                anonymous_block_id,
                hide_whitespace,
                needs_wrap,
            )
        }
        // Push nodes that need wrapping into the current "anonymous block container".
        // If there is not an open one then we create one.
        else if needs_wrap(child_node_kind, display_outside) {
            use style::selector_parser::PseudoElement;

            if anonymous_block_id.is_none() {
                const NAME: QualName = QualName {
                    prefix: None,
                    ns: ns!(html),
                    local: local_name!("div"),
                };
                let node_id =
                    doc.create_node(NodeData::AnonymousBlock(ElementData::new(NAME, Vec::new())));

                // Set style data (guard against containers whose styles were cleared by `display: none`).
                let Some(parent_style) = doc.nodes[container_node_id].primary_styles() else {
                    doc.nodes.remove(node_id);
                    return;
                };
                let read_guard = doc.guard.read();
                let guards = StylesheetGuards::same(&read_guard);
                let style = doc.stylist.style_for_anonymous::<&Node>(
                    &guards,
                    &PseudoElement::ServoAnonymousBox,
                    &parent_style,
                );
                let mut stylo_element_data = StyloElementData {
                    damage: ALL_DAMAGE,
                    ..Default::default()
                };
                drop(parent_style);

                stylo_element_data.styles.primary = Some(style);
                stylo_element_data.set_restyled();

                *doc.nodes[node_id].stylo_element_data.ensure_init_mut() = stylo_element_data;

                if doc.nodes[container_node_id]
                    .flags
                    .contains(NodeFlags::IS_IN_DOCUMENT)
                {
                    doc.nodes[node_id].flags.insert(NodeFlags::IS_IN_DOCUMENT);
                }
                doc.nodes[node_id].parent = Some(container_node_id);
                doc.nodes[node_id]
                    .layout_parent
                    .set(Some(container_node_id));

                layout_children.push(node_id);
                *anonymous_block_id = Some(node_id);
            }

            doc.nodes[anonymous_block_id.unwrap()]
                .children
                .push(child_id);
        }
        // Else push the child directly (and close any open "anonymous block container")
        else {
            // If anonymous block node only contains whitespace then delete it
            if let Some(anon_id) = *anonymous_block_id {
                if block_is_only_whitespace(doc, anon_id) {
                    layout_children.pop();
                    doc.nodes.remove(anon_id);
                }
            }

            *anonymous_block_id = None;
            layout_children.push(child_id);
        }
    });

    // If anonymous block node only contains whitespace then delete it
    if let Some(anon_id) = *anonymous_block_id {
        if block_is_only_whitespace(doc, anon_id) {
            layout_children.pop();
            doc.nodes.remove(anon_id);
            *anonymous_block_id = None;
        }
    }
}

impl BaseDocument {
    /// The text a text field starts with: a `<textarea>`'s content, an
    /// `<input>`'s value attribute.
    pub(crate) fn text_field_initial_text(&self, id: usize) -> String {
        let node = &self.nodes[id];
        let Some(el) = node.element_data() else {
            return String::new();
        };
        if el.name.local == local_name!("textarea") {
            node.children
                .iter()
                .filter_map(|&child| self.nodes[child].text_data())
                .map(|text| text.content.as_str())
                .collect()
        } else {
            el.attr(local_name!("value")).unwrap_or("").to_string()
        }
    }
}

fn create_text_editor(doc: &mut BaseDocument, input_element_id: usize, is_multiline: bool) {
    // A <textarea> starts with its content, as in any browser. Only a value
    // attribute was read, which a textarea never has: every one started empty,
    // a code editor's included.
    let initial_text = doc.text_field_initial_text(input_element_id);
    let node = &mut doc.nodes[input_element_id];
    let parley_style = node
        .primary_styles()
        .as_ref()
        .map(|s| stylo_to_parley::style(node.id, s))
        .unwrap_or_default();
    let placeholder = node.attr(local_name!("placeholder")).filter(|p| !p.is_empty()).map(str::to_string);
    let text_align = node
        .primary_styles()
        .map(|s| s.clone_text_align())
        .unwrap_or(style::values::computed::TextAlign::Start);
    let parley_align = match text_align {
        style::values::computed::TextAlign::Center
        | style::values::computed::TextAlign::MozCenter => parley::Alignment::Center,
        style::values::computed::TextAlign::Right
        | style::values::computed::TextAlign::End
        | style::values::computed::TextAlign::MozRight => parley::Alignment::End,
        _ => parley::Alignment::Start,
    };

    let element = &mut node.data.downcast_element_mut().unwrap();
    if !matches!(element.special_data, SpecialElementData::TextInput(_)) {
        let mut text_input_data = TextInputData::new(is_multiline);
        let editor = &mut text_input_data.editor;
        editor.set_text(&initial_text);
        element.special_data = SpecialElementData::TextInput(text_input_data);
    }

    let SpecialElementData::TextInput(text_input_data) = &mut element.special_data else {
        unreachable!();
    };

    let scale = doc.viewport.scale_f64() as f32;
    let scale_bits = scale.to_bits();
    let (style_changed, placeholder_changed) = match text_input_data.cached_style.as_deref() {
        Some(c) => (
            c.scale_bits != scale_bits || c.alignment != parley_align || c.style != parley_style,
            c.placeholder != placeholder,
        ),
        None => (true, true),
    };
    if !style_changed && !placeholder_changed {
        return;
    }

    let style_editor = |editor: &mut parley::PlainEditor<TextBrush>| {
        editor.set_scale(scale);
        editor.set_width(None);
        editor.set_alignment(parley_align);
        let styles = editor.edit_styles();
        styles.retain(|_| false);
        styles.insert(StyleProperty::FontSize(parley_style.font_size));
        styles.insert(StyleProperty::LineHeight(parley_style.line_height));
        styles.insert(StyleProperty::Brush(parley_style.brush));
        // The field's own font, not the default face: a monospace code editor
        // typed in a proportional one, its caret drifting off the text a page
        // draws over it, and clicks landing on the wrong letters.
        styles.insert(StyleProperty::FontFamily(parley_style.font_family.clone()));
        styles.insert(StyleProperty::FontWidth(parley_style.font_width));
        styles.insert(StyleProperty::FontStyle(parley_style.font_style));
        styles.insert(StyleProperty::FontWeight(parley_style.font_weight));
        styles.insert(StyleProperty::LetterSpacing(parley_style.letter_spacing));
        styles.insert(StyleProperty::WordSpacing(parley_style.word_spacing));
    };

    if style_changed {
        style_editor(&mut text_input_data.editor);
        text_input_data.cached_wrap_width = None;
        text_input_data
            .editor
            .refresh_layout(&mut doc.font_ctx.lock().unwrap(), &mut doc.layout_ctx);
    }

    // Its placeholder, in its font, for the renderer to show while it is
    // empty. It was never drawn: an empty field gave no hint what it was for.
    if style_changed || placeholder_changed {
        text_input_data.cached_wrap_width = None;
        text_input_data.placeholder = placeholder.as_ref().map(|text| {
            let mut editor = text_input_data
                .placeholder
                .take()
                .unwrap_or_else(|| Box::new(parley::PlainEditor::new(16.0)));
            style_editor(&mut editor);
            editor.set_text(text);
            editor.refresh_layout(&mut doc.font_ctx.lock().unwrap(), &mut doc.layout_ctx);
            editor
        });
    }
    text_input_data.cached_style = Some(Box::new(crate::node::TextInputStyleCache {
        scale_bits,
        alignment: parley_align,
        style: parley_style,
        placeholder,
    }));
}

fn create_checkbox_input(doc: &mut BaseDocument, input_element_id: usize) {
    let node = &mut doc.nodes[input_element_id];

    let element = &mut node.data.downcast_element_mut().unwrap();
    if !matches!(element.special_data, SpecialElementData::CheckboxInput(_)) {
        let checked = element.has_attr(local_name!("checked"));
        element.special_data = SpecialElementData::CheckboxInput(checked);
    }
}

/// Find and return the "layout_children" (inline boxes) for an inline layout
/// without actually constructing the layout. This allows us to defer the expensive
/// construction of the Parley layout (which invokes text shaping) to a paralell phase.
pub(crate) fn find_inline_layout_embedded_boxes(
    doc: &mut BaseDocument,
    inline_context_root_node_id: usize,
    layout_children: &mut Vec<usize>,
) {
    flush_inline_pseudos_recursive(doc, inline_context_root_node_id);

    iter_children_and_pseudos!(doc.nodes[inline_context_root_node_id], |child_id| {
        find_inline_layout_embedded_boxes_recursive(
            &mut doc.nodes,
            inline_context_root_node_id,
            child_id,
            layout_children,
        );
    });

    fn flush_inline_pseudos_recursive(doc: &mut BaseDocument, node_id: usize) {
        doc.iter_children_mut(node_id, |child_id, doc| {
            flush_pseudo_elements(doc, child_id);
            let display = doc.nodes[child_id]
                .display_style()
                .unwrap_or(Display::inline());
            let do_recurse = match (display.outside(), display.inside()) {
                (DisplayOutside::None, DisplayInside::Contents) => true,
                (DisplayOutside::Inline, DisplayInside::Flow) => true,
                (_, _) => false,
            };
            if do_recurse {
                flush_inline_pseudos_recursive(doc, child_id);
            }
        });
    }

    fn find_inline_layout_embedded_boxes_recursive(
        nodes: &mut Slab<Node>,
        parent_id: usize,
        node_id: usize,
        layout_children: &mut Vec<usize>,
    ) {
        let node = &mut nodes[node_id];

        // Set layout_parent for node.
        node.layout_parent.set(Some(parent_id));

        match &node.data {
            NodeData::Element(element_data) | NodeData::AnonymousBlock(element_data) => {
                // if the input type is hidden, hide it
                if *element_data.name.local == *"input" {
                    if let Some("hidden") = element_data.attr(local_name!("type")) {
                        return;
                    }
                }

                let display = node.display_style().unwrap_or(Display::inline());

                match (display.outside(), display.inside()) {
                    (DisplayOutside::None, DisplayInside::None) => {
                        node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                    }
                    (DisplayOutside::None, DisplayInside::Contents) => {
                        node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                        iter_children!(nodes[node_id], |child_id| {
                            find_inline_layout_embedded_boxes_recursive(
                                nodes,
                                parent_id,
                                child_id,
                                layout_children,
                            );
                        });
                    }
                    (DisplayOutside::Inline, DisplayInside::Flow) => {
                        let tag_name = &element_data.name.local;

                        if *tag_name == local_name!("img")
                            || *tag_name == local_name!("video")
                            || *tag_name == local_name!("canvas")
                            || *tag_name == local_name!("svg")
                            || *tag_name == local_name!("iframe")
                            || *tag_name == local_name!("input")
                            || *tag_name == local_name!("textarea")
                            || *tag_name == local_name!("button")
                        {
                            layout_children.push(node_id);
                        } else if *tag_name == local_name!("br") {
                            node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                        } else {
                            node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                            iter_children_and_pseudos!(nodes[node_id], |child_id| {
                                find_inline_layout_embedded_boxes_recursive(
                                    nodes,
                                    node_id,
                                    child_id,
                                    layout_children,
                                );
                            });
                        }
                    }
                    // Inline box
                    (_, _) => {
                        layout_children.push(node_id);
                    }
                };
            }
            NodeData::Comment | NodeData::Text(_) => {
                node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
            }
            NodeData::Document => unreachable!(),
        }
    }
}

pub(crate) fn build_inline_layout_into(
    nodes: &Slab<Node>,
    layout_ctx: &mut LayoutContext<TextBrush>,
    font_ctx: &mut FontContext,
    text_layout: &mut TextLayout,
    scale: f32,
    inline_context_root_node_id: usize,
) {
    // Get the inline context's root node's text styles
    let root_node = &nodes[inline_context_root_node_id];
    let root_node_style = root_node.primary_styles().or_else(|| {
        root_node
            .parent
            .and_then(|parent_id| nodes[parent_id].primary_styles())
    });

    let parley_style = root_node_style
        .as_ref()
        .map(|s| stylo_to_parley::style(inline_context_root_node_id, s))
        .unwrap_or_default();

    let root_line_height = resolve_line_height(parley_style.line_height, parley_style.font_size);

    // Create a parley tree builder
    let mut builder = layout_ctx.tree_builder(font_ctx, scale, true, &parley_style);

    // Set whitespace collapsing mode
    let root_ws_collapse = root_node_style
        .as_ref()
        .map(|s| s.get_inherited_text().white_space_collapse);
    let root_is_pre_line = root_ws_collapse
        == Some(style::computed_values::white_space_collapse::T::PreserveBreaks);
    let collapse_mode = root_ws_collapse
        .map(stylo_to_parley::white_space_collapse)
        .unwrap_or(WhiteSpaceCollapse::Collapse);
    builder.set_white_space_mode(collapse_mode);

    let text_transform = root_node_style
        .as_ref()
        .map(|s| s.clone_text_transform() & TextTransform::CASE_TRANSFORMS)
        .unwrap_or(TextTransform::NONE);

    // Render position-inside list items
    if let Some(ListItemLayout {
        marker,
        position: ListItemLayoutPosition::Inside,
    }) = root_node
        .element_data()
        .and_then(|el| el.list_item_data.as_deref())
    {
        match marker {
            Marker::Char(char) => builder.push_text(&format!("{char} ")),
            Marker::String(str) => builder.push_text(str),
        }
    };

    if let Some(before_id) = root_node.before {
        build_inline_layout_recursive(
            &mut builder,
            nodes,
            inline_context_root_node_id,
            before_id,
            collapse_mode,
            root_is_pre_line,
            text_transform,
            root_line_height,
        );
    }
    for child_id in root_node.children.iter().copied() {
        build_inline_layout_recursive(
            &mut builder,
            nodes,
            inline_context_root_node_id,
            child_id,
            collapse_mode,
            root_is_pre_line,
            text_transform,
            root_line_height,
        );
    }
    if let Some(after_id) = root_node.after {
        build_inline_layout_recursive(
            &mut builder,
            nodes,
            inline_context_root_node_id,
            after_id,
            collapse_mode,
            root_is_pre_line,
            text_transform,
            root_line_height,
        );
    }

    text_layout.text = builder.build_into(&mut text_layout.layout);
    return;

    #[allow(clippy::too_many_arguments)]
    fn build_inline_layout_recursive(
        builder: &mut TreeBuilder<TextBrush>,
        nodes: &Slab<Node>,
        parent_id: usize,
        node_id: usize,
        collapse_mode: WhiteSpaceCollapse,
        parent_is_pre_line: bool,
        parent_text_transform: TextTransform,
        root_line_height: f32,
    ) {
        let node = &nodes[node_id];

        // Set layout_parent for node.
        node.layout_parent.set(Some(parent_id));

        let style = node.primary_styles();
        let style = style.as_ref();

        // Set whitespace collapsing mode
        let ws_collapse = style.map(|s| s.clone_white_space_collapse());
        let is_pre_line = ws_collapse
            .map(|w| w == style::computed_values::white_space_collapse::T::PreserveBreaks)
            .unwrap_or(parent_is_pre_line);
        let collapse_mode = ws_collapse
            .map(stylo_to_parley::white_space_collapse)
            .unwrap_or(collapse_mode);
        builder.set_white_space_mode(collapse_mode);

        let text_transform = style
            .map(|s| s.clone_text_transform() & TextTransform::CASE_TRANSFORMS)
            .unwrap_or(TextTransform::NONE);

        match &node.data {
            NodeData::Element(element_data) | NodeData::AnonymousBlock(element_data) => {
                // if the input type is hidden, hide it
                if *element_data.name.local == *"input" {
                    if let Some("hidden") = element_data.attr(local_name!("type")) {
                        return;
                    }
                }

                let display = style
                    .map(|s| s.clone_display())
                    .unwrap_or(Display::inline());
                let position = style
                    .map(|s| s.clone_position())
                    .unwrap_or(PositionProperty::Static);
                let float = style.map(|s| s.clone_float()).unwrap_or(Float::None);
                let box_kind = if position.is_absolutely_positioned() {
                    InlineBoxKind::OutOfFlow
                } else if float.is_floating() {
                    InlineBoxKind::CustomOutOfFlow
                } else {
                    InlineBoxKind::InFlow
                };

                match (display.outside(), display.inside()) {
                    (DisplayOutside::None, DisplayInside::None) => {
                        // node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                    }
                    (DisplayOutside::None, DisplayInside::Contents) => {
                        for child_id in node.children.iter().copied() {
                            // node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                            build_inline_layout_recursive(
                                builder,
                                nodes,
                                parent_id,
                                child_id,
                                collapse_mode,
                                is_pre_line,
                                text_transform,
                                root_line_height,
                            );
                        }
                    }
                    (DisplayOutside::Inline, DisplayInside::Flow) => {
                        let tag_name = &element_data.name.local;

                        if *tag_name == local_name!("img")
                            || *tag_name == local_name!("video")
                            || *tag_name == local_name!("canvas")
                            || *tag_name == local_name!("svg")
                            || *tag_name == local_name!("iframe")
                            || *tag_name == local_name!("input")
                            || *tag_name == local_name!("textarea")
                            || *tag_name == local_name!("button")
                        {
                            builder.push_inline_box(InlineBox {
                                id: node_id as u64,
                                kind: box_kind,
                                // Overridden by push_inline_box method
                                index: 0,
                                // Width and height are set during layout
                                width: 0.0,
                                height: 0.0,
                            });
                        } else if *tag_name == local_name!("br") {
                            // node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                            // TODO: update span id for br spans
                            builder.push_style_modification_span(&[]);
                            builder.set_white_space_mode(WhiteSpaceCollapse::Preserve);
                            builder.push_text("\n");
                            builder.pop_style_span();
                            builder.set_white_space_mode(collapse_mode);
                        } else {
                            // node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                            let mut parley_span_style = style
                                .map(|s| stylo_to_parley::style(node.id, s))
                                .unwrap_or_default();

                            let font_size = parley_span_style.font_size;

                            // Floor the line-height of the span by the line-height of the inline context
                            // See https://www.w3.org/TR/CSS21/visudet.html#line-height
                            parley_span_style.line_height = parley::LineHeight::Absolute(
                                resolve_line_height(parley_span_style.line_height, font_size)
                                    .max(root_line_height),
                            );

                            // parley DELETES the leading and trailing whitespace
                            // of every style span; CSS collapses it against its
                            // neighbour instead. Emit it outside the span so
                            // parley's own collapsing rules apply to it. See
                            // `inline_edge_is_whitespace`.
                            let collapsing =
                                !matches!(collapse_mode, WhiteSpaceCollapse::Preserve);
                            let lead_ws =
                                collapsing && inline_edge_is_whitespace(nodes, node_id, true);
                            let trail_ws =
                                collapsing && inline_edge_is_whitespace(nodes, node_id, false);

                            if lead_ws {
                                builder.push_text(" ");
                            }

                            builder.push_style_span(parley_span_style);

                            if let Some(before_id) = node.before {
                                build_inline_layout_recursive(
                                    builder,
                                    nodes,
                                    node_id,
                                    before_id,
                                    collapse_mode,
                                    is_pre_line,
                                    text_transform,
                                    root_line_height,
                                );
                            }

                            for child_id in node.children.iter().copied() {
                                build_inline_layout_recursive(
                                    builder,
                                    nodes,
                                    node_id,
                                    child_id,
                                    collapse_mode,
                                    is_pre_line,
                                    text_transform,
                                    root_line_height,
                                );
                            }
                            if let Some(after_id) = node.after {
                                build_inline_layout_recursive(
                                    builder,
                                    nodes,
                                    node_id,
                                    after_id,
                                    collapse_mode,
                                    is_pre_line,
                                    text_transform,
                                    root_line_height,
                                );
                            }

                            builder.pop_style_span();

                            if trail_ws {
                                builder.push_text(" ");
                            }
                        }
                    }
                    // Inline box
                    (_, _) => {
                        builder.push_inline_box(InlineBox {
                            id: node_id as u64,
                            kind: box_kind,
                            // Overridden by push_inline_box method
                            index: 0,
                            // Width and height are set during layout
                            width: 0.0,
                            height: 0.0,
                        });
                    }
                };
            }
            NodeData::Text(data) => {
                // Handle `white-space: pre-line` (`PreserveBreaks`): collapse
                // horizontal whitespace runs while preserving explicit newlines.
                let is_pre_line = parent_is_pre_line;
                let pre_line_buf: Option<String> = if is_pre_line {
                        let mut out = String::with_capacity(data.content.len());
                        let mut prev_space = false;
                        for ch in data.content.chars() {
                            if ch == '\n' {
                                if prev_space && out.ends_with(' ') {
                                    out.pop();
                                }
                                out.push('\n');
                                prev_space = true; // trim leading spaces after newline
                            } else if ch == ' ' || ch == '\t' || ch == '\r' {
                                if !prev_space {
                                    out.push(' ');
                                    prev_space = true;
                                }
                            } else {
                                out.push(ch);
                                prev_space = false;
                            }
                        }
                        Some(out)
                    } else {
                        None
                    };
                let src = pre_line_buf.as_deref().unwrap_or(&data.content);

                match parent_text_transform {
                    TextTransform::UPPERCASE => {
                        builder.push_text(&src.to_uppercase());
                    }
                    TextTransform::LOWERCASE => {
                        builder.push_text(&src.to_lowercase());
                    }
                    TextTransform::CAPITALIZE => {
                        let mut out = String::with_capacity(src.len());
                        let mut start_of_word = true;
                        for ch in src.chars() {
                            if ch.is_whitespace() || ch == '-' || ch == '/' {
                                out.push(ch);
                                start_of_word = true;
                            } else if start_of_word && ch.is_alphabetic() {
                                for uc in ch.to_uppercase() {
                                    out.push(uc);
                                }
                                start_of_word = false;
                            } else {
                                out.push(ch);
                                if ch.is_alphanumeric() {
                                    start_of_word = false;
                                }
                            }
                        }
                        builder.push_text(&out);
                    }
                    _ => {
                        builder.push_text(src);
                    }
                }
            }
            NodeData::Comment => {
                // node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
            }
            NodeData::Document => unreachable!(),
        }
    }
}

/// Whether this inline subtree's text starts (`leading`) or ends with
/// collapsible whitespace.
///
/// parley trims the leading and trailing whitespace of every style span
/// outright: `push_style_span` sets `is_span_first`, `pop_style_span` passes
/// `is_span_last`, and `push_uncommitted_text` then applies `trim_start` /
/// `trim_end` (`parley/src/resolve/tree.rs`). CSS 2.1 §16.6 collapses that
/// whitespace against its neighbour rather than deleting it, so `x<b> mid </b>y`
/// has to render as `x mid y` — zipp rendered `xmidy`, joining the words.
///
/// `set_is_span_first` is `pub(crate)` in parley, so the space cannot be
/// preserved from outside. Instead the caller emits it OUTSIDE the span, where
/// parley's ordinary collapsing applies: it is dropped when the preceding text
/// already ends in whitespace, or when it would open a line, and kept
/// otherwise. The only cost is that the space is measured in the parent's font
/// rather than the inline element's.
fn inline_edge_is_whitespace(nodes: &Slab<Node>, node_id: usize, leading: bool) -> bool {
    let node = &nodes[node_id];
    match &node.data {
        NodeData::Text(data) => {
            let mut chars = data.content.chars();
            let edge = if leading {
                chars.next()
            } else {
                chars.next_back()
            };
            edge.is_some_and(|c| c.is_ascii_whitespace())
        }
        NodeData::Element(_) | NodeData::AnonymousBlock(_) => {
            // Only inline flow content joins this line. An inline box (an image,
            // a form control, a block) is a hard edge with no whitespace to
            // collapse across.
            let display = node.display_style().unwrap_or(Display::inline());
            if display.outside() != DisplayOutside::Inline
                || display.inside() != DisplayInside::Flow
            {
                return false;
            }
            let len = node.children.len();
            for i in 0..len {
                let child_id = node.children[if leading { i } else { len - 1 - i }];
                // Skip children that contribute no text at all, so that
                // `<b><!--c--> x</b>` still sees the space.
                match &nodes[child_id].data {
                    NodeData::Comment => continue,
                    NodeData::Text(d) if d.content.is_empty() => continue,
                    _ => {}
                }
                return inline_edge_is_whitespace(nodes, child_id, leading);
            }
            false
        }
        _ => false,
    }
}
