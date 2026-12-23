use taffy::prelude::*;
use taffy::{
    Baselines, InlineItem, InlineItemKind, InlineMeasure, LayoutInput, LayoutOutput, Measurer, OofPositioningArea,
    Point, RunMode,
};

/// Sets items side by side on lines 10 tall. A text is as wide as its context says.
struct Lines {
    widths: Vec<(NodeId, f32)>,
    /// An out-of-flow item and the area it is positioned in
    contained: Option<(NodeId, OofPositioningArea)>,
    line_passes: usize,
    /// What the atomic items were last given as their baselines
    baselines: Vec<(NodeId, Baselines)>,
}

impl Measurer<()> for Lines {
    fn measure_leaf(&mut self, inputs: LayoutInput, _: NodeId, _: Option<&mut ()>, style: &Style) -> LayoutOutput {
        taffy::compute_leaf_layout(inputs, style, |_, _| 0.0, |known, _| known.unwrap_or(Size::ZERO))
    }

    fn measure_inline(&mut self, _: NodeId, inputs: LayoutInput, items: &mut [InlineItem]) -> InlineMeasure {
        self.line_passes += 1;
        let space = inputs.known_dimensions.width.map_or(inputs.available_space.width, AvailableSpace::Definite);
        let limit = space.into_option().unwrap_or(f32::INFINITY);
        let (mut x, mut y, mut line, mut widest) = (0.0f32, 0.0, 10.0f32, 0.0f32);
        for item in items {
            let (size, corner) = match item.kind {
                InlineItemKind::Placed => {
                    let width = self.widths.iter().find(|(node, _)| *node == item.node).unwrap().1;
                    item.size = Size { width, height: 10.0 };
                    (item.size, Point::ZERO)
                }
                InlineItemKind::Atomic { margin, baselines } => {
                    self.baselines.retain(|(node, _)| *node != item.node);
                    self.baselines.push((item.node, baselines));
                    (item.size + margin.sum_axes(), Point { x: margin.left, y: margin.top })
                }
                InlineItemKind::OutOfFlow => {
                    item.containing_area = self.contained.filter(|(node, _)| *node == item.node).map(|(_, area)| area);
                    (Size::ZERO, Point::ZERO)
                }
                InlineItemKind::Hidden => continue,
            };
            if x > 0.0 && x + size.width > limit {
                (x, y, line) = (0.0, y + line, 10.0);
            }
            item.location = Point { x: x + corner.x, y: y + corner.y };
            x += size.width;
            line = line.max(size.height);
            widest = widest.max(x);
        }
        let size = Size { width: widest, height: y + line };
        InlineMeasure {
            size,
            content_size: size,
            baselines: Baselines { first: Some(8.0), last: Some(y + line - 2.0) },
        }
    }
}

fn inline() -> Style {
    Style { display: Display::Inline, position: Position::Static, ..Default::default() }
}

fn compute(taffy: &mut TaffyTree<()>, root: NodeId, lines: &mut Lines) {
    struct Shared<'a>(&'a mut Lines);
    impl Measurer<()> for Shared<'_> {
        fn measure_leaf(&mut self, i: LayoutInput, n: NodeId, c: Option<&mut ()>, s: &Style) -> LayoutOutput {
            self.0.measure_leaf(i, n, c, s)
        }
        fn measure_inline(&mut self, n: NodeId, i: LayoutInput, items: &mut [InlineItem]) -> InlineMeasure {
            assert!(matches!(i.run_mode, RunMode::PerformLayout | RunMode::ComputeSize));
            self.0.measure_inline(n, i, items)
        }
    }
    taffy.compute_layout_with_measurer(root, Size::MAX_CONTENT, Shared(lines)).unwrap();
}

#[test]
fn atomic_boxes_are_sized_to_fit_and_placed_by_the_measurer() {
    let mut taffy: TaffyTree<()> = TaffyTree::new();
    let text = taffy.new_leaf(inline()).unwrap();
    let fixed = taffy
        .new_leaf(Style {
            size: Size { width: length(30.0), height: length(24.0) },
            margin: Rect { left: length(5.0), right: length(5.0), top: length(1.0), bottom: length(3.0) },
            inset: Rect { left: length(2.0), right: auto(), top: auto(), bottom: length(4.0) },
            position: Position::Relative,
            ..Default::default()
        })
        .unwrap();
    let percent = taffy
        .new_leaf(Style { size: Size { width: percent(0.5), height: percent(0.25) }, ..Default::default() })
        .unwrap();
    let words = taffy.new_leaf(inline()).unwrap();
    let hidden = taffy.new_leaf(Style { display: Display::None, ..Default::default() }).unwrap();
    let nested_lines = taffy.new_with_children(inline(), &[words]).unwrap();
    let more_words = taffy.new_leaf(inline()).unwrap();
    let more_lines = taffy.new_with_children(inline(), &[more_words]).unwrap();
    let nested = taffy
        .new_with_children(Style { display: Display::Block, ..Default::default() }, &[nested_lines, more_lines])
        .unwrap();
    let lines = taffy.new_with_children(inline(), &[text, fixed, hidden, percent, nested]).unwrap();
    let block = taffy
        .new_with_children(
            Style {
                display: Display::Block,
                size: Size { width: length(100.0), height: length(200.0) },
                ..Default::default()
            },
            &[lines],
        )
        .unwrap();
    let mut measurer = Lines {
        widths: vec![(text, 40.0), (words, 45.0), (more_words, 20.0)],
        contained: None,
        line_passes: 0,
        baselines: Vec::new(),
    };
    compute(&mut taffy, block, &mut measurer);

    let at = |node| {
        let layout = taffy.layout(node).unwrap();
        [layout.location.x, layout.location.y, layout.size.width, layout.size.height]
    };
    assert_eq!(at(text), [0.0, 0.0, 40.0, 10.0]);
    assert_eq!(at(fixed), [47.0, -3.0, 30.0, 24.0], "margins, then the relative offset");
    assert_eq!(at(percent), [0.0, 28.0, 50.0, 50.0], "percentages of the block, past the lines");
    assert_eq!(at(nested), [50.0, 28.0, 45.0, 20.0], "as wide as its content");
    assert_eq!(at(lines), [0.0, 0.0, 100.0, 78.0]);

    let baselines = |atom| measurer.baselines.iter().find(|(node, _)| *node == atom).unwrap().1;
    assert_eq!(baselines(nested), Baselines { first: Some(8.0), last: Some(18.0) });
    assert_eq!(baselines(percent), Baselines::default(), "a box without a line has none");

    let passes = measurer.line_passes;
    compute(&mut taffy, block, &mut measurer);
    assert_eq!(measurer.line_passes, passes, "an unchanged paragraph is not broken again");
}

#[test]
fn an_absolute_box_has_its_static_position_in_the_lines() {
    let mut taffy: TaffyTree<()> = TaffyTree::new();
    let text = taffy.new_leaf(inline()).unwrap();
    let absolute = |right: Option<f32>| Style {
        position: Position::Absolute,
        size: Size { width: length(4.0), height: length(6.0) },
        inset: Rect { right: right.map_or(auto(), length), ..Rect::auto() },
        ..Default::default()
    };
    let at_text = taffy.new_leaf(absolute(None)).unwrap();
    let in_block = taffy.new_leaf(absolute(Some(0.0))).unwrap();
    let in_box = taffy.new_leaf(absolute(Some(0.0))).unwrap();
    let lines = taffy.new_with_children(inline(), &[text, at_text, in_block, in_box]).unwrap();
    let block = taffy
        .new_with_children(
            Style {
                display: Display::Block,
                size: Size { width: length(100.0), height: auto() },
                padding: Rect { left: length(7.0), right: length(0.0), top: length(9.0), bottom: length(0.0) },
                ..Default::default()
            },
            &[lines],
        )
        .unwrap();
    let area = OofPositioningArea { size: Size { width: 20.0, height: 10.0 }, offset: Point { x: 12.0, y: 0.0 } };
    let mut measurer =
        Lines { widths: vec![(text, 40.0)], contained: Some((in_box, area)), line_passes: 0, baselines: Vec::new() };
    compute(&mut taffy, block, &mut measurer);

    let at = |node: NodeId| taffy.layout(node).unwrap().location;
    assert_eq!(at(at_text), Point { x: 47.0, y: 9.0 }, "from the block, its containing block");
    assert_eq!(at(in_block), Point { x: 96.0, y: 9.0 });
    assert_eq!(at(in_box), Point { x: 28.0, y: 0.0 }, "from the lines, in the area of an inline box");
}
