//! Redesigned 3-Module Calendar & Group Availability Planner:
//! - **Módulo 1:** Mis Horarios Semanales Recurrentes (`HORARIOS_SEMANALES`: Trabajo, Estudios, Rutinas)
//! - **Módulo 2:** Calendario Mensual Visual de Días y Rangos Específicos (`FECHAS_OCUPADAS`)
//! - **Módulo 3:** Comparador de Disponibilidad Grupal 100% ("Planificar Quedada" por Hora)

use chrono::{Datelike, NaiveDate};
use iced::widget::{
    column, container, horizontal_rule, row, scrollable, text, text_input, Space,
};
use crate::tactile_button::button;
use iced::{Alignment, Color, Element, Length};

use crate::icons::Icon;
use crate::message::EchoUiMessage;
use crate::slide_transition::{SlideAxis, SlideTransition};
use crate::state::{DayAvailabilityStatus, EchoUiState};
use crate::theme::{
    active_resonance_badge_style, calendar_cell_free_style, calendar_cell_full_style,
    calendar_cell_partial_style, calendar_cell_past_style, calendar_cell_selected_style,
    danger_pill_button_style, dark_scrollable_style, emerald_pill_button_style,
    floating_input_style, floating_island_style, ghost_text_button_style,
    icon_circle_button_style, primary_pill_button_style, resonance_card_style,
    subtle_pill_button_style, subtle_rule_style, ACCENT_CRIMSON, ACCENT_EMERALD_SYNC,
    ACCENT_HARMONIC_AMBER, ACCENT_RESONANCE_CYAN, INDIGO_400, TEXT_MUTED, TEXT_PRIMARY,
    TEXT_ZINC_500,
};

const WEEKDAY_CODES_ES: [(&str, &str); 7] = [
    ("L", "Lun"),
    ("M", "Mar"),
    ("X", "Mié"),
    ("J", "Jue"),
    ("V", "Vie"),
    ("S", "Sáb"),
    ("D", "Dom"),
];

const WEEKDAY_CODES_EN: [(&str, &str); 7] = [
    ("L", "Mon"),
    ("M", "Tue"),
    ("X", "Wed"),
    ("J", "Thu"),
    ("V", "Fri"),
    ("S", "Sat"),
    ("D", "Sun"),
];

fn weekday_codes(lang: crate::i18n::AppLanguage) -> [(&'static str, &'static str); 7] {
    match lang {
        crate::i18n::AppLanguage::Es => WEEKDAY_CODES_ES,
        crate::i18n::AppLanguage::En => WEEKDAY_CODES_EN,
    }
}

fn localized_day_avail(
    state: &EchoUiState,
    avail: crate::state::DayAvailabilitySummary,
) -> String {
    match avail.status {
        DayAvailabilityStatus::Free => state.tr("24h libres", "24h free").to_owned(),
        DayAvailabilityStatus::Full => state.tr("Ocupado", "Busy").to_owned(),
        DayAvailabilityStatus::Partial => {
            let suffix = state.tr("libres", "free");
            if avail.free_minutes >= 60 {
                format!("{}h {suffix}", avail.free_minutes / 60)
            } else {
                format!("{}m {suffix}", avail.free_minutes)
            }
        }
    }
}

/// Renders the 3-Module Weekly Planner, Monthly Calendar Grid & Group Availability Comparator.
#[must_use]
pub fn render_calendar_view(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let metrics = state.responsive();
    let header = render_planner_header(state);
    let module1_weekly = render_module1_weekly_schedules(state);

    let body: Element<'_, EchoUiMessage> = if metrics.stack_split_panels {
        scrollable(
            column![
                module1_weekly,
                render_module2_monthly_calendar_and_busy_form(state, true),
                render_module3_hourly_group_breakdown(state, true),
            ]
            .spacing(12)
            .width(Length::Fill),
        )
        .height(Length::Fill)
        .style(dark_scrollable_style)
        .into()
    } else {
        let module2_and_3_grid = row![
            render_module2_monthly_calendar_and_busy_form(state, false),
            render_module3_hourly_group_breakdown(state, false),
        ]
        .spacing(14)
        .height(Length::Fill);

        column![module1_weekly, module2_and_3_grid]
            .spacing(12)
            .height(Length::Fill)
            .into()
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

fn render_planner_header(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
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

    let personal_badge = container(
        row![
            Icon::Calendar.view(13.0, ACCENT_EMERALD_SYNC),
            Space::with_width(6),
            text(state.tr(
                "Calendario Personal • Solo tú puedes editarlo",
                "Personal Calendar • Only you can edit"
            ))
            .size(11)
            .color(ACCENT_EMERALD_SYNC),
        ]
        .align_y(Alignment::Center),
    )
    .padding([6, 12])
    .clip(true)
    .style(active_resonance_badge_style);

    let title_block = row![
        toggle_btn,
        Space::with_width(10),
        column![
            text(state.tr("Mi Calendario y Horarios", "My Calendar & Schedules"))
                .size(if metrics.ultra_compact_header { 15 } else { 18 })
                .color(TEXT_PRIMARY),
            text(state.tr(
                "Configura tus horarios y fechas ocupadas. Para contrastar disponibilidad, abre un Grupo o Contacto.",
                "Set your weekly routines and busy dates. To compare availability, open any Group or Contact."
            ))
            .size(11)
            .color(TEXT_MUTED),
        ]
        .spacing(2),
    ]
    .align_y(Alignment::Center);

    if metrics.stack_split_panels {
        column![title_block, personal_badge].spacing(8).into()
    } else {
        row![title_block, Space::with_width(Length::Fill), personal_badge]
            .spacing(10)
            .align_y(Alignment::Center)
            .into()
    }
}

#[allow(clippy::too_many_lines)]
fn render_module1_weekly_schedules(state: &EchoUiState) -> Element<'_, EchoUiMessage> {
    let my_schedules: Vec<_> = state
        .horarios_semanales
        .iter()
        .filter(|h| h.id_usuario == state.local_user.id)
        .collect();

    let mut tabs_row = row![
        text(state.tr(
            "MIS HORARIOS SEMANALES RECURRENTES:",
            "MY RECURRING WEEKLY SCHEDULES:"
        ))
        .size(11)
        .color(INDIGO_400),
        Space::with_width(6),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    for h in &my_schedules {
        let is_active = h.id == state.selected_horario_id;
        tabs_row = tabs_row.push(
            button(
                text(format!(
                    "{} ({} • {}-{})",
                    h.nombre_horario, h.dias_semana, h.hora_inicio, h.hora_fin
                ))
                .size(11),
            )
            .padding([5, 10])
            .style(subtle_pill_button_style(is_active))
            .on_press(EchoUiMessage::SelectWeeklyScheduleTab(h.id.clone())),
        );
    }

    let cal_busy = state.calendar_mutation_in_flight;

    tabs_row = tabs_row.push(
        button(
            row![
                Icon::Plus.view(
                    12.0,
                    if cal_busy {
                        TEXT_ZINC_500
                    } else {
                        ACCENT_EMERALD_SYNC
                    }
                ),
                Space::with_width(4),
                text(if cal_busy {
                    state.tr("Guardando...", "Saving...")
                } else {
                    state.tr("Nueva Pestaña de Horario", "New Schedule Tab")
                })
                .size(11),
            ]
            .align_y(Alignment::Center),
        )
        .padding([5, 10])
        .style(if cal_busy {
            subtle_pill_button_style_fn
        } else {
            emerald_pill_button_style
        })
        .on_press_maybe((!cal_busy).then_some(EchoUiMessage::CreateWeeklyScheduleSubmitted)),
    );

    let mut day_buttons = row![text(state.tr("Días activos:", "Active days:"))
        .size(11)
        .color(TEXT_MUTED)]
        .spacing(5)
        .align_y(Alignment::Center);

    for (code, label) in weekday_codes(state.language) {
        let is_on = state.horario_days_set.contains(code);
        day_buttons = day_buttons.push(
            button(text(label).size(11))
                .padding([5, 9])
                .style(subtle_pill_button_style(is_on))
                .on_press(EchoUiMessage::ToggleWeeklyScheduleDay(code.to_owned())),
        );
    }

    let editor_row = row![
        text(state.tr("Nombre:", "Name:")).size(11).color(TEXT_MUTED),
        text_input(
            state.tr("Trabajo / Estudios...", "Work / Study..."),
            &state.horario_name_input,
        )
            .on_input(EchoUiMessage::WeeklyScheduleNameChanged)
            .padding([6, 10])
            .size(12)
            .width(Length::Fixed(140.0))
            .style(floating_input_style),
        day_buttons.wrap(),
        text(state.tr("De:", "From:")).size(11).color(TEXT_MUTED),
        text_input("09:30", &state.horario_start_input)
            .on_input(EchoUiMessage::WeeklyScheduleStartChanged)
            .padding([6, 8])
            .size(12)
            .width(Length::Fixed(64.0))
            .style(floating_input_style),
        text(state.tr("a:", "to:")).size(11).color(TEXT_MUTED),
        text_input("17:30", &state.horario_end_input)
            .on_input(EchoUiMessage::WeeklyScheduleEndChanged)
            .padding([6, 8])
            .size(12)
            .width(Length::Fixed(64.0))
            .style(floating_input_style),
        button(
            row![
                Icon::Check.view(12.0, if cal_busy { TEXT_ZINC_500 } else { Color::WHITE }),
                Space::with_width(4),
                text(if cal_busy {
                    state.tr("Guardando...", "Saving...")
                } else {
                    state.tr("Guardar Horario", "Save Schedule")
                })
                .size(11),
            ]
            .align_y(Alignment::Center)
        )
        .padding([6, 12])
        .style(if cal_busy {
            subtle_pill_button_style_fn
        } else {
            primary_pill_button_style
        })
        .on_press_maybe((!cal_busy).then_some(EchoUiMessage::SaveActiveWeeklySchedule)),
        button(Icon::Trash.view(
            13.0,
            if cal_busy {
                TEXT_ZINC_500
            } else {
                ACCENT_CRIMSON
            }
        ))
        .padding([6, 10])
        .style(if cal_busy {
            subtle_pill_button_style_fn
        } else {
            danger_pill_button_style
        })
        .on_press_maybe(
            (!cal_busy).then_some(EchoUiMessage::DeleteWeeklySchedule(
                state.selected_horario_id.clone()
            ))
        ),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .wrap();

    container(column![tabs_row.wrap(), editor_row].spacing(8))
        .padding([10, 14])
        .width(Length::Fill)
        .clip(true)
        .style(resonance_card_style)
        .into()
}

#[allow(clippy::too_many_lines)]
fn render_module2_monthly_calendar_and_busy_form(
    state: &EchoUiState,
    stacked: bool,
) -> Element<'_, EchoUiMessage> {
    let month_title = format!(
        "{} {}",
        localized_month_name(state.language, state.calendar_month),
        state.calendar_year
    );

    let legend_dot = |color: Color| {
        container(Space::new(Length::Fixed(8.0), Length::Fixed(8.0))).style(move |_| {
            container::Style {
                background: Some(iced::Background::Color(color)),
                border: iced::Border {
                    radius: 999.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        })
    };

    let legend = row![
        row![
            legend_dot(ACCENT_EMERALD_SYNC),
            text(state.tr("Libre", "Free")).size(10).color(TEXT_MUTED)
        ]
            .spacing(4)
            .align_y(Alignment::Center),
        row![
            legend_dot(ACCENT_HARMONIC_AMBER),
            text(state.tr("Parcial", "Partial")).size(10).color(TEXT_MUTED)
        ]
            .spacing(4)
            .align_y(Alignment::Center),
        row![
            legend_dot(ACCENT_CRIMSON),
            text(state.tr("Ocupado", "Busy")).size(10).color(TEXT_MUTED)
        ]
            .spacing(4)
            .align_y(Alignment::Center),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let month_nav = row![
        button(Icon::ChevronLeft.view(14.0, TEXT_PRIMARY))
            .padding([5, 9])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::NavigateCalendarMonth(-1)),
        container(text(month_title).size(15).color(TEXT_PRIMARY)).padding([2, 10]),
        button(Icon::ChevronRight.view(14.0, TEXT_PRIMARY))
            .padding([5, 9])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::NavigateCalendarMonth(1)),
        Space::with_width(Length::Fill),
        legend,
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    let mut weekday_header = row![].spacing(6);
    for (_, wname) in weekday_codes(state.language) {
        weekday_header = weekday_header.push(
            container(text(wname).size(11).color(TEXT_ZINC_500))
                .width(Length::FillPortion(1))
                .align_x(Alignment::Center),
        );
    }

    let days_in_m = days_in_month(state.calendar_year, state.calendar_month);
    let first_offset = NaiveDate::from_ymd_opt(state.calendar_year, state.calendar_month, 1)
        .map_or(0, |d| d.weekday().num_days_from_monday());

    let mut grid_col = column![weekday_header].spacing(5);
    let mut current_day = 1_u32;

    for week_idx in 0..6 {
        if current_day > days_in_m {
            break;
        }
        let mut week_row = row![].spacing(5);
        for dow in 0..7 {
            if (week_idx == 0 && dow < first_offset) || current_day > days_in_m {
                week_row = week_row.push(Space::with_width(Length::FillPortion(1)));
            } else {
                let d = current_day;
                current_day += 1;
                week_row = week_row.push(render_calendar_day_cell(state, d));
            }
        }
        grid_col = grid_col.push(week_row);
    }

    let sliding_grid = container(SlideTransition::new(
        grid_col,
        state.calendar_slide_snapshot.clone(),
        state.calendar_slide_spring.value(),
        SlideAxis::Horizontal,
        state.calendar_slide_dir,
    ))
    .id(state.calendar_grid_container_id.clone())
    .width(Length::Fill)
    .height(if stacked {
        Length::Fixed(310.0)
    } else {
        Length::Fill
    })
    .clip(true);

    // Specific Busy Date / Range Form
    let all_day_btn = button(
        text(if state.busy_all_day {
            state.tr("Todo el día: SÍ", "All day: YES")
        } else {
            state.tr("Todo el día: NO", "All day: NO")
        })
        .size(11),
    )
    .padding([6, 9])
    .style(subtle_pill_button_style(state.busy_all_day))
    .on_press(EchoUiMessage::ToggleBusyAllDay);

    let start_in = text_input(
        state.tr("Inicio (YYYY-MM-DD HH:MM)", "Start (YYYY-MM-DD HH:MM)"),
        &state.busy_start_input,
    )
        .on_input(EchoUiMessage::BusyStartChanged)
        .padding([6, 9])
        .size(11)
        .width(Length::FillPortion(2))
        .style(floating_input_style);

    let end_in = text_input(
        state.tr("Fin (YYYY-MM-DD HH:MM)", "End (YYYY-MM-DD HH:MM)"),
        &state.busy_end_input,
    )
        .on_input(EchoUiMessage::BusyEndChanged)
        .padding([6, 9])
        .size(11)
        .width(Length::FillPortion(2))
        .style(floating_input_style);

    let reason_in = text_input(
        state.tr("Motivo (Viaje, Médico...)", "Reason (Trip, Doctor...)"),
        &state.busy_reason_input,
    )
        .on_input(EchoUiMessage::BusyReasonChanged)
        .on_submit(EchoUiMessage::AddBusyDateSubmitted)
        .padding([6, 9])
        .size(11)
        .width(Length::FillPortion(3))
        .style(floating_input_style);

    let selected_day_is_past = NaiveDate::from_ymd_opt(
        state.calendar_year,
        state.calendar_month,
        state.selected_calendar_day,
    )
    .is_some_and(|d| d < state.server_today);
    let input_day_is_past = state
        .busy_start_input
        .trim()
        .get(0..10)
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .is_some_and(|d| d < state.server_today);
    let block_add_past = selected_day_is_past || input_day_is_past;
    let conflict_reason = if block_add_past {
        None
    } else {
        state.busy_date_conflict_reason(&state.busy_start_input, &state.busy_end_input)
    };
    let in_flight = state.calendar_mutation_in_flight;
    let disable_occupy = block_add_past || in_flight || conflict_reason.is_some();
    let occupy_label = if in_flight {
        state.tr("Guardando...", "Saving...")
    } else if block_add_past {
        state.tr("Día pasado", "Past day")
    } else if conflict_reason.is_some() {
        state.tr("Ya ocupado", "Already busy")
    } else {
        state.tr("Ocupar", "Mark busy")
    };

    let occupy_btn = button(
        row![
            Icon::Plus.view(
                12.0,
                if disable_occupy {
                    TEXT_ZINC_500
                } else {
                    Color::WHITE
                }
            ),
            Space::with_width(4),
            text(occupy_label).size(11),
        ]
        .align_y(Alignment::Center),
    )
    .padding([6, 12])
    .style(if disable_occupy {
        subtle_pill_button_style_fn
    } else {
        primary_pill_button_style
    })
    .on_press_maybe((!disable_occupy).then_some(EchoUiMessage::AddBusyDateSubmitted));

    let add_busy_inputs: Element<'_, EchoUiMessage> = if stacked {
        column![
            row![all_day_btn, start_in, end_in]
                .spacing(6)
                .align_y(Alignment::Center),
            row![reason_in, occupy_btn]
                .spacing(6)
                .align_y(Alignment::Center),
        ]
        .spacing(6)
        .into()
    } else {
        row![all_day_btn, start_in, end_in, reason_in, occupy_btn]
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
    };

    let add_busy_bar: Element<'_, EchoUiMessage> = if let Some(reason) = conflict_reason {
        column![
            add_busy_inputs,
            text(reason).size(10).color(ACCENT_HARMONIC_AMBER),
        ]
        .spacing(4)
        .into()
    } else {
        add_busy_inputs
    };

    let mut busy_items_row = row![].spacing(6);
    for item in state
        .fechas_ocupadas
        .iter()
        .filter(|f| f.id_usuario == state.local_user.id)
        .take(6)
    {
        busy_items_row = busy_items_row.push(
            container(
                row![
                    text(format!(
                        "{} ({})",
                        item.fecha_inicio,
                        item.motivo.as_deref().unwrap_or("Ocupado")
                    ))
                    .size(10)
                    .color(TEXT_MUTED),
                    Space::with_width(4),
                    button(Icon::Close.view(
                        10.0,
                        if in_flight {
                            TEXT_ZINC_500
                        } else {
                            ACCENT_CRIMSON
                        }
                    ))
                    .padding([1, 4])
                    .style(ghost_text_button_style)
                    .on_press_maybe(
                        (!in_flight).then_some(EchoUiMessage::DeleteBusyDate(item.id.clone()))
                    ),
                ]
                .align_y(Alignment::Center),
            )
            .padding([3, 8])
            .clip(true)
            .style(active_resonance_badge_style),
        );
    }

    container(
        column![
            month_nav,
            sliding_grid,
            horizontal_rule(1).style(subtle_rule_style),
            add_busy_bar,
            busy_items_row.wrap(),
        ]
        .spacing(8),
    )
    .padding(14)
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

fn render_calendar_day_cell(state: &EchoUiState, day: u32) -> Element<'_, EchoUiMessage> {
    let is_selected = day == state.selected_calendar_day;
    let is_past = NaiveDate::from_ymd_opt(state.calendar_year, state.calendar_month, day)
        .is_some_and(|d| d < state.server_today);
    let avail = state.compute_personal_day_availability(day);
    let compact = state.responsive().ultra_compact_header;

    let status_text = if is_past {
        if compact {
            "—".to_owned()
        } else {
            state.tr("Pasado", "Past").to_owned()
        }
    } else if compact {
        avail.compact_label()
    } else {
        localized_day_avail(state, avail)
    };

    let status_color = if is_past {
        TEXT_ZINC_500
    } else {
        match avail.status {
            DayAvailabilityStatus::Free => ACCENT_EMERALD_SYNC,
            DayAvailabilityStatus::Partial => ACCENT_HARMONIC_AMBER,
            DayAvailabilityStatus::Full => ACCENT_CRIMSON,
        }
    };

    let cell_style = if is_selected {
        calendar_cell_selected_style
    } else if is_past {
        calendar_cell_past_style
    } else {
        match avail.status {
            DayAvailabilityStatus::Free => calendar_cell_free_style,
            DayAvailabilityStatus::Partial => calendar_cell_partial_style,
            DayAvailabilityStatus::Full => calendar_cell_full_style,
        }
    };

    button(
        column![
            row![
                text(format!("{day}")).size(13).color(if is_selected {
                    Color::WHITE
                } else if is_past {
                    TEXT_ZINC_500
                } else {
                    TEXT_PRIMARY
                }),
                Space::with_width(Length::Fill),
                if avail.has_specific_event {
                    text("•").size(14).color(if is_selected {
                        Color::WHITE
                    } else {
                        status_color
                    })
                } else {
                    text("").size(10)
                },
            ]
            .align_y(Alignment::Center),
            Space::with_height(Length::Fixed(6.0)),
            text(status_text).size(10).color(if is_selected {
                Color::from_rgb(0.878, 0.906, 1.0)
            } else {
                status_color
            }),
        ]
        .spacing(2),
    )
    .padding([9, 10])
    .width(Length::FillPortion(1))
    .style(cell_style)
    .on_press(EchoUiMessage::SelectCalendarDay(day))
    .into()
}

fn subtle_pill_button_style_fn(
    theme: &iced::Theme,
    status: iced::widget::button::Status,
) -> iced::widget::button::Style {
    subtle_pill_button_style(false)(theme, status)
}

fn render_module3_hourly_group_breakdown(
    state: &EchoUiState,
    stacked: bool,
) -> Element<'_, EchoUiMessage> {
    let day_code = EchoUiState::day_of_week_code(
        state.calendar_year,
        state.calendar_month,
        state.selected_calendar_day,
    );
    let avail = state.compute_personal_day_availability(state.selected_calendar_day);
    let badge_color = match avail.status {
        DayAvailabilityStatus::Free => ACCENT_EMERALD_SYNC,
        DayAvailabilityStatus::Partial => ACCENT_HARMONIC_AMBER,
        DayAvailabilityStatus::Full => ACCENT_CRIMSON,
    };
    let day_events = state.compute_personal_day_events(state.selected_calendar_day);
    let is_past = NaiveDate::from_ymd_opt(
        state.calendar_year,
        state.calendar_month,
        state.selected_calendar_day,
    )
    .is_some_and(|d| d < state.server_today);

    let header = column![
        text(state.tr(
            "EVENTOS DEL DÍA SELECCIONADO",
            "SELECTED DAY EVENTS"
        ))
        .size(11)
        .color(badge_color),
        row![
            text(format!(
                "{} {:02}/{:02}/{} ({day_code})",
                state.tr("Día", "Day"),
                state.selected_calendar_day,
                state.calendar_month,
                state.calendar_year,
            ))
            .size(14)
            .color(TEXT_PRIMARY),
            Space::with_width(Length::Fill),
            container(text(localized_day_avail(state, avail)).size(10).color(badge_color))
                .padding([3, 8])
                .clip(true)
                .style(active_resonance_badge_style),
        ]
        .align_y(Alignment::Center),
    ]
    .spacing(4);

    let mut events_col = column![].spacing(8);
    if is_past {
        events_col = events_col.push(
            container(
                text(state.tr(
                    "Fecha pasada · No se pueden añadir nuevos eventos, pero puedes eliminar los existentes.",
                    "Past date · New events cannot be added, though you can still remove existing ones.",
                ))
                .size(11)
                .color(TEXT_ZINC_500),
            )
            .padding([8, 10])
            .width(Length::Fill)
            .clip(true)
            .style(resonance_card_style),
        );
    }

    if day_events.is_empty() {
        events_col = events_col.push(
            container(
                column![
                    text(state.tr("★ Día totalmente libre", "★ Completely free day"))
                        .size(13)
                        .color(ACCENT_RESONANCE_CYAN),
                    text(state.tr(
                        "No tienes eventos ni horarios recurrentes activos este día. ¡24 horas disponibles!",
                        "You have no busy blocks or weekly routines active on this day. Full 24 hours available!"
                    ))
                    .size(11)
                    .color(TEXT_MUTED),
                ]
                .spacing(5),
            )
            .padding([13, 14])
            .width(Length::Fill)
            .clip(true)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(Color::from_rgb(0.075, 0.106, 0.149))),
                border: iced::Border {
                    color: Color::from_rgb(0.133, 0.267, 0.400),
                    width: 1.0,
                    radius: 14.0.into(),
                },
                ..Default::default()
            }),
        );
    } else {
        for ev in day_events {
            let accent = if ev.is_recurring {
                ACCENT_HARMONIC_AMBER
            } else if avail.status == DayAvailabilityStatus::Full {
                ACCENT_CRIMSON
            } else {
                ACCENT_HARMONIC_AMBER
            };
            let accent_bar = container(Space::new(Length::Fixed(4.0), Length::Fixed(34.0)))
                .style(move |_| container::Style {
                    background: Some(iced::Background::Color(accent)),
                    border: iced::Border {
                        radius: 999.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                });
            let tag_label = if ev.is_recurring {
                state.tr("Recurrente", "Recurring")
            } else if avail.status == DayAvailabilityStatus::Full {
                state.tr("Ocupado", "Busy")
            } else {
                state.tr("Evento", "Event")
            };
            let tag_pill = container(text(tag_label).size(10).color(accent))
                .padding([3, 9])
                .clip(true)
                .style(active_resonance_badge_style);

            let mut card_row = row![
                accent_bar,
                Space::with_width(10),
                column![
                    text(ev.title).size(13).color(TEXT_PRIMARY),
                    row![
                        Icon::Clock.view(11.0, accent),
                        Space::with_width(5),
                        text(ev.time_range).size(11).color(TEXT_MUTED),
                    ]
                    .align_y(Alignment::Center),
                ]
                .spacing(3),
                Space::with_width(Length::Fill),
                tag_pill,
            ]
            .align_y(Alignment::Center);

            if let Some(busy_id) = ev.busy_id {
                let cal_busy = state.calendar_mutation_in_flight;
                card_row = card_row.push(Space::with_width(6)).push(
                    button(Icon::Trash.view(
                        13.0,
                        if cal_busy {
                            TEXT_ZINC_500
                        } else {
                            ACCENT_CRIMSON
                        }
                    ))
                    .padding([5, 8])
                    .style(if cal_busy {
                        subtle_pill_button_style_fn
                    } else {
                        danger_pill_button_style
                    })
                    .on_press_maybe((!cal_busy).then_some(EchoUiMessage::DeleteBusyDate(busy_id))),
                );
            }

            events_col = events_col.push(
                container(card_row)
                    .padding([10, 12])
                    .width(Length::Fill)
                    .clip(true)
                    .style(|_| container::Style {
                        background: Some(iced::Background::Color(Color::from_rgb(
                            0.071, 0.071, 0.086,
                        ))),
                        border: iced::Border {
                            color: Color::from_rgb(0.145, 0.145, 0.188),
                            width: 1.0,
                            radius: 14.0.into(),
                        },
                        ..Default::default()
                    }),
            );
        }
    }

    let body_list: Element<'_, EchoUiMessage> = if stacked {
        events_col.into()
    } else {
        scrollable(events_col)
            .height(Length::Fill)
            .style(dark_scrollable_style)
            .into()
    };

    container(
        column![
            header,
            horizontal_rule(1).style(subtle_rule_style),
            body_list,
        ]
        .spacing(10),
    )
    .padding(14)
    .width(if stacked {
        Length::Fill
    } else {
        Length::FillPortion(4)
    })
    .height(if stacked { Length::Shrink } else { Length::Fill })
    .clip(true)
    .style(resonance_card_style)
    .into()
}

const fn localized_month_name(lang: crate::i18n::AppLanguage, month: u32) -> &'static str {
    match lang {
        crate::i18n::AppLanguage::Es => match month {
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
        },
        crate::i18n::AppLanguage::En => match month {
            1 => "January",
            2 => "February",
            3 => "March",
            4 => "April",
            5 => "May",
            6 => "June",
            7 => "July",
            8 => "August",
            9 => "September",
            10 => "October",
            11 => "November",
            12 => "December",
            _ => "Month",
        },
    }
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (next_y, next_m) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(next_y, next_m, 1)
        .and_then(|d| d.pred_opt())
        .map_or(30, |d| d.day())
}
