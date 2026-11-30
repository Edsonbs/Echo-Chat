//! Ultra-fast $O(1)$ Role-Based Access Control (RBAC) via 64-bit bitmasks.
//!
//! Permissions are represented as a single 64-bit integer ([`PermissionFlags`]) and
//! resolved using CPU bitwise operations (`|`, `&`, `!`) with zero heap allocations.

use bitflags::bitflags;
use serde::{Deserialize, Serialize};

use crate::error::{DomainError, DomainResult};
use crate::ids::{ChannelId, GroupId, RoleId, UserId};

bitflags! {
    /// 64-bit permission bitmask for groups, channels, 3D audio rooms, and social calendars.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
    #[serde(transparent)]
    pub struct PermissionFlags: u64 {
        /// Grants full administrative access and bypasses all channel overwrites.
        const ADMINISTRATOR          = 1 << 0;
        /// Allows viewing the channel or spatial room in the sidebar.
        const VIEW_CHANNELS          = 1 << 1;
        /// Allows creating, editing, or deleting channels and 3D rooms.
        const MANAGE_CHANNELS        = 1 << 2;
        /// Allows creating, assigning, and modifying RBAC roles.
        const MANAGE_ROLES           = 1 << 3;
        /// Allows updating group metadata, icon, and acoustic presets.
        const MANAGE_GROUP           = 1 << 4;
        /// Allows generating invite links to add new members to the group.
        const CREATE_INVITES         = 1 << 5;
        /// Allows kicking or banning members from the group.
        const MODERATE_MEMBERS       = 1 << 6;

        /// Allows sending standard text messages in channels.
        const SEND_MESSAGES          = 1 << 8;
        /// Allows replying in or creating new contextual threads (`Hilos`).
        const SEND_MESSAGES_IN_THREADS = 1 << 9;
        /// Allows creating public or private discussion threads from messages.
        const CREATE_THREADS         = 1 << 10;
        /// Allows attaching images, videos, and integrated GIFs.
        const ATTACH_MEDIA           = 1 << 11;
        /// Allows automatic rich link unfurling (`TikTok`, `Instagram`, `YouTube`, `Twitter/X`).
        const EMBED_LINKS            = 1 << 12;
        /// Allows creating and tagging cross-channel `#marca` message clusters.
        const USE_CLUSTER_TAGS       = 1 << 13;
        /// Allows mentioning `@everyone` or roles with broadcast notifications.
        const MENTION_EVERYONE       = 1 << 14;
        /// Allows deleting or pinning messages authored by other users.
        const MANAGE_MESSAGES        = 1 << 15;
        /// Allows reading historical messages and running `FTS5` searches.
        const READ_MESSAGE_HISTORY   = 1 << 16;

        /// Allows joining a 3D spatial audio room (`Habitación Virtual 3D`).
        const CONNECT_VOICE          = 1 << 24;
        /// Allows speaking in voice channels and spatial rooms.
        const SPEAK_VOICE            = 1 << 25;
        /// Allows streaming high-bitrate Hi-Fi stereo audio (up to 510 kbps Opus).
        const STREAM_HIFI_AUDIO      = 1 << 26;
        /// Allows moving one's avatar freely inside the 3D spatial canvas.
        const MOVE_IN_SPATIAL_ROOM   = 1 << 27;
        /// Allows sharing screen or application windows (`AV1` / `HEVC` / `VP9` / `H.264`).
        const SHARE_SCREEN           = 1 << 28;
        /// Allows muting, deafening, or repositioning other participants in 3D space.
        const MODERATE_VOICE_ROOM    = 1 << 29;

        /// Allows viewing the synchronized group social calendar and availability heatmaps.
        const VIEW_CALENDAR          = 1 << 32;
        /// Allows publishing personal availability blocks to intersect with the group.
        const PUBLISH_AVAILABILITY   = 1 << 33;
        /// Allows scheduling, editing, or canceling group calendar events.
        const SCHEDULE_EVENTS        = 1 << 34;

        /// Standard default permissions granted to the base `@everyone` role.
        const DEFAULT_MEMBER = Self::VIEW_CHANNELS.bits()
            | Self::CREATE_INVITES.bits()
            | Self::SEND_MESSAGES.bits()
            | Self::SEND_MESSAGES_IN_THREADS.bits()
            | Self::CREATE_THREADS.bits()
            | Self::ATTACH_MEDIA.bits()
            | Self::EMBED_LINKS.bits()
            | Self::USE_CLUSTER_TAGS.bits()
            | Self::READ_MESSAGE_HISTORY.bits()
            | Self::CONNECT_VOICE.bits()
            | Self::SPEAK_VOICE.bits()
            | Self::STREAM_HIFI_AUDIO.bits()
            | Self::MOVE_IN_SPATIAL_ROOM.bits()
            | Self::SHARE_SCREEN.bits()
            | Self::VIEW_CALENDAR.bits()
            | Self::PUBLISH_AVAILABILITY.bits()
            | Self::SCHEDULE_EVENTS.bits();
    }
}

impl Default for PermissionFlags {
    fn default() -> Self {
        Self::DEFAULT_MEMBER
    }
}

/// An RBAC role within a [`GroupId`] with an associated 64-bit permission mask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Role {
    /// Unique identifier of this role.
    pub id: RoleId,
    /// Group to which this role belongs.
    pub group_id: GroupId,
    /// Display name of the role (e.g., `"Audio Engineer"`, `"Moderator"`).
    pub name: String,
    /// Accent color in `0xRRGGBB` format used for `@` mention badges.
    pub color_rgb: u32,
    /// Hierarchy position (higher values take precedence in management checks).
    pub position: u16,
    /// Bitmask of permissions enabled by this role.
    pub permissions: PermissionFlags,
    /// Whether this role can be mentioned via `@rolename`.
    pub is_mentionable: bool,
}

/// Target of a channel-specific permission overwrite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OverwriteTarget {
    /// Applies to the base `@everyone` role of the group.
    Everyone(GroupId),
    /// Applies to a specific role.
    Role(RoleId),
    /// Applies to a specific individual user.
    Member(UserId),
}

/// Channel-scoped bitwise permission overwrite (`allow` and `deny` masks).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelPermissionOverwrite {
    /// Target entity of the overwrite.
    pub target: OverwriteTarget,
    /// Explicitly granted permission bits (`| allow`).
    pub allow: PermissionFlags,
    /// Explicitly revoked permission bits (`& !deny`).
    pub deny: PermissionFlags,
}

impl ChannelPermissionOverwrite {
    /// Creates a new channel permission overwrite ensuring `allow` and `deny` are disjoint.
    #[must_use]
    pub const fn new(
        target: OverwriteTarget,
        allow: PermissionFlags,
        deny: PermissionFlags,
    ) -> Self {
        let clean_allow = allow.difference(deny);
        Self {
            target,
            allow: clean_allow,
            deny,
        }
    }
}

/// Stateless $O(1)$ bitwise evaluator for group and channel permissions.
#[derive(Debug, Clone, Copy, Default)]
pub struct PermissionCalculator;

impl PermissionCalculator {
    /// Computes the effective group-wide permissions for a user in $O(1)$ per assigned role.
    #[must_use]
    pub fn compute_base_permissions(
        user_id: UserId,
        group_owner_id: UserId,
        everyone_permissions: PermissionFlags,
        member_roles: &[Role],
    ) -> PermissionFlags {
        if user_id == group_owner_id {
            return PermissionFlags::all();
        }

        let mut permissions = everyone_permissions;
        for role in member_roles {
            permissions |= role.permissions;
        }

        if permissions.contains(PermissionFlags::ADMINISTRATOR) {
            return PermissionFlags::all();
        }

        permissions
    }

    /// Computes effective channel-scoped permissions using $O(1)$ bitwise mask resolution.
    ///
    /// Resolution order:
    /// 1. Group owner or `ADMINISTRATOR` -> `PermissionFlags::all()`
    /// 2. `@everyone` channel overwrite -> `(base & !deny) | allow`
    /// 3. Combined member role overwrites -> `(perms & !role_deny) | role_allow`
    /// 4. Specific member overwrite -> `(perms & !member_deny) | member_allow`
    /// 5. Implicit revocation if `VIEW_CHANNELS` is not granted.
    #[must_use]
    pub fn compute_channel_permissions(
        user_id: UserId,
        group_id: GroupId,
        group_owner_id: UserId,
        base_permissions: PermissionFlags,
        member_role_ids: &[RoleId],
        overwrites: &[ChannelPermissionOverwrite],
    ) -> PermissionFlags {
        if user_id == group_owner_id || base_permissions.contains(PermissionFlags::ADMINISTRATOR) {
            return PermissionFlags::all();
        }

        let mut permissions = base_permissions;

        // 1. Apply @everyone overwrite if present
        for overwrite in overwrites {
            if overwrite.target == OverwriteTarget::Everyone(group_id) {
                permissions &= !overwrite.deny;
                permissions |= overwrite.allow;
            }
        }

        // 2. Aggregate all matching role overwrites in a single bitwise pass
        let mut role_allow = PermissionFlags::empty();
        let mut role_deny = PermissionFlags::empty();
        for overwrite in overwrites {
            if let OverwriteTarget::Role(role_id) = overwrite.target {
                if member_role_ids.contains(&role_id) {
                    role_allow |= overwrite.allow;
                    role_deny |= overwrite.deny;
                }
            }
        }
        permissions &= !role_deny;
        permissions |= role_allow;

        // 3. Apply member-specific overwrite if present
        for overwrite in overwrites {
            if overwrite.target == OverwriteTarget::Member(user_id) {
                permissions &= !overwrite.deny;
                permissions |= overwrite.allow;
            }
        }

        // If the user cannot view the channel, they implicitly hold no permissions inside it.
        if !permissions.contains(PermissionFlags::VIEW_CHANNELS) {
            return PermissionFlags::empty();
        }

        permissions
    }

    /// Verifies that `effective` permissions include all `required` flags.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::PermissionDenied`] containing the exact missing bitflags
    /// if any required flag is absent.
    pub const fn require(
        user_id: UserId,
        channel_id: Option<ChannelId>,
        effective: PermissionFlags,
        required: PermissionFlags,
    ) -> DomainResult<()> {
        let missing = required.difference(effective);
        if missing.is_empty() {
            Ok(())
        } else {
            Err(DomainError::PermissionDenied {
                user_id,
                channel_id,
                missing,
            })
        }
    }
}
