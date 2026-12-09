//! Core DOM node representation and tree structure.

use bitflags::bitflags;
use crate::traits_src::events::{
    PointerEvent, PointerId, DomEventData, HitResult, PointerCoords,
};
use crate::traits_src::shell::ShellProvider;
use html_escape::{encode_quoted_attribute_to_string, encode_text_to_string};
use keyboard_types::Modifiers;
use kurbo::Affine;
use markup5ever::{LocalName, local_name};
use parley::{BreakReason, Cluster, ClusterSide};
use selectors::matching::ElementSelectorFlags;
use slab::Slab;
use std::cell::RefCell;
use std::fmt::Write;
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use style::Atom;
use style::invalidation::element::restyle_hints::RestyleHint;
use style::properties::ComputedValues;
use style::properties::generated::longhands::position::computed_value::T as Position;
use style::selector_parser::{PseudoElement, RestyleDamage};
use style::servo_arc::Arc as ServoArc;
use style::shared_lock::SharedRwLock;
use style::stylesheets::UrlExtraData;
use style::values::computed::CSSPixelLength;
use style::values::computed::Display as StyloDisplay;
use style::values::specified::box_::{DisplayInside, DisplayOutside};
use style_dom::ElementState;
use style_traits::values::ToCss;
use taffy::{
    Cache,
    prelude::{Layout, Style},
};

use crate::Document;
use crate::layout::damage::HoistedPaintChildren;

use super::stylo_data::StyloData;
use super::{Attribute, ElementData};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayOuter {
    Block,
    Inline,
    None,
}

bitflags! {
    #[derive(Clone, Copy, PartialEq)]
    pub struct NodeFlags: u32 {
        /// Whether the node is the root node of an Inline Formatting Context
        const IS_INLINE_ROOT = 0b00000001;
        /// Whether the node is the root node of an Table formatting context
        const IS_TABLE_ROOT = 0b00000010;
        /// Whether the node is "in the document" (~= has a parent and isn't a template node)
        const IS_IN_DOCUMENT = 0b00000100;
        /// Whether this node is a `<template>` or lives inside a `<template>` subtree
        const IS_IN_TEMPLATE = 0b00001000;
        /// Whether this node currently has active entries in `animations.sets`
        const HAS_ANIMATIONS = 0b00010000;
        /// Whether `node.style` has been initialized from Stylo at least once
        const HAS_TAFFY_STYLE = 0b00100000;
    }
}

impl NodeFlags {
    #[inline(always)]
    pub fn is_inline_root(&self) -> bool {
        self.contains(Self::IS_INLINE_ROOT)
    }

    #[inline(always)]
    pub fn is_table_root(&self) -> bool {
        self.contains(Self::IS_TABLE_ROOT)
    }

    #[inline(always)]
    pub fn is_in_document(&self) -> bool {
        self.contains(Self::IS_IN_DOCUMENT)
    }

    #[inline(always)]
    pub fn is_in_template(&self) -> bool {
        self.contains(Self::IS_IN_TEMPLATE)
    }

    #[inline(always)]
    pub fn has_animations(&self) -> bool {
        self.contains(Self::HAS_ANIMATIONS)
    }

    #[inline(always)]
    pub fn has_taffy_style(&self) -> bool {
        self.contains(Self::HAS_TAFFY_STYLE)
    }

    #[inline(always)]
    pub fn reset_construction_flags(&mut self) {
        self.remove(Self::IS_INLINE_ROOT);
        self.remove(Self::IS_TABLE_ROOT);
    }
}

/// Lock-free `Option<usize>` stored in an [`AtomicUsize`] (`usize::MAX` = `None`).
///
/// Safe for concurrent access from Rayon workers during parallel layout construction
/// while keeping the ergonomic `.get()` / `.set()` API.
#[derive(Debug)]
pub struct AtomicOptionUsize(AtomicUsize);

impl AtomicOptionUsize {
    #[inline]
    pub const fn new(val: Option<usize>) -> Self {
        Self(AtomicUsize::new(match val {
            Some(v) => v,
            None => usize::MAX,
        }))
    }

    #[inline]
    pub fn get(&self) -> Option<usize> {
        let v = self.0.load(Ordering::Relaxed);
        if v == usize::MAX { None } else { Some(v) }
    }

    #[inline]
    pub fn set(&self, val: Option<usize>) {
        debug_assert_ne!(val, Some(usize::MAX));
        self.0.store(val.unwrap_or(usize::MAX), Ordering::Relaxed);
    }
}

/// Lock-free bitmask wrapper around [`ElementSelectorFlags`] backed by [`AtomicUsize`].
///
/// Eliminates data-race UB when Stylo's parallel Rayon traversal updates sibling
/// parents' selector flags simultaneously.
#[derive(Debug)]
pub struct AtomicSelectorFlags(AtomicUsize);

impl AtomicSelectorFlags {
    #[inline]
    pub const fn empty() -> Self {
        Self(AtomicUsize::new(0))
    }

    #[inline]
    pub fn get(&self) -> ElementSelectorFlags {
        ElementSelectorFlags::from_bits_retain(self.0.load(Ordering::Relaxed))
    }

    #[inline]
    pub fn insert(&self, flags: ElementSelectorFlags) {
        self.0.fetch_or(flags.bits(), Ordering::Relaxed);
    }
}

pub struct Node {
    // The actual tree we belong to. This is unsafe!!
    tree: *mut Slab<Node>,

    /// Our Id
    pub id: usize,
    /// Our parent's ID
    pub parent: Option<usize>,
    /// Self-healing O(1) hint for this node's index in `parent.children`.
    pub(crate) child_idx_hint: AtomicUsize,
    // What are our children?
    pub children: Vec<usize>,
    /// Our parent in the layout hierachy: a separate list that includes anonymous collections of inline elements
    pub layout_parent: AtomicOptionUsize,
    /// A separate child list that includes anonymous collections of inline elements
    pub layout_children: RefCell<Option<Vec<usize>>>,
    /// The same as layout_children, but sorted by z-index
    pub paint_children: RefCell<Option<Vec<usize>>>,
    pub stacking_context: Option<Box<HoistedPaintChildren>>,

    // Flags
    pub flags: NodeFlags,

    /// Node type (Element, TextNode, etc) specific data
    pub data: NodeData,

    // This little bundle of joy is our style data from stylo and a lock guard that allows access to it
    // TODO: See if guard can be hoisted to a higher level
    pub stylo_element_data: StyloData,
    pub selector_flags: AtomicSelectorFlags,
    pub guard: SharedRwLock,
    pub element_state: ElementState,
    pub has_snapshot: bool,
    pub snapshot_handled: AtomicBool,
    /// Whether any descendant of this node needs restyling.
    /// Used by Stylo's incremental style traversal to skip unchanged subtrees.
    pub dirty_descendants: AtomicBool,

    // Pseudo element nodes
    pub before: Option<usize>,
    pub after: Option<usize>,

    // Taffy layout data:
    pub style: Style<Atom>,
    /// Keeps the `ComputedValues` alive for as long as `self.style` may hold
    /// raw `CompactLength::calc` pointers into its `CalcLengthPercentage` nodes
    /// (e.g. across paint-only restyles in incremental mode where `self.style`
    /// is intentionally reused without rebuilding).
    pub taffy_style_owner: Option<ServoArc<ComputedValues>>,
    pub display_constructed_as: StyloDisplay,
    pub cache: Cache,
    /// The cached final layout no longer matches the layouts of this node's
    /// children: a measurement since then laid them out again (see
    /// `cache_get` in the layout module).
    pub(crate) final_layout_stale: bool,
    pub unrounded_layout: Layout,
    pub final_layout: Layout,
    pub scroll_offset: crate::Point<f64>,

    pub transform: Option<Affine>,

    /// For a size container (`container-type: size | inline-size`), its
    /// content box from the last layout, in CSS px -- what `@container`
    /// queries and `cq*` lengths in its subtree resolve against. Only the
    /// width for an inline-size container; `None` for any other element, and
    /// before the first layout (they then fall back to the viewport).
    pub(crate) query_container_size: (Option<f32>, Option<f32>),
}

unsafe impl Send for Node {}
unsafe impl Sync for Node {}

/// Convert any Stylo `AbsoluteColor` (including CSS Color 4 `color-mix()`,
/// `oklab()`, `oklch()`, `color(srgb ...)`) into SVG 1.1-compatible `rgb(...)`
/// or `rgba(...)` syntax so `usvg` parses it cleanly instead of dropping it.
pub(crate) fn color_to_svg_rgb(color: &style::color::AbsoluteColor) -> String {
    let [r, g, b, a] = *color
        .to_color_space(style::color::ColorSpace::Srgb)
        .raw_components();
    let r = (r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (b.clamp(0.0, 1.0) * 255.0).round() as u8;
    let a = a.clamp(0.0, 1.0);
    if a >= 0.999 {
        format!("rgb({r}, {g}, {b})")
    } else {
        format!("rgba({r}, {g}, {b}, {a:.3})")
    }
}

/// Normalize CSS Color 4 `color(srgb r g b [/ a])` strings inside SVG attributes
/// into `rgb(...)` / `rgba(...)` for `usvg`.
fn normalize_svg_color_func(val: &str) -> Option<String> {
    let rest = val.trim().strip_prefix("color(srgb ")?.strip_suffix(')')?;
    let (rgb_part, alpha_part) = match rest.split_once('/') {
        Some((c, a)) => (c.trim(), Some(a.trim())),
        None => (rest.trim(), None),
    };
    let mut parts = rgb_part.split_whitespace();
    let r: f32 = parts.next()?.parse().ok()?;
    let g: f32 = parts.next()?.parse().ok()?;
    let b: f32 = parts.next()?.parse().ok()?;
    let r = (r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (b.clamp(0.0, 1.0) * 255.0).round() as u8;
    if let Some(a_str) = alpha_part {
        let a: f32 = if let Some(pct) = a_str.strip_suffix('%') {
            pct.parse::<f32>().ok()? / 100.0
        } else {
            a_str.parse().ok()?
        };
        let a = a.clamp(0.0, 1.0);
        if a < 0.999 {
            return Some(format!("rgba({r}, {g}, {b}, {a:.3})"));
        }
    }
    Some(format!("rgb({r}, {g}, {b})"))
}

impl Node {
    pub(crate) fn new(
        tree: *mut Slab<Node>,
        id: usize,
        guard: SharedRwLock,
        data: NodeData,
    ) -> Self {
        // The element state needs to be modified if the element is disabled
        let state = match &data {
            NodeData::Element(data) => {
                let mut state = ElementState::empty();
                if !data.name.local.contains('-')
                    || !data.has_attr(markup5ever::LocalName::from("data-zipp-undefined"))
                {
                    state.insert(ElementState::DEFINED);
                }
                if data.can_be_disabled() {
                    state.insert(match data.has_attr(local_name!("disabled")) {
                        true => ElementState::DISABLED,
                        false => ElementState::ENABLED,
                    })
                }

                state
            }
            _ => ElementState::empty(),
        };

        Self {
            tree,

            id,
            parent: None,
            child_idx_hint: AtomicUsize::new(0),
            children: vec![],
            layout_parent: AtomicOptionUsize::new(None),
            layout_children: RefCell::new(None),
            paint_children: RefCell::new(None),
            stacking_context: None,

            flags: NodeFlags::empty(),
            data,

            stylo_element_data: Default::default(),
            selector_flags: AtomicSelectorFlags::empty(),
            guard,
            element_state: state,

            before: None,
            after: None,

            style: Default::default(),
            taffy_style_owner: None,
            has_snapshot: false,
            snapshot_handled: AtomicBool::new(false),
            dirty_descendants: AtomicBool::new(true),
            display_constructed_as: StyloDisplay::Block,
            cache: Cache::new(),
            final_layout_stale: false,
            unrounded_layout: Layout::new(),
            final_layout: Layout::new(),
            scroll_offset: crate::Point::ZERO,

            transform: None,

            query_container_size: (None, None),
        }
    }

    pub fn pe_by_index(&self, index: usize) -> Option<usize> {
        match index {
            0 => self.after,
            1 => self.before,
            _ => panic!("Invalid pseudo element index"),
        }
    }

    pub fn set_pe_by_index(&mut self, index: usize, value: Option<usize>) {
        match index {
            0 => self.after = value,
            1 => self.before = value,
            _ => panic!("Invalid pseudo element index"),
        }
    }

    pub(crate) fn display_style(&self) -> Option<StyloDisplay> {
        Some(self.primary_styles().as_ref()?.clone_display())
    }

    pub fn is_or_contains_block(&self) -> bool {
        let style = self.primary_styles();
        let style = style.as_ref();

        // Ignore out-of-flow items
        let position = style
            .map(|s| s.clone_position())
            .unwrap_or(Position::Relative);
        let is_in_flow = matches!(
            position,
            Position::Static | Position::Relative | Position::Sticky
        );
        if !is_in_flow {
            return false;
        }
        let display = style
            .map(|s| s.clone_display())
            .unwrap_or(StyloDisplay::inline());
        match display.outside() {
            DisplayOutside::None => false,
            DisplayOutside::Block => true,
            _ => {
                if display.inside() == DisplayInside::Flow {
                    self.children
                        .iter()
                        .copied()
                        .any(|child_id| self.tree()[child_id].is_or_contains_block())
                } else {
                    false
                }
            }
        }
    }

    pub fn is_whitespace_node(&self) -> bool {
        match &self.data {
            NodeData::Text(data) => data.content.chars().all(|c| c.is_ascii_whitespace()),
            _ => false,
        }
    }

    pub fn is_focussable(&self) -> bool {
        self.data
            .downcast_element()
            .map(|el| el.is_focussable)
            .unwrap_or(false)
    }

    pub fn set_restyle_hint(&mut self, hint: RestyleHint) {
        if let Some(mut element_data) = self.stylo_element_data.get_mut() {
            element_data.hint.insert(hint);
        }
        // Mark all ancestors as having dirty descendants so the style traversal
        // will visit this node's subtree
        self.mark_ancestors_dirty();
    }

    /// Returns whether this node has any descendants that need restyling.
    pub fn has_dirty_descendants(&self) -> bool {
        self.dirty_descendants.load(Ordering::Relaxed)
    }

    /// Sets the dirty_descendants flag on this node.
    pub fn set_dirty_descendants(&self) {
        self.dirty_descendants.store(true, Ordering::Relaxed);
    }

    /// Clears the dirty_descendants flag on this node.
    pub fn unset_dirty_descendants(&self) {
        self.dirty_descendants.store(false, Ordering::Relaxed);
    }

    /// Set appropriate damage for Stylo when an element's style attribute is updated
    pub(crate) fn mark_style_attr_updated(&mut self) {
        if let Some(mut data) = self.stylo_element_data.get_mut() {
            data.hint |= RestyleHint::RESTYLE_STYLE_ATTRIBUTE;
        }
        self.set_dirty_descendants();
        self.mark_ancestors_dirty();
    }

    /// Marks all ancestors of this node as having dirty descendants.
    /// This propagates the dirty flag up the tree so that the style traversal
    /// knows to visit the subtree containing this node.
    pub fn mark_ancestors_dirty(&self) {
        let mut current_id = self.parent;
        while let Some(parent_id) = current_id {
            let parent = &self.tree()[parent_id];
            // If this ancestor already has dirty_descendants set, we can stop
            // because all further ancestors must also have it set
            if parent.dirty_descendants.swap(true, Ordering::Relaxed) {
                break;
            }
            current_id = parent.parent;
        }
    }

    // pub fn damage_mut(&mut self) -> Option<&mut RestyleDamage> {
    //     self.stylo_element_data
    //         .get_mut()
    //         .map(|mut data: ElementDataMut<'a>| &'a mut data.damage)
    // }

    pub fn damage(&self) -> Option<RestyleDamage> {
        self.stylo_element_data.get().map(|data| data.damage)
    }

    pub fn set_damage(&mut self, damage: RestyleDamage) {
        if let Some(mut data) = self.stylo_element_data.get_mut() {
            data.damage = damage;
        }
    }

    pub fn insert_damage(&mut self, damage: RestyleDamage) {
        if let Some(mut data) = self.stylo_element_data.get_mut() {
            data.damage |= damage;
        }
    }

    pub fn remove_damage(&mut self, damage: RestyleDamage) {
        if let Some(mut data) = self.stylo_element_data.get_mut() {
            data.damage.remove(damage);
        }
    }

    pub fn clear_damage_mut(&mut self) {
        if let Some(mut data) = self.stylo_element_data.get_mut() {
            data.damage = RestyleDamage::empty();
        }
    }

    pub fn hover(&mut self) {
        self.element_state.insert(ElementState::HOVER);
        self.mark_ancestors_dirty();
    }

    pub fn unhover(&mut self) {
        self.element_state.remove(ElementState::HOVER);
        self.mark_ancestors_dirty();
    }

    pub fn is_hovered(&self) -> bool {
        self.element_state.contains(ElementState::HOVER)
    }

    pub fn focus(&mut self, shell_provider: Arc<dyn ShellProvider>) {
        self.element_state
            .insert(ElementState::FOCUS | ElementState::FOCUSRING);
        self.mark_ancestors_dirty();

        // If focussing a text input, enable IME and set IME area
        if self
            .element_data()
            .and_then(|elem| elem.text_input_data())
            .is_some()
        {
            shell_provider.set_ime_enabled(true);
            let mut pos = self.absolute_position(0.0, 0.0);
            pos.x += self.final_layout.content_box_x();
            pos.y += self.final_layout.content_box_y();
            let width = self.final_layout.content_box_width();
            let height = self.final_layout.content_box_height();
            shell_provider.set_ime_cursor_area(pos.x, pos.y, width, height);
        }
    }

    pub fn blur(&mut self, shell_provider: Arc<dyn ShellProvider>) {
        self.element_state
            .remove(ElementState::FOCUS | ElementState::FOCUSRING);
        self.mark_ancestors_dirty();

        // If blurring a text input, disable IME
        if self
            .element_data()
            .and_then(|elem| elem.text_input_data())
            .is_some()
        {
            shell_provider.set_ime_enabled(false);
        }
    }

    pub fn is_focussed(&self) -> bool {
        self.element_state.contains(ElementState::FOCUS)
    }

    pub fn focus_within(&mut self) {
        self.element_state.insert(ElementState::FOCUS_WITHIN);
        self.mark_ancestors_dirty();
    }

    pub fn unfocus_within(&mut self) {
        self.element_state.remove(ElementState::FOCUS_WITHIN);
        self.mark_ancestors_dirty();
    }

    pub fn active(&mut self) {
        self.element_state.insert(ElementState::ACTIVE);
        self.mark_ancestors_dirty();
    }

    pub fn unactive(&mut self) {
        self.element_state.remove(ElementState::ACTIVE);
        self.mark_ancestors_dirty();
    }

    pub fn is_active(&self) -> bool {
        self.element_state.contains(ElementState::ACTIVE)
    }

    // Marks the node as disabled if it can be.
    // It does not disable any children which should be disabled as well (relevant for the `select` element).
    pub fn disable(&mut self) {
        if self
            .data
            .downcast_element()
            .is_some_and(|data| data.can_be_disabled())
        {
            self.element_state.insert(ElementState::DISABLED);
            self.element_state.remove(ElementState::ENABLED);
        }
        self.set_restyle_hint(RestyleHint::restyle_subtree());
    }

    // Marks the node as enabled if it can be.
    // It does not enable any children which should be enabled as well (relevant for the `select` element).
    pub fn enable(&mut self) {
        if self
            .data
            .downcast_element()
            .is_some_and(|data| data.can_be_disabled())
        {
            self.element_state.insert(ElementState::ENABLED);
            self.element_state.remove(ElementState::DISABLED);
        }
        self.set_restyle_hint(RestyleHint::restyle_subtree());
    }

    pub fn subdoc(&self) -> Option<&dyn Document> {
        self.element_data().and_then(|el| el.sub_doc_data())
    }

    pub fn subdoc_mut(&mut self) -> Option<&mut dyn Document> {
        self.element_data_mut().and_then(|el| el.sub_doc_data_mut())
    }

    /// Whether this element scrolls its content -- its overflow is anything
    /// but visible, or it is a `<textarea>` -- and so may be scrolled by script.
    pub fn is_scroll_container(&self) -> bool {
        self.style.overflow.x != taffy::Overflow::Visible
            || self.style.overflow.y != taffy::Overflow::Visible
            || self.text_input_scroll_range().is_some()
    }

    /// Where this element is scrolled to and how big it is, as script reads
    /// them: `[scrollTop, scrollLeft, scrollWidth, scrollHeight, clientWidth,
    /// clientHeight]`.
    pub fn scroll_metrics(&self) -> [f64; 6] {
        let layout = &self.final_layout;
        let client_width = f64::from(
            (layout.size.width - layout.border.left - layout.border.right - layout.scrollbar_size.width).max(0.0),
        );
        let client_height = f64::from(
            (layout.size.height - layout.border.top - layout.border.bottom - layout.scrollbar_size.height).max(0.0),
        );
        let (range_x, range_y) = self
            .text_input_scroll_range()
            .unwrap_or((f64::from(layout.scroll_width()), f64::from(layout.scroll_height())));
        [
            self.scroll_offset.y,
            self.scroll_offset.x,
            range_x + client_width,
            range_y + client_height,
            client_width,
            client_height,
        ]
    }

    /// How far a `<textarea>`'s text reaches past its content box, (x, y) in
    /// CSS px: the range it scrolls through. Its layout box knows nothing of
    /// its text, so without this one holding more lines than it shows could
    /// not be scrolled at all. None for anything but a textarea.
    pub fn text_input_scroll_range(&self) -> Option<(f64, f64)> {
        let input = self.data.downcast_element()?.text_input_data()?;
        let layout = input.editor.try_layout()?;
        let scale = layout.scale();
        let x = layout.full_width() / scale - self.final_layout.content_box_width();
        let y = if input.is_multiline {
            layout.height() / scale - self.final_layout.content_box_height()
        } else {
            0.0
        };
        Some((f64::from(x.max(0.0)), f64::from(y.max(0.0))))
    }

    pub fn text_input_v_centering_offset(&self, scale: f64) -> f64 {
        // For single-line inputs, add an offset to vertically center the text input layout
        // within the content box of it's node.
        if let Some(input_data) = self
            .data
            .downcast_element()
            .and_then(|el| el.text_input_data())
        {
            if !input_data.is_multiline {
                let content_box_height = self.final_layout.content_box_height();
                let input_height = input_data
                    .editor
                    .try_layout()
                    .map(|l| l.height() / scale as f32)
                    .unwrap_or(0.0);
                let y_offset = ((content_box_height - input_height) / 2.0).max(0.0);

                return y_offset as f64;
            }
        }

        0.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NodeKind {
    Document,
    Element,
    AnonymousBlock,
    Text,
    Comment,
}

/// The different kinds of nodes in the DOM.
#[derive(Debug, Clone)]
pub enum NodeData {
    /// The `Document` itself - the root node of a HTML document.
    Document,

    /// An element with attributes.
    Element(ElementData),

    /// An anonymous block box
    AnonymousBlock(ElementData),

    /// A text node.
    Text(TextNodeData),

    /// A comment.
    Comment,
    // Comment { contents: String },

    // /// A `DOCTYPE` with name, public id, and system id. See
    // /// [document type declaration on wikipedia][https://en.wikipedia.org/wiki/Document_type_declaration]
    // Doctype { name: String, public_id: String, system_id: String },

    // /// A Processing instruction.
    // ProcessingInstruction { target: String, contents: String },
}

impl NodeData {
    pub fn downcast_element(&self) -> Option<&ElementData> {
        match self {
            Self::Element(data) => Some(data),
            Self::AnonymousBlock(data) => Some(data),
            _ => None,
        }
    }

    pub fn downcast_element_mut(&mut self) -> Option<&mut ElementData> {
        match self {
            Self::Element(data) => Some(data),
            Self::AnonymousBlock(data) => Some(data),
            _ => None,
        }
    }

    pub fn is_element_with_tag_name(&self, name: &impl PartialEq<LocalName>) -> bool {
        let Some(elem) = self.downcast_element() else {
            return false;
        };
        *name == elem.name.local
    }

    #[inline]
    pub fn attrs(&self) -> Option<&[Attribute]> {
        Some(&self.downcast_element()?.attrs)
    }

    #[inline]
    pub fn attr(&self, name: impl PartialEq<LocalName>) -> Option<&str> {
        self.downcast_element()?.attr(name)
    }

    pub fn has_attr(&self, name: impl PartialEq<LocalName>) -> bool {
        self.downcast_element()
            .is_some_and(|elem| elem.has_attr(name))
    }

    pub fn kind(&self) -> NodeKind {
        match self {
            NodeData::Document => NodeKind::Document,
            NodeData::Element(_) => NodeKind::Element,
            NodeData::AnonymousBlock(_) => NodeKind::AnonymousBlock,
            NodeData::Text(_) => NodeKind::Text,
            NodeData::Comment => NodeKind::Comment,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TextNodeData {
    /// The textual content of the text node
    pub content: String,
}

impl TextNodeData {
    pub fn new(content: String) -> Self {
        Self { content }
    }
}

/*
-> Computed styles
-> Layout
-----> Needs to happen only when styles are computed
*/

// type DomRefCell<T> = RefCell<T>;

// pub struct DomData {
//     // ... we can probs just get away with using the html5ever types directly. basically just using the servo dom, but without the bindings
//     local_name: html5ever::LocalName,
//     tag_name: html5ever::QualName,
//     namespace: html5ever::Namespace,
//     prefix: DomRefCell<Option<html5ever::Prefix>>,
//     attrs: DomRefCell<Vec<Attr>>,
//     // attrs: DomRefCell<Vec<Dom<Attr>>>,
//     id_attribute: DomRefCell<Option<Atom>>,
//     is: DomRefCell<Option<LocalName>>,
//     // style_attribute: DomRefCell<Option<Arc<Locked<PropertyDeclarationBlock>>>>,
//     // attr_list: MutNullableDom<NamedNodeMap>,
//     // class_list: MutNullableDom<DOMTokenList>,
//     state: Cell<ElementState>,
// }

impl Node {
    #[inline]
    pub fn tree(&self) -> &Slab<Node> {
        unsafe { &*self.tree }
    }

    #[track_caller]
    pub fn with(&self, id: usize) -> &Node {
        self.tree().get(id).unwrap()
    }

    /// [`Self::with`], but `None` when the id is no longer in the tree.
    ///
    /// A JS re-render replaces the whole body, which frees every node under it.
    /// Cached child lists (`paint_children`, hoisted stacking-context children)
    /// can still hold ids from before the swap until the next layout rebuilds
    /// them, so anything walking those lists in response to an input event has
    /// to tolerate a missing node rather than unwrap and take the process down.
    pub fn try_with(&self, id: usize) -> Option<&Node> {
        self.tree().get(id)
    }

    pub fn print_tree(&self, level: usize) {
        println!(
            "{} {} {:?} {} {:?}",
            "  ".repeat(level),
            self.id,
            self.parent,
            self.node_debug_str().replace('\n', ""),
            self.children
        );
        // println!("{} {:?}", "  ".repeat(level), self.children);
        for child_id in self.children.iter() {
            let child = self.with(*child_id);
            child.print_tree(level + 1)
        }
    }

    // Get the index of the current node in the parents child list
    pub fn index_of_child(&self, child_id: usize) -> Option<usize> {
        self.children.iter().position(|id| *id == child_id)
    }

    // Get the index of the current node in the parent's child list (O(1) via self-healing hint).
    #[inline]
    pub fn child_index(&self) -> Option<usize> {
        let children = &self.tree()[self.parent?].children;
        let hint = self.child_idx_hint.load(Ordering::Relaxed);
        if children.get(hint) == Some(&self.id) {
            return Some(hint);
        }
        let idx = children.iter().position(|id| *id == self.id)?;
        self.child_idx_hint.store(idx, Ordering::Relaxed);
        Some(idx)
    }

    // Get the nth node in the parents child list
    pub fn forward(&self, n: usize) -> Option<&Node> {
        let child_idx = self.child_index()?;
        self.tree()[self.parent?]
            .children
            .get(child_idx + n)
            .map(|id| self.with(*id))
    }

    pub fn backward(&self, n: usize) -> Option<&Node> {
        let child_idx = self.child_index()?;
        if child_idx < n {
            return None;
        }

        self.tree()[self.parent?]
            .children
            .get(child_idx - n)
            .map(|id| self.with(*id))
    }

    #[inline]
    pub fn is_element(&self) -> bool {
        matches!(self.data, NodeData::Element { .. })
    }

    pub fn is_anonymous(&self) -> bool {
        matches!(self.data, NodeData::AnonymousBlock { .. })
    }

    pub fn is_text_node(&self) -> bool {
        matches!(self.data, NodeData::Text { .. })
    }

    #[inline]
    pub fn element_data(&self) -> Option<&ElementData> {
        match self.data {
            NodeData::Element(ref data) => Some(data),
            NodeData::AnonymousBlock(ref data) => Some(data),
            _ => None,
        }
    }

    #[inline]
    pub fn element_data_mut(&mut self) -> Option<&mut ElementData> {
        match self.data {
            NodeData::Element(ref mut data) => Some(data),
            NodeData::AnonymousBlock(ref mut data) => Some(data),
            _ => None,
        }
    }

    pub fn text_data(&self) -> Option<&TextNodeData> {
        match self.data {
            NodeData::Text(ref data) => Some(data),
            _ => None,
        }
    }

    pub fn text_data_mut(&mut self) -> Option<&mut TextNodeData> {
        match self.data {
            NodeData::Text(ref mut data) => Some(data),
            _ => None,
        }
    }

    pub fn node_debug_str(&self) -> String {
        let mut s = String::new();

        match &self.data {
            NodeData::Document => write!(s, "DOCUMENT"),
            // NodeData::Doctype { name, .. } => write!(s, "DOCTYPE {name}"),
            NodeData::Text(data) => {
                let bytes = data.content.as_bytes();
                write!(
                    s,
                    "TEXT {}",
                    &std::str::from_utf8(bytes.split_at(10.min(bytes.len())).0)
                        .unwrap_or("INVALID UTF8")
                )
            }
            NodeData::Comment => write!(
                s,
                "COMMENT",
                // &std::str::from_utf8(data.contents.as_bytes().split_at(10).0).unwrap_or("INVALID UTF8")
            ),
            NodeData::AnonymousBlock(_) => write!(s, "AnonymousBlock"),
            NodeData::Element(data) => {
                let name = &data.name;
                let class = self.attr(local_name!("class")).unwrap_or("");
                let id = self.attr(local_name!("id")).unwrap_or("");
                let display = self.display_constructed_as.to_css_string();
                write!(s, "<{}", name.local).unwrap();
                if !id.is_empty() {
                    write!(s, " #{id}").unwrap();
                }
                if !class.is_empty() {
                    if class.contains(' ') {
                        write!(s, " class=\"{class}\"").unwrap()
                    } else {
                        write!(s, " .{class}").unwrap()
                    }
                }
                write!(s, "> ({display})")
            } // NodeData::ProcessingInstruction { .. } => write!(s, "ProcessingInstruction"),
        }
        .unwrap();
        s
    }

    pub fn outer_html(&self) -> String {
        let mut output = String::new();
        self.write_outer_html(&mut output);
        output
    }

    pub fn write_outer_html(&self, writer: &mut String) {
        self.write_outer_html_with_context(writer, None, None);
    }

    fn write_outer_html_with_context(
        &self,
        writer: &mut String,
        inherited_color: Option<&str>,
        inherited_styles: Option<&ComputedValues>,
    ) {
        let has_children = !self.children.is_empty();
        let own_styles = self.primary_styles();
        // Compute SVG `rgb(...)` lazily only when an attribute actually references `currentColor`.
        let mut own_color_buf: Option<String> = None;
        let effective_styles: Option<&ComputedValues> =
            own_styles.as_deref().map(|s| &**s).or(inherited_styles);

        match &self.data {
            NodeData::Document => {}
            NodeData::Comment => {}
            NodeData::AnonymousBlock(_) => {}
            // NodeData::Doctype { name, .. } => write!(s, "DOCTYPE {name}"),
            NodeData::Text(data) => {
                encode_text_to_string(data.content.as_str(), writer);
            }
            NodeData::Element(data) => {
                writer.push('<');
                writer.push_str(&data.name.local);

                for attr in data.attrs() {
                    writer.push(' ');
                    writer.push_str(&attr.name.local);
                    writer.push_str("=\"");
                    let mut resolved: Option<String> = None;
                    if let Some(styles) = effective_styles {
                        if attr.value.contains("var(") {
                            resolved = Some(resolve_css_vars_in_attr(&attr.value, styles, 0));
                        }
                    }
                    let val_ref = resolved.as_deref().unwrap_or(&attr.value);
                    let normalized = normalize_svg_color_func(val_ref);
                    let val_ref = normalized.as_deref().unwrap_or(val_ref);
                    if val_ref.contains("currentColor")
                        || val_ref.contains("currentcolor")
                        || val_ref.contains("CURRENTCOLOR")
                    {
                        let color_opt = if let Some(ref c) = own_color_buf {
                            Some(c.as_str())
                        } else if let Some(st) = own_styles.as_deref() {
                            own_color_buf = Some(color_to_svg_rgb(&st.clone_color()));
                            own_color_buf.as_deref()
                        } else {
                            inherited_color
                        };
                        if let Some(color) = color_opt {
                            let replaced = val_ref
                                .replace("currentColor", color)
                                .replace("currentcolor", color)
                                .replace("CURRENTCOLOR", color);
                            encode_quoted_attribute_to_string(&replaced, writer);
                        } else {
                            encode_quoted_attribute_to_string(val_ref, writer);
                        }
                    } else {
                        encode_quoted_attribute_to_string(val_ref, writer);
                    }
                    writer.push('"');
                }
                if !has_children {
                    writer.push_str(" /");
                }
                writer.push('>');

                if has_children {
                    let child_color = own_color_buf.as_deref().or(inherited_color);
                    for &child_id in &self.children {
                        self.tree()[child_id].write_outer_html_with_context(
                            writer,
                            child_color,
                            effective_styles,
                        );
                    }

                    writer.push_str("</");
                    writer.push_str(&data.name.local);
                    writer.push('>');
                }
            }
        }
    }

    #[inline]
    pub fn attrs(&self) -> Option<&[Attribute]> {
        Some(&self.element_data()?.attrs)
    }

    #[inline]
    pub fn attr(&self, name: LocalName) -> Option<&str> {
        let attr = self.attrs()?.iter().find(|id| id.name.local == name)?;
        Some(&attr.value)
    }

    pub fn primary_styles(&self) -> Option<impl Deref<Target = ServoArc<ComputedValues>>> {
        self.stylo_element_data.primary_styles()
    }

    /// The computed value of CSS property `name` -- a longhand, common
    /// shorthand (`overflow`, `margin`, `padding`, `border-width`,
    /// `border-radius`, `border-style`, `border-color`, `gap`, `inset`), or a
    /// `--custom` one -- on this element, serialised as `getComputedStyle`
    /// gives it.
    pub fn computed_style_value(&self, name: &str) -> Option<String> {
        let styles = self.primary_styles()?;
        let id = style::properties::PropertyId::parse_enabled_for_all_content(name).ok()?;
        match id.as_shorthand() {
            Err(declaration) => Some(styles.computed_value_to_string(declaration)),
            Ok(shorthand) => {
                let get_lh = |prop: &str| -> Option<String> {
                    let pid = style::properties::PropertyId::parse_enabled_for_all_content(prop).ok()?;
                    let decl = pid.as_shorthand().err()?;
                    Some(styles.computed_value_to_string(decl))
                };
                let join_2 = |a: &str, b: &str| -> Option<String> {
                    let va = get_lh(a)?;
                    let vb = get_lh(b)?;
                    Some(if va == vb { va } else { format!("{va} {vb}") })
                };
                let join_4 = |t: &str, r: &str, b: &str, l: &str| -> Option<String> {
                    let vt = get_lh(t)?;
                    let vr = get_lh(r)?;
                    let vb = get_lh(b)?;
                    let vl = get_lh(l)?;
                    Some(if vt == vr && vr == vb && vb == vl {
                        vt
                    } else if vt == vb && vr == vl {
                        format!("{vt} {vr}")
                    } else if vr == vl {
                        format!("{vt} {vr} {vb}")
                    } else {
                        format!("{vt} {vr} {vb} {vl}")
                    })
                };
                match shorthand.name() {
                    "overflow" => join_2("overflow-x", "overflow-y"),
                    "gap" => join_2("row-gap", "column-gap"),
                    "margin" => join_4("margin-top", "margin-right", "margin-bottom", "margin-left"),
                    "padding" => join_4("padding-top", "padding-right", "padding-bottom", "padding-left"),
                    "inset" => join_4("top", "right", "bottom", "left"),
                    "border-width" => join_4(
                        "border-top-width",
                        "border-right-width",
                        "border-bottom-width",
                        "border-left-width",
                    ),
                    "border-style" => join_4(
                        "border-top-style",
                        "border-right-style",
                        "border-bottom-style",
                        "border-left-style",
                    ),
                    "border-color" => join_4(
                        "border-top-color",
                        "border-right-color",
                        "border-bottom-color",
                        "border-left-color",
                    ),
                    "border-radius" => join_4(
                        "border-top-left-radius",
                        "border-top-right-radius",
                        "border-bottom-right-radius",
                        "border-bottom-left-radius",
                    ),
                    _ => None,
                }
            }
        }
    }

    #[inline]
    pub fn text_content(&self) -> String {
        let mut out = String::new();
        self.write_text_content(&mut out);
        out
    }

    fn write_text_content(&self, out: &mut String) {
        match &self.data {
            NodeData::Text(data) => {
                out.push_str(&data.content);
            }
            NodeData::Element(..) | NodeData::AnonymousBlock(..) => {
                for child_id in self.children.iter() {
                    self.with(*child_id).write_text_content(out);
                }
            }
            _ => {}
        }
    }

    pub fn flush_style_attribute(&mut self, url_extra_data: &UrlExtraData) {
        if let NodeData::Element(ref mut elem_data) = self.data {
            elem_data.flush_style_attribute(&self.guard, url_extra_data);
        }
    }

    pub fn order(&self) -> i32 {
        self.primary_styles()
            .map(|s| match s.pseudo() {
                Some(PseudoElement::Before) => i32::MIN,
                Some(PseudoElement::After) => i32::MAX,
                _ => s.clone_order(),
            })
            .unwrap_or(0)
    }

    pub fn z_index(&self) -> i32 {
        self.primary_styles()
            .map(|s| s.clone_z_index().integer_or(0))
            .unwrap_or(0)
    }

    // https://developer.mozilla.org/en-US/docs/Web/CSS/CSS_positioned_layout/Stacking_context#features_creating_stacking_contexts
    pub fn is_stacking_context_root(&self, is_flex_or_grid_item: bool) -> bool {
        let Some(style) = self.primary_styles() else {
            return false;
        };

        let position = style.clone_position();
        let has_z_index = !style.clone_z_index().is_auto();

        if style.clone_opacity() != 1.0 {
            return true;
        }

        let position_based = match position {
            Position::Fixed | Position::Sticky => true,
            Position::Relative | Position::Absolute => has_z_index,
            Position::Static => has_z_index && is_flex_or_grid_item,
        };
        if position_based {
            return true;
        }

        // A transform creates a stacking context, so the element and its
        // subtree paint as one atomic unit. Without this a later static sibling
        // painted straight over any transformed element.
        if crate::stylo_to_kurbo::has_2d_transform(style.get_box()) {
            return true;
        }

        let effects = style.get_effects();
        if !effects.filter.0.is_empty()
            || !effects.backdrop_filter.0.is_empty()
            || effects.mix_blend_mode != style::computed_values::mix_blend_mode::T::Normal
        {
            return true;
        }

        if style.get_box().isolation == style::computed_values::isolation::T::Isolate {
            return true;
        }

        let svg = style.get_svg();
        if !matches!(
            svg.clip_path,
            style::values::generics::basic_shape::ClipPath::None
        ) {
            return true;
        }
        if svg
            .mask_image
            .0
            .iter()
            .any(|img| !matches!(img, style::values::computed::Image::None))
        {
            return true;
        }

        let contain = style.get_box().contain;
        if contain.intersects(
            style::values::specified::box_::Contain::LAYOUT
                | style::values::specified::box_::Contain::PAINT,
        ) {
            return true;
        }

        false
    }

    /// Whether this node is `position: fixed` attached directly to the root
    /// viewport (no transformed/filtered ancestor containing block).
    pub fn is_viewport_fixed(&self, root_element_id: usize) -> bool {
        self.layout_parent.get() == Some(root_element_id)
            && self
                .primary_styles()
                .is_some_and(|s| s.clone_position() == Position::Fixed)
    }

    /// Compute the dynamic visual offset `(dx, dy)` in CSS pixels for a
    /// `position: sticky` element given the current viewport scroll and size.
    /// Returns `(0.0, 0.0)` for non-sticky elements.
    pub fn sticky_offset(
        &self,
        viewport_scroll: crate::Point<f64>,
        viewport_size: (f64, f64),
    ) -> (f64, f64) {
        use style::computed_values::overflow_x::T as StyloOverflow;
        use style::values::generics::position::GenericInset;

        let Some(style) = self.primary_styles() else {
            return (0.0, 0.0);
        };
        if style.clone_position() != Position::Sticky {
            return (0.0, 0.0);
        }

        let Some(cb_id) = self.layout_parent.get() else {
            return (0.0, 0.0);
        };
        let Some(cb) = self.try_with(cb_id) else {
            return (0.0, 0.0);
        };

        // Find the nearest scroll container ancestor (or fall back to viewport).
        let mut rel_x = self.final_layout.location.x as f64;
        let mut rel_y = self.final_layout.location.y as f64;
        let mut scroll_x = viewport_scroll.x;
        let mut scroll_y = viewport_scroll.y;
        let mut scrollport_w = viewport_size.0;
        let mut scrollport_h = viewport_size.1;

        let mut anc_id = Some(cb_id);
        while let Some(id) = anc_id {
            let Some(anc) = self.try_with(id) else {
                break;
            };
            let is_root = anc.parent.is_none() || anc.parent == Some(0);
            if is_root {
                let l = &anc.final_layout;
                scrollport_w = (scrollport_w - (l.border.left + l.border.right) as f64).max(0.0);
                scrollport_h = (scrollport_h - (l.border.top + l.border.bottom) as f64).max(0.0);
                rel_x -= l.border.left as f64;
                rel_y -= l.border.top as f64;
                break;
            } else {
                // Per CSS Overflow Module Level 3 §3.3, when `<html>` has `overflow: visible`
                // on both axes, `<body>`'s overflow (e.g. `body { overflow-x: hidden }`)
                // propagates to the viewport instead of creating an independent scroll container.
                let is_body_propagated = anc
                    .element_data()
                    .is_some_and(|e| e.name.local == local_name!("body"))
                    && anc
                        .parent
                        .and_then(|pid| self.try_with(pid))
                        .and_then(|html| html.primary_styles())
                        .is_some_and(|rs| {
                            let rb = rs.get_box();
                            rb.overflow_x == StyloOverflow::Visible
                                && rb.overflow_y == StyloOverflow::Visible
                        });
                let is_scroller = !is_body_propagated
                    && anc.primary_styles().is_some_and(|s| {
                        let b = s.get_box();
                        matches!(
                            b.overflow_x,
                            StyloOverflow::Hidden | StyloOverflow::Scroll | StyloOverflow::Auto
                        ) || matches!(
                            b.overflow_y,
                            StyloOverflow::Hidden | StyloOverflow::Scroll | StyloOverflow::Auto
                        )
                    });
                if is_scroller {
                    scroll_x = anc.scroll_offset.x;
                    scroll_y = anc.scroll_offset.y;
                    let l = &anc.final_layout;
                    scrollport_w = (l.size.width - l.border.left - l.border.right).max(0.0) as f64;
                    scrollport_h = (l.size.height - l.border.top - l.border.bottom).max(0.0) as f64;
                    rel_x -= l.border.left as f64;
                    rel_y -= l.border.top as f64;
                    break;
                }
            }
            rel_x += anc.final_layout.location.x as f64 - anc.scroll_offset.x;
            rel_y += anc.final_layout.location.y as f64 - anc.scroll_offset.y;
            anc_id = anc.layout_parent.get();
        }

        let pos = style.get_position();
        let resolve_inset = |inset: &style::values::computed::Inset, basis: f64| -> Option<f64> {
            match inset {
                GenericInset::LengthPercentage(lp) => {
                    Some(lp.resolve(CSSPixelLength::new(basis as f32)).px() as f64)
                }
                _ => None,
            }
        };

        let self_x = self.final_layout.location.x as f64;
        let self_y = self.final_layout.location.y as f64;
        let self_w = self.final_layout.size.width as f64;
        let self_h = self.final_layout.size.height as f64;

        let cb_l = &cb.final_layout;
        let cb_inner_left = (cb_l.border.left + cb_l.padding.left) as f64;
        let cb_inner_right = (cb_l.size.width - cb_l.border.right - cb_l.padding.right) as f64;
        let cb_inner_top = (cb_l.border.top + cb_l.padding.top) as f64;
        let cb_inner_bottom = (cb_l.size.height - cb_l.border.bottom - cb_l.padding.bottom) as f64;

        let mut dx = 0.0;
        if let Some(left) = resolve_inset(&pos.left, scrollport_w) {
            let unstuck = rel_x - scroll_x;
            if unstuck < left {
                let max_right = (cb_inner_right - (self_x + self_w)).max(0.0);
                dx = (left - unstuck).min(max_right);
            }
        } else if let Some(right) = resolve_inset(&pos.right, scrollport_w) {
            let unstuck_right = scrollport_w - (rel_x + self_w - scroll_x);
            if unstuck_right < right {
                let max_left = (self_x - cb_inner_left).max(0.0);
                dx = -(right - unstuck_right).min(max_left);
            }
        }

        let mut dy = 0.0;
        if let Some(top) = resolve_inset(&pos.top, scrollport_h) {
            let unstuck = rel_y - scroll_y;
            if unstuck < top {
                let max_down = (cb_inner_bottom - (self_y + self_h)).max(0.0);
                dy = (top - unstuck).min(max_down);
            }
        } else if let Some(bottom) = resolve_inset(&pos.bottom, scrollport_h) {
            let unstuck_bottom = scrollport_h - (rel_y + self_h - scroll_y);
            if unstuck_bottom < bottom {
                let max_up = (self_y - cb_inner_top).max(0.0);
                dy = -(bottom - unstuck_bottom).min(max_up);
            }
        }

        (dx, dy)
    }

    /// Takes an (x, y) position (relative to the *parent's* top-left corner) and returns:
    ///    - None if the position is outside of this node's bounds
    ///    - Some(HitResult) if the position is within the node but doesn't match any children
    ///    - The result of recursively calling child.hit() on the the child element that is
    ///      positioned at that position if there is one.
    pub fn hit(&self, x: f32, y: f32) -> Option<HitResult> {
        self.hit_with_viewport(x, y, crate::Point::ZERO, (0.0, 0.0), None)
    }

    pub fn hit_with_viewport(
        &self,
        x: f32,
        y: f32,
        viewport_scroll: crate::Point<f64>,
        viewport_size: (f64, f64),
        root_element_id: Option<usize>,
    ) -> Option<HitResult> {
        use style::computed_values::pointer_events::T as PointerEvents;
        use style::computed_values::visibility::T as Visibility;

        let mut self_pointer_events_none = false;
        let mut self_visible = true;
        let is_vp_fixed = root_element_id.is_some_and(|rid| self.is_viewport_fixed(rid));
        let (sticky_dx, sticky_dy) = self.sticky_offset(viewport_scroll, viewport_size);
        let eff_loc_x = self.final_layout.location.x
            + sticky_dx as f32
            + if is_vp_fixed {
                viewport_scroll.x as f32
            } else {
                0.0
            };
        let eff_loc_y = self.final_layout.location.y
            + sticky_dy as f32
            + if is_vp_fixed {
                viewport_scroll.y as f32
            } else {
                0.0
            };
        let mut x = x - eff_loc_x;
        let mut y = y - eff_loc_y;
        let size = self.final_layout.size;

        let mut clips_x = false;
        let mut clips_y = false;
        let is_root_el = root_element_id == Some(self.id);
        let is_body_propagated = !is_root_el
            && self
                .element_data()
                .is_some_and(|el| el.name.local.as_ref() == "body")
            && root_element_id
                .and_then(|rid| self.try_with(rid))
                .and_then(|r| r.primary_styles())
                .is_some_and(|rs| {
                    rs.clone_overflow_x() == style::computed_values::overflow_x::T::Visible
                        && rs.clone_overflow_y() == style::computed_values::overflow_y::T::Visible
                });

        // Single primary_styles() borrow for visibility, pointer-events, overflow, and 2D transform.
        if let Some(style) = self.primary_styles() {
            if matches!(
                style.clone_visibility(),
                Visibility::Hidden | Visibility::Collapse
            ) {
                // CSS Visibility: a hidden parent cannot itself be hit, but a
                // `visibility: visible` descendant inside it CAN still be hit.
                self_visible = false;
            }
            self_pointer_events_none = style.clone_pointer_events() == PointerEvents::None;
            if !is_root_el && !is_body_propagated {
                clips_x = style.clone_overflow_x() != style::computed_values::overflow_x::T::Visible;
                clips_y = style.clone_overflow_y() != style::computed_values::overflow_y::T::Visible;
            }

            // Undo this element's CSS transform before testing against its box (and BEFORE
            // applying local `scroll_offset`, which lives in post-transform local space).
            let reference_box = euclid::Rect::new(
                euclid::Point2D::new(CSSPixelLength::new(0.0), CSSPixelLength::new(0.0)),
                euclid::Size2D::new(
                    CSSPixelLength::new(size.width),
                    CSSPixelLength::new(size.height),
                ),
            );
            // Scale 1.0: hit-testing works in CSS pixels, not device pixels.
            if let Some(transform) =
                crate::stylo_to_kurbo::resolve_2d_transform(style.get_box(), reference_box, 1.0)
            {
                let c = transform.as_coeffs();
                if (c[0] * c[3] - c[1] * c[2]).abs() > 1.0e-9 {
                    let p = transform.inverse() * kurbo::Point::new(x as f64, y as f64);
                    x = p.x as f32;
                    y = p.y as f32;
                }
            }
        }
        let matches_self = x >= 0.0 && x <= size.width && y >= 0.0 && y <= size.height;

        // Enforce overflow clipping along any non-visible axis against the padding box
        // (matching `zipp-renderer`), so scrolled-out or clipped children cannot steal clicks.
        let border = self.final_layout.border;
        let clipped_for_children = (clips_x
            && (x < border.left || x > size.width - border.right))
            || (clips_y && (y < border.top || y > size.height - border.bottom));

        if clipped_for_children && !matches_self {
            return None;
        }

        // Children live in local border-box coordinates shifted by `self.scroll_offset`.
        // Do NOT subtract `padding + border` for inline roots here: inline boxes, floats,
        // and adopted abspos children all store `final_layout.location` relative to the
        // inline root's border box.
        let child_x = x + self.scroll_offset.x as f32;
        let child_y = y + self.scroll_offset.y as f32;

        if !clipped_for_children {
            // Positive z_index hoisted children (do not early-cull via `sc.content_area`,
            // which omits overflowing dropdowns, transforms, and non-root sticky offsets).
            if let Some(hoisted) = &self.stacking_context {
                for hoisted_child in hoisted.pos_z_hoisted_children().rev() {
                    let hx = child_x - hoisted_child.position.x;
                    let hy = child_y - hoisted_child.position.y;
                    let Some(child) = self.try_with(hoisted_child.node_id) else {
                        continue;
                    };
                    if let Some(hit) = child.hit_with_viewport(
                        hx,
                        hy,
                        viewport_scroll,
                        viewport_size,
                        root_element_id,
                    ) {
                        return Some(hit);
                    }
                }
            }

            // Call `.hit_with_viewport()` on each child in turn.
            for child_id in self.paint_children.borrow().iter().flatten().rev() {
                // Skip ids left over from before a body swap rather than unwrapping
                // on a freed node -- see `try_with`.
                let Some(child) = self.try_with(*child_id) else {
                    continue;
                };
                if let Some(hit) = child.hit_with_viewport(
                    child_x,
                    child_y,
                    viewport_scroll,
                    viewport_size,
                    root_element_id,
                ) {
                    return Some(hit);
                }
            }

            // Negative z_index hoisted children
            if let Some(hoisted) = &self.stacking_context {
                for hoisted_child in hoisted.neg_z_hoisted_children().rev() {
                    let hx = child_x - hoisted_child.position.x;
                    let hy = child_y - hoisted_child.position.y;
                    let Some(child) = self.try_with(hoisted_child.node_id) else {
                        continue;
                    };
                    if let Some(hit) = child.hit_with_viewport(
                        hx,
                        hy,
                        viewport_scroll,
                        viewport_size,
                        root_element_id,
                    ) {
                        return Some(hit);
                    }
                }
            }

            // Inline text children (Parley layout coordinates are relative to content box + `v_offset`)
            if self.flags.is_inline_root()
                && let Some(element_data) = self.element_data()
                && let Some(ild) = element_data.inline_layout_data.as_ref()
            {
                let content_x = child_x - (self.final_layout.padding.left + self.final_layout.border.left);
                let content_y = child_y - (self.final_layout.padding.top + self.final_layout.border.top);
                let layout = &ild.layout;
                let scale = layout.scale();
                let text_y = content_y - ild.v_offset;
                let text_w = layout.full_width().max(layout.width()) / scale;
                let text_h = layout.height() / scale;

                if content_x >= 0.0
                    && text_y >= 0.0
                    && content_x <= text_w
                    && text_y <= text_h
                    && let Some((cluster, _side)) =
                        Cluster::from_point_exact(layout, content_x * scale, text_y * scale)
                    && let Some(glyph) = cluster.glyphs().next()
                {
                    let style_index = glyph.style_index();
                    let node_id = layout.styles()[style_index].brush.id;
                    let inline_unhittable = self.try_with(node_id).is_some_and(|n| {
                        let styled = if n.primary_styles().is_some() {
                            Some(n)
                        } else {
                            n.parent.and_then(|pid| self.try_with(pid))
                        };
                        styled.and_then(|s| s.primary_styles()).is_some_and(|st| {
                            st.clone_pointer_events() == PointerEvents::None
                                || matches!(
                                    st.clone_visibility(),
                                    Visibility::Hidden | Visibility::Collapse
                                )
                        })
                    });
                    if !inline_unhittable {
                        return Some(HitResult {
                            node_id,
                            x: content_x,
                            y: content_y,
                            is_text: true,
                        });
                    }
                }
            }
        }

        // Self (this node)
        if matches_self && self_visible && !self_pointer_events_none {
            let (rx, ry) = if self.flags.is_inline_root() {
                (
                    child_x - (self.final_layout.padding.left + self.final_layout.border.left),
                    child_y - (self.final_layout.padding.top + self.final_layout.border.top),
                )
            } else {
                (child_x, child_y)
            };
            return Some(HitResult {
                node_id: self.id,
                x: rx,
                y: ry,
                is_text: false,
            });
        }

        None
    }

    /// Find the inline root ancestor of this node (or self if this is an inline root).
    /// Returns None if no inline root ancestor exists.
    pub fn inline_root_ancestor(&self) -> Option<&Node> {
        let mut node = self;
        loop {
            if node.flags.is_inline_root() {
                return Some(node);
            }
            match node.layout_parent.get() {
                Some(id) => node = self.with(id),
                None => return None,
            }
        }
    }

    /// Get the text byte offset at a given point, using coordinates already transformed
    /// to be relative to this inline root's content box.
    /// Returns Some(byte_offset) if the point hits text, None otherwise.
    pub fn text_offset_at_point(&self, x: f32, y: f32) -> Option<usize> {
        if !self.flags.is_inline_root() {
            return None;
        }

        let element_data = self.element_data()?;
        let inline_layout = element_data.inline_layout_data.as_ref()?;
        let layout = &inline_layout.layout;
        let scale = layout.scale();

        // Use Parley's cluster hit testing (from_point is more forgiving than from_point_exact)
        let (cluster, side) =
            Cluster::from_point(layout, x * scale, (y - inline_layout.v_offset) * scale)?;

        // Determine byte offset based on which side of the cluster was clicked
        // For LTR text: left side = start of cluster, right side = end of cluster
        // For RTL text: left side = end of cluster, right side = start of cluster
        // Also, explicit line breaks should always use start to avoid cursor appearing on next line
        let is_leading = side == ClusterSide::Left;
        let offset = if cluster.is_rtl() {
            if is_leading {
                cluster.text_range().end
            } else {
                cluster.text_range().start
            }
        } else {
            // LTR text
            if is_leading || cluster.is_line_break() == Some(BreakReason::Explicit) {
                cluster.text_range().start
            } else {
                cluster.text_range().end
            }
        };

        Some(offset)
    }

    /// Computes the Document-relative coordinates of the `Node` (subtracting only
    /// ancestor scroll offsets, never `self.scroll_offset`).
    pub fn absolute_position(&self, x: f32, y: f32) -> crate::util::Point<f32> {
        let mut x = x + self.final_layout.location.x;
        let mut y = y + self.final_layout.location.y;
        let mut cur = self.layout_parent.get();
        while let Some(pid) = cur {
            let Some(p) = self.try_with(pid) else {
                break;
            };
            x += p.final_layout.location.x - p.scroll_offset.x as f32;
            y += p.final_layout.location.y - p.scroll_offset.y as f32;
            cur = p.layout_parent.get();
        }
        crate::util::Point { x, y }
    }

    /// Computes the full 2D affine mapping this node's local border-box coordinates
    /// into document space, matching `hit_with_viewport` (including ancestor scroll
    /// offsets, `position: fixed`/`sticky`, and CSS 2D transforms).
    pub fn border_box_transform(
        &self,
        viewport_scroll: crate::Point<f64>,
        viewport_size: (f64, f64),
        root_element_id: Option<usize>,
    ) -> kurbo::Affine {
        let mut chain = Vec::new();
        let mut cur = Some(self.id);
        while let Some(id) = cur {
            chain.push(id);
            cur = self.try_with(id).and_then(|n| n.layout_parent.get());
        }
        chain.reverse();

        let mut transform = kurbo::Affine::IDENTITY;
        let last_idx = chain.len().saturating_sub(1);
        for (idx, id) in chain.into_iter().enumerate() {
            let Some(n) = self.try_with(id) else {
                break;
            };
            let is_vp_fixed = root_element_id.is_some_and(|rid| n.is_viewport_fixed(rid));
            let (sticky_dx, sticky_dy) = n.sticky_offset(viewport_scroll, viewport_size);
            let eff_x = f64::from(n.final_layout.location.x)
                + sticky_dx
                + if is_vp_fixed { viewport_scroll.x } else { 0.0 };
            let eff_y = f64::from(n.final_layout.location.y)
                + sticky_dy
                + if is_vp_fixed { viewport_scroll.y } else { 0.0 };
            transform *= kurbo::Affine::translate((eff_x, eff_y));

            if let Some(styles) = n.primary_styles() {
                let reference_box = euclid::Rect::new(
                    euclid::Point2D::new(
                        style::values::computed::CSSPixelLength::new(0.0),
                        style::values::computed::CSSPixelLength::new(0.0),
                    ),
                    euclid::Size2D::new(
                        style::values::computed::CSSPixelLength::new(n.final_layout.size.width),
                        style::values::computed::CSSPixelLength::new(n.final_layout.size.height),
                    ),
                );
                if let Some(t) = crate::resolve_2d_transform(styles.get_box(), reference_box, 1.0) {
                    transform *= t;
                }
            }
            if idx < last_idx {
                transform *= kurbo::Affine::translate((-n.scroll_offset.x, -n.scroll_offset.y));
            }
        }
        transform
    }

    /// Computes the Document-relative axis-aligned bounding box of this node's
    /// border box after applying CSS 2D transforms (`transform`, `translate`,
    /// `scale`, `rotate`, `transform-origin`) along the layout ancestor chain.
    ///
    /// Matches the paint-time transform composition in `zipp-renderer` so
    /// `Element.getBoundingClientRect()` sees transformed/panned/scaled containers.
    pub fn transformed_border_rect(&self) -> (f64, f64, f64, f64) {
        let mut chain = Vec::new();
        let mut cur = Some(self.id);
        while let Some(id) = cur {
            chain.push(id);
            cur = self.with(id).layout_parent.get();
        }
        chain.reverse();

        let mut ancestor_transform = kurbo::Affine::IDENTITY;
        let mut pos_x = 0.0_f64;
        let mut pos_y = 0.0_f64;
        let last_idx = chain.len().saturating_sub(1);

        for (idx, id) in chain.into_iter().enumerate() {
            let n = self.with(id);
            let box_x = pos_x + f64::from(n.final_layout.location.x);
            let box_y = pos_y + f64::from(n.final_layout.location.y);
            let node_local = kurbo::Affine::translate((box_x, box_y));
            let mut transform = ancestor_transform * node_local;

            let style_transform = n.primary_styles().and_then(|styles| {
                let reference_box = euclid::Rect::new(
                    euclid::Point2D::new(
                        style::values::computed::CSSPixelLength::new(0.0),
                        style::values::computed::CSSPixelLength::new(0.0),
                    ),
                    euclid::Size2D::new(
                        style::values::computed::CSSPixelLength::new(n.final_layout.size.width),
                        style::values::computed::CSSPixelLength::new(n.final_layout.size.height),
                    ),
                );
                crate::resolve_2d_transform(styles.get_box(), reference_box, 1.0)
            });
            if let Some(t) = style_transform {
                transform *= t;
                ancestor_transform = transform * node_local.inverse();
            }

            if idx == last_idx {
                let w = f64::from(n.final_layout.size.width);
                let h = f64::from(n.final_layout.size.height);
                let corners = [
                    transform * kurbo::Point::new(0.0, 0.0),
                    transform * kurbo::Point::new(w, 0.0),
                    transform * kurbo::Point::new(0.0, h),
                    transform * kurbo::Point::new(w, h),
                ];
                let min_x = corners.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
                let min_y = corners.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
                let max_x = corners.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
                let max_y = corners.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max);
                return (min_x, min_y, (max_x - min_x).max(0.0), (max_y - min_y).max(0.0));
            }
            pos_x = box_x - n.scroll_offset.x;
            pos_y = box_y - n.scroll_offset.y;
        }
        (0.0, 0.0, 0.0, 0.0)
    }

    /// Creates a synthetic click event
    pub fn synthetic_click_event(&self, mods: Modifiers) -> DomEventData {
        DomEventData::Click(self.synthetic_click_event_data(mods))
    }

    pub fn synthetic_click_event_data(&self, mods: Modifiers) -> PointerEvent {
        let absolute_position = self.absolute_position(0.0, 0.0);
        let x = absolute_position.x + (self.final_layout.size.width / 2.0);
        let y = absolute_position.y + (self.final_layout.size.height / 2.0);

        PointerEvent {
            id: PointerId::Mouse,
            is_primary: true,
            coords: PointerCoords {
                page_x: x,
                page_y: y,

                // TODO: should these be different?
                screen_x: x,
                screen_y: y,
                client_x: x,
                client_y: y,
            },
            mods,
            button: Default::default(),
            buttons: Default::default(),
            details: Default::default(),
            movement_x: 0.0,
            movement_y: 0.0,
        }
    }
}

/// Resolve CSS custom property references (`var(--name)` / `var(--name, fallback)`)
/// inside serialized SVG/element attributes or injected SVG `<style>` rules using
/// Stylo's computed custom properties, so `usvg` receives concrete colors and lengths.
pub(crate) fn resolve_css_vars_in_attr(input: &str, styles: &ComputedValues, depth: usize) -> String {
    if depth >= 8 || !input.contains("var(") {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find("var(") {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + 4..];
        let mut paren_depth = 1usize;
        let mut end = None;
        for (i, ch) in after.char_indices() {
            match ch {
                '(' => paren_depth += 1,
                ')' => {
                    paren_depth -= 1;
                    if paren_depth == 0 {
                        end = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end_idx) = end else {
            out.push_str(&rest[idx..]);
            return out;
        };
        let inner = after[..end_idx].trim();
        let (var_name, fallback) = match inner.find(',') {
            Some(comma) => (inner[..comma].trim(), Some(inner[comma + 1..].trim())),
            None => (inner, None),
        };
        let resolved = lookup_css_custom_property(styles, var_name).or_else(|| {
            fallback.map(|fb| resolve_css_vars_in_attr(fb, styles, depth + 1))
        });
        match resolved {
            Some(val) => {
                if val.contains("var(") {
                    out.push_str(&resolve_css_vars_in_attr(&val, styles, depth + 1));
                } else {
                    out.push_str(&val);
                }
            }
            None => out.push_str(&rest[idx..idx + 4 + end_idx + 1]),
        }
        rest = &after[end_idx + 1..];
    }
    out.push_str(rest);
    out
}

fn lookup_css_custom_property(styles: &ComputedValues, name: &str) -> Option<String> {
    let bare = name.strip_prefix("--")?;
    let props = styles.custom_properties();
    if props.is_empty() {
        return None;
    }
    let key = style::custom_properties::Name::from(bare);
    let val = props
        .inherited
        .get(&key)
        .or_else(|| props.non_inherited.get(&key))?;
    let mut out = String::new();
    use style_traits::ToCss;
    val.to_css(&mut style_traits::CssWriter::new(&mut out)).ok()?;
    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// It might be wrong to expose this since what does *equality* mean outside the dom?
impl PartialEq for Node {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for Node {}

impl std::fmt::Debug for Node {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // FIXME: update to reflect changes to fields
        f.debug_struct("NodeData")
            .field("parent", &self.parent)
            .field("id", &self.id)
            .field("is_inline_root", &self.flags.is_inline_root())
            .field("children", &self.children)
            .field("layout_children", &self.layout_children.borrow())
            // .field("style", &self.style)
            .field("node", &self.data)
            .field("stylo_element_data", &self.stylo_element_data)
            // .field("unrounded_layout", &self.unrounded_layout)
            // .field("final_layout", &self.final_layout)
            .finish()
    }
}

#[cfg(test)]
mod test {
    use style_dom::ElementState;

    use crate::{Attribute, BaseDocument, DocumentConfig, ElementData, NodeData, qual_name};

    #[test]
    fn create_node_with_disabled_attr() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let node = document.create_node(NodeData::Element(ElementData::new(
            qual_name!("button"),
            vec![Attribute {
                name: qual_name!("disabled"),
                value: "".into(),
            }],
        )));
        let node = document.get_node(node).unwrap();

        assert!(
            node.element_state.contains(ElementState::DISABLED),
            "form node is disabled"
        );
        assert!(
            !node.element_state.contains(ElementState::ENABLED),
            "form node is not enabled"
        );
    }

    #[test]
    fn ignore_disabled_attr_content() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let node = document.create_node(NodeData::Element(ElementData::new(
            qual_name!("button"),
            vec![Attribute {
                name: qual_name!("disabled"),
                value: "false".into(),
            }],
        )));
        let node = document.get_node(node).unwrap();

        assert!(
            node.element_state.contains(ElementState::DISABLED),
            "form node is disabled"
        );
        assert!(
            !node.element_state.contains(ElementState::ENABLED),
            "form node is not enabled"
        );
    }

    #[test]
    fn create_node_with_ignored_disable() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let node = document.create_node(NodeData::Element(ElementData::new(
            qual_name!("a"),
            vec![Attribute {
                name: qual_name!("disabled"),
                value: "".into(),
            }],
        )));
        let node = document.get_node(node).unwrap();

        assert!(
            !node.element_state.contains(ElementState::DISABLED),
            "Non form node cannot be disabled"
        );
        assert!(
            !node.element_state.contains(ElementState::ENABLED),
            "Non form node cannot be enabled"
        );
    }

    #[test]
    fn create_empty_enabled_node() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let node = document.create_node(NodeData::Element(ElementData::new(
            qual_name!("button"),
            vec![],
        )));
        let node = document.get_node(node).unwrap();

        assert!(
            node.element_state.contains(ElementState::ENABLED),
            "Button should be enabled by default"
        );
    }

    #[test]
    fn outer_html_escapes_text_entities() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let el = document.create_node(NodeData::Element(ElementData::new(
            qual_name!("text"),
            vec![],
        )));
        let txt = document.create_text_node("SoftN Mobile & Desktop <1>");
        document.nodes[el].children.push(txt);
        assert_eq!(
            document.get_node(el).unwrap().outer_html(),
            "<text>SoftN Mobile &amp; Desktop &lt;1&gt;</text>"
        );
    }

    #[test]
    fn transformed_border_rect_applies_ancestor_2d_transform_and_flex_shrink_zero_keeps_width() {
        use crate::html_parser::HtmlDocument;
        use crate::traits_src::shell::Viewport;

        let html = r#"<!doctype html><html><body style="margin:0">
            <div style="display:flex;width:200px">
                <div id="keep" style="flex-shrink:0;width:80px;height:20px;margin-left:-10px"></div>
            </div>
            <div style="position:relative;width:100px;height:100px;transform-origin:0 0;transform:translate(50px, 25px) scale(2)">
                <div id="child" style="position:absolute;left:10px;top:5px;width:20px;height:15px"></div>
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

        let keep_id = doc.query_selector("#keep").unwrap().unwrap();
        let (_, _, keep_w, _) = doc.get_node(keep_id).unwrap().transformed_border_rect();
        assert!((keep_w - 80.0).abs() < 0.5, "flex-shrink:0 item collapsed to {keep_w}");

        let child_id = doc.query_selector("#child").unwrap().unwrap();
        let (x, y, w, h) = doc.get_node(child_id).unwrap().transformed_border_rect();
        // Parent is at (0, 20), translated by (+50, +25) and scaled by 2 around (0, 0).
        // Child at (10, 5) size (20, 15) maps to (50 + 20, 20 + 25 + 10) = (70, 55), size (40, 30).
        assert!((x - 70.0).abs() < 0.5, "expected x≈70, got {x}");
        assert!((y - 55.0).abs() < 0.5, "expected y≈55, got {y}");
        assert!((w - 40.0).abs() < 0.5, "expected w≈40, got {w}");
        assert!((h - 30.0).abs() < 0.5, "expected h≈30, got {h}");
    }

    #[test]
    fn pointer_events_none_overlay_allows_passthrough_and_auto_descendant() {
        use crate::html_parser::HtmlDocument;
        use crate::traits_src::shell::Viewport;

        let html = r#"<!doctype html><html><body style="margin:0;height:600px">
            <a id="card" href="/packs/ai-toolkit" style="display:block;position:absolute;left:300px;top:100px;width:240px;height:140px">AI Toolkit</a>
            <div id="overlay" style="position:fixed;inset:0;z-index:40;pointer-events:none">
                <div id="float" style="position:absolute;inset:0;pointer-events:none">
                    <div id="sidebar" style="pointer-events:auto;position:absolute;left:10px;top:100px;width:160px;height:200px">Sidebar</div>
                </div>
            </div>
        </body></html>"#;
        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport::new(900, 600, 1.0, Default::default())),
                ..Default::default()
            },
        );
        doc.resolve(0.0);

        let overlay_id = doc.query_selector("#overlay").unwrap().unwrap();
        let card_id = doc.query_selector("#card").unwrap().unwrap();
        let sidebar_id = doc.query_selector("#sidebar").unwrap().unwrap();

        let overlay_rect = doc.get_node(overlay_id).unwrap().transformed_border_rect();
        assert!(
            overlay_rect.2 >= 899.0 && overlay_rect.3 >= 599.0,
            "overlay should actually span the viewport over #card (got {overlay_rect:?})"
        );

        let hit_card = doc.hit(400.0, 160.0).expect("card should be hit through overlay");
        let card_chain = doc.node_chain(hit_card.node_id);
        assert!(
            card_chain.contains(&card_id),
            "expected click through pointer-events:none overlay to hit #card, got node {} (chain {:?})",
            hit_card.node_id,
            card_chain
        );

        let hit_sidebar = doc.hit(80.0, 160.0).expect("pointer-events:auto child should be hit");
        let sidebar_chain = doc.node_chain(hit_sidebar.node_id);
        assert!(
            sidebar_chain.contains(&sidebar_id),
            "expected pointer-events:auto descendant #sidebar to remain hittable, got node {} (chain {:?})",
            hit_sidebar.node_id,
            sidebar_chain
        );
    }

    #[test]
    fn grid_auto_fill_minmax_min_percent_rem_produces_multi_column_layout() {
        use crate::html_parser::HtmlDocument;
        use crate::traits_src::shell::Viewport;

        let html = r#"<!doctype html><html><body style="margin:0;font-size:16px">
            <div style="display:grid;width:960px;gap:16px;grid-template-columns:repeat(auto-fill,minmax(min(100%,17rem),1fr))">
                <div id="c1" style="height:80px">One</div>
                <div id="c2" style="height:80px">Two</div>
                <div id="c3" style="height:80px">Three</div>
            </div>
        </body></html>"#;
        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport::new(1000, 600, 1.0, Default::default())),
                ..Default::default()
            },
        );
        doc.resolve(0.0);

        let c1 = doc.get_node(doc.query_selector("#c1").unwrap().unwrap()).unwrap().transformed_border_rect();
        let c2 = doc.get_node(doc.query_selector("#c2").unwrap().unwrap()).unwrap().transformed_border_rect();
        let c3 = doc.get_node(doc.query_selector("#c3").unwrap().unwrap()).unwrap().transformed_border_rect();

        assert!((c1.1 - c2.1).abs() < 1.0 && (c2.1 - c3.1).abs() < 1.0, "expected 3 cards on same row: c1={c1:?} c2={c2:?} c3={c3:?}");
        assert!(c2.0 > c1.0 + 250.0 && c3.0 > c2.0 + 250.0, "expected 3 horizontal columns: c1={c1:?} c2={c2:?} c3={c3:?}");
        assert!(c1.2 < 350.0, "expected card width ~309px instead of full-width single column, got {}", c1.2);
    }

    #[test]
    fn cursor_handles_links_buttons_inputs_explicit_default_and_none() {
        use crate::CursorIcon;
        use crate::html_parser::HtmlDocument;
        use crate::traits_src::shell::Viewport;

        let html = r#"<!doctype html><html><body style="margin:0">
            <a id="lnk" href="/packs" style="display:block;position:absolute;left:10px;top:10px;width:120px;height:36px"><span id="lnk-span">Marketplace</span></a>
            <button id="btn" style="position:absolute;left:10px;top:60px;width:120px;height:36px">Action</button>
            <button id="dis" disabled style="position:absolute;left:10px;top:110px;width:120px;height:36px">Disabled</button>
            <input id="txt" type="text" value="abc" style="position:absolute;left:10px;top:160px;width:120px;height:36px" />
            <a id="def" href="/y" style="display:block;position:absolute;left:10px;top:210px;width:120px;height:36px;cursor:default">Plain</a>
            <div id="none" style="position:absolute;left:10px;top:260px;width:120px;height:36px;cursor:none">NoCursor</div>
        </body></html>"#;
        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport::new(600, 400, 1.0, Default::default())),
                ..Default::default()
            },
        );
        doc.resolve(0.0);

        doc.set_hover_to(40.0, 25.0);
        assert_eq!(doc.get_cursor(), Some(CursorIcon::Pointer), "link + child span should show Pointer");

        doc.set_hover_to(40.0, 75.0);
        assert_eq!(doc.get_cursor(), Some(CursorIcon::Pointer), "button should show Pointer");

        doc.set_hover_to(40.0, 125.0);
        assert_eq!(doc.get_cursor(), Some(CursorIcon::NotAllowed), "disabled button should show NotAllowed");

        doc.set_hover_to(40.0, 175.0);
        assert_eq!(doc.get_cursor(), Some(CursorIcon::Text), "text input should show Text");

        doc.set_hover_to(40.0, 225.0);
        assert_eq!(doc.get_cursor(), Some(CursorIcon::Default), "explicit cursor:default should override link pointer");

        doc.set_hover_to(40.0, 275.0);
        assert_eq!(doc.get_cursor(), Some(CursorIcon::Default), "cursor:none should not panic");
    }

    #[test]
    fn css_rotate_and_scale_properties_use_radians_and_preserve_hidpi() {
        use crate::html_parser::HtmlDocument;
        use crate::traits_src::shell::Viewport;

        let html = r#"<!doctype html><html><body style="margin:0">
            <div id="rot" style="width:20px;height:20px;rotate:180deg"></div>
            <div id="sc" style="width:20px;height:20px;scale:1.5"></div>
            <select id="sel" style="padding:4px 8px;height:36px"><option>Normal</option></select>
        </body></html>"#;
        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport::new(600, 400, 1.0, Default::default())),
                ..Default::default()
            },
        );
        doc.resolve(0.0);

        let ref_box = euclid::Rect::new(
            euclid::Point2D::new(style::values::computed::CSSPixelLength::new(0.0), style::values::computed::CSSPixelLength::new(0.0)),
            euclid::Size2D::new(style::values::computed::CSSPixelLength::new(20.0), style::values::computed::CSSPixelLength::new(20.0)),
        );

        let rot_node = doc.get_node(doc.query_selector("#rot").unwrap().unwrap()).unwrap();
        let rot_m = crate::resolve_2d_transform(rot_node.primary_styles().unwrap().get_box(), ref_box, 1.0)
            .expect("rotate:180deg should produce transform");
        let c = rot_m.as_coeffs();
        // cos(pi) = -1, sin(pi) = 0
        assert!((c[0] + 1.0).abs() < 1e-4 && c[1].abs() < 1e-4 && c[2].abs() < 1e-4 && (c[3] + 1.0).abs() < 1e-4,
            "rotate:180deg should rotate by pi radians, got {c:?}");

        let sc_node = doc.get_node(doc.query_selector("#sc").unwrap().unwrap()).unwrap();
        // Passing HiDPI scale=2.0 must NOT double CSS `scale: 1.5` to 3.0.
        let sc_m = crate::resolve_2d_transform(sc_node.primary_styles().unwrap().get_box(), ref_box, 2.0)
            .expect("scale:1.5 should produce transform");
        let sc_c = sc_m.as_coeffs();
        assert!((sc_c[0] - 1.5).abs() < 1e-4 && (sc_c[3] - 1.5).abs() < 1e-4,
            "scale:1.5 must remain 1.5 even at scale=2.0, got {sc_c:?}");

        let sel_node = doc.get_node(doc.query_selector("#sel").unwrap().unwrap()).unwrap();
        assert!(
            sel_node.final_layout.padding.right >= 23.9,
            "native <select> should reserve >=24px right padding for chevron, got {}",
            sel_node.final_layout.padding.right
        );
    }
}
