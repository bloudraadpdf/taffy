//! Alignment of tracks and final positioning of items
use super::types::GridTrack;
use super::util::sum_f64;
use crate::compute::common::alignment::{
    apply_alignment_fallback, compute_alignment_offset, resolve_self_alignment_safety,
};
use crate::geometry::{AbsoluteAxis, InBothAbsAxis, Line, Point, Rect, Size};
use crate::style::{
    AlignContent, AlignItems, AlignItemsKeyword, AlignSelf, AvailableSpace, CoreStyle, GridItemStyle, Position,
};
use crate::tree::{
    InlinePercentageBasis, Layout, LayoutInput, LayoutPartialTreeExt, NodeId, RequestedAxis, RunMode, SizingMode,
};
use crate::util::sys::f32_max;
use crate::util::{MaybeMath, MaybeResolve, ResolveOrZero};

#[cfg(feature = "content_size")]
use crate::compute::common::content_size::compute_content_size_contribution;
use crate::{BoxSizing, Direction, LayoutGridContainer};

/// Align the grid tracks within the grid according to the align-content (rows) or
/// justify-content (columns) property. This only does anything if the size of the
/// grid is not equal to the size of the grid container in the axis being aligned.
pub(super) fn align_tracks(
    grid_container_content_box_size: f32,
    padding: Line<f32>,
    border: Line<f32>,
    tracks: &mut [GridTrack],
    track_alignment_style: AlignContent,
    axis_is_reversed: bool,
) {
    let used_size = sum_f64(tracks.iter().map(|track| track.base_size));
    let free_space = grid_container_content_box_size - used_size;
    let origin = padding.start + border.start;

    // Count the number of non-collapsed tracks (not counting gutters)
    let num_tracks = tracks.iter().skip(1).step_by(2).filter(|track| !track.is_collapsed).count();

    // Grid layout treats gaps as full tracks rather than applying them at alignment so we
    // simply pass zero here. Grid layout is never reversed.
    let gap = 0.0;
    let layout_is_reversed = false;
    let track_alignment = apply_alignment_fallback(free_space, num_tracks, track_alignment_style);
    let track_alignment = if axis_is_reversed { track_alignment.reversed() } else { track_alignment };

    // If every track is collapsed then no track receives the alignment offset below, but the
    // grid's lines should still be aligned within the container (e.g. at the inline-start edge
    // for RTL), so apply the offset to the origin instead.
    let empty_grid_offset = if num_tracks == 0 {
        compute_alignment_offset(free_space, num_tracks, gap, track_alignment, layout_is_reversed, true)
    } else {
        0.0
    };

    // Compute offsets
    // The offsets accumulate in `f64`, so each track line keeps the exact sum of the sizes before it
    let mut total_offset = f64::from(origin + empty_grid_offset);
    let mut seen_non_collapsed_track = false;
    tracks.iter_mut().enumerate().for_each(|(i, track)| {
        // Odd tracks are gutters (but slices are zero-indexed, so odd tracks have even indices)
        let is_gutter = i % 2 == 0;
        let is_non_collapsed_track = !is_gutter && !track.is_collapsed;

        // Alignment offsets should be applied only to non-collapsed tracks.
        let is_first = is_non_collapsed_track && !seen_non_collapsed_track;

        let offset = if is_non_collapsed_track {
            compute_alignment_offset(free_space, num_tracks, gap, track_alignment, layout_is_reversed, is_first)
        } else {
            0.0
        };

        track.offset = (total_offset + f64::from(offset)) as f32;
        total_offset += f64::from(offset) + f64::from(track.base_size);
        if is_non_collapsed_track {
            seen_non_collapsed_track = true;
        }
    });
}

/// The final box of a grid item
pub(super) struct AlignedItem {
    /// The contribution of the item to the content size of the grid
    pub(super) content_size_contribution: Size<f32>,
    /// The position of the border box of the item
    pub(super) location: Point<f32>,
    /// The size of the border box of the item
    pub(super) size: Size<f32>,
    /// The first and the last baselines of the item, from the start of its border box
    pub(super) baselines: Line<Point<Option<f32>>>,
}

/// Align and size a grid item into it's final position
#[allow(clippy::too_many_arguments)]
pub(super) fn align_and_position_item(
    tree: &mut impl LayoutGridContainer,
    node: NodeId,
    order: u32,
    grid_area: Rect<f32>,
    item_inline_axis: AbsoluteAxis,
    container_alignment_styles: InBothAbsAxis<Option<AlignItems>>,
    baseline_shim: Rect<f32>,
    direction: Direction,
    container_border_box_width: f32,
    container_border: Rect<f32>,
) -> AlignedItem {
    let grid_area_size = Size { width: grid_area.right - grid_area.left, height: grid_area.bottom - grid_area.top };
    let item_inline_size = grid_area_size.get_abs(item_inline_axis);
    let edge_basis = Some(item_inline_size);

    let style = tree.get_grid_child_style(node);

    let overflow = style.overflow();
    let scrollbar_size = crate::compute::scrollbar_gutters(&style).sum_axes();
    let aspect_ratio = style.aspect_ratio();
    // Resolve writing-mode-relative self-start/self-end keywords against the item's own
    // direction. The horizontal axis is the inline axis (Taffy only supports horizontal-tb);
    // the vertical (block) axis resolves them to plain start/end.
    let item_direction = style.direction();
    let justify_self = style.justify_self().map(|align| align.resolve_self_relative(item_direction, direction, true));
    let align_self = style.align_self().map(|align| align.resolve_self_relative(item_direction, direction, false));
    let container_alignment_styles = InBothAbsAxis {
        horizontal: container_alignment_styles
            .horizontal
            .map(|align| align.resolve_self_relative(item_direction, direction, true)),
        vertical: container_alignment_styles
            .vertical
            .map(|align| align.resolve_self_relative(item_direction, direction, false)),
    };

    let position = style.position();
    let inset_horizontal = style
        .inset()
        .horizontal_components()
        .map(|size| size.resolve_to_option(grid_area_size.width, |val, basis| tree.calc(val, basis)));
    let inset_vertical = style
        .inset()
        .vertical_components()
        .map(|size| size.resolve_to_option(grid_area_size.height, |val, basis| tree.calc(val, basis)));
    let padding = style.padding().map(|p| p.resolve_or_zero(edge_basis, |val, basis| tree.calc(val, basis)));
    let border = style.border().map(|p| p.resolve_or_zero(edge_basis, |val, basis| tree.calc(val, basis)));
    let padding_border_size = (padding + border).sum_axes();

    let box_sizing_adjustment =
        if style.box_sizing() == BoxSizing::ContentBox { padding_border_size } else { Size::ZERO };

    let inherent_size = style
        .size()
        .maybe_resolve(grid_area_size, |val, basis| tree.calc(val, basis))
        .maybe_apply_aspect_ratio(aspect_ratio)
        .maybe_add(box_sizing_adjustment);
    let min_size = style
        .min_size()
        .maybe_resolve(grid_area_size, |val, basis| tree.calc(val, basis))
        .maybe_add(box_sizing_adjustment)
        .or(padding_border_size.map(Some))
        .maybe_max(padding_border_size)
        .maybe_apply_aspect_ratio(aspect_ratio);
    let max_size = style
        .max_size()
        .maybe_resolve(grid_area_size, |val, basis| tree.calc(val, basis))
        .maybe_apply_aspect_ratio(aspect_ratio)
        .maybe_add(box_sizing_adjustment);

    // Resolve default alignment styles if they are set on neither the parent or the node itself
    // Note: if the child has a preferred aspect ratio but neither width or height are set, then the width is stretched
    // and the then height is calculated from the width according the aspect ratio
    // See: https://www.w3.org/TR/css-grid-1/#grid-item-sizing
    let intrinsic_preferred_size = style.intrinsic_preferred_size();
    let alignment_styles = InBothAbsAxis {
        horizontal: justify_self.or(container_alignment_styles.horizontal).unwrap_or_else(|| {
            if inherent_size.width.is_some() || intrinsic_preferred_size.width {
                AlignSelf::START
            } else {
                AlignSelf::STRETCH
            }
        }),
        vertical: align_self.or(container_alignment_styles.vertical).unwrap_or_else(|| {
            if inherent_size.height.is_some() || intrinsic_preferred_size.height || aspect_ratio.is_some() {
                AlignSelf::START
            } else {
                AlignSelf::STRETCH
            }
        }),
    };

    // Both physical margin axes resolve against the logical inline size of the grid area.
    let margin =
        style.margin().map(|margin| margin.resolve_to_option(item_inline_size, |val, basis| tree.calc(val, basis)));

    let grid_area_minus_item_margins_size = Size {
        width: grid_area_size.width.maybe_sub(margin.left).maybe_sub(margin.right)
            - baseline_shim.left
            - baseline_shim.right,
        height: grid_area_size.height.maybe_sub(margin.top).maybe_sub(margin.bottom)
            - baseline_shim.top
            - baseline_shim.bottom,
    };

    // If node is absolutely positioned and width is not set explicitly, then deduce it
    // from left, right and container_content_box if both are set.
    let width = inherent_size.width.or_else(|| {
        // Apply width derived from both the left and right properties of an absolutely
        // positioned element being set
        if position == Position::Absolute {
            if let (Some(left), Some(right)) = (inset_horizontal.start, inset_horizontal.end) {
                return Some(f32_max(grid_area_minus_item_margins_size.width - left - right, 0.0));
            }
        }

        // Apply width based on stretch alignment if:
        //  - Alignment style is "stretch"
        //  - The node is not absolutely positioned
        //  - The node does not have auto margins in this axis.
        if margin.left.is_some()
            && margin.right.is_some()
            && alignment_styles.horizontal == AlignSelf::STRETCH
            && !intrinsic_preferred_size.width
            && position != Position::Absolute
        {
            return Some(grid_area_minus_item_margins_size.width);
        }

        None
    });

    // Reapply aspect ratio after stretch and absolute position width adjustments
    let Size { width, height } = Size { width, height: inherent_size.height }.maybe_apply_aspect_ratio(aspect_ratio);

    let height = height.or_else(|| {
        if position == Position::Absolute {
            if let (Some(top), Some(bottom)) = (inset_vertical.start, inset_vertical.end) {
                return Some(f32_max(grid_area_minus_item_margins_size.height - top - bottom, 0.0));
            }
        }

        // Apply height based on stretch alignment if:
        //  - Alignment style is "stretch"
        //  - The node is not absolutely positioned
        //  - The node does not have auto margins in this axis.
        if margin.top.is_some()
            && margin.bottom.is_some()
            && alignment_styles.vertical == AlignSelf::STRETCH
            && !intrinsic_preferred_size.height
            && position != Position::Absolute
        {
            return Some(grid_area_minus_item_margins_size.height);
        }

        None
    });
    // Reapply aspect ratio after stretch and absolute position height adjustments
    let Size { width, height } = Size { width, height }.maybe_apply_aspect_ratio(aspect_ratio);

    // Clamp size by min and max width/height
    let Size { width, height } = Size { width, height }.maybe_clamp(min_size, max_size);

    // Layout node
    drop(style);

    let mut layout_child = |known_dimensions, run_mode| {
        tree.compute_child_layout(
            node,
            LayoutInput {
                known_dimensions,
                parent_size: grid_area_size.map(Option::Some),
                inline_percentage_basis: InlinePercentageBasis::Explicit(edge_basis),
                available_space: Size {
                    width: grid_area_size.width - baseline_shim.left - baseline_shim.right,
                    height: grid_area_size.height - baseline_shim.top - baseline_shim.bottom,
                }
                .map(AvailableSpace::Definite),
                sizing_mode: SizingMode::InherentSize,
                axis: RequestedAxis::Both,
                run_mode,
                vertical_margins_are_collapsible: Line::FALSE,
            },
        )
    };

    // The final layout lays the item out at its used size, which a size computation finds where the alignment
    // leaves an axis unknown (CSS Grid 2 §6.2, CSS Box Alignment 3 §6). A leaf measures its content without its
    // known sizes in a full layout, so a size that it derives from its other axis (a preferred aspect ratio, CSS
    // Sizing 4 §4.2) exists only in the size computation.
    let size = if width.is_none() || height.is_none() {
        layout_child(Size { width, height }, RunMode::ComputeSize).size.map(Some)
    } else {
        Size { width, height }
    };

    let layout_output = layout_child(size, RunMode::PerformLayout);

    // Resolve final size
    let Size { width, height } = size.unwrap_or(layout_output.size).maybe_clamp(min_size, max_size);

    let (x, x_margin) = align_item_within_area(
        Line { start: grid_area.left, end: grid_area.right },
        justify_self.unwrap_or(alignment_styles.horizontal),
        width,
        position,
        inset_horizontal,
        margin.horizontal_components(),
        Line { start: baseline_shim.left, end: baseline_shim.right },
        direction,
    );
    let (y, y_margin) = align_item_within_area(
        Line { start: grid_area.top, end: grid_area.bottom },
        align_self.unwrap_or(alignment_styles.vertical),
        height,
        position,
        inset_vertical,
        margin.vertical_components(),
        Line { start: baseline_shim.top, end: baseline_shim.bottom },
        Direction::Ltr,
    );

    let resolved_margin = Rect { left: x_margin.start, right: x_margin.end, top: y_margin.start, bottom: y_margin.end };

    tree.set_unrounded_layout(
        node,
        &Layout {
            order,
            location: Point { x, y },
            size: Size { width, height },
            #[cfg(feature = "content_size")]
            content_size: layout_output.content_size,
            scrollbar_size,
            padding,
            border,
            margin: resolved_margin,
        },
    );

    #[cfg(feature = "content_size")]
    let contribution = {
        // Contributions to the container's content size are measured from the container's
        // padding-box origin (mirrored for RTL), matching the scrollable overflow region.
        let contribution_location = if direction.is_rtl() {
            Point { x: container_border_box_width - (x + width) - container_border.right, y: y - container_border.top }
        } else {
            Point { x: x - container_border.left, y: y - container_border.top }
        };
        compute_content_size_contribution(
            contribution_location,
            Size { width, height },
            layout_output.content_size,
            overflow,
        )
    };
    #[cfg(not(feature = "content_size"))]
    let contribution = Size::ZERO;

    AlignedItem {
        content_size_contribution: contribution,
        location: Point { x, y },
        size: Size { width, height },
        baselines: Line { start: layout_output.first_baselines, end: layout_output.last_baselines },
    }
}

/// Align and size a grid item along a single axis
#[allow(clippy::too_many_arguments)]
pub(super) fn align_item_within_area(
    grid_area: Line<f32>,
    alignment_style: AlignSelf,
    resolved_size: f32,
    position: Position,
    inset: Line<Option<f32>>,
    margin: Line<Option<f32>>,
    baseline_shim: Line<f32>,
    direction: Direction,
) -> (f32, Line<f32>) {
    // Calculate grid area dimension in the axis. The baseline shim is an extra margin (CSS Grid 2 §12.5 step 1).
    let non_auto_margin = Line {
        start: margin.start.unwrap_or(0.0) + baseline_shim.start,
        end: margin.end.unwrap_or(0.0) + baseline_shim.end,
    };
    let grid_area_size = f32_max(grid_area.end - grid_area.start, 0.0);
    let free_space = f32_max(grid_area_size - resolved_size - non_auto_margin.sum(), 0.0);

    // Expand auto margins to fill available space
    let auto_margin_count = margin.start.is_none() as u8 + margin.end.is_none() as u8;
    let auto_margin_size = if auto_margin_count > 0 { free_space / auto_margin_count as f32 } else { 0.0 };
    let resolved_margin = Line {
        start: margin.start.unwrap_or(auto_margin_size) + baseline_shim.start,
        end: margin.end.unwrap_or(auto_margin_size) + baseline_shim.end,
    };

    let overflows = resolved_size + non_auto_margin.sum() > grid_area_size;
    let alignment_keyword = resolve_self_alignment_safety(alignment_style, overflows);

    // Compute offset in the axis
    let alignment_based_offset = match alignment_keyword {
        // A first-baseline item aligns to the start, past its baseline shim (CSS Box Alignment 3 §9.3)
        AlignItemsKeyword::Start
        | AlignItemsKeyword::FlexStart
        | AlignItemsKeyword::Baseline
        | AlignItemsKeyword::Stretch => {
            if direction.is_rtl() {
                grid_area_size - resolved_size - resolved_margin.end
            } else {
                resolved_margin.start
            }
        }
        // A last-baseline item aligns to the end, before its baseline shim
        AlignItemsKeyword::End | AlignItemsKeyword::FlexEnd | AlignItemsKeyword::LastBaseline => {
            if direction.is_rtl() {
                resolved_margin.start
            } else {
                grid_area_size - resolved_size - resolved_margin.end
            }
        }
        AlignItemsKeyword::Center => {
            (grid_area_size - resolved_size + resolved_margin.start - resolved_margin.end) / 2.0
        }
        // SelfStart/SelfEnd are resolved to Start/End against the item's own direction in
        // `align_and_position_item`.
        AlignItemsKeyword::SelfStart | AlignItemsKeyword::SelfEnd => unreachable!(),
    };

    let offset_within_area = if position == Position::Absolute {
        match (inset.start, inset.end) {
            (Some(start), Some(end)) => {
                if direction.is_rtl() {
                    grid_area_size - end - resolved_size - non_auto_margin.end
                } else {
                    start + non_auto_margin.start
                }
            }
            (Some(start), None) => start + non_auto_margin.start,
            (None, Some(end)) => grid_area_size - end - resolved_size - non_auto_margin.end,
            (None, None) => alignment_based_offset,
        }
    } else {
        alignment_based_offset
    };

    let mut start = grid_area.start + offset_within_area;
    if position == Position::Relative {
        let relative_inset = if direction.is_rtl() {
            inset.end.map(|pos| -pos).or(inset.start)
        } else {
            inset.start.or(inset.end.map(|pos| -pos))
        };
        start += relative_inset.unwrap_or(0.0);
    }

    (start, resolved_margin)
}
