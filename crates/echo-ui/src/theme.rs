//! Exact Glassmorphism & Dark Zinc Design System (`#09090b`, `#121215`, `#18181b`, `#1f1f22`, `#191B38`).
//!
//! ## Crisp Anti-Aliased Borders in `iced_wgpu`
//! `iced_wgpu`'s `solid.wgsl` quad shader mixes `input.color` and `input.border_color` in
//! non-premultiplied linear RGBA (`mix(color, border_color, border_mix)`). When an opaque dark
//! fill (`alpha = 1.0`) is paired with a translucent light border (`rgba(1, 1, 1, 0.06)`),
//! anti-aliased edge pixels (`border_mix ≈ 0.5`) suffer a luminance spike that renders as jagged
//! white stair-stepping along every rounded corner.
//!
//! To guarantee completely crisp, razor-sharp anti-aliased borders on every element, all border
//! and surface colors below are pre-composited to opaque (`alpha = 1.0`) colors via
//! [`composite_over`], and borderless states strictly set `border.width = 0.0`.

use iced::theme::Palette;
use iced::widget::{button, container, rule, scrollable, text_input};
use iced::{Background, Border, Color, Shadow, Theme, Vector};

/// Pre-composites `fg` at opacity `alpha` over opaque `bg`, returning a 100% opaque [`Color`]
/// so `iced_wgpu`'s SDF border anti-aliasing never produces alpha-mismatch stair-stepping.
#[must_use]
pub const fn composite_over(bg: Color, fg: Color, alpha: f32) -> Color {
    let inv = 1.0 - alpha;
    Color {
        r: fg.r * alpha + bg.r * inv,
        g: fg.g * alpha + bg.g * inv,
        b: fg.b * alpha + bg.b * inv,
        a: 1.0,
    }
}

/// Smoothly interpolates between two opaque colors (`t` in `0.0..=1.0`), preserving `alpha = 1.0`
/// so animated borders stay completely crisp during transitions.
#[must_use]
pub fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    Color {
        r: a.r * inv + b.r * clamped,
        g: a.g * inv + b.g * clamped,
        b: a.b * inv + b.b * clamped,
        a: 1.0,
    }
}

/// Root body background (`#09090b`).
pub const AMBIENT_CANVAS: Color = Color::from_rgb(9.0 / 255.0, 9.0 / 255.0, 11.0 / 255.0);

/// Floating glass island surface (`#121215`).
pub const ISLAND_SURFACE: Color = Color::from_rgb(18.0 / 255.0, 18.0 / 255.0, 21.0 / 255.0);

/// Top navigation island surface (`#141418`).
pub const TOP_NAV_SURFACE: Color = Color::from_rgb(20.0 / 255.0, 20.0 / 255.0, 24.0 / 255.0);

/// Composer pill and elevated zinc-900 surface (`#18181b`).
pub const ZINC_900: Color = Color::from_rgb(24.0 / 255.0, 24.0 / 255.0, 27.0 / 255.0);

/// Incoming message bubble surface (`#1f1f22`).
pub const INCOMING_BUBBLE_BG: Color = Color::from_rgb(31.0 / 255.0, 31.0 / 255.0, 34.0 / 255.0);

/// Outgoing (own) message bubble surface (`#191B38`).
pub const OWN_MESSAGE_BUBBLE: Color = Color::from_rgb(25.0 / 255.0, 27.0 / 255.0, 56.0 / 255.0);

/// Primary Indigo accent (`#6366f1`).
pub const AURA_INDIGO: Color = Color::from_rgb(99.0 / 255.0, 102.0 / 255.0, 241.0 / 255.0);

/// Lighter Indigo-400 text/accent (`#818cf8`).
pub const INDIGO_400: Color = Color::from_rgb(129.0 / 255.0, 140.0 / 255.0, 248.0 / 255.0);

/// Vivid purple accent for illuminating unread conversation icons (`#A855F7` / `#C084FC`).
pub const UNREAD_PURPLE: Color = Color::from_rgb(168.0 / 255.0, 85.0 / 255.0, 247.0 / 255.0);

/// Brighter lavender-purple highlight for unread conversation icons & indicators (`#C084FC`).
pub const UNREAD_PURPLE_BRIGHT: Color =
    Color::from_rgb(192.0 / 255.0, 132.0 / 255.0, 252.0 / 255.0);

/// Outgoing (own) message bubble border (opaque pre-composited indigo over `#191B38`).
pub const OWN_MESSAGE_BORDER: Color = composite_over(OWN_MESSAGE_BUBBLE, AURA_INDIGO, 0.34);

/// Outgoing (own) dark quote block inside bubble (`#0D0E1C`).
pub const OWN_QUOTE_BG: Color = Color::from_rgb(13.0 / 255.0, 14.0 / 255.0, 28.0 / 255.0);

/// Elevated card surface (`#18181b`).
pub const ELEVATED_CARD: Color = ZINC_900;

/// Crisp opaque hairline border for floating islands (`#24242A`).
pub const ISLAND_BORDER: Color = composite_over(ISLAND_SURFACE, Color::WHITE, 0.08);

/// Crisp opaque hairline border for zinc-900 cards/inputs (`#2B2B32`).
pub const CARD_BORDER: Color = composite_over(ZINC_900, Color::WHITE, 0.09);

/// Crisp opaque indigo border on active elements (`#3F4286`).
pub const INDIGO_ACTIVE_BORDER: Color = composite_over(ZINC_900, AURA_INDIGO, 0.36);

/// Resonance cyan accent (`#38BDF8`).
pub const ACCENT_RESONANCE_CYAN: Color = Color::from_rgb(0.220, 0.741, 0.973);

/// Harmonic amber accent (`#F59E0B`).
pub const ACCENT_HARMONIC_AMBER: Color = Color::from_rgb(0.961, 0.620, 0.043);

/// Emerald green for online status dots and accept actions (`#10B981`).
pub const ACCENT_EMERALD_SYNC: Color = Color::from_rgb(0.063, 0.725, 0.506);

/// Rose crimson for reject/delete/kick actions (`#F43F5E`).
pub const ACCENT_CRIMSON: Color = Color::from_rgb(0.957, 0.247, 0.369);

/// Primary zinc-200 text (`#e4e4e7`).
pub const TEXT_PRIMARY: Color = Color::from_rgb(228.0 / 255.0, 228.0 / 255.0, 231.0 / 255.0);

/// Secondary zinc-400 text (`#a1a1aa`).
pub const TEXT_MUTED: Color = Color::from_rgb(161.0 / 255.0, 161.0 / 255.0, 170.0 / 255.0);

/// Dimmed zinc-500 text (`#71717a`).
pub const TEXT_ZINC_500: Color = Color::from_rgb(113.0 / 255.0, 113.0 / 255.0, 122.0 / 255.0);

/// Compatibility aliases.
pub const OBSIDIAN_VOID: Color = AMBIENT_CANVAS;
/// Secondary surface alias.
pub const GRAPHITE_SURFACE: Color = ISLAND_SURFACE;
/// Card surface alias.
pub const RESONANCE_CARD: Color = ELEVATED_CARD;
/// Border alias.
pub const WAVE_HAIRLINE: Color = ISLAND_BORDER;

/// Constructs the **Echo Glass** [`iced::Theme`].
#[must_use]
pub fn acoustic_resonance_theme() -> Theme {
    Theme::custom(
        "Echo Glass".to_owned(),
        Palette {
            background: AMBIENT_CANVAS,
            text: TEXT_PRIMARY,
            primary: AURA_INDIGO,
            success: ACCENT_EMERALD_SYNC,
            danger: ACCENT_CRIMSON,
        },
    )
}

/// Root window backdrop (`background: #09090b; color: #e4e4e7;`).
#[must_use]
pub fn obsidian_backdrop_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(AMBIENT_CANVAS)),
        text_color: Some(TEXT_PRIMARY),
        ..container::Style::default()
    }
}

/// Subtle opaque hairline rule style for `horizontal_rule(1)` dividers inside islands.
#[must_use]
pub fn subtle_rule_style(_theme: &Theme) -> rule::Style {
    rule::Style {
        color: composite_over(ISLAND_SURFACE, Color::WHITE, 0.065),
        width: 1,
        radius: 0.0.into(),
        fill_mode: rule::FillMode::Full,
    }
}

/// Sleek dark custom scrollbar matching the Floating Island aesthetic.
#[must_use]
pub fn dark_scrollable_style(_theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let scroller_color = match status {
        scrollable::Status::Hovered {
            is_vertical_scrollbar_hovered: true,
            ..
        }
        | scrollable::Status::Dragged {
            is_vertical_scrollbar_dragged: true,
            ..
        } => composite_over(ISLAND_SURFACE, Color::WHITE, 0.24),
        scrollable::Status::Hovered { .. } => composite_over(ISLAND_SURFACE, Color::WHITE, 0.14),
        _ => composite_over(ISLAND_SURFACE, Color::WHITE, 0.08),
    };

    let rail = scrollable::Rail {
        background: None,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 0.0.into(),
        },
        scroller: scrollable::Scroller {
            color: scroller_color,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 999.0.into(),
            },
        },
    };

    scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
    }
}

/// Animated translucent backdrop scrim used behind the overlay sidebar drawer in Compact/Mobile mode.
pub fn sidebar_drawer_scrim_style(alpha: f32) -> impl Fn(&Theme) -> container::Style {
    let clamped = alpha.clamp(0.0, 0.65);
    move |_theme: &Theme| container::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, clamped))),
        ..container::Style::default()
    }
}

/// Top centered floating navigation island (`glass px-2 py-2 rounded-full`).
#[must_use]
pub fn top_nav_island_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(TOP_NAV_SURFACE)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: composite_over(TOP_NAV_SURFACE, Color::WHITE, 0.09),
            width: 1.0,
            radius: 999.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.55),
            offset: Vector::new(0.0, 6.0),
            blur_radius: 20.0,
        },
    }
}

/// Emerald green floating active-call pill placed immediately to the right of the top nav island.
#[must_use]
pub fn active_call_nav_pill_style(_theme: &Theme) -> container::Style {
    let bg = composite_over(TOP_NAV_SURFACE, ACCENT_EMERALD_SYNC, 0.22);
    let border = composite_over(bg, ACCENT_EMERALD_SYNC, 0.62);
    container::Style {
        background: Some(Background::Color(bg)),
        text_color: Some(Color::WHITE),
        border: Border {
            color: border,
            width: 1.0,
            radius: 999.0.into(),
        },
        shadow: Shadow::default(),
    }
}

/// Circular shortcut button (Mute / Deafen) inside the green active-call top pill.
pub fn active_call_pill_icon_btn_style(
    is_alert: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let pill_bg = composite_over(TOP_NAV_SURFACE, ACCENT_EMERALD_SYNC, 0.22);
        let bg = if is_alert {
            composite_over(
                pill_bg,
                ACCENT_CRIMSON,
                if hovered { 0.44 } else { 0.30 },
            )
        } else if hovered {
            composite_over(pill_bg, Color::WHITE, 0.16)
        } else {
            composite_over(pill_bg, Color::WHITE, 0.08)
        };
        let border = if is_alert {
            composite_over(bg, ACCENT_CRIMSON, 0.65)
        } else {
            composite_over(bg, ACCENT_EMERALD_SYNC, 0.35)
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: Color::WHITE,
            border: Border {
                color: border,
                width: 1.0,
                radius: 999.0.into(),
            },
            ..button::Style::default()
        }
    }
}

/// Vivid crimson circular hang-up button inside the green active-call top pill.
#[must_use]
pub fn active_call_hangup_circle_style(
    _theme: &Theme,
    status: button::Status,
) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let bg = if hovered {
        Color::from_rgb(0.98, 0.33, 0.44)
    } else {
        ACCENT_CRIMSON
    };
    let border = composite_over(bg, Color::WHITE, 0.20);
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::WHITE,
        border: Border {
            color: border,
            width: 1.0,
            radius: 999.0.into(),
        },
        ..button::Style::default()
    }
}

/// Clickable green status chip inside the active-call top pill that returns to the call stage.
pub fn active_call_pill_label_btn_style(
    is_active: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let pill_bg = composite_over(TOP_NAV_SURFACE, ACCENT_EMERALD_SYNC, 0.22);
        let bg = if is_active {
            composite_over(pill_bg, Color::WHITE, if hovered { 0.18 } else { 0.14 })
        } else if hovered {
            composite_over(pill_bg, Color::WHITE, 0.05)
        } else {
            Color::TRANSPARENT
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: Color::WHITE,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 999.0.into(),
            },
            ..button::Style::default()
        }
    }
}

/// Main `.glass rounded-3xl` floating island (`radius: 24px`).
#[must_use]
pub fn floating_island_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(ISLAND_SURFACE)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: ISLAND_BORDER,
            width: 1.0,
            radius: 24.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.50),
            offset: Vector::new(0.0, 10.0),
            blur_radius: 28.0,
        },
    }
}

/// Alias for panel island styling.
#[must_use]
pub fn graphite_panel_style(theme: &Theme) -> container::Style {
    floating_island_style(theme)
}

/// Elevated rounded card inside an island (`#18181b`, `radius: 16px`).
#[must_use]
pub fn resonance_card_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(ZINC_900)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: CARD_BORDER,
            width: 1.0,
            radius: 16.0.into(),
        },
        ..container::Style::default()
    }
}

/// Incoming (other user's) message bubble (`#1f1f22`, `radius: 18px`).
#[must_use]
pub fn incoming_message_bubble_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(INCOMING_BUBBLE_BG)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: composite_over(INCOMING_BUBBLE_BG, Color::WHITE, 0.08),
            width: 1.0,
            radius: 18.0.into(),
        },
        ..container::Style::default()
    }
}

/// Outgoing (own) message bubble (`#191B38` with opaque indigo border, `radius: 18px`).
#[must_use]
pub fn own_message_card_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(OWN_MESSAGE_BUBBLE)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: OWN_MESSAGE_BORDER,
            width: 1.0,
            radius: 18.0.into(),
        },
        ..container::Style::default()
    }
}

/// Animated outgoing bubble style smoothly morphing from the composer pill (`t = 0.0`)
/// into the settled indigo outgoing message bubble (`t = 1.0`) with silky S-curve color,
/// radius, border, and arc-peaked shadow transitions.
pub fn sending_flight_bubble_style(t: f32) -> impl Fn(&Theme) -> container::Style {
    let k = t.clamp(0.0, 1.0);
    let ease = k * k * (3.0 - 2.0 * k);
    let bg_rgb = lerp_color(ZINC_900, OWN_MESSAGE_BUBBLE, ease);
    let bg_alpha = (0.18 + 0.82 * (k / 0.22).clamp(0.0, 1.0)).clamp(0.0, 1.0);
    let border_rgb = lerp_color(CARD_BORDER, OWN_MESSAGE_BORDER, ease);
    let border_alpha = (k / 0.28).clamp(0.0, 1.0);
    let radius = (22.0 - 4.0 * ease).clamp(18.0, 22.0);
    let arc_lift = (k * std::f32::consts::PI).sin().clamp(0.0, 1.0);
    move |_theme: &Theme| container::Style {
        background: Some(Background::Color(Color {
            a: bg_alpha,
            ..bg_rgb
        })),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: Color {
                a: border_alpha,
                ..border_rgb
            },
            width: 1.0,
            radius: radius.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.34 * arc_lift),
            offset: Vector::new(0.0, 8.0 * arc_lift),
            blur_radius: 22.0 * arc_lift,
        },
    }
}

/// Dark quote block (`#0D0E1C`) inside outgoing own message bubble.
#[must_use]
pub fn own_quote_block_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(OWN_QUOTE_BG)),
        text_color: Some(TEXT_MUTED),
        border: Border {
            color: composite_over(OWN_QUOTE_BG, AURA_INDIGO, 0.32),
            width: 1.0,
            radius: 10.0.into(),
        },
        ..container::Style::default()
    }
}

/// Quoted reply banner style inside an incoming message or composer (`radius: 10px`).
#[must_use]
pub fn reply_quote_style(_theme: &Theme) -> container::Style {
    let bg = Color::from_rgb(18.0 / 255.0, 18.0 / 255.0, 22.0 / 255.0);
    container::Style {
        background: Some(Background::Color(bg)),
        text_color: Some(TEXT_MUTED),
        border: Border {
            color: composite_over(bg, AURA_INDIGO, 0.45),
            width: 1.0,
            radius: 10.0.into(),
        },
        ..container::Style::default()
    }
}

/// Animated quoted reply banner style that smoothly morphs in/out (`t` in `0.0..=1.0`)
/// as it slides up from behind the message composer bar.
pub fn reply_quote_animated_style(t: f32) -> impl Fn(&Theme) -> container::Style {
    let k = t.clamp(0.0, 1.0);
    let bg = lerp_color(ZINC_900, Color::from_rgb(18.0 / 255.0, 18.0 / 255.0, 22.0 / 255.0), k);
    let border_col = lerp_color(ZINC_900, composite_over(bg, AURA_INDIGO, 0.45), k);
    move |_theme: &Theme| container::Style {
        background: Some(Background::Color(Color { a: k, ..bg })),
        text_color: Some(Color { a: k, ..TEXT_MUTED }),
        border: Border {
            color: Color { a: k, ..border_col },
            width: 1.0,
            radius: 12.0.into(),
        },
        ..container::Style::default()
    }
}

/// Central date separator pill style (`"HOY"`, `"AYER"`, etc.).
#[must_use]
pub fn today_separator_pill_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(ZINC_900)),
        text_color: Some(TEXT_MUTED),
        border: Border {
            color: CARD_BORDER,
            width: 1.0,
            radius: 999.0.into(),
        },
        ..container::Style::default()
    }
}

/// Footer composer rounded pill (`#18181b`, `radius: 24px`).
#[must_use]
pub fn composer_pill_container_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(ZINC_900)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: CARD_BORDER,
            width: 1.0,
            radius: 24.0.into(),
        },
        ..container::Style::default()
    }
}

/// Sidebar search box container (`#18181b`, `radius: 14px`).
#[must_use]
pub fn search_box_container_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(ZINC_900)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: CARD_BORDER,
            width: 1.0,
            radius: 14.0.into(),
        },
        ..container::Style::default()
    }
}

/// Floating popover menu / `@` autocomplete popup container (`#16161a`, `radius: 16px`).
#[must_use]
pub fn popover_menu_style(_theme: &Theme) -> container::Style {
    let bg = Color::from_rgb(22.0 / 255.0, 22.0 / 255.0, 26.0 / 255.0);
    container::Style {
        background: Some(Background::Color(bg)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: composite_over(bg, Color::WHITE, 0.12),
            width: 1.0,
            radius: 16.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.65),
            offset: Vector::new(0.0, 8.0),
            blur_radius: 24.0,
        },
    }
}

/// Modal backdrop overlay (`rgba(0, 0, 0, 0.68)`).
#[must_use]
pub fn modal_backdrop_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.68))),
        text_color: Some(TEXT_PRIMARY),
        ..container::Style::default()
    }
}

/// Modal dialog glass card (`#141418`, `radius: 24px`).
#[must_use]
pub fn modal_card_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(TOP_NAV_SURFACE)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: composite_over(TOP_NAV_SURFACE, Color::WHITE, 0.12),
            width: 1.0,
            radius: 24.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.75),
            offset: Vector::new(0.0, 14.0),
            blur_radius: 36.0,
        },
    }
}

/// Animated modal dialog glass card whose opacity, border crispness, corner radius, and elevation
/// shadow smoothly morph from the clicked element (`0.0`) into the centered modal (`1.0`) and reverse on close.
pub fn modal_card_animated_style(t: f32) -> impl Fn(&Theme) -> container::Style {
    modal_card_morph_style(t, 16.0 + 8.0 * t.clamp(0.0, 1.0))
}

/// Morphing glass card style with explicit animated corner `radius` (`origin.radius -> 24px`).
/// When `transparent_start` is `true` (e.g. chat header title), background/border fade cleanly
/// from `0.0` at `t = 0.0` so there is ZERO card border popping at launch or landing!
pub fn modal_card_morph_style(t: f32, radius: f32) -> impl Fn(&Theme) -> container::Style {
    modal_card_morph_style_ex(t, radius, false)
}

/// Extended morphing glass card style supporting seamless transparent-to-glass transition.
pub fn modal_card_morph_style_ex(
    t: f32,
    radius: f32,
    transparent_start: bool,
) -> impl Fn(&Theme) -> container::Style {
    let k = t.clamp(0.0, 1.0);
    let bg_alpha = if transparent_start {
        (k * 3.5).clamp(0.0, 1.0)
    } else {
        (0.92 + 0.08 * k).clamp(0.0, 1.0)
    };
    let border_alpha = if transparent_start {
        (k * 3.0).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let border_rgb = composite_over(TOP_NAV_SURFACE, Color::WHITE, 0.12);
    let r = radius.max(6.0);
    move |_theme: &Theme| container::Style {
        background: Some(Background::Color(Color {
            a: bg_alpha,
            ..TOP_NAV_SURFACE
        })),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: Color {
                a: border_alpha,
                ..border_rgb
            },
            width: if border_alpha > 0.01 { 1.0 } else { 0.0 },
            radius: r.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.65 * k),
            offset: Vector::new(0.0, 14.0 * k),
            blur_radius: 36.0 * k,
        },
    }
}

/// Progressive 30% darkening overlay (`0% -> 30%`) layered over the live Gaussian-blurred window backdrop.
pub fn modal_dim_30pct_style(t: f32) -> impl Fn(&Theme) -> container::Style {
    let alpha = (0.30 * t.clamp(0.0, 1.0)).clamp(0.0, 0.30);
    move |_theme: &Theme| container::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, alpha))),
        ..container::Style::default()
    }
}

/// Animated darkening backdrop scrim (`t` in `0.0..=1.0`) used for fullscreen image lightbox.
pub fn modal_backdrop_animated_style(t: f32) -> impl Fn(&Theme) -> container::Style {
    let alpha = (0.72 * t.clamp(0.0, 1.0)).clamp(0.0, 0.80);
    move |_theme: &Theme| container::Style {
        background: Some(Background::Color(Color::from_rgba(0.02, 0.02, 0.04, alpha))),
        text_color: Some(TEXT_PRIMARY),
        ..container::Style::default()
    }
}

/// Highlighted pill badge style (`radius: 999px`) with opaque pre-composited indigo surface.
#[must_use]
pub fn active_resonance_badge_style(_theme: &Theme) -> container::Style {
    let bg = composite_over(ISLAND_SURFACE, AURA_INDIGO, 0.20);
    let border = composite_over(bg, AURA_INDIGO, 0.38);
    container::Style {
        background: Some(Background::Color(bg)),
        text_color: Some(INDIGO_400),
        border: Border {
            color: border,
            width: 1.0,
            radius: 999.0.into(),
        },
        ..container::Style::default()
    }
}

/// Purple unread pill badge style (`"N NUEVOS"` next to `"Mensajes"`).
#[must_use]
pub fn unread_purple_badge_style(_theme: &Theme) -> container::Style {
    let bg = composite_over(ISLAND_SURFACE, UNREAD_PURPLE, 0.22);
    let border = composite_over(bg, UNREAD_PURPLE, 0.42);
    container::Style {
        background: Some(Background::Color(bg)),
        text_color: Some(UNREAD_PURPLE_BRIGHT),
        border: Border {
            color: border,
            width: 1.0,
            radius: 999.0.into(),
        },
        ..container::Style::default()
    }
}

/// Circular avatar badge style derived from a hex color string (`#6366F1`, `#38BDF8`, etc.).
pub fn avatar_circle_style(hex_opt: Option<&str>) -> impl Fn(&Theme) -> container::Style {
    let bg = parse_hex_color(hex_opt.unwrap_or("#6366F1"));
    let border = composite_over(bg, Color::WHITE, 0.18);
    move |_theme: &Theme| container::Style {
        background: Some(Background::Color(bg)),
        text_color: Some(Color::WHITE),
        border: Border {
            color: border,
            width: 1.0,
            radius: 999.0.into(),
        },
        ..container::Style::default()
    }
}

/// Online green dot badge style (`10x10` circle with dark ring).
pub fn status_dot_badge_style(estado_id: &str) -> impl Fn(&Theme) -> container::Style {
    let col = status_dot_color(estado_id);
    move |_theme: &Theme| container::Style {
        background: Some(Background::Color(col)),
        border: Border {
            color: ISLAND_SURFACE,
            width: 2.0,
            radius: 999.0.into(),
        },
        ..container::Style::default()
    }
}

/// `#myProfileBtn` in the top floating island (`w-10 h-10 rounded-full`).
#[must_use]
pub fn my_profile_nav_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let alpha = match status {
        button::Status::Hovered | button::Status::Pressed => 0.34,
        _ => 0.22,
    };
    let bg = composite_over(TOP_NAV_SURFACE, AURA_INDIGO, alpha);
    let border = composite_over(bg, AURA_INDIGO, 0.40);
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: INDIGO_400,
        border: Border {
            color: border,
            width: 1.0,
            radius: 999.0.into(),
        },
        ..button::Style::default()
    }
}

/// Circular navigation button in the top floating island (`w-10 h-10 rounded-full`).
///
/// The active circular focus background is rendered behind all three icons by the smooth
/// spring-animated pill canvas, so idle buttons stay transparent and hover adds only a whisper-soft
/// gamma-calibrated tint (`linear alpha 0.005`, much dimmer than the active focus circle).
pub fn nav_icon_button_style(is_active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let bg = if !is_active && hovered {
            Color::from_rgba(1.0, 1.0, 1.0, 0.005)
        } else {
            Color::TRANSPARENT
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: if is_active || hovered {
                Color::WHITE
            } else {
                TEXT_ZINC_500
            },
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 999.0.into(),
            },
            ..button::Style::default()
        }
    }
}

/// Circular icon button used in Chat Header and Footer Clip button (`w-9 h-9 rounded-full`).
pub fn icon_circle_button_style(
    is_active: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let bg = if is_active {
            composite_over(ISLAND_SURFACE, AURA_INDIGO, 0.24)
        } else if hovered {
            composite_over(ISLAND_SURFACE, Color::WHITE, 0.10)
        } else {
            composite_over(ISLAND_SURFACE, Color::WHITE, 0.04)
        };
        let border_color = if is_active {
            composite_over(bg, AURA_INDIGO, 0.48)
        } else {
            composite_over(bg, Color::WHITE, 0.09)
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: if is_active { INDIGO_400 } else { TEXT_PRIMARY },
            border: Border {
                color: border_color,
                width: 1.0,
                radius: 999.0.into(),
            },
            ..button::Style::default()
        }
    }
}

/// Circular indigo send/mic button in composer footer (`w-10 h-10 rounded-full bg-indigo-500`).
#[must_use]
pub fn indigo_circle_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => INDIGO_400,
        _ => AURA_INDIGO,
    };
    let border = composite_over(bg, Color::WHITE, 0.18);
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::WHITE,
        border: Border {
            color: border,
            width: 1.0,
            radius: 999.0.into(),
        },
        ..button::Style::default()
    }
}

/// Inline clickable `#hashtag` token style inside message text.
#[must_use]
pub fn inline_hashtag_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let bg = composite_over(
        INCOMING_BUBBLE_BG,
        AURA_INDIGO,
        if hovered { 0.30 } else { 0.18 },
    );
    let border = composite_over(bg, AURA_INDIGO, 0.36);
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: INDIGO_400,
        border: Border {
            color: border,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..button::Style::default()
    }
}

/// Inline clickable `@usuario` mention token style inside message text.
#[must_use]
pub fn inline_mention_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let bg = composite_over(
        INCOMING_BUBBLE_BG,
        ACCENT_RESONANCE_CYAN,
        if hovered { 0.28 } else { 0.16 },
    );
    let border = composite_over(bg, ACCENT_RESONANCE_CYAN, 0.34);
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: ACCENT_RESONANCE_CYAN,
        border: Border {
            color: border,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..button::Style::default()
    }
}

/// Ghost text button style (for clickable author names / avatars).
#[must_use]
pub fn ghost_text_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: Some(Background::Color(if hovered {
            composite_over(ISLAND_SURFACE, Color::WHITE, 0.06)
        } else {
            Color::TRANSPARENT
        })),
        text_color: if hovered { Color::WHITE } else { TEXT_MUTED },
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 8.0.into(),
        },
        ..button::Style::default()
    }
}

/// Sidebar conversation item button style (`radius: 16px`).
pub fn list_item_button_style(
    is_selected: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        if is_selected {
            let bg = composite_over(ISLAND_SURFACE, Color::WHITE, 0.085);
            let border_col = composite_over(bg, Color::WHITE, 0.10);
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: TEXT_PRIMARY,
                border: Border {
                    color: border_col,
                    width: 1.0,
                    radius: 16.0.into(),
                },
                ..button::Style::default()
            }
        } else if hovered {
            let bg = composite_over(ISLAND_SURFACE, Color::WHITE, 0.045);
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: TEXT_PRIMARY,
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 16.0.into(),
                },
                ..button::Style::default()
            }
        } else {
            button::Style {
                background: Some(Background::Color(Color::TRANSPARENT)),
                text_color: TEXT_PRIMARY,
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 16.0.into(),
                },
                ..button::Style::default()
            }
        }
    }
}

/// Primary rounded pill action button (`Guardar`, `Crear Grupo`, `Enviar`).
#[must_use]
pub fn primary_pill_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => INDIGO_400,
        _ => AURA_INDIGO,
    };
    let border = composite_over(bg, Color::WHITE, 0.18);
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::WHITE,
        border: Border {
            color: border,
            width: 1.0,
            radius: 12.0.into(),
        },
        ..button::Style::default()
    }
}

/// Subtle ghost/elevated pill button (`radius: 10px`) with optional active highlight.
pub fn subtle_pill_button_style(
    is_active: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let bg = if is_active {
            composite_over(ZINC_900, AURA_INDIGO, 0.20)
        } else if hovered {
            composite_over(ZINC_900, Color::WHITE, 0.08)
        } else {
            ZINC_900
        };
        let border_col = if is_active {
            composite_over(bg, AURA_INDIGO, 0.40)
        } else {
            composite_over(bg, Color::WHITE, 0.10)
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: if is_active { INDIGO_400 } else { TEXT_PRIMARY },
            border: Border {
                color: border_col,
                width: 1.0,
                radius: 10.0.into(),
            },
            ..button::Style::default()
        }
    }
}

/// Emerald pill button for `Aceptar` actions and 100%-free calendar days (`radius: 10px`).
#[must_use]
pub fn emerald_pill_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let alpha = if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        0.30
    } else {
        0.18
    };
    let bg = composite_over(ZINC_900, ACCENT_EMERALD_SYNC, alpha);
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: ACCENT_EMERALD_SYNC,
        border: Border {
            color: ACCENT_EMERALD_SYNC,
            width: 1.0,
            radius: 10.0.into(),
        },
        ..button::Style::default()
    }
}

/// High-contrast vibrant emerald pill button replacing separate Voice + Video call icons whenever
/// a conversation (group or 1-on-1 DM) already has an active call (`"Unirse"` / `"En llamada"`).
#[must_use]
pub fn join_call_green_pill_button_style(
    already_in_call: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let (bg, border_col, text_col) = if already_in_call {
            let b = composite_over(ISLAND_SURFACE, ACCENT_EMERALD_SYNC, if hovered { 0.34 } else { 0.24 });
            (
                b,
                composite_over(b, ACCENT_EMERALD_SYNC, 0.72),
                Color::from_rgb(0.655, 0.953, 0.816),
            )
        } else {
            let base = Color::from_rgb(0.055, 0.625, 0.435);
            let b = if hovered {
                Color::from_rgb(0.075, 0.725, 0.510)
            } else {
                base
            };
            (b, Color::from_rgba(0.655, 0.953, 0.816, 0.50), Color::WHITE)
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: text_col,
            border: Border {
                color: border_col,
                width: 1.0,
                radius: 999.0.into(),
            },
            ..button::Style::default()
        }
    }
}

/// Amber/yellow pill button for partially-busy calendar days (`radius: 10px`).
#[must_use]
pub fn amber_pill_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let alpha = if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        0.30
    } else {
        0.18
    };
    let bg = composite_over(ZINC_900, ACCENT_HARMONIC_AMBER, alpha);
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: ACCENT_HARMONIC_AMBER,
        border: Border {
            color: ACCENT_HARMONIC_AMBER,
            width: 1.0,
            radius: 10.0.into(),
        },
        ..button::Style::default()
    }
}

/// Crimson pill button for `Rechazar`, `Expulsar`, or `Salir del Grupo` (`radius: 10px`).
#[must_use]
pub fn danger_pill_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let alpha = if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        0.28
    } else {
        0.15
    };
    let bg = composite_over(ZINC_900, ACCENT_CRIMSON, alpha);
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: ACCENT_CRIMSON,
        border: Border {
            color: ACCENT_CRIMSON,
            width: 1.0,
            radius: 10.0.into(),
        },
        ..button::Style::default()
    }
}

/// Refined calendar day cell: Free / Available (deep emerald fill + crisp border, `radius: 12px`).
#[must_use]
pub fn calendar_cell_free_style(_theme: &Theme, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let bg = if hovered {
        Color::from_rgb(0.082, 0.212, 0.169)
    } else {
        Color::from_rgb(0.059, 0.149, 0.122)
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::from_rgb(0.925, 0.992, 0.961),
        border: Border {
            color: if hovered {
                ACCENT_EMERALD_SYNC
            } else {
                Color::from_rgb(0.082, 0.369, 0.278)
            },
            width: 1.0,
            radius: 12.0.into(),
        },
        ..button::Style::default()
    }
}

/// Refined calendar day cell: Partial availability (deep amber fill + crisp border, `radius: 12px`).
#[must_use]
pub fn calendar_cell_partial_style(_theme: &Theme, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let bg = if hovered {
        Color::from_rgb(0.220, 0.169, 0.078)
    } else {
        Color::from_rgb(0.161, 0.125, 0.063)
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::from_rgb(0.996, 0.953, 0.780),
        border: Border {
            color: if hovered {
                ACCENT_HARMONIC_AMBER
            } else {
                Color::from_rgb(0.486, 0.322, 0.063)
            },
            width: 1.0,
            radius: 12.0.into(),
        },
        ..button::Style::default()
    }
}

/// Refined calendar day cell: Fully occupied (deep crimson fill + crisp border, `radius: 12px`).
#[must_use]
pub fn calendar_cell_full_style(_theme: &Theme, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let bg = if hovered {
        Color::from_rgb(0.235, 0.098, 0.145)
    } else {
        Color::from_rgb(0.169, 0.075, 0.106)
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::from_rgb(1.0, 0.894, 0.902),
        border: Border {
            color: if hovered {
                ACCENT_CRIMSON
            } else {
                Color::from_rgb(0.498, 0.114, 0.196)
            },
            width: 1.0,
            radius: 12.0.into(),
        },
        ..button::Style::default()
    }
}

/// Refined calendar day cell: Past date (muted slate, `radius: 12px`).
#[must_use]
pub fn calendar_cell_past_style(_theme: &Theme, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: Some(Background::Color(if hovered {
            Color::from_rgb(0.095, 0.095, 0.115)
        } else {
            Color::from_rgb(0.075, 0.075, 0.090)
        })),
        text_color: TEXT_ZINC_500,
        border: Border {
            color: Color::from_rgb(0.122, 0.122, 0.149),
            width: 1.0,
            radius: 12.0.into(),
        },
        ..button::Style::default()
    }
}

/// Refined calendar day cell: Active selected day (vibrant indigo with crisp lavender border).
#[must_use]
pub fn calendar_cell_selected_style(_theme: &Theme, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: Some(Background::Color(if hovered {
            Color::from_rgb(0.415, 0.427, 0.960)
        } else {
            Color::from_rgb(0.353, 0.365, 0.933)
        })),
        text_color: Color::WHITE,
        border: Border {
            color: Color::from_rgb(0.647, 0.706, 0.988),
            width: 1.25,
            radius: 12.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.388, 0.400, 0.945, 0.35),
            offset: Vector::new(0.0, 4.0),
            blur_radius: 14.0,
        },
    }
}

/// Transparent text input style used inside the `#18181b` composer pill and search box.
#[must_use]
pub fn transparent_input_style(_theme: &Theme, _status: text_input::Status) -> text_input::Style {
    text_input::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 0.0.into(),
        },
        icon: TEXT_ZINC_500,
        placeholder: TEXT_ZINC_500,
        value: TEXT_PRIMARY,
        selection: Color::from_rgba(99.0 / 255.0, 102.0 / 255.0, 241.0 / 255.0, 0.35),
    }
}

/// Rounded text input style for modal forms (`radius: 12px`).
#[must_use]
pub fn floating_input_style(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let border_color = match status {
        text_input::Status::Focused | text_input::Status::Hovered => AURA_INDIGO,
        _ => CARD_BORDER,
    };
    text_input::Style {
        background: Background::Color(ZINC_900),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 12.0.into(),
        },
        icon: TEXT_MUTED,
        placeholder: TEXT_ZINC_500,
        value: TEXT_PRIMARY,
        selection: Color::from_rgba(99.0 / 255.0, 102.0 / 255.0, 241.0 / 255.0, 0.35),
    }
}

/// Maps a status ID (`est_online`, `est_spatial`, `est_idle`, `est_dnd`) to its indicator color.
#[must_use]
pub fn status_dot_color(estado_id: &str) -> Color {
    match estado_id {
        "est_online" => ACCENT_EMERALD_SYNC,
        "est_spatial" => ACCENT_RESONANCE_CYAN,
        "est_idle" => ACCENT_HARMONIC_AMBER,
        "est_dnd" => ACCENT_CRIMSON,
        _ => TEXT_ZINC_500,
    }
}

fn parse_hex_color(hex: &str) -> Color {
    match hex {
        "#38BDF8" => ACCENT_RESONANCE_CYAN,
        "#10B981" => ACCENT_EMERALD_SYNC,
        "#F59E0B" => ACCENT_HARMONIC_AMBER,
        "#EC4899" => Color::from_rgb(0.925, 0.282, 0.600),
        "#A855F7" => UNREAD_PURPLE,
        _ => AURA_INDIGO,
    }
}

/// Echo's signature bluish speaking surface tint (`#1A1E42`) toward which call mosaic tiles smoothly animate when someone speaks.
pub const CALL_SPEAKING_TILE_BLUE: Color = Color::from_rgb(0.106, 0.125, 0.275);

/// Echo Glass pill capsule housing the animated 2D/3D Call Mode switch and multi-monitor switch.
#[must_use]
pub fn call_mode_pill_shell_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(TOP_NAV_SURFACE)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: composite_over(TOP_NAV_SURFACE, Color::WHITE, 0.10),
            width: 1.0,
            radius: 999.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.45),
            offset: Vector::new(0.0, 4.0),
            blur_radius: 14.0,
        },
    }
}

/// Transparent segment button sitting on top of the spring-animated pill focus Canvas
/// (uses whisper-soft `0.005` linear hover alpha identical to the top navigation pill).
pub fn call_pill_segment_button_style(
    is_active: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let bg = if !is_active && hovered {
            Color::from_rgba(1.0, 1.0, 1.0, 0.005)
        } else {
            Color::TRANSPARENT
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: if is_active || hovered {
                Color::WHITE
            } else {
                TEXT_ZINC_500
            },
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 999.0.into(),
            },
            ..button::Style::default()
        }
    }
}

/// Subtle grouped Echo Glass container for bottom call dock sections (Retransmisión, Audio, Cámara, Controles).
#[must_use]
pub fn call_dock_group_style(_theme: &Theme) -> container::Style {
    let bg = composite_over(ISLAND_SURFACE, Color::WHITE, 0.028);
    let border = composite_over(bg, Color::WHITE, 0.085);
    container::Style {
        background: Some(Background::Color(bg)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: border,
            width: 1.0,
            radius: 16.0.into(),
        },
        ..container::Style::default()
    }
}

/// Styled dropdown trigger button in the call dock with subtle colored accent & open glow.
pub fn call_dropdown_trigger_style(
    is_open: bool,
    accent: Color,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let base = composite_over(ISLAND_SURFACE, Color::WHITE, 0.04);
        let bg = if is_open {
            composite_over(base, accent, 0.16)
        } else if hovered {
            composite_over(base, accent, 0.08)
        } else {
            base
        };
        let border_col = if is_open {
            composite_over(bg, accent, 0.52)
        } else if hovered {
            composite_over(bg, Color::WHITE, 0.16)
        } else {
            composite_over(bg, Color::WHITE, 0.09)
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: TEXT_PRIMARY,
            border: Border {
                color: border_col,
                width: 1.0,
                radius: 11.0.into(),
            },
            ..button::Style::default()
        }
    }
}

/// Animated floating Echo Glass popover container for call dropdown menus.
pub fn call_dropdown_popover_style(t: f32) -> impl Fn(&Theme) -> container::Style {
    let k = t.clamp(0.0, 1.0);
    let bg = composite_over(TOP_NAV_SURFACE, AURA_INDIGO, 0.04);
    let border = composite_over(bg, Color::WHITE, 0.14);
    move |_theme: &Theme| container::Style {
        background: Some(Background::Color(Color { a: 0.98 * k, ..bg })),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: Color { a: k, ..border },
            width: 1.0,
            radius: 16.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.68 * k),
            offset: Vector::new(0.0, 10.0 * k),
            blur_radius: 28.0 * k,
        },
    }
}

/// Selectable row item inside a styled call dropdown popover.
pub fn call_dropdown_option_style(
    is_selected: bool,
    accent: Color,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let base = composite_over(TOP_NAV_SURFACE, AURA_INDIGO, 0.04);
        let bg = if is_selected {
            composite_over(base, accent, 0.22)
        } else if hovered {
            composite_over(base, Color::WHITE, 0.07)
        } else {
            Color::TRANSPARENT
        };
        let border_col = if is_selected {
            composite_over(bg, accent, 0.45)
        } else {
            Color::TRANSPARENT
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: if is_selected { Color::WHITE } else { TEXT_PRIMARY },
            border: Border {
                color: border_col,
                width: if is_selected { 1.0 } else { 0.0 },
                radius: 10.0.into(),
            },
            ..button::Style::default()
        }
    }
}

/// Visual tone for circular quick-control buttons in the bottom call dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallActionTone {
    /// Neutral dark glass button (inactive / default).
    Neutral,
    /// Emerald green button (active call / unmuted / start call).
    Emerald,
    /// Resonance cyan button (actively sharing screen).
    Cyan,
    /// Harmonic amber button (mic muted).
    Amber,
    /// Crimson button (deafened / hang up).
    Crimson,
}

/// Tactile rounded-full quick-control button for Mute, Deafen, Screen Share, and Call/Hangup.
pub fn call_quick_action_button_style(
    tone: CallActionTone,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let base = composite_over(ISLAND_SURFACE, Color::WHITE, 0.05);
        let (bg, border, text_col) = match tone {
            CallActionTone::Neutral => {
                let b = if hovered {
                    composite_over(base, Color::WHITE, 0.10)
                } else {
                    base
                };
                (b, composite_over(b, Color::WHITE, 0.12), TEXT_PRIMARY)
            }
            CallActionTone::Emerald => {
                let b = composite_over(base, ACCENT_EMERALD_SYNC, if hovered { 0.34 } else { 0.22 });
                (b, composite_over(b, ACCENT_EMERALD_SYNC, 0.55), ACCENT_EMERALD_SYNC)
            }
            CallActionTone::Cyan => {
                let b = composite_over(base, ACCENT_RESONANCE_CYAN, if hovered { 0.34 } else { 0.22 });
                (b, composite_over(b, ACCENT_RESONANCE_CYAN, 0.55), ACCENT_RESONANCE_CYAN)
            }
            CallActionTone::Amber => {
                let b = composite_over(base, ACCENT_HARMONIC_AMBER, if hovered { 0.34 } else { 0.22 });
                (b, composite_over(b, ACCENT_HARMONIC_AMBER, 0.55), ACCENT_HARMONIC_AMBER)
            }
            CallActionTone::Crimson => {
                let b = composite_over(base, ACCENT_CRIMSON, if hovered { 0.36 } else { 0.24 });
                (b, composite_over(b, ACCENT_CRIMSON, 0.58), ACCENT_CRIMSON)
            }
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: text_col,
            border: Border {
                color: border,
                width: 1.0,
                radius: 999.0.into(),
            },
            ..button::Style::default()
        }
    }
}

/// Dark translucent name capsule overlaid at the bottom of an active webcam / screen-share mosaic tile.
#[must_use]
pub fn call_tile_name_pill_style(_theme: &Theme) -> container::Style {
    let bg = Color::from_rgb(0.065, 0.070, 0.095);
    container::Style {
        background: Some(Background::Color(bg)),
        text_color: Some(Color::WHITE),
        border: Border {
            color: composite_over(bg, Color::WHITE, 0.14),
            width: 1.0,
            radius: 999.0.into(),
        },
        ..container::Style::default()
    }
}
