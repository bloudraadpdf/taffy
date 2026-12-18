#[cfg(feature = "grid")]
mod tests {
    use taffy::prelude::*;

    /// An item that is not stretched takes its fit-content size (CSS Grid 2 §6.2). A size that the measure derives
    /// from the known size of the other axis, as a preferred aspect ratio does (CSS Sizing 4 §4.2), stays in the
    /// final layout.
    #[test]
    fn the_final_layout_keeps_a_width_that_the_measure_derives_from_the_known_height() {
        for (alignment, x) in [(AlignSelf::START, 0.0), (AlignSelf::CENTER, 50.0), (AlignSelf::END, 100.0)] {
            let mut tree = TaffyTree::<()>::new();
            let item = tree.new_leaf(Style { justify_self: Some(alignment), ..Default::default() }).unwrap();
            let root = tree
                .new_with_children(
                    Style {
                        display: Display::Grid,
                        grid_template_columns: vec![length(200.0)],
                        grid_template_rows: vec![length(100.0)],
                        ..Default::default()
                    },
                    &[item],
                )
                .unwrap();
            tree.compute_layout_with_measure(root, Size::MAX_CONTENT, |known, _, _, _, _| {
                let side = known.height.unwrap_or(0.0);
                Size { width: side, height: side }
            })
            .unwrap();
            let layout = tree.layout(item).unwrap();
            assert_eq!((layout.size.width, layout.size.height, layout.location.x), (100.0, 100.0, x), "{alignment:?}");
        }
    }
}
