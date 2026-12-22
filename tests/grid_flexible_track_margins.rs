#![cfg(feature = "grid")]

use taffy::prelude::*;

/// The max-content contribution of an item, which sizes a flexible track of a grid without a definite size, is its outer
/// size (CSS Grid 2 §12.7.1, CSS Sizing 3 §5).
#[test]
fn flexible_tracks_hold_the_margins_of_their_items() {
    let mut tree = TaffyTree::<()>::new();
    let item = tree
        .new_leaf(Style {
            size: Size { width: length(40.0), height: length(40.0) },
            margin: Rect { left: length(20.0), right: length(20.0), top: length(20.0), bottom: length(20.0) },
            ..Default::default()
        })
        .unwrap();
    let root = tree
        .new_with_children(
            Style {
                display: Display::Grid,
                grid_template_columns: vec![minmax(length(0.0), fr(1.0))],
                grid_template_rows: vec![minmax(length(0.0), fr(1.0))],
                ..Default::default()
            },
            &[item],
        )
        .unwrap();
    tree.compute_layout(root, Size::MAX_CONTENT).unwrap();
    assert_eq!(tree.layout(root).unwrap().size, Size { width: 80.0, height: 80.0 });
}
