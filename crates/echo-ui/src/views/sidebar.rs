//! Top Centered Floating Navigation Island (`<nav>`) and Left Animated Collapsible Sidebar Island (`#chatSidebar`).
//!
//! Features:
//! - Smooth spring-animated width collapse & expand with clean clipping (zero single-frame snapping)
//! - Dynamic unread message counter badge next to `"Mensajes"` (hidden when `0` unread)
//! - Dynamic purple illumination of the 1-on-1 (`User`) and Group (`Users`) icons when unread, gray when read
//! - Dynamic relative last-activity timestamps computed live from real SQLite ISO timestamps.

use iced::mouse;
use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path};
use iced::widget::{
    column, container, horizontal_rule, image as iced_image, mouse_area, row, scrollable, stack,
    text, text_input, Space,
};
use crate::tactile_button::button;
use iced::{Alignment, Color, Element, Length, Point, Rectangle, Renderer, Theme};

use crate::icons::Icon;
use crate::message::{ActiveWorkspacePane, ContextMenuTarget, EchoUiMessage};
use crate::physics_widgets::TopNavCallDock;
use crate::state::{CallSessionPhase, EchoUiState, ModalSourceKind};
use crate::theme::{
    active_call_hangup_circle_style, active_call_nav_pill_style, active_call_pill_icon_btn_style,
    active_call_pill_label_btn_style, avatar_circle_style, composite_over, dark_scrollable_style,
    floating_island_style, lerp_color, list_item_button_style, my_profile_nav_button_style,
    nav_icon_button_style, search_box_container_style, status_dot_badge_style,
    subtle_pill_button_style, subtle_rule_style, top_nav_island_style, transparent_input_style,
    unread_purple_badge_style, ACCENT_CRIMSON, ACCENT_EMERALD_SYNC, ACCENT_HARMONIC_AMBER,
    INDIGO_400, TEXT_MUTED, TEXT_PRIMARY, TEXT_ZINC_500, TOP_NAV_SURFACE, UNREAD_PURPLE_BRIGHT,
};
use crate::time_fmt::format_sidebar_timestamp;

/// Renders the centered top floating navigation island (`<nav class="glass px-2 py-2 rounded-full">`).
#[must_use]
pub fn render_top_nav_island(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let my_initial = state
        .local_user
        .nombre
        .chars()
        .next()
        .unwrap_or('A')
        .to_ascii_uppercase()
        .to_string();

    let btn_size = if state.responsive().ultra_compact_header {
        36.0
    } else {
        40.0
    };

    let my_profile_content: Element<'_, EchoUiMessage> = if let Some(handle) =
        state.resolve_circular_avatar_handle(state.local_user.url_foto_perfil.as_deref())
    {
        container(
            iced_image(handle.clone())
                .width(Length::Fixed(btn_size))
                .height(Length::Fixed(btn_size)),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into()
    } else {
        container(text(my_initial).size(15).color(INDIGO_400))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
    };

    let my_profile_btn: Element<'_, EchoUiMessage> =
        if state.hidden_morph_source == ModalSourceKind::MyProfileAvatar {
            container(Space::new(Length::Fixed(btn_size), Length::Fixed(btn_size)))
                .id(state.my_profile_btn_id.clone())
                .into()
        } else {
            container(
                button(my_profile_content)
                    .width(Length::Fixed(btn_size))
                    .height(Length::Fixed(btn_size))
                    .padding(0)
                    .style(my_profile_nav_button_style)
                    .on_press(EchoUiMessage::OpenMyProfileModal),
            )
            .id(state.my_profile_btn_id.clone())
            .into()
        };

    let divider = container(Space::new(Length::Fixed(1.0), Length::Fixed(20.0))).style(|_theme| {
        container::Style {
            background: Some(iced::Background::Color(composite_over(
                TOP_NAV_SURFACE,
                Color::WHITE,
                0.09,
            ))),
            ..container::Style::default()
        }
    });

    let effective_pane = state
        .pending_pane_slide
        .as_ref()
        .map_or(state.active_pane, |p| p.target_pane);
    let is_chat = effective_pane == ActiveWorkspacePane::ChatFeed;
    let is_friends = effective_pane == ActiveWorkspacePane::FriendsAndRequests;
    let is_calendar = effective_pane == ActiveWorkspacePane::SocialCalendar;
    let is_settings = effective_pane == ActiveWorkspacePane::Settings;

    let nav_pos = state.nav_pill_spring.value();
    let nav_alpha = state.nav_pill_alpha_spring.value().clamp(0.0, 1.0);
    let chat_icon_col = lerp_color(
        TEXT_ZINC_500,
        Color::WHITE,
        (1.0 - (nav_pos - 0.0).abs()).clamp(0.0, 1.0) * nav_alpha,
    );
    let friends_icon_col = lerp_color(
        TEXT_ZINC_500,
        Color::WHITE,
        (1.0 - (nav_pos - 1.0).abs()).clamp(0.0, 1.0) * nav_alpha,
    );
    let calendar_icon_col = lerp_color(
        TEXT_ZINC_500,
        Color::WHITE,
        (1.0 - (nav_pos - 2.0).abs()).clamp(0.0, 1.0) * nav_alpha,
    );
    let settings_icon_col = lerp_color(
        TEXT_ZINC_500,
        Color::WHITE,
        (1.0 - (nav_pos - 3.0).abs()).clamp(0.0, 1.0) * nav_alpha,
    );

    let msg_btn = top_nav_circle_button(
        Icon::Chat,
        is_chat,
        chat_icon_col,
        btn_size,
        EchoUiMessage::SwitchWorkspacePane(ActiveWorkspacePane::ChatFeed),
    );

    let pending_count = state.solicitudes_pendientes.len();
    let friends_btn_base = top_nav_circle_button(
        Icon::Users,
        is_friends,
        friends_icon_col,
        btn_size,
        EchoUiMessage::SwitchWorkspacePane(ActiveWorkspacePane::FriendsAndRequests),
    );
    let friends_btn: Element<'_, EchoUiMessage> = if pending_count > 0 {
        stack![
            friends_btn_base,
            container(
                container(text(format!("{pending_count}")).size(9).color(Color::WHITE))
                    .padding([1, 5])
                    .clip(true)
                    .style(|_theme| container::Style {
                        background: Some(iced::Background::Color(INDIGO_400)),
                        border: iced::Border {
                            color: Color::TRANSPARENT,
                            width: 0.0,
                            radius: 999.0.into(),
                        },
                        ..container::Style::default()
                    })
            )
            .width(Length::Fixed(btn_size))
            .height(Length::Fixed(btn_size))
            .align_x(Alignment::End)
            .align_y(Alignment::Start)
        ]
        .into()
    } else {
        friends_btn_base
    };

    let calendar_btn = top_nav_circle_button(
        Icon::Calendar,
        is_calendar,
        calendar_icon_col,
        btn_size,
        EchoUiMessage::SwitchWorkspacePane(ActiveWorkspacePane::SocialCalendar),
    );

    let settings_btn = top_nav_circle_button(
        Icon::Settings,
        is_settings,
        settings_icon_col,
        btn_size,
        EchoUiMessage::SwitchWorkspacePane(ActiveWorkspacePane::Settings),
    );

    let tab_gap = 4.0_f32;
    let tabs_strip_w = btn_size * 4.0 + tab_gap * 3.0;
    let sliding_focus_bg = Canvas::new(NavPillFocusCanvas {
        indicator_pos: nav_pos,
        indicator_alpha: nav_alpha,
        btn_size,
        gap: tab_gap,
    })
    .width(Length::Fixed(tabs_strip_w))
    .height(Length::Fixed(btn_size));

    let animated_tabs_strip = stack![
        sliding_focus_bg,
        row![msg_btn, friends_btn, calendar_btn, settings_btn]
            .spacing(tab_gap)
            .align_y(Alignment::Center),
    ]
    .width(Length::Fixed(tabs_strip_w))
    .height(Length::Fixed(btn_size));

    let nav_pill = container(
        row![
            my_profile_btn,
            Space::with_width(6),
            divider,
            Space::with_width(6),
            animated_tabs_strip,
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .padding(6)
    .clip(true)
    .style(top_nav_island_style);

    let call_pill_opt = render_active_call_top_pill(state, btn_size);

    TopNavCallDock::new(
        nav_pill,
        call_pill_opt,
        state.call_pill_shift_spring.value(),
        state.call_pill_drop_spring.value(),
    )
    .into()
}

/// Renders the emerald-green floating active-call pill immediately to the right of the top nav pill
/// whenever a call is active or ringing (or while animating out), providing 1-click Mute, Deafen,
/// Return-to-Call, and Hangup.
fn render_active_call_top_pill(
    state: &EchoUiState,
    btn_size: f32,
) -> Option<Element<'_, EchoUiMessage>> {
    if !state.call_pill_should_render() {
        return None;
    }
    let (status_label, call_title) = match &state.call_phase {
        CallSessionPhase::Active { title, .. } => (state.tr("En llamada", "In call"), title.as_str()),
        CallSessionPhase::OutgoingRinging { target_title, .. } => (
            state.tr("Llamando...", "Calling..."),
            target_title.as_str(),
        ),
        CallSessionPhase::Idle | CallSessionPhase::IncomingRinging { .. } => {
            if state.call_pill_last_status.is_empty() {
                return None;
            }
            (
                state.call_pill_last_status.as_str(),
                state.call_pill_last_title.as_str(),
            )
        }
    };

    let is_muted = state
        .spatial_avatars
        .iter()
        .find(|p| p.user_id == state.local_user.id)
        .is_some_and(|p| p.is_muted);
    let is_deafened = state.is_deafened;
    let compact = state.responsive().ultra_compact_header;
    let action_sz = (btn_size - 4.0).max(32.0);

    let live_dot = container(Space::new(Length::Fixed(8.0), Length::Fixed(8.0)))
        .clip(true)
        .style(|_t| container::Style {
            background: Some(iced::Background::Color(Color::from_rgb(
                0.204, 0.827, 0.600,
            ))),
            border: iced::Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.45),
                width: 1.0,
                radius: 999.0.into(),
            },
            ..container::Style::default()
        });

    let label_text = if compact {
        status_label.to_owned()
    } else {
        let short_name = truncate_with_ellipsis(call_title, 16);
        format!("{status_label} • {short_name}")
    };

    let effective_pane = state
        .pending_pane_slide
        .as_ref()
        .map_or(state.active_pane, |p| p.target_pane);
    let is_call_pane_active = effective_pane == ActiveWorkspacePane::SpatialRoom3D;

    let call_status_btn = button(
        row![
            live_dot,
            Space::with_width(6),
            Icon::Phone.view(14.0, Color::from_rgb(0.655, 0.953, 0.816)),
            Space::with_width(6),
            text(label_text)
                .size(12)
                .color(Color::WHITE)
                .wrapping(text::Wrapping::None),
        ]
        .align_y(Alignment::Center),
    )
    .padding([6, 10])
    .style(active_call_pill_label_btn_style(is_call_pane_active))
    .on_press(EchoUiMessage::SwitchWorkspacePane(
        ActiveWorkspacePane::SpatialRoom3D,
    ));

    let green_divider =
        container(Space::new(Length::Fixed(1.0), Length::Fixed(20.0))).style(|_theme| {
            container::Style {
                background: Some(iced::Background::Color(composite_over(
                    composite_over(TOP_NAV_SURFACE, ACCENT_EMERALD_SYNC, 0.22),
                    Color::WHITE,
                    0.18,
                ))),
                ..container::Style::default()
            }
        });

    let mute_btn = button(
        container(if is_muted {
            Icon::MicOff.view(16.0, ACCENT_HARMONIC_AMBER)
        } else {
            Icon::Mic.view(16.0, Color::WHITE)
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center),
    )
    .width(Length::Fixed(action_sz))
    .height(Length::Fixed(action_sz))
    .padding(0)
    .style(active_call_pill_icon_btn_style(is_muted))
    .on_press(EchoUiMessage::ToggleLocalMute);

    let deafen_btn = button(
        container(if is_deafened {
            Icon::HeadphonesOff.view(16.0, Color::from_rgb(1.0, 0.72, 0.76))
        } else {
            Icon::Headphones.view(16.0, Color::WHITE)
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center),
    )
    .width(Length::Fixed(action_sz))
    .height(Length::Fixed(action_sz))
    .padding(0)
    .style(active_call_pill_icon_btn_style(is_deafened))
    .on_press(EchoUiMessage::ToggleLocalDeafen);

    let hangup_btn = button(
        container(Icon::PhoneOff.view(15.0, Color::WHITE))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .width(Length::Fixed(action_sz))
    .height(Length::Fixed(action_sz))
    .padding(0)
    .style(active_call_hangup_circle_style)
    .on_press(EchoUiMessage::HangupActiveCall);

    let _ = ACCENT_CRIMSON;

    Some(
        container(
            row![
                Space::with_width(2),
                call_status_btn,
                Space::with_width(2),
                green_divider,
                Space::with_width(4),
                mute_btn,
                deafen_btn,
                hangup_btn,
                Space::with_width(2),
            ]
            .spacing(5)
            .align_y(Alignment::Center),
        )
        .padding([6, 8])
        .clip(true)
        .style(active_call_nav_pill_style)
        .into(),
    )
}

/// Renders the left animated collapsible Contacts & Conversations Sidebar Island (`#chatSidebar`).
///
/// `animated_width` smoothly interpolates from `target_width` down to `0.0` via `sidebar_spring`.
#[must_use]
pub fn render_sidebar(
    state: &EchoUiState,
    animated_width: f32,
    target_width: f32,
) -> Element<'_, EchoUiMessage> {
    if animated_width <= 1.0 {
        return Space::with_width(0).into();
    }

    // While the panel is nearly shut (< 64px), keep a clean sliding glass frame without squishing text.
    if animated_width < 64.0 {
        return container(Space::new(Length::Fill, Length::Fill))
            .width(Length::Fixed(animated_width))
            .height(Length::Fill)
            .clip(true)
            .style(floating_island_style)
            .into();
    }

    let unread_total = state.total_unread_messages();

    let mut header_top = row![text(state.tr("Mensajes", "Messages"))
        .size(20)
        .color(TEXT_PRIMARY)
        .wrapping(text::Wrapping::None)]
    .align_y(Alignment::Center);

    if unread_total > 0 {
        let badge_label = if unread_total == 1 {
            state.tr("1 NUEVO", "1 NEW").to_owned()
        } else if state.language == crate::i18n::AppLanguage::Es {
            format!("{unread_total} NUEVOS")
        } else {
            format!("{unread_total} NEW")
        };
        header_top = header_top.push(Space::with_width(8)).push(
            container(
                text(badge_label)
                    .size(10)
                    .color(UNREAD_PURPLE_BRIGHT)
                    .wrapping(text::Wrapping::None),
            )
            .padding([3, 8])
            .clip(true)
            .style(unread_purple_badge_style),
        );
    }

    let new_chat_btn: Element<'_, EchoUiMessage> =
        if state.hidden_morph_source == ModalSourceKind::NewChatButton {
            container(Space::new(
                Length::Fixed(state.modal_origin.width.max(72.0)),
                Length::Fixed(state.modal_origin.height.max(28.0)),
            ))
            .id(state.new_chat_btn_id.clone())
            .into()
        } else {
            container(
                button(
                    row![
                        Icon::Plus.view(13.0, INDIGO_400),
                        Space::with_width(4),
                        text(state.tr("Nuevo", "New"))
                            .size(12)
                            .color(TEXT_PRIMARY)
                            .wrapping(text::Wrapping::None),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([6, 12])
                .style(subtle_pill_button_style(false))
                .on_press(EchoUiMessage::ToggleNewGroupForm),
            )
            .id(state.new_chat_btn_id.clone())
            .into()
        };

    header_top = header_top
        .push(Space::with_width(Length::Fill))
        .push(new_chat_btn);

    let mut search_row = row![
        Icon::Search.view(15.0, TEXT_ZINC_500),
        Space::with_width(8),
        text_input(
            state.tr(
                "Buscar conversación o usuario...",
                "Search conversations or users...",
            ),
            &state.search_query,
        )
            .on_input(EchoUiMessage::SearchQueryChanged)
            .padding([6, 0])
            .size(13)
            .width(Length::Fill)
            .style(transparent_input_style),
    ]
    .align_y(Alignment::Center);

    if !state.search_query.is_empty() {
        search_row = search_row.push(
            button(Icon::Close.view(12.0, TEXT_MUTED))
                .padding([2, 4])
                .style(crate::theme::ghost_text_button_style)
                .on_press(EchoUiMessage::SearchQueryChanged(String::new())),
        );
    }

    let search_bar = container(search_row)
        .padding([4, 12])
        .width(Length::Fill)
        .clip(true)
        .style(search_box_container_style);

    let mut top_col = column![header_top, search_bar].spacing(12);

    if let Some(tag) = &state.active_cluster_filter {
        top_col = top_col.push(
            button(
                row![
                    Icon::Hash.view(12.0, ACCENT_HARMONIC_AMBER),
                    Space::with_width(4),
                    text(format!("{} {tag}", state.tr("Filtrando por", "Filtering by")))
                        .size(11)
                        .color(ACCENT_HARMONIC_AMBER)
                        .wrapping(text::Wrapping::None),
                    Space::with_width(Length::Fill),
                    Icon::Close.view(12.0, ACCENT_HARMONIC_AMBER),
                ]
                .align_y(Alignment::Center),
            )
            .padding([6, 10])
            .width(Length::Fill)
            .style(subtle_pill_button_style(true))
            .on_press(EchoUiMessage::FilterByClusterTag(None)),
        );
    }

    let conv_list = render_conversation_cards(state, target_width);

    container(
        column![
            top_col,
            horizontal_rule(1).style(subtle_rule_style),
            scrollable(conv_list)
                .height(Length::Fill)
                .style(dark_scrollable_style),
        ]
        .spacing(12)
        .padding(14),
    )
    .width(Length::Fixed(animated_width))
    .height(Length::Fill)
    .clip(true)
    .style(floating_island_style)
    .into()
}

fn render_conversation_cards(
    state: &EchoUiState,
    target_width: f32,
) -> Element<'_, EchoUiMessage> {
    let mut col = column![].spacing(6);
    if state.conversaciones.is_empty() {
        return container(
            column![
                text(state.tr("Sin conversaciones aún", "No conversations yet"))
                    .size(13)
                    .color(TEXT_PRIMARY),
                text(state.tr(
                    "Añade a tus amigos por @usuario en la pestaña de Vínculos o pulsa \"+ Nuevo\".",
                    "Add friends by @username in the Friends tab or click \"+ New\"."
                ))
                .size(11)
                .color(TEXT_MUTED),
            ]
            .spacing(6)
            .padding([12, 8]),
        )
        .width(Length::Fill)
        .into();
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let preview_max_chars = ((target_width - 110.0) / 6.8).clamp(20.0, 44.0) as usize;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let title_max_chars = ((target_width - 155.0) / 7.5).clamp(14.0, 28.0) as usize;

    let effective_pane = state
        .pending_pane_slide
        .as_ref()
        .map_or(state.active_pane, |p| p.target_pane);
    let effective_conv_id = state
        .pending_chat_slide
        .as_ref()
        .map_or(state.active_conversacion_id.as_str(), |p| {
            p.target_conv_id.as_str()
        });

    let filter_q = state.search_query.trim().to_lowercase();
    let filter_q_no_at = filter_q.trim_start_matches('@');
    let mut matched_count = 0usize;

    for conv in &state.conversaciones {
        if !filter_q.is_empty() {
            let title_match = conv.titulo.to_lowercase().contains(&filter_q);
            let cached_parts_match = state
                .cached_participants_by_conv
                .get(&conv.id)
                .is_some_and(|parts| {
                    parts.iter().any(|p| {
                        p.usuario.nombre.to_lowercase().contains(&filter_q)
                            || (!filter_q_no_at.is_empty()
                                && p.usuario.id_publico.to_lowercase().contains(filter_q_no_at))
                    })
                });
            let active_parts_match = conv.id == state.active_conversacion_id
                && state.participantes.iter().any(|p| {
                    p.usuario.nombre.to_lowercase().contains(&filter_q)
                        || (!filter_q_no_at.is_empty()
                            && p.usuario.id_publico.to_lowercase().contains(filter_q_no_at))
                });
            let friend_handle_match = !conv.es_grupo()
                && !filter_q_no_at.is_empty()
                && state.todos_usuarios.iter().any(|u| {
                    u.nombre.eq_ignore_ascii_case(&conv.titulo)
                        && u.id_publico.to_lowercase().contains(filter_q_no_at)
                });
            if !title_match && !cached_parts_match && !active_parts_match && !friend_handle_match {
                continue;
            }
        }
        matched_count += 1;
        let is_selected = conv.id == effective_conv_id
            && effective_pane == ActiveWorkspacePane::ChatFeed;
        let has_unread = conv.mensajes_no_leidos > 0;

        let initials: String = conv
            .titulo
            .split_whitespace()
            .filter(|w| w.chars().any(char::is_alphanumeric))
            .filter_map(|w| w.chars().next())
            .take(2)
            .collect::<String>()
            .to_uppercase();

        let avatar_base: Element<'_, EchoUiMessage> =
            if let Some(handle) = state.resolve_circular_avatar_handle(conv.url_foto.as_deref()) {
                container(
                    iced_image(handle.clone())
                        .width(Length::Fixed(42.0))
                        .height(Length::Fixed(42.0)),
                )
                .width(Length::Fixed(42.0))
                .height(Length::Fixed(42.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .into()
            } else {
                container(text(initials).size(13).color(Color::WHITE))
                    .width(Length::Fixed(42.0))
                    .height(Length::Fixed(42.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .clip(true)
                    .style(avatar_circle_style(conv.url_foto.as_deref()))
                    .into()
            };

        let avatar_with_dot = stack![
            avatar_base,
            container(
                container(Space::new(Length::Fixed(11.0), Length::Fixed(11.0)))
                    .clip(true)
                    .style(status_dot_badge_style(&conv.estado_id))
            )
            .width(Length::Fixed(42.0))
            .height(Length::Fixed(42.0))
            .align_x(Alignment::End)
            .align_y(Alignment::End),
        ];

        // Single-person icon (1-on-1 DM) or multi-person icon (Group):
        // Illuminates vivid purple when there are unread incoming messages; stays gray otherwise.
        let kind_icon_color = if has_unread {
            UNREAD_PURPLE_BRIGHT
        } else {
            TEXT_ZINC_500
        };
        let kind_icon = if conv.es_grupo() {
            Icon::Users.view(13.0, kind_icon_color)
        } else {
            Icon::User.view(13.0, kind_icon_color)
        };

        let display_title = truncate_with_ellipsis(&conv.titulo, title_max_chars);
        let raw_preview = conv
            .ultimo_mensaje_preview
            .as_deref()
            .unwrap_or_else(|| state.tr("Sin mensajes aún", "No messages yet"));
        let cleaned_preview = format_sidebar_preview(state, raw_preview);
        let short_preview = truncate_with_ellipsis(&cleaned_preview, preview_max_chars);

        let time_label = format_sidebar_timestamp(conv.ultima_actividad.as_deref(), state.now);
        let time_color = if has_unread {
            UNREAD_PURPLE_BRIGHT
        } else {
            TEXT_ZINC_500
        };

        let is_muted_notif = state.is_conversation_muted_now(&conv.id);
        let mut title_row = row![
            text(display_title)
                .size(14)
                .color(TEXT_PRIMARY)
                .wrapping(text::Wrapping::None),
            Space::with_width(6),
            kind_icon,
        ]
        .align_y(Alignment::Center);

        if is_muted_notif {
            title_row = title_row
                .push(Space::with_width(5))
                .push(Icon::BellOff.view(11.0, TEXT_ZINC_500));
        }

        title_row = title_row.push(Space::with_width(Length::Fill));

        if let Some(live_call) = state.active_call_for_conv(&conv.id) {
            let count = live_call.participants.len();
            let call_badge = container(
                row![
                    Icon::Phone.view(10.0, Color::from_rgb(0.655, 0.953, 0.816)),
                    Space::with_width(3),
                    text(format!("{count}"))
                        .size(10)
                        .color(Color::from_rgb(0.655, 0.953, 0.816))
                        .wrapping(text::Wrapping::None),
                ]
                .align_y(Alignment::Center),
            )
            .padding([2, 6])
            .clip(true)
            .style(|_t| container::Style {
                background: Some(iced::Background::Color(composite_over(
                    TOP_NAV_SURFACE,
                    ACCENT_EMERALD_SYNC,
                    0.26,
                ))),
                border: iced::Border {
                    color: composite_over(TOP_NAV_SURFACE, ACCENT_EMERALD_SYNC, 0.65),
                    width: 1.0,
                    radius: 999.0.into(),
                },
                ..container::Style::default()
            });
            title_row = title_row.push(call_badge).push(Space::with_width(6));
        }

        if !time_label.is_empty() {
            title_row = title_row.push(
                text(time_label)
                    .size(11)
                    .color(time_color)
                    .wrapping(text::Wrapping::None),
            );
        }

        let is_ctx_target =
            state.context_menu_highlighted_conv_id() == Some(conv.id.as_str());
        let ctx_glow = if is_ctx_target {
            state.context_menu_spring.value().clamp(0.0, 1.0)
        } else {
            0.0
        };

        let card_btn = button(
            row![
                avatar_with_dot,
                Space::with_width(12),
                column![
                    title_row,
                    text(short_preview)
                        .size(12)
                        .color(if has_unread { TEXT_PRIMARY } else { TEXT_MUTED })
                        .shaping(text::Shaping::Advanced)
                        .wrapping(text::Wrapping::None),
                ]
                .spacing(4)
                .width(Length::Fill),
            ]
            .align_y(Alignment::Center),
        )
        .padding([10, 12])
        .width(Length::Fill)
        .style(move |theme, status| {
            let mut st = list_item_button_style(is_selected)(theme, status);
            if ctx_glow > 0.02 {
                st.background = Some(iced::Background::Color(composite_over(
                    TOP_NAV_SURFACE,
                    INDIGO_400,
                    0.16 * ctx_glow,
                )));
                st.border.color = Color {
                    a: (0.85 * ctx_glow).clamp(0.0, 1.0),
                    ..INDIGO_400
                };
                st.border.width = 1.5;
            }
            st
        })
        .on_press(EchoUiMessage::SelectConversacion(conv.id.clone()));

        let with_context_menu = container(mouse_area(card_btn).on_right_press(
            EchoUiMessage::OpenContextMenu(ContextMenuTarget::Conversation(conv.id.clone())),
        ))
        .id(container::Id::new(format!("conv_card_{}", conv.id)))
        .width(Length::Fill);

        col = col.push(with_context_menu);
    }

    if matched_count == 0 && !filter_q.is_empty() {
        return container(
            column![
                text(state.tr("Sin coincidencias", "No matches"))
                    .size(13)
                    .color(TEXT_PRIMARY),
                text(state.tr(
                    "No hay conversaciones ni usuarios con ese nombre.",
                    "No conversations or users match that search."
                ))
                .size(11)
                .color(TEXT_MUTED),
            ]
            .spacing(4)
            .padding([12, 8]),
        )
        .width(Length::Fill)
        .into();
    }

    col.into()
}

fn format_sidebar_preview(state: &EchoUiState, raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix("GROUP_EVENT|") {
        return rest.to_owned();
    }
    if let Some(rest) = raw.strip_prefix("CALL_LOG|") {
        let secs = rest
            .split('|')
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(1);
        return format!(
            "{} · {}",
            state.tr("Llamada", "Call"),
            crate::state::format_call_duration_human(secs)
        );
    }
    if let Some(idx) = raw.find("VOICE_NOTE|") {
        let rest = &raw[idx + "VOICE_NOTE|".len()..];
        let secs_f = rest
            .split('|')
            .next()
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(0.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let secs = secs_f.round() as u32;
        if secs > 0 {
            return format!(
                "{} ({}:{:02})",
                state.tr("Nota de voz", "Voice note"),
                secs / 60,
                secs % 60
            );
        }
        return state.tr("Nota de voz", "Voice note").to_owned();
    }
    if raw.starts_with("nota_voz_") && raw.contains(".wav") {
        return state.tr("Nota de voz", "Voice note").to_owned();
    }
    raw.to_owned()
}

fn truncate_with_ellipsis(input: &str, max_chars: usize) -> String {
    let mut chars = input.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() && max_chars > 1 {
        let mut trimmed: String = collected.chars().take(max_chars - 1).collect();
        trimmed.push('…');
        trimmed
    } else {
        collected
    }
}

fn top_nav_circle_button<'a>(
    icon: Icon,
    is_active: bool,
    icon_color: Color,
    size_px: f32,
    msg: EchoUiMessage,
) -> Element<'a, EchoUiMessage> {
    button(
        container(icon.view(19.0, icon_color))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .width(Length::Fixed(size_px))
    .height(Length::Fixed(size_px))
    .padding(0)
    .style(nav_icon_button_style(is_active))
    .on_press(msg)
    .into()
}

/// Anti-aliased GPU canvas drawing the smoothly gliding circular focus indicator behind the
/// top navigation pill icons (`Chat`, `Vínculos`, `Calendario`).
struct NavPillFocusCanvas {
    indicator_pos: f32,
    indicator_alpha: f32,
    btn_size: f32,
    gap: f32,
}

impl canvas::Program<EchoUiMessage> for NavPillFocusCanvas {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let alpha = self.indicator_alpha.clamp(0.0, 1.0);
        if alpha <= 0.005 {
            return vec![frame.into_geometry()];
        }

        let stride = self.btn_size + self.gap;
        let cx = self.indicator_pos.mul_add(stride, self.btn_size * 0.5);
        let cy = bounds.height * 0.5;
        let radius = self.btn_size * 0.5;

        let highlight_rgb = composite_over(TOP_NAV_SURFACE, Color::WHITE, 0.12);
        let fill_color = Color {
            a: alpha,
            ..highlight_rgb
        };
        let circle = Path::circle(Point::new(cx, cy), radius);
        frame.fill(&circle, fill_color);

        vec![frame.into_geometry()]
    }
}
