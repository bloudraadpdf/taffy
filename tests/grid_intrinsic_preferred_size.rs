#![cfg(feature = "grid")]

use taffy::prelude::*;

/// The size of an item with `padding` 10 in a 100 by 100 grid area, whose preferred size is an intrinsic size
/// keyword on the axes of `intrinsic`.
fn item_size(intrinsic: Size<bool>) -> Size<f32> {
    let mut tree = TaffyTree::<()>::new();
    let item = tree
        .new_leaf(Style {
            padding: Rect { left: length(10.0), right: length(0.0), top: length(10.0), bottom: length(0.0) },
            intrinsic_preferred_size: intrinsic,
            ..Default::default()
        })
        .unwrap();
    let root = tree
        .new_with_children(
            Style {
                display: Display::Grid,
                grid_template_columns: vec![length(100.0)],
                grid_template_rows: vec![length(100.0)],
                ..Default::default()
            },
            &[item],
        )
        .unwrap();
    tree.compute_layout(root, Size::MAX_CONTENT).unwrap();
    tree.layout(item).unwrap().size
}

#[test]
fn an_intrinsic_preferred_size_does_not_stretch() {
    assert_eq!(item_size(Size { width: false, height: false }), Size { width: 100.0, height: 100.0 });
    assert_eq!(item_size(Size { width: false, height: true }), Size { width: 100.0, height: 10.0 });
    assert_eq!(item_size(Size { width: true, height: false }), Size { width: 10.0, height: 100.0 });
}

/// The minimum contribution of an item with an intrinsic preferred size is its min-content contribution, which the
/// fixed maximum of the track does not limit (CSS Grid 2 §12.5, WPT
/// `css/css-grid/grid-items/grid-item-min-contribution-fit-content-001.html`).
#[test]
fn an_intrinsic_preferred_size_contributes_its_content_to_a_track_with_a_fixed_maximum() {
    for (intrinsic, expected) in [(false, 50.0), (true, 100.0)] {
        let mut tree = TaffyTree::<()>::new();
        let content = tree
            .new_leaf(Style { size: Size { width: length(100.0), height: length(100.0) }, ..Default::default() })
            .unwrap();
        let item = tree
            .new_with_children(
                Style { intrinsic_preferred_size: Size { width: intrinsic, height: intrinsic }, ..Default::default() },
                &[content],
            )
            .unwrap();
        let root = tree
            .new_with_children(
                Style {
                    display: Display::Grid,
                    grid_template_columns: vec![minmax(auto(), length(50.0))],
                    grid_template_rows: vec![minmax(auto(), length(50.0))],
                    ..Default::default()
                },
                &[item],
            )
            .unwrap();
        tree.compute_layout(root, Size::MAX_CONTENT).unwrap();
        assert_eq!(tree.layout(root).unwrap().size, Size { width: expected, height: expected });
    }
}
