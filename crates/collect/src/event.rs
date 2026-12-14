use std::time::{Duration, SystemTime, UNIX_EPOCH};

use relago_journal::Entry;
use relago_proto::{Details, DetectorId, Owner, Severity, Subject};

use crate::{RawEvent, Skip};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    at: SystemTime,
    boot_id: Option<String>,
    evidence: Vec<String>,
    owner: Option<Owner>,
    subject: Option<Subject>,
    severity: Option<Severity>,
    dedup_key: Option<String>,
    details: Option<Details>,
}

// An event from one entry: its time, its boot and its cursor as evidence.
impl From<&Entry> for Event {
    fn from(entry: &Entry) -> Self {
        Self {
            boot_id: entry.get_str("_BOOT_ID").map(str::to_owned),
            evidence: vec![entry.cursor.clone()],
            ..Self::new(from_usec(entry.realtime_usec))
        }
    }
}

impl Event {
    // An event with no journal entry behind it, e.g. from a timeout.
    #[must_use]
    pub const fn new(at: SystemTime) -> Self {
        Self {
            at,
            boot_id: None,
            evidence: Vec::new(),
            owner: None,
            subject: None,
            severity: None,
            dedup_key: None,
            details: None,
        }
    }

    #[must_use]
    pub const fn at(mut self, at: SystemTime) -> Self {
        self.at = at;
        self
    }

    // The time, in µs since the epoch.
    #[must_use]
    pub fn at_usec(self, at: u64) -> Self {
        self.at(from_usec(at))
    }

    #[must_use]
    pub fn boot_id(mut self, boot_id: impl Into<String>) -> Self {
        self.boot_id = Some(boot_id.into());
        self
    }

    // Adds the cursor of another entry used.
    #[must_use]
    pub fn evidence(mut self, cursor: impl Into<String>) -> Self {
        self.evidence.push(cursor.into());
        self
    }

    #[must_use]
    pub const fn owner(mut self, owner: Owner) -> Self {
        self.owner = Some(owner);
        self
    }

    #[must_use]
    pub fn subject(mut self, subject: Subject) -> Self {
        self.subject = Some(subject);
        self
    }

    #[must_use]
    pub const fn severity(mut self, severity: Severity) -> Self {
        self.severity = Some(severity);
        self
    }

    #[must_use]
    pub fn dedup_key(mut self, key: impl Into<String>) -> Self {
        self.dedup_key = Some(key.into());
        self
    }

    // The details; the event's kind follows from them.
    #[must_use]
    pub fn details(mut self, details: Details) -> Self {
        self.details = Some(details);
        self
    }

    // The finished event of `detector`.
    pub fn build(self, detector: DetectorId) -> Result<RawEvent, Skip> {
        let details = self.details.ok_or(Skip::Incomplete("details"))?;
        Ok(RawEvent {
            detector,
            kind: details.kind(),
            at: self.at,
            boot_id: self.boot_id.ok_or(Skip::Incomplete("boot_id"))?,
            owner: self.owner.ok_or(Skip::Incomplete("owner"))?,
            subject: self.subject.ok_or(Skip::Incomplete("subject"))?,
            severity_hint: self.severity.ok_or(Skip::Incomplete("severity"))?,
            dedup_key: self.dedup_key.ok_or(Skip::Incomplete("dedup_key"))?,
            details,
            evidence: self.evidence,
        })
    }
}

#[must_use]
pub fn from_usec(usec: u64) -> SystemTime {
    UNIX_EPOCH
        .checked_add(Duration::from_micros(usec))
        .unwrap_or(UNIX_EPOCH)
}

#[must_use]
pub fn to_usec(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_micros()).ok())
        .unwrap_or_default()
}
