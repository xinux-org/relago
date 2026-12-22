// Every registered detector against its recorded scenarios
// (`tests/fixtures/detectors.toml`). `<scenario>/<ID>.json` is written by hand from
// and never generated from the detector's output

mod common;

use std::fs;

use anyhow::{Context, Result};
use relago_collect::detectors::{Make, ALL};
use relago_collect::DetectorOutput;

#[test]
fn detectors_match_their_scenarios() -> Result<()> {
    let scenarios = common::scenarios()?;
    let failures: Vec<String> = ALL
        .iter()
        .flat_map(|make| {
            let id = make().descriptor().id.to_string();
            let own: Vec<_> = scenarios.iter().filter(|s| s.detector == id).collect();
            let coverage = coverage(&id, &own);
            own.into_iter()
                .filter_map(move |scenario| {
                    check(scenario, *make)
                        .err()
                        .map(|e| format!("{scenario}: {e:#}"))
                })
                .chain(coverage)
        })
        .collect();
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    Ok(())
}

fn check(scenario: &common::Scenario, make: Make) -> Result<()> {
    let expected = fs::read(scenario.expected())
        .with_context(|| format!("no {}; write it by hand", scenario.expected().display()))?;
    let expected: Vec<DetectorOutput> = serde_json::from_slice(&expected)
        .context("expected outputs are not a DetectorOutput list")?;
    let actual = scenario.run(make())?;
    anyhow::ensure!(
        actual == expected,
        "outputs differ\nexpected: {}\nactual:   {}",
        serde_json::to_string_pretty(&expected)?,
        serde_json::to_string_pretty(&actual)?
    );
    Ok(())
}

// Detectors known to lack a scenario, and why. The test fails when the gap
// is closed, so the entry is removed.
const MISSING_SCENARIOS: &[(&str, &str)] = &[(
    "SVC-2",
    "no recorded user-service failure that SVC-2 reports: its only one fails with core-dump (docs/detector-plan.md D4)",
)];

// RFC 0002 §6.1: at least one positive and two negative scenarios.
fn coverage(id: &str, scenarios: &[&common::Scenario]) -> Option<String> {
    let expected: Vec<String> = scenarios
        .iter()
        .filter_map(|s| fs::read_to_string(s.expected()).ok())
        .collect();
    let negative = expected.iter().filter(|json| json.trim() == "[]").count();
    let positive = expected.len().saturating_sub(negative);
    let covered = positive >= 1 && negative >= 2;
    let known_gap = MISSING_SCENARIOS.iter().any(|(gap, _)| *gap == id);
    match (covered, known_gap) {
        (false, false) => Some(format!(
            "{id}: needs at least 1 positive and 2 negative scenarios, has {positive} and {negative}"
        )),
        (true, true) => Some(format!("{id}: now covered; remove it from MISSING_SCENARIOS")),
        _ => None,
    }
}
