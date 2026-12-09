//! Inline layout construction using Parley text layout engine.

use markup5ever::local_name;
use parley::{AlignmentOptions, IndentOptions};
use style::values::{computed::CSSPixelLength, generics::text::GenericTextIndent};
use taffy::{
    AvailableSpace, BlockContext, BlockFormattingContext, BoxSizing, CollapsibleMarginSet,
    CoreStyle as _, LayoutInput, LayoutOutput, LayoutPartialTree as _, MaybeMath as _,
    MaybeResolve as _, NodeId, Overflow, Point, Position, ResolveOrZero as _, RunMode, Size,
    SizingMode,
};

#[cfg(feature = "floats")]
use parley::YieldData;
#[cfg(feature = "floats")]
use taffy::{Clear, Float, prelude::TaffyMaxContent};

use super::resolve_calc_value;
use crate::BaseDocument;

impl BaseDocument {
    /// Lay out an absolutely positioned box among inline content, in `area`:
    /// its containing block, as far as this layout knows it.
    ///
    /// Its size comes first, as CSS has it and taffy's block layout does: the
    /// size its styles and insets give it, else its content's within the
    /// area, clamped by its min and max. Only then is its content laid out,
    /// at that size. Done in one pass, a column flexbox measured its items at
    /// the area's width -- a menu's, under a button a few words wide -- and
    /// its `min-width` widened the box only afterwards, so every item kept
    /// the height of one word per line.
    pub(crate) fn layout_inline_absolute_child(
        &mut self,
        child: usize,
        area: Size<f32>,
    ) -> LayoutOutput {
        let (known, min_size, max_size) = {
            let style = &self.nodes[child].style;
            let aspect_ratio = style.aspect_ratio;
            let margin = style.margin.map(|m| m.resolve_to_option(area.width, resolve_calc_value));
            let padding = style.padding.resolve_or_zero(Some(area.width), resolve_calc_value);
            let border = style.border.resolve_or_zero(Some(area.width), resolve_calc_value);
            let padding_border = (padding + border).sum_axes();
            let box_sizing_adjustment = if style.box_sizing == BoxSizing::ContentBox {
                padding_border
            } else {
                Size::ZERO
            };
            let left = style.inset.left.maybe_resolve(area.width, resolve_calc_value);
            let right = style.inset.right.maybe_resolve(area.width, resolve_calc_value);
            let top = style.inset.top.maybe_resolve(area.height, resolve_calc_value);
            let bottom = style.inset.bottom.maybe_resolve(area.height, resolve_calc_value);
            let style_size = style
                .size
                .maybe_resolve(area, resolve_calc_value)
                .maybe_apply_aspect_ratio(aspect_ratio)
                .maybe_add(box_sizing_adjustment);
            let min_size = style
                .min_size
                .maybe_resolve(area, resolve_calc_value)
                .maybe_apply_aspect_ratio(aspect_ratio)
                .maybe_add(box_sizing_adjustment)
                .or(padding_border.map(Some))
                .maybe_max(padding_border);
            let max_size = style
                .max_size
                .maybe_resolve(area, resolve_calc_value)
                .maybe_apply_aspect_ratio(aspect_ratio)
                .maybe_add(box_sizing_adjustment);
            let mut known = style_size.maybe_clamp(min_size, max_size);
            if let (None, Some(left), Some(right)) = (known.width, left, right) {
                let width = area.width.maybe_sub(margin.left).maybe_sub(margin.right) - left - right;
                known.width = Some(width.max(0.0));
                known = known.maybe_apply_aspect_ratio(aspect_ratio).maybe_clamp(min_size, max_size);
            }
            if let (None, Some(top), Some(bottom)) = (known.height, top, bottom) {
                let height = area.height.maybe_sub(margin.top).maybe_sub(margin.bottom) - top - bottom;
                known.height = Some(height.max(0.0));
                known = known.maybe_apply_aspect_ratio(aspect_ratio).maybe_clamp(min_size, max_size);
            }
            (known, min_size, max_size)
        };
        let sizing = LayoutInput {
            known_dimensions: known,
            parent_size: area.map(Some),
            available_space: Size {
                width: AvailableSpace::Definite(area.width.maybe_clamp(min_size.width, max_size.width)),
                height: AvailableSpace::Definite(area.height.maybe_clamp(min_size.height, max_size.height)),
            },
            sizing_mode: SizingMode::ContentSize,
            run_mode: RunMode::ComputeSize,
            axis: taffy::RequestedAxis::Both,
            vertical_margins_are_collapsible: taffy::Line::FALSE,
        };
        let measured = self.compute_child_layout(NodeId::from(child), sizing).size;
        let size = known.unwrap_or(measured).maybe_clamp(min_size, max_size);
        self.compute_child_layout(
            NodeId::from(child),
            LayoutInput {
                known_dimensions: size.map(Some),
                run_mode: RunMode::PerformLayout,
                ..sizing
            },
        )
    }

    /// Lay out and position an out-of-flow child inside a containing-block
    /// rectangle `(origin_x, origin_y, area.width, area.height)`.
    pub(crate) fn position_absolute_child_in_area(
        &mut self,
        child: usize,
        area: Size<f32>,
        origin_x: f32,
        origin_y: f32,
    ) {
        self.nodes[child].cache.clear();
        let output = self.layout_inline_absolute_child(child, area);
        let node = &mut self.nodes[child];
        let padding = node
            .style
            .padding
            .resolve_or_zero(Some(area.width), resolve_calc_value);
        let border = node
            .style
            .border
            .resolve_or_zero(Some(area.width), resolve_calc_value);
        let margin_opt = node
            .style
            .margin
            .map(|m| m.resolve_to_option(area.width, resolve_calc_value));
        let left = node
            .style
            .inset
            .left
            .maybe_resolve(area.width, resolve_calc_value);
        let right = node
            .style
            .inset
            .right
            .maybe_resolve(area.width, resolve_calc_value);
        let top = node
            .style
            .inset
            .top
            .maybe_resolve(area.height, resolve_calc_value);
        let bottom = node
            .style
            .inset
            .bottom
            .maybe_resolve(area.height, resolve_calc_value);

        let resolve_axis = |start: Option<f32>,
                            end: Option<f32>,
                            m_start: Option<f32>,
                            m_end: Option<f32>,
                            child_len: f32,
                            area_len: f32,
                            fallback: f32|
         -> (f32, f32, f32) {
            match (start, end) {
                (Some(s), Some(e)) => {
                    let free = area_len - s - e - child_len;
                    let (ms, me) = match (m_start, m_end) {
                        (None, None) => {
                            let half = (free * 0.5).max(0.0);
                            (half, half)
                        }
                        (None, Some(me)) => ((free - me).max(0.0), me),
                        (Some(ms), None) => (ms, (free - ms).max(0.0)),
                        (Some(ms), Some(me)) => (ms, me),
                    };
                    (s + ms, ms, me)
                }
                (Some(s), None) => {
                    let ms = m_start.unwrap_or(0.0);
                    (s + ms, ms, m_end.unwrap_or(0.0))
                }
                (None, Some(e)) => {
                    let me = m_end.unwrap_or(0.0);
                    (area_len - e - child_len - me, m_start.unwrap_or(0.0), me)
                }
                (None, None) => (fallback, m_start.unwrap_or(0.0), m_end.unwrap_or(0.0)),
            }
        };

        let static_x = node.unrounded_layout.location.x - origin_x;
        let static_y = node.unrounded_layout.location.y - origin_y;
        let (x, ml, mr) = resolve_axis(
            left,
            right,
            margin_opt.left,
            margin_opt.right,
            output.size.width,
            area.width,
            static_x,
        );
        let (y, mt, mb) = resolve_axis(
            top,
            bottom,
            margin_opt.top,
            margin_opt.bottom,
            output.size.height,
            area.height,
            static_y,
        );

        let layout = &mut node.unrounded_layout;
        layout.size = output.size;
        layout.content_size = output.content_size;
        layout.location = Point {
            x: origin_x + x,
            y: origin_y + y,
        };
        layout.padding = padding;
        layout.border = border;
        layout.margin = taffy::Rect {
            left: ml,
            right: mr,
            top: mt,
            bottom: mb,
        };
    }

    pub(crate) fn compute_inline_layout(
        &mut self,
        node_id: usize,
        inputs: taffy::tree::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> taffy::LayoutOutput {
        let LayoutInput {
            known_dimensions,
            parent_size,
            run_mode,
            ..
        } = inputs;
        let style = &self.nodes[node_id].style;

        // Pull these out earlier to avoid borrowing issues
        let is_scroll_container =
            style.overflow.x.is_scroll_container() || style.overflow.y.is_scroll_container();
        let padding = style
            .padding()
            .resolve_or_zero(parent_size.width, resolve_calc_value);
        let border = style
            .border()
            .resolve_or_zero(parent_size.width, resolve_calc_value);
        let padding_border_size = (padding + border).sum_axes();
        let box_sizing_adjustment = if style.box_sizing() == BoxSizing::ContentBox {
            padding_border_size
        } else {
            Size::ZERO
        };

        // Resolve node's preferred/min/max sizes (width/heights) against the available space (percentages resolve to pixel values)
        // For ContentSize mode, we pretend that the node has no size styles as these should be ignored.
        let (clamped_style_size, min_size, max_size, _aspect_ratio) = match inputs.sizing_mode {
            SizingMode::ContentSize => {
                let node_size = known_dimensions;
                let node_min_size = Size::NONE;
                let node_max_size = Size::NONE;
                (node_size, node_min_size, node_max_size, None)
            }
            SizingMode::InherentSize => {
                let aspect_ratio = style.aspect_ratio();
                let style_size = style
                    .size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_apply_aspect_ratio(aspect_ratio)
                    .maybe_add(box_sizing_adjustment);
                let style_min_size = style
                    .min_size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_apply_aspect_ratio(aspect_ratio)
                    .maybe_add(box_sizing_adjustment);
                let style_max_size = style
                    .max_size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_add(box_sizing_adjustment);

                let node_size =
                    known_dimensions.or(style_size.maybe_clamp(style_min_size, style_max_size));
                (node_size, style_min_size, style_max_size, aspect_ratio)
            }
        };

        // If both min and max in a given axis are set and max <= min then this determines the size in that axis
        let min_max_definite_size = min_size.zip_map(max_size, |min, max| match (min, max) {
            (Some(min), Some(max)) if max <= min => Some(min),
            _ => None,
        });

        let styled_based_known_dimensions = known_dimensions
            .or(min_max_definite_size)
            .or(clamped_style_size)
            .maybe_max(padding_border_size);

        // Short-circuit layout if the container's size is fully determined by the container's size and the run mode
        // is ComputeSize (and thus the container's size is all that we're interested in)
        if run_mode == RunMode::ComputeSize {
            if let Size {
                width: Some(width),
                height: Some(height),
            } = styled_based_known_dimensions
            {
                return LayoutOutput::from_outer_size(Size { width, height });
            }
        }

        // Unwrap the block formatting context if one was passed, or else create a new one
        match block_ctx {
            Some(inherited_bfc) if !is_scroll_container => self.compute_inline_layout_inner(
                node_id,
                LayoutInput {
                    known_dimensions: styled_based_known_dimensions,
                    ..inputs
                },
                inherited_bfc,
            ),
            _ => {
                let mut root_bfc = BlockFormattingContext::new();
                let mut root_ctx = root_bfc.root_block_context();
                self.compute_inline_layout_inner(
                    node_id,
                    LayoutInput {
                        known_dimensions: styled_based_known_dimensions,
                        ..inputs
                    },
                    &mut root_ctx,
                )
            }
        }
    }

    fn compute_inline_layout_inner(
        &mut self,
        node_id: usize,
        inputs: taffy::tree::LayoutInput,
        block_ctx: &mut BlockContext<'_>,
    ) -> taffy::LayoutOutput {
        let scale = self.viewport.scale();
        let LayoutInput {
            known_dimensions,
            parent_size,
            available_space,
            sizing_mode,
            ..
        } = inputs;

        // Take inline layout to satisfy borrow checker
        let mut inline_layout = self.nodes[node_id]
            .data
            .downcast_element_mut()
            .unwrap()
            .take_inline_layout()
            .unwrap();

        // A measurement must not disturb the laid-out text. Breaking lines here
        // stores them on the node, and paint draws whatever is stored. When a
        // parent measured this node under a min-content constraint and then
        // asked for its final layout at a size it had already computed, Taffy
        // answered that from cache: the lines stayed broken at the measuring
        // width inside a correctly sized box. After a window resize a button
        // label came out one word per line. Measure on a copy; keep the lines
        // from the last real layout.
        let measuring = inputs.run_mode == RunMode::ComputeSize;
        // Only clone `TextLayout` during measurement when a previous `PerformLayout`
        // actually committed line breaks to preserve; during initial layout no lines
        // exist yet so cloning would be pure wasted allocation.
        let laid_out = (measuring && inline_layout.has_committed_lines).then(|| inline_layout.clone());

        let style = &self.nodes[node_id].style;

        // Note: both horizontal and vertical percentage padding/borders are resolved against the container's inline size (i.e. width).
        // This is not a bug, but is how CSS is specified (see: https://developer.mozilla.org/en-US/docs/Web/CSS/padding#values)
        let margin = style
            .margin()
            .resolve_or_zero(parent_size.width, resolve_calc_value);
        let padding = style
            .padding()
            .resolve_or_zero(parent_size.width, resolve_calc_value);
        let border = style
            .border()
            .resolve_or_zero(parent_size.width, resolve_calc_value);
        let container_pb = padding + border;
        let pb_sum = container_pb.sum_axes();
        let box_sizing_adjustment = if style.box_sizing() == BoxSizing::ContentBox {
            pb_sum
        } else {
            Size::ZERO
        };

        // Scrollbar gutters are reserved when the `overflow` property is set to `Overflow::Scroll`.
        // However, the axis are switched (transposed) because a node that scrolls vertically needs
        // *horizontal* space to be reserved for a scrollbar
        let scrollbar_gutter = style.overflow().transpose().map(|overflow| match overflow {
            Overflow::Scroll => style.scrollbar_width(),
            _ => 0.0,
        });
        // TODO: make side configurable based on the `direction` property
        let mut content_box_inset = container_pb;
        content_box_inset.right += scrollbar_gutter.x;
        content_box_inset.bottom += scrollbar_gutter.y;

        // Resolve node's preferred/min/max sizes (width/heights) against the available space (percentages resolve to pixel values)
        // For ContentSize mode, we pretend that the node has no size styles as these should be ignored.
        let (node_size, node_min_size, node_max_size, aspect_ratio) = match sizing_mode {
            SizingMode::ContentSize => {
                let node_size = known_dimensions;
                let node_min_size = Size::NONE;
                let node_max_size = Size::NONE;
                (node_size, node_min_size, node_max_size, None)
            }
            SizingMode::InherentSize => {
                let aspect_ratio = style.aspect_ratio();
                let style_size = style
                    .size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_apply_aspect_ratio(aspect_ratio)
                    .maybe_add(box_sizing_adjustment);
                let style_min_size = style
                    .min_size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_apply_aspect_ratio(aspect_ratio)
                    .maybe_add(box_sizing_adjustment);
                let style_max_size = style
                    .max_size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_add(box_sizing_adjustment);

                let node_size =
                    known_dimensions.or(style_size.maybe_clamp(style_min_size, style_max_size));
                (node_size, style_min_size, style_max_size, aspect_ratio)
            }
        };

        let has_adopted_oof = !measuring
            && self.nodes[node_id]
                .layout_children
                .borrow()
                .as_ref()
                .is_some_and(|children| {
                    children
                        .iter()
                        .any(|&cid| self.nodes[cid].style.position == Position::Absolute)
                });

        let has_styles_preventing_being_collapsed_through = !style.is_block()
            || style.overflow().x.is_scroll_container()
            || style.overflow().y.is_scroll_container()
            || style.position() == Position::Absolute
            || padding.top > 0.0
            || padding.bottom > 0.0
            || border.top > 0.0
            || border.bottom > 0.0
            || matches!(known_dimensions.width, Some(w) if w > 0.0)
            || matches!(known_dimensions.height, Some(h) if h > 0.0)
            || matches!(node_size.width, Some(w) if w > 0.0)
            || matches!(node_size.height, Some(h) if h > 0.0)
            || matches!(node_min_size.width, Some(w) if w > 0.0)
            || matches!(node_min_size.height, Some(h) if h > 0.0)
            || aspect_ratio.is_some()
            || has_adopted_oof;

        // Short circuit if inline context contains no text, inline boxes, explicit sizing, or adopted OOF children
        if !has_styles_preventing_being_collapsed_through
            && inline_layout.text.is_empty()
            && inline_layout.layout.inline_boxes().is_empty()
        {
            // Put layout back
            self.nodes[node_id]
                .data
                .downcast_element_mut()
                .unwrap()
                .inline_layout_data = Some(inline_layout);
            return LayoutOutput::from_outer_size(
                Size::ZERO.maybe_max(container_pb.sum_axes().map(Some)),
            );
        }

        // Compute available space
        let available_space = Size {
            width: known_dimensions
                .width
                .map(AvailableSpace::from)
                .unwrap_or(available_space.width)
                .maybe_sub(margin.horizontal_axis_sum())
                .maybe_set(known_dimensions.width)
                .maybe_set(node_size.width)
                .map_definite_value(|size| {
                    size.maybe_clamp(node_min_size.width, node_max_size.width)
                        - content_box_inset.horizontal_axis_sum()
                }),
            height: known_dimensions
                .height
                .map(AvailableSpace::from)
                .unwrap_or(available_space.height)
                .maybe_sub(margin.vertical_axis_sum())
                .maybe_set(known_dimensions.height)
                .maybe_set(node_size.height)
                .map_definite_value(|size| {
                    size.maybe_clamp(node_min_size.height, node_max_size.height)
                        - content_box_inset.vertical_axis_sum()
                }),
        };

        // Compute size of inline boxes
        let child_inputs = taffy::tree::LayoutInput {
            known_dimensions: Size::NONE,
            available_space,
            sizing_mode: SizingMode::InherentSize,
            parent_size: available_space.into_options(),
            ..inputs
        };
        #[cfg(feature = "floats")]
        let float_child_inputs = taffy::tree::LayoutInput {
            available_space: Size::MAX_CONTENT,
            ..child_inputs
        };

        // Update inline boxes
        for ibox in inline_layout.layout.inline_boxes_mut() {
            let style = &self.nodes[ibox.id as usize].style;
            let margin = style
                .margin
                .resolve_or_zero(inputs.parent_size, resolve_calc_value);

            #[cfg(feature = "floats")]
            let is_floated = style.float.is_floated();
            #[cfg(not(feature = "floats"))]
            let is_floated = false;

            if style.position == Position::Absolute || is_floated {
                ibox.width = 0.0;
                ibox.height = 0.0;
            } else {
                let output = self.compute_child_layout(NodeId::from(ibox.id), child_inputs);
                ibox.width = (margin.left + margin.right + output.size.width) * scale;
                ibox.height = (margin.top + margin.bottom + output.size.height) * scale;
            }
        }

        // TODO: Resolve against style widths as well as known dimensions
        let text_indent = self.nodes[node_id]
            .primary_styles()
            .map(|s| s.clone_text_indent())
            .unwrap_or_else(GenericTextIndent::zero);
        let resolved_text_indent = text_indent
            .length
            .resolve(CSSPixelLength::new(known_dimensions.width.unwrap_or(0.0)))
            .px();
        inline_layout.layout.set_text_indent(
            resolved_text_indent,
            // NOTE: hanging and each_line don't current work because parsing them is cfg'd out in Stylo
            // due to Servo not yet supporting those features. They should start to "just work" in Zipp
            // once support is enabled in Stylo.
            IndentOptions {
                each_line: text_indent.each_line,
                hanging: text_indent.hanging,
            },
        );

        let pbw = container_pb.horizontal_components().sum() * scale;
        let has_inline_boxes = !inline_layout.layout.inline_boxes().is_empty();
        let width = known_dimensions
            .width
            .map(|w| (w * scale) - pbw)
            .unwrap_or_else(|| {
                // Reuse cached content widths for pure-text inline contexts (no inline boxes
                // whose sizes could depend on MinContent vs MaxContent constraints).
                let content_sizes = if has_inline_boxes {
                    inline_layout.layout.calculate_content_widths()
                } else {
                    inline_layout.content_widths()
                };
                let min_content_width = content_sizes.min;
                // Parley's estimate closes a line at a hard break with the
                // break's own cluster still counted, and with letter-spacing that
                // zero-width cluster has a NEGATIVE advance. Only run the extra
                // unconstrained break pass when the inline text actually contains
                // a hard newline break; ordinary single-run text already matches.
                let max_content_width = if inline_layout.text.contains('\n') {
                    inline_layout.layout.break_all_lines(None);
                    content_sizes.max.max(inline_layout.layout.width())
                } else {
                    content_sizes.max
                };

                #[cfg(feature = "floats")]
                let (min_float_width, total_float_width) = {
                    let mut min_w: f32 = 0.0;
                    let mut sum_w: f32 = 0.0;
                    for ibox in inline_layout.layout.inline_boxes_mut() {
                        let style = &self.nodes[ibox.id as usize].style;
                        if style.float.is_floated() {
                            let margin = style
                                .margin
                                .resolve_or_zero(inputs.parent_size, resolve_calc_value);
                            let output =
                                self.compute_child_layout(NodeId::from(ibox.id), child_inputs);
                            let w = output.size.width + margin.left + margin.right;
                            min_w = min_w.max(w);
                            sum_w += w;
                        }
                    }
                    (min_w * scale, sum_w * scale)
                };

                #[cfg(not(feature = "floats"))]
                let (min_float_width, total_float_width) = (0.0f32, 0.0f32);

                let computed_width = match available_space.width {
                    AvailableSpace::MinContent => min_content_width.max(min_float_width),
                    AvailableSpace::MaxContent => max_content_width + total_float_width,
                    AvailableSpace::Definite(limit) => (limit * scale)
                        .min(max_content_width + total_float_width)
                        .max(min_content_width.max(min_float_width)),
                }
                .ceil();

                let style_width = node_size.width.map(|w| w * scale);
                let min_width = node_min_size.width.map(|w| w * scale);
                let max_width = node_max_size.width.map(|w| w * scale);

                (style_width)
                    .unwrap_or(computed_width + pbw)
                    .max(computed_width)
                    .maybe_clamp(min_width, max_width)
                    - pbw
            });

        #[cfg(not(feature = "floats"))]
        let _ = block_ctx; // Suppress unused variable warning

        // Set block context width if this is a block context root
        #[cfg(feature = "floats")]
        let is_bfc_root = block_ctx.is_bfc_root();
        #[cfg(feature = "floats")]
        if is_bfc_root {
            block_ctx.set_width((width + pbw) / scale);
        }

        // Create sub-context to account for the inline layout's padding/border
        #[cfg(feature = "floats")]
        let mut block_ctx =
            block_ctx.sub_context(container_pb.top, [container_pb.left, container_pb.right]);
        // block_ctx.apply_content_box_inset([container_pb.left, container_pb.right]);

        // if inputs.run_mode == taffy::RunMode::ComputeSize {
        //     // Height SHOULD be ignored if RequestedAxis is Horizontal, but currently that doesn't
        //     // always seem to be the case. So we perform layout to obtain a height every time. We
        //     // perform layout on a clone of the Layout to avoid clobbering the actual layout which
        //     // was causing https://github.com/DioxusLabs/blitz/pull/247#issuecomment-3235111617
        //     //
        //     // Doing this does seem to be as slow as one might expect, and if it enables correct
        //     // incremental layout then that is overall a big performance win.
        //     //
        //     // FIXME: avoid the need to clone the layout each time
        //     let mut layout = inline_layout.clone();
        //     layout.layout.break_all_lines(Some(width));

        //     return taffy::Size {
        //         width: width.ceil() / scale,
        //         height: layout.layout.height() / scale,
        //     };
        // }

        #[cfg(not(feature = "floats"))]
        {
            inline_layout.layout.break_all_lines(Some(width));
        }

        // Perform inline layout
        #[cfg(feature = "floats")]
        {
            let mut breaker = inline_layout.layout.break_lines();
            let initial_slot = block_ctx.find_content_slot(0.0, Clear::None, None);
            let mut has_active_floats = initial_slot.segment_id.is_some();

            /// A float that could not fit beside the content already on its line.
            ///
            /// CSS 2.1 §9.5: a float's outer top may not be higher than the top
            /// of any line box holding content from an earlier element, and it
            /// may not overlap that content. When the line has no room left the
            /// float belongs BELOW it — placing it at the current line's top
            /// instead forces the line to start after the float, which drags
            /// content that was already positioned sideways. GitHub's profile
            /// sidebar is exactly this: a full-width avatar followed by a
            /// full-width floated name block, which shoved the avatar a whole
            /// column to the right and left it hovering over the repo list.
            struct DeferredFloat {
                node_id: usize,
                size: taffy::Size<f32>,
                margin: taffy::Rect<f32>,
                direction: taffy::FloatDirection,
                clear: Clear,
            }
            let mut deferred_floats: Vec<DeferredFloat> = Vec::new();
            let mut last_line_y_end = 0.0f64;
            let state = breaker.state_mut();
            state.set_layout_max_advance(width);
            state.set_line_max_advance(initial_slot.width * scale);
            state.set_line_x(initial_slot.x * scale);
            state.set_line_y((initial_slot.y * scale) as f64);

            // TODO: revert state and retry layout if a line doesn't fit
            //
            // Save initial state. Saved state is used to revert the layout to a previous state if needed
            // (e.g. to revert a line that doesn't fit in the space it was laid out into)
            //
            // let mut saved_state = breaker.state().clone();

            while let Some(yield_data) = breaker.break_next() {
                match yield_data {
                    YieldData::LineBreak(line_break_data) => {
                        last_line_y_end = line_break_data.line_y_end;
                        // Floats that did not fit beside this line's content go
                        // directly below it, now that its end is known.
                        if !deferred_floats.is_empty() {
                            let min_y = (line_break_data.line_y_end / scale as f64) as f32;
                            for f in deferred_floats.drain(..) {
                                let pos = block_ctx.place_floated_box(
                                    f.size + f.margin.sum_axes(),
                                    min_y,
                                    f.direction,
                                    f.clear,
                                );
                                let layout = &mut self.nodes[f.node_id].unrounded_layout;
                                layout.size = f.size;
                                layout.location.x = pos.x + f.margin.left + container_pb.left;
                                layout.location.y = pos.y + f.margin.top + container_pb.top;
                            }
                            has_active_floats = true;
                        }
                        let state = breaker.state_mut();

                        if has_active_floats {
                            // TODO: revert state and retry layout if a line doesn't fit
                            // saved_state = state.clone();

                            let min_y = state.line_y() / scale as f64;
                            let next_slot =
                                block_ctx.find_content_slot(min_y as f32, Clear::None, None);
                            has_active_floats = next_slot.segment_id.is_some();

                            state.set_line_max_advance(next_slot.width * scale);
                            state.set_line_x(next_slot.x * scale);
                            state.set_line_y((next_slot.y * scale) as f64);
                        } else {
                            state.set_line_x(0.0);
                            state.set_line_max_advance(width);
                        }

                        continue;
                    }
                    YieldData::MaxHeightExceeded(_data) => {
                        // TODO
                        continue;
                    }
                    YieldData::InlineBoxBreak(box_break_data) => {
                        let state = breaker.state_mut();
                        let node_id = box_break_data.inline_box_id as usize;
                        let node = &mut self.nodes[node_id];

                        // We can assume that the box is a float because we only set `break_on_box: true` for floats
                        let direction = match node.style.float {
                            Float::Left => taffy::FloatDirection::Left,
                            Float::Right => taffy::FloatDirection::Right,
                            Float::None => unreachable!(),
                        };
                        let clear = node.style.clear;
                        let margin = node
                            .style
                            .margin
                            .resolve_or_zero(inputs.parent_size, resolve_calc_value);

                        let margin_sum = margin.sum_axes();

                        let output =
                            self.compute_child_layout(NodeId::from(node_id), float_child_inputs);
                        // Room left on this line, beside what is already on it.
                        // `advance` is the line's used width at the moment the
                        // float was reached.
                        let used = box_break_data.advance / scale;
                        let line_avail = state.line_max_advance() / scale;
                        let float_outer_w = output.size.width + margin_sum.width;
                        if used > 0.0 && float_outer_w > (line_avail - used) + 0.5 {
                            deferred_floats.push(DeferredFloat {
                                node_id,
                                size: output.size,
                                margin,
                                direction,
                                clear,
                            });
                            // Leave the line's x and max-advance alone: content
                            // already placed on it must not move.
                            state.append_inline_box_to_line(box_break_data.advance, 0.0);
                            continue;
                        }

                        let min_y = state.line_y() as f32 / scale;
                        let mut pos = block_ctx.place_floated_box(
                            output.size + margin_sum,
                            min_y,
                            direction,
                            clear,
                        );
                        pos.x += container_pb.left;
                        pos.y += container_pb.top;

                        let min_y = state.line_y() / scale as f64; //.max(pos.y as f64);
                        let next_slot =
                            block_ctx.find_content_slot(min_y as f32, Clear::None, None);
                        has_active_floats = next_slot.segment_id.is_some();

                        state.set_line_max_advance(next_slot.width * scale);
                        state.set_line_x(next_slot.x * scale);
                        state.set_line_y((next_slot.y * scale) as f64);

                        let layout = &mut self.nodes[node_id].unrounded_layout;
                        layout.size = output.size;
                        layout.location.x = pos.x + margin.left;
                        layout.location.y = pos.y + margin.top;

                        // dbg!(&layout.size);
                        // dbg!(&layout.location);

                        state.append_inline_box_to_line(box_break_data.advance, 0.0);

                        // if float.is_floated() {
                        //     println!("INLINE FLOATED BOX ({}) {:?}", ibox.id, float);
                        //     println!(
                        //         "w:{} h:{} x:{}, y:{}",
                        //         layout.size.width, layout.size.height, 0, 0
                        //     );
                        // }
                    }
                }
            }
            // A float deferred on the LAST line never sees another line break.
            for f in deferred_floats.drain(..) {
                let min_y = (last_line_y_end / scale as f64) as f32;
                let mut pos = block_ctx.place_floated_box(
                    f.size + f.margin.sum_axes(),
                    min_y,
                    f.direction,
                    f.clear,
                );
                pos.x += container_pb.left;
                pos.y += container_pb.top;
                let layout = &mut self.nodes[f.node_id].unrounded_layout;
                layout.size = f.size;
                layout.location.x = pos.x + f.margin.left;
                layout.location.y = pos.y + f.margin.top;
            }
            breaker.finish();
        }

        let alignment = self.nodes[node_id]
            .primary_styles()
            .map(|s| {
                use parley::layout::Alignment;
                use style::values::specified::TextAlignKeyword;

                match s.clone_text_align() {
                    TextAlignKeyword::Start => Alignment::Start,
                    TextAlignKeyword::Left => Alignment::Left,
                    TextAlignKeyword::Right => Alignment::Right,
                    TextAlignKeyword::Center => Alignment::Center,
                    TextAlignKeyword::Justify => Alignment::Justify,
                    TextAlignKeyword::End => Alignment::End,
                    TextAlignKeyword::MozCenter => Alignment::Center,
                    TextAlignKeyword::MozLeft => Alignment::Left,
                    TextAlignKeyword::MozRight => Alignment::Right,
                }
            })
            .unwrap_or(parley::layout::Alignment::Start);

        inline_layout.layout.align(
            alignment,
            AlignmentOptions {
                align_when_overflowing: false,
            },
        );

        #[allow(unused_mut)]
        let mut height = inline_layout.layout.height();

        // CSS Overflow 3 / `-webkit-line-clamp`: cap layout height to the first N lines
        // when `overflow-y != visible` so clamped cards/feeds don't overflow vertically.
        let line_clamp = self.nodes[node_id]
            .primary_styles()
            .map(|s| {
                let clamp = s.get_box().clone__webkit_line_clamp().0;
                let oy = s.clone_overflow_y();
                if clamp > 0 && oy != style::values::computed::Overflow::Visible {
                    clamp as usize
                } else {
                    0
                }
            })
            .unwrap_or(0);
        if line_clamp > 0 {
            if let Some(nth_line) = inline_layout.layout.lines().nth(line_clamp - 1) {
                let m = nth_line.metrics();
                height = height.min(m.baseline + m.descent + m.leading * 0.5);
            }
        }

        #[cfg(feature = "floats")]
        {
            // Only actual floats can push a BFC root taller than its line boxes.
            // `floated` is already measured in content-box coordinates (without `container_pb.top`),
            // and `content_box_inset` is added below in `clamped_size`.
            let floated = block_ctx.floated_content_height_contribution();
            if is_bfc_root && floated > 0.0 {
                height = height.max(floated * scale);
            };
        }

        let final_size = inputs.known_dimensions.unwrap_or(taffy::Size {
            width: width / scale,
            height: height / scale,
        });
        // What the text takes, which can be more than a box sized for it:
        // what an overflow:hidden or scrolling box scrolls through. Reported
        // as the box's own size, a <pre> showing ten of sixty lines could be
        // scrolled no further than its padding -- a code editor's highlighting
        // stayed put while its text area scrolled.
        let text_size = taffy::Size {
            width: final_size.width.max(inline_layout.layout.full_width() / scale),
            height: final_size.height.max(height / scale),
        };

        // The box's size: what it is given or styled, else its content's.
        let clamped_size = inputs
            .known_dimensions
            .or(node_size)
            .unwrap_or(final_size + content_box_inset.sum_axes())
            .maybe_clamp(node_min_size, node_max_size);

        // A button or `<select>`'s content is centred vertically, as browsers lay
        // form controls out: one taller than its text (`min-height: 44px`,
        // `<input type="submit" style="height:36px">`, or `<select class="h-9">`)
        // otherwise pins its label to the top edge.
        let is_centered_control = self.nodes[node_id]
            .data
            .downcast_element()
            .is_some_and(|e| {
                e.name.local == local_name!("button")
                    || e.name.local == local_name!("select")
                    || (e.name.local == local_name!("input")
                        && matches!(
                            e.attr(local_name!("type")),
                            Some("submit" | "button" | "reset")
                        ))
            });
        let free_v = (clamped_size.height - content_box_inset.vertical_axis_sum() - height / scale).max(0.0);
        let v_center = if is_centered_control {
            free_v / 2.0
        } else {
            match self.nodes[node_id].style.align_content {
                Some(taffy::AlignContent::CENTER) => free_v / 2.0,
                Some(taffy::AlignContent::END | taffy::AlignContent::FLEX_END) => free_v,
                _ => 0.0,
            }
        };

        // Compute final border-box & padding-box dimensions of the inline root so directly-nested
        // `position: absolute` inline boxes resolve insets against the padding box and offset from border edge.
        let container_border = border;
        let pre_ar_height = if inputs.known_dimensions.height.is_none() && node_size.height.is_none() {
            aspect_ratio
                .map(|ratio| (clamped_size.width / ratio).maybe_clamp(node_min_size.height, node_max_size.height))
                .unwrap_or(0.0)
        } else {
            0.0
        };
        let container_outer_size = Size {
            width: clamped_size.width,
            height: f32_max(clamped_size.height, pre_ar_height),
        }
        .maybe_max(container_pb.sum_axes().map(Some));
        let container_padding_box = Size {
            width: (container_outer_size.width - container_border.left - container_border.right).max(0.0),
            height: (container_outer_size.height - container_border.top - container_border.bottom).max(0.0),
        };

        // Store sizes and positions of inline boxes (a real layout only, for the
        // same reason the lines are kept: a measurement must not move them).
        let mut laid_out_abs_ids: Vec<usize> = Vec::new();
        for line in inline_layout.layout.lines().filter(|_| !measuring) {
            for item in line.items() {
                if let parley::layout::PositionedLayoutItem::InlineBox(ibox) = item {
                    let ibox_id = ibox.id as usize;
                    let is_abs = self.nodes[ibox_id].style.position == Position::Absolute;
                    if is_abs && self.nodes[ibox_id].layout_parent.get() != Some(node_id) {
                        // Out-of-flow box was reparented to its real CSS containing block;
                        // let that containing block compute and store its layout.
                        continue;
                    }
                    let node = &mut self.nodes[ibox_id];
                    let padding = node
                        .style
                        .padding
                        .resolve_or_zero(child_inputs.parent_size, resolve_calc_value);
                    let border = node
                        .style
                        .border
                        .resolve_or_zero(child_inputs.parent_size, resolve_calc_value);
                    let margin = node
                        .style
                        .margin
                        .resolve_or_zero(child_inputs.parent_size, resolve_calc_value);

                    // Resolve inset against the containing block's padding box per CSS 2.1 §10.1.
                    let cb = container_padding_box;
                    let left = node
                        .style
                        .inset
                        .left
                        .maybe_resolve(cb.width, resolve_calc_value);
                    let right = node
                        .style
                        .inset
                        .right
                        .maybe_resolve(cb.width, resolve_calc_value);
                    let top = node
                        .style
                        .inset
                        .top
                        .maybe_resolve(cb.height, resolve_calc_value);
                    let bottom = node
                        .style
                        .inset
                        .bottom
                        .maybe_resolve(cb.height, resolve_calc_value);

                    #[cfg(feature = "floats")]
                    let is_floated = node.style.float != Float::None;
                    #[cfg(not(feature = "floats"))]
                    let is_floated = false;

                    if is_abs {
                        laid_out_abs_ids.push(ibox_id);
                        let raw_margin = self.nodes[ibox_id]
                            .style
                            .margin
                            .map(|m| m.resolve_to_option(cb.width, resolve_calc_value));
                        let output =
                            self.layout_inline_absolute_child(ibox_id, cb);

                        let layout = &mut self.nodes[ibox_id].unrounded_layout;
                        layout.size = output.size;

                        // CSS 2.1 §10.3.7: resolve auto margins when both opposing insets are set.
                        let (resolved_ml, resolved_mr) = match (left, right) {
                            (Some(l), Some(r)) => {
                                let auto_cnt = raw_margin.left.is_none() as u8 + raw_margin.right.is_none() as u8;
                                let non_auto = raw_margin.left.unwrap_or(0.0) + raw_margin.right.unwrap_or(0.0);
                                let free_x = cb.width - l - r - output.size.width - non_auto;
                                let auto_m = if auto_cnt == 2 && free_x <= 0.0 {
                                    0.0
                                } else if auto_cnt > 0 {
                                    free_x / auto_cnt as f32
                                } else {
                                    0.0
                                };
                                (raw_margin.left.unwrap_or(auto_m), raw_margin.right.unwrap_or(auto_m))
                            }
                            _ => (margin.left, margin.right),
                        };
                        let (resolved_mt, resolved_mb) = match (top, bottom) {
                            (Some(t), Some(b)) => {
                                let auto_cnt = raw_margin.top.is_none() as u8 + raw_margin.bottom.is_none() as u8;
                                let non_auto = raw_margin.top.unwrap_or(0.0) + raw_margin.bottom.unwrap_or(0.0);
                                let free_y = cb.height - t - b - output.size.height - non_auto;
                                let auto_m = if auto_cnt == 2 && free_y <= 0.0 {
                                    0.0
                                } else if auto_cnt > 0 {
                                    free_y / auto_cnt as f32
                                } else {
                                    0.0
                                };
                                (raw_margin.top.unwrap_or(auto_m), raw_margin.bottom.unwrap_or(auto_m))
                            }
                            _ => (margin.top, margin.bottom),
                        };

                        layout.location.x = left
                            .map(|left| container_border.left + left + resolved_ml)
                            .or_else(|| {
                                right.map(|right| {
                                    container_border.left + cb.width - right - output.size.width - resolved_mr
                                })
                            })
                            .unwrap_or((ibox.x / scale) + margin.left + container_pb.left);
                        layout.location.y = top
                            .map(|top| container_border.top + top + resolved_mt)
                            .or_else(|| {
                                bottom.map(|bottom| {
                                    container_border.top + cb.height - bottom - output.size.height - resolved_mb
                                })
                            })
                            .unwrap_or((ibox.y / scale) + margin.top + container_pb.top);

                        layout.padding = padding;
                        layout.border = border;
                    } else if is_floated {
                        let layout = &mut self.nodes[ibox_id].unrounded_layout;
                        layout.padding = padding; //.map(|p| p / scale);
                        layout.border = border; //.map(|p| p / scale);
                    } else {
                        let layout = &mut node.unrounded_layout;
                        layout.size.width = (ibox.width / scale) - margin.left - margin.right;
                        layout.size.height = (ibox.height / scale) - margin.top - margin.bottom;
                        layout.location.x = (ibox.x / scale) + margin.left + container_pb.left;
                        layout.location.y = (ibox.y / scale) + margin.top + container_pb.top + v_center;
                        layout.padding = padding; //.map(|p| p / scale);
                        layout.border = border; //.map(|p| p / scale);
                    }
                }
            }
        }

        // println!("INLINE LAYOUT FOR {:?}. max_advance: {:?}", node_id, max_advance);
        // dbg!(&inline_layout.text);
        // println!("Computed: w: {} h: {}", inline_layout.layout.width(), inline_layout.layout.height());
        // println!("known_dimensions: w: {:?} h: {:?}", inputs.known_dimensions.width, inputs.known_dimensions.height);
        // println!("\n");

        let first_baseline = inline_layout
            .layout
            .lines()
            .next()
            .map(|l| l.metrics().baseline / scale + content_box_inset.top + v_center);

        if !measuring {
            inline_layout.v_offset = v_center;
            inline_layout.has_committed_lines = true;
        }

        // Put layout back (the untouched one, if this was only a measurement)
        self.nodes[node_id]
            .data
            .downcast_element_mut()
            .unwrap()
            .inline_layout_data = Some(laid_out.unwrap_or(inline_layout));

        let measured_size = final_size;

        // Only apply `aspect-ratio` to height when height wasn't explicitly constrained,
        // and re-clamp to `min-height`/`max-height`.
        let ar_height = if inputs.known_dimensions.height.is_none() && node_size.height.is_none() {
            aspect_ratio
                .map(|ratio| (clamped_size.width / ratio).maybe_clamp(node_min_size.height, node_max_size.height))
                .unwrap_or(0.0)
        } else {
            0.0
        };
        let size = Size {
            width: clamped_size.width,
            height: f32_max(clamped_size.height, ar_height),
        };
        let size = size.maybe_max(container_pb.sum_axes().map(Some));

        // Lay out any out-of-flow children adopted into this inline root from
        // nested inline-blocks (not present as direct Parley inline boxes).
        if !measuring {
            let adopted: Vec<usize> = self.nodes[node_id]
                .layout_children
                .borrow()
                .as_ref()
                .map(|children| {
                    children
                        .iter()
                        .copied()
                        .filter(|&cid| {
                            self.nodes[cid].style.position == Position::Absolute
                                && !laid_out_abs_ids.contains(&cid)
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !adopted.is_empty() {
                let cb_size = Size {
                    width: (size.width - border.left - border.right).max(0.0),
                    height: (size.height - border.top - border.bottom).max(0.0),
                };
                for cid in adopted {
                    self.position_absolute_child_in_area(cid, cb_size, border.left, border.top);
                }
            }
        }

        LayoutOutput {
            size,
            content_size: text_size + padding.sum_axes(),
            first_baselines: Point {
                x: None,
                y: first_baseline,
            },
            top_margin: CollapsibleMarginSet::ZERO,
            bottom_margin: CollapsibleMarginSet::ZERO,
            margins_can_collapse_through: !has_styles_preventing_being_collapsed_through
                && size.height == 0.0
                && measured_size.height == 0.0,
        }
    }
}

#[inline(always)]
fn f32_max(a: f32, b: f32) -> f32 {
    a.max(b)
}
