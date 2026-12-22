#![cfg(all(feature = "grid", feature = "detailed_layout_info"))]

use taffy::prelude::*;
use taffy::tree::DetailedLayoutInfo;

/// The used widths of the four automatic columns of a grid with `items`: the first and last line and the width of each
fn column_widths(items: &[(i16, i16, f32)]) -> Vec<f32> {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let children = items.iter().map(|&(start, end, width)| {
        let style = Style {
            grid_column: Line { start: line(start), end: line(end) },
            size: Size { width: length(width), height: length(10.0) },
            ..Default::default()
        };
        tree.new_leaf(style).unwrap()
    });
    let children = children.collect::<Vec<_>>();
    let style = Style {
        display: Display::Grid,
        justify_content: Some(JustifyContent::START),
        grid_template_columns: vec![auto(); 4],
        size: Size { width: length(350.0), height: auto() },
        ..Default::default()
    };
    let root = tree.new_with_children(style, &children).unwrap();
    tree.compute_layout(root, Size::MAX_CONTENT).unwrap();
    let DetailedLayoutInfo::Grid(info) = tree.detailed_layout_info(root) else {
        panic!("a grid keeps its detailed layout information");
    };
    info.columns.sizes.clone()
}

/// The step of a span makes the growth limits of the tracks that its items span finite, also without extra space, and
/// it does not change the other tracks (CSS Grid 1 §11.5 and §11.5.1, WPT
/// `grid-spanning-items-unspanned-track-growth-limit-001`)
#[test]
fn only_spanned_tracks_get_a_finite_growth_limit() {
    assert_eq!(column_widths(&[(1, 3, 100.0), (2, 5, 300.0)]), [50.0, 50.0, 125.0, 125.0]);
    assert_eq!(column_widths(&[(1, 3, 0.0), (2, 5, 300.0)]), [0.0, 0.0, 150.0, 150.0]);
    assert_eq!(column_widths(&[(2, 3, 0.0), (2, 5, 300.0)]), [0.0, 0.0, 150.0, 150.0]);
    assert_eq!(column_widths(&[(2, 5, 300.0)]), [0.0, 100.0, 100.0, 100.0]);
}
