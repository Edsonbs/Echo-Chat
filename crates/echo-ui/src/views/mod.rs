//! UI view modules for the Echo Floating Island native client.

use iced::widget::{container, image as iced_image, text};
use iced::{Alignment, Color, Element, Length};

use crate::message::EchoUiMessage;
use crate::state::EchoUiState;
use crate::theme::avatar_circle_style;

pub mod auth_view;
pub mod calendar_panel;
pub mod call_overlay;
pub mod chat_feed;
pub mod friends_panel;
pub mod media_overlay;
pub mod modals;
pub mod settings_panel;
pub mod sidebar;
pub mod spatial_room;

/// Renders a circular user/contact avatar using the cached profile photo when available,
/// falling back cleanly to a circular color badge with initials otherwise.
#[must_use]
pub fn render_user_avatar<'a>(
    state: &'a EchoUiState,
    avatar_ref: Option<&str>,
    initials: String,
    size: f32,
    font_size: u16,
) -> Element<'a, EchoUiMessage> {
    if let Some(handle) = state.resolve_circular_avatar_handle(avatar_ref) {
        container(
            iced_image(handle.clone())
                .width(Length::Fixed(size))
                .height(Length::Fixed(size)),
        )
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into()
    } else {
        let display_initials = if initials.trim().is_empty() {
            "?".to_owned()
        } else {
            initials
        };
        container(text(display_initials).size(font_size).color(Color::WHITE))
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .clip(true)
            .style(avatar_circle_style(avatar_ref))
            .into()
    }
}
