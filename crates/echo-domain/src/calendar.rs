//! Synchronized Social Calendar (`Calendario Social Sincronizado`) and automatic
//! multi-participant availability intersection algorithm.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{DomainError, DomainResult};
use crate::ids::{CalendarEventId, GroupId, RoomId, UserId};

/// Validated half-open UTC time interval $[t_{\text{start}}, t_{\text{end}})$ where $t_{\text{start}} < t_{\text{end}}$.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TimeSlot {
    start_utc: DateTime<Utc>,
    end_utc: DateTime<Utc>,
}

impl TimeSlot {
    /// Creates a validated [`TimeSlot`] ensuring `start_utc < end_utc`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::InvalidTimeSlot`] if `end_utc <= start_utc`.
    pub fn new(start_utc: DateTime<Utc>, end_utc: DateTime<Utc>) -> DomainResult<Self> {
        if end_utc <= start_utc {
            return Err(DomainError::InvalidTimeSlot {
                start_utc: start_utc.to_rfc3339(),
                end_utc: end_utc.to_rfc3339(),
                reason: "end timestamp must be strictly after start timestamp".to_owned(),
            });
        }
        Ok(Self { start_utc, end_utc })
    }

    /// Inclusive start timestamp in UTC.
    #[must_use]
    pub const fn start_utc(&self) -> DateTime<Utc> {
        self.start_utc
    }

    /// Exclusive end timestamp in UTC.
    #[must_use]
    pub const fn end_utc(&self) -> DateTime<Utc> {
        self.end_utc
    }

    /// Duration of the time slot.
    #[must_use]
    pub fn duration(&self) -> Duration {
        self.end_utc - self.start_utc
    }

    /// Duration in whole minutes.
    #[must_use]
    pub fn duration_minutes(&self) -> i64 {
        self.duration().num_minutes()
    }

    /// Returns `true` if `self` and `other` have a non-empty overlap.
    #[must_use]
    pub fn overlaps(&self, other: &Self) -> bool {
        self.start_utc < other.end_utc && other.start_utc < self.end_utc
    }

    /// Computes the overlapping intersection of `self` and `other`, if any.
    #[must_use]
    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let start = self.start_utc.max(other.start_utc);
        let end = self.end_utc.min(other.end_utc);
        if start < end {
            Some(Self {
                start_utc: start,
                end_utc: end,
            })
        } else {
            None
        }
    }
}

/// Preference tier of a participant's availability block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AvailabilityLevel {
    /// Participant is available to join plans during this window.
    Available,
    /// Participant strongly prefers this window (ideal time).
    IdealPreferred,
}

/// Published availability block for a user on the shared social calendar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvailabilityBlock {
    /// User who published this availability block.
    pub user_id: UserId,
    /// UTC time interval during which the user is free.
    pub slot: TimeSlot,
    /// Preference level (`Available` or `IdealPreferred`).
    pub level: AvailabilityLevel,
}

/// Synchronized social calendar event (`Plan Social`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarEvent {
    /// Unique identifier of the scheduled event.
    pub id: CalendarEventId,
    /// Optional group scope (`None` for direct friend plans).
    pub group_id: Option<GroupId>,
    /// User who organized the plan.
    pub organizer_id: UserId,
    /// Title of the plan or gathering.
    pub title: String,
    /// Optional notes or agenda.
    pub description: Option<String>,
    /// Scheduled UTC time window.
    pub slot: TimeSlot,
    /// Confirmed attendees.
    pub attendees: Vec<UserId>,
    /// Optional 3D spatial room automatically linked to the event.
    pub linked_room_id: Option<RoomId>,
}

/// Ranked candidate meeting window produced by intersecting participant schedules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptimalMeetingWindow {
    /// Intersected UTC time window meeting the minimum duration requirement.
    pub slot: TimeSlot,
    /// Participants who are free across the entire `slot`.
    pub available_users: Vec<UserId>,
    /// Subset count of `available_users` who marked this window as [`AvailabilityLevel::IdealPreferred`].
    pub preferred_count: usize,
}

/// Cross-references availability blocks across participants using an event-point sweep-line
/// to surface optimal overlapping windows of at least `min_duration_minutes`.
///
/// Results are sorted descending by:
/// 1. Number of available participants (`available_users.len()`)
/// 2. Number of participants marking [`AvailabilityLevel::IdealPreferred`] (`preferred_count`)
/// 3. Total window duration (`slot.duration_minutes()`)
#[must_use]
pub fn compute_optimal_meeting_windows(
    blocks: &[AvailabilityBlock],
    min_duration_minutes: i64,
) -> Vec<OptimalMeetingWindow> {
    if blocks.is_empty() || min_duration_minutes <= 0 {
        return Vec::new();
    }

    // Collect and deduplicate all elementary time boundaries
    let mut time_points: Vec<DateTime<Utc>> = Vec::with_capacity(blocks.len() * 2);
    for block in blocks {
        time_points.push(block.slot.start_utc());
        time_points.push(block.slot.end_utc());
    }
    time_points.sort_unstable();
    time_points.dedup();

    if time_points.len() < 2 {
        return Vec::new();
    }

    // Build elementary intervals with their active participant sets
    let mut elementary: Vec<OptimalMeetingWindow> = Vec::new();
    for window in time_points.windows(2) {
        let start = window[0];
        let end = window[1];
        let Ok(elem_slot) = TimeSlot::new(start, end) else {
            continue;
        };

        let mut available_users: Vec<UserId> = Vec::new();
        let mut preferred_users: Vec<UserId> = Vec::new();

        for block in blocks {
            if block.slot.start_utc() <= start && block.slot.end_utc() >= end {
                if !available_users.contains(&block.user_id) {
                    available_users.push(block.user_id);
                }
                if block.level == AvailabilityLevel::IdealPreferred
                    && !preferred_users.contains(&block.user_id)
                {
                    preferred_users.push(block.user_id);
                }
            }
        }

        if available_users.is_empty() {
            continue;
        }
        available_users.sort_unstable();
        let preferred_count = preferred_users.len();

        // Coalesce adjacent elementary intervals that have identical participant sets
        if let Some(last) = elementary.last_mut() {
            if last.slot.end_utc() == start
                && last.available_users == available_users
                && last.preferred_count == preferred_count
            {
                if let Ok(merged_slot) = TimeSlot::new(last.slot.start_utc(), end) {
                    last.slot = merged_slot;
                    continue;
                }
            }
        }

        elementary.push(OptimalMeetingWindow {
            slot: elem_slot,
            available_users,
            preferred_count,
        });
    }

    // Filter by minimum duration and sort by highest attendance + preference + duration
    let mut results: Vec<OptimalMeetingWindow> = elementary
        .into_iter()
        .filter(|w| w.slot.duration_minutes() >= min_duration_minutes)
        .collect();

    results.sort_by(|a, b| {
        b.available_users
            .len()
            .cmp(&a.available_users.len())
            .then_with(|| b.preferred_count.cmp(&a.preferred_count))
            .then_with(|| b.slot.duration_minutes().cmp(&a.slot.duration_minutes()))
            .then_with(|| a.slot.start_utc().cmp(&b.slot.start_utc()))
    });

    results
}
