//! Immutable Domain Events emitted by aggregate state transitions across Echo.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::calendar::CalendarEvent;
use crate::ids::{ChannelId, GroupId, RoomId, ThreadId, UserId};
use crate::media::NegotiatedVideoCodec;
use crate::message::{ClusterTag, Message};
use crate::social::{FriendshipStatus, UserPresence};
use crate::spatial::Position3D;

/// Strongly typed domain events propagated across the hexagonal boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DomainEvent {
    /// A new chat message (with optional `#marca` clusters or `@` mentions) was published.
    MessagePublished {
        /// Complete validated message entity.
        message: Box<Message>,
    },

    /// A contextual thread (`Hilo`) was created or received a new reply.
    ThreadActivityUpdated {
        /// Identifier of the thread.
        thread_id: ThreadId,
        /// Parent channel containing the thread.
        channel_id: ChannelId,
        /// Updated total reply count.
        reply_count: u32,
        /// Timestamp of the latest reply.
        updated_at: DateTime<Utc>,
    },

    /// A user clicked or filtered by a `#marca` message cluster tag.
    ClusterFilterActivated {
        /// Channel or group scope.
        channel_id: Option<ChannelId>,
        /// Normalized `#marca` cluster tag queried against `SQLite` `FTS5`.
        tag: ClusterTag,
    },

    /// Friendship state changed between two users in real time.
    FriendshipUpdated {
        /// Initiating user.
        requester_id: UserId,
        /// Target user.
        addressee_id: UserId,
        /// Updated bond status.
        status: FriendshipStatus,
    },

    /// A user's real-time presence changed on the `QUIC` mesh.
    PresenceChanged {
        /// User whose presence changed.
        user_id: UserId,
        /// New presence status.
        presence: UserPresence,
    },

    /// A participant moved their avatar inside a 3D spatial room (`Habitación Virtual 3D`),
    /// triggering immediate `HRTF` binaural filter recalculation.
    SpatialPositionUpdated {
        /// 3D room identifier.
        room_id: RoomId,
        /// Participant who moved.
        user_id: UserId,
        /// Updated $(x, y, z)$ coordinates in meters.
        position: Position3D,
    },

    /// Adaptive screen share started or dynamically switched hardware codecs (`AV1` -> fallback).
    ScreenShareCodecNegotiated {
        /// 3D spatial or voice room where the stream is active.
        room_id: RoomId,
        /// Presenter user identifier.
        presenter_id: UserId,
        /// Negotiated codec (`AV1`, `HEVC`, `VP9`, or `H.264`).
        codec: NegotiatedVideoCodec,
    },

    /// A new synchronized social calendar event was scheduled.
    CalendarEventScheduled {
        /// Optional group context.
        group_id: Option<GroupId>,
        /// Scheduled event details.
        event: CalendarEvent,
    },
}
