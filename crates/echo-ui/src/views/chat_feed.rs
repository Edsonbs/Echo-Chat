//! Right Main Chat Floating Island (`<section class="flex-1 glass rounded-3xl">`).
//!
//! Features:
//! - Zero-cut responsive in-place send-message spring animation
//! - Anti-aliased circular profile avatars
//! - Full-bleed chat images with `:hover` pointer cursor, subtle format/weight hover footer,
//!   click-to-fullscreen lightbox (with mouse-wheel zoom), and right-click Save/Copy menu
//! - Full Unicode emoji rendering (`Shaping::Advanced`) + built-in categorized Emoji Picker (`Ctrl + .`)
//! - Blue clickable links + rich decorated social cards (YouTube, Instagram, TikTok, Twitter/X)
//! - Seamless `Ctrl + V` image & file pasting from browsers or Explorer.

use echo_domain::message::LinkPlatform;
use echo_storage::models::{MensajeDetail, ParsedAttachment};
use echo_unfurl::{detect_platform, extract_urls_from_text, is_rich_social_platform};
use iced::mouse;
use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path};
use iced::widget::{
    column, container, horizontal_rule, image as iced_image, mouse_area, row, scrollable, stack,
    svg, text, text_input, Space,
};
use crate::tactile_button::button;
use iced::{
    Alignment, Color, ContentFit, Element, Length, Padding, Point, Rectangle, Renderer, Size,
    Theme, Vector,
};

use crate::icons::Icon;
use crate::message::{ActiveWorkspacePane, ContextMenuTarget, EchoUiMessage};
use crate::physics_widgets::{
    hidden_layout_proxy, physics_transform, MorphPopover, MorphPopoverAlign,
};
use crate::responsive::ResponsiveMetrics;
use crate::slide_transition::{slide_transition, SlideAxis};
use crate::state::{format_file_size, EchoUiState, ImageLightboxState, ModalSourceKind};
use crate::vault::LocalDeliveryStatus;
use crate::theme::{
    avatar_circle_style, composite_over, composer_pill_container_style, danger_pill_button_style,
    dark_scrollable_style, floating_input_style, floating_island_style, ghost_text_button_style,
    icon_circle_button_style, incoming_message_bubble_style, indigo_circle_button_style,
    inline_hashtag_button_style, inline_mention_button_style, join_call_green_pill_button_style,
    list_item_button_style,
    own_message_card_style, own_quote_block_style, popover_menu_style, reply_quote_animated_style,
    reply_quote_style, resonance_card_style, sending_flight_bubble_style, status_dot_badge_style,
    status_dot_color, subtle_pill_button_style, subtle_rule_style, today_separator_pill_style,
    transparent_input_style, ACCENT_CRIMSON, ACCENT_EMERALD_SYNC, ACCENT_HARMONIC_AMBER,
    ACCENT_RESONANCE_CYAN, AURA_INDIGO, INDIGO_400, ISLAND_SURFACE, TEXT_MUTED, TEXT_PRIMARY,
    TEXT_ZINC_500, TOP_NAV_SURFACE, ZINC_900,
};
use crate::time_fmt::{format_day_separator, format_message_time, message_calendar_date};

/// Vivid link blue (`#60A5FA`) for all clickable URLs inside chat messages.
const LINK_BLUE: Color = Color::from_rgb(96.0 / 255.0, 165.0 / 255.0, 250.0 / 255.0);
/// YouTube brand red (`#FF2424`).
const BRAND_YOUTUBE: Color = Color::from_rgb(1.0, 0.14, 0.14);
/// Instagram brand magenta (`#E1306C`).
const BRAND_INSTAGRAM: Color = Color::from_rgb(225.0 / 255.0, 48.0 / 255.0, 108.0 / 255.0);
/// TikTok brand cyan (`#00F2EA`).
const BRAND_TIKTOK: Color = Color::from_rgb(0.0, 242.0 / 255.0, 234.0 / 255.0);
/// X / Twitter crisp white-silver (`#E4E4E7`).
const BRAND_TWITTER_X: Color = TEXT_PRIMARY;

use crate::emoji_catalog::EMOJI_CATEGORIES;

/// Renders the right Chat Floating Island (`Length::Fill`) with full responsive adaptation
/// and seamless in-place spring-driven message send animation (zero cut / zero jump).
#[must_use]
pub fn render_chat_workspace(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let metrics = state.responsive();
    let header = render_conversation_header(state, metrics);

    let inset_v = 6.0_f32;
    let inset_h = 2.0_f32;
    let pad_h = (f32::from(metrics.island_pad_h) - inset_h).max(8.0);
    let pad_v = (f32::from(metrics.island_pad_v) - inset_v).max(4.0);
    let chat_slide_progress = state.chat_slide_spring.value().clamp(0.0, 1.0);

    if state.conversaciones.is_empty() || state.active_conversacion().is_none() {
        let empty_welcome = container(
            column![
                Icon::Chat.view(34.0, INDIGO_400),
                text(if state.language == crate::i18n::AppLanguage::Es {
                    format!("¡Bienvenido a Echo, {}!", state.local_user.nombre)
                } else {
                    format!("Welcome to Echo, {}!", state.local_user.nombre)
                })
                .size(20)
                .color(TEXT_PRIMARY),
                text(if state.language == crate::i18n::AppLanguage::Es {
                    format!(
                        "Tu identificador público es @{} — compártelo con tus amigos para que te añadan.",
                        state.local_user.id_publico
                    )
                } else {
                    format!(
                        "Your public handle is @{} — share it with friends so they can add you.",
                        state.local_user.id_publico
                    )
                })
                .size(13)
                .color(TEXT_MUTED),
                Space::with_height(8),
                row![
                    button(
                        row![
                            Icon::UserPlus.view(14.0, Color::WHITE),
                            Space::with_width(6),
                            text(state.tr("Añadir Amigos", "Add Friends")).size(13),
                        ]
                        .align_y(Alignment::Center)
                    )
                    .padding([9, 16])
                    .style(crate::theme::primary_pill_button_style)
                    .on_press(EchoUiMessage::SwitchWorkspacePane(
                        ActiveWorkspacePane::FriendsAndRequests
                    )),
                    button(
                        row![
                            Icon::Plus.view(14.0, INDIGO_400),
                            Space::with_width(6),
                            text(state.tr("Crear Grupo", "Create Group")).size(13),
                        ]
                        .align_y(Alignment::Center)
                    )
                    .padding([9, 16])
                    .style(subtle_pill_button_style(false))
                    .on_press(EchoUiMessage::ToggleNewGroupForm),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            ]
            .spacing(10)
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

        let empty_inner = column![
            header,
            horizontal_rule(1).style(subtle_rule_style),
            empty_welcome,
        ]
        .spacing(10)
        .padding([pad_v, pad_h])
        .width(Length::Fill)
        .height(Length::Fill);

        let slidable_empty = container(slide_transition(
            empty_inner,
            state.chat_slide_snapshot.clone(),
            chat_slide_progress,
            SlideAxis::Vertical,
            state.chat_slide_dir,
        ))
        .id(state.chat_slide_container_id.clone())
        .width(Length::Fill)
        .height(Length::Fill);

        return container(slidable_empty)
            .padding([inset_v, inset_h])
            .width(Length::Fill)
            .height(Length::Fill)
            .clip(true)
            .style(floating_island_style)
            .into();
    }

    let active_flight = state
        .sending_flight
        .as_ref()
        .filter(|f| f.conversacion_id == state.active_conversacion_id);

    let mut messages_col = column![].spacing(14).padding(Padding {
        top: 8.0,
        right: 26.0,
        bottom: 12.0,
        left: f32::from(metrics.island_pad_h),
    });

    let msg_search_q = state.chat_msg_search_query.trim().to_lowercase();
    let visible_msgs: Vec<&MensajeDetail> = if msg_search_q.is_empty() {
        state.mensajes.iter().collect()
    } else {
        state
            .mensajes
            .iter()
            .filter(|m| {
                m.contenido.to_lowercase().contains(&msg_search_q)
                    || m.autor_nombre.to_lowercase().contains(&msg_search_q)
                    || m.parsed_attachment().is_some_and(|a| {
                        a.file_name.to_lowercase().contains(&msg_search_q)
                            || a.caption.to_lowercase().contains(&msg_search_q)
                    })
            })
            .collect()
    };

    if state.mensajes.is_empty() {
        let req_cid = state.active_conversacion_id.clone();
        messages_col = messages_col.push(
            row![
                Space::with_width(Length::Fill),
                column![
                    container(
                        text(state.tr(
                            "Aún no hay mensajes locales en esta conversación.",
                            "No local messages in this conversation yet."
                        ))
                        .size(12)
                        .color(TEXT_MUTED)
                    )
                    .padding([6, 16])
                    .clip(true)
                    .style(today_separator_pill_style),
                    button(
                        row![
                            Icon::Refresh.view(12.0, ACCENT_RESONANCE_CYAN),
                            Space::with_width(6),
                            text(state.tr(
                                "Solicitar historial a los miembros conectados",
                                "Request history from online members"
                            ))
                            .size(11)
                            .color(TEXT_PRIMARY),
                        ]
                        .align_y(Alignment::Center)
                    )
                    .padding([6, 14])
                    .style(subtle_pill_button_style(false))
                    .on_press(EchoUiMessage::RequestConversationHistory(req_cid)),
                ]
                .spacing(8)
                .align_x(Alignment::Center),
                Space::with_width(Length::Fill),
            ]
            .padding([16, 0]),
        );
    } else if visible_msgs.is_empty() {
        messages_col = messages_col.push(
            row![
                Space::with_width(Length::Fill),
                container(
                    row![
                        Icon::Search.view(13.0, TEXT_MUTED),
                        Space::with_width(6),
                        text(format!(
                            "{} \"{}\"",
                            state.tr("No se encontraron mensajes con", "No messages found matching"),
                            state.chat_msg_search_query.trim()
                        ))
                        .size(12)
                        .color(TEXT_MUTED),
                        Space::with_width(8),
                        button(text(state.tr("Limpiar", "Clear")).size(11).color(INDIGO_400))
                            .padding([2, 8])
                            .style(subtle_pill_button_style(false))
                            .on_press(EchoUiMessage::CloseChatMsgSearch),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([6, 14])
                .clip(true)
                .style(today_separator_pill_style),
                Space::with_width(Length::Fill),
            ]
            .padding([16, 0]),
        );
    } else {
        // Pagination header at the top of the feed when older history exists on the server
        let show_load_older = state.active_cluster_filter.is_none()
            && state.chat_msg_search_query.trim().is_empty()
            && state
                .has_more_older_by_conv
                .get(&state.active_conversacion_id)
                .copied()
                .unwrap_or(false);
        if show_load_older {
            let is_loading = state.loading_older_conv.as_deref()
                == Some(state.active_conversacion_id.as_str());
            let conv_id_older = state.active_conversacion_id.clone();
            let older_pill: Element<'_, EchoUiMessage> = if is_loading {
                container(
                    text(state.tr(
                        "Cargando mensajes anteriores...",
                        "Loading older messages..."
                    ))
                        .size(11)
                        .color(TEXT_MUTED),
                )
                .padding([5, 14])
                .clip(true)
                .style(today_separator_pill_style)
                .into()
            } else {
                button(
                    row![
                        Icon::Clock.view(11.0, ACCENT_RESONANCE_CYAN),
                        Space::with_width(6),
                        text(state.tr(
                            "Cargar mensajes más antiguos",
                            "Load older messages"
                        ))
                            .size(11)
                            .color(TEXT_PRIMARY),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([5, 14])
                .style(subtle_pill_button_style(false))
                .on_press(EchoUiMessage::LoadOlderMessages(conv_id_older))
                .into()
            };
            messages_col = messages_col.push(
                row![
                    Space::with_width(Length::Fill),
                    older_pill,
                    Space::with_width(Length::Fill),
                ]
                .padding([4, 0]),
            );
        }

        let mut last_date = None;
        for msg in visible_msgs {
            let msg_date = message_calendar_date(&msg.fecha_envio);
            if msg_date != last_date {
                if let Some(date) = msg_date {
                    let label = format_day_separator(date, state.now);
                    let sep: Element<'_, EchoUiMessage> = row![
                        Space::with_width(Length::Fill),
                        container(text(label).size(11).color(TEXT_MUTED))
                            .padding([4, 16])
                            .clip(true)
                            .style(today_separator_pill_style),
                        Space::with_width(Length::Fill),
                    ]
                    .padding([4, 0])
                    .into();
                    messages_col = messages_col.push(sep);
                }
                last_date = msg_date;
            }

            // Preserve natural spring overshoot (> 1.0) for the curved arrival mini-bounce!
            let flight_progress = active_flight
                .filter(|f| f.message_id == msg.id)
                .map(|f| f.spring.value());

            let row_el = render_message_row(state, msg, metrics, flight_progress);
            messages_col = messages_col.push(row_el);
        }
    }

    let feed_content: Element<'_, EchoUiMessage> =
        if let Some(max_stream_w) = metrics.chat_stream_max_width {
            container(container(messages_col).max_width(max_stream_w).width(Length::Fill))
                .width(Length::Fill)
                .align_x(Alignment::Center)
                .into()
        } else {
            messages_col.width(Length::Fill).into()
        };

    let composer_section = container(render_footer_composer(state, metrics))
        .padding(Padding {
            top: 0.0,
            right: pad_h,
            bottom: pad_v,
            left: pad_h,
        })
        .width(Length::Fill);

    let mut feed_and_composer_col = column![].spacing(10).width(Length::Fill).height(Length::Fill);

    // Optional in-chat E2EE History Sync banners (Incoming offers, active Requester, active/standby Donor)
    if let Some(sync_banner) = render_history_sync_banners(state, pad_h) {
        feed_and_composer_col = feed_and_composer_col.push(sync_banner);
    }

    let feed_and_composer = feed_and_composer_col
        .push(
            scrollable(feed_content)
                .id(state.chat_scroll_id.clone())
                .direction(scrollable::Direction::Vertical(
                    scrollable::Scrollbar::new()
                        .width(6)
                        .margin(2)
                        .scroller_width(5),
                ))
                .on_scroll(|vp| {
                    let max_y = (vp.content_bounds().height - vp.bounds().height).max(0.0);
                    EchoUiMessage::ChatFeedScrolled(vp.absolute_offset().y, max_y)
                })
                .style(dark_scrollable_style)
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .push(composer_section);

    let padded_header = container(header)
        .padding(Padding {
            top: pad_v,
            right: pad_h,
            bottom: 0.0,
            left: pad_h,
        })
        .width(Length::Fill);

    let padded_rule = container(horizontal_rule(1).style(subtle_rule_style))
        .padding([0.0, pad_h])
        .width(Length::Fill);

    let inner_chat = column![padded_header, padded_rule, feed_and_composer]
        .spacing(10)
        .width(Length::Fill)
        .height(Length::Fill);

    let slidable_chat = container(slide_transition(
        inner_chat,
        state.chat_slide_snapshot.clone(),
        chat_slide_progress,
        SlideAxis::Vertical,
        state.chat_slide_dir,
    ))
    .id(state.chat_slide_container_id.clone())
    .width(Length::Fill)
    .height(Length::Fill);

    container(slidable_chat)
        .padding([inset_v, inset_h])
        .width(Length::Fill)
        .height(Length::Fill)
        .clip(true)
        .style(floating_island_style)
        .into()
}

#[allow(clippy::too_many_lines)]
fn render_conversation_header(
    state: &EchoUiState,
    metrics: ResponsiveMetrics,
) -> Element<'_, EchoUiMessage> {
    let conv_opt = state.active_conversacion();
    let conv_title = conv_opt.map_or("Conversación", |c| c.titulo.as_str());
    let conv_color = conv_opt.and_then(|c| c.url_foto.as_deref());
    let conv_estado = conv_opt.map_or("est_online", |c| c.estado_id.as_str());
    let is_group = conv_opt.is_some_and(echo_storage::models::ConversacionSummary::es_grupo);

    let initials: String = conv_title
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase();

    let (status_subtitle, status_color) = if is_group {
        let online_count = state
            .participantes
            .iter()
            .filter(|p| p.usuario.estado_id != "est_offline")
            .count();
        let total = state.participantes.len();
        if online_count > 1 {
            (
                format!("{total} miembros • {online_count} en línea"),
                ACCENT_EMERALD_SYNC,
            )
        } else {
            (
                format!("{total} miembros • {online_count} en línea"),
                TEXT_ZINC_500,
            )
        }
    } else {
        let peer_estado = state
            .participantes
            .iter()
            .find(|p| p.usuario.id != state.local_user.id)
            .map_or(conv_estado, |p| p.usuario.estado_id.as_str());
        match peer_estado {
            "est_online" => ("En línea".to_owned(), ACCENT_EMERALD_SYNC),
            "est_spatial" => ("En Sala 3D".to_owned(), ACCENT_RESONANCE_CYAN),
            "est_idle" => ("Ausente".to_owned(), ACCENT_HARMONIC_AMBER),
            "est_dnd" => ("No molestar".to_owned(), crate::theme::ACCENT_CRIMSON),
            _ => ("Desconectado".to_owned(), TEXT_ZINC_500),
        }
    };

    let btn_sz = if metrics.ultra_compact_header {
        34.0
    } else {
        38.0
    };
    let avatar_sz = if metrics.ultra_compact_header {
        34.0
    } else {
        40.0
    };
    let icon_sz = if metrics.ultra_compact_header {
        15.0
    } else {
        17.0
    };

    let toggle_sidebar_btn = button(
        container(Icon::SidebarToggle.view(icon_sz, TEXT_PRIMARY))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .width(Length::Fixed(btn_sz))
    .height(Length::Fixed(btn_sz))
    .padding(0)
    .style(icon_circle_button_style(!state.left_sidebar_open))
    .on_press(EchoUiMessage::ToggleLeftSidebar);

    let vertical_sep =
        container(Space::new(Length::Fixed(1.0), Length::Fixed(24.0))).style(|_theme| {
            container::Style {
                background: Some(iced::Background::Color(composite_over(
                    ISLAND_SURFACE,
                    Color::WHITE,
                    0.09,
                ))),
                ..container::Style::default()
            }
        });

    let avatar_inner: Element<'_, EchoUiMessage> =
        if let Some(handle) = state.resolve_circular_avatar_handle(conv_color) {
            container(
                iced_image(handle.clone())
                    .width(Length::Fixed(avatar_sz))
                    .height(Length::Fixed(avatar_sz)),
            )
            .width(Length::Fixed(avatar_sz))
            .height(Length::Fixed(avatar_sz))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        } else {
            container(text(initials).size(13).color(Color::WHITE))
                .width(Length::Fixed(avatar_sz))
                .height(Length::Fixed(avatar_sz))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .clip(true)
                .style(avatar_circle_style(conv_color))
                .into()
        };

    let avatar_with_dot = stack![
        avatar_inner,
        container(
            container(Space::new(Length::Fixed(10.0), Length::Fixed(10.0)))
                .clip(true)
                .style(status_dot_badge_style(conv_estado))
        )
        .width(Length::Fixed(avatar_sz))
        .height(Length::Fixed(avatar_sz))
        .align_x(Alignment::End)
        .align_y(Alignment::End),
    ];

    let max_title_chars = if metrics.ultra_compact_header { 16 } else { 34 };
    let display_title = truncate_header_title(conv_title, max_title_chars);

    let title_info_btn: Element<'_, EchoUiMessage> =
        if state.hidden_morph_source == ModalSourceKind::ChatHeaderTitle {
            // Preserve exact pixel footprint while the shared morph layer flies out and back in!
            container(Space::new(
                Length::Fixed(state.modal_origin.width.max(40.0)),
                Length::Fixed(state.modal_origin.height.max(40.0)),
            ))
            .id(state.chat_header_title_id.clone())
            .into()
        } else {
            container(
                button(
                    row![
                        avatar_with_dot,
                        Space::with_width(if metrics.ultra_compact_header { 8 } else { 12 }),
                        column![
                            text(display_title)
                                .size(if metrics.ultra_compact_header { 14 } else { 16 })
                                .color(TEXT_PRIMARY)
                                .wrapping(text::Wrapping::None),
                            text(status_subtitle)
                                .size(11)
                                .color(status_color)
                                .wrapping(text::Wrapping::None),
                        ]
                        .spacing(2),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([4, 6])
                .style(ghost_text_button_style)
                .on_press(EchoUiMessage::ToggleRightInspector),
            )
            .id(state.chat_header_title_id.clone())
            .into()
        };

    let mut right_actions = row![]
        .spacing(if metrics.ultra_compact_header { 4 } else { 8 })
        .align_y(Alignment::Center);

    if let Some(tag) = &state.active_cluster_filter {
        if !metrics.ultra_compact_header {
            right_actions = right_actions.push(
                button(
                    row![
                        Icon::Hash.view(12.0, ACCENT_HARMONIC_AMBER),
                        Space::with_width(4),
                        text(tag).size(12).color(ACCENT_HARMONIC_AMBER),
                        Space::with_width(6),
                        Icon::Close.view(11.0, ACCENT_HARMONIC_AMBER),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([6, 12])
                .style(subtle_pill_button_style(true))
                .on_press(EchoUiMessage::FilterByClusterTag(None)),
            );
        }
    }

    let search_t = state.chat_msg_search_spring.value().clamp(0.0, 1.0);
    let chat_search_widget: Element<'_, EchoUiMessage> = if search_t < 0.04 {
        button(
            container(Icon::Search.view(icon_sz, TEXT_PRIMARY))
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .width(Length::Fixed(btn_sz))
        .height(Length::Fixed(btn_sz))
        .padding(0)
        .style(icon_circle_button_style(false))
        .on_press(EchoUiMessage::ToggleChatMsgSearch)
        .into()
    } else {
        let expanded_w = if metrics.ultra_compact_header {
            150.0_f32
        } else {
            (state.smooth_window_w.value() * 0.21).clamp(185.0, 255.0)
        };
        let cur_w = (btn_sz + (expanded_w - btn_sz) * search_t).max(btn_sz);
        let pill_radius = btn_sz * 0.5;
        let q_trim = state.chat_msg_search_query.trim();
        let search_icon_col = if search_t > 0.35 {
            INDIGO_400
        } else {
            TEXT_PRIMARY
        };

        let mut pill_row = row![
            Icon::Search.view(15.0, search_icon_col),
            Space::with_width(6),
            text_input(
                state.tr("Buscar en el chat...", "Search in chat..."),
                &state.chat_msg_search_query,
            )
                .id(state.chat_msg_search_input_id.clone())
                .on_input(EchoUiMessage::ChatMsgSearchChanged)
                .padding([4, 0])
                .size(12)
                .width(Length::Fill)
                .style(transparent_input_style),
        ]
        .align_y(Alignment::Center);

        if !q_trim.is_empty() && search_t > 0.72 {
            let ql = q_trim.to_lowercase();
            let hits = state
                .mensajes
                .iter()
                .filter(|m| {
                    m.contenido.to_lowercase().contains(&ql)
                        || m.autor_nombre.to_lowercase().contains(&ql)
                        || m.parsed_attachment().is_some_and(|a| {
                            a.file_name.to_lowercase().contains(&ql)
                                || a.caption.to_lowercase().contains(&ql)
                        })
                })
                .count();
            pill_row = pill_row
                .push(Space::with_width(4))
                .push(
                    text(format!("{hits}"))
                        .size(10)
                        .color(if hits > 0 { INDIGO_400 } else { TEXT_ZINC_500 })
                        .wrapping(text::Wrapping::None),
                );
        }

        if search_t > 0.35 {
            pill_row = pill_row.push(
                button(Icon::Close.view(12.0, TEXT_MUTED))
                    .padding([2, 4])
                    .style(ghost_text_button_style)
                    .on_press(EchoUiMessage::CloseChatMsgSearch),
            );
        }

        container(pill_row)
            .padding([0, 10])
            .width(Length::Fixed(cur_w))
            .height(Length::Fixed(btn_sz))
            .align_y(Alignment::Center)
            .clip(true)
            .style(move |_theme| {
                let bg = composite_over(ISLAND_SURFACE, Color::WHITE, 0.055);
                let border_col = composite_over(
                    composite_over(ISLAND_SURFACE, Color::WHITE, 0.11),
                    INDIGO_400,
                    0.38 * search_t,
                );
                container::Style {
                    background: Some(iced::Background::Color(bg)),
                    border: iced::Border {
                        color: border_col,
                        width: 1.0,
                        radius: pill_radius.into(),
                    },
                    ..container::Style::default()
                }
            })
            .into()
    };

    right_actions = right_actions.push(chat_search_widget);

    let active_conv_id = state.active_conversacion_id.clone();
    let ongoing_room = state.active_call_for_conv(&active_conv_id);
    let already_in_this_call = state.is_local_in_call_for_conv(&active_conv_id);

    if already_in_this_call || ongoing_room.is_some() {
        // Unified green "Unirse" / "En llamada" pill button for BOTH groups and 1-to-1 chats:
        // replaces the two separate Voice & Video call buttons so split/duplicate calls NEVER happen!
        let peer_count = ongoing_room.map_or(state.spatial_avatars.len(), |r| r.participants.len());
        let live_dot = container(Space::new(Length::Fixed(7.0), Length::Fixed(7.0)))
            .clip(true)
            .style(move |_t| container::Style {
                background: Some(iced::Background::Color(if already_in_this_call {
                    Color::from_rgb(0.204, 0.827, 0.600)
                } else {
                    Color::from_rgb(0.82, 0.99, 0.90)
                })),
                border: iced::Border {
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.40),
                    width: 1.0,
                    radius: 999.0.into(),
                },
                ..container::Style::default()
            });

        let label = if already_in_this_call {
            if metrics.ultra_compact_header {
                state.tr("En llamada", "In call").to_owned()
            } else if peer_count >= 2 {
                format!("{} · {peer_count}", state.tr("En llamada", "In call"))
            } else {
                state.tr("En llamada", "In call").to_owned()
            }
        } else if metrics.ultra_compact_header || peer_count <= 1 {
            state.tr("Unirse", "Join").to_owned()
        } else {
            format!("{} · {peer_count}", state.tr("Unirse", "Join"))
        };

        let icon_color = if already_in_this_call {
            Color::from_rgb(0.655, 0.953, 0.816)
        } else {
            Color::WHITE
        };

        let join_msg = if already_in_this_call {
            EchoUiMessage::SwitchWorkspacePane(ActiveWorkspacePane::SpatialRoom3D)
        } else {
            EchoUiMessage::JoinExistingCall {
                conversacion_id: active_conv_id,
            }
        };

        let unified_join_btn = button(
            container(
                row![
                    live_dot,
                    Space::with_width(6),
                    Icon::Phone.view(icon_sz - 2.0, icon_color),
                    Space::with_width(6),
                    text(label)
                        .size(if metrics.ultra_compact_header { 12 } else { 13 })
                        .color(icon_color)
                        .wrapping(text::Wrapping::None),
                ]
                .align_y(Alignment::Center),
            )
            .height(Length::Fill)
            .align_y(Alignment::Center),
        )
        .height(Length::Fixed(btn_sz))
        .padding([0, if metrics.ultra_compact_header { 11 } else { 14 }])
        .style(join_call_green_pill_button_style(already_in_this_call))
        .on_press(join_msg);

        right_actions = right_actions.push(unified_join_btn);
    } else {
        let call_3d_btn = button(
            container(Icon::Phone.view(icon_sz, TEXT_PRIMARY))
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .width(Length::Fixed(btn_sz))
        .height(Length::Fixed(btn_sz))
        .padding(0)
        .style(icon_circle_button_style(false))
        .on_press(EchoUiMessage::StartOutgoingCall { with_video: false });

        let video_av1_btn = button(
            container(Icon::Video.view(icon_sz, TEXT_PRIMARY))
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .width(Length::Fixed(btn_sz))
        .height(Length::Fixed(btn_sz))
        .padding(0)
        .style(icon_circle_button_style(false))
        .on_press(EchoUiMessage::StartOutgoingCall { with_video: true });

        right_actions = right_actions.push(call_3d_btn);
        if !metrics.ultra_compact_header {
            right_actions = right_actions.push(video_av1_btn);
        }
    }

    let sep_gap = if metrics.ultra_compact_header { 6 } else { 10 };

    row![
        toggle_sidebar_btn,
        Space::with_width(sep_gap),
        vertical_sep,
        Space::with_width(sep_gap),
        title_info_btn,
        Space::with_width(Length::Fill),
        right_actions,
    ]
    .align_y(Alignment::Center)
    .height(Length::Fixed(if metrics.ultra_compact_header {
        50.0
    } else {
        58.0
    }))
    .into()
}

fn truncate_header_title(title: &str, max_chars: usize) -> String {
    let mut chars = title.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() && max_chars > 1 {
        let mut trimmed: String = collected.chars().take(max_chars - 1).collect();
        trimmed.push('…');
        trimmed
    } else {
        collected
    }
}

fn render_message_row<'a>(
    state: &'a EchoUiState,
    msg: &'a MensajeDetail,
    metrics: ResponsiveMetrics,
    flight_t: Option<f32>,
) -> Element<'a, EchoUiMessage> {
    if let Some(rest) = msg.contenido.strip_prefix("GROUP_EVENT|") {
        let time_label = format_message_time(&msg.fecha_envio);
        return row![
            Space::with_width(Length::Fill),
            container(
                row![
                    container(Icon::Users.view(12.0, ACCENT_RESONANCE_CYAN))
                        .width(Length::Fixed(24.0))
                        .height(Length::Fixed(24.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .clip(true)
                        .style(|_| container::Style {
                            background: Some(iced::Background::Color(composite_over(
                                ISLAND_SURFACE,
                                ACCENT_RESONANCE_CYAN,
                                0.16,
                            ))),
                            border: iced::Border {
                                color: composite_over(ISLAND_SURFACE, ACCENT_RESONANCE_CYAN, 0.38),
                                width: 1.0,
                                radius: 12.0.into(),
                            },
                            ..container::Style::default()
                        }),
                    Space::with_width(8),
                    text(rest).size(12).color(TEXT_PRIMARY),
                    Space::with_width(8),
                    text(time_label).size(10).color(TEXT_ZINC_500),
                ]
                .align_y(Alignment::Center),
            )
            .padding([6, 14])
            .clip(true)
            .style(today_separator_pill_style),
            Space::with_width(Length::Fill),
        ]
        .padding([4, 0])
        .into();
    }

    if let Some(rest) = msg.contenido.strip_prefix("CALL_LOG|") {
        let mut parts = rest.split('|');
        let secs = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(1);
        let peak_users = parts
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(2);
        let dur_label = crate::state::format_call_duration_human(secs);
        let time_label = format_message_time(&msg.fecha_envio);
        let summary = if peak_users > 2 {
            format!("Llamada finalizada · {dur_label} · {peak_users} participantes")
        } else {
            format!("Llamada finalizada · {dur_label}")
        };
        return row![
            Space::with_width(Length::Fill),
            container(
                row![
                    container(Icon::Phone.view(12.0, ACCENT_EMERALD_SYNC))
                        .width(Length::Fixed(24.0))
                        .height(Length::Fixed(24.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .clip(true)
                        .style(|_| container::Style {
                            background: Some(iced::Background::Color(composite_over(
                                ISLAND_SURFACE,
                                ACCENT_EMERALD_SYNC,
                                0.16,
                            ))),
                            border: iced::Border {
                                color: composite_over(ISLAND_SURFACE, ACCENT_EMERALD_SYNC, 0.38),
                                width: 1.0,
                                radius: 12.0.into(),
                            },
                            ..container::Style::default()
                        }),
                    Space::with_width(8),
                    text(summary).size(12).color(TEXT_PRIMARY),
                    Space::with_width(8),
                    text(time_label).size(10).color(TEXT_ZINC_500),
                ]
                .align_y(Alignment::Center),
            )
            .padding([6, 14])
            .clip(true)
            .style(today_separator_pill_style),
            Space::with_width(Length::Fill),
        ]
        .padding([4, 0])
        .into();
    }

    let is_own = msg.id_autor == state.local_user.id;

    if is_own {
        render_outgoing_own_message(state, msg, metrics, flight_t)
    } else {
        render_incoming_peer_message(state, msg, metrics)
    }
}

fn is_pure_image_message(msg: &MensajeDetail) -> bool {
    msg.respuesta_autor_nombre.is_none()
        && msg
            .parsed_attachment()
            .is_some_and(|a| a.is_image && a.caption.trim().is_empty())
}

fn render_incoming_peer_message<'a>(
    state: &'a EchoUiState,
    msg: &'a MensajeDetail,
    metrics: ResponsiveMetrics,
) -> Element<'a, EchoUiMessage> {
    let avatar_initials: String = msg
        .autor_nombre
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase();

    let author_color = state
        .todos_usuarios
        .iter()
        .find(|u| u.id == msg.id_autor)
        .and_then(|u| u.url_foto_perfil.as_deref())
        .or(Some("#38BDF8"));

    let peer_avatar_widget: Element<'a, EchoUiMessage> =
        if let Some(handle) = state.resolve_circular_avatar_handle(author_color) {
            container(
                iced_image(handle.clone())
                    .width(Length::Fixed(32.0))
                    .height(Length::Fixed(32.0)),
            )
            .width(Length::Fixed(32.0))
            .height(Length::Fixed(32.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        } else {
            container(text(avatar_initials).size(11).color(Color::WHITE))
                .width(Length::Fixed(32.0))
                .height(Length::Fixed(32.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .clip(true)
                .style(avatar_circle_style(author_color))
                .into()
        };

    let avatar_btn = mouse_area(
        button(peer_avatar_widget)
            .padding(0)
            .style(ghost_text_button_style)
            .on_press(EchoUiMessage::InspectUserById(msg.id_autor.clone())),
    )
    .on_right_press(EchoUiMessage::OpenContextMenu(ContextMenuTarget::User {
        user_id: msg.id_autor.clone(),
        handle: msg.autor_id_publico.clone(),
    }));

    let author_name_btn = mouse_area(
        button(text(&msg.autor_nombre).size(12).color(TEXT_MUTED))
            .padding([1, 4])
            .style(ghost_text_button_style)
            .on_press(EchoUiMessage::InspectUserById(msg.id_autor.clone())),
    )
    .on_right_press(EchoUiMessage::OpenContextMenu(ContextMenuTarget::User {
        user_id: msg.id_autor.clone(),
        handle: msg.autor_id_publico.clone(),
    }));

    let pure_img = is_pure_image_message(msg);
    let mut bubble_col = column![].spacing(if pure_img { 0 } else { 6 });

    if let (Some(resp_author), Some(resp_text)) = (
        msg.respuesta_autor_nombre.as_deref(),
        msg.respuesta_contenido_preview.as_deref(),
    ) {
        let short_quote: String = clean_quote_snippet(resp_text);
        let quote_box = container(
            column![
                text(resp_author).size(11).color(INDIGO_400),
                text(short_quote)
                    .size(12)
                    .color(TEXT_MUTED)
                    .shaping(text::Shaping::Advanced),
            ]
            .spacing(2),
        )
        .padding([6, 10])
        .width(Length::Fill)
        .clip(true)
        .style(reply_quote_style);

        let clickable_quote: Element<'a, EchoUiMessage> =
            if let Some(ref target_id) = msg.id_mensaje_respondido {
                mouse_area(quote_box)
                    .interaction(mouse::Interaction::Pointer)
                    .on_press(EchoUiMessage::JumpToMessage(target_id.clone()))
                    .into()
            } else {
                quote_box.into()
            };
        bubble_col = bubble_col.push(clickable_quote);
    }

    bubble_col = bubble_col.push(render_message_content_or_attachment(state, msg, metrics));

    let is_highlighted = state
        .highlighted_message
        .as_ref()
        .is_some_and(|(hid, t)| hid == &msg.id && t.elapsed().as_secs_f32() < 2.2);
    let is_ctx_target = state.context_menu_highlighted_msg_id() == Some(msg.id.as_str());
    let ctx_glow = if is_ctx_target {
        state.context_menu_spring.value().clamp(0.0, 1.0)
    } else {
        0.0
    };

    let bubble_container = container(bubble_col)
        .id(container::Id::new(format!("msg_bubble_{}", msg.id)))
        .padding(if pure_img { [0, 0] } else { [11, 14] })
        .max_width(metrics.chat_bubble_max_width)
        .clip(true)
        .style(move |t| {
            let mut st = incoming_message_bubble_style(t);
            if is_highlighted {
                st.border.color = ACCENT_RESONANCE_CYAN;
                st.border.width = 2.0;
            } else if ctx_glow > 0.02 {
                st.border.color = Color {
                    a: (0.90 * ctx_glow).clamp(0.0, 1.0),
                    ..INDIGO_400
                };
                st.border.width = 1.8;
            }
            st
        });

    let bubble: Element<'a, EchoUiMessage> = if pure_img {
        bubble_container.into()
    } else {
        mouse_area(bubble_container)
            .on_right_press(EchoUiMessage::OpenContextMenu(ContextMenuTarget::Message(
                msg.id.clone(),
            )))
            .into()
    };

    let reply_btn = button(
        container(Icon::Reply.view(13.0, TEXT_ZINC_500))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .width(Length::Fixed(28.0))
    .height(Length::Fixed(28.0))
    .padding(0)
    .style(icon_circle_button_style(false))
    .on_press(EchoUiMessage::SetReplyTarget(Some(msg.id.clone())));

    let bubble_and_reply = row![bubble, Space::with_width(6), reply_btn].align_y(Alignment::Center);
    let avatar_and_bubble =
        row![avatar_btn, Space::with_width(10), bubble_and_reply].align_y(Alignment::End);

    let left_block = column![
        row![Space::with_width(42), author_name_btn],
        avatar_and_bubble,
        row![
            Space::with_width(46),
            text(format_message_time(&msg.fecha_envio))
                .size(10)
                .color(TEXT_ZINC_500)
        ],
    ]
    .spacing(3);

    row![left_block, Space::with_width(Length::Fill)]
        .width(Length::Fill)
        .into()
}

/// Renders the local user's outgoing message. When `flight_t` is `Some(t)` (`0.0 -> 1.0`),
fn build_own_message_bubble_col<'a>(
    state: &'a EchoUiState,
    msg: &'a MensajeDetail,
    metrics: ResponsiveMetrics,
    interactive_quote: bool,
) -> iced::widget::Column<'a, EchoUiMessage> {
    let pure_img = is_pure_image_message(msg);
    let mut bubble_col = column![].spacing(if pure_img { 0 } else { 6 });

    if let (Some(resp_author), Some(resp_text)) = (
        msg.respuesta_autor_nombre.as_deref(),
        msg.respuesta_contenido_preview.as_deref(),
    ) {
        let short_quote: String = clean_quote_snippet(resp_text);
        let quote_box = container(
            column![
                text(resp_author).size(11).color(INDIGO_400),
                text(short_quote)
                    .size(12)
                    .color(TEXT_MUTED)
                    .shaping(text::Shaping::Advanced),
            ]
            .spacing(2),
        )
        .padding([6, 10])
        .width(Length::Fill)
        .clip(true)
        .style(own_quote_block_style);

        let quote_el: Element<'a, EchoUiMessage> = if interactive_quote {
            if let Some(ref target_id) = msg.id_mensaje_respondido {
                mouse_area(quote_box)
                    .interaction(mouse::Interaction::Pointer)
                    .on_press(EchoUiMessage::JumpToMessage(target_id.clone()))
                    .into()
            } else {
                quote_box.into()
            }
        } else {
            quote_box.into()
        };
        bubble_col = bubble_col.push(quote_el);
    }

    bubble_col.push(render_message_content_or_attachment(state, msg, metrics))
}

/// Renders an outgoing message. While `flight_t` is `Some(_)`, the settled destination row is
/// wrapped in [`hidden_layout_proxy`] so it reserves exact layout space AND answers
/// `container::visible_bounds("msg_bubble_{id}")` while the unclipped root overlay
/// (`render_sending_flight_overlay`) glides the bubble smoothly along a Bézier arc from the
/// exact composer text input straight into its destination slot with zero clipping or jump!
fn render_outgoing_own_message<'a>(
    state: &'a EchoUiState,
    msg: &'a MensajeDetail,
    metrics: ResponsiveMetrics,
    flight_t: Option<f32>,
) -> Element<'a, EchoUiMessage> {
    let pure_img = is_pure_image_message(msg);
    let bubble_col = build_own_message_bubble_col(state, msg, metrics, true);

    let is_highlighted = state
        .highlighted_message
        .as_ref()
        .is_some_and(|(hid, t)| hid == &msg.id && t.elapsed().as_secs_f32() < 2.2);
    let is_ctx_target = state.context_menu_highlighted_msg_id() == Some(msg.id.as_str());
    let ctx_glow = if is_ctx_target {
        state.context_menu_spring.value().clamp(0.0, 1.0)
    } else {
        0.0
    };

    let styled_bubble = container(bubble_col)
        .id(container::Id::new(format!("msg_bubble_{}", msg.id)))
        .padding(if pure_img { [0, 0] } else { [11, 14] })
        .max_width(metrics.chat_bubble_max_width)
        .clip(true)
        .style(move |t| {
            let mut st = own_message_card_style(t);
            if is_highlighted {
                st.border.color = ACCENT_RESONANCE_CYAN;
                st.border.width = 2.0;
            } else if ctx_glow > 0.02 {
                st.border.color = Color {
                    a: (0.95 * ctx_glow).clamp(0.0, 1.0),
                    ..ACCENT_RESONANCE_CYAN
                };
                st.border.width = 1.8;
            }
            st
        });

    let bubble: Element<'a, EchoUiMessage> = if pure_img {
        styled_bubble.into()
    } else {
        mouse_area(styled_bubble)
            .on_right_press(EchoUiMessage::OpenContextMenu(ContextMenuTarget::Message(
                msg.id.clone(),
            )))
            .into()
    };

    let reply_btn = button(
        container(Icon::Reply.view(13.0, TEXT_ZINC_500))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .width(Length::Fixed(28.0))
    .height(Length::Fixed(28.0))
    .padding(0)
    .style(icon_circle_button_style(false))
    .on_press(EchoUiMessage::SetReplyTarget(Some(msg.id.clone())));

    let delivery_status = if msg.id.starts_with("optimistic_") {
        Some(&LocalDeliveryStatus::Pending)
    } else {
        state.message_delivery_status(&msg.id)
    };

    let mut meta_row = row![text(format_message_time(&msg.fecha_envio))
        .size(10)
        .color(TEXT_ZINC_500)]
    .spacing(5)
    .align_y(Alignment::Center);

    let mut expired_badge: Option<Element<'a, EchoUiMessage>> = None;
    match delivery_status {
        Some(LocalDeliveryStatus::Pending) => {
            meta_row = meta_row.push(Icon::Clock.view(10.0, TEXT_ZINC_500));
        }
        Some(LocalDeliveryStatus::Delivered) => {
            meta_row = meta_row.push(Icon::Check.view(11.0, ACCENT_EMERALD_SYNC));
        }
        Some(LocalDeliveryStatus::Expired(who)) => {
            meta_row = meta_row.push(Icon::AlertTriangle.view(11.0, ACCENT_CRIMSON));
            let err_txt = if state.language == crate::i18n::AppLanguage::En {
                if who.trim().is_empty() {
                    "Delivery failed · Expired after 30 days offline".to_owned()
                } else {
                    format!("Not delivered to {who} · Expired after 30 days")
                }
            } else if who.trim().is_empty() {
                "Error al entregar · Expiró tras 30 días sin conexión".to_owned()
            } else {
                format!("No entregado a {who} · Expiró tras 30 días")
            };
            expired_badge = Some(
                container(
                    row![
                        Icon::AlertTriangle.view(11.0, ACCENT_CRIMSON),
                        Space::with_width(5),
                        text(err_txt).size(10).color(ACCENT_CRIMSON),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([3, 9])
                .clip(true)
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(composite_over(
                        ISLAND_SURFACE,
                        ACCENT_CRIMSON,
                        0.16,
                    ))),
                    border: iced::Border {
                        color: composite_over(ISLAND_SURFACE, ACCENT_CRIMSON, 0.45),
                        width: 1.0,
                        radius: 999.0.into(),
                    },
                    ..container::Style::default()
                })
                .into(),
            );
        }
        Some(LocalDeliveryStatus::Deleted) | None => {}
    }

    let mut right_col = column![
        row![reply_btn, Space::with_width(6), bubble].align_y(Alignment::Center),
        meta_row,
    ]
    .spacing(3)
    .align_x(Alignment::End);

    if let Some(badge) = expired_badge {
        right_col = right_col.push(badge);
    }

    let right_el: Element<'a, EchoUiMessage> = if flight_t.is_some() {
        hidden_layout_proxy(right_col)
    } else {
        right_col.into()
    };

    row![Space::with_width(Length::Fill), right_el]
        .width(Length::Fill)
        .into()
}

/// Renders the unclipped, sub-pixel GPU curved flight overlay carrying a newly sent message
/// smoothly from the exact composer `text_input` rectangle straight into its exact destination
/// bubble rectangle (works identically whether the chat is brand-new/empty or full!).
#[must_use]
pub fn render_sending_flight_overlay(state: &EchoUiState) -> Option<Element<'_, EchoUiMessage>> {
    if state.active_pane != ActiveWorkspacePane::ChatFeed {
        return None;
    }
    let flight = state.sending_flight.as_ref()?;
    if flight.conversacion_id != state.active_conversacion_id {
        return None;
    }
    let msg = state.mensajes.iter().find(|m| m.id == flight.message_id)?;
    let src = flight.src_rect.or(state.last_composer_rect)?;
    let metrics = state.responsive();
    let pure_img = is_pure_image_message(msg);
    let bubble_col = build_own_message_bubble_col(state, msg, metrics, false);

    let (cur_x, cur_y, scale, uc, fixed_size) = if flight.bounds_ready {
        let dst = flight.dst_rect?;
        let u = flight.spring.value();
        let uc = u.clamp(0.0, 1.0);

        // Align the bubble's inner text (left padding 14px) pixel-for-pixel with the
        // composer text_input's inner text (left padding 8px) at launch (`u = 0.0`).
        let p0_x = (src.x - 6.0).max(8.0);
        let max_p0_y = (state.window_height - dst.height - 8.0).max(8.0);
        let p0_y = (src.y + (src.height - dst.height) * 0.5).clamp(8.0, max_p0_y);

        // Graceful quadratic Bézier control point sweeping right and soaring smoothly upward
        // from the composer input bar straight into the right-aligned bubble column.
        let dx = dst.x - p0_x;
        let dy = dst.y - p0_y;
        let max_ctrl_x = (state.window_width - dst.width - 8.0).max(dst.x);
        let ctrl_x = (p0_x + dx * 0.82 + 24.0)
            .min(dst.x + 28.0)
            .min(max_ctrl_x);
        let ctrl_y = p0_y + dy * 0.34;

        let inv = 1.0 - u;
        let cur_x = inv * inv * p0_x + 2.0 * inv * u * ctrl_x + u * u * dst.x;
        let cur_y = inv * inv * p0_y + 2.0 * inv * u * ctrl_y + u * u * dst.y;
        let scale = 0.96 + 0.04 * uc + 0.022 * (uc * std::f32::consts::PI).sin();
        (cur_x, cur_y, scale, uc, Some((dst.width, dst.height)))
    } else {
        // 1-frame launch preview directly over the composer text input while `dst_rect` is measured
        // so there is ZERO blink when pressing Enter!
        let p0_x = (src.x - 6.0).max(8.0);
        let p0_y = (src.y - 3.0).max(8.0);
        (p0_x, p0_y, 0.96, 0.0, None)
    };

    let mut flying_bubble = container(bubble_col)
        .padding(if pure_img { [0, 0] } else { [11, 14] })
        .max_width(metrics.chat_bubble_max_width)
        .clip(true)
        .style(sending_flight_bubble_style(uc));
    if let Some((w, h)) = fixed_size {
        flying_bubble = flying_bubble
            .width(Length::Fixed(w))
            .height(Length::Fixed(h));
    }

    let transformed = physics_transform(flying_bubble, Vector::new(cur_x, cur_y), scale);
    Some(
        container(transformed)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Start)
            .align_y(Alignment::Start)
            .into(),
    )
}

fn render_message_content_or_attachment<'a>(
    state: &'a EchoUiState,
    msg: &'a MensajeDetail,
    metrics: ResponsiveMetrics,
) -> Element<'a, EchoUiMessage> {
    if msg.is_deleted_tombstone() {
        return row![
            Icon::Trash.view(12.0, TEXT_ZINC_500),
            Space::with_width(6),
            text(&msg.contenido).size(12).color(TEXT_ZINC_500),
        ]
        .align_y(Alignment::Center)
        .into();
    }
    if let Some(att) = msg.parsed_attachment() {
        render_real_attachment_widget(state, &msg.id, att, metrics)
    } else {
        let mut content_col = column![render_inline_rich_message_body(&msg.contenido)].spacing(8);

        // Render rich decorated social preview cards for YouTube, Instagram, TikTok, and Twitter/X links
        let social_urls: Vec<String> = extract_urls_from_text(&msg.contenido)
            .into_iter()
            .filter(|u| is_rich_social_platform(u))
            .take(2)
            .collect();

        for url in social_urls {
            content_col = content_col.push(render_social_preview_card(state, &url, metrics));
        }

        content_col.into()
    }
}

/// Renders either a full-bleed interactive image (no "Abrir archivo" button, subtle hover badge,
/// pointer cursor, left-click fullscreen lightbox, right-click Save/Copy menu) or a document card.
fn render_real_attachment_widget<'a>(
    state: &'a EchoUiState,
    msg_id: &str,
    att: ParsedAttachment,
    metrics: ResponsiveMetrics,
) -> Element<'a, EchoUiMessage> {
    let size_label = format_file_size(att.size_bytes);
    let format_label = att.format_label();
    let resolved_path = if att.file_path.starts_with("/api/v1/attachments/") {
        state
            .attachment_cache
            .get(&att.file_path)
            .map_or_else(|| att.file_path.clone(), |p| p.display().to_string())
    } else {
        att.file_path.clone()
    };

    if att.is_image {
        let is_hovered = state.hovered_image_msg_id.as_deref() == Some(msg_id);
        let img_w = metrics.attachment_image_width();
        let path_ref = std::path::Path::new(&resolved_path);
        let is_svg = format_label == "SVG";
        let is_gif = format_label == "GIF";
        let is_ext_only = format_label == "HEIC" || format_label == "JPEG-XL";

        let gif_frame_opt = if is_gif {
            state
                .gif_animations
                .get(&resolved_path)
                .and_then(|opt| opt.as_ref())
                .and_then(|anim| {
                    let elapsed = u64::try_from(state.gif_epoch.elapsed().as_millis()).unwrap_or(0);
                    anim.frame_at(elapsed).cloned()
                })
        } else {
            None
        };

        let visual: Element<'a, EchoUiMessage> = if let Some(gif_handle) = gif_frame_opt {
            iced_image(gif_handle)
                .width(Length::Fixed(img_w))
                .into()
        } else if is_svg && path_ref.exists() {
            svg(svg::Handle::from_path(&resolved_path))
                .width(Length::Fixed(img_w))
                .height(Length::Fixed((img_w * 0.72).clamp(140.0, 320.0)))
                .content_fit(ContentFit::Contain)
                .into()
        } else if let Some(rounded_handle) = state
            .rounded_image_handles
            .get(&resolved_path)
            .and_then(|opt| opt.as_ref())
        {
            iced_image(rounded_handle.clone())
                .width(Length::Fixed(img_w))
                .into()
        } else if !is_ext_only && path_ref.exists() {
            iced_image(iced_image::Handle::from_path(&resolved_path))
                .width(Length::Fixed(img_w))
                .into()
        } else {
            container(
                column![
                    Icon::Image.view(30.0, ACCENT_RESONANCE_CYAN),
                    text(att.file_name.clone())
                        .size(12)
                        .color(TEXT_PRIMARY)
                        .shaping(text::Shaping::Advanced),
                    text(format!("{format_label} • {size_label}"))
                        .size(11)
                        .color(TEXT_MUTED),
                ]
                .spacing(6)
                .align_x(Alignment::Center)
                .padding([22, 18]),
            )
            .width(Length::Fixed(img_w))
            .align_x(Alignment::Center)
            .style(resonance_card_style)
            .into()
        };

        let is_lightbox_source = state
            .image_lightbox
            .as_ref()
            .is_some_and(|lb| lb.bounds_ready && lb.source_msg_id.as_deref() == Some(msg_id));

        // Subtle translucent bottom hover strip showing weight & image format (e.g. "PNG • 1.4 MB")
        let layered: Element<'a, EchoUiMessage> = if is_hovered && !is_lightbox_source {
            let hover_footer = container(
                container(
                    row![
                        text(format!("{format_label} • {size_label}"))
                            .size(11)
                            .color(Color::WHITE),
                        Space::with_width(Length::Fill),
                        Icon::Maximize.view(11.0, Color::WHITE),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([5, 12])
                .width(Length::Fill)
                .style(|_t| container::Style {
                    background: Some(iced::Background::Color(Color::from_rgba(
                        0.04, 0.04, 0.06, 0.78,
                    ))),
                    border: iced::Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: iced::border::Radius {
                            top_left: 0.0,
                            top_right: 0.0,
                            bottom_right: 18.0,
                            bottom_left: 18.0,
                        },
                    },
                    ..container::Style::default()
                }),
            )
            .width(Length::Fixed(img_w))
            .height(Length::Fill)
            .align_y(Alignment::End);

            stack![visual, hover_footer].into()
        } else {
            visual
        };

        let img_box = container(layered)
            .id(ImageLightboxState::container_id_for(msg_id))
            .clip(true);

        let interactive_img: Element<'a, EchoUiMessage> = if is_lightbox_source {
            // Keep 100% exact layout geometry & live `visible_bounds` while hiding the painted thumbnail
            // so the shared-element zoom-in / zoom-out visibly lifts out of and lands back into this slot!
            hidden_layout_proxy(img_box)
        } else {
            mouse_area(img_box)
                .interaction(mouse::Interaction::Pointer)
                .on_enter(EchoUiMessage::SetHoveredImage(Some(msg_id.to_owned())))
                .on_exit(EchoUiMessage::SetHoveredImage(None))
                .on_press(EchoUiMessage::OpenImageLightbox {
                    file_path: resolved_path.clone(),
                    file_name: att.file_name.clone(),
                    size_bytes: att.size_bytes,
                    format_label,
                    source_msg_id: Some(msg_id.to_owned()),
                })
                .on_right_press(EchoUiMessage::OpenContextMenu(ContextMenuTarget::Image {
                    file_path: resolved_path,
                    file_name: att.file_name,
                    msg_id: Some(msg_id.to_owned()),
                }))
                .into()
        };

        if att.caption.trim().is_empty() {
            return interactive_img;
        }
        return column![
            interactive_img,
            container(render_inline_rich_message_body(&att.caption)).padding([6, 10]),
        ]
        .spacing(4)
        .into();
    }

    // Playable inline Voice Note / WAV Audio Player right inside the chat bubble!
    if att.is_voice_or_audio() {
        let meta = att.voice_note_meta();
        let (dur_secs, sr_hz, bits, bars) = meta.unwrap_or_else(|| {
            (
                0.0,
                48_000,
                24,
                vec![
                    0.22, 0.45, 0.72, 0.54, 0.85, 0.61, 0.35, 0.78, 0.92, 0.58, 0.40, 0.66, 0.88,
                    0.50, 0.32, 0.74, 0.62, 0.44, 0.80, 0.55, 0.36, 0.68, 0.48, 0.28,
                ],
            )
        });
        let playback_opt = state
            .active_voice_playback
            .as_ref()
            .filter(|p| p.msg_id == msg_id);
        let is_playing = playback_opt.is_some_and(|p| p.is_playing);
        let has_progress = playback_opt.is_some_and(|p| p.progress > 0.001);
        let progress = playback_opt.map_or(0.0, |p| p.progress);
        let display_secs = playback_opt.map_or(dur_secs, |p| p.elapsed_secs);
        let total_secs = playback_opt.map_or(dur_secs, |p| p.total_secs.max(dur_secs));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let disp_u = display_secs.round() as u32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let tot_u = total_secs.round() as u32;
        let time_label = if is_playing || has_progress {
            format!(
                "{}:{:02} / {}:{:02}",
                disp_u / 60,
                disp_u % 60,
                tot_u / 60,
                tot_u % 60
            )
        } else if tot_u > 0 {
            format!("{}:{:02}", tot_u / 60, tot_u % 60)
        } else {
            size_label
        };
        let sr_label = if sr_hz == 44_100 {
            "44.1 kHz".to_owned()
        } else {
            format!("{} kHz", sr_hz / 1000)
        };
        let ready_local = std::path::Path::new(&resolved_path).exists();
        let play_btn = button(
            container(if is_playing {
                Icon::Pause.view(15.0, Color::WHITE)
            } else {
                Icon::Play.view(15.0, Color::WHITE)
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        )
        .width(Length::Fixed(36.0))
        .height(Length::Fixed(36.0))
        .padding(0)
        .style(indigo_circle_button_style)
        .on_press(EchoUiMessage::TogglePlayVoiceNote {
            msg_id: msg_id.to_owned(),
            file_path: resolved_path.clone(),
        });

        let speed_label = format_voice_speed_label(state.voice_playback_speed);
        let speed_active = (state.voice_playback_speed - 1.0).abs() > 0.01;
        let speed_btn = button(
            text(speed_label)
                .size(11)
                .color(if speed_active {
                    ACCENT_RESONANCE_CYAN
                } else {
                    TEXT_PRIMARY
                })
                .wrapping(text::Wrapping::None),
        )
        .padding([4, 9])
        .style(subtle_pill_button_style(speed_active))
        .on_press(EchoUiMessage::CycleVoicePlaybackSpeed);

        let wave_w = (metrics.chat_bubble_max_width - 190.0).clamp(140.0, 240.0);
        let waveform = Canvas::new(VoiceWaveformCanvas {
            bars: if bars.is_empty() {
                vec![0.25, 0.5, 0.75, 0.45, 0.8, 0.6, 0.35, 0.7, 0.5, 0.3]
            } else {
                bars
            },
            progress,
            is_recording: false,
            seek_target: if ready_local {
                Some((msg_id.to_owned(), resolved_path))
            } else {
                None
            },
        })
        .width(Length::Fixed(wave_w))
        .height(Length::Fixed(34.0));

        return column![
            row![
                play_btn,
                Space::with_width(10),
                column![
                    row![waveform, Space::with_width(8), speed_btn]
                        .align_y(Alignment::Center),
                    row![
                        text(if ready_local {
                            time_label
                        } else {
                            "Descargando audio...".to_owned()
                        })
                        .size(11)
                        .color(ACCENT_RESONANCE_CYAN),
                        Space::with_width(Length::Fill),
                        text(format!("{sr_label} • {bits} bits"))
                            .size(10)
                            .color(TEXT_MUTED),
                    ]
                    .width(Length::Fixed(wave_w + 54.0))
                    .align_y(Alignment::Center),
                ]
                .spacing(4),
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(4)
        .into();
    }

    // Non-image document attachment keeps the safe download-only document card
    // (NEVER auto-downloaded, NEVER executed on the local PC).
    let remote_url = att.file_path.clone();
    let save_name = att.file_name.clone();
    let mut col = column![container(
        row![
            container(Icon::FileText.view(18.0, INDIGO_400))
                .width(Length::Fixed(34.0))
                .height(Length::Fixed(34.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            Space::with_width(8),
            column![
                text(att.file_name).size(13).color(TEXT_PRIMARY),
                text(format!("{size_label} • Solo descarga segura"))
                    .size(11)
                    .color(TEXT_MUTED),
            ]
            .spacing(2),
            Space::with_width(14),
            button(
                row![
                    Icon::Download.view(13.0, ACCENT_RESONANCE_CYAN),
                    Space::with_width(5),
                    text("Guardar archivo").size(11),
                ]
                .align_y(Alignment::Center)
            )
            .padding([6, 10])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::SaveAttachmentFromServer {
                remote_url,
                file_name: save_name,
            }),
        ]
        .align_y(Alignment::Center),
    )
    .padding([8, 12])
    .clip(true)
    .style(resonance_card_style)]
    .spacing(8);

    if !att.caption.trim().is_empty() {
        col = col.push(render_inline_rich_message_body(&att.caption));
    }

    col.into()
}

/// Renders a decorated rich preview card for YouTube, Instagram, TikTok, and Twitter/X links
/// displaying the official brand logo, accent bar, title/author, and cached thumbnail preview.
fn render_social_preview_card<'a>(
    state: &'a EchoUiState,
    url: &str,
    metrics: ResponsiveMetrics,
) -> Element<'a, EchoUiMessage> {
    let platform = detect_platform(url);
    let (brand_icon, brand_name, brand_color) = match platform {
        LinkPlatform::YouTube => (Icon::YouTube, "YouTube", BRAND_YOUTUBE),
        LinkPlatform::Instagram => (Icon::Instagram, "Instagram", BRAND_INSTAGRAM),
        LinkPlatform::TikTok => (Icon::TikTok, "TikTok", BRAND_TIKTOK),
        LinkPlatform::TwitterX => (Icon::TwitterX, "X / Twitter", BRAND_TWITTER_X),
        LinkPlatform::GenericWeb => (Icon::ExternalLink, "Enlace", LINK_BLUE),
    };

    let card_opt = state.link_previews.get(url).and_then(|o| o.as_ref());
    let title = card_opt.map_or_else(
        || format!("Abrir publicación en {brand_name}"),
        |c| c.title.clone(),
    );
    let author_opt = card_opt.and_then(|c| c.author.clone());
    let thumb_path_opt = card_opt
        .and_then(|c| c.thumbnail_path.as_ref())
        .filter(|p| p.exists());

    let card_w = (metrics.chat_bubble_max_width - 36.0).clamp(220.0, 380.0);
    let thumb_w = (card_w - 20.0).max(180.0);
    let thumb_h = (thumb_w * 9.0 / 16.0).clamp(115.0, 200.0);

    let mut header_row = row![
        brand_icon.view(15.0, brand_color),
        Space::with_width(6),
        text(brand_name).size(11).color(brand_color),
    ]
    .align_y(Alignment::Center);

    if let Some(author) = author_opt {
        header_row = header_row
            .push(Space::with_width(6))
            .push(text(format!("• {author}")).size(11).color(TEXT_MUTED));
    }
    header_row = header_row
        .push(Space::with_width(Length::Fill))
        .push(Icon::ExternalLink.view(11.0, TEXT_ZINC_500));

    let mut inner_col = column![
        header_row,
        text(title)
            .size(12)
            .color(TEXT_PRIMARY)
            .shaping(text::Shaping::Advanced),
    ]
    .spacing(6);

    if let Some(thumb) = thumb_path_opt {
        inner_col = inner_col.push(
            container(
                iced_image(iced_image::Handle::from_path(thumb))
                    .width(Length::Fixed(thumb_w))
                    .height(Length::Fixed(thumb_h))
                    .content_fit(ContentFit::Contain),
            )
            .width(Length::Fixed(thumb_w))
            .height(Length::Fixed(thumb_h))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .clip(true)
            .style(|_t| container::Style {
                background: Some(iced::Background::Color(Color::from_rgb(0.05, 0.05, 0.07))),
                border: iced::Border {
                    color: composite_over(ZINC_900, Color::WHITE, 0.08),
                    width: 1.0,
                    radius: 10.0.into(),
                },
                ..container::Style::default()
            }),
        );
    }

    let brand_border_col = composite_over(ZINC_900, brand_color, 0.45);
    let card = container(inner_col)
        .padding([9, 10])
        .width(Length::Fixed(card_w))
        .clip(true)
        .style(move |_t| container::Style {
            background: Some(iced::Background::Color(ZINC_900)),
            text_color: Some(TEXT_PRIMARY),
            border: iced::Border {
                color: brand_border_col,
                width: 1.25,
                radius: 14.0.into(),
            },
            ..container::Style::default()
        });

    mouse_area(card)
        .interaction(mouse::Interaction::Pointer)
        .on_press(EchoUiMessage::OpenExternalUrl(url.to_owned()))
        .into()
}

/// Parses `contenido` word-by-word and renders an inline wrapping paragraph with full Unicode emoji
/// shaping (`Shaping::Advanced`), clickable blue links (`http://`/`https://`), `#hashtags`, and `@mentions`.
fn render_inline_rich_message_body<'a>(contenido: &str) -> Element<'a, EchoUiMessage> {
    let mut inline_items: Vec<Element<'a, EchoUiMessage>> = Vec::new();
    let mut plain_buffer = String::new();

    for raw_word in contenido.split_whitespace() {
        let trimmed_punct = raw_word.trim_end_matches(['.', ',', '!', '?', ';', ':']);
        let trailing_punct = &raw_word[trimmed_punct.len()..];
        let url_clean = raw_word
            .trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\''))
            .trim_end_matches(['.', ',', '!', '?', ';']);

        if (url_clean.starts_with("https://") || url_clean.starts_with("http://"))
            && url::Url::parse(url_clean).is_ok()
        {
            if !plain_buffer.is_empty() {
                inline_items.push(
                    text(std::mem::take(&mut plain_buffer))
                        .size(14)
                        .color(TEXT_PRIMARY)
                        .shaping(text::Shaping::Advanced)
                        .into(),
                );
            }
            let target_url = url_clean.to_owned();
            let display_url = url_clean.to_owned();
            let link_btn = mouse_area(
                button(
                    text(display_url)
                        .size(13)
                        .color(LINK_BLUE)
                        .shaping(text::Shaping::Advanced),
                )
                .padding([1, 3])
                .style(ghost_text_button_style)
                .on_press(EchoUiMessage::OpenExternalUrl(target_url)),
            )
            .interaction(mouse::Interaction::Pointer);
            inline_items.push(link_btn.into());
        } else if trimmed_punct.starts_with('#') && trimmed_punct.len() > 1 {
            if !plain_buffer.is_empty() {
                inline_items.push(
                    text(std::mem::take(&mut plain_buffer))
                        .size(14)
                        .color(TEXT_PRIMARY)
                        .shaping(text::Shaping::Advanced)
                        .into(),
                );
            }
            let tag_str = trimmed_punct.to_lowercase();
            let display_token = trimmed_punct.to_owned();
            inline_items.push(
                button(text(display_token).size(13).color(INDIGO_400))
                    .padding([1, 6])
                    .style(inline_hashtag_button_style)
                    .on_press(EchoUiMessage::FilterByClusterTag(Some(tag_str)))
                    .into(),
            );
            if !trailing_punct.is_empty() {
                plain_buffer.push_str(trailing_punct);
            }
        } else if trimmed_punct.starts_with('@') && trimmed_punct.len() > 1 {
            if !plain_buffer.is_empty() {
                inline_items.push(
                    text(std::mem::take(&mut plain_buffer))
                        .size(14)
                        .color(TEXT_PRIMARY)
                        .shaping(text::Shaping::Advanced)
                        .into(),
                );
            }
            let clean_handle = trimmed_punct.trim_start_matches('@').to_lowercase();
            let display_token = trimmed_punct.to_owned();
            let mention_btn = button(
                text(display_token)
                    .size(13)
                    .color(ACCENT_RESONANCE_CYAN),
            )
            .padding([1, 6])
            .style(inline_mention_button_style)
            .on_press(EchoUiMessage::InspectUserByHandle(clean_handle.clone()));

            inline_items.push(
                mouse_area(mention_btn)
                    .on_right_press(EchoUiMessage::OpenContextMenu(ContextMenuTarget::User {
                        user_id: String::new(),
                        handle: clean_handle,
                    }))
                    .into(),
            );
            if !trailing_punct.is_empty() {
                plain_buffer.push_str(trailing_punct);
            }
        } else {
            if !plain_buffer.is_empty() {
                plain_buffer.push(' ');
            }
            plain_buffer.push_str(raw_word);
        }

        if plain_buffer.chars().count() >= 28 {
            inline_items.push(
                text(std::mem::take(&mut plain_buffer))
                    .size(14)
                    .color(TEXT_PRIMARY)
                    .shaping(text::Shaping::Advanced)
                    .into(),
            );
        }
    }

    if !plain_buffer.is_empty() {
        inline_items.push(
            text(plain_buffer)
                .size(14)
                .color(TEXT_PRIMARY)
                .shaping(text::Shaping::Advanced)
                .into(),
        );
    }

    row(inline_items)
        .spacing(5)
        .align_y(Alignment::Center)
        .wrap()
        .into()
}

/// Renders the categorized Emoji Picker as a window-level shared-element [`MorphPopover`]
/// emerging directly from the composer's smiley button (identical fluid hero-morph feel to the
/// Call dock dropdowns, with zero layout push of the chat feed).
#[must_use]
pub fn render_emoji_picker_overlay(state: &EchoUiState) -> Option<Element<'_, EchoUiMessage>> {
    if state.active_pane != ActiveWorkspacePane::ChatFeed {
        return None;
    }
    let raw_t = state.emoji_picker_spring.value();
    if !state.emoji_picker_open && !state.emoji_picker_closing && raw_t <= 0.015 {
        return None;
    }
    if raw_t <= 0.01 {
        return None;
    }

    let mut tabs = row![].spacing(4).align_y(Alignment::Center);
    for (idx, (cat_name, _)) in EMOJI_CATEGORIES.iter().enumerate() {
        let is_active =
            state.emoji_category_idx == idx && state.emoji_search_query.trim().is_empty();
        tabs = tabs.push(
            button(text(*cat_name).size(11))
                .padding([5, 8])
                .style(subtle_pill_button_style(is_active))
                .on_press(EchoUiMessage::SelectEmojiCategory(idx)),
        );
    }

    let search = text_input(
        state.tr(
            "Buscar emoji (ej. risa, fuego, gaming)...",
            "Search emoji (e.g. laugh, fire, gaming)...",
        ),
        &state.emoji_search_query,
    )
    .on_input(EchoUiMessage::EmojiSearchChanged)
    .padding([10, 12])
    .size(13)
    .style(floating_input_style);

    let q = state.emoji_search_query.trim().to_lowercase();
    let emojis_to_show: Vec<&'static str> = if q.is_empty() {
        EMOJI_CATEGORIES
            .get(state.emoji_category_idx)
            .unwrap_or(&EMOJI_CATEGORIES[0])
            .1
            .iter()
            .map(|(em, _)| *em)
            .collect()
    } else {
        EMOJI_CATEGORIES
            .iter()
            .flat_map(|(_, list)| list.iter())
            .filter(|(em, kw)| kw.contains(&q) || em.contains(&q))
            .map(|(em, _)| *em)
            .collect()
    };

    let mut rows_col = column![].spacing(4);
    if emojis_to_show.is_empty() {
        rows_col = rows_col.push(
            container(
                text(state.tr(
                    "Sin coincidencias para esa búsqueda",
                    "No matching emojis found"
                ))
                    .size(12)
                    .color(TEXT_MUTED),
            )
            .padding([24, 12])
            .width(Length::Fill)
            .align_x(Alignment::Center),
        );
    } else {
        for chunk in emojis_to_show.chunks(10) {
            let mut r = row![].spacing(4).align_y(Alignment::Center);
            for &em in chunk {
                r = r.push(
                    button(
                        container(text(em).size(20).shaping(text::Shaping::Advanced))
                            .width(Length::Fixed(34.0))
                            .height(Length::Fixed(34.0))
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                    )
                    .padding(0)
                    .style(list_item_button_style(false))
                    .on_press(EchoUiMessage::InsertEmoji(em.to_owned())),
                );
            }
            rows_col = rows_col.push(r);
        }
    }

    let win_w = state.window_width.max(340.0);
    let win_h = state.window_height.max(420.0);
    let popover_w = 420.0_f32.min((win_w - 28.0).max(260.0));
    let max_popover_h = (win_h - 130.0).clamp(300.0, 440.0);

    let origin_rect = if let Some(orig) = state.emoji_picker_origin {
        Rectangle {
            x: orig.x,
            y: orig.y,
            width: orig.width.max(32.0),
            height: orig.height.max(32.0),
        }
    } else {
        Rectangle {
            x: 380.0_f32.min((win_w - 60.0).max(20.0)),
            y: (win_h - 62.0).max(120.0),
            width: 36.0,
            height: 36.0,
        }
    };

    let replica_btn = container(Icon::Smile.view(17.0, ACCENT_HARMONIC_AMBER))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

    let grid_h = (max_popover_h - 156.0).clamp(160.0, 250.0);
    let popover_content = container(
        column![
            row![
                text(state.tr(
                    "Emojis (Win + . o Ctrl+V también funcionan)",
                    "Emojis (Win + . or Ctrl+V also work)"
                ))
                    .size(11)
                    .color(TEXT_MUTED),
                Space::with_width(Length::Fill),
                button(Icon::Close.view(12.0, TEXT_MUTED))
                    .padding([2, 6])
                    .style(ghost_text_button_style)
                    .on_press(EchoUiMessage::CloseEmojiPicker),
            ]
            .align_y(Alignment::Center),
            search,
            tabs.wrap(),
            scrollable(container(rows_col).padding([2, 2]).width(Length::Fill))
                .height(Length::Fixed(grid_h))
                .direction(scrollable::Direction::Vertical(
                    scrollable::Scrollbar::new()
                        .width(4)
                        .margin(1)
                        .scroller_width(3)
                        .spacing(4),
                ))
                .style(dark_scrollable_style),
        ]
        .spacing(8),
    )
    .padding(12)
    .width(Length::Fixed(popover_w))
    .height(Length::Shrink);

    let bg = composite_over(TOP_NAV_SURFACE, AURA_INDIGO, 0.04);
    let border = composite_over(bg, Color::WHITE, 0.14);

    Some(
        MorphPopover::new(
            replica_btn,
            popover_content,
            origin_rect,
            popover_w,
            max_popover_h,
            10.0,
            raw_t,
            Color { a: 0.98, ..bg },
            border,
            18.0,
            16.0,
            0.68,
            MorphPopoverAlign::LeftAbove,
            EchoUiMessage::CloseEmojiPicker,
        )
        .into(),
    )
}

#[allow(clippy::too_many_lines)]
fn render_footer_composer(
    state: &EchoUiState,
    metrics: ResponsiveMetrics,
) -> Element<'_, EchoUiMessage> {
    // If the local user is currently timed-out in this group, show a live countdown banner instead of composer
    if let Some(rem_secs) = state.local_timeout_remaining_secs(&state.active_conversacion_id) {
        return container(
            row![
                Icon::Clock.view(16.0, ACCENT_CRIMSON),
                Space::with_width(10),
                column![
                    text(state.tr(
                        "Estás expulsado temporalmente de este grupo",
                        "You are temporarily timed out in this group"
                    ))
                        .size(13)
                        .color(ACCENT_CRIMSON),
                    text(format!(
                        "{}: {}",
                        state.tr(
                            "No puedes enviar mensajes ni unirte a llamadas · Tiempo restante",
                            "You cannot send messages or join calls · Time remaining"
                        ),
                        EchoUiState::format_countdown(rem_secs)
                    ))
                    .size(11)
                    .color(TEXT_MUTED),
                ]
                .spacing(2),
                Space::with_width(Length::Fill),
            ]
            .align_y(Alignment::Center),
        )
        .padding([12, 16])
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style)
        .into();
    }

    let mut footer_col = column![].spacing(8);

    // 1. Floating @usuario Autocomplete Popup when typing `@...`
    let mention_matches = state.matching_mention_users();
    if !mention_matches.is_empty() {
        let mut popup_col = column![
            text(state.tr("Mencionar usuario (@)", "Mention user (@)"))
                .size(11)
                .color(TEXT_ZINC_500)
        ]
        .spacing(4);

        for user in mention_matches.into_iter().take(5) {
            let dot_col = status_dot_color(&user.estado_id);
            let item_btn = button(
                row![
                    crate::views::render_user_avatar(
                        state,
                        user.url_foto_perfil.as_deref(),
                        user.initials(),
                        26.0,
                        10,
                    ),
                    Space::with_width(8),
                    text(&user.nombre).size(13).color(TEXT_PRIMARY),
                    Space::with_width(6),
                    text(format!("@{}", user.id_publico))
                        .size(12)
                        .color(ACCENT_RESONANCE_CYAN),
                    Space::with_width(Length::Fill),
                    text(&user.estado_nombre).size(11).color(dot_col),
                ]
                .align_y(Alignment::Center),
            )
            .padding([6, 10])
            .width(Length::Fill)
            .style(list_item_button_style(false))
            .on_press(EchoUiMessage::SelectMentionAutocomplete(
                user.id_publico.clone(),
            ));

            popup_col = popup_col.push(item_btn);
        }

        footer_col = footer_col.push(
            container(popup_col)
                .padding(10)
                .max_width(360.0)
                .clip(true)
                .style(popover_menu_style),
        );
    }

    // 2. Real File & Clipboard Image Staging Preview Tray (Clip / Ctrl+V)
    if !state.staged_attachments.is_empty() {
        let mut tray_row = row![].spacing(10).align_y(Alignment::Center);
        for (idx, staged) in state.staged_attachments.iter().enumerate() {
            let lower = staged.file_name.to_lowercase();
            let preview_thumb: Element<'_, EchoUiMessage> =
                if staged.is_image && staged.source_path.exists() {
                    if lower.ends_with(".svg") {
                        svg(svg::Handle::from_path(&staged.source_path))
                            .width(Length::Fixed(38.0))
                            .height(Length::Fixed(38.0))
                            .into()
                    } else if lower.ends_with(".heic")
                        || lower.ends_with(".heif")
                        || lower.ends_with(".jxl")
                    {
                        container(Icon::Image.view(20.0, ACCENT_RESONANCE_CYAN))
                            .width(Length::Fixed(36.0))
                            .height(Length::Fixed(36.0))
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center)
                            .into()
                    } else {
                        container(
                            iced_image(iced_image::Handle::from_path(&staged.source_path))
                                .width(Length::Fixed(38.0))
                                .height(Length::Fixed(38.0)),
                        )
                        .clip(true)
                        .into()
                    }
                } else {
                    container(Icon::FileText.view(20.0, INDIGO_400))
                        .width(Length::Fixed(36.0))
                        .height(Length::Fixed(36.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .into()
                };

            let staged_chip = container(
                row![
                    preview_thumb,
                    Space::with_width(8),
                    column![
                        text(&staged.file_name).size(12).color(TEXT_PRIMARY),
                        text(staged.formatted_size()).size(10).color(TEXT_MUTED),
                    ]
                    .spacing(1),
                    Space::with_width(8),
                    button(Icon::Close.view(12.0, TEXT_MUTED))
                        .padding([2, 6])
                        .style(ghost_text_button_style)
                        .on_press(EchoUiMessage::RemoveStagedAttachment(idx)),
                ]
                .align_y(Alignment::Center),
            )
            .padding([6, 10])
            .clip(true)
            .style(resonance_card_style);

            tray_row = tray_row.push(staged_chip);
        }

        footer_col = footer_col.push(
            container(tray_row.wrap())
                .padding([8, 12])
                .width(Length::Fill)
                .clip(true)
                .style(popover_menu_style),
        );
    }

    // 3. Active Reply Quote Bar with vertically centered text, click-to-jump, and smooth slide-in!
    let reply_t = state.reply_banner_spring.value().clamp(0.0, 1.0);
    if reply_t > 0.01 {
        let fallback_pair: Option<(String, String)> = state.reply_target_id.as_ref().map(|rid| {
            let target_msg = state.mensajes.iter().find(|m| &m.id == rid);
            let author = target_msg.map_or("mensaje", |m| m.autor_nombre.as_str()).to_owned();
            let snippet = target_msg.map_or_else(String::new, |m| clean_quote_snippet(&m.contenido));
            (author, snippet)
        });
        let display_pair = state
            .reply_banner_snapshot
            .as_ref()
            .map(|(a, s)| (a.as_str(), s.as_str()))
            .or_else(|| fallback_pair.as_ref().map(|(a, s)| (a.as_str(), s.as_str())));

        if let Some((target_author, target_snippet)) = display_pair {
            let anim_h = (36.0 * reply_t).max(1.0);
            let slide_y = (1.0 - reply_t) * 14.0;
            let text_col = Color {
                a: reply_t,
                ..TEXT_MUTED
            };
            let icon_col = Color {
                a: reply_t,
                ..INDIGO_400
            };

            let jump_body_row = container(
                row![
                    Icon::Reply.view(13.0, icon_col),
                    Space::with_width(8),
                    text(format!(
                        "{} {target_author}: \"{target_snippet}\"",
                        state.tr("Respondiendo a", "Replying to")
                    ))
                        .size(12)
                        .color(text_col)
                        .shaping(text::Shaping::Advanced)
                        .wrapping(text::Wrapping::None),
                    Space::with_width(Length::Fill),
                ]
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Center);

            let clickable_body: Element<'_, EchoUiMessage> =
                if let Some(ref rid) = state.reply_target_id {
                    mouse_area(jump_body_row)
                        .interaction(mouse::Interaction::Pointer)
                        .on_press(EchoUiMessage::JumpToMessage(rid.clone()))
                        .into()
                } else {
                    jump_body_row.into()
                };

            let inner_row = container(
                row![
                    clickable_body,
                    Space::with_width(6),
                    button(Icon::Close.view(12.0, text_col))
                        .padding([4, 6])
                        .style(ghost_text_button_style)
                        .on_press(EchoUiMessage::SetReplyTarget(None)),
                ]
                .align_y(Alignment::Center)
                .height(Length::Fill),
            )
            .padding([0, 12])
            .width(Length::Fill)
            .height(Length::Fixed(anim_h))
            .align_y(Alignment::Center)
            .clip(true)
            .style(reply_quote_animated_style(reply_t));

            footer_col = footer_col.push(physics_transform(
                inner_row,
                Vector::new(0.0, slide_y),
                1.0,
            ));
        }
    }

    // 4. Rounded Composer Pill: either Live Voice Recording Waveform Bar OR normal text composer!
    let composer_pill: Element<'_, EchoUiMessage> = if state.is_recording_voice {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rec_secs = state.voice_record_elapsed_secs.floor() as u32;
        let rec_time = format!("{}:{:02}", rec_secs / 60, rec_secs % 60);
        let sr = if state.device_config.audio_sample_rate_hz == 44_100 {
            "44.1 kHz"
        } else {
            "48 kHz"
        };
        let bits = if state.device_config.audio_bit_depth <= 16 {
            16
        } else {
            24
        };

        let cancel_btn = button(
            container(Icon::Close.view(15.0, ACCENT_CRIMSON))
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .width(Length::Fixed(36.0))
        .height(Length::Fixed(36.0))
        .padding(0)
        .style(danger_pill_button_style)
        .on_press(EchoUiMessage::CancelVoiceRecording);

        let rec_dot = container(Space::new(Length::Fixed(10.0), Length::Fixed(10.0)))
            .clip(true)
            .style(|_t| container::Style {
                background: Some(iced::Background::Color(ACCENT_CRIMSON)),
                border: iced::Border {
                    radius: 5.0.into(),
                    ..iced::Border::default()
                },
                ..container::Style::default()
            });

        let live_waveform = Canvas::new(VoiceWaveformCanvas {
            bars: state.voice_record_bars.clone(),
            progress: 1.0,
            is_recording: true,
            seek_target: None,
        })
        .width(Length::Fill)
        .height(Length::Fixed(36.0));

        let send_voice_btn = button(
            container(Icon::Send.view(16.0, Color::WHITE))
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .width(Length::Fixed(40.0))
        .height(Length::Fixed(40.0))
        .padding(0)
        .style(indigo_circle_button_style)
        .on_press(EchoUiMessage::FinishAndSendVoiceRecording);

        container(
            row![
                cancel_btn,
                Space::with_width(6),
                rec_dot,
                text(rec_time).size(13).color(TEXT_PRIMARY),
                text(format!("({sr} / {bits}b)")).size(10).color(TEXT_MUTED),
                Space::with_width(6),
                live_waveform,
                Space::with_width(6),
                send_voice_btn,
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([6, 8])
        .width(Length::Fill)
        .clip(true)
        .style(|t| {
            let mut st = composer_pill_container_style(t);
            st.border.color = composite_over(ISLAND_SURFACE, ACCENT_CRIMSON, 0.55);
            st.border.width = 1.4;
            st
        })
        .into()
    } else {
        let compact_btn_sz = if metrics.ultra_compact_header { 32.0 } else { 36.0 };
        let send_btn_sz = if metrics.ultra_compact_header { 36.0 } else { 40.0 };

        let clip_btn = button(
            container(Icon::Paperclip.view(17.0, TEXT_MUTED))
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .width(Length::Fixed(compact_btn_sz))
        .height(Length::Fixed(compact_btn_sz))
        .padding(0)
        .style(icon_circle_button_style(!state.staged_attachments.is_empty()))
        .on_press(EchoUiMessage::OpenNativeFilePicker);

        let emoji_btn = container(
            button(
                container(Icon::Smile.view(
                    17.0,
                    if state.emoji_picker_open {
                        ACCENT_HARMONIC_AMBER
                    } else {
                        TEXT_MUTED
                    },
                ))
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .width(Length::Fixed(compact_btn_sz))
            .height(Length::Fixed(compact_btn_sz))
            .padding(0)
            .style(icon_circle_button_style(state.emoji_picker_open))
            .on_press(EchoUiMessage::ToggleEmojiPicker),
        )
        .id(state.emoji_btn_id.clone());

        let placeholder = if metrics.ultra_compact_header {
            state.tr("Mensaje...", "Message...")
        } else {
            state.tr("Escribir mensaje...", "Write a message...")
        };

        let text_box = container(
            text_input(placeholder, &state.composer_input)
                .id(state.composer_input_id.clone())
                .on_input(EchoUiMessage::ComposerInputChanged)
                .on_paste(EchoUiMessage::ComposerPasted)
                .on_submit(EchoUiMessage::SubmitMessage)
                .padding(if metrics.ultra_compact_header { [6, 6] } else { [8, 8] })
                .size(14)
                .width(Length::Fill)
                .style(transparent_input_style),
        )
        .id(state.composer_box_id.clone())
        .width(Length::Fill);

        let ready_to_send =
            !state.composer_input.trim().is_empty() || !state.staged_attachments.is_empty();
        let action_icon = if ready_to_send {
            Icon::Send.view(16.0, Color::WHITE)
        } else {
            Icon::Mic.view(17.0, Color::WHITE)
        };

        let send_or_mic_btn = button(
            container(action_icon)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .width(Length::Fixed(send_btn_sz))
        .height(Length::Fixed(send_btn_sz))
        .padding(0)
        .style(indigo_circle_button_style)
        .on_press(if ready_to_send {
            EchoUiMessage::SubmitMessage
        } else {
            EchoUiMessage::StartVoiceRecording
        });

        container(
            row![clip_btn, emoji_btn, text_box, send_or_mic_btn]
                .spacing(6)
                .align_y(Alignment::Center),
        )
        .padding([6, 8])
        .width(Length::Fill)
        .clip(true)
        .style(composer_pill_container_style)
        .into()
    };

    let footer_widget = footer_col.push(composer_pill);
    if let Some(max_stream_w) = metrics.chat_stream_max_width {
        container(container(footer_widget).max_width(max_stream_w).width(Length::Fill))
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .into()
    } else {
        footer_widget.into()
    }
}

fn clean_quote_snippet(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix("ATTACHMENT|") {
        let mut parts = rest.splitn(4, '|');
        let _path = parts.next();
        let fname = parts.next().unwrap_or("Archivo");
        let _sz = parts.next();
        let cap = parts.next().unwrap_or("");
        if let Some(vrest) = cap.strip_prefix("VOICE_NOTE|") {
            let secs = vrest
                .split('|')
                .next()
                .and_then(|s| s.parse::<f32>().ok())
                .unwrap_or(0.0);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let s = secs.round() as u32;
            format!("Nota de voz ({}:{:02})", s / 60, s % 60)
        } else if cap.trim().is_empty() {
            format!("[Adjunto: {fname}]")
        } else {
            format!("[{fname}] {cap}")
        }
    } else {
        raw.chars().take(72).collect()
    }
}

fn format_voice_speed_label(speed: f32) -> &'static str {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let x100 = (speed * 100.0).round() as u32;
    match x100 {
        110 => "x1,10",
        125 => "x1,25",
        150 => "x1,50",
        200 => "x2",
        250 => "x2,5",
        _ => "x1",
    }
}

/// GPU-accelerated audio waveform renderer used BOTH for the live voice-note recording bar
/// (bars react directly to microphone RMS levels) and for interactive seekable chat voice-note bubbles.
struct VoiceWaveformCanvas {
    bars: Vec<f32>,
    progress: f32,
    is_recording: bool,
    /// `Some((msg_id, file_path))` when clicking or dragging on this waveform seeks playback.
    seek_target: Option<(String, String)>,
}

#[derive(Default)]
struct WaveformSeekState {
    dragging: bool,
}

impl VoiceWaveformCanvas {
    fn layout_span(&self, width: f32) -> (usize, f32, f32) {
        let w = width.max(16.0);
        let bar_w = 3.0_f32;
        let gap = 3.0_f32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let max_slots = ((w / (bar_w + gap)).floor() as usize).clamp(12, 80);
        let bar_count = if self.is_recording {
            max_slots
        } else {
            self.bars.len().clamp(12, max_slots)
        };
        let total_span = ((bar_count as f32) * (bar_w + gap) - gap).max(1.0);
        let start_x = ((w - total_span) * 0.5).max(0.0);
        (bar_count, start_x, total_span)
    }
}

impl canvas::Program<EchoUiMessage> for VoiceWaveformCanvas {
    type State = WaveformSeekState;

    fn update(
        &self,
        state: &mut Self::State,
        event: canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> (canvas::event::Status, Option<EchoUiMessage>) {
        let Some((ref msg_id, ref file_path)) = self.seek_target else {
            return (canvas::event::Status::Ignored, None);
        };
        let (_, start_x, total_span) = self.layout_span(bounds.width);

        match event {
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    state.dragging = true;
                    let frac = ((pos.x - start_x) / total_span).clamp(0.0, 0.995);
                    return (
                        canvas::event::Status::Captured,
                        Some(EchoUiMessage::SeekVoiceNote {
                            msg_id: msg_id.clone(),
                            file_path: file_path.clone(),
                            progress: frac,
                        }),
                    );
                }
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) if state.dragging => {
                if let Some(pos) = cursor.position_in(bounds) {
                    let frac = ((pos.x - start_x) / total_span).clamp(0.0, 0.995);
                    return (
                        canvas::event::Status::Captured,
                        Some(EchoUiMessage::SeekVoiceNote {
                            msg_id: msg_id.clone(),
                            file_path: file_path.clone(),
                            progress: frac,
                        }),
                    );
                }
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if state.dragging {
                    state.dragging = false;
                    return (canvas::event::Status::Captured, None);
                }
            }
            _ => {}
        }

        (canvas::event::Status::Ignored, None)
    }

    fn mouse_interaction(
        &self,
        state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if self.seek_target.is_none() {
            return mouse::Interaction::default();
        }
        if state.dragging {
            return mouse::Interaction::Grabbing;
        }
        if cursor.position_in(bounds).is_some() {
            return mouse::Interaction::Pointer;
        }
        mouse::Interaction::default()
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let h = bounds.height.max(16.0);
        let mid_y = h * 0.5;
        let bar_w = 3.0_f32;
        let gap = 3.0_f32;
        let (bar_count, start_x, total_span) = self.layout_span(bounds.width);

        let active_col = if self.is_recording {
            ACCENT_RESONANCE_CYAN
        } else {
            INDIGO_400
        };
        let played_col = ACCENT_RESONANCE_CYAN;
        let idle_col = Color::from_rgba(1.0, 1.0, 1.0, 0.22);

        for i in 0..bar_count {
            let amp = if self.is_recording {
                // Right-aligned scrolling live waveform (newest mic bars appear on the right!)
                let offset = bar_count.saturating_sub(self.bars.len());
                if i < offset {
                    0.08
                } else {
                    self.bars
                        .get(i - offset)
                        .copied()
                        .unwrap_or(0.08)
                        .clamp(0.08, 1.0)
                }
            } else if self.bars.is_empty() {
                0.2
            } else {
                let idx = (i * self.bars.len()) / bar_count;
                self.bars.get(idx).copied().unwrap_or(0.2).clamp(0.08, 1.0)
            };

            let bar_h = (amp * (h - 6.0)).max(3.0);
            let x = start_x + (i as f32) * (bar_w + gap);
            let y = mid_y - bar_h * 0.5;
            let frac = (i as f32 + 0.5) / (bar_count as f32);

            let color = if self.is_recording {
                if amp > 0.14 {
                    active_col
                } else {
                    idle_col
                }
            } else if self.progress > 0.001 && frac <= self.progress {
                played_col
            } else if self.progress > 0.001 {
                idle_col
            } else {
                active_col
            };

            let rect = Path::rectangle(Point::new(x, y), Size::new(bar_w, bar_h));
            frame.fill(&rect, color);
        }

        // Hover scrub indicator + crisp playhead knob for interactive chat voice notes
        if !self.is_recording && self.seek_target.is_some() {
            if let Some(pos) = cursor.position_in(bounds) {
                let hx = pos.x.clamp(start_x, start_x + total_span);
                let hover_bar = Path::rectangle(Point::new(hx - 0.75, 2.0), Size::new(1.5, h - 4.0));
                frame.fill(&hover_bar, Color::from_rgba(1.0, 1.0, 1.0, 0.35));
            }
            if self.progress > 0.001 {
                let px = start_x + self.progress.clamp(0.0, 1.0) * total_span;
                let knob = Path::circle(Point::new(px, mid_y), 4.2);
                frame.fill(&knob, Color::WHITE);
            }
        }

        vec![frame.into_geometry()]
    }
}

/// Renders compact in-chat banners for E2EE Conversation History Sync:
/// 1. Incoming requests from peers asking online members to share their local history copy,
/// 2. Live Requester sync progress (showing active donor + failover standby queue count),
/// 3. Live Donor transfer / Standby failover queue status.
fn render_history_sync_banners(
    state: &EchoUiState,
    pad_h: f32,
) -> Option<Element<'_, EchoUiMessage>> {
    let active_cid = state.active_conversacion_id.as_str();
    let mut col = column![].spacing(6).width(Length::Fill);
    let mut any = false;

    // 1. Incoming sync offers (show active chat's offers + any other group/DM offers with chat title)
    for offer in &state.incoming_history_sync_offers {
        any = true;
        let conv_title = state
            .conversaciones
            .iter()
            .find(|c| c.id == offer.conversacion_id)
            .map_or("este chat", |c| c.titulo.as_str());
        let prompt_txt = if state.language == crate::i18n::AppLanguage::En {
            if offer.conversacion_id == active_cid {
                format!(
                    "{} is requesting this chat's history. Share your local E2EE copy?",
                    offer.requester_name
                )
            } else {
                format!(
                    "{} is requesting history for \"{conv_title}\". Share your local E2EE copy?",
                    offer.requester_name
                )
            }
        } else if offer.conversacion_id == active_cid {
            format!(
                "{} solicita el historial de esta conversación. ¿Compartir tu copia cifrada?",
                offer.requester_name
            )
        } else {
            format!(
                "{} solicita el historial de \"{conv_title}\". ¿Compartir tu copia cifrada?",
                offer.requester_name
            )
        };
        let req_id_accept = offer.request_id.clone();
        let req_id_decline = offer.request_id.clone();
        let banner = container(
            row![
                Icon::Refresh.view(15.0, ACCENT_RESONANCE_CYAN),
                Space::with_width(8),
                text(prompt_txt)
                    .size(12)
                    .color(TEXT_PRIMARY)
                    .width(Length::Fill),
                Space::with_width(8),
                button(
                    row![
                        Icon::Check.view(12.0, Color::WHITE),
                        Space::with_width(5),
                        text(state.tr("Compartir", "Share"))
                            .size(11)
                            .color(Color::WHITE),
                    ]
                    .align_y(Alignment::Center)
                )
                .padding([5, 11])
                .style(crate::theme::emerald_pill_button_style)
                .on_press(EchoUiMessage::AcceptHistorySyncOffer(req_id_accept)),
                button(
                    text(state.tr("Ignorar", "Ignore"))
                        .size(11)
                        .color(TEXT_MUTED)
                )
                .padding([5, 10])
                .style(subtle_pill_button_style(false))
                .on_press(EchoUiMessage::DeclineHistorySyncOffer(req_id_decline)),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([8, 12])
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style);
        col = col.push(banner);
    }

    // 2. Active outgoing request initiated by local user
    if let Some(ref out) = state.outgoing_history_sync {
        if out.conversacion_id == active_cid {
            any = true;
            let mut info_row = row![
                Icon::Refresh.view(14.0, ACCENT_RESONANCE_CYAN),
                Space::with_width(8),
                text(&out.status_note)
                    .size(12)
                    .color(TEXT_PRIMARY)
                    .width(Length::Fill),
            ]
            .align_y(Alignment::Center);

            if out.standby_count > 0 {
                let reserve_txt = if state.language == crate::i18n::AppLanguage::En {
                    format!("+{} backup donor(s)", out.standby_count)
                } else {
                    format!("+{} en reserva", out.standby_count)
                };
                info_row = info_row
                    .push(Space::with_width(8))
                    .push(
                        container(text(reserve_txt).size(10).color(ACCENT_EMERALD_SYNC))
                            .padding([3, 8])
                            .clip(true)
                            .style(today_separator_pill_style),
                    );
            }

            info_row = info_row.push(Space::with_width(8)).push(
                button(
                    text(state.tr("Cancelar", "Cancel"))
                        .size(11)
                        .color(ACCENT_CRIMSON),
                )
                .padding([5, 10])
                .style(danger_pill_button_style)
                .on_press(EchoUiMessage::CancelActiveHistorySync(
                    out.request_id.clone(),
                )),
            );

            col = col.push(
                container(info_row)
                    .padding([8, 12])
                    .width(Length::Fill)
                    .clip(true)
                    .style(resonance_card_style),
            );
        }
    }

    // 3. Active / Standby Donor transfers volunteered by local user
    for donor in state.donor_history_syncs.values() {
        if donor.conversacion_id != active_cid {
            continue;
        }
        any = true;
        let (accent, label) = if donor.is_active {
            let txt = if state.language == crate::i18n::AppLanguage::En {
                format!(
                    "Sharing encrypted history with {} ({} messages sent)...",
                    donor.requester_name, donor.total_sent
                )
            } else {
                format!(
                    "Enviando historial cifrado a {} ({} mensajes enviados)...",
                    donor.requester_name, donor.total_sent
                )
            };
            (ACCENT_EMERALD_SYNC, txt)
        } else {
            let txt = if state.language == crate::i18n::AppLanguage::En {
                format!(
                    "On standby (#{} in failover queue) to share history with {} if primary disconnects.",
                    donor.standby_position, donor.requester_name
                )
            } else {
                format!(
                    "En reserva (#{} en cola de relevo) para enviar historial a {} si el donante principal se desconecta.",
                    donor.standby_position, donor.requester_name
                )
            };
            (ACCENT_HARMONIC_AMBER, txt)
        };
        let rid = donor.request_id.clone();
        col = col.push(
            container(
                row![
                    Icon::Shield.view(14.0, accent),
                    Space::with_width(8),
                    text(label).size(12).color(TEXT_PRIMARY).width(Length::Fill),
                    Space::with_width(8),
                    button(
                        text(state.tr("Cancelar", "Cancel"))
                            .size(11)
                            .color(ACCENT_CRIMSON)
                    )
                    .padding([5, 10])
                    .style(danger_pill_button_style)
                    .on_press(EchoUiMessage::CancelActiveHistorySync(rid)),
                ]
                .align_y(Alignment::Center),
            )
            .padding([8, 12])
            .width(Length::Fill)
            .clip(true)
            .style(resonance_card_style),
        );
    }

    if !any {
        return None;
    }

    Some(
        container(col)
            .padding(Padding {
                top: 2.0,
                right: pad_h,
                bottom: 0.0,
                left: pad_h,
            })
            .width(Length::Fill)
            .into(),
    )
}
