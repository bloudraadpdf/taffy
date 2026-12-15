#[cfg(feature = "grid")]
mod tests {
    use taffy::prelude::*;

    /// A percentage gap of an indefinite grid width is zero for the intrinsic width (css-align-3 §8.3); the layout
    /// sizes the tracks again against that width, where the gap resolves (css-sizing-3 §5.2.1).
    #[test]
    fn a_percentage_gap_resolves_against_the_intrinsic_width() {
        let mut tree = TaffyTree::<()>::new();
        let item = |tree: &mut TaffyTree<()>| {
            tree.new_leaf(Style { size: Size { width: length(50.0), height: length(10.0) }, ..Default::default() })
                .unwrap()
        };
        let (first, second) = (item(&mut tree), item(&mut tree));
        let root = tree
            .new_with_children(
                Style {
                    display: Display::Grid,
                    grid_template_columns: vec![auto(), auto()],
                    gap: Size { width: percent(0.1), height: length(0.0) },
                    ..Default::default()
                },
                &[first, second],
            )
            .unwrap();
        tree.compute_layout(root, Size::MAX_CONTENT).unwrap();
        assert_eq!(tree.layout(root).unwrap().size.width, 100.0);
        assert_eq!(tree.layout(second).unwrap().location.x, 60.0);
    }
}
