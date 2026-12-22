// The Phase 1 runner and its read loop over recorded journals:
// same detection the daemon does, without the systemd journal.

mod common;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant, UNIX_EPOCH};

use anyhow::{Context, Result};
use relago_collect::bench::{FakeClock, FakeJournal, BENCH_BOOT_ID};
use relago_collect::detectors::{Make, ALL};
use relago_collect::runner::{follow, Runner, Source, Ticks};
use relago_collect::summary::{legacy_modal, summary};
use relago_collect::{Ctx, Descriptor, Detector, DetectorInput, DetectorOutput, RawEvent, Roots};
use relago_journal::{export, Entry};
use relago_proto::{DetectorId, ProblemKind};

// A recording as a `Source`; the clock follows its entries, and after the
// last one `common::SETTLE` passes.
struct Recording {
    entries: std::vec::IntoIter<Entry>,
    clock: FakeClock,
}

impl Source for Recording {
    fn next(&mut self) -> Result<Option<Entry>> {
        let entry = self.entries.next();
        if let Some(entry) = &entry {
            self.clock.advance_to(
                UNIX_EPOCH
                    .checked_add(Duration::from_micros(entry.realtime_usec))
                    .unwrap_or(UNIX_EPOCH),
            );
        }
        Ok(entry)
    }

    fn wait(&mut self, _timeout: Duration) -> Result<bool> {
        self.clock.advance(common::SETTLE);
        Ok(false)
    }
}

fn run(makes: &[Make], entries: Vec<Entry>) -> Result<(Runner, Vec<RawEvent>)> {
    let clock = FakeClock::new(UNIX_EPOCH);
    let mut runner = Runner::new(makes, || {
        Ctx::new(
            Box::new(clock.clone()),
            Box::new(FakeJournal(entries.clone())),
            Roots::under(Path::new("/nonexistent")),
            BENCH_BOOT_ID.to_owned(),
        )
    });
    let mut source = Recording {
        entries: entries.into_iter(),
        clock,
    };
    let mut events = Vec::new();
    follow(&mut source, &mut runner, Ticks::WhenIdle, |event| {
        events.push(event);
    })?;
    Ok((runner, events))
}

fn recording(path: &Path) -> Result<Vec<Entry>> {
    export::entries(&fs::read(path)?).with_context(|| path.display().to_string())
}

// Every detector together gives, per detector, exactly what that
// detector's scenarios expect: running them side by side changes nothing.
#[test]
fn runner_matches_every_scenario() -> Result<()> {
    let failures: Vec<String> = common::scenarios()?
        .iter()
        .filter(|scenario| scenario.expected().exists())
        .filter(|scenario| {
            ALL.iter()
                .any(|make| make().descriptor().id.as_str() == scenario.detector)
        })
        .filter_map(|scenario| {
            let check = || -> Result<()> {
                let expected: Vec<DetectorOutput> =
                    serde_json::from_slice(&fs::read(scenario.expected())?)?;
                let (_, events) = run(ALL, recording(&scenario.input())?)?;
                let own: Vec<DetectorOutput> = events
                    .into_iter()
                    .filter(|event| event.detector.as_str() == scenario.detector)
                    .map(|event| DetectorOutput::Emit(Box::new(event)))
                    .collect();
                anyhow::ensure!(
                    own == expected,
                    "runner differs from {}",
                    scenario.expected().display()
                );
                Ok(())
            };
            check().err().map(|e| format!("{scenario}: {e:#}"))
        })
        .collect();
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    Ok(())
}

#[test]
fn a_crash_loop_is_five_crashes_and_one_failure() -> Result<()> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/segfault-restart/input.export");
    let (_, events) = run(ALL, recording(&path)?)?;
    let lines: Vec<String> = events.iter().map(summary).collect();
    let crashes = lines
        .iter()
        .filter(|line| line.starts_with("CRASH-1 high system coredump"))
        .count();
    let failures: Vec<_> = lines
        .iter()
        .filter(|line| line.starts_with("SVC-1"))
        .collect();
    assert_eq!(crashes, 5, "{lines:#?}");
    assert_eq!(
        failures,
        ["SVC-1 high system unit_failure xinux-case-segfault-restart.service: start-limit-hit, dumped 11, 5 restarts, not recovered"]
    );
    Ok(())
}

fn entry(cursor: &str, usec: u64, fields: &[(&str, &str)]) -> Entry {
    Entry {
        cursor: cursor.to_owned(),
        realtime_usec: usec,
        fields: fields
            .iter()
            .chain(&[("_BOOT_ID", BENCH_BOOT_ID)])
            .map(|(name, value)| ((*name).to_owned(), value.as_bytes().to_vec()))
            .collect(),
    }
}

fn abort(cursor: &str, usec: u64) -> Entry {
    entry(
        cursor,
        usec,
        &[
            ("MESSAGE_ID", "fc2e22bc6ee647b6b90729ab34a250b1"),
            (
                "COREDUMP_EXE",
                "/nix/store/v92177w5zmmjp45kb3siqmvxb04nicwx-hello-2.12/bin/hello",
            ),
            ("COREDUMP_PID", cursor),
            ("COREDUMP_SIGNAL", "6"),
        ],
    )
}

#[test]
fn aborts_after_shutdown_starts_are_dropped() -> Result<()> {
    let shutdown = entry(
        "s",
        2,
        &[("MESSAGE_ID", "98268866d1d54a499c4e98921d93bc40")],
    );
    let (_, events) = run(ALL, vec![abort("1", 1), shutdown, abort("3", 3)])?;
    let keys: Vec<_> = events
        .iter()
        .map(|event| event.dedup_key.as_str())
        .collect();
    assert_eq!(keys, [format!("{BENCH_BOOT_ID}:1:1")]);
    Ok(())
}

struct Panics(Descriptor);

impl Detector for Panics {
    fn descriptor(&self) -> &Descriptor {
        &self.0
    }

    #[allow(clippy::panic)]
    fn on_input(&mut self, _input: DetectorInput<'_>, _ctx: &mut Ctx) -> Vec<DetectorOutput> {
        panic!("a detector bug")
    }

    fn on_tick(&mut self, _now: Instant, _ctx: &mut Ctx) -> Vec<DetectorOutput> {
        Vec::new()
    }
}

fn panics() -> Box<dyn Detector> {
    let mut descriptor = Descriptor::new(
        DetectorId::from_static("TEST-1"),
        vec![ProblemKind::Coredump],
    );
    descriptor.journal =
        vec![relago_collect::Match::new("MESSAGE_ID", "fc2e22bc6ee647b6b90729ab34a250b1").into()];
    Box::new(Panics(descriptor))
}

#[test]
fn a_panicking_detector_is_disabled_and_the_others_go_on() -> Result<()> {
    let crash1 = ALL
        .iter()
        .copied()
        .find(|make| make().descriptor().id.as_str() == "CRASH-1")
        .context("no CRASH-1")?;
    let makes: &[Make] = &[panics, crash1];
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let result = run(makes, vec![abort("1", 1), abort("2", 2)]);
    std::panic::set_hook(previous);
    let (runner, events) = result?;
    assert_eq!(runner.disabled(), ["TEST-1"]);
    assert_eq!(events.len(), 2);
    Ok(())
}

#[test]
fn events_become_the_old_signal() -> Result<()> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/segfault-debug/input.export");
    let (_, events) = run(ALL, recording(&path)?)?;
    let [event] = events.as_slice() else {
        anyhow::bail!("expected one event, got {}", events.len());
    };
    let modal = legacy_modal(event);
    assert_eq!(modal.unit, "xinux-case-segfault-debug.service");
    assert!(modal
        .exe
        .ends_with("-xinux-case-segfault-debug-0.1.0/bin/main"));
    assert_eq!(modal.message, "Process crashed with a coredump (SIGSEGV).");
    Ok(())
}
