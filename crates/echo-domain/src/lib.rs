//! # `echo-domain`
//!
//! Pure domain layer for **Echo Chat** following Hexagonal Architecture (Ports & Adapters)
//! and Domain-Driven Design (DDD).
//!
//! This crate has **zero external I/O dependencies** and enforces `#[forbid(unsafe_code)]`.

#![forbid(unsafe_code)]

pub mod calendar;
pub mod error;
pub mod events;
pub mod ids;
pub mod media;
pub mod message;
pub mod permissions;
pub mod ports;
pub mod social;
pub mod spatial;

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use chrono::{TimeZone, Utc};
    use url::Url;

    use crate::calendar::{
        compute_optimal_meeting_windows, AvailabilityBlock, AvailabilityLevel, TimeSlot,
    };
    use crate::error::{DomainError, DomainResult};
    use crate::ids::{ChannelId, GroupId, MessageId, RoleId, RoomId, ThreadId, UserId};
    use crate::media::{
        negotiate_optimal_video_codec, HardwareCodecCapabilities, NegotiatedVideoCodec, VideoCodec,
    };
    use crate::message::{ClusterTag, LinkPlatform, MentionTarget, Message, ThreadMetadata};
    use crate::permissions::{
        ChannelPermissionOverwrite, OverwriteTarget, PermissionCalculator, PermissionFlags, Role,
    };
    use crate::ports::MessageRepository;
    use crate::spatial::{
        compute_binaural_cue, ListenerOrientation, Position3D, RoomAcoustics,
    };

    /// In-memory mock implementation of [`MessageRepository`] for decoupled unit testing.
    #[derive(Default)]
    struct MockMessageRepository {
        messages: Mutex<Vec<Message>>,
    }

    impl MessageRepository for MockMessageRepository {
        fn save_message(&self, message: &Message) -> DomainResult<()> {
            self.messages
                .lock()
                .map_err(|_| DomainError::AdapterFailure {
                    subsystem: "mock-storage",
                    details: "mutex poisoned".to_owned(),
                })?
                .push(message.clone());
            Ok(())
        }

        fn get_message(&self, id: MessageId) -> DomainResult<Option<Message>> {
            let guard = self
                .messages
                .lock()
                .map_err(|_| DomainError::AdapterFailure {
                    subsystem: "mock-storage",
                    details: "mutex poisoned".to_owned(),
                })?;
            Ok(guard.iter().find(|m| m.id == id).cloned())
        }

        fn list_channel_messages(
            &self,
            channel_id: ChannelId,
            limit: usize,
        ) -> DomainResult<Vec<Message>> {
            let guard = self
                .messages
                .lock()
                .map_err(|_| DomainError::AdapterFailure {
                    subsystem: "mock-storage",
                    details: "mutex poisoned".to_owned(),
                })?;
            Ok(guard
                .iter()
                .filter(|m| m.channel_id == channel_id)
                .take(limit)
                .cloned()
                .collect())
        }

        fn list_thread_messages(&self, thread_id: ThreadId) -> DomainResult<Vec<Message>> {
            let guard = self
                .messages
                .lock()
                .map_err(|_| DomainError::AdapterFailure {
                    subsystem: "mock-storage",
                    details: "mutex poisoned".to_owned(),
                })?;
            Ok(guard
                .iter()
                .filter(|m| m.thread_id == Some(thread_id))
                .cloned()
                .collect())
        }

        fn save_thread_metadata(&self, _thread: &ThreadMetadata) -> DomainResult<()> {
            Ok(())
        }

        fn search_by_cluster_tag(
            &self,
            channel_scope: Option<ChannelId>,
            tag: &ClusterTag,
            limit: usize,
        ) -> DomainResult<Vec<Message>> {
            let guard = self
                .messages
                .lock()
                .map_err(|_| DomainError::AdapterFailure {
                    subsystem: "mock-storage",
                    details: "mutex poisoned".to_owned(),
                })?;
            Ok(guard
                .iter()
                .filter(|m| {
                    channel_scope.map_or(true, |cid| m.channel_id == cid)
                        && m.cluster_tags.contains(tag)
                })
                .take(limit)
                .cloned()
                .collect())
        }

        fn search_full_text(
            &self,
            channel_scope: Option<ChannelId>,
            query: &str,
            limit: usize,
        ) -> DomainResult<Vec<Message>> {
            let guard = self
                .messages
                .lock()
                .map_err(|_| DomainError::AdapterFailure {
                    subsystem: "mock-storage",
                    details: "mutex poisoned".to_owned(),
                })?;
            let q = query.to_lowercase();
            Ok(guard
                .iter()
                .filter(|m| {
                    channel_scope.map_or(true, |cid| m.channel_id == cid)
                        && m.content.to_lowercase().contains(&q)
                })
                .take(limit)
                .cloned()
                .collect())
        }
    }

    #[test]
    fn rbac_o1_bitwise_permissions_and_overwrites() -> DomainResult<()> {
        let owner_id = UserId::from_u128(1);
        let member_id = UserId::from_u128(2);
        let group_id = GroupId::from_u128(10);
        let channel_id = ChannelId::from_u128(20);
        let dj_role_id = RoleId::from_u128(30);

        let dj_role = Role {
            id: dj_role_id,
            group_id,
            name: "Studio DJ".to_owned(),
            color_rgb: 0x38_BDF8,
            position: 1,
            permissions: PermissionFlags::STREAM_HIFI_AUDIO | PermissionFlags::SHARE_SCREEN,
            is_mentionable: true,
        };

        let base = PermissionCalculator::compute_base_permissions(
            member_id,
            owner_id,
            PermissionFlags::VIEW_CHANNELS | PermissionFlags::SEND_MESSAGES,
            &[dj_role],
        );
        assert!(base.contains(PermissionFlags::STREAM_HIFI_AUDIO));

        // Overwrite: @everyone denies SEND_MESSAGES, but DJ role allows MANAGE_MESSAGES
        let overwrites = vec![
            ChannelPermissionOverwrite::new(
                OverwriteTarget::Everyone(group_id),
                PermissionFlags::empty(),
                PermissionFlags::SEND_MESSAGES,
            ),
            ChannelPermissionOverwrite::new(
                OverwriteTarget::Role(dj_role_id),
                PermissionFlags::MANAGE_MESSAGES,
                PermissionFlags::empty(),
            ),
        ];

        let effective = PermissionCalculator::compute_channel_permissions(
            member_id,
            group_id,
            owner_id,
            base,
            &[dj_role_id],
            &overwrites,
        );

        assert!(!effective.contains(PermissionFlags::SEND_MESSAGES));
        assert!(effective.contains(PermissionFlags::MANAGE_MESSAGES));
        PermissionCalculator::require(
            member_id,
            Some(channel_id),
            effective,
            PermissionFlags::MANAGE_MESSAGES,
        )?;
        Ok(())
    }

    #[test]
    fn message_extracts_cluster_tags_and_mentions_with_mock_repo() -> DomainResult<()> {
        let repo = MockMessageRepository::default();
        let channel_id = ChannelId::from_u128(100);
        let author_id = UserId::from_u128(200);

        let msg = Message::new(
            MessageId::from_u128(1),
            channel_id,
            author_id,
            "Revisando el motor #Audio3D y #RustGPU con @alice y @everyone!".to_owned(),
            None,
            None,
            Vec::new(),
            Utc::now(),
        )?;

        repo.save_message(&msg)?;

        let expected_tag = ClusterTag::parse("#audio3d")?;
        assert!(msg.cluster_tags.contains(&expected_tag));
        assert!(msg.mentions.contains(&MentionTarget::Handle("alice".to_owned())));
        assert!(msg.mentions.contains(&MentionTarget::Everyone));

        let clustered = repo.search_by_cluster_tag(Some(channel_id), &expected_tag, 10)?;
        assert_eq!(clustered.len(), 1);
        assert_eq!(clustered[0].id, msg.id);
        Ok(())
    }

    #[test]
    fn spatial_3d_binaural_hrtf_attenuation_and_itd() -> DomainResult<()> {
        let room_id = RoomId::from_u128(50);
        let listener = Position3D::ORIGIN;
        let source_right = Position3D::try_new(room_id, 4.0, 0.0, 0.0)?;
        let cue = compute_binaural_cue(
            listener,
            ListenerOrientation::default(),
            source_right,
            RoomAcoustics::default(),
        );

        assert!(cue.azimuth_radians > 1.5 && cue.azimuth_radians < 1.6);
        assert!(cue.itd_seconds > 0.0);
        assert!(cue.gain_attenuation < 1.0 && cue.gain_attenuation > 0.1);

        // At opposite corners of the 3D radar (~21.2 m), voice must attenuate strongly for realistic
        // near-vs-far depth while remaining softly audible (not hard-clipped to 0).
        let far_corner = Position3D::try_new(room_id, 15.0, 0.0, 15.0)?;
        let far_cue = compute_binaural_cue(
            listener,
            ListenerOrientation::default(),
            far_corner,
            RoomAcoustics::default(),
        );
        assert!(
            far_cue.gain_attenuation >= 0.07
                && far_cue.gain_attenuation <= 0.16
                && far_cue.gain_attenuation < cue.gain_attenuation * 0.35,
            "far 3D corner should have realistic distance attenuation relative to near voice (near={}, far={})",
            cue.gain_attenuation,
            far_cue.gain_attenuation
        );
        Ok(())
    }

    #[test]
    fn screen_share_av1_hardware_first_and_fallback() -> DomainResult<()> {
        let modern_gpu = HardwareCodecCapabilities {
            hardware_encode: vec![VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264],
            software_encode: vec![VideoCodec::Vp9, VideoCodec::H264],
            decode_supported: VideoCodec::PRIORITY_ORDER.to_vec(),
        };

        // 1. Both support AV1 -> selects hardware AV1
        let av1_negotiated =
            negotiate_optimal_video_codec(&modern_gpu, &[VideoCodec::Av1, VideoCodec::H264])?;
        assert_eq!(
            av1_negotiated,
            NegotiatedVideoCodec {
                codec: VideoCodec::Av1,
                is_hardware_accelerated: true,
            }
        );

        // 2. Older peer without AV1 decode -> transparently falls back to hardware HEVC
        let hevc_fallback =
            negotiate_optimal_video_codec(&modern_gpu, &[VideoCodec::Hevc, VideoCodec::H264])?;
        assert_eq!(
            hevc_fallback,
            NegotiatedVideoCodec {
                codec: VideoCodec::Hevc,
                is_hardware_accelerated: true,
            }
        );
        Ok(())
    }

    #[test]
    fn social_calendar_intersects_optimal_availability_windows() -> DomainResult<()> {
        let u1 = UserId::from_u128(1);
        let u2 = UserId::from_u128(2);
        let u3 = UserId::from_u128(3);

        let t = |hour: u32| -> DomainResult<_> {
            Utc.with_ymd_and_hms(2026, 11, 20, hour, 0, 0)
                .single()
                .ok_or_else(|| DomainError::InvalidMessageContent {
                    reason: "invalid test timestamp".to_owned(),
                })
        };

        let blocks = vec![
            AvailabilityBlock {
                user_id: u1,
                slot: TimeSlot::new(t(17)?, t(21)?)?,
                level: AvailabilityLevel::IdealPreferred,
            },
            AvailabilityBlock {
                user_id: u2,
                slot: TimeSlot::new(t(18)?, t(22)?)?,
                level: AvailabilityLevel::IdealPreferred,
            },
            AvailabilityBlock {
                user_id: u3,
                slot: TimeSlot::new(t(19)?, t(20)?)?,
                level: AvailabilityLevel::Available,
            },
        ];

        let optimal = compute_optimal_meeting_windows(&blocks, 60);
        assert_eq!(optimal.len(), 5);
        // Best 60-min window where all 3 users overlap is 19:00 -> 20:00 UTC
        assert_eq!(optimal[0].available_users.len(), 3);
        assert_eq!(optimal[0].slot.start_utc(), t(19)?);
        assert_eq!(optimal[0].slot.end_utc(), t(20)?);
        Ok(())
    }

    #[test]
    fn link_platform_detects_tiktok_instagram_youtube_and_x() -> DomainResult<()> {
        let urls = [
            ("https://www.tiktok.com/@rust/video/123", LinkPlatform::TikTok),
            ("https://www.instagram.com/reel/abc/", LinkPlatform::Instagram),
            ("https://youtu.be/dQw4w9WgXcQ", LinkPlatform::YouTube),
            ("https://x.com/rustlang/status/1", LinkPlatform::TwitterX),
        ];

        for (raw, expected) in urls {
            let parsed = Url::parse(raw).map_err(|e| DomainError::InvalidMessageContent {
                reason: e.to_string(),
            })?;
            assert_eq!(LinkPlatform::from_url(&parsed), expected);
        }
        Ok(())
    }
}
