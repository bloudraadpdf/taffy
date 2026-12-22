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

/// The space that the affected tracks cannot take within their growth limits goes to the other spanned tracks without a
/// growth limit, before the affected tracks grow past their limits (CSS Grid 2 §12.5.1, WPT
/// `grid-content-sized-columns-resolution` and `grid-gutters-and-flex-content-001`)
#[test]
fn space_goes_to_tracks_without_a_limit_before_it_goes_beyond_limits() {
    let up_to_30 = minmax(MinTrackSizingFunction::MAX_CONTENT, length(30.0));
    assert_eq!(column_widths(200.0, 0.0, vec![min_content(), up_to_30], &[(1, 2, 40.0, 90.0)]), [60.0, 30.0]);

    let items = [(1, 2, 40.0, 90.0), (1, 2, 30.0, 70.0), (2, 1, 50.0, 50.0)];
    assert_eq!(column_widths(200.0, 0.0, vec![auto(), max_content()], &items), [40.0, 50.0]);

    let from_20 = minmax(length(20.0), MaxTrackSizingFunction::MAX_CONTENT);
    let items = [(2, 2, 20.0, 20.0), (1, 3, 30.0, 110.0), (1, 2, 40.0, 90.0), (1, 1, 0.0, 0.0)];
    assert_eq!(column_widths(100.0, 19.0, vec![max_content(), from_20, fr(1.0)], &items), [0.0, 71.0, 0.0]);
}

/// A track that is not affected and has a growth limit takes no space, and with such a track in the span no track that
/// is not affected takes space (WPT `grid-minmax-spanning-items-columns-001`, `column-track-sizing-002` and
/// `grid-template-columns-fit-content-001`)
#[test]
fn tracks_with_a_limit_do_not_take_the_space_of_affected_tracks() {
    let tracks = vec![
        minmax(MinTrackSizingFunction::MIN_CONTENT, length(50.0)),
        minmax(MinTrackSizingFunction::MAX_CONTENT, length(140.0)),
    ];
    assert_eq!(column_widths(200.0, 0.0, tracks, &[(1, 2, 50.0, 170.0)]), [50.0, 145.0]);

    let tracks = vec![minmax(length(15.0), MaxTrackSizingFunction::MIN_CONTENT), max_content(), auto()];
    let items = [(1, 1, 30.0, 70.0), (1, 2, 20.0, 60.0), (2, 1, 0.0, 0.0)];
    assert_eq!(column_widths(100.0, 0.0, tracks, &items), [30.0, 45.0, 0.0]);

    let items = [(2, 1, 50.0, 50.0), (1, 2, 30.0, 100.0)];
    assert_eq!(column_widths(100.0, 5.0, vec![fit_content(length(40.0)), max_content()], &items), [0.0, 95.0]);

    let tracks = vec![min_content(), max_content(), fit_content(length(30.0))];
    let items = [(2, 1, 30.0, 60.0), (1, 3, 30.0, 100.0)];
    assert_eq!(column_widths(100.0, 5.0, tracks, &items), [0.0, 90.0, 0.0]);

    let tracks = vec![minmax(length(10.0), MaxTrackSizingFunction::MIN_CONTENT), max_content()];
    assert_eq!(column_widths(200.0, 0.0, tracks, &[(2, 1, 50.0, 50.0), (1, 2, 50.0, 80.0)]), [30.0, 50.0]);
}
