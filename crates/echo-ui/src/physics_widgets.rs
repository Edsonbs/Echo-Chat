//! Zero-overhead GPU physics containers for Echo Chat (`iced 0.13`):
//!
//! 1. [`PhysicsTransform`]: applies sub-pixel GPU translation and centered uniform scaling
//!    without disturbing layout geometry (used for curved send-message arrival bounce and
//!    smooth reply-banner slide-in).
//! 2. [`TopNavCallDock`]: orchestrates the floating top navigation pill gliding elastically to
//!    the left with a soft mini-bounce while the active-call pill drops down from the top with
//!    gravitational bounce — and bouncing cleanly back into center when the call pill leaves.
//! 3. [`MorphPopover`]: shared-element hero-morph popover that measures the exact intrinsic
//!    pixel height of its content inside `Widget::layout()` (zero height estimation, zero blank
//!    bottom space during opening, zero snap on settle) for both Call dock dropdowns and the
//!    Chat Emoji Picker.

use iced::advanced::layout::{self, Layout};
use iced::advanced::overlay;
use iced::advanced::renderer::{self, Renderer as CoreRenderer};
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::widget::Operation;
use iced::advanced::{Clipboard, Shell, Widget};
use iced::border::Border;
use iced::event::{self, Event};
use iced::mouse;
use iced::{
    Background, Color, Element, Length, Point, Rectangle, Shadow, Size, Transformation, Vector,
};

/// Lightweight GPU translation + centered scale wrapper with accurate hit-test translation.
#[allow(missing_debug_implementations)]
pub struct PhysicsTransform<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
    offset: Vector,
    scale: f32,
}

impl<'a, Message, Theme, Renderer> PhysicsTransform<'a, Message, Theme, Renderer> {
    /// Wraps `content` with a GPU `offset` (in logical px) and uniform centered `scale`.
    #[must_use]
    pub fn new(
        content: impl Into<Element<'a, Message, Theme, Renderer>>,
        offset: Vector,
        scale: f32,
    ) -> Self {
        Self {
            content: content.into(),
            offset,
            scale: scale.clamp(0.5, 1.5),
        }
    }

    #[inline]
    fn is_identity(&self) -> bool {
        self.offset.x.abs() < 0.05
            && self.offset.y.abs() < 0.05
            && (self.scale - 1.0).abs() < 0.000_5
    }

    #[inline]
    fn adjust_cursor(&self, cursor: mouse::Cursor) -> mouse::Cursor {
        if self.offset.x.abs() < 0.05 && self.offset.y.abs() < 0.05 {
            return cursor;
        }
        match cursor {
            mouse::Cursor::Available(p) => {
                mouse::Cursor::Available(Point::new(p.x - self.offset.x, p.y - self.offset.y))
            }
            mouse::Cursor::Unavailable => mouse::Cursor::Unavailable,
        }
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for PhysicsTransform<'_, Message, Theme, Renderer>
where
    Renderer: CoreRenderer,
{
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn state(&self) -> tree::State {
        tree::State::None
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
        let child = self
            .content
            .as_widget()
            .layout(&mut tree.children[0], renderer, limits);
        layout::Node::with_children(child.size(), vec![child])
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
        let adj = self.adjust_cursor(cursor);
        self.content.as_widget_mut().on_event(
            &mut tree.children[0],
            event,
            child_layout,
            adj,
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
            self.adjust_cursor(cursor),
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
        if self.is_identity() {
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
        let bounds = layout.bounds();
        let adj_cursor = self.adjust_cursor(cursor);
        let xform = if (self.scale - 1.0).abs() > 0.000_5 {
            let cx = bounds.x + bounds.width * 0.5;
            let cy = bounds.y + bounds.height * 0.5;
            Transformation::translate(self.offset.x + cx, self.offset.y + cy)
                * Transformation::scale(self.scale)
                * Transformation::translate(-cx, -cy)
        } else {
            Transformation::translate(self.offset.x, self.offset.y)
        };
        renderer.with_transformation(xform, |renderer| {
            self.content.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                child_layout,
                adj_cursor,
                viewport,
            );
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        let child_layout = layout.children().next()?;
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            child_layout,
            renderer,
            translation + self.offset,
        )
    }
}

impl<'a, Message, Theme, Renderer> From<PhysicsTransform<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a,
    Theme: 'a,
    Renderer: CoreRenderer + 'a,
{
    fn from(w: PhysicsTransform<'a, Message, Theme, Renderer>) -> Self {
        Self::new(w)
    }
}

/// Convenience helper wrapping `content` in a GPU [`PhysicsTransform`].
#[must_use]
pub fn physics_transform<'a, Message: 'a>(
    content: impl Into<Element<'a, Message>>,
    offset: Vector,
    scale: f32,
) -> Element<'a, Message> {
    PhysicsTransform::new(content, offset, scale).into()
}

/// Zero-paint layout proxy that reserves the exact laid-out footprint of `content` and
/// forwards `operate()` (so `container::visible_bounds` measures the exact destination pixel rect)
/// while skipping `draw()` so an unclipped overlay can glide seamlessly into its exact slot.
#[allow(missing_debug_implementations)]
pub struct HiddenLayoutProxy<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
}

impl<'a, Message, Theme, Renderer> HiddenLayoutProxy<'a, Message, Theme, Renderer> {
    /// Wraps `content` invisibly while preserving its layout size and widget operations.
    #[must_use]
    pub fn new(content: impl Into<Element<'a, Message, Theme, Renderer>>) -> Self {
        Self {
            content: content.into(),
        }
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for HiddenLayoutProxy<'_, Message, Theme, Renderer>
where
    Renderer: CoreRenderer,
{
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn state(&self) -> tree::State {
        tree::State::None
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
        let child = self
            .content
            .as_widget()
            .layout(&mut tree.children[0], renderer, limits);
        layout::Node::with_children(child.size(), vec![child])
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

    fn draw(
        &self,
        _tree: &Tree,
        _renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        // Intentionally silent: the flying overlay renders this element unclipped until landing.
    }
}

impl<'a, Message, Theme, Renderer> From<HiddenLayoutProxy<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a,
    Theme: 'a,
    Renderer: CoreRenderer + 'a,
{
    fn from(w: HiddenLayoutProxy<'a, Message, Theme, Renderer>) -> Self {
        Self::new(w)
    }
}

/// Wraps `content` in a [`HiddenLayoutProxy`] (reserves layout & bounds, skips painting).
#[must_use]
pub fn hidden_layout_proxy<'a, Message: 'a>(
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    HiddenLayoutProxy::new(content).into()
}

/// Animated top-floating dock combining the primary navigation pill and the optional active-call
/// pill with coordinated gravitational drop + elastic sideways mini-bounce!
#[allow(missing_debug_implementations)]
pub struct TopNavCallDock<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer> {
    children: Vec<Element<'a, Message, Theme, Renderer>>,
    has_call_pill: bool,
    shift_t: f32,
    drop_t: f32,
    gap: f32,
}

impl<'a, Message, Theme, Renderer> TopNavCallDock<'a, Message, Theme, Renderer> {
    /// Builds the top dock with `nav_pill` and optional `call_pill`.
    ///
    /// - `shift_t`: elastic spring (`0.0` = nav centered, `1.0` = shifted left to share center,
    ///   values `> 1.0` create a subtle playful overshoot bounce).
    /// - `drop_t`: gravitational spring (`0.0` = above top edge, `1.0` = landed beside nav pill,
    ///   values `> 1.0` create a playful downward gravity bounce before settling at `0.0`).
    #[must_use]
    pub fn new(
        nav_pill: impl Into<Element<'a, Message, Theme, Renderer>>,
        call_pill: Option<Element<'a, Message, Theme, Renderer>>,
        shift_t: f32,
        drop_t: f32,
    ) -> Self {
        let mut children = Vec::with_capacity(2);
        children.push(nav_pill.into());
        let has_call_pill = if let Some(cp) = call_pill {
            children.push(cp);
            true
        } else {
            false
        };
        Self {
            children,
            has_call_pill,
            shift_t,
            drop_t,
            gap: 10.0,
        }
    }

    fn call_pill_visual_offset_and_scale(&self) -> (Vector, f32) {
        let y = -76.0 * (1.0 - self.drop_t);
        // Subtle squash/stretch scale landing feel as the pill drops in
        let scale = (0.88 + 0.12 * self.drop_t.clamp(0.0, 1.06)).clamp(0.84, 1.03);
        (Vector::new(0.0, y), scale)
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for TopNavCallDock<'_, Message, Theme, Renderer>
where
    Renderer: CoreRenderer,
{
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn state(&self) -> tree::State {
        tree::State::None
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
        let max_size = limits.max();
        let avail_w = max_size.width;
        let loose = layout::Limits::new(Size::ZERO, Size::new(avail_w, max_size.height));

        let mut nav_node = self.children[0]
            .as_widget()
            .layout(&mut tree.children[0], renderer, &loose);
        let nav_sz = nav_node.size();

        if !self.has_call_pill || self.children.len() < 2 {
            let nav_x = ((avail_w - nav_sz.width) * 0.5).max(0.0);
            nav_node = nav_node.move_to(Point::new(nav_x, 0.0));
            return layout::Node::with_children(Size::new(avail_w, nav_sz.height), vec![nav_node]);
        }

        let mut call_node = self.children[1]
            .as_widget()
            .layout(&mut tree.children[1], renderer, &loose);
        let call_sz = call_node.size();
        let pair_w = nav_sz.width + self.gap + call_sz.width;

        if pair_w <= avail_w - 12.0 {
            // Side-by-side desktop/tablet layout: nav pill shifts smoothly left with bounce to make room!
            let nav_center_x = ((avail_w - nav_sz.width) * 0.5).max(0.0);
            let nav_target_x = ((avail_w - pair_w) * 0.5).max(0.0);
            let nav_x = nav_center_x + (nav_target_x - nav_center_x) * self.shift_t;
            let row_h = nav_sz.height.max(call_sz.height);
            let nav_y = (row_h - nav_sz.height) * 0.5;
            let call_x = nav_target_x + nav_sz.width + self.gap;
            let call_y = (row_h - call_sz.height) * 0.5;

            nav_node = nav_node.move_to(Point::new(nav_x, nav_y));
            call_node = call_node.move_to(Point::new(call_x, call_y));
            layout::Node::with_children(Size::new(avail_w, row_h), vec![nav_node, call_node])
        } else {
            // Narrow mobile-like viewport: stack call pill gracefully below nav pill with animated height!
            let nav_x = ((avail_w - nav_sz.width) * 0.5).max(0.0);
            let call_x = ((avail_w - call_sz.width) * 0.5).max(0.0);
            let reveal = self.shift_t.clamp(0.0, 1.0);
            let extra_h = (call_sz.height + 6.0) * reveal;
            nav_node = nav_node.move_to(Point::new(nav_x, 0.0));
            call_node = call_node.move_to(Point::new(call_x, nav_sz.height + 6.0));
            layout::Node::with_children(
                Size::new(avail_w, nav_sz.height + extra_h),
                vec![nav_node, call_node],
            )
        }
    }

    fn operate(
        &self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        for ((child, state), child_layout) in self
            .children
            .iter()
            .zip(&mut tree.children)
            .zip(layout.children())
        {
            child.as_widget().operate(state, child_layout, renderer, operation);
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
        let (call_off, _) = self.call_pill_visual_offset_and_scale();
        for (idx, ((child, state), child_layout)) in self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .zip(layout.children())
            .enumerate()
        {
            if idx == 1 && self.drop_t <= 0.02 {
                continue;
            }
            let adj_cursor = if idx == 1 {
                match cursor {
                    mouse::Cursor::Available(p) => {
                        mouse::Cursor::Available(Point::new(p.x - call_off.x, p.y - call_off.y))
                    }
                    mouse::Cursor::Unavailable => mouse::Cursor::Unavailable,
                }
            } else {
                cursor
            };
            if let event::Status::Captured = child.as_widget_mut().on_event(
                state,
                event.clone(),
                child_layout,
                adj_cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            ) {
                return event::Status::Captured;
            }
        }
        event::Status::Ignored
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let (call_off, _) = self.call_pill_visual_offset_and_scale();
        for (idx, ((child, state), child_layout)) in self
            .children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .enumerate()
        {
            if idx == 1 && self.drop_t <= 0.02 {
                continue;
            }
            let adj_cursor = if idx == 1 {
                match cursor {
                    mouse::Cursor::Available(p) => {
                        mouse::Cursor::Available(Point::new(p.x - call_off.x, p.y - call_off.y))
                    }
                    mouse::Cursor::Unavailable => mouse::Cursor::Unavailable,
                }
            } else {
                cursor
            };
            let inter = child
                .as_widget()
                .mouse_interaction(state, child_layout, adj_cursor, viewport, renderer);
            if inter != mouse::Interaction::None {
                return inter;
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
        let mut layouts = layout.children();
        let Some(nav_layout) = layouts.next() else {
            return;
        };

        // Draw dropping call pill only while visible (`drop_t > 0.02`) so when it exits off the
        // top edge, `nav_pill` can complete its full elastic return mini-bounce past center cleanly!
        if self.has_call_pill && self.children.len() >= 2 && self.drop_t > 0.02 {
            if let Some(call_layout) = layouts.next() {
                let (call_off, scale) = self.call_pill_visual_offset_and_scale();
                let b = call_layout.bounds();
                let cx = b.x + b.width * 0.5;
                let cy = b.y + b.height * 0.5;
                let adj_cursor = match cursor {
                    mouse::Cursor::Available(p) => {
                        mouse::Cursor::Available(Point::new(p.x - call_off.x, p.y - call_off.y))
                    }
                    mouse::Cursor::Unavailable => mouse::Cursor::Unavailable,
                };
                if call_off.y.abs() > 0.05 || (scale - 1.0).abs() > 0.001 {
                    let xform = Transformation::translate(call_off.x + cx, call_off.y + cy)
                        * Transformation::scale(scale)
                        * Transformation::translate(-cx, -cy);
                    renderer.with_transformation(xform, |renderer| {
                        self.children[1].as_widget().draw(
                            &tree.children[1],
                            renderer,
                            theme,
                            style,
                            call_layout,
                            adj_cursor,
                            viewport,
                        );
                    });
                } else {
                    self.children[1].as_widget().draw(
                        &tree.children[1],
                        renderer,
                        theme,
                        style,
                        call_layout,
                        adj_cursor,
                        viewport,
                    );
                }
            }
        }

        self.children[0].as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            nav_layout,
            cursor,
            viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        let (call_off, _) = self.call_pill_visual_offset_and_scale();
        let mut children_overlays = Vec::new();
        for (idx, ((child, state), child_layout)) in self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .zip(layout.children())
            .enumerate()
        {
            if idx == 1 && self.drop_t <= 0.02 {
                continue;
            }
            let t = if idx == 1 {
                translation + call_off
            } else {
                translation
            };
            if let Some(ov) = child.as_widget_mut().overlay(state, child_layout, renderer, t) {
                children_overlays.push(ov);
            }
        }
        if children_overlays.is_empty() {
            None
        } else {
            Some(overlay::Group::with_children(children_overlays).overlay())
        }
    }
}

impl<'a, Message, Theme, Renderer> From<TopNavCallDock<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a,
    Theme: 'a,
    Renderer: CoreRenderer + 'a,
{
    fn from(dock: TopNavCallDock<'a, Message, Theme, Renderer>) -> Self {
        Self::new(dock)
    }
}

/// Positioning strategy for [`MorphPopover`] relative to its trigger bounds (`origin`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MorphPopoverAlign {
    /// Center the expanded popover horizontally above the trigger button (call dock dropdowns).
    CenterAbove,
    /// Align the expanded popover's left edge with the trigger button's left edge (chat emoji picker).
    LeftAbove,
    /// Anchor the popover immediately to the right of `origin` (right-clicked sidebar chat card).
    RightOfOrigin,
    /// Anchor the popover directly beside `origin` (right-clicked message / user / image),
    /// opening rightward on the left half of the window and leftward on the right half.
    BesideOrigin,
}

/// Shared-element hero-morph popover overlay that measures the **exact** intrinsic pixel height of
/// `popover` directly inside `Widget::layout()` — eliminating height guesswork, blank bottom space
/// during opening animations, and layout snaps when the spring settles.
#[allow(missing_debug_implementations)]
pub struct MorphPopover<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer> {
    children: [Element<'a, Message, Theme, Renderer>; 2],
    origin: Rectangle,
    target_w: f32,
    max_h: f32,
    gap: f32,
    raw_t: f32,
    bg_color: Color,
    border_color: Color,
    start_radius: f32,
    end_radius: f32,
    shadow_alpha: f32,
    align: MorphPopoverAlign,
    on_dismiss: Message,
}

impl<'a, Message, Theme, Renderer> MorphPopover<'a, Message, Theme, Renderer> {
    /// Constructs a [`MorphPopover`] transitioning smoothly between `replica` (trigger button look)
    /// and `popover` (natural-height expanded menu content).
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        replica: impl Into<Element<'a, Message, Theme, Renderer>>,
        popover: impl Into<Element<'a, Message, Theme, Renderer>>,
        origin: Rectangle,
        target_w: f32,
        max_h: f32,
        gap: f32,
        raw_t: f32,
        bg_color: Color,
        border_color: Color,
        start_radius: f32,
        end_radius: f32,
        shadow_alpha: f32,
        align: MorphPopoverAlign,
        on_dismiss: Message,
    ) -> Self {
        Self {
            children: [replica.into(), popover.into()],
            origin,
            target_w,
            max_h,
            gap,
            raw_t,
            bg_color,
            border_color,
            start_radius,
            end_radius,
            shadow_alpha,
            align,
            on_dismiss,
        }
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for MorphPopover<'_, Message, Theme, Renderer>
where
    Message: Clone,
    Renderer: CoreRenderer,
{
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn state(&self) -> tree::State {
        tree::State::None
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.children[0]), Tree::new(&self.children[1])]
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
        let max_sz = limits.max();
        let win_w = max_sz.width.max(320.0);
        let win_h = max_sz.height.max(320.0);
        let eff_w = self.target_w.min((win_w - 28.0).max(180.0));
        let eff_max_h = self.max_h.min((win_h - 32.0).max(120.0));

        // 1. Measure exact real intrinsic height of the expanded popover content!
        let pop_limits = layout::Limits::new(
            Size::new(eff_w, 0.0),
            Size::new(eff_w, eff_max_h),
        );
        let mut popover_node = self.children[1].as_widget().layout(
            &mut tree.children[1],
            renderer,
            &pop_limits,
        );
        let real_target_h = popover_node.size().height.clamp(40.0, eff_max_h);

        // 2. Compute exact target origin according to anchoring strategy.
        let (target_x, target_y, is_sideways) = match self.align {
            MorphPopoverAlign::CenterAbove => {
                let tx = (self.origin.x + self.origin.width * 0.5 - eff_w * 0.5)
                    .clamp(14.0, (win_w - eff_w - 14.0).max(14.0));
                let ty = (self.origin.y - real_target_h - self.gap)
                    .clamp(14.0, (win_h - real_target_h - 14.0).max(14.0));
                (tx, ty, false)
            }
            MorphPopoverAlign::LeftAbove => {
                let tx = self
                    .origin
                    .x
                    .clamp(14.0, (win_w - eff_w - 14.0).max(14.0));
                let ty = (self.origin.y - real_target_h - self.gap)
                    .clamp(14.0, (win_h - real_target_h - 14.0).max(14.0));
                (tx, ty, false)
            }
            MorphPopoverAlign::RightOfOrigin => {
                let right_x = self.origin.x + self.origin.width + self.gap;
                let tx = if right_x + eff_w + 14.0 <= win_w {
                    right_x
                } else {
                    (self.origin.x - eff_w - self.gap)
                        .clamp(14.0, (win_w - eff_w - 14.0).max(14.0))
                };
                let ty = (self.origin.y - 6.0)
                    .clamp(14.0, (win_h - real_target_h - 14.0).max(14.0));
                (tx, ty, true)
            }
            MorphPopoverAlign::BesideOrigin => {
                let right_x = self.origin.x + self.origin.width + self.gap;
                let left_x = self.origin.x - eff_w - self.gap;
                let origin_center = self.origin.x + self.origin.width * 0.5;
                let tx = if origin_center > win_w * 0.52 && left_x >= 14.0 {
                    left_x
                } else if right_x + eff_w + 14.0 <= win_w {
                    right_x
                } else if left_x >= 14.0 {
                    left_x
                } else {
                    (win_w - eff_w - 14.0).max(14.0)
                };
                let ty = (self.origin.y - 8.0)
                    .clamp(14.0, (win_h - real_target_h - 14.0).max(14.0));
                (tx, ty, true)
            }
        };

        // 3. Interpolate card geometry smoothly from trigger bounds -> exact popover rect!
        let t = self.raw_t.clamp(0.0, 1.0);
        let orig_w = self.origin.width.max(24.0);
        let orig_h = self.origin.height.max(24.0);
        let (start_x, start_y, start_w, start_h) = if is_sideways {
            // Sideways context menu emerges crisply from the adjacent edge of the clicked card/message!
            let anchor_x = if target_x >= self.origin.x + self.origin.width * 0.5 {
                (self.origin.x + self.origin.width).min(target_x)
            } else {
                (self.origin.x - 42.0).max(14.0)
            };
            let anchor_y = (self.origin.y + (orig_h * 0.5).min(24.0) - 18.0)
                .clamp(14.0, (win_h - 48.0).max(14.0));
            (anchor_x, anchor_y, 44.0_f32, 34.0_f32)
        } else {
            (self.origin.x, self.origin.y, orig_w, orig_h)
        };
        let cur_x = if is_sideways {
            (start_x + (target_x - start_x) * self.raw_t).clamp(8.0, (win_w - 24.0).max(8.0))
        } else {
            start_x + (target_x - start_x) * t
        };
        let cur_y = if is_sideways {
            (start_y + (target_y - start_y) * t).max(10.0)
        } else {
            (start_y + (target_y - start_y) * self.raw_t).max(10.0)
        };
        let cur_w = (start_w + (eff_w - start_w) * t).max(1.0);
        let cur_h = (start_h + (real_target_h - start_h) * t).max(1.0);

        // Store `cur_rect` cleanly in `replica_node` bounds so draw/events share the exact frame!
        let rep_limits = layout::Limits::new(Size::new(cur_w, cur_h), Size::new(cur_w, cur_h));
        let replica_node = self.children[0]
            .as_widget()
            .layout(&mut tree.children[0], renderer, &rep_limits)
            .move_to(Point::new(cur_x, cur_y));

        popover_node = popover_node.move_to(Point::new(cur_x, cur_y));

        layout::Node::with_children(max_sz, vec![replica_node, popover_node])
    }

    fn operate(
        &self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(pop_layout) = layout.children().nth(1) {
            self.children[1].as_widget().operate(
                &mut tree.children[1],
                pop_layout,
                renderer,
                operation,
            );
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
        _viewport: &Rectangle,
    ) -> event::Status {
        let mut layouts = layout.children();
        let Some(rep_layout) = layouts.next() else {
            return event::Status::Ignored;
        };
        let Some(pop_layout) = layouts.next() else {
            return event::Status::Ignored;
        };
        let cur_rect = rep_layout.bounds();
        let inside_card = cursor.is_over(cur_rect);

        if matches!(
            event,
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
        ) && !inside_card
        {
            shell.publish(self.on_dismiss.clone());
            return event::Status::Captured;
        }

        if self.raw_t >= 0.20 {
            let child_cursor = if inside_card {
                cursor
            } else {
                mouse::Cursor::Unavailable
            };
            let status = self.children[1].as_widget_mut().on_event(
                &mut tree.children[1],
                event.clone(),
                pop_layout,
                child_cursor,
                renderer,
                clipboard,
                shell,
                &cur_rect,
            );
            if status == event::Status::Captured {
                return event::Status::Captured;
            }
        }

        // Prevent clicks or scroll events inside the popover card from leaking behind the overlay
        if inside_card
            && matches!(
                event,
                Event::Mouse(
                    mouse::Event::ButtonPressed(_)
                        | mouse::Event::ButtonReleased(_)
                        | mouse::Event::WheelScrolled { .. }
                )
            )
        {
            return event::Status::Captured;
        }

        event::Status::Ignored
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let mut layouts = layout.children();
        let Some(rep_layout) = layouts.next() else {
            return mouse::Interaction::None;
        };
        let Some(pop_layout) = layouts.next() else {
            return mouse::Interaction::None;
        };
        let cur_rect = rep_layout.bounds();
        if self.raw_t >= 0.20 && cursor.is_over(cur_rect) {
            self.children[1].as_widget().mouse_interaction(
                &tree.children[1],
                pop_layout,
                cursor,
                &cur_rect,
                renderer,
            )
        } else {
            mouse::Interaction::None
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let mut layouts = layout.children();
        let Some(rep_layout) = layouts.next() else {
            return;
        };
        let Some(pop_layout) = layouts.next() else {
            return;
        };
        let cur_rect = rep_layout.bounds();
        let t = self.raw_t.clamp(0.0, 1.0);
        let radius = self.start_radius + (self.end_radius - self.start_radius) * t;

        renderer.fill_quad(
            renderer::Quad {
                bounds: cur_rect,
                border: Border {
                    color: Color {
                        a: self.border_color.a * t.max(0.25),
                        ..self.border_color
                    },
                    width: 1.0,
                    radius: radius.into(),
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, self.shadow_alpha * t),
                    offset: Vector::new(0.0, 12.0 * t),
                    blur_radius: 28.0 * t,
                },
            },
            Background::Color(Color {
                a: self.bg_color.a * (0.25 + 0.75 * t).clamp(0.0, 1.0),
                ..self.bg_color
            }),
        );

        let clip_rect = Rectangle {
            x: cur_rect.x + 1.0,
            y: cur_rect.y + 1.0,
            width: (cur_rect.width - 2.0).max(1.0),
            height: (cur_rect.height - 2.0).max(1.0),
        };
        let child_cursor = if cursor.is_over(cur_rect) {
            cursor
        } else {
            mouse::Cursor::Unavailable
        };

        renderer.with_layer(clip_rect, |renderer| {
            if t < 0.20 {
                self.children[0].as_widget().draw(
                    &tree.children[0],
                    renderer,
                    theme,
                    style,
                    rep_layout,
                    child_cursor,
                    &clip_rect,
                );
            } else {
                self.children[1].as_widget().draw(
                    &tree.children[1],
                    renderer,
                    theme,
                    style,
                    pop_layout,
                    child_cursor,
                    &clip_rect,
                );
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
        if self.raw_t < 0.20 {
            return None;
        }
        let pop_layout = layout.children().nth(1)?;
        self.children[1].as_widget_mut().overlay(
            &mut tree.children[1],
            pop_layout,
            renderer,
            translation,
        )
    }
}

impl<'a, Message, Theme, Renderer> From<MorphPopover<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a + Clone,
    Theme: 'a,
    Renderer: CoreRenderer + 'a,
{
    fn from(pop: MorphPopover<'a, Message, Theme, Renderer>) -> Self {
        Self::new(pop)
    }
}

/// Anchoring position inside a viewport for [`EdgeSlideOverlay`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EdgeSlideAnchor {
    /// Compact banner anchored in the top-left corner, sliding smoothly from/to the top edge.
    #[allow(dead_code)]
    TopLeft {
        /// Horizontal margin from left edge.
        pad_x: f32,
        /// Vertical margin from top edge.
        pad_y: f32,
    },
    /// Minimalist reveal chevron centered along the top edge, sliding smoothly from/to the top edge.
    TopCenter {
        /// Vertical margin from top edge.
        pad_y: f32,
    },
    /// Minimalist reveal chevron centered along the bottom edge, sliding smoothly from/to the bottom edge.
    BottomCenter {
        /// Vertical margin from bottom edge.
        pad_y: f32,
    },
}

/// Edge hover trigger band with enter/leave hysteresis (zero per-pixel message spam!).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EdgeHoverZone {
    /// Triggers when cursor enters the top `enter_px` band and leaves past `leave_px`.
    Top {
        /// Distance from top edge to reveal.
        enter_px: f32,
        /// Distance from top edge to stay revealed (hysteresis).
        leave_px: f32,
    },
    /// Triggers when cursor enters the bottom `enter_px` band and leaves past `leave_px`.
    Bottom {
        /// Distance from bottom edge to reveal.
        enter_px: f32,
        /// Distance from bottom edge to stay revealed (hysteresis).
        leave_px: f32,
    },
}

/// Floating GPU-animated edge slide overlay (supporting bouncy overshoot `progress > 1.0`,
/// dedicated top-layer rendering above any underlying `Canvas` video, click-through outside the
/// compact child rect, and optional hysteresis edge-hover detection).
#[allow(missing_debug_implementations)]
pub struct EdgeSlideOverlay<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
    anchor: EdgeSlideAnchor,
    progress: f32,
    hover_trigger: Option<(EdgeHoverZone, bool, fn(bool) -> Message)>,
}

impl<'a, Message, Theme, Renderer> EdgeSlideOverlay<'a, Message, Theme, Renderer> {
    /// Creates a new floating edge-sliding overlay for `content`.
    #[must_use]
    pub fn new(
        content: impl Into<Element<'a, Message, Theme, Renderer>>,
        anchor: EdgeSlideAnchor,
        progress: f32,
    ) -> Self {
        Self {
            content: content.into(),
            anchor,
            progress,
            hover_trigger: None,
        }
    }

    /// Attaches a zero-spam edge hover detector that publishes `on_change(bool)` ONLY when the
    /// cursor crosses into or out of `zone`.
    #[must_use]
    pub fn with_hover_trigger(
        mut self,
        zone: EdgeHoverZone,
        currently_revealed: bool,
        on_change: fn(bool) -> Message,
    ) -> Self {
        self.hover_trigger = Some((zone, currently_revealed, on_change));
        self
    }

    #[inline]
    fn visual_offset_y(&self, child_h: f32) -> f32 {
        match self.anchor {
            EdgeSlideAnchor::TopLeft { pad_y, .. } | EdgeSlideAnchor::TopCenter { pad_y } => {
                let travel = child_h + pad_y + 20.0;
                -(1.0 - self.progress) * travel
            }
            EdgeSlideAnchor::BottomCenter { pad_y } => {
                let travel = child_h + pad_y + 20.0;
                (1.0 - self.progress) * travel
            }
        }
    }

    #[inline]
    fn shifted_cursor(cursor: mouse::Cursor, offset_y: f32) -> mouse::Cursor {
        match cursor {
            mouse::Cursor::Available(p) => {
                mouse::Cursor::Available(Point::new(p.x, p.y - offset_y))
            }
            mouse::Cursor::Unavailable => mouse::Cursor::Unavailable,
        }
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for EdgeSlideOverlay<'_, Message, Theme, Renderer>
where
    Renderer: CoreRenderer,
{
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn state(&self) -> tree::State {
        tree::State::None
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
        let max_sz = limits.max();
        let loose = layout::Limits::new(Size::ZERO, max_sz);
        let mut child_node = self
            .content
            .as_widget()
            .layout(&mut tree.children[0], renderer, &loose);
        let c_sz = child_node.size();

        let (x, y) = match self.anchor {
            EdgeSlideAnchor::TopLeft { pad_x, pad_y } => (pad_x.round(), pad_y.round()),
            EdgeSlideAnchor::TopCenter { pad_y } => {
                (((max_sz.width - c_sz.width) * 0.5).max(0.0).round(), pad_y.round())
            }
            EdgeSlideAnchor::BottomCenter { pad_y } => (
                ((max_sz.width - c_sz.width) * 0.5).max(0.0).round(),
                (max_sz.height - c_sz.height - pad_y).max(0.0).round(),
            ),
        };
        child_node = child_node.move_to(Point::new(x, y));
        layout::Node::with_children(max_sz, vec![child_node])
    }

    fn operate(
        &self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        if self.progress > 0.04 {
            if let Some(child_layout) = layout.children().next() {
                self.content
                    .as_widget()
                    .operate(&mut tree.children[0], child_layout, renderer, operation);
            }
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
        let bounds = layout.bounds();

        // 1. Edge hover zone detection (publishes ONLY on false <-> true transitions!)
        if let Some((zone, currently_revealed, make_msg)) = self.hover_trigger {
            match event {
                Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                    let inside = if let Some(p) = cursor.position() {
                        let in_x = p.x >= bounds.x && p.x <= bounds.x + bounds.width;
                        match zone {
                            EdgeHoverZone::Top { enter_px, leave_px } => {
                                let thresh = if currently_revealed {
                                    leave_px
                                } else {
                                    enter_px
                                };
                                in_x && p.y >= bounds.y && p.y <= bounds.y + thresh
                            }
                            EdgeHoverZone::Bottom { enter_px, leave_px } => {
                                let thresh = if currently_revealed {
                                    leave_px
                                } else {
                                    enter_px
                                };
                                in_x
                                    && p.y <= bounds.y + bounds.height
                                    && p.y >= bounds.y + bounds.height - thresh
                            }
                        }
                    } else {
                        false
                    };
                    if inside != currently_revealed {
                        shell.publish(make_msg(inside));
                    }
                }
                Event::Mouse(mouse::Event::CursorLeft) => {
                    if currently_revealed {
                        shell.publish(make_msg(false));
                    }
                }
                _ => {}
            }
        }

        if self.progress <= 0.04 {
            return event::Status::Ignored;
        }

        let Some(child_layout) = layout.children().next() else {
            return event::Status::Ignored;
        };
        let c_bounds = child_layout.bounds();
        let offset_y = self.visual_offset_y(c_bounds.height).round();
        let shifted = Self::shifted_cursor(cursor, offset_y);
        let over_child = shifted.is_over(c_bounds);

        let child_status = self.content.as_widget_mut().on_event(
            &mut tree.children[0],
            event.clone(),
            child_layout,
            shifted,
            renderer,
            clipboard,
            shell,
            viewport,
        );
        if child_status == event::Status::Captured {
            return event::Status::Captured;
        }

        // Prevent clicks / scroll on the floating banner's body from leaking to video pan/zoom underneath
        if over_child
            && matches!(
                event,
                Event::Mouse(
                    mouse::Event::ButtonPressed(_)
                        | mouse::Event::ButtonReleased(_)
                        | mouse::Event::WheelScrolled { .. }
                )
            )
        {
            return event::Status::Captured;
        }

        event::Status::Ignored
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        if self.progress <= 0.04 {
            return mouse::Interaction::None;
        }
        let Some(child_layout) = layout.children().next() else {
            return mouse::Interaction::None;
        };
        let c_bounds = child_layout.bounds();
        let offset_y = self.visual_offset_y(c_bounds.height).round();
        let shifted = Self::shifted_cursor(cursor, offset_y);
        if !shifted.is_over(c_bounds) {
            return mouse::Interaction::None;
        }
        self.content
            .as_widget()
            .mouse_interaction(&tree.children[0], child_layout, shifted, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        if self.progress <= 0.01 {
            return;
        }
        let Some(child_layout) = layout.children().next() else {
            return;
        };
        let bounds = layout.bounds();
        let c_bounds = child_layout.bounds();
        let offset_y = self.visual_offset_y(c_bounds.height).round();
        let shifted = Self::shifted_cursor(cursor, offset_y);

        // Render in its own dedicated layer clipped to `bounds` so card backgrounds ALWAYS paint
        // strictly above any underlying zoomed video Canvas!
        renderer.with_layer(bounds, |renderer| {
            renderer.with_transformation(Transformation::translate(0.0, offset_y), |renderer| {
                self.content.as_widget().draw(
                    &tree.children[0],
                    renderer,
                    theme,
                    style,
                    child_layout,
                    shifted,
                    &bounds,
                );
            });
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        if self.progress <= 0.04 {
            return None;
        }
        let child_layout = layout.children().next()?;
        let offset_y = self.visual_offset_y(child_layout.bounds().height);
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            child_layout,
            renderer,
            translation + Vector::new(0.0, offset_y),
        )
    }
}

impl<'a, Message, Theme, Renderer> From<EdgeSlideOverlay<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a,
    Theme: 'a,
    Renderer: CoreRenderer + 'a,
{
    fn from(w: EdgeSlideOverlay<'a, Message, Theme, Renderer>) -> Self {
        Self::new(w)
    }
}

/// Smoothly collapsible bottom dock container that animates its own layout height (`0 -> full`)
/// while sliding its content down/up from the bottom edge with a silky mini-bounce (`progress > 1.0`),
/// letting the Call Room mosaic above simultaneously expand and reclaim 100% of the vertical space!
#[allow(missing_debug_implementations)]
pub struct CollapsibleBottomSlide<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
    progress: f32,
    top_gap: f32,
}

impl<'a, Message, Theme, Renderer> CollapsibleBottomSlide<'a, Message, Theme, Renderer> {
    /// Creates a smoothly collapsible bottom dock wrapper.
    #[must_use]
    pub fn new(
        content: impl Into<Element<'a, Message, Theme, Renderer>>,
        progress: f32,
        top_gap: f32,
    ) -> Self {
        Self {
            content: content.into(),
            progress,
            top_gap,
        }
    }

    #[inline]
    fn visual_offset_y(&self, child_h: f32) -> f32 {
        (1.0 - self.progress) * (child_h + self.top_gap + 14.0)
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for CollapsibleBottomSlide<'_, Message, Theme, Renderer>
where
    Renderer: CoreRenderer,
{
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn state(&self) -> tree::State {
        tree::State::None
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
        let max_sz = limits.max();
        let child_limits = layout::Limits::new(Size::ZERO, Size::new(max_sz.width, max_sz.height));
        let mut child_node = self
            .content
            .as_widget()
            .layout(&mut tree.children[0], renderer, &child_limits);
        let c_sz = child_node.size();

        let clamped_t = self.progress.clamp(0.0, 1.0);
        let total_natural_h = c_sz.height + self.top_gap;
        let allocated_h = if clamped_t <= 0.005 {
            0.0
        } else {
            total_natural_h * clamped_t
        };

        child_node = child_node.move_to(Point::new(0.0, self.top_gap));
        layout::Node::with_children(Size::new(max_sz.width, allocated_h), vec![child_node])
    }

    fn operate(
        &self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        if self.progress > 0.05 {
            if let Some(child_layout) = layout.children().next() {
                self.content
                    .as_widget()
                    .operate(&mut tree.children[0], child_layout, renderer, operation);
            }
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
        if self.progress <= 0.05 {
            return event::Status::Ignored;
        }
        let Some(child_layout) = layout.children().next() else {
            return event::Status::Ignored;
        };
        let offset_y = self.visual_offset_y(child_layout.bounds().height);
        let shifted = match cursor {
            mouse::Cursor::Available(p) => {
                mouse::Cursor::Available(Point::new(p.x, p.y - offset_y))
            }
            mouse::Cursor::Unavailable => mouse::Cursor::Unavailable,
        };
        self.content.as_widget_mut().on_event(
            &mut tree.children[0],
            event,
            child_layout,
            shifted,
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
        if self.progress <= 0.05 {
            return mouse::Interaction::None;
        }
        let Some(child_layout) = layout.children().next() else {
            return mouse::Interaction::None;
        };
        let offset_y = self.visual_offset_y(child_layout.bounds().height);
        let shifted = match cursor {
            mouse::Cursor::Available(p) => {
                mouse::Cursor::Available(Point::new(p.x, p.y - offset_y))
            }
            mouse::Cursor::Unavailable => mouse::Cursor::Unavailable,
        };
        self.content
            .as_widget()
            .mouse_interaction(&tree.children[0], child_layout, shifted, viewport, renderer)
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
        if self.progress <= 0.01 {
            return;
        }
        let Some(child_layout) = layout.children().next() else {
            return;
        };
        let bounds = layout.bounds();
        let offset_y = self.visual_offset_y(child_layout.bounds().height);
        let shifted = match cursor {
            mouse::Cursor::Available(p) => {
                mouse::Cursor::Available(Point::new(p.x, p.y - offset_y))
            }
            mouse::Cursor::Unavailable => mouse::Cursor::Unavailable,
        };

        // Allow subtle upward mini-bounce overshoot (`progress > 1.0`) without clipping the top border,
        // while keeping bottom edge cleanly clipped during hide/show slide.
        let clip_rect = if self.progress >= 0.98 {
            Rectangle {
                x: bounds.x - 4.0,
                y: (bounds.y - 24.0).max(viewport.y),
                width: bounds.width + 8.0,
                height: bounds.height + 28.0,
            }
        } else {
            Rectangle {
                x: bounds.x - 4.0,
                y: bounds.y,
                width: bounds.width + 8.0,
                height: bounds.height.max(1.0),
            }
        };

        renderer.with_layer(clip_rect, |renderer| {
            renderer.with_transformation(Transformation::translate(0.0, offset_y), |renderer| {
                self.content.as_widget().draw(
                    &tree.children[0],
                    renderer,
                    theme,
                    style,
                    child_layout,
                    shifted,
                    &clip_rect,
                );
            });
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        if self.progress <= 0.05 {
            return None;
        }
        let child_layout = layout.children().next()?;
        let offset_y = self.visual_offset_y(child_layout.bounds().height);
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            child_layout,
            renderer,
            translation + Vector::new(0.0, offset_y),
        )
    }
}

impl<'a, Message, Theme, Renderer> From<CollapsibleBottomSlide<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a,
    Theme: 'a,
    Renderer: CoreRenderer + 'a,
{
    fn from(w: CollapsibleBottomSlide<'a, Message, Theme, Renderer>) -> Self {
        Self::new(w)
    }
}

/// Completely opaque full-viewport backdrop barrier (pure `#000000` black by default) that renders
/// its child in an isolated top GPU layer and swallows EVERY unhandled mouse click, hover, wheel,
/// and cursor-interaction event so ZERO underlying workspace widgets can ever be seen or triggered.
#[allow(missing_debug_implementations)]
pub struct OpaqueStageBarrier<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
    bg_color: Color,
}

impl<'a, Message, Theme, Renderer> OpaqueStageBarrier<'a, Message, Theme, Renderer> {
    /// Wraps `content` in an opaque event-blocking barrier filled with `bg_color`.
    #[must_use]
    pub fn new(
        content: impl Into<Element<'a, Message, Theme, Renderer>>,
        bg_color: Color,
    ) -> Self {
        Self {
            content: content.into(),
            bg_color,
        }
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for OpaqueStageBarrier<'_, Message, Theme, Renderer>
where
    Renderer: CoreRenderer,
{
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn state(&self) -> tree::State {
        tree::State::None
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
        let max_sz = limits.max();
        let child = self
            .content
            .as_widget()
            .layout(&mut tree.children[0], renderer, limits);
        layout::Node::with_children(max_sz, vec![child])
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
        let child_status = if let Some(child_layout) = layout.children().next() {
            self.content.as_widget_mut().on_event(
                &mut tree.children[0],
                event.clone(),
                child_layout,
                cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            )
        } else {
            event::Status::Ignored
        };
        if child_status == event::Status::Captured {
            return event::Status::Captured;
        }
        // Swallow EVERY mouse event inside the opaque stage so lower Stack layers NEVER receive
        // clicks, drags, wheel scrolls, or hover highlights!
        if cursor.is_over(layout.bounds()) && matches!(event, Event::Mouse(_)) {
            return event::Status::Captured;
        }
        event::Status::Ignored
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let child_int = layout.children().next().map_or(mouse::Interaction::None, |c| {
            self.content
                .as_widget()
                .mouse_interaction(&tree.children[0], c, cursor, viewport, renderer)
        });
        if child_int != mouse::Interaction::None {
            child_int
        } else if cursor.is_over(layout.bounds()) {
            mouse::Interaction::Idle
        } else {
            mouse::Interaction::None
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        renderer.with_layer(bounds, |renderer| {
            renderer.fill_quad(
                renderer::Quad {
                    bounds,
                    border: Border::default(),
                    shadow: Shadow::default(),
                },
                Background::Color(self.bg_color),
            );
            if let Some(child_layout) = layout.children().next() {
                self.content.as_widget().draw(
                    &tree.children[0],
                    renderer,
                    theme,
                    style,
                    child_layout,
                    cursor,
                    &bounds,
                );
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
        let child_layout = layout.children().next()?;
        self.content
            .as_widget_mut()
            .overlay(&mut tree.children[0], child_layout, renderer, translation)
    }
}

impl<'a, Message, Theme, Renderer> From<OpaqueStageBarrier<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a,
    Theme: 'a,
    Renderer: CoreRenderer + 'a,
{
    fn from(w: OpaqueStageBarrier<'a, Message, Theme, Renderer>) -> Self {
        Self::new(w)
    }
}
