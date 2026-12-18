//! Contains [TaffyTree](crate::tree::TaffyTree): the default implementation of [LayoutTree](crate::tree::LayoutTree), and the error type for Taffy.
#[cfg(not(feature = "std"))]
use slotmap::SecondaryMap;
#[cfg(feature = "std")]
use slotmap::SparseSecondaryMap as SecondaryMap;
use slotmap::{DefaultKey, SlotMap};

#[cfg(feature = "block_layout")]
use crate::block::BlockContext;
use crate::geometry::Size;
use crate::style::{AvailableSpace, Display, Style};
use crate::sys::DefaultCheapStr;
use crate::tree::{
    Cache, ClearState, Layout, LayoutInput, LayoutOutput, LayoutPartialTree, MeasureInput, MeasureOutput, NodeId,
    PrintTree, RoundTree, RunMode, TraversePartialTree, TraverseTree,
};
use crate::util::debug::{debug_log, debug_log_node};
use crate::util::sys::{new_vec_with_capacity, ChildrenVec, Vec};

use crate::compute::{
    compute_cached_layout, compute_hidden_layout, compute_leaf_layout, compute_root_layout, round_layout,
};
use crate::CacheTree;

/// Resolve a calc value to zero when no resolver was provided
fn zero_calc_value(_value: *const (), _basis: f32) -> f32 {
    0.0
}

#[cfg(feature = "block_layout")]
use crate::{compute::compute_block_layout, LayoutBlockContainer};
#[cfg(feature = "flexbox")]
use crate::{compute::compute_flexbox_layout, LayoutFlexboxContainer};
#[cfg(feature = "grid")]
use crate::{compute::compute_grid_layout, LayoutGridContainer};

#[cfg(all(feature = "detailed_layout_info", feature = "grid"))]
use crate::compute::grid::DetailedGridInfo;
#[cfg(feature = "grid")]
use crate::compute::grid::SubgridTracks;
#[cfg(feature = "detailed_layout_info")]
use crate::tree::layout::DetailedLayoutInfo;

/// The error Taffy generates on invalid operations
pub type TaffyResult<T> = Result<T, TaffyError>;

/// An error that occurs while trying to access or modify a node's children by index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaffyError {
    /// The parent node does not have a child at `child_index`. It only has `child_count` children
    ChildIndexOutOfBounds {
        /// The parent node whose child was being looked up
        parent: NodeId,
        /// The index that was looked up
        child_index: usize,
        /// The total number of children the parent has
        child_count: usize,
    },
    /// The parent node was not found in the [`TaffyTree`](crate::TaffyTree) instance.
    InvalidParentNode(NodeId),
    /// The child node was not found in the [`TaffyTree`](crate::TaffyTree) instance.
    InvalidChildNode(NodeId),
    /// The supplied node was not found in the [`TaffyTree`](crate::TaffyTree) instance.
    InvalidInputNode(NodeId),
}

impl core::fmt::Display for TaffyError {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            TaffyError::ChildIndexOutOfBounds { parent, child_index, child_count } => {
                write!(f, "Index (is {child_index}) should be < child_count ({child_count}) for parent node {parent:?}")
            }
            TaffyError::InvalidParentNode(parent) => {
                write!(f, "Parent Node {parent:?} is not in the TaffyTree instance")
            }
            TaffyError::InvalidChildNode(child) => write!(f, "Child Node {child:?} is not in the TaffyTree instance"),
            TaffyError::InvalidInputNode(node) => write!(f, "Supplied Node {node:?} is not in the TaffyTree instance"),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for TaffyError {}

/// Global configuration values for a TaffyTree instance
#[derive(Debug, Clone, Copy)]
pub(crate) struct TaffyConfig {
    /// Whether to round layout values
    pub(crate) use_rounding: bool,
}

impl Default for TaffyConfig {
    fn default() -> Self {
        Self { use_rounding: true }
    }
}

/// Layout information for a given [`Node`](crate::node::Node)
///
/// Stored in a [`TaffyTree`].
#[derive(Debug, Clone, PartialEq)]
struct NodeData {
    /// The layout strategy used by this node
    pub(crate) style: Style,

    /// The always unrounded results of the layout computation. We must store this separately from the rounded
    /// layout to avoid errors from rounding already-rounded values. See <https://github.com/DioxusLabs/taffy/issues/501>.
    pub(crate) unrounded_layout: Layout,

    /// The final results of the layout computation.
    /// These may be rounded or unrounded depending on what the `use_rounding` config setting is set to.
    pub(crate) final_layout: Layout,

    /// Whether the node has context data associated with it or not
    pub(crate) has_context: bool,

    /// The cached results of the layout computation
    pub(crate) cache: Cache,

    /// The tracks that the parent grid gave this subgrid in its subgridded axes (CSS Grid 2 §9)
    #[cfg(feature = "grid")]
    pub(crate) subgrid_tracks: Option<Box<SubgridTracks<DefaultCheapStr>>>,

    /// The computation result from layout algorithm
    #[cfg(feature = "detailed_layout_info")]
    pub(crate) detailed_layout_info: DetailedLayoutInfo,
}

impl NodeData {
    /// Create the data for a new node
    #[must_use]
    pub const fn new(style: Style) -> Self {
        Self {
            style,
            cache: Cache::new(),
            unrounded_layout: Layout::new(),
            final_layout: Layout::new(),
            has_context: false,
            #[cfg(feature = "grid")]
            subgrid_tracks: None,
            #[cfg(feature = "detailed_layout_info")]
            detailed_layout_info: DetailedLayoutInfo::None,
        }
    }

    /// Gives this subgrid the tracks of its parent grid, and discards its cached layouts when they change
    #[cfg(feature = "grid")]
    fn set_subgrid_tracks(&mut self, tracks: SubgridTracks<DefaultCheapStr>) {
        if self.subgrid_tracks.as_deref() != Some(&tracks) {
            self.subgrid_tracks = Some(Box::new(tracks));
            self.cache.clear();
        }
    }

    /// Marks a node and all of its ancestors as requiring relayout
    ///
    /// This clears any cached data and signals that the data must be recomputed.
    /// If the node was already marked as dirty, returns true
    #[inline]
    pub fn mark_dirty(&mut self) -> ClearState {
        self.cache.clear()
    }
}

/// An entire tree of UI nodes. The entry point to Taffy's high-level API.
///
/// Allows you to build a tree of UI nodes, run Taffy's layout algorithms over that tree, and then access the resultant layout.]
#[derive(Debug, Clone)]
pub struct TaffyTree<NodeContext = ()> {
    /// The [`NodeData`] for each node stored in this tree
    nodes: SlotMap<DefaultKey, NodeData>,

    /// Functions/closures that compute the intrinsic size of leaf nodes
    node_context_data: SecondaryMap<DefaultKey, NodeContext>,

    /// The children of each node
    ///
    /// The indexes in the outer vector correspond to the position of the parent [`NodeData`]
    children: SlotMap<DefaultKey, ChildrenVec<NodeId>>,

    /// The parents of each node
    ///
    /// The indexes in the outer vector correspond to the position of the child [`NodeData`]
    parents: SlotMap<DefaultKey, Option<NodeId>>,

    /// Layout mode configuration
    config: TaffyConfig,
}

impl Default for TaffyTree {
    fn default() -> TaffyTree<()> {
        TaffyTree::new()
    }
}

/// Iterator that wraps a slice of nodes, lazily converting them to u64
pub struct TaffyTreeChildIter<'a>(core::slice::Iter<'a, NodeId>);
impl Iterator for TaffyTreeChildIter<'_> {
    type Item = NodeId;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().copied()
    }
}

// TraversePartialTree impl for TaffyTree
impl<NodeContext> TraversePartialTree for TaffyTree<NodeContext> {
    type ChildIter<'a>
        = TaffyTreeChildIter<'a>
    where
        Self: 'a;

    #[inline(always)]
    fn child_ids(&self, parent_node_id: NodeId) -> Self::ChildIter<'_> {
        TaffyTreeChildIter(self.children[parent_node_id.into()].iter())
    }

    #[inline(always)]
    fn child_count(&self, parent_node_id: NodeId) -> usize {
        self.children[parent_node_id.into()].len()
    }

    #[inline(always)]
    fn get_child_id(&self, parent_node_id: NodeId, id: usize) -> NodeId {
        self.children[parent_node_id.into()][id]
    }
}

// TraverseTree impl for TaffyTree
impl<NodeContext> TraverseTree for TaffyTree<NodeContext> {}

// CacheTree impl for TaffyTree
impl<NodeContext> CacheTree for TaffyTree<NodeContext> {
    fn cache_get(&self, node_id: NodeId, input: &LayoutInput) -> Option<LayoutOutput> {
        self.nodes[node_id.into()].cache.get(input)
    }

    fn cache_store(&mut self, node_id: NodeId, input: &LayoutInput, layout_output: LayoutOutput) {
        self.nodes[node_id.into()].cache.store(input, layout_output)
    }

    fn cache_clear(&mut self, node_id: NodeId) {
        self.nodes[node_id.into()].cache.clear();
    }
}

// PrintTree impl for TaffyTree
impl<NodeContext> PrintTree for TaffyTree<NodeContext> {
    #[inline(always)]
    fn get_debug_label(&self, node_id: NodeId) -> &'static str {
        let node = &self.nodes[node_id.into()];
        let display = node.style.display;
        let num_children = self.child_count(node_id);

        match (num_children, display) {
            (_, Display::None) => "NONE",
            (0, _) => "LEAF",
            #[cfg(feature = "block_layout")]
            (_, Display::Block) => "BLOCK",
            #[cfg(feature = "block_layout")]
            (_, Display::FlowRoot) => "FLOW-ROOT",
            #[cfg(feature = "flexbox")]
            (_, Display::Flex) => {
                use crate::FlexDirection;
                match node.style.flex_direction {
                    FlexDirection::Row | FlexDirection::RowReverse => "FLEX ROW",
                    FlexDirection::Column | FlexDirection::ColumnReverse => "FLEX COL",
                }
            }
            #[cfg(feature = "grid")]
            (_, Display::Grid) => "GRID",
        }
    }

    #[inline(always)]
    fn get_final_layout(&self, node_id: NodeId) -> Layout {
        if self.config.use_rounding {
            self.nodes[node_id.into()].final_layout
        } else {
            self.nodes[node_id.into()].unrounded_layout
        }
    }
}

/// View over the Taffy tree that holds the tree itself along with a reference to the context
/// and implements LayoutTree. This allows the context to be stored outside of the TaffyTree struct
/// which makes the lifetimes of the context much more flexible.
pub(crate) struct TaffyView<'t, NodeContext, MeasureFunction>
where
    MeasureFunction: FnMut(MeasureInput<'_>, NodeId, Option<&mut NodeContext>, &Style) -> MeasureOutput,
{
    /// A reference to the TaffyTree
    pub(crate) taffy: &'t mut TaffyTree<NodeContext>,
    /// The context provided for passing to measure functions if layout is run over this struct
    pub(crate) measure_function: MeasureFunction,
    /// The function used to resolve opaque calc values
    pub(crate) calc_function: &'t dyn Fn(*const (), f32) -> f32,
}

impl<NodeContext, MeasureFunction> TaffyView<'_, NodeContext, MeasureFunction>
where
    MeasureFunction: FnMut(MeasureInput<'_>, NodeId, Option<&mut NodeContext>, &Style) -> MeasureOutput,
{
    #[inline(always)]
    /// Unified implementation that both `LayoutPartialTree::compute_child_layout`
    /// and `LayoutBlockContainer::compute_block_child_layout` delegate to.
    fn compute_child_layout(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        #[cfg(feature = "block_layout")] block_ctx: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        // If RunMode is PerformHiddenLayout then this indicates that an ancestor node is `Display::None`
        // and thus that we should lay out this node using hidden layout regardless of it's own display style.
        if inputs.run_mode == RunMode::PerformHiddenLayout {
            debug_log!("HIDDEN");
            return compute_hidden_layout(self, node_id);
        }

        // We run the following wrapped in "compute_cached_layout", which will check the cache for an entry matching the node and inputs and:
        //   - Return that entry if exists
        //   - Else call the passed closure (below) to compute the result
        //
        // If there was no cache match and a new result needs to be computed then that result will be added to the cache
        compute_cached_layout(self, node_id, inputs, |tree, node_id, inputs| {
            let display_mode = tree.taffy.nodes[node_id.into()].style.display;
            let has_context = tree.taffy.nodes[node_id.into()].has_context;
            // The measure function gives the layout of a node with a context: a leaf, or a subgrid that the host lays
            // out. The children of that subgrid are only the items that its parent grid places in its subgridded
            // tracks (CSS Grid 2 §9).
            let lays_out_children = tree.child_count(node_id) > 0 && !has_context;

            debug_log!(display_mode);
            debug_log_node!(inputs);

            // Dispatch to a layout algorithm based on the node's display style and whether it lays out its children
            match (display_mode, lays_out_children) {
                (Display::None, _) => compute_hidden_layout(tree, node_id),
                #[cfg(feature = "block_layout")]
                (Display::Block, true) => compute_block_layout(tree, node_id, inputs, block_ctx),
                #[cfg(feature = "block_layout")]
                (Display::FlowRoot, true) => compute_block_layout(tree, node_id, inputs, None),
                #[cfg(feature = "flexbox")]
                (Display::Flex, true) => compute_flexbox_layout(tree, node_id, inputs),
                #[cfg(feature = "grid")]
                (Display::Grid, true) => compute_grid_layout(tree, node_id, inputs),
                #[cfg(feature = "grid")]
                (Display::Grid, false) if !has_context => compute_grid_layout(tree, node_id, inputs),
                (_, false) => {
                    let node_key = node_id.into();
                    let style = &tree.taffy.nodes[node_key].style;
                    #[cfg(feature = "grid")]
                    let subgrid_tracks = tree.taffy.nodes[node_key].subgrid_tracks.as_deref();
                    #[cfg(not(feature = "grid"))]
                    let subgrid_tracks = None;
                    let node_context = has_context.then(|| tree.taffy.node_context_data.get_mut(node_key)).flatten();
                    let measure_function = |known_dimensions, available_space| {
                        (tree.measure_function)(
                            MeasureInput {
                                sizing_mode: inputs.sizing_mode,
                                known_dimensions,
                                parent_size: inputs.parent_size,
                                inline_percentage_basis: inputs.inline_percentage_basis,
                                available_space,
                                axis: inputs.axis,
                                subgrid_tracks,
                            },
                            node_id,
                            node_context,
                            style,
                        )
                    };
                    compute_leaf_layout(
                        inputs,
                        style,
                        |value, basis| (tree.calc_function)(value, basis),
                        measure_function,
                    )
                }
            }
        })
    }
}

// TraversePartialTree impl for TaffyView
impl<NodeContext, MeasureFunction> TraversePartialTree for TaffyView<'_, NodeContext, MeasureFunction>
where
    MeasureFunction: FnMut(MeasureInput<'_>, NodeId, Option<&mut NodeContext>, &Style) -> MeasureOutput,
{
    type ChildIter<'a>
        = TaffyTreeChildIter<'a>
    where
        Self: 'a;

    #[inline(always)]
    fn child_ids(&self, parent_node_id: NodeId) -> Self::ChildIter<'_> {
        self.taffy.child_ids(parent_node_id)
    }

    #[inline(always)]
    fn child_count(&self, parent_node_id: NodeId) -> usize {
        self.taffy.child_count(parent_node_id)
    }

    #[inline(always)]
    fn get_child_id(&self, parent_node_id: NodeId, child_index: usize) -> NodeId {
        self.taffy.get_child_id(parent_node_id, child_index)
    }
}

// TraverseTree impl for TaffyView
impl<NodeContext, MeasureFunction> TraverseTree for TaffyView<'_, NodeContext, MeasureFunction> where
    MeasureFunction: FnMut(MeasureInput<'_>, NodeId, Option<&mut NodeContext>, &Style) -> MeasureOutput
{
}

// LayoutPartialTree impl for TaffyView
impl<NodeContext, MeasureFunction> LayoutPartialTree for TaffyView<'_, NodeContext, MeasureFunction>
where
    MeasureFunction: FnMut(MeasureInput<'_>, NodeId, Option<&mut NodeContext>, &Style) -> MeasureOutput,
{
    type CoreContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;

    type CustomIdent = DefaultCheapStr;

    #[inline(always)]
    fn get_core_container_style(&self, node_id: NodeId) -> Self::CoreContainerStyle<'_> {
        &self.taffy.nodes[node_id.into()].style
    }

    #[inline(always)]
    fn set_unrounded_layout(&mut self, node_id: NodeId, layout: &Layout) {
        self.taffy.nodes[node_id.into()].unrounded_layout = *layout;
    }

    #[inline(always)]
    fn resolve_calc_value(&self, value: *const (), basis: f32) -> f32 {
        (self.calc_function)(value, basis)
    }

    #[inline(always)]
    fn compute_child_layout(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        self.compute_child_layout(
            node_id,
            inputs,
            #[cfg(feature = "block_layout")]
            None,
        )
    }
}

impl<NodeContext, MeasureFunction> CacheTree for TaffyView<'_, NodeContext, MeasureFunction>
where
    MeasureFunction: FnMut(MeasureInput<'_>, NodeId, Option<&mut NodeContext>, &Style) -> MeasureOutput,
{
    fn cache_get(&self, node_id: NodeId, input: &LayoutInput) -> Option<LayoutOutput> {
        self.taffy.nodes[node_id.into()].cache.get(input)
    }

    fn cache_store(&mut self, node_id: NodeId, input: &LayoutInput, layout_output: LayoutOutput) {
        self.taffy.nodes[node_id.into()].cache.store(input, layout_output)
    }

    fn cache_clear(&mut self, node_id: NodeId) {
        self.taffy.nodes[node_id.into()].cache.clear();
    }
}

#[cfg(feature = "block_layout")]
impl<NodeContext, MeasureFunction> LayoutBlockContainer for TaffyView<'_, NodeContext, MeasureFunction>
where
    MeasureFunction: FnMut(MeasureInput<'_>, NodeId, Option<&mut NodeContext>, &Style) -> MeasureOutput,
{
    type BlockContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type BlockItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    #[inline(always)]
    fn get_block_container_style(&self, node_id: NodeId) -> Self::BlockContainerStyle<'_> {
        self.get_core_container_style(node_id)
    }

    #[inline(always)]
    fn get_block_child_style(&self, child_node_id: NodeId) -> Self::BlockItemStyle<'_> {
        self.get_core_container_style(child_node_id)
    }

    #[inline(always)]
    fn compute_block_child_layout(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        self.compute_child_layout(node_id, inputs, block_ctx)
    }
}

#[cfg(feature = "flexbox")]
impl<NodeContext, MeasureFunction> LayoutFlexboxContainer for TaffyView<'_, NodeContext, MeasureFunction>
where
    MeasureFunction: FnMut(MeasureInput<'_>, NodeId, Option<&mut NodeContext>, &Style) -> MeasureOutput,
{
    type FlexboxContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    #[inline(always)]
    fn get_flexbox_container_style(&self, node_id: NodeId) -> Self::FlexboxContainerStyle<'_> {
        &self.taffy.nodes[node_id.into()].style
    }

    #[inline(always)]
    fn get_flexbox_child_style(&self, child_node_id: NodeId) -> Self::FlexboxItemStyle<'_> {
        &self.taffy.nodes[child_node_id.into()].style
    }

    #[cfg(feature = "detailed_layout_info")]
    fn set_detailed_flex_info(&mut self, node_id: NodeId, info: crate::DetailedFlexInfo) {
        self.taffy.nodes[node_id.into()].detailed_layout_info = DetailedLayoutInfo::Flex(Box::new(info));
    }
}

#[cfg(feature = "grid")]
impl<NodeContext, MeasureFunction> LayoutGridContainer for TaffyView<'_, NodeContext, MeasureFunction>
where
    MeasureFunction: FnMut(MeasureInput<'_>, NodeId, Option<&mut NodeContext>, &Style) -> MeasureOutput,
{
    type GridContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type GridItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    #[inline(always)]
    fn get_grid_container_style(&self, node_id: NodeId) -> Self::GridContainerStyle<'_> {
        &self.taffy.nodes[node_id.into()].style
    }

    #[inline(always)]
    fn get_grid_child_style(&self, child_node_id: NodeId) -> Self::GridItemStyle<'_> {
        &self.taffy.nodes[child_node_id.into()].style
    }

    #[inline(always)]
    fn get_subgrid_tracks(&self, node_id: NodeId) -> Option<SubgridTracks<DefaultCheapStr>> {
        self.taffy.nodes[node_id.into()].subgrid_tracks.as_deref().cloned()
    }

    #[inline(always)]
    fn set_subgrid_tracks(&mut self, node_id: NodeId, tracks: SubgridTracks<DefaultCheapStr>) {
        self.taffy.nodes[node_id.into()].set_subgrid_tracks(tracks);
    }

    #[inline(always)]
    #[cfg(feature = "detailed_layout_info")]
    fn set_detailed_grid_info(&mut self, node_id: NodeId, detailed_grid_info: DetailedGridInfo) {
        self.taffy.nodes[node_id.into()].detailed_layout_info = DetailedLayoutInfo::Grid(Box::new(detailed_grid_info));
    }
}

// RoundTree impl for TaffyView
impl<NodeContext, MeasureFunction> RoundTree for TaffyView<'_, NodeContext, MeasureFunction>
where
    MeasureFunction: FnMut(MeasureInput<'_>, NodeId, Option<&mut NodeContext>, &Style) -> MeasureOutput,
{
    #[inline(always)]
    fn get_unrounded_layout(&self, node: NodeId) -> Layout {
        self.taffy.nodes[node.into()].unrounded_layout
    }

    #[inline(always)]
    fn set_final_layout(&mut self, node_id: NodeId, layout: &Layout) {
        self.taffy.nodes[node_id.into()].final_layout = *layout;
    }
}

#[allow(clippy::iter_cloned_collect)] // due to no-std support, we need to use `iter_cloned` instead of `collect`
impl<NodeContext> TaffyTree<NodeContext> {
    /// Creates a new [`TaffyTree`]
    ///
    /// The default capacity of a [`TaffyTree`] is 16 nodes.
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(16)
    }

    /// Creates a new [`TaffyTree`] that can store `capacity` nodes before reallocation
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        TaffyTree {
            // TODO: make this method const upstream,
            // so constructors here can be const
            nodes: SlotMap::with_capacity(capacity),
            children: SlotMap::with_capacity(capacity),
            parents: SlotMap::with_capacity(capacity),
            node_context_data: SecondaryMap::with_capacity(capacity),
            config: TaffyConfig::default(),
        }
    }

    /// Enable rounding of layout values. Rounding is enabled by default.
    pub fn enable_rounding(&mut self) {
        self.config.use_rounding = true;
    }

    /// Disable rounding of layout values. Rounding is enabled by default.
    pub fn disable_rounding(&mut self) {
        self.config.use_rounding = false;
    }

    /// Creates and adds a new unattached leaf node to the tree, and returns the node of the new node
    pub fn new_leaf(&mut self, layout: Style) -> TaffyResult<NodeId> {
        let id = self.nodes.insert(NodeData::new(layout));
        let _ = self.children.insert(new_vec_with_capacity(0));
        let _ = self.parents.insert(None);

        Ok(id.into())
    }

    /// Creates and adds a new unattached leaf node to the tree, and returns the [`NodeId`] of the new node
    ///
    /// Creates and adds a new leaf node with a supplied context
    pub fn new_leaf_with_context(&mut self, layout: Style, context: NodeContext) -> TaffyResult<NodeId> {
        let mut data = NodeData::new(layout);
        data.has_context = true;

        let id = self.nodes.insert(data);
        self.node_context_data.insert(id, context);

        let _ = self.children.insert(new_vec_with_capacity(0));
        let _ = self.parents.insert(None);

        Ok(id.into())
    }

    /// Creates and adds a new node, which may have any number of `children`
    pub fn new_with_children(&mut self, layout: Style, children: &[NodeId]) -> TaffyResult<NodeId> {
        let id = NodeId::from(self.nodes.insert(NodeData::new(layout)));

        for child in children {
            self.parents[(*child).into()] = Some(id);
        }

        let _ = self.children.insert(children.iter().copied().collect::<_>());
        let _ = self.parents.insert(None);

        Ok(id)
    }

    /// Drops all nodes in the tree
    pub fn clear(&mut self) {
        self.nodes.clear();
        self.children.clear();
        self.parents.clear();
    }

    /// Remove a specific node from the tree and drop it
    ///
    /// Returns the id of the node removed.
    pub fn remove(&mut self, node: NodeId) -> TaffyResult<NodeId> {
        let key = node.into();
        if let Some(parent) = self.parents[key] {
            if let Some(children) = self.children.get_mut(parent.into()) {
                children.retain(|f| *f != node);
            }
        }

        // Remove "parent" references to a node when removing that node
        if let Some(children) = self.children.get(key) {
            for child in children.iter().copied() {
                self.parents[child.into()] = None;
            }
        }

        let _ = self.children.remove(key);
        let _ = self.parents.remove(key);
        let _ = self.nodes.remove(key);

        Ok(node)
    }

    /// Sets the context data associated with the node
    #[inline]
    pub fn set_node_context(&mut self, node: NodeId, measure: Option<NodeContext>) -> TaffyResult<()> {
        let key = node.into();
        if let Some(measure) = measure {
            self.nodes[key].has_context = true;
            self.node_context_data.insert(key, measure);
        } else {
            self.nodes[key].has_context = false;
            self.node_context_data.remove(key);
        }

        self.mark_dirty(node)?;

        Ok(())
    }

    /// Gets a reference to the the context data associated with the node
    #[inline]
    pub fn get_node_context(&self, node: NodeId) -> Option<&NodeContext> {
        self.node_context_data.get(node.into())
    }

    /// Gets a mutable reference to the the context data associated with the node
    #[inline]
    pub fn get_node_context_mut(&mut self, node: NodeId) -> Option<&mut NodeContext> {
        self.node_context_data.get_mut(node.into())
    }

    /// Gets mutable references to the the context data associated with the nodes. All keys must be valid and disjoint, otherwise None is returned.
    pub fn get_disjoint_node_context_mut<const N: usize>(
        &mut self,
        keys: [NodeId; N],
    ) -> Option<[&mut NodeContext; N]> {
        self.node_context_data.get_disjoint_mut(keys.map(|k| k.into()))
    }

    /// Adds a `child` node under the supplied `parent`
    pub fn add_child(&mut self, parent: NodeId, child: NodeId) -> TaffyResult<()> {
        let parent_key = parent.into();
        let child_key = child.into();
        self.parents[child_key] = Some(parent);
        self.children[parent_key].push(child);
        self.mark_dirty(parent)?;

        Ok(())
    }

    /// Inserts a `child` node at the given `child_index` under the supplied `parent`, shifting all children after it to the right.
    pub fn insert_child_at_index(&mut self, parent: NodeId, child_index: usize, child: NodeId) -> TaffyResult<()> {
        let parent_key = parent.into();

        let child_count = self.children[parent_key].len();
        if child_index > child_count {
            return Err(TaffyError::ChildIndexOutOfBounds { parent, child_index, child_count });
        }

        self.parents[child.into()] = Some(parent);
        self.children[parent_key].insert(child_index, child);
        self.mark_dirty(parent)?;

        Ok(())
    }

    /// Directly sets the `children` of the supplied `parent`
    pub fn set_children(&mut self, parent: NodeId, children: &[NodeId]) -> TaffyResult<()> {
        let parent_key = parent.into();

        // Remove node as parent from all its current children.
        for child in &self.children[parent_key] {
            self.parents[(*child).into()] = None;
        }

        // Build up relation node <-> child
        for &child in children {
            // Remove child from previous parent
            if let Some(previous_parent) = self.parents[child.into()] {
                self.remove_child(previous_parent, child).unwrap();
            }
            self.parents[child.into()] = Some(parent);
        }

        let parent_children = &mut self.children[parent_key];
        parent_children.clear();
        children.iter().for_each(|child| parent_children.push(*child));

        self.mark_dirty(parent)?;

        Ok(())
    }

    /// Removes the `child` of the parent `node`
    ///
    /// The child is not removed from the tree entirely, it is simply no longer attached to its previous parent.
    pub fn remove_child(&mut self, parent: NodeId, child: NodeId) -> TaffyResult<NodeId> {
        let index = self.children[parent.into()].iter().position(|n| *n == child).unwrap();
        self.remove_child_at_index(parent, index)
    }

    /// Removes the child at the given `index` from the `parent`
    ///
    /// The child is not removed from the tree entirely, it is simply no longer attached to its previous parent.
    pub fn remove_child_at_index(&mut self, parent: NodeId, child_index: usize) -> TaffyResult<NodeId> {
        let parent_key = parent.into();
        let child_count = self.children[parent_key].len();
        if child_index >= child_count {
            return Err(TaffyError::ChildIndexOutOfBounds { parent, child_index, child_count });
        }

        let child = self.children[parent_key].remove(child_index);
        self.parents[child.into()] = None;

        self.mark_dirty(parent)?;

        Ok(child)
    }

    /// Removes children at the given range from the `parent`
    ///
    /// Children are not removed from the tree entirely, they are simply no longer attached to their previous parent.
    ///
    /// Function will panic if given range is invalid. See [`core::slice::range`]
    pub fn remove_children_range<R>(&mut self, parent: NodeId, range: R) -> TaffyResult<()>
    where
        R: core::ops::RangeBounds<usize>,
    {
        let parent_key = parent.into();
        for child in self.children[parent_key].drain(range) {
            self.parents[child.into()] = None;
        }

        self.mark_dirty(parent)?;
        Ok(())
    }

    /// Replaces the child at the given `child_index` from the `parent` node with the new `child` node
    ///
    /// The child is not removed from the tree entirely, it is simply no longer attached to its previous parent.
    pub fn replace_child_at_index(
        &mut self,
        parent: NodeId,
        child_index: usize,
        new_child: NodeId,
    ) -> TaffyResult<NodeId> {
        let parent_key = parent.into();

        let child_count = self.children[parent_key].len();
        if child_index >= child_count {
            return Err(TaffyError::ChildIndexOutOfBounds { parent, child_index, child_count });
        }

        self.parents[new_child.into()] = Some(parent);
        let old_child = core::mem::replace(&mut self.children[parent_key][child_index], new_child);
        self.parents[old_child.into()] = None;

        self.mark_dirty(parent)?;

        Ok(old_child)
    }

    /// Returns the child node of the parent `node` at the provided `child_index`
    #[inline]
    pub fn child_at_index(&self, parent: NodeId, child_index: usize) -> TaffyResult<NodeId> {
        let parent_key = parent.into();
        let child_count = self.children[parent_key].len();
        if child_index >= child_count {
            return Err(TaffyError::ChildIndexOutOfBounds { parent, child_index, child_count });
        }

        Ok(self.children[parent_key][child_index])
    }

    /// Returns the total number of nodes in the tree
    #[inline]
    pub fn total_node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Returns the `NodeId` of the parent node of the specified node (if it exists)
    ///
    /// - Return None if the specified node has no parent
    /// - Panics if the specified node does not exist
    #[inline]
    pub fn parent(&self, child_id: NodeId) -> Option<NodeId> {
        self.parents[child_id.into()]
    }

    /// Returns a list of children that belong to the parent node
    pub fn children(&self, parent: NodeId) -> TaffyResult<Vec<NodeId>> {
        Ok(self.children[parent.into()].clone())
    }

    /// Sets the [`Style`] of the provided `node`
    #[inline]
    pub fn set_style(&mut self, node: NodeId, style: Style) -> TaffyResult<()> {
        self.nodes[node.into()].style = style;
        self.mark_dirty(node)?;
        Ok(())
    }

    /// Gets the [`Style`] of the provided `node`
    #[inline]
    pub fn style(&self, node: NodeId) -> TaffyResult<&Style> {
        Ok(&self.nodes[node.into()].style)
    }

    /// Return this node layout relative to its parent
    #[inline]
    pub fn layout(&self, node: NodeId) -> TaffyResult<&Layout> {
        if self.config.use_rounding {
            Ok(&self.nodes[node.into()].final_layout)
        } else {
            Ok(&self.nodes[node.into()].unrounded_layout)
        }
    }

    /// Returns this node layout with unrounded values relative to its parent.
    #[inline]
    pub fn unrounded_layout(&self, node: NodeId) -> &Layout {
        &self.nodes[node.into()].unrounded_layout
    }

    /// Get the "detailed layout info" for a node.
    ///
    /// Currently this is only implemented for CSS Grid containers where it contains
    /// the computed size of each grid track and the computed placement of each grid item
    #[cfg(feature = "detailed_layout_info")]
    #[inline]
    pub fn detailed_layout_info(&self, node_id: NodeId) -> &DetailedLayoutInfo {
        &self.nodes[node_id.into()].detailed_layout_info
    }

    /// The tracks that the parent grid of the subgrid `node` gave it in its subgridded axes in the last layout
    /// (CSS Grid 2 §9)
    #[cfg(feature = "grid")]
    #[inline]
    pub fn subgrid_tracks(&self, node: NodeId) -> Option<&SubgridTracks<DefaultCheapStr>> {
        self.nodes[node.into()].subgrid_tracks.as_deref()
    }

    /// Gives the subgrid `node` the tracks of its parent grid in its subgridded axes (CSS Grid 2 §9), for a subgrid
    /// whose parent grid is not in this tree
    #[cfg(feature = "grid")]
    pub fn set_subgrid_tracks(&mut self, node: NodeId, tracks: SubgridTracks<DefaultCheapStr>) -> TaffyResult<()> {
        self.nodes[node.into()].set_subgrid_tracks(tracks);
        self.mark_dirty(node)
    }

    /// Marks the layout of this node and its ancestors as outdated
    pub fn mark_dirty(&mut self, node: NodeId) -> TaffyResult<()> {
        fn mark_dirty_recursive(
            nodes: &mut SlotMap<DefaultKey, NodeData>,
            parents: &SlotMap<DefaultKey, Option<NodeId>>,
            node_key: DefaultKey,
        ) {
            match nodes[node_key].mark_dirty() {
                ClearState::AlreadyEmpty => {
                    // Node was already marked as dirty.
                    // No need to visit ancestors
                    // as they should be marked as dirty already.
                }
                ClearState::Cleared => {
                    if let Some(Some(node)) = parents.get(node_key) {
                        mark_dirty_recursive(nodes, parents, (*node).into());
                    }
                }
            }
        }

        mark_dirty_recursive(&mut self.nodes, &self.parents, node.into());

        Ok(())
    }

    /// Indicates whether the layout of this node needs to be recomputed
    #[inline]
    pub fn dirty(&self, node: NodeId) -> TaffyResult<bool> {
        Ok(self.nodes[node.into()].cache.is_empty())
    }

    /// Updates the stored layout of the provided `node` and its children
    pub fn compute_layout_with_measure<MeasureFunction>(
        &mut self,
        node_id: NodeId,
        available_space: Size<AvailableSpace>,
        mut measure_function: MeasureFunction,
    ) -> Result<(), TaffyError>
    where
        MeasureFunction:
            FnMut(Size<Option<f32>>, Size<AvailableSpace>, NodeId, Option<&mut NodeContext>, &Style) -> Size<f32>,
    {
        self.compute_layout_with_measure_and_calc(
            node_id,
            available_space,
            |inputs, node_id, node_context, style| {
                measure_function(inputs.known_dimensions, inputs.available_space, node_id, node_context, style)
            },
            zero_calc_value,
        )
    }

    /// Updates the stored layout of the provided `node` and its children using typed measurement inputs and a calc resolver
    pub fn compute_layout_with_measure_and_calc<MeasureFunction, Measured, CalcFunction>(
        &mut self,
        node_id: NodeId,
        available_space: Size<AvailableSpace>,
        mut measure_function: MeasureFunction,
        calc_function: CalcFunction,
    ) -> Result<(), TaffyError>
    where
        MeasureFunction: FnMut(MeasureInput<'_>, NodeId, Option<&mut NodeContext>, &Style) -> Measured,
        Measured: Into<MeasureOutput>,
        CalcFunction: Fn(*const (), f32) -> f32,
    {
        let use_rounding = self.config.use_rounding;
        let measure_function =
            |inputs: MeasureInput<'_>, node_id, context: Option<&mut NodeContext>, style: &Style| -> MeasureOutput {
                measure_function(inputs, node_id, context, style).into()
            };
        let mut taffy_view = TaffyView { taffy: self, measure_function, calc_function: &calc_function };
        compute_root_layout(&mut taffy_view, node_id, available_space);
        if use_rounding {
            round_layout(&mut taffy_view, node_id);
        }
        Ok(())
    }

    /// Updates the stored layout of the provided `node` and its children
    pub fn compute_layout(&mut self, node: NodeId, available_space: Size<AvailableSpace>) -> Result<(), TaffyError> {
        self.compute_layout_with_measure(node, available_space, |_, _, _, _, _| Size::ZERO)
    }

    /// Prints a debug representation of the tree's layout
    #[cfg(feature = "std")]
    pub fn print_tree(&mut self, root: NodeId) {
        crate::util::print_tree(self, root)
    }

    /// Returns an instance of LayoutTree representing the TaffyTree
    #[cfg(test)]
    pub(crate) fn as_layout_tree(&mut self) -> impl LayoutPartialTree + CacheTree + '_ {
        TaffyView {
            taffy: self,
            measure_function: |_, _, _, _| MeasureOutput::from(Size::ZERO),
            calc_function: &zero_calc_value,
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::geometry::Rect;
    use crate::style::{AlignSelf, Dimension, Display, FlexDirection, GridItemInlineAxis, LengthPercentage};
    use crate::style_helpers::*;
    use crate::tree::RequestedAxis;
    use crate::util::sys;
    use core::cell::{Cell, RefCell};

    fn size_measure_function(
        known_dimensions: Size<Option<f32>>,
        _available_space: Size<AvailableSpace>,
        _node_id: NodeId,
        node_context: Option<&mut Size<f32>>,
        _style: &Style,
    ) -> Size<f32> {
        known_dimensions.unwrap_or(node_context.cloned().unwrap_or(Size::ZERO))
    }

    #[test]
    fn inflexible_intrinsic_contribution_is_capped_by_the_flex_basis() {
        for direction in
            [FlexDirection::Row, FlexDirection::RowReverse, FlexDirection::Column, FlexDirection::ColumnReverse]
        {
            for preferred in [50.0, 500.0] {
                for (minimum, maximum, expected) in [
                    (0.0, auto(), 100.0),
                    (160.0, auto(), 160.0),
                    (0.0, length(30.0), 30.0),
                    (160.0, length(130.0), 160.0),
                ] {
                    let mut taffy: TaffyTree<()> = TaffyTree::new();
                    let item = taffy
                        .new_leaf(Style {
                            size: Size::auto().with_main(direction, length(preferred)),
                            min_size: Size::auto().with_main(direction, length(minimum)),
                            max_size: Size::auto().with_main(direction, maximum),
                            flex_basis: length(100.0),
                            flex_shrink: 0.0,
                            ..Default::default()
                        })
                        .unwrap();
                    let root = taffy
                        .new_with_children(Style { flex_direction: direction, ..Default::default() }, &[item])
                        .unwrap();
                    taffy.compute_layout(root, Size::MAX_CONTENT).unwrap();
                    assert_eq!(
                        taffy.layout(root).unwrap().size.main(direction),
                        expected,
                        "container: {direction:?};{preferred};{minimum};{maximum:?}"
                    );
                    assert_eq!(
                        taffy.layout(item).unwrap().size.main(direction),
                        expected,
                        "item: {direction:?};{preferred};{minimum};{maximum:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn flex_auto_cross_size_uses_the_flexed_main_size() {
        for direction in
            [FlexDirection::Row, FlexDirection::RowReverse, FlexDirection::Column, FlexDirection::ColumnReverse]
        {
            let axes = |main, cross| Size { width: main, height: main }.with_cross(direction, cross);
            for (size, minimum, maximum, expected) in [
                (axes(length(30.0), auto()), axes(length(0.0), length(0.0)), axes(auto(), auto()), (40.0, 40.0)),
                (axes(auto(), length(30.0)), axes(length(0.0), length(0.0)), axes(auto(), auto()), (40.0, 30.0)),
                (axes(auto(), length(30.0)), axes(length(0.0), length(0.0)), axes(length(10.0), auto()), (10.0, 30.0)),
                (axes(auto(), length(20.0)), axes(length(50.0), length(0.0)), axes(auto(), auto()), (50.0, 20.0)),
                (axes(auto(), auto()), axes(length(0.0), length(0.0)), axes(length(10.0), auto()), (10.0, 10.0)),
                (axes(auto(), auto()), axes(length(0.0), length(34.0)), axes(auto(), auto()), (40.0, 40.0)),
            ] {
                for basis in [length(0.0), auto(), length(60.0)] {
                    let mut taffy: TaffyTree<()> = TaffyTree::new();
                    let item = taffy
                        .new_leaf(Style {
                            size,
                            min_size: minimum,
                            max_size: maximum,
                            aspect_ratio: Some(1.0),
                            flex_grow: 1.0,
                            flex_basis: basis,
                            ..Default::default()
                        })
                        .unwrap();
                    let root = taffy
                        .new_with_children(
                            Style {
                                size: Size { width: length(40.0), height: length(40.0) },
                                flex_direction: direction,
                                align_items: Some(AlignSelf::FLEX_START),
                                ..Default::default()
                            },
                            &[item],
                        )
                        .unwrap();
                    taffy.compute_layout(root, Size::MAX_CONTENT).unwrap();
                    let expected_size =
                        Size { width: expected.0, height: expected.0 }.with_cross(direction, expected.1);
                    assert_eq!(
                        taffy.layout(item).unwrap().size,
                        expected_size,
                        "{direction:?};{size:?};{minimum:?};{maximum:?};{basis:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn flex_line_baseline_size_excludes_items_with_auto_cross_margins() {
        for (auto_top, auto_bottom) in [(true, false), (false, true), (true, true)] {
            for additional_participant in [false, true] {
                let mut taffy: TaffyTree<()> = TaffyTree::new();
                let text = taffy
                    .new_leaf(Style {
                        size: Size { width: length(10.0), height: length(10.0) },
                        margin: Rect { bottom: length(20.0), ..Rect::zero() },
                        ..Default::default()
                    })
                    .unwrap();
                let other = taffy
                    .new_leaf(Style {
                        size: Size { width: length(10.0), height: length(30.0) },
                        margin: Rect {
                            top: if auto_top { auto() } else { length(0.0) },
                            bottom: if auto_bottom { auto() } else { length(0.0) },
                            ..Rect::zero()
                        },
                        ..Default::default()
                    })
                    .unwrap();
                let mut children = vec![text, other];
                if additional_participant {
                    children.push(
                        taffy
                            .new_leaf(Style {
                                size: Size { width: length(10.0), height: length(20.0) },
                                ..Default::default()
                            })
                            .unwrap(),
                    );
                }
                let root = taffy
                    .new_with_children(
                        Style {
                            align_items: Some(AlignSelf::BASELINE),
                            size: Size { width: length(30.0), height: auto() },
                            ..Default::default()
                        },
                        &children,
                    )
                    .unwrap();
                taffy.compute_layout(root, Size::MAX_CONTENT).unwrap();
                assert_eq!(taffy.layout(root).unwrap().size.height, if additional_participant { 40.0 } else { 30.0 });
            }
        }
    }

    #[cfg(feature = "grid")]
    fn grid_with_children(taffy: &mut TaffyTree<()>, mut style: Style, children: &[NodeId]) -> NodeId {
        style.display = Display::Grid;
        taffy.new_with_children(style, children).unwrap()
    }

    #[cfg(feature = "grid")]
    fn all_sides<T: Copy>(value: T) -> Rect<T> {
        Rect { left: value, right: value, top: value, bottom: value }
    }

    #[cfg(feature = "grid")]
    fn start_aligned_grid_item_style() -> Style {
        Style {
            size: Size::zero(),
            justify_self: Some(AlignSelf::START),
            align_self: Some(AlignSelf::START),
            ..Default::default()
        }
    }

    #[cfg(feature = "grid")]
    fn grid_measurement_inputs(style: Style) -> Vec<MeasureInput<'static>> {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let child = taffy.new_leaf(Style::default()).unwrap();
        let root = grid_with_children(&mut taffy, style, &[child]);
        let observations = RefCell::new(Vec::new());

        taffy
            .compute_layout_with_measure_and_calc(
                root,
                Size::MAX_CONTENT,
                |inputs, node, _, _| {
                    if node == child {
                        observations.borrow_mut().push(MeasureInput { subgrid_tracks: None, ..inputs });
                    }
                    Size::ZERO
                },
                |_, _| 0.0,
            )
            .unwrap();

        observations.into_inner()
    }

    #[cfg(feature = "grid")]
    fn single_cell_grid(
        taffy: &mut TaffyTree<()>,
        child_style: Style,
        area_size: Size<f32>,
        inline_axis: GridItemInlineAxis,
    ) -> (NodeId, NodeId) {
        let child = taffy.new_leaf(child_style).unwrap();
        let root = grid_with_children(
            taffy,
            Style {
                size: Size { width: length(400.0), height: length(300.0) },
                grid_template_columns: vec![length(area_size.width)],
                grid_template_rows: vec![length(area_size.height)],
                grid_item_inline_axis: inline_axis,
                ..Default::default()
            },
            &[child],
        );
        (root, child)
    }

    #[cfg(feature = "grid")]
    fn layout_single_cell_grid(child_style: Style, inline_axis: GridItemInlineAxis) -> Layout {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let (root, child) = single_cell_grid(&mut taffy, child_style, Size { width: 100.0, height: 60.0 }, inline_axis);
        taffy.compute_layout(root, Size::MAX_CONTENT).unwrap();
        *taffy.layout(child).unwrap()
    }

    #[cfg(feature = "grid")]
    fn percentage_edge_layout(inline_axis: GridItemInlineAxis) -> Layout {
        let margin_percent: crate::LengthPercentageAuto = percent(0.1);
        let padding_percent: LengthPercentage = percent(0.1);
        let mut child_style = start_aligned_grid_item_style();
        child_style.margin = all_sides(margin_percent);
        child_style.padding = all_sides(padding_percent);
        layout_single_cell_grid(child_style, inline_axis)
    }

    #[test]
    fn new_should_allocate_default_capacity() {
        const DEFAULT_CAPACITY: usize = 16; // This is the capacity defined in the `impl Default`
        let taffy: TaffyTree<()> = TaffyTree::new();

        assert!(taffy.children.capacity() >= DEFAULT_CAPACITY);
        assert!(taffy.parents.capacity() >= DEFAULT_CAPACITY);
        assert!(taffy.nodes.capacity() >= DEFAULT_CAPACITY);
    }

    #[test]
    fn test_with_capacity() {
        const CAPACITY: usize = 8;
        let taffy: TaffyTree<()> = TaffyTree::with_capacity(CAPACITY);

        assert!(taffy.children.capacity() >= CAPACITY);
        assert!(taffy.parents.capacity() >= CAPACITY);
        assert!(taffy.nodes.capacity() >= CAPACITY);
    }

    #[test]
    fn test_new_leaf() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();

        let res = taffy.new_leaf(Style::default());
        assert!(res.is_ok());
        let node = res.unwrap();

        // node should be in the taffy tree and have no children
        assert!(taffy.child_count(node) == 0);
    }

    #[test]
    fn new_leaf_with_context() {
        let mut taffy: TaffyTree<Size<f32>> = TaffyTree::new();

        let res = taffy.new_leaf_with_context(Style::default(), Size::ZERO);
        assert!(res.is_ok());
        let node = res.unwrap();

        // node should be in the taffy tree and have no children
        assert!(taffy.child_count(node) == 0);
    }

    #[cfg(all(feature = "grid", feature = "detailed_layout_info"))]
    #[test]
    fn childless_grid_retains_explicit_track_layout_information() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let grid = taffy
            .new_leaf(Style {
                display: Display::Grid,
                size: Size { width: length(120.0), height: length(120.0) },
                grid_template_columns: vec![length(100.0); 3],
                grid_template_rows: vec![length(100.0); 6],
                gap: Size { width: length(10.0), height: length(10.0) },
                ..Default::default()
            })
            .unwrap();

        taffy.compute_layout(grid, Size::MAX_CONTENT).unwrap();

        let DetailedLayoutInfo::Grid(info) = taffy.detailed_layout_info(grid) else {
            panic!("childless explicit grid must retain its track layout");
        };
        assert_eq!(info.columns.sizes, [100.0; 3]);
        assert_eq!(info.columns.gutters, [0.0, 10.0, 10.0, 0.0]);
        assert_eq!(info.rows.sizes, [100.0; 6]);
        assert_eq!(info.rows.gutters, [0.0, 10.0, 10.0, 10.0, 10.0, 10.0, 0.0]);
    }

    /// Test that new_with_children works as expected
    #[test]
    fn test_new_with_children() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let child0 = taffy.new_leaf(Style::default()).unwrap();
        let child1 = taffy.new_leaf(Style::default()).unwrap();
        let node = taffy.new_with_children(Style::default(), &[child0, child1]).unwrap();

        // node should have two children
        assert_eq!(taffy.child_count(node), 2);
        assert_eq!(taffy.children(node).unwrap()[0], child0);
        assert_eq!(taffy.children(node).unwrap()[1], child1);
    }

    #[test]
    fn remove_node_should_remove() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();

        let node = taffy.new_leaf(Style::default()).unwrap();

        let _ = taffy.remove(node).unwrap();
    }

    #[test]
    fn remove_node_should_detach_hierarchy() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();

        // Build a linear tree layout: <0> <- <1> <- <2>
        let node2 = taffy.new_leaf(Style::default()).unwrap();
        let node1 = taffy.new_with_children(Style::default(), &[node2]).unwrap();
        let node0 = taffy.new_with_children(Style::default(), &[node1]).unwrap();

        // Both node0 and node1 should have 1 child nodes
        assert_eq!(taffy.children(node0).unwrap().as_slice(), &[node1]);
        assert_eq!(taffy.children(node1).unwrap().as_slice(), &[node2]);

        // Disconnect the tree: <0> <2>
        let _ = taffy.remove(node1).unwrap();

        // Both remaining nodes should have no child nodes
        assert!(taffy.children(node0).unwrap().is_empty());
        assert!(taffy.children(node2).unwrap().is_empty());
    }

    #[test]
    fn remove_last_node() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();

        let parent = taffy.new_leaf(Style::default()).unwrap();
        let child = taffy.new_leaf(Style::default()).unwrap();
        taffy.add_child(parent, child).unwrap();

        taffy.remove(child).unwrap();
        taffy.remove(parent).unwrap();
    }

    #[test]
    fn set_measure() {
        let mut taffy: TaffyTree<Size<f32>> = TaffyTree::new();
        let node = taffy.new_leaf_with_context(Style::default(), Size { width: 200.0, height: 200.0 }).unwrap();
        taffy.compute_layout_with_measure(node, Size::MAX_CONTENT, size_measure_function).unwrap();
        assert_eq!(taffy.layout(node).unwrap().size.width, 200.0);

        taffy.set_node_context(node, Some(Size { width: 100.0, height: 100.0 })).unwrap();
        taffy.compute_layout_with_measure(node, Size::MAX_CONTENT, size_measure_function).unwrap();
        assert_eq!(taffy.layout(node).unwrap().size.width, 100.0);
    }

    #[test]
    fn typed_measure_input_and_calc_resolver_reach_leaf_layout() {
        let calc_handle = core::ptr::without_provenance::<()>(8);
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let node = taffy
            .new_leaf(Style {
                padding: Rect {
                    left: LengthPercentage::ZERO,
                    right: LengthPercentage::ZERO,
                    top: LengthPercentage::calc(calc_handle),
                    bottom: LengthPercentage::calc(calc_handle),
                },
                ..Default::default()
            })
            .unwrap();
        let observed_parent_size = Cell::new(Size::NONE);

        taffy
            .compute_layout_with_measure_and_calc(
                node,
                Size { width: AvailableSpace::Definite(100.0), height: AvailableSpace::MaxContent },
                |inputs, _, _, _| {
                    observed_parent_size.set(inputs.parent_size);
                    Size::ZERO
                },
                |opaque, basis| {
                    assert_eq!(opaque.addr(), calc_handle.addr());
                    5.0 + basis * 0.1
                },
            )
            .unwrap();

        assert_eq!(observed_parent_size.get().width, Some(100.0));
        assert_eq!(taffy.layout(node).unwrap().size.height, 30.0);
    }

    #[test]
    #[cfg(feature = "grid")]
    fn grid_measurement_receives_grid_area_context() {
        let observations = grid_measurement_inputs(Style {
            size: Size { width: length(400.0), height: auto() },
            grid_template_columns: vec![length(100.0), length(300.0)],
            ..Default::default()
        });

        assert!(observations.iter().any(|input| {
            input.parent_size.width == Some(100.0)
                && input.inline_percentage_basis.resolve(input.parent_size) == Some(100.0)
        }));
    }

    #[test]
    #[cfg(feature = "grid")]
    fn grid_measurement_receives_the_axis_of_each_track_sizing_pass() {
        let observations = grid_measurement_inputs(Style::default());

        for axis in [RequestedAxis::Horizontal, RequestedAxis::Vertical] {
            assert!(observations.iter().any(|input| input.axis == axis), "{axis:?}");
        }
    }

    #[test]
    #[cfg(feature = "grid")]
    fn vertical_grid_measurement_receives_logical_inline_area_height() {
        let observations = grid_measurement_inputs(Style {
            size: Size { width: length(400.0), height: length(300.0) },
            grid_template_columns: vec![length(100.0)],
            grid_template_rows: vec![length(60.0)],
            grid_item_inline_axis: crate::GridItemInlineAxis::Vertical,
            ..Default::default()
        });

        assert!(observations.iter().any(|input| {
            input.parent_size == Size { width: Some(100.0), height: Some(60.0) }
                && input.inline_percentage_basis.resolve(input.parent_size) == Some(60.0)
        }));
    }

    #[test]
    #[cfg(feature = "grid")]
    fn horizontal_grid_area_resolves_all_percentage_edges() {
        let layout = percentage_edge_layout(GridItemInlineAxis::Horizontal);
        let expected = Rect { left: 10.0, right: 10.0, top: 10.0, bottom: 10.0 };
        assert_eq!(layout.margin, expected);
        assert_eq!(layout.padding, expected);
    }

    #[test]
    #[cfg(all(feature = "grid", feature = "calc"))]
    fn horizontal_grid_area_resolves_all_calc_padding() {
        let calc_handle = core::ptr::without_provenance::<()>(16);
        let calc = LengthPercentage::calc(calc_handle);
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let mut child_style = start_aligned_grid_item_style();
        child_style.padding = all_sides(calc);
        let (root, child) = single_cell_grid(
            &mut taffy,
            child_style,
            Size { width: 100.0, height: 60.0 },
            GridItemInlineAxis::Horizontal,
        );

        taffy
            .compute_layout_with_measure_and_calc(
                root,
                Size::MAX_CONTENT,
                |_, _, _, _| Size::ZERO,
                |opaque, basis| {
                    assert_eq!(opaque.addr(), calc_handle.addr());
                    5.0 + basis * 0.1
                },
            )
            .unwrap();

        assert_eq!(taffy.layout(child).unwrap().padding, Rect { left: 15.0, right: 15.0, top: 15.0, bottom: 15.0 });
    }

    #[test]
    #[cfg(feature = "grid")]
    fn vertical_grid_area_resolves_all_percentage_edges_from_height() {
        let layout = percentage_edge_layout(GridItemInlineAxis::Vertical);
        assert_eq!(layout.margin, Rect { left: 6.0, right: 6.0, top: 6.0, bottom: 6.0 });
        assert_eq!(layout.padding, Rect { left: 6.0, right: 6.0, top: 6.0, bottom: 6.0 });
    }

    #[test]
    #[cfg(feature = "grid")]
    fn baseline_measurement_uses_each_items_grid_area() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let first = taffy
            .new_leaf(Style {
                size: Size { width: length(10.0), height: length(20.0) },
                margin: Rect { top: percent(0.1), ..Rect::zero() },
                align_self: Some(AlignSelf::BASELINE),
                ..Default::default()
            })
            .unwrap();
        let second = taffy
            .new_leaf(Style {
                size: Size { width: length(10.0), height: length(20.0) },
                align_self: Some(AlignSelf::BASELINE),
                ..Default::default()
            })
            .unwrap();
        let root = taffy
            .new_with_children(
                Style {
                    display: Display::Grid,
                    size: Size { width: length(400.0), height: auto() },
                    grid_template_columns: vec![length(100.0), length(100.0)],
                    grid_template_rows: vec![auto()],
                    ..Default::default()
                },
                &[first, second],
            )
            .unwrap();

        taffy.compute_layout(root, Size::MAX_CONTENT).unwrap();

        assert_eq!(taffy.layout(second).unwrap().location.y, 10.0);
    }

    #[test]
    #[cfg(feature = "grid")]
    fn flexible_track_max_content_uses_opposite_axis_grid_area() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let child = taffy
            .new_leaf(Style {
                size: Size::zero(),
                padding: Rect { left: percent(0.1), right: percent(0.1), ..Rect::zero() },
                justify_self: Some(AlignSelf::START),
                align_self: Some(AlignSelf::START),
                ..Default::default()
            })
            .unwrap();
        let root = taffy
            .new_with_children(
                Style {
                    display: Display::Grid,
                    grid_template_columns: vec![fr(1.0)],
                    grid_template_rows: vec![length(100.0)],
                    grid_item_inline_axis: GridItemInlineAxis::Vertical,
                    ..Default::default()
                },
                &[child],
            )
            .unwrap();

        taffy.compute_layout(root, Size::MAX_CONTENT).unwrap();

        assert_eq!(taffy.layout(root).unwrap().size.width, 20.0);
    }

    #[test]
    #[cfg(feature = "grid")]
    fn column_rerun_probes_every_intrinsic_item() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let first = taffy.new_leaf(Style::default()).unwrap();
        let second = taffy.new_leaf(Style::default()).unwrap();
        let root = taffy
            .new_with_children(
                Style {
                    display: Display::Grid,
                    grid_template_columns: vec![auto(), auto()],
                    grid_template_rows: vec![auto()],
                    ..Default::default()
                },
                &[first, second],
            )
            .unwrap();
        let probed = RefCell::new(Vec::new());

        taffy
            .compute_layout_with_measure_and_calc(
                root,
                Size::MAX_CONTENT,
                |inputs, node, _, _| {
                    if inputs.parent_size.height == Some(20.0)
                        && inputs.available_space.width == AvailableSpace::MinContent
                    {
                        probed.borrow_mut().push(node);
                    }
                    inputs
                        .known_dimensions
                        .unwrap_or(Size { width: inputs.parent_size.height.unwrap_or(10.0), height: 20.0 })
                },
                |_, _| 0.0,
            )
            .unwrap();

        assert!(probed.borrow().contains(&first));
        assert!(probed.borrow().contains(&second));
    }

    #[test]
    #[cfg(feature = "grid")]
    fn row_rerun_probes_items_crossing_only_intrinsic_rows() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let child = taffy.new_leaf(Style::default()).unwrap();
        let root = taffy
            .new_with_children(
                Style {
                    display: Display::Grid,
                    grid_template_columns: vec![percent(0.5)],
                    grid_template_rows: vec![auto()],
                    ..Default::default()
                },
                &[child],
            )
            .unwrap();
        let row_min_content_measurements = Cell::new(0);

        taffy
            .compute_layout_with_measure_and_calc(
                root,
                Size::MAX_CONTENT,
                |inputs, node, _, _| {
                    if node == child && inputs.available_space.height == AvailableSpace::MinContent {
                        row_min_content_measurements.set(row_min_content_measurements.get() + 1);
                    }
                    inputs
                        .known_dimensions
                        .unwrap_or(Size { width: 100.0, height: inputs.parent_size.width.unwrap_or(10.0) })
                },
                |_, _| 0.0,
            )
            .unwrap();

        assert!(row_min_content_measurements.get() >= 3);
    }

    #[test]
    fn set_measure_of_previously_unmeasured_node() {
        let mut taffy: TaffyTree<Size<f32>> = TaffyTree::new();
        let node = taffy.new_leaf(Style::default()).unwrap();
        taffy.compute_layout_with_measure(node, Size::MAX_CONTENT, size_measure_function).unwrap();
        assert_eq!(taffy.layout(node).unwrap().size.width, 0.0);

        taffy.set_node_context(node, Some(Size { width: 100.0, height: 100.0 })).unwrap();
        taffy.compute_layout_with_measure(node, Size::MAX_CONTENT, size_measure_function).unwrap();
        assert_eq!(taffy.layout(node).unwrap().size.width, 100.0);
    }

    /// Test that adding `add_child()` works
    #[test]
    fn add_child() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let node = taffy.new_leaf(Style::default()).unwrap();
        assert_eq!(taffy.child_count(node), 0);

        let child0 = taffy.new_leaf(Style::default()).unwrap();
        taffy.add_child(node, child0).unwrap();
        assert_eq!(taffy.child_count(node), 1);

        let child1 = taffy.new_leaf(Style::default()).unwrap();
        taffy.add_child(node, child1).unwrap();
        assert_eq!(taffy.child_count(node), 2);
    }

    #[test]
    fn insert_child_at_index() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();

        let child0 = taffy.new_leaf(Style::default()).unwrap();
        let child1 = taffy.new_leaf(Style::default()).unwrap();
        let child2 = taffy.new_leaf(Style::default()).unwrap();

        let node = taffy.new_leaf(Style::default()).unwrap();
        assert_eq!(taffy.child_count(node), 0);

        taffy.insert_child_at_index(node, 0, child0).unwrap();
        assert_eq!(taffy.child_count(node), 1);
        assert_eq!(taffy.children(node).unwrap()[0], child0);

        taffy.insert_child_at_index(node, 0, child1).unwrap();
        assert_eq!(taffy.child_count(node), 2);
        assert_eq!(taffy.children(node).unwrap()[0], child1);
        assert_eq!(taffy.children(node).unwrap()[1], child0);

        taffy.insert_child_at_index(node, 1, child2).unwrap();
        assert_eq!(taffy.child_count(node), 3);
        assert_eq!(taffy.children(node).unwrap()[0], child1);
        assert_eq!(taffy.children(node).unwrap()[1], child2);
        assert_eq!(taffy.children(node).unwrap()[2], child0);
    }

    #[test]
    fn set_children() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();

        let child0 = taffy.new_leaf(Style::default()).unwrap();
        let child1 = taffy.new_leaf(Style::default()).unwrap();
        let node = taffy.new_with_children(Style::default(), &[child0, child1]).unwrap();

        assert_eq!(taffy.child_count(node), 2);
        assert_eq!(taffy.children(node).unwrap()[0], child0);
        assert_eq!(taffy.children(node).unwrap()[1], child1);

        let child2 = taffy.new_leaf(Style::default()).unwrap();
        let child3 = taffy.new_leaf(Style::default()).unwrap();
        taffy.set_children(node, &[child2, child3]).unwrap();

        assert_eq!(taffy.child_count(node), 2);
        assert_eq!(taffy.children(node).unwrap()[0], child2);
        assert_eq!(taffy.children(node).unwrap()[1], child3);
    }

    /// Test that removing a child works
    #[test]
    fn remove_child() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let child0 = taffy.new_leaf(Style::default()).unwrap();
        let child1 = taffy.new_leaf(Style::default()).unwrap();
        let node = taffy.new_with_children(Style::default(), &[child0, child1]).unwrap();

        assert_eq!(taffy.child_count(node), 2);

        taffy.remove_child(node, child0).unwrap();
        assert_eq!(taffy.child_count(node), 1);
        assert_eq!(taffy.children(node).unwrap()[0], child1);

        taffy.remove_child(node, child1).unwrap();
        assert_eq!(taffy.child_count(node), 0);
    }

    #[test]
    fn remove_child_at_index() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let child0 = taffy.new_leaf(Style::default()).unwrap();
        let child1 = taffy.new_leaf(Style::default()).unwrap();
        let node = taffy.new_with_children(Style::default(), &[child0, child1]).unwrap();

        assert_eq!(taffy.child_count(node), 2);

        taffy.remove_child_at_index(node, 0).unwrap();
        assert_eq!(taffy.child_count(node), 1);
        assert_eq!(taffy.children(node).unwrap()[0], child1);

        taffy.remove_child_at_index(node, 0).unwrap();
        assert_eq!(taffy.child_count(node), 0);
    }

    #[test]
    fn remove_children_range() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let child0 = taffy.new_leaf(Style::default()).unwrap();
        let child1 = taffy.new_leaf(Style::default()).unwrap();
        let child2 = taffy.new_leaf(Style::default()).unwrap();
        let child3 = taffy.new_leaf(Style::default()).unwrap();
        let node = taffy.new_with_children(Style::default(), &[child0, child1, child2, child3]).unwrap();

        assert_eq!(taffy.child_count(node), 4);

        taffy.remove_children_range(node, 1..=2).unwrap();
        assert_eq!(taffy.child_count(node), 2);
        assert_eq!(taffy.children(node).unwrap(), [child0, child3]);
        for child in [child0, child3] {
            assert_eq!(taffy.parent(child), Some(node));
        }
        for child in [child1, child2] {
            assert_eq!(taffy.parent(child), None);
        }
    }

    // Related to: https://github.com/DioxusLabs/taffy/issues/510
    #[test]
    fn remove_child_updates_parents() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();

        let parent = taffy.new_leaf(Style::default()).unwrap();
        let child = taffy.new_leaf(Style::default()).unwrap();

        taffy.add_child(parent, child).unwrap();

        taffy.remove(parent).unwrap();

        // Once the parent is removed this shouldn't panic.
        assert!(taffy.set_children(child, &[]).is_ok());
    }

    #[test]
    fn replace_child_at_index() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();

        let child0 = taffy.new_leaf(Style::default()).unwrap();
        let child1 = taffy.new_leaf(Style::default()).unwrap();

        let node = taffy.new_with_children(Style::default(), &[child0]).unwrap();
        assert_eq!(taffy.child_count(node), 1);
        assert_eq!(taffy.children(node).unwrap()[0], child0);

        taffy.replace_child_at_index(node, 0, child1).unwrap();
        assert_eq!(taffy.child_count(node), 1);
        assert_eq!(taffy.children(node).unwrap()[0], child1);
    }
    #[test]
    fn test_child_at_index() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let child0 = taffy.new_leaf(Style::default()).unwrap();
        let child1 = taffy.new_leaf(Style::default()).unwrap();
        let child2 = taffy.new_leaf(Style::default()).unwrap();
        let node = taffy.new_with_children(Style::default(), &[child0, child1, child2]).unwrap();

        assert!(if let Ok(result) = taffy.child_at_index(node, 0) { result == child0 } else { false });
        assert!(if let Ok(result) = taffy.child_at_index(node, 1) { result == child1 } else { false });
        assert!(if let Ok(result) = taffy.child_at_index(node, 2) { result == child2 } else { false });
    }
    #[test]
    fn test_child_count() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let child0 = taffy.new_leaf(Style::default()).unwrap();
        let child1 = taffy.new_leaf(Style::default()).unwrap();
        let node = taffy.new_with_children(Style::default(), &[child0, child1]).unwrap();

        assert!(taffy.child_count(node) == 2);
        assert!(taffy.child_count(child0) == 0);
        assert!(taffy.child_count(child1) == 0);
    }

    #[allow(clippy::vec_init_then_push)]
    #[test]
    fn test_children() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let child0 = taffy.new_leaf(Style::default()).unwrap();
        let child1 = taffy.new_leaf(Style::default()).unwrap();
        let node = taffy.new_with_children(Style::default(), &[child0, child1]).unwrap();

        let mut children = sys::Vec::new();
        children.push(child0);
        children.push(child1);

        let children_result = taffy.children(node).unwrap();
        assert_eq!(children_result, children);

        assert!(taffy.children(child0).unwrap().is_empty());
    }
    #[test]
    fn test_set_style() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();

        let node = taffy.new_leaf(Style::default()).unwrap();
        assert_eq!(taffy.style(node).unwrap().display, Display::Flex);

        taffy.set_style(node, Style { display: Display::None, ..Style::default() }).unwrap();
        assert_eq!(taffy.style(node).unwrap().display, Display::None);
    }
    #[test]
    fn test_style() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();

        let style = Style { display: Display::None, flex_direction: FlexDirection::RowReverse, ..Default::default() };

        let node = taffy.new_leaf(style.clone()).unwrap();

        let res = taffy.style(node);
        assert!(res.is_ok());
        assert!(res.unwrap() == &style);
    }
    #[test]
    fn test_layout() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let node = taffy.new_leaf(Style::default()).unwrap();

        // TODO: Improve this test?
        let res = taffy.layout(node);
        assert!(res.is_ok());
    }

    #[test]
    fn test_mark_dirty() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let child0 = taffy.new_leaf(Style::default()).unwrap();
        let child1 = taffy.new_leaf(Style::default()).unwrap();
        let node = taffy.new_with_children(Style::default(), &[child0, child1]).unwrap();

        taffy.compute_layout(node, Size::MAX_CONTENT).unwrap();

        assert_eq!(taffy.dirty(child0), Ok(false));
        assert_eq!(taffy.dirty(child1), Ok(false));
        assert_eq!(taffy.dirty(node), Ok(false));

        taffy.mark_dirty(node).unwrap();
        assert_eq!(taffy.dirty(child0), Ok(false));
        assert_eq!(taffy.dirty(child1), Ok(false));
        assert_eq!(taffy.dirty(node), Ok(true));

        taffy.compute_layout(node, Size::MAX_CONTENT).unwrap();
        taffy.mark_dirty(child0).unwrap();
        assert_eq!(taffy.dirty(child0), Ok(true));
        assert_eq!(taffy.dirty(child1), Ok(false));
        assert_eq!(taffy.dirty(node), Ok(true));
    }

    #[test]
    fn compute_layout_should_produce_valid_result() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let node_result = taffy.new_leaf(Style {
            size: Size { width: Dimension::from_length(10f32), height: Dimension::from_length(10f32) },
            ..Default::default()
        });
        assert!(node_result.is_ok());
        let node = node_result.unwrap();
        let layout_result = taffy.compute_layout(
            node,
            Size { width: AvailableSpace::Definite(100.), height: AvailableSpace::Definite(100.) },
        );
        assert!(layout_result.is_ok());
    }

    #[test]
    fn make_sure_layout_location_is_top_left() {
        use crate::prelude::*;

        let mut taffy: TaffyTree<()> = TaffyTree::new();

        let node = taffy
            .new_leaf(Style {
                size: Size { width: Dimension::from_percent(1f32), height: Dimension::from_percent(1f32) },
                ..Default::default()
            })
            .unwrap();

        let root = taffy
            .new_with_children(
                Style {
                    size: Size { width: Dimension::from_length(100f32), height: Dimension::from_length(100f32) },
                    padding: Rect {
                        left: length(10f32),
                        right: length(20f32),
                        top: length(30f32),
                        bottom: length(40f32),
                    },
                    ..Default::default()
                },
                &[node],
            )
            .unwrap();

        taffy.compute_layout(root, Size::MAX_CONTENT).unwrap();

        // If Layout::location represents top-left coord, 'node' location
        // must be (due applied 'root' padding): {x: 10, y: 30}.
        //
        // It's important, since result will be different for each other
        // coordinate space:
        // - bottom-left:  {x: 10, y: 40}
        // - top-right:    {x: 20, y: 30}
        // - bottom-right: {x: 20, y: 40}
        let layout = taffy.layout(node).unwrap();
        assert_eq!(layout.location.x, 10f32);
        assert_eq!(layout.location.y, 30f32);
    }

    #[test]
    fn set_children_reparents() {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let child = taffy.new_leaf(Style::default()).unwrap();
        let old_parent = taffy.new_with_children(Style::default(), &[child]).unwrap();

        let new_parent = taffy.new_leaf(Style::default()).unwrap();
        taffy.set_children(new_parent, &[child]).unwrap();

        assert!(taffy.children(old_parent).unwrap().is_empty());
    }
}
