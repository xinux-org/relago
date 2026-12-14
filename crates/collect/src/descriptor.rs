use std::time::Duration;

use relago_journal::Entry;
use relago_proto::{DetectorId, ProblemKind};

use crate::ids::MessageId;
use crate::{ScheduleId, WindowId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descriptor {
    pub id: DetectorId,
    // The kinds this detector emits; anything else is refused.
    pub kinds: Vec<ProblemKind>,
    // Journal entries to receive: those matching any of the groups.
    pub journal: Vec<MatchGroup>,
    pub schedules: Vec<(ScheduleId, Schedule)>,
    // Detectors whose events this detector receives.
    pub events: Vec<DetectorId>,
    // Windows whose changes this detector receives.
    pub windows: Vec<WindowId>,
    // Version of the detector's state; bumped when its shape changes.
    pub state_version: u32,
    pub rollout: Rollout,
}

impl Descriptor {
    // A detector emitting `kinds` that subscribes to nothing yet.
    #[must_use]
    pub const fn new(id: DetectorId, kinds: Vec<ProblemKind>) -> Self {
        Self {
            id,
            kinds,
            journal: Vec::new(),
            schedules: Vec::new(),
            events: Vec::new(),
            windows: Vec::new(),
            state_version: 1,
            rollout: Rollout::Active,
        }
    }

    // Whether `entry` is one this detector subscribed to.
    #[must_use]
    pub fn wants(&self, entry: &Entry) -> bool {
        self.journal.iter().any(|group| group.matches(entry))
    }
}

// `FIELD=value`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Match {
    pub field: String,
    pub value: String,
}

impl Match {
    pub fn new(field: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            value: value.into(),
        }
    }

    #[must_use]
    pub fn message_id(id: MessageId) -> Self {
        Self::new("MESSAGE_ID", id.to_string())
    }
}

// Matches combined as sd-journal does: matches on the same field are
// alternatives, matches on different fields must all hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MatchGroup(pub Vec<Match>);

impl MatchGroup {
    #[must_use]
    pub fn matches(&self, entry: &Entry) -> bool {
        self.0.iter().all(|m| {
            self.0
                .iter()
                .filter(|other| other.field == m.field)
                .any(|other| entry.get(&other.field) == Some(other.value.as_bytes()))
        })
    }
}

impl From<Match> for MatchGroup {
    fn from(m: Match) -> Self {
        Self(vec![m])
    }
}

// When a schedule fires (ADR 0011 §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Schedule {
    // Each time the daemon starts.
    OnStart,
    // The first start in a boot, as part of the boot batch (RFC 0002 §3.9).
    OncePerBoot,
    Every(Duration),
    // When a window closes.
    AfterWindow(WindowId),
}

// Whether a detector's problems are shown, or only counted
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rollout {
    Active,
    Shadow,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(fields: &[(&str, &str)]) -> Entry {
        Entry {
            fields: fields
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.as_bytes().to_vec()))
                .collect(),
            ..Entry::default()
        }
    }

    #[test]
    fn same_field_is_or_other_fields_are_and() {
        let group = MatchGroup(vec![
            Match::new("UNIT", "a.service"),
            Match::new("UNIT", "b.service"),
            Match::new("_PID", "1"),
        ]);
        assert!(group.matches(&entry(&[("UNIT", "b.service"), ("_PID", "1")])));
        assert!(!group.matches(&entry(&[("UNIT", "b.service"), ("_PID", "2")])));
        assert!(!group.matches(&entry(&[("UNIT", "c.service"), ("_PID", "1")])));
        assert!(!group.matches(&entry(&[("_PID", "1")])));
    }

    #[test]
    fn any_group_is_enough() -> Result<(), relago_proto::InvalidDetectorId> {
        let mut descriptor = Descriptor::new(DetectorId::new("TEST-1")?, vec![]);
        descriptor.journal = vec![Match::new("A", "1").into(), Match::new("B", "2").into()];
        assert!(descriptor.wants(&entry(&[("B", "2")])));
        assert!(!descriptor.wants(&entry(&[("C", "3")])));
        Ok(())
    }
}
