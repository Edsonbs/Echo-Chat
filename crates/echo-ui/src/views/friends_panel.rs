//! Social Bonds, Friends, and Pending/Sent Requests Island.
//!
//! Full management of incoming requests, outgoing requests, friend directory, and direct chat creation.

use iced::widget::{
    column, container, horizontal_rule, row, scrollable, text, text_input, Space,
};
use crate::tactile_button::button;
use iced::{Alignment, Color, Element, Length};

use crate::icons::Icon;
use crate::message::EchoUiMessage;
use crate::state::{EchoUiState, FriendMorphSection, FriendMorphSource};
use crate::theme::{
    active_resonance_badge_style, danger_pill_button_style,
    dark_scrollable_style, emerald_pill_button_style, floating_input_style, floating_island_style,
    ghost_text_button_style, icon_circle_button_style, primary_pill_button_style,
    resonance_card_style, status_dot_color, subtle_pill_button_style, subtle_rule_style,
    ACCENT_EMERALD_SYNC, ACCENT_HARMONIC_AMBER, ACCENT_RESONANCE_CYAN, INDIGO_400, TEXT_MUTED,
    TEXT_PRIMARY,
};
use crate::views::render_user_avatar;

/// Renders the Friends and Social Requests Floating Island with full responsive adaptation.
#[must_use]
pub fn render_friends_view(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let metrics = state.responsive();

    let toggle_btn = button(
        container(Icon::SidebarToggle.view(16.0, TEXT_PRIMARY))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .width(Length::Fixed(36.0))
    .height(Length::Fixed(36.0))
    .padding(0)
    .style(icon_circle_button_style(!state.left_sidebar_open))
    .on_press(EchoUiMessage::ToggleLeftSidebar);

    let header_title = column![
        text(state.tr("Vínculos y Solicitudes", "Friends & Requests"))
            .size(if metrics.ultra_compact_header { 16 } else { 20 })
            .color(TEXT_PRIMARY),
        text(state.tr(
            "Gestiona tus contactos, solicitudes de amistad recibidas y enviadas",
            "Manage your contacts, incoming requests, and outgoing invitations"
        ))
        .size(12)
        .color(TEXT_MUTED),
    ]
    .spacing(3);

    let badge = container(
        text(format!(
            "{} {} • {} {}",
            state.amigos.len(),
            state.tr("Amigos", "Friends"),
            state.solicitudes_pendientes.len(),
            state.tr("Pendientes", "Pending")
        ))
        .size(12)
        .color(INDIGO_400),
    )
    .padding([6, 12])
    .clip(true)
    .style(active_resonance_badge_style);

    let header: Element<'_, EchoUiMessage> = if metrics.stack_split_panels {
        column![
            row![toggle_btn, Space::with_width(10), header_title].align_y(Alignment::Center),
            badge,
        ]
        .spacing(8)
        .into()
    } else {
        row![
            toggle_btn,
            Space::with_width(12),
            header_title,
            Space::with_width(Length::Fill),
            badge,
        ]
        .align_y(Alignment::Center)
        .into()
    };

    let add_input = text_input(
        state.tr(
            "Añadir contacto por @usuario (ej. @carlos_dev)...",
            "Add contact by @username (e.g. @alex_dev)...",
        ),
        &state.friend_handle_input,
    )
    .on_input(EchoUiMessage::FriendHandleInputChanged)
    .on_submit(EchoUiMessage::SendFriendRequestSubmitted)
    .padding([10, 14])
    .size(13)
    .width(Length::Fill)
    .style(floating_input_style);

    let send_btn = button(
        row![
            Icon::Plus.view(14.0, Color::WHITE),
            Space::with_width(6),
            text(state.tr("Enviar Solicitud", "Send Request")).size(13),
        ]
        .align_y(Alignment::Center),
    )
    .padding([10, 16])
    .style(primary_pill_button_style)
    .on_press(EchoUiMessage::SendFriendRequestSubmitted);

    let add_friend_inner: Element<'_, EchoUiMessage> = if metrics.ultra_compact_header {
        column![
            row![Icon::UserPlus.view(18.0, INDIGO_400), add_input]
                .spacing(10)
                .align_y(Alignment::Center),
            send_btn,
        ]
        .spacing(8)
        .into()
    } else {
        row![Icon::UserPlus.view(18.0, INDIGO_400), add_input, send_btn]
            .spacing(10)
            .align_y(Alignment::Center)
            .into()
    };

    let add_friend_card = container(add_friend_inner)
        .padding(14)
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style);

    let incoming_section = render_pending_requests(state, metrics.stack_split_panels);
    let outgoing_section = render_sent_requests(state, metrics.stack_split_panels);
    let friends_section = render_friends_list(state, metrics.stack_split_panels);

    let mut scroll_col = column![incoming_section].spacing(16);
    if !state.solicitudes_enviadas.is_empty() {
        scroll_col = scroll_col
            .push(horizontal_rule(1).style(subtle_rule_style))
            .push(outgoing_section);
    }
    scroll_col = scroll_col
        .push(horizontal_rule(1).style(subtle_rule_style))
        .push(friends_section);

    container(
        column![
            header,
            horizontal_rule(1).style(subtle_rule_style),
            add_friend_card,
            scrollable(scroll_col)
                .height(Length::Fill)
                .style(dark_scrollable_style),
        ]
        .spacing(14)
        .padding([metrics.island_pad_v, metrics.island_pad_h]),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .clip(true)
    .style(floating_island_style)
    .into()
}

#[allow(clippy::too_many_lines)]
fn render_pending_requests(state: &EchoUiState, compact: bool) -> Element<'_, EchoUiMessage> {
    let mut col = column![
        text(format!(
            "{} ({})",
            state.tr("SOLICITUDES RECIBIDAS", "INCOMING REQUESTS"),
            state.solicitudes_pendientes.len()
        ))
        .size(12)
        .color(ACCENT_HARMONIC_AMBER)
    ]
    .spacing(8);

    if state.solicitudes_pendientes.is_empty() {
        col = col.push(
            container(
                text(state.tr(
                    "No tienes solicitudes de amistad pendientes por responder.",
                    "You have no pending friend requests to answer."
                ))
                .size(13)
                .color(TEXT_MUTED),
            )
            .padding(12)
            .width(Length::Fill)
            .style(resonance_card_style),
        );
        return col.into();
    }

    for req in &state.solicitudes_pendientes {
        let initials: String = req
            .nombre_solicitante
            .split_whitespace()
            .filter_map(|w| w.chars().next())
            .take(2)
            .collect::<String>()
            .to_uppercase();

        let req_avatar = req
            .url_foto_solicitante
            .as_deref()
            .or_else(|| {
                state
                    .todos_usuarios
                    .iter()
                    .find(|u| u.id == req.id_solicitante)
                    .and_then(|u| u.url_foto_perfil.as_deref())
            })
            .or(Some("#A855F7"));

        let row_cid =
            FriendMorphSource::container_id_for(FriendMorphSection::PendingRequest, &req.id_solicitante);
        let user_btn: Element<'_, EchoUiMessage> = if state
            .is_friend_morph_hidden(FriendMorphSection::PendingRequest, &req.id_solicitante)
        {
            container(Space::new(
                Length::Fixed(state.modal_origin.width.max(40.0)),
                Length::Fixed(state.modal_origin.height.max(38.0)),
            ))
            .id(row_cid)
            .into()
        } else {
            container(
                button(
                    row![
                        render_user_avatar(state, req_avatar, initials, 38.0, 12),
                        Space::with_width(12),
                        column![
                            row![
                                text(&req.nombre_solicitante).size(14).color(TEXT_PRIMARY),
                                Space::with_width(8),
                                text(format!("@{}", req.id_publico_solicitante))
                                    .size(12)
                                    .color(ACCENT_RESONANCE_CYAN),
                            ]
                            .align_y(Alignment::Center)
                            .wrap(),
                            text(
                                req.descripcion_solicitante
                                    .as_deref()
                                    .unwrap_or_else(|| {
                                        state.tr("Quiere conectar contigo", "Wants to connect with you")
                                    })
                            )
                            .size(12)
                            .color(TEXT_MUTED),
                        ]
                        .spacing(2),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([2, 4])
                .style(ghost_text_button_style)
                .on_press(EchoUiMessage::InspectFriendListUser {
                    user_id: req.id_solicitante.clone(),
                    section: FriendMorphSection::PendingRequest,
                }),
            )
            .id(row_cid)
            .into()
        };

        let actions = row![
            text(&req.fecha_envio).size(11).color(TEXT_MUTED),
            button(
                row![
                    Icon::Check.view(13.0, ACCENT_EMERALD_SYNC),
                    Space::with_width(5),
                    text(state.tr("Aceptar", "Accept")).size(12),
                ]
                .align_y(Alignment::Center)
            )
            .padding([7, 14])
            .style(emerald_pill_button_style)
            .on_press(EchoUiMessage::AcceptFriendRequest(
                req.id_solicitante.clone()
            )),
            button(
                row![
                    Icon::Close.view(13.0, Color::from_rgb(0.957, 0.247, 0.369)),
                    Space::with_width(5),
                    text(state.tr("Rechazar", "Decline")).size(12),
                ]
                .align_y(Alignment::Center)
            )
            .padding([7, 14])
            .style(danger_pill_button_style)
            .on_press(EchoUiMessage::RejectFriendRequest(
                req.id_solicitante.clone()
            )),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .wrap();

        let inner: Element<'_, EchoUiMessage> = if compact {
            column![user_btn, actions].spacing(10).into()
        } else {
            row![user_btn, Space::with_width(Length::Fill), actions]
                .align_y(Alignment::Center)
                .into()
        };

        let card = container(inner)
            .padding(14)
            .width(Length::Fill)
            .clip(true)
            .style(resonance_card_style);

        col = col.push(card);
    }

    col.into()
}

fn render_sent_requests(state: &EchoUiState, compact: bool) -> Element<'_, EchoUiMessage> {
    let mut col = column![
        text(format!(
            "{} ({})",
            state.tr("SOLICITUDES ENVIADAS", "SENT REQUESTS"),
            state.solicitudes_enviadas.len()
        ))
        .size(12)
        .color(INDIGO_400)
    ]
    .spacing(8);

    for req in &state.solicitudes_enviadas {
        let initials: String = req
            .nombre_solicitado
            .split_whitespace()
            .filter_map(|w| w.chars().next())
            .take(2)
            .collect::<String>()
            .to_uppercase();

        let target_avatar = req
            .url_foto_solicitado
            .as_deref()
            .or_else(|| {
                state
                    .todos_usuarios
                    .iter()
                    .find(|u| u.id == req.id_solicitado)
                    .and_then(|u| u.url_foto_perfil.as_deref())
            })
            .or(Some("#38BDF8"));

        let row_cid =
            FriendMorphSource::container_id_for(FriendMorphSection::SentRequest, &req.id_solicitado);
        let info: Element<'_, EchoUiMessage> = if state
            .is_friend_morph_hidden(FriendMorphSection::SentRequest, &req.id_solicitado)
        {
            container(Space::new(
                Length::Fixed(state.modal_origin.width.max(40.0)),
                Length::Fixed(state.modal_origin.height.max(38.0)),
            ))
            .id(row_cid)
            .into()
        } else {
            container(
                button(
                    row![
                        render_user_avatar(state, target_avatar, initials, 38.0, 12),
                        Space::with_width(12),
                        column![
                            row![
                                text(&req.nombre_solicitado).size(14).color(TEXT_PRIMARY),
                                Space::with_width(8),
                                text(format!("@{}", req.id_publico_solicitado))
                                    .size(12)
                                    .color(ACCENT_RESONANCE_CYAN),
                            ]
                            .align_y(Alignment::Center)
                            .wrap(),
                            text(format!(
                                "{} • {}",
                                state.tr("Solicitud enviada", "Request sent"),
                                req.fecha_envio
                            ))
                            .size(11)
                            .color(TEXT_MUTED),
                        ]
                        .spacing(2),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([2, 4])
                .style(ghost_text_button_style)
                .on_press(EchoUiMessage::InspectFriendListUser {
                    user_id: req.id_solicitado.clone(),
                    section: FriendMorphSection::SentRequest,
                }),
            )
            .id(row_cid)
            .into()
        };

        let cancel_btn = button(
            row![
                Icon::Close.view(12.0, Color::from_rgb(0.957, 0.247, 0.369)),
                Space::with_width(5),
                text(state.tr("Cancelar Solicitud", "Cancel Request")).size(12),
            ]
            .align_y(Alignment::Center),
        )
        .padding([7, 14])
        .style(danger_pill_button_style)
        .on_press(EchoUiMessage::CancelSentFriendRequest(
            req.id_solicitado.clone(),
        ));

        let inner: Element<'_, EchoUiMessage> = if compact {
            column![info, cancel_btn].spacing(10).into()
        } else {
            row![info, Space::with_width(Length::Fill), cancel_btn]
                .align_y(Alignment::Center)
                .into()
        };

        let card = container(inner)
            .padding(12)
            .width(Length::Fill)
            .clip(true)
            .style(resonance_card_style);

        col = col.push(card);
    }

    col.into()
}

fn render_friends_list(state: &EchoUiState, compact: bool) -> Element<'_, EchoUiMessage> {
    let mut col = column![
        text(format!(
            "{} ({})",
            state.tr("MIS CONTACTOS", "MY CONTACTS"),
            state.amigos.len()
        ))
        .size(12)
        .color(ACCENT_EMERALD_SYNC)
    ]
    .spacing(8);

    for item in &state.amigos {
        let dot_color = status_dot_color(&item.amigo.estado_id);
        let row_cid = FriendMorphSource::container_id_for(FriendMorphSection::Friend, &item.amigo.id);
        let user_btn: Element<'_, EchoUiMessage> =
            if state.is_friend_morph_hidden(FriendMorphSection::Friend, &item.amigo.id) {
                container(Space::new(
                    Length::Fixed(state.modal_origin.width.max(40.0)),
                    Length::Fixed(state.modal_origin.height.max(38.0)),
                ))
                .id(row_cid)
                .into()
            } else {
                container(
                    button(
                        row![
                            render_user_avatar(
                                state,
                                item.amigo.url_foto_perfil.as_deref(),
                                item.amigo.initials(),
                                38.0,
                                12,
                            ),
                            Space::with_width(12),
                            column![
                                row![
                                    text(&item.amigo.nombre).size(14).color(TEXT_PRIMARY),
                                    Space::with_width(8),
                                    text(format!("@{}", item.amigo.id_publico))
                                        .size(12)
                                        .color(ACCENT_RESONANCE_CYAN),
                                    Space::with_width(8),
                                    text(format!("• {}", item.amigo.estado_nombre))
                                        .size(11)
                                        .color(dot_color),
                                ]
                                .align_y(Alignment::Center)
                                .wrap(),
                                text(item.amigo.descripcion.as_deref().unwrap_or(""))
                                    .size(12)
                                    .color(TEXT_MUTED),
                            ]
                            .spacing(2),
                        ]
                        .align_y(Alignment::Center),
                    )
                    .padding([2, 4])
                    .style(ghost_text_button_style)
                    .on_press(EchoUiMessage::InspectFriendListUser {
                        user_id: item.amigo.id.clone(),
                        section: FriendMorphSection::Friend,
                    }),
                )
                .id(row_cid)
                .into()
            };

        let actions = row![
            button(
                row![
                    Icon::Chat.view(13.0, ACCENT_RESONANCE_CYAN),
                    Space::with_width(6),
                    text(state.tr("Mensaje", "Message")).size(12),
                ]
                .align_y(Alignment::Center)
            )
            .padding([8, 14])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::OpenFriendDirectChat(item.amigo.id.clone())),
            button(
                row![
                    Icon::UserMinus.view(13.0, Color::from_rgb(0.957, 0.247, 0.369)),
                    Space::with_width(4),
                    text(state.tr("Eliminar", "Remove")).size(12),
                ]
                .align_y(Alignment::Center)
            )
            .padding([8, 12])
            .style(danger_pill_button_style)
            .on_press(EchoUiMessage::RemoveFriend(item.amigo.id.clone())),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .wrap();

        let inner: Element<'_, EchoUiMessage> = if compact {
            column![user_btn, actions].spacing(10).into()
        } else {
            row![user_btn, Space::with_width(Length::Fill), actions]
                .align_y(Alignment::Center)
                .into()
        };

        let card = container(inner)
            .padding(14)
            .width(Length::Fill)
            .clip(true)
            .style(resonance_card_style);

        col = col.push(card);
    }

    col.into()
}
