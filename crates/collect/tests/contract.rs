// Contract tests for every registered detector,
// over every recorded fixture: not only its own scenarios.

mod common;

use std::collections::HashSet;

use anyhow::Result;
use relago_collect::bench::DetectorBench;
use relago_collect::detectors::{Make, ALL};
use relago_collect::DetectorOutput;
use relago_journal::export;
use relago_proto::DetectorId;

/// Runs `check` for every detector and scenario, and fails with every
/// failure at once.
fn for_each_run(check: impl Fn(Make, &common::Scenario) -> Result<()>) -> Result<()> {
    let scenarios = common::scenarios()?;
    let failures: Vec<String> = ALL
        .iter()
        .flat_map(|make| {
            let id = make().descriptor().id.to_string();
            scenarios
                .iter()
                .filter_map(|scenario| {
                    check(*make, scenario)
                        .err()
                        .map(|e| format!("{id} on {scenario}: {e:#}"))
                })
                .collect::<Vec<_>>()
        })
        .collect();
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    Ok(())
}

#[test]
fn descriptors_are_valid() {
    let descriptors: Vec<_> = ALL.iter().map(|make| make().descriptor().clone()).collect();
    let ids: HashSet<_> = descriptors.iter().map(|d| &d.id).collect();
    assert_eq!(ids.len(), descriptors.len(), "detector IDs are not unique");
    // IDs written with `DetectorId::from_static` are checked here.
    let malformed: Vec<_> = ids
        .iter()
        .filter(|id| DetectorId::new(id.as_str()).is_err())
        .collect();
    assert!(
        malformed.is_empty(),
        "malformed detector IDs: {malformed:?}"
    );
    let invalid: Vec<_> = descriptors
        .iter()
        .filter(|d| {
            d.kinds.is_empty()
                || (d.journal.is_empty()
                    && d.schedules.is_empty()
                    && d.events.is_empty()
                    && d.windows.is_empty())
        })
        .map(|d| d.id.to_string())
        .collect();
    assert!(
        invalid.is_empty(),
        "no kinds or no subscriptions: {invalid:?}"
    );
}

#[test]
fn events_are_the_detectors_own() -> Result<()> {
    for_each_run(|make, scenario| {
        let descriptor = make().descriptor().clone();
        scenario.run(make())?.iter().try_for_each(|output| {
            let DetectorOutput::Emit(event) = output else {
                return Ok(());
            };
            anyhow::ensure!(
                event.detector == descriptor.id,
                "event of {}",
                event.detector
            );
            anyhow::ensure!(
                descriptor.kinds.contains(&event.kind),
                "undeclared kind {:?}",
                event.kind
            );
            anyhow::ensure!(
                event.details.kind() == event.kind,
                "details of another kind"
            );
            Ok(())
        })
    })
}

#[test]
fn details_hold_no_identifiers() -> Result<()> {
    const IDENTIFYING: &[&str] = &[
        "_HOSTNAME",
        "_MACHINE_ID",
        "_BOOT_ID",
        "COREDUMP_HOSTNAME",
        "COREDUMP_CMDLINE",
        "COREDUMP_CWD",
        "COREDUMP_ENVIRON",
        "USER_ID",
    ];
    for_each_run(|make, scenario| {
        let input = std::fs::read(scenario.input())?;
        let values: HashSet<String> = export::entries(&input)?
            .iter()
            .flat_map(|entry| IDENTIFYING.iter().filter_map(|name| entry.get_str(name)))
            .filter(|value| value.len() >= 8)
            .map(str::to_owned)
            .collect();
        scenario.run(make())?.iter().try_for_each(|output| {
            let DetectorOutput::Emit(event) = output else {
                return Ok(());
            };
            let details = serde_json::to_string(&event.details)?;
            let leaked: Vec<_> = values
                .iter()
                .filter(|value| details.contains(value.as_str()))
                .collect();
            anyhow::ensure!(
                leaked.is_empty(),
                "details contain {} identifier(s)",
                leaked.len()
            );
            Ok(())
        })
    })
}

#[test]
fn outputs_are_deterministic() -> Result<()> {
    for_each_run(|make, scenario| {
        anyhow::ensure!(
            scenario.run(make())? == scenario.run(make())?,
            "two runs differ"
        );
        Ok(())
    })
}

#[test]
fn outputs_survive_restarts() -> Result<()> {
    for_each_run(|make, scenario| {
        let mut bench = DetectorBench::from_export(make(), &scenario.input())?;
        bench.feed_journal_restarting(make).advance(common::SETTLE);
        anyhow::ensure!(
            bench.outputs() == scenario.run(make())?.as_slice(),
            "restarting after every entry changes the outputs"
        );
        Ok(())
    })
}
