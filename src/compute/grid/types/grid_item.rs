//! Contains GridItem used to represent a single grid item during layout
use super::GridTrack;
use crate::compute::grid::subgrid::StandaloneArea;
use crate::compute::grid::util::{sum_f64, sum_f64_option};
use crate::compute::grid::OriginZeroLine;
use crate::geometry::{AbsoluteAxis, AbstractAxis};
use crate::geometry::{Line, Point, Rect, Size};
use crate::style::{
    AlignItems, AlignItemsKeyword, AlignSelf, AvailableSpace, BaselineGroup, Dimension, LengthPercentageAuto, Overflow,
};
use crate::tree::{
    InlinePercentageBasis, LayoutInput, LayoutPartialTree, LayoutPartialTreeExt, NodeId, RunMode, SizingMode,
};
use crate::util::{MaybeMath, MaybeResolve, ResolveOrZero};
use crate::{BoxSizing, GridItemStyle, LengthPercentage};
use core::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// The intrinsic contribution currently being measured for a grid item
pub(in crate::compute::grid) enum IntrinsicContribution {
    /// The min-content contribution
    MinContent,
    /// The max-content contribution
    MaxContent,
    /// The automatic minimum contribution
    Minimum,
}

/// Resolve the preferred-size percentage basis for an intrinsic contribution
#[inline(always)]
fn preferred_size_basis(
    grid_area_size: Size<Option<f32>>,
    contribution_axis: AbstractAxis,
    contribution: IntrinsicContribution,
    is_replaced: bool,
) -> Size<Option<f32>> {
    let mut basis = grid_area_size;
    if basis.get(contribution_axis).is_none() && is_replaced && contribution == IntrinsicContribution::MinContent {
        basis.set(contribution_axis, Some(0.0));
    }
    basis
}

/// Resolve the minimum-size percentage basis for an intrinsic contribution
#[inline(always)]
fn minimum_size_basis(grid_area_size: Size<Option<f32>>, contribution_axis: AbstractAxis) -> Size<Option<f32>> {
    let mut basis = grid_area_size;
    if basis.get(contribution_axis).is_none() {
        basis.set(contribution_axis, Some(0.0));
    }
    basis
}

/// Resolve the logical inline percentage basis, breaking a cycle only in the active contribution axis
#[inline(always)]
fn inline_percentage_basis(
    grid_area_size: Size<Option<f32>>,
    inline_axis: AbsoluteAxis,
    contribution_axis: AbstractAxis,
) -> Option<f32> {
    grid_area_size.get_abs(inline_axis).or_else(|| (inline_axis == contribution_axis.as_abs_naive()).then_some(0.0))
}

/// Where a grid item comes from
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::compute::grid) enum GridItemOrigin {
    /// A child of the grid
    Child,
    /// An item of a subgrid of the grid, which sizes the tracks of the grid in the subgridded axes (CSS Grid 2 §9)
    SubgridDescendant,
    /// A hypothetical empty item in an edge track of a subgrid, which carries the edge of the subgrid into the base
    /// size of the track (CSS Grid 2 §9). It has no content, thus it sets no growth limit.
    SubgridEdge,
}

/// Represents a single grid item
#[derive(Debug, Clone)]
pub(in super::super) struct GridItem {
    /// The id of the node that this item represents
    pub node: NodeId,

    /// The order of the item in the children array
    ///
    /// We sort the list of grid items during track sizing. This field allows us to sort back the original order
    /// for final positioning
    pub source_order: u16,

    /// The item's definite row-start and row-end, as resolved by the placement algorithm
    /// (in origin-zero coordinates)
    pub row: Line<OriginZeroLine>,
    /// The items definite column-start and column-end, as resolved by the placement algorithm
    /// (in origin-zero coordinates)
    pub column: Line<OriginZeroLine>,

    /// Is it a compressible replaced element?
    /// https://drafts.csswg.org/css-sizing-3/#min-content-zero
    pub is_compressible_replaced: bool,
    /// The item's overflow style
    pub overflow: Point<Overflow>,
    /// The item's box_sizing style
    pub box_sizing: BoxSizing,
    /// The item's size style
    pub size: Size<Dimension>,
    /// The axes in which the preferred size of the item is an intrinsic size keyword
    pub intrinsic_preferred_size: Size<bool>,
    /// The item's min_size style
    pub min_size: Size<Dimension>,
    /// The item's max_size style
    pub max_size: Size<Dimension>,
    /// The item's aspect_ratio style
    pub aspect_ratio: Option<f32>,
    /// The item's padding style
    pub padding: Rect<LengthPercentage>,
    /// The item's border style
    pub border: Rect<LengthPercentage>,
    /// The item's margin style
    pub margin: Rect<LengthPercentageAuto>,
    /// Where the item comes from
    pub origin: GridItemOrigin,
    /// The axes whose tracks the item sizes (`width`: the columns, `height`: the rows). A subgrid sizes no track of
    /// a subgridded axis: its items do (CSS Grid 2 §9).
    pub sizes_tracks: Size<bool>,
    /// The extra margins that the subgrids between the grid and the item add at their edges and their inner gutters
    /// (CSS Grid 2 §9)
    pub subgrid_margin: Rect<f32>,
    /// The tracks of the subgrid that holds the item on each standalone axis of that subgrid (`width`: the columns,
    /// `height`: the rows), which give the item its grid area there (CSS Grid 2 §9)
    pub standalone_area: Size<Option<StandaloneArea>>,
    /// The item's align_self property, or the parent's align_items property is not set
    pub align_self: AlignSelf,
    /// The item's justify_self property, or the parent's justify_items property is not set
    pub justify_self: AlignSelf,
    /// The groups of the item whose baseline alignment pads its content (CSS Box Alignment 3 §5.1)
    pub content_baseline_groups: Size<Option<BaselineGroup>>,
    /// The extra margins of the baseline-aligned item that align its baseline with the baselines of its
    /// baseline-sharing group: at the start of an axis for a first baseline, at the end for a last baseline (CSS Grid 2
    /// §12.5 step 1)
    pub baseline_shim: Rect<f32>,

    /// The item's definite row-start and row-end (same as `row` field, except in a different coordinate system)
    /// (as indexes into the Vec<GridTrack> stored in a grid's AbstractAxisTracks)
    pub row_indexes: Line<u16>,
    /// The items definite column-start and column-end (same as `column` field, except in a different coordinate system)
    /// (as indexes into the Vec<GridTrack> stored in a grid's AbstractAxisTracks)
    pub column_indexes: Line<u16>,

    /// Whether the item crosses a flexible row
    pub crosses_flexible_row: bool,
    /// Whether the item crosses a flexible column
    pub crosses_flexible_column: bool,
    /// Whether the item crosses a intrinsic row
    pub crosses_intrinsic_row: bool,
    /// Whether the item crosses a intrinsic column
    pub crosses_intrinsic_column: bool,

    // Caches for intrinsic size computation. These caches are only valid for a single run of the track-sizing algorithm.
    /// Cache for the known_dimensions input to intrinsic sizing computation
    pub grid_area_size_cache: Option<Size<Option<f32>>>,
    /// Cache for the min-content size
    pub min_content_contribution_cache: Size<Option<f32>>,
    /// Cache for the minimum contribution
    pub minimum_contribution_cache: Size<Option<f32>>,
    /// Cache for the max-content size
    pub max_content_contribution_cache: Size<Option<f32>>,

    /// The final position of the border box. Used to compute the baselines of the container.
    pub location: Point<f32>,
    /// The final size of the border box. Used to compute the baselines of the container.
    pub border_box_size: Size<f32>,
    /// The first and the last baselines of the laid-out item. Used to compute the baselines of the container.
    pub baselines: Line<Point<Option<f32>>>,
}

impl GridItem {
    /// Create a new item given a concrete placement in both axes
    pub fn new_with_placement_style_and_order<S: GridItemStyle>(
        node: NodeId,
        col_span: Line<OriginZeroLine>,
        row_span: Line<OriginZeroLine>,
        style: S,
        parent_align_items: AlignItems,
        parent_justify_items: AlignItems,
        source_order: u16,
    ) -> Self {
        GridItem {
            node,
            source_order,
            row: row_span,
            column: col_span,
            is_compressible_replaced: style.is_compressible_replaced(),
            overflow: style.overflow(),
            box_sizing: style.box_sizing(),
            size: style.size(),
            intrinsic_preferred_size: style.intrinsic_preferred_size(),
            min_size: style.min_size(),
            max_size: style.max_size(),
            aspect_ratio: style.aspect_ratio(),
            padding: style.padding(),
            border: style.border(),
            margin: style.margin(),
            origin: GridItemOrigin::Child,
            sizes_tracks: Size { width: true, height: true },
            subgrid_margin: Rect::ZERO,
            standalone_area: Size { width: None, height: None },
            align_self: style.align_self().unwrap_or(parent_align_items),
            justify_self: style.justify_self().unwrap_or(parent_justify_items),
            content_baseline_groups: style.grid_content_baseline_groups(),
            baseline_shim: Rect::ZERO,
            row_indexes: Line { start: 0, end: 0 }, // Properly initialised later
            column_indexes: Line { start: 0, end: 0 }, // Properly initialised later
            crosses_flexible_row: false,            // Properly initialised later
            crosses_flexible_column: false,         // Properly initialised later
            crosses_intrinsic_row: false,           // Properly initialised later
            crosses_intrinsic_column: false,        // Properly initialised later
            grid_area_size_cache: None,
            min_content_contribution_cache: Size::NONE,
            max_content_contribution_cache: Size::NONE,
            minimum_contribution_cache: Size::NONE,
            location: Point::ZERO,
            border_box_size: Size::ZERO,
            baselines: Line { start: Point::NONE, end: Point::NONE },
        }
    }

    /// This item's placement in the specified axis in OriginZero coordinates
    pub fn placement(&self, axis: AbstractAxis) -> Line<OriginZeroLine> {
        match axis {
            AbstractAxis::Block => self.row,
            AbstractAxis::Inline => self.column,
        }
    }

    /// This item's placement in the specified axis as GridTrackVec indices
    pub fn placement_indexes(&self, axis: AbstractAxis) -> Line<u16> {
        match axis {
            AbstractAxis::Block => self.row_indexes,
            AbstractAxis::Inline => self.column_indexes,
        }
    }

    /// Returns a range which can be used as an index into the GridTrackVec in the specified axis
    /// which will produce a sub-slice of covering all the tracks and lines that this item spans
    /// excluding the lines that bound it.
    pub fn track_range_excluding_lines(&self, axis: AbstractAxis) -> Range<usize> {
        let indexes = self.placement_indexes(axis);
        (indexes.start as usize + 1)..(indexes.end as usize)
    }

    /// Returns the number of tracks that this item spans in the specified axis
    pub fn span(&self, axis: AbstractAxis) -> u16 {
        match axis {
            AbstractAxis::Block => self.row.span(),
            AbstractAxis::Inline => self.column.span(),
        }
    }

    /// The baseline-sharing group of the item on `axis`, when it aligns its box or its content by a baseline there
    pub fn baseline_group(&self, axis: AbstractAxis) -> Option<BaselineGroup> {
        self.self_baseline_group(axis).or_else(|| self.content_baseline_groups.get(axis))
    }

    /// The baseline-sharing group of the item on `axis`, when its box has baseline alignment there: `justify-self` on
    /// the columns, `align-self` on the rows
    pub fn self_baseline_group(&self, axis: AbstractAxis) -> Option<BaselineGroup> {
        let alignment = match axis {
            AbstractAxis::Inline => self.justify_self,
            AbstractAxis::Block => self.align_self,
        };
        match alignment.keyword {
            AlignItemsKeyword::Baseline => Some(BaselineGroup::First),
            AlignItemsKeyword::LastBaseline => Some(BaselineGroup::Last),
            _ => None,
        }
    }

    /// The part of the baseline shim that is a margin of the item. The shim of content alignment is padding inside its
    /// border box (CSS Box Alignment 3 §5.1).
    pub fn baseline_shim_around_box(&self) -> Rect<f32> {
        let mut shim = self.baseline_shim;
        if self.self_baseline_group(AbstractAxis::Inline).is_none() {
            (shim.left, shim.right) = (0.0, 0.0);
        }
        if self.self_baseline_group(AbstractAxis::Block).is_none() {
            (shim.top, shim.bottom) = (0.0, 0.0);
        }
        shim
    }

    /// Shows if the size of the item on `axis` depends on the size of a track that its content sizes: a percentage
    /// size, minimum or maximum in an intrinsic track, or in a flexible track of a grid whose inner size
    /// `axis_inner_size` on `axis` is indefinite (CSS Grid 2 §10.6)
    pub fn size_depends_on_content_sized_track(&self, axis: AbstractAxis, axis_inner_size: Option<f32>) -> bool {
        let percentage =
            [self.size, self.min_size, self.max_size].iter().any(|size| size.get(axis).into_raw().uses_percentage());
        percentage
            && (self.crosses_intrinsic_track(axis) || self.crosses_flexible_track(axis) && axis_inner_size.is_none())
    }

    /// Shows if the item sizes the tracks of `axis`
    pub fn sizes_tracks(&self, axis: AbstractAxis) -> bool {
        self.sizes_tracks.get(axis)
    }

    /// Returns the pre-computed value indicating whether the grid item crosses a flexible track in
    /// the specified axis
    pub fn crosses_flexible_track(&self, axis: AbstractAxis) -> bool {
        match axis {
            AbstractAxis::Inline => self.crosses_flexible_column,
            AbstractAxis::Block => self.crosses_flexible_row,
        }
    }

    /// Returns the pre-computed value indicating whether the grid item crosses an intrinsic track in
    /// the specified axis
    pub fn crosses_intrinsic_track(&self, axis: AbstractAxis) -> bool {
        match axis {
            AbstractAxis::Inline => self.crosses_intrinsic_column,
            AbstractAxis::Block => self.crosses_intrinsic_row,
        }
    }

    /// For an item spanning multiple tracks, the upper limit used to calculate its limited min-/max-content contribution is the
    /// sum of the fixed max track sizing functions of any tracks it spans, and is applied if it only spans such tracks.
    pub fn spanned_track_limit(
        &mut self,
        axis: AbstractAxis,
        axis_tracks: &[GridTrack],
        axis_parent_size: Option<f32>,
        resolve_calc_value: &dyn Fn(*const (), f32) -> f32,
    ) -> Option<f32> {
        let spanned_tracks = &axis_tracks[self.track_range_excluding_lines(axis)];
        let tracks_all_fixed = spanned_tracks.iter().all(|track| {
            track.max_track_sizing_function.definite_limit(axis_parent_size, resolve_calc_value).is_some()
        });
        if tracks_all_fixed {
            let limit = sum_f64(spanned_tracks.iter().map(|track| {
                track.max_track_sizing_function.definite_limit(axis_parent_size, resolve_calc_value).unwrap()
            }));
            Some(limit)
        } else {
            None
        }
    }

    /// Similar to the spanned_track_limit, but excludes FitContent arguments from the limit.
    /// Used to clamp the automatic minimum contributions of an item
    pub fn spanned_fixed_track_limit(
        &mut self,
        axis: AbstractAxis,
        axis_tracks: &[GridTrack],
        axis_parent_size: Option<f32>,
        resolve_calc_value: &dyn Fn(*const (), f32) -> f32,
    ) -> Option<f32> {
        let spanned_tracks = &axis_tracks[self.track_range_excluding_lines(axis)];
        let tracks_all_fixed = spanned_tracks.iter().all(|track| {
            track.max_track_sizing_function.definite_value(axis_parent_size, resolve_calc_value).is_some()
        });
        if tracks_all_fixed {
            let limit = sum_f64(spanned_tracks.iter().map(|track| {
                track.max_track_sizing_function.definite_value(axis_parent_size, resolve_calc_value).unwrap()
            }));
            Some(limit)
        } else {
            None
        }
    }

    /// Compute the known_dimensions to be passed to the child sizing functions
    /// The key thing that is being done here is applying stretch alignment, which is necessary to
    /// allow percentage sizes further down the tree to resolve properly in some cases
    fn known_dimensions(
        &self,
        tree: &mut impl LayoutPartialTree,
        grid_area_size: Size<Option<f32>>,
        item_inline_axis: AbsoluteAxis,
        contribution_axis: AbstractAxis,
        contribution: IntrinsicContribution,
    ) -> Size<Option<f32>> {
        let margins =
            self.margins_axis_sums_with_baseline_shims(grid_area_size, item_inline_axis, contribution_axis, tree);

        let aspect_ratio = self.aspect_ratio;
        // CSS resolves percentage padding and border against the inline size of the containing
        // block. For a grid item under intrinsic measurement, that inline-size basis is the grid
        // area's logical inline size when it is definite.
        // Spec:
        // https://www.w3.org/TR/css-grid-1/#item-margins
        // https://www.w3.org/TR/CSS22/box.html#padding-properties
        let edge_basis = inline_percentage_basis(grid_area_size, item_inline_axis, contribution_axis);
        let padding = self.padding.resolve_or_zero(edge_basis, |val, basis| tree.calc(val, basis));
        let border = self.border.resolve_or_zero(edge_basis, |val, basis| tree.calc(val, basis));
        let padding_border_size = (padding + border).sum_axes();
        let box_sizing_adjustment =
            if self.box_sizing == BoxSizing::ContentBox { padding_border_size } else { Size::ZERO };
        let preferred_size_basis =
            preferred_size_basis(grid_area_size, contribution_axis, contribution, self.is_compressible_replaced);
        let minimum_size_basis = minimum_size_basis(grid_area_size, contribution_axis);
        let inherent_size = self
            .size
            .maybe_resolve(preferred_size_basis, |val, basis| tree.calc(val, basis))
            .maybe_apply_aspect_ratio(aspect_ratio)
            .maybe_add(box_sizing_adjustment);
        let min_size = self
            .min_size
            .maybe_resolve(minimum_size_basis, |val, basis| tree.calc(val, basis))
            .maybe_apply_aspect_ratio(aspect_ratio)
            .maybe_add(box_sizing_adjustment);
        let max_size = self
            .max_size
            .maybe_resolve(preferred_size_basis, |val, basis| tree.calc(val, basis))
            .maybe_apply_aspect_ratio(aspect_ratio)
            .maybe_add(box_sizing_adjustment);

        let grid_area_minus_item_margins_size = grid_area_size.maybe_sub(margins);

        // If node is absolutely positioned and width is not set explicitly, then deduce it
        // from left, right and container_content_box if both are set.
        let width = inherent_size.width.or_else(|| {
            // Apply width based on stretch alignment if:
            //  - Alignment style is "stretch"
            //  - The node is not absolutely positioned
            //  - The node does not have auto margins in this axis.
            if !self.margin.left.is_auto() && !self.margin.right.is_auto() && self.justify_self == AlignSelf::STRETCH {
                return grid_area_minus_item_margins_size.width;
            }

            None
        });
        // Reapply aspect ratio after stretch and absolute position width adjustments
        let Size { width, height } =
            Size { width, height: inherent_size.height }.maybe_apply_aspect_ratio(aspect_ratio);

        let height = height.or_else(|| {
            // Apply height based on stretch alignment if:
            //  - Alignment style is "stretch"
            //  - The node is not absolutely positioned
            //  - The node does not have auto margins in this axis.
            if !self.margin.top.is_auto() && !self.margin.bottom.is_auto() && self.align_self == AlignSelf::STRETCH {
                return grid_area_minus_item_margins_size.height;
            }

            None
        });
        // Reapply aspect ratio after stretch and absolute position height adjustments
        let Size { width, height } = Size { width, height }.maybe_apply_aspect_ratio(aspect_ratio);

        // Clamp size by min and max width/height
        let Size { width, height } = Size { width, height }.maybe_clamp(min_size, max_size);

        Size { width, height }
    }

    /// Returns the grid area's size in the specified axis when every spanned track has a definite fixed size.
    ///
    /// During intrinsic sizing, percentages on grid items resolve against the size of the grid area,
    /// not the grid container. If the spanned tracks in an axis are not all definite yet, the grid
    /// area is still indefinite in that axis and percentage-dependent values must stay unresolved here.
    ///
    /// Spec:
    /// https://www.w3.org/TR/css-grid-1/#grid-item-sizing
    /// https://www.w3.org/TR/css-grid-1/#algo-overview
    ///
    /// Compute the available_space to be passed to the child sizing functions
    /// These are estimates based on either the max track sizing function or the provisional base size in the opposite
    /// axis to the one currently being sized.
    /// https://www.w3.org/TR/css-grid-1/#algo-overview
    pub fn grid_area_size(
        &self,
        axis: AbstractAxis,
        axis_tracks: &[GridTrack],
        other_axis_tracks: &[GridTrack],
        available_space: Size<Option<f32>>,
        get_track_size_estimate: impl Fn(&GridTrack, Option<f32>) -> Option<f32>,
        resolve_calc_value: &impl Fn(*const (), f32) -> f32,
    ) -> Size<Option<f32>> {
        let mut size = Size::NONE;
        size.set(
            axis,
            sum_f64_option(axis_tracks[self.track_range_excluding_lines(axis)].iter().map(|track| {
                let min_size =
                    track.min_track_sizing_function.definite_value(available_space.get(axis), resolve_calc_value)?;
                let max_size =
                    track.max_track_sizing_function.definite_value(available_space.get(axis), resolve_calc_value)?;

                if min_size == max_size {
                    Some(track.base_size)
                } else {
                    None
                }
            })),
        );

        let other_axis_area =
            sum_f64_option(other_axis_tracks[self.track_range_excluding_lines(axis.other())].iter().map(|track| {
                get_track_size_estimate(track, available_space.get(axis.other()))
                    .map(|size| size + track.content_alignment_adjustment)
            }));
        // The item of a subgrid on a standalone axis of that subgrid has its area in the tracks of the subgrid
        let standalone_area = match axis.other() {
            AbstractAxis::Inline => &self.standalone_area.width,
            AbstractAxis::Block => &self.standalone_area.height,
        };
        size.set(
            axis.other(),
            match standalone_area {
                Some(standalone_area) => standalone_area.size(other_axis_area, resolve_calc_value),
                None => other_axis_area,
            },
        );

        size
    }

    /// Retrieve the available_space from the cache or compute them using the passed parameters
    pub fn grid_area_size_cached(
        &mut self,
        axis: AbstractAxis,
        axis_tracks: &[GridTrack],
        other_axis_tracks: &[GridTrack],
        available_space: Size<Option<f32>>,
        get_track_size_estimate: impl Fn(&GridTrack, Option<f32>) -> Option<f32>,
        resolve_calc_value: &impl Fn(*const (), f32) -> f32,
    ) -> Size<Option<f32>> {
        self.grid_area_size_cache.unwrap_or_else(|| {
            let grid_area_size = self.grid_area_size(
                axis,
                axis_tracks,
                other_axis_tracks,
                available_space,
                get_track_size_estimate,
                resolve_calc_value,
            );
            self.grid_area_size_cache = Some(grid_area_size);
            grid_area_size
        })
    }

    /// Compute the item's resolved margins for size contributions. Horizontal percentage margins always resolve
    /// to zero if the container size is indefinite as otherwise this would introduce a cyclic dependency.
    #[inline(always)]
    pub fn margins_axis_sums_with_baseline_shims(
        &self,
        grid_area_size: Size<Option<f32>>,
        item_inline_axis: AbsoluteAxis,
        contribution_axis: AbstractAxis,
        tree: &impl LayoutPartialTree,
    ) -> Size<f32> {
        let edge_basis = inline_percentage_basis(grid_area_size, item_inline_axis, contribution_axis);
        (Rect {
            left: self.margin.left.resolve_or_zero(edge_basis, |val, basis| tree.calc(val, basis)),
            right: self.margin.right.resolve_or_zero(edge_basis, |val, basis| tree.calc(val, basis)),
            top: self.margin.top.resolve_or_zero(edge_basis, |val, basis| tree.calc(val, basis)),
            bottom: self.margin.bottom.resolve_or_zero(edge_basis, |val, basis| tree.calc(val, basis)),
        } + self.subgrid_margin
            + self.baseline_shim)
            .sum_axes()
    }

    /// The resolved margins of the item on `axis`, with the extra margins of its subgrids, against the logical inline
    /// size of its grid area
    pub fn resolved_axis_margins(
        &self,
        axis: AbstractAxis,
        grid_area_size: Size<Option<f32>>,
        item_inline_axis: AbsoluteAxis,
        tree: &impl LayoutPartialTree,
    ) -> Line<f32> {
        let edge_basis = inline_percentage_basis(grid_area_size, item_inline_axis, axis);
        let resolve = |margin: LengthPercentageAuto| margin.resolve_or_zero(edge_basis, |val, basis| tree.calc(val, basis));
        match axis {
            AbstractAxis::Inline => Line {
                start: resolve(self.margin.left) + self.subgrid_margin.left,
                end: resolve(self.margin.right) + self.subgrid_margin.right,
            },
            AbstractAxis::Block => Line {
                start: resolve(self.margin.top) + self.subgrid_margin.top,
                end: resolve(self.margin.bottom) + self.subgrid_margin.bottom,
            },
        }
    }

    /// Build the inline percentage basis passed to this item's child layout
    #[inline(always)]
    pub fn child_inline_percentage_basis(
        &self,
        grid_area_size: Size<Option<f32>>,
        item_inline_axis: AbsoluteAxis,
        contribution_axis: AbstractAxis,
    ) -> InlinePercentageBasis {
        InlinePercentageBasis::Explicit(inline_percentage_basis(grid_area_size, item_inline_axis, contribution_axis))
    }

    /// Compute the item's requested intrinsic content contribution from the provided parameters
    pub(in crate::compute::grid) fn content_contribution(
        &self,
        axis: AbstractAxis,
        tree: &mut impl LayoutPartialTree,
        grid_area_size: Size<Option<f32>>,
        item_inline_axis: AbsoluteAxis,
        available_space: Size<Option<f32>>,
        contribution: IntrinsicContribution,
    ) -> f32 {
        if self.origin == GridItemOrigin::SubgridEdge {
            return 0.0;
        }
        let known_dimensions = self.known_dimensions(tree, grid_area_size, item_inline_axis, axis, contribution);
        let indefinite_available_space = match contribution {
            IntrinsicContribution::MinContent => AvailableSpace::MinContent,
            IntrinsicContribution::MaxContent => AvailableSpace::MaxContent,
            IntrinsicContribution::Minimum => unreachable!("minimum contribution is not a content contribution"),
        };

        // The child sees the grid area as its containing block during intrinsic measurement, so
        // percentage box properties resolve against the grid area when that size is definite.
        // Cyclic replaced maxima need the same zero basis as preferred sizes for min-content.
        // Spec:
        // https://www.w3.org/TR/css-grid-1/#grid-item-sizing
        // https://www.w3.org/TR/css-grid-1/#algo-overview
        tree.compute_child_layout(
            self.node,
            LayoutInput {
                known_dimensions,
                parent_size: preferred_size_basis(grid_area_size, axis, contribution, self.is_compressible_replaced),
                inline_percentage_basis: InlinePercentageBasis::Explicit(inline_percentage_basis(
                    grid_area_size,
                    item_inline_axis,
                    axis,
                )),
                available_space: available_space
                    .map(|size| size.map_or(indefinite_available_space, AvailableSpace::Definite)),
                sizing_mode: SizingMode::InherentSize,
                axis: axis.as_abs_naive().into(),
                run_mode: RunMode::ComputeSize,
                vertical_margins_are_collapsible: Line::FALSE,
            },
        )
        .size
        .get(axis)
    }

    /// Retrieve the item's min content contribution from the cache or compute it using the provided parameters
    #[inline(always)]
    pub fn min_content_contribution_cached(
        &mut self,
        axis: AbstractAxis,
        tree: &mut impl LayoutPartialTree,
        grid_area_size: Size<Option<f32>>,
        item_inline_axis: AbsoluteAxis,
        available_space: Size<Option<f32>>,
    ) -> f32 {
        self.min_content_contribution_cache.get(axis).unwrap_or_else(|| {
            let size = self.content_contribution(
                axis,
                tree,
                grid_area_size,
                item_inline_axis,
                available_space,
                IntrinsicContribution::MinContent,
            );
            self.min_content_contribution_cache.set(axis, Some(size));
            size
        })
    }

    /// Retrieve the item's max content contribution from the cache or compute it using the provided parameters
    #[inline(always)]
    pub fn max_content_contribution_cached(
        &mut self,
        axis: AbstractAxis,
        tree: &mut impl LayoutPartialTree,
        grid_area_size: Size<Option<f32>>,
        item_inline_axis: AbsoluteAxis,
        available_space: Size<Option<f32>>,
    ) -> f32 {
        self.max_content_contribution_cache.get(axis).unwrap_or_else(|| {
            let size = self.content_contribution(
                axis,
                tree,
                grid_area_size,
                item_inline_axis,
                available_space,
                IntrinsicContribution::MaxContent,
            );
            self.max_content_contribution_cache.set(axis, Some(size));
            size
        })
    }

    /// The minimum contribution of an item is the smallest outer size it can have.
    /// Specifically:
    ///   - If the item’s computed preferred size behaves as auto or depends on the size of its containing block in the relevant axis:
    ///     Its minimum contribution is the outer size that would result from assuming the item’s used minimum size as its preferred size;
    ///   - Else the item’s minimum contribution is its min-content contribution.
    ///
    /// Because the minimum contribution often depends on the size of the item’s content, it is considered a type of intrinsic size contribution.
    /// See: https://www.w3.org/TR/css-grid-1/#min-size-auto
    pub fn minimum_contribution(
        &mut self,
        tree: &mut impl LayoutPartialTree,
        axis: AbstractAxis,
        axis_tracks: &[GridTrack],
        grid_area_size: Size<Option<f32>>,
        item_inline_axis: AbsoluteAxis,
        inner_node_size: Size<Option<f32>>,
    ) -> f32 {
        let edge_basis = inline_percentage_basis(grid_area_size, item_inline_axis, axis);
        let padding = self.padding.resolve_or_zero(edge_basis, |val, basis| tree.calc(val, basis));
        let border = self.border.resolve_or_zero(edge_basis, |val, basis| tree.calc(val, basis));
        let padding_border_size = (padding + border).sum_axes();
        let box_sizing_adjustment =
            if self.box_sizing == BoxSizing::ContentBox { padding_border_size } else { Size::ZERO };
        let preferred_size_basis =
            preferred_size_basis(grid_area_size, axis, IntrinsicContribution::Minimum, self.is_compressible_replaced);
        let minimum_size_basis = minimum_size_basis(grid_area_size, axis);
        if self.intrinsic_preferred_size.get(axis)
            || self
                .size
                .maybe_resolve(preferred_size_basis, |val, basis| tree.calc(val, basis))
                .maybe_add(box_sizing_adjustment)
                .get(axis)
                .is_some()
        {
            return self.min_content_contribution_cached(axis, tree, grid_area_size, item_inline_axis, grid_area_size);
        }
        self.min_size
            .maybe_resolve(minimum_size_basis, |val, basis| tree.calc(val, basis))
            .maybe_apply_aspect_ratio(self.aspect_ratio)
            .maybe_add(box_sizing_adjustment)
            .get(axis)
            .or_else(|| self.overflow.get(axis).maybe_into_automatic_min_size())
            .unwrap_or_else(|| {
                // Automatic minimum size. See https://www.w3.org/TR/css-grid-1/#min-size-auto

                // To provide a more reasonable default minimum size for grid items, the used value of its automatic minimum size
                // in a given axis is the content-based minimum size if all of the following are true:
                let item_axis_tracks = &axis_tracks[self.track_range_excluding_lines(axis)];

                // it is not a scroll container
                // TODO: support overflow property

                // it spans at least one track in that axis whose min track sizing function is auto
                let spans_auto_min_track = item_axis_tracks
                    .iter()
                    // TODO: should this be 'behaves as auto' rather than just literal auto?
                    .any(|track| track.min_track_sizing_function.is_auto());

                // if it spans more than one track in that axis, none of those tracks are flexible
                let only_span_one_track = item_axis_tracks.len() == 1;
                let spans_a_flexible_track =
                    item_axis_tracks.iter().any(|track| track.max_track_sizing_function.is_fr());

                let use_content_based_minimum =
                    spans_auto_min_track && (only_span_one_track || !spans_a_flexible_track);

                // Otherwise, the automatic minimum size is zero, as usual.
                if use_content_based_minimum {
                    let mut minimum_contribution = self.min_content_contribution_cached(
                        axis,
                        tree,
                        grid_area_size,
                        item_inline_axis,
                        grid_area_size,
                    );

                    // If the item is a compressible replaced element, and has a definite preferred size or maximum size in the
                    // relevant axis, the size suggestion is capped by those sizes; for this purpose, any indefinite percentages
                    // in these sizes are resolved against zero (and considered definite).
                    if self.is_compressible_replaced {
                        let size = self.size.get(axis).maybe_resolve(Some(0.0), |val, basis| tree.calc(val, basis));
                        let max_size =
                            self.max_size.get(axis).maybe_resolve(Some(0.0), |val, basis| tree.calc(val, basis));
                        minimum_contribution = minimum_contribution.maybe_min(size).maybe_min(max_size);
                    }

                    // The content-based minimum size is additionally clamped by the sum of any fixed max track sizing
                    // functions of the tracks the item spans. Note that this clamp does not apply to explicitly specified
                    // preferred or minimum sizes, and that the argument to fit-content() does not clamp the content-based
                    // minimum size in the same way as a fixed max track sizing function.
                    let limit =
                        self.spanned_fixed_track_limit(axis, axis_tracks, inner_node_size.get(axis), &|val, basis| {
                            tree.resolve_calc_value(val, basis)
                        });
                    let margins = self
                        .margins_axis_sums_with_baseline_shims(grid_area_size, item_inline_axis, axis, tree)
                        .get(axis);
                    minimum_contribution.maybe_min(limit.map(|limit| limit - margins))
                } else {
                    0.0
                }
            })
            .max(padding_border_size.get(axis))
    }

    /// Retrieve the item's minimum contribution from the cache or compute it using the provided parameters
    #[inline(always)]
    pub fn minimum_contribution_cached(
        &mut self,
        tree: &mut impl LayoutPartialTree,
        axis: AbstractAxis,
        axis_tracks: &[GridTrack],
        grid_area_size: Size<Option<f32>>,
        item_inline_axis: AbsoluteAxis,
        inner_node_size: Size<Option<f32>>,
    ) -> f32 {
        self.minimum_contribution_cache.get(axis).unwrap_or_else(|| {
            let size =
                self.minimum_contribution(tree, axis, axis_tracks, grid_area_size, item_inline_axis, inner_node_size);
            self.minimum_contribution_cache.set(axis, Some(size));
            size
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::AbsoluteAxis;
    use crate::style_helpers::TaffyAuto;
    use crate::sys::DefaultCheapStr;
    use crate::tree::{Layout, LayoutOutput, TraversePartialTree};
    use crate::Style;

    struct TestTree {
        style: Style,
        last_input: Option<LayoutInput>,
    }

    impl TraversePartialTree for TestTree {
        type ChildIter<'a> = core::iter::Empty<NodeId>;

        fn child_ids(&self, _parent_node_id: NodeId) -> Self::ChildIter<'_> {
            core::iter::empty()
        }

        fn child_count(&self, _parent_node_id: NodeId) -> usize {
            0
        }

        fn get_child_id(&self, _parent_node_id: NodeId, _child_index: usize) -> NodeId {
            panic!("test tree has no children")
        }
    }

    impl LayoutPartialTree for TestTree {
        type CoreContainerStyle<'a> = &'a Style;
        type CustomIdent = DefaultCheapStr;

        fn get_core_container_style(&self, _node_id: NodeId) -> Self::CoreContainerStyle<'_> {
            &self.style
        }

        fn set_unrounded_layout(&mut self, _node_id: NodeId, _layout: &Layout) {}

        fn compute_child_layout(&mut self, _node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
            self.last_input = Some(inputs);
            LayoutOutput::from_outer_size(Size::ZERO)
        }
    }

    #[test]
    fn definite_area_margins_resolve_all_physical_edges() {
        let tree = TestTree { style: Style::default(), last_input: None };
        let margin = LengthPercentageAuto::percent(0.1);
        let item = GridItem::new_with_placement_style_and_order(
            NodeId::new(0),
            Line { start: OriginZeroLine(0), end: OriginZeroLine(1) },
            Line { start: OriginZeroLine(0), end: OriginZeroLine(1) },
            Style::<DefaultCheapStr> {
                margin: Rect { left: margin, right: margin, top: margin, bottom: margin },
                ..Default::default()
            },
            AlignItems::STRETCH,
            AlignItems::STRETCH,
            0,
        );

        let sums = item.margins_axis_sums_with_baseline_shims(
            Size { width: Some(100.0), height: Some(60.0) },
            AbsoluteAxis::Horizontal,
            AbstractAxis::Inline,
            &tree,
        );

        assert_eq!(sums, Size { width: 20.0, height: 20.0 });
    }

    #[test]
    fn cyclic_preferred_size_basis_is_axis_correct() {
        let area = Size { width: None, height: Some(80.0) };

        assert_eq!(preferred_size_basis(area, AbstractAxis::Inline, IntrinsicContribution::MinContent, false), area);
        assert_eq!(preferred_size_basis(area, AbstractAxis::Inline, IntrinsicContribution::MaxContent, false), area);
        assert_eq!(preferred_size_basis(area, AbstractAxis::Inline, IntrinsicContribution::MaxContent, true), area);
        assert_eq!(
            preferred_size_basis(area, AbstractAxis::Inline, IntrinsicContribution::MinContent, true),
            Size { width: Some(0.0), height: Some(80.0) }
        );
    }

    #[test]
    fn replaced_min_content_forwards_the_zero_basis_to_child_maximum_constraints() {
        for axis in [AbstractAxis::Inline, AbstractAxis::Block] {
            for (replaced, contribution, definite) in [
                (true, IntrinsicContribution::MinContent, false),
                (true, IntrinsicContribution::MaxContent, false),
                (false, IntrinsicContribution::MinContent, false),
                (true, IntrinsicContribution::MinContent, true),
            ] {
                let style = Style::<DefaultCheapStr> {
                    item_is_replaced: replaced,
                    max_size: Size { width: Dimension::percent(0.5), height: Dimension::percent(0.5) },
                    ..Default::default()
                };
                let item = GridItem::new_with_placement_style_and_order(
                    NodeId::new(0),
                    Line { start: OriginZeroLine(0), end: OriginZeroLine(1) },
                    Line { start: OriginZeroLine(0), end: OriginZeroLine(1) },
                    &style,
                    AlignItems::START,
                    AlignItems::START,
                    0,
                );
                let mut area = Size { width: Some(80.0), height: Some(80.0) };
                area.set(axis, definite.then_some(30.0));
                let mut tree = TestTree { style, last_input: None };
                item.content_contribution(axis, &mut tree, area, AbsoluteAxis::Horizontal, Size::NONE, contribution);
                let input = tree.last_input.expect("the contribution must measure its child");
                let mut expected = area;
                if replaced && contribution == IntrinsicContribution::MinContent && !definite {
                    expected.set(axis, Some(0.0));
                    assert_eq!(input.known_dimensions.get(axis), None);
                }
                assert_eq!(input.parent_size, expected, "{axis:?}; {contribution:?}; replaced={replaced}");
            }
        }
    }

    #[test]
    fn replaced_min_content_does_not_zero_an_indefinite_opposite_axis() {
        let basis = preferred_size_basis(Size::NONE, AbstractAxis::Inline, IntrinsicContribution::MinContent, true);
        let resolved = Size { width: Dimension::AUTO, height: Dimension::percent(0.5) }
            .maybe_resolve(basis, |_, _| 0.0)
            .maybe_apply_aspect_ratio(Some(2.0));

        assert_eq!(basis, Size { width: Some(0.0), height: None });
        assert_eq!(resolved, Size::NONE);
    }

    #[test]
    fn cyclic_minimum_and_edge_bases_are_axis_correct() {
        let minimum_basis = minimum_size_basis(Size::NONE, AbstractAxis::Block);
        let edge_basis = inline_percentage_basis(Size::NONE, AbsoluteAxis::Horizontal, AbstractAxis::Inline);

        assert_eq!(minimum_basis, Size { width: None, height: Some(0.0) });
        assert_eq!(Dimension::percent(0.5).maybe_resolve(minimum_basis.height, |_, _| 0.0), Some(0.0));
        assert_eq!(edge_basis, Some(0.0));
        assert_eq!(LengthPercentageAuto::percent(0.5).resolve_or_zero(edge_basis, |_, _| 0.0), 0.0);
        assert_eq!(LengthPercentage::percent(0.5).resolve_or_zero(edge_basis, |_, _| 0.0), 0.0);
        assert_eq!(inline_percentage_basis(Size::NONE, AbsoluteAxis::Vertical, AbstractAxis::Inline), None);
    }

    #[test]
    #[cfg(feature = "calc")]
    fn cyclic_replaced_preferred_size_preserves_calc_fixed_term() {
        let handle = core::ptr::without_provenance::<()>(32);
        let basis = preferred_size_basis(Size::NONE, AbstractAxis::Inline, IntrinsicContribution::MinContent, true);
        let value = Dimension::calc(handle).maybe_resolve(basis.width, |opaque, basis| {
            assert_eq!(opaque.addr(), handle.addr());
            5.0 + basis * 0.1
        });

        assert_eq!(value, Some(5.0));
    }

    #[test]
    #[cfg(feature = "calc")]
    fn cyclic_edge_basis_preserves_calc_fixed_term() {
        let handle = core::ptr::without_provenance::<()>(24);
        let basis = inline_percentage_basis(Size::NONE, AbsoluteAxis::Horizontal, AbstractAxis::Inline);
        let value = LengthPercentage::calc(handle).resolve_or_zero(basis, |opaque, basis| {
            assert_eq!(opaque.addr(), handle.addr());
            5.0 + basis * 0.1
        });

        assert_eq!(value, 5.0);
    }
}
