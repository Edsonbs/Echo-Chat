//! GPU-accelerated animated Discord-style participant mosaic layout widget for Iced 0.13.
//!
//! Positions each participant tile via normalized `(x, y, width, height)` rectangles driven by
//! damped harmonic springs (`DampedSpring`), enabling smooth drop-ins from above when someone joins
//! and silky simultaneous shrinking/repositioning of every existing tile at 60/120/144+ Hz.

use iced::advanced::layout::{self, Layout};
use iced::advanced::overlay;
use iced::advanced::renderer::{self, Renderer as CoreRenderer};
use iced::advanced::widget::{self, Operation, Tree, Widget};
use iced::advanced::{Clipboard, Shell};
use iced::event::{self, Event};
use iced::mouse;
use iced::{Element, Length, Point, Rectangle, Size, Vector};

/// Computes balanced Discord-style normalized `(x, y, width, height)` grid slots in `0.0..=1.0`
/// for `count` participants given the container's `aspect_ratio` (`width / height`).
///
/// - `1` participant fills 100% of the stage.
/// - `2` participants sit side-by-side (`2x1`), or stacked (`1x2`) on narrow portrait panes.
/// - `3` participants place 2 on the top row and 1 centered on the bottom row (`w = 0.5`).
/// - `N` participants compute optimal `(cols, rows)` and automatically center any incomplete last row.
#[must_use]
pub fn compute_mosaic_grid_slots(count: usize, aspect_ratio: f32) -> Vec<Rectangle> {
    if count == 0 {
        return Vec::new();
    }
    if count == 1 {
        return vec![Rectangle {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        }];
    }

    let safe_aspect = aspect_ratio.clamp(0.45, 3.2);
    let (cols, rows) = if count == 2 {
        if safe_aspect < 0.85 {
            (1_usize, 2_usize)
        } else {
            (2, 1)
        }
    } else if count == 3 {
        if safe_aspect >= 2.2 {
            (3, 1)
        } else {
            (2, 2)
        }
    } else if count == 4 {
        (2, 2)
    } else {
        #[allow(clippy::cast_precision_loss)]
        let n_f = count as f32;
        // Aim for comfortable ~1.35:1 tile aspect ratio across ultrawide, 16:9, and half-split 3D views
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let c = ((n_f * safe_aspect / 1.35).sqrt().ceil() as usize).clamp(1, count);
        let r = count.div_ceil(c);
        (c, r)
    };

    #[allow(clippy::cast_precision_loss)]
    let cell_w = 1.0 / cols as f32;
    #[allow(clippy::cast_precision_loss)]
    let cell_h = 1.0 / rows as f32;

    let mut slots = Vec::with_capacity(count);
    for idx in 0..count {
        let row = idx / cols;
        let col = idx % cols;
        let items_in_row = if row == rows - 1 {
            let rem = count - row * cols;
            if rem == 0 { cols } else { rem }
        } else {
            cols
        };
        #[allow(clippy::cast_precision_loss)]
        let row_offset_x = if items_in_row < cols {
            (cols - items_in_row) as f32 * cell_w * 0.5
        } else {
            0.0
        };
        #[allow(clippy::cast_precision_loss)]
        let x = row_offset_x + col as f32 * cell_w;
        #[allow(clippy::cast_precision_loss)]
        let y = row as f32 * cell_h;

        slots.push(Rectangle {
            x,
            y,
            width: cell_w,
            height: cell_h,
        });
    }
    slots
}

/// Custom Iced 0.13 container placing each child element at its spring-interpolated normalized
/// rectangle within the mosaic stage, clipped strictly to the stage bounds.
#[allow(missing_debug_implementations)]
pub struct AnimatedMosaicLayout<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer> {
    rects: Vec<Rectangle>,
    children: Vec<Element<'a, Message, Theme, Renderer>>,
    gap_px: f32,
}

impl<'a, Message, Theme, Renderer> AnimatedMosaicLayout<'a, Message, Theme, Renderer> {
    /// Creates an animated mosaic container from `(normalized_rect, child_element)` pairs.
    #[must_use]
    pub fn new(
        items: Vec<(Rectangle, Element<'a, Message, Theme, Renderer>)>,
        gap_px: f32,
    ) -> Self {
        let mut rects = Vec::with_capacity(items.len());
        let mut children = Vec::with_capacity(items.len());
        for (rect, elem) in items {
            rects.push(rect);
            children.push(elem);
        }
        Self {
            rects,
            children,
            gap_px: gap_px.max(0.0),
        }
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for AnimatedMosaicLayout<'_, Message, Theme, Renderer>
where
    Renderer: CoreRenderer,
{
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn tag(&self) -> widget::tree::Tag {
        widget::tree::Tag::stateless()
    }

    fn state(&self) -> widget::tree::State {
        widget::tree::State::None
    }

    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&self.children);
    }

    fn layout(
        &self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let filled = limits.width(Length::Fill).height(Length::Fill);
        let stage = filled.resolve(Length::Fill, Length::Fill, Size::new(640.0, 400.0));
        let gap = self.gap_px;
        let half_gap = gap * 0.5;

        let mut child_nodes = Vec::with_capacity(self.children.len());
        for ((child, norm), child_tree) in self
            .children
            .iter()
            .zip(self.rects.iter())
            .zip(tree.children.iter_mut())
        {
            let px_w = (norm.width * stage.width - gap).max(48.0);
            let px_h = (norm.height * stage.height - gap).max(48.0);
            let px_x = norm.x * stage.width + half_gap;
            let px_y = norm.y * stage.height + half_gap;

            let child_limits = layout::Limits::new(Size::new(px_w, px_h), Size::new(px_w, px_h));
            let node = child
                .as_widget()
                .layout(child_tree, renderer, &child_limits)
                .move_to(Point::new(px_x, px_y));
            child_nodes.push(node);
        }

        layout::Node::with_children(stage, child_nodes)
    }

    fn operate(
        &self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        for ((child, child_tree), child_layout) in self
            .children
            .iter()
            .zip(tree.children.iter_mut())
            .zip(layout.children())
        {
            child
                .as_widget()
                .operate(child_tree, child_layout, renderer, operation);
        }
    }

    fn on_event(
        &mut self,
        tree: &mut Tree,
        event: Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) -> event::Status {
        let mut status = event::Status::Ignored;
        for ((child, child_tree), child_layout) in self
            .children
            .iter_mut()
            .zip(tree.children.iter_mut())
            .zip(layout.children())
        {
            let child_status = child.as_widget_mut().on_event(
                child_tree,
                event.clone(),
                child_layout,
                cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            );
            if child_status == event::Status::Captured {
                status = event::Status::Captured;
            }
        }
        status
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        for ((child, child_tree), child_layout) in self
            .children
            .iter()
            .zip(tree.children.iter())
            .zip(layout.children())
        {
            let interaction = child.as_widget().mouse_interaction(
                child_tree,
                child_layout,
                cursor,
                viewport,
                renderer,
            );
            if interaction != mouse::Interaction::None {
                return interaction;
            }
        }
        mouse::Interaction::None
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let Some(clip_rect) = bounds.intersection(viewport) else {
            return;
        };
        if clip_rect.width < 1.0 || clip_rect.height < 1.0 {
            return;
        }
        renderer.with_layer(clip_rect, |renderer| {
            for ((child, child_tree), child_layout) in self
                .children
                .iter()
                .zip(tree.children.iter())
                .zip(layout.children())
            {
                // Clip every individual tile strictly to its own animated bounds so zoomed
                // cover previews (e.g. 16:9 blurred screen shares in narrower tiles) can NEVER
                // bleed outside their tile rectangle over other participants!
                let Some(tile_clip) = child_layout.bounds().intersection(&clip_rect) else {
                    continue;
                };
                if tile_clip.width < 1.0 || tile_clip.height < 1.0 {
                    continue;
                }
                renderer.with_layer(tile_clip, |renderer| {
                    child.as_widget().draw(
                        child_tree,
                        renderer,
                        theme,
                        style,
                        child_layout,
                        cursor,
                        &tile_clip,
                    );
                });
            }
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        overlay::from_children(
            &mut self.children,
            tree,
            layout,
            renderer,
            translation,
        )
    }
}

impl<'a, Message, Theme, Renderer> From<AnimatedMosaicLayout<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a,
    Theme: 'a,
    Renderer: CoreRenderer + 'a,
{
    fn from(widget: AnimatedMosaicLayout<'a, Message, Theme, Renderer>) -> Self {
        Self::new(widget)
    }
}
