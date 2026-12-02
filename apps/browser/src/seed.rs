//! The page's own body, for the DOM shim to start from.
//!
//! Page script used to see an empty document -- a lone `<div id="root">` --
//! so a server-rendered page's scripts found none of its elements, and a
//! `<canvas>` written in the HTML could not be drawn on. This parses the page
//! with html5ever and gives the shim its body as JSON (`__zippHostCall("seed")`),
//! `[bodyAttributes, children, headChildren, htmlAttributes, headAttributes]`,
//! where an element is `[tag, [name, value, ...], [children], ns?]` (`ns` "s"
//! for SVG, "m" for MathML), a comment is `[8, data]`, and text is a string.
//! Preserving comment nodes (`<!--$-->`, `<!--$?-->`, `<!--/$-->`) is critical
//! for Next.js / React 18+ streaming Suspense (`$RC`/`$RV`) and hydration.
//! The head is there for scripts that read it -- its `<meta>`s, a JSON
//! `<script>` of settings (GitHub's `#client-env`) -- and is never rendered
//! from the shim.
//!
//! Left out: `<noscript>` during normal page loads, since scripts run.

use std::borrow::Cow;
use std::cell::{Ref, RefCell};
use std::fmt::Write;

use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeBuilderOpts, TreeSink};
use html5ever::{Attribute, ParseOpts, QualName, local_name, ns};

#[derive(Clone)]
enum Kind {
    Document,
    Element { name: QualName, attrs: Vec<Attribute>, template: Option<usize> },
    Text(StrTendril),
    Comment(StrTendril),
    /// A processing instruction or a template's contents container.
    Other,
}

struct Node {
    kind: Kind,
    parent: Option<usize>,
    children: Vec<usize>,
}

/// An arena of nodes; a handle is an index into it, the document is 0.
struct Sink {
    nodes: RefCell<Vec<Node>>,
}

impl Sink {
    fn push(&self, kind: Kind) -> usize {
        let mut nodes = self.nodes.borrow_mut();
        nodes.push(Node { kind, parent: None, children: Vec::new() });
        nodes.len() - 1
    }
}

fn detach(nodes: &mut [Node], id: usize) {
    if let Some(parent) = nodes[id].parent.take() {
        nodes[parent].children.retain(|&c| c != id);
    }
}

/// Guard against pathological HTML nesting causing stack overflow.
const MAX_DEPTH: usize = 512;

fn clone_subtree(nodes: &mut Vec<Node>, id: usize, depth: usize) -> usize {
    let kind = nodes[id].kind.clone();
    nodes.push(Node { kind, parent: None, children: Vec::new() });
    let copy = nodes.len() - 1;
    if depth >= MAX_DEPTH {
        return copy;
    }
    for child in nodes[id].children.clone() {
        let c = clone_subtree(nodes, child, depth + 1);
        nodes[c].parent = Some(copy);
        nodes[copy].children.push(c);
    }
    copy
}

impl TreeSink for Sink {
    type Handle = usize;
    type Output = Self;
    type ElemName<'a>
        = Ref<'a, QualName>
    where
        Self: 'a;

    fn finish(self) -> Self {
        self
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> usize {
        0
    }

    fn elem_name<'a>(&'a self, target: &'a usize) -> Ref<'a, QualName> {
        Ref::map(self.nodes.borrow(), |nodes| match &nodes[*target].kind {
            Kind::Element { name, .. } => name,
            _ => panic!("elem_name called on a node which is not an element"),
        })
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> usize {
        let template = flags.template.then(|| self.push(Kind::Other));
        self.push(Kind::Element { name, attrs, template })
    }

    fn create_comment(&self, text: StrTendril) -> usize {
        self.push(Kind::Comment(text))
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> usize {
        self.push(Kind::Other)
    }

    fn append(&self, parent: &usize, child: NodeOrText<usize>) {
        let mut nodes = self.nodes.borrow_mut();
        match child {
            NodeOrText::AppendNode(c) => {
                detach(&mut nodes, c);
                nodes[c].parent = Some(*parent);
                nodes[*parent].children.push(c);
            }
            NodeOrText::AppendText(text) => {
                if let Some(&last) = nodes[*parent].children.last()
                    && let Kind::Text(t) = &mut nodes[last].kind
                {
                    t.push_tendril(&text);
                    return;
                }
                nodes.push(Node { kind: Kind::Text(text), parent: Some(*parent), children: Vec::new() });
                let id = nodes.len() - 1;
                nodes[*parent].children.push(id);
            }
        }
    }

    fn append_based_on_parent_node(&self, element: &usize, prev_element: &usize, child: NodeOrText<usize>) {
        let has_parent = self.nodes.borrow()[*element].parent.is_some();
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(&self, _name: StrTendril, _public_id: StrTendril, _system_id: StrTendril) {}

    fn get_template_contents(&self, target: &usize) -> usize {
        match &self.nodes.borrow()[*target].kind {
            Kind::Element { template: Some(contents), .. } => *contents,
            _ => panic!("get_template_contents called on a node which is not a template"),
        }
    }

    fn same_node(&self, x: &usize, y: &usize) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &usize, new_node: NodeOrText<usize>) {
        let mut nodes = self.nodes.borrow_mut();
        let Some(parent) = nodes[*sibling].parent else {
            return;
        };
        match new_node {
            NodeOrText::AppendNode(c) => {
                detach(&mut nodes, c);
                let at = nodes[parent].children.iter().position(|x| x == sibling).unwrap_or(0);
                nodes[c].parent = Some(parent);
                nodes[parent].children.insert(at, c);
            }
            NodeOrText::AppendText(text) => {
                let at = nodes[parent].children.iter().position(|x| x == sibling).unwrap_or(0);
                if at > 0 {
                    let prev = nodes[parent].children[at - 1];
                    if let Kind::Text(t) = &mut nodes[prev].kind {
                        t.push_tendril(&text);
                        return;
                    }
                }
                nodes.push(Node { kind: Kind::Text(text), parent: Some(parent), children: Vec::new() });
                let id = nodes.len() - 1;
                nodes[parent].children.insert(at, id);
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &usize, attrs: Vec<Attribute>) {
        if let Kind::Element { attrs: existing, .. } = &mut self.nodes.borrow_mut()[*target].kind {
            for attr in attrs {
                if !existing.iter().any(|e| e.name == attr.name) {
                    existing.push(attr);
                }
            }
        }
    }

    fn remove_from_parent(&self, target: &usize) {
        detach(&mut self.nodes.borrow_mut(), *target);
    }

    fn reparent_children(&self, node: &usize, new_parent: &usize) {
        let mut nodes = self.nodes.borrow_mut();
        let children = std::mem::take(&mut nodes[*node].children);
        for &c in &children {
            nodes[c].parent = Some(*new_parent);
        }
        nodes[*new_parent].children.extend(children);
    }

    fn clone_subtree(&self, node: &usize) -> usize {
        clone_subtree(&mut self.nodes.borrow_mut(), *node, 0)
    }
}

/// The page's body as the shim's seed (see the module docs), or `None` when
/// the page has no body.
pub(crate) fn body_json(html: &str) -> Option<String> {
    parse_html_json_inner(html, false)
}

/// Full HTML5 document parse for `DOMParser.prototype.parseFromString(html, "text/html")`,
/// preserving `#root` children and `<noscript>` elements.
pub(crate) fn parse_html_json(html: &str) -> Option<String> {
    parse_html_json_inner(html, true)
}

fn parse_html_json_inner(html: &str, keep_all: bool) -> Option<String> {
    let mut init_nodes = Vec::with_capacity((html.len() / 40).clamp(16, 16_384));
    init_nodes.push(Node { kind: Kind::Document, parent: None, children: Vec::new() });
    let sink = Sink { nodes: RefCell::new(init_nodes) };
    let opts = ParseOpts {
        tree_builder: TreeBuilderOpts { scripting_enabled: !keep_all, drop_doctype: true, ..Default::default() },
        ..Default::default()
    };
    let nodes = html5ever::parse_document(sink, opts).one(html).nodes.into_inner();
    let is = |id: usize, tag: &html5ever::LocalName| matches!(&nodes[id].kind, Kind::Element { name, .. } if name.ns == ns!(html) && name.local == *tag);
    let html_el = *nodes[0].children.iter().find(|&&c| is(c, &local_name!("html")))?;
    let body = *nodes[html_el].children.iter().find(|&&c| is(c, &local_name!("body")))?;
    let mut out = String::with_capacity(html.len() / 2);
    out.push('[');
    if let Kind::Element { attrs, .. } = &nodes[body].kind {
        write_attrs(&mut out, attrs);
    }
    out.push(',');
    write_children(&mut out, &nodes, body, keep_all, 0);
    out.push(',');
    let head_node = nodes[html_el].children.iter().find(|&&c| is(c, &local_name!("head"))).copied();
    match head_node {
        Some(head) => write_children(&mut out, &nodes, head, keep_all, 0),
        None => out.push_str("[]"),
    }
    out.push(',');
    if let Kind::Element { attrs, .. } = &nodes[html_el].kind {
        write_attrs(&mut out, attrs);
    }
    out.push(',');
    match head_node.and_then(|head| match &nodes[head].kind {
        Kind::Element { attrs, .. } => Some(attrs),
        _ => None,
    }) {
        Some(attrs) => write_attrs(&mut out, attrs),
        None => out.push_str("[]"),
    }
    out.push(']');
    Some(out)
}

fn write_children(out: &mut String, nodes: &[Node], id: usize, keep_all: bool, depth: usize) {
    if depth >= MAX_DEPTH {
        out.push_str("[]");
        return;
    }
    out.push('[');
    let mut first = true;
    for &child in &nodes[id].children {
        let start = out.len();
        if !first {
            out.push(',');
        }
        if write_node(out, nodes, child, keep_all, depth + 1) {
            first = false;
        } else {
            out.truncate(start);
        }
    }
    out.push(']');
}

/// One node, or false (and nothing usable written) when it is left out.
fn write_node(out: &mut String, nodes: &[Node], id: usize, keep_all: bool, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    match &nodes[id].kind {
        Kind::Text(text) => {
            write_str(out, text);
            true
        }
        Kind::Comment(text) => {
            out.push_str("[8,");
            write_str(out, text);
            out.push(']');
            true
        }
        Kind::Element { name, attrs, template } => {
            if !keep_all && name.ns == ns!(html) && name.local == local_name!("noscript") {
                return false;
            }
            out.push('[');
            write_str(out, &name.local);
            out.push(',');
            write_attrs(out, attrs);
            out.push(',');
            write_children(out, nodes, template.unwrap_or(id), keep_all, depth);
            if name.ns == ns!(svg) {
                out.push_str(",\"s\"");
            } else if name.ns == ns!(mathml) {
                out.push_str(",\"m\"");
            }
            out.push(']');
            true
        }
        Kind::Document | Kind::Other => false,
    }
}

fn write_attrs(out: &mut String, attrs: &[Attribute]) {
    out.push('[');
    for (i, attr) in attrs.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        match &attr.name.prefix {
            Some(prefix) if !prefix.is_empty() => {
                write_str(out, &format!("{prefix}:{}", attr.name.local))
            }
            _ => write_str(out, &attr.name.local),
        }
        out.push(',');
        write_str(out, &attr.value);
    }
    out.push(']');
}

/// A JSON string, which is also a JS string literal: U+2028 and U+2029 are
/// escaped too. Copies unescaped runs in bulk slices instead of pushing char-by-char.
fn write_str(out: &mut String, s: &str) {
    out.push('"');
    let mut last = 0usize;
    for (idx, ch) in s.char_indices() {
        let esc = match ch {
            '"' => Some("\\\""),
            '\\' => Some("\\\\"),
            '\n' => Some("\\n"),
            '\r' => Some("\\r"),
            '\t' => Some("\\t"),
            c if (c as u32) < 0x20 || c == '\u{2028}' || c == '\u{2029}' => {
                if idx > last {
                    out.push_str(&s[last..idx]);
                }
                let _ = write!(out, "\\u{:04x}", c as u32);
                last = idx + ch.len_utf8();
                continue;
            }
            _ => None,
        };
        if let Some(rep) = esc {
            if idx > last {
                out.push_str(&s[last..idx]);
            }
            out.push_str(rep);
            last = idx + ch.len_utf8();
        }
    }
    if last < s.len() {
        out.push_str(&s[last..]);
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::body_json;

    #[test]
    fn seeds_the_body() {
        let json = body_json(
            "<!doctype html><html lang=en><head data-info=\"f:1\"><meta name=release content=1></head><body class=\"x\"><h1 id=a>Hi &amp; \"you\"</h1><!-- c -->\
             <canvas width=640></canvas><noscript>no</noscript><div id=root><p>ssr</p></div>\
             <svg viewBox=\"0 0 1 1\"><path d=\"M0\"/></svg></body></html>",
        )
        .unwrap();
        assert_eq!(
            json,
            "[[\"class\",\"x\"],[[\"h1\",[\"id\",\"a\"],[\"Hi & \\\"you\\\"\"]],[8,\" c \"],\
             [\"canvas\",[\"width\",\"640\"],[]],[\"div\",[\"id\",\"root\"],[[\"p\",[],[\"ssr\"]]]],\
             [\"svg\",[\"viewBox\",\"0 0 1 1\"],[[\"path\",[\"d\",\"M0\"],[],\"s\"]],\"s\"]],\
             [[\"meta\",[\"name\",\"release\",\"content\",\"1\"],[]]],[\"lang\",\"en\"],[\"data-info\",\"f:1\"]]"
        );
    }

    #[test]
    fn a_page_without_markup_still_has_a_body() {
        assert_eq!(body_json("").as_deref(), Some("[[],[],[],[],[]]"));
    }

    #[test]
    fn parse_html_json_preserves_root_children_and_noscript() {
        let json = super::parse_html_json(
            "<!doctype html><html><head><title>T</title></head><body><div id=root><p>ok</p></div><noscript>fb</noscript></body></html>",
        )
        .unwrap();
        assert!(json.contains("[\"div\",[\"id\",\"root\"],[[\"p\",[],[\"ok\"]]]]"), "{json}");
        assert!(json.contains("[\"noscript\",[],[\"fb\"]]"), "{json}");
        assert!(json.contains("[\"title\",[],[\"T\"]]"), "{json}");
    }

    #[test]
    fn empty_attr_prefix_does_not_emit_leading_colon() {
        let json = body_json(
            "<!doctype html><html><body><svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"><path d=\"M0 0\"/></svg></body></html>",
        )
        .unwrap();
        assert!(!json.contains("\":xmlns\""), "unexpected :xmlns in {json}");
        assert!(json.contains("\"xmlns\",\"http://www.w3.org/2000/svg\""), "{json}");
    }
}
