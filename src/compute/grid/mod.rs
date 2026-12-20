//! This module is a partial implementation of the CSS Grid Level 1 specification
//! <https://www.w3.org/TR/css-grid-1>
use crate::geometry::{AbsoluteAxis, AbstractAxis, InBothAbsAxis};
use crate::geometry::{Line, Point, Rect, Size};
use crate::style::{AlignItems, AvailableSpace, BaselineGroup, Position, SynthesizedBaseline};
use crate::tree::{Layout, LayoutInput, LayoutOutput, LayoutPartialTreeExt, NodeId, RunMode, SizingMode};
use crate::util::debug::debug_log;
use crate::util::sys::{f32_max, f32_min, GridTrackVec, Vec};
use crate::util::MaybeMath;
use crate::util::{MaybeResolve, ResolveOrZero};
use crate::{
    style_helpers::*, AlignContent, BoxGenerationMode, BoxSizing, CoreStyle, GridContainerStyle, GridItemStyle,
    JustifyContent, LayoutGridContainer, RequestedAxis,
};
use alignment::{align_and_position_item, align_tracks};
use explicit_grid::{compute_explicit_grid_size_in_axis, initialize_grid_tracks};
pub use explicit_grid::{auto_repetition_count, AutoRepeatStrategy, AutoRepetitionTracks};
pub use subgrid::{SubgridAxisTracks, SubgridTracks, SubgridUsedTracks};
use implicit_grid::compute_grid_size_estimate;
use placement::place_grid_items;
use track_sizing::{
    determine_if_item_crosses_flexible_or_intrinsic_tracks, resolve_item_track_indexes, track_sizing_algorithm,
};
use types::{
    subgrid_line_name_repetitions, CellOccupancyMatrix, GridItem, GridItemOrigin, GridTrack,
    IntrinsicContribution, NamedLineResolver, TrackCounts,
};
use util::sum_f64;

#[cfg(feature = "detailed_layout_info")]
use types::GridTrackKind;

pub(crate) use types::{GridCoordinate, GridLine, OriginZeroLine, MAX_GRID_TRACKS, MAX_OZ_LINE, MIN_OZ_LINE};

mod alignment;
mod explicit_grid;
mod implicit_grid;
mod placement;
mod subgrid;
mod track_sizing;
mod types;
mod util;

/// Grid layout algorithm
/// This consists of a few phases:
///   - Resolving the explicit grid
///   - Placing items (which also resolves the implicit grid)
///   - Track (row/column) sizing
///   - Alignment & Final item placement
pub fn compute_grid_layout<Tree: LayoutGridContainer>(
    tree: &mut Tree,
    node: NodeId,
    inputs: LayoutInput,
) -> LayoutOutput {
    let LayoutInput { known_dimensions, parent_size, inline_percentage_basis, available_space, run_mode, .. } = inputs;

    let style = tree.get_grid_container_style(node);
    let direction = style.direction();
    let item_inline_axis = style.grid_item_inline_axis().absolute_axis();
    let synthesized_baselines = style.grid_synthesized_baselines();

    // 1. Compute "available grid space"
    // https://www.w3.org/TR/css-grid-1/#available-grid-space
    let aspect_ratio = style.aspect_ratio();
    let edge_basis = inline_percentage_basis.resolve(parent_size);
    let padding = style.padding().resolve_or_zero(edge_basis, |val, basis| tree.calc(val, basis));
    let border = style.border().resolve_or_zero(edge_basis, |val, basis| tree.calc(val, basis));
    let padding_border = padding + border;
    let padding_border_size = padding_border.sum_axes();
    let box_sizing_adjustment =
        if style.box_sizing() == BoxSizing::ContentBox { padding_border_size } else { Size::ZERO };

    let min_size = style
        .min_size()
        .maybe_resolve(parent_size, |val, basis| tree.calc(val, basis))
        .maybe_apply_aspect_ratio(aspect_ratio)
        .maybe_add(box_sizing_adjustment);
    let max_size = style
        .max_size()
        .maybe_resolve(parent_size, |val, basis| tree.calc(val, basis))
        .maybe_apply_aspect_ratio(aspect_ratio)
        .maybe_add(box_sizing_adjustment)
        .maybe_max(min_size);
    let preferred_size = if inputs.sizing_mode == SizingMode::InherentSize {
        style
            .size()
            .maybe_resolve(parent_size, |val, basis| tree.calc(val, basis))
            .maybe_apply_aspect_ratio(style.aspect_ratio())
            .maybe_add(box_sizing_adjustment)
    } else {
        Size::NONE
    };

    let scrollbar_edges = crate::compute::scrollbar_gutters(&style);
    let content_box_inset = padding + border + scrollbar_edges;

    // A subgridded axis takes the tracks that its parent grid hands over, and does not align them again (CSS Grid 2
    // §9)
    let subgridded = style.grid_subgridded_axes();
    let subgrid_tracks = tree.get_subgrid_tracks(node).unwrap_or_default();
    let inherited = Size {
        width: subgrid_tracks.columns.as_ref().filter(|_| subgridded.width),
        height: subgrid_tracks.rows.as_ref().filter(|_| subgridded.height),
    };

    let align_content = match inherited.height {
        Some(_) => AlignContent::START,
        None => style.align_content().unwrap_or(AlignContent::STRETCH),
    };
    let justify_content = match inherited.width {
        Some(_) => JustifyContent::START,
        None => style.justify_content().unwrap_or(JustifyContent::STRETCH),
    };
    let align_items = style.align_items();
    let justify_items = style.justify_items();

    // Note: we avoid accessing the grid rows/columns methods more than once as this can
    // cause an expensive-ish computation
    let grid_template_columns = style.grid_template_columns();
    let grid_template_rows = style.grid_template_rows();
    let grid_auto_columns = style.grid_auto_columns();
    let grid_auto_rows = style.grid_auto_rows();

    let constrained_available_space = known_dimensions
        .or(preferred_size)
        .map(|size| size.map(AvailableSpace::Definite))
        .unwrap_or(available_space)
        .maybe_clamp(min_size, max_size)
        .maybe_max(padding_border_size);

    let available_grid_space = Size {
        width: constrained_available_space
            .width
            .map_definite_value(|space| space - content_box_inset.horizontal_axis_sum()),
        height: constrained_available_space
            .height
            .map_definite_value(|space| space - content_box_inset.vertical_axis_sum()),
    };

    let outer_node_size =
        known_dimensions.or(preferred_size).maybe_clamp(min_size, max_size).maybe_max(padding_border_size);

    // The track sizing algorithm operates on the grid container's content box, so the min/max sizes
    // (which are border-box sizes) need converting to content-box sizes before being passed to it
    let inner_min_size = min_size.maybe_sub(content_box_inset.sum_axes());
    let inner_max_size = max_size.maybe_sub(content_box_inset.sum_axes());
    let mut inner_node_size = Size {
        width: outer_node_size.width.map(|space| space - content_box_inset.horizontal_axis_sum()),
        height: outer_node_size.height.map(|space| space - content_box_inset.vertical_axis_sum()),
    };

    // Intrinsic track sums later provide percentage bases, not definite space for stretching.
    let definite_track_expansion_size = inner_node_size;

    debug_log!("parent_size", dbg:parent_size);
    debug_log!("outer_node_size", dbg:outer_node_size);
    debug_log!("inner_node_size", dbg:inner_node_size);

    // Short-circuit layout if the container's size is fully determined by the container's size and the run mode
    // is ComputeSize (and thus the container's size is all that we're interested in)
    if run_mode == RunMode::ComputeSize {
        if let Size { width: Some(width), height: Some(height) } = outer_node_size {
            return LayoutOutput::from_outer_size(Size { width, height });
        }

        // We can also short-circuit if the width is known and only the width has been requested.
        if inputs.axis == RequestedAxis::Horizontal {
            if let Some(width) = outer_node_size.width {
                return LayoutOutput::from_outer_size(Size { width, height: 0.0 });
            }
        }
    }

    // Absolutely positioned children do not take part in grid placement and do not create
    // implicit tracks, so they are excluded from the grid size estimate.
    let get_child_styles_iter = |node| {
        tree.child_ids(node).map(|child_node: NodeId| tree.get_grid_child_style(child_node)).filter(|style| {
            style.box_generation_mode() != BoxGenerationMode::None && style.position() != Position::Absolute
        })
    };
    let child_styles_iter = get_child_styles_iter(node);

    // 2. Resolve the explicit grid

    // This is very similar to the inner_node_size except if the inner_node_size is not definite but the node
    // has a min- or max- size style then that will be used in it's place.
    let [repeat_preferred_size, repeat_min_size, repeat_max_size] = match style.grid_auto_repeat_constraints() {
        Some(constraints) => [constraints.size, constraints.min_size, constraints.max_size].map(|size| {
            size.maybe_resolve(parent_size, |value, basis| tree.calc(value, basis))
                .maybe_apply_aspect_ratio(aspect_ratio)
                .maybe_add(box_sizing_adjustment)
        }),
        None => [known_dimensions.or(preferred_size), min_size, max_size],
    };
    let repeat_outer_size =
        repeat_preferred_size.maybe_clamp(repeat_min_size, repeat_max_size).maybe_max(padding_border_size);
    let auto_fit_container_size = repeat_outer_size
        .or(repeat_max_size)
        .or(repeat_min_size)
        .maybe_clamp(repeat_min_size, repeat_max_size)
        .maybe_max(padding_border_size)
        .maybe_sub(content_box_inset.sum_axes());

    // If the grid container has a definite size or max size in the relevant axis:
    //   - then the number of repetitions is the largest possible positive integer that does not cause the grid to overflow the content
    //     box of its grid container.
    // Otherwise, if the grid container has a definite min size in the relevant axis:
    //   - then the number of repetitions is the smallest possible positive integer that fulfills that minimum requirement
    // Otherwise, the specified track list repeats only once.
    let auto_repeat_fit_strategy = repeat_outer_size.or(repeat_max_size).map(|val| match val {
        Some(_) => AutoRepeatStrategy::MaxRepetitionsThatDoNotOverflow,
        None => AutoRepeatStrategy::MinRepetitionsThatDoOverflow,
    });

    // Compute the number of rows and columns in the explicit grid *template*
    // (explicit tracks from grid_areas are computed separately below)
    // A subgridded axis has one explicit track for each parent track that it spans
    let (col_auto_repetition_count, grid_template_col_count) = match inherited.width {
        Some(columns) => (0, columns.track_count()),
        None => compute_explicit_grid_size_in_axis(
            &style,
            auto_fit_container_size.width,
            auto_repeat_fit_strategy.width,
            |val, basis| tree.calc(val, basis),
            AbsoluteAxis::Horizontal,
        ),
    };
    let (row_auto_repetition_count, grid_template_row_count) = match inherited.height {
        Some(rows) => (0, rows.track_count()),
        None => compute_explicit_grid_size_in_axis(
            &style,
            auto_fit_container_size.height,
            auto_repeat_fit_strategy.height,
            |val, basis| tree.calc(val, basis),
            AbsoluteAxis::Vertical,
        ),
    };

    // type CustomIdent<'a> = <<Tree as LayoutPartialTree>::CoreContainerStyle<'_> as CoreStyle>::CustomIdent;
    // A subgridded axis repeats the `repeat(auto-fill, ...)` of its line name list over its span (CSS Grid 2 §9)
    let name_repetitions = |axis, repetitions| match inherited.get_abs(axis) {
        Some(tracks) => subgrid_line_name_repetitions(&style, axis, tracks.track_count()),
        None => repetitions,
    };
    let mut name_resolver = NamedLineResolver::new(
        &style,
        name_repetitions(AbsoluteAxis::Horizontal, col_auto_repetition_count),
        name_repetitions(AbsoluteAxis::Vertical, row_auto_repetition_count),
    );
    for (axis, tracks) in [(AbsoluteAxis::Horizontal, inherited.width), (AbsoluteAxis::Vertical, inherited.height)] {
        if let Some(tracks) = tracks {
            name_resolver.inherit_line_names(axis, &tracks.line_names);
        }
    }

    // Clamp the explicit grid to MAX_GRID_TRACKS tracks in each axis
    // https://www.w3.org/TR/css-grid-1/#overlarge-grids
    let explicit_col_count = match inherited.width {
        Some(_) => grid_template_col_count,
        None => grid_template_col_count.max(name_resolver.area_column_count()),
    }
    .min(MAX_GRID_TRACKS);
    let explicit_row_count = match inherited.height {
        Some(_) => grid_template_row_count,
        None => grid_template_row_count.max(name_resolver.area_row_count()),
    }
    .min(MAX_GRID_TRACKS);

    name_resolver.set_explicit_column_count(explicit_col_count);
    name_resolver.set_explicit_row_count(explicit_row_count);

    // 3. Implicit Grid: Estimate Track Counts
    // Estimate the number of rows and columns in the implicit grid (= the entire grid)
    // This is necessary as part of placement. Doing it early here is a perf optimisation to reduce allocations.
    let (est_col_counts, est_row_counts) =
        compute_grid_size_estimate(explicit_col_count, explicit_row_count, direction, &name_resolver, child_styles_iter);

    // 4. Grid Item Placement
    // Match items (children) to a definite grid position (row start/end and column start/end position)
    let mut items = Vec::with_capacity(tree.child_count(node));
    let mut cell_occupancy_matrix = CellOccupancyMatrix::with_track_counts(est_col_counts, est_row_counts);
    let in_flow_children_iter = || {
        tree.child_ids(node)
            .enumerate()
            .map(|(index, child_node)| (index, child_node, tree.get_grid_child_style(child_node)))
            .filter(|(_, _, style)| {
                style.box_generation_mode() != BoxGenerationMode::None && style.position() != Position::Absolute
            })
    };
    place_grid_items(
        &mut cell_occupancy_matrix,
        &mut items,
        in_flow_children_iter,
        direction,
        style.grid_auto_flow(),
        align_items.unwrap_or(AlignItems::STRETCH),
        justify_items.unwrap_or(AlignItems::STRETCH),
        &name_resolver,
        subgridded,
    );

    // The items of each subgrid among the items size the tracks of its subgridded axes (CSS Grid 2 §9)
    let (subgrid_spans, mut standalone_columns) = subgrid::collect_subgrid_items(
        tree,
        &mut items,
        &subgrid::SubgridParent {
            resolver: &name_resolver,
            gap: style.gap().resolve_or_zero(inner_node_size, |val, basis| tree.calc(val, basis)),
            edge_basis: inner_node_size.width,
            lines: Size {
                width: cell_occupancy_matrix.track_counts(AbsoluteAxis::Horizontal).implicit_lines(),
                height: cell_occupancy_matrix.track_counts(AbsoluteAxis::Vertical).implicit_lines(),
            },
        },
    );

    // Extract track counts from previous step (auto-placement can expand the number of tracks)
    let final_col_counts = *cell_occupancy_matrix.track_counts(AbsoluteAxis::Horizontal);
    let final_row_counts = *cell_occupancy_matrix.track_counts(AbsoluteAxis::Vertical);

    // 5. Initialize Tracks
    // Initialize (explicit and implicit) grid tracks (and gutters)
    // This resolves the min and max track sizing functions for all tracks and gutters
    let mut columns = GridTrackVec::new();
    let mut rows = GridTrackVec::new();
    let mut column_track_counts_for_init = final_col_counts;
    if direction.is_rtl() && final_col_counts.explicit <= 1 {
        column_track_counts_for_init.negative_implicit = final_col_counts.positive_implicit;
        column_track_counts_for_init.positive_implicit = final_col_counts.negative_implicit;
    }
    initialize_grid_tracks(
        &mut columns,
        column_track_counts_for_init,
        &style,
        AbsoluteAxis::Horizontal,
        col_auto_repetition_count,
        |column_index| {
            let occupancy_index = if direction.is_rtl() {
                rtl_column_occupancy_index_for_initialization(column_index, final_col_counts)
            } else {
                column_index
            };
            cell_occupancy_matrix.column_is_occupied(occupancy_index)
        },
    );
    initialize_grid_tracks(
        &mut rows,
        final_row_counts,
        &style,
        AbsoluteAxis::Vertical,
        row_auto_repetition_count,
        |row_index| cell_occupancy_matrix.row_is_occupied(row_index),
    );
    if direction.is_rtl() {
        reverse_non_gutter_tracks(&mut columns, final_col_counts);
    }
    let subgrid_edges = subgrid::subgrid_edges(&style, edge_basis, |val, basis| tree.calc(val, basis));
    for (axis, inherited, tracks) in [
        (AbsoluteAxis::Horizontal, inherited.width, &mut columns),
        (AbsoluteAxis::Vertical, inherited.height, &mut rows),
    ] {
        if let Some(inherited) = inherited {
            let edges = match axis {
                AbsoluteAxis::Horizontal => Line { start: subgrid_edges.left, end: subgrid_edges.right },
                AbsoluteAxis::Vertical => Line { start: subgrid_edges.top, end: subgrid_edges.bottom },
            };
            subgrid::inherit_tracks(tracks, inherited, edges, |extent| {
                subgrid::subgrid_gap(&style, axis, Some(extent), |val, basis| tree.calc(val, basis))
            });
        }
    }

    drop(grid_template_rows);
    drop(grid_template_columns);
    drop(grid_auto_rows);
    drop(grid_auto_columns);
    drop(style);
    subgrid::hand_over_definite_rows(tree, &subgrid_spans, &rows, final_row_counts, inner_node_size.height);

    // 6. Track Sizing

    // Convert grid placements in origin-zero coordinates to indexes into the GridTrack (rows and columns) vectors
    // This computation is relatively trivial, but it requires the final number of negative (implicit) tracks in
    // each axis, and doing it up-front here means we don't have to keep repeating that calculation
    resolve_item_track_indexes(&mut items, final_col_counts, final_row_counts);
    // For each item, and in each axis, determine whether the item crosses any flexible (fr) tracks
    // Record this as a boolean (per-axis) on each item for later use in the track-sizing algorithm
    determine_if_item_crosses_flexible_or_intrinsic_tracks(&mut items, &columns, &rows);

    // Run track sizing algorithm for Inline axis
    let column_sizing_items = subgrid::sizing_items(&mut items, AbstractAxis::Inline);
    track_sizing_algorithm(
        tree,
        AbstractAxis::Inline,
        item_inline_axis,
        synthesized_baselines.get(AbstractAxis::Inline),
        definite_track_expansion_size.get(AbstractAxis::Inline),
        inner_min_size.get(AbstractAxis::Inline),
        inner_max_size.get(AbstractAxis::Inline),
        justify_content,
        align_content,
        available_grid_space,
        inner_node_size,
        &mut columns,
        &mut rows,
        &mut items[..column_sizing_items],
        |track: &GridTrack, parent_size: Option<f32>, tree: &Tree| {
            track.max_track_sizing_function.definite_value(parent_size, |val, basis| tree.calc(val, basis))
        },
    );
    subgrid::hand_over_tracks(tree, &subgrid_spans, Some((&columns[..], final_col_counts)), None, false);
    subgrid::size_standalone_columns(
        tree,
        &mut standalone_columns,
        &mut items,
        &columns,
        &rows,
        Size { width: final_col_counts, height: final_row_counts },
        available_grid_space,
        inner_node_size,
        |track: &GridTrack, parent_size: Option<f32>, tree: &Tree| {
            track.max_track_sizing_function.definite_value(parent_size, |val, basis| tree.calc(val, basis))
        },
    );
    let initial_column_sum = sum_f64(columns.iter().map(|track| track.base_size));
    inner_node_size.width = inner_node_size.width.or_else(|| initial_column_sum.into());

    items.iter_mut().for_each(|item| item.grid_area_size_cache = None);

    // Run track sizing algorithm for Block axis
    let row_sizing_items = subgrid::sizing_items(&mut items, AbstractAxis::Block);
    track_sizing_algorithm(
        tree,
        AbstractAxis::Block,
        item_inline_axis,
        synthesized_baselines.get(AbstractAxis::Block),
        definite_track_expansion_size.get(AbstractAxis::Block),
        inner_min_size.get(AbstractAxis::Block),
        inner_max_size.get(AbstractAxis::Block),
        align_content,
        justify_content,
        available_grid_space,
        inner_node_size,
        &mut rows,
        &mut columns,
        &mut items[..row_sizing_items],
        |track: &GridTrack, _, _| Some(track.base_size),
    );
    subgrid::hand_over_tracks(
        tree,
        &subgrid_spans,
        Some((&columns[..], final_col_counts)),
        Some((&rows[..], final_row_counts)),
        false,
    );
    let initial_row_sum = sum_f64(rows.iter().map(|track| track.base_size));
    inner_node_size.height = inner_node_size.height.or_else(|| initial_row_sum.into());

    debug_log!("initial_column_sum", dbg:initial_column_sum);
    debug_log!(dbg: columns.iter().map(|track| track.base_size).collect::<Vec<_>>());
    debug_log!("initial_row_sum", dbg:initial_row_sum);
    debug_log!(dbg: rows.iter().map(|track| track.base_size).collect::<Vec<_>>());

    // 6. Compute container size
    let resolved_style_size = known_dimensions.or(preferred_size);
    let mut container_border_box = Size {
        width: resolved_style_size
            .get(AbstractAxis::Inline)
            .unwrap_or_else(|| initial_column_sum + content_box_inset.horizontal_axis_sum())
            .maybe_clamp(min_size.width, max_size.width)
            .max(padding_border_size.width),
        height: resolved_style_size
            .get(AbstractAxis::Block)
            .unwrap_or_else(|| initial_row_sum + content_box_inset.vertical_axis_sum())
            .maybe_clamp(min_size.height, max_size.height)
            .max(padding_border_size.height),
    };
    let mut container_content_box = Size {
        width: f32_max(0.0, container_border_box.width - content_box_inset.horizontal_axis_sum()),
        height: f32_max(0.0, container_border_box.height - content_box_inset.vertical_axis_sum()),
    };

    // If only the container's size has been requested
    if run_mode == RunMode::ComputeSize {
        return LayoutOutput::from_outer_size(container_border_box);
    }

    // 7. Resolve percentage track base sizes
    // In the case of an indefinitely sized container these resolve to zero during the "Initialise Tracks" step
    // and therefore need to be re-resolved here based on the content-sized content box of the container
    if !available_grid_space.width.is_definite() {
        for column in &mut columns {
            let min: Option<f32> = column
                .min_track_sizing_function
                .resolved_percentage_size(container_content_box.width, |val, basis| tree.calc(val, basis));
            let max: Option<f32> = column
                .max_track_sizing_function
                .resolved_percentage_size(container_content_box.width, |val, basis| tree.calc(val, basis));
            column.base_size = column.base_size.maybe_clamp(min, max);
        }
    }
    if !available_grid_space.height.is_definite() {
        for row in &mut rows {
            let min: Option<f32> = row
                .min_track_sizing_function
                .resolved_percentage_size(container_content_box.height, |val, basis| tree.calc(val, basis));
            let max: Option<f32> = row
                .max_track_sizing_function
                .resolved_percentage_size(container_content_box.height, |val, basis| tree.calc(val, basis));
            row.base_size = row.base_size.maybe_clamp(min, max);
        }
    }

    // Column sizing must be re-run (once) if:
    //   - The grid container's width was initially indefinite and there are any columns with percentage track sizing functions
    //   - Any grid item crossing an intrinsically sized track's min content contribution width has changed
    // TODO: Only rerun sizing for tracks that actually require it rather than for all tracks if any need it.
    let mut rerun_column_sizing;
    let mut intrinsic_column_contribution_changed = false;

    let has_percentage_column = columns.iter().any(|track| track.uses_percentage());
    let has_percentage_row = rows.iter().any(|track| track.uses_percentage());
    let parent_width_indefinite = !available_space.width.is_definite();
    rerun_column_sizing = parent_width_indefinite && has_percentage_column;

    if !rerun_column_sizing {
        for item in
            items.iter_mut().filter(|item| item.crosses_intrinsic_column && item.sizes_tracks(AbstractAxis::Inline))
        {
            let grid_area_size = item.grid_area_size(
                AbstractAxis::Inline,
                &columns,
                &rows,
                inner_node_size,
                |track: &GridTrack, _| Some(track.base_size),
                &|val, basis| tree.calc(val, basis),
            );
            let available_space = grid_area_size.with(AbstractAxis::Inline, None);
            let new_min_content_contribution = item.content_contribution(
                AbstractAxis::Inline,
                tree,
                grid_area_size,
                item_inline_axis,
                available_space,
                IntrinsicContribution::MinContent,
            );

            intrinsic_column_contribution_changed |=
                Some(new_min_content_contribution) != item.min_content_contribution_cache.width;

            item.grid_area_size_cache = Some(grid_area_size);
            item.min_content_contribution_cache.width = Some(new_min_content_contribution);
            item.max_content_contribution_cache.width = None;
            item.minimum_contribution_cache.width = None;
        }
        rerun_column_sizing = intrinsic_column_contribution_changed;
    } else {
        // Clear intrinsic width caches
        items.iter_mut().for_each(|item| {
            item.grid_area_size_cache = None;
            item.min_content_contribution_cache.width = None;
            item.max_content_contribution_cache.width = None;
            item.minimum_contribution_cache.width = None;
        });
    }

    let mut intrinsic_row_contribution_changed = false;

    if rerun_column_sizing {
        // Re-run track sizing algorithm for Inline axis
        let column_sizing_items = subgrid::sizing_items(&mut items, AbstractAxis::Inline);
        track_sizing_algorithm(
            tree,
            AbstractAxis::Inline,
            item_inline_axis,
            synthesized_baselines.get(AbstractAxis::Inline),
            definite_track_expansion_size.get(AbstractAxis::Inline),
            inner_min_size.get(AbstractAxis::Inline),
            inner_max_size.get(AbstractAxis::Inline),
            justify_content,
            align_content,
            available_grid_space,
            inner_node_size,
            &mut columns,
            &mut rows,
            &mut items[..column_sizing_items],
            |track: &GridTrack, _, _| Some(track.base_size),
        );
        subgrid::hand_over_tracks(tree, &subgrid_spans, Some((&columns[..], final_col_counts)), None, false);
        subgrid::size_standalone_columns(
            tree,
            &mut standalone_columns,
            &mut items,
            &columns,
            &rows,
            Size { width: final_col_counts, height: final_row_counts },
            available_grid_space,
            inner_node_size,
            |track: &GridTrack, _, _| Some(track.base_size),
        );

        // Row sizing must be re-run (once) if:
        //   - The grid container's height was initially indefinite and there are any rows with percentage track sizing functions
        //   - Any grid item crossing an intrinsically sized track's min content contribution height has changed
        // TODO: Only rerun sizing for tracks that actually require it rather than for all tracks if any need it.
        let mut rerun_row_sizing;

        let parent_height_indefinite = !available_space.height.is_definite();
        rerun_row_sizing = parent_height_indefinite && has_percentage_row;

        if !rerun_row_sizing {
            for item in
                items.iter_mut().filter(|item| item.crosses_intrinsic_row && item.sizes_tracks(AbstractAxis::Block))
            {
                let grid_area_size = item.grid_area_size(
                    AbstractAxis::Block,
                    &rows,
                    &columns,
                    inner_node_size,
                    |track: &GridTrack, _| Some(track.base_size),
                    &|val, basis| tree.calc(val, basis),
                );
                let available_space = grid_area_size.with(AbstractAxis::Block, None);
                let new_min_content_contribution = item.content_contribution(
                    AbstractAxis::Block,
                    tree,
                    grid_area_size,
                    item_inline_axis,
                    available_space,
                    IntrinsicContribution::MinContent,
                );

                intrinsic_row_contribution_changed |=
                    Some(new_min_content_contribution) != item.min_content_contribution_cache.height;

                item.grid_area_size_cache = Some(grid_area_size);
                item.min_content_contribution_cache.height = Some(new_min_content_contribution);
                item.max_content_contribution_cache.height = None;
                item.minimum_contribution_cache.height = None;
            }
            rerun_row_sizing = intrinsic_row_contribution_changed;
        } else {
            items.iter_mut().for_each(|item| {
                // Clear intrinsic height caches
                item.grid_area_size_cache = None;
                item.min_content_contribution_cache.height = None;
                item.max_content_contribution_cache.height = None;
                item.minimum_contribution_cache.height = None;
            });
        }

        if rerun_row_sizing {
            // Re-run track sizing algorithm for Block axis
            let row_sizing_items = subgrid::sizing_items(&mut items, AbstractAxis::Block);
            track_sizing_algorithm(
                tree,
                AbstractAxis::Block,
                item_inline_axis,
                synthesized_baselines.get(AbstractAxis::Block),
                definite_track_expansion_size.get(AbstractAxis::Block),
                inner_min_size.get(AbstractAxis::Block),
                inner_max_size.get(AbstractAxis::Block),
                align_content,
                justify_content,
                available_grid_space,
                inner_node_size,
                &mut rows,
                &mut columns,
                &mut items[..row_sizing_items],
                |track: &GridTrack, _, _| Some(track.base_size),
            );
        }
    }

    if (intrinsic_column_contribution_changed && !has_percentage_column)
        || (intrinsic_row_contribution_changed && !has_percentage_row)
    {
        let final_column_sum = sum_f64(columns.iter().map(|track| track.base_size));
        let final_row_sum = sum_f64(rows.iter().map(|track| track.base_size));

        if intrinsic_column_contribution_changed && !has_percentage_column {
            container_border_box.width = resolved_style_size
                .get(AbstractAxis::Inline)
                .unwrap_or_else(|| final_column_sum + content_box_inset.horizontal_axis_sum())
                .maybe_clamp(min_size.width, max_size.width)
                .max(padding_border_size.width);
            container_content_box.width =
                f32_max(0.0, container_border_box.width - content_box_inset.horizontal_axis_sum());
        }

        if intrinsic_row_contribution_changed && !has_percentage_row {
            container_border_box.height = resolved_style_size
                .get(AbstractAxis::Block)
                .unwrap_or_else(|| final_row_sum + content_box_inset.vertical_axis_sum())
                .maybe_clamp(min_size.height, max_size.height)
                .max(padding_border_size.height);
            container_content_box.height =
                f32_max(0.0, container_border_box.height - content_box_inset.vertical_axis_sum());
        }
    }

    // If only the container's size has been requested
    if run_mode == RunMode::ComputeSize {
        return LayoutOutput::from_outer_size(container_border_box);
    }

    // Against an indefinite size, a percentage track or gutter and a flexible track sized the tracks for the intrinsic
    // size of the container (css-grid-2 §7.2.1, css-align-3 §8.3, css-sizing-3 §5.2.1). The layout sizes them again
    // against that size, on the inline axis first: the nested run then does the block axis.
    let uses_used_size = |tracks: &[GridTrack]| tracks.iter().any(|track| track.uses_percentage() || track.is_flexible());
    for (axis, tracks) in [(AbstractAxis::Inline, &columns), (AbstractAxis::Block, &rows)] {
        if definite_track_expansion_size.get(axis).is_none() && uses_used_size(tracks) {
            let mut known_dimensions = known_dimensions;
            known_dimensions.set(axis, Some(container_border_box.get(axis)));
            return compute_grid_layout(tree, node, LayoutInput { known_dimensions, ..inputs });
        }
    }

    // 8. Track Alignment

    // Align columns
    let inline_size_without_scrollbar = f32_max(container_border_box.width - padding_border_size.width, 0.0);
    let left_gutter = f32_min(scrollbar_edges.left, inline_size_without_scrollbar);
    let right_gutter = f32_min(scrollbar_edges.right, inline_size_without_scrollbar - left_gutter);
    align_tracks(
        container_content_box.get(AbstractAxis::Inline),
        Line { start: padding.left + left_gutter, end: padding.right + right_gutter },
        Line { start: border.left, end: border.right },
        &mut columns,
        justify_content,
        direction.is_rtl(),
    );
    // Align rows
    align_tracks(
        container_content_box.get(AbstractAxis::Block),
        Line { start: padding.top + scrollbar_edges.top, end: padding.bottom + scrollbar_edges.bottom },
        Line { start: border.top, end: border.bottom },
        &mut rows,
        align_content,
        false,
    );

    // 9. Size, Align, and Position Grid Items

    #[cfg_attr(not(feature = "content_size"), allow(unused_mut))]
    let mut item_content_size_contribution = Size::ZERO;
    #[cfg_attr(not(feature = "content_size"), allow(unused_mut, unused))]
    let mut absolute_content_size = Size::ZERO;

    // Each subgrid lays out its own items in the final tracks
    subgrid::hand_over_tracks(
        tree,
        &subgrid_spans,
        Some((&columns[..], final_col_counts)),
        Some((&rows[..], final_row_counts)),
        true,
    );
    items.retain(|item| item.origin == GridItemOrigin::Child);

    // Sort items back into original order to allow them to be matched up with styles
    items.sort_by_key(|item| item.source_order);

    let container_alignment_styles = InBothAbsAxis { horizontal: justify_items, vertical: align_items };

    // Position in-flow children (stored in items vector)
    for (index, item) in items.iter_mut().enumerate() {
        let grid_area = Rect {
            top: rows[item.row_indexes.start as usize + 1].offset,
            bottom: rows[item.row_indexes.end as usize].offset,
            left: columns[item.column_indexes.start as usize + 1].offset,
            right: columns[item.column_indexes.end as usize].offset,
        };
        let aligned = align_and_position_item(
            tree,
            item.node,
            index as u32,
            grid_area,
            item_inline_axis,
            container_alignment_styles,
            item.baseline_shim_around_box(),
            direction,
            container_border_box.width,
            border,
        );
        item.location = aligned.location;
        item.border_box_size = aligned.size;
        item.baselines = aligned.baselines;

        #[cfg(feature = "content_size")]
        {
            item_content_size_contribution = item_content_size_contribution.f32_max(aligned.content_size_contribution);
        }
    }

    // Position hidden and absolutely positioned children
    let mut order = items.len() as u32;
    (0..tree.child_count(node)).for_each(|index| {
        let child = tree.get_child_id(node, index);
        let child_style = tree.get_grid_child_style(child);

        // Position hidden child
        if child_style.box_generation_mode() == BoxGenerationMode::None {
            drop(child_style);
            tree.set_unrounded_layout(child, &Layout::with_order(order));
            tree.perform_child_layout(
                child,
                Size::NONE,
                Size::NONE,
                Size::MAX_CONTENT,
                SizingMode::InherentSize,
                Line::FALSE,
            );
            order += 1;
            return;
        }

        // Position absolutely positioned child
        if child_style.position() == Position::Absolute {
            // Convert grid-col-{start/end} into Option's of indexes into the columns vector
            // The Option is None if the style property is Auto and an unresolvable Span
            let maybe_col_indexes = name_resolver
                .resolve_column_names(&child_style.grid_column())
                .into_origin_zero(final_col_counts.explicit)
                .resolve_absolutely_positioned_grid_tracks()
                .map(|maybe_grid_line| {
                    maybe_grid_line
                        .map(|line: OriginZeroLine| {
                            if direction.is_rtl() {
                                OriginZeroLine(final_col_counts.explicit as i16 - line.0)
                            } else {
                                line
                            }
                        })
                        .and_then(|line| line.try_into_track_vec_index(final_col_counts))
                });
            let maybe_col_indexes = if direction.is_rtl() {
                Line { start: maybe_col_indexes.end, end: maybe_col_indexes.start }
            } else {
                maybe_col_indexes
            };
            // Convert grid-row-{start/end} into Option's of indexes into the row vector
            // The Option is None if the style property is Auto and an unresolvable Span
            let maybe_row_indexes = name_resolver
                .resolve_row_names(&child_style.grid_row())
                .into_origin_zero(final_row_counts.explicit)
                .resolve_absolutely_positioned_grid_tracks()
                .map(|maybe_grid_line| {
                    maybe_grid_line.and_then(|line: OriginZeroLine| line.try_into_track_vec_index(final_row_counts))
                });

            // Content alignment (align-content/justify-content) may distribute free space before, between,
            // or after tracks. Grid lines used by absolutely positioned items resolve to the edges of the
            // tracks adjacent to the line rather than to the raw gutter offset:
            //   - As a start edge, a line resolves to the start of the track that follows it
            //   - As an end edge, a line resolves to the end of the track that precedes it
            /// Resolve a grid line (by track vector index) used as a start edge to a position
            fn line_as_start_edge(tracks: &[GridTrack], index: usize) -> f32 {
                tracks.get(index + 1).unwrap_or(&tracks[index]).offset
            }
            /// Resolve a grid line (by track vector index) used as an end edge to a position
            fn line_as_end_edge(tracks: &[GridTrack], index: usize) -> f32 {
                if index == 0 {
                    tracks.get(1).unwrap_or(&tracks[0]).offset
                } else {
                    tracks[index].offset
                }
            }

            let grid_area = Rect {
                top: maybe_row_indexes
                    .start
                    .map(|index| line_as_start_edge(&rows, index))
                    .unwrap_or(border.top + scrollbar_edges.top),
                bottom: maybe_row_indexes
                    .end
                    .map(|index| line_as_end_edge(&rows, index))
                    .unwrap_or(container_border_box.height - border.bottom - scrollbar_edges.bottom),
                left: maybe_col_indexes
                    .start
                    .map(|index| line_as_start_edge(&columns, index))
                    .unwrap_or(border.left + scrollbar_edges.left),
                right: maybe_col_indexes
                    .end
                    .map(|index| line_as_end_edge(&columns, index))
                    .unwrap_or(container_border_box.width - border.right - scrollbar_edges.right),
            };
            drop(child_style);

            // An absolutely positioned item takes no part in baseline alignment (CSS Box Alignment 3 §9.3)
            #[cfg_attr(not(feature = "content_size"), allow(unused_variables))]
            let aligned = align_and_position_item(
                tree,
                child,
                order,
                grid_area,
                item_inline_axis,
                container_alignment_styles,
                Rect::ZERO,
                direction,
                container_border_box.width,
                border,
            );
            #[cfg(feature = "content_size")]
            {
                absolute_content_size = absolute_content_size.f32_max(aligned.content_size_contribution);
            }

            order += 1;
        }
    });

    // Set detailed grid information
    #[cfg(feature = "detailed_layout_info")]
    tree.set_detailed_grid_info(
        node,
        DetailedGridInfo {
            rows: DetailedGridTracksInfo::from_grid_tracks_and_track_count(
                final_row_counts,
                row_auto_repetition_count,
                rows,
            ),
            columns: DetailedGridTracksInfo::from_grid_tracks_and_track_count(
                final_col_counts,
                col_auto_repetition_count,
                columns,
            ),
            items: items.iter().map(DetailedGridItemsInfo::from_grid_item).collect(),
        },
    );

    // If there are not items then return just the container size (no baseline)
    if items.is_empty() {
        return LayoutOutput::from_outer_size(container_border_box);
    }

    // The baselines of the grid container (CSS Grid 2 §10.6): on each axis, the first baseline comes from the items in
    // the first track that has items, the last baseline from the items in the last such track
    let baselines = container_baselines(&items, synthesized_baselines);

    // The container's own padding at the end of the content is part of its scrollable
    // overflow region, so it is included in the in-flow content size.
    #[cfg(feature = "content_size")]
    let content_size = {
        let mut content_size = item_content_size_contribution;
        content_size.width += if direction.is_rtl() { padding.left } else { padding.right };
        content_size.height += padding.bottom;
        content_size.f32_max(absolute_content_size)
    };
    #[cfg(not(feature = "content_size"))]
    let content_size = item_content_size_contribution;

    LayoutOutput::from_sizes_and_baselines(container_border_box, content_size, baselines.start)
        .with_last_baselines(baselines.end)
}

/// The first and the last baselines of a grid container with the laid-out items `items` on each axis (CSS Grid 2
/// §10.6). The first baseline comes from the items whose span starts at the first track that has items: from the first
/// of them in grid order that aligns its first baseline in that axis, else from the first of them in grid order. The
/// last baseline comes from the items whose span ends at the last track that has items, from the last of them. An item
/// without a baseline has one synthesized at `synthesized` in its border box.
fn container_baselines(items: &[GridItem], synthesized: Size<SynthesizedBaseline>) -> Line<Point<Option<f32>>> {
    let axis_baseline = |axis: AbstractAxis, last: bool| {
        let other = axis.other();
        let edge = |item: &&GridItem| {
            let lines = item.placement_indexes(other);
            if last {
                lines.end
            } else {
                lines.start
            }
        };
        let track = if last { items.iter().map(|item| edge(&item)).max() } else { items.iter().map(|item| edge(&item)).min() }?;
        let group = if last { BaselineGroup::Last } else { BaselineGroup::First };
        // Grid order: along the other axis first, then along this axis
        let order = |item: &&GridItem| (item.placement_indexes(axis).start, item.source_order);
        let candidates = items.iter().filter(|item| edge(item) == track);
        let candidate = if last {
            let aligned = candidates.clone().filter(|item| item.baseline_group(other) == Some(group)).max_by_key(order);
            aligned.or_else(|| candidates.max_by_key(order))
        } else {
            let aligned = candidates.clone().filter(|item| item.baseline_group(other) == Some(group)).min_by_key(order);
            aligned.or_else(|| candidates.min_by_key(order))
        }?;
        let baselines = if last { candidate.baselines.end } else { candidate.baselines.start };
        let extent = candidate.border_box_size.get(other);
        let baseline = baselines.get(other).unwrap_or(extent * synthesized.get(other).fraction());
        Some(candidate.location.get(other) + baseline)
    };
    let baselines = |last| Point {
        x: axis_baseline(AbstractAxis::Block, last),
        y: axis_baseline(AbstractAxis::Inline, last),
    };
    Line { start: baselines(false), end: baselines(true) }
}

/// Reverses only non-gutter column tracks in-place while preserving line/gutter slots.
fn reverse_non_gutter_tracks(tracks: &mut [GridTrack], track_counts: TrackCounts) {
    // When the explicit grid has 0/1 tracks, visual RTL mirroring is entirely determined by implicit tracks.
    // Reverse all non-gutter tracks in that case.
    if track_counts.explicit <= 1 {
        const MIN_TRACK_VEC_LEN_TO_REVERSE_COLUMNS: usize = 5;
        if tracks.len() < MIN_TRACK_VEC_LEN_TO_REVERSE_COLUMNS {
            return;
        }
        let mut left = 1;
        let mut right = tracks.len() - 2;
        while left < right {
            tracks.swap(left, right);
            left += 2;
            right = right.saturating_sub(2);
        }
        return;
    }

    let explicit_track_count = track_counts.explicit as usize;
    if explicit_track_count < 2 {
        return;
    }

    let mut left = track_counts.negative_implicit as usize;
    let mut right = left + explicit_track_count - 1;
    while left < right {
        tracks.swap((2 * left) + 1, (2 * right) + 1);
        left += 1;
        right = right.saturating_sub(1);
    }
}

/// Maps initialized column indexes to occupancy-matrix indexes for auto-fit collapsing in RTL.
fn rtl_column_occupancy_index_for_initialization(column_index: usize, track_counts: TrackCounts) -> usize {
    if track_counts.explicit <= 1 {
        return track_counts.len() - column_index - 1;
    }

    let explicit_start = track_counts.negative_implicit as usize;
    let explicit_end = explicit_start + track_counts.explicit as usize;
    if (explicit_start..explicit_end).contains(&column_index) {
        explicit_start + (explicit_end - column_index - 1)
    } else {
        column_index
    }
}

/// Information from the computation of grid
#[derive(Debug, Clone, PartialEq)]
#[cfg(feature = "detailed_layout_info")]
pub struct DetailedGridInfo {
    /// <https://drafts.csswg.org/css-grid-1/#grid-row>
    pub rows: DetailedGridTracksInfo,
    /// <https://drafts.csswg.org/css-grid-1/#grid-column>
    pub columns: DetailedGridTracksInfo,
    /// <https://drafts.csswg.org/css-grid-1/#grid-items>
    pub items: Vec<DetailedGridItemsInfo>,
}

/// Information from the computation of grids tracks
#[derive(Debug, Clone, PartialEq)]
#[cfg(feature = "detailed_layout_info")]
pub struct DetailedGridTracksInfo {
    /// Number of leading implicit grid tracks
    pub negative_implicit_tracks: u16,
    /// Number of explicit grid tracks
    pub explicit_tracks: u16,
    /// Resolved auto-repeat count, including a partly retained final repetition; zero if absent or fully truncated
    pub auto_repetition_count: u16,
    /// Number of trailing implicit grid tracks
    pub positive_implicit_tracks: u16,

    /// Gutters between tracks
    pub gutters: Vec<f32>,
    /// The used size of the tracks
    pub sizes: Vec<f32>,
    /// Whether each track was collapsed by `repeat(auto-fit, ...)`
    pub collapsed: Vec<bool>,
}

#[cfg(feature = "detailed_layout_info")]
impl DetailedGridTracksInfo {
    /// Get the base_size of [`GridTrack`] with a kind [`types::GridTrackKind`]
    #[inline(always)]
    fn grid_track_base_size_of_kind(grid_tracks: &[GridTrack], kind: GridTrackKind) -> Vec<f32> {
        grid_tracks
            .iter()
            .filter_map(|track| match track.kind == kind {
                true => Some(track.base_size),
                false => None,
            })
            .collect()
    }

    /// Get the sizes of the gutters
    fn gutters_from_grid_track_layout(grid_tracks: &[GridTrack]) -> Vec<f32> {
        DetailedGridTracksInfo::grid_track_base_size_of_kind(grid_tracks, GridTrackKind::Gutter)
    }

    /// Get the sizes of the tracks
    fn sizes_from_grid_track_layout(grid_tracks: &[GridTrack]) -> Vec<f32> {
        DetailedGridTracksInfo::grid_track_base_size_of_kind(grid_tracks, GridTrackKind::Track)
    }

    /// Get the resolved collapsed state of each track
    fn collapsed_from_grid_track_layout(grid_tracks: &[GridTrack]) -> Vec<bool> {
        grid_tracks
            .iter()
            .filter_map(|track| (track.kind == GridTrackKind::Track).then_some(track.is_collapsed))
            .collect()
    }

    /// Construct DetailedGridTracksInfo from TrackCounts and GridTracks
    fn from_grid_tracks_and_track_count(
        track_count: TrackCounts,
        auto_repetition_count: u16,
        grid_tracks: Vec<GridTrack>,
    ) -> Self {
        DetailedGridTracksInfo {
            negative_implicit_tracks: track_count.negative_implicit,
            explicit_tracks: track_count.explicit,
            auto_repetition_count,
            positive_implicit_tracks: track_count.positive_implicit,
            gutters: DetailedGridTracksInfo::gutters_from_grid_track_layout(&grid_tracks),
            sizes: DetailedGridTracksInfo::sizes_from_grid_track_layout(&grid_tracks),
            collapsed: DetailedGridTracksInfo::collapsed_from_grid_track_layout(&grid_tracks),
        }
    }
}

#[cfg(all(test, feature = "detailed_layout_info"))]
mod detailed_grid_tracks_info_tests {
    use super::{DetailedGridTracksInfo, GridTrack};
    use crate::{
        style::{MaxTrackSizingFunction, MinTrackSizingFunction},
        style_helpers::TaffyAuto,
    };

    #[test]
    fn preserves_resolved_collapsed_track_identity() {
        let track = || GridTrack::new(MinTrackSizingFunction::AUTO, MaxTrackSizingFunction::AUTO);
        let mut collapsed = track();
        collapsed.collapse();
        let tracks = [track(), collapsed];

        assert_eq!(DetailedGridTracksInfo::collapsed_from_grid_track_layout(&tracks), [false, true]);
    }

    #[cfg(feature = "taffy_tree")]
    #[test]
    fn preserves_auto_repetition_count_through_collapsing_and_clamping() {
        use crate::{
            geometry::Size,
            style::{Display, RepetitionCount, Style},
            style_helpers::{length, repeat, TaffyMaxContent},
            tree::DetailedLayoutInfo,
            TaffyTree,
        };
        use RepetitionCount::{AutoFill, AutoFit, Count};

        for columns in [true, false] {
            for (template, repetitions, explicit_tracks, collapsed) in [
                (vec![repeat(Count(4), vec![length(2.0)])], 0, 4, false),
                (vec![repeat(AutoFill, vec![length(20.0)])], 5, 5, false),
                (vec![repeat(AutoFit, vec![length(20.0)])], 5, 5, true),
                (
                    vec![repeat(AutoFill, vec![length(2.0)]), repeat(Count(10_000), vec![length(37.0)])],
                    1,
                    10_000,
                    false,
                ),
                (
                    vec![repeat(Count(10_000), vec![length(37.0)]), repeat(AutoFill, vec![length(2.0)])],
                    0,
                    10_000,
                    false,
                ),
                (
                    vec![repeat(Count(9_999), vec![length(1.0)]), repeat(AutoFill, vec![length(2.0), length(3.0)])],
                    1,
                    10_000,
                    false,
                ),
            ] {
                let mut style = Style {
                    display: Display::Grid,
                    size: Size { width: length(100.0), height: length(100.0) },
                    grid_template_columns: vec![length(10.0)],
                    grid_template_rows: vec![length(10.0)],
                    ..Default::default()
                };
                if columns {
                    style.grid_template_columns = template;
                } else {
                    style.grid_template_rows = template;
                }
                let mut tree: TaffyTree<()> = TaffyTree::new();
                let grid = tree.new_leaf(style).unwrap();
                tree.compute_layout(grid, Size::MAX_CONTENT).unwrap();
                let DetailedLayoutInfo::Grid(info) = tree.detailed_layout_info(grid) else {
                    panic!("the grid must retain its detailed track information");
                };
                let (tracks, other) = if columns { (&info.columns, &info.rows) } else { (&info.rows, &info.columns) };
                assert_eq!(tracks.auto_repetition_count, repetitions);
                assert_eq!(tracks.explicit_tracks, explicit_tracks);
                assert!(tracks.collapsed.iter().all(|value| *value == collapsed));
                assert_eq!(other.auto_repetition_count, 0);
            }
        }
    }
}

/// Grid area information from the placement algorithm
///
/// The values is 1-indexed grid line numbers bounding the area.
/// This matches the Chrome and Firefox's format as of 2nd Jan 2024.
#[derive(Debug, Clone, PartialEq)]
#[cfg(feature = "detailed_layout_info")]
pub struct DetailedGridItemsInfo {
    /// row-start with 1-indexed grid line numbers
    pub row_start: u16,
    /// row-end with 1-indexed grid line numbers
    pub row_end: u16,
    /// column-start with 1-indexed grid line numbers
    pub column_start: u16,
    /// column-end with 1-indexed grid line numbers
    pub column_end: u16,
    /// The extra margins that align the baseline of the item with its baseline-sharing group (CSS Grid 2 §12.5 step 1)
    pub baseline_shim: Rect<f32>,
}

/// Grid area information from the placement algorithm
#[cfg(feature = "detailed_layout_info")]
impl DetailedGridItemsInfo {
    /// Construct from GridItems
    #[inline(always)]
    fn from_grid_item(grid_item: &GridItem) -> Self {
        /// Conversion from the indexes of Vec<GridTrack> into 1-indexed grid line numbers. See [`GridItem::row_indexes`] or [`GridItem::column_indexes`]
        #[inline(always)]
        fn to_one_indexed_grid_line(grid_track_index: u16) -> u16 {
            grid_track_index / 2 + 1
        }

        DetailedGridItemsInfo {
            row_start: to_one_indexed_grid_line(grid_item.row_indexes.start),
            row_end: to_one_indexed_grid_line(grid_item.row_indexes.end),
            column_start: to_one_indexed_grid_line(grid_item.column_indexes.start),
            column_end: to_one_indexed_grid_line(grid_item.column_indexes.end),
            baseline_shim: grid_item.baseline_shim,
        }
    }
}
