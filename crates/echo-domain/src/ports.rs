//! Hexagonal Architecture Ports (Traits) for Echo Chat.
//!
//! All infrastructure crates (`echo-storage`, `echo-net`, `echo-media`, `echo-unfurl`)
//! implement these traits as Adapters, keeping `echo-domain` and `echo-application`
//! completely decoupled from I/O, database drivers, and OS APIs.

use url::Url;

use crate::calendar::{AvailabilityBlock, CalendarEvent, TimeSlot};
use crate::error::DomainResult;
use crate::events::DomainEvent;
use crate::ids::{ChannelId, GroupId, MessageId, RoomId, ThreadId, UserId};
use crate::media::{
    AudioQualityProfile, HardwareCodecCapabilities, NativeCaptureBackend, ScreenShareConfig,
};
use crate::message::{ClusterTag, LinkEmbed, Message, ThreadMetadata};
use crate::permissions::Role;
use crate::social::{Channel, Friendship, Group, UserProfile};
use crate::spatial::{ListenerOrientation, Position3D, RoomAcoustics};

/// Driven Port for local message persistence and instant `SQLite` `FTS5` indexing.
pub trait MessageRepository: Send + Sync {
    /// Persists a validated message and updates the `FTS5` full-text and `#marca` cluster index.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError::AdapterFailure`] if the `SQLite` WAL transaction fails.
    fn save_message(&self, message: &Message) -> DomainResult<()>;

    /// Fetches a single message by its unique [`MessageId`].
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] if the storage lookup fails.
    fn get_message(&self, id: MessageId) -> DomainResult<Option<Message>>;

    /// Lists recent messages in a channel ordered chronologically, bounded by `limit`.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] if the query fails.
    fn list_channel_messages(&self, channel_id: ChannelId, limit: usize) -> DomainResult<Vec<Message>>;

    /// Lists all replies belonging to a contextual thread (`Hilo`).
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] if the thread query fails.
    fn list_thread_messages(&self, thread_id: ThreadId) -> DomainResult<Vec<Message>>;

    /// Saves or updates metadata for a contextual thread (`Hilo`).
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] if persisting thread metadata fails.
    fn save_thread_metadata(&self, thread: &ThreadMetadata) -> DomainResult<()>;

    /// Queries the `SQLite` `FTS5` index for messages tagged with a `#marca` [`ClusterTag`].
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] if the `FTS5` index query fails.
    fn search_by_cluster_tag(
        &self,
        channel_scope: Option<ChannelId>,
        tag: &ClusterTag,
        limit: usize,
    ) -> DomainResult<Vec<Message>>;

    /// Executes an instant full-text search across messages via `SQLite` `FTS5`.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] if the `FTS5` query fails.
    fn search_full_text(
        &self,
        channel_scope: Option<ChannelId>,
        query: &str,
        limit: usize,
    ) -> DomainResult<Vec<Message>>;
}

/// Driven Port for persisting social bonds, groups, channels, and RBAC roles.
pub trait SocialGraphRepository: Send + Sync {
    /// Saves or updates a user profile.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] on storage failure.
    fn save_user_profile(&self, profile: &UserProfile) -> DomainResult<()>;

    /// Saves or updates a bilateral [`Friendship`] bond.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] on storage failure.
    fn save_friendship(&self, friendship: &Friendship) -> DomainResult<()>;

    /// Lists all friendships involving `user_id`.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] on storage failure.
    fn list_friendships(&self, user_id: UserId) -> DomainResult<Vec<Friendship>>;

    /// Saves a [`Group`] workspace.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] on storage failure.
    fn save_group(&self, group: &Group) -> DomainResult<()>;

    /// Saves a [`Channel`] and its $O(1)$ bitwise permission overwrites.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] on storage failure.
    fn save_channel(&self, channel: &Channel) -> DomainResult<()>;

    /// Lists all RBAC [`Role`]s configured in a [`GroupId`].
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] on storage failure.
    fn list_group_roles(&self, group_id: GroupId) -> DomainResult<Vec<Role>>;
}

/// Driven Port for storing and querying synchronized social calendar availability and events.
pub trait CalendarRepository: Send + Sync {
    /// Publishes or updates a user's [`AvailabilityBlock`].
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] on storage failure.
    fn save_availability(&self, block: &AvailabilityBlock) -> DomainResult<()>;

    /// Fetches all availability blocks for the given `participants` overlapping `window`.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] on storage failure.
    fn list_availability_in_window(
        &self,
        participants: &[UserId],
        window: TimeSlot,
    ) -> DomainResult<Vec<AvailabilityBlock>>;

    /// Persists a scheduled [`CalendarEvent`].
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] on storage failure.
    fn save_event(&self, event: &CalendarEvent) -> DomainResult<()>;

    /// Lists all scheduled social events overlapping `window`.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] on storage failure.
    fn list_events_in_window(
        &self,
        group_id: Option<GroupId>,
        window: TimeSlot,
    ) -> DomainResult<Vec<CalendarEvent>>;
}

/// Driven Port for multiplexed `QUIC` (`quinn`) control, messaging, and 3D room state transport.
pub trait NetworkTransport: Send + Sync {
    /// Broadcasts a serialized [`DomainEvent`] over the low-latency `QUIC` stream or datagram channel.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError::AdapterFailure`] if the `QUIC` connection drops.
    fn publish_event(&self, event: &DomainEvent) -> DomainResult<()>;

    /// Sends an unreliable, zero-head-of-line-blocking `QUIC` datagram for 3D avatar coordinates.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError::AdapterFailure`] if datagram transmission fails.
    fn send_spatial_position_datagram(
        &self,
        room_id: RoomId,
        user_id: UserId,
        position: Position3D,
        orientation: ListenerOrientation,
    ) -> DomainResult<()>;
}

/// Driven Port for real-time `WebRTC` (`str0m`) P2P/SFU media packet transport.
pub trait MediaSessionTransport: Send + Sync {
    /// Joins the `WebRTC` media mesh for a 3D spatial room (`Habitación Virtual 3D`).
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] if ICE/DTLS negotiation fails.
    fn join_media_room(&self, room_id: RoomId, audio_profile: AudioQualityProfile) -> DomainResult<()>;

    /// Leaves the active `WebRTC` media session.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] if session teardown fails.
    fn leave_media_room(&self, room_id: RoomId) -> DomainResult<()>;
}

/// Driven Port for the low-latency `cpal` + `Opus` (up to 510 kbps) + 3D `HRTF` audio engine.
pub trait AudioSpatialEngine: Send + Sync {
    /// Configures the local `Opus` encoder quality profile (up to 510 kbps, 48 kHz stereo).
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] if the audio device or `Opus` encoder rejects the profile.
    fn configure_audio_profile(&self, profile: AudioQualityProfile) -> DomainResult<()>;

    /// Updates the acoustic properties of the active 3D spatial room.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] if DSP filter coefficients cannot be updated.
    fn set_room_acoustics(&self, room_id: RoomId, acoustics: RoomAcoustics) -> DomainResult<()>;

    /// Updates listener and emitter 3D coordinates, recomputing binaural `HRTF` filters in real time.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] if coordinate validation or DSP update fails.
    fn update_emitter_spatial_state(
        &self,
        room_id: RoomId,
        listener_pos: Position3D,
        listener_orientation: ListenerOrientation,
        emitter_id: UserId,
        emitter_pos: Position3D,
    ) -> DomainResult<()>;
}

/// Driven Port for native OS screen capture (`DXGI`, `PipeWire`, `ScreenCaptureKit`) and `AV1` hardware encoding.
pub trait ScreenCaptureProvider: Send + Sync {
    /// Returns the active OS-native zero-copy screen capture backend.
    #[must_use]
    fn active_backend(&self) -> NativeCaptureBackend;

    /// Queries the local GPU for hardware-accelerated video encoding capabilities (`AV1`, `HEVC`, `VP9`, `H.264`).
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] if GPU adapter enumeration fails.
    fn query_codec_capabilities(&self) -> DomainResult<HardwareCodecCapabilities>;

    /// Starts a zero-copy screen share stream using the negotiated [`ScreenShareConfig`].
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] if capture initialization or hardware encoder binding fails.
    fn start_screen_share(&self, room_id: RoomId, config: ScreenShareConfig) -> DomainResult<()>;

    /// Stops the active screen share stream and releases GPU surfaces.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] if stopping the capture pipeline fails.
    fn stop_screen_share(&self, room_id: RoomId) -> DomainResult<()>;
}

/// Driven Port for `LRU`-cached `OpenGraph` / `oEmbed` link unfurling (`TikTok`, `Instagram`, `YouTube`, `Twitter/X`).
pub trait LinkUnfurler: Send + Sync {
    /// Extracts or retrieves from the `LRU` cache the rich [`LinkEmbed`] metadata for `url`.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::error::DomainError`] if metadata extraction fails.
    fn unfurl_url(&self, url: &Url) -> DomainResult<LinkEmbed>;
}
