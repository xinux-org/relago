use std::time::{Instant, SystemTime};

use relago_journal::Entry;
use relago_proto::{Details, DetectorId, Owner, ProblemId, ProblemKind, Severity, Subject};
use serde::{Deserialize, Serialize};

use crate::{Ctx, Descriptor};

// A detector. Each runs in its own task and is never called concurrently
// with itself, so `&mut self` needs no locks (ADR 0011 §6).
pub trait Detector: Send {
    // What the detector is and what it subscribes to. Read once, at start.
    fn descriptor(&self) -> &Descriptor;

    // One input the detector subscribed to.
    fn on_input(&mut self, input: DetectorInput<'_>, ctx: &mut Ctx) -> Vec<DetectorOutput>;

    // Called periodically, for timeouts such as SVC-1's 60 s recovery check.
    fn on_tick(&mut self, _now: Instant, _ctx: &mut Ctx) -> Vec<DetectorOutput> {
        Vec::new()
    }
}

impl Detector for Box<dyn Detector> {
    fn descriptor(&self) -> &Descriptor {
        self.as_ref().descriptor()
    }

    fn on_input(&mut self, input: DetectorInput<'_>, ctx: &mut Ctx) -> Vec<DetectorOutput> {
        self.as_mut().on_input(input, ctx)
    }

    fn on_tick(&mut self, now: Instant, ctx: &mut Ctx) -> Vec<DetectorOutput> {
        self.as_mut().on_tick(now, ctx)
    }
}

#[derive(Debug, Clone, Copy)]
pub enum DetectorInput<'a> {
    // A journal entry matching one of the detector's match groups.
    Entry(&'a Entry),
    // A schedule the detector declared has fired.
    Schedule(ScheduleId),
    // Another detector's event, before correlation.
    Event(&'a RawEvent),
    // A suppression window opened or closed.
    Window(WindowChange),
}

// Everything a detector can do (ADR 0011 §1). A new variant needs a new ADR.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetectorOutput {
    // A new occurrence of a problem. Boxed: an event is far larger than
    // the other outputs.
    Emit(Box<RawEvent>),
    // Change a stored problem, e.g. CRASH-2 raising severity.
    Update(ProblemId, ProblemChange),
    // The problem has cleared, e.g. DISK-2 after a cleanup.
    Resolve(ProblemId),
    // The second event is related to the first, e.g. SESS-1 to its CRASH-1.
    Link(EventRef, EventRef),
    // The event is this detector's to report; its own detector stays silent.
    Claim(EventRef),
}

// One occurrence of a problem, as a detector saw it (RFC 0002 §3.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawEvent {
    pub detector: DetectorId,
    pub kind: ProblemKind,
    // When it happened, in nanoseconds since the epoch on the wire.
    #[serde(with = "usec")]
    pub at: SystemTime,
    pub boot_id: String,
    pub owner: Owner,
    pub subject: Subject,
    // The detector's default; the policy may change it.
    pub severity_hint: Severity,
    // Identity of this occurrence; the store ignores repeats.
    pub dedup_key: String,
    pub details: Details,
    // Cursors of every journal entry used.
    pub evidence: Vec<String>,
}

impl RawEvent {
    #[must_use]
    pub fn reference(&self) -> EventRef {
        EventRef {
            detector: self.detector.clone(),
            dedup_key: self.dedup_key.clone(),
        }
    }
}

// Names an event by its detector and occurrence.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EventRef {
    pub detector: DetectorId,
    pub dedup_key: String,
}

// A change to a stored problem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemChange {
    Severity(Severity),
    // CRASH-2: the problem keeps recurring.
    Looping(bool),
}

// A schedule a detector declares, by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScheduleId(pub &'static str);

// A suppression window (RFC 0002 §3.5), by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowId(pub &'static str);

impl WindowId {
    // From the start of `shutdown.target` to the end of the boot.
    pub const SHUTDOWN: Self = Self("shutdown");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowChange {
    pub window: WindowId,
    pub open: bool,
}

mod usec {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use serde::{de::Error as _, ser::Error as _, Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(time: &SystemTime, serializer: S) -> Result<S::Ok, S::Error> {
        let since = time.duration_since(UNIX_EPOCH).map_err(S::Error::custom)?;
        let usec = u64::try_from(since.as_micros()).map_err(S::Error::custom)?;
        serializer.serialize_u64(usec)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<SystemTime, D::Error> {
        let usec = u64::deserialize(deserializer)?;
        UNIX_EPOCH
            .checked_add(Duration::from_micros(usec))
            .ok_or_else(|| D::Error::custom("time out of range"))
    }
}
