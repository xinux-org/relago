// Runs every detector over a stream of journal entries

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use relago_journal::Entry;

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
        self.each(|detector, ctx| {
            if detector.descriptor().wants(entry) {
                detector.on_input(DetectorInput::Entry(entry), ctx)
            } else {
                Vec::new()
            }
        })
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
    // When idle, and every `TICK` while busy: following new entries.
    Live,
    // Only when idle: replaying old entries, whose timeouts must not fire
    // against the real clock before the replay reaches them.
    WhenIdle,
}

pub fn follow(
    source: &mut impl Source,
    runner: &mut Runner,
    ticks: Ticks,
    mut emit: impl FnMut(RawEvent),
) -> Result<()> {
    let mut last_tick = Instant::now();
    loop {
        let events = match source.next().context("could not read the journal")? {
            Some(entry) if ticks == Ticks::Live && last_tick.elapsed() >= TICK => {
                last_tick = Instant::now();
                let mut events = runner.tick();
                events.extend(runner.entry(&entry));
                events
            }
            Some(entry) => runner.entry(&entry),
            None => {
                let more = source
                    .wait(TICK)
                    .context("could not wait for the journal")?;
                last_tick = Instant::now();
                let events = runner.tick();
                print!("RAW_EVENT: {:?}", events);
                if !more {
                    events.into_iter().for_each(&mut emit);
                    return Ok(());
                }
                events
            }
        };
        events.into_iter().for_each(&mut emit);
    }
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
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Start {
        // New entries only.
        Tail,
        // The current boot from its first entry, then new entries.
        Boot,
    }

    pub struct LiveSource {
        journal: Journal,
        // With `Start::Boot`, entries of other boots are skipped.
        boot_id: Option<String>,
    }

    impl LiveSource {
        pub fn open(runner: &Runner, start: Start, boot_id: &str) -> Result<Self> {
            let mut journal = Journal::open()?;
            for (index, group) in runner.match_groups().iter().enumerate() {
                if index > 0 {
                    journal.or()?;
                }
                for m in &group.0 {
                    journal.add_match(&m.field, &m.value)?;
                }
            }
            match start {
                Start::Tail => {
                    journal.seek(Seek::Tail)?;
                    journal.previous_entry()?;
                }
                Start::Boot => journal.seek(Seek::Head)?,
            }
            Ok(Self {
                journal,
                boot_id: (start == Start::Boot).then(|| boot_id.to_owned()),
            })
        }
    }

    impl Source for LiveSource {
        fn next(&mut self) -> Result<Option<Entry>> {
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
