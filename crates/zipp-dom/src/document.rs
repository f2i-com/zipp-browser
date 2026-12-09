//! The core document model.
//!
//! This module defines [`BaseDocument`], the central data structure of the DOM engine.
//! It owns the node tree, the Stylo stylist, Parley font/layout contexts, viewport state,
//! and all event/interaction tracking. Higher-level wrappers (e.g. `HtmlDocument`,
//! `DioxusDocument`) embed a `BaseDocument` and implement the [`Document`] trait so that
//! the shell can drive them uniformly.

use crate::events::{DragMode, ScrollAnimationState, handle_dom_event};
use crate::font_metrics::DomFontMetricsImpl;
use crate::layout::construct::ConstructionTask;
use crate::layout::damage::ALL_DAMAGE;
use crate::mutator::ViewportMut;
use crate::net::{
    Resource, ResourceHandler, ResourceLoadResponse, StylesheetHandler, StylesheetLoader,
};
use crate::node::{ImageData, NodeFlags, RasterImageData, SpecialElementData, Status, TextBrush};
use crate::selection::TextSelection;
use crate::stylo_to_cursor_icon::stylo_to_cursor_icon;
use crate::traversal::TreeTraverser;
use crate::url::DocumentUrl;
use crate::util::ImageType;
use crate::{
    DEFAULT_CSS, DocumentConfig, DocumentMutator, DummyHtmlParserProvider, ElementData,
    EventDriver, HtmlParserProvider, Node, NodeData, NoopEventHandler, TextNodeData,
};
use crate::traits_src::devtools::DevtoolSettings;
use crate::traits_src::events::{ScrollEvent, DomEvent, DomEventData, HitResult, UiEvent};
use crate::traits_src::navigation::{DummyNavigationProvider, NavigationProvider};
use crate::traits_src::net::{DummyNetProvider, NetProvider, Request};
use crate::traits_src::shell::{ColorScheme, DummyShellProvider, ShellProvider, Viewport};
use cursor_icon::CursorIcon;
use linebender_resource_handle::Blob;
use markup5ever::local_name;
use parley::{FontContext, PlainEditorDriver};
use selectors::{Element, matching::QuirksMode};
use slab::Slab;
use std::any::Any;
use std::cell::RefCell;
use std::collections::{BTreeMap, Bound, HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, RwLockReadGuard, RwLockWriteGuard};
use std::task::Context as TaskContext;
use std::time::Instant;
use style::Atom;
use style::animation::DocumentAnimationSet;
use style::attr::{AttrIdentifier, AttrValue};
use style::data::{ElementData as StyloElementData, ElementStyles};
use style::media_queries::MediaType;
use style::properties::ComputedValues;
use style::properties::style_structs::Font;
use style::queries::values::PrefersColorScheme;
use style::selector_parser::ServoElementSnapshot;
use style::servo_arc::Arc as ServoArc;
use style::values::GenericAtomIdent;
use style::values::computed::Overflow;
use style::{
    device::Device,
    dom::{TDocument, TNode},
    media_queries::MediaList,
    selector_parser::SnapshotMap,
    shared_lock::{SharedRwLock, StylesheetGuards},
    stylesheets::{AllowImportRules, DocumentStyleSheet, Origin, Stylesheet},
    stylist::Stylist,
};
use url::Url;

#[cfg(feature = "parallel-construct")]
use thread_local::ThreadLocal;

/// Parse an HTML `media="..."` query attribute into a Stylo [`MediaList`].
pub(crate) fn parse_media_list(
    media: Option<&str>,
    url_data: &style::stylesheets::UrlExtraData,
) -> MediaList {
    let Some(raw) = media.map(str::trim).filter(|s| !s.is_empty()) else {
        return MediaList::empty();
    };
    let namespaces = style::stylesheets::Namespaces::default();
    let context = style::parser::ParserContext::new(
        Origin::Author,
        url_data,
        None,
        style_traits::ParsingMode::DEFAULT,
        QuirksMode::NoQuirks,
        std::borrow::Cow::Borrowed(&namespaces),
        None,
        None,
    );
    let mut input = cssparser::ParserInput::new(raw);
    let mut parser = cssparser::Parser::new(&mut input);
    MediaList::parse(&context, &mut parser)
}

// ===========================================================================
// Document guard types
// ===========================================================================

/// An immutable borrow guard over a [`BaseDocument`].
///
/// Abstracts over different ownership models (`&`, `RefCell`, `RwLock`, `Mutex`)
/// so callers can work with any wrapper uniformly.
pub enum DocGuard<'a> {
    Ref(&'a BaseDocument),
    RefCell(std::cell::Ref<'a, BaseDocument>),
    RwLock(RwLockReadGuard<'a, BaseDocument>),
    Mutex(MutexGuard<'a, BaseDocument>),
}

impl Deref for DocGuard<'_> {
    type Target = BaseDocument;
    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Ref(base_document) => base_document,
            Self::RefCell(refcell_guard) => refcell_guard,
            Self::RwLock(rw_lock_read_guard) => rw_lock_read_guard,
            Self::Mutex(mutex_guard) => mutex_guard,
        }
    }
}

/// A mutable borrow guard over a [`BaseDocument`].
///
/// See [`DocGuard`] for the immutable counterpart.
pub enum DocGuardMut<'a> {
    Ref(&'a mut BaseDocument),
    RefCell(std::cell::RefMut<'a, BaseDocument>),
    RwLock(RwLockWriteGuard<'a, BaseDocument>),
    Mutex(MutexGuard<'a, BaseDocument>),
}

impl Deref for DocGuardMut<'_> {
    type Target = BaseDocument;
    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Ref(base_document) => base_document,
            Self::RefCell(refcell_guard) => refcell_guard,
            Self::RwLock(rw_lock_read_guard) => rw_lock_read_guard,
            Self::Mutex(mutex_guard) => mutex_guard,
        }
    }
}

impl DerefMut for DocGuardMut<'_> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Self::Ref(base_document) => base_document,
            Self::RefCell(refcell_guard) => &mut *refcell_guard,
            Self::RwLock(rw_lock_read_guard) => &mut *rw_lock_read_guard,
            Self::Mutex(mutex_guard) => &mut *mutex_guard,
        }
    }
}

// ===========================================================================
// Document trait
// ===========================================================================

/// Abstraction over wrappers around [`BaseDocument`] to allow for them all to
/// be driven by the shell.
pub trait Document: Any + 'static {
    /// Obtain an immutable guard over the underlying [`BaseDocument`].
    fn inner(&self) -> DocGuard<'_>;

    /// Obtain a mutable guard over the underlying [`BaseDocument`].
    fn inner_mut(&mut self) -> DocGuardMut<'_>;

    /// Update the [`Document`] in response to a [`UiEvent`] (click, keypress, etc).
    /// Run the page's next animation frame, if it draws frame by frame; true
    /// while it wants more (see `EventHandler::animation_frame`).
    fn animation_frame(&mut self) -> bool {
        false
    }

    /// Run the page's due background work (`EventHandler::run_tasks`); when
    /// it next has some, if ever.
    fn run_tasks(&mut self) -> Option<std::time::Instant> {
        None
    }

    fn handle_ui_event(&mut self, event: UiEvent) {
        let mut doc = self.inner_mut();
        let mut driver = EventDriver::new(&mut *doc, NoopEventHandler);
        driver.handle_ui_event(event);
    }

    /// Poll any pending async operations and flush changes to the underlying [`BaseDocument`].
    ///
    /// Returns `true` if more work is pending.
    fn poll(&mut self, task_context: Option<TaskContext>) -> bool {
        // Default implementation does nothing
        let _ = task_context;
        false
    }

    /// Get the [`Document`]'s unique id.
    fn id(&self) -> usize {
        self.inner().id
    }
}

// ---------------------------------------------------------------------------
// Document trait implementations
// ---------------------------------------------------------------------------

/// A thin wrapper that owns a [`BaseDocument`] and implements [`Document`].
pub struct PlainDocument(pub BaseDocument);
impl Document for PlainDocument {
    fn inner(&self) -> DocGuard<'_> {
        DocGuard::Ref(&self.0)
    }
    fn inner_mut(&mut self) -> DocGuardMut<'_> {
        DocGuardMut::Ref(&mut self.0)
    }
}

impl Document for BaseDocument {
    fn inner(&self) -> DocGuard<'_> {
        DocGuard::Ref(self)
    }
    fn inner_mut(&mut self) -> DocGuardMut<'_> {
        DocGuardMut::Ref(self)
    }
}

impl Document for Rc<RefCell<BaseDocument>> {
    fn inner(&self) -> DocGuard<'_> {
        DocGuard::RefCell(self.borrow())
    }

    fn inner_mut(&mut self) -> DocGuardMut<'_> {
        DocGuardMut::RefCell(self.borrow_mut())
    }
}

// ===========================================================================
// Document events
// ===========================================================================

/// An event delivered to a document via its internal MPSC channel.
pub enum DocumentEvent {
    /// A network resource has finished loading (or failed).
    ResourceLoad(ResourceLoadResponse),
}

// ===========================================================================
// BaseDocument
// ===========================================================================

/// The core document structure that owns the DOM tree and all associated state.
///
/// `BaseDocument` is not intended to be used directly by end-users in most cases.
/// Instead, use one of the wrapper types that implement [`Document`].
pub struct BaseDocument {
    /// Unique identifier for this document instance.
    id: usize,

    // ----- Configuration -----

    /// Base URL for resolving linked resources (stylesheets, images, fonts, etc).
    pub(crate) url: DocumentUrl,
    /// Whether the first `<base href="...">` element has already overridden `url`.
    pub(crate) base_href_applied: bool,
    /// Devtool settings. Currently used to render debug overlays.
    pub(crate) devtool_settings: DevtoolSettings,
    /// Viewport details such as the dimensions, HiDPI scale, and zoom factor.
    pub(crate) viewport: Viewport,
    /// Current scroll offset within the viewport.
    pub(crate) viewport_scroll: crate::Point<f64>,

    // ----- Event channel -----

    /// Sender half of the document event channel.
    pub(crate) tx: Sender<DocumentEvent>,
    /// Receiver half of the document event channel.
    /// Temporarily taken (`Option::take`) while processing events to avoid borrow conflicts.
    pub(crate) rx: Option<Receiver<DocumentEvent>>,

    // ----- Node tree -----

    /// A slab-backed tree of nodes.
    ///
    /// We box the slab to guarantee pointer stability for the nodes it creates.
    /// There is no way to create the tree -- publicly or privately -- that would
    /// invalidate that invariant.
    pub(crate) nodes: Box<Slab<Node>>,

    // ----- Stylo state -----

    /// The Stylo CSS engine (stylist).
    pub(crate) stylist: Stylist,
    /// Active CSS animations.
    pub(crate) animations: DocumentAnimationSet,
    /// Stylo shared read/write lock for stylesheet data.
    pub(crate) guard: SharedRwLock,
    /// Stylo invalidation snapshot map. Populated before mutating nodes.
    pub(crate) snapshots: SnapshotMap,

    // ----- Parley text contexts -----

    /// A Parley font context (shared across threads via Arc<Mutex>).
    pub(crate) font_ctx: Arc<Mutex<parley::FontContext>>,
    /// Thread-and-document-local copies of the font context (parallel-construct only).
    #[cfg(feature = "parallel-construct")]
    pub(crate) thread_font_contexts: ThreadLocal<RefCell<Box<FontContext>>>,
    /// A Parley layout context for text shaping.
    pub(crate) layout_ctx: parley::LayoutContext<TextBrush>,

    // ----- Interaction state -----

    /// The node which is currently hovered (if any).
    pub(crate) hover_node_id: Option<usize>,
    /// Whether the currently hovered node is a text node/span.
    pub(crate) hover_node_is_text: bool,
    /// The node which is currently focused (if any).
    pub(crate) focus_node_id: Option<usize>,
    /// The node currently holding Pointer Lock (if any).
    pub(crate) pointer_lock_node_id: Option<usize>,
    /// The node which is currently active (mousedown, if any).
    pub(crate) active_node_id: Option<usize>,
    /// The animation time of the last style and layout pass (`resolve`), for
    /// a pass that has to run between frames.
    pub(crate) animation_time: f64,
    /// Where the pointer last was, in page coordinates: what it is over is
    /// found again there when the page's body is replaced under it.
    pub(crate) last_pointer: Option<(f32, f32)>,
    /// The node which received a mousedown event (if any).
    pub(crate) mousedown_node_id: Option<usize>,
    /// The last time a mousedown was made (for double-click detection).
    pub(crate) last_mousedown_time: Option<Instant>,
    /// The position where mousedown occurred (for selection drags and double-click detection).
    pub(crate) mousedown_position: taffy::Point<f32>,
    /// How many clicks have been made in quick succession.
    pub(crate) click_count: u16,
    /// The page cancelled the last pointer down: focus stays where it is,
    /// and the click that follows does not move it either.
    pub(crate) pointerdown_prevented: bool,
    /// Whether we're currently in a text selection drag (moved 2px+ from mousedown).
    pub(crate) drag_mode: DragMode,
    /// Whether and what kind of scroll animation is currently in progress.
    pub(crate) scroll_animation: ScrollAnimationState,

    /// Text selection state (for non-input text).
    pub(crate) text_selection: TextSelection,

    // ----- Animation flags -----

    // TODO: collapse animating state into a bitflags
    /// Whether there are active CSS animations/transitions (triggers continuous re-render).
    pub(crate) has_active_animations: bool,
    /// Whether there is a `<canvas>` element in the DOM (triggers continuous re-render).
    pub(crate) has_canvas: bool,
    /// Whether there are sub-documents that are animating (triggers continuous re-render).
    pub(crate) subdoc_is_animating: bool,
    /// `<canvas>` node IDs whose pixel buffer updated since the last paint
    /// (enables desktop partial-damage canvas repaints without re-rasterizing chrome/DOM).
    pub(crate) dirty_canvas_nodes: Vec<usize>,
    /// Whether any live node in the latest style flush declared `container-type: size|inline-size`.
    pub(crate) has_container_query_nodes: bool,
    /// Whether the previous layout had any container-query nodes (so removing the last one still updates).
    pub(crate) had_container_query_nodes: bool,
    /// Node IDs currently holding non-empty `stacking_context` hoisted children.
    pub(crate) hoisted_stacking_roots: Vec<usize>,
    /// True after a DOM mutation / body replacement until `BaseDocument::resolve()` runs.
    /// Stored on `BaseDocument` (not `HtmlDocument`) so shell-driven `inner.resolve()`
    /// clears it and avoids redundant back-to-back resolves.
    pub(crate) layout_stale: bool,
    /// Monotonic counter incremented whenever layout geometry, viewport size, or
    /// scroll offsets change (lets JS cache `getBoundingClientRect()` with zero
    /// host roundtrips on frames where geometry did not move).
    pub(crate) layout_epoch: u64,
    /// True when the layout tree structure (element insertion/removal, box type,
    /// or `position`/containing-block) may have changed and requires
    /// `reparent_out_of_flow_children`. Pure in-place text edits leave this false.
    pub(crate) oof_structure_dirty: bool,
    /// Containing-block `layout_parent` IDs that previously adopted an out-of-flow
    /// element which was mutated or removed and must re-collect their `layout_children`.
    #[cfg(feature = "incremental")]
    pub(crate) dirty_oof_ancestors: Vec<usize>,

    // ----- Lookup maps -----

    /// Map of element DOM IDs to node slab keys for fast lookups.
    pub(crate) nodes_to_id: HashMap<String, usize>,
    /// Incremental index of `data-flid` attribute values -> node slab keys for O(1) patch lookup.
    pub(crate) flid_to_node: HashMap<u32, usize>,
    /// Map of `<style>` and `<link>` node IDs to their associated stylesheet.
    pub(crate) nodes_to_stylesheet: BTreeMap<usize, DocumentStyleSheet>,
    /// Extracted SVG presentation CSS rules (`fill`, `stroke`, etc.) per stylesheet node.
    pub(crate) svg_css_by_node: BTreeMap<usize, String>,
    /// Cached concatenation of `svg_css_by_node` (rebuilt only when stylesheets change).
    pub(crate) cached_svg_css: String,
    /// User-agent stylesheets, keyed by the raw CSS string.
    pub(crate) ua_stylesheets: HashMap<String, DocumentStyleSheet>,
    /// Map from form control node IDs to their associated form node IDs.
    pub(crate) controls_to_form: HashMap<usize, usize>,
    /// Nodes that contain sub-documents (e.g. iframes).
    pub(crate) sub_document_nodes: HashSet<usize>,
    /// Set of changed nodes for updating the accessibility tree.
    pub(crate) changed_nodes: HashSet<usize>,
    /// Deferred inline-layout construction tasks.
    pub(crate) deferred_construction_nodes: Vec<ConstructionTask>,

    // ----- Image caching -----

    /// Cache of loaded images, keyed by URL. Allows reusing images across multiple
    /// elements without re-fetching from the network.
    pub image_cache: HashMap<String, ImageData>,

    /// Tracks in-flight image requests. When an image is being fetched, additional
    /// requests for the same URL are queued here instead of starting new fetches.
    /// Value is a list of (node_id, image_type) pairs waiting for the image.
    pub pending_images: HashMap<String, Vec<(usize, ImageType)>>,

    /// Tracks in-flight "critical" resources (e.g. stylesheets linked from the `<head>`).
    pub(crate) pending_critical_resources: HashSet<usize>,

    /// `(url, family)` `@font-face` fonts already requested by this document (deduplicates
    /// identical Google Fonts / multi-stylesheet declarations before hitting the network).
    pub(crate) requested_fonts: HashSet<(String, Option<String>)>,

    /// `(url, family)` `@font-face` fonts already registered into `font_ctx` (including fonts
    /// inherited via `clone_config_for_navigation`), avoiding redundant registration and relayouts.
    pub(crate) registered_fonts: HashSet<(String, Option<String>)>,

    /// `@font-face` rules whose `unicode-range` did not match document text yet;
    /// re-checked on-demand so unused subsets (e.g. Cyrillic/Greek/Vietnamese on
    /// Latin-only pages) are never downloaded unless matching characters appear.
    pub(crate) deferred_font_faces: Vec<crate::net::DeferredFontFace>,
    /// Incremental set of codepoints seen in rendered document text so
    /// `check_deferred_fonts()` never has to rescan the full DOM slab on edits.
    pub(crate) seen_codepoints: crate::net::DocCodepoints,
    /// Set when previously-unseen codepoints appear so `check_deferred_fonts()`
    /// avoids work on hover/scroll/animation resolves and ASCII-only typing.
    pub(crate) text_content_dirty: bool,

    // ----- Service providers -----

    /// Network provider for fetching remote assets.
    pub net_provider: Arc<dyn NetProvider>,
    /// Navigation provider for handling link clicks and form submissions.
    pub navigation_provider: Arc<dyn NavigationProvider>,
    /// Shell provider for redraw requests, clipboard access, cursor changes, etc.
    pub shell_provider: Arc<dyn ShellProvider>,
    /// Plays `<video>`; `None` where playback is unavailable (posters only).
    pub media_provider: Option<Arc<dyn crate::traits_src::media::MediaProvider>>,
    /// HTML parser provider for `setInnerHTML` and similar operations.
    pub html_parser_provider: Arc<dyn HtmlParserProvider>,
}

// ===========================================================================
// Device construction helper
// ===========================================================================

/// Create a Stylo [`Device`] from the current viewport and font context.
pub(crate) fn make_device(viewport: &Viewport, font_ctx: Arc<Mutex<FontContext>>) -> Device {
    let width = viewport.window_size.0 as f32 / viewport.scale();
    let height = viewport.window_size.1 as f32 / viewport.scale();
    let viewport_size = euclid::Size2D::new(width, height);
    let device_pixel_ratio = euclid::Scale::new(viewport.scale());

    Device::new(
        MediaType::screen(),
        selectors::matching::QuirksMode::NoQuirks,
        viewport_size,
        device_pixel_ratio,
        Box::new(DomFontMetricsImpl { font_ctx }),
        ComputedValues::initial_values_with_font_override(Font::initial_values()),
        match viewport.color_scheme {
            ColorScheme::Light => PrefersColorScheme::Light,
            ColorScheme::Dark => PrefersColorScheme::Dark,
        },
    )
}

// ===========================================================================
// BaseDocument implementation
// ===========================================================================

impl BaseDocument {
    // -----------------------------------------------------------------------
    // Construction
    // -----------------------------------------------------------------------

    /// Create a new (empty) [`BaseDocument`] with the specified configuration.
    pub fn new(config: DocumentConfig) -> Self {
        static ID_GENERATOR: AtomicUsize = AtomicUsize::new(1);

        let id = ID_GENERATOR.fetch_add(1, Ordering::SeqCst);

        #[allow(unused_mut)]
        let mut font_ctx = config.font_ctx.unwrap_or_else(|| {
            use parley::fontique::{Collection, CollectionOptions, SourceCache};
            let mut font_ctx = FontContext {
                source_cache: SourceCache::new_shared(),
                collection: Collection::new(CollectionOptions {
                    shared: false,
                    system_fonts: true,
                }),
            };
            font_ctx
                .collection
                .register_fonts(Blob::new(Arc::new(crate::BULLET_FONT) as _), None);
            // A document built without a caller-supplied font context still
            // needs a guaranteed `serif`/`sans-serif`/`monospace`.
            crate::register_embedded_fonts(&mut font_ctx.collection);
            font_ctx
        });
        #[cfg(feature = "parallel-construct")]
        {
            font_ctx.source_cache.make_shared();
            font_ctx.collection.make_shared();
        }
        let font_ctx = Arc::new(Mutex::new(font_ctx));

        // Make sure we turn on stylo features *before* creating the Stylist
        style_config::set_pref!("layout.grid.enabled", true);
        style_config::set_pref!("layout.unimplemented", true);
        style_config::set_pref!("layout.columns.enabled", true);
        // Container queries: `container-type`, `@container` and the `cq*`
        // lengths (third_party/stylo/ZIPP_PATCHES.md); sizes from layout.
        style_config::set_pref!("layout.container-queries.enabled", true);
        style_config::set_pref!("layout.threads", -1);
        // Variable fonts. Google Fonts serves most modern faces as variable
        // (Bricolage Grotesque ships an `opsz` axis, for one), so leaving these
        // off makes `font-variation-settings` and the `@font-face` variation
        // descriptors unparseable — the face is then dropped and a system font
        // substituted, which changes every glyph, advance and line break.
        //
        // BOTH names are needed. stylo gates the longhands on its `servo_pref`
        // (`layout.variable_fonts.enabled`, longhands.toml:1049) but `font_face.rs`
        // reads the Gecko name directly (`layout.css.font-variations.enabled`,
        // font_face.rs:579) regardless of build. Setting one leaves the other half
        // of the feature disabled.
        style_config::set_pref!("layout.variable_fonts.enabled", true);
        style_config::set_pref!("layout.css.font-variations.enabled", true);
        // Modern CSS syntax/at-rules: `content: "★" / ""` alt-text, `@scope`,
        // `@starting-style`, `@container style(...)`, and `@font-face tech(...)`.
        style_config::set_pref!("layout.css.content.alt-text.enabled", true);
        style_config::set_pref!("layout.css.at-scope.enabled", true);
        style_config::set_pref!("layout.css.starting-style-at-rules.enabled", true);
        style_config::set_pref!("layout.css.style-queries.enabled", true);
        style_config::set_pref!("layout.css.font-tech.enabled", true);

        let viewport = config.viewport.unwrap_or_default();
        let device = make_device(&viewport, font_ctx.clone());
        let stylist = Stylist::new(device, QuirksMode::NoQuirks);
        let snapshots = SnapshotMap::new();
        let nodes = Box::new(Slab::new());
        let guard = SharedRwLock::new();
        let nodes_to_id = HashMap::new();

        let base_url = config
            .base_url
            .and_then(|url| DocumentUrl::from_str(&url).ok())
            .unwrap_or_default();

        let net_provider = config
            .net_provider
            .unwrap_or_else(|| Arc::new(DummyNetProvider));
        let navigation_provider = config
            .navigation_provider
            .unwrap_or_else(|| Arc::new(DummyNavigationProvider));
        let shell_provider = config
            .shell_provider
            .unwrap_or_else(|| Arc::new(DummyShellProvider));
        let html_parser_provider = config
            .html_parser_provider
            .unwrap_or_else(|| Arc::new(DummyHtmlParserProvider));
        let media_provider = config.media_provider;

        let (tx, rx) = channel();

        let mut doc = Self {
            id,
            tx,
            rx: Some(rx),

            guard,
            nodes,
            stylist,
            animations: DocumentAnimationSet::default(),
            snapshots,
            nodes_to_id,
            flid_to_node: HashMap::new(),
            viewport,
            devtool_settings: DevtoolSettings::default(),
            viewport_scroll: crate::Point::ZERO,
            url: base_url,
            base_href_applied: false,
            ua_stylesheets: HashMap::new(),
            nodes_to_stylesheet: BTreeMap::new(),
            svg_css_by_node: BTreeMap::new(),
            cached_svg_css: String::new(),
            font_ctx,
            #[cfg(feature = "parallel-construct")]
            thread_font_contexts: ThreadLocal::new(),
            layout_ctx: parley::LayoutContext::new(),

            hover_node_id: None,
            hover_node_is_text: false,
            focus_node_id: None,
            pointer_lock_node_id: None,
            active_node_id: None,
            animation_time: 0.0,
            last_pointer: None,
            mousedown_node_id: None,
            has_active_animations: false,
            subdoc_is_animating: false,
            dirty_canvas_nodes: Vec::new(),
            has_container_query_nodes: false,
            had_container_query_nodes: false,
            hoisted_stacking_roots: Vec::new(),
            layout_stale: false,
            layout_epoch: 1,
            oof_structure_dirty: true,
            #[cfg(feature = "incremental")]
            dirty_oof_ancestors: Vec::new(),
            has_canvas: false,
            sub_document_nodes: HashSet::new(),
            changed_nodes: HashSet::new(),
            deferred_construction_nodes: Vec::new(),
            image_cache: HashMap::new(),
            pending_images: HashMap::new(),
            pending_critical_resources: HashSet::new(),
            requested_fonts: config.preloaded_fonts.clone(),
            registered_fonts: config.preloaded_fonts,
            deferred_font_faces: Vec::new(),
            seen_codepoints: crate::net::DocCodepoints::default(),
            text_content_dirty: false,
            controls_to_form: HashMap::new(),
            net_provider,
            navigation_provider,
            shell_provider,
            media_provider,
            html_parser_provider,
            last_mousedown_time: None,
            mousedown_position: taffy::Point::ZERO,
            click_count: 0,
            pointerdown_prevented: false,
            drag_mode: DragMode::None,
            scroll_animation: ScrollAnimationState::None,
            text_selection: TextSelection::default(),
        };

        // Initialise document with root Document node
        doc.create_node(NodeData::Document);
        doc.root_node_mut().flags.insert(NodeFlags::IS_IN_DOCUMENT);

        match config.ua_stylesheets {
            Some(stylesheets) => {
                for ss in &stylesheets {
                    doc.add_user_agent_stylesheet(ss);
                }
            }
            None => doc.add_user_agent_stylesheet(DEFAULT_CSS),
        }

        // Stylo data on the root node container is needed to render the node
        let stylo_element_data = StyloElementData {
            styles: ElementStyles {
                primary: Some(
                    ComputedValues::initial_values_with_font_override(Font::initial_values())
                        .to_arc(),
                ),
                ..Default::default()
            },
            ..Default::default()
        };
        let stylo_data = &mut doc.root_node_mut().stylo_element_data;
        *stylo_data.ensure_init_mut() = stylo_element_data;

        doc
    }

    // -----------------------------------------------------------------------
    // Provider setters
    // -----------------------------------------------------------------------

    /// Set the document's networking provider.
    pub fn set_net_provider(&mut self, net_provider: Arc<dyn NetProvider>) {
        self.net_provider = net_provider;
    }

    /// Set the document's navigation provider.
    pub fn set_navigation_provider(&mut self, navigation_provider: Arc<dyn NavigationProvider>) {
        self.navigation_provider = navigation_provider;
    }

    /// Set the document's shell provider (propagating recursively to mounted sub-documents).
    pub fn set_shell_provider(&mut self, shell_provider: Arc<dyn ShellProvider>) {
        self.update_media_shell_providers(&shell_provider);
        let sub_ids: Vec<usize> = self.sub_document_nodes.iter().copied().collect();
        for id in sub_ids {
            if let Some(sub_doc) = self.nodes.get_mut(id).and_then(|n| n.subdoc_mut()) {
                sub_doc.inner_mut().set_shell_provider(shell_provider.clone());
            }
        }
        self.shell_provider = shell_provider;
    }

    /// Set the document's HTML parser provider.
    pub fn set_html_parser_provider(&mut self, html_parser_provider: Arc<dyn HtmlParserProvider>) {
        self.html_parser_provider = html_parser_provider;
    }

    /// Set the base URL for resolving relative resource links.
    pub fn set_base_url(&mut self, url: &str) {
        if let Ok(parsed) = Url::parse(url) {
            self.url = DocumentUrl::from(parsed);
        }
    }

    /// Return the document's current base URL string.
    pub fn base_url(&self) -> &str {
        self.url.as_str()
    }

    /// Clone the document's Parley font context (sharing its font collection)
    /// for creating child sub-documents such as `<iframe>`s.
    pub fn clone_font_ctx(&self) -> parley::FontContext {
        self.font_ctx.lock().unwrap().clone()
    }

    // -----------------------------------------------------------------------
    // Accessors
    // -----------------------------------------------------------------------

    /// Get a reference to the Stylo shared lock.
    pub fn guard(&self) -> &SharedRwLock {
        &self.guard
    }

    /// Get a reference to the node slab (the DOM tree).
    pub fn tree(&self) -> &Slab<Node> {
        &self.nodes
    }

    /// Get this document's unique ID.
    pub fn id(&self) -> usize {
        self.id
    }

    /// Look up a node by its slab key.
    pub fn get_node(&self, node_id: usize) -> Option<&Node> {
        self.nodes.get(node_id)
    }

    /// Look up a node mutably by its slab key.
    pub fn get_node_mut(&mut self, node_id: usize) -> Option<&mut Node> {
        self.nodes.get_mut(node_id)
    }

    /// Get the currently focused node ID, falling back to the root element.
    pub fn get_focussed_node_id(&self) -> Option<usize> {
        self.focus_node_id
            .or(self.try_root_element().map(|el| el.id))
    }

    /// Create a [`DocumentMutator`] for batch DOM mutations.
    pub fn mutate<'doc>(&'doc mut self) -> DocumentMutator<'doc> {
        DocumentMutator::new(self)
    }

    /// Dispatch a DOM event through the event handling pipeline.
    pub fn handle_dom_event<F: FnMut(DomEvent)>(
        &mut self,
        event: &mut DomEvent,
        dispatch_event: F,
    ) {
        handle_dom_event(self, event, dispatch_event)
    }

    /// Downcast `self` to `&mut dyn Any` for runtime type inspection.
    pub fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    // -----------------------------------------------------------------------
    // Label / form helpers
    // -----------------------------------------------------------------------

    /// Find the label's bound labelable control (`<input>`, `<textarea>`, `<select>`, `<button>`).
    ///
    /// Returns the control referenced by the label's `for` attribute, or the first
    /// labelable descendant nested inside the label.
    pub fn label_bound_input_element(&self, label_node_id: usize) -> Option<&Node> {
        let is_labelable = |el: &ElementData| -> bool {
            matches!(
                el.name.local,
                local_name!("input")
                    | local_name!("textarea")
                    | local_name!("select")
                    | local_name!("button")
            ) && !(el.name.local == local_name!("input")
                && el
                    .attr(local_name!("type"))
                    .is_some_and(|t| t.eq_ignore_ascii_case("hidden")))
        };
        let label_element = self.nodes.get(label_node_id)?.element_data()?;
        if let Some(target_element_dom_id) = label_element.attr(local_name!("for")) {
            if let Some(&id) = self.nodes_to_id.get(target_element_dom_id)
                && let Some(node) = self.get_node(id)
                && node.element_data().is_some_and(is_labelable)
            {
                return Some(node);
            }
            TreeTraverser::new(self)
                .filter_map(|id| {
                    let node = self.get_node(id)?;
                    let element_data = node.element_data()?;
                    if !is_labelable(element_data) {
                        return None;
                    }
                    let id = element_data.id.as_ref()?;
                    if *id == *target_element_dom_id {
                        Some(node)
                    } else {
                        None
                    }
                })
                .next()
        } else {
            TreeTraverser::new_with_root(self, label_node_id)
                .filter_map(|child_id| {
                    let node = self.get_node(child_id)?;
                    let element_data = node.element_data()?;
                    if is_labelable(element_data) {
                        Some(node)
                    } else {
                        None
                    }
                })
                .next()
        }
    }

    /// Toggle a checkbox input element's checked state. Returns the new state.
    pub fn toggle_checkbox(el: &mut ElementData) -> bool {
        let Some(is_checked) = el.checkbox_input_checked_mut() else {
            return false;
        };
        *is_checked = !*is_checked;

        *is_checked
    }

    /// Toggle a radio button within a named radio group.
    ///
    /// Sets the radio button at `target_radio_id` to checked and unchecks all
    /// other radio buttons with the same `name` attribute.
    pub fn toggle_radio(&mut self, radio_set_name: String, target_radio_id: usize) {
        let target_form = self.controls_to_form.get(&target_radio_id).copied();
        let mut to_toggle: Vec<(usize, bool)> = Vec::new();
        for (i, node) in self.nodes.iter() {
            if let Some(node_data) = node.data.downcast_element() {
                if node_data.name.local == local_name!("input")
                    && node_data
                        .attr(local_name!("type"))
                        .is_some_and(|t| t.eq_ignore_ascii_case("radio"))
                    && node_data.attr(local_name!("name")) == Some(&radio_set_name)
                    && self.controls_to_form.get(&i).copied() == target_form
                {
                    to_toggle.push((i, i == target_radio_id));
                }
            }
        }
        for (i, checked) in to_toggle {
            let will_change = self
                .nodes
                .get(i)
                .and_then(|n| n.data.downcast_element())
                .and_then(|e| e.checkbox_input_checked())
                .is_some_and(|old| old != checked);
            if will_change {
                self.snapshot_state(i);
                if let Some(is_checked) = self.nodes[i]
                    .data
                    .downcast_element_mut()
                    .and_then(|e| e.checkbox_input_checked_mut())
                {
                    *is_checked = checked;
                }
                self.nodes[i].insert_damage(ALL_DAMAGE);
                self.nodes[i].mark_ancestors_dirty();
            }
        }
    }

    // -----------------------------------------------------------------------
    // Inline style manipulation
    // -----------------------------------------------------------------------

    /// Set an inline CSS property on a node by name and value.
    pub fn set_style_property(&mut self, node_id: usize, name: &str, value: &str) {
        let node = &mut self.nodes[node_id];
        let did_change = node.element_data_mut().unwrap().set_style_property(
            name,
            value,
            &self.guard,
            self.url.url_extra_data(),
        );
        if did_change {
            node.mark_style_attr_updated();
        }
    }

    /// Remove an inline CSS property from a node.
    pub fn remove_style_property(&mut self, node_id: usize, name: &str) {
        let node = &mut self.nodes[node_id];
        let did_change = node.element_data_mut().unwrap().remove_style_property(
            name,
            &self.guard,
            self.url.url_extra_data(),
        );
        if did_change {
            node.mark_style_attr_updated();
        }
    }

    // -----------------------------------------------------------------------
    // Sub-documents (iframes)
    // -----------------------------------------------------------------------

    /// Attach a sub-document (e.g. an iframe's document) to a node.
    pub fn set_sub_document(&mut self, node_id: usize, sub_document: Box<dyn Document>) {
        let Some(el) = self.nodes.get_mut(node_id).and_then(|n| n.element_data_mut()) else {
            return;
        };
        el.set_sub_document(sub_document);
        el.flush_is_focussable();
        self.sub_document_nodes.insert(node_id);
    }

    /// Remove a sub-document from a node.
    pub fn remove_sub_document(&mut self, node_id: usize) {
        if let Some(el) = self.nodes.get_mut(node_id).and_then(|n| n.element_data_mut()) {
            el.remove_sub_document();
            el.flush_is_focussable();
        }
        self.sub_document_nodes.remove(&node_id);
    }

    /// Incremental map from `data-flid` values to slab node IDs (O(1) lookup).
    #[inline]
    pub fn flid_to_node(&self) -> &HashMap<u32, usize> {
        &self.flid_to_node
    }

    // -----------------------------------------------------------------------
    // Tree navigation
    // -----------------------------------------------------------------------

    /// Get the root (Document) node.
    pub fn root_node(&self) -> &Node {
        &self.nodes[0]
    }

    /// Get a mutable reference to the root (Document) node.
    pub fn root_node_mut(&mut self) -> &mut Node {
        &mut self.nodes[0]
    }

    /// Try to get the root element (`<html>`), returning `None` if absent.
    pub fn try_root_element(&self) -> Option<&Node> {
        TDocument::as_node(&self.root_node()).first_element_child()
    }

    /// Get the root element (`<html>`). Panics if the document has no root element.
    pub fn root_element(&self) -> &Node {
        TDocument::as_node(&self.root_node())
            .first_element_child()
            .unwrap()
            .as_element()
            .unwrap()
    }

    // -----------------------------------------------------------------------
    // Node creation and removal
    // -----------------------------------------------------------------------

    /// Record newly added/edited rendered text so deferred `@font-face`
    /// subsets are only re-checked when previously unseen codepoints appear.
    #[inline]
    pub(crate) fn note_text_content(&mut self, text: &str) {
        if self.seen_codepoints.insert_str(text) {
            self.text_content_dirty = true;
        }
    }

    /// Create a new node in the slab and return its ID.
    pub fn create_node(&mut self, node_data: NodeData) -> usize {
        let slab_ptr = self.nodes.as_mut() as *mut Slab<Node>;
        let guard = self.guard.clone();

        let entry = self.nodes.vacant_entry();
        let id = entry.key();
        entry.insert(Node::new(slab_ptr, id, guard, node_data));

        // Mark the new node as changed.
        self.changed_nodes.insert(id);
        id
    }

    /// Remove a node and all its descendants from the slab, ignoring parent linkage.
    /// Batches `pending_images` and `animations.sets` pruning once per subtree drop.
    pub(crate) fn drop_node_ignoring_parent(&mut self, node_id: usize) -> Option<Node> {
        let mut dropped_ids = Vec::new();
        let root = self.drop_node_collect(node_id, &mut dropped_ids);
        if dropped_ids.is_empty() {
            return root;
        }
        if dropped_ids.len() == 1 {
            let single = dropped_ids[0];
            if !self.pending_images.is_empty() {
                for waiting in self.pending_images.values_mut() {
                    waiting.retain(|(id, _)| *id != single);
                }
            }
            if !self.animations.sets.read().is_empty() {
                self.animations.sets.write().retain(|k, _| k.node.id() != single);
            }
        } else {
            let dropped_set: HashSet<usize> = dropped_ids.into_iter().collect();
            if !self.pending_images.is_empty() {
                for waiting in self.pending_images.values_mut() {
                    waiting.retain(|(id, _)| !dropped_set.contains(id));
                }
            }
            if !self.animations.sets.read().is_empty() {
                self.animations
                    .sets
                    .write()
                    .retain(|k, _| !dropped_set.contains(&k.node.id()));
            }
        }
        root
    }

    fn drop_node_collect(&mut self, node_id: usize, dropped_ids: &mut Vec<usize>) -> Option<Node> {
        let mut node = self.nodes.try_remove(node_id);
        if let Some(node) = &mut node {
            dropped_ids.push(node_id);
            if let Some(before) = node.before {
                self.drop_node_collect(before, dropped_ids);
            }
            if let Some(after) = node.after {
                self.drop_node_collect(after, dropped_ids);
            }
            let layout_children = node.layout_children.borrow_mut().take();
            if let Some(layout_children) = layout_children {
                self.free_anonymous_wrappers(layout_children);
            }
            self.sub_document_nodes.remove(&node_id);
            self.changed_nodes.remove(&node_id);
            if self.pointer_lock_node_id == Some(node_id) {
                self.pointer_lock_node_id = None;
            }
            if self.focus_node_id == Some(node_id) {
                self.focus_node_id = None;
            }
            self.controls_to_form.remove(&node_id);
            if !self.controls_to_form.is_empty()
                && node
                    .element_data()
                    .is_some_and(|el| el.name.local == local_name!("form"))
            {
                self.controls_to_form.retain(|_, form_id| *form_id != node_id);
            }
            if self.text_selection.anchor.node_or_parent == Some(node_id)
                || self.text_selection.focus.node_or_parent == Some(node_id)
            {
                self.text_selection.clear();
            }
            if let Some(id_attr) = node.attr(local_name!("id"))
                && self.nodes_to_id.get(id_attr) == Some(&node_id)
            {
                self.nodes_to_id.remove(id_attr);
            }
            if let Some(flid_attr) = node.attr(markup5ever::LocalName::from("data-flid"))
                && let Ok(flid) = flid_attr.parse::<u32>()
                && self.flid_to_node.get(&flid) == Some(&node_id)
            {
                self.flid_to_node.remove(&flid);
            }
            if let Some(sheet) = self.nodes_to_stylesheet.remove(&node_id) {
                let guard = self.guard.read();
                self.stylist.remove_stylesheet(sheet, &guard);
                self.stylist
                    .force_stylesheet_origins_dirty(Origin::Author.into());
            }
            if self.svg_css_by_node.contains_key(&node_id) {
                self.set_svg_css_for_node(node_id, String::new());
            }
            if self.hover_node_id == Some(node_id) {
                self.hover_node_id = None;
                self.hover_node_is_text = false;
            }
            if self.focus_node_id == Some(node_id) {
                self.focus_node_id = None;
            }
            if self.active_node_id == Some(node_id) {
                self.active_node_id = None;
            }
            if self.mousedown_node_id == Some(node_id) {
                self.mousedown_node_id = None;
            }

            for &child in &node.children {
                self.drop_node_collect(child, dropped_ids);
            }
        }
        node
    }

    /// Clear any document-level interaction / selection references pointing to `node_id`.
    fn clear_removed_node_refs(&mut self, node_id: usize) {
        self.changed_nodes.remove(&node_id);
        if self.hover_node_id == Some(node_id) {
            self.hover_node_id = None;
            self.hover_node_is_text = false;
        }
        if self.focus_node_id == Some(node_id) {
            self.focus_node_id = None;
        }
        if self.active_node_id == Some(node_id) {
            self.active_node_id = None;
        }
        if self.mousedown_node_id == Some(node_id) {
            self.mousedown_node_id = None;
        }
        if self.pointer_lock_node_id == Some(node_id) {
            self.pointer_lock_node_id = None;
        }
        if self.text_selection.anchor.node_or_parent == Some(node_id)
            || self.text_selection.focus.node_or_parent == Some(node_id)
        {
            self.text_selection.clear();
        }
    }

    /// Remove the anonymous block wrappers among `children` (and any nested
    /// in them) from the slab. Pseudo-elements are anonymous blocks too, but
    /// their owner keeps them across collections, so they stay.
    pub(crate) fn free_anonymous_wrappers(&mut self, children: Vec<usize>) {
        for child_id in children {
            let Some(child) = self.nodes.get(child_id) else {
                continue;
            };
            if !matches!(child.data, NodeData::AnonymousBlock(_)) {
                continue;
            }
            let is_pseudo = child.parent.and_then(|p| self.nodes.get(p)).is_some_and(|owner| {
                owner.before == Some(child_id) || owner.after == Some(child_id)
            });
            if is_pseudo {
                continue;
            }
            let nested = self.nodes[child_id].layout_children.borrow_mut().take();
            if let Some(nested) = nested {
                self.free_anonymous_wrappers(nested);
            }
            self.nodes.remove(child_id);
            self.clear_removed_node_refs(child_id);
        }
    }

    /// Whether the document has been mutated (has changed nodes).
    pub fn has_changes(&self) -> bool {
        !self.changed_nodes.is_empty()
    }

    /// Create a text node with the given content and return its ID.
    pub fn create_text_node(&mut self, text: &str) -> usize {
        let content = text.to_string();
        let data = NodeData::Text(TextNodeData::new(content));
        self.create_node(data)
    }

    /// Deep-clone a node and all its descendants. Returns the new root's ID.
    pub fn deep_clone_node(&mut self, node_id: usize) -> usize {
        self.deep_clone_node_inner(node_id, false)
    }

    fn deep_clone_node_inner(&mut self, node_id: usize, in_template: bool) -> usize {
        // Load existing node
        let node = &self.nodes[node_id];
        let data = node.data.clone();
        let children = node.children.clone();
        let is_template = node
            .element_data()
            .is_some_and(|el| el.name.local == local_name!("template"));

        // Create new node
        let new_node_id = self.create_node(data);
        if in_template {
            self.nodes[new_node_id].flags.insert(NodeFlags::IS_IN_TEMPLATE);
        }

        // Recursively clone children
        let child_in_template = in_template || is_template;
        let new_children: Vec<usize> = children
            .into_iter()
            .map(|child_id| self.deep_clone_node_inner(child_id, child_in_template))
            .collect();
        for &child_id in &new_children {
            self.nodes[child_id].parent = Some(new_node_id);
        }
        self.nodes[new_node_id].children = new_children;

        new_node_id
    }

    /// Remove and drop a pseudo-element node and its children (detaching it from
    /// any adopted out-of-flow `layout_parent` and freeing nested anonymous wrappers).
    pub(crate) fn remove_and_drop_pe(&mut self, node_id: usize) -> Option<Node> {
        fn remove_pe_ignoring_parent(doc: &mut BaseDocument, node_id: usize) -> Option<Node> {
            let mut node = doc.nodes.try_remove(node_id);
            if let Some(node) = &mut node {
                let nested = node.layout_children.borrow_mut().take();
                if let Some(nested) = nested {
                    doc.free_anonymous_wrappers(nested);
                }
                doc.clear_removed_node_refs(node_id);
                for &child in &node.children {
                    remove_pe_ignoring_parent(doc, child);
                }
            }
            node
        }

        let node = remove_pe_ignoring_parent(self, node_id);

        if let Some(ref removed) = node {
            if let Some(parent_id) = removed.parent
                && let Some(parent) = self.nodes.get_mut(parent_id)
            {
                parent.children.retain(|id| *id != node_id);
            }
            if let Some(lp) = removed.layout_parent.get()
                && let Some(layout_parent) = self.nodes.get_mut(lp)
            {
                if let Some(ref mut lc) = *layout_parent.layout_children.borrow_mut() {
                    lc.retain(|id| *id != node_id);
                }
                if let Some(ref mut pc) = *layout_parent.paint_children.borrow_mut() {
                    pc.retain(|id| *id != node_id);
                }
                layout_parent.insert_damage(crate::layout::damage::CONSTRUCT_BOX);
            }
        }

        node
    }

    // -----------------------------------------------------------------------
    // URL resolution
    // -----------------------------------------------------------------------

    /// Resolve a relative URL against the document's base URL, returning `None`
    /// for malformed URLs or invalid base schemes instead of panicking.
    pub(crate) fn try_resolve_url(&self, raw: &str) -> Option<url::Url> {
        self.url.resolve_relative(raw)
    }

    // -----------------------------------------------------------------------
    // Debug printing
    // -----------------------------------------------------------------------

    /// Print the full DOM tree to stdout (debug helper).
    pub fn print_tree(&self) {
        crate::util::walk_tree(0, self.root_node());
    }

    /// Print a subtree rooted at `node_id` to stdout (debug helper).
    pub fn print_subtree(&self, node_id: usize) {
        if let Some(node) = self.nodes.get(node_id) {
            crate::util::walk_tree(0, node);
        }
    }

    // -----------------------------------------------------------------------
    // Stylesheet management
    // -----------------------------------------------------------------------

    /// Re-fetch a stylesheet resource by its `href` attribute value.
    pub fn reload_resource_by_href(&mut self, href_to_reload: &str) {
        for &node_id in self.nodes_to_stylesheet.keys() {
            let Some(node) = self.nodes.get(node_id) else {
                continue;
            };
            let Some(element) = node.element_data() else {
                continue;
            };

            if element.name.local == local_name!("link") {
                if let Some(href) = element.attr(local_name!("href")) {
                    if href == href_to_reload {
                        let Some(resolved_href) = self.try_resolve_url(href) else {
                            continue;
                        };
                        self.net_provider.fetch(
                            self.id(),
                            Request::get(resolved_href.clone()),
                            ResourceHandler::boxed(
                                self.tx.clone(),
                                self.id,
                                Some(node_id),
                                self.shell_provider.clone(),
                                StylesheetHandler {
                                    source_url: resolved_href,
                                    media: element.attr(local_name!("media")).map(str::to_string),
                                    guard: self.guard.clone(),
                                    net_provider: self.net_provider.clone(),
                                },
                            ),
                        );
                    }
                }
            }
        }
    }

    /// Parse the text content of a `<style>` element and register the resulting stylesheet.
    pub fn process_style_element(&mut self, target_id: usize) {
        // HTML5 §13.2.5.4: `<style>` is raw text; do NOT HTML-entity-decode its body,
        // which would corrupt CSS strings/URLs containing `&amp;`, `&copy;`, `&gt;`, etc.
        let css = self.nodes[target_id].text_content();
        let media = self.nodes[target_id]
            .attr(local_name!("media"))
            .map(str::to_string);
        let svg_css = crate::util::extract_svg_css_rules(&css);
        self.set_svg_css_for_node(target_id, svg_css);
        let sheet = self.make_stylesheet_with_media(&css, Origin::Author, media.as_deref());
        self.add_stylesheet_for_node(sheet, target_id);
    }

    /// Remove a user-agent stylesheet by its raw CSS content.
    pub fn remove_user_agent_stylesheet(&mut self, contents: &str) {
        if let Some(sheet) = self.ua_stylesheets.remove(contents) {
            self.stylist.remove_stylesheet(sheet, &self.guard.read());
        }
    }

    /// Add a user-agent stylesheet from raw CSS.
    pub fn add_user_agent_stylesheet(&mut self, css: &str) {
        let sheet = self.make_stylesheet(css, Origin::UserAgent);
        self.ua_stylesheets.insert(css.to_string(), sheet.clone());
        self.stylist.append_stylesheet(sheet, &self.guard.read());
    }

    /// Parse a CSS string into a [`DocumentStyleSheet`].
    pub fn make_stylesheet(&self, css: impl AsRef<str>, origin: Origin) -> DocumentStyleSheet {
        self.make_stylesheet_with_media(css, origin, None)
    }

    /// Parse a CSS string with an optional HTML `media="..."` query list.
    pub fn make_stylesheet_with_media(
        &self,
        css: impl AsRef<str>,
        origin: Origin,
        media: Option<&str>,
    ) -> DocumentStyleSheet {
        let url_extra = self.url.url_extra_data();
        let media_list = parse_media_list(media, &url_extra);
        let data = Stylesheet::from_str(
            css.as_ref(),
            url_extra,
            origin,
            ServoArc::new(self.guard.wrap(media_list)),
            self.guard.clone(),
            Some(&StylesheetLoader {
                tx: self.tx.clone(),
                doc_id: self.id,
                node_id: None,
                net_provider: self.net_provider.clone(),
                shell_provider: self.shell_provider.clone(),
                import_depth: 0,
            }),
            None,
            QuirksMode::NoQuirks,
            AllowImportRules::Yes,
        );

        DocumentStyleSheet(ServoArc::new(data))
    }

    /// Re-parse and update the stylesheet for a `<style>` node.
    pub fn upsert_stylesheet_for_node(&mut self, node_id: usize) {
        let raw_styles = self.nodes[node_id].text_content();
        let media = self.nodes[node_id]
            .attr(local_name!("media"))
            .map(str::to_string);
        let svg_css = crate::util::extract_svg_css_rules(&raw_styles);
        self.set_svg_css_for_node(node_id, svg_css);
        let sheet = self.make_stylesheet_with_media(raw_styles, Origin::Author, media.as_deref());
        self.add_stylesheet_for_node(sheet, node_id);
    }

    pub(crate) fn set_svg_css_for_node(&mut self, node_id: usize, svg_css: String) {
        let changed = if svg_css.is_empty() {
            self.svg_css_by_node.remove(&node_id).is_some()
        } else {
            self.svg_css_by_node.insert(node_id, svg_css.clone()).as_deref() != Some(svg_css.as_str())
        };
        if changed {
            self.cached_svg_css.clear();
            for css in self.svg_css_by_node.values() {
                self.cached_svg_css.push_str(css);
            }
            // Re-construct existing inline `<svg>` nodes so they pick up the updated CSS rules.
            let svg_ids: Vec<usize> = self
                .nodes
                .iter()
                .filter_map(|(id, node)| {
                    node.element_data()
                        .filter(|el| el.name.local.as_ref() == "svg")
                        .map(|_| id)
                })
                .collect();
            for id in svg_ids {
                self.nodes[id].insert_damage(crate::layout::damage::CONSTRUCT_BOX);
            }
        }
    }

    #[cfg(feature = "svg")]
    #[inline]
    pub(crate) fn combined_svg_css(&self) -> &str {
        &self.cached_svg_css
    }

    /// Register a stylesheet and associate it with a node, maintaining document order.
    pub fn add_stylesheet_for_node(&mut self, stylesheet: DocumentStyleSheet, node_id: usize) {
        let old = self.nodes_to_stylesheet.insert(node_id, stylesheet.clone());

        if let Some(old) = old {
            self.stylist.remove_stylesheet(old, &self.guard.read())
        }

        // Fetch @font-face fonts whose unicode-range intersects the document's text
        // (deduplicated per (url, family); unmatched subsets are deferred on-demand).
        // Do not clear `text_content_dirty` here: `check_deferred_fonts()` clears it
        // once all earlier deferred `@font-face` rules have also been checked.
        let _ = crate::net::fetch_font_face_for_nodes(
            self.tx.clone(),
            self.id,
            Some(node_id),
            &stylesheet.0,
            &self.net_provider,
            &self.shell_provider,
            &self.guard.read(),
            Some(&mut self.requested_fonts),
            &self.nodes,
            &mut self.seen_codepoints,
            Some(&mut self.deferred_font_faces),
        );

        // Store data on element (guard in case the node was removed or reused for a non-element)
        let Some(element) = self.nodes.get_mut(node_id).and_then(|n| n.element_data_mut()) else {
            return;
        };
        element.special_data = SpecialElementData::Stylesheet(stylesheet.clone());

        // TODO: Nodes could potentially get reused so ordering by node_id might be wrong.
        let insertion_point = self
            .nodes_to_stylesheet
            .range((Bound::Excluded(node_id), Bound::Unbounded))
            .next()
            .map(|(_, sheet)| sheet);

        if let Some(insertion_point) = insertion_point {
            self.stylist.insert_stylesheet_before(
                stylesheet,
                insertion_point.clone(),
                &self.guard.read(),
            )
        } else {
            self.stylist
                .append_stylesheet(stylesheet, &self.guard.read())
        }
    }

    /// Clone the set of `(url, family)` web fonts already registered in `font_ctx`.
    pub fn clone_registered_fonts(&self) -> HashSet<(String, Option<String>)> {
        self.registered_fonts.clone()
    }

    /// Record a `<canvas>` node whose pixels changed since the last paint.
    pub fn mark_canvas_dirty(&mut self, node_id: usize) {
        if !self.dirty_canvas_nodes.contains(&node_id) {
            self.dirty_canvas_nodes.push(node_id);
        }
    }

    /// Drain `<canvas>` node IDs dirtied since the last paint.
    pub fn take_dirty_canvas_nodes(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.dirty_canvas_nodes)
    }

    /// Clone the document's config for navigation (reuses fonts, net provider, etc.).
    pub fn clone_config_for_navigation(&self, new_url: String) -> DocumentConfig {
        let font_ctx = self.font_ctx.lock().unwrap().clone();
        DocumentConfig {
            base_url: Some(new_url),
            font_ctx: Some(font_ctx),
            preloaded_fonts: self.registered_fonts.clone(),
            net_provider: Some(self.net_provider.clone()),
            navigation_provider: Some(self.navigation_provider.clone()),
            shell_provider: Some(self.shell_provider.clone()),
            media_provider: self.media_provider.clone(),
            html_parser_provider: Some(self.html_parser_provider.clone()),
            ..Default::default()
        }
    }

    // -----------------------------------------------------------------------
    // Message / resource handling
    // -----------------------------------------------------------------------

    /// Check deferred `@font-face` rules against current document text and fetch
    /// any subset whose `unicode-range` now intersects characters in the DOM.
    pub(crate) fn check_deferred_fonts(&mut self) {
        if self.deferred_font_faces.is_empty() || !self.text_content_dirty {
            return;
        }
        self.text_content_dirty = false;
        let deferred = std::mem::take(&mut self.deferred_font_faces);
        let mut remaining = Vec::new();
        for face in deferred {
            if self.seen_codepoints.matches_ranges(&face.unicode_ranges) {
                crate::net::dispatch_font_face(
                    self.tx.clone(),
                    self.id,
                    face.node_id,
                    face.url,
                    face.format,
                    face.family,
                    &self.net_provider,
                    &self.shell_provider,
                    &mut self.requested_fonts,
                );
            } else {
                remaining.push(face);
            }
        }
        self.deferred_font_faces = remaining;
    }

    /// Register a batch of newly loaded web fonts into the shared `font_ctx` once
    /// (every Rayon worker thread shares the underlying `fontique::Collection` and
    /// syncs automatically on next query) and invalidate inline contexts once.
    fn register_font_batch(&mut self, fonts: Vec<(Blob<u8>, Option<String>)>) {
        if fonts.is_empty() {
            return;
        }
        let mut global_font_ctx = self.font_ctx.lock().unwrap();
        for (font, family) in &fonts {
            let info = parley::fontique::FontInfoOverride {
                family_name: family.as_deref(),
                ..Default::default()
            };
            global_font_ctx
                .collection
                .register_fonts(font.clone(), Some(info));
        }
        drop(global_font_ctx);

        crate::font_metrics::bump_font_generation();
        self.invalidate_inline_contexts();
    }

    /// Drain and process all pending messages from the event channel.
    ///
    /// Temporarily takes the [`Receiver`] out of `self` to avoid holding a mutable
    /// borrow while processing, then puts it back.
    pub fn handle_messages(&mut self) -> bool {
        // Remove event Receiver from the Document so that we can process events
        // without holding a borrow to the Document
        let rx = self.rx.take().unwrap();
        let mut received = false;
        let mut pending_fonts: Vec<(Blob<u8>, Option<String>)> = Vec::new();

        while let Ok(msg) = rx.try_recv() {
            received = true;
            match msg {
                DocumentEvent::ResourceLoad(res) => {
                    self.pending_critical_resources.remove(&res.request_id);
                    if let Ok(Resource::Font(bytes, family)) = res.result {
                        let is_new = match res.resolved_url.as_ref() {
                            Some(url) => self.registered_fonts.insert((url.clone(), family.clone())),
                            None => true,
                        };
                        if is_new {
                            pending_fonts.push((Blob::new(Arc::new(bytes)), family));
                        }
                    } else {
                        self.load_resource(res);
                    }
                }
            }
        }

        // Put Receiver back before registering fonts
        self.rx = Some(rx);
        self.register_font_batch(pending_fonts);
        received
    }

    /// Handle a single document event.
    pub fn handle_message(&mut self, msg: DocumentEvent) {
        match msg {
            DocumentEvent::ResourceLoad(resource) => self.load_resource(resource),
        }
    }

    /// Whether the document has pending requests for "critical" resources (that should block rendering).
    pub fn has_pending_critical_resources(&self) -> bool {
        if !self.pending_critical_resources.is_empty() {
            return true;
        }
        for &id in &self.sub_document_nodes {
            if let Some(sub) = self.nodes.get(id).and_then(|n| n.subdoc())
                && sub.inner().has_pending_critical_resources()
            {
                return true;
            }
        }
        false
    }

    /// Process a loaded resource and apply it to the document.
    ///
    /// Handles CSS stylesheets, raster images, SVGs, and fonts.
    pub fn load_resource(&mut self, res: ResourceLoadResponse) {
        const MAX_DOC_IMAGE_CACHE: usize = 256;

        self.pending_critical_resources.remove(&res.request_id);

        let Ok(resource) = res.result else {
            if let Some(url) = res.requested_url.as_ref() {
                self.pending_images.remove(url);
            }
            if let Some(url) = res.resolved_url.as_ref() {
                self.pending_images.remove(url);
            }
            return;
        };

        let take_waiting_images = |pending: &mut HashMap<String, Vec<(usize, ImageType)>>,
                                   requested: Option<&str>,
                                   resolved: &str|
         -> Vec<(usize, ImageType)> {
            let mut waiting = Vec::new();
            if let Some(req) = requested
                && let Some(nodes) = pending.remove(req)
            {
                waiting.extend(nodes);
            }
            if let Some(nodes) = pending.remove(resolved) {
                waiting.extend(nodes);
            }
            if waiting.is_empty() {
                let parsed_resolved = url::Url::parse(resolved).ok();
                let match_key = pending
                    .keys()
                    .find(|k| {
                        if let (Some(r), Ok(p)) = (&parsed_resolved, url::Url::parse(k)) {
                            r.origin() == p.origin() && r.path() == p.path() && r.query() == p.query()
                        } else {
                            false
                        }
                    })
                    .cloned();
                if let Some(nodes) = match_key.and_then(|k| pending.remove(&k)) {
                    waiting.extend(nodes);
                }
            }
            waiting
        };

        let cache_image = |cache: &mut HashMap<String, ImageData>,
                           requested: Option<&str>,
                           resolved: &str,
                           image: &ImageData| {
            let mut insert_one = |key: &str| {
                if cache.len() >= MAX_DOC_IMAGE_CACHE && !cache.contains_key(key) {
                    if let Some(evict) = cache.keys().next().cloned() {
                        cache.remove(&evict);
                    }
                }
                cache.insert(key.to_string(), image.clone());
            };
            insert_one(resolved);
            if let Some(req) = requested
                && req != resolved
            {
                insert_one(req);
            }
        };

        match resource {
            Resource::Css(css, svg_css) => {
                let Some(node_id) = res.node_id else {
                    return;
                };
                if !self
                    .nodes
                    .get(node_id)
                    .and_then(|n| n.element_data())
                    .is_some_and(|el| el.name.local == local_name!("link") || el.name.local == local_name!("style"))
                {
                    return;
                }
                self.set_svg_css_for_node(node_id, svg_css);
                self.add_stylesheet_for_node(css, node_id);
            }
            Resource::StylesheetUpdated(sheet, svg_css) => {
                if !svg_css.is_empty()
                    && let Some(node_id) = res.node_id
                {
                    let existing = self
                        .svg_css_by_node
                        .get(&node_id)
                        .cloned()
                        .unwrap_or_default();
                    let combined = if existing.is_empty() {
                        svg_css
                    } else {
                        format!("{existing}\n{svg_css}")
                    };
                    self.set_svg_css_for_node(node_id, combined);
                }
                let _ = crate::net::fetch_font_face_for_nodes(
                    self.tx.clone(),
                    self.id,
                    res.node_id,
                    &sheet,
                    &self.net_provider,
                    &self.shell_provider,
                    &self.guard.read(),
                    Some(&mut self.requested_fonts),
                    &self.nodes,
                    &mut self.seen_codepoints,
                    Some(&mut self.deferred_font_faces),
                );
                self.stylist
                    .force_stylesheet_origins_dirty(Origin::Author.into());
            }
            Resource::Image(_kind, width, height, image_data, is_opaque) => {
                let image = ImageData::Raster(RasterImageData::new_with_opaque(
                    width,
                    height,
                    image_data,
                    is_opaque,
                ));

                let Some(url) = res.resolved_url.as_ref() else {
                    return;
                };

                let waiting_nodes = take_waiting_images(
                    &mut self.pending_images,
                    res.requested_url.as_deref(),
                    url,
                );

                #[cfg(feature = "tracing")]
                tracing::info!(
                    "Image {url} loaded, applying to {} nodes",
                    waiting_nodes.len()
                );

                // Cache the image (bounded to prevent unbounded RAM growth on long sessions)
                cache_image(&mut self.image_cache, res.requested_url.as_deref(), url, &image);

                // Apply to all waiting nodes
                for (node_id, image_type) in waiting_nodes {
                    let Some(node) = self.get_node_mut(node_id) else {
                        continue;
                    };

                    match image_type {
                        ImageType::Image => {
                            let Some(element) = node.element_data_mut() else {
                                continue;
                            };
                            element.special_data = SpecialElementData::Image(Box::new(image.clone()));

                            // Clear layout cache
                            node.cache.clear();
                            node.insert_damage(ALL_DAMAGE);
                        }
                        ImageType::Background(idx) => {
                            if let Some(Some(bg_image)) = node
                                .element_data_mut()
                                .and_then(|el| el.background_images.get_mut(idx))
                            {
                                bg_image.status = Status::Ok;
                                bg_image.image = image.clone();
                            }
                        }
                        ImageType::Mask(idx) => {
                            if let Some(Some(mask_image)) = node
                                .element_data_mut()
                                .and_then(|el| el.mask_images.get_mut(idx))
                            {
                                mask_image.status = Status::Ok;
                                mask_image.image = image.clone();
                            }
                        }
                    }
                }
            }
            #[cfg(feature = "svg")]
            Resource::Svg(_kind, tree) => {
                // Create the ImageData and cache it
                let image = ImageData::Svg(tree);

                let Some(url) = res.resolved_url.as_ref() else {
                    return;
                };

                let waiting_nodes = take_waiting_images(
                    &mut self.pending_images,
                    res.requested_url.as_deref(),
                    url,
                );

                #[cfg(feature = "tracing")]
                tracing::info!(
                    "SVG {url} loaded, applying to {} nodes",
                    waiting_nodes.len()
                );

                // Cache the image
                cache_image(&mut self.image_cache, res.requested_url.as_deref(), url, &image);

                // Apply to all waiting nodes
                for (node_id, image_type) in waiting_nodes {
                    let Some(node) = self.get_node_mut(node_id) else {
                        continue;
                    };

                    match image_type {
                        ImageType::Image => {
                            let Some(element) = node.element_data_mut() else {
                                continue;
                            };
                            element.special_data = SpecialElementData::Image(Box::new(image.clone()));

                            // Clear layout cache
                            node.cache.clear();
                            node.insert_damage(ALL_DAMAGE);
                        }
                        ImageType::Background(idx) => {
                            if let Some(Some(bg_image)) = node
                                .element_data_mut()
                                .and_then(|el| el.background_images.get_mut(idx))
                            {
                                bg_image.status = Status::Ok;
                                bg_image.image = image.clone();
                            }
                        }
                        ImageType::Mask(idx) => {
                            if let Some(Some(mask_image)) = node
                                .element_data_mut()
                                .and_then(|el| el.mask_images.get_mut(idx))
                            {
                                mask_image.status = Status::Ok;
                                mask_image.image = image.clone();
                            }
                        }
                    }
                }
            }
            Resource::Font(bytes, family) => {
                if let Some(url) = res.resolved_url.as_ref() {
                    if !self.registered_fonts.insert((url.clone(), family.clone())) {
                        return;
                    }
                }
                self.register_font_batch(vec![(Blob::new(Arc::new(bytes)), family)]);
            }
            Resource::None => {
                // Do nothing
            }
        }
    }

    // -----------------------------------------------------------------------
    // Snapshot / invalidation
    // -----------------------------------------------------------------------

    /// Take a snapshot of a node's current state for Stylo invalidation.
    pub fn snapshot_node(&mut self, node_id: usize) {
        let Some(node) = self.nodes.get_mut(node_id) else {
            return;
        };
        // Unstyled nodes have no prior ComputedValues to diff against; taking a
        // snapshot would enter Stylo's invalidator on a node with `primary == None`.
        if !node.stylo_element_data.get().is_some_and(|d| d.has_styles()) {
            return;
        }
        let cur_state = style::dom::TElement::state(&&*node);
        let opaque_node_id = TNode::opaque(&&*node);
        node.has_snapshot = true;
        node.snapshot_handled
            .store(false, std::sync::atomic::Ordering::SeqCst);

        // TODO: handle invalidations other than hover
        if let Some(_existing_snapshot) = self.snapshots.get_mut(&opaque_node_id) {
            // Do nothing
            // TODO: update snapshot
        } else {
            let attrs: Option<Vec<_>> = node.attrs().map(|attrs| {
                attrs
                    .iter()
                    .map(|attr| {
                        let ident = AttrIdentifier {
                            local_name: GenericAtomIdent(attr.name.local.clone()),
                            name: GenericAtomIdent(attr.name.local.clone()),
                            namespace: GenericAtomIdent(attr.name.ns.clone()),
                            prefix: None,
                        };

                        let value = if attr.name.local == local_name!("id") {
                            AttrValue::Atom(Atom::from(&*attr.value))
                        } else if attr.name.local == local_name!("class") {
                            let classes = attr
                                .value
                                .split_ascii_whitespace()
                                .map(Atom::from)
                                .collect();
                            AttrValue::TokenList(attr.value.clone(), classes)
                        } else {
                            AttrValue::String(attr.value.clone())
                        };

                        (ident, value)
                    })
                    .collect()
            });

            let changed_attrs = attrs
                .as_ref()
                .map(|attrs| attrs.iter().map(|attr| attr.0.name.clone()).collect())
                .unwrap_or_default();

            self.snapshots.insert(
                opaque_node_id,
                ServoElementSnapshot {
                    state: Some(cur_state),
                    attrs,
                    changed_attrs,
                    class_changed: true,
                    id_changed: true,
                    other_attributes_changed: true,
                },
            );
        }
    }

    /// Take a zero-allocation state-only snapshot before mutating ElementState
    /// (`:hover`, `:active`, `:focus`, `:focus-within`, `:checked`), letting Stylo's
    /// `StateAndAttrInvalidationProcessor` prune unchanged subtrees.
    pub fn snapshot_state(&mut self, node_id: usize) {
        let Some(node) = self.nodes.get_mut(node_id) else {
            return;
        };
        if !node.stylo_element_data.get().is_some_and(|d| d.has_styles()) {
            return;
        }
        let cur_state = style::dom::TElement::state(&&*node);
        let opaque_node_id = TNode::opaque(&&*node);
        node.has_snapshot = true;
        node.snapshot_handled
            .store(false, std::sync::atomic::Ordering::SeqCst);

        if let Some(existing) = self.snapshots.get_mut(&opaque_node_id) {
            if existing.state.is_none() {
                existing.state = Some(cur_state);
            }
        } else {
            self.snapshots.insert(
                opaque_node_id,
                ServoElementSnapshot {
                    state: Some(cur_state),
                    attrs: None,
                    changed_attrs: Vec::new(),
                    class_changed: false,
                    id_changed: false,
                    other_attributes_changed: false,
                },
            );
        }
    }

    /// Take a state-only snapshot of a node then apply a state mutation callback.
    pub fn snapshot_state_and(&mut self, node_id: usize, cb: impl FnOnce(&mut Node)) {
        if !self.nodes.contains(node_id) {
            return;
        }
        self.snapshot_state(node_id);
        if let Some(node) = self.nodes.get_mut(node_id) {
            cb(node);
        }
    }

    /// Take a snapshot of a node then apply a mutation callback.
    pub fn snapshot_node_and(&mut self, node_id: usize, cb: impl FnOnce(&mut Node)) {
        if !self.nodes.contains(node_id) {
            return;
        }
        self.snapshot_node(node_id);
        if let Some(node) = self.nodes.get_mut(node_id) {
            cb(node);
        }
    }

    // -----------------------------------------------------------------------
    // Hit testing
    // -----------------------------------------------------------------------

    /// Hit-test the document at the given (x, y) coordinates (relative to the page).
    pub fn hit(&self, x: f32, y: f32) -> Option<HitResult> {
        #[cfg_attr(not(feature = "tracing"), allow(clippy::question_mark))]
        if TDocument::as_node(&&self.nodes[0])
            .first_element_child()
            .is_none()
        {
            #[cfg(feature = "tracing")]
            tracing::warn!("No DOM - not resolving hit test");
            return None;
        }

        let root = self.root_element();
        let vp_size = self.stylist.device().au_viewport_size();
        root.hit_with_viewport(
            x,
            y,
            self.viewport_scroll,
            (vp_size.width.to_f32_px() as f64, vp_size.height.to_f32_px() as f64),
            Some(root.id),
        )
    }

    // -----------------------------------------------------------------------
    // Focus management
    // -----------------------------------------------------------------------

    /// Return the node currently holding Pointer Lock (if any and still in the document).
    pub fn pointer_lock_node_id(&self) -> Option<usize> {
        self.pointer_lock_node_id.filter(|&id| self.nodes.contains(id))
    }

    /// Set or clear the node holding Pointer Lock on this document.
    pub fn set_pointer_lock(&mut self, node_id: Option<usize>) {
        self.pointer_lock_node_id = node_id.filter(|&id| self.nodes.contains(id));
    }

    fn is_sequentially_focusable(&self, id: usize) -> bool {
        let Some(node) = self.nodes.get(id) else {
            return false;
        };
        if !node.flags.is_in_document()
            || node.flags.is_in_template()
            || !node.is_focussable()
            || crate::form::is_effectively_disabled(self, id)
        {
            return false;
        }
        let visible = node.primary_styles().is_some_and(|s| {
            !s.clone_display().is_none()
                && s.clone_visibility() == style::computed_values::visibility::T::Visible
        });
        if !visible {
            return false;
        }
        // Elements with an explicit negative `tabindex` (e.g. `tabindex="-1"`)
        // are click/script-focusable but omitted from Tab-key sequential order.
        node.element_data()
            .and_then(|el| el.attr_parsed::<i32>(local_name!("tabindex")))
            .is_none_or(|idx| idx >= 0)
    }

    /// Move focus to the next focusable node in tree order (or the first focusable
    /// node if nothing is focused yet, wrapping around at the end).
    pub fn focus_next_node(&mut self) -> Option<usize> {
        let focusable: Vec<usize> = TreeTraverser::new(self)
            .filter(|&id| self.is_sequentially_focusable(id))
            .collect();
        if focusable.is_empty() {
            return None;
        }
        let next = match self.get_focussed_node_id() {
            Some(cur) => match focusable.iter().position(|&id| id == cur) {
                Some(idx) => focusable[(idx + 1) % focusable.len()],
                None => focusable[0],
            },
            None => focusable[0],
        };
        self.set_focus_to(next);
        Some(next)
    }

    /// Move focus to the previous focusable node in tree order (`Shift+Tab`).
    pub fn focus_prev_node(&mut self) -> Option<usize> {
        let focusable: Vec<usize> = TreeTraverser::new(self)
            .filter(|&id| self.is_sequentially_focusable(id))
            .collect();
        if focusable.is_empty() {
            return None;
        }
        let prev = match self.get_focussed_node_id() {
            Some(cur) => match focusable.iter().position(|&id| id == cur) {
                Some(0) => *focusable.last().unwrap(),
                Some(idx) => focusable[idx - 1],
                None => *focusable.last().unwrap(),
            },
            None => *focusable.last().unwrap(),
        };
        self.set_focus_to(prev);
        Some(prev)
    }

    /// Clear the currently focused node.
    pub fn clear_focus(&mut self) {
        if let Some(id) = self.focus_node_id {
            let shell_provider = self.shell_provider.clone();
            let old_chain = self.node_chain(id);
            for anc_id in old_chain {
                self.snapshot_node_and(anc_id, |node| node.unfocus_within());
            }
            self.snapshot_node_and(id, |node| node.blur(shell_provider));
            self.focus_node_id = None;
        }
    }

    /// Record the node that received a mousedown event.
    pub fn set_mousedown_node_id(&mut self, node_id: Option<usize>) {
        self.mousedown_node_id = node_id;
    }

    /// Set focus to a specific node. Returns `true` if focus actually changed.
    /// Focus the text input at `node_id` with all of its text selected, ready to
    /// be typed over -- what a browser does when you jump to its address bar.
    pub fn focus_and_select_all(&mut self, node_id: usize) {
        self.set_focus_to(node_id);
        if let Some(input) = self.nodes[node_id]
            .element_data_mut()
            .and_then(|el| el.text_input_data_mut())
        {
            let mut font_ctx = self.font_ctx.lock().unwrap();
            input.editor.driver(&mut font_ctx, &mut self.layout_ctx).select_all();
        }
        self.shell_provider.request_redraw();
    }

    pub fn set_focus_to(&mut self, focus_node_id: usize) -> bool {
        if !self.nodes.contains(focus_node_id) {
            return false;
        }
        if Some(focus_node_id) == self.focus_node_id {
            return false;
        }

        #[cfg(feature = "tracing")]
        tracing::info!("Focussed node {focus_node_id}");

        let shell_provider = self.shell_provider.clone();

        // Remove focus from the old node
        if let Some(id) = self.focus_node_id {
            let old_chain = self.node_chain(id);
            for anc_id in old_chain {
                self.snapshot_state_and(anc_id, |node| node.unfocus_within());
            }
            self.snapshot_state_and(id, |node| node.blur(shell_provider.clone()));
        }

        // Focus the new node
        self.snapshot_state_and(focus_node_id, |node| node.focus(shell_provider));
        let new_chain = self.node_chain(focus_node_id);
        for anc_id in new_chain {
            self.snapshot_state_and(anc_id, |node| node.focus_within());
        }

        self.focus_node_id = Some(focus_node_id);

        true
    }

    // -----------------------------------------------------------------------
    // Active / hover state
    // -----------------------------------------------------------------------

    /// Set the `:active` pseudo-class on the currently hovered node.
    pub fn active_node(&mut self) -> bool {
        let Some(hover_node_id) = self.get_hover_node_id() else {
            return false;
        };

        if let Some(active_node_id) = self.active_node_id {
            if active_node_id == hover_node_id {
                return true;
            }
            self.unactive_node();
        }

        let active_node_id = Some(hover_node_id);

        // Walk DOM ancestors (not layout_parent) so `tr:hover`/`tr:active`,
        // `display: contents` wrappers, and abspos DOM parents match CSS Selectors 4.
        let mut node_path = self.node_chain(hover_node_id);
        node_path.reverse();
        for &id in node_path.iter() {
            self.snapshot_state_and(id, |node| node.active());
        }

        self.active_node_id = active_node_id;

        true
    }

    /// Remove the `:active` pseudo-class from the currently active node.
    pub fn unactive_node(&mut self) -> bool {
        let Some(active_node_id) = self.active_node_id.take() else {
            return false;
        };

        let mut node_path = self.node_chain(active_node_id);
        node_path.reverse();
        for &id in node_path.iter() {
            self.snapshot_state_and(id, |node| node.unactive());
        }

        true
    }

    /// Update the hover state to the node at (x, y). Returns `true` if the hovered node changed.
    pub fn set_hover_to(&mut self, x: f32, y: f32) -> bool {
        self.last_pointer = Some((x, y));
        let hit = self.hit(x, y);
        let hover_node_id = hit.map(|hit| hit.node_id);
        let new_is_text = hit.map(|hit| hit.is_text).unwrap_or(false);

        // If the hovered node did not change, still update the cursor when
        // crossing between text glyphs and non-text padding within the same node.
        if hover_node_id == self.hover_node_id {
            if new_is_text != self.hover_node_is_text {
                self.hover_node_is_text = new_is_text;
                let cursor = self.get_cursor().unwrap_or_default();
                self.shell_provider.set_cursor(cursor);
            }
            return false;
        }

        let mut old_node_path = self.hover_node_id.map(|id| self.node_chain(id)).unwrap_or_default();
        old_node_path.reverse();
        let mut new_node_path = hover_node_id.map(|id| self.node_chain(id)).unwrap_or_default();
        new_node_path.reverse();
        let same_count = old_node_path
            .iter()
            .zip(&new_node_path)
            .take_while(|(o, n)| o == n)
            .count();
        for &id in old_node_path.iter().skip(same_count) {
            self.snapshot_state_and(id, |node| node.unhover());
        }
        for &id in new_node_path.iter().skip(same_count) {
            self.snapshot_state_and(id, |node| node.hover());
        }

        self.hover_node_id = hover_node_id;
        self.hover_node_is_text = new_is_text;

        // Update the cursor
        let cursor = self.get_cursor().unwrap_or_default();
        self.shell_provider.set_cursor(cursor);

        // Request redraw
        self.shell_provider.request_redraw();

        true
    }

    /// Clear the hover state entirely. Returns `true` if there was a hovered node.
    pub fn clear_hover(&mut self) -> bool {
        let Some(hover_node_id) = self.hover_node_id else {
            return false;
        };

        let mut old_node_path = self.node_chain(hover_node_id);
        old_node_path.reverse();
        for &id in old_node_path.iter() {
            self.snapshot_node_and(id, |node| node.unhover());
        }

        self.hover_node_id = None;
        self.hover_node_is_text = false;

        // Update the cursor
        let cursor = self.get_cursor().unwrap_or_default();
        self.shell_provider.set_cursor(cursor);

        // Request redraw
        self.shell_provider.request_redraw();

        true
    }

    /// Get the currently hovered node ID.
    pub fn get_hover_node_id(&self) -> Option<usize> {
        self.hover_node_id
    }

    // -----------------------------------------------------------------------
    // Viewport
    // -----------------------------------------------------------------------

    /// Set the viewport, updating the stylist device and clamping scroll.
    pub fn set_viewport(&mut self, viewport: Viewport) {
        let prev = std::mem::replace(&mut self.viewport, viewport);
        self.apply_viewport_change(&prev);
    }

    pub(crate) fn apply_viewport_change(&mut self, initial_viewport: &Viewport) {
        let scale_has_changed = self.viewport.scale_f64() != initial_viewport.scale_f64();
        let size_has_changed = self.viewport.window_size != initial_viewport.window_size;
        if scale_has_changed || size_has_changed {
            self.layout_epoch = self.layout_epoch.wrapping_add(1);
        }
        self.set_stylist_device(make_device(&self.viewport, self.font_ctx.clone()));
        self.scroll_viewport_by(0.0, 0.0); // Clamp scroll offset

        if scale_has_changed {
            self.invalidate_inline_contexts();
            if let Some(root_id) = self.try_root_element().map(|n| n.id) {
                let root = &mut self.nodes[root_id];
                root.insert_damage(crate::layout::damage::ONLY_RELAYOUT);
                root.cache.clear();
            }
            self.shell_provider.request_redraw();
        } else if size_has_changed {
            // Ensure incremental layout re-runs Taffy with the new viewport width/height.
            if let Some(root_id) = self.try_root_element().map(|n| n.id) {
                let root = &mut self.nodes[root_id];
                root.insert_damage(crate::layout::damage::ONLY_RELAYOUT);
                root.cache.clear();
            }
            self.shell_provider.request_redraw();
        }
    }

    /// Get a reference to the current viewport.
    pub fn viewport(&self) -> &Viewport {
        &self.viewport
    }

    /// Get a mutable handle to the viewport (with change-detection).
    pub fn viewport_mut(&mut self) -> ViewportMut<'_> {
        ViewportMut::new(self)
    }

    /// Increase the zoom level by `increment`.
    pub fn zoom_by(&mut self, increment: f32) {
        if !increment.is_finite() {
            return;
        }
        let mut vp = self.viewport.clone();
        let next = (*vp.zoom_mut() + increment).clamp(0.1, 10.0);
        *vp.zoom_mut() = next;
        self.set_viewport(vp);
    }

    /// Set the zoom level to an absolute value.
    pub fn zoom_to(&mut self, zoom: f32) {
        if !zoom.is_finite() {
            return;
        }
        let mut vp = self.viewport.clone();
        *vp.zoom_mut() = zoom.clamp(0.1, 10.0);
        self.set_viewport(vp);
    }

    /// Get a clone of the current viewport.
    pub fn get_viewport(&self) -> Viewport {
        self.viewport.clone()
    }

    // -----------------------------------------------------------------------
    // Devtools
    // -----------------------------------------------------------------------

    /// Get a reference to the devtools settings.
    pub fn devtools(&self) -> &DevtoolSettings {
        &self.devtool_settings
    }

    /// Get a mutable reference to the devtools settings.
    pub fn devtools_mut(&mut self) -> &mut DevtoolSettings {
        &mut self.devtool_settings
    }

    // -----------------------------------------------------------------------
    // Animation
    // -----------------------------------------------------------------------

    /// Whether the document needs continuous re-rendering (animations, canvas, scrolling).
    pub fn is_animating(&self) -> bool {
        self.has_canvas
            | self.has_active_animations
            | self.subdoc_is_animating
            | (self.scroll_animation != ScrollAnimationState::None)
    }

    /// Whether continuous animation actually requires CSS restyle + layout resolution
    /// (true for CSS animations/transitions and animating subdocuments; false when
    /// only `<canvas>` or scroll flings need continuous painting).
    pub fn needs_style_resolve(&self) -> bool {
        if self.has_active_animations || self.subdoc_is_animating {
            return true;
        }
        self.sub_document_nodes.iter().any(|&id| {
            self.nodes
                .get(id)
                .and_then(|n| n.subdoc())
                .is_some_and(|sd| {
                    let inner = sd.inner();
                    inner.needs_style_resolve() || inner.is_layout_stale()
                })
        })
    }

    /// Advance any in-progress touch scroll fling without running Stylo/Taffy resolve.
    pub fn step_scroll_animation(&mut self) -> bool {
        if self.scroll_animation == ScrollAnimationState::None {
            return false;
        }
        self.resolve_scroll_animation();
        true
    }

    // -----------------------------------------------------------------------
    // Stylist
    // -----------------------------------------------------------------------

    /// Update the device and reset the stylist to process the new size.
    pub fn set_stylist_device(&mut self, device: Device) {
        let used_viewport = self.stylist.device().used_viewport_size();
        let size_changed = self.stylist.device().au_viewport_size() != device.au_viewport_size();
        let origins = {
            let guard = &self.guard;
            let guards = StylesheetGuards {
                author: &guard.read(),
                ua_or_user: &guard.read(),
            };
            self.stylist.set_device(device, &guards)
        };
        self.stylist.force_stylesheet_origins_dirty(origins);
        if used_viewport && size_changed {
            if let Some(root_id) = self.try_root_element().map(|n| n.id) {
                let root = &mut self.nodes[root_id];
                root.set_restyle_hint(
                    style::invalidation::element::restyle_hints::RestyleHint::restyle_subtree(),
                );
                root.set_dirty_descendants();
                root.insert_damage(crate::layout::damage::ALL_DAMAGE);
            }
        }
    }

    /// Get a reference to the Stylo device.
    pub fn stylist_device(&mut self) -> &Device {
        self.stylist.device()
    }

    // -----------------------------------------------------------------------
    // Cursor
    // -----------------------------------------------------------------------

    /// Determine the appropriate cursor icon for the currently hovered node.
    pub fn get_cursor(&self) -> Option<CursorIcon> {
        use style::values::computed::ui::CursorKind as StyloCursorKind;

        let node = self.nodes.get(self.get_hover_node_id()?)?;

        if let Some(subdoc) = node.subdoc().map(|doc| doc.inner()) {
            return subdoc.get_cursor();
        }

        // Text nodes do not store their own computed styles; inherit from parent element.
        let styled_node = if node.primary_styles().is_some() {
            Some(node)
        } else {
            node.parent.and_then(|pid| self.nodes.get(pid))
        };

        // Respect any explicit non-auto CSS `cursor` (including explicit `cursor: default`).
        if let Some(style) = styled_node.and_then(|n| n.primary_styles()) {
            let stylo_cursor = style.clone_cursor().keyword;
            if stylo_cursor != StyloCursorKind::Auto {
                return Some(stylo_to_cursor_icon(stylo_cursor));
            }
        }

        // Walk DOM ancestors (not `layout_parent`) so text, spans, and SVGs inside
        // links, buttons, and interactive controls inherit the right cursor handle.
        let mut maybe_node = Some(node);
        while let Some(cur) = maybe_node {
            if let Some(el) = cur.element_data() {
                let tag = el.name.local.as_ref();
                let is_disabled = el.attr(local_name!("disabled")).is_some()
                    || el
                        .attr(local_name!("aria-disabled"))
                        .is_some_and(|v| v.eq_ignore_ascii_case("true"));

                if is_disabled
                    && matches!(
                        tag,
                        "button" | "input" | "select" | "textarea" | "fieldset" | "option"
                    )
                {
                    return Some(CursorIcon::NotAllowed);
                }

                if el.text_input_data().is_some() {
                    return Some(CursorIcon::Text);
                }

                if cur.is_link() {
                    return Some(CursorIcon::Pointer);
                }

                let is_interactive_input = tag == "input"
                    && el.attr(local_name!("type")).is_some_and(|t| {
                        matches!(
                            t.to_ascii_lowercase().as_str(),
                            "button"
                                | "submit"
                                | "reset"
                                | "checkbox"
                                | "radio"
                                | "file"
                                | "color"
                                | "range"
                                | "image"
                        )
                    });

                let is_interactive_label = tag == "label"
                    && (el.attr(local_name!("for")).is_some()
                        || cur.children.iter().any(|&cid| {
                            self.nodes
                                .get(cid)
                                .and_then(|c| c.element_data())
                                .is_some_and(|ce| {
                                    matches!(
                                        ce.name.local.as_ref(),
                                        "input" | "select" | "textarea" | "button"
                                    )
                                })
                        }));

                let has_interactive_role = el.attr(local_name!("role")).is_some_and(|role| {
                    matches!(
                        role.trim().to_ascii_lowercase().as_str(),
                        "button"
                            | "link"
                            | "tab"
                            | "menuitem"
                            | "menuitemcheckbox"
                            | "menuitemradio"
                            | "option"
                            | "switch"
                            | "checkbox"
                            | "radio"
                            | "treeitem"
                    )
                });

                if matches!(tag, "button" | "summary" | "select" | "option")
                    || is_interactive_input
                    || is_interactive_label
                    || has_interactive_role
                    || el.attr(local_name!("onclick")).is_some()
                {
                    return Some(CursorIcon::Pointer);
                }
            }

            maybe_node = cur.parent.and_then(|pid| self.nodes.get(pid));
        }

        // Return text cursor for selectable text nodes
        if self.hover_node_is_text {
            return Some(CursorIcon::Text);
        }

        // Else fallback to default cursor
        Some(CursorIcon::Default)
    }

    // -----------------------------------------------------------------------
    // Scrolling
    // -----------------------------------------------------------------------

    /// Scroll a node by the given (x, y) delta.
    pub fn scroll_node_by<F: FnMut(DomEvent)>(
        &mut self,
        node_id: usize,
        x: f64,
        y: f64,
        dispatch_event: F,
    ) {
        self.scroll_node_by_has_changed(node_id, x, y, dispatch_event);
    }

    /// Scroll a node by the given (x, y) delta, bubbling overflow to ancestors.
    ///
    /// Returns `true` if the scroll offset of any node actually changed.
    /// Scroll a `<textarea>` so that its caret shows -- typing or moving the
    /// caret past the last line in view brings the next one into it -- and
    /// say so with a `scroll` event, as a page that draws its own text over
    /// the field (a code editor's highlighting) follows it by that.
    pub fn scroll_caret_into_view<F: FnMut(DomEvent)>(&mut self, node_id: usize, mut dispatch_event: F) {
        let Some(node) = self.nodes.get_mut(node_id) else {
            return;
        };
        let Some(input) = node.data.downcast_element().and_then(|el| el.text_input_data()) else {
            return;
        };
        let is_multiline = input.is_multiline;
        let (Some(layout), Some(caret)) = (input.editor.try_layout(), input.editor.cursor_geometry(1.0)) else {
            return;
        };
        let scale = f64::from(layout.scale());
        let view = (
            f64::from(node.final_layout.content_box_width()),
            f64::from(node.final_layout.content_box_height()),
        );
        let initial = node.scroll_offset;
        let (left, right, top, bottom) = (caret.x0 / scale, caret.x1 / scale, caret.y0 / scale, caret.y1 / scale);
        if is_multiline {
            if top < node.scroll_offset.y {
                node.scroll_offset.y = top;
            } else if bottom > node.scroll_offset.y + view.1 {
                node.scroll_offset.y = bottom - view.1;
            }
        } else {
            node.scroll_offset.y = 0.0;
        }
        if left < node.scroll_offset.x {
            node.scroll_offset.x = left;
        } else if right > node.scroll_offset.x + view.0 {
            node.scroll_offset.x = right - view.0;
        }
        if node.scroll_offset.x < 0.0 {
            node.scroll_offset.x = 0.0;
        }
        if node.scroll_offset.y < 0.0 {
            node.scroll_offset.y = 0.0;
        }
        if node.scroll_offset != initial {
            let (range_x, range_y) = node.text_input_scroll_range().unwrap_or_default();
            let layout = node.final_layout;
            dispatch_event(DomEvent::new(
                node_id,
                DomEventData::Scroll(ScrollEvent {
                    scroll_top: node.scroll_offset.y,
                    scroll_left: node.scroll_offset.x,
                    scroll_width: range_x as i32,
                    scroll_height: range_y as i32,
                    client_width: layout.size.width as i32,
                    client_height: layout.size.height as i32,
                }),
            ));
            self.shell_provider.request_paint();
        }
    }

    /// Effective viewport overflow per CSS Overflow Module Level 3 §3.3:
    /// `<html>`'s overflow if either axis is non-`visible`, otherwise `<body>`'s
    /// overflow if `<body>` exists.
    fn viewport_overflow(&self) -> (Overflow, Overflow) {
        let Some(root) = self.try_root_element() else {
            return (Overflow::Visible, Overflow::Visible);
        };
        if let Some(rs) = root.primary_styles() {
            let rb = rs.get_box();
            if rb.overflow_x != Overflow::Visible || rb.overflow_y != Overflow::Visible {
                return (rb.overflow_x, rb.overflow_y);
            }
        }
        for &cid in &root.children {
            let child = &self.nodes[cid];
            if child
                .element_data()
                .is_some_and(|e| e.name.local == local_name!("body"))
            {
                if let Some(bs) = child.primary_styles() {
                    let bb = bs.get_box();
                    return (bb.overflow_x, bb.overflow_y);
                }
                break;
            }
        }
        (Overflow::Visible, Overflow::Visible)
    }

    pub fn scroll_node_by_has_changed<F: FnMut(DomEvent)>(
        &mut self,
        node_id: usize,
        x: f64,
        y: f64,
        mut dispatch_event: F,
    ) -> bool {
        let is_root_scroller = self
            .nodes
            .get(node_id)
            .and_then(|n| n.data.downcast_element())
            .is_some_and(|e| e.name.local == *"html");

        // CSS gives a document exactly ONE viewport scrolling box (`viewport_scroll`):
        // never scroll `html.scroll_offset` separately, or `viewport_scroll`,
        // `position: fixed`, `position: sticky`, `IntersectionObserver`, and
        // hit-testing all desync from what is painted on pages with `html { height: 100% }`.
        if is_root_scroller {
            let vp_changed = self.scroll_viewport_by_has_changed(x, y);
            if vp_changed {
                self.emit_viewport_scroll_event(&mut dispatch_event);
            }
            return vp_changed;
        }

        // Per CSS Overflow Module Level 3 §3.3, when `<html>` has `overflow: visible`
        // on both axes, `<body>`'s `overflow` (e.g. `body { overflow-x: hidden }`
        // whose computed `overflow-y` becomes `auto`) propagates to the viewport
        // instead of turning `<body>` into an independent scroll container.
        let is_body_propagated = self
            .nodes
            .get(node_id)
            .and_then(|n| n.data.downcast_element())
            .is_some_and(|e| e.name.local == *"body")
            && self.try_root_element().is_some_and(|root| {
                root.primary_styles().is_some_and(|rs| {
                    let rb = rs.get_box();
                    rb.overflow_x == Overflow::Visible && rb.overflow_y == Overflow::Visible
                })
            });

        let Some(node) = self.nodes.get_mut(node_id) else {
            return false;
        };

        // A <textarea> scrolls through its text unless it is told not to.
        let text_range = node.text_input_scroll_range();
        let (can_x_scroll, can_y_scroll) = if is_body_propagated {
            (false, false)
        } else {
            node.primary_styles()
                .map(|styles| match text_range {
                    Some(_) => (
                        !matches!(styles.clone_overflow_x(), Overflow::Hidden | Overflow::Clip),
                        !matches!(styles.clone_overflow_y(), Overflow::Hidden | Overflow::Clip),
                    ),
                    None => (
                        matches!(styles.clone_overflow_x(), Overflow::Scroll | Overflow::Auto),
                        matches!(styles.clone_overflow_y(), Overflow::Scroll | Overflow::Auto),
                    ),
                })
                .unwrap_or((false, false))
        };

        let initial = node.scroll_offset;
        let new_x = node.scroll_offset.x - x;
        let new_y = node.scroll_offset.y - y;

        let mut bubble_x = 0.0;
        let mut bubble_y = 0.0;

        let (scroll_width, scroll_height) = text_range.unwrap_or((
            node.final_layout.scroll_width() as f64,
            node.final_layout.scroll_height() as f64,
        ));

        // Handle sub document case: never pass the parent's `dispatch_event`
        // callback into `sub_doc`, because sub-document slab node IDs are not
        // valid keys in the parent document's slab.
        if let Some(mut sub_doc) = node.subdoc_mut().map(|doc| doc.inner_mut()) {
            fn ignore_scroll_event(_: DomEvent) {}
            let has_changed = if let Some(hover_node_id) = sub_doc.get_hover_node_id() {
                sub_doc.scroll_node_by_has_changed(hover_node_id, x, y, ignore_scroll_event as fn(DomEvent))
            } else {
                sub_doc.scroll_viewport_by_has_changed(x, y)
            };

            // TODO: propagate remaining scroll to parent
            return has_changed;
        }

        // If we're past our scroll bounds, transfer remainder of scrolling to parent/viewport
        if !can_x_scroll {
            bubble_x = x
        } else if new_x < 0.0 {
            bubble_x = -new_x;
            node.scroll_offset.x = 0.0;
        } else if new_x > scroll_width {
            bubble_x = scroll_width - new_x;
            node.scroll_offset.x = scroll_width;
        } else {
            node.scroll_offset.x = new_x;
        }

        if !can_y_scroll {
            bubble_y = y
        } else if new_y < 0.0 {
            bubble_y = -new_y;
            node.scroll_offset.y = 0.0;
        } else if new_y > scroll_height {
            bubble_y = scroll_height - new_y;
            node.scroll_offset.y = scroll_height;
        } else {
            node.scroll_offset.y = new_y;
        }

        let has_changed = node.scroll_offset != initial;
        let parent = node.parent;

        if has_changed {
            self.layout_epoch = self.layout_epoch.wrapping_add(1);
            let layout = node.final_layout;
            let event = ScrollEvent {
                scroll_top: node.scroll_offset.y,
                scroll_left: node.scroll_offset.x,
                scroll_width: layout.scroll_width() as i32,
                scroll_height: layout.scroll_height() as i32,
                client_width: layout.size.width as i32,
                client_height: layout.size.height as i32,
            };

            dispatch_event(DomEvent::new(node_id, DomEventData::Scroll(event)));
            if !self.hoisted_stacking_roots.is_empty() {
                self.place_hoisted_boxes();
            }
        }

        if bubble_x != 0.0 || bubble_y != 0.0 {
            if let Some(parent) = parent {
                return self.scroll_node_by_has_changed(parent, bubble_x, bubble_y, dispatch_event)
                    | has_changed;
            } else {
                let vp_changed = self.scroll_viewport_by_has_changed(bubble_x, bubble_y);
                if vp_changed {
                    self.emit_viewport_scroll_event(&mut dispatch_event);
                }
                return vp_changed | has_changed;
            }
        }

        has_changed
    }

    /// Dispatch a DOM `scroll` event on the root element after the viewport
    /// scroll offset changes so scripts (`scroll` listeners and
    /// `IntersectionObserver`) react to mouse-wheel and keyboard scrolling.
    pub(crate) fn emit_viewport_scroll_event(&self, dispatch_event: &mut dyn FnMut(DomEvent)) {
        let Some(root) = self.try_root_element() else {
            return;
        };
        let layout = root.final_layout;
        let window_width = (self.viewport.window_size.0 as f64 / self.viewport.scale() as f64) as i32;
        let window_height = (self.viewport.window_size.1 as f64 / self.viewport.scale() as f64) as i32;
        let scroll_width = layout.size.width.max(layout.content_size.width) as i32;
        let scroll_height = layout.size.height.max(layout.content_size.height) as i32;
        let event = ScrollEvent {
            scroll_top: self.viewport_scroll.y,
            scroll_left: self.viewport_scroll.x,
            scroll_width,
            scroll_height,
            client_width: window_width,
            client_height: window_height,
        };
        dispatch_event(DomEvent::new(root.id, DomEventData::Scroll(event)));
    }

    /// Scroll the viewport by the given (x, y) delta (no return value).
    pub fn scroll_viewport_by(&mut self, x: f64, y: f64) {
        self.scroll_viewport_by_has_changed(x, y);
    }

    /// Scroll the viewport by the given (x, y) delta. Returns `true` if the offset changed.
    pub fn scroll_viewport_by_has_changed(&mut self, x: f64, y: f64) -> bool {
        // The SCROLLABLE extent, not the border box. `size` is the root's own
        // laid-out height, which the chrome wrapper pins to the window; the
        // content that overflows it lives in `content_size`. Using `size` made
        // the maximum offset come out as zero, so anything that reached the
        // viewport scroller was silently dropped.
        let (vp_ox, vp_oy) = self.viewport_overflow();
        let dx = if matches!(vp_ox, Overflow::Hidden | Overflow::Clip) {
            0.0
        } else {
            x
        };
        let dy = if matches!(vp_oy, Overflow::Hidden | Overflow::Clip) {
            0.0
        } else {
            y
        };
        let Some(root) = self.try_root_element() else {
            return false;
        };
        let layout = root.final_layout;
        let content_size = taffy::geometry::Size {
            width: layout.size.width.max(layout.content_size.width),
            height: layout.size.height.max(layout.content_size.height),
        };
        let new_scroll = (self.viewport_scroll.x - dx, self.viewport_scroll.y - dy);
        let window_width = self.viewport.window_size.0 as f64 / self.viewport.scale() as f64;
        let window_height = self.viewport.window_size.1 as f64 / self.viewport.scale() as f64;

        let initial = self.viewport_scroll;
        self.viewport_scroll.x = f64::max(
            0.0,
            f64::min(new_scroll.0, content_size.width as f64 - window_width),
        );
        self.viewport_scroll.y = f64::max(
            0.0,
            f64::min(new_scroll.1, content_size.height as f64 - window_height),
        );

        let changed = self.viewport_scroll != initial;
        if changed {
            self.layout_epoch = self.layout_epoch.wrapping_add(1);
        }
        changed
    }

    /// Scroll by (x, y) on either a specific node or the viewport.
    pub fn scroll_by(
        &mut self,
        anchor_node_id: Option<usize>,
        scroll_x: f64,
        scroll_y: f64,
        dispatch_event: &mut dyn FnMut(DomEvent),
    ) -> bool {
        if let Some(anchor_node_id) = anchor_node_id {
            self.scroll_node_by_has_changed(anchor_node_id, scroll_x, scroll_y, dispatch_event)
        } else {
            let changed = self.scroll_viewport_by_has_changed(scroll_x, scroll_y);
            if changed {
                self.emit_viewport_scroll_event(dispatch_event);
            }
            changed
        }
    }

    /// Scroll the viewport so the element a URL fragment names is at the top:
    /// the default action of a same-document link (`<a href="#about">`).
    ///
    /// An empty fragment, or `top` when nothing has that id, means the top of
    /// the document. Returns `false`, leaving the scroll alone, when nothing
    /// matches.
    pub fn scroll_to_fragment(&mut self, fragment: &str) -> bool {
        let chrome_top = self
            .try_root_element()
            .map(|r| r.final_layout.border.top as f64)
            .unwrap_or(0.0);
        let target_y = match self.get_element_by_id(fragment) {
            Some(node_id) => match self.get_node(node_id) {
                Some(node) => (node.absolute_position(0.0, 0.0).y as f64 - chrome_top).max(0.0),
                None => return false,
            },
            None if fragment.is_empty() || fragment.eq_ignore_ascii_case("top") => 0.0,
            None => return false,
        };
        // `scroll_viewport_by` subtracts its delta (wheel convention) and clamps
        // to the scrollable extent, so a target near the end stops at the end.
        let current_y = self.viewport_scroll.y;
        self.scroll_viewport_by(0.0, current_y - target_y);
        true
    }

    /// Get the current viewport scroll offset.
    pub fn viewport_scroll(&self) -> crate::Point<f64> {
        self.viewport_scroll
    }

    /// Set the viewport scroll offset directly.
    pub fn set_viewport_scroll(&mut self, scroll: crate::Point<f64>) {
        if self.viewport_scroll != scroll {
            self.viewport_scroll = scroll;
            self.layout_epoch = self.layout_epoch.wrapping_add(1);
        }
    }

    /// Monotonic layout/scroll geometry epoch for JS `getBoundingClientRect()` caching.
    #[inline]
    pub fn layout_epoch(&self) -> u64 {
        self.layout_epoch
    }

    /// Whether DOM patches or re-renders have dirtied layout since the last `resolve()`.
    #[inline]
    pub fn is_layout_stale(&self) -> bool {
        if self.layout_stale {
            return true;
        }
        self.sub_document_nodes.iter().any(|&id| {
            self.nodes
                .get(id)
                .and_then(|n| n.subdoc())
                .is_some_and(|sd| sd.inner().is_layout_stale())
        })
    }

    // -----------------------------------------------------------------------
    // Geometry
    // -----------------------------------------------------------------------

    /// Compute the bounding rectangle of a node relative to the viewport.
    pub fn get_client_bounding_rect(&self, node_id: usize) -> Option<BoundingRect> {
        let node = self.get_node(node_id)?;
        let pos = node.absolute_position(0.0, 0.0);
        let root_id = self.try_root_element().map(|r| r.id);
        let vp_size = self.stylist.device().au_viewport_size();
        let vp_dims = (
            vp_size.width.to_f32_px() as f64,
            vp_size.height.to_f32_px() as f64,
        );

        let mut is_fixed = false;
        let mut sticky_dx = 0.0;
        let mut sticky_dy = 0.0;
        let mut cur = Some(node);
        while let Some(n) = cur {
            if root_id.is_some_and(|rid| n.is_viewport_fixed(rid)) {
                is_fixed = true;
            }
            let (sdx, sdy) = n.sticky_offset(self.viewport_scroll, vp_dims);
            sticky_dx += sdx;
            sticky_dy += sdy;
            cur = n.layout_parent.get().and_then(|pid| self.get_node(pid));
        }

        let scroll_x = if is_fixed { 0.0 } else { self.viewport_scroll.x };
        let scroll_y = if is_fixed { 0.0 } else { self.viewport_scroll.y };

        Some(BoundingRect {
            x: pos.x as f64 + sticky_dx - scroll_x,
            y: pos.y as f64 + sticky_dy - scroll_y,
            width: node.unrounded_layout.size.width as f64,
            height: node.unrounded_layout.size.height as f64,
        })
    }

    // -----------------------------------------------------------------------
    // Misc queries
    // -----------------------------------------------------------------------

    /// Find the `<title>` element in the document tree.
    pub fn find_title_node(&self) -> Option<&Node> {
        TreeTraverser::new(self)
            .find(|node_id| {
                self.nodes[*node_id]
                    .data
                    .is_element_with_tag_name(&local_name!("title"))
            })
            .map(|node_id| &self.nodes[node_id])
    }

    /// Execute a callback with a [`PlainEditorDriver`] for the text input at `node_id`.
    pub fn with_text_input(
        &mut self,
        node_id: usize,
        cb: impl FnOnce(PlainEditorDriver<TextBrush>),
    ) {
        let Some(node) = self.nodes.get_mut(node_id) else {
            return;
        };

        if let Some(text_input) = node
            .element_data_mut()
            .and_then(|el| el.text_input_data_mut())
        {
            let mut font_ctx = self.font_ctx.lock().unwrap();
            let layout_ctx = &mut self.layout_ctx;
            let driver = text_input.editor.driver(&mut font_ctx, layout_ctx);
            cb(driver)
        }
    }

    /// Check whether the document contains any `<canvas>` elements with a `src` attribute.
    pub(crate) fn compute_has_canvas(&self) -> bool {
        TreeTraverser::new(self).any(|node_id| {
            let node = &self.nodes[node_id];
            let Some(element) = node.element_data() else {
                return false;
            };
            if element.name.local == local_name!("canvas") && element.has_attr(local_name!("src")) {
                return true;
            }

            false
        })
    }

    // -----------------------------------------------------------------------
    // Text selection
    // -----------------------------------------------------------------------

    /// Find the text position (inline_root_id, byte_offset) at a given viewport point.
    ///
    /// Uses [`hit`](Self::hit) for coordinate transformation, then walks up to the
    /// inline root and computes the byte offset.
    pub fn find_text_position(&self, x: f32, y: f32) -> Option<(usize, usize)> {
        let hit = self.hit(x, y)?;
        let hit_node = self.get_node(hit.node_id)?;
        let inline_root = hit_node.inline_root_ancestor()?;
        let byte_offset = inline_root.text_offset_at_point(hit.x, hit.y)?;
        Some((inline_root.id, byte_offset))
    }

    /// Set the text selection range (creates a new selection from anchor to focus).
    pub fn set_text_selection(
        &mut self,
        anchor_node: usize,
        anchor_offset: usize,
        focus_node: usize,
        focus_offset: usize,
    ) {
        self.text_selection =
            TextSelection::new(anchor_node, anchor_offset, focus_node, focus_offset);

        // For anonymous blocks, switch to storing parent+sibling_index (stable reference)
        if let (Some(parent), Some(idx)) = self.anonymous_block_location(anchor_node) {
            self.text_selection
                .anchor
                .set_anonymous(parent, idx, anchor_offset);
        }
        if let (Some(parent), Some(idx)) = self.anonymous_block_location(focus_node) {
            self.text_selection
                .focus
                .set_anonymous(parent, idx, focus_offset);
        }
    }

    /// Get the parent ID and sibling index for a node if it's an anonymous block.
    /// Returns `(None, None)` for non-anonymous blocks.
    fn anonymous_block_location(&self, node_id: usize) -> (Option<usize>, Option<usize>) {
        let Some(node) = self.get_node(node_id) else {
            return (None, None);
        };

        if !node.is_anonymous() {
            return (None, None);
        }

        let Some(parent_id) = node.parent else {
            return (None, None);
        };

        let Some(parent) = self.get_node(parent_id) else {
            return (Some(parent_id), None);
        };

        let layout_children = parent.layout_children.borrow();
        let Some(children) = layout_children.as_ref() else {
            return (Some(parent_id), None);
        };

        // Find the index of this anonymous block among siblings
        let mut anon_index = 0;
        for &child_id in children.iter() {
            if child_id == node_id {
                return (Some(parent_id), Some(anon_index));
            }
            if self.get_node(child_id).is_some_and(|n| n.is_anonymous()) {
                anon_index += 1;
            }
        }

        (Some(parent_id), None)
    }

    /// Clear the text selection.
    pub fn clear_text_selection(&mut self) {
        self.text_selection.clear();
    }

    /// Update the selection focus point (used during mouse drag to extend selection).
    pub fn update_selection_focus(&mut self, focus_node: usize, focus_offset: usize) {
        // For anonymous blocks, store parent+sibling_index; otherwise store node directly
        if let (Some(parent), Some(idx)) = self.anonymous_block_location(focus_node) {
            self.text_selection
                .focus
                .set_anonymous(parent, idx, focus_offset);
        } else {
            self.text_selection.set_focus(focus_node, focus_offset);
        }
    }

    /// Extend the text selection to the given viewport point.
    ///
    /// Returns `true` if the selection was updated.
    pub fn extend_text_selection_to_point(&mut self, x: f32, y: f32) -> bool {
        if !self.text_selection.anchor.is_some() {
            return false;
        }

        if let Some((node, offset)) = self.find_text_position(x, y) {
            self.update_selection_focus(node, offset);
            self.shell_provider.request_paint();
            true
        } else {
            false
        }
    }

    /// Find the Nth anonymous block under a parent.
    fn find_anonymous_block_by_index(
        &self,
        parent_id: usize,
        target_index: usize,
    ) -> Option<usize> {
        let parent = self.get_node(parent_id)?;
        let layout_children = parent.layout_children.borrow();
        let children = layout_children.as_ref()?;

        children
            .iter()
            .filter(|&&child_id| self.get_node(child_id).is_some_and(|n| n.is_anonymous()))
            .nth(target_index)
            .copied()
    }

    /// Check whether there is an active (non-empty) text selection.
    pub fn has_text_selection(&self) -> bool {
        self.text_selection.is_active()
    }

    /// Get the selected text content, joining across multiple inline roots with spaces.
    pub fn get_selected_text(&self) -> Option<String> {
        let ranges = self.get_text_selection_ranges();
        if ranges.is_empty() {
            return None;
        }

        let mut result = String::new();
        for (node_id, start, end) in &ranges {
            let node = self.get_node(*node_id)?;
            let element_data = node.element_data()?;
            let inline_layout = element_data.inline_layout_data.as_ref()?;

            if *start > *end
                || *end > inline_layout.text.len()
                || !inline_layout.text.is_char_boundary(*start)
                || !inline_layout.text.is_char_boundary(*end)
            {
                continue;
            }

            if !result.is_empty() {
                result.push(' ');
            }
            result.push_str(&inline_layout.text[*start..*end]);
        }

        if result.is_empty() {
            None
        } else {
            Some(result)
        }
    }

    /// Get all selection ranges as `Vec<(node_id, start_offset, end_offset)>`.
    ///
    /// Returns an empty vec if there is no active selection.
    pub fn get_text_selection_ranges(&self) -> Vec<(usize, usize, usize)> {
        let lookup = |parent_id, idx| self.find_anonymous_block_by_index(parent_id, idx);

        let anchor_node = match self.text_selection.anchor.resolve_node_id(lookup) {
            Some(id) => id,
            None => return Vec::new(),
        };
        let focus_node = match self.text_selection.focus.resolve_node_id(lookup) {
            Some(id) => id,
            None => return Vec::new(),
        };

        // Single node selection
        if anchor_node == focus_node {
            let start = self
                .text_selection
                .anchor
                .offset
                .min(self.text_selection.focus.offset);
            let end = self
                .text_selection
                .anchor
                .offset
                .max(self.text_selection.focus.offset);

            if start == end {
                return Vec::new();
            }
            return vec![(anchor_node, start, end)];
        }

        // Multi-node selection: collect all inline roots between anchor and focus
        let inline_roots = self.collect_inline_roots_in_range(anchor_node, focus_node);
        if inline_roots.is_empty() {
            return Vec::new();
        }

        // Determine document order using the collected inline_roots order
        // (inline_roots is already in document order from first to last)
        let first_in_roots = inline_roots[0];

        let (first_node, first_offset, last_node, last_offset) =
            if first_in_roots == anchor_node || (first_in_roots != focus_node) {
                // anchor is first (or neither endpoint is in roots, which shouldn't happen)
                (
                    anchor_node,
                    self.text_selection.anchor.offset,
                    focus_node,
                    self.text_selection.focus.offset,
                )
            } else {
                // focus is first
                (
                    focus_node,
                    self.text_selection.focus.offset,
                    anchor_node,
                    self.text_selection.anchor.offset,
                )
            };

        let mut ranges = Vec::with_capacity(inline_roots.len());

        for &node_id in &inline_roots {
            let Some(node) = self.get_node(node_id) else {
                continue;
            };
            let Some(element_data) = node.element_data() else {
                continue;
            };
            let Some(inline_layout) = element_data.inline_layout_data.as_ref() else {
                continue;
            };

            let text_len = inline_layout.text.len();

            if node_id == first_node && node_id == last_node {
                let start = first_offset.min(last_offset);
                let end = first_offset.max(last_offset);
                if start < end && end <= text_len {
                    ranges.push((node_id, start, end));
                }
            } else if node_id == first_node {
                if first_offset < text_len {
                    ranges.push((node_id, first_offset, text_len));
                }
            } else if node_id == last_node {
                if last_offset > 0 && last_offset <= text_len {
                    ranges.push((node_id, 0, last_offset));
                }
            } else if text_len > 0 {
                ranges.push((node_id, 0, text_len));
            }
        }

        ranges
    }
}

// ===========================================================================
// Supporting types
// ===========================================================================

/// A bounding rectangle in viewport coordinates.
pub struct BoundingRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl AsRef<BaseDocument> for BaseDocument {
    fn as_ref(&self) -> &BaseDocument {
        self
    }
}

impl AsMut<BaseDocument> for BaseDocument {
    fn as_mut(&mut self) -> &mut BaseDocument {
        self
    }
}

#[cfg(test)]
mod redirect_image_tests {
    use super::*;
    use crate::html_parser::HtmlDocument;
    use crate::traits_src::shell::{ColorScheme, Viewport};

    #[test]
    fn load_resource_matches_cross_origin_redirected_image_by_requested_url() {
        let mut html_doc = HtmlDocument::from_html(
            r#"<!doctype html><html><body><img id="pic" src="/lance.webp"></body></html>"#,
            DocumentConfig {
                base_url: Some("https://lance.name/".into()),
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..Default::default()
            },
        );
        let doc = html_doc.as_mut();
        let img_id = doc
            .get_element_by_id("pic")
            .expect("img#pic exists");

        // Ensure pending_images tracks the pre-redirect URL.
        assert!(doc.pending_images.contains_key("https://lance.name/lance.webp"));

        // Deliver a response redirected across host/origin (apex -> www).
        let rgba = Arc::new(vec![255u8; 4 * 2 * 2]);
        doc.load_resource(ResourceLoadResponse {
            request_id: 1,
            node_id: None,
            requested_url: Some("https://lance.name/lance.webp".into()),
            resolved_url: Some("https://www.lance.name/lance.webp".into()),
            result: Ok(Resource::Image(ImageType::Image, 2, 2, rgba, true)),
        });

        assert!(!doc.pending_images.contains_key("https://lance.name/lance.webp"));
        assert!(doc.image_cache.contains_key("https://www.lance.name/lance.webp"));
        assert!(doc.image_cache.contains_key("https://lance.name/lance.webp"));
        let el = doc.get_node(img_id).unwrap().element_data().unwrap();
        let raster = el.raster_image_data().expect("img#pic should hold decoded raster data");
        assert_eq!((raster.width, raster.height), (2, 2));
    }
}
