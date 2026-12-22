
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use relago_proto::{Owner, ProblemId, Severity};

use crate::{Ignores, Problem, ProblemState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicyConfig {
    pub notify_min_severity: Severity,
    pub renotify_after: Duration,
    pub rate_limit: usize,
    pub rate_window: Duration,
    pub boot_grace: Duration,
}

impl Default for PolicyConfig {
    fn default() -> Self {
        Self {
            notify_min_severity: Severity::High,
            renotify_after: Duration::from_hours(24),
            rate_limit: 3,
            rate_window: Duration::from_mins(10),
            boot_grace: Duration::from_secs(120),
        }
    }
}

// Who a notification goes to: the problem's owner, or the admins for system
// problems. Rate limits count per audience.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Audience {
    User(u32),
    Admins,
}

impl Audience {
    #[must_use]
    pub const fn of(owner: Owner) -> Self {
        match owner {
            Owner::User { uid } => Self::User(uid),
            Owner::System => Self::Admins,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Notify,
    // Held until the boot grace period ends.
    Held,
    // Recorded, not notified.
    Silent(Why),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    BelowThreshold,
    NotifiedRecently,
    RateLimited,
    Ignored,
    Shadow,
    // Notified already, and no session has confirmed it yet.
    PendingDelivery,
}

// The problems held during the boot grace period, for one audience: one
// notification, "N problems detected", naming the most serious.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    pub audience: Audience,
    pub problems: Vec<ProblemId>,
}

#[derive(Debug, Clone)]
pub struct Policy {
    config: PolicyConfig,
    grace_until: u64,
    // Notifications sent, per audience, newest last, within the rate window.
    sent: BTreeMap<Audience, VecDeque<u64>>,
    held: BTreeMap<Audience, BTreeSet<ProblemId>>,
}

impl Policy {
    // A policy for a daemon started at `started`; `new_boot` if this is the
    // daemon's first start in this boot, so the grace period applies.
    #[must_use]
    pub fn new(config: PolicyConfig, started: u64, new_boot: bool) -> Self {
        Self {
            config,
            grace_until: if new_boot {
                started.saturating_add(usec(config.boot_grace))
            } else {
                started
            },
            sent: BTreeMap::new(),
            held: BTreeMap::new(),
        }
    }

    // What to do about `problem`, which has just had an occurrence at
    // `now`. `Notify` counts against the rate limit: the caller notifies.
    pub fn decide(&mut self, problem: &Problem, ignores: &Ignores, now: u64) -> Decision {
        if problem.state == ProblemState::Shadow {
            return Decision::Silent(Why::Shadow);
        }
        if problem.state == ProblemState::Ignored || ignores.covers(problem) {
            return Decision::Silent(Why::Ignored);
        }
        if problem.pending_delivery {
            return Decision::Silent(Why::PendingDelivery);
        }
        if problem.severity < self.config.notify_min_severity {
            return Decision::Silent(Why::BelowThreshold);
        }
        let renotify = usec(self.config.renotify_after);
        if problem
            .last_notified
            .is_some_and(|last| last.saturating_add(renotify) > now)
        {
            return Decision::Silent(Why::NotifiedRecently);
        }
        let audience = Audience::of(problem.owner);
        if now < self.grace_until {
            self.held
                .entry(audience)
                .or_default()
                .insert(ProblemId(problem.fingerprint.clone()));
            return Decision::Held;
        }
        if !self.take_slot(audience, now) {
            return Decision::Silent(Why::RateLimited);
        }
        Decision::Notify
    }

    // When the grace period is over, the held problems, one batch per
    // audience; each batch is one notification against the rate limit.
    pub fn tick(&mut self, now: u64) -> Vec<Batch> {
        if now < self.grace_until || self.held.is_empty() {
            return Vec::new();
        }
        let held = std::mem::take(&mut self.held);
        held.into_iter()
            .filter(|(audience, _)| self.take_slot(*audience, now))
            .map(|(audience, problems)| Batch {
                audience,
                problems: problems.into_iter().collect(),
            })
            .collect()
    }

    // Whether `audience` may get another notification now; if so, counts it.
    fn take_slot(&mut self, audience: Audience, now: u64) -> bool {
        let window = usec(self.config.rate_window);
        let sent = self.sent.entry(audience).or_default();
        while sent
            .front()
            .is_some_and(|at| at.saturating_add(window) <= now)
        {
            sent.pop_front();
        }
        if sent.len() >= self.config.rate_limit {
            return false;
        }
        sent.push_back(now);
        true
    }
}

fn usec(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}
