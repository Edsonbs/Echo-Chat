//! Strict GPU Viewport Virtualization for message feeds, rich link cards, and animated GIFs.
//!
//! Only elements intersecting the visible viewport (plus a small overscan margin) are
//! instantiated in the `wgpu` scene graph, and animated `GIF` frame decoding is paused
//! for all items outside the visible window.

use std::ops::Range;

/// Viewport state tracking scroll offset and visible item bounds for GPU virtualization.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VirtualViewport {
    /// Current vertical scroll offset in logical pixels.
    pub scroll_offset_px: f32,
    /// Height of the visible viewport container in logical pixels.
    pub viewport_height_px: f32,
    /// Estimated average row height in logical pixels.
    pub estimated_item_height_px: f32,
    /// Number of overscan items to keep warm above and below the viewport.
    pub overscan_items: usize,
}

impl Default for VirtualViewport {
    fn default() -> Self {
        Self {
            scroll_offset_px: 0.0,
            viewport_height_px: 760.0,
            estimated_item_height_px: 84.0,
            overscan_items: 4,
        }
    }
}

impl VirtualViewport {
    /// Computes the index range `start..end` of items that should be instantiated on the GPU.
    #[must_use]
    pub fn visible_range(&self, total_items: usize) -> Range<usize> {
        if total_items == 0 {
            return 0..0;
        }

        let item_h = self.estimated_item_height_px.max(24.0);
        let first_visible = {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let idx = (self.scroll_offset_px.max(0.0) / item_h).floor() as usize;
            idx
        };
        let visible_count = {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let count = (self.viewport_height_px.max(item_h) / item_h).ceil() as usize;
            count
        };

        let start = first_visible.saturating_sub(self.overscan_items).min(total_items);
        let end = (first_visible + visible_count + self.overscan_items).min(total_items);
        start..end
    }

    /// Returns `true` if animated `GIF` or video preview decoding should remain active for `item_index`.
    ///
    /// Off-screen `GIF`s are strictly paused to preserve `< 60-80 MB` RAM and `0%` idle CPU.
    #[must_use]
    pub fn is_gif_decoding_active(&self, item_index: usize, total_items: usize) -> bool {
        let item_h = self.estimated_item_height_px.max(24.0);
        let first_visible = {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let idx = (self.scroll_offset_px.max(0.0) / item_h).floor() as usize;
            idx
        };
        let visible_count = {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let count = (self.viewport_height_px.max(item_h) / item_h).ceil() as usize;
            count
        };

        let end = (first_visible + visible_count).min(total_items);
        item_index >= first_visible && item_index < end
    }
}
