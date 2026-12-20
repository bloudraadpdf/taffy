//! Subgrids (CSS Grid 2 §9)
//!
//! A subgridded axis has no tracks of its own: the subgrid takes the parent tracks that it spans. Its items are items
//! of the parent grid on that axis, so they size the parent tracks. Each one carries an extra margin for the margin,
//! border and padding of the subgrid at each edge that it touches, and for half the difference between the gaps at
//! each inner gutter that it touches. Once the parent sizes its tracks, it hands their sizes, gutters and line names
//! to the subgrid.
use super::explicit_grid::{compute_explicit_grid_size_in_axis, initialize_grid_tracks, AutoRepeatStrategy};
use super::implicit_grid::compute_grid_size_estimate;
use super::placement::place_grid_items;
use super::types::{
    subgrid_line_name_repetitions, CellOccupancyMatrix, GridItem, GridItemOrigin, GridTrack, NamedLineResolver,
    TrackCounts,
};
use super::OriginZeroLine;
use crate::geometry::{AbsoluteAxis, AbstractAxis, Line, Rect, Size};
use crate::style::{
    AlignContent, AlignItems, AlignSelf, AvailableSpace, JustifyContent, LengthPercentage, MaxTrackSizingFunction,
    MinTrackSizingFunction, Position, SynthesizedBaseline,
};
use crate::tree::{LayoutPartialTree, LayoutPartialTreeExt, NodeId};
use crate::util::sys::{f32_max, f32_min, Box, GridTrackVec, Vec};
use super::track_sizing::{
    determine_if_item_crosses_flexible_or_intrinsic_tracks, resolve_item_track_indexes, track_sizing_algorithm,
};
use super::util::{sum_f64, sum_f64_option};
use crate::util::{MaybeMath, MaybeResolve, ResolveOrZero};
use crate::{BoxGenerationMode, BoxSizing, CheapCloneStr, CoreStyle, Dimension, GridContainerStyle, LayoutGridContainer};

/// The tracks that a subgrid takes from its parent grid in its subgridded axes (CSS Grid 2 §9)
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SubgridTracks<S: CheapCloneStr> {
    /// The parent tracks of the columns, when they are subgridded
    pub columns: Option<SubgridAxisTracks<S>>,
    /// The parent tracks of the rows, when they are subgridded
    pub rows: Option<SubgridAxisTracks<S>>,
}

impl<S: CheapCloneStr> SubgridTracks<S> {
    /// The parent tracks of `axis`
    pub fn axis(&self, axis: AbsoluteAxis) -> Option<&SubgridAxisTracks<S>> {
        match axis {
            AbsoluteAxis::Horizontal => self.columns.as_ref(),
            AbsoluteAxis::Vertical => self.rows.as_ref(),
        }
    }
}

/// The parent tracks that one subgridded axis spans, in the order of the lines of the subgrid
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SubgridAxisTracks<S: CheapCloneStr> {
    /// The names of the parent lines of the span: one set per line, from the first line of the subgrid
    pub line_names: Vec<Vec<S>>,
    /// The used sizes of the spanned parent tracks, or `None` before the parent sizes them
    pub sizes: Option<Vec<f32>>,
    /// The used parent gutters between the spanned tracks, with the space that content alignment puts there
    pub gutters: Vec<f32>,
}

impl<S: CheapCloneStr> SubgridAxisTracks<S> {
    /// The number of parent tracks that the subgrid spans
    pub fn track_count(&self) -> u16 {
        u16::try_from(self.line_names.len().saturating_sub(1)).unwrap_or(u16::MAX)
    }

    /// The tracks of the subgrid on this axis, once the parent has sized its tracks (CSS Grid 2 §9). Each track keeps
    /// the extent of its parent track, less the edges `edges` of the subgrid (its margin, border, padding and
    /// scrollbar gutter) at the first and the last track, and less half the difference between the gutters at each
    /// inner gutter. `gap` gives the gap of the subgrid for the extent of its content box, or `None` when it is
    /// `normal`: then the subgrid keeps the parent gutters.
    pub fn used_tracks(&self, edges: Line<f32>, gap: impl FnOnce(f32) -> Option<f32>) -> Option<SubgridUsedTracks> {
        let sizes = self.sizes.as_deref().filter(|sizes| !sizes.is_empty())?;
        let parent_gutter = |index: usize| self.gutters.get(index).copied().unwrap_or(0.0);
        let last = sizes.len() - 1;
        let extent = sizes.iter().sum::<f32>() + (0..last).map(parent_gutter).sum::<f32>();
        let gap = gap(extent - edges.start - edges.end);
        let half_difference = |index: usize| gap.map_or(0.0, |gap| (parent_gutter(index) - gap) / 2.0);

        // The start and the end of each track, from the start of the grid area of the subgrid. The edge lines are the
        // content edges of the subgrid, the other lines are the lines of the parent (CSS Grid 2 §9): a track that the
        // edges of the subgrid or its gutters overlap ends before it starts, and every line keeps its position.
        let mut parent_start = 0.0;
        let areas: Vec<Line<f32>> = sizes
            .iter()
            .enumerate()
            .map(|(index, &size)| {
                let parent_end = parent_start + size;
                let start = if index == 0 { edges.start } else { parent_start - half_difference(index - 1) };
                let end = if index == last { extent - edges.end } else { parent_end + half_difference(index) };
                parent_start = parent_end + parent_gutter(index);
                Line { start, end }
            })
            .collect();
        Some(SubgridUsedTracks {
            sizes: areas.iter().map(|area| area.end - area.start).collect(),
            gutters: areas.windows(2).map(|pair| (pair[1].start - pair[0].end).max(0.0)).collect(),
        })
    }
}

/// The used tracks of a subgrid on a subgridded axis
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SubgridUsedTracks {
    /// The extent of each track
    pub sizes: Vec<f32>,
    /// The extent of each gutter between the tracks
    pub gutters: Vec<f32>,
}

/// The parent lines that one subgridded axis of a subgrid spans
#[derive(Debug)]
struct SpanAxis<S: CheapCloneStr> {
    /// The parent lines at the edges of the span, in the order of the parent tracks
    lines: Line<OriginZeroLine>,
    /// The lines of the subgrid run against the lines of the parent
    reversed: bool,
    /// The parent line names of each line of the span, in the order of the lines of the subgrid
    line_names: Vec<Vec<S>>,
}

/// A subgrid among the items of a grid, with the parent lines that each subgridded axis spans
#[derive(Debug)]
pub(super) struct SubgridSpan<S: CheapCloneStr> {
    /// The subgrid
    node: NodeId,
    /// The span of the columns and of the rows, on each subgridded axis
    axes: Size<Option<SpanAxis<S>>>,
}

impl<S: CheapCloneStr> SubgridSpan<S> {
    /// The span of `axis`, when it is subgridded
    fn axis(&self, axis: AbsoluteAxis) -> Option<&SpanAxis<S>> {
        match axis {
            AbsoluteAxis::Horizontal => self.axes.width.as_ref(),
            AbsoluteAxis::Vertical => self.axes.height.as_ref(),
        }
    }
}

/// The grid whose items include the items of its subgrids: its named lines, its gaps, and the basis of the
/// percentages of the edges of its subgrids
pub(super) struct SubgridParent<'a, S: CheapCloneStr> {
    /// The named lines of the grid
    pub(super) resolver: &'a NamedLineResolver<S>,
    /// The used gaps of the grid
    pub(super) gap: Size<f32>,
    /// The basis of the percentages of the margins, borders and paddings of the subgrids
    pub(super) edge_basis: Option<f32>,
    /// The first and the last line of the grid on each axis
    pub(super) lines: Size<Line<OriginZeroLine>>,
}

/// The lines of `item` on `axis`
fn axis_lines(item: &GridItem, axis: AbsoluteAxis) -> Line<OriginZeroLine> {
    match axis {
        AbsoluteAxis::Horizontal => item.column,
        AbsoluteAxis::Vertical => item.row,
    }
}

/// Sets the lines of `item` on `axis`
fn set_axis_lines(item: &mut GridItem, axis: AbsoluteAxis, lines: Line<OriginZeroLine>) {
    match axis {
        AbsoluteAxis::Horizontal => item.column = lines,
        AbsoluteAxis::Vertical => item.row = lines,
    }
}

/// The start and the end of `rect` on `axis`
fn rect_axis(rect: Rect<f32>, axis: AbsoluteAxis) -> Line<f32> {
    match axis {
        AbsoluteAxis::Horizontal => Line { start: rect.left, end: rect.right },
        AbsoluteAxis::Vertical => Line { start: rect.top, end: rect.bottom },
    }
}

/// Sets the start and the end of `rect` on `axis`
fn set_rect_axis(rect: &mut Rect<f32>, axis: AbsoluteAxis, value: Line<f32>) {
    match axis {
        AbsoluteAxis::Horizontal => (rect.left, rect.right) = (value.start, value.end),
        AbsoluteAxis::Vertical => (rect.top, rect.bottom) = (value.start, value.end),
    }
}

/// The standalone area of `item` on `axis`
fn standalone_area_mut(item: &mut GridItem, axis: AbsoluteAxis) -> &mut Option<StandaloneArea> {
    match axis {
        AbsoluteAxis::Horizontal => &mut item.standalone_area.width,
        AbsoluteAxis::Vertical => &mut item.standalone_area.height,
    }
}

/// The margin, border, padding and scrollbar gutter of the subgrid `style` at each edge: the space between the edges
/// of its grid area and its content box (CSS Grid 2 §9)
pub(super) fn subgrid_edges(
    style: &impl CoreStyle,
    edge_basis: Option<f32>,
    calc: impl Fn(*const (), f32) -> f32 + Copy,
) -> Rect<f32> {
    let margin: Rect<f32> = style.margin().resolve_or_zero(edge_basis, calc);
    let border: Rect<f32> = style.border().resolve_or_zero(edge_basis, calc);
    let padding: Rect<f32> = style.padding().resolve_or_zero(edge_basis, calc);
    margin + border + padding + crate::compute::scrollbar_gutters(style)
}

/// The gap of the subgrid `style` on `axis`, or `None` when it is `normal`: then the subgrid keeps the gutters of its
/// parent (CSS Grid 2 §9)
pub(super) fn subgrid_gap(
    style: &impl GridContainerStyle,
    axis: AbsoluteAxis,
    basis: Option<f32>,
    calc: impl Fn(*const (), f32) -> f32,
) -> Option<f32> {
    (!style.grid_normal_gap().get_abs(axis)).then(|| style.gap().get_abs(axis).resolve_or_zero(basis, calc))
}

/// Adds to `items`, the children of a grid, the items of each subgrid among them on its subgridded axes (CSS Grid 2
/// §9). A subgrid sizes no track of a subgridded axis: its items do, each in the parent lines of its area and with the
/// extra margins of the subgrid edges and gaps that it touches. Returns the parent lines of each subgrid, and the own
/// columns of each subgrid among them and inside them whose columns are standalone, outer subgrids first.
pub(super) fn collect_subgrid_items<Tree: LayoutGridContainer>(
    tree: &Tree,
    items: &mut Vec<GridItem>,
    parent: &SubgridParent<'_, Tree::CustomIdent>,
) -> (Vec<SubgridSpan<Tree::CustomIdent>>, Vec<StandaloneColumns>) {
    let mut spans = Vec::new();
    let mut standalone_columns = Vec::new();
    for index in 0..items.len() {
        let node = items[index].node;
        let style = tree.get_grid_container_style(node);
        let subgridded = style.grid_subgridded_axes();
        let reversed = style.grid_subgrid_reversed_axes();
        drop(style);
        if !subgridded.width && !subgridded.height {
            continue;
        }
        let item = &mut items[index];
        item.sizes_tracks = Size { width: !subgridded.width, height: !subgridded.height };
        let area = Size { width: item.column, height: item.row };
        let span_axis = |axis: AbsoluteAxis| {
            subgridded.get_abs(axis).then(|| {
                let lines = area.get_abs(axis);
                let mut line_names = parent.resolver.span_line_names(axis, lines);
                if reversed.get_abs(axis) {
                    line_names.reverse();
                }
                SpanAxis { lines, reversed: reversed.get_abs(axis), line_names }
            })
        };
        let span = SubgridSpan {
            node,
            axes: Size { width: span_axis(AbsoluteAxis::Horizontal), height: span_axis(AbsoluteAxis::Vertical) },
        };
        let (descendants, columns) = subgrid_items(tree, &span, &items[index], parent);
        items.extend(descendants);
        standalone_columns.extend(columns);
        spans.push(span);
    }
    (spans, standalone_columns)
}

/// The items of the subgrid `span`, the item `subgrid` of its parent, that size the tracks of the parent, in the lines
/// of the parent: its own items, the items of its own subgrids, and the hypothetical items that carry its edges. With
/// them, the own columns of the subgrid and of the subgrids inside it whose columns are standalone, outer ones first.
fn subgrid_items<Tree: LayoutGridContainer>(
    tree: &Tree,
    span: &SubgridSpan<Tree::CustomIdent>,
    subgrid: &GridItem,
    parent: &SubgridParent<'_, Tree::CustomIdent>,
) -> (Vec<GridItem>, Vec<StandaloneColumns>) {
    let calc = |value: *const (), basis: f32| tree.calc(value, basis);
    let area = Size { width: subgrid.column, height: subgrid.row };
    let style = tree.get_grid_container_style(span.node);
    let subgridded = style.grid_subgridded_axes();
    let any_start = style.grid_subgrid_any_start_axes();

    // The explicit grid: the span on a subgridded axis, the template on another
    let explicit = |axis: AbsoluteAxis| match span.axis(axis) {
        Some(span_axis) => (0, span_axis.lines.span()),
        None => compute_explicit_grid_size_in_axis(
            &style,
            None,
            AutoRepeatStrategy::MinRepetitionsThatDoOverflow,
            calc,
            axis,
        ),
    };
    let (column_repetitions, column_count) = explicit(AbsoluteAxis::Horizontal);
    let (row_repetitions, row_count) = explicit(AbsoluteAxis::Vertical);
    // A subgridded axis repeats the `repeat(auto-fill, ...)` of its line name list over its span (CSS Grid 2 §9)
    let name_repetitions = |axis, repetitions| match span.axis(axis) {
        Some(span_axis) => subgrid_line_name_repetitions(&style, axis, span_axis.lines.span()),
        None => repetitions,
    };
    let mut resolver = NamedLineResolver::new(
        &style,
        name_repetitions(AbsoluteAxis::Horizontal, column_repetitions),
        name_repetitions(AbsoluteAxis::Vertical, row_repetitions),
    );
    for axis in [AbsoluteAxis::Horizontal, AbsoluteAxis::Vertical] {
        if let Some(span_axis) = span.axis(axis) {
            resolver.inherit_line_names(axis, &span_axis.line_names);
        }
    }
    let column_count =
        if subgridded.width { column_count } else { column_count.max(resolver.area_column_count()) };
    let row_count = if subgridded.height { row_count } else { row_count.max(resolver.area_row_count()) };
    resolver.set_explicit_column_count(column_count);
    resolver.set_explicit_row_count(row_count);

    // Place the items of the subgrid in its own lines (CSS Grid 1 §8.5)
    let in_flow_children = || {
        tree.child_ids(span.node)
            .enumerate()
            .map(|(index, child)| (index, child, tree.get_grid_child_style(child)))
            .filter(|(_, _, style)| {
                style.box_generation_mode() != BoxGenerationMode::None && style.position() != Position::Absolute
            })
    };
    let (column_estimate, row_estimate) = compute_grid_size_estimate(
        column_count,
        row_count,
        style.direction(),
        &resolver,
        in_flow_children().map(|(_, _, style)| style),
    );
    let mut occupancy = CellOccupancyMatrix::with_track_counts(column_estimate, row_estimate);
    let mut local = Vec::new();
    place_grid_items(
        &mut occupancy,
        &mut local,
        in_flow_children,
        style.direction(),
        style.grid_auto_flow(),
        style.align_items().unwrap_or(AlignItems::STRETCH),
        style.justify_items().unwrap_or(AlignItems::STRETCH),
        &resolver,
        subgridded,
    );

    // The used gaps of the subgrid: its own, or the gaps of the parent where they are `normal`. A percentage refers to
    // the content box of the subgrid (CSS Box Alignment 3 §8.1), which the parent tracks size on a subgridded axis: it
    // is cyclic while the parent sizes them, and resolves against zero
    let gap = Size {
        width: subgrid_gap(&style, AbsoluteAxis::Horizontal, None, calc).unwrap_or(parent.gap.width),
        height: subgrid_gap(&style, AbsoluteAxis::Vertical, None, calc).unwrap_or(parent.gap.height),
    };
    let edges = subgrid_edges(&style, parent.edge_basis, calc);
    // Half the difference between the gaps is an extra margin at each inner gutter (CSS Grid 2 §9)
    let gutter_margin = |axis: AbsoluteAxis| (gap.get_abs(axis) - parent.gap.get_abs(axis)) / 2.0;
    // The content-box size that the style of the subgrid gives it, and the tracks of each standalone axis, which hold
    // its items there: on that axis the subgrid lays out as an ordinary grid item (CSS Grid 2 §9)
    let edge_inset: Rect<f32> = style.padding().resolve_or_zero(parent.edge_basis, calc)
        + style.border().resolve_or_zero(parent.edge_basis, calc);
    let box_sizing_adjustment =
        if style.box_sizing() == BoxSizing::ContentBox { edge_inset.sum_axes() } else { Size::ZERO };
    let resolve = |size: Size<Dimension>| size.maybe_resolve(Size::NONE, calc).maybe_add(box_sizing_adjustment);
    let content_size = resolve(style.size())
        .maybe_clamp(resolve(style.min_size()), resolve(style.max_size()))
        .maybe_sub((edge_inset + crate::compute::scrollbar_gutters(&style)).sum_axes());
    let standalone_tracks = |axis: AbsoluteAxis, repetitions: u16| {
        let mut tracks = Vec::new();
        if span.axis(axis).is_none() {
            initialize_grid_tracks(&mut tracks, *occupancy.track_counts(axis), &style, axis, repetitions, |_| true);
        }
        tracks
    };
    let standalone_tracks = Size {
        width: standalone_tracks(AbsoluteAxis::Horizontal, column_repetitions),
        height: standalone_tracks(AbsoluteAxis::Vertical, row_repetitions),
    };
    let justify_content = style.justify_content().unwrap_or(JustifyContent::STRETCH);
    let item_inline_axis = style.grid_item_inline_axis().absolute_axis();
    let synthesized_baseline = style.grid_synthesized_baselines().width;
    drop(style);
    let own = SubgridParent {
        resolver: &resolver,
        gap,
        edge_basis: parent.edge_basis,
        lines: Size {
            width: occupancy.track_counts(AbsoluteAxis::Horizontal).implicit_lines(),
            height: occupancy.track_counts(AbsoluteAxis::Vertical).implicit_lines(),
        },
    };
    // An item that could take any start of a subgridded axis, such as an item with an automatic position in a grid
    // lanes subgrid, contributes at each start of the span (CSS Grid 3 §3.4). A subgrid of that axis carries its own
    // items there instead (below).
    for axis in [AbsoluteAxis::Horizontal, AbsoluteAxis::Vertical] {
        let Some(span_axis) = span.axis(axis) else {
            continue;
        };
        let lines = Line { start: OriginZeroLine(0), end: OriginZeroLine(span_axis.lines.span() as i16) };
        local = local
            .into_iter()
            .flat_map(|item| {
                let style = tree.get_grid_container_style(item.node);
                let any_start =
                    style.grid_subgrid_any_start_axes().get_abs(axis) && !style.grid_subgridded_axes().get_abs(axis);
                let lines = if any_start { lines } else { axis_lines(&item, axis) };
                at_every_start(item, axis, lines)
            })
            .collect();
    }
    let (_, mut nested_columns) = collect_subgrid_items(tree, &mut local, &own);

    // Moves an item on `axis` into the lines of the parent, with the extra margins of the edges and gaps of the subgrid
    let place = |item: &mut GridItem, axis: AbsoluteAxis| {
        match span.axis(axis) {
            Some(span_axis) => {
                let count = span_axis.lines.span() as i16;
                let local_lines = axis_lines(item, axis);
                let (start, end) = if span_axis.reversed {
                    (count - local_lines.end.0, count - local_lines.start.0)
                } else {
                    (local_lines.start.0, local_lines.end.0)
                };
                set_axis_lines(
                    item,
                    axis,
                    Line { start: span_axis.lines.start + start as u16, end: span_axis.lines.start + end as u16 },
                );
                let mut margin = rect_axis(item.subgrid_margin, axis);
                if span_axis.reversed {
                    margin = Line { start: margin.end, end: margin.start };
                }
                let edge = rect_axis(edges, axis);
                let gutter = gutter_margin(axis);
                let added = Line {
                    start: if start == 0 { edge.start } else { gutter },
                    end: if end == count { edge.end } else { gutter },
                };
                margin.start += added.start;
                margin.end += added.end;
                set_rect_axis(&mut item.subgrid_margin, axis, margin);
                // The margins of a subgrid on an axis that it shares hold the area of a standalone subgrid inside it
                // as well (see `StandaloneArea::enclosing`)
                if let Some(area) = standalone_area_mut(item, axis) {
                    area.outermost_mut().enclosing += added.start + added.end;
                }
            }
            None => {
                // The tracks of the axis belong to the subgrid: the item has its grid area in them. An item that
                // has its area in the tracks of a subgrid inside this one has the area of that subgrid here.
                let counts = *occupancy.track_counts(axis);
                let lines = axis_lines(item, axis);
                let own = lines
                    .start
                    .try_into_track_vec_index(counts)
                    .zip(lines.end.try_into_track_vec_index(counts))
                    .map(|(start, end)| StandaloneArea {
                        tracks: match axis {
                            AbsoluteAxis::Horizontal => standalone_tracks.width.clone(),
                            AbsoluteAxis::Vertical => standalone_tracks.height.clone(),
                        },
                        range: start + 1..end,
                        size: content_size.get_abs(axis),
                        edges: rect_axis(edges, axis).start + rect_axis(edges, axis).end,
                        enclosing: 0.0,
                        outer: None,
                        node: span.node,
                        sized: false,
                    });
                let standalone = standalone_area_mut(item, axis);
                match standalone {
                    Some(inner) => {
                        if let Some(own) = own {
                            inner.enclose(own);
                        }
                    }
                    None => *standalone = own,
                }
                // The item has an estimate of the grid area of the subgrid in the parent
                set_axis_lines(item, axis, area.get_abs(axis));
                // The edges of the subgrid are extra margins of the item there, around those of the subgrids inside it
                let (margin, edge) = (rect_axis(item.subgrid_margin, axis), rect_axis(edges, axis));
                set_rect_axis(
                    &mut item.subgrid_margin,
                    axis,
                    Line { start: margin.start + edge.start, end: margin.end + edge.end },
                );
                match axis {
                    AbsoluteAxis::Horizontal => item.sizes_tracks.width = false,
                    AbsoluteAxis::Vertical => item.sizes_tracks.height = false,
                }
            }
        }
        if item.origin == GridItemOrigin::Child {
            item.origin = GridItemOrigin::SubgridDescendant;
        }
    };
    // The columns of the subgrid are its own: its items that size them keep their lines there, and take the lines of
    // the parent on the rows
    let own_columns = span.axis(AbsoluteAxis::Horizontal).is_none().then(|| {
        let mut items: Vec<GridItem> = local.iter().filter(|item| item.sizes_tracks.width).cloned().collect();
        for item in &mut items {
            place(item, AbsoluteAxis::Vertical);
        }
        let column_edges = rect_axis(edges, AbsoluteAxis::Horizontal);
        StandaloneColumns {
            subgrid: subgrid.clone(),
            area: StandaloneArea {
                tracks: standalone_tracks.width.clone(),
                range: 1..standalone_tracks.width.len().saturating_sub(1),
                size: content_size.width,
                edges: column_edges.start + column_edges.end,
                enclosing: 0.0,
                outer: None,
                node: span.node,
                sized: false,
            },
            counts: *occupancy.track_counts(AbsoluteAxis::Horizontal),
            items,
            justify_content,
            item_inline_axis,
            synthesized_baseline,
        }
    });
    for item in &mut local {
        place(item, AbsoluteAxis::Horizontal);
        place(item, AbsoluteAxis::Vertical);
    }
    // The subgrids inside this one with their own columns have their area and their items in the lines of the parent
    for columns in &mut nested_columns {
        place(&mut columns.subgrid, AbsoluteAxis::Horizontal);
        place(&mut columns.subgrid, AbsoluteAxis::Vertical);
        for item in &mut columns.items {
            place(item, AbsoluteAxis::Vertical);
        }
    }
    // A hypothetical empty item in each edge track of a subgridded axis that no item sizes carries the margin, border,
    // padding and scrollbar gutter of the subgrid at that edge into the sizes of the parent tracks (CSS Grid 2 §9). A
    // subgrid without items on the axis is an empty item in each track that it spans, so its gutters widen it too.
    let mut edge_items = Vec::new();
    for axis in [AbsoluteAxis::Horizontal, AbsoluteAxis::Vertical] {
        let Some(span_axis) = span.axis(axis).filter(|span_axis| span_axis.lines.span() > 0) else {
            continue;
        };
        let (first, last) = (span_axis.lines.start, span_axis.lines.end - 1u16);
        let edge = rect_axis(edges, axis);
        let sizing_lines: Vec<Line<OriginZeroLine>> =
            local.iter().filter(|item| item.sizes_tracks.get_abs(axis)).map(|item| axis_lines(item, axis)).collect();
        let (tracks, gutter) = if sizing_lines.is_empty() {
            ((first.0..=last.0).map(OriginZeroLine).collect(), gutter_margin(axis))
        } else {
            let mut tracks = Vec::from([first, last]);
            tracks.dedup();
            tracks.retain(|track| !sizing_lines.iter().any(|lines| lines.start <= *track && lines.end > *track));
            (tracks, 0.0)
        };
        edge_items.extend(tracks.into_iter().map(|track| {
            let margin = Line {
                start: if track == first { edge.start } else { gutter },
                end: if track == last { edge.end } else { gutter },
            };
            let lines = Line { start: track, end: track + 1u16 };
            edge_item::<Tree::CustomIdent>(span.node, axis, lines, area, margin)
        }));
    }
    local.extend(edge_items);
    local.retain(|item| item.sizes_tracks.width || item.sizes_tracks.height);

    // A subgrid that could take any start of an axis places each item in every parent track of that axis that the
    // item could span (CSS Grid 3 §3.4.1)
    for axis in [AbsoluteAxis::Horizontal, AbsoluteAxis::Vertical] {
        if !any_start.get_abs(axis) || span.axis(axis).is_none() {
            continue;
        }
        let lines = parent.lines.get_abs(axis);
        local = local.into_iter().flat_map(|item| at_every_start(item, axis, lines)).collect();
    }
    (local, own_columns.into_iter().chain(nested_columns).collect())
}

/// `item` at each start on `axis` from which its span fits in `lines`
fn at_every_start(item: GridItem, axis: AbsoluteAxis, lines: Line<OriginZeroLine>) -> impl Iterator<Item = GridItem> {
    let count = axis_lines(&item, axis).span() as i16;
    (lines.start.0..=lines.end.0 - count).map(move |start| {
        let mut copy = item.clone();
        set_axis_lines(&mut copy, axis, Line { start: OriginZeroLine(start), end: OriginZeroLine(start + count) });
        copy
    })
}

/// The own columns of a subgrid whose columns are standalone, with the items of the subgrid that size them (CSS Grid 2
/// §9). The subgrid sizes them as its own layout does, once its parent has sized its columns and before the parent
/// sizes its rows, where its items have the inline space of their columns (CSS Grid 2 §12.1).
#[derive(Debug, Clone)]
pub(super) struct StandaloneColumns {
    /// The subgrid as an item of the parent: its lines there, and its area in the columns of a subgrid around it
    subgrid: GridItem,
    /// The columns of the subgrid: the area of a hypothetical item that spans all of them
    area: StandaloneArea,
    /// The track counts of the columns of the subgrid
    counts: TrackCounts,
    /// The items of the subgrid that size its columns, in its own columns and in the rows of the parent
    items: Vec<GridItem>,
    /// The content alignment of the subgrid in its columns
    justify_content: JustifyContent,
    /// The inline axis of the items of the subgrid
    item_inline_axis: AbsoluteAxis,
    /// Where an item of the subgrid without a baseline in its columns synthesizes one
    synthesized_baseline: SynthesizedBaseline,
}

/// Sizes the own columns of each subgrid of `subgrids` (see [`StandaloneColumns`]) in the parent columns `columns`
/// and rows `rows`, with the track counts `counts`, and gives their sizes to the areas of the items of the parent
/// `items`. `get_track_size_estimate`, `available_grid_space` and `inner_node_size` are those of the parent for the
/// sizes of its rows.
#[allow(clippy::too_many_arguments)]
pub(super) fn size_standalone_columns<Tree: LayoutPartialTree>(
    tree: &mut Tree,
    subgrids: &mut [StandaloneColumns],
    items: &mut [GridItem],
    columns: &[GridTrack],
    rows: &[GridTrack],
    counts: Size<TrackCounts>,
    available_grid_space: Size<AvailableSpace>,
    inner_node_size: Size<Option<f32>>,
    get_track_size_estimate: fn(&GridTrack, Option<f32>, &Tree) -> Option<f32>,
) {
    for index in 0..subgrids.len() {
        let (done, later) = subgrids.split_at_mut(index + 1);
        let subgrid = &done[index];
        let mut placed = subgrid.subgrid.clone();
        resolve_item_track_indexes(core::slice::from_mut(&mut placed), counts.width, counts.height);
        let parent_area = sum_f64(
            columns[placed.track_range_excluding_lines(AbstractAxis::Inline)].iter().map(|track| track.base_size),
        );
        // The subgrid lays out as an item of the parent: in its grid area, less the margins of the subgrids around it
        let content = {
            let calc = |val: *const (), basis: f32| tree.calc(val, basis);
            let grid_area = match &placed.standalone_area.width {
                Some(outer) => outer.size(Some(parent_area), &calc),
                None => Some(parent_area),
            };
            let margin = placed.subgrid_margin.left + placed.subgrid_margin.right;
            subgrid.area.content(grid_area.map(|area| area - margin), &calc)
        };

        let mut size_tracks = |content: Option<f32>, available: AvailableSpace| {
            let mut tracks = subgrid.area.tracks.clone();
            let mut other_tracks = rows.to_vec();
            let mut sizing_items = subgrid.items.clone();
            resolve_item_track_indexes(&mut sizing_items, subgrid.counts, counts.height);
            determine_if_item_crosses_flexible_or_intrinsic_tracks(&mut sizing_items, &tracks, &other_tracks);
            track_sizing_algorithm(
                tree,
                AbstractAxis::Inline,
                subgrid.item_inline_axis,
                subgrid.synthesized_baseline,
                content,
                None,
                None,
                subgrid.justify_content,
                AlignContent::START,
                Size { width: available, ..available_grid_space },
                Size { width: content, ..inner_node_size },
                &mut tracks,
                &mut other_tracks,
                &mut sizing_items,
                get_track_size_estimate,
            );
            tracks
        };
        // A subgrid with an automatic width that does not stretch has its fit-content width in its grid area (CSS Grid
        // 2 §6.2)
        let stretches = placed.justify_self == AlignSelf::STRETCH
            && !placed.margin.left.is_auto()
            && !placed.margin.right.is_auto();
        let extent = |tracks: &[GridTrack]| sum_f64(tracks.iter().map(|track| track.base_size));
        let fit_content = match content {
            Some(content) if !stretches && subgrid.area.size.is_none() => {
                let max_content = extent(&size_tracks(None, AvailableSpace::MaxContent));
                let min_content = extent(&size_tracks(None, AvailableSpace::MinContent));
                Some(f32_min(max_content, f32_max(min_content, content)))
            }
            _ => content,
        };
        let tracks =
            size_tracks(fit_content, fit_content.map_or(AvailableSpace::MaxContent, AvailableSpace::Definite));

        let node = subgrid.area.node;
        for item in items.iter_mut() {
            if let Some(area) = &mut item.standalone_area.width {
                area.take_sizes(node, &tracks);
            }
        }
        for subgrid in later {
            if let Some(area) = &mut subgrid.subgrid.standalone_area.width {
                area.take_sizes(node, &tracks);
            }
        }
    }
}

/// The tracks of a standalone axis of a subgrid that hold an item of the subgrid (CSS Grid 2 §9), from which the item
/// has its grid area on that axis while its parent grid sizes its tracks
#[derive(Debug, Clone)]
pub(in crate::compute::grid) struct StandaloneArea {
    /// The tracks and gutters of the axis of the subgrid
    tracks: Vec<GridTrack>,
    /// The tracks and gutters of the item among `tracks`
    range: core::ops::Range<usize>,
    /// The definite content-box size of the subgrid on the axis from its style
    size: Option<f32>,
    /// The sum of the margins, borders, paddings and scrollbar gutters of the subgrid on the axis
    edges: f32,
    /// The extra margins of the subgrids between the subgrid and the grid that holds its area (`outer`, else the parent
    /// grid), which share the axis with their parents: their edges and the differences of their gaps (CSS Grid 2 §9).
    /// The grid area of the subgrid there holds them
    enclosing: f32,
    /// The area of the subgrid in the tracks of a subgrid around it whose axis is standalone too: the subgrid has its
    /// grid area there, not in the parent grid
    outer: Option<Box<StandaloneArea>>,
    /// The subgrid
    node: NodeId,
    /// `tracks` have their used sizes (see [`size_standalone_columns`])
    sized: bool,
}

impl StandaloneArea {
    /// Puts `outer`, the area of the outermost subgrid of these areas in the tracks of a subgrid around it, around them
    fn enclose(&mut self, outer: StandaloneArea) {
        match &mut self.outer {
            Some(area) => area.enclose(outer),
            None => self.outer = Some(Box::new(outer)),
        }
    }

    /// The outermost of these areas
    fn outermost_mut(&mut self) -> &mut StandaloneArea {
        match self.outer {
            Some(ref mut outer) => outer.outermost_mut(),
            None => self,
        }
    }

    /// The grid area of the item, with the edges of the subgrids of these areas and the margins around each, when the
    /// outermost subgrid has the grid area `subgrid_area` in its parent grid (see `span`): the extra margins of the
    /// item leave it the extent of its tracks. `None` when it is not known.
    pub(in crate::compute::grid) fn size(
        &self,
        subgrid_area: Option<f32>,
        calc: &impl Fn(*const (), f32) -> f32,
    ) -> Option<f32> {
        Some(self.span(subgrid_area, calc)? + self.margins())
    }

    /// Gives the tracks of the subgrid `node` among these areas their used sizes `tracks`
    fn take_sizes(&mut self, node: NodeId, tracks: &[GridTrack]) {
        if self.node == node {
            self.tracks = tracks.to_vec();
            self.sized = true;
        }
        if let Some(outer) = &mut self.outer {
            outer.take_sizes(node, tracks);
        }
    }

    /// The content-box size of the subgrid on the axis, when the outermost subgrid has the grid area `subgrid_area` in
    /// its parent grid: its own size, or its area in the subgrid around it, else `subgrid_area`, less its edges and the
    /// margins around it (`enclosing`)
    fn content(&self, subgrid_area: Option<f32>, calc: &impl Fn(*const (), f32) -> f32) -> Option<f32> {
        let area = match &self.outer {
            Some(outer) => outer.span(subgrid_area, calc),
            None => subgrid_area,
        };
        self.size.or_else(|| area.map(|area| f32_max(area - self.enclosing - self.edges, 0.0)))
    }

    /// The edges of the subgrids of these areas and the margins around each (`enclosing`)
    fn margins(&self) -> f32 {
        self.edges + self.enclosing + self.outer.as_ref().map_or(0.0, |outer| outer.margins())
    }

    /// The extent of the tracks of the item in the subgrid, when the outermost subgrid has the grid area
    /// `subgrid_area` in its parent grid (CSS Grid 2 §12.1): the used sizes of the tracks once the subgrid has sized
    /// them. Before, a track has the size of its definite maximum sizing function, and a flexible track its share of
    /// the space that the other tracks leave in the content box of the subgrid (§12.7.1). Without a size for each of
    /// its tracks, the item has the space that the other tracks leave, which its tracks stretch to fill (§12.8).
    /// `None` when neither is known.
    fn span(&self, subgrid_area: Option<f32>, calc: &impl Fn(*const (), f32) -> f32) -> Option<f32> {
        if self.sized {
            return Some(sum_f64(self.tracks[self.range.clone()].iter().map(|track| track.base_size)));
        }
        let content = self.content(subgrid_area, calc);
        let definite = |track: &GridTrack| track.max_track_sizing_function.definite_value(content, calc);
        let fr = || {
            let others = sum_f64_option(self.tracks.iter().filter(|track| !track.is_flexible()).map(definite))?;
            let flex = self.tracks.iter().map(GridTrack::flex_factor).sum::<f32>();
            Some(f32_max(content? - others, 0.0) / f32_max(flex, 1.0))
        };
        let size = |track: &GridTrack| {
            if track.is_flexible() { Some(fr()? * track.flex_factor()) } else { definite(track) }
        };
        let (before, rest) = self.tracks.split_at(self.range.start);
        let (inside, after) = rest.split_at(self.range.len());
        sum_f64_option(inside.iter().map(size)).or_else(|| {
            let outside = sum_f64_option(before.iter().chain(after).map(size))?;
            Some(f32_max(content? - outside, 0.0))
        })
    }
}

/// A hypothetical empty item of the subgrid `node` on the parent lines `lines` of `axis`, with the margin `margin`
/// there. It sizes no other axis, where it takes the grid area `area` of the subgrid.
fn edge_item<S: CheapCloneStr>(
    node: NodeId,
    axis: AbsoluteAxis,
    lines: Line<OriginZeroLine>,
    area: Size<Line<OriginZeroLine>>,
    margin: Line<f32>,
) -> GridItem {
    let mut item = GridItem::new_with_placement_style_and_order(
        node,
        area.width,
        area.height,
        &crate::style::Style::<S>::DEFAULT,
        AlignItems::START,
        AlignItems::START,
        0,
    );
    set_axis_lines(&mut item, axis, lines);
    set_rect_axis(&mut item.subgrid_margin, axis, margin);
    item.origin = GridItemOrigin::SubgridEdge;
    item.sizes_tracks = Size { width: axis == AbsoluteAxis::Horizontal, height: axis == AbsoluteAxis::Vertical };
    item
}

/// Puts the items of `items` that size the tracks of `axis` first, and returns how many there are
pub(super) fn sizing_items(items: &mut [GridItem], axis: AbstractAxis) -> usize {
    items.sort_by_key(|item| !item.sizes_tracks(axis));
    items.iter().take_while(|item| item.sizes_tracks(axis)).count()
}

/// The parent tracks of one subgridded axis, with the sizes that `size` gives. They have no sizes if a spanned track has
/// none.
fn axis_tracks<S: CheapCloneStr>(
    span: &SpanAxis<S>,
    tracks: Option<(&[GridTrack], TrackCounts)>,
    size: impl Fn(&GridTrack) -> Option<f32>,
    aligned: bool,
) -> SubgridAxisTracks<S> {
    let Some((tracks, counts)) = tracks else {
        return SubgridAxisTracks { line_names: span.line_names.clone(), sizes: None, gutters: Vec::new() };
    };
    let first = span.lines.start.into_track_vec_index(counts);
    let last = span.lines.end.into_track_vec_index(counts);
    // The spanned tracks and the gutters between them
    let spanned = &tracks[first + 1..last];
    let mut sizes: Option<Vec<f32>> = spanned.iter().step_by(2).map(&size).collect();
    let mut gutters: Vec<f32> = (1..spanned.len())
        .step_by(2)
        .map(|index| {
            if aligned {
                let (before, after) = (&spanned[index - 1], &spanned[index + 1]);
                after.offset - (before.offset + before.base_size)
            } else {
                size(&spanned[index]).unwrap_or(0.0)
            }
        })
        .collect();
    if span.reversed {
        if let Some(sizes) = &mut sizes {
            sizes.reverse();
        }
        gutters.reverse();
    }
    SubgridAxisTracks { line_names: span.line_names.clone(), sizes, gutters }
}

/// Gives each subgrid of `spans` the rows of its span that have a definite maximum size, for the grid height `height`,
/// while the parent sizes its columns (CSS Grid 2 §12.1). The columns have no sizes yet.
pub(super) fn hand_over_definite_rows<Tree: LayoutGridContainer>(
    tree: &mut Tree,
    spans: &[SubgridSpan<Tree::CustomIdent>],
    rows: &[GridTrack],
    counts: TrackCounts,
    height: Option<f32>,
) {
    for span in spans {
        let size =
            |row: &GridTrack| row.max_track_sizing_function.definite_value(height, |val, basis| tree.calc(val, basis));
        let tracks = SubgridTracks {
            columns: span.axes.width.as_ref().map(|axis| axis_tracks(axis, None, size, false)),
            rows: span.axes.height.as_ref().map(|axis| axis_tracks(axis, Some((rows, counts)), size, false)),
        };
        tree.set_subgrid_tracks(span.node, tracks);
    }
}

/// Gives each subgrid of `spans` the parent tracks of its span (CSS Grid 2 §9): their line names, and their sizes and
/// gutters once `columns` or `rows` are sized. The gutters of `aligned` tracks include the space that content
/// alignment puts there.
pub(super) fn hand_over_tracks<Tree: LayoutGridContainer>(
    tree: &mut Tree,
    spans: &[SubgridSpan<Tree::CustomIdent>],
    columns: Option<(&[GridTrack], TrackCounts)>,
    rows: Option<(&[GridTrack], TrackCounts)>,
    aligned: bool,
) {
    let size = |track: &GridTrack| Some(track.base_size);
    for span in spans {
        let tracks = SubgridTracks {
            columns: span.axes.width.as_ref().map(|axis| axis_tracks(axis, columns, size, aligned)),
            rows: span.axes.height.as_ref().map(|axis| axis_tracks(axis, rows, size, aligned)),
        };
        tree.set_subgrid_tracks(span.node, tracks);
    }
}

/// Replaces `tracks`, the tracks of a subgridded axis, with the used tracks of the subgrid from the parent tracks
/// `inherited` (see [`SubgridAxisTracks::used_tracks`]).
pub(super) fn inherit_tracks<S: CheapCloneStr>(
    tracks: &mut GridTrackVec<GridTrack>,
    inherited: &SubgridAxisTracks<S>,
    edges: Line<f32>,
    gap: impl FnOnce(f32) -> Option<f32>,
) {
    let Some(used) = inherited.used_tracks(edges, gap) else {
        return;
    };
    let outer_gutter = || {
        let mut gutter = GridTrack::gutter(LengthPercentage::length(0.0));
        gutter.collapse();
        gutter
    };
    tracks.clear();
    tracks.push(outer_gutter());
    for (index, &size) in used.sizes.iter().enumerate() {
        tracks.push(GridTrack::new(MinTrackSizingFunction::length(size), MaxTrackSizingFunction::length(size)));
        if let Some(&gutter) = used.gutters.get(index) {
            tracks.push(GridTrack::gutter(LengthPercentage::length(gutter)));
        }
    }
    tracks.push(outer_gutter());
}
