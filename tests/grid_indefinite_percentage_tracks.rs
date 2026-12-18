#[cfg(feature = "grid")]
mod tests {
    use taffy::prelude::*;

    /// A percentage min track sizing function of an indefinite grid size behaves as `auto` (CSS Grid 2 §7.2.1): the
    /// base size takes the item's minimum contribution, whose automatic minimum is zero because the specified min
    /// is not `auto` (§6.6), so the row grows to its 15px max and not to the 20px min-content contribution.
    #[test]
    fn an_indefinite_percentage_min_track_sizes_as_auto() {
        let mut tree = TaffyTree::<()>::new();
        let content = tree
            .new_leaf(Style { size: Size { width: length(10.0), height: length(20.0) }, ..Default::default() })
            .unwrap();
        let item = tree.new_with_children(Style::default(), &[content]).unwrap();
        let root = tree
            .new_with_children(
                Style {
                    display: Display::Grid,
                    grid_template_columns: vec![length(30.0)],
                    grid_template_rows: vec![minmax(percent(1.0), length(15.0))],
                    ..Default::default()
                },
                &[item],
            )
            .unwrap();
        tree.compute_layout(root, Size::MAX_CONTENT).unwrap();
        assert_eq!(tree.layout(root).unwrap().size.height, 15.0);
    }

    /// A percentage gap of a grid whose content box is not definite resolves against zero for its intrinsic size (CSS
    /// Box Alignment 3 §8.3), and not against its minimum size: two items of 20px make a grid of 40px whatever its
    /// `min-width` of 10px.
    #[test]
    fn an_indefinite_percentage_gap_resolves_against_zero_and_not_the_minimum_size() {
        let mut tree = TaffyTree::<()>::new();
        let item = |tree: &mut TaffyTree<()>| {
            tree.new_leaf(Style { size: Size { width: length(20.0), height: length(10.0) }, ..Default::default() })
                .unwrap()
        };
        let items = [item(&mut tree), item(&mut tree)];
        let root = tree
            .new_with_children(
                Style {
                    display: Display::Grid,
                    grid_template_columns: vec![auto(), auto()],
                    gap: Size { width: percent(0.2), height: zero() },
                    min_size: Size { width: length(10.0), height: auto() },
                    ..Default::default()
                },
                &items,
            )
            .unwrap();
        tree.compute_layout(root, Size::MAX_CONTENT).unwrap();
        assert_eq!(tree.layout(root).unwrap().size.width, 40.0);
    }

    /// The lengths of a `calc()` gap of a grid whose content box is not definite keep their value; only its percentage
    /// resolves against zero (CSS Box Alignment 3 §8.3): two items of 20px and a gap of `calc(20px + 5%)` make a
    /// grid of 60px, and the gap then resolves against that width.
    #[test]
    #[cfg(feature = "calc")]
    fn the_lengths_of_an_indefinite_calc_gap_keep_their_value() {
        #[repr(align(8))]
        struct Calc;
        static GAP: Calc = Calc;
        let mut tree = TaffyTree::<()>::new();
        let item = |tree: &mut TaffyTree<()>| {
            tree.new_leaf(Style { size: Size { width: length(20.0), height: length(10.0) }, ..Default::default() })
                .unwrap()
        };
        let items = [item(&mut tree), item(&mut tree)];
        let root = tree
            .new_with_children(
                Style {
                    display: Display::Grid,
                    grid_template_columns: vec![auto(), auto()],
                    gap: Size { width: LengthPercentage::calc(std::ptr::from_ref(&GAP).cast()), height: zero() },
                    ..Default::default()
                },
                &items,
            )
            .unwrap();
        tree.compute_layout_with_measure_and_calc(
            root,
            Size::MAX_CONTENT,
            |_, _, _, _| Size::ZERO,
            |_, basis| 20.0 + 0.05 * basis,
        )
        .unwrap();
        assert_eq!(tree.layout(root).unwrap().size.width, 60.0);
        assert_eq!(tree.layout(items[1]).unwrap().location.x, 43.0);
    }
}
