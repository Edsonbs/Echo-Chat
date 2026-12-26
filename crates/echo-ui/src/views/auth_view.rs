//! Sleek Floating-Island Login & Registration view (with server URL configuration and profile photo picker).

use std::sync::OnceLock;

use iced::widget::{
    column, container, horizontal_rule, image as iced_image, row, scrollable, text, text_input,
    Space,
};
use crate::tactile_button::button;
use iced::{Alignment, Color, Element, Length};

use crate::i18n::AppLanguage;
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

    let is_es = state.language == AppLanguage::Es;

    let lang_switcher = container(
        row![
            Icon::Globe.view(13.0, ACCENT_RESONANCE_CYAN),
            Space::with_width(4),
            button(
                text("ES")
                    .size(11)
                    .color(if is_es { Color::WHITE } else { TEXT_MUTED }),
            )
            .padding([4, 9])
            .style(subtle_pill_button_style(is_es))
            .on_press(EchoUiMessage::SetAppLanguage(AppLanguage::Es)),
            button(
                text("EN")
                    .size(11)
                    .color(if !is_es { Color::WHITE } else { TEXT_MUTED }),
            )
            .padding([4, 9])
            .style(subtle_pill_button_style(!is_es))
            .on_press(EchoUiMessage::SetAppLanguage(AppLanguage::En)),
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .padding([4, 6])
    .clip(true)
    .style(resonance_card_style);

    let brand_header = column![
        row![
            iced_image(echo_brand_icon_handle())
                .width(Length::Fixed(48.0))
                .height(Length::Fixed(48.0)),
            Space::with_width(12),
            column![
                text("Echo Chat").size(22).color(TEXT_PRIMARY),
                text(state.tr(
                    "Mensajería cifrada, llamadas P2P 2D/3D y servidor propio en Rust",
                    "Encrypted messaging, P2P 2D/3D calls, and native Rust engine"
                ))
                .size(12)
                .color(TEXT_MUTED),
            ]
            .spacing(2)
            .width(Length::Fill),
            Space::with_width(8),
            lang_switcher,
        ]
        .align_y(Alignment::Center),
    ]
    .spacing(6);

    let tab_switcher = row![
        button(
            container(text(state.tr("Iniciar Sesión", "Sign In")).size(13))
                .width(Length::Fill)
                .align_x(Alignment::Center)
        )
        .padding([9, 14])
        .width(Length::FillPortion(1))
        .style(subtle_pill_button_style(is_login))
        .on_press(EchoUiMessage::SwitchAuthTab(AuthTab::Login)),
        button(
            container(text(state.tr("Crear Cuenta", "Create Account")).size(13))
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
            text(state.tr(
                "Servidor oficial conectado: https://echo.codeddy.xyz",
                "Official server connected: https://echo.codeddy.xyz"
            ))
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
            state.tr("Verifica tu correo electrónico", "Verify your email address")
        } else {
            state.tr("Confirma tu inicio de sesión", "Confirm your sign-in")
        };
        let helper_txt = if challenge.purpose == "register" {
            if is_es {
                format!(
                    "Hemos enviado un código de 6 dígitos a {} para validar tu cuenta.",
                    challenge.email_masked
                )
            } else {
                format!(
                    "We sent a 6-digit code to {} to verify your account.",
                    challenge.email_masked
                )
            }
        } else if is_es {
            format!(
                "Hemos enviado un código de confirmación de 6 dígitos a {} para proteger tu acceso.",
                challenge.email_masked
            )
        } else {
            format!(
                "We sent a 6-digit security code to {} to protect your sign-in.",
                challenge.email_masked
            )
        };
        let countdown_txt = if rem_secs > 0 {
            format!(
                "{} {}",
                state.tr("Caduca en", "Expires in"),
                EchoUiState::format_countdown(rem_secs)
            )
        } else {
            state
                .tr(
                    "Código caducado · Pulsa Reenviar código",
                    "Code expired · Click Resend code",
                )
                .to_owned()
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
            text(state.tr(
                "Código de verificación (6 dígitos)",
                "Verification code (6 digits)"
            ))
            .size(12)
            .color(TEXT_MUTED),
            text_input(state.tr("Ej. 482910", "e.g. 482910"), &state.auth_verify_code_input)
                .on_input(EchoUiMessage::AuthVerifyCodeInputChanged)
                .on_submit(EchoUiMessage::SubmitAuthVerifyCode)
                .padding([12, 14])
                .size(18)
                .style(floating_input_style),
            button(
                container(
                    text(if state.auth_busy {
                        state.tr("Verificando...", "Verifying...")
                    } else {
                        state.tr("Verificar y Entrar", "Verify & Enter")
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
                button(text(state.tr("Reenviar código", "Resend code")).size(12))
                    .padding([8, 12])
                    .style(subtle_pill_button_style(false))
                    .on_press(EchoUiMessage::ResendAuthVerifyCode),
                Space::with_width(Length::Fill),
                button(text(state.tr("Volver", "Back")).size(12))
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
            text(state.tr("Correo electrónico o @usuario", "Email or @username"))
                .size(12)
                .color(TEXT_MUTED),
            text_input(state.tr("tu@gmail.com", "you@gmail.com"), &state.auth_email_input)
                .on_input(EchoUiMessage::AuthEmailChanged)
                .padding([12, 14])
                .size(14)
                .style(floating_input_style),
            text(state.tr("Contraseña", "Password"))
                .size(12)
                .color(TEXT_MUTED),
            row![
                text_input(
                    state.tr("Tu contraseña...", "Your password..."),
                    &state.auth_password_input,
                )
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
            container(
                if let Some(ref bpath) = state.login_import_backup_path {
                    let fname = bpath
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("copia.echobackup");
                    column![
                        row![
                            Icon::Check.view(13.0, ACCENT_EMERALD_SYNC),
                            Space::with_width(6),
                            text(state.tr(
                                "Copia cifrada lista para importar al entrar:",
                                "Encrypted backup queued to import on sign-in:"
                            ))
                            .size(11)
                            .color(ACCENT_EMERALD_SYNC),
                        ]
                        .align_y(Alignment::Center),
                        row![
                            text(fname).size(12).color(TEXT_PRIMARY).width(Length::Fill),
                            button(text(state.tr("Quitar", "Remove")).size(11))
                                .padding([4, 9])
                                .style(danger_pill_button_style)
                                .on_press(EchoUiMessage::ClearLoginBackupFile),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    ]
                    .spacing(5)
                } else {
                    column![
                        row![
                            Icon::Shield.view(13.0, ACCENT_RESONANCE_CYAN),
                            Space::with_width(6),
                            text(state.tr(
                                "¿Cambias de equipo? Importa tu copia cifrada (opcional)",
                                "Switching devices? Import your encrypted backup (optional)"
                            ))
                            .size(11)
                            .color(TEXT_MUTED),
                        ]
                        .align_y(Alignment::Center),
                        row![
                            button(
                                row![
                                    Icon::FolderOpen.view(12.0, ACCENT_RESONANCE_CYAN),
                                    Space::with_width(6),
                                    text(state.tr(
                                        "Importar copia (.echobackup) al entrar",
                                        "Import backup (.echobackup) on sign-in"
                                    ))
                                    .size(11)
                                    .color(TEXT_PRIMARY),
                                ]
                                .align_y(Alignment::Center)
                            )
                            .padding([6, 11])
                            .style(subtle_pill_button_style(false))
                            .on_press(EchoUiMessage::PickLoginBackupFile),
                        ],
                    ]
                    .spacing(6)
                }
            )
            .padding([9, 12])
            .width(Length::Fill)
            .clip(true)
            .style(resonance_card_style),
            Space::with_height(4),
            button(
                container(
                    text(if state.auth_busy {
                        state.tr("Enviando código...", "Sending code...")
                    } else {
                        state.tr("Iniciar Sesión", "Sign In")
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
            text(state.tr(
                "Te enviaremos un código de confirmación de 6 dígitos (10 min) a tu correo vinculado.",
                "We will send a 6-digit verification code (10 min) to your linked email."
            ))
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
                                    state.tr("Cambiar foto de perfil", "Change profile photo")
                                } else {
                                    state.tr("Subir foto de perfil", "Upload profile photo")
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
            text(state.tr("Nombre visible", "Display name"))
                .size(12)
                .color(TEXT_MUTED),
            text_input(state.tr("Ej. Eddyson", "e.g. Eddyson"), &state.auth_name_input)
                .on_input(EchoUiMessage::AuthNameChanged)
                .padding([11, 14])
                .size(14)
                .style(floating_input_style),
            text(state.tr("Identificador único (@usuario)", "Unique handle (@username)"))
                .size(12)
                .color(TEXT_MUTED),
            text_input(
                state.tr(
                    "Ej. eddyson_dev (minúsculas, números, _)",
                    "e.g. eddyson_dev (lowercase, numbers, _)",
                ),
                &state.auth_handle_input,
            )
                .on_input(EchoUiMessage::AuthHandleChanged)
                .padding([11, 14])
                .size(14)
                .style(floating_input_style),
            text(state.tr(
                "Correo electrónico (Gmail, Outlook, Hotmail, Proton, iCloud, Yahoo...)",
                "Email address (Gmail, Outlook, Hotmail, Proton, iCloud, Yahoo...)"
            ))
            .size(12)
            .color(TEXT_MUTED),
            text_input(state.tr("tu@gmail.com", "you@gmail.com"), &state.auth_email_input)
                .on_input(EchoUiMessage::AuthEmailChanged)
                .padding([11, 14])
                .size(14)
                .style(floating_input_style),
            text(state.tr(
                "Contraseña (mínimo 8 caracteres)",
                "Password (minimum 8 characters)"
            ))
            .size(12)
            .color(TEXT_MUTED),
            row![
                text_input(
                    state.tr("Contraseña segura...", "Strong password..."),
                    &state.auth_password_input,
                )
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
            text(state.tr("Confirmar contraseña", "Confirm password"))
                .size(12)
                .color(TEXT_MUTED),
            text_input(
                state.tr("Repite tu contraseña...", "Repeat your password..."),
                &state.auth_password_confirm_input,
            )
                .on_input(EchoUiMessage::AuthPasswordConfirmChanged)
                .on_submit(EchoUiMessage::SubmitRegister)
                .secure(!state.auth_show_password)
                .padding([11, 14])
                .size(14)
                .style(floating_input_style),
            text(state.tr(
                "Descripción / Biografía (opcional)",
                "Bio / Description (optional)"
            ))
            .size(12)
            .color(TEXT_MUTED),
            text_input(
                state.tr("Algo sobre ti...", "Something about you..."),
                &state.auth_bio_input,
            )
                .on_input(EchoUiMessage::AuthBioChanged)
                .on_submit(EchoUiMessage::SubmitRegister)
                .padding([11, 14])
                .size(14)
                .style(floating_input_style),
            Space::with_height(4),
            button(
                container(
                    text(if state.auth_busy {
                        state.tr("Creando cuenta...", "Creating account...")
                    } else {
                        state.tr("Crear Cuenta y Entrar", "Create Account & Enter")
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
                    text(state.tr(
                        "Verificando sesión guardada con el servidor...",
                        "Verifying saved session with the server..."
                    ))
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
