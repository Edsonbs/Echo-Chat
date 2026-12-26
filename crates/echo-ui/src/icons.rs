//! Embedded vector icon library for the Echo Floating Island UI.
//!
//! Renders resolution-independent vector icons via `iced::widget::svg` with safe inner `viewBox`
//! margins (preventing edge clipping during hover scaling) and dedicated 4× MSAA GPU vector
//! [`iced::widget::canvas::Canvas`] renderers for fine-geometry icons ([`Icon::Smile`],
//! [`Icon::Video`]) so they remain razor-sharp at every DPI scale (`100%..200%`), both at rest
//! and on hover, completely immune to `Nearest`-filtered SVG atlas row drops.

use iced::widget::canvas::{self, Canvas, Frame, Geometry, LineCap, LineJoin, Path, Stroke};
use iced::widget::svg;
use iced::{Color, Element, Length, Point, Rectangle, Renderer, Theme};

/// Vector icon catalog for the top floating island, sidebar, chat header, context menus, and modals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    /// Chat bubble icon for messaging view.
    Chat,
    /// Single user icon (1v1 direct chat indicator).
    User,
    /// Multiple users icon (Groups and social bonds view).
    Users,
    /// Calendar / weekly planner view icon.
    Calendar,
    /// Magnifying glass search icon.
    Search,
    /// Sidebar collapse/expand toggle icon.
    SidebarToggle,
    /// Phone / audio call icon.
    Phone,
    /// Video camera icon for AV1 videocalls.
    Video,
    /// Vertical dots / More Options (Group Info & Members).
    MoreVertical,
    /// Paperclip native file explorer attachment icon.
    Paperclip,
    /// Document file icon.
    FileText,
    /// Image / photo icon.
    Image,
    /// Paper plane send message icon.
    Send,
    /// Reply arrow icon.
    Reply,
    /// Plus (`+`) creation icon.
    Plus,
    /// Checkmark accept / selected icon.
    Check,
    /// Close / cancel (`X`) icon.
    Close,
    /// Hash (`#`) tag icon.
    Hash,
    /// Microphone voice note icon.
    Mic,
    /// Screen share monitor icon.
    ScreenShare,
    /// Leave group / exit icon.
    LogOut,
    /// Expel / remove user icon.
    UserMinus,
    /// Add user / friend icon.
    UserPlus,
    /// Edit profile / group pencil icon.
    Edit,
    /// 3D spatial soundwaves icon.
    Spatial3D,
    /// Trash can delete icon.
    Trash,
    /// Clipboard copy icon.
    Copy,
    /// Shield administrator badge icon.
    Shield,
    /// Crown owner badge icon.
    Crown,
    /// Open external file/folder icon.
    FolderOpen,
    /// Speaker volume icon.
    Volume,
    /// Left chevron for calendar month navigation.
    ChevronLeft,
    /// Right chevron for calendar month navigation.
    ChevronRight,
    /// Hardware & DSP settings sliders icon.
    Sliders,
    /// Smiley face icon for the built-in Emoji Picker.
    Smile,
    /// Maximize / enter fullscreen icon.
    Maximize,
    /// Minimize / exit fullscreen icon.
    Minimize,
    /// Download / Save image icon.
    Download,
    /// External link arrow icon.
    ExternalLink,
    /// YouTube brand logo.
    YouTube,
    /// Instagram brand logo.
    Instagram,
    /// TikTok brand logo.
    TikTok,
    /// Twitter / X brand logo.
    TwitterX,
    /// Solid Play triangle for voice notes and media playback.
    Play,
    /// Solid Pause bars for voice notes and media playback.
    Pause,
    /// Muted microphone icon with diagonal slash (user muted themselves).
    MicOff,
    /// Shield with diagonal slash (user was muted for everyone by a group admin/owner).
    ServerMicOff,
    /// Headphones icon (call audio listening active).
    Headphones,
    /// Deafened headphones icon with diagonal slash.
    HeadphonesOff,
    /// Phone hang-up icon.
    PhoneOff,
    /// Downward chevron for styled dropdown menus.
    ChevronDown,
    /// Upward chevron for open styled dropdown menus.
    ChevronUp,
    /// Swap arrows for toggling fullscreen <-> PiP stream positions.
    Swap,
    /// Eye icon (show PiP overlay).
    Eye,
    /// Slashed eye icon (hide PiP overlay).
    EyeOff,
    /// Refresh / re-scan hardware devices icon.
    Refresh,
    /// Right collapsible panel icon (3D spatial stage toggle).
    PanelRight,
    /// Muted speaker icon (distinguishes local "Silenciado para mí" from remote mic mute).
    VolumeOff,
    /// Notification bell icon.
    Bell,
    /// Muted notification bell icon with slash.
    BellOff,
    /// Clock / timer icon for call duration and timeout countdowns.
    Clock,
    /// Envelope icon for email 2FA verification codes.
    Mail,
    /// Warning triangle icon for conflicting NAT / network alerts.
    AlertTriangle,
    /// Settings gear icon for the dedicated top-pill Settings workspace.
    Settings,
    /// Globe icon for language selection (ES / EN).
    Globe,
}

impl Icon {
    /// Returns the raw UTF-8 SVG document bytes for this icon.
    #[must_use]
    pub const fn svg_bytes(self) -> &'static [u8] {
        match self {
            Self::Chat => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/></svg>"#,
            Self::User => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M19 21v-2a4 4 0 0 0-4-4H9a4 4 0 0 0-4 4v2"/><circle cx="12" cy="7" r="4"/></svg>"#,
            Self::Users => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M22 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/></svg>"#,
            Self::Calendar => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="4" rx="2" ry="2"/><line x1="16" x2="16" y1="2" y2="6"/><line x1="8" x2="8" y1="2" y2="6"/><line x1="3" x2="21" y1="10" y2="10"/></svg>"#,
            Self::Search => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="8"/><line x1="21" x2="16.65" y1="21" y2="16.65"/></svg>"#,
            Self::SidebarToggle => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2"/><line x1="9" x2="9" y1="3" y2="21"/></svg>"#,
            Self::Phone => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M22 16.92v3a2 2 0 0 1-2.18 2 19.79 19.79 0 0 1-8.63-3.07 19.5 19.5 0 0 1-6-6 19.79 19.79 0 0 1-3.07-8.67A2 2 0 0 1 4.11 2h3a2 2 0 0 1 2 1.72 12.84 12.84 0 0 0 .7 2.81 2 2 0 0 1-.45 2.11L8.09 9.91a16 16 0 0 0 6 6l1.27-1.27a2 2 0 0 1 2.11-.45 12.84 12.84 0 0 0 2.81.7A2 2 0 0 1 22 16.92z"/></svg>"#,
            Self::Video => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="22 7.5 16 12 22 16.5 22 7.5"/><rect width="13.8" height="13" x="2.2" y="5.5" rx="2.2" ry="2.2"/></svg>"#,
            Self::MoreVertical => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="1"/><circle cx="12" cy="5" r="1"/><circle cx="12" cy="19" r="1"/></svg>"#,
            Self::Paperclip => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m21.44 11.05-9.19 9.19a6 6 0 0 1-8.49-8.49l8.57-8.57A4 4 0 1 1 18 8.84l-8.59 8.57a2 2 0 0 1-2.83-2.83l8.49-8.48"/></svg>"#,
            Self::FileText => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14.5 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7.5L14.5 2z"/><polyline points="14 2 14 8 20 8"/><line x1="16" x2="8" y1="13" y2="13"/><line x1="16" x2="8" y1="17" y2="17"/><line x1="10" x2="8" y1="9" y2="9"/></svg>"#,
            Self::Image => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2" ry="2"/><circle cx="9" cy="9" r="2"/><path d="m21 15-3.086-3.086a2 2 0 0 0-2.828 0L6 21"/></svg>"#,
            Self::Send => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="22" x2="11" y1="2" y2="13"/><polygon points="22 2 15 22 11 13 2 9 22 2"/></svg>"#,
            Self::Reply => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 17 4 12 9 7"/><path d="M20 18v-2a4 4 0 0 0-4-4H4"/></svg>"#,
            Self::Plus => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="12" x2="12" y1="5" y2="19"/><line x1="5" x2="19" y1="12" y2="12"/></svg>"#,
            Self::Check => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="20 6 9 17 4 12"/></svg>"#,
            Self::Close => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="18" x2="6" y1="6" y2="18"/><line x1="6" x2="18" y1="6" y2="18"/></svg>"#,
            Self::Hash => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="4" x2="20" y1="9" y2="9"/><line x1="4" x2="20" y1="15" y2="15"/><line x1="10" x2="8" y1="3" y2="21"/><line x1="16" x2="14" y1="3" y2="21"/></svg>"#,
            Self::Mic => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><line x1="12" x2="12" y1="19" y2="22"/></svg>"#,
            Self::ScreenShare => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="20" height="14" x="2" y="3" rx="2"/><line x1="8" x2="16" y1="21" y2="21"/><line x1="12" x2="12" y1="17" y2="21"/></svg>"#,
            Self::LogOut => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><polyline points="16 17 21 12 16 7"/><line x1="21" x2="9" y1="12" y2="12"/></svg>"#,
            Self::UserMinus => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><line x1="22" x2="16" y1="11" y2="11"/></svg>"#,
            Self::UserPlus => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><line x1="19" x2="19" y1="8" y2="14"/><line x1="22" x2="16" y1="11" y2="11"/></svg>"#,
            Self::Edit => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M17 3a2.85 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z"/></svg>"#,
            Self::Spatial3D => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 10v3"/><path d="M6 6v11"/><path d="M10 3v18"/><path d="M14 8v7"/><path d="M18 5v13"/><path d="M22 10v3"/></svg>"#,
            Self::Trash => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="3 6 5 6 21 6"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6m3 0V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/></svg>"#,
            Self::Copy => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="14" height="14" x="8" y="8" rx="2" ry="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/></svg>"#,
            Self::Shield => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z"/></svg>"#,
            Self::Crown => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m2 4 3 12h14l3-12-6 7-4-7-4 7-6-7zm3 16h14"/></svg>"#,
            Self::FolderOpen => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m6 14 1.45-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.55 6a2 2 0 0 1-1.94 1.5H4a2 2 0 0 1-2-2V5c0-1.1.9-2 2-2h3.93a2 2 0 0 1 1.66.9l.82 1.2a2 2 0 0 0 1.66.9H18a2 2 0 0 1 2 2v2"/></svg>"#,
            Self::Volume => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><path d="M15.54 8.46a5 5 0 0 1 0 7.07"/><path d="M19.07 4.93a10 10 0 0 1 0 14.14"/></svg>"#,
            Self::ChevronLeft => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 18 9 12 15 6"/></svg>"#,
            Self::ChevronRight => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 18 15 12 9 6"/></svg>"#,
            Self::Sliders => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="4" x2="4" y1="21" y2="14"/><line x1="4" x2="4" y1="10" y2="3"/><line x1="12" x2="12" y1="21" y2="12"/><line x1="12" x2="12" y1="8" y2="3"/><line x1="20" x2="20" y1="21" y2="16"/><line x1="20" x2="20" y1="12" y2="3"/><line x1="2" x2="6" y1="14" y2="14"/><line x1="10" x2="14" y1="8" y2="8"/><line x1="18" x2="22" y1="16" y2="16"/></svg>"#,
            Self::Smile => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none"><circle cx="12" cy="12" r="9.5" stroke="currentColor" stroke-width="1.9"/><circle cx="8.8" cy="10" r="1.4" fill="currentColor"/><circle cx="15.2" cy="10" r="1.4" fill="currentColor"/><path d="M8.2 14.2C9.1 16 10.5 16.9 12 16.9C13.5 16.9 14.9 16 15.8 14.2" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"/></svg>"#,
            Self::Maximize => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 3 21 3 21 9"/><polyline points="9 21 3 21 3 15"/><line x1="21" x2="14" y1="3" y2="10"/><line x1="3" x2="10" y1="21" y2="14"/></svg>"#,
            Self::Minimize => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="4 14 10 14 10 20"/><polyline points="20 10 14 10 14 4"/><line x1="14" x2="21" y1="10" y2="3"/><line x1="3" x2="10" y1="21" y2="14"/></svg>"#,
            Self::Download => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" x2="12" y1="15" y2="3"/></svg>"#,
            Self::ExternalLink => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/><polyline points="15 3 21 3 21 9"/><line x1="10" x2="21" y1="14" y2="3"/></svg>"#,
            Self::YouTube => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M23.5 6.2a3.01 3.01 0 0 0-2.12-2.13C19.5 3.5 12 3.5 12 3.5s-7.5 0-9.38.57A3.01 3.01 0 0 0 .5 6.2C0 8.08 0 12 0 12s0 3.92.5 5.8a3.01 3.01 0 0 0 2.12 2.13c1.88.57 9.38.57 9.38.57s7.5 0 9.38-.57a3.01 3.01 0 0 0 2.12-2.13C24 15.92 24 12 24 12s0-3.92-.5-5.8ZM9.6 15.6V8.4l6.24 3.6-6.24 3.6Z"/></svg>"#,
            Self::Instagram => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="20" height="20" x="2" y="2" rx="5" ry="5"/><path d="M16 11.37A4 4 0 1 1 12.63 8 4 4 0 0 1 16 11.37z"/><circle cx="17.5" cy="6.5" r="1" fill="currentColor" stroke="none"/></svg>"#,
            Self::TikTok => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M19.59 6.69a4.83 4.83 0 0 1-3.77-4.25V2h-3.45v13.67a2.89 2.89 0 0 1-2.88 2.5 2.89 2.89 0 0 1-2.89-2.89 2.89 2.89 0 0 1 2.89-2.89c.28 0 .54.04.79.1V9.01a6.27 6.27 0 0 0-.79-.05 6.34 6.34 0 0 0-6.34 6.34 6.34 6.34 0 0 0 6.34 6.34 6.34 6.34 0 0 0 6.33-6.34V8.69a8.18 8.18 0 0 0 4.78 1.52V6.75a4.85 4.85 0 0 1-1.01-.06z"/></svg>"#,
            Self::TwitterX => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M18.244 2.25h3.308l-7.227 8.26 8.502 11.24H16.17l-5.214-6.817L4.99 21.75H1.68l7.73-8.835L1.254 2.25H8.08l4.713 6.231zm-1.161 17.52h1.833L7.084 4.126H5.117z"/></svg>"#,
            Self::Play => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="currentColor" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><polygon points="7 4 20 12 7 20 7 4"/></svg>"#,
            Self::Pause => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="currentColor"><rect x="6" y="4" width="4" height="16" rx="1.2"/><rect x="14" y="4" width="4" height="16" rx="1.2"/></svg>"#,
            Self::MicOff => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="2" x2="22" y1="2" y2="22"/><path d="M18.89 13.23A7.12 7.12 0 0 0 19 12v-2"/><path d="M5 10v2a7 7 0 0 0 12 5"/><path d="M15 9.34V5a3 3 0 0 0-5.68-1.33"/><path d="M9 9v3a3 3 0 0 0 5.12 2.12"/><line x1="12" x2="12" y1="19" y2="22"/></svg>"#,
            Self::ServerMicOff => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M19.7 14a6.9 6.9 0 0 0 .3-2V5l-8-3-3.2 1.2"/><path d="m2 2 20 20"/><path d="M4.7 4.7 4 5v7c0 6 8 10 8 10a20.29 20.29 0 0 0 5.62-4.38"/></svg>"#,
            Self::Headphones => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 14h3a2 2 0 0 1 2 2v3a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a9 9 0 0 1 18 0v7a2 2 0 0 1-2 2h-1a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h3"/></svg>"#,
            Self::HeadphonesOff => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 14h-1.343"/><path d="M9.128 3.47A9 9 0 0 1 21 12v3.343"/><path d="m2 2 20 20"/><path d="M20.414 20.414A2 2 0 0 1 19 21h-1a2 2 0 0 1-2-2v-3"/><path d="M3 14h3a2 2 0 0 1 2 2v3a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a9 9 0 0 1 2.636-6.364"/></svg>"#,
            Self::PhoneOff => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10.68 13.31a16 16 0 0 0 3.41 2.6l1.27-1.27a2 2 0 0 1 2.11-.45 12.84 12.84 0 0 0 2.81.7 2 2 0 0 1 1.72 2v3a2 2 0 0 1-2.18 2 19.79 19.79 0 0 1-8.63-3.07 19.42 19.42 0 0 1-3.33-2.67m-2.67-3.34a19.79 19.79 0 0 1-3.07-8.63A2 2 0 0 1 4.11 2h3a2 2 0 0 1 2 1.72 12.84 12.84 0 0 0 .7 2.81 2 2 0 0 1-.45 2.11L8.09 9.91"/><line x1="22" x2="2" y1="2" y2="22"/></svg>"#,
            Self::ChevronDown => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="6 9 12 15 18 9"/></svg>"#,
            Self::ChevronUp => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="18 15 12 9 6 15"/></svg>"#,
            Self::Swap => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="17 2 21 6 17 10"/><path d="M3 6h18"/><polyline points="7 22 3 18 7 14"/><path d="M21 18H3"/></svg>"#,
            Self::Eye => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 12s3-7 10-7 10 7 10 7-3 7-10 7-10-7-10-7Z"/><circle cx="12" cy="12" r="3"/></svg>"#,
            Self::EyeOff => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9.88 9.88a3 3 0 1 0 4.24 4.24"/><path d="M10.73 5.08A10.43 10.43 0 0 1 12 5c7 0 10 7 10 7a13.16 13.16 0 0 1-1.67 2.68"/><path d="M6.61 6.61A13.526 13.526 0 0 0 2 12s3 7 10 7a9.74 9.74 0 0 0 5.39-1.61"/><line x1="2" x2="22" y1="2" y2="22"/></svg>"#,
            Self::Refresh => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 0 0-9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/><path d="M3 12a9 9 0 0 0 9 9 9.75 9.75 0 0 0 6.74-2.74L21 16"/><path d="M16 16h5v5"/></svg>"#,
            Self::PanelRight => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2"/><line x1="15" x2="15" y1="3" y2="21"/></svg>"#,
            Self::VolumeOff => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><line x1="22" x2="16" y1="9" y2="15"/><line x1="16" x2="22" y1="9" y2="15"/></svg>"#,
            Self::Bell => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9"/><path d="M10.3 21a1.94 1.94 0 0 0 3.4 0"/></svg>"#,
            Self::BellOff => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M8.7 3A6 6 0 0 1 18 8a21.3 21.3 0 0 0 .6 5"/><path d="M17 17H3s3-2 3-9a4.67 4.67 0 0 1 .3-1.7"/><path d="M10.3 21a1.94 1.94 0 0 0 3.4 0"/><line x1="2" x2="22" y1="2" y2="22"/></svg>"#,
            Self::Clock => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><polyline points="12 6 12 12 16 14"/></svg>"#,
            Self::Mail => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="20" height="16" x="2" y="4" rx="2"/><path d="m22 7-8.97 5.7a1.94 1.94 0 0 1-2.06 0L2 7"/></svg>"#,
            Self::AlertTriangle => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3Z"/><line x1="12" x2="12" y1="9" y2="13"/><line x1="12" x2="12.01" y1="17" y2="17"/></svg>"#,
            Self::Settings => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>"#,
            Self::Globe => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 26 26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><line x1="2" x2="22" y1="12" y2="12"/><path d="M12 2a15.3 15.3 0 0 1 4 10 15.3 15.3 0 0 1-4 10 15.3 15.3 0 0 1-4-10 15.3 15.3 0 0 1 4-10z"/></svg>"#,
        }
    }

    /// Renders this icon at `size_px` tinted with `color`.
    ///
    /// Uses true 4× MSAA GPU vector [`Canvas`] rendering for [`Icon::Smile`], [`Icon::Video`],
    /// and [`Icon::Paperclip`] so thin curves, diagonal rails, and sharp geometry stay 100%
    /// undistorted at any DPI scale, both at rest and on hover.
    #[must_use]
    pub fn view<'a, Message: 'a>(self, size_px: f32, color: Color) -> Element<'a, Message> {
        match self {
            Self::Smile => Canvas::new(VectorIconCanvas {
                kind: VectorIconKind::Smile,
                color,
            })
            .width(Length::Fixed(size_px))
            .height(Length::Fixed(size_px))
            .into(),
            Self::Video => Canvas::new(VectorIconCanvas {
                kind: VectorIconKind::Video,
                color,
            })
            .width(Length::Fixed(size_px))
            .height(Length::Fixed(size_px))
            .into(),
            Self::Paperclip => Canvas::new(VectorIconCanvas {
                kind: VectorIconKind::Paperclip,
                color,
            })
            .width(Length::Fixed(size_px))
            .height(Length::Fixed(size_px))
            .into(),
            Self::ChevronUp => Canvas::new(VectorIconCanvas {
                kind: VectorIconKind::ChevronUp,
                color,
            })
            .width(Length::Fixed(size_px))
            .height(Length::Fixed(size_px))
            .into(),
            Self::ChevronDown => Canvas::new(VectorIconCanvas {
                kind: VectorIconKind::ChevronDown,
                color,
            })
            .width(Length::Fixed(size_px))
            .height(Length::Fixed(size_px))
            .into(),
            Self::Close => Canvas::new(VectorIconCanvas {
                kind: VectorIconKind::Close,
                color,
            })
            .width(Length::Fixed(size_px))
            .height(Length::Fixed(size_px))
            .into(),
            Self::Maximize => Canvas::new(VectorIconCanvas {
                kind: VectorIconKind::Maximize,
                color,
            })
            .width(Length::Fixed(size_px))
            .height(Length::Fixed(size_px))
            .into(),
            Self::Minimize => Canvas::new(VectorIconCanvas {
                kind: VectorIconKind::Minimize,
                color,
            })
            .width(Length::Fixed(size_px))
            .height(Length::Fixed(size_px))
            .into(),
            _ => {
                let handle = svg::Handle::from_memory(self.svg_bytes());
                svg(handle)
                    .width(Length::Fixed(size_px))
                    .height(Length::Fixed(size_px))
                    .style(move |_theme: &Theme, _status| svg::Style { color: Some(color) })
                    .into()
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum VectorIconKind {
    Smile,
    Video,
    Paperclip,
    ChevronUp,
    ChevronDown,
    Close,
    Maximize,
    Minimize,
}

#[derive(Debug, Clone, Copy)]
struct VectorIconCanvas {
    kind: VectorIconKind,
    color: Color,
}

impl<Message> canvas::Program<Message> for VectorIconCanvas {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let s = bounds.width.min(bounds.height).max(4.0);
        let ox = (bounds.width - s) * 0.5;
        let oy = (bounds.height - s) * 0.5;
        let pt = |nx: f32, ny: f32| Point::new(ox + nx * s, oy + ny * s);
        let stroke_w = (s * 0.088).clamp(1.25, 2.4);

        let stroke = Stroke::default()
            .with_color(self.color)
            .with_width(stroke_w)
            .with_line_cap(LineCap::Round)
            .with_line_join(LineJoin::Round);

        match self.kind {
            VectorIconKind::Smile => {
                // Outer circle with generous safe inset (`r = 0.40 * s`) so 4x MSAA never touches edge
                frame.stroke(&Path::circle(pt(0.50, 0.50), s * 0.40), stroke);
                // Crisp filled eyes
                let eye_r = (s * 0.058).max(1.0);
                frame.fill(&Path::circle(pt(0.365, 0.425), eye_r), self.color);
                frame.fill(&Path::circle(pt(0.635, 0.425), eye_r), self.color);
                // Smooth warm smile curve
                let smile = Path::new(|b| {
                    b.move_to(pt(0.34, 0.585));
                    b.quadratic_curve_to(pt(0.50, 0.745), pt(0.66, 0.585));
                });
                frame.stroke(&smile, stroke);
            }
            VectorIconKind::Video => {
                // Rounded camera body strictly inset from left/top/bottom edges (never clips on hover!)
                let x = ox + s * 0.10;
                let y = oy + s * 0.24;
                let w = s * 0.54;
                let h = s * 0.52;
                let r = (s * 0.11).min(w * 0.25).min(h * 0.25);
                let body = Path::new(|b| {
                    b.move_to(Point::new(x + r, y));
                    b.line_to(Point::new(x + w - r, y));
                    b.quadratic_curve_to(Point::new(x + w, y), Point::new(x + w, y + r));
                    b.line_to(Point::new(x + w, y + h - r));
                    b.quadratic_curve_to(Point::new(x + w, y + h), Point::new(x + w - r, y + h));
                    b.line_to(Point::new(x + r, y + h));
                    b.quadratic_curve_to(Point::new(x, y + h), Point::new(x, y + h - r));
                    b.line_to(Point::new(x, y + r));
                    b.quadratic_curve_to(Point::new(x, y), Point::new(x + r, y));
                    b.close();
                });
                frame.stroke(&body, stroke);

                // Right lens cone polygon
                let lens = Path::new(|b| {
                    b.move_to(pt(0.65, 0.44));
                    b.line_to(pt(0.89, 0.30));
                    b.line_to(pt(0.89, 0.70));
                    b.line_to(pt(0.65, 0.56));
                    b.close();
                });
                frame.stroke(&lens, stroke);
            }
            VectorIconKind::Paperclip => {
                // Crisp 45°-rotated Lucide-style paperclip rendered with 4x MSAA vector curves
                // so diagonal parallel rails stay razor-sharp both at rest and on hover.
                let cos45 = std::f32::consts::FRAC_1_SQRT_2;
                let sin45 = -std::f32::consts::FRAC_1_SQRT_2;
                let rot = |u: f32, v: f32| {
                    let nx = 0.50 + u * cos45 - v * sin45;
                    let ny = 0.50 + u * sin45 + v * cos45;
                    pt(nx, ny)
                };

                let clip = Path::new(|b| {
                    // Start near top-left of outer upper rail
                    b.move_to(rot(-0.18, -0.17));
                    b.line_to(rot(0.20, -0.17));

                    // Right outer semicircular bend (center (0.20, 0.0), r = 0.17, -90° -> +90°)
                    for step in 1..=12 {
                        #[allow(clippy::cast_precision_loss)]
                        let ang = -std::f32::consts::FRAC_PI_2
                            + std::f32::consts::PI * (step as f32 / 12.0);
                        b.line_to(rot(0.20 + 0.17 * ang.cos(), 0.17 * ang.sin()));
                    }

                    // Bottom outer straight rail
                    b.line_to(rot(-0.22, 0.17));

                    // Left semicircular bend (center (-0.22, 0.04), r = 0.13, +90° -> +270°)
                    for step in 1..=12 {
                        #[allow(clippy::cast_precision_loss)]
                        let ang = std::f32::consts::FRAC_PI_2
                            + std::f32::consts::PI * (step as f32 / 12.0);
                        b.line_to(rot(-0.22 + 0.13 * ang.cos(), 0.04 + 0.13 * ang.sin()));
                    }

                    // Inner upper straight rail
                    b.line_to(rot(0.16, -0.09));

                    // Inner right semicircular bend (center (0.16, -0.015), r = 0.075, -90° -> +90°)
                    for step in 1..=10 {
                        #[allow(clippy::cast_precision_loss)]
                        let ang = -std::f32::consts::FRAC_PI_2
                            + std::f32::consts::PI * (step as f32 / 10.0);
                        b.line_to(rot(0.16 + 0.075 * ang.cos(), -0.015 + 0.075 * ang.sin()));
                    }

                    // Innermost return bar
                    b.line_to(rot(-0.12, 0.06));
                });
                frame.stroke(&clip, stroke);
            }
            VectorIconKind::ChevronUp => {
                let chevron_stroke = Stroke::default()
                    .with_color(self.color)
                    .with_width((s * 0.125).clamp(1.5, 2.4))
                    .with_line_cap(LineCap::Round)
                    .with_line_join(LineJoin::Round);
                let path = Path::new(|b| {
                    b.move_to(pt(0.22, 0.64));
                    b.line_to(pt(0.50, 0.36));
                    b.line_to(pt(0.78, 0.64));
                });
                frame.stroke(&path, chevron_stroke);
            }
            VectorIconKind::ChevronDown => {
                let chevron_stroke = Stroke::default()
                    .with_color(self.color)
                    .with_width((s * 0.125).clamp(1.5, 2.4))
                    .with_line_cap(LineCap::Round)
                    .with_line_join(LineJoin::Round);
                let path = Path::new(|b| {
                    b.move_to(pt(0.22, 0.36));
                    b.line_to(pt(0.50, 0.64));
                    b.line_to(pt(0.78, 0.36));
                });
                frame.stroke(&path, chevron_stroke);
            }
            VectorIconKind::Close => {
                let x_stroke = Stroke::default()
                    .with_color(self.color)
                    .with_width((s * 0.13).clamp(1.4, 2.4))
                    .with_line_cap(LineCap::Round)
                    .with_line_join(LineJoin::Round);
                let line1 = Path::new(|b| {
                    b.move_to(pt(0.25, 0.25));
                    b.line_to(pt(0.75, 0.75));
                });
                let line2 = Path::new(|b| {
                    b.move_to(pt(0.75, 0.25));
                    b.line_to(pt(0.25, 0.75));
                });
                frame.stroke(&line1, x_stroke);
                frame.stroke(&line2, x_stroke);
            }
            VectorIconKind::Maximize => {
                let m_stroke = Stroke::default()
                    .with_color(self.color)
                    .with_width((s * 0.115).clamp(1.35, 2.2))
                    .with_line_cap(LineCap::Round)
                    .with_line_join(LineJoin::Round);
                let tr = Path::new(|b| {
                    b.move_to(pt(0.58, 0.18));
                    b.line_to(pt(0.82, 0.18));
                    b.line_to(pt(0.82, 0.42));
                });
                let d1 = Path::new(|b| {
                    b.move_to(pt(0.55, 0.45));
                    b.line_to(pt(0.82, 0.18));
                });
                let bl = Path::new(|b| {
                    b.move_to(pt(0.42, 0.82));
                    b.line_to(pt(0.18, 0.82));
                    b.line_to(pt(0.18, 0.58));
                });
                let d2 = Path::new(|b| {
                    b.move_to(pt(0.45, 0.55));
                    b.line_to(pt(0.18, 0.82));
                });
                frame.stroke(&tr, m_stroke);
                frame.stroke(&d1, m_stroke);
                frame.stroke(&bl, m_stroke);
                frame.stroke(&d2, m_stroke);
            }
            VectorIconKind::Minimize => {
                let m_stroke = Stroke::default()
                    .with_color(self.color)
                    .with_width((s * 0.115).clamp(1.35, 2.2))
                    .with_line_cap(LineCap::Round)
                    .with_line_join(LineJoin::Round);
                let tr = Path::new(|b| {
                    b.move_to(pt(0.56, 0.20));
                    b.line_to(pt(0.56, 0.44));
                    b.line_to(pt(0.80, 0.44));
                });
                let d1 = Path::new(|b| {
                    b.move_to(pt(0.84, 0.16));
                    b.line_to(pt(0.56, 0.44));
                });
                let bl = Path::new(|b| {
                    b.move_to(pt(0.20, 0.56));
                    b.line_to(pt(0.44, 0.56));
                    b.line_to(pt(0.44, 0.80));
                });
                let d2 = Path::new(|b| {
                    b.move_to(pt(0.16, 0.84));
                    b.line_to(pt(0.44, 0.56));
                });
                frame.stroke(&tr, m_stroke);
                frame.stroke(&d1, m_stroke);
                frame.stroke(&bl, m_stroke);
                frame.stroke(&d2, m_stroke);
            }
        }

        vec![frame.into_geometry()]
    }
}
