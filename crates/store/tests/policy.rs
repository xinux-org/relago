// The notification policy table-driven, with a fake clock.

use relago_proto::{
    Coredump, Details, DetectorId, Owner, Package, ProblemId, ProblemKind, Severity, Signal,
    Subject,
};
use relago_store::policy::{Audience, Batch, Decision, Policy, PolicyConfig, Why};
use relago_store::{Caller, Ignore, IgnoreEntry, Ignores, Problem, ProblemState, SCHEMA};

const SEC: u64 = 1_000_000;
const MIN: u64 = 60 * SEC;
const HOUR: u64 = 60 * MIN;

// A crash of `package` owned by `owner`.
fn problem(fingerprint: &str, owner: Owner, severity: Severity) -> Problem {
    Problem {
        schema: SCHEMA,
        fingerprint: fingerprint.to_owned(),
        kind: ProblemKind::Coredump,
        detector: DetectorId::from_static("CRASH-1"),
        severity,
        owner,
        subject: Subject::Exe {
            path: format!(
                "/nix/store/v92177w5zmmjp45kb3siqmvxb04nicwx-{fingerprint}-1.0/bin/{fingerprint}"
            ),
            package: Some(Package {
                name: fingerprint.to_owned(),
                version: "1.0".to_owned(),
            }),
        },
        state: ProblemState::New,
        first_seen: 0,
        last_seen: 0,
        count: 1,
        versions: Vec::new(),
        looping: false,
        last_notified: None,
        pending_delivery: false,
        details: Details::Coredump(Coredump {
            signal: Signal {
                number: 11,
                name: "SIGSEGV".to_owned(),
            },
            frames: Vec::new(),
            comm: None,
            unit: Some(format!("{fingerprint}.service")),
            core_available: false,
        }),
        occurrences: Vec::new(),
        server_ref: None,
        resolution: None,
        sent: Vec::new(),
    }
}

const ESHMAT: Owner = Owner::User { uid: 1000 };
const TOSHMAT: Owner = Owner::User { uid: 1001 };
const NOTIFY: Decision = Decision::Notify;

struct Step {
    at: u64,
    problem: &'static str,
    owner: Owner,
    severity: Severity,
    expect: Decision,
}

const fn step(
    at: u64,
    problem: &'static str,
    owner: Owner,
    severity: Severity,
    expect: Decision,
) -> Step {
    Step {
        at,
        problem,
        owner,
        severity,
        expect,
    }
}

fn run(policy: &mut Policy, ignores: &Ignores, steps: &[Step]) -> Vec<String> {
    let mut notified: std::collections::BTreeMap<(&str, String), u64> =
        std::collections::BTreeMap::new();
    steps
        .iter()
        .enumerate()
        .filter_map(|(index, step)| {
            let mut problem = problem(step.problem, step.owner, step.severity);
            let key = (step.problem, format!("{:?}", step.owner));
            problem.last_notified = notified.get(&key).copied();
            let decision = policy.decide(&problem, ignores, step.at);
            if decision == Decision::Notify {
                notified.insert(key, step.at);
            }
            (decision != step.expect).then(|| {
                format!(
                    "step {index} ({} at {}s): expected {:?}, got {decision:?}",
                    step.problem,
                    step.at / SEC,
                    step.expect
                )
            })
        })
        .collect()
}

fn policy() -> Policy {
    Policy::new(PolicyConfig::default(), 0, false)
}

fn check(name: &str, failures: &[String]) {
    assert!(failures.is_empty(), "{name}:\n{}", failures.join("\n"));
}

#[test]
fn only_high_and_critical_notify() {
    let steps = [
        step(
            0,
            "a",
            ESHMAT,
            Severity::Info,
            Decision::Silent(Why::BelowThreshold),
        ),
        step(
            0,
            "b",
            ESHMAT,
            Severity::Low,
            Decision::Silent(Why::BelowThreshold),
        ),
        step(0, "c", ESHMAT, Severity::High, NOTIFY),
        step(0, "d", ESHMAT, Severity::Critical, NOTIFY),
    ];
    check(
        "threshold",
        &run(&mut policy(), &Ignores::default(), &steps),
    );

    // The threshold is configurable.
    let config = PolicyConfig {
        notify_min_severity: Severity::Low,
        ..PolicyConfig::default()
    };
    let steps = [step(0, "b", ESHMAT, Severity::Low, NOTIFY)];
    check(
        "lower threshold",
        &run(
            &mut Policy::new(config, 0, false),
            &Ignores::default(),
            &steps,
        ),
    );
}

#[test]
fn one_notification_per_problem_per_day() {
    let steps = [
        step(0, "a", ESHMAT, Severity::High, NOTIFY),
        step(
            HOUR,
            "a",
            ESHMAT,
            Severity::High,
            Decision::Silent(Why::NotifiedRecently),
        ),
        step(
            23 * HOUR,
            "a",
            ESHMAT,
            Severity::High,
            Decision::Silent(Why::NotifiedRecently),
        ),
        step(24 * HOUR, "a", ESHMAT, Severity::High, NOTIFY),
    ];
    check("renotify", &run(&mut policy(), &Ignores::default(), &steps));
}

#[test]
fn at_most_three_in_ten_minutes_per_user() {
    let steps = [
        step(0, "a", ESHMAT, Severity::High, NOTIFY),
        step(MIN, "b", ESHMAT, Severity::High, NOTIFY),
        step(2 * MIN, "c", ESHMAT, Severity::High, NOTIFY),
        step(
            3 * MIN,
            "d",
            ESHMAT,
            Severity::High,
            Decision::Silent(Why::RateLimited),
        ),
        // Another user has a limit of their own; so do the admins.
        step(3 * MIN, "e", TOSHMAT, Severity::High, NOTIFY),
        step(3 * MIN, "f", Owner::System, Severity::High, NOTIFY),
        // Ten minutes after the first, there is room again.
        step(10 * MIN, "g", ESHMAT, Severity::High, NOTIFY),
        step(
            10 * MIN,
            "h",
            ESHMAT,
            Severity::High,
            Decision::Silent(Why::RateLimited),
        ),
    ];
    check(
        "rate limit",
        &run(&mut policy(), &Ignores::default(), &steps),
    );
}

#[test]
fn ignored_problems_are_never_notified() {
    let ignores = Ignores {
        schema: SCHEMA,
        ignores: vec![
            everyone(Ignore::Fingerprint("a".to_owned())),
            everyone(Ignore::Package("b".to_owned())),
            everyone(Ignore::Unit("c.service".to_owned())),
        ],
    };
    let steps = [
        step(
            0,
            "a",
            ESHMAT,
            Severity::Critical,
            Decision::Silent(Why::Ignored),
        ),
        step(
            0,
            "b",
            ESHMAT,
            Severity::Critical,
            Decision::Silent(Why::Ignored),
        ),
        step(
            0,
            "c",
            ESHMAT,
            Severity::Critical,
            Decision::Silent(Why::Ignored),
        ),
        step(0, "d", ESHMAT, Severity::Critical, NOTIFY),
    ];
    check("ignores", &run(&mut policy(), &ignores, &steps));

    let mut quiet = problem("e", ESHMAT, Severity::Critical);
    quiet.state = ProblemState::Ignored;
    assert_eq!(
        policy().decide(&quiet, &Ignores::default(), 0),
        Decision::Silent(Why::Ignored)
    );
    quiet.state = ProblemState::Shadow;
    assert_eq!(
        policy().decide(&quiet, &Ignores::default(), 0),
        Decision::Silent(Why::Shadow)
    );
}

#[test]
fn the_boot_grace_period_batches_per_audience() {
    let mut policy = Policy::new(PolicyConfig::default(), 0, true);
    let steps = [
        step(0, "a", ESHMAT, Severity::High, Decision::Held),
        step(10 * SEC, "b", ESHMAT, Severity::Critical, Decision::Held),
        step(20 * SEC, "c", Owner::System, Severity::High, Decision::Held),
        step(
            30 * SEC,
            "d",
            ESHMAT,
            Severity::Low,
            Decision::Silent(Why::BelowThreshold),
        ),
    ];
    check("grace", &run(&mut policy, &Ignores::default(), &steps));

    // Nothing comes out before the 120 s are over...
    assert_eq!(policy.tick(119 * SEC), Vec::<Batch>::new());
    let id = |fingerprint: &str| ProblemId(fingerprint.to_owned());
    assert_eq!(
        policy.tick(120 * SEC),
        [
            Batch {
                audience: Audience::User(1000),
                problems: vec![id("a"), id("b")],
            },
            Batch {
                audience: Audience::Admins,
                problems: vec![id("c")],
            },
        ]
    );
    assert_eq!(policy.tick(121 * SEC), Vec::<Batch>::new());
    let steps = [
        step(130 * SEC, "e", ESHMAT, Severity::High, NOTIFY),
        step(131 * SEC, "f", ESHMAT, Severity::High, NOTIFY),
        step(
            132 * SEC,
            "g",
            ESHMAT,
            Severity::High,
            Decision::Silent(Why::RateLimited),
        ),
    ];
    check(
        "after grace",
        &run(&mut policy, &Ignores::default(), &steps),
    );
}

#[test]
fn a_restart_within_a_boot_has_no_grace_period() {
    let mut policy = Policy::new(PolicyConfig::default(), 5 * MIN, false);
    assert_eq!(
        policy.decide(
            &problem("a", ESHMAT, Severity::High),
            &Ignores::default(),
            5 * MIN
        ),
        NOTIFY
    );
}

#[test]
fn the_ignore_file_format() -> anyhow::Result<()> {
    let text = r#"{ "schema": 1, "ignores": [ {"fingerprint": "fp_v1:ab"}, {"package": "firefox"}, {"unit": "foo.service"} ] }"#;
    let ignores: Ignores = serde_json::from_str(text)?;
    assert_eq!(ignores.ignores.len(), 3);
    // The empty file the store creates is an empty list.
    let empty: Ignores = serde_json::from_str(r#"{"schema": 1}"#)?;
    assert_eq!(empty.ignores, Vec::<IgnoreEntry>::new());
    Ok(())
}

// An admin's entry, for everyone's problems.
const fn everyone(what: Ignore) -> IgnoreEntry {
    IgnoreEntry { what, uid: None }
}

const fn users(what: Ignore, uid: u32) -> IgnoreEntry {
    IgnoreEntry {
        what,
        uid: Some(uid),
    }
}

const ADMIN: Caller = Caller {
    uid: 0,
    admin: true,
};
const ESHMAT_ASKS: Caller = Caller {
    uid: 1000,
    admin: false,
};

#[test]
fn a_users_ignore_covers_only_their_problems() {
    let ignores = Ignores {
        schema: SCHEMA,
        ignores: vec![users(Ignore::Package("a".to_owned()), 1000)],
    };
    let steps = [
        step(
            0,
            "a",
            ESHMAT,
            Severity::High,
            Decision::Silent(Why::Ignored),
        ),
        step(0, "a", TOSHMAT, Severity::High, NOTIFY),
        step(0, "a", Owner::System, Severity::High, NOTIFY),
    ];
    check("scoped ignores", &run(&mut policy(), &ignores, &steps));
}

#[test]
fn users_manage_their_own_ignores_admins_everyones() {
    let mut ignores = Ignores::default();
    let mine = users(Ignore::Package("a".to_owned()), 1000);
    let toshmats = users(Ignore::Package("b".to_owned()), 1001);
    let global = everyone(Ignore::Unit("c.service".to_owned()));

    assert_eq!(ignores.add(ESHMAT_ASKS, mine.clone()), Ok(true));
    assert_eq!(
        ignores.add(ESHMAT_ASKS, mine.clone()),
        Ok(false),
        "no duplicates"
    );
    assert!(
        ignores.add(ESHMAT_ASKS, toshmats.clone()).is_err(),
        "not someone else's"
    );
    assert!(
        ignores.add(ESHMAT_ASKS, global.clone()).is_err(),
        "not everyone's"
    );
    assert_eq!(ignores.add(ADMIN, toshmats), Ok(true));
    assert_eq!(ignores.add(ADMIN, global.clone()), Ok(true));

    assert_eq!(
        ignores.visible_to(ESHMAT_ASKS),
        [mine.clone(), global.clone()]
    );
    assert_eq!(ignores.visible_to(ADMIN).len(), 3);

    assert!(ignores.remove(ESHMAT_ASKS, &global).is_err());
    assert_eq!(ignores.remove(ESHMAT_ASKS, &mine), Ok(true));
    assert_eq!(ignores.remove(ESHMAT_ASKS, &mine), Ok(false));
}

#[test]
fn admins_are_root_and_wheel() {
    let passwd = "root:x:0:0::/root:/bin/sh\nESHMAT:x:1000:100::/home/ESHMAT:/bin/sh\nTOSHMAT:x:1001:100::/home/TOSHMAT:/bin/sh\n";
    let group = "root:x:0:\nwheel:x:1:ESHMAT,carol\nusers:x:100:\n";
    assert!(Caller::from_accounts(0, passwd, group).admin);
    assert!(Caller::from_accounts(1000, passwd, group).admin);
    assert!(!Caller::from_accounts(1001, passwd, group).admin);
    assert!(!Caller::from_accounts(4242, passwd, group).admin);
}

#[test]
fn callers_see_their_problems_and_admins_the_systems() {
    let eshmats = problem("a", ESHMAT, Severity::High);
    let system = problem("s", Owner::System, Severity::High);
    let toshmat = Caller {
        uid: 1001,
        admin: false,
    };
    assert!(ESHMAT_ASKS.may_see(&eshmats));
    assert!(!toshmat.may_see(&eshmats));
    assert!(!ESHMAT_ASKS.may_see(&system));
    assert!(ADMIN.may_see(&system));
    // An admin does not see users' own problems.
    assert!(!ADMIN.may_see(&eshmats));
}

#[test]
fn a_problem_waiting_for_delivery_is_not_notified_again() {
    let mut pending = problem("a", ESHMAT, Severity::High);
    pending.pending_delivery = true;
    assert_eq!(
        policy().decide(&pending, &Ignores::default(), 0),
        Decision::Silent(Why::PendingDelivery)
    );
}
