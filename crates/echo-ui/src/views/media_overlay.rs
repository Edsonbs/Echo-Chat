//! Fullscreen Image Lightbox (pure mouse-wheel zoom, left-click drag-to-pan, click outside to exit)
//! and Fullscreen Call Video Overlay (for live full-resolution screen shares and HD webcams).

use std::time::Instant;

use iced::mouse;
use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path, Stroke};
use iced::widget::{
    column, container, image as iced_image, row, stack, svg, text, Space,
};
use crate::physics_widgets::{
    EdgeHoverZone, EdgeSlideAnchor, EdgeSlideOverlay, OpaqueStageBarrier,
};
use crate::tactile_button::button;
use iced::{Alignment, Color, Element, Length, Point, Rectangle, Renderer, Size, Theme};

use crate::icons::Icon;
use crate::message::{ContextMenuTarget, EchoUiMessage};
use crate::state::{
    format_file_size, CallFullscreenTarget, CallPipState, EchoUiState, ImageLightboxState,
    LiveVideoFrame,
};
use crate::theme::{
    composite_over, danger_pill_button_style, subtle_pill_button_style, ACCENT_CRIMSON,
    ACCENT_EMERALD_SYNC, ACCENT_HARMONIC_AMBER, ACCENT_RESONANCE_CYAN, INDIGO_400, TEXT_MUTED,
    TEXT_PRIMARY,
};

fn truncate_hud_label(raw: &str, max_chars: usize) -> String {
    if raw.chars().count() <= max_chars {
        raw.to_owned()
    } else {
        let mut s: String = raw.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

/// Renders the full-window cinema Image Lightbox overlay (matching fullscreen stream view):
/// - Pure black progressive background & edge-to-edge proportional image fit (`100%` minimum zoom)
/// - True shared-element hero-morph zooming out of and back into the exact chat thumbnail slot
/// - Sleek centered opaque floating top HUD pill with concentric zoom capsule, hide/reveal chevron,
///   Copy, Save, and Exit controls.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn render_image_lightbox(state: &EchoUiState) -> Option<Element<'_, EchoUiMessage>> {
    let lb = state.image_lightbox.as_ref()?;
    if !lb.bounds_ready {
        return None;
    }
    let open_t = state.lightbox_spring.value().clamp(0.0, 1.0);
    if state.lightbox_closing && open_t <= 0.003 {
        return None;
    }

    let size_label = format_file_size(lb.size_bytes);
    let zoom_pct = (lb.zoom.max(1.0) * 100.0).round();
    let path_str = lb.file_path.display().to_string();
    let title_label = truncate_hud_label(&lb.file_name, 34);
    let meta_badge = format!(
        "{} · {}×{} · {size_label}",
        lb.format_label, lb.natural_w, lb.natural_h
    );

    let hud_surface = Color::from_rgb(0.072, 0.076, 0.098);
    let hud_divider = move || -> Element<'_, EchoUiMessage> {
        container(Space::with_width(Length::Fixed(1.0)))
            .width(Length::Fixed(1.0))
            .height(Length::Fixed(20.0))
            .style(move |_theme| iced::widget::container::Style {
                background: Some(iced::Background::Color(composite_over(
                    hud_surface,
                    Color::WHITE,
                    0.12,
                ))),
                ..iced::widget::container::Style::default()
            })
            .into()
    };

    let hide_banner_btn = button(
        container(Icon::ChevronUp.view(14.0, TEXT_PRIMARY))
            .width(Length::Fixed(34.0))
            .height(Length::Fixed(24.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .padding(0)
    .style(move |_theme, status| {
        let hovered = matches!(status, iced::widget::button::Status::Hovered);
        let pressed = matches!(status, iced::widget::button::Status::Pressed);
        let bg = if pressed {
            Color::from_rgb(0.15, 0.17, 0.27)
        } else if hovered {
            Color::from_rgb(0.125, 0.145, 0.225)
        } else {
            Color::from_rgb(0.102, 0.108, 0.142)
        };
        iced::widget::button::Style {
            background: Some(iced::Background::Color(bg)),
            text_color: Color::WHITE,
            border: iced::Border {
                radius: 12.0.into(),
                width: 1.0,
                color: if hovered {
                    composite_over(bg, ACCENT_RESONANCE_CYAN, 0.65)
                } else {
                    composite_over(bg, Color::WHITE, 0.12)
                },
            },
            shadow: iced::Shadow::default(),
        }
    })
    .on_press(EchoUiMessage::SetLightboxBannerVisible(false));

    // Row 1: Image identity + crisp metadata pill + hide chevron
    let header_line = row![
        container(Icon::Image.view(13.0, ACCENT_RESONANCE_CYAN))
            .width(Length::Fixed(26.0))
            .height(Length::Fixed(26.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_theme| {
                let bg = composite_over(hud_surface, ACCENT_RESONANCE_CYAN, 0.14);
                iced::widget::container::Style {
                    background: Some(iced::Background::Color(bg)),
                    border: iced::Border {
                        radius: 13.0.into(),
                        width: 1.0,
                        color: composite_over(bg, ACCENT_RESONANCE_CYAN, 0.34),
                    },
                    ..iced::widget::container::Style::default()
                }
            }),
        Space::with_width(8),
        text(title_label).size(13).color(Color::WHITE),
        Space::with_width(8),
        container(text(meta_badge).size(10).color(TEXT_MUTED))
            .padding([3, 9])
            .style(move |_theme| {
                let bg = Color::from_rgb(0.102, 0.108, 0.142);
                iced::widget::container::Style {
                    background: Some(iced::Background::Color(bg)),
                    border: iced::Border {
                        radius: 999.0.into(),
                        width: 1.0,
                        color: composite_over(bg, Color::WHITE, 0.10),
                    },
                    ..iced::widget::container::Style::default()
                }
            }),
        Space::with_width(12),
        hide_banner_btn,
    ]
    .align_y(Alignment::Center);

    // Group A: Concentric full-pill zoom capsule (− | 100% | +), minimum locked at 100%
    let zoom_capsule_bg = Color::from_rgb(0.095, 0.100, 0.132);
    let zoom_pill_btn_style = move |is_active: bool| {
        move |_theme: &Theme, status: iced::widget::button::Status| {
            let hovered = matches!(status, iced::widget::button::Status::Hovered);
            let pressed = matches!(status, iced::widget::button::Status::Pressed);
            let disabled = matches!(status, iced::widget::button::Status::Disabled);
            let bg = if disabled {
                Color::from_rgb(0.088, 0.092, 0.120)
            } else if pressed {
                composite_over(zoom_capsule_bg, INDIGO_400, 0.28)
            } else if is_active {
                composite_over(
                    zoom_capsule_bg,
                    INDIGO_400,
                    if hovered { 0.30 } else { 0.20 },
                )
            } else if hovered {
                Color::from_rgb(0.145, 0.152, 0.205)
            } else {
                Color::from_rgb(0.118, 0.124, 0.162)
            };
            let border_col = if disabled {
                composite_over(bg, Color::WHITE, 0.05)
            } else if is_active {
                composite_over(bg, INDIGO_400, 0.45)
            } else if hovered {
                composite_over(bg, Color::WHITE, 0.18)
            } else {
                composite_over(bg, Color::WHITE, 0.10)
            };
            iced::widget::button::Style {
                background: Some(iced::Background::Color(bg)),
                text_color: if disabled {
                    TEXT_MUTED
                } else {
                    Color::WHITE
                },
                border: iced::Border {
                    radius: 999.0.into(),
                    width: 1.0,
                    color: border_col,
                },
                shadow: iced::Shadow::default(),
            }
        }
    };

    let can_zoom_out = lb.zoom > 1.001;
    let zoom_out_btn = {
        let b = button(
            container(text("−").size(13))
                .width(Length::Fixed(28.0))
                .height(Length::Fixed(26.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .padding(0)
        .style(zoom_pill_btn_style(false));
        if can_zoom_out {
            b.on_press(EchoUiMessage::ZoomImageLightbox(-0.25))
        } else {
            b
        }
    };
    let zoom_group = container(
        row![
            zoom_out_btn,
            button(
                container(text(format!("{zoom_pct:.0}%")).size(11))
                    .height(Length::Fixed(26.0))
                    .padding([0, 10])
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .padding(0)
            .style(zoom_pill_btn_style(can_zoom_out))
            .on_press(EchoUiMessage::ResetImageLightboxZoom),
            button(
                container(text("+").size(13))
                    .width(Length::Fixed(28.0))
                    .height(Length::Fixed(26.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .padding(0)
            .style(zoom_pill_btn_style(false))
            .on_press(EchoUiMessage::ZoomImageLightbox(0.25)),
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .padding(3)
    .style(move |_theme| iced::widget::container::Style {
        background: Some(iced::Background::Color(zoom_capsule_bg)),
        border: iced::Border {
            radius: 999.0.into(),
            width: 1.0,
            color: composite_over(zoom_capsule_bg, Color::WHITE, 0.11),
        },
        ..iced::widget::container::Style::default()
    });

    // Group B: Image actions (Copy / Save)
    let action_group = row![
        button(
            row![
                Icon::Copy.view(12.0, ACCENT_RESONANCE_CYAN),
                Space::with_width(5),
                text(state.tr("Copiar", "Copy")).size(11),
            ]
            .align_y(Alignment::Center),
        )
        .padding([6, 11])
        .style(subtle_pill_button_style(false))
        .on_press(EchoUiMessage::CopyImageToClipboard(path_str.clone())),
        button(
            row![
                Icon::Download.view(12.0, ACCENT_EMERALD_SYNC),
                Space::with_width(5),
                text(state.tr("Guardar", "Save")).size(11),
            ]
            .align_y(Alignment::Center),
        )
        .padding([6, 11])
        .style(subtle_pill_button_style(false))
        .on_press(EchoUiMessage::SaveImageAs {
            source_path: path_str.clone(),
            suggested_name: lb.file_name.clone(),
        }),
    ]
    .spacing(5)
    .align_y(Alignment::Center);

    // Group C: Exit button
    let exit_btn = button(
        row![
            Icon::Close.view(12.0, ACCENT_RESONANCE_CYAN),
            Space::with_width(5),
            text(state.tr("Salir", "Close")).size(11),
        ]
        .align_y(Alignment::Center),
    )
    .padding([6, 13])
    .style(subtle_pill_button_style(true))
    .on_press(EchoUiMessage::CloseImageLightbox);

    let controls_row = row![
        zoom_group,
        hud_divider(),
        action_group,
        hud_divider(),
        exit_btn,
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    // 100% opaque centered top HUD capsule (matching fullscreen stream cinema HUD)
    let compact_banner = container(
        column![header_line, controls_row]
            .spacing(8)
            .align_x(Alignment::Center),
    )
    .padding([10, 14])
    .width(Length::Shrink)
    .style(move |_theme| iced::widget::container::Style {
        background: Some(iced::Background::Color(hud_surface)),
        text_color: Some(TEXT_PRIMARY),
        border: iced::Border {
            radius: 18.0.into(),
            width: 1.0,
            color: composite_over(hud_surface, Color::WHITE, 0.14),
        },
        shadow: iced::Shadow::default(),
    });

    let banner_fade = ((open_t - 0.12) / 0.88).clamp(0.0, 1.0);
    let banner_overlay = EdgeSlideOverlay::new(
        compact_banner,
        EdgeSlideAnchor::TopCenter { pad_y: 12.0 },
        state.lightbox_banner_spring.value() * banner_fade,
    );

    // Top-edge reveal chevron (`⌄`) when header is hidden
    let reveal_chevron_btn = button(
        container(Icon::ChevronDown.view(16.0, Color::WHITE))
            .width(Length::Fixed(52.0))
            .height(Length::Fixed(28.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .padding(0)
    .style(|_theme, status| {
        let hovered = matches!(status, iced::widget::button::Status::Hovered);
        let pressed = matches!(status, iced::widget::button::Status::Pressed);
        let bg = if pressed {
            Color::from_rgb(0.15, 0.17, 0.27)
        } else if hovered {
            Color::from_rgb(0.115, 0.135, 0.215)
        } else {
            Color::from_rgb(0.082, 0.088, 0.122)
        };
        let border_col = if hovered {
            composite_over(bg, ACCENT_RESONANCE_CYAN, 0.72)
        } else {
            composite_over(bg, Color::WHITE, 0.18)
        };
        iced::widget::button::Style {
            background: Some(iced::Background::Color(bg)),
            text_color: Color::WHITE,
            border: iced::Border {
                radius: 14.0.into(),
                width: 1.0,
                color: border_col,
            },
            shadow: iced::Shadow::default(),
        }
    })
    .on_press(EchoUiMessage::SetLightboxBannerVisible(true));

    let mut top_chevron_overlay = EdgeSlideOverlay::new(
        reveal_chevron_btn,
        EdgeSlideAnchor::TopCenter { pad_y: 10.0 },
        state.lightbox_top_chevron_spring.value(),
    );
    if !state.lightbox_banner_visible {
        top_chevron_overlay = top_chevron_overlay.with_hover_trigger(
            EdgeHoverZone::Top {
                enter_px: 48.0,
                leave_px: 78.0,
            },
            state.lightbox_top_hover,
            EchoUiMessage::SetLightboxTopEdgeHover,
        );
    }

    let animated_gif_handle = state
        .gif_animations
        .get(&path_str)
        .and_then(|opt| opt.as_ref())
        .and_then(|anim| {
            let elapsed = u64::try_from(state.gif_epoch.elapsed().as_millis()).unwrap_or(0);
            anim.frame_at(elapsed).cloned()
        });

    let canvas_stage = container(
        Canvas::new(ImageLightboxCanvas {
            lb,
            animated_handle: animated_gif_handle,
            open_t,
        })
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .clip(true);

    let fs_stack = stack![canvas_stage, banner_overlay, top_chevron_overlay]
        .width(Length::Fill)
        .height(Length::Fill);

    Some(OpaqueStageBarrier::new(fs_stack, Color::TRANSPARENT).into())
}

struct ImageLightboxCanvas<'a> {
    lb: &'a ImageLightboxState,
    animated_handle: Option<iced_image::Handle>,
    open_t: f32,
}

#[derive(Default)]
struct LightboxDragState {
    dragging: bool,
    last_pos: Option<Point>,
}

impl ImageLightboxCanvas<'_> {
    /// Computes the edge-to-edge full-window target rectangle (touching whichever window axis
    /// limits first at `100%` zoom, identical to fullscreen streams!).
    fn compute_target_rect(&self, bounds: Rectangle) -> Rectangle {
        let avail_w = bounds.width.max(1.0);
        let avail_h = bounds.height.max(1.0);
        #[allow(clippy::cast_precision_loss)]
        let nat_w = self.lb.natural_w.max(1) as f32;
        #[allow(clippy::cast_precision_loss)]
        let nat_h = self.lb.natural_h.max(1) as f32;

        // Edge-to-edge proportional fit along the limiting axis (100% zoom = touches window border!)
        let fit_scale = (avail_w / nat_w).min(avail_h / nat_h);
        let z = self.lb.zoom.max(1.0);
        let draw_w = (nat_w * fit_scale * z).max(1.0);
        let draw_h = (nat_h * fit_scale * z).max(1.0);

        let max_pan_x = ((draw_w - avail_w) * 0.5).max(0.0);
        let max_pan_y = ((draw_h - avail_h) * 0.5).max(0.0);
        let cx = avail_w * 0.5 + self.lb.pan_x.clamp(-max_pan_x, max_pan_x);
        let cy = avail_h * 0.5 + self.lb.pan_y.clamp(-max_pan_y, max_pan_y);

        Rectangle {
            x: cx - draw_w * 0.5,
            y: cy - draw_h * 0.5,
            width: draw_w,
            height: draw_h,
        }
    }

    /// Computes the current animated rectangle interpolating smoothly between the exact chat
    /// thumbnail `origin_rect` (`t = 0.0`) and `compute_target_rect` (`t = 1.0`).
    fn compute_animated_rect(&self, bounds: Rectangle) -> Rectangle {
        let t = self.open_t.clamp(0.0, 1.0);
        let target_rect = self.compute_target_rect(bounds);
        if t >= 0.998 {
            return target_rect;
        }
        #[allow(clippy::cast_precision_loss)]
        let nat_w = self.lb.natural_w.max(1) as f32;
        #[allow(clippy::cast_precision_loss)]
        let nat_h = self.lb.natural_h.max(1) as f32;

        let start_rect = if let Some(orig) = self.lb.origin_rect {
            let fit = (orig.width / nat_w).min(orig.height / nat_h);
            let sw = (nat_w * fit).max(24.0);
            let sh = (nat_h * fit).max(24.0);
            Rectangle {
                x: orig.x + (orig.width - sw) * 0.5,
                y: orig.y + (orig.height - sh) * 0.5,
                width: sw,
                height: sh,
            }
        } else {
            let scale0 = 0.72_f32;
            let sw = (target_rect.width * scale0).max(64.0);
            let sh = (target_rect.height * scale0).max(40.0);
            Rectangle {
                x: target_rect.x + (target_rect.width - sw) * 0.5,
                y: target_rect.y + (target_rect.height - sh) * 0.5,
                width: sw,
                height: sh,
            }
        };

        Rectangle {
            x: start_rect.x + (target_rect.x - start_rect.x) * t,
            y: start_rect.y + (target_rect.y - start_rect.y) * t,
            width: (start_rect.width + (target_rect.width - start_rect.width) * t).max(16.0),
            height: (start_rect.height + (target_rect.height - start_rect.height) * t).max(16.0),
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
            // Mouse wheel ALWAYS zooms in/out (clamped >= 100%) — NEVER scrolls!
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
                    return (canvas::event::Status::Captured, None);
                }
            }
            // Left-click inside zoomed image pans; left-click OUTSIDE image closes smoothly back to chat!
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    let img_rect = self.compute_animated_rect(bounds);
                    if img_rect.contains(pos) {
                        if self.lb.zoom > 1.005 {
                            drag.dragging = true;
                            drag.last_pos = Some(pos);
                        }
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
                            msg_id: self.lb.source_msg_id.clone(),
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
            let img_rect = self.compute_animated_rect(bounds);
            if img_rect.contains(pos) {
                if self.lb.zoom > 1.005 {
                    return mouse::Interaction::Grab;
                }
                return mouse::Interaction::default();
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
        let t = self.open_t.clamp(0.0, 1.0);

        // 0. Pure cinema black backdrop fading smoothly 0% -> 100% on open (and reverse on close)
        frame.fill_rectangle(
            Point::ORIGIN,
            bounds.size(),
            Color::from_rgba(0.0, 0.0, 0.0, t),
        );

        let img_rect = self.compute_animated_rect(bounds);

        if t < 0.995 {
            // Subtle elevation shadow beneath the flying image during hero-morph flight
            let lift = (1.0 - t).clamp(0.0, 1.0);
            let glow_rect = Path::rectangle(
                Point::new(img_rect.x - 6.0 * lift, img_rect.y + 6.0 * lift),
                Size::new(
                    img_rect.width + 12.0 * lift,
                    img_rect.height + 12.0 * lift,
                ),
            );
            frame.fill(&glow_rect, Color::from_rgba(0.0, 0.0, 0.0, 0.42 * lift));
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
        } else if self.lb.file_path.exists() {
            if is_svg {
                let handle = svg::Handle::from_path(&self.lb.file_path);
                frame.draw_svg(img_rect, &handle);
            } else {
                let handle = iced_image::Handle::from_path(&self.lb.file_path);
                frame.draw_image(img_rect, &handle);
            }
        }

        vec![frame.into_geometry()]
    }
}

/// Renders a live call screen share or webcam in full-window cinema mode with mouse-wheel zoom,
/// left-click drag-to-pan, and—whenever the participant shares both screen and webcam—an
/// interactive floating Picture-in-Picture (PiP) window with Discord-style drag inertia, corner
/// gravity snapping, live resizing, visibility toggle, and 1-click fullscreen <-> PiP swapping.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn render_call_fullscreen_overlay(state: &EchoUiState) -> Option<Element<'_, EchoUiMessage>> {
    let target = state.call_fullscreen_video.as_ref()?;

    // Resolve primary stream + optional paired stream (camera + screen of the same participant)
    let (base_title, base_meta, base_frame, pair_title, pair_meta, pair_frame): (
        String,
        Option<String>,
        Option<&LiveVideoFrame>,
        String,
        Option<String>,
        Option<&LiveVideoFrame>,
    ) = match target {
        CallFullscreenTarget::LocalWebcam => (
            state.tr("Tu Cámara HD", "Your HD Camera").to_owned(),
            None,
            state.local_webcam_frame.as_ref(),
            state.tr("Tu Pantalla", "Your Screen").to_owned(),
            None,
            state.local_screen_frame.as_ref(),
        ),
        CallFullscreenTarget::LocalScreen => {
            let live_fps = state
                .screen_capture
                .as_ref()
                .map_or(state.device_config.fps, |s| s.measured_fps());
            let (ew, eh) = (
                state.device_config.res_captura_ancho,
                state.device_config.res_captura_alto,
            );
            (
                state.tr("Tu Pantalla", "Your Screen").to_owned(),
                Some(format!(
                    "{ew}×{eh} · {live_fps} FPS · {} Mbps",
                    state.device_config.bitrate_mbps,
                )),
                state.local_screen_frame.as_ref(),
                state.tr("Tu Cámara HD", "Your HD Camera").to_owned(),
                None,
                state.local_webcam_frame.as_ref(),
            )
        }
        CallFullscreenTarget::RemoteWebcam(uid) => {
            let name = state
                .spatial_avatars
                .iter()
                .find(|p| p.user_id == *uid)
                .map_or_else(|| state.tr("Participante", "Participant"), |p| p.nombre.as_str());
            let (cam_t, scr_t) = if state.language == crate::i18n::AppLanguage::Es {
                (format!("Cámara de {name}"), format!("Pantalla de {name}"))
            } else {
                (format!("{name}'s Camera"), format!("{name}'s Screen"))
            };
            (
                cam_t,
                None,
                state.remote_webcam_frames.get(uid),
                scr_t,
                None,
                state.remote_screen_frames.get(uid),
            )
        }
        CallFullscreenTarget::RemoteScreen(uid) => {
            let name = state
                .spatial_avatars
                .iter()
                .find(|p| p.user_id == *uid)
                .map_or_else(|| state.tr("Participante", "Participant"), |p| p.nombre.as_str());
            let live_frame = state.remote_screen_frames.get(uid);
            let fallback_preview = state
                .remote_screen_tiles
                .get(uid)
                .and_then(|t| t.preview_frame.as_ref());
            let meta = if let Some(f) = live_frame {
                let dec_fps = state
                    .remote_video_decoder
                    .all_stream_telemetry()
                    .get(uid)
                    .map(|d| d.decoded_fps)
                    .unwrap_or(0);
                if dec_fps > 0 {
                    Some(format!("{}×{} · {dec_fps} FPS", f.width, f.height))
                } else {
                    Some(format!("{}×{}", f.width, f.height))
                }
            } else {
                Some(state.tr("Sincronizando vídeo...", "Syncing video...").to_owned())
            };
            let (scr_t, cam_t) = if state.language == crate::i18n::AppLanguage::Es {
                (format!("Pantalla de {name}"), format!("Cámara de {name}"))
            } else {
                (format!("{name}'s Screen"), format!("{name}'s Camera"))
            };
            (
                scr_t,
                meta,
                live_frame.or(fallback_preview),
                cam_t,
                None,
                state.remote_webcam_frames.get(uid),
            )
        }
    };

    let stream_still_active = match target {
        CallFullscreenTarget::LocalWebcam => state.webcam_capture.is_some(),
        CallFullscreenTarget::LocalScreen => state.screen_capture.is_some(),
        CallFullscreenTarget::RemoteWebcam(uid) => state
            .spatial_avatars
            .iter()
            .any(|p| p.user_id == *uid && p.has_camera),
        CallFullscreenTarget::RemoteScreen(uid) => {
            state.remote_screen_tiles.contains_key(uid)
                || state
                    .spatial_avatars
                    .iter()
                    .any(|p| p.user_id == *uid && p.is_sharing_screen)
        }
    };

    let has_paired_stream = base_frame.is_some() && pair_frame.is_some();
    let (title, meta_badge, main_frame, pip_frame) = if has_paired_stream && state.call_pip.swapped
    {
        (pair_title, pair_meta, pair_frame, base_frame)
    } else {
        (base_title, base_meta, base_frame, pair_frame)
    };

    let is_muted = state
        .spatial_avatars
        .iter()
        .find(|p| p.user_id == state.local_user.id)
        .is_some_and(|p| p.is_muted);
    let zoom_pct = (state.call_fullscreen_zoom.max(1.0) * 100.0).round();

    let hud_surface = Color::from_rgb(0.072, 0.076, 0.098);
    let hud_divider = move || -> Element<'_, EchoUiMessage> {
        container(Space::with_width(Length::Fixed(1.0)))
            .width(Length::Fixed(1.0))
            .height(Length::Fixed(20.0))
            .style(move |_theme| iced::widget::container::Style {
                background: Some(iced::Background::Color(composite_over(
                    hud_surface,
                    Color::WHITE,
                    0.12,
                ))),
                ..iced::widget::container::Style::default()
            })
            .into()
    };

    // Row 1: Stream identity pill + live telemetry badge + optional PiP cluster + clean hide chevron
    let mut header_line = row![
        container(Icon::ScreenShare.view(13.0, ACCENT_RESONANCE_CYAN))
            .width(Length::Fixed(26.0))
            .height(Length::Fixed(26.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_theme| {
                let bg = composite_over(hud_surface, ACCENT_RESONANCE_CYAN, 0.14);
                iced::widget::container::Style {
                    background: Some(iced::Background::Color(bg)),
                    border: iced::Border {
                        radius: 13.0.into(),
                        width: 1.0,
                        color: composite_over(bg, ACCENT_RESONANCE_CYAN, 0.34),
                    },
                    ..iced::widget::container::Style::default()
                }
            }),
        Space::with_width(8),
        text(title).size(13).color(Color::WHITE),
    ]
    .align_y(Alignment::Center);

    if let Some(meta) = meta_badge {
        header_line = header_line.push(Space::with_width(8)).push(
            container(text(meta).size(10).color(TEXT_MUTED))
                .padding([3, 9])
                .style(move |_theme| {
                    let bg = Color::from_rgb(0.102, 0.108, 0.142);
                    iced::widget::container::Style {
                        background: Some(iced::Background::Color(bg)),
                        border: iced::Border {
                            radius: 999.0.into(),
                            width: 1.0,
                            color: composite_over(bg, Color::WHITE, 0.10),
                        },
                        ..iced::widget::container::Style::default()
                    }
                }),
        );
    }

    if has_paired_stream {
        header_line = header_line
            .push(Space::with_width(10))
            .push(hud_divider())
            .push(Space::with_width(8))
            .push(
                row![
                    button(
                        row![
                            Icon::Swap.view(11.0, ACCENT_RESONANCE_CYAN),
                            Space::with_width(4),
                            text(state.tr("Intercambiar", "Swap")).size(10),
                        ]
                        .align_y(Alignment::Center),
                    )
                    .padding([4, 9])
                    .style(subtle_pill_button_style(state.call_pip.swapped))
                    .on_press(EchoUiMessage::SwapFullscreenAndPip),
                    button(
                        row![
                            if state.call_pip.hidden {
                                Icon::Eye.view(11.0, INDIGO_400)
                            } else {
                                Icon::EyeOff.view(11.0, TEXT_MUTED)
                            },
                            Space::with_width(4),
                            text(if state.call_pip.hidden {
                                state.tr("Mostrar PiP", "Show PiP")
                            } else {
                                state.tr("Ocultar PiP", "Hide PiP")
                            })
                            .size(10),
                        ]
                        .align_y(Alignment::Center),
                    )
                    .padding([4, 9])
                    .style(subtle_pill_button_style(!state.call_pip.hidden))
                    .on_press(EchoUiMessage::TogglePipHidden),
                    button(text("PiP −").size(10))
                        .padding([4, 7])
                        .style(subtle_pill_button_style(false))
                        .on_press(EchoUiMessage::PipResizeTo(state.call_pip.width_px - 44.0)),
                    button(text("PiP +").size(10))
                        .padding([4, 7])
                        .style(subtle_pill_button_style(false))
                        .on_press(EchoUiMessage::PipResizeTo(state.call_pip.width_px + 44.0)),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            );
    }

    let hide_banner_btn = button(
        container(Icon::ChevronUp.view(14.0, TEXT_PRIMARY))
            .width(Length::Fixed(34.0))
            .height(Length::Fixed(24.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .padding(0)
    .style(move |_theme, status| {
        let hovered = matches!(status, iced::widget::button::Status::Hovered);
        let pressed = matches!(status, iced::widget::button::Status::Pressed);
        let bg = if pressed {
            Color::from_rgb(0.15, 0.17, 0.27)
        } else if hovered {
            Color::from_rgb(0.125, 0.145, 0.225)
        } else {
            Color::from_rgb(0.102, 0.108, 0.142)
        };
        iced::widget::button::Style {
            background: Some(iced::Background::Color(bg)),
            text_color: Color::WHITE,
            border: iced::Border {
                radius: 12.0.into(),
                width: 1.0,
                color: if hovered {
                    composite_over(bg, ACCENT_RESONANCE_CYAN, 0.65)
                } else {
                    composite_over(bg, Color::WHITE, 0.12)
                },
            },
            shadow: iced::Shadow::default(),
        }
    })
    .on_press(EchoUiMessage::SetCallFullscreenBannerVisible(false));

    header_line = header_line
        .push(Space::with_width(14))
        .push(hide_banner_btn);

    // Row 2: Cleanly grouped floating dock controls
    // Group A: Zoom capsule (− | 100% | +) with true concentric full-pill inner buttons (`r = 999`)
    // matching the outer capsule curvature cleanly at every corner!
    let zoom_capsule_bg = Color::from_rgb(0.095, 0.100, 0.132);
    let zoom_pill_btn_style = move |is_active: bool| {
        move |_theme: &Theme, status: iced::widget::button::Status| {
            let hovered = matches!(status, iced::widget::button::Status::Hovered);
            let pressed = matches!(status, iced::widget::button::Status::Pressed);
            let disabled = matches!(status, iced::widget::button::Status::Disabled);
            let bg = if disabled {
                Color::from_rgb(0.088, 0.092, 0.120)
            } else if pressed {
                composite_over(zoom_capsule_bg, INDIGO_400, 0.28)
            } else if is_active {
                composite_over(
                    zoom_capsule_bg,
                    INDIGO_400,
                    if hovered { 0.30 } else { 0.20 },
                )
            } else if hovered {
                Color::from_rgb(0.145, 0.152, 0.205)
            } else {
                Color::from_rgb(0.118, 0.124, 0.162)
            };
            let border_col = if disabled {
                composite_over(bg, Color::WHITE, 0.05)
            } else if is_active {
                composite_over(bg, INDIGO_400, 0.45)
            } else if hovered {
                composite_over(bg, Color::WHITE, 0.18)
            } else {
                composite_over(bg, Color::WHITE, 0.10)
            };
            iced::widget::button::Style {
                background: Some(iced::Background::Color(bg)),
                text_color: if disabled {
                    TEXT_MUTED
                } else {
                    Color::WHITE
                },
                border: iced::Border {
                    radius: 999.0.into(),
                    width: 1.0,
                    color: border_col,
                },
                shadow: iced::Shadow::default(),
            }
        }
    };

    let can_zoom_out = state.call_fullscreen_zoom > 1.001;
    let zoom_out_btn = {
        let b = button(
            container(text("−").size(13))
                .width(Length::Fixed(28.0))
                .height(Length::Fixed(26.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .padding(0)
        .style(zoom_pill_btn_style(false));
        if can_zoom_out {
            b.on_press(EchoUiMessage::ZoomCallFullscreen(-0.25))
        } else {
            b
        }
    };
    let zoom_group = container(
        row![
            zoom_out_btn,
            button(
                container(text(format!("{zoom_pct:.0}%")).size(11))
                    .height(Length::Fixed(26.0))
                    .padding([0, 10])
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .padding(0)
            .style(zoom_pill_btn_style(can_zoom_out))
            .on_press(EchoUiMessage::ResetCallFullscreenZoom),
            button(
                container(text("+").size(13))
                    .width(Length::Fixed(28.0))
                    .height(Length::Fixed(26.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .padding(0)
            .style(zoom_pill_btn_style(false))
            .on_press(EchoUiMessage::ZoomCallFullscreen(0.25)),
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .padding(3)
    .style(move |_theme| iced::widget::container::Style {
        background: Some(iced::Background::Color(zoom_capsule_bg)),
        border: iced::Border {
            radius: 999.0.into(),
            width: 1.0,
            color: composite_over(zoom_capsule_bg, Color::WHITE, 0.11),
        },
        ..iced::widget::container::Style::default()
    });

    // Group B: Audio & Call Mic controls
    let mut audio_group = row![].spacing(5).align_y(Alignment::Center);
    if let CallFullscreenTarget::RemoteScreen(uid) = target {
        let tile_st = state.remote_screen_tiles.get(uid);
        let stream_muted = tile_st.is_some_and(|t| t.audio_muted);
        let stream_vol = tile_st.map_or(100.0, |t| t.audio_volume_pct);
        audio_group = audio_group.push(
            button(
                row![
                    if stream_muted {
                        Icon::VolumeOff.view(12.0, ACCENT_CRIMSON)
                    } else {
                        Icon::Volume.view(12.0, ACCENT_EMERALD_SYNC)
                    },
                    Space::with_width(4),
                    text(if stream_muted {
                        state.tr("Silenciado", "Muted").to_owned()
                    } else {
                        format!("{} {stream_vol:.0}%", state.tr("Directo", "Stream"))
                    })
                    .size(11),
                ]
                .align_y(Alignment::Center),
            )
            .padding([6, 10])
            .style(if stream_muted {
                danger_pill_button_style
            } else {
                subtle_pill_button_style_inactive
            })
            .on_press(EchoUiMessage::ToggleRemoteScreenAudioMute(uid.clone())),
        );
    }
    audio_group = audio_group
        .push(
            button(
                row![
                    if is_muted {
                        Icon::MicOff.view(12.0, ACCENT_HARMONIC_AMBER)
                    } else {
                        Icon::Mic.view(12.0, ACCENT_EMERALD_SYNC)
                    },
                    Space::with_width(4),
                    text(if is_muted { "Mute" } else { "Mic" }).size(11),
                ]
                .align_y(Alignment::Center),
            )
            .padding([6, 10])
            .style(subtle_pill_button_style(!is_muted))
            .on_press(EchoUiMessage::ToggleLocalMute),
        )
        .push(
            button(
                row![
                    if state.is_deafened {
                        Icon::HeadphonesOff.view(12.0, ACCENT_CRIMSON)
                    } else {
                        Icon::Headphones.view(12.0, ACCENT_EMERALD_SYNC)
                    },
                    Space::with_width(4),
                    text(if state.is_deafened {
                        state.tr("Ensordecido", "Deafened")
                    } else {
                        "Audio"
                    })
                    .size(11),
                ]
                .align_y(Alignment::Center),
            )
            .padding([6, 10])
            .style(if state.is_deafened {
                danger_pill_button_style
            } else {
                subtle_pill_button_style_inactive
            })
            .on_press(EchoUiMessage::ToggleLocalDeafen),
        );

    // Group C: View, Stats & Stream lifecycle
    let mut view_group = row![
        button(
            row![
                Icon::Sliders.view(
                    12.0,
                    if state.show_stream_stats_overlay {
                        ACCENT_EMERALD_SYNC
                    } else {
                        TEXT_MUTED
                    },
                ),
                Space::with_width(4),
                text("Stats").size(11),
            ]
            .align_y(Alignment::Center),
        )
        .padding([6, 10])
        .style(subtle_pill_button_style(state.show_stream_stats_overlay))
        .on_press(EchoUiMessage::ToggleStreamStatsOverlay),
        button(
            row![
                if state.call_os_fullscreen {
                    Icon::Minimize.view(12.0, ACCENT_EMERALD_SYNC)
                } else {
                    Icon::Maximize.view(12.0, ACCENT_RESONANCE_CYAN)
                },
                Space::with_width(4),
                text(if state.call_os_fullscreen {
                    state.tr("Ventana", "Windowed")
                } else {
                    state.tr("Pantalla total", "Fullscreen")
                })
                .size(11),
            ]
            .align_y(Alignment::Center),
        )
        .padding([6, 10])
        .style(subtle_pill_button_style(state.call_os_fullscreen))
        .on_press(EchoUiMessage::ToggleCallOsFullscreen),
    ]
    .spacing(5)
    .align_y(Alignment::Center);

    if let CallFullscreenTarget::RemoteScreen(uid) = target {
        view_group = view_group.push(
            button(
                row![
                    Icon::EyeOff.view(12.0, ACCENT_HARMONIC_AMBER),
                    Space::with_width(4),
                    text(state.tr("Dejar de ver", "Stop watching")).size(11),
                ]
                .align_y(Alignment::Center),
            )
            .padding([6, 10])
            .style(subtle_pill_button_style(false))
            .on_press(EchoUiMessage::UnwatchRemoteScreen(uid.clone())),
        );
    }

    // Group D: Exit Fullscreen & Hangup Call
    let exit_group = row![
        button(
            row![
                Icon::Close.view(12.0, ACCENT_RESONANCE_CYAN),
                Space::with_width(5),
                text(state.tr("Salir", "Exit")).size(11),
            ]
            .align_y(Alignment::Center),
        )
        .padding([6, 12])
        .style(subtle_pill_button_style(true))
        .on_press(EchoUiMessage::CloseCallVideoFullscreen),
        button(
            row![
                Icon::PhoneOff.view(12.0, ACCENT_CRIMSON),
                Space::with_width(5),
                text(state.tr("Colgar", "Leave")).size(11),
            ]
            .align_y(Alignment::Center),
        )
        .padding([6, 12])
        .style(danger_pill_button_style)
        .on_press(EchoUiMessage::HangupActiveCall),
    ]
    .spacing(5)
    .align_y(Alignment::Center);

    let controls_row = row![
        zoom_group,
        hud_divider(),
        audio_group,
        hud_divider(),
        view_group,
        hud_divider(),
        exit_group,
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let open_t = state.call_fs_zoom_spring.value().clamp(0.0, 1.0);
    if state.call_fs_closing && open_t <= 0.003 {
        return None;
    }

    // 100% opaque centered top HUD capsule with crisp pre-composited border (zero corner aliasing)
    let compact_banner = container(
        column![header_line, controls_row]
            .spacing(8)
            .align_x(Alignment::Center),
    )
    .padding([10, 14])
    .width(Length::Shrink)
    .style(move |_theme| iced::widget::container::Style {
        background: Some(iced::Background::Color(hud_surface)),
        text_color: Some(TEXT_PRIMARY),
        border: iced::Border {
            radius: 18.0.into(),
            width: 1.0,
            color: composite_over(hud_surface, Color::WHITE, 0.14),
        },
        shadow: iced::Shadow::default(),
    });

    let banner_fade = ((open_t - 0.12) / 0.88).clamp(0.0, 1.0);
    let banner_overlay = EdgeSlideOverlay::new(
        compact_banner,
        EdgeSlideAnchor::TopCenter { pad_y: 12.0 },
        state.call_fs_banner_spring.value() * banner_fade,
    );

    // Top-edge reveal chevron (`⌄`): drops down with bounce when cursor approaches top edge while banner is hidden.
    // 100% opaque pre-composited fill & border for razor-sharp anti-aliased pill edges.
    let reveal_chevron_btn = button(
        container(Icon::ChevronDown.view(16.0, Color::WHITE))
            .width(Length::Fixed(52.0))
            .height(Length::Fixed(28.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .padding(0)
    .style(|_theme, status| {
        let hovered = matches!(status, iced::widget::button::Status::Hovered);
        let pressed = matches!(status, iced::widget::button::Status::Pressed);
        let bg = if pressed {
            Color::from_rgb(0.15, 0.17, 0.27)
        } else if hovered {
            Color::from_rgb(0.115, 0.135, 0.215)
        } else {
            Color::from_rgb(0.082, 0.088, 0.122)
        };
        let border_col = if hovered {
            composite_over(bg, ACCENT_RESONANCE_CYAN, 0.72)
        } else {
            composite_over(bg, Color::WHITE, 0.18)
        };
        iced::widget::button::Style {
            background: Some(iced::Background::Color(bg)),
            text_color: Color::WHITE,
            border: iced::Border {
                radius: 14.0.into(),
                width: 1.0,
                color: border_col,
            },
            shadow: iced::Shadow::default(),
        }
    })
    .on_press(EchoUiMessage::SetCallFullscreenBannerVisible(true));

    let mut top_chevron_overlay = EdgeSlideOverlay::new(
        reveal_chevron_btn,
        EdgeSlideAnchor::TopCenter { pad_y: 10.0 },
        state.call_fs_top_chevron_spring.value(),
    );
    if !state.call_fs_banner_visible {
        top_chevron_overlay = top_chevron_overlay.with_hover_trigger(
            EdgeHoverZone::Top {
                enter_px: 48.0,
                leave_px: 78.0,
            },
            state.call_fs_top_hover,
            EchoUiMessage::SetCallFullscreenTopEdgeHover,
        );
    }

    let remote_stream_ctx = match target {
        CallFullscreenTarget::RemoteScreen(uid) => {
            let peer_name = state
                .spatial_avatars
                .iter()
                .find(|p| p.user_id == *uid)
                .map_or_else(|| "Participante".to_owned(), |p| p.nombre.clone());
            Some((uid.clone(), peer_name))
        }
        _ => None,
    };

    let has_video_frame = main_frame.is_some();
    let video_body: Element<'_, EchoUiMessage> = if let Some(frame) = main_frame {
        container(
            Canvas::new(CallVideoFullscreenCanvas {
                frame,
                pip_frame,
                pip: state.call_pip,
                zoom: state.call_fullscreen_zoom.max(1.0),
                pan_x: state.call_fullscreen_pan_x,
                pan_y: state.call_fullscreen_pan_y,
                open_t,
                origin_rect: state.call_fs_origin_rect,
                remote_stream_ctx,
            })
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .clip(true)
        .into()
    } else if stream_still_active {
        container(
            column![
                Icon::Video.view(36.0, ACCENT_RESONANCE_CYAN),
                text(state.tr(
                    "Conectando vídeo de la transmisión...",
                    "Connecting stream video..."
                ))
                .size(14)
                .color(TEXT_PRIMARY),
                text(state.tr(
                    "Sincronizando fotograma clave con el emisor...",
                    "Syncing keyframe with broadcaster..."
                ))
                .size(12)
                .color(TEXT_MUTED),
                button(text(state.tr("Volver a la llamada", "Back to call")).size(12))
                    .padding([8, 16])
                    .style(subtle_pill_button_style(true))
                    .on_press(EchoUiMessage::CloseCallVideoFullscreen),
            ]
            .spacing(10)
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into()
    } else {
        container(
            column![
                Icon::Video.view(36.0, TEXT_MUTED),
                text(state.tr(
                    "Esta transmisión ya no está activa.",
                    "This stream is no longer active."
                ))
                .size(14)
                .color(TEXT_MUTED),
                button(text(state.tr("Volver a la llamada", "Back to call")).size(12))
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

    let focus_remote_uid = match target {
        CallFullscreenTarget::RemoteScreen(uid) => Some(uid.as_str()),
        _ => None,
    };
    let mut fs_stack = stack![video_body, banner_overlay, top_chevron_overlay]
        .width(Length::Fill)
        .height(Length::Fill);
    if let Some(stats_hud) =
        crate::views::spatial_room::render_stream_stats_overlay(state, focus_remote_uid)
    {
        fs_stack = fs_stack.push(stats_hud);
    }

    let stage_bg = if has_video_frame {
        Color::TRANSPARENT
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, open_t)
    };
    Some(OpaqueStageBarrier::new(fs_stack, stage_bg).into())
}

#[derive(Default)]
enum CallFullscreenDragMode {
    #[default]
    Idle,
    PanMain {
        last_pos: Point,
    },
    DragPip {
        offset_x: f32,
        offset_y: f32,
        last_x: f32,
        last_y: f32,
        last_time: Instant,
        vx: f32,
        vy: f32,
    },
    ResizePip {
        start_cursor_x: f32,
        start_width: f32,
    },
}

#[derive(Default)]
struct CallFullscreenCanvasState {
    mode: CallFullscreenDragMode,
}

struct CallVideoFullscreenCanvas<'a> {
    frame: &'a LiveVideoFrame,
    pip_frame: Option<&'a LiveVideoFrame>,
    pip: CallPipState,
    zoom: f32,
    pan_x: f32,
    pan_y: f32,
    open_t: f32,
    origin_rect: Option<Rectangle>,
    remote_stream_ctx: Option<(String, String)>,
}

impl CallVideoFullscreenCanvas<'_> {
    fn compute_video_rect(&self, bounds: Rectangle) -> Rectangle {
        let avail_w = bounds.width.max(1.0);
        let avail_h = bounds.height.max(1.0);
        #[allow(clippy::cast_precision_loss)]
        let nat_w = self.frame.width.max(1) as f32;
        #[allow(clippy::cast_precision_loss)]
        let nat_h = self.frame.height.max(1) as f32;

        // Edge-to-edge proportional fit along the limiting axis (100% zoom = exact full frame!)
        let fit_scale = (avail_w / nat_w).min(avail_h / nat_h);
        let z = self.zoom.max(1.0);
        let draw_w = (nat_w * fit_scale * z).max(1.0);
        let draw_h = (nat_h * fit_scale * z).max(1.0);

        let max_pan_x = ((draw_w - avail_w) * 0.5).max(0.0);
        let max_pan_y = ((draw_h - avail_h) * 0.5).max(0.0);
        let cx = avail_w * 0.5 + self.pan_x.clamp(-max_pan_x, max_pan_x);
        let cy = avail_h * 0.5 + self.pan_y.clamp(-max_pan_y, max_pan_y);

        Rectangle {
            x: cx - draw_w * 0.5,
            y: cy - draw_h * 0.5,
            width: draw_w,
            height: draw_h,
        }
    }

    fn compute_pip_rect(&self, bounds: Rectangle) -> Option<Rectangle> {
        let pf = self.pip_frame?;
        if self.pip.hidden {
            return None;
        }
        #[allow(clippy::cast_precision_loss)]
        let aspect = (pf.width.max(1) as f32 / pf.height.max(1) as f32).clamp(0.75, 2.5);
        let max_w = (bounds.width * 0.45).clamp(180.0, 520.0);
        let pip_w = self.pip.width_px.clamp(160.0, max_w);
        let pip_h = (pip_w / aspect).clamp(90.0, (bounds.height * 0.45).max(110.0));

        let (x, y) = if self.pip.initialized && (self.pip.dragging || self.pip.is_animating()) {
            (
                self.pip
                    .spring_x
                    .value()
                    .clamp(8.0, (bounds.width - pip_w - 8.0).max(8.0)),
                self.pip
                    .spring_y
                    .value()
                    .clamp(8.0, (bounds.height - pip_h - 8.0).max(8.0)),
            )
        } else {
            CallPipState::snap_target_for_corner(
                self.pip.corner,
                bounds.width,
                bounds.height,
                pip_w,
                pip_h,
            )
        };

        Some(Rectangle {
            x,
            y,
            width: pip_w,
            height: pip_h,
        })
    }

    fn pip_resize_handle_rect(pip_rect: Rectangle) -> Rectangle {
        let sz = 22.0_f32;
        Rectangle {
            x: pip_rect.x + pip_rect.width - sz,
            y: pip_rect.y + pip_rect.height - sz,
            width: sz,
            height: sz,
        }
    }
}

impl canvas::Program<EchoUiMessage> for CallVideoFullscreenCanvas<'_> {
    type State = CallFullscreenCanvasState;

    fn update(
        &self,
        state: &mut Self::State,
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
                    return (canvas::event::Status::Captured, None);
                }
            }
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    if let Some(pip_rect) = self.compute_pip_rect(bounds) {
                        if Self::pip_resize_handle_rect(pip_rect).contains(pos) {
                            state.mode = CallFullscreenDragMode::ResizePip {
                                start_cursor_x: pos.x,
                                start_width: pip_rect.width,
                            };
                            return (canvas::event::Status::Captured, None);
                        }
                        if pip_rect.contains(pos) {
                            state.mode = CallFullscreenDragMode::DragPip {
                                offset_x: pos.x - pip_rect.x,
                                offset_y: pos.y - pip_rect.y,
                                last_x: pip_rect.x,
                                last_y: pip_rect.y,
                                last_time: Instant::now(),
                                vx: 0.0,
                                vy: 0.0,
                            };
                            return (
                                canvas::event::Status::Captured,
                                Some(EchoUiMessage::PipDragMoved {
                                    x: pip_rect.x,
                                    y: pip_rect.y,
                                }),
                            );
                        }
                    }

                    if self.zoom > 1.005 {
                        state.mode = CallFullscreenDragMode::PanMain { last_pos: pos };
                    }
                    // Always swallow clicks across the full black stage so background UI can NEVER be clicked!
                    return (canvas::event::Status::Captured, None);
                }
            }
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                if cursor.position_in(bounds).is_some() {
                    if let Some((ref uid, ref display_name)) = self.remote_stream_ctx {
                        return (
                            canvas::event::Status::Captured,
                            Some(EchoUiMessage::OpenContextMenu(
                                ContextMenuTarget::RemoteStream {
                                    user_id: uid.clone(),
                                    display_name: display_name.clone(),
                                },
                            )),
                        );
                    }
                    return (canvas::event::Status::Captured, None);
                }
            }
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Middle)) => {
                if cursor.position_in(bounds).is_some() {
                    return (canvas::event::Status::Captured, None);
                }
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    match &mut state.mode {
                        CallFullscreenDragMode::ResizePip {
                            start_cursor_x,
                            start_width,
                        } => {
                            let new_w = (*start_width + (pos.x - *start_cursor_x)).clamp(160.0, 520.0);
                            return (
                                canvas::event::Status::Captured,
                                Some(EchoUiMessage::PipResizeTo(new_w)),
                            );
                        }
                        CallFullscreenDragMode::DragPip {
                            offset_x,
                            offset_y,
                            last_x,
                            last_y,
                            last_time,
                            vx,
                            vy,
                        } => {
                            let new_x = pos.x - *offset_x;
                            let new_y = pos.y - *offset_y;
                            let now = Instant::now();
                            let dt = now.saturating_duration_since(*last_time).as_secs_f32();
                            if dt >= 0.002 {
                                let inst_vx = ((new_x - *last_x) / dt).clamp(-3_200.0, 3_200.0);
                                let inst_vy = ((new_y - *last_y) / dt).clamp(-3_200.0, 3_200.0);
                                *vx = *vx * 0.45 + inst_vx * 0.55;
                                *vy = *vy * 0.45 + inst_vy * 0.55;
                                *last_x = new_x;
                                *last_y = new_y;
                                *last_time = now;
                            }
                            return (
                                canvas::event::Status::Captured,
                                Some(EchoUiMessage::PipDragMoved { x: new_x, y: new_y }),
                            );
                        }
                        CallFullscreenDragMode::PanMain { last_pos } => {
                            let dx = pos.x - last_pos.x;
                            let dy = pos.y - last_pos.y;
                            *last_pos = pos;
                            if dx.abs() > 0.01 || dy.abs() > 0.01 {
                                return (
                                    canvas::event::Status::Captured,
                                    Some(EchoUiMessage::PanCallFullscreen { dx, dy }),
                                );
                            }
                            return (canvas::event::Status::Captured, None);
                        }
                        CallFullscreenDragMode::Idle => {}
                    }
                }
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let prev_mode = std::mem::take(&mut state.mode);
                match prev_mode {
                    CallFullscreenDragMode::DragPip {
                        last_x,
                        last_y,
                        vx,
                        vy,
                        ..
                    } => {
                        return (
                            canvas::event::Status::Captured,
                            Some(EchoUiMessage::PipDragReleased {
                                x: last_x,
                                y: last_y,
                                vx,
                                vy,
                                stage_w: bounds.width,
                                stage_h: bounds.height,
                            }),
                        );
                    }
                    CallFullscreenDragMode::ResizePip { .. }
                    | CallFullscreenDragMode::PanMain { .. } => {
                        return (canvas::event::Status::Captured, None);
                    }
                    CallFullscreenDragMode::Idle => {}
                }
            }
            _ => {}
        }
        (canvas::event::Status::Ignored, None)
    }

    fn mouse_interaction(
        &self,
        state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        match state.mode {
            CallFullscreenDragMode::DragPip { .. } | CallFullscreenDragMode::PanMain { .. } => {
                return mouse::Interaction::Grabbing;
            }
            CallFullscreenDragMode::ResizePip { .. } => {
                return mouse::Interaction::ResizingDiagonallyDown;
            }
            CallFullscreenDragMode::Idle => {}
        }
        if let Some(pos) = cursor.position_in(bounds) {
            if let Some(pip_rect) = self.compute_pip_rect(bounds) {
                if Self::pip_resize_handle_rect(pip_rect).contains(pos) {
                    return mouse::Interaction::ResizingDiagonallyDown;
                }
                if pip_rect.contains(pos) {
                    return mouse::Interaction::Grab;
                }
            }
            if self.zoom > 1.005 {
                return mouse::Interaction::Grab;
            }
        }
        mouse::Interaction::default()
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let t = self.open_t.clamp(0.0, 1.0);

        // 0. Progressive cinema black backdrop fading smoothly from 0% -> 100% during zoom-in (and reverse on exit)
        frame.fill_rectangle(
            Point::ORIGIN,
            bounds.size(),
            Color::from_rgba(0.0, 0.0, 0.0, t),
        );

        // 1. Primary fullscreen video stream zooming smoothly from its exact mosaic tile rect (or gentle centered 72%)
        let target_rect = self.compute_video_rect(bounds);
        let vid_rect = if t >= 0.998 {
            target_rect
        } else {
            #[allow(clippy::cast_precision_loss)]
            let nat_w = self.frame.width.max(1) as f32;
            #[allow(clippy::cast_precision_loss)]
            let nat_h = self.frame.height.max(1) as f32;

            let start_rect = if let Some(orig) = self.origin_rect {
                let fit = (orig.width / nat_w).min(orig.height / nat_h);
                let sw = (nat_w * fit).max(48.0);
                let sh = (nat_h * fit).max(32.0);
                Rectangle {
                    x: orig.x + (orig.width - sw) * 0.5,
                    y: orig.y + (orig.height - sh) * 0.5,
                    width: sw,
                    height: sh,
                }
            } else {
                let scale0 = 0.72_f32;
                let sw = (target_rect.width * scale0).max(64.0);
                let sh = (target_rect.height * scale0).max(40.0);
                Rectangle {
                    x: target_rect.x + (target_rect.width - sw) * 0.5,
                    y: target_rect.y + (target_rect.height - sh) * 0.5,
                    width: sw,
                    height: sh,
                }
            };

            Rectangle {
                x: start_rect.x + (target_rect.x - start_rect.x) * t,
                y: start_rect.y + (target_rect.y - start_rect.y) * t,
                width: (start_rect.width + (target_rect.width - start_rect.width) * t).max(16.0),
                height: (start_rect.height + (target_rect.height - start_rect.height) * t).max(16.0),
            }
        };

        if t < 0.995 {
            // Subtle elevation shadow beneath the zooming stream card before it locks edge-to-edge
            let lift = (1.0 - t).clamp(0.0, 1.0);
            let glow_rect = Path::rectangle(
                Point::new(vid_rect.x - 6.0 * lift, vid_rect.y + 6.0 * lift),
                Size::new(
                    vid_rect.width + 12.0 * lift,
                    vid_rect.height + 12.0 * lift,
                ),
            );
            frame.fill(&glow_rect, Color::from_rgba(0.0, 0.0, 0.0, 0.42 * lift));
        }
        frame.draw_image(vid_rect, &self.frame.handle);

        // 2. Floating interactive Picture-in-Picture (PiP) overlay fading/scaling cleanly into place
        if t > 0.25 {
            if let (Some(pf), Some(pip_rect_full)) = (self.pip_frame, self.compute_pip_rect(bounds)) {
                let pip_t = ((t - 0.25) / 0.75).clamp(0.0, 1.0);
                let pip_s = 0.75 + 0.25 * pip_t;
                let pw = pip_rect_full.width * pip_s;
                let ph = pip_rect_full.height * pip_s;
                let pip_rect = Rectangle {
                    x: pip_rect_full.x + (pip_rect_full.width - pw) * 0.5,
                    y: pip_rect_full.y + (pip_rect_full.height - ph) * 0.5,
                    width: pw,
                    height: ph,
                };
                let shadow_rect = Path::rectangle(
                    Point::new(pip_rect.x - 4.0, pip_rect.y + 4.0),
                    Size::new(pip_rect.width + 8.0, pip_rect.height + 8.0),
                );
                frame.fill(&shadow_rect, Color::from_rgba(0.0, 0.0, 0.0, 0.55 * pip_t));

                frame.draw_image(pip_rect, &pf.handle);

                let pip_border = Path::rectangle(
                    Point::new(pip_rect.x, pip_rect.y),
                    Size::new(pip_rect.width, pip_rect.height),
                );
                frame.stroke(
                    &pip_border,
                    Stroke::default()
                        .with_width(2.0)
                        .with_color(Color::from_rgba(0.506, 0.549, 0.973, 0.72 * pip_t)),
                );

                let gx = pip_rect.x + pip_rect.width;
                let gy = pip_rect.y + pip_rect.height;
                let grip_col = Color::from_rgba(1.0, 1.0, 1.0, 0.75 * pip_t);
                for offset in [6.0_f32, 11.0, 16.0] {
                    let line = Path::line(
                        Point::new(gx - offset, gy - 3.0),
                        Point::new(gx - 3.0, gy - offset),
                    );
                    frame.stroke(&line, Stroke::default().with_width(1.3).with_color(grip_col));
                }
            }
        }

        vec![frame.into_geometry()]
    }
}

fn subtle_pill_button_style_inactive(
    theme: &Theme,
    status: iced::widget::button::Status,
) -> iced::widget::button::Style {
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
