// One-line summaries of events, for logs and `relago detect`, and the old
// daemon's `Modal` signal (transitional; removed with it in Phase 6).

use relago_proto::{Details, Killer, Modal, Owner, Subject};

use crate::RawEvent;

// `CRASH-1 high system coredump /nix/store/…/bin/main: SIGSEGV, comm main, unit foo.service`.
#[must_use]
pub fn summary(event: &RawEvent) -> String {
    let severity = serde_json::to_value(event.severity_hint)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    let kind = serde_json::to_value(event.kind)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    let owner = match event.owner {
        Owner::User { uid } => format!("user {uid}"),
        Owner::System => "system".to_owned(),
    };
    format!(
        "{} {severity} {owner} {kind} {}: {}",
        event.detector,
        subject(&event.subject),
        details(&event.details)
    )
}

fn subject(subject: &Subject) -> String {
    match subject {
        Subject::Exe { path, .. } => path.clone(),
        Subject::Unit { name, user: true } => format!("{name} (user unit)"),
        Subject::Unit { name, user: false } => name.clone(),
        Subject::Kernel => "kernel".to_owned(),
    }
}

fn details(details: &Details) -> String {
    let (first, rest) = match details {
        Details::Coredump(crash) => (
            crash.signal.name.clone(),
            vec![
                crash.comm.as_ref().map(|comm| format!("comm {comm}")),
                crash.unit.as_ref().map(|unit| format!("unit {unit}")),
                Some(format!("{} frames", crash.frames.len())),
            ],
        ),
        Details::OomKill(kill) => (
            match kill.killer {
                Killer::Oomd => "killed by systemd-oomd".to_owned(),
                Killer::Kernel => "killed by the kernel".to_owned(),
            },
            vec![
                kill.app_id.as_ref().map(|app| format!("app {app}")),
                kill.constraint.clone(),
                kill.anon_rss_kib.map(|kib| format!("{kib} KiB")),
            ],
        ),
        Details::UnitFailure(failure) => (
            failure.result.clone(),
            vec![
                failure
                    .exit_code
                    .as_ref()
                    .map(|code| format!("{code} {}", failure.exit_status.unwrap_or_default())),
                Some(format!("{} restarts", failure.restart_count)),
                Some(
                    if failure.recovered {
                        "recovered"
                    } else {
                        "not recovered"
                    }
                    .to_owned(),
                ),
            ],
        ),
    };
    std::iter::once(first)
        .chain(rest.into_iter().flatten())
        .collect::<Vec<_>>()
        .join(", ")
}

// event as the old daemon's D-Bus signal (`org.relago.DaemonService`).
#[must_use]
pub fn legacy_modal(event: &RawEvent) -> Modal {
    let (exe, unit) = match (&event.subject, &event.details) {
        (Subject::Exe { path, .. }, Details::Coredump(crash)) => {
            (path.clone(), crash.unit.clone().unwrap_or_default())
        }
        (Subject::Exe { path, .. }, _) => (path.clone(), String::new()),
        (Subject::Unit { name, .. }, _) => (String::new(), name.clone()),
        (Subject::Kernel, _) => (String::new(), String::new()),
    };
    let message = match &event.details {
        Details::Coredump(crash) => {
            format!("Process crashed with a coredump ({}).", crash.signal.name)
        }
        Details::OomKill(_) => {
            "Process was killed because the system ran out of memory.".to_owned()
        }
        Details::UnitFailure(failure) => format!("Service failed ({}).", failure.result),
    };
    Modal {
        unit,
        exe,
        message,
        fingerprint: String::new(),
    }
}
