// Everything a detector may read or keep (ADR 0011 §2): the clock, journal
// queries, filesystem roots, its config and its own state. Nothing else, so
// every detector runs the same against a fake context in tests.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use anyhow::{Context as _, Result};
use relago_journal::Entry;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use crate::{MatchGroup, WindowId};

pub trait Clock: Send {
    /// Wall-clock time, for event timestamps.
    fn now(&self) -> SystemTime;
    /// Monotonic time, for timeouts.
    fn instant(&self) -> Instant;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }

    fn instant(&self) -> Instant {
        Instant::now()
    }
}

/// Reads the journal on a detector's behalf, e.g. the previous boot's for
/// PWR-1.
pub trait JournalQuery: Send {
    /// Entries matching any of the groups, oldest first. A group with a
    /// `_BOOT_ID` match limits it to one boot.
    fn query(&mut self, groups: &[MatchGroup]) -> Result<Vec<Entry>>;
}

/// Where the detector finds the system's files; under a temporary directory in
/// tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roots {
    pub sys: PathBuf,
    pub proc: PathBuf,
    pub run: PathBuf,
    pub nix_var: PathBuf,
}

impl Roots {
    /// `sys`, `proc`, `run` and `nix/var` under `dir`.
    #[must_use]
    pub fn under(dir: &Path) -> Self {
        Self {
            sys: dir.join("sys"),
            proc: dir.join("proc"),
            run: dir.join("run"),
            nix_var: dir.join("nix/var"),
        }
    }
}

impl Default for Roots {
    fn default() -> Self {
        Self::under(Path::new("/"))
    }
}

pub struct Ctx {
    clock: Box<dyn Clock>,
    journal: Box<dyn JournalQuery>,
    roots: Roots,
    boot_id: String,
    config: Value,
    state: Value,
    open_windows: HashSet<WindowId>,
}

impl Ctx {
    #[must_use]
    pub fn new(
        clock: Box<dyn Clock>,
        journal: Box<dyn JournalQuery>,
        roots: Roots,
        boot_id: String,
    ) -> Self {
        Self {
            clock,
            journal,
            roots,
            boot_id,
            config: Value::Null,
            state: Value::Null,
            open_windows: HashSet::new(),
        }
    }

    #[must_use]
    pub fn with_roots(mut self, roots: Roots) -> Self {
        self.roots = roots;
        self
    }

    /// The detector's section of `config.toml` (RFC 0002 §3.8).
    #[must_use]
    pub fn with_config(mut self, config: Value) -> Self {
        self.config = config;
        self
    }

    #[must_use]
    pub fn now(&self) -> SystemTime {
        self.clock.now()
    }

    #[must_use]
    pub fn instant(&self) -> Instant {
        self.clock.instant()
    }

    /// The current boot's `_BOOT_ID`.
    #[must_use]
    pub fn boot_id(&self) -> &str {
        &self.boot_id
    }

    #[must_use]
    pub const fn roots(&self) -> &Roots {
        &self.roots
    }

    /// Whether a suppression window (RFC 0002 §3.5) is open now.
    #[must_use]
    pub fn is_open(&self, window: WindowId) -> bool {
        self.open_windows.contains(&window)
    }

    /// Opens or closes a window. Called by the daemon, not by detectors.
    pub fn set_window(&mut self, window: WindowId, open: bool) {
        if open {
            self.open_windows.insert(window);
        } else {
            self.open_windows.remove(&window);
        }
    }

    pub fn journal(&mut self, groups: &[MatchGroup]) -> Result<Vec<Entry>> {
        self.journal.query(groups)
    }

    /// The detector's config, or its default when none is set.
    pub fn config<T: DeserializeOwned + Default>(&self) -> Result<T> {
        from_value_or_default(&self.config).context("invalid detector config")
    }

    /// The detector's own state, or its default before the first save.
    pub fn state<T: DeserializeOwned + Default>(&self) -> Result<T> {
        from_value_or_default(&self.state).context("invalid detector state")
    }

    /// Replaces the detector's state. The daemon persists it after the call.
    pub fn set_state<T: Serialize>(&mut self, state: &T) -> Result<()> {
        self.state = serde_json::to_value(state).context("detector state does not serialise")?;
        Ok(())
    }

    /// The state as the daemon persists it.
    #[must_use]
    pub const fn saved_state(&self) -> &Value {
        &self.state
    }

    /// Restores state persisted by an earlier run.
    pub fn restore_state(&mut self, state: Value) {
        self.state = state;
    }
}

fn from_value_or_default<T: DeserializeOwned + Default>(value: &Value) -> serde_json::Result<T> {
    if value.is_null() {
        Ok(T::default())
    } else {
        T::deserialize(value)
    }
}

/// Queries against the systemd journal.
#[cfg(feature = "live")]
pub struct LiveJournal;

#[cfg(feature = "live")]
impl JournalQuery for LiveJournal {
    fn query(&mut self, groups: &[MatchGroup]) -> Result<Vec<Entry>> {
        use relago_journal::live::{Journal, Seek};

        let mut journal = Journal::open()?;
        for (index, group) in groups.iter().enumerate() {
            if index > 0 {
                journal.or()?;
            }
            for m in &group.0 {
                journal.add_match(&m.field, &m.value)?;
            }
        }
        journal.seek(Seek::Head)?;
        journal.entries().collect()
    }
}
