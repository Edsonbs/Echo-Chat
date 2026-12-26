//! Bilingual Internationalization (`ES` / `EN`) for Echo Chat (`#![forbid(unsafe_code)]`).
//!
//! Zero-allocation static string picker persisted locally in `audio_prefs.json` so the user's
//! chosen language takes effect immediately from the very first Auth/Login screen and across
//! every workspace pane, modal, call view, and settings category.

use serde::{Deserialize, Serialize};

/// Supported UI display languages for Echo Chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppLanguage {
    /// Español (default).
    #[default]
    Es,
    /// English.
    En,
}

impl AppLanguage {
    /// Short uppercase code (`"ES"` / `"EN"`).
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Es => "ES",
            Self::En => "EN",
        }
    }

    /// Native display name of the language.
    #[must_use]
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::Es => "Español",
            Self::En => "English",
        }
    }
}

/// Zero-allocation bilingual selector returning `es` for Spanish and `en` for English.
#[inline]
#[must_use]
pub const fn pick<'a>(lang: AppLanguage, es: &'a str, en: &'a str) -> &'a str {
    match lang {
        AppLanguage::Es => es,
        AppLanguage::En => en,
    }
}
