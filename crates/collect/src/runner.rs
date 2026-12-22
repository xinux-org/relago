// Runs every detector over a stream of journal entries

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context as _, Result};
use relago_journal::Entry;
use serde_json::Value;

use crate::detectors::Make;
use crate::fields::Fields;
use crate::ids::{MessageId, SD_MESSAGE_SHUTDOWN};
use crate::{
    Ctx, Detector, DetectorInput, DetectorOutput, Match, MatchGroup, RawEvent, WindowChange,
    WindowId,
};

// How often detectors get a tick while the journal is busy.
pub const TICK: Duration = Duration::from_secs(1);

struct Slot {
    detector: Box<dyn Detector>,
    ctx: Ctx,
    // Set when the detector panicked
    disabled: bool,
}

pub struct Runner {
    slots: Vec<Slot>,
    // The last entry every detector has finished.
    cursor: Option<String>,
}

// Where the runner is: the last entry finished, and every detector's state
// after it, taken together so they always agree. The daemon saves it after
// the problems of the events before it, and resumes from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    pub cursor: String,
    pub detectors: Vec<SavedState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedState {
    pub id: String,
    // The detector's `state_version`.
    pub schema: u32,
    pub state: Value,
}

impl Runner {
    // Every detector in `makes`, each with its own context from `ctx`.
    pub fn new(makes: &[Make], mut ctx: impl FnMut() -> Ctx) -> Self {
        Self {
            slots: makes
                .iter()
                .map(|make| Slot {
                    detector: make(),
                    ctx: ctx(),
                    disabled: false,
                })
                .collect(),
            cursor: None,
        }
    }

    #[must_use]
    pub fn match_groups(&self) -> Vec<MatchGroup> {
        self.slots
            .iter()
            .flat_map(|slot| slot.detector.descriptor().journal.clone())
            .chain([Match::message_id(SD_MESSAGE_SHUTDOWN).into()])
            .collect()
    }

    pub fn entry(&mut self, entry: &Entry) -> Vec<RawEvent> {
        if entry.optional::<MessageId>("MESSAGE_ID").ok().flatten() == Some(SD_MESSAGE_SHUTDOWN) {
            self.window(WindowId::SHUTDOWN, true);
        }
        let events = self.each(|detector, ctx| {
            if detector.descriptor().wants(entry) {
                detector.on_input(DetectorInput::Entry(entry), ctx)
            } else {
                Vec::new()
            }
        });
        self.cursor = Some(entry.cursor.clone());
        events
    }

    // The checkpoint after the last entry, if there was one.
    #[must_use]
    pub fn checkpoint(&self) -> Option<Checkpoint> {
        let cursor = self.cursor.clone()?;
        let detectors = self
            .slots
            .iter()
            .filter(|slot| !slot.ctx.saved_state().is_null())
            .map(|slot| SavedState {
                id: slot.detector.descriptor().id.to_string(),
                schema: slot.detector.descriptor().state_version,
                state: slot.ctx.saved_state().clone(),
            })
            .collect();
        Some(Checkpoint { cursor, detectors })
    }

    // Each detector's ID and `state_version`, to check saved states against.
    #[must_use]
    pub fn state_versions(&self) -> Vec<(String, u32)> {
        self.slots
            .iter()
            .map(|slot| {
                let descriptor = slot.detector.descriptor();
                (descriptor.id.to_string(), descriptor.state_version)
            })
            .collect()
    }

    // Gives detector `id` the state saved by an earlier run. Returns whether
    // there is such a detector.
    pub fn restore(&mut self, id: &str, state: Value) -> bool {
        let Some(slot) = self
            .slots
            .iter_mut()
            .find(|slot| slot.detector.descriptor().id.as_str() == id)
        else {
            return false;
        };
        slot.ctx.restore_state(state);
        true
    }

    // Lets every detector handle its timeouts.
    pub fn tick(&mut self) -> Vec<RawEvent> {
        self.each(|detector, ctx| {
            let now = ctx.instant();
            detector.on_tick(now, ctx)
        })
    }

    // The detectors that panicked and were disabled.
    #[must_use]
    pub fn disabled(&self) -> Vec<String> {
        self.slots
            .iter()
            .filter(|slot| slot.disabled)
            .map(|slot| slot.detector.descriptor().id.to_string())
            .collect()
    }

    // The IDs of the detectors run.
    #[must_use]
    pub fn ids(&self) -> Vec<String> {
        self.slots
            .iter()
            .map(|slot| slot.detector.descriptor().id.to_string())
            .collect()
    }

    fn window(&mut self, window: WindowId, open: bool) {
        self.slots
            .iter_mut()
            .for_each(|slot| slot.ctx.set_window(window, open));
        self.each(|detector, ctx| {
            if detector.descriptor().windows.contains(&window) {
                detector.on_input(DetectorInput::Window(WindowChange { window, open }), ctx)
            } else {
                Vec::new()
            }
        });
    }

    fn each(
        &mut self,
        mut f: impl FnMut(&mut dyn Detector, &mut Ctx) -> Vec<DetectorOutput>,
    ) -> Vec<RawEvent> {
        self.slots
            .iter_mut()
            .filter(|slot| !slot.disabled)
            .flat_map(|slot| {
                let outputs = catch_unwind(AssertUnwindSafe(|| {
                    f(slot.detector.as_mut(), &mut slot.ctx)
                }));
                outputs.unwrap_or_else(|_| {
                    slot.disabled = true;
                    Vec::new()
                })
            })
            .filter_map(|output| match output {
                DetectorOutput::Emit(event) => Some(*event),
                _ => None,
            })
            .collect()
    }
}

pub trait Source {
    fn next(&mut self) -> Result<Option<Entry>>;

    fn wait(&mut self, timeout: Duration) -> Result<bool>;
}

// How `follow` ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ticks {
    // When idle, and every `TICK` while busy with fresh entries: following
    // the journal. While catching up on old entries (after a restart), busy
    // ticks would fire timeouts against the real clock before the entries
    // that settle them, such as SVC-1's recovery.
    Live,
    // Only when idle: replaying a recording or a whole boot.
    WhenIdle,
}

// An entry is fresh if written this recently.
const FRESH: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Followed {
    Event(Box<RawEvent>),
    Checkpoint(Checkpoint),
}

pub fn follow(
    source: &mut impl Source,
    runner: &mut Runner,
    ticks: Ticks,
    mut emit: impl FnMut(Followed),
) -> Result<()> {
    let mut last_tick = Instant::now();
    let mut last_checkpoint = Instant::now();
    let mut saved: Option<Checkpoint> = None;
    let mut checkpoint = |runner: &Runner, emit: &mut dyn FnMut(Followed)| {
        let current = runner.checkpoint();
        if current.is_some() && current != saved {
            saved.clone_from(&current);
            current
                .map(Followed::Checkpoint)
                .into_iter()
                .for_each(&mut *emit);
        }
    };
    loop {
        let Some(entry) = source.next().context("could not read the journal")? else {
            let more = source
                .wait(TICK)
                .context("could not wait for the journal")?;
            last_tick = Instant::now();
            hand_on(runner.tick(), &mut emit);
            last_checkpoint = Instant::now();
            checkpoint(runner, &mut emit);
            if !more {
                return Ok(());
            }
            continue;
        };
        if ticks == Ticks::Live && last_tick.elapsed() >= TICK && is_fresh(&entry) {
            last_tick = Instant::now();
            hand_on(runner.tick(), &mut emit);
        }
        hand_on(runner.entry(&entry), &mut emit);
        if last_checkpoint.elapsed() >= TICK {
            last_checkpoint = Instant::now();
            checkpoint(runner, &mut emit);
        }
    }
}

fn hand_on(events: Vec<RawEvent>, emit: &mut impl FnMut(Followed)) {
    events
        .into_iter()
        .map(|event| Followed::Event(Box::new(event)))
        .for_each(emit);
}

fn is_fresh(entry: &Entry) -> bool {
    let now = crate::event_usec(SystemTime::now());
    let fresh = u64::try_from(FRESH.as_micros()).unwrap_or(u64::MAX);
    entry.realtime_usec.saturating_add(fresh) >= now
}

// The current boot's ID, as the journal writes it (32 hex digits).
pub fn current_boot_id() -> Result<String> {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .context("could not read the boot ID")?;
    Ok(id.trim().replace('-', ""))
}

// The systemd journal as a `Source`.
#[cfg(feature = "live")]
pub mod live {
    use std::time::Duration;

    use anyhow::Result;
    use relago_journal::live::{Journal, Seek};
    use relago_journal::Entry;

    use super::{Runner, Source};
    use crate::{Ctx, LiveJournal, Roots, SystemClock};

    // Where to start reading.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Start {
        // New entries only.
        Tail,
        // The current boot from its first entry, then new entries.
        Boot,
        // After the entry at this cursor: where an earlier run stopped (P2-5).
        Cursor(String),
    }

    pub struct LiveSource {
        journal: Journal,
        // With `Start::Boot`, entries of other boots are skipped.
        boot_id: Option<String>,
        // The first entry after a cursor, read while skipping the cursor's own.
        first: Option<Entry>,
    }

    impl LiveSource {
        pub fn open(runner: &Runner, start: &Start, boot_id: &str) -> Result<Self> {
            let mut journal = Journal::open()?;
            for (index, group) in runner.match_groups().iter().enumerate() {
                if index > 0 {
                    journal.or()?;
                }
                for m in &group.0 {
                    journal.add_match(&m.field, &m.value)?;
                }
            }
            let mut first = None;
            match start {
                Start::Tail => {
                    journal.seek(Seek::Tail)?;
                    journal.previous_entry()?;
                }
                Start::Boot => journal.seek(Seek::Head)?,
                Start::Cursor(cursor) => {
                    journal.seek(Seek::Cursor(cursor.clone()))?;
                    first = journal
                        .next_entry()?
                        .filter(|entry| entry.cursor != *cursor);
                }
            }
            Ok(Self {
                journal,
                boot_id: (*start == Start::Boot).then(|| boot_id.to_owned()),
                first,
            })
        }
    }

    impl Source for LiveSource {
        fn next(&mut self) -> Result<Option<Entry>> {
            if let Some(entry) = self.first.take() {
                return Ok(Some(entry));
            }
            loop {
                let Some(entry) = self.journal.next_entry()? else {
                    return Ok(None);
                };
                let other_boot = self
                    .boot_id
                    .as_deref()
                    .is_some_and(|boot| entry.get_str("_BOOT_ID") != Some(boot));
                if !other_boot {
                    return Ok(Some(entry));
                }
            }
        }

        fn wait(&mut self, timeout: Duration) -> Result<bool> {
            self.journal.wait(Some(timeout))?;
            Ok(true)
        }
    }

    #[must_use]
    pub fn runner(boot_id: &str) -> Runner {
        Runner::new(crate::detectors::ALL, || {
            Ctx::new(
                Box::new(SystemClock),
                Box::new(LiveJournal),
                Roots::default(),
                boot_id.to_owned(),
            )
        })
    }
}
