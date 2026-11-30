//! Social graph entities: user profiles, real-time presence, friendships, groups, and channels.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{DomainError, DomainResult};
use crate::ids::{ChannelId, GroupId, RoleId, RoomId, UserId};
use crate::permissions::{ChannelPermissionOverwrite, PermissionFlags};

/// Real-time acoustic/social presence status of a user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UserPresence {
    /// Actively connected and responsive.
    Online,
    /// Connected but inactive for a threshold duration.
    Idle,
    /// Actively participating in a 3D spatial audio room (`Habitación Virtual 3D`).
    InSpatialRoom(RoomId),
    /// Suppresses non-critical notifications and audio pings.
    DoNotDisturb,
    /// Disconnected from the `QUIC` state mesh.
    Offline,
}

/// Core user profile within Echo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserProfile {
    /// Unique identifier of the user.
    pub id: UserId,
    /// Unique handle used for `@handle` mentions (lowercase alphanumeric + `_`).
    pub handle: String,
    /// Human-readable display name.
    pub display_name: String,
    /// Custom status message or current resonant track.
    pub status_note: Option<String>,
    /// Current real-time presence state.
    pub presence: UserPresence,
    /// Dominant accent frequency color (`0xRRGGBB`) for acoustic wave rendering.
    pub resonance_color_rgb: u32,
}

/// State of a bilateral friendship bond between two users.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FriendshipStatus {
    /// Friend request sent by `requester_id` and awaiting approval by `addressee_id`.
    Pending,
    /// Mutual friendship bond established in real time.
    Accepted,
    /// Blocked interaction.
    Blocked,
}

/// Bilateral social link (`Vínculo`) between two users.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Friendship {
    /// User who initiated the request or state transition.
    pub requester_id: UserId,
    /// Target user of the friendship bond.
    pub addressee_id: UserId,
    /// Current state of the bond.
    pub status: FriendshipStatus,
    /// Timestamp when the bond state was last updated.
    pub updated_at: DateTime<Utc>,
}

impl Friendship {
    /// Creates a new pending friend request between two distinct users.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::SocialConflict`] if `requester_id == addressee_id`.
    pub fn new_request(
        requester_id: UserId,
        addressee_id: UserId,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        if requester_id == addressee_id {
            return Err(DomainError::SocialConflict {
                actor: requester_id,
                target: addressee_id,
                reason: "cannot send a friend request to oneself".to_owned(),
            });
        }

        Ok(Self {
            requester_id,
            addressee_id,
            status: FriendshipStatus::Pending,
            updated_at: now,
        })
    }

    /// Accepts a pending friend request if invoked by the addressee.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::SocialConflict`] if the caller is not the addressee
    /// or the request is not currently [`FriendshipStatus::Pending`].
    pub fn accept(&mut self, actor: UserId, now: DateTime<Utc>) -> DomainResult<()> {
        if actor != self.addressee_id {
            return Err(DomainError::SocialConflict {
                actor,
                target: self.requester_id,
                reason: "only the addressee can accept a pending friend request".to_owned(),
            });
        }
        if self.status != FriendshipStatus::Pending {
            return Err(DomainError::SocialConflict {
                actor,
                target: self.requester_id,
                reason: "friendship is not in a pending state".to_owned(),
            });
        }

        self.status = FriendshipStatus::Accepted;
        self.updated_at = now;
        Ok(())
    }
}

/// Membership record associating a [`UserId`] with a [`GroupId`] and assigned RBAC roles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMember {
    /// Group identifier.
    pub group_id: GroupId,
    /// Member user identifier.
    pub user_id: UserId,
    /// Optional group-specific nickname.
    pub nickname: Option<String>,
    /// Assigned RBAC role IDs within the group.
    pub role_ids: Vec<RoleId>,
    /// Timestamp when the user joined the group.
    pub joined_at: DateTime<Utc>,
}

/// A collaborative group workspace containing channels, 3D audio rooms, and a shared calendar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    /// Unique group identifier.
    pub id: GroupId,
    /// Display name of the group.
    pub name: String,
    /// Brief description of the group's purpose.
    pub description: Option<String>,
    /// User who owns the group (implicitly holds [`PermissionFlags::all()`]).
    pub owner_id: UserId,
    /// Base permissions granted to the `@everyone` role in this group.
    pub everyone_permissions: PermissionFlags,
    /// Creation timestamp in UTC.
    pub created_at: DateTime<Utc>,
}

/// Functional category of a channel inside Echo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChannelKind {
    /// 1-on-1 or small group direct message stream.
    DirectMessage,
    /// Structured text channel supporting `@` mentions, `#marca` clusters, and threads.
    Text,
    /// Interactive 3D spatial voice and `AV1` screen-sharing room (`Habitación Virtual 3D`).
    SpatialVoice {
        /// Associated 3D room identifier.
        room_id: RoomId,
    },
}

/// Communication channel within a group or direct message context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    /// Unique identifier of the channel.
    pub id: ChannelId,
    /// Optional parent group (`None` for direct message channels).
    pub group_id: Option<GroupId>,
    /// Channel name (e.g., `"general"`, `"studio-3d"`).
    pub name: String,
    /// Optional channel topic description.
    pub topic: Option<String>,
    /// Functional type of the channel.
    pub kind: ChannelKind,
    /// Channel-specific RBAC permission overwrites evaluated in $O(1)$.
    pub permission_overwrites: Vec<ChannelPermissionOverwrite>,
}
