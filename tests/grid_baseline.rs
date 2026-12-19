#![cfg(feature = "grid")]

use taffy::prelude::*;
use taffy::geometry::Point;
use taffy::style::{BaselineGroup, SynthesizedBaseline};
use taffy::MeasureOutput;

/// A leaf of `width` by `height` with the self alignment `align_self` and `justify_self`
fn leaf(width: f32, height: f32, align_self: Option<AlignSelf>, justify_self: Option<AlignSelf>) -> Style {
    Style { size: Size { width: length(width), height: length(height) }, align_self, justify_self, ..Default::default() }
}

/// A grid of one automatic row and one automatic column per item of `items`, or of one column for `stacked` items
fn lay_out(items: &[Style], stacked: bool) -> (TaffyTree<()>, Vec<NodeId>) {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let nodes = items.iter().map(|style| tree.new_leaf(style.clone()).unwrap()).collect::<Vec<_>>();
    let tracks = vec![auto(); items.len()];
    let root = tree
        .new_with_children(
            Style {
                display: Display::Grid,
                grid_template_columns: if stacked { vec![auto()] } else { tracks.clone() },
                grid_template_rows: if stacked { tracks } else { vec![auto()] },
                ..Default::default()
            },
            &nodes,
        )
        .unwrap();
    tree.compute_layout(root, Size::MAX_CONTENT).unwrap();
    (tree, nodes)
}

#[test]
fn first_baselines_share_a_row() {
    let (tree, nodes) = lay_out(
        &[leaf(10.0, 20.0, Some(AlignSelf::BASELINE), None), leaf(10.0, 40.0, Some(AlignSelf::BASELINE), None)],
        false,
    );

    assert_eq!(tree.layout(nodes[0]).unwrap().location.y, 20.0);
    assert_eq!(tree.layout(nodes[1]).unwrap().location.y, 0.0);
}

#[test]
fn last_baselines_share_the_end_of_a_row() {
    let mut late = leaf(10.0, 40.0, Some(AlignSelf::LAST_BASELINE), None);
    late.margin = Rect { left: zero(), right: zero(), top: zero(), bottom: length(10.0) };
    let (tree, nodes) = lay_out(&[leaf(10.0, 20.0, Some(AlignSelf::LAST_BASELINE), None), late], false);

    assert_eq!(tree.layout(nodes[0]).unwrap().location.y, 20.0);
    assert_eq!(tree.layout(nodes[1]).unwrap().location.y, 0.0);
}

#[test]
fn first_baselines_share_a_column() {
    let (tree, nodes) = lay_out(
        &[leaf(30.0, 10.0, None, Some(AlignSelf::BASELINE)), leaf(50.0, 10.0, None, Some(AlignSelf::BASELINE))],
        true,
    );

    assert_eq!(tree.layout(nodes[0]).unwrap().location.x, 20.0);
    assert_eq!(tree.layout(nodes[1]).unwrap().location.x, 0.0);
}

#[test]
fn an_item_sized_by_its_intrinsic_row_keeps_its_fallback_alignment() {
    let mut cyclic = leaf(10.0, 0.0, Some(AlignSelf::BASELINE), None);
    cyclic.size.height = percent(1.0);
    let (tree, nodes) = lay_out(&[cyclic, leaf(10.0, 100.0, Some(AlignSelf::BASELINE), None)], false);

    assert_eq!(tree.layout(nodes[0]).unwrap().location.y, 0.0);
    assert_eq!(tree.layout(nodes[0]).unwrap().size.height, 100.0);
    assert_eq!(tree.layout(nodes[1]).unwrap().location.y, 0.0);
}

#[test]
fn measured_baselines_align_the_items_of_a_row() {
    let mut tree = TaffyTree::<f32>::new();
    tree.disable_rounding();
    let style = Style { align_self: Some(AlignSelf::BASELINE), ..Default::default() };
    let nodes = [8.0, 16.0].map(|baseline| tree.new_leaf_with_context(style.clone(), baseline).unwrap());
    let root = tree
        .new_with_children(
            Style { display: Display::Grid, grid_template_columns: vec![auto(), auto()], ..Default::default() },
            &nodes,
        )
        .unwrap();
    tree.compute_layout_with_measure_and_calc(
        root,
        Size::MAX_CONTENT,
        |_, _, baseline, _| MeasureOutput {
            size: Size { width: 10.0, height: 30.0 },
            first_baselines: Point { x: None, y: baseline.copied() },
            last_baselines: Point::NONE,
        },
        |_, _| 0.0,
    )
    .unwrap();

    assert_eq!(tree.layout(nodes[0]).unwrap().location.y, 8.0);
    assert_eq!(tree.layout(nodes[1]).unwrap().location.y, 0.0);
    assert_eq!(tree.layout(root).unwrap().size.height, 38.0);
}

#[test]
fn an_item_without_a_baseline_synthesizes_one_where_the_grid_says() {
    let lay_out = |synthesized: SynthesizedBaseline| {
        let mut tree = TaffyTree::<Option<f32>>::new();
        tree.disable_rounding();
        let style = Style { align_self: Some(AlignSelf::BASELINE), ..Default::default() };
        let nodes = [Some(8.0), None].map(|baseline| tree.new_leaf_with_context(style.clone(), baseline).unwrap());
        let root = tree
            .new_with_children(
                Style {
                    display: Display::Grid,
                    grid_template_columns: vec![auto(), auto()],
                    grid_synthesized_baselines: Size { width: synthesized, height: synthesized },
                    ..Default::default()
                },
                &nodes,
            )
            .unwrap();
        tree.compute_layout_with_measure_and_calc(
            root,
            Size::MAX_CONTENT,
            |_, _, baseline, _| MeasureOutput {
                size: Size { width: 10.0, height: 30.0 },
                first_baselines: Point { x: None, y: baseline.copied().flatten() },
                last_baselines: Point::NONE,
            },
            |_, _| 0.0,
        )
        .unwrap();
        nodes.map(|node| tree.layout(node).unwrap().location.y)
    };

    assert_eq!(lay_out(SynthesizedBaseline::Start), [0.0, 8.0]);
    assert_eq!(lay_out(SynthesizedBaseline::Center), [7.0, 0.0]);
    assert_eq!(lay_out(SynthesizedBaseline::End), [22.0, 0.0]);
}

#[test]
fn content_baseline_alignment_grows_the_row_and_the_stretched_items() {
    let mut tree = TaffyTree::<f32>::new();
    tree.disable_rounding();
    let style = Style {
        grid_content_baseline_groups: Size { width: None, height: Some(BaselineGroup::First) },
        ..Default::default()
    };
    let nodes = [8.0, 20.0].map(|baseline| tree.new_leaf_with_context(style.clone(), baseline).unwrap());
    let root = tree
        .new_with_children(
            Style { display: Display::Grid, grid_template_columns: vec![auto(), auto()], ..Default::default() },
            &nodes,
        )
        .unwrap();
    tree.compute_layout_with_measure_and_calc(
        root,
        Size::MAX_CONTENT,
        |inputs, _, baseline, _| MeasureOutput {
            size: inputs.known_dimensions.unwrap_or(Size { width: 10.0, height: 30.0 }),
            first_baselines: Point { x: None, y: baseline.copied() },
            last_baselines: Point::NONE,
        },
        |_, _| 0.0,
    )
    .unwrap();

    for node in nodes {
        let layout = tree.layout(node).unwrap();
        assert_eq!((layout.location.y, layout.size.height), (0.0, 42.0));
    }
}

#[test]
fn a_grid_item_takes_the_first_baseline_of_its_first_row() {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let inner = tree.new_leaf(leaf(10.0, 20.0, None, None)).unwrap();
    let grid = tree
        .new_with_children(
            Style {
                display: Display::Grid,
                align_self: Some(AlignSelf::BASELINE),
                padding: Rect { left: zero(), right: zero(), top: length(10.0), bottom: zero() },
                ..Default::default()
            },
            &[inner],
        )
        .unwrap();
    let tall = tree.new_leaf(leaf(10.0, 50.0, Some(AlignSelf::BASELINE), None)).unwrap();
    let root = tree
        .new_with_children(
            Style { display: Display::Grid, grid_template_columns: vec![auto(), auto()], ..Default::default() },
            &[grid, tall],
        )
        .unwrap();
    tree.compute_layout(root, Size::MAX_CONTENT).unwrap();

    assert_eq!(tree.layout(grid).unwrap().location.y, 20.0);
    assert_eq!(tree.layout(tall).unwrap().location.y, 0.0);
}
