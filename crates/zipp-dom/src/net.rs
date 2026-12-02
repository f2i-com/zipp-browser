//! Network resource loading and handling.
//!
//! This module provides the infrastructure for fetching and processing remote resources
//! (stylesheets, images, fonts) needed by the document. Each resource type has a dedicated
//! [`NetHandler`](crate::traits_src::net::NetHandler) implementation that parses the raw
//! bytes and sends the result back to the document via an MPSC channel.
//!
//! # Resource types
//! - **CSS** -- parsed into a Servo `DocumentStyleSheet` via [`StylesheetHandler`].
//! - **Images** -- decoded via the `image` crate (or `usvg` for SVGs) via [`ImageHandler`].
//! - **Fonts** -- optionally decompressed from WOFF/WOFF2 via [`FontFaceHandler`].

use selectors::context::QuirksMode;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::{
    io::Cursor,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize},
        mpsc::Sender,
    },
};
use style::{
    font_face::{FontFaceSourceFormat, FontFaceSourceFormatKeyword, Source},
    media_queries::MediaList,
    servo_arc::Arc as ServoArc,
    shared_lock::SharedRwLock,
    shared_lock::{Locked, SharedRwLockReadGuard},
    stylesheets::{
        AllowImportRules, CssRule, DocumentStyleSheet, ImportRule, Origin, Stylesheet,
        StylesheetInDocument, StylesheetLoader as ServoStylesheetLoader, UrlExtraData,
        import_rule::{ImportLayer, ImportSheet, ImportSupportsCondition},
    },
    values::{CssUrl, SourceLocation},
};

use crate::traits_src::net::{Bytes, NetHandler, NetProvider, Request};
use crate::traits_src::shell::ShellProvider;

use url::Url;

use crate::{document::DocumentEvent, util::ImageType};

// ---------------------------------------------------------------------------
// Resource enum
// ---------------------------------------------------------------------------

/// A loaded resource, ready to be applied to the document.
#[derive(Clone, Debug)]
pub enum Resource {
    /// A decoded raster image with its type, dimensions, raw RGBA8 pixel data, and opacity flag.
    Image(ImageType, u32, u32, Arc<Vec<u8>>, bool),
    /// A parsed SVG tree (requires the `svg` feature).
    #[cfg(feature = "svg")]
    Svg(ImageType, Arc<usvg::Tree>),
    /// A parsed CSS stylesheet plus extracted SVG presentation rules.
    Css(DocumentStyleSheet, String),
    /// Raw font bytes (possibly decompressed from WOFF/WOFF2), and the family
    /// name its `@font-face` rule gives it.
    Font(Bytes, Option<String>),
    /// A nested `@import` stylesheet was applied in-place; author stylist needs invalidation
    /// and its `@font-face` rules can be checked against document codepoints.
    StylesheetUpdated(ServoArc<Stylesheet>, String),
    /// Placeholder for requests that complete but produce no usable resource.
    None,
}

// ---------------------------------------------------------------------------
// ResourceHandler -- generic handler scaffold
// ---------------------------------------------------------------------------

/// Generic scaffolding for resource network handlers.
///
/// `T` carries handler-specific state (e.g. [`StylesheetHandler`], [`ImageHandler`]).
/// The handler sends its result back to the document via the `tx` channel.
pub(crate) struct ResourceHandler<T: Send + Sync + 'static> {
    doc_id: usize,
    request_id: usize,
    node_id: Option<usize>,
    requested_url: Option<String>,
    tx: Sender<DocumentEvent>,
    shell_provider: Arc<dyn ShellProvider>,
    responded: AtomicBool,
    data: T,
}

impl<T: Send + Sync + 'static> ResourceHandler<T> {
    /// Create a new `ResourceHandler`, auto-assigning a unique request ID.
    pub(crate) fn new(
        tx: Sender<DocumentEvent>,
        doc_id: usize,
        node_id: Option<usize>,
        shell_provider: Arc<dyn ShellProvider>,
        data: T,
    ) -> Self {
        static REQUEST_ID_COUNTER: AtomicUsize = AtomicUsize::new(0);
        Self {
            request_id: REQUEST_ID_COUNTER.fetch_add(1, Ordering::Relaxed),
            doc_id,
            node_id,
            requested_url: None,
            tx,
            shell_provider,
            responded: AtomicBool::new(false),
            data,
        }
    }

    /// Create a new `ResourceHandler` and box-erase it into `Box<dyn NetHandler>`.
    pub(crate) fn boxed(
        tx: Sender<DocumentEvent>,
        doc_id: usize,
        node_id: Option<usize>,
        shell_provider: Arc<dyn ShellProvider>,
        data: T,
    ) -> Box<dyn NetHandler>
    where
        ResourceHandler<T>: NetHandler,
    {
        Box::new(Self::new(tx, doc_id, node_id, shell_provider, data)) as _
    }

    /// Create a boxed `ResourceHandler` that remembers the original requested URL
    /// so redirected responses still match `pending_images` accurately.
    pub(crate) fn boxed_with_url(
        tx: Sender<DocumentEvent>,
        doc_id: usize,
        node_id: Option<usize>,
        requested_url: String,
        shell_provider: Arc<dyn ShellProvider>,
        data: T,
    ) -> Box<dyn NetHandler>
    where
        ResourceHandler<T>: NetHandler,
    {
        let mut handler = Self::new(tx, doc_id, node_id, shell_provider, data);
        handler.requested_url = Some(requested_url);
        Box::new(handler) as _
    }

    /// The unique ID assigned to this request.
    pub(crate) fn request_id(&self) -> usize {
        self.request_id
    }

    /// Send the resource load result back to the document and request a redraw.
    fn respond(&self, resolved_url: String, result: Result<Resource, String>) {
        if self.responded.swap(true, Ordering::AcqRel) {
            return;
        }
        let response = ResourceLoadResponse {
            request_id: self.request_id,
            node_id: self.node_id,
            requested_url: self.requested_url.clone(),
            resolved_url: Some(resolved_url),
            result,
        };
        let _ = self.tx.send(DocumentEvent::ResourceLoad(response));
        self.shell_provider.request_redraw();
    }
}

impl<T: Send + Sync + 'static> Drop for ResourceHandler<T> {
    fn drop(&mut self) {
        // If the network provider drops this handler without ever delivering bytes
        // (e.g. 404, DNS failure, timeout, or cancellation), notify the document so
        // `pending_critical_resources` is cleared instead of blanking the page forever.
        if !self.responded.swap(true, Ordering::AcqRel) {
            let response = ResourceLoadResponse {
                request_id: self.request_id,
                node_id: self.node_id,
                requested_url: self.requested_url.clone(),
                resolved_url: None,
                result: Err(String::from("Resource load aborted or failed")),
            };
            let _ = self.tx.send(DocumentEvent::ResourceLoad(response));
            self.shell_provider.request_redraw();
        }
    }
}

// ---------------------------------------------------------------------------
// ResourceLoadResponse
// ---------------------------------------------------------------------------

/// The result of a resource fetch, delivered to the document via the event channel.
#[allow(unused)]
pub struct ResourceLoadResponse {
    /// The unique request ID (matches [`ResourceHandler::request_id`]).
    pub request_id: usize,
    /// The node that initiated the request (if any).
    pub node_id: Option<usize>,
    /// The original URL requested before any HTTP redirects.
    pub requested_url: Option<String>,
    /// The final URL after any redirects.
    pub resolved_url: Option<String>,
    /// The loaded resource, or an error message.
    pub result: Result<Resource, String>,
}

// ---------------------------------------------------------------------------
// Stylesheet handling
// ---------------------------------------------------------------------------

/// Handler-specific data for fetching a top-level `<link>` stylesheet.
pub struct StylesheetHandler {
    /// The URL this stylesheet was fetched from (used as the base for relative URLs within the CSS).
    pub source_url: Url,
    /// Optional HTML `media="..."` attribute from the `<link>` element.
    pub media: Option<String>,
    /// The Stylo shared lock used for stylesheet parsing.
    pub guard: SharedRwLock,
    /// The network provider, needed for fetching nested `@import` rules.
    pub net_provider: Arc<dyn NetProvider>,
}

/// Decode CSS bytes per CSS Syntax Level 3 §3.2:
/// 1. BOM (`UTF-8`, `UTF-16LE`, `UTF-16BE`)
/// 2. Leading `@charset "...";` rule in ASCII bytes
/// 3. Fallback UTF-8 (lossy — never drops an entire stylesheet over one non-UTF-8 byte).
pub(crate) fn decode_css_bytes(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    if let Some((enc, bom_len)) = encoding_rs::Encoding::for_bom(bytes) {
        let (cow, _) = enc.decode_without_bom_handling(&bytes[bom_len..]);
        return cow;
    }
    // Exact CSS Syntax Level 3 `@charset "<label>";` byte prefix at byte 0.
    const PREFIX: &[u8] = b"@charset \"";
    if bytes.starts_with(PREFIX) {
        let rest = &bytes[PREFIX.len()..bytes.len().min(PREFIX.len() + 64)];
        if let Some(end) = rest.windows(2).position(|w| w == b"\";") {
            if let Some(enc) = encoding_rs::Encoding::for_label(&rest[..end]) {
                // CSS Syntax §3.2: UTF-16 labels in @charset decode as UTF-8.
                let enc = if enc == encoding_rs::UTF_16LE || enc == encoding_rs::UTF_16BE {
                    encoding_rs::UTF_8
                } else {
                    enc
                };
                let (cow, _) = enc.decode_without_bom_handling(bytes);
                return cow;
            }
        }
    }
    let (cow, _) = encoding_rs::UTF_8.decode_without_bom_handling(bytes);
    cow
}

impl NetHandler for ResourceHandler<StylesheetHandler> {
    fn bytes(self: Box<Self>, resolved_url: String, bytes: Bytes) {
        let css = decode_css_bytes(&bytes);
        let effective_url = Url::parse(&resolved_url).unwrap_or_else(|_| self.data.source_url.clone());
        let url_extra: UrlExtraData = effective_url.into();
        let media_list = crate::document::parse_media_list(self.data.media.as_deref(), &url_extra);
        let sheet = Stylesheet::from_str(
            css.as_ref(),
            url_extra,
            Origin::Author,
            ServoArc::new(self.data.guard.wrap(media_list)),
            self.data.guard.clone(),
            Some(&StylesheetLoader {
                tx: self.tx.clone(),
                doc_id: self.doc_id,
                node_id: self.node_id,
                net_provider: self.data.net_provider.clone(),
                shell_provider: self.shell_provider.clone(),
                import_depth: 0,
            }),
            None, // error_reporter
            QuirksMode::NoQuirks,
            AllowImportRules::Yes,
        );

        let svg_css = crate::util::extract_svg_css_rules(css.as_ref());
        self.respond(
            resolved_url,
            Ok(Resource::Css(DocumentStyleSheet(ServoArc::new(sheet)), svg_css)),
        );
    }
}

// ---------------------------------------------------------------------------
// StylesheetLoader -- handles @import rules
// ---------------------------------------------------------------------------

/// Loader passed to Servo's CSS parser to handle `@import` rules.
///
/// When the parser encounters an `@import`, it calls [`request_stylesheet`] which
/// fires off a network fetch for the imported stylesheet.
const MAX_CSS_IMPORT_DEPTH: u8 = 16;

#[derive(Clone)]
pub(crate) struct StylesheetLoader {
    pub(crate) tx: Sender<DocumentEvent>,
    pub(crate) doc_id: usize,
    pub(crate) node_id: Option<usize>,
    pub(crate) net_provider: Arc<dyn NetProvider>,
    pub(crate) shell_provider: Arc<dyn ShellProvider>,
    pub(crate) import_depth: u8,
}
impl ServoStylesheetLoader for StylesheetLoader {
    fn request_stylesheet(
        &self,
        url: CssUrl,
        location: SourceLocation,
        lock: &SharedRwLock,
        media: ServoArc<Locked<MediaList>>,
        supports: Option<ImportSupportsCondition>,
        layer: ImportLayer,
    ) -> ServoArc<Locked<ImportRule>> {
        if !supports.as_ref().is_none_or(|s| s.enabled) || self.import_depth >= MAX_CSS_IMPORT_DEPTH {
            return ServoArc::new(lock.wrap(ImportRule {
                url,
                stylesheet: ImportSheet::new_refused(),
                supports,
                layer,
                source_location: location,
            }));
        }

        let Some(resolved) = url.url().cloned() else {
            return ServoArc::new(lock.wrap(ImportRule {
                url,
                stylesheet: ImportSheet::new_refused(),
                supports,
                layer,
                source_location: location,
            }));
        };

        let import = ImportRule {
            url,
            stylesheet: ImportSheet::new_pending(),
            supports,
            layer,
            source_location: location,
        };

        let mut next_loader = self.clone();
        next_loader.import_depth = self.import_depth.saturating_add(1);
        let import = ServoArc::new(lock.wrap(import));
        self.net_provider.fetch(
            self.doc_id,
            Request::get(resolved.as_ref().clone()),
            ResourceHandler::boxed(
                self.tx.clone(),
                self.doc_id,
                self.node_id,
                self.shell_provider.clone(),
                NestedStylesheetHandler {
                    url: resolved,
                    loader: next_loader,
                    lock: lock.clone(),
                    media,
                    import_rule: import.clone(),
                },
            ),
        );

        import
    }
}

// ---------------------------------------------------------------------------
// Nested stylesheet handling (@import)
// ---------------------------------------------------------------------------

/// Handler-specific data for a stylesheet loaded via `@import`.
struct NestedStylesheetHandler {
    loader: StylesheetLoader,
    lock: SharedRwLock,
    url: ServoArc<Url>,
    media: ServoArc<Locked<MediaList>>,
    import_rule: ServoArc<Locked<ImportRule>>,
}

impl NetHandler for ResourceHandler<NestedStylesheetHandler> {
    fn bytes(self: Box<Self>, resolved_url: String, bytes: Bytes) {
        let css = decode_css_bytes(&bytes);
        let url_extra = Url::parse(&resolved_url)
            .map(UrlExtraData::from)
            .unwrap_or_else(|_| UrlExtraData(self.data.url.clone()));

        let sheet = ServoArc::new(Stylesheet::from_str(
            css.as_ref(),
            url_extra,
            Origin::Author,
            self.data.media.clone(),
            self.data.lock.clone(),
            Some(&self.data.loader),
            None, // error_reporter
            QuirksMode::NoQuirks,
            AllowImportRules::Yes,
        ));

        let mut guard = self.data.lock.write();
        self.data.import_rule.write_with(&mut guard).stylesheet = ImportSheet::Sheet(sheet.clone());
        drop(guard);

        let svg_css = crate::util::extract_svg_css_rules(css.as_ref());
        self.respond(resolved_url, Ok(Resource::StylesheetUpdated(sheet, svg_css)))
    }
}

// ---------------------------------------------------------------------------
// Font handling
// ---------------------------------------------------------------------------

/// Bounded global cache of decompressed font bytes keyed by resolved font URL.
/// Prevents repeated WOFF/WOFF2 decompression across navigations, tabs, and
/// duplicate `@font-face` blocks pointing at the same variable font file.
fn decoded_font_cache() -> &'static Mutex<HashMap<String, Bytes>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Bytes>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

const MAX_DECODED_FONTS: usize = 128;

/// Handler-specific data for fetching a `@font-face` font.
///
/// Stores the font format hint (if known) so the handler can attempt WOFF
/// decompression when appropriate.
/// A font for an `@font-face` rule: its format, and the rule's family name.
struct FontFaceHandler(FontFaceSourceFormatKeyword, Option<String>);

impl NetHandler for ResourceHandler<FontFaceHandler> {
    fn bytes(mut self: Box<Self>, resolved_url: String, bytes: Bytes) {
        if let Ok(cache) = decoded_font_cache().lock() {
            if let Some(cached) = cache.get(&resolved_url) {
                let family = self.data.1.clone();
                return self.respond(resolved_url, Ok(Resource::Font(cached.clone(), family)));
            }
        }
        let result = self.data.parse(bytes);
        if let Ok(Resource::Font(ref decoded, _)) = result {
            if let Ok(mut cache) = decoded_font_cache().lock() {
                if cache.len() >= MAX_DECODED_FONTS && !cache.contains_key(&resolved_url) {
                    cache.clear();
                }
                cache.insert(resolved_url.clone(), decoded.clone());
            }
        }
        self.respond(resolved_url, result)
    }
}

impl FontFaceHandler {
    /// Parse (and optionally decompress) raw font bytes into a [`Resource::Font`].
    fn parse(&mut self, bytes: Bytes) -> Result<Resource, String> {
        // Auto-detect format from magic bytes if no format hint was provided
        if self.0 == FontFaceSourceFormatKeyword::None && bytes.len() >= 4 {
            self.0 = match &bytes.as_ref()[0..4] {
                // WOFF (v1) files begin with 0x774F4646 ('wOFF' in ascii)
                // See: <https://w3c.github.io/woff/woff1/spec/Overview.html#WOFFHeader>
                #[cfg(any(feature = "woff-c", feature = "woff-rust"))]
                b"wOFF" => FontFaceSourceFormatKeyword::Woff,
                // WOFF2 files begin with 0x774F4632 ('wOF2' in ascii)
                // See: <https://w3c.github.io/woff/woff2/#woff20Header>
                #[cfg(any(feature = "woff-c", feature = "woff-rust"))]
                b"wOF2" => FontFaceSourceFormatKeyword::Woff2,
                // Opentype fonts with CFF data begin with 0x4F54544F ('OTTO' in ascii)
                // See: <https://learn.microsoft.com/en-us/typography/opentype/spec/otff#organization-of-an-opentype-font>
                b"OTTO" => FontFaceSourceFormatKeyword::Opentype,
                // Opentype fonts with truetype outlines begin with 0x00010000
                // See: <https://learn.microsoft.com/en-us/typography/opentype/spec/otff#organization-of-an-opentype-font>
                &[0x00, 0x01, 0x00, 0x00] => FontFaceSourceFormatKeyword::Truetype,
                // Truetype fonts begin with 0x74727565 ('true' in ascii)
                // See: <https://developer.apple.com/fonts/TrueType-Reference-Manual/RM06/Chap6.html#ScalerTypeNote>
                b"true" => FontFaceSourceFormatKeyword::Truetype,
                _ => FontFaceSourceFormatKeyword::None,
            }
        }

        // Satisfy rustc's mutability linting with woff feature both enabled/disabled
        #[cfg(any(feature = "woff-c", feature = "woff-rust"))]
        let mut bytes = bytes;

        match self.0 {
            #[cfg(any(feature = "woff-c", feature = "woff-rust"))]
            FontFaceSourceFormatKeyword::Woff => {
                #[cfg(feature = "tracing")]
                tracing::info!("Decompressing woff1 font");

                #[cfg(feature = "woff-c")]
                let decompressed = woff::version1::decompress(&bytes);

                #[cfg(all(feature = "woff-rust", not(feature = "woff-c")))]
                let decompressed = wuff::decompress_woff1(&bytes).ok();

                if let Some(decompressed) = decompressed {
                    bytes = Bytes::from(decompressed);
                } else {
                    #[cfg(feature = "tracing")]
                    tracing::warn!("Failed to decompress woff1 font");
                    return Err(String::from("Failed to decompress woff1 font"));
                }
            }
            #[cfg(any(feature = "woff-c", feature = "woff-rust"))]
            FontFaceSourceFormatKeyword::Woff2 => {
                #[cfg(feature = "tracing")]
                tracing::info!("Decompressing woff2 font");

                #[cfg(feature = "woff-c")]
                let decompressed = woff::version2::decompress(&bytes);

                #[cfg(all(feature = "woff-rust", not(feature = "woff-c")))]
                let decompressed = wuff::decompress_woff2(&bytes).ok();

                if let Some(decompressed) = decompressed {
                    bytes = Bytes::from(decompressed);
                } else {
                    #[cfg(feature = "tracing")]
                    tracing::warn!("Failed to decompress woff2 font");
                    return Err(String::from("Failed to decompress woff2 font"));
                }
            }
            FontFaceSourceFormatKeyword::None => {
                // Unrecognized format -- nothing to return
                return Ok(Resource::None);
            }
            _ => {}
        }

        Ok(Resource::Font(bytes, self.1.clone()))
    }
}

// ---------------------------------------------------------------------------
// Font face fetching from @font-face rules (with unicode-range filtering)
// ---------------------------------------------------------------------------

/// A `@font-face` rule whose `unicode-range` did not match any character in the
/// document yet; kept on `BaseDocument` so it fetches on-demand if matching text
/// appears later.
#[derive(Clone, Debug)]
pub(crate) struct DeferredFontFace {
    pub(crate) url: Url,
    pub(crate) format: FontFaceSourceFormatKeyword,
    pub(crate) family: Option<String>,
    pub(crate) unicode_ranges: Vec<(u32, u32)>,
    pub(crate) node_id: Option<usize>,
}

/// Compact summary of Unicode codepoints currently present in a document's text.
pub(crate) struct DocCodepoints {
    ascii: [bool; 128],
    non_ascii: HashSet<u32>,
    has_any_text: bool,
}

impl Default for DocCodepoints {
    fn default() -> Self {
        Self {
            ascii: [false; 128],
            non_ascii: HashSet::new(),
            has_any_text: false,
        }
    }
}

impl DocCodepoints {
    /// Record all codepoints in `text`; returns `true` iff at least one previously
    /// unseen codepoint was added.
    #[inline]
    pub(crate) fn insert_str(&mut self, text: &str) -> bool {
        let mut added = false;
        for ch in text.chars() {
            let cp = ch as u32;
            if cp < 128 {
                if cp >= 0x20 {
                    let slot = &mut self.ascii[cp as usize];
                    if !*slot {
                        *slot = true;
                        added = true;
                    }
                    if !self.has_any_text {
                        self.has_any_text = true;
                        added = true;
                    }
                }
            } else {
                if self.non_ascii.insert(cp) {
                    added = true;
                }
                if !self.has_any_text {
                    self.has_any_text = true;
                    added = true;
                }
            }
        }
        added
    }

    pub(crate) fn merge_from(&mut self, other: &Self) {
        if other.has_any_text {
            self.has_any_text = true;
        }
        for i in 0x20..128 {
            if other.ascii[i] {
                self.ascii[i] = true;
            }
        }
        for &cp in &other.non_ascii {
            self.non_ascii.insert(cp);
        }
    }

    pub(crate) fn from_nodes(nodes: &slab::Slab<crate::Node>) -> Self {
        let mut out = Self::default();
        for (_, node) in nodes.iter() {
            match &node.data {
                crate::NodeData::Text(t) => {
                    // Ignore non-rendered script/style/template/title text so code comments or
                    // string literals never trigger unneeded font subset downloads.
                    let in_non_rendered = node
                        .parent
                        .and_then(|pid| nodes.get(pid))
                        .and_then(|p| p.element_data())
                        .is_some_and(|el| {
                            matches!(
                                el.name.local.as_ref(),
                                "script" | "style" | "noscript" | "template" | "title"
                            )
                        });
                    if in_non_rendered {
                        continue;
                    }
                    out.insert_str(&t.content);
                }
                crate::NodeData::Element(el) => {
                    if let Some(ti) = el.text_input_data() {
                        out.insert_str(ti.editor.raw_text());
                    }
                }
                _ => {}
            }
        }
        out
    }

    pub(crate) fn matches_ranges(&self, ranges: &[(u32, u32)]) -> bool {
        if ranges.is_empty() {
            return true;
        }
        // Before any body text exists (e.g. head stylesheet loaded early), eagerly
        // permit Basic Latin subsets and defer other script subsets until text arrives.
        if !self.has_any_text {
            return ranges.iter().any(|&(s, e)| s <= 0x007F && e >= 0x0020);
        }
        for &(start, end) in ranges {
            if start <= 0x7F {
                let lo = start.max(0x20) as usize;
                let hi = end.min(0x7F) as usize;
                if lo <= hi && self.ascii[lo..=hi].iter().any(|&b| b) {
                    return true;
                }
            }
            if end >= 0x80 && self.non_ascii.iter().any(|&cp| cp >= start && cp <= end) {
                return true;
            }
        }
        false
    }
}

/// Dispatch a single font face fetch (serving from `decoded_font_cache` if cached).
#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch_font_face(
    tx: Sender<DocumentEvent>,
    doc_id: usize,
    node_id: Option<usize>,
    url: Url,
    format: FontFaceSourceFormatKeyword,
    family: Option<String>,
    network_provider: &Arc<dyn NetProvider>,
    shell_provider: &Arc<dyn ShellProvider>,
    seen_fonts: &mut HashSet<(String, Option<String>)>,
) {
    let url_str = url.as_str().to_string();
    let key = (url_str.clone(), family.clone());
    if !seen_fonts.insert(key) {
        return;
    }

    // Serve already-decompressed font bytes straight from memory
    // without hitting the network or re-running WOFF2 decompression.
    if let Ok(cache) = decoded_font_cache().lock() {
        if let Some(cached) = cache.get(&url_str) {
            let handler = ResourceHandler::new(
                tx,
                doc_id,
                node_id,
                shell_provider.clone(),
                FontFaceHandler(format, family.clone()),
            );
            handler.respond(url_str, Ok(Resource::Font(cached.clone(), family)));
            return;
        }
    }

    network_provider.fetch(
        doc_id,
        Request::get(url),
        ResourceHandler::boxed(
            tx,
            doc_id,
            node_id,
            shell_provider.clone(),
            FontFaceHandler(format, family),
        ),
    );
}

/// Like [`fetch_font_face`], but only scans `nodes` for codepoints if the
/// stylesheet actually contains at least one `@font-face` rule.
/// Returns `true` if `nodes` was scanned (so the caller can clear `text_content_dirty`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn fetch_font_face_for_nodes(
    tx: Sender<DocumentEvent>,
    doc_id: usize,
    node_id: Option<usize>,
    sheet: &Stylesheet,
    network_provider: &Arc<dyn NetProvider>,
    shell_provider: &Arc<dyn ShellProvider>,
    read_guard: &SharedRwLockReadGuard,
    seen_fonts: Option<&mut HashSet<(String, Option<String>)>>,
    nodes: &slab::Slab<crate::Node>,
    seen_codepoints: &mut DocCodepoints,
    deferred: Option<&mut Vec<DeferredFontFace>>,
) -> bool {
    let has_font_face = sheet
        .contents(read_guard)
        .rules(read_guard)
        .iter()
        .any(|rule| matches!(rule, CssRule::FontFace(_)));
    if !has_font_face {
        return false;
    }
    let codepoints = DocCodepoints::from_nodes(nodes);
    seen_codepoints.merge_from(&codepoints);
    fetch_font_face(
        tx,
        doc_id,
        node_id,
        sheet,
        network_provider,
        shell_provider,
        read_guard,
        seen_fonts,
        Some(seen_codepoints),
        deferred,
    );
    true
}

/// Scans a stylesheet for `@font-face` rules and fetches the fonts they reference
/// whose `unicode-range` intersects the document's text (deferring unmatched
/// subsets like Cyrillic/Greek/Vietnamese on Latin-only pages).
#[allow(clippy::too_many_arguments)]
pub(crate) fn fetch_font_face(
    tx: Sender<DocumentEvent>,
    doc_id: usize,
    node_id: Option<usize>,
    sheet: &Stylesheet,
    network_provider: &Arc<dyn NetProvider>,
    shell_provider: &Arc<dyn ShellProvider>,
    read_guard: &SharedRwLockReadGuard,
    mut seen_fonts: Option<&mut HashSet<(String, Option<String>)>>,
    codepoints: Option<&DocCodepoints>,
    mut deferred: Option<&mut Vec<DeferredFontFace>>,
) {
    let mut local_seen = HashSet::new();
    sheet
        .contents(read_guard)
        .rules(read_guard)
        .iter()
        .filter_map(|rule| match rule {
            CssRule::FontFace(font_face) => {
                let rule = font_face.read_with(read_guard);
                let family = rule.family.as_ref().map(|f| f.name.to_string());
                let ranges: Vec<(u32, u32)> = rule
                    .unicode_range
                    .as_ref()
                    .map(|rs| rs.iter().map(|r| (r.start, r.end)).collect())
                    .unwrap_or_default();
                rule.sources.as_ref().map(|sources| (sources, family, ranges))
            }
            _ => None,
        })
        .for_each(|(source_list, family, unicode_ranges)| {
            // Find the first font source in the source list that specifies a font of a type
            // that we support.
            let preferred_source = source_list
                .0
                .iter()
                .filter_map(|source| match source {
                    Source::Url(url_source) => Some(url_source),
                    // TODO: support local fonts in @font-face
                    Source::Local(_) => None,
                })
                .find_map(|url_source| {
                    let mut format = match &url_source.format_hint {
                        Some(FontFaceSourceFormat::Keyword(fmt)) => *fmt,
                        Some(FontFaceSourceFormat::String(str)) => match str.as_str() {
                            "woff2" => FontFaceSourceFormatKeyword::Woff2,
                            "ttf" => FontFaceSourceFormatKeyword::Truetype,
                            "otf" => FontFaceSourceFormatKeyword::Opentype,
                            _ => FontFaceSourceFormatKeyword::None,
                        },
                        _ => FontFaceSourceFormatKeyword::None,
                    };
                    if format == FontFaceSourceFormatKeyword::None {
                        let (_, end) = url_source.url.as_str().rsplit_once('.')?;
                        format = match end {
                            "woff2" => FontFaceSourceFormatKeyword::Woff2,
                            "woff" => FontFaceSourceFormatKeyword::Woff,
                            "ttf" => FontFaceSourceFormatKeyword::Truetype,
                            "otf" => FontFaceSourceFormatKeyword::Opentype,
                            "svg" => FontFaceSourceFormatKeyword::Svg,
                            "eot" => FontFaceSourceFormatKeyword::EmbeddedOpentype,
                            _ => FontFaceSourceFormatKeyword::None,
                        }
                    }

                    if matches!(
                        format,
                        FontFaceSourceFormatKeyword::Svg
                            | FontFaceSourceFormatKeyword::EmbeddedOpentype
                    ) {
                        #[cfg(feature = "tracing")]
                        tracing::warn!("Skipping unsupported font of type {:?}", format);
                        return None;
                    }

                    #[cfg(all(not(feature = "woff-c"), not(feature = "woff-rust")))]
                    if matches!(
                        format,
                        FontFaceSourceFormatKeyword::Woff | FontFaceSourceFormatKeyword::Woff2
                    ) {
                        #[cfg(feature = "tracing")]
                        tracing::warn!("Skipping unsupported font of type {:?}", format);
                        return None;
                    }

                    let url = url_source.url.url()?.as_ref().clone();
                    Some((url, format))
                });

            if let Some((url, format)) = preferred_source {
                if let Some(cp) = codepoints
                    && !cp.matches_ranges(&unicode_ranges)
                {
                    if let Some(def) = deferred.as_deref_mut()
                        && def.len() < 256
                    {
                        def.push(DeferredFontFace {
                            url,
                            format,
                            family,
                            unicode_ranges,
                            node_id,
                        });
                    }
                    return;
                }
                let seen = match seen_fonts.as_deref_mut() {
                    Some(s) => s,
                    None => &mut local_seen,
                };
                dispatch_font_face(
                    tx.clone(),
                    doc_id,
                    node_id,
                    url,
                    format,
                    family,
                    network_provider,
                    shell_provider,
                    seen,
                );
            }
        })
}

// ---------------------------------------------------------------------------
// Image handling
// ---------------------------------------------------------------------------

type DecodedRaster = (u32, u32, Arc<Vec<u8>>, bool, u64);
const MAX_DECODED_IMAGES: usize = 64;
const MAX_DECODED_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_DECODED_IMAGE_DIM: u32 = 16_384;
const MAX_DECODED_ALLOC_BYTES: u64 = 128 * 1024 * 1024;

struct DecodedImageCache {
    entries: HashMap<(String, usize, u64), DecodedRaster>,
    total_bytes: usize,
    clock: u64,
}

fn decoded_image_cache() -> &'static Mutex<DecodedImageCache> {
    static CACHE: OnceLock<Mutex<DecodedImageCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(DecodedImageCache {
            entries: HashMap::new(),
            total_bytes: 0,
            clock: 0,
        })
    })
}

/// Fast full-buffer 64-bit word hash (no sparse sampling collisions).
fn hash_image_bytes(bytes: &[u8]) -> u64 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mut h: u64 = (bytes.len() as u64).wrapping_mul(K);
    let mut chunks = bytes.chunks_exact(8);
    for chunk in chunks.by_ref() {
        let word = u64::from_le_bytes(chunk.try_into().unwrap());
        h = (h.rotate_left(5) ^ word).wrapping_mul(K);
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut tail = 0u64;
        for (i, &b) in rem.iter().enumerate() {
            tail |= u64::from(b) << (i * 8);
        }
        h = (h.rotate_left(5) ^ tail).wrapping_mul(K);
    }
    h ^ (h >> 33)
}

#[cfg(feature = "svg")]
#[inline]
fn looks_like_svg(bytes: &[u8], resolved_url: &str) -> bool {
    let trimmed = bytes
        .iter()
        .position(|&b| !b.is_ascii_whitespace())
        .map_or(&[][..], |i| &bytes[i..]);
    if trimmed.starts_with(b"<svg") || trimmed.starts_with(b"<?xml") || trimmed.starts_with(b"<!DOCTYPE svg") {
        return true;
    }
    let path_end = resolved_url.find(['?', '#']).unwrap_or(resolved_url.len());
    let path = &resolved_url.as_bytes()[..path_end];
    path.len() >= 4
        && path[path.len() - 4..].eq_ignore_ascii_case(b".svg")
        && trimmed.starts_with(b"<")
}

/// Check whether an RGBA8 buffer has alpha == 255 for every pixel.
#[inline]
fn rgba_is_opaque(rgba: &[u8]) -> bool {
    let mut chunks = rgba.chunks_exact(16);
    for c in chunks.by_ref() {
        if (c[3] & c[7] & c[11] & c[15]) != 255 {
            return false;
        }
    }
    for px in chunks.remainder().chunks_exact(4) {
        if px[3] != 255 {
            return false;
        }
    }
    true
}

/// Handler-specific data for fetching an image (raster or SVG).
pub struct ImageHandler {
    kind: ImageType,
}

impl ImageHandler {
    /// Create a new image handler for the given image type.
    pub fn new(kind: ImageType) -> Self {
        Self { kind }
    }
}

impl NetHandler for ResourceHandler<ImageHandler> {
    fn bytes(self: Box<Self>, resolved_url: String, bytes: Bytes) {
        // Skip raster probing + decoded raster cache lookup for SVG payloads.
        #[cfg(feature = "svg")]
        if looks_like_svg(&bytes, &resolved_url) {
            if let Ok(tree) = crate::util::parse_svg_cached(&bytes) {
                return self.respond(resolved_url, Ok(Resource::Svg(self.data.kind, tree)));
            }
        }

        let key = (resolved_url.clone(), bytes.len(), hash_image_bytes(&bytes));
        if let Ok(mut cache) = decoded_image_cache().lock() {
            let next_clock = cache.clock.wrapping_add(1);
            cache.clock = next_clock;
            if let Some((w, h, rgba, is_opaque, last_used)) = cache.entries.get_mut(&key) {
                *last_used = next_clock;
                let kind = self.data.kind;
                let res = Resource::Image(kind, *w, *h, Arc::clone(rgba), *is_opaque);
                drop(cache);
                return self.respond(resolved_url, Ok(res));
            }
        }
        let result = self.data.parse(bytes);
        if let Ok(Resource::Image(_, w, h, ref rgba, is_opaque)) = result {
            let sz = rgba.len();
            if sz <= MAX_DECODED_IMAGE_BYTES / 2
                && let Ok(mut cache) = decoded_image_cache().lock()
            {
                let next_clock = cache.clock.wrapping_add(1);
                cache.clock = next_clock;
                while !cache.entries.is_empty()
                    && (cache.entries.len() >= MAX_DECODED_IMAGES
                        || cache.total_bytes.saturating_add(sz) > MAX_DECODED_IMAGE_BYTES)
                {
                    // Evict least-recently-used entry instead of clearing the entire cache.
                    if let Some(evict_key) = cache
                        .entries
                        .iter()
                        .min_by_key(|(_, entry)| entry.4)
                        .map(|(k, _)| k.clone())
                    {
                        if let Some((_, _, old_rgba, _, _)) = cache.entries.remove(&evict_key) {
                            cache.total_bytes = cache.total_bytes.saturating_sub(old_rgba.len());
                        }
                    } else {
                        break;
                    }
                }
                cache.total_bytes += sz;
                cache
                    .entries
                    .insert(key, (w, h, Arc::clone(rgba), is_opaque, next_clock));
            }
        }
        self.respond(resolved_url, result)
    }
}

impl ImageHandler {
    /// Attempt to decode the raw bytes as a raster image, falling back to SVG
    /// if the `svg` feature is enabled.
    fn parse(&self, bytes: Bytes) -> Result<Resource, String> {
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_DECODED_IMAGE_DIM);
        limits.max_image_height = Some(MAX_DECODED_IMAGE_DIM);
        limits.max_alloc = Some(MAX_DECODED_ALLOC_BYTES);

        let mut reader = image::ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()
            .expect("IO errors impossible with Cursor");
        reader.limits(limits);

        // Try parse as raster image
        if let Ok(image) = reader.decode() {
            let (width, height) = (image.width(), image.height());
            let known_opaque = matches!(
                image,
                image::DynamicImage::ImageRgb8(_)
                    | image::DynamicImage::ImageLuma8(_)
                    | image::DynamicImage::ImageRgb16(_)
                    | image::DynamicImage::ImageLuma16(_)
                    | image::DynamicImage::ImageRgb32F(_)
            );
            let raw_rgba8_data = image.into_rgba8().into_raw();
            let is_opaque = known_opaque || rgba_is_opaque(&raw_rgba8_data);
            return Ok(Resource::Image(
                self.kind,
                width,
                height,
                Arc::new(raw_rgba8_data),
                is_opaque,
            ));
        };

        #[cfg(feature = "svg")]
        {
            use crate::util::parse_svg_cached;
            if let Ok(tree) = parse_svg_cached(&bytes) {
                return Ok(Resource::Svg(self.kind, tree));
            }
        }

        Err(String::from("Could not parse image"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_range_filtering_matches_only_needed_subsets() {
        let mut cp = DocCodepoints {
            ascii: [false; 128],
            non_ascii: HashSet::new(),
            has_any_text: true,
        };
        for ch in "Hello SoftN! — 2026".chars() {
            let v = ch as u32;
            if v < 128 {
                cp.ascii[v as usize] = true;
            } else {
                cp.non_ascii.insert(v);
            }
        }
        // Unrestricted rule always matches
        assert!(cp.matches_ranges(&[]));
        // Basic Latin matches
        assert!(cp.matches_ranges(&[(0x0000, 0x00FF)]));
        // General punctuation (em-dash U+2014) matches
        assert!(cp.matches_ranges(&[(0x2000, 0x206F)]));
        // Cyrillic, Greek, Vietnamese do NOT match Latin-only document
        assert!(!cp.matches_ranges(&[(0x0400, 0x045F)]));
        assert!(!cp.matches_ranges(&[(0x0370, 0x03FF)]));
        assert!(!cp.matches_ranges(&[(0x0102, 0x0103), (0x1EA0, 0x1EF9)]));

        // Once Cyrillic text appears, Cyrillic range matches
        cp.non_ascii.insert('П' as u32);
        assert!(cp.matches_ranges(&[(0x0400, 0x045F)]));
    }

    #[test]
    fn round3_decode_css_bytes_handles_charset_bom_and_invalid_utf8() {
        // @charset "windows-1252"; decodes 0xE9 -> 'é'
        let css = b"@charset \"windows-1252\";\n.a::after { content: \"caf\xe9\"; }";
        let decoded = decode_css_bytes(css);
        assert!(decoded.contains("café"), "got: {decoded}");

        // UTF-8 BOM is stripped
        let bom_css = b"\xEF\xBB\xBFbody { color: red; }";
        assert_eq!(decode_css_bytes(bom_css), "body { color: red; }");

        // Invalid UTF-8 bytes never drop the entire stylesheet
        let bad_css = b"/* \xff\xfe */ .ok { display: flex; }";
        let lossy = decode_css_bytes(bad_css);
        assert!(lossy.contains(".ok { display: flex; }"), "got: {lossy}");
    }
}
