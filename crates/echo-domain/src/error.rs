//! Typed domain errors for Echo Chat.
//!
//! No `.unwrap()`, `.expect()`, or `panic!()` calls are permitted in production code;
//! all domain invariant violations and port failures are represented via [`DomainError`].

use thiserror::Error;

use crate::ids::{ChannelId, GroupId, MessageId, RoomId, UserId};
use crate::permissions::PermissionFlags;

/// Canonical result alias for domain operations.
pub type DomainResult<T> = Result<T, DomainError>;

/// Strongly typed domain and hexagonal port error variants.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DomainError {
    /// Failed to parse a UUID-backed strongly typed identifier.
    #[error("invalid identifier for entity `{entity}`: `{raw}`")]
    InvalidIdentifier {
        /// Entity prefix name (`usr`, `msg`, `chn`, etc.).
        entity: &'static str,
        /// Raw input string that failed validation.
        raw: String,
    },

    /// Message content violated domain constraints (empty body without attachments or exceeds limit).
    #[error("invalid message content: {reason}")]
    InvalidMessageContent {
        /// Explanation of why the message content is invalid.
        reason: String,
    },

    /// Cluster hashtag (`#marca`) failed lexical validation.
    #[error("invalid cluster tag `{tag}`: {reason}")]
    InvalidClusterTag {
        /// Raw tag provided by the caller.
        tag: String,
        /// Validation failure description.
        reason: String,
    },

    /// User lacks required RBAC bitflag permissions for the requested action.
    #[error("permission denied for user {user_id} in channel {channel_id:?}: missing {missing:?}")]
    PermissionDenied {
        /// User attempting the action.
        user_id: UserId,
        /// Optional target channel context.
        channel_id: Option<ChannelId>,
        /// Missing bitflags required to authorize the operation.
        missing: PermissionFlags,
    },

    /// Spatial 3D room coordinate or acoustic parameter is out of bounds or non-finite (`NaN`/`Inf`).
    #[error("invalid 3D spatial coordinates in room {room_id}: {reason}")]
    InvalidSpatialCoordinates {
        /// Target 3D spatial room.
        room_id: RoomId,
        /// Validation failure description.
        reason: String,
    },

    /// Calendar time range is invalid (e.g., `end <= start`).
    #[error("invalid calendar time slot ({start_utc} -> {end_utc}): {reason}")]
    InvalidTimeSlot {
        /// Start timestamp formatted as string.
        start_utc: String,
        /// End timestamp formatted as string.
        end_utc: String,
        /// Explanation of the time slot violation.
        reason: String,
    },

    /// Requested hardware or software video codec negotiation failed.
    #[error("no compatible video codec available for screen share: {reason}")]
    CodecNegotiationFailed {
        /// Reason why codec selection failed.
        reason: String,
    },

    /// Entity was not found in the repository or state store.
    #[error("{entity} not found: {id}")]
    NotFound {
        /// Name of the missing entity type.
        entity: &'static str,
        /// String representation of the missing ID.
        id: String,
    },

    /// Duplicate friendship or membership state transition conflict.
    #[error("social graph conflict between {actor} and {target}: {reason}")]
    SocialConflict {
        /// User initiating the social operation.
        actor: UserId,
        /// Counterparty user.
        target: UserId,
        /// Reason for the conflict.
        reason: String,
    },

    /// Group invariant violation (e.g., removing the owner).
    #[error("group invariant violation in {group_id}: {reason}")]
    GroupInvariantViolation {
        /// Affected group ID.
        group_id: GroupId,
        /// Description of the violated invariant.
        reason: String,
    },

    /// Thread creation or reply target does not belong to the active channel.
    #[error("message {message_id} does not belong to channel {channel_id}")]
    ChannelMessageMismatch {
        /// Referenced message identifier.
        message_id: MessageId,
        /// Channel where the operation was attempted.
        channel_id: ChannelId,
    },

    /// Infrastructure port failure (storage, network, audio DSP, screen capture, or unfurler).
    #[error("infrastructure adapter error in `{subsystem}`: {details}")]
    AdapterFailure {
        /// Subsystem name (`sqlite`, `quic`, `webrtc`, `audio-hrtf`, `screen-capture`, `unfurl`).
        subsystem: &'static str,
        /// Detailed error message from the adapter.
        details: String,
    },
}
