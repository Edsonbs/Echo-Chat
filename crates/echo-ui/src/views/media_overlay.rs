//! Fullscreen Image Lightbox (pure mouse-wheel zoom, left-click drag-to-pan, click outside to exit)
//! and Fullscreen Call Video Overlay (for live full-resolution screen shares and HD webcams).

use iced::mouse;
use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path, Stroke};
use iced::widget::{
    button, column, container, image as iced_image, row, svg, text, Space,
};
use iced::{Alignment, Color, Element, Length, Point, Rectangle, Renderer, Size, Theme};

use crate::icons::Icon;
use crate::message::{ContextMenuTarget, EchoUiMessage};
use crate::state::{
    format_file_size, CallFullscreenTarget, EchoUiState, ImageLightboxState, LiveVideoFrame,
};
use crate::theme::{
    danger_pill_button_style, modal_backdrop_animated_style, modal_card_animated_style,
    modal_card_style, subtle_pill_button_style, ACCENT_CRIMSON, ACCENT_EMERALD_SYNC,
    ACCENT_HARMONIC_AMBER, ACCENT_RESONANCE_CYAN, TEXT_MUTED, TEXT_PRIMARY,
};

/// Renders the full-window Image Lightbox overlay:
/// - **Mouse wheel**: zooms in/out ONLY (zero scrollbars!)
/// - **Left-click drag on image**: smoothly pans around the zoomed image
/// - **Left-click outside image**: closes fullscreen and returns straight to chat
/// - **Right-click**: opens Save / Copy image context menu.
#[must_use]
pub fn render_image_lightbox(state: &EchoUiState) -> Option<Element<'_, EchoUiMessage>> {
    let lb = state.image_lightbox.as_ref()?;
    let anim_t = state.lightbox_spring.value().clamp(0.0, 1.0);
    if anim_t <= 0.005 && state.lightbox_closing {
        return None;
    }

    let size_label = format_file_size(lb.size_bytes);
    let zoom_pct = (lb.zoom * 100.0).round();
    let path_str = lb.file_path.display().to_string();

    let toolbar_h = (56.0 * anim_t).max(1.0);
    let toolbar = container(
        row![
            Icon::Image.view(16.0, ACCENT_RESONANCE_CYAN),
            Space::with_width(8),
            column![
                text(&lb.file_name).size(13).color(TEXT_PRIMARY),
                text(format!(
                    "{} • {} • Rueda: zoom | Arrastrar: mover | Clic fuera: volver",
                    lb.format_label, size_label
                ))
                .size(11)
                .color(TEXT_MUTED),
            ]
            .spacing(1),
            Space::with_width(Length::Fill),
            button(text("−").size(14))
                .padding([5, 11])
                .style(subtle_pill_button_style(false))
                .on_press(EchoUiMessage::ZoomImageLightbox(-0.25)),
            button(text(format!("{zoom_pct:.0}%")).size(11))
                .padding([6, 10])
                .style(subtle_pill_button_style(true))
                .on_press(EchoUiMessage::ResetImageLightboxZoom),
            button(text("+").size(14))
                .padding([5, 11])
                .style(subtle_pill_button_style(false))
                .on_press(EchoUiMessage::ZoomImageLightbox(0.25)),
            Space::with_width(6),
            button(
                row![
                    Icon::Copy.view(13.0, ACCENT_RESONANCE_CYAN),
                    Space::with_width(5),
                    text("Copiar").size(12),
                ]
                .align_y(Alignment::Center)
            )
            .padding([6, 12])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::CopyImageToClipboard(path_str.clone())),
            button(
                row![
                    Icon::Download.view(13.0, ACCENT_EMERALD_SYNC),
                    Space::with_width(5),
                    text("Guardar").size(12),
                ]
                .align_y(Alignment::Center)
            )
            .padding([6, 12])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::SaveImageAs {
                source_path: path_str.clone(),
                suggested_name: lb.file_name.clone(),
            }),
            Space::with_width(6),
            button(
                row![
                    Icon::Close.view(14.0, ACCENT_CRIMSON),
                    Space::with_width(5),
                    text("Volver al chat").size(12),
                ]
                .align_y(Alignment::Center)
            )
            .padding([6, 14])
            .style(danger_pill_button_style)
            .on_press(EchoUiMessage::CloseImageLightbox),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .padding([10, 16])
    .width(Length::Fill)
    .height(Length::Fixed(toolbar_h))
    .clip(true)
    .style(modal_card_animated_style(anim_t));

    let animated_gif_handle = state
        .gif_animations
        .get(&path_str)
        .and_then(|opt| opt.as_ref())
        .and_then(|anim| {
            let elapsed = u64::try_from(state.gif_epoch.elapsed().as_millis()).unwrap_or(0);
            anim.frame_at(elapsed).cloned()
        });

    let canvas_stage = Canvas::new(ImageLightboxCanvas {
        lb,
        animated_handle: animated_gif_handle,
        anim_t,
    })
    .width(Length::Fill)
    .height(Length::Fill);

    Some(
        container(
            column![toolbar, canvas_stage]
                .spacing(10)
                .padding(14)
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .style(modal_backdrop_animated_style(anim_t))
        .into(),
    )
}

struct ImageLightboxCanvas<'a> {
    lb: &'a ImageLightboxState,
    animated_handle: Option<iced_image::Handle>,
    anim_t: f32,
}

#[derive(Default)]
struct LightboxDragState {
    dragging: bool,
    last_pos: Option<Point>,
}

impl ImageLightboxCanvas<'_> {
    /// Computes the exact rendered rectangle of the zoomed & panned image within `bounds`,
    /// smoothly scaling in (`0.26 -> 1.0`) and zooming out (`1.0 -> 0.26`) via `anim_t`.
    fn compute_image_rect(&self, bounds: Rectangle) -> Rectangle {
        let avail_w = (bounds.width - 48.0).max(120.0);
        let avail_h = (bounds.height - 32.0).max(120.0);
        #[allow(clippy::cast_precision_loss)]
        let nat_w = self.lb.natural_w.max(1) as f32;
        #[allow(clippy::cast_precision_loss)]
        let nat_h = self.lb.natural_h.max(1) as f32;

        let t = self.anim_t.clamp(0.0, 1.0);
        let anim_scale = 0.26 + 0.74 * t;
        let fit_scale = (avail_w / nat_w).min(avail_h / nat_h).min(1.0);
        let base_w = nat_w * fit_scale;
        let base_h = nat_h * fit_scale;
        let draw_w = (base_w * self.lb.zoom * anim_scale).max(48.0);
        let draw_h = (base_h * self.lb.zoom * anim_scale).max(48.0);

        let cx = bounds.width * 0.5 + self.lb.pan_x * t;
        let cy = bounds.height * 0.5 + self.lb.pan_y * t + (1.0 - t) * 24.0;

        Rectangle {
            x: cx - draw_w * 0.5,
            y: cy - draw_h * 0.5,
            width: draw_w,
            height: draw_h,
        }
    }
}

impl canvas::Program<EchoUiMessage> for ImageLightboxCanvas<'_> {
    type State = LightboxDragState;

    fn update(
        &self,
        drag: &mut Self::State,
        event: canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> (canvas::event::Status, Option<EchoUiMessage>) {
        match event {
            // Mouse wheel ALWAYS zooms in/out — NEVER scrolls!
            canvas::Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                if cursor.position_in(bounds).is_some() {
                    let step = match delta {
                        mouse::ScrollDelta::Lines { y, .. } => y * 0.18,
                        mouse::ScrollDelta::Pixels { y, .. } => (y / 120.0) * 0.18,
                    };
                    if step.abs() > f32::EPSILON {
                        return (
                            canvas::event::Status::Captured,
                            Some(EchoUiMessage::ZoomImageLightbox(step)),
                        );
                    }
                }
            }
            // Left-click inside image starts drag-to-pan; left-click OUTSIDE image returns to chat!
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    let img_rect = self.compute_image_rect(bounds);
                    if img_rect.contains(pos) {
                        drag.dragging = true;
                        drag.last_pos = Some(pos);
                        return (canvas::event::Status::Captured, None);
                    }
                    return (
                        canvas::event::Status::Captured,
                        Some(EchoUiMessage::CloseImageLightbox),
                    );
                }
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) if drag.dragging => {
                if let Some(pos) = cursor.position_in(bounds) {
                    if let Some(prev) = drag.last_pos {
                        let dx = pos.x - prev.x;
                        let dy = pos.y - prev.y;
                        drag.last_pos = Some(pos);
                        if dx.abs() > 0.01 || dy.abs() > 0.01 {
                            return (
                                canvas::event::Status::Captured,
                                Some(EchoUiMessage::PanImageLightbox { dx, dy }),
                            );
                        }
                    }
                    drag.last_pos = Some(pos);
                    return (canvas::event::Status::Captured, None);
                }
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if drag.dragging {
                    drag.dragging = false;
                    drag.last_pos = None;
                    return (canvas::event::Status::Captured, None);
                }
            }
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                if cursor.position_in(bounds).is_some() {
                    return (
                        canvas::event::Status::Captured,
                        Some(EchoUiMessage::OpenContextMenu(ContextMenuTarget::Image {
                            file_path: self.lb.file_path.display().to_string(),
                            file_name: self.lb.file_name.clone(),
                        })),
                    );
                }
            }
            _ => {}
        }
        (canvas::event::Status::Ignored, None)
    }

    fn mouse_interaction(
        &self,
        drag: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if drag.dragging {
            return mouse::Interaction::Grabbing;
        }
        if let Some(pos) = cursor.position_in(bounds) {
            let img_rect = self.compute_image_rect(bounds);
            if img_rect.contains(pos) {
                return mouse::Interaction::Grab;
            }
            return mouse::Interaction::Pointer;
        }
        mouse::Interaction::default()
    }

    fn draw(
        &self,
        _drag: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let t = self.anim_t.clamp(0.0, 1.0);
        let img_rect = self.compute_image_rect(bounds);

        // Soft atmospheric frosted-glass glow behind the zooming image
        let halo_r = (img_rect.width.max(img_rect.height) * 0.62).max(80.0);
        let center = Point::new(
            img_rect.x + img_rect.width * 0.5,
            img_rect.y + img_rect.height * 0.5,
        );
        for (mul, alpha) in [(1.18_f32, 0.055_f32), (0.96, 0.07), (0.76, 0.08)] {
            let circle = Path::circle(center, halo_r * mul);
            frame.fill(
                &circle,
                Color::from_rgba(0.18, 0.20, 0.34, alpha * t),
            );
        }

        let is_svg = self.lb.format_label.eq_ignore_ascii_case("SVG")
            || self
                .lb
                .file_path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("svg"));

        if let Some(ref anim_h) = self.animated_handle {
            frame.draw_image(img_rect, anim_h);

            let border_path = Path::rectangle(
                Point::new(img_rect.x, img_rect.y),
                Size::new(img_rect.width, img_rect.height),
            );
            frame.stroke(
                &border_path,
                Stroke::default()
                    .with_width(1.0)
                    .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.16 * t)),
            );
        } else if self.lb.file_path.exists() {
            if is_svg {
                let handle = svg::Handle::from_path(&self.lb.file_path);
                frame.draw_svg(img_rect, &handle);
            } else {
                let handle = iced_image::Handle::from_path(&self.lb.file_path);
                frame.draw_image(img_rect, &handle);
            }

            let border_path = Path::rectangle(
                Point::new(img_rect.x, img_rect.y),
                Size::new(img_rect.width, img_rect.height),
            );
            frame.stroke(
                &border_path,
                Stroke::default()
                    .with_width(1.0)
                    .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.16 * t)),
            );
        }

        vec![frame.into_geometry()]
    }
}

/// Renders a live call screen share or webcam in full-window cinema mode with mouse-wheel zoom,
/// left-click drag-to-pan (just like the image lightbox), and live hardware encoder telemetry.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn render_call_fullscreen_overlay(state: &EchoUiState) -> Option<Element<'_, EchoUiMessage>> {
    let target = state.call_fullscreen_video.as_ref()?;

    let (title, subtitle, frame_opt): (String, String, Option<&LiveVideoFrame>) = match target {
        CallFullscreenTarget::LocalWebcam => (
            "Tu Cámara HD — Pantalla completa".to_owned(),
            "Rueda: zoom | Clic izq. y arrastrar: mover".to_owned(),
            state.local_webcam_frame.as_ref(),
        ),
        CallFullscreenTarget::LocalScreen => {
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
                .map_or(
                    (
                        state.device_config.res_captura_ancho,
                        state.device_config.res_captura_alto,
                    ),
                    |s| s.encoded_dimensions(),
                );
            (
                format!(
                    "Tu Pantalla ({ew}x{eh} • {live_fps}/{} FPS • {} Mbps)",
                    state.device_config.fps, state.device_config.bitrate_mbps,
                ),
                format!("{backend} • Rueda: zoom | Clic izq. y arrastrar: mover"),
                state.local_screen_frame.as_ref(),
            )
        }
        CallFullscreenTarget::RemoteWebcam(uid) => {
            let name = state
                .spatial_avatars
                .iter()
                .find(|p| p.user_id == *uid)
                .map_or("Participante", |p| p.nombre.as_str());
            (
                format!("Cámara de {name} — Pantalla completa"),
                "Rueda: zoom | Clic izq. y arrastrar: mover".to_owned(),
                state.remote_webcam_frames.get(uid),
            )
        }
        CallFullscreenTarget::RemoteScreen(uid) => {
            let name = state
                .spatial_avatars
                .iter()
                .find(|p| p.user_id == *uid)
                .map_or("Participante", |p| p.nombre.as_str());
            let dims = state
                .remote_screen_frames
                .get(uid)
                .map_or_else(String::new, |f| format!(" ({}x{})", f.width, f.height));
            (
                format!("Pantalla compartida de {name}{dims}"),
                "Decodificación GPU HW • Rueda: zoom | Clic izq. y arrastrar: mover".to_owned(),
                state.remote_screen_frames.get(uid),
            )
        }
    };

    let is_muted = state
        .spatial_avatars
        .iter()
        .find(|p| p.user_id == state.local_user.id)
        .is_some_and(|p| p.is_muted);
    let zoom_pct = (state.call_fullscreen_zoom * 100.0).round();

    let top_bar = container(
        row![
            Icon::ScreenShare.view(16.0, ACCENT_RESONANCE_CYAN),
            Space::with_width(8),
            column![
                text(title).size(13).color(TEXT_PRIMARY),
                text(subtitle).size(11).color(TEXT_MUTED),
            ]
            .spacing(1),
            Space::with_width(Length::Fill),
            button(text("−").size(14))
                .padding([5, 11])
                .style(subtle_pill_button_style(false))
                .on_press(EchoUiMessage::ZoomCallFullscreen(-0.25)),
            button(text(format!("{zoom_pct:.0}%")).size(11))
                .padding([6, 10])
                .style(subtle_pill_button_style(true))
                .on_press(EchoUiMessage::ResetCallFullscreenZoom),
            button(text("+").size(14))
                .padding([5, 11])
                .style(subtle_pill_button_style(false))
                .on_press(EchoUiMessage::ZoomCallFullscreen(0.25)),
            Space::with_width(6),
            button(
                row![
                    if is_muted {
                        Icon::MicOff.view(13.0, ACCENT_HARMONIC_AMBER)
                    } else {
                        Icon::Mic.view(13.0, ACCENT_EMERALD_SYNC)
                    },
                    Space::with_width(5),
                    text(if is_muted { "Silenciado" } else { "Mic Activo" }).size(12),
                ]
                .align_y(Alignment::Center)
            )
            .padding([6, 12])
            .style(subtle_pill_button_style(!is_muted))
            .on_press(EchoUiMessage::ToggleLocalMute),
            button(
                row![
                    if state.is_deafened {
                        Icon::HeadphonesOff.view(13.0, ACCENT_CRIMSON)
                    } else {
                        Icon::Headphones.view(13.0, ACCENT_EMERALD_SYNC)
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
            .padding([6, 12])
            .style(if state.is_deafened {
                danger_pill_button_style
            } else {
                subtle_pill_button_style_inactive
            })
            .on_press(EchoUiMessage::ToggleLocalDeafen),
            button(
                row![
                    Icon::Minimize.view(13.0, ACCENT_RESONANCE_CYAN),
                    Space::with_width(5),
                    text("Salir (Esc)").size(12),
                ]
                .align_y(Alignment::Center)
            )
            .padding([6, 14])
            .style(subtle_pill_button_style(true))
            .on_press(EchoUiMessage::CloseCallVideoFullscreen),
            button(
                row![
                    Icon::PhoneOff.view(13.0, ACCENT_CRIMSON),
                    Space::with_width(5),
                    text("Colgar").size(12),
                ]
                .align_y(Alignment::Center)
            )
            .padding([6, 12])
            .style(danger_pill_button_style)
            .on_press(EchoUiMessage::HangupActiveCall),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .padding([10, 16])
    .width(Length::Fill)
    .clip(true)
    .style(modal_card_style);

    let video_body: Element<'_, EchoUiMessage> = if let Some(frame) = frame_opt {
        Canvas::new(CallVideoFullscreenCanvas {
            frame,
            zoom: state.call_fullscreen_zoom,
            pan_x: state.call_fullscreen_pan_x,
            pan_y: state.call_fullscreen_pan_y,
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else {
        container(
            column![
                Icon::Video.view(36.0, TEXT_MUTED),
                text("Esta transmisión ya no está activa.")
                    .size(14)
                    .color(TEXT_MUTED),
                button(text("Volver a la llamada").size(12))
                    .padding([8, 16])
                    .style(subtle_pill_button_style(true))
                    .on_press(EchoUiMessage::CloseCallVideoFullscreen),
            ]
            .spacing(12)
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into()
    };

    Some(
        container(
            column![top_bar, video_body]
                .spacing(10)
                .padding(14)
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|_t| container::Style {
            background: Some(iced::Background::Color(Color::from_rgba(
                0.02, 0.02, 0.03, 0.96,
            ))),
            ..container::Style::default()
        })
        .into(),
    )
}

struct CallVideoFullscreenCanvas<'a> {
    frame: &'a LiveVideoFrame,
    zoom: f32,
    pan_x: f32,
    pan_y: f32,
}

impl CallVideoFullscreenCanvas<'_> {
    fn compute_video_rect(&self, bounds: Rectangle) -> Rectangle {
        let avail_w = (bounds.width - 16.0).max(120.0);
        let avail_h = (bounds.height - 16.0).max(120.0);
        #[allow(clippy::cast_precision_loss)]
        let nat_w = self.frame.width.max(1) as f32;
        #[allow(clippy::cast_precision_loss)]
        let nat_h = self.frame.height.max(1) as f32;

        // Fit inside viewport at 1.0x (preserving exact aspect ratio), then scale by user zoom
        let fit_scale = (avail_w / nat_w).min(avail_h / nat_h);
        let draw_w = (nat_w * fit_scale * self.zoom).max(96.0);
        let draw_h = (nat_h * fit_scale * self.zoom).max(64.0);

        let cx = bounds.width * 0.5 + self.pan_x;
        let cy = bounds.height * 0.5 + self.pan_y;

        Rectangle {
            x: cx - draw_w * 0.5,
            y: cy - draw_h * 0.5,
            width: draw_w,
            height: draw_h,
        }
    }
}

impl canvas::Program<EchoUiMessage> for CallVideoFullscreenCanvas<'_> {
    type State = LightboxDragState;

    fn update(
        &self,
        drag: &mut Self::State,
        event: canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> (canvas::event::Status, Option<EchoUiMessage>) {
        match event {
            canvas::Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                if cursor.position_in(bounds).is_some() {
                    let step = match delta {
                        mouse::ScrollDelta::Lines { y, .. } => y * 0.18,
                        mouse::ScrollDelta::Pixels { y, .. } => (y / 120.0) * 0.18,
                    };
                    if step.abs() > f32::EPSILON {
                        return (
                            canvas::event::Status::Captured,
                            Some(EchoUiMessage::ZoomCallFullscreen(step)),
                        );
                    }
                }
            }
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    let vid_rect = self.compute_video_rect(bounds);
                    if vid_rect.contains(pos) || self.zoom > 1.01 {
                        drag.dragging = true;
                        drag.last_pos = Some(pos);
                        return (canvas::event::Status::Captured, None);
                    }
                }
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) if drag.dragging => {
                if let Some(pos) = cursor.position_in(bounds) {
                    if let Some(prev) = drag.last_pos {
                        let dx = pos.x - prev.x;
                        let dy = pos.y - prev.y;
                        drag.last_pos = Some(pos);
                        if dx.abs() > 0.01 || dy.abs() > 0.01 {
                            return (
                                canvas::event::Status::Captured,
                                Some(EchoUiMessage::PanCallFullscreen { dx, dy }),
                            );
                        }
                    }
                    drag.last_pos = Some(pos);
                    return (canvas::event::Status::Captured, None);
                }
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if drag.dragging {
                    drag.dragging = false;
                    drag.last_pos = None;
                    return (canvas::event::Status::Captured, None);
                }
            }
            _ => {}
        }
        (canvas::event::Status::Ignored, None)
    }

    fn mouse_interaction(
        &self,
        drag: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if drag.dragging {
            return mouse::Interaction::Grabbing;
        }
        if let Some(pos) = cursor.position_in(bounds) {
            let vid_rect = self.compute_video_rect(bounds);
            if vid_rect.contains(pos) || self.zoom > 1.01 {
                return mouse::Interaction::Grab;
            }
        }
        mouse::Interaction::default()
    }

    fn draw(
        &self,
        _drag: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let vid_rect = self.compute_video_rect(bounds);

        // Zero-copy GPU draw using the pre-built ref-counted RGBA texture handle!
        frame.draw_image(vid_rect, &self.frame.handle);

        let border_path = Path::rectangle(
            Point::new(vid_rect.x, vid_rect.y),
            Size::new(vid_rect.width, vid_rect.height),
        );
        frame.stroke(
            &border_path,
            Stroke::default()
                .with_width(1.0)
                .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.14)),
        );

        vec![frame.into_geometry()]
    }
}

fn subtle_pill_button_style_inactive(theme: &Theme, status: button::Status) -> button::Style {
    subtle_pill_button_style(false)(theme, status)
}

/// Renders the transparent browser-style middle-click auto-scroll overlay when active:
/// - Draws a crisp dark-glass circular anchor badge (`▲ • ▼`) at the middle-click origin.
/// - Shows a vertical double-arrow cursor (`ResizingVertically`).
/// - Captures Left, Right, or Middle clicks cleanly to cancel auto-scroll without misclicking underlying chat controls.
#[must_use]
pub fn render_chat_autoscroll_overlay(state: &EchoUiState) -> Option<Element<'_, EchoUiMessage>> {
    if !state.chat_autoscroll_active {
        return None;
    }
    Some(
        Canvas::new(ChatAutoScrollOverlayCanvas {
            origin: state.chat_autoscroll_origin,
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .into(),
    )
}

struct ChatAutoScrollOverlayCanvas {
    origin: Option<Point>,
}

impl canvas::Program<EchoUiMessage> for ChatAutoScrollOverlayCanvas {
    type State = ();

    fn update(
        &self,
        _state: &mut Self::State,
        event: canvas::Event,
        _bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> (canvas::event::Status, Option<EchoUiMessage>) {
        match event {
            canvas::Event::Mouse(mouse::Event::ButtonPressed(
                mouse::Button::Left | mouse::Button::Right | mouse::Button::Middle,
            )) => (
                canvas::event::Status::Captured,
                Some(EchoUiMessage::CancelChatAutoScroll),
            ),
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some(pos) = cursor.position() {
                    return (
                        canvas::event::Status::Captured,
                        Some(EchoUiMessage::ChatAutoScrollCursorMoved(pos)),
                    );
                }
                (canvas::event::Status::Ignored, None)
            }
            _ => (canvas::event::Status::Ignored, None),
        }
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        _bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        mouse::Interaction::ResizingVertically
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let Some(anchor) = self.origin.or_else(|| cursor.position()) else {
            return vec![frame.into_geometry()];
        };

        let radius = 15.0_f32;
        let bg_circle = Path::circle(anchor, radius);
        frame.fill(&bg_circle, Color::from_rgba(0.08, 0.08, 0.11, 0.90));
        frame.stroke(
            &bg_circle,
            Stroke::default()
                .with_width(1.5)
                .with_color(Color::from_rgba(0.506, 0.549, 0.973, 0.85)),
        );

        let center_dot = Path::circle(anchor, 2.3);
        frame.fill(&center_dot, Color::WHITE);

        let up_arrow = Path::new(|b| {
            b.move_to(Point::new(anchor.x, anchor.y - 9.5));
            b.line_to(Point::new(anchor.x - 4.0, anchor.y - 5.2));
            b.line_to(Point::new(anchor.x + 4.0, anchor.y - 5.2));
            b.close();
        });
        frame.fill(&up_arrow, Color::from_rgba(0.89, 0.90, 0.94, 0.92));

        let down_arrow = Path::new(|b| {
            b.move_to(Point::new(anchor.x, anchor.y + 9.5));
            b.line_to(Point::new(anchor.x - 4.0, anchor.y + 5.2));
            b.line_to(Point::new(anchor.x + 4.0, anchor.y + 5.2));
            b.close();
        });
        frame.fill(&down_arrow, Color::from_rgba(0.89, 0.90, 0.94, 0.92));

        vec![frame.into_geometry()]
    }
}
