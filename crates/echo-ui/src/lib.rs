//! # `echo-ui`
//!
//! Native GPU-accelerated (`wgpu` / `iced`) desktop interface for **Echo Chat**
//! built on the Elm / MVU architecture and the **Acoustic Resonance** design system.

#![forbid(unsafe_code)]

pub mod app;
pub mod icons;
pub mod message;
pub mod responsive;
pub mod session;
pub mod slide_transition;
pub mod spring;
pub mod state;
pub mod theme;
pub mod time_fmt;
pub mod updater;
pub mod viewport;
pub mod views;

#[cfg(test)]
mod tests {
    use crate::spring::{DampedSpring, SpringConfig};
    use crate::viewport::VirtualViewport;

    #[test]
    fn spring_physics_converges_to_target_and_sleeps() {
        let mut spring = DampedSpring::new(0.0, SpringConfig::SNAPPY_DRAWER);
        assert!(spring.is_at_rest());

        spring.set_target(1.0);
        assert!(!spring.is_at_rest());

        for _ in 0..240 {
            spring.step(1.0 / 144.0);
        }

        assert!(spring.is_at_rest());
        assert!((spring.value() - 1.0).abs() < 1e-4);
    }

    #[test]
    fn viewport_virtualizer_bounds_visible_items_and_pauses_offscreen_gifs() {
        let viewport = VirtualViewport {
            scroll_offset_px: 840.0,
            viewport_height_px: 420.0,
            estimated_item_height_px: 84.0,
            overscan_items: 2,
        };

        // First visible index = 840 / 84 = 10; visible_count = 420 / 84 = 5 (indices 10..15)
        // With overscan 2 => 8..17
        let range = viewport.visible_range(100);
        assert_eq!(range, 8..17);

        // GIF decoding only active inside strict visible window [10..15)
        assert!(!viewport.is_gif_decoding_active(9, 100));
        assert!(viewport.is_gif_decoding_active(10, 100));
        assert!(viewport.is_gif_decoding_active(14, 100));
        assert!(!viewport.is_gif_decoding_active(15, 100));
    }

    #[test]
    fn sidebar_glide_spring_collapses_and_expands_smoothly() {
        let mut spring = DampedSpring::new(1.0, SpringConfig::SIDEBAR_GLIDE);
        spring.set_target(0.0);
        assert!(!spring.is_at_rest());

        for _ in 0..180 {
            spring.step(1.0 / 120.0);
            assert!(spring.value() >= -0.02);
        }
        assert!(spring.is_at_rest());
        assert!(spring.value().abs() < 1e-3);

        spring.set_target(1.0);
        for _ in 0..180 {
            spring.step(1.0 / 120.0);
        }
        assert!(spring.is_at_rest());
        assert!((spring.value() - 1.0).abs() < 1e-3);
    }

    #[test]
    fn message_send_spring_glides_smoothly_and_settles() {
        let mut spring = DampedSpring::new(0.0, SpringConfig::MESSAGE_SEND);
        spring.set_target(1.0);
        assert!(!spring.is_at_rest());

        for _ in 0..180 {
            spring.step(1.0 / 120.0);
            assert!(spring.value() >= -0.01);
        }
        assert!(spring.is_at_rest());
        assert!((spring.value() - 1.0).abs() < 5e-3);
    }

    #[test]
    fn responsive_metrics_adapt_across_mobile_tablet_desktop_and_ultrawide() {
        use crate::responsive::{LayoutTier, ResponsiveMetrics};

        let mobile = ResponsiveMetrics::compute(390.0, 844.0, 0.0);
        assert_eq!(mobile.tier, LayoutTier::Compact);
        assert!(mobile.overlay_sidebar);
        assert!(mobile.ultra_compact_header);
        assert!(mobile.stack_split_panels);
        assert!(mobile.modal_width(640.0) <= 362.0);

        let portrait_3_4 = ResponsiveMetrics::compute(900.0, 1200.0, 1.0);
        assert_eq!(portrait_3_4.tier, LayoutTier::Medium);
        assert!(!portrait_3_4.overlay_sidebar);
        assert!(portrait_3_4.stack_split_panels);

        let hd = ResponsiveMetrics::compute(1280.0, 720.0, 1.0);
        assert_eq!(hd.tier, LayoutTier::Desktop);
        assert!(!hd.overlay_sidebar);

        let ultrawide_21_9 = ResponsiveMetrics::compute(3440.0, 1440.0, 1.0);
        assert_eq!(ultrawide_21_9.tier, LayoutTier::Ultrawide);
        assert!(ultrawide_21_9.workspace_max_width.is_some());
        assert!(ultrawide_21_9.chat_stream_max_width.is_some());
    }

    #[test]
    fn dynamic_relative_timestamps_format_accurately() {
        use crate::time_fmt::{format_day_separator, format_message_time, format_sidebar_timestamp};
        use chrono::{Local, NaiveDate, TimeZone};

        let now = Local
            .with_ymd_and_hms(2026, 11, 25, 14, 30, 0)
            .single()
            .unwrap_or_else(Local::now);

        assert_eq!(format_sidebar_timestamp(None, now), "");
        assert_eq!(
            format_sidebar_timestamp(Some("2026-11-25 13:45:00"), now),
            "13:45"
        );
        assert_eq!(
            format_sidebar_timestamp(Some("2026-11-24 20:10:00"), now),
            "Ayer"
        );
        assert_eq!(
            format_sidebar_timestamp(Some("2026-11-18 19:58:00"), now),
            "18 nov"
        );
        assert_eq!(
            format_sidebar_timestamp(Some("2025-10-15 18:30:00"), now),
            "15/10/2025"
        );
        assert_eq!(format_message_time("2026-11-18 19:58:42"), "19:58");

        if let Some(d_today) = NaiveDate::from_ymd_opt(2026, 11, 25) {
            assert_eq!(format_day_separator(d_today, now), "HOY");
        }
        if let Some(d_yest) = NaiveDate::from_ymd_opt(2026, 11, 24) {
            assert_eq!(format_day_separator(d_yest, now), "AYER");
        }
        if let Some(d_old) = NaiveDate::from_ymd_opt(2026, 11, 18) {
            assert_eq!(format_day_separator(d_old, now), "18 DE NOVIEMBRE");
        }
    }

    #[test]
    fn composer_detects_at_mention_query_for_autocomplete_popup() {
        let mut state = crate::state::EchoUiState::new_boot();
        state.todos_usuarios.push(echo_storage::models::UsuarioRecord {
            id: "usr_test_elena".to_owned(),
            nombre: "Elena".to_owned(),
            correo: "elena@example.com".to_owned(),
            fecha_creacion: "2026-11-25 10:00".to_owned(),
            descripcion: None,
            estado_id: "est_online".to_owned(),
            estado_nombre: "En línea".to_owned(),
            url_foto_perfil: Some("#38BDF8".to_owned()),
            id_publico: "elena_dsp".to_owned(),
            ultima_conexion: None,
        });
        assert_eq!(state.active_mention_query(), None);

        state.composer_input = "Hola @".to_owned();
        assert_eq!(state.active_mention_query().as_deref(), Some(""));
        assert_eq!(state.matching_mention_users().len(), 1);

        state.composer_input = "Probando con @elena".to_owned();
        assert_eq!(state.active_mention_query().as_deref(), Some("elena"));
        let matches = state.matching_mention_users();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].id_publico, "elena_dsp");

        state.composer_input = "Probando con @elena_dsp ".to_owned();
        assert_eq!(state.active_mention_query(), None);
    }

    #[test]
    fn nav_tab_order_and_slide_springs_behave_smoothly() {
        use crate::message::ActiveWorkspacePane;
        use crate::state::crop_screenshot_to_handle;

        assert_eq!(ActiveWorkspacePane::ChatFeed.tab_order(), 0);
        assert_eq!(ActiveWorkspacePane::FriendsAndRequests.tab_order(), 1);
        assert_eq!(ActiveWorkspacePane::SocialCalendar.tab_order(), 2);
        assert_eq!(ActiveWorkspacePane::SpatialRoom3D.tab_order(), 3);

        let mut slide = DampedSpring::new(0.0, SpringConfig::SLIDE_GLIDE);
        slide.set_target(1.0);
        for _ in 0..240 {
            slide.step(1.0 / 120.0);
            assert!(slide.value() >= -0.01);
        }
        assert!(slide.is_at_rest());
        assert!((slide.value() - 1.0).abs() < 1e-3);

        let mut pill = DampedSpring::new(0.0, SpringConfig::NAV_PILL_GLIDE);
        pill.set_target(2.0);
        for _ in 0..240 {
            pill.step(1.0 / 120.0);
        }
        assert!(pill.is_at_rest());
        assert!((pill.value() - 2.0).abs() < 2e-3);

        // Verify HiDPI screenshot cropping bounds clamping (zero panic on edge rects)
        let rgba = vec![42_u8; 200 * 100 * 4];
        let handle = crop_screenshot_to_handle(
            &rgba,
            200,
            100,
            1.5,
            iced::Rectangle {
                x: 20.0,
                y: 10.0,
                width: 80.0,
                height: 50.0,
            },
        );
        assert!(handle.is_some());
    }
}
