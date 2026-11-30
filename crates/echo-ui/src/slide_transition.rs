//! GPU-accelerated directional slide transition container (`SlideTransition`) for Iced 0.13.
//!
//! Renders a frozen high-DPI snapshot of the outgoing view sliding smoothly out of bounds while
//! simultaneously translating the live incoming widget tree into place, strictly clipped via
//! `Renderer::with_layer(bounds)` at native 60/120/144+ Hz refresh rates.
//!
//! Because the live child ALWAYS stays at `tree.children[0]`, Iced's `Tree::diff` NEVER resets
//! internal `Scrollable` offsets or `TextInput` focus when transitions start or finish.

use iced::advanced::image::{Image as CoreImage, Renderer as ImageRenderer};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Renderer as CoreRenderer};
use iced::advanced::widget::{self, Operation, Tree, Widget};
use iced::advanced::{Clipboard, Shell};
use iced::event::{self, Event};
use iced::mouse;
use iced::overlay;
use iced::widget::image as iced_image;
use iced::{Element, Length, Rectangle, Size, Vector};

/// Axis along which [`SlideTransition`] animates outgoing and incoming views.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlideAxis {
    /// Horizontal slide (top navigation tabs: right-to-left when `direction > 0`, left-to-right when `< 0`).
    Horizontal,
    /// Vertical slide (chat list switches: upward when `direction > 0`, downward when `< 0`).
    Vertical,
}

/// Smooth GPU-clipped directional slide transition wrapper around a single live `Element`.
#[allow(missing_debug_implementations)]
pub struct SlideTransition<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
    outgoing_snapshot: Option<iced_image::Handle>,
    progress: f32,
    axis: SlideAxis,
    direction: f32,
}

impl<'a, Message, Theme, Renderer> SlideTransition<'a, Message, Theme, Renderer> {
    /// Wraps `content` in a directional [`SlideTransition`].
    ///
    /// - `progress` in `0.0..=1.0` (`1.0` = settled with zero translation / zero layer overhead).
    /// - `direction`:
    ///   - Horizontal: `+1.0` slides right-to-left (navigating to a tab on the right),
    ///     `-1.0` slides left-to-right (navigating to a tab on the left).
    ///   - Vertical: `+1.0` slides upward (navigating to a chat lower in the list),
    ///     `-1.0` slides downward (navigating to a chat higher in the list).
    #[must_use]
    pub fn new(
        content: impl Into<Element<'a, Message, Theme, Renderer>>,
        outgoing_snapshot: Option<iced_image::Handle>,
        progress: f32,
        axis: SlideAxis,
        direction: f32,
    ) -> Self {
        Self {
            content: content.into(),
            outgoing_snapshot,
            progress: progress.clamp(0.0, 1.0),
            axis,
            direction,
        }
    }

    #[inline]
    fn is_animating(&self) -> bool {
        self.progress < 0.999 || self.outgoing_snapshot.is_some()
    }

    #[inline]
    fn offsets(&self, bounds: Rectangle) -> (Vector, Vector) {
        let t = self.progress.clamp(0.0, 1.0);
        let dir = if self.direction >= 0.0 { 1.0 } else { -1.0 };
        match self.axis {
            SlideAxis::Horizontal => {
                let w = bounds.width;
                let incoming_x = dir * (1.0 - t) * w;
                let outgoing_x = -dir * t * w;
                (Vector::new(incoming_x, 0.0), Vector::new(outgoing_x, 0.0))
            }
            SlideAxis::Vertical => {
                let h = bounds.height;
                let incoming_y = dir * (1.0 - t) * h;
                let outgoing_y = -dir * t * h;
                (Vector::new(0.0, incoming_y), Vector::new(0.0, outgoing_y))
            }
        }
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for SlideTransition<'_, Message, Theme, Renderer>
where
    Renderer: CoreRenderer + ImageRenderer<Handle = iced_image::Handle>,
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
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn layout(
        &self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let filled = limits.width(Length::Fill).height(Length::Fill);
        let child_node = self
            .content
            .as_widget()
            .layout(&mut tree.children[0], renderer, &filled);
        let size = filled.resolve(Length::Fill, Length::Fill, child_node.size());
        layout::Node::with_children(size, vec![child_node])
    }

    fn operate(
        &self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(child_layout) = layout.children().next() {
            self.content
                .as_widget()
                .operate(&mut tree.children[0], child_layout, renderer, operation);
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
        let Some(child_layout) = layout.children().next() else {
            return event::Status::Ignored;
        };
        self.content.as_widget_mut().on_event(
            &mut tree.children[0],
            event,
            child_layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        )
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let Some(child_layout) = layout.children().next() else {
            return mouse::Interaction::None;
        };
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            child_layout,
            cursor,
            viewport,
            renderer,
        )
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
        let Some(child_layout) = layout.children().next() else {
            return;
        };
        let bounds = layout.bounds();

        if !self.is_animating() {
            self.content.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                child_layout,
                cursor,
                viewport,
            );
            return;
        }

        let (in_vec, out_vec) = self.offsets(bounds);

        // Layer 1 (strictly separate from incoming content!):
        // In `iced_wgpu`, quads render before images within a single layer. Keeping the outgoing
        // snapshot in its own clipped layer guarantees incoming quads (e.g. `#121215` island fill)
        // render cleanly ON TOP of the outgoing snapshot instead of behind it.
        if let Some(ref handle) = self.outgoing_snapshot {
            let out_bounds = Rectangle {
                x: bounds.x + out_vec.x,
                y: bounds.y + out_vec.y,
                width: bounds.width,
                height: bounds.height,
            };
            if let Some(out_clip) = bounds.intersection(&out_bounds) {
                if out_clip.width >= 1.0 && out_clip.height >= 1.0 {
                    renderer.with_layer(out_clip, |renderer| {
                        renderer.draw_image(CoreImage::new(handle.clone()), out_bounds);
                    });
                }
            }
        }

        // Layer 2 (strictly clipped to the visible incoming portion inside `bounds`!):
        // Pass `visible_in_child_space` as `viewport` so nested `Scrollable` widgets compute
        // `visible_bounds = scroll_bounds.intersection(viewport)` strictly inside the entered slice.
        // When `iced_graphics::Stack::push_clip` transforms `visible_bounds` by `in_vec`, the
        // resulting GPU scissor rect stays 100% inside `bounds` (zero bleed over sidebar or pills!).
        let shifted_back = Rectangle {
            x: bounds.x - in_vec.x,
            y: bounds.y - in_vec.y,
            width: bounds.width,
            height: bounds.height,
        };
        if let Some(visible_in_child_space) = bounds.intersection(&shifted_back) {
            if visible_in_child_space.width >= 1.0 && visible_in_child_space.height >= 1.0 {
                let incoming_clip = Rectangle {
                    x: visible_in_child_space.x + in_vec.x,
                    y: visible_in_child_space.y + in_vec.y,
                    width: visible_in_child_space.width,
                    height: visible_in_child_space.height,
                };
                renderer.with_layer(incoming_clip, |renderer| {
                    renderer.with_translation(in_vec, |renderer| {
                        self.content.as_widget().draw(
                            &tree.children[0],
                            renderer,
                            theme,
                            style,
                            child_layout,
                            cursor,
                            &visible_in_child_space,
                        );
                    });
                });
            }
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        let child_layout = layout.children().next()?;
        let extra = if self.is_animating() {
            self.offsets(layout.bounds()).0
        } else {
            Vector::ZERO
        };
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            child_layout,
            renderer,
            translation + extra,
        )
    }
}

impl<'a, Message, Theme, Renderer> From<SlideTransition<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a,
    Theme: 'a,
    Renderer: CoreRenderer + ImageRenderer<Handle = iced_image::Handle> + 'a,
{
    fn from(widget: SlideTransition<'a, Message, Theme, Renderer>) -> Self {
        Self::new(widget)
    }
}

/// Convenience constructor wrapping any `Element` in a GPU-clipped [`SlideTransition`].
#[must_use]
pub fn slide_transition<'a, Message: 'a>(
    content: impl Into<Element<'a, Message>>,
    outgoing_snapshot: Option<iced_image::Handle>,
    progress: f32,
    axis: SlideAxis,
    direction: f32,
) -> Element<'a, Message> {
    SlideTransition::new(content, outgoing_snapshot, progress, axis, direction).into()
}
