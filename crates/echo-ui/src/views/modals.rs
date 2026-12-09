//! Interactive Glass Modal Overlays and Right-Click (`on_right_press`) Context Menus:
//! 1. **Modal de Mi Perfil**: Edit local user attributes (`USUARIOS` & `ESTADOS`).
//! 2. **Modal de Perfil de Usuario**: Inspect any user clicked via `@usuario` mention or avatar.
//! 3. **Modal Nuevo Chat / Crear Grupo**: Select specific contacts with checkboxes to form a group or open a 1v1 DM.
//! 4. **Modal Info y Miembros del Grupo**: Enforces the strict Multi-Admin & Owner Group Permission Matrix.
//! 5. **Menú Contextual Flotante (Clic Derecho)**: Context-sensitive actions for conversations, messages, and users.

use chrono::{Datelike, NaiveDate};
use echo_storage::models::{RolGrupoNivel, UsuarioRecord};
use iced::widget::{
    canvas, column, container, horizontal_rule, image as iced_image, mouse_area, row, scrollable,
    slider, stack, text, text_input, Canvas, Space,
};
use crate::tactile_button::button;
use iced::{Alignment, Color, ContentFit, Element, Length, Padding, Point, Rectangle, Size};

use crate::icons::Icon;
use crate::message::{ActiveWorkspacePane, ContextMenuTarget, EchoUiMessage};
use crate::state::{
    format_file_size, ActiveModal, CallSessionPhase, DayAvailabilityStatus, EchoUiState,
    ModalSourceKind, NestedMemberMorphSource, TIMEOUT_LEVELS,
};
use crate::theme::{
    active_resonance_badge_style, amber_pill_button_style, avatar_circle_style, composite_over,
    danger_pill_button_style, dark_scrollable_style, emerald_pill_button_style,
    floating_input_style, ghost_text_button_style, icon_circle_button_style,
    list_item_button_style, modal_card_morph_style, modal_card_morph_style_ex, modal_card_style,
    modal_dim_30pct_style, primary_pill_button_style, resonance_card_style,
    status_dot_badge_style, status_dot_color, subtle_pill_button_style, subtle_rule_style,
    ACCENT_CRIMSON, ACCENT_EMERALD_SYNC, ACCENT_HARMONIC_AMBER, ACCENT_RESONANCE_CYAN, INDIGO_400,
    TEXT_MUTED, TEXT_PRIMARY, TEXT_ZINC_500, UNREAD_PURPLE_BRIGHT, ZINC_900,
};
use crate::updater::{AppUpdateState, UpdateTransferStage, CURRENT_VERSION};

const AVATAR_COLOR_PALETTE: [&str; 6] = [
    "#6366F1", "#38BDF8", "#10B981", "#F59E0B", "#EC4899", "#A855F7",
];

/// Renders the active modal overlay with a true shared-element origin-to-center morph (in-out),
/// progressive real Gaussian background blur (`window::screenshot` 4-level pyramid),
/// and exact 30% progressive darkening (`0% -> 30%` on open, `30% -> 0%` on close).
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn render_active_modal(state: &EchoUiState) -> Option<Element<'_, EchoUiMessage>> {
    if matches!(state.active_modal, ActiveModal::None) {
        return None;
    }
    let anim_t = state.modal_spring.value().clamp(0.0, 1.0);
    if anim_t <= 0.001 && state.modal_closing {
        return None;
    }

    let metrics = state.responsive();
    let win_w = state.window_width.max(360.0);
    let win_h = state.window_height.max(300.0);
    let max_modal_h = (win_h - 48.0).max(260.0);

    // Exact target final dimensions when fully expanded at screen center (`t = 1.0`)
    let (end_w, end_h) = match &state.active_modal {
        ActiveModal::None => return None,
        ActiveModal::MyProfile => (
            metrics.modal_width(480.0),
            (metrics.modal_scroll_height(420.0) + 150.0).min(max_modal_h),
        ),
        ActiveModal::UserProfile(user) => {
            let show_cal = user.id != state.local_user.id && state.modal_show_calendar;
            if show_cal {
                (
                    metrics.modal_width(720.0),
                    (metrics.modal_scroll_height(265.0) + 255.0).min(max_modal_h),
                )
            } else {
                (metrics.modal_width(460.0), 380.0_f32.min(max_modal_h))
            }
        }
        ActiveModal::CreateGroupOrChat => (
            metrics.modal_width(520.0),
            (metrics.modal_scroll_height(240.0) + 275.0).min(max_modal_h),
        ),
        ActiveModal::GroupInfoAndMembers => {
            let show_cal = state.modal_show_calendar
                && state.nested_user_modal.is_none()
                && state.pending_nested_modal_open.is_none();
            let w = if show_cal { 740.0 } else { 640.0 };
            let h = if show_cal {
                metrics.modal_scroll_height(265.0) + 275.0
            } else {
                metrics.modal_scroll_height(260.0) + 295.0
            };
            (metrics.modal_width(w), h.min(max_modal_h))
        }
    };

    // Exact linear interpolation directly from the source widget's real laid-out
    // `(origin.x, origin.y, origin.width, origin.height)` to centered `(end_left, end_top, end_w, end_h)`:
    // guarantees ZERO pixel offset at `t = 0.0` (launch & landing) and exact centering at `t = 1.0`!
    let origin = state.modal_origin;
    let end_left = ((win_w - end_w) * 0.5).max(8.0);
    let end_top = ((win_h - end_h) * 0.5).max(8.0);

    let cur_left = origin.x + (end_left - origin.x) * anim_t;
    let cur_top = origin.y + (end_top - origin.y) * anim_t;
    let cur_w = (origin.width + (end_w - origin.width) * anim_t).max(32.0);
    let cur_h = (origin.height + (end_h - origin.height) * anim_t).max(28.0);
    let cur_radius = origin.radius + (24.0 - origin.radius) * anim_t;

    // Build real progressive Gaussian blur backdrop + exact 30% darkening overlay
    let mut bg_layers: Vec<Element<'_, EchoUiMessage>> = Vec::with_capacity(3);
    if let Some(ref levels) = state.modal_blur_levels {
        let stage = anim_t * 4.0;
        if stage < 1.0 {
            bg_layers.push(
                iced_image(levels[0].clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(ContentFit::Fill)
                    .opacity(stage.clamp(0.0, 1.0))
                    .into(),
            );
        } else if stage < 2.0 {
            bg_layers.push(
                iced_image(levels[0].clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(ContentFit::Fill)
                    .into(),
            );
            bg_layers.push(
                iced_image(levels[1].clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(ContentFit::Fill)
                    .opacity((stage - 1.0).clamp(0.0, 1.0))
                    .into(),
            );
        } else if stage < 3.0 {
            bg_layers.push(
                iced_image(levels[1].clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(ContentFit::Fill)
                    .into(),
            );
            bg_layers.push(
                iced_image(levels[2].clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(ContentFit::Fill)
                    .opacity((stage - 2.0).clamp(0.0, 1.0))
                    .into(),
            );
        } else {
            bg_layers.push(
                iced_image(levels[2].clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(ContentFit::Fill)
                    .into(),
            );
            bg_layers.push(
                iced_image(levels[3].clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(ContentFit::Fill)
                    .opacity((stage - 3.0).clamp(0.0, 1.0))
                    .into(),
            );
        }
    }

    // Exact 30% progressive darkening scrim on top of the blurred live background
    bg_layers.push(
        container(Space::new(Length::Fill, Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(modal_dim_30pct_style(anim_t))
            .into(),
    );

    let backdrop = mouse_area(
        stack(bg_layers)
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .on_press(EchoUiMessage::CloseModal);

    // During the first/last 24% of morph flight, render a pixel-identical replica of the exact
    // hidden source widget (same padding, font size, alignment, avatar & status dot) so detaching
    // from and landing back into its slot is 100% seamless with ZERO pop and ZERO duplication!
    let inner_card: Element<'_, EchoUiMessage> = if anim_t < 0.24 {
        render_morph_origin_pill(state, cur_w, cur_h, cur_radius, anim_t)
    } else {
        match &state.active_modal {
            ActiveModal::None => Space::new(0, 0).into(),
            ActiveModal::MyProfile => render_my_profile_modal(state, cur_w, cur_h, cur_radius, anim_t),
            ActiveModal::UserProfile(user) => {
                render_user_profile_modal(state, user, cur_w, cur_h, cur_radius, anim_t)
            }
            ActiveModal::CreateGroupOrChat => {
                render_create_group_modal(state, cur_w, cur_h, cur_radius, anim_t)
            }
            ActiveModal::GroupInfoAndMembers => {
                render_group_info_modal(state, cur_w, cur_h, cur_radius, anim_t)
            }
        }
    };

    // Click barrier ensures clicking blank interior space inside the modal never falls through to backdrop
    let interactive_card = mouse_area(inner_card).on_press(EchoUiMessage::ModalSurfaceClicked);

    let positioned_card = container(interactive_card)
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(Padding {
            top: cur_top,
            left: cur_left,
            right: 0.0,
            bottom: 0.0,
        })
        .align_x(Alignment::Start)
        .align_y(Alignment::Start);

    Some(
        stack![backdrop, positioned_card]
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
    )
}

/// Renders the nested User Profile modal layered ON TOP of an open `GroupInfoAndMembers` modal
/// with pixel-exact shared-element hero-morph from the clicked member row and back into it!
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn render_nested_user_modal(state: &EchoUiState) -> Option<Element<'_, EchoUiMessage>> {
    let user = state.nested_user_modal.as_ref()?;
    let anim_t = state.nested_modal_spring.value().clamp(0.0, 1.0);
    if anim_t <= 0.001 && state.nested_modal_closing {
        return None;
    }

    let metrics = state.responsive();
    let win_w = state.window_width.max(360.0);
    let win_h = state.window_height.max(300.0);
    let max_modal_h = (win_h - 48.0).max(260.0);

    let show_cal = user.id != state.local_user.id && state.modal_show_calendar;
    let (end_w, end_h) = if show_cal {
        (
            metrics.modal_width(720.0),
            (metrics.modal_scroll_height(265.0) + 255.0).min(max_modal_h),
        )
    } else {
        (metrics.modal_width(460.0), 380.0_f32.min(max_modal_h))
    };

    let origin = state.nested_modal_origin;
    let end_left = ((win_w - end_w) * 0.5).max(8.0);
    let end_top = ((win_h - end_h) * 0.5).max(8.0);

    let cur_left = origin.x + (end_left - origin.x) * anim_t;
    let cur_top = origin.y + (end_top - origin.y) * anim_t;
    let cur_w = (origin.width + (end_w - origin.width) * anim_t).max(32.0);
    let cur_h = (origin.height + (end_h - origin.height) * anim_t).max(28.0);
    let cur_radius = origin.radius + (24.0 - origin.radius) * anim_t;

    let mut bg_layers: Vec<Element<'_, EchoUiMessage>> = Vec::with_capacity(3);
    if let Some(ref levels) = state.nested_modal_blur_levels {
        let stage = anim_t * 4.0;
        if stage < 1.0 {
            bg_layers.push(
                iced_image(levels[0].clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(ContentFit::Fill)
                    .opacity(stage.clamp(0.0, 1.0))
                    .into(),
            );
        } else if stage < 2.0 {
            bg_layers.push(
                iced_image(levels[0].clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(ContentFit::Fill)
                    .into(),
            );
            bg_layers.push(
                iced_image(levels[1].clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(ContentFit::Fill)
                    .opacity((stage - 1.0).clamp(0.0, 1.0))
                    .into(),
            );
        } else if stage < 3.0 {
            bg_layers.push(
                iced_image(levels[1].clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(ContentFit::Fill)
                    .into(),
            );
            bg_layers.push(
                iced_image(levels[2].clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(ContentFit::Fill)
                    .opacity((stage - 2.0).clamp(0.0, 1.0))
                    .into(),
            );
        } else {
            bg_layers.push(
                iced_image(levels[2].clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(ContentFit::Fill)
                    .into(),
            );
            bg_layers.push(
                iced_image(levels[3].clone())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(ContentFit::Fill)
                    .opacity((stage - 3.0).clamp(0.0, 1.0))
                    .into(),
            );
        }
    }

    bg_layers.push(
        container(Space::new(Length::Fill, Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(modal_dim_30pct_style(anim_t))
            .into(),
    );

    let backdrop = mouse_area(
        stack(bg_layers)
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .on_press(EchoUiMessage::CloseModal);

    let inner_card: Element<'_, EchoUiMessage> = if anim_t < 0.24 {
        render_nested_member_origin_pill(state, user, cur_w, cur_h, cur_radius, anim_t)
    } else {
        render_user_profile_modal(state, user, cur_w, cur_h, cur_radius, anim_t)
    };

    let interactive_card = mouse_area(inner_card).on_press(EchoUiMessage::ModalSurfaceClicked);

    let positioned_card = container(interactive_card)
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(Padding {
            top: cur_top,
            left: cur_left,
            right: 0.0,
            bottom: 0.0,
        })
        .align_x(Alignment::Start)
        .align_y(Alignment::Start);

    Some(
        stack![backdrop, positioned_card]
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
    )
}

/// Renders a 1:1 pixel-matched replica of the hidden member row inside `GroupInfoAndMembers`
/// during the first/last 24% of the nested profile modal flight for zero pop or offset.
fn render_nested_member_origin_pill<'a>(
    state: &'a EchoUiState,
    user: &'a UsuarioRecord,
    cur_w: f32,
    cur_h: f32,
    cur_radius: f32,
    anim_t: f32,
) -> Element<'a, EchoUiMessage> {
    if let Some(src) = state.nested_member_morph.as_ref() {
        let role_icon = match src.role_level {
            RolGrupoNivel::Propietario => Icon::Crown.view(13.0, ACCENT_HARMONIC_AMBER),
            RolGrupoNivel::Admin => Icon::Shield.view(13.0, ACCENT_RESONANCE_CYAN),
            RolGrupoNivel::Miembro => Icon::User.view(13.0, TEXT_ZINC_500),
        };
        let mut name_line = row![
            role_icon,
            Space::with_width(5),
            text(&src.display_name)
                .size(13)
                .color(TEXT_PRIMARY)
                .wrapping(text::Wrapping::None),
        ]
        .align_y(Alignment::Center);

        if src.in_active_call {
            name_line = name_line.push(Space::with_width(7)).push(
                container(Space::new(Length::Fixed(7.0), Length::Fixed(7.0)))
                    .clip(true)
                    .style(|_theme: &iced::Theme| container::Style {
                        background: Some(iced::Background::Color(ACCENT_EMERALD_SYNC)),
                        border: iced::Border {
                            radius: 999.0.into(),
                            ..iced::Border::default()
                        },
                        ..container::Style::default()
                    }),
            );
        }

        container(
            row![
                crate::views::render_user_avatar(
                    state,
                    src.avatar_url.as_deref(),
                    src.initials.clone(),
                    32.0,
                    11,
                ),
                Space::with_width(10),
                column![
                    name_line,
                    text(format!(
                        "@{} • {} • {}",
                        src.handle, src.role_label, src.status_label
                    ))
                    .size(11)
                    .color(status_dot_color(&src.status_id))
                    .wrapping(text::Wrapping::None),
                ]
                .spacing(1),
            ]
            .align_y(Alignment::Center),
        )
        .padding([2, 4])
        .width(Length::Fixed(cur_w))
        .height(Length::Fixed(cur_h))
        .align_x(Alignment::Start)
        .align_y(Alignment::Center)
        .clip(true)
        .style(modal_card_morph_style_ex(anim_t, cur_radius, true))
        .into()
    } else {
        container(
            row![
                crate::views::render_user_avatar(
                    state,
                    user.url_foto_perfil.as_deref(),
                    user.initials(),
                    32.0,
                    11,
                ),
                Space::with_width(10),
                column![
                    text(&user.nombre)
                        .size(13)
                        .color(TEXT_PRIMARY)
                        .wrapping(text::Wrapping::None),
                    text(format!("@{}", user.id_publico))
                        .size(11)
                        .color(ACCENT_RESONANCE_CYAN)
                        .wrapping(text::Wrapping::None),
                ]
                .spacing(1),
            ]
            .align_y(Alignment::Center),
        )
        .padding([2, 4])
        .width(Length::Fixed(cur_w))
        .height(Length::Fixed(cur_h))
        .align_x(Alignment::Start)
        .align_y(Alignment::Center)
        .clip(true)
        .style(modal_card_morph_style_ex(anim_t, cur_radius, true))
        .into()
    }
}

/// Renders a 1:1 pixel-matched visual replica of the exact hidden source widget during the
/// first/last 24% of the shared-element flight so launch & landing have ZERO popping or offset.
#[allow(clippy::too_many_lines)]
fn render_morph_origin_pill(
    state: &EchoUiState,
    cur_w: f32,
    cur_h: f32,
    cur_radius: f32,
    anim_t: f32,
) -> Element<'_, EchoUiMessage> {
    let metrics = state.responsive();
    match (&state.active_modal, state.modal_origin.source) {
        (ActiveModal::MyProfile, _) => {
            let btn_sz = if metrics.ultra_compact_header {
                36.0
            } else {
                40.0
            };
            let av_sz = (btn_sz + (64.0 - btn_sz) * anim_t).min(cur_h.min(cur_w));
            let content: Element<'_, EchoUiMessage> = if let Some(handle) =
                state.resolve_circular_avatar_handle(state.local_user.url_foto_perfil.as_deref())
            {
                iced_image(handle.clone())
                    .width(Length::Fixed(av_sz))
                    .height(Length::Fixed(av_sz))
                    .into()
            } else {
                let my_initial = state
                    .local_user
                    .nombre
                    .chars()
                    .next()
                    .unwrap_or('A')
                    .to_ascii_uppercase()
                    .to_string();
                container(text(my_initial).size(15).color(INDIGO_400))
                    .width(Length::Fixed(av_sz))
                    .height(Length::Fixed(av_sz))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .clip(true)
                    .style(avatar_circle_style(
                        state.local_user.url_foto_perfil.as_deref(),
                    ))
                    .into()
            };
            container(content)
                .width(Length::Fixed(cur_w))
                .height(Length::Fixed(cur_h))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .clip(true)
                .style(modal_card_morph_style_ex(anim_t, cur_radius, true))
                .into()
        }
        (ActiveModal::CreateGroupOrChat, _) => container(
            row![
                Icon::Plus.view(13.0, INDIGO_400),
                Space::with_width(4),
                text("Nuevo")
                    .size(12)
                    .color(TEXT_PRIMARY)
                    .wrapping(text::Wrapping::None),
            ]
            .align_y(Alignment::Center),
        )
        .padding([6, 12])
        .width(Length::Fixed(cur_w))
        .height(Length::Fixed(cur_h))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .clip(true)
        .style(modal_card_morph_style(anim_t, cur_radius))
        .into(),
        (ActiveModal::GroupInfoAndMembers, ModalSourceKind::CallHeaderTitle) => {
            let call_conv_id = state.call_context_conv_id();
            let conv_opt = state
                .conversaciones
                .iter()
                .find(|c| c.id == call_conv_id)
                .or_else(|| state.active_conversacion());
            let conv_title = conv_opt.map_or("Sala de Llamada", |c| c.titulo.as_str());
            let conv_photo = conv_opt.and_then(|c| c.url_foto.as_deref());
            let duration_label = state.call_duration_label();
            let is_call_live = matches!(
                state.call_phase,
                CallSessionPhase::Active { .. } | CallSessionPhase::OutgoingRinging { .. }
            );
            let initials: String = conv_title
                .split_whitespace()
                .filter(|w| w.chars().any(char::is_alphanumeric))
                .filter_map(|w| w.chars().next())
                .take(2)
                .collect::<String>()
                .to_uppercase();
            let avatar_inner: Element<'_, EchoUiMessage> =
                if let Some(handle) = state.resolve_circular_avatar_handle(conv_photo) {
                    iced_image(handle.clone())
                        .width(Length::Fixed(30.0))
                        .height(Length::Fixed(30.0))
                        .into()
                } else {
                    container(text(initials).size(11).color(Color::WHITE))
                        .width(Length::Fixed(30.0))
                        .height(Length::Fixed(30.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .clip(true)
                        .style(avatar_circle_style(conv_photo))
                        .into()
                };
            container(
                row![
                    avatar_inner,
                    Space::with_width(8),
                    column![
                        text(conv_title)
                            .size(13)
                            .color(TEXT_PRIMARY)
                            .wrapping(text::Wrapping::None),
                        row![
                            Icon::Clock.view(
                                10.0,
                                if is_call_live {
                                    ACCENT_EMERALD_SYNC
                                } else {
                                    TEXT_ZINC_500
                                },
                            ),
                            Space::with_width(4),
                            text(duration_label)
                                .size(10)
                                .color(if is_call_live {
                                    ACCENT_EMERALD_SYNC
                                } else {
                                    TEXT_MUTED
                                })
                                .wrapping(text::Wrapping::None),
                        ]
                        .align_y(Alignment::Center),
                    ]
                    .spacing(1),
                ]
                .align_y(Alignment::Center),
            )
            .padding([3, 8])
            .width(Length::Fixed(cur_w))
            .height(Length::Fixed(cur_h))
            .align_x(Alignment::Start)
            .align_y(Alignment::Center)
            .clip(true)
            .style(modal_card_morph_style_ex(anim_t, cur_radius, true))
            .into()
        }
        (ActiveModal::GroupInfoAndMembers, ModalSourceKind::ChatHeaderTitle)
        | (ActiveModal::GroupInfoAndMembers, _) => {
            let conv_opt = state.active_conversacion();
            let conv_title = conv_opt.map_or("Conversación", |c| c.titulo.as_str());
            let conv_color = conv_opt.and_then(|c| c.url_foto.as_deref());
            let conv_estado = conv_opt.map_or("est_online", |c| c.estado_id.as_str());
            let is_group =
                conv_opt.is_some_and(echo_storage::models::ConversacionSummary::es_grupo);
            let avatar_sz = if metrics.ultra_compact_header {
                34.0
            } else {
                40.0
            };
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
                (
                    format!("{total} miembros • {online_count} en línea"),
                    if online_count > 1 {
                        ACCENT_EMERALD_SYNC
                    } else {
                        TEXT_ZINC_500
                    },
                )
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
                    "est_dnd" => ("No molestar".to_owned(), ACCENT_CRIMSON),
                    _ => ("Desconectado".to_owned(), TEXT_ZINC_500),
                }
            };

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

            // Exact same padding ([4, 6]), left alignment, gap, and typography as `chat_feed.rs::title_info_btn`!
            container(
                row![
                    avatar_with_dot,
                    Space::with_width(if metrics.ultra_compact_header { 8 } else { 12 }),
                    column![
                        text(conv_title)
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
            .width(Length::Fixed(cur_w))
            .height(Length::Fixed(cur_h))
            .align_x(Alignment::Start)
            .align_y(Alignment::Center)
            .clip(true)
            .style(modal_card_morph_style_ex(anim_t, cur_radius, true))
            .into()
        }
        (ActiveModal::UserProfile(user), ModalSourceKind::FriendListUser) => {
            if let Some(src) = state.active_friend_morph.as_ref() {
                let mut line1 = row![
                    text(&src.display_name).size(14).color(TEXT_PRIMARY),
                    Space::with_width(8),
                    text(format!("@{}", src.handle))
                        .size(12)
                        .color(ACCENT_RESONANCE_CYAN),
                ]
                .align_y(Alignment::Center);
                if let (Some(status_id), Some(status_label)) =
                    (src.status_id.as_deref(), src.status_label.as_deref())
                {
                    line1 = line1.push(Space::with_width(8)).push(
                        text(format!("• {status_label}"))
                            .size(11)
                            .color(status_dot_color(status_id)),
                    );
                }
                container(
                    row![
                        crate::views::render_user_avatar(
                            state,
                            src.avatar_url.as_deref(),
                            src.initials.clone(),
                            38.0,
                            12,
                        ),
                        Space::with_width(12),
                        column![
                            line1.wrap(),
                            text(&src.subtitle)
                                .size(src.subtitle_size)
                                .color(TEXT_MUTED),
                        ]
                        .spacing(2),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([2, 4])
                .width(Length::Fixed(cur_w))
                .height(Length::Fixed(cur_h))
                .align_x(Alignment::Start)
                .align_y(Alignment::Center)
                .clip(true)
                .style(modal_card_morph_style_ex(anim_t, cur_radius, true))
                .into()
            } else {
                container(
                    row![
                        crate::views::render_user_avatar(
                            state,
                            user.url_foto_perfil.as_deref(),
                            user.initials(),
                            38.0,
                            12,
                        ),
                        Space::with_width(12),
                        column![
                            row![
                                text(&user.nombre)
                                    .size(14)
                                    .color(TEXT_PRIMARY)
                                    .wrapping(text::Wrapping::None),
                                Space::with_width(8),
                                text(format!("@{}", user.id_publico))
                                    .size(12)
                                    .color(ACCENT_RESONANCE_CYAN)
                                    .wrapping(text::Wrapping::None),
                            ]
                            .align_y(Alignment::Center),
                            text(user.descripcion.as_deref().unwrap_or(""))
                                .size(12)
                                .color(TEXT_MUTED)
                                .wrapping(text::Wrapping::None),
                        ]
                        .spacing(2),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([2, 4])
                .width(Length::Fixed(cur_w))
                .height(Length::Fixed(cur_h))
                .align_x(Alignment::Start)
                .align_y(Alignment::Center)
                .clip(true)
                .style(modal_card_morph_style_ex(anim_t, cur_radius, true))
                .into()
            }
        }
        (ActiveModal::UserProfile(user), _) => container(
            row![
                crate::views::render_user_avatar(
                    state,
                    user.url_foto_perfil.as_deref(),
                    user.initials(),
                    36.0,
                    12,
                ),
                Space::with_width(10),
                column![
                    text(&user.nombre)
                        .size(14)
                        .color(TEXT_PRIMARY)
                        .wrapping(text::Wrapping::None),
                    text(format!("@{}", user.id_publico))
                        .size(11)
                        .color(ACCENT_RESONANCE_CYAN)
                        .wrapping(text::Wrapping::None),
                ]
                .spacing(1),
            ]
            .align_y(Alignment::Center),
        )
        .padding([4, 8])
        .width(Length::Fixed(cur_w))
        .height(Length::Fixed(cur_h))
        .align_x(Alignment::Start)
        .align_y(Alignment::Center)
        .clip(true)
        .style(modal_card_morph_style_ex(anim_t, cur_radius, true))
        .into(),
        (ActiveModal::None, _) => Space::new(0, 0).into(),
    }
}

/// Renders the floating right-click (`on_right_press`) context menu overlay if active.
#[must_use]
pub fn render_context_menu_overlay(state: &EchoUiState) -> Option<Element<'_, EchoUiMessage>> {
    let target = state
        .context_menu_visual
        .as_ref()
        .or(state.active_context_menu.as_ref())?;
    let raw_t = state.context_menu_spring.value();
    if raw_t <= 0.01 && state.context_menu_closing {
        return None;
    }

    let metrics = state.responsive();
    let win_w = state.window_width.max(360.0);
    let win_h = state.window_height.max(320.0);

    let (menu_inner, target_w, align, replica_label, replica_icon, replica_col) = match target {
        ContextMenuTarget::Conversation(conv_id) => {
            let title = state
                .conversaciones
                .iter()
                .find(|c| c.id == *conv_id)
                .map_or("Conversación", |c| c.titulo.as_str());
            (
                render_conversation_context_menu(state, conv_id),
                metrics.modal_width(326.0),
                crate::physics_widgets::MorphPopoverAlign::RightOfOrigin,
                title.to_owned(),
                Icon::Chat,
                INDIGO_400,
            )
        }
        ContextMenuTarget::Message(msg_id) => {
            let author = state
                .mensajes
                .iter()
                .find(|m| m.id == *msg_id)
                .map_or("Mensaje", |m| m.autor_nombre.as_str());
            (
                render_message_context_menu(state, msg_id),
                metrics.modal_width(296.0),
                crate::physics_widgets::MorphPopoverAlign::BesideOrigin,
                format!("Mensaje de {author}"),
                Icon::Reply,
                ACCENT_RESONANCE_CYAN,
            )
        }
        ContextMenuTarget::User { user_id, handle } => (
            render_user_context_menu(state, user_id, handle),
            metrics.modal_width(300.0),
            crate::physics_widgets::MorphPopoverAlign::BesideOrigin,
            format!("@{handle}"),
            Icon::User,
            ACCENT_RESONANCE_CYAN,
        ),
        ContextMenuTarget::Image {
            file_path,
            file_name,
            msg_id,
        } => (
            render_image_context_menu(state, file_path, file_name, msg_id.as_deref()),
            metrics.modal_width(280.0),
            crate::physics_widgets::MorphPopoverAlign::BesideOrigin,
            file_name.clone(),
            Icon::Image,
            INDIGO_400,
        ),
        ContextMenuTarget::CallParticipant { user_id, handle } => (
            render_call_participant_context_menu(state, user_id, handle),
            metrics.modal_width(340.0),
            crate::physics_widgets::MorphPopoverAlign::BesideOrigin,
            format!("@{handle}"),
            Icon::Users,
            ACCENT_EMERALD_SYNC,
        ),
        ContextMenuTarget::RemoteStream {
            user_id,
            display_name,
        } => (
            render_remote_stream_context_menu(state, user_id, display_name),
            metrics.modal_width(320.0),
            crate::physics_widgets::MorphPopoverAlign::BesideOrigin,
            format!("Directo de {display_name}"),
            Icon::ScreenShare,
            ACCENT_RESONANCE_CYAN,
        ),
    };

    let origin_rect = if let Some(orig) = state.context_menu_origin {
        iced::Rectangle {
            x: orig.x,
            y: orig.y,
            width: orig.width.max(12.0),
            height: orig.height.max(12.0),
        }
    } else {
        iced::Rectangle {
            x: win_w * 0.5 - 20.0,
            y: win_h * 0.5 - 16.0,
            width: 40.0,
            height: 32.0,
        }
    };

    let replica_pill = container(
        row![
            replica_icon.view(13.0, replica_col),
            Space::with_width(6),
            text(replica_label)
                .size(11)
                .color(TEXT_PRIMARY)
                .wrapping(text::Wrapping::None),
        ]
        .align_y(Alignment::Center),
    )
    .padding([6, 10])
    .width(Length::Fill)
    .height(Length::Fill)
    .align_y(Alignment::Center);

    // 100% opaque obsidian surface + pre-composited crisp hairline border (zero bleed-through
    // from colorful call tiles behind the popover and zero alpha-mismatch corner aliasing).
    let bg = Color::from_rgb(0.072, 0.076, 0.098);
    let border = composite_over(bg, Color::WHITE, 0.14);
    let max_h = (win_h - 36.0).clamp(200.0, 560.0);

    Some(
        crate::physics_widgets::MorphPopover::new(
            replica_pill,
            scrollable(
                container(menu_inner)
                    .padding([10, 12])
                    .width(Length::Fill),
            )
            .height(Length::Shrink)
            .style(dark_scrollable_style),
            origin_rect,
            target_w,
            max_h,
            10.0,
            raw_t,
            bg,
            border,
            12.0,
            16.0,
            0.0,
            align,
            EchoUiMessage::CloseContextMenu,
        )
        .into(),
    )
}

#[allow(clippy::too_many_lines)]
fn render_conversation_context_menu<'a>(
    state: &'a EchoUiState,
    conv_id: &str,
) -> Element<'a, EchoUiMessage> {
    let conv_opt = state.conversaciones.iter().find(|c| c.id == conv_id);
    let title = conv_opt.map_or("Conversación", |c| c.titulo.as_str());
    let is_group = conv_opt.is_some_and(echo_storage::models::ConversacionSummary::es_grupo);
    let has_unread = conv_opt.is_some_and(|c| c.mensajes_no_leidos > 0);
    let my_role = state.my_role_in_conversacion(conv_id);

    let mut col = column![
        row![
            text(title).size(14).color(TEXT_PRIMARY),
            Space::with_width(Length::Fill),
            button(Icon::Close.view(13.0, TEXT_MUTED))
                .padding([2, 6])
                .style(ghost_text_button_style)
                .on_press(EchoUiMessage::CloseContextMenu),
        ]
        .align_y(Alignment::Center),
        horizontal_rule(1).style(subtle_rule_style),
    ]
    .spacing(6);

    if is_group {
        col = col.push(context_menu_item(
            Icon::Users,
            INDIGO_400,
            "Ver información y miembros",
            EchoUiMessage::ToggleRightInspector,
        ));
        if my_role.can_edit_group_properties() {
            col = col.push(context_menu_item(
                Icon::Edit,
                ACCENT_RESONANCE_CYAN,
                "Editar nombre, descripción y foto",
                EchoUiMessage::ToggleRightInspector,
            ));
        }
        if my_role.can_add_participants() {
            col = col.push(context_menu_item(
                Icon::UserPlus,
                ACCENT_EMERALD_SYNC,
                "Añadir participantes",
                EchoUiMessage::ToggleRightInspector,
            ));
        }
        if has_unread {
            col = col.push(context_menu_item(
                Icon::Check,
                TEXT_MUTED,
                "Marcar como leído",
                EchoUiMessage::MarkConversationRead(conv_id.to_owned()),
            ));
        } else {
            col = col.push(context_menu_item(
                Icon::Chat,
                UNREAD_PURPLE_BRIGHT,
                "Marcar como no leído",
                EchoUiMessage::MarkConversationUnread(conv_id.to_owned()),
            ));
        }
        col = col.push(horizontal_rule(1).style(subtle_rule_style));
        col = col.push(context_menu_item(
            Icon::LogOut,
            ACCENT_HARMONIC_AMBER,
            "Salir del grupo",
            EchoUiMessage::LeaveActiveGroup,
        ));
        if my_role.can_delete_group() {
            col = col.push(context_menu_item(
                Icon::Trash,
                ACCENT_CRIMSON,
                "Eliminar grupo para todos",
                EchoUiMessage::DeleteActiveGroupForAll,
            ));
        }
    } else {
        col = col
            .push(context_menu_item(
                Icon::User,
                ACCENT_RESONANCE_CYAN,
                "Ver perfil de contacto",
                EchoUiMessage::InspectUserByHandle(title.to_owned()),
            ))
            .push(context_menu_item(
                Icon::Phone,
                ACCENT_EMERALD_SYNC,
                "Iniciar llamada de voz",
                EchoUiMessage::SwitchWorkspacePane(ActiveWorkspacePane::SpatialRoom3D),
            ))
            .push(context_menu_item(
                Icon::ScreenShare,
                INDIGO_400,
                "Compartir pantalla",
                EchoUiMessage::SwitchWorkspacePane(ActiveWorkspacePane::SpatialRoom3D),
            ));
        if has_unread {
            col = col.push(context_menu_item(
                Icon::Check,
                TEXT_MUTED,
                "Marcar como leído",
                EchoUiMessage::MarkConversationRead(conv_id.to_owned()),
            ));
        } else {
            col = col.push(context_menu_item(
                Icon::Chat,
                UNREAD_PURPLE_BRIGHT,
                "Marcar como no leído",
                EchoUiMessage::MarkConversationUnread(conv_id.to_owned()),
            ));
        }
        col = col
            .push(horizontal_rule(1).style(subtle_rule_style))
            .push(context_menu_item(
                Icon::LogOut,
                ACCENT_CRIMSON,
                "Eliminar amigo / Cerrar conversación",
                EchoUiMessage::LeaveActiveGroup,
            ));
    }

    // Notification mute / unmute controls (1h, 5h, 1d, 1w, Indefinite) for both groups and 1-on-1 DMs
    let is_muted_notif = state.is_conversation_muted_now(conv_id);
    col = col.push(horizontal_rule(1).style(subtle_rule_style));
    if is_muted_notif {
        col = col.push(context_menu_item(
            Icon::Bell,
            ACCENT_EMERALD_SYNC,
            "Desilenciar notificaciones",
            EchoUiMessage::UnmuteConversationNotifications(conv_id.to_owned()),
        ));
    } else {
        let mut mute_chips_row = row![].spacing(5);
        for (label, secs) in [
            ("1 hora", Some(3_600_i64)),
            ("5 horas", Some(18_000_i64)),
            ("1 día", Some(86_400_i64)),
            ("1 semana", Some(604_800_i64)),
            ("Indefinido", None),
        ] {
            mute_chips_row = mute_chips_row.push(
                button(text(label).size(11).color(TEXT_PRIMARY))
                    .padding([4, 9])
                    .style(subtle_pill_button_style(false))
                    .on_press(EchoUiMessage::MuteConversationNotifications {
                        conv_id: conv_id.to_owned(),
                        duration_secs: secs,
                    }),
            );
        }
        let mute_chips = mute_chips_row.wrap();
        col = col.push(
            column![
                row![
                    Icon::BellOff.view(13.0, ACCENT_HARMONIC_AMBER),
                    Space::with_width(6),
                    text("Silenciar notificaciones")
                        .size(12)
                        .color(ACCENT_HARMONIC_AMBER),
                ]
                .align_y(Alignment::Center),
                mute_chips,
            ]
            .spacing(6)
            .padding([4, 6]),
        );
    }

    container(col)
        .padding(14)
        .width(Length::Fill)
        .into()
}

fn render_message_context_menu<'a>(
    state: &'a EchoUiState,
    msg_id: &str,
) -> Element<'a, EchoUiMessage> {
    let Some(msg) = state.mensajes.iter().find(|m| m.id == msg_id) else {
        return container(text("Mensaje no disponible").size(12)).padding(14).into();
    };
    if msg.is_deleted_tombstone() {
        return container(
            column![
                row![
                    text("Mensaje eliminado").size(13).color(TEXT_MUTED),
                    Space::with_width(Length::Fill),
                    button(Icon::Close.view(13.0, TEXT_MUTED))
                        .padding([2, 6])
                        .style(ghost_text_button_style)
                        .on_press(EchoUiMessage::CloseContextMenu),
                ]
                .align_y(Alignment::Center),
            ]
            .spacing(6),
        )
        .padding(14)
        .width(Length::Fill)
        .into();
    }
    let can_delete = state.can_delete_message_now(msg);

    let mut col = column![
        row![
            text(format!("Mensaje de {}", msg.autor_nombre))
                .size(13)
                .color(TEXT_PRIMARY),
            Space::with_width(Length::Fill),
            button(Icon::Close.view(13.0, TEXT_MUTED))
                .padding([2, 6])
                .style(ghost_text_button_style)
                .on_press(EchoUiMessage::CloseContextMenu),
        ]
        .align_y(Alignment::Center),
        horizontal_rule(1),
        context_menu_item(
            Icon::Reply,
            INDIGO_400,
            "Responder mensaje",
            EchoUiMessage::SetReplyTarget(Some(msg.id.clone())),
        ),
        context_menu_item(
            Icon::Copy,
            TEXT_PRIMARY,
            "Copiar texto al portapapeles",
            EchoUiMessage::CopyMessageText(msg.plain_text_display()),
        ),
        context_menu_item(
            Icon::User,
            ACCENT_RESONANCE_CYAN,
            &format!("Mencionar a @{}", msg.autor_id_publico),
            EchoUiMessage::InsertMentionHandle(msg.autor_id_publico.clone()),
        ),
    ]
    .spacing(6);

    if let Some(first_tag) = msg.etiquetas_cluster.first() {
        col = col.push(context_menu_item(
            Icon::Hash,
            ACCENT_HARMONIC_AMBER,
            &format!("Filtrar por {first_tag}"),
            EchoUiMessage::FilterByClusterTag(Some(first_tag.clone())),
        ));
    }

    if can_delete {
        col = col.push(horizontal_rule(1)).push(context_menu_item(
            Icon::Trash,
            ACCENT_CRIMSON,
            "Eliminar mensaje",
            EchoUiMessage::DeleteMessage(msg.id.clone()),
        ));
    }

    container(col)
        .padding(14)
        .width(Length::Fill)
        .into()
}

fn render_user_context_menu<'a>(
    state: &'a EchoUiState,
    user_id: &str,
    handle: &str,
) -> Element<'a, EchoUiMessage> {
    let resolved_user = state.todos_usuarios.iter().find(|u| {
        (!user_id.is_empty() && u.id == user_id)
            || (!handle.is_empty() && u.id_publico.eq_ignore_ascii_case(handle))
    });
    let uid = resolved_user.map_or_else(|| user_id.to_owned(), |u| u.id.clone());
    let uhandle = resolved_user.map_or_else(|| handle.to_owned(), |u| u.id_publico.clone());
    let uname = resolved_user.map_or_else(|| format!("@{uhandle}"), |u| u.nombre.clone());

    let is_group = state
        .active_conversacion()
        .is_some_and(echo_storage::models::ConversacionSummary::es_grupo);
    let my_role = state.my_role_in_active_group();
    let target_part = state.participantes.iter().find(|p| p.usuario.id == uid);
    let is_self = uid == state.local_user.id;

    let mut col = column![
        row![
            text(uname).size(14).color(TEXT_PRIMARY),
            Space::with_width(Length::Fill),
            button(Icon::Close.view(13.0, TEXT_MUTED))
                .padding([2, 6])
                .style(ghost_text_button_style)
                .on_press(EchoUiMessage::CloseContextMenu),
        ]
        .align_y(Alignment::Center),
        horizontal_rule(1),
        context_menu_item(
            Icon::User,
            ACCENT_RESONANCE_CYAN,
            "Ver perfil completo",
            EchoUiMessage::InspectUserByHandle(uhandle.clone()),
        ),
        context_menu_item(
            Icon::Chat,
            INDIGO_400,
            "Enviar mensaje privado",
            EchoUiMessage::OpenFriendDirectChat(uid.clone()),
        ),
        context_menu_item(
            Icon::Edit,
            TEXT_PRIMARY,
            &format!("Mencionar (@{uhandle})"),
            EchoUiMessage::InsertMentionHandle(uhandle),
        ),
    ]
    .spacing(6);

    if is_group && !is_self {
        if let Some(part) = target_part {
            let target_role = part.nivel_rol();
            let can_promote = my_role.can_promote_to_admin(target_role);
            let can_demote = my_role.can_demote_admin(target_role);
            let can_transfer = my_role.can_transfer_ownership(is_self);
            let can_kick = my_role.can_expel(target_role, is_self);
            let active_timeout =
                state.active_timeout_remaining_secs(&state.active_conversacion_id, &uid);

            if can_promote || can_demote || can_transfer || can_kick {
                col = col.push(horizontal_rule(1).style(subtle_rule_style));
            }
            // Lift an active temporary timeout right from the Group Members list!
            if active_timeout.is_some() && can_kick {
                col = col.push(context_menu_item(
                    Icon::Clock,
                    ACCENT_EMERALD_SYNC,
                    "Quitar expulsión temporal",
                    EchoUiMessage::LiftMemberTimeout {
                        conv_id: state.active_conversacion_id.clone(),
                        user_id: uid.clone(),
                    },
                ));
            }
            if can_promote {
                col = col.push(context_menu_item(
                    Icon::Shield,
                    ACCENT_EMERALD_SYNC,
                    "Hacer administrador",
                    EchoUiMessage::PromoteMemberToAdmin(uid.clone()),
                ));
            }
            if can_demote {
                col = col.push(context_menu_item(
                    Icon::Shield,
                    ACCENT_HARMONIC_AMBER,
                    "Quitar administrador",
                    EchoUiMessage::DemoteAdminToMember(uid.clone()),
                ));
            }
            if can_transfer {
                col = col.push(context_menu_item(
                    Icon::Crown,
                    ACCENT_HARMONIC_AMBER,
                    "Transferir propiedad",
                    EchoUiMessage::TransferGroupOwnership(uid.clone()),
                ));
            }
            if can_kick {
                col = col.push(context_menu_item(
                    Icon::UserMinus,
                    ACCENT_CRIMSON,
                    "Expulsar del grupo",
                    EchoUiMessage::ExpelMemberFromActiveGroup(uid.clone()),
                ));
            }
        }
    }

    container(col)
        .padding(14)
        .width(Length::Fill)
        .into()
}

fn render_remote_stream_context_menu<'a>(
    state: &'a EchoUiState,
    user_id: &str,
    display_name: &str,
) -> Element<'a, EchoUiMessage> {
    let tile_st = state.remote_screen_tiles.get(user_id);
    let saved_pref = state.peer_audio_prefs.get(user_id).copied().unwrap_or_default();
    let is_watching = tile_st.is_some_and(|t| t.is_watching);
    let audio_muted = tile_st.map_or(saved_pref.stream_muted, |t| t.audio_muted);
    let volume_pct = tile_st.map_or(saved_pref.stream_volume_pct, |t| t.audio_volume_pct);
    let uid_vol = user_id.to_owned();
    let uid_mute = user_id.to_owned();
    let uid_watch = user_id.to_owned();

    let mut col = column![
        row![
            Icon::ScreenShare.view(14.0, ACCENT_RESONANCE_CYAN),
            Space::with_width(6),
            text(format!("Directo de {display_name}"))
                .size(14)
                .color(TEXT_PRIMARY),
            Space::with_width(Length::Fill),
            button(Icon::Close.view(13.0, TEXT_MUTED))
                .padding([2, 6])
                .style(ghost_text_button_style)
                .on_press(EchoUiMessage::CloseContextMenu),
        ]
        .align_y(Alignment::Center),
        horizontal_rule(1).style(subtle_rule_style),
        container(
            column![
                row![
                    if audio_muted {
                        Icon::VolumeOff.view(13.0, ACCENT_CRIMSON)
                    } else {
                        Icon::Volume.view(13.0, ACCENT_EMERALD_SYNC)
                    },
                    Space::with_width(6),
                    text("Volumen de la retransmisión")
                        .size(12)
                        .color(TEXT_PRIMARY),
                    Space::with_width(Length::Fill),
                    text(if audio_muted {
                        "Silenciado".to_owned()
                    } else {
                        format!("{volume_pct:.0}%")
                    })
                    .size(12)
                    .color(if audio_muted {
                        ACCENT_CRIMSON
                    } else {
                        ACCENT_RESONANCE_CYAN
                    }),
                ]
                .align_y(Alignment::Center),
                slider(0.0..=200.0, volume_pct, move |v| {
                    EchoUiMessage::SetRemoteScreenAudioVolume {
                        user_id: uid_vol.clone(),
                        volume_pct: v,
                    }
                })
                .step(1.0_f32),
                row![
                    text("0%").size(9).color(TEXT_ZINC_500),
                    Space::with_width(Length::Fill),
                    text("100%").size(9).color(TEXT_ZINC_500),
                    Space::with_width(Length::Fill),
                    text("200%").size(9).color(ACCENT_EMERALD_SYNC),
                ],
                text("Ajusta de forma independiente el volumen del audio de esta retransmisión (hasta 200%).")
                    .size(10)
                    .color(TEXT_MUTED),
            ]
            .spacing(5),
        )
        .padding([8, 10])
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style),
        context_menu_item(
            if audio_muted {
                Icon::Volume
            } else {
                Icon::VolumeOff
            },
            if audio_muted {
                ACCENT_EMERALD_SYNC
            } else {
                ACCENT_HARMONIC_AMBER
            },
            if audio_muted {
                "Activar audio de la retransmisión"
            } else {
                "Silenciar audio de la retransmisión"
            },
            EchoUiMessage::ToggleRemoteScreenAudioMute(uid_mute),
        ),
    ]
    .spacing(6);

    if is_watching {
        col = col.push(context_menu_item(
            Icon::EyeOff,
            ACCENT_CRIMSON,
            "Dejar de ver retransmisión",
            EchoUiMessage::UnwatchRemoteScreen(uid_watch),
        ));
    } else {
        col = col.push(context_menu_item(
            Icon::Eye,
            ACCENT_RESONANCE_CYAN,
            "Ver retransmisión",
            EchoUiMessage::WatchRemoteScreen(uid_watch),
        ));
    }

    col.into()
}

#[allow(clippy::too_many_lines)]
fn render_call_participant_context_menu<'a>(
    state: &'a EchoUiState,
    user_id: &str,
    handle: &str,
) -> Element<'a, EchoUiMessage> {
    let is_self = user_id == state.local_user.id;
    let peer_opt = state
        .spatial_avatars
        .iter()
        .find(|p| p.user_id == user_id);
    let display_name = if is_self {
        let base = if state.local_user.nombre.trim().is_empty() {
            format!("@{handle}")
        } else {
            state.local_user.nombre.clone()
        };
        format!("{base} (Tú)")
    } else {
        peer_opt
            .map(|p| p.nombre.clone())
            .unwrap_or_else(|| format!("@{handle}"))
    };
    let volume_pct = if is_self {
        state.mic_volume_pct
    } else {
        peer_opt.map_or(100.0, |p| p.volume_pct)
    };
    let peer_is_muted = peer_opt.is_some_and(|p| p.is_muted);
    let peer_self_muted = peer_opt.is_some_and(|p| p.self_muted);
    let peer_server_muted = peer_opt.is_some_and(|p| p.server_muted);
    let peer_is_deafened = if is_self {
        state.is_deafened
    } else {
        peer_opt.is_some_and(|p| p.is_deafened)
    };
    let peer_server_deafened = peer_opt.is_some_and(|p| p.server_deafened);
    let is_locally_muted = state.locally_muted_peers.contains(user_id);

    if is_self {
        let uid_vol = user_id.to_owned();
        return column![
            row![
                text(display_name).size(13).color(TEXT_PRIMARY),
                Space::with_width(Length::Fill),
                button(
                    container(Icon::Close.view(12.0, TEXT_MUTED))
                        .width(Length::Fixed(22.0))
                        .height(Length::Fixed(22.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .padding(0)
                .style(ghost_text_button_style)
                .on_press(EchoUiMessage::CloseContextMenu),
            ]
            .align_y(Alignment::Center),
            horizontal_rule(1).style(subtle_rule_style),
            // Local microphone transmit gain slider 0%..=200% (stacks cleanly with remote peers' 200%!)
            container(
                column![
                    row![
                        Icon::Mic.view(12.0, ACCENT_EMERALD_SYNC),
                        Space::with_width(6),
                        text("Volumen de mi micrófono").size(11).color(TEXT_PRIMARY),
                        Space::with_width(Length::Fill),
                        text(format!("{volume_pct:.0}%"))
                            .size(11)
                            .color(ACCENT_RESONANCE_CYAN),
                    ]
                    .align_y(Alignment::Center),
                    slider(0.0..=200.0, volume_pct, move |v| {
                        EchoUiMessage::SetParticipantVolume {
                            user_id: uid_vol.clone(),
                            volume_pct: v,
                        }
                    })
                    .step(1.0_f32),
                    row![
                        text("0%").size(9).color(TEXT_ZINC_500),
                        Space::with_width(Length::Fill),
                        text("100%").size(9).color(TEXT_ZINC_500),
                        Space::with_width(Length::Fill),
                        text("200%").size(9).color(ACCENT_EMERALD_SYNC),
                    ],
                    text("Aumenta tu voz saliente hasta un 200% (los demás aún pueden subirte otro 200%).")
                        .size(10)
                        .color(TEXT_MUTED),
                ]
                .spacing(4),
            )
            .padding([8, 10])
            .width(Length::Fill)
            .clip(true)
            .style(resonance_card_style),
            context_menu_item(
                Icon::Shield,
                if state.noise_suppression_enabled {
                    ACCENT_EMERALD_SYNC
                } else {
                    TEXT_ZINC_500
                },
                if state.noise_suppression_enabled {
                    "Supresión de ruido: Activada"
                } else {
                    "Supresión de ruido: Desactivada"
                },
                EchoUiMessage::ToggleNoiseSuppression,
            ),
            context_menu_item(
                if peer_is_muted {
                    Icon::Mic
                } else {
                    Icon::MicOff
                },
                if peer_is_muted {
                    ACCENT_EMERALD_SYNC
                } else {
                    ACCENT_HARMONIC_AMBER
                },
                if peer_is_muted {
                    "Activar mi micrófono"
                } else {
                    "Silenciar mi micrófono"
                },
                EchoUiMessage::ToggleLocalMute,
            ),
            context_menu_item(
                if peer_is_deafened {
                    Icon::Headphones
                } else {
                    Icon::HeadphonesOff
                },
                if peer_is_deafened {
                    ACCENT_EMERALD_SYNC
                } else {
                    ACCENT_CRIMSON
                },
                if peer_is_deafened {
                    "Quitar ensordecimiento"
                } else {
                    "Ensordecerme"
                },
                EchoUiMessage::ToggleLocalDeafen,
            ),
        ]
        .spacing(4)
        .into();
    }

    let call_conv_id = state.call_context_conv_id().to_owned();
    let is_group = state
        .conversaciones
        .iter()
        .find(|c| c.id == call_conv_id)
        .is_some_and(echo_storage::models::ConversacionSummary::es_grupo);
    let my_role = state.my_role_in_conversacion(&call_conv_id);
    let target_role = state
        .cached_participants_by_conv
        .get(&call_conv_id)
        .unwrap_or(&state.participantes)
        .iter()
        .find(|p| p.usuario.id == user_id)
        .map_or(RolGrupoNivel::Miembro, echo_storage::models::ParticipanteDetail::nivel_rol);
    let is_admin_or_owner = matches!(my_role, RolGrupoNivel::Propietario | RolGrupoNivel::Admin);
    let can_timeout = is_group && my_role.can_expel(target_role, user_id == state.local_user.id);

    let uid_vol = user_id.to_owned();
    let mut col = column![
        row![
            text(display_name).size(13).color(TEXT_PRIMARY),
            Space::with_width(Length::Fill),
            button(
                container(Icon::Close.view(12.0, TEXT_MUTED))
                    .width(Length::Fixed(22.0))
                    .height(Length::Fixed(22.0))
                    .center_x(Length::Fixed(22.0))
                    .center_y(Length::Fixed(22.0)),
            )
            .padding(0)
            .style(ghost_text_button_style)
            .on_press(EchoUiMessage::CloseContextMenu),
        ]
        .align_y(Alignment::Center),
        horizontal_rule(1).style(subtle_rule_style),
        // 1. Per-user volume slider 0%..=200% (1% precision: 11%, 43%, 88%, 175%...)
        container(
            column![
                row![
                    Icon::Volume.view(13.0, INDIGO_400),
                    Space::with_width(6),
                    text("Volumen de usuario").size(12).color(TEXT_PRIMARY),
                    Space::with_width(Length::Fill),
                    text(format!("{volume_pct:.0}%"))
                        .size(12)
                        .color(ACCENT_RESONANCE_CYAN),
                ]
                .align_y(Alignment::Center),
                slider(0.0..=200.0, volume_pct, move |v| {
                    EchoUiMessage::SetParticipantVolume {
                        user_id: uid_vol.clone(),
                        volume_pct: v,
                    }
                })
                .step(1.0_f32),
                row![
                    text("0%").size(9).color(TEXT_ZINC_500),
                    Space::with_width(Length::Fill),
                    text("100%").size(9).color(TEXT_ZINC_500),
                    Space::with_width(Length::Fill),
                    text("200%").size(9).color(TEXT_ZINC_500),
                ],
            ]
            .spacing(4),
        )
        .padding([7, 9])
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style),
        // 2. Local-only mute ("Silenciar para mí" — distinct from remote mute!)
        context_menu_item(
            if is_locally_muted {
                Icon::Volume
            } else {
                Icon::VolumeOff
            },
            if is_locally_muted {
                ACCENT_EMERALD_SYNC
            } else {
                UNREAD_PURPLE_BRIGHT
            },
            if is_locally_muted {
                "Quitar silencio (para mí)"
            } else {
                "Silenciar para mí"
            },
            EchoUiMessage::ToggleLocalMutePeer(user_id.to_owned()),
        ),
    ]
    .spacing(4);

    // 3. Kick from call (ANY group member can kick target; 10-second per-target cooldown prevents instant re-kick)
    if is_group {
        col = col.push(horizontal_rule(1).style(subtle_rule_style));
        if let Some(rem_secs) = state.kick_cooldown_remaining_secs(user_id) {
            col = col.push(
                button(
                    row![
                        Icon::PhoneOff.view(13.0, TEXT_ZINC_500),
                        Space::with_width(8),
                        text(format!("Echar de la llamada ({rem_secs} s)"))
                            .size(12)
                            .color(TEXT_ZINC_500),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([7, 10])
                .width(Length::Fill)
                .style(ghost_text_button_style)
                .on_press_maybe(None),
            );
        } else {
            col = col.push(context_menu_item(
                Icon::PhoneOff,
                ACCENT_HARMONIC_AMBER,
                "Echar de la llamada",
                EchoUiMessage::KickFromCall(user_id.to_owned()),
            ));
        }
    }

    // 4. Remote Mute & Remote Deafen (Admin & Owner ONLY — STRICT PRIVACY: NEVER offer unmute/undeafen
    //    for a user who muted/deafened themselves! Only allow lifting an active server/admin mute!)
    if is_group && is_admin_or_owner {
        if peer_server_muted {
            col = col.push(context_menu_item(
                Icon::Mic,
                ACCENT_EMERALD_SYNC,
                "Quitar silencio (para todos)",
                EchoUiMessage::RemoteMuteCallParticipant {
                    user_id: user_id.to_owned(),
                    muted: false,
                },
            ));
        } else {
            col = col.push(context_menu_item(
                Icon::ServerMicOff,
                ACCENT_CRIMSON,
                "Silenciar micrófono (para todos)",
                EchoUiMessage::RemoteMuteCallParticipant {
                    user_id: user_id.to_owned(),
                    muted: true,
                },
            ));
            if peer_self_muted {
                col = col.push(
                    container(
                        row![
                            Icon::MicOff.view(11.0, ACCENT_HARMONIC_AMBER),
                            Space::with_width(6),
                            text("Se silenció él mismo (privado)")
                                .size(10)
                                .color(TEXT_MUTED),
                        ]
                        .align_y(Alignment::Center),
                    )
                    .padding([2, 9]),
                );
            }
        }
        if peer_server_deafened {
            col = col.push(context_menu_item(
                Icon::Headphones,
                ACCENT_EMERALD_SYNC,
                "Quitar ensordecimiento (servidor)",
                EchoUiMessage::RemoteDeafenCallParticipant {
                    user_id: user_id.to_owned(),
                    deafened: false,
                },
            ));
        } else {
            col = col.push(context_menu_item(
                Icon::HeadphonesOff,
                ACCENT_CRIMSON,
                "Ensordecer usuario",
                EchoUiMessage::RemoteDeafenCallParticipant {
                    user_id: user_id.to_owned(),
                    deafened: true,
                },
            ));
        }
    }

    // 5. Temporary Timeout 10-Level Slider (Owner -> anyone; Admin -> Members ONLY!)
    if can_timeout {
        let lvl = usize::from(state.timeout_slider_level.min(9));
        let (_, dur_label) = TIMEOUT_LEVELS[lvl];
        col = col.push(horizontal_rule(1).style(subtle_rule_style));
        col = col.push(
            container(
                column![
                    row![
                        Icon::Clock.view(13.0, ACCENT_CRIMSON),
                        Space::with_width(6),
                        text("Expulsión temporal").size(12).color(ACCENT_CRIMSON),
                        Space::with_width(Length::Fill),
                        text(dur_label).size(11).color(TEXT_PRIMARY),
                    ]
                    .align_y(Alignment::Center),
                    slider(0_u8..=9_u8, state.timeout_slider_level.min(9), |v| {
                        EchoUiMessage::TimeoutSliderChanged(v)
                    })
                    .step(1_u8),
                    row![
                        text("30s").size(9).color(TEXT_ZINC_500),
                        Space::with_width(Length::Fill),
                        text("15m").size(9).color(TEXT_ZINC_500),
                        Space::with_width(Length::Fill),
                        text("1h").size(9).color(TEXT_ZINC_500),
                        Space::with_width(Length::Fill),
                        text("1 sem").size(9).color(TEXT_ZINC_500),
                    ],
                    button(
                        row![
                            Icon::UserMinus.view(13.0, ACCENT_CRIMSON),
                            Space::with_width(6),
                            text(format!("Echar temporalmente ({dur_label})")).size(12),
                        ]
                        .align_y(Alignment::Center)
                    )
                    .padding([7, 12])
                    .width(Length::Fill)
                    .style(danger_pill_button_style)
                    .on_press(EchoUiMessage::ApplyMemberTimeout {
                        conv_id: call_conv_id,
                        user_id: user_id.to_owned(),
                        level: state.timeout_slider_level.min(9),
                    }),
                ]
                .spacing(6),
            )
            .padding([8, 10])
            .width(Length::Fill)
            .clip(true)
            .style(resonance_card_style),
        );
    }

    container(col)
        .padding(14)
        .width(Length::Fill)
        .into()
}

fn render_image_context_menu<'a>(
    _state: &'a EchoUiState,
    file_path: &str,
    file_name: &str,
    msg_id: Option<&str>,
) -> Element<'a, EchoUiMessage> {
    let size_bytes = std::fs::metadata(file_path).map_or(0, |m| m.len());
    let format_label = std::path::Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map_or_else(|| "IMAGEN".to_owned(), str::to_uppercase);

    let col = column![
        row![
            text(file_name.to_owned()).size(13).color(TEXT_PRIMARY),
            Space::with_width(Length::Fill),
            button(Icon::Close.view(13.0, TEXT_MUTED))
                .padding([2, 6])
                .style(ghost_text_button_style)
                .on_press(EchoUiMessage::CloseContextMenu),
        ]
        .align_y(Alignment::Center),
        horizontal_rule(1),
        context_menu_item(
            Icon::Download,
            ACCENT_EMERALD_SYNC,
            "Guardar imagen...",
            EchoUiMessage::SaveImageAs {
                source_path: file_path.to_owned(),
                suggested_name: file_name.to_owned(),
            },
        ),
        context_menu_item(
            Icon::Copy,
            ACCENT_RESONANCE_CYAN,
            "Copiar imagen",
            EchoUiMessage::CopyImageToClipboard(file_path.to_owned()),
        ),
        context_menu_item(
            Icon::Maximize,
            INDIGO_400,
            "Ver en pantalla completa",
            EchoUiMessage::OpenImageLightbox {
                file_path: file_path.to_owned(),
                file_name: file_name.to_owned(),
                size_bytes,
                format_label,
                source_msg_id: msg_id.map(str::to_owned),
            },
        ),
    ]
    .spacing(6);

    container(col)
        .padding(14)
        .width(Length::Fill)
        .into()
}

fn context_menu_item<'a>(
    icon: Icon,
    color: Color,
    label: &str,
    msg: EchoUiMessage,
) -> Element<'a, EchoUiMessage> {
    button(
        row![
            icon.view(14.0, color),
            Space::with_width(9),
            text(label.to_owned()).size(12).color(color),
        ]
        .align_y(Alignment::Center),
    )
    .padding([6, 9])
    .width(Length::Fill)
    .style(list_item_button_style(false))
    .on_press(msg)
    .into()
}

#[allow(clippy::too_many_lines)]
/// Live Discord-style microphone input sensitivity bar showing:
/// - Below-threshold amber zone (left of threshold) and active emerald green zone (right)
/// - Real-time animated microphone waveform level shadow extending from `-100 dB` to `0 dB`
/// - Crisp white threshold marker line when manual sensitivity is active.
struct MicSensitivityMeterCanvas {
    level_db: f32,
    threshold_db: f32,
    auto_mode: bool,
    gate_open: bool,
}

impl canvas::Program<EchoUiMessage> for MicSensitivityMeterCanvas {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let w = bounds.width.max(1.0);
        let h = bounds.height.max(1.0);
        let r = (h * 0.5).min(8.0);

        let level_t = ((self.level_db + 100.0) / 100.0).clamp(0.0, 1.0);
        let thresh_t = ((self.threshold_db + 100.0) / 100.0).clamp(0.0, 1.0);

        let make_rounded = |x: f32, y: f32, rw: f32, rh: f32, rad: f32| -> canvas::Path {
            let rad = rad.min(rw * 0.5).min(rh * 0.5).max(0.0);
            canvas::Path::new(|b| {
                b.move_to(Point::new(x + rad, y));
                b.line_to(Point::new(x + rw - rad, y));
                b.quadratic_curve_to(Point::new(x + rw, y), Point::new(x + rw, y + rad));
                b.line_to(Point::new(x + rw, y + rh - rad));
                b.quadratic_curve_to(Point::new(x + rw, y + rh), Point::new(x + rw - rad, y + rh));
                b.line_to(Point::new(x + rad, y + rh));
                b.quadratic_curve_to(Point::new(x, y + rh), Point::new(x, y + rh - rad));
                b.line_to(Point::new(x, y + rad));
                b.quadratic_curve_to(Point::new(x, y), Point::new(x + rad, y));
                b.close();
            })
        };

        // 1. Base track (dark obsidian surface)
        frame.fill(
            &make_rounded(0.0, 0.0, w, h, r),
            Color::from_rgb(0.060, 0.064, 0.084),
        );

        // 2. Subtle Discord-style zones: muted amber left of threshold, deep emerald right of threshold
        if !self.auto_mode {
            let tx = (w * thresh_t).clamp(0.0, w);
            if tx > 2.0 {
                frame.fill(
                    &make_rounded(1.0, 1.0, (tx - 1.0).max(0.0), (h - 2.0).max(1.0), r),
                    Color::from_rgba(0.96, 0.62, 0.04, 0.16),
                );
            }
            if w - tx > 2.0 {
                frame.fill(
                    &make_rounded(tx, 1.0, (w - tx - 1.0).max(0.0), (h - 2.0).max(1.0), r),
                    Color::from_rgba(0.06, 0.73, 0.51, 0.16),
                );
            }
        } else {
            frame.fill(
                &make_rounded(1.0, 1.0, (w - 2.0).max(0.0), (h - 2.0).max(1.0), r),
                Color::from_rgba(0.06, 0.73, 0.51, 0.10),
            );
        }

        // 3. Real-time live microphone waveform shadow bar (shows exact live mic reach!)
        let fill_w = (w * level_t).clamp(0.0, w);
        if fill_w > 1.5 {
            let shadow_col = if self.gate_open {
                Color::from_rgba(0.063, 0.725, 0.506, 0.78) // bright emerald green when voice triggers
            } else {
                Color::from_rgba(0.961, 0.620, 0.043, 0.68) // warm amber while below threshold
            };
            frame.fill(
                &make_rounded(1.0, 1.0, (fill_w - 1.0).max(1.0), (h - 2.0).max(1.0), r),
                shadow_col,
            );
            // Soft bright leading-edge wave highlight
            let tip_x = (fill_w - 4.0).max(1.0);
            let tip_w = (fill_w - tip_x).min(4.0).max(1.0);
            let tip_col = if self.gate_open {
                Color::from_rgba(0.55, 0.98, 0.80, 0.90)
            } else {
                Color::from_rgba(0.99, 0.82, 0.35, 0.85)
            };
            frame.fill(
                &canvas::Path::rectangle(
                    Point::new(tip_x, 2.0),
                    Size::new(tip_w, (h - 4.0).max(1.0)),
                ),
                tip_col,
            );
        }

        // 4. Crisp threshold indicator notch in manual mode
        if !self.auto_mode {
            let tx = (w * thresh_t).clamp(2.0, (w - 2.0).max(2.0));
            frame.fill(
                &canvas::Path::rectangle(Point::new(tx - 1.5, 0.0), Size::new(3.0, h)),
                Color::from_rgba(1.0, 1.0, 1.0, 0.92),
            );
        }

        // 5. Crisp outer capsule border
        frame.stroke(
            &make_rounded(0.5, 0.5, (w - 1.0).max(1.0), (h - 1.0).max(1.0), r),
            canvas::Stroke::default()
                .with_width(1.0)
                .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.16)),
        );

        vec![frame.into_geometry()]
    }
}

fn render_profile_voice_and_mic_section(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let ns_on = state.noise_suppression_enabled;
    let auto_on = state.input_sensitivity_auto;
    let thresh_db = state.input_sensitivity_db.clamp(-100.0, 0.0);
    let live_db = state.live_mic_db.clamp(-100.0, 0.0);
    let gate_open = state.live_mic_gate_open;

    let ns_row = row![
        column![
            text("Supresión de ruido inteligente")
                .size(12)
                .color(TEXT_PRIMARY),
            text("Filtra teclado y ventiladores sin cortar tu voz (RNNoise)")
                .size(10)
                .color(TEXT_MUTED),
        ]
        .spacing(2)
        .width(Length::Fill),
        button(
            row![
                Icon::Shield.view(12.0, if ns_on { ACCENT_EMERALD_SYNC } else { TEXT_MUTED }),
                Space::with_width(5),
                text(if ns_on { "Activada" } else { "Desactivada" })
                    .size(11)
                    .color(if ns_on { ACCENT_EMERALD_SYNC } else { TEXT_MUTED }),
            ]
            .align_y(Alignment::Center),
        )
        .padding([5, 10])
        .style(move |theme, status| {
            if ns_on {
                emerald_pill_button_style(theme, status)
            } else {
                subtle_pill_button_style(false)(theme, status)
            }
        })
        .on_press(EchoUiMessage::ToggleNoiseSuppression),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let auto_row = row![
        column![
            text("Sensibilidad de entrada automática")
                .size(12)
                .color(TEXT_PRIMARY),
            text(if auto_on {
                "Ajuste automático inteligente. Mueve el deslizador para fijar un umbral manual."
            } else {
                "Umbral manual activo: solo se transmite cuando la onda supera la marca blanca."
            })
            .size(10)
            .color(TEXT_MUTED),
        ]
        .spacing(2)
        .width(Length::Fill),
        button(
            text(if auto_on { "Automático" } else { "Manual" })
                .size(11)
                .color(if auto_on {
                    ACCENT_RESONANCE_CYAN
                } else {
                    ACCENT_HARMONIC_AMBER
                }),
        )
        .padding([5, 10])
        .style(subtle_pill_button_style(auto_on))
        .on_press(EchoUiMessage::ToggleInputSensitivityAuto),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let meter_canvas = Canvas::new(MicSensitivityMeterCanvas {
        level_db: live_db,
        threshold_db: thresh_db,
        auto_mode: auto_on,
        gate_open,
    })
    .width(Length::Fill)
    .height(Length::Fixed(16.0));

    let status_label = if gate_open {
        "Detectando voz"
    } else if live_db > -95.0 {
        "Por debajo del umbral"
    } else {
        "Habla para probar tu micrófono"
    };

    let meter_header = row![
        Icon::Mic.view(
            12.0,
            if gate_open {
                ACCENT_EMERALD_SYNC
            } else {
                TEXT_MUTED
            },
        ),
        Space::with_width(6),
        text(status_label).size(11).color(if gate_open {
            ACCENT_EMERALD_SYNC
        } else {
            TEXT_MUTED
        }),
        Space::with_width(Length::Fill),
        text(if auto_on {
            format!("Nivel: {live_db:.0} dB")
        } else {
            format!("Umbral: {thresh_db:.0} dB  •  Nivel: {live_db:.0} dB")
        })
        .size(10)
        .color(ACCENT_RESONANCE_CYAN),
    ]
    .align_y(Alignment::Center);

    let sensitivity_slider = slider(-100.0..=0.0, thresh_db, EchoUiMessage::InputSensitivityDbChanged)
        .step(1.0_f32);

    let scale_row = row![
        text("-100 dB (más sensible)").size(9).color(TEXT_ZINC_500),
        Space::with_width(Length::Fill),
        text("-50 dB").size(9).color(TEXT_ZINC_500),
        Space::with_width(Length::Fill),
        text("0 dB (estricto)").size(9).color(TEXT_ZINC_500),
    ];

    let card_col = column![
        text("VOZ Y MICRÓFONO")
            .size(10)
            .color(ACCENT_RESONANCE_CYAN),
        ns_row,
        horizontal_rule(1).style(subtle_rule_style),
        auto_row,
        meter_header,
        meter_canvas,
        sensitivity_slider,
        scale_row,
    ]
    .spacing(7)
    .width(Length::Fill);

    container(card_col)
        .padding([10, 12])
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style)
        .into()
}

fn render_profile_sounds_and_notifications_section(
    state: &EchoUiState,
) -> Element<'_, EchoUiMessage> {
    use echo_media::audio::AppSoundKind;

    let app_sound_toggle = row![
        column![
            text("Sonidos de la aplicación")
                .size(12)
                .color(TEXT_PRIMARY),
            text("Silencia timbres, avisos y eventos de llamada (no afecta a las voces)")
                .size(10)
                .color(TEXT_MUTED),
        ]
        .spacing(2)
        .width(Length::Fill),
        Space::with_width(8),
        button(
            row![
                if state.app_sounds_muted {
                    Icon::VolumeOff.view(12.0, ACCENT_CRIMSON)
                } else {
                    Icon::Volume.view(12.0, ACCENT_EMERALD_SYNC)
                },
                Space::with_width(5),
                text(if state.app_sounds_muted {
                    "Silenciados"
                } else {
                    "Activados"
                })
                .size(11),
            ]
            .align_y(Alignment::Center),
        )
        .padding([5, 11])
        .style(if state.app_sounds_muted {
            danger_pill_button_style
        } else {
            emerald_pill_button_style
        })
        .on_press(EchoUiMessage::ToggleAppSoundsMuted),
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let win_notif_toggle = row![
        column![
            text("Notificaciones de Windows")
                .size(12)
                .color(TEXT_PRIMARY),
            text("Muestra avisos nativos del escritorio con foto y botones de llamada")
                .size(10)
                .color(TEXT_MUTED),
        ]
        .spacing(2)
        .width(Length::Fill),
        Space::with_width(8),
        button(
            row![
                if state.windows_notifications_enabled {
                    Icon::Bell.view(12.0, ACCENT_EMERALD_SYNC)
                } else {
                    Icon::BellOff.view(12.0, ACCENT_HARMONIC_AMBER)
                },
                Space::with_width(5),
                text(if state.windows_notifications_enabled {
                    "Activadas"
                } else {
                    "Desactivadas"
                })
                .size(11),
            ]
            .align_y(Alignment::Center),
        )
        .padding([5, 11])
        .style(move |t, s| {
            if state.windows_notifications_enabled {
                emerald_pill_button_style(t, s)
            } else {
                subtle_pill_button_style(false)(t, s)
            }
        })
        .on_press(EchoUiMessage::ToggleWindowsNotificationsEnabled),
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let mut slots_col = column![
        text("Sonidos personalizados (WAV, MP3, OGG, FLAC, M4A)")
            .size(11)
            .color(ACCENT_RESONANCE_CYAN),
    ]
    .spacing(6)
    .width(Length::Fill);

    for kind in AppSoundKind::ALL {
        let custom_path = state.custom_sound_paths.get(kind.storage_key());
        let file_label = custom_path
            .and_then(|p| {
                std::path::Path::new(p)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "Por defecto".to_owned());
        let is_custom = custom_path.is_some();

        let mut row_controls = row![
            column![
                text(kind.display_label()).size(11).color(TEXT_PRIMARY),
                text(file_label).size(10).color(if is_custom {
                    ACCENT_EMERALD_SYNC
                } else {
                    TEXT_ZINC_500
                }),
            ]
            .spacing(1)
            .width(Length::Fill),
            button(
                container(Icon::Play.view(11.0, ACCENT_RESONANCE_CYAN))
                    .width(Length::Fixed(24.0))
                    .height(Length::Fixed(24.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .padding(0)
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::PreviewAppSound(kind)),
            button(text("Elegir").size(10))
                .padding([5, 9])
                .style(subtle_pill_button_style(is_custom))
                .on_press(EchoUiMessage::PickCustomSoundFile(kind)),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        if is_custom {
            row_controls = row_controls.push(
                button(text("Restaurar").size(10))
                    .padding([5, 8])
                    .style(danger_pill_button_style)
                    .on_press(EchoUiMessage::ResetCustomSound(kind)),
            );
        }

        slots_col = slots_col.push(row_controls);
    }

    let mut card_col = column![
        text("SONIDOS Y NOTIFICACIONES")
            .size(11)
            .color(INDIGO_400),
        app_sound_toggle,
        win_notif_toggle,
        horizontal_rule(1).style(subtle_rule_style),
        slots_col,
    ]
    .spacing(8)
    .width(Length::Fill);

    if let Some((is_err, ref msg)) = state.sound_feedback {
        card_col = card_col.push(
            text(msg).size(11).color(if is_err {
                ACCENT_CRIMSON
            } else {
                ACCENT_EMERALD_SYNC
            }),
        );
    }

    container(card_col)
        .padding([10, 12])
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style)
        .into()
}

#[allow(clippy::too_many_lines)]
fn render_my_profile_modal(
    state: &EchoUiState,
    cur_w: f32,
    cur_h: f32,
    cur_radius: f32,
    anim_t: f32,
) -> Element<'_, EchoUiMessage> {
    let header = modal_header("Mi Perfil y Ajustes", "Editar tu cuenta, foto de perfil y sesión");

    let avatar_preview: Element<'_, EchoUiMessage> = crate::views::render_user_avatar(
        state,
        Some(state.profile_color_input.as_str()),
        state.local_user.initials(),
        64.0,
        22,
    );

    let upload_label = if state.profile_avatar_uploading {
        "Subiendo foto..."
    } else {
        "Subir foto de perfil"
    };
    let mut upload_photo_btn = button(
        row![
            Icon::Image.view(13.0, ACCENT_RESONANCE_CYAN),
            Space::with_width(6),
            text(upload_label).size(12),
        ]
        .align_y(Alignment::Center),
    )
    .padding([6, 12])
    .style(subtle_pill_button_style(state.profile_avatar_uploading));
    if !state.profile_avatar_uploading {
        upload_photo_btn = upload_photo_btn.on_press(EchoUiMessage::PickProfileAvatarFile);
    }

    let mut avatar_actions_col = column![
        text(&state.local_user.nombre).size(17).color(TEXT_PRIMARY),
        text(format!(
            "@{} • {}",
            state.local_user.id_publico, state.local_user.estado_nombre
        ))
        .size(12)
        .color(status_dot_color(&state.local_user.estado_id)),
    ]
    .spacing(6);

    let mut color_row = row![text("Color de avatar:").size(12).color(TEXT_MUTED)]
        .spacing(8)
        .align_y(Alignment::Center);

    for hex in AVATAR_COLOR_PALETTE {
        let is_selected = state.profile_color_input.eq_ignore_ascii_case(hex);
        let swatch = button(
            container(if is_selected {
                Icon::Check.view(12.0, Color::WHITE)
            } else {
                Space::with_width(12).into()
            })
            .width(Length::Fixed(24.0))
            .height(Length::Fixed(24.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .clip(true)
            .style(avatar_circle_style(Some(hex))),
        )
        .padding(0)
        .style(ghost_text_button_style)
        .on_press(EchoUiMessage::ProfileColorSelected(hex.to_owned()));
        color_row = color_row.push(swatch);
    }

    avatar_actions_col = avatar_actions_col.push(color_row).push(upload_photo_btn);
    if let Some((is_err, ref msg)) = state.profile_avatar_feedback {
        avatar_actions_col = avatar_actions_col.push(
            text(msg).size(11).color(if is_err {
                ACCENT_CRIMSON
            } else {
                ACCENT_EMERALD_SYNC
            }),
        );
    }

    let mut status_row = row![].spacing(6);
    for est in &state.estados {
        let is_current = est.id == state.local_user.estado_id;
        status_row = status_row.push(
            button(text(&est.nombre).size(11))
                .padding([5, 10])
                .style(subtle_pill_button_style(is_current))
                .on_press(EchoUiMessage::ChangeLocalStatus(est.id.clone())),
        );
    }
    let status_row = status_row.wrap();

    let form = column![
        row![avatar_preview, Space::with_width(14), avatar_actions_col]
            .align_y(Alignment::Center),
        container(
            row![
                text(format!(
                    "Servidor: {} • {}",
                    state.api.base_url(),
                    if state.ws_connected {
                        "En línea (tiempo real)"
                    } else {
                        "Reconectando..."
                    }
                ))
                .size(11)
                .color(if state.ws_connected {
                    ACCENT_EMERALD_SYNC
                } else {
                    ACCENT_HARMONIC_AMBER
                }),
            ]
            .align_y(Alignment::Center),
        )
        .padding([6, 10])
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style),
        render_profile_update_row(state),
        text("Estado de presencia").size(12).color(TEXT_MUTED),
        status_row,
        text("Nombre visible").size(12).color(TEXT_MUTED),
        text_input("Tu nombre...", &state.profile_name_input)
            .on_input(EchoUiMessage::ProfileNameChanged)
            .padding([9, 12])
            .size(13)
            .style(floating_input_style),
        text("Identificador público (@usuario)")
            .size(12)
            .color(TEXT_MUTED),
        text_input("usuario_publico", &state.profile_handle_input)
            .on_input(EchoUiMessage::ProfileHandleChanged)
            .padding([9, 12])
            .size(13)
            .style(floating_input_style),
        text("Correo electrónico").size(12).color(TEXT_MUTED),
        text_input("correo@echo.chat", &state.profile_email_input)
            .on_input(EchoUiMessage::ProfileEmailChanged)
            .padding([9, 12])
            .size(13)
            .style(floating_input_style),
        text("Descripción / Biografía").size(12).color(TEXT_MUTED),
        text_input("Tu rol o estado personalizado...", &state.profile_bio_input)
            .on_input(EchoUiMessage::ProfileBioChanged)
            .padding([9, 12])
            .size(13)
            .style(floating_input_style),
        Space::with_height(4),
        render_profile_voice_and_mic_section(state),
        Space::with_height(4),
        render_profile_sounds_and_notifications_section(state),
    ]
    .spacing(8);

    let footer = row![
        button(
            row![
                Icon::LogOut.view(13.0, ACCENT_CRIMSON),
                Space::with_width(6),
                text("Cerrar Sesión").size(12),
            ]
            .align_y(Alignment::Center)
        )
        .padding([8, 14])
        .style(danger_pill_button_style)
        .on_press(EchoUiMessage::LogoutRequested),
        Space::with_width(Length::Fill),
        button(text("Cancelar").size(13))
            .padding([8, 16])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::CloseModal),
        button(
            row![
                Icon::Check.view(14.0, Color::WHITE),
                Space::with_width(6),
                text("Guardar Cambios").size(13),
            ]
            .align_y(Alignment::Center)
        )
        .padding([8, 18])
        .style(primary_pill_button_style)
        .on_press(EchoUiMessage::SaveMyProfileSubmitted),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let pad = (20.0 * (0.50 + 0.50 * anim_t)).max(8.0);
    let mut body = column![
        header,
        horizontal_rule(1).style(subtle_rule_style),
        scrollable(
            container(form)
                .padding(Padding {
                    top: 0.0,
                    right: 16.0,
                    bottom: 0.0,
                    left: 0.0,
                })
                .width(Length::Fill),
        )
        .height(Length::Fill)
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::new()
                .width(6)
                .margin(2)
                .scroller_width(4),
        ))
        .style(dark_scrollable_style),
        horizontal_rule(1).style(subtle_rule_style),
        footer,
    ]
    .spacing(12)
    .padding(pad)
    .height(Length::Fill);
    let _ = &mut body;

    container(body)
        .width(Length::Fixed(cur_w))
    .height(Length::Fixed(cur_h))
    .clip(true)
    .style(modal_card_morph_style(anim_t, cur_radius))
    .into()
}

#[allow(clippy::too_many_lines)]
fn render_user_profile_modal<'a>(
    state: &'a EchoUiState,
    user: &'a UsuarioRecord,
    cur_w: f32,
    cur_h: f32,
    cur_radius: f32,
    anim_t: f32,
) -> Element<'a, EchoUiMessage> {
    let is_self = user.id == state.local_user.id;
    let is_friend = state.amigos.iter().any(|a| a.amigo.id == user.id);
    let show_cal = !is_self && state.modal_show_calendar;

    let header = modal_header(
        if show_cal {
            "Disponibilidad Mutua"
        } else {
            "Perfil de Usuario"
        },
        if show_cal {
            "Contraste de días y horas libres entre ambos (solo lectura)"
        } else {
            "Información de contacto"
        },
    );
    let dot_col = status_dot_color(&user.estado_id);

    let tab_bar: Option<Element<'_, EchoUiMessage>> = if !is_self {
        Some(
            row![
                button(
                    row![
                        Icon::User.view(13.0, if !show_cal { INDIGO_400 } else { TEXT_MUTED }),
                        Space::with_width(6),
                        text("Perfil").size(12),
                    ]
                    .align_y(Alignment::Center)
                )
                .padding([6, 14])
                .style(subtle_pill_button_style(!show_cal))
                .on_press(EchoUiMessage::SetModalCalendarView(false)),
                button(
                    row![
                        Icon::Calendar.view(
                            13.0,
                            if show_cal {
                                ACCENT_EMERALD_SYNC
                            } else {
                                TEXT_MUTED
                            }
                        ),
                        Space::with_width(6),
                        text("Calendario Mutuo").size(12),
                    ]
                    .align_y(Alignment::Center)
                )
                .padding([6, 14])
                .style(if show_cal {
                    emerald_pill_button_style
                } else {
                    modal_subtle_btn_style_inactive
                })
                .on_press(EchoUiMessage::SetModalCalendarView(true)),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        )
    } else {
        None
    };

    let main_body: Element<'_, EchoUiMessage> = if show_cal {
        let members = [
            (state.local_user.id.as_str(), state.local_user.nombre.as_str()),
            (user.id.as_str(), user.nombre.as_str()),
        ];
        render_shared_availability_calendar(
            state,
            &members,
            &format!("Tú y {} • Horas libres simultáneamente", user.nombre),
        )
    } else {
        column![
            row![
                crate::views::render_user_avatar(
                    state,
                    user.url_foto_perfil.as_deref(),
                    user.initials(),
                    64.0,
                    22,
                ),
                Space::with_width(14),
                column![
                    text(&user.nombre).size(18).color(TEXT_PRIMARY),
                    text(format!("@{}", user.id_publico))
                        .size(13)
                        .color(ACCENT_RESONANCE_CYAN),
                    text(format!(
                        "{} • Última conexión: {}",
                        user.estado_nombre,
                        user.ultima_conexion.as_deref().unwrap_or("Reciente")
                    ))
                    .size(12)
                    .color(dot_col),
                ]
                .spacing(4),
            ]
            .align_y(Alignment::Center),
            container(
                column![
                    text("ACERCA DE").size(10).color(TEXT_ZINC_500),
                    text(
                        user.descripcion
                            .as_deref()
                            .unwrap_or("Sin biografía registrada.")
                    )
                    .size(13)
                    .color(TEXT_PRIMARY),
                    Space::with_height(4),
                    text("CORREO").size(10).color(TEXT_ZINC_500),
                    text(&user.correo).size(12).color(TEXT_MUTED),
                ]
                .spacing(4)
            )
            .padding(12)
            .width(Length::Fill)
            .clip(true)
            .style(resonance_card_style),
        ]
        .spacing(14)
        .into()
    };

    let mut actions_row = row![Space::with_width(Length::Fill)]
        .spacing(10)
        .align_y(Alignment::Center);

    if is_self {
        actions_row = actions_row.push(
            button(
                row![
                    Icon::Edit.view(14.0, Color::WHITE),
                    Space::with_width(6),
                    text("Editar Mi Perfil").size(13),
                ]
                .align_y(Alignment::Center),
            )
            .padding([8, 16])
            .style(primary_pill_button_style)
            .on_press(EchoUiMessage::OpenMyProfileModal),
        );
    } else {
        if is_friend {
            actions_row = actions_row.push(
                button(
                    row![
                        Icon::UserMinus.view(14.0, ACCENT_CRIMSON),
                        Space::with_width(6),
                        text("Eliminar Amigo").size(12),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([8, 14])
                .style(danger_pill_button_style)
                .on_press(EchoUiMessage::RemoveFriend(user.id.clone())),
            );
        } else {
            actions_row = actions_row.push(
                button(
                    row![
                        Icon::UserPlus.view(14.0, ACCENT_EMERALD_SYNC),
                        Space::with_width(6),
                        text("Añadir Amigo").size(12),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([8, 14])
                .style(emerald_pill_button_style)
                .on_press(EchoUiMessage::SendFriendRequestToHandle(
                    user.id_publico.clone(),
                )),
            );
        }

        actions_row = actions_row.push(
            button(
                row![
                    Icon::Chat.view(14.0, Color::WHITE),
                    Space::with_width(6),
                    text("Mensaje Directo").size(13),
                ]
                .align_y(Alignment::Center),
            )
            .padding([8, 16])
            .style(primary_pill_button_style)
            .on_press(EchoUiMessage::OpenFriendDirectChat(user.id.clone())),
        );
    }

    let mut card_col = column![header, horizontal_rule(1).style(subtle_rule_style)].spacing(12);
    if let Some(tabs) = tab_bar {
        card_col = card_col.push(tabs);
    }
    let pad = (20.0 * (0.50 + 0.50 * anim_t)).max(8.0);
    card_col = card_col
        .push(container(main_body).height(Length::Fill))
        .push(horizontal_rule(1).style(subtle_rule_style))
        .push(actions_row)
        .padding(pad)
        .height(Length::Fill);

    container(card_col)
        .width(Length::Fixed(cur_w))
        .height(Length::Fixed(cur_h))
        .clip(true)
        .style(modal_card_morph_style(anim_t, cur_radius))
        .into()
}

#[allow(clippy::too_many_lines)]
fn render_create_group_modal(
    state: &EchoUiState,
    cur_w: f32,
    cur_h: f32,
    cur_radius: f32,
    anim_t: f32,
) -> Element<'_, EchoUiMessage> {
    let header = modal_header(
        "Nuevo Chat o Grupo",
        "Elige los contactos que deseas incluir en el grupo o inicia un chat 1 a 1",
    );

    let inputs = column![
        text_input("Nombre del nuevo grupo...", &state.new_group_name)
            .on_input(EchoUiMessage::NewGroupNameChanged)
            .padding([9, 12])
            .size(13)
            .style(floating_input_style),
        text_input("Descripción o propósito del grupo...", &state.new_group_desc)
            .on_input(EchoUiMessage::NewGroupDescChanged)
            .padding([9, 12])
            .size(13)
            .style(floating_input_style),
    ]
    .spacing(8);

    let selected_count = state.selected_group_members.len();
    let count_header = row![
        text("SELECCIONA PARTICIPANTES").size(11).color(TEXT_MUTED),
        Space::with_width(Length::Fill),
        container(
            text(format!("{selected_count} seleccionados"))
                .size(11)
                .color(INDIGO_400)
        )
        .padding([2, 8])
        .clip(true)
        .style(active_resonance_badge_style),
    ]
    .align_y(Alignment::Center);

    let mut contacts_col = column![].spacing(6);
    if state.amigos.is_empty() {
        contacts_col = contacts_col.push(
            container(
                text("Aún no tienes amigos añadidos. Ve a la pestaña de Vínculos y añade contactos por su @usuario.")
                    .size(12)
                    .color(TEXT_MUTED),
            )
            .padding(12)
            .width(Length::Fill)
            .style(resonance_card_style),
        );
    }
    for amigo_item in &state.amigos {
        let user = &amigo_item.amigo;
        let is_checked = state.selected_group_members.contains(&user.id);
        let check_badge = container(if is_checked {
            Icon::Check.view(13.0, INDIGO_400)
        } else {
            Space::with_width(13).into()
        })
        .width(Length::Fixed(22.0))
        .height(Length::Fixed(22.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .clip(true)
        .style(if is_checked {
            active_resonance_badge_style
        } else {
            resonance_card_style
        });

        let row_item = container(
            row![
                button(
                    row![
                        check_badge,
                        Space::with_width(10),
                        crate::views::render_user_avatar(
                            state,
                            user.url_foto_perfil.as_deref(),
                            user.initials(),
                            32.0,
                            11,
                        ),
                        Space::with_width(10),
                        column![
                            text(&user.nombre).size(13).color(TEXT_PRIMARY),
                            text(format!("@{} • {}", user.id_publico, user.estado_nombre))
                                .size(11)
                                .color(TEXT_MUTED),
                        ]
                        .spacing(1),
                    ]
                    .align_y(Alignment::Center)
                )
                .padding([4, 6])
                .width(Length::Fill)
                .style(ghost_text_button_style)
                .on_press(EchoUiMessage::ToggleSelectGroupMember(user.id.clone())),
                button(
                    row![
                        Icon::Chat.view(12.0, ACCENT_RESONANCE_CYAN),
                        Space::with_width(4),
                        text("Chat 1v1").size(11),
                    ]
                    .align_y(Alignment::Center)
                )
                .padding([5, 10])
                .style(subtle_pill_button_style(false))
                .on_press(EchoUiMessage::OpenFriendDirectChat(user.id.clone())),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([6, 10])
        .clip(true)
        .style(resonance_card_style);

        contacts_col = contacts_col.push(row_item);
    }

    let footer = row![
        Space::with_width(Length::Fill),
        button(text("Cancelar").size(13))
            .padding([8, 16])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::CloseModal),
        button(
            row![
                Icon::Plus.view(14.0, Color::WHITE),
                Space::with_width(6),
                text(format!("Crear Grupo ({})", selected_count + 1)).size(13),
            ]
            .align_y(Alignment::Center)
        )
        .padding([8, 18])
        .style(primary_pill_button_style)
        .on_press(EchoUiMessage::CreateGroupSubmitted),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let pad = (20.0 * (0.50 + 0.50 * anim_t)).max(8.0);
    container(
        column![
            header,
            horizontal_rule(1).style(subtle_rule_style),
            inputs,
            count_header,
            scrollable(
                container(contacts_col)
                    .padding(Padding {
                        top: 0.0,
                        right: 14.0,
                        bottom: 0.0,
                        left: 0.0,
                    })
                    .width(Length::Fill),
            )
            .height(Length::Fill)
            .direction(scrollable::Direction::Vertical(
                scrollable::Scrollbar::new()
                    .width(6)
                    .margin(2)
                    .scroller_width(4),
            ))
            .style(dark_scrollable_style),
            horizontal_rule(1).style(subtle_rule_style),
            footer,
        ]
        .spacing(12)
        .padding(pad)
        .height(Length::Fill),
    )
    .width(Length::Fixed(cur_w))
    .height(Length::Fixed(cur_h))
    .clip(true)
    .style(modal_card_morph_style(anim_t, cur_radius))
    .into()
}

#[allow(clippy::too_many_lines)]
fn render_group_info_modal(
    state: &EchoUiState,
    cur_w: f32,
    cur_h: f32,
    cur_radius: f32,
    anim_t: f32,
) -> Element<'_, EchoUiMessage> {
    let conv_opt = state.active_conversacion();
    let is_group = conv_opt.is_some_and(echo_storage::models::ConversacionSummary::es_grupo);
    let my_role = state.my_role_in_active_group();
    let role_badge_text = match my_role {
        RolGrupoNivel::Propietario => "Tu rango: Propietario",
        RolGrupoNivel::Admin => "Tu rango: Administrador",
        RolGrupoNivel::Miembro => "Tu rango: Miembro (Solo lectura)",
    };

    let header = modal_header(
        if is_group {
            "Información y Permisos del Grupo"
        } else {
            "Detalles de la Conversación"
        },
        role_badge_text,
    );

    // 1. Group Properties Box: Editable ONLY if Propietario or Admin; Read-only if Miembro
    let props_box: Element<'_, EchoUiMessage> = if !is_group || my_role.can_edit_group_properties()
    {
        let mut color_swatches = row![text("Color/Foto:").size(11).color(TEXT_MUTED)]
            .spacing(6)
            .align_y(Alignment::Center);
        for hex in AVATAR_COLOR_PALETTE {
            let is_sel = state.edit_group_color_input.eq_ignore_ascii_case(hex);
            color_swatches = color_swatches.push(
                button(
                    container(if is_sel {
                        Icon::Check.view(11.0, Color::WHITE)
                    } else {
                        Space::with_width(11).into()
                    })
                    .width(Length::Fixed(20.0))
                    .height(Length::Fixed(20.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .clip(true)
                    .style(avatar_circle_style(Some(hex))),
                )
                .padding(0)
                .style(ghost_text_button_style)
                .on_press(EchoUiMessage::EditGroupColorSelected(hex.to_owned())),
            );
        }

        container(
            column![
                row![
                    text("PROPIEDADES DEL GRUPO (EDITABLE POR PROPIETARIO / ADMIN)")
                        .size(10)
                        .color(INDIGO_400),
                    Space::with_width(Length::Fill),
                    color_swatches,
                ]
                .align_y(Alignment::Center),
                row![
                    text_input("Nombre del grupo...", &state.edit_group_name_input)
                        .on_input(EchoUiMessage::EditGroupNameChanged)
                        .padding([8, 10])
                        .size(13)
                        .width(Length::FillPortion(2))
                        .style(floating_input_style),
                    text_input("Descripción...", &state.edit_group_desc_input)
                        .on_input(EchoUiMessage::EditGroupDescChanged)
                        .padding([8, 10])
                        .size(13)
                        .width(Length::FillPortion(3))
                        .style(floating_input_style),
                    button(text("Guardar").size(12))
                        .padding([8, 14])
                        .style(primary_pill_button_style)
                        .on_press(EchoUiMessage::SaveGroupInfoSubmitted),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ]
            .spacing(8),
        )
        .padding(12)
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style)
        .into()
    } else {
        container(
            column![
                text("PROPIEDADES DEL GRUPO (MODO SOLO LECTURA PARA MIEMBROS)")
                    .size(10)
                    .color(TEXT_ZINC_500),
                text(&state.edit_group_name_input)
                    .size(15)
                    .color(TEXT_PRIMARY),
                text(if state.edit_group_desc_input.is_empty() {
                    "Sin descripción"
                } else {
                    &state.edit_group_desc_input
                })
                .size(12)
                .color(TEXT_MUTED),
            ]
            .spacing(4),
        )
        .padding(12)
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style)
        .into()
    };

    // 2. Members List with Multi-Admin Promotion, Demotion (Owner only), Ownership Transfer (Owner only), and Strict Expel Rules
    let mut members_col = column![
        text(format!(
            "MIEMBROS Y JERARQUÍA ({})",
            state.participantes.len()
        ))
        .size(11)
        .color(TEXT_MUTED)
    ]
    .spacing(6);

    for part in &state.participantes {
        let is_self = part.usuario.id == state.local_user.id;
        let target_role = part.nivel_rol();
        let dot_color = status_dot_color(&part.usuario.estado_id);
        let in_active_call = state
            .spatial_avatars
            .iter()
            .any(|a| a.user_id == part.usuario.id)
            && state.call_context_conv_id() == state.active_conversacion_id;
        let timeout_rem =
            state.active_timeout_remaining_secs(&state.active_conversacion_id, &part.usuario.id);

        let role_icon = match target_role {
            RolGrupoNivel::Propietario => Icon::Crown.view(13.0, ACCENT_HARMONIC_AMBER),
            RolGrupoNivel::Admin => Icon::Shield.view(13.0, ACCENT_RESONANCE_CYAN),
            RolGrupoNivel::Miembro => Icon::User.view(13.0, TEXT_ZINC_500),
        };

        let mut name_line = row![
            role_icon,
            Space::with_width(5),
            text(if is_self {
                format!("{} (Tú)", part.usuario.nombre)
            } else {
                part.usuario.nombre.clone()
            })
            .size(13)
            .color(TEXT_PRIMARY),
        ]
        .align_y(Alignment::Center);

        // Discreet tiny emerald green dot indicating this member is currently in the call
        if in_active_call {
            name_line = name_line.push(Space::with_width(7)).push(
                container(Space::new(Length::Fixed(7.0), Length::Fixed(7.0)))
                    .clip(true)
                    .style(|_theme: &iced::Theme| container::Style {
                        background: Some(iced::Background::Color(ACCENT_EMERALD_SYNC)),
                        border: iced::Border {
                            radius: 999.0.into(),
                            ..iced::Border::default()
                        },
                        ..container::Style::default()
                    }),
            );
        }

        if let Some(rem) = timeout_rem {
            name_line = name_line.push(Space::with_width(8)).push(
                container(
                    row![
                        Icon::Clock.view(10.0, ACCENT_CRIMSON),
                        Space::with_width(4),
                        text(EchoUiState::format_countdown(rem))
                            .size(10)
                            .color(ACCENT_CRIMSON),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([2, 6])
                .clip(true)
                .style(|_theme: &iced::Theme| container::Style {
                    background: Some(iced::Background::Color(composite_over(
                        ZINC_900,
                        ACCENT_CRIMSON,
                        0.16,
                    ))),
                    border: iced::Border {
                        color: composite_over(ZINC_900, ACCENT_CRIMSON, 0.35),
                        width: 1.0,
                        radius: 999.0.into(),
                    },
                    ..container::Style::default()
                }),
            );
        }

        let member_cid = NestedMemberMorphSource::container_id_for(&part.usuario.id);
        let member_btn: Element<'_, EchoUiMessage> =
            if state.is_nested_member_hidden(&part.usuario.id) {
                container(Space::new(
                    Length::Fixed(state.nested_modal_origin.width.max(40.0)),
                    Length::Fixed(state.nested_modal_origin.height.max(36.0)),
                ))
                .id(member_cid)
                .into()
            } else {
                container(
                    button(
                        row![
                            crate::views::render_user_avatar(
                                state,
                                part.usuario.url_foto_perfil.as_deref(),
                                part.usuario.initials(),
                                32.0,
                                11,
                            ),
                            Space::with_width(10),
                            column![
                                name_line,
                                text(format!(
                                    "@{} • {} • {}",
                                    part.usuario.id_publico,
                                    part.rol_nombre,
                                    part.usuario.estado_nombre
                                ))
                                .size(11)
                                .color(dot_color),
                            ]
                            .spacing(1),
                        ]
                        .align_y(Alignment::Center),
                    )
                    .padding([2, 4])
                    .style(ghost_text_button_style)
                    .on_press(EchoUiMessage::InspectGroupMemberUser(
                        part.usuario.id.clone(),
                    )),
                )
                .id(member_cid)
                .into()
            };

        let mut item_row = row![member_btn, Space::with_width(Length::Fill),]
            .spacing(6)
            .align_y(Alignment::Center);

        if is_group && !is_self {
            if my_role.can_promote_to_admin(target_role) {
                item_row = item_row.push(
                    button(
                        row![
                            Icon::Shield.view(11.0, ACCENT_EMERALD_SYNC),
                            Space::with_width(4),
                            text("Hacer Admin").size(11),
                        ]
                        .align_y(Alignment::Center),
                    )
                    .padding([5, 9])
                    .style(emerald_pill_button_style)
                    .on_press(EchoUiMessage::PromoteMemberToAdmin(
                        part.usuario.id.clone(),
                    )),
                );
            }
            if my_role.can_demote_admin(target_role) {
                item_row = item_row.push(
                    button(text("Quitar Admin").size(11))
                        .padding([5, 9])
                        .style(subtle_pill_button_style(false))
                        .on_press(EchoUiMessage::DemoteAdminToMember(
                            part.usuario.id.clone(),
                        )),
                );
            }
            if my_role.can_transfer_ownership(is_self) {
                item_row = item_row.push(
                    button(
                        row![
                            Icon::Crown.view(11.0, ACCENT_HARMONIC_AMBER),
                            Space::with_width(4),
                            text("Hacer Propietario").size(11),
                        ]
                        .align_y(Alignment::Center),
                    )
                    .padding([5, 9])
                    .style(subtle_pill_button_style(false))
                    .on_press(EchoUiMessage::TransferGroupOwnership(
                        part.usuario.id.clone(),
                    )),
                );
            }
            if my_role.can_expel(target_role, is_self) {
                item_row = item_row.push(
                    button(
                        row![
                            Icon::UserMinus.view(12.0, ACCENT_CRIMSON),
                            Space::with_width(4),
                            text("Expulsar").size(11),
                        ]
                        .align_y(Alignment::Center),
                    )
                    .padding([5, 9])
                    .style(danger_pill_button_style)
                    .on_press(EchoUiMessage::ExpelMemberFromActiveGroup(
                        part.usuario.id.clone(),
                    )),
                );
            }
        }

        let member_card = mouse_area(
            container(item_row)
                .padding([7, 10])
                .width(Length::Fill)
                .clip(true)
                .style(resonance_card_style),
        )
        .on_right_press(EchoUiMessage::OpenContextMenu(ContextMenuTarget::User {
            user_id: part.usuario.id.clone(),
            handle: part.usuario.id_publico.clone(),
        }));

        members_col = members_col.push(member_card);
    }

    // 3. Add New Members Section: Shown EXCLUSIVELY if my_role is Propietario or Admin
    if is_group && my_role.can_add_participants() {
        let non_members: Vec<&UsuarioRecord> = state
            .todos_usuarios
            .iter()
            .filter(|u| !state.participantes.iter().any(|p| p.usuario.id == u.id))
            .collect();

        if !non_members.is_empty() {
            members_col = members_col.push(
                text("AÑADIR PARTICIPANTES AL GRUPO (SOLO PROPIETARIO / ADMIN)")
                    .size(11)
                    .color(ACCENT_EMERALD_SYNC),
            );
            for candidate in non_members {
                members_col = members_col.push(
                    container(
                        row![
                            crate::views::render_user_avatar(
                                state,
                                candidate.url_foto_perfil.as_deref(),
                                candidate.initials(),
                                28.0,
                                10,
                            ),
                            Space::with_width(10),
                            text(&candidate.nombre).size(13).color(TEXT_PRIMARY),
                            Space::with_width(6),
                            text(format!("@{}", candidate.id_publico))
                                .size(11)
                                .color(TEXT_MUTED),
                            Space::with_width(Length::Fill),
                            button(
                                row![
                                    Icon::Plus.view(12.0, ACCENT_EMERALD_SYNC),
                                    Space::with_width(4),
                                    text("Añadir").size(11),
                                ]
                                .align_y(Alignment::Center)
                            )
                            .padding([5, 10])
                            .style(emerald_pill_button_style)
                            .on_press(EchoUiMessage::AddMemberToActiveGroup(candidate.id.clone())),
                        ]
                        .align_y(Alignment::Center),
                    )
                    .padding([6, 10])
                    .width(Length::Fill)
                    .clip(true)
                    .style(resonance_card_style),
                );
            }
        }
    }

    // 4. Footer: Leave Group (everyone) + Delete Group for All (Propietario ONLY)
    let mut footer_row = row![
        button(
            row![
                Icon::LogOut.view(13.0, ACCENT_CRIMSON),
                Space::with_width(6),
                text(if is_group {
                    "Salir del Grupo"
                } else {
                    "Salir de la Conversación"
                })
                .size(12),
            ]
            .align_y(Alignment::Center)
        )
        .padding([8, 14])
        .style(danger_pill_button_style)
        .on_press(EchoUiMessage::LeaveActiveGroup),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    if is_group && my_role.can_delete_group() {
        footer_row = footer_row.push(
            button(
                row![
                    Icon::Trash.view(13.0, ACCENT_CRIMSON),
                    Space::with_width(6),
                    text("Eliminar grupo para todos").size(12),
                ]
                .align_y(Alignment::Center),
            )
            .padding([8, 14])
            .style(danger_pill_button_style)
            .on_press(EchoUiMessage::DeleteActiveGroupForAll),
        );
    }

    footer_row = footer_row
        .push(Space::with_width(Length::Fill))
        .push(
            button(text("Cerrar").size(13))
                .padding([8, 18])
                .style(subtle_pill_button_style(false))
                .on_press(EchoUiMessage::CloseModal),
        );

    let show_cal = state.modal_show_calendar
        && state.nested_user_modal.is_none()
        && state.pending_nested_modal_open.is_none();

    let tab_bar = row![
        button(
            row![
                Icon::Users.view(13.0, if !show_cal { INDIGO_400 } else { TEXT_MUTED }),
                Space::with_width(6),
                text(if is_group {
                    "Info y Miembros"
                } else {
                    "Detalles"
                })
                .size(12),
            ]
            .align_y(Alignment::Center)
        )
        .padding([6, 14])
        .style(subtle_pill_button_style(!show_cal))
        .on_press(EchoUiMessage::SetModalCalendarView(false)),
        button(
            row![
                Icon::Calendar.view(
                    13.0,
                    if show_cal {
                        ACCENT_EMERALD_SYNC
                    } else {
                        TEXT_MUTED
                    }
                ),
                Space::with_width(6),
                text(if is_group {
                    "Calendario del Grupo"
                } else {
                    "Calendario Mutuo"
                })
                .size(12),
            ]
            .align_y(Alignment::Center)
        )
        .padding([6, 14])
        .style(if show_cal {
            emerald_pill_button_style
        } else {
            modal_subtle_btn_style_inactive
        })
        .on_press(EchoUiMessage::SetModalCalendarView(true)),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let modal_content: Element<'_, EchoUiMessage> = if show_cal {
        let members: Vec<(&str, &str)> = if state.participantes.is_empty() {
            vec![(
                state.local_user.id.as_str(),
                state.local_user.nombre.as_str(),
            )]
        } else {
            state
                .participantes
                .iter()
                .map(|p| (p.usuario.id.as_str(), p.usuario.nombre.as_str()))
                .collect()
        };
        let cal_subtitle = if is_group {
            format!(
                "Disponibilidad simultánea de los {} miembros (solo lectura)",
                members.len()
            )
        } else {
            "Días y horas libres simultáneamente entre ambos (solo lectura)".to_owned()
        };
        render_shared_availability_calendar(state, &members, &cal_subtitle)
    } else {
        column![
            props_box,
            scrollable(
                container(members_col)
                    .padding(Padding {
                        top: 0.0,
                        right: 14.0,
                        bottom: 0.0,
                        left: 0.0,
                    })
                    .width(Length::Fill),
            )
            .height(Length::Fill)
            .direction(scrollable::Direction::Vertical(
                scrollable::Scrollbar::new()
                    .width(6)
                    .margin(2)
                    .scroller_width(4),
            ))
            .style(dark_scrollable_style),
        ]
        .spacing(12)
        .height(Length::Fill)
        .into()
    };

    let pad = (20.0 * (0.50 + 0.50 * anim_t)).max(8.0);
    container(
        column![
            header,
            horizontal_rule(1).style(subtle_rule_style),
            tab_bar,
            container(modal_content).height(Length::Fill),
            horizontal_rule(1).style(subtle_rule_style),
            footer_row,
        ]
        .spacing(12)
        .padding(pad)
        .height(Length::Fill),
    )
    .width(Length::Fixed(cur_w))
    .height(Length::Fixed(cur_h))
    .clip(true)
    .style(modal_card_morph_style(anim_t, cur_radius))
    .into()
}

/// Renders the read-only shared availability calendar contrasting every member in `members`
/// simultaneously (used inside Group Info modal and User/Contact Profile modal).
#[allow(clippy::too_many_lines)]
fn render_shared_availability_calendar<'a>(
    state: &'a EchoUiState,
    members: &[(&'a str, &'a str)],
    subtitle: &str,
) -> Element<'a, EchoUiMessage> {
    let month_title = format!(
        "{} {}",
        modal_spanish_month_name(state.modal_cal_month),
        state.modal_cal_year
    );

    let month_nav = row![
        Icon::Calendar.view(14.0, ACCENT_EMERALD_SYNC),
        Space::with_width(6),
        text(subtitle.to_owned()).size(11).color(TEXT_MUTED),
        Space::with_width(Length::Fill),
        button(Icon::ChevronLeft.view(14.0, TEXT_PRIMARY))
            .padding([4, 8])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::NavigateModalCalendarMonth(-1)),
        container(text(month_title).size(12).color(TEXT_PRIMARY)).padding([2, 8]),
        button(Icon::ChevronRight.view(14.0, TEXT_PRIMARY))
            .padding([4, 8])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::NavigateModalCalendarMonth(1)),
    ]
    .spacing(5)
    .align_y(Alignment::Center);

    let weekday_labels = ["Lun", "Mar", "Mié", "Jue", "Vie", "Sáb", "Dom"];
    let mut weekday_header = row![].spacing(4);
    for wname in weekday_labels {
        weekday_header = weekday_header.push(
            container(text(wname).size(10).color(TEXT_ZINC_500))
                .width(Length::FillPortion(1))
                .align_x(Alignment::Center),
        );
    }

    let days_in_m = modal_days_in_month(state.modal_cal_year, state.modal_cal_month);
    let first_offset = NaiveDate::from_ymd_opt(state.modal_cal_year, state.modal_cal_month, 1)
        .map_or(0, |d| d.weekday().num_days_from_monday());

    let mut grid_col = column![weekday_header].spacing(4);
    let mut current_day = 1_u32;

    for week_idx in 0..6 {
        if current_day > days_in_m {
            break;
        }
        let mut week_row = row![].spacing(4);
        for dow in 0..7 {
            if (week_idx == 0 && dow < first_offset) || current_day > days_in_m {
                week_row = week_row.push(Space::with_width(Length::FillPortion(1)));
            } else {
                let d = current_day;
                current_day += 1;
                let is_sel = d == state.modal_cal_day;
                let avail = state.compute_members_day_availability(
                    state.modal_cal_year,
                    state.modal_cal_month,
                    d,
                    members,
                );
                let cell_style = if is_sel {
                    primary_pill_button_style
                } else {
                    match avail.status {
                        DayAvailabilityStatus::Free => emerald_pill_button_style,
                        DayAvailabilityStatus::Partial => amber_pill_button_style,
                        DayAvailabilityStatus::Full => danger_pill_button_style,
                    }
                };
                let badge_col = if is_sel {
                    Color::WHITE
                } else {
                    match avail.status {
                        DayAvailabilityStatus::Free => ACCENT_EMERALD_SYNC,
                        DayAvailabilityStatus::Partial => ACCENT_HARMONIC_AMBER,
                        DayAvailabilityStatus::Full => ACCENT_CRIMSON,
                    }
                };
                let status_lbl = avail.compact_label();
                week_row = week_row.push(
                    button(
                        column![
                            text(format!("{d}")).size(12).color(if is_sel {
                                Color::WHITE
                            } else {
                                TEXT_PRIMARY
                            }),
                            text(status_lbl).size(9).color(badge_col),
                        ]
                        .spacing(1)
                        .align_x(Alignment::Center),
                    )
                    .padding([5, 4])
                    .width(Length::FillPortion(1))
                    .style(cell_style)
                    .on_press(EchoUiMessage::SelectModalCalendarDay(d)),
                );
            }
        }
        grid_col = grid_col.push(week_row);
    }

    let sel_day = state.modal_cal_day.min(days_in_m);
    let sel_day_code =
        EchoUiState::day_of_week_code(state.modal_cal_year, state.modal_cal_month, sel_day);
    let sel_avail = state.compute_members_day_availability(
        state.modal_cal_year,
        state.modal_cal_month,
        sel_day,
        members,
    );
    let sel_badge_color = match sel_avail.status {
        DayAvailabilityStatus::Free => ACCENT_EMERALD_SYNC,
        DayAvailabilityStatus::Partial => ACCENT_HARMONIC_AMBER,
        DayAvailabilityStatus::Full => ACCENT_CRIMSON,
    };
    let day_events = state.compute_members_day_events(
        state.modal_cal_year,
        state.modal_cal_month,
        sel_day,
        members,
    );

    let mut events_col = column![].spacing(7);
    if day_events.is_empty() {
        events_col = events_col.push(
            container(
                column![
                    Icon::Calendar.view(22.0, TEXT_ZINC_500),
                    text("No hay eventos para este día.")
                        .size(12)
                        .color(TEXT_PRIMARY),
                    text(if members.len() > 1 {
                        "Todos tenéis las 24 horas libres."
                    } else {
                        "Tienes las 24 horas libres."
                    })
                    .size(11)
                    .color(ACCENT_EMERALD_SYNC),
                ]
                .spacing(5)
                .align_x(Alignment::Center),
            )
            .padding([24, 14])
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .clip(true)
            .style(resonance_card_style),
        );
    } else {
        for ev in day_events {
            let mut title_row = row![text(ev.title).size(12).color(TEXT_PRIMARY)]
                .spacing(6)
                .align_y(Alignment::Center);
            if ev.is_recurring {
                title_row = title_row.push(
                    container(text("Recurrente").size(9).color(INDIGO_400))
                        .padding([2, 6])
                        .clip(true)
                        .style(active_resonance_badge_style),
                );
            }

            let mut meta_row = row![].spacing(6).align_y(Alignment::Center);
            if let Some(member) = ev.member_name {
                meta_row = meta_row.push(
                    row![
                        Icon::User.view(10.0, ACCENT_RESONANCE_CYAN),
                        Space::with_width(4),
                        text(member).size(10).color(ACCENT_RESONANCE_CYAN),
                    ]
                    .align_y(Alignment::Center),
                );
            }
            meta_row = meta_row.push(
                row![
                    Icon::Clock.view(10.0, ACCENT_HARMONIC_AMBER),
                    Space::with_width(4),
                    text(ev.time_range).size(10).color(TEXT_MUTED),
                ]
                .align_y(Alignment::Center),
            );

            events_col = events_col.push(
                container(column![title_row.wrap(), meta_row.wrap()].spacing(4))
                    .padding([8, 10])
                    .width(Length::Fill)
                    .clip(true)
                    .style(resonance_card_style),
            );
        }
    }

    let left_grid = container(column![grid_col].spacing(6))
        .padding(10)
        .width(Length::FillPortion(6))
        .clip(true)
        .style(resonance_card_style);

    let right_events = container(
        column![
            text("EVENTOS DEL DÍA SELECCIONADO")
                .size(10)
                .color(sel_badge_color),
            row![
                text(format!(
                    "{:02}/{:02}/{} ({sel_day_code})",
                    sel_day, state.modal_cal_month, state.modal_cal_year
                ))
                .size(12)
                .color(TEXT_PRIMARY),
                Space::with_width(Length::Fill),
                container(text(sel_avail.full_label()).size(10).color(sel_badge_color))
                    .padding([2, 7])
                    .clip(true)
                    .style(active_resonance_badge_style),
            ]
            .align_y(Alignment::Center),
            horizontal_rule(1).style(subtle_rule_style),
            scrollable(
                container(events_col)
                    .padding(Padding {
                        top: 0.0,
                        right: 12.0,
                        bottom: 0.0,
                        left: 0.0,
                    })
                    .width(Length::Fill),
            )
            .height(Length::Fixed(
                state.responsive().modal_scroll_height(255.0)
            ))
            .direction(scrollable::Direction::Vertical(
                scrollable::Scrollbar::new()
                    .width(6)
                    .margin(2)
                    .scroller_width(4),
            ))
            .style(dark_scrollable_style),
        ]
        .spacing(7),
    )
    .padding(10)
    .width(Length::FillPortion(5))
    .clip(true)
    .style(resonance_card_style);

    column![
        month_nav,
        row![left_grid, right_events]
            .spacing(10)
            .align_y(Alignment::Start),
    ]
    .spacing(10)
    .into()
}

fn modal_subtle_btn_style_inactive(
    theme: &iced::Theme,
    status: iced::widget::button::Status,
) -> iced::widget::button::Style {
    subtle_pill_button_style(false)(theme, status)
}

const fn modal_spanish_month_name(month: u32) -> &'static str {
    match month {
        1 => "Enero",
        2 => "Febrero",
        3 => "Marzo",
        4 => "Abril",
        5 => "Mayo",
        6 => "Junio",
        7 => "Julio",
        8 => "Agosto",
        9 => "Septiembre",
        10 => "Octubre",
        11 => "Noviembre",
        12 => "Diciembre",
        _ => "Mes",
    }
}

fn modal_days_in_month(year: i32, month: u32) -> u32 {
    let (next_y, next_m) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(next_y, next_m, 1)
        .and_then(|d| d.pred_opt())
        .map_or(30, |d| d.day())
}

fn modal_header<'a>(title: &'a str, subtitle: &'a str) -> Element<'a, EchoUiMessage> {
    row![
        column![
            text(title).size(18).color(TEXT_PRIMARY),
            text(subtitle).size(12).color(TEXT_MUTED),
        ]
        .spacing(2),
        Space::with_width(Length::Fill),
        button(
            container(Icon::Close.view(16.0, TEXT_MUTED))
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
        )
        .width(Length::Fixed(34.0))
        .height(Length::Fixed(34.0))
        .padding(0)
        .style(icon_circle_button_style(false))
        .on_press(EchoUiMessage::CloseModal),
    ]
    .align_y(Alignment::Center)
    .into()
}

/// Compact version & manual update check card inside the "Mi Perfil" modal.
fn render_profile_update_row(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let (status_label, status_color, action_btn): (String, Color, Element<'_, EchoUiMessage>) =
        match &state.update_state {
            AppUpdateState::Idle => (
                format!("Echo Chat v{CURRENT_VERSION}"),
                TEXT_MUTED,
                button(text("Buscar actualizaciones").size(11))
                    .padding([4, 10])
                    .style(subtle_pill_button_style(false))
                    .on_press(EchoUiMessage::CheckForUpdates { manual: true })
                    .into(),
            ),
            AppUpdateState::Checking => (
                format!("Echo Chat v{CURRENT_VERSION} • Comprobando..."),
                ACCENT_RESONANCE_CYAN,
                container(text("Buscando...").size(11).color(TEXT_MUTED))
                    .padding([4, 8])
                    .into(),
            ),
            AppUpdateState::UpToDate => (
                format!("Echo Chat v{CURRENT_VERSION} • Estás al día"),
                ACCENT_EMERALD_SYNC,
                button(text("Comprobar").size(11))
                    .padding([4, 10])
                    .style(subtle_pill_button_style(false))
                    .on_press(EchoUiMessage::CheckForUpdates { manual: true })
                    .into(),
            ),
            AppUpdateState::Available { release, .. } => (
                format!("Nueva versión v{} disponible", release.version),
                ACCENT_EMERALD_SYNC,
                button(
                    row![
                        Icon::Download.view(12.0, ACCENT_EMERALD_SYNC),
                        Space::with_width(5),
                        text(format!("Actualizar a v{}", release.version)).size(11),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([5, 11])
                .style(emerald_pill_button_style)
                .on_press(EchoUiMessage::StartAppUpdate)
                .into(),
            ),
            AppUpdateState::Installing { release, tracker } => {
                let (dl, total, stage) = tracker.snapshot();
                let pct = if total > 0 {
                    #[allow(clippy::cast_precision_loss)]
                    let p = ((dl as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
                    format!("{p:.0}%")
                } else {
                    "...".to_owned()
                };
                let label = match stage {
                    UpdateTransferStage::Downloading => {
                        format!("Descargando v{} ({pct})...", release.version)
                    }
                    UpdateTransferStage::Verifying => "Verificando SHA-256...".to_owned(),
                    UpdateTransferStage::Installing => "Instalando actualización...".to_owned(),
                    UpdateTransferStage::Launching => "Reiniciando Echo...".to_owned(),
                    UpdateTransferStage::Idle => "Preparando...".to_owned(),
                };
                (
                    label,
                    ACCENT_RESONANCE_CYAN,
                    container(text(pct).size(11).color(ACCENT_EMERALD_SYNC))
                        .padding([4, 8])
                        .into(),
                )
            }
            AppUpdateState::Failed { release, .. } => {
                let btn: Element<'_, EchoUiMessage> = if release.is_some() {
                    button(text("Reintentar").size(11))
                        .padding([4, 10])
                        .style(emerald_pill_button_style)
                        .on_press(EchoUiMessage::StartAppUpdate)
                        .into()
                } else {
                    button(text("Reintentar").size(11))
                        .padding([4, 10])
                        .style(subtle_pill_button_style(false))
                        .on_press(EchoUiMessage::CheckForUpdates { manual: true })
                        .into()
                };
                (
                    format!("Echo Chat v{CURRENT_VERSION} • Error al comprobar"),
                    ACCENT_HARMONIC_AMBER,
                    btn,
                )
            }
        };

    container(
        row![
            Icon::Download.view(13.0, status_color),
            Space::with_width(8),
            text(status_label).size(11).color(status_color),
            Space::with_width(Length::Fill),
            action_btn,
        ]
        .align_y(Alignment::Center),
    )
    .padding([6, 10])
    .width(Length::Fill)
    .clip(true)
    .style(resonance_card_style)
    .into()
}

/// Renders the non-intrusive bottom-right floating **Echo Glass** update notification card
/// whenever a newer GitHub Release is available, actively downloading/installing, or errored.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn render_update_overlay(state: &EchoUiState) -> Option<Element<'_, EchoUiMessage>> {
    let card_w = state.responsive().modal_width(376.0);

    let card_inner: Element<'_, EchoUiMessage> = match &state.update_state {
        AppUpdateState::Idle | AppUpdateState::Checking | AppUpdateState::UpToDate => return None,
        AppUpdateState::Available {
            release,
            dismissed_banner: true,
        } => {
            let _ = release;
            return None;
        }
        AppUpdateState::Available {
            release,
            dismissed_banner: false,
        } => {
            let size_text = if release.expected_size > 0 {
                format_file_size(release.expected_size)
            } else {
                "Ejecutable Windows".to_owned()
            };
            let integrity_badge = if release.expected_sha256.is_some() {
                " • SHA-256 verificado"
            } else {
                ""
            };

            let mut col = column![
                row![
                    container(Icon::Download.view(16.0, ACCENT_EMERALD_SYNC))
                        .width(Length::Fixed(32.0))
                        .height(Length::Fixed(32.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .clip(true)
                        .style(|_t| {
                            let bg = composite_over(ZINC_900, ACCENT_EMERALD_SYNC, 0.20);
                            container::Style {
                                background: Some(iced::Background::Color(bg)),
                                border: iced::Border {
                                    color: composite_over(bg, ACCENT_EMERALD_SYNC, 0.45),
                                    width: 1.0,
                                    radius: 999.0.into(),
                                },
                                ..container::Style::default()
                            }
                        }),
                    Space::with_width(10),
                    column![
                        text("Nueva versión disponible")
                            .size(14)
                            .color(TEXT_PRIMARY),
                        text(format!(
                            "v{CURRENT_VERSION} → v{} • {size_text}{integrity_badge}",
                            release.version
                        ))
                        .size(11)
                        .color(ACCENT_EMERALD_SYNC),
                    ]
                    .spacing(2),
                    Space::with_width(Length::Fill),
                    button(Icon::Close.view(14.0, TEXT_MUTED))
                        .padding([4, 6])
                        .style(ghost_text_button_style)
                        .on_press(EchoUiMessage::DismissUpdateBanner),
                ]
                .align_y(Alignment::Center),
            ]
            .spacing(10);

            if !release.release_notes.is_empty() {
                let preview = summarize_release_notes(&release.release_notes, 180);
                if !preview.is_empty() {
                    col = col.push(
                        container(text(preview).size(11).color(TEXT_MUTED))
                            .padding([8, 10])
                            .width(Length::Fill)
                            .clip(true)
                            .style(resonance_card_style),
                    );
                }
            }

            let mut actions = row![
                button(
                    row![
                        Icon::Download.view(13.0, ACCENT_EMERALD_SYNC),
                        Space::with_width(6),
                        text("Actualizar ahora").size(12),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([7, 14])
                .style(emerald_pill_button_style)
                .on_press(EchoUiMessage::StartAppUpdate),
            ]
            .spacing(8)
            .align_y(Alignment::Center);

            if !release.html_url.is_empty() {
                actions = actions.push(
                    button(
                        row![
                            Icon::ExternalLink.view(12.0, TEXT_MUTED),
                            Space::with_width(5),
                            text("Cambios").size(11),
                        ]
                        .align_y(Alignment::Center),
                    )
                    .padding([7, 10])
                    .style(subtle_pill_button_style(false))
                    .on_press(EchoUiMessage::OpenExternalUrl(release.html_url.clone())),
                );
            }

            actions = actions.push(Space::with_width(Length::Fill)).push(
                button(text("Más tarde").size(11))
                    .padding([7, 10])
                    .style(ghost_text_button_style)
                    .on_press(EchoUiMessage::DismissUpdateBanner),
            );

            col.push(actions).into()
        }
        AppUpdateState::Installing { release, tracker } => {
            let (downloaded, total, stage) = tracker.snapshot();
            #[allow(clippy::cast_precision_loss)]
            let frac = match stage {
                UpdateTransferStage::Downloading => {
                    if total > 0 {
                        (downloaded as f32 / total as f32).clamp(0.0, 1.0)
                    } else {
                        0.15
                    }
                }
                UpdateTransferStage::Verifying
                | UpdateTransferStage::Installing
                | UpdateTransferStage::Launching => 1.0,
                UpdateTransferStage::Idle => 0.0,
            };

            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let fill_units = ((frac * 1000.0).round() as u16).clamp(1, 1000);
            let rem_units = 1000_u16.saturating_sub(fill_units);

            let stage_title = match stage {
                UpdateTransferStage::Downloading => {
                    format!("Descargando Echo v{}...", release.version)
                }
                UpdateTransferStage::Verifying => {
                    "Verificando integridad SHA-256 y binario...".to_owned()
                }
                UpdateTransferStage::Installing => {
                    "Instalando nueva versión de forma atómica...".to_owned()
                }
                UpdateTransferStage::Launching => "Reiniciando en la nueva versión...".to_owned(),
                UpdateTransferStage::Idle => "Preparando actualización...".to_owned(),
            };

            let metrics_line = if stage == UpdateTransferStage::Downloading && total > 0 {
                format!(
                    "{} / {} • {:.0}%",
                    format_file_size(downloaded),
                    format_file_size(total),
                    frac * 100.0
                )
            } else if stage == UpdateTransferStage::Downloading {
                format!("{} descargados...", format_file_size(downloaded))
            } else {
                "100%".to_owned()
            };

            let mut bar_row = row![container(Space::new(Length::Fill, Length::Fixed(7.0)))
                .width(Length::FillPortion(fill_units))
                .height(Length::Fixed(7.0))
                .clip(true)
                .style(|_t| container::Style {
                    background: Some(iced::Background::Color(ACCENT_EMERALD_SYNC)),
                    border: iced::Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: 999.0.into(),
                    },
                    ..container::Style::default()
                })];
            if rem_units > 0 {
                bar_row = bar_row.push(Space::with_width(Length::FillPortion(rem_units)));
            }

            let progress_bar = container(bar_row.width(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fixed(7.0))
                .clip(true)
                .style(|_t| container::Style {
                    background: Some(iced::Background::Color(ZINC_900)),
                    border: iced::Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: 999.0.into(),
                    },
                    ..container::Style::default()
                });

            column![
                row![
                    Icon::Download.view(15.0, ACCENT_RESONANCE_CYAN),
                    Space::with_width(8),
                    text(stage_title).size(13).color(TEXT_PRIMARY),
                ]
                .align_y(Alignment::Center),
                progress_bar,
                row![
                    text(metrics_line).size(11).color(ACCENT_EMERALD_SYNC),
                    Space::with_width(Length::Fill),
                    text("Actualización segura sin corrupción")
                        .size(10)
                        .color(TEXT_ZINC_500),
                ]
                .align_y(Alignment::Center),
            ]
            .spacing(9)
            .into()
        }
        AppUpdateState::Failed { release, error } => {
            let mut actions = row![].spacing(8).align_y(Alignment::Center);
            if let Some(rel) = release {
                actions = actions.push(
                    button(text("Reintentar").size(12))
                        .padding([6, 13])
                        .style(emerald_pill_button_style)
                        .on_press(EchoUiMessage::StartAppUpdate),
                );
                if !rel.html_url.is_empty() {
                    actions = actions.push(
                        button(
                            row![
                                Icon::ExternalLink.view(12.0, TEXT_MUTED),
                                Space::with_width(5),
                                text("Abrir GitHub").size(11),
                            ]
                            .align_y(Alignment::Center),
                        )
                        .padding([6, 10])
                        .style(subtle_pill_button_style(false))
                        .on_press(EchoUiMessage::OpenExternalUrl(rel.html_url.clone())),
                    );
                }
            } else {
                actions = actions.push(
                    button(text("Reintentar").size(12))
                        .padding([6, 13])
                        .style(subtle_pill_button_style(false))
                        .on_press(EchoUiMessage::CheckForUpdates { manual: true }),
                );
            }
            actions = actions.push(Space::with_width(Length::Fill)).push(
                button(text("Cerrar").size(11))
                    .padding([6, 10])
                    .style(ghost_text_button_style)
                    .on_press(EchoUiMessage::DismissUpdateBanner),
            );

            column![
                row![
                    Icon::Close.view(15.0, ACCENT_HARMONIC_AMBER),
                    Space::with_width(8),
                    text("No se pudo completar la actualización")
                        .size(13)
                        .color(TEXT_PRIMARY),
                ]
                .align_y(Alignment::Center),
                text(error).size(11).color(TEXT_MUTED),
                actions,
            ]
            .spacing(9)
            .into()
        }
    };

    let card = container(card_inner)
        .padding(16)
        .width(Length::Fixed(card_w))
        .clip(true)
        .style(modal_card_style);

    Some(
        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(18)
            .align_x(Alignment::End)
            .align_y(Alignment::End)
            .into(),
    )
}

/// Renders the startup conflicting-NAT warning modal when multi-server STUN detected
/// Symmetric NAT / CGNAT (random external ports per destination) without global IPv6.
#[must_use]
pub fn render_nat_conflict_overlay(state: &EchoUiState) -> Option<Element<'_, EchoUiMessage>> {
    if state.nat_conflict_banner_dismissed {
        return None;
    }
    let diag = state.startup_nat_diagnosis.as_ref()?;
    if !diag.is_conflicting() {
        return None;
    }
    let (port_a, port_b) = match diag.behavior {
        echo_net::p2p::NatBehaviorKind::SymmetricNat { port_a, port_b } => (port_a, port_b),
        _ => return None,
    };

    let card_w = state.responsive().modal_width(472.0);

    let header = row![
        container(Icon::AlertTriangle.view(18.0, ACCENT_HARMONIC_AMBER))
            .width(Length::Fixed(36.0))
            .height(Length::Fixed(36.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .clip(true)
            .style(|_t| {
                let bg = composite_over(ZINC_900, ACCENT_HARMONIC_AMBER, 0.22);
                container::Style {
                    background: Some(iced::Background::Color(bg)),
                    border: iced::Border {
                        color: composite_over(bg, ACCENT_HARMONIC_AMBER, 0.48),
                        width: 1.0,
                        radius: 999.0.into(),
                    },
                    ..container::Style::default()
                }
            }),
        Space::with_width(12),
        column![
            text("Red conflictiva detectada (NAT simétrico)")
                .size(15)
                .color(TEXT_PRIMARY),
            text(format!(
                "Puertos aleatorios detectados ({port_a} → {port_b}) • Sin IPv6"
            ))
            .size(11)
            .color(ACCENT_HARMONIC_AMBER),
        ]
        .spacing(2),
        Space::with_width(Length::Fill),
        button(Icon::Close.view(14.0, TEXT_MUTED))
            .padding([5, 7])
            .style(ghost_text_button_style)
            .on_press(EchoUiMessage::DismissNatConflictAlert),
    ]
    .align_y(Alignment::Center);

    let body = column![
        header,
        text("Echo Chat conecta todas las llamadas y retransmisiones en P2P directo (sin pasar tráfico por el servidor ni abrir puertos automáticamente). Tu router o tu operadora cambia de puerto aleatoriamente en cada conexión, lo que puede impedir que las llamadas y directos conecten con otros usuarios.")
            .size(12)
            .color(TEXT_MUTED),
        container(
            column![
                text("Cómo solucionarlo en tu red:")
                    .size(12)
                    .color(TEXT_PRIMARY),
                text("1. Activa IPv6 en tu router (recomendado: evita el CGNAT sin abrir puertos).")
                    .size(11.5)
                    .color(TEXT_MUTED),
                text("2. En tu router, cambia el filtrado NAT de Estricto/Simétrico a Normal (Cone), o activa UPnP si lo prefieres.")
                    .size(11.5)
                    .color(TEXT_MUTED),
                text("3. Si el aviso persiste tras esto, tu operadora aplica CGNAT y tendrás que pedirles que lo desactiven.")
                    .size(11.5)
                    .color(TEXT_MUTED),
            ]
            .spacing(6),
        )
        .padding([11, 13])
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style),
        row![
            Space::with_width(Length::Fill),
            button(text("Entendido").size(12))
                .padding([8, 20])
                .style(amber_pill_button_style)
                .on_press(EchoUiMessage::DismissNatConflictAlert),
        ]
        .align_y(Alignment::Center),
    ]
    .spacing(12);

    let card = container(body)
        .padding(18)
        .width(Length::Fixed(card_w))
        .clip(true)
        .style(modal_card_style);

    Some(
        mouse_area(
            container(mouse_area(card).on_press(EchoUiMessage::ModalSurfaceClicked))
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(20)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(modal_dim_30pct_style(1.0)),
        )
        .on_press(EchoUiMessage::DismissNatConflictAlert)
        .into(),
    )
}

fn summarize_release_notes(raw: &str, max_chars: usize) -> String {
    let mut cleaned = String::new();
    for line in raw.lines() {
        let trimmed = line.trim().trim_start_matches(['#', '-', '*', '>']).trim();
        if trimmed.is_empty() {
            continue;
        }
        if !cleaned.is_empty() {
            cleaned.push_str(" • ");
        }
        cleaned.push_str(trimmed);
        if cleaned.chars().count() >= max_chars {
            break;
        }
    }
    if cleaned.chars().count() > max_chars {
        let mut cut: String = cleaned.chars().take(max_chars.saturating_sub(1)).collect();
        cut.push('…');
        cut
    } else {
        cleaned
    }
}
