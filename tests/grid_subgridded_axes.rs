#![cfg(all(feature = "grid", feature = "detailed_layout_info"))]

use taffy::prelude::*;
use taffy::tree::DetailedLayoutInfo;

/// The 1-indexed `(column_start, column_end, row_start, row_end)` lines of each item of `root`.
fn item_lines(tree: &TaffyTree<()>, root: NodeId) -> Vec<(u16, u16, u16, u16)> {
    let DetailedLayoutInfo::Grid(info) = tree.detailed_layout_info(root) else {
        panic!("a grid keeps its detailed layout information");
    };
    info.items.iter().map(|item| (item.column_start, item.column_end, item.row_start, item.row_end)).collect()
}

fn item(column: Line<GridPlacement>) -> Style {
    Style { grid_column: column, size: Size { width: length(5.0), height: length(5.0) }, ..Default::default() }
}

#[test]
fn a_subgridded_axis_clamps_each_area_to_the_explicit_grid() {
    let mut tree = TaffyTree::<()>::new();
    let past_the_end = tree.new_leaf(item(Line { start: line(2), end: span(3) })).unwrap();
    let before_the_start = tree.new_leaf(item(Line { start: line(-6), end: line(-5) })).unwrap();
    let after_the_end = tree.new_leaf(item(Line { start: line(5), end: line(6) })).unwrap();
    let automatic = tree.new_leaf(item(Line { start: auto(), end: span(4) })).unwrap();
    let root = tree
        .new_with_children(
            Style {
                display: Display::Grid,
                grid_template_columns: vec![length(10.0), length(10.0)],
                grid_subgridded_axes: Size { width: true, height: false },
                ..Default::default()
            },
            &[past_the_end, before_the_start, after_the_end, automatic],
        )
        .unwrap();
    tree.compute_layout(root, Size::MAX_CONTENT).unwrap();

    let DetailedLayoutInfo::Grid(info) = tree.detailed_layout_info(root) else {
        panic!("a grid keeps its detailed layout information");
    };
    assert_eq!(
        (info.columns.negative_implicit_tracks, info.columns.explicit_tracks, info.columns.positive_implicit_tracks),
        (0, 2, 0)
    );
    let columns = item_lines(&tree, root).into_iter().map(|(start, end, _, _)| (start, end)).collect::<Vec<_>>();
    assert_eq!(columns, [(2, 3), (1, 2), (2, 3), (1, 3)]);
    assert_eq!(tree.layout(root).unwrap().size.width, 20.0);
}

#[test]
fn an_axis_that_is_not_subgridded_keeps_its_implicit_tracks() {
    let mut tree = TaffyTree::<()>::new();
    let past_the_end = tree.new_leaf(item(Line { start: line(2), end: span(3) })).unwrap();
    let root = tree
        .new_with_children(
            Style {
                display: Display::Grid,
                grid_template_columns: vec![length(10.0), length(10.0)],
                grid_subgridded_axes: Size { width: false, height: true },
                ..Default::default()
            },
            &[past_the_end],
        )
        .unwrap();
    tree.compute_layout(root, Size::MAX_CONTENT).unwrap();

    let DetailedLayoutInfo::Grid(info) = tree.detailed_layout_info(root) else {
        panic!("a grid keeps its detailed layout information");
    };
    assert_eq!(info.columns.positive_implicit_tracks, 2);
    assert_eq!(item_lines(&tree, root), [(2, 5, 1, 2)]);
}
