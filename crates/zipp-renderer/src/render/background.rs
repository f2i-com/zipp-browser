//! Background painting: solid colors, gradients, and background images.
use super::{ElementCx, to_image_quality, to_peniko_image_with_extend};
use crate::color::{Color, ToColorColor};
use crate::gradient::to_peniko_gradient;
use anyrender::PaintScene;
use kurbo::{self, Affine, Point, Rect, Shape, Size, Vec2};
use peniko::{self, Fill};
use style::{
    properties::{
        generated::longhands::{
            background_attachment::single_value::computed_value::T as StyloBackgroundAttachment,
            background_clip::single_value::computed_value::T as StyloBackgroundClip,
            background_origin::single_value::computed_value::T as StyloBackgroundOrigin,
        },
        style_structs::Background,
    },
    values::{
        computed::{BackgroundRepeat, Gradient as StyloGradient},
        generics::image::GenericImage,
        specified::background::BackgroundRepeatKeyword,
    },
};
use zipp_dom::node::{ImageData, SpecialElementData};

#[cfg(feature = "tracing")]
use tracing::warn;

impl ElementCx<'_> {
    /// Returns `true` if any background layer (or `background-color`) uses `background-clip: text`.
    pub(super) fn has_text_clipped_background(&self) -> bool {
        let bg = self.style.get_background();
        bg.background_clip
            .0
            .iter()
            .any(|c| matches!(c, StyloBackgroundClip::Text))
    }

    /// Resolve the positioning area for background layer `idx`, honoring
    /// `background-origin` and `background-attachment: fixed | local | scroll`.
    fn resolve_bg_origin_rect(&self, origin: StyloBackgroundOrigin, idx: usize) -> Rect {
        let bg_styles = self.style.get_background();
        let attachment = *get_cyclic(&bg_styles.background_attachment.0, idx);
        match attachment {
            StyloBackgroundAttachment::Fixed => Rect::from_origin_size(
                Point::new(-self.pos.x * self.scale, -self.pos.y * self.scale),
                Size::new(self.context.width as f64, self.context.height as f64),
            ),
            StyloBackgroundAttachment::Local => {
                let base = match origin {
                    StyloBackgroundOrigin::BorderBox => self.frame.border_box,
                    StyloBackgroundOrigin::PaddingBox => self.frame.padding_box,
                    StyloBackgroundOrigin::ContentBox => self.frame.content_box,
                };
                base - Vec2::new(
                    self.node.scroll_offset.x * self.scale,
                    self.node.scroll_offset.y * self.scale,
                )
            }
            StyloBackgroundAttachment::Scroll => match origin {
                StyloBackgroundOrigin::BorderBox => self.frame.border_box,
                StyloBackgroundOrigin::PaddingBox => self.frame.padding_box,
                StyloBackgroundOrigin::ContentBox => self.frame.content_box,
            },
        }
    }

    pub(super) fn draw_background(&self, scene: &mut (impl PaintScene + crate::tinyskia::BlurLayer)) {
        // Per CSS Backgrounds Level 3 §2.11.2, when `<body>`'s background is
        // propagated to the viewport canvas, `<body>` itself uses initial
        // (transparent/none) background so it isn't double-painted.
        if self.context.propagated_body_bg_id == Some(self.node.id) {
            return;
        }
        self.draw_background_filtered(scene, false, true);
    }

    /// Paint propagated `<body>` `background-image` layers across the viewport canvas
    /// (solid `background-color` is already painted by `DocumentPainter::paint_scene`).
    pub(super) fn draw_propagated_canvas_bg_images(
        &self,
        scene: &mut (impl PaintScene + crate::tinyskia::BlurLayer),
    ) {
        self.draw_background_filtered(scene, false, false);
    }

    /// Paint only `background-clip: text` layers (called inside an element's text-alpha mask).
    pub(super) fn draw_text_clipped_background_layers(
        &self,
        scene: &mut (impl PaintScene + crate::tinyskia::BlurLayer),
    ) {
        self.draw_background_filtered(scene, true, true);
    }

    fn draw_background_filtered(
        &self,
        scene: &mut (impl PaintScene + crate::tinyskia::BlurLayer),
        text_clip_only: bool,
        draw_solid_color: bool,
    ) {
        use GenericImage::*;
        use StyloBackgroundClip::*;

        let bg_styles = &self.style.get_background();

        // Draw background color (if non-transparent), taking the fast Rect path when corners are sharp.
        let current_color = self.style.clone_color();
        let bg_color = bg_styles
            .background_color
            .resolve_to_absolute(&current_color)
            .as_srgb_color();
        if draw_solid_color && bg_color != Color::TRANSPARENT {
            let background_clip = get_cyclic(
                &bg_styles.background_clip.0,
                bg_styles.background_image.0.len().saturating_sub(1),
            );
            let is_text_clip = matches!(background_clip, Text);
            if is_text_clip == text_clip_only {
                if self.frame.border_radii.average() == 0.0 {
                    let rect = match background_clip {
                        BorderBox | Text => &self.frame.border_box,
                        PaddingBox => &self.frame.padding_box,
                        ContentBox => &self.frame.content_box,
                    };
                    scene.fill(Fill::NonZero, self.transform, bg_color, Option::None, rect);
                } else {
                    let path = match background_clip {
                        BorderBox | Text => self.frame.border_box_path(),
                        PaddingBox => self.frame.padding_box_path(),
                        ContentBox => self.frame.content_box_path(),
                    };
                    scene.fill(Fill::NonZero, self.transform, bg_color, Option::None, &path);
                }
            }
        }

        for (idx, segment) in bg_styles.background_image.0.iter().enumerate().rev() {
            // Skip `background-image: none` BEFORE allocating clip paths or pushing a clip layer.
            if matches!(segment, None) {
                continue;
            }
            let background_clip = get_cyclic(&bg_styles.background_clip.0, idx);
            let is_text_clip = matches!(background_clip, Text);
            if is_text_clip != text_clip_only {
                continue;
            }
            let effective_clip = if is_text_clip { BorderBox } else { *background_clip };
            let background_clip_path = match effective_clip {
                BorderBox | Text => self.frame.border_box_path(),
                PaddingBox => self.frame.padding_box_path(),
                ContentBox => self.frame.content_box_path(),
            };
            let bg_blend = {
                use peniko::Mix;
                use style::properties::generated::longhands::background_blend_mode::single_value::computed_value::T as M;
                match *get_cyclic(&bg_styles.background_blend_mode.0, idx) {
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
                }
            };

            // Fast path: a single non-tiled gradient covering the entire clip box
            // with normal blend mode can fill `background_clip_path` directly,
            // avoiding a full-framebuffer `RoundedPath` clip mask allocation/raster.
            if !is_text_clip
                && matches!(bg_blend, peniko::Mix::Normal)
                && let Gradient(gradient) = segment
                && self.try_draw_gradient_bg_direct(
                    scene,
                    gradient,
                    idx,
                    effective_clip,
                    &background_clip_path,
                )
            {
                continue;
            }

            self.context.layer_manager.maybe_with_blend_layer(
                scene,
                true,
                bg_blend,
                1.0,
                self.transform,
                &background_clip_path,
                |scene| {
                    match segment {
                        None => {}
                        Gradient(gradient) => {
                            self.draw_gradient_bg(scene, gradient, idx, effective_clip)
                        }
                        Url(_) => {
                            self.draw_raster_bg_image(scene, idx, effective_clip);
                            #[cfg(feature = "svg")]
                            self.draw_svg_bg_image(scene, idx);
                        }
                        LightDark(_) => {
                            #[cfg(feature = "tracing")]
                            warn!("Implement background drawing for ImageLightDark")
                        }
                        PaintWorklet(_) => {
                            #[cfg(feature = "tracing")]
                            warn!("Implement background drawing for Image::PaintWorklet")
                        }
                        CrossFade(_) => {
                            #[cfg(feature = "tracing")]
                            warn!("Implement background drawing for Image::CrossFade")
                        }
                        ImageSet(_) => {
                            // Fetched best-DPR image-set candidate is stored in `background_images[idx]`.
                            self.draw_raster_bg_image(scene, idx, effective_clip);
                            #[cfg(feature = "svg")]
                            self.draw_svg_bg_image(scene, idx);
                        }
                    }
                },
            );
        }
    }

    pub(super) fn draw_table_row_backgrounds(
        &self,
        scene: &mut (impl PaintScene + crate::tinyskia::BlurLayer),
    ) {
        let SpecialElementData::TableRoot(table) = &self.element.special_data else {
            return;
        };
        let grid_info_borrow = table.computed_grid_info.borrow();
        let Some(grid_info) = grid_info_borrow.as_ref() else {
            return;
        };

        let cols = &grid_info.columns;
        let rows = &grid_info.rows;
        let ncols = cols.sizes.len();
        let nrows = rows.sizes.len();
        let inner_width =
            (cols.sizes.iter().sum::<f32>() + cols.gutters.iter().sum::<f32>()) as f64;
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
                    self.frame.border_width.x0 / self.scale,
                    self.frame.border_width.y0 / self.scale
                        + rows.gutters.first().copied().unwrap_or_default() as f64,
                )
            });

        let c = self.transform.as_coeffs();
        let can_cull_y = c[1].abs() < 1e-4 && c[2].abs() < 1e-4 && c[3] > 0.0;
        let (clip_y0, clip_y1) = scene.viewport_clip_y();

        let mut y = origin_y;
        for ((row, &height), &gutter) in table
            .rows
            .iter()
            .zip(rows.sizes.iter())
            .zip(rows.gutters.iter().skip(1))
        {
            let row_h = height as f64;
            if can_cull_y {
                let dev_y0 = c[5] + y * self.scale * c[3];
                let dev_y1 = c[5] + (y + row_h) * self.scale * c[3];
                if dev_y1 < clip_y0 {
                    y += (height + gutter) as f64;
                    continue;
                }
                if dev_y0 > clip_y1 {
                    break;
                }
            }
            let shape = Rect::new(origin_x, y, origin_x + inner_width, y + row_h)
                .scale_from_origin(self.scale);

            // Paint enclosing `<thead>`/`<tbody>`/`<tfoot>` background first (behind `<tr>`).
            if let Some(group_id) = row.row_group_id {
                if let Some(g_style) = self
                    .context
                    .dom
                    .get_node(group_id)
                    .and_then(|n| n.primary_styles())
                {
                    let g_cur = g_style.clone_color();
                    let g_bg = g_style
                        .get_background()
                        .background_color
                        .resolve_to_absolute(&g_cur)
                        .as_srgb_color();
                    if g_bg != Color::TRANSPARENT {
                        scene.fill(Fill::NonZero, self.transform, g_bg, None, &shape);
                    }
                }
            }

            if let Some(row_node) = self.context.dom.get_node(row.node_id) {
                if let Some(style) = row_node.primary_styles() {
                    let current_color = style.clone_color();
                    let bg_color = style
                        .get_background()
                        .background_color
                        .resolve_to_absolute(&current_color)
                        .as_srgb_color();

                    if bg_color != Color::TRANSPARENT {
                        scene.fill(Fill::NonZero, self.transform, bg_color, None, &shape);
                    }
                }
            }

            y += (height + gutter) as f64;
        }
    }

    #[cfg(feature = "svg")]
    fn draw_svg_bg_image(&self, scene: &mut (impl PaintScene + crate::tinyskia::BlurLayer), idx: usize) {
        use BackgroundRepeatKeyword::*;

        let bg_image = self.element.background_images.get(idx);

        let Some(Some(bg_image)) = bg_image.as_ref() else {
            return;
        };
        let ImageData::Svg(svg) = &bg_image.image else {
            return;
        };
        let svg_size = svg.size();
        if svg_size.width() <= 0.0 || svg_size.height() <= 0.0 {
            return;
        }

        let bg_styles = &self.style.get_background();
        let background_origin = *get_cyclic(&bg_styles.background_origin.0, idx);
        let origin_rect = self.resolve_bg_origin_rect(background_origin, idx);
        let frame_w = origin_rect.width() / self.scale;
        let frame_h = origin_rect.height() / self.scale;

        let (bg_pos, bg_size) = compute_background_position_and_background_size(
            bg_styles,
            frame_w,
            frame_h,
            idx,
            BackgroundSizeComputeMode::Size(svg_size.width(), svg_size.height()),
        );
        let bg_size_px = bg_size * self.scale;
        if bg_size_px.width <= 0.5 || bg_size_px.height <= 0.5 {
            return;
        }
        let bg_pos_x = bg_pos.x * self.scale;
        let bg_pos_y = bg_pos.y * self.scale;
        let x_ratio = bg_size_px.width / svg_size.width() as f64;
        let y_ratio = bg_size_px.height / svg_size.height() as f64;

        let BackgroundRepeat(repeat_x, repeat_y) = *get_cyclic(&bg_styles.background_repeat.0, idx);
        let clip_rect = self.frame.border_box;

        let (start_x, step_x, count_x) = match repeat_x {
            Repeat | Round => {
                let ext = extend(origin_rect.x0 - clip_rect.x0 + bg_pos_x, bg_size_px.width);
                let sx = clip_rect.x0 - ext;
                let n = ((clip_rect.x1 - sx) / bg_size_px.width).ceil().max(1.0) as u32;
                (sx, bg_size_px.width, n)
            }
            Space => {
                let (c, g) = compute_space_count_and_gap(origin_rect.width(), bg_size_px.width);
                let sx = origin_rect.x0 + if c == 1 { bg_pos_x } else { 0.0 };
                (sx, g, c)
            }
            NoRepeat => (origin_rect.x0 + bg_pos_x, 0.0, 1),
        };
        let (start_y, step_y, count_y) = match repeat_y {
            Repeat | Round => {
                let ext = extend(origin_rect.y0 - clip_rect.y0 + bg_pos_y, bg_size_px.height);
                let sy = clip_rect.y0 - ext;
                let n = ((clip_rect.y1 - sy) / bg_size_px.height).ceil().max(1.0) as u32;
                (sy, bg_size_px.height, n)
            }
            Space => {
                let (c, g) = compute_space_count_and_gap(origin_rect.height(), bg_size_px.height);
                let sy = origin_rect.y0 + if c == 1 { bg_pos_y } else { 0.0 };
                (sy, g, c)
            }
            NoRepeat => (origin_rect.y0 + bg_pos_y, 0.0, 1),
        };

        if count_x.saturating_mul(count_y) > 4096 {
            return;
        }
        // Clamp repeating SVG tile indices to the visible viewport/clip rectangle
        // when axis-aligned so large scrolling areas only paint visible tiles.
        let (mut ix_start, mut ix_end) = (0u32, count_x);
        let (mut iy_start, mut iy_end) = (0u32, count_y);
        let c = self.transform.as_coeffs();
        if (count_x > 1 || count_y > 1)
            && c[1].abs() < 1e-4
            && c[2].abs() < 1e-4
            && c[0] > 0.0
            && c[3] > 0.0
        {
            let vp_x0 = self.context.initial_x * self.scale;
            let vp_y0 = self.context.initial_y * self.scale;
            let (mut vx0, mut vy0, mut vx1, mut vy1) = (
                vp_x0,
                vp_y0,
                vp_x0 + self.context.width as f64,
                vp_y0 + self.context.height as f64,
            );
            if let Some((cx0, cy0, cx1, cy1)) = scene.clip_bounds() {
                vx0 = vx0.max(cx0);
                vy0 = vy0.max(cy0);
                vx1 = vx1.min(cx1);
                vy1 = vy1.min(cy1);
            }
            if vx1 <= vx0 || vy1 <= vy0 {
                return;
            }
            let local_x0 = (vx0 - c[4]) / c[0];
            let local_x1 = (vx1 - c[4]) / c[0];
            let local_y0 = (vy0 - c[5]) / c[3];
            let local_y1 = (vy1 - c[5]) / c[3];
            if count_x > 1 && step_x > 0.0 {
                let s = ((local_x0 - start_x - bg_size_px.width) / step_x).floor();
                let e = ((local_x1 - start_x) / step_x).ceil();
                ix_start = (s.max(0.0) as u32).min(count_x);
                ix_end = (e.max(0.0) as u32).min(count_x);
            }
            if count_y > 1 && step_y > 0.0 {
                let s = ((local_y0 - start_y - bg_size_px.height) / step_y).floor();
                let e = ((local_y1 - start_y) / step_y).ceil();
                iy_start = (s.max(0.0) as u32).min(count_y);
                iy_end = (e.max(0.0) as u32).min(count_y);
            }
        }
        for iy in iy_start..iy_end {
            for ix in ix_start..ix_end {
                let tx = start_x + ix as f64 * step_x;
                let ty = start_y + iy as f64 * step_y;
                let transform = self.transform
                    * Affine::translate((tx, ty))
                    * Affine::scale_non_uniform(x_ratio, y_ratio);
                scene.draw_cached_svg(svg, transform);
            }
        }
    }

    fn draw_raster_bg_image(
        &self,
        scene: &mut impl PaintScene,
        idx: usize,
        background_clip: StyloBackgroundClip,
    ) {
        use BackgroundRepeatKeyword::*;

        let bg_image = self.element.background_images.get(idx);

        let Some(Some(bg_image)) = bg_image.as_ref() else {
            return;
        };
        let ImageData::Raster(image_data) = &bg_image.image else {
            return;
        };
        if image_data.width == 0 || image_data.height == 0 {
            return;
        }

        let image_rendering = self.style.clone_image_rendering();
        let quality = to_image_quality(image_rendering);

        let bg_styles = &self.style.get_background();

        let background_origin = *get_cyclic(&bg_styles.background_origin.0, idx);
        let origin_rect = self.resolve_bg_origin_rect(background_origin, idx);
        let clip_rect = match background_clip {
            StyloBackgroundClip::BorderBox | StyloBackgroundClip::Text => self.frame.border_box,
            StyloBackgroundClip::PaddingBox => self.frame.padding_box,
            StyloBackgroundClip::ContentBox => self.frame.content_box,
        };

        let image_width = image_data.width as f64;
        let image_height = image_data.height as f64;

        let (bg_pos, bg_size) = compute_background_position_and_background_size(
            bg_styles,
            origin_rect.width() / self.scale,
            origin_rect.height() / self.scale,
            idx,
            BackgroundSizeComputeMode::Size(image_width as f32, image_height as f32),
        );

        let bg_pos_x = bg_pos.x * self.scale;
        let bg_pos_y = bg_pos.y * self.scale;
        let bg_size = bg_size * self.scale;
        if bg_size.width <= 0.0 || bg_size.height <= 0.0 {
            return;
        }

        let x_ratio = bg_size.width / image_width;
        let y_ratio = bg_size.height / image_height;

        let BackgroundRepeat(repeat_x, repeat_y) = *get_cyclic(&bg_styles.background_repeat.0, idx);
        let x_extend = match repeat_x {
            Repeat | Round => peniko::Extend::Repeat,
            Space | NoRepeat => peniko::Extend::Pad,
        };
        let y_extend = match repeat_y {
            Repeat | Round => peniko::Extend::Repeat,
            Space | NoRepeat => peniko::Extend::Pad,
        };
        let peniko_img = to_peniko_image_with_extend(image_data, quality, x_extend, y_extend);

        // Compute element-local translation and fill rect (using `pre_translate` order
        // `self.transform * Affine::translate((tx, ty)) * Affine::scale(...)` so rotated
        // and scaled elements position backgrounds accurately!).
        let (tx, fill_w) = match repeat_x {
            Repeat | Round => {
                let first_x = origin_rect.x0 + bg_pos_x;
                let ext = extend(first_x - clip_rect.x0, bg_size.width);
                let start_x = clip_rect.x0 - ext;
                (start_x, (clip_rect.x1 - start_x) / x_ratio)
            }
            Space => (origin_rect.x0, image_width),
            NoRepeat => (origin_rect.x0 + bg_pos_x, image_width),
        };
        let (ty, fill_h) = match repeat_y {
            Repeat | Round => {
                let first_y = origin_rect.y0 + bg_pos_y;
                let ext = extend(first_y - clip_rect.y0, bg_size.height);
                let start_y = clip_rect.y0 - ext;
                (start_y, (clip_rect.y1 - start_y) / y_ratio)
            }
            Space => (origin_rect.y0, image_height),
            NoRepeat => (origin_rect.y0 + bg_pos_y, image_height),
        };

        if matches!(repeat_x, Space) || matches!(repeat_y, Space) {
            let (width_count, width_gap, base_x) = if matches!(repeat_x, Space) {
                let (c, g) = compute_space_count_and_gap(origin_rect.width(), bg_size.width);
                (c, g, origin_rect.x0 + if c == 1 { bg_pos_x } else { 0.0 })
            } else {
                (1, 0.0, tx)
            };
            let (height_count, height_gap, base_y) = if matches!(repeat_y, Space) {
                let (c, g) = compute_space_count_and_gap(origin_rect.height(), bg_size.height);
                (c, g, origin_rect.y0 + if c == 1 { bg_pos_y } else { 0.0 })
            } else {
                (1, 0.0, ty)
            };

            for hc in 0..height_count {
                for wc in 0..width_count {
                    let tile_x = base_x + wc as f64 * width_gap;
                    let tile_y = base_y + hc as f64 * height_gap;
                    let transform = self.transform
                        * Affine::translate((tile_x, tile_y))
                        * Affine::scale_non_uniform(x_ratio, y_ratio);
                    scene.fill(
                        peniko::Fill::NonZero,
                        transform,
                        peniko_img.as_ref(),
                        None,
                        &Rect::new(0.0, 0.0, fill_w, fill_h),
                    );
                }
            }
        } else {
            let transform = self.transform
                * Affine::translate((tx, ty))
                * Affine::scale_non_uniform(x_ratio, y_ratio);
            scene.fill(
                peniko::Fill::NonZero,
                transform,
                peniko_img.as_ref(),
                None,
                &Rect::new(0.0, 0.0, fill_w, fill_h),
            );
        }
    }

    fn draw_gradient_bg(
        &self,
        scene: &mut (impl PaintScene + crate::tinyskia::BlurLayer),
        gradient: &StyloGradient,
        idx: usize,
        background_clip: StyloBackgroundClip,
    ) {
        use BackgroundRepeatKeyword::*;

        let bg_styles = &self.style.get_background();

        let background_origin = *get_cyclic(&bg_styles.background_origin.0, idx);
        let origin_rect = self.resolve_bg_origin_rect(background_origin, idx);

        let (bg_pos, bg_size) = compute_background_position_and_background_size(
            bg_styles,
            origin_rect.width() / self.scale,
            origin_rect.height() / self.scale,
            idx,
            BackgroundSizeComputeMode::Auto,
        );

        let bg_pos_x = bg_pos.x * self.scale;
        let bg_pos_y = bg_pos.y * self.scale;
        let bg_size = bg_size * self.scale;

        let BackgroundRepeat(repeat_x, repeat_y) = get_cyclic(&bg_styles.background_repeat.0, idx);

        let transform = self.transform;
        let (origin_rect, transform, width_count, width_gap) = match repeat_x {
            Repeat | Round => {
                let (origin_rect, extend_width, count) = if (background_clip, background_origin)
                    == (
                        StyloBackgroundClip::BorderBox,
                        StyloBackgroundOrigin::PaddingBox,
                    ) {
                    let extend_width = extend(self.frame.border_width.x0 + bg_pos_x, bg_size.width);

                    let width = self.frame.border_box.width() + extend_width;
                    let count = (width / bg_size.width).ceil() as u32;

                    let origin_rect = Rect::from_origin_size(
                        Point::new(self.frame.border_box.x0, origin_rect.y0),
                        Size::new(bg_size.width, origin_rect.height()),
                    );

                    (origin_rect, extend_width, count)
                } else if (background_clip, background_origin)
                    == (
                        StyloBackgroundClip::BorderBox,
                        StyloBackgroundOrigin::ContentBox,
                    )
                {
                    let extend_width = extend(
                        self.frame.border_width.x0 + self.frame.padding_width.x0 + bg_pos_x,
                        bg_size.width,
                    );
                    let width = self.frame.border_box.width() + extend_width;
                    let count = (width / bg_size.width).ceil() as u32;

                    let origin_rect = Rect::from_origin_size(
                        Point::new(self.frame.border_box.x0, origin_rect.y0),
                        Size::new(bg_size.width, origin_rect.height()),
                    );

                    (origin_rect, extend_width, count)
                } else if (background_clip, background_origin)
                    == (
                        StyloBackgroundClip::PaddingBox,
                        StyloBackgroundOrigin::ContentBox,
                    )
                {
                    let extend_width =
                        extend(self.frame.padding_width.x0 + bg_pos_x, bg_size.width);
                    let width = self.frame.padding_box.width() + extend_width;
                    let count = (width / bg_size.width).ceil() as u32;

                    let origin_rect = Rect::from_origin_size(
                        Point::new(self.frame.padding_box.x0, origin_rect.y0),
                        Size::new(bg_size.width, origin_rect.height()),
                    );

                    (origin_rect, extend_width, count)
                } else {
                    let extend_width = extend(bg_pos_x, bg_size.width);
                    let width = origin_rect.width() + extend_width;
                    let count = (width / bg_size.width).ceil() as u32;
                    let origin_rect =
                        origin_rect.with_size(Size::new(bg_size.width, origin_rect.height()));

                    (origin_rect, extend_width, count)
                };

                let transform = transform.pre_translate(Vec2 {
                    x: origin_rect.x0 - extend_width,
                    y: 0.0,
                });

                (origin_rect, transform, count, bg_size.width)
            }
            Space => {
                let (count, gap) = compute_space_count_and_gap(origin_rect.width(), bg_size.width);

                let transform = transform.pre_translate(Vec2 {
                    x: origin_rect.x0 + if count == 1 { bg_pos_x } else { 0.0 },
                    y: 0.0,
                });

                let origin_rect =
                    origin_rect.with_size(Size::new(bg_size.width, origin_rect.height()));

                (origin_rect, transform, count, gap)
            }
            NoRepeat => {
                let transform = transform.pre_translate(Vec2 {
                    x: origin_rect.x0 + bg_pos_x,
                    y: 0.0,
                });

                let origin_rect =
                    origin_rect.with_size(Size::new(bg_size.width, origin_rect.height()));

                (origin_rect, transform, 1, 0.0)
            }
        };
        let (origin_rect, transform, height_count, height_gap) = match repeat_y {
            Repeat | Round => {
                let (origin_rect, extend_height, count) = if (background_clip, background_origin)
                    == (
                        StyloBackgroundClip::BorderBox,
                        StyloBackgroundOrigin::PaddingBox,
                    ) {
                    let extend_height =
                        extend(self.frame.border_width.y0 + bg_pos_y, bg_size.height);
                    let height = self.frame.border_box.height() + extend_height;
                    let count = (height / bg_size.height).ceil() as u32;

                    let origin_rect = Rect::from_origin_size(
                        Point::new(origin_rect.x0, self.frame.border_box.y0),
                        Size::new(origin_rect.width(), bg_size.height),
                    );

                    (origin_rect, extend_height, count)
                } else if (background_clip, background_origin)
                    == (
                        StyloBackgroundClip::BorderBox,
                        StyloBackgroundOrigin::ContentBox,
                    )
                {
                    let extend_height = extend(
                        self.frame.border_width.y0 + self.frame.padding_width.y0 + bg_pos_y,
                        bg_size.height,
                    );
                    let height = self.frame.border_box.height() + extend_height;
                    let count = (height / bg_size.height).ceil() as u32;

                    let origin_rect = Rect::from_origin_size(
                        Point::new(origin_rect.x0, self.frame.border_box.y0),
                        Size::new(origin_rect.width(), bg_size.height),
                    );

                    (origin_rect, extend_height, count)
                } else if (background_clip, background_origin)
                    == (
                        StyloBackgroundClip::PaddingBox,
                        StyloBackgroundOrigin::ContentBox,
                    )
                {
                    let extend_height =
                        extend(self.frame.padding_width.y0 + bg_pos_y, bg_size.height);
                    let height = self.frame.padding_box.height() + extend_height;
                    let count = (height / bg_size.height).ceil() as u32;

                    let origin_rect = Rect::from_origin_size(
                        Point::new(origin_rect.x0, self.frame.padding_box.y0),
                        Size::new(origin_rect.width(), bg_size.height),
                    );

                    (origin_rect, extend_height, count)
                } else {
                    let extend_height = extend(bg_pos_y, bg_size.height);
                    let height = origin_rect.height() + extend_height;
                    let count = (height / bg_size.height).ceil() as u32;
                    let origin_rect =
                        origin_rect.with_size(Size::new(origin_rect.width(), bg_size.height));

                    (origin_rect, extend_height, count)
                };

                let transform = transform.pre_translate(Vec2 {
                    x: 0.0,
                    y: origin_rect.y0 - extend_height,
                });

                (origin_rect, transform, count, bg_size.height)
            }
            Space => {
                let (count, gap) =
                    compute_space_count_and_gap(origin_rect.height(), bg_size.height);

                let transform = transform.pre_translate(Vec2 {
                    x: 0.0,
                    y: origin_rect.y0 + if count == 1 { bg_pos_y } else { 0.0 },
                });

                let origin_rect =
                    origin_rect.with_size(Size::new(origin_rect.width(), bg_size.height));

                (origin_rect, transform, count, gap)
            }
            NoRepeat => {
                let transform = transform.pre_translate(Vec2 {
                    x: 0.0,
                    y: origin_rect.y0 + bg_pos_y,
                });

                let origin_rect =
                    origin_rect.with_size(Size::new(origin_rect.width(), bg_size.height));
                (origin_rect, transform, 1, 0.0)
            }
        };

        // Guard against a DEGENERATE tile, which is the real hazard behind
        // https://wpt.live/css/css-backgrounds/background-size/background-size-near-zero-gradient.html:
        // a background-size rounding to zero makes the tile advance zero, and the
        // tile count explode without ever covering the element.
        //
        // A flat `> 500 { return }` cap used to stand here, which silently dropped
        // legitimate small-tile patterns: `background-size:24px 24px` over the
        // hero is ~45x25 = 1125 tiles, so the entire dot-grid painted nothing.
        // Tiles are tiny fills, so a large count is cheap; a zero-size one is not
        // slow but infinite.
        let advances_ok = width_gap.is_finite()
            && height_gap.is_finite()
            && (width_count == 1 || width_gap > 0.0)
            && (height_count == 1 || height_gap > 0.0);
        if !advances_ok {
            return;
        }
        // Sanity bound far above any real pattern, so a pathological page cannot
        // spend unbounded time here. Chosen to comfortably cover a full-page
        // 1px-tiled background at 4K (about 8.3M) being refused, while every
        // plausible decorative pattern passes.
        const MAX_TILES: u32 = 100_000;
        if width_count.saturating_mul(height_count) > MAX_TILES {
            return;
        }

        let origin_rect = Rect::new(0.0, 0.0, origin_rect.width(), origin_rect.height());
        let bounding_box = self.frame.border_box.bounding_box();
        let current_color = self.style.clone_color();

        let (gradient, gradient_transform) = to_peniko_gradient(
            gradient,
            origin_rect,
            bounding_box,
            self.scale,
            &current_color,
        );
        let brush = anyrender::Paint::Gradient(&gradient);

        // Clamp tiled gradient loop to visible viewport/clip bounds when axis-aligned.
        let (mut wc_start, mut wc_end) = (0u32, width_count);
        let (mut hc_start, mut hc_end) = (0u32, height_count);
        let c = transform.as_coeffs();
        if (width_count > 1 || height_count > 1)
            && c[1].abs() < 1e-4
            && c[2].abs() < 1e-4
            && c[0] > 0.0
            && c[3] > 0.0
        {
            let vp_x0 = self.context.initial_x * self.scale;
            let vp_y0 = self.context.initial_y * self.scale;
            let (mut vx0, mut vy0, mut vx1, mut vy1) = (
                vp_x0,
                vp_y0,
                vp_x0 + self.context.width as f64,
                vp_y0 + self.context.height as f64,
            );
            if let Some((cx0, cy0, cx1, cy1)) = scene.clip_bounds() {
                vx0 = vx0.max(cx0);
                vy0 = vy0.max(cy0);
                vx1 = vx1.min(cx1);
                vy1 = vy1.min(cy1);
            }
            if vx1 <= vx0 || vy1 <= vy0 {
                return;
            }
            let local_x0 = (vx0 - c[4]) / c[0];
            let local_x1 = (vx1 - c[4]) / c[0];
            let local_y0 = (vy0 - c[5]) / c[3];
            let local_y1 = (vy1 - c[5]) / c[3];
            if width_count > 1 && width_gap > 0.0 {
                let s = ((local_x0 - origin_rect.width()) / width_gap).floor();
                let e = (local_x1 / width_gap).ceil();
                wc_start = (s.max(0.0) as u32).min(width_count);
                wc_end = (e.max(0.0) as u32).min(width_count);
            }
            if height_count > 1 && height_gap > 0.0 {
                let s = ((local_y0 - origin_rect.height()) / height_gap).floor();
                let e = (local_y1 / height_gap).ceil();
                hc_start = (s.max(0.0) as u32).min(height_count);
                hc_end = (e.max(0.0) as u32).min(height_count);
            }
        }

        for hc in hc_start..hc_end {
            for wc in wc_start..wc_end {
                let transform = transform.pre_translate(Vec2 {
                    x: wc as f64 * width_gap,
                    y: hc as f64 * height_gap,
                });

                scene.fill(
                    peniko::Fill::NonZero,
                    transform,
                    brush.clone(),
                    gradient_transform,
                    &origin_rect,
                );
            }
        }
    }

    /// Direct-fill fast path for a single gradient tile that completely covers
    /// `clip_shape`, avoiding pushing a `RoundedPath` clip layer + 1 MB mask.
    fn try_draw_gradient_bg_direct(
        &self,
        scene: &mut (impl PaintScene + crate::tinyskia::BlurLayer),
        gradient: &style::values::computed::image::Gradient,
        idx: usize,
        background_clip: StyloBackgroundClip,
        clip_shape: &impl kurbo::Shape,
    ) -> bool {
        let bg_styles = &self.style.get_background();
        let background_origin = *get_cyclic(&bg_styles.background_origin.0, idx);
        let origin_rect = self.resolve_bg_origin_rect(background_origin, idx);
        let clip_rect = match background_clip {
            StyloBackgroundClip::BorderBox | StyloBackgroundClip::Text => self.frame.border_box,
            StyloBackgroundClip::PaddingBox => self.frame.padding_box,
            StyloBackgroundClip::ContentBox => self.frame.content_box,
        };
        let (bg_pos, bg_size) = compute_background_position_and_background_size(
            bg_styles,
            origin_rect.width() / self.scale,
            origin_rect.height() / self.scale,
            idx,
            BackgroundSizeComputeMode::Auto,
        );
        let tile_x0 = origin_rect.x0 + bg_pos.x * self.scale;
        let tile_y0 = origin_rect.y0 + bg_pos.y * self.scale;
        let tile_w = bg_size.width * self.scale;
        let tile_h = bg_size.height * self.scale;
        if !tile_w.is_finite() || !tile_h.is_finite() || tile_w <= 0.0 || tile_h <= 0.0 {
            return false;
        }
        // Only bypass the clip layer when this single tile fully covers `clip_rect`.
        if tile_x0 > clip_rect.x0 + 0.5
            || tile_y0 > clip_rect.y0 + 0.5
            || (tile_x0 + tile_w) < clip_rect.x1 - 0.5
            || (tile_y0 + tile_h) < clip_rect.y1 - 0.5
        {
            return false;
        }
        let local_rect = Rect::new(0.0, 0.0, tile_w, tile_h);
        let bounding_box = self.frame.border_box.bounding_box();
        let current_color = self.style.clone_color();
        let (peniko_grad, grad_xform) = to_peniko_gradient(
            gradient,
            local_rect,
            bounding_box,
            self.scale,
            &current_color,
        );
        let brush = anyrender::Paint::Gradient(&peniko_grad);
        let brush_xform = Affine::translate((tile_x0, tile_y0))
            * grad_xform.unwrap_or(Affine::IDENTITY);
        scene.fill(
            peniko::Fill::NonZero,
            self.transform,
            brush,
            Some(brush_xform),
            clip_shape,
        );
        true
    }
}

fn compute_background_position_and_background_size(
    background: &Background,
    container_w: f64,
    container_h: f64,
    bg_idx: usize,
    size_mode: BackgroundSizeComputeMode,
) -> (Point, Size) {
    use BackgroundRepeatKeyword::*;

    let raw_size = compute_background_size(
        background,
        container_w as f32,
        container_h as f32,
        bg_idx,
        size_mode,
    );

    let BackgroundRepeat(repeat_x, repeat_y) = get_cyclic(&background.background_repeat.0, bg_idx);

    // CSS Backgrounds 3 §3.6: apply `round` size adjustment BEFORE resolving
    // `background-position`, and scale the other axis proportionally if its size is `auto`.
    let bg_size = if matches!(repeat_x, Round) && matches!(repeat_y, Round) {
        let width = if raw_size.width > 0.0 {
            container_w / (container_w / raw_size.width).round().max(1.0)
        } else {
            raw_size.width
        };
        let height = if raw_size.height > 0.0 {
            container_h / (container_h / raw_size.height).round().max(1.0)
        } else {
            raw_size.height
        };
        Size::new(width, height)
    } else if matches!(repeat_x, Round) && raw_size.width > 0.0 {
        let width = container_w / (container_w / raw_size.width).round().max(1.0);
        let height = if matches!(
            get_cyclic(&background.background_size.0, bg_idx),
            style::values::computed::BackgroundSize::ExplicitSize {
                height: style::values::generics::length::GenericLengthPercentageOrAuto::Auto,
                ..
            }
        ) {
            raw_size.height * (width / raw_size.width)
        } else {
            raw_size.height
        };
        Size::new(width, height)
    } else if matches!(repeat_y, Round) && raw_size.height > 0.0 {
        let height = container_h / (container_h / raw_size.height).round().max(1.0);
        let width = if matches!(
            get_cyclic(&background.background_size.0, bg_idx),
            style::values::computed::BackgroundSize::ExplicitSize {
                width: style::values::generics::length::GenericLengthPercentageOrAuto::Auto,
                ..
            }
        ) {
            raw_size.width * (height / raw_size.height)
        } else {
            raw_size.width
        };
        Size::new(width, height)
    } else {
        raw_size
    };

    let bg_pos = compute_background_position(
        background,
        bg_idx,
        (container_w - bg_size.width) as f32,
        (container_h - bg_size.height) as f32,
    );

    (bg_pos, bg_size)
}

#[inline]
fn compute_background_position(
    background: &Background,
    bg_idx: usize,
    width: f32,
    height: f32,
) -> Point {
    use style::values::computed::Length;

    let bg_pos_x = get_cyclic(&background.background_position_x.0, bg_idx)
        .resolve(Length::new(width))
        .px() as f64;
    let bg_pos_y = get_cyclic(&background.background_position_y.0, bg_idx)
        .resolve(Length::new(height))
        .px() as f64;

    Point::new(bg_pos_x, bg_pos_y)
}

fn compute_background_size(
    background: &Background,
    container_w: f32,
    container_h: f32,
    bg_idx: usize,
    mode: BackgroundSizeComputeMode,
) -> kurbo::Size {
    use style::values::computed::{BackgroundSize, Length};
    use style::values::generics::length::GenericLengthPercentageOrAuto as Lpa;

    let bg_size = get_cyclic(&background.background_size.0, bg_idx);

    let (width, height): (f32, f32) = match bg_size {
        BackgroundSize::ExplicitSize { width, height } => {
            let width = width.map(|w| w.0.resolve(Length::new(container_w)));
            let height = height.map(|h| h.0.resolve(Length::new(container_h)));

            match (width, height) {
                (Lpa::LengthPercentage(width), Lpa::LengthPercentage(height)) => {
                    let width = width.px();
                    let height = height.px();
                    match mode {
                        BackgroundSizeComputeMode::Auto => (width, height),
                        BackgroundSizeComputeMode::Size(_, _) => (width, height),
                    }
                }
                (Lpa::LengthPercentage(width), Lpa::Auto) => {
                    let width = width.px();
                    let height = match mode {
                        BackgroundSizeComputeMode::Auto => container_h,
                        BackgroundSizeComputeMode::Size(bg_w, bg_h) => bg_h / bg_w * width,
                    };
                    (width, height)
                }
                (Lpa::Auto, Lpa::LengthPercentage(height)) => {
                    let height = height.px();
                    let width = match mode {
                        BackgroundSizeComputeMode::Auto => container_w,
                        BackgroundSizeComputeMode::Size(bg_w, bg_h) => bg_w / bg_h * height,
                    };
                    (width, height)
                }
                (Lpa::Auto, Lpa::Auto) => match mode {
                    BackgroundSizeComputeMode::Auto => (container_w, container_h),
                    BackgroundSizeComputeMode::Size(bg_w, bg_h) => (bg_w, bg_h),
                },
            }
        }
        BackgroundSize::Cover => match mode {
            BackgroundSizeComputeMode::Auto => (container_w, container_h),
            BackgroundSizeComputeMode::Size(bg_w, bg_h) => {
                let x_ratio = container_w / bg_w;
                let y_ratio = container_h / bg_h;
                let ratio = x_ratio.max(y_ratio);
                (bg_w * ratio, bg_h * ratio)
            }
        },
        BackgroundSize::Contain => match mode {
            BackgroundSizeComputeMode::Auto => (container_w, container_h),
            BackgroundSizeComputeMode::Size(bg_w, bg_h) => {
                let x_ratio = container_w / bg_w;
                let y_ratio = container_h / bg_h;
                let ratio = x_ratio.min(y_ratio);
                (bg_w * ratio, bg_h * ratio)
            }
        },
    };

    kurbo::Size {
        width: width as f64,
        height: height as f64,
    }
}

enum BackgroundSizeComputeMode {
    Auto,
    Size(f32, f32),
}

#[inline]
fn compute_space_count_and_gap(bg_size: f64, size: f64) -> (u32, f64) {
    if !size.is_finite() || size <= 0.0 || !bg_size.is_finite() || bg_size <= 0.0 {
        return (1, 0.0);
    }
    let modulo = bg_size % size;
    let count = (((bg_size - modulo) / size) as u32).clamp(1, 256);
    let gap = if count > 1 {
        modulo / (count - 1) as f64
    } else {
        0.0
    } + size;

    (count, gap)
}

#[inline]
fn get_cyclic<T>(values: &[T], layer_index: usize) -> &T {
    &values[layer_index % values.len()]
}

#[inline]
fn extend(offset: f64, length: f64) -> f64 {
    let extend_length = offset % length;
    if extend_length > 0.0 {
        length - extend_length
    } else {
        -extend_length
    }
}
