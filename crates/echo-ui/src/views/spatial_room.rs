//! Redesigned Echo Glass Call Interface:
//! - Minimal top bar with spring-animated 2D / 3D pill switch & collapsible 3D Spatial Room toggle
//! - Dynamic Discord-style spring-animated participant mosaic (`AnimatedMosaicLayout`) with:
//!   - Steady dark-adapted tile surface with a crisp green speaking border strictly around the circular avatar
//!   - Full-bleed rounded webcam cover tiles with bottom-left name pill & 1-click fullscreen expansion
//!   - Smooth drop-in from above when new participants join while existing tiles resize & reflow
//! - Collapsible 3D Spatial POV Radar & Participant column (half-width, smooth `SIDEBAR_GLIDE` spring)
//! - Cleanly grouped bottom dock (`Retransmisión`, `Audio`, `Cámara`, `Controles`) with styled Echo Glass dropdowns.

use echo_storage::models::ConfiguracionDispositivoRecord;
use iced::mouse;
use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path, Stroke, Text as CanvasText};
use iced::widget::{
    column, container, horizontal_rule, image as iced_image, mouse_area, row, scrollable, slider,
    stack, text, text_input, tooltip, Space,
};
use crate::tactile_button::button;
use iced::{Alignment, Color, Element, Length, Point, Rectangle, Renderer, Theme};

use crate::icons::Icon;
use crate::message::{
    ActiveWorkspacePane, ContextMenuTarget, EchoUiMessage, EditableResolutionAxis,
};
use crate::mosaic_layout::{compute_mosaic_grid_slots, AnimatedMosaicLayout};
use crate::physics_widgets::{
    CollapsibleBottomSlide, EdgeHoverZone, EdgeSlideAnchor, EdgeSlideOverlay, MorphPopover,
    MorphPopoverAlign,
};
use crate::state::{
    ActiveCallDropdown, CallFullscreenTarget, CallSessionPhase, CallTileAnimState, EchoUiState,
    LiveVideoFrame, ModalSourceKind, SpatialAvatarNode,
};
use crate::theme::{
    active_resonance_badge_style, avatar_circle_style, call_dock_group_style,
    call_dropdown_option_style, call_dropdown_trigger_style,
    call_mode_pill_shell_style, call_pill_segment_button_style, call_quick_action_button_style,
    call_tile_name_pill_style, composite_over, dark_scrollable_style, floating_input_style,
    floating_island_style, ghost_text_button_style, icon_circle_button_style, lerp_color,
    primary_pill_button_style, resonance_card_style, subtle_pill_button_style, subtle_rule_style,
    CallActionTone, ACCENT_CRIMSON, ACCENT_EMERALD_SYNC, ACCENT_HARMONIC_AMBER,
    ACCENT_RESONANCE_CYAN, AURA_INDIGO, INDIGO_400, ISLAND_SURFACE,
    TEXT_MUTED, TEXT_PRIMARY, TEXT_ZINC_500, TOP_NAV_SURFACE, UNREAD_PURPLE_BRIGHT,
};
use crate::views::render_user_avatar;

/// Renders the redesigned Call Workspace (`2D` animated mosaic, optional collapsible `3D` POV stage,
/// and grouped Echo Glass bottom dock that can smoothly hide/show with a bounce to maximize stage space).
#[must_use]
pub fn render_spatial_room_view(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let metrics = state.responsive();
    let top_bar = render_call_top_bar(state);
    let center_stage = render_call_center_stage(state);
    let bottom_dock = render_call_bottom_dock(state);

    let hide_dock_handle = row![
        Space::with_width(Length::Fill),
        button(
            container(Icon::ChevronDown.view(13.0, TEXT_PRIMARY))
                .width(Length::Fixed(48.0))
                .height(Length::Fixed(20.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .padding(0)
        .style(|_theme, status| {
            let hovered = matches!(status, iced::widget::button::Status::Hovered);
            let pressed = matches!(status, iced::widget::button::Status::Pressed);
            let bg = if pressed {
                Color::from_rgb(0.14, 0.16, 0.25)
            } else if hovered {
                Color::from_rgb(0.115, 0.132, 0.205)
            } else {
                Color::from_rgb(0.088, 0.094, 0.125)
            };
            let border_col = if hovered {
                composite_over(bg, ACCENT_RESONANCE_CYAN, 0.60)
            } else {
                composite_over(bg, Color::WHITE, 0.14)
            };
            iced::widget::button::Style {
                background: Some(iced::Background::Color(bg)),
                text_color: Color::WHITE,
                border: iced::Border {
                    radius: 10.0.into(),
                    width: 1.0,
                    color: border_col,
                },
                shadow: iced::Shadow::default(),
            }
        })
        .on_press(EchoUiMessage::SetCallDockVisible(false)),
        Space::with_width(Length::Fill),
    ];

    let dock_block = column![hide_dock_handle, bottom_dock]
        .spacing(5)
        .width(Length::Fill);

    let collapsible_dock = CollapsibleBottomSlide::new(
        dock_block,
        state.call_dock_spring.value(),
        8.0,
    );

    let main_column = column![
        top_bar,
        Space::with_height(12),
        center_stage,
        collapsible_dock,
    ]
    .padding([metrics.island_pad_v, metrics.island_pad_h])
    .width(Length::Fill)
    .height(Length::Fill);

    // Bottom-edge reveal chevron (`⌃`): rises smoothly with mini-bounce when cursor moves to the bottom
    // while the Call Room controls dock is hidden. Uses 100% opaque pre-composited colors so
    // `iced_wgpu`'s SDF border anti-aliasing stays razor-sharp on every rounded corner.
    let reveal_dock_btn = button(
        container(Icon::ChevronUp.view(16.0, Color::WHITE))
            .width(Length::Fixed(52.0))
            .height(Length::Fixed(28.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .padding(0)
    .style(|_theme, status| {
        let hovered = matches!(status, iced::widget::button::Status::Hovered);
        let pressed = matches!(status, iced::widget::button::Status::Pressed);
        let bg = if pressed {
            Color::from_rgb(0.15, 0.17, 0.27)
        } else if hovered {
            Color::from_rgb(0.115, 0.135, 0.215)
        } else {
            Color::from_rgb(0.082, 0.088, 0.122)
        };
        let border_col = if hovered {
            composite_over(bg, ACCENT_RESONANCE_CYAN, 0.72)
        } else {
            composite_over(bg, Color::WHITE, 0.18)
        };
        iced::widget::button::Style {
            background: Some(iced::Background::Color(bg)),
            text_color: Color::WHITE,
            border: iced::Border {
                radius: 14.0.into(),
                width: 1.0,
                color: border_col,
            },
            shadow: iced::Shadow::default(),
        }
    })
    .on_press(EchoUiMessage::SetCallDockVisible(true));

    let mut bottom_chevron_overlay = EdgeSlideOverlay::new(
        reveal_dock_btn,
        EdgeSlideAnchor::BottomCenter { pad_y: 10.0 },
        state.call_dock_chevron_spring.value(),
    );
    if !state.call_dock_visible {
        bottom_chevron_overlay = bottom_chevron_overlay.with_hover_trigger(
            EdgeHoverZone::Bottom {
                enter_px: 52.0,
                leave_px: 84.0,
            },
            state.call_dock_bottom_hover,
            EchoUiMessage::SetCallDockBottomEdgeHover,
        );
    }

    let mut layers = stack![main_column, bottom_chevron_overlay]
        .width(Length::Fill)
        .height(Length::Fill);
    if let Some(stats_hud) = render_stream_stats_overlay(state, None) {
        layers = layers.push(stats_hud);
    }

    container(layers)
        .width(Length::Fill)
        .height(Length::Fill)
        .clip(true)
        .style(floating_island_style)
        .into()
}

// =============================================================================
// 1. MINIMAL TOP BAR WITH ANIMATED 2D / 3D PILL SWITCH
// =============================================================================

#[allow(clippy::too_many_lines)]
fn render_call_top_bar(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let is_3d = state.device_config.modo_audio_llamada == "3D";
    let mode_pos = state.call_mode_switch_spring.value().clamp(0.0, 1.0);

    let toggle_sidebar_btn = button(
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

    let compact_top = state.responsive().ultra_compact_header;
    let back_to_chat_btn = if compact_top {
        button(Icon::Chat.view(14.0, ACCENT_RESONANCE_CYAN))
            .padding([7, 10])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::SwitchWorkspacePane(
                ActiveWorkspacePane::ChatFeed,
            ))
    } else {
        button(
            row![
                Icon::Chat.view(13.0, ACCENT_RESONANCE_CYAN),
                Space::with_width(5),
                text("Chat").size(12),
            ]
            .align_y(Alignment::Center),
        )
        .padding([7, 12])
        .style(subtle_pill_button_style(false))
        .on_press(EchoUiMessage::SwitchWorkspacePane(
            ActiveWorkspacePane::ChatFeed,
        ))
    };

    // Top-left Call Group Header Pill: Group/Chat avatar + name + live duration right below name,
    // launching Group Info & Members with pixel-exact hero-morph zoom!
    let call_conv_id = state.call_context_conv_id();
    let call_conv = state
        .conversaciones
        .iter()
        .find(|c| c.id == call_conv_id)
        .or_else(|| state.active_conversacion());
    let conv_title = call_conv.map_or_else(
        || state.tr("Sala de Llamada", "Call Room"),
        |c| c.titulo.as_str(),
    );
    let conv_photo = call_conv.and_then(|c| c.url_foto.as_deref());
    let is_call_live = matches!(state.call_phase, CallSessionPhase::Active { .. });
    let duration_label = if is_call_live && state.spatial_avatars.len() <= 1 {
        format!(
            "{} · {}",
            state.call_duration_label(),
            state.tr("Esperando participantes", "Waiting for participants")
        )
    } else {
        state.call_duration_label()
    };
    let initials: String = conv_title
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase();

    let call_avatar: Element<'_, EchoUiMessage> =
        if let Some(handle) = state.resolve_circular_avatar_handle(conv_photo) {
            iced_image(handle.clone())
                .width(Length::Fixed(30.0))
                .height(Length::Fixed(30.0))
                .into()
        } else {
            container(
                text(if initials.is_empty() {
                    "EC".to_owned()
                } else {
                    initials
                })
                .size(11)
                .color(Color::WHITE),
            )
            .width(Length::Fixed(30.0))
            .height(Length::Fixed(30.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .clip(true)
            .style(avatar_circle_style(conv_photo))
            .into()
        };

    let group_header_inner: Element<'_, EchoUiMessage> =
        if state.hidden_morph_source == ModalSourceKind::CallHeaderTitle {
            // Preserve exact footprint while the shared-element pill flies to center
            container(
                row![
                    Space::with_width(30.0),
                    Space::with_width(8),
                    column![
                        text(conv_title)
                            .size(13)
                            .color(Color::TRANSPARENT)
                            .wrapping(text::Wrapping::None),
                        text(duration_label)
                            .size(10)
                            .color(Color::TRANSPARENT)
                            .wrapping(text::Wrapping::None),
                    ]
                    .spacing(1),
                ]
                .align_y(Alignment::Center),
            )
            .padding([3, 8])
            .into()
        } else {
            button(
                row![
                    call_avatar,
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
            .style(ghost_text_button_style)
            .on_press(EchoUiMessage::OpenCallGroupInfoModal)
            .into()
        };

    let group_header_btn = container(group_header_inner).id(state.call_header_title_id.clone());

    let mut left_group = row![toggle_sidebar_btn, back_to_chat_btn, group_header_btn]
        .spacing(8)
        .align_y(Alignment::Center);

    // Live temporary timeout countdown pill right beside the top-left call controls if local user is timed out
    if let Some(rem_secs) = state.local_timeout_remaining_secs(call_conv_id) {
        let countdown_pill = container(
            row![
                Icon::Clock.view(12.0, ACCENT_CRIMSON),
                Space::with_width(5),
                text(format!(
                    "{} · {}",
                    state.tr("Expulsado", "Timed out"),
                    EchoUiState::format_countdown(rem_secs)
                ))
                .size(11)
                .color(ACCENT_CRIMSON)
                .wrapping(text::Wrapping::None),
            ]
            .align_y(Alignment::Center),
        )
        .padding([5, 10])
        .clip(true)
        .style(call_quick_action_button_style_badge());
        left_group = left_group.push(countdown_pill);
    }

    // Live 6-second anti-spam countdown pill when user modifies live stream settings (FPS/bitrate/res/codec)
    if let Some(rem_secs) = state.pending_screen_reconfig_remaining_secs() {
        let label = if rem_secs > 0 {
            if state.language == crate::i18n::AppLanguage::Es {
                format!("Aplicando cambios en {rem_secs} s...")
            } else {
                format!("Applying changes in {rem_secs}s...")
            }
        } else {
            state.tr("Aplicando cambios...", "Applying changes...").to_owned()
        };
        let reconfig_pill = container(
            row![
                Icon::Sliders.view(12.0, ACCENT_HARMONIC_AMBER),
                Space::with_width(5),
                text(label)
                    .size(11)
                    .color(ACCENT_HARMONIC_AMBER)
                    .wrapping(text::Wrapping::None),
            ]
            .align_y(Alignment::Center),
        )
        .padding([5, 10])
        .clip(true)
        .style(call_quick_action_button_style_badge());
        left_group = left_group.push(reconfig_pill);
    }

    // Centered sleek 2D | 3D animated pill switch (inset cleanly + zero outward hover scale so
    // hover highlights never collide with or clip against the outer pill border).
    let seg_w = 78.0_f32;
    let seg_h = 34.0_f32;
    let seg_gap = 4.0_f32;
    let strip_w = seg_w * 2.0 + seg_gap;

    let col_2d = lerp_color(TEXT_ZINC_500, Color::WHITE, 1.0 - mode_pos);
    let col_3d = lerp_color(TEXT_ZINC_500, Color::WHITE, mode_pos);
    let icon_2d = lerp_color(TEXT_ZINC_500, INDIGO_400, 1.0 - mode_pos);
    let icon_3d = lerp_color(TEXT_ZINC_500, ACCENT_RESONANCE_CYAN, mode_pos);

    let btn_2d = container(
        button(
            container(
                row![
                    Icon::Volume.view(13.0, icon_2d),
                    Space::with_width(5),
                    text("2D").size(12).color(col_2d),
                ]
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        )
        .no_hover_scale()
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(0)
        .style(call_pill_segment_button_style(!is_3d))
        .on_press(EchoUiMessage::SetCallAudioMode("2D".to_owned())),
    )
    .padding(2)
    .width(Length::Fixed(seg_w))
    .height(Length::Fixed(seg_h));

    let btn_3d = container(
        button(
            container(
                row![
                    Icon::Spatial3D.view(13.0, icon_3d),
                    Space::with_width(5),
                    text("3D").size(12).color(col_3d),
                ]
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        )
        .no_hover_scale()
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(0)
        .style(call_pill_segment_button_style(is_3d))
        .on_press(EchoUiMessage::SetCallAudioMode("3D".to_owned())),
    )
    .padding(2)
    .width(Length::Fixed(seg_w))
    .height(Length::Fixed(seg_h));

    let switch_bg = Canvas::new(SlidingPillSwitchCanvas {
        indicator_pos: mode_pos,
        seg_w,
        seg_h,
        gap: seg_gap,
        accent: lerp_color(AURA_INDIGO, ACCENT_RESONANCE_CYAN, mode_pos),
    })
    .width(Length::Fixed(strip_w))
    .height(Length::Fixed(seg_h));

    let mode_switch_pill = container(
        stack![
            switch_bg,
            row![btn_2d, btn_3d]
                .spacing(seg_gap)
                .align_y(Alignment::Center),
        ]
        .width(Length::Fixed(strip_w))
        .height(Length::Fixed(seg_h)),
    )
    .padding([4, 6])
    .style(call_mode_pill_shell_style);

    // Right group: optional collapsible 3D Spatial Room toggle + hardware refresh icon
    let mut right_group = row![].spacing(8).align_y(Alignment::Center);

    if is_3d {
        right_group = right_group.push(
            button(
                row![
                    Icon::PanelRight.view(
                        14.0,
                        if state.spatial_panel_open {
                            ACCENT_RESONANCE_CYAN
                        } else {
                            TEXT_MUTED
                        },
                    ),
                    Space::with_width(6),
                    text(if state.spatial_panel_open {
                        state.tr("Ocultar 3D", "Hide 3D")
                    } else {
                        state.tr("Sala 3D", "3D Room")
                    })
                    .size(12),
                ]
                .align_y(Alignment::Center),
            )
            .padding([7, 12])
            .style(subtle_pill_button_style(state.spatial_panel_open))
            .on_press(EchoUiMessage::ToggleSpatialPanel),
        );
    }

    right_group = right_group.push(
        button(
            container(Icon::Sliders.view(
                14.0,
                if state.show_stream_stats_overlay {
                    ACCENT_EMERALD_SYNC
                } else {
                    TEXT_MUTED
                },
            ))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        )
        .width(Length::Fixed(34.0))
        .height(Length::Fixed(34.0))
        .padding(0)
        .style(icon_circle_button_style(state.show_stream_stats_overlay))
        .on_press(EchoUiMessage::ToggleStreamStatsOverlay),
    )
    .push(
        button(
            container(Icon::Refresh.view(14.0, TEXT_MUTED))
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .width(Length::Fixed(34.0))
        .height(Length::Fixed(34.0))
        .padding(0)
        .style(icon_circle_button_style(false))
        .on_press(EchoUiMessage::RefreshCallDevices),
    );

    let metrics = state.responsive();
    if metrics.overlay_sidebar {
        column![
            row![
                left_group,
                Space::with_width(Length::Fill),
                right_group,
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .width(Length::Fill),
            container(mode_switch_pill)
                .width(Length::Fill)
                .align_x(Alignment::Center),
        ]
        .spacing(8)
        .width(Length::Fill)
        .into()
    } else {
        row![
            container(left_group)
                .width(Length::FillPortion(1))
                .align_x(Alignment::Start),
            container(mode_switch_pill)
                .width(Length::Shrink)
                .align_x(Alignment::Center),
            container(right_group)
                .width(Length::FillPortion(1))
                .align_x(Alignment::End),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .into()
    }
}

// =============================================================================
// 2. CENTER STAGE: ANIMATED DISCORD-STYLE MOSAIC + COLLAPSIBLE 3D POV PANEL
// =============================================================================

fn render_call_center_stage(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let mosaic = render_animated_participant_mosaic(state);
    let is_3d = state.device_config.modo_audio_llamada == "3D";
    let metrics = state.responsive();

    if !is_3d {
        return container(mosaic)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
    }

    let panel_t = state.spatial_panel_spring.value().clamp(0.0, 1.0);
    if metrics.stack_split_panels {
        if panel_t < 0.05 {
            return container(mosaic)
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
        }
        return column![
            container(mosaic)
                .width(Length::Fill)
                .height(Length::FillPortion(5)),
            container(render_3d_spatial_side_panel(state))
                .width(Length::Fill)
                .height(Length::FillPortion(5)),
        ]
        .spacing(10)
        .width(Length::Fill)
        .height(Length::Fill)
        .into();
    }

    let used_sidebar_w = if metrics.overlay_sidebar {
        0.0
    } else {
        metrics.sidebar_target_width * state.sidebar_spring.value().clamp(0.0, 1.0)
    };
    let avail_right_w = (state.window_width - used_sidebar_w - 56.0).max(480.0);
    let target_panel_w = (avail_right_w * 0.48).clamp(300.0, 720.0);
    let current_panel_w = target_panel_w * panel_t;

    if current_panel_w < 1.0 {
        return container(mosaic)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
    }

    // Identical smooth spring-glide collapse pattern to the left "Mensajes" sidebar!
    let spatial_panel: Element<'_, EchoUiMessage> = if current_panel_w < 72.0 {
        container(Space::new(Length::Fill, Length::Fill))
            .width(Length::Fixed(current_panel_w))
            .height(Length::Fill)
            .clip(true)
            .style(resonance_card_style)
            .into()
    } else {
        container(render_3d_spatial_side_panel(state))
            .width(Length::Fixed(current_panel_w))
            .height(Length::Fill)
            .clip(true)
            .into()
    };

    let gap_w = (12.0 * panel_t).max(0.0);

    row![
        container(mosaic)
            .width(Length::Fill)
            .height(Length::Fill),
        Space::with_width(gap_w),
        spatial_panel,
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

#[allow(clippy::too_many_lines)]
fn render_animated_participant_mosaic(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let mut remote_screen_ids: Vec<String> = Vec::new();
    for uid in state.remote_screen_tiles.keys() {
        if !remote_screen_ids.contains(uid) {
            remote_screen_ids.push(uid.clone());
        }
    }
    for uid in state.remote_screen_frames.keys() {
        if !remote_screen_ids.contains(uid) {
            remote_screen_ids.push(uid.clone());
        }
    }
    for peer in &state.spatial_avatars {
        if peer.user_id != state.local_user.id
            && peer.is_sharing_screen
            && !remote_screen_ids.contains(&peer.user_id)
        {
            remote_screen_ids.push(peer.user_id.clone());
        }
    }
    remote_screen_ids.sort();

    let participant_count = state.spatial_avatars.len().max(1);
    let local_screen_count = usize::from(state.local_screen_frame.is_some());
    let expected_total = participant_count + local_screen_count + remote_screen_ids.len();
    let fallback_slots = compute_mosaic_grid_slots(expected_total, state.mosaic_stage_aspect());
    let fallback_anim = |slot_idx: usize| {
        let rect = fallback_slots.get(slot_idx).copied().unwrap_or(Rectangle {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        });
        CallTileAnimState::settled(rect)
    };

    let mut items: Vec<(Rectangle, Element<'_, EchoUiMessage>)> = Vec::with_capacity(expected_total);
    let total_tiles = state.call_tile_anims.len().max(expected_total).max(1);
    let mut slot_cursor = 0_usize;

    if state.spatial_avatars.is_empty() {
        // Sleek idle self-preview tile ready to start a call
        let local_key = if state.local_user.id.is_empty() {
            "__local_preview__"
        } else {
            state.local_user.id.as_str()
        };
        let anim = state
            .call_tile_anims
            .get(local_key)
            .copied()
            .unwrap_or_else(|| fallback_anim(slot_cursor));
        slot_cursor += 1;
        let display_name = if state.local_user.nombre.trim().is_empty() {
            "Tú".to_owned()
        } else {
            state.local_user.nombre.clone()
        };
        let tile = build_participant_tile(
            state,
            &state.local_user.id,
            &state.local_user.id_publico,
            &display_name,
            state.local_user.url_foto_perfil.as_deref(),
            true,
            false,
            false,
            state.is_deafened,
            false,
            state.local_webcam_frame.as_ref(),
            Some(CallFullscreenTarget::LocalWebcam),
            anim,
            total_tiles,
        );
        items.push((anim.current_rect(), tile));
    } else {
        for peer in &state.spatial_avatars {
            let is_local = peer.user_id == state.local_user.id;
            let anim = state
                .call_tile_anims
                .get(&peer.user_id)
                .copied()
                .unwrap_or_else(|| fallback_anim(slot_cursor));
            slot_cursor += 1;
            let (cam_frame, cam_target) = if is_local {
                (
                    state.local_webcam_frame.as_ref(),
                    Some(CallFullscreenTarget::LocalWebcam),
                )
            } else {
                (
                    state.remote_webcam_frames.get(&peer.user_id),
                    Some(CallFullscreenTarget::RemoteWebcam(peer.user_id.clone())),
                )
            };
            let avatar_ref = if is_local {
                state
                    .local_user
                    .url_foto_perfil
                    .as_deref()
                    .or(Some(peer.color_hex.as_str()))
            } else {
                state
                    .todos_usuarios
                    .iter()
                    .find(|u| u.id == peer.user_id)
                    .and_then(|u| u.url_foto_perfil.as_deref())
                    .or(Some(peer.color_hex.as_str()))
            };
            let clean_name = peer.nombre.trim_end_matches(" (Tú)");
            let is_deafened = if is_local {
                state.is_deafened
            } else {
                peer.is_deafened
            };
            let is_locally_muted = !is_local
                && (state.locally_muted_peers.contains(&peer.user_id) || peer.volume_pct <= 0.5);
            let tile = build_participant_tile(
                state,
                &peer.user_id,
                &peer.id_publico,
                clean_name,
                avatar_ref,
                is_local,
                peer.self_muted || (peer.is_muted && !peer.server_muted),
                peer.server_muted,
                is_deafened,
                is_locally_muted,
                cam_frame,
                cam_target,
                anim,
                total_tiles,
            );
            items.push((anim.current_rect(), tile));
        }
    }

    // Active screen shares seamlessly join the animated mosaic as clickable fullscreen tiles
    if let Some(ref scr_frame) = state.local_screen_frame {
        let anim = state
            .call_tile_anims
            .get("__screen_local__")
            .copied()
            .unwrap_or_else(|| fallback_anim(slot_cursor));
        slot_cursor += 1;
        let live_fps = state
            .screen_capture
            .as_ref()
            .map_or(state.device_config.fps, |s| s.measured_fps());
        let label = format!("Tu pantalla · {} FPS", live_fps);
        items.push((
            anim.current_rect(),
            build_screen_share_mosaic_tile(
                scr_frame,
                &label,
                CallFullscreenTarget::LocalScreen,
                !state.window_is_focused,
                state.local_screen_blur_levels.as_ref(),
            ),
        ));
    }

    for uid in remote_screen_ids {
        let key = format!("__screen_{uid}__");
        let anim = state
            .call_tile_anims
            .get(&key)
            .copied()
            .unwrap_or_else(|| fallback_anim(slot_cursor));
        slot_cursor += 1;
        let peer_name = state
            .spatial_avatars
            .iter()
            .find(|p| p.user_id == uid)
            .map_or("Participante", |p| p.nombre.as_str());
        let tile_state = state.remote_screen_tiles.get(&uid);
        let is_watching = tile_state.is_some_and(|t| t.is_watching);
        let watch_t = tile_state.map_or(if is_watching { 1.0 } else { 0.0 }, |t| {
            t.watch_spring.value().clamp(0.0, 1.0)
        });
        let audio_muted = tile_state.is_some_and(|t| t.audio_muted);
        let audio_volume_pct = tile_state.map_or(100.0, |t| t.audio_volume_pct);
        let display_frame = if is_watching {
            state
                .remote_screen_frames
                .get(&uid)
                .or_else(|| tile_state.and_then(|t| t.preview_frame.as_ref()))
        } else {
            tile_state
                .and_then(|t| t.preview_frame.as_ref())
                .or_else(|| state.remote_screen_frames.get(&uid))
        };
        let blur_levels = tile_state.and_then(|t| t.preview_blur_levels.as_ref());
        let label = format!("Pantalla de {peer_name}");
        items.push((
            anim.current_rect(),
            build_remote_screen_share_mosaic_tile(
                &uid,
                peer_name,
                display_frame,
                blur_levels,
                &label,
                is_watching,
                watch_t,
                audio_muted,
                audio_volume_pct,
            ),
        ));
    }

    container(AnimatedMosaicLayout::new(items, 10.0))
        .id(state.call_mosaic_stage_id.clone())
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn build_participant_tile<'a>(
    state: &'a EchoUiState,
    user_id: &str,
    handle: &str,
    display_name: &str,
    avatar_ref: Option<&str>,
    _is_local: bool,
    self_muted: bool,
    server_muted: bool,
    is_deafened: bool,
    is_locally_muted: bool,
    webcam_frame: Option<&'a LiveVideoFrame>,
    fullscreen_target: Option<CallFullscreenTarget>,
    anim: CallTileAnimState,
    total_tiles: usize,
) -> Element<'a, EchoUiMessage> {
    let is_muted = self_muted || server_muted;
    let speaking_t = anim.speaking.value().clamp(0.0, 1.0);
    let right_click_msg = (!user_id.is_empty()).then(|| {
        EchoUiMessage::OpenContextMenu(ContextMenuTarget::CallParticipant {
            user_id: user_id.to_owned(),
            handle: handle.to_owned(),
        })
    });

    // 1. CAMERA ACTIVE MODE: Live full-bleed rounded webcam filling the whole tile + bottom name pill
    if let Some(frame) = webcam_frame {
        let video_canvas = rounded_video_tile_layer(
            Some(frame),
            None,
            0.0,
            0.0,
            false,
            speaking_t,
            20.0,
        );

        let mut name_items = row![text(display_name.to_owned()).size(12).color(Color::WHITE)]
            .spacing(6)
            .align_y(Alignment::Center);
        if is_locally_muted {
            name_items = name_items.push(Icon::VolumeOff.view(12.0, UNREAD_PURPLE_BRIGHT));
        }
        if self_muted {
            name_items = name_items.push(Icon::MicOff.view(12.0, ACCENT_HARMONIC_AMBER));
        }
        if server_muted {
            name_items = name_items.push(Icon::ServerMicOff.view(12.0, ACCENT_CRIMSON));
        }
        if is_deafened {
            name_items = name_items.push(Icon::HeadphonesOff.view(12.0, ACCENT_CRIMSON));
        }

        let bottom_name_pill = container(name_items)
            .padding([5, 11])
            .clip(true)
            .style(call_tile_name_pill_style);

        let expand_badge = container(Icon::Maximize.view(12.0, Color::WHITE))
            .padding([6, 7])
            .clip(true)
            .style(call_tile_name_pill_style);

        let overlay_chrome = column![
            row![Space::with_width(Length::Fill), expand_badge].padding([10, 10]),
            Space::with_height(Length::Fill),
            row![bottom_name_pill, Space::with_width(Length::Fill)].padding([10, 12]),
        ]
        .width(Length::Fill)
        .height(Length::Fill);

        let tile_body: Element<'a, EchoUiMessage> = stack![video_canvas, overlay_chrome]
            .width(Length::Fill)
            .height(Length::Fill)
            .into();

        let mut area = mouse_area(tile_body).interaction(mouse::Interaction::Pointer);
        if let Some(target) = fullscreen_target {
            area = area.on_press(EchoUiMessage::OpenCallVideoFullscreen(target));
        }
        if let Some(rc) = right_click_msg {
            area = area.on_right_press(rc);
        }
        return area.into();
    }

    // 2. VOICE / AVATAR MODE: Steady dark-adapted surface + crisp green avatar border when speaking
    let base_color = state.resolve_tile_base_color(avatar_ref);
    let avatar_handle = state.resolve_circular_avatar_handle(avatar_ref).cloned();
    let initials: String = display_name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase();
    let fallback_circle_color = if let Some(raw) = avatar_ref {
        if raw.starts_with('#') {
            parse_hex_accent(raw)
        } else {
            AURA_INDIGO
        }
    } else {
        AURA_INDIGO
    };

    let tile_canvas = Canvas::new(VoiceParticipantTileCanvas {
        base_color,
        fallback_circle_color,
        avatar_handle,
        initials: if initials.is_empty() {
            "?".to_owned()
        } else {
            initials
        },
        display_name: display_name.to_owned(),
        speaking_t,
        is_muted,
        is_deafened,
        compact_density: total_tiles >= 5,
    })
    .width(Length::Fill)
    .height(Length::Fill);

    // 3 strictly distinct mute badges + deafen badge with clear hover tooltips:
    // - VolumeOff (purple): locally muted ("Silenciado solo para mí", visible ONLY to you!)
    // - MicOff (amber): self-muted ("Se silenció él mismo" — private, cannot be remotely unmuted)
    // - ServerMicOff (crimson shield-slash): server/admin-muted ("Silenciado para todos por un administrador")
    // - HeadphonesOff (crimson): deafened ("Ensordecido")
    let badge_tip = |icon_el: Element<'a, EchoUiMessage>, label: &'static str| -> Element<'a, EchoUiMessage> {
        let pill = container(icon_el)
            .padding([5, 7])
            .clip(true)
            .style(call_tile_name_pill_style);
        tooltip(
            pill,
            container(text(label).size(11).color(TEXT_PRIMARY))
                .padding([4, 8])
                .style(call_tile_name_pill_style),
            tooltip::Position::Bottom,
        )
        .gap(5)
        .into()
    };

    let mut top_badges = row![Space::with_width(Length::Fill)]
        .spacing(6)
        .padding([10, 12]);
    if is_locally_muted {
        top_badges = top_badges.push(badge_tip(
            Icon::VolumeOff.view(13.0, UNREAD_PURPLE_BRIGHT),
            "Silenciado solo para mí",
        ));
    }
    if self_muted {
        top_badges = top_badges.push(badge_tip(
            Icon::MicOff.view(13.0, ACCENT_HARMONIC_AMBER),
            "Silenciado por sí mismo",
        ));
    }
    if server_muted {
        top_badges = top_badges.push(badge_tip(
            Icon::ServerMicOff.view(13.0, ACCENT_CRIMSON),
            "Silenciado para todos por un administrador",
        ));
    }
    if is_deafened {
        top_badges = top_badges.push(badge_tip(
            Icon::HeadphonesOff.view(13.0, ACCENT_CRIMSON),
            "Ensordecido",
        ));
    }

    let overlay_col = column![top_badges, Space::with_height(Length::Fill)]
        .width(Length::Fill)
        .height(Length::Fill);

    let tile_stack = stack![tile_canvas, overlay_col]
        .width(Length::Fill)
        .height(Length::Fill);

    if let Some(rc) = right_click_msg {
        mouse_area(tile_stack).on_right_press(rc).into()
    } else {
        tile_stack.into()
    }
}

fn build_screen_share_mosaic_tile<'a>(
    frame: &'a LiveVideoFrame,
    label: &str,
    target: CallFullscreenTarget,
    is_unfocused_paused: bool,
    blur_levels: Option<&'a [iced::widget::image::Handle; 4]>,
) -> Element<'a, EchoUiMessage> {
    let screen_canvas = rounded_video_tile_layer(
        Some(frame),
        if is_unfocused_paused {
            blur_levels
        } else {
            None
        },
        if is_unfocused_paused { 0.0 } else { 1.0 },
        if is_unfocused_paused { 1.0 } else { 0.0 },
        true,
        0.0,
        20.0,
    );

    let live_pill = container(
        row![
            Icon::ScreenShare.view(12.0, ACCENT_RESONANCE_CYAN),
            Space::with_width(6),
            text(label.to_owned()).size(12).color(Color::WHITE),
        ]
        .align_y(Alignment::Center),
    )
    .padding([5, 11])
    .clip(true)
    .style(call_tile_name_pill_style);

    let expand_pill = container(
        row![
            Icon::Maximize.view(11.0, ACCENT_RESONANCE_CYAN),
            Space::with_width(5),
            text("Pantalla completa").size(10).color(TEXT_PRIMARY),
        ]
        .align_y(Alignment::Center),
    )
    .padding([5, 10])
    .clip(true)
    .style(call_tile_name_pill_style);

    let overlay_chrome: Element<'a, EchoUiMessage> = if is_unfocused_paused {
        let pause_badge = container(
            column![
                container(Icon::EyeOff.view(20.0, ACCENT_RESONANCE_CYAN))
                    .width(Length::Fixed(42.0))
                    .height(Length::Fixed(42.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(|_| container::Style {
                        background: Some(iced::Background::Color(Color::from_rgba(
                            0.14, 0.72, 0.96, 0.16,
                        ))),
                        border: iced::Border {
                            radius: 21.0.into(),
                            width: 1.0,
                            color: Color::from_rgba(0.22, 0.78, 0.98, 0.42),
                        },
                        ..Default::default()
                    }),
                text("Previsualización en pausa")
                    .size(13)
                    .color(Color::WHITE),
                text("En segundo plano para ahorrar recursos · Sigues retransmitiendo")
                    .size(11)
                    .color(Color::from_rgba(0.84, 0.88, 0.95, 0.88))
                    .align_x(Alignment::Center),
            ]
            .spacing(6)
            .align_x(Alignment::Center),
        )
        .padding([14, 18])
        .max_width(340.0)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(Color::from_rgba(
                0.055, 0.068, 0.11, 0.86,
            ))),
            border: iced::Border {
                radius: 16.0.into(),
                width: 1.0,
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.18),
            },
            shadow: iced::Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.50),
                offset: iced::Vector::new(0.0, 8.0),
                blur_radius: 20.0,
            },
            ..Default::default()
        });

        column![
            row![Space::with_width(Length::Fill), expand_pill].padding([10, 10]),
            container(pause_badge)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .padding([0, 16]),
            row![live_pill, Space::with_width(Length::Fill)].padding([10, 12]),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else {
        column![
            row![Space::with_width(Length::Fill), expand_pill].padding([10, 10]),
            Space::with_height(Length::Fill),
            row![live_pill, Space::with_width(Length::Fill)].padding([10, 12]),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    };

    mouse_area(
        stack![screen_canvas, overlay_chrome]
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .interaction(mouse::Interaction::Pointer)
    .on_press(EchoUiMessage::OpenCallVideoFullscreen(target))
    .into()
}

#[allow(clippy::too_many_arguments)]
fn build_remote_screen_share_mosaic_tile<'a>(
    user_id: &str,
    peer_name: &str,
    frame: Option<&'a LiveVideoFrame>,
    blur_levels: Option<&'a [iced::widget::image::Handle; 4]>,
    label: &str,
    is_watching: bool,
    watch_t: f32,
    audio_muted: bool,
    audio_volume_pct: f32,
) -> Element<'a, EchoUiMessage> {
    let t = watch_t.clamp(0.0, 1.0);
    let blur_amount = (1.0 - t).clamp(0.0, 1.0);

    let screen_canvas = rounded_video_tile_layer(
        frame,
        blur_levels,
        t,
        blur_amount,
        true,
        0.0,
        20.0,
    );

    let uid = user_id.to_owned();
    let live_pill = container(
        row![
            Icon::ScreenShare.view(
                12.0,
                if is_watching {
                    ACCENT_RESONANCE_CYAN
                } else {
                    TEXT_MUTED
                },
            ),
            Space::with_width(6),
            text(label.to_owned()).size(12).color(Color::WHITE),
        ]
        .align_y(Alignment::Center),
    )
    .padding([5, 11])
    .clip(true)
    .style(call_tile_name_pill_style);

    if !is_watching || t < 0.78 {
        // Blurred zoomed preview with smooth shrinking/fading centered Eye button (opt-in bandwidth saver!)
        let eye_alpha = (1.0 - t / 0.78).clamp(0.0, 1.0);
        let eye_diameter = 56.0 + 6.0 * eye_alpha;
        let eye_icon_size = 24.0 * (0.72 + 0.28 * eye_alpha);
        let eye_btn = button(
            container(Icon::Eye.view(
                eye_icon_size,
                Color::from_rgba(1.0, 1.0, 1.0, 0.96 * eye_alpha),
            ))
            .width(Length::Fixed(eye_diameter))
            .height(Length::Fixed(eye_diameter))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        )
        .padding(0)
        .style(move |_theme, status| {
            let hovered = matches!(status, iced::widget::button::Status::Hovered);
            let pressed = matches!(status, iced::widget::button::Status::Pressed);
            let bg_a = if pressed {
                0.78 * eye_alpha
            } else if hovered {
                0.68 * eye_alpha
            } else {
                0.52 * eye_alpha
            };
            iced::widget::button::Style {
                background: Some(iced::Background::Color(Color::from_rgba(
                    0.09, 0.11, 0.18, bg_a,
                ))),
                text_color: Color::from_rgba(1.0, 1.0, 1.0, eye_alpha),
                border: iced::Border {
                    radius: (eye_diameter * 0.5).into(),
                    width: 1.25,
                    color: if hovered {
                        Color::from_rgba(0.22, 0.78, 0.98, 0.78 * eye_alpha)
                    } else {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.26 * eye_alpha)
                    },
                },
                shadow: iced::Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.45 * eye_alpha),
                    offset: iced::Vector::new(0.0, 6.0),
                    blur_radius: 18.0,
                },
            }
        })
        .on_press(EchoUiMessage::WatchRemoteScreen(uid.clone()));

        let center_prompt = container(
            column![
                eye_btn,
                text(if frame.is_some() {
                    "Ver retransmisión"
                } else {
                    "Conectando vista previa..."
                })
                .size(11)
                .color(Color::from_rgba(0.95, 0.96, 0.99, 0.88 * eye_alpha)),
            ]
            .spacing(8)
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

        let bottom_chrome = column![
            Space::with_height(Length::Fill),
            row![live_pill, Space::with_width(Length::Fill)].padding([10, 12]),
        ]
        .width(Length::Fill)
        .height(Length::Fill);

        let ctx_target = ContextMenuTarget::RemoteStream {
            user_id: uid.clone(),
            display_name: peer_name.to_owned(),
        };
        return mouse_area(
            stack![screen_canvas, center_prompt, bottom_chrome]
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .interaction(mouse::Interaction::Pointer)
        .on_press(EchoUiMessage::WatchRemoteScreen(uid))
        .on_right_press(EchoUiMessage::OpenContextMenu(ctx_target))
        .into();
    }

    // Actively watching: crisp unblurred Contain stream + quick audio mute/volume + "Dejar de ver" + fullscreen
    let audio_btn_content: Element<'_, EchoUiMessage> = if audio_muted {
        container(Icon::VolumeOff.view(12.0, ACCENT_CRIMSON))
            .padding([5, 7])
            .into()
    } else if (audio_volume_pct - 100.0).abs() >= 1.0 {
        row![
            Icon::Volume.view(12.0, ACCENT_EMERALD_SYNC),
            Space::with_width(4),
            text(format!("{audio_volume_pct:.0}%"))
                .size(10)
                .color(TEXT_PRIMARY),
        ]
        .align_y(Alignment::Center)
        .padding([5, 8])
        .into()
    } else {
        container(Icon::Volume.view(12.0, ACCENT_EMERALD_SYNC))
            .padding([5, 7])
            .into()
    };
    let audio_btn = button(audio_btn_content)
        .padding(0)
        .style(subtle_pill_button_style(!audio_muted))
        .on_press(EchoUiMessage::ToggleRemoteScreenAudioMute(uid.clone()));

    let stop_watch_btn = button(
        row![
            Icon::EyeOff.view(12.0, ACCENT_HARMONIC_AMBER),
            Space::with_width(5),
            text("Dejar de ver").size(10).color(TEXT_PRIMARY),
        ]
        .align_y(Alignment::Center),
    )
    .padding([5, 10])
    .style(subtle_pill_button_style(false))
    .on_press(EchoUiMessage::UnwatchRemoteScreen(uid.clone()));

    let expand_btn = button(
        row![
            Icon::Maximize.view(11.0, ACCENT_RESONANCE_CYAN),
            Space::with_width(5),
            text("Pantalla completa").size(10).color(TEXT_PRIMARY),
        ]
        .align_y(Alignment::Center),
    )
    .padding([5, 10])
    .style(subtle_pill_button_style(false))
    .on_press(EchoUiMessage::OpenCallVideoFullscreen(
        CallFullscreenTarget::RemoteScreen(uid.clone()),
    ));

    let ctx_target_live = ContextMenuTarget::RemoteStream {
        user_id: uid.clone(),
        display_name: peer_name.to_owned(),
    };
    let clickable_video = mouse_area(screen_canvas)
        .interaction(mouse::Interaction::Pointer)
        .on_press(EchoUiMessage::OpenCallVideoFullscreen(
            CallFullscreenTarget::RemoteScreen(uid),
        ))
        .on_right_press(EchoUiMessage::OpenContextMenu(ctx_target_live));

    let overlay_chrome = column![
        row![
            Space::with_width(Length::Fill),
            audio_btn,
            stop_watch_btn,
            expand_btn,
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .padding([10, 10]),
        Space::with_height(Length::Fill),
        row![live_pill, Space::with_width(Length::Fill)].padding([10, 12]),
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    stack![clickable_video, overlay_chrome]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

// =============================================================================
// 3. COLLAPSIBLE 3D SPATIAL POV SIDE PANEL (HALF SCREEN IN 3D MODE)
// =============================================================================

#[allow(clippy::too_many_lines)]
fn render_3d_spatial_side_panel(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let local_pos = state
        .spatial_avatars
        .iter()
        .find(|p| p.user_id == state.local_user.id)
        .map_or(echo_domain::spatial::Position3D::ORIGIN, |p| p.position);

    let radar_canvas = Canvas::new(AcousticRadarProgram {
        avatars: &state.spatial_avatars,
        local_user_id: &state.local_user.id,
        speaking_levels: &state.speaking_levels,
    })
    .width(Length::Fill)
    .height(Length::Fill);

    let nudge_controls = row![
        button(text("←").size(11))
            .padding([4, 9])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::NudgeSpatialAvatar { dx: -0.8, dz: 0.0 }),
        button(text("→").size(11))
            .padding([4, 9])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::NudgeSpatialAvatar { dx: 0.8, dz: 0.0 }),
        button(text("↑").size(11))
            .padding([4, 9])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::NudgeSpatialAvatar { dx: 0.0, dz: -0.8 }),
        button(text("↓").size(11))
            .padding([4, 9])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::NudgeSpatialAvatar { dx: 0.0, dz: 0.8 }),
        button(text(state.tr("Centrar", "Center")).size(11))
            .padding([4, 10])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::MoveSpatialAvatarTo { x: 0.0, z: 0.0 }),
        Space::with_width(Length::Fill),
        container(
            text(format!("POV ({:+.1}m, {:+.1}m)", local_pos.x, local_pos.z))
                .size(10)
                .color(ACCENT_RESONANCE_CYAN)
        )
        .padding([4, 9])
        .clip(true)
        .style(active_resonance_badge_style),
    ]
    .spacing(5)
    .align_y(Alignment::Center);

    let cues = state.compute_active_binaural_cues();
    let has_remote_peers = !cues.is_empty();

    let subtle_hint = text(state.tr(
        "Arrastra tu punto azul para posicionar tu escucha espacial 3D",
        "Drag your blue dot to position your 3D spatial listening point"
    ))
        .size(10)
        .color(Color::from_rgba(0.68, 0.70, 0.78, 0.55));

    let radar_section = container(
        column![
            row![subtle_hint, Space::with_width(Length::Fill)].align_y(Alignment::Center),
            radar_canvas,
            nudge_controls,
        ]
        .spacing(6),
    )
    .padding(12)
    .width(Length::Fill)
    .height(if has_remote_peers {
        Length::FillPortion(7)
    } else {
        Length::Fill
    })
    .clip(true)
    .style(resonance_card_style);

    if !has_remote_peers {
        return radar_section.into();
    }

    let mut peers_col = column![].spacing(6);
    for (peer, cue) in cues {
        let pan = cue.azimuth_radians.sin().clamp(-1.0, 1.0);
        let left_pct = ((1.0 - pan) * 50.0).clamp(0.0, 100.0);
        let right_pct = ((1.0 + pan) * 50.0).clamp(0.0, 100.0);
        let uid = peer.user_id.clone();
        let initials: String = peer
            .nombre
            .split_whitespace()
            .filter_map(|w| w.chars().next())
            .take(2)
            .collect();

        let peer_avatar = state
            .todos_usuarios
            .iter()
            .find(|u| u.id == peer.user_id)
            .and_then(|u| u.url_foto_perfil.as_deref())
            .or(Some(peer.color_hex.as_str()));

        peers_col = peers_col.push(
            mouse_area(
                container(
                    column![
                        row![
                            render_user_avatar(state, peer_avatar, initials, 26.0, 10),
                            Space::with_width(8),
                            column![
                                text(&peer.nombre).size(12).color(TEXT_PRIMARY),
                                text(format!(
                                    "{:.1}m · L {left_pct:.0}% / R {right_pct:.0}%",
                                    cue.distance_m
                                ))
                                .size(10)
                                .color(ACCENT_RESONANCE_CYAN),
                            ]
                            .spacing(1),
                            Space::with_width(Length::Fill),
                            text(format!("{:.0}%", peer.volume_pct))
                                .size(10)
                                .color(INDIGO_400),
                        ]
                        .align_y(Alignment::Center),
                        slider(0.0..=200.0, peer.volume_pct, move |v| {
                            EchoUiMessage::SetParticipantVolume {
                                user_id: uid.clone(),
                                volume_pct: v,
                            }
                        })
                        .step(1.0_f32),
                    ]
                    .spacing(5),
                )
                .padding([8, 10])
                .width(Length::Fill)
                .clip(true)
                .style(call_dock_group_style),
            )
            .on_right_press(EchoUiMessage::OpenContextMenu(
                ContextMenuTarget::CallParticipant {
                    user_id: peer.user_id.clone(),
                    handle: peer.id_publico.clone(),
                },
            )),
        );
    }

    let peers_section = container(
        scrollable(peers_col)
            .height(Length::Fill)
            .style(dark_scrollable_style),
    )
    .padding(10)
    .width(Length::Fill)
    .height(Length::FillPortion(3))
    .clip(true)
    .style(resonance_card_style);

    column![radar_section, peers_section]
        .spacing(10)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

// =============================================================================
// 4. BOTTOM GROUPED ECHO GLASS CONTROL DOCK
// =============================================================================

#[allow(clippy::too_many_lines)]
fn render_call_bottom_dock(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let cfg = &state.device_config;
    let open_dd = state.active_call_dropdown;
    let is_sharing = state.screen_capture.is_some();

    // Unified row heights so ALL 4 bottom dock cards have identical visual height!
    const DOCK_HEADER_H: f32 = 34.0;
    const DOCK_BODY_H: f32 = 42.0;

    // --- GROUP A: RETRANSMISIÓN (with Screen Share button moved right here!) ---
    let mut broadcast_header = row![
        Icon::ScreenShare.view(13.0, ACCENT_RESONANCE_CYAN),
        text(state.tr("Retransmisión", "Screen Share")).size(11).color(TEXT_MUTED),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    // Animated Monitor Switch ONLY when 2 or more monitors are connected!
    if state.available_monitors.len() > 1 {
        let count = state.available_monitors.len();
        let seg_w = 74.0_f32;
        let seg_h = 26.0_f32;
        let seg_gap = 3.0_f32;
        #[allow(clippy::cast_precision_loss)]
        let strip_w = seg_w * count as f32 + seg_gap * (count.saturating_sub(1)) as f32;
        let mon_pos = state.monitor_switch_spring.value();

        let mut mon_btns = row![].spacing(seg_gap).align_y(Alignment::Center);
        for (idx, mon) in state.available_monitors.iter().enumerate() {
            let is_sel = idx == state.selected_monitor_index;
            #[allow(clippy::cast_precision_loss)]
            let dist = (mon_pos - idx as f32).abs();
            let txt_col = lerp_color(TEXT_ZINC_500, Color::WHITE, (1.0 - dist).clamp(0.0, 1.0));
            mon_btns = mon_btns.push(
                container(
                    button(
                        container(text(&mon.name).size(10).color(txt_col))
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                    )
                    .no_hover_scale()
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(0)
                    .style(call_pill_segment_button_style(is_sel))
                    .on_press(EchoUiMessage::SelectScreenMonitor(idx)),
                )
                .padding(2)
                .width(Length::Fixed(seg_w))
                .height(Length::Fixed(seg_h)),
            );
        }

        let mon_switch_bg = Canvas::new(SlidingPillSwitchCanvas {
            indicator_pos: mon_pos,
            seg_w,
            seg_h,
            gap: seg_gap,
            accent: ACCENT_RESONANCE_CYAN,
        })
        .width(Length::Fixed(strip_w))
        .height(Length::Fixed(seg_h));

        let mon_switch_pill = container(
            stack![mon_switch_bg, mon_btns]
                .width(Length::Fixed(strip_w))
                .height(Length::Fixed(seg_h)),
        )
        .padding([3, 4])
        .style(call_mode_pill_shell_style);

        broadcast_header = broadcast_header
            .push(Space::with_width(8))
            .push(mon_switch_pill);
    }

    let screen_btn = quick_circle_control(
        Icon::ScreenShare,
        if is_sharing {
            ACCENT_RESONANCE_CYAN
        } else {
            TEXT_PRIMARY
        },
        if is_sharing {
            CallActionTone::Cyan
        } else {
            CallActionTone::Neutral
        },
        EchoUiMessage::ToggleLocalScreenShare,
    );

    let broadcast_dropdowns = row![
        screen_btn,
        styled_dock_dropdown_trigger(
            state.call_dd_btn_ids[0].clone(),
            state.tr("Códec", "Codec"),
            &cfg.codec_preferido,
            Icon::Sliders,
            ACCENT_RESONANCE_CYAN,
            open_dd == ActiveCallDropdown::Codec,
            EchoUiMessage::ToggleCallDropdown(ActiveCallDropdown::Codec),
        ),
        styled_dock_dropdown_trigger(
            state.call_dd_btn_ids[1].clone(),
            state.tr("Resolución", "Resolution"),
            &format!("{}×{}", cfg.res_captura_ancho, cfg.res_captura_alto),
            Icon::Maximize,
            INDIGO_400,
            open_dd == ActiveCallDropdown::Resolution,
            EchoUiMessage::ToggleCallDropdown(ActiveCallDropdown::Resolution),
        ),
        styled_dock_dropdown_trigger(
            state.call_dd_btn_ids[2].clone(),
            "FPS",
            &format!("{} FPS", cfg.fps),
            Icon::Spatial3D,
            ACCENT_EMERALD_SYNC,
            open_dd == ActiveCallDropdown::Fps,
            EchoUiMessage::ToggleCallDropdown(ActiveCallDropdown::Fps),
        ),
        styled_dock_dropdown_trigger(
            state.call_dd_btn_ids[3].clone(),
            "Bitrate",
            &format!("{} Mbps", cfg.bitrate_mbps),
            Icon::Sliders,
            ACCENT_HARMONIC_AMBER,
            open_dd == ActiveCallDropdown::Bitrate,
            EchoUiMessage::ToggleCallDropdown(ActiveCallDropdown::Bitrate),
        ),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .wrap();

    let compact_dock = state.responsive().overlay_sidebar;
    let body_len = if compact_dock {
        Length::Shrink
    } else {
        Length::Fixed(DOCK_BODY_H)
    };

    let broadcast_group = container(
        column![
            container(broadcast_header)
                .height(Length::Fixed(DOCK_HEADER_H))
                .align_y(Alignment::Center),
            container(broadcast_dropdowns)
                .height(body_len)
                .align_y(Alignment::Center),
        ]
        .spacing(6),
    )
    .padding([9, 12])
    .style(call_dock_group_style);

    // --- GROUP B: AUDIO (AUTO-FOLLOWING WINDOWS NATIVE DEVICE FORMAT, NO MANUAL HI-FI BUTTONS) ---
    let mic_label = state
        .selected_microphone
        .as_deref()
        .map_or_else(
            || state.tr("Predeterminado", "Default").to_owned(),
            |n| truncate_label(n, 16),
        );
    let out_label = state
        .selected_audio_output
        .as_deref()
        .map_or_else(
            || state.tr("Predeterminado", "Default").to_owned(),
            |n| truncate_label(n, 16),
        );
    let (in_sr, in_bits) = state.active_input_audio_fmt;
    let in_kbps = (u64::from(in_sr) * u64::from(in_bits)) / 1024;
    let (out_sr, out_bits) = state.active_output_audio_fmt;

    let audio_group = container(
        column![
            container(
                row![
                    Icon::Headphones.view(13.0, ACCENT_EMERALD_SYNC),
                    text("Audio").size(11).color(TEXT_MUTED),
                    Space::with_width(4),
                    text(format!("{} · {}b", format_khz(in_sr), in_bits))
                        .size(10)
                        .color(TEXT_ZINC_500),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .height(Length::Fixed(DOCK_HEADER_H))
            .align_y(Alignment::Center),
            container(
                row![
                    styled_dock_dropdown_trigger(
                        state.call_dd_btn_ids[4].clone(),
                        &format!("{} · {in_kbps} kbps", state.tr("Micrófono", "Microphone")),
                        &mic_label,
                        Icon::Mic,
                        ACCENT_EMERALD_SYNC,
                        open_dd == ActiveCallDropdown::Microphone,
                        EchoUiMessage::ToggleCallDropdown(ActiveCallDropdown::Microphone),
                    ),
                    styled_dock_dropdown_trigger(
                        state.call_dd_btn_ids[5].clone(),
                        &format!(
                            "{} · {} · {}b",
                            state.tr("Salida", "Output"),
                            format_khz(out_sr),
                            out_bits
                        ),
                        &out_label,
                        Icon::Volume,
                        INDIGO_400,
                        open_dd == ActiveCallDropdown::OutputDevice,
                        EchoUiMessage::ToggleCallDropdown(ActiveCallDropdown::OutputDevice),
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .wrap(),
            )
            .height(body_len)
            .align_y(Alignment::Center),
        ]
        .spacing(6),
    )
    .padding([9, 12])
    .style(call_dock_group_style);

    // --- GROUP C: CÁMARA ---
    let cam_label = state
        .selected_webcam
        .and_then(|idx| state.available_webcams.iter().find(|c| c.index == idx))
        .map_or_else(
            || state.tr("Sin cámara", "No camera").to_owned(),
            |c| truncate_label(&c.name, 16),
        );

    let camera_group = container(
        column![
            container(
                row![
                    Icon::Video.view(13.0, ACCENT_RESONANCE_CYAN),
                    text(state.tr("Cámara", "Camera")).size(11).color(TEXT_MUTED),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .height(Length::Fixed(DOCK_HEADER_H))
            .align_y(Alignment::Center),
            container(styled_dock_dropdown_trigger(
                state.call_dd_btn_ids[6].clone(),
                state.tr("Dispositivo", "Device"),
                &cam_label,
                Icon::Video,
                ACCENT_RESONANCE_CYAN,
                open_dd == ActiveCallDropdown::Camera,
                EchoUiMessage::ToggleCallDropdown(ActiveCallDropdown::Camera),
            ))
            .height(Length::Fixed(DOCK_BODY_H))
            .align_y(Alignment::Center),
        ]
        .spacing(6),
    )
    .padding([9, 12])
    .style(call_dock_group_style);

    // --- GROUP D: CONTROLES RÁPIDOS (MUTE, DEAFEN, CALL / HANGUP) ---
    let local = state
        .spatial_avatars
        .iter()
        .find(|p| p.user_id == state.local_user.id);
    let is_muted = local.is_some_and(|p| p.is_muted);
    let is_in_call = matches!(
        state.call_phase,
        CallSessionPhase::Active { .. } | CallSessionPhase::OutgoingRinging { .. }
    );

    let mute_btn = quick_circle_control(
        if is_muted { Icon::MicOff } else { Icon::Mic },
        if is_muted {
            ACCENT_HARMONIC_AMBER
        } else {
            TEXT_PRIMARY
        },
        if is_muted {
            CallActionTone::Amber
        } else {
            CallActionTone::Neutral
        },
        EchoUiMessage::ToggleLocalMute,
    );

    let deafen_btn = quick_circle_control(
        if state.is_deafened {
            Icon::HeadphonesOff
        } else {
            Icon::Headphones
        },
        if state.is_deafened {
            ACCENT_CRIMSON
        } else {
            TEXT_PRIMARY
        },
        if state.is_deafened {
            CallActionTone::Crimson
        } else {
            CallActionTone::Neutral
        },
        EchoUiMessage::ToggleLocalDeafen,
    );

    let call_action_btn: Element<'_, EchoUiMessage> = if is_in_call {
        button(
            row![
                Icon::PhoneOff.view(16.0, ACCENT_CRIMSON),
                Space::with_width(6),
                text(state.tr("Colgar", "Leave")).size(12).color(ACCENT_CRIMSON),
            ]
            .align_y(Alignment::Center),
        )
        .padding([10, 16])
        .style(call_quick_action_button_style(CallActionTone::Crimson))
        .on_press(EchoUiMessage::HangupActiveCall)
        .into()
    } else if state
        .active_call_for_conv(&state.active_conversacion_id)
        .is_some()
    {
        button(
            row![
                Icon::Phone.view(16.0, ACCENT_EMERALD_SYNC),
                Space::with_width(6),
                text(state.tr("Unirse", "Join"))
                    .size(12)
                    .color(ACCENT_EMERALD_SYNC),
            ]
            .align_y(Alignment::Center),
        )
        .padding([10, 16])
        .style(call_quick_action_button_style(CallActionTone::Emerald))
        .on_press(EchoUiMessage::JoinExistingCall {
            conversacion_id: state.active_conversacion_id.clone(),
        })
        .into()
    } else {
        button(
            row![
                Icon::Phone.view(16.0, ACCENT_EMERALD_SYNC),
                Space::with_width(6),
                text(state.tr("Llamar", "Call"))
                    .size(12)
                    .color(ACCENT_EMERALD_SYNC),
            ]
            .align_y(Alignment::Center),
        )
        .padding([10, 16])
        .style(call_quick_action_button_style(CallActionTone::Emerald))
        .on_press(EchoUiMessage::StartOutgoingCall { with_video: false })
        .into()
    };

    let quick_group = container(
        column![
            container(
                row![
                    Icon::Phone.view(12.0, TEXT_MUTED),
                    text(state.tr("Controles", "Controls")).size(11).color(TEXT_MUTED),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .height(Length::Fixed(DOCK_HEADER_H))
            .align_y(Alignment::Center),
            container(
                row![mute_btn, deafen_btn, call_action_btn]
                    .spacing(8)
                    .align_y(Alignment::Center),
            )
            .height(Length::Fixed(DOCK_BODY_H))
            .align_y(Alignment::Center),
        ]
        .spacing(6),
    )
    .padding([9, 12])
    .clip(true)
    .style(call_dock_group_style);

    if compact_dock {
        scrollable(
            row![quick_group, audio_group, camera_group, broadcast_group]
                .spacing(8)
                .align_y(Alignment::End),
        )
        .width(Length::Fill)
        .direction(scrollable::Direction::Horizontal(
            scrollable::Scrollbar::new()
                .width(4)
                .margin(1)
                .scroller_width(4)
                .spacing(4),
        ))
        .style(dark_scrollable_style)
        .into()
    } else {
        row![broadcast_group, audio_group, camera_group, quick_group]
            .spacing(10)
            .align_y(Alignment::End)
            .wrap()
            .into()
    }
}

fn styled_dock_dropdown_trigger<'a>(
    btn_id: container::Id,
    caption: &str,
    value: &str,
    icon: Icon,
    accent: Color,
    is_open: bool,
    on_press: EchoUiMessage,
) -> Element<'a, EchoUiMessage> {
    let chevron = if is_open {
        Icon::ChevronUp.view(12.0, accent)
    } else {
        Icon::ChevronDown.view(12.0, TEXT_MUTED)
    };

    container(
        button(
            row![
                icon.view(13.0, accent),
                column![
                    text(caption.to_owned()).size(9).color(TEXT_ZINC_500),
                    text(value.to_owned())
                        .size(11)
                        .color(TEXT_PRIMARY)
                        .wrapping(text::Wrapping::None),
                ]
                .spacing(1),
                Space::with_width(4),
                chevron,
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([6, 10])
        .style(call_dropdown_trigger_style(is_open, accent))
        .on_press(on_press),
    )
    .id(btn_id)
    .into()
}

fn quick_circle_control<'a>(
    icon: Icon,
    icon_color: Color,
    tone: CallActionTone,
    msg: EchoUiMessage,
) -> Element<'a, EchoUiMessage> {
    button(
        container(icon.view(16.0, icon_color))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .width(Length::Fixed(38.0))
    .height(Length::Fixed(38.0))
    .padding(0)
    .style(call_quick_action_button_style(tone))
    .on_press(msg)
    .into()
}

// =============================================================================
// 5. ANIMATED STYLED FLOATING DROPDOWN POPOVER OVERLAY
// =============================================================================

/// Renders the shared-element hero-morph dropdown popover for any active call dock button,
/// mounted at full-window level so it emerges smoothly from the exact clicked button rect and
/// lands directly above that button without ever clipping against dock borders.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn render_active_call_dropdown_overlay(
    state: &EchoUiState,
) -> Option<Element<'_, EchoUiMessage>> {
    let dd = state.call_dropdown_visual;
    if dd == ActiveCallDropdown::None {
        return None;
    }

    let raw_t = state.call_dropdown_spring.value();
    let t = raw_t.clamp(0.0, 1.0);
    if t <= 0.01 && state.call_dropdown_closing {
        return None;
    }

    let cfg = &state.device_config;
    let mon = state.selected_monitor();

    let (title, accent, content_col): (&str, Color, iced::widget::Column<'_, EchoUiMessage>) =
        match dd {
            ActiveCallDropdown::None => return None,
            ActiveCallDropdown::Codec => {
                let mut col = column![].spacing(4);
                for codec in &state.available_codecs {
                    let is_sel = cfg.codec_preferido.eq_ignore_ascii_case(codec);
                    let subtitle = if codec.contains("AV1") {
                        "Máxima compresión · GPU"
                    } else if codec.contains("265") || codec.contains("HEVC") {
                        "Alta eficiencia · GPU"
                    } else if codec.contains("264") {
                        "Compatibilidad universal · GPU"
                    } else {
                        "Sin codificador GPU compatible"
                    };
                    col = col.push(dropdown_option_row(
                        codec,
                        Some(subtitle),
                        is_sel,
                        ACCENT_RESONANCE_CYAN,
                        EchoUiMessage::SelectPreferredCodec(codec.clone()),
                    ));
                }
                ("Códec de retransmisión", ACCENT_RESONANCE_CYAN, col)
            }
            ActiveCallDropdown::Resolution => {
                let mut col = column![].spacing(4);
                for (pw, ph, plabel) in cfg.aspect_ratio_presets() {
                    let is_sel = !state.custom_resolution_enabled
                        && cfg.res_captura_ancho == pw
                        && cfg.res_captura_alto == ph;
                    let sub = if pw == mon.width && ph == mon.height {
                        Some("Nativa del monitor")
                    } else {
                        None
                    };
                    col = col.push(dropdown_option_row(
                        &plabel,
                        sub,
                        is_sel,
                        INDIGO_400,
                        EchoUiMessage::SelectResolutionPreset(pw, ph),
                    ));
                }

                col = col.push(horizontal_rule(1).style(subtle_rule_style));
                col = col.push(dropdown_option_row(
                    "Personalizada",
                    Some("Mín. 720p · Máx. nativa"),
                    state.custom_resolution_enabled,
                    INDIGO_400,
                    EchoUiMessage::ToggleCustomResolutionMode,
                ));

                if state.custom_resolution_enabled {
                    let editing_h =
                        state.editable_res_axis == EditableResolutionAxis::VerticalHeight;
                    let parsed = state.custom_res_input.trim().parse::<u32>().unwrap_or(720);
                    let (calc_w, calc_h, _) = if editing_h {
                        cfg.compute_from_height(parsed)
                    } else {
                        cfg.compute_from_width(parsed)
                    };

                    col = col.push(
                        container(
                            column![
                                row![
                                    button(text("Alto").size(11))
                                        .padding([4, 10])
                                        .style(subtle_pill_button_style(editing_h))
                                        .on_press(EchoUiMessage::SelectEditableResolutionAxis(
                                            EditableResolutionAxis::VerticalHeight
                                        )),
                                    button(text("Ancho").size(11))
                                        .padding([4, 10])
                                        .style(subtle_pill_button_style(!editing_h))
                                        .on_press(EchoUiMessage::SelectEditableResolutionAxis(
                                            EditableResolutionAxis::HorizontalWidth
                                        )),
                                    Space::with_width(Length::Fill),
                                    text(format!("{calc_w}×{calc_h}"))
                                        .size(11)
                                        .color(ACCENT_RESONANCE_CYAN),
                                ]
                                .spacing(6)
                                .align_y(Alignment::Center),
                                row![
                                    text_input(
                                        if editing_h { "Alto (px)" } else { "Ancho (px)" },
                                        &state.custom_res_input,
                                    )
                                    .on_input(EchoUiMessage::CustomResolutionInputChanged)
                                    .on_submit(EchoUiMessage::ApplyCustomResolution)
                                    .padding([6, 10])
                                    .size(12)
                                    .width(Length::Fill)
                                    .style(floating_input_style),
                                    button(text("Aplicar").size(11))
                                        .padding([6, 12])
                                        .style(primary_pill_button_style)
                                        .on_press(EchoUiMessage::ApplyCustomResolution),
                                ]
                                .spacing(6)
                                .align_y(Alignment::Center),
                                if let Some(ref warn_msg) = state.resolution_warning {
                                    Element::from(
                                        text(warn_msg).size(10).color(ACCENT_HARMONIC_AMBER),
                                    )
                                } else {
                                    Element::from(Space::with_height(0))
                                },
                            ]
                            .spacing(7),
                        )
                        .padding([8, 8])
                        .style(call_dock_group_style),
                    );
                }
                ("Resolución", INDIGO_400, col)
            }
            ActiveCallDropdown::Fps => {
                let allowed = ConfiguracionDispositivoRecord::allowed_fps_for_refresh_rate(
                    mon.refresh_rate_hz,
                );
                let mut col = column![].spacing(4);
                for fps_val in allowed {
                    let is_sel = cfg.fps == fps_val;
                    let sub = match fps_val {
                        24 => Some("Cinematográfico"),
                        30 => Some("Estándar"),
                        60 => Some("Fluido"),
                        90 => Some("Alta fluidez"),
                        _ => Some("Ultra fluido"),
                    };
                    col = col.push(dropdown_option_row(
                        &format!("{fps_val} FPS"),
                        sub,
                        is_sel,
                        ACCENT_EMERALD_SYNC,
                        EchoUiMessage::SelectCaptureFps(fps_val),
                    ));
                }
                col = col.push(
                    text(format!("{} · {} Hz", mon.name, mon.refresh_rate_hz))
                        .size(10)
                        .color(TEXT_ZINC_500),
                );
                ("Fotogramas por segundo", ACCENT_EMERALD_SYNC, col)
            }
            ActiveCallDropdown::Bitrate => {
                let mut col = column![].spacing(4);
                for (br, desc) in [
                    (6_u32, "Ligero · bajo consumo"),
                    (8, "Equilibrado"),
                    (12, "Nítido"),
                    (18, "Alta fidelidad"),
                    (25, "Ultra nitidez"),
                    (32, "Muy alta calidad · 32 Mbps"),
                    (50, "Cine · 50 Mbps (fibra)"),
                    (60, "Ultra · 60 Mbps (fibra)"),
                    (80, "Estudio · 80 Mbps (fibra)"),
                    (100, "Máximo · 100 Mbps (sin pérdida)"),
                    (120, "Extremo · 120 Mbps (fibra 10G/1G)"),
                ] {
                    col = col.push(dropdown_option_row(
                        &format!("{br} Mbps"),
                        Some(desc),
                        cfg.bitrate_mbps == br,
                        ACCENT_HARMONIC_AMBER,
                        EchoUiMessage::SelectCaptureBitrateMbps(br),
                    ));
                }
                ("Bitrate de vídeo", ACCENT_HARMONIC_AMBER, col)
            }
            ActiveCallDropdown::Microphone => {
                let (in_sr, in_bits) = state.active_input_audio_fmt;
                let in_kbps = (u64::from(in_sr) * u64::from(in_bits)) / 1024;
                let local_uid = state.local_user.id.clone();
                let mic_pct = state.mic_volume_pct;
                let mut col = column![].spacing(4);
                col = col.push(
                    container(
                        column![
                            row![
                                Icon::Mic.view(12.0, ACCENT_EMERALD_SYNC),
                                Space::with_width(6),
                                text("Volumen de mi micrófono").size(11).color(TEXT_PRIMARY),
                                Space::with_width(Length::Fill),
                                text(format!("{mic_pct:.0}%"))
                                    .size(11)
                                    .color(ACCENT_RESONANCE_CYAN),
                            ]
                            .align_y(Alignment::Center),
                            slider(0.0..=200.0, mic_pct, move |v| {
                                EchoUiMessage::SetParticipantVolume {
                                    user_id: local_uid.clone(),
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
                        ]
                        .spacing(4),
                    )
                    .padding([7, 9])
                    .width(Length::Fill)
                    .clip(true)
                    .style(call_dock_group_style),
                );
                let ns_on = state.noise_suppression_enabled;
                col = col.push(
                    button(
                        row![
                            Icon::Shield.view(
                                13.0,
                                if ns_on {
                                    ACCENT_EMERALD_SYNC
                                } else {
                                    TEXT_ZINC_500
                                }
                            ),
                            Space::with_width(8),
                            column![
                                text("Supresión de ruido").size(11).color(TEXT_PRIMARY),
                                text(if ns_on {
                                    "Filtra teclado y fondo sin cortar tu voz"
                                } else {
                                    "Desactivada · Micrófono directo sin filtro"
                                })
                                .size(10)
                                .color(TEXT_MUTED),
                            ]
                            .spacing(1),
                            Space::with_width(Length::Fill),
                            container(
                                text(if ns_on { "ON" } else { "OFF" }).size(10).color(
                                    if ns_on {
                                        ACCENT_EMERALD_SYNC
                                    } else {
                                        TEXT_ZINC_500
                                    }
                                ),
                            )
                            .padding([3, 8])
                            .clip(true)
                            .style(active_resonance_badge_style),
                        ]
                        .align_y(Alignment::Center),
                    )
                    .padding([7, 9])
                    .width(Length::Fill)
                    .style(call_dropdown_option_style(ns_on, ACCENT_EMERALD_SYNC))
                    .on_press(EchoUiMessage::ToggleNoiseSuppression),
                );
                col = col.push(horizontal_rule(1).style(subtle_rule_style));
                col = col.push(dropdown_option_row(
                    "Predeterminado del sistema",
                    Some("Sigue automáticamente a Windows"),
                    state.selected_microphone.is_none(),
                    ACCENT_EMERALD_SYNC,
                    EchoUiMessage::SelectMicrophone(None),
                ));
                for mic in &state.available_microphones {
                    let is_sel = state.selected_microphone.as_deref() == Some(mic.name.as_str());
                    col = col.push(dropdown_option_row(
                        &mic.name,
                        if mic.is_default {
                            Some("Predeterminado en Windows")
                        } else {
                            None
                        },
                        is_sel,
                        ACCENT_EMERALD_SYNC,
                        EchoUiMessage::SelectMicrophone(Some(mic.name.clone())),
                    ));
                }
                col = col.push(horizontal_rule(1).style(subtle_rule_style));
                col = col.push(
                    text(format!(
                        "Audio sin compresión · {} · {} bits ({in_kbps} kbps)",
                        format_khz(in_sr),
                        in_bits
                    ))
                    .size(10)
                    .color(TEXT_ZINC_500),
                );
                ("Micrófono", ACCENT_EMERALD_SYNC, col)
            }
            ActiveCallDropdown::OutputDevice => {
                let (out_sr, out_bits) = state.active_output_audio_fmt;
                let mut col = column![].spacing(4);
                col = col.push(dropdown_option_row(
                    "Predeterminado del sistema",
                    Some("Sigue automáticamente a Windows"),
                    state.selected_audio_output.is_none(),
                    INDIGO_400,
                    EchoUiMessage::SelectAudioOutput(None),
                ));
                for dev in &state.available_audio_outputs {
                    let is_sel =
                        state.selected_audio_output.as_deref() == Some(dev.name.as_str());
                    col = col.push(dropdown_option_row(
                        &dev.name,
                        if dev.is_default {
                            Some("Predeterminado en Windows")
                        } else {
                            None
                        },
                        is_sel,
                        INDIGO_400,
                        EchoUiMessage::SelectAudioOutput(Some(dev.name.clone())),
                    ));
                }
                col = col.push(horizontal_rule(1).style(subtle_rule_style));
                col = col.push(
                    text(format!(
                        "Formato nativo de Windows · {} · {} bits",
                        format_khz(out_sr),
                        out_bits
                    ))
                    .size(10)
                    .color(TEXT_ZINC_500),
                );
                ("Dispositivo de salida", INDIGO_400, col)
            }
            ActiveCallDropdown::Camera => {
                let mut col = column![].spacing(4);
                col = col.push(dropdown_option_row(
                    "Sin cámara",
                    Some("Desactivada"),
                    state.selected_webcam.is_none(),
                    ACCENT_RESONANCE_CYAN,
                    EchoUiMessage::SelectWebcam(None),
                ));
                for cam in &state.available_webcams {
                    col = col.push(dropdown_option_row(
                        &cam.name,
                        None,
                        state.selected_webcam == Some(cam.index),
                        ACCENT_RESONANCE_CYAN,
                        EchoUiMessage::SelectWebcam(Some(cam.index)),
                    ));
                }
                ("Cámara", ACCENT_RESONANCE_CYAN, col)
            }
        };

    let win_w = state.window_width.max(340.0);
    let win_h = state.window_height.max(420.0);
    let popover_w = match dd {
        ActiveCallDropdown::Microphone | ActiveCallDropdown::OutputDevice => 340.0_f32,
        ActiveCallDropdown::Resolution => 300.0_f32,
        _ => 270.0_f32,
    }
    .min((win_w - 28.0).max(220.0));

    let max_popover_h = (win_h - 135.0).clamp(260.0, 560.0);

    let origin_rect = if let Some(orig) = state.call_dropdown_origin {
        Rectangle {
            x: orig.x,
            y: orig.y,
            width: orig.width.max(76.0),
            height: orig.height.max(36.0),
        }
    } else {
        let fallback_x = match dd {
            ActiveCallDropdown::Codec
            | ActiveCallDropdown::Resolution
            | ActiveCallDropdown::Fps
            | ActiveCallDropdown::Bitrate => 40.0,
            ActiveCallDropdown::Microphone | ActiveCallDropdown::OutputDevice => {
                (win_w - popover_w) * 0.5
            }
            ActiveCallDropdown::Camera => (win_w - popover_w - 40.0).max(16.0),
            ActiveCallDropdown::None => 40.0,
        };
        Rectangle {
            x: fallback_x,
            y: (win_h - 90.0).max(120.0),
            width: 120.0,
            height: 40.0,
        }
    };

    let (replica_icon, replica_caption, replica_value): (Icon, &str, String) = match dd {
        ActiveCallDropdown::Codec => (Icon::Sliders, "Códec", cfg.codec_preferido.clone()),
        ActiveCallDropdown::Resolution => (
            Icon::Maximize,
            "Resolución",
            format!("{}×{}", cfg.res_captura_ancho, cfg.res_captura_alto),
        ),
        ActiveCallDropdown::Fps => (Icon::Spatial3D, "FPS", format!("{} FPS", cfg.fps)),
        ActiveCallDropdown::Bitrate => (
            Icon::Sliders,
            "Bitrate",
            format!("{} Mbps", cfg.bitrate_mbps),
        ),
        ActiveCallDropdown::Microphone => (
            Icon::Mic,
            "Micrófono",
            state
                .selected_microphone
                .as_deref()
                .map_or_else(|| "Predeterminado".to_owned(), |n| truncate_label(n, 16)),
        ),
        ActiveCallDropdown::OutputDevice => (
            Icon::Volume,
            "Salida",
            state
                .selected_audio_output
                .as_deref()
                .map_or_else(|| "Predeterminado".to_owned(), |n| truncate_label(n, 16)),
        ),
        ActiveCallDropdown::Camera => (
            Icon::Video,
            "Cámara",
            state
                .selected_webcam
                .and_then(|idx| state.available_webcams.iter().find(|c| c.index == idx))
                .map_or_else(|| "Sin cámara".to_owned(), |c| truncate_label(&c.name, 16)),
        ),
        ActiveCallDropdown::None => (Icon::Sliders, "", String::new()),
    };

    let replica_card = container(
        row![
            replica_icon.view(13.0, accent),
            column![
                text(replica_caption).size(9).color(TEXT_ZINC_500),
                text(replica_value)
                    .size(11)
                    .color(TEXT_PRIMARY)
                    .wrapping(text::Wrapping::None),
            ]
            .spacing(1),
            Space::with_width(Length::Fill),
            Icon::ChevronUp.view(12.0, accent),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .padding([6, 10])
    .width(Length::Fill)
    .height(Length::Fill)
    .align_y(Alignment::Center);

    let popover_content = container(
        column![
            row![
                text(title).size(12).color(accent),
                Space::with_width(Length::Fill),
                button(Icon::Close.view(12.0, TEXT_MUTED))
                    .padding(4)
                    .style(call_pill_segment_button_style(false))
                    .on_press(EchoUiMessage::CloseCallDropdown),
            ]
            .align_y(Alignment::Center),
            horizontal_rule(1).style(subtle_rule_style),
            scrollable(container(content_col).padding([2, 2]).width(Length::Fill))
                .height(Length::Shrink)
                .direction(scrollable::Direction::Vertical(
                    scrollable::Scrollbar::new()
                        .width(0)
                        .margin(0)
                        .scroller_width(0)
                        .spacing(0),
                ))
                .style(dark_scrollable_style),
        ]
        .spacing(8),
    )
    .padding([12, 12])
    .width(Length::Fixed(popover_w))
    .height(Length::Shrink);

    let bg = composite_over(TOP_NAV_SURFACE, AURA_INDIGO, 0.04);
    let border = composite_over(bg, Color::WHITE, 0.14);
    let _ = t;

    Some(
        MorphPopover::new(
            replica_card,
            popover_content,
            origin_rect,
            popover_w,
            max_popover_h,
            10.0,
            raw_t,
            Color { a: 0.98, ..bg },
            border,
            10.0,
            16.0,
            0.68,
            MorphPopoverAlign::CenterAbove,
            EchoUiMessage::CloseCallDropdown,
        )
        .into(),
    )
}

fn dropdown_option_row<'a>(
    label: &str,
    subtitle: Option<&str>,
    is_selected: bool,
    accent: Color,
    msg: EchoUiMessage,
) -> Element<'a, EchoUiMessage> {
    let mut text_col = column![text(label.to_owned()).size(12).color(if is_selected {
        Color::WHITE
    } else {
        TEXT_PRIMARY
    })]
    .spacing(1);
    if let Some(sub) = subtitle {
        text_col = text_col.push(text(sub.to_owned()).size(10).color(TEXT_ZINC_500));
    }

    let mut content = row![text_col, Space::with_width(Length::Fill)]
        .spacing(8)
        .align_y(Alignment::Center);
    if is_selected {
        content = content.push(Icon::Check.view(13.0, accent));
    }

    button(content)
        .no_hover_scale()
        .padding([7, 10])
        .width(Length::Fill)
        .style(call_dropdown_option_style(is_selected, accent))
        .on_press(msg)
        .into()
}

// =============================================================================
// 6. GPU CANVASES: SLIDING PILL SWITCH, VOICE TILE + ECHO RING, ROUNDED VIDEO TILE, 3D RADAR
// =============================================================================

struct SlidingPillSwitchCanvas {
    indicator_pos: f32,
    seg_w: f32,
    seg_h: f32,
    gap: f32,
    accent: Color,
}

impl canvas::Program<EchoUiMessage> for SlidingPillSwitchCanvas {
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
        // Inset by 2.0px on all 4 sides so the full rounded stroke is 100% visible even under fractional DPI scaling
        let inset = 2.0_f32;
        let x = self.indicator_pos.mul_add(self.seg_w + self.gap, inset);
        let w = inset.mul_add(-2.0, self.seg_w).max(2.0);
        let h = inset.mul_add(-2.0, self.seg_h).max(2.0);
        let radius = h * 0.5;
        let pill = rounded_rect_path(
            Rectangle {
                x,
                y: inset,
                width: w,
                height: h,
            },
            radius,
        );
        let fill = composite_over(TOP_NAV_SURFACE, self.accent, 0.24);
        let border = composite_over(fill, self.accent, 0.48);
        frame.fill(&pill, fill);
        frame.stroke(&pill, Stroke::default().with_width(1.1).with_color(border));
        vec![frame.into_geometry()]
    }
}

struct VoiceParticipantTileCanvas {
    base_color: Color,
    fallback_circle_color: Color,
    avatar_handle: Option<iced::widget::image::Handle>,
    initials: String,
    display_name: String,
    speaking_t: f32,
    is_muted: bool,
    is_deafened: bool,
    compact_density: bool,
}

impl canvas::Program<EchoUiMessage> for VoiceParticipantTileCanvas {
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
        let radius = 20.0_f32.min(bounds.width * 0.16).min(bounds.height * 0.16);
        let tile_rect = Rectangle {
            x: 0.5,
            y: 0.5,
            width: (bounds.width - 1.0).max(2.0),
            height: (bounds.height - 1.0).max(2.0),
        };
        let tile_path = rounded_rect_path(tile_rect, radius);

        // Keep the tile rectangle background & border strictly steady (NEVER shift to purple when speaking)
        let bg = self.base_color;
        frame.fill(&tile_path, bg);

        let tile_border = composite_over(bg, Color::WHITE, 0.10);
        frame.stroke(
            &tile_path,
            Stroke::default().with_width(1.0).with_color(tile_border),
        );

        // Responsive circular avatar centered gracefully slightly above vertical midpoint
        let min_dim = bounds.width.min(bounds.height);
        let avatar_r = if self.compact_density {
            (min_dim * 0.21).clamp(24.0, 44.0)
        } else {
            (min_dim * 0.20).clamp(30.0, 62.0)
        };
        let cx = bounds.width * 0.5;
        let cy = bounds.height * 0.5 - 12.0;
        let center = Point::new(cx, cy);

        // Draw circular profile photo or crisp initials circle
        if let Some(ref handle) = self.avatar_handle {
            let img_rect = Rectangle {
                x: cx - avatar_r,
                y: cy - avatar_r,
                width: avatar_r * 2.0,
                height: avatar_r * 2.0,
            };
            frame.draw_image(img_rect, handle);
        } else {
            let avatar_circle = Path::circle(center, avatar_r);
            frame.fill(&avatar_circle, self.fallback_circle_color);
            let font_sz = (avatar_r * 0.62).clamp(13.0, 28.0);
            frame.fill_text(CanvasText {
                content: self.initials.clone(),
                position: center,
                color: Color::WHITE,
                size: font_sz.into(),
                horizontal_alignment: iced::alignment::Horizontal::Center,
                vertical_alignment: iced::alignment::Vertical::Center,
                ..CanvasText::default()
            });
        }

        // Speaking indicator: highlight ONLY the circular border of the user's profile picture in vivid green
        // whenever microphone audio is detected (gated off while muted), and keep a subtle neutral rim otherwise.
        let speak = if self.is_muted {
            0.0
        } else {
            self.speaking_t.clamp(0.0, 1.0)
        };
        let idle_rim = Color::from_rgba(1.0, 1.0, 1.0, 0.16);
        let speaking_green = Color::from_rgb(0.133, 0.773, 0.369);
        let rim_color = lerp_color(idle_rim, speaking_green, speak);
        let rim_width = 1.0 + 2.4 * speak;
        let rim_circle = Path::circle(center, avatar_r + 0.8 * speak);
        frame.stroke(
            &rim_circle,
            Stroke::default()
                .with_width(rim_width)
                .with_color(rim_color),
        );

        // User name centered cleanly right below the circular profile photo
        let name_size = if self.compact_density { 12.0 } else { 14.0 };
        let name_color = if self.is_deafened || self.is_muted {
            Color::from_rgba(0.92, 0.92, 0.96, 0.78)
        } else {
            Color::WHITE
        };
        frame.fill_text(CanvasText {
            content: self.display_name.clone(),
            position: Point::new(cx, cy + avatar_r + 18.0),
            color: name_color,
            size: name_size.into(),
            horizontal_alignment: iced::alignment::Horizontal::Center,
            vertical_alignment: iced::alignment::Vertical::Center,
            ..CanvasText::default()
        });

        vec![frame.into_geometry()]
    }
}

/// Stacks a GPU video canvas underneath a dedicated clipped corner-mask canvas layer so
/// `iced_wgpu`'s separate image pass NEVER paints square corners on top of the rounded spandrels.
fn rounded_video_tile_layer<'a>(
    frame: Option<&'a LiveVideoFrame>,
    blur_levels: Option<&'a [iced::widget::image::Handle; 4]>,
    cover_to_contain_t: f32,
    blur_amount: f32,
    is_screen_share: bool,
    speaking_t: f32,
    corner_radius: f32,
) -> Element<'a, EchoUiMessage> {
    let video_layer = container(
        Canvas::new(RoundedVideoTileCanvas {
            frame,
            blur_levels,
            cover_to_contain_t,
            blur_amount,
            is_screen_share,
            corner_radius,
        })
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .clip(true);

    // Separate clipped layer guarantees `iced_wgpu` finishes drawing the video/blur image BEFORE
    // rasterizing the 4× MSAA rounded corner spandrels + crisp outer border strictly on top!
    let corner_mask_layer = container(
        Canvas::new(RoundedTileCornerMaskCanvas {
            is_screen_share,
            speaking_t,
            blur_tint_alpha: if blur_amount > 0.01 {
                0.28 * blur_amount.clamp(0.0, 1.0)
            } else {
                0.0
            },
            corner_radius,
        })
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .clip(true);

    stack![video_layer, corner_mask_layer]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// Zero-CPU-copy GPU video tile background + image pass (paired with [`RoundedTileCornerMaskCanvas`]
/// on an upper layer so rounded corners stay pixel-perfect over full-bleed blurred & live streams).
struct RoundedVideoTileCanvas<'a> {
    frame: Option<&'a LiveVideoFrame>,
    blur_levels: Option<&'a [iced::widget::image::Handle; 4]>,
    cover_to_contain_t: f32,
    blur_amount: f32,
    is_screen_share: bool,
    corner_radius: f32,
}

impl canvas::Program<EchoUiMessage> for RoundedVideoTileCanvas<'_> {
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
        let r = self
            .corner_radius
            .min(bounds.width * 0.2)
            .min(bounds.height * 0.2);

        // Pure black cinema matte for screen shares (matching stream bars); subtle slate for webcams
        let bg_path = rounded_rect_path(
            Rectangle {
                x: 0.0,
                y: 0.0,
                width: bounds.width,
                height: bounds.height,
            },
            r,
        );
        let backdrop = if self.is_screen_share {
            Color::BLACK
        } else {
            Color::from_rgb(0.055, 0.058, 0.082)
        };
        frame.fill(&bg_path, backdrop);

        if let Some(vid) = self.frame {
            #[allow(clippy::cast_precision_loss)]
            let nat_w = vid.width.max(1) as f32;
            #[allow(clippy::cast_precision_loss)]
            let nat_h = vid.height.max(1) as f32;

            let scale_cover = (bounds.width / nat_w).max(bounds.height / nat_h);
            let scale_contain = (bounds.width / nat_w).min(bounds.height / nat_h);
            let t = self.cover_to_contain_t.clamp(0.0, 1.0);
            let scale = scale_cover + (scale_contain - scale_cover) * t;
            let draw_w = nat_w * scale;
            let draw_h = nat_h * scale;
            let img_rect = Rectangle {
                x: (bounds.width - draw_w) * 0.5,
                y: (bounds.height - draw_h) * 0.5,
                width: draw_w,
                height: draw_h,
            };

            let blur = self.blur_amount.clamp(0.0, 1.0);
            let chosen_handle = if blur > 0.06 {
                if let Some(levels) = self.blur_levels {
                    if blur >= 0.75 {
                        &levels[3]
                    } else if blur >= 0.50 {
                        &levels[2]
                    } else if blur >= 0.25 {
                        &levels[1]
                    } else {
                        &levels[0]
                    }
                } else {
                    &vid.handle
                }
            } else {
                &vid.handle
            };
            frame.draw_image(img_rect, chosen_handle);
        }

        vec![frame.into_geometry()]
    }
}

/// Top-layer 4× MSAA rounded-corner spandrel mask + crisp border drawn strictly above video images.
struct RoundedTileCornerMaskCanvas {
    is_screen_share: bool,
    speaking_t: f32,
    blur_tint_alpha: f32,
    corner_radius: f32,
}

impl canvas::Program<EchoUiMessage> for RoundedTileCornerMaskCanvas {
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
        let r = self
            .corner_radius
            .min(bounds.width * 0.2)
            .min(bounds.height * 0.2);

        if self.blur_tint_alpha > 0.005 {
            let tint_path = rounded_rect_path(
                Rectangle {
                    x: 0.0,
                    y: 0.0,
                    width: bounds.width,
                    height: bounds.height,
                },
                r,
            );
            frame.fill(
                &tint_path,
                Color::from_rgba(0.0, 0.0, 0.0, self.blur_tint_alpha),
            );
        }

        // Carve crisp 4× MSAA rounded corners strictly ON TOP of the video frame with ISLAND_SURFACE
        fill_rounded_corner_spandrels(&mut frame, bounds.width, bounds.height, r, ISLAND_SURFACE);

        let border_col = if self.is_screen_share {
            composite_over(ISLAND_SURFACE, Color::WHITE, 0.12)
        } else {
            let idle_border = composite_over(ISLAND_SURFACE, Color::WHITE, 0.14);
            let speak_border = Color::from_rgb(0.133, 0.773, 0.369);
            lerp_color(idle_border, speak_border, self.speaking_t)
        };
        let border_path = rounded_rect_path(
            Rectangle {
                x: 0.75,
                y: 0.75,
                width: (bounds.width - 1.5).max(2.0),
                height: (bounds.height - 1.5).max(2.0),
            },
            r,
        );
        frame.stroke(
            &border_path,
            Stroke::default()
                .with_width(if self.is_screen_share {
                    1.25
                } else {
                    1.2 + 1.0 * self.speaking_t
                })
                .with_color(border_col),
        );

        vec![frame.into_geometry()]
    }
}

struct AcousticRadarProgram<'a> {
    avatars: &'a [SpatialAvatarNode],
    local_user_id: &'a str,
    speaking_levels: &'a std::collections::HashMap<String, f32>,
}

impl canvas::Program<EchoUiMessage> for AcousticRadarProgram<'_> {
    type State = bool;

    fn update(
        &self,
        is_dragging: &mut Self::State,
        event: canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> (canvas::event::Status, Option<EchoUiMessage>) {
        match event {
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    *is_dragging = true;
                    return (
                        canvas::event::Status::Captured,
                        Some(screen_to_world_msg(pos, bounds)),
                    );
                }
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) if *is_dragging => {
                if let Some(abs_pos) = cursor.position() {
                    let local_pos = Point::new(
                        (abs_pos.x - bounds.x).clamp(0.0, bounds.width),
                        (abs_pos.y - bounds.y).clamp(0.0, bounds.height),
                    );
                    return (
                        canvas::event::Status::Captured,
                        Some(screen_to_world_msg(local_pos, bounds)),
                    );
                }
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if *is_dragging {
                    *is_dragging = false;
                    return (
                        canvas::event::Status::Captured,
                        Some(EchoUiMessage::FlushSpatialAvatarPosition),
                    );
                }
            }
            _ => {}
        }
        (canvas::event::Status::Ignored, None)
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());

        // Crisp dark inner studio radar panel (`#101014` + `#23232c` rounded hairline border)
        let bg_rect = Rectangle {
            x: 0.5,
            y: 0.5,
            width: (bounds.width - 1.0).max(1.0),
            height: (bounds.height - 1.0).max(1.0),
        };
        let bg_path = rounded_rect_path(bg_rect, 14.0);
        frame.fill(&bg_path, Color::from_rgb(0.063, 0.063, 0.078));
        frame.stroke(
            &bg_path,
            Stroke::default()
                .with_width(1.0)
                .with_color(Color::from_rgb(0.137, 0.137, 0.173)),
        );

        let center = Point::new(bounds.width * 0.5, bounds.height * 0.5);
        // Independent horizontal & vertical scales so [-7.5, +7.5] reaches ALL 4 edges cleanly
        let pad = 20.0_f32;
        let scale_x = (bounds.width * 0.5 - pad).max(1.0) / 7.5;
        let scale_z = (bounds.height * 0.5 - pad).max(1.0) / 7.5;
        let max_r = (bounds.width.min(bounds.height) * 0.44).max(36.0);

        let local_world = self
            .avatars
            .iter()
            .find(|a| a.user_id == self.local_user_id)
            .map_or(echo_domain::spatial::Position3D::ORIGIN, |a| a.position);

        let local_pt = Point::new(
            local_world.x.mul_add(scale_x, center.x),
            local_world.z.mul_add(scale_z, center.y),
        );

        // Subtle cardinal crosshairs centered on the listener
        let axis_color = Color::from_rgba(1.0, 1.0, 1.0, 0.055);
        frame.stroke(
            &Path::line(
                Point::new(local_pt.x, 12.0),
                Point::new(local_pt.x, (bounds.height - 12.0).max(12.0)),
            ),
            Stroke::default().with_width(1.0).with_color(axis_color),
        );
        frame.stroke(
            &Path::line(
                Point::new(14.0, local_pt.y),
                Point::new((bounds.width - 14.0).max(14.0), local_pt.y),
            ),
            Stroke::default().with_width(1.0).with_color(axis_color),
        );

        // 3 concentric range rings
        for ring in 1..=3 {
            #[allow(clippy::cast_precision_loss)]
            let r = max_r * (ring as f32 / 3.0);
            let circle = Path::circle(local_pt, r);
            frame.stroke(
                &circle,
                Stroke::default().with_width(1.0).with_color(if ring == 2 {
                    Color::from_rgba(0.506, 0.549, 0.973, 0.16)
                } else {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.085)
                }),
            );
        }

        // Layered soft cyan directional listening cone pointing forward (-Y)
        let cone_half_angle = 0.56_f32; // ~32 deg each side
        let cone_max_r = max_r * 0.96;
        let cone_layers = 6_usize;
        for layer in (1..=cone_layers).rev() {
            #[allow(clippy::cast_precision_loss)]
            let frac = layer as f32 / cone_layers as f32;
            let r = cone_max_r * frac;
            let alpha = 0.055 * (1.15 - frac * 0.72);
            let cone = Path::new(|b| {
                b.move_to(local_pt);
                let steps = 16_usize;
                for s in 0..=steps {
                    #[allow(clippy::cast_precision_loss)]
                    let t = s as f32 / steps as f32;
                    let ang = -std::f32::consts::FRAC_PI_2 - cone_half_angle
                        + t * (2.0 * cone_half_angle);
                    b.line_to(Point::new(
                        local_pt.x + ang.cos() * r,
                        local_pt.y + ang.sin() * r,
                    ));
                }
                b.close();
            });
            frame.fill(&cone, Color::from_rgba(0.220, 0.741, 0.973, alpha));
        }

        // Remote participants with speaking wave rings, colored badges, initials & distance labels
        let palette = [
            Color::from_rgb(0.576, 0.200, 0.918), // purple
            Color::from_rgb(0.020, 0.588, 0.412), // emerald
            Color::from_rgb(0.882, 0.114, 0.282), // rose
            Color::from_rgb(0.008, 0.518, 0.780), // sky
            Color::from_rgb(0.851, 0.467, 0.024), // amber
        ];

        for (idx, avatar) in self.avatars.iter().enumerate() {
            if avatar.user_id == self.local_user_id {
                continue;
            }
            let pt = Point::new(
                avatar.position.x.mul_add(scale_x, center.x),
                avatar.position.z.mul_add(scale_z, center.y),
            );
            let speaking = self
                .speaking_levels
                .get(&avatar.user_id)
                .copied()
                .unwrap_or(0.0)
                > 0.08;

            if speaking {
                for (r_wave, alpha) in [(25.0_f32, 0.42_f32), (35.0_f32, 0.18_f32)] {
                    frame.stroke(
                        &Path::circle(pt, r_wave),
                        Stroke::default()
                            .with_width(1.4)
                            .with_color(Color::from_rgba(0.063, 0.725, 0.506, alpha)),
                    );
                }
            }

            let fill_col = parse_radar_hex_color(&avatar.color_hex)
                .unwrap_or(palette[idx % palette.len()]);
            let node = Path::circle(pt, 15.5);
            frame.fill(&node, fill_col);
            frame.stroke(
                &node,
                Stroke::default()
                    .with_width(if speaking { 2.4 } else { 1.5 })
                    .with_color(if speaking {
                        ACCENT_EMERALD_SYNC
                    } else {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.34)
                    }),
            );

            let initial = avatar
                .nombre
                .trim()
                .chars()
                .next()
                .unwrap_or('?')
                .to_uppercase()
                .to_string();
            frame.fill_text(CanvasText {
                content: initial,
                position: Point::new(pt.x, pt.y - 6.5),
                color: Color::WHITE,
                size: 11.5.into(),
                horizontal_alignment: iced::alignment::Horizontal::Center,
                ..CanvasText::default()
            });

            let dx = avatar.position.x - local_world.x;
            let dz = avatar.position.z - local_world.z;
            let dist = dx.hypot(dz);
            let short_name: String = avatar.nombre.chars().take(12).collect();
            frame.fill_text(CanvasText {
                content: format!("{short_name} · {dist:.1}m"),
                position: Point::new(pt.x, pt.y + 19.0),
                color: if speaking { TEXT_PRIMARY } else { TEXT_MUTED },
                size: 10.5.into(),
                horizontal_alignment: iced::alignment::Horizontal::Center,
                ..CanvasText::default()
            });
        }

        // Local listener ("TÚ") node with crisp cyan ring + forward direction pointer triangle
        let pointer = Path::new(|b| {
            b.move_to(Point::new(local_pt.x, local_pt.y - 26.0));
            b.line_to(Point::new(local_pt.x - 5.5, local_pt.y - 17.5));
            b.line_to(Point::new(local_pt.x + 5.5, local_pt.y - 17.5));
            b.close();
        });
        frame.fill(&pointer, ACCENT_RESONANCE_CYAN);

        let local_glow = Path::circle(local_pt, 21.0);
        frame.fill(&local_glow, Color::from_rgba(0.220, 0.741, 0.973, 0.14));

        let local_node = Path::circle(local_pt, 15.5);
        frame.fill(&local_node, Color::from_rgb(0.145, 0.388, 0.922));
        frame.stroke(
            &local_node,
            Stroke::default()
                .with_width(2.4)
                .with_color(ACCENT_RESONANCE_CYAN),
        );
        frame.fill_text(CanvasText {
            content: "TÚ".to_owned(),
            position: Point::new(local_pt.x, local_pt.y - 6.0),
            color: Color::WHITE,
            size: 10.5.into(),
            horizontal_alignment: iced::alignment::Horizontal::Center,
            ..CanvasText::default()
        });
        frame.fill_text(CanvasText {
            content: "L".to_owned(),
            position: Point::new(local_pt.x - 28.0, local_pt.y - 5.5),
            color: Color::from_rgba(0.220, 0.741, 0.973, 0.75),
            size: 9.5.into(),
            ..CanvasText::default()
        });
        frame.fill_text(CanvasText {
            content: "R".to_owned(),
            position: Point::new(local_pt.x + 22.0, local_pt.y - 5.5),
            color: Color::from_rgba(0.220, 0.741, 0.973, 0.75),
            size: 9.5.into(),
            ..CanvasText::default()
        });

        vec![frame.into_geometry()]
    }
}

fn parse_radar_hex_color(raw: &str) -> Option<Color> {
    let hex = raw.trim().strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Color::from_rgb(
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
    ))
}

// =============================================================================
// GEOMETRY & FORMATTING HELPERS
// =============================================================================

fn rounded_rect_path(rect: Rectangle, radius: f32) -> Path {
    let r = radius
        .max(0.0)
        .min(rect.width * 0.499)
        .min(rect.height * 0.499);
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + rect.width;
    let y1 = rect.y + rect.height;
    let k = 0.552_284_8 * r;

    Path::new(|b| {
        b.move_to(Point::new(x0 + r, y0));
        b.line_to(Point::new(x1 - r, y0));
        b.bezier_curve_to(
            Point::new(x1 - r + k, y0),
            Point::new(x1, y0 + r - k),
            Point::new(x1, y0 + r),
        );
        b.line_to(Point::new(x1, y1 - r));
        b.bezier_curve_to(
            Point::new(x1, y1 - r + k),
            Point::new(x1 - r + k, y1),
            Point::new(x1 - r, y1),
        );
        b.line_to(Point::new(x0 + r, y1));
        b.bezier_curve_to(
            Point::new(x0 + r - k, y1),
            Point::new(x0, y1 - r + k),
            Point::new(x0, y1 - r),
        );
        b.line_to(Point::new(x0, y0 + r));
        b.bezier_curve_to(
            Point::new(x0, y0 + r - k),
            Point::new(x0 + r - k, y0),
            Point::new(x0 + r, y0),
        );
        b.close();
    })
}

fn fill_rounded_corner_spandrels(frame: &mut Frame, w: f32, h: f32, radius: f32, bg: Color) {
    let r = radius.max(1.0).min(w * 0.45).min(h * 0.45);
    let k = 0.552_284_8 * r;

    // Top-left spandrel
    let tl = Path::new(|b| {
        b.move_to(Point::new(0.0, 0.0));
        b.line_to(Point::new(r, 0.0));
        b.bezier_curve_to(
            Point::new(r - k, 0.0),
            Point::new(0.0, r - k),
            Point::new(0.0, r),
        );
        b.close();
    });
    frame.fill(&tl, bg);

    // Top-right spandrel
    let tr = Path::new(|b| {
        b.move_to(Point::new(w, 0.0));
        b.line_to(Point::new(w, r));
        b.bezier_curve_to(
            Point::new(w, r - k),
            Point::new(w - r + k, 0.0),
            Point::new(w - r, 0.0),
        );
        b.close();
    });
    frame.fill(&tr, bg);

    // Bottom-right spandrel
    let br = Path::new(|b| {
        b.move_to(Point::new(w, h));
        b.line_to(Point::new(w - r, h));
        b.bezier_curve_to(
            Point::new(w - r + k, h),
            Point::new(w, h - r + k),
            Point::new(w, h - r),
        );
        b.close();
    });
    frame.fill(&br, bg);

    // Bottom-left spandrel
    let bl = Path::new(|b| {
        b.move_to(Point::new(0.0, h));
        b.line_to(Point::new(0.0, h - r));
        b.bezier_curve_to(
            Point::new(0.0, h - r + k),
            Point::new(r - k, h),
            Point::new(r, h),
        );
        b.close();
    });
    frame.fill(&bl, bg);
}

fn screen_to_world_msg(pos: Point, bounds: Rectangle) -> EchoUiMessage {
    let pad = 14.0_f32;
    let cx = bounds.width * 0.5;
    let cy = bounds.height * 0.5;
    let half_w = (cx - pad).max(1.0);
    let half_h = (cy - pad).max(1.0);
    let world_x = (((pos.x - cx) / half_w) * 7.5).clamp(-7.5, 7.5);
    let world_z = (((pos.y - cy) / half_h) * 7.5).clamp(-7.5, 7.5);
    EchoUiMessage::MoveSpatialAvatarTo {
        x: world_x,
        z: world_z,
    }
}

fn call_quick_action_button_style_badge() -> impl Fn(&Theme) -> container::Style {
    |_theme: &Theme| container::Style {
        background: Some(iced::Background::Color(composite_over(
            ISLAND_SURFACE,
            ACCENT_CRIMSON,
            0.16,
        ))),
        border: iced::Border {
            color: composite_over(ISLAND_SURFACE, ACCENT_CRIMSON, 0.42),
            width: 1.0,
            radius: 999.0.into(),
        },
        ..container::Style::default()
    }
}

fn format_khz(sr: u32) -> String {
    if sr % 1000 == 0 {
        format!("{} kHz", sr / 1000)
    } else {
        #[allow(clippy::cast_precision_loss)]
        let khz = sr as f32 / 1000.0;
        format!("{khz:.1} kHz")
    }
}

fn truncate_label(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn parse_hex_accent(hex: &str) -> Color {
    let trimmed = hex.trim().trim_start_matches('#');
    if trimmed.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&trimmed[0..2], 16),
            u8::from_str_radix(&trimmed[2..4], 16),
            u8::from_str_radix(&trimmed[4..6], 16),
        ) {
            return Color::from_rgb(
                f32::from(r) / 255.0,
                f32::from(g) / 255.0,
                f32::from(b) / 255.0,
            );
        }
    }
    AURA_INDIGO
}

/// Optional real-time technical telemetry HUD ("Stats for Nerds") for Call Room & Fullscreen viewer.
/// Shows exact aligned resolution, capture/encode/decode FPS, encode time (ms), real & peak Mbps,
/// packet loss %, NACK/PLI counters, and Hardware GPU vs. Software CPU decode status.
#[must_use]
pub fn render_stream_stats_overlay<'a>(
    state: &'a EchoUiState,
    focus_remote_uid: Option<&'a str>,
) -> Option<Element<'a, EchoUiMessage>> {
    if !state.show_stream_stats_overlay {
        return None;
    }

    let net = state
        .p2p
        .as_ref()
        .map(|p| p.screen_telemetry())
        .unwrap_or_default();

    let stat_line = |label: &'static str, value: String, color: Color| -> Element<'a, EchoUiMessage> {
        row![
            text(label).size(11).color(TEXT_MUTED),
            Space::with_width(Length::Fill),
            text(value).size(11).color(color),
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .into()
    };

    let mut body = column![
        row![
            Icon::Sliders.view(12.0, ACCENT_RESONANCE_CYAN),
            Space::with_width(6),
            text(state.tr("Estadísticas técnicas", "Technical Stats"))
                .size(12)
                .color(Color::WHITE),
            Space::with_width(Length::Fill),
            button(
                container(Icon::Close.view(12.0, TEXT_PRIMARY))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .width(Length::Fixed(24.0))
            .height(Length::Fixed(24.0))
            .padding(0)
            .style(icon_circle_button_style(false))
            .on_press(EchoUiMessage::ToggleStreamStatsOverlay),
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill),
    ]
    .spacing(5)
    .width(Length::Fill);

    // 1. Outbound local screen share stats
    if let Some(ref scr) = state.screen_capture {
        let t = scr.telemetry();
        let enc_color = if t.avg_encode_ms <= 5.0 {
            ACCENT_EMERALD_SYNC
        } else if t.avg_encode_ms <= 10.0 {
            ACCENT_HARMONIC_AMBER
        } else {
            ACCENT_CRIMSON
        };
        body = body
            .push(Space::with_height(2))
            .push(text(state.tr("EMISIÓN (TU PANTALLA)", "OUTBOUND (YOUR SCREEN)")).size(10).color(ACCENT_RESONANCE_CYAN))
            .push(stat_line(state.tr("Motor", "Engine"), truncate_label(&t.backend_label, 34), TEXT_PRIMARY))
            .push(stat_line(
                state.tr("Resolución exacta", "Exact resolution"),
                format!("{}×{}", t.encoded_width, t.encoded_height),
                Color::WHITE,
            ))
            .push(stat_line(
                state.tr("FPS captura / codif.", "Capture / encode FPS"),
                format!("{} / {} FPS", t.capture_fps, t.encoded_fps),
                ACCENT_EMERALD_SYNC,
            ))
            .push(stat_line(
                state.tr("Codificación media", "Avg encode time"),
                format!("{:.2} ms", t.avg_encode_ms),
                enc_color,
            ))
            .push(stat_line(
                state.tr("Bitrate actual / pico", "Current / peak bitrate"),
                format!("{:.1} / {:.1} Mbps", net.tx_bitrate_mbps, net.tx_peak_bitrate_mbps),
                Color::WHITE,
            ))
            .push(stat_line(
                state.tr("NACK reenv. / PLI rec.", "NACK resend / PLI rx"),
                format!("{} / {}", net.tx_nack_retransmits, net.tx_plis_received),
                TEXT_PRIMARY,
            ));
    }

    // 2. Inbound remote screen share stats
    let all_dec = state.remote_video_decoder.all_stream_telemetry();
    let active_remote_entry = if let Some(uid) = focus_remote_uid {
        all_dec.get(uid).map(|d| (uid.to_owned(), d.clone()))
    } else {
        state
            .remote_screen_tiles
            .iter()
            .find(|(_, tile)| tile.is_watching)
            .and_then(|(uid, _)| all_dec.get(uid).map(|d| (uid.clone(), d.clone())))
    };

    if let Some((uid, dec)) = active_remote_entry {
        let loss_color = if net.packet_loss_pct < 0.5 {
            ACCENT_EMERALD_SYNC
        } else if net.packet_loss_pct < 2.5 {
            ACCENT_HARMONIC_AMBER
        } else {
            ACCENT_CRIMSON
        };
        let dec_mode_label = if dec.is_hardware_decode {
            "Hardware GPU (D3D11)".to_owned()
        } else {
            "Software CPU".to_owned()
        };
        let dec_mode_color = if dec.is_hardware_decode {
            ACCENT_EMERALD_SYNC
        } else {
            ACCENT_HARMONIC_AMBER
        };
        let route_status = state
            .p2p
            .as_ref()
            .map(|p| p.peer_transport_status(&uid))
            .unwrap_or(echo_net::p2p::PeerTransportStatus::Connecting);
        let route_color = match route_status {
            echo_net::p2p::PeerTransportStatus::DirectIpv6
            | echo_net::p2p::PeerTransportStatus::DirectIpv4 => ACCENT_EMERALD_SYNC,
            echo_net::p2p::PeerTransportStatus::Connecting => ACCENT_HARMONIC_AMBER,
        };
        body = body
            .push(Space::with_height(4))
            .push(text(state.tr("RECEPCIÓN (STREAM REMOTO)", "INBOUND (REMOTE STREAM)")).size(10).color(INDIGO_400))
            .push(stat_line(
                state.tr("Ruta P2P", "P2P route"),
                route_status.display_label().to_owned(),
                route_color,
            ))
            .push(stat_line(
                state.tr("Códec / Resolución", "Codec / Resolution"),
                format!("{} • {}×{}", dec.codec_name, dec.width, dec.height),
                Color::WHITE,
            ))
            .push(stat_line(state.tr("Decodificación", "Decode"), dec_mode_label, dec_mode_color))
            .push(stat_line(
                state.tr("FPS decodificados", "Decoded FPS"),
                format!("{} FPS", dec.decoded_fps),
                ACCENT_EMERALD_SYNC,
            ))
            .push(stat_line(
                state.tr("Bitrate actual / pico", "Current / peak bitrate"),
                format!("{:.1} / {:.1} Mbps", net.rx_bitrate_mbps, net.rx_peak_bitrate_mbps),
                Color::WHITE,
            ))
            .push(stat_line(
                state.tr("Pérdida de paquetes", "Packet loss"),
                format!("{:.2}%", net.packet_loss_pct),
                loss_color,
            ))
            .push(stat_line(
                state.tr("NACK env. / PLI ped.", "NACK sent / PLI req"),
                format!("{} / {}", net.rx_nacks_sent, net.rx_plis_sent),
                TEXT_PRIMARY,
            ));
    }

    // 3. Hardware capability summary when neither streaming nor watching yet
    if state.screen_capture.is_none() && all_dec.is_empty() {
        let gpu = if state.device_config.gpu_nombre.trim().is_empty() {
            "GPU detectando..."
        } else {
            state.device_config.gpu_nombre.as_str()
        };
        let dec_mask = echo_media::capture::local_decoder_capability_mask();
        let mut dec_caps = Vec::new();
        if (dec_mask & echo_media::capture::CODEC_CAP_AV1) != 0 {
            dec_caps.push("AV1");
        }
        if (dec_mask & echo_media::capture::CODEC_CAP_HEVC) != 0 {
            dec_caps.push("HEVC");
        }
        if (dec_mask & echo_media::capture::CODEC_CAP_H264) != 0 {
            dec_caps.push("H.264");
        }
        body = body
            .push(Space::with_height(2))
            .push(stat_line("GPU local", truncate_label(gpu, 28), Color::WHITE))
            .push(stat_line(
                "Decodif. HW GPU",
                dec_caps.join(" · "),
                ACCENT_EMERALD_SYNC,
            ))
            .push(stat_line(
                "Estado",
                "Inicia o abre un directo para ver métricas".to_owned(),
                TEXT_MUTED,
            ));
    }

    if let Some(ref p2p) = state.p2p {
        let nat_label = p2p.local_nat_summary();
        let nat_color = if p2p.ipv6_addr.is_some() || !p2p.symmetric_nat {
            ACCENT_EMERALD_SYNC
        } else {
            ACCENT_HARMONIC_AMBER
        };
        body = body
            .push(Space::with_height(2))
            .push(stat_line("Red P2P local", nat_label, nat_color));
    }

    // 100% opaque obsidian surface + pre-composited crisp border (zero alpha-mismatch aliasing
    // on rounded corners and crystal-clear text readability over any bright stream content).
    let card = container(body)
        .padding([12, 14])
        .width(Length::Fixed(312.0))
        .style(|_theme| {
            let bg = Color::from_rgb(0.072, 0.076, 0.098);
            iced::widget::container::Style {
                background: Some(iced::Background::Color(bg)),
                text_color: Some(TEXT_PRIMARY),
                border: iced::Border {
                    radius: 14.0.into(),
                    width: 1.0,
                    color: composite_over(bg, Color::WHITE, 0.14),
                },
                shadow: iced::Shadow::default(),
            }
        });

    let top_pad = if focus_remote_uid.is_some() { 14 } else { 58 };
    Some(
        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(iced::Padding {
                top: top_pad as f32,
                right: 16.0,
                bottom: 0.0,
                left: 0.0,
            })
            .align_x(Alignment::End)
            .align_y(Alignment::Start)
            .into(),
    )
}
