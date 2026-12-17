use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result};
use relago_journal::{export, Entry};
use serde_json::Value;

use crate::{
    Clock, Ctx, Detector, DetectorInput, DetectorOutput, JournalQuery, MatchGroup, Roots,
    ScheduleId, WindowChange, WindowId,
};

// The boot every bench runs in.
pub const BENCH_BOOT_ID: &str = "20000000000000000000000000000001";

// A clock that only moves when told to. Clones share the time.
#[derive(Clone)]
pub struct FakeClock {
    start: SystemTime,
    base: Instant,
    elapsed_usec: Arc<AtomicU64>,
}

impl FakeClock {
    #[must_use]
    pub fn new(start: SystemTime) -> Self {
        Self {
            start,
            base: Instant::now(),
            elapsed_usec: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn advance(&self, by: Duration) {
        let by = u64::try_from(by.as_micros()).unwrap_or(u64::MAX);
        let elapsed = self.elapsed_usec.load(Ordering::Relaxed);
        self.elapsed_usec
            .store(elapsed.saturating_add(by), Ordering::Relaxed);
    }

    // Moves to `time`, if that is later; time never goes back.
    pub fn advance_to(&self, time: SystemTime) {
        if let Ok(by) = time.duration_since(self.now()) {
            self.advance(by);
        }
    }

    fn elapsed(&self) -> Duration {
        Duration::from_micros(self.elapsed_usec.load(Ordering::Relaxed))
    }
}

impl Clock for FakeClock {
    fn now(&self) -> SystemTime {
        self.start.checked_add(self.elapsed()).unwrap_or(self.start)
    }

    fn instant(&self) -> Instant {
        self.base.checked_add(self.elapsed()).unwrap_or(self.base)
    }
}

// A journal of fixed entries.
#[derive(Clone, Default)]
pub struct FakeJournal(pub Vec<Entry>);

impl JournalQuery for FakeJournal {
    fn query(&mut self, groups: &[MatchGroup]) -> Result<Vec<Entry>> {
        Ok(self
            .0
            .iter()
            .filter(|entry| groups.iter().any(|group| group.matches(entry)))
            .cloned()
            .collect())
    }
}

pub struct DetectorBench<D> {
    detector: D,
    ctx: Ctx,
    clock: FakeClock,
    entries: Vec<Entry>,
    outputs: Vec<DetectorOutput>,
}

impl<D: Detector> DetectorBench<D> {
    #[must_use]
    pub fn new(detector: D) -> Self {
        Self::with_entries(detector, Vec::new())
    }

    pub fn from_export(detector: D, path: &Path) -> Result<Self> {
        let input =
            std::fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
        let entries = export::entries(&input)
            .with_context(|| format!("{} is not a journal export", path.display()))?;
        Ok(Self::with_entries(detector, entries))
    }

    fn with_entries(detector: D, entries: Vec<Entry>) -> Self {
        let clock = FakeClock::new(UNIX_EPOCH);
        let ctx = Ctx::new(
            Box::new(clock.clone()),
            Box::new(FakeJournal(entries.clone())),
            Roots::under(Path::new("/nonexistent")),
            BENCH_BOOT_ID.to_owned(),
        );
        Self {
            detector,
            ctx,
            clock,
            entries,
            outputs: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_roots(self, dir: &Path) -> Self {
        Self {
            ctx: self.ctx.with_roots(Roots::under(dir)),
            ..self
        }
    }

    #[must_use]
    pub fn with_config(self, config: Value) -> Self {
        Self {
            ctx: self.ctx.with_config(config),
            ..self
        }
    }

    pub fn feed_journal(&mut self) -> &mut Self {
        self.feed(None)
    }

    // Like `feed_journal`, but restarts the detector after every entry, as
    // a daemon might. A detector whose outputs change is not restart-safe.
    pub fn feed_journal_restarting(&mut self, fresh: impl Fn() -> D) -> &mut Self {
        self.feed(Some(&fresh))
    }

    fn feed(&mut self, fresh: Option<&dyn Fn() -> D>) -> &mut Self {
        for entry in &self.wanted() {
            self.entry(entry);
            if let Some(fresh) = fresh {
                self.restart(fresh());
            }
        }
        self
    }

    // The loaded entries the detector subscribed to, in journal order.
    #[must_use]
    pub fn wanted(&self) -> Vec<Entry> {
        self.entries
            .iter()
            .filter(|entry| self.detector.descriptor().wants(entry))
            .cloned()
            .collect()
    }

    pub fn entry(&mut self, entry: &Entry) -> &mut Self {
        self.clock.advance_to(
            UNIX_EPOCH
                .checked_add(Duration::from_micros(entry.realtime_usec))
                .unwrap_or(UNIX_EPOCH),
        );
        self.tick();
        self.input(DetectorInput::Entry(entry))
    }

    pub fn input(&mut self, input: DetectorInput<'_>) -> &mut Self {
        let outputs = self.detector.on_input(input, &mut self.ctx);
        self.outputs.extend(outputs);
        self
    }

    pub fn window(&mut self, window: WindowId, open: bool) -> &mut Self {
        self.ctx.set_window(window, open);
        if self.detector.descriptor().windows.contains(&window) {
            self.input(DetectorInput::Window(WindowChange { window, open }));
        }
        self
    }

    pub fn fire(&mut self, schedule: ScheduleId) -> &mut Self {
        self.input(DetectorInput::Schedule(schedule))
    }

    pub fn advance(&mut self, by: Duration) -> &mut Self {
        self.clock.advance(by);
        self.tick()
    }

    fn tick(&mut self) -> &mut Self {
        let outputs = self.detector.on_tick(self.clock.instant(), &mut self.ctx);
        self.outputs.extend(outputs);
        self
    }

    pub fn restart(&mut self, detector: D) -> &mut Self {
        self.detector = detector;
        self
    }

    #[must_use]
    pub fn outputs(&self) -> &[DetectorOutput] {
        &self.outputs
    }

    #[must_use]
    pub const fn ctx(&self) -> &Ctx {
        &self.ctx
    }
}
