//! Drop-in tactile animated [`button`] widget for Echo Chat (`iced 0.13`).
//!
//! Every clickable button across the application smoothly:
//! - Expands subtly around its exact visual center on pointer hover (`~1.02–1.04×`, bounded in px
//!   so wide list rows never clip).
//! - Pushes back (shrinks softly `~0.94–0.97×`) and dims smoothly while pressed, then glides back
//!   to full brightness and size on release — even on ultra-fast clicks.
//! - Uses per-instance internal spring state inside Iced's widget `Tree` and requests frames ONLY
//!   while actively animating (**0% idle CPU**).

use std::time::Instant;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Renderer as CoreRenderer};
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::widget::Operation;
use iced::advanced::{Clipboard, Shell, Widget};
use iced::border::Border;
use iced::event::{self, Event};
use iced::mouse;
use iced::overlay;
use iced::touch;
use iced::widget::button::{Catalog, Status, Style, StyleFn};
use iced::window;
use iced::{
    Background, Color, Element, Length, Padding, Rectangle, Shadow, Size, Transformation, Vector,
};

const DEFAULT_PADDING: Padding = Padding {
    top: 5.0,
    bottom: 5.0,
    right: 10.0,
    left: 10.0,
};

enum OnPress<'a, Message> {
    Direct(Message),
    Closure(Box<dyn Fn() -> Message + 'a>),
}

impl<Message: Clone> OnPress<'_, Message> {
    fn get(&self) -> Message {
        match self {
            Self::Direct(msg) => msg.clone(),
            Self::Closure(f) => f(),
        }
    }
}

/// GPU-transformed tactile button with smooth hover expansion and push-back press animation.
#[allow(missing_debug_implementations)]
pub struct TactileButton<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer>
where
    Renderer: CoreRenderer,
    Theme: Catalog,
{
    content: Element<'a, Message, Theme, Renderer>,
    on_press: Option<OnPress<'a, Message>>,
    width: Length,
    height: Length,
    padding: Padding,
    clip: bool,
    hover_scale_enabled: bool,
    class: Theme::Class<'a>,
}

impl<'a, Message, Theme, Renderer> TactileButton<'a, Message, Theme, Renderer>
where
    Renderer: CoreRenderer,
    Theme: Catalog,
{
    /// Creates a new [`TactileButton`] wrapping `content`.
    #[must_use]
    pub fn new(content: impl Into<Element<'a, Message, Theme, Renderer>>) -> Self {
        let content = content.into();
        let size = content.as_widget().size_hint();
        Self {
            content,
            on_press: None,
            width: size.width.fluid(),
            height: size.height.fluid(),
            padding: DEFAULT_PADDING,
            clip: false,
            hover_scale_enabled: true,
            class: Theme::default(),
        }
    }

    /// Disables outward hover scale expansion (retaining smooth hover styling and tactile press
    /// feedback) for buttons nested tightly inside clipped scrollables or pill switch tracks.
    #[must_use]
    pub const fn no_hover_scale(mut self) -> Self {
        self.hover_scale_enabled = false;
        self
    }

    /// Sets the width of the button.
    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    /// Sets the height of the button.
    #[must_use]
    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.height = height.into();
        self
    }

    /// Sets the inner padding of the button.
    #[must_use]
    pub fn padding<P: Into<Padding>>(mut self, padding: P) -> Self {
        self.padding = padding.into();
        self
    }

    /// Sets the message emitted on click.
    #[must_use]
    pub fn on_press(mut self, on_press: Message) -> Self {
        self.on_press = Some(OnPress::Direct(on_press));
        self
    }

    /// Sets a lazy closure producing the message emitted on click.
    #[must_use]
    pub fn on_press_with(mut self, on_press: impl Fn() -> Message + 'a) -> Self {
        self.on_press = Some(OnPress::Closure(Box::new(on_press)));
        self
    }

    /// Optionally enables clicking if `Some(msg)` is provided.
    #[must_use]
    pub fn on_press_maybe(mut self, on_press: Option<Message>) -> Self {
        self.on_press = on_press.map(OnPress::Direct);
        self
    }

    /// Clips overflowing child contents when `true`.
    #[must_use]
    pub const fn clip(mut self, clip: bool) -> Self {
        self.clip = clip;
        self
    }

    /// Sets the visual styling closure (100% compatible with `iced::widget::button::Style`).
    #[must_use]
    pub fn style(mut self, style: impl Fn(&Theme, Status) -> Style + 'a) -> Self
    where
        Theme::Class<'a>: From<StyleFn<'a, Theme>>,
    {
        self.class = (Box::new(style) as StyleFn<'a, Theme>).into();
        self
    }
}

/// Convenience drop-in constructor replacing `iced::widget::button`.
#[must_use]
pub fn button<'a, Message, Theme, Renderer>(
    content: impl Into<Element<'a, Message, Theme, Renderer>>,
) -> TactileButton<'a, Message, Theme, Renderer>
where
    Renderer: CoreRenderer,
    Theme: Catalog,
{
    TactileButton::new(content)
}

#[derive(Debug, Clone, Copy)]
struct TactileState {
    is_pressed: bool,
    is_hovered: bool,
    scale: f32,
    scale_vel: f32,
    press_t: f32,
    release_flash_secs: f32,
    last_tick: Option<Instant>,
}

impl Default for TactileState {
    fn default() -> Self {
        Self {
            is_pressed: false,
            is_hovered: false,
            scale: 1.0,
            scale_vel: 0.0,
            press_t: 0.0,
            release_flash_secs: 0.0,
            last_tick: None,
        }
    }
}

impl TactileState {
    fn target_params(&self, bounds: Rectangle, enabled: bool, hover_scale: bool) -> (f32, f32) {
        if !enabled {
            return (1.0, 0.0);
        }
        let max_dim = bounds.width.max(bounds.height).max(24.0);
        let hover_boost = if hover_scale {
            (3.4 / max_dim).clamp(0.011, 0.044)
        } else {
            0.0
        };
        let press_shrink = (4.8 / max_dim).clamp(0.022, 0.064);

        let visually_pressed = self.is_pressed || self.release_flash_secs > 0.0;
        if visually_pressed {
            (1.0 - press_shrink, 1.0)
        } else if self.is_hovered {
            (1.0 + hover_boost, 0.0)
        } else {
            (1.0, 0.0)
        }
    }

    fn needs_animation(&self, bounds: Rectangle, enabled: bool, hover_scale: bool) -> bool {
        let (target_scale, target_press) = self.target_params(bounds, enabled, hover_scale);
        self.release_flash_secs > 0.0
            || (self.scale - target_scale).abs() > 0.000_5
            || self.scale_vel.abs() > 0.003
            || (self.press_t - target_press).abs() > 0.004
    }

    fn step(&mut self, now: Instant, bounds: Rectangle, enabled: bool, hover_scale: bool) -> bool {
        let dt = self.last_tick.map_or(1.0 / 360.0, |prev| {
            now.saturating_duration_since(prev)
                .as_secs_f32()
                .clamp(0.000_05, 0.04)
        });
        self.last_tick = Some(now);

        if self.release_flash_secs > 0.0 {
            self.release_flash_secs = (self.release_flash_secs - dt).max(0.0);
        }

        let (target_scale, target_press) = self.target_params(bounds, enabled, hover_scale);

        // Smooth asymmetric spring for scale: snappy feel without feeling abrupt (~110–160 ms)
        let omega = if target_press > 0.5 { 30.0_f32 } else { 25.0_f32 };
        let zeta = if target_press > 0.5 { 0.88_f32 } else { 0.76_f32 };
        let sub_dt = dt * 0.5;
        for _ in 0..2 {
            let accel = -omega * omega * (self.scale - target_scale)
                - 2.0 * zeta * omega * self.scale_vel;
            self.scale_vel += accel * sub_dt;
            self.scale += self.scale_vel * sub_dt;
        }
        self.scale = self.scale.clamp(0.90, if hover_scale { 1.08 } else { 1.0 });

        // Smooth exponential ease for press dimming (fast darken on press, gentle brighten on release)
        let press_speed = if target_press > self.press_t {
            24.0_f32
        } else {
            13.5_f32
        };
        let alpha = 1.0 - (-press_speed * dt).exp();
        self.press_t = (self.press_t + (target_press - self.press_t) * alpha).clamp(0.0, 1.0);

        if self.needs_animation(bounds, enabled, hover_scale) {
            true
        } else {
            self.scale = target_scale;
            self.scale_vel = 0.0;
            self.press_t = target_press;
            self.last_tick = None;
            false
        }
    }
}

impl<'a, Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for TactileButton<'a, Message, Theme, Renderer>
where
    Message: 'a + Clone,
    Renderer: 'a + CoreRenderer,
    Theme: Catalog,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<TactileState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(TactileState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        Size {
            width: self.width,
            height: self.height,
        }
    }

    fn layout(
        &self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::padded(limits, self.width, self.height, self.padding, |limits| {
            self.content
                .as_widget()
                .layout(&mut tree.children[0], renderer, limits)
        })
    }

    fn operate(
        &self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let Some(child_layout) = layout.children().next() else {
            return;
        };
        operation.container(None, layout.bounds(), &mut |operation| {
            self.content.as_widget().operate(
                &mut tree.children[0],
                child_layout,
                renderer,
                operation,
            );
        });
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

        if let event::Status::Captured = self.content.as_widget_mut().on_event(
            &mut tree.children[0],
            event.clone(),
            child_layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        ) {
            return event::Status::Captured;
        }

        let bounds = layout.bounds();
        let enabled = self.on_press.is_some();
        let hover_scale = self.hover_scale_enabled;
        let over = enabled && cursor.is_over(bounds);
        let state = tree.state.downcast_mut::<TactileState>();

        if state.is_hovered != over {
            state.is_hovered = over;
            if state.needs_animation(bounds, enabled, hover_scale) {
                shell.request_redraw(window::RedrawRequest::NextFrame);
            }
        }

        match event {
            Event::Window(window::Event::RedrawRequested(now)) => {
                if state.needs_animation(bounds, enabled, hover_scale)
                    && state.step(now, bounds, enabled, hover_scale)
                {
                    shell.request_redraw(window::RedrawRequest::NextFrame);
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                if state.is_hovered || state.is_pressed {
                    state.is_hovered = false;
                    state.is_pressed = false;
                    shell.request_redraw(window::RedrawRequest::NextFrame);
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerPressed { .. }) => {
                if enabled && over {
                    state.is_pressed = true;
                    state.release_flash_secs = 0.0;
                    shell.request_redraw(window::RedrawRequest::NextFrame);
                    return event::Status::Captured;
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerLifted { .. }) => {
                if let Some(on_press) = self.on_press.as_ref().map(OnPress::get) {
                    if state.is_pressed {
                        state.is_pressed = false;
                        // Guarantee a tactile push-back & dim flash even on ultra-fast clicks
                        if state.press_t < 0.72 {
                            state.release_flash_secs = 0.055;
                        }
                        shell.request_redraw(window::RedrawRequest::NextFrame);
                        if cursor.is_over(bounds) {
                            shell.publish(on_press);
                        }
                        return event::Status::Captured;
                    }
                }
            }
            Event::Touch(touch::Event::FingerLost { .. }) => {
                if state.is_pressed {
                    state.is_pressed = false;
                    shell.request_redraw(window::RedrawRequest::NextFrame);
                }
            }
            _ => {}
        }

        event::Status::Ignored
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let Some(content_layout) = layout.children().next() else {
            return;
        };
        let bounds = layout.bounds();
        let is_mouse_over = cursor.is_over(bounds);
        let state = tree.state.downcast_ref::<TactileState>();

        let status = if self.on_press.is_none() {
            Status::Disabled
        } else if is_mouse_over {
            if state.is_pressed {
                Status::Pressed
            } else {
                Status::Hovered
            }
        } else {
            Status::Active
        };

        let style = theme.style(&self.class, status);
        let scale = state.scale;
        let press_t = state.press_t;
        let has_visible_surface = match style.background {
            Some(Background::Color(c)) => c.a > 0.02,
            Some(Background::Gradient(_)) => true,
            None => false,
        } || (style.border.width > 0.0 && style.border.color.a > 0.02);

        let draw_inner = |renderer: &mut Renderer| {
            if style.background.is_some()
                || style.border.width > 0.0
                || style.shadow.color.a > 0.0
            {
                renderer.fill_quad(
                    renderer::Quad {
                        bounds,
                        border: style.border,
                        shadow: style.shadow,
                    },
                    style
                        .background
                        .unwrap_or(Background::Color(Color::TRANSPARENT)),
                );
            }

            let content_viewport = if self.clip {
                bounds.intersection(viewport).unwrap_or(*viewport)
            } else {
                *viewport
            };

            let text_color = if !has_visible_surface && press_t > 0.005 {
                let factor = 1.0 - 0.28 * press_t;
                Color {
                    r: style.text_color.r * factor,
                    g: style.text_color.g * factor,
                    b: style.text_color.b * factor,
                    a: style.text_color.a,
                }
            } else {
                style.text_color
            };

            self.content.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                &renderer::Style { text_color },
                content_layout,
                cursor,
                &content_viewport,
            );

            // Smooth press darkening overlay respecting the button's exact rounded corners
            if has_visible_surface && press_t > 0.004 {
                renderer.fill_quad(
                    renderer::Quad {
                        bounds,
                        border: Border {
                            color: Color::TRANSPARENT,
                            width: 0.0,
                            radius: style.border.radius,
                        },
                        shadow: Shadow::default(),
                    },
                    Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.28 * press_t)),
                );
            }
        };

        if (scale - 1.0).abs() > 0.000_5 {
            let cx = bounds.x + bounds.width * 0.5;
            let cy = bounds.y + bounds.height * 0.5;
            let xform = Transformation::translate(cx, cy)
                * Transformation::scale(scale)
                * Transformation::translate(-cx, -cy);
            renderer.with_transformation(xform, draw_inner);
        } else {
            draw_inner(renderer);
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) && self.on_press.is_some() {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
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
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            child_layout,
            renderer,
            translation,
        )
    }
}

impl<'a, Message, Theme, Renderer> From<TactileButton<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a + Clone,
    Theme: Catalog + 'a,
    Renderer: CoreRenderer + 'a,
{
    fn from(btn: TactileButton<'a, Message, Theme, Renderer>) -> Self {
        Self::new(btn)
    }
}
