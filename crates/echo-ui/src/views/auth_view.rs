//! Sleek Floating-Island Login & Registration view (with server URL configuration and profile photo picker).

use std::sync::OnceLock;

use iced::widget::{
    column, container, horizontal_rule, image as iced_image, row, scrollable, text, text_input,
    Space,
};
use crate::tactile_button::button;
use iced::{Alignment, Color, Element, Length};

use crate::icons::Icon;
use crate::message::EchoUiMessage;
use crate::state::{AuthTab, EchoUiState};
use crate::theme::{
    avatar_circle_style, danger_pill_button_style, dark_scrollable_style, floating_input_style,
    ghost_text_button_style, modal_card_style, obsidian_backdrop_style, primary_pill_button_style,
    resonance_card_style, subtle_pill_button_style, subtle_rule_style, ACCENT_CRIMSON,
    ACCENT_EMERALD_SYNC, ACCENT_RESONANCE_CYAN, INDIGO_400, TEXT_MUTED, TEXT_PRIMARY,
    TEXT_ZINC_500,
};

fn echo_brand_icon_handle() -> iced_image::Handle {
    static HANDLE: OnceLock<iced_image::Handle> = OnceLock::new();
    HANDLE
        .get_or_init(|| iced_image::Handle::from_bytes(crate::APP_ICON_PNG))
        .clone()
}

const AUTH_AVATAR_COLORS: [&str; 6] = [
    "#6366F1", "#38BDF8", "#10B981", "#F59E0B", "#EC4899", "#A855F7",
];

/// Renders the full-window Floating-Island Login / Registration screen when no session is active.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn render_auth_screen(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let metrics = state.responsive();
    let is_login = state.auth_tab == AuthTab::Login;

    let brand_header = column![
        row![
            iced_image(echo_brand_icon_handle())
                .width(Length::Fixed(48.0))
                .height(Length::Fixed(48.0)),
            Space::with_width(12),
            column![
                text("Echo Chat").size(22).color(TEXT_PRIMARY),
                text("Mensajería cifrada, llamadas P2P 2D/3D y servidor propio en Rust")
                    .size(12)
                    .color(TEXT_MUTED),
            ]
            .spacing(2),
        ]
        .align_y(Alignment::Center),
    ]
    .spacing(6);

    let tab_switcher = row![
        button(
            container(text("Iniciar Sesión").size(13))
                .width(Length::Fill)
                .align_x(Alignment::Center)
        )
        .padding([9, 14])
        .width(Length::FillPortion(1))
        .style(subtle_pill_button_style(is_login))
        .on_press(EchoUiMessage::SwitchAuthTab(AuthTab::Login)),
        button(
            container(text("Crear Cuenta").size(13))
                .width(Length::Fill)
                .align_x(Alignment::Center)
        )
        .padding([9, 14])
        .width(Length::FillPortion(1))
        .style(subtle_pill_button_style(!is_login))
        .on_press(EchoUiMessage::SwitchAuthTab(AuthTab::Register)),
    ]
    .spacing(8)
    .width(Length::Fill);

    let server_badge = container(
        row![
            Icon::Shield.view(13.0, ACCENT_EMERALD_SYNC),
            Space::with_width(8),
            text("Servidor oficial conectado: https://echo.codeddy.xyz")
                .size(11)
                .color(TEXT_MUTED),
        ]
        .align_y(Alignment::Center),
    )
    .padding([7, 12])
    .width(Length::Fill)
    .clip(true)
    .style(resonance_card_style);

    let form_body: Element<'_, EchoUiMessage> = if let Some(ref challenge) = state.auth_challenge {
        let elapsed = challenge.created_at.elapsed().as_secs();
        let rem_secs = challenge.expires_in_secs.saturating_sub(elapsed);
        let title_txt = if challenge.purpose == "register" {
            "Verifica tu correo electrónico"
        } else {
            "Confirma tu inicio de sesión"
        };
        let helper_txt = if challenge.purpose == "register" {
            format!(
                "Hemos enviado un código de 6 dígitos a {} para validar tu cuenta.",
                challenge.email_masked
            )
        } else {
            format!(
                "Hemos enviado un código de confirmación de 6 dígitos a {} para proteger tu acceso.",
                challenge.email_masked
            )
        };
        let countdown_txt = if rem_secs > 0 {
            format!("Caduca en {}", EchoUiState::format_countdown(rem_secs))
        } else {
            "Código caducado · Pulsa Reenviar código".to_owned()
        };

        column![
            container(
                column![
                    row![
                        Icon::Mail.view(18.0, ACCENT_RESONANCE_CYAN),
                        Space::with_width(8),
                        text(title_txt).size(15).color(TEXT_PRIMARY),
                    ]
                    .align_y(Alignment::Center),
                    text(helper_txt).size(12).color(TEXT_MUTED),
                    row![
                        Icon::Clock.view(
                            12.0,
                            if rem_secs > 60 {
                                ACCENT_EMERALD_SYNC
                            } else {
                                ACCENT_CRIMSON
                            }
                        ),
                        Space::with_width(5),
                        text(countdown_txt).size(11).color(if rem_secs > 60 {
                            ACCENT_EMERALD_SYNC
                        } else {
                            ACCENT_CRIMSON
                        }),
                    ]
                    .align_y(Alignment::Center),
                ]
                .spacing(6),
            )
            .padding(12)
            .width(Length::Fill)
            .clip(true)
            .style(resonance_card_style),
            text("Código de verificación (6 dígitos)")
                .size(12)
                .color(TEXT_MUTED),
            text_input("Ej. 482910", &state.auth_verify_code_input)
                .on_input(EchoUiMessage::AuthVerifyCodeInputChanged)
                .on_submit(EchoUiMessage::SubmitAuthVerifyCode)
                .padding([12, 14])
                .size(18)
                .style(floating_input_style),
            button(
                container(
                    text(if state.auth_busy {
                        "Verificando..."
                    } else {
                        "Verificar y Entrar"
                    })
                    .size(14)
                    .color(Color::WHITE)
                )
                .width(Length::Fill)
                .align_x(Alignment::Center)
            )
            .padding([11, 16])
            .width(Length::Fill)
            .style(primary_pill_button_style)
            .on_press(EchoUiMessage::SubmitAuthVerifyCode),
            row![
                button(text("Reenviar código").size(12))
                    .padding([8, 12])
                    .style(subtle_pill_button_style(false))
                    .on_press(EchoUiMessage::ResendAuthVerifyCode),
                Space::with_width(Length::Fill),
                button(text("Volver").size(12))
                    .padding([8, 12])
                    .style(ghost_text_button_style)
                    .on_press(EchoUiMessage::CancelAuthVerification),
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(10)
        .into()
    } else if is_login {
        let eye_toggle_btn = button(
            container(if state.auth_show_password {
                Icon::EyeOff.view(16.0, INDIGO_400)
            } else {
                Icon::Eye.view(16.0, TEXT_MUTED)
            })
            .width(Length::Fixed(42.0))
            .height(Length::Fixed(42.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        )
        .padding(0)
        .style(subtle_pill_button_style(state.auth_show_password))
        .on_press(EchoUiMessage::ToggleAuthShowPassword);

        column![
            text("Correo electrónico o @usuario").size(12).color(TEXT_MUTED),
            text_input("tu@gmail.com", &state.auth_email_input)
                .on_input(EchoUiMessage::AuthEmailChanged)
                .padding([12, 14])
                .size(14)
                .style(floating_input_style),
            text("Contraseña").size(12).color(TEXT_MUTED),
            row![
                text_input("Tu contraseña...", &state.auth_password_input)
                    .on_input(EchoUiMessage::AuthPasswordChanged)
                    .on_submit(EchoUiMessage::SubmitLogin)
                    .secure(!state.auth_show_password)
                    .padding([12, 14])
                    .size(14)
                    .width(Length::Fill)
                    .style(floating_input_style),
                eye_toggle_btn,
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            Space::with_height(4),
            button(
                container(
                    text(if state.auth_busy {
                        "Enviando código..."
                    } else {
                        "Iniciar Sesión"
                    })
                    .size(14)
                    .color(Color::WHITE)
                )
                .width(Length::Fill)
                .align_x(Alignment::Center)
            )
            .padding([11, 16])
            .width(Length::Fill)
            .style(primary_pill_button_style)
            .on_press(EchoUiMessage::SubmitLogin),
            text("Te enviaremos un código de confirmación de 6 dígitos (10 min) a tu correo vinculado.")
                .size(11)
                .color(TEXT_ZINC_500),
        ]
        .spacing(9)
        .into()
    } else {
        let preview_avatar: Element<'_, EchoUiMessage> =
            if let Some(ref handle) = state.auth_avatar_preview_handle {
                container(
                    iced_image(handle.clone())
                        .width(Length::Fixed(58.0))
                        .height(Length::Fixed(58.0)),
                )
                .width(Length::Fixed(58.0))
                .height(Length::Fixed(58.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .into()
            } else {
                let initials: String = state
                    .auth_name_input
                    .split_whitespace()
                    .filter_map(|w| w.chars().next())
                    .take(2)
                    .collect::<String>()
                    .to_uppercase();
                let show = if initials.is_empty() {
                    "EC".to_owned()
                } else {
                    initials
                };
                container(text(show).size(18).color(Color::WHITE))
                    .width(Length::Fixed(58.0))
                    .height(Length::Fixed(58.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .clip(true)
                    .style(avatar_circle_style(Some(&state.auth_color_input)))
                    .into()
            };

        let mut swatches = row![].spacing(6).align_y(Alignment::Center);
        for hex in AUTH_AVATAR_COLORS {
            let is_sel = state.auth_color_input.eq_ignore_ascii_case(hex);
            swatches = swatches.push(
                button(
                    container(if is_sel {
                        Icon::Check.view(11.0, Color::WHITE)
                    } else {
                        Space::with_width(11).into()
                    })
                    .width(Length::Fixed(22.0))
                    .height(Length::Fixed(22.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .clip(true)
                    .style(avatar_circle_style(Some(hex))),
                )
                .padding(0)
                .style(ghost_text_button_style)
                .on_press(EchoUiMessage::AuthColorSelected(hex.to_owned())),
            );
        }

        let avatar_picker_card = container(
            row![
                preview_avatar,
                Space::with_width(12),
                column![
                    row![
                        button(
                            row![
                                Icon::Image.view(13.0, ACCENT_RESONANCE_CYAN),
                                Space::with_width(6),
                                text(if state.auth_avatar_file.is_some() {
                                    "Cambiar foto de perfil"
                                } else {
                                    "Subir foto de perfil"
                                })
                                .size(12),
                            ]
                            .align_y(Alignment::Center)
                        )
                        .padding([6, 11])
                        .style(subtle_pill_button_style(false))
                        .on_press(EchoUiMessage::PickAuthAvatarFile),
                        if state.auth_avatar_file.is_some() {
                            Element::from(
                                button(Icon::Close.view(12.0, ACCENT_CRIMSON))
                                    .padding([6, 8])
                                    .style(danger_pill_button_style)
                                    .on_press(EchoUiMessage::ClearAuthAvatarFile),
                            )
                        } else {
                            Space::with_width(0).into()
                        },
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                    swatches,
                ]
                .spacing(6),
            ]
            .align_y(Alignment::Center),
        )
        .padding(10)
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style);

        let reg_eye_btn = button(
            container(if state.auth_show_password {
                Icon::EyeOff.view(16.0, INDIGO_400)
            } else {
                Icon::Eye.view(16.0, TEXT_MUTED)
            })
            .width(Length::Fixed(42.0))
            .height(Length::Fixed(42.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        )
        .padding(0)
        .style(subtle_pill_button_style(state.auth_show_password))
        .on_press(EchoUiMessage::ToggleAuthShowPassword);

        column![
            avatar_picker_card,
            text("Nombre visible").size(12).color(TEXT_MUTED),
            text_input("Ej. Eddyson", &state.auth_name_input)
                .on_input(EchoUiMessage::AuthNameChanged)
                .padding([11, 14])
                .size(14)
                .style(floating_input_style),
            text("Identificador único (@usuario)").size(12).color(TEXT_MUTED),
            text_input("Ej. eddyson_dev (minúsculas, números, _)", &state.auth_handle_input)
                .on_input(EchoUiMessage::AuthHandleChanged)
                .padding([11, 14])
                .size(14)
                .style(floating_input_style),
            text("Correo electrónico (Gmail, Outlook, Hotmail, Proton, iCloud, Yahoo...)")
                .size(12)
                .color(TEXT_MUTED),
            text_input("tu@gmail.com", &state.auth_email_input)
                .on_input(EchoUiMessage::AuthEmailChanged)
                .padding([11, 14])
                .size(14)
                .style(floating_input_style),
            text("Contraseña (mínimo 8 caracteres)").size(12).color(TEXT_MUTED),
            row![
                text_input("Contraseña segura...", &state.auth_password_input)
                    .on_input(EchoUiMessage::AuthPasswordChanged)
                    .secure(!state.auth_show_password)
                    .padding([11, 14])
                    .size(14)
                    .width(Length::Fill)
                    .style(floating_input_style),
                reg_eye_btn,
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            text("Confirmar contraseña").size(12).color(TEXT_MUTED),
            text_input("Repite tu contraseña...", &state.auth_password_confirm_input)
                .on_input(EchoUiMessage::AuthPasswordConfirmChanged)
                .on_submit(EchoUiMessage::SubmitRegister)
                .secure(!state.auth_show_password)
                .padding([11, 14])
                .size(14)
                .style(floating_input_style),
            text("Descripción / Biografía (opcional)").size(12).color(TEXT_MUTED),
            text_input("Algo sobre ti...", &state.auth_bio_input)
                .on_input(EchoUiMessage::AuthBioChanged)
                .on_submit(EchoUiMessage::SubmitRegister)
                .padding([11, 14])
                .size(14)
                .style(floating_input_style),
            Space::with_height(4),
            button(
                container(
                    text(if state.auth_busy {
                        "Creando cuenta..."
                    } else {
                        "Crear Cuenta y Entrar"
                    })
                    .size(14)
                    .color(Color::WHITE)
                )
                .width(Length::Fill)
                .align_x(Alignment::Center)
            )
            .padding([11, 16])
            .width(Length::Fill)
            .style(primary_pill_button_style)
            .on_press(EchoUiMessage::SubmitRegister),
        ]
        .spacing(7)
        .into()
    };

    let mut card_col = column![
        brand_header,
        horizontal_rule(1).style(subtle_rule_style),
        server_badge,
    ]
    .spacing(12);

    if state.auth_challenge.is_none() {
        card_col = card_col.push(tab_switcher);
    }

    if let Some(ref err) = state.auth_error {
        card_col = card_col.push(
            container(
                row![
                    Icon::Close.view(14.0, ACCENT_CRIMSON),
                    Space::with_width(8),
                    text(err).size(12).color(ACCENT_CRIMSON),
                ]
                .align_y(Alignment::Center),
            )
            .padding([8, 12])
            .width(Length::Fill)
            .clip(true)
            .style(resonance_card_style),
        );
    }

    if state.auth_validating_saved_session {
        card_col = card_col.push(
            container(
                row![
                    Icon::Check.view(14.0, ACCENT_EMERALD_SYNC),
                    Space::with_width(8),
                    text("Verificando sesión guardada con el servidor...")
                        .size(12)
                        .color(INDIGO_400),
                ]
                .align_y(Alignment::Center),
            )
            .padding([10, 12])
            .width(Length::Fill)
            .clip(true)
            .style(resonance_card_style),
        );
    }

    card_col = card_col.push(form_body);

    let card = container(
        scrollable(card_col.padding(24))
            .height(Length::Shrink)
            .style(dark_scrollable_style),
    )
    .width(Length::Fixed(metrics.modal_width(470.0)))
    .max_height((metrics.window_height - 32.0).max(400.0))
    .clip(true)
    .style(modal_card_style);

    container(card)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(obsidian_backdrop_style)
        .into()
}
