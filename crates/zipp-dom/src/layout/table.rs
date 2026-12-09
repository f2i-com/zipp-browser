use std::{ops::Range, sync::Arc};

use atomic_refcell::AtomicRefCell;
use markup5ever::local_name;
use style::properties::style_structs::Border;
use style::servo_arc::Arc as ServoArc;
use style::values::specified::box_::{DisplayInside, DisplayOutside};
use style::{
    Atom, computed_values::border_collapse::T as BorderCollapse,
    computed_values::table_layout::T as TableLayout,
};
use taffy::{
    DetailedGridInfo, LayoutPartialTree as _, ResolveOrZero, TrackSizingFunction, style_helpers,
};

use crate::BaseDocument;

use super::damage::{CONSTRUCT_BOX, CONSTRUCT_DESCENDENT, CONSTRUCT_FC};
use super::resolve_calc_value;

pub struct TableTreeWrapper<'doc> {
    pub(crate) doc: &'doc mut BaseDocument,
    pub(crate) ctx: Arc<TableContext>,
}

#[derive(Debug, Clone)]
pub struct TableContext {
    pub style: taffy::Style<Atom>,
    /// Keeps the table's `ComputedValues` alive while `style` holds raw `calc()` pointers.
    _style_owner: ServoArc<style::properties::ComputedValues>,
    pub cells: Vec<TableCell>,
    pub rows: Vec<TableRow>,
    pub computed_grid_info: AtomicRefCell<Option<DetailedGridInfo>>,
    pub border_style: Option<ServoArc<Border>>,
    pub border_collapse: BorderCollapse,
    pub num_cols: u16,
    pub num_rows: u16,
}

#[derive(Debug, Clone)]
pub struct TableCell {
    pub node_id: usize,
    /// 0-based grid column range `[col_start, col_end)`
    pub col_start: u16,
    pub col_end: u16,
    /// 0-based grid row range `[row_start, row_end)`
    pub row_start: u16,
    pub row_end: u16,
    style: taffy::Style<Atom>,
    /// Keeps the cell's `ComputedValues` alive while `style` holds raw `calc()` pointers.
    _style_owner: ServoArc<style::properties::ComputedValues>,
}

#[derive(Debug, Clone)]
pub struct TableRow {
    pub node_id: usize,
    pub row_group_id: Option<usize>,
    pub height: f32,
}

#[inline]
fn effective_border_px(width: app_units::Au, style: style::values::specified::BorderStyle) -> f32 {
    if style.none_or_hidden() {
        0.0
    } else {
        width.to_f32_px()
    }
}

/// Map CSS `vertical-align` on a table cell to Taffy `AlignContent`.
fn cell_vertical_align_to_align_content(
    stylo_style: &style::properties::ComputedValues,
) -> Option<taffy::AlignContent> {
    use style::values::generics::box_::{BaselineShift, BaselineShiftKeyword};
    use style::values::specified::AlignmentBaseline;

    let bx = stylo_style.get_box();
    match bx.clone_baseline_shift() {
        BaselineShift::Keyword(BaselineShiftKeyword::Top) => return Some(taffy::AlignContent::START),
        BaselineShift::Keyword(BaselineShiftKeyword::Bottom) => return Some(taffy::AlignContent::END),
        BaselineShift::Keyword(BaselineShiftKeyword::Center) => return Some(taffy::AlignContent::CENTER),
        _ => {}
    }
    match bx.clone_alignment_baseline() {
        AlignmentBaseline::Middle => Some(taffy::AlignContent::CENTER),
        AlignmentBaseline::TextTop => Some(taffy::AlignContent::START),
        AlignmentBaseline::TextBottom => Some(taffy::AlignContent::END),
        _ => None,
    }
}

fn collect_col_widths(doc: &BaseDocument, node_id: usize, columns: &mut Vec<TrackSizingFunction>) {
    let Some(node) = doc.nodes.get(node_id) else {
        return;
    };
    let Some(display) = node.primary_styles().map(|s| s.clone_display()) else {
        return;
    };
    if display.outside() == DisplayOutside::None {
        return;
    }
    match display.inside() {
        DisplayInside::TableColumnGroup => {
            let children = &node.children;
            if children.is_empty() {
                let span = node
                    .attr(local_name!("span"))
                    .and_then(|v| v.parse::<usize>().ok())
                    .map(|n| n.clamp(1, 1000))
                    .unwrap_or(1);
                let w = node
                    .primary_styles()
                    .map(|s| col_width_to_track(&s))
                    .unwrap_or_else(style_helpers::auto);
                for _ in 0..span {
                    columns.push(w);
                }
            } else {
                for &cid in children {
                    collect_col_widths(doc, cid, columns);
                }
            }
        }
        DisplayInside::TableColumn => {
            let span = node
                .attr(local_name!("span"))
                .and_then(|v| v.parse::<usize>().ok())
                .map(|n| n.clamp(1, 1000))
                .unwrap_or(1);
            let w = node
                .primary_styles()
                .map(|s| col_width_to_track(&s))
                .unwrap_or_else(style_helpers::auto);
            for _ in 0..span {
                columns.push(w);
            }
        }
        _ => {}
    }
}

fn col_width_to_track(stylo_style: &style::properties::ComputedValues) -> TrackSizingFunction {
    let style = crate::stylo_bridge::to_taffy_style(stylo_style);
    match style.size.width.tag() {
        taffy::CompactLength::LENGTH_TAG => style_helpers::length(style.size.width.value()),
        taffy::CompactLength::PERCENT_TAG => style_helpers::percent(style.size.width.value()),
        _ => style_helpers::auto(),
    }
}

fn add_length_to_dimension(
    dim: taffy::LengthPercentage,
    extra: f32,
) -> taffy::LengthPercentage {
    if extra <= 0.0 {
        return dim;
    }
    let raw = dim.into_raw();
    if raw.tag() == taffy::CompactLength::LENGTH_TAG {
        style_helpers::length(raw.value() + extra)
    } else {
        style_helpers::length(extra)
    }
}

/// Whether the `display:table` element at `node_id` has any table parts among
/// its children: row groups, rows, cells or columns.
///
/// CSS wraps a table's other children in anonymous rows and cells. One with no
/// parts at all is therefore a single anonymous cell holding everything, which
/// lays out like a block -- and that is the common case: Wikipedia's image
/// figures (`figure{display:table}` around an image and a caption), clearfix
/// `::after{display:table}`. The table builder only collects real parts, so
/// those came out empty: every Wikipedia article image was a zero-height box.
pub(crate) fn has_table_parts(doc: &BaseDocument, node_id: usize) -> bool {
    doc.nodes[node_id].children.iter().any(|&child| {
        doc.nodes[child].primary_styles().is_some_and(|style| {
            matches!(
                style.clone_display().inside(),
                DisplayInside::TableRowGroup
                    | DisplayInside::TableHeaderGroup
                    | DisplayInside::TableFooterGroup
                    | DisplayInside::TableRow
                    | DisplayInside::TableCell
                    | DisplayInside::TableColumn
                    | DisplayInside::TableColumnGroup
            )
        })
    })
}

pub(crate) fn build_table_context(
    doc: &mut BaseDocument,
    table_root_node_id: usize,
) -> (TableContext, Vec<usize>) {
    let mut cells: Vec<TableCell> = Vec::new();
    let mut rows: Vec<TableRow> = Vec::new();
    let mut row = 0u16;
    let mut col = 0u16;

    let root_node = &mut doc.nodes[table_root_node_id];

    let children = std::mem::take(&mut root_node.children);

    let Some(stylo_styles) = root_node.primary_styles() else {
        panic!("Ignoring table because it has no styles");
    };

    let table_style_owner = (*stylo_styles).clone();
    let mut style = crate::stylo_bridge::to_taffy_style(&stylo_styles);
    style.item_is_table = true;
    style.grid_auto_columns = Vec::new();
    style.grid_auto_rows = Vec::new();

    let is_fixed = match stylo_styles.clone_table_layout() {
        TableLayout::Fixed => true,
        TableLayout::Auto => false,
    };

    let border_collapse = stylo_styles.clone_border_collapse();
    let border_spacing = stylo_styles.clone_border_spacing().0;
    let table_border = stylo_styles.clone_border();

    drop(stylo_styles);

    let mut column_sizes: Vec<taffy::TrackSizingFunction> = Vec::new();
    let mut first_cell_border: Option<ServoArc<Border>> = None;
    let mut max_cols: usize = 0;
    let mut max_collapse_x: f32 = 0.0;
    let mut max_collapse_y: f32 = 0.0;
    let mut occupied: Vec<u16> = Vec::new();

    // Pre-pass 1: collect `<colgroup>` / `<col>` explicit column widths.
    for child_id in children.iter().copied() {
        collect_col_widths(doc, child_id, &mut column_sizes);
    }

    // Pre-pass 2: CSS 2.1 §17.2.1 visual rowgroup ordering (`thead` -> body/rows -> `tfoot`).
    let mut head_groups: Vec<usize> = Vec::new();
    let mut body_items: Vec<usize> = Vec::new();
    let mut foot_groups: Vec<usize> = Vec::new();
    for child_id in children.iter().copied() {
        let disp = doc.nodes[child_id]
            .primary_styles()
            .map(|s| s.clone_display());
        match disp.map(|d| d.inside()) {
            Some(DisplayInside::TableHeaderGroup) => head_groups.push(child_id),
            Some(DisplayInside::TableFooterGroup) => foot_groups.push(child_id),
            _ => body_items.push(child_id),
        }
    }

    for child_id in head_groups
        .into_iter()
        .chain(body_items)
        .chain(foot_groups)
    {
        collect_table_cells(
            doc,
            child_id,
            None,
            border_collapse,
            &mut row,
            &mut col,
            &mut max_cols,
            &mut cells,
            &mut rows,
            &mut column_sizes,
            &mut first_cell_border,
            &mut max_collapse_x,
            &mut max_collapse_y,
            &mut occupied,
        );
    }
    // Never shrink `column_sizes` to the last row's width; always grow monotonically
    // to `max_cols` (the widest row across the entire table).
    let final_cols = max_cols.max(col as usize).max(occupied.len()).max(column_sizes.len());
    let default_col_track = if is_fixed {
        style_helpers::minmax(style_helpers::length(0.0), style_helpers::fr(1.0))
    } else {
        style_helpers::auto()
    };
    if is_fixed {
        for slot in &mut column_sizes {
            if *slot == style_helpers::auto() {
                *slot = default_col_track;
            }
        }
    }
    column_sizes.resize(final_cols, default_col_track);

    style.grid_template_columns = column_sizes.into_iter().map(|dim| dim.into()).collect();
    style.grid_template_rows = vec![style_helpers::auto(); row as usize];

    style.gap = match border_collapse {
        BorderCollapse::Separate => {
            // CSS 2.1 §17.6.1: in separate border model, border-spacing also
            // applies between the table border and the outermost cells.
            let sx = border_spacing.width.px();
            let sy = border_spacing.height.px();
            style.padding.left = add_length_to_dimension(style.padding.left, sx);
            style.padding.right = add_length_to_dimension(style.padding.right, sx);
            style.padding.top = add_length_to_dimension(style.padding.top, sy);
            style.padding.bottom = add_length_to_dimension(style.padding.bottom, sy);
            taffy::Size {
                width: style_helpers::length(sx),
                height: style_helpers::length(sy),
            }
        }
        BorderCollapse::Collapse => {
            // Only count borders whose style is neither `none` nor `hidden`.
            // Using raw `border_*_width` without checking style turned default
            // `medium` (3px) + `none` into phantom 3px gaps on every table.
            taffy::Size {
                width: style_helpers::length(max_collapse_x),
                height: style_helpers::length(max_collapse_y),
            }
        }
    };

    if border_collapse == BorderCollapse::Collapse {
        let tbl_left = effective_border_px(table_border.border_left_width.0, table_border.border_left_style);
        let tbl_right = effective_border_px(table_border.border_right_width.0, table_border.border_right_style);
        let tbl_top = effective_border_px(table_border.border_top_width.0, table_border.border_top_style);
        let tbl_bottom = effective_border_px(table_border.border_bottom_width.0, table_border.border_bottom_style);
        style.border = taffy::Rect {
            left: style_helpers::length(tbl_left.max(max_collapse_x)),
            right: style_helpers::length(tbl_right.max(max_collapse_x)),
            top: style_helpers::length(tbl_top.max(max_collapse_y)),
            bottom: style_helpers::length(tbl_bottom.max(max_collapse_y)),
        };
    }

    let layout_children = cells.iter().map(|cell| cell.node_id).collect();
    let root_node = &mut doc.nodes[table_root_node_id];
    root_node.children = children;

    (
        TableContext {
            style,
            _style_owner: table_style_owner,
            cells,
            rows,
            computed_grid_info: AtomicRefCell::new(None),
            border_collapse,
            border_style: first_cell_border,
            num_cols: final_cols.min(u16::MAX as usize) as u16,
            num_rows: row,
        },
        layout_children,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn collect_table_cells(
    doc: &mut BaseDocument,
    node_id: usize,
    row_group_id: Option<usize>,
    border_collapse: BorderCollapse,
    row: &mut u16,
    col: &mut u16,
    max_cols: &mut usize,
    cells: &mut Vec<TableCell>,
    rows: &mut Vec<TableRow>,
    columns: &mut Vec<TrackSizingFunction>,
    first_cell_border: &mut Option<ServoArc<Border>>,
    max_collapse_x: &mut f32,
    max_collapse_y: &mut f32,
    // Per column, the last row index a `rowspan` keeps that column covered
    // through. Reset per row group (CSS 2.1 §17.5: rowspans never cross groups).
    occupied: &mut Vec<u16>,
) {
    let node = &mut doc.nodes[node_id];

    if !node.is_element() {
        return;
    }

    let Some(display) = node.primary_styles().map(|s| s.clone_display()) else {
        #[cfg(feature = "tracing")]
        tracing::info!("Ignoring table descendent because it has no styles");
        return;
    };

    if display.outside() == DisplayOutside::None {
        node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
        return;
    }

    match display.inside() {
        DisplayInside::TableRowGroup
        | DisplayInside::TableHeaderGroup
        | DisplayInside::TableFooterGroup => {
            // Rowspans cannot cross rowgroup boundaries (HTML §4.9.12).
            let group_start_row = *row;
            let group_start_cell_idx = cells.len();
            occupied.clear();
            let children = std::mem::take(&mut doc.nodes[node_id].children);
            for child_id in children.iter().copied() {
                doc.nodes[child_id]
                    .remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                collect_table_cells(
                    doc,
                    child_id,
                    Some(node_id),
                    border_collapse,
                    row,
                    col,
                    max_cols,
                    cells,
                    rows,
                    columns,
                    first_cell_border,
                    max_collapse_x,
                    max_collapse_y,
                    occupied,
                );
            }
            doc.nodes[node_id].children = children;
            let group_end_row = *row;
            // Clamp any rowspan (including rowspan="0") to this rowgroup's end.
            if group_end_row > group_start_row {
                for cell in &mut cells[group_start_cell_idx..] {
                    if cell.row_end > group_end_row {
                        cell.row_end = group_end_row;
                        let clamped_span = cell.row_end.saturating_sub(cell.row_start).max(1);
                        cell.style.grid_row.end = style_helpers::span(clamped_span);
                    }
                }
            }
            occupied.clear();
        }
        DisplayInside::Contents => {
            let children = std::mem::take(&mut doc.nodes[node_id].children);
            for child_id in children.iter().copied() {
                doc.nodes[child_id]
                    .remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                collect_table_cells(
                    doc,
                    child_id,
                    row_group_id,
                    border_collapse,
                    row,
                    col,
                    max_cols,
                    cells,
                    rows,
                    columns,
                    first_cell_border,
                    max_collapse_x,
                    max_collapse_y,
                    occupied,
                );
            }
            doc.nodes[node_id].children = children;
        }
        DisplayInside::TableRow => {
            node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
            const MAX_TABLE_ROWS: u16 = 16_384;
            if *row >= MAX_TABLE_ROWS {
                return;
            }
            *row = row.saturating_add(1);
            *col = 0;

            rows.push(TableRow {
                node_id,
                row_group_id,
                height: 0.0,
            });

            let children = std::mem::take(&mut doc.nodes[node_id].children);
            for child_id in children.iter().copied() {
                collect_table_cells(
                    doc,
                    child_id,
                    row_group_id,
                    border_collapse,
                    row,
                    col,
                    max_cols,
                    cells,
                    rows,
                    columns,
                    first_cell_border,
                    max_collapse_x,
                    max_collapse_y,
                    occupied,
                );
            }
            doc.nodes[node_id].children = children;
            *max_cols = (*max_cols).max(*col as usize).max(occupied.len());
        }
        DisplayInside::TableCell => {
            // Synthesize an anonymous row when `display: table-cell` appears directly
            // inside `display: table` without an intermediate `<tr>` / `table-row`.
            if *row == 0 {
                *row = 1;
                *col = 0;
            }
            let stylo_style = node.primary_styles().unwrap();
            let colspan: u16 = node
                .attr(local_name!("colspan"))
                .and_then(|val| val.parse::<u16>().ok())
                .map(|n| n.clamp(1, 1000))
                .unwrap_or(1);
            let raw_rowspan: Option<u16> = node
                .attr(local_name!("rowspan"))
                .and_then(|val| val.parse::<u16>().ok());
            // HTML §4.9.12: `rowspan="0"` means span to the end of the rowgroup
            // (clamped when the rowgroup closes above).
            let rowspan: u16 = match raw_rowspan {
                Some(0) => 1000,
                Some(n) => n.clamp(1, 1000),
                None => 1,
            };

            // Step over columns still covered by a rowspan from an earlier row.
            const MAX_TABLE_COLS: usize = 16_384;
            let mut col_idx = *col as usize;
            while col_idx < occupied.len() && col_idx < MAX_TABLE_COLS && occupied[col_idx] >= *row {
                col_idx += 1;
            }
            if col_idx >= MAX_TABLE_COLS {
                return;
            }
            *col = col_idx as u16;
            let cell_style_owner = (*stylo_style).clone();
            let mut style = crate::stylo_bridge::to_taffy_style(&stylo_style);
            let cell_v_align = cell_vertical_align_to_align_content(&stylo_style);
            let cell_border = stylo_style.clone_border();
            drop(stylo_style);

            if let Some(ac) = cell_v_align {
                style.align_content = Some(ac);
                node.style.align_content = Some(ac);
            }

            if first_cell_border.is_none() {
                *first_cell_border = Some(cell_border.clone());
            }

            if border_collapse == BorderCollapse::Collapse {
                let cx = effective_border_px(cell_border.border_left_width.0, cell_border.border_left_style)
                    .max(effective_border_px(cell_border.border_right_width.0, cell_border.border_right_style));
                let cy = effective_border_px(cell_border.border_top_width.0, cell_border.border_top_style)
                    .max(effective_border_px(cell_border.border_bottom_width.0, cell_border.border_bottom_style));
                *max_collapse_x = (*max_collapse_x).max(cx);
                *max_collapse_y = (*max_collapse_y).max(cy);
            }

            // Record explicit column widths for single-column cells (from any row if
            // not already set by `<col>` or an earlier row), honoring `box-sizing`.
            let clamped_colspan = (colspan as usize).min(MAX_TABLE_COLS - col_idx).max(1) as u16;
            let end_col_idx = col_idx + clamped_colspan as usize;
            if columns.len() < end_col_idx {
                columns.resize(end_col_idx, style_helpers::auto());
            }
            if clamped_colspan == 1 && columns[col_idx] == style_helpers::auto() {
                let track = match style.size.width.tag() {
                    taffy::CompactLength::LENGTH_TAG => {
                        let len = style.size.width.value();
                        if style.box_sizing == taffy::BoxSizing::ContentBox {
                            let padding = style.padding.resolve_or_zero(None, resolve_calc_value);
                            let border = if border_collapse == BorderCollapse::Collapse {
                                taffy::Rect::ZERO
                            } else {
                                style.border.resolve_or_zero(None, resolve_calc_value)
                            };
                            style_helpers::length(
                                len + padding.left + padding.right + border.left + border.right,
                            )
                        } else {
                            style_helpers::length(len)
                        }
                    }
                    taffy::CompactLength::PERCENT_TAG => {
                        style_helpers::percent(style.size.width.value())
                    }
                    _ => style_helpers::auto(),
                };
                if track != style_helpers::auto() {
                    columns[col_idx] = track;
                }
            }

            // Zero-out cell borders in BorderCollapse::Collapse (borders are
            // drawn at the table level with per-edge CSS 2.1 §17.6.2.1 conflict resolution).
            if border_collapse == BorderCollapse::Collapse {
                style.border = taffy::Rect::ZERO.map(style_helpers::length);
                node.style.border = taffy::Rect::ZERO.map(style_helpers::length);
            }

            let col_start = *col;
            let col_end = end_col_idx as u16;
            let row_start = row.saturating_sub(1);
            let row_end = row_start.saturating_add(rowspan);

            style.grid_column = taffy::Line {
                start: style_helpers::line(col_start.saturating_add(1).min(i16::MAX as u16) as i16),
                end: style_helpers::span(clamped_colspan),
            };
            style.grid_row = taffy::Line {
                start: style_helpers::line((*row).min(i16::MAX as u16) as i16),
                end: style_helpers::span(rowspan),
            };
            style.size.width = style_helpers::auto();
            cells.push(TableCell {
                node_id,
                col_start,
                col_end,
                row_start,
                row_end,
                style,
                _style_owner: cell_style_owner,
            });

            // Record the coverage so the following rows skip these columns.
            if rowspan > 1 {
                let last_row = (*row).saturating_add(rowspan - 1);
                if occupied.len() < end_col_idx {
                    occupied.resize(end_col_idx, 0);
                }
                for slot in &mut occupied[col_idx..end_col_idx] {
                    *slot = (*slot).max(last_row);
                }
            }

            *col = col_end;
            *max_cols = (*max_cols).max(*col as usize);
        }
        DisplayInside::Flow
        | DisplayInside::FlowRoot
        | DisplayInside::Flex
        | DisplayInside::WebkitBox
        | DisplayInside::Grid => {
            node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
        }
        DisplayInside::TableColumnGroup | DisplayInside::TableColumn | DisplayInside::Table => {
            node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
            //Ignore
        }
        DisplayInside::None => {
            node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
            // Ignore
        }
    }
}

pub struct RangeIter(Range<usize>);

impl Iterator for RangeIter {
    type Item = taffy::NodeId;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().map(taffy::NodeId::from)
    }
}

impl taffy::TraversePartialTree for TableTreeWrapper<'_> {
    type ChildIter<'a>
        = RangeIter
    where
        Self: 'a;

    #[inline(always)]
    fn child_ids(&self, _node_id: taffy::NodeId) -> Self::ChildIter<'_> {
        RangeIter(0..self.ctx.cells.len())
    }

    #[inline(always)]
    fn child_count(&self, _node_id: taffy::NodeId) -> usize {
        self.ctx.cells.len()
    }

    #[inline(always)]
    fn get_child_id(&self, _node_id: taffy::NodeId, index: usize) -> taffy::NodeId {
        index.into()
    }
}
impl taffy::TraverseTree for TableTreeWrapper<'_> {}

impl taffy::LayoutPartialTree for TableTreeWrapper<'_> {
    type CoreContainerStyle<'a>
        = &'a taffy::Style<Atom>
    where
        Self: 'a;

    type CustomIdent = Atom;

    #[inline]
    fn get_core_container_style(&self, _node_id: taffy::NodeId) -> &taffy::Style<Atom> {
        &self.ctx.style
    }

    #[inline]
    fn resolve_calc_value(&self, calc_ptr: *const (), parent_size: f32) -> f32 {
        resolve_calc_value(calc_ptr, parent_size)
    }

    #[inline]
    fn set_unrounded_layout(&mut self, node_id: taffy::NodeId, layout: &taffy::Layout) {
        let node_id = taffy::NodeId::from(self.ctx.cells[usize::from(node_id)].node_id);
        self.doc.set_unrounded_layout(node_id, layout)
    }

    fn compute_child_layout(
        &mut self,
        node_id: taffy::NodeId,
        inputs: taffy::tree::LayoutInput,
    ) -> taffy::LayoutOutput {
        let cell = &self.ctx.cells[usize::from(node_id)];
        let cell_node_id = cell.node_id;
        // Re-apply table-cell layout overrides (`vertical-align` -> `align_content`
        // and `border-collapse: collapse` zeroed cell borders) after `flush_styles_to_layout`
        // so interior cell layout honors them instead of using clobbered defaults.
        if let Some(node) = self.doc.nodes.get_mut(cell_node_id) {
            if let Some(ac) = cell.style.align_content {
                node.style.align_content = Some(ac);
            }
            if self.ctx.border_collapse == BorderCollapse::Collapse {
                node.style.border = taffy::Rect::ZERO.map(style_helpers::length);
            }
        }
        self.doc.compute_child_layout(taffy::NodeId::from(cell_node_id), inputs)
    }
}

impl taffy::LayoutGridContainer for TableTreeWrapper<'_> {
    type GridContainerStyle<'a>
        = &'a taffy::Style<Atom>
    where
        Self: 'a;

    type GridItemStyle<'a>
        = &'a taffy::Style<Atom>
    where
        Self: 'a;

    #[inline]
    fn get_grid_container_style(&self, node_id: taffy::NodeId) -> Self::GridContainerStyle<'_> {
        self.get_core_container_style(node_id)
    }

    #[inline]
    fn get_grid_child_style(&self, child_node_id: taffy::NodeId) -> Self::GridItemStyle<'_> {
        &self.ctx.cells[usize::from(child_node_id)].style
    }

    fn set_detailed_grid_info(
        &mut self,
        _node_id: taffy::NodeId,
        detailed_grid_info: DetailedGridInfo,
    ) {
        *self.ctx.computed_grid_info.borrow_mut() = Some(detailed_grid_info);
    }
}
