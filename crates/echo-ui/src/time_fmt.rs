//! Dynamic, locale-aware Spanish timestamp parsing and relative formatting
//! for sidebar conversation previews, chat message bubbles, and day separators.

use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, TimeZone, Utc, Weekday};

/// Parses a stored server UTC timestamp (`YYYY-MM-DD HH:MM:SS`, `YYYY-MM-DD HH:MM`,
/// RFC 3339, or calendar date `YYYY-MM-DD`) into the user's exact OS local [`NaiveDateTime`].
///
/// Server timestamps are stored in canonical UTC (`YYYY-MM-DD HH:MM:SS` or RFC 3339).
/// Converting explicitly via `Utc -> Local` guarantees messages, call logs, and sidebar
/// previews always match the user's local system clock regardless of server timezone or DST.
#[must_use]
pub fn parse_local_datetime(raw: &str) -> Option<NaiveDateTime> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Local).naive_local());
    }
    if let Ok(dt) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S") {
        return Some(Utc.from_utc_datetime(&dt).with_timezone(&Local).naive_local());
    }
    if let Ok(dt) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M") {
        return Some(Utc.from_utc_datetime(&dt).with_timezone(&Local).naive_local());
    }
    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return date.and_hms_opt(0, 0, 0);
    }
    None
}

/// Extracts the calendar date (`YYYY-MM-DD`) of a stored message timestamp.
#[must_use]
pub fn message_calendar_date(raw: &str) -> Option<NaiveDate> {
    parse_local_datetime(raw).map(|dt| dt.date())
}

/// Formats the last-activity timestamp displayed at the top-right of each sidebar conversation card
/// dynamically relative to `now`:
/// - `None` (no messages yet) -> `""`
/// - Same day -> `"HH:MM"` (e.g. `"13:46"`)
/// - Yesterday -> `"Ayer"`
/// - 2..=6 days ago -> Spanish weekday (`"Lun"`, `"Mar"`, `"Mié"`, `"Jue"`, `"Vie"`, `"Sáb"`, `"Dom"`)
/// - 7+ days ago in the same year -> `"DD mes"` (e.g. `"18 nov"`)
/// - Previous year -> `"DD/MM/YYYY"` (e.g. `"15/10/2025"`)
#[must_use]
pub fn format_sidebar_timestamp(raw_opt: Option<&str>, now: DateTime<Local>) -> String {
    let Some(raw) = raw_opt else {
        return String::new();
    };
    let Some(dt) = parse_local_datetime(raw) else {
        return raw.trim().to_owned();
    };

    let today = now.date_naive();
    let msg_date = dt.date();
    let days_diff = today.signed_duration_since(msg_date).num_days();

    if days_diff <= 0 {
        dt.format("%H:%M").to_string()
    } else if days_diff == 1 {
        "Ayer".to_owned()
    } else if days_diff < 7 {
        short_weekday_es(msg_date.weekday()).to_owned()
    } else if msg_date.year() == today.year() {
        format!("{} {}", msg_date.day(), short_month_es(msg_date.month()))
    } else {
        dt.format("%d/%m/%Y").to_string()
    }
}

/// Formats the clock time (`HH:MM`) shown beneath an individual message bubble.
#[must_use]
pub fn format_message_time(raw: &str) -> String {
    parse_local_datetime(raw).map_or_else(|| raw.trim().to_owned(), |dt| dt.format("%H:%M").to_string())
}

/// Formats a centered chat date-separator pill (`"HOY"`, `"AYER"`, `"18 DE NOVIEMBRE"`, etc.)
/// dynamically relative to `now`.
#[must_use]
pub fn format_day_separator(date: NaiveDate, now: DateTime<Local>) -> String {
    let today = now.date_naive();
    let days_diff = today.signed_duration_since(date).num_days();

    if days_diff == 0 {
        "HOY".to_owned()
    } else if days_diff == 1 {
        "AYER".to_owned()
    } else if date.year() == today.year() {
        format!(
            "{} DE {}",
            date.day(),
            long_month_upper_es(date.month())
        )
    } else {
        format!(
            "{} DE {} DE {}",
            date.day(),
            long_month_upper_es(date.month()),
            date.year()
        )
    }
}

const fn short_weekday_es(weekday: Weekday) -> &'static str {
    match weekday {
        Weekday::Mon => "Lun",
        Weekday::Tue => "Mar",
        Weekday::Wed => "Mié",
        Weekday::Thu => "Jue",
        Weekday::Fri => "Vie",
        Weekday::Sat => "Sáb",
        Weekday::Sun => "Dom",
    }
}

const fn short_month_es(month: u32) -> &'static str {
    match month {
        1 => "ene",
        2 => "feb",
        3 => "mar",
        4 => "abr",
        5 => "may",
        6 => "jun",
        7 => "jul",
        8 => "ago",
        9 => "sep",
        10 => "oct",
        11 => "nov",
        12 => "dic",
        _ => "",
    }
}

const fn long_month_upper_es(month: u32) -> &'static str {
    match month {
        1 => "ENERO",
        2 => "FEBRERO",
        3 => "MARZO",
        4 => "ABRIL",
        5 => "MAYO",
        6 => "JUNIO",
        7 => "JULIO",
        8 => "AGOSTO",
        9 => "SEPTIEMBRE",
        10 => "OCTUBRE",
        11 => "NOVIEMBRE",
        12 => "DICIEMBRE",
        _ => "",
    }
}
