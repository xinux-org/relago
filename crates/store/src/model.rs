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
    // Notified, but no session has confirmed it yet (P2-7; RFC 0001 §6.3,
    // Delivery): `last_notified` is set at delivery.
    #[serde(default)]
    pub pending_delivery: bool,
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

// `ignores.json`: problems that are recorded but never Notified
// An entry with a `uid` is that user's and covers only their
// problems; one without is the admins' and covers everyone's. 
// The daemon writes it, on requests over D-Bus, and reads it again on
// SIGHUP, for edits by hand.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ignores {
    pub schema: u32,
    #[serde(default)]
    pub ignores: Vec<IgnoreEntry>,
}

// `{"package": "firefox", "uid": 1000}`, `{"fingerprint": "fp_v1:…"}`, …
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IgnoreEntry {
    #[serde(flatten)]
    pub what: Ignore,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ignore {
    Fingerprint(String),
    Package(String),
    Unit(String),
}

impl Ignores {
    #[must_use]
    pub fn covers(&self, problem: &Problem) -> bool {
        let owner = match problem.owner {
            Owner::User { uid } => Some(uid),
            Owner::System => None,
        };
        let package = match &problem.subject {
            Subject::Exe {
                package: Some(package),
                ..
            } => Some(package.name.as_str()),
            _ => None,
        };
        let unit = match (&problem.subject, &problem.details) {
            (Subject::Unit { name, .. }, _) => Some(name.as_str()),
            (_, Details::Coredump(crash)) => crash.unit.as_deref(),
            _ => None,
        };
        self.ignores
            .iter()
            .filter(|entry| entry.uid.is_none() || entry.uid == owner)
            .any(|entry| match &entry.what {
                Ignore::Fingerprint(fingerprint) => *fingerprint == problem.fingerprint,
                Ignore::Package(name) => package == Some(name.as_str()),
                Ignore::Unit(name) => unit == Some(name.as_str()),
            })
    }

    // The entries `caller` sees: their own and the admins'; admins see all.
    #[must_use]
    pub fn visible_to(&self, caller: Caller) -> Vec<IgnoreEntry> {
        self.ignores
            .iter()
            .filter(|entry| caller.admin || entry.uid.is_none() || entry.uid == Some(caller.uid))
            .cloned()
            .collect()
    }

    // Adds `entry` for `caller`. Returns whether it was new.
    pub fn add(&mut self, caller: Caller, entry: IgnoreEntry) -> Result<bool, Denied> {
        caller.may_manage(&entry)?;
        if self.ignores.contains(&entry) {
            return Ok(false);
        }
        self.ignores.push(entry);
        Ok(true)
    }

    // Removes `entry` for `caller`. Returns whether it was there.
    pub fn remove(&mut self, caller: Caller, entry: &IgnoreEntry) -> Result<bool, Denied> {
        caller.may_manage(entry)?;
        let before = self.ignores.len();
        self.ignores.retain(|kept| kept != entry);
        Ok(self.ignores.len() != before)
    }
}

// Who asks, over D-Bus (ADR 0003): a user, and whether they are an admin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caller {
    pub uid: u32,
    pub admin: bool,
}

// A request the caller may not make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Denied(pub String);

impl std::fmt::Display for Denied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Denied {}

impl Caller {
    // An admin is root or a member of `wheel` (ADR 0003), from the contents
    // of /etc/passwd and /etc/group.
    #[must_use]
    pub fn from_accounts(uid: u32, passwd: &str, group: &str) -> Self {
        let name = passwd.lines().find_map(|line| {
            let mut fields = line.split(':');
            let name = fields.next()?;
            (fields.nth(1)?.parse::<u32>().ok()? == uid).then_some(name)
        });
        let wheel = group.lines().find_map(|line| {
            let mut fields = line.split(':');
            (fields.next()? == "wheel").then(|| fields.nth(2).unwrap_or_default())
        });
        let in_wheel = match (name, wheel) {
            (Some(name), Some(members)) => members.split(',').any(|member| member == name),
            _ => false,
        };
        Self {
            uid,
            admin: uid == 0 || in_wheel,
        }
    }

    // Whether this caller sees `problem`: their own, and system problems if
    // they are an admin (ADR 0003).
    #[must_use]
    pub const fn may_see(self, problem: &Problem) -> bool {
        match problem.owner {
            Owner::User { uid } => uid == self.uid,
            Owner::System => self.admin,
        }
    }

    fn may_manage(self, entry: &IgnoreEntry) -> Result<(), Denied> {
        match entry.uid {
            Some(uid) if uid == self.uid || self.admin => Ok(()),
            None if self.admin => Ok(()),
            Some(_) => Err(Denied(
                "only that user or an admin may change their ignores".to_owned(),
            )),
            None => Err(Denied(
                "only an admin may change ignores for everyone".to_owned(),
            )),
        }
    }
}

// Retention limits become configuration keys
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
