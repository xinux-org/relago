// A trivial detector exercised through `DetectorBench` journal input from
// recorded fixtures, schedules, ticks, and state kept across a restart.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use relago_collect::bench::DetectorBench;
use relago_collect::ids::SD_MESSAGE_COREDUMP;
use relago_collect::{
    Ctx, Descriptor, Detector, DetectorInput, DetectorOutput, Match, RawEvent, Schedule, ScheduleId,
};
use relago_proto::{Coredump, Details, DetectorId, Owner, ProblemKind, Severity, Signal, Subject};
use serde::{Deserialize, Serialize};

const HOURLY: ScheduleId = ScheduleId("hourly");

struct Counter {
    descriptor: Descriptor,
}

#[derive(Default, Serialize, Deserialize)]
struct Count {
    seen: u32,
    ticks: u32,
}

impl Counter {
    fn new() -> Result<Self> {
        let mut descriptor =
            Descriptor::new(DetectorId::new("TEST-1")?, vec![ProblemKind::Coredump]);
        descriptor.journal = vec![Match::message_id(SD_MESSAGE_COREDUMP).into()];
        descriptor.schedules = vec![(HOURLY, Schedule::Every(Duration::from_hours(1)))];
        Ok(Self { descriptor })
    }

    fn event(&self, ctx: &Ctx, dedup_key: String, evidence: Vec<String>) -> Box<RawEvent> {
        Box::new(RawEvent {
            detector: self.descriptor.id.clone(),
            kind: ProblemKind::Coredump,
            at: ctx.now(),
            boot_id: ctx.boot_id().to_owned(),
            owner: Owner::System,
            subject: Subject::Kernel,
            severity_hint: Severity::Low,
            dedup_key,
            details: Details::Coredump(Coredump {
                signal: Signal {
                    number: 11,
                    name: "SIGSEGV".to_owned(),
                },
                frames: Vec::new(),
                comm: None,
                unit: None,
                core_available: false,
            }),
            evidence,
        })
    }
}

impl Detector for Counter {
    fn descriptor(&self) -> &Descriptor {
        &self.descriptor
    }

    fn on_input(&mut self, input: DetectorInput<'_>, ctx: &mut Ctx) -> Vec<DetectorOutput> {
        match input {
            DetectorInput::Entry(entry) => {
                let Ok(mut count) = ctx.state::<Count>() else {
                    return Vec::new();
                };
                count.seen = count.seen.saturating_add(1);
                if ctx.set_state(&count).is_err() {
                    return Vec::new();
                }
                let key = format!("coredump-{}", count.seen);
                vec![DetectorOutput::Emit(self.event(
                    ctx,
                    key,
                    vec![entry.cursor.clone()],
                ))]
            }
            DetectorInput::Schedule(id) => {
                vec![DetectorOutput::Emit(self.event(
                    ctx,
                    format!("schedule-{}", id.0),
                    Vec::new(),
                ))]
            }
            DetectorInput::Event(_) | DetectorInput::Window(_) => Vec::new(),
        }
    }

    fn on_tick(&mut self, now: Instant, ctx: &mut Ctx) -> Vec<DetectorOutput> {
        // The bench passes the clock's own time.
        if now == ctx.instant() {
            if let Ok(mut count) = ctx.state::<Count>() {
                count.ticks = count.ticks.saturating_add(1);
                ctx.set_state(&count).ok();
            }
        }
        Vec::new()
    }
}

fn fixture(scenario: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/CRASH-1")
        .join(scenario)
        .join("input.export")
}

fn emitted(outputs: &[DetectorOutput]) -> Vec<&RawEvent> {
    outputs
        .iter()
        .filter_map(|output| match output {
            DetectorOutput::Emit(event) => Some(event.as_ref()),
            _ => None,
        })
        .collect()
}

#[test]
fn coredump_fixture_gives_one_event_with_its_cursor() -> Result<()> {
    let mut bench = DetectorBench::from_export(Counter::new()?, &fixture("segfault-debug"))?;
    bench.feed_journal();

    let events = emitted(bench.outputs());
    let [event] = events.as_slice() else {
        anyhow::bail!("expected one event, got {}", events.len());
    };
    assert_eq!(event.dedup_key, "coredump-1");
    assert_eq!(event.evidence.len(), 1);
    // The clock followed the journal: the event is not at the epoch.
    assert!(event.at > std::time::UNIX_EPOCH);
    Ok(())
}

#[test]
fn entries_outside_the_subscription_are_not_fed() -> Result<()> {
    let mut bench = DetectorBench::from_export(Counter::new()?, &fixture("py-zerodivision"))?;
    bench.feed_journal();
    assert_eq!(bench.outputs(), []);
    Ok(())
}

#[test]
fn state_survives_a_restart() -> Result<()> {
    let mut bench = DetectorBench::from_export(Counter::new()?, &fixture("segfault-debug"))?;
    bench.feed_journal();
    bench.restart(Counter::new()?).feed_journal();

    let keys: Vec<_> = emitted(bench.outputs())
        .iter()
        .map(|event| event.dedup_key.as_str())
        .collect();
    assert_eq!(keys, ["coredump-1", "coredump-2"]);
    let count: Count = bench.ctx().state().context("state")?;
    assert_eq!(count.seen, 2);
    Ok(())
}

#[test]
fn schedules_and_ticks_reach_the_detector() -> Result<()> {
    let mut bench = DetectorBench::new(Counter::new()?);
    let start = bench.ctx().now();
    bench.fire(HOURLY).advance(Duration::from_mins(1));

    let keys: Vec<_> = emitted(bench.outputs())
        .iter()
        .map(|event| event.dedup_key.as_str())
        .collect();
    assert_eq!(keys, ["schedule-hourly"]);
    let count: Count = bench.ctx().state()?;
    assert_eq!(count.ticks, 1);
    assert_eq!(
        bench.ctx().now().duration_since(start)?,
        Duration::from_mins(1)
    );
    Ok(())
}

#[test]
fn journal_entries_get_a_tick_first() -> Result<()> {
    let mut bench = DetectorBench::from_export(Counter::new()?, &fixture("segfault-debug"))?;
    bench.feed_journal();
    let count: Count = bench.ctx().state()?;
    assert_eq!((count.seen, count.ticks), (1, 1));
    Ok(())
}

#[test]
fn outputs_serialise_for_expected_json() -> Result<()> {
    let mut bench = DetectorBench::from_export(Counter::new()?, &fixture("segfault-debug"))?;
    bench.feed_journal();
    let json = serde_json::to_value(bench.outputs())?;
    let event = json.pointer("/0/emit").context("no emitted event")?;
    assert_eq!(event["detector"], "TEST-1");
    assert_eq!(event["kind"], "coredump");
    assert!(event["at"].is_u64());
    let back: Vec<DetectorOutput> = serde_json::from_value(json)?;
    assert_eq!(back, bench.outputs());
    Ok(())
}
