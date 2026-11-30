//! Application use-case orchestrators driving the [`echo_domain::ports`] traits.

use chrono::Utc;
use echo_domain::error::DomainResult;
use echo_domain::events::DomainEvent;
use echo_domain::ids::{ChannelId, MessageId, ThreadId, UserId};
use echo_domain::message::{ClusterTag, Message};
use echo_domain::permissions::{PermissionCalculator, PermissionFlags};
use echo_domain::ports::{MessageRepository, NetworkTransport};
use tracing::instrument;

/// Orchestrates message creation, RBAC verification, `FTS5` storage, and `QUIC` dispatch.
pub struct MessagingUseCase<R, N> {
    repository: R,
    network: N,
}

impl<R, N> MessagingUseCase<R, N>
where
    R: MessageRepository,
    N: NetworkTransport,
{
    /// Creates a new [`MessagingUseCase`] wired to its storage and network ports.
    #[must_use]
    pub const fn new(repository: R, network: N) -> Self {
        Self {
            repository,
            network,
        }
    }

    /// Validates RBAC permissions, constructs a message with extracted `#marca` tags and `@`
    /// mentions, persists it to local storage, and publishes it over `QUIC`.
    ///
    /// # Errors
    ///
    /// Returns a [`echo_domain::error::DomainError`] if RBAC authorization fails, content is invalid,
    /// or an underlying adapter fails.
    #[instrument(skip(self, content))]
    pub fn send_message(
        &self,
        author_id: UserId,
        channel_id: ChannelId,
        effective_permissions: PermissionFlags,
        content: String,
        reply_to: Option<MessageId>,
        thread_id: Option<ThreadId>,
    ) -> DomainResult<Message> {
        let required = if thread_id.is_some() {
            PermissionFlags::SEND_MESSAGES_IN_THREADS
        } else {
            PermissionFlags::SEND_MESSAGES
        };
        PermissionCalculator::require(author_id, Some(channel_id), effective_permissions, required)?;

        let message = Message::new(
            MessageId::new_v7(),
            channel_id,
            author_id,
            content,
            reply_to,
            thread_id,
            Vec::new(),
            Utc::now(),
        )?;

        self.repository.save_message(&message)?;
        self.network.publish_event(&DomainEvent::MessagePublished {
            message: Box::new(message.clone()),
        })?;

        Ok(message)
    }

    /// Filters messages by a `#marca` [`ClusterTag`] across a channel or workspace.
    ///
    /// # Errors
    ///
    /// Returns a [`echo_domain::error::DomainError`] if the `FTS5` query fails.
    #[instrument(skip(self))]
    pub fn filter_by_cluster(
        &self,
        channel_scope: Option<ChannelId>,
        tag: &ClusterTag,
        limit: usize,
    ) -> DomainResult<Vec<Message>> {
        self.repository
            .search_by_cluster_tag(channel_scope, tag, limit)
    }
}
