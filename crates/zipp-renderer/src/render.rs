//! Core document painting logic.
//!
//! [`DocumentPainter`] walks the resolved DOM tree emitting draw commands for
//! backgrounds, borders, text, images, and child elements. It coordinates
//! clipping layers, opacity, CSS transforms, and the debug overlay.

mod background;
mod box_shadow;
mod form_controls;

use std::any::Any;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use super::kurbo_css::{CssBox, Edge};
use crate::SELECTION_COLOR;
use crate::color::{Color, ToColorColor};
use crate::debug_overlay::render_debug_overlay;
use crate::kurbo_css::NonUniformRoundedRectRadii;
use crate::layers::LayerManager;
use crate::sizing::compute_object_fit;
use anyrender::{CustomPaint, Paint, PaintScene};
use crate::tinyskia::BlurLayer;
use zipp_dom::node::{
    ListItemLayout, ListItemLayoutPosition, Marker, NodeData, RasterImageData, SpecialElementData,
    TextInputData, TextNodeData,
};
use zipp_dom::{BaseDocument, ElementData, Node, local_name};
use zipp_dom::traits_src::devtools::DevtoolSettings;

use style::values::computed::BorderCornerRadius;
use style::{
    computed_values::border_collapse::T as BorderCollapse,
    dom::TElement,
    properties::{
        ComputedValues, generated::longhands::visibility::computed_value::T as StyloVisibility,
        style_structs::Font,
    },
    values::{
        computed::{CSSPixelLength, Overflow},
        specified::{BorderStyle, OutlineStyle, image::ImageRendering},
    },
};

use kurbo::{self, Affine, BezPath, Insets, Point, Rect, Stroke, Vec2};
use peniko::{self, Fill, ImageData, ImageSampler};
use style::values::generics::color::ColorOrAuto;
use taffy::Layout;

/// Short-lived painter that walks a resolved [`BaseDocument`] and emits draw
/// commands into a [`PaintScene`]. Created once per frame and discarded after
/// [`paint_scene`](Self::paint_scene) returns.
pub struct DocumentPainter<'dom> {
    /// The document whose tree is being painted.
    pub(crate) dom: &'dom BaseDocument,
    pub(crate) scale: f64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) initial_x: f64,
    pub(crate) initial_y: f64,
    pub(crate) layer_manager: LayerManager,
    /// Cached selection ranges for O(1) lookup: node_id -> (start_offset, end_offset)
    pub(crate) selection_ranges: HashMap<usize, (usize, usize)>,
    /// Cached root background color (resolved from <html> or <body> once at
    /// construction time to avoid DOM traversal on every frame).
    pub(crate) cached_bg_color: Option<Color>,
    /// When `<html>` has no background (transparent color and all `background-image: none`)
    /// and its first `<body>` child does, CSS Backgrounds Level 3 §2.11.2 propagates
    /// `<body>`'s background to the viewport canvas; this stores that `<body>` node ID so
    /// `paint_scene` paints its background images across the canvas and `<body>` itself
    /// skips double-painting its own background.
    pub(crate) propagated_body_bg_id: Option<usize>,
    /// Optional partial-repaint filter: `(target_nodes, ancestor_nodes)`.
    /// Elements strictly prior to the first target node skip drawing while
    /// ancestors still push clips and scroll offsets.
    pub(crate) skip_targets: Option<(HashSet<usize>, HashSet<usize>)>,
    pub(crate) skip_reached: Cell<bool>,
    /// Inherited CSS transform when painting an embedded `<iframe>` sub-document
    /// (e.g. `transform: translateY(-50%)` on the `<iframe>` or its ancestors).
    pub(crate) root_transform: Affine,
    /// Transformed viewport culling bounds `(x0, y0, x1, y1)` in device pixels.
    pub(crate) vp_bounds: (f64, f64, f64, f64),
}

impl<'dom> DocumentPainter<'dom> {
    /// Create a new DocumentPainter for the given document
    pub fn new(
        dom: &'dom BaseDocument,
        scale: f64,
        width: u32,
        height: u32,
        initial_x: f64,
        initial_y: f64,
    ) -> Self {
        let selection_ranges: HashMap<usize, (usize, usize)> = dom
            .get_text_selection_ranges()
            .into_iter()
            .map(|(node_id, start, end)| (node_id, (start, end)))
            .collect();

        let layer_manager = LayerManager::default();

        // Pre-compute root background color (and CSS Backgrounds Level 3 §2.11.2
        // canvas background propagation from `<body>` when `<html>` has neither a
        // non-transparent `background-color` nor any `background-image`).
        let (cached_bg_color, propagated_body_bg_id) = {
            use style::values::generics::image::GenericImage;
            let root_element = dom.as_ref().root_element();
            let root_styles = root_element.primary_styles();
            let html_bg_color = root_styles
                .as_ref()
                .map(|s| {
                    let cur = s.clone_color();
                    s.clone_background_color()
                        .resolve_to_absolute(&cur)
                        .as_srgb_color()
                })
                .unwrap_or(Color::TRANSPARENT);
            let html_has_bg_image = root_styles.as_ref().is_some_and(|s| {
                s.get_background()
                    .background_image
                    .0
                    .iter()
                    .any(|img| !matches!(img, GenericImage::None))
            });
            if html_bg_color.components[3] == 0.0 && !html_has_bg_image {
                let body_node = root_element.children.iter().find_map(|id| {
                    dom.as_ref()
                        .get_node(*id)
                        .filter(|node| node.data.is_element_with_tag_name(&local_name!("body")))
                });
                if let Some(body) = body_node
                    && let Some(style) = body.primary_styles()
                {
                    let current_color = style.clone_color();
                    let body_col = style
                        .clone_background_color()
                        .resolve_to_absolute(&current_color)
                        .as_srgb_color();
                    let body_has_image = style
                        .get_background()
                        .background_image
                        .0
                        .iter()
                        .any(|img| !matches!(img, GenericImage::None));
                    let propagated = (body_col.components[3] > 0.0 || body_has_image)
                        .then_some(body.id);
                    (Some(body_col), propagated)
                } else {
                    (None, None)
                }
            } else {
                (Some(html_bg_color), None)
            }
        };

        // A root whose used colour scheme is dark has a dark canvas, as in
        // browsers. Without it a `color-scheme: light dark` page with no
        // background of its own put its light `CanvasText` on white. The rule
        // matches stylo's `is_dark_color_scheme` (see third_party/stylo).
        let root_is_dark = dom.as_ref().root_element().primary_styles().is_some_and(|style| {
            use style::values::specified::color::ColorSchemeFlags;
            let bits = style.clone_color_scheme().bits;
            match (bits.contains(ColorSchemeFlags::LIGHT), bits.contains(ColorSchemeFlags::DARK)) {
                (false, true) => true,
                (true, true) => {
                    dom.as_ref().viewport().color_scheme
                        == zipp_dom::traits_src::shell::ColorScheme::Dark
                }
                _ => false,
            }
        });
        let cached_bg_color = match cached_bg_color {
            Some(color) if color.components[3] > 0.0 => Some(color),
            // Stylo's dark `Canvas`.
            _ if root_is_dark => Some(Color::from_rgb8(30, 30, 30)),
            other => other,
        };

        let vp_x0 = initial_x * scale;
        let vp_y0 = initial_y * scale;
        Self {
            dom,
            scale,
            width,
            height,
            initial_x,
            initial_y,
            layer_manager,
            selection_ranges,
            cached_bg_color,
            propagated_body_bg_id,
            skip_targets: None,
            skip_reached: Cell::new(false),
            root_transform: Affine::IDENTITY,
            vp_bounds: (vp_x0, vp_y0, vp_x0 + width as f64, vp_y0 + height as f64),
        }
    }

    /// Apply an inherited CSS transform (from a parent `<iframe>` and its ancestors).
    pub fn with_root_transform(mut self, transform: Affine) -> Self {
        self.root_transform = transform;
        if transform != Affine::IDENTITY {
            let x0 = self.initial_x * self.scale;
            let y0 = self.initial_y * self.scale;
            let x1 = x0 + self.width as f64;
            let y1 = y0 + self.height as f64;
            let p0 = transform * Point::new(x0, y0);
            let p1 = transform * Point::new(x1, y0);
            let p2 = transform * Point::new(x0, y1);
            let p3 = transform * Point::new(x1, y1);
            self.vp_bounds = (
                p0.x.min(p1.x).min(p2.x).min(p3.x),
                p0.y.min(p1.y).min(p2.y).min(p3.y),
                p0.x.max(p1.x).max(p2.x).max(p3.x),
                p0.y.max(p1.y).max(p2.y).max(p3.y),
            );
        }
        self
    }

    pub fn set_skip_until_nodes(&mut self, targets: &[usize]) {
        if targets.is_empty() {
            return;
        }
        let mut target_set = HashSet::with_capacity(targets.len());
        let mut ancestor_set = HashSet::new();
        for &tid in targets {
            target_set.insert(tid);
            let mut cur = self
                .dom
                .as_ref()
                .get_node(tid)
                .and_then(|n| n.layout_parent.get().or(n.parent));
            while let Some(pid) = cur {
                if !ancestor_set.insert(pid) {
                    break;
                }
                cur = self
                    .dom
                    .as_ref()
                    .get_node(pid)
                    .and_then(|n| n.layout_parent.get().or(n.parent));
            }
        }
        self.skip_targets = Some((target_set, ancestor_set));
        self.skip_reached.set(false);
    }

    #[inline]
    fn node_position(&self, node: usize, location: Point) -> (Layout, Point) {
        let layout = self.layout(node);
        let pos = location + Vec2::new(layout.location.x as f64, layout.location.y as f64);
        (layout, pos)
    }

    #[inline]
    fn layout(&self, child: usize) -> Layout {
        self.dom
            .as_ref()
            .tree()
            .get(child)
            .map(|n| n.final_layout)
            .unwrap_or_default()
    }

    /// Draw the current tree to current render surface
    /// Eventually we'll want the surface itself to be passed into the render function, along with things like the viewport
    ///
    /// This assumes styles are resolved and layout is complete.
    /// Make sure you do those before trying to render
    pub fn paint_scene(&self, scene: &mut (impl PaintScene + BlurLayer)) {
        // Render starting from the root element (not the root node).
        let root_element = self.dom.as_ref().root_element();
        let bg_width = (self.width as f32).max(root_element.final_layout.size.width * self.scale as f32);
        let bg_height = (self.height as f32).max(root_element.final_layout.size.height * self.scale as f32);

        let viewport_scroll = self.dom.as_ref().viewport_scroll();

        // Paint the background using the cached color (computed once in new()),
        // plus any `<body>` `background-image` propagated to the viewport canvas
        // per CSS Backgrounds Level 3 §2.11.2.
        if self.skip_targets.is_none() {
            if let Some(bg_color) = self.cached_bg_color {
                let rect = Rect::from_origin_size(
                    (self.initial_x * self.scale, self.initial_y * self.scale),
                    (bg_width as f64, bg_height as f64),
                );
                scene.fill(Fill::NonZero, self.root_transform, bg_color, None, &rect);
            }
            if let Some(body_id) = self.propagated_body_bg_id
                && let Some(body_node) = self.dom.as_ref().get_node(body_id)
                && let Some(body_elem) = body_node.element_data()
                && let Some(body_style) = body_node.primary_styles()
                && body_style
                    .get_background()
                    .background_image
                    .0
                    .iter()
                    .any(|img| !matches!(img, style::values::generics::image::GenericImage::None))
            {
                let html_border_top = root_element.final_layout.border.top as f64;
                let canvas_pos = Point {
                    x: self.initial_x - viewport_scroll.x,
                    y: self.initial_y - viewport_scroll.y + html_border_top,
                };
                let canvas_w = bg_width as f64;
                let canvas_h = (bg_height as f64 - html_border_top * self.scale).max(0.0);
                if canvas_w > 0.0 && canvas_h > 0.0 {
                    let canvas_box = CssBox::new(
                        Rect::new(0.0, 0.0, canvas_w, canvas_h),
                        Insets::ZERO,
                        Insets::ZERO,
                        0.0,
                        NonUniformRoundedRectRadii {
                            top_left: Vec2::ZERO,
                            top_right: Vec2::ZERO,
                            bottom_right: Vec2::ZERO,
                            bottom_left: Vec2::ZERO,
                        },
                    );
                    let canvas_tf = self.root_transform * Affine::translate(canvas_pos.to_vec2() * self.scale);
                    let body_cx = ElementCx {
                        child_transform: Affine::IDENTITY,
                        context: self,
                        frame: canvas_box,
                        scale: self.scale,
                        style: (*body_style).clone(),
                        pos: canvas_pos,
                        node: body_node,
                        element: body_elem,
                        transform: canvas_tf,
                        #[cfg(feature = "svg")]
                        svg: body_elem.svg_arc(),
                        text_input: None,
                        list_item: None,
                        devtools: self.dom.devtools(),
                    };
                    body_cx.draw_propagated_canvas_bg_images(scene);
                }
            }
        }

        // When critical resources are still loading, show the background
        // instead of a blank/frozen screen but skip the full element tree.
        if self.dom.has_pending_critical_resources() {
            return;
        }

        let root_id = root_element.id;

        self.render_element(
            scene,
            root_id,
            Point {
                x: self.initial_x - viewport_scroll.x,
                y: self.initial_y - viewport_scroll.y,
            },
            self.root_transform,
        );

        // Render debug overlay
        if self.dom.devtools().highlight_hover {
            if let Some(node_id) = self.dom.as_ref().get_hover_node_id() {
                render_debug_overlay(
                    scene,
                    self.dom,
                    node_id,
                    self.scale,
                    self.initial_x,
                    self.initial_y,
                );
            }
        }
    }

    /// Renders a node, but is guaranteed that the node is an element
    /// This is because the font_size is calculated from layout resolution and all text is rendered directly here, instead
    /// of a separate text stroking phase.
    ///
    /// In this renderer, text styling gets its attributes from its container element/resolved styles
    /// In other libraries, text gets its attributes from a `text` element - this is not how HTML works.
    ///
    /// Approaching rendering this way guarantees we have all the styles we need when rendering text with not having
    /// to traverse back to the parent for its styles, or needing to pass down styles
    fn render_element(
        &self,
        scene: &mut (impl PaintScene + BlurLayer),
        node_id: usize,
        location: Point,
        ancestor_transform: Affine,
    ) {
        let mut ancestor_passthrough = false;
        if let Some((ref targets, ref ancestors)) = self.skip_targets {
            if !self.skip_reached.get() {
                if targets.contains(&node_id) {
                    self.skip_reached.set(true);
                } else if ancestors.contains(&node_id) {
                    ancestor_passthrough = true;
                } else {
                    return;
                }
            }
        }

        let Some(node) = self.dom.as_ref().tree().get(node_id) else {
            return;
        };

        // Early return if the element is hidden
        if matches!(node.style.display, taffy::Display::None) {
            return;
        }

        // Only draw elements with a style
        let Some(styles) = node.primary_styles() else {
            return;
        };

        // Hide inputs with type=hidden
        // Implemented here rather than using the style engine for performance reasons
        if node.local_name() == "input" && node.attr(local_name!("type")) == Some("hidden") {
            return;
        }

        // Hide elements with a visibility style other than visible, EXCEPT do
        // not early-return: a `visibility: visible` descendant inside a
        // `visibility: hidden` parent must still paint (CSS 2.1 §11.2).
        let self_visible = styles.get_inherited_box().visibility == StyloVisibility::Visible;

        // Opacity: hide fully transparent elements; partial opacity uses layer compositing
        let opacity = styles.get_effects().opacity;
        // `ZIPP_DUMP_OPACITY=1` lists every translucent element. An element that
        // is laid out correctly but invisible looks exactly like a missing
        // element, and this is the quickest way to tell those apart. Read once:
        // this is per-node, per-frame.
        static DUMP_OPACITY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if opacity < 1.0
            && *DUMP_OPACITY.get_or_init(|| std::env::var_os("ZIPP_DUMP_OPACITY").is_some())
        {
            eprintln!(
                "[OPACITY] {:.3} node={} <{}>",
                opacity,
                node.id,
                node.node_debug_str().chars().take(80).collect::<String>()
            );
        }
        if opacity == 0.0 {
            return;
        }
        let has_opacity = opacity < 1.0;

        let overflow_x = styles.get_box().overflow_x;
        let overflow_y = styles.get_box().overflow_y;
        let el_data = node.element_data();
        let is_image = el_data
            .and_then(|e| e.raster_image_data())
            .is_some();
        let is_video = el_data.is_some_and(|e| e.name.local == local_name!("video"));
        let is_canvas = el_data.is_some_and(|e| e.canvas_data().is_some());
        #[cfg(feature = "svg")]
        let is_svg = el_data.is_some_and(|e| e.svg_arc().is_some());
        #[cfg(not(feature = "svg"))]
        let is_svg = false;
        let is_sub_doc = el_data
            .and_then(|el| el.sub_doc_data())
            .is_some();
        let is_text_input = el_data
            .and_then(|el| el.text_input_data())
            .is_some();
        let is_replaced_clip = is_image || is_video || is_canvas;
        // `overflow` on the root element is the viewport's (CSS Overflow 3,
        // "propagation"), which the surface's own edges already clip: clipping
        // `<html>`'s box too hid what is in its border -- the browser's
        // toolbar, in the band its top border reserves -- on every page that
        // sets `html { overflow: hidden }`, as full-screen apps do.
        let root_element = self.dom.as_ref().root_element();
        let root_id = root_element.id;
        let is_root = node_id == root_id;
        // Per CSS Overflow Module Level 3 §3.3, when `<html>` has `overflow: visible`
        // on both axes, `<body>`'s overflow (e.g. `body { overflow-x: hidden }`)
        // propagates to the viewport rather than clipping `<body>`'s box.
        let is_body_propagated = el_data.is_some_and(|e| e.name.local == local_name!("body"))
            && root_element.primary_styles().is_some_and(|rs| {
                let rb = rs.get_box();
                rb.overflow_x == Overflow::Visible && rb.overflow_y == Overflow::Visible
            });
        let svg_needs_clip = is_svg
            && (!matches!(overflow_x, Overflow::Visible)
                || !matches!(overflow_y, Overflow::Visible)
                || !matches!(
                    styles.clone_object_fit(),
                    style::properties::generated::longhands::object_fit::computed_value::T::Contain
                        | style::properties::generated::longhands::object_fit::computed_value::T::Fill
                ));
        let clip_x = is_replaced_clip
            || svg_needs_clip
            || is_sub_doc
            || is_text_input
            || (!is_root && !is_body_propagated && !matches!(overflow_x, Overflow::Visible));
        let clip_y = is_replaced_clip
            || svg_needs_clip
            || is_sub_doc
            || is_text_input
            || (!is_root && !is_body_propagated && !matches!(overflow_y, Overflow::Visible));
        let should_clip = clip_x || clip_y;
        let clip_to_content_box =
            is_replaced_clip || svg_needs_clip || is_text_input || is_sub_doc;

        // Apply padding/border offset and dynamic fixed/sticky positioning.
        let (layout, mut box_position) = self.node_position(node_id, location);
        if node.is_viewport_fixed(root_id) {
            box_position = Point {
                x: self.initial_x + layout.location.x as f64,
                y: self.initial_y + layout.location.y as f64,
            };
        } else if styles.clone_position()
            == style::properties::generated::longhands::position::computed_value::T::Sticky
        {
            let vp_scroll = self.dom.as_ref().viewport_scroll();
            let vp_dims = (self.width as f64 / self.scale, self.height as f64 / self.scale);
            let (sdx, sdy) = node.sticky_offset(vp_scroll, vp_dims);
            box_position.x += sdx;
            box_position.y += sdy;
        }
        let taffy::Layout {
            size,
            border,
            padding,
            content_size,
            ..
        } = node.final_layout;
        let scaled_pb = (padding + border).map(f64::from);
        let content_position = kurbo::Point {
            x: scaled_pb.left,
            y: scaled_pb.top,
        };
        let content_box_size = kurbo::Size {
            width: ((size.width as f64 - scaled_pb.left - scaled_pb.right).max(0.0)) * self.scale,
            height: ((size.height as f64 - scaled_pb.top - scaled_pb.bottom).max(0.0)) * self.scale,
        };
        let padding_box_size = kurbo::Size {
            width: ((size.width as f64 - border.left as f64 - border.right as f64).max(0.0))
                * self.scale,
            height: ((size.height as f64 - border.top as f64 - border.bottom as f64).max(0.0))
                * self.scale,
        };

        // Don't render things that are out of view (only valid when this element
        // does not apply its own CSS transform or filter, since a local transform
        // like `translate(-50%, -50%)` or a `drop-shadow`/`blur` filter can shift
        // or expand paint outside the layout box).
        if !zipp_dom::has_2d_transform(styles.get_box()) && styles.get_effects().filter.0.is_empty()
        {
            // Compute exact outset paint margin from non-inset box-shadows and outlines
            // so elements with shadows/outlines still cull accurately instead of
            // disabling culling across entire subtrees.
            let mut outset_margin = 0.0f64;
            for shadow in styles.get_effects().box_shadow.0.iter() {
                if !shadow.inset {
                    let spread = shadow.spread.px().max(0.0) as f64;
                    let blur = shadow.base.blur.px().max(0.0) as f64;
                    let off = shadow
                        .base
                        .horizontal
                        .px()
                        .abs()
                        .max(shadow.base.vertical.px().abs()) as f64;
                    outset_margin =
                        outset_margin.max((spread + blur * 2.5 + off) * self.scale + 2.0);
                }
            }
            let ow = styles.get_outline().outline_width.0.to_f32_px() as f64;
            if ow > 0.0 {
                let oo = styles.get_outline().outline_offset.to_f32_px().max(0.0) as f64;
                outset_margin = outset_margin.max((ow + oo) * self.scale + 2.0);
            }

            let scaled_content_width = content_size.width.max(size.width) as f64 * self.scale;
            let scaled_content_height = content_size.height.max(size.height) as f64 * self.scale;
            let dev_x0 = box_position.x * self.scale - outset_margin;
            let dev_y0 = box_position.y * self.scale - outset_margin;
            let dev_x1 = box_position.x * self.scale + scaled_content_width + outset_margin;
            let dev_y1 = box_position.y * self.scale + scaled_content_height + outset_margin;

            let (screen_x0, screen_y0, screen_x1, screen_y1) =
                if ancestor_transform == Affine::IDENTITY {
                    (dev_x0, dev_y0, dev_x1, dev_y1)
                } else {
                    let p0 = ancestor_transform * Point::new(dev_x0, dev_y0);
                    let p1 = ancestor_transform * Point::new(dev_x1, dev_y0);
                    let p2 = ancestor_transform * Point::new(dev_x0, dev_y1);
                    let p3 = ancestor_transform * Point::new(dev_x1, dev_y1);
                    (
                        p0.x.min(p1.x).min(p2.x).min(p3.x),
                        p0.y.min(p1.y).min(p2.y).min(p3.y),
                        p0.x.max(p1.x).max(p2.x).max(p3.x),
                        p0.y.max(p1.y).max(p2.y).max(p3.y),
                    )
                };

            if node.stacking_context.is_none() && !ancestor_passthrough {
                let (vp_x0, vp_y0, vp_x1, vp_y1) = self.vp_bounds;
                if screen_y0 > vp_y1
                    || screen_y1 < vp_y0
                    || screen_x0 > vp_x1
                    || screen_x1 < vp_x0
                {
                    return;
                }
                if let Some((cx0, cy0, cx1, cy1)) = scene.clip_bounds() {
                    if screen_y0 > cy1 || screen_y1 < cy0 || screen_x0 > cx1 || screen_x1 < cx0 {
                        return;
                    }
                }
            }
        }

        // CSS overflow clips to the padding box (content box for replaced
        // elements / inputs / sub-documents). Never skip painting borders or
        // backgrounds when the clip box is zero-area (e.g. `<hr>` with
        // `height: 0; border-width: 1px; overflow: hidden`), and allow 16:9
        // `height: 0; padding-top: 56.25%; overflow: hidden` wrappers whose
        // padding box has non-zero area!
        let clip_box_size = if clip_to_content_box {
            content_box_size
        } else {
            padding_box_size
        };
        let clip_w_zero = clip_x && clip_box_size.width < 0.01;
        let clip_h_zero = clip_y && clip_box_size.height < 0.01;
        let skip_clipped_contents = should_clip && (clip_w_zero || clip_h_zero);

        if ancestor_passthrough {
            if skip_clipped_contents {
                return;
            }
            let mut cx = self.element_cx(node, layout, box_position, ancestor_transform);
            if should_clip {
                let clip = if clip_to_content_box {
                    cx.frame.content_box_path()
                } else {
                    cx.frame.padding_box_path()
                };
                self.layer_manager.maybe_with_layer(
                    scene,
                    true,
                    1.0,
                    cx.transform,
                    &clip,
                    |scene| {
                        cx.pos = Point {
                            x: cx.pos.x - node.scroll_offset.x,
                            y: cx.pos.y - node.scroll_offset.y,
                        };
                        cx.draw_children(scene);
                    },
                );
            } else {
                cx.pos = Point {
                    x: cx.pos.x - node.scroll_offset.x,
                    y: cx.pos.y - node.scroll_offset.y,
                };
                cx.draw_children(scene);
            }
            return;
        }

        let mut cx = self.element_cx(node, layout, box_position, ancestor_transform);

        let current_color = styles.clone_color();
        let effects = styles.get_effects();

        // CSS Compositing/Masking/Filter spec stacking order (outermost -> innermost):
        //   1. `mix-blend-mode` / `opacity` / `isolation: isolate`
        //   2. `mask-image`
        //   3. `clip-path`
        //   4. `backdrop-filter` (reads underlying canvas behind offscreen layers,
        //      clipped by `clip-path` & `mask-image`, faded by `opacity`)
        //   5. `filter` (wraps shadows, backgrounds, borders, children, outlines)
        let blend_mix = resolve_mix_blend_mode(effects.mix_blend_mode);
        let is_isolated = matches!(
            styles.get_box().isolation,
            style::computed_values::isolation::T::Isolate
        );
        let needs_blend_group = has_opacity || blend_mix != peniko::Mix::Normal;
        let needs_isolated_offscreen = is_isolated && blend_mix == peniko::Mix::Normal;

        let mask_data = if self_visible {
            let (vx0, vy0, vx1, vy1) = self.vp_bounds;
            rasterize_css_mask(
                &styles,
                cx.element,
                &cx.frame,
                cx.transform,
                self.scale,
                &current_color,
                (
                    vx0.floor() as i32,
                    vy0.floor() as i32,
                    vx1.ceil() as i32,
                    vy1.ceil() as i32,
                ),
                scene.clip_bounds(),
            )
        } else {
            None
        };
        let css_clip_path = resolve_css_clip_path(&styles.get_svg().clip_path, &cx.frame, self.scale);
        let backdrop_ops = if self_visible && !effects.backdrop_filter.0.is_empty() {
            collect_filter_ops(&effects.backdrop_filter.0, &current_color, self.scale)
        } else {
            Vec::new()
        };
        let filter_ops = if !effects.filter.0.is_empty() {
            collect_filter_ops(&effects.filter.0, &current_color, self.scale)
        } else {
            Vec::new()
        };
        let has_filter = !filter_ops.is_empty();
        let is_collapsed_table = matches!(
            &cx.element.special_data,
            SpecialElementData::TableRoot(t)
                if t.border_collapse == BorderCollapse::Collapse && t.num_cols > 0 && t.num_rows > 0
        );

        let unclipped = cx.frame.border_box.inflate(1.0e5, 1.0e5);
        self.layer_manager.maybe_with_blend_layer(
            scene,
            needs_blend_group,
            blend_mix,
            opacity,
            cx.transform,
            &unclipped,
            |scene| {
                if needs_isolated_offscreen {
                    scene.push_isolated_layer();
                }
                if mask_data.is_some() {
                    scene.push_mask_layer();
                }
                if let Some(ref cp) = css_clip_path {
                    scene.push_clip_layer(cx.transform, cp);
                }

                // `backdrop-filter`: blur/color-filter what is painted behind
                // this element, clipped to its exact rounded/transformed border box.
                if !backdrop_ops.is_empty() {
                    let border_path = cx.frame.border_box_path();
                    scene.apply_backdrop_filter(&backdrop_ops, cx.transform, &border_path);
                }

                if has_filter {
                    scene.push_filter_layer(filter_ops);
                }

                if self_visible {
                    cx.draw_outset_box_shadow(scene);
                    cx.draw_background(scene);
                    cx.draw_inset_box_shadow(scene);
                    cx.draw_table_row_backgrounds(scene);
                    cx.draw_table_borders(scene);
                    if !is_collapsed_table {
                        cx.draw_border(scene);
                    }
                    cx.stroke_devtools(scene);
                }

                if !skip_clipped_contents {
                    // Clip layer only if box requires clipping; avoid allocating BezPath
                    // when unclipped or when clipping to a sharp-corner rectangle.
                    let clip_transform = cx.transform;
                    let base_rect = if clip_to_content_box {
                        cx.frame.content_box
                    } else {
                        cx.frame.padding_box
                    };
                    let single_axis_clip = should_clip && (clip_x != clip_y);
                    let clip_rect = if single_axis_clip {
                        let pad = 1.0e5;
                        Some(Rect::new(
                            if clip_x { base_rect.x0 } else { base_rect.x0 - pad },
                            if clip_y { base_rect.y0 } else { base_rect.y0 - pad },
                            if clip_x { base_rect.x1 } else { base_rect.x1 + pad },
                            if clip_y { base_rect.y1 } else { base_rect.y1 + pad },
                        ))
                    } else if should_clip && cx.frame.border_radii.average() == 0.0 {
                        Some(base_rect)
                    } else {
                        None
                    };
                    let clip_path = if should_clip && clip_rect.is_none() {
                        Some(if clip_to_content_box {
                            cx.frame.content_box_path()
                        } else {
                            cx.frame.padding_box_path()
                        })
                    } else {
                        None
                    };
                    let mut paint_contents = |scene: &mut _| {
                        // Now that background has been drawn, offset pos and cx in order to draw our contents scrolled
                        let content_position = Point {
                            x: content_position.x - node.scroll_offset.x,
                            y: content_position.y - node.scroll_offset.y,
                        };
                        cx.pos = Point {
                            x: cx.pos.x - node.scroll_offset.x,
                            y: cx.pos.y - node.scroll_offset.y,
                        };
                        if self_visible {
                            cx.draw_image(scene);
                            cx.draw_media_controls(scene);
                            #[cfg(feature = "svg")]
                            cx.draw_svg(scene);
                            cx.draw_canvas(scene);
                            cx.draw_sub_document(scene);
                            cx.draw_input(scene);
                            cx.draw_text_input_text(scene, content_position);
                            cx.draw_select_arrow(scene);
                            cx.draw_marker(scene, content_position);
                        }
                        // Inline layouts check per-span `visibility` so a
                        // `visibility: visible` `<span>` inside a hidden block still paints.
                        cx.draw_inline_layout(scene, content_position);
                        if !is_sub_doc && cx.element.name.local != local_name!("iframe") {
                            cx.draw_children(scene);
                        }
                    };
                    if let Some(ref rect) = clip_rect {
                        self.layer_manager.maybe_with_layer(
                            scene,
                            true,
                            1.0,
                            clip_transform,
                            rect,
                            paint_contents,
                        );
                    } else if let Some(ref clip) = clip_path {
                        self.layer_manager.maybe_with_layer(
                            scene,
                            true,
                            1.0,
                            clip_transform,
                            clip,
                            paint_contents,
                        );
                    } else {
                        paint_contents(scene);
                    }
                }

                // Outlines paint over the border and background (CSS 2.1 Appendix E step 10).
                if self_visible {
                    cx.draw_outline(scene);
                }

                if has_filter {
                    scene.pop_filter_layer();
                }
                if css_clip_path.is_some() {
                    scene.pop_layer();
                }
                if let Some((mask_pm, mx, my, luminance)) = mask_data {
                    scene.pop_mask_layer(&mask_pm, mx, my, luminance);
                }
                if needs_isolated_offscreen {
                    scene.pop_isolated_layer();
                }
            },
        );
    }

    #[inline]
    fn render_node(
        &self,
        scene: &mut (impl PaintScene + BlurLayer),
        node_id: usize,
        location: Point,
        ancestor_transform: Affine,
    ) {
        let Some(node) = self.dom.as_ref().tree().get(node_id) else {
            return;
        };

        match &node.data {
            NodeData::Element(_) | NodeData::AnonymousBlock(_) => {
                self.render_element(scene, node_id, location, ancestor_transform)
            }
            NodeData::Text(TextNodeData { .. }) => {
                // Text nodes should never be rendered directly
                // (they should always be rendered as part of an inline layout)
                // unreachable!()
            }
            NodeData::Document => {}
            // NodeData::Doctype => {}
            NodeData::Comment => {} // NodeData::ProcessingInstruction { .. } => {}
        }
    }

    fn element_cx<'w>(
        &'w self,
        node: &'w Node,
        layout: Layout,
        box_position: Point,
        ancestor_transform: Affine,
    ) -> ElementCx<'w> {
        let style = node
            .stylo_element_data
            .primary_styles()
            .as_ref()
            .map(|styles| (*styles).clone())
            .unwrap_or(
                ComputedValues::initial_values_with_font_override(Font::initial_values()).to_arc(),
            );

        let scale = self.scale;

        // todo: maybe cache this so we don't need to constantly be figuring it out
        // It is quite a bit of math to calculate during render/traverse
        // Also! we can cache the bezpaths themselves, saving us a bunch of work
        let frame = create_css_rect(&style, &layout, scale);

        // the bezpaths for every element are (potentially) cached (not yet, tbd)
        // By performing the transform, we prevent the cache from becoming invalid when the page shifts around
        // `box_position` is an ABSOLUTE document coordinate, so the ancestor
        // matrix must be expressed about the document origin too — see
        // `child_transform` below for how it is built.
        let node_local = Affine::translate(box_position.to_vec2() * scale);
        let mut transform = ancestor_transform * node_local;

        // Reference box for resolving percentage transforms (in CSS pixels;
        // `resolve_2d_transform` multiplies resolved translations/origin by `scale`).
        let reference_box = euclid::Rect::new(
            euclid::Point2D::new(CSSPixelLength::new(0.0), CSSPixelLength::new(0.0)),
            euclid::Size2D::new(
                CSSPixelLength::new(layout.size.width),
                CSSPixelLength::new(layout.size.height),
            ),
        );

        // Apply CSS transform property (where transforms are 2d)
        //
        // TODO: Handle hit testing correctly for transformed nodes
        let style_transform =
            zipp_dom::resolve_2d_transform(style.get_box(), reference_box, scale);
        if let Some(style_transform) = style_transform {
            transform *= style_transform;
        }

        // What descendants inherit. A CSS transform applies about its own
        // element's origin, but children are positioned in ABSOLUTE document
        // coordinates, so the parent's own translate has to be undone or every
        // ancestor offset would be applied twice and nested content would fly
        // off-screen:
        //
        //     child = ancestor * translate(P_parent) * T_parent
        //                      * translate(-P_parent)          <- undo
        //                      * translate(P_child) * T_child
        //
        // With no CSS transform anywhere this collapses to the identity, so
        // ordinary pages are unaffected.
        //
        // Until this existed, `transform: translateY(...)` moved only the
        // element's own background and border: descendants stayed put, so
        // `.rise`/`.reveal` entrance animations faded in without ever rising —
        // and because the opacity layer's CLIP was transformed while its
        // contents were not, the leading edge of the content was erased.
        let child_transform = match style_transform {
            Some(_) => transform * node_local.inverse(),
            // Fast path: nothing to inherit, so do not build a matrix per node.
            None => ancestor_transform,
        };

        let element = node.element_data().unwrap();

        ElementCx {
            child_transform,
            context: self,
            frame,
            scale,
            style,
            pos: box_position,
            node,
            element,
            transform,
            #[cfg(feature = "svg")]
            svg: element.svg_arc(),
            text_input: element.text_input_data(),
            list_item: element.list_item_data.as_deref(),
            devtools: self.dom.devtools(),
        }
    }
}

fn to_image_quality(image_rendering: ImageRendering) -> peniko::ImageQuality {
    match image_rendering {
        ImageRendering::Auto => peniko::ImageQuality::Medium,
        ImageRendering::CrispEdges => peniko::ImageQuality::Low,
        ImageRendering::Pixelated => peniko::ImageQuality::Low,
    }
}

/// Build a peniko `ImageBrush` with explicit horizontal/vertical extend modes.
pub(super) fn to_peniko_image_with_extend(
    image: &RasterImageData,
    quality: peniko::ImageQuality,
    x_extend: peniko::Extend,
    y_extend: peniko::Extend,
) -> peniko::ImageBrush {
    peniko::ImageBrush {
        image: ImageData {
            data: image.data.clone(),
            format: peniko::ImageFormat::Rgba8,
            width: image.width,
            height: image.height,
            alpha_type: if image.is_premultiplied {
                peniko::ImageAlphaType::AlphaPremultiplied
            } else {
                peniko::ImageAlphaType::Alpha
            },
        },
        sampler: ImageSampler {
            x_extend,
            y_extend,
            quality,
            alpha: 1.0,
        },
    }
}

/// Ensure that the `resized_image` field has a correctly sized image
fn to_peniko_image(image: &RasterImageData, quality: peniko::ImageQuality) -> peniko::ImageBrush {
    to_peniko_image_with_extend(image, quality, peniko::Extend::Pad, peniko::Extend::Pad)
}

/// A context of loaded and hot data to draw the element from
struct ElementCx<'a> {
    context: &'a DocumentPainter<'a>,
    frame: CssBox,
    style: style::servo_arc::Arc<ComputedValues>,
    pos: Point,
    scale: f64,
    node: &'a Node,
    element: &'a ElementData,
    transform: Affine,
    /// The matrix descendants compose with — this element's `transform` with its
    /// own absolute-position translate removed. See `element_cx`.
    child_transform: Affine,
    #[cfg(feature = "svg")]
    svg: Option<&'a std::sync::Arc<usvg::Tree>>,
    text_input: Option<&'a TextInputData>,
    list_item: Option<&'a ListItemLayout>,
    devtools: &'a DevtoolSettings,
}

/// Converts parley BoundingBox into peniko Rect
fn convert_rect(rect: &parley::BoundingBox) -> kurbo::Rect {
    peniko::kurbo::Rect::new(rect.x0, rect.y0, rect.x1, rect.y1)
}

impl ElementCx<'_> {
    fn selection_bg_color(&self) -> Option<Color> {
        let sel_style = self.node.stylo_element_data.get().and_then(|d| {
            d.styles
                .pseudos
                .get(&style::selector_parser::PseudoElement::Selection)
                .cloned()
        })?;
        let cur = sel_style.clone_color();
        let bg = sel_style
            .clone_background_color()
            .resolve_to_absolute(&cur)
            .as_srgb_color();
        (bg.components[3] > 0.0).then_some(bg)
    }

    fn placeholder_color(&self) -> Option<Color> {
        let ph_style = self.node.stylo_element_data.get().and_then(|d| {
            d.styles
                .pseudos
                .get(&style::selector_parser::PseudoElement::Placeholder)
                .cloned()
        })?;
        let opacity = ph_style.get_effects().opacity;
        let col = ph_style
            .get_inherited_text()
            .color
            .as_srgb_color()
            .multiply_alpha(opacity);
        // Preserve explicit `opacity: 0` / `color: transparent` as `Some(transparent)`
        // rather than `None`, so callers hide the placeholder instead of falling back
        // to the default 0.55 alpha (used by floating-label inputs like GitHub's).
        Some(col)
    }

    fn draw_inline_layout(&self, scene: &mut (impl PaintScene + BlurLayer), pos: Point) {
        if self.node.flags.is_inline_root() {
            let text_layout = self.element
                .inline_layout_data
                .as_ref()
                .unwrap_or_else(|| {
                    panic!("Tried to render node marked as inline root that does not have an inline layout: {:?}", self.node);
                });

            // Down its box by its offset (a button's text, centred in it).
            let y = pos.y + f64::from(text_layout.v_offset);
            let transform = self
                .transform
                .pre_translate(Vec2::new(pos.x * self.scale, y * self.scale));

            // Render text selection highlight (if any) using cached selection ranges
            if let Some(&(sel_start, sel_end)) = self.context.selection_ranges.get(&self.node.id) {
                crate::text::draw_text_selection(
                    scene,
                    &text_layout.layout,
                    transform,
                    sel_start,
                    sel_end,
                    self.selection_bg_color(),
                );
            }

            // Backgrounds & borders of inline elements, behind the glyphs. Inline
            // elements are parley style spans rather than Taffy nodes, so the
            // ordinary box-painting path never reaches them. Skip completely when
            // the inline root has no pseudo-elements and only plain text children.
            let has_inline_elements = self.node.before.is_some()
                || self.node.after.is_some()
                || self.node.children.iter().any(|&cid| {
                    self.context
                        .dom
                        .get_node(cid)
                        .is_some_and(|c| !c.is_text_node())
                });
            if has_inline_elements {
                crate::text::draw_inline_backgrounds(
                    scene,
                    text_layout.layout.lines(),
                    self.context.dom,
                    self.node.id,
                    transform,
                    self.scale,
                );
            }

            // Render text (with `text-overflow: ellipsis` and/or `-webkit-line-clamp`)
            let ellipsis_max_x = {
                use style::values::specified::text::TextOverflowSide;
                let clips_x = !matches!(self.style.get_box().overflow_x, Overflow::Visible);
                let to = &self.style.get_text().text_overflow;
                if clips_x
                    && (matches!(to.second, TextOverflowSide::Ellipsis)
                        || matches!(to.first, TextOverflowSide::Ellipsis))
                {
                    Some(self.frame.content_box.width() as f32)
                } else {
                    None
                }
            };
            let line_clamp = {
                let lc = self.style.get_box().clone__webkit_line_clamp();
                if !lc.is_none() && !matches!(self.style.get_box().overflow_y, Overflow::Visible) {
                    Some((lc.0.max(1) as usize, self.frame.content_box.width() as f32))
                } else {
                    None
                }
            };

            // CSS `background-clip: text`: rasterize the text glyphs into an alpha
            // mask pixmap, paint the text-clipped background layers into a mask
            // layer, and composite them clipped to the glyph outlines.
            if self.has_text_clipped_background() {
                let b = self.frame.border_box;
                let corners = [
                    self.transform * Point::new(b.x0, b.y0),
                    self.transform * Point::new(b.x1, b.y0),
                    self.transform * Point::new(b.x0, b.y1),
                    self.transform * Point::new(b.x1, b.y1),
                ];
                let mut x0 = corners.iter().map(|p| p.x).fold(f64::INFINITY, f64::min).floor() as i32;
                let mut y0 = corners.iter().map(|p| p.y).fold(f64::INFINITY, f64::min).floor() as i32;
                let mut x1 = corners.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max).ceil() as i32;
                let mut y1 = corners.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max).ceil() as i32;
                let (vp_x0, vp_y0, vp_x1, vp_y1) = self.context.vp_bounds;
                x0 = x0.max(vp_x0.floor() as i32);
                y0 = y0.max(vp_y0.floor() as i32);
                x1 = x1.min(vp_x1.ceil() as i32);
                y1 = y1.min(vp_y1.ceil() as i32);
                if let Some((cx0, cy0, cx1, cy1)) = scene.clip_bounds() {
                    x0 = x0.max(cx0.floor() as i32);
                    y0 = y0.max(cy0.floor() as i32);
                    x1 = x1.min(cx1.ceil() as i32);
                    y1 = y1.min(cy1.ceil() as i32);
                }
                let w = (x1 - x0).clamp(0, 4096) as u32;
                let h = (y1 - y0).clamp(0, 4096) as u32;
                if w > 0 && h > 0 {
                    let mut mask_painter = crate::tinyskia::TinySkiaPainter::new(w, h);
                    scene.swap_glyph_cache(&mut mask_painter);
                    let mask_tf = Affine::translate((-x0 as f64, -y0 as f64)) * transform;
                    crate::text::draw_text_runs_mask(
                        &mut mask_painter,
                        text_layout.layout.lines(),
                        self.context.dom,
                        mask_tf,
                        self.scale,
                        ellipsis_max_x,
                        line_clamp,
                    );
                    scene.swap_glyph_cache(&mut mask_painter);
                    scene.push_mask_layer();
                    self.draw_text_clipped_background_layers(scene);
                    scene.pop_mask_layer(&mask_painter.pixmap, x0, y0, false);
                }
            }

            crate::text::draw_text_runs_clamped(
                scene,
                text_layout.layout.lines(),
                self.context.dom,
                transform,
                self.scale,
                ellipsis_max_x,
                line_clamp,
            );
        }
    }

    fn draw_text_input_text(&self, scene: &mut (impl PaintScene + BlurLayer), pos: Point) {
        // Render the text in text inputs
        if let Some(input_data) = self.text_input {
            // For single-line inputs, add an offset to vertically center the text input layout
            // within the content box of it's node.
            let y_offset = self.node.text_input_v_centering_offset(self.scale);
            let pos = Point {
                x: pos.x,
                y: pos.y + y_offset,
            };

            let transform = self
                .transform
                .pre_translate(Vec2::new(pos.x * self.scale, pos.y * self.scale));

            // A field never given a value holds the single space its editor
            // starts with: empty, as far as what was typed goes.
            let text = input_data.editor.raw_text();
            let empty = text.is_empty();
            // A password: evenly spaced dots, the caret and selection placed
            // by how many characters come before them.
            let secret = self
                .node
                .attr(zipp_dom::local_name!("type"))
                .is_some_and(|t| t.eq_ignore_ascii_case("password"));
            let mask = if secret && !empty {
                crate::text::PasswordMask::new(input_data.editor.try_layout().unwrap().lines(), self.context.dom)
            } else {
                None
            };
            let before = |index: usize| text.get(..index).map_or_else(|| text.chars().count(), |s| s.chars().count());

            if self.node.is_focussed() {
                let sel_color = self.selection_bg_color().unwrap_or(SELECTION_COLOR);
                let caret_w = 1.5 * self.scale;
                // Render selection/caret
                if let Some(mask) = &mask {
                    let selection = input_data.editor.raw_selection();
                    let (a, b) = (before(selection.anchor().index()), before(selection.focus().index()));
                    if a != b {
                        let rect = kurbo::Rect::new(mask.x(a.min(b)), mask.top, mask.x(a.max(b)), mask.bottom);
                        scene.fill(Fill::NonZero, transform, sel_color, None, &rect);
                    }
                    let color = self.style.get_inherited_text().color;
                    let caret_color = match &self.style.get_inherited_ui().caret_color.0 {
                        ColorOrAuto::Auto => color,
                        ColorOrAuto::Color(caret_color) => caret_color.resolve_to_absolute(&color),
                    };
                    let caret = kurbo::Rect::new(mask.x(b), mask.top, mask.x(b) + caret_w, mask.bottom);
                    scene.fill(Fill::NonZero, transform, caret_color.as_srgb_color(), None, &caret);
                }
                for (rect, _line_idx) in input_data.editor.selection_geometry().iter().filter(|_| mask.is_none()) {
                    scene.fill(
                        Fill::NonZero,
                        transform,
                        sel_color,
                        None,
                        &convert_rect(rect),
                    );
                }
                if let Some(cursor) = input_data.editor.cursor_geometry(caret_w as f32).filter(|_| mask.is_none()) {
                    let color = self.style.get_inherited_text().color;
                    let caret_color = match &self.style.get_inherited_ui().caret_color.0 {
                        ColorOrAuto::Auto => color,
                        ColorOrAuto::Color(caret_color) => caret_color.resolve_to_absolute(&color),
                    };

                    scene.fill(
                        Fill::NonZero,
                        transform,
                        caret_color.as_srgb_color(),
                        None,
                        &convert_rect(&cursor),
                    );
                };
            }

            // Its placeholder, while it is empty.
            if empty
                && let Some(layout) = input_data.placeholder.as_ref().and_then(|p| p.try_layout())
            {
                let ph_color = self.placeholder_color();
                if ph_color.is_none_or(|c| c.components[3] > 0.0) {
                    let ph_alpha = if ph_color.is_some() { 1.0 } else { 0.55 };
                    crate::text::draw_text_runs_faded(
                        scene,
                        layout.lines(),
                        self.context.dom,
                        transform,
                        ph_alpha,
                        self.scale,
                        ph_color,
                    );
                }
            }

            // Render text: a password as its dots.
            if let Some(mask) = &mask {
                mask.draw(scene, transform, text.chars().count());
            } else if !secret {
                crate::text::draw_text_runs(
                    scene,
                    input_data.editor.try_layout().unwrap().lines(),
                    self.context.dom,
                    transform,
                    self.scale,
                );
            }
        }
    }

    fn draw_marker(&self, scene: &mut (impl PaintScene + BlurLayer), pos: Point) {
        if let Some(ListItemLayout {
            marker,
            position: ListItemLayoutPosition::Outside(layout),
        }) = self.list_item
        {
            // Right align and pad the bullet when rendering outside
            let x_padding = match marker {
                Marker::Char(_) => 8.0,
                Marker::String(_) => 0.0,
            };
            let x_offset = -(layout.full_width() / layout.scale() + x_padding);

            // Align the marker with the baseline of the first line of text in the list item
            let y_offset = if let (Some(first_text_line), Some(marker_line)) = (
                self.element
                    .inline_layout_data
                    .as_ref()
                    .and_then(|text_layout| text_layout.layout.lines().next()),
                layout.lines().next(),
            ) {
                (first_text_line.metrics().baseline - marker_line.metrics().baseline)
                    / layout.scale()
            } else {
                0.0
            };

            let pos = Point {
                x: pos.x + x_offset as f64,
                y: pos.y + y_offset as f64,
            };

            let transform = self
                .transform
                .pre_translate(Vec2::new(pos.x * self.scale, pos.y * self.scale));

            crate::text::draw_text_runs(
                scene,
                layout.lines(),
                self.context.dom,
                transform,
                self.scale,
            );
        }
    }

    fn render_hoisted_child(
        &self,
        scene: &mut (impl PaintScene + BlurLayer),
        node_id: usize,
        hoisted_pos: taffy::Point<f32>,
    ) {
        let pos = kurbo::Point {
            x: self.pos.x + hoisted_pos.x as f64,
            y: self.pos.y + hoisted_pos.y as f64,
        };
        // Fast path: directly under this stacking context root (no intermediate
        // overflow-clipping ancestors to apply).
        let tree = self.context.dom.as_ref().tree();
        let Some(child_node) = tree.get(node_id) else {
            return;
        };
        let parent_id = child_node.layout_parent.get();
        if parent_id == Some(self.node.id) || parent_id.is_none() {
            self.render_node(scene, node_id, pos, self.child_transform);
            return;
        }

        // Collect intermediate ancestors between the hoisted child and this
        // stacking context root, outermost first, to honor any `overflow` clip
        // that does not itself create a stacking context (CSS 2.1 §11.1.1).
        let root_id = self.context.dom.as_ref().root_element().id;
        let mut chain: Vec<usize> = Vec::new();
        let mut cur = parent_id;
        while let Some(id) = cur.filter(|&id| id != self.node.id) {
            chain.push(id);
            cur = tree.get(id).and_then(|n| n.layout_parent.get());
        }
        chain.reverse();

        let mut clip_layers: Vec<(Affine, BezPath)> = Vec::new();
        let mut acc_pos = self.pos;
        let root_overflow_visible = tree
            .get(root_id)
            .and_then(|r| r.primary_styles())
            .is_some_and(|rs| {
                let rb = rs.get_box();
                matches!(rb.overflow_x, Overflow::Visible)
                    && matches!(rb.overflow_y, Overflow::Visible)
            });
        let vp_scroll = self.context.dom.viewport_scroll();
        let vp_dims = (
            self.context.width as f64 / self.scale.max(1e-6),
            self.context.height as f64 / self.scale.max(1e-6),
        );
        for &anc_id in &chain {
            let Some(anc) = tree.get(anc_id) else {
                break;
            };
            let (sticky_dx, sticky_dy) = anc.sticky_offset(vp_scroll, vp_dims);
            let anc_pos = Point {
                x: acc_pos.x + anc.final_layout.location.x as f64 + sticky_dx,
                y: acc_pos.y + anc.final_layout.location.y as f64 + sticky_dy,
            };
            let is_body_propagated = root_overflow_visible
                && anc
                    .element_data()
                    .is_some_and(|el| el.name.local.as_ref() == "body");
            if anc_id != root_id
                && !is_body_propagated
                && let Some(st) = anc.primary_styles()
            {
                let b = st.get_box();
                let cx = !matches!(b.overflow_x, Overflow::Visible);
                let cy = !matches!(b.overflow_y, Overflow::Visible);
                if cx || cy {
                    let anc_frame = create_css_rect(&st, &anc.final_layout, self.scale);
                    let anc_tf = self.child_transform
                        * Affine::translate(anc_pos.to_vec2() * self.scale);
                    let clip_path = if cx && cy {
                        anc_frame.padding_box_path()
                    } else {
                        let pad = 1.0e5;
                        let r = anc_frame.padding_box;
                        let rect = Rect::new(
                            if cx { r.x0 } else { r.x0 - pad },
                            if cy { r.y0 } else { r.y0 - pad },
                            if cx { r.x1 } else { r.x1 + pad },
                            if cy { r.y1 } else { r.y1 + pad },
                        );
                        kurbo::Shape::to_path(&rect, 0.1)
                    };
                    clip_layers.push((anc_tf, clip_path));
                }
            }
            acc_pos = Point {
                x: anc_pos.x - anc.scroll_offset.x,
                y: anc_pos.y - anc.scroll_offset.y,
            };
        }

        if clip_layers.is_empty() {
            self.render_node(scene, node_id, pos, self.child_transform);
        } else {
            for (tf, path) in &clip_layers {
                scene.push_layer(peniko::Mix::Normal, 1.0, *tf, path);
            }
            self.render_node(scene, node_id, pos, self.child_transform);
            for _ in 0..clip_layers.len() {
                scene.pop_layer();
            }
        }
    }

    fn draw_children(&self, scene: &mut (impl PaintScene + BlurLayer)) {
        // Negative z_index hoisted nodes
        if let Some(hoisted) = &self.node.stacking_context {
            for hoisted_child in hoisted.neg_z_hoisted_children() {
                self.render_hoisted_child(scene, hoisted_child.node_id, hoisted_child.position);
            }
        }

        // Regular children — render_node/render_element handles position via node_position()
        if let Some(children) = &*self.node.paint_children.borrow() {
            for child_id in children {
                self.render_node(scene, *child_id, self.pos, self.child_transform);
            }
        }

        // Positive z_index hoisted nodes
        if let Some(hoisted) = &self.node.stacking_context {
            for hoisted_child in hoisted.pos_z_hoisted_children() {
                self.render_hoisted_child(scene, hoisted_child.node_id, hoisted_child.position);
            }
        }
    }

    #[cfg(feature = "svg")]
    fn draw_svg(&self, scene: &mut (impl PaintScene + BlurLayer)) {
        let Some(svg) = self.svg else {
            return;
        };

        let width = self.frame.content_box.width() as f32;
        let height = self.frame.content_box.height() as f32;
        let svg_size = svg.size();
        if width <= 0.0 || height <= 0.0 || svg_size.width() <= 0.0 || svg_size.height() <= 0.0 {
            return;
        }

        let x = self.frame.content_box.origin().x;
        let y = self.frame.content_box.origin().y;

        // Inline `<svg>` honors SVG `preserveAspectRatio` (default `xMidYMid meet`)
        // instead of stretching non-uniformly via CSS `object-fit: fill`.
        let (x, y, x_scale, y_scale) = if self.element.name.local == local_name!("svg") {
            let par = self
                .element
                .attr(local_name!("preserveaspectratio"))
                .unwrap_or("xMidYMid meet");
            let mut parts = par.split_whitespace();
            let first = parts.next().unwrap_or("xMidYMid");
            let (align, meet_or_slice) = if first.eq_ignore_ascii_case("defer") {
                (
                    parts.next().unwrap_or("xMidYMid"),
                    parts.next().unwrap_or("meet"),
                )
            } else {
                (first, parts.next().unwrap_or("meet"))
            };
            let sx = width as f64 / svg_size.width() as f64;
            let sy = height as f64 / svg_size.height() as f64;
            if align.eq_ignore_ascii_case("none") {
                (x, y, sx, sy)
            } else {
                let s = if meet_or_slice.eq_ignore_ascii_case("slice") {
                    sx.max(sy)
                } else {
                    sx.min(sy)
                };
                let pw = svg_size.width() as f64 * s;
                let ph = svg_size.height() as f64 * s;
                let lower = align.to_ascii_lowercase();
                let fx = if lower.starts_with("xmin") {
                    0.0
                } else if lower.starts_with("xmax") {
                    1.0
                } else {
                    0.5
                };
                let fy = if lower.ends_with("ymin") {
                    0.0
                } else if lower.ends_with("ymax") {
                    1.0
                } else {
                    0.5
                };
                (
                    x + (width as f64 - pw) * fx,
                    y + (height as f64 - ph) * fy,
                    s,
                    s,
                )
            }
        } else {
            let object_fit = self.style.clone_object_fit();
            let object_position = self.style.clone_object_position();

            // Apply object-fit algorithm (scale intrinsic CSS size to device pixels so
            // `object-fit: none` / `scale-down` respect HiDPI scaling).
            let container_size = taffy::Size { width, height };
            let intrinsic_scaled = taffy::Size {
                width: svg_size.width() * self.scale as f32,
                height: svg_size.height() * self.scale as f32,
            };
            let paint_size = compute_object_fit(container_size, Some(intrinsic_scaled), object_fit);

            // Compute object-position
            let x_offset = object_position.horizontal.resolve(
                CSSPixelLength::new(container_size.width - paint_size.width) / self.scale as f32,
            ) * self.scale as f32;
            let y_offset = object_position.vertical.resolve(
                CSSPixelLength::new(container_size.height - paint_size.height) / self.scale as f32,
            ) * self.scale as f32;
            (
                x + x_offset.px() as f64,
                y + y_offset.px() as f64,
                paint_size.width as f64 / svg_size.width() as f64,
                paint_size.height as f64 / svg_size.height() as f64,
            )
        };

        let transform = self
            .transform
            .pre_translate(Vec2 { x, y })
            .pre_scale_non_uniform(x_scale, y_scale);

        scene.draw_cached_svg(svg, transform);
    }

    fn draw_image(&self, scene: &mut (impl PaintScene + BlurLayer)) {
        // A playing video draws its latest frame; before the first one, and
        // when nothing plays, the element's own image (a video's poster).
        let frame = self.element.media.as_ref().and_then(|media| {
            media.0.set_display_size(
                self.frame.content_box.width().round() as u32,
                self.frame.content_box.height().round() as u32,
            );
            media.0.frame()
        });
        if let Some(image) = frame.as_ref().or(self.element.raster_image_data()) {
            if image.width == 0 || image.height == 0 {
                return;
            }
            let width = self.frame.content_box.width() as f32;
            let height = self.frame.content_box.height() as f32;
            if width <= 0.0 || height <= 0.0 {
                return;
            }
            let x = self.frame.content_box.origin().x;
            let y = self.frame.content_box.origin().y;

            let object_fit = self.style.clone_object_fit();
            let object_position = self.style.clone_object_position();
            let image_rendering = self.style.clone_image_rendering();
            let quality = to_image_quality(image_rendering);

            // Apply object-fit algorithm (intrinsic pixels are CSS pixels, so
            // multiply by `self.scale` for `none` / `scale-down` on HiDPI).
            let container_size = taffy::Size { width, height };
            let object_size_scaled = taffy::Size {
                width: image.width as f32 * self.scale as f32,
                height: image.height as f32 * self.scale as f32,
            };
            let paint_size =
                compute_object_fit(container_size, Some(object_size_scaled), object_fit);

            // Compute object-position
            let x_offset = object_position.horizontal.resolve(
                CSSPixelLength::new(container_size.width - paint_size.width) / self.scale as f32,
            ) * self.scale as f32;
            let y_offset = object_position.vertical.resolve(
                CSSPixelLength::new(container_size.height - paint_size.height) / self.scale as f32,
            ) * self.scale as f32;
            let x = x + x_offset.px() as f64;
            let y = y + y_offset.px() as f64;

            let x_scale = paint_size.width as f64 / image.width as f64;
            let y_scale = paint_size.height as f64 / image.height as f64;
            let mut transform = self
                .transform
                .pre_translate(Vec2 { x, y })
                .pre_scale_non_uniform(x_scale, y_scale);
            if image.flip_y {
                transform *= Affine::new([1.0, 0.0, 0.0, -1.0, 0.0, image.height as f64]);
            }

            scene.draw_image(to_peniko_image(image, quality).as_ref(), transform);
        }
    }

    /// A video's built-in controls: a play button over it while it is not
    /// playing, and with `controls` a bar along the bottom -- play/pause, the
    /// progress through it, mute. Laid out by `MediaControlsLayout`, which the
    /// click handling shares.
    fn draw_media_controls(&self, scene: &mut (impl PaintScene + BlurLayer)) {
        use kurbo::{Circle, Shape};
        use zipp_dom::traits_src::media::{ControlRect, MediaControlsLayout};

        if self.element.name.local != local_name!("video") {
            return;
        }
        let has_controls = self.element.attr(local_name!("controls")).is_some();
        let status = self.element.media.as_ref().map(|media| media.0.status());
        if !has_controls && status.is_some() {
            // A video without controls that is already under way (a muted
            // autoplaying background, say) is drawn bare.
            return;
        }
        let status = status.unwrap_or_default();

        let scale = self.scale;
        let origin = self.frame.border_box.origin();
        let width = self.frame.border_box.width() / scale;
        let height = self.frame.border_box.height() / scale;
        if width < 8.0 || height < 8.0 {
            return;
        }
        let to_device = |r: ControlRect| {
            Rect::new(
                origin.x + r.x as f64 * scale,
                origin.y + r.y as f64 * scale,
                origin.x + (r.x + r.width) as f64 * scale,
                origin.y + (r.y + r.height) as f64 * scale,
            )
        };
        let shade = peniko::Color::from_rgba8(0, 0, 0, 140);
        let white = peniko::Color::from_rgba8(255, 255, 255, 235);
        let faint = peniko::Color::from_rgba8(255, 255, 255, 90);
        // A play triangle centred in `r`, `size` device pixels tall.
        let triangle = |center: Point, size: f64| {
            let mut path = BezPath::new();
            path.move_to((center.x - size * 0.35, center.y - size * 0.5));
            path.line_to((center.x + size * 0.55, center.y));
            path.line_to((center.x - size * 0.35, center.y + size * 0.5));
            path.close_path();
            path
        };

        let playing = !status.paused && !status.ended;
        if !playing {
            let center = Point::new(origin.x + width * scale / 2.0, origin.y + height * scale / 2.0);
            let radius = (width.min(height) / 6.0).clamp(14.0, 36.0) * scale;
            scene.fill(Fill::NonZero, self.transform, shade, None, &Circle::new(center, radius));
            let glyph = triangle(Point::new(center.x + radius * 0.08, center.y), radius * 0.9);
            scene.fill(Fill::NonZero, self.transform, white, None, &glyph);
        }
        if !has_controls {
            return;
        }

        let layout = MediaControlsLayout::new(width as f32, height as f32);
        scene.fill(Fill::NonZero, self.transform, shade, None, &to_device(layout.bar));

        // Play/pause.
        let play = to_device(layout.play);
        let glyph_size = play.height() * 0.45;
        if playing {
            let bar_w = glyph_size * 0.3;
            for dx in [-glyph_size * 0.3, glyph_size * 0.3] {
                let cx = play.center().x + dx;
                let r = Rect::new(cx - bar_w / 2.0, play.center().y - glyph_size / 2.0, cx + bar_w / 2.0, play.center().y + glyph_size / 2.0);
                scene.fill(Fill::NonZero, self.transform, white, None, &r);
            }
        } else {
            scene.fill(Fill::NonZero, self.transform, white, None, &triangle(play.center(), glyph_size));
        }

        // Progress.
        let track = to_device(layout.track);
        if track.width() > 0.0 {
            scene.fill(Fill::NonZero, self.transform, faint, None, &track.to_rounded_rect(track.height() / 2.0));
            if let Some(duration) = status.duration.filter(|d| d.is_finite() && *d > 0.0) {
                let fraction = (status.position / duration).clamp(0.0, 1.0);
                let done = Rect::new(track.x0, track.y0, track.x0 + track.width() * fraction, track.y1);
                scene.fill(Fill::NonZero, self.transform, white, None, &done.to_rounded_rect(track.height() / 2.0));
                let knob = Circle::new(Point::new(done.x1, track.center().y), track.height() * 1.5);
                scene.fill(Fill::NonZero, self.transform, white, None, &knob);
            }
        }

        // Mute: a speaker, struck through when muted.
        let mute = to_device(layout.mute);
        let c = mute.center();
        let s = mute.height() * 0.22;
        let mut speaker = BezPath::new();
        speaker.move_to((c.x - s * 1.3, c.y - s * 0.5));
        speaker.line_to((c.x - s * 0.5, c.y - s * 0.5));
        speaker.line_to((c.x + s * 0.4, c.y - s * 1.2));
        speaker.line_to((c.x + s * 0.4, c.y + s * 1.2));
        speaker.line_to((c.x - s * 0.5, c.y + s * 0.5));
        speaker.line_to((c.x - s * 1.3, c.y + s * 0.5));
        speaker.close_path();
        scene.fill(Fill::NonZero, self.transform, white, None, &speaker);
        if status.muted {
            let mut cross = BezPath::new();
            cross.move_to((c.x - s * 1.5, c.y - s * 1.5));
            cross.line_to((c.x + s * 1.5, c.y + s * 1.5));
            scene.stroke(&Stroke::new(1.6 * scale), self.transform, white, None, &cross);
        } else {
            let wave = kurbo::Arc::new((c.x + s * 0.4, c.y), (s * 0.9, s * 0.9), -0.9, 1.8, 0.0);
            scene.stroke(&Stroke::new(1.4 * scale), self.transform, white, None, &wave.into_path(0.1));
        }
    }

    fn draw_canvas(&self, scene: &mut (impl PaintScene + BlurLayer)) {
        if let Some(custom_paint_source) = self.element.canvas_data() {
            let width = self.frame.content_box.width() as u32;
            let height = self.frame.content_box.height() as u32;
            let x = self.frame.content_box.origin().x;
            let y = self.frame.content_box.origin().y;

            let transform = self.transform.pre_translate(Vec2 { x, y });

            scene.fill(
                Fill::NonZero,
                transform,
                // TODO: replace `Arc<dyn Any>` with `CustomPaint` in API?
                Paint::Custom(&CustomPaint {
                    source_id: custom_paint_source.custom_paint_source_id,
                    width,
                    height,
                    scale: self.scale,
                } as &(dyn Any + Send + Sync)),
                None,
                &Rect::from_origin_size((0.0, 0.0), (width as f64, height as f64)),
            );
        }
    }

    fn draw_sub_document(&self, scene: &mut (impl PaintScene + BlurLayer)) {
        if let Some(sub_doc) = self.element.sub_doc_data().map(|doc| doc.inner()) {
            let scale = self.scale;
            let width = self.frame.content_box.width() as u32;
            let height = self.frame.content_box.height() as u32;
            let initial_x = self.pos.x + self.frame.content_box.origin().x / scale;
            let initial_y = self.pos.y + self.frame.content_box.origin().y / scale;

            let painter =
                DocumentPainter::new(&sub_doc, scale, width, height, initial_x, initial_y)
                    .with_root_transform(self.child_transform);
            painter.paint_scene(scene);
        }
    }

    fn stroke_devtools(&self, scene: &mut (impl PaintScene + BlurLayer)) {
        if self.devtools.show_layout {
            let shape = &self.frame.border_box;
            let stroke = Stroke::new(self.scale);

            let stroke_color = match self.node.style.display {
                taffy::Display::Block => Color::new([1.0, 0.0, 0.0, 1.0]),
                taffy::Display::Flex => Color::new([0.0, 1.0, 0.0, 1.0]),
                taffy::Display::Grid => Color::new([0.0, 0.0, 1.0, 1.0]),
                taffy::Display::None => Color::new([0.0, 0.0, 1.0, 1.0]),
            };

            scene.stroke(&stroke, self.transform, stroke_color, None, &shape);
        }
    }

    /// Draw all borders for a node
    fn draw_border(&self, scene: &mut (impl PaintScene + BlurLayer)) {
        let style = &*self.style;
        let border = style.get_border();
        let current_color = style.clone_color();

        // Fast path: uniform 4-sided dashed, dotted, or double border — stroke the
        // closed rounded centerline directly so rounded corners curve smoothly.
        if matches!(
            border.border_top_style,
            BorderStyle::Dashed | BorderStyle::Dotted | BorderStyle::Double
        ) && border.border_top_style == border.border_right_style
            && border.border_top_style == border.border_bottom_style
            && border.border_top_style == border.border_left_style
        {
            let bw = &self.frame.border_width;
            let w = bw.y0;
            if w > 0.0
                && (bw.x1 - w).abs() < 1e-3
                && (bw.y1 - w).abs() < 1e-3
                && (bw.x0 - w).abs() < 1e-3
            {
                let c_top = border.border_top_color.resolve_to_absolute(&current_color).as_srgb_color();
                let c_right = border.border_right_color.resolve_to_absolute(&current_color).as_srgb_color();
                let c_bottom = border.border_bottom_color.resolve_to_absolute(&current_color).as_srgb_color();
                let c_left = border.border_left_color.resolve_to_absolute(&current_color).as_srgb_color();
                if c_top.components[3] > 0.0 && c_top == c_right && c_top == c_bottom && c_top == c_left {
                    if border.border_top_style == BorderStyle::Double && w >= 3.0 {
                        let line_w = (w / 3.0).max(1.0);
                        let stroke = Stroke::new(line_w);
                        if let Some(outer) = self.frame.outline_centerline_path(-line_w * 0.5) {
                            scene.stroke(&stroke, self.transform, c_top, None, &outer);
                        }
                        if let Some(inner) = self.frame.outline_centerline_path(-(w - line_w * 0.5)) {
                            scene.stroke(&stroke, self.transform, c_top, None, &inner);
                        }
                        return;
                    } else if border.border_top_style != BorderStyle::Double {
                        let centerline = self.frame.border_centerline_path();
                        let (dash, gap, cap) = match border.border_top_style {
                            BorderStyle::Dotted => (0.0, w * 2.0, kurbo::Cap::Round),
                            _ => (w * 3.0, w * 2.0, kurbo::Cap::Butt),
                        };
                        let mut stroke = Stroke::new(w).with_caps(cap);
                        stroke.dash_pattern = [dash, gap].as_slice().into();
                        scene.stroke(&stroke, self.transform, c_top, None, &centerline);
                        return;
                    }
                }
            }
        }

        let mut borders: [(Color, Option<BezPath>); 4] = [
            (Color::TRANSPARENT, None),
            (Color::TRANSPARENT, None),
            (Color::TRANSPARENT, None),
            (Color::TRANSPARENT, None),
        ];
        let mut count = 0;

        for &edge in &[Edge::Top, Edge::Right, Edge::Bottom, Edge::Left] {
            let color = match edge {
                Edge::Top => &border.border_top_color,
                Edge::Right => &border.border_right_color,
                Edge::Bottom => &border.border_bottom_color,
                Edge::Left => &border.border_left_color,
            }
            .resolve_to_absolute(&current_color)
            .as_srgb_color();

            let edge_style = match edge {
                Edge::Top => border.border_top_style,
                Edge::Right => border.border_right_style,
                Edge::Bottom => border.border_bottom_style,
                Edge::Left => border.border_left_style,
            };

            // A zero-width edge paints nothing. Tailwind's preflight gives every
            // element `border-width: 0` in an opaque colour, so without this
            // nearly every box built four empty edge paths.
            let edge_width = match edge {
                Edge::Top => self.frame.border_width.y0,
                Edge::Right => self.frame.border_width.x1,
                Edge::Bottom => self.frame.border_width.y1,
                Edge::Left => self.frame.border_width.x0,
            };

            if edge_width > 0.0 && !edge_style.none_or_hidden() && color.components[3] > 0.0 {
                if matches!(edge_style, BorderStyle::Dashed | BorderStyle::Dotted) {
                    self.draw_dashed_edge(scene, edge, edge_style, color);
                    continue;
                }
                if edge_style == BorderStyle::Double && edge_width >= 3.0 {
                    let line_w = (edge_width / 3.0).max(1.0);
                    let mut clip = self.frame.border_edge_shape(edge);
                    clip.close_path();
                    scene.push_layer(peniko::Mix::Normal, 1.0, self.transform, &clip);
                    let stroke = Stroke::new(line_w);
                    if let Some(outer) = self.frame.outline_centerline_path(-line_w * 0.5) {
                        scene.stroke(&stroke, self.transform, color, None, &outer);
                    }
                    if let Some(inner) = self.frame.outline_centerline_path(-(edge_width - line_w * 0.5)) {
                        scene.stroke(&stroke, self.transform, color, None, &inner);
                    }
                    scene.pop_layer();
                    continue;
                }
                if matches!(edge_style, BorderStyle::Groove | BorderStyle::Ridge) && edge_width >= 2.0 {
                    let top_or_left = matches!(edge, Edge::Top | Edge::Left);
                    let outer_light = if edge_style == BorderStyle::Ridge {
                        top_or_left
                    } else {
                        !top_or_left
                    };
                    let outer_c = shade_3d_border_color(color, outer_light);
                    let inner_c = shade_3d_border_color(color, !outer_light);
                    let half = edge_width * 0.5;
                    let mut clip = self.frame.border_edge_shape(edge);
                    clip.close_path();
                    scene.push_layer(peniko::Mix::Normal, 1.0, self.transform, &clip);
                    let stroke = Stroke::new(half + 0.5);
                    if let Some(outer) = self.frame.outline_centerline_path(-half * 0.5) {
                        scene.stroke(&stroke, self.transform, outer_c, None, &outer);
                    }
                    if let Some(inner) = self.frame.outline_centerline_path(-(edge_width - half * 0.5)) {
                        scene.stroke(&stroke, self.transform, inner_c, None, &inner);
                    }
                    scene.pop_layer();
                    continue;
                }
                let final_color = match edge_style {
                    BorderStyle::Inset => {
                        let lighten = matches!(edge, Edge::Bottom | Edge::Right);
                        shade_3d_border_color(color, lighten)
                    }
                    BorderStyle::Outset => {
                        let lighten = matches!(edge, Edge::Top | Edge::Left);
                        shade_3d_border_color(color, lighten)
                    }
                    _ => color,
                };
                borders[count] = (final_color, Some(self.frame.border_edge_shape(edge)));
                count += 1;
            }
        }

        if count == 0 {
            return;
        }

        // Fast path: single border side, no need to sort or group
        if count == 1 {
            scene.fill(
                Fill::NonZero,
                self.transform,
                borders[0].0,
                None,
                borders[0].1.as_ref().unwrap(),
            );
            return;
        }

        // Group together identical colors by sorting.
        let active_slice = &mut borders[0..count];
        active_slice.sort_unstable_by(|a, b| {
            a.0.components
                .partial_cmp(&b.0.components)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let mut start_border_index = 0;
        while start_border_index < count {
            let color = borders[start_border_index].0;
            let mut next_border_index = start_border_index + 1;
            let has_multiple_edges =
                next_border_index < count && borders[next_border_index].0 == color;
            if has_multiple_edges {
                let mut border_path = borders[start_border_index].1.take().unwrap();
                while next_border_index < count && borders[next_border_index].0 == color {
                    border_path.extend(&borders[next_border_index].1.take().unwrap());
                    next_border_index += 1;
                }
                scene.fill(Fill::NonZero, self.transform, color, None, &border_path);
            } else {
                scene.fill(
                    Fill::NonZero,
                    self.transform,
                    color,
                    None,
                    borders[start_border_index].1.as_ref().unwrap(),
                );
            }
            start_border_index = next_border_index;
        }
    }

    fn draw_table_borders(&self, scene: &mut (impl PaintScene + BlurLayer)) {
        let SpecialElementData::TableRoot(table) = &self.element.special_data else {
            return;
        };
        // Borders are only handled at the table level when BorderCollapse::Collapse
        if table.border_collapse != BorderCollapse::Collapse {
            return;
        }

        let grid_info_borrow = table.computed_grid_info.borrow();
        let Some(grid_info) = grid_info_borrow.as_ref() else {
            return;
        };

        let cols = &grid_info.columns;
        let rows = &grid_info.rows;
        let ncols = cols.sizes.len();
        let nrows = rows.sizes.len();
        if ncols == 0 || nrows == 0 {
            return;
        }

        // Compute exact leading grid origin `(origin_x, origin_y)` from laid-out cells
        // so borders align pixel-for-pixel with Taffy's cell boxes (even when
        // `TableContext.style` adds outer border/padding around the grid).
        let tree = self.context.dom.as_ref().tree();
        let (origin_x, origin_y) = table
            .cells
            .iter()
            .find_map(|cell| {
                let cs = cell.col_start as usize;
                let rs = cell.row_start as usize;
                if cs >= ncols || rs >= nrows {
                    return None;
                }
                let loc = tree.get(cell.node_id)?.final_layout.location;
                let mut pre_x = 0.0f64;
                for c in 0..cs {
                    pre_x += cols.sizes[c] as f64
                        + cols.gutters.get(c + 1).copied().unwrap_or(0.0) as f64;
                }
                let mut pre_y = 0.0f64;
                for r in 0..rs {
                    pre_y += rows.sizes[r] as f64
                        + rows.gutters.get(r + 1).copied().unwrap_or(0.0) as f64;
                }
                Some(((loc.x as f64 - pre_x).max(0.0), (loc.y as f64 - pre_y).max(0.0)))
            })
            .unwrap_or_else(|| {
                (
                    cols.gutters.first().copied().unwrap_or(0.0) as f64,
                    rows.gutters.first().copied().unwrap_or(0.0) as f64,
                )
            });

        let table_w = self.node.final_layout.size.width as f64;
        let table_h = self.node.final_layout.size.height as f64;

        // Compute grid-line center coordinates in table-local CSS pixels.
        // `vx[c]` for `c in 0..=ncols` is vertical grid line c;
        // `hy[r]` for `r in 0..=nrows` is horizontal grid line r.
        // Outer edges are centered inside their outer border slot so a border of
        // width `w` fills `[0, w]` and `[table_w - w, table_w]` without overlapping cells.
        let mut vx = Vec::with_capacity(ncols + 1);
        let mut x = origin_x;
        vx.push(origin_x * 0.5);
        for c in 0..ncols {
            x += cols.sizes[c] as f64;
            let next_g = cols.gutters.get(c + 1).copied().unwrap_or(0.0) as f64;
            if c + 1 < ncols {
                vx.push(x + next_g * 0.5);
                x += next_g;
            } else {
                let trailing = (table_w - x).max(0.0);
                vx.push(x + trailing * 0.5);
            }
        }

        let mut hy = Vec::with_capacity(nrows + 1);
        let mut y = origin_y;
        hy.push(origin_y * 0.5);
        for r in 0..nrows {
            y += rows.sizes[r] as f64;
            let next_g = rows.gutters.get(r + 1).copied().unwrap_or(0.0) as f64;
            if r + 1 < nrows {
                hy.push(y + next_g * 0.5);
                y += next_g;
            } else {
                let trailing = (table_h - y).max(0.0);
                hy.push(y + trailing * 0.5);
            }
        }

        // CSS 2.1 §17.6.2.1 border conflict resolution candidate.
        #[derive(Clone, Copy)]
        struct SegBorder {
            width: f64,
            style: BorderStyle,
            color: Color,
            /// Specificity: 4 = cell, 3 = row, 2 = row-group, 1 = table.
            specificity: u8,
            /// True when hidden wins unconditionally.
            hidden: bool,
            /// True when this segment lies strictly inside a colspan/rowspan cell.
            spanned: bool,
        }
        impl Default for SegBorder {
            fn default() -> Self {
                Self {
                    width: 0.0,
                    style: BorderStyle::None,
                    color: Color::TRANSPARENT,
                    specificity: 0,
                    hidden: false,
                    spanned: false,
                }
            }
        }
        fn style_priority(s: BorderStyle) -> u8 {
            match s {
                BorderStyle::Hidden => 9,
                BorderStyle::Double => 8,
                BorderStyle::Solid => 7,
                BorderStyle::Dashed => 6,
                BorderStyle::Dotted => 5,
                BorderStyle::Ridge => 4,
                BorderStyle::Outset => 3,
                BorderStyle::Groove => 2,
                BorderStyle::Inset => 1,
                BorderStyle::None => 0,
            }
        }
        fn merge_border(
            slot: &mut SegBorder,
            width: f64,
            style: BorderStyle,
            color: Color,
            specificity: u8,
        ) {
            if slot.spanned || slot.hidden {
                return;
            }
            if style == BorderStyle::Hidden {
                slot.hidden = true;
                slot.width = 0.0;
                slot.style = BorderStyle::Hidden;
                return;
            }
            if style == BorderStyle::None || width <= 0.0 || color.components[3] <= 0.0 {
                return;
            }
            let cand_wins = if slot.style == BorderStyle::None || slot.width <= 0.0 {
                true
            } else if (width - slot.width).abs() > 1e-3 {
                width > slot.width
            } else if style_priority(style) != style_priority(slot.style) {
                style_priority(style) > style_priority(slot.style)
            } else {
                specificity > slot.specificity
            };
            if cand_wins {
                slot.width = width;
                slot.style = style;
                slot.color = color;
                slot.specificity = specificity;
            }
        }

        // Vertically cull large collapsed tables to the visible clip band (+1 row
        // padding on each side so shared horizontal edges still resolve conflicts).
        let (vis_r0, vis_r1) = {
            let c = self.transform.as_coeffs();
            if c[1].abs() < 1e-4 && c[2].abs() < 1e-4 && c[3] > 0.0 && nrows > 32 {
                let (clip_y0, clip_y1) = scene.viewport_clip_y();
                let pad_y = 64.0;
                let r0 = hy[1..=nrows]
                    .partition_point(|&y| c[5] + y * self.scale * c[3] < clip_y0 - pad_y)
                    .saturating_sub(1)
                    .min(nrows);
                let r1 = (hy[..nrows]
                    .partition_point(|&y| c[5] + y * self.scale * c[3] <= clip_y1 + pad_y)
                    + 1)
                    .min(nrows);
                (r0, r1)
            } else {
                (0, nrows)
            }
        };
        if vis_r0 >= vis_r1 {
            return;
        }
        let vis_rows = vis_r1 - vis_r0;

        // Guard against pathological table grid sizes.
        if (vis_rows + 1).saturating_mul(ncols) > 250_000
            || vis_rows.saturating_mul(ncols + 1) > 250_000
        {
            return;
        }
        let mut h_edges = vec![SegBorder::default(); (vis_rows + 1) * ncols];
        let mut v_edges = vec![SegBorder::default(); vis_rows * (ncols + 1)];

        // 1. Mark segments strictly inside colspan/rowspan cells so borders
        //    never cut across merged cells.
        for cell in &table.cells {
            let cs = (cell.col_start as usize).min(ncols);
            let ce = (cell.col_end as usize).min(ncols);
            let rs = (cell.row_start as usize).min(nrows);
            let re = (cell.row_end as usize).min(nrows);
            if cs >= ce || rs >= re || re < vis_r0 || rs > vis_r1 {
                continue;
            }
            for r in (rs + 1).max(vis_r0)..re.min(vis_r1 + 1) {
                for c in cs..ce {
                    h_edges[(r - vis_r0) * ncols + c].spanned = true;
                }
            }
            for r in rs.max(vis_r0)..re.min(vis_r1) {
                for c in (cs + 1)..ce {
                    v_edges[(r - vis_r0) * (ncols + 1) + c].spanned = true;
                }
            }
        }

        // 2. Cell borders (highest specificity = 4).
        for cell in &table.cells {
            let cs = (cell.col_start as usize).min(ncols);
            let ce = (cell.col_end as usize).min(ncols);
            let rs = (cell.row_start as usize).min(nrows);
            let re = (cell.row_end as usize).min(nrows);
            if cs >= ce || rs >= re || re < vis_r0 || rs > vis_r1 {
                continue;
            }
            let Some(styles) = tree.get(cell.node_id).and_then(|n| n.primary_styles()) else {
                continue;
            };
            let b = styles.get_border();
            let cur = styles.clone_color();
            let tc = b.border_top_color.resolve_to_absolute(&cur).as_srgb_color();
            let bc = b.border_bottom_color.resolve_to_absolute(&cur).as_srgb_color();
            let lc = b.border_left_color.resolve_to_absolute(&cur).as_srgb_color();
            let rc = b.border_right_color.resolve_to_absolute(&cur).as_srgb_color();
            let tw = b.border_top_width.0.to_f64_px();
            let bw = b.border_bottom_width.0.to_f64_px();
            let lw = b.border_left_width.0.to_f64_px();
            let rw = b.border_right_width.0.to_f64_px();

            if rs >= vis_r0 && rs <= vis_r1 {
                let row_off = (rs - vis_r0) * ncols;
                for c in cs..ce {
                    merge_border(&mut h_edges[row_off + c], tw, b.border_top_style, tc, 4);
                }
            }
            if re >= vis_r0 && re <= vis_r1 {
                let row_off = (re - vis_r0) * ncols;
                for c in cs..ce {
                    merge_border(&mut h_edges[row_off + c], bw, b.border_bottom_style, bc, 4);
                }
            }
            for r in rs.max(vis_r0)..re.min(vis_r1) {
                let v_off = (r - vis_r0) * (ncols + 1);
                merge_border(&mut v_edges[v_off + cs], lw, b.border_left_style, lc, 4);
                merge_border(&mut v_edges[v_off + ce], rw, b.border_right_style, rc, 4);
            }
        }

        // 3. Row & row-group borders (specificity = 3 and 2).
        let row_scan_start = vis_r0.saturating_sub(1);
        let row_scan_end = (vis_r1 + 1).min(nrows).min(table.rows.len());
        for (r_idx, row_info) in table.rows[row_scan_start..row_scan_end]
            .iter()
            .enumerate()
            .map(|(i, row)| (row_scan_start + i, row))
        {
            if let Some(styles) = tree.get(row_info.node_id).and_then(|n| n.primary_styles()) {
                let b = styles.get_border();
                let cur = styles.clone_color();
                let tc = b.border_top_color.resolve_to_absolute(&cur).as_srgb_color();
                let bc = b.border_bottom_color.resolve_to_absolute(&cur).as_srgb_color();
                let lc = b.border_left_color.resolve_to_absolute(&cur).as_srgb_color();
                let rc = b.border_right_color.resolve_to_absolute(&cur).as_srgb_color();
                let tw = b.border_top_width.0.to_f64_px();
                let bw = b.border_bottom_width.0.to_f64_px();
                let lw = b.border_left_width.0.to_f64_px();
                let rw = b.border_right_width.0.to_f64_px();
                if r_idx >= vis_r0 && r_idx <= vis_r1 {
                    let row_off = (r_idx - vis_r0) * ncols;
                    for c in 0..ncols {
                        merge_border(&mut h_edges[row_off + c], tw, b.border_top_style, tc, 3);
                    }
                }
                if r_idx + 1 >= vis_r0 && r_idx < vis_r1 {
                    let row_off = (r_idx + 1 - vis_r0) * ncols;
                    for c in 0..ncols {
                        merge_border(&mut h_edges[row_off + c], bw, b.border_bottom_style, bc, 3);
                    }
                }
                if r_idx >= vis_r0 && r_idx < vis_r1 {
                    let v_off = (r_idx - vis_r0) * (ncols + 1);
                    merge_border(&mut v_edges[v_off], lw, b.border_left_style, lc, 3);
                    merge_border(&mut v_edges[v_off + ncols], rw, b.border_right_style, rc, 3);
                }
            }
            if let Some(rg_id) = row_info.row_group_id {
                let is_first_in_group =
                    r_idx == 0 || table.rows[r_idx - 1].row_group_id != Some(rg_id);
                let is_last_in_group = r_idx + 1 >= table.rows.len()
                    || r_idx + 1 >= nrows
                    || table.rows[r_idx + 1].row_group_id != Some(rg_id);
                if let Some(styles) = tree.get(rg_id).and_then(|n| n.primary_styles()) {
                    let b = styles.get_border();
                    let cur = styles.clone_color();
                    if is_first_in_group && r_idx >= vis_r0 && r_idx <= vis_r1 {
                        let tc = b.border_top_color.resolve_to_absolute(&cur).as_srgb_color();
                        let tw = b.border_top_width.0.to_f64_px();
                        let row_off = (r_idx - vis_r0) * ncols;
                        for c in 0..ncols {
                            merge_border(&mut h_edges[row_off + c], tw, b.border_top_style, tc, 2);
                        }
                    }
                    if is_last_in_group && r_idx + 1 >= vis_r0 && r_idx < vis_r1 {
                        let bc = b.border_bottom_color.resolve_to_absolute(&cur).as_srgb_color();
                        let bw = b.border_bottom_width.0.to_f64_px();
                        let row_off = (r_idx + 1 - vis_r0) * ncols;
                        for c in 0..ncols {
                            merge_border(&mut h_edges[row_off + c], bw, b.border_bottom_style, bc, 2);
                        }
                    }
                    if r_idx >= vis_r0 && r_idx < vis_r1 {
                        let lc = b.border_left_color.resolve_to_absolute(&cur).as_srgb_color();
                        let rc = b.border_right_color.resolve_to_absolute(&cur).as_srgb_color();
                        let v_off = (r_idx - vis_r0) * (ncols + 1);
                        merge_border(
                            &mut v_edges[v_off],
                            b.border_left_width.0.to_f64_px(),
                            b.border_left_style,
                            lc,
                            2,
                        );
                        merge_border(
                            &mut v_edges[v_off + ncols],
                            b.border_right_width.0.to_f64_px(),
                            b.border_right_style,
                            rc,
                            2,
                        );
                    }
                }
            }
        }

        // 4. Table outer borders (specificity = 1).
        {
            let b = self.style.get_border();
            let cur = self.style.clone_color();
            let tc = b.border_top_color.resolve_to_absolute(&cur).as_srgb_color();
            let bc = b.border_bottom_color.resolve_to_absolute(&cur).as_srgb_color();
            let lc = b.border_left_color.resolve_to_absolute(&cur).as_srgb_color();
            let rc = b.border_right_color.resolve_to_absolute(&cur).as_srgb_color();
            let tw = b.border_top_width.0.to_f64_px();
            let bw = b.border_bottom_width.0.to_f64_px();
            let lw = b.border_left_width.0.to_f64_px();
            let rw = b.border_right_width.0.to_f64_px();
            if vis_r0 == 0 {
                for slot in h_edges.iter_mut().take(ncols) {
                    merge_border(slot, tw, b.border_top_style, tc, 1);
                }
            }
            if vis_r1 == nrows {
                let bot_off = vis_rows * ncols;
                for c in 0..ncols {
                    merge_border(&mut h_edges[bot_off + c], bw, b.border_bottom_style, bc, 1);
                }
            }
            for r in 0..vis_rows {
                let v_off = r * (ncols + 1);
                merge_border(&mut v_edges[v_off], lw, b.border_left_style, lc, 1);
                merge_border(&mut v_edges[v_off + ncols], rw, b.border_right_style, rc, 1);
            }
        }

        fn draw_seg<S: PaintScene + BlurLayer>(
            scene: &mut S,
            transform: Affine,
            scale: f64,
            p0: Point,
            p1: Point,
            seg: &SegBorder,
            is_horizontal: bool,
        ) {
            let w = (seg.width * scale).max(1.0);
            match seg.style {
                BorderStyle::Dashed => {
                    let stroke = Stroke::new(w).with_dashes(0.0, [w * 3.0, w * 2.0]);
                    scene.stroke(&stroke, transform, seg.color, None, &kurbo::Line::new(p0, p1));
                }
                BorderStyle::Dotted => {
                    let stroke = Stroke::new(w)
                        .with_caps(kurbo::Cap::Round)
                        .with_dashes(0.0, [0.0, w * 2.0]);
                    scene.stroke(&stroke, transform, seg.color, None, &kurbo::Line::new(p0, p1));
                }
                BorderStyle::Double if w >= 3.0 => {
                    let lw = (w / 3.0).max(1.0);
                    let off = (w - lw) * 0.5;
                    let d = if is_horizontal { Vec2::new(0.0, off) } else { Vec2::new(off, 0.0) };
                    let stroke = Stroke::new(lw);
                    scene.stroke(&stroke, transform, seg.color, None, &kurbo::Line::new(p0 - d, p1 - d));
                    scene.stroke(&stroke, transform, seg.color, None, &kurbo::Line::new(p0 + d, p1 + d));
                }
                _ => {
                    let color = match seg.style {
                        BorderStyle::Inset | BorderStyle::Groove => shade_3d_border_color(seg.color, false),
                        BorderStyle::Outset | BorderStyle::Ridge => shade_3d_border_color(seg.color, true),
                        _ => seg.color,
                    };
                    let half = w * 0.5;
                    let rect = if is_horizontal {
                        Rect::new(p0.x, p0.y - half, p1.x, p0.y + half)
                    } else {
                        Rect::new(p0.x - half, p0.y, p0.x + half, p1.y)
                    };
                    scene.fill(Fill::NonZero, transform, color, None, &rect);
                }
            }
        }

        let same_seg = |a: &SegBorder, b: &SegBorder| -> bool {
            a.style == b.style
                && (a.width - b.width).abs() < 1e-3
                && a.color == b.color
                && !a.hidden
                && !b.hidden
                && !a.spanned
                && !b.spanned
        };

        // 5. Paint coalesced horizontal border runs.
        for r_local in 0..=vis_rows {
            let y_dev = hy[vis_r0 + r_local] * self.scale;
            let mut c = 0;
            while c < ncols {
                let seg = h_edges[r_local * ncols + c];
                if seg.spanned || seg.hidden || seg.style.none_or_hidden() || seg.width <= 0.0 {
                    c += 1;
                    continue;
                }
                let start_c = c;
                c += 1;
                while c < ncols && same_seg(&seg, &h_edges[r_local * ncols + c]) {
                    c += 1;
                }
                let x0 = vx[start_c] * self.scale;
                let x1 = vx[c] * self.scale;
                draw_seg(
                    scene,
                    self.transform,
                    self.scale,
                    Point::new(x0, y_dev),
                    Point::new(x1, y_dev),
                    &seg,
                    true,
                );
            }
        }

        // 6. Paint coalesced vertical border runs.
        for c in 0..=ncols {
            let x_dev = vx[c] * self.scale;
            let mut r_local = 0;
            while r_local < vis_rows {
                let seg = v_edges[r_local * (ncols + 1) + c];
                if seg.spanned || seg.hidden || seg.style.none_or_hidden() || seg.width <= 0.0 {
                    r_local += 1;
                    continue;
                }
                let start_r = r_local;
                r_local += 1;
                while r_local < vis_rows && same_seg(&seg, &v_edges[r_local * (ncols + 1) + c]) {
                    r_local += 1;
                }
                let y0 = hy[vis_r0 + start_r] * self.scale;
                let y1 = hy[vis_r0 + r_local] * self.scale;
                draw_seg(
                    scene,
                    self.transform,
                    self.scale,
                    Point::new(x_dev, y0),
                    Point::new(x_dev, y1),
                    &seg,
                    false,
                );
            }
        }
    }

    /// Paint one `dashed` or `dotted` edge.
    ///
    /// The dashes are plain rectangles laid along the edge and clipped to the
    /// edge's own shape, which is what keeps mitred joins and rounded corners
    /// right — the pattern itself stays a simple 1-D walk.
    ///
    /// Lengths follow what browsers actually draw rather than a specific spec
    /// requirement (CSS leaves the pattern up to the UA): dashes three times
    /// the border width separated by gaps of the same width, dots a single
    /// width square. The period is then stretched slightly so a whole number of
    /// them spans the edge, which is why a dashed box has symmetric corners
    /// instead of a truncated dash on one side.
    fn draw_dashed_edge(
        &self,
        scene: &mut (impl PaintScene + BlurLayer),
        edge: Edge,
        style: BorderStyle,
        color: Color,
    ) {
        let bb = self.frame.border_box;
        let bw = &self.frame.border_width;

        // Thickness of this edge, and the span the dashes run along.
        let (thickness, span): (f64, f64) = match edge {
            Edge::Top => (bw.y0, bb.width()),
            Edge::Bottom => (bw.y1, bb.width()),
            Edge::Left => (bw.x0, bb.height()),
            Edge::Right => (bw.x1, bb.height()),
        };
        if thickness <= 0.0 || span <= 0.0 {
            return;
        }

        let (dash, gap) = match style {
            BorderStyle::Dotted => (thickness, thickness),
            _ => (thickness * 3.0, thickness),
        };
        let period = dash + gap;
        if !period.is_finite() || period <= 0.0 || !span.is_finite() || span <= 0.0 {
            return;
        }
        // Fit a whole number of periods so both ends land on a dash (cap to avoid
        // multi-million-segment BezPath allocations on huge elements).
        const MAX_DASHES: f64 = 4096.0;
        let count = ((span + gap) / period).round().clamp(1.0, MAX_DASHES);
        let period = (span + gap) / count;
        let dash = (period - gap).max(thickness * 0.5);

        // How far each dash reaches INTO the box. A rounded corner curves away
        // from the straight edge, so a rect only `thickness` deep leaves the
        // arcs bare and a rounded dashed box comes out with four blank corners.
        // Over-reaching costs nothing because the edge shape clips it back --
        // and that shape is mitred, so a dash can never bleed into the
        // neighbouring edge. Half the shorter side always covers any legal
        // corner radius.
        let depth = thickness.max(bb.width().min(bb.height()) * 0.5);

        let mut pattern = BezPath::new();
        let mut offset = 0.0;
        let max_iters = count as usize + 2;
        let mut iter = 0usize;
        while offset < span - 0.01 && iter < max_iters {
            iter += 1;
            let end = (offset + dash).min(span);
            let r = match edge {
                Edge::Top => Rect::new(bb.x0 + offset, bb.y0, bb.x0 + end, bb.y0 + depth),
                Edge::Bottom => Rect::new(bb.x0 + offset, bb.y1 - depth, bb.x0 + end, bb.y1),
                Edge::Left => Rect::new(bb.x0, bb.y0 + offset, bb.x0 + depth, bb.y0 + end),
                Edge::Right => Rect::new(bb.x1 - depth, bb.y0 + offset, bb.x1, bb.y0 + end),
            };
            pattern.extend(kurbo::Shape::path_elements(&r, 0.1));
            let next = offset + period;
            if next <= offset {
                break;
            }
            offset = next;
        }

        let mut clip = self.frame.border_edge_shape(edge);
        clip.close_path();
        scene.push_layer(peniko::Mix::Normal, 1.0, self.transform, &clip);
        scene.fill(Fill::NonZero, self.transform, color, None, &pattern);
        scene.pop_layer();
    }

    /// ✅ dotted - Defines a dotted border
    /// ✅ dashed - Defines a dashed border
    /// ✅ solid - Defines a solid border
    /// ❌ double - Defines a double border
    /// ❌ groove - Defines a 3D grooved border. The effect depends on the border-color value
    /// ❌ ridge - Defines a 3D ridged border. The effect depends on the border-color value
    /// ❌ inset - Defines a 3D inset border. The effect depends on the border-color value
    /// ❌ outset - Defines a 3D outset border. The effect depends on the border-color value
    /// ✅ none - Defines no border
    /// ✅ hidden - Defines a hidden border
    fn draw_outline(&self, scene: &mut (impl PaintScene + BlurLayer)) {
        let outline = self.style.get_outline();
        let width = self.frame.outline_width;
        if width <= 0.0 {
            return;
        }

        let current_color = self.style.clone_color();
        let (style, color) = match outline.outline_style {
            OutlineStyle::Auto => {
                // Render focus rings for `outline: auto` using an accessible focus color.
                let resolved = outline
                    .outline_color
                    .resolve_to_absolute(&current_color)
                    .as_srgb_color();
                let c = if outline.outline_color.is_currentcolor() {
                    Color::from_rgba8(0x00, 0x60, 0xDF, 0xE6)
                } else {
                    resolved
                };
                (BorderStyle::Solid, c)
            }
            OutlineStyle::BorderStyle(BorderStyle::None | BorderStyle::Hidden) => return,
            OutlineStyle::BorderStyle(style) => (
                style,
                outline
                    .outline_color
                    .resolve_to_absolute(&current_color)
                    .as_srgb_color(),
            ),
        };
        if color.components[3] <= 0.0 {
            return;
        }

        let offset = outline.outline_offset.to_f64_px() * self.scale;
        match style {
            BorderStyle::Double if width >= 3.0 => {
                let line_w = (width / 3.0).max(1.0);
                let stroke = Stroke::new(line_w);
                if let Some(inner) = self.frame.outline_centerline_path(offset + line_w * 0.5) {
                    scene.stroke(&stroke, self.transform, color, None, &inner);
                }
                if let Some(outer) =
                    self.frame.outline_centerline_path(offset + width - line_w * 0.5)
                {
                    scene.stroke(&stroke, self.transform, color, None, &outer);
                }
            }
            BorderStyle::Dashed => {
                if let Some(path) = self.frame.outline_centerline_path(offset + width * 0.5) {
                    let stroke = Stroke::new(width).with_dashes(0.0, [width * 3.0, width * 2.0]);
                    scene.stroke(&stroke, self.transform, color, None, &path);
                }
            }
            BorderStyle::Dotted => {
                if let Some(path) = self.frame.outline_centerline_path(offset + width * 0.5) {
                    let stroke = Stroke::new(width)
                        .with_caps(kurbo::Cap::Round)
                        .with_dashes(0.0, [0.0, width * 2.0]);
                    scene.stroke(&stroke, self.transform, color, None, &path);
                }
            }
            BorderStyle::Groove | BorderStyle::Ridge if width >= 2.0 => {
                let half = width * 0.5;
                let outer_light = style == BorderStyle::Ridge;
                let outer_c = shade_3d_border_color(color, outer_light);
                let inner_c = shade_3d_border_color(color, !outer_light);
                let stroke = Stroke::new(half);
                if let Some(inner) = self.frame.outline_centerline_path(offset + half * 0.5) {
                    scene.stroke(&stroke, self.transform, inner_c, None, &inner);
                }
                if let Some(outer) = self.frame.outline_centerline_path(offset + width - half * 0.5)
                {
                    scene.stroke(&stroke, self.transform, outer_c, None, &outer);
                }
            }
            BorderStyle::Inset | BorderStyle::Outset => {
                let shaded = shade_3d_border_color(color, style == BorderStyle::Outset);
                if let Some(path) = self.frame.outline_centerline_path(offset + width * 0.5) {
                    scene.stroke(&Stroke::new(width), self.transform, shaded, None, &path);
                }
            }
            _ => {
                if let Some(path) = self.frame.outline_centerline_path(offset + width * 0.5) {
                    let stroke = Stroke::new(width);
                    scene.stroke(&stroke, self.transform, color, None, &path);
                }
            }
        }
    }
}

fn shade_3d_border_color(color: Color, lighten: bool) -> Color {
    let [r, g, b, a] = color.components;
    if lighten {
        Color::new([
            (r + (1.0 - r) * 0.38).min(1.0),
            (g + (1.0 - g) * 0.38).min(1.0),
            (b + (1.0 - b) * 0.38).min(1.0),
            a,
        ])
    } else {
        Color::new([r * 0.62, g * 0.62, b * 0.62, a])
    }
}
impl<'a> std::ops::Deref for ElementCx<'a> {
    type Target = DocumentPainter<'a>;
    fn deref(&self) -> &Self::Target {
        self.context
    }
}

fn insets_from_taffy_rect(input: taffy::Rect<f64>) -> Insets {
    Insets {
        x0: input.left,
        y0: input.top,
        x1: input.right,
        y1: input.bottom,
    }
}

/// Convert Stylo and Taffy types into Kurbo types
fn create_css_rect(style: &ComputedValues, layout: &Layout, scale: f64) -> CssBox {
    // Resolve and rescale
    // We have to scale since document pixels are not same same as rendered pixels
    let width: f64 = layout.size.width as f64;
    let height: f64 = layout.size.height as f64;
    let border_box = Rect::new(0.0, 0.0, width * scale, height * scale);
    let border = insets_from_taffy_rect(layout.border.map(|p| p as f64 * scale));
    let padding = insets_from_taffy_rect(layout.padding.map(|p| p as f64 * scale));
    let outline_width = style.get_outline().outline_width.0.to_f64_px() * scale;

    // Resolve the radii to a length. need to downscale since the radii are in document pixels
    let resolve_w = CSSPixelLength::new(width as _);
    let resolve_h = CSSPixelLength::new(height as _);
    let resolve_radii = |radius: &BorderCornerRadius| -> Vec2 {
        Vec2 {
            x: scale * radius.0.width.0.resolve(resolve_w).px() as f64,
            y: scale * radius.0.height.0.resolve(resolve_h).px() as f64,
        }
    };
    let s_border = style.get_border();
    let border_radii = NonUniformRoundedRectRadii {
        top_left: resolve_radii(&s_border.border_top_left_radius),
        top_right: resolve_radii(&s_border.border_top_right_radius),
        bottom_right: resolve_radii(&s_border.border_bottom_right_radius),
        bottom_left: resolve_radii(&s_border.border_bottom_left_radius),
    };

    CssBox::new(border_box, border, padding, outline_width, border_radii)
}

/// Convert Stylo's computed `filter` / `backdrop-filter` list into device-pixel
/// [`crate::tinyskia::FilterOp`]s, omitting identity no-ops.
fn collect_filter_ops(
    filters: &[style::values::computed::Filter],
    current_color: &style::color::AbsoluteColor,
    scale: f64,
) -> Vec<crate::tinyskia::FilterOp> {
    use crate::tinyskia::FilterOp;
    use style::values::computed::Filter;

    let mut ops = Vec::with_capacity(filters.len());
    for f in filters {
        match f {
            Filter::Blur(len) => {
                let px = len.0.px() * scale as f32;
                if px >= 0.5 {
                    ops.push(FilterOp::Blur(px));
                }
            }
            Filter::Brightness(v) => {
                let k = v.0;
                if (k - 1.0).abs() > 1e-4 {
                    ops.push(FilterOp::Brightness(k));
                }
            }
            Filter::Contrast(v) => {
                let k = v.0;
                if (k - 1.0).abs() > 1e-4 {
                    ops.push(FilterOp::Contrast(k));
                }
            }
            Filter::Grayscale(v) => {
                let k = v.0;
                if k > 1e-4 {
                    ops.push(FilterOp::Grayscale(k));
                }
            }
            Filter::HueRotate(angle) => {
                let rad = angle.radians();
                if rad.abs() > 1e-4 {
                    ops.push(FilterOp::HueRotate(rad));
                }
            }
            Filter::Invert(v) => {
                let k = v.0;
                if k > 1e-4 {
                    ops.push(FilterOp::Invert(k));
                }
            }
            Filter::Opacity(v) => {
                let k = v.0;
                if (k - 1.0).abs() > 1e-4 {
                    ops.push(FilterOp::Opacity(k));
                }
            }
            Filter::Saturate(v) => {
                let k = v.0;
                if (k - 1.0).abs() > 1e-4 {
                    ops.push(FilterOp::Saturate(k));
                }
            }
            Filter::Sepia(v) => {
                let k = v.0;
                if k > 1e-4 {
                    ops.push(FilterOp::Sepia(k));
                }
            }
            Filter::DropShadow(shadow) => {
                let col = shadow
                    .color
                    .resolve_to_absolute(current_color)
                    .as_srgb_color();
                let [r, g, b, a] = col.components;
                if a > 0.0 {
                    ops.push(FilterOp::DropShadow {
                        dx: shadow.horizontal.px() * scale as f32,
                        dy: shadow.vertical.px() * scale as f32,
                        blur: (shadow.blur.px() * scale as f32) * 0.5,
                        color: [
                            (r.clamp(0.0, 1.0) * 255.0).round() as u8,
                            (g.clamp(0.0, 1.0) * 255.0).round() as u8,
                            (b.clamp(0.0, 1.0) * 255.0).round() as u8,
                            (a.clamp(0.0, 1.0) * 255.0).round() as u8,
                        ],
                    });
                }
            }
            Filter::Url(_) => {}
        }
    }
    ops
}

pub(super) fn resolve_mix_blend_mode(mode: style::computed_values::mix_blend_mode::T) -> peniko::Mix {
    use peniko::Mix;
    use style::computed_values::mix_blend_mode::T as M;
    match mode {
        M::Normal => Mix::Normal,
        M::Multiply => Mix::Multiply,
        M::Screen => Mix::Screen,
        M::Overlay => Mix::Overlay,
        M::Darken => Mix::Darken,
        M::Lighten => Mix::Lighten,
        M::ColorDodge => Mix::ColorDodge,
        M::ColorBurn => Mix::ColorBurn,
        M::HardLight => Mix::HardLight,
        M::SoftLight => Mix::SoftLight,
        M::Difference => Mix::Difference,
        M::Exclusion => Mix::Exclusion,
        M::Hue => Mix::Hue,
        M::Saturation => Mix::Saturation,
        M::Color => Mix::Color,
        M::Luminosity => Mix::Luminosity,
        _ => Mix::Normal,
    }
}

/// Resolve CSS `clip-path` (`inset()`, `circle()`, `ellipse()`, `polygon()`, or
/// geometry box) into a `kurbo::BezPath` in local scaled element coordinates.
fn resolve_css_clip_path(
    clip_path: &style::values::computed::basic_shape::ClipPath,
    frame: &CssBox,
    scale: f64,
) -> Option<BezPath> {
    use kurbo::Shape as _;
    use style::values::generics::{
        basic_shape::{BasicShape, ClipPath, ShapeBox, ShapeGeometryBox, ShapeRadius},
        position::GenericPositionOrAuto,
    };

    let ref_rect = |gb: &ShapeGeometryBox| -> Rect {
        match gb {
            ShapeGeometryBox::ShapeBox(ShapeBox::PaddingBox) => frame.padding_box,
            ShapeGeometryBox::ShapeBox(ShapeBox::ContentBox) => frame.content_box,
            _ => frame.border_box,
        }
    };

    match clip_path {
        ClipPath::None | ClipPath::Url(_) => None,
        ClipPath::Box(gb) => Some(match gb {
            ShapeGeometryBox::ShapeBox(ShapeBox::PaddingBox) => frame.padding_box_path(),
            ShapeGeometryBox::ShapeBox(ShapeBox::ContentBox) => frame.content_box_path(),
            _ => frame.border_box_path(),
        }),
        ClipPath::Shape(shape, gb) => {
            let r = ref_rect(gb);
            let inv_scale = if scale > 0.0 { 1.0 / scale } else { 1.0 };
            let rw_css = CSSPixelLength::new((r.width() * inv_scale) as f32);
            let rh_css = CSSPixelLength::new((r.height() * inv_scale) as f32);
            let diag_css =
                CSSPixelLength::new(((r.width().hypot(r.height()) / 2.0_f64.sqrt()) * inv_scale) as f32);

            match shape.as_ref() {
                BasicShape::Rect(inset) => {
                    let top = inset.rect.0.resolve(rh_css).px() as f64 * scale;
                    let right = inset.rect.1.resolve(rw_css).px() as f64 * scale;
                    let bottom = inset.rect.2.resolve(rh_css).px() as f64 * scale;
                    let left = inset.rect.3.resolve(rw_css).px() as f64 * scale;
                    let x0 = r.x0 + left;
                    let y0 = r.y0 + top;
                    let x1 = (r.x1 - right).max(x0);
                    let y1 = (r.y1 - bottom).max(y0);
                    let inset_box = Rect::new(x0, y0, x1, y1);
                    let iw_css = CSSPixelLength::new((inset_box.width() * inv_scale) as f32);
                    let ih_css = CSSPixelLength::new((inset_box.height() * inv_scale) as f32);
                    let resolve_cr = |cr: &BorderCornerRadius| -> Vec2 {
                        Vec2 {
                            x: cr.0.width.0.resolve(iw_css).px() as f64 * scale,
                            y: cr.0.height.0.resolve(ih_css).px() as f64 * scale,
                        }
                    };
                    let radii = NonUniformRoundedRectRadii {
                        top_left: resolve_cr(&inset.round.top_left),
                        top_right: resolve_cr(&inset.round.top_right),
                        bottom_right: resolve_cr(&inset.round.bottom_right),
                        bottom_left: resolve_cr(&inset.round.bottom_left),
                    };
                    let cb = CssBox::new(inset_box, Insets::ZERO, Insets::ZERO, 0.0, radii);
                    Some(cb.border_box_path())
                }
                BasicShape::Circle(circle) => {
                    let (cx, cy) = match &circle.position {
                        GenericPositionOrAuto::Auto => (r.x0 + r.width() * 0.5, r.y0 + r.height() * 0.5),
                        GenericPositionOrAuto::Position(pos) => (
                            r.x0 + pos.horizontal.resolve(rw_css).px() as f64 * scale,
                            r.y0 + pos.vertical.resolve(rh_css).px() as f64 * scale,
                        ),
                    };
                    let dx_close = (cx - r.x0).abs().min((r.x1 - cx).abs());
                    let dy_close = (cy - r.y0).abs().min((r.y1 - cy).abs());
                    let dx_far = (cx - r.x0).abs().max((r.x1 - cx).abs());
                    let dy_far = (cy - r.y0).abs().max((r.y1 - cy).abs());
                    let rad = match &circle.radius {
                        ShapeRadius::Length(len) => len.0.resolve(diag_css).px() as f64 * scale,
                        ShapeRadius::ClosestSide => dx_close.min(dy_close),
                        ShapeRadius::FarthestSide => dx_far.max(dy_far),
                    }
                    .max(0.0);
                    Some(kurbo::Circle::new((cx, cy), rad).to_path(0.1))
                }
                BasicShape::Ellipse(ellipse) => {
                    let (cx, cy) = match &ellipse.position {
                        GenericPositionOrAuto::Auto => (r.x0 + r.width() * 0.5, r.y0 + r.height() * 0.5),
                        GenericPositionOrAuto::Position(pos) => (
                            r.x0 + pos.horizontal.resolve(rw_css).px() as f64 * scale,
                            r.y0 + pos.vertical.resolve(rh_css).px() as f64 * scale,
                        ),
                    };
                    let rx = match &ellipse.semiaxis_x {
                        ShapeRadius::Length(len) => len.0.resolve(rw_css).px() as f64 * scale,
                        ShapeRadius::ClosestSide => (cx - r.x0).abs().min((r.x1 - cx).abs()),
                        ShapeRadius::FarthestSide => (cx - r.x0).abs().max((r.x1 - cx).abs()),
                    }
                    .max(0.0);
                    let ry = match &ellipse.semiaxis_y {
                        ShapeRadius::Length(len) => len.0.resolve(rh_css).px() as f64 * scale,
                        ShapeRadius::ClosestSide => (cy - r.y0).abs().min((r.y1 - cy).abs()),
                        ShapeRadius::FarthestSide => (cy - r.y0).abs().max((r.y1 - cy).abs()),
                    }
                    .max(0.0);
                    Some(kurbo::Ellipse::new((cx, cy), (rx, ry), 0.0).to_path(0.1))
                }
                BasicShape::Polygon(poly) => {
                    if poly.coordinates.len() < 3 {
                        return None;
                    }
                    let mut path = BezPath::new();
                    for (idx, pt) in poly.coordinates.iter().enumerate() {
                        let px = r.x0 + pt.0.resolve(rw_css).px() as f64 * scale;
                        let py = r.y0 + pt.1.resolve(rh_css).px() as f64 * scale;
                        if idx == 0 {
                            path.move_to((px, py));
                        } else {
                            path.line_to((px, py));
                        }
                    }
                    path.close_path();
                    Some(path)
                }
                BasicShape::PathOrShape(_) => None,
            }
        }
    }
}

fn cached_mask_png(raw: &str) -> Option<std::sync::Arc<tiny_skia::Pixmap>> {
    use std::collections::HashMap;
    use std::hash::{Hash, Hasher};
    use std::sync::{Arc, Mutex, OnceLock};

    static CACHE: OnceLock<Mutex<HashMap<u64, Arc<tiny_skia::Pixmap>>>> = OnceLock::new();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    raw.hash(&mut hasher);
    let key = hasher.finish();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(pm) = guard.get(&key)
    {
        return Some(pm.clone());
    }
    let png_bytes = decode_png_data_url(raw)?;
    let pm = tiny_skia::Pixmap::decode_png(&png_bytes).ok()?;
    if pm.width() == 0 || pm.height() == 0 {
        return None;
    }
    let arc = Arc::new(pm);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 64 {
            guard.clear();
        }
        guard.insert(key, arc.clone());
    }
    Some(arc)
}

fn raster_to_premultiplied_pixmap(raster: &RasterImageData) -> Option<tiny_skia::Pixmap> {
    let w = raster.width;
    let h = raster.height;
    let pixel_count = (w as usize).checked_mul(h as usize)?;
    let byte_len = pixel_count.checked_mul(4)?;
    let bytes: &[u8] = raster.data.as_ref();
    if w == 0 || h == 0 || bytes.len() < byte_len {
        return None;
    }
    let mut pm = tiny_skia::Pixmap::new(w, h)?;
    let src = &bytes[..byte_len];
    let dst = pm.data_mut();
    let stride = (w as usize) * 4;
    if raster.is_premultiplied {
        if raster.flip_y {
            for y in 0..h as usize {
                let src_row = (h as usize - 1 - y) * stride;
                let dst_row = y * stride;
                dst[dst_row..dst_row + stride].copy_from_slice(&src[src_row..src_row + stride]);
            }
        } else {
            dst.copy_from_slice(src);
        }
    } else if raster.flip_y {
        for y in 0..h as usize {
            let src_row = &src[(h as usize - 1 - y) * stride..(h as usize - y) * stride];
            let dst_row = &mut dst[y * stride..(y + 1) * stride];
            for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                let a = s[3] as u16;
                if a == 255 {
                    d.copy_from_slice(s);
                } else if a == 0 {
                    d.fill(0);
                } else {
                    d[0] = ((s[0] as u16 * a + 127) / 255) as u8;
                    d[1] = ((s[1] as u16 * a + 127) / 255) as u8;
                    d[2] = ((s[2] as u16 * a + 127) / 255) as u8;
                    d[3] = a as u8;
                }
            }
        }
    } else {
        for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            let a = s[3] as u16;
            if a == 255 {
                d.copy_from_slice(s);
            } else if a == 0 {
                d.fill(0);
            } else {
                d[0] = ((s[0] as u16 * a + 127) / 255) as u8;
                d[1] = ((s[1] as u16 * a + 127) / 255) as u8;
                d[2] = ((s[2] as u16 * a + 127) / 255) as u8;
                d[3] = a as u8;
            }
        }
    }
    Some(pm)
}

/// Rasterize CSS `mask-image` (gradients, fetched remote raster/SVG URLs,
/// `data:image/svg+xml`, or `data:image/png` URLs) into a local pixmap respecting
/// `mask-mode`, `mask-origin`, `mask-clip`, `mask-size`, `mask-position-x/y`,
/// and `mask-repeat`.
///
/// Returns `(pixmap, x0, y0, is_luminance)`.
#[allow(clippy::too_many_arguments)]
fn rasterize_css_mask(
    styles: &ComputedValues,
    element: &ElementData,
    frame: &CssBox,
    transform: Affine,
    scale: f64,
    current_color: &style::color::AbsoluteColor,
    viewport_bounds: (i32, i32, i32, i32),
    clip_bounds: Option<(f64, f64, f64, f64)>,
) -> Option<(tiny_skia::Pixmap, i32, i32, bool)> {
    use style::properties::generated::longhands::{
        mask_clip::single_value::computed_value::T as MaskClip,
        mask_mode::single_value::computed_value::T as MaskMode,
        mask_origin::single_value::computed_value::T as MaskOrigin,
    };
    use style::values::generics::{
        background::BackgroundSize,
        image::GenericImage,
        length::GenericLengthPercentageOrAuto,
    };
    use style::values::specified::background::BackgroundRepeatKeyword;

    let svg_style = styles.get_svg();
    let first_mask = svg_style.mask_image.0.first()?;
    if matches!(first_mask, GenericImage::None) {
        return None;
    }

    let mask_mode = svg_style
        .mask_mode
        .0
        .first()
        .copied()
        .unwrap_or(MaskMode::MatchSource);
    let is_luminance = matches!(mask_mode, MaskMode::Luminance);

    let origin_rect = match svg_style
        .mask_origin
        .0
        .first()
        .copied()
        .unwrap_or(MaskOrigin::BorderBox)
    {
        MaskOrigin::PaddingBox => frame.padding_box,
        MaskOrigin::ContentBox => frame.content_box,
        _ => frame.border_box,
    };
    let clip_rect = match svg_style
        .mask_clip
        .0
        .first()
        .copied()
        .unwrap_or(MaskClip::BorderBox)
    {
        MaskClip::PaddingBox => frame.padding_box,
        MaskClip::ContentBox => frame.content_box,
        _ => frame.border_box,
    };

    let b = clip_rect;
    let corners = [
        transform * Point::new(b.x0, b.y0),
        transform * Point::new(b.x1, b.y0),
        transform * Point::new(b.x0, b.y1),
        transform * Point::new(b.x1, b.y1),
    ];
    let mut x0 = corners.iter().map(|p| p.x).fold(f64::INFINITY, f64::min).floor() as i32;
    let mut y0 = corners.iter().map(|p| p.y).fold(f64::INFINITY, f64::min).floor() as i32;
    let mut x1 = corners.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max).ceil() as i32;
    let mut y1 = corners.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max).ceil() as i32;
    x0 = x0.max(viewport_bounds.0);
    y0 = y0.max(viewport_bounds.1);
    x1 = x1.min(viewport_bounds.2);
    y1 = y1.min(viewport_bounds.3);
    if let Some((cx0, cy0, cx1, cy1)) = clip_bounds {
        x0 = x0.max(cx0.floor() as i32);
        y0 = y0.max(cy0.floor() as i32);
        x1 = x1.min(cx1.ceil() as i32);
        y1 = y1.min(cy1.ceil() as i32);
    }
    let w = (x1 - x0).clamp(0, 4096) as u32;
    let h = (y1 - y0).clamp(0, 4096) as u32;
    if w == 0 || h == 0 {
        return None;
    }

    let inv_scale = if scale > 0.0 { 1.0 / scale } else { 1.0 };
    let resolve_mask_tile = |nat_w: f64, nat_h: f64| -> (f64, f64, f64, f64) {
        let ow = origin_rect.width();
        let oh = origin_rect.height();
        let size = svg_style
            .mask_size
            .0
            .first()
            .cloned()
            .unwrap_or_else(style::values::computed::BackgroundSize::auto);
        let (tw, th) = match size {
            BackgroundSize::Cover => {
                if nat_w > 0.0 && nat_h > 0.0 {
                    let s = (ow / nat_w).max(oh / nat_h);
                    (nat_w * s, nat_h * s)
                } else {
                    (ow, oh)
                }
            }
            BackgroundSize::Contain => {
                if nat_w > 0.0 && nat_h > 0.0 {
                    let s = (ow / nat_w).min(oh / nat_h);
                    (nat_w * s, nat_h * s)
                } else {
                    (ow, oh)
                }
            }
            BackgroundSize::ExplicitSize { width, height } => {
                let ow_css = CSSPixelLength::new((ow * inv_scale) as f32);
                let oh_css = CSSPixelLength::new((oh * inv_scale) as f32);
                match (&width, &height) {
                    (GenericLengthPercentageOrAuto::Auto, GenericLengthPercentageOrAuto::Auto) => {
                        (nat_w, nat_h)
                    }
                    (GenericLengthPercentageOrAuto::LengthPercentage(lw), GenericLengthPercentageOrAuto::Auto) => {
                        let tw = lw.0.resolve(ow_css).px() as f64 * scale;
                        let th = if nat_w > 0.0 { tw * (nat_h / nat_w) } else { nat_h };
                        (tw, th)
                    }
                    (GenericLengthPercentageOrAuto::Auto, GenericLengthPercentageOrAuto::LengthPercentage(lh)) => {
                        let th = lh.0.resolve(oh_css).px() as f64 * scale;
                        let tw = if nat_h > 0.0 { th * (nat_w / nat_h) } else { nat_w };
                        (tw, th)
                    }
                    (
                        GenericLengthPercentageOrAuto::LengthPercentage(lw),
                        GenericLengthPercentageOrAuto::LengthPercentage(lh),
                    ) => (
                        lw.0.resolve(ow_css).px() as f64 * scale,
                        lh.0.resolve(oh_css).px() as f64 * scale,
                    ),
                }
            }
        };
        let pos_x = svg_style.mask_position_x.0.first().map_or(0.0, |px| {
            let avail = CSSPixelLength::new(((ow - tw) * inv_scale) as f32);
            px.resolve(avail).px() as f64 * scale
        });
        let pos_y = svg_style.mask_position_y.0.first().map_or(0.0, |py| {
            let avail = CSSPixelLength::new(((oh - th) * inv_scale) as f32);
            py.resolve(avail).px() as f64 * scale
        });
        (origin_rect.x0 + pos_x, origin_rect.y0 + pos_y, tw, th)
    };

    let repeat = svg_style
        .mask_repeat
        .0
        .first()
        .cloned()
        .unwrap_or_else(style::values::computed::BackgroundRepeat::repeat);

    let mut painter = crate::tinyskia::TinySkiaPainter::new(w, h);
    let local_tf = Affine::translate((-x0 as f64, -y0 as f64)) * transform;
    painter.push_clip_layer(local_tf, &clip_rect);

    let painted = match first_mask {
        GenericImage::Gradient(grad) => {
            let (tx, ty, tw, th) = resolve_mask_tile(origin_rect.width(), origin_rect.height());
            if tw <= 0.0 || th <= 0.0 {
                false
            } else {
                let tile_rect = Rect::from_origin_size((tx, ty), (tw, th));
                let draw_tile = |p: &mut crate::tinyskia::TinySkiaPainter, ox: f64, oy: f64| {
                    let r = Rect::from_origin_size((ox, oy), (tw, th));
                    let (peniko_grad, grad_tf) =
                        crate::gradient::to_peniko_gradient(grad, r, r, scale, current_color);
                    p.fill(Fill::NonZero, local_tf, &peniko_grad, grad_tf, &r);
                };
                if matches!(repeat.0, BackgroundRepeatKeyword::NoRepeat)
                    && matches!(repeat.1, BackgroundRepeatKeyword::NoRepeat)
                {
                    draw_tile(&mut painter, tile_rect.x0, tile_rect.y0);
                } else {
                    let x_start = if matches!(repeat.0, BackgroundRepeatKeyword::NoRepeat) {
                        tx
                    } else {
                        tx - ((tx - b.x0) / tw).ceil().max(0.0) * tw
                    };
                    let x_end = if matches!(repeat.0, BackgroundRepeatKeyword::NoRepeat) {
                        tx + tw
                    } else {
                        b.x1
                    };
                    let y_start = if matches!(repeat.1, BackgroundRepeatKeyword::NoRepeat) {
                        ty
                    } else {
                        ty - ((ty - b.y0) / th).ceil().max(0.0) * th
                    };
                    let y_end = if matches!(repeat.1, BackgroundRepeatKeyword::NoRepeat) {
                        ty + th
                    } else {
                        b.y1
                    };
                    let mut cy = y_start;
                    let mut rows_drawn = 0;
                    while cy < y_end - 1e-3 && rows_drawn < 256 {
                        rows_drawn += 1;
                        let mut cx = x_start;
                        let mut cols_drawn = 0;
                        while cx < x_end - 1e-3 && cols_drawn < 256 {
                            cols_drawn += 1;
                            draw_tile(&mut painter, cx, cy);
                            cx += tw;
                        }
                        cy += th;
                    }
                }
                true
            }
        }
        GenericImage::Url(style::values::computed::url::ComputedUrl::Valid(url)) => {
            let draw_pixmap_tiles = |painter: &mut crate::tinyskia::TinySkiaPainter,
                                     pm: tiny_skia::PixmapRef<'_>|
             -> bool {
                let nat_w = pm.width() as f64 * scale;
                let nat_h = pm.height() as f64 * scale;
                let (tx, ty, tw, th) = resolve_mask_tile(nat_w, nat_h);
                if tw <= 0.0 || th <= 0.0 {
                    return false;
                }
                let sx = tw / pm.width() as f64;
                let sy = th / pm.height() as f64;
                let draw_pm = |p: &mut crate::tinyskia::TinySkiaPainter, ox: f64, oy: f64| {
                    let tf = local_tf
                        .pre_translate(Vec2::new(ox, oy))
                        .pre_scale_non_uniform(sx, sy);
                    let c = tf.as_coeffs();
                    let ts_tf = tiny_skia::Transform::from_row(
                        c[0] as f32,
                        c[1] as f32,
                        c[2] as f32,
                        c[3] as f32,
                        c[4] as f32,
                        c[5] as f32,
                    );
                    let paint = tiny_skia::PixmapPaint {
                        opacity: 1.0,
                        blend_mode: tiny_skia::BlendMode::SourceOver,
                        quality: tiny_skia::FilterQuality::Bilinear,
                    };
                    p.draw_pixmap_clipped(pm, &paint, ts_tf);
                };
                let x_start = if matches!(repeat.0, BackgroundRepeatKeyword::NoRepeat) {
                    tx
                } else {
                    tx - ((tx - b.x0) / tw).ceil().max(0.0) * tw
                };
                let x_end = if matches!(repeat.0, BackgroundRepeatKeyword::NoRepeat) {
                    tx + tw
                } else {
                    b.x1
                };
                let y_start = if matches!(repeat.1, BackgroundRepeatKeyword::NoRepeat) {
                    ty
                } else {
                    ty - ((ty - b.y0) / th).ceil().max(0.0) * th
                };
                let y_end = if matches!(repeat.1, BackgroundRepeatKeyword::NoRepeat) {
                    ty + th
                } else {
                    b.y1
                };
                let mut cy = y_start;
                let mut rows_drawn = 0;
                while cy < y_end - 1e-3 && rows_drawn < 256 {
                    rows_drawn += 1;
                    let mut cx = x_start;
                    let mut cols_drawn = 0;
                    while cx < x_end - 1e-3 && cols_drawn < 256 {
                        cols_drawn += 1;
                        draw_pm(painter, cx, cy);
                        cx += tw;
                    }
                    cy += th;
                }
                true
            };
            #[cfg(feature = "svg")]
            let draw_svg_tiles = |painter: &mut crate::tinyskia::TinySkiaPainter,
                                  svg: &usvg::Tree|
             -> bool {
                let sz = svg.size();
                if sz.width() <= 0.0 || sz.height() <= 0.0 {
                    return false;
                }
                let nat_w = sz.width() as f64 * scale;
                let nat_h = sz.height() as f64 * scale;
                let (tx, ty, tw, th) = resolve_mask_tile(nat_w, nat_h);
                if tw <= 0.0 || th <= 0.0 {
                    return false;
                }
                let sx = tw / sz.width() as f64;
                let sy = th / sz.height() as f64;
                let x_start = if matches!(repeat.0, BackgroundRepeatKeyword::NoRepeat) {
                    tx
                } else {
                    tx - ((tx - b.x0) / tw).ceil().max(0.0) * tw
                };
                let x_end = if matches!(repeat.0, BackgroundRepeatKeyword::NoRepeat) {
                    tx + tw
                } else {
                    b.x1
                };
                let y_start = if matches!(repeat.1, BackgroundRepeatKeyword::NoRepeat) {
                    ty
                } else {
                    ty - ((ty - b.y0) / th).ceil().max(0.0) * th
                };
                let y_end = if matches!(repeat.1, BackgroundRepeatKeyword::NoRepeat) {
                    ty + th
                } else {
                    b.y1
                };
                let mut cy = y_start;
                let mut rows_drawn = 0;
                while cy < y_end - 1e-3 && rows_drawn < 256 {
                    rows_drawn += 1;
                    let mut cx = x_start;
                    let mut cols_drawn = 0;
                    while cx < x_end - 1e-3 && cols_drawn < 256 {
                        cols_drawn += 1;
                        let svg_tf = local_tf
                            .pre_translate(Vec2::new(cx, cy))
                            .pre_scale_non_uniform(sx, sy);
                        anyrender_svg::render_svg_tree(painter, svg, svg_tf);
                        cx += tw;
                    }
                    cy += th;
                }
                true
            };

            let raw = url.as_str();
            // 1. Fetched remote `mask-image: url(...)` (SVG or raster) stored on the element.
            if let Some(Some(mask_entry)) = element.mask_images.first() {
                if mask_entry.status == zipp_dom::node::Status::Ok {
                    match &mask_entry.image {
                        zipp_dom::node::ImageData::Raster(raster) => {
                            if let Some(pm) = raster_to_premultiplied_pixmap(raster) {
                                draw_pixmap_tiles(&mut painter, pm.as_ref())
                            } else {
                                true
                            }
                        }
                        #[cfg(feature = "svg")]
                        zipp_dom::node::ImageData::Svg(svg) => draw_svg_tiles(&mut painter, svg),
                        zipp_dom::node::ImageData::None => true,
                    }
                } else {
                    // CSS Masking Level 1 §7.2: while loading or on fetch error, treat the
                    // mask layer as transparent black rather than painting an unmasked box.
                    true
                }
            } else if let Some(pm) = cached_mask_png(raw) {
                draw_pixmap_tiles(&mut painter, (*pm).as_ref())
            } else {
                #[cfg(feature = "svg")]
                {
                    if let Some(svg_bytes) = decode_svg_data_url(raw)
                        && let Ok(svg) = zipp_dom::util::parse_svg_cached(&svg_bytes)
                    {
                        draw_svg_tiles(&mut painter, &svg)
                    } else {
                        false
                    }
                }
                #[cfg(not(feature = "svg"))]
                {
                    false
                }
            }
        }
        _ => false,
    };

    painter.pop_layer();
    if painted {
        Some((painter.pixmap, x0, y0, is_luminance))
    } else {
        None
    }
}

fn decode_base64_payload(payload: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in payload.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        buf = (buf << 6) | val as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    out
}

fn decode_png_data_url(url: &str) -> Option<Vec<u8>> {
    let rest = url
        .strip_prefix("data:image/png")
        .or_else(|| url.strip_prefix("DATA:IMAGE/PNG"))?;
    let (meta, payload) = rest.split_once(',')?;
    if meta.contains(";base64") {
        Some(decode_base64_payload(payload))
    } else {
        None
    }
}

#[cfg(feature = "svg")]
fn decode_svg_data_url(url: &str) -> Option<Vec<u8>> {
    let rest = url
        .strip_prefix("data:image/svg+xml")
        .or_else(|| url.strip_prefix("DATA:IMAGE/SVG+XML"))?;
    let (meta, payload) = rest.split_once(',')?;
    if meta.contains(";base64") {
        Some(decode_base64_payload(payload))
    } else {
        // Percent-decoded UTF-8 SVG payload.
        let bytes = payload.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                let hex = |c: u8| -> Option<u8> {
                    match c {
                        b'0'..=b'9' => Some(c - b'0'),
                        b'a'..=b'f' => Some(c - b'a' + 10),
                        b'A'..=b'F' => Some(c - b'A' + 10),
                        _ => None,
                    }
                };
                if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        }
        Some(out)
    }
}
