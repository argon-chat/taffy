//! vue-native fork: the inline formatting context of a node whose lines are built by its measurer.
//!
//! Taffy sizes the atomic boxes of the lines (an inline-block, an image) and owns every resulting layout. The
//! measurer ([`LayoutInlineContainer::measure_inline`]) knows the text: it breaks the lines and places the items.
use crate::geometry::{Line, Point, Rect, Size};
use crate::style::{AvailableSpace, ContainingBlockClaims, CoreStyle, Direction, Overflow, Position};
use crate::tree::{
    AxisStaticEdge, AxisStaticPosition, Baselines, CollapsibleMarginSet, Layout, LayoutInput, LayoutOutput,
    LayoutPartialTreeExt, NodeId, OofCandidate, OofCandidates, OofPositioningArea, RequestedAxis, RunMode, SizingMode,
};
use crate::util::sys::{Vec, f32_max};
use crate::util::{MaybeResolve, ResolveOrZero};
use crate::{BoxGenerationMode, LayoutInlineContainer};

/// What a child of an inline formatting context is to its lines
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum InlineItemKind {
    /// Text, or an inline box around other items: the measurer sizes and places it
    Placed,
    /// A box that sits in a line as a whole, with its resolved margins and its baselines below its top edge
    Atomic {
        /// Resolved margins
        margin: Rect<f32>,
        /// Baselines of the border box
        baselines: Baselines,
    },
    /// An absolutely positioned box, whose static position the measurer gives as `location`
    OutOfFlow,
    /// A box that generates nothing
    Hidden,
}

/// One child of an inline formatting context, in document order
#[derive(Copy, Clone, Debug)]
pub struct InlineItem {
    /// The child
    pub node: NodeId,
    /// What it is to the lines
    pub kind: InlineItemKind,
    /// Its border-box size: given for an atomic box, set by the measurer for a placed one
    pub size: Size<f32>,
    /// Its border box's top-left corner in the container, set by the measurer
    pub location: Point<f32>,
    /// Set by the measurer: the padding box of the inline box that contains an out-of-flow item
    pub containing_area: Option<OofPositioningArea>,
}

/// The lines a measurer built
#[derive(Copy, Clone, Debug, Default)]
pub struct InlineMeasure {
    /// The size of the lines
    pub size: Size<f32>,
    /// The size of what is in the lines, which may reach past them
    pub content_size: Size<f32>,
    /// The first and last lines' baselines
    pub baselines: Baselines,
}

/// Lay out the lines of a node with [`Display::Inline`](crate::style::Display) and children
pub fn compute_inline_layout(
    tree: &mut impl LayoutInlineContainer,
    node_id: NodeId,
    inputs: LayoutInput,
) -> LayoutOutput {
    let LayoutInput { known_dimensions, parent_size, available_space, run_mode, axis, .. } = inputs;

    // The container is anonymous: it has no edges of its own, and percentages in the block axis pass through it.
    let inline_space = known_dimensions.width.map_or(available_space.width, AvailableSpace::Definite);
    let percentage_basis = Size { width: inline_space.into_option(), height: parent_size.height };

    let children: Vec<NodeId> = tree.child_ids(node_id).collect();
    let mut outputs: Vec<LayoutOutput> = Vec::new();
    let mut items: Vec<InlineItem> = Vec::with_capacity(children.len());
    for &node in children.iter() {
        let style = tree.get_core_container_style(node);
        let mut item = InlineItem {
            node,
            kind: InlineItemKind::Placed,
            size: Size::ZERO,
            location: Point::ZERO,
            containing_area: None,
        };
        if style.box_generation_mode() == BoxGenerationMode::None {
            item.kind = InlineItemKind::Hidden;
        } else if style.position().is_out_of_flow() {
            item.kind = InlineItemKind::OutOfFlow;
        } else if !tree.is_inline_level(node) {
            let margin = style.margin().resolve_or_zero(percentage_basis.width, |val, basis| tree.calc(val, basis));
            drop(style);
            let output =
                layout_atomic(tree, node, inline_space, margin.horizontal_axis_sum(), percentage_basis, run_mode, axis);
            item.kind = InlineItemKind::Atomic { margin, baselines: output.baselines };
            item.size = output.size;
            outputs.push(output);
        }
        items.push(item);
    }

    let measured = tree.measure_inline(node_id, inputs, &mut items);
    let size = known_dimensions.unwrap_or(measured.size);
    let mut output = LayoutOutput {
        size,
        baselines: measured.baselines,
        top_margin: CollapsibleMarginSet::ZERO,
        bottom_margin: CollapsibleMarginSet::ZERO,
        margins_can_collapse_through: size.height == 0.0,
        ..LayoutOutput::HIDDEN
    };
    if run_mode != RunMode::PerformLayout {
        return output;
    }

    #[cfg(feature = "content_size")]
    let mut overflow_rect =
        Rect { left: 0.0, top: 0.0, right: measured.content_size.width, bottom: measured.content_size.height };
    let mut candidates = OofCandidates::new();
    tree.clear_hoisted_children(node_id);
    let mut outputs = outputs.into_iter();
    for (order, item) in items.iter_mut().enumerate() {
        let order = order as u32;
        match item.kind {
            InlineItemKind::Hidden => {
                tree.set_unrounded_layout(item.node, &Layout::with_order(order));
                tree.perform_child_layout(
                    item.node,
                    Size::NONE,
                    Size::NONE,
                    Size { width: AvailableSpace::MaxContent, height: AvailableSpace::MaxContent },
                    SizingMode::InherentSize,
                    Line::FALSE,
                );
            }
            InlineItemKind::Placed => {
                tree.set_unrounded_layout(
                    item.node,
                    &Layout { size: item.size, location: item.location, ..Layout::with_order(order) },
                );
            }
            InlineItemKind::Atomic { margin, .. } => {
                let Some(mut child) = outputs.next() else { continue };
                let style = tree.get_core_container_style(item.node);
                let basis = percentage_basis.width;
                let padding = style.padding().resolve_or_zero(basis, |val, basis| tree.calc(val, basis));
                let border = style.border().resolve_or_zero(basis, |val, basis| tree.calc(val, basis));
                let overflow = style.overflow();
                let scrollbar_width = style.scrollbar_width();
                if style.position() == Position::Relative {
                    let inset = style
                        .inset()
                        .zip_size(percentage_basis, |p, s| p.maybe_resolve(s, |val, basis| tree.calc(val, basis)));
                    item.location.x += inset.left.or(inset.right.map(|x| -x)).unwrap_or(0.0);
                    item.location.y += inset.top.or(inset.bottom.map(|y| -y)).unwrap_or(0.0);
                }
                #[cfg(feature = "content_size")]
                let contain = style.contain();
                drop(style);
                let gutter = |overflow| if overflow == Overflow::Scroll { scrollbar_width } else { 0.0 };
                #[cfg(feature = "content_size")]
                {
                    let contribution = super::common::scrollable_overflow::compute_scrollable_overflow_contribution(
                        item.location,
                        item.size,
                        child.scrollable_overflow_rect.rect(),
                        border,
                        overflow,
                        contain,
                        &super::common::scrollable_overflow::ScrollableOverflowContainer {
                            parent_is_scroll_container: false,
                            parent_size: size,
                            reversed: Point { x: false, y: false },
                            padding: Rect::ZERO,
                        },
                        margin,
                    );
                    overflow_rect = overflow_rect.union(contribution);
                }
                tree.set_unrounded_layout(
                    item.node,
                    &Layout {
                        size: item.size,
                        location: item.location,
                        #[cfg(feature = "content_size")]
                        scrollable_overflow_rect: child.scrollable_overflow_rect,
                        // The gutter of a vertical scrollbar takes horizontal space.
                        scrollbar_size: Size { width: gutter(overflow.y), height: gutter(overflow.x) },
                        padding,
                        border,
                        margin,
                        ..Layout::with_order(order)
                    },
                );
                child.oof_candidates.translate(item.location);
                candidates.append(&mut child.oof_candidates);
            }
            InlineItemKind::OutOfFlow => {
                let position = tree.get_core_container_style(item.node).position();
                let candidate = OofCandidate {
                    node: item.node,
                    order,
                    position,
                    static_position: Point {
                        x: AxisStaticPosition::from_edge(item.location.x, AxisStaticEdge::Start),
                        y: AxisStaticPosition::from_edge(item.location.y, AxisStaticEdge::Start),
                    },
                };
                match item.containing_area {
                    Some(area) => {
                        let mut result = super::compute_oof_layout_for_area(
                            tree,
                            node_id,
                            &[candidate],
                            area,
                            Direction::Ltr,
                            ContainingBlockClaims { absolute: true, fixed: false },
                        );
                        tree.add_hoisted_children(node_id, &result.hoisted);
                        #[cfg(feature = "content_size")]
                        {
                            let reach = result.scrollable_overflow_rect;
                            overflow_rect = overflow_rect.union(Rect {
                                left: reach.left + area.offset.x,
                                right: reach.right + area.offset.x,
                                top: reach.top + area.offset.y,
                                bottom: reach.bottom + area.offset.y,
                            });
                        }
                        candidates.append(&mut result.unclaimed);
                    }
                    None => candidates.push(candidate),
                }
            }
        }
    }
    output.oof_candidates = candidates;
    #[cfg(feature = "content_size")]
    {
        output.scrollable_overflow_rect = super::common::scrollable_overflow::finalize_scrollable_overflow(
            overflow_rect,
            size,
            Point { x: false, y: false },
            false,
        );
    }
    output
}

/// Size an atomic box as CSS sizes an inline-block with `width: auto`: shrink-to-fit.
fn layout_atomic(
    tree: &mut impl LayoutInlineContainer,
    node: NodeId,
    inline_space: AvailableSpace,
    margins: f32,
    parent_size: Size<Option<f32>>,
    run_mode: RunMode,
    axis: RequestedAxis,
) -> LayoutOutput {
    let width_in = |tree: &mut _, space| {
        LayoutPartialTreeExt::measure_child_size(
            tree,
            node,
            Size::NONE,
            parent_size,
            Size { width: space, height: AvailableSpace::MaxContent },
            SizingMode::InherentSize,
            crate::geometry::AbsoluteAxis::Horizontal,
            Line::FALSE,
        )
    };
    let width = match inline_space {
        AvailableSpace::Definite(space) => {
            let space = f32_max(space - margins, 0.0);
            let preferred = width_in(tree, AvailableSpace::MaxContent);
            if preferred <= space {
                preferred
            } else {
                f32_max(width_in(tree, AvailableSpace::MinContent), space).min(preferred)
            }
        }
        space => width_in(tree, space),
    };
    if run_mode == RunMode::ComputeSize && axis == RequestedAxis::Horizontal {
        return LayoutOutput { size: Size { width, height: 0.0 }, ..LayoutOutput::HIDDEN };
    }
    tree.compute_child_layout(
        node,
        LayoutInput {
            run_mode: RunMode::PerformLayout,
            sizing_mode: SizingMode::InherentSize,
            axis: RequestedAxis::Both,
            known_dimensions: Size { width: Some(width), height: None },
            known_dimensions_are_definite: Size { width: true, height: true },
            parent_size,
            available_space: Size { width: AvailableSpace::Definite(width), height: AvailableSpace::MaxContent },
            vertical_margins_are_collapsible: Line::FALSE,
        },
    )
}
