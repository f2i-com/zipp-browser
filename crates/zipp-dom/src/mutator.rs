use std::collections::HashSet;
use std::mem;
use std::ops::{Deref, DerefMut};

use crate::layout::damage::ALL_DAMAGE;
use crate::net::{ImageHandler, ResourceHandler, StylesheetHandler};
use crate::node::{CanvasData, NodeFlags, SpecialElementData};
use crate::util::ImageType;
use crate::{
    Attribute, BaseDocument, Document, ElementData, Node, NodeData, QualName, local_name,
};
#[cfg(feature = "file_input")]
use crate::qual_name;
use crate::traits_src::net::Request;
use crate::traits_src::shell::Viewport;
use style::Atom;
use style::invalidation::element::restyle_hints::RestyleHint;
use style::stylesheets::OriginSet;

macro_rules! tag_and_attr {
    ($tag:tt, $attr:tt) => {
        (&local_name!($tag), &local_name!($attr))
    };
}

#[derive(Debug, Clone)]
pub enum AppendTextErr {
    /// The node is not a text node
    NotTextNode,
}

/// Operations that happen almost immediately, but are deferred within a
/// function for borrow-checker reasons.
enum SpecialOp {
    LoadImage(usize),
    LoadStylesheet(usize),
    UnloadStylesheet(usize),
    LoadCustomPaintSource(usize),
    ProcessButtonInput(usize),
}

pub struct DocumentMutator<'doc> {
    /// Document is public as an escape hatch, but users of this API should ideally avoid using it
    /// and prefer exposing additional functionality in DocumentMutator.
    pub doc: &'doc mut BaseDocument,

    eager_op_queue: Vec<SpecialOp>,

    // Tracked nodes for deferred processing when mutations have completed
    title_node: Option<usize>,
    style_nodes: HashSet<usize>,
    form_nodes: HashSet<usize>,
    /// `<video>` elements added in this batch.
    media_nodes: HashSet<usize>,

    /// Whether an element/attribute that affect animation status has been seen
    recompute_is_animating: bool,

    /// The (latest) node which has been mounted in and had autofocus=true, if any
    #[cfg(feature = "autofocus")]
    node_to_autofocus: Option<usize>,
}

impl Drop for DocumentMutator<'_> {
    fn drop(&mut self) {
        self.flush(); // Defined at bottom of file
    }
}

impl DocumentMutator<'_> {
    pub fn new<'doc>(doc: &'doc mut BaseDocument) -> DocumentMutator<'doc> {
        DocumentMutator {
            doc,
            eager_op_queue: Vec::new(),
            title_node: None,
            style_nodes: HashSet::new(),
            form_nodes: HashSet::new(),
            media_nodes: HashSet::new(),
            recompute_is_animating: false,
            #[cfg(feature = "autofocus")]
            node_to_autofocus: None,
        }
    }

    // Query methods

    #[inline]
    pub fn node_has_parent(&self, node_id: usize) -> bool {
        self.doc.nodes[node_id].parent.is_some()
    }

    #[inline]
    pub fn previous_sibling_id(&self, node_id: usize) -> Option<usize> {
        self.doc.nodes[node_id].backward(1).map(|node| node.id)
    }

    #[inline]
    pub fn next_sibling_id(&self, node_id: usize) -> Option<usize> {
        self.doc.nodes[node_id].forward(1).map(|node| node.id)
    }

    #[inline]
    pub fn parent_id(&self, node_id: usize) -> Option<usize> {
        self.doc.nodes[node_id].parent
    }

    #[inline]
    pub fn last_child_id(&self, node_id: usize) -> Option<usize> {
        self.doc.nodes[node_id].children.last().copied()
    }

    #[inline]
    pub fn child_ids(&self, node_id: usize) -> Vec<usize> {
        self.doc.nodes[node_id].children.clone()
    }

    #[inline]
    pub fn element_name(&self, node_id: usize) -> Option<&QualName> {
        self.doc.nodes[node_id].element_data().map(|el| &el.name)
    }

    /// Rename an element's local tag name after parsing (used to restore
    /// JS-created nested `<a>` / `<button>` elements serialized as `<span>`
    /// so html5ever does not split the outer interactive element).
    pub fn rename_element_local(&mut self, node_id: usize, local: markup5ever::LocalName) {
        if let Some(el) = self.doc.nodes.get_mut(node_id).and_then(|n| n.element_data_mut()) {
            el.name.local = local;
            el.flush_is_focussable();
        }
    }

    pub fn node_at_path(&self, start_node_id: usize, path: &[u8]) -> usize {
        let mut current = &self.doc.nodes[start_node_id];
        for i in path {
            let new_id = current.children[*i as usize];
            current = &self.doc.nodes[new_id];
        }
        current.id
    }

    // Node creation methods

    pub fn create_comment_node(&mut self) -> usize {
        self.doc.create_node(NodeData::Comment)
    }

    pub fn create_text_node(&mut self, text: &str) -> usize {
        self.doc.create_text_node(text)
    }

    pub fn create_element(&mut self, name: QualName, attrs: Vec<Attribute>) -> usize {
        let mut data = ElementData::new(name, attrs);
        data.flush_style_attribute(self.doc.guard(), &self.doc.url.url_extra_data());

        let id = self.doc.create_node(NodeData::Element(data));
        let node = self.doc.get_node_mut(id).unwrap();

        // Initialise style data
        *node.stylo_element_data.ensure_init_mut() = style::data::ElementData {
            damage: ALL_DAMAGE,
            ..Default::default()
        };

        id
    }

    pub fn deep_clone_node(&mut self, node_id: usize) -> usize {
        self.doc.deep_clone_node(node_id)
    }

    // Node mutation methods

    pub fn set_node_text(&mut self, node_id: usize, value: &str) {
        let node = &mut self.doc.nodes[node_id];

        let text = match node.data {
            NodeData::Text(ref mut text) => text,
            // TODO: otherwise this is basically element.textContent which is a bit different - need to parse as html
            _ => return,
        };

        let changed = text.content != value;
        if changed {
            text.content.clear();
            text.content.push_str(value);
            node.insert_damage(ALL_DAMAGE);
            // Mark ancestors dirty so the style traversal visits this subtree.
            // Without this, the traversal may skip nodes with pending damage.
            node.mark_ancestors_dirty();
            let parent_id = node.parent;

            // Also insert damage on the parent element, since text content changes
            // affect the parent's layout (text may wrap differently, change size, etc.)
            if let Some(parent_id) = parent_id {
                let parent = &mut self.doc.nodes[parent_id];
                parent.insert_damage(ALL_DAMAGE);
            }

            let in_non_rendered = parent_id
                .and_then(|pid| self.doc.nodes.get(pid))
                .and_then(|p| p.element_data())
                .is_some_and(|el| {
                    matches!(
                        el.name.local.as_ref(),
                        "script" | "style" | "noscript" | "template" | "title"
                    )
                });
            if !in_non_rendered {
                self.doc.note_text_content(value);
            }
            self.maybe_record_node(parent_id);
        }
    }

    /// Fast in-place text update for `DomPatch::Text` (e.g. live badge/HUD/caption
    /// `textContent` mutations during 60fps animation). Updates the existing `Text`
    /// node directly without `html5ever` and without `RestyleHint::restyle_subtree()`
    /// (unless `:empty` flipped), while marking the parent element for box/inline
    /// layout reconstruction so Parley glyphs update immediately.
    pub fn set_text_in_place(&mut self, text_node_id: usize, value: &str) {
        let Some(node) = self.doc.nodes.get_mut(text_node_id) else {
            return;
        };
        let NodeData::Text(ref mut text) = node.data else {
            return;
        };
        if text.content == value {
            return;
        }
        let was_empty = text.content.is_empty();
        let is_empty = value.is_empty();
        text.content.clear();
        text.content.push_str(value);
        let parent_id = node.parent;
        // Text nodes do not hold `stylo_element_data`, so insert `CONSTRUCT_BOX |
        // ONLY_RELAYOUT` on the parent element too so `propagate_damage_flags`
        // rebuilds the enclosing inline root's Parley text layout and Taffy cache,
        // without triggering `RestyleHint::restyle_subtree()` unless `:empty` flipped.
        let text_damage = crate::layout::damage::CONSTRUCT_BOX | crate::layout::damage::ONLY_RELAYOUT;
        node.insert_damage(text_damage);
        if let Some(pid) = parent_id {
            if let Some(parent) = self.doc.nodes.get_mut(pid) {
                parent.insert_damage(text_damage);
            }
            if was_empty != is_empty {
                self.invalidate_parent_selectors(pid);
                if let Some(p) = self.doc.nodes.get_mut(pid) {
                    p.mark_ancestors_dirty();
                }
            }
        }
        let in_non_rendered = parent_id
            .and_then(|pid| self.doc.nodes.get(pid))
            .and_then(|p| p.element_data())
            .is_some_and(|el| {
                matches!(
                    el.name.local.as_ref(),
                    "script" | "style" | "noscript" | "template" | "title"
                )
            });
        if !in_non_rendered {
            self.doc.note_text_content(value);
        }
        self.maybe_record_node(parent_id);
    }

    pub fn append_text_to_node(&mut self, node_id: usize, text: &str) -> Result<(), AppendTextErr> {
        let Some(node) = self.doc.nodes.get_mut(node_id) else {
            return Err(AppendTextErr::NotTextNode);
        };
        let parent_id = node.parent;
        match node.text_data_mut() {
            Some(data) => {
                data.content += text;
                node.insert_damage(ALL_DAMAGE);
                node.mark_ancestors_dirty();
                if let Some(pid) = parent_id {
                    if let Some(parent) = self.doc.nodes.get_mut(pid) {
                        parent.insert_damage(ALL_DAMAGE);
                        parent.mark_ancestors_dirty();
                    }
                    self.maybe_record_node(pid);
                }
                let in_non_rendered = parent_id
                    .and_then(|pid| self.doc.nodes.get(pid))
                    .and_then(|p| p.element_data())
                    .is_some_and(|el| {
                        matches!(
                            el.name.local.as_ref(),
                            "script" | "style" | "noscript" | "template" | "title"
                        )
                    });
                if !in_non_rendered {
                    self.doc.note_text_content(text);
                }
                Ok(())
            }
            None => Err(AppendTextErr::NotTextNode),
        }
    }

    pub fn add_attrs_if_missing(&mut self, node_id: usize, attrs: Vec<Attribute>) {
        let node = &mut self.doc.nodes[node_id];
        node.insert_damage(ALL_DAMAGE);
        let element_data = node.element_data_mut().expect("Not an element");

        let existing_names = element_data
            .attrs
            .iter()
            .map(|e| e.name.clone())
            .collect::<HashSet<_>>();

        for attr in attrs
            .into_iter()
            .filter(|attr| !existing_names.contains(&attr.name))
        {
            self.set_attribute(node_id, attr.name, &attr.value);
        }
    }

    pub fn set_attribute(&mut self, node_id: usize, name: QualName, value: &str) {
        let is_style_attr = name.local == local_name!("style");
        let is_class_or_id = name.local == local_name!("class") || name.local == local_name!("id");
        let is_flid = name.local.as_ref() == "data-flid";

        // Fast no-op exit when setting pure metadata / selector attributes to
        // their existing value (frameworks frequently re-apply identical classes
        // or aria/data attributes on re-renders). Never skip `style`, `value`,
        // `src`, `srcset`, `href`, `checked`, or `selected`.
        if is_class_or_id
            || is_flid
            || name.local.as_ref().starts_with("data-")
            || name.local.as_ref().starts_with("aria-")
            || matches!(
                name.local,
                local_name!("role") | local_name!("title") | local_name!("tabindex") | local_name!("alt")
            )
        {
            if self
                .doc
                .nodes
                .get(node_id)
                .and_then(|n| n.element_data())
                .is_some_and(|el| el.attr(name.local.clone()) == Some(value))
            {
                return;
            }
        }

        if !is_flid {
            self.doc.snapshot_node(node_id);
        }

        // `style` mutations are handled surgically via `mark_style_attr_updated`
        // (`RESTYLE_STYLE_ATTRIBUTE` + snapshot invalidation for `[style]` rules),
        // letting Stylo compute exact damage (`REPAINT` / `REBUILD_STACKING_CONTEXT`
        // / `RELAYOUT` / `ALL_DAMAGE`) and only recascade descendants when
        // inherited or custom properties actually change.
        // `class` / `id` mutations still restyle the subtree for descendant rules
        // without forcing `ALL_DAMAGE`, so color/theme/hover class toggles stay on
        // the paint-only fast path. `data-flid` is internal bridge bookkeeping.
        if !is_style_attr && !is_flid {
            let node = &mut self.doc.nodes[node_id];
            if let Some(mut data) = node.stylo_element_data.get_mut() {
                data.hint |= RestyleHint::restyle_subtree();
                if !is_class_or_id {
                    data.damage.insert(ALL_DAMAGE);
                }
            }

            // Only propagate `restyle_subtree()` to parent (and `:has()` ancestors)
            // when they participate in sibling/edge/empty/nth/relative selector invalidation.
            let parent = node.parent;
            if let Some(parent_id) = parent {
                self.invalidate_parent_selectors(parent_id);
            }

            // Mark ancestors dirty so the style traversal visits this subtree.
            // Without this, the traversal may skip nodes with pending RestyleHint/damage
            // because it uses dirty_descendants flags to determine which subtrees to visit.
            self.doc.nodes[node_id].mark_ancestors_dirty();
        }

        let node = &mut self.doc.nodes[node_id];

        let NodeData::Element(ref mut element) = node.data else {
            return;
        };

        let old_id = if name.local == local_name!("id") {
            element.attr(local_name!("id")).map(str::to_string)
        } else {
            None
        };
        let old_flid = if is_flid {
            element.attr(name.local.clone()).and_then(|s| s.parse::<u32>().ok())
        } else {
            None
        };
        element.attrs.set(name.clone(), value);
        if matches!(
            name.local,
            local_name!("disabled")
                | local_name!("tabindex")
                | local_name!("href")
                | local_name!("type")
        ) {
            element.flush_is_focussable();
        }

        let tag = &element.name.local;
        let attr = &name.local;

        if is_flid && node.flags.is_in_document() {
            if let Some(prev) = old_flid
                && self.doc.flid_to_node.get(&prev) == Some(&node_id)
            {
                self.doc.flid_to_node.remove(&prev);
            }
            if let Ok(flid) = value.parse::<u32>() {
                self.doc.flid_to_node.insert(flid, node_id);
            }
        }

        if *attr == local_name!("id") {
            element.id = Some(Atom::from(value));
            if node.flags.is_in_document() {
                if let Some(prev) = old_id
                    && self.doc.nodes_to_id.get(&prev) == Some(&node_id)
                {
                    self.doc.nodes_to_id.remove(&prev);
                }
                if !value.is_empty() {
                    self.doc.nodes_to_id.insert(value.to_string(), node_id);
                }
            }
        } else if *attr == local_name!("class") {
            element.classes = value.split_ascii_whitespace().map(Atom::from).collect();
        } else if *attr == local_name!("form") && node.flags.is_in_document() {
            self.form_nodes.insert(node_id);
        }

        if *attr == local_name!("value") {
            if let Some(input_data) = element.text_input_data_mut() {
                // Update text input value
                input_data.set_text(
                    &mut self.doc.font_ctx.lock().unwrap(),
                    &mut self.doc.layout_ctx,
                    value,
                );
                self.doc.note_text_content(value);
            }
            return;
        }

        if *attr == local_name!("style") {
            element.flush_style_attribute(&self.doc.guard, &self.doc.url.url_extra_data());
            node.mark_style_attr_updated();
            return;
        }

        if *attr == local_name!("disabled") && element.can_be_disabled() {
            node.disable();
            return;
        }

        // If node if not in the document, then don't apply any special behaviours
        // and simply set the attribute value
        if !node.flags.is_in_document() {
            return;
        }

        if (tag, attr) == tag_and_attr!("input", "checked") {
            set_input_checked_state(element, value.to_string());
        } else if (tag, attr) == tag_and_attr!("img", "src")
            || (tag, attr) == tag_and_attr!("img", "srcset")
            || (tag, attr) == tag_and_attr!("video", "poster")
        {
            self.load_image(node_id);
        } else if (tag, attr) == tag_and_attr!("canvas", "src") {
            self.load_custom_paint_src(node_id);
        } else if (tag, attr) == tag_and_attr!("link", "href")
            || (tag, attr) == tag_and_attr!("link", "media")
            || (tag, attr) == tag_and_attr!("link", "rel")
        {
            self.load_linked_stylesheet(node_id);
        }
    }

    pub fn clear_attribute(&mut self, node_id: usize, name: QualName) {
        let has_attr = self
            .doc
            .nodes
            .get(node_id)
            .and_then(|n| n.element_data())
            .is_some_and(|el| el.attr(name.local.clone()).is_some());
        if !has_attr {
            return;
        }

        let is_style_attr = name.local == local_name!("style");
        let is_class_or_id = name.local == local_name!("class") || name.local == local_name!("id");
        let is_flid = name.local.as_ref() == "data-flid";

        if !is_flid {
            self.doc.snapshot_node(node_id);
        }

        if !is_style_attr && !is_flid {
            let node = &mut self.doc.nodes[node_id];

            if let Some(mut data) = node.stylo_element_data.get_mut() {
                data.hint |= RestyleHint::restyle_subtree();
                if !is_class_or_id {
                    data.damage.insert(ALL_DAMAGE);
                }
            }

            // Mark ancestors dirty so the style traversal visits this subtree.
            // Without this, the traversal may skip nodes with pending RestyleHint/damage.
            let parent_for_inval = node.parent;
            node.mark_ancestors_dirty();
            if let Some(parent_id) = parent_for_inval {
                self.invalidate_parent_selectors(parent_id);
            }
        }
        let node = &mut self.doc.nodes[node_id];

        let is_in_doc = node.flags.is_in_document();
        let Some(element) = node.element_data_mut() else {
            return;
        };

        let removed_attr = element.attrs.remove(&name);
        let Some(removed_val) = removed_attr else {
            return;
        };
        if matches!(
            name.local,
            local_name!("disabled")
                | local_name!("tabindex")
                | local_name!("href")
                | local_name!("type")
        ) {
            element.flush_is_focussable();
        }

        if name.local.as_ref() == "data-flid" && is_in_doc {
            if let Ok(flid) = removed_val.value.parse::<u32>()
                && self.doc.flid_to_node.get(&flid) == Some(&node_id)
            {
                self.doc.flid_to_node.remove(&flid);
            }
        }

        if name.local == local_name!("id") {
            if let Some(prev) = element.id.take()
                && self.doc.nodes_to_id.get(prev.as_ref()) == Some(&node_id)
            {
                self.doc.nodes_to_id.remove(prev.as_ref());
            }
        } else if name.local == local_name!("class") {
            element.classes.clear();
        } else if name.local == local_name!("form") && is_in_doc {
            self.form_nodes.insert(node_id);
        }

        // Update text input value
        if name.local == local_name!("value") {
            if let Some(input_data) = element.text_input_data_mut() {
                input_data.set_text(
                    &mut self.doc.font_ctx.lock().unwrap(),
                    &mut self.doc.layout_ctx,
                    "",
                );
            }
        }

        let tag = &element.name.local;
        let attr = &name.local;

        if *attr == local_name!("disabled") && element.can_be_disabled() {
            node.enable();
            return;
        }

        if (tag, attr) == tag_and_attr!("input", "checked") {
            if let SpecialElementData::CheckboxInput(ref mut checked_mut) = element.special_data {
                *checked_mut = false;
            }
            return;
        }

        if *attr == local_name!("style") {
            element.flush_style_attribute(&self.doc.guard, &self.doc.url.url_extra_data());
            node.mark_style_attr_updated();
        } else if (tag, attr) == tag_and_attr!("canvas", "src") {
            self.recompute_is_animating = true;
        } else if (tag, attr) == tag_and_attr!("link", "href") {
            self.unload_stylesheet(node_id);
        }
    }

    pub fn set_style_property(&mut self, node_id: usize, name: &str, value: &str) {
        self.doc.set_style_property(node_id, name, value)
    }

    pub fn remove_style_property(&mut self, node_id: usize, name: &str) {
        self.doc.remove_style_property(node_id, name)
    }

    pub fn set_sub_document(&mut self, node_id: usize, sub_document: Box<dyn Document>) {
        self.doc.set_sub_document(node_id, sub_document)
    }

    pub fn remove_sub_document(&mut self, node_id: usize) {
        self.doc.remove_sub_document(node_id)
    }

    /// Remove the node from it's parent but don't drop it
    pub fn remove_node(&mut self, node_id: usize) {
        let node = &mut self.doc.nodes[node_id];

        // Update child_idx values
        if let Some(parent_id) = node.parent.take() {
            self.invalidate_parent_selectors(parent_id);
            let parent = &mut self.doc.nodes[parent_id];
            parent.insert_damage(ALL_DAMAGE);
            // Mark ancestors dirty so the style traversal visits this subtree.
            parent.mark_ancestors_dirty();
            parent.children.retain(|id| *id != node_id);
            self.maybe_record_node(parent_id);
        }

        self.process_removed_subtree(node_id);
    }

    pub fn remove_and_drop_node(&mut self, node_id: usize) -> Option<Node> {
        self.process_removed_subtree(node_id);

        let node = self.doc.drop_node_ignoring_parent(node_id);

        // Update child_idx values
        if let Some(parent_id) = node.as_ref().and_then(|node| node.parent) {
            self.invalidate_parent_selectors(parent_id);
            let parent = &mut self.doc.nodes[parent_id];
            parent.insert_damage(ALL_DAMAGE);
            let parent_is_in_doc = parent.flags.is_in_document();

            // TODO: make this fine grained / conditional based on ElementSelectorFlags
            if parent_is_in_doc {
                if let Some(mut data) = parent.stylo_element_data.get_mut() {
                    data.hint |= RestyleHint::restyle_subtree();
                }
                // Mark ancestors dirty so the style traversal visits this subtree.
                parent.mark_ancestors_dirty();
            }

            parent.children.retain(|id| *id != node_id);
            self.maybe_record_node(parent_id);
        }

        node
    }

    pub fn remove_and_drop_all_children(&mut self, node_id: usize) {
        self.invalidate_parent_selectors(node_id);
        let parent = &mut self.doc.nodes[node_id];
        parent.insert_damage(ALL_DAMAGE);
        parent.stacking_context = None;
        parent.paint_children.borrow_mut().take();
        let old_layout_children = parent.layout_children.borrow_mut().take();
        let parent_is_in_doc = parent.flags.is_in_document();

        // TODO: make this fine grained / conditional based on ElementSelectorFlags
        if parent_is_in_doc {
            if let Some(mut data) = parent.stylo_element_data.get_mut() {
                data.hint |= RestyleHint::restyle_subtree();
            }
            // Mark ancestors dirty so the style traversal visits this subtree.
            parent.mark_ancestors_dirty();
        }

        let children = mem::take(&mut parent.children);
        if let Some(old_lc) = old_layout_children {
            self.doc.free_anonymous_wrappers(old_lc);
        }
        for child_id in children {
            self.process_removed_subtree(child_id);
            let _ = self.doc.drop_node_ignoring_parent(child_id);
        }
        self.maybe_record_node(node_id);
    }

    // Tree mutation methods
    pub fn remove_node_if_unparented(&mut self, node_id: usize) {
        if let Some(node) = self.doc.get_node(node_id) {
            if node.parent.is_none() {
                self.remove_and_drop_node(node_id);
            }
        }
    }

    /// Remove all of the children from old_parent_id and append them to new_parent_id
    pub fn append_children(&mut self, parent_id: usize, child_ids: &[usize]) {
        self.add_children_to_parent(parent_id, child_ids, &|parent, child_ids| {
            parent.children.extend_from_slice(child_ids);
        });
        let base_idx = self.doc.nodes[parent_id]
            .children
            .len()
            .saturating_sub(child_ids.len());
        for (offset, &cid) in child_ids.iter().enumerate() {
            if let Some(child) = self.doc.nodes.get(cid) {
                child
                    .child_idx_hint
                    .store(base_idx + offset, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    pub fn insert_nodes_before(&mut self, anchor_node_id: usize, new_node_ids: &[usize]) {
        let Some(parent_id) = self.doc.get_node(anchor_node_id).and_then(|n| n.parent) else {
            return;
        };
        self.add_children_to_parent(parent_id, new_node_ids, &|parent, child_ids| {
            let node_child_idx = parent
                .index_of_child(anchor_node_id)
                .unwrap_or(parent.children.len());
            parent
                .children
                .splice(node_child_idx..node_child_idx, child_ids.iter().copied());
        });
    }

    fn add_children_to_parent(
        &mut self,
        parent_id: usize,
        child_ids: &[usize],
        insert_children_fn: &dyn Fn(&mut Node, &[usize]),
    ) {
        let Some(new_parent_is_in_doc) = self
            .doc
            .get_node(parent_id)
            .map(|n| n.flags.is_in_document())
        else {
            return;
        };
        let new_parent_is_template = self.is_inside_template(parent_id)
            || self.doc.nodes[parent_id]
                .element_data()
                .is_some_and(|el| el.name.local == local_name!("template"));

        // Fast path for the common html5ever parse case: appending 1 newly-created
        // child with no previous parent (zero Vec allocations).
        if child_ids.len() == 1 {
            let child_id = child_ids[0];
            if let Some(child) = self.doc.nodes.get_mut(child_id)
                && child.parent.is_none()
            {
                child.parent = Some(parent_id);
                let child_was_in_doc = child.flags.is_in_document();
                let new_parent = &mut self.doc.nodes[parent_id];
                new_parent.insert_damage(ALL_DAMAGE);
                if new_parent_is_in_doc && !new_parent_is_template {
                    // Mark `new_parent` itself dirty so Stylo traverses its newly
                    // added child even when `selector_flags` doesn't require a
                    // parent-level restyle hint.
                    new_parent.set_dirty_descendants();
                    new_parent.mark_ancestors_dirty();
                }
                insert_children_fn(new_parent, child_ids);
                if new_parent_is_in_doc && !new_parent_is_template {
                    self.invalidate_parent_selectors(parent_id);
                }
                if new_parent_is_template {
                    if child_was_in_doc {
                        self.process_removed_subtree(child_id);
                    }
                    self.set_subtree_in_template(child_id, true);
                } else if new_parent_is_in_doc {
                    if !child_was_in_doc {
                        self.process_added_subtree(child_id);
                    } else if let Some(child) = self.doc.nodes.get_mut(child_id) {
                        child.insert_damage(ALL_DAMAGE);
                        if let Some(mut data) = child.stylo_element_data.get_mut() {
                            data.hint |= RestyleHint::restyle_subtree();
                        }
                        child.set_dirty_descendants();
                    }
                } else {
                    if child_was_in_doc {
                        self.process_removed_subtree(child_id);
                    }
                    self.set_subtree_in_template(child_id, false);
                }
                self.maybe_record_node(parent_id);
                return;
            }
        }

        // Detach each child from its previous parent BEFORE inserting into `new_parent`
        // so moving a child within the same parent does not insert a duplicate and then
        // remove both copies via `retain`.
        let mut moved: Vec<(usize, bool)> = Vec::with_capacity(child_ids.len());
        for child_id in child_ids.iter().copied() {
            let Some(child) = self.doc.nodes.get_mut(child_id) else {
                continue;
            };
            let old_parent_id = child.parent.replace(parent_id);
            let child_was_in_doc = child.flags.is_in_document();
            moved.push((child_id, child_was_in_doc));

            if let Some(old_parent_id) = old_parent_id {
                if child_was_in_doc {
                    self.invalidate_parent_selectors(old_parent_id);
                }
                if let Some(old_parent) = self.doc.nodes.get_mut(old_parent_id) {
                    old_parent.insert_damage(ALL_DAMAGE);
                    if child_was_in_doc {
                        old_parent.mark_ancestors_dirty();
                    }
                    old_parent.children.retain(|id| *id != child_id);
                    if old_parent_id != parent_id {
                        self.maybe_record_node(old_parent_id);
                    }
                }
            }
        }

        let new_parent = &mut self.doc.nodes[parent_id];
        new_parent.insert_damage(ALL_DAMAGE);

        if new_parent_is_in_doc && !new_parent_is_template {
            // Mark `new_parent` AND its ancestors dirty so Stylo visits newly
            // added/reparented children even when `new_parent` has no restyle hint.
            new_parent.set_dirty_descendants();
            new_parent.mark_ancestors_dirty();
        }

        let valid_ids: Vec<usize> = moved.iter().map(|&(id, _)| id).collect();
        insert_children_fn(new_parent, &valid_ids);
        if new_parent_is_in_doc && !new_parent_is_template {
            self.invalidate_parent_selectors(parent_id);
        }

        for (child_id, child_was_in_doc) in moved {
            if new_parent_is_template {
                if child_was_in_doc {
                    self.process_removed_subtree(child_id);
                }
                self.set_subtree_in_template(child_id, true);
            } else if new_parent_is_in_doc {
                if !child_was_in_doc {
                    self.process_added_subtree(child_id);
                } else if let Some(child) = self.doc.nodes.get_mut(child_id) {
                    // Moved between in-document parents: inherited styles and
                    // ancestor-dependent selectors must be recomputed.
                    child.insert_damage(ALL_DAMAGE);
                    if let Some(mut data) = child.stylo_element_data.get_mut() {
                        data.hint |= RestyleHint::restyle_subtree();
                    }
                    child.set_dirty_descendants();
                }
            } else {
                if child_was_in_doc {
                    self.process_removed_subtree(child_id);
                }
                self.set_subtree_in_template(child_id, false);
            }
        }

        self.maybe_record_node(parent_id);
    }

    // Tree mutation methods (that defer to other methods)
    pub fn insert_nodes_after(&mut self, anchor_node_id: usize, new_node_ids: &[usize]) {
        match self.next_sibling_id(anchor_node_id) {
            Some(id) => self.insert_nodes_before(id, new_node_ids),
            None => {
                if let Some(parent_id) = self.parent_id(anchor_node_id) {
                    self.append_children(parent_id, new_node_ids);
                }
            }
        }
    }

    pub fn reparent_children(&mut self, old_parent_id: usize, new_parent_id: usize) {
        if old_parent_id == new_parent_id {
            return;
        }
        let child_ids = std::mem::take(&mut self.doc.nodes[old_parent_id].children);
        self.maybe_record_node(old_parent_id);
        self.append_children(new_parent_id, &child_ids);
    }

    pub fn replace_node_with(&mut self, anchor_node_id: usize, new_node_ids: &[usize]) {
        self.insert_nodes_before(anchor_node_id, new_node_ids);
        self.remove_node(anchor_node_id);
    }
}

impl<'doc> DocumentMutator<'doc> {
    pub fn flush(&mut self) {
        if self.recompute_is_animating {
            self.doc.has_canvas = self.doc.compute_has_canvas();
        }

        if let Some(id) = self.title_node
            && let Some(node) = self.doc.get_node(id)
        {
            let title = node.text_content();
            self.doc.shell_provider.set_window_title(title);
        }

        // Add/Update inline stylesheets (<style> elements)
        for id in self.style_nodes.drain() {
            if self.doc.get_node(id).is_some() {
                self.doc.process_style_element(id);
            }
        }

        for id in self.form_nodes.drain() {
            if self.doc.get_node(id).is_some() {
                self.doc.reset_form_owner(id);
            }
        }

        for id in self.media_nodes.drain() {
            if self.doc.get_node(id).is_some() {
                self.doc.media_element_added(id);
            }
        }

        #[cfg(feature = "autofocus")]
        if let Some(node_id) = self.node_to_autofocus.take() {
            if self.doc.get_node(node_id).is_some() {
                self.doc.set_focus_to(node_id);
            }
        }
    }

    pub fn set_inner_html(&mut self, node_id: usize, html: &str) {
        self.remove_and_drop_all_children(node_id);
        self.doc
            .html_parser_provider
            .clone()
            .parse_inner_html(self, node_id, html);
    }

    fn flush_eager_ops(&mut self) {
        let mut ops = mem::take(&mut self.eager_op_queue);
        for op in ops.drain(0..) {
            match op {
                SpecialOp::LoadImage(node_id) => self.load_image(node_id),
                SpecialOp::LoadStylesheet(node_id) => self.load_linked_stylesheet(node_id),
                SpecialOp::UnloadStylesheet(node_id) => self.unload_stylesheet(node_id),
                SpecialOp::LoadCustomPaintSource(node_id) => self.load_custom_paint_src(node_id),
                SpecialOp::ProcessButtonInput(node_id) => self.process_button_input(node_id),
            }
        }

        // Queue is empty, but put Vec back anyway so allocation can be reused.
        self.eager_op_queue = ops;
    }

    /// Apply parent- and `:has()`-ancestor restyle hints whenever children or
    /// attributes change under `parent_id`.
    fn invalidate_parent_selectors(&mut self, parent_id: usize) {
        use selectors::matching::ElementSelectorFlags;
        const PARENT_RECHECK_FLAGS: ElementSelectorFlags = ElementSelectorFlags::HAS_SLOW_SELECTOR
            .union(ElementSelectorFlags::HAS_SLOW_SELECTOR_LATER_SIBLINGS)
            .union(ElementSelectorFlags::HAS_SLOW_SELECTOR_NTH)
            .union(ElementSelectorFlags::HAS_SLOW_SELECTOR_NTH_OF)
            .union(ElementSelectorFlags::HAS_EDGE_CHILD_SELECTOR)
            .union(ElementSelectorFlags::HAS_EMPTY_SELECTOR)
            .union(ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR)
            .union(ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR_NON_SUBJECT)
            .union(ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_SIBLING)
            .union(ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR)
            .union(ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR_SIBLING);
        const ANCESTOR_HAS_FLAGS: ElementSelectorFlags =
            ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR
                .union(ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR_NON_SUBJECT)
                .union(ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR)
                .union(ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR_SIBLING);

        let Some(parent) = self.doc.nodes.get_mut(parent_id) else {
            return;
        };
        if !parent.flags.is_in_document() {
            return;
        }
        let pflags = parent.selector_flags.get();
        if pflags.intersects(PARENT_RECHECK_FLAGS) {
            if let Some(mut data) = parent.stylo_element_data.get_mut() {
                data.hint |= RestyleHint::restyle_subtree();
            }
            parent.mark_ancestors_dirty();
        }
        // `:has()` anchors may live arbitrarily high above the mutated parent.
        let mut anc_id = parent.parent;
        while let Some(aid) = anc_id {
            let Some(anc) = self.doc.nodes.get_mut(aid) else {
                break;
            };
            let aflags = anc.selector_flags.get();
            let next_anc = anc.parent;
            if aflags.intersects(ANCESTOR_HAS_FLAGS) {
                if let Some(mut data) = anc.stylo_element_data.get_mut() {
                    data.hint |= RestyleHint::restyle_subtree();
                }
                anc.mark_ancestors_dirty();
                if aflags.intersects(ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR_NON_SUBJECT)
                    && let Some(gp_id) = next_anc
                    && let Some(gp) = self.doc.nodes.get_mut(gp_id)
                {
                    if let Some(mut data) = gp.stylo_element_data.get_mut() {
                        data.hint |= RestyleHint::restyle_subtree();
                    }
                    gp.mark_ancestors_dirty();
                }
            }
            anc_id = next_anc;
        }
    }

    fn set_subtree_in_template(&mut self, node_id: usize, in_template: bool) {
        let mut stack = vec![node_id];
        while let Some(cur_id) = stack.pop() {
            let Some(node) = self.doc.nodes.get_mut(cur_id) else {
                continue;
            };
            node.flags.set(NodeFlags::IS_IN_TEMPLATE, in_template);
            let is_nested_tpl = node
                .element_data()
                .is_some_and(|el| el.name.local == local_name!("template"));
            // When clearing `IS_IN_TEMPLATE`, stop at any nested `<template>` so
            // its own inert descendants keep `IS_IN_TEMPLATE`.
            if !in_template && is_nested_tpl {
                continue;
            }
            for &cid in node.children.iter().rev() {
                stack.push(cid);
            }
        }
    }

    fn is_inside_template(&self, node_id: usize) -> bool {
        let mut cur = self.doc.nodes.get(node_id).and_then(|n| n.parent);
        while let Some(pid) = cur {
            let Some(parent) = self.doc.nodes.get(pid) else {
                break;
            };
            if parent
                .element_data()
                .is_some_and(|el| el.name.local == local_name!("template"))
            {
                return true;
            }
            cur = parent.parent;
        }
        false
    }

    fn process_added_subtree(&mut self, node_id: usize) {
        // HTML `<template>` contents are inert: never activate `<style>`,
        // `<link>`, `<img>`, `<video>`, form controls, or register `id`s inside
        // a `<template>` subtree.
        if self.is_inside_template(node_id) {
            self.set_subtree_in_template(node_id, true);
            return;
        }

        let flid_local = markup5ever::LocalName::from("data-flid");
        self.doc.oof_structure_dirty = true;
        let mut stack = vec![node_id];
        while let Some(cur_id) = stack.pop() {
            let mut is_template = false;
            {
                let node = &mut self.doc.nodes[cur_id];
                node.flags.set(NodeFlags::IS_IN_DOCUMENT, true);
                node.flags.remove(NodeFlags::IS_IN_TEMPLATE);
                node.insert_damage(ALL_DAMAGE);
                // Re-attached nodes may carry stale `stylo_element_data` from a
                // prior parent; force a full subtree restyle in that case.
                let mut needs_dirty = false;
                if let Some(mut data) = node.stylo_element_data.get_mut() {
                    data.hint |= RestyleHint::restyle_subtree();
                    needs_dirty = true;
                }
                if needs_dirty {
                    node.set_dirty_descendants();
                }

                // If the node has an "id" attribute, store it in the ID map.
                if let Some(id_attr) = node.attr(local_name!("id")) {
                    self.doc.nodes_to_id.insert(id_attr.to_string(), cur_id);
                }
                if let Some(flid_attr) = node.attr(flid_local.clone())
                    && let Ok(flid) = flid_attr.parse::<u32>()
                {
                    self.doc.flid_to_node.insert(flid, cur_id);
                }

                if matches!(node.data, NodeData::Text(_)) {
                    let parent_id = node.parent;
                    let in_non_rendered = parent_id
                        .and_then(|pid| self.doc.nodes.get(pid))
                        .and_then(|p| p.element_data())
                        .is_some_and(|el| {
                            matches!(
                                el.name.local.as_ref(),
                                "script" | "style" | "noscript" | "template" | "title"
                            )
                        });
                    if !in_non_rendered
                        && let Some(t) = self.doc.nodes[cur_id].text_data()
                        && !t.content.is_empty()
                        && self.doc.seen_codepoints.insert_str(&t.content)
                    {
                        self.doc.text_content_dirty = true;
                    }
                    continue;
                }
                if let NodeData::Element(ref element) = node.data {
                    let tag = element.name.local.as_ref();
                    if tag == "template" {
                        is_template = true;
                    } else {
                        // Custom post-processing by element tag name
                        match tag {
                            "base" => {
                                if !self.doc.base_href_applied
                                    && let Some(href) = element.attr(local_name!("href"))
                                {
                                    let trimmed = href.trim();
                                    if !trimmed.is_empty()
                                        && let Some(resolved) = self.doc.url.resolve_relative(trimmed)
                                    {
                                        self.doc.url = crate::url::DocumentUrl::from(resolved);
                                        self.doc.base_href_applied = true;
                                    }
                                }
                            }
                            "title" => self.title_node = Some(cur_id),
                            "link" => self.eager_op_queue.push(SpecialOp::LoadStylesheet(cur_id)),
                            "img" => self.eager_op_queue.push(SpecialOp::LoadImage(cur_id)),
                            "video" => {
                                self.eager_op_queue.push(SpecialOp::LoadImage(cur_id));
                                // Its `<source>` children are not parsed yet: start any
                                // player once the batch is flushed.
                                self.media_nodes.insert(cur_id);
                            }
                            "canvas" => self
                                .eager_op_queue
                                .push(SpecialOp::LoadCustomPaintSource(cur_id)),
                            "style" => {
                                self.style_nodes.insert(cur_id);
                            }
                            "button" | "fieldset" | "input" | "select" | "textarea" | "object"
                            | "output" => {
                                self.eager_op_queue
                                    .push(SpecialOp::ProcessButtonInput(cur_id));
                                self.form_nodes.insert(cur_id);
                            }
                            _ => {}
                        }

                        #[cfg(feature = "autofocus")]
                        if node.is_focussable() {
                            if let NodeData::Element(ref element) = node.data {
                                // `autofocus` is an HTML boolean attribute: presence activates it.
                                if element.attr(local_name!("autofocus")).is_some() {
                                    self.node_to_autofocus = Some(cur_id);
                                }
                            }
                        }
                    }
                }
            }

            if !is_template {
                let children = &self.doc.nodes[cur_id].children;
                for &child_id in children.iter().rev() {
                    stack.push(child_id);
                }
            }
        }

        self.flush_eager_ops();
    }

    fn process_removed_subtree(&mut self, node_id: usize) {
        self.doc.oof_structure_dirty = true;
        self.doc.iter_subtree_mut(node_id, |node_id, doc| {
            let node = &mut doc.nodes[node_id];
            node.flags.set(NodeFlags::IS_IN_DOCUMENT, false);
            node.stacking_context = None;
            node.paint_children.borrow_mut().take();
            let old_layout_parent = node.layout_parent.get();
            node.layout_parent.set(None);
            if let Some(lp_id) = old_layout_parent
                && lp_id != node_id
                && let Some(lp) = doc.nodes.get_mut(lp_id)
            {
                if let Some(lc) = lp.layout_children.get_mut().as_mut() {
                    lc.retain(|&cid| cid != node_id);
                }
                lp.insert_damage(ALL_DAMAGE);
                lp.mark_ancestors_dirty();
            }
            let node = &mut doc.nodes[node_id];

            // Clear hover state if this node was being hovered.
            // This prevents stale hover_node_id references.
            if doc.hover_node_id == Some(node_id) {
                doc.hover_node_id = None;
                doc.hover_node_is_text = false;
            }

            // Clear focus/active/mousedown state if this node held them.
            if doc.focus_node_id == Some(node_id) {
                doc.focus_node_id = None;
            }
            if doc.active_node_id == Some(node_id) {
                doc.active_node_id = None;
            }
            if doc.mousedown_node_id == Some(node_id) {
                doc.mousedown_node_id = None;
            }

            // Remove any snapshot for this node to prevent stale snapshot references
            // during style invalidation.
            if node.has_snapshot {
                let opaque_id = style::dom::TNode::opaque(&&*node);
                doc.snapshots.remove(&opaque_id);
                node.has_snapshot = false;
            }

            // If the node has an "id" attribute remove it from the ID map.
            if let Some(id_attr) = node.attr(local_name!("id")) {
                doc.nodes_to_id.remove(id_attr);
            }
            if let Some(flid_attr) = node.attr(markup5ever::LocalName::from("data-flid"))
                && let Ok(flid) = flid_attr.parse::<u32>()
                && doc.flid_to_node.get(&flid) == Some(&node_id)
            {
                doc.flid_to_node.remove(&flid);
            }

            let NodeData::Element(ref mut element) = node.data else {
                return;
            };

            match &element.special_data {
                SpecialElementData::SubDocument(_) => {
                    doc.sub_document_nodes.remove(&node_id);
                }
                SpecialElementData::Stylesheet(_) => self
                    .eager_op_queue
                    .push(SpecialOp::UnloadStylesheet(node_id)),
                SpecialElementData::Image(_) => {}
                SpecialElementData::Canvas(_) => {
                    self.recompute_is_animating = true;
                }
                SpecialElementData::TableRoot(_) => {}
                SpecialElementData::TextInput(_) => {}
                SpecialElementData::CheckboxInput(_) => {}
                #[cfg(feature = "file_input")]
                SpecialElementData::FileInput(_) => {}
                SpecialElementData::None => {}
            }
        });

        self.flush_eager_ops();
    }

    fn maybe_record_node(&mut self, node_id: impl Into<Option<usize>>) {
        let Some(node_id) = node_id.into() else {
            return;
        };
        if self.is_inside_template(node_id) {
            return;
        }

        let Some(tag_name) = self.doc.nodes[node_id]
            .data
            .downcast_element()
            .map(|elem| &elem.name.local)
        else {
            return;
        };

        match tag_name.as_ref() {
            "title" => self.title_node = Some(node_id),
            "style" => {
                self.style_nodes.insert(node_id);
            }
            _ => {}
        }
    }

    fn load_linked_stylesheet(&mut self, target_id: usize) {
        let node = &self.doc.nodes[target_id];

        let mut is_in_head = false;
        let mut parent_id = node.parent;
        while let Some(id) = parent_id
            && !is_in_head
        {
            let parent = &self.doc.nodes[id];
            is_in_head |= parent.data.is_element_with_tag_name(&local_name!("head"));
            parent_id = parent.parent;
        }

        let rel_attr = node.attr(local_name!("rel"));
        let href_attr = node.attr(local_name!("href"));

        let (Some(rels), Some(href)) = (rel_attr, href_attr) else {
            return;
        };
        if !rels
            .split_ascii_whitespace()
            .any(|rel| rel.eq_ignore_ascii_case("stylesheet"))
        {
            return;
        }

        let Some(url) = self.doc.try_resolve_url(href) else {
            return;
        };
        let media = node.attr(local_name!("media")).map(str::to_string);
        let is_print_only = media
            .as_deref()
            .is_some_and(|m| m.trim().eq_ignore_ascii_case("print"));
        let handler = ResourceHandler::new(
            self.doc.tx.clone(),
            self.doc.id(),
            Some(node.id),
            self.doc.shell_provider.clone(),
            StylesheetHandler {
                source_url: url.clone(),
                media,
                guard: self.doc.guard.clone(),
                net_provider: self.doc.net_provider.clone(),
            },
        );

        if is_in_head && !is_print_only {
            self.doc
                .pending_critical_resources
                .insert(handler.request_id());
        }

        self.doc
            .net_provider
            .fetch(self.doc.id(), Request::get(url), Box::new(handler));
    }

    fn unload_stylesheet(&mut self, node_id: usize) {
        let Some(node) = self.doc.nodes.get_mut(node_id) else {
            return;
        };
        let Some(element) = node.element_data_mut() else {
            return;
        };
        let SpecialElementData::Stylesheet(stylesheet) = element.special_data.take() else {
            self.doc.nodes_to_stylesheet.remove(&node_id);
            self.doc.set_svg_css_for_node(node_id, String::new());
            return;
        };

        let guard = self.doc.guard.read();
        self.doc.stylist.remove_stylesheet(stylesheet, &guard);
        self.doc
            .stylist
            .force_stylesheet_origins_dirty(OriginSet::all());

        drop(guard);
        self.doc.nodes_to_stylesheet.remove(&node_id);
        self.doc.set_svg_css_for_node(node_id, String::new());
    }

    /// Pick the best image URL for an `<img>` (honoring enclosing `<picture>` `<source>`
    /// media/type/srcset and `img[srcset]` / `img[sizes]` / `img[src]`) or `<video poster>`.
    fn select_image_source(&self, target_id: usize) -> Option<String> {
        let node = &self.doc.nodes[target_id];
        let is_video = node
            .element_data()
            .is_some_and(|el| el.name.local == local_name!("video"));
        if is_video {
            return node
                .attr(local_name!("poster"))
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string);
        }

        let dpr = self.doc.viewport.hidpi_scale.max(1.0);
        let vw = (self.doc.viewport.window_size.0 as f32 / dpr).max(1.0);

        // 1. If inside `<picture>`, inspect preceding `<source>` siblings in tree order.
        if let Some(parent_id) = node.parent {
            let parent = &self.doc.nodes[parent_id];
            if parent.data.is_element_with_tag_name(&local_name!("picture")) {
                let url_extra = self.doc.url.url_extra_data();
                for &sib_id in &parent.children {
                    if sib_id == target_id {
                        break;
                    }
                    let sib = &self.doc.nodes[sib_id];
                    if !sib.data.is_element_with_tag_name(&local_name!("source")) {
                        continue;
                    }
                    if let Some(mime) = sib.attr(local_name!("type")) {
                        if !is_supported_image_mime(mime) {
                            continue;
                        }
                    }
                    if let Some(media) = sib.attr(local_name!("media")) {
                        let ml = crate::document::parse_media_list(Some(media), &url_extra);
                        let empty_cm = style::stylesheets::CustomMediaMap::default();
                        let guard = self.doc.guard.read();
                        let mut evaluator = style::stylesheets::CustomMediaEvaluator::new(&empty_cm, &guard);
                        if !ml.evaluate(
                            self.doc.stylist.device(),
                            self.doc.stylist.quirks_mode(),
                            &mut evaluator,
                        ) {
                            continue;
                        }
                    }
                    if let Some(srcset) = sib.attr(local_name!("srcset")) {
                        let sizes = sib.attr(local_name!("sizes"));
                        if let Some(picked) = pick_srcset_candidate(srcset, sizes, vw, dpr) {
                            return Some(picked);
                        }
                    }
                }
            }
        }

        // 2. `<img srcset="..." sizes="...">`
        if let Some(srcset) = node.attr(local_name!("srcset")) {
            let sizes = node.attr(local_name!("sizes"));
            if let Some(picked) = pick_srcset_candidate(srcset, sizes, vw, dpr) {
                return Some(picked);
            }
        }

        // 3. Fallback `<img src="...">`
        node.attr(local_name!("src"))
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
    }

    fn load_image(&mut self, target_id: usize) {
        if let Some(raw_src) = self.select_image_source(target_id) {
            if !raw_src.is_empty() {
                let Some(src) = self.doc.try_resolve_url(&raw_src) else {
                    return;
                };
                let src_string = src.as_str();

                // Check cache first
                if let Some(cached_image) = self.doc.image_cache.get(src_string) {
                    #[cfg(feature = "tracing")]
                    tracing::info!("Loading image {src_string} from cache");
                    let node = &mut self.doc.nodes[target_id];
                    node.element_data_mut().unwrap().special_data =
                        SpecialElementData::Image(Box::new(cached_image.clone()));
                    node.cache.clear();
                    node.insert_damage(ALL_DAMAGE);
                    return;
                }

                // Check if there's already a pending request for this URL
                if let Some(waiting_list) = self.doc.pending_images.get_mut(src_string) {
                    #[cfg(feature = "tracing")]
                    tracing::info!("Image {src_string} already pending, queueing node {target_id}");
                    waiting_list.push((target_id, ImageType::Image));
                    return;
                }

                // Start fetch and track as pending

                let requested = src_string.to_string();
                self.doc
                    .pending_images
                    .insert(requested.clone(), vec![(target_id, ImageType::Image)]);

                self.doc.net_provider.fetch(
                    self.doc.id(),
                    Request::get(src),
                    ResourceHandler::boxed_with_url(
                        self.doc.tx.clone(),
                        self.doc.id(),
                        None, // Don't pass node_id, we'll handle it via pending_images
                        requested,
                        self.doc.shell_provider.clone(),
                        ImageHandler::new(ImageType::Image),
                    ),
                );
            }
        }
    }

    fn load_custom_paint_src(&mut self, target_id: usize) {
        let node = &mut self.doc.nodes[target_id];
        if let Some(raw_src) = node.attr(local_name!("src")) {
            if let Ok(custom_paint_source_id) = raw_src.parse::<u64>() {
                self.recompute_is_animating = true;
                let canvas_data = SpecialElementData::Canvas(CanvasData {
                    custom_paint_source_id,
                });
                node.element_data_mut().unwrap().special_data = canvas_data;
            }
        }
    }

    fn process_button_input(&mut self, target_id: usize) {
        let node = &self.doc.nodes[target_id];
        let Some(data) = node.element_data() else {
            return;
        };

        let tagname = data.name.local.as_ref();
        let type_attr = data.attr(local_name!("type"));
        let value = data.attr(local_name!("value"));

        // Add content of "value" attribute as a text node child if:
        //   - Tag name is
        if tagname == "input" {
            match type_attr {
                Some("button" | "submit" | "reset") => {
                    if let Some(value) = value {
                        let value = value.to_string();
                        let id = self.create_text_node(&value);
                        self.append_children(target_id, &[id]);
                    }
                }
                #[cfg(feature = "file_input")]
                Some("file") => {
                    let button_id = self.create_element(
                        qual_name!("button", html),
                        vec![
                            Attribute {
                                name: QualName::new(None, markup5ever::ns!(), local_name!("type")),
                                value: "button".to_string(),
                            },
                            Attribute {
                                name: QualName::new(None, markup5ever::ns!(), local_name!("tabindex")),
                                value: "-1".to_string(),
                            },
                        ],
                    );
                    let label_id = self.create_element(qual_name!("label", html), vec![]);
                    let text_id = self.create_text_node("No File Selected");
                    let button_text_id = self.create_text_node("Browse");
                    self.append_children(target_id, &[button_id, label_id]);
                    self.append_children(label_id, &[text_id]);
                    self.append_children(button_id, &[button_text_id]);
                }
                _ => {}
            }
        }
    }
}

/// Set 'checked' state on an input based on HTML boolean `checked` attribute value.
/// In HTML, `checked=""` or `checked="checked"` means true; only explicit `"false"`
/// (from legacy callers) clears it.
fn set_input_checked_state(element: &mut ElementData, value: String) {
    let checked = !value.eq_ignore_ascii_case("false");
    match element.special_data {
        SpecialElementData::CheckboxInput(ref mut checked_mut) => *checked_mut = checked,
        SpecialElementData::None => {
            if checked {
                element.attrs.set(
                    QualName::new(None, markup5ever::ns!(), local_name!("checked")),
                    "checked",
                );
            }
        }
        _ => {}
    }
}

/// Type that allows mutable access to the viewport
/// And syncs it back to stylist on drop.
pub struct ViewportMut<'doc> {
    doc: &'doc mut BaseDocument,
    initial_viewport: Viewport,
}
impl ViewportMut<'_> {
    pub fn new(doc: &mut BaseDocument) -> ViewportMut<'_> {
        let initial_viewport = doc.viewport.clone();
        ViewportMut {
            doc,
            initial_viewport,
        }
    }
}
impl Deref for ViewportMut<'_> {
    type Target = Viewport;

    fn deref(&self) -> &Self::Target {
        &self.doc.viewport
    }
}
impl DerefMut for ViewportMut<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.doc.viewport
    }
}
impl Drop for ViewportMut<'_> {
    fn drop(&mut self) {
        if self.doc.viewport == self.initial_viewport {
            return;
        }

        self.doc.apply_viewport_change(&self.initial_viewport);
    }
}

fn is_supported_image_mime(mime: &str) -> bool {
    let base = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    matches!(
        base.as_str(),
        "" | "image/png"
            | "image/jpeg"
            | "image/jpg"
            | "image/gif"
            | "image/webp"
            | "image/bmp"
            | "image/x-icon"
            | "image/vnd.microsoft.icon"
            | "image/svg+xml"
    )
}

/// Parse an HTML `sizes` attribute into an approximate CSS pixel target width.
fn eval_sizes_width(sizes: Option<&str>, vw: f32) -> f32 {
    let Some(raw) = sizes.map(str::trim).filter(|s| !s.is_empty()) else {
        return vw;
    };
    // Take the fallback (last comma-separated entry) or first unguarded length.
    for part in raw.split(',') {
        let token = part.trim();
        // Skip media-condition entries unless they are the final fallback.
        let len_tok = if let Some(idx) = token.rfind(')') {
            token[idx + 1..].trim()
        } else {
            token
        };
        if let Some(px) = len_tok.strip_suffix("px").and_then(|n| n.trim().parse::<f32>().ok()) {
            if px > 0.0 {
                return px;
            }
        } else if let Some(v) = len_tok.strip_suffix("vw").and_then(|n| n.trim().parse::<f32>().ok()) {
            if v > 0.0 {
                return vw * (v / 100.0);
            }
        } else if let Some(em) = len_tok.strip_suffix("rem").or_else(|| len_tok.strip_suffix("em")).and_then(|n| n.trim().parse::<f32>().ok()) {
            if em > 0.0 {
                return em * 16.0;
            }
        }
    }
    vw
}

/// HTML §4.8.4.3.6 `srcset` parser & candidate selector.
/// Handles URLs containing embedded commas (e.g. CDN transform paths) as well as
/// `x` density descriptors and `w` width descriptors.
fn pick_srcset_candidate(srcset: &str, sizes: Option<&str>, vw: f32, dpr: f32) -> Option<String> {
    let bytes = srcset.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut candidates: Vec<(String, f32)> = Vec::new();
    let target_w = eval_sizes_width(sizes, vw);

    while i < len {
        // Skip leading whitespace and commas
        while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= len {
            break;
        }
        // Parse URL until whitespace (or trailing comma)
        let url_start = i;
        while i < len && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut url = &srcset[url_start..i];
        let mut has_trailing_comma = false;
        while let Some(stripped) = url.strip_suffix(',') {
            url = stripped;
            has_trailing_comma = true;
        }
        if url.is_empty() {
            continue;
        }

        // Parse optional descriptor up to the next `,` (unless URL already ended with `,`)
        let mut descriptor_density = 1.0f32;
        if !has_trailing_comma {
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let desc_start = i;
            let mut paren_depth = 0u32;
            while i < len {
                match bytes[i] {
                    b'(' => paren_depth += 1,
                    b')' => paren_depth = paren_depth.saturating_sub(1),
                    b',' if paren_depth == 0 => {
                        i += 1;
                        break;
                    }
                    _ => {}
                }
                i += 1;
            }
            let desc = srcset[desc_start..i.saturating_sub(usize::from(i > desc_start && bytes[i - 1] == b','))].trim();
            for tok in desc.split_ascii_whitespace() {
                if let Some(w_str) = tok.strip_suffix('w').or_else(|| tok.strip_suffix('W')) {
                    if let Ok(w) = w_str.parse::<f32>() {
                        if w > 0.0 && target_w > 0.0 {
                            descriptor_density = w / target_w;
                        }
                    }
                } else if let Some(x_str) = tok.strip_suffix('x').or_else(|| tok.strip_suffix('X')) {
                    if let Ok(x) = x_str.parse::<f32>() {
                        if x > 0.0 {
                            descriptor_density = x;
                        }
                    }
                }
            }
        }
        candidates.push((url.to_string(), descriptor_density));
    }

    if candidates.is_empty() {
        return None;
    }
    // Prefer the smallest candidate with density >= dpr, else the largest available.
    candidates.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    for (url, density) in &candidates {
        if *density >= dpr * 0.99 {
            return Some(url.clone());
        }
    }
    candidates.last().map(|(url, _)| url.clone())
}

#[cfg(test)]
mod test {
    use style_dom::ElementState;

    use crate::{Attribute, BaseDocument, DocumentConfig, ElementData, NodeData, qual_name};

    #[test]
    fn mutator_remove_disabled() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let id = document.create_node(NodeData::Element(ElementData::new(
            qual_name!("button"),
            vec![Attribute {
                name: qual_name!("disabled"),
                value: "".into(),
            }],
        )));

        let node = document.get_node(id).unwrap();
        assert!(
            node.element_state.contains(ElementState::DISABLED),
            "form node is disabled"
        );
        assert!(
            !node.element_state.contains(ElementState::ENABLED),
            "form node is not enabled yet"
        );

        let mut mutator = document.mutate();
        mutator.clear_attribute(id, qual_name!("disabled"));
        drop(mutator);

        let node = document.get_node(id).unwrap();
        assert!(
            !node.element_state.contains(ElementState::DISABLED),
            "form node is no longer disabled"
        );
        assert!(
            node.element_state.contains(ElementState::ENABLED),
            "form node is enabled"
        );
    }

    #[test]
    fn mutator_set_disabled() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let id = document.create_node(NodeData::Element(ElementData::new(
            qual_name!("button"),
            vec![],
        )));

        let node = document.get_node(id).unwrap();
        assert!(
            !node.element_state.contains(ElementState::DISABLED),
            "form node is not disabled"
        );
        assert!(
            node.element_state.contains(ElementState::ENABLED),
            "form node is enabled"
        );

        let mut mutator = document.mutate();
        mutator.set_attribute(id, qual_name!("disabled"), "");
        drop(mutator);

        let node = document.get_node(id).unwrap();

        assert!(
            node.element_state.contains(ElementState::DISABLED),
            "form node is disabled"
        );
        assert!(
            !node.element_state.contains(ElementState::ENABLED),
            "form node is no longer enabled enabled"
        );
    }

    #[test]
    fn mutator_set_disabled_invalid_node() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let id = document.create_node(NodeData::Element(ElementData::new(qual_name!("a"), vec![])));

        let node = document.get_node(id).unwrap();
        assert!(
            !node.element_state.contains(ElementState::DISABLED),
            "form node is not disabled"
        );
        assert!(
            !node.element_state.contains(ElementState::ENABLED),
            "form node is enabled"
        );

        let mut mutator = document.mutate();
        mutator.set_attribute(id, qual_name!("disabled"), "");
        drop(mutator);

        let node = document.get_node(id).unwrap();
        assert!(
            !node.element_state.contains(ElementState::DISABLED),
            "form node is not disabled"
        );
        assert!(
            !node.element_state.contains(ElementState::ENABLED),
            "form node is enabled"
        );
    }
}
