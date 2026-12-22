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

    /// The argument of fit-content() does not cap the space that a spanning item needs for its minimum contribution: the
    /// fit-content(10px) column grows past 10px to the 30px that the 50px item needs beside the 20px column, and it shares
    /// that space equally with an auto column. The values are those of Chrome.
    #[test]
    fn a_minimum_contribution_grows_a_fit_content_track_past_its_argument() {
        let fit_content = || minmax(MinTrackSizingFunction::AUTO, MaxTrackSizingFunction::fit_content(length(10.0)));
        assert_eq!(column_sizes(vec![fit_content(), length(20.0)]), [30.0, 20.0]);
        assert_eq!(column_sizes(vec![fit_content(), auto()]), [25.0, 25.0]);
    }
}
