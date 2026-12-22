#![cfg(all(feature = "grid", feature = "detailed_layout_info"))]

use taffy::prelude::*;
use taffy::tree::DetailedLayoutInfo;

/// The used widths of the columns `tracks` in a grid that is `width` wide with `gap` between the columns. An item has
/// its first column, its span, its min-content width and its max-content width.
fn column_widths(width: f32, gap: f32, tracks: Vec<TrackSizingFunction>, items: &[(i16, u16, f32, f32)]) -> Vec<f32> {
    let mut tree = TaffyTree::<(f32, f32)>::new();
    tree.disable_rounding();
    let children = items.iter().map(|&(start, columns, min_content, max_content)| {
        let grid_column = Line { start: line(start), end: span(columns) };
        tree.new_leaf_with_context(Style { grid_column, ..Default::default() }, (min_content, max_content)).unwrap()
    });
    let children = children.collect::<Vec<_>>();
    let style = Style {
        display: Display::Grid,
        justify_content: Some(JustifyContent::START),
        grid_template_columns: tracks.into_iter().map(GridTemplateComponent::Single).collect(),
        size: Size { width: length(width), height: auto() },
        gap: Size { width: length(gap), height: zero() },
        ..Default::default()
    };
    let root = tree.new_with_children(style, &children).unwrap();
    tree.compute_layout_with_measure(root, Size::MAX_CONTENT, |known, available, _, context, _| {
        let (min_content, max_content) = context.copied().unwrap_or_default();
        let width = known.width.unwrap_or(match available.width {
            AvailableSpace::MinContent => min_content,
            AvailableSpace::MaxContent => max_content,
            AvailableSpace::Definite(width) => width.clamp(min_content, max_content),
        });
        Size { width, height: 10.0 }
    })
    .unwrap();
    let DetailedLayoutInfo::Grid(info) = tree.detailed_layout_info(root) else {
        panic!("a grid keeps its detailed layout information");
    };
    info.columns.sizes.clone()
}

/// The space that the affected tracks cannot take within their growth limits goes to the other spanned tracks up to
/// their growth limits, before the affected tracks grow past their limits (CSS Grid 1 §11.5.1, WPT
/// `grid-content-sized-columns-resolution` and `grid-gutters-and-flex-content-001`)
#[test]
fn space_goes_to_non_affected_tracks_before_it_goes_beyond_limits() {
    let up_to_30 = minmax(MinTrackSizingFunction::MAX_CONTENT, length(30.0));
    assert_eq!(column_widths(200.0, 0.0, vec![min_content(), up_to_30], &[(1, 2, 40.0, 90.0)]), [60.0, 30.0]);

    let items = [(1, 2, 40.0, 90.0), (1, 2, 30.0, 70.0), (2, 1, 50.0, 50.0)];
    assert_eq!(column_widths(200.0, 0.0, vec![auto(), max_content()], &items), [40.0, 50.0]);

    let from_20 = minmax(length(20.0), MaxTrackSizingFunction::MAX_CONTENT);
    let items = [(2, 2, 20.0, 20.0), (1, 3, 30.0, 110.0), (1, 2, 40.0, 90.0), (1, 1, 0.0, 0.0)];
    assert_eq!(column_widths(100.0, 19.0, vec![max_content(), from_20, fr(1.0)], &items), [0.0, 71.0, 0.0]);
}

/// The same order applies to growth limits (CSS Grid 1 §11.5.1): the max-content track stays at the growth limit of its
/// own item, and the space for the max-content contribution of the spanning item goes to the other track
#[test]
fn growth_limits_of_non_affected_tracks_grow_before_affected_tracks_grow_beyond_limits() {
    let tracks = vec![
        minmax(length(0.0), MaxTrackSizingFunction::MAX_CONTENT),
        minmax(length(0.0), MaxTrackSizingFunction::MIN_CONTENT),
    ];
    assert_eq!(column_widths(200.0, 0.0, tracks, &[(1, 2, 40.0, 80.0), (1, 1, 10.0, 10.0)]), [10.0, 70.0]);
}
