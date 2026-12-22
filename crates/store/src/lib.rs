// The problem store detected problems and daemon's state
// kept across restarts and crashes as JSON files

mod fs;
mod json;
pub mod micro;
mod model;
pub mod policy;

use anyhow::Result;
use relago_collect::{ProblemChange, RawEvent};
use relago_proto::ProblemId;

pub use json::{clean, read_problems, JsonStore};
pub use model::{
    Boot, Caller, Denied, DetectorState, Ignore, IgnoreEntry, Ignores, Limits, Occurrence, Problem,
    ProblemState, Restore, State, SCHEMA,
};

/// What `record` did with an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recorded {
    /// A problem not seen before.
    New,
    /// Another occurrence of a known problem; `count` occurrences so far.
    Occurrence { count: u64 },
    /// An occurrence already recorded (same `dedup_key`); nothing changed.
    Duplicate,
}

// The store, behind a trait so another backend (`SQLite``) would touch only
// this crate (ADR 0002). Changes are in memory until `flush`.
pub trait ProblemStore {
    /// Records one occurrence of the problem `fingerprint`.
    fn record(&mut self, fingerprint: &str, event: &RawEvent) -> Recorded;
    /// A detector's `DetectorOutput::Update`.
    fn apply(&mut self, id: &ProblemId, change: &ProblemChange) -> Result<()>;
    /// A detector's `DetectorOutput::Resolve`.
    fn resolve(&mut self, id: &ProblemId) -> Result<()>;
    /// The policy's decisions: notified at `at`, reported, ignored, …
    fn mark(&mut self, id: &ProblemId, state: ProblemState, at: u64) -> Result<()>;
    /// Notified, waiting for a session to confirm it. `mark` with
    /// `Notified` is the confirmation.
    fn mark_pending(&mut self, id: &ProblemId) -> Result<()>;
    /// The ignore list, to be written on the next flush.
    fn ignores_mut(&mut self) -> &mut Ignores;
    fn problem(&self, id: &ProblemId) -> Option<&Problem>;
    fn problems(&self) -> impl Iterator<Item = &Problem>;
    /// The ignore list (`ignores.json`).
    fn ignores(&self) -> &Ignores;
    fn state(&self) -> &State;
    /// The state, to be written on the next flush.
    fn state_mut(&mut self) -> &mut State;
    /// Applies the retention limits; returns the evicted fingerprints.
    fn retain(&mut self, now_usec: u64) -> Vec<String>;
    /// Writes everything changed: problems first, then the state.
    fn flush(&mut self) -> Result<()>;
}
