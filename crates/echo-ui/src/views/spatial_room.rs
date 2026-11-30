//! 2D Standard Stereo vs 3D Spatial Audio (Own POV) Call Stage + Hardware Auto-Detected
//! Screen-Share & Hi-Fi Audio Configuration (`CONFIGURACION_DISPOSITIVO`).

use iced::mouse;
use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path, Stroke, Text as CanvasText};
use iced::widget::{
    button, column, container, horizontal_rule, image as iced_image, mouse_area, row, scrollable,
    slider, text, text_input, Space,
};
use iced::{Alignment, Color, Element, Length, Point, Rectangle, Renderer, Theme};

use crate::icons::Icon;
use crate::message::{ActiveWorkspacePane, EchoUiMessage, EditableResolutionAxis};
use crate::state::{CallFullscreenTarget, CallSessionPhase, EchoUiState, SpatialAvatarNode};
use crate::theme::{
    active_resonance_badge_style, avatar_circle_style, danger_pill_button_style,
    dark_scrollable_style, floating_input_style, floating_island_style, icon_circle_button_style,
    primary_pill_button_style, resonance_card_style, subtle_pill_button_style, subtle_rule_style,
    ACCENT_CRIMSON, ACCENT_EMERALD_SYNC, ACCENT_HARMONIC_AMBER, ACCENT_RESONANCE_CYAN,
    AURA_INDIGO, INDIGO_400, TEXT_MUTED, TEXT_PRIMARY,
};

/// Renders the Call Stage (2D Standard vs 3D Own-POV Spatial Room) and Screen-Share / Audio Settings Island.
#[must_use]
pub fn render_spatial_room_view(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let metrics = state.responsive();
    let header = render_call_header(state);
    let is_3d_mode = state.device_config.modo_audio_llamada == "3D";
    let stacked = metrics.stack_split_panels;

    let hardware_and_dsp_panel = render_hardware_and_audio_settings(state);
    let device_selectors_bar = column![
        render_microphone_selector_bar(state),
        render_webcam_selector_bar(state),
    ]
    .spacing(8)
    .width(Length::Fill);
    let live_video_strip = render_live_video_feeds(state);

    let body: Element<'_, EchoUiMessage> = if stacked {
        let stacked_stage: Element<'_, EchoUiMessage> = if is_3d_mode {
            column![
                render_3d_pov_radar_card(state, true),
                render_3d_pov_participants_column(state, true),
            ]
            .spacing(12)
            .into()
        } else {
            render_2d_standard_grid(state, true)
        };

        let mut stack_col = column![device_selectors_bar].spacing(12).width(Length::Fill);
        if let Some(vid) = live_video_strip {
            stack_col = stack_col.push(vid);
        }
        stack_col = stack_col.push(stacked_stage).push(hardware_and_dsp_panel);

        scrollable(stack_col)
            .height(Length::Fill)
            .style(dark_scrollable_style)
            .into()
    } else {
        let main_stage: Element<'_, EchoUiMessage> = if is_3d_mode {
            row![
                render_3d_pov_radar_card(state, false),
                render_3d_pov_participants_column(state, false),
            ]
            .spacing(14)
            .height(Length::FillPortion(6))
            .into()
        } else {
            render_2d_standard_grid(state, false)
        };

        let mut desktop_col = column![device_selectors_bar].spacing(10).height(Length::Fill);
        if let Some(vid) = live_video_strip {
            desktop_col = desktop_col.push(vid);
        }
        desktop_col = desktop_col.push(main_stage).push(hardware_and_dsp_panel);
        desktop_col.into()
    };

    container(
        column![
            header,
            horizontal_rule(1).style(subtle_rule_style),
            body,
        ]
        .spacing(12)
        .padding([metrics.island_pad_v, metrics.island_pad_h]),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .clip(true)
    .style(floating_island_style)
    .into()
}

#[allow(clippy::too_many_lines)]
fn render_call_header(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let local = state
        .spatial_avatars
        .iter()
        .find(|p| p.user_id == state.local_user.id);
    let pos = local.map_or(echo_domain::spatial::Position3D::ORIGIN, |p| p.position);
    let is_muted = local.is_some_and(|p| p.is_muted);
    let is_sharing = local.is_some_and(|p| p.is_sharing_screen);
    let is_3d = state.device_config.modo_audio_llamada == "3D";

    let mode_switcher = container(
        row![
            button(
                row![
                    Icon::Volume.view(13.0, if !is_3d { INDIGO_400 } else { TEXT_MUTED }),
                    Space::with_width(5),
                    text("Modo 2D (Estándar)").size(12),
                ]
                .align_y(Alignment::Center)
            )
            .padding([6, 12])
            .style(subtle_pill_button_style(!is_3d))
            .on_press(EchoUiMessage::SetCallAudioMode("2D".to_owned())),
            button(
                row![
                    Icon::Spatial3D.view(
                        13.0,
                        if is_3d {
                            ACCENT_RESONANCE_CYAN
                        } else {
                            TEXT_MUTED
                        }
                    ),
                    Space::with_width(5),
                    text("Modo 3D (Habitación POV)").size(12),
                ]
                .align_y(Alignment::Center)
            )
            .padding([6, 12])
            .style(subtle_pill_button_style(is_3d))
            .on_press(EchoUiMessage::SetCallAudioMode("3D".to_owned())),
        ]
        .spacing(6),
    )
    .padding(4)
    .clip(true)
    .style(resonance_card_style);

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

    let left_block = row![
        toggle_btn,
        button(
            row![
                Icon::Chat.view(14.0, ACCENT_RESONANCE_CYAN),
                Space::with_width(6),
                text("Volver al Chat").size(12),
            ]
            .align_y(Alignment::Center)
        )
        .padding([7, 12])
        .style(subtle_pill_button_style(false))
        .on_press(EchoUiMessage::SwitchWorkspacePane(
            ActiveWorkspacePane::ChatFeed
        )),
        column![
            text(if is_3d {
                "Llamada Espacial 3D (Escucha centrada en tu propio POV)"
            } else {
                "Llamada de Voz 2D Estándar (Estéreo centrado clásico)"
            })
            .size(15)
            .color(TEXT_PRIMARY),
            text(format!(
                "GPU: {} • {}x{} @ {} FPS ({} Mbps {})",
                state.device_config.gpu_nombre,
                state.device_config.res_captura_ancho,
                state.device_config.res_captura_alto,
                state.device_config.fps,
                state.device_config.bitrate_mbps,
                state.device_config.codec_preferido
            ))
            .size(11)
            .color(TEXT_MUTED),
        ]
        .spacing(2),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .wrap();

    let controls_wrap = row![
        mode_switcher,
        button(
            row![
                if is_muted {
                    Icon::MicOff.view(14.0, ACCENT_HARMONIC_AMBER)
                } else {
                    Icon::Mic.view(14.0, ACCENT_EMERALD_SYNC)
                },
                Space::with_width(5),
                text(if is_muted { "Silenciado" } else { "Mic Activo" }).size(12),
            ]
            .align_y(Alignment::Center)
        )
        .padding([7, 12])
        .style(subtle_pill_button_style(!is_muted))
        .on_press(EchoUiMessage::ToggleLocalMute),
        button(
            row![
                if state.is_deafened {
                    Icon::HeadphonesOff.view(14.0, ACCENT_CRIMSON)
                } else {
                    Icon::Headphones.view(14.0, ACCENT_EMERALD_SYNC)
                },
                Space::with_width(5),
                text(if state.is_deafened {
                    "Ensordecido"
                } else {
                    "Ensordecer"
                })
                .size(12),
            ]
            .align_y(Alignment::Center)
        )
        .padding([7, 12])
        .style(if state.is_deafened {
            danger_pill_button_style
        } else {
            subtle_pill_button_style_inactive
        })
        .on_press(EchoUiMessage::ToggleLocalDeafen),
        button(
            row![
                Icon::ScreenShare.view(14.0, ACCENT_RESONANCE_CYAN),
                Space::with_width(5),
                text(if is_sharing {
                    format!("Compartiendo {}", state.device_config.codec_preferido)
                } else {
                    "Compartir Pantalla".to_owned()
                })
                .size(12),
            ]
            .align_y(Alignment::Center)
        )
        .padding([7, 12])
        .style(subtle_pill_button_style(is_sharing))
        .on_press(EchoUiMessage::ToggleLocalScreenShare),
        container(
            text(format!("Tu POV: ({:+.1}m, {:+.1}m)", pos.x, pos.z))
                .size(11)
                .color(INDIGO_400)
        )
        .padding([7, 10])
        .clip(true)
        .style(active_resonance_badge_style),
        if matches!(
            state.call_phase,
            CallSessionPhase::Active { .. } | CallSessionPhase::OutgoingRinging { .. }
        ) {
            Element::from(
                button(
                    row![
                        Icon::PhoneOff.view(14.0, ACCENT_CRIMSON),
                        Space::with_width(5),
                        text("Colgar").size(12),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([7, 14])
                .style(danger_pill_button_style)
                .on_press(EchoUiMessage::HangupActiveCall),
            )
        } else {
            Element::from(
                button(
                    row![
                        Icon::Phone.view(14.0, ACCENT_EMERALD_SYNC),
                        Space::with_width(5),
                        text("Llamar Ahora").size(12),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([7, 14])
                .style(crate::theme::emerald_pill_button_style)
                .on_press(EchoUiMessage::StartOutgoingCall { with_video: false }),
            )
        },
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .wrap();

    if state.responsive().stack_split_panels {
        column![left_block, controls_wrap].spacing(8).into()
    } else {
        row![left_block, Space::with_width(Length::Fill), controls_wrap]
            .spacing(10)
            .align_y(Alignment::Center)
            .into()
    }
}

fn subtle_pill_button_style_inactive(theme: &Theme, status: button::Status) -> button::Style {
    subtle_pill_button_style(false)(theme, status)
}

/// Renders Mode 2D Standard Stereo (Discord / Telegram style):
/// All voices centered in stereo without distance attenuation, with per-user volume sliders (`0% - 200%`).
fn render_2d_standard_grid(state: &EchoUiState, stacked: bool) -> Element<'_, EchoUiMessage> {
    let mut cards_col = column![
        row![
            Icon::Volume.view(15.0, ACCENT_EMERALD_SYNC),
            Space::with_width(8),
            text("MODO 2D ESTÁNDAR // VOCES CENTRADAS EN ESTÉREO SIN ATENUACIÓN POR DISTANCIA")
                .size(12)
                .color(ACCENT_EMERALD_SYNC),
        ]
        .align_y(Alignment::Center)
    ]
    .spacing(10);

    let mut grid_row = row![].spacing(12);
    for peer in &state.spatial_avatars {
        let is_local = peer.user_id == state.local_user.id;
        let uid = peer.user_id.clone();
        let initials: String = peer
            .nombre
            .split_whitespace()
            .filter_map(|w| w.chars().next())
            .take(2)
            .collect();

        let voice_badge = if is_local && state.is_deafened {
            container(
                text("Ensordecido • Sin audio")
                    .size(10)
                    .color(ACCENT_CRIMSON),
            )
            .padding([3, 8])
            .clip(true)
            .style(resonance_card_style)
        } else if peer.is_muted {
            container(text("Mic Silenciado").size(10).color(ACCENT_HARMONIC_AMBER))
                .padding([3, 8])
                .clip(true)
                .style(resonance_card_style)
        } else {
            container(
                text("Voz Activa • Estéreo L 50% / R 50%")
                    .size(10)
                    .color(ACCENT_EMERALD_SYNC),
            )
            .padding([3, 8])
            .clip(true)
            .style(active_resonance_badge_style)
        };

        let vol_control: Element<'_, EchoUiMessage> = if is_local {
            text("Tu micrófono local (Monitoreo 0 ms)")
                .size(11)
                .color(TEXT_MUTED)
                .into()
        } else {
            column![
                row![
                    text("Volumen individual:").size(11).color(TEXT_MUTED),
                    Space::with_width(Length::Fill),
                    text(format!("{:.0}%", peer.volume_pct))
                        .size(11)
                        .color(INDIGO_400),
                ],
                slider(0.0..=200.0, peer.volume_pct, move |v| {
                    EchoUiMessage::SetParticipantVolume {
                        user_id: uid.clone(),
                        volume_pct: v,
                    }
                })
                .step(1.0_f32),
            ]
            .spacing(4)
            .into()
        };

        let card = container(
            column![
                row![
                    container(text(initials).size(14).color(Color::WHITE))
                        .width(Length::Fixed(44.0))
                        .height(Length::Fixed(44.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .clip(true)
                        .style(avatar_circle_style(Some(&peer.color_hex))),
                    Space::with_width(10),
                    column![
                        text(&peer.nombre).size(14).color(TEXT_PRIMARY),
                        text(format!("@{}", peer.id_publico))
                            .size(11)
                            .color(ACCENT_RESONANCE_CYAN),
                    ]
                    .spacing(2),
                ]
                .align_y(Alignment::Center),
                voice_badge,
                vol_control,
            ]
            .spacing(10),
        )
        .padding(14)
        .width(if stacked {
            Length::Fixed(240.0)
        } else {
            Length::FillPortion(1)
        })
        .clip(true)
        .style(resonance_card_style);

        grid_row = grid_row.push(card);
    }

    if stacked {
        cards_col = cards_col.push(grid_row.wrap());
    } else {
        cards_col = cards_col.push(grid_row);
    }

    container(cards_col)
        .padding(14)
        .width(Length::Fill)
        .height(if stacked {
            Length::Shrink
        } else {
            Length::FillPortion(5)
        })
        .clip(true)
        .style(resonance_card_style)
        .into()
}

fn render_3d_pov_radar_card(state: &EchoUiState, stacked: bool) -> Element<'_, EchoUiMessage> {
    let canvas_widget = Canvas::new(AcousticRadarProgram {
        avatars: &state.spatial_avatars,
        local_user_id: &state.local_user.id,
    })
    .width(Length::Fill)
    .height(if stacked {
        Length::Fixed(280.0)
    } else {
        Length::Fill
    });

    let controls_row = row![
        text("Arrastra tu punto azul en la sala:").size(11).color(TEXT_MUTED),
        button(text("← Izq").size(11))
            .padding([4, 9])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::NudgeSpatialAvatar { dx: -0.8, dz: 0.0 }),
        button(text("Der →").size(11))
            .padding([4, 9])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::NudgeSpatialAvatar { dx: 0.8, dz: 0.0 }),
        button(text("↑ Frente").size(11))
            .padding([4, 9])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::NudgeSpatialAvatar { dx: 0.0, dz: -0.8 }),
        button(text("↓ Atrás").size(11))
            .padding([4, 9])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::NudgeSpatialAvatar { dx: 0.0, dz: 0.8 }),
        button(text("Centrar (0,0)").size(11))
            .padding([4, 10])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::MoveSpatialAvatarTo { x: 0.0, z: 0.0 }),
        container(
            text(if state.p2p.is_some() {
                "Enlace P2P Directo Cifrado (X25519 + ChaCha20)"
            } else {
                "Listo para enlace P2P directo"
            })
            .size(10)
            .color(ACCENT_EMERALD_SYNC),
        )
        .padding([4, 10])
        .clip(true)
        .style(active_resonance_badge_style),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .wrap();

    container(column![canvas_widget, controls_row].spacing(8))
        .padding(12)
        .width(if stacked {
            Length::Fill
        } else {
            Length::FillPortion(6)
        })
        .height(if stacked { Length::Shrink } else { Length::Fill })
        .clip(true)
        .style(resonance_card_style)
        .into()
}

fn render_3d_pov_participants_column(
    state: &EchoUiState,
    stacked: bool,
) -> Element<'_, EchoUiMessage> {
    let local_pos = state
        .spatial_avatars
        .iter()
        .find(|p| p.user_id == state.local_user.id)
        .map_or(echo_domain::spatial::Position3D::ORIGIN, |p| p.position);

    let mut col = column![
        text(format!(
            "ESCUCHA DESDE TU POV ({:+.1}m, {:+.1}m)",
            local_pos.x, local_pos.z
        ))
        .size(12)
        .color(ACCENT_HARMONIC_AMBER)
    ]
    .spacing(8);

    for (peer, cue) in state.compute_active_binaural_cues() {
        let dx = peer.position.x - local_pos.x;
        let dz = peer.position.z - local_pos.z;
        let azimuth_deg = cue.azimuth_radians.to_degrees();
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

        let card = container(
            column![
                row![
                    container(text(initials).size(11).color(Color::WHITE))
                        .width(Length::Fixed(32.0))
                        .height(Length::Fixed(32.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .clip(true)
                        .style(avatar_circle_style(Some(&peer.color_hex))),
                    Space::with_width(8),
                    column![
                        text(&peer.nombre).size(13).color(TEXT_PRIMARY),
                        text(format!(
                            "Δx={dx:+.1}m, Δy={dz:+.1}m • Dist: {:.2}m",
                            cue.distance_m
                        ))
                        .size(11)
                        .color(ACCENT_RESONANCE_CYAN),
                    ]
                    .spacing(1),
                    Space::with_width(Length::Fill),
                    container(
                        text(format!("L {left_pct:.0}% / R {right_pct:.0}%"))
                            .size(10)
                            .color(ACCENT_EMERALD_SYNC)
                    )
                    .padding([3, 8])
                    .clip(true)
                    .style(active_resonance_badge_style),
                ]
                .align_y(Alignment::Center),
                row![
                    text(format!("Azimut: {azimuth_deg:+.0}°"))
                        .size(10)
                        .color(TEXT_MUTED),
                    Space::with_width(10),
                    text(format!(
                        "Atenuación POV: {:.0}%",
                        cue.gain_attenuation * 100.0
                    ))
                    .size(10)
                    .color(TEXT_MUTED),
                    Space::with_width(Length::Fill),
                    text(format!("Vol: {:.0}%", peer.volume_pct))
                        .size(10)
                        .color(INDIGO_400),
                ],
                slider(0.0..=200.0, peer.volume_pct, move |v| {
                    EchoUiMessage::SetParticipantVolume {
                        user_id: uid.clone(),
                        volume_pct: v,
                    }
                })
                .step(1.0_f32),
            ]
            .spacing(6),
        )
        .padding(10)
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style);

        col = col.push(card);
    }

    if stacked {
        container(col)
            .width(Length::Fill)
            .height(Length::Shrink)
            .into()
    } else {
        container(
            scrollable(col)
                .height(Length::Fill)
                .style(dark_scrollable_style),
        )
        .width(Length::FillPortion(4))
        .height(Length::Fill)
        .into()
    }
}

#[allow(clippy::too_many_lines)]
fn render_hardware_and_audio_settings(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let cfg = &state.device_config;
    let presets = cfg.aspect_ratio_presets();

    // 1. Codec + Monitor Aspect Ratio Row
    let mut codec_row = row![
        text("Códec Hardware:").size(11).color(TEXT_MUTED),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    for codec_name in ["AV1", "HEVC", "VP9", "H.264"] {
        let is_active = cfg.codec_preferido.eq_ignore_ascii_case(codec_name);
        codec_row = codec_row.push(
            button(text(codec_name).size(11))
                .padding([4, 9])
                .style(subtle_pill_button_style(is_active))
                .on_press(EchoUiMessage::SelectPreferredCodec(codec_name.to_owned())),
        );
    }

    codec_row = codec_row
        .push(Space::with_width(12))
        .push(text("Monitor Detectado:").size(11).color(TEXT_MUTED));

    for (mw, mh, mlabel) in [
        (3440_u32, 1440_u32, "3440x1440 (21:9)"),
        (2560, 1440, "2560x1440 (16:9)"),
        (1920, 1080, "1920x1080 (16:9)"),
    ] {
        let is_mon = cfg.monitor_ancho_nativo == mw && cfg.monitor_alto_nativo == mh;
        codec_row = codec_row.push(
            button(text(mlabel).size(10))
                .padding([4, 8])
                .style(subtle_pill_button_style(is_mon))
                .on_press(EchoUiMessage::SelectNativeMonitorProfile(mw, mh)),
        );
    }

    // 2. Aspect-Ratio Locked Presets + Single-Axis Custom Resolution Calculator (Min 720p)
    let mut res_row = row![
        text(format!(
            "Resolución (Aspect Ratio {:.2}:1):",
            cfg.aspect_ratio()
        ))
        .size(11)
        .color(TEXT_MUTED),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    for (pw, ph, plabel) in presets {
        let is_sel = !state.custom_resolution_enabled
            && cfg.res_captura_ancho == pw
            && cfg.res_captura_alto == ph;
        res_row = res_row.push(
            button(text(plabel).size(11))
                .padding([4, 9])
                .style(subtle_pill_button_style(is_sel))
                .on_press(EchoUiMessage::SelectResolutionPreset(pw, ph)),
        );
    }

    res_row = res_row.push(
        button(text("Personalizada (1 Eje)").size(11))
            .padding([4, 10])
            .style(subtle_pill_button_style(state.custom_resolution_enabled))
            .on_press(EchoUiMessage::ToggleCustomResolutionMode),
    );

    let mut col = column![codec_row.wrap(), res_row.wrap()].spacing(8);

    if state.custom_resolution_enabled {
        let editing_height = state.editable_res_axis == EditableResolutionAxis::VerticalHeight;
        let parsed_val = state
            .custom_res_input
            .trim()
            .parse::<u32>()
            .unwrap_or(720);
        let (preview_w, preview_h, _) = if editing_height {
            let h = parsed_val.max(1);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let w = (f64::from(h) * cfg.aspect_ratio()).round() as u32;
            (w, h, h < 720)
        } else {
            let w = parsed_val.max(1);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let h = (f64::from(w) / cfg.aspect_ratio()).round() as u32;
            (w, h, h < 720)
        };

        let custom_calc_row = row![
            button(text("Editar Eje Vertical (Alto)").size(11))
                .padding([4, 9])
                .style(subtle_pill_button_style(editing_height))
                .on_press(EchoUiMessage::SelectEditableResolutionAxis(
                    EditableResolutionAxis::VerticalHeight
                )),
            button(text("Editar Eje Horizontal (Ancho)").size(11))
                .padding([4, 9])
                .style(subtle_pill_button_style(!editing_height))
                .on_press(EchoUiMessage::SelectEditableResolutionAxis(
                    EditableResolutionAxis::HorizontalWidth
                )),
            Space::with_width(8),
            text(if editing_height {
                "Alto editable (px):"
            } else {
                "Ancho editable (px):"
            })
            .size(11)
            .color(TEXT_PRIMARY),
            text_input("720", &state.custom_res_input)
                .on_input(EchoUiMessage::CustomResolutionInputChanged)
                .on_submit(EchoUiMessage::ApplyCustomResolution)
                .padding([4, 8])
                .size(12)
                .width(Length::Fixed(78.0))
                .style(floating_input_style),
            container(
                text(if editing_height {
                    format!("Ancho bloqueado auto: {preview_w} px")
                } else {
                    format!("Alto bloqueado auto: {preview_h} px")
                })
                .size(11)
                .color(ACCENT_RESONANCE_CYAN)
            )
            .padding([4, 10])
            .clip(true)
            .style(active_resonance_badge_style),
            button(text("Aplicar (Mín 720p)").size(11))
                .padding([5, 12])
                .style(primary_pill_button_style)
                .on_press(EchoUiMessage::ApplyCustomResolution),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .wrap();

        col = col.push(custom_calc_row);

        if let Some(warn_msg) = &state.resolution_warning {
            col = col.push(
                container(text(warn_msg).size(11).color(ACCENT_CRIMSON))
                    .padding([4, 10])
                    .clip(true)
                    .style(|_t| danger_pill_button_style(_t, button::Status::Active).into_container()),
            );
        }
    }

    // 3. FPS, Bitrate (2-25 Mbps) & Hi-Fi Audio (Sample Rate & Bit Depth)
    let mut fps_and_audio_row = row![text("FPS:").size(11).color(TEXT_MUTED)]
        .spacing(5)
        .align_y(Alignment::Center);

    for fps_val in [24_u32, 30, 60, 90, 120] {
        fps_and_audio_row = fps_and_audio_row.push(
            button(text(format!("{fps_val}")).size(11))
                .padding([3, 8])
                .style(subtle_pill_button_style(cfg.fps == fps_val))
                .on_press(EchoUiMessage::SelectCaptureFps(fps_val)),
        );
    }

    fps_and_audio_row = fps_and_audio_row
        .push(Space::with_width(10))
        .push(text("Bitrate:").size(11).color(TEXT_MUTED));

    for br in [6_u32, 8, 12, 18, 25] {
        fps_and_audio_row = fps_and_audio_row.push(
            button(text(format!("{br} Mbps")).size(11))
                .padding([3, 8])
                .style(subtle_pill_button_style(cfg.bitrate_mbps == br))
                .on_press(EchoUiMessage::SelectCaptureBitrateMbps(br)),
        );
    }

    fps_and_audio_row = fps_and_audio_row
        .push(Space::with_width(10))
        .push(text("Audio Hi-Fi:").size(11).color(TEXT_MUTED));

    for (hz, label) in [
        (44_100_u32, "44.1 kHz"),
        (48_000, "48 kHz"),
        (96_000, "96 kHz"),
        (192_000, "192 kHz"),
    ] {
        fps_and_audio_row = fps_and_audio_row.push(
            button(text(label).size(11))
                .padding([3, 7])
                .style(subtle_pill_button_style(cfg.audio_sample_rate_hz == hz))
                .on_press(EchoUiMessage::SelectAudioSampleRate(hz)),
        );
    }

    fps_and_audio_row = fps_and_audio_row.push(Space::with_width(6));

    for bits in [8_u32, 16, 24, 32] {
        fps_and_audio_row = fps_and_audio_row.push(
            button(text(format!("{bits} bits")).size(11))
                .padding([3, 7])
                .style(subtle_pill_button_style(cfg.audio_bit_depth == bits))
                .on_press(EchoUiMessage::SelectAudioBitDepth(bits)),
        );
    }

    col = col.push(fps_and_audio_row.wrap());

    container(col)
        .padding([10, 14])
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style)
        .into()
}

/// Renders the real OS microphone selector so users with multiple audio inputs can choose their exact mic live.
fn render_microphone_selector_bar(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let mut mic_row = row![
        Icon::Mic.view(14.0, ACCENT_EMERALD_SYNC),
        text("Micrófono en llamada:").size(11).color(TEXT_MUTED),
        button(text("Predeterminado del sistema").size(11))
            .padding([4, 10])
            .style(subtle_pill_button_style(state.selected_microphone.is_none()))
            .on_press(EchoUiMessage::SelectMicrophone(None)),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    for mic in &state.available_microphones {
        let is_selected = state.selected_microphone.as_deref() == Some(mic.name.as_str());
        let short_name: String = if mic.name.chars().count() > 32 {
            let mut s: String = mic.name.chars().take(31).collect();
            s.push('…');
            s
        } else {
            mic.name.clone()
        };
        mic_row = mic_row.push(
            button(text(short_name).size(11))
                .padding([4, 10])
                .style(subtle_pill_button_style(is_selected))
                .on_press(EchoUiMessage::SelectMicrophone(Some(mic.name.clone()))),
        );
    }

    mic_row = mic_row.push(
        button(text("Detectar micros").size(10))
            .padding([4, 9])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::RefreshMicrophones),
    );

    container(mic_row.wrap())
        .padding([8, 12])
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style)
        .into()
}

/// Renders the real OS webcam selector allowing the user to pick any detected camera or "Sin cámara".
fn render_webcam_selector_bar(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let mut cam_row = row![
        Icon::Video.view(14.0, ACCENT_RESONANCE_CYAN),
        text("Cámara en videollamada:").size(11).color(TEXT_MUTED),
        button(
            row![
                Icon::Close.view(11.0, if state.selected_webcam.is_none() { INDIGO_400 } else { TEXT_MUTED }),
                Space::with_width(4),
                text("Sin cámara (Desactivada)").size(11),
            ]
            .align_y(Alignment::Center)
        )
        .padding([4, 10])
        .style(subtle_pill_button_style(state.selected_webcam.is_none()))
        .on_press(EchoUiMessage::SelectWebcam(None)),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    for cam in &state.available_webcams {
        let is_selected = state.selected_webcam == Some(cam.index);
        cam_row = cam_row.push(
            button(text(&cam.name).size(11))
                .padding([4, 10])
                .style(subtle_pill_button_style(is_selected))
                .on_press(EchoUiMessage::SelectWebcam(Some(cam.index))),
        );
    }

    cam_row = cam_row.push(
        button(text("Detectar cámaras").size(10))
            .padding([4, 9])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::RefreshWebcams),
    );

    container(cam_row.wrap())
        .padding([8, 12])
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style)
        .into()
}

/// Renders live zero-copy GPU preview cards for local/remote webcams and screen shares when active.
fn render_live_video_feeds(state: &EchoUiState) -> Option<Element<'_, EchoUiMessage>> {
    let mut feeds = row![].spacing(10).align_y(Alignment::Center);
    let mut count = 0_usize;

    if let Some(ref frame) = state.local_webcam_frame {
        count += 1;
        feeds = feeds.push(video_feed_tile(
            "Tu Cámara (En directo)",
            frame.handle.clone(),
            220.0,
            CallFullscreenTarget::LocalWebcam,
        ));
    }

    if let Some(ref frame) = state.local_screen_frame {
        let live_fps = state
            .screen_capture
            .as_ref()
            .map_or(state.device_config.fps, |s| s.measured_fps());
        let backend = state
            .screen_capture
            .as_ref()
            .map_or_else(|| state.device_config.codec_preferido.clone(), |s| s.active_backend_label());
        let (ew, eh) = state
            .screen_capture
            .as_ref()
            .map_or((frame.width, frame.height), |s| s.encoded_dimensions());
        count += 1;
        feeds = feeds.push(video_feed_tile(
            &format!(
                "Tu Pantalla ({ew}x{eh} • {live_fps}/{} FPS • {backend})",
                state.device_config.fps,
            ),
            frame.handle.clone(),
            340.0,
            CallFullscreenTarget::LocalScreen,
        ));
    }

    for (uid, frame) in &state.remote_webcam_frames {
        let name = state
            .spatial_avatars
            .iter()
            .find(|p| p.user_id == *uid)
            .map_or("Participante", |p| p.nombre.as_str());
        count += 1;
        feeds = feeds.push(video_feed_tile(
            &format!("Cámara de {name}"),
            frame.handle.clone(),
            220.0,
            CallFullscreenTarget::RemoteWebcam(uid.clone()),
        ));
    }

    for (uid, frame) in &state.remote_screen_frames {
        let name = state
            .spatial_avatars
            .iter()
            .find(|p| p.user_id == *uid)
            .map_or("Participante", |p| p.nombre.as_str());
        count += 1;
        feeds = feeds.push(video_feed_tile(
            &format!("Pantalla de {name} ({}x{})", frame.width, frame.height),
            frame.handle.clone(),
            340.0,
            CallFullscreenTarget::RemoteScreen(uid.clone()),
        ));
    }

    if count == 0 {
        None
    } else {
        Some(
            container(feeds.wrap())
                .padding(10)
                .width(Length::Fill)
                .clip(true)
                .style(resonance_card_style)
                .into(),
        )
    }
}

fn video_feed_tile<'a>(
    label: &str,
    handle: iced_image::Handle,
    width_px: f32,
    target: CallFullscreenTarget,
) -> Element<'a, EchoUiMessage> {
    let card = container(
        column![
            iced_image(handle).width(Length::Fixed(width_px)),
            row![
                text(label.to_owned()).size(10).color(ACCENT_RESONANCE_CYAN),
                Space::with_width(Length::Fill),
                Icon::Maximize.view(11.0, TEXT_PRIMARY),
                Space::with_width(3),
                text("Ampliar / Zoom").size(10).color(TEXT_MUTED),
            ]
            .width(Length::Fixed(width_px))
            .align_y(Alignment::Center),
        ]
        .spacing(5)
        .align_x(Alignment::Center),
    )
    .padding(6)
    .clip(true)
    .style(resonance_card_style);

    mouse_area(card)
        .interaction(mouse::Interaction::Pointer)
        .on_press(EchoUiMessage::OpenCallVideoFullscreen(target))
        .into()
}

trait ButtonStyleToContainer {
    fn into_container(self) -> container::Style;
}

impl ButtonStyleToContainer for button::Style {
    fn into_container(self) -> container::Style {
        container::Style {
            background: self.background,
            text_color: Some(self.text_color),
            border: self.border,
            shadow: self.shadow,
        }
    }
}

struct AcousticRadarProgram<'a> {
    avatars: &'a [SpatialAvatarNode],
    local_user_id: &'a str,
}

impl canvas::Program<EchoUiMessage> for AcousticRadarProgram<'_> {
    type State = bool; // true while dragging own POV node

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
                if let Some(pos) = cursor.position_in(bounds) {
                    return (
                        canvas::event::Status::Captured,
                        Some(screen_to_world_msg(pos, bounds)),
                    );
                }
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                *is_dragging = false;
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
        let center = Point::new(bounds.width * 0.5, bounds.height * 0.5);
        let max_r = bounds.width.min(bounds.height) * 0.42;
        let scale = max_r / 6.0;

        let local_world = self
            .avatars
            .iter()
            .find(|a| a.user_id == self.local_user_id)
            .map_or(echo_domain::spatial::Position3D::ORIGIN, |a| a.position);

        let local_pt = Point::new(
            local_world.x.mul_add(scale, center.x),
            local_world.z.mul_add(scale, center.y),
        );

        // Draw POV distance rings centered directly on YOUR OWN position (local_pt)!
        for ring in 1..=3 {
            #[allow(clippy::cast_precision_loss)]
            let r = max_r * (ring as f32 / 3.0);
            let circle = Path::circle(local_pt, r);
            frame.stroke(
                &circle,
                Stroke::default()
                    .with_width(1.0)
                    .with_color(Color::from_rgba(0.39, 0.40, 0.95, 0.18)),
            );
        }

        // Draw directional POV ring + Left (L) and Right (R) ear indicators around your own node
        let pov_ring = Path::circle(local_pt, 28.0);
        frame.stroke(
            &pov_ring,
            Stroke::default()
                .with_width(1.5)
                .with_color(ACCENT_RESONANCE_CYAN),
        );
        frame.fill_text(CanvasText {
            content: "L".to_owned(),
            position: Point::new(local_pt.x - 36.0, local_pt.y - 6.0),
            color: ACCENT_RESONANCE_CYAN,
            size: 11.0.into(),
            ..CanvasText::default()
        });
        frame.fill_text(CanvasText {
            content: "R".to_owned(),
            position: Point::new(local_pt.x + 29.0, local_pt.y - 6.0),
            color: ACCENT_RESONANCE_CYAN,
            size: 11.0.into(),
            ..CanvasText::default()
        });

        for avatar in self.avatars {
            let pt = Point::new(
                avatar.position.x.mul_add(scale, center.x),
                avatar.position.z.mul_add(scale, center.y),
            );
            let is_local = avatar.user_id == self.local_user_id;
            if !is_local {
                let line = Path::line(local_pt, pt);
                frame.stroke(
                    &line,
                    Stroke::default()
                        .with_width(1.5)
                        .with_color(Color::from_rgba(0.220, 0.741, 0.973, 0.35)),
                );

                let dx = avatar.position.x - local_world.x;
                let dz = avatar.position.z - local_world.z;
                let dist = dx.hypot(dz);
                frame.fill_text(CanvasText {
                    content: format!("{} ({dist:.1}m)", avatar.nombre),
                    position: Point::new(pt.x - 34.0, pt.y + 16.0),
                    color: TEXT_PRIMARY,
                    size: 11.0.into(),
                    ..CanvasText::default()
                });
            } else {
                frame.fill_text(CanvasText {
                    content: "TÚ (Centro POV)".to_owned(),
                    position: Point::new(pt.x - 38.0, pt.y - 42.0),
                    color: INDIGO_400,
                    size: 11.0.into(),
                    ..CanvasText::default()
                });
            }

            let wave = Path::circle(pt, if is_local { 20.0 } else { 15.0 });
            frame.fill(
                &wave,
                if is_local {
                    Color::from_rgba(0.388, 0.400, 0.945, 0.28)
                } else {
                    Color::from_rgba(0.063, 0.725, 0.506, 0.22)
                },
            );

            let dot = Path::circle(pt, if is_local { 10.0 } else { 8.0 });
            frame.fill(
                &dot,
                if is_local {
                    AURA_INDIGO
                } else {
                    ACCENT_EMERALD_SYNC
                },
            );
        }

        vec![frame.into_geometry()]
    }
}

fn screen_to_world_msg(pos: Point, bounds: Rectangle) -> EchoUiMessage {
    let center_x = bounds.width * 0.5;
    let center_y = bounds.height * 0.5;
    let scale = (bounds.width.min(bounds.height) * 0.42) / 6.0;
    let world_x = ((pos.x - center_x) / scale).clamp(-7.5, 7.5);
    let world_z = ((pos.y - center_y) / scale).clamp(-7.5, 7.5);
    EchoUiMessage::MoveSpatialAvatarTo {
        x: world_x,
        z: world_z,
    }
}
