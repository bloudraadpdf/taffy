#![cfg(all(feature = "grid", feature = "detailed_layout_info"))]

use taffy::prelude::*;
use taffy::tree::DetailedLayoutInfo;
use taffy::{SubgridAxisTracks, SubgridLineNameRepeat, SubgridTracks};

/// The used sizes of the columns of the grid `node`
fn column_sizes(tree: &TaffyTree<()>, node: NodeId) -> Vec<f32> {
    let DetailedLayoutInfo::Grid(info) = tree.detailed_layout_info(node) else {
        panic!("a grid keeps its detailed layout information");
    };
    info.columns.sizes.clone()
}

/// A leaf of `width` in the columns `column`
fn item(width: f32, column: Line<GridPlacement>) -> Style {
    Style { size: Size { width: length(width), height: length(10.0) }, grid_column: column, ..Default::default() }
}

/// A subgrid of the columns 1 to 3 of its parent
fn column_subgrid(style: Style) -> Style {
    Style {
        display: Display::Grid,
        grid_column: Line { start: line(1), end: span(2) },
        grid_subgridded_axes: Size { width: true, height: false },
        ..style
    }
}

/// A grid of two automatic columns and one fixed column with the subgrid `subgrid` and its items `items`
fn lay_out(subgrid: Style, items: &[Style], gap: f32) -> (TaffyTree<()>, NodeId, NodeId, Vec<NodeId>) {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let items = items.iter().map(|style| tree.new_leaf(style.clone()).unwrap()).collect::<Vec<_>>();
    let subgrid = tree.new_with_children(column_subgrid(subgrid), &items).unwrap();
    let root = tree
        .new_with_children(
            Style {
                display: Display::Grid,
                grid_template_columns: vec![auto(), auto(), length(5.0)],
                gap: Size { width: length(gap), height: zero() },
                ..Default::default()
            },
            &[subgrid],
        )
        .unwrap();
    tree.compute_layout(root, Size::MAX_CONTENT).unwrap();
    (tree, root, subgrid, items)
}

#[test]
fn the_items_of_a_subgrid_size_the_tracks_of_its_parent() {
    let (tree, root, subgrid, items) = lay_out(
        Style::default(),
        &[item(20.0, Line { start: line(1), end: auto() }), item(70.0, Line { start: line(2), end: auto() })],
        0.0,
    );

    assert_eq!(column_sizes(&tree, root), [20.0, 70.0, 5.0]);
    assert_eq!(column_sizes(&tree, subgrid), [20.0, 70.0]);
    assert_eq!(tree.layout(items[1]).unwrap().location.x, 20.0);
    assert_eq!(
        tree.subgrid_tracks(subgrid).and_then(|tracks| tracks.columns.clone()),
        Some(SubgridAxisTracks { line_names: vec![vec![]; 3], sizes: Some(vec![20.0, 70.0]), gutters: vec![0.0] })
    );
}

/// The last line of a subgrid is its content end (CSS Grid 2 §9). Its end padding covers its last parent track and more:
/// that track ends before it starts, and the line between the two tracks stays on the parent line. WPT
/// `css-grid/subgrid/abs-pos-002`.
#[test]
fn the_last_line_of_a_subgrid_is_its_content_end_when_its_edges_cover_the_last_track() {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let padding = Rect { left: length(10.0), right: length(30.0), top: zero(), bottom: zero() };
    let subgrid = tree.new_leaf(column_subgrid(Style { padding, ..Default::default() })).unwrap();
    let root = tree
        .new_with_children(
            Style {
                display: Display::Grid,
                grid_template_columns: vec![length(20.0), length(20.0)],
                ..Default::default()
            },
            &[subgrid],
        )
        .unwrap();
    tree.compute_layout(root, Size::MAX_CONTENT).unwrap();

    // The content box runs from 10px to 10px: the last track runs back from the parent line at 20px to it
    assert_eq!(column_sizes(&tree, subgrid), [10.0, -10.0]);
}

#[test]
fn the_edges_of_a_subgrid_are_extra_margins_of_its_edge_items() {
    let (tree, root, subgrid, items) = lay_out(
        Style { padding: Rect { left: length(10.0), right: zero(), top: zero(), bottom: zero() }, ..Default::default() },
        &[item(20.0, Line { start: line(1), end: auto() }), item(70.0, Line { start: line(2), end: auto() })],
        0.0,
    );

    assert_eq!(column_sizes(&tree, root), [30.0, 70.0, 5.0]);
    assert_eq!(column_sizes(&tree, subgrid), [20.0, 70.0]);
    assert_eq!(tree.layout(items[1]).unwrap().location.x, 30.0);
}

#[test]
fn half_the_gap_difference_is_an_extra_margin_at_each_inner_gutter() {
    let (tree, root, subgrid, items) = lay_out(
        Style { gap: Size { width: length(20.0), height: zero() }, ..Default::default() },
        &[item(20.0, Line { start: line(1), end: auto() }), item(70.0, Line { start: line(2), end: auto() })],
        10.0,
    );

    assert_eq!(column_sizes(&tree, root), [25.0, 75.0, 5.0]);
    assert_eq!(column_sizes(&tree, subgrid), [20.0, 70.0]);
    assert_eq!(tree.layout(items[1]).unwrap().location.x, 40.0);
}

#[test]
fn a_normal_gap_keeps_the_parent_gutters() {
    let (tree, root, subgrid, items) = lay_out(
        Style {
            gap: Size { width: length(20.0), height: zero() },
            grid_normal_gap: Size { width: true, height: false },
            ..Default::default()
        },
        &[item(20.0, Line { start: line(1), end: auto() }), item(70.0, Line { start: line(2), end: auto() })],
        10.0,
    );

    assert_eq!(column_sizes(&tree, root), [20.0, 70.0, 5.0]);
    assert_eq!(column_sizes(&tree, subgrid), [20.0, 70.0]);
    assert_eq!(tree.layout(items[1]).unwrap().location.x, 30.0);
}

#[test]
fn an_empty_subgrid_gives_its_edges_to_its_edge_tracks() {
    let (tree, root, _, _) = lay_out(
        Style {
            padding: Rect { left: length(15.0), right: length(25.0), top: zero(), bottom: zero() },
            ..Default::default()
        },
        &[],
        0.0,
    );

    assert_eq!(column_sizes(&tree, root), [15.0, 25.0, 5.0]);
}

/// The gap of the subgrid is narrower than that of its parent, thus its items reach into the parent gutters: the first
/// one needs no space in its track, which still holds the padding. WPT `css-grid/subgrid/item-percentage-height-001`.
#[test]
fn an_edge_track_holds_the_edge_of_its_subgrid_next_to_a_wider_gutter() {
    let style = Style {
        padding: Rect { left: length(5.0), right: length(10.0), top: zero(), bottom: zero() },
        gap: Size { width: length(40.0), height: zero() },
        ..Default::default()
    };
    let items = [item(0.0, Line { start: line(1), end: auto() }), item(100.0, Line { start: line(2), end: auto() })];
    let (tree, root, _, _) = lay_out(style.clone(), &items, 60.0);
    assert_eq!(column_sizes(&tree, root), [5.0, 100.0, 5.0]);

    let (tree, root, _, _) = lay_out(style, &[], 60.0);
    assert_eq!(column_sizes(&tree, root), [5.0, 10.0, 5.0]);
}

/// The hypothetical items at the edges of a subgrid have no content: they do not limit the growth of their tracks
#[test]
fn the_edges_of_a_subgrid_do_not_limit_the_growth_of_its_tracks() {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let subgrid = Style { grid_column: Line { start: line(1), end: span(3) }, ..column_subgrid(Style::default()) };
    let subgrid = tree.new_leaf(subgrid).unwrap();
    let item = tree.new_leaf(item(100.0, Line { start: line(3), end: span(2) })).unwrap();
    let style = Style { display: Display::Grid, grid_template_columns: vec![auto(); 4], ..Default::default() };
    let root = tree.new_with_children(style, &[subgrid, item]).unwrap();
    tree.compute_layout(root, Size::MAX_CONTENT).unwrap();
    assert_eq!(column_sizes(&tree, root), [0.0, 0.0, 50.0, 50.0]);
}

#[test]
fn an_empty_subgrid_gives_its_gutters_to_the_tracks_that_it_spans() {
    let (tree, root, _, _) =
        lay_out(Style { gap: Size { width: length(100.0), height: zero() }, ..Default::default() }, &[], 20.0);

    assert_eq!(column_sizes(&tree, root), [40.0, 40.0, 5.0]);
}

#[test]
fn a_reversed_subgrid_maps_its_first_line_to_the_last_parent_line() {
    let (tree, root, subgrid, items) = lay_out(
        Style { grid_subgrid_reversed_axes: Size { width: true, height: false }, ..Default::default() },
        &[item(20.0, Line { start: line(1), end: auto() }), item(70.0, Line { start: line(2), end: auto() })],
        0.0,
    );

    assert_eq!(column_sizes(&tree, root), [70.0, 20.0, 5.0]);
    assert_eq!(column_sizes(&tree, subgrid), [20.0, 70.0]);
    assert_eq!(tree.layout(items[1]).unwrap().location.x, 20.0);
}

#[test]
fn a_subgrid_item_finds_a_line_name_of_the_parent() {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let named =
        tree.new_leaf(item(10.0, Line { start: GridPlacement::NamedLine("middle".into(), 0), end: auto() })).unwrap();
    let subgrid = tree.new_with_children(column_subgrid(Style::default()), &[named]).unwrap();
    let root = tree
        .new_with_children(
            Style {
                display: Display::Grid,
                grid_template_columns: vec![length(30.0), length(40.0)],
                grid_template_column_names: vec![vec![], vec!["middle".into()], vec![]],
                ..Default::default()
            },
            &[subgrid],
        )
        .unwrap();
    tree.compute_layout(root, Size::MAX_CONTENT).unwrap();

    assert_eq!(tree.layout(named).unwrap().location.x, 30.0);
}

#[test]
fn a_subgrid_item_finds_a_line_of_the_auto_fill_line_names_of_the_subgrid() {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let named =
        tree.new_leaf(item(10.0, Line { start: GridPlacement::NamedLine("x".into(), 2), end: auto() })).unwrap();
    let subgrid = tree
        .new_with_children(
            Style {
                display: Display::Grid,
                grid_column: Line { start: line(1), end: span(4) },
                grid_subgridded_axes: Size { width: true, height: false },
                grid_template_column_names: vec![vec!["a".into()]],
                grid_subgrid_line_name_repeats: Size {
                    width: Some(SubgridLineNameRepeat { names: vec![vec!["x".into()]], insert_at: 1 }),
                    height: None,
                },
                ..Default::default()
            },
            &[named],
        )
        .unwrap();
    let root = tree
        .new_with_children(
            Style { display: Display::Grid, grid_template_columns: vec![length(10.0); 4], ..Default::default() },
            &[subgrid],
        )
        .unwrap();
    tree.compute_layout(root, Size::MAX_CONTENT).unwrap();

    // The span has 5 lines: `a` names line 1, and `x` repeats over the other 4, so the second `x` is line 3
    assert_eq!(tree.layout(named).unwrap().location.x, 20.0);
}

/// A subgridded axis has no implicit tracks (CSS Grid 2 §9): the placement past its explicit grid is clamped to its last
/// track before the auto-placement, and an automatic item does not go past that track. WPT
/// `css-grid/subgrid/placement-implicit-001`.
#[test]
fn a_subgrid_clamps_the_placement_past_its_columns_before_it_places_its_automatic_items() {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let placed = |start| item(10.0, Line { start, end: auto() });
    let styles = [
        placed(line(5)),
        placed(GridPlacement::NamedLine("x".into(), 1)),
        placed(line(5)),
        Style { size: Size { width: length(10.0), height: length(8.0) }, ..Default::default() },
        placed(line(5)),
    ];
    let items = styles.iter().map(|style| tree.new_leaf(style.clone()).unwrap()).collect::<Vec<_>>();
    let subgrid = tree
        .new_with_children(
            Style {
                display: Display::Grid,
                grid_column: Line { start: line(3), end: span(4) },
                grid_subgridded_axes: Size { width: true, height: false },
                grid_auto_rows: vec![length(8.0)],
                ..Default::default()
            },
            &items,
        )
        .unwrap();
    let root = tree
        .new_with_children(
            Style { display: Display::Grid, grid_auto_columns: vec![length(15.0)], ..Default::default() },
            &[subgrid],
        )
        .unwrap();
    tree.compute_layout(root, Size::MAX_CONTENT).unwrap();

    // Each placed item takes the last column in its own row: the automatic item starts row 4 in column 1
    let locations = items.iter().map(|&node| tree.layout(node).unwrap().location).collect::<Vec<_>>();
    let expected = [(45.0, 0.0), (45.0, 8.0), (45.0, 16.0), (0.0, 24.0), (45.0, 24.0)];
    assert_eq!(locations.iter().map(|point| (point.x, point.y)).collect::<Vec<_>>(), expected);
}

/// A subgrid inside a subgrid whose rows are standalone too has its grid area in the rows of the outer subgrid (CSS
/// Grid 2 §9, §12.1): its 4 flexible rows share the 100px row of the outer subgrid. The item of the inner subgrid
/// is 25px high there, thus 25px wide with its aspect ratio, while the parent sizes its columns. WPT
/// `css-grid/subgrid/standalone-axis-size-011`.
#[test]
fn an_item_of_a_nested_subgrid_has_its_area_in_the_standalone_rows_of_the_outer_subgrid() {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let size = Size { width: auto(), height: percent(1.0) };
    let item = tree.new_leaf(Style { size, aspect_ratio: Some(1.0), ..Default::default() }).unwrap();
    let column_subgrid = |rows| Style {
        display: Display::Grid,
        grid_subgridded_axes: Size { width: true, height: false },
        grid_template_rows: rows,
        ..Default::default()
    };
    let inner = tree.new_with_children(column_subgrid(vec![fr(1.0); 4]), &[item]).unwrap();
    let outer = tree.new_with_children(column_subgrid(vec![length(100.0)]), &[inner]).unwrap();
    let root = tree.new_with_children(Style { display: Display::Grid, ..Default::default() }, &[outer]).unwrap();
    tree.compute_layout(root, Size::MIN_CONTENT).unwrap();

    assert_eq!(column_sizes(&tree, root), [25.0]);
}

/// A subgrid sizes its own columns before its parent sizes the rows that it shares (CSS Grid 2 §9, §12.1): its
/// automatic column takes the 80px min-content width of its text, wider than the 60px of its content box in the 100px
/// column of its parent, and the text is as high at that width while the parent sizes its row. WPT
/// `css-grid/subgrid/auto-track-sizing-001`.
#[test]
fn a_subgrid_sizes_its_own_columns_before_its_parent_sizes_its_rows() {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let text = tree.new_leaf(Style::default()).unwrap();
    let subgrid = Style {
        display: Display::Grid,
        grid_subgridded_axes: Size { width: false, height: true },
        padding: Rect { left: length(20.0), right: length(20.0), top: zero(), bottom: zero() },
        ..Default::default()
    };
    let subgrid = tree.new_with_children(subgrid, &[text]).unwrap();
    let root = Style { display: Display::Grid, grid_template_columns: vec![length(100.0)], ..Default::default() };
    let root = tree.new_with_children(root, &[subgrid]).unwrap();
    // The text covers 4000 square pixels, at most 400px wide and at least 80px
    tree.compute_layout_with_measure(root, Size::MAX_CONTENT, |known, available, _, _, _| {
        let width = known.width.unwrap_or(match available.width {
            AvailableSpace::MinContent => 80.0,
            AvailableSpace::MaxContent => 400.0,
            AvailableSpace::Definite(width) => width.clamp(80.0, 400.0),
        });
        Size { width, height: known.height.unwrap_or(4000.0 / width) }
    })
    .unwrap();

    assert_eq!(tree.layout(text).unwrap().size, Size { width: 80.0, height: 50.0 });
}

/// A subgrid that does not stretch on its own columns has its fit-content width there (CSS Grid 2 §6.2): its parent sizes
/// its row for the item at that width, not at the width of the grid area. WPT
/// `css-grid/grid-lanes/.../row-auto-placed-subgrid-standalone-columns-006`.
#[test]
fn a_subgrid_that_does_not_stretch_sizes_its_own_columns_to_its_content() {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let square = tree.new_leaf(Style::default()).unwrap();
    let subgrid = Style {
        display: Display::Grid,
        grid_subgridded_axes: Size { width: false, height: true },
        justify_self: Some(AlignSelf::START),
        ..Default::default()
    };
    let subgrid = tree.new_with_children(subgrid, &[square]).unwrap();
    // The square is 60px wide unless its grid area stretches it. It fits in the first area, and not in the second.
    for area in [150.0, 40.0] {
        let root = Style { display: Display::Grid, grid_template_columns: vec![length(area)], ..Default::default() };
        let root = tree.new_with_children(root, &[subgrid]).unwrap();
        tree.compute_layout_with_measure(root, Size::MAX_CONTENT, |known, _, _, _, _| {
            let width = known.width.unwrap_or(60.0);
            Size { width, height: known.height.unwrap_or(width) }
        })
        .unwrap();

        assert_eq!(tree.layout(root).unwrap().size.height, 60.0);
        assert_eq!(tree.layout(square).unwrap().size, Size { width: 60.0, height: 60.0 });
    }
}

/// A percentage gap of a subgrid refers to its content box, which the parent rows size: it is cyclic while the parent
/// sizes them, and resolves against zero (CSS Grid 2 §9, CSS Box Alignment 3 §8.1). The rows keep the 10px of their
/// items; the subgrid then has its 50% gap of its 20px. WPT `css-grid/subgrid/grid-gap-003`.
#[test]
fn a_percentage_gap_of_a_subgrid_is_cyclic_while_its_parent_sizes_its_rows() {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let row_item = |row| Style {
        size: Size { width: length(10.0), height: length(10.0) },
        grid_row: Line { start: line(row), end: auto() },
        ..Default::default()
    };
    let items = [tree.new_leaf(row_item(1)).unwrap(), tree.new_leaf(row_item(2)).unwrap()];
    let subgrid = Style {
        display: Display::Grid,
        grid_row: Line { start: line(1), end: span(2) },
        grid_subgridded_axes: Size { width: false, height: true },
        gap: Size { width: zero(), height: percent(0.5) },
        ..Default::default()
    };
    let subgrid = tree.new_with_children(subgrid, &items).unwrap();
    let root =
        Style { display: Display::Grid, size: Size { width: length(200.0), height: auto() }, ..Default::default() };
    let root = tree.new_with_children(root, &[subgrid]).unwrap();
    tree.compute_layout(root, Size::MAX_CONTENT).unwrap();

    let DetailedLayoutInfo::Grid(info) = tree.detailed_layout_info(root) else {
        panic!("a grid keeps its detailed layout information");
    };
    assert_eq!(info.rows.sizes, [10.0, 10.0]);
    assert_eq!(tree.layout(items[1]).unwrap().location.y, 15.0);
}

#[test]
fn a_subgrid_without_its_parent_takes_the_tracks_that_it_is_given() {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let second = tree.new_leaf(item(10.0, Line { start: line(2), end: auto() })).unwrap();
    let subgrid = tree
        .new_with_children(
            column_subgrid(Style {
                padding: Rect { left: length(5.0), right: zero(), top: zero(), bottom: zero() },
                grid_normal_gap: Size { width: true, height: false },
                ..Default::default()
            }),
            &[second],
        )
        .unwrap();
    tree.set_subgrid_tracks(
        subgrid,
        SubgridTracks {
            columns: Some(SubgridAxisTracks {
                line_names: vec![vec![]; 3],
                sizes: Some(vec![40.0, 60.0]),
                gutters: vec![10.0],
            }),
            rows: None,
        },
    )
    .unwrap();
    tree.compute_layout(subgrid, Size { width: AvailableSpace::Definite(110.0), height: AvailableSpace::MaxContent })
        .unwrap();

    assert_eq!(column_sizes(&tree, subgrid), [35.0, 60.0]);
    assert_eq!(tree.layout(second).unwrap().location.x, 50.0);
}

/// A subgrid with a context is a measured node: the measure function gives its size, with the parent tracks of its
/// subgridded axes, and its items still size those tracks (CSS Grid 2 §9). A host lays out such a subgrid with an
/// algorithm that `taffy` does not have, such as grid lanes. WPT `css-grid/grid-lanes/subgrid`.
#[test]
fn the_measure_function_gives_the_size_of_a_subgrid_with_a_context() {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let first = tree.new_leaf(item(20.0, Line { start: line(1), end: auto() })).unwrap();
    let subgrid = tree.new_with_children(column_subgrid(Style::default()), &[first]).unwrap();
    tree.set_node_context(subgrid, Some(())).unwrap();
    let root = tree
        .new_with_children(
            Style {
                display: Display::Grid,
                grid_template_columns: vec![auto(), length(50.0)],
                ..Default::default()
            },
            &[subgrid],
        )
        .unwrap();
    let mut handed = Vec::new();
    tree.compute_layout_with_measure_and_calc(
        root,
        Size::MAX_CONTENT,
        |inputs, node, _, _| {
            if node == subgrid {
                handed.push(inputs.subgrid_tracks.and_then(|tracks| tracks.columns.clone()));
            }
            Size { width: inputs.known_dimensions.width.unwrap_or(0.0), height: 40.0 }
        },
        |_, _| 0.0,
    )
    .unwrap();

    assert_eq!(tree.layout(subgrid).unwrap().size, Size { width: 70.0, height: 40.0 });
    assert!(handed.contains(&Some(SubgridAxisTracks {
        line_names: vec![vec![]; 3],
        sizes: Some(vec![20.0, 50.0]),
        gutters: vec![0.0],
    })));
}

/// An item that could take any start of a subgridded axis, such as an item with an automatic position in a grid lanes
/// subgrid, sizes each parent track where it could start (CSS Grid 3 §3.4). WPT
/// `css-grid/grid-lanes/subgrid/grid-lanes-subgridded-to-grid/track-sizing/grid-lanes-subgrid-intrinsic-sizing`.
#[test]
fn an_item_that_could_take_any_start_sizes_each_track_of_the_span_of_its_subgrid() {
    let any_start = Style {
        grid_subgrid_any_start_axes: Size { width: true, height: false },
        ..item(30.0, Line { start: auto(), end: auto() })
    };
    let (tree, root, _, _) = lay_out(Style::default(), &[any_start], 0.0);

    assert_eq!(column_sizes(&tree, root), [30.0, 30.0, 5.0]);
}

/// The row and the text of a 200px column of a grid, with the text in a subgrid inside a subgrid, `inner` and `outer`:
/// their subgridded axes and side paddings. Their own columns are 100%. The text covers 4000 square pixels, at most
/// 400px wide.
fn text_in_nested_subgrids(outer: (Size<bool>, f32), inner: (Size<bool>, f32)) -> (Vec<f32>, Size<f32>) {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let text = tree.new_leaf(Style::default()).unwrap();
    let subgrid = |(grid_subgridded_axes, padding)| Style {
        display: Display::Grid,
        grid_subgridded_axes,
        grid_template_columns: vec![percent(1.0)],
        padding: Rect { left: length(padding), right: length(padding), top: zero(), bottom: zero() },
        ..Default::default()
    };
    let inner = tree.new_with_children(subgrid(inner), &[text]).unwrap();
    let outer = tree.new_with_children(subgrid(outer), &[inner]).unwrap();
    let root = Style { display: Display::Grid, grid_template_columns: vec![length(200.0)], ..Default::default() };
    let root = tree.new_with_children(root, &[outer]).unwrap();
    tree.compute_layout_with_measure(root, Size::MAX_CONTENT, |known, available, _, _, _| {
        let width = known.width.unwrap_or(match available.width {
            AvailableSpace::MinContent => 10.0,
            AvailableSpace::MaxContent => 400.0,
            AvailableSpace::Definite(width) => width.min(400.0),
        });
        Size { width, height: known.height.unwrap_or(4000.0 / width) }
    })
    .unwrap();
    let DetailedLayoutInfo::Grid(info) = tree.detailed_layout_info(root) else {
        panic!("a grid keeps its detailed layout information");
    };
    (info.rows.sizes.clone(), tree.layout(text).unwrap().size)
}

/// The edges of a subgrid are extra margins of the items of the subgrids inside it on an axis that it shares, also of
/// those whose own tracks hold them there, around the area of their subgrid (CSS Grid 2 §9): while the parent sizes
/// its row, the text has the 160px of its own column, which is the 200px column less the 20px paddings of the outer
/// subgrid once. WPT `css-grid/subgrid/auto-track-sizing-002`.
#[test]
fn the_edges_of_a_subgrid_around_the_own_columns_of_a_subgrid_count_once() {
    let (rows, text) =
        text_in_nested_subgrids((Size { width: true, height: true }, 20.0), (Size { width: false, height: true }, 0.0));

    assert_eq!((rows, text), (vec![25.0], Size { width: 160.0, height: 25.0 }));
}

/// The edges of a subgrid that shares the own columns of a subgrid around it are extra margins of its items in those
/// columns (CSS Grid 2 §9): while the parent sizes its row, the text has the 200px column of the outer subgrid less
/// the 20px paddings of the inner subgrid.
#[test]
fn the_edges_of_a_subgrid_in_the_own_columns_of_a_subgrid_are_extra_margins_there() {
    let (rows, text) =
        text_in_nested_subgrids((Size { width: false, height: true }, 0.0), (Size { width: true, height: true }, 20.0));

    assert_eq!((rows, text), (vec![25.0], Size { width: 160.0, height: 25.0 }));
}

/// The measure of an item with the aspect ratio 1 and no content
fn square(known: Size<Option<f32>>) -> Size<f32> {
    let extent = known.width.or(known.height).unwrap_or(0.0);
    Size { width: known.width.unwrap_or(extent), height: known.height.unwrap_or(extent) }
}

/// While a grid sizes its columns, a row with a definite maximum has that size, for the items of its subgrids too (CSS
/// Grid 2 §12.1)
#[test]
fn an_item_takes_the_rows_of_the_parent_while_the_parent_sizes_its_columns() {
    let mut taffy: TaffyTree<()> = TaffyTree::new();
    let item = taffy
        .new_leaf_with_context(Style { grid_row: Line { start: line(1), end: span(2) }, min_size: zero(), ..Default::default() }, ())
        .unwrap();
    let subgrid = taffy
        .new_with_children(
            Style {
                display: Display::Grid,
                grid_row: Line { start: line(1), end: span(2) },
                grid_subgridded_axes: Size { width: false, height: true },
                grid_normal_gap: Size { width: true, height: true },
                ..Default::default()
            },
            &[item],
        )
        .unwrap();
    let other = taffy.new_leaf_with_context(Style::default(), ()).unwrap();
    let root = taffy
        .new_with_children(
            Style {
                display: Display::Grid,
                grid_template_rows: vec![length(100.0), length(92.0)],
                grid_template_columns: vec![auto(), length(10.0)],
                justify_content: Some(JustifyContent::START),
                ..Default::default()
            },
            &[subgrid, other],
        )
        .unwrap();
    taffy
        .compute_layout_with_measure_and_calc(
            root,
            Size::MAX_CONTENT,
            |inputs, _, _, _| square(inputs.known_dimensions),
            |_, _| 0.0,
        )
        .unwrap();
    assert_eq!(taffy.layout(root).unwrap().size, Size { width: 202.0, height: 192.0 });
    assert_eq!(taffy.layout(item).unwrap().size, Size { width: 192.0, height: 192.0 });
}
