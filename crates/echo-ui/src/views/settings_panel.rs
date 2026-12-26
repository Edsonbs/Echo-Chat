//! Dedicated, categorized **Application Settings** workspace (`Ajustes` / `Settings`).
//!
//! Organized into 4 clean, distraction-free categories:
//! 1. **Audio & Devices** — Duplicated live Call Audio device selectors (microphone with exact
//!    native kHz/bit-depth/kbps readout + output headphones/speakers with native quality readout),
//!    plus the moved Voice & Microphone controls (volume, intelligent RNNoise noise suppression,
//!    auto/manual input sensitivity & live animated waveform meter).
//! 2. **Sounds & Notifications** — Moved from Profile: app sounds mute, native Windows desktop
//!    notifications toggle, and all 6 customizable sound event slots with instant preview.
//! 3. **Accessibility & Scale** — Smooth global UI & text scale (`85%`–`145%`) with presets,
//!    slider, and live readability preview card.
//! 4. **Language** — Instant Spanish (`Español`) / English (`English`) switching across the app.

use echo_media::audio::AppSoundKind;
use iced::widget::canvas::{self, Canvas};
use iced::widget::{
    column, container, horizontal_rule, row, scrollable, slider, text, Space,
};
use iced::{Alignment, Color, Element, Length, Padding, Point, Rectangle, Size};

use crate::i18n::AppLanguage;
use crate::icons::Icon;
use crate::message::EchoUiMessage;
use crate::state::{EchoUiState, SettingsCategory};
use crate::tactile_button::button;
use crate::theme::{
    active_resonance_badge_style, call_dock_group_style, call_dropdown_option_style,
    danger_pill_button_style, dark_scrollable_style, emerald_pill_button_style,
    floating_island_style, icon_circle_button_style, resonance_card_style,
    subtle_pill_button_style, subtle_rule_style, ACCENT_CRIMSON, ACCENT_EMERALD_SYNC,
    ACCENT_HARMONIC_AMBER, ACCENT_RESONANCE_CYAN, INDIGO_400, TEXT_MUTED, TEXT_PRIMARY,
    TEXT_ZINC_500,
};
use crate::updater::CURRENT_VERSION;

fn format_khz(sr: u32) -> String {
    if sr % 1000 == 0 {
        format!("{} kHz", sr / 1000)
    } else {
        #[allow(clippy::cast_precision_loss)]
        let khz = sr as f32 / 1000.0;
        format!("{khz:.1} kHz")
    }
}

fn sound_kind_label(lang: AppLanguage, kind: AppSoundKind) -> &'static str {
    match (lang, kind) {
        (AppLanguage::Es, AppSoundKind::IncomingCall) => "Llamada entrante",
        (AppLanguage::En, AppSoundKind::IncomingCall) => "Incoming call",
        (AppLanguage::Es, AppSoundKind::Notification) => "Notificaciones",
        (AppLanguage::En, AppSoundKind::Notification) => "Notifications",
        (AppLanguage::Es, AppSoundKind::CallJoin) => "Usuario se une a llamada",
        (AppLanguage::En, AppSoundKind::CallJoin) => "User joins call",
        (AppLanguage::Es, AppSoundKind::CallLeave) => "Usuario sale o es expulsado",
        (AppLanguage::En, AppSoundKind::CallLeave) => "User leaves or is kicked",
        (AppLanguage::Es, AppSoundKind::MuteToggle) => "Silenciarse / ser silenciado",
        (AppLanguage::En, AppSoundKind::MuteToggle) => "Mute / unmute microphone",
        (AppLanguage::Es, AppSoundKind::DeafenToggle) => "Ensordecerse / ser ensordecido",
        (AppLanguage::En, AppSoundKind::DeafenToggle) => "Deafen / undeafen audio",
    }
}

/// Renders the categorized Application Settings floating island.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn render_settings_view(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let compact = state.responsive().overlay_sidebar;
    let active_cat = state.active_settings_category;

    let sidebar_toggle = button(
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

    let header_badge = container(Icon::Settings.view(19.0, INDIGO_400))
        .width(Length::Fixed(38.0))
        .height(Length::Fixed(38.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .clip(true)
        .style(call_dock_group_style);

    let lang_badge = container(
        row![
            Icon::Globe.view(12.0, ACCENT_RESONANCE_CYAN),
            Space::with_width(5),
            text(state.language.code())
                .size(11)
                .color(ACCENT_RESONANCE_CYAN),
        ]
        .align_y(Alignment::Center),
    )
    .padding([5, 10])
    .clip(true)
    .style(active_resonance_badge_style);

    let version_badge = container(
        text(format!("v{CURRENT_VERSION}"))
            .size(11)
            .color(TEXT_MUTED),
    )
    .padding([5, 10])
    .clip(true)
    .style(call_dock_group_style);

    let header = row![
        sidebar_toggle,
        Space::with_width(10),
        header_badge,
        Space::with_width(10),
        column![
            text(state.tr("Ajustes de la aplicación", "Application Settings"))
                .size(18)
                .color(TEXT_PRIMARY),
            text(state.tr(
                "Audio y dispositivos, notificaciones, accesibilidad e idioma",
                "Audio & devices, notifications, accessibility, and language"
            ))
            .size(12)
            .color(TEXT_MUTED),
        ]
        .spacing(2),
        Space::with_width(Length::Fill),
        lang_badge,
        Space::with_width(6),
        version_badge,
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let categories: [(SettingsCategory, Icon, Color, &str, &str); 5] = [
        (
            SettingsCategory::Audio,
            Icon::Headphones,
            ACCENT_EMERALD_SYNC,
            state.tr("Audio y Dispositivos", "Audio & Devices"),
            state.tr(
                "Micrófono, salida, kbps y supresión",
                "Mic, output, kbps & noise filter",
            ),
        ),
        (
            SettingsCategory::Notifications,
            Icon::Bell,
            INDIGO_400,
            state.tr("Sonidos y Notificaciones", "Sounds & Notifications"),
            state.tr(
                "Avisos de Windows y tonos propios",
                "Desktop alerts & custom sounds",
            ),
        ),
        (
            SettingsCategory::Backups,
            Icon::Shield,
            ACCENT_RESONANCE_CYAN,
            state.tr("Copias y Almacenamiento", "Backups & Storage"),
            state.tr(
                "Historial local cifrado (.echobackup)",
                "Local vault & encrypted backups",
            ),
        ),
        (
            SettingsCategory::Accessibility,
            Icon::Maximize,
            ACCENT_RESONANCE_CYAN,
            state.tr("Accesibilidad y Tamaño", "Accessibility & Scale"),
            state.tr(
                "Tamaño del texto e interfaz",
                "Text & interface zoom level",
            ),
        ),
        (
            SettingsCategory::Language,
            Icon::Globe,
            ACCENT_HARMONIC_AMBER,
            state.tr("Idioma", "Language"),
            state.tr("Español / English", "English / Español"),
        ),
    ];

    let active_content: Element<'_, EchoUiMessage> = match active_cat {
        SettingsCategory::Audio => render_audio_category(state, compact),
        SettingsCategory::Notifications => render_notifications_category(state),
        SettingsCategory::Backups => render_backups_category(state),
        SettingsCategory::Accessibility => render_accessibility_category(state),
        SettingsCategory::Language => render_language_category(state),
    };

    let scrollable_content = scrollable(
        container(active_content)
            .padding(Padding {
                top: 2.0,
                right: 14.0,
                bottom: 18.0,
                left: 2.0,
            })
            .width(Length::Fill),
    )
    .height(Length::Fill)
    .style(dark_scrollable_style);

    let workspace_body: Element<'_, EchoUiMessage> = if compact {
        let mut pill_strip = row![].spacing(6).align_y(Alignment::Center);
        for (cat, icon, accent, title, _) in categories {
            let is_sel = active_cat == cat;
            pill_strip = pill_strip.push(
                button(
                    row![
                        icon.view(13.0, if is_sel { accent } else { TEXT_MUTED }),
                        Space::with_width(6),
                        text(title)
                            .size(12)
                            .color(if is_sel { TEXT_PRIMARY } else { TEXT_MUTED }),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([8, 12])
                .style(call_dropdown_option_style(is_sel, accent))
                .on_press(EchoUiMessage::SelectSettingsCategory(cat)),
            );
        }
        column![pill_strip.wrap(), scrollable_content]
            .spacing(12)
            .height(Length::Fill)
            .into()
    } else {
        let mut rail_col = column![
            text(state.tr("CATEGORÍAS", "CATEGORIES"))
                .size(10)
                .color(TEXT_ZINC_500),
            Space::with_height(4),
        ]
        .spacing(6)
        .width(Length::Fixed(242.0));

        for (cat, icon, accent, title, subtitle) in categories {
            let is_sel = active_cat == cat;
            let icon_box = container(icon.view(16.0, if is_sel { accent } else { TEXT_MUTED }))
                .width(Length::Fixed(34.0))
                .height(Length::Fixed(34.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .clip(true)
                .style(call_dock_group_style);

            let tab_card = button(
                row![
                    icon_box,
                    Space::with_width(10),
                    column![
                        text(title)
                            .size(13)
                            .color(if is_sel { TEXT_PRIMARY } else { TEXT_MUTED }),
                        text(subtitle).size(10).color(TEXT_ZINC_500),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                ]
                .align_y(Alignment::Center)
                .width(Length::Fill),
            )
            .padding([10, 11])
            .width(Length::Fill)
            .style(call_dropdown_option_style(is_sel, accent))
            .on_press(EchoUiMessage::SelectSettingsCategory(cat));

            rail_col = rail_col.push(tab_card);
        }

        // Quick summary footer pill in the left rail
        let scale_pct = (state.ui_scale_factor * 100.0).round() as i32;
        rail_col = rail_col.push(Space::with_height(Length::Fill)).push(
            container(
                column![
                    row![
                        Icon::Shield.view(12.0, ACCENT_EMERALD_SYNC),
                        Space::with_width(6),
                        text(state.tr("Guardado automático", "Auto-saved"))
                            .size(11)
                            .color(ACCENT_EMERALD_SYNC),
                    ]
                    .align_y(Alignment::Center),
                    text(if state.language == AppLanguage::Es {
                        format!("Escala: {scale_pct}% · Idioma: Español")
                    } else {
                        format!("Scale: {scale_pct}% · Language: English")
                    })
                    .size(10)
                    .color(TEXT_ZINC_500),
                ]
                .spacing(4),
            )
            .padding([10, 12])
            .width(Length::Fill)
            .clip(true)
            .style(call_dock_group_style),
        );

        row![
            container(rail_col)
                .padding([12, 10])
                .height(Length::Fill)
                .clip(true)
                .style(resonance_card_style),
            Space::with_width(14),
            container(scrollable_content)
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .height(Length::Fill)
        .width(Length::Fill)
        .into()
    };

    let pad = if compact { 14 } else { 20 };

    container(
        column![
            header,
            horizontal_rule(1).style(subtle_rule_style),
            workspace_body,
        ]
        .spacing(14)
        .height(Length::Fill),
    )
    .padding(pad)
    .width(Length::Fill)
    .height(Length::Fill)
    .clip(true)
    .style(floating_island_style)
    .into()
}

#[allow(clippy::too_many_lines)]
fn render_audio_category(state: &EchoUiState, compact: bool) -> Element<'_, EchoUiMessage> {
    let (in_sr, in_bits) = state.active_input_audio_fmt;
    let in_kbps = (u64::from(in_sr) * u64::from(in_bits)) / 1024;
    let (out_sr, out_bits) = state.active_output_audio_fmt;

    // ---------------- CARD 1: HARDWARE AUDIO DEVICES (DUPLICATED FROM CALL AUDIO PANEL) ----------------
    let devices_header = row![
        Icon::Headphones.view(16.0, ACCENT_EMERALD_SYNC),
        Space::with_width(8),
        column![
            text(state.tr("Dispositivos de audio", "Audio devices"))
                .size(15)
                .color(TEXT_PRIMARY),
            text(state.tr(
                "Sincronizado en tiempo real con el panel de Audio en llamada",
                "Synced live with the in-call Audio dock"
            ))
            .size(11)
            .color(TEXT_MUTED),
        ]
        .spacing(2),
        Space::with_width(Length::Fill),
        button(
            row![
                Icon::Refresh.view(12.0, ACCENT_RESONANCE_CYAN),
                Space::with_width(6),
                text(state.tr("Actualizar", "Refresh"))
                    .size(11)
                    .color(TEXT_PRIMARY),
            ]
            .align_y(Alignment::Center),
        )
        .padding([6, 12])
        .style(subtle_pill_button_style(false))
        .on_press(EchoUiMessage::RefreshMicrophones),
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill);

    // Microphone column
    let active_mic_name = state
        .selected_microphone
        .as_deref()
        .unwrap_or_else(|| state.tr("Predeterminado del sistema", "System default"));

    let mut mic_list = column![
        row![
            Icon::Mic.view(14.0, ACCENT_EMERALD_SYNC),
            Space::with_width(6),
            text(state.tr("Micrófono de entrada", "Input Microphone"))
                .size(13)
                .color(TEXT_PRIMARY),
            Space::with_width(Length::Fill),
            container(
                text(format!("{in_kbps} kbps"))
                    .size(10)
                    .color(ACCENT_EMERALD_SYNC),
            )
            .padding([3, 8])
            .clip(true)
            .style(active_resonance_badge_style),
        ]
        .align_y(Alignment::Center),
        text(if state.language == AppLanguage::Es {
            format!(
                "Activo: {active_mic_name} · {} · {in_bits} bits sin compresión",
                format_khz(in_sr)
            )
        } else {
            format!(
                "Active: {active_mic_name} · {} · {in_bits}-bit uncompressed",
                format_khz(in_sr)
            )
        })
        .size(11)
        .color(TEXT_MUTED),
        Space::with_height(4),
        device_option_row(
            state.tr("Predeterminado del sistema", "System default"),
            Some(state.tr(
                "Sigue automáticamente a Windows",
                "Automatically follows Windows default",
            )),
            state.selected_microphone.is_none(),
            ACCENT_EMERALD_SYNC,
            EchoUiMessage::SelectMicrophone(None),
        ),
    ]
    .spacing(5)
    .width(Length::Fill);

    for mic in &state.available_microphones {
        let is_sel = state.selected_microphone.as_deref() == Some(mic.name.as_str());
        mic_list = mic_list.push(device_option_row(
            &mic.name,
            if mic.is_default {
                Some(state.tr("Predeterminado en Windows", "Windows default"))
            } else {
                None
            },
            is_sel,
            ACCENT_EMERALD_SYNC,
            EchoUiMessage::SelectMicrophone(Some(mic.name.clone())),
        ));
    }

    let mic_box = container(mic_list)
        .padding([12, 13])
        .width(Length::Fill)
        .clip(true)
        .style(call_dock_group_style);

    // Speaker / Output column
    let active_out_name = state
        .selected_audio_output
        .as_deref()
        .unwrap_or_else(|| state.tr("Predeterminado del sistema", "System default"));

    let mut out_list = column![
        row![
            Icon::Volume.view(14.0, INDIGO_400),
            Space::with_width(6),
            text(state.tr("Auriculares / Altavoces", "Output Device"))
                .size(13)
                .color(TEXT_PRIMARY),
            Space::with_width(Length::Fill),
            container(
                text(format!("{} · {}b", format_khz(out_sr), out_bits))
                    .size(10)
                    .color(INDIGO_400),
            )
            .padding([3, 8])
            .clip(true)
            .style(active_resonance_badge_style),
        ]
        .align_y(Alignment::Center),
        text(if state.language == AppLanguage::Es {
            format!(
                "Activo: {active_out_name} · Calidad nativa {} · {out_bits} bits",
                format_khz(out_sr)
            )
        } else {
            format!(
                "Active: {active_out_name} · Native quality {} · {out_bits}-bit",
                format_khz(out_sr)
            )
        })
        .size(11)
        .color(TEXT_MUTED),
        Space::with_height(4),
        device_option_row(
            state.tr("Predeterminado del sistema", "System default"),
            Some(state.tr(
                "Sigue automáticamente a Windows",
                "Automatically follows Windows default",
            )),
            state.selected_audio_output.is_none(),
            INDIGO_400,
            EchoUiMessage::SelectAudioOutput(None),
        ),
    ]
    .spacing(5)
    .width(Length::Fill);

    for dev in &state.available_audio_outputs {
        let is_sel = state.selected_audio_output.as_deref() == Some(dev.name.as_str());
        out_list = out_list.push(device_option_row(
            &dev.name,
            if dev.is_default {
                Some(state.tr("Predeterminado en Windows", "Windows default"))
            } else {
                None
            },
            is_sel,
            INDIGO_400,
            EchoUiMessage::SelectAudioOutput(Some(dev.name.clone())),
        ));
    }

    let out_box = container(out_list)
        .padding([12, 13])
        .width(Length::Fill)
        .clip(true)
        .style(call_dock_group_style);

    let devices_grid: Element<'_, EchoUiMessage> = if compact {
        column![mic_box, out_box].spacing(10).into()
    } else {
        row![mic_box, out_box].spacing(12).width(Length::Fill).into()
    };

    let devices_card = container(
        column![
            devices_header,
            horizontal_rule(1).style(subtle_rule_style),
            devices_grid,
        ]
        .spacing(12),
    )
    .padding(16)
    .width(Length::Fill)
    .clip(true)
    .style(resonance_card_style);

    // ---------------- CARD 2: VOICE & MICROPHONE (MOVED FROM MY PROFILE) ----------------
    let local_uid = state.local_user.id.clone();
    let mic_pct = state.mic_volume_pct;
    let ns_on = state.noise_suppression_enabled;
    let auto_on = state.input_sensitivity_auto;
    let thresh_db = state.input_sensitivity_db.clamp(-100.0, 0.0);
    let live_db = state.live_mic_db.clamp(-100.0, 0.0);
    let gate_open = state.live_mic_gate_open;

    let mic_volume_block = container(
        column![
            row![
                Icon::Mic.view(13.0, ACCENT_EMERALD_SYNC),
                Space::with_width(6),
                text(state.tr("Volumen de salida de mi micrófono", "Microphone gain"))
                    .size(13)
                    .color(TEXT_PRIMARY),
                Space::with_width(Length::Fill),
                text(format!("{mic_pct:.0}%"))
                    .size(12)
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
                text("0%").size(10).color(TEXT_ZINC_500),
                Space::with_width(Length::Fill),
                text("100%").size(10).color(TEXT_ZINC_500),
                Space::with_width(Length::Fill),
                text("200%").size(10).color(ACCENT_EMERALD_SYNC),
            ],
        ]
        .spacing(6),
    )
    .padding([10, 12])
    .width(Length::Fill)
    .clip(true)
    .style(call_dock_group_style);

    let ns_row = row![
        column![
            text(state.tr(
                "Supresión de ruido inteligente",
                "Intelligent noise suppression"
            ))
            .size(13)
            .color(TEXT_PRIMARY),
            text(state.tr(
                "Filtra teclado mecánico y ventiladores sin cortar tu voz (RNNoise)",
                "Filters mechanical keyboards and fans without clipping your voice (RNNoise)"
            ))
            .size(11)
            .color(TEXT_MUTED),
        ]
        .spacing(2)
        .width(Length::Fill),
        button(
            row![
                Icon::Shield.view(13.0, if ns_on { ACCENT_EMERALD_SYNC } else { TEXT_MUTED }),
                Space::with_width(6),
                text(if ns_on {
                    state.tr("Activada", "Enabled")
                } else {
                    state.tr("Desactivada", "Disabled")
                })
                .size(12)
                .color(if ns_on { ACCENT_EMERALD_SYNC } else { TEXT_MUTED }),
            ]
            .align_y(Alignment::Center),
        )
        .padding([7, 13])
        .style(move |theme, status| {
            if ns_on {
                emerald_pill_button_style(theme, status)
            } else {
                subtle_pill_button_style(false)(theme, status)
            }
        })
        .on_press(EchoUiMessage::ToggleNoiseSuppression),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let auto_row = row![
        column![
            text(state.tr(
                "Sensibilidad de entrada automática",
                "Automatic input sensitivity"
            ))
            .size(13)
            .color(TEXT_PRIMARY),
            text(if auto_on {
                state.tr(
                    "Ajuste automático inteligente. Mueve el deslizador para fijar un umbral manual.",
                    "Smart automatic threshold. Drag the slider to switch to a manual gate.",
                )
            } else {
                state.tr(
                    "Umbral manual activo: solo se transmite cuando la onda supera la marca blanca.",
                    "Manual gate active: voice transmits only when the live meter crosses the white mark.",
                )
            })
            .size(11)
            .color(TEXT_MUTED),
        ]
        .spacing(2)
        .width(Length::Fill),
        button(
            text(if auto_on {
                state.tr("Automático", "Automatic")
            } else {
                state.tr("Manual", "Manual")
            })
            .size(12)
            .color(if auto_on {
                ACCENT_RESONANCE_CYAN
            } else {
                ACCENT_HARMONIC_AMBER
            }),
        )
        .padding([7, 13])
        .style(subtle_pill_button_style(auto_on))
        .on_press(EchoUiMessage::ToggleInputSensitivityAuto),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let meter_canvas = Canvas::new(MicSensitivityMeterCanvas {
        level_db: live_db,
        threshold_db: thresh_db,
        auto_mode: auto_on,
        gate_open,
    })
    .width(Length::Fill)
    .height(Length::Fixed(18.0));

    let status_label = if gate_open {
        state.tr("Detectando voz", "Voice detected")
    } else if live_db > -95.0 {
        state.tr("Por debajo del umbral", "Below threshold")
    } else {
        state.tr(
            "Habla para probar tu micrófono",
            "Speak to test your microphone",
        )
    };

    let meter_header = row![
        Icon::Mic.view(
            13.0,
            if gate_open {
                ACCENT_EMERALD_SYNC
            } else {
                TEXT_MUTED
            },
        ),
        Space::with_width(6),
        text(status_label).size(12).color(if gate_open {
            ACCENT_EMERALD_SYNC
        } else {
            TEXT_MUTED
        }),
        Space::with_width(Length::Fill),
        text(if auto_on {
            if state.language == AppLanguage::Es {
                format!("Nivel: {live_db:.0} dB")
            } else {
                format!("Level: {live_db:.0} dB")
            }
        } else if state.language == AppLanguage::Es {
            format!("Umbral: {thresh_db:.0} dB  •  Nivel: {live_db:.0} dB")
        } else {
            format!("Threshold: {thresh_db:.0} dB  •  Level: {live_db:.0} dB")
        })
        .size(11)
        .color(ACCENT_RESONANCE_CYAN),
    ]
    .align_y(Alignment::Center);

    let sensitivity_slider =
        slider(-100.0..=0.0, thresh_db, EchoUiMessage::InputSensitivityDbChanged).step(1.0_f32);

    let scale_row = row![
        text(state.tr("-100 dB (más sensible)", "-100 dB (most sensitive)"))
            .size(10)
            .color(TEXT_ZINC_500),
        Space::with_width(Length::Fill),
        text("-50 dB").size(10).color(TEXT_ZINC_500),
        Space::with_width(Length::Fill),
        text(state.tr("0 dB (estricto)", "0 dB (strict)"))
            .size(10)
            .color(TEXT_ZINC_500),
    ];

    let voice_card = container(
        column![
            row![
                Icon::Sliders.view(15.0, ACCENT_RESONANCE_CYAN),
                Space::with_width(8),
                text(state.tr("Voz y micrófono", "Voice & microphone"))
                    .size(15)
                    .color(TEXT_PRIMARY),
            ]
            .align_y(Alignment::Center),
            horizontal_rule(1).style(subtle_rule_style),
            mic_volume_block,
            ns_row,
            horizontal_rule(1).style(subtle_rule_style),
            auto_row,
            meter_header,
            meter_canvas,
            sensitivity_slider,
            scale_row,
        ]
        .spacing(10),
    )
    .padding(16)
    .width(Length::Fill)
    .clip(true)
    .style(resonance_card_style);

    column![devices_card, voice_card]
        .spacing(14)
        .width(Length::Fill)
        .into()
}

#[allow(clippy::too_many_lines)]
fn render_notifications_category(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let app_sound_toggle = row![
        column![
            text(state.tr("Sonidos de la aplicación", "Application sounds"))
                .size(13)
                .color(TEXT_PRIMARY),
            text(state.tr(
                "Silencia timbres, avisos y eventos de llamada (no afecta a las voces)",
                "Mutes ringtones, chimes, and call events (does not affect voice audio)"
            ))
            .size(11)
            .color(TEXT_MUTED),
        ]
        .spacing(2)
        .width(Length::Fill),
        Space::with_width(10),
        button(
            row![
                if state.app_sounds_muted {
                    Icon::VolumeOff.view(13.0, ACCENT_CRIMSON)
                } else {
                    Icon::Volume.view(13.0, ACCENT_EMERALD_SYNC)
                },
                Space::with_width(6),
                text(if state.app_sounds_muted {
                    state.tr("Silenciados", "Muted")
                } else {
                    state.tr("Activados", "Enabled")
                })
                .size(12),
            ]
            .align_y(Alignment::Center),
        )
        .padding([7, 13])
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
            text(state.tr(
                "Notificaciones de Windows",
                "Windows desktop notifications"
            ))
            .size(13)
            .color(TEXT_PRIMARY),
            text(state.tr(
                "Muestra avisos nativos del escritorio con foto y botones para aceptar o rechazar llamadas",
                "Shows native desktop alerts with avatar and quick Accept / Decline call buttons"
            ))
            .size(11)
            .color(TEXT_MUTED),
        ]
        .spacing(2)
        .width(Length::Fill),
        Space::with_width(10),
        button(
            row![
                if state.windows_notifications_enabled {
                    Icon::Bell.view(13.0, ACCENT_EMERALD_SYNC)
                } else {
                    Icon::BellOff.view(13.0, ACCENT_HARMONIC_AMBER)
                },
                Space::with_width(6),
                text(if state.windows_notifications_enabled {
                    state.tr("Activadas", "Enabled")
                } else {
                    state.tr("Desactivadas", "Disabled")
                })
                .size(12),
            ]
            .align_y(Alignment::Center),
        )
        .padding([7, 13])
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

    let general_card = container(
        column![
            row![
                Icon::Bell.view(15.0, INDIGO_400),
                Space::with_width(8),
                text(state.tr("Avisos y sonidos generales", "Alerts & general sounds"))
                    .size(15)
                    .color(TEXT_PRIMARY),
            ]
            .align_y(Alignment::Center),
            horizontal_rule(1).style(subtle_rule_style),
            app_sound_toggle,
            horizontal_rule(1).style(subtle_rule_style),
            win_notif_toggle,
        ]
        .spacing(12),
    )
    .padding(16)
    .width(Length::Fill)
    .clip(true)
    .style(resonance_card_style);

    let mut slots_col = column![
        row![
            Icon::Volume.view(15.0, ACCENT_RESONANCE_CYAN),
            Space::with_width(8),
            column![
                text(state.tr("Sonidos personalizados", "Custom sounds"))
                    .size(15)
                    .color(TEXT_PRIMARY),
                text(state.tr(
                    "Compatible con WAV, MP3, OGG, FLAC y M4A",
                    "Supports WAV, MP3, OGG, FLAC, and M4A audio files"
                ))
                .size(11)
                .color(TEXT_MUTED),
            ]
            .spacing(2),
        ]
        .align_y(Alignment::Center),
        horizontal_rule(1).style(subtle_rule_style),
    ]
    .spacing(8)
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
            .unwrap_or_else(|| state.tr("Por defecto", "Default").to_owned());
        let is_custom = custom_path.is_some();

        let mut row_controls = row![
            column![
                text(sound_kind_label(state.language, kind))
                    .size(13)
                    .color(TEXT_PRIMARY),
                text(file_label).size(11).color(if is_custom {
                    ACCENT_EMERALD_SYNC
                } else {
                    TEXT_ZINC_500
                }),
            ]
            .spacing(2)
            .width(Length::Fill),
            button(
                container(Icon::Play.view(12.0, ACCENT_RESONANCE_CYAN))
                    .width(Length::Fixed(28.0))
                    .height(Length::Fixed(28.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .padding(0)
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::PreviewAppSound(kind)),
            button(text(state.tr("Elegir", "Choose")).size(11))
                .padding([6, 12])
                .style(subtle_pill_button_style(is_custom))
                .on_press(EchoUiMessage::PickCustomSoundFile(kind)),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        if is_custom {
            row_controls = row_controls.push(
                button(text(state.tr("Restaurar", "Reset")).size(11))
                    .padding([6, 11])
                    .style(danger_pill_button_style)
                    .on_press(EchoUiMessage::ResetCustomSound(kind)),
            );
        }

        slots_col = slots_col.push(
            container(row_controls)
                .padding([9, 12])
                .width(Length::Fill)
                .clip(true)
                .style(call_dock_group_style),
        );
    }

    if let Some((is_err, ref msg)) = state.sound_feedback {
        slots_col = slots_col.push(
            text(msg).size(12).color(if is_err {
                ACCENT_CRIMSON
            } else {
                ACCENT_EMERALD_SYNC
            }),
        );
    }

    let custom_card = container(slots_col)
        .padding(16)
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style);

    column![general_card, custom_card]
        .spacing(14)
        .width(Length::Fill)
        .into()
}

#[allow(clippy::too_many_lines)]
fn render_accessibility_category(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let scale = state.ui_scale_factor.clamp(0.85, 1.45);
    #[allow(clippy::cast_possible_truncation)]
    let scale_pct = (scale * 100.0).round() as i32;

    let presets: [(f32, &str, &str); 5] = [
        (0.85, "85%", state.tr("Compacto", "Compact")),
        (1.00, "100%", state.tr("Estándar", "Standard")),
        (1.15, "115%", state.tr("Grande", "Large")),
        (1.30, "130%", state.tr("Muy grande", "Extra Large")),
        (1.45, "145%", state.tr("Accesible", "Accessible")),
    ];

    let mut presets_row = row![].spacing(8).align_y(Alignment::Center);
    for (val, pct_lbl, name_lbl) in presets {
        let is_sel = (scale - val).abs() < 0.025;
        presets_row = presets_row.push(
            button(
                column![
                    text(pct_lbl)
                        .size(14)
                        .color(if is_sel {
                            ACCENT_RESONANCE_CYAN
                        } else {
                            TEXT_PRIMARY
                        }),
                    text(name_lbl).size(10).color(TEXT_MUTED),
                ]
                .spacing(2)
                .align_x(Alignment::Center),
            )
            .padding([9, 14])
            .style(call_dropdown_option_style(is_sel, ACCENT_RESONANCE_CYAN))
            .on_press(EchoUiMessage::SetUiScaleFactor(val)),
        );
    }

    let scale_card = container(
        column![
            row![
                Icon::Maximize.view(16.0, ACCENT_RESONANCE_CYAN),
                Space::with_width(8),
                column![
                    text(state.tr(
                        "Tamaño del texto y de la interfaz",
                        "Text & interface zoom"
                    ))
                    .size(15)
                    .color(TEXT_PRIMARY),
                    text(state.tr(
                        "Escala vectorialmente toda la aplicación (textos, botones, iconos y chat) manteniendo máxima nitidez",
                        "Vector-scales the entire application (text, buttons, icons, and chat) with razor-sharp clarity"
                    ))
                    .size(11)
                    .color(TEXT_MUTED),
                ]
                .spacing(2)
                .width(Length::Fill),
                container(
                    text(format!("{scale_pct}%"))
                        .size(13)
                        .color(ACCENT_RESONANCE_CYAN),
                )
                .padding([5, 11])
                .clip(true)
                .style(active_resonance_badge_style),
                Space::with_width(6),
                button(text(state.tr("Restablecer", "Reset")).size(11))
                    .padding([6, 12])
                    .style(subtle_pill_button_style(false))
                    .on_press(EchoUiMessage::SetUiScaleFactor(1.0)),
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill),
            horizontal_rule(1).style(subtle_rule_style),
            presets_row.wrap(),
            Space::with_height(4),
            slider(0.85..=1.45, scale, EchoUiMessage::SetUiScaleFactor).step(0.05_f32),
            row![
                text("85%").size(10).color(TEXT_ZINC_500),
                Space::with_width(Length::Fill),
                text(state.tr("100% (Recomendado)", "100% (Recommended)"))
                    .size(10)
                    .color(TEXT_MUTED),
                Space::with_width(Length::Fill),
                text("145%").size(10).color(ACCENT_RESONANCE_CYAN),
            ],
        ]
        .spacing(10),
    )
    .padding(16)
    .width(Length::Fill)
    .clip(true)
    .style(resonance_card_style);

    let preview_card = container(
        column![
            text(state.tr("VISTA PREVIA EN VIVO", "LIVE READABILITY PREVIEW"))
                .size(10)
                .color(INDIGO_400),
            container(
                column![
                    row![
                        text("Echo Chat").size(14).color(TEXT_PRIMARY),
                        Space::with_width(8),
                        text("21:42").size(11).color(TEXT_ZINC_500),
                    ]
                    .align_y(Alignment::Center),
                    text(state.tr(
                        "Así se verán los mensajes del chat, los nombres de tus contactos y los controles de llamada con la escala actual.",
                        "This is how chat messages, contact names, and call controls look at your current scale setting."
                    ))
                    .size(13)
                    .color(TEXT_MUTED),
                ]
                .spacing(5),
            )
            .padding([12, 14])
            .width(Length::Fill)
            .clip(true)
            .style(call_dock_group_style),
        ]
        .spacing(8),
    )
    .padding(16)
    .width(Length::Fill)
    .clip(true)
    .style(resonance_card_style);

    column![scale_card, preview_card]
        .spacing(14)
        .width(Length::Fill)
        .into()
}

fn render_language_category(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let is_es = state.language == AppLanguage::Es;

    let lang_card = |lang: AppLanguage,
                     badge: &'static str,
                     title: &'static str,
                     subtitle: &'static str,
                     selected: bool|
     -> Element<'_, EchoUiMessage> {
        button(
            row![
                container(
                    text(badge)
                        .size(14)
                        .color(if selected { Color::WHITE } else { TEXT_PRIMARY }),
                )
                .width(Length::Fixed(42.0))
                .height(Length::Fixed(42.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .clip(true)
                .style(move |t| {
                    if selected {
                        active_resonance_badge_style(t)
                    } else {
                        call_dock_group_style(t)
                    }
                }),
                Space::with_width(12),
                column![
                    text(title).size(15).color(TEXT_PRIMARY),
                    text(subtitle).size(11).color(TEXT_MUTED),
                ]
                .spacing(3)
                .width(Length::Fill),
                if selected {
                    container(Icon::Check.view(14.0, ACCENT_EMERALD_SYNC))
                        .padding([6, 8])
                        .clip(true)
                        .style(active_resonance_badge_style)
                } else {
                    container(Space::with_width(14))
                },
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .padding([14, 16])
        .width(Length::Fill)
        .style(call_dropdown_option_style(selected, ACCENT_RESONANCE_CYAN))
        .on_press(EchoUiMessage::SetAppLanguage(lang))
        .into()
    };

    container(
        column![
            row![
                Icon::Globe.view(16.0, ACCENT_HARMONIC_AMBER),
                Space::with_width(8),
                column![
                    text(state.tr("Idioma de la aplicación", "Application language"))
                        .size(15)
                        .color(TEXT_PRIMARY),
                    text(state.tr(
                        "El cambio se aplica al instante en toda la interfaz y se guarda automáticamente",
                        "Changes apply immediately across the entire interface and are saved automatically"
                    ))
                    .size(11)
                    .color(TEXT_MUTED),
                ]
                .spacing(2),
            ]
            .align_y(Alignment::Center),
            horizontal_rule(1).style(subtle_rule_style),
            lang_card(
                AppLanguage::Es,
                "ES",
                "Español",
                "Interfaz completa en español (chat, llamadas 3D, calendario y ajustes).",
                is_es,
            ),
            lang_card(
                AppLanguage::En,
                "EN",
                "English",
                "Full English interface (chat, 3D calls, calendar, and settings).",
                !is_es,
            ),
        ]
        .spacing(12),
    )
    .padding(16)
    .width(Length::Fill)
    .clip(true)
    .style(resonance_card_style)
    .into()
}

fn device_option_row<'a>(
    title: &str,
    subtitle: Option<&str>,
    selected: bool,
    accent: Color,
    msg: EchoUiMessage,
) -> Element<'a, EchoUiMessage> {
    let mut labels = column![
        text(title.to_owned())
            .size(12)
            .color(if selected { TEXT_PRIMARY } else { TEXT_MUTED }),
    ]
    .spacing(1)
    .width(Length::Fill);

    if let Some(sub) = subtitle {
        labels = labels.push(text(sub.to_owned()).size(10).color(TEXT_ZINC_500));
    }

    let check: Element<'a, EchoUiMessage> = if selected {
        Icon::Check.view(13.0, accent)
    } else {
        Space::with_width(13).into()
    };

    button(
        row![labels, Space::with_width(8), check]
            .align_y(Alignment::Center)
            .width(Length::Fill),
    )
    .padding([8, 10])
    .width(Length::Fill)
    .style(call_dropdown_option_style(selected, accent))
    .on_press(msg)
    .into()
}

/// Live microphone input sensitivity waveform bar showing:
/// - Below-threshold amber zone (left of threshold) and active emerald green zone (right)
/// - Real-time animated microphone waveform shadow extending from `-100 dB` to `0 dB`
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
                b.quadratic_curve_to(
                    Point::new(x + rw, y + rh),
                    Point::new(x + rw - rad, y + rh),
                );
                b.line_to(Point::new(x + rad, y + rh));
                b.quadratic_curve_to(Point::new(x, y + rh), Point::new(x, y + rh - rad));
                b.line_to(Point::new(x, y + rad));
                b.quadratic_curve_to(Point::new(x, y), Point::new(x + rad, y));
                b.close();
            })
        };

        frame.fill(
            &make_rounded(0.0, 0.0, w, h, r),
            Color::from_rgb(0.060, 0.064, 0.084),
        );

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

        let fill_w = (w * level_t).clamp(0.0, w);
        if fill_w > 1.5 {
            let shadow_col = if self.gate_open {
                Color::from_rgba(0.063, 0.725, 0.506, 0.78)
            } else {
                Color::from_rgba(0.961, 0.620, 0.043, 0.68)
            };
            frame.fill(
                &make_rounded(1.0, 1.0, (fill_w - 1.0).max(1.0), (h - 2.0).max(1.0), r),
                shadow_col,
            );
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

        if !self.auto_mode {
            let tx = (w * thresh_t).clamp(2.0, (w - 2.0).max(2.0));
            frame.fill(
                &canvas::Path::rectangle(Point::new(tx - 1.5, 0.0), Size::new(3.0, h)),
                Color::from_rgba(1.0, 1.0, 1.0, 0.92),
            );
        }

        frame.stroke(
            &make_rounded(0.5, 0.5, (w - 1.0).max(1.0), (h - 1.0).max(1.0), r),
            canvas::Stroke::default()
                .with_width(1.0)
                .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.16)),
        );

        vec![frame.into_geometry()]
    }
}

#[allow(clippy::too_many_lines)]
fn render_backups_category(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let stats = &state.vault_stats;
    let size_label = crate::state::format_file_size(stats.total_bytes);
    let vault_path_str = if stats.vault_dir.as_os_str().is_empty() {
        crate::session::app_data_dir().display().to_string()
    } else {
        stats.vault_dir.display().to_string()
    };

    let stat_tile = |label: String, value: String, accent: Color| -> Element<'_, EchoUiMessage> {
        container(
            column![
                text(label).size(11).color(TEXT_ZINC_500),
                text(value).size(18).color(accent),
            ]
            .spacing(4),
        )
        .padding([12, 14])
        .width(Length::FillPortion(1))
        .clip(true)
        .style(call_dock_group_style)
        .into()
    };

    let metrics_row = row![
        stat_tile(
            state
                .tr("Mensajes locales", "Local messages")
                .to_owned(),
            stats.total_messages.to_string(),
            TEXT_PRIMARY,
        ),
        stat_tile(
            state
                .tr("Fotos y notas de voz", "Media & voice notes")
                .to_owned(),
            stats.total_media_files.to_string(),
            ACCENT_RESONANCE_CYAN,
        ),
        stat_tile(
            state
                .tr("Espacio en tu PC", "Disk usage on PC")
                .to_owned(),
            size_label,
            ACCENT_EMERALD_SYNC,
        ),
    ]
    .spacing(10)
    .width(Length::Fill);

    let vault_info_card = container(
        column![
            row![
                Icon::FolderOpen.view(17.0, ACCENT_RESONANCE_CYAN),
                Space::with_width(8),
                column![
                    text(state.tr(
                        "Bóveda local de tu cuenta (Store-and-Forward)",
                        "Account Local Vault (Store-and-Forward)"
                    ))
                    .size(15)
                    .color(TEXT_PRIMARY),
                    text(state.tr(
                        "El servidor solo actúa como buzón temporal cifrado (máximo 30 días). En cuanto recibes tus mensajes, se guardan aquí y se borran del servidor.",
                        "The server only acts as an encrypted temporary relay (up to 30 days). Once delivered, messages stay safely here and are purged from the server."
                    ))
                    .size(11)
                    .color(TEXT_MUTED),
                ]
                .spacing(2)
                .width(Length::Fill),
            ]
            .align_y(Alignment::Center),
            Space::with_height(6),
            metrics_row,
            Space::with_height(6),
            container(
                row![
                    column![
                        text(state.tr("RUTA LOCAL DE TUS DATOS", "LOCAL DATA PATH"))
                            .size(10)
                            .color(TEXT_ZINC_500),
                        text(vault_path_str).size(12).color(TEXT_PRIMARY),
                    ]
                    .spacing(3)
                    .width(Length::Fill),
                    Space::with_width(10),
                    button(
                        row![
                            Icon::FolderOpen.view(13.0, ACCENT_RESONANCE_CYAN),
                            Space::with_width(6),
                            text(state.tr("Abrir carpeta", "Open folder")).size(12),
                        ]
                        .align_y(Alignment::Center)
                    )
                    .padding([8, 13])
                    .style(subtle_pill_button_style(false))
                    .on_press(EchoUiMessage::OpenLocalVaultFolder),
                ]
                .align_y(Alignment::Center),
            )
            .padding([10, 12])
            .width(Length::Fill)
            .clip(true)
            .style(call_dock_group_style),
        ]
        .spacing(8),
    )
    .padding(16)
    .width(Length::Fill)
    .clip(true)
    .style(resonance_card_style);

    let key_ready = state.account_backup_key_hex.is_some();
    let export_btn = {
        let b = button(
            row![
                Icon::Download.view(14.0, Color::WHITE),
                Space::with_width(7),
                text(if state.backup_busy {
                    state.tr("Procesando...", "Working...")
                } else {
                    state.tr("Exportar copia cifrada (.echobackup)", "Export encrypted backup (.echobackup)")
                })
                .size(13)
                .color(Color::WHITE),
            ]
            .align_y(Alignment::Center),
        )
        .padding([10, 16])
        .style(emerald_pill_button_style);
        if state.backup_busy || !key_ready {
            b
        } else {
            b.on_press(EchoUiMessage::ExportEncryptedBackupRequested)
        }
    };

    let import_btn = {
        let b = button(
            row![
                Icon::FolderOpen.view(14.0, ACCENT_RESONANCE_CYAN),
                Space::with_width(7),
                text(state.tr(
                    "Importar copia cifrada (.echobackup)",
                    "Import encrypted backup (.echobackup)"
                ))
                .size(13)
                .color(TEXT_PRIMARY),
            ]
            .align_y(Alignment::Center),
        )
        .padding([10, 16])
        .style(subtle_pill_button_style(false));
        if state.backup_busy || !key_ready {
            b
        } else {
            b.on_press(EchoUiMessage::ImportEncryptedBackupRequested)
        }
    };

    let mut backup_col = column![
        row![
            Icon::Shield.view(17.0, ACCENT_EMERALD_SYNC),
            Space::with_width(8),
            column![
                text(state.tr(
                    "Copia de seguridad cifrada vinculada a tu cuenta",
                    "Account-Bound Encrypted Backup"
                ))
                .size(15)
                .color(TEXT_PRIMARY),
                text(if state.language == AppLanguage::Es {
                    format!(
                        "Solo Echo Chat —y únicamente con la sesión de @{}— puede descifrar este archivo. Protegido contra cortes de luz y con fusión cronológica exacta sin duplicados.",
                        state.local_user.id_publico
                    )
                } else {
                    format!(
                        "Only Echo Chat —and exclusively while signed in as @{}— can decrypt this file. Power-loss safe with exact chronological merge and zero duplicates.",
                        state.local_user.id_publico
                    )
                })
                .size(11)
                .color(TEXT_MUTED),
            ]
            .spacing(2)
            .width(Length::Fill),
        ]
        .align_y(Alignment::Center),
        Space::with_height(6),
        row![export_btn, import_btn]
            .spacing(10)
            .align_y(Alignment::Center)
            .wrap(),
    ]
    .spacing(8);

    if let Some((is_err, ref msg)) = state.backup_feedback {
        let accent = if is_err {
            ACCENT_CRIMSON
        } else {
            ACCENT_EMERALD_SYNC
        };
        let icon = if is_err {
            Icon::AlertTriangle
        } else {
            Icon::Check
        };
        backup_col = backup_col.push(
            container(
                row![
                    icon.view(13.0, accent),
                    Space::with_width(7),
                    text(msg).size(12).color(accent),
                ]
                .align_y(Alignment::Center),
            )
            .padding([8, 12])
            .width(Length::Fill)
            .clip(true)
            .style(call_dock_group_style),
        );
    }

    let backup_card = container(backup_col)
        .padding(16)
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style);

    let failover_card = container(
        column![
            row![
                Icon::Refresh.view(16.0, INDIGO_400),
                Space::with_width(8),
                text(state.tr(
                    "Respaldo redundante en grupos y chats (con relevo automático)",
                    "Redundant Peer History Sync (Automatic Multi-Donor Failover)"
                ))
                .size(14)
                .color(TEXT_PRIMARY),
            ]
            .align_y(Alignment::Center),
            text(state.tr(
                "Si pierdes tu copia local, puedes hacer clic derecho en cualquier chat o grupo (o entrar en sus detalles) y pulsar \"Solicitar historial\". Quien esté conectado puede aceptar enviarte su copia cifrada de extremo a extremo. Si en un grupo aceptan varias personas y el primero se desconecta, el segundo continúa exactamente donde lo dejó sin repetir mensajes.",
                "If you lose your local backup, right-click any chat or group (or open Group Info) and choose \"Request history\". Online members can share their copy end-to-end encrypted. If multiple members accept and the active donor disconnects, the next volunteer resumes automatically without resending messages."
            ))
            .size(11)
            .color(TEXT_MUTED),
        ]
        .spacing(6),
    )
    .padding(16)
    .width(Length::Fill)
    .clip(true)
    .style(resonance_card_style);

    column![vault_info_card, backup_card, failover_card]
        .spacing(12)
        .width(Length::Fill)
        .into()
}
