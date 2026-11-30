//! Pure-Rust responsive layout calculator supporting all desktop, ultrawide, portrait,
//! and mobile window dimensions (16:9, 21:9, 32:9, 3:4, 9:16, 1280x720..5120x1440).

/// Coarse layout breakpoint tier derived from the live logical window width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutTier {
    /// Narrow / vertical mobile-like window (`width < 760px`).
    /// Sidebar slides as an animated overlay drawer over the active workspace.
    Compact,
    /// Tablet / 3:4 / half-screen split window (`760px <= width < 1080px`).
    Medium,
    /// Standard desktop 16:9 (`1080px <= width < 1920px`, e.g. 1280x720, 1440x900, 1920x1080).
    Desktop,
    /// Ultrawide 21:9 / 32:9 / HiDPI QHD+ (`width >= 1920px`, e.g. 2560x1440, 3440x1440).
    Ultrawide,
}

/// Precomputed responsive layout metrics for the current window dimensions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResponsiveMetrics {
    /// Current logical window width in pixels.
    pub window_width: f32,
    /// Current logical window height in pixels.
    pub window_height: f32,
    /// Active responsive breakpoint tier.
    pub tier: LayoutTier,
    /// `true` when the sidebar operates as an animated overlay drawer instead of side-by-side.
    pub overlay_sidebar: bool,
    /// `true` when horizontal width is very tight (`< 520px`) requiring ultra-compact headers.
    pub ultra_compact_header: bool,
    /// `true` when multi-column internal views (Calendar M2+M3, 3D Spatial Room) should stack vertically.
    pub stack_split_panels: bool,
    /// Outer vertical padding around the workspace.
    pub outer_pad_v: u16,
    /// Outer horizontal padding around the workspace.
    pub outer_pad_h: u16,
    /// Horizontal gap between the left sidebar island and the right workspace island.
    pub island_gap: f32,
    /// Target expanded width of the left sidebar island in logical pixels.
    pub sidebar_target_width: f32,
    /// Maximum bubble width inside the chat feed so messages never overflow or overstretch.
    pub chat_bubble_max_width: f32,
    /// Optional comfortable reading column max width for the chat stream on ultrawide monitors.
    pub chat_stream_max_width: Option<f32>,
    /// Optional outer workspace max width on extreme super-ultrawide (`32:9` > `2560px`) displays.
    pub workspace_max_width: Option<f32>,
    /// Internal padding inside floating islands.
    pub island_pad_v: u16,
    /// Internal horizontal padding inside floating islands.
    pub island_pad_h: u16,
}

impl ResponsiveMetrics {
    /// Computes adaptive layout metrics from live window `(width, height)` and current
    /// animated sidebar fraction (`sidebar_fraction` in `0.0..=1.0`).
    #[must_use]
    pub fn compute(window_width: f32, window_height: f32, sidebar_fraction: f32) -> Self {
        let w = window_width.max(320.0);
        let h = window_height.max(400.0);

        let tier = if w < 760.0 {
            LayoutTier::Compact
        } else if w < 1080.0 {
            LayoutTier::Medium
        } else if w < 1920.0 {
            LayoutTier::Desktop
        } else {
            LayoutTier::Ultrawide
        };

        let overlay_sidebar = tier == LayoutTier::Compact;
        let ultra_compact_header = w < 520.0;

        let (outer_pad_v, outer_pad_h, island_gap, island_pad_v, island_pad_h) = match tier {
            LayoutTier::Compact => (8, 8, 8.0, 10, 12),
            LayoutTier::Medium => (10, 12, 12.0, 12, 16),
            LayoutTier::Desktop => (14, 16, 16.0, 14, 20),
            LayoutTier::Ultrawide => (16, 20, 18.0, 16, 24),
        };

        let workspace_max_width = if w > 2560.0 { Some(2440.0) } else { None };
        let effective_w = workspace_max_width.map_or(w, |cap| w.min(cap));

        let sidebar_target_width = match tier {
            LayoutTier::Compact => (w - 24.0).clamp(260.0, 340.0),
            LayoutTier::Medium => (effective_w * 0.31).clamp(250.0, 300.0),
            LayoutTier::Desktop => (effective_w * 0.24).clamp(300.0, 350.0),
            LayoutTier::Ultrawide => (effective_w * 0.19).clamp(340.0, 410.0),
        };

        let occupied_sidebar = if overlay_sidebar {
            0.0
        } else {
            (sidebar_target_width + island_gap) * sidebar_fraction.clamp(0.0, 1.0)
        };

        let chat_pane_w = (effective_w - f32::from(outer_pad_h) * 2.0 - occupied_sidebar).max(260.0);
        let stack_split_panels = chat_pane_w < 780.0 || h > w * 1.15;

        let chat_stream_max_width = if chat_pane_w > 1240.0 {
            Some(1120.0)
        } else {
            None
        };

        let stream_w = chat_stream_max_width.map_or(chat_pane_w, |cap| chat_pane_w.min(cap));
        let bubble_ratio = if overlay_sidebar { 0.78 } else { 0.68 };
        let chat_bubble_max_width =
            ((stream_w - 110.0).max(180.0) * bubble_ratio).clamp(200.0, 680.0);

        Self {
            window_width: w,
            window_height: h,
            tier,
            overlay_sidebar,
            ultra_compact_header,
            stack_split_panels,
            outer_pad_v,
            outer_pad_h,
            island_gap,
            sidebar_target_width,
            chat_bubble_max_width,
            chat_stream_max_width,
            workspace_max_width,
            island_pad_v,
            island_pad_h,
        }
    }

    /// Clamps a modal dialog's width so it never overflows narrow or vertical screens.
    #[must_use]
    pub fn modal_width(self, ideal_width: f32) -> f32 {
        ideal_width.min((self.window_width - 28.0).max(280.0))
    }

    /// Clamps a scrollable list inside a modal so modals fit cleanly on 720p and portrait screens.
    #[must_use]
    pub fn modal_scroll_height(self, ideal_height: f32) -> f32 {
        ideal_height.min((self.window_height - 300.0).max(140.0))
    }

    /// Computes a safe preview image width inside chat bubbles for the current viewport.
    #[must_use]
    pub fn attachment_image_width(self) -> f32 {
        (self.chat_bubble_max_width - 40.0).clamp(160.0, 320.0)
    }
}
