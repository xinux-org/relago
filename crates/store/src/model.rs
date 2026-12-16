// What the store keeps, as written to disk. 
// All times are µs since the epoch.

use std::collections::BTreeMap;

use relago_proto::{Details, DetectorId, Owner, ProblemKind, Severity, Subject};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The schema version this build writes.
pub const SCHEMA: u32 = 1;

/// `problems/<fingerprint>/problem.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    pub schema: u32,
    /// `fp_v1:…`; also the problem's ID.
    pub fingerprint: String,
    pub kind: ProblemKind,
    pub detector: DetectorId,
    pub severity: Severity,
    pub owner: Owner,
    pub subject: Subject,
    pub state: ProblemState,
    pub first_seen: u64,
    pub last_seen: u64,
    /// Every occurrence ever recorded, not only those kept.
    pub count: u64,
    /// Package versions seen, oldest first.
    pub versions: Vec<String>,
    /// CRASH-2: the problem keeps recurring.
    pub looping: bool,
    pub last_notified: Option<u64>,
    /// Of the latest occurrence (S4).
    pub details: Details,
    /// Newest last; at most `Limits::occurrences`.
    pub occurrences: Vec<Occurrence>,
    /// Stage 2: the server's reference, its resolution, the sent reports.
    /// Kept so the schema does not change then.
    pub server_ref: Option<String>,
    pub resolution: Option<Value>,
    pub sent: Vec<Value>,
}

/// What differs between occurrences of one problem (S4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Occurrence {
    /// Counts up per problem, never reused.
    pub id: u64,
    pub at: u64,
    pub boot_id: String,
    /// The package version, for programs from the Nix store.
    pub version: Option<String>,
    pub dedup_key: String,
    /// Journal cursors of the entries used.
    pub evidence: Vec<String>,
    pub severity_hint: Severity,
    pub has_excerpt: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProblemState {
    New,
    Notified,
    Reported,
    Ignored,
    Known,
    Resolved,
    Shadow,
}

/// `state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub schema: u32,
    /// The last entry whose results are on disk.
    pub journal_cursor: Option<String>,
    /// Newest last (RFC 0002 §3.9; filled by P2-8).
    pub boots: Vec<Boot>,
    /// Each detector's own state (ADR 0011 §3), by detector ID.
    pub detectors: BTreeMap<String, DetectorState>,
    /// 32 random bytes as hex, for keyed fingerprint parts (ADR 0013 §2).
    /// Never sent.
    pub machine_secret: String,
}

/// What `State::detector_state` found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Restore {
    /// Nothing saved: the detector starts fresh.
    Nothing,
    State(Value),
    /// Saved with another schema: dropped, and the detector starts fresh
    Dropped {
        saved: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectorState {
    /// The detector's `state_version` when this was saved.
    pub schema: u32,
    pub state: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Boot {
    pub boot_id: String,
    pub started_at: u64,
    pub kernel: Option<String>,
    pub system_hash: Option<String>,
    pub nixos_version: Option<String>,
    pub generation: Option<u64>,
}

impl State {
    /// A new state with a fresh `machine_secret`.
    #[must_use]
    pub fn fresh() -> Self {
        Self {
            schema: SCHEMA,
            journal_cursor: None,
            boots: Vec::new(),
            detectors: BTreeMap::new(),
            machine_secret: hex::encode(rand::random::<[u8; 32]>()),
        }
    }

    /// A detector's saved state, if its schema is `schema`.
    #[must_use]
    pub fn detector_state(&self, id: &str, schema: u32) -> Restore {
        match self.detectors.get(id) {
            None => Restore::Nothing,
            Some(saved) if saved.schema == schema => Restore::State(saved.state.clone()),
            Some(saved) => Restore::Dropped {
                saved: saved.schema,
            },
        }
    }

    /// Saves a detector's state; `Null` (never saved) removes it.
    pub fn set_detector_state(&mut self, id: &str, schema: u32, state: Value) {
        if state.is_null() {
            self.detectors.remove(id);
        } else {
            self.detectors
                .insert(id.to_owned(), DetectorState { schema, state });
        }
    }

    /// The `machine_secret` as bytes.
    #[must_use]
    pub fn secret(&self) -> Vec<u8> {
        hex::decode(&self.machine_secret).unwrap_or_default()
    }
}

/// Retention limits become configuration keys
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub occurrences: usize,
    pub max_age_usec: u64,
    pub problems: usize,
    pub bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            occurrences: 20,
            max_age_usec: 90 * 24 * 3600 * 1_000_000,
            problems: 1000,
            bytes: 64 * 1024 * 1024,
        }
    }
}
