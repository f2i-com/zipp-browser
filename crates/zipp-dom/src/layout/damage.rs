use std::ops::Range;

use crate::net::ResourceHandler;
use crate::node::NodeFlags;
use crate::{
    BaseDocument, net::ImageHandler, node::BackgroundImageData, node::Status, util::ImageType,
};
use crate::{NON_INCREMENTAL, Node};
use crate::traits_src::net::Request;
use style::properties::ComputedValues;
use style::properties::generated::longhands::position::computed_value::T as Position;
use style::selector_parser::RestyleDamage;
use style::servo::url::ComputedUrl;
use style::values::computed::Float;
use style::values::generics::image::Image as StyloImage;
use style::values::specified::align::AlignFlags;
use style::values::specified::box_::DisplayInside;
use style::values::specified::box_::DisplayOutside;
use taffy::Rect;

pub(crate) const CONSTRUCT_BOX: RestyleDamage =
    RestyleDamage::from_bits_retain(0b_0000_0000_0001_0000);
pub(crate) const CONSTRUCT_FC: RestyleDamage =
    RestyleDamage::from_bits_retain(0b_0000_0000_0010_0000);
pub(crate) const CONSTRUCT_DESCENDENT: RestyleDamage =
    RestyleDamage::from_bits_retain(0b_0000_0000_0100_0000);

pub(crate) const ONLY_RELAYOUT: RestyleDamage =
    RestyleDamage::from_bits_retain(0b_0000_0000_0000_1000);

/// Mask of all damage flags that require a layout recomputation.
/// Paint-only damage (REPAINT, REBUILD_STACKING_CONTEXT, RECALCULATE_OVERFLOW)
/// does not require running the Taffy layout pass.
#[allow(dead_code)]
pub(crate) const LAYOUT_AFFECTING_DAMAGE: RestyleDamage =
    RestyleDamage::from_bits_retain(0b_0000_0000_0111_1000);

pub(crate) const ALL_DAMAGE: RestyleDamage =
    RestyleDamage::from_bits_retain(0b_0000_0000_0111_1111);

impl BaseDocument {
    #[cfg(feature = "incremental")]
    fn mark_hidden_subtree_oof_ancestors(&mut self, root_id: usize) {
        let mut stack = vec![root_id];
        let mut hidden_set = std::collections::HashSet::new();
        while let Some(id) = stack.pop() {
            if !hidden_set.insert(id) {
                continue;
            }
            let Some(node) = self.nodes.get(id) else {
                continue;
            };
            let dom_parent = node.parent;
            if let Some(lp) = node.layout_parent.get()
                && Some(lp) != dom_parent
            {
                self.oof_structure_dirty = true;
                self.dirty_oof_ancestors.push(lp);
            }
            if let Some(b) = node.before {
                stack.push(b);
            }
            if let Some(a) = node.after {
                stack.push(a);
            }
            stack.extend_from_slice(&node.children);
        }
        // Only ancestors outside the hidden subtree need rebuilding (those inside will be skipped).
        self.dirty_oof_ancestors.retain(|id| !hidden_set.contains(id));
    }

    #[cfg(feature = "incremental")]
    pub(crate) fn propagate_damage_flags(
        &mut self,
        node_id: usize,
        damage_from_parent: RestyleDamage,
    ) -> RestyleDamage {
        let mut damage = if let Some(node) = self.nodes.get_mut(node_id)
            && let Some(data) = node.stylo_element_data.get_mut()
        {
            data.damage
        } else {
            // Stylo clears `stylo_element_data` on descendants of a newly `display: none`
            // ancestor. Any adopted `position: fixed`/`absolute` node inside this
            // unstyled subtree must still dirty its adopting `layout_parent` so it
            // gets detached instead of staying visible as a ghost overlay or panicking.
            self.mark_hidden_subtree_oof_ancestors(node_id);
            return RestyleDamage::empty();
        };
        damage |= damage_from_parent;

        // `<input>`/`<textarea>` Parley editors and inline `<svg>` trees resolve
        // paint-level styles (`color`/`currentColor`, `text-align`, CSS variables)
        // during `collect_layout_children`, so any non-empty damage on them must
        // trigger box construction (both paths hash/cache-gate unchanged rebuilds).
        if !damage.is_empty()
            && let Some(el) = self.nodes[node_id].element_data()
            && matches!(el.name.local.as_ref(), "input" | "textarea" | "svg")
        {
            damage.insert(CONSTRUCT_BOX | ONLY_RELAYOUT);
        }
        let mut self_damage = damage;
        if self_damage.intersects(CONSTRUCT_BOX | CONSTRUCT_FC) {
            self.oof_structure_dirty = true;
            let dom_parent = self.nodes[node_id].parent;
            if let Some(lp) = self.nodes[node_id].layout_parent.get()
                && Some(lp) != dom_parent
            {
                self.dirty_oof_ancestors.push(lp);
            }
            for pe_id in [self.nodes[node_id].before, self.nodes[node_id].after]
                .into_iter()
                .flatten()
            {
                if let Some(lp) = self.nodes.get(pe_id).and_then(|n| n.layout_parent.get())
                    && lp != node_id
                {
                    self.dirty_oof_ancestors.push(lp);
                }
            }
            if self.nodes[node_id]
                .primary_styles()
                .is_some_and(|s| s.clone_display().is_none())
            {
                self.mark_hidden_subtree_oof_ancestors(node_id);
            }
        }

        // Sync styles for existing `::before`/`::after` pseudo-elements and
        // `AnonymousBlock` wrappers (e.g. direct text inside `display: flex` /
        // `inline-flex` / `grid` containers) when this node was restyled without
        // box reconstruction (`REPAINT`, `REBUILD_STACKING_CONTEXT`, or
        // `ONLY_RELAYOUT`). Because neither synthetic node lives in `children`
        // for Stylo's DOM traversal, skipping `collect_layout_children` would
        // otherwise leave their `primary_styles()` frozen at whatever inherited
        // `color` / `visibility` / `text-align` / pseudo style they had at
        // initial box construction (e.g. UA link blue after a `transition: color`
        // finishes, or stale `:hover` / theme-toggle text colors).
        if !damage.is_empty() && !damage.intersects(CONSTRUCT_BOX | CONSTRUCT_FC) {
            let (before_id, after_id, before_style, after_style) = {
                let node = &self.nodes[node_id];
                let style_data = node.stylo_element_data.get();
                let before_style = style_data
                    .as_ref()
                    .and_then(|d| d.styles.pseudos.as_array()[1].clone());
                let after_style = style_data
                    .as_ref()
                    .and_then(|d| d.styles.pseudos.as_array()[0].clone());
                (node.before, node.after, before_style, after_style)
            };

            for (pe_id, pe_style) in [(before_id, before_style), (after_id, after_style)] {
                if let (Some(pe_id), Some(new_pe_style)) = (pe_id, pe_style)
                    && let Some(pe_node) = self.nodes.get_mut(pe_id)
                    && let Some(mut pe_data) = pe_node.stylo_element_data.get_mut()
                {
                    let unchanged = pe_data
                        .styles
                        .primary
                        .as_deref()
                        .is_some_and(|old| std::ptr::eq(old, &*new_pe_style));
                    if !unchanged {
                        let pe_damage = pe_data
                            .styles
                            .primary
                            .as_deref()
                            .map_or(ALL_DAMAGE, |old| compute_layout_damage(old, &new_pe_style));
                        pe_data.styles.primary = Some(new_pe_style);
                        pe_data.set_restyled();
                        pe_data.damage.insert(pe_damage);
                    }
                }
            }

            let has_anon_wrapper = self.nodes[node_id]
                .layout_children
                .borrow()
                .as_ref()
                .is_some_and(|lc| {
                    lc.iter().any(|&cid| {
                        cid != node_id
                            && Some(cid) != before_id
                            && Some(cid) != after_id
                            && self.nodes.get(cid).is_some_and(|n| n.is_anonymous())
                    })
                });
            if has_anon_wrapper {
                let anon_wrapper_ids: Vec<usize> = self.nodes[node_id]
                    .layout_children
                    .borrow()
                    .as_ref()
                    .map(|lc| {
                        lc.iter()
                            .copied()
                            .filter(|&cid| {
                                cid != node_id
                                    && Some(cid) != before_id
                                    && Some(cid) != after_id
                                    && self.nodes.get(cid).is_some_and(|n| n.is_anonymous())
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let new_anon_style = self.nodes[node_id].primary_styles().map(|parent_style| {
                    let read_guard = self.guard.read();
                    let guards = style::shared_lock::StylesheetGuards::same(&read_guard);
                    self.stylist.style_for_anonymous::<&Node>(
                        &guards,
                        &style::selector_parser::PseudoElement::ServoAnonymousBox,
                        &parent_style,
                    )
                });
                if let Some(new_anon_style) = new_anon_style {
                    for anon_id in anon_wrapper_ids {
                        let anon_damage = if let Some(mut anon_data) =
                            self.nodes[anon_id].stylo_element_data.get_mut()
                        {
                            let d = anon_data
                                .styles
                                .primary
                                .as_deref()
                                .map_or(ALL_DAMAGE, |old| {
                                    compute_layout_damage(old, &new_anon_style)
                                });
                            anon_data.styles.primary = Some(new_anon_style.clone());
                            anon_data.set_restyled();
                            anon_data.damage.insert(d);
                            d
                        } else {
                            RestyleDamage::empty()
                        };
                        if anon_damage.intersects(ONLY_RELAYOUT | CONSTRUCT_BOX) {
                            let anon = &mut self.nodes[anon_id];
                            anon.cache.clear();
                            if let Some(inline_layout) = anon
                                .data
                                .downcast_element_mut()
                                .and_then(|el| el.inline_layout_data.as_mut())
                            {
                                inline_layout.content_widths = None;
                            }
                            damage |= anon_damage;
                        }
                    }
                }
            }
        }

        // Always walk DOM children (+ pseudo-elements) rather than `layout_children`
        // so `display: contents` elements, inline spans, and out-of-flow children
        // transitioning back to in-flow propagate damage to their true DOM parent
        // as well as every ancestor containing block.
        let damage_for_children = RestyleDamage::empty();
        let children = std::mem::take(&mut self.nodes[node_id].children);
        for child in children.iter() {
            damage |= self.propagate_damage_flags(*child, damage_for_children);
        }
        if let Some(before_id) = self.nodes[node_id].before {
            damage |= self.propagate_damage_flags(before_id, damage_for_children);
        }
        if let Some(after_id) = self.nodes[node_id].after {
            damage |= self.propagate_damage_flags(after_id, damage_for_children);
        }

        // Inline `<svg>` trees rasterize their descendants during box construction,
        // so any paint/style damage bubbling up from an SVG child (e.g. `<path>`
        // `style` or `class` update) must also trigger `<svg>` re-construction.
        if !damage.is_empty()
            && !damage.contains(CONSTRUCT_BOX)
            && self.nodes[node_id]
                .element_data()
                .is_some_and(|el| el.name.local.as_ref() == "svg")
        {
            damage.insert(CONSTRUCT_BOX | ONLY_RELAYOUT);
            self_damage.insert(CONSTRUCT_BOX | ONLY_RELAYOUT);
        }

        let node = &mut self.nodes[node_id];

        // Put children back
        node.children = children;

        if damage.contains(CONSTRUCT_BOX) {
            damage.insert(RestyleDamage::RELAYOUT);
        }

        // Compute damage to propagate to parent.
        // Only bubble `CONSTRUCT_BOX | CONSTRUCT_FC` upward when:
        // - this node itself was mutated/re-typed (`self_damage`), OR
        // - this node is text / `display: inline` / `display: contents` / `display: none`
        //   (or has never been laid out), so changes inside inline spans or text nodes
        //   reach their enclosing block/inline formatting context root.
        // Across a stable block/flex/grid/table container, downgrade `CONSTRUCT_BOX | CONSTRUCT_FC`
        // to `CONSTRUCT_DESCENDENT` so `resolve_layout_children` descends directly to the dirty
        // leaf without tearing down `<html>`/`<body>` or cascading across every fixed/absolute box.
        let is_transparent_to_box_tree = !node.is_element()
            || self_damage.intersects(CONSTRUCT_BOX | CONSTRUCT_FC)
            || node.layout_children.borrow().is_none()
            || node.primary_styles().is_none_or(|s| {
                let d = s.clone_display();
                d.is_none()
                    || d.is_contents()
                    || (d.outside() == DisplayOutside::Inline && d.inside() == DisplayInside::Flow)
            });
        let mut damage_for_parent = damage;
        if !is_transparent_to_box_tree && damage_for_parent.intersects(CONSTRUCT_BOX | CONSTRUCT_FC) {
            damage_for_parent.remove(CONSTRUCT_BOX | CONSTRUCT_FC);
            damage_for_parent.insert(CONSTRUCT_DESCENDENT);
        }

        // If the node or any of its children have been mutated or their layout styles
        // have changed, clear its layout cache (ONLY_RELAYOUT stays set until
        // `flush_styles_to_layout_impl` syncs `node.style` to Taffy).
        let needs_cache_clear = damage.intersects(ONLY_RELAYOUT | CONSTRUCT_BOX);
        let anon_ids: Vec<usize> = if needs_cache_clear {
            node.cache.clear();
            if let Some(inline_layout) = node
                .data
                .downcast_element_mut()
                .and_then(|el| el.inline_layout_data.as_mut())
            {
                inline_layout.content_widths = None;
            }
            node.layout_children
                .get_mut()
                .as_ref()
                .map(|lc| {
                    lc.iter()
                        .copied()
                        .filter(|&cid| cid != node_id)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        // Store damage for current node
        node.set_damage(damage);

        // Clear caches on any anonymous wrappers owned by `layout_children` so
        // they never retain stale Taffy measurements when a wrapped child changes.
        if !anon_ids.is_empty() {
            let mut stack = anon_ids;
            while let Some(cid) = stack.pop() {
                if let Some(child) = self.nodes.get_mut(cid)
                    && child.is_anonymous()
                {
                    child.cache.clear();
                    if let Some(inline_layout) = child
                        .data
                        .downcast_element_mut()
                        .and_then(|el| el.inline_layout_data.as_mut())
                    {
                        inline_layout.content_widths = None;
                    }
                    if let Some(nested) = child.layout_children.get_mut().as_ref() {
                        for &nid in nested {
                            if nid != cid {
                                stack.push(nid);
                            }
                        }
                    }
                }
            }
        }

        // Propagate damage to parent
        damage_for_parent
    }
}

pub(crate) fn compute_layout_damage(old: &ComputedValues, new: &ComputedValues) -> RestyleDamage {
    let box_tree_needs_rebuild = || {
        let old_box = old.get_box();
        let new_box = new.get_box();

        if old_box.display != new_box.display
            || old_box.float != new_box.float
            || old_box.position != new_box.position
            || old_box.contain != new_box.contain
        {
            return true;
        }

        // Entering/leaving a transform/filter/backdrop-filter containing block
        // changes where `position: absolute`/`fixed` descendants are reparented.
        let old_eff = old.get_effects();
        let new_eff = new.get_effects();
        if crate::stylo_to_kurbo::has_2d_transform(old_box)
            != crate::stylo_to_kurbo::has_2d_transform(new_box)
            || old_eff.filter.0.is_empty() != new_eff.filter.0.is_empty()
            || old_eff.backdrop_filter.0.is_empty() != new_eff.backdrop_filter.0.is_empty()
        {
            return true;
        }

        if old.get_font() != new.get_font() {
            return true;
        }

        if new_box.display.outside() == DisplayOutside::Block
            && new_box.display.inside() == DisplayInside::Flow
        {
            let alignment_establishes_new_block_formatting_context = |style: &ComputedValues| {
                style.get_position().align_content.primary() != AlignFlags::NORMAL
            };

            let old_column = old.get_column();
            let new_column = new.get_column();
            if old_box.overflow_x.is_scrollable() != new_box.overflow_x.is_scrollable()
                || old_column.is_multicol() != new_column.is_multicol()
                || old_column.column_span != new_column.column_span
                || alignment_establishes_new_block_formatting_context(old)
                    != alignment_establishes_new_block_formatting_context(new)
            {
                return true;
            }
        }

        if old_box.display.is_list_item() {
            let old_list = old.get_list();
            let new_list = new.get_list();
            if old_list.list_style_position != new_list.list_style_position
                || old_list.list_style_image != new_list.list_style_image
                || (new_list.list_style_image == StyloImage::None
                    && old_list.list_style_type != new_list.list_style_type)
            {
                return true;
            }
        }

        if new.is_pseudo_style() && old.get_counters().content != new.get_counters().content {
            return true;
        }

        false
    };

    let text_shaping_needs_recollect = || {
        if old.clone_direction() != new.clone_direction()
            || old.clone_unicode_bidi() != new.clone_unicode_bidi()
        {
            return true;
        }

        let old_text = old.get_inherited_text();
        let new_text = new.get_inherited_text();
        if !std::ptr::eq(old_text, new_text)
            && (old_text.white_space_collapse != new_text.white_space_collapse
                || old_text.text_wrap_mode != new_text.text_wrap_mode
                || old_text.text_transform != new_text.text_transform
                || old_text.word_break != new_text.word_break
                || old_text.overflow_wrap != new_text.overflow_wrap
                || old_text.letter_spacing != new_text.letter_spacing
                || old_text.word_spacing != new_text.word_spacing
                || old_text.text_rendering != new_text.text_rendering)
        {
            return true;
        }

        false
    };

    let needs_relayout = || {
        let old_m = old.get_margin();
        let new_m = new.get_margin();
        if !std::ptr::eq(old_m, new_m) && old_m != new_m {
            return true;
        }
        let old_p = old.get_padding();
        let new_p = new.get_padding();
        if !std::ptr::eq(old_p, new_p) && old_p != new_p {
            return true;
        }
        let old_pos = old.get_position();
        let new_pos = new.get_position();
        if !std::ptr::eq(old_pos, new_pos) && old_pos != new_pos {
            return true;
        }
        let old_b = old.get_border();
        let new_b = new.get_border();
        if !std::ptr::eq(old_b, new_b)
            && (old_b.border_top_width != new_b.border_top_width
                || old_b.border_right_width != new_b.border_right_width
                || old_b.border_bottom_width != new_b.border_bottom_width
                || old_b.border_left_width != new_b.border_left_width
                || old_b.border_top_style.none_or_hidden() != new_b.border_top_style.none_or_hidden()
                || old_b.border_right_style.none_or_hidden() != new_b.border_right_style.none_or_hidden()
                || old_b.border_bottom_style.none_or_hidden() != new_b.border_bottom_style.none_or_hidden()
                || old_b.border_left_style.none_or_hidden() != new_b.border_left_style.none_or_hidden())
        {
            return true;
        }
        let old_box = old.get_box();
        let new_box = new.get_box();
        if !std::ptr::eq(old_box, new_box)
            && (old_box.overflow_x != new_box.overflow_x
                || old_box.overflow_y != new_box.overflow_y
                || old_box.baseline_shift != new_box.baseline_shift
                || old_box.alignment_baseline != new_box.alignment_baseline
                || old_box.baseline_source != new_box.baseline_source
                || old_box.clear != new_box.clear
                || old_box.container_type != new_box.container_type)
        {
            return true;
        }
        let old_t = old.get_table();
        let new_t = new.get_table();
        if !std::ptr::eq(old_t, new_t) && old_t != new_t {
            return true;
        }
        let old_it = old.get_inherited_table();
        let new_it = new.get_inherited_table();
        if !std::ptr::eq(old_it, new_it) && old_it != new_it {
            return true;
        }
        let old_col = old.get_column();
        let new_col = new.get_column();
        if !std::ptr::eq(old_col, new_col) && old_col != new_col {
            return true;
        }
        let old_txt = old.get_inherited_text();
        let new_txt = new.get_inherited_text();
        if !std::ptr::eq(old_txt, new_txt)
            && (old_txt.text_align != new_txt.text_align
                || old_txt.text_indent != new_txt.text_indent)
        {
            return true;
        }
        false
    };

    if box_tree_needs_rebuild() || text_shaping_needs_recollect() {
        ALL_DAMAGE
    } else if needs_relayout() {
        RestyleDamage::RELAYOUT
    } else {
        let old_eff = old.get_effects();
        let new_eff = new.get_effects();
        let old_box = old.get_box();
        let new_box = new.get_box();
        let old_bg = old.get_background();
        let new_bg = new.get_background();
        let old_svg = old.get_svg();
        let new_svg = new.get_svg();
        // Only trigger a full-tree `flush_styles_to_layout` stacking-context /
        // asset-URL rebuild when stacking-context membership, paint order, or
        // background/mask URLs actually change. Animating `transform` between two
        // active transforms or `opacity` between two translucent values (`< 1.0`)
        // stays pure `REPAINT`, skipping both Taffy layout and stacking rebuilds.
        let stacking_or_asset_changed = (!std::ptr::eq(old_eff, new_eff)
            && ((old_eff.opacity < 1.0) != (new_eff.opacity < 1.0)
                || (old_eff.mix_blend_mode != style::computed_values::mix_blend_mode::T::Normal)
                    != (new_eff.mix_blend_mode
                        != style::computed_values::mix_blend_mode::T::Normal)))
            || (!std::ptr::eq(old_box, new_box) && old_box.isolation != new_box.isolation)
            || (!std::ptr::eq(old_bg, new_bg)
                && old_bg.background_image != new_bg.background_image)
            || (!std::ptr::eq(old_svg, new_svg)
                && (old_svg.clip_path != new_svg.clip_path
                    || old_svg.mask_image != new_svg.mask_image));
        if stacking_or_asset_changed {
            RestyleDamage::REBUILD_STACKING_CONTEXT
        } else {
            RestyleDamage::REPAINT
        }
    }
}

/// A child with a z_index that is hoisted up to it's containing Stacking Context for paint purposes
#[derive(Debug, Clone)]
pub struct HoistedPaintChild {
    pub node_id: usize,
    pub z_index: i32,
    pub position: taffy::Point<f32>,
}

#[derive(Debug)]
pub struct HoistedPaintChildren {
    pub children: Vec<HoistedPaintChild>,
    /// The number of hoisted point children with negative z_index
    pub negative_z_count: u32,

    pub content_area: taffy::Rect<f32>,
}

impl HoistedPaintChildren {
    #[inline]
    fn new() -> Self {
        Self {
            children: Vec::new(),
            negative_z_count: 0,
            content_area: taffy::Rect::ZERO,
        }
    }

    #[inline]
    pub fn reset(&mut self) {
        self.children.clear();
        self.negative_z_count = 0;
    }

    pub fn compute_content_size(&mut self, doc: &BaseDocument) {
        fn child_pos(child: &HoistedPaintChild, doc: &BaseDocument) -> Option<Rect<f32>> {
            let node = doc.nodes.get(child.node_id)?;
            let left = child.position.x + node.final_layout.location.x;
            let top = child.position.y + node.final_layout.location.y;
            let right = left + node.final_layout.size.width;
            let bottom = top + node.final_layout.size.height;

            Some(taffy::Rect {
                top,
                left,
                bottom,
                right,
            })
        }

        // Prune any hoisted children whose nodes were removed from the slab so
        // stale stacking contexts can never panic on invalid keys.
        let prev_len = self.children.len();
        self.children.retain(|child| doc.nodes.contains(child.node_id));
        if self.children.len() != prev_len {
            self.negative_z_count =
                self.children.iter().take_while(|c| c.z_index < 0).count() as u32;
        }

        let mut iter = self.children.iter().filter_map(|c| child_pos(c, doc));
        let Some(mut area) = iter.next() else {
            self.content_area = taffy::Rect::ZERO;
            return;
        };
        for pos in iter {
            area.left = area.left.min(pos.left);
            area.top = area.top.min(pos.top);
            area.right = area.right.max(pos.right);
            area.bottom = area.bottom.max(pos.bottom);
        }
        self.content_area = area;
    }

    pub fn sort(&mut self) {
        self.children.sort_by_key(|c| c.z_index);
        self.negative_z_count = self.children.iter().take_while(|c| c.z_index < 0).count() as u32;
    }

    #[inline]
    pub fn neg_z_range(&self) -> Range<usize> {
        0..(self.negative_z_count as usize).min(self.children.len())
    }

    #[inline]
    pub fn pos_z_range(&self) -> Range<usize> {
        (self.negative_z_count as usize).min(self.children.len())..self.children.len()
    }

    #[inline]
    pub fn neg_z_hoisted_children(
        &self,
    ) -> impl ExactSizeIterator<Item = &HoistedPaintChild> + DoubleEndedIterator {
        self.children[self.neg_z_range()].iter()
    }

    #[inline]
    pub fn pos_z_hoisted_children(
        &self,
    ) -> impl ExactSizeIterator<Item = &HoistedPaintChild> + DoubleEndedIterator {
        self.children[self.pos_z_range()].iter()
    }
}

impl BaseDocument {
    pub(crate) fn invalidate_inline_contexts(&mut self) {
        let scale = self.viewport.scale();

        let font_ctx = &self.font_ctx;
        let layout_ctx = &mut self.layout_ctx;

        let mut anon_nodes = Vec::new();

        for (_, node) in self.nodes.iter_mut() {
            if !(node.flags.contains(NodeFlags::IS_IN_DOCUMENT)) {
                continue;
            }

            let Some(element) = node.data.downcast_element_mut() else {
                continue;
            };

            if element.inline_layout_data.is_some() {
                if node.is_anonymous() {
                    anon_nodes.push(node.id);
                } else {
                    node.insert_damage(ALL_DAMAGE);
                }
            } else if let Some(input) = element.text_input_data_mut() {
                input.editor.set_scale(scale);
                let mut font_ctx = font_ctx.lock().unwrap();
                input.editor.refresh_layout(&mut font_ctx, layout_ctx);
                if let Some(placeholder) = input.placeholder.as_mut() {
                    placeholder.set_scale(scale);
                    placeholder.refresh_layout(&mut font_ctx, layout_ctx);
                }
                node.insert_damage(ONLY_RELAYOUT);
            }
        }

        for node_id in anon_nodes {
            if let Some(parent_id) = self.nodes[node_id].layout_parent.get()
                && let Some(parent) = self.nodes.get_mut(parent_id)
            {
                parent.insert_damage(ALL_DAMAGE);
            }
        }
    }

    pub fn flush_styles_to_layout(&mut self, node_id: usize) {
        // Clear previously populated stacking contexts before rebuilding them
        // for the live layout tree in O(K) instead of scanning the entire slab.
        for id in self.hoisted_stacking_roots.drain(..) {
            if let Some(node) = self.nodes.get_mut(id) {
                node.stacking_context = None;
            }
        }
        self.has_container_query_nodes = false;
        self.flush_styles_to_layout_impl(node_id, None);
    }

    /// Walk the whole tree, converting styles to layout
    fn flush_styles_to_layout_impl(
        &mut self,
        node_id: usize,
        parent_stacking_context: Option<&mut HoistedPaintChildren>,
    ) {
        let doc_id = self.id();

        let mut new_stacking_context: HoistedPaintChildren = HoistedPaintChildren::new();
        let stacking_context = &mut new_stacking_context;

        let display = {
            let Some(node) = self.nodes.get_mut(node_id) else {
                return;
            };
            let damage = node.damage().unwrap_or(ALL_DAMAGE);
            let stylo_element_data = node.stylo_element_data.get();
            let primary_styles = stylo_element_data
                .as_ref()
                .and_then(|data| data.styles.get_primary());

            let Some(style) = primary_styles else {
                return;
            };

            if !self.has_container_query_nodes
                && style
                    .get_box()
                    .clone_container_type()
                    .intersects(
                        style::values::computed::ContainerType::SIZE
                            | style::values::computed::ContainerType::INLINE_SIZE,
                    )
            {
                self.has_container_query_nodes = true;
            }

            let needs_taffy_sync = NON_INCREMENTAL
                || !node.flags.has_taffy_style()
                || damage.intersects(LAYOUT_AFFECTING_DAMAGE);
            if needs_taffy_sync {
                node.style = crate::stylo_bridge::to_taffy_style(style);
                node.taffy_style_owner = Some(style.clone());
                node.display_constructed_as = style.clone_display();
                node.flags.insert(NodeFlags::HAS_TAFFY_STYLE);
                // Native `<select>` draws its dropdown chevron in the right 24px gutter
                // (`draw_select_arrow`). Reserve at least 24px of right padding when no
                // custom background-image replaces the native arrow, so narrow author
                // padding (e.g. Tailwind `px-2.5`) never clips option text under the chevron.
                if let Some(elem) = node.data.downcast_element() {
                    if elem.name.local.as_ref() == "select"
                        && !style
                            .get_background()
                            .background_image
                            .0
                            .iter()
                            .any(|img| !matches!(img, StyloImage::None))
                    {
                        let pr = node.style.padding.right.into_raw();
                        if (pr.tag() == taffy::CompactLength::LENGTH_TAG && pr.value() < 24.0)
                            || pr.is_zero()
                        {
                            node.style.padding.right = taffy::style_helpers::length(24.0);
                        }
                    }
                }
                // A table construction built as a block (no rows or cells, see
                // `has_table_parts`) is laid out as one. It keeps `item_is_table`, so
                // a block parent still sizes it to fit rather than stretching it.
                if style.clone_display().inside() == style::values::specified::box_::DisplayInside::Table
                    && !node.flags.is_table_root()
                {
                    node.style.display = taffy::Display::Block;
                }
            }

            // Flush background image from style to dedicated storage on the node
            if (NON_INCREMENTAL || !damage.is_empty())
                && let Some(elem) = node.data.downcast_element_mut()
            {
                let style_bgs = &style.get_background().background_image.0;
                let elem_bgs = &mut elem.background_images;

                let len = style_bgs.len();
                elem_bgs.resize_with(len, || None);

                for idx in 0..len {
                    let background_image = &style_bgs[idx];
                    let new_bg_image = match background_image {
                        StyloImage::Url(ComputedUrl::Valid(new_url)) => {
                            let old_bg_image = elem_bgs[idx].as_ref();
                            let old_bg_image_url = old_bg_image.map(|data| &data.url);
                            if old_bg_image_url.is_some_and(|old_url| **new_url == **old_url) {
                                continue;
                            }

                            // Check cache first
                            let url_str = new_url.as_str();
                            if let Some(cached_image) = self.image_cache.get(url_str) {
                                #[cfg(feature = "tracing")]
                                tracing::info!("Loading image {url_str} from cache");
                                Some(BackgroundImageData {
                                    url: new_url.clone(),
                                    status: Status::Ok,
                                    image: cached_image.clone(),
                                })
                            } else if let Some(waiting_list) = self.pending_images.get_mut(url_str)
                            {
                                // Image is already being fetched, queue this node
                                #[cfg(feature = "tracing")]
                                tracing::info!(
                                    "Image {url_str} already pending, queueing node {node_id}"
                                );
                                waiting_list.push((node_id, ImageType::Background(idx)));
                                Some(BackgroundImageData::new(new_url.clone()))
                            } else {
                                // Start fetch and track as pending
                                #[cfg(feature = "tracing")]
                                tracing::info!("Fetching image {url_str}");
                                let requested = url_str.to_string();
                                self.pending_images.insert(
                                    requested.clone(),
                                    vec![(node_id, ImageType::Background(idx))],
                                );

                                self.net_provider.fetch(
                                    doc_id,
                                    Request::get((**new_url).clone()),
                                    ResourceHandler::boxed_with_url(
                                        self.tx.clone(),
                                        doc_id,
                                        None, // Don't pass node_id, we'll handle via pending_images
                                        requested,
                                        self.shell_provider.clone(),
                                        ImageHandler::new(ImageType::Background(idx)),
                                    ),
                                );

                                Some(BackgroundImageData::new(new_url.clone()))
                            }
                        }
                        _ => None,
                    };

                    // Element will always exist due to resize_with above
                    elem_bgs[idx] = new_bg_image;
                }

                // Flush CSS `mask-image: url(...)` for remote SVG/raster mask assets
                // (e.g. Wikipedia Vector 2022 / MediaWiki / Codex icon masks).
                // Fast-path skip when no mask-image is set and none was previously stored.
                let style_masks = &style.get_svg().mask_image.0;
                let has_any_mask = style_masks
                    .iter()
                    .any(|img| !matches!(img, StyloImage::None));
                if has_any_mask || !elem.mask_images.is_empty() {
                    let elem_masks = &mut elem.mask_images;
                    if !has_any_mask {
                        elem_masks.clear();
                    } else {
                        let mlen = style_masks.len();
                        elem_masks.resize_with(mlen, || None);
                        for idx in 0..mlen {
                            let new_mask = match &style_masks[idx] {
                                StyloImage::Url(ComputedUrl::Valid(new_url)) => {
                                    let url_str = new_url.as_str();
                                    // `data:` URLs are decoded synchronously by the renderer.
                                    if new_url.scheme().eq_ignore_ascii_case("data") {
                                        None
                                    } else {
                                        let old_url =
                                            elem_masks[idx].as_ref().map(|data| &data.url);
                                        if old_url.is_some_and(|old| **new_url == **old) {
                                            continue;
                                        }
                                        if let Some(cached) = self.image_cache.get(url_str) {
                                            Some(BackgroundImageData {
                                                url: new_url.clone(),
                                                status: Status::Ok,
                                                image: cached.clone(),
                                            })
                                        } else if let Some(waiting_list) =
                                            self.pending_images.get_mut(url_str)
                                        {
                                            waiting_list.push((node_id, ImageType::Mask(idx)));
                                            Some(BackgroundImageData::new(new_url.clone()))
                                        } else {
                                            let requested = url_str.to_string();
                                            self.pending_images.insert(
                                                requested.clone(),
                                                vec![(node_id, ImageType::Mask(idx))],
                                            );
                                            self.net_provider.fetch(
                                                doc_id,
                                                Request::get((**new_url).clone()),
                                                ResourceHandler::boxed_with_url(
                                                    self.tx.clone(),
                                                    doc_id,
                                                    None,
                                                    requested,
                                                    self.shell_provider.clone(),
                                                    ImageHandler::new(ImageType::Mask(idx)),
                                                ),
                                            );
                                            Some(BackgroundImageData::new(new_url.clone()))
                                        }
                                    }
                                }
                                _ => None,
                            };
                            elem_masks[idx] = new_mask;
                        }
                    }
                }
            }

            // In non-incremental mode we unconditionally clear the Taffy cache.
            // In incremental mode this is handled as part of damage propagation.
            if NON_INCREMENTAL {
                node.cache.clear();
                if let Some(inline_layout) = node
                    .data
                    .downcast_element_mut()
                    .and_then(|el| el.inline_layout_data.as_mut())
                {
                    inline_layout.content_widths = None;
                }
            }

            if !NON_INCREMENTAL && !damage.is_empty() {
                drop(stylo_element_data);
                node.set_damage(RestyleDamage::empty());
            }

            node.style.display
        };

        // If the node has children, then take those children and...
        let children = self.nodes[node_id].layout_children.borrow_mut().take();
        if let Some(mut children) = children {
            children.retain(|&id| self.nodes.contains(id));
            let is_flex_or_grid = matches!(display, taffy::Display::Flex | taffy::Display::Grid);

            // Recursively call flush_styles_to_layout on each child
            for &child in children.iter() {
                self.flush_styles_to_layout_impl(
                    child,
                    match self.nodes[child].is_stacking_context_root(is_flex_or_grid) {
                        true => None,
                        false => Some(stacking_context),
                    },
                );
            }

            // Sort layout_children (skip trivial 0/1-child lists or uniform `order: 0`)
            if is_flex_or_grid
                && children.len() > 1
                && children.iter().any(|&id| self.nodes[id].order() != 0)
            {
                children.sort_by(|left, right| {
                    let left_node = self.nodes.get(*left).unwrap();
                    let right_node = self.nodes.get(*right).unwrap();
                    left_node.order().cmp(&right_node.order())
                });
            }

            // Reserve space for paint_children
            let mut paint_children = self.nodes[node_id].paint_children.borrow_mut();
            if paint_children.is_none() {
                *paint_children = Some(Vec::new());
            }
            let paint_children = paint_children.as_mut().unwrap();
            paint_children.clear();
            paint_children.reserve(children.len());

            // Push children to either paint_children or stacking_context depending on z-index
            for &child_id in children.iter() {
                let Some(child) = self.nodes.get(child_id) else {
                    continue;
                };

                let Some(style) = child.primary_styles() else {
                    // Never paint unstyled regular elements (e.g. descendants cleared by `display: none`).
                    if !child.is_element() {
                        paint_children.push(child_id);
                    }
                    continue;
                };

                let position = style.clone_position();
                let z_index = style.clone_z_index().integer_or(0);

                // A static flex/grid item with a z-index is a stacking-context
                // root too (see `Node::is_stacking_context_root`), but it was
                // excluded here, so it stayed in `paint_children` -- which for
                // flex/grid is sorted by the CSS `order` property, not z-index.
                // Two such items both scored 0 and the stable sort just kept DOM
                // order, making z-index inert on every flex and grid item.
                //
                // TODO: more complete hoisting detection
                let positioned = position != Position::Static
                    || (is_flex_or_grid && !style.clone_z_index().is_auto());
                if positioned && z_index != 0 {
                    stacking_context.children.push(HoistedPaintChild {
                        node_id: child_id,
                        z_index,
                        position: taffy::Point::ZERO,
                    })
                } else {
                    paint_children.push(child_id);
                }
            }

            // Sort paint_children only when multiple items are out of paint order
            // (avoids O(N log N) `primary_styles()` locks on the common ordered case).
            if paint_children.len() > 1 {
                let mut prev = node_to_paint_order(&self.nodes[paint_children[0]], is_flex_or_grid);
                let mut sorted = true;
                for &id in &paint_children[1..] {
                    let cur = node_to_paint_order(&self.nodes[id], is_flex_or_grid);
                    if cur < prev {
                        sorted = false;
                        break;
                    }
                    prev = cur;
                }
                if !sorted {
                    let nodes = &self.nodes;
                    paint_children.sort_by_cached_key(|&id| {
                        node_to_paint_order(&nodes[id], is_flex_or_grid)
                    });
                }
            }

            // Put children back
            *self.nodes[node_id].layout_children.borrow_mut() = Some(children);
        }

        if let Some(parent_stacking_context) = parent_stacking_context {
            if !stacking_context.children.is_empty() {
                let position = self.nodes[node_id].final_layout.location;
                let scroll_offset = self.nodes[node_id].scroll_offset;
                for hoisted in stacking_context.children.iter_mut() {
                    hoisted.position.x += position.x - scroll_offset.x as f32;
                    hoisted.position.y += position.y - scroll_offset.y as f32;
                }
                parent_stacking_context
                    .children
                    .append(&mut stacking_context.children);
            }
        } else if !new_stacking_context.children.is_empty() {
            new_stacking_context.sort();
            self.nodes[node_id].stacking_context = Some(Box::new(new_stacking_context));
            self.hoisted_stacking_roots.push(node_id);
        }
    }
}

#[inline(always)]
fn float_to_order(pos: Float) -> i32 {
    match pos {
        Float::None => 0,
        _ => 1,
    }
}

/// Paint bucket within a stacking context, following CSS 2.1 Appendix E.
///
/// `Relative` and `Sticky` used to share bucket 0 with `Static`, so a later
/// static sibling painted OVER a relatively positioned element. Appendix E puts
/// in-flow non-positioned boxes in step 4, floats in step 5, and every
/// positioned box with `z-index: auto`/`0` in step 7 — above both. A positioned
/// box is never also a float for paint purposes, so the float bucket only
/// applies to in-flow content.
///
/// A transform likewise lifts an element into the positioned bucket (and makes
/// it a stacking context; see `Node::is_stacking_context_root`), which is what
/// Chrome does — without it a later static sibling painted over any transformed
/// element.
#[inline(always)]
fn node_to_paint_order(node: &Node, is_flex_or_grid: bool) -> (i32, i32) {
    let Some(style) = node.primary_styles() else {
        return (0, 0);
    };
    let pos = style.clone_position();
    let eff = style.get_effects();
    let box_s = style.get_box();
    let is_lifted = !matches!(pos, Position::Static)
        || crate::stylo_to_kurbo::has_2d_transform(box_s)
        || eff.opacity < 1.0
        || !eff.filter.0.is_empty()
        || !eff.backdrop_filter.0.is_empty()
        || eff.mix_blend_mode != style::computed_values::mix_blend_mode::T::Normal
        || box_s.isolation == style::computed_values::isolation::T::Isolate
        || (is_flex_or_grid && !style.clone_z_index().is_auto());
    if is_flex_or_grid {
        let css_order = match pos {
            Position::Absolute | Position::Fixed => 0,
            _ => style.clone_order(),
        };
        let bucket = if is_lifted { 2 } else { 0 };
        (bucket, css_order)
    } else {
        let bucket = if is_lifted {
            2
        } else {
            float_to_order(style.clone_float())
        };
        (bucket, 0)
    }
}

#[cfg(test)]
mod tests {
    use crate::DocumentConfig;
    use crate::html_parser::HtmlDocument;
    use crate::traits_src::shell::Viewport;

    #[test]
    fn stale_stacking_context_after_dom_mutation_does_not_panic() {
        // Case A: a stacking-context root becomes `display: none` while its
        // previously hoisted child is removed/dropped from the slab.
        let html = r#"<!doctype html><html><body style="margin:0">
            <div id="wrap" style="position:relative;z-index:10;width:200px;height:200px">
                <div id="inner">
                    <div id="badge" style="position:absolute;z-index:20;width:40px;height:20px">hi</div>
                </div>
            </div>
        </body></html>"#;
        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, Default::default())),
                ..Default::default()
            },
        );
        doc.resolve(0.0);

        let wrap_id = doc.query_selector("#wrap").unwrap().unwrap();
        let inner_id = doc.query_selector("#inner").unwrap().unwrap();
        let badge_id = doc.query_selector("#badge").unwrap().unwrap();
        let sc_children: Vec<usize> = doc
            .get_node(wrap_id)
            .unwrap()
            .stacking_context
            .as_ref()
            .expect("wrap should establish a stacking context on initial resolve")
            .children
            .iter()
            .map(|c| c.node_id)
            .collect();
        assert!(sc_children.contains(&badge_id), "badge should be hoisted into wrap");

        let style_attr = markup5ever::QualName::new(
            None,
            markup5ever::ns!(),
            markup5ever::LocalName::from("style"),
        );
        let mut mutator = doc.mutate();
        mutator.set_attribute(wrap_id, style_attr.clone(), "display:none");
        mutator.set_inner_html(inner_id, "");
        drop(mutator);

        doc.resolve(1.0);
        assert!(
            doc.get_node(wrap_id).unwrap().stacking_context.is_none(),
            "display:none node should not keep a stale stacking context"
        );

        // Case B: a stacking-context root stops being one (z-index/position reset)
        // while its previously hoisted child is dropped.
        let mut doc2 = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, Default::default())),
                ..Default::default()
            },
        );
        doc2.resolve(0.0);
        let wrap2 = doc2.query_selector("#wrap").unwrap().unwrap();
        let inner2 = doc2.query_selector("#inner").unwrap().unwrap();
        let mut mutator = doc2.mutate();
        mutator.set_attribute(wrap2, style_attr, "position:static;z-index:auto");
        mutator.set_inner_html(inner2, "");
        drop(mutator);
        doc2.resolve(1.0);
        assert!(
            doc2.get_node(wrap2).unwrap().stacking_context.is_none(),
            "stale stacking context should be cleared once node stops being a root"
        );

        // Case C: a stacking-context root is detached via remove_node while its
        // previously hoisted child is dropped.
        let mut doc3 = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, Default::default())),
                ..Default::default()
            },
        );
        doc3.resolve(0.0);
        let wrap3 = doc3.query_selector("#wrap").unwrap().unwrap();
        let badge3 = doc3.query_selector("#badge").unwrap().unwrap();
        let mut mutator = doc3.mutate();
        mutator.remove_node(wrap3);
        mutator.remove_and_drop_node(badge3);
        drop(mutator);
        doc3.resolve(1.0);
    }

    #[test]
    fn inline_block_with_floated_child_computes_shrink_to_fit_width() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <div style="width:400px">
                <div id="wrap" style="display:inline-block;padding:4px">
                    <a id="btn" style="float:right;width:40px;height:40px"></a>
                </div>
            </div>
        </body></html>"#;
        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, Default::default())),
                ..Default::default()
            },
        );
        doc.resolve(0.0);

        let wrap = doc.get_node(doc.query_selector("#wrap").unwrap().unwrap()).unwrap();
        let btn = doc.get_node(doc.query_selector("#btn").unwrap().unwrap()).unwrap();
        assert!(
            (wrap.final_layout.size.width - 48.0).abs() < 0.5,
            "inline-block shrink-to-fit width should include floated child (expected ~48, got {})",
            wrap.final_layout.size.width
        );
        assert!(
            (btn.final_layout.location.x - 4.0).abs() < 0.5,
            "floated child should stay inside padding box at x=4 (got {})",
            btn.final_layout.location.x
        );
    }

    #[test]
    fn fixed_element_inside_relative_parent_attaches_to_root() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <div id="rel" style="position:relative;margin-top:120px;margin-left:80px;width:200px;height:200px">
                <div id="fix" style="position:fixed;top:10px;left:14px;width:50px;height:24px"></div>
            </div>
        </body></html>"#;
        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, Default::default())),
                ..Default::default()
            },
        );
        doc.resolve(0.0);

        let fix_id = doc.query_selector("#fix").unwrap().unwrap();
        let pos = doc.get_node(fix_id).unwrap().absolute_position(0.0, 0.0);
        assert!(
            (pos.x - 14.0).abs() < 0.5 && (pos.y - 10.0).abs() < 0.5,
            "position:fixed inside position:relative should position relative to viewport root (got {:?})",
            pos
        );
    }

    #[test]
    fn submit_input_uses_inline_block_and_border_box_defaults() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <input id="go" type="submit" value="Search" style="height:36px;padding:0 16px;border:1px solid #ccc">
        </body></html>"#;
        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, Default::default())),
                ..Default::default()
            },
        );
        doc.resolve(0.0);

        let go = doc.get_node(doc.query_selector("#go").unwrap().unwrap()).unwrap();
        assert!(
            (go.final_layout.size.height - 36.0).abs() < 0.5,
            "submit input should default to border-box so height:36px stays 36px (got {})",
            go.final_layout.size.height
        );
    }

    #[test]
    fn viewport_fixed_bottom_and_sticky_scroll_and_visibility_and_template_parity() {
        let html = r#"<!doctype html><html>
        <head>
            <template id="tpl">
                <style>#target { display: none !important; }</style>
                <div id="inert-id"></div>
            </template>
            <style>
                #target:not(:defined) { display: none; }
                .req:required { width: 123px; }
                #det:open { width: 200px; }
                #focus-wrap:focus-within { width: 321px; }
            </style>
        </head>
        <body style="margin:0">
            <div style="height:2000px;padding-top:100px;box-sizing:border-box">
                <div id="sticky" style="position:sticky;top:40px;height:30px;width:100px"></div>
            </div>
            <div id="fixed-bot" style="position:fixed;bottom:0;left:0;right:0;height:50px"></div>
            <div id="vis-parent" style="visibility:hidden;width:100px;height:100px">
                <div id="vis-child" style="visibility:visible;width:40px;height:40px"></div>
            </div>
            <div id="target" style="width:50px;height:50px"></div>
            <input class="req" id="req-in" required style="box-sizing:border-box;height:20px">
            <details id="det-closed"><summary>Title</summary><div id="det-body" style="height:80px">Hidden</div></details>
            <details id="det" open><summary>Open</summary><div id="det-open-body" style="height:40px">Shown</div></details>
            <div id="focus-wrap"><input id="focus-in" type="text"></div>
            <div id="flex-ord" style="display:flex;position:relative">
                <div id="f-abs" style="position:absolute;width:10px;height:10px"></div>
                <div id="f-stat" style="order:5;width:10px;height:10px"></div>
            </div>
        </body></html>"#;
        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, Default::default())),
                ..Default::default()
            },
        );
        doc.resolve(0.0);

        // 1. `<template>` must be inert: its `<style>` must NOT hide `#target`, and `#inert-id` must NOT be registered.
        assert!(doc.get_element_by_id("inert-id").is_none(), "<template> descendants must not register in nodes_to_id");
        let target = doc.get_node(doc.query_selector("#target").unwrap().unwrap()).unwrap();
        assert!((target.final_layout.size.width - 50.0).abs() < 0.5, "<template><style> and :defined must not hide #target");

        // 2. `position: fixed; bottom: 0; height: 50px` resolves against viewport (600px), not 2000px doc height.
        let fixed_id = doc.query_selector("#fixed-bot").unwrap().unwrap();
        let fixed = doc.get_node(fixed_id).unwrap();
        assert!((fixed.final_layout.location.y - 550.0).abs() < 0.5, "fixed bottom:0 should be at y=550, got {}", fixed.final_layout.location.y);
        assert!((fixed.final_layout.size.width - 800.0).abs() < 0.5, "fixed left:0;right:0 should span viewport 800px, got {}", fixed.final_layout.size.width);

        // 3. `position: sticky; top: 40px` at y=100 must NOT shift down at scroll=0, and MUST stick at y=40 when scrolled to 200.
        let sticky_id = doc.query_selector("#sticky").unwrap().unwrap();
        let sticky = doc.get_node(sticky_id).unwrap();
        assert!((sticky.final_layout.location.y - 100.0).abs() < 0.5, "sticky must lay out in normal flow at y=100, got {}", sticky.final_layout.location.y);
        assert!((sticky.sticky_offset(crate::Point::ZERO, (800.0, 600.0)).1).abs() < 0.5);
        assert!((sticky.sticky_offset(crate::Point { x: 0.0, y: 200.0 }, (800.0, 600.0)).1 - 140.0).abs() < 0.5);

        // 4. `visibility: hidden` parent allows hitting `visibility: visible` child, not hidden parent itself.
        let vis_child_id = doc.query_selector("#vis-child").unwrap().unwrap();
        let vis_pos = doc.get_node(vis_child_id).unwrap().absolute_position(0.0, 0.0);
        let hit_child = doc.hit(vis_pos.x + 10.0, vis_pos.y + 10.0).expect("visible child must be hittable");
        assert_eq!(hit_child.node_id, vis_child_id);
        let vis_parent_id = doc.query_selector("#vis-parent").unwrap().unwrap();
        let hit_parent = doc.hit(vis_pos.x + 70.0, vis_pos.y + 70.0);
        assert!(hit_parent.is_none_or(|h| h.node_id != vis_parent_id), "visibility:hidden parent must not be hit directly");

        // 5. `:required`, `:open`, `<details:not([open])>`, and `:focus-within`.
        let req_in = doc.get_node(doc.query_selector("#req-in").unwrap().unwrap()).unwrap();
        assert!((req_in.final_layout.size.width - 123.0).abs() < 0.5, ":required should match");
        let det_body = doc.get_node(doc.query_selector("#det-body").unwrap().unwrap()).unwrap();
        assert_eq!(det_body.style.display, taffy::Display::None, "closed <details> must hide non-summary children");
        let det_open = doc.get_node(doc.query_selector("#det").unwrap().unwrap()).unwrap();
        assert!((det_open.final_layout.size.width - 200.0).abs() < 0.5, ":open should match open <details>");

        let focus_in_id = doc.query_selector("#focus-in").unwrap().unwrap();
        doc.set_focus_to(focus_in_id);
        doc.resolve(0.0);
        let focus_wrap = doc.get_node(doc.query_selector("#focus-wrap").unwrap().unwrap()).unwrap();
        assert!((focus_wrap.final_layout.size.width - 321.0).abs() < 0.5, ":focus-within should match ancestor of focused node");

        // 6. Flex container paint order: positioned child paints AFTER static child with order:5.
        let flex_id = doc.query_selector("#flex-ord").unwrap().unwrap();
        let f_abs_id = doc.query_selector("#f-abs").unwrap().unwrap();
        let f_stat_id = doc.query_selector("#f-stat").unwrap().unwrap();
        let paint_children = doc.get_node(flex_id).unwrap().paint_children.borrow().clone().unwrap();
        let pos_stat = paint_children.iter().position(|&id| id == f_stat_id).unwrap();
        let pos_abs = paint_children.iter().position(|&id| id == f_abs_id).unwrap();
        assert!(pos_stat < pos_abs, "static flex item with order:5 must paint before position:absolute child");
    }

    #[test]
    fn incremental_append_style_prop_display_contents_oof_and_neg_z_hoist() {
        let html = r#"<!doctype html><html><head><style>
            .card { width: 100px; height: 40px; }
            #vwbox { width: 50vw; height: 20px; }
            #wrap { position: relative; width: 200px; height: 200px; }
        </style></head><body style="margin:0">
            <div id="host"></div>
            <div id="contents-parent"><div id="contents" style="display:contents"><div id="inner-c" style="width:60px;height:30px"></div></div></div>
            <div id="cb" style="position:relative;z-index:1;width:300px;height:300px">
                <div id="oof-wrap"><div id="oof" style="position:absolute;z-index:-1;width:45px;height:25px"></div></div>
            </div>
            <div id="vwbox"></div>
            <template id="tpl"><div id="from-tpl" style="width:77px;height:15px"></div></template>
        </body></html>"#;
        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, Default::default())),
                ..Default::default()
            },
        );
        doc.resolve(0.0);

        // 1. Appending a brand-new element in incremental mode must style and lay it out.
        let host_id = doc.query_selector("#host").unwrap().unwrap();
        let div_name = markup5ever::QualName::new(
            None,
            markup5ever::ns!(html),
            markup5ever::LocalName::from("div"),
        );
        let class_attr = markup5ever::QualName::new(
            None,
            markup5ever::ns!(),
            markup5ever::LocalName::from("class"),
        );
        let new_id = {
            let mut m = doc.mutate();
            let id = m.create_element(
                div_name.clone(),
                vec![crate::Attribute {
                    name: class_attr,
                    value: "card".to_string(),
                }],
            );
            m.append_children(host_id, &[id]);
            id
        };
        doc.resolve(0.0);
        let new_node = doc.get_node(new_id).unwrap();
        assert!(
            (new_node.final_layout.size.width - 100.0).abs() < 0.5
                && (new_node.final_layout.size.height - 40.0).abs() < 0.5,
            "newly appended child must be styled and laid out in incremental mode (got {:?})",
            new_node.final_layout.size
        );

        // 2. `set_style_property` must propagate `dirty_descendants` to ancestors and restyle.
        doc.set_style_property(new_id, "width", "180px");
        doc.resolve(0.0);
        assert!(
            (doc.get_node(new_id).unwrap().final_layout.size.width - 180.0).abs() < 0.5,
            "set_style_property must update layout width to 180px (got {})",
            doc.get_node(new_id).unwrap().final_layout.size.width
        );

        // 3. `display: contents` -> `display: block` must propagate damage to parent.
        let contents_id = doc.query_selector("#contents").unwrap().unwrap();
        doc.set_style_property(contents_id, "display", "block");
        doc.set_style_property(contents_id, "height", "90px");
        doc.resolve(0.0);
        assert!(
            (doc.get_node(contents_id).unwrap().final_layout.size.height - 90.0).abs() < 0.5,
            "display:contents -> block must lay out at 90px (got {})",
            doc.get_node(contents_id).unwrap().final_layout.size.height
        );

        // 4. Out-of-flow (`position: absolute; z-index: -1`) returning to `position: static`
        // must re-attach to its DOM parent `#oof-wrap`, and removing a negative-z-index
        // hoisted child must never panic `neg_z_hoisted_children`.
        let oof_id = doc.query_selector("#oof").unwrap().unwrap();
        let oof_wrap_id = doc.query_selector("#oof-wrap").unwrap().unwrap();
        doc.set_style_property(oof_id, "position", "static");
        doc.resolve(0.0);
        let wrap_lc = doc.get_node(oof_wrap_id).unwrap().layout_children.borrow().clone().unwrap_or_default();
        assert!(
            wrap_lc.contains(&oof_id),
            "out-of-flow child returning to position:static must re-enter DOM parent's layout_children"
        );
        // Switch back to negative z-index hoisted, resolve, then drop it and resolve again.
        doc.set_style_property(oof_id, "position", "absolute");
        doc.resolve(0.0);
        {
            let mut m = doc.mutate();
            m.remove_and_drop_node(oof_id);
        }
        doc.resolve(0.0);
        let cb_id = doc.query_selector("#cb").unwrap().unwrap();
        if let Some(sc) = doc.get_node(cb_id).unwrap().stacking_context.as_ref() {
            assert_eq!(sc.neg_z_hoisted_children().count(), 0);
        }

        // 5. Viewport resize updates `vw` units (50vw: 400px -> 300px).
        let vw_id = doc.query_selector("#vwbox").unwrap().unwrap();
        assert!((doc.get_node(vw_id).unwrap().final_layout.size.width - 400.0).abs() < 0.5);
        {
            let mut vp = doc.viewport_mut();
            vp.window_size = (600, 600);
        }
        doc.resolve(0.0);
        assert!(
            (doc.get_node(vw_id).unwrap().final_layout.size.width - 300.0).abs() < 0.5,
            "viewport resize via ViewportMut must restyle vw units (expected 300, got {})",
            doc.get_node(vw_id).unwrap().final_layout.size.width
        );

        // 6. Moving a node OUT of `<template>` activates it (clears IS_IN_TEMPLATE, registers id).
        assert!(doc.get_element_by_id("from-tpl").is_none());
        let from_tpl_id = doc.query_selector("#from-tpl").unwrap().unwrap();
        {
            let mut m = doc.mutate();
            m.append_children(host_id, &[from_tpl_id]);
        }
        doc.resolve(0.0);
        assert_eq!(doc.get_element_by_id("from-tpl"), Some(from_tpl_id));
        assert!(
            (doc.get_node(from_tpl_id).unwrap().final_layout.size.width - 77.0).abs() < 0.5,
            "node moved out of <template> must become active and lay out at 77px"
        );
    }

    #[test]
    fn incremental_rebuilds_preserve_adopted_fixed_and_absolute_descendants() {
        let html = r#"<!doctype html><html><head><style>
            html, body { margin: 0; padding: 0; }
            #fixed-bar { position: fixed; left: 20px; right: 20px; bottom: 16px; height: 40px; }
            #cb { position: relative; width: 400px; height: 200px; }
            #abs-badge { position: absolute; right: 10px; top: 12px; width: 50px; height: 24px; }
        </style></head><body>
            <div id="cb">
                <div id="mid"><div id="inner"><div id="abs-badge"></div></div></div>
                <div id="sib">hello</div>
            </div>
            <div id="fixed-bar"></div>
        </body></html>"#;
        let mut doc = crate::html_parser::HtmlDocument::from_html(
            html,
            crate::DocumentConfig {
                viewport: Some(crate::traits_src::shell::Viewport::new(
                    800,
                    600,
                    1.0,
                    crate::traits_src::shell::ColorScheme::Light,
                )),
                ..Default::default()
            },
        );
        // Simulate browser chrome mounted directly under `<html>` beside `<body>`.
        let root_id = doc.root_element().id;
        let chrome_id = {
            let mut m = doc.mutate();
            let el = m.create_element(crate::qual_name!("div", html), vec![]);
            m.append_children(root_id, &[el]);
            el
        };
        doc.resolve(0.0);

        let fixed_id = doc.query_selector("#fixed-bar").unwrap().unwrap();
        let abs_id = doc.query_selector("#abs-badge").unwrap().unwrap();
        let cb_id = doc.query_selector("#cb").unwrap().unwrap();
        let sib_id = doc.query_selector("#sib").unwrap().unwrap();
        let mid_id = doc.query_selector("#mid").unwrap().unwrap();

        // Initial pass: `#fixed-bar` is adopted by `<html>` at bottom of 600px viewport.
        let root_lc = doc.get_node(root_id).unwrap().layout_children.borrow().clone().unwrap_or_default();
        assert!(root_lc.contains(&fixed_id), "initial fixed bar must be in html layout_children");
        assert!(
            (doc.get_node(fixed_id).unwrap().final_layout.location.y - (600.0 - 16.0 - 40.0)).abs() < 1.0,
            "initial fixed bar y should be 544 (got {})",
            doc.get_node(fixed_id).unwrap().final_layout.location.y
        );

        // 1. Mutate `#chrome` (sibling of `<body>` under `<html>`), giving `<html>`
        // CONSTRUCT_BOX while `<body>` has no damage: `#fixed-bar` must NOT vanish!
        {
            let mut m = doc.mutate();
            let chip = m.create_element(crate::qual_name!("span", html), vec![]);
            m.append_children(chrome_id, &[chip]);
        }
        doc.resolve(0.0);
        let root_lc_after = doc.get_node(root_id).unwrap().layout_children.borrow().clone().unwrap_or_default();
        assert!(
            root_lc_after.contains(&fixed_id),
            "position:fixed element must survive incremental rebuild of <html>"
        );
        assert!(
            (doc.get_node(fixed_id).unwrap().final_layout.location.y - (600.0 - 16.0 - 40.0)).abs() < 1.0,
            "fixed bar y must remain 544 after sibling rebuild (got {})",
            doc.get_node(fixed_id).unwrap().final_layout.location.y
        );

        // 2. Mutate `#sib` inside `#cb` while `#inner` has no damage: `#abs-badge` must NOT vanish!
        {
            let mut m = doc.mutate();
            let child = m.create_element(crate::qual_name!("span", html), vec![]);
            m.append_children(sib_id, &[child]);
        }
        doc.resolve(0.0);
        let cb_lc = doc.get_node(cb_id).unwrap().layout_children.borrow().clone().unwrap_or_default();
        assert!(
            cb_lc.contains(&abs_id),
            "position:absolute descendant must survive incremental rebuild of containing block"
        );

        // 3. Dynamically make `#mid` a containing block (`position: relative`):
        // `#abs-badge` must move from `#cb` to `#mid` even though `#inner` wasn't mutated!
        doc.set_style_property(mid_id, "position", "relative");
        doc.resolve(0.0);
        let mid_lc = doc.get_node(mid_id).unwrap().layout_children.borrow().clone().unwrap_or_default();
        let cb_lc2 = doc.get_node(cb_id).unwrap().layout_children.borrow().clone().unwrap_or_default();
        assert!(
            mid_lc.contains(&abs_id) && !cb_lc2.contains(&abs_id),
            "position:absolute descendant must re-parent onto newly positioned intermediate ancestor"
        );
    }

    #[test]
    fn incremental_paint_only_restyle_keeps_calc_pointers_alive() {
        let html = r#"<!doctype html><html><head><style>
            @keyframes pulse { from { opacity: 0.4; } to { opacity: 1.0; } }
            body { margin: 0; }
            #calc-box {
                width: min(100%, calc(600px - 40px));
                padding: clamp(8px, 2%, 24px);
                height: calc(50px + 10px);
                animation: pulse 1s linear infinite;
            }
            table { width: min(100%, calc(400px - 20px)); }
            td { padding: min(12px, calc(4px + 1%)); }
        </style></head><body>
            <div id="calc-box">hello</div>
            <table><tr><td id="calc-cell">cell</td></tr></table>
            <div id="sib" style="height: 20px"></div>
        </body></html>"#;
        let mut doc = crate::html_parser::HtmlDocument::from_html(
            html,
            crate::DocumentConfig {
                viewport: Some(crate::traits_src::shell::Viewport::new(
                    800,
                    600,
                    1.0,
                    crate::traits_src::shell::ColorScheme::Light,
                )),
                ..Default::default()
            },
        );
        doc.resolve(0.0);

        let calc_box = doc.query_selector("#calc-box").unwrap().unwrap();
        let calc_cell = doc.query_selector("#calc-cell").unwrap().unwrap();
        let sib = doc.query_selector("#sib").unwrap().unwrap();

        // Trigger multiple paint-only restyles (CSS animation + color changes) that
        // drop and replace Stylo's `ComputedValues`, interspersed with sibling layout
        // changes that force Taffy to re-evaluate `resolve_calc_value()` on `#calc-box`
        // and `<table>`/`<td>`. Previously this caused a use-after-free panic/segfault!
        for step in 1..=10 {
            doc.set_style_property(calc_box, "opacity", &format!("{:.2}", 0.5 + step as f32 * 0.04));
            doc.set_style_property(calc_cell, "background-color", if step % 2 == 0 { "#eee" } else { "#ddd" });
            doc.resolve(step as f64 * 0.1);
            // Force a layout pass via sibling geometry change + cache clear.
            doc.set_style_property(sib, "height", &format!("{}px", 20 + step * 5));
            doc.resolve(step as f64 * 0.1 + 0.05);
        }

        // Content-box width `560px` + `padding: clamp(8px, 2% of 800px = 16px, 24px)` * 2 = `592px`.
        let w = doc.get_node(calc_box).unwrap().final_layout.size.width;
        assert!(
            (w - 592.0).abs() < 1.0,
            "calc box border-box width must remain 592px after paint-only restyles (got {w})"
        );
    }

    #[test]
    fn fixed_chrome_band_remains_pinned_and_hittable_when_scrolled() {
        let html = r#"<!doctype html><html><head><style>
            html { border-top: 80px solid transparent; box-sizing: border-box; margin: 0; }
            body { margin: 0; height: 3000px; }
            #chrome { position: fixed; left: 0; right: 0; top: -80px; height: 80px; z-index: 2147483647; }
            #new-tab { display: block; width: 40px; height: 40px; }
            #hidden-drawer { display: none; position: fixed; left: 0; right: 0; top: -320px; height: 320px; }
            #target-section { margin-top: 1200px; height: 100px; }
        </style></head><body>
            <div id="target-section">section</div>
            <div id="chrome"><a id="new-tab" href="zipp-nav:new-tab">+</a></div>
            <div id="hidden-drawer"></div>
        </body></html>"#;
        let mut doc = crate::html_parser::HtmlDocument::from_html(
            html,
            crate::DocumentConfig {
                viewport: Some(crate::traits_src::shell::Viewport::new(
                    1280,
                    800,
                    1.0,
                    crate::traits_src::shell::ColorScheme::Light,
                )),
                ..Default::default()
            },
        );
        // Mount chrome + hidden drawer directly under `<html>` just like `mount_chrome`.
        let root_id = doc.root_element().id;
        let chrome_id = doc.query_selector("#chrome").unwrap().unwrap();
        let drawer_id = doc.query_selector("#hidden-drawer").unwrap().unwrap();
        {
            let mut m = doc.mutate();
            m.append_children(root_id, &[chrome_id, drawer_id]);
        }
        doc.resolve(0.0);

        let new_tab_id = doc.query_selector("#new-tab").unwrap().unwrap();

        // Hidden fixed drawer must stay zero-sized (not laid out to 320px).
        let drawer_sz = doc.get_node(drawer_id).unwrap().final_layout.size;
        assert_eq!(drawer_sz.width, 0.0);
        assert_eq!(drawer_sz.height, 0.0);

        // Chrome sits at viewport top (0, 0), full width 1280x80.
        let chrome_l = doc.get_node(chrome_id).unwrap().final_layout;
        assert!((chrome_l.location.y - 0.0).abs() < 0.5);
        assert!((chrome_l.size.width - 1280.0).abs() < 0.5);
        assert!((chrome_l.size.height - 80.0).abs() < 0.5);

        // Scroll halfway down the page (1000px) and verify clicking client (20, 20)
        // -> page (20, 1020) still hits `#new-tab` inside pinned `#chrome`!
        doc.scroll_viewport_by(0.0, -1000.0);
        assert!((doc.viewport_scroll().y - 1000.0).abs() < 1.0);
        let hit = doc.hit(20.0, 1020.0).expect("hit pinned toolbar while scrolled");
        assert_eq!(hit.node_id, new_tab_id, "pinned chrome button must remain clickable when scrolled");

        // Fragment scroll lands cleanly below the 80px pinned toolbar (`scroll_y == 1200`, not `1280`).
        assert!(doc.scroll_to_fragment("target-section"));
        assert!(
            (doc.viewport_scroll().y - 1200.0).abs() < 1.0,
            "scroll_to_fragment should stop below the 80px chrome band (got {})",
            doc.viewport_scroll().y
        );
    }

    #[test]
    fn incremental_paint_only_restyle_updates_anonymous_blocks_and_pseudos() {
        let html = r#"<!doctype html><html><head><style>
            a { color: rgb(0, 0, 238); }
            button { color: rgb(0, 0, 0); }
        </style></head><body>
            <a id="nav-link" href="/web/">Runtime</a>
            <button id="run-btn" type="button">Run <span id="arrow">-></span></button>
            <div id="badge">Badge</div>
        </body></html>"#;
        let mut doc = crate::html_parser::HtmlDocument::from_html(
            html,
            crate::DocumentConfig {
                viewport: Some(crate::traits_src::shell::Viewport::new(
                    800,
                    600,
                    1.0,
                    crate::traits_src::shell::ColorScheme::Dark,
                )),
                ..Default::default()
            },
        );
        // First pass: elements exist with UA link blue / button black before async stylesheet arrives.
        doc.resolve(0.0);

        // Async author stylesheet arrives with `display: inline-flex` + `transition: color 0.14s`
        // (exact pattern used by SoftN's `/web/`, `/studio/`, `/builder/` nav bar and buttons)
        // plus an `::after` pseudo-element.
        let head = doc.query_selector("head").unwrap().unwrap();
        let author_sheet = doc.make_stylesheet(
            r#"
            #nav-link {
                display: inline-flex;
                color: rgb(242, 240, 236);
                transition: color 0.14s ease;
            }
            #run-btn {
                display: inline-flex;
                color: rgb(242, 240, 236);
                transition: color 0.14s ease;
            }
            #badge::after {
                content: "ok";
                color: rgb(200, 0, 0);
            }
            #badge.active::after {
                color: rgb(0, 200, 0);
            }
            "#,
            style::stylesheets::Origin::Author,
        );
        doc.add_stylesheet_for_node(author_sheet, head);
        // At t = 0.0: `display` changed -> CONSTRUCT_BOX creates AnonymousBlock wrappers
        // while `color` transition is still at progress 0.0 (old UA blue / black).
        doc.resolve(0.0);
        // At t = 1.0: `color` transition finishes -> paint-only REPAINT damage (no CONSTRUCT_BOX).
        doc.resolve(1.0);

        let nav_link = doc.query_selector("#nav-link").unwrap().unwrap();
        let run_btn = doc.query_selector("#run-btn").unwrap().unwrap();
        let badge = doc.query_selector("#badge").unwrap().unwrap();

        fn assert_color(doc: &crate::BaseDocument, node_id: usize, expected: (u8, u8, u8), label: &str) {
            use crate::util::ToColorColor as _;
            let srgb = doc
                .get_node(node_id)
                .unwrap()
                .primary_styles()
                .unwrap()
                .clone_color()
                .as_color_color();
            let got = (
                (srgb.components[0] * 255.0).round() as u8,
                (srgb.components[1] * 255.0).round() as u8,
                (srgb.components[2] * 255.0).round() as u8,
            );
            assert_eq!(got, expected, "{label} color mismatch");
        }

        assert_color(&doc, nav_link, (242, 240, 236), "#nav-link");
        let nav_anon = doc
            .get_node(nav_link)
            .unwrap()
            .layout_children
            .borrow()
            .as_ref()
            .unwrap()
            .iter()
            .copied()
            .find(|&cid| doc.get_node(cid).unwrap().is_anonymous())
            .expect("#nav-link direct text should have an AnonymousBlock wrapper");
        assert_color(&doc, nav_anon, (242, 240, 236), "#nav-link AnonymousBlock after transition");

        assert_color(&doc, run_btn, (242, 240, 236), "#run-btn");
        let btn_anon = doc
            .get_node(run_btn)
            .unwrap()
            .layout_children
            .borrow()
            .as_ref()
            .unwrap()
            .iter()
            .copied()
            .find(|&cid| doc.get_node(cid).unwrap().is_anonymous())
            .expect("#run-btn direct text should have an AnonymousBlock wrapper");
        assert_color(&doc, btn_anon, (242, 240, 236), "#run-btn AnonymousBlock after transition");

        // Paint-only class toggle updating `::after` color must sync the pseudo-element node.
        let badge_after = doc.get_node(badge).unwrap().after.expect("#badge::after exists");
        assert_color(&doc, badge_after, (200, 0, 0), "#badge::after initial");
        doc.mutate().set_attribute(
            badge,
            crate::QualName::new(None, markup5ever::ns!(), crate::local_name!("class")),
            "active",
        );
        doc.resolve(2.0);
        let badge_after = doc.get_node(badge).unwrap().after.expect("#badge::after still exists");
        assert_color(&doc, badge_after, (0, 200, 0), "#badge::after after paint-only class toggle");
    }

    #[test]
    fn pointer_lock_routes_motion_keys_and_tabindex_neg_one_focus() {
        use crate::Document;
        use crate::events::{EventHandler, NoopEventHandler};
        use crate::traits_src::events::{
            DomEvent, DomEventData, EventState, KeyEvent, KeyState, MouseEventButton,
            MouseEventButtons, PointerCoords, PointerDetails, PointerEvent, PointerId, UiEvent,
        };
        use keyboard_types::{Code, Key, Location, Modifiers};
        use std::sync::{Arc, Mutex};

        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; height: 2000px; }
            #game { display: block; width: 400px; height: 300px; }
            #btn { display: block; width: 100px; height: 30px; }
        </style></head><body>
            <canvas id="game" tabindex="-1"></canvas>
            <button id="btn">Play</button>
        </body></html>"#;

        let mut doc = crate::html_parser::HtmlDocument::from_html(
            html,
            crate::DocumentConfig {
                viewport: Some(crate::traits_src::shell::Viewport::new(
                    800,
                    600,
                    1.0,
                    crate::traits_src::shell::ColorScheme::Dark,
                )),
                ..Default::default()
            },
        );
        doc.resolve(0.0);

        let canvas_id = doc.query_selector("#game").unwrap().unwrap();
        let btn_id = doc.query_selector("#btn").unwrap().unwrap();

        // `tabindex="-1"` must be click-focusable, yet skipped by sequential `Tab`.
        assert!(doc.get_node(canvas_id).unwrap().is_focussable());
        assert_eq!(doc.focus_next_node(), Some(btn_id));
        assert_eq!(doc.focus_next_node(), Some(btn_id));

        // Clicking the `tabindex="-1"` canvas moves focus to it.
        doc.set_event_handler(Box::new(NoopEventHandler));
        let mk_ptr = |x: f32, y: f32, mx: f32, my: f32| PointerEvent {
            id: PointerId::Mouse,
            is_primary: true,
            coords: PointerCoords {
                page_x: x,
                page_y: y,
                screen_x: x,
                screen_y: y,
                client_x: x,
                client_y: y,
            },
            button: MouseEventButton::Main,
            buttons: MouseEventButtons::Primary,
            mods: Modifiers::empty(),
            details: PointerDetails::default(),
            movement_x: mx,
            movement_y: my,
        };
        doc.handle_ui_event(UiEvent::PointerMove(mk_ptr(50.0, 50.0, 0.0, 0.0)));
        doc.handle_ui_event(UiEvent::PointerDown(mk_ptr(50.0, 50.0, 0.0, 0.0)));
        doc.handle_ui_event(UiEvent::PointerUp(mk_ptr(50.0, 50.0, 0.0, 0.0)));
        assert_eq!(doc.get_focussed_node_id(), Some(canvas_id));

        // Record events while pointer lock is active on `#game`.
        type EventLog = Arc<Mutex<Vec<(usize, &'static str, f32, f32)>>>;
        let log: EventLog = Arc::new(Mutex::new(Vec::new()));
        struct Spy(EventLog);
        impl EventHandler for Spy {
            fn handle_event(
                &mut self,
                _chain: &[usize],
                event: &mut DomEvent,
                _doc: &mut dyn Document,
                _state: &mut EventState,
            ) {
                let (mx, my) = match &event.data {
                    DomEventData::PointerMove(p) | DomEventData::MouseMove(p) => {
                        (p.movement_x, p.movement_y)
                    }
                    _ => (0.0, 0.0),
                };
                self.0.lock().unwrap().push((event.target, event.name(), mx, my));
            }
        }
        doc.set_event_handler(Box::new(Spy(log.clone())));
        doc.clear_focus();
        doc.set_pointer_lock(Some(canvas_id));

        // PointerMove at off-canvas coords (750, 550) must still target `#game` with raw deltas.
        doc.handle_ui_event(UiEvent::PointerMove(mk_ptr(750.0, 550.0, 12.5, -4.0)));
        // KeyDown Space while unfocused + pointer-locked must target `#game` and NOT scroll page.
        doc.handle_ui_event(UiEvent::KeyDown(KeyEvent {
            key: Key::Character(" ".into()),
            code: Code::Space,
            modifiers: Modifiers::empty(),
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Pressed,
            text: None,
        }));
        assert_eq!(
            doc.viewport_scroll().y,
            0.0,
            "Space during active pointer lock must not trigger default viewport scroll"
        );
        // PointerLockLost clears lock and emits `pointerlockchange`.
        doc.handle_ui_event(UiEvent::PointerLockLost);
        assert_eq!(doc.pointer_lock_node_id(), None);

        let recorded = log.lock().unwrap();
        assert!(
            recorded.iter().any(|&(t, n, mx, my)| t == canvas_id
                && n == "mousemove"
                && (mx - 12.5).abs() < 0.01
                && (my + 4.0).abs() < 0.01),
            "locked mousemove should target #game with exact movementX/Y (got {recorded:?})"
        );
        assert!(
            recorded.iter().any(|&(t, n, _, _)| t == canvas_id && n == "keydown"),
            "keydown while unfocused+locked should target #game (got {recorded:?})"
        );
        assert!(
            recorded.iter().any(|&(_, n, _, _)| n == "pointerlockchange"),
            "PointerLockLost should notify handler (got {recorded:?})"
        );
    }

    #[test]
    fn contain_content_is_abs_cb_and_preserves_top_auto_static_y() {
        // MSN immersive cards use:
        //   <div id="card" style="position:relative;width:300px;height:324px">
        //     <div id="root" style="contain:content;height:100%">
        //       <div id="inner" style="height:100%">
        //         <div id="media" style="position:absolute;z-index:-1;width:100%;height:100%"></div>
        //         <div id="text" style="height:100%">Headline</div>
        //       </div>
        //     </div>
        //   </div>
        // `contain: content` (`layout paint style`) must trap `#media` inside
        // `#root` (both as its containing block and stacking context), and
        // `#media` (appearing before `#text`) must keep static `y == 0` instead
        // of jumping to `y == 324` below `#root`.
        let html = r#"<!doctype html><html><body style="margin:0">
            <div id="card" style="position:relative;width:300px;height:324px;background:#333">
                <div id="root" style="contain:content;height:100%">
                    <div id="inner" style="height:100%">
                        <div id="media" style="position:absolute;z-index:-1;width:100%;height:100%"></div>
                        <div id="text" style="height:100%">Headline</div>
                    </div>
                </div>
            </div>
        </body></html>"#;
        let mut doc = HtmlDocument::from_html(html, DocumentConfig::default());
        doc.set_viewport(Viewport::new(800, 600, 1.0, Default::default()));
        doc.resolve(0.0);

        let root_id = doc.get_element_by_id("root").expect("#root");
        let media_id = doc.get_element_by_id("media").expect("#media");
        assert_eq!(
            doc.nodes[media_id].layout_parent.get(),
            Some(root_id),
            "#media must attach to `contain: content` #root, not escape to #card"
        );
        let ml = doc.nodes[media_id].final_layout;
        assert!(
            ml.location.y.abs() < 1.0,
            "#media with top:auto before in-flow sibling must stay at y=0, got y={}",
            ml.location.y
        );
        assert!(
            (ml.size.height - 324.0).abs() < 1.0 && (ml.size.width - 300.0).abs() < 1.0,
            "#media must fill 300x324 card, got {}x{}",
            ml.size.width,
            ml.size.height
        );
    }

    #[test]
    fn transparent_inline_wrapper_preserves_percent_height_of_block_child() {
        // MSN Weather / SD cards wrap `<div class="cs-sd-card" style="display:grid;height:100%">`
        // in `<span class="cs-sd-telemetry-container">` (`display: inline`, visually transparent).
        // Per CSS 2.1 §9.2.1.1, the inline wrapper must not break `height: 100%` against the
        // fixed-height outer block container.
        let html = r#"<!doctype html><html><body style="margin:0">
            <div id="outer" style="display:block;width:300px;height:304px">
                <span id="wrap" style="border-radius:inherit">
                    <div id="card" style="display:grid;height:100%;overflow:hidden;grid-template-rows:1fr auto">
                        <div style="height:420px">Tall body</div>
                        <div style="height:40px">Footer</div>
                    </div>
                </span>
            </div>
        </body></html>"#;
        let mut doc = HtmlDocument::from_html(html, DocumentConfig::default());
        doc.set_viewport(Viewport::new(800, 600, 1.0, Default::default()));
        doc.resolve(0.0);

        let card_id = doc.get_element_by_id("card").expect("#card");
        let cl = doc.nodes[card_id].final_layout;
        assert!(
            (cl.size.height - 304.0).abs() < 1.0,
            "#card height:100% through transparent <span> must resolve to 304px, got {}",
            cl.size.height
        );
    }

    #[test]
    fn img_px_width_height_attrs_and_nested_anchor_restore() {
        let html = r#"<!doctype html><html><head><style>
            .cnt > a { display: grid; grid-template-columns: 20px 40px; width: 60px; height: 16px; }
        </style></head><body style="margin:0">
            <img id="icon" width="24px" height="24px" />
            <a id="outer" href="https://example.com/1">
                <div id="row">
                    <div class="cnt">
                        <span id="inner" data-zipp-nested-a="1" href="https://example.com/2">
                            <span>i</span><span>130</span>
                        </span>
                    </div>
                </div>
            </a>
        </body></html>"#;
        let mut doc = HtmlDocument::from_html(html, DocumentConfig::default());
        doc.set_viewport(Viewport::new(800, 600, 1.0, Default::default()));
        doc.resolve(0.0);

        // 1. `<img width="24px" height="24px">` parses the `px` suffix to 24x24.
        let icon_id = doc.get_element_by_id("icon").expect("#icon");
        let il = doc.nodes[icon_id].final_layout;
        assert!(
            (il.size.width - 24.0).abs() < 1.0 && (il.size.height - 24.0).abs() < 1.0,
            "img with width='24px' height='24px' must lay out at 24x24, got {}x{}",
            il.size.width,
            il.size.height
        );

        // 2. Nested `<a>` serialized as `<span data-zipp-nested-a="1">` keeps
        //    `#row` inside `#outer` AND is restored to a real `<a>` matching `.cnt > a`.
        let outer_id = doc.get_element_by_id("outer").expect("#outer");
        let row_id = doc.get_element_by_id("row").expect("#row");
        let inner_id = doc.get_element_by_id("inner").expect("#inner");
        assert_eq!(
            doc.nodes[row_id].parent,
            Some(outer_id),
            "#row must stay a direct child of #outer (no adoption agency split)"
        );
        assert_eq!(
            doc.nodes[inner_id].element_data().unwrap().name.local.as_ref(),
            "a",
            "#inner must be restored to tag <a> after html5ever finishes"
        );
        let inl = doc.nodes[inner_id].final_layout;
        assert!(
            (inl.size.width - 60.0).abs() < 1.0 && (inl.size.height - 16.0).abs() < 1.0,
            ".cnt > a CSS selector must match restored nested #inner (got {}x{})",
            inl.size.width,
            inl.size.height
        );
    }

    #[test]
    fn html_height_100_and_body_overflow_x_hidden_scroll_viewport_not_node_offset() {
        // Case A: `html, body { height: 100%; }` (like lance.name)
        // Case B: `body { overflow-x: hidden; }` (like softn.com)
        // In both cases, wheel scrolling over page content must scroll
        // `doc.viewport_scroll()` (emitting a viewport Scroll event) and leave
        // `html.scroll_offset` and `body.scroll_offset` at 0.
        for (label, css) in [
            ("html-body-height-100", "html, body { margin: 0; height: 100%; }"),
            ("body-overflow-x-hidden", "html, body { margin: 0; } body { overflow-x: hidden; }"),
        ] {
            let html = format!(
                r#"<!doctype html><html><head><style>{css}
                #nav {{ position: sticky; top: 0; height: 60px; }}
                #tall {{ height: 3000px; }}</style></head>
                <body><header id="nav">Nav</header><div id="tall">Content</div></body></html>"#
            );
            let mut doc = HtmlDocument::from_html(&html, DocumentConfig::default());
            doc.set_viewport(Viewport::new(1280, 800, 1.0, Default::default()));
            doc.resolve(0.0);

            let tall_id = doc.get_element_by_id("tall").expect("#tall");
            let mut scroll_targets = Vec::new();
            let changed = doc.scroll_by(Some(tall_id), 0.0, -500.0, &mut |ev| {
                scroll_targets.push(ev.target);
            });
            assert!(changed, "{label}: wheel scroll down must scroll viewport");
            assert!(
                (doc.viewport_scroll().y - 500.0).abs() < 1.0,
                "{label}: viewport_scroll.y should be 500, got {}",
                doc.viewport_scroll().y
            );
            let root_id = doc.root_element().id;
            assert_eq!(
                doc.nodes[root_id].scroll_offset.y, 0.0,
                "{label}: html.scroll_offset.y must remain 0"
            );
            let body_id = doc.query_selector("body").unwrap().unwrap();
            assert_eq!(
                doc.nodes[body_id].scroll_offset.y, 0.0,
                "{label}: body.scroll_offset.y must remain 0"
            );
            assert_eq!(
                scroll_targets,
                vec![root_id],
                "{label}: viewport scroll must emit a Scroll event on root element"
            );
            let nav_id = doc.get_element_by_id("nav").expect("#nav");
            let (_, sticky_dy) = doc.nodes[nav_id].sticky_offset(doc.viewport_scroll(), (1280.0, 800.0));
            assert!(
                (sticky_dy - 500.0).abs() < 1.0,
                "{label}: position:sticky header must track viewport scroll (expected ~500, got {sticky_dy})"
            );
        }
    }

    #[test]
    fn snapshot_and_invalidation_on_newly_inserted_unstyled_elements_do_not_panic() {
        let html = r#"<!doctype html><html><head><style>
            .active .child { color: red; }
            .box.on { background: blue; }
            .box.on span { font-weight: bold; }
        </style></head><body><div id="host">initial</div></body></html>"#;
        let mut doc = HtmlDocument::from_html(html, DocumentConfig::default());
        doc.set_viewport(Viewport::new(800, 600, 1.0, Default::default()));
        doc.resolve(0.0);

        // Simulate progressive body rerender: replace body children with newly
        // created unstyled nodes (whose ElementData has `styles.primary == None`),
        // then mutate attributes on BOTH a styled ancestor (`body`) and an
        // unstyled descendant (`#fresh`) before the next style traversal.
        let body_id = doc.query_selector("body").unwrap().unwrap();
        let fresh_id;
        {
            let mut mutr = doc.mutate();
            mutr.remove_and_drop_all_children(body_id);
            fresh_id = mutr.create_element(
                markup5ever::QualName::new(None, markup5ever::ns!(html), markup5ever::local_name!("div")),
                vec![
                    crate::Attribute {
                        name: markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("id")),
                        value: "fresh".into(),
                    },
                    crate::Attribute {
                        name: markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("class")),
                        value: "box".into(),
                    },
                ],
            );
            let child_id = mutr.create_element(
                markup5ever::QualName::new(None, markup5ever::ns!(html), markup5ever::local_name!("span")),
                vec![crate::Attribute {
                    name: markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("class")),
                    value: "child".into(),
                }],
            );
            mutr.append_children(fresh_id, &[child_id]);
            mutr.append_children(body_id, &[fresh_id]);
            mutr.set_attribute(
                fresh_id,
                markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("class")),
                "box on",
            );
            mutr.set_attribute(
                body_id,
                markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("class")),
                "active",
            );
        }
        // Must not panic at `ElementStyles::primary().unwrap()` during invalidation.
        doc.resolve(0.0);

        assert!(
            doc.nodes[fresh_id].primary_styles().is_some(),
            "freshly inserted element must receive computed styles after resolve"
        );
    }

    #[test]
    fn closed_details_hides_non_summary_panel_even_with_author_display_grid() {
        let html = r#"<!doctype html><html><head><style>
            .menu-panel { display: grid; gap: 8px; }
        </style></head><body>
            <details id="d">
                <summary>Menu</summary>
                <div id="panel" class="menu-panel">Hidden when closed</div>
            </details>
        </body></html>"#;
        let mut doc = HtmlDocument::from_html(html, DocumentConfig::default());
        doc.set_viewport(Viewport::new(800, 600, 1.0, Default::default()));
        doc.resolve(0.0);

        let panel_id = doc.get_element_by_id("panel").expect("#panel");
        let closed_display = doc.nodes[panel_id]
            .primary_styles()
            .expect("panel styles")
            .get_box()
            .clone_display();
        assert!(
            closed_display.is_none(),
            "closed <details> must keep .menu-panel display:none despite author display:grid, got {closed_display:?}"
        );

        let details_id = doc.get_element_by_id("d").expect("#d");
        doc.mutate().set_attribute(
            details_id,
            markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("open")),
            "",
        );
        doc.resolve(0.0);

        let open_display = doc.nodes[panel_id]
            .primary_styles()
            .expect("panel styles when open")
            .get_box()
            .clone_display();
        assert!(
            !open_display.is_none(),
            "open <details open> must show .menu-panel, got {open_display:?}"
        );
    }

    #[test]
    fn nested_fixed_descendant_paints_after_fixed_ancestor_without_duplicates() {
        let html = r#"<!doctype html><html><head><style>
            #root { position: fixed; top: 0; left: 0; width: 100vw; height: 100vh; background: #f5f7fa; }
            .wrap { position: relative; width: 100%; height: 100%; }
            .screen { position: absolute; inset: 0; }
            .screen.hidden { opacity: 0; }
            .canvas-container { position: fixed; top: 0; left: 0; width: 100vw; height: 100vh; }
        </style></head><body>
            <div id="root">
                <div class="wrap">
                    <div id="app" class="screen hidden">
                        <div id="canvas-wrap" class="canvas-container"></div>
                    </div>
                </div>
            </div>
        </body></html>"#;
        let mut doc = HtmlDocument::from_html(html, DocumentConfig::default());
        doc.set_viewport(Viewport::new(960, 615, 1.0, Default::default()));
        doc.resolve(0.0);

        let root_el = doc.root_element().id;
        let root_div = doc.get_element_by_id("root").expect("#root");
        let canvas_wrap = doc.get_element_by_id("canvas-wrap").expect("#canvas-wrap");
        let app_div = doc.get_element_by_id("app").expect("#app");

        let assert_order = |doc: &HtmlDocument, label: &str| {
            let paint = doc.nodes[root_el]
                .paint_children
                .borrow()
                .clone()
                .expect("html paint_children");
            let root_pos = paint.iter().position(|&id| id == root_div).expect("root in paint_children");
            let canvas_pos = paint.iter().position(|&id| id == canvas_wrap).expect("canvas-wrap in paint_children");
            let canvas_count = paint.iter().filter(|&&id| id == canvas_wrap).count();
            assert_eq!(canvas_count, 1, "{label}: nested fixed child must not be duplicated ({paint:?})");
            assert!(
                root_pos < canvas_pos,
                "{label}: fixed ancestor (#root @ {root_pos}) must paint before nested fixed descendant (.canvas-container @ {canvas_pos}): {paint:?}"
            );
        };

        assert_order(&doc, "initial");

        // Trigger an incremental rebuild on the intermediate wrapper (like React switching screen opacity).
        doc.mutate().set_attribute(
            app_div,
            markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("class")),
            "screen",
        );
        doc.resolve(1.0);
        assert_order(&doc, "after incremental class update");
    }

    #[test]
    fn audit_regression_table_span_cap_utf8_mask_oof_hide_and_checked_state() {
        let html = r##"<!doctype html><html><head><style>
            body { margin: 0; }
            #wrap { position: relative; }
            #wrap.off { display: none; }
            #fix { position: fixed; left: 10px; top: 10px; width: 40px; height: 40px; }
            #utf8mask { width: 20px; height: 20px; mask-image: url("€"); }
            #cb:checked + #lbl { width: 200px; display: block; }
            #lbl { width: 50px; display: block; }
            #clipbox { width: 100px; height: 40px; overflow: hidden; }
            #clipped-child { width: 100px; height: 120px; }
        </style></head><body>
            <table><tr><td colspan="65535" rowspan="65535">wide</td></tr></table>
            <ol start="2147483647"><li>one</li><li>two</li></ol>
            <div id="utf8mask"></div>
            <div id="wrap"><div id="fix">F</div></div>
            <input id="cb" type="checkbox"><label id="lbl" for="cb">L</label>
            <div id="clipbox"><div id="clipped-child">C</div></div>
        </body></html>"##;
        let mut doc = HtmlDocument::from_html(html, DocumentConfig::default());
        doc.set_viewport(Viewport::new(800, 600, 1.0, Default::default()));
        doc.resolve(0.0);

        // 1. Hiding an ancestor of a fixed descendant must remove it cleanly without panicking.
        let wrap = doc.get_element_by_id("wrap").unwrap();
        let fix = doc.get_element_by_id("fix").unwrap();
        let root_el = doc.root_element().id;
        doc.mutate().set_attribute(
            wrap,
            markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("class")),
            "off",
        );
        doc.resolve(0.5);
        let root_paint = doc.nodes[root_el].paint_children.borrow().clone().unwrap_or_default();
        assert!(!root_paint.contains(&fix), "hidden fixed descendant must be pruned from root paint_children");

        // 2. Overflow: hidden must clip hit-testing outside the container's border box.
        let clip_id = doc.get_element_by_id("clipbox").unwrap();
        let clip_child = doc.get_element_by_id("clipped-child").unwrap();
        let pos = doc.nodes[clip_id].absolute_position(0.0, 0.0);
        let hit_below = doc.hit(pos.x + 20.0, pos.y + 80.0).map(|h| h.node_id);
        assert_ne!(hit_below, Some(clip_child), "overflow:hidden child outside clip box must not be hit");

        // 3. Toggling checkbox checked attribute must invalidate `:checked + #lbl` sibling style.
        let cb = doc.get_element_by_id("cb").unwrap();
        let lbl = doc.get_element_by_id("lbl").unwrap();
        assert!((doc.nodes[lbl].final_layout.size.width - 50.0).abs() < 1.0);
        doc.mutate().set_attribute(
            cb,
            markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("checked")),
            "",
        );
        doc.resolve(1.0);
        assert!(
            (doc.nodes[lbl].final_layout.size.width - 200.0).abs() < 1.0,
            ":checked + #lbl must update width to 200px, got {}",
            doc.nodes[lbl].final_layout.size.width
        );
    }

    #[test]
    fn surgical_style_and_class_paint_only_skips_relayout() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; }
            #box { width: 100px; height: 40px; color: rgb(10, 20, 30); transform: translateX(10px); opacity: 0.5; }
            #box.alt { color: rgb(200, 10, 10); }
        </style></head><body>
            <div id="box">hello</div>
        </body></html>"#;
        let mut doc = HtmlDocument::from_html(html, DocumentConfig::default());
        doc.set_viewport(Viewport::new(800, 600, 1.0, Default::default()));
        doc.resolve(0.0);

        let box_id = doc.get_element_by_id("box").unwrap();
        let initial_epoch = doc.layout_epoch;

        // 1. Paint-only inline style change (active transform + translucent opacity + color)
        // must update styles without bumping `layout_epoch` (skipping Taffy layout).
        doc.mutate().set_attribute(
            box_id,
            markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("style")),
            "color: rgb(0, 128, 0); transform: translateX(25px); opacity: 0.75",
        );
        doc.resolve(0.1);
        assert_eq!(
            doc.layout_epoch, initial_epoch,
            "paint-only inline style update must skip Taffy relayout"
        );
        let c = doc.nodes[box_id]
            .primary_styles()
            .unwrap()
            .clone_color()
            .to_color_space(style::color::ColorSpace::Srgb);
        assert_eq!(
            (c.components.1 * 255.0).round() as u8,
            128,
            "updated inline color should take effect"
        );

        // 2. Paint-only class toggle must also skip Taffy relayout.
        doc.mutate().set_attribute(
            box_id,
            markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("class")),
            "alt",
        );
        doc.resolve(0.2);
        assert_eq!(
            doc.layout_epoch, initial_epoch,
            "paint-only class toggle must skip Taffy relayout"
        );

        // 3. Geometry-affecting inline style change MUST bump `layout_epoch` and resize.
        doc.mutate().set_attribute(
            box_id,
            markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("style")),
            "width: 240px; height: 40px; transform: translateX(25px); opacity: 0.75",
        );
        doc.resolve(0.3);
        assert!(
            doc.layout_epoch > initial_epoch,
            "width change must trigger relayout"
        );
        assert!(
            (doc.nodes[box_id].final_layout.size.width - 240.0).abs() < 0.5,
            "expected width 240, got {}",
            doc.nodes[box_id].final_layout.size.width
        );
    }
}
