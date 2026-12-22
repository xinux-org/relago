// Fingerprints: golden vectors, and the properties the
// store relies on.

mod common;

use std::fs;

use anyhow::{Context, Result};
use relago_collect::fingerprint::fingerprint;
use relago_collect::{DetectorOutput, RawEvent};
use relago_proto::Subject;

const SECRET: &[u8] = &[7; 32];

const GOLDEN: &[(&str, &str)] = &[
    // ["fp_v1","coredump","xinux-case-abort","main","SIGABRT","main","main",null,null,null]
    (
        "CRASH-1/abort",
        "fp_v1:10c64b0b48b6defa1d7782650a348ec5f153d01cb06b1819eaa55c3f874becbe",
    ),
    // ["fp_v1","coredump","xinux-case-rust-panic-abort","main","SIGABRT","main","main","main","main","main"]
    (
        "CRASH-1/rust-panic-abort",
        "fp_v1:b5764a993650c56975f2c4de7b400e1d341af25c61cdd48c962710983a526948",
    ),
    // ["fp_v1","coredump","xinux-case-segfault-debug","main","SIGSEGV","main","main",null,null,null]
    (
        "CRASH-1/segfault-debug",
        "fp_v1:93b44fc27644fd810c2dd68d35c495cd54ddd840492f3da147f79e68c3f256be",
    ),
    // ["fp_v1","coredump","segfault.c","main","SIGSEGV","main","main",null,null,null]
    (
        "CRASH-1/segfault-stripped",
        "fp_v1:0a9507d2fffa9117c2ce227f4d0d407ec2401a151137f3b5331fea7e68d5f3b4",
    ),
    // ["fp_v1","coredump","xinux-case-segfault-user-service","main","SIGSEGV","main","main",null,null,null]
    (
        "CRASH-1/segfault-user-service",
        "fp_v1:ed7cf506a31989c93b9748e7d237afdd096cf07513aafc731cfb0ac10efe744d",
    ),
    // ["fp_v1","coredump","xinux-case-segfault-user","main","SIGSEGV","main","main",null,null,null]
    (
        "CRASH-1/segfault-user",
        "fp_v1:de3aa57e895edb58c1cfdd99c47428eb10389bd94286e33caa3ccee147b3fc47",
    ),
    // ["fp_v1","oom_kill","oomd","xinux-case-mem-oomd.service",null]
    (
        "MEM-1/mem-oomd",
        "fp_v1:414293ef11eadb9e0008d6ac4dacfe1bd53c1e8beae2f3cc413242b868c95a13",
    ),
    // ["fp_v1","oom_kill","kernel","xinux-case-mem-kernel-oom.service","CONSTRAINT_MEMCG"]
    (
        "MEM-2/mem-kernel-oom",
        "fp_v1:c6dc2ae1b38506528fc3ce7ec8325c85b08059a10edc470d47dde100891a586f",
    ),
    // ["fp_v1","unit_failure","system","xinux-case-fail-then-recover.service","exit-code","1"]
    (
        "SVC-1/fail-then-recover",
        "fp_v1:7632959637b7b33bf884d1b98ad1d28ad7a034dc0a1eaee7255ea84a0997d58f",
    ),
    // ["fp_v1","unit_failure","system","xinux-py-zerodivision.service","exit-code","1"]
    (
        "SVC-1/py-zerodivision",
        "fp_v1:d5fe5c2d6e7dfd5c57b88460ee00253423db8bd008cc99d715b1a531e5a378a0",
    ),
    // ["fp_v1","unit_failure","system","xinux-case-segfault-restart.service","start-limit-hit","11"]
    (
        "SVC-1/segfault-restart",
        "fp_v1:c5193d3d779d849cc2ee24e155757da9ebb3fce8c0377d93a2a5cc4b5bfdc967",
    ),
];

/// The event of a scenario's hand-written `<recording>/<detector>.json`.
fn expected_event(scenario: &str) -> Result<RawEvent> {
    let (detector, recording) = scenario
        .split_once('/')
        .with_context(|| format!("{scenario} is not <detector>/<recording>"))?;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(recording)
        .join(format!("{detector}.json"));
    let outputs: Vec<DetectorOutput> = serde_json::from_slice(&fs::read(&path)?)?;
    outputs
        .into_iter()
        .find_map(|output| match output {
            DetectorOutput::Emit(event) => Some(*event),
            _ => None,
        })
        .with_context(|| format!("{scenario}: no event"))
}

#[test]
fn matches_the_golden_vectors() {
    let wrong: Vec<String> = GOLDEN
        .iter()
        .filter_map(|(scenario, golden)| match expected_event(scenario) {
            Ok(event) if fingerprint(&event, SECRET) == *golden => None,
            Ok(event) => Some(format!("{scenario}: {}", fingerprint(&event, SECRET))),
            Err(error) => Some(format!("{error:#}")),
        })
        .collect();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn every_scenario_with_an_event_has_a_vector() -> Result<()> {
    let missing: Vec<String> = common::scenarios()?
        .iter()
        .filter(|scenario| expected_event(&scenario.to_string()).is_ok())
        .map(ToString::to_string)
        .filter(|scenario| !GOLDEN.iter().any(|(golden, _)| golden == scenario))
        .collect();
    assert!(missing.is_empty(), "no golden vector for {missing:?}");
    Ok(())
}

#[test]
fn occurrences_of_one_problem_share_it() -> Result<()> {
    // What differs between occurrences changes nothing.
    let event = expected_event("SVC-1/py-zerodivision")?;
    let later = RawEvent {
        at: event.at + std::time::Duration::from_hours(1),
        boot_id: "20000000000000000000000000000002".to_owned(),
        dedup_key: "other".to_owned(),
        evidence: vec!["other".to_owned()],
        ..event.clone()
    };
    assert_eq!(fingerprint(&event, SECRET), fingerprint(&later, SECRET));
    Ok(())
}

#[test]
fn template_instances_are_one_problem() -> Result<()> {
    let event = expected_event("SVC-1/py-zerodivision")?;
    let instance = |name: &str| RawEvent {
        subject: Subject::Unit {
            name: name.to_owned(),
            user: false,
        },
        ..event.clone()
    };
    assert_eq!(
        fingerprint(&instance("getty@tty1.service"), SECRET),
        fingerprint(&instance("getty@tty2.service"), SECRET)
    );
    Ok(())
}

#[test]
fn programs_outside_the_store_are_keyed_by_the_machine_secret() -> Result<()> {
    let event = expected_event("CRASH-1/segfault-debug")?;
    let private = RawEvent {
        subject: Subject::Exe {
            path: "/home/user1/bin/main".to_owned(),
            package: None,
        },
        ..event.clone()
    };
    assert_eq!(fingerprint(&event, SECRET), fingerprint(&event, &[8; 32]));
    assert_ne!(
        fingerprint(&private, SECRET),
        fingerprint(&private, &[8; 32])
    );
    Ok(())
}
