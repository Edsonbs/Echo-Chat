//! # `echo-ui`
//!
//! Native GPU-accelerated (`wgpu` / `iced`) desktop interface for **Echo Chat**
//! built on the Elm / MVU architecture and the **Acoustic Resonance** design system.

#![forbid(unsafe_code)]

/// Embedded transparent 256×256 RGBA PNG brand icon for Echo Chat
/// (used for the OS window/taskbar icon and login brand header).
pub const APP_ICON_PNG: &[u8] = include_bytes!("../assets/echo-icon.png");

pub mod app;
pub mod emoji_catalog;
pub mod i18n;
pub mod icons;
pub mod message;
pub mod mosaic_layout;
pub mod physics_widgets;
pub mod responsive;
pub mod session;
pub mod slide_transition;
pub mod spring;
pub mod state;
pub mod tactile_button;
pub mod theme;
pub mod time_fmt;
pub mod updater;
pub mod vault;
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
        use chrono::{Local, NaiveDate, TimeZone, Utc};

        let now = Local
            .with_ymd_and_hms(2026, 11, 25, 14, 30, 0)
            .single()
            .unwrap_or_else(Local::now);
        let to_utc_str = |y: i32, m: u32, d: u32, h: u32, min: u32, s: u32| {
            Local
                .with_ymd_and_hms(y, m, d, h, min, s)
                .single()
                .map_or_else(
                    || format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}:{s:02}"),
                    |dt| dt.with_timezone(&Utc).format("%Y-%m-%d %H:%M:%S").to_string(),
                )
        };

        assert_eq!(format_sidebar_timestamp(None, now), "");
        let same_day_utc = to_utc_str(2026, 11, 25, 13, 45, 0);
        assert_eq!(
            format_sidebar_timestamp(Some(&same_day_utc), now),
            "13:45"
        );
        let yest_utc = to_utc_str(2026, 11, 24, 20, 10, 0);
        assert_eq!(
            format_sidebar_timestamp(Some(&yest_utc), now),
            "Ayer"
        );
        let older_utc = to_utc_str(2026, 11, 18, 19, 58, 42);
        assert_eq!(
            format_sidebar_timestamp(Some(&older_utc), now),
            "18 nov"
        );
        let prev_year_utc = to_utc_str(2025, 10, 15, 18, 30, 0);
        assert_eq!(
            format_sidebar_timestamp(Some(&prev_year_utc), now),
            "15/10/2025"
        );
        assert_eq!(format_message_time(&older_utc), "19:58");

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
        state.todos_usuarios.clear();
        state.participantes.clear();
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
        assert_eq!(ActiveWorkspacePane::Settings.tab_order(), 3);
        assert_eq!(ActiveWorkspacePane::SpatialRoom3D.tab_order(), 4);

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

    #[test]
    fn call_ui_hardware_limits_mosaic_grid_and_pip_gravity_work_accurately() {
        use crate::mosaic_layout::compute_mosaic_grid_slots;
        use crate::state::{CallPipState, PipCorner};
        use echo_media::capture::{
            supported_codec_options, GpuHardwareInfo, GpuVendor, VideoCodecId,
        };
        use echo_storage::models::ConfiguracionDispositivoRecord;

        // 1. Dynamic FPS cap based on monitor Hz (always capped at 120 FPS)
        assert_eq!(
            ConfiguracionDispositivoRecord::allowed_fps_for_refresh_rate(144),
            vec![24, 30, 60, 90, 120]
        );
        assert_eq!(
            ConfiguracionDispositivoRecord::allowed_fps_for_refresh_rate(120),
            vec![24, 30, 60, 90, 120]
        );
        assert_eq!(
            ConfiguracionDispositivoRecord::allowed_fps_for_refresh_rate(75),
            vec![24, 30, 60]
        );
        assert_eq!(
            ConfiguracionDispositivoRecord::allowed_fps_for_refresh_rate(60),
            vec![24, 30, 60]
        );
        assert_eq!(
            ConfiguracionDispositivoRecord::allowed_fps_for_refresh_rate(30),
            vec![24, 30]
        );

        // 2. Resolution strictly capped at monitor native (never above native, never below 720p)
        let cfg = ConfiguracionDispositivoRecord {
            id: "test".to_owned(),
            gpu_nombre: "Test GPU".to_owned(),
            codec_preferido: "H.265 (HEVC)".to_owned(),
            monitor_ancho_nativo: 1920,
            monitor_alto_nativo: 1080,
            res_captura_ancho: 1920,
            res_captura_alto: 1080,
            fps: 60,
            bitrate_mbps: 12,
            audio_sample_rate_hz: 48_000,
            audio_bit_depth: 24,
            modo_audio_llamada: "2D".to_owned(),
            fecha_sondeo: String::new(),
        };
        let presets = cfg.aspect_ratio_presets();
        assert_eq!(presets[0].0, 1920);
        assert_eq!(presets[0].1, 1080);
        assert!(presets.iter().all(|(w, h, _)| *w <= 1920 && *h <= 1080 && *h >= 720 && *w % 2 == 0 && *h % 2 == 0));

        let (cw, ch, clamped_hi) = cfg.compute_from_height(2160);
        assert!(clamped_hi);
        assert_eq!((cw, ch), (1920, 1080));
        let (lw, lh, clamped_lo) = cfg.compute_from_height(480);
        assert_eq!((lw, lh, clamped_lo), (1280, 720, true));

        // 3. Hardware codec dropdown strictly reflects detected GPU encoders (or CPU fallback)
        assert_eq!(supported_codec_options(None), vec!["CPU (Software)"]);
        let gpu = GpuHardwareInfo {
            adapter_name: "Test Radeon".to_owned(),
            vendor: GpuVendor::Amd,
            supported_hw_encoders: vec![VideoCodecId::Av1, VideoCodecId::Hevc, VideoCodecId::H264],
            supported_hw_decoders: vec![VideoCodecId::Av1, VideoCodecId::Hevc, VideoCodecId::H264],
            primary_width: 1920,
            primary_height: 1080,
        };
        assert_eq!(
            supported_codec_options(Some(&gpu)),
            vec!["AV1", "H.265 (HEVC)", "H.264"]
        );

        // 4. Discord-style animated mosaic grid layout (1..6 tiles, centered bottom row for 3)
        let s1 = compute_mosaic_grid_slots(1, 1.6);
        assert_eq!(s1.len(), 1);
        assert!((s1[0].width - 1.0).abs() < 1e-4 && (s1[0].height - 1.0).abs() < 1e-4);

        let s3 = compute_mosaic_grid_slots(3, 1.6);
        assert_eq!(s3.len(), 3);
        // Third tile centered on row 2 (`x == 0.25, w == 0.5`)
        assert!((s3[2].x - 0.25).abs() < 1e-4 && (s3[2].width - 0.5).abs() < 1e-4);

        for n in 1..=6 {
            let slots = compute_mosaic_grid_slots(n, 1.6);
            assert_eq!(slots.len(), n);
            for r in slots {
                assert!(r.x >= 0.0 && r.y >= 0.0 && r.x + r.width <= 1.001 && r.y + r.height <= 1.001);
            }
        }

        // 5. PiP flick inertia projects cleanly to target corner
        let corner = CallPipState::project_inertia_corner(
            200.0, 200.0, 2400.0, 1800.0, 1280.0, 720.0, 280.0, 158.0,
        );
        assert_eq!(corner, PipCorner::BottomRight);
        let corner_tl = CallPipState::project_inertia_corner(
            600.0, 400.0, -2400.0, -1800.0, 1280.0, 720.0, 280.0, 158.0,
        );
        assert_eq!(corner_tl, PipCorner::TopLeft);
    }

    #[test]
    fn calendar_traffic_light_classifies_free_partial_and_combined_full_days() {
        use crate::state::{
            classify_day_busy_intervals, day_busy_interval_for_block,
            day_busy_interval_for_schedule, DayAvailabilityStatus,
        };

        // 1. Completely free day -> Green (Free, 1440 min)
        let free = classify_day_busy_intervals(&[], false);
        assert_eq!(free.status, DayAvailabilityStatus::Free);
        assert_eq!(free.free_minutes, 1440);

        // 2. Single user with recurring work schedule 09:00-17:00 -> Yellow (Partial, 960 min)
        let work = day_busy_interval_for_schedule("09:00", "17:00").expect("valid schedule");
        let partial = classify_day_busy_intervals(&[work], false);
        assert_eq!(partial.status, DayAvailabilityStatus::Partial);
        assert_eq!(partial.free_minutes, 960);

        // 3. Single user with full-day busy event 00:00-23:59 -> Red (Full, 0 min)
        let all_day = day_busy_interval_for_block(
            "2026-12-10 00:00",
            "2026-12-10 23:59",
            "2026-12-10",
        )
        .expect("valid block");
        let full = classify_day_busy_intervals(&[all_day], true);
        assert_eq!(full.status, DayAvailabilityStatus::Full);
        assert_eq!(full.free_minutes, 0);

        // 4. Group: Member A works 09:00-17:00, Member B works 14:00-21:00 -> Yellow (Partial)
        let shift_b = day_busy_interval_for_schedule("14:00", "21:00").expect("valid schedule");
        let grp_partial = classify_day_busy_intervals(&[work, shift_b], false);
        assert_eq!(grp_partial.status, DayAvailabilityStatus::Partial);
        assert_eq!(grp_partial.free_minutes, 720);

        // 5. Group: Member A busy 00:00-12:00 + Member B busy 12:00-23:59 -> Red (Full union!)
        let morning = day_busy_interval_for_schedule("00:00", "12:00").expect("morning");
        let afternoon = day_busy_interval_for_schedule("12:00", "23:59").expect("afternoon");
        let grp_full = classify_day_busy_intervals(&[morning, afternoon], false);
        assert_eq!(grp_full.status, DayAvailabilityStatus::Full);
        assert_eq!(grp_full.free_minutes, 0);

        // 6. Group: Member A busy 00:00-12:15 + Member B busy 12:45-23:59 -> Yellow (30m free gap!)
        let m2 = day_busy_interval_for_schedule("00:00", "12:15").expect("m2");
        let a2 = day_busy_interval_for_schedule("12:45", "23:59").expect("a2");
        let grp_gap = classify_day_busy_intervals(&[m2, a2], false);
        assert_eq!(grp_gap.status, DayAvailabilityStatus::Partial);
        assert_eq!(grp_gap.free_minutes, 30);
    }

    #[test]
    fn emoji_catalog_app_icon_and_client_attachment_guards_are_valid() {
        use crate::emoji_catalog::EMOJI_CATEGORIES;
        use crate::state::{is_safe_inline_image_name, is_video_magic_bytes};

        // 1. WhatsApp-grade emoji repertoire across 8 categories
        assert_eq!(EMOJI_CATEGORIES.len(), 8);
        let total: usize = EMOJI_CATEGORIES.iter().map(|(_, list)| list.len()).sum();
        assert!(total >= 900, "expected >= 900 emojis, got {total}");
        for (cat, list) in EMOJI_CATEGORIES {
            assert!(!cat.is_empty());
            for &(em, kw) in list {
                assert!(!em.is_empty(), "empty emoji in {cat}");
                assert!(!kw.trim().is_empty(), "empty keywords for {em} in {cat}");
            }
        }

        // 2. Embedded Echo brand icon PNG decodes cleanly as 256x256 RGBA with transparent corners
        let icon_img = image::load_from_memory(crate::APP_ICON_PNG)
            .expect("embedded APP_ICON_PNG should decode")
            .to_rgba8();
        assert_eq!(icon_img.dimensions(), (256, 256));
        assert_eq!(icon_img.get_pixel(0, 0).0[3], 0);

        // 3. Client-side attachment security: safe raster images only + video magic-byte blocking
        assert!(is_safe_inline_image_name("captura.png"));
        assert!(is_safe_inline_image_name("foto.WEBP"));
        assert!(!is_safe_inline_image_name("payload.exe"));
        assert!(!is_safe_inline_image_name("vector.svg"));
        assert!(!is_safe_inline_image_name("doc.pdf"));

        assert!(is_video_magic_bytes(b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00"));
        assert!(is_video_magic_bytes(&[0x1A, 0x45, 0xDF, 0xA3, 0x9F]));
        assert!(is_video_magic_bytes(b"RIFF\x24\x00\x00\x00AVI LIST"));
        assert!(!is_video_magic_bytes(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"));
    }

    #[test]
    fn avatar_normalization_handles_misnamed_extensions_and_rejects_corrupt_files() {
        use crate::state::{
            build_circular_avatar_handle, extract_dominant_color_from_image,
            prepare_avatar_png_bytes,
        };

        let tmp_dir = std::env::temp_dir().join(format!(
            "echo_avatar_test_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&tmp_dir);

        // Save a real rectangular JPEG with a misleading `.png` extension (common with web/WhatsApp images)
        let img = image::RgbImage::from_fn(640, 360, |x, y| {
            image::Rgb([(x % 255) as u8, (y % 255) as u8, 180])
        });
        let misnamed_path = tmp_dir.join("misnamed_jpeg.png");
        let mut jpeg_buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut jpeg_buf, image::ImageFormat::Jpeg)
            .expect("encode test jpeg");
        std::fs::write(&misnamed_path, jpeg_buf.into_inner()).expect("write misnamed jpeg");

        // 1. Client pre-normalization must decode by magic bytes, center-crop, and output clean 256x256 PNG
        let normalized = prepare_avatar_png_bytes(&misnamed_path)
            .expect("misnamed JPEG should normalize cleanly to PNG");
        let decoded = image::load_from_memory(&normalized).expect("normalized bytes must be valid PNG");
        assert_eq!(decoded.width(), 256);
        assert_eq!(decoded.height(), 256);
        assert!(normalized.len() < 250 * 1024);

        // 2. Circular GPU handle & dominant color extraction must also decode by magic bytes
        assert!(build_circular_avatar_handle(&misnamed_path).is_some());
        assert!(extract_dominant_color_from_image(&misnamed_path).is_some());

        // 3. Corrupt/empty files must cleanly fail without panicking
        let corrupt_path = tmp_dir.join("corrupt.png");
        std::fs::write(&corrupt_path, b"not-an-image").expect("write corrupt");
        assert!(prepare_avatar_png_bytes(&corrupt_path).is_err());
        assert!(build_circular_avatar_handle(&corrupt_path).is_none());

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn calendar_busy_overlap_detection_and_peer_audio_prefs_roundtrip() {
        use crate::session::{AudioPrefs, PeerAudioPref};
        use crate::state::EchoUiState;
        use echo_storage::models::{FechaOcupadaDetail, HorarioSemanalRecord};

        let mut state = EchoUiState::new_boot();
        state.local_user.id = "u_me".to_owned();

        // Add an existing specific busy block (Monday 2027-01-04 11:00..13:00)
        state.fechas_ocupadas.push(FechaOcupadaDetail {
            id: "occ_1".to_owned(),
            id_usuario: "u_me".to_owned(),
            usuario_nombre: "Me".to_owned(),
            fecha_inicio: "2027-01-04 11:00".to_owned(),
            fecha_fin: "2027-01-04 13:00".to_owned(),
            motivo: Some("Médico".to_owned()),
        });
        // Add a recurring weekly schedule (Mon..Fri 15:00..18:00)
        state.horarios_semanales.push(HorarioSemanalRecord {
            id: "hor_1".to_owned(),
            id_usuario: "u_me".to_owned(),
            usuario_nombre: "Me".to_owned(),
            nombre_horario: "Trabajo".to_owned(),
            dias_semana: "L,M,X,J,V".to_owned(),
            hora_inicio: "15:00".to_owned(),
            hora_fin: "18:00".to_owned(),
        });

        // Exact duplicate / partial overlap against specific event -> blocked
        assert!(state
            .busy_date_conflict_reason("2027-01-04 11:00", "2027-01-04 13:00")
            .is_some());
        assert!(state
            .busy_date_conflict_reason("2027-01-04 12:30", "2027-01-04 14:00")
            .is_some());
        // Overlap against recurring weekly schedule on Monday -> blocked
        let rec_err = state
            .busy_date_conflict_reason("2027-01-04 14:00", "2027-01-04 16:00")
            .expect("should detect weekly schedule conflict");
        assert!(rec_err.contains("Trabajo"));
        // End <= Start -> blocked
        assert!(state
            .busy_date_conflict_reason("2027-01-04 10:00", "2027-01-04 09:00")
            .is_some());
        // Adjacent non-overlapping slot (13:00..15:00) -> allowed!
        assert!(state
            .busy_date_conflict_reason("2027-01-04 13:00", "2027-01-04 15:00")
            .is_none());
        // Saturday (not in L..V) at 16:00 -> allowed!
        assert!(state
            .busy_date_conflict_reason("2027-01-09 15:30", "2027-01-09 17:30")
            .is_none());

        // Verify per-user & per-stream audio prefs serialize/deserialize losslessly
        let mut prefs = AudioPrefs::default();
        prefs.peer_prefs.insert(
            "u_friend".to_owned(),
            PeerAudioPref {
                voice_volume_pct: 145.0,
                voice_muted: false,
                stream_volume_pct: 35.0,
                stream_muted: true,
            },
        );
        let json = serde_json::to_string(&prefs).expect("serialize audio prefs");
        let parsed: AudioPrefs = serde_json::from_str(&json).expect("deserialize audio prefs");
        let p = parsed.peer_prefs.get("u_friend").expect("peer pref kept");
        assert!((p.voice_volume_pct - 145.0).abs() < 1e-4);
        assert!(!p.voice_muted);
        assert!((p.stream_volume_pct - 35.0).abs() < 1e-4);
        assert!(p.stream_muted);
    }
}
