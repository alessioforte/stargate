use anyhow::{Result, ensure};
use serde::Serialize;

use super::{AuditId, OutboxStatus};
use crate::Timestamp;

/// Inclusive lower bound and exclusive upper bound, in UTC.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct OutboxTimeWindow {
    since: Option<Timestamp>,
    until: Option<Timestamp>,
}

impl OutboxTimeWindow {
    pub fn new(since: Option<Timestamp>, until: Option<Timestamp>) -> Result<Self> {
        ensure!(
            since.zip(until).is_none_or(|(since, until)| since <= until),
            "outbox time window is inverted: since must not be after until"
        );
        Ok(Self { since, until })
    }

    pub fn since(self) -> Option<Timestamp> {
        self.since
    }

    pub fn until(self) -> Option<Timestamp> {
        self.until
    }
}

#[derive(Debug, Clone)]
pub enum OutboxRepublishSelection {
    PublishedWindow(OutboxTimeWindow),
    EventIds(Vec<AuditId>),
}

#[derive(Debug, Clone)]
pub struct OutboxRepublishFilter {
    selection: OutboxRepublishSelection,
    statuses: Vec<OutboxStatus>,
}

impl OutboxRepublishFilter {
    pub fn new(
        selection: OutboxRepublishSelection,
        mut statuses: Vec<OutboxStatus>,
    ) -> Result<Self> {
        match &selection {
            OutboxRepublishSelection::PublishedWindow(window) => {
                ensure!(
                    window.since.is_some() || window.until.is_some(),
                    "republish requires a publication window or event IDs"
                );
                if statuses.is_empty() {
                    statuses.push(OutboxStatus::Published);
                }
            }
            OutboxRepublishSelection::EventIds(ids) => {
                ensure!(!ids.is_empty(), "republish requires at least one event ID");
                if statuses.is_empty() {
                    statuses.extend([
                        OutboxStatus::Published,
                        OutboxStatus::Archived,
                        OutboxStatus::DeadLettered,
                    ]);
                }
            }
        }
        Ok(Self {
            selection,
            statuses,
        })
    }

    pub fn selection(&self) -> &OutboxRepublishSelection {
        &self.selection
    }

    pub fn statuses(&self) -> &[OutboxStatus] {
        &self.statuses
    }
}

#[derive(Debug, Clone)]
pub struct OutboxExportFilter {
    pub created: OutboxTimeWindow,
    pub statuses: Vec<OutboxStatus>,
}

impl OutboxExportFilter {
    pub fn new(created: OutboxTimeWindow, statuses: Vec<OutboxStatus>) -> Self {
        Self {
            created,
            statuses: if statuses.is_empty() {
                vec![OutboxStatus::Published, OutboxStatus::Archived]
            } else {
                statuses
            },
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct OutboxStatusCounts {
    pub pending: i64,
    pub published: i64,
    pub archived: i64,
    pub dead_lettered: i64,
}

impl OutboxStatusCounts {
    pub fn total(&self) -> i64 {
        self.pending + self.published + self.archived + self.dead_lettered
    }
}
