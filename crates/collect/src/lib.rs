// The detector contract (ADR 0011) and the detectors (RFC 0002 §5).

// pub mod bench;
mod ctx;
mod descriptor;
mod detector;
pub mod ids;
mod event;

#[cfg(feature = "live")]
pub use ctx::LiveJournal;
pub use ctx::{Clock, Ctx, JournalQuery, Roots, SystemClock};
pub use descriptor::{Descriptor, Match, MatchGroup, Rollout, Schedule};
pub use detector::{
    Detector, DetectorInput, DetectorOutput, EventRef, ProblemChange, RawEvent, ScheduleId,
    WindowChange, WindowId,
};

pub use event::{to_usec as event_usec, Event};
