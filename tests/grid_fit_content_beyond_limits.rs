#[cfg(feature = "grid")]
mod tests {
    use taffy::prelude::*;

    /// The column sizes of a grid with the columns `columns`, a 5px item in each column and a 50px item in columns 1
    /// and 2, in a 100px grid.
    fn column_sizes(columns: Vec<TrackSizingFunction>) -> Vec<f32> {
        let mut tree = TaffyTree::<()>::new();
        tree.disable_rounding();
        let leaf = |tree: &mut TaffyTree<()>, width: f32, column: Line<GridPlacement>| {
            let size = Size { width: length(width), height: length(10.0) };
            tree.new_leaf(Style { size, grid_column: column, ..Default::default() }).unwrap()
        };
        let first = leaf(&mut tree, 5.0, Line { start: line(1), end: GridPlacement::Auto });
        let second = leaf(&mut tree, 5.0, Line { start: line(2), end: GridPlacement::Auto });
        let spanning = leaf(&mut tree, 50.0, Line { start: line(1), end: span(2) });
        let style = Style {
            display: Display::Grid,
            size: Size { width: length(100.0), height: auto() },
            grid_template_columns: columns.into_iter().map(GridTemplateComponent::Single).collect(),
            justify_content: Some(JustifyContent::START),
            ..Default::default()
        };
        let root = tree.new_with_children(style, &[first, second, spanning]).unwrap();
        tree.compute_layout(root, Size::MAX_CONTENT).unwrap();
        let taffy::tree::DetailedLayoutInfo::Grid(info) = tree.detailed_layout_info(root) else {
            unreachable!("a grid node has grid layout information")
        };
        info.columns.sizes.clone()
    }

    /// A fit-content() track that reaches its argument is treated as having a fixed max track sizing function. When
    /// a spanning item still needs space and no affected track with an intrinsic max track sizing function is left,
    /// the space goes to all affected tracks (CSS Grid 2 §12.5.1): the fit-content(10px) column grows past 10px to the
    /// 30px that the 50px item needs beside the 20px column.
    #[test]
    fn a_spanning_item_grows_a_capped_fit_content_track_when_no_other_track_can_grow() {
        let fit_content = minmax(MinTrackSizingFunction::AUTO, MaxTrackSizingFunction::fit_content(length(10.0)));
        assert_eq!(column_sizes(vec![fit_content, length(20.0)]), [30.0, 20.0]);
    }

    /// An affected track with an intrinsic max track sizing function takes the space beyond the argument of a capped
    /// fit-content() track: the auto column grows, the fit-content(10px) column stops at 10px.
    #[test]
    fn a_spanning_item_grows_an_intrinsic_track_before_a_capped_fit_content_track() {
        let fit_content = minmax(MinTrackSizingFunction::AUTO, MaxTrackSizingFunction::fit_content(length(10.0)));
        assert_eq!(column_sizes(vec![fit_content, auto()]), [10.0, 40.0]);
    }
}
