use std::ops::{Deref, DerefMut};

use super::DocumentHtmlParser;

use crate::{
    BaseDocument, DEFAULT_CSS, DocGuard, DocGuardMut, Document, DocumentConfig,
    EventDriver, EventHandler, NoopEventHandler,
};
use crate::traits_src::events::UiEvent;

pub struct HtmlDocument {
    inner: BaseDocument,
    /// Optional JS event handler. When set, DOM events are dispatched through
    /// this handler instead of the default [`NoopEventHandler`].
    event_handler: Option<Box<dyn EventHandler>>,
    /// Names of the `<html>` attributes the page's JS last put on the real
    /// document element, so one the page later drops can be removed without
    /// touching attributes that came from the original markup (`lang`).
    js_root_attrs: Vec<String>,
}

impl Deref for HtmlDocument {
    type Target = BaseDocument;
    fn deref(&self) -> &BaseDocument {
        &self.inner
    }
}
impl DerefMut for HtmlDocument {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}
impl From<HtmlDocument> for BaseDocument {
    fn from(doc: HtmlDocument) -> BaseDocument {
        doc.inner
    }
}
impl Document for HtmlDocument {
    fn inner(&self) -> DocGuard<'_> {
        DocGuard::Ref(&self.inner)
    }

    fn inner_mut(&mut self) -> DocGuardMut<'_> {
        DocGuardMut::Ref(&mut self.inner)
    }

    fn handle_ui_event(&mut self, event: UiEvent) {
        // Lay out a body the page just replaced before finding what the
        // pointer is over. A page that redraws every frame (a game) replaces
        // it between frames, and a button released in that gap was missed:
        // the click went to the page itself, which closed the menu it opened.
        // And find again what the pointer is over: the re-render forgot it,
        // and the next notches of a wheel turned over a scrolling box went to
        // the page instead.
        if std::mem::take(&mut self.inner.layout_stale) {
            let now = self.inner.animation_time;
            self.inner.resolve(now);
            if let Some((x, y)) = self.inner.last_pointer {
                self.inner.set_hover_to(x, y);
            }
        }
        if let Some(ref mut handler) = self.event_handler {
            let handler_ref: &mut dyn EventHandler = &mut **handler;
            let mut driver = EventDriver::new(&mut self.inner, handler_ref);
            driver.handle_ui_event(event);
        } else {
            let mut driver = EventDriver::new(&mut self.inner, NoopEventHandler);
            driver.handle_ui_event(event);
        }

        self.apply_pending_rerender();
    }

    fn animation_frame(&mut self) -> bool {
        if std::mem::take(&mut self.inner.layout_stale) {
            let now = self.inner.animation_time;
            self.inner.resolve(now);
        }
        let mut wants_more = false;
        let frame_start = std::time::Instant::now();
        let sub_frame_budget = std::time::Duration::from_millis(32);
        if let Some(handler) = self.event_handler.as_mut() {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                handler.animation_frame(&mut self.inner)
            }));
            if let Ok(more) = res {
                wants_more |= more;
            }
            self.apply_pending_rerender();
        }
        let sub_ids: Vec<usize> = self.inner.sub_document_nodes.iter().copied().collect();
        for id in sub_ids {
            if frame_start.elapsed() >= sub_frame_budget {
                wants_more = true;
                break;
            }
            let mut sub_locked = None;
            if let Some(sub_doc) = self.inner.get_node_mut(id).and_then(|n| n.subdoc_mut()) {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    sub_doc.animation_frame()
                }));
                if let Ok(more) = res {
                    wants_more |= more;
                }
                sub_locked = Some(sub_doc.inner().pointer_lock_node_id().is_some());
            }
            if let Some(is_locked) = sub_locked {
                if is_locked {
                    self.inner.set_pointer_lock(Some(id));
                } else if self.inner.pointer_lock_node_id() == Some(id) {
                    self.inner.set_pointer_lock(None);
                }
            }
        }
        wants_more
    }

    fn run_tasks(&mut self) -> Option<std::time::Instant> {
        if std::mem::take(&mut self.inner.layout_stale) {
            let now = self.inner.animation_time;
            self.inner.resolve(now);
        }
        let task_start = std::time::Instant::now();
        let sub_task_budget = std::time::Duration::from_millis(32);
        let mut next = None;
        if let Some(handler) = self.event_handler.as_mut() {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                handler.run_tasks(&mut self.inner)
            }));
            if let Ok(due) = res {
                next = due;
            }
            self.apply_pending_rerender();
        }
        let sub_ids: Vec<usize> = self.inner.sub_document_nodes.iter().copied().collect();
        for id in sub_ids {
            if task_start.elapsed() >= sub_task_budget {
                let yield_at = std::time::Instant::now() + std::time::Duration::from_millis(8);
                next = Some(next.map_or(yield_at, |n| n.min(yield_at)));
                break;
            }
            let mut sub_locked = None;
            if let Some(sub_doc) = self.inner.get_node_mut(id).and_then(|n| n.subdoc_mut()) {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    sub_doc.run_tasks()
                }));
                if let Ok(Some(due)) = res {
                    next = Some(next.map_or(due, |n| n.min(due)));
                }
                sub_locked = Some(sub_doc.inner().pointer_lock_node_id().is_some());
            }
            if let Some(is_locked) = sub_locked {
                if is_locked {
                    self.inner.set_pointer_lock(Some(id));
                } else if self.inner.pointer_lock_node_id() == Some(id) {
                    self.inner.set_pointer_lock(None);
                }
            }
        }
        next
    }

    fn poll(&mut self, _task_context: Option<std::task::Context>) -> bool {
        // Only signal a redraw when resource messages actually arrived.
        // Returning `pending_images.len() > 0` previously caused the shell to
        // re-layout and repaint on every single window event (including every
        // WM_MOVE drag tick) whenever any image remained in-flight or failed.
        let mut changed = self.inner.handle_messages();
        let sub_ids: Vec<usize> = self.inner.sub_document_nodes.iter().copied().collect();
        for id in sub_ids {
            if let Some(sub_doc) = self.inner.get_node_mut(id).and_then(|n| n.subdoc_mut()) {
                changed |= sub_doc.poll(None);
            }
        }
        changed
    }
}

impl HtmlDocument {
    /// Apply a re-render the event handler produced: the page's script changed
    /// the DOM (in an event handler, or an animation frame).
    fn apply_pending_rerender(&mut self) {
        // Check if the event handler produced new HTML (e.g. React state update)
        if let Some(ref mut handler) = self.event_handler {
            if let Some(html) = handler.take_pending_rerender() {
                eprintln!("[RERENDER] Updating body ({} bytes)", html.len());
                // Update only the body content, preserving <head> stylesheets.
                // Find the <body> element in the DOM root's `children` (not `layout_children`,
                // which may be empty before initial resolve or when `<body>` is `display: contents`).
                let body_id = self.inner.try_root_element().and_then(|root| {
                    root.children.iter().copied().find(|&child_id| {
                        self.inner
                            .get_node(child_id)
                            .and_then(|n| n.element_data())
                            .is_some_and(|el| el.name.local.as_ref() == "body")
                    })
                });
                // The page's <html> attributes (its theme) must track the
                // re-render too. A body-only swap left whatever the initial load
                // put there in place forever, so dark mode could be turned on and
                // never off — the `.dark` on the document element outlived the
                // state that produced it. A theme kept in an attribute
                // (`data-theme`) could not change at all.
                if let Some(attrs) = handler.document_element_attributes() {
                    sync_root_attrs(&mut self.inner, &mut self.js_root_attrs, attrs);
                }
                if let Some(body_id) = body_id {
                    replace_children(&mut self.inner, body_id, &html);
                    // Every node id the handler cached is stale now — the body's
                    // whole subtree was dropped and re-parsed. Let it rebuild
                    // before the next event arrives, or only the FIRST
                    // interaction on a page ever works.
                    handler.document_rerendered(&mut self.inner);
                    self.inner.shell_provider.request_redraw();
                    self.inner.layout_stale = true;
                }
            }
            // Changes made since (the handler drops those made before a
            // body it gives), applied after it.
            let patches = handler.take_pending_patches();
            if patches.is_empty() {
                return;
            }
            if apply_patches(&mut self.inner, &mut self.js_root_attrs, patches) {
                // Nodes were re-made: the ids the handler cached are stale.
                handler.document_rerendered(&mut self.inner);
            }
            self.inner.shell_provider.request_redraw();
            self.inner.layout_stale = true;
        }
    }
}

/// Sync `<html>` (`document.documentElement`) attributes from JS to `BaseDocument`
/// in place: sets changed attributes and clears removed ones (including those
/// present from initial HTML load, such as `data-theme` set by an inline script).
fn sync_root_attrs(
    doc: &mut BaseDocument,
    js_root_attrs: &mut Vec<String>,
    attrs: Vec<(String, String)>,
) {
    let Some(root_id) = doc.try_root_element().map(|r| r.id) else {
        return;
    };
    let qual = |name: &str| {
        markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::LocalName::from(name))
    };
    let current: Vec<(markup5ever::QualName, String, String)> = doc
        .nodes
        .get(root_id)
        .and_then(|n| n.attrs())
        .map(|list| {
            list.iter()
                .map(|a| (a.name.clone(), a.name.local.to_string(), a.value.clone()))
                .collect()
        })
        .unwrap_or_default();
    let mut mutator = crate::DocumentMutator::new(doc);
    for (qname, name, _) in &current {
        if name == "style" || name == "data-flid" {
            continue;
        }
        if !attrs.iter().any(|(n, _)| n == name) {
            mutator.clear_attribute(root_id, qname.clone());
        }
    }
    for stale in js_root_attrs.iter() {
        if stale == "style" || stale == "data-flid" {
            continue;
        }
        if !attrs.iter().any(|(n, _)| n == stale) {
            let qname = current
                .iter()
                .find(|(_, n, _)| n == stale)
                .map(|(q, _, _)| q.clone())
                .unwrap_or_else(|| qual(stale));
            mutator.clear_attribute(root_id, qname);
        }
    }
    for (name, value) in &attrs {
        if !current.iter().any(|(_, n, v)| n == name && v == value) {
            let qname = current
                .iter()
                .find(|(_, n, _)| n == name)
                .map(|(q, _, _)| q.clone())
                .unwrap_or_else(|| qual(name));
            mutator.set_attribute(root_id, qname, value);
        }
    }
    drop(mutator);
    *js_root_attrs = attrs.into_iter().map(|(name, _)| name).collect();
}

/// Apply a handler's patches in place; whether any element's children were
/// re-made (and with them node ids).
fn apply_patches(
    doc: &mut BaseDocument,
    js_root_attrs: &mut Vec<String>,
    patches: Vec<crate::DomPatch>,
) -> bool {
    let qual = |name: &str| markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::LocalName::from(name));
    let mut remade = false;
    for patch in patches {
        match patch {
            crate::DomPatch::Attributes { flid, attrs } => {
                let Some(&node_id) = doc.flid_to_node.get(&flid) else {
                    continue;
                };
                let Some(current) = doc.nodes.get(node_id).and_then(|n| n.attrs()) else {
                    continue;
                };
                let current: Vec<(markup5ever::QualName, String, String)> = current
                    .iter()
                    .map(|a| (a.name.clone(), a.name.local.to_string(), a.value.clone()))
                    .collect();
                // A text field's value that its editor already shows (what
                // was just typed into it) is only noted: setting it would put
                // the editor's text again, and the caret at its end.
                let typed = doc.nodes[node_id]
                    .element_data()
                    .and_then(|e| e.text_input_data())
                    .map(|t| t.editor.raw_text().to_string());
                let mut noted = false;
                let attrs: Vec<(String, String)> = attrs
                    .into_iter()
                    .filter(|(name, value)| {
                        if name != "value" || typed.as_deref() != Some(value.as_str()) {
                            return true;
                        }
                        if let Some(el) = doc.nodes[node_id].element_data_mut() {
                            let qname = current
                                .iter()
                                .find(|(_, n, _)| n == name)
                                .map(|(q, _, _)| q.clone())
                                .unwrap_or_else(|| qual(name));
                            el.attrs.set(qname, value);
                        }
                        noted = true;
                        false
                    })
                    .collect();
                let mut mutator = crate::DocumentMutator::new(doc);
                for (qname, name, _) in &current {
                    if !(attrs.iter().any(|(n, _)| n == name) || (noted && name == "value")) {
                        mutator.clear_attribute(node_id, qname.clone());
                    }
                }
                for (name, value) in &attrs {
                    if !current.iter().any(|(_, n, v)| n == name && v == value) {
                        let qname = current
                            .iter()
                            .find(|(_, n, _)| n == name)
                            .map(|(q, _, _)| q.clone())
                            .unwrap_or_else(|| qual(name));
                        mutator.set_attribute(node_id, qname, value);
                    }
                }
            }
            crate::DomPatch::Children { flid, html } => {
                let Some(&node_id) = doc.flid_to_node.get(&flid) else {
                    continue;
                };
                replace_children(doc, node_id, &html);
                remade = true;
            }
            crate::DomPatch::Text { flid, text } => {
                let Some(&node_id) = doc.flid_to_node.get(&flid) else {
                    continue;
                };
                let existing_children = doc
                    .nodes
                    .get(node_id)
                    .map(|n| n.children.clone())
                    .unwrap_or_default();
                let single_text_id = if existing_children.len() == 1
                    && doc
                        .nodes
                        .get(existing_children[0])
                        .is_some_and(|c| c.is_text_node())
                {
                    Some(existing_children[0])
                } else {
                    None
                };
                let all_non_element = existing_children
                    .iter()
                    .all(|&cid| doc.nodes.get(cid).is_some_and(|c| !c.is_element()));
                if let Some(tid) = single_text_id {
                    let mut mutator = crate::DocumentMutator::new(doc);
                    if text.is_empty() {
                        mutator.remove_and_drop_node(tid);
                    } else {
                        mutator.set_text_in_place(tid, &text);
                    }
                } else if existing_children.is_empty() {
                    if !text.is_empty() {
                        let mut mutator = crate::DocumentMutator::new(doc);
                        let tid = mutator.create_text_node(&text);
                        mutator.append_children(node_id, &[tid]);
                    }
                } else if all_non_element {
                    let mut mutator = crate::DocumentMutator::new(doc);
                    mutator.remove_and_drop_all_children(node_id);
                    if !text.is_empty() {
                        let tid = mutator.create_text_node(&text);
                        mutator.append_children(node_id, &[tid]);
                    }
                } else {
                    let mut mutator = crate::DocumentMutator::new(doc);
                    mutator.remove_and_drop_all_children(node_id);
                    if !text.is_empty() {
                        let tid = mutator.create_text_node(&text);
                        mutator.append_children(node_id, &[tid]);
                    }
                    remade = true;
                }
            }
            crate::DomPatch::RootAttributes { attrs } => {
                sync_root_attrs(doc, js_root_attrs, attrs);
            }
        }
    }
    remade
}

/// Replace an element's children with those of `html`, keeping what the
/// user had: the focused element (found again by its `data-flid` or id), a
/// text field's caret and selection, and how far each element was scrolled.
fn replace_children(doc: &mut BaseDocument, node_id: usize, html: &str) {
    // What has focus, by the script's number for it (or its
    // id, for the browser's own console line), to give focus
    // back once its node is rebuilt: a page that re-renders
    // every frame would otherwise lose it at once (a game's
    // canvas, reading the arrow keys).
    let is_replaced = |doc: &BaseDocument, id: usize| {
        let mut at = doc.get_node(id).and_then(|n| n.parent);
        while let Some(parent) = at {
            if parent == node_id {
                return true;
            }
            at = doc.get_node(parent).and_then(|n| n.parent);
        }
        false
    };
    let focused = doc
        .focus_node_id
        .filter(|&id| is_replaced(doc, id))
        .and_then(|id| doc.get_node(id))
        .and_then(|n| {
            let attr = |name: &str| n.attr(markup5ever::LocalName::from(name)).map(str::to_string);
            attr("data-flid")
                .map(|flid| format!("[data-flid=\"{flid}\"]"))
                .or_else(|| attr("id").map(|id| format!("[id=\"{id}\"]")))
        });
    let pointer_locked = doc
        .pointer_lock_node_id
        .filter(|&id| is_replaced(doc, id))
        .and_then(|id| doc.get_node(id))
        .and_then(|n| {
            let attr = |name: &str| n.attr(markup5ever::LocalName::from(name)).map(str::to_string);
            attr("data-flid")
                .map(|flid| format!("[data-flid=\"{flid}\"]"))
                .or_else(|| attr("id").map(|id| format!("[id=\"{id}\"]")))
        });
    let focused_editor = doc.focus_node_id.filter(|&id| is_replaced(doc, id)).and_then(|id| {
        let el = doc.nodes.get_mut(id)?.element_data_mut()?;
        el.text_input_data()?;
        match std::mem::take(&mut el.special_data) {
            crate::node::SpecialElementData::TextInput(editor) => Some(editor),
            other => {
                el.special_data = other;
                None
            }
        }
    });
    // Preserve mounted iframe sub-documents inside the replaced subtree whose
    // `src`/`srcdoc` did not change so embedded interactive apps keep their
    // live state across parent React/JS re-renders and partial DOM patches.
    let mounted_src_attr = markup5ever::LocalName::from("data-zipp-iframe-src");
    let mut saved_subdocs: Vec<(String, Option<String>, Box<dyn Document>)> = Vec::new();
    let replaced_subs: Vec<usize> = doc
        .sub_document_nodes
        .iter()
        .copied()
        .filter(|&sid| is_replaced(doc, sid))
        .collect();
    for sid in replaced_subs {
        doc.sub_document_nodes.remove(&sid);
        let key_and_mounted = doc.get_node(sid).and_then(|n| {
            let el = n.element_data()?;
            let key = el
                .attr(markup5ever::local_name!("srcdoc"))
                .or_else(|| el.attr(markup5ever::local_name!("src")))
                .map(str::to_string)?;
            let mounted = el.attr(mounted_src_attr.clone()).map(str::to_string);
            Some((key, mounted))
        });
        if let Some((key, mounted)) = key_and_mounted
            && let Some(el) = doc.get_node_mut(sid).and_then(|n| n.element_data_mut())
            && let crate::node::SpecialElementData::SubDocument(doc_box) =
                std::mem::replace(&mut el.special_data, crate::node::SpecialElementData::None)
        {
            saved_subdocs.push((key, mounted, doc_box));
        }
    }
    let flid_attr = markup5ever::LocalName::from("data-flid");
    // Only scan descendants of `node_id` (not the entire slab) for preserved scroll offsets.
    let mut scrolled: Vec<(String, crate::Point<f64>)> = Vec::new();
    {
        let mut stack: Vec<usize> = doc
            .get_node(node_id)
            .map(|n| n.children.clone())
            .unwrap_or_default();
        while let Some(cid) = stack.pop() {
            if let Some(n) = doc.get_node(cid) {
                if (n.scroll_offset.x != 0.0 || n.scroll_offset.y != 0.0)
                    && let Some(flid) = n.attr(flid_attr.clone())
                {
                    scrolled.push((flid.to_string(), n.scroll_offset));
                }
                stack.extend_from_slice(&n.children);
            }
        }
    }
    let mut mutator = crate::DocumentMutator::new(doc);
    mutator.set_inner_html(node_id, html);
    drop(mutator);
    if !saved_subdocs.is_empty()
        && let Ok(iframes) = doc.query_selector_all("iframe")
    {
        for iframe_id in iframes {
            if !is_replaced(doc, iframe_id) {
                continue;
            }
            let key = doc.get_node(iframe_id).and_then(|n| {
                let el = n.element_data()?;
                el.attr(markup5ever::local_name!("srcdoc"))
                    .or_else(|| el.attr(markup5ever::local_name!("src")))
                    .map(str::to_string)
            });
            if let Some(key) = key
                && let Some(pos) = saved_subdocs.iter().position(|(k, _, _)| k == &key)
            {
                let (_, mounted, doc_box) = saved_subdocs.remove(pos);
                if let Some(mounted_val) = mounted
                    && let Some(el_mut) = doc.get_node_mut(iframe_id).and_then(|n| n.element_data_mut())
                {
                    el_mut.attrs.set(
                        markup5ever::QualName::new(
                            None,
                            markup5ever::ns!(),
                            mounted_src_attr.clone(),
                        ),
                        &mounted_val,
                    );
                }
                doc.set_sub_document(iframe_id, doc_box);
            }
        }
    }
    if !scrolled.is_empty() {
        let mut by_flid: std::collections::HashMap<&str, crate::Point<f64>> =
            scrolled.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        let mut stack: Vec<usize> = doc
            .get_node(node_id)
            .map(|n| n.children.clone())
            .unwrap_or_default();
        while let Some(cid) = stack.pop() {
            if let Some(node) = doc.get_node_mut(cid) {
                if let Some(flid) = node.attr(flid_attr.clone())
                    && let Some(offset) = by_flid.remove(flid)
                {
                    node.scroll_offset = offset;
                    if by_flid.is_empty() {
                        break;
                    }
                }
                stack.extend_from_slice(&node.children);
            }
        }
    }
    // Note: `drop_node_ignoring_parent` already removes dropped nodes from
    // `animations.sets` and clears hover/focus/active/mousedown only when
    // those specific IDs are freed — preserving animations and drags on
    // untouched sibling subtrees.
    if let Some(selector) = pointer_locked {
        if let Ok(Some(node)) = doc.query_selector(&selector) {
            doc.set_pointer_lock(Some(node));
        } else {
            doc.set_pointer_lock(None);
            doc.shell_provider.set_pointer_lock(false);
        }
    }
    if let Some(selector) = focused
        && let Ok(Some(node)) = doc.query_selector(&selector)
    {
        // Restore the live editor BEFORE `set_focus_to` so `Node::focus()` sees
        // `text_input_data()` and enables IME + cursor area immediately.
        if let Some(editor) = focused_editor
            && doc.text_field_initial_text(node) == editor.editor.raw_text()
            && let Some(el) = doc.nodes[node].element_data_mut()
        {
            el.special_data = crate::node::SpecialElementData::TextInput(editor);
        }
        doc.set_focus_to(node);
    }
}

impl HtmlDocument {
    /// Parse HTML (or XHTML) into an [`HtmlDocument`]
    pub fn from_html(html: &str, mut config: DocumentConfig) -> Self {
        if let Some(ss) = &mut config.ua_stylesheets {
            if !ss.iter().any(|s| s == DEFAULT_CSS) {
                ss.push(String::from(DEFAULT_CSS));
            }
        }
        let mut doc = BaseDocument::new(config);
        let mut mutr = doc.mutate();
        DocumentHtmlParser::parse_into_mutator(&mut mutr, html);
        drop(mutr);
        HtmlDocument {
            inner: doc,
            event_handler: None,
            js_root_attrs: Vec::new(),
        }
    }

    /// Install a JS event handler that will be consulted for every DOM event.
    ///
    /// When set, [`handle_ui_event`](Document::handle_ui_event) dispatches
    /// through this handler instead of the default [`NoopEventHandler`].
    pub fn set_event_handler(&mut self, handler: Box<dyn EventHandler>) {
        self.event_handler = Some(handler);
    }

    /// Convert the [`HtmlDocument`] into it's inner [`BaseDocument`]
    pub fn into_inner(self) -> BaseDocument {
        self.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dom_patch_text_updates_in_place_without_remake() {
        let mut doc = HtmlDocument::from_html(
            r#"<!doctype html><html><body><strong style="display:block" data-flid="41">0 / 30</strong><p data-flid="40"><span data-flid="42">440 Hz</span></p><div data-flid="43"><b>old</b></div></body></html>"#,
            DocumentConfig::default(),
        );
        doc.inner.resolve(0.0);
        let strong_id = doc.inner.flid_to_node[&41];
        let p_id = doc.inner.flid_to_node[&40];
        let span_id = doc.inner.flid_to_node[&42];
        let orig_strong_text_id = doc.inner.nodes[strong_id].children[0];
        let orig_text_id = doc.inner.nodes[span_id].children[0];
        assert_eq!(
            doc.inner.nodes[strong_id]
                .element_data()
                .unwrap()
                .inline_layout_data
                .as_deref()
                .unwrap()
                .text,
            "0 / 30"
        );
        assert_eq!(
            doc.inner.nodes[p_id]
                .element_data()
                .unwrap()
                .inline_layout_data
                .as_deref()
                .unwrap()
                .text,
            "440 Hz"
        );

        let remade = apply_patches(
            &mut doc.inner,
            &mut doc.js_root_attrs,
            vec![
                crate::DomPatch::Text {
                    flid: 41,
                    text: "27 / 30".to_string(),
                },
                crate::DomPatch::Text {
                    flid: 42,
                    text: "528 Hz".to_string(),
                },
            ],
        );
        assert!(!remade, "single text update must NOT trigger full document_rerendered");
        assert_eq!(doc.inner.nodes[strong_id].children, vec![orig_strong_text_id]);
        assert_eq!(doc.inner.nodes[span_id].children, vec![orig_text_id]);
        assert_eq!(doc.inner.nodes[orig_strong_text_id].text_data().unwrap().content, "27 / 30");
        assert_eq!(doc.inner.nodes[orig_text_id].text_data().unwrap().content, "528 Hz");
        doc.inner.resolve(0.0);
        assert!(!doc.inner.is_layout_stale());
        // Parley inline layouts must actually rebuild for both block parents and
        // inline-span descendants (not stay frozen at the initial "0 / 30" / "440 Hz").
        assert_eq!(
            doc.inner.nodes[strong_id]
                .element_data()
                .unwrap()
                .inline_layout_data
                .as_deref()
                .unwrap()
                .text,
            "27 / 30"
        );
        assert_eq!(
            doc.inner.nodes[p_id]
                .element_data()
                .unwrap()
                .inline_layout_data
                .as_deref()
                .unwrap()
                .text,
            "528 Hz"
        );

        // Replacing element children with text must still report `remade = true`.
        let remade_el = apply_patches(
            &mut doc.inner,
            &mut doc.js_root_attrs,
            vec![crate::DomPatch::Text {
                flid: 43,
                text: "plain".to_string(),
            }],
        );
        assert!(remade_el, "dropping element children must signal remade = true");
        let div_id = doc.inner.flid_to_node[&43];
        assert_eq!(doc.inner.nodes[div_id].children.len(), 1);
        let tid = doc.inner.nodes[div_id].children[0];
        assert_eq!(doc.inner.nodes[tid].text_data().unwrap().content, "plain");
    }

    #[test]
    fn dom_patch_root_attributes_toggles_theme_in_place() {
        let cfg = DocumentConfig {
            viewport: Some(crate::shell::Viewport::new(800, 600, 1.0, crate::shell::ColorScheme::Dark)),
            ..Default::default()
        };
        let mut doc = HtmlDocument::from_html(
            r#"<!doctype html><html lang="en" data-theme="dark"><head><style>
                :root { --bg: rgb(247, 247, 242); }
                :root[data-theme="dark"] { --bg: rgb(9, 13, 24); }
                @media (prefers-color-scheme: dark) {
                    :root:not([data-theme="light"]) { --bg: rgb(9, 13, 24); }
                }
                body { background-color: var(--bg); }
            </style></head><body><div id="app">hi</div></body></html>"#,
            cfg,
        );
        doc.inner.resolve(0.0);
        let body_id = doc.inner.query_selector("body").unwrap().unwrap();
        let bg_rgb = |d: &BaseDocument| -> (u8, u8, u8) {
            let s = d.nodes[body_id].primary_styles().unwrap();
            let c = s.clone_background_color().resolve_to_absolute(&s.clone_color());
            let srgb = c.to_color_space(style::color::ColorSpace::Srgb);
            (
                (srgb.components.0 * 255.0).round() as u8,
                (srgb.components.1 * 255.0).round() as u8,
                (srgb.components.2 * 255.0).round() as u8,
            )
        };
        assert_eq!(bg_rgb(&doc.inner), (9, 13, 24), "starts in dark theme");

        // Switch to light mode via RootAttributes patch (no full body remake).
        let remade = apply_patches(
            &mut doc.inner,
            &mut doc.js_root_attrs,
            vec![crate::DomPatch::RootAttributes {
                attrs: vec![
                    ("class".to_string(), "".to_string()),
                    ("data-theme".to_string(), "light".to_string()),
                    ("lang".to_string(), "en".to_string()),
                ],
            }],
        );
        assert!(!remade);
        doc.inner.resolve(0.0);
        assert_eq!(bg_rgb(&doc.inner), (247, 247, 242), "light theme must override dark prefers-color-scheme");

        // Remove data-theme ("auto" mode) — even when data-theme was present on initial load.
        apply_patches(
            &mut doc.inner,
            &mut doc.js_root_attrs,
            vec![crate::DomPatch::RootAttributes {
                attrs: vec![
                    ("class".to_string(), "".to_string()),
                    ("lang".to_string(), "en".to_string()),
                ],
            }],
        );
        doc.inner.resolve(0.0);
        assert_eq!(bg_rgb(&doc.inner), (9, 13, 24), "auto mode in dark ColorScheme returns to dark");
        let root = doc.inner.root_element();
        assert!(root.attr(markup5ever::LocalName::from("data-theme")).is_none());
    }
}
