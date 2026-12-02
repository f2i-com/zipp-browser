//! Enable the dom to lay itself out using taffy
//!
//! In servo, style and layout happen together during traversal
//! However, in Zipp, we do a style pass then a layout pass.
//! This is slower, yes, but happens fast enough that it's not a huge issue.

use crate::node::{ImageData, NodeData, SpecialElementData};
use crate::{document::BaseDocument, node::Node};
use markup5ever::local_name;
use std::cell::Ref;
use std::sync::Arc;
use style::Atom;
use style::values::computed::CSSPixelLength;
use style::values::computed::length_percentage::CalcLengthPercentage;
use taffy::{
    BlockContext, CollapsibleMarginSet, FlexDirection, LayoutPartialTree, NodeId, ResolveOrZero,
    RoundTree, Style, TraversePartialTree, TraverseTree, compute_block_layout,
    compute_cached_layout, compute_flexbox_layout, compute_grid_layout, compute_leaf_layout,
    prelude::*,
};

pub(crate) mod construct;
pub(crate) mod damage;
pub(crate) mod inline;
pub(crate) mod list;
pub(crate) mod replaced;
pub(crate) mod table;

use self::replaced::{ReplacedContext, replaced_measure_function};
use self::table::TableTreeWrapper;

pub(crate) fn resolve_calc_value(calc_ptr: *const (), parent_size: f32) -> f32 {
    let calc = unsafe { &*(calc_ptr as *const CalcLengthPercentage) };
    let result = calc.resolve(CSSPixelLength::new(parent_size));
    result.px()
}

impl BaseDocument {
    #[inline]
    fn node_from_id(&self, node_id: taffy::prelude::NodeId) -> &Node {
        &self.nodes[node_id.into()]
    }
    #[inline]
    fn node_from_id_mut(&mut self, node_id: taffy::prelude::NodeId) -> &mut Node {
        &mut self.nodes[node_id.into()]
    }
}

impl BaseDocument {
    fn compute_child_layout_internal(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> taffy::tree::LayoutOutput {
        // Compute `in_block_container` lazily only for replaced elements (iframe/img/video/canvas/svg)
        // and `font_styles` lazily only for `<textarea>` / `<input>` instead of every DOM node.
        let id: usize = node_id.into();
        let needs_in_block_container = match &self.nodes[id].data {
            NodeData::Element(el) | NodeData::AnonymousBlock(el) => matches!(
                el.name.local.as_ref(),
                "iframe" | "img" | "video" | "canvas" | "svg"
            ),
            _ => false,
        };
        let in_block_container = needs_in_block_container
            && self.nodes[id]
                .layout_parent
                .get()
                .and_then(|parent| self.nodes.get(parent))
                .is_some_and(|parent| parent.style.display == Display::Block);

        let node = &mut self.nodes[id];

        let needs_font_styles = match &node.data {
            NodeData::Element(el) | NodeData::AnonymousBlock(el) => {
                matches!(el.name.local.as_ref(), "textarea" | "input")
            }
            _ => false,
        };
        let font_styles = if needs_font_styles {
            node.primary_styles().map(|style| {
                use style::values::computed::font::LineHeight;

                let font_size = style.clone_font_size().used_size().px();
                let line_height = match style.clone_line_height() {
                    LineHeight::Normal => font_size * 1.2,
                    LineHeight::Number(num) => font_size * num.0,
                    LineHeight::Length(value) => value.0.px(),
                };

                (font_size, line_height)
            })
        } else {
            None
        };
        let font_size = font_styles.map(|s| s.0);
        let resolved_line_height = font_styles.map(|s| s.1);

        match &mut node.data {
            NodeData::Text(data) => {
                // With the new "inline context" architecture all text nodes should be wrapped in an "inline layout context"
                // and should therefore never be measured individually.
                #[cfg(feature = "tracing")]
                tracing::error!(
                    node_id = usize::from(node_id),
                    data = ?data,
                    "Tried to lay out text node individually",
                );

                #[cfg(not(feature = "tracing"))]
                let _ = data;

                taffy::LayoutOutput::HIDDEN
            }
            NodeData::Element(element_data) | NodeData::AnonymousBlock(element_data) => {
                // TODO: deduplicate with single-line text input
                if *element_data.name.local == *"textarea" {
                    let rows = element_data
                        .attr(local_name!("rows"))
                        .and_then(|val| val.trim().parse::<f32>().ok())
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .unwrap_or(2.0);

                    let cols = element_data
                        .attr(local_name!("cols"))
                        .and_then(|val| val.trim().parse::<f32>().ok())
                        .filter(|v| v.is_finite() && *v > 0.0);

                    let output = compute_leaf_layout(
                        inputs,
                        &node.style,
                        resolve_calc_value,
                        |_known_size, _available_space| taffy::Size {
                            width: cols
                                .map(|cols| cols * font_size.unwrap_or(16.0) * 0.6)
                                .unwrap_or(300.0),
                            height: resolved_line_height.unwrap_or(16.0) * rows,
                        },
                    );
                    // Soft-wrap multiline `<textarea>` text to the resolved content-box width
                    // so long lines wrap like Chrome/Firefox instead of extending infinitely.
                    if inputs.run_mode == taffy::RunMode::PerformLayout {
                        let pad = node
                            .style
                            .padding
                            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
                        let bdr = node
                            .style
                            .border
                            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
                        let content_w = (output.size.width - pad.left - pad.right - bdr.left - bdr.right).max(0.0);
                        let scale = self.viewport.scale_f64() as f32;
                        if content_w > 1.0 {
                            let target_w = content_w * scale;
                            if let Some(ti) = element_data.text_input_data_mut()
                                && ti.cached_wrap_width != Some(target_w)
                            {
                                ti.cached_wrap_width = Some(target_w);
                                ti.editor.set_width(Some(target_w));
                                ti.editor.refresh_layout(
                                    &mut self.font_ctx.lock().unwrap(),
                                    &mut self.layout_ctx,
                                );
                                if let Some(ph) = ti.placeholder.as_mut() {
                                    ph.set_width(Some(target_w));
                                    ph.refresh_layout(
                                        &mut self.font_ctx.lock().unwrap(),
                                        &mut self.layout_ctx,
                                    );
                                }
                            }
                        }
                    }
                    return output;
                }

                if *element_data.name.local == *"progress" {
                    return compute_leaf_layout(
                        inputs,
                        &node.style,
                        resolve_calc_value,
                        |_known_size, _available_space| taffy::Size {
                            width: 160.0,
                            height: 14.0,
                        },
                    );
                }

                if *element_data.name.local == *"meter" {
                    return compute_leaf_layout(
                        inputs,
                        &node.style,
                        resolve_calc_value,
                        |_known_size, _available_space| taffy::Size {
                            width: 80.0,
                            height: 14.0,
                        },
                    );
                }

                if *element_data.name.local == *"input" {
                    match element_data.attr(local_name!("type")).map(|s| s.to_ascii_lowercase()).as_deref() {
                        // if the input type is hidden, hide it
                        Some("hidden") => {
                            node.style.display = Display::None;
                            return taffy::LayoutOutput::HIDDEN;
                        }
                        Some("checkbox") | Some("radio") => {
                            return compute_leaf_layout(
                                inputs,
                                &node.style,
                                resolve_calc_value,
                                |_known_size, _available_space| {
                                    let width = node.style.size.width.resolve_or_zero(
                                        inputs.parent_size.width,
                                        resolve_calc_value,
                                    );
                                    let height = node.style.size.height.resolve_or_zero(
                                        inputs.parent_size.height,
                                        resolve_calc_value,
                                    );
                                    let min_size = width.min(height).max(13.0);
                                    taffy::Size {
                                        width: min_size,
                                        height: min_size,
                                    }
                                },
                            );
                        }
                        Some("range") => {
                            return compute_leaf_layout(
                                inputs,
                                &node.style,
                                resolve_calc_value,
                                |_known_size, _available_space| taffy::Size {
                                    width: 129.0,
                                    height: 16.0,
                                },
                            );
                        }
                        Some("color") => {
                            return compute_leaf_layout(
                                inputs,
                                &node.style,
                                resolve_calc_value,
                                |_known_size, _available_space| taffy::Size {
                                    width: 44.0,
                                    height: 23.0,
                                },
                            );
                        }
                        None
                        | Some(
                            "text" | "password" | "email" | "tel" | "url" | "search" | "number"
                            | "date" | "time" | "datetime-local" | "month" | "week",
                        ) => {
                            let size_chars = element_data
                                .attr(local_name!("size"))
                                .and_then(|v| v.trim().parse::<f32>().ok())
                                .filter(|v| v.is_finite() && *v > 0.0);
                            let intrinsic_w = size_chars
                                .map(|c| (c * font_size.unwrap_or(16.0) * 0.6).max(20.0))
                                .unwrap_or(200.0);
                            return compute_leaf_layout(
                                inputs,
                                &node.style,
                                resolve_calc_value,
                                |_known_size, _available_space| taffy::Size {
                                    width: match inputs.available_space.width {
                                        AvailableSpace::Definite(limit) => limit.min(intrinsic_w),
                                        AvailableSpace::MinContent => 0.0,
                                        AvailableSpace::MaxContent => intrinsic_w,
                                    },
                                    height: resolved_line_height.unwrap_or(16.0),
                                },
                            );
                        }
                        _ => {}
                    }
                }

                if *element_data.name.local == *"iframe" {
                    // CSS 2.2 §10.3.2 & §10.6.2: iframes are replaced elements with no
                    // intrinsic aspect ratio and a 300x150 fallback concrete size when
                    // neither CSS nor HTML `width`/`height` attributes specify a dimension.
                    let parse_attr = |name| {
                        element_data.attr(name).and_then(|val| {
                            val.trim()
                                .trim_end_matches("px")
                                .parse::<f32>()
                                .ok()
                                .filter(|v| v.is_finite() && *v >= 0.0)
                        })
                    };
                    let fallback = taffy::Size {
                        width: parse_attr(local_name!("width")).unwrap_or(300.0),
                        height: parse_attr(local_name!("height")).unwrap_or(150.0),
                    };
                    let known_dimensions = if in_block_container && node.style.size.width.is_auto() {
                        taffy::Size { width: None, ..inputs.known_dimensions }
                    } else {
                        inputs.known_dimensions
                    };
                    let leaf_inputs = taffy::LayoutInput { known_dimensions, ..inputs };
                    return compute_leaf_layout(
                        leaf_inputs,
                        &node.style,
                        resolve_calc_value,
                        |_known_size, _available_space| fallback,
                    );
                }

                if *element_data.name.local == *"img"
                    || *element_data.name.local == *"video"
                    || *element_data.name.local == *"canvas"
                    || (cfg!(feature = "svg") && *element_data.name.local == *"svg")
                {
                    // Get width and height attributes on image element.
                    // Per HTML Standard §2.3.4.3 (dimension values), attributes
                    // such as `width="24px"` or `height="24"` resolve to 24px
                    // (while percentage strings are ignored here).
                    let parse_dim_px = |name| {
                        element_data.attr(name).and_then(|val| {
                            let s = val.trim();
                            if s.ends_with('%') {
                                return None;
                            }
                            let num = s
                                .strip_suffix("px")
                                .or_else(|| s.strip_suffix("PX"))
                                .or_else(|| s.strip_suffix("Px"))
                                .unwrap_or(s)
                                .trim();
                            num.parse::<f32>()
                                .ok()
                                .filter(|v| v.is_finite() && *v >= 0.0)
                        })
                    };
                    let attr_size = taffy::Size {
                        width: parse_dim_px(local_name!("width")),
                        height: parse_dim_px(local_name!("height")),
                    };

                    // Get image's native sizespecial_data
                    let inherent_size = match &element_data.special_data {
                        SpecialElementData::Image(image_data) => match &**image_data {
                            ImageData::Raster(image) => taffy::Size {
                                width: image.width as f32,
                                height: image.height as f32,
                            },
                            #[cfg(feature = "svg")]
                            ImageData::Svg(svg) => {
                                let size = svg.size();
                                taffy::Size {
                                    width: size.width(),
                                    height: size.height(),
                                }
                            }
                            ImageData::None => taffy::Size::ZERO,
                        },
                        _ => taffy::Size::ZERO,
                    };

                    // A started video is as big as its frames, once they are
                    // known; until then, its poster's size.
                    let inherent_size = match element_data
                        .media
                        .as_ref()
                        .and_then(|media| media.0.status().video_size)
                    {
                        Some((width, height)) => taffy::Size {
                            width: width as f32,
                            height: height as f32,
                        },
                        None => inherent_size,
                    };

                    let replaced_context = ReplacedContext {
                        inherent_size,
                        attr_size,
                    };

                    // CSS 2.2 §10.3.4: a block-level replaced element with
                    // `width:auto` takes its intrinsic width; it does not
                    // stretch like a block box. Taffy hands a block container's
                    // children the stretched width as a known size, so an
                    // `<img style="display:block">` -- every image under the
                    // common `img{display:block;max-width:100%}` reset -- came
                    // out as wide as its container. Treat that width as the
                    // space available instead (it still caps the image); auto
                    // margins then centre the narrower box as usual.
                    let known_dimensions = if in_block_container && node.style.size.width.is_auto() {
                        taffy::Size { width: None, ..inputs.known_dimensions }
                    } else {
                        inputs.known_dimensions
                    };
                    let computed = replaced_measure_function(
                        known_dimensions,
                        inputs.parent_size,
                        inputs.available_space,
                        &replaced_context,
                        &node.style,
                        false,
                    );

                    return taffy::LayoutOutput {
                        size: computed,
                        content_size: computed,
                        first_baselines: taffy::Point::NONE,
                        top_margin: CollapsibleMarginSet::ZERO,
                        bottom_margin: CollapsibleMarginSet::ZERO,
                        margins_can_collapse_through: false,
                    };
                }

                if node.flags.is_table_root() {
                    let SpecialElementData::TableRoot(context) = &self.nodes[node_id.into()]
                        .data
                        .downcast_element()
                        .unwrap()
                        .special_data
                    else {
                        panic!("Node marked as table root but doesn't have TableContext");
                    };
                    let context = Arc::clone(context);

                    let mut table_wrapper = TableTreeWrapper {
                        doc: self,
                        ctx: context,
                    };
                    let mut output = compute_grid_layout(&mut table_wrapper, node_id, inputs);

                    // HACK: Cap content size at node size to prevent scrolling
                    output.content_size.width = output.content_size.width.min(output.size.width);
                    output.content_size.height = output.content_size.height.min(output.size.height);

                    return output;
                }

                if node.flags.is_inline_root() {
                    return self.compute_inline_layout(usize::from(node_id), inputs, block_ctx);
                }

                // A `display:table` with no rows or cells is laid out as a block
                // (see `table::has_table_parts`), but it is still as wide as its
                // content -- its caption excluded, which spans the table without
                // sizing it -- rather than as wide as its container. Settle that
                // width first so the caption wraps to it, as in a real table.
                let partless_table = node.display_constructed_as.inside()
                    == style::values::specified::box_::DisplayInside::Table
                    && !node.flags.is_table_root();
                if partless_table && node.style.display == Display::Block && inputs.known_dimensions.width.is_none() {
                    let width = self.partless_table_width(node_id, &inputs);
                    let inputs = taffy::LayoutInput {
                        known_dimensions: taffy::Size { width: Some(width), ..inputs.known_dimensions },
                        ..inputs
                    };
                    return compute_block_layout(self, node_id, inputs, block_ctx);
                }

                // The default CSS file will set
                match node.style.display {
                    Display::Block => compute_block_layout(self, node_id, inputs, block_ctx),
                    Display::Flex => compute_flexbox_layout(self, node_id, inputs),
                    Display::Grid => compute_grid_layout(self, node_id, inputs),
                    Display::None => taffy::LayoutOutput::HIDDEN,
                }
            }
            NodeData::Document => compute_block_layout(self, node_id, inputs, None),

            _ => taffy::LayoutOutput::HIDDEN,
        }
    }
}

impl BaseDocument {
    /// The border-box width of a partless table: its widest non-caption child at
    /// max-content, plus its own padding and border, clamped by its min/max width
    /// and never wider than the space available.
    fn partless_table_width(&mut self, node_id: NodeId, inputs: &taffy::LayoutInput) -> f32 {
        use style::values::specified::box_::DisplayOutside;
        use taffy::MaybeResolve as _;

        let children: Vec<usize> = self.nodes[node_id.into()]
            .layout_children
            .borrow()
            .clone()
            .unwrap_or_default();
        let mut content: f32 = 0.0;
        for child in children {
            if self.nodes[child].display_constructed_as.outside() == DisplayOutside::TableCaption {
                continue;
            }
            let margin = self.nodes[child]
                .style
                .margin
                .resolve_or_zero(inputs.parent_size.width, resolve_calc_value)
                .horizontal_axis_sum();
            let measured = self.compute_child_layout(
                NodeId::from(child),
                taffy::LayoutInput {
                    run_mode: taffy::RunMode::ComputeSize,
                    sizing_mode: taffy::SizingMode::InherentSize,
                    axis: taffy::RequestedAxis::Horizontal,
                    known_dimensions: taffy::Size::NONE,
                    parent_size: taffy::Size::NONE,
                    available_space: taffy::Size::MAX_CONTENT,
                    vertical_margins_are_collapsible: taffy::Line::FALSE,
                },
            );
            content = content.max(measured.size.width + margin);
        }

        let style = &self.nodes[node_id.into()].style;
        let parent_width = inputs.parent_size.width;
        let padding_border = (style.padding.resolve_or_zero(parent_width, resolve_calc_value)
            + style.border.resolve_or_zero(parent_width, resolve_calc_value))
        .horizontal_axis_sum();
        let mut width = content + padding_border;
        if let Some(max) = style.max_size.width.maybe_resolve(parent_width, resolve_calc_value) {
            width = width.min(max);
        }
        if let Some(min) = style.min_size.width.maybe_resolve(parent_width, resolve_calc_value) {
            width = width.max(min);
        }
        if let AvailableSpace::Definite(available) = inputs.available_space.width {
            width = width.min(available);
        }
        width
    }
}

impl TraversePartialTree for BaseDocument {
    type ChildIter<'a> = RefCellChildIter<'a>;

    #[inline]
    fn child_ids(&self, node_id: NodeId) -> Self::ChildIter<'_> {
        let layout_children = self.node_from_id(node_id).layout_children.borrow(); //.unwrap().as_ref();
        RefCellChildIter::new(Ref::map(layout_children, |children| {
            children.as_ref().map(|c| c.as_slice()).unwrap_or(&[])
        }))
    }

    #[inline]
    fn child_count(&self, node_id: NodeId) -> usize {
        self.node_from_id(node_id)
            .layout_children
            .borrow()
            .as_ref()
            .map(|c| c.len())
            .unwrap_or(0)
    }

    #[inline]
    fn get_child_id(&self, node_id: NodeId, index: usize) -> NodeId {
        NodeId::from(
            self.node_from_id(node_id)
                .layout_children
                .borrow()
                .as_ref()
                .unwrap()[index],
        )
    }
}
impl TraverseTree for BaseDocument {}

impl LayoutPartialTree for BaseDocument {
    type CoreContainerStyle<'a>
        = &'a taffy::Style<Atom>
    where
        Self: 'a;

    type CustomIdent = Atom;

    #[inline]
    fn get_core_container_style(&self, node_id: NodeId) -> &Style<Atom> {
        &self.node_from_id(node_id).style
    }

    #[inline]
    fn set_unrounded_layout(&mut self, node_id: NodeId, layout: &Layout) {
        self.node_from_id_mut(node_id).unrounded_layout = *layout;
    }

    #[inline]
    fn resolve_calc_value(&self, calc_ptr: *const (), parent_size: f32) -> f32 {
        resolve_calc_value(calc_ptr, parent_size)
    }

    #[inline(always)]
    fn compute_child_layout(
        &mut self,
        node_id: NodeId,
        inputs: taffy::LayoutInput,
    ) -> taffy::LayoutOutput {
        compute_cached_layout(self, node_id, inputs, |tree, node_id, inputs| {
            tree.compute_child_layout_internal(node_id, inputs, None)
        })
    }
}

// A cached final layout is only good while the node's children still hold the
// layouts that pass gave them, because a cache hit returns without visiting them.
// Taffy's block layout breaks that: *measuring* a block (`RunMode::ComputeSize`)
// lays out and commits its children too. So a block given its final layout at
// one width, then measured at another -- an ancestor sizing itself, e.g. a
// column flex `<body>` working out its items -- had its children left at the
// measured width, and its next final layout at the first width hit the cache
// and never put them back. On rust-lang.org every paragraph in a three-column
// row ran on at max-content width, one line across all three columns.
//
// So an uncached measurement marks the node's final layout stale, and a stale
// final layout is recomputed rather than served from the cache.
impl taffy::CacheTree for BaseDocument {
    #[inline]
    fn cache_get(
        &self,
        node_id: NodeId,
        inputs: &taffy::LayoutInput,
    ) -> Option<taffy::LayoutOutput> {
        let node = self.node_from_id(node_id);
        if inputs.run_mode == taffy::RunMode::PerformLayout && node.final_layout_stale {
            return None;
        }
        node.cache.get(inputs)
    }

    #[inline]
    fn cache_store(
        &mut self,
        node_id: NodeId,
        inputs: &taffy::LayoutInput,
        layout_output: taffy::LayoutOutput,
    ) {
        let node = self.node_from_id_mut(node_id);
        // Only non-inline-root block containers with children mutate child layouts
        // during `RunMode::ComputeSize`; leaves, inline roots, flex, and grid items
        // remain cache-valid across measure -> final layout.
        if inputs.run_mode == taffy::RunMode::ComputeSize {
            if node.style.display == taffy::Display::Block
                && !node.flags.is_inline_root()
                && !node.layout_children.borrow().as_ref().is_none_or(Vec::is_empty)
            {
                node.final_layout_stale = true;
            }
        } else {
            node.final_layout_stale = false;
        }
        node
            .cache
            .store(inputs, layout_output);
    }

    #[inline]
    fn cache_clear(&mut self, node_id: NodeId) {
        self.node_from_id_mut(node_id).cache.clear();
    }
}

impl taffy::LayoutBlockContainer for BaseDocument {
    type BlockContainerStyle<'a>
        = &'a Style<Atom>
    where
        Self: 'a;

    type BlockItemStyle<'a>
        = &'a Style<Atom>
    where
        Self: 'a;

    #[inline]
    fn get_block_container_style(&self, node_id: NodeId) -> Self::BlockContainerStyle<'_> {
        self.get_core_container_style(node_id)
    }

    #[inline]
    fn get_block_child_style(&self, child_node_id: NodeId) -> Self::BlockItemStyle<'_> {
        self.get_core_container_style(child_node_id)
    }

    #[inline(always)]
    fn compute_block_child_layout(
        &mut self,
        node_id: NodeId,
        inputs: taffy::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> taffy::LayoutOutput {
        compute_cached_layout(self, node_id, inputs, |tree, node_id, inputs| {
            tree.compute_child_layout_internal(node_id, inputs, block_ctx)
        })
    }
}

impl taffy::LayoutFlexboxContainer for BaseDocument {
    type FlexboxContainerStyle<'a>
        = &'a Style<Atom>
    where
        Self: 'a;

    type FlexboxItemStyle<'a>
        = &'a Style<Atom>
    where
        Self: 'a;

    #[inline]
    fn get_flexbox_container_style(&self, node_id: NodeId) -> Self::FlexboxContainerStyle<'_> {
        self.get_core_container_style(node_id)
    }

    #[inline]
    fn get_flexbox_child_style(&self, child_node_id: NodeId) -> Self::FlexboxItemStyle<'_> {
        self.get_core_container_style(child_node_id)
    }
}

impl taffy::LayoutGridContainer for BaseDocument {
    type GridContainerStyle<'a>
        = &'a Style<Atom>
    where
        Self: 'a;

    type GridItemStyle<'a>
        = &'a Style<Atom>
    where
        Self: 'a;

    #[inline]
    fn get_grid_container_style(&self, node_id: NodeId) -> Self::GridContainerStyle<'_> {
        self.get_core_container_style(node_id)
    }

    #[inline]
    fn get_grid_child_style(&self, child_node_id: NodeId) -> Self::GridItemStyle<'_> {
        self.get_core_container_style(child_node_id)
    }
}

impl RoundTree for BaseDocument {
    #[inline]
    fn get_unrounded_layout(&self, node_id: NodeId) -> Layout {
        self.node_from_id(node_id).unrounded_layout
    }

    #[inline]
    fn set_final_layout(&mut self, node_id: NodeId, layout: &Layout) {
        self.node_from_id_mut(node_id).final_layout = *layout;
    }
}

impl PrintTree for BaseDocument {
    fn get_debug_label(&self, node_id: NodeId) -> &'static str {
        let node = &self.node_from_id(node_id);
        let style = &node.style;

        match node.data {
            NodeData::Document => "DOCUMENT",
            // NodeData::Doctype { .. } => return "DOCTYPE",
            NodeData::Text { .. } => node.node_debug_str().leak(),
            NodeData::Comment => "COMMENT",
            NodeData::AnonymousBlock(_) => "ANONYMOUS BLOCK",
            NodeData::Element(_) => {
                let display = match style.display {
                    Display::Flex => match style.flex_direction {
                        FlexDirection::Row | FlexDirection::RowReverse => "FLEX ROW",
                        FlexDirection::Column | FlexDirection::ColumnReverse => "FLEX COL",
                    },
                    Display::Grid => "GRID",
                    Display::Block => "BLOCK",
                    Display::None => "NONE",
                };
                format!("{} ({})", node.node_debug_str(), display).leak()
            } // NodeData::ProcessingInstruction { .. } => return "PROCESSING INSTRUCTION",
        }
    }

    #[inline]
    fn get_final_layout(&self, node_id: NodeId) -> Layout {
        self.node_from_id(node_id).final_layout
    }
}

pub struct RefCellChildIter<'a> {
    items: Ref<'a, [usize]>,
    idx: usize,
}
impl<'a> RefCellChildIter<'a> {
    #[inline]
    fn new(items: Ref<'a, [usize]>) -> RefCellChildIter<'a> {
        RefCellChildIter { items, idx: 0 }
    }
}

impl Iterator for RefCellChildIter<'_> {
    type Item = NodeId;
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.items.get(self.idx).map(|id| {
            self.idx += 1;
            NodeId::from(*id)
        })
    }
}
