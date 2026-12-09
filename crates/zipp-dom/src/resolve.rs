//! Style resolution and layout computation.
//!
//! This module implements the top-level resolve pipeline that takes a styled DOM tree
//! and produces a fully laid-out tree. The main entry point is [`BaseDocument::resolve`],
//! which orchestrates restyling, layout-child collection, deferred task processing,
//! style-to-layout flushing, and final layout computation.

use std::{
    cell::RefCell,
    time::{SystemTime, UNIX_EPOCH},
};

use parley::LayoutContext;
use selectors::Element as _;
use style::dom::TDocument;

#[cfg(feature = "parallel-construct")]
use rayon::prelude::*;

// FIXME: static thread_local FontCtx isn't necessarily correct in multi-document context.
// Should use thread_local crate with ThreadLocal value store in the Document.
thread_local! {
    pub(crate) static LAYOUT_CTX: RefCell<Option<Box<LayoutContext<TextBrush>>>> = const { RefCell::new(None) };
}

#[cfg(feature = "incremental")]
use style::selector_parser::RestyleDamage;
#[cfg(feature = "incremental")]
use crate::layout::damage::{LAYOUT_AFFECTING_DAMAGE, ONLY_RELAYOUT};
use style::properties::generated::longhands::position::computed_value::T as Position;
use taffy::AvailableSpace;

use crate::{
    BaseDocument, NON_INCREMENTAL,
    events::ScrollAnimationState,
    layout::{
        construct::{
            ConstructionTask, ConstructionTaskData, ConstructionTaskResult,
            ConstructionTaskResultData, build_inline_layout_into, collect_layout_children,
        },
        damage::{ALL_DAMAGE, CONSTRUCT_BOX, CONSTRUCT_DESCENDENT, CONSTRUCT_FC},
    },
    node::TextBrush,
};

impl BaseDocument {
    /// Restyle the tree and then relayout it.
    ///
    /// This is the main "resolve" entry point called once per frame. It:
    /// 1. Processes pending resource-load messages.
    /// 2. Advances scroll animations.
    /// 3. Resolves the Stylo stylist (CSS cascade).
    /// 4. Propagates damage flags (incremental mode).
    /// 5. Collects layout children (inserting anonymous blocks as needed).
    /// 6. Processes deferred inline-layout tasks.
    /// 7. Flushes computed styles into taffy layout styles.
    /// 8. Runs taffy layout.
    /// 9. Recursively resolves sub-documents (iframes).
    pub fn resolve(&mut self, current_time_for_animations: f64) {
        self.animation_time = current_time_for_animations;
        if TDocument::as_node(&&self.nodes[0])
            .first_element_child()
            .is_none()
        {
            #[cfg(feature = "tracing")]
            tracing::warn!("No DOM - not resolving");
            return;
        }

        // Process messages that have been sent to our message channel (e.g. loaded resource)
        self.handle_messages();
        // Check deferred `@font-face` subsets in case new text introduced unseen codepoints.
        self.check_deferred_fonts();

        self.resolve_scroll_animation();

        let root_node_id = self.root_element().id;

        // Style and layout, and again while a size container's size changed:
        // `@container` queries and `cq*` lengths in its subtree were resolved
        // against the size it had before (none, on the first pass), so they
        // are restyled and laid out once more. Content can still change a
        // container's size here, as Taffy has no size containment, so it
        // stops after three passes rather than chase a cycle.
        let mut pass = 0;
        loop {
        // Resolve stylist first since it drives layout
        self.resolve_stylist(current_time_for_animations);

        // Propagate damage flags (from mutation and restyles) up and down the tree
        #[cfg(feature = "incremental")]
        let accumulated_damage = {
            self.dirty_oof_ancestors.clear();
            let mut acc = self.propagate_damage_flags(root_node_id, RestyleDamage::empty());
            // If an out-of-flow node (whose `layout_parent` differs from its DOM `parent`)
            // changed box/position, mark its containing block (`layout_parent`) and its
            // ancestor chain with `CONSTRUCT_BOX` / `CONSTRUCT_DESCENDENT` so it re-collects cleanly.
            let oof_ancs = std::mem::take(&mut self.dirty_oof_ancestors);
            for anc_id in oof_ancs {
                if let Some(node) = self.nodes.get_mut(anc_id) {
                    node.insert_damage(CONSTRUCT_BOX | ONLY_RELAYOUT);
                    node.cache.clear();
                }
                let mut cur = self.nodes.get(anc_id).and_then(|n| n.layout_parent.get());
                while let Some(pid) = cur {
                    if let Some(p) = self.nodes.get_mut(pid) {
                        p.insert_damage(CONSTRUCT_DESCENDENT | ONLY_RELAYOUT);
                        p.cache.clear();
                        cur = p.layout_parent.get();
                    } else {
                        break;
                    }
                }
                acc |= CONSTRUCT_BOX | ONLY_RELAYOUT;
            }
            acc
        };

        // In incremental mode, skip the full layout pass when only paint damage exists
        // (e.g. color or background-color changes that don't affect geometry).
        #[cfg(feature = "incremental")]
        let needs_layout = accumulated_damage.intersects(LAYOUT_AFFECTING_DAMAGE);
        #[cfg(not(feature = "incremental"))]
        let needs_layout = true;

        if needs_layout {
            // Fix up tree for layout (insert anonymous blocks as necessary, etc)
            self.resolve_layout_children();
            self.resolve_deferred_tasks();
        }

        // Merge stylo into taffy and rebuild stacking contexts only when layout,
        // stacking-context membership, or background/mask URLs changed. Pure
        // REPAINT updates (color, background-color, active transform/opacity
        // ticks) skip the full-tree walk completely.
        #[cfg(feature = "incremental")]
        let needs_flush = needs_layout
            || accumulated_damage.intersects(RestyleDamage::REBUILD_STACKING_CONTEXT);
        #[cfg(not(feature = "incremental"))]
        let needs_flush = true;

        if needs_flush {
            self.flush_styles_to_layout(root_node_id);
        }

        if needs_layout {
            // Resolve layout (also updates hoisted stacking-context positions)
            self.resolve_layout();
            self.layout_epoch = self.layout_epoch.wrapping_add(1);
        } else if needs_flush && !self.hoisted_stacking_roots.is_empty() {
            self.place_hoisted_boxes();
        }

        pass += 1;
        if pass >= 3 || !(needs_layout && self.update_container_sizes()) {
            break;
        }
        }
        self.layout_stale = false;

        // Clear all damage and dirty flags
        #[cfg(feature = "incremental")]
        {
            for (_, node) in self.nodes.iter_mut() {
                node.clear_damage_mut();
                node.unset_dirty_descendants();
            }
        }

        // Resolve sub-documents (e.g. iframes)
        let mut subdoc_is_animating = false;
        self.sub_document_nodes.retain(|id| self.nodes.contains(*id));
        for &node_id in &self.sub_document_nodes {
            let Some(node) = self.nodes.get_mut(node_id) else {
                continue;
            };
            let size = node.final_layout.content_box_size();
            if let Some(mut sub_doc) = node.subdoc_mut().map(|doc| doc.inner_mut()) {
                // Set viewport
                // viewport_mut handles change detection. So we just unconditionally set the values;
                let mut sub_viewport = sub_doc.viewport_mut();
                sub_viewport.hidpi_scale = self.viewport.hidpi_scale;
                sub_viewport.zoom = self.viewport.zoom;
                sub_viewport.color_scheme = self.viewport.color_scheme;

                let viewport_scale = self.viewport.scale();
                sub_viewport.window_size = (
                    (size.width.max(1.0) * viewport_scale).round() as u32,
                    (size.height.max(1.0) * viewport_scale).round() as u32,
                );
                drop(sub_viewport);

                sub_doc.resolve(current_time_for_animations);

                subdoc_is_animating |= sub_doc.is_animating();
            }
        }
        self.subdoc_is_animating = subdoc_is_animating;
    }

    /// Record each size container's content box from the layout just done,
    /// for `query_container_size`, and mark for restyle the subtree of every
    /// one whose size changed (or that became or stopped being a container).
    /// Returns whether any did. An unchanged page costs only this walk.
    fn update_container_sizes(&mut self) -> bool {
        if !self.has_container_query_nodes && !self.had_container_query_nodes {
            return false;
        }
        self.had_container_query_nodes = self.has_container_query_nodes;
        use style::invalidation::element::restyle_hints::RestyleHint;
        use style::values::computed::ContainerType;
        let mut changed = Vec::new();
        for (id, node) in self.nodes.iter() {
            let kind = node
                .primary_styles()
                .map(|s| s.get_box().clone_container_type())
                .unwrap_or(ContainerType::NORMAL);
            let l = &node.unrounded_layout;
            let width = l.size.width - l.padding.left - l.padding.right - l.border.left - l.border.right;
            let height = l.size.height - l.padding.top - l.padding.bottom - l.border.top - l.border.bottom;
            let size = if kind.contains(ContainerType::SIZE) {
                (Some(width.max(0.0)), Some(height.max(0.0)))
            } else if kind.contains(ContainerType::INLINE_SIZE) {
                (Some(width.max(0.0)), None)
            } else {
                (None, None)
            };
            let opt_eq = |a: Option<f32>, b: Option<f32>| match (a, b) {
                (Some(x), Some(y)) => (x - y).abs() <= 0.01,
                (None, None) => true,
                _ => false,
            };
            if !opt_eq(size.0, node.query_container_size.0)
                || !opt_eq(size.1, node.query_container_size.1)
            {
                changed.push((id, size));
            }
        }
        for &(id, size) in &changed {
            let node = &mut self.nodes[id];
            node.query_container_size = size;
            node.set_restyle_hint(RestyleHint::restyle_subtree());
        }
        !changed.is_empty()
    }

    /// Advance the scroll fling animation (if any) by one frame.
    pub fn resolve_scroll_animation(&mut self) {
        match &mut self.scroll_animation {
            ScrollAnimationState::Fling(fling_state) => {
                let time_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64 as f64)
                    .unwrap_or(fling_state.last_seen_time);

                let time_diff_ms = (time_ms - fling_state.last_seen_time).clamp(0.0, 250.0);

                // 0.95 @ 60fps exponential decay normalized to actual frame times
                let deceleration = 0.95_f64.powf(time_diff_ms / 16.66666);

                fling_state.x_velocity *= deceleration;
                fling_state.y_velocity *= deceleration;
                fling_state.last_seen_time = time_ms;

                // Extract only the fields we need to avoid cloning the entire state
                let target = fling_state.target;
                let x_velocity = fling_state.x_velocity;
                let y_velocity = fling_state.y_velocity;

                let dx = x_velocity * time_diff_ms;
                let dy = y_velocity * time_diff_ms;

                self.scroll_by(Some(target), dx, dy, &mut |_| {});
                if x_velocity.abs() < 0.1 && y_velocity.abs() < 0.1 {
                    self.scroll_animation = ScrollAnimationState::None;
                }
            }
            ScrollAnimationState::None => {
                // Do nothing
            }
        }
    }

    /// Ensure that the `layout_children` field is populated for all nodes.
    ///
    /// Walks the tree top-down, collecting layout children for each node. In incremental
    /// mode, only nodes whose damage flags indicate they need reconstruction are visited.
    pub fn resolve_layout_children(&mut self) {
        let root_node_id = self.root_node().id;
        let root_element_id = self.root_element().id;
        // `propagate_damage_flags` starts at `root_element_id` (`<html>`), so
        // the synthetic `Document` node (`root_node_id`) carries empty damage
        // after the initial resolve; start recursion at `root_element_id` once
        // the Document's `[<html>]` child list is already built.
        if self.nodes[root_node_id].layout_children.borrow().is_none() {
            resolve_layout_children_recursive(self, root_node_id);
        } else {
            resolve_layout_children_recursive(self, root_element_id);
        }
        if NON_INCREMENTAL || self.oof_structure_dirty {
            reparent_out_of_flow_children(self, root_node_id, root_element_id);
            self.oof_structure_dirty = false;
        }

        // Hit-testing can land on an anonymous wrapper, so these ids may name
        // one the rebuild above just freed. Indexing a freed slot panics
        // ("invalid key") on the next mouse move; forget the id instead.
        for id in [
            &mut self.hover_node_id,
            &mut self.focus_node_id,
            &mut self.active_node_id,
            &mut self.mousedown_node_id,
            &mut self.pointer_lock_node_id,
        ] {
            if id.is_some_and(|node_id| !self.nodes.contains(node_id)) {
                *id = None;
            }
        }
        if self
            .text_selection
            .anchor
            .node_or_parent
            .is_some_and(|nid| !self.nodes.contains(nid))
            || self
                .text_selection
                .focus
                .node_or_parent
                .is_some_and(|nid| !self.nodes.contains(nid))
        {
            self.text_selection.clear();
        }

        fn resolve_layout_children_recursive(doc: &mut BaseDocument, node_id: usize) {
            let Some(node) = doc.nodes.get(node_id) else {
                return;
            };
            // Skip elements whose Stylo data was cleared (e.g. inside a newly
            // `display: none` ancestor) so stale adopted out-of-flow references
            // never attempt layout construction without ComputedValues.
            if node.is_element() && node.primary_styles().is_none() {
                return;
            }
            let mut damage = node.damage().unwrap_or(ALL_DAMAGE);
            let _flags = node.flags;

            if NON_INCREMENTAL || damage.intersects(CONSTRUCT_FC | CONSTRUCT_BOX) {
                // The last collection's anonymous wrappers are replaced by the
                // ones this one creates, so free them first: they live only in
                // `layout_children`, and dropping that list left every one in
                // the slab. Without the `incremental` feature this runs on every
                // resolve -- every animation frame -- so an animated page
                // leaked a few MB a second (7GB after a few minutes on
                // lance.name). Freeing first also lets the new wrappers reuse
                // the same slots.
                //
                // Any non-wrapper child previously adopted into this containing
                // block's `layout_children` from a deeper DOM descendant (e.g.
                // `position: fixed` / `position: absolute` elements reparented
                // here by `reparent_out_of_flow_children`) was removed from its
                // DOM parent's cached `layout_children` on an earlier pass.
                // Before we replace `node_id`'s `layout_children`, mark the DOM
                // ancestor chain from each adopted child back up to `node_id`
                // with `CONSTRUCT_BOX` so its DOM parent re-collects it and
                // `reparent_out_of_flow_children` re-attaches it cleanly to its
                // current containing block instead of dropping it on the floor.
                let old_children = doc.nodes[node_id].layout_children.borrow_mut().take();
                if let Some(old_children) = old_children {
                    let mut ancestors_to_recollect = Vec::new();
                    for &cid in &old_children {
                        let Some(child) = doc.nodes.get(cid) else {
                            continue;
                        };
                        if !child.flags.is_in_document() {
                            continue;
                        }
                        let is_pseudo = child
                            .parent
                            .and_then(|p| doc.nodes.get(p))
                            .is_some_and(|owner| {
                                owner.before == Some(cid) || owner.after == Some(cid)
                            });
                        if child.is_anonymous() && !is_pseudo {
                            continue;
                        }
                        if child.parent == Some(node_id) {
                            continue;
                        }
                        let mut chain = Vec::new();
                        let mut cur = child.parent;
                        let mut reached = false;
                        while let Some(p) = cur {
                            if p == node_id {
                                reached = true;
                                break;
                            }
                            chain.push(p);
                            cur = doc.nodes.get(p).and_then(|n| n.parent);
                        }
                        if reached {
                            ancestors_to_recollect.extend(chain);
                        }
                    }
                    for anc in ancestors_to_recollect {
                        doc.nodes[anc].insert_damage(CONSTRUCT_BOX);
                    }
                    free_anonymous_wrappers(doc, old_children);
                }

                let mut layout_children = Vec::new();
                let mut anonymous_block: Option<usize> = None;
                collect_layout_children(doc, node_id, &mut layout_children, &mut anonymous_block);

                // Recurse into newly collected layout children
                for child_id in layout_children.iter().copied() {
                    resolve_layout_children_recursive(doc, child_id);
                    doc.nodes[child_id].layout_parent.set(Some(node_id));
                    if let Some(mut data) = doc.nodes[child_id].stylo_element_data.get_mut() {
                        data.damage
                            .remove(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                    }
                }

                *doc.nodes[node_id].layout_children.borrow_mut() = Some(layout_children);

                damage.remove(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
            } else if damage.contains(CONSTRUCT_DESCENDENT) {
                let layout_children = doc.nodes[node_id].layout_children.borrow_mut().take();
                if let Some(mut layout_children) = layout_children {
                    // Recurse into previously computed layout children (skipping undamaged subtrees).
                    // Children (e.g. adopted out-of-flow pseudo-elements) may be freed during
                    // recursion into a sibling subtree; prune any freed or newly unstyled keys.
                    let snapshot = layout_children.clone();
                    for child_id in snapshot {
                        if !doc.nodes.contains(child_id) {
                            continue;
                        }
                        resolve_layout_children_recursive(doc, child_id);
                        if let Some(child) = doc.nodes.get(child_id) {
                            child.layout_parent.set(Some(node_id));
                        }
                    }
                    layout_children.retain(|&cid| {
                        doc.nodes.get(cid).is_some_and(|n| {
                            !n.is_element() || n.primary_styles().is_some()
                        })
                    });

                    *doc.nodes[node_id].layout_children.borrow_mut() = Some(layout_children);
                }
                damage.remove(CONSTRUCT_DESCENDENT);
            }

            doc.nodes[node_id].set_damage(damage);
        }

        fn free_anonymous_wrappers(doc: &mut BaseDocument, children: Vec<usize>) {
            doc.free_anonymous_wrappers(children);
        }
    }

    /// Process deferred inline-layout construction tasks.
    ///
    /// Inline layout building is deferred so that it can be parallelized (when the
    /// `parallel-construct` feature is enabled). This method drains the queue,
    /// deduplicates by node ID, builds layouts, and writes results back into the tree.
    pub fn resolve_deferred_tasks(&mut self) {
        let mut deferred_construction_nodes = std::mem::take(&mut self.deferred_construction_nodes);

        // Deduplicate deferred tasks by node_id to avoid redundant work
        deferred_construction_nodes.sort_unstable_by_key(|task| task.node_id);
        deferred_construction_nodes.dedup_by_key(|task| task.node_id);

        #[cfg(feature = "parallel-construct")]
        let iter = deferred_construction_nodes.into_par_iter();
        #[cfg(not(feature = "parallel-construct"))]
        let iter = deferred_construction_nodes.into_iter();

        let results: Vec<ConstructionTaskResult> = iter
            .map(|task: ConstructionTask| match task.data {
                ConstructionTaskData::InlineLayout(mut layout) => {
                    #[cfg(feature = "parallel-construct")]
                    let mut layout_ctx = LAYOUT_CTX
                        .take()
                        .unwrap_or_else(|| Box::new(LayoutContext::new()));
                    #[cfg(feature = "parallel-construct")]
                    let layout_ctx_mut = &mut layout_ctx;

                    #[cfg(feature = "parallel-construct")]
                    let mut font_ctx = self
                        .thread_font_contexts
                        .get_or(|| RefCell::new(Box::new(self.font_ctx.lock().unwrap().clone())))
                        .borrow_mut();
                    #[cfg(feature = "parallel-construct")]
                    let font_ctx_mut = &mut *font_ctx;

                    #[cfg(not(feature = "parallel-construct"))]
                    let layout_ctx_mut = &mut self.layout_ctx;
                    #[cfg(not(feature = "parallel-construct"))]
                    let font_ctx_mut = &mut *self.font_ctx.lock().unwrap();

                    layout.content_widths = None;
                    layout.has_committed_lines = false;
                    build_inline_layout_into(
                        &self.nodes,
                        layout_ctx_mut,
                        font_ctx_mut,
                        &mut layout,
                        self.viewport.scale(),
                        task.node_id,
                    );

                    #[cfg(feature = "parallel-construct")]
                    {
                        LAYOUT_CTX.set(Some(layout_ctx));
                    }

                    ConstructionTaskResult {
                        node_id: task.node_id,
                        data: ConstructionTaskResultData::InlineLayout(layout),
                    }
                }
            })
            .collect();

        for result in results {
            match result.data {
                ConstructionTaskResultData::InlineLayout(layout) => {
                    self.nodes[result.node_id].cache.clear();
                    self.nodes[result.node_id]
                        .element_data_mut()
                        .unwrap()
                        .inline_layout_data = Some(layout);
                }
            }
        }

        self.deferred_construction_nodes.clear();
    }

    /// Compute the final layout of the document tree using taffy.
    ///
    /// Converts the viewport size into taffy `AvailableSpace` and runs
    /// `compute_root_layout` followed by `round_layout` on the root element.
    pub fn resolve_layout(&mut self) {
        let size = self.stylist.device().au_viewport_size();

        let available_space = taffy::Size {
            width: AvailableSpace::Definite(size.width.to_f32_px()),
            height: AvailableSpace::Definite(size.height.to_f32_px()),
        };

        let root_element_id = taffy::NodeId::from(self.root_element().id);
        let vp_w = size.width.to_f32_px();
        let vp_h = size.height.to_f32_px();

        taffy::compute_root_layout(self, root_element_id, available_space);
        self.layout_viewport_fixed_children(usize::from(root_element_id), vp_w, vp_h);
        taffy::round_layout(self, root_element_id);

        // Content sizes are only correct now, so this is the one place a scroll
        // offset can be clamped against the truth. Anything that shortens the
        // page — a window resize, a zoom change, a JS re-render — would
        // otherwise leave the content parked past its end with nothing to pull
        // it back; the pre-existing clamps all run BEFORE the relayout their own
        // change triggers, so they measure the previous frame.
        self.clamp_scroll_offsets();
        self.place_hoisted_boxes();
    }

    /// Place each box painted from its stacking context (one with a z-index)
    /// by this layout. Its offset from the stacking context is the sum of its
    /// ancestors' positions between them, gathered when the stacking contexts
    /// are built -- before layout, from the last one. A box that had only just
    /// appeared (a menu opening) was painted for a frame at its stacking
    /// context's corner, and jumped into place on the next.
    pub(crate) fn place_hoisted_boxes(&mut self) {
        if self.hoisted_stacking_roots.is_empty() {
            return;
        }
        let roots = self.hoisted_stacking_roots.clone();
        for root in roots {
            let Some(mut context) = self
                .nodes
                .get_mut(root)
                .filter(|n| n.flags.is_in_document())
                .and_then(|n| n.stacking_context.take())
            else {
                continue;
            };
            for hoisted in context.children.iter_mut() {
                let mut position = taffy::Point::ZERO;
                let mut ancestor = self.nodes.get(hoisted.node_id).and_then(|n| n.layout_parent.get());
                while let Some(id) = ancestor.filter(|&id| id != root) {
                    let Some(node) = self.nodes.get(id) else {
                        break;
                    };
                    position.x += node.final_layout.location.x - node.scroll_offset.x as f32;
                    position.y += node.final_layout.location.y - node.scroll_offset.y as f32;
                    ancestor = node.layout_parent.get();
                }
                hoisted.position = position;
            }
            context.compute_content_size(self);
            self.nodes[root].stacking_context = Some(context);
        }
    }

    /// Clamp every scroll offset to its element's current scrollable range.
    ///
    /// Cheap in practice: almost every node sits at offset zero and is skipped
    /// without touching its layout.
    fn clamp_scroll_offsets(&mut self) {
        for (_, node) in self.nodes.iter_mut() {
            if node.scroll_offset.x == 0.0 && node.scroll_offset.y == 0.0 {
                continue;
            }
            let (max_x, max_y) = node.text_input_scroll_range().unwrap_or((
                node.final_layout.scroll_width() as f64,
                node.final_layout.scroll_height() as f64,
            ));
            node.scroll_offset.x = node.scroll_offset.x.clamp(0.0, max_x.max(0.0));
            node.scroll_offset.y = node.scroll_offset.y.clamp(0.0, max_y.max(0.0));
        }
        // And the document scroller, now that the root's content size is fresh.
        self.scroll_viewport_by(0.0, 0.0);
    }

    /// Re-lay out `position: fixed` elements attached to the root element
    /// against the initial containing block (the viewport), not `<html>`'s full
    /// document height. Without this, `bottom: 0`, `height: 100%`, and `inset: 0`
    /// on fixed headers/sidebars/modals resolved against the scrolled page
    /// height instead of the viewport.
    fn layout_viewport_fixed_children(&mut self, root_element_id: usize, vp_w: f32, vp_h: f32) {
        let fixed_children: Vec<usize> = self.nodes[root_element_id]
            .layout_children
            .borrow()
            .as_ref()
            .map(|children| {
                children
                    .iter()
                    .copied()
                    .filter(|&cid| {
                        self.nodes.get(cid).is_some_and(|n| {
                            n.style.display != taffy::Display::None
                                && n.primary_styles()
                                    .is_some_and(|s| s.clone_position() == Position::Fixed)
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if fixed_children.is_empty() {
            return;
        }
        // Respect `<html>`'s border (used by the browser chrome toolbar band)
        // so `position: fixed; top: 0` aligns with the web content viewport top
        // rather than hiding behind the toolbar.
        let rb = self.nodes[root_element_id].unrounded_layout.border;
        let vp_area = taffy::Size {
            width: (vp_w - rb.left - rb.right).max(0.0),
            height: (vp_h - rb.top - rb.bottom).max(0.0),
        };
        for cid in fixed_children {
            self.position_absolute_child_in_area(cid, vp_area, rb.left, rb.top);
        }
    }
}

/// Move absolutely positioned boxes onto their real containing block.
///
/// Taffy lays every `Position::Absolute` child out against its IMMEDIATE
/// parent's box, unconditionally — see `perform_absolute_layout_on_absolute_children`.
/// CSS says an absolutely positioned box is instead laid out against the padding
/// box of its nearest *positioned* ancestor. Nothing re-parented them, so
/// `top`/`left`/`right`/`bottom`, percentage sizes and `auto` sizing were all
/// resolved against whatever `<div>` happened to wrap the element. That is the
/// single most common positioning idiom on the web — a `position:relative` card
/// with an absolutely placed badge or overlay two or three levels down — and it
/// landed in the wrong place every time.
///
/// The layout tree is a separate structure from the DOM (`layout_children`
/// already differs from `children`: it carries anonymous blocks and pseudo
/// elements), so the fix is simply to build it with the out-of-flow boxes
/// attached where CSS says they belong. Taffy then resolves everything against
/// the right box with no further special-casing, and paint and hit-testing
/// follow because both walk the layout tree.
///
struct EscapingBox {
    id: usize,
    before_inflow: bool,
}

/// Returns the boxes that could not be placed at `node_id` and must be adopted
/// by an ancestor, tagged with `before_inflow` (`true` when the out-of-flow box
/// appeared before any in-flow sibling in its subtree, so its `top: auto` static
/// position stays at the top of the subtree rather than jumping to the bottom).
fn reparent_out_of_flow_children(
    doc: &mut BaseDocument,
    node_id: usize,
    root_element_id: usize,
) -> (Vec<EscapingBox>, Vec<EscapingBox>) {
    let Some(node) = doc.nodes.get(node_id) else {
        return (Vec::new(), Vec::new());
    };
    let is_root = node.parent.is_none() || node.id == root_element_id;

    let (creates_fixed_cb, is_positioned) = node
        .primary_styles()
        .map(|s| {
            let box_s = s.get_box();
            let effects = s.get_effects();
            let has_cb_effect = crate::stylo_to_kurbo::has_2d_transform(box_s)
                || !effects.filter.0.is_empty()
                || !effects.backdrop_filter.0.is_empty()
                || box_s.contain.intersects(
                    style::values::specified::box_::Contain::LAYOUT
                        | style::values::specified::box_::Contain::PAINT,
                );
            (
                has_cb_effect,
                !matches!(s.clone_position(), Position::Static),
            )
        })
        .unwrap_or((false, false));

    // Per CSS Positioned Layout + CSS Containment Level 2:
    // - `position: absolute` attaches to the nearest positioned, transformed,
    //   filtered, or `contain: layout|paint` ancestor (or root).
    // - `position: fixed` attaches to the viewport/root UNLESS an ancestor has
    //   a transform, filter, backdrop-filter, or `contain: layout|paint`.
    let is_abs_containing_block = is_root || creates_fixed_cb || is_positioned;
    let is_fixed_containing_block = is_root || creates_fixed_cb;

    let children = doc.nodes[node_id].layout_children.borrow_mut().take();
    let Some(children) = children else {
        return (Vec::new(), Vec::new());
    };

    let mut out_children = Vec::with_capacity(children.len());
    let mut escaping_abs: Vec<EscapingBox> = Vec::new();
    let mut escaping_fixed: Vec<EscapingBox> = Vec::new();
    let mut seen_inflow = false;

    for child_id in children {
        // If a previous sibling's subtree already re-adopted `child_id` into
        // `out_children` during this pass (e.g. after a partial rebuild of its
        // DOM parent), skip the stale duplicate entry.
        if out_children.contains(&child_id) {
            continue;
        }

        // Depth first: anything the child could not contain surfaces here.
        let (from_child_abs, from_child_fixed) =
            reparent_out_of_flow_children(doc, child_id, root_element_id);

        let (child_pos, child_is_lifted) = doc.nodes[child_id]
            .primary_styles()
            .map(|s| {
                let pos = s.clone_position();
                let eff = s.get_effects();
                let box_s = s.get_box();
                let lifted = !matches!(pos, Position::Static)
                    || crate::stylo_to_kurbo::has_2d_transform(box_s)
                    || eff.opacity < 1.0
                    || !eff.filter.0.is_empty()
                    || !eff.backdrop_filter.0.is_empty()
                    || eff.mix_blend_mode != style::computed_values::mix_blend_mode::T::Normal
                    || box_s.isolation == style::computed_values::isolation::T::Isolate;
                (pos, lifted)
            })
            .unwrap_or((Position::Static, false));

        // Only place escaping out-of-flow descendants BEFORE `child_id` (so
        // Taffy computes their `top: auto` static position at `child_id`'s top
        // edge) when `child_id` is an un-lifted in-flow static box (bucket 0).
        // When `child_id` is itself positioned or lifted (e.g. a `position: fixed`
        // `#root` wrapping a nested `position: fixed` `.canvas-container`), its
        // descendants MUST always follow `child_id` so the ancestor never paints
        // over its own descendants.
        let allow_before = !child_is_lifted;

        let mut after_abs = Vec::new();
        let mut defer_escaping_abs = Vec::new();
        if is_abs_containing_block {
            for esc in from_child_abs {
                out_children.retain(|&id| id != esc.id);
                doc.nodes[esc.id].layout_parent.set(Some(node_id));
                if allow_before && esc.before_inflow {
                    out_children.push(esc.id);
                } else {
                    after_abs.push(esc.id);
                }
            }
        } else {
            for esc in from_child_abs {
                let item = EscapingBox {
                    id: esc.id,
                    before_inflow: allow_before && !seen_inflow && esc.before_inflow,
                };
                if allow_before {
                    escaping_abs.push(item);
                } else {
                    defer_escaping_abs.push(item);
                }
            }
        }

        let mut after_fixed = Vec::new();
        let mut defer_escaping_fixed = Vec::new();
        if is_fixed_containing_block {
            for esc in from_child_fixed {
                out_children.retain(|&id| id != esc.id);
                doc.nodes[esc.id].layout_parent.set(Some(node_id));
                if allow_before && esc.before_inflow {
                    out_children.push(esc.id);
                } else {
                    after_fixed.push(esc.id);
                }
            }
        } else {
            for esc in from_child_fixed {
                let item = EscapingBox {
                    id: esc.id,
                    before_inflow: allow_before && !seen_inflow && esc.before_inflow,
                };
                if allow_before {
                    escaping_fixed.push(item);
                } else {
                    defer_escaping_fixed.push(item);
                }
            }
        }

        match child_pos {
            Position::Absolute => {
                if is_abs_containing_block {
                    doc.nodes[child_id].layout_parent.set(Some(node_id));
                    out_children.push(child_id);
                } else {
                    escaping_abs.push(EscapingBox {
                        id: child_id,
                        before_inflow: !seen_inflow,
                    });
                }
            }
            Position::Fixed => {
                if is_fixed_containing_block {
                    doc.nodes[child_id].layout_parent.set(Some(node_id));
                    out_children.push(child_id);
                } else {
                    escaping_fixed.push(EscapingBox {
                        id: child_id,
                        before_inflow: !seen_inflow,
                    });
                }
            }
            _ => {
                out_children.push(child_id);
                seen_inflow = true;
            }
        }

        escaping_abs.extend(defer_escaping_abs);
        escaping_fixed.extend(defer_escaping_fixed);
        out_children.extend(after_abs);
        out_children.extend(after_fixed);
    }

    *doc.nodes[node_id].layout_children.borrow_mut() = Some(out_children);
    (escaping_abs, escaping_fixed)
}
