//! Structured messaging entities: replies, threads (`Hilos`), `@` mentions,
//! `#marca` message clustering tags, media attachments, and rich link embeds.

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::{DomainError, DomainResult};
use crate::ids::{AttachmentId, ChannelId, MessageId, RoleId, ThreadId, UserId};

/// Maximum length in Unicode scalar values for a single chat message body.
pub const MAX_MESSAGE_CHARS: usize = 4_000;

/// Maximum length of a normalized `#marca` cluster tag (excluding the leading `#`).
pub const MAX_CLUSTER_TAG_CHARS: usize = 48;

/// Normalized value object representing a `#marca` message cluster tag.
///
/// Clicking a [`ClusterTag`] in the UI triggers an instant `SQLite` `FTS5` query
/// across the channel or group to filter every message belonging to that cluster.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ClusterTag(String);

impl ClusterTag {
    /// Parses, validates, and normalizes a `#marca` cluster tag (stored lowercase without `#`).
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::InvalidClusterTag`] if the tag is empty, exceeds
    /// [`MAX_CLUSTER_TAG_CHARS`], or contains characters outside `[a-z0-9_-]`.
    pub fn parse(raw: &str) -> DomainResult<Self> {
        let stripped = raw.strip_prefix('#').unwrap_or(raw).trim();
        if stripped.is_empty() {
            return Err(DomainError::InvalidClusterTag {
                tag: raw.to_owned(),
                reason: "cluster tag cannot be empty".to_owned(),
            });
        }

        let char_count = stripped.chars().count();
        if char_count > MAX_CLUSTER_TAG_CHARS {
            return Err(DomainError::InvalidClusterTag {
                tag: raw.to_owned(),
                reason: format!("cluster tag exceeds {MAX_CLUSTER_TAG_CHARS} characters"),
            });
        }

        let normalized = stripped.to_lowercase();
        let is_valid = normalized
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        let has_letter = normalized.chars().any(|c| c.is_ascii_alphabetic());

        if !is_valid || !has_letter {
            return Err(DomainError::InvalidClusterTag {
                tag: raw.to_owned(),
                reason: "cluster tag must use ASCII alphanumeric, '_', or '-' and contain at least one letter".to_owned(),
            });
        }

        Ok(Self(normalized))
    }

    /// Returns the normalized tag identifier without the leading `#` (e.g., `"roadmap-q4"`).
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ClusterTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// Target of an inline `@` mention within a message.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MentionTarget {
    /// Direct mention of a specific user (`@user`).
    User(UserId),
    /// Mention of an RBAC role (`@role`).
    Role(RoleId),
    /// Unresolved `@handle` token extracted from raw text before index lookup.
    Handle(String),
    /// Broadcast mention to all channel participants (`@everyone`).
    Everyone,
}

/// Contextual conversation thread (`Hilo`) anchored to a root message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadMetadata {
    /// Unique identifier of the thread.
    pub id: ThreadId,
    /// Parent channel containing the root message.
    pub parent_channel_id: ChannelId,
    /// Root message from which the thread branched.
    pub root_message_id: MessageId,
    /// Short title or topic of the thread.
    pub title: String,
    /// Total number of replies inside the thread.
    pub reply_count: u32,
    /// Timestamp of the most recent reply for sorting active threads.
    pub last_activity_at: DateTime<Utc>,
    /// Whether the thread is archived/locked against new replies.
    pub is_archived: bool,
}

/// Media classification for smart compression and viewport-aware decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaKind {
    /// Compressed raster image (`WebP` / `AVIF` / `PNG`).
    Image,
    /// Animated `GIF` loop (decoding is automatically paused when scrolled outside the GPU viewport).
    AnimatedGif,
    /// Short video clip.
    VideoClip,
    /// Lossless or Opus audio snippet.
    AudioNote,
}

/// Non-blocking media attachment associated with a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaAttachment {
    /// Unique identifier of the attachment.
    pub id: AttachmentId,
    /// Media format category.
    pub kind: MediaKind,
    /// Original or normalized file name.
    pub filename: String,
    /// MIME type string (e.g., `"image/webp"`, `"image/gif"`).
    pub mime_type: String,
    /// Compressed payload size in bytes.
    pub size_bytes: u64,
    /// Pixel dimensions `(width, height)` for zero-layout-shift GPU virtualized rendering.
    pub dimensions_px: Option<(u32, u32)>,
    /// Content-addressed local storage URI or remote object URL.
    pub resource_url: Url,
}

/// Supported platforms for rich link unfurling cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LinkPlatform {
    /// Short-form vertical video metadata from `TikTok`.
    TikTok,
    /// Post or Reel metadata from `Instagram`.
    Instagram,
    /// Video or Short metadata from `YouTube`.
    YouTube,
    /// Post metadata from `Twitter/X`.
    TwitterX,
    /// Standard `OpenGraph` / `oEmbed` web page.
    GenericWeb,
}

impl LinkPlatform {
    /// Classifies a [`Url`] into its specialized rich-link platform.
    #[must_use]
    pub fn from_url(url: &Url) -> Self {
        let Some(host) = url.host_str() else {
            return Self::GenericWeb;
        };
        let host_lower = host.to_ascii_lowercase();
        if host_lower.ends_with("tiktok.com") {
            Self::TikTok
        } else if host_lower.ends_with("instagram.com") {
            Self::Instagram
        } else if host_lower.ends_with("youtube.com") || host_lower == "youtu.be" {
            Self::YouTube
        } else if host_lower.ends_with("twitter.com") || host_lower.ends_with("x.com") {
            Self::TwitterX
        } else {
            Self::GenericWeb
        }
    }
}

/// Unfurled `OpenGraph` / `oEmbed` rich link card rendered natively on the GPU.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkEmbed {
    /// Canonical URL of the shared link.
    pub canonical_url: Url,
    /// Detected social or video platform.
    pub platform: LinkPlatform,
    /// Unfurled title of the video, post, or article.
    pub title: String,
    /// Optional author or channel name (`@creator`).
    pub author_name: Option<String>,
    /// Optional summary description.
    pub description: Option<String>,
    /// Optional thumbnail image URL cached locally.
    pub thumbnail_url: Option<Url>,
    /// Native aspect ratio `(width, height)` for card layout.
    pub aspect_ratio: Option<(u16, u16)>,
}

/// Core chat message entity supporting replies, threads, `@` mentions, and `#marca` clusters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// Time-ordered unique message identifier (`UUIDv7`).
    pub id: MessageId,
    /// Channel where this message was posted.
    pub channel_id: ChannelId,
    /// Author of the message.
    pub author_id: UserId,
    /// UTF-8 markdown text body.
    pub content: String,
    /// Optional direct reply reference (`Respuesta directa`) to a prior message.
    pub reply_to: Option<MessageId>,
    /// Optional contextual thread (`Hilo`) to which this message belongs.
    pub thread_id: Option<ThreadId>,
    /// Extracted and resolved `@` mentions in the message.
    pub mentions: Vec<MentionTarget>,
    /// Extracted `#marca` cluster tags indexed in `SQLite` `FTS5`.
    pub cluster_tags: Vec<ClusterTag>,
    /// Attached images, GIFs, or media clips.
    pub attachments: Vec<MediaAttachment>,
    /// Unfurled rich link embeds (`TikTok`, `Instagram`, `YouTube`, `Twitter/X`).
    pub embeds: Vec<LinkEmbed>,
    /// UTC timestamp when the message was created.
    pub created_at: DateTime<Utc>,
    /// Optional UTC timestamp of the last edit.
    pub edited_at: Option<DateTime<Utc>>,
}

impl Message {
    /// Constructs a validated [`Message`], automatically extracting `#marca` [`ClusterTag`]s
    /// and inline `@handle` mentions from `content`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::InvalidMessageContent`] if both the trimmed text content and
    /// `attachments` are empty, or if the text exceeds [`MAX_MESSAGE_CHARS`].
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: MessageId,
        channel_id: ChannelId,
        author_id: UserId,
        content: String,
        reply_to: Option<MessageId>,
        thread_id: Option<ThreadId>,
        attachments: Vec<MediaAttachment>,
        created_at: DateTime<Utc>,
    ) -> DomainResult<Self> {
        let trimmed = content.trim();
        if trimmed.is_empty() && attachments.is_empty() {
            return Err(DomainError::InvalidMessageContent {
                reason: "message must contain non-empty text or at least one media attachment"
                    .to_owned(),
            });
        }

        let char_count = content.chars().count();
        if char_count > MAX_MESSAGE_CHARS {
            return Err(DomainError::InvalidMessageContent {
                reason: format!("message length ({char_count}) exceeds {MAX_MESSAGE_CHARS} chars"),
            });
        }

        let cluster_tags = extract_cluster_tags(&content);
        let mentions = extract_handle_mentions(&content);

        Ok(Self {
            id,
            channel_id,
            author_id,
            content,
            reply_to,
            thread_id,
            mentions,
            cluster_tags,
            attachments,
            embeds: Vec::new(),
            created_at,
            edited_at: None,
        })
    }
}

/// Extracts deduplicated, valid `#marca` [`ClusterTag`]s from a message body.
#[must_use]
pub fn extract_cluster_tags(text: &str) -> Vec<ClusterTag> {
    let mut tags = Vec::new();
    for token in text.split_whitespace() {
        if let Some(raw_tag) = token.strip_prefix('#') {
            let clean = raw_tag.trim_end_matches(|c: char| {
                !c.is_ascii_alphanumeric() && c != '_' && c != '-'
            });
            if let Ok(tag) = ClusterTag::parse(clean) {
                if !tags.contains(&tag) {
                    tags.push(tag);
                }
            }
        }
    }
    tags
}

/// Extracts deduplicated `@handle` or `@everyone` mentions from a message body.
#[must_use]
pub fn extract_handle_mentions(text: &str) -> Vec<MentionTarget> {
    let mut mentions = Vec::new();
    for token in text.split_whitespace() {
        if let Some(raw_handle) = token.strip_prefix('@') {
            let clean = raw_handle
                .trim_end_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
            if clean.eq_ignore_ascii_case("everyone") {
                if !mentions.contains(&MentionTarget::Everyone) {
                    mentions.push(MentionTarget::Everyone);
                }
            } else if !clean.is_empty() {
                let target = MentionTarget::Handle(clean.to_ascii_lowercase());
                if !mentions.contains(&target) {
                    mentions.push(target);
                }
            }
        }
    }
    mentions
}
