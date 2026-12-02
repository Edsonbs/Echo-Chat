//! Floating Incoming Call Ringing Overlay (Accept / Reject) and Outgoing Ringing Banner.

use iced::widget::{column, container, row, text, Space};
use crate::tactile_button::button;
use iced::{Alignment, Color, Element, Length};

use crate::icons::Icon;
use crate::message::EchoUiMessage;
use crate::state::{CallSessionPhase, EchoUiState};
use crate::theme::{
    avatar_circle_style, danger_pill_button_style, emerald_pill_button_style, modal_backdrop_style,
    modal_card_style, ACCENT_CRIMSON, ACCENT_EMERALD_SYNC, ACCENT_RESONANCE_CYAN, TEXT_MUTED,
    TEXT_PRIMARY,
};

/// Renders the incoming call ringing dialog (while harmonic ringtone plays) or outgoing ringing overlay.
#[must_use]
pub fn render_call_ringing_overlay(state: &EchoUiState) -> Option<Element<'_, EchoUiMessage>> {
    let metrics = state.responsive();

    match &state.call_phase {
        CallSessionPhase::IncomingRinging {
            caller_name,
            caller_avatar,
            with_video,
            audio_mode,
            ..
        } => {
            let initials: String = caller_name
                .split_whitespace()
                .filter_map(|w| w.chars().next())
                .take(2)
                .collect::<String>()
                .to_uppercase();

            let call_label = if *with_video {
                format!("Videollamada entrante ({audio_mode} P2P cifrada)")
            } else {
                format!("Llamada de voz entrante ({audio_mode} P2P cifrada)")
            };

            let card = container(
                column![
                    container(text(initials).size(24).color(Color::WHITE))
                        .width(Length::Fixed(72.0))
                        .height(Length::Fixed(72.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .clip(true)
                        .style(avatar_circle_style(caller_avatar.as_deref())),
                    text(caller_name).size(20).color(TEXT_PRIMARY),
                    text(call_label).size(13).color(ACCENT_RESONANCE_CYAN),
                    text("Puedes unirte con micrófono y elegir tu cámara (o sin cámara) al entrar.")
                        .size(11)
                        .color(TEXT_MUTED),
                    Space::with_height(8),
                    row![
                        button(
                            row![
                                Icon::Close.view(15.0, ACCENT_CRIMSON),
                                Space::with_width(8),
                                text("Colgar / Rechazar").size(13),
                            ]
                            .align_y(Alignment::Center)
                        )
                        .padding([10, 18])
                        .style(danger_pill_button_style)
                        .on_press(EchoUiMessage::RejectIncomingCall),
                        button(
                            row![
                                if *with_video {
                                    Icon::Video.view(15.0, ACCENT_EMERALD_SYNC)
                                } else {
                                    Icon::Phone.view(15.0, ACCENT_EMERALD_SYNC)
                                },
                                Space::with_width(8),
                                text("Aceptar Llamada").size(13),
                            ]
                            .align_y(Alignment::Center)
                        )
                        .padding([10, 20])
                        .style(emerald_pill_button_style)
                        .on_press(EchoUiMessage::AcceptIncomingCall),
                    ]
                    .spacing(14)
                    .align_y(Alignment::Center),
                ]
                .spacing(10)
                .align_x(Alignment::Center)
                .padding(26),
            )
            .width(Length::Fixed(metrics.modal_width(410.0)))
            .clip(true)
            .style(modal_card_style);

            Some(
                container(card)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(modal_backdrop_style)
                    .into(),
            )
        }
        CallSessionPhase::Idle
        | CallSessionPhase::OutgoingRinging { .. }
        | CallSessionPhase::Active { .. } => None,
    }
}
