// The problem store against temporary directories,
// with events from the recorded fixtures.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use relago_collect::bench::DetectorBench;
use relago_collect::detectors::ALL;
use relago_collect::fingerprint::fingerprint;
use relago_collect::{event_usec, DetectorOutput, ProblemChange, RawEvent};
use relago_proto::{ProblemId, Severity};
use relago_store::{
    Caller, Ignore, IgnoreEntry, JsonStore, Limits, ProblemState, ProblemStore, Recorded, Restore,
};
use serde_json::json;

const DAY_USEC: u64 = 24 * 3600 * 1_000_000;

// Every detector's events for one recording, as the daemon gets them.
fn events(recording: &str) -> Result<Vec<RawEvent>> {
    let input = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../collect/tests/fixtures")
        .join(recording)
        .join("input.export");
    ALL.iter()
        .map(|make| {
            let mut bench = DetectorBench::from_export(make(), &input)?;
            bench.feed_journal().advance(Duration::from_secs(300));
            Ok(bench
                .outputs()
                .iter()
                .filter_map(|output| match output {
                    DetectorOutput::Emit(event) => Some((**event).clone()),
                    _ => None,
                })
                .collect::<Vec<_>>())
        })
        .collect::<Result<Vec<_>>>()
        .map(|events| events.into_iter().flatten().collect())
}

// The time of the latest event, so retention keeps everything.
fn now(events: &[RawEvent]) -> u64 {
    events
        .iter()
        .map(|event| event_usec(event.at))
        .max()
        .unwrap_or_default()
}

fn record_all(store: &mut JsonStore, events: &[RawEvent]) -> Vec<Recorded> {
    let secret = store.state().secret();
    events
        .iter()
        .map(|event| store.record(&fingerprint(event, &secret), event))
        .collect()
}

fn open(root: &Path, now: u64) -> Result<JsonStore> {
    JsonStore::open(root, Limits::default(), now).map(|(store, _)| store)
}

fn problem_dirs(root: &Path) -> Result<Vec<PathBuf>> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(root.join("problems"))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<_>>()?;
    dirs.retain(|dir| dir.file_name().is_some_and(|name| name != ".corrupt"));
    dirs.sort();
    Ok(dirs)
}

#[test]
fn a_crash_loop_is_two_problems() -> Result<()> {
    let root = tempfile::tempdir()?;
    let events = events("segfault-restart")?;
    let mut store = open(root.path(), now(&events))?;
    let recorded = record_all(&mut store, &events);

    // Five coredumps of one program: one problem, five occurrences; and the
    // unit's start-limit-hit.
    assert_eq!(recorded.iter().filter(|r| **r == Recorded::New).count(), 2);
    let counts: Vec<(String, u64)> = store
        .problems()
        .map(|problem| (problem.detector.to_string(), problem.count))
        .collect();
    assert!(counts.contains(&("CRASH-1".to_owned(), 5)), "{counts:?}");
    assert!(counts.contains(&("SVC-1".to_owned(), 1)), "{counts:?}");
    Ok(())
}

#[test]
fn round_trip() -> Result<()> {
    let root = tempfile::tempdir()?;
    let events: Vec<RawEvent> = ["segfault-restart", "mem-kernel-oom", "fail-then-recover"]
        .iter()
        .map(|recording| events(recording))
        .collect::<Result<Vec<_>>>()?
        .concat();
    let now = now(&events);
    let mut store = open(root.path(), now)?;
    record_all(&mut store, &events);
    store.state_mut().journal_cursor = Some("s=1;i=2".to_owned());
    store.flush()?;

    let reopened = open(root.path(), now)?;
    assert_eq!(
        reopened.problems().collect::<Vec<_>>(),
        store.problems().collect::<Vec<_>>()
    );
    assert_eq!(reopened.state(), store.state());
    assert_eq!(problem_dirs(root.path())?.len(), 4);
    Ok(())
}

#[test]
fn files_are_private() -> Result<()> {
    let root = tempfile::tempdir()?;
    let events = events("py-zerodivision")?;
    let mut store = open(root.path(), now(&events))?;
    record_all(&mut store, &events);
    store.flush()?;
    let [dir] = problem_dirs(root.path())?
        .try_into()
        .ok()
        .context("one problem")?;
    let mode = |path: &Path| fs::metadata(path).map(|meta| meta.permissions().mode() & 0o777);
    assert_eq!(mode(&dir)?, 0o700);
    assert_eq!(mode(&dir.join("problem.json"))?, 0o600);
    assert_eq!(mode(&root.path().join("state.json"))?, 0o600);
    assert_eq!(mode(&root.path().join("problems"))?, 0o700);
    Ok(())
}

#[test]
fn duplicates_add_nothing() -> Result<()> {
    let root = tempfile::tempdir()?;
    let events = events("segfault-debug")?;
    let mut store = open(root.path(), now(&events))?;
    assert_eq!(record_all(&mut store, &events), [Recorded::New]);
    // The same entries read again, as after a crash behind the cursor.
    assert_eq!(record_all(&mut store, &events), [Recorded::Duplicate]);
    assert_eq!(
        store.problems().map(|problem| problem.count).sum::<u64>(),
        1
    );
    Ok(())
}

#[test]
fn the_ring_buffer_keeps_the_last_twenty() -> Result<()> {
    let root = tempfile::tempdir()?;
    let event = events("py-zerodivision")?.pop().context("one event")?;
    let mut store = open(root.path(), event_usec(event.at))?;
    let secret = store.state().secret();
    let fp = fingerprint(&event, &secret);
    for n in 0..25_u64 {
        let occurrence = RawEvent {
            dedup_key: format!("occurrence {n}"),
            at: event.at + Duration::from_secs(n),
            ..event.clone()
        };
        store.record(&fp, &occurrence);
    }
    let problem = store.problem(&ProblemId(fp)).context("problem")?;
    assert_eq!(problem.count, 25);
    assert_eq!(problem.occurrences.len(), 20);
    let ids: Vec<u64> = problem.occurrences.iter().map(|o| o.id).collect();
    assert_eq!(ids, (6..=25).collect::<Vec<_>>());
    assert_eq!(problem.first_seen, event_usec(event.at));
    assert_eq!(problem.last_seen, event_usec(event.at) + 24_000_000);
    Ok(())
}

#[test]
fn detector_outputs_change_problems() -> Result<()> {
    let root = tempfile::tempdir()?;
    let events = events("segfault-debug")?;
    let mut store = open(root.path(), now(&events))?;
    record_all(&mut store, &events);
    let id = ProblemId(
        store
            .problems()
            .next()
            .context("problem")?
            .fingerprint
            .clone(),
    );
    store.apply(&id, &ProblemChange::Looping(true))?;
    store.apply(&id, &ProblemChange::Severity(Severity::Critical))?;
    store.resolve(&id)?;
    let problem = store.problem(&id).context("problem")?;
    assert!(problem.looping);
    assert_eq!(problem.severity, Severity::Critical);
    assert_eq!(problem.state, ProblemState::Resolved);
    // A resolved problem that recurs is open again.
    let again = RawEvent {
        dedup_key: "again".to_owned(),
        ..events.first().context("event")?.clone()
    };
    store.record(&id.0, &again);
    assert_eq!(
        store.problem(&id).context("problem")?.state,
        ProblemState::New
    );
    assert!(store
        .apply(
            &ProblemId("fp_v1:none".to_owned()),
            &ProblemChange::Looping(true)
        )
        .is_err());
    Ok(())
}

#[test]
fn notifying_again_keeps_a_reported_state() -> Result<()> {
    let root = tempfile::tempdir()?;
    let events = events("segfault-debug")?;
    let mut store = open(root.path(), now(&events))?;
    record_all(&mut store, &events);
    let id = ProblemId(
        store
            .problems()
            .next()
            .context("problem")?
            .fingerprint
            .clone(),
    );
    store.mark(&id, ProblemState::Notified, 1)?;
    assert_eq!(
        store.problem(&id).context("problem")?.state,
        ProblemState::Notified
    );
    store.mark(&id, ProblemState::Reported, 2)?;
    store.mark(&id, ProblemState::Notified, 3)?;
    let problem = store.problem(&id).context("problem")?;
    assert_eq!(problem.state, ProblemState::Reported);
    assert_eq!(problem.last_notified, Some(3));
    Ok(())
}

#[test]
fn delivery_sets_last_notified() -> Result<()> {
    let root = tempfile::tempdir()?;
    let events = events("segfault-debug")?;
    let mut store = open(root.path(), now(&events))?;
    record_all(&mut store, &events);
    let id = ProblemId(
        store
            .problems()
            .next()
            .context("problem")?
            .fingerprint
            .clone(),
    );
    store.mark_pending(&id)?;
    let problem = store.problem(&id).context("problem")?;
    assert!(problem.pending_delivery);
    assert_eq!(problem.last_notified, None);
    // A session confirms: delivered now, and the renotify window starts.
    store.mark(&id, ProblemState::Notified, 7)?;
    let problem = store.problem(&id).context("problem")?;
    assert!(!problem.pending_delivery);
    assert_eq!(problem.last_notified, Some(7));
    // Pending survives a restart.
    store.mark_pending(&id)?;
    store.flush()?;
    assert!(
        open(root.path(), 0)?
            .problem(&id)
            .context("problem")?
            .pending_delivery
    );
    Ok(())
}

#[test]
fn ignores_are_written_and_read_back() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut store = open(root.path(), 0)?;
    let entry = IgnoreEntry {
        what: Ignore::Package("firefox".to_owned()),
        uid: Some(1000),
    };
    assert_eq!(
        store.ignores_mut().add(
            Caller {
                uid: 1000,
                admin: false
            },
            entry.clone()
        ),
        Ok(true)
    );
    store.flush()?;
    let text = fs::read_to_string(root.path().join("ignores.json"))?;
    assert!(text.contains("\"package\": \"firefox\""), "{text}");
    assert_eq!(open(root.path(), 0)?.ignores().ignores, [entry]);
    // A typo by hand: an empty list and a note, not a failure.
    fs::write(root.path().join("ignores.json"), "{ not json")?;
    let (store, notes) = JsonStore::open(root.path(), Limits::default(), 0)?;
    assert_eq!(store.ignores().ignores, Vec::<IgnoreEntry>::new());
    assert_eq!(notes.len(), 1, "{notes:#?}");
    Ok(())
}

#[test]
fn crash_leftovers_are_cleaned_up() -> Result<()> {
    let root = tempfile::tempdir()?;
    let events = [events("py-zerodivision")?, events("segfault-debug")?].concat();
    let now = now(&events);
    let mut store = open(root.path(), now)?;
    record_all(&mut store, &events);
    store.flush()?;
    let [good, bad] = problem_dirs(root.path())?
        .try_into()
        .ok()
        .context("two problems")?;

    // A write interrupted before its rename, a problem whose directory was
    // created but not its problem.json, and a truncated problem.json.
    fs::write(good.join("problem.json.tmp"), "{")?;
    fs::write(root.path().join("state.json.tmp"), "{")?;
    let incomplete = root.path().join("problems/fp_v1_incomplete");
    fs::create_dir(&incomplete)?;
    let truncated = fs::read(bad.join("problem.json"))?;
    fs::write(
        bad.join("problem.json"),
        truncated.get(..truncated.len() / 2).unwrap_or_default(),
    )?;

    let (store, notes) = JsonStore::open(root.path(), Limits::default(), now)?;
    assert_eq!(store.problems().count(), 1, "{notes:#?}");
    assert_eq!(notes.len(), 4, "{notes:#?}");
    assert_eq!(problem_dirs(root.path())?, std::slice::from_ref(&good));
    assert!(!good.join("problem.json.tmp").exists());
    let corrupt: Vec<_> = fs::read_dir(root.path().join("problems/.corrupt"))?.collect();
    assert_eq!(corrupt.len(), 1);
    Ok(())
}

#[test]
fn an_unreadable_state_starts_fresh() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut store = open(root.path(), 0)?;
    store.state_mut().journal_cursor = Some("cursor".to_owned());
    store.flush()?;
    let secret = store.state().machine_secret.clone();
    fs::write(root.path().join("state.json"), "not json")?;

    let (store, notes) = JsonStore::open(root.path(), Limits::default(), 0)?;
    assert_eq!(store.state().journal_cursor, None);
    assert_ne!(store.state().machine_secret, secret);
    assert_eq!(notes.len(), 1, "{notes:#?}");
    Ok(())
}

// Not as root: root writes into a read-only directory anyway.
#[test]
fn the_cursor_never_runs_ahead_of_the_problems() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut store = open(root.path(), 0)?;
    store.state_mut().journal_cursor = Some("before".to_owned());
    store.flush()?;

    // A new problem cannot be written (its directory cannot be created)...
    let events = events("py-zerodivision")?;
    record_all(&mut store, &events);
    store.state_mut().journal_cursor = Some("after".to_owned());
    let problems = root.path().join("problems");
    fs::set_permissions(&problems, fs::Permissions::from_mode(0o500))?;
    let flushed = store.flush();
    fs::set_permissions(&problems, fs::Permissions::from_mode(0o700))?;

    // ...so the flush fails and the saved cursor is still the old one.
    assert!(flushed.is_err());
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(root.path().join("state.json"))?)?;
    assert_eq!(saved.get("journal_cursor"), Some(&json!("before")));
    // The next flush writes both.
    store.flush()?;
    assert_eq!(
        open(root.path(), now(&events))?
            .state()
            .journal_cursor
            .as_deref(),
        Some("after")
    );
    Ok(())
}

#[test]
fn retention_evicts_old_problems_first() -> Result<()> {
    let root = tempfile::tempdir()?;
    let events = [
        events("py-zerodivision")?,
        events("segfault-debug")?,
        events("mem-oomd")?,
    ]
    .concat();
    let latest = now(&events);
    let mut store = open(root.path(), latest)?;
    record_all(&mut store, &events);
    store.flush()?;
    let by_age = |store: &JsonStore| -> Vec<String> {
        let mut problems: Vec<_> = store
            .problems()
            .map(|p| (p.last_seen, p.detector.to_string()))
            .collect();
        problems.sort();
        problems.into_iter().map(|(_, detector)| detector).collect()
    };
    assert_eq!(by_age(&store), ["CRASH-1", "SVC-1", "MEM-1"]);

    // At most two problems: the oldest goes.
    let limits = Limits {
        problems: 2,
        ..Limits::default()
    };
    let (store, _) = JsonStore::open(root.path(), limits, latest)?;
    assert_eq!(by_age(&store), ["SVC-1", "MEM-1"]);

    // 90 days after the newest, everything is too old.
    let (mut store, notes) =
        JsonStore::open(root.path(), Limits::default(), latest + 91 * DAY_USEC)?;
    assert_eq!(store.problems().count(), 0);
    assert_eq!(notes.len(), 3, "{notes:#?}");
    store.flush()?;
    assert_eq!(problem_dirs(root.path())?, Vec::<PathBuf>::new());

    // A byte budget too small for any problem evicts them all, oldest first.
    let tiny = Limits {
        bytes: 1,
        ..Limits::default()
    };
    let (mut store, _) = JsonStore::open(root.path(), tiny, latest)?;
    record_all(&mut store, &events);
    assert_eq!(store.retain(latest).len(), 3);
    assert_eq!(store.problems().count(), 0);
    Ok(())
}

#[test]
fn detector_state_is_dropped_on_a_schema_change() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut store = open(root.path(), 0)?;
    store
        .state_mut()
        .set_detector_state("SVC-1", 1, json!({ "units": { "foo.service": {} } }));
    store.flush()?;
    let store = open(root.path(), 0)?;
    assert_eq!(
        store.state().detector_state("SVC-1", 1),
        Restore::State(json!({ "units": { "foo.service": {} } }))
    );
    assert_eq!(
        store.state().detector_state("SVC-1", 2),
        Restore::Dropped { saved: 1 }
    );
    assert_eq!(store.state().detector_state("MEM-2", 1), Restore::Nothing);
    Ok(())
}

mod micro {
    use relago_store::micro::{micro_report, SendMode, SystemInfo, HARD_LIMIT};

    use super::*;

    fn system() -> SystemInfo {
        SystemInfo {
            os: "nixos".to_owned(),
            nixos_version: Some("25.11".to_owned()),
            kernel: "6.18.34".to_owned(),
            arch: "x86_64".to_owned(),
        }
    }

    // Micro reports of every problem from these recordings.
    fn reports(recordings: &[&str]) -> Result<Vec<serde_json::Value>> {
        let root = tempfile::tempdir()?;
        let events = recordings
            .iter()
            .map(|recording| events(recording))
            .collect::<Result<Vec<_>>>()?
            .concat();
        let mut store = open(root.path(), now(&events))?;
        record_all(&mut store, &events);
        Ok(store
            .problems()
            .map(|problem| micro_report(problem, &system(), SendMode::Manual, "id", 1))
            .collect())
    }

    #[test]
    fn follows_adr_0007() -> Result<()> {
        let reports = reports(&[
            "segfault-user-service",
            "fail-then-recover",
            "mem-kernel-oom",
        ])?;
        assert_eq!(reports.len(), 3);
        for report in &reports {
            let text = serde_json::to_string(report)?;
            assert!(
                text.len() < 16 * 1024 && text.len() < HARD_LIMIT,
                "{} bytes",
                text.len()
            );
            assert_eq!(report.get("schema"), Some(&json!("relago.micro/1")));
            // No uid, store hash, hostname, machine or boot ID.
            let owner = report.pointer("/problem/owner").context("owner")?;
            assert!(owner == "user" || owner == "system", "{owner}");
            for leak in [
                "1000",
                "/nix/store",
                "machine",
                "20000000000000000000000000000001",
                "10000000000000000000000000000001",
            ] {
                assert!(!text.contains(leak), "{leak} in {text}");
            }
        }
        let crash = reports
            .iter()
            .find(|report| report.pointer("/problem/kind") == Some(&json!("coredump")))
            .context("crash")?;
        assert_eq!(crash.pointer("/problem/owner"), Some(&json!("user")));
        assert_eq!(
            crash.pointer("/problem/subject/exe"),
            Some(&json!("bin/main"))
        );
        assert_eq!(
            crash.pointer("/details/signal/name"),
            Some(&json!("SIGSEGV"))
        );
        Ok(())
    }
}
