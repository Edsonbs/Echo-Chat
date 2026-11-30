//! Strongly typed identifiers using the Newtype Pattern over [`uuid::Uuid`].
//!
//! Prevents accidental mixing of entity identifiers (e.g., passing a [`ChannelId`]
//! where a [`UserId`] is expected) at compile time with zero runtime overhead.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::DomainError;

macro_rules! define_typed_id {
    ($(#[$meta:meta])* $name:ident, $prefix:literal) => {
        $(#[$meta])*
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            /// Creates a new time-ordered identifier (`UUIDv7`) for optimal `B-Tree` / `SQLite` indexing.
            #[must_use]
            pub fn new_v7() -> Self {
                Self(Uuid::now_v7())
            }

            /// Creates a new random identifier (`UUIDv4`).
            #[must_use]
            pub fn new_v4() -> Self {
                Self(Uuid::new_v4())
            }

            /// Wraps an existing [`Uuid`] into this strongly typed identifier.
            #[must_use]
            pub const fn from_uuid(uuid: Uuid) -> Self {
                Self(uuid)
            }

            /// Creates a deterministic identifier from a 128-bit integer (useful for fixtures and tests).
            #[must_use]
            pub const fn from_u128(value: u128) -> Self {
                Self(Uuid::from_u128(value))
            }

            /// Returns the underlying [`Uuid`].
            #[must_use]
            pub const fn as_uuid(self) -> Uuid {
                self.0
            }

            /// Returns the canonical prefix tag associated with this entity type.
            #[must_use]
            pub const fn entity_prefix() -> &'static str {
                $prefix
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new_v7()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }

        impl FromStr for $name {
            type Err = DomainError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                let parsed = Uuid::parse_str(s).map_err(|_| DomainError::InvalidIdentifier {
                    entity: $prefix,
                    raw: s.to_owned(),
                })?;
                Ok(Self(parsed))
            }
        }

        impl From<Uuid> for $name {
            fn from(value: Uuid) -> Self {
                Self(value)
            }
        }

        impl From<$name> for Uuid {
            fn from(value: $name) -> Self {
                value.0
            }
        }
    };
}

define_typed_id!(
    /// Unique identifier for a user account in Echo.
    UserId,
    "usr"
);

define_typed_id!(
    /// Unique identifier for a social group / server workspace.
    GroupId,
    "grp"
);

define_typed_id!(
    /// Unique identifier for a text or voice channel inside a group or direct message.
    ChannelId,
    "chn"
);

define_typed_id!(
    /// Unique identifier for an individual chat message.
    MessageId,
    "msg"
);

define_typed_id!(
    /// Unique identifier for a contextual conversation thread (`Hilo`).
    ThreadId,
    "thd"
);

define_typed_id!(
    /// Unique identifier for an RBAC permission role within a group.
    RoleId,
    "rol"
);

define_typed_id!(
    /// Unique identifier for a 3D spatial audio room (`Habitación Virtual 3D`).
    RoomId,
    "rom"
);

define_typed_id!(
    /// Unique identifier for a synchronized social calendar event.
    CalendarEventId,
    "cal"
);

define_typed_id!(
    /// Unique identifier for a media or file attachment.
    AttachmentId,
    "att"
);
